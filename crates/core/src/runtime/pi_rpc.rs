//! Pi RPC (`gentle-shell --mode rpc`) runtime adapter.
//!
//! Implements strict LF (`0x0a`) byte-delimited JSONL framing, async `id`-correlated
//! request/response RPC, background stderr draining, `agent_settled` run tracking,
//! safe `clear_queue` + `abort` before session switches, isolated `mcp.json` generation,
//! and `extension_ui_request`/`extension_ui_response` bridging.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use orchestrator_protocol::{
    AgentStreamEvent, ChatRole, ContextUsage, DeliveryMode, ImageAttachment, InputResponse,
    ModelInfo, PendingInputKind, UsageTotals,
};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, broadcast, oneshot, watch};
use tokio::time::{Instant, timeout};
use tracing::{debug, warn};
use uuid::Uuid;

use crate::runtime::{
    AgentRuntime, AgentSession, BuiltinToolAccess, McpServerConfig, McpTransport,
    PromptDisposition, RuntimeCapabilities, SessionState, SpawnSpec,
};

const DEFAULT_RUNTIME_ID: &str = "gentle-shell";
const DEFAULT_BINARY: &str = "gentle-shell";
const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_SETTLE_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 512;
const MAX_STDERR_LINES: usize = 32;
const INTERNAL_HARNESS_PREFIXES: &[&str] = &[
    "[Harness note, not written by the human]",
    "[System-generated Gentle Agents notification",
    "Exploration budget:",
    "Background job ",
    "Current todo list:",
    "The todo plan has not been reviewed",
    "[Worker update]",
];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct BackgroundActivityState {
    active_subagents: usize,
    active_jobs: usize,
}

/// Pi RPC runtime factory (`gentle-shell --mode rpc` or compatible binaries).
#[derive(Debug, Clone)]
pub struct PiRpcRuntime {
    runtime_id: String,
    default_binary: String,
    startup_timeout: Duration,
    request_timeout: Duration,
    settle_timeout: Duration,
    shutdown_timeout: Duration,
    event_channel_capacity: usize,
}

impl Default for PiRpcRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl PiRpcRuntime {
    pub fn new() -> Self {
        Self {
            runtime_id: DEFAULT_RUNTIME_ID.to_string(),
            default_binary: DEFAULT_BINARY.to_string(),
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            settle_timeout: DEFAULT_SETTLE_TIMEOUT,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            event_channel_capacity: DEFAULT_EVENT_CHANNEL_CAPACITY,
        }
    }

    pub fn with_id(mut self, runtime_id: impl Into<String>) -> Self {
        self.runtime_id = runtime_id.into();
        self
    }

    pub fn with_default_binary(mut self, binary: impl Into<String>) -> Self {
        self.default_binary = binary.into();
        self
    }

    pub fn with_startup_timeout(mut self, duration: Duration) -> Self {
        self.startup_timeout = duration;
        self
    }

    pub fn with_request_timeout(mut self, duration: Duration) -> Self {
        self.request_timeout = duration;
        self
    }

    pub fn with_settle_timeout(mut self, duration: Duration) -> Self {
        self.settle_timeout = duration;
        self
    }

    pub fn with_shutdown_timeout(mut self, duration: Duration) -> Self {
        self.shutdown_timeout = duration;
        self
    }

    /// Spawn a concrete [`PiRpcSession`] (useful when callers need Pi-specific helpers
    /// such as `settled_runs()` or `wait_for_settled()`).
    pub async fn spawn_typed(&self, spec: SpawnSpec) -> Result<Arc<PiRpcSession>> {
        prepare_isolation_dirs_and_mcp(&spec).await?;

        let binary = spec
            .binary
            .as_deref()
            .unwrap_or(&self.default_binary)
            .to_string();
        let args = build_cli_args(&spec);

        let mut cmd = Command::new(&binary);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        {
            // Place the child in its own process group so terminal Ctrl+C (SIGINT)
            // targets orchestrator-daemon cleanly instead of racing manager.shutdown()
            // with exit code 130.
            cmd.process_group(0);
        }

        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        if !spec.tool_policy.allow_nested_subagents
            && !spec.env.contains_key("GENTLE_PI_AGENTS_CHILD")
        {
            // Keep gentle-shell/Pi in lean child mode: skips primary-session ODD/review
            // prompt injection (~25 KB) and disables nested gentle-agents fan-out.
            cmd.env("GENTLE_PI_AGENTS_CHILD", "1");
        }
        if !spec.tool_policy.allow_skills
            && !spec.env.contains_key("GENTLE_PI_AGENTS_NO_SKILLS_CATALOG")
        {
            // Also prevent gentle-pi's `-e` extension from injecting its bundled skills catalog.
            cmd.env("GENTLE_PI_AGENTS_NO_SKILLS_CATALOG", "1");
        }
        if spec.tool_policy.allow_user_input
            && !spec.env.contains_key("GENTLE_SHELL_INTERACTIVE_HOST")
        {
            // Required by gentle-pi's ask_user_question / ask_user_choice extensions in RPC mode
            // so the attached UI (TUI / herdr-app) can answer extension_ui_request dialogs.
            cmd.env("GENTLE_SHELL_INTERACTIVE_HOST", "1");
        }
        if !spec.env.is_empty() {
            cmd.envs(&spec.env);
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn Pi RPC process `{binary}`"))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("spawned child missing piped stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("spawned child missing piped stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("spawned child missing piped stderr"))?;

        let session = Arc::new(PiRpcSession::from_parts(
            child,
            stdin,
            stdout,
            stderr,
            self.request_timeout,
            self.settle_timeout,
            self.shutdown_timeout,
            self.event_channel_capacity,
        ));

        // Startup readiness handshake via get_state with startup_timeout.
        let initial_state = match session.get_state_with_timeout(self.startup_timeout).await {
            Ok(state) => state,
            Err(err) => {
                let diag = session.stderr_summary();
                let _ = session.shutdown().await;
                if diag.is_empty() {
                    return Err(
                        err.context("Pi RPC startup readiness handshake (get_state) failed")
                    );
                }
                return Err(err.context(format!(
                    "Pi RPC startup readiness handshake (get_state) failed; stderr:\n{diag}"
                )));
            }
        };

        // Switch session on startup if spec.session_file is provided and differs.
        if let Some(target_session) = &spec.session_file {
            let needs_switch = initial_state
                .session_file
                .as_deref()
                .map(|cur| Path::new(cur) != target_session.as_path())
                .unwrap_or(true);
            if needs_switch && let Err(err) = session.switch_session(target_session).await {
                let _ = session.shutdown().await;
                return Err(err.context(format!(
                    "failed to switch to initial session `{}`",
                    target_session.display()
                )));
            }
        }

        Ok(session)
    }
}

#[async_trait]
impl AgentRuntime for PiRpcRuntime {
    fn id(&self) -> &str {
        &self.runtime_id
    }

    fn capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities {
            supports_live_model_switch: true,
            supports_thinking_levels: true,
            supports_session_switch: true,
            supports_compact: true,
        }
    }

    async fn list_models(&self, home_dir: Option<&Path>) -> Result<Vec<ModelInfo>> {
        let mut cmd = Command::new(&self.default_binary);
        if let Some(home) = home_dir {
            cmd.arg("--home").arg(home);
        }
        cmd.arg("--").arg("--list-models");
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let output = timeout(self.startup_timeout, cmd.output())
            .await
            .map_err(|_| anyhow!("timed out listing models from `{}`", self.default_binary))?
            .with_context(|| format!("failed to run `{} -- --list-models`", self.default_binary))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "`{} -- --list-models` exited with {:?}: {}",
                self.default_binary,
                output.status.code(),
                stderr.trim()
            );
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(parse_list_models_table(&stdout))
    }

