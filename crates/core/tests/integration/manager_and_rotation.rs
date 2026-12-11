use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use orchestrator_core::manager::{
    CentralPendingInput, DEFAULT_BACKGROUND_IDLE_DEBOUNCE, OrchestratorConfig, OrchestratorManager,
    SpawnWorkerRequest,
};
use orchestrator_core::profiles::ProfileRegistry;
use orchestrator_core::rotation::{
    HANDOFF_TYPE, RotationLimits, SessionRotator, handoff_text, write_handoff_session,
};
use orchestrator_core::runtime::{
    AgentRole, AgentRuntime, AgentSession, PromptDisposition, SessionState, SpawnSpec,
};
use orchestrator_core::store::StateStore;
use orchestrator_protocol::{
    AgentStreamEvent, ChatRole, ContextUsage, DeliveryMode, ImageAttachment, InputResponse,
    PendingInputKind, PendingInputRecord, PendingInputStatus, ServerMessage, WorkerEventKind,
    WorkerRecord, WorkerStatus,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::broadcast;

#[derive(Debug, Default)]
struct MockSessionState {
    sent_prompts: Vec<(String, DeliveryMode)>,
    sent_images: Vec<Vec<ImageAttachment>>,
    ui_responses: Vec<(String, InputResponse)>,
    switched_sessions: Vec<PathBuf>,
    new_session_parents: Vec<Option<PathBuf>>,
    session_file: Option<String>,
    is_streaming: bool,
    is_compacting: bool,
    fail_switch: bool,
    fail_send: bool,
    aborted: bool,
    shutdown: bool,
    shutdown_exit_code: Option<i32>,
    context_usage: Option<ContextUsage>,
}

struct MockSession {
    state: Mutex<MockSessionState>,
    tx: broadcast::Sender<AgentStreamEvent>,
}

impl MockSession {
    fn new(session_file: Option<PathBuf>) -> Arc<Self> {
        let (tx, _) = broadcast::channel(64);
        Arc::new(Self {
            state: Mutex::new(MockSessionState {
                session_file: session_file.map(|p| p.to_string_lossy().into_owned()),
                shutdown_exit_code: Some(0),
                ..Default::default()
            }),
            tx,
        })
    }

    fn emit(&self, event: AgentStreamEvent) {
        let _ = self.tx.send(event);
    }
}

#[async_trait]
impl AgentSession for MockSession {
    async fn send(
        &self,
        message: &str,
        images: &[ImageAttachment],
        mode: DeliveryMode,
    ) -> Result<PromptDisposition> {
        let mut st = self.state.lock().unwrap();
        if st.fail_send {
            return Err(anyhow!("simulated send failure"));
        }
        st.sent_prompts.push((message.to_string(), mode));
        st.sent_images.push(images.to_vec());
        Ok(PromptDisposition::Started)
    }

    async fn abort(&self) -> Result<()> {
        let mut st = self.state.lock().unwrap();
        st.aborted = true;
        st.is_streaming = false;
        Ok(())
    }

    async fn get_state(&self) -> Result<SessionState> {
        let st = self.state.lock().unwrap();
        Ok(SessionState {
            session_id: Some("mock-session".into()),
            session_file: st.session_file.clone(),
            is_streaming: st.is_streaming,
            is_compacting: st.is_compacting,
            model: Some("mock/model".into()),
            thinking_level: None,
        })
    }

    async fn get_context_usage(&self) -> Result<Option<ContextUsage>> {
        Ok(self.state.lock().unwrap().context_usage.clone())
    }

    async fn switch_session(&self, session_path: &Path) -> Result<()> {
        let mut st = self.state.lock().unwrap();
        if st.fail_switch {
            return Err(anyhow!("simulated switch failure"));
        }
        st.switched_sessions.push(session_path.to_path_buf());
        st.session_file = Some(session_path.to_string_lossy().into_owned());
        Ok(())
    }

    async fn new_session(&self, parent_session: Option<&Path>) -> Result<SessionState> {
        let mut st = self.state.lock().unwrap();
        st.new_session_parents
            .push(parent_session.map(Path::to_path_buf));
        let next = parent_session
            .and_then(|p| p.parent())
            .unwrap_or_else(|| Path::new("/tmp"))
            .join("fresh_fallback.jsonl");
        st.session_file = Some(next.to_string_lossy().into_owned());
        Ok(SessionState {
            session_id: Some("mock-fresh".into()),
            session_file: st.session_file.clone(),
            is_streaming: false,
            is_compacting: false,
            model: Some("mock/model".into()),
            thinking_level: None,
        })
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
        self.state
            .lock()
            .unwrap()
            .ui_responses
            .push((request_id.to_string(), response));
        Ok(())
    }

    fn subscribe(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.tx.subscribe()
    }

    async fn shutdown(&self) -> Result<()> {
        let code = {
            let mut st = self.state.lock().unwrap();
            st.shutdown = true;
            st.shutdown_exit_code
        };
        let _ = self.tx.send(AgentStreamEvent::Exited { code });
        Ok(())
    }
}

struct MockRuntime {
    id: String,
    spawned_specs: Mutex<Vec<SpawnSpec>>,
    sessions: Mutex<Vec<Arc<MockSession>>>,
    next_session_files: Mutex<Vec<Option<PathBuf>>>,
    next_context_usages: Mutex<Vec<Option<ContextUsage>>>,
    catalog: Mutex<Vec<orchestrator_protocol::ModelInfo>>,
    fail_next_spawn: Mutex<bool>,
    fail_next_send: Mutex<bool>,
}

impl MockRuntime {
    fn new(id: &str) -> Arc<Self> {
        Arc::new(Self {
            id: id.to_string(),
            spawned_specs: Mutex::new(Vec::new()),
            sessions: Mutex::new(Vec::new()),
            next_session_files: Mutex::new(Vec::new()),
            next_context_usages: Mutex::new(Vec::new()),
            catalog: Mutex::new(Vec::new()),
            fail_next_spawn: Mutex::new(false),
            fail_next_send: Mutex::new(false),
        })
    }

    fn latest_session(&self) -> Arc<MockSession> {
        self.sessions
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("spawned session")
    }
}

#[async_trait]
impl AgentRuntime for MockRuntime {
    fn id(&self) -> &str {
        &self.id
    }

    async fn list_models(
        &self,
        _home_dir: Option<&Path>,
    ) -> Result<Vec<orchestrator_protocol::ModelInfo>> {
        Ok(self.catalog.lock().unwrap().clone())
    }

    async fn spawn(&self, spec: SpawnSpec) -> Result<Arc<dyn AgentSession>> {
        self.spawned_specs.lock().unwrap().push(spec);
        {
            let mut fail = self.fail_next_spawn.lock().unwrap();
            if *fail {
                *fail = false;
                return Err(anyhow!("simulated spawn failure"));
            }
        }
        let file = {
            let mut q = self.next_session_files.lock().unwrap();
            if q.is_empty() { None } else { q.remove(0) }
        };
        let session = MockSession::new(file);
        {
            let mut q = self.next_context_usages.lock().unwrap();
            if !q.is_empty() {
                session.state.lock().unwrap().context_usage = q.remove(0);
            }
        }
        {
            let mut fail_send = self.fail_next_send.lock().unwrap();
            if *fail_send {
                *fail_send = false;
                session.state.lock().unwrap().fail_send = true;
            }
        }
        self.sessions.lock().unwrap().push(Arc::clone(&session));
        Ok(session)
    }
}

#[test]
fn handoff_text_prefers_latest_compaction_summary_and_writes_v3_handoff_file() {
    let dir = TempDir::new().unwrap();
    let old_file = dir.path().join("old_session.jsonl");
    let lines = [
        json!({"type":"session","version":3,"id":"s1","timestamp":"2026-01-01T00:00:00Z","cwd":"/tmp/work"}),
        json!({"type":"message","message":{"role":"user","content":"first question"}}),
        json!({"type":"compaction","summary":"Old summary"}),
        json!({"type":"compaction","summary":"Latest authoritative summary"}),
    ];
    fs::write(
        &old_file,
        lines
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();

    let text = handoff_text(&old_file).unwrap();
    assert!(text.contains("Latest authoritative summary"));
    assert!(!text.contains("Old summary"));

    let seed = write_handoff_session(&old_file, &text, Path::new("/tmp/fallback")).unwrap();
    let content = fs::read_to_string(&seed).unwrap();
    let mut rows = content.lines();
    let header: serde_json::Value = serde_json::from_str(rows.next().unwrap()).unwrap();
    let custom: serde_json::Value = serde_json::from_str(rows.next().unwrap()).unwrap();
    assert_eq!(header["type"], "session");
    assert_eq!(header["version"], 3);
    assert_eq!(header["cwd"], "/tmp/work");
    assert_eq!(header["parentSession"], old_file.to_string_lossy().as_ref());
    assert_eq!(custom["type"], "custom_message");
    assert_eq!(custom["customType"], HANDOFF_TYPE);
    assert_eq!(custom["display"], false);
    assert!(
        custom["content"]
            .as_str()
            .unwrap()
            .contains("Latest authoritative summary")
    );
}

#[test]
fn handoff_text_falls_back_to_previous_handoff_plus_recent_messages() {
    let dir = TempDir::new().unwrap();
    let old_file = dir.path().join("no_compaction.jsonl");
    let lines = [
        json!({"type":"session","version":3,"id":"s1","timestamp":"2026-01-01T00:00:00Z","cwd":"/tmp/work"}),
        json!({"type":"custom_message","customType":HANDOFF_TYPE,"content":"Previous note here","display":false}),
        json!({"type":"message","message":{"role":"user","content":"check status"}}),
        json!({"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"all green"}]}}),
    ];
    fs::write(
        &old_file,
        lines
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();

    let text = handoff_text(&old_file).unwrap();
    assert!(text.contains("Previous note here"));
    assert!(text.contains("User: check status"));
    assert!(text.contains("Assistant: all green"));
}

#[tokio::test]
async fn rotator_switches_session_when_idle_and_falls_back_to_new_session_on_error() {
    let dir = TempDir::new().unwrap();
    let old_file = dir.path().join("heavy.jsonl");
    let lines = [
        json!({"type":"session","version":3,"id":"s1","timestamp":"2026-01-01T00:00:00Z","cwd":"/tmp/work"}),
        json!({"type":"compaction","summary":"Condensed context"}),
        json!({"type":"compaction","summary":"Final condensed context"}),
    ];
    fs::write(
        &old_file,
        lines
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();

    let store = StateStore::open_in_memory().unwrap();
    let initial = store.ensure_active_chat_session("gentle-shell").unwrap();
    store
        .update_chat_session_ref(&initial.id, Some(&old_file.to_string_lossy()))
        .unwrap();

    let rotator = SessionRotator::new(RotationLimits {
        bytes: 10 * 1024 * 1024,
        compactions: 2,
        ..RotationLimits::default()
    });

    // While busy/streaming, rotation must NOT run.
    let session = MockSession::new(Some(old_file.clone()));
    session.state.lock().unwrap().is_streaming = true;
    let session_dyn: Arc<dyn AgentSession> = session.clone();
    assert!(
        !rotator
            .maybe_rotate(&session_dyn, &store, "gentle-shell", dir.path())
            .await
            .unwrap()
    );

    // Once idle, rotation writes handoff, switches session, and chains chat_sessions in SQLite.
    session.state.lock().unwrap().is_streaming = false;
    assert!(
        rotator
            .maybe_rotate(&session_dyn, &store, "gentle-shell", dir.path())
            .await
            .unwrap()
    );
    let sessions = store.list_chat_sessions().unwrap();
    assert_eq!(sessions.len(), 2);
    assert!(!sessions[0].active);
    assert!(sessions[1].active);
    assert!(
        sessions[1]
            .handoff_summary
            .as_deref()
            .unwrap()
            .contains("Final condensed context")
    );

    // On switch_session error, falls back to new_session so chat stays alive.
    let failing = MockSession::new(Some(old_file.clone()));
    failing.state.lock().unwrap().fail_switch = true;
    let failing_dyn: Arc<dyn AgentSession> = failing.clone();
    assert!(
        rotator
            .maybe_rotate(&failing_dyn, &store, "gentle-shell", dir.path())
            .await
            .unwrap()
    );
    let sessions = store.list_chat_sessions().unwrap();
    assert_eq!(sessions.len(), 3);
    assert!(
        sessions[2]
            .session_ref
            .as_deref()
            .unwrap()
            .ends_with("fresh_fallback.jsonl")
    );
}

#[tokio::test]
async fn orchestrator_manager_spawns_workers_isolates_transcripts_and_handles_needs_input() {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let profiles = ProfileRegistry::built_in();
    let mock_runtime = MockRuntime::new("gentle-shell");

    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());

    let manager = OrchestratorManager::new(
        store,
        profiles,
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "You are the central orchestrator.".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();

    let mut rx = manager.subscribe();

    // 1. Spawn a worker using the built-in `coder` profile.
    let worker = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Add unit tests for auth".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Auth tests".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: Some("Keep it minimal.".into()),
        })
        .await
        .unwrap();
    assert_eq!(worker.profile_id, "coder");
    assert_eq!(worker.status, WorkerStatus::Running);

    let worker_session = mock_runtime.latest_session();
    {
        let st = worker_session.state.lock().unwrap();
        assert_eq!(st.sent_prompts.len(), 1);
        assert!(st.sent_prompts[0].0.contains("Add unit tests for auth"));
        assert!(st.sent_prompts[0].0.contains("Keep it minimal."));
    }

    // 2. Worker emits a long assistant message and a NeedsInput request.
    let long_msg = "Implemented auth test suite.\n".to_string() + &"x".repeat(600);
    worker_session.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: long_msg,
    });
    worker_session.emit(AgentStreamEvent::NeedsInput {
        request_id: "req-42".into(),
        input_kind: PendingInputKind::Confirm,
        prompt: "Proceed with fixture update?".into(),
        options: None,
    });

    // Wait briefly for the worker event pump to process and broadcast.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerNeedsInput { input }) = rx.recv().await
                && input.id == "req-42"
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerNeedsInput broadcast");

    // Verify status snapshot has concise summary (bounded) and open input, while central chat stays clean.
    let snap = manager.get_worker_status(&worker.id, 10).unwrap();
    assert_eq!(snap.worker.status, WorkerStatus::WaitingInput);
    assert!(snap.worker.latest_summary.len() <= 240);
    assert_eq!(snap.open_inputs.len(), 1);
    assert_eq!(snap.open_inputs[0].id, "req-42");

    let (_sid, chat_msgs, _, _) = manager.chat_history(None, 50).unwrap();
    assert!(
        chat_msgs.iter().all(|m| m.role == ChatRole::SystemNotice),
        "only bounded system notices may appear in central chat, never worker user/assistant messages"
    );
    assert!(
        chat_msgs.iter().all(|m| {
            let text = m.content["text"].as_str().unwrap_or("");
            !text.contains("xxxx") && text.chars().count() <= 280
        }),
        "raw worker transcript must not leak into central chat"
    );

    // 3. Respond to pending input (simulating direct worker view or central chat relay).
    let resolved = manager
        .respond_worker_input(
            &worker.id,
            "req-42",
            InputResponse::Confirmed { confirmed: true },
        )
        .await
        .unwrap();
    assert_eq!(resolved.status, PendingInputStatus::Answered);
    {
        let st = worker_session.state.lock().unwrap();
        assert_eq!(st.ui_responses.len(), 1);
        assert_eq!(st.ui_responses[0].0, "req-42");
    }

    // 4. Worker finishes turn -> Idle, then stops cleanly.
    worker_session.emit(AgentStreamEvent::TurnSettled { aborted: false });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerUpdated { worker: w }) = rx.recv().await
                && w.id == worker.id
                && w.status == WorkerStatus::Idle
            {
                break;
            }
        }
    })
    .await
    .expect("Worker Idle update");

    let stopped = manager.stop_worker(&worker.id).await.unwrap();
    assert_eq!(stopped.status, WorkerStatus::Stopped);
    assert!(worker_session.state.lock().unwrap().shutdown);
}

