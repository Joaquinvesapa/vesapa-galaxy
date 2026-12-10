//! Pure client-side view state. It only mirrors what the daemon reports;
//! no orchestration logic lives here.

use orchestrator_protocol::{
    ClientMessage, DeliveryMode, PendingInputRecord, PendingInputStatus, ServerMessage,
    WorkerRecord,
};
use std::cell::Cell;
use std::fmt;
use std::sync::Arc;

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};

use crate::attach::{
    self, AttachError, Attachment, Clipboard, ClipboardContent, MAX_ATTACHMENTS, WlPaste,
};
use crate::chat::{ChatEntry, ChatStream};
use crate::client::{AuthInfo, ServerEvent};
use crate::composer::Composer;

/// Lines moved per PageUp/PageDown in the chat stream.
pub const SCROLL_PAGE: u16 = 10;
/// Lines moved per mouse-wheel tick in the chat stream.
pub const SCROLL_WHEEL: u16 = 3;

/// Snapshots requested on connect and on Ctrl-R: the daemon pushes none on its own.
pub fn refresh_requests() -> Vec<ClientMessage> {
    vec![
        ClientMessage::WorkerList,
        ClientMessage::ChatHistory {
            cursor: None,
            limit: None,
        },
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting { url: String },
    Connected { url: String, auth: AuthInfo },
    Failed { message: String },
    Disconnected { reason: String },
}

/// Shared clipboard behind [`Clipboard`]; equal only to clones of itself, so
/// `App` keeps comparing as plain view state.
#[derive(Clone)]
pub struct ClipboardHandle(pub Arc<dyn Clipboard>);

impl fmt::Debug for ClipboardHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClipboardHandle")
    }
}

impl PartialEq for ClipboardHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub connection: ConnectionState,
    /// Sorted by `updated_at` descending (most recent activity first).
    pub workers: Vec<WorkerRecord>,
    /// Open pending inputs only.
    pub pending_inputs: Vec<PendingInputRecord>,
    pub selected_worker_id: Option<String>,
    pub chat: ChatStream,
    pub composer: Composer,
    /// Images to send with the next message (chips above the composer).
    pub attachments: Vec<Attachment>,
    /// Read on Ctrl+V; `wl-paste` unless replaced with [`App::with_clipboard`].
    pub clipboard: ClipboardHandle,
    /// Images pasted from the clipboard so far, for their `pasted-N` names.
    pasted_images: usize,
    /// The worker drawer above the composer (Tab).
    pub drawer_open: bool,
    /// Lines scrolled up from the newest chat output; 0 follows the stream.
    pub stream_scroll: u16,
    /// Highest useful `stream_scroll`, recorded by the last render (the
    /// stream's line count is only known there). `u16::MAX` until then.
    pub stream_max_scroll: Cell<u16>,
    pub last_error: Option<String>,
    pub should_quit: bool,
}