    async fn spawn(&self, spec: SpawnSpec) -> Result<Arc<dyn AgentSession>> {
        let session = self.spawn_typed(spec).await?;
        Ok(session)
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct LifecycleState {
    settled_runs: u64,
    last_settled_aborted: bool,
    active_run: bool,
    exited: bool,
    exit_code: Option<i32>,
}

#[derive(Debug)]
struct RpcResponse {
    command: String,
    success: bool,
    data: Option<Value>,
    error: Option<String>,
}

type PendingMap = StdMutex<HashMap<String, oneshot::Sender<Result<RpcResponse>>>>;

/// Live handle to a `gentle-shell --mode rpc` subprocess.
pub struct PiRpcSession {
    stdin: Mutex<Option<ChildStdin>>,
    pending: Arc<PendingMap>,
    next_id: AtomicU64,
    events_tx: broadcast::Sender<AgentStreamEvent>,
    lifecycle_tx: watch::Sender<LifecycleState>,
    stderr_tail: Arc<StdMutex<VecDeque<String>>>,
    kill_tx: StdMutex<Option<oneshot::Sender<()>>>,
    latest_model: StdMutex<Option<String>>,
    latest_thinking_level: StdMutex<Option<String>>,
    latest_context_window: AtomicU64,
    request_timeout: Duration,
    settle_timeout: Duration,
    shutdown_timeout: Duration,
}

impl Drop for PiRpcSession {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.kill_tx.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(());
        }
    }
}

impl PiRpcSession {
    #[allow(clippy::too_many_arguments)]
    fn from_parts(
        child: Child,
        stdin: ChildStdin,
        stdout: ChildStdout,
        stderr: ChildStderr,
        request_timeout: Duration,
        settle_timeout: Duration,
        shutdown_timeout: Duration,
        event_channel_capacity: usize,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(event_channel_capacity);
        let (lifecycle_tx, _) = watch::channel(LifecycleState::default());
        let pending: Arc<PendingMap> = Arc::new(StdMutex::new(HashMap::new()));
        let stderr_tail: Arc<StdMutex<VecDeque<String>>> =
            Arc::new(StdMutex::new(VecDeque::with_capacity(MAX_STDERR_LINES)));
        let (kill_tx, kill_rx) = oneshot::channel();
        let (stdout_done_tx, stdout_done_rx) = oneshot::channel();

        // Spawn stderr drainer so child never blocks on a full stderr pipe.
        tokio::spawn(drain_stderr(stderr, Arc::clone(&stderr_tail)));

        // Spawn strict-LF stdout JSONL reader.
        tokio::spawn(read_stdout_loop(
            stdout,
            Arc::clone(&pending),
            events_tx.clone(),
            lifecycle_tx.clone(),
            stdout_done_tx,
        ));

        // Spawn dedicated child reaper: ensures all stdout events drain before Exited.
        tokio::spawn(reap_child(
            child,
            kill_rx,
            stdout_done_rx,
            events_tx.clone(),
            lifecycle_tx.clone(),
        ));

        Self {
            stdin: Mutex::new(Some(stdin)),
            pending,
            next_id: AtomicU64::new(1),
            events_tx,
            lifecycle_tx,
            stderr_tail,
            kill_tx: StdMutex::new(Some(kill_tx)),
            latest_model: StdMutex::new(None),
            latest_thinking_level: StdMutex::new(None),
            latest_context_window: AtomicU64::new(0),
            request_timeout,
            settle_timeout,
            shutdown_timeout,
        }
    }

    /// Number of `agent_settled` events observed on this session so far.
    pub fn settled_runs(&self) -> u64 {
        self.lifecycle_tx.borrow().settled_runs
    }

    /// Wait until `settled_runs()` advances strictly past `previous_settled_runs`.
    /// Returns the `aborted` flag of the settled run.
    pub async fn wait_for_settled(&self, previous_settled_runs: u64) -> Result<bool> {
        self.wait_for_settled_with_timeout(previous_settled_runs, self.settle_timeout)
            .await
    }