#[tokio::test]
async fn orchestrator_manager_handles_central_chat_and_persists_messages() {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let profiles = ProfileRegistry::built_in();
    let mock_runtime = MockRuntime::new("gentle-shell");

    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());

    let manager = OrchestratorManager::new(
        store,
        profiles,
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "You are the central orchestrator.".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();

    let mut rx = manager.subscribe();
    let disposition = manager
        .send_chat("List active workers", &[], DeliveryMode::Default)
        .await
        .unwrap();
    assert_eq!(disposition, PromptDisposition::Started);
    {
        let specs = mock_runtime.spawned_specs.lock().unwrap();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].cwd.as_deref(), Some(dir.path()));
        assert!(!specs[0].load_context_files);
    }

    let central = mock_runtime.latest_session();
    central.emit(AgentStreamEvent::TextDelta {
        delta: "No active workers.".into(),
    });
    central.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "No active workers.".into(),
    });
    central.emit(AgentStreamEvent::TurnSettled { aborted: false });

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatEvent {
                event: AgentStreamEvent::TurnSettled { .. },
            }) = rx.recv().await
            {
                break;
            }
        }
    })
    .await
    .expect("central TurnSettled");

    let (_sid, messages, has_more, _) = manager.chat_history(None, 50).unwrap();
    assert!(!has_more);
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, ChatRole::User);
    assert_eq!(messages[0].content["text"], "List active workers");
    assert_eq!(messages[1].role, ChatRole::Assistant);
    assert_eq!(messages[1].content["text"], "No active workers.");
}

#[tokio::test]
async fn central_session_uses_neutral_workspace_and_disables_context_files() {
    // 1. When central_cwd is None, defaults to <data_dir>/central/vesapa-central, creates it,
    //    and disables context file loading (--no-context-files).
    let dir = TempDir::new().unwrap();
    let expected_workspace = dir.path().join("central").join("vesapa-central");
    assert!(!expected_workspace.exists());

    let store = StateStore::open_in_memory().unwrap();
    let profiles = ProfileRegistry::built_in();
    let mock_runtime = MockRuntime::new("gentle-shell");

    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());

    let manager = OrchestratorManager::new(
        store,
        profiles,
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: None,
            central_system_prompt: "Central prompt".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();

    manager
        .send_chat("Who are you?", &[], DeliveryMode::Default)
        .await
        .unwrap();

    let specs = mock_runtime.spawned_specs.lock().unwrap().clone();
    assert_eq!(specs.len(), 1);
    assert!(
        !specs[0].load_context_files,
        "central SpawnSpec must set load_context_files = false"
    );
    assert_eq!(
        specs[0].cwd.as_deref(),
        Some(expected_workspace.as_path()),
        "central_cwd=None must default to <data_dir>/central/vesapa-central"
    );
    assert!(
        expected_workspace.is_dir(),
        "default neutral central workspace directory must be created automatically"
    );

    // 2. When central_cwd is explicitly set inside <data_dir>/central/vesapa-central and does not
    //    exist yet, ensure_central_session creates it and still sets load_context_files = false.
    let dir2 = TempDir::new().unwrap();
    let nested_workspace = dir2
        .path()
        .join("central")
        .join("vesapa-central")
        .join("nested");
    assert!(!nested_workspace.exists());

    let store2 = StateStore::open_in_memory().unwrap();
    let mock_runtime2 = MockRuntime::new("gentle-shell");
    let mut runtimes2: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes2.insert("gentle-shell".into(), mock_runtime2.clone());

    let manager2 = OrchestratorManager::new(
        store2,
        ProfileRegistry::built_in(),
        runtimes2,
        OrchestratorConfig {
            data_dir: dir2.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(nested_workspace.clone()),
            central_system_prompt: "Central prompt".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();

    manager2
        .send_chat("Status?", &[], DeliveryMode::Default)
        .await
        .unwrap();

    let specs2 = mock_runtime2.spawned_specs.lock().unwrap().clone();
    assert_eq!(specs2.len(), 1);
    assert!(!specs2[0].load_context_files);
    assert_eq!(specs2[0].cwd.as_deref(), Some(nested_workspace.as_path()));
    assert!(
        nested_workspace.is_dir(),
        "central_cwd inside <data_dir>/central/workspace must be created automatically"
    );
}

#[tokio::test]
async fn manager_startup_reconciles_orphaned_workers_and_cancels_open_inputs() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("state.db");

    // Seed persisted SQLite state simulating a previous daemon run before crash/restart.
    {
        let store = StateStore::open(&db_path).unwrap();
        let make_worker = |id: &str, status: WorkerStatus, summary: &str| WorkerRecord {
            id: id.into(),
            label: format!("Worker {id}"),
            profile_id: "coder".into(),
            runtime: "gentle-shell".into(),
            model: None,
            thinking: None,
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            status,
            session_ref: None,
            latest_summary: summary.into(),
            created_at: 1_000,
            updated_at: 1_000,
        };

        store
            .insert_worker(&make_worker("w-start", WorkerStatus::Starting, ""))
            .unwrap();
        store
            .insert_worker(&make_worker("w-run", WorkerStatus::Running, "Building"))
            .unwrap();
        store
            .insert_worker(&make_worker(
                "w-wait",
                WorkerStatus::WaitingInput,
                "Waiting for input: Approve?",
            ))
            .unwrap();
        store
            .insert_worker(&make_worker("w-idle", WorkerStatus::Idle, "Ready"))
            .unwrap();
        store
            .insert_worker(&make_worker("w-done", WorkerStatus::Completed, "Finished"))
            .unwrap();

        store
            .insert_pending_input(&PendingInputRecord {
                id: "req-orphan".into(),
                worker_id: "w-wait".into(),
                kind: PendingInputKind::Confirm,
                prompt: "Approve?".into(),
                options: None,
                status: PendingInputStatus::Open,
                answer: None,
                created_at: 1_100,
                resolved_at: None,
            })
            .unwrap();
    }

    // Restart manager over the persisted store.
    let reopened = StateStore::open(&db_path).unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime);

    let manager = OrchestratorManager::new(
        reopened.clone(),
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "Central".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();

    let (workers, open_inputs) = manager.list_workers().unwrap();
    assert!(
        open_inputs.is_empty(),
        "stale open pending inputs must be cancelled on manager startup"
    );

    let by_id: HashMap<&str, &WorkerRecord> = workers.iter().map(|w| (w.id.as_str(), w)).collect();
    for orphan_id in ["w-start", "w-run", "w-wait", "w-idle"] {
        let w = by_id[orphan_id];
        assert_eq!(
            w.status,
            WorkerStatus::Stopped,
            "{orphan_id} should be stopped"
        );
        assert!(
            w.latest_summary.contains("daemon restarted"),
            "{orphan_id} summary should include restart reason, got: {}",
            w.latest_summary
        );
    }
    assert_eq!(by_id["w-done"].status, WorkerStatus::Completed);
    assert_eq!(by_id["w-done"].latest_summary, "Finished");

    let resolved_input = reopened
        .get_pending_input("req-orphan")
        .unwrap()
        .expect("pending input row exists");
    assert_eq!(resolved_input.status, PendingInputStatus::Cancelled);
    assert!(resolved_input.resolved_at.is_some());
}

#[tokio::test]
async fn manager_emits_bounded_central_notices_for_worker_milestones_without_leaking_transcripts() {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());

    let manager = OrchestratorManager::new(
        store,
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "Central".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();

    let mut rx = manager.subscribe();

    async fn next_notice(rx: &mut broadcast::Receiver<ServerMessage>) -> String {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(ServerMessage::ChatEvent {
                    event:
                        AgentStreamEvent::MessageEnd {
                            role: ChatRole::SystemNotice,
                            text,
                        },
                }) = rx.recv().await
                {
                    return text;
                }
            }
        })
        .await
        .expect("expected SystemNotice ChatEvent broadcast")
    }

    // 1. Spawn worker and emit raw verbose assistant transcript + NeedsInput.
    let worker = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Refactor login".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Auth worker".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let worker_session = mock_runtime.latest_session();

    let raw_transcript = format!("Finished initial scan.\n{}", "x".repeat(600));
    worker_session.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: raw_transcript,
    });
    let long_prompt = format!("Apply migration? {}", "y".repeat(400));
    worker_session.emit(AgentStreamEvent::NeedsInput {
        request_id: "req-notice-1".into(),
        input_kind: PendingInputKind::Confirm,
        prompt: long_prompt,
        options: None,
    });

    let needs_input_notice = next_notice(&mut rx).await;
    assert!(
        needs_input_notice.starts_with("◆ Worker 'Auth worker' (coder) necesita respuesta:"),
        "unexpected NeedsInput notice: {needs_input_notice}"
    );
    assert!(needs_input_notice.chars().count() <= 280);
    assert!(!needs_input_notice.contains("xxxx"));

    // 2. Answer input -> Running, then TurnSettled -> Idle emits concise notice.
    manager
        .respond_worker_input(
            &worker.id,
            "req-notice-1",
            InputResponse::Confirmed { confirmed: true },
        )
        .await
        .unwrap();
    worker_session.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Migration applied cleanly.".into(),
    });
    worker_session.emit(AgentStreamEvent::TurnSettled { aborted: false });

    let idle_notice = next_notice(&mut rx).await;
    assert!(
        idle_notice.starts_with("✓ Worker 'Auth worker' (coder) terminó turno:"),
        "unexpected TurnSettled notice: {idle_notice}"
    );
    assert!(idle_notice.contains("Migration applied cleanly."));
    assert!(idle_notice.chars().count() <= 280);

    // 3. Non-zero exit -> Failed emits failure notice.
    worker_session.emit(AgentStreamEvent::Exited { code: Some(2) });

    let failed_notice = next_notice(&mut rx).await;
    assert!(
        failed_notice.starts_with("✗ Worker 'Auth worker' (coder) falló:"),
        "unexpected Failed notice: {failed_notice}"
    );
    assert!(failed_notice.chars().count() <= 280);

    // 4. Direct Exited { code: Some(0) } from active (non-idle) state -> Completed notice.
    let worker2 = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "reviewer".into(),
            task: "Audit diff".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Quick check".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let worker2_session = mock_runtime.latest_session();
    worker2_session.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "No issues found.".into(),
    });
    worker2_session.emit(AgentStreamEvent::Exited { code: Some(0) });

    let completed_notice = next_notice(&mut rx).await;
    assert!(
        completed_notice.starts_with("✓ Worker 'Quick check' (reviewer) completado:"),
        "unexpected Completed notice: {completed_notice}"
    );
    assert!(completed_notice.contains("No issues found."));
    assert!(completed_notice.chars().count() <= 280);

    // 5. Spawn failure (runtime.spawn) emits start-failure notice.
    *mock_runtime.fail_next_spawn.lock().unwrap() = true;
    let spawn_err = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Will fail to spawn".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Broken spawn".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await;
    assert!(spawn_err.is_err());

    let spawn_fail_notice = next_notice(&mut rx).await;
    assert!(
        spawn_fail_notice.starts_with("✗ Worker 'Broken spawn' (coder) falló al iniciar:"),
        "unexpected spawn failure notice: {spawn_fail_notice}"
    );
    assert!(spawn_fail_notice.chars().count() <= 280);

    // 6. Initial send failure (session.send) emits start-failure notice.
    *mock_runtime.fail_next_send.lock().unwrap() = true;
    let send_err = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Will fail initial send".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Broken send".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await;
    assert!(send_err.is_err());

    let send_fail_notice = next_notice(&mut rx).await;
    assert!(
        send_fail_notice.starts_with("✗ Worker 'Broken send' (coder) falló al iniciar:"),
        "unexpected send failure notice: {send_fail_notice}"
    );
    assert!(send_fail_notice.chars().count() <= 280);

    // 7. Aborted TurnSettled -> Idle emits aborted wording, and subsequent Exited(0) from Idle
    //    does not emit a duplicate completion notice.
    let worker3 = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "general".into(),
            task: "Long search".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Abortable".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let worker3_session = mock_runtime.latest_session();
    worker3_session.emit(AgentStreamEvent::TurnSettled { aborted: true });

    let aborted_notice = next_notice(&mut rx).await;
    assert!(
        aborted_notice.starts_with("✓ Worker 'Abortable' (general) terminó turno (abortado):"),
        "unexpected aborted TurnSettled notice: {aborted_notice}"
    );
    assert!(aborted_notice.chars().count() <= 280);

    worker3_session.emit(AgentStreamEvent::Exited { code: Some(0) });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerUpdated { worker: w }) = rx.recv().await
                && w.id == worker3.id
                && w.status == WorkerStatus::Completed
            {
                break;
            }
        }
    })
    .await
    .expect("worker3 Completed update");

    // 8. Verify persisted chat_messages: only bounded SystemNotice entries, zero raw transcripts,
    //    zero worker User/Assistant messages, and zero central LLM spawns.
    let (_sid, messages, _, _) = manager.chat_history(None, 50).unwrap();
    assert_eq!(messages.len(), 7);
    let expected_notices = [
        (Some(worker.id.as_str()), needs_input_notice),
        (Some(worker.id.as_str()), idle_notice),
        (Some(worker.id.as_str()), failed_notice),
        (Some(worker2.id.as_str()), completed_notice),
        (None, spawn_fail_notice),
        (None, send_fail_notice),
        (Some(worker3.id.as_str()), aborted_notice),
    ];
    for (i, (expected_wid, expected_text)) in expected_notices.iter().enumerate() {
        assert_eq!(messages[i].role, ChatRole::SystemNotice);
        assert_eq!(
            messages[i].content["text"].as_str(),
            Some(expected_text.as_str())
        );
        if let Some(wid) = expected_wid {
            assert_eq!(messages[i].content["worker_id"].as_str(), Some(*wid));
        } else {
            assert!(messages[i].content["worker_id"].as_str().is_some());
        }
    }

    for msg in &messages {
        assert_eq!(msg.role, ChatRole::SystemNotice);
        let text = msg.content["text"].as_str().expect("notice text");
        assert!(text.chars().count() <= 280);
        assert!(
            !text.contains("xxxx"),
            "raw worker transcript leaked: {text}"
        );
    }

    // Only the 5 worker spawn attempts happened; central session was never started (0 LLM tokens).
    assert_eq!(mock_runtime.spawned_specs.lock().unwrap().len(), 5);
}

