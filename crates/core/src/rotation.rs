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

use crate::runtime::AgentSession;
use crate::store::StateStore;

/// Default session file size threshold before rotating (20 MiB).
pub const DEFAULT_ROTATE_BYTES: u64 = 20 * 1024 * 1024;
/// Default compaction entry count threshold before rotating.
pub const DEFAULT_ROTATE_COMPACTIONS: usize = 10;
/// `customType` of the hidden message carrying earlier context into the rotated session.
pub const HANDOFF_TYPE: &str = "vesapa-galaxy.handoff";

const SESSION_VERSION: u32 = 3;
const RECENT_MESSAGES: usize = 12;
const MESSAGE_CHARS: usize = 2000;
const HANDOFF_INTRO: &str = "This conversation continues from an earlier session that grew too long. The user sees one continuous chat and cannot see this note; carry on naturally and do not mention it.";

/// Thresholds controlling when an idle central session rotates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RotationLimits {
    pub bytes: u64,
    pub compactions: usize,
}

impl Default for RotationLimits {
    fn default() -> Self {
        Self {
            bytes: DEFAULT_ROTATE_BYTES,
            compactions: DEFAULT_ROTATE_COMPACTIONS,
        }
    }
}

/// Extracts the handoff text for a rotated session without an extra model call.
///
/// Prefers the latest `compaction` entry's `summary`. Before any compaction exists,
/// combines the previous handoff (if any) with the latest user/assistant messages.
pub fn handoff_text(file: &Path) -> Result<String> {
    let raw = fs::read_to_string(file)
        .with_context(|| format!("failed to read session file '{}'", file.display()))?;

    let mut latest_summary: Option<String> = None;
    let mut previous_handoff: Option<String> = None;
    let mut recent: Vec<String> = Vec::new();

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
                    }
                }
            }
            Some("custom_message")
                if entry.get("customType").and_then(Value::as_str) == Some(HANDOFF_TYPE) =>
            {
                let text = extract_text(entry.get("content"));
                let cleaned = text.replace(HANDOFF_INTRO, "").trim().to_string();
                if !cleaned.is_empty() {
                    previous_handoff = Some(cleaned);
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
                            recent.push(format!("{who}: {clipped}"));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if let Some(summary) = latest_summary {
        return Ok(format!(
            "{HANDOFF_INTRO}\n\nSummary of the conversation so far:\n\n{summary}"
        ));
    }

    if recent.len() > RECENT_MESSAGES {
        let drain_count = recent.len() - RECENT_MESSAGES;
        recent.drain(0..drain_count);
    }

    let mut parts = vec![HANDOFF_INTRO.to_string()];
    if let Some(earlier) = previous_handoff {
        parts.push(format!("Earlier context:\n\n{earlier}"));
    }
    if !recent.is_empty() {
        parts.push(format!("The latest messages:\n\n{}", recent.join("\n\n")));
    }
    Ok(parts.join("\n\n"))
}

/// Writes a Pi v3 session `.jsonl` file next to `previous_file` seeded with a hidden
/// `custom_message` containing `text`.
pub fn write_handoff_session(
    previous_file: &Path,
    text: &str,
    fallback_cwd: &Path,
) -> Result<PathBuf> {
    let parent_dir = previous_file
        .parent()
        .ok_or_else(|| anyhow!("session file '{}' has no parent directory", previous_file.display()))?;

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
    let entry_id: String = Uuid::new_v4().simple().to_string().chars().take(8).collect();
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

    /// Checks the active session file and rotates when idle and over size or compaction limits.
    ///
    /// Returns `Ok(true)` if a rotation occurred, `Ok(false)` otherwise.
    pub async fn maybe_rotate(
        &self,
        session: &Arc<dyn AgentSession>,
        store: &StateStore,
        runtime_id: &str,
        fallback_cwd: &Path,
    ) -> Result<bool> {
        // Also acts as a disk flush barrier before inspecting the session file.
        let state = session.get_state().await?;
        if state.is_streaming || state.is_compacting {
            return Ok(false);
        }

        let Some(old_file_str) = state.session_file else {
            return Ok(false);
        };
        let old_file = PathBuf::from(&old_file_str);
        let Ok(meta) = fs::metadata(&old_file) else {
            return Ok(false);
        };

        let over_bytes = meta.len() >= self.limits.bytes;
        let over_compactions = !over_bytes && count_compactions(&old_file)? >= self.limits.compactions;
        if !over_bytes && !over_compactions {
            return Ok(false);
        }

        let summary = handoff_text(&old_file)?;
        let seed_path = write_handoff_session(&old_file, &summary, fallback_cwd)?;
        let seed_str = seed_path.to_string_lossy().into_owned();

        match session.switch_session(&seed_path).await {
            Ok(()) => {
                let verified = session.get_state().await?;
                if verified.session_file.as_deref() == Some(seed_str.as_str()) {
                    let new_id = Uuid::new_v4().to_string();
                    store.rotate_chat_session(&new_id, runtime_id, Some(&seed_str), Some(&summary))?;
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
}

fn count_compactions(file: &Path) -> Result<usize> {
    let raw = fs::read_to_string(file)
        .with_context(|| format!("failed to read session file '{}'", file.display()))?;
    let mut count = 0usize;
    for line in raw.lines() {
        if !line.contains("\"compaction\"") {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(line) {
            if val.get("type").and_then(Value::as_str) == Some("compaction") {
                count += 1;
            }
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
        if let Ok(val) = serde_json::from_str::<Value>(line) {
            if val.get("type").and_then(Value::as_str) == Some("session") {
                if let Some(cwd) = val.get("cwd").and_then(Value::as_str) {
                    return Some(cwd.to_string());
                }
            }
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
