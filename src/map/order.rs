use crate::map::memo::{Memo, ReadStats, Stamp};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAX_DESCENDANT_DEPTH: usize = 3;
const TRANSCRIPT_TAIL_BYTES: u64 = 1024 * 1024;
const MAX_ORDER_CHARS: usize = 240;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CentralOrder {
    pub text: String,
    pub at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ClaudeSessionFile {
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LastPromptLine {
    #[serde(rename = "type")]
    entry_type: Option<String>,
    #[serde(rename = "lastPrompt")]
    last_prompt: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserEntryLine {
    #[serde(rename = "type")]
    entry_type: Option<String>,
    origin: Option<UserOrigin>,
    timestamp: Option<String>,
    message: Option<UserMessage>,
}

#[derive(Debug, Deserialize)]
struct UserOrigin {
    kind: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserMessage {
    content: Option<MessageContent>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum MessageContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

#[derive(Debug, Deserialize)]
struct TextBlock {
    #[serde(rename = "type")]
    block_type: Option<String>,
    text: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ContentBlock {
    Object(TextBlock),
    #[allow(dead_code)]
    Other(serde::de::IgnoredAny),
}

/// Resolves `<claude_dir>` as `$CLAUDE_CONFIG_DIR` (if non-empty) or `<real_home>/.claude`.
pub(crate) fn claude_config_dir(real_home: &Path) -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| real_home.join(".claude"))
}

/// What a refresh keeps of Central's transcripts: where each session's file is, and the last order
/// read from it with the date and size it had.
#[derive(Debug, Default)]
pub(crate) struct TranscriptCache {
    files: HashMap<String, PathBuf>,
    orders: Memo<Option<CentralOrder>>,
    pub(crate) stats: ReadStats,
}

impl TranscriptCache {
    /// Called once per refresh, before reading the orders of that refresh.
    pub(crate) fn turn(&mut self) {
        self.orders.turn();
        self.files.retain(|_, path| is_regular_file(path));
    }

    fn transcript_for(&mut self, claude_dir: &Path, session_id: &str) -> Option<PathBuf> {
        if let Some(path) = self.files.get(session_id)
            && is_regular_file(path)
        {
            return Some(path.clone());
        }
        let path = find_transcript_file(claude_dir, session_id)?;
        self.files.insert(session_id.to_string(), path.clone());
        Some(path)
    }
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

/// Best-effort lookup of Central's last user prompt from Claude Code's session metadata
/// and transcript tail. Never returns an error; any failure yields `None`.
pub(crate) fn read_central_order(
    claude_dir: &Path,
    terminal_pid: u32,
    cache: &mut TranscriptCache,
) -> Option<CentralOrder> {
    resolve_central_order_cached(claude_dir, terminal_pid, read_proc_children, cache)
}

/// Best-effort lookup of Central's last user prompt when `parent_pid` is a foreground launcher
/// (such as `vesapa-galaxy central --here`) whose child process is Claude Code. Never checks
/// `parent_pid` itself so a stale session on a reused PID cannot match.
pub(crate) fn read_central_order_from_child(
    claude_dir: &Path,
    parent_pid: u32,
    cache: &mut TranscriptCache,
) -> Option<CentralOrder> {
    resolve_central_order_from_depth(claude_dir, parent_pid, 1, read_proc_children, cache)
}

#[cfg(test)]
pub(crate) fn resolve_central_order_with<F>(
    claude_dir: &Path,
    terminal_pid: u32,
    children_of: F,
) -> Option<CentralOrder>
where
    F: Fn(u32) -> Vec<u32>,
{
    resolve_central_order_cached(
        claude_dir,
        terminal_pid,
        children_of,
        &mut TranscriptCache::default(),
    )
}

pub(crate) fn resolve_central_order_cached<F>(
    claude_dir: &Path,
    terminal_pid: u32,
    children_of: F,
    cache: &mut TranscriptCache,
) -> Option<CentralOrder>
where
    F: Fn(u32) -> Vec<u32>,
{
    resolve_central_order_from_depth(claude_dir, terminal_pid, 0, children_of, cache)
}

pub(crate) fn resolve_central_order_from_depth<F>(
    claude_dir: &Path,
    root_pid: u32,
    min_depth: usize,
    children_of: F,
    cache: &mut TranscriptCache,
) -> Option<CentralOrder>
where
    F: Fn(u32) -> Vec<u32>,
{
    if root_pid == 0 {
        return None;
    }

    let mut queue = VecDeque::new();
    let mut visited = HashSet::new();
    queue.push_back((root_pid, 0usize));
    visited.insert(root_pid);

    while let Some((pid, depth)) = queue.pop_front() {
        if depth >= min_depth
            && let Some(session_id) = read_session_id(claude_dir, pid)
        {
            let transcript = cache.transcript_for(claude_dir, &session_id)?;
            let meta = fs::symlink_metadata(&transcript).ok()?;
            if !meta.file_type().is_file() {
                return None;
            }
            let stats = &mut cache.stats;
            return cache.orders.get_or(&transcript, Stamp::of(&meta), || {
                stats.files += 1;
                stats.bytes += meta.len().min(TRANSCRIPT_TAIL_BYTES);
                read_last_order_from_transcript(&transcript)
            });
        }

        if depth < MAX_DESCENDANT_DEPTH {
            for child_pid in children_of(pid) {
                if child_pid > 0 && visited.insert(child_pid) {
                    queue.push_back((child_pid, depth + 1));
                }
            }
        }
    }

    None
}

fn read_proc_children(pid: u32) -> Vec<u32> {
    let task_dir = format!("/proc/{pid}/task");
    let Ok(entries) = fs::read_dir(&task_dir) else {
        return Vec::new();
    };
    let mut children = Vec::new();
    for entry in entries.flatten() {
        let Ok(raw) = fs::read_to_string(entry.path().join("children")) else {
            continue;
        };
        for tok in raw.split_whitespace() {
            if let Ok(child) = tok.parse::<u32>()
                && child > 0
            {
                children.push(child);
            }
        }
    }
    children.sort_unstable();
    children.dedup();
    children
}

fn read_session_id(claude_dir: &Path, pid: u32) -> Option<String> {
    let path = claude_dir.join("sessions").join(format!("{pid}.json"));
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    let raw = fs::read(&path).ok()?;
    let parsed: ClaudeSessionFile = serde_json::from_slice(&raw).ok()?;
    let sid = parsed.session_id?.trim().to_string();
    if is_safe_session_id(&sid) {
        Some(sid)
    } else {
        None
    }
}

fn is_safe_session_id(sid: &str) -> bool {
    !sid.is_empty()
        && sid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn find_transcript_file(claude_dir: &Path, session_id: &str) -> Option<PathBuf> {
    if !is_safe_session_id(session_id) {
        return None;
    }

    let projects_dir = claude_dir.join("projects");
    let dir_meta = fs::symlink_metadata(&projects_dir).ok()?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return None;
    }

    let mut subdirs: Vec<PathBuf> = fs::read_dir(&projects_dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            fs::symlink_metadata(path)
                .map(|m| !m.file_type().is_symlink() && m.is_dir())
                .unwrap_or(false)
        })
        .collect();
    subdirs.sort();

    let filename = format!("{session_id}.jsonl");
    for subdir in subdirs {
        let candidate = subdir.join(&filename);
        if let Ok(meta) = fs::symlink_metadata(&candidate)
            && !meta.file_type().is_symlink()
            && meta.file_type().is_file()
        {
            return Some(candidate);
        }
    }

    None
}

pub(crate) fn read_last_order_from_transcript(path: &Path) -> Option<CentralOrder> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }

    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let truncated = len > TRANSCRIPT_TAIL_BYTES;
    if truncated {
        file.seek(SeekFrom::Start(len - TRANSCRIPT_TAIL_BYTES))
            .ok()?;
    }

    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    parse_last_order_from_tail(&buf, truncated)
}

pub(crate) fn parse_last_order_from_tail(raw: &[u8], truncated: bool) -> Option<CentralOrder> {
    let body = if truncated {
        let newline = raw.iter().position(|&b| b == b'\n')?;
        &raw[newline + 1..]
    } else {
        raw
    };

    let lines: Vec<&[u8]> = body
        .split(|&b| b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .filter(|line| !line.is_empty())
        .collect();

    for &line in lines.iter().rev() {
        if !bytes_contain(line, b"last-prompt") {
            continue;
        }
        let Ok(parsed) = serde_json::from_slice::<LastPromptLine>(line) else {
            continue;
        };
        if parsed.entry_type.as_deref() != Some("last-prompt") {
            continue;
        }
        let Some(prompt) = parsed.last_prompt.as_deref() else {
            continue;
        };
        if prompt.trim_start().starts_with("<hc") {
            continue;
        }

        let Some(normalized_prompt) = normalize_whitespace(prompt) else {
            continue;
        };

        let at = find_matching_human_user_timestamp(&lines, &normalized_prompt);
        let text = truncate_chars(&normalized_prompt, MAX_ORDER_CHARS);

        return Some(CentralOrder { text, at });
    }

    None
}

fn find_matching_human_user_timestamp(lines: &[&[u8]], normalized_prompt: &str) -> Option<String> {
    for &line in lines.iter().rev() {
        if !bytes_contain(line, b"human") || !bytes_contain(line, b"user") {
            continue;
        }
        let Ok(parsed) = serde_json::from_slice::<UserEntryLine>(line) else {
            continue;
        };
        if parsed.entry_type.as_deref() != Some("user") {
            continue;
        }
        if parsed.origin.as_ref().and_then(|o| o.kind.as_deref()) != Some("human") {
            continue;
        }
        let Some(entry_text) = extract_message_text(parsed.message.as_ref()) else {
            continue;
        };
        if entry_text == normalized_prompt || entry_text.starts_with(normalized_prompt) {
            return parsed
                .timestamp
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
    }
    None
}

fn extract_message_text(message: Option<&UserMessage>) -> Option<String> {
    match message?.content.as_ref()? {
        MessageContent::Text(s) => normalize_whitespace(s),
        MessageContent::Blocks(blocks) => {
            let mut joined = String::new();
            for block in blocks {
                if let ContentBlock::Object(tb) = block
                    && tb.block_type.as_deref() == Some("text")
                    && let Some(text) = tb.text.as_deref()
                {
                    if !joined.is_empty() {
                        joined.push(' ');
                    }
                    joined.push_str(text);
                }
            }
            normalize_whitespace(&joined)
        }
    }
}

fn normalize_whitespace(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        None
    } else {
        Some(collapsed)
    }
}

pub(crate) fn truncate_chars(s: &str, max_chars: usize) -> String {
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => s[..byte_idx].to_string(),
        None => s.to_string(),
    }
}

fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tempfile::TempDir;

    fn write_session_and_transcript(
        claude_dir: &Path,
        pid: u32,
        session_id: &str,
        transcript: &str,
    ) {
        let sessions_dir = claude_dir.join("sessions");
        let project_dir = claude_dir.join("projects").join("demo-project");
        fs::create_dir_all(&sessions_dir).unwrap();
        fs::create_dir_all(&project_dir).unwrap();
        fs::write(
            sessions_dir.join(format!("{pid}.json")),
            format!(r#"{{"sessionId":"{session_id}"}}"#),
        )
        .unwrap();
        fs::write(project_dir.join(format!("{session_id}.jsonl")), transcript).unwrap();
    }

    #[test]
    fn test_last_order_normal_and_descendant_depth_limit() {
        let tmp = TempDir::new().unwrap();
        let transcript = concat!(
            r#"{"type":"user","origin":{"kind":"human"},"timestamp":"2026-12-17T11:20:00Z","message":{"role":"user","content":"Build the galaxy map"}}"#,
            "\n",
            r#"{"type":"last-prompt","lastPrompt":"  Build   the   galaxy\n\tmap  ","leafUuid":"u1"}"#,
            "\n"
        );
        write_session_and_transcript(tmp.path(), 400, "sess-1", transcript);

        let tree = HashMap::from([
            (100u32, vec![200u32]),
            (200, vec![300]),
            (300, vec![400]), // depth 3 from 100
        ]);
        let order = resolve_central_order_with(tmp.path(), 100, |p| {
            tree.get(&p).cloned().unwrap_or_default()
        })
        .unwrap();
        assert_eq!(order.text, "Build the galaxy map");
        assert_eq!(order.at.as_deref(), Some("2026-12-17T11:20:00Z"));

        // Depth 4 must not be reached
        let deeper_tree = HashMap::from([
            (10u32, vec![100u32]),
            (100, vec![200]),
            (200, vec![300]),
            (300, vec![400]), // depth 4 from 10
        ]);
        let too_deep = resolve_central_order_with(tmp.path(), 10, |p| {
            deeper_tree.get(&p).cloned().unwrap_or_default()
        });
        assert_eq!(too_deep, None);
    }

    #[test]
    fn test_last_order_skips_hc_worker_messages_and_later_leaf_uuid_does_not_move_time() {
        let tmp = TempDir::new().unwrap();
        let transcript = concat!(
            r#"{"type":"user","uuid":"u1","origin":{"kind":"human"},"timestamp":"2026-12-17T10:00:00Z","message":{"role":"user","content":"Deploy phase 1"}}"#,
            "\n",
            r#"{"type":"last-prompt","lastPrompt":"Deploy phase 1","leafUuid":"u1"}"#,
            "\n",
            r#"{"type":"assistant","uuid":"a2","timestamp":"2026-12-17T10:30:00Z","message":{"role":"assistant","content":"Working..."}}"#,
            "\n",
            r#"{"type":"last-prompt","lastPrompt":"Deploy phase 1","leafUuid":"a2"}"#,
            "\n",
            r#"{"type":"user","uuid":"u2","origin":{"kind":"human"},"timestamp":"2026-12-17T10:35:00Z","message":{"role":"user","content":"<hc from=\"t5\">done</hc>"}}"#,
            "\n",
            r#"{"type":"last-prompt","lastPrompt":"<hc from=\"t5\">done</hc>","leafUuid":"u2"}"#,
            "\n"
        );
        write_session_and_transcript(tmp.path(), 200, "sess-hc", transcript);

        let order = resolve_central_order_with(tmp.path(), 200, |_| Vec::new()).unwrap();
        assert_eq!(order.text, "Deploy phase 1");
        // Must stay at the human order time, not move to later leafUuid a2
        assert_eq!(order.at.as_deref(), Some("2026-12-17T10:00:00Z"));
    }

    #[test]
    fn test_central_order_reads_an_unchanged_transcript_once() {
        let tmp = TempDir::new().unwrap();
        let order_line = |text: &str| {
            format!(
                "{{\"type\":\"user\",\"origin\":{{\"kind\":\"human\"}},\"timestamp\":\"2026-12-17T10:00:00Z\",\"message\":{{\"role\":\"user\",\"content\":\"{text}\"}}}}\n{{\"type\":\"last-prompt\",\"lastPrompt\":\"{text}\"}}\n"
            )
        };
        write_session_and_transcript(tmp.path(), 300, "sess-c", &order_line("Ship login-flow"));
        let transcript = tmp.path().join("projects/demo-project/sess-c.jsonl");

        let mut cache = TranscriptCache::default();
        let first = resolve_central_order_cached(tmp.path(), 300, |_| Vec::new(), &mut cache);
        assert_eq!(first.unwrap().text, "Ship login-flow");
        let again = resolve_central_order_cached(tmp.path(), 300, |_| Vec::new(), &mut cache);
        assert_eq!(again.unwrap().text, "Ship login-flow");
        assert_eq!(cache.stats.files, 1, "{:?}", cache.stats);

        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        std::io::Write::write_all(&mut file, order_line("Review paper-trail").as_bytes()).unwrap();
        let changed = resolve_central_order_cached(tmp.path(), 300, |_| Vec::new(), &mut cache);
        assert_eq!(changed.unwrap().text, "Review paper-trail");
        assert_eq!(cache.stats.files, 2, "{:?}", cache.stats);
    }

    #[test]
    fn test_last_order_repeated_identical_order_uses_latest_human_entry() {
        let tail = concat!(
            r#"{"type":"user","origin":{"kind":"human"},"timestamp":"2026-12-17T09:00:00Z","message":{"role":"user","content":"Run tests"}}"#,
            "\n",
            r#"{"type":"assistant","timestamp":"2026-12-17T09:05:00Z","message":{"role":"assistant","content":"Done"}}"#,
            "\n",
            r#"{"type":"user","origin":{"kind":"human"},"timestamp":"2026-12-17T11:15:00Z","message":{"role":"user","content":"Run tests"}}"#,
            "\n",
            r#"{"type":"last-prompt","lastPrompt":"Run tests"}"#,
            "\n"
        );
        let order = parse_last_order_from_tail(tail.as_bytes(), false).unwrap();
        assert_eq!(order.text, "Run tests");
        assert_eq!(order.at.as_deref(), Some("2026-12-17T11:15:00Z"));
    }

    #[test]
    fn test_last_order_matches_content_string_and_array_and_shortened_prompt() {
        // Array content with non-text block and extra whitespace
        let tail_array = concat!(
            r#"{"type":"user","origin":{"kind":"human"},"timestamp":"2026-12-17T11:00:00Z","message":{"role":"user","content":[{"type":"text","text":"  First\npart"},{"type":"image","source":{"type":"base64"}},{"type":"text","text":"second\tpart  and extra details"}]}}"#,
            "\n",
            r#"{"type":"last-prompt","lastPrompt":"First part second part"}"#,
            "\n"
        );
        let order_arr = parse_last_order_from_tail(tail_array.as_bytes(), false).unwrap();
        assert_eq!(order_arr.text, "First part second part");
        assert_eq!(order_arr.at.as_deref(), Some("2026-12-17T11:00:00Z"));

        // Full prompt > 240 chars compared before cutting to 240 chars
        let long_prefix = "word ".repeat(60); // 300 chars
        let long_full = format!("{long_prefix}tail");
        let tail_long = format!(
            "{}\n{}\n",
            serde_json::json!({
                "type": "user",
                "origin": { "kind": "human" },
                "timestamp": "2026-12-17T11:30:00Z",
                "message": { "role": "user", "content": long_full }
            }),
            serde_json::json!({
                "type": "last-prompt",
                "lastPrompt": long_prefix.trim()
            })
        );
        let order_long = parse_last_order_from_tail(tail_long.as_bytes(), false).unwrap();
        assert_eq!(order_long.text.chars().count(), 240);
        assert_eq!(order_long.at.as_deref(), Some("2026-12-17T11:30:00Z"));
    }

    #[test]
    fn test_last_order_ignores_task_notification_origin_and_malformed_lines() {
        // task-notification after human entry must not override human timestamp
        let tail = concat!(
            r#"{"type":"user","origin":{"kind":"human"},"timestamp":"2026-12-17T10:00:00Z","message":{"role":"user","content":"Check status"}}"#,
            "\n",
            "{not valid json at all\n",
            r#"{"type":"user","origin":{"kind":"task-notification"},"timestamp":"2026-12-17T10:15:00Z","message":{"role":"user","content":"Check status"}}"#,
            "\n",
            r#"{"type":"last-prompt","lastPrompt":"Check status"}"#,
            "\n"
        );
        let order = parse_last_order_from_tail(tail.as_bytes(), false).unwrap();
        assert_eq!(order.text, "Check status");
        assert_eq!(order.at.as_deref(), Some("2026-12-17T10:00:00Z"));

        // Only a task-notification entry (no human entry) -> at is None
        let notif_only = concat!(
            r#"{"type":"user","origin":{"kind":"task-notification"},"timestamp":"2026-12-17T10:15:00Z","message":{"role":"user","content":"Background done"}}"#,
            "\n",
            r#"{"type":"last-prompt","lastPrompt":"Background done"}"#,
            "\n"
        );
        let order_notif = parse_last_order_from_tail(notif_only.as_bytes(), false).unwrap();
        assert_eq!(order_notif.text, "Background done");
        assert_eq!(order_notif.at, None);
    }

    #[test]
    fn test_last_order_no_match_gives_null_timestamp() {
        let tail = concat!(
            r#"{"type":"user","origin":{"kind":"human"},"timestamp":"2026-12-17T10:00:00Z","message":{"role":"user","content":"Something else"}}"#,
            "\n",
            r#"{"type":"last-prompt","lastPrompt":"Unmatched order"}"#,
            "\n"
        );
        let order = parse_last_order_from_tail(tail.as_bytes(), false).unwrap();
        assert_eq!(order.text, "Unmatched order");
        assert_eq!(order.at, None);
    }

    #[test]
    fn test_last_order_missing_files_and_path_traversal_guard() {
        let tmp = TempDir::new().unwrap();
        // Missing sessions dir -> None
        assert_eq!(
            resolve_central_order_with(tmp.path(), 123, |_| Vec::new()),
            None
        );

        // Session exists, transcript missing -> None
        let sessions_dir = tmp.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        fs::write(
            sessions_dir.join("123.json"),
            r#"{"sessionId":"missing-transcript"}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_central_order_with(tmp.path(), 123, |_| Vec::new()),
            None
        );

        // Path traversal sessionId -> rejected -> None
        fs::write(
            sessions_dir.join("124.json"),
            r#"{"sessionId":"../credentials"}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_central_order_with(tmp.path(), 124, |_| Vec::new()),
            None
        );
    }

    #[test]
    fn test_last_order_multibyte_cut_at_240_chars() {
        let prompt = "áéíóú🚀".repeat(50); // 300 chars, multibyte UTF-8
        let line = format!(r#"{{"type":"last-prompt","lastPrompt":"{}"}}"#, prompt);
        let order = parse_last_order_from_tail(line.as_bytes(), false).unwrap();
        assert_eq!(order.text.chars().count(), 240);
        assert!(order.text.starts_with("áéíóú🚀"));
        assert_eq!(order.at, None);
    }

    #[test]
    fn test_last_order_reads_only_last_1_mib_of_large_transcript() {
        let tmp = TempDir::new().unwrap();
        let mut content = String::new();
        // Put an old matching user entry at the start (> 1 MiB before the end)
        content.push_str(
            r#"{"type":"user","origin":{"kind":"human"},"timestamp":"2026-12-17T01:00:00Z","message":{"role":"user","content":"Recent order"}}"#,
        );
        content.push('\n');
        // Pad with > 1.1 MiB of filler lines
        let filler = format!(r#"{{"type":"assistant","pad":"{}"}}"#, "x".repeat(1000));
        for _ in 0..1200 {
            content.push_str(&filler);
            content.push('\n');
        }
        // Add a recent last-prompt whose matching user entry fell before the 1 MiB tail
        content.push_str(r#"{"type":"last-prompt","lastPrompt":"Recent order"}"#);
        content.push('\n');

        write_session_and_transcript(tmp.path(), 555, "sess-big", &content);
        let order = resolve_central_order_with(tmp.path(), 555, |_| Vec::new()).unwrap();
        assert_eq!(order.text, "Recent order");
        // Matching user entry was before the 1 MiB tail, so `at` must be None
        assert_eq!(order.at, None);
    }

    #[test]
    fn test_central_order_from_child_skips_parent_pid_and_uses_child() {
        let tmp = TempDir::new().unwrap();
        let stale = r#"{"type":"last-prompt","lastPrompt":"Stale parent session"}"#;
        let child = concat!(
            r#"{"type":"user","origin":{"kind":"human"},"timestamp":"2026-12-17T12:00:00Z","message":{"role":"user","content":"Child session order"}}"#,
            "\n",
            r#"{"type":"last-prompt","lastPrompt":"Child session order"}"#,
            "\n"
        );
        write_session_and_transcript(tmp.path(), 200, "sess-stale", stale);
        write_session_and_transcript(tmp.path(), 201, "sess-child", child);

        let tree = HashMap::from([(200u32, vec![201u32])]);
        let mut cache = TranscriptCache::default();
        let order = resolve_central_order_from_depth(
            tmp.path(),
            200,
            1,
            |p| tree.get(&p).cloned().unwrap_or_default(),
            &mut cache,
        )
        .unwrap();
        assert_eq!(order.text, "Child session order");
        assert_eq!(order.at.as_deref(), Some("2026-12-17T12:00:00Z"));

        // If the child has no session, must return None rather than the parent's stale session.
        let missing = resolve_central_order_from_depth(
            tmp.path(),
            200,
            1,
            |_| vec![999u32],
            &mut TranscriptCache::default(),
        );
        assert_eq!(missing, None);
    }
}
