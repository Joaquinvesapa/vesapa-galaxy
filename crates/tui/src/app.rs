//! Pure client-side view state. It only mirrors what the daemon reports;
//! no orchestration logic lives here.

use orchestrator_protocol::{
    ClientMessage, ContextUsage, DeliveryMode, ModelInfo, PendingInputRecord, PendingInputStatus,
    ServerMessage, WorkerRecord, WorkerStatus,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};

use crate::ask::{self, AskBox, Choice, Prompt};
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
    Connecting {
        url: String,
    },
    Connected {
        url: String,
        auth: AuthInfo,
    },
    Failed {
        message: String,
    },
    Disconnected {
        reason: String,
    },
    /// The next connection attempt starts in `delay_ms` (or on Ctrl-R).
    Reconnecting {
        attempt: u32,
        delay_ms: u64,
        reason: String,
    },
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

/// The direct worker view: one worker's stream replaces the central chat
/// until the user goes back. The central draft is parked meanwhile, so a
/// half-written message is never sent to the wrong agent.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerView {
    pub worker_id: String,
    /// `worker.history`, then live `worker.event`.
    pub stream: ChatStream,
    /// Ctrl+K was pressed once; a second press sends `worker.stop`.
    pub stop_armed: bool,
    central_composer: Composer,
    central_attachments: Vec<Attachment>,
    central_scroll: u16,
}

/// Target affected by the interactive model/thinking picker (`Ctrl+P` / `/model`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelPickerTarget {
    Central,
    Worker { worker_id: String, label: String },
    DefaultWorker,
}

/// State of the searchable Noir model + thinking selector overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPicker {
    pub target: ModelPickerTarget,
    pub query: String,
    pub selected: usize,
    pub thinking: Option<String>,
    pub loading: bool,
}

