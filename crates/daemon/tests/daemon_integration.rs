use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use orchestrator_core::manager::{OrchestratorConfig, OrchestratorManager};
use orchestrator_core::profiles::ProfileRegistry;
use orchestrator_core::rotation::RotationLimits;
use orchestrator_core::runtime::{
    AgentRuntime, AgentSession, PromptDisposition, SessionState, SpawnSpec,
};
use orchestrator_core::store::StateStore;
use orchestrator_daemon::auth::{constant_time_eq, is_allowed_origin, load_or_create_token};
use orchestrator_daemon::server::{DaemonState, build_router, seed_central_auth_from};
use orchestrator_protocol::{
    AgentStreamEvent, ChatRole, ClientMessage, ContextUsage, DeliveryMode, ImageAttachment,
    InputResponse, ModelInfo, PendingInputKind, PendingInputStatus, ServerMessage, WorkerStatus,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::{Message as WsMessage, client::IntoClientRequest};

struct StubSession {
    tx: broadcast::Sender<AgentStreamEvent>,
    ui_responses: Mutex<Vec<(String, InputResponse)>>,
    sent_messages: Mutex<Vec<(String, DeliveryMode)>>,
    sent_images: Mutex<Vec<Vec<ImageAttachment>>>,
    aborts: Mutex<usize>,
    context_usage: Mutex<Option<ContextUsage>>,
}

impl StubSession {
    fn new(context_usage: Option<ContextUsage>) -> Arc<Self> {
        let (tx, _) = broadcast::channel(64);
        Arc::new(Self {
            tx,
            ui_responses: Mutex::new(Vec::new()),
            sent_messages: Mutex::new(Vec::new()),
            sent_images: Mutex::new(Vec::new()),
            aborts: Mutex::new(0),
            context_usage: Mutex::new(context_usage),
        })
    }
}

impl AgentSession for StubSession {
    fn send<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        message: &'life1 str,
        images: &'life2 [ImageAttachment],
        mode: DeliveryMode,
    ) -> Pin<Box<dyn Future<Output = Result<PromptDisposition>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        self.sent_messages
            .lock()
            .unwrap()
            .push((message.to_string(), mode));
        self.sent_images.lock().unwrap().push(images.to_vec());
        let tx = self.tx.clone();
        let reply = format!("echo: {message}");
        Box::pin(async move {
            tokio::spawn(async move {
                let _ = tx.send(AgentStreamEvent::RunStart);
                let _ = tx.send(AgentStreamEvent::TextDelta {
                    delta: reply.clone(),
                });
                let _ = tx.send(AgentStreamEvent::MessageEnd {
                    role: ChatRole::Assistant,
                    text: reply,
                });
                let _ = tx.send(AgentStreamEvent::TurnSettled { aborted: false });
            });
            Ok(PromptDisposition::Started)
        })
    }

    fn abort<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        *self.aborts.lock().unwrap() += 1;
        Box::pin(async { Ok(()) })
    }

    fn get_state<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<Box<dyn Future<Output = Result<SessionState>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(SessionState::default()) })
    }

    fn get_context_usage<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<Box<dyn Future<Output = Result<Option<ContextUsage>>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let usage = self.context_usage.lock().unwrap().clone();
        Box::pin(async move { Ok(usage) })
    }

    fn switch_session<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _session_path: &'life1 Path,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(()) })
    }

    fn new_session<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _parent_session: Option<&'life1 Path>,
    ) -> Pin<Box<dyn Future<Output = Result<SessionState>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(SessionState::default()) })
    }

    fn set_model<'life0, 'life1, 'life2, 'life3, 'async_trait>(
        &'life0 self,
        _provider: &'life1 str,
        _model_id: &'life2 str,
        _thinking: Option<&'life3 str>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        'life3: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(()) })
    }

    fn respond_ui_request<'life0, 'life1, 'async_trait>(
        &'life0 self,
        request_id: &'life1 str,
        response: InputResponse,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.ui_responses
            .lock()
            .unwrap()
            .push((request_id.to_string(), response));
        Box::pin(async { Ok(()) })
    }

    fn subscribe(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.tx.subscribe()
    }

    fn shutdown<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let _ = self.tx.send(AgentStreamEvent::Exited { code: Some(0) });
        Box::pin(async { Ok(()) })
    }
}

struct StubRuntime {
    sessions: Mutex<Vec<Arc<StubSession>>>,
    default_context_usage: Mutex<Option<ContextUsage>>,
}

impl StubRuntime {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            sessions: Mutex::new(Vec::new()),
            default_context_usage: Mutex::new(None),
        })
    }

    fn latest(&self) -> Arc<StubSession> {
        self.sessions.lock().unwrap().last().cloned().unwrap()
    }
}

impl AgentRuntime for StubRuntime {
    fn id(&self) -> &str {
        "gentle-shell"
    }

    fn list_models<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _home_dir: Option<&'life1 Path>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ModelInfo>>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async {
            Ok(vec![
                ModelInfo {
                    id: "claude-bridge/claude-sonnet-5-5".into(),
                    provider: "claude-bridge".into(),
                    model_id: "claude-sonnet-5-5".into(),
                    display_name: Some("Claude Sonnet 5.5".into()),
                    context_window: Some(1_000_000),
                    max_output_tokens: Some(128_000),
                    supports_thinking: true,
                    supports_images: true,
                    thinking_levels: vec![
                        "off".into(),
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                    ],
                },
                ModelInfo {
                    id: "openai-codex/gpt-6-luna".into(),
                    provider: "openai-codex".into(),
                    model_id: "gpt-6-luna".into(),
                    display_name: Some("GPT-6 Luna".into()),
                    context_window: Some(272_000),
                    max_output_tokens: Some(128_000),
                    supports_thinking: true,
                    supports_images: true,
                    thinking_levels: vec!["low".into(), "medium".into(), "high".into()],
                },
            ])
        })
    }

    fn spawn<'life0, 'async_trait>(
        &'life0 self,
        _spec: SpawnSpec,
    ) -> Pin<Box<dyn Future<Output = Result<Arc<dyn AgentSession>>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let usage = self.default_context_usage.lock().unwrap().clone();
        let s = StubSession::new(usage);
        self.sessions.lock().unwrap().push(Arc::clone(&s));
        Box::pin(async move { Ok(s as Arc<dyn AgentSession>) })
    }
}

async fn start_test_server() -> (TempDir, String, String, String, Arc<StubRuntime>) {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    let runtime = StubRuntime::new();
    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert("gentle-shell".into(), runtime.clone());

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
    let mcp_token = "mcp-secret-token-for-tests".to_string();
    let state = Arc::new(DaemonState {
        daemon_id: "daemon-test-1".into(),
        ws_token: ws_token.clone(),
        mcp_token: mcp_token.clone(),
        manager,
    });

    let app = build_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (
        dir,
        format!("127.0.0.1:{}", addr.port()),
        ws_token,
        mcp_token,
        runtime,
    )
}