#[tokio::test]
async fn worker_user_prompts_are_not_duplicated_when_runtime_echoes_message_end() {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());

    let manager = OrchestratorManager::new(
        store,
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "Central".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();

    let mut rx = manager.subscribe();

    let worker = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Initial task".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Dedup worker".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();

    // Verify worker uses isolated home + lean semantic ToolPolicy (no runtime-specific env leak).
    {
        let specs = mock_runtime.spawned_specs.lock().unwrap();
        assert_eq!(specs[0].role, AgentRole::Worker);
        assert!(specs[0].home_dir.is_some());
        assert!(!specs[0].tool_policy.allow_nested_subagents);
        assert!(!specs[0].tool_policy.allow_mcp);
        assert!(!specs[0].env.contains_key("GENTLE_SHELL_INTERACTIVE_HOST"));
    }

    let session = mock_runtime.latest_session();

    // Runtime echoes back the initial user prompt via Pi RPC message_end.
    session.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::User,
        text: "Initial task".into(),
    });

    // Follow-up message via send_worker_message, also echoed back by Pi RPC.
    manager
        .send_worker_message(
            &worker.id,
            "Follow-up instruction",
            &[],
            DeliveryMode::Default,
        )
        .await
        .unwrap();
    session.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::User,
        text: "Follow-up instruction".into(),
    });
    session.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Done.".into(),
    });
    session.emit(AgentStreamEvent::TurnSettled { aborted: false });

    let mut broadcast_messages = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Ok(ServerMessage::WorkerEvent {
                    worker_id,
                    event: AgentStreamEvent::MessageEnd { role, text },
                }) if worker_id == worker.id => {
                    broadcast_messages.push((role, text));
                }
                Ok(ServerMessage::WorkerUpdated { worker: w })
                    if w.id == worker.id && w.status == WorkerStatus::Idle =>
                {
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("worker settled to Idle");

    assert_eq!(
        broadcast_messages,
        vec![
            (ChatRole::User, "Initial task".to_string()),
            (ChatRole::User, "Follow-up instruction".to_string()),
            (ChatRole::Assistant, "Done.".to_string()),
        ]
    );

    let events = manager.list_worker_events(&worker.id, None).unwrap();
    let user_texts: Vec<&str> = events
        .iter()
        .filter(|e| e.kind == WorkerEventKind::Message && e.payload["role"] == "user")
        .filter_map(|e| e.payload["text"].as_str())
        .collect();
    assert_eq!(user_texts, vec!["Initial task", "Follow-up instruction"]);

    let assistant_texts: Vec<&str> = events
        .iter()
        .filter(|e| e.kind == WorkerEventKind::Message && e.payload["role"] == "assistant")
        .filter_map(|e| e.payload["text"].as_str())
        .collect();
    assert_eq!(assistant_texts, vec!["Done."]);
}

#[tokio::test]
async fn worker_run_start_flips_idle_to_running_and_background_activity_prevents_premature_idle() {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());

    let manager = OrchestratorManager::new(
        store,
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "Central".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();
    assert_eq!(
        manager.background_idle_debounce(),
        DEFAULT_BACKGROUND_IDLE_DEBOUNCE
    );
    manager.set_background_idle_debounce(Duration::from_millis(50));

    let mut rx = manager.subscribe();

    let worker = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Delegate work".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Async worker".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let session = mock_runtime.latest_session();

    // 1. Active turn spawns 1 subagent and 1 background job, then main turn settles.
    session.emit(AgentStreamEvent::RunStart);
    session.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Dispatched subagent and background job.".into(),
    });
    session.emit(AgentStreamEvent::BackgroundActivity {
        active_subagents: 1,
        active_jobs: 1,
        summary: Some("Waiting on 1 subagent and 1 job".into()),
    });
    session.emit(AgentStreamEvent::TurnSettled { aborted: false });

    // Wait for WorkerEvent(TurnSettled) so we know TurnSettled has been processed.
    let mut saw_premature_idle = false;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Ok(ServerMessage::WorkerUpdated { worker: w })
                    if w.id == worker.id && w.status == WorkerStatus::Idle =>
                {
                    saw_premature_idle = true;
                }
                Ok(ServerMessage::WorkerEvent {
                    worker_id,
                    event: AgentStreamEvent::TurnSettled { .. },
                }) if worker_id == worker.id => {
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("TurnSettled event");

    assert!(
        !saw_premature_idle,
        "worker must stay Running while subagents/jobs are active"
    );
    let snap = manager.get_worker_status(&worker.id, 10).unwrap();
    assert_eq!(snap.worker.status, WorkerStatus::Running);
    assert!(
        snap.worker.latest_summary.contains("1 subagent")
            && snap.worker.latest_summary.contains("1 job"),
        "expected concise background summary, got: {}",
        snap.worker.latest_summary
    );
    let (_sid, chat_msgs, _, _) = manager.chat_history(None, 50).unwrap();
    assert!(
        chat_msgs.is_empty(),
        "must not emit 'terminó turno' while background work is still active: {chat_msgs:?}"
    );

    // 2. Subagent finishes, 1 job remains -> still Running, still no 'terminó turno'.
    session.emit(AgentStreamEvent::BackgroundActivity {
        active_subagents: 0,
        active_jobs: 1,
        summary: Some("Waiting on 1 background job".into()),
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerEvent {
                worker_id,
                event:
                    AgentStreamEvent::BackgroundActivity {
                        active_subagents: 0,
                        active_jobs: 1,
                        ..
                    },
            }) = rx.recv().await
                && worker_id == worker.id
            {
                break;
            }
        }
    })
    .await
    .expect("BackgroundActivity (0, 1)");

    let snap2 = manager.get_worker_status(&worker.id, 10).unwrap();
    assert_eq!(snap2.worker.status, WorkerStatus::Running);
    assert!(
        snap2.worker.latest_summary.contains("1 job")
            && !snap2.worker.latest_summary.contains("subagent"),
        "expected job-only background summary, got: {}",
        snap2.worker.latest_summary
    );
    let (_sid, chat_msgs, _, _) = manager.chat_history(None, 50).unwrap();
    assert!(chat_msgs.is_empty());

    // 3. Last job finishes -> transitions to Idle and emits central 'terminó turno' notice.
    session.emit(AgentStreamEvent::BackgroundActivity {
        active_subagents: 0,
        active_jobs: 0,
        summary: None,
    });
    let mut saw_idle = false;
    let mut saw_notice = None;
    tokio::time::timeout(Duration::from_secs(2), async {
        while !saw_idle || saw_notice.is_none() {
            match rx.recv().await {
                Ok(ServerMessage::WorkerUpdated { worker: w })
                    if w.id == worker.id && w.status == WorkerStatus::Idle =>
                {
                    saw_idle = true;
                }
                Ok(ServerMessage::ChatEvent {
                    event:
                        AgentStreamEvent::MessageEnd {
                            role: ChatRole::SystemNotice,
                            text,
                        },
                }) => {
                    saw_notice = Some(text);
                }
                _ => {}
            }
        }
    })
    .await
    .expect("Idle transition and central milestone notice");

    let notice = saw_notice.unwrap();
    assert!(
        notice.starts_with("✓ Worker 'Async worker' (coder) terminó turno"),
        "unexpected notice: {notice}"
    );
    assert!(
        notice.contains("Dispatched subagent and background job."),
        "debounced idle notice should restore last assistant summary, got: {notice}"
    );
    assert!(
        !notice.contains("Working in background"),
        "debounced idle notice must not leak background summary, got: {notice}"
    );

    // 4. Worker is now Idle; a self-triggered RunStart must flip it back to Running.
    session.emit(AgentStreamEvent::RunStart);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerUpdated { worker: w }) = rx.recv().await
                && w.id == worker.id
                && w.status == WorkerStatus::Running
            {
                break;
            }
        }
    })
    .await
    .expect("RunStart flips Idle -> Running");

    assert_eq!(
        manager
            .get_worker_status(&worker.id, 10)
            .unwrap()
            .worker
            .status,
        WorkerStatus::Running
    );

    // 5. Normal TurnSettled with no background activity transitions back to Idle.
    session.emit(AgentStreamEvent::TurnSettled { aborted: false });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerUpdated { worker: w }) = rx.recv().await
                && w.id == worker.id
                && w.status == WorkerStatus::Idle
            {
                break;
            }
        }
    })
    .await
    .expect("second Idle transition");

    manager.stop_worker(&worker.id).await.unwrap();
}