const DEFAULT_THINKING_OPTIONS: &[&str] = &["off", "low", "medium", "high", "xhigh", "max"];

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub connection: ConnectionState,
    /// The daemon URL in use; discovery may change it between attempts.
    pub url: String,
    /// Ctrl-R while disconnected: the UI loop wakes the reconnect wait.
    pub reconnect_requested: bool,
    /// Sorted by `updated_at` descending (most recent activity first).
    pub workers: Vec<WorkerRecord>,
    /// Open pending inputs of workers only.
    pub pending_inputs: Vec<PendingInputRecord>,
    /// Open input requests of Central (`chat.needs_input`), oldest first.
    pub central_inputs: Vec<Prompt>,
    /// The ask box answering those requests.
    pub ask: AskBox,
    /// Central's context window usage (`chat.context_usage`), if reported.
    pub central_usage: Option<ContextUsage>,
    /// Central's active/configured model (`chat.model_updated` / `model.snapshot`).
    pub central_model: Option<String>,
    /// Central's active/configured thinking effort level.
    pub central_thinking: Option<String>,
    /// Default model inherited by newly spawned workers (when set by user).
    pub default_worker_model: Option<String>,
    /// Default thinking level inherited by newly spawned workers (when set by user).
    pub default_worker_thinking: Option<String>,
    /// Runtime model catalog returned by `model.snapshot`.
    pub models: Vec<ModelInfo>,
    /// Active model/thinking picker overlay (`Ctrl+P` / `/model`), if open.
    pub model_picker: Option<ModelPicker>,
    /// Each worker's context window usage (`worker.context_usage`).
    worker_usage: HashMap<String, ContextUsage>,
    pub selected_worker_id: Option<String>,
    pub chat: ChatStream,
    /// The open direct worker view (Ctrl+O), if any.
    pub worker_view: Option<WorkerView>,
    /// Draft for the stream on screen (central chat or the open worker).
    pub composer: Composer,
    /// Images to send with the next message (chips above the composer).
    pub attachments: Vec<Attachment>,
    /// Read on Ctrl+V; `wl-paste` unless replaced with [`App::with_clipboard`].
    pub clipboard: ClipboardHandle,
    /// Images pasted from the clipboard so far, for their `pasted-N` names.
    pasted_images: usize,
    /// The worker drawer above the composer (Tab).
    pub drawer_open: bool,
    /// The key list overlay (F1).
    pub help_open: bool,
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
        let url = url.into();
        Self {
            connection: ConnectionState::Connecting { url: url.clone() },
            url,
            reconnect_requested: false,
            workers: Vec::new(),
            pending_inputs: Vec::new(),
            central_inputs: Vec::new(),
            ask: AskBox::default(),
            central_usage: None,
            central_model: None,
            central_thinking: None,
            default_worker_model: None,
            default_worker_thinking: None,
            models: Vec::new(),
            model_picker: None,
            worker_usage: HashMap::new(),
            selected_worker_id: None,
            chat: ChatStream::default(),
            worker_view: None,
            composer: Composer::default(),
            attachments: Vec::new(),
            clipboard: ClipboardHandle(Arc::new(WlPaste)),
            pasted_images: 0,
            drawer_open: false,
            help_open: false,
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

    /// Authenticated (first time or after a reconnect). View state is kept;
    /// the snapshots requested on connect replace it as they arrive, and
    /// [`App::resume_requests`] brings the open worker back.
    pub fn on_connected(&mut self, auth: AuthInfo) {
        self.connection = ConnectionState::Connected {
            url: self.url.clone(),
            auth,
        };
        self.last_error = None;
        self.reconnect_requested = false;
    }

    /// The connection is down and the next attempt waits `delay`.
    pub fn on_link_retrying(&mut self, attempt: u32, delay: std::time::Duration, reason: String) {
        self.connection = ConnectionState::Reconnecting {
            attempt,
            delay_ms: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            reason,
        };
    }

    /// Sent after a (re)connect on top of the bootstrap snapshots: the open
    /// worker view subscribes again, which also resends its history.
    pub fn resume_requests(&self) -> Vec<ClientMessage> {
        self.viewed_worker_id()
            .map(|worker_id| ClientMessage::WorkerSubscribe {
                worker_id: worker_id.to_string(),
            })
            .into_iter()
            .collect()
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
                // Answers in flight may be lost: show their requests again;
                // the snapshots after reconnecting drop the answered ones.
                self.ask.answering.clear();
                // Central's turn may settle while we are away and the
                // snapshot does not say; its next streamed event marks it
                // running again. (A worker view reloads busy from its status.)
                self.chat.busy = false;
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
                let open: Vec<String> = self.pending_inputs.iter().map(|p| p.id.clone()).collect();
                self.ask.answering.retain(|id| {
                    open.contains(id) || self.central_inputs.iter().any(|p| &p.request_id == id)
                });
                for id in open {
                    self.prompt_arrived(&id);
                }
                let workers = &self.workers;
                self.worker_usage
                    .retain(|id, _| workers.iter().any(|w| &w.id == id));
                self.normalize_selection();
                if self.worker_view.is_some() && self.viewed_worker().is_none() {
                    self.close_worker_view();
                }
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
                if self.viewed_worker_id() == Some(worker_id.as_str()) {
                    self.close_worker_view();
                }
                let prev_idx = self.selected_index();
                self.worker_usage.remove(&worker_id);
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
                    let id = input.id.clone();
                    self.pending_inputs.push(input);
                    self.prompt_arrived(&id);
                }
            }
            ServerMessage::WorkerInputResolved {
                request_id, status, ..
            } => self.prompt_resolved(&request_id, status),
            ServerMessage::ChatNeedsInput {
                request_id,
                kind,
                prompt,
                options,
            } => {
                if !self
                    .central_inputs
                    .iter()
                    .any(|p| p.request_id == request_id)
                {
                    self.central_inputs.push(Prompt {
                        request_id: request_id.clone(),
                        worker_id: None,
                        kind,
                        prompt,
                        options: options.unwrap_or_default(),
                    });
                    self.prompt_arrived(&request_id);
                }
            }
            ServerMessage::ChatInputResolved { request_id, status } => {
                self.prompt_resolved(&request_id, status);
            }
            ServerMessage::ChatSnapshot {
                session_id,
                messages,
                has_more,
                ..
            } => {
                // The daemon resends Central's open requests right after it.
                for prompt in std::mem::take(&mut self.central_inputs) {
                    self.ask.answering.remove(&prompt.request_id);
                }
                // Another session's usage no longer applies; the daemon
                // sends the current one right after the snapshot.
                if self.chat.session_id.as_deref() != Some(session_id.as_str()) {
                    self.central_usage = None;
                }
                self.chat.load_snapshot(session_id, messages, has_more);
            }
            ServerMessage::ChatContextUsage { usage } => {
                if let Some(u) = &usage {
                    if let Some(m) = &u.model {
                        self.central_model = Some(m.clone());
                    }
                    if let Some(t) = &u.thinking_level {
                        self.central_thinking = Some(t.clone());
                    }
                }
                self.central_usage = usage;
            }
            ServerMessage::ChatModelUpdated {
                model, thinking, ..
            } => {
                if let Some(u) = self.central_usage.as_mut() {
                    if let Some(m) = &model {
                        u.model = Some(m.clone());
                    }
                    u.thinking_level = thinking.clone();
                }
                self.central_model = model;
                self.central_thinking = thinking;
            }
            ServerMessage::ModelSnapshot {
                models,
                central_model,
                central_thinking,
                default_worker_model,
                default_worker_thinking,
                ..
            } => {
                self.models = models;
                if central_model.is_some() {
                    self.central_model = central_model;
                }
                if central_thinking.is_some() {
                    self.central_thinking = central_thinking;
                }
                self.default_worker_model = default_worker_model;
                self.default_worker_thinking = default_worker_thinking;
                if let Some((target, query, was_loading)) = self
                    .model_picker
                    .as_ref()
                    .map(|p| (p.target.clone(), p.query.clone(), p.loading))
                {
                    let (current_model, _) = self.target_current_model(&target);
                    let filtered = self.filtered_models(&query);
                    let filtered_len = filtered.len();
                    let active_pos = if query.is_empty() && was_loading {
                        current_model.as_deref().and_then(|cur| {
                            filtered
                                .iter()
                                .position(|m| m.id == cur || m.model_id == cur)
                        })
                    } else {
                        None
                    };
                    if let Some(picker) = &mut self.model_picker {
                        picker.loading = false;
                        if let Some(pos) = active_pos {
                            picker.selected = pos;
                        } else if filtered_len == 0 {
                            picker.selected = 0;
                        } else if picker.selected >= filtered_len {
                            picker.selected = filtered_len - 1;
                        }
                    }
                }
            }
            ServerMessage::WorkerContextUsage { worker_id, usage } => {
                self.worker_usage.insert(worker_id, usage);
            }
            ServerMessage::ChatEvent { event } => self.chat.apply_event(event),
            ServerMessage::WorkerHistory { worker_id, events } => {
                let busy = self
                    .workers
                    .iter()
                    .find(|w| w.id == worker_id)
                    .is_some_and(|w| is_working(w.status));
                if let Some(view) = self.view_of(&worker_id) {
                    view.stream.load_worker_history(events);
                    view.stream.busy = busy;
                }
            }
            ServerMessage::WorkerEvent { worker_id, event } => {
                if let Some(view) = self.view_of(&worker_id) {
                    view.stream.apply_event(event);
                }
            }
            ServerMessage::Error { code, message } => {
                let not_sent = ChatEntry::Error(format!("message not sent: {message}"));
                if code == "chat_send_failed" {
                    self.chat.entries.push(not_sent);
                } else if code == "worker_send_failed"
                    && let Some(view) = &mut self.worker_view
                {
                    view.stream.entries.push(not_sent);
                }
                if code == "worker_respond_input_failed" || code == "chat_respond_input_failed" {
                    // The error names no request: show every unconfirmed answer again.
                    self.ask.answering.clear();
                    self.ask.hidden = false;
                }
                if code == "model_list_failed"
                    && let Some(picker) = &mut self.model_picker
                {
                    picker.loading = false;
                }
                self.last_error = Some(format!("{code}: {message}"));
            }
            // Profiles arrive in a later sub-phase.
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
    ///
    /// Ctrl+O opens the selected worker's direct view, and leaves it. Inside
    /// it Enter sends to the worker, Esc aborts its turn, else clears the
    /// composer, else goes back to the central chat, and Ctrl+K pressed
    /// twice stops the worker (any other key cancels the first press).
    ///
    /// While an input request's ask box is open it has the keyboard:
    /// ↑/↓ or j/k choose, Enter answers, Tab/Shift+Tab move between
    /// requests, Esc hides it; Ctrl+] hides or shows it anywhere. Ctrl-C,
    /// Ctrl+O, Ctrl+K, Ctrl-R and PgUp/PgDn keep working.
    pub fn on_key(&mut self, key: KeyEvent) -> Vec<ClientMessage> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // The help overlay sits above everything: F1/Esc close it, Ctrl-C
        // still quits, other keys are swallowed so nothing is typed blind.
        if self.help_open {
            match key.code {
                KeyCode::F(1) | KeyCode::Esc => self.help_open = false,
                KeyCode::Char('c') if ctrl => self.should_quit = true,
                _ => {}
            }
            return Vec::new();
        }
        if key.code == KeyCode::F(1) {
            self.help_open = true;
            return Vec::new();
        }
        if self.model_picker.is_some() {
            return self.on_model_picker_key(key);
        }
        if ctrl && key.code == KeyCode::Char('p') {
            return self.open_model_picker(None);
        }
        let stop_key = ctrl && key.code == KeyCode::Char('k');
        if let Some(view) = &mut self.worker_view
            && view.stop_armed
            && !stop_key
        {
            view.stop_armed = false;
            if key.code == KeyCode::Esc {
                return Vec::new();
            }
        }
        // Ctrl+] arrives as ']' with the kitty keyboard protocol and as '5'
        // from legacy terminals (0x1D).
        if ctrl && matches!(key.code, KeyCode::Char(']') | KeyCode::Char('5')) {
            self.toggle_ask();
            return Vec::new();
        }
        if self.ask_open()
            && let Some(messages) = self.on_ask_key(key)
        {
            return messages;
        }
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
            KeyCode::Char('o') if ctrl => {
                return if self.worker_view.is_some() {
                    self.leave_worker()
                } else {
                    self.open_worker()
                };
            }
            KeyCode::Char('k') if ctrl => return self.stop_worker(),
            KeyCode::Char('r') if ctrl => {
                if self.is_connected() {
                    let mut requests = refresh_requests();
                    // Subscribing again makes the daemon resend the history.
                    if let Some(worker_id) = self.viewed_worker_id() {
                        requests.push(ClientMessage::WorkerSubscribe {
                            worker_id: worker_id.to_string(),
                        });
                    }
                    return requests;
                }
                self.reconnect_requested = true;
            }
            KeyCode::Enter if newline => self.composer.insert_char('\n'),
            KeyCode::Enter => return self.send_composer(),
            KeyCode::Esc => {
                if self.active_stream().busy && self.is_connected() {
                    return vec![match self.viewed_worker_id() {
                        Some(worker_id) => ClientMessage::WorkerAbort {
                            worker_id: worker_id.to_string(),
                        },
                        None => ClientMessage::ChatAbort,
                    }];
                }
                if self.worker_view.is_some() && self.composer.text().is_empty() {
                    return self.leave_worker();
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
        if self.help_open {
            return;
        }
        if let Some(picker) = &mut self.model_picker {
            let cleaned: String = text.chars().filter(|c| !c.is_control()).collect();
            if !cleaned.is_empty() {
                picker.query.push_str(cleaned.trim());
                picker.selected = 0;
            }
            return;
        }
        if self.ask_open() && self.focused_choice() == Some(Choice::Field) {
            self.ask.field.insert_str(text);
            return;
        }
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
        if self.attachments.is_empty() {
            let trimmed = self.composer.text().trim();
            if trimmed == "/model" || trimmed.starts_with("/model ") {
                let arg = trimmed.strip_prefix("/model").unwrap_or("").trim();
                let explicit = match arg {
                    "central" => Some(ModelPickerTarget::Central),
                    "default" | "workers" => Some(ModelPickerTarget::DefaultWorker),
                    _ => None,
                };
                self.composer.clear();
                return self.open_model_picker(explicit);
            }
        }
        let text = self.composer.take();
        let attachments = std::mem::take(&mut self.attachments);
        let labels = attachments.iter().map(Attachment::label).collect();
        let images = attachments.iter().map(Attachment::to_protocol).collect();
        self.stream_scroll = 0;
        self.last_error = None;
        let delivery_mode = DeliveryMode::Default;
        match &mut self.worker_view {
            Some(view) => {
                view.stream.push_user_with_images(text.clone(), labels);
                vec![ClientMessage::WorkerSend {
                    worker_id: view.worker_id.clone(),
                    text,
                    images,
                    delivery_mode,
                }]
            }
            None => {
                self.chat.push_user_with_images(text.clone(), labels);
                vec![ClientMessage::ChatSend {
                    text,
                    images,
                    delivery_mode,
                }]
            }
        }
    }

    /// Models matching `query` case-insensitively across canonical id, provider, model id, and name.
    pub fn filtered_models(&self, query: &str) -> Vec<&ModelInfo> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return self.models.iter().collect();
        }
        let terms: Vec<&str> = q.split_whitespace().collect();
        self.models
            .iter()
            .filter(|m| {
                let hay = format!(
                    "{} {} {} {}",
                    m.id,
                    m.provider,
                    m.model_id,
                    m.display_name.as_deref().unwrap_or("")
                )
                .to_ascii_lowercase();
                terms.iter().all(|t| hay.contains(t))
            })
            .collect()
    }

    /// Returns the currently configured `(model, thinking)` for a picker target.
    pub fn target_current_model(
        &self,
        target: &ModelPickerTarget,
    ) -> (Option<String>, Option<String>) {
        match target {
            ModelPickerTarget::Central => (
                self.central_model
                    .clone()
                    .or_else(|| self.central_usage.as_ref().and_then(|u| u.model.clone())),
                self.central_thinking.clone().or_else(|| {
                    self.central_usage
                        .as_ref()
                        .and_then(|u| u.thinking_level.clone())
                }),
            ),
            ModelPickerTarget::Worker { worker_id, .. } => {
                let w = self.workers.iter().find(|w| &w.id == worker_id);
                let u = self.worker_usage.get(worker_id);
                let model = u
                    .and_then(|u| u.model.clone())
                    .or_else(|| w.and_then(|w| w.model.clone()));
                let thinking = u
                    .and_then(|u| u.thinking_level.clone())
                    .or_else(|| w.and_then(|w| w.thinking.clone()));
                (model, thinking)
            }
            ModelPickerTarget::DefaultWorker => (
                self.default_worker_model.clone(),
                self.default_worker_thinking.clone(),
            ),
        }
    }

    fn open_model_picker(
        &mut self,
        explicit_target: Option<ModelPickerTarget>,
    ) -> Vec<ClientMessage> {
        if !self.is_connected() {
            self.last_error = Some("connect to the daemon before selecting a model".into());
            return Vec::new();
        }
        let target = explicit_target.unwrap_or_else(|| {
            if let Some(w) = self.viewed_worker() {
                ModelPickerTarget::Worker {
                    worker_id: w.id.clone(),
                    label: w.label.clone(),
                }
            } else if self.drawer_open
                && let Some(idx) = self.selected_index()
            {
                let w = &self.workers[idx];
                ModelPickerTarget::Worker {
                    worker_id: w.id.clone(),
                    label: w.label.clone(),
                }
            } else {
                ModelPickerTarget::Central
            }
        });
        let (current_model, current_thinking) = self.target_current_model(&target);
        let selected = current_model
            .as_deref()
            .and_then(|cur| {
                self.models
                    .iter()
                    .position(|m| m.id == cur || m.model_id == cur)
            })
            .unwrap_or(0);
        let loading = self.models.is_empty();
        self.model_picker = Some(ModelPicker {
            target,
            query: String::new(),
            selected,
            thinking: current_thinking,
            loading,
        });
        vec![ClientMessage::ModelList { runtime: None }]
    }

    fn on_model_picker_key(&mut self, key: KeyEvent) -> Vec<ClientMessage> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('c') if ctrl => {
                self.should_quit = true;
                return Vec::new();
            }
            KeyCode::Esc | KeyCode::Char('p') if key.code == KeyCode::Esc || ctrl => {
                self.model_picker = None;
                return Vec::new();
            }
            KeyCode::Down => {
                let len = self
                    .model_picker
                    .as_ref()
                    .map(|p| self.filtered_models(&p.query).len())
                    .unwrap_or(0);
                if let Some(p) = &mut self.model_picker
                    && len > 0
                {
                    p.selected = (p.selected + 1) % len;
                }
            }
            KeyCode::Up => {
                let len = self
                    .model_picker
                    .as_ref()
                    .map(|p| self.filtered_models(&p.query).len())
                    .unwrap_or(0);
                if let Some(p) = &mut self.model_picker
                    && len > 0
                {
                    p.selected = if p.selected == 0 {
                        len - 1
                    } else {
                        p.selected - 1
                    };
                }
            }
            KeyCode::Tab => {
                // Cycle thinking level for the selected model (clear when model does not support thinking).
                let selected_meta = self.model_picker.as_ref().and_then(|p| {
                    let list = self.filtered_models(&p.query);
                    list.get(p.selected)
                        .map(|m| (m.supports_thinking, m.thinking_levels.clone()))
                });
                if let Some((false, _)) = selected_meta {
                    if let Some(p) = &mut self.model_picker {
                        p.thinking = None;
                    }
                    return Vec::new();
                }
                let levels = selected_meta
                    .map(|(_, levels)| levels)
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| {
                        DEFAULT_THINKING_OPTIONS
                            .iter()
                            .map(|s| (*s).to_string())
                            .collect()
                    });
                if let Some(p) = &mut self.model_picker {
                    let next_idx = p
                        .thinking
                        .as_deref()
                        .and_then(|cur| levels.iter().position(|l| l == cur))
                        .map(|i| (i + 1) % levels.len())
                        .unwrap_or(0);
                    p.thinking = Some(levels[next_idx].clone());
                }
            }
            KeyCode::Left | KeyCode::Right => {
                // Cycle target: Central <-> active/selected Worker <-> DefaultWorker.
                let mut targets = vec![ModelPickerTarget::Central];
                if let Some(w) = self
                    .viewed_worker()
                    .or_else(|| self.selected_index().and_then(|i| self.workers.get(i)))
                {
                    targets.push(ModelPickerTarget::Worker {
                        worker_id: w.id.clone(),
                        label: w.label.clone(),
                    });
                }
                targets.push(ModelPickerTarget::DefaultWorker);
                let switch_plan = self.model_picker.as_ref().map(|p| {
                    let idx = targets.iter().position(|t| t == &p.target).unwrap_or(0);
                    let next = if key.code == KeyCode::Right {
                        (idx + 1) % targets.len()
                    } else if idx == 0 {
                        targets.len() - 1
                    } else {
                        idx - 1
                    };
                    let new_target = targets[next].clone();
                    let (current_model, thinking) = self.target_current_model(&new_target);
                    let active_pos = if p.query.is_empty() {
                        let filtered = self.filtered_models(&p.query);
                        current_model.as_deref().and_then(|cur| {
                            filtered
                                .iter()
                                .position(|m| m.id == cur || m.model_id == cur)
                        })
                    } else {
                        None
                    };
                    (new_target, thinking, active_pos)
                });
                if let Some((new_target, thinking, active_pos)) = switch_plan
                    && let Some(p) = &mut self.model_picker
                {
                    p.target = new_target;
                    p.thinking = thinking;
                    if let Some(pos) = active_pos {
                        p.selected = pos;
                    }
                }
            }
            KeyCode::Char('d') if ctrl => {
                if self
                    .model_picker
                    .as_ref()
                    .is_some_and(|p| p.target == ModelPickerTarget::DefaultWorker)
                {
                    self.model_picker = None;
                    return vec![ClientMessage::DefaultsSetWorkerModel {
                        model: None,
                        thinking: None,
                    }];
                }
            }
            KeyCode::Backspace => {
                if let Some(p) = &mut self.model_picker {
                    p.query.pop();
                    p.selected = 0;
                }
            }
            KeyCode::Char(c) if !ctrl => {
                if let Some(p) = &mut self.model_picker {
                    p.query.push(c);
                    p.selected = 0;
                }
            }
            KeyCode::Enter => {
                let chosen = self.model_picker.as_ref().and_then(|p| {
                    let list = self.filtered_models(&p.query);
                    let model = list.get(p.selected)?;
                    let thinking = if model.supports_thinking {
                        p.thinking.as_ref().and_then(|t| {
                            if model.thinking_levels.is_empty()
                                || model.thinking_levels.iter().any(|l| l == t)
                            {
                                Some(t.clone())
                            } else {
                                None
                            }
                        })
                    } else {
                        None
                    };
                    Some((p.target.clone(), model.id.clone(), thinking))
                });
                if let Some((target, model, thinking)) = chosen {
                    self.model_picker = None;
                    return vec![match target {
                        ModelPickerTarget::Central => {
                            ClientMessage::ChatSetModel { model, thinking }
                        }
                        ModelPickerTarget::Worker { worker_id, .. } => {
                            ClientMessage::WorkerSetModel {
                                worker_id,
                                model,
                                thinking,
                            }
                        }
                        ModelPickerTarget::DefaultWorker => ClientMessage::DefaultsSetWorkerModel {
                            model: Some(model),
                            thinking,
                        },
                    }];
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// The stream on screen: the open worker's, else the central chat.
    pub fn active_stream(&self) -> &ChatStream {
        match &self.worker_view {
            Some(view) => &view.stream,
            None => &self.chat,
        }
    }

    pub fn viewed_worker_id(&self) -> Option<&str> {
        self.worker_view
            .as_ref()
            .map(|view| view.worker_id.as_str())
    }

    /// The record of the worker open in the direct view.
    /// A worker's last reported context usage.
    pub fn worker_usage(&self, worker_id: &str) -> Option<&ContextUsage> {
        self.worker_usage.get(worker_id)
    }

    pub fn viewed_worker(&self) -> Option<&WorkerRecord> {
        let id = self.viewed_worker_id()?;
        self.workers.iter().find(|w| w.id == id)
    }

    fn view_of(&mut self, worker_id: &str) -> Option<&mut WorkerView> {
        self.worker_view
            .as_mut()
            .filter(|view| view.worker_id == worker_id)
    }

    /// Ctrl+O from the central chat: subscribe to the selected worker.
    fn open_worker(&mut self) -> Vec<ClientMessage> {
        if !self.is_connected() {
            return Vec::new();
        }
        let Some(worker) = self.selected_index().map(|idx| &self.workers[idx]) else {
            self.last_error = Some("no worker selected".into());
            return Vec::new();
        };
        let worker_id = worker.id.clone();
        let mut stream = ChatStream::worker();
        stream.busy = is_working(worker.status);
        self.worker_view = Some(WorkerView {
            worker_id: worker_id.clone(),
            stream,
            stop_armed: false,
            central_composer: std::mem::take(&mut self.composer),
            central_attachments: std::mem::take(&mut self.attachments),
            central_scroll: std::mem::take(&mut self.stream_scroll),
        });
        self.drawer_open = false;
        self.last_error = None;
        self.reset_ask_view();
        vec![ClientMessage::WorkerSubscribe { worker_id }]
    }

    /// Back to the central chat, telling the daemon to stop the stream.
    fn leave_worker(&mut self) -> Vec<ClientMessage> {
        match self.close_worker_view() {
            Some(worker_id) => vec![ClientMessage::WorkerUnsubscribe { worker_id }],
            None => Vec::new(),
        }
    }

    /// Drops the view and restores the parked central draft and scroll.
    fn close_worker_view(&mut self) -> Option<String> {
        let view = self.worker_view.take()?;
        self.composer = view.central_composer;
        self.attachments = view.central_attachments;
        self.stream_scroll = view.central_scroll;
        self.reset_ask_view();
        Some(view.worker_id)
    }

    /// Ctrl+K: the first press arms the stop, the second sends it.
    fn stop_worker(&mut self) -> Vec<ClientMessage> {
        if !self.is_connected() {
            return Vec::new();
        }
        let stopped = self
            .viewed_worker()
            .is_some_and(|w| w.status == WorkerStatus::Stopped);
        let Some(view) = &mut self.worker_view else {
            return Vec::new();
        };
        if stopped {
            view.stop_armed = false;
            self.last_error = Some("worker is already stopped".into());
            return Vec::new();
        }
        view.stop_armed = !view.stop_armed;
        if view.stop_armed {
            return Vec::new();
        }
        vec![ClientMessage::WorkerStop {
            worker_id: view.worker_id.clone(),
        }]
    }

    /// Open requests the current view shows, in box order: in the central
    /// chat Central's first, then every worker's; in a direct worker view
    /// only that worker's. Requests answered here and not yet resolved are left out.
    pub fn visible_prompts(&self) -> Vec<Prompt> {
        let viewed = self.viewed_worker_id();
        let central = self
            .central_inputs
            .iter()
            .filter(|_| viewed.is_none())
            .cloned();
        let workers = self
            .pending_inputs
            .iter()
            .filter(|p| viewed.is_none_or(|id| p.worker_id == id))
            .map(Prompt::from_record);
        central
            .chain(workers)
            .filter(|p| !self.ask.answering.contains(&p.request_id))
            .collect()
    }

    /// The ask box has the keyboard: a request is open here and not hidden.
    pub fn ask_open(&self) -> bool {
        !self.ask.hidden && !self.visible_prompts().is_empty()
    }

    /// The request on the ask box and its position among the visible ones.
    pub fn prompt_position(&self) -> Option<(usize, usize)> {
        let prompts = self.visible_prompts();
        if prompts.is_empty() {
            return None;
        }
        let idx = self
            .ask
            .current
            .as_ref()
            .and_then(|id| prompts.iter().position(|p| &p.request_id == id))
            .unwrap_or(0);
        Some((idx, prompts.len()))
    }

    pub fn focused_prompt(&self) -> Option<Prompt> {
        let (idx, _) = self.prompt_position()?;
        self.visible_prompts().into_iter().nth(idx)
    }

    fn focused_choice(&self) -> Option<Choice> {
        let choices = self.focused_prompt()?.choices();
        let idx = self.ask.choice.min(choices.len() - 1);
        choices.into_iter().nth(idx)
    }

    /// Who asked, for notices and the box header.
    pub fn prompt_owner(&self, prompt: &Prompt) -> String {
        match &prompt.worker_id {
            None => "Central".to_string(),
            Some(id) => self
                .workers
                .iter()
                .find(|w| &w.id == id)
                .map_or_else(|| id.clone(), |w| w.label.clone()),
        }
    }

    /// A request id seen for the first time shows the box again (when this
    /// view shows it) and keeps it on the request it already showed.
    fn prompt_arrived(&mut self, request_id: &str) {
        if !self.ask.seen.insert(request_id.to_string()) {
            return;
        }
        let visible = self.visible_prompts();
        if !visible.iter().any(|p| p.request_id == request_id) {
            return;
        }
        if self.ask.current.is_none() && !self.ask.hidden {
            // Pin the request already on screen so the newcomer does not replace it.
            self.ask.current = visible
                .iter()
                .find(|p| p.request_id != request_id)
                .map(|p| p.request_id.clone());
        }
        self.ask.hidden = false;
    }

    /// The daemon resolved a request: drop it, and say so when it was
    /// answered somewhere else while this view showed it.
    fn prompt_resolved(&mut self, request_id: &str, status: PendingInputStatus) {
        let shown = self
            .visible_prompts()
            .into_iter()
            .find(|p| p.request_id == request_id);
        let answered_here = self.ask.answering.remove(request_id);
        self.pending_inputs.retain(|p| p.id != request_id);
        self.central_inputs.retain(|p| p.request_id != request_id);
        if self.ask.current.as_deref() == Some(request_id) {
            self.ask.focus(None);
        }
        if let Some(prompt) = shown
            && !answered_here
        {
            let text = format!(
                "input {} elsewhere: {}",
                status.as_str(),
                prompt.prompt.lines().next().unwrap_or_default()
            );
            self.push_prompt_notice(&prompt, text);
        }
    }

    /// A notice about `prompt` in the stream on screen, naming who asked
    /// unless this is that worker's own view.
    fn push_prompt_notice(&mut self, prompt: &Prompt, text: String) {
        let own_view =
            prompt.worker_id.is_some() && prompt.worker_id.as_deref() == self.viewed_worker_id();
        let text = if own_view {
            text
        } else {
            format!("{}: {text}", self.prompt_owner(prompt))
        };
        match &mut self.worker_view {
            Some(view) => view.stream.entries.push(ChatEntry::Notice(text)),
            None => self.chat.entries.push(ChatEntry::Notice(text)),
        }
    }

    /// Ctrl+]: hide the box to read the stream, or show it again.
    fn toggle_ask(&mut self) {
        if self.visible_prompts().is_empty() {
            self.last_error = Some("no input request pending".into());
            return;
        }
        self.ask.hidden = !self.ask.hidden;
    }

    /// A new view starts with its box shown on its first request.
    fn reset_ask_view(&mut self) {
        self.ask.hidden = false;
        self.ask.focus(None);
    }

    /// Keys while the ask box has focus. `None` lets the key through to the
    /// global bindings (Ctrl-C, Ctrl+O, Ctrl+K, Ctrl-R, PgUp/PgDn).
    fn on_ask_key(&mut self, key: KeyEvent) -> Option<Vec<ClientMessage>> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let prompt = self.focused_prompt()?;
        let choices = prompt.choices();
        let last = choices.len() - 1;
        let on_field = choices.get(self.ask.choice.min(last)) == Some(&Choice::Field);
        match key.code {
            KeyCode::Char('c' | 'o' | 'k' | 'r') if ctrl => return None,
            KeyCode::PageUp | KeyCode::PageDown => return None,
            KeyCode::Up => self.ask.choice = self.ask.choice.min(last).saturating_sub(1),
            KeyCode::Down => self.ask.choice = (self.ask.choice + 1).min(last),
            KeyCode::Char('k') if !ctrl && !on_field => {
                self.ask.choice = self.ask.choice.min(last).saturating_sub(1);
            }
            KeyCode::Char('j') if !ctrl && !on_field => {
                self.ask.choice = (self.ask.choice + 1).min(last);
            }
            KeyCode::Tab => self.cycle_prompt(1),
            KeyCode::BackTab => self.cycle_prompt(-1),
            KeyCode::Esc => self.ask.hidden = true,
            KeyCode::Enter => {
                return Some(self.answer(&prompt, &choices[self.ask.choice.min(last)]));
            }
            KeyCode::Char(c) if on_field && !ctrl => self.ask.field.insert_char(c),
            KeyCode::Backspace if on_field => self.ask.field.backspace(),
            KeyCode::Delete if on_field => self.ask.field.delete(),
            KeyCode::Left if on_field => self.ask.field.left(),
            KeyCode::Right if on_field => self.ask.field.right(),
            KeyCode::Home if on_field => self.ask.field.home(),
            KeyCode::End if on_field => self.ask.field.end(),
            _ => {}
        }
        Some(Vec::new())
    }

    /// Tab / Shift+Tab: the next or previous request, wrapping around.
    fn cycle_prompt(&mut self, delta: isize) {
        let prompts = self.visible_prompts();
        let Some((idx, len)) = self.prompt_position() else {
            return;
        };
        let next = (idx as isize + delta).rem_euclid(len as isize) as usize;
        self.ask.focus(Some(prompts[next].request_id.clone()));
    }

    /// Enter: sends the highlighted answer; the request stays pending
    /// until the daemon's resolution event (or comes back on an error).
    fn answer(&mut self, prompt: &Prompt, choice: &Choice) -> Vec<ClientMessage> {
        if !self.is_connected() {
            self.last_error = Some("not connected to the daemon".into());
            return Vec::new();
        }
        let Some(response) = choice.response(self.ask.field.text()) else {
            self.last_error = Some("type an answer first".into());
            return Vec::new();
        };
        self.last_error = None;
        self.ask.answering.insert(prompt.request_id.clone());
        self.ask.focus(None);
        self.push_prompt_notice(prompt, ask::describe(&response));
        let request_id = prompt.request_id.clone();
        vec![match &prompt.worker_id {
            Some(worker_id) => ClientMessage::WorkerRespondInput {
                worker_id: worker_id.clone(),
                request_id,
                response,
            },
            None => ClientMessage::ChatRespondInput {
                request_id,
                response,
            },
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

/// A worker whose turn is in progress, as far as its status tells.
fn is_working(status: WorkerStatus) -> bool {
    matches!(status, WorkerStatus::Starting | WorkerStatus::Running)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::chat::ChatEntry;
    use orchestrator_protocol::{
        AgentStreamEvent, ChatMessage, ChatRole, DeliveryMode, InputResponse, PendingInputKind,
        WorkerStatus,
    };
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    pub(crate) fn worker(id: &str, status: WorkerStatus, updated_at: i64) -> WorkerRecord {
        WorkerRecord {
            id: id.into(),
            label: format!("label-{id}"),
            profile_id: "coder".into(),
            runtime: "gentle-shell".into(),
            model: None,
            thinking: None,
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
        // The open requests take the keyboard; hide them to use the drawer.
        app.on_key(ctrl(']'));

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

    use orchestrator_protocol::{WorkerEventKind, WorkerEventRecord};

    fn subscribe(id: &str) -> ClientMessage {
        ClientMessage::WorkerSubscribe {
            worker_id: id.into(),
        }
    }

    fn unsubscribe(id: &str) -> ClientMessage {
        ClientMessage::WorkerUnsubscribe {
            worker_id: id.into(),
        }
    }

    fn worker_event(id: &str, event: AgentStreamEvent) -> ServerMessage {
        ServerMessage::WorkerEvent {
            worker_id: id.into(),
            event,
        }
    }

    /// Workers `a` (idle, selected) and `b` (running); `a` is open.
    fn viewing_a() -> App {
        let mut app = connected();
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("a", WorkerStatus::Idle, 2),
                worker("b", WorkerStatus::Running, 1),
            ],
            pending_inputs: vec![],
        });
        assert_eq!(app.on_key(ctrl('o')), vec![subscribe("a")]);
        app
    }

    fn view_entries(app: &App) -> &[ChatEntry] {
        &app.worker_view
            .as_ref()
            .expect("worker view")
            .stream
            .entries
    }

    #[test]
    fn ctrl_o_opens_the_selected_worker_and_parks_the_central_draft() {
        let mut app = connected();
        assert_eq!(app.on_key(ctrl('o')), vec![], "no worker to open");
        assert!(app.worker_view.is_none());
        assert_eq!(app.last_error.as_deref(), Some("no worker selected"));

        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("a", WorkerStatus::Idle, 2),
                worker("b", WorkerStatus::Running, 1),
            ],
            pending_inputs: vec![],
        });
        app.on_key(press(KeyCode::Tab));
        app.on_key(press(KeyCode::Down));
        type_text(&mut app, "central draft");
        app.attachments = vec![image("a.png")];
        app.stream_scroll = 6;

        assert_eq!(app.on_key(ctrl('o')), vec![subscribe("b")]);

        let view = app.worker_view.as_ref().expect("worker view");
        assert_eq!(view.worker_id, "b");
        assert!(view.stream.busy, "a running worker starts as busy");
        assert_eq!(app.viewed_worker().map(|w| w.id.as_str()), Some("b"));
        assert!(!app.drawer_open, "opening a worker closes the drawer");
        assert_eq!(app.composer.text(), "", "the worker gets its own draft");
        assert!(app.attachments.is_empty());
        assert_eq!(app.stream_scroll, 0);
        assert_eq!(app.last_error, None);
        assert_eq!(app.composer.text(), "", "Ctrl+O is not typed");

        // Leaving restores the central draft, attachments and scroll.
        type_text(&mut app, "worker draft");
        assert_eq!(app.on_key(ctrl('o')), vec![unsubscribe("b")]);
        assert!(app.worker_view.is_none());
        assert_eq!(app.composer.text(), "central draft");
        assert_eq!(app.attachments, [image("a.png")]);
        assert_eq!(app.stream_scroll, 6);
    }

    #[test]
    fn ctrl_o_does_nothing_while_disconnected() {
        let mut app = App::new("ws://127.0.0.1:4390/ws");
        app.workers = vec![worker("a", WorkerStatus::Idle, 1)];
        app.selected_worker_id = Some("a".into());
        assert_eq!(app.on_key(ctrl('o')), vec![]);
        assert!(app.worker_view.is_none());
    }

    #[test]
    fn worker_history_and_events_feed_only_the_open_worker_stream() {
        let mut app = viewing_a();
        let history = |id: &str, text: &str| ServerMessage::WorkerHistory {
            worker_id: id.into(),
            events: vec![WorkerEventRecord {
                id: 1,
                worker_id: id.into(),
                seq: 1,
                kind: WorkerEventKind::Message,
                payload: serde_json::json!({"role": "user", "text": text}),
                created_at: 1,
            }],
        };
        app.apply(history("b", "not mine"));
        assert!(view_entries(&app).is_empty());
        app.apply(history("a", "fix the tests"));
        app.apply(worker_event("b", AgentStreamEvent::RunStart));
        app.apply(worker_event(
            "b",
            AgentStreamEvent::TextDelta {
                delta: "other".into(),
            },
        ));
        assert!(!app.worker_view.as_ref().unwrap().stream.busy);
        app.apply(worker_event("a", AgentStreamEvent::RunStart));
        app.apply(worker_event(
            "a",
            AgentStreamEvent::TextDelta {
                delta: "On it.".into(),
            },
        ));

        assert!(app.worker_view.as_ref().unwrap().stream.busy);
        assert_eq!(
            view_entries(&app),
            [
                ChatEntry::user("fix the tests"),
                ChatEntry::Assistant("On it.".into()),
            ]
        );
        assert!(app.chat.entries.is_empty(), "the central chat is untouched");
        assert!(!app.chat.busy);

        // History reflects the worker's status when it is (re)loaded.
        app.apply(ServerMessage::WorkerUpdated {
            worker: worker("a", WorkerStatus::Running, 9),
        });
        app.apply(worker_event(
            "a",
            AgentStreamEvent::TurnSettled { aborted: false },
        ));
        app.apply(history("a", "fix the tests"));
        assert!(app.worker_view.as_ref().unwrap().stream.busy);

        // Without a view, worker streams are ignored.
        app.on_key(ctrl('o'));
        app.apply(history("a", "late"));
        app.apply(worker_event("a", AgentStreamEvent::RunStart));
        assert!(app.worker_view.is_none());
        assert!(app.chat.entries.is_empty());
    }

    #[test]
    fn enter_in_the_worker_view_sends_worker_send_with_images() {
        let mut app = viewing_a();
        app.attachments = vec![image("a.png")];
        app.stream_scroll = 3;
        type_text(&mut app, "also lint");

        let sent = app.on_key(press(KeyCode::Enter));

        let [
            ClientMessage::WorkerSend {
                worker_id,
                text,
                images,
                delivery_mode,
            },
        ] = &sent[..]
        else {
            panic!("{sent:?}");
        };
        assert_eq!(
            (worker_id.as_str(), text.as_str(), *delivery_mode),
            ("a", "also lint", DeliveryMode::Default)
        );
        assert_eq!(images.len(), 1);
        assert_eq!(
            view_entries(&app),
            [ChatEntry::User {
                text: "also lint".into(),
                images: vec![image("a.png").label()],
            }]
        );
        assert!(
            app.chat.entries.is_empty(),
            "nothing goes to the central chat"
        );
        assert_eq!(app.composer.text(), "");
        assert!(app.attachments.is_empty());
        assert_eq!(app.stream_scroll, 0);

        // The daemon's echo of the same message is not shown twice.
        app.apply(worker_event(
            "a",
            AgentStreamEvent::MessageEnd {
                role: ChatRole::User,
                text: "also lint".into(),
            },
        ));
        assert_eq!(view_entries(&app).len(), 1);

        type_text(&mut app, "  ");
        assert_eq!(
            app.on_key(press(KeyCode::Enter)),
            vec![],
            "blank is not sent"
        );
    }

    #[test]
    fn esc_in_the_worker_view_aborts_then_clears_then_returns_to_central() {
        let mut app = viewing_a();
        app.apply(worker_event("a", AgentStreamEvent::RunStart));
        app.apply(ServerMessage::ChatEvent {
            event: AgentStreamEvent::RunStart,
        });
        type_text(&mut app, "draft");

        assert_eq!(
            app.on_key(press(KeyCode::Esc)),
            vec![ClientMessage::WorkerAbort {
                worker_id: "a".into()
            }],
            "the worker turn is aborted, never the central one"
        );
        assert_eq!(app.composer.text(), "draft");
        assert!(app.worker_view.is_some());

        app.apply(worker_event(
            "a",
            AgentStreamEvent::TurnSettled { aborted: true },
        ));
        assert_eq!(app.on_key(press(KeyCode::Esc)), vec![]);
        assert_eq!(app.composer.text(), "");
        assert!(app.worker_view.is_some(), "the first idle Esc only clears");

        assert_eq!(app.on_key(press(KeyCode::Esc)), vec![unsubscribe("a")]);
        assert!(app.worker_view.is_none());
        assert!(!app.should_quit);
    }

    #[test]
    fn ctrl_k_stops_the_open_worker_only_when_pressed_twice() {
        let stop = vec![ClientMessage::WorkerStop {
            worker_id: "a".into(),
        }];
        let armed = |app: &App| app.worker_view.as_ref().unwrap().stop_armed;

        let mut app = viewing_a();
        assert_eq!(app.on_key(ctrl('k')), vec![]);
        assert!(armed(&app));
        assert_eq!(app.on_key(ctrl('k')), stop);
        assert!(!armed(&app));
        assert!(app.worker_view.is_some(), "the view stays open");

        // Any other key cancels; a typed key is still typed.
        app.on_key(ctrl('k'));
        type_text(&mut app, "x");
        assert!(!armed(&app));
        assert_eq!(app.composer.text(), "x");
        assert_eq!(app.on_key(ctrl('k')), vec![], "arming starts over");

        // Esc only cancels the armed stop: no abort, no clear, no leave.
        app.apply(worker_event("a", AgentStreamEvent::RunStart));
        assert_eq!(app.on_key(press(KeyCode::Esc)), vec![]);
        assert!(!armed(&app));
        assert_eq!(app.composer.text(), "x");
        assert!(app.worker_view.is_some());

        // A stopped worker has nothing to stop.
        app.apply(ServerMessage::WorkerUpdated {
            worker: worker("a", WorkerStatus::Stopped, 9),
        });
        assert_eq!(app.on_key(ctrl('k')), vec![]);
        assert!(!armed(&app));
        assert_eq!(app.last_error.as_deref(), Some("worker is already stopped"));

        // Ctrl+K means nothing in the central chat.
        let mut app = connected();
        assert_eq!(app.on_key(ctrl('k')), vec![]);
        assert_eq!(app.on_key(ctrl('k')), vec![]);
        assert_eq!(app.composer.text(), "");
    }

    #[test]
    fn ctrl_r_in_the_worker_view_also_reloads_the_worker_history() {
        let mut app = viewing_a();
        let mut expected = refresh_requests();
        expected.push(subscribe("a"));
        assert_eq!(app.on_key(ctrl('r')), expected);
    }

    #[test]
    fn a_dismissed_or_vanished_worker_closes_its_view_and_restores_central() {
        let mut app = connected();
        type_text(&mut app, "central draft");
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![worker("a", WorkerStatus::Idle, 2)],
            pending_inputs: vec![],
        });
        app.on_key(ctrl('o'));
        app.apply(ServerMessage::WorkerDismissed {
            worker_id: "a".into(),
        });
        assert!(app.worker_view.is_none());
        assert_eq!(app.composer.text(), "central draft");

        let mut app = viewing_a();
        app.apply(ServerMessage::WorkerDismissed {
            worker_id: "b".into(),
        });
        assert!(app.worker_view.is_some(), "another worker's dismissal");
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![worker("b", WorkerStatus::Running, 1)],
            pending_inputs: vec![],
        });
        assert!(app.worker_view.is_none());
    }

    #[test]
    fn failed_worker_send_is_reported_in_the_worker_stream() {
        let mut app = viewing_a();
        type_text(&mut app, "ping");
        app.on_key(press(KeyCode::Enter));
        app.apply(ServerMessage::Error {
            code: "worker_send_failed".into(),
            message: "runtime 'gentle-shell' is not registered".into(),
        });
        assert_eq!(
            view_entries(&app).last(),
            Some(&ChatEntry::Error(
                "message not sent: runtime 'gentle-shell' is not registered".into()
            ))
        );
        assert!(app.chat.entries.is_empty());
        assert_eq!(
            app.last_error.as_deref(),
            Some("worker_send_failed: runtime 'gentle-shell' is not registered")
        );
    }

    // --- needs_input prompts (T5, S7) ---

    fn input(
        id: &str,
        worker_id: &str,
        kind: PendingInputKind,
        options: &[&str],
    ) -> PendingInputRecord {
        PendingInputRecord {
            kind,
            prompt: format!("question {id}?"),
            options: (!options.is_empty()).then(|| options.iter().map(|o| o.to_string()).collect()),
            ..pending(id, worker_id)
        }
    }

    fn central_input(id: &str, kind: PendingInputKind, options: &[&str]) -> ServerMessage {
        ServerMessage::ChatNeedsInput {
            request_id: id.into(),
            kind,
            prompt: format!("central {id}?"),
            options: (!options.is_empty()).then(|| options.iter().map(|o| o.to_string()).collect()),
        }
    }

    fn with_workers() -> App {
        let mut app = connected();
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("a", WorkerStatus::Idle, 2),
                worker("b", WorkerStatus::Running, 1),
            ],
            pending_inputs: vec![],
        });
        app
    }

    fn focused(app: &App) -> Option<String> {
        app.focused_prompt().map(|p| p.request_id)
    }

    fn respond(worker_id: &str, request_id: &str, response: InputResponse) -> ClientMessage {
        ClientMessage::WorkerRespondInput {
            worker_id: worker_id.into(),
            request_id: request_id.into(),
            response,
        }
    }

    #[test]
    fn a_worker_prompt_takes_the_keyboard_and_enter_approves_it() {
        let mut app = with_workers();
        type_text(&mut app, "draft");
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("p1", "a"),
        });
        assert!(app.ask_open());
        assert_eq!(focused(&app).as_deref(), Some("p1"));

        // Keys go to the box, not the composer; j/k and arrows move.
        assert_eq!(app.on_key(press(KeyCode::Char('x'))), vec![]);
        assert_eq!(app.composer.text(), "draft");
        app.on_key(press(KeyCode::Char('j')));
        assert_eq!(app.ask.choice, 1);
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.ask.choice, 2);
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.ask.choice, 2, "clamped at Cancel request");
        app.on_key(press(KeyCode::Char('k')));
        app.on_key(press(KeyCode::Up));
        assert_eq!(app.ask.choice, 0);

        assert_eq!(
            app.on_key(press(KeyCode::Enter)),
            vec![respond(
                "a",
                "p1",
                InputResponse::Confirmed { confirmed: true }
            )]
        );
        // Sent: the box closes, but the request stays pending until the daemon resolves it.
        assert!(!app.ask_open());
        assert_eq!(app.pending_count("a"), 1);
        assert_eq!(
            app.chat.entries.last(),
            Some(&ChatEntry::Notice("label-a: input approved".into()))
        );
        // The keyboard is back in the composer.
        type_text(&mut app, "!");
        assert_eq!(app.composer.text(), "draft!");

        app.apply(ServerMessage::WorkerInputResolved {
            worker_id: "a".into(),
            request_id: "p1".into(),
            status: PendingInputStatus::Answered,
        });
        assert_eq!(app.pending_count("a"), 0);
        assert!(app.ask.answering.is_empty());
        assert_eq!(app.chat.entries.len(), 1, "no 'answered elsewhere' notice");
    }

    #[test]
    fn confirm_can_reject_or_cancel_and_select_sends_the_chosen_option() {
        let mut app = with_workers();
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("p1", "a"),
        });
        app.on_key(press(KeyCode::Down));
        assert_eq!(
            app.on_key(press(KeyCode::Enter)),
            vec![respond(
                "a",
                "p1",
                InputResponse::Confirmed { confirmed: false }
            )]
        );

        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("p2", "a"),
        });
        app.on_key(press(KeyCode::Down));
        app.on_key(press(KeyCode::Down));
        assert_eq!(
            app.on_key(press(KeyCode::Enter)),
            vec![respond("a", "p2", InputResponse::Cancelled)]
        );
        assert_eq!(
            app.chat.entries.last(),
            Some(&ChatEntry::Notice("label-a: input cancelled".into()))
        );

        app.apply(ServerMessage::WorkerNeedsInput {
            input: input("p3", "b", PendingInputKind::Select, &["sqlite", "postgres"]),
        });
        app.on_key(press(KeyCode::Char('j')));
        assert_eq!(
            app.on_key(press(KeyCode::Enter)),
            vec![respond(
                "b",
                "p3",
                InputResponse::Selected {
                    value: "postgres".into()
                }
            )]
        );
    }

    #[test]
    fn an_input_prompt_types_into_its_own_field() {
        let mut app = with_workers();
        type_text(&mut app, "draft");
        app.apply(ServerMessage::WorkerNeedsInput {
            input: input("p1", "a", PendingInputKind::Input, &[]),
        });
        // An empty answer is not sent.
        assert_eq!(app.on_key(press(KeyCode::Enter)), vec![]);
        assert_eq!(app.last_error.as_deref(), Some("type an answer first"));

        // j and k are text here; the arrows still move.
        for c in "use jk".chars() {
            assert_eq!(app.on_key(press(KeyCode::Char(c))), vec![]);
        }
        app.on_key(press(KeyCode::Backspace));
        app.on_paste("eep");
        assert_eq!(app.ask.field.text(), "use jeep");
        assert_eq!(app.composer.text(), "draft");
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.ask.choice, 1);
        app.on_key(press(KeyCode::Up));

        assert_eq!(
            app.on_key(press(KeyCode::Enter)),
            vec![respond(
                "a",
                "p1",
                InputResponse::Text {
                    value: "use jeep".into()
                }
            )]
        );
        assert!(app.ask.field.text().is_empty());
        assert_eq!(
            app.chat.entries.last(),
            Some(&ChatEntry::Notice(
                "label-a: input answered: use jeep".into()
            ))
        );
    }

    #[test]
    fn central_prompts_come_first_and_answer_with_chat_respond_input() {
        let mut app = with_workers();
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("p1", "a"),
        });
        app.apply(central_input("c1", PendingInputKind::Confirm, &[]));
        let order: Vec<String> = app
            .visible_prompts()
            .into_iter()
            .map(|p| p.request_id)
            .collect();
        assert_eq!(order, ["c1", "p1"]);
        // The box stays on the request it showed when another one arrives.
        assert_eq!(focused(&app).as_deref(), Some("p1"));
        app.on_key(press(KeyCode::Tab));
        assert_eq!(focused(&app).as_deref(), Some("c1"));

        assert_eq!(
            app.on_key(press(KeyCode::Enter)),
            vec![ClientMessage::ChatRespondInput {
                request_id: "c1".into(),
                response: InputResponse::Confirmed { confirmed: true },
            }]
        );
        assert_eq!(
            app.chat.entries.last(),
            Some(&ChatEntry::Notice("Central: input approved".into()))
        );
        // The next open request takes the box.
        assert_eq!(focused(&app).as_deref(), Some("p1"));
        app.apply(ServerMessage::ChatInputResolved {
            request_id: "c1".into(),
            status: PendingInputStatus::Answered,
        });
        assert!(app.central_inputs.is_empty());

        // A duplicate is ignored; a new chat snapshot drops what the daemon resends after it.
        app.apply(central_input("c2", PendingInputKind::Select, &["x"]));
        app.apply(central_input("c2", PendingInputKind::Select, &["x"]));
        assert_eq!(app.central_inputs.len(), 1);
        app.apply(ServerMessage::ChatSnapshot {
            session_id: "s1".into(),
            messages: vec![],
            has_more: false,
            next_cursor: None,
        });
        assert!(app.central_inputs.is_empty());
    }

    #[test]
    fn tab_and_shift_tab_move_between_prompts_and_reset_the_choice() {
        let mut app = with_workers();
        for id in ["p1", "p2", "p3"] {
            app.apply(ServerMessage::WorkerNeedsInput {
                input: pending(id, "a"),
            });
        }
        assert_eq!(app.prompt_position(), Some((0, 3)));
        app.on_key(press(KeyCode::Down));
        app.on_key(press(KeyCode::Tab));
        assert_eq!(focused(&app).as_deref(), Some("p2"));
        assert_eq!(app.ask.choice, 0);
        app.on_key(press(KeyCode::Tab));
        app.on_key(press(KeyCode::Tab));
        assert_eq!(focused(&app).as_deref(), Some("p1"), "wraps around");
        app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(focused(&app).as_deref(), Some("p3"));
        assert_eq!(app.prompt_position(), Some((2, 3)));
        assert!(
            !app.drawer_open,
            "Tab no longer toggles the drawer while the box is open"
        );
    }

    #[test]
    fn ctrl_bracket_and_esc_hide_the_box_and_ctrl_bracket_shows_it_again() {
        let mut app = with_workers();
        app.apply(ServerMessage::ChatEvent {
            event: AgentStreamEvent::RunStart,
        });
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("p1", "a"),
        });
        // Esc hides; it never aborts the running central turn while the box has focus.
        assert_eq!(app.on_key(press(KeyCode::Esc)), vec![]);
        assert!(!app.ask_open());
        assert!(app.ask.hidden);

        // Ctrl+] (kitty: ']', legacy terminals: '5') toggles it.
        app.on_key(ctrl(']'));
        assert!(app.ask_open());
        app.on_key(ctrl('5'));
        assert!(!app.ask_open());

        // Hidden, keys reach the composer and Tab toggles the drawer again.
        type_text(&mut app, "hi");
        assert_eq!(app.composer.text(), "hi");
        app.on_key(press(KeyCode::Tab));
        assert!(app.drawer_open);
        assert_eq!(
            app.on_key(press(KeyCode::Esc)),
            vec![ClientMessage::ChatAbort]
        );

        // A repeated snapshot does not show it again; a new request does.
        app.apply(ServerMessage::WorkerSnapshot {
            workers: app.workers.clone(),
            pending_inputs: vec![pending("p1", "a")],
        });
        assert!(!app.ask_open());
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("p2", "b"),
        });
        assert!(app.ask_open());
    }

    #[test]
    fn ctrl_bracket_without_prompts_says_so() {
        let mut app = with_workers();
        app.on_key(ctrl(']'));
        assert!(!app.ask.hidden);
        assert_eq!(app.last_error.as_deref(), Some("no input request pending"));
    }

    #[test]
    fn global_keys_still_work_while_the_box_has_focus() {
        let mut app = with_workers();
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("p1", "a"),
        });
        assert_eq!(app.on_key(ctrl('r')), refresh_requests());
        app.on_key(press(KeyCode::PageUp));
        assert!(app.stream_scroll > 0);
        assert_eq!(app.on_key(ctrl('o')), vec![subscribe("a")]);
        assert!(app.ask_open(), "the worker's own prompt shows in its view");
        app.on_key(ctrl('c'));
        assert!(app.should_quit);
    }

    #[test]
    fn the_worker_view_shows_only_that_workers_prompts() {
        let mut app = with_workers();
        app.apply(central_input("c1", PendingInputKind::Confirm, &[]));
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("pb", "b"),
        });
        app.on_key(press(KeyCode::Esc));
        assert!(!app.ask_open());

        // Opening a view shows its box again, without Central's or other workers' requests.
        app.on_key(ctrl(']'));
        app.on_key(press(KeyCode::Esc));
        app.on_key(ctrl('o')); // opens "a", which has no request
        assert!(app.visible_prompts().is_empty());
        assert!(!app.ask_open());
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("pa", "a"),
        });
        let visible: Vec<String> = app
            .visible_prompts()
            .into_iter()
            .map(|p| p.request_id)
            .collect();
        assert_eq!(visible, ["pa"]);
        assert_eq!(
            app.on_key(press(KeyCode::Enter)),
            vec![respond(
                "a",
                "pa",
                InputResponse::Confirmed { confirmed: true }
            )]
        );
        assert_eq!(
            view_entries(&app).last(),
            Some(&ChatEntry::Notice("input approved".into())),
            "in the worker's own view the notice needs no name"
        );

        // Back in the central chat every request shows again.
        app.on_key(ctrl('o'));
        assert!(app.ask_open());
        let visible: Vec<String> = app
            .visible_prompts()
            .into_iter()
            .map(|p| p.request_id)
            .collect();
        assert_eq!(visible, ["c1", "pb"], "pa is waiting for the daemon");
    }

    #[test]
    fn a_request_resolved_elsewhere_closes_and_says_so() {
        let mut app = with_workers();
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("p1", "a"),
        });
        app.apply(central_input("c1", PendingInputKind::Confirm, &[]));
        app.apply(ServerMessage::WorkerInputResolved {
            worker_id: "a".into(),
            request_id: "p1".into(),
            status: PendingInputStatus::Answered,
        });
        assert_eq!(focused(&app).as_deref(), Some("c1"));
        assert_eq!(
            app.chat.entries.last(),
            Some(&ChatEntry::Notice(
                "label-a: input answered elsewhere: Proceed?".into()
            ))
        );
        app.apply(ServerMessage::ChatInputResolved {
            request_id: "c1".into(),
            status: PendingInputStatus::Cancelled,
        });
        assert!(!app.ask_open());
        assert_eq!(
            app.chat.entries.last(),
            Some(&ChatEntry::Notice(
                "Central: input cancelled elsewhere: central c1?".into()
            ))
        );
    }

    #[test]
    fn a_failed_answer_brings_the_prompt_back() {
        let mut app = with_workers();
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("p1", "a"),
        });
        app.on_key(press(KeyCode::Enter));
        assert!(!app.ask_open());
        app.apply(ServerMessage::Error {
            code: "worker_respond_input_failed".into(),
            message: "pending input 'p1' not found".into(),
        });
        assert!(app.ask_open());
        assert_eq!(focused(&app).as_deref(), Some("p1"));
        assert_eq!(
            app.last_error.as_deref(),
            Some("worker_respond_input_failed: pending input 'p1' not found")
        );
    }

    #[test]
    fn answers_need_a_connection() {
        let mut app = with_workers();
        app.apply(ServerMessage::WorkerNeedsInput {
            input: pending("p1", "a"),
        });
        app.on_server_event(ServerEvent::Closed("gone".into()));
        assert_eq!(app.on_key(press(KeyCode::Enter)), vec![]);
        assert!(app.ask_open());
        assert_eq!(
            app.last_error.as_deref(),
            Some("not connected to the daemon")
        );
    }

    fn ctx(tokens: u64, model: Option<&str>) -> orchestrator_protocol::ContextUsage {
        orchestrator_protocol::ContextUsage {
            tokens: Some(tokens),
            context_window: 200_000,
            percent: None,
            model: model.map(str::to_string),
            thinking_level: None,
            totals: None,
        }
    }

    fn snapshot(session: &str) -> ServerMessage {
        ServerMessage::ChatSnapshot {
            session_id: session.into(),
            messages: vec![],
            has_more: false,
            next_cursor: None,
        }
    }

    #[test]
    fn context_usage_is_mirrored_for_central_and_each_worker() {
        let mut app = connected();
        assert_eq!(app.central_usage, None);
        app.apply(ServerMessage::ChatContextUsage {
            usage: Some(ctx(42_000, Some("anthropic/claude"))),
        });
        assert_eq!(
            app.central_usage,
            Some(ctx(42_000, Some("anthropic/claude")))
        );
        app.apply(ServerMessage::WorkerContextUsage {
            worker_id: "a".into(),
            usage: ctx(1_000, None),
        });
        app.apply(ServerMessage::WorkerContextUsage {
            worker_id: "a".into(),
            usage: ctx(2_000, None),
        });
        assert_eq!(app.worker_usage("a"), Some(&ctx(2_000, None)));
        assert_eq!(app.worker_usage("b"), None);
        // A reset Central reports no usage.
        app.apply(ServerMessage::ChatContextUsage { usage: None });
        assert_eq!(app.central_usage, None);
        assert_eq!(app.worker_usage("a"), Some(&ctx(2_000, None)));
    }

    #[test]
    fn worker_usage_goes_with_dismissed_or_vanished_workers() {
        let mut app = connected();
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![
                worker("a", WorkerStatus::Idle, 2),
                worker("b", WorkerStatus::Idle, 1),
                worker("c", WorkerStatus::Idle, 0),
            ],
            pending_inputs: vec![],
        });
        for id in ["a", "b", "c"] {
            app.apply(ServerMessage::WorkerContextUsage {
                worker_id: id.into(),
                usage: ctx(1_000, None),
            });
        }
        app.apply(ServerMessage::WorkerDismissed {
            worker_id: "a".into(),
        });
        assert_eq!(app.worker_usage("a"), None);
        app.apply(ServerMessage::WorkerSnapshot {
            workers: vec![worker("c", WorkerStatus::Idle, 0)],
            pending_inputs: vec![],
        });
        assert_eq!(app.worker_usage("b"), None);
        assert_eq!(app.worker_usage("c"), Some(&ctx(1_000, None)));
    }

    #[test]
    fn a_new_central_session_drops_the_old_usage() {
        let mut app = connected();
        app.apply(snapshot("s1"));
        app.apply(ServerMessage::ChatContextUsage {
            usage: Some(ctx(42_000, None)),
        });
        app.apply(snapshot("s1"));
        assert_eq!(
            app.central_usage,
            Some(ctx(42_000, None)),
            "same session keeps it"
        );
        app.apply(snapshot("s2"));
        assert_eq!(app.central_usage, None);
    }

    // --- help overlay (T6, S8) ---

    #[test]
    fn f1_toggles_the_help_overlay_which_swallows_other_keys() {
        let mut app = connected();
        type_text(&mut app, "draft");
        assert!(!app.help_open);
        assert_eq!(app.on_key(press(KeyCode::F(1))), vec![]);
        assert!(app.help_open);

        // Typing and Enter do not reach the composer behind it.
        type_text(&mut app, "xyz");
        assert_eq!(app.on_key(press(KeyCode::Enter)), vec![]);
        assert_eq!(app.composer.text(), "draft");
        assert!(app.help_open);

        // Esc only closes it: no abort, the draft stays.
        app.chat.busy = true;
        assert_eq!(app.on_key(press(KeyCode::Esc)), vec![]);
        assert!(!app.help_open);
        assert_eq!(app.composer.text(), "draft");

        app.on_key(press(KeyCode::F(1)));
        app.on_key(press(KeyCode::F(1)));
        assert!(!app.help_open, "F1 closes it too");

        app.on_key(press(KeyCode::F(1)));
        app.on_key(ctrl('c'));
        assert!(app.should_quit, "Ctrl-C still quits");
    }

    #[test]
    fn f1_opens_help_over_the_ask_box_without_answering() {
        let mut app = connected();
        app.apply(ServerMessage::ChatNeedsInput {
            request_id: "r1".into(),
            kind: orchestrator_protocol::PendingInputKind::Confirm,
            prompt: "ok?".into(),
            options: None,
        });
        assert!(app.ask_open());
        app.on_key(press(KeyCode::F(1)));
        assert!(app.help_open);
        assert_eq!(app.on_key(press(KeyCode::Enter)), vec![], "no answer sent");
        app.on_key(press(KeyCode::Esc));
        assert!(!app.help_open);
        assert!(app.ask_open(), "the ask box is still there");
    }

    // --- reconnect (T6, S8) ---

    #[test]
    fn a_dropped_connection_keeps_the_view_and_shows_the_retry() {
        let mut app = viewing_a();
        type_text(&mut app, "half a thought");
        app.ask.answering.insert("r1".into());
        let workers = app.workers.clone();

        app.on_server_event(ServerEvent::Closed("connection lost".into()));
        assert!(app.ask.answering.is_empty(), "lost answers show again");
        app.on_link_retrying(
            3,
            std::time::Duration::from_secs(2),
            "connection refused".into(),
        );
        assert_eq!(
            app.connection,
            ConnectionState::Reconnecting {
                attempt: 3,
                delay_ms: 2_000,
                reason: "connection refused".into()
            }
        );
        assert_eq!(app.workers, workers);
        assert_eq!(app.viewed_worker_id(), Some("a"));
        assert_eq!(app.composer.text(), "half a thought");

        app.on_connected(AuthInfo {
            version: "1".into(),
            daemon_id: "d2".into(),
        });
        assert!(app.is_connected());
        assert!(matches!(
            &app.connection,
            ConnectionState::Connected { url, .. } if url == "ws://127.0.0.1:4390/ws"
        ));
        assert_eq!(app.resume_requests(), vec![subscribe("a")]);
    }

    #[test]
    fn resume_requests_are_empty_without_an_open_worker() {
        assert_eq!(connected().resume_requests(), vec![]);
    }

    #[test]
    fn ctrl_r_while_disconnected_asks_to_reconnect_now() {
        let mut app = connected();
        app.on_key(ctrl('r'));
        assert!(!app.reconnect_requested);

        app.on_server_event(ServerEvent::Closed("gone".into()));
        assert_eq!(app.on_key(ctrl('r')), vec![]);
        assert!(app.reconnect_requested);
        assert_eq!(app.composer.text(), "");
    }

    #[test]
    fn a_new_endpoint_url_is_shown_once_connected() {
        let mut app = connected();
        app.on_server_event(ServerEvent::Closed("gone".into()));
        app.url = "ws://127.0.0.1:5000/ws".into();
        app.on_connected(AuthInfo {
            version: "1".into(),
            daemon_id: "d1".into(),
        });
        assert!(matches!(
            &app.connection,
            ConnectionState::Connected { url, .. } if url == "ws://127.0.0.1:5000/ws"
        ));
    }

    #[test]
    fn a_turn_cut_by_the_outage_stops_showing_as_running_until_it_streams_again() {
        let mut app = connected();
        app.apply(ServerMessage::ChatEvent {
            event: AgentStreamEvent::RunStart,
        });
        app.on_server_event(ServerEvent::Closed("gone".into()));
        assert!(!app.chat.busy, "it may have settled while we were away");

        app.on_connected(AuthInfo {
            version: "1".into(),
            daemon_id: "d1".into(),
        });
        app.apply(ServerMessage::ChatEvent {
            event: AgentStreamEvent::TextDelta {
                delta: "still going".into(),
            },
        });
        assert!(app.chat.busy, "a streamed delta means the turn still runs");
    }
}
