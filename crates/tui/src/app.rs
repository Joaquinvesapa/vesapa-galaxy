//! Pure client-side view state. It only mirrors what the daemon reports;
//! no orchestration logic lives here.

use orchestrator_protocol::{
    ClientMessage, PendingInputRecord, PendingInputStatus, ServerMessage, WorkerRecord,
};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::client::{AuthInfo, ServerEvent};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting { url: String },
    Connected { url: String, auth: AuthInfo },
    Failed { message: String },
    Disconnected { reason: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub connection: ConnectionState,
    /// Sorted by `updated_at` descending (most recent activity first).
    pub workers: Vec<WorkerRecord>,
    /// Open pending inputs only.
    pub pending_inputs: Vec<PendingInputRecord>,
    pub selected_worker_id: Option<String>,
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
            last_error: None,
            should_quit: false,
        }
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
            ServerMessage::Error { code, message } => {
                self.last_error = Some(format!("{code}: {message}"));
            }
            // Chat, direct worker streams and profiles arrive in later sub-phases.
            _ => {}
        }
    }

    /// Handles a key press; returns a message to send to the daemon, if any.
    pub fn on_key(&mut self, key: KeyEvent) -> Option<ClientMessage> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        match key.code {
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.should_quit = true;
                None
            }
            KeyCode::Char('q') | KeyCode::Esc => {
                self.should_quit = true;
                None
            }
            KeyCode::Char('j') | KeyCode::Down => {
                self.move_selection(1);
                None
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.move_selection(-1);
                None
            }
            KeyCode::Char('r') => match self.connection {
                ConnectionState::Connected { .. } => Some(ClientMessage::WorkerList),
                _ => None,
            },
            _ => None,
        }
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
    use orchestrator_protocol::{PendingInputKind, WorkerStatus};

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
        app.on_key(press(KeyCode::Char('j')));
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
            app.on_key(press(KeyCode::Char('j')));
        }
        assert_eq!(app.selected_index(), Some(1));
    }

    #[test]
    fn refresh_requests_worker_list_only_when_connected() {
        let mut app = App::new("ws://127.0.0.1:4390/ws");
        assert_eq!(app.on_key(press(KeyCode::Char('r'))), None);

        let mut app = connected();
        assert_eq!(
            app.on_key(press(KeyCode::Char('r'))),
            Some(ClientMessage::WorkerList)
        );
    }

    #[test]
    fn quit_keys_set_should_quit() {
        for key in [
            press(KeyCode::Char('q')),
            press(KeyCode::Esc),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            let mut app = connected();
            app.on_key(key);
            assert!(app.should_quit, "{key:?} should quit");
        }
    }

    #[test]
    fn key_release_events_are_ignored() {
        let mut app = connected();
        let mut key = press(KeyCode::Char('q'));
        key.kind = KeyEventKind::Release;
        app.on_key(key);
        assert!(!app.should_quit);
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
        app.on_key(press(KeyCode::Char('j')));
        app.on_key(press(KeyCode::Char('j')));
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
        app.on_key(press(KeyCode::Char('j')));
        assert_eq!(app.selected_worker_id.as_deref(), Some("y"));
        app.apply(ServerMessage::WorkerDismissed {
            worker_id: "y".into(),
        });
        assert_eq!(ids(&app), ["x", "z"]);
        assert_eq!(app.selected_worker_id.as_deref(), Some("z"));
        assert_eq!(app.selected_index(), Some(1));
    }
}