#[tokio::test]
async fn shutdown_marks_live_workers_stopped_cancels_inputs_and_ignores_code_130_exit() {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());

    let manager = OrchestratorManager::new(
        store.clone(),
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "Central".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();

    let mut rx = manager.subscribe();

    // Worker 1: Running, whose child exits with code 130 (SIGINT) on shutdown.
    let w_running = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Long build".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Runner".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s_running = mock_runtime.latest_session();
    s_running.state.lock().unwrap().shutdown_exit_code = Some(130);

    // Worker 2: WaitingInput with an open pending input, also exits with code 130.
    let w_waiting = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Ask question".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Waiter".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s_waiting = mock_runtime.latest_session();
    s_waiting.state.lock().unwrap().shutdown_exit_code = Some(130);
    s_waiting.emit(AgentStreamEvent::NeedsInput {
        request_id: "req-shutdown-1".into(),
        input_kind: PendingInputKind::Confirm,
        prompt: "Continue?".into(),
        options: None,
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerNeedsInput { input }) = rx.recv().await
                && input.id == "req-shutdown-1"
            {
                break;
            }
        }
    })
    .await
    .expect("NeedsInput persisted before shutdown");

    // Worker 3: Already Completed before shutdown; must remain Completed.
    let w_done = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "reviewer".into(),
            task: "Done task".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Finished".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s_done = mock_runtime.latest_session();
    s_done.emit(AgentStreamEvent::Exited { code: Some(0) });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerUpdated { worker }) = rx.recv().await
                && worker.id == w_done.id
                && worker.status == WorkerStatus::Completed
            {
                break;
            }
        }
    })
    .await
    .expect("w_done completed");

    // Trigger clean daemon shutdown.
    manager.shutdown().await;

    // Wait for both code-130 Exited events to be processed by worker event pumps.
    let mut exited_ids = std::collections::HashSet::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        while exited_ids.len() < 2 {
            if let Ok(ServerMessage::WorkerEvent {
                worker_id,
                event: AgentStreamEvent::Exited { code: Some(130) },
            }) = rx.recv().await
            {
                exited_ids.insert(worker_id);
            }
        }
    })
    .await
    .expect("both Exited(130) events pumped");

    // Also simulate a late Exited(130) after shutdown has finished.
    s_running.emit(AgentStreamEvent::Exited { code: Some(130) });
    tokio::time::sleep(Duration::from_millis(50)).await;

    let snap_running = manager.get_worker_status(&w_running.id, 10).unwrap();
    assert_eq!(
        snap_running.worker.status,
        WorkerStatus::Stopped,
        "running worker must be Stopped after clean shutdown, never Failed"
    );

    let snap_waiting = manager.get_worker_status(&w_waiting.id, 10).unwrap();
    assert_eq!(
        snap_waiting.worker.status,
        WorkerStatus::Stopped,
        "waiting worker must be Stopped after clean shutdown, never Failed"
    );
    assert!(
        snap_waiting.open_inputs.is_empty(),
        "open pending inputs must be cancelled on shutdown"
    );
    let resolved = store
        .get_pending_input("req-shutdown-1")
        .unwrap()
        .expect("pending input row exists");
    assert_eq!(resolved.status, PendingInputStatus::Cancelled);

    let snap_done = manager.get_worker_status(&w_done.id, 10).unwrap();
    assert_eq!(snap_done.worker.status, WorkerStatus::Completed);

    // Ensure no failure central notice was emitted for shutdown.
    let (_sid, chat_msgs, _, _) = manager.chat_history(None, 50).unwrap();
    assert!(
        chat_msgs.iter().all(|m| {
            let text = m.content["text"].as_str().unwrap_or("");
            !text.contains("falló") && !text.contains("130")
        }),
        "clean shutdown must never emit a failure central notice: {chat_msgs:?}"
    );
}

#[tokio::test]
async fn dismiss_worker_rejects_active_deletes_terminal_and_broadcasts_dismissed() {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());

    let manager = OrchestratorManager::new(
        store,
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "Central".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();

    let mut rx = manager.subscribe();

    // Missing worker returns error.
    assert!(manager.dismiss_worker("non-existent").is_err());

    // 1. Running worker must be rejected with exact guidance and remain intact.
    let w_run = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Still running".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Running".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let err_run = manager.dismiss_worker(&w_run.id).unwrap_err();
    assert_eq!(
        err_run.to_string(),
        format!("cannot dismiss active worker '{}'; stop it first", w_run.id)
    );
    assert!(manager.get_worker_status(&w_run.id, 5).is_ok());

    // 2. Idle worker must also be rejected and remain intact.
    let w_idle = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Becomes idle".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Idle".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s_idle = mock_runtime.latest_session();
    s_idle.emit(AgentStreamEvent::TurnSettled { aborted: false });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerUpdated { worker }) = rx.recv().await
                && worker.id == w_idle.id
                && worker.status == WorkerStatus::Idle
            {
                break;
            }
        }
    })
    .await
    .expect("w_idle became Idle");

    let err_idle = manager.dismiss_worker(&w_idle.id).unwrap_err();
    assert_eq!(
        err_idle.to_string(),
        format!(
            "cannot dismiss active worker '{}'; stop it first",
            w_idle.id
        )
    );
    assert!(manager.get_worker_status(&w_idle.id, 5).is_ok());

    // 3. Stopped worker can be dismissed and broadcasts WorkerDismissed.
    manager.stop_worker(&w_run.id).await.unwrap();
    manager.dismiss_worker(&w_run.id).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerDismissed { worker_id }) = rx.recv().await
                && worker_id == w_run.id
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerDismissed for stopped worker");
    assert!(manager.get_worker_status(&w_run.id, 5).is_err());

    // 4. Failed worker can be dismissed and broadcasts WorkerDismissed.
    let w_fail = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Fails".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Failed".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s_fail = mock_runtime.latest_session();
    s_fail.emit(AgentStreamEvent::Exited { code: Some(1) });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerUpdated { worker }) = rx.recv().await
                && worker.id == w_fail.id
                && worker.status == WorkerStatus::Failed
            {
                break;
            }
        }
    })
    .await
    .expect("w_fail Failed");

    manager.dismiss_worker(&w_fail.id).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerDismissed { worker_id }) = rx.recv().await
                && worker_id == w_fail.id
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerDismissed for failed worker");
    assert!(manager.get_worker_status(&w_fail.id, 5).is_err());

    // 5. Completed worker can be dismissed and broadcasts WorkerDismissed.
    let w_done = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "reviewer".into(),
            task: "Completes".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Completed".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s_done = mock_runtime.latest_session();
    s_done.emit(AgentStreamEvent::Exited { code: Some(0) });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerUpdated { worker }) = rx.recv().await
                && worker.id == w_done.id
                && worker.status == WorkerStatus::Completed
            {
                break;
            }
        }
    })
    .await
    .expect("w_done Completed");

    manager.dismiss_worker(&w_done.id).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerDismissed { worker_id }) = rx.recv().await
                && worker_id == w_done.id
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerDismissed for completed worker");
    assert!(manager.get_worker_status(&w_done.id, 5).is_err());

    // Only the untouched Idle worker remains.
    let (workers, _) = manager.list_workers().unwrap();
    assert_eq!(workers.len(), 1);
    assert_eq!(workers[0].id, w_idle.id);

    manager.shutdown().await;
}

#[tokio::test]
async fn background_activity_zero_followed_by_run_start_does_not_falsely_settle_or_leak_bg_summary()
{
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());

    let manager = OrchestratorManager::new(
        store,
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "Central".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();
    manager.set_background_idle_debounce(Duration::from_millis(80));

    let mut rx = manager.subscribe();

    // Activate Central and let it settle to idle so we can verify proactive wake-up after debounce.
    manager
        .send_chat("Watch the worker", &[], DeliveryMode::Default)
        .await
        .unwrap();
    let central_session = mock_runtime.latest_session();
    central_session.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Watching.".into(),
    });
    central_session.emit(AgentStreamEvent::TurnSettled { aborted: false });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatEvent {
                event: AgentStreamEvent::TurnSettled { .. },
            }) = rx.recv().await
            {
                break;
            }
        }
    })
    .await
    .expect("central settled");

    let worker = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Investigate flaky test".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Subagent race".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let session = mock_runtime.latest_session();

    // Active turn emits a real summary, spawns 1 subagent, and settles main turn.
    session.emit(AgentStreamEvent::RunStart);
    session.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Spawned helper subagent to scan logs.".into(),
    });
    session.emit(AgentStreamEvent::BackgroundActivity {
        active_subagents: 1,
        active_jobs: 0,
        summary: Some("Waiting on 1 subagent".into()),
    });
    session.emit(AgentStreamEvent::TurnSettled { aborted: false });

    // Wait until TurnSettled is processed and summary becomes "Working in background: 1 subagent".
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerEvent {
                worker_id,
                event: AgentStreamEvent::TurnSettled { .. },
            }) = rx.recv().await
                && worker_id == worker.id
            {
                break;
            }
        }
    })
    .await
    .expect("TurnSettled processed");

    // Subagent finishes -> BackgroundActivity(0, 0), followed quickly (10ms) by RunStart
    // as the parent worker starts its follow-up turn to synthesize subagent results.
    session.emit(AgentStreamEvent::BackgroundActivity {
        active_subagents: 0,
        active_jobs: 0,
        summary: None,
    });
    tokio::time::sleep(Duration::from_millis(10)).await;
    session.emit(AgentStreamEvent::RunStart);

    // Wait past the debounce window (120ms > 80ms) while RunStart is active;
    // verify no false Idle, no premature notice, and no premature Central wake.
    let mut saw_false_idle = false;
    let mut saw_false_notice = false;
    let _ = tokio::time::timeout(Duration::from_millis(120), async {
        loop {
            match rx.recv().await {
                Ok(ServerMessage::WorkerUpdated { worker: w })
                    if w.id == worker.id && w.status == WorkerStatus::Idle =>
                {
                    saw_false_idle = true;
                }
                Ok(ServerMessage::ChatEvent {
                    event:
                        AgentStreamEvent::MessageEnd {
                            role: ChatRole::SystemNotice,
                            ..
                        },
                }) => {
                    saw_false_notice = true;
                }
                _ => {}
            }
        }
    })
    .await;

    assert!(
        !saw_false_idle,
        "BackgroundActivity(0,0) followed quickly by RunStart must NOT falsely mark Idle"
    );
    assert!(
        !saw_false_notice,
        "BackgroundActivity(0,0) followed quickly by RunStart must NOT emit 'terminó turno: Working in background'"
    );
    assert_eq!(
        central_session.state.lock().unwrap().sent_prompts.len(),
        1,
        "cancelled debounce must not wake Central"
    );

    // Now the follow-up turn produces the real final assistant summary, runs one more subagent,
    // settles the main turn, and then goes genuinely quiet past the 80ms debounce window.
    session.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Root cause found: missing mutex guard.".into(),
    });
    session.emit(AgentStreamEvent::BackgroundActivity {
        active_subagents: 1,
        active_jobs: 0,
        summary: Some("Waiting on 1 subagent".into()),
    });
    session.emit(AgentStreamEvent::TurnSettled { aborted: false });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerEvent {
                worker_id,
                event: AgentStreamEvent::TurnSettled { .. },
            }) = rx.recv().await
                && worker_id == worker.id
            {
                break;
            }
        }
    })
    .await
    .expect("second TurnSettled processed");

    assert_eq!(
        manager
            .get_worker_status(&worker.id, 5)
            .unwrap()
            .worker
            .latest_summary,
        "Working in background: 1 subagent"
    );

    session.emit(AgentStreamEvent::BackgroundActivity {
        active_subagents: 0,
        active_jobs: 0,
        summary: None,
    });

    // Wait for debounced Idle transition and SystemNotice.
    let mut settled_worker = None;
    let mut settled_notice = None;
    tokio::time::timeout(Duration::from_secs(2), async {
        while settled_worker.is_none() || settled_notice.is_none() {
            match rx.recv().await {
                Ok(ServerMessage::WorkerUpdated { worker: w })
                    if w.id == worker.id && w.status == WorkerStatus::Idle =>
                {
                    settled_worker = Some(w);
                }
                Ok(ServerMessage::ChatEvent {
                    event:
                        AgentStreamEvent::MessageEnd {
                            role: ChatRole::SystemNotice,
                            text,
                        },
                }) => {
                    settled_notice = Some(text);
                }
                _ => {}
            }
        }
    })
    .await
    .expect("debounced Idle + SystemNotice");

    let settled_worker = settled_worker.unwrap();
    assert_eq!(
        settled_worker.latest_summary,
        "Root cause found: missing mutex guard."
    );
    let notice = settled_notice.unwrap();
    assert!(
        notice.contains("Root cause found: missing mutex guard."),
        "notice should contain restored assistant summary, got: {notice}"
    );
    assert!(
        !notice.contains("Working in background"),
        "notice must not contain stale background summary, got: {notice}"
    );

    // Central must also be proactively woken with the restored summary.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if central_session.state.lock().unwrap().sent_prompts.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Central woken after debounced background-to-idle completion");

    {
        let st = central_session.state.lock().unwrap();
        let (prompt, mode) = &st.sent_prompts[1];
        assert_eq!(*mode, DeliveryMode::Default);
        assert!(
            prompt.contains("Root cause found: missing mutex guard."),
            "wake prompt should contain restored summary, got: {prompt}"
        );
        assert!(
            !prompt.contains("Working in background"),
            "wake prompt must not contain stale background summary, got: {prompt}"
        );
    }

    manager.shutdown().await;
}

