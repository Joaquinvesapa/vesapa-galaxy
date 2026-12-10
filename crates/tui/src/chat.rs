//! An agent conversation as a flat, cardless stream of entries: the central
//! orchestrator chat, or one worker in the direct worker view.
//!
//! The stream only mirrors what the daemon reports (`chat.snapshot` and
//! `chat.event`, or `worker.history` and `worker.event`); the one local
//! addition is echoing the user's own message when it is sent.

use std::str::FromStr;

use orchestrator_protocol::{
    AgentStreamEvent, ChatMessage, ChatRole, WorkerEventKind, WorkerEventRecord,
};
use serde_json::Value;

/// Longest tool-argument preview kept per tool line.
pub const ARGS_PREVIEW_MAX: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolState {
    Running,
    Done {
        is_error: bool,
        duration_ms: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEntry {
    /// A user turn; `images` are chip labels (history only knows a count).
    User {
        text: String,
        images: Vec<String>,
    },
    Assistant(String),
    Thinking(String),
    Tool {
        call_id: String,
        tool_name: String,
        args: String,
        state: ToolState,
    },
    /// `system_notice` messages and daemon-side lifecycle notes.
    Notice(String),
    /// A `needs_input` request, where it happened; the ask box answers it.
    Asked(String),
    Error(String),
}

impl ChatEntry {
    /// A user turn without images.
    pub fn user(text: impl Into<String>) -> Self {
        Self::User {
            text: text.into(),
            images: Vec::new(),
        }
    }
}

/// Whose conversation a stream shows; only changes lifecycle wording.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StreamKind {
    #[default]
    Central,
    Worker,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatStream {
    pub kind: StreamKind,
    pub session_id: Option<String>,
    pub entries: Vec<ChatEntry>,
    /// True between `run_start` and `turn_settled`.
    pub busy: bool,
    /// The snapshot left older messages on the daemon.
    pub has_more: bool,
    /// Assistant entry receiving `text_delta` for the current message.
    open_text: Option<usize>,
    /// Thinking entry receiving `thinking_delta` for the current message.
    open_thinking: Option<usize>,
}

impl ChatStream {
    /// An empty stream for the direct worker view.
    pub fn worker() -> Self {
        Self {
            kind: StreamKind::Worker,
            ..Self::default()
        }
    }

    /// Replaces the stream with a `worker.history` snapshot. Stored events
    /// are coarser than the live stream: whole messages, tool start/end,
    /// lifecycle notes; thinking is never stored.
    pub fn load_worker_history(&mut self, mut events: Vec<WorkerEventRecord>) {
        events.sort_by_key(|event| event.seq);
        self.entries.clear();
        self.close_segments();
        for event in events {
            self.push_history_event(event.kind, &event.payload);
        }
    }

    fn push_history_event(&mut self, kind: WorkerEventKind, payload: &Value) {
        let field = |name: &str| {
            payload
                .get(name)
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        match kind {
            WorkerEventKind::Message => {
                let text = content_text(payload);
                let entry = match ChatRole::from_str(field("role")) {
                    Ok(ChatRole::User) => ChatEntry::User {
                        text,
                        images: image_labels(payload),
                    },
                    Ok(ChatRole::SystemNotice) => ChatEntry::Notice(text),
                    Ok(ChatRole::Assistant) | Err(_) => ChatEntry::Assistant(text),
                };
                self.entries.push(entry);
            }
            WorkerEventKind::Tool => {
                let call_id = field("call_id").to_string();
                if field("phase") == "start" {
                    self.entries.push(ChatEntry::Tool {
                        call_id,
                        tool_name: field("tool_name").to_string(),
                        args: args_preview(payload.get("args").unwrap_or(&Value::Null)),
                        state: ToolState::Running,
                    });
                    return;
                }
                let done = ToolState::Done {
                    is_error: payload
                        .get("is_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    duration_ms: payload.get("duration_ms").and_then(Value::as_u64),
                };
                match self.tool_state_mut(&call_id) {
                    Some(state) => *state = done,
                    // The start fell outside the history window.
                    None => self.entries.push(ChatEntry::Tool {
                        call_id,
                        tool_name: field("tool_name").to_string(),
                        args: String::new(),
                        state: done,
                    }),
                }
            }
            WorkerEventKind::Error => {
                self.entries
                    .push(ChatEntry::Error(content_or(payload, "message")));
            }
            WorkerEventKind::Milestone => {
                if field("kind") == "turn_settled" {
                    let aborted = payload
                        .get("aborted")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    self.settle_turn(aborted);
                }
            }
            WorkerEventKind::State => match field("event") {
                "exited" => self.push_exited(payload.get("code").and_then(Value::as_i64)),
                "resumed" => self
                    .entries
                    .push(ChatEntry::Notice("session resumed".into())),
                "" => {}
                other => self.entries.push(ChatEntry::Notice(other.to_string())),
            },
            WorkerEventKind::InputRequest => {
                self.entries
                    .push(ChatEntry::Asked(field("prompt").to_string()));
            }
            WorkerEventKind::InputResponse => self
                .entries
                .push(ChatEntry::Notice(crate::ask::describe_stored(payload))),
        }
    }

    /// Replaces the stream with a `chat.snapshot` (oldest to newest).
    pub fn load_snapshot(
        &mut self,
        session_id: String,
        messages: Vec<ChatMessage>,
        has_more: bool,
    ) {
        self.session_id = Some(session_id);
        self.has_more = has_more;
        self.open_text = None;
        self.open_thinking = None;
        self.entries = messages
            .into_iter()
            .map(|message| {
                let text = content_text(&message.content);
                match message.role {
                    ChatRole::User => ChatEntry::User {
                        text,
                        images: image_labels(&message.content),
                    },
                    ChatRole::Assistant => ChatEntry::Assistant(text),
                    ChatRole::SystemNotice => ChatEntry::Notice(text),
                }
            })
            .collect();
    }

    /// Echoes a message the user just sent with `chat.send`.
    pub fn push_user(&mut self, text: impl Into<String>) {
        self.push_user_with_images(text, Vec::new());
    }

    /// Echoes a sent message together with its image chip labels.
    pub fn push_user_with_images(&mut self, text: impl Into<String>, images: Vec<String>) {
        self.close_segments();
        self.entries.push(ChatEntry::User {
            text: text.into(),
            images,
        });
    }

    /// Applies one streamed `chat.event`.
    pub fn apply_event(&mut self, event: AgentStreamEvent) {
        match event {
            AgentStreamEvent::RunStart => self.busy = true,
            AgentStreamEvent::TextDelta { delta } => {
                // Output means a turn is running, even when its `run_start`
                // was missed (e.g. it arrived before a reconnect).
                self.busy = true;
                append_delta(
                    &mut self.entries,
                    &mut self.open_text,
                    delta,
                    ChatEntry::Assistant,
                );
            }
            AgentStreamEvent::ThinkingDelta { delta } => {
                self.busy = true;
                append_delta(
                    &mut self.entries,
                    &mut self.open_thinking,
                    delta,
                    ChatEntry::Thinking,
                );
            }
            AgentStreamEvent::ToolStart {
                call_id,
                tool_name,
                args,
            } => {
                self.entries.push(ChatEntry::Tool {
                    call_id,
                    tool_name,
                    args: args_preview(&args),
                    state: ToolState::Running,
                });
            }
            AgentStreamEvent::ToolEnd {
                call_id,
                is_error,
                duration_ms,
                ..
            } => {
                if let Some(state) = self.tool_state_mut(&call_id) {
                    *state = ToolState::Done {
                        is_error,
                        duration_ms,
                    };
                }
            }
            AgentStreamEvent::MessageEnd { role, text } => self.message_end(role, text),
            AgentStreamEvent::TurnSettled { aborted } => {
                self.busy = false;
                self.settle_turn(aborted);
            }
            AgentStreamEvent::CompactionStart => {
                self.entries
                    .push(ChatEntry::Notice("compacting context…".into()));
            }
            AgentStreamEvent::CompactionEnd { .. } => {
                self.entries
                    .push(ChatEntry::Notice("context compacted".into()));
            }
            AgentStreamEvent::Error { message } => self.entries.push(ChatEntry::Error(message)),
            AgentStreamEvent::Exited { code } => {
                self.busy = false;
                self.close_segments();
                self.push_exited(code.map(i64::from));
            }
            AgentStreamEvent::NeedsInput { prompt, .. } => {
                self.close_segments();
                self.entries.push(ChatEntry::Asked(prompt));
            }
            // Tool progress and background activity are shown elsewhere.
            AgentStreamEvent::ToolUpdate { .. } | AgentStreamEvent::BackgroundActivity { .. } => {}
        }
    }

    fn message_end(&mut self, role: ChatRole, text: String) {
        match role {
            ChatRole::Assistant => {
                match self.open_text.take() {
                    // The final text is authoritative over the streamed deltas.
                    Some(idx) if !text.is_empty() => {
                        self.entries[idx] = ChatEntry::Assistant(text);
                    }
                    Some(_) => {}
                    None if !text.is_empty() => self.entries.push(ChatEntry::Assistant(text)),
                    None => {}
                }
                self.open_thinking = None;
            }
            ChatRole::SystemNotice => {
                self.close_segments();
                self.entries.push(ChatEntry::Notice(text));
            }
            ChatRole::User => {
                // The runtime may echo the prompt we already showed locally.
                let last_user = self.entries.iter().rev().find_map(|entry| match entry {
                    ChatEntry::User { text, .. } => Some(text.as_str()),
                    _ => None,
                });
                if last_user != Some(text.as_str()) {
                    self.close_segments();
                    self.entries.push(ChatEntry::user(text));
                }
            }
        }
    }

    /// Newest tool entry with this call id.
    fn tool_state_mut(&mut self, call_id: &str) -> Option<&mut ToolState> {
        self.entries.iter_mut().rev().find_map(|entry| match entry {
            ChatEntry::Tool {
                call_id: id, state, ..
            } if id == call_id => Some(state),
            _ => None,
        })
    }

    /// A settled turn leaves no tool running; an aborted one says so.
    fn settle_turn(&mut self, aborted: bool) {
        self.close_segments();
        for entry in &mut self.entries {
            if let ChatEntry::Tool { state, .. } = entry
                && *state == ToolState::Running
            {
                *state = ToolState::Done {
                    is_error: aborted,
                    duration_ms: None,
                };
            }
        }
        if aborted {
            self.entries.push(ChatEntry::Notice("turn aborted".into()));
        }
    }

    fn push_exited(&mut self, code: Option<i64>) {
        let who = match self.kind {
            StreamKind::Central => "orchestrator",
            StreamKind::Worker => "worker",
        };
        let code = code.map_or_else(|| "unknown".to_string(), |c| c.to_string());
        self.entries.push(ChatEntry::Notice(format!(
            "{who} runtime exited (code {code})"
        )));
    }

    fn close_segments(&mut self) {
        self.open_text = None;
        self.open_thinking = None;
    }
}

fn append_delta(
    entries: &mut Vec<ChatEntry>,
    open: &mut Option<usize>,
    delta: String,
    make: fn(String) -> ChatEntry,
) {
    if let Some(idx) = *open
        && let Some(ChatEntry::Assistant(text) | ChatEntry::Thinking(text)) = entries.get_mut(idx)
    {
        text.push_str(&delta);
        return;
    }
    entries.push(make(delta));
    *open = Some(entries.len() - 1);
}

/// The daemon stores only how many images a user message had
/// (`image_count`), so history chips are numbered.
fn image_labels(content: &Value) -> Vec<String> {
    let count = content
        .get("image_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    (1..=count).map(|n| format!("image {n}")).collect()
}

/// Stored chat content is `{"text": ...}`; anything else is shown as JSON.
fn content_text(content: &Value) -> String {
    match content.get("text").and_then(Value::as_str) {
        Some(text) => text.to_string(),
        None => match content {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        },
    }
}

/// A string field of a stored payload, else the payload text.
fn content_or(payload: &Value, name: &str) -> String {
    match payload.get(name).and_then(Value::as_str) {
        Some(text) => text.to_string(),
        None => content_text(payload),
    }
}

/// One-line summary of tool arguments: the first string field of an object
/// (e.g. a shell `command` or a `path`), else compact JSON.
pub fn args_preview(args: &Value) -> String {
    let raw = match args {
        Value::Object(map) => map
            .values()
            .find_map(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| args.to_string()),
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let single_line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() <= ARGS_PREVIEW_MAX {
        single_line
    } else {
        let mut out: String = single_line.chars().take(ARGS_PREVIEW_MAX - 1).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orchestrator_protocol::{PendingInputKind, WorkerEventKind, WorkerEventRecord};
    use serde_json::json;

    fn message(id: i64, role: ChatRole, content: Value) -> ChatMessage {
        ChatMessage {
            id,
            session_id: "s1".into(),
            role,
            content,
            created_at: id,
        }
    }

    fn text(delta: &str) -> AgentStreamEvent {
        AgentStreamEvent::TextDelta {
            delta: delta.into(),
        }
    }

    #[test]
    fn snapshot_maps_roles_to_entries_and_replaces_previous_stream() {
        let mut chat = ChatStream::default();
        chat.push_user("stale");

        chat.load_snapshot(
            "s1".into(),
            vec![
                message(1, ChatRole::User, json!({"text": "spawn a coder"})),
                message(2, ChatRole::Assistant, json!({"text": "Spawned w1."})),
                message(
                    3,
                    ChatRole::SystemNotice,
                    json!({"text": "w1 finished", "worker_id": "w1"}),
                ),
            ],
            true,
        );

        assert_eq!(chat.session_id.as_deref(), Some("s1"));
        assert!(chat.has_more);
        assert_eq!(
            chat.entries,
            [
                ChatEntry::user("spawn a coder"),
                ChatEntry::Assistant("Spawned w1.".into()),
                ChatEntry::Notice("w1 finished".into()),
            ]
        );
    }

    #[test]
    fn user_turns_keep_their_image_labels_from_snapshots_and_local_echo() {
        let mut chat = ChatStream::default();
        chat.load_snapshot(
            "s1".into(),
            vec![message(
                1,
                ChatRole::User,
                json!({"text": "look", "image_count": 2}),
            )],
            false,
        );
        assert_eq!(
            chat.entries,
            [ChatEntry::User {
                text: "look".into(),
                images: vec!["image 1".into(), "image 2".into()],
            }]
        );

        chat.push_user_with_images("and this", vec!["shot.png · 12 KB".into()]);
        assert_eq!(
            chat.entries[1],
            ChatEntry::User {
                text: "and this".into(),
                images: vec!["shot.png · 12 KB".into()],
            }
        );
        // The runtime echo of the text is still recognized.
        chat.apply_event(AgentStreamEvent::MessageEnd {
            role: ChatRole::User,
            text: "and this".into(),
        });
        assert_eq!(chat.entries.len(), 2);
    }

    #[test]
    fn text_and_thinking_deltas_stream_into_one_entry_each_until_message_end() {
        let mut chat = ChatStream::default();
        chat.push_user("hi");
        chat.apply_event(AgentStreamEvent::RunStart);
        assert!(chat.busy);
        chat.apply_event(AgentStreamEvent::ThinkingDelta {
            delta: "let me ".into(),
        });
        chat.apply_event(AgentStreamEvent::ThinkingDelta {
            delta: "think".into(),
        });
        chat.apply_event(text("Hel"));
        chat.apply_event(text("lo"));

        assert_eq!(
            chat.entries,
            [
                ChatEntry::user("hi"),
                ChatEntry::Thinking("let me think".into()),
                ChatEntry::Assistant("Hello".into()),
            ]
        );

        chat.apply_event(AgentStreamEvent::MessageEnd {
            role: ChatRole::Assistant,
            text: "Hello!".into(),
        });
        // A new message after message_end starts a new entry.
        chat.apply_event(text("Next"));
        chat.apply_event(AgentStreamEvent::TurnSettled { aborted: false });

        assert!(!chat.busy);
        assert_eq!(
            &chat.entries[2..],
            [
                ChatEntry::Assistant("Hello!".into()),
                ChatEntry::Assistant("Next".into()),
            ]
        );
    }

    #[test]
    fn message_end_without_deltas_adds_the_text_once_and_skips_empty_text() {
        let mut chat = ChatStream::default();
        chat.apply_event(AgentStreamEvent::MessageEnd {
            role: ChatRole::Assistant,
            text: String::new(),
        });
        chat.apply_event(AgentStreamEvent::MessageEnd {
            role: ChatRole::Assistant,
            text: "Done.".into(),
        });
        assert_eq!(chat.entries, [ChatEntry::Assistant("Done.".into())]);
    }

    #[test]
    fn tool_start_and_end_update_the_same_line() {
        let mut chat = ChatStream::default();
        chat.apply_event(AgentStreamEvent::ToolStart {
            call_id: "c1".into(),
            tool_name: "spawn_worker".into(),
            args: json!({"profile": "coder", "task": "fix\n tests"}),
        });
        chat.apply_event(AgentStreamEvent::ToolStart {
            call_id: "c2".into(),
            tool_name: "bash".into(),
            args: json!({"command": "cargo test"}),
        });
        assert_eq!(
            chat.entries[0],
            ChatEntry::Tool {
                call_id: "c1".into(),
                tool_name: "spawn_worker".into(),
                args: "coder".into(),
                state: ToolState::Running,
            }
        );

        chat.apply_event(AgentStreamEvent::ToolEnd {
            call_id: "c2".into(),
            tool_name: "bash".into(),
            is_error: true,
            output: "2 failed".into(),
            duration_ms: Some(1400),
        });

        assert!(matches!(
            chat.entries[0],
            ChatEntry::Tool {
                state: ToolState::Running,
                ..
            }
        ));
        assert_eq!(
            chat.entries[1],
            ChatEntry::Tool {
                call_id: "c2".into(),
                tool_name: "bash".into(),
                args: "cargo test".into(),
                state: ToolState::Done {
                    is_error: true,
                    duration_ms: Some(1400),
                },
            }
        );
    }

    #[test]
    fn system_notice_errors_and_aborted_turns_become_notices() {
        let mut chat = ChatStream::default();
        chat.apply_event(AgentStreamEvent::RunStart);
        chat.apply_event(AgentStreamEvent::ToolStart {
            call_id: "c1".into(),
            tool_name: "bash".into(),
            args: json!({"command": "sleep 99"}),
        });
        chat.apply_event(AgentStreamEvent::MessageEnd {
            role: ChatRole::SystemNotice,
            text: "worker w1 completed".into(),
        });
        chat.apply_event(AgentStreamEvent::Error {
            message: "rate limited".into(),
        });
        chat.apply_event(AgentStreamEvent::TurnSettled { aborted: true });

        assert!(!chat.busy);
        assert_eq!(
            &chat.entries[1..],
            [
                ChatEntry::Notice("worker w1 completed".into()),
                ChatEntry::Error("rate limited".into()),
                ChatEntry::Notice("turn aborted".into()),
            ]
        );
        // A tool still running when the turn settles is no longer shown as running.
        assert!(matches!(
            chat.entries[0],
            ChatEntry::Tool {
                state: ToolState::Done { is_error: true, .. },
                ..
            }
        ));
    }

    #[test]
    fn runtime_echo_of_the_local_user_message_is_not_duplicated() {
        let mut chat = ChatStream::default();
        chat.push_user("ping");
        chat.apply_event(AgentStreamEvent::MessageEnd {
            role: ChatRole::User,
            text: "ping".into(),
        });
        chat.apply_event(AgentStreamEvent::MessageEnd {
            role: ChatRole::User,
            text: "from another client".into(),
        });
        assert_eq!(
            chat.entries,
            [
                ChatEntry::user("ping"),
                ChatEntry::user("from another client"),
            ]
        );
    }

    #[test]
    fn args_preview_is_single_line_and_bounded() {
        assert_eq!(args_preview(&json!({"path": "src/a.rs"})), "src/a.rs");
        assert_eq!(args_preview(&json!({"n": 3})), r#"{"n":3}"#);
        assert_eq!(args_preview(&Value::Null), "");
        let long = args_preview(&json!({"command": "x ".repeat(200)}));
        assert_eq!(long.chars().count(), ARGS_PREVIEW_MAX);
        assert!(long.ends_with('…'));
    }

    fn event(seq: i64, kind: WorkerEventKind, payload: Value) -> WorkerEventRecord {
        WorkerEventRecord {
            id: seq,
            worker_id: "w1".into(),
            seq,
            kind,
            payload,
            created_at: seq,
        }
    }

    #[test]
    fn worker_history_maps_every_event_kind_to_stream_entries() {
        let mut stream = ChatStream::worker();
        stream.push_user("stale");
        stream.load_worker_history(vec![
            event(
                1,
                WorkerEventKind::Message,
                json!({"role": "user", "text": "fix the tests", "image_count": 1}),
            ),
            event(
                2,
                WorkerEventKind::Tool,
                json!({"phase": "start", "call_id": "c1", "tool_name": "bash",
                       "args": {"command": "cargo test"}}),
            ),
            event(
                3,
                WorkerEventKind::Tool,
                json!({"phase": "end", "call_id": "c1", "tool_name": "bash",
                       "is_error": true, "output": "2 failed", "duration_ms": 1400}),
            ),
            event(
                4,
                WorkerEventKind::Message,
                json!({"role": "assistant", "text": "Two tests fail."}),
            ),
            event(
                5,
                WorkerEventKind::InputRequest,
                json!({"request_id": "r1", "kind": "confirm", "prompt": "Edit common.rs?",
                       "options": null}),
            ),
            event(
                6,
                WorkerEventKind::InputResponse,
                json!({"request_id": "r1", "status": "answered", "response": true}),
            ),
            event(
                7,
                WorkerEventKind::Error,
                json!({"message": "rate limited"}),
            ),
            event(
                8,
                WorkerEventKind::Milestone,
                json!({"kind": "turn_settled", "aborted": true}),
            ),
            event(
                9,
                WorkerEventKind::State,
                json!({"event": "exited", "code": 1}),
            ),
            event(10, WorkerEventKind::State, json!({"event": "resumed"})),
        ]);

        assert_eq!(
            stream.entries,
            [
                ChatEntry::User {
                    text: "fix the tests".into(),
                    images: vec!["image 1".into()],
                },
                ChatEntry::Tool {
                    call_id: "c1".into(),
                    tool_name: "bash".into(),
                    args: "cargo test".into(),
                    state: ToolState::Done {
                        is_error: true,
                        duration_ms: Some(1400),
                    },
                },
                ChatEntry::Assistant("Two tests fail.".into()),
                ChatEntry::Asked("Edit common.rs?".into()),
                ChatEntry::Notice("input answered".into()),
                ChatEntry::Error("rate limited".into()),
                ChatEntry::Notice("turn aborted".into()),
                ChatEntry::Notice("worker runtime exited (code 1)".into()),
                ChatEntry::Notice("session resumed".into()),
            ]
        );
    }

    #[test]
    fn input_requests_show_where_they_happened_and_stored_answers_say_what_was_chosen() {
        let mut stream = ChatStream::default();
        stream.apply_event(AgentStreamEvent::NeedsInput {
            request_id: "r1".into(),
            input_kind: PendingInputKind::Select,
            prompt: "Which database?\nPick one.".into(),
            options: Some(vec!["sqlite".into()]),
        });
        assert_eq!(
            stream.entries,
            [ChatEntry::Asked("Which database?\nPick one.".into())]
        );

        let mut worker = ChatStream::worker();
        worker.load_worker_history(vec![
            event(
                1,
                WorkerEventKind::InputRequest,
                json!({"request_id": "r1", "kind": "select", "prompt": "Which?",
                       "options": ["a", "b"]}),
            ),
            event(
                2,
                WorkerEventKind::InputResponse,
                json!({"request_id": "r1", "status": "answered",
                       "response": {"kind": "selected", "value": "b"}}),
            ),
        ]);
        assert_eq!(
            worker.entries,
            [
                ChatEntry::Asked("Which?".into()),
                ChatEntry::Notice("input answered: b".into()),
            ]
        );
    }

    #[test]
    fn worker_history_is_ordered_by_seq_and_settles_or_keeps_running_tools() {
        let start = |seq, call: &str| {
            event(
                seq,
                WorkerEventKind::Tool,
                json!({"phase": "start", "call_id": call, "tool_name": "read",
                       "args": {"path": "a.rs"}}),
            )
        };
        let mut stream = ChatStream::worker();
        stream.load_worker_history(vec![
            start(3, "c2"),
            event(
                2,
                WorkerEventKind::Milestone,
                json!({"kind": "turn_settled", "aborted": false}),
            ),
            start(1, "c1"),
        ]);
        let states: Vec<&ToolState> = stream
            .entries
            .iter()
            .map(|entry| match entry {
                ChatEntry::Tool { state, .. } => state,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            states,
            [
                &ToolState::Done {
                    is_error: false,
                    duration_ms: None
                },
                &ToolState::Running,
            ],
            "a settled turn closes its tools; the newest one is still running"
        );
    }

    #[test]
    fn live_worker_events_continue_after_the_history_without_duplicating_the_echo() {
        let mut stream = ChatStream::worker();
        stream.load_worker_history(vec![event(
            1,
            WorkerEventKind::Message,
            json!({"role": "user", "text": "fix the tests"}),
        )]);
        stream.push_user("also lint");
        for live in [
            AgentStreamEvent::MessageEnd {
                role: ChatRole::User,
                text: "also lint".into(),
            },
            AgentStreamEvent::RunStart,
            text("On it."),
            AgentStreamEvent::Exited { code: None },
        ] {
            stream.apply_event(live);
        }
        assert!(!stream.busy);
        assert_eq!(
            stream.entries,
            [
                ChatEntry::user("fix the tests"),
                ChatEntry::user("also lint"),
                ChatEntry::Assistant("On it.".into()),
                ChatEntry::Notice("worker runtime exited (code unknown)".into()),
            ]
        );
        // The central stream keeps its own wording.
        let mut central = ChatStream::default();
        central.apply_event(AgentStreamEvent::Exited { code: Some(0) });
        assert_eq!(
            central.entries,
            [ChatEntry::Notice(
                "orchestrator runtime exited (code 0)".into()
            )]
        );
    }
}
