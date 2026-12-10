//! Idle session rotation for the central orchestrator chat.
//!
//! Keeps the active model session bounded without an extra LLM call by seeding a
//! fresh Pi v3 `.jsonl` session file with a hidden `custom_message` containing the
//! latest compaction summary (or previous handoff plus recent messages).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use chrono::Utc;
use serde_json::{Value, json};
use tracing::warn;
use uuid::Uuid;

use crate::runtime::{AgentSession, RuntimeCapabilities};
use crate::store::StateStore;

/// Default session file size threshold before rotating (4 MiB).
pub const DEFAULT_ROTATE_BYTES: u64 = 4 * 1024 * 1024;
/// Default compaction entry count threshold before rotating.
pub const DEFAULT_ROTATE_COMPACTIONS: usize = 3;
/// Default active context-token threshold before rotating an idle Central session.
pub const DEFAULT_ROTATE_TOKENS: u64 = 55_000;
/// Default active context-token threshold before rotating/compacting an idle worker session.
pub const DEFAULT_WORKER_ROTATE_TOKENS: u64 = 90_000;
/// Default idle gap (seconds) after which a large Central session rotates before sending,
/// avoiding a full cold prompt-cache rewrite.
pub const DEFAULT_IDLE_TTL_SECS: u64 = 55 * 60;
/// Minimum context tokens before an idle-TTL preventive rotation runs.
pub const DEFAULT_IDLE_ROTATE_MIN_TOKENS: u64 = 30_000;
/// `customType` of the hidden message carrying earlier context into the rotated session.
pub const HANDOFF_TYPE: &str = "vesapa-galaxy.handoff";

const SESSION_VERSION: u32 = 3;
const RECENT_MESSAGES: usize = 12;
const RECENT_AFTER_COMPACTION: usize = 6;
const MESSAGE_CHARS: usize = 1_200;
const PREVIOUS_HANDOFF_MAX_CHARS: usize = 2_200;
const SUMMARY_MAX_CHARS: usize = 3_200;
const EXTRA_CONTEXT_MAX_CHARS: usize = 1_600;
const HANDOFF_MAX_CHARS: usize = 8_000;
const HANDOFF_INTRO: &str = "This conversation continues from an earlier session that grew too long. The user sees one continuous chat and cannot see this note; carry on naturally and do not mention it.";

/// Thresholds controlling when idle Central and worker sessions rotate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RotationLimits {
    pub bytes: u64,
    pub compactions: usize,
    pub max_tokens: u64,
    pub worker_max_tokens: u64,
    pub idle_ttl_secs: u64,
    pub idle_rotate_min_tokens: u64,
}

impl Default for RotationLimits {
    fn default() -> Self {
        Self {
            bytes: DEFAULT_ROTATE_BYTES,
            compactions: DEFAULT_ROTATE_COMPACTIONS,
            max_tokens: DEFAULT_ROTATE_TOKENS,
            worker_max_tokens: DEFAULT_WORKER_ROTATE_TOKENS,
            idle_ttl_secs: DEFAULT_IDLE_TTL_SECS,
            idle_rotate_min_tokens: DEFAULT_IDLE_ROTATE_MIN_TOKENS,
        }
    }
}

/// Extracts the bounded handoff text for a rotated session without an extra model call.
///
/// Prefers the latest `compaction` entry's `summary` plus any messages recorded after
/// that compaction. Before any compaction exists, combines a bounded slice of the
/// previous handoff with the latest user/assistant messages.
pub fn handoff_text(file: &Path) -> Result<String> {
    handoff_text_with_context(file, None)
}