#[tokio::test]
async fn worker_completion_and_failure_proactively_wake_active_central_without_fake_user_row() {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());

    let manager = OrchestratorManager::new(
        store,
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "Central".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();

    let mut rx = manager.subscribe();

    // Activate Central via a normal user message and let Central settle to idle.
    manager
        .send_chat("Please coordinate workers", &[], DeliveryMode::Default)
        .await
        .unwrap();
    let central_session = mock_runtime.latest_session();
    central_session.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "On it.".into(),
    });
    central_session.emit(AgentStreamEvent::TurnSettled { aborted: false });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatEvent {
                event: AgentStreamEvent::TurnSettled { .. },
            }) = rx.recv().await
            {
                break;
            }
        }
    })
    .await
    .expect("central settled");

    // 1. Spawn a worker and complete its turn while Central is IDLE -> DeliveryMode::Default.
    let w1 = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Fix auth bug".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Auth fix".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s1 = mock_runtime.latest_session();
    s1.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Auth bug fixed and verified.".into(),
    });
    s1.emit(AgentStreamEvent::TurnSettled { aborted: false });

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if central_session.state.lock().unwrap().sent_prompts.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Central should be woken when worker finishes turn");

    {
        let st = central_session.state.lock().unwrap();
        let (prompt, mode) = &st.sent_prompts[1];
        assert_eq!(*mode, DeliveryMode::Default);
        assert!(
            prompt.starts_with("[Worker update] Worker 'Auth fix'"),
            "prompt: {prompt}"
        );
        assert!(
            prompt.contains(&format!("id={}", w1.id)),
            "prompt: {prompt}"
        );
        assert!(prompt.contains("profile=coder"), "prompt: {prompt}");
        assert!(prompt.contains("status=idle"), "prompt: {prompt}");
        assert!(
            prompt.contains("Auth bug fixed and verified."),
            "prompt: {prompt}"
        );
    }

    // 2. While Central is now BUSY (hasn't settled the previous wake), a second worker fails -> DeliveryMode::FollowUp.
    let w2 = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "reviewer".into(),
            task: "Audit diff".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Diff audit".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s2 = mock_runtime.latest_session();
    s2.emit(AgentStreamEvent::Exited { code: Some(1) });

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if central_session.state.lock().unwrap().sent_prompts.len() >= 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Central should be woken with FollowUp when worker fails while Central is busy");

    {
        let st = central_session.state.lock().unwrap();
        let (prompt, mode) = &st.sent_prompts[2];
        assert_eq!(*mode, DeliveryMode::FollowUp);
        assert!(
            prompt.starts_with("[Worker update] Worker 'Diff audit'"),
            "prompt: {prompt}"
        );
        assert!(
            prompt.contains(&format!("id={}", w2.id)),
            "prompt: {prompt}"
        );
        assert!(prompt.contains("status=failed"), "prompt: {prompt}");
    }

    // 3. Synchronous spawn failure returns Err to the caller and must NOT queue a duplicate wake.
    *mock_runtime.fail_next_spawn.lock().unwrap() = true;
    let spawn_err = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Broken start".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Broken start".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await;
    assert!(spawn_err.is_err());

    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        central_session.state.lock().unwrap().sent_prompts.len(),
        3,
        "synchronous spawn failure must not queue a redundant Central wake prompt"
    );

    // 4. Direct Exited(0) from active state -> Completed also wakes Central.
    let w3 = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "reviewer".into(),
            task: "Quick pass".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Direct complete".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s3 = mock_runtime.latest_session();
    s3.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "All checks green.".into(),
    });
    s3.emit(AgentStreamEvent::Exited { code: Some(0) });

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if central_session.state.lock().unwrap().sent_prompts.len() >= 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Central woken on direct Exited(0) Completed");

    {
        let st = central_session.state.lock().unwrap();
        let (prompt, mode) = &st.sent_prompts[3];
        assert_eq!(*mode, DeliveryMode::FollowUp);
        assert!(
            prompt.contains(&format!("id={}", w3.id)),
            "prompt: {prompt}"
        );
        assert!(prompt.contains("status=completed"), "prompt: {prompt}");
        assert!(prompt.contains("All checks green."), "prompt: {prompt}");
        assert!(
            prompt.contains("without calling agent_status or agent_output"),
            "wake prompt should discourage unnecessary tool re-fetches: {prompt}"
        );
    }

    // 5. Verify NO fake ChatRole::User rows were persisted for the wake prompts.
    let (_sid, chat_msgs, _, _) = manager.chat_history(None, 50).unwrap();
    let user_msgs: Vec<&str> = chat_msgs
        .iter()
        .filter(|m| m.role == ChatRole::User)
        .filter_map(|m| m.content["text"].as_str())
        .collect();
    assert_eq!(
        user_msgs,
        vec!["Please coordinate workers"],
        "wake prompts must never be persisted as ChatRole::User messages"
    );

    manager.shutdown().await;
}

#[tokio::test]
async fn empty_assistant_message_end_is_broadcast_but_not_persisted() {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());

    let manager = OrchestratorManager::new(
        store,
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "Central".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();

    let mut rx = manager.subscribe();

    // 1. Central emits empty and whitespace-only Assistant MessageEnd, then a real reply.
    manager
        .send_chat("Hi", &[], DeliveryMode::Default)
        .await
        .unwrap();
    let central = mock_runtime.latest_session();
    central.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "".into(),
    });
    central.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "   \n\t ".into(),
    });
    central.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Hello!".into(),
    });
    central.emit(AgentStreamEvent::TurnSettled { aborted: false });

    let mut saw_empty_central_broadcast = false;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Ok(ServerMessage::ChatEvent {
                    event:
                        AgentStreamEvent::MessageEnd {
                            role: ChatRole::Assistant,
                            text,
                        },
                }) if text.is_empty() => {
                    saw_empty_central_broadcast = true;
                }
                Ok(ServerMessage::ChatEvent {
                    event: AgentStreamEvent::TurnSettled { .. },
                }) => break,
                _ => {}
            }
        }
    })
    .await
    .expect("central TurnSettled");

    assert!(
        saw_empty_central_broadcast,
        "empty central MessageEnd must still be broadcast to reset streaming state"
    );

    let (_sid, chat_msgs, _, _) = manager.chat_history(None, 50).unwrap();
    let assistant_msgs: Vec<&str> = chat_msgs
        .iter()
        .filter(|m| m.role == ChatRole::Assistant)
        .filter_map(|m| m.content["text"].as_str())
        .collect();
    assert_eq!(
        assistant_msgs,
        vec!["Hello!"],
        "empty/whitespace central assistant messages must not be persisted"
    );

    // 2. Worker emits empty and whitespace-only Assistant MessageEnd, then a real reply.
    let worker = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Check".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Empty filter".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let wsession = mock_runtime.latest_session();
    wsession.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "".into(),
    });
    wsession.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "  \n ".into(),
    });
    wsession.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Checked.".into(),
    });
    wsession.emit(AgentStreamEvent::TurnSettled { aborted: false });

    let mut saw_empty_worker_broadcast = false;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Ok(ServerMessage::WorkerEvent {
                    worker_id,
                    event:
                        AgentStreamEvent::MessageEnd {
                            role: ChatRole::Assistant,
                            text,
                        },
                }) if worker_id == worker.id && text.is_empty() => {
                    saw_empty_worker_broadcast = true;
                }
                Ok(ServerMessage::WorkerEvent {
                    worker_id,
                    event: AgentStreamEvent::TurnSettled { .. },
                }) if worker_id == worker.id => break,
                _ => {}
            }
        }
    })
    .await
    .expect("worker TurnSettled");

    assert!(
        saw_empty_worker_broadcast,
        "empty worker MessageEnd must still be broadcast"
    );

    let events = manager.list_worker_events(&worker.id, None).unwrap();
    let worker_assistant_msgs: Vec<&str> = events
        .iter()
        .filter(|e| e.kind == WorkerEventKind::Message && e.payload["role"] == "assistant")
        .filter_map(|e| e.payload["text"].as_str())
        .collect();
    assert_eq!(
        worker_assistant_msgs,
        vec!["Checked."],
        "empty/whitespace worker assistant messages must not be persisted"
    );

    manager.shutdown().await;
}

#[tokio::test]
async fn send_worker_message_forwards_images_and_persists_image_count() {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());

    let manager = OrchestratorManager::new(
        store,
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "Central".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();

    let worker = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Inspect UI".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("UI worker".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let session = mock_runtime.latest_session();

    let attachments = vec![
        ImageAttachment {
            mime_type: "image/png".into(),
            data_base64: "AAAA".into(),
        },
        ImageAttachment {
            mime_type: "image/jpeg".into(),
            data_base64: "BBBB".into(),
        },
    ];
    manager
        .send_worker_message(
            &worker.id,
            "Compare both frames",
            &attachments,
            DeliveryMode::Steer,
        )
        .await
        .unwrap();

    {
        let st = session.state.lock().unwrap();
        assert_eq!(st.sent_prompts.len(), 2);
        assert_eq!(
            st.sent_prompts[1],
            ("Compare both frames".to_string(), DeliveryMode::Steer)
        );
        assert_eq!(st.sent_images[1], attachments);
    }

    let events = manager.list_worker_events(&worker.id, None).unwrap();
    let img_event = events
        .iter()
        .find(|e| e.payload["text"] == "Compare both frames")
        .expect("image message persisted");
    assert_eq!(img_event.payload["image_count"], 2);

    manager.shutdown().await;
}

fn new_test_manager(dir: &TempDir, mock_runtime: &Arc<MockRuntime>) -> Arc<OrchestratorManager> {
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());
    OrchestratorManager::new(
        StateStore::open_in_memory().unwrap(),
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "Central".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap()
}

#[tokio::test]
async fn worker_update_user_message_end_is_not_broadcast_to_clients() {
    let dir = TempDir::new().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let manager = new_test_manager(&dir, &mock_runtime);
    let mut rx = manager.subscribe();

    manager
        .send_chat("Hi", &[], DeliveryMode::Default)
        .await
        .unwrap();
    let central = mock_runtime.latest_session();
    central.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::User,
        text: "  [Worker update] Worker 'w' (id=1) finished.".into(),
    });
    central.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::User,
        text: "real human text".into(),
    });
    central.emit(AgentStreamEvent::TurnSettled { aborted: false });

    let mut user_texts = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Ok(ServerMessage::ChatEvent {
                    event:
                        AgentStreamEvent::MessageEnd {
                            role: ChatRole::User,
                            text,
                        },
                }) => user_texts.push(text),
                Ok(ServerMessage::ChatEvent {
                    event: AgentStreamEvent::TurnSettled { .. },
                }) => break,
                _ => {}
            }
        }
    })
    .await
    .expect("central TurnSettled");
    assert_eq!(user_texts, vec!["real human text".to_string()]);
}

#[tokio::test]
async fn send_chat_slash_new_rotates_session_without_forwarding_prompt() {
    let dir = TempDir::new().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let old_file = dir.path().join("sessions").join("old.jsonl");
    mock_runtime
        .next_session_files
        .lock()
        .unwrap()
        .push(Some(old_file.clone()));
    let manager = new_test_manager(&dir, &mock_runtime);

    // Start the live central session first.
    manager
        .send_chat("Hello", &[], DeliveryMode::Default)
        .await
        .unwrap();
    let central = mock_runtime.latest_session();
    let old_session_id = manager.active_chat_session_id();
    let mut rx = manager.subscribe();

    let disposition = manager
        .send_chat(" /new ", &[], DeliveryMode::Default)
        .await
        .unwrap();
    assert_eq!(disposition, PromptDisposition::Handled);

    {
        let st = central.state.lock().unwrap();
        assert_eq!(st.sent_prompts.len(), 1, "/new must not be forwarded");
        assert_eq!(st.sent_prompts[0].0, "Hello");
        assert_eq!(st.new_session_parents.len(), 1);
    }

    let new_id = manager.active_chat_session_id();
    assert_ne!(new_id, old_session_id);

    let snapshot = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatSnapshot {
                session_id,
                messages,
                has_more,
                next_cursor,
            }) = rx.recv().await
            {
                break (session_id, messages, has_more, next_cursor);
            }
        }
    })
    .await
    .expect("ChatSnapshot broadcast");
    assert_eq!(snapshot.0, new_id);
    assert_eq!(snapshot.1.len(), 1);
    assert_eq!(snapshot.1[0].role, ChatRole::SystemNotice);
    assert_eq!(
        snapshot.1[0].content["text"],
        "Nueva sesión iniciada. El contexto del modelo está limpio."
    );
    assert!(snapshot.2, "older history exists");
    assert_eq!(snapshot.3, Some(snapshot.1[0].id));

    // "/new" itself is never persisted as a user message.
    let (_sid, messages, _, _) = manager.chat_history(None, 50).unwrap();
    assert!(
        !messages
            .iter()
            .any(|m| m.role == ChatRole::User && m.content["text"] == "/new")
    );
    assert_eq!(messages.last().unwrap().role, ChatRole::SystemNotice);
}