    async fn wait_for_settled_with_timeout(
        &self,
        previous_settled_runs: u64,
        wait_timeout: Duration,
    ) -> Result<bool> {
        let mut rx = self.lifecycle_tx.subscribe();
        let deadline = Instant::now() + wait_timeout;

        loop {
            {
                let state = *rx.borrow_and_update();
                if state.settled_runs > previous_settled_runs {
                    return Ok(state.last_settled_aborted);
                }
                if state.exited {
                    bail!(
                        "Pi RPC process exited (code={:?}) while waiting for agent_settled",
                        state.exit_code
                    );
                }
            }

            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                bail!("timed out waiting for agent_settled after {wait_timeout:?}");
            }

            match timeout(remaining, rx.changed()).await {
                Ok(Ok(())) => continue,
                Ok(Err(_)) => bail!("lifecycle channel closed while waiting for agent_settled"),
                Err(_) => bail!("timed out waiting for agent_settled after {wait_timeout:?}"),
            }
        }
    }

    fn stderr_summary(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|buf| buf.iter().cloned().collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }

    async fn write_frame(&self, payload: &Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(payload).context("failed to serialize RPC command")?;
        bytes.push(b'\n');

        let mut guard = self.stdin.lock().await;
        let stdin = guard
            .as_mut()
            .ok_or_else(|| anyhow!("cannot write RPC command: stdin is closed"))?;
        stdin
            .write_all(&bytes)
            .await
            .context("failed to write RPC command to stdin")?;
        stdin
            .flush()
            .await
            .context("failed to flush RPC command to stdin")?;
        Ok(())
    }

    async fn send_command(
        &self,
        command_type: &str,
        mut body: Map<String, Value>,
    ) -> Result<Value> {
        self.send_command_with_timeout(command_type, &mut body, self.request_timeout)
            .await
    }

    async fn send_command_with_timeout(
        &self,
        command_type: &str,
        body: &mut Map<String, Value>,
        cmd_timeout: Duration,
    ) -> Result<Value> {
        let req_id = format!("req-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        body.insert("id".to_string(), Value::String(req_id.clone()));
        body.insert("type".to_string(), Value::String(command_type.to_string()));

        let (tx, rx) = oneshot::channel();
        {
            let mut map = self
                .pending
                .lock()
                .map_err(|_| anyhow!("pending RPC request map poisoned"))?;
            map.insert(req_id.clone(), tx);
        }

        let payload = Value::Object(body.clone());
        if let Err(err) = self.write_frame(&payload).await {
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&req_id);
            }
            return Err(err);
        }

        let resp = match timeout(cmd_timeout, rx).await {
            Ok(Ok(Ok(resp))) => resp,
            Ok(Ok(Err(err))) => return Err(err),
            Ok(Err(_)) => {
                bail!("Pi RPC process terminated before responding to `{command_type}` ({req_id})")
            }
            Err(_) => {
                if let Ok(mut map) = self.pending.lock() {
                    map.remove(&req_id);
                }
                bail!("timed out after {cmd_timeout:?} waiting for `{command_type}` ({req_id})");
            }
        };

        if !resp.success {
            let msg = resp
                .error
                .unwrap_or_else(|| format!("RPC command `{}` failed", resp.command));
            bail!("{msg}");
        }

        Ok(resp.data.unwrap_or(Value::Null))
    }

    async fn get_state_with_timeout(&self, cmd_timeout: Duration) -> Result<SessionState> {
        let mut body = Map::new();
        let data = self
            .send_command_with_timeout("get_state", &mut body, cmd_timeout)
            .await?;
        let state = parse_session_state(&data);
        if let Ok(mut guard) = self.latest_model.lock() {
            *guard = state.model.clone();
        }
        if let Ok(mut guard) = self.latest_thinking_level.lock() {
            *guard = state.thinking_level.clone();
        }
        if let Some(cw) = data
            .get("model")
            .and_then(|m| m.get("contextWindow"))
            .and_then(Value::as_u64)
            && cw > 0
        {
            self.latest_context_window.store(cw, Ordering::Relaxed);
        }
        Ok(state)
    }

    async fn ensure_idle_before_session_change(&self) -> Result<()> {
        let settled_before = self.settled_runs();
        let state = self.get_state().await?;
        if state.is_streaming {
            self.send_command("clear_queue", Map::new()).await?;
            self.send_command("abort", Map::new()).await?;
            self.wait_for_settled(settled_before).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl AgentSession for PiRpcSession {
    async fn send(
        &self,
        message: &str,
        images: &[ImageAttachment],
        mode: DeliveryMode,
    ) -> Result<PromptDisposition> {
        let mut body = Map::new();
        body.insert("message".to_string(), Value::String(message.to_string()));

        if !images.is_empty() {
            let encoded: Vec<Value> = images
                .iter()
                .map(|img| {
                    json!({
                        "type": "image",
                        "data": img.data_base64,
                        "mimeType": img.mime_type,
                    })
                })
                .collect();
            body.insert("images".to_string(), Value::Array(encoded));
        }

        match mode {
            DeliveryMode::Default => {}
            DeliveryMode::Steer => {
                body.insert(
                    "streamingBehavior".to_string(),
                    Value::String("steer".to_string()),
                );
            }
            DeliveryMode::FollowUp => {
                body.insert(
                    "streamingBehavior".to_string(),
                    Value::String("followUp".to_string()),
                );
            }
        }

        let data = self.send_command("prompt", body).await?;
        if let Some(disp) = data.get("disposition").and_then(Value::as_str) {
            PromptDisposition::from_str(disp).map_err(|e| anyhow!(e))
        } else {
            Ok(PromptDisposition::Started)
        }
    }

    async fn abort(&self) -> Result<()> {
        let settled_before = self.settled_runs();
        let state = self.get_state().await?;
        let was_busy = state.is_streaming || self.lifecycle_tx.borrow().active_run;

        self.send_command("clear_queue", Map::new()).await?;
        self.send_command("abort", Map::new()).await?;

        if was_busy {
            self.wait_for_settled(settled_before).await?;
        }
        Ok(())
    }

    async fn get_state(&self) -> Result<SessionState> {
        self.get_state_with_timeout(self.request_timeout).await
    }

    async fn get_context_usage(&self) -> Result<Option<ContextUsage>> {
        let data = self.send_command("get_session_stats", Map::new()).await?;
        let model = self.latest_model.lock().ok().and_then(|m| m.clone());
        let thinking_level = self
            .latest_thinking_level
            .lock()
            .ok()
            .and_then(|t| t.clone());
        let cached_window = self.latest_context_window.load(Ordering::Relaxed);
        let usage = parse_context_usage(&data, model, thinking_level, cached_window);
        if let Some(u) = &usage
            && u.context_window > 0
        {
            self.latest_context_window
                .store(u.context_window, Ordering::Relaxed);
        }
        Ok(usage)
    }

    async fn available_models(&self) -> Result<Vec<ModelInfo>> {
        let data = self
            .send_command("get_available_models", Map::new())
            .await?;
        Ok(parse_rpc_available_models(&data))
    }

    async fn available_thinking_levels(&self) -> Result<Vec<String>> {
        let data = self
            .send_command("get_available_thinking_levels", Map::new())
            .await?;
        Ok(data
            .get("levels")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn switch_session(&self, session_path: &Path) -> Result<()> {
        self.ensure_idle_before_session_change().await?;

        let mut body = Map::new();
        body.insert(
            "sessionPath".to_string(),
            Value::String(session_path.to_string_lossy().into_owned()),
        );
        let data = self.send_command("switch_session", body).await?;
        if data.get("cancelled").and_then(Value::as_bool) == Some(true) {
            bail!(
                "switch_session to `{}` was cancelled by an extension",
                session_path.display()
            );
        }
        Ok(())
    }

    async fn new_session(&self, parent_session: Option<&Path>) -> Result<SessionState> {
        self.ensure_idle_before_session_change().await?;

        let mut body = Map::new();
        if let Some(parent) = parent_session {
            body.insert(
                "parentSession".to_string(),
                Value::String(parent.to_string_lossy().into_owned()),
            );
        }
        let data = self.send_command("new_session", body).await?;
        if data.get("cancelled").and_then(Value::as_bool) == Some(true) {
            bail!("new_session was cancelled by an extension");
        }
        self.get_state().await
    }

    async fn set_model(
        &self,
        provider: &str,
        model_id: &str,
        thinking: Option<&str>,
    ) -> Result<()> {
        let mut body = Map::new();
        body.insert("provider".to_string(), Value::String(provider.to_string()));
        body.insert("modelId".to_string(), Value::String(model_id.to_string()));
        let data = self.send_command("set_model", body).await?;

        let fallback_model = if provider.is_empty() {
            model_id.to_string()
        } else {
            format!("{provider}/{model_id}")
        };
        let parsed_model = parse_model_name(&data).unwrap_or(fallback_model);
        if let Ok(mut guard) = self.latest_model.lock() {
            *guard = Some(parsed_model);
        }
        if let Some(cw) = data.get("contextWindow").and_then(Value::as_u64)
            && cw > 0
        {
            self.latest_context_window.store(cw, Ordering::Relaxed);
        }

        if let Some(level) = thinking {
            self.set_thinking_level(level).await?;
        }
        // Refresh effective model & clamped thinking level from authoritative runtime state.
        let _ = self.get_state().await;
        Ok(())
    }

    async fn set_thinking_level(&self, level: &str) -> Result<()> {
        let mut thinking_body = Map::new();
        thinking_body.insert("level".to_string(), Value::String(level.to_string()));
        self.send_command("set_thinking_level", thinking_body)
            .await?;
        if let Ok(state) = self.get_state().await
            && let Ok(mut guard) = self.latest_thinking_level.lock()
        {
            *guard = state.thinking_level.or_else(|| Some(level.to_string()));
        } else if let Ok(mut guard) = self.latest_thinking_level.lock() {
            *guard = Some(level.to_string());
        }
        Ok(())
    }

    async fn compact(&self, custom_instructions: Option<&str>) -> Result<()> {
        let mut body = Map::new();
        if let Some(instructions) = custom_instructions.map(str::trim).filter(|s| !s.is_empty()) {
            body.insert(
                "customInstructions".to_string(),
                Value::String(instructions.to_string()),
            );
        }
        self.send_command("compact", body).await?;
        Ok(())
    }

    async fn respond_ui_request(&self, request_id: &str, response: InputResponse) -> Result<()> {
        let payload = match response {
            InputResponse::Confirmed { confirmed } => json!({
                "type": "extension_ui_response",
                "id": request_id,
                "confirmed": confirmed,
            }),
            InputResponse::Selected { value } | InputResponse::Text { value } => json!({
                "type": "extension_ui_response",
                "id": request_id,
                "value": value,
            }),
            InputResponse::Cancelled => json!({
                "type": "extension_ui_response",
                "id": request_id,
                "cancelled": true,
            }),
        };
        // Pi's extension_ui_response produces no command response.
        self.write_frame(&payload).await
    }

    fn subscribe(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events_tx.subscribe()
    }

    async fn shutdown(&self) -> Result<()> {
        // 1. Close stdin to initiate orderly shutdown.
        drop(self.stdin.lock().await.take());

        // 2. Wait up to shutdown_timeout for graceful exit.
        let mut rx = self.lifecycle_tx.subscribe();
        if rx.borrow().exited {
            return Ok(());
        }

        let wait_exit = async {
            loop {
                if rx.borrow_and_update().exited {
                    return;
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        };

        if timeout(self.shutdown_timeout, wait_exit).await.is_ok() {
            return Ok(());
        }

        // 3. Force kill child after timeout.
        if let Ok(mut guard) = self.kill_tx.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(());
        }

        let _ = timeout(Duration::from_secs(5), async {
            loop {
                if rx.borrow_and_update().exited {
                    return;
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;

        Ok(())
    }
}

async fn prepare_isolation_dirs_and_mcp(spec: &SpawnSpec) -> Result<()> {
    if let Some(home_dir) = &spec.home_dir {
        let dir = home_dir.clone();
        tokio::task::spawn_blocking(move || ensure_hardened_dir(&dir))
            .await
            .context("home_dir hardening task panicked")??;
    }
    if let Some(session_dir) = &spec.session_dir {
        tokio::fs::create_dir_all(session_dir)
            .await
            .with_context(|| format!("failed to create session_dir `{}`", session_dir.display()))?;
    }

    if !spec.mcp_servers.is_empty() {
        let home_dir = spec.home_dir.as_ref().ok_or_else(|| {
            anyhow!("mcp_servers requires an isolated SpawnSpec::home_dir to write mcp.json")
        })?;
        write_mcp_json(home_dir, &spec.mcp_servers).await?;
    }

    Ok(())
}

fn ensure_hardened_dir(dir: &Path) -> Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!("refusing to follow symlink at home_dir `{}`", dir.display());
            }
            if !meta.file_type().is_dir() {
                bail!("home_dir `{}` is not a directory", dir.display());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("failed to create home_dir `{}`", dir.display()))?;
        }
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect home_dir `{}`", dir.display()));
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::symlink_metadata(dir)
            .with_context(|| format!("failed to inspect home_dir `{}`", dir.display()))?;
        if meta.file_type().is_symlink() {
            bail!("refusing to follow symlink at home_dir `{}`", dir.display());
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).with_context(
            || {
                format!(
                    "failed to set 0700 permissions on home_dir `{}`",
                    dir.display()
                )
            },
        )?;
    }

    Ok(())
}

async fn write_mcp_json(home_dir: &Path, servers: &[McpServerConfig]) -> Result<()> {
    let mut mcp_servers = Map::new();
    for server in servers {
        let mut entry = Map::new();
        match &server.transport {
            McpTransport::Http { url, headers } => {
                entry.insert("url".to_string(), Value::String(url.clone()));
                if !headers.is_empty() {
                    let headers_obj: Map<String, Value> = headers
                        .iter()
                        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                        .collect();
                    entry.insert("headers".to_string(), Value::Object(headers_obj));
                }
            }
            McpTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                entry.insert("command".to_string(), Value::String(command.clone()));
                if !args.is_empty() {
                    entry.insert(
                        "args".to_string(),
                        Value::Array(args.iter().cloned().map(Value::String).collect()),
                    );
                }
                if !env.is_empty() {
                    let env_obj: Map<String, Value> = env
                        .iter()
                        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                        .collect();
                    entry.insert("env".to_string(), Value::Object(env_obj));
                }
                if let Some(dir) = cwd {
                    entry.insert(
                        "cwd".to_string(),
                        Value::String(dir.to_string_lossy().into_owned()),
                    );
                }
            }
        }
        if let Some(desc) = &server.description {
            entry.insert("description".to_string(), Value::String(desc.clone()));
        }
        // Pi defaults omitted MCP `exposure` to `"codemode"`, which hides all server tools
        // unless `codemode` is active. Default explicitly configured runtime MCP servers to
        // `"direct"` so their tools are declared directly and waited on during the first turn.
        let exposure = server.exposure.as_deref().unwrap_or("direct");
        entry.insert("exposure".to_string(), Value::String(exposure.to_string()));
        mcp_servers.insert(server.name.clone(), Value::Object(entry));
    }

    let doc = json!({ "mcpServers": mcp_servers });
    let bytes = serde_json::to_vec_pretty(&doc).context("failed to serialize mcp.json")?;
    let home_dir = home_dir.to_path_buf();

    tokio::task::spawn_blocking(move || write_mcp_json_sync(&home_dir, &bytes))
        .await
        .context("write_mcp_json task panicked")?
}

fn write_mcp_json_sync(home_dir: &Path, bytes: &[u8]) -> Result<()> {
    ensure_hardened_dir(home_dir)?;

    let path = home_dir.join("mcp.json");
    match std::fs::symlink_metadata(&path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!("refusing to follow symlink at `{}`", path.display());
            }
            if !meta.file_type().is_file() {
                bail!(
                    "refusing to overwrite non-regular file `{}`",
                    path.display()
                );
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect metadata for `{}`", path.display()));
        }
    }

    let tmp_path = home_dir.join(format!(".mcp.json.tmp.{}", Uuid::new_v4()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let write_res = (|| -> Result<()> {
        let mut file = opts.open(&tmp_path).with_context(|| {
            format!(
                "failed to create temporary mcp.json file `{}`",
                tmp_path.display()
            )
        })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .with_context(|| {
                    format!(
                        "failed to set 0600 permissions on temporary mcp.json `{}`",
                        tmp_path.display()
                    )
                })?;
        }

        file.write_all(bytes)
            .with_context(|| format!("failed to write `{}`", tmp_path.display()))?;
        file.flush()
            .with_context(|| format!("failed to flush `{}`", tmp_path.display()))?;
        drop(file);

        if let Ok(meta) = std::fs::symlink_metadata(&path)
            && meta.file_type().is_symlink()
        {
            bail!("refusing to follow symlink at `{}`", path.display());
        }

        std::fs::rename(&tmp_path, &path)
            .with_context(|| format!("failed to atomically replace `{}`", path.display()))?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    write_res
}

fn build_cli_args(spec: &SpawnSpec) -> Vec<String> {
    let mut args = vec!["--mode".to_string(), "rpc".to_string()];

    if let Some(home_dir) = &spec.home_dir {
        args.push("--home".to_string());
        args.push(home_dir.to_string_lossy().into_owned());
    }
    if let Some(session_dir) = &spec.session_dir {
        args.push("--session-dir".to_string());
        args.push(session_dir.to_string_lossy().into_owned());
    }
    if let Some(system_prompt) = &spec.system_prompt {
        args.push("--system-prompt".to_string());
        args.push(system_prompt.clone());
    }
    for append in &spec.append_system_prompt {
        args.push("--append-system-prompt".to_string());
        args.push(append.clone());
    }
    if !spec.load_context_files {
        args.push("--no-context-files".to_string());
    }
    if let Some(model) = &spec.model {
        args.push("--model".to_string());
        args.push(model.clone());
    }
    if let Some(thinking) = &spec.thinking {
        args.push("--thinking".to_string());
        args.push(thinking.clone());
    }

    let policy = &spec.tool_policy;
    if !policy.allow_skills {
        args.push("--no-skills".to_string());
        args.push("--no-skill-registry".to_string());
    }
    if !policy.allow_prompt_templates {
        args.push("--no-prompt-templates".to_string());
    }
    if !policy.allow_themes {
        args.push("--no-themes".to_string());
    }
    if !policy.allow_mcp && spec.mcp_servers.is_empty() {
        args.push("--no-mcp".to_string());
    }
    if policy.builtins == BuiltinToolAccess::None {
        args.push("--no-builtin-tools".to_string());
    }
    if let Some(allow) = &policy.allow_tools
        && !allow.is_empty()
    {
        args.push("--tools".to_string());
        args.push(allow.join(","));
    } else if !policy.allow_nested_subagents
        || policy.builtins != BuiltinToolAccess::Full
        || !policy.allow_memory
    {
        // Translate semantic ToolPolicy into Pi's exact tool allowlist.
        let mut allow: Vec<&str> = match policy.builtins {
            BuiltinToolAccess::None => Vec::new(),
            BuiltinToolAccess::ReadOnly => vec!["read", "grep", "find", "ls"],
            BuiltinToolAccess::Full if spec.read_only => vec!["read", "grep", "find", "ls"],
            BuiltinToolAccess::Full => vec!["read", "bash", "edit", "write", "grep", "find", "ls"],
        };
        if policy.allow_mcp || !spec.mcp_servers.is_empty() {
            allow.push("mcp__*");
        }
        if policy.allow_memory {
            allow.push("mem_*");
        }
        if policy.allow_user_input {
            allow.push("ask_user*");
        }
        if !allow.is_empty() {
            args.push("--tools".to_string());
            args.push(allow.join(","));
        }
    } else if spec.read_only {
        args.push("--tools".to_string());
        args.push("read,grep,find,ls".to_string());
    }
    if !policy.deny_tools.is_empty() {
        args.push("--exclude-tools".to_string());
        args.push(policy.deny_tools.join(","));
    }
    args.extend(spec.extra_args.iter().cloned());
    args
}

async fn drain_stderr(stderr: ChildStderr, tail: Arc<StdMutex<VecDeque<String>>>) {
    let mut reader = BufReader::new(stderr);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) => break,
            Ok(_) => {
                let line = trim_crlf(&buf);
                let text = String::from_utf8_lossy(line).into_owned();
                if !text.is_empty() {
                    debug!(target: "pi_rpc::stderr", "{text}");
                    if let Ok(mut guard) = tail.lock() {
                        if guard.len() >= MAX_STDERR_LINES {
                            guard.pop_front();
                        }
                        guard.push_back(text);
                    }
                }
            }
            Err(err) => {
                debug!(target: "pi_rpc::stderr", "stderr read error: {err}");
                break;
            }
        }
    }
}

/// Strict LF (`0x0a`) byte-delimited JSONL stdout loop.
/// Never splits on Unicode U+2028/U+2029; strips only a single trailing `\n` and optional `\r`.
async fn read_stdout_loop(
    stdout: ChildStdout,
    pending: Arc<PendingMap>,
    events_tx: broadcast::Sender<AgentStreamEvent>,
    lifecycle_tx: watch::Sender<LifecycleState>,
    stdout_done_tx: oneshot::Sender<()>,
) {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::with_capacity(4096);
    let mut bg_state = BackgroundActivityState::default();

    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) => break,
            Ok(_) => {
                let slice = trim_crlf(&buf);
                if slice.is_empty() {
                    continue;
                }
                let record: Value = match serde_json::from_slice(slice) {
                    Ok(v) => v,
                    Err(err) => {
                        let preview = String::from_utf8_lossy(slice);
                        warn!(target: "pi_rpc::stdout", "invalid JSONL record: {err}; line={preview}");
                        let _ = events_tx.send(AgentStreamEvent::Error {
                            message: format!("malformed RPC JSONL record: {err}"),
                        });
                        continue;
                    }
                };
                dispatch_record(record, &pending, &events_tx, &lifecycle_tx, &mut bg_state);
            }
            Err(err) => {
                warn!(target: "pi_rpc::stdout", "stdout read error: {err}");
                let _ = events_tx.send(AgentStreamEvent::Error {
                    message: format!("RPC stdout read error: {err}"),
                });
                break;
            }
        }
    }

    // Fail any in-flight RPC requests immediately on EOF.
    if let Ok(mut map) = pending.lock() {
        for (_, tx) in map.drain() {
            let _ = tx.send(Err(anyhow!("Pi RPC stdout closed before response arrived")));
        }
    }

    let _ = stdout_done_tx.send(());
}