/// Same as [`handoff_text`], appending optional structured context (such as Central's
/// active worker roster from SQLite) while respecting the hard total handoff char cap.
pub fn handoff_text_with_context(file: &Path, extra_context: Option<&str>) -> Result<String> {
    let raw = fs::read_to_string(file)
        .with_context(|| format!("failed to read session file '{}'", file.display()))?;

    let mut latest_summary: Option<String> = None;
    let mut previous_handoff: Option<String> = None;
    let mut recent: Vec<String> = Vec::new();
    let mut recent_after_compaction: Vec<String> = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        match entry.get("type").and_then(Value::as_str) {
            Some("compaction") => {
                if let Some(summary) = entry.get("summary").and_then(Value::as_str) {
                    let s = summary.trim();
                    if !s.is_empty() {
                        latest_summary = Some(s.to_string());
                        recent_after_compaction.clear();
                    }
                }
            }
            Some("custom_message")
                if entry.get("customType").and_then(Value::as_str) == Some(HANDOFF_TYPE) =>
            {
                let text = extract_text(entry.get("content"));
                let cleaned = text.replace(HANDOFF_INTRO, "").trim().to_string();
                if !cleaned.is_empty() {
                    previous_handoff = Some(truncate_chars(&cleaned, PREVIOUS_HANDOFF_MAX_CHARS));
                }
            }
            Some("message") => {
                if let Some(msg) = entry.get("message") {
                    let role = msg.get("role").and_then(Value::as_str);
                    let who = match role {
                        Some("user") => Some("User"),
                        Some("assistant") => Some("Assistant"),
                        _ => None,
                    };
                    if let Some(who) = who {
                        let text = extract_text(msg.get("content"));
                        let text = text.trim();
                        if !text.is_empty() {
                            let clipped = truncate_chars(text, MESSAGE_CHARS);
                            let line = format!("{who}: {clipped}");
                            recent.push(line.clone());
                            if latest_summary.is_some() {
                                recent_after_compaction.push(line);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // Budget explicitly so `extra_context` (worker roster) and the NEWEST messages are never
    // truncated off by a long summary or earlier handoff.
    let extra_block = extra_context
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, EXTRA_CONTEXT_MAX_CHARS));
    let extra_cost = extra_block
        .as_ref()
        .map(|s| s.chars().count() + 2)
        .unwrap_or(0);

    let mut parts = vec![HANDOFF_INTRO.to_string()];
    let mut used = HANDOFF_INTRO.chars().count() + extra_cost;

    if let Some(summary) = latest_summary {
        let clipped_summary = truncate_chars(&summary, SUMMARY_MAX_CHARS);
        let summary_block = format!("Summary of the conversation so far:\n\n{clipped_summary}");
        used += summary_block.chars().count() + 2;
        parts.push(summary_block);

        if !recent_after_compaction.is_empty() {
            if recent_after_compaction.len() > RECENT_AFTER_COMPACTION {
                let drain_count = recent_after_compaction.len() - RECENT_AFTER_COMPACTION;
                recent_after_compaction.drain(0..drain_count);
            }
            let remaining = HANDOFF_MAX_CHARS.saturating_sub(used + 42);
            let packed = pack_newest_messages(&recent_after_compaction, remaining);
            if !packed.is_empty() {
                parts.push(format!(
                    "Recent messages since last compaction:\n\n{}",
                    packed.join("\n\n")
                ));
            }
        }
    } else {
        if recent.len() > RECENT_MESSAGES {
            let drain_count = recent.len() - RECENT_MESSAGES;
            recent.drain(0..drain_count);
        }
        if let Some(earlier) = previous_handoff {
            let earlier_block = format!("Earlier context:\n\n{earlier}");
            used += earlier_block.chars().count() + 2;
            parts.push(earlier_block);
        }
        if !recent.is_empty() {
            let remaining = HANDOFF_MAX_CHARS.saturating_sub(used + 24);
            let packed = pack_newest_messages(&recent, remaining);
            if !packed.is_empty() {
                parts.push(format!("The latest messages:\n\n{}", packed.join("\n\n")));
            }
        }
    }

    if let Some(extra) = extra_block {
        parts.push(extra);
    }

    Ok(parts.join("\n\n"))
}

/// Packs messages from newest to oldest within `max_chars`, returning them in chronological order.
fn pack_newest_messages(messages: &[String], max_chars: usize) -> Vec<String> {
    if max_chars == 0 || messages.is_empty() {
        return Vec::new();
    }
    let mut kept_rev = Vec::new();
    let mut used = 0usize;
    for msg in messages.iter().rev() {
        let len = msg.chars().count();
        let sep = if kept_rev.is_empty() { 0 } else { 2 };
        if used + sep + len > max_chars {
            if kept_rev.is_empty() && max_chars > 16 {
                kept_rev.push(truncate_chars(msg, max_chars));
            }
            break;
        }
        used += sep + len;
        kept_rev.push(msg.clone());
    }
    kept_rev.reverse();
    kept_rev
}

/// Writes a Pi v3 session `.jsonl` file next to `previous_file` seeded with a hidden
/// `custom_message` containing `text`.
pub fn write_handoff_session(
    previous_file: &Path,
    text: &str,
    fallback_cwd: &Path,
) -> Result<PathBuf> {
    let parent_dir = previous_file.parent().ok_or_else(|| {
        anyhow!(
            "session file '{}' has no parent directory",
            previous_file.display()
        )
    })?;

    let cwd = read_session_cwd(previous_file)
        .unwrap_or_else(|| fallback_cwd.to_string_lossy().into_owned());

    let id = Uuid::now_v7().to_string();
    let timestamp = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let safe_ts = timestamp.replace([':', '.'], "-");
    let seed_path = parent_dir.join(format!("{safe_ts}_{id}.jsonl"));

    let header = json!({
        "type": "session",
        "version": SESSION_VERSION,
        "id": id,
        "timestamp": timestamp,
        "cwd": cwd,
        "parentSession": previous_file.to_string_lossy().as_ref(),
    });
    let entry_id: String = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect();
    let handoff = json!({
        "type": "custom_message",
        "customType": HANDOFF_TYPE,
        "content": text,
        "display": false,
        "id": entry_id,
        "parentId": Value::Null,
        "timestamp": timestamp,
    });

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&seed_path)
        .with_context(|| format!("failed to create handoff session '{}'", seed_path.display()))?;
    writeln!(file, "{header}")?;
    writeln!(file, "{handoff}")?;
    file.flush()?;
    Ok(seed_path)
}

/// Rotates an idle central session when its session file exceeds configured thresholds.
#[derive(Debug, Clone)]
pub struct SessionRotator {
    limits: RotationLimits,
}

impl SessionRotator {
    pub fn new(limits: RotationLimits) -> Self {
        Self { limits }
    }

    pub fn limits(&self) -> RotationLimits {
        self.limits
    }

    /// Checks the active Central session and rotates when idle and over size, token, or compaction limits.
    ///
    /// Returns `Ok(true)` if a rotation occurred, `Ok(false)` otherwise.
    pub async fn maybe_rotate(
        &self,
        session: &Arc<dyn AgentSession>,
        store: &StateStore,
        runtime_id: &str,
        fallback_cwd: &Path,
    ) -> Result<bool> {
        self.maybe_rotate_central(
            session,
            store,
            runtime_id,
            fallback_cwd,
            None,
            false,
            RuntimeCapabilities::default(),
        )
        .await
    }

    /// Checks Central against size, compaction, token, or forced idle-TTL limits and rotates
    /// with a bounded handoff seeded with the active worker roster from SQLite.
    ///
    /// Respects [`RuntimeCapabilities`]: runtimes without `supports_session_switch` (or without
    /// a session file on disk) fall back to `session.compact(...)` only when `supports_compact`
    /// is enabled.
    #[allow(clippy::too_many_arguments)]
    pub async fn maybe_rotate_central(
        &self,
        session: &Arc<dyn AgentSession>,
        store: &StateStore,
        runtime_id: &str,
        fallback_cwd: &Path,
        current_tokens: Option<u64>,
        force: bool,
        capabilities: RuntimeCapabilities,
    ) -> Result<bool> {
        // Also acts as a disk flush barrier before inspecting the session file.
        let state = session.get_state().await?;
        if state.is_streaming || state.is_compacting {
            return Ok(false);
        }

        let tokens = match current_tokens {
            Some(t) => Some(t),
            None => session
                .get_context_usage()
                .await
                .ok()
                .flatten()
                .and_then(|u| u.tokens),
        };
        let over_tokens =
            self.limits.max_tokens > 0 && tokens.is_some_and(|t| t >= self.limits.max_tokens);

        let old_file_opt = state
            .session_file
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.exists());

        if !capabilities.supports_session_switch || old_file_opt.is_none() {
            if !force && !over_tokens {
                return Ok(false);
            }
            if capabilities.supports_compact {
                let roster = format_worker_roster(store);
                if session.compact(roster.as_deref()).await.is_ok() {
                    return Ok(true);
                }
            }
            return Ok(false);
        }

        let old_file = old_file_opt.expect("checked is_some above");
        let Ok(meta) = fs::metadata(&old_file) else {
            return Ok(false);
        };
        let over_bytes = meta.len() >= self.limits.bytes;
        let over_compactions = !force
            && !over_tokens
            && !over_bytes
            && count_compactions(&old_file)? >= self.limits.compactions;
        if !force && !over_tokens && !over_bytes && !over_compactions {
            return Ok(false);
        }

        let roster = format_worker_roster(store);
        let summary = handoff_text_with_context(&old_file, roster.as_deref())?;
        let seed_path = write_handoff_session(&old_file, &summary, fallback_cwd)?;
        let seed_str = seed_path.to_string_lossy().into_owned();

        match session.switch_session(&seed_path).await {
            Ok(()) => {
                let verified = session.get_state().await?;
                if verified.session_file.as_deref() == Some(seed_str.as_str()) {
                    let new_id = Uuid::new_v4().to_string();
                    store.rotate_chat_session(
                        &new_id,
                        runtime_id,
                        Some(&seed_str),
                        Some(&summary),
                    )?;
                    return Ok(true);
                }
                warn!(
                    expected = %seed_str,
                    actual = ?verified.session_file,
                    "engine did not activate handoff session; falling back to fresh session"
                );
            }
            Err(err) => {
                warn!(
                    error = %err,
                    seed = %seed_str,
                    "switch_session to handoff failed; falling back to fresh session"
                );
            }
        }

        let fresh = session.new_session(Some(&old_file)).await?;
        let new_id = Uuid::new_v4().to_string();
        store.rotate_chat_session(&new_id, runtime_id, fresh.session_file.as_deref(), None)?;
        Ok(true)
    }

    /// Checks a settled worker session against its context-token/file limits and rotates it
    /// to a bounded handoff session so long-lived workers do not suffer quadratic token growth.
    #[allow(clippy::too_many_arguments)]
    pub async fn maybe_rotate_worker(
        &self,
        session: &Arc<dyn AgentSession>,
        store: &StateStore,
        worker_id: &str,
        fallback_cwd: &Path,
        current_tokens: Option<u64>,
        capabilities: RuntimeCapabilities,
    ) -> Result<bool> {
        let state = session.get_state().await?;
        if state.is_streaming || state.is_compacting {
            return Ok(false);
        }

        let tokens = match current_tokens {
            Some(t) => Some(t),
            None => session
                .get_context_usage()
                .await
                .ok()
                .flatten()
                .and_then(|u| u.tokens),
        };
        let over_tokens = self.limits.worker_max_tokens > 0
            && tokens.is_some_and(|t| t >= self.limits.worker_max_tokens);

        let old_file_opt = state
            .session_file
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.exists());

        if !capabilities.supports_session_switch || old_file_opt.is_none() {
            if !over_tokens {
                return Ok(false);
            }
            if capabilities.supports_compact && session.compact(None).await.is_ok() {
                return Ok(true);
            }
            return Ok(false);
        }

        let old_file = old_file_opt.expect("checked is_some above");
        let Ok(meta) = fs::metadata(&old_file) else {
            return Ok(false);
        };
        let over_bytes = meta.len() >= self.limits.bytes;
        let over_compactions =
            !over_tokens && !over_bytes && count_compactions(&old_file)? >= self.limits.compactions;
        if !over_tokens && !over_bytes && !over_compactions {
            return Ok(false);
        }

        let summary = handoff_text(&old_file)?;
        let seed_path = write_handoff_session(&old_file, &summary, fallback_cwd)?;
        let seed_str = seed_path.to_string_lossy().into_owned();

        match session.switch_session(&seed_path).await {
            Ok(()) => {
                let verified = session.get_state().await?;
                if verified.session_file.as_deref() == Some(seed_str.as_str()) {
                    let _ = store.update_worker_session_ref(worker_id, Some(&seed_str));
                    return Ok(true);
                }
                warn!(
                    worker_id = %worker_id,
                    expected = %seed_str,
                    actual = ?verified.session_file,
                    "worker engine did not activate handoff session"
                );
            }
            Err(err) => {
                warn!(
                    worker_id = %worker_id,
                    error = %err,
                    "worker switch_session to handoff failed; trying live compact"
                );
                if capabilities.supports_compact && session.compact(None).await.is_ok() {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

fn format_worker_roster(store: &StateStore) -> Option<String> {
    let workers = store.list_workers().ok()?;
    if workers.is_empty() {
        return None;
    }
    let mut lines = Vec::new();
    for w in workers.into_iter().take(12) {
        let summary = truncate_chars(w.latest_summary.trim(), 120);
        lines.push(format!(
            "- {} (id={}, status={}, model={}): {}",
            w.label,
            w.id,
            w.status.as_str(),
            w.model.as_deref().unwrap_or("default"),
            summary,
        ));
    }
    Some(format!("Current workers roster:\n{}", lines.join("\n")))
}

fn count_compactions(file: &Path) -> Result<usize> {
    let raw = fs::read_to_string(file)
        .with_context(|| format!("failed to read session file '{}'", file.display()))?;
    let mut count = 0usize;
    for line in raw.lines() {
        if !line.contains("\"compaction\"") {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(line)
            && val.get("type").and_then(Value::as_str) == Some("compaction")
        {
            count += 1;
        }
    }
    Ok(count)
}

fn read_session_cwd(file: &Path) -> Option<String> {
    let raw = fs::read_to_string(file).ok()?;
    for line in raw.lines() {
        if !line.contains("\"session\"") {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(line)
            && val.get("type").and_then(Value::as_str) == Some("session")
            && let Some(cwd) = val.get("cwd").and_then(Value::as_str)
        {
            return Some(cwd.to_string());
        }
    }
    None
}

fn extract_text(content: Option<&Value>) -> String {
    let Some(val) = content else {
        return String::new();
    };
    if let Some(s) = val.as_str() {
        return s.to_string();
    }
    if let Some(items) = val.as_array() {
        let mut out = Vec::new();
        for item in items {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                out.push(text);
            } else if let Some(s) = item.as_str() {
                out.push(s);
            }
        }
        return out.join("\n");
    }
    String::new()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}