impl App {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            connection: ConnectionState::Connecting { url: url.into() },
            workers: Vec::new(),
            pending_inputs: Vec::new(),
            selected_worker_id: None,
            chat: ChatStream::default(),
            composer: Composer::default(),
            attachments: Vec::new(),
            clipboard: ClipboardHandle(Arc::new(WlPaste)),
            pasted_images: 0,
            drawer_open: false,
            stream_scroll: 0,
            stream_max_scroll: Cell::new(u16::MAX),
            last_error: None,
            should_quit: false,
        }
    }

    /// Replaces the clipboard read by Ctrl+V (tests use a fake).
    pub fn with_clipboard(mut self, clipboard: Arc<dyn Clipboard>) -> Self {
        self.clipboard = ClipboardHandle(clipboard);
        self
    }

    pub fn on_connected(&mut self, auth: AuthInfo) {
        let url = match &self.connection {
            ConnectionState::Connecting { url } | ConnectionState::Connected { url, .. } => {
                url.clone()
            }
            _ => String::new(),
        };
        self.connection = ConnectionState::Connected { url, auth };
        self.last_error = None;
    }

    pub fn on_connect_failed(&mut self, message: impl Into<String>) {
        self.connection = ConnectionState::Failed {
            message: message.into(),
        };
    }

    pub fn on_server_event(&mut self, event: ServerEvent) {
        match event {
            ServerEvent::Message(message) => self.apply(message),
            ServerEvent::Invalid(reason) => {
                self.last_error = Some(format!("invalid daemon frame: {reason}"));
            }
            ServerEvent::Closed(reason) => {
                self.connection = ConnectionState::Disconnected { reason };
            }
        }
    }

    /// Applies one daemon message to the view state.
    pub fn apply(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::AuthError { message } => {
                self.connection = ConnectionState::Failed { message };
            }
            ServerMessage::WorkerSnapshot {
                workers,
                pending_inputs,
            } => {
                self.workers = workers;
                self.sort_workers();
                self.pending_inputs = pending_inputs
                    .into_iter()
                    .filter(|input| input.status == PendingInputStatus::Open)
                    .collect();
                self.normalize_selection();
            }
            ServerMessage::WorkerUpdated { worker } => {
                match self.workers.iter_mut().find(|w| w.id == worker.id) {
                    Some(existing) => *existing = worker,
                    None => self.workers.push(worker),
                }
                self.sort_workers();
                self.normalize_selection();
            }
            ServerMessage::WorkerDismissed { worker_id } => {
                let prev_idx = self.selected_index();
                self.workers.retain(|w| w.id != worker_id);
                self.pending_inputs.retain(|p| p.worker_id != worker_id);
                if self.selected_index().is_none() {
                    self.selected_worker_id = if self.workers.is_empty() {
                        None
                    } else if let Some(idx) = prev_idx {
                        let clamped = idx.min(self.workers.len() - 1);
                        Some(self.workers[clamped].id.clone())
                    } else {
                        self.workers.first().map(|w| w.id.clone())
                    };
                }
            }
            ServerMessage::WorkerNeedsInput { input } => {
                if input.status == PendingInputStatus::Open
                    && !self.pending_inputs.iter().any(|p| p.id == input.id)
                {
                    self.pending_inputs.push(input);
                }
            }
            ServerMessage::WorkerInputResolved { request_id, .. } => {
                self.pending_inputs.retain(|p| p.id != request_id);
            }
            ServerMessage::ChatSnapshot {
                session_id,
                messages,
                has_more,
                ..
            } => self.chat.load_snapshot(session_id, messages, has_more),
            ServerMessage::ChatEvent { event } => self.chat.apply_event(event),
            ServerMessage::Error { code, message } => {
                if code == "chat_send_failed" {
                    self.chat
                        .entries
                        .push(ChatEntry::Error(format!("message not sent: {message}")));
                }
                self.last_error = Some(format!("{code}: {message}"));
            }
            // Direct worker streams and profiles arrive in later sub-phases.
            _ => {}
        }
    }

    /// Handles a key press; returns the messages to send to the daemon.
    ///
    /// The composer always has focus: printable keys are typed, Enter sends,
    /// Shift/Alt+Enter insert a newline, Tab toggles the worker drawer,
    /// Esc aborts a running turn (else clears the composer), Ctrl-C quits,
    /// Ctrl+V pastes from the clipboard (images become attachments), Ctrl+X
    /// or Backspace on an empty composer drops the last attachment.
    pub fn on_key(&mut self, key: KeyEvent) -> Vec<ClientMessage> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let newline = key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('c') if ctrl => self.should_quit = true,
            KeyCode::Char('v') if ctrl => self.paste_clipboard(),
            KeyCode::Char('x') if ctrl => {
                self.attachments.pop();
            }
            KeyCode::Backspace if self.composer.text().is_empty() => {
                self.attachments.pop();
            }
            KeyCode::Char('r') if ctrl => {
                if self.is_connected() {
                    return refresh_requests();
                }
            }
            KeyCode::Enter if newline => self.composer.insert_char('\n'),
            KeyCode::Enter => return self.send_composer(),
            KeyCode::Esc => {
                if self.chat.busy && self.is_connected() {
                    return vec![ClientMessage::ChatAbort];
                }
                self.composer.clear();
            }
            KeyCode::Tab => self.drawer_open = !self.drawer_open,
            KeyCode::Down if self.drawer_open => self.move_selection(1),
            KeyCode::Up if self.drawer_open => self.move_selection(-1),
            KeyCode::PageUp => self.scroll_up(SCROLL_PAGE),
            KeyCode::PageDown => self.scroll_down(SCROLL_PAGE),
            KeyCode::Backspace => self.composer.backspace(),
            KeyCode::Delete => self.composer.delete(),
            KeyCode::Left => self.composer.left(),
            KeyCode::Right => self.composer.right(),
            KeyCode::Home => self.composer.home(),
            KeyCode::End => self.composer.end(),
            KeyCode::Char(c) if !ctrl => self.composer.insert_char(c),
            _ => {}
        }
        Vec::new()
    }

    /// Handles a mouse event: the wheel scrolls the chat stream; everything
    /// else is ignored. Returns the messages to send (none today), like `on_key`.
    pub fn on_mouse(&mut self, mouse: MouseEvent) -> Vec<ClientMessage> {
        match mouse.kind {
            MouseEventKind::ScrollUp => self.scroll_up(SCROLL_WHEEL),
            MouseEventKind::ScrollDown => self.scroll_down(SCROLL_WHEEL),
            _ => {}
        }
        Vec::new()
    }

    /// Scrolls back, never past the top of the rendered stream, so scrolling
    /// down again moves the view on the first tick.
    fn scroll_up(&mut self, lines: u16) {
        self.stream_scroll = self
            .stream_scroll
            .saturating_add(lines)
            .min(self.stream_max_scroll.get());
    }

    /// Scrolls toward the newest output; 0 follows the stream again.
    fn scroll_down(&mut self, lines: u16) {
        self.stream_scroll = self.stream_scroll.saturating_sub(lines);
    }

    /// Bracketed paste goes into the composer verbatim (newlines included),
    /// unless it names image files: those are attached instead.
    pub fn on_paste(&mut self, text: &str) {
        let Some(paths) = attach::image_paths(text) else {
            self.composer.insert_str(text);
            return;
        };
        for path in paths {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let result = std::fs::read(&path)
                .map_err(|err| AttachError::Io(format!("{name}: {err}")))
                .and_then(|raw| attach::prepare(name, &raw));
            if !self.attach(result) {
                break;
            }
        }
    }

    /// Ctrl+V: terminals only paste text, so the clipboard is read directly.
    /// This blocks the UI for at most the `wl-paste` timeout.
    fn paste_clipboard(&mut self) {
        match attach::read_clipboard(self.clipboard.0.as_ref()) {
            Ok(ClipboardContent::Image { mime_type, bytes }) => {
                let extension = mime_type.strip_prefix("image/").unwrap_or("png");
                let extension = if extension == "jpeg" {
                    "jpg"
                } else {
                    extension
                };
                let name = format!("pasted-{}.{extension}", self.pasted_images + 1);
                if self.attach(attach::prepare(name, &bytes)) {
                    self.pasted_images += 1;
                }
            }
            Ok(ClipboardContent::Text(text)) => self.on_paste(&text),
            Ok(ClipboardContent::Empty) => {
                self.last_error = Some("clipboard is empty".into());
            }
            Err(err) => self.last_error = Some(format!("clipboard: {err}")),
        }
    }

    /// Adds a prepared image, or reports why it was not attached.
    fn attach(&mut self, result: Result<Attachment, AttachError>) -> bool {
        let result = result.and_then(|attachment| {
            if self.attachments.len() >= MAX_ATTACHMENTS {
                Err(AttachError::TooMany)
            } else {
                Ok(attachment)
            }
        });
        match result {
            Ok(attachment) => {
                self.attachments.push(attachment);
                self.last_error = None;
                true
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
                false
            }
        }
    }

    pub fn is_connected(&self) -> bool {
        matches!(self.connection, ConnectionState::Connected { .. })
    }

    fn send_composer(&mut self) -> Vec<ClientMessage> {
        if (self.composer.is_blank() && self.attachments.is_empty()) || !self.is_connected() {
            return Vec::new();
        }
        let text = self.composer.take();
        let attachments = std::mem::take(&mut self.attachments);
        self.chat.push_user_with_images(
            text.clone(),
            attachments.iter().map(Attachment::label).collect(),
        );
        self.stream_scroll = 0;
        self.last_error = None;
        vec![ClientMessage::ChatSend {
            text,
            images: attachments.iter().map(Attachment::to_protocol).collect(),
            delivery_mode: DeliveryMode::Default,
        }]
    }

    pub fn selected_index(&self) -> Option<usize> {
        let id = self.selected_worker_id.as_deref()?;
        self.workers.iter().position(|w| w.id == id)
    }

    pub fn pending_count(&self, worker_id: &str) -> usize {
        self.pending_inputs
            .iter()
            .filter(|p| p.worker_id == worker_id)
            .count()
    }

    fn sort_workers(&mut self) {
        self.workers.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    /// Keeps the selection on the same worker id; falls back to the first row.
    fn normalize_selection(&mut self) {
        if self.selected_index().is_none() {
            self.selected_worker_id = self.workers.first().map(|w| w.id.clone());
        }
    }

    fn move_selection(&mut self, delta: isize) {
        if self.workers.is_empty() {
            return;
        }
        let current = self.selected_index().unwrap_or(0) as isize;
        let last = self.workers.len() as isize - 1;
        let next = (current + delta).clamp(0, last) as usize;
        self.selected_worker_id = Some(self.workers[next].id.clone());
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::chat::ChatEntry;
    use orchestrator_protocol::{
        AgentStreamEvent, ChatMessage, ChatRole, DeliveryMode, PendingInputKind, WorkerStatus,
    };
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    pub(crate) fn worker(id: &str, status: WorkerStatus, updated_at: i64) -> WorkerRecord {
        WorkerRecord {
            id: id.into(),
            label: format!("label-{id}"),
            profile_id: "coder".into(),
            runtime: "gentle-shell".into(),
            model: None,
            cwd: None,
            status,
            session_ref: None,
            latest_summary: format!("summary of {id}"),
            created_at: 0,
            updated_at,
        }
    }

    pub(crate) fn pending(id: &str, worker_id: &str) -> PendingInputRecord {
        PendingInputRecord {
            id: id.into(),
            worker_id: worker_id.into(),
            kind: PendingInputKind::Confirm,
            prompt: "Proceed?".into(),
            options: None,
            status: PendingInputStatus::Open,
            answer: None,
            created_at: 0,
            resolved_at: None,
        }
    }

    fn connected() -> App {
        let mut app = App::new("ws://127.0.0.1:4390/ws");
        app.on_connected(AuthInfo {
            version: "1".into(),
            daemon_id: "d1".into(),
        });
        app
    }

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            assert_eq!(app.on_key(press(KeyCode::Char(c))), vec![]);
        }
    }

    fn ids(app: &App) -> Vec<&str> {
        app.workers.iter().map(|w| w.id.as_str()).collect()
    }

    #[test]
    fn snapshot_replaces_workers_sorted_by_recent_activity_and_keeps_open_inputs() {
        let mut app = connected();
        let mut answered = pending("p2", "a");
        answered.status = PendingInputStatus::Answered;

        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("a", WorkerStatus::Idle, 10),
                worker("b", WorkerStatus::Running, 30),
                worker("c", WorkerStatus::Completed, 20),
            ],
            pending_inputs: vec![pending("p1", "a"), answered],
        });

        assert_eq!(ids(&app), ["b", "c", "a"]);
        assert_eq!(app.pending_inputs.len(), 1);
        assert_eq!(app.pending_count("a"), 1);
        assert_eq!(app.selected_worker_id.as_deref(), Some("b"));
    }

    #[test]
    fn worker_updated_upserts_and_selection_follows_the_same_worker() {
        let mut app = connected();
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("a", WorkerStatus::Idle, 20),
                worker("b", WorkerStatus::Idle, 10),
            ],
            pending_inputs: vec![],
        });
        app.on_key(press(KeyCode::Tab));
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.selected_worker_id.as_deref(), Some("b"));

        app.apply(ServerMessage::WorkerUpdated {
            worker: worker("b", WorkerStatus::Running, 50),
        });
        app.apply(ServerMessage::WorkerUpdated {
            worker: worker("new", WorkerStatus::Starting, 40),
        });

        assert_eq!(ids(&app), ["b", "new", "a"]);
        assert_eq!(app.workers[0].status, WorkerStatus::Running);
        assert_eq!(app.selected_worker_id.as_deref(), Some("b"));
    }

    #[test]
    fn needs_input_is_deduplicated_and_removed_when_resolved() {
        let mut app = connected();
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("p1", "a"),
        });
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("p1", "a"),
        });
        assert_eq!(app.pending_count("a"), 1);

        app.apply(ServerMessage::WorkerInputResolved {
            worker_id: "a".into(),
            request_id: "p1".into(),
            status: PendingInputStatus::Answered,
        });
        assert_eq!(app.pending_count("a"), 0);
    }

    #[test]
    fn selection_is_clamped_to_list_bounds() {
        let mut app = connected();
        app.on_key(press(KeyCode::Tab));
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.selected_worker_id, None);

        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("a", WorkerStatus::Idle, 2),
                worker("b", WorkerStatus::Idle, 1),
            ],
            pending_inputs: vec![],
        });
        app.on_key(press(KeyCode::Up));
        assert_eq!(app.selected_index(), Some(0));
        for _ in 0..5 {
            app.on_key(press(KeyCode::Down));
        }
        assert_eq!(app.selected_index(), Some(1));
    }

    #[test]
    fn ctrl_r_refreshes_workers_and_chat_only_when_connected() {
        let mut app = App::new("ws://127.0.0.1:4390/ws");
        assert_eq!(app.on_key(ctrl('r')), vec![]);

        let mut app = connected();
        assert_eq!(app.on_key(ctrl('r')), refresh_requests());
        assert_eq!(
            app.composer.text(),
            "",
            "Ctrl-R is not typed into the composer"
        );
    }

    #[test]
    fn ctrl_c_quits_and_former_shortcuts_type_into_the_composer() {
        let mut app = connected();
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("a", WorkerStatus::Idle, 2),
                worker("b", WorkerStatus::Idle, 1),
            ],
            pending_inputs: vec![],
        });
        for c in ['q', 'j', 'k', 'r'] {
            assert_eq!(app.on_key(press(KeyCode::Char(c))), vec![]);
        }
        assert!(!app.should_quit);
        assert_eq!(app.composer.text(), "qjkr");
        assert_eq!(app.selected_worker_id.as_deref(), Some("a"));

        app.on_key(ctrl('c'));
        assert!(app.should_quit);
    }

    #[test]
    fn key_release_events_are_ignored() {
        let mut app = connected();
        let mut key = ctrl('c');
        key.kind = KeyEventKind::Release;
        app.on_key(key);
        assert!(!app.should_quit);
    }

    #[test]
    fn enter_sends_chat_echoes_the_message_and_clears_the_composer() {
        let mut app = connected();
        app.last_error = Some("old".into());
        app.stream_scroll = 4;
        type_text(&mut app, "spawn a coder");

        let sent = app.on_key(press(KeyCode::Enter));

        assert_eq!(
            sent,
            vec![ClientMessage::ChatSend {
                text: "spawn a coder".into(),
                images: vec![],
                delivery_mode: DeliveryMode::Default,
            }]
        );
        assert_eq!(app.composer.text(), "");
        assert_eq!(app.chat.entries, [ChatEntry::user("spawn a coder")]);
        assert_eq!(app.last_error, None);
        assert_eq!(
            app.stream_scroll, 0,
            "sending jumps back to the newest output"
        );
    }

    #[test]
    fn enter_ignores_blank_input_and_keeps_text_while_disconnected() {
        let mut app = connected();
        type_text(&mut app, "   ");
        assert_eq!(app.on_key(press(KeyCode::Enter)), vec![]);
        assert!(app.chat.entries.is_empty());

        let mut app = App::new("ws://127.0.0.1:4390/ws");
        type_text(&mut app, "hello");
        assert_eq!(app.on_key(press(KeyCode::Enter)), vec![]);
        assert_eq!(app.composer.text(), "hello");
        assert!(app.chat.entries.is_empty());
    }

    #[test]
    fn shift_enter_and_alt_enter_insert_a_newline() {
        let mut app = connected();
        type_text(&mut app, "a");
        assert_eq!(
            app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)),
            vec![]
        );
        type_text(&mut app, "b");
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
        type_text(&mut app, "c");
        assert_eq!(app.composer.text(), "a\nb\nc");

        let sent = app.on_key(press(KeyCode::Enter));
        assert!(matches!(&sent[..], [ClientMessage::ChatSend { text, .. }] if text == "a\nb\nc"));
    }

    #[test]
    fn esc_aborts_a_running_turn_otherwise_clears_the_composer() {
        let mut app = connected();
        type_text(&mut app, "draft");
        assert_eq!(app.on_key(press(KeyCode::Esc)), vec![]);
        assert_eq!(app.composer.text(), "");
        assert!(!app.should_quit, "Esc never quits");

        app.apply(ServerMessage::ChatEvent {
            event: AgentStreamEvent::RunStart,
        });
        type_text(&mut app, "keep me");
        assert_eq!(
            app.on_key(press(KeyCode::Esc)),
            vec![ClientMessage::ChatAbort]
        );
        assert_eq!(app.composer.text(), "keep me");
    }

    #[test]
    fn tab_toggles_the_drawer_and_arrows_select_only_while_it_is_open() {
        let mut app = connected();
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("a", WorkerStatus::Idle, 2),
                worker("b", WorkerStatus::Idle, 1),
            ],
            pending_inputs: vec![],
        });
        assert!(!app.drawer_open);
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.selected_worker_id.as_deref(), Some("a"));

        app.on_key(press(KeyCode::Tab));
        assert!(app.drawer_open);
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.selected_worker_id.as_deref(), Some("b"));
        app.on_key(press(KeyCode::Up));
        assert_eq!(app.selected_worker_id.as_deref(), Some("a"));

        app.on_key(press(KeyCode::Tab));
        assert!(!app.drawer_open);
        assert_eq!(app.composer.text(), "");
    }

    #[test]
    fn composer_editing_keys_and_paste() {
        let mut app = connected();
        type_text(&mut app, "helo");
        app.on_key(press(KeyCode::Left));
        type_text(&mut app, "l");
        app.on_key(press(KeyCode::End));
        app.on_key(press(KeyCode::Backspace));
        app.on_key(press(KeyCode::Home));
        app.on_key(press(KeyCode::Delete));
        assert_eq!(app.composer.text(), "ell");

        app.on_paste("one\r\ntwo");
        assert_eq!(app.composer.text(), "one\ntwoell");
    }

    use crate::attach::tests::{FakeClipboard, png};
    use crate::attach::{Attachment, MAX_ATTACHMENTS};
    use base64::Engine;
    use std::sync::Arc;

    fn with_clipboard(clipboard: FakeClipboard) -> App {
        connected().with_clipboard(Arc::new(clipboard))
    }

    fn image(name: &str) -> Attachment {
        Attachment {
            name: name.into(),
            mime_type: "image/png".into(),
            bytes: png(2, 2),
        }
    }

    #[test]
    fn ctrl_v_attaches_a_clipboard_image_without_typing() {
        let raw = png(4, 4);
        let mut app = with_clipboard(FakeClipboard::with("image/png", &raw));
        type_text(&mut app, "see");
        assert_eq!(app.on_key(ctrl('v')), vec![]);
        assert_eq!(app.composer.text(), "see");
        assert_eq!(
            app.attachments,
            [Attachment {
                name: "pasted-1.png".into(),
                mime_type: "image/png".into(),
                bytes: raw,
            }]
        );
        assert_eq!(app.last_error, None);
    }

    #[test]
    fn ctrl_v_pastes_clipboard_text_and_image_paths() {
        let mut app = with_clipboard(FakeClipboard::with("text/plain", b"hello"));
        app.on_key(ctrl('v'));
        assert_eq!(app.composer.text(), "hello");
        assert!(app.attachments.is_empty());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        std::fs::write(&path, png(3, 3)).unwrap();
        let uri = format!("file://{}\n", path.display());
        let mut app = with_clipboard(FakeClipboard::with("text/uri-list", uri.as_bytes()));
        app.on_key(ctrl('v'));
        assert_eq!(app.composer.text(), "");
        assert_eq!(app.attachments.len(), 1);
        assert_eq!(app.attachments[0].name, "shot.png");
    }

    #[test]
    fn ctrl_v_with_an_empty_or_broken_clipboard_only_reports_it() {
        let mut app = with_clipboard(FakeClipboard::default());
        type_text(&mut app, "draft");
        app.on_key(ctrl('v'));
        assert_eq!(app.last_error.as_deref(), Some("clipboard is empty"));
        assert_eq!(app.composer.text(), "draft");
        assert!(app.attachments.is_empty());

        let mut app = with_clipboard(FakeClipboard {
            fail: Some("wl-paste not found".into()),
            ..FakeClipboard::default()
        });
        app.on_key(ctrl('v'));
        assert_eq!(
            app.last_error.as_deref(),
            Some("clipboard: wl-paste not found")
        );
        assert!(app.attachments.is_empty());
    }

    #[test]
    fn pasting_an_image_path_attaches_it_and_bad_images_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        std::fs::write(&path, png(3, 3)).unwrap();
        let mut app = connected();
        app.on_paste(&path.display().to_string());
        assert_eq!(app.composer.text(), "");
        assert_eq!(app.attachments.len(), 1);

        let fake = dir.path().join("fake.png");
        std::fs::write(&fake, b"not an image").unwrap();
        app.on_paste(&fake.display().to_string());
        assert_eq!(app.attachments.len(), 1);
        assert_eq!(
            app.last_error.as_deref(),
            Some("fake.png is not a png, jpeg or webp image")
        );
        assert_eq!(app.composer.text(), "");
    }

    #[test]
    fn ctrl_x_and_backspace_on_an_empty_composer_remove_the_last_attachment() {
        let mut app = connected();
        app.attachments = vec![image("a.png"), image("b.png"), image("c.png")];
        app.on_key(ctrl('x'));
        assert_eq!(app.attachments, [image("a.png"), image("b.png")]);

        type_text(&mut app, "hi");
        app.on_key(press(KeyCode::Backspace));
        assert_eq!(app.composer.text(), "h", "Backspace still edits text");
        assert_eq!(app.attachments.len(), 2);
        app.on_key(press(KeyCode::Backspace));
        app.on_key(press(KeyCode::Backspace));
        assert_eq!(app.attachments, [image("a.png")]);
        assert_eq!(app.composer.text(), "");
    }

    #[test]
    fn attachments_are_capped_per_message() {
        let mut app = with_clipboard(FakeClipboard::with("image/png", &png(2, 2)));
        for _ in 0..MAX_ATTACHMENTS + 1 {
            app.on_key(ctrl('v'));
        }
        assert_eq!(app.attachments.len(), MAX_ATTACHMENTS);
        assert_eq!(
            app.last_error.as_deref(),
            Some("at most 4 images per message")
        );
    }

    #[test]
    fn enter_sends_images_with_the_text_and_clears_attachments() {
        let mut app = connected();
        app.attachments = vec![image("a.png")];
        type_text(&mut app, "look");
        let sent = app.on_key(press(KeyCode::Enter));
        let [ClientMessage::ChatSend { text, images, .. }] = &sent[..] else {
            panic!("{sent:?}");
        };
        assert_eq!(text, "look");
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime_type, "image/png");
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(&images[0].data_base64)
                .unwrap(),
            png(2, 2)
        );
        assert!(app.attachments.is_empty());
        assert_eq!(
            app.chat.entries,
            [ChatEntry::User {
                text: "look".into(),
                images: vec![image("a.png").label()],
            }]
        );

        // Images alone are enough to send.
        app.attachments = vec![image("b.png")];
        let sent = app.on_key(press(KeyCode::Enter));
        assert!(
            matches!(&sent[..], [ClientMessage::ChatSend { text, images, .. }]
            if text.is_empty() && images.len() == 1)
        );

        // Disconnected: nothing is sent and the attachments stay.
        let mut app = App::new("ws://127.0.0.1:4390/ws");
        app.attachments = vec![image("c.png")];
        assert_eq!(app.on_key(press(KeyCode::Enter)), vec![]);
        assert_eq!(app.attachments.len(), 1);
    }

    #[test]
    fn page_keys_scroll_the_stream_and_clamp_at_the_bottom() {
        let mut app = connected();
        app.on_key(press(KeyCode::PageUp));
        app.on_key(press(KeyCode::PageUp));
        assert_eq!(app.stream_scroll, 2 * SCROLL_PAGE);
        app.on_key(press(KeyCode::PageDown));
        app.on_key(press(KeyCode::PageDown));
        app.on_key(press(KeyCode::PageDown));
        assert_eq!(app.stream_scroll, 0);
    }

    fn mouse(kind: MouseEventKind) -> MouseEvent {
        MouseEvent {
            kind,
            column: 10,
            row: 3,
            modifiers: KeyModifiers::NONE,
        }
    }

    #[test]
    fn mouse_wheel_scrolls_the_stream_and_clamps_at_the_bottom() {
        let mut app = connected();
        assert_eq!(app.on_mouse(mouse(MouseEventKind::ScrollUp)), vec![]);
        app.on_mouse(mouse(MouseEventKind::ScrollUp));
        assert_eq!(app.stream_scroll, 2 * SCROLL_WHEEL);
        assert_eq!(SCROLL_WHEEL, 3);

        app.on_mouse(mouse(MouseEventKind::ScrollDown));
        assert_eq!(app.stream_scroll, SCROLL_WHEEL);
        app.on_mouse(mouse(MouseEventKind::ScrollDown));
        app.on_mouse(mouse(MouseEventKind::ScrollDown));
        assert_eq!(app.stream_scroll, 0, "back to following the stream");
    }

    #[test]
    fn other_mouse_events_change_nothing() {
        let mut app = connected();
        type_text(&mut app, "draft");
        app.stream_scroll = 4;
        let before = app.clone();
        for kind in [
            MouseEventKind::Moved,
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::ScrollLeft,
            MouseEventKind::ScrollRight,
        ] {
            assert_eq!(app.on_mouse(mouse(kind)), vec![]);
        }
        assert_eq!(app, before);
    }

    #[test]
    fn scrolling_up_stops_at_the_rendered_top() {
        let mut app = connected();
        app.stream_max_scroll.set(7);
        for _ in 0..5 {
            app.on_mouse(mouse(MouseEventKind::ScrollUp));
        }
        assert_eq!(app.stream_scroll, 7, "wheel never scrolls past the top");
        app.on_key(press(KeyCode::PageUp));
        assert_eq!(app.stream_scroll, 7, "PgUp never scrolls past the top");
        app.on_mouse(mouse(MouseEventKind::ScrollDown));
        assert_eq!(app.stream_scroll, 4, "one tick down moves the view at once");
    }

    #[test]
    fn chat_snapshot_and_events_feed_the_stream() {
        let mut app = connected();
        app.apply(ServerMessage::ChatSnapshot {
            session_id: "s1".into(),
            messages: vec![ChatMessage {
                id: 1,
                session_id: "s1".into(),
                role: ChatRole::User,
                content: serde_json::json!({"text": "hi"}),
                created_at: 1,
            }],
            has_more: false,
            next_cursor: None,
        });
        app.apply(ServerMessage::ChatEvent {
            event: AgentStreamEvent::RunStart,
        });
        app.apply(ServerMessage::ChatEvent {
            event: AgentStreamEvent::TextDelta {
                delta: "hello".into(),
            },
        });
        assert!(app.chat.busy);
        assert_eq!(
            app.chat.entries,
            [ChatEntry::user("hi"), ChatEntry::Assistant("hello".into()),]
        );
    }

    #[test]
    fn failed_chat_send_is_reported_in_the_stream_and_the_status_strip() {
        let mut app = connected();
        type_text(&mut app, "ping");
        app.on_key(press(KeyCode::Enter));
        app.apply(ServerMessage::Error {
            code: "chat_send_failed".into(),
            message: "default runtime 'gentle-shell' is not registered".into(),
        });
        assert_eq!(
            app.chat.entries.last(),
            Some(&ChatEntry::Error(
                "message not sent: default runtime 'gentle-shell' is not registered".into()
            ))
        );
        assert!(
            app.last_error
                .as_deref()
                .unwrap()
                .starts_with("chat_send_failed")
        );
    }

    #[test]
    fn daemon_errors_and_disconnects_are_surfaced() {
        let mut app = connected();
        app.apply(ServerMessage::Error {
            code: "invalid_message".into(),
            message: "bad".into(),
        });
        assert_eq!(app.last_error.as_deref(), Some("invalid_message: bad"));

        app.on_server_event(ServerEvent::Closed("connection lost".into()));
        assert_eq!(
            app.connection,
            ConnectionState::Disconnected {
                reason: "connection lost".into()
            }
        );
    }

    #[test]
    fn worker_dismissed_removes_worker_and_pending_inputs_and_clamps_selection() {
        let mut app = connected();
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("a", WorkerStatus::Completed, 30),
                worker("b", WorkerStatus::Stopped, 20),
                worker("c", WorkerStatus::Failed, 10),
            ],
            pending_inputs: vec![
                pending("p-a", "a"),
                pending("p-b", "b"),
                pending("p-c", "c"),
            ],
        });
        assert_eq!(ids(&app), ["a", "b", "c"]);

        // Select the last row ("c"), then dismiss it -> clamps selection to new last row ("b").
        app.on_key(press(KeyCode::Tab));
        app.on_key(press(KeyCode::Down));
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.selected_worker_id.as_deref(), Some("c"));

        app.apply(ServerMessage::WorkerDismissed {
            worker_id: "c".into(),
        });
        assert_eq!(ids(&app), ["a", "b"]);
        assert_eq!(app.pending_count("c"), 0);
        assert_eq!(app.pending_count("a"), 1);
        assert_eq!(app.pending_count("b"), 1);
        assert_eq!(app.selected_worker_id.as_deref(), Some("b"));
        assert_eq!(app.selected_index(), Some(1));

        // Dismissing a non-selected row ("a") keeps selection on "b".
        app.apply(ServerMessage::WorkerDismissed {
            worker_id: "a".into(),
        });
        assert_eq!(ids(&app), ["b"]);
        assert_eq!(app.pending_count("a"), 0);
        assert_eq!(app.selected_worker_id.as_deref(), Some("b"));
        assert_eq!(app.selected_index(), Some(0));

        // Dismissing the last remaining worker clears selection and inputs.
        app.apply(ServerMessage::WorkerDismissed {
            worker_id: "b".into(),
        });
        assert!(app.workers.is_empty());
        assert!(app.pending_inputs.is_empty());
        assert_eq!(app.selected_worker_id, None);
        assert_eq!(app.selected_index(), None);

        // Dismissing a selected middle row keeps selection at the same index (the next row).
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("x", WorkerStatus::Completed, 30),
                worker("y", WorkerStatus::Stopped, 20),
                worker("z", WorkerStatus::Failed, 10),
            ],
            pending_inputs: vec![],
        });
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.selected_worker_id.as_deref(), Some("y"));
        app.apply(ServerMessage::WorkerDismissed {
            worker_id: "y".into(),
        });
        assert_eq!(ids(&app), ["x", "z"]);
        assert_eq!(app.selected_worker_id.as_deref(), Some("z"));
        assert_eq!(app.selected_index(), Some(1));
    }
}
