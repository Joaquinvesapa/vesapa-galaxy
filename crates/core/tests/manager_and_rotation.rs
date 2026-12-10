use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use orchestrator_core::manager::{OrchestratorConfig, OrchestratorManager, SpawnWorkerRequest};
use orchestrator_core::profiles::ProfileRegistry;
use orchestrator_core::rotation::{
    HANDOFF_TYPE, RotationLimits, SessionRotator, handoff_text, write_handoff_session,
};
use orchestrator_core::runtime::{AgentRuntime, AgentSession, PromptDisposition, SessionState, SpawnSpec};
use orchestrator_core::store::StateStore;
use orchestrator_protocol::{
    AgentStreamEvent, ChatRole, DeliveryMode, ImageAttachment, InputResponse, PendingInputKind,
    PendingInputStatus, ServerMessage, WorkerStatus,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::broadcast;

#[derive(Debug, Default)]
struct MockSessionState {
    sent_prompts: Vec<(String, DeliveryMode)>,
    ui_responses: Vec<(String, InputResponse)>,
    switched_sessions: Vec<PathBuf>,
    session_file: Option<String>,
    is_streaming: bool,
    is_compacting: bool,
    fail_switch: bool,
    aborted: bool,
    shutdown: bool,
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
        _images: &[ImageAttachment],
        mode: DeliveryMode,
    ) -> Result<PromptDisposition> {
        let mut st = self.state.lock().unwrap();
        st.sent_prompts.push((message.to_string(), mode));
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
        })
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
        })
    }

    async fn set_model(&self, _provider: &str, _model_id: &str, _thinking: Option<&str>) -> Result<()> {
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
        self.state.lock().unwrap().shutdown = true;
        let _ = self.tx.send(AgentStreamEvent::Exited { code: Some(0) });
        Ok(())
    }
}

struct MockRuntime {
    id: String,
    spawned_specs: Mutex<Vec<SpawnSpec>>,
    sessions: Mutex<Vec<Arc<MockSession>>>,
    next_session_files: Mutex<Vec<Option<PathBuf>>>,
}

impl MockRuntime {
    fn new(id: &str) -> Arc<Self> {
        Arc::new(Self {
            id: id.to_string(),
            spawned_specs: Mutex::new(Vec::new()),
            sessions: Mutex::new(Vec::new()),
            next_session_files: Mutex::new(Vec::new()),
        })
    }

    fn latest_session(&self) -> Arc<MockSession> {
        self.sessions.lock().unwrap().last().cloned().expect("spawned session")
    }
}

#[async_trait]
impl AgentRuntime for MockRuntime {
    fn id(&self) -> &str {
        &self.id
    }

    async fn spawn(&self, spec: SpawnSpec) -> Result<Arc<dyn AgentSession>> {
        self.spawned_specs.lock().unwrap().push(spec);
        let file = {
            let mut q = self.next_session_files.lock().unwrap();
            if q.is_empty() { None } else { q.remove(0) }
        };
        let session = MockSession::new(file);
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
    assert!(custom["content"].as_str().unwrap().contains("Latest authoritative summary"));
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
        lines.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n") + "\n",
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
    });

    // While busy/streaming, rotation must NOT run.
    let session = MockSession::new(Some(old_file.clone()));
    session.state.lock().unwrap().is_streaming = true;
    let session_dyn: Arc<dyn AgentSession> = session.clone();
    assert!(!rotator.maybe_rotate(&session_dyn, &store, "gentle-shell", dir.path()).await.unwrap());

    // Once idle, rotation writes handoff, switches session, and chains chat_sessions in SQLite.
    session.state.lock().unwrap().is_streaming = false;
    assert!(rotator.maybe_rotate(&session_dyn, &store, "gentle-shell", dir.path()).await.unwrap());
    let sessions = store.list_chat_sessions().unwrap();
    assert_eq!(sessions.len(), 2);
    assert!(!sessions[0].active);
    assert!(sessions[1].active);
    assert!(sessions[1].handoff_summary.as_deref().unwrap().contains("Final condensed context"));

    // On switch_session error, falls back to new_session so chat stays alive.
    let failing = MockSession::new(Some(old_file.clone()));
    failing.state.lock().unwrap().fail_switch = true;
    let failing_dyn: Arc<dyn AgentSession> = failing.clone();
    assert!(rotator.maybe_rotate(&failing_dyn, &store, "gentle-shell", dir.path()).await.unwrap());
    let sessions = store.list_chat_sessions().unwrap();
    assert_eq!(sessions.len(), 3);
    assert!(sessions[2].session_ref.as_deref().unwrap().ends_with("fresh_fallback.jsonl"));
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
            if let Ok(ServerMessage::WorkerNeedsInput { input }) = rx.recv().await {
                if input.id == "req-42" {
                    break;
                }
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
    assert!(chat_msgs.is_empty(), "worker transcript must not leak into central chat");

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
            if let Ok(ServerMessage::WorkerUpdated { worker: w }) = rx.recv().await {
                if w.id == worker.id && w.status == WorkerStatus::Idle {
                    break;
                }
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
    // 1. When central_cwd is None, defaults to <data_dir>/central/workspace, creates it,
    //    and disables context file loading (--no-context-files).
    let dir = TempDir::new().unwrap();
    let expected_workspace = dir.path().join("central").join("workspace");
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
        "central_cwd=None must default to <data_dir>/central/workspace"
    );
    assert!(
        expected_workspace.is_dir(),
        "default neutral central workspace directory must be created automatically"
    );

    // 2. When central_cwd is explicitly set inside <data_dir>/central/workspace and does not
    //    exist yet, ensure_central_session creates it and still sets load_context_files = false.
    let dir2 = TempDir::new().unwrap();
    let nested_workspace = dir2.path().join("central").join("workspace").join("nested");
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