#[tokio::test]
async fn central_needs_input_tracks_responds_and_clears_on_abort_and_exit() {
    let dir = TempDir::new().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let manager = new_test_manager(&dir, &mock_runtime);
    let mut rx = manager.subscribe();

    manager
        .send_chat("Remove old worktree", &[], DeliveryMode::Default)
        .await
        .unwrap();
    let central = mock_runtime.latest_session();

    // 1. Emit NeedsInput from Central -> tracked and broadcast as ChatNeedsInput.
    central.emit(AgentStreamEvent::NeedsInput {
        request_id: "central-req-1".into(),
        input_kind: PendingInputKind::Confirm,
        prompt: "Run git worktree remove?".into(),
        options: None,
    });

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatNeedsInput {
                request_id,
                kind,
                prompt,
                options,
            }) = rx.recv().await
            {
                assert_eq!(request_id, "central-req-1");
                assert_eq!(kind, PendingInputKind::Confirm);
                assert_eq!(prompt, "Run git worktree remove?");
                assert_eq!(options, None);
                break;
            }
        }
    })
    .await
    .expect("ChatNeedsInput broadcast");

    assert_eq!(
        manager.list_central_pending_inputs(),
        vec![CentralPendingInput {
            request_id: "central-req-1".into(),
            kind: PendingInputKind::Confirm,
            prompt: "Run git worktree remove?".into(),
            options: None,
        }]
    );

    // Unknown request_id returns clear error and keeps open pending input intact.
    assert!(
        manager
            .respond_chat_input("does-not-exist", InputResponse::Cancelled)
            .await
            .is_err()
    );
    assert_eq!(manager.list_central_pending_inputs().len(), 1);

    // 2. Responding forwards to central session and broadcasts ChatInputResolved(Answered).
    let status = manager
        .respond_chat_input(
            "central-req-1",
            InputResponse::Confirmed { confirmed: true },
        )
        .await
        .unwrap();
    assert_eq!(status, PendingInputStatus::Answered);
    assert!(manager.list_central_pending_inputs().is_empty());
    assert_eq!(
        central.state.lock().unwrap().ui_responses,
        vec![(
            "central-req-1".to_string(),
            InputResponse::Confirmed { confirmed: true }
        )]
    );

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatInputResolved { request_id, status }) = rx.recv().await
                && request_id == "central-req-1"
            {
                assert_eq!(status, PendingInputStatus::Answered);
                break;
            }
        }
    })
    .await
    .expect("ChatInputResolved(Answered) broadcast");

    // 3. Cancelled response returns PendingInputStatus::Cancelled and broadcasts it.
    central.emit(AgentStreamEvent::NeedsInput {
        request_id: "central-req-cancel".into(),
        input_kind: PendingInputKind::Select,
        prompt: "Choose option".into(),
        options: Some(vec!["x".into(), "y".into()]),
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatNeedsInput { request_id, .. }) = rx.recv().await
                && request_id == "central-req-cancel"
            {
                break;
            }
        }
    })
    .await
    .expect("cancel ChatNeedsInput");

    let cancel_status = manager
        .respond_chat_input("central-req-cancel", InputResponse::Cancelled)
        .await
        .unwrap();
    assert_eq!(cancel_status, PendingInputStatus::Cancelled);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatInputResolved { request_id, status }) = rx.recv().await
                && request_id == "central-req-cancel"
            {
                assert_eq!(status, PendingInputStatus::Cancelled);
                break;
            }
        }
    })
    .await
    .expect("ChatInputResolved(Cancelled) on Cancelled response");

    // 4. Open pending input is cancelled and broadcast on abort_chat.
    central.emit(AgentStreamEvent::NeedsInput {
        request_id: "central-req-abort".into(),
        input_kind: PendingInputKind::Input,
        prompt: "Enter tag".into(),
        options: None,
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatNeedsInput { request_id, .. }) = rx.recv().await
                && request_id == "central-req-abort"
            {
                break;
            }
        }
    })
    .await
    .expect("second ChatNeedsInput");

    manager.abort_chat().await.unwrap();
    assert!(manager.list_central_pending_inputs().is_empty());
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatInputResolved { request_id, status }) = rx.recv().await
                && request_id == "central-req-abort"
            {
                assert_eq!(status, PendingInputStatus::Cancelled);
                break;
            }
        }
    })
    .await
    .expect("ChatInputResolved(Cancelled) on abort_chat");

    // 5. Open pending input is cancelled and broadcast on new_chat_session.
    central.emit(AgentStreamEvent::NeedsInput {
        request_id: "central-req-new-session".into(),
        input_kind: PendingInputKind::Confirm,
        prompt: "Proceed?".into(),
        options: None,
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatNeedsInput { request_id, .. }) = rx.recv().await
                && request_id == "central-req-new-session"
            {
                break;
            }
        }
    })
    .await
    .expect("new_session ChatNeedsInput");

    manager.new_chat_session().await.unwrap();
    assert!(manager.list_central_pending_inputs().is_empty());
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatInputResolved { request_id, status }) = rx.recv().await
                && request_id == "central-req-new-session"
            {
                assert_eq!(status, PendingInputStatus::Cancelled);
                break;
            }
        }
    })
    .await
    .expect("ChatInputResolved(Cancelled) on new_chat_session");

    // 6. Open pending input is cancelled and broadcast on central Exited.
    central.emit(AgentStreamEvent::NeedsInput {
        request_id: "central-req-exit".into(),
        input_kind: PendingInputKind::Select,
        prompt: "Pick one".into(),
        options: Some(vec!["a".into(), "b".into()]),
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatNeedsInput { request_id, .. }) = rx.recv().await
                && request_id == "central-req-exit"
            {
                break;
            }
        }
    })
    .await
    .expect("third ChatNeedsInput");

    central.emit(AgentStreamEvent::Exited { code: Some(1) });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatInputResolved { request_id, status }) = rx.recv().await
                && request_id == "central-req-exit"
            {
                assert_eq!(status, PendingInputStatus::Cancelled);
                break;
            }
        }
    })
    .await
    .expect("ChatInputResolved(Cancelled) on Exited");
    assert!(manager.list_central_pending_inputs().is_empty());
}

#[tokio::test]
async fn resume_worker_and_send_worker_message_reopen_stopped_worker_with_saved_session() {
    let dir = TempDir::new().unwrap();
    let saved_session_path = dir.path().join("saved_worker_session.jsonl");
    fs::write(
        &saved_session_path,
        "{\"type\":\"session\",\"version\":3,\"id\":\"w-s1\"}\n",
    )
    .unwrap();

    let mock_runtime = MockRuntime::new("gentle-shell");
    mock_runtime
        .next_session_files
        .lock()
        .unwrap()
        .push(Some(saved_session_path.clone()));
    let manager = new_test_manager(&dir, &mock_runtime);
    let mut rx = manager.subscribe();

    let worker = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Build feature".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Feature worker".into()),
            runtime: None,
            model: Some("anthropic/claude-sonnet".into()),
            thinking: None,
            context: None,
        })
        .await
        .unwrap();

    // Stop the worker cleanly so it is no longer live.
    let stopped = manager.stop_worker(&worker.id).await.unwrap();
    assert_eq!(stopped.status, WorkerStatus::Stopped);
    assert_eq!(
        stopped.session_ref.as_deref(),
        Some(saved_session_path.to_string_lossy().as_ref())
    );

    // 1. Explicit resume_worker respawns with saved session_file and flips status to Idle.
    mock_runtime
        .next_session_files
        .lock()
        .unwrap()
        .push(Some(saved_session_path.clone()));
    let resumed = manager.resume_worker(&worker.id).await.unwrap();
    assert_eq!(resumed.status, WorkerStatus::Idle);
    assert_eq!(
        resumed.session_ref.as_deref(),
        Some(saved_session_path.to_string_lossy().as_ref())
    );
    {
        let specs = mock_runtime.spawned_specs.lock().unwrap();
        assert_eq!(specs.len(), 2);
        assert_eq!(
            specs[1].session_file.as_deref(),
            Some(saved_session_path.as_path())
        );
        assert_eq!(specs[1].role, AgentRole::Worker);
        assert!(
            specs[1].home_dir.is_some(),
            "worker must run with an isolated home_dir"
        );
        assert!(
            !specs[1].tool_policy.allow_nested_subagents,
            "worker must not allow nested subagents by default"
        );
        assert!(
            !specs[1].env.contains_key("GENTLE_SHELL_INTERACTIVE_HOST"),
            "runtime-specific env vars must not leak out of OrchestratorManager"
        );
        assert_eq!(specs[1].cwd.as_deref(), Some(dir.path()));
        assert_eq!(specs[1].model.as_deref(), Some("anthropic/claude-sonnet"));
    }

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerUpdated { worker: w }) = rx.recv().await
                && w.id == worker.id
                && w.status == WorkerStatus::Idle
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerUpdated(Idle) on resume");

    let resumed_events = manager.list_worker_events(&worker.id, None).unwrap();
    assert!(
        resumed_events
            .iter()
            .any(|e| e.kind == WorkerEventKind::State && e.payload["event"] == "resumed"),
        "resume_worker should append State {{ event: \"resumed\" }}"
    );

    // Calling resume_worker while already live is idempotent (no extra spawn).
    let idempotent = manager.resume_worker(&worker.id).await.unwrap();
    assert_eq!(idempotent.id, worker.id);
    assert_eq!(mock_runtime.spawned_specs.lock().unwrap().len(), 2);

    // 2. Stop again, then send_worker_message auto-resumes with saved session_file and delivers.
    manager.stop_worker(&worker.id).await.unwrap();
    mock_runtime
        .next_session_files
        .lock()
        .unwrap()
        .push(Some(saved_session_path.clone()));

    let disposition = manager
        .send_worker_message(
            &worker.id,
            "Continue implementing tests",
            &[],
            DeliveryMode::Default,
        )
        .await
        .unwrap();
    assert_eq!(disposition, PromptDisposition::Started);
    {
        let specs = mock_runtime.spawned_specs.lock().unwrap();
        assert_eq!(specs.len(), 3);
        assert_eq!(
            specs[2].session_file.as_deref(),
            Some(saved_session_path.as_path())
        );
    }
    let auto_resumed_session = mock_runtime.latest_session();
    {
        let st = auto_resumed_session.state.lock().unwrap();
        assert_eq!(
            st.sent_prompts,
            vec![(
                "Continue implementing tests".to_string(),
                DeliveryMode::Default
            )]
        );
    }
    assert_eq!(
        manager
            .get_worker_status(&worker.id, 10)
            .unwrap()
            .worker
            .status,
        WorkerStatus::Running
    );

    // Unknown worker fails cleanly without spawning.
    assert!(
        manager
            .send_worker_message("non-existent-worker", "hello", &[], DeliveryMode::Default)
            .await
            .is_err()
    );
    assert_eq!(mock_runtime.spawned_specs.lock().unwrap().len(), 3);

    manager.shutdown().await;
}

