//! Shared in-process daemon for the TUI integration tests: a real
//! `build_router` over an in-memory store, with discovery files written to a
//! temp config dir like `orchestrator-daemon` does.

#![allow(dead_code)] // Each test binary uses a different subset.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use orchestrator_core::manager::{OrchestratorConfig, OrchestratorManager};
use orchestrator_core::profiles::ProfileRegistry;
use orchestrator_core::rotation::RotationLimits;
use orchestrator_core::runtime::{
    AgentRuntime, AgentSession, PromptDisposition, SessionState, SpawnSpec,
};
use orchestrator_core::store::StateStore;
use orchestrator_daemon::auth::load_or_create_token;
use orchestrator_daemon::server::{DaemonState, build_router};
use orchestrator_protocol::{
    AgentStreamEvent, ChatRole, ContextUsage, DeliveryMode, ImageAttachment, InputResponse,
    ServerMessage, WorkerRecord, WorkerStatus,
};
use orchestrator_tui::client::{self, ServerEvent};
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio::time::timeout;

pub fn seeded_worker(id: &str, label: &str, status: WorkerStatus, updated_at: i64) -> WorkerRecord {
    WorkerRecord {
        id: id.into(),
        label: label.into(),
        profile_id: "coder".into(),
        runtime: "gentle-shell".into(),
        model: None,
        thinking: None,
        cwd: None,
        status,
        session_ref: None,
        latest_summary: format!("{label} finished its task"),
        created_at: 1,
        updated_at,
    }
}

/// What the in-process daemon starts with.
#[derive(Default)]
pub struct Seed {
    pub workers: Vec<WorkerRecord>,
    /// Central chat history, oldest first.
    pub chat: Vec<(ChatRole, &'static str)>,
    /// Registered as the default `gentle-shell` runtime when present.
    pub runtime: Option<Arc<StubRuntime>>,
}

pub struct Daemon {
    pub dir: TempDir,
    pub url: String,
    /// For test setup the TUI cannot do itself (e.g. spawning a worker).
    pub manager: Arc<OrchestratorManager>,
}

pub async fn start_daemon(seed: Seed) -> Daemon {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    for worker in &seed.workers {
        store.insert_worker(worker).unwrap();
    }
    if !seed.chat.is_empty() {
        let session = store.ensure_active_chat_session("gentle-shell").unwrap();
        for (role, text) in &seed.chat {
            store
                .append_chat_message(&session.id, *role, &json!({ "text": text }))
                .unwrap();
        }
    }
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    if let Some(runtime) = seed.runtime {
        runtimes.insert("gentle-shell".into(), runtime);
    }

    let manager = OrchestratorManager::new(
        store,
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "test".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();
    let ws_token = load_or_create_token(&dir.path().join("token")).unwrap();
    let state = Arc::new(DaemonState {
        daemon_id: "daemon-tui-test".into(),
        ws_token,
        mcp_token: "unused".into(),
        manager: Arc::clone(&manager),
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "ws://127.0.0.1:{}/ws",
        listener.local_addr().unwrap().port()
    );
    tokio::spawn(async move {
        axum::serve(listener, build_router(state)).await.unwrap();
    });
    std::fs::write(
        dir.path().join("daemon.json"),
        format!(r#"{{"url":"{url}","port":0,"pid":1}}"#),
    )
    .unwrap();
    Daemon { dir, url, manager }
}

pub async fn next_message(connection: &mut client::Connection) -> ServerMessage {
    match timeout(Duration::from_secs(5), connection.incoming.recv())
        .await
        .expect("daemon reply in time")
        .expect("connection open")
    {
        ServerEvent::Message(message) => message,
        other => panic!("unexpected event: {other:?}"),
    }
}

/// Reads messages until `done` returns true for one of them; returns all read.
pub async fn read_until(
    connection: &mut client::Connection,
    mut done: impl FnMut(&ServerMessage) -> bool,
) -> Vec<ServerMessage> {
    let mut seen = Vec::new();
    loop {
        let message = next_message(connection).await;
        let finished = done(&message);
        seen.push(message);
        if finished {
            return seen;
        }
    }
}

/// Fake agent runtime. A prompt streams `echo: <prompt>` and settles, except
/// `hold`, which stays running until `chat.abort` settles it as aborted.
pub struct StubRuntime {
    pub sessions: Mutex<Vec<Arc<StubSession>>>,
    /// Context usage every session spawned from now on reports.
    pub usage: Mutex<Option<ContextUsage>>,
}

impl StubRuntime {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            sessions: Mutex::new(Vec::new()),
            usage: Mutex::new(None),
        })
    }

    pub fn latest(&self) -> Arc<StubSession> {
        self.sessions.lock().unwrap().last().cloned().unwrap()
    }
}

#[async_trait]
impl AgentRuntime for StubRuntime {
    fn id(&self) -> &str {
        "gentle-shell"
    }