#[test]
fn token_file_is_created_with_0600_and_origin_guard_rejects_external_hosts() {
    let dir = TempDir::new().unwrap();
    let token_path = dir.path().join("nested").join("token");
    let t1 = load_or_create_token(&token_path).unwrap();
    let t2 = load_or_create_token(&token_path).unwrap();
    assert_eq!(t1.len(), 64);
    assert_eq!(t1, t2);
    assert!(constant_time_eq(t1.as_bytes(), t2.as_bytes()));
    assert!(!constant_time_eq(t1.as_bytes(), b"wrong"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&token_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    assert!(is_allowed_origin(None));
    assert!(is_allowed_origin(Some("http://127.0.0.1:4390")));
    assert!(is_allowed_origin(Some("http://localhost:3000")));
    assert!(is_allowed_origin(Some("http://[::1]:4390")));
    assert!(!is_allowed_origin(Some("https://evil.example")));
    assert!(!is_allowed_origin(Some("http://localhost.evil.example")));
    assert!(!is_allowed_origin(Some("http://127.0.0.1.evil.example")));
}

#[tokio::test]
async fn websocket_enforces_origin_and_first_frame_auth_and_streams_chat_and_workers() {
    let (_dir, host, ws_token, mcp_token, runtime) = start_test_server().await;

    // 1. Non-local Origin must be rejected before WS upgrade (403).
    let mut bad_req = format!("ws://{host}/ws").into_client_request().unwrap();
    bad_req
        .headers_mut()
        .insert("Origin", "https://attacker.example".parse().unwrap());
    let err = tokio_tungstenite::connect_async(bad_req).await.unwrap_err();
    assert!(format!("{err}").contains("403"), "expected 403, got: {err}");

    // 2. Wrong token on first frame -> AuthError + close.
    let (mut bad_ws, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    bad_ws
        .send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::Auth {
                token: "wrong-token".into(),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let frame = bad_ws.next().await.unwrap().unwrap();
    let msg: ServerMessage = serde_json::from_str(frame.to_text().unwrap()).unwrap();
    assert!(matches!(msg, ServerMessage::AuthError { .. }));

    // 3. Valid token -> AuthOk + chat roundtrip + worker subscribe + needs_input response.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::Auth { token: ws_token })
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    let auth_frame = ws.next().await.unwrap().unwrap();
    let auth_msg: ServerMessage = serde_json::from_str(auth_frame.to_text().unwrap()).unwrap();
    assert!(matches!(auth_msg, ServerMessage::AuthOk { .. }));

    // Send chat message and wait for TurnSettled.
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::ChatSend {
            text: "ping orchestrator".into(),
            images: vec![],
            delivery_mode: DeliveryMode::Default,
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    let mut saw_delta = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Ok(ServerMessage::ChatEvent { event }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
            {
                if matches!(event, AgentStreamEvent::TextDelta { .. }) {
                    saw_delta = true;
                }
                if matches!(event, AgentStreamEvent::TurnSettled { .. }) {
                    break;
                }
            }
        }
    })
    .await
    .expect("chat TurnSettled");
    assert!(saw_delta);

    // Spawn a worker via local MCP endpoint, subscribe over WS, trigger NeedsInput, answer over WS.
    let http = reqwest::Client::new();
    let spawn_resp: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "agent_spawn",
                "arguments": {
                    "profile": "coder",
                    "task": "Write docs"
                }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let text = spawn_resp["result"]["content"][0]["text"].as_str().unwrap();
    let worker: Value = serde_json::from_str(text).unwrap();
    let worker_id = worker["id"].as_str().unwrap().to_string();

    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerSubscribe {
            worker_id: worker_id.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    // Emit NeedsInput from the worker session and answer via WS.
    let worker_session = runtime.latest();
    let _ = worker_session.tx.send(AgentStreamEvent::NeedsInput {
        request_id: "req-ws-1".into(),
        input_kind: PendingInputKind::Confirm,
        prompt: "Apply change?".into(),
        options: None,
    });

    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Ok(ServerMessage::WorkerNeedsInput { input }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                && input.id == "req-ws-1"
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerNeedsInput over WS");

    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerRespondInput {
            worker_id: worker_id.clone(),
            request_id: "req-ws-1".into(),
            response: InputResponse::Confirmed { confirmed: true },
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Ok(ServerMessage::WorkerInputResolved { request_id, .. }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                && request_id == "req-ws-1"
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerInputResolved over WS");
    assert_eq!(worker_session.ui_responses.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn mcp_endpoint_requires_bearer_rejects_origin_and_exposes_all_orchestrator_tools() {
    let (_dir, host, _ws_token, mcp_token, _runtime) = start_test_server().await;
    let http = reqwest::Client::new();

    // Missing auth -> 401
    let unauth = http
        .post(format!("http://{host}/mcp"))
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);

    // Any Origin header on /mcp -> 403
    let origin_resp = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .header("Origin", "http://127.0.0.1:4390")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
        .send()
        .await
        .unwrap();
    assert_eq!(origin_resp.status(), 403);

    // GET /mcp -> 405
    let get_resp = http
        .get(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .send()
        .await
        .unwrap();
    assert_eq!(get_resp.status(), 405);

    // tools/list returns all 7 tools
    let list_resp: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = list_resp["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for expected in [
        "profile_list",
        "agent_spawn",
        "agent_list",
        "agent_status",
        "agent_message",
        "agent_stop",
        "agent_output",
        "agent_result",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }

    // Spawn -> list -> status -> output -> stop lifecycle via MCP
    let spawn: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "agent_spawn",
                "arguments": { "profile": "researcher", "task": "Inspect API" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let worker_val: Value =
        serde_json::from_str(spawn["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let worker_id = worker_val["id"].as_str().unwrap();

    let status: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "agent_status",
                "arguments": { "worker_id": worker_id }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let snap: Value =
        serde_json::from_str(status["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(snap["worker"]["id"], worker_id);

    let stop: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "agent_stop",
                "arguments": { "worker_id": worker_id }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let stopped: Value =
        serde_json::from_str(stop["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(stopped["status"], WorkerStatus::Stopped.as_str());
}

#[tokio::test]
async fn health_endpoint_leaks_no_secrets() {
    let (_dir, host, ws_token, mcp_token, _runtime) = start_test_server().await;
    let http = reqwest::Client::new();

    let resp = http
        .get(format!("http://{host}/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    assert!(!body.contains(&ws_token), "health response leaked ws_token");
    assert!(
        !body.contains(&mcp_token),
        "health response leaked mcp_token"
    );

    let json_body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json_body["status"], "ok");
    assert_eq!(json_body["daemon_id"], "daemon-test-1");
    assert_eq!(
        json_body["version"],
        orchestrator_protocol::PROTOCOL_VERSION
    );
}

#[tokio::test]
async fn mcp_protocol_and_agent_message_answers_needs_input_and_sends_followup() {
    let (_dir, host, _ws_token, mcp_token, runtime) = start_test_server().await;
    let http = reqwest::Client::new();

    // Mismatched bearer token -> 401
    let bad_auth = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth("wrong-mcp-token")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_auth.status(), 401);

    // initialize
    let init: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26" }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], "vesapa-orchestrator");

    // notifications/initialized -> 202
    let notif = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(notif.status(), 202);

    // ping
    let ping: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({"jsonrpc":"2.0","id":11,"method":"ping"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(ping["result"].is_object());

    // profile_list
    let profiles_resp: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": { "name": "profile_list", "arguments": {} }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(profiles_resp["result"]["isError"], false);
    let profiles_payload: Value = serde_json::from_str(
        profiles_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert!(profiles_payload["profiles"].as_array().unwrap().len() >= 3);

    // Spawn worker, wait briefly for initial echo turn, trigger NeedsInput, answer via agent_message.
    let spawn: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "agent_spawn",
                "arguments": { "profile": "coder", "task": "Refactor auth" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let worker: Value =
        serde_json::from_str(spawn["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let worker_id = worker["id"].as_str().unwrap().to_string();
    let session = runtime.latest();

    // Emit NeedsInput and wait until manager records it in state.
    let _ = session.tx.send(AgentStreamEvent::NeedsInput {
        request_id: "req-mcp-1".into(),
        input_kind: PendingInputKind::Select,
        prompt: "Choose strategy".into(),
        options: Some(vec!["fast".into(), "safe".into()]),
    });

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let status: Value = http
                .post(format!("http://{host}/mcp"))
                .bearer_auth(&mcp_token)
                .json(&json!({
                    "jsonrpc": "2.0",
                    "id": 14,
                    "method": "tools/call",
                    "params": {
                        "name": "agent_status",
                        "arguments": { "worker_id": worker_id }
                    }
                }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let snap: Value =
                serde_json::from_str(status["result"]["content"][0]["text"].as_str().unwrap())
                    .unwrap();
            if snap["open_inputs"].as_array().unwrap().len() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("NeedsInput persisted");

    // Answer NeedsInput via agent_message
    let answer: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": {
                "name": "agent_message",
                "arguments": {
                    "worker_id": worker_id,
                    "request_id": "req-mcp-1",
                    "selected": "safe"
                }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(answer["result"]["isError"], false);
    assert_eq!(
        session.ui_responses.lock().unwrap().as_slice(),
        &[(
            "req-mcp-1".to_string(),
            InputResponse::Selected {
                value: "safe".to_string()
            }
        )]
    );

    // Send steer follow-up via agent_message
    let steer: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 16,
            "method": "tools/call",
            "params": {
                "name": "agent_message",
                "arguments": {
                    "worker_id": worker_id,
                    "text": "Run tests after editing",
                    "delivery_mode": "steer"
                }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(steer["result"]["isError"], false);
    assert!(
        session
            .sent_messages
            .lock()
            .unwrap()
            .iter()
            .any(|(txt, mode)| txt == "Run tests after editing" && *mode == DeliveryMode::Steer)
    );

    // agent_list & agent_output
    let list: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 17,
            "method": "tools/call",
            "params": { "name": "agent_list", "arguments": {} }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let list_val: Value =
        serde_json::from_str(list["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(list_val["workers"].as_array().unwrap().len(), 1);

    let output: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 18,
            "method": "tools/call",
            "params": {
                "name": "agent_output",
                "arguments": { "worker_id": worker_id, "limit": 5 }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(output["result"]["isError"], false);
    let out_val: Value =
        serde_json::from_str(output["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(out_val["worker_id"], worker_id);
    assert!(!out_val["events"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn websocket_worker_subscribe_returns_history_and_filters_worker_events() {
    let (_dir, host, ws_token, mcp_token, runtime) = start_test_server().await;

    // Non-auth first frame must return AuthError and close.
    let (mut non_auth_ws, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    non_auth_ws
        .send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::WorkerList)
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
    let err_frame = non_auth_ws.next().await.unwrap().unwrap();
    let err_msg: ServerMessage = serde_json::from_str(err_frame.to_text().unwrap()).unwrap();
    assert!(matches!(err_msg, ServerMessage::AuthError { .. }));

    // Connect two authenticated WS clients.
    let (mut ws_sub, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    let (mut ws_other, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();

    for ws in [&mut ws_sub, &mut ws_other] {
        ws.send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::Auth {
                token: ws_token.clone(),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
        let frame = ws.next().await.unwrap().unwrap();
        let msg: ServerMessage = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert!(matches!(msg, ServerMessage::AuthOk { .. }));
    }

    // Spawn a worker via MCP.
    let http = reqwest::Client::new();
    let spawn: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "agent_spawn",
                "arguments": { "profile": "coder", "task": "Stream check" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let worker_val: Value =
        serde_json::from_str(spawn["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let worker_id = worker_val["id"].as_str().unwrap().to_string();
    let session = runtime.latest();

    // Only ws_sub subscribes to the worker and must receive WorkerHistory.
    ws_sub
        .send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::WorkerSubscribe {
                worker_id: worker_id.clone(),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    let mut saw_history = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws_sub.next().await {
            if let Ok(ServerMessage::WorkerHistory {
                worker_id: wid,
                events,
            }) = serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                && wid == worker_id
                && !events.is_empty()
            {
                saw_history = true;
                break;
            }
        }
    })
    .await
    .expect("WorkerHistory on subscribe");
    assert!(saw_history);

    // Emit a live WorkerEvent delta: ws_sub must receive it, ws_other must NOT.
    let _ = session.tx.send(AgentStreamEvent::TextDelta {
        delta: "subscriber-only-token".into(),
    });

    let mut sub_saw_delta = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws_sub.next().await {
            if let Ok(ServerMessage::WorkerEvent {
                worker_id: wid,
                event: AgentStreamEvent::TextDelta { delta },
            }) = serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                && wid == worker_id
                && delta == "subscriber-only-token"
            {
                sub_saw_delta = true;
                break;
            }
        }
    })
    .await
    .expect("subscribed client receives WorkerEvent");
    assert!(sub_saw_delta);

    // Trigger ProfileList on ws_other as a synchronization fence: any WorkerEvent that would have
    // been sent before ProfileSnapshot must not appear.
    ws_other
        .send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::ProfileList)
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();

    let mut other_saw_worker_event = false;
    let mut other_saw_profiles = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws_other.next().await {
            match serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or("")) {
                Ok(ServerMessage::WorkerEvent { .. }) => {
                    other_saw_worker_event = true;
                }
                Ok(ServerMessage::ProfileSnapshot { profiles }) => {
                    assert!(!profiles.is_empty());
                    other_saw_profiles = true;
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("unsubscribed client reaches ProfileSnapshot fence");
    assert!(other_saw_profiles);
    assert!(
        !other_saw_worker_event,
        "unsubscribed client must not receive WorkerEvent"
    );

    // Unsubscribe ws_sub, then emit another WorkerEvent and fence with WorkerList.
    ws_sub
        .send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::WorkerUnsubscribe {
                worker_id: worker_id.clone(),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    // Send ChatHistory to confirm unsubscribe was processed before emitting the delta.
    ws_sub
        .send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::ChatHistory {
                cursor: None,
                limit: Some(10),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws_sub.next().await {
            if matches!(
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or("")),
                Ok(ServerMessage::ChatSnapshot { .. })
            ) {
                break;
            }
        }
    })
    .await
    .expect("ChatSnapshot fence");

    let _ = session.tx.send(AgentStreamEvent::TextDelta {
        delta: "after-unsubscribe-token".into(),
    });
    ws_sub
        .send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::WorkerList)
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();

    let mut saw_after_unsub = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws_sub.next().await {
            match serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or("")) {
                Ok(ServerMessage::WorkerEvent {
                    event: AgentStreamEvent::TextDelta { delta },
                    ..
                }) if delta == "after-unsubscribe-token" => {
                    saw_after_unsub = true;
                }
                Ok(ServerMessage::WorkerSnapshot { workers, .. }) => {
                    assert_eq!(workers.len(), 1);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("WorkerSnapshot fence");
    assert!(
        !saw_after_unsub,
        "unsubscribed client should no longer receive WorkerEvent"
    );

    // Exercise WorkerSend, WorkerAbort, WorkerStop, and ChatAbort over WS.
    ws_sub
        .send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::WorkerSend {
                worker_id: worker_id.clone(),
                text: "direct message".into(),
                images: vec![],
                delivery_mode: DeliveryMode::FollowUp,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    ws_sub
        .send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::WorkerAbort {
                worker_id: worker_id.clone(),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    ws_sub
        .send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::ChatAbort)
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
    ws_sub
        .send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::WorkerStop {
                worker_id: worker_id.clone(),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws_sub.next().await {
            if let Ok(ServerMessage::WorkerUpdated { worker }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                && worker.id == worker_id
                && worker.status == WorkerStatus::Stopped
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerUpdated(Stopped)");
    assert!(*session.aborts.lock().unwrap() >= 1);
    assert!(
        session
            .sent_messages
            .lock()
            .unwrap()
            .iter()
            .any(|(txt, mode)| txt == "direct message" && *mode == DeliveryMode::FollowUp)
    );
}

#[test]
fn load_or_create_token_rejects_dangling_symlinks_and_tightens_existing_permissions() {
    let dir = TempDir::new().unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};

        // Dangling symlink must be rejected and target must not be created.
        let target = dir.path().join("outside-target");
        let link_dir = dir.path().join("link-parent");
        std::fs::create_dir_all(&link_dir).unwrap();
        let link_path = link_dir.join("token");
        symlink(&target, &link_path).unwrap();

        let err = load_or_create_token(&link_path).unwrap_err();
        assert!(
            err.to_string().to_lowercase().contains("symlink"),
            "expected symlink rejection error, got: {err:#}"
        );
        assert!(
            !target.exists(),
            "dangling symlink target must not be created"
        );

        // Existing 0644 token in 0755 parent must be tightened to 0600 and 0700.
        let perm_dir = dir.path().join("loose-parent");
        std::fs::create_dir_all(&perm_dir).unwrap();
        std::fs::set_permissions(&perm_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let token_path = perm_dir.join("token");
        std::fs::write(&token_path, "existing-secret-token\n").unwrap();
        std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o644)).unwrap();

        let loaded = load_or_create_token(&token_path).unwrap();
        assert_eq!(loaded, "existing-secret-token");
        let parent_mode = std::fs::metadata(&perm_dir).unwrap().permissions().mode() & 0o777;
        let file_mode = std::fs::metadata(&token_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(parent_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    // Constant-time equality handles differing lengths and matching contents accurately.
    assert!(constant_time_eq(b"", b""));
    assert!(constant_time_eq(b"abcdef", b"abcdef"));
    assert!(!constant_time_eq(b"abcdef", b"abcde"));
    assert!(!constant_time_eq(b"abcde", b"abcdef"));
    assert!(!constant_time_eq(b"", b"\0"));
    assert!(!constant_time_eq(b"a\0", b"a"));
}

#[test]
fn seed_central_auth_from_rejects_symlinks_and_tightens_existing_auth_file() {
    let dir = TempDir::new().unwrap();
    let src = dir.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("auth.json"), r#"{"token":"from-source"}"#).unwrap();
    std::fs::write(src.join("models.json"), r#"{"default":"m"}"#).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};

        // 1. Dangling symlink at destination auth.json must be rejected.
        let dst_link = dir.path().join("central-symlink-auth");
        std::fs::create_dir_all(&dst_link).unwrap();
        let victim = dir.path().join("victim-auth.json");
        symlink(&victim, dst_link.join("auth.json")).unwrap();

        let err = seed_central_auth_from(&dst_link, &src).unwrap_err();
        assert!(
            err.to_string().to_lowercase().contains("symlink"),
            "expected symlink error for dest auth.json, got: {err:#}"
        );
        assert!(!victim.exists(), "symlink target must not be written");

        // 2. Symlink at optional destination models.json must also be rejected.
        let dst_opt_link = dir.path().join("central-symlink-models");
        std::fs::create_dir_all(&dst_opt_link).unwrap();
        let victim_models = dir.path().join("victim-models.json");
        symlink(&victim_models, dst_opt_link.join("models.json")).unwrap();

        let err = seed_central_auth_from(&dst_opt_link, &src).unwrap_err();
        assert!(
            err.to_string().to_lowercase().contains("symlink"),
            "expected symlink error for dest models.json, got: {err:#}"
        );
        assert!(!victim_models.exists());

        // 3. Existing 0644 auth.json in 0755 central_home must be tightened to 0600 / 0700 without overwriting.
        let dst_existing = dir.path().join("central-existing");
        std::fs::create_dir_all(&dst_existing).unwrap();
        std::fs::set_permissions(&dst_existing, std::fs::Permissions::from_mode(0o755)).unwrap();
        let existing_auth = dst_existing.join("auth.json");
        std::fs::write(&existing_auth, r#"{"token":"keep-existing"}"#).unwrap();
        std::fs::set_permissions(&existing_auth, std::fs::Permissions::from_mode(0o644)).unwrap();

        seed_central_auth_from(&dst_existing, &src).unwrap();

        assert_eq!(
            std::fs::read_to_string(&existing_auth).unwrap(),
            r#"{"token":"keep-existing"}"#
        );
        let dir_mode = std::fs::metadata(&dst_existing)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let auth_mode = std::fs::metadata(&existing_auth)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(auth_mode, 0o600);
    }
}

#[tokio::test]
async fn websocket_rejects_duplicate_origin_headers_and_binary_first_frame() {
    let (_dir, host, _ws_token, _mcp_token, _runtime) = start_test_server().await;

    // 1. Duplicate Origin headers (even when first is loopback) must be rejected with 403.
    let mut dup_req = format!("ws://{host}/ws").into_client_request().unwrap();
    dup_req
        .headers_mut()
        .append("Origin", "http://127.0.0.1:4390".parse().unwrap());
    dup_req
        .headers_mut()
        .append("Origin", "https://attacker.example".parse().unwrap());
    let err = tokio_tungstenite::connect_async(dup_req).await.unwrap_err();
    assert!(
        format!("{err}").contains("403"),
        "expected 403 for duplicate Origin headers, got: {err}"
    );

    // Also reject duplicate loopback Origin headers.
    let mut dup_loopback_req = format!("ws://{host}/ws").into_client_request().unwrap();
    dup_loopback_req
        .headers_mut()
        .append("Origin", "http://127.0.0.1:4390".parse().unwrap());
    dup_loopback_req
        .headers_mut()
        .append("Origin", "http://localhost:4390".parse().unwrap());
    let err = tokio_tungstenite::connect_async(dup_loopback_req)
        .await
        .unwrap_err();
    assert!(
        format!("{err}").contains("403"),
        "expected 403 for duplicate loopback Origin headers, got: {err}"
    );

    // 2. Binary first frame before auth must return AuthError and close.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    ws.send(WsMessage::Binary(vec![0x01, 0x02, 0x03].into()))
        .await
        .unwrap();
    let frame = ws.next().await.unwrap().unwrap();
    let msg: ServerMessage = serde_json::from_str(frame.to_text().unwrap()).unwrap();
    assert!(
        matches!(msg, ServerMessage::AuthError { .. }),
        "expected AuthError on binary first frame, got: {msg:?}"
    );
}

#[tokio::test]
async fn mcp_agent_message_with_cancelled_false_sends_text_normally() {
    let (_dir, host, _ws_token, mcp_token, runtime) = start_test_server().await;
    let http = reqwest::Client::new();

    let spawn: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "agent_spawn",
                "arguments": { "profile": "coder", "task": "Initial task" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let worker_val: Value =
        serde_json::from_str(spawn["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let worker_id = worker_val["id"].as_str().unwrap().to_string();
    let session = runtime.latest();

    let resp: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "agent_message",
                "arguments": {
                    "worker_id": worker_id,
                    "text": "hi from cancelled=false",
                    "cancelled": false
                }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(
        resp["result"]["isError"], false,
        "expected success when cancelled=false with text, got: {resp}"
    );
    let payload: Value =
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["kind"], "message_sent");
    assert!(
        session
            .sent_messages
            .lock()
            .unwrap()
            .iter()
            .any(|(txt, _)| txt == "hi from cancelled=false"),
        "worker session should have received the text message"
    );
}

#[tokio::test]
async fn websocket_worker_dismiss_rejects_active_and_deletes_stopped_with_broadcast() {
    let (_dir, host, ws_token, mcp_token, _runtime) = start_test_server().await;

    // Connect two authenticated WS clients.
    let (mut ws1, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    let (mut ws2, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();

    for ws in [&mut ws1, &mut ws2] {
        ws.send(WsMessage::Text(
            serde_json::to_string(&ClientMessage::Auth {
                token: ws_token.clone(),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
        let frame = ws.next().await.unwrap().unwrap();
        let msg: ServerMessage = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert!(matches!(msg, ServerMessage::AuthOk { .. }));
    }

    // Spawn a worker via MCP.
    let http = reqwest::Client::new();
    let spawn: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "agent_spawn",
                "arguments": { "profile": "coder", "task": "Dismiss test" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let worker_val: Value =
        serde_json::from_str(spawn["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let worker_id = worker_val["id"].as_str().unwrap().to_string();

    // Subscribe ws1 to the worker.
    ws1.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerSubscribe {
            worker_id: worker_id.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws1.next().await {
            if matches!(
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or("")),
                Ok(ServerMessage::WorkerHistory { .. })
            ) {
                break;
            }
        }
    })
    .await
    .expect("WorkerHistory received");

    // Attempting to dismiss while active returns worker_dismiss_failed.
    ws1.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerDismiss {
            worker_id: worker_id.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws1.next().await {
            if let Ok(ServerMessage::Error { code, .. }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
            {
                assert_eq!(code, "worker_dismiss_failed");
                break;
            }
        }
    })
    .await
    .expect("worker_dismiss_failed error");

    // Stop the worker, wait for Stopped update, then dismiss it.
    ws1.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerStop {
            worker_id: worker_id.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws1.next().await {
            if let Ok(ServerMessage::WorkerUpdated { worker }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                && worker.id == worker_id
                && worker.status == WorkerStatus::Stopped
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerUpdated(Stopped)");

    ws1.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerDismiss {
            worker_id: worker_id.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    // Both authenticated clients must receive WorkerDismissed.
    for ws in [&mut ws1, &mut ws2] {
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(Ok(frame)) = ws.next().await {
                if let Ok(ServerMessage::WorkerDismissed { worker_id: wid }) =
                    serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                    && wid == worker_id
                {
                    break;
                }
            }
        })
        .await
        .expect("WorkerDismissed broadcast");
    }

    // Worker list is now empty.
    ws1.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerList)
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws1.next().await {
            if let Ok(ServerMessage::WorkerSnapshot { workers, .. }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
            {
                assert!(workers.is_empty(), "dismissed worker should be deleted");
                break;
            }
        }
    })
    .await
    .expect("WorkerSnapshot after dismiss");
}

#[tokio::test]
async fn websocket_worker_send_forwards_images_and_accepts_minimal_json() {
    let (_dir, host, ws_token, mcp_token, runtime) = start_test_server().await;

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::Auth { token: ws_token })
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    let frame = ws.next().await.unwrap().unwrap();
    assert!(matches!(
        serde_json::from_str::<ServerMessage>(frame.to_text().unwrap()).unwrap(),
        ServerMessage::AuthOk { .. }
    ));

    // Spawn worker via MCP.
    let http = reqwest::Client::new();
    let spawn: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "agent_spawn",
                "arguments": { "profile": "coder", "task": "Image task" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let worker_val: Value =
        serde_json::from_str(spawn["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let worker_id = worker_val["id"].as_str().unwrap().to_string();
    let session = runtime.latest();

    let expected_img = ImageAttachment {
        mime_type: "image/png".into(),
        data_base64: "iVBORw0KGgo=".into(),
    };

    // 1. Send worker.send with images over raw WS JSON.
    let raw_with_images = json!({
        "type": "worker.send",
        "worker_id": worker_id,
        "text": "check screenshot",
        "images": [expected_img],
        "delivery_mode": "follow_up"
    });
    ws.send(WsMessage::Text(raw_with_images.to_string().into()))
        .await
        .unwrap();

    // 2. Send minimal worker.send without images or delivery_mode (backward compatibility).
    let raw_minimal = json!({
        "type": "worker.send",
        "worker_id": worker_id,
        "text": "plain follow-up"
    });
    ws.send(WsMessage::Text(raw_minimal.to_string().into()))
        .await
        .unwrap();

    // Fence via WorkerList so both WS frames have been handled.
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerList)
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws.next().await {
            if matches!(
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or("")),
                Ok(ServerMessage::WorkerSnapshot { .. })
            ) {
                break;
            }
        }
    })
    .await
    .expect("WorkerSnapshot fence");

    let sent_msgs = session.sent_messages.lock().unwrap().clone();
    let sent_imgs = session.sent_images.lock().unwrap().clone();
    assert!(
        sent_msgs
            .iter()
            .any(|(txt, mode)| txt == "plain follow-up" && *mode == DeliveryMode::Default),
        "minimal worker.send must still work: {sent_msgs:?}"
    );
    let idx = sent_msgs
        .iter()
        .position(|(txt, mode)| txt == "check screenshot" && *mode == DeliveryMode::FollowUp)
        .expect("worker.send with images delivered");
    assert_eq!(
        sent_imgs[idx],
        vec![expected_img],
        "images must be forwarded to worker session"
    );

    // Check persisted worker_events contains image_count = 1 for the image message.
    let output: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "agent_output",
                "arguments": { "worker_id": worker_id, "limit": 20 }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let out_val: Value =
        serde_json::from_str(output["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let events = out_val["events"].as_array().unwrap();
    let img_event = events
        .iter()
        .find(|e| e["payload"]["text"] == "check screenshot")
        .expect("persisted worker event for image message");
    assert_eq!(img_event["payload"]["image_count"], 1);
}

#[tokio::test]
async fn websocket_chat_new_session_rotates_and_broadcasts_snapshot() {
    let (_dir, host, ws_token, _mcp_token, _runtime) = start_test_server().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::Auth { token: ws_token })
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    let auth: ServerMessage =
        serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    let ServerMessage::AuthOk { .. } = auth else {
        panic!("expected AuthOk, got {auth:?}");
    };

    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::ChatHistory {
            cursor: None,
            limit: Some(10),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let old_session_id = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Ok(ServerMessage::ChatSnapshot { session_id, .. }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
            {
                return session_id;
            }
        }
        panic!("socket closed");
    })
    .await
    .expect("initial ChatSnapshot");

    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::ChatNewSession)
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    let (new_session_id, messages) = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws.next().await {
            match serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or("")) {
                Ok(ServerMessage::ChatSnapshot {
                    session_id,
                    messages,
                    ..
                }) => return (session_id, messages),
                Ok(ServerMessage::Error { code, message }) => panic!("{code}: {message}"),
                _ => {}
            }
        }
        panic!("socket closed");
    })
    .await
    .expect("new-session ChatSnapshot");
    assert_ne!(new_session_id, old_session_id);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].role, ChatRole::SystemNotice);
    assert_eq!(
        messages[0].content["text"],
        "Nueva sesión iniciada. El contexto del modelo está limpio."
    );
}

#[tokio::test]
async fn websocket_central_needs_input_round_trip_and_replays_on_chat_history() {
    let (_dir, host, ws_token, _mcp_token, runtime) = start_test_server().await;

    let (mut ws1, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    ws1.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::Auth {
            token: ws_token.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let frame = ws1.next().await.unwrap().unwrap();
    assert!(matches!(
        serde_json::from_str::<ServerMessage>(frame.to_text().unwrap()).unwrap(),
        ServerMessage::AuthOk { .. }
    ));

    // Trigger central session spawn via ChatSend.
    ws1.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::ChatSend {
            text: "clean up worktree".into(),
            images: vec![],
            delivery_mode: DeliveryMode::Default,
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws1.next().await {
            if matches!(
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or("")),
                Ok(ServerMessage::ChatEvent {
                    event: AgentStreamEvent::TurnSettled { .. }
                })
            ) {
                break;
            }
        }
    })
    .await
    .expect("central TurnSettled");

    // Emit NeedsInput from Central session.
    let central_session = runtime.latest();
    let _ = central_session.tx.send(AgentStreamEvent::NeedsInput {
        request_id: "central-ws-req-1".into(),
        input_kind: PendingInputKind::Confirm,
        prompt: "Remove worktree /tmp/wt?".into(),
        options: None,
    });

    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws1.next().await {
            if let Ok(ServerMessage::ChatNeedsInput {
                request_id,
                kind,
                prompt,
                options,
            }) = serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                && request_id == "central-ws-req-1"
            {
                assert_eq!(kind, PendingInputKind::Confirm);
                assert_eq!(prompt, "Remove worktree /tmp/wt?");
                assert_eq!(options, None);
                break;
            }
        }
    })
    .await
    .expect("ws1 received ChatNeedsInput");

    // A reconnecting client requesting ChatHistory must receive ChatSnapshot followed by open ChatNeedsInput.
    let (mut ws2, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    ws2.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::Auth { token: ws_token })
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    let frame2 = ws2.next().await.unwrap().unwrap();
    assert!(matches!(
        serde_json::from_str::<ServerMessage>(frame2.to_text().unwrap()).unwrap(),
        ServerMessage::AuthOk { .. }
    ));

    ws2.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::ChatHistory {
            cursor: None,
            limit: Some(20),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    let mut saw_snapshot = false;
    let mut saw_replayed_needs_input = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws2.next().await {
            match serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or("")) {
                Ok(ServerMessage::ChatSnapshot { .. }) => {
                    saw_snapshot = true;
                }
                Ok(ServerMessage::ChatNeedsInput {
                    request_id,
                    kind,
                    prompt,
                    ..
                }) if request_id == "central-ws-req-1" => {
                    assert!(
                        saw_snapshot,
                        "ChatNeedsInput replay must follow ChatSnapshot"
                    );
                    assert_eq!(kind, PendingInputKind::Confirm);
                    assert_eq!(prompt, "Remove worktree /tmp/wt?");
                    saw_replayed_needs_input = true;
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("ws2 received replayed ChatNeedsInput on ChatHistory");
    assert!(saw_replayed_needs_input);

    // Respond via ws2 and confirm both ws1 and ws2 receive ChatInputResolved(Answered).
    ws2.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::ChatRespondInput {
            request_id: "central-ws-req-1".into(),
            response: InputResponse::Confirmed { confirmed: true },
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    for ws in [&mut ws1, &mut ws2] {
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(Ok(frame)) = ws.next().await {
                if let Ok(ServerMessage::ChatInputResolved { request_id, status }) =
                    serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                    && request_id == "central-ws-req-1"
                {
                    assert_eq!(status, PendingInputStatus::Answered);
                    break;
                }
            }
        })
        .await
        .expect("ChatInputResolved broadcast");
    }

    assert_eq!(
        central_session.ui_responses.lock().unwrap().as_slice(),
        &[(
            "central-ws-req-1".to_string(),
            InputResponse::Confirmed { confirmed: true }
        )]
    );

    // Responding to an unknown request returns chat_respond_input_failed.
    ws2.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::ChatRespondInput {
            request_id: "unknown-req".into(),
            response: InputResponse::Cancelled,
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws2.next().await {
            if let Ok(ServerMessage::Error { code, .. }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
            {
                assert_eq!(code, "chat_respond_input_failed");
                break;
            }
        }
    })
    .await
    .expect("chat_respond_input_failed error");
}

#[tokio::test]
async fn mcp_agent_message_auto_resumes_and_ws_worker_resume_reopens_stopped_worker() {
    let (_dir, host, ws_token, mcp_token, runtime) = start_test_server().await;
    let http = reqwest::Client::new();

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::Auth { token: ws_token })
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    let frame = ws.next().await.unwrap().unwrap();
    assert!(matches!(
        serde_json::from_str::<ServerMessage>(frame.to_text().unwrap()).unwrap(),
        ServerMessage::AuthOk { .. }
    ));

    // Spawn worker via MCP.
    let spawn: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "agent_spawn",
                "arguments": { "profile": "coder", "task": "Initial work" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let worker_val: Value =
        serde_json::from_str(spawn["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let worker_id = worker_val["id"].as_str().unwrap().to_string();
    assert_eq!(runtime.sessions.lock().unwrap().len(), 1);

    // Stop worker via WS and wait for Stopped status.
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerStop {
            worker_id: worker_id.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Ok(ServerMessage::WorkerUpdated { worker }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                && worker.id == worker_id
                && worker.status == WorkerStatus::Stopped
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerUpdated(Stopped) #1");

    // 1. Explicit WS ClientMessage::WorkerResume resumes the stopped worker cleanly.
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerResume {
            worker_id: worker_id.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Ok(ServerMessage::WorkerUpdated { worker }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                && worker.id == worker_id
                && worker.status == WorkerStatus::Idle
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerUpdated(Idle) after WorkerResume");
    assert_eq!(runtime.sessions.lock().unwrap().len(), 2);

    // Stop worker again.
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerStop {
            worker_id: worker_id.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Ok(ServerMessage::WorkerUpdated { worker }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                && worker.id == worker_id
                && worker.status == WorkerStatus::Stopped
            {
                break;
            }
        }
    })
    .await
    .expect("WorkerUpdated(Stopped) #2");

    // 2. MCP agent_message on the stopped worker auto-resumes it and delivers the prompt.
    let resp: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "agent_message",
                "arguments": {
                    "worker_id": worker_id,
                    "text": "Pick up where you left off"
                }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        resp["result"]["isError"], false,
        "agent_message should auto-resume stopped worker, got: {resp}"
    );
    let payload: Value =
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["kind"], "message_sent");
    assert_eq!(runtime.sessions.lock().unwrap().len(), 3);
    let resumed_session = runtime.latest();
    assert!(
        resumed_session
            .sent_messages
            .lock()
            .unwrap()
            .iter()
            .any(|(txt, _)| txt == "Pick up where you left off"),
        "auto-resumed worker session must receive the MCP message"
    );

    // 3. Unknown worker on WS WorkerResume returns worker_resume_failed.
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerResume {
            worker_id: "missing-worker".into(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Ok(ServerMessage::Error { code, .. }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
            {
                assert_eq!(code, "worker_resume_failed");
                break;
            }
        }
    })
    .await
    .expect("worker_resume_failed error");
}

#[tokio::test]
async fn websocket_streams_and_replays_chat_and_worker_context_usage() {
    let (_dir, host, ws_token, mcp_token, runtime) = start_test_server().await;
    let http = reqwest::Client::new();

    let central_usage = ContextUsage {
        tokens: Some(15_000),
        context_window: 200_000,
        percent: Some(7.5),
        model: Some("anthropic/claude-sonnet-4".into()),
        thinking_level: None,
        totals: None,
    };
    let worker_usage = ContextUsage {
        tokens: Some(32_000),
        context_window: 128_000,
        percent: Some(25.0),
        model: Some("openai/gpt-5".into()),
        thinking_level: None,
        totals: None,
    };

    // Connect and authenticate ws1.
    let (mut ws1, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    ws1.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::Auth {
            token: ws_token.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let frame = ws1.next().await.unwrap().unwrap();
    assert!(matches!(
        serde_json::from_str::<ServerMessage>(frame.to_text().unwrap()).unwrap(),
        ServerMessage::AuthOk { .. }
    ));

    // 1. Trigger Central spawn and observe live ChatContextUsage over WS.
    *runtime.default_context_usage.lock().unwrap() = Some(central_usage.clone());
    ws1.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::ChatSend {
            text: "check context".into(),
            images: vec![],
            delivery_mode: DeliveryMode::Default,
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws1.next().await {
            if let Ok(ServerMessage::ChatContextUsage { usage }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
            {
                assert_eq!(usage, Some(central_usage.clone()));
                break;
            }
        }
    })
    .await
    .expect("ws1 received live ChatContextUsage");

    // 2. Spawn worker via MCP and observe live WorkerContextUsage on ws1 (even without subscribing).
    *runtime.default_context_usage.lock().unwrap() = Some(worker_usage.clone());
    let spawn: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "agent_spawn",
                "arguments": { "profile": "coder", "task": "Check usage" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let worker_val: Value =
        serde_json::from_str(spawn["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let worker_id = worker_val["id"].as_str().unwrap().to_string();

    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws1.next().await {
            if let Ok(ServerMessage::WorkerContextUsage {
                worker_id: wid,
                usage,
            }) = serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                && wid == worker_id
            {
                assert_eq!(usage, worker_usage);
                break;
            }
        }
    })
    .await
    .expect("ws1 received live WorkerContextUsage");

    // 3. Reconnecting client ws2 receives replayed ChatContextUsage on ChatHistory,
    //    WorkerContextUsage on WorkerList, and WorkerContextUsage on WorkerSubscribe.
    let (mut ws2, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    ws2.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::Auth { token: ws_token })
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    let frame2 = ws2.next().await.unwrap().unwrap();
    assert!(matches!(
        serde_json::from_str::<ServerMessage>(frame2.to_text().unwrap()).unwrap(),
        ServerMessage::AuthOk { .. }
    ));

    ws2.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::ChatHistory {
            cursor: None,
            limit: Some(20),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let mut saw_chat_snapshot = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws2.next().await {
            match serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or("")) {
                Ok(ServerMessage::ChatSnapshot { .. }) => saw_chat_snapshot = true,
                Ok(ServerMessage::ChatContextUsage { usage }) => {
                    assert!(
                        saw_chat_snapshot,
                        "ChatContextUsage replay must follow ChatSnapshot"
                    );
                    assert_eq!(usage, Some(central_usage.clone()));
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("ws2 received replayed ChatContextUsage on ChatHistory");

    ws2.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerList)
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    let mut saw_worker_snapshot = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws2.next().await {
            match serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or("")) {
                Ok(ServerMessage::WorkerSnapshot { .. }) => saw_worker_snapshot = true,
                Ok(ServerMessage::WorkerContextUsage {
                    worker_id: wid,
                    usage,
                }) if wid == worker_id => {
                    assert!(
                        saw_worker_snapshot,
                        "WorkerContextUsage replay must follow WorkerSnapshot"
                    );
                    assert_eq!(usage, worker_usage);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("ws2 received replayed WorkerContextUsage on WorkerList");

    ws2.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerSubscribe {
            worker_id: worker_id.clone(),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let mut saw_worker_history = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(frame)) = ws2.next().await {
            match serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or("")) {
                Ok(ServerMessage::WorkerHistory { worker_id: wid, .. }) if wid == worker_id => {
                    saw_worker_history = true;
                }
                Ok(ServerMessage::WorkerContextUsage {
                    worker_id: wid,
                    usage,
                }) if wid == worker_id => {
                    assert!(
                        saw_worker_history,
                        "WorkerContextUsage replay must follow WorkerHistory"
                    );
                    assert_eq!(usage, worker_usage);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("ws2 received replayed WorkerContextUsage on WorkerSubscribe");
}

#[tokio::test]
async fn mcp_status_output_and_list_bound_payloads_and_strip_raw_tool_transcripts() {
    let (_dir, host, _ws_token, mcp_token, runtime) = start_test_server().await;
    let http = reqwest::Client::new();

    // Spawn worker via MCP.
    let spawn: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "agent_spawn",
                "arguments": { "profile": "coder", "task": "Run big build" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let worker_val: Value =
        serde_json::from_str(spawn["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let worker_id = worker_val["id"].as_str().unwrap().to_string();
    assert!(
        worker_val.get("session_ref").is_none(),
        "MCP worker JSON must omit raw session_ref"
    );

    // Emit huge ToolStart args and ToolEnd outputs on the worker session.
    let worker_session = runtime.latest();
    let huge_blob = "X".repeat(25_000);
    for i in 0..8 {
        worker_session
            .tx
            .send(AgentStreamEvent::ToolStart {
                call_id: format!("c-{i}"),
                tool_name: "write".into(),
                args: json!({ "content": huge_blob }),
            })
            .unwrap();
        worker_session
            .tx
            .send(AgentStreamEvent::ToolEnd {
                call_id: format!("c-{i}"),
                tool_name: "bash".into(),
                is_error: false,
                output: huge_blob.clone(),
                duration_ms: Some(42),
            })
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(80)).await;

    // 1. agent_status must NOT leak raw args or tool output and must stay compact.
    let status_resp: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "agent_status",
                "arguments": { "worker_id": worker_id }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let status_text = status_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        status_text.len() < 4_500,
        "agent_status must stay compact, got {} bytes",
        status_text.len()
    );
    assert!(
        !status_text.contains(&"X".repeat(250)),
        "agent_status leaked raw tool payload"
    );

    // 2. agent_output must truncate individual tool payloads and cap total response bytes.
    let output_resp: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "agent_output",
                "arguments": { "worker_id": worker_id, "limit": 20 }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let output_text = output_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        output_text.len() <= 9_000,
        "agent_output must stay within byte budget, got {} bytes",
        output_text.len()
    );
    let output_json: Value = serde_json::from_str(output_text).unwrap();
    assert_eq!(output_json["truncated"], true);
}

#[tokio::test]
async fn websocket_model_list_and_set_model_for_central_and_workers() {
    let (_dir, host, ws_token, mcp_token, _runtime) = start_test_server().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{host}/ws"))
        .await
        .unwrap();
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::Auth { token: ws_token })
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    let _ = ws.next().await.unwrap().unwrap();

    // 1. model.list returns runtime catalog
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::ModelList { runtime: None })
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    let snap = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Ok(ServerMessage::ModelSnapshot {
                runtime, models, ..
            }) = serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
            {
                return (runtime, models);
            }
        }
        panic!("closed before ModelSnapshot");
    })
    .await
    .unwrap();
    assert_eq!(snap.0, "gentle-shell");
    assert_eq!(snap.1.len(), 2);

    // 2. chat.set_model updates Central and broadcasts ChatModelUpdated
    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::ChatSetModel {
            model: "claude-bridge/claude-sonnet-5-5".into(),
            thinking: Some("low".into()),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Ok(ServerMessage::ChatModelUpdated {
                model, thinking, ..
            }) = serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
            {
                assert_eq!(model.as_deref(), Some("claude-bridge/claude-sonnet-5-5"));
                assert_eq!(thinking.as_deref(), Some("low"));
                break;
            }
        }
    })
    .await
    .expect("ChatModelUpdated broadcast");

    // 3. Spawn worker via MCP, then switch its model via WS worker.set_model
    let http = reqwest::Client::new();
    let spawn: Value = http
        .post(format!("http://{host}/mcp"))
        .bearer_auth(&mcp_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "agent_spawn",
                "arguments": { "profile": "coder", "task": "Check model" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let worker_val: Value =
        serde_json::from_str(spawn["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let worker_id = worker_val["id"].as_str().unwrap().to_string();

    ws.send(WsMessage::Text(
        serde_json::to_string(&ClientMessage::WorkerSetModel {
            worker_id: worker_id.clone(),
            model: "openai-codex/gpt-6-luna".into(),
            thinking: Some("medium".into()),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(Ok(frame)) = ws.next().await {
            if let Ok(ServerMessage::WorkerUpdated { worker }) =
                serde_json::from_str::<ServerMessage>(frame.to_text().unwrap_or(""))
                && worker.id == worker_id
                && worker.model.as_deref() == Some("openai-codex/gpt-6-luna")
            {
                assert_eq!(worker.thinking.as_deref(), Some("medium"));
                break;
            }
        }
    })
    .await
    .expect("WorkerUpdated after worker.set_model");
}

#[tokio::test]
async fn mcp_agent_result_reads_structured_sections_and_paginates_losslessly() {
    let (_dir, host, _ws_token, mcp_token, runtime) = start_test_server().await;
    let http = reqwest::Client::new();

    async fn call_mcp(
        http: &reqwest::Client,
        host: &str,
        token: &str,
        id: u64,
        name: &str,
        arguments: Value,
    ) -> (bool, Value) {
        let resp: Value = http
            .post(format!("http://{host}/mcp"))
            .bearer_auth(token)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let is_err = resp["result"]["isError"].as_bool().unwrap_or(false);
        let payload: Value =
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        (is_err, payload)
    }

    // 1. Spawn worker and verify initial agent_result after the stub echo exists.
    let (is_err, worker_val) = call_mcp(
        &http,
        &host,
        &mcp_token,
        1,
        "agent_spawn",
        json!({ "profile": "researcher", "task": "Investigate daemon launcher" }),
    )
    .await;
    assert!(!is_err);
    let worker_id = worker_val["id"].as_str().unwrap().to_string();
    let worker_session = runtime.latest();

    // Wait briefly for the initial StubSession echo turn to persist.
    tokio::time::sleep(Duration::from_millis(60)).await;
    let (is_err, first_res) = call_mcp(
        &http,
        &host,
        &mcp_token,
        2,
        "agent_result",
        json!({ "worker_id": worker_id }),
    )
    .await;
    assert!(!is_err);
    let first_seq = first_res["event_seq"]
        .as_i64()
        .expect("first assistant seq");
    assert_eq!(first_res["structured"], false);
    assert!(
        first_res["text"]
            .as_str()
            .unwrap()
            .contains("Investigate daemon launcher")
    );

    // 2. Emit a long structured report (~6500 chars) + a trailing ToolEnd event.
    let details_body = (0..80)
        .map(|i| format!("Detail line {i:02}: Ñandú — lockfile lifecycle verification."))
        .collect::<Vec<_>>()
        .join("\n");
    let full_report = format!(
        "## Status\nneeds_decision\n\n\
         ## Summary\n- Add a dedicated `vesapa-galaxy` launcher binary.\n\n\
         ## Decisions Needed\n1. Auto-start daemon on launch?\n2. Default port 4390?\n\n\
         ## Findings / Changes\n- Checked `crates/daemon/src/main.rs:29-55`.\n\n\
         ## Details\n{details_body}"
    );
    worker_session
        .tx
        .send(AgentStreamEvent::MessageEnd {
            role: ChatRole::Assistant,
            text: full_report.clone(),
        })
        .unwrap();
    worker_session
        .tx
        .send(AgentStreamEvent::ToolEnd {
            call_id: "c-tail".into(),
            tool_name: "read".into(),
            is_error: false,
            output: "trailing tool output".into(),
            duration_ms: Some(5),
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    // 3. agent_status stays compact and exposes lightweight latest_result metadata.
    let (is_err, status_json) = call_mcp(
        &http,
        &host,
        &mcp_token,
        3,
        "agent_status",
        json!({ "worker_id": worker_id }),
    )
    .await;
    assert!(!is_err);
    let latest_meta = &status_json["latest_result"];
    assert_eq!(latest_meta["structured"], true);
    assert_eq!(latest_meta["report_status"], "needs_decision");
    let report_seq = latest_meta["event_seq"].as_i64().unwrap();
    assert!(report_seq > first_seq);
    assert!(
        latest_meta["sections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s == "decisions_needed")
    );

    // 4. agent_output clips the long message AND flags truncated + total_chars.
    let (is_err, out_json) = call_mcp(
        &http,
        &host,
        &mcp_token,
        4,
        "agent_output",
        json!({ "worker_id": worker_id, "limit": 5 }),
    )
    .await;
    assert!(!is_err);
    let msg_ev = out_json["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["seq"] == report_seq)
        .expect("report event present in agent_output");
    assert_eq!(msg_ev["payload"]["truncated"], true);
    assert_eq!(
        msg_ev["payload"]["total_chars"].as_u64(),
        Some(full_report.chars().count() as u64)
    );

    // 5. agent_result fetches specific sections by canonical ID or alias.
    let (is_err, decisions_res) = call_mcp(
        &http,
        &host,
        &mcp_token,
        5,
        "agent_result",
        json!({ "worker_id": worker_id, "section": "questions" }),
    )
    .await;
    assert!(!is_err);
    assert_eq!(decisions_res["section"], "decisions_needed");
    assert_eq!(decisions_res["has_more"], false);
    assert_eq!(
        decisions_res["text"].as_str().unwrap(),
        "1. Auto-start daemon on launch?\n2. Default port 4390?"
    );

    // Unknown section returns a clear error listing available sections.
    let (is_err, missing_sec) = call_mcp(
        &http,
        &host,
        &mcp_token,
        6,
        "agent_result",
        json!({ "worker_id": worker_id, "section": "nonexistent" }),
    )
    .await;
    assert!(is_err);
    assert!(
        missing_sec["error"]
            .as_str()
            .unwrap()
            .contains("available sections:")
    );

    // 6. Paginating the full report via offset/max_chars reassembles it losslessly.
    let mut reassembled = String::new();
    let mut offset = 0u64;
    let mut pages = 0usize;
    loop {
        pages += 1;
        let (is_err, page) = call_mcp(
            &http,
            &host,
            &mcp_token,
            10 + pages as u64,
            "agent_result",
            json!({
                "worker_id": worker_id,
                "offset": offset,
                "max_chars": 1500
            }),
        )
        .await;
        assert!(!is_err);
        reassembled.push_str(page["text"].as_str().unwrap());
        if page["has_more"].as_bool() == Some(true) {
            offset = page["next_offset"].as_u64().expect("next_offset");
        } else {
            assert!(page["next_offset"].is_null());
            break;
        }
    }
    assert!(pages >= 3, "expected multiple pages, got {pages}");
    assert_eq!(reassembled, full_report.trim());

    // 7. Explicit event_seq reads an earlier assistant message, and rejects Tool events cleanly.
    let (is_err, old_msg) = call_mcp(
        &http,
        &host,
        &mcp_token,
        30,
        "agent_result",
        json!({ "worker_id": worker_id, "event_seq": first_seq }),
    )
    .await;
    assert!(!is_err);
    assert_eq!(old_msg["event_seq"], first_seq);
    assert!(
        old_msg["text"]
            .as_str()
            .unwrap()
            .contains("Investigate daemon launcher")
    );

    let tool_seq = report_seq + 1;
    let (is_err, tool_err) = call_mcp(
        &http,
        &host,
        &mcp_token,
        31,
        "agent_result",
        json!({ "worker_id": worker_id, "event_seq": tool_seq }),
    )
    .await;
    assert!(is_err);
    assert!(
        tool_err["error"]
            .as_str()
            .unwrap()
            .contains("not a message")
    );

    // 8. Stopping the worker preserves full agent_result access from SQLite.
    let (is_err, _) = call_mcp(
        &http,
        &host,
        &mcp_token,
        32,
        "agent_stop",
        json!({ "worker_id": worker_id }),
    )
    .await;
    assert!(!is_err);
    let (is_err, after_stop) = call_mcp(
        &http,
        &host,
        &mcp_token,
        33,
        "agent_result",
        json!({ "worker_id": worker_id, "section": "details" }),
    )
    .await;
    assert!(!is_err);
    assert_eq!(after_stop["worker_status"], "stopped");
    assert_eq!(after_stop["text"].as_str().unwrap(), details_body);
}