#[tokio::test]
async fn context_usage_caches_broadcasts_updates_and_clears_for_central_and_workers() {
    let dir = TempDir::new().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let manager = new_test_manager(&dir, &mock_runtime);
    let mut rx = manager.subscribe();

    assert_eq!(manager.central_context_usage(), None);
    assert!(manager.all_worker_context_usage().is_empty());

    // 1. Central startup refreshes and broadcasts ChatContextUsage with model.
    let central_initial = ContextUsage {
        tokens: Some(0),
        context_window: 200_000,
        percent: Some(0.0),
        model: Some("anthropic/claude-sonnet-4".into()),
        thinking_level: None,
        totals: None,
    };
    mock_runtime
        .next_context_usages
        .lock()
        .unwrap()
        .push(Some(central_initial.clone()));

    manager
        .send_chat("Hello central", &[], DeliveryMode::Default)
        .await
        .unwrap();
    let central = mock_runtime.latest_session();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatContextUsage { usage }) = rx.recv().await {
                assert_eq!(usage, Some(central_initial.clone()));
                break;
            }
        }
    })
    .await
    .expect("initial ChatContextUsage broadcast");
    assert_eq!(
        manager.central_context_usage(),
        Some(central_initial.clone())
    );

    // 2. Central MessageEnd(Assistant) and TurnSettled refresh updated usage.
    let central_after_msg = ContextUsage {
        tokens: Some(12_000),
        context_window: 200_000,
        percent: Some(6.0),
        model: Some("anthropic/claude-sonnet-4".into()),
        thinking_level: None,
        totals: None,
    };
    central.state.lock().unwrap().context_usage = Some(central_after_msg.clone());
    central.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Hi there.".into(),
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatContextUsage { usage }) = rx.recv().await
                && usage == Some(central_after_msg.clone())
            {
                break;
            }
        }
    })
    .await
    .expect("MessageEnd ChatContextUsage broadcast");
    assert_eq!(manager.central_context_usage(), Some(central_after_msg));

    // 3. Central CompactionEnd refreshes post-compaction usage (tokens: None).
    let central_compacted = ContextUsage {
        tokens: None,
        context_window: 200_000,
        percent: None,
        model: Some("anthropic/claude-sonnet-4".into()),
        thinking_level: None,
        totals: None,
    };
    central.state.lock().unwrap().context_usage = Some(central_compacted.clone());
    central.emit(AgentStreamEvent::CompactionEnd {
        summary: Some("Compacted.".into()),
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::ChatContextUsage { usage }) = rx.recv().await
                && usage == Some(central_compacted.clone())
            {
                break;
            }
        }
    })
    .await
    .expect("CompactionEnd ChatContextUsage broadcast");
    assert_eq!(manager.central_context_usage(), Some(central_compacted));

    // 4. new_chat_session first clears cached usage + broadcasts None, then refreshes live session.
    central.state.lock().unwrap().context_usage = Some(central_initial.clone());
    manager.new_chat_session().await.unwrap();

    let mut saw_cleared = false;
    let mut saw_refreshed = false;
    tokio::time::timeout(Duration::from_secs(2), async {
        while !saw_refreshed {
            if let Ok(ServerMessage::ChatContextUsage { usage }) = rx.recv().await {
                if usage.is_none() {
                    saw_cleared = true;
                } else if usage == Some(central_initial.clone()) {
                    assert!(
                        saw_cleared,
                        "new_chat_session must broadcast None before refreshed usage"
                    );
                    saw_refreshed = true;
                }
            }
        }
    })
    .await
    .expect("new_chat_session clear + refresh ChatContextUsage");
    assert_eq!(manager.central_context_usage(), Some(central_initial));

    // 5. Worker spawn refreshes and caches WorkerContextUsage with model.
    let worker_initial = ContextUsage {
        tokens: Some(4_000),
        context_window: 128_000,
        percent: Some(3.125),
        model: Some("openai/gpt-5".into()),
        thinking_level: None,
        totals: None,
    };
    mock_runtime
        .next_context_usages
        .lock()
        .unwrap()
        .push(Some(worker_initial.clone()));

    let worker = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Audit context".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Context worker".into()),
            runtime: None,
            model: Some("openai/gpt-5".into()),
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let wsession = mock_runtime.latest_session();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerContextUsage { worker_id, usage }) = rx.recv().await
                && worker_id == worker.id
            {
                assert_eq!(usage, worker_initial);
                break;
            }
        }
    })
    .await
    .expect("initial WorkerContextUsage broadcast");
    assert_eq!(
        manager.worker_context_usage(&worker.id),
        Some(worker_initial.clone())
    );
    assert_eq!(
        manager.all_worker_context_usage(),
        vec![(worker.id.clone(), worker_initial)]
    );

    // 6. Worker TurnSettled refreshes usage.
    let worker_settled = ContextUsage {
        tokens: Some(32_000),
        context_window: 128_000,
        percent: Some(25.0),
        model: Some("openai/gpt-5".into()),
        thinking_level: None,
        totals: None,
    };
    wsession.state.lock().unwrap().context_usage = Some(worker_settled.clone());
    wsession.emit(AgentStreamEvent::TurnSettled { aborted: false });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerContextUsage { worker_id, usage }) = rx.recv().await
                && worker_id == worker.id
                && usage == worker_settled
            {
                break;
            }
        }
    })
    .await
    .expect("TurnSettled WorkerContextUsage broadcast");
    assert_eq!(
        manager.worker_context_usage(&worker.id),
        Some(worker_settled)
    );

    // 7. Worker CompactionEnd refreshes post-compaction usage.
    let worker_compacted = ContextUsage {
        tokens: None,
        context_window: 128_000,
        percent: None,
        model: Some("openai/gpt-5".into()),
        thinking_level: None,
        totals: None,
    };
    wsession.state.lock().unwrap().context_usage = Some(worker_compacted.clone());
    wsession.emit(AgentStreamEvent::CompactionEnd { summary: None });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerContextUsage { worker_id, usage }) = rx.recv().await
                && worker_id == worker.id
                && usage == worker_compacted
            {
                break;
            }
        }
    })
    .await
    .expect("CompactionEnd WorkerContextUsage broadcast");
    assert_eq!(
        manager.worker_context_usage(&worker.id),
        Some(worker_compacted)
    );

    // 8. Stop + resume refreshes WorkerContextUsage; stop + dismiss clears it from cache.
    manager.stop_worker(&worker.id).await.unwrap();
    let worker_resumed = ContextUsage {
        tokens: Some(8_000),
        context_window: 128_000,
        percent: Some(6.25),
        model: Some("openai/gpt-5".into()),
        thinking_level: None,
        totals: None,
    };
    mock_runtime
        .next_context_usages
        .lock()
        .unwrap()
        .push(Some(worker_resumed.clone()));
    manager.resume_worker(&worker.id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerContextUsage { worker_id, usage }) = rx.recv().await
                && worker_id == worker.id
                && usage == worker_resumed
            {
                break;
            }
        }
    })
    .await
    .expect("resume_worker WorkerContextUsage broadcast");
    assert_eq!(
        manager.worker_context_usage(&worker.id),
        Some(worker_resumed)
    );

    manager.stop_worker(&worker.id).await.unwrap();
    manager.dismiss_worker(&worker.id).unwrap();
    assert_eq!(manager.worker_context_usage(&worker.id), None);
    assert!(manager.all_worker_context_usage().is_empty());

    manager.shutdown().await;
}

#[tokio::test]
async fn wake_coalesces_concurrent_workers_and_skips_direct_user_worker_turns() {
    let dir = TempDir::new().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let manager = new_test_manager(&dir, &mock_runtime);
    manager.set_wake_debounce(Duration::from_millis(80));

    // Start Central and settle it.
    manager
        .send_chat("Start", &[], DeliveryMode::Default)
        .await
        .unwrap();
    let central = mock_runtime.latest_session();
    central.emit(AgentStreamEvent::TurnSettled { aborted: false });
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Spawn 2 workers and settle BOTH within the debounce window -> MUST coalesce into ONE wake!
    let w1 = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Task one".into(),
            cwd: None,
            label: Some("W1".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s1 = mock_runtime.latest_session();

    let w2 = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "researcher".into(),
            task: "Task two".into(),
            cwd: None,
            label: Some("W2".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s2 = mock_runtime.latest_session();

    s1.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Worker 1 complete with detailed outcome.".into(),
    });
    s1.emit(AgentStreamEvent::TurnSettled { aborted: false });
    s2.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Worker 2 complete with detailed outcome.".into(),
    });
    s2.emit(AgentStreamEvent::TurnSettled { aborted: false });

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if central.state.lock().unwrap().sent_prompts.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("batched wake sent");
    tokio::time::sleep(Duration::from_millis(120)).await;

    {
        let st = central.state.lock().unwrap();
        assert_eq!(
            st.sent_prompts.len(),
            2,
            "two concurrent worker settles must coalesce into a single Central wake"
        );
        let (prompt, _) = &st.sent_prompts[1];
        assert!(prompt.contains(&w1.id), "batched wake missing w1: {prompt}");
        assert!(prompt.contains(&w2.id), "batched wake missing w2: {prompt}");
    }

    // Direct user chat with w1 must NOT trigger a Central wake.
    central.emit(AgentStreamEvent::TurnSettled { aborted: false });
    manager
        .send_worker_message(&w1.id, "Direct follow-up", &[], DeliveryMode::Default)
        .await
        .unwrap();
    s1.emit(AgentStreamEvent::RunStart);
    s1.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: "Direct reply.".into(),
    });
    s1.emit(AgentStreamEvent::TurnSettled { aborted: false });

    tokio::time::sleep(Duration::from_millis(180)).await;
    assert_eq!(
        central.state.lock().unwrap().sent_prompts.len(),
        2,
        "direct user worker turn must not wake Central"
    );

    manager.shutdown().await;
}

#[tokio::test]
async fn token_based_rotation_bounds_central_and_workers_and_preserves_post_compaction_messages() {
    let dir = TempDir::new().unwrap();

    // 1. handoff_text preserves messages after latest compaction AND bounds snowballing handoffs.
    let session_file = dir.path().join("compacted_then_chatted.jsonl");
    let huge_prev = "P".repeat(20_000);
    let lines = [
        json!({"type":"session","version":3,"id":"s1","timestamp":"2026-01-01T00:00:00Z","cwd":"/tmp/work"}),
        json!({"type":"compaction","summary":"Earlier work summarized."}),
        json!({"type":"message","message":{"role":"user","content":"spawn worker w-42"}}),
        json!({"type":"message","message":{"role":"assistant","content":"Worker w-42 is running."}}),
    ];
    fs::write(
        &session_file,
        lines
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
    let text = handoff_text(&session_file).unwrap();
    assert!(text.contains("Earlier work summarized."));
    assert!(
        text.contains("Worker w-42 is running."),
        "messages after last compaction must not be dropped: {text}"
    );

    let snowball_file = dir.path().join("snowball.jsonl");
    let snowball_lines = [
        json!({"type":"session","version":3,"id":"s2","timestamp":"2026-01-01T00:00:00Z","cwd":"/tmp/work"}),
        json!({"type":"custom_message","customType":HANDOFF_TYPE,"content":huge_prev,"display":false}),
        json!({"type":"message","message":{"role":"user","content":"latest msg"}}),
    ];
    fs::write(
        &snowball_file,
        snowball_lines
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
    let bounded = handoff_text(&snowball_file).unwrap();
    assert!(
        bounded.chars().count() <= 8_050,
        "handoff must stay bounded, got {} chars",
        bounded.chars().count()
    );

    // 2. Worker rotates on TurnSettled when context tokens exceed worker_max_tokens.
    let worker_file = dir.path().join("worker_big.jsonl");
    fs::write(
        &worker_file,
        format!(
            "{}\n{}\n",
            json!({"type":"session","version":3,"id":"w1","timestamp":"2026-01-01T00:00:00Z","cwd":"/tmp/work"}),
            json!({"type":"message","message":{"role":"assistant","content":"Done step 1"}})
        ),
    )
    .unwrap();

    let store = StateStore::open_in_memory().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    mock_runtime
        .next_session_files
        .lock()
        .unwrap()
        .push(Some(worker_file.clone()));
    mock_runtime
        .next_context_usages
        .lock()
        .unwrap()
        .push(Some(ContextUsage {
            tokens: Some(95_000),
            context_window: 200_000,
            percent: Some(47.5),
            model: Some("claude-bridge/claude-sonnet-5-5".into()),
            thinking_level: None,
            totals: None,
        }));
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), mock_runtime.clone());
    let manager = OrchestratorManager::new(
        store,
        ProfileRegistry::built_in(),
        runtimes,
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "Central".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits {
                worker_max_tokens: 90_000,
                ..RotationLimits::default()
            },
        },
    )
    .unwrap();

    let w = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Heavy task".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Heavy".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let ws = mock_runtime.latest_session();
    ws.emit(AgentStreamEvent::TurnSettled { aborted: false });

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !ws.state.lock().unwrap().switched_sessions.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("worker session should rotate when over worker_max_tokens");

    let refreshed = manager.get_worker_status(&w.id, 1).unwrap().worker;
    assert_ne!(
        refreshed.session_ref.as_deref(),
        Some(worker_file.to_string_lossy().as_ref()),
        "worker session_ref should update to rotated handoff file"
    );

    manager.shutdown().await;
}

#[tokio::test]
async fn central_and_worker_model_and_thinking_selection_persists_and_applies() {
    let dir = TempDir::new().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let manager = new_test_manager(&dir, &mock_runtime);
    let mut rx = manager.subscribe();

    // 1. Setting Central model BEFORE Central spawns persists preference and applies on first spawn.
    let (rt, model, thinking) = manager
        .set_central_model("claude-bridge/claude-sonnet-5-5", Some("low"))
        .await
        .unwrap();
    assert_eq!(rt, "gentle-shell");
    assert_eq!(model.as_deref(), Some("claude-bridge/claude-sonnet-5-5"));
    assert_eq!(thinking.as_deref(), Some("low"));

    manager
        .send_chat("Hi central", &[], DeliveryMode::Default)
        .await
        .unwrap();
    {
        let specs = mock_runtime.spawned_specs.lock().unwrap();
        assert_eq!(
            specs[0].model.as_deref(),
            Some("claude-bridge/claude-sonnet-5-5")
        );
        assert_eq!(specs[0].thinking.as_deref(), Some("low"));
    }

    // 2. Default worker model/thinking is inherited by new workers when SpawnWorkerRequest omits them.
    manager
        .set_default_worker_model(Some("openai-codex/gpt-6-luna"), Some("medium"))
        .unwrap();
    let w = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Build widget".into(),
            cwd: None,
            label: Some("Widget".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    assert_eq!(w.model.as_deref(), Some("openai-codex/gpt-6-luna"));
    assert_eq!(w.thinking.as_deref(), Some("medium"));

    // 3. Per-worker live model/thinking switch updates SQLite and broadcasts WorkerUpdated.
    let updated = manager
        .set_worker_model(&w.id, "claude-bridge/claude-fable-5-2", Some("medium"))
        .await
        .unwrap();
    assert_eq!(
        updated.model.as_deref(),
        Some("claude-bridge/claude-fable-5-2")
    );
    assert_eq!(updated.thinking.as_deref(), Some("medium"));

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ServerMessage::WorkerUpdated { worker }) = rx.recv().await
                && worker.id == w.id
                && worker.model.as_deref() == Some("claude-bridge/claude-fable-5-2")
                && worker.thinking.as_deref() == Some("medium")
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerUpdated broadcast after set_worker_model");

    // 4. Stopping and resuming uses the worker's newly selected model + thinking.
    manager.stop_worker(&w.id).await.unwrap();
    manager.resume_worker(&w.id).await.unwrap();
    {
        let specs = mock_runtime.spawned_specs.lock().unwrap();
        let last = specs.last().unwrap();
        assert_eq!(
            last.model.as_deref(),
            Some("claude-bridge/claude-fable-5-2")
        );
        assert_eq!(last.thinking.as_deref(), Some("medium"));
    }

    manager.shutdown().await;
}