    async fn spawn(&self, _spec: SpawnSpec) -> Result<Arc<dyn AgentSession>> {
        let (tx, _) = broadcast::channel(64);
        let session = Arc::new(StubSession {
            tx,
            sent: Mutex::new(Vec::new()),
            images: Mutex::new(Vec::new()),
            aborts: Mutex::new(0),
            responses: Mutex::new(Vec::new()),
            usage: Mutex::new(self.usage.lock().unwrap().clone()),
        });
        self.sessions.lock().unwrap().push(Arc::clone(&session));
        Ok(session)
    }
}

pub struct StubSession {
    tx: broadcast::Sender<AgentStreamEvent>,
    pub sent: Mutex<Vec<String>>,
    /// Images received with each `send`, in order.
    pub images: Mutex<Vec<Vec<ImageAttachment>>>,
    pub aborts: Mutex<usize>,
    /// `respond_ui_request` calls, in order.
    pub responses: Mutex<Vec<(String, InputResponse)>>,
    /// Returned by `get_context_usage`.
    pub usage: Mutex<Option<ContextUsage>>,
}

impl StubSession {
    /// Emits an event as if the agent produced it (e.g. `NeedsInput`).
    pub fn emit(&self, event: AgentStreamEvent) {
        let _ = self.tx.send(event);
    }
}

#[async_trait]
impl AgentSession for StubSession {
    async fn send(
        &self,
        message: &str,
        images: &[ImageAttachment],
        _mode: DeliveryMode,
    ) -> Result<PromptDisposition> {
        self.sent.lock().unwrap().push(message.to_string());
        self.images.lock().unwrap().push(images.to_vec());
        let tx = self.tx.clone();
        let hold = message == "hold";
        let reply = format!("echo: {message}");
        tokio::spawn(async move {
            let _ = tx.send(AgentStreamEvent::RunStart);
            let _ = tx.send(AgentStreamEvent::TextDelta {
                delta: reply.clone(),
            });
            if hold {
                return;
            }
            let _ = tx.send(AgentStreamEvent::MessageEnd {
                role: ChatRole::Assistant,
                text: reply,
            });
            let _ = tx.send(AgentStreamEvent::TurnSettled { aborted: false });
        });
        Ok(PromptDisposition::Started)
    }

    async fn abort(&self) -> Result<()> {
        *self.aborts.lock().unwrap() += 1;
        let _ = self
            .tx
            .send(AgentStreamEvent::TurnSettled { aborted: true });
        Ok(())
    }

    async fn get_state(&self) -> Result<SessionState> {
        Ok(SessionState::default())
    }

    async fn get_context_usage(&self) -> Result<Option<ContextUsage>> {
        Ok(self.usage.lock().unwrap().clone())
    }

    async fn switch_session(&self, _session_path: &Path) -> Result<()> {
        Ok(())
    }

    async fn new_session(&self, _parent_session: Option<&Path>) -> Result<SessionState> {
        Ok(SessionState::default())
    }

    async fn set_model(
        &self,
        _provider: &str,
        _model_id: &str,
        _thinking: Option<&str>,
    ) -> Result<()> {
        Ok(())
    }

    async fn respond_ui_request(&self, request_id: &str, response: InputResponse) -> Result<()> {
        self.responses
            .lock()
            .unwrap()
            .push((request_id.to_string(), response));
        Ok(())
    }

    fn subscribe(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.tx.subscribe()
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}