async fn reap_child(
    mut child: Child,
    kill_rx: oneshot::Receiver<()>,
    stdout_done_rx: oneshot::Receiver<()>,
    events_tx: broadcast::Sender<AgentStreamEvent>,
    lifecycle_tx: watch::Sender<LifecycleState>,
) {
    let status = tokio::select! {
        res = child.wait() => res.ok(),
        _ = kill_rx => {
            let _ = child.kill().await;
            child.wait().await.ok()
        }
    };

    // Wait for stdout reader to finish flushing buffered events before emitting Exited.
    // Bounded so an inherited grandchild FD can never stall Exited indefinitely.
    let _ = timeout(Duration::from_secs(2), stdout_done_rx).await;

    let code = status.and_then(|s| s.code());
    lifecycle_tx.send_modify(|st| {
        st.active_run = false;
        st.exited = true;
        st.exit_code = code;
    });
    let _ = events_tx.send(AgentStreamEvent::Exited { code });
}

fn trim_crlf(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

fn dispatch_record(
    record: Value,
    pending: &PendingMap,
    events_tx: &broadcast::Sender<AgentStreamEvent>,
    lifecycle_tx: &watch::Sender<LifecycleState>,
    bg_state: &mut BackgroundActivityState,
) {
    let Some(record_type) = record.get("type").and_then(Value::as_str) else {
        return;
    };

    if record_type == "response" {
        let resp = RpcResponse {
            command: record
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            success: record
                .get("success")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            data: record.get("data").cloned(),
            error: record
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string),
        };

        if let Some(id) = record.get("id").and_then(Value::as_str) {
            let waiter = pending.lock().ok().and_then(|mut map| map.remove(id));
            if let Some(tx) = waiter {
                let _ = tx.send(Ok(resp));
            } else {
                debug!(target: "pi_rpc", "received response for unknown/expired id `{id}`");
            }
        } else if !resp.success {
            let _ = events_tx.send(AgentStreamEvent::Error {
                message: resp
                    .error
                    .unwrap_or_else(|| format!("RPC error for `{}`", resp.command)),
            });
        }
        return;
    }

    // Update lifecycle state BEFORE broadcasting events so waiters see updated counters.
    match record_type {
        "agent_start" => {
            lifecycle_tx.send_modify(|st| st.active_run = true);
            let _ = events_tx.send(AgentStreamEvent::RunStart);
        }
        "agent_end" => {
            // Intentionally do NOT increment settled_runs or emit TurnSettled:
            // retries, overflow compaction, or queued turns may still follow.
        }
        "agent_settled" => {
            let aborted = record
                .get("aborted")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            lifecycle_tx.send_modify(|st| {
                st.settled_runs = st.settled_runs.saturating_add(1);
                st.last_settled_aborted = aborted;
                st.active_run = false;
            });
            let _ = events_tx.send(AgentStreamEvent::TurnSettled { aborted });
        }
        "extension_ui_request" => {
            if let Some(event) = update_background_activity(&record, bg_state) {
                let _ = events_tx.send(event);
            } else if let Some(event) = map_extension_ui_request(&record) {
                let _ = events_tx.send(event);
            }
        }
        _ => {
            for event in map_pi_event(&record) {
                let _ = events_tx.send(event);
            }
        }
    }
}