#[test]
fn handoff_preserves_worker_roster_and_newest_messages_despite_huge_summary() {
    let dir = TempDir::new().unwrap();
    let session_path = dir.path().join("huge.jsonl");
    let huge_summary = "S".repeat(12_000);
    let content = format!(
        "{}\n{}\n{}\n{}\n",
        json!({"type":"session","version":3,"id":"s1","timestamp":"2026-01-01T00:00:00Z","cwd":"/tmp"}),
        json!({"type":"compaction","id":"c1","summary": huge_summary}),
        json!({"type":"message","id":"m1","message":{"role":"user","content":"Check auth bug"}}),
        json!({"type":"message","id":"m2","message":{"role":"assistant","content":"NEWEST_DECISION: fixed token validation"}}),
    );
    std::fs::write(&session_path, content).unwrap();

    let roster =
        "Current workers roster:\n- BuildWorker (id=w-99, status=idle, model=sonnet): ready";
    let handoff =
        orchestrator_core::rotation::handoff_text_with_context(&session_path, Some(roster))
            .unwrap();
    assert!(
        handoff.chars().count() <= 8_200,
        "handoff must stay bounded, got {} chars",
        handoff.chars().count()
    );
    assert!(
        handoff.contains("BuildWorker (id=w-99"),
        "handoff must preserve worker roster even with huge compaction summary"
    );
    assert!(
        handoff.contains("NEWEST_DECISION: fixed token validation"),
        "handoff must preserve newest post-compaction message"
    );
}

#[tokio::test]
async fn model_selection_rejects_unknown_model_without_persisting_and_clears_thinking() {
    let dir = TempDir::new().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    *mock_runtime.catalog.lock().unwrap() = vec![
        orchestrator_protocol::ModelInfo {
            id: "claude-bridge/claude-opus-5-5".into(),
            provider: "claude-bridge".into(),
            model_id: "claude-opus-5-5".into(),
            display_name: Some("Claude Opus 5.5".into()),
            context_window: Some(1_000_000),
            max_output_tokens: Some(128_000),
            supports_thinking: true,
            thinking_levels: vec!["low".into(), "medium".into(), "high".into()],
            supports_images: true,
        },
        orchestrator_protocol::ModelInfo {
            id: "cliproxy/fast-plain".into(),
            provider: "cliproxy".into(),
            model_id: "fast-plain".into(),
            display_name: Some("Fast Plain".into()),
            context_window: Some(128_000),
            max_output_tokens: Some(16_000),
            supports_thinking: false,
            thinking_levels: vec![],
            supports_images: false,
        },
    ];
    let manager = new_test_manager(&dir, &mock_runtime);

    // Valid pick succeeds.
    manager
        .set_central_model("claude-bridge/claude-opus-5-5", Some("high"))
        .await
        .unwrap();

    // Unknown model fails and does NOT overwrite the valid persisted preference.
    assert!(
        manager
            .set_central_model("unknown/does-not-exist", Some("low"))
            .await
            .is_err()
    );
    let (_, cur_model, cur_thinking) = manager.central_model_config();
    assert_eq!(cur_model.as_deref(), Some("claude-bridge/claude-opus-5-5"));
    assert_eq!(cur_thinking.as_deref(), Some("high"));

    // Unsupported thinking level fails cleanly.
    assert!(
        manager
            .set_central_model("claude-bridge/claude-opus-5-5", Some("invalid_level"))
            .await
            .is_err()
    );

    // Switching to a non-thinking model clears stale thinking to None.
    let (_, next_model, next_thinking) = manager
        .set_central_model("cliproxy/fast-plain", Some("high"))
        .await
        .unwrap();
    assert_eq!(next_model.as_deref(), Some("cliproxy/fast-plain"));
    assert_eq!(next_thinking, None);

    // Worker rejects unknown model without corrupting its SQLite record.
    let w = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "Task".into(),
            cwd: None,
            label: Some("ValWorker".into()),
            runtime: None,
            model: Some("claude-bridge/claude-opus-5-5".into()),
            thinking: Some("low".into()),
            context: None,
        })
        .await
        .unwrap();
    assert!(
        manager
            .set_worker_model(&w.id, "bogus/model", Some("low"))
            .await
            .is_err()
    );
    let status = manager.get_worker_status(&w.id, 0).unwrap();
    assert_eq!(
        status.worker.model.as_deref(),
        Some("claude-bridge/claude-opus-5-5")
    );
    assert_eq!(status.worker.thinking.as_deref(), Some("low"));

    manager.shutdown().await;
}

#[test]
fn usage_ledger_accumulates_across_worker_rotations_and_cleans_up_on_delete() {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open(dir.path().join("state.db")).unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    store
        .insert_worker(&WorkerRecord {
            id: "w-rot".into(),
            label: "RotWorker".into(),
            profile_id: "coder".into(),
            runtime: "gentle-shell".into(),
            model: None,
            thinking: None,
            cwd: None,
            status: WorkerStatus::Stopped,
            session_ref: Some("/tmp/s1.jsonl".into()),
            latest_summary: String::new(),
            created_at: now,
            updated_at: now,
        })
        .unwrap();

    store
        .upsert_usage_totals(
            "worker_session",
            "w-rot:/tmp/s1.jsonl",
            &orchestrator_protocol::UsageTotals {
                input_tokens: 1_000,
                output_tokens: 500,
                cache_read_tokens: 50_000,
                cache_write_tokens: 2_000,
                cost_usd: 0.45,
                turns: 5,
            },
        )
        .unwrap();
    store
        .upsert_usage_totals(
            "worker_session",
            "w-rot:/tmp/s2.jsonl",
            &orchestrator_protocol::UsageTotals {
                input_tokens: 400,
                output_tokens: 200,
                cache_read_tokens: 10_000,
                cache_write_tokens: 1_000,
                cost_usd: 0.12,
                turns: 2,
            },
        )
        .unwrap();

    let summed = store
        .sum_usage_totals_by_prefix("worker_session", "w-rot:")
        .unwrap();
    assert_eq!(summed.input_tokens, 1_400);
    assert_eq!(summed.output_tokens, 700);
    assert_eq!(summed.cache_read_tokens, 60_000);
    assert_eq!(summed.turns, 7);
    assert!((summed.cost_usd - 0.57).abs() < 1e-6);

    store.delete_worker("w-rot").unwrap();
    let after_delete = store
        .sum_usage_totals_by_prefix("worker_session", "w-rot:")
        .unwrap();
    assert_eq!(after_delete.turns, 0);
    assert_eq!(after_delete.cost_usd, 0.0);
}

#[tokio::test]
async fn worker_reporting_contract_is_injected_and_wakes_prioritize_decisions_with_agent_result_hints()
 {
    let dir = TempDir::new().unwrap();
    let mock_runtime = MockRuntime::new("gentle-shell");
    let manager = new_test_manager(&dir, &mock_runtime);
    manager.set_wake_debounce(Duration::from_millis(30));

    // Start Central and settle it.
    manager
        .send_chat("Coordinate launcher survey", &[], DeliveryMode::Default)
        .await
        .unwrap();
    let central = mock_runtime.latest_session();
    central.emit(AgentStreamEvent::TurnSettled { aborted: false });
    tokio::time::sleep(Duration::from_millis(30)).await;

    // 1. Spawn a researcher worker and verify reporting contract is appended while staying --no-mcp.
    let w1 = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "researcher".into(),
            task: "Survey launcher architecture".into(),
            cwd: Some(dir.path().to_string_lossy().into_owned()),
            label: Some("Launcher survey".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s1 = mock_runtime.latest_session();
    {
        let specs = mock_runtime.spawned_specs.lock().unwrap();
        let worker_spec = specs.last().unwrap();
        assert_eq!(worker_spec.append_system_prompt.len(), 2);
        assert!(
            worker_spec.append_system_prompt[1].contains("# Reporting Contract"),
            "spawn_worker must inject WORKER_REPORT_INSTRUCTIONS"
        );
        assert!(
            !worker_spec.tool_policy.allow_mcp,
            "workers must remain free of MCP overhead"
        );
    }

    // 2. Emit a large structured report (>4500 chars) with huge Findings & Details and critical Decisions Needed.
    let huge_findings = (0..60)
        .map(|i| {
            format!("- Finding {i}: verified daemon startup invariant in crates/daemon/src/main.rs")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let huge_details =
        "Detailed walkthrough line explaining socket lockfile edge cases.\n".repeat(60);
    let long_structured = format!(
        "## Status\nneeds_decision\n\n\
         ## Summary\n- Recommend a single `vesapa-galaxy` launcher binary.\n- Missing daemon lockfile can leave stale `daemon.json`.\n\n\
         ## Findings / Changes\n{huge_findings}\n\n\
         ## Decisions Needed\n1. Should `vesapa-galaxy` auto-start the daemon in background?\n2. Keep default port 4390?\n\n\
         ## Next Steps\n- Add lockfile guard and live `/health` probe.\n\n\
         ## Artifacts\n- `odd/tasks/launcher.md`\n\n\
         ## Details\n{huge_details}"
    );
    s1.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: long_structured.clone(),
    });
    s1.emit(AgentStreamEvent::TurnSettled { aborted: false });

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if central.state.lock().unwrap().sent_prompts.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("structured wake delivered");

    // Verify latest_summary extracts clean Summary + actionable status (never raw headings).
    let snap = manager.get_worker_status(&w1.id, 10).unwrap();
    assert!(
        snap.worker
            .latest_summary
            .starts_with("[needs_decision] Recommend a single `vesapa-galaxy`"),
        "unexpected latest_summary: {}",
        snap.worker.latest_summary
    );

    // Verify Central wake preserved Decisions Needed, Next Steps, Artifacts, omitted Details,
    // and included an explicit agent_result hint warning against agent_message.
    {
        let st = central.state.lock().unwrap();
        let (prompt, _) = &st.sent_prompts[1];
        assert!(
            prompt.contains("Should `vesapa-galaxy` auto-start the daemon in background?"),
            "wake must preserve Decisions Needed:\n{prompt}"
        );
        assert!(
            prompt.contains("Add lockfile guard and live `/health` probe."),
            "wake must preserve Next Steps:\n{prompt}"
        );
        assert!(
            prompt.contains("odd/tasks/launcher.md"),
            "wake must preserve Artifacts:\n{prompt}"
        );
        assert!(
            !prompt.contains("## Details"),
            "wake must omit Details when over budget:\n{prompt}"
        );
        assert!(
            prompt.contains("agent_result(") && prompt.contains("Do NOT call `agent_message`"),
            "truncated wake must instruct Central to use agent_result instead of agent_message:\n{prompt}"
        );
    }

    // 3. Verify get_worker_result_event returns the full persisted assistant message even after tool events.
    s1.emit(AgentStreamEvent::ToolEnd {
        call_id: "t-after".into(),
        tool_name: "read".into(),
        is_error: false,
        output: "file contents".into(),
        duration_ms: Some(12),
    });
    tokio::time::sleep(Duration::from_millis(40)).await;

    let (_, latest_ev) = manager.get_worker_result_event(&w1.id, None).unwrap();
    let latest_ev = latest_ev.expect("latest assistant event found");
    assert_eq!(
        latest_ev.payload["text"].as_str(),
        Some(long_structured.as_str())
    );
    let (_, by_seq) = manager
        .get_worker_result_event(&w1.id, Some(latest_ev.seq))
        .unwrap();
    assert_eq!(by_seq.unwrap().seq, latest_ev.seq);

    // 4. Unstructured long reply clips cleanly and gives an offset hint that continues losslessly.
    central.emit(AgentStreamEvent::TurnSettled { aborted: false });
    let w2 = manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "general".into(),
            task: "Write plain essay".into(),
            cwd: None,
            label: Some("Plain worker".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    let s2 = mock_runtime.latest_session();
    let plain_long = (0..120)
        .map(|i| {
            format!("Line {i:03}: plain narrative observation without markdown report headings.")
        })
        .collect::<Vec<_>>()
        .join("\n");
    s2.emit(AgentStreamEvent::MessageEnd {
        role: ChatRole::Assistant,
        text: plain_long.clone(),
    });
    s2.emit(AgentStreamEvent::TurnSettled { aborted: false });

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if central.state.lock().unwrap().sent_prompts.len() >= 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("plain wake delivered");

    {
        let st = central.state.lock().unwrap();
        let (prompt, _) = &st.sent_prompts[2];
        let expected_prefix = format!("agent_result(worker_id=\"{}\", offset=", w2.id);
        let offset_start = prompt
            .find(&expected_prefix)
            .expect("unstructured truncated wake must include worker-scoped offset hint")
            + expected_prefix.len();
        let offset_digits: String = prompt[offset_start..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let offset: usize = offset_digits.parse().expect("numeric offset in wake hint");
        assert!(offset > 0 && offset < plain_long.chars().count());
        let tail = orchestrator_core::report::paginate_chars(&plain_long, offset, 20_000);
        let head: String = plain_long.chars().take(offset).collect();
        assert_eq!(
            format!("{head}{}", tail.text),
            plain_long,
            "offset advertised in wake hint must resume the raw message losslessly"
        );
    }

    // 5. Stop + resume_worker also injects WORKER_REPORT_INSTRUCTIONS.
    manager.stop_worker(&w1.id).await.unwrap();
    manager.resume_worker(&w1.id).await.unwrap();
    {
        let specs = mock_runtime.spawned_specs.lock().unwrap();
        let resumed_spec = specs.last().unwrap();
        assert_eq!(resumed_spec.append_system_prompt.len(), 2);
        assert!(
            resumed_spec.append_system_prompt[1].contains("# Reporting Contract"),
            "resume_worker must inject WORKER_REPORT_INSTRUCTIONS"
        );
    }

    manager.shutdown().await;
}