fn map_pi_event(record: &Value) -> Vec<AgentStreamEvent> {
    let Some(event_type) = record.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };

    match event_type {
        "message_update" => map_message_update(record),
        "tool_execution_start" => {
            let call_id = record
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let tool_name = record
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let args = record.get("args").cloned().unwrap_or(Value::Null);
            vec![AgentStreamEvent::ToolStart {
                call_id,
                tool_name,
                args,
            }]
        }
        "tool_execution_update" => {
            let call_id = record
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let tool_name = record
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let content = extract_tool_result_text(record.get("partialResult"));
            vec![AgentStreamEvent::ToolUpdate {
                call_id,
                tool_name,
                content,
            }]
        }
        "tool_execution_end" => {
            let call_id = record
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let tool_name = record
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let is_error = record
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let output = extract_tool_result_text(record.get("result"));
            let duration_ms = record.get("durationMs").and_then(Value::as_u64);
            vec![AgentStreamEvent::ToolEnd {
                call_id,
                tool_name,
                is_error,
                output,
                duration_ms,
            }]
        }
        "message_end" => map_message_end(record),
        "compaction_start" => vec![AgentStreamEvent::CompactionStart],
        "compaction_end" => {
            let summary = record
                .get("result")
                .and_then(|r| r.get("summary"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let mut out = vec![AgentStreamEvent::CompactionEnd { summary }];
            if let Some(err_msg) = record.get("errorMessage").and_then(Value::as_str)
                && !err_msg.is_empty()
            {
                out.push(AgentStreamEvent::Error {
                    message: err_msg.to_string(),
                });
            }
            out
        }
        "extension_error" => {
            let message = record
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("extension error")
                .to_string();
            vec![AgentStreamEvent::Error { message }]
        }
        "auto_retry_end" => {
            if record.get("success").and_then(Value::as_bool) == Some(false) {
                let message = record
                    .get("finalError")
                    .and_then(Value::as_str)
                    .unwrap_or("auto-retry failed")
                    .to_string();
                vec![AgentStreamEvent::Error { message }]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

fn map_message_update(record: &Value) -> Vec<AgentStreamEvent> {
    let Some(evt) = record.get("assistantMessageEvent") else {
        return Vec::new();
    };
    let Some(kind) = evt.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };
    match kind {
        "text_delta" => evt
            .get("delta")
            .and_then(Value::as_str)
            .map(|d| AgentStreamEvent::TextDelta {
                delta: d.to_string(),
            })
            .into_iter()
            .collect(),
        "thinking_delta" => evt
            .get("delta")
            .and_then(Value::as_str)
            .map(|d| AgentStreamEvent::ThinkingDelta {
                delta: d.to_string(),
            })
            .into_iter()
            .collect(),
        "error" => {
            let message = evt
                .get("error")
                .and_then(|e| e.get("errorMessage").or(Some(e)))
                .and_then(Value::as_str)
                .or_else(|| evt.get("reason").and_then(Value::as_str))
                .unwrap_or("assistant stream error")
                .to_string();
            vec![AgentStreamEvent::Error { message }]
        }
        _ => Vec::new(),
    }
}

fn map_message_end(record: &Value) -> Vec<AgentStreamEvent> {
    let Some(msg) = record.get("message") else {
        return Vec::new();
    };
    let role_str = msg.get("role").and_then(Value::as_str).unwrap_or_default();
    if role_str == "custom" {
        if msg.get("display").and_then(Value::as_bool) == Some(false) {
            return Vec::new();
        }
        if let Some(custom_type) = msg.get("customType").and_then(Value::as_str)
            && (custom_type.starts_with("gentle-pi.") || custom_type == "vesapa-galaxy.handoff")
        {
            return Vec::new();
        }
    }

    let role = match role_str {
        "user" => ChatRole::User,
        "assistant" => ChatRole::Assistant,
        "custom" | "system" => ChatRole::SystemNotice,
        // toolResult / bashExecution are represented via ToolEnd events.
        _ => return Vec::new(),
    };

    let text = extract_message_text(msg.get("content"));
    if matches!(role_str, "user" | "custom") {
        let trimmed = text.trim();
        if INTERNAL_HARNESS_PREFIXES
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
        {
            return Vec::new();
        }
    }

    let mut out = vec![AgentStreamEvent::MessageEnd { role, text }];

    if role == ChatRole::Assistant
        && msg.get("stopReason").and_then(Value::as_str) == Some("error")
        && let Some(err_msg) = msg.get("errorMessage").and_then(Value::as_str)
        && !err_msg.is_empty()
    {
        out.push(AgentStreamEvent::Error {
            message: err_msg.to_string(),
        });
    }

    out
}

fn update_background_activity(
    record: &Value,
    state: &mut BackgroundActivityState,
) -> Option<AgentStreamEvent> {
    let method = record.get("method").and_then(Value::as_str)?;
    let prev = *state;

    match method {
        "setWidget" => {
            if record.get("widgetKey").and_then(Value::as_str) != Some("gentle-agents") {
                return None;
            }
            state.active_subagents = parse_gentle_agents_widget_active(record.get("widgetLines"))?;
        }
        "setStatus" => {
            let status_key = record.get("statusKey").and_then(Value::as_str)?;
            if !status_key.to_ascii_lowercase().contains("job") {
                return None;
            }
            state.active_jobs =
                parse_active_jobs_count(record.get("statusText").and_then(Value::as_str));
        }
        _ => return None,
    }

    if *state == prev {
        return None;
    }

    let summary = format_background_activity_summary(state.active_subagents, state.active_jobs);
    Some(AgentStreamEvent::BackgroundActivity {
        active_subagents: state.active_subagents,
        active_jobs: state.active_jobs,
        summary,
    })
}

fn parse_gentle_agents_widget_active(widget_lines: Option<&Value>) -> Option<usize> {
    let Some(lines_val) = widget_lines else {
        return Some(0);
    };
    if lines_val.is_null() {
        return Some(0);
    }
    let lines = lines_val.as_array()?;
    if lines.is_empty() {
        return Some(0);
    }
    let Some(first_line) = lines
        .iter()
        .find_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Some(0);
    };

    let doc: Value = serde_json::from_str(first_line).ok()?;
    if doc.get("schema").and_then(Value::as_str) != Some("gentle-agents.activity/v1") {
        return None;
    }

    if let Some(summary) = doc.get("summary").and_then(Value::as_object)
        && (summary.contains_key("running")
            || summary.contains_key("waiting")
            || summary.contains_key("queued"))
    {
        let running = summary.get("running").and_then(Value::as_u64).unwrap_or(0) as usize;
        let waiting = summary.get("waiting").and_then(Value::as_u64).unwrap_or(0) as usize;
        let queued = summary.get("queued").and_then(Value::as_u64).unwrap_or(0) as usize;
        return Some(running.saturating_add(waiting).saturating_add(queued));
    }

    if let Some(tasks) = doc.get("tasks").and_then(Value::as_array) {
        let count = tasks
            .iter()
            .filter(|task| {
                matches!(
                    task.get("summary")
                        .and_then(|s| s.get("status"))
                        .or_else(|| task.get("status"))
                        .and_then(Value::as_str),
                    Some("running" | "waiting" | "queued")
                )
            })
            .count();
        return Some(count);
    }

    Some(0)
}

fn strip_ansi_csi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for seq_ch in chars.by_ref() {
                if ('\u{40}'..='\u{7e}').contains(&seq_ch) {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn parse_active_jobs_count(status_text: Option<&str>) -> usize {
    let Some(raw) = status_text else {
        return 0;
    };
    let cleaned = strip_ansi_csi(raw);
    let text = cleaned.trim();
    if text.is_empty() {
        return 0;
    }

    let mut has_digits = false;
    let mut current: Option<usize> = None;
    for ch in text.chars() {
        if let Some(d) = ch.to_digit(10) {
            has_digits = true;
            current = Some(
                current
                    .unwrap_or(0)
                    .saturating_mul(10)
                    .saturating_add(d as usize),
            );
        } else if let Some(val) = current.take()
            && val > 0
        {
            return val;
        }
    }
    if let Some(val) = current
        && val > 0
    {
        return val;
    }
    if has_digits { 0 } else { 1 }
}

fn format_background_activity_summary(
    active_subagents: usize,
    active_jobs: usize,
) -> Option<String> {
    let subagent_word = |n: usize| if n == 1 { "subagent" } else { "subagents" };
    let job_word = |n: usize| if n == 1 { "job" } else { "jobs" };
    match (active_subagents, active_jobs) {
        (0, 0) => None,
        (s, 0) => Some(format!("Waiting on {s} {}", subagent_word(s))),
        (0, j) => Some(format!("Waiting on {j} {}", job_word(j))),
        (s, j) => Some(format!(
            "Waiting on {s} {} and {j} {}",
            subagent_word(s),
            job_word(j)
        )),
    }
}

fn map_extension_ui_request(record: &Value) -> Option<AgentStreamEvent> {
    let request_id = record.get("id").and_then(Value::as_str)?.to_string();
    let method = record.get("method").and_then(Value::as_str)?;

    let (input_kind, prompt, options) = match method {
        "confirm" => {
            let title = record.get("title").and_then(Value::as_str).unwrap_or("");
            let message = record.get("message").and_then(Value::as_str).unwrap_or("");
            let prompt = match (title.is_empty(), message.is_empty()) {
                (false, false) => format!("{title}: {message}"),
                (false, true) => title.to_string(),
                (true, false) => message.to_string(),
                (true, true) => "Confirm action?".to_string(),
            };
            (PendingInputKind::Confirm, prompt, None)
        }
        "select" => {
            let prompt = record
                .get("title")
                .or_else(|| record.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("Select an option")
                .to_string();
            let options = record.get("options").and_then(Value::as_array).map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            });
            (PendingInputKind::Select, prompt, options)
        }
        "input" | "editor" => {
            let prompt = record
                .get("title")
                .or_else(|| record.get("message"))
                .or_else(|| record.get("placeholder"))
                .and_then(Value::as_str)
                .unwrap_or("Enter input")
                .to_string();
            (PendingInputKind::Input, prompt, None)
        }
        // Fire-and-forget methods (notify, setStatus, setWidget, setTitle, set_editor_text)
        // do not expect an extension_ui_response.
        _ => return None,
    };

    Some(AgentStreamEvent::NeedsInput {
        request_id,
        input_kind,
        prompt,
        options,
    })
}

fn extract_message_text(content: Option<&Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    if let Some(blocks) = content.as_array() {
        let mut out = String::new();
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("text")
                && let Some(text) = block.get("text").and_then(Value::as_str)
            {
                out.push_str(text);
            }
        }
        return out;
    }
    String::new()
}

fn extract_tool_result_text(result: Option<&Value>) -> String {
    let Some(result) = result else {
        return String::new();
    };
    if let Some(s) = result.as_str() {
        return s.to_string();
    }
    if let Some(content) = result.get("content") {
        let extracted = extract_message_text(Some(content));
        if !extracted.is_empty() {
            return extracted;
        }
    }
    if result.is_null() {
        String::new()
    } else {
        result.to_string()
    }
}

fn parse_model_name(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => Some(s.clone()),
        Value::Object(obj) => {
            let id = obj.get("id").and_then(Value::as_str);
            let provider = obj.get("provider").and_then(Value::as_str);
            match (provider, id) {
                (Some(p), Some(i)) if !p.is_empty() => Some(format!("{p}/{i}")),
                (_, Some(i)) => Some(i.to_string()),
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_context_usage(
    data: &Value,
    model: Option<String>,
    thinking_level: Option<String>,
    cached_context_window: u64,
) -> Option<ContextUsage> {
    let totals = parse_usage_totals(data);
    match data.get("contextUsage") {
        None | Some(Value::Null) => {
            if model.is_some() && cached_context_window > 0 {
                Some(ContextUsage {
                    tokens: None,
                    context_window: cached_context_window,
                    percent: None,
                    model,
                    thinking_level,
                    totals,
                })
            } else {
                None
            }
        }
        Some(usage) => {
            let context_window = usage.get("contextWindow").and_then(Value::as_u64)?;
            if context_window == 0 {
                return None;
            }
            let tokens = usage.get("tokens").and_then(Value::as_u64);
            let percent = usage
                .get("percent")
                .and_then(Value::as_f64)
                .or_else(|| tokens.map(|t| (t as f64 / context_window as f64) * 100.0));
            Some(ContextUsage {
                tokens,
                context_window,
                percent,
                model,
                thinking_level,
                totals,
            })
        }
    }
}

fn parse_usage_totals(data: &Value) -> Option<UsageTotals> {
    let tokens = data.get("tokens")?.as_object()?;
    let input_tokens = tokens.get("input").and_then(Value::as_u64).unwrap_or(0);
    let output_tokens = tokens.get("output").and_then(Value::as_u64).unwrap_or(0);
    let cache_read_tokens = tokens.get("cacheRead").and_then(Value::as_u64).unwrap_or(0);
    let cache_write_tokens = tokens
        .get("cacheWrite")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cost_usd = data
        .get("cost")
        .and_then(|c| {
            c.as_f64()
                .or_else(|| c.get("total").and_then(Value::as_f64))
        })
        .unwrap_or(0.0);
    let turns = data
        .get("assistantMessages")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(UsageTotals {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        cost_usd,
        turns,
    })
}

fn default_thinking_levels() -> Vec<String> {
    vec![
        "off".to_string(),
        "minimal".to_string(),
        "low".to_string(),
        "medium".to_string(),
        "high".to_string(),
        "xhigh".to_string(),
        "max".to_string(),
    ]
}

fn parse_model_thinking_levels(item: &Value, supports_thinking: bool) -> Vec<String> {
    if !supports_thinking {
        return Vec::new();
    }
    if let Some(map) = item.get("thinkingLevelMap").and_then(Value::as_object)
        && !map.is_empty()
    {
        let ordered = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
        let mut levels: Vec<String> = ordered
            .iter()
            .filter(|k| map.contains_key(**k) || matches!(**k, "low" | "medium" | "high"))
            .map(|k| (*k).to_string())
            .collect();
        for k in map.keys() {
            if !levels.iter().any(|l| l == k) {
                levels.push(k.clone());
            }
        }
        return levels;
    }
    default_thinking_levels()
}

fn parse_rpc_available_models(data: &Value) -> Vec<ModelInfo> {
    let Some(models) = data.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(models.len());
    for item in models {
        let Some(model_id) = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let provider = item
            .get("provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let canonical = if provider.is_empty() {
            model_id.to_string()
        } else {
            format!("{provider}/{model_id}")
        };
        let display_name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != model_id)
            .map(str::to_string);
        let context_window = item.get("contextWindow").and_then(Value::as_u64);
        let max_output_tokens = item.get("maxTokens").and_then(Value::as_u64);
        let supports_thinking = item
            .get("reasoning")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let supports_images = item
            .get("input")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("image")));
        let thinking_levels = parse_model_thinking_levels(item, supports_thinking);
        out.push(ModelInfo {
            id: canonical,
            provider: provider.to_string(),
            model_id: model_id.to_string(),
            display_name,
            context_window,
            max_output_tokens,
            supports_thinking,
            supports_images,
            thinking_levels,
        });
    }
    out
}

/// Parses the whitespace-column table produced by `gentle-shell -- --list-models`.
pub fn parse_list_models_table(stdout: &str) -> Vec<ModelInfo> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 6 {
            continue;
        }
        if cols[0].eq_ignore_ascii_case("provider") && cols[1].eq_ignore_ascii_case("model") {
            continue;
        }
        let is_bool_token = |s: &str| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "yes" | "no" | "true" | "false"
            )
        };
        if !is_bool_token(cols[4]) || !is_bool_token(cols[5]) {
            continue;
        }
        let provider = cols[0];
        let model_id = cols[1];
        let context_window = parse_compact_token_count(cols[2]);
        let max_output_tokens = parse_compact_token_count(cols[3]);
        let supports_thinking =
            cols[4].eq_ignore_ascii_case("yes") || cols[4].eq_ignore_ascii_case("true");
        let supports_images =
            cols[5].eq_ignore_ascii_case("yes") || cols[5].eq_ignore_ascii_case("true");
        let thinking_levels = if supports_thinking {
            default_thinking_levels()
        } else {
            Vec::new()
        };
        out.push(ModelInfo {
            id: format!("{provider}/{model_id}"),
            provider: provider.to_string(),
            model_id: model_id.to_string(),
            display_name: None,
            context_window,
            max_output_tokens,
            supports_thinking,
            supports_images,
            thinking_levels,
        });
    }
    out
}

fn parse_compact_token_count(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() || s == "-" || s == "—" {
        return None;
    }
    let last = s.chars().last()?;
    let (num_part, mult) = match last.to_ascii_uppercase() {
        'K' => (&s[..s.len() - 1], 1_000.0),
        'M' => (&s[..s.len() - 1], 1_000_000.0),
        _ => (s, 1.0),
    };
    let val: f64 = num_part.parse().ok()?;
    if val.is_finite() && val >= 0.0 {
        Some((val * mult).round() as u64)
    } else {
        None
    }
}

fn parse_session_state(data: &Value) -> SessionState {
    let model = data.get("model").and_then(parse_model_name);
    let thinking_level = data
        .get("thinkingLevel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    SessionState {
        session_id: data
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string),
        session_file: data
            .get("sessionFile")
            .and_then(Value::as_str)
            .map(str::to_string),
        is_streaming: data
            .get("isStreaming")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_compacting: data
            .get("isCompacting")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        model,
        thinking_level,
    }
}
