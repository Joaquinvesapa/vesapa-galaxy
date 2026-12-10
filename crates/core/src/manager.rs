//! Central orchestrator manager coordinating the continuous chat session,
//! isolated worker lifecycles, concise progress summaries, and dual input routing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use chrono::Utc;
use orchestrator_protocol::{
    AgentStreamEvent, ChatMessage, ChatRole, ChatSessionRecord, ContextUsage, DeliveryMode,
    ImageAttachment, InputResponse, PendingInputKind, PendingInputRecord, PendingInputStatus,
    ProfileSummary, ServerMessage, WorkerEventKind, WorkerEventRecord, WorkerRecord, WorkerStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tracing::{debug, warn};
use uuid::Uuid;

use crate::profiles::ProfileRegistry;
use crate::rotation::{RotationLimits, SessionRotator};
use crate::runtime::{AgentRuntime, AgentSession, McpServerConfig, PromptDisposition, SpawnSpec};
use crate::store::StateStore;

const SUMMARY_MAX_CHARS: usize = 240;
const SUMMARY_MAX_LINES: usize = 3;
const NOTICE_MAX_CHARS: usize = 280;
const BROADCAST_CAPACITY: usize = 512;

/// Default quiet period after background subagents/jobs drop to zero before
/// finalizing a worker's turn as `Idle`.
pub const DEFAULT_BACKGROUND_IDLE_DEBOUNCE: Duration = Duration::from_millis(2500);

/// Configuration for [`OrchestratorManager`].
#[derive(Debug, Clone)]
pub struct OrchestratorConfig {
    pub data_dir: PathBuf,
    pub default_runtime: String,
    pub central_cwd: Option<PathBuf>,
    pub central_system_prompt: String,
    pub central_mcp_servers: Vec<McpServerConfig>,
    pub rotation_limits: RotationLimits,
}

/// Request payload for spawning a new isolated worker from a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnWorkerRequest {
    pub profile: String,
    pub task: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
}

/// Open `NeedsInput` request emitted by the central orchestrator chat session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CentralPendingInput {
    pub request_id: String,
    pub kind: PendingInputKind,
    pub prompt: String,
    pub options: Option<Vec<String>>,
}

/// Structured status snapshot returned by `agent_status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerStatusSnapshot {
    pub worker: WorkerRecord,
    pub open_inputs: Vec<PendingInputRecord>,
    pub recent_events: Vec<WorkerEventRecord>,
}

#[derive(Debug, Clone, Default)]
struct WorkerRuntimeActivity {
    turn_active: bool,
    active_subagents: usize,
    active_jobs: usize,
    idle_debounce_gen: u64,
    last_assistant_summary: Option<String>,
}

/// Coordinates the central orchestrator chat and all isolated worker sessions.
pub struct OrchestratorManager {
    store: StateStore,
    profiles: ProfileRegistry,
    runtimes: HashMap<String, Arc<dyn AgentRuntime>>,
    config: OrchestratorConfig,
    background_idle_debounce: RwLock<Duration>,
    rotator: SessionRotator,
    central_session: AsyncMutex<Option<Arc<dyn AgentSession>>>,
    central_session_id: RwLock<String>,
    central_busy: AtomicBool,
    central_pending_inputs: RwLock<HashMap<String, CentralPendingInput>>,
    central_context_usage: RwLock<Option<ContextUsage>>,
    shutting_down: AtomicBool,
    live_workers: RwLock<HashMap<String, Arc<dyn AgentSession>>>,
    worker_activity: RwLock<HashMap<String, WorkerRuntimeActivity>>,
    worker_context_usage: RwLock<HashMap<String, ContextUsage>>,
    events_tx: broadcast::Sender<ServerMessage>,
}

impl OrchestratorManager {
    /// Creates a new manager, reconciles any orphaned live workers left from a
    /// previous daemon run, and ensures an active central chat session row exists in SQLite.
    pub fn new(
        store: StateStore,
        profiles: ProfileRegistry,
        runtimes: HashMap<String, Arc<dyn AgentRuntime>>,
        config: OrchestratorConfig,
    ) -> Result<Arc<Self>> {
        let reconciled = store.reconcile_orphaned_workers("daemon restarted")?;
        if !reconciled.is_empty() {
            debug!(
                count = reconciled.len(),
                "reconciled orphaned workers on manager startup"
            );
        }
        let active_session = store.ensure_active_chat_session(&config.default_runtime)?;
        let (events_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let rotator = SessionRotator::new(config.rotation_limits);

        Ok(Arc::new(Self {
            store,
            profiles,
            runtimes,
            config,
            background_idle_debounce: RwLock::new(DEFAULT_BACKGROUND_IDLE_DEBOUNCE),
            rotator,
            central_session: AsyncMutex::new(None),
            central_session_id: RwLock::new(active_session.id),
            central_busy: AtomicBool::new(false),
            central_pending_inputs: RwLock::new(HashMap::new()),
            central_context_usage: RwLock::new(None),
            shutting_down: AtomicBool::new(false),
            live_workers: RwLock::new(HashMap::new()),
            worker_activity: RwLock::new(HashMap::new()),
            worker_context_usage: RwLock::new(HashMap::new()),
            events_tx,
        }))
    }

    /// Overrides the quiet debounce period between `BackgroundActivity(0, 0)` and
    /// transitioning a worker to `Idle`.
    pub fn set_background_idle_debounce(&self, debounce: Duration) {
        *self
            .background_idle_debounce
            .write()
            .expect("background_idle_debounce lock") = debounce;
    }

    /// Returns the configured background-to-idle debounce duration.
    pub fn background_idle_debounce(&self) -> Duration {
        *self
            .background_idle_debounce
            .read()
            .expect("background_idle_debounce lock")
    }

    /// Subscribe to real-time [`ServerMessage`] updates broadcast by the manager.
    pub fn subscribe(&self) -> broadcast::Receiver<ServerMessage> {
        self.events_tx.subscribe()
    }

    pub fn list_profiles(&self) -> Vec<ProfileSummary> {
        self.profiles.summaries()
    }

    pub fn active_chat_session_id(&self) -> String {
        self.central_session_id
            .read()
            .expect("central_session_id lock")
            .clone()
    }

    pub fn central_context_usage(&self) -> Option<ContextUsage> {
        self.central_context_usage
            .read()
            .expect("central_context_usage lock")
            .clone()
    }

    pub fn worker_context_usage(&self, worker_id: &str) -> Option<ContextUsage> {
        self.worker_context_usage
            .read()
            .expect("worker_context_usage lock")
            .get(worker_id)
            .cloned()
    }

    pub fn all_worker_context_usage(&self) -> Vec<(String, ContextUsage)> {
        let mut items: Vec<(String, ContextUsage)> = self
            .worker_context_usage
            .read()
            .expect("worker_context_usage lock")
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        items
    }

    /// Lists open `NeedsInput` requests currently waiting on the central chat session.
    pub fn list_central_pending_inputs(&self) -> Vec<CentralPendingInput> {
        let mut items: Vec<CentralPendingInput> = self
            .central_pending_inputs
            .read()
            .expect("central_pending_inputs lock")
            .values()
            .cloned()
            .collect();
        items.sort_by(|a, b| a.request_id.cmp(&b.request_id));
        items
    }

    /// Returns `(active_session_id, messages, has_more, next_cursor)` across rotated sessions.
    pub fn chat_history(
        &self,
        cursor: Option<i64>,
        limit: usize,
    ) -> Result<(String, Vec<ChatMessage>, bool, Option<i64>)> {
        let session_id = self.active_chat_session_id();
        let (messages, has_more, next_cursor) = self.store.list_chat_messages(cursor, limit)?;
        Ok((session_id, messages, has_more, next_cursor))
    }

    /// Sends a user message to the central orchestrator chat, lazily starting its runtime.
    pub async fn send_chat(
        self: &Arc<Self>,
        text: &str,
        images: &[ImageAttachment],
        mode: DeliveryMode,
    ) -> Result<PromptDisposition> {
        if images.is_empty() && text.trim() == "/new" {
            self.new_chat_session().await?;
            return Ok(PromptDisposition::Handled);
        }
        let session = self.ensure_central_session().await?;
        let session_id = self.active_chat_session_id();

        let content = if images.is_empty() {
            json!({ "text": text })
        } else {
            json!({ "text": text, "image_count": images.len() })
        };
        self.store
            .append_chat_message(&session_id, ChatRole::User, &content)?;

        self.central_busy.store(true, Ordering::SeqCst);
        let res = session.send(text, images, mode).await;
        if let Err(err) = res {
            self.central_busy.store(false, Ordering::SeqCst);
            return Err(err);
        }
        let disposition = res.unwrap();
        if disposition == PromptDisposition::Handled {
            self.central_busy.store(false, Ordering::SeqCst);
        }
        Ok(disposition)
    }

    /// Starts a fresh central chat session with clean model context.
    pub async fn new_chat_session(self: &Arc<Self>) -> Result<ChatSessionRecord> {
        let old_session_ref = self
            .store
            .get_active_chat_session()?
            .and_then(|s| s.session_ref);

        let live = self.central_session.lock().await.clone();
        let new_session_ref = match live.as_ref() {
            Some(session) => {
                let fresh = session
                    .new_session(old_session_ref.as_deref().map(Path::new))
                    .await?;
                fresh.session_file
            }
            None => None,
        };
        self.central_busy.store(false, Ordering::SeqCst);
        self.clear_central_pending_inputs();
        *self
            .central_context_usage
            .write()
            .expect("central_context_usage lock") = None;
        self.broadcast(ServerMessage::ChatContextUsage { usage: None });

        let new_id = Uuid::new_v4().to_string();
        let record = self.store.rotate_chat_session(
            &new_id,
            &self.config.default_runtime,
            new_session_ref.as_deref(),
            None,
        )?;
        *self
            .central_session_id
            .write()
            .expect("central_session_id lock") = record.id.clone();

        let notice = self.store.append_chat_message(
            &record.id,
            ChatRole::SystemNotice,
            &json!({ "text": "Nueva sesión iniciada. El contexto del modelo está limpio." }),
        )?;
        let (older, _, _) = self.store.list_chat_messages(Some(notice.id), 1)?;
        let has_more = !older.is_empty();
        let next_cursor = has_more.then_some(notice.id);
        self.broadcast(ServerMessage::ChatSnapshot {
            session_id: record.id.clone(),
            messages: vec![notice],
            has_more,
            next_cursor,
        });
        if let Some(session) = live {
            self.refresh_central_context_usage(session);
        }
        Ok(record)
    }

    /// Aborts any active turn in the central orchestrator chat.
    pub async fn abort_chat(&self) -> Result<()> {
        let maybe_session = self.central_session.lock().await.clone();
        if let Some(session) = maybe_session {
            session.abort().await?;
        }
        self.central_busy.store(false, Ordering::SeqCst);
        self.clear_central_pending_inputs();
        Ok(())
    }

    /// Answers or cancels an open `NeedsInput` request for the central chat session.
    pub async fn respond_chat_input(
        &self,
        request_id: &str,
        response: InputResponse,
    ) -> Result<PendingInputStatus> {
        let exists = self
            .central_pending_inputs
            .read()
            .expect("central_pending_inputs lock")
            .contains_key(request_id);
        if !exists {
            return Err(anyhow!("central pending input '{request_id}' not found"));
        }

        let session = self
            .central_session
            .lock()
            .await
            .clone()
            .ok_or_else(|| anyhow!("central chat session is not currently running"))?;

        session
            .respond_ui_request(request_id, response.clone())
            .await?;

        self.central_pending_inputs
            .write()
            .expect("central_pending_inputs lock")
            .remove(request_id);

        let status = if matches!(response, InputResponse::Cancelled) {
            PendingInputStatus::Cancelled
        } else {
            PendingInputStatus::Answered
        };
        self.broadcast(ServerMessage::ChatInputResolved {
            request_id: request_id.to_string(),
            status,
        });
        Ok(status)
    }

    /// Spawns a new isolated worker from a profile and dispatches its initial task.
    pub async fn spawn_worker(
        self: &Arc<Self>,
        req: SpawnWorkerRequest,
    ) -> Result<WorkerRecord> {
        let profile = self
            .profiles
            .get(&req.profile)
            .ok_or_else(|| anyhow!("unknown worker profile '{}'", req.profile))?
            .clone();

        let runtime_id = req.runtime.unwrap_or_else(|| profile.runtime.clone());
        let runtime = self
            .runtimes
            .get(&runtime_id)
            .cloned()
            .ok_or_else(|| anyhow!("unknown agent runtime '{runtime_id}'"))?;

        let worker_id = Uuid::new_v4().to_string();
        let label = req
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| default_worker_label(&profile.name, &req.task));

        let model = req.model.or_else(|| profile.model.clone());
        let now = Utc::now().timestamp_millis();
        let initial_record = WorkerRecord {
            id: worker_id.clone(),
            label,
            profile_id: profile.id.clone(),
            runtime: runtime_id.clone(),
            model: model.clone(),
            cwd: req.cwd.clone(),
            status: WorkerStatus::Starting,
            session_ref: None,
            latest_summary: "Starting worker...".to_string(),
            created_at: now,
            updated_at: now,
        };
        self.store.insert_worker(&initial_record)?;
        self.broadcast(ServerMessage::WorkerUpdated {
            worker: initial_record.clone(),
        });

        let session_dir = self.config.data_dir.join("workers").join(&worker_id).join("sessions");
        std::fs::create_dir_all(&session_dir).with_context(|| {
            format!(
                "failed to create worker session dir '{}'",
                session_dir.display()
            )
        })?;

        let mut env = HashMap::new();
        env.insert("GENTLE_SHELL_INTERACTIVE_HOST".to_string(), "1".to_string());

        let spec = SpawnSpec {
            runtime_id: runtime_id.clone(),
            cwd: req.cwd.as_ref().map(PathBuf::from),
            session_dir: Some(session_dir),
            append_system_prompt: vec![profile.instructions.clone()],
            model,
            thinking: profile.thinking.clone(),
            read_only: profile.isolation.read_only,
            load_context_files: profile.isolation.load_context_files,
            env,
            ..SpawnSpec::default()
        };

        let session = match runtime.spawn(spec).await {
            Ok(session) => session,
            Err(err) => {
                let summary = summarize_concisely(&format!("Spawn failed: {err}"));
                let failed = self.store.update_worker_status_and_summary(
                    &worker_id,
                    WorkerStatus::Failed,
                    Some(&summary),
                )?;
                self.broadcast(ServerMessage::WorkerUpdated {
                    worker: failed.clone(),
                });
                self.emit_central_notice(
                    &worker_id,
                    format!(
                        "✗ Worker '{}' ({}) falló al iniciar: {}",
                        failed.label, failed.profile_id, summary
                    ),
                );
                self.wake_central_for_worker(&failed, "failed to start");
                return Err(err);
            }
        };

        if let Ok(state) = session.get_state().await
            && let Some(session_file) = state.session_file.as_deref() {
                let _ = self
                    .store
                    .update_worker_session_ref(&worker_id, Some(session_file));
            }

        {
            let mut map = self.live_workers.write().expect("live_workers lock");
            map.insert(worker_id.clone(), Arc::clone(&session));
        }

        self.spawn_worker_event_pump(worker_id.clone(), Arc::clone(&session));

        let prompt = build_worker_prompt(&req.task, req.context.as_deref());
        let _ = self.store.append_worker_event(
            &worker_id,
            WorkerEventKind::Message,
            &json!({ "role": "user", "text": prompt }),
        );
        self.broadcast(ServerMessage::WorkerEvent {
            worker_id: worker_id.clone(),
            event: AgentStreamEvent::MessageEnd {
                role: ChatRole::User,
                text: prompt.clone(),
            },
        });

        let running = self.store.update_worker_status_and_summary(
            &worker_id,
            WorkerStatus::Running,
            Some(&summarize_concisely(&format!("Working on: {}", req.task))),
        )?;
        self.broadcast(ServerMessage::WorkerUpdated {
            worker: running.clone(),
        });

        if let Err(err) = session.send(&prompt, &[], DeliveryMode::Default).await {
            let summary = summarize_concisely(&format!("Failed to start task: {err}"));
            let failed = self.store.update_worker_status_and_summary(
                &worker_id,
                WorkerStatus::Failed,
                Some(&summary),
            )?;
            self.broadcast(ServerMessage::WorkerUpdated {
                worker: failed.clone(),
            });
            self.emit_central_notice(
                &worker_id,
                format!(
                    "✗ Worker '{}' ({}) falló al iniciar: {}",
                    failed.label, failed.profile_id, summary
                ),
            );
            self.wake_central_for_worker(&failed, "failed to start");
            return Err(err);
        }

        self.refresh_worker_context_usage(worker_id, session);
        Ok(running)
    }

    /// Lists all workers and currently open pending inputs from SQLite.
    pub fn list_workers(&self) -> Result<(Vec<WorkerRecord>, Vec<PendingInputRecord>)> {
        let workers = self.store.list_workers()?;
        let pending_inputs = self.store.list_open_pending_inputs(None)?;
        Ok((workers, pending_inputs))
    }

    /// Returns structured status, open inputs, and bounded recent events for one worker.
    pub fn get_worker_status(
        &self,
        worker_id: &str,
        recent_events_limit: usize,
    ) -> Result<WorkerStatusSnapshot> {
        let worker = self
            .store
            .get_worker(worker_id)?
            .ok_or_else(|| anyhow!("worker '{worker_id}' not found"))?;
        let open_inputs = self.store.list_open_pending_inputs(Some(worker_id))?;
        let recent_events = self
            .store
            .list_worker_events(worker_id, Some(recent_events_limit))?;
        Ok(WorkerStatusSnapshot {
            worker,
            open_inputs,
            recent_events,
        })
    }

    /// Lists normalized events for a worker (ordered ascending by `seq`).
    pub fn list_worker_events(
        &self,
        worker_id: &str,
        limit: Option<usize>,
    ) -> Result<Vec<WorkerEventRecord>> {
        if self.store.get_worker(worker_id)?.is_none() {
            return Err(anyhow!("worker '{worker_id}' not found"));
        }
        Ok(self.store.list_worker_events(worker_id, limit)?)
    }

    /// Resumes a stopped, completed, or failed worker onto its saved session file.
    ///
    /// Idempotent: if the worker already has a live session, returns its current record.
    pub async fn resume_worker(self: &Arc<Self>, worker_id: &str) -> Result<WorkerRecord> {
        let worker = self
            .store
            .get_worker(worker_id)?
            .ok_or_else(|| anyhow!("worker '{worker_id}' not found"))?;

        if self
            .live_workers
            .read()
            .expect("live_workers lock")
            .contains_key(worker_id)
        {
            return Ok(worker);
        }

        let profile = self
            .profiles
            .get(&worker.profile_id)
            .or_else(|| self.profiles.get("general"))
            .ok_or_else(|| anyhow!("unknown worker profile '{}'", worker.profile_id))?
            .clone();

        let runtime = self
            .runtimes
            .get(&worker.runtime)
            .cloned()
            .ok_or_else(|| anyhow!("unknown agent runtime '{}'", worker.runtime))?;

        let session_dir = self
            .config
            .data_dir
            .join("workers")
            .join(worker_id)
            .join("sessions");
        std::fs::create_dir_all(&session_dir).with_context(|| {
            format!(
                "failed to create worker session dir '{}'",
                session_dir.display()
            )
        })?;

        let session_file = worker
            .session_ref
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.exists());

        let mut env = HashMap::new();
        env.insert("GENTLE_SHELL_INTERACTIVE_HOST".to_string(), "1".to_string());

        let spec = SpawnSpec {
            runtime_id: worker.runtime.clone(),
            cwd: worker.cwd.as_ref().map(PathBuf::from),
            session_dir: Some(session_dir),
            session_file,
            append_system_prompt: vec![profile.instructions.clone()],
            model: worker.model.clone().or_else(|| profile.model.clone()),
            thinking: profile.thinking.clone(),
            read_only: profile.isolation.read_only,
            load_context_files: profile.isolation.load_context_files,
            env,
            ..SpawnSpec::default()
        };

        let session = runtime.spawn(spec).await?;
        if let Ok(state) = session.get_state().await
            && let Some(session_file) = state.session_file.as_deref()
        {
            let _ = self
                .store
                .update_worker_session_ref(worker_id, Some(session_file));
        }

        let already_live = {
            let mut map = self.live_workers.write().expect("live_workers lock");
            if map.contains_key(worker_id) {
                true
            } else {
                map.insert(worker_id.to_string(), Arc::clone(&session));
                false
            }
        };
        if already_live {
            let _ = session.shutdown().await;
            return self
                .store
                .get_worker(worker_id)?
                .ok_or_else(|| anyhow!("worker '{worker_id}' not found"));
        }

        {
            let mut activity = self.worker_activity.write().expect("worker_activity lock");
            activity.insert(
                worker_id.to_string(),
                WorkerRuntimeActivity {
                    turn_active: false,
                    ..WorkerRuntimeActivity::default()
                },
            );
        }

        self.spawn_worker_event_pump(worker_id.to_string(), Arc::clone(&session));

        let _ = self.store.append_worker_event(
            worker_id,
            WorkerEventKind::State,
            &json!({ "event": "resumed" }),
        );

        let summary = if worker.latest_summary.trim().is_empty() {
            "Sesión retomada.".to_string()
        } else {
            worker.latest_summary
        };
        let updated = self.store.update_worker_status_and_summary(
            worker_id,
            WorkerStatus::Idle,
            Some(&summary),
        )?;
        self.broadcast(ServerMessage::WorkerUpdated {
            worker: updated.clone(),
        });
        self.refresh_worker_context_usage(worker_id.to_string(), session);
        Ok(updated)
    }

    /// Sends a follow-up or steering message directly to a worker session, automatically
    /// resuming a stopped, completed, or failed worker onto its saved session first.
    pub async fn send_worker_message(
        self: &Arc<Self>,
        worker_id: &str,
        text: &str,
        images: &[ImageAttachment],
        mode: DeliveryMode,
    ) -> Result<PromptDisposition> {
        let session = match self.get_live_worker(worker_id) {
            Ok(session) => session,
            Err(_) => {
                if self.store.get_worker(worker_id)?.is_none() {
                    return Err(anyhow!("worker '{worker_id}' not found"));
                }
                self.resume_worker(worker_id).await?;
                self.get_live_worker(worker_id)?
            }
        };
        {
            let mut map = self.worker_activity.write().expect("worker_activity lock");
            let entry = map.entry(worker_id.to_string()).or_default();
            entry.idle_debounce_gen = entry.idle_debounce_gen.wrapping_add(1);
        }
        let payload = if images.is_empty() {
            json!({ "role": "user", "text": text })
        } else {
            json!({ "role": "user", "text": text, "image_count": images.len() })
        };
        let _ = self
            .store
            .append_worker_event(worker_id, WorkerEventKind::Message, &payload);
        self.broadcast(ServerMessage::WorkerEvent {
            worker_id: worker_id.to_string(),
            event: AgentStreamEvent::MessageEnd {
                role: ChatRole::User,
                text: text.to_string(),
            },
        });
        let disposition = session.send(text, images, mode).await?;
        if disposition != PromptDisposition::Handled
            && let Ok(updated) =
                self.store
                    .update_worker_status_and_summary(worker_id, WorkerStatus::Running, None)
        {
            self.broadcast(ServerMessage::WorkerUpdated { worker: updated });
        }
        Ok(disposition)
    }

    /// Answers or cancels an open `NeedsInput` request for a worker.
    pub async fn respond_worker_input(
        &self,
        worker_id: &str,
        request_id: &str,
        response: InputResponse,
    ) -> Result<PendingInputRecord> {
        let pending = self
            .store
            .get_pending_input(request_id)?
            .ok_or_else(|| anyhow!("pending input '{request_id}' not found"))?;
        if pending.worker_id != worker_id {
            return Err(anyhow!(
                "pending input '{request_id}' does not belong to worker '{worker_id}'"
            ));
        }

        let session = self.get_live_worker(worker_id)?;
        session
            .respond_ui_request(request_id, response.clone())
            .await?;

        let status = match response {
            InputResponse::Cancelled => PendingInputStatus::Cancelled,
            _ => PendingInputStatus::Answered,
        };
        let answer_val = serde_json::to_value(&response)?;
        let resolved = self
            .store
            .resolve_pending_input(request_id, status, Some(&answer_val))?;

        let _ = self.store.append_worker_event(
            worker_id,
            WorkerEventKind::InputResponse,
            &json!({
                "request_id": request_id,
                "status": status.as_str(),
                "response": answer_val,
            }),
        );

        self.broadcast(ServerMessage::WorkerInputResolved {
            worker_id: worker_id.to_string(),
            request_id: request_id.to_string(),
            status,
        });

        let remaining = self.store.list_open_pending_inputs(Some(worker_id))?;
        if remaining.is_empty()
            && let Ok(updated) = self.store.update_worker_status_and_summary(
                worker_id,
                WorkerStatus::Running,
                Some("Input received; resuming."),
            ) {
                self.broadcast(ServerMessage::WorkerUpdated { worker: updated });
            }

        Ok(resolved)
    }

    /// Aborts the current turn of a live worker without terminating its session.
    pub async fn abort_worker(&self, worker_id: &str) -> Result<()> {
        let session = self.get_live_worker(worker_id)?;
        session.abort().await
    }

    /// Gracefully stops a worker, cancelling any open pending inputs.
    pub async fn stop_worker(&self, worker_id: &str) -> Result<WorkerRecord> {
        let existing = self
            .store
            .get_worker(worker_id)?
            .ok_or_else(|| anyhow!("worker '{worker_id}' not found"))?;

        self.cancel_open_pending_inputs(worker_id)?;

        let live = {
            let mut map = self.live_workers.write().expect("live_workers lock");
            map.remove(worker_id)
        };
        self.worker_activity
            .write()
            .expect("worker_activity lock")
            .remove(worker_id);
        if let Some(session) = live {
            let _ = session.shutdown().await;
        }

        let summary = if existing.latest_summary.is_empty() {
            "Stopped by user.".to_string()
        } else {
            existing.latest_summary
        };
        let stopped = self.store.update_worker_status_and_summary(
            worker_id,
            WorkerStatus::Stopped,
            Some(&summary),
        )?;
        self.broadcast(ServerMessage::WorkerUpdated {
            worker: stopped.clone(),
        });
        Ok(stopped)
    }

    /// Permanently removes a finished (terminal) worker and broadcasts `worker.dismissed`.
    pub fn dismiss_worker(&self, worker_id: &str) -> Result<()> {
        let worker = self
            .store
            .get_worker(worker_id)?
            .ok_or_else(|| anyhow!("worker '{worker_id}' not found"))?;
        if !worker.status.is_terminal() {
            return Err(anyhow!(
                "cannot dismiss active worker '{worker_id}'; stop it first"
            ));
        }

        self.live_workers
            .write()
            .expect("live_workers lock")
            .remove(worker_id);
        self.worker_activity
            .write()
            .expect("worker_activity lock")
            .remove(worker_id);
        self.worker_context_usage
            .write()
            .expect("worker_context_usage lock")
            .remove(worker_id);

        self.store.delete_worker(worker_id)?;
        self.broadcast(ServerMessage::WorkerDismissed {
            worker_id: worker_id.to_string(),
        });
        Ok(())
    }

    /// Gracefully shuts down the central session and every live worker.
    pub async fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);

        let workers: Vec<(String, Arc<dyn AgentSession>)> = {
            let mut map = self.live_workers.write().expect("live_workers lock");
            map.drain().collect()
        };
        self.worker_activity
            .write()
            .expect("worker_activity lock")
            .clear();

        // Cancel open pending inputs and transition live workers to Stopped BEFORE
        // shutting down child processes so exit signals cannot race with `Failed`.
        for (worker_id, _) in &workers {
            let _ = self.cancel_open_pending_inputs(worker_id);
            if let Ok(Some(existing)) = self.store.get_worker(worker_id)
                && !existing.status.is_terminal()
                && let Ok(stopped) = self.store.update_worker_status_and_summary(
                    worker_id,
                    WorkerStatus::Stopped,
                    None,
                )
            {
                self.broadcast(ServerMessage::WorkerUpdated { worker: stopped });
            }
        }

        self.clear_central_pending_inputs();
        if let Some(central) = self.central_session.lock().await.take() {
            let _ = central.shutdown().await;
        }
        for (_, worker) in workers {
            let _ = worker.shutdown().await;
        }
    }

    async fn ensure_central_session(self: &Arc<Self>) -> Result<Arc<dyn AgentSession>> {
        let mut guard = self.central_session.lock().await;
        if let Some(session) = guard.as_ref() {
            return Ok(Arc::clone(session));
        }

        let runtime = self
            .runtimes
            .get(&self.config.default_runtime)
            .cloned()
            .ok_or_else(|| {
                anyhow!(
                    "default runtime '{}' is not registered",
                    self.config.default_runtime
                )
            })?;

        let central_dir = self.config.data_dir.join("central");
        let home_dir = central_dir.join("home");
        let session_dir = central_dir.join("sessions");
        let default_workspace = central_dir.join("vesapa-central");

        match std::fs::symlink_metadata(&home_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(anyhow!(
                        "refusing to follow symlink at central home directory '{}'",
                        home_dir.display()
                    ));
                }
                if !meta.file_type().is_dir() {
                    return Err(anyhow!(
                        "central home path '{}' is not a directory",
                        home_dir.display()
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(&home_dir).with_context(|| {
                    format!(
                        "failed to create central home directory '{}'",
                        home_dir.display()
                    )
                })?;
            }
            Err(err) => {
                return Err(err).with_context(|| {
                    format!(
                        "failed to inspect central home directory '{}'",
                        home_dir.display()
                    )
                });
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::symlink_metadata(&home_dir).with_context(|| {
                format!(
                    "failed to inspect central home directory '{}'",
                    home_dir.display()
                )
            })?;
            if meta.file_type().is_symlink() {
                return Err(anyhow!(
                    "refusing to follow symlink at central home directory '{}'",
                    home_dir.display()
                ));
            }
            std::fs::set_permissions(&home_dir, std::fs::Permissions::from_mode(0o700))
                .with_context(|| {
                    format!(
                        "failed to set 0700 permissions on central home directory '{}'",
                        home_dir.display()
                    )
                })?;
        }
        std::fs::create_dir_all(&session_dir)?;

        let central_cwd = match &self.config.central_cwd {
            Some(cwd) => {
                if cwd.starts_with(&default_workspace) {
                    std::fs::create_dir_all(cwd).with_context(|| {
                        format!(
                            "failed to create central workspace directory '{}'",
                            cwd.display()
                        )
                    })?;
                }
                cwd.clone()
            }
            None => {
                std::fs::create_dir_all(&default_workspace).with_context(|| {
                    format!(
                        "failed to create central workspace directory '{}'",
                        default_workspace.display()
                    )
                })?;
                default_workspace
            }
        };

        let active = self
            .store
            .ensure_active_chat_session(&self.config.default_runtime)?;
        let resume_file = active
            .session_ref
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.exists());

        let spec = SpawnSpec {
            runtime_id: self.config.default_runtime.clone(),
            cwd: Some(central_cwd),
            home_dir: Some(home_dir),
            session_dir: Some(session_dir),
            session_file: resume_file,
            append_system_prompt: if self.config.central_system_prompt.trim().is_empty() {
                Vec::new()
            } else {
                vec![self.config.central_system_prompt.clone()]
            },
            load_context_files: false,
            mcp_servers: self.config.central_mcp_servers.clone(),
            ..SpawnSpec::default()
        };

        let session = runtime.spawn(spec).await?;
        if let Ok(state) = session.get_state().await
            && let Some(session_file) = state.session_file.as_deref() {
                let _ = self
                    .store
                    .update_chat_session_ref(&active.id, Some(session_file));
            }

        self.spawn_central_event_pump(Arc::clone(&session));
        *guard = Some(Arc::clone(&session));
        drop(guard);
        self.refresh_central_context_usage(Arc::clone(&session));
        Ok(session)
    }

    fn refresh_central_context_usage(self: &Arc<Self>, session: Arc<dyn AgentSession>) {
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            let Ok(Some(usage)) = session.get_context_usage().await else {
                return;
            };
            let Some(mgr) = manager.upgrade() else {
                return;
            };
            let changed = {
                let mut guard = mgr
                    .central_context_usage
                    .write()
                    .expect("central_context_usage lock");
                if guard.as_ref() != Some(&usage) {
                    *guard = Some(usage.clone());
                    true
                } else {
                    false
                }
            };
            if changed {
                mgr.broadcast(ServerMessage::ChatContextUsage { usage: Some(usage) });
            }
        });
    }

    fn refresh_worker_context_usage(
        self: &Arc<Self>,
        worker_id: String,
        session: Arc<dyn AgentSession>,
    ) {
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            let Ok(Some(usage)) = session.get_context_usage().await else {
                return;
            };
            let Some(mgr) = manager.upgrade() else {
                return;
            };
            if mgr.store.get_worker(&worker_id).ok().flatten().is_none() {
                return;
            }
            let changed = {
                let mut guard = mgr
                    .worker_context_usage
                    .write()
                    .expect("worker_context_usage lock");
                if guard.get(&worker_id) != Some(&usage) {
                    guard.insert(worker_id.clone(), usage.clone());
                    true
                } else {
                    false
                }
            };
            if changed {
                mgr.broadcast(ServerMessage::WorkerContextUsage { worker_id, usage });
            }
        });
    }

    fn spawn_central_event_pump(self: &Arc<Self>, session: Arc<dyn AgentSession>) {
        let manager = Arc::downgrade(self);
        let mut rx = session.subscribe();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        let Some(mgr) = manager.upgrade() else {
                            break;
                        };
                        mgr.handle_central_event(&session, event).await;
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        warn!(skipped, "central chat event pump lagged");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    async fn handle_central_event(
        self: &Arc<Self>,
        session: &Arc<dyn AgentSession>,
        event: AgentStreamEvent,
    ) {
        if let AgentStreamEvent::MessageEnd {
            role: ChatRole::User,
            text,
        } = &event
            && text.trim_start().starts_with("[Worker update]")
        {
            return;
        }
        match &event {
            AgentStreamEvent::RunStart => {
                self.central_busy.store(true, Ordering::SeqCst);
            }
            AgentStreamEvent::MessageEnd {
                role: ChatRole::Assistant,
                text,
            } => {
                if !text.trim().is_empty() {
                    let session_id = self.active_chat_session_id();
                    if let Err(err) = self.store.append_chat_message(
                        &session_id,
                        ChatRole::Assistant,
                        &json!({ "text": text }),
                    ) {
                        warn!(error = %err, "failed to persist central assistant message");
                    }
                }
                self.refresh_central_context_usage(Arc::clone(session));
            }
            AgentStreamEvent::TurnSettled { aborted } => {
                let aborted = *aborted;
                self.central_busy.store(false, Ordering::SeqCst);
                self.broadcast(ServerMessage::ChatEvent { event });
                if !aborted && !self.central_busy.load(Ordering::SeqCst) {
                    let fallback_cwd = self
                        .config
                        .central_cwd
                        .clone()
                        .unwrap_or_else(|| {
                            self.config.data_dir.join("central").join("vesapa-central")
                        });
                    match self
                        .rotator
                        .maybe_rotate(
                            session,
                            &self.store,
                            &self.config.default_runtime,
                            &fallback_cwd,
                        )
                        .await
                    {
                        Ok(true) => {
                            if let Ok(Some(active)) = self.store.get_active_chat_session() {
                                *self
                                    .central_session_id
                                    .write()
                                    .expect("central_session_id lock") = active.id;
                            }
                        }
                        Ok(false) => {}
                        Err(err) => warn!(error = %err, "central session rotation failed"),
                    }
                }
                self.refresh_central_context_usage(Arc::clone(session));
                return;
            }
            AgentStreamEvent::CompactionEnd { .. } => {
                self.refresh_central_context_usage(Arc::clone(session));
            }
            AgentStreamEvent::NeedsInput {
                request_id,
                input_kind,
                prompt,
                options,
            } => {
                let pending = CentralPendingInput {
                    request_id: request_id.clone(),
                    kind: *input_kind,
                    prompt: prompt.clone(),
                    options: options.clone(),
                };
                self.central_pending_inputs
                    .write()
                    .expect("central_pending_inputs lock")
                    .insert(request_id.clone(), pending);
                self.broadcast(ServerMessage::ChatNeedsInput {
                    request_id: request_id.clone(),
                    kind: *input_kind,
                    prompt: prompt.clone(),
                    options: options.clone(),
                });
            }
            AgentStreamEvent::Exited { .. } => {
                self.central_busy.store(false, Ordering::SeqCst);
                let mut cleared_active = false;
                {
                    let mut guard = self.central_session.lock().await;
                    if guard.as_ref().is_some_and(|s| Arc::ptr_eq(s, session)) {
                        *guard = None;
                        cleared_active = true;
                    }
                }
                if cleared_active {
                    self.clear_central_pending_inputs();
                }
            }
            _ => {}
        }

        self.broadcast(ServerMessage::ChatEvent { event });
    }

    fn spawn_worker_event_pump(
        self: &Arc<Self>,
        worker_id: String,
        session: Arc<dyn AgentSession>,
    ) {
        let manager = Arc::downgrade(self);
        let mut rx = session.subscribe();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        let Some(mgr) = manager.upgrade() else {
                            break;
                        };
                        mgr.handle_worker_event(&worker_id, &session, event);
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        warn!(worker_id = %worker_id, skipped, "worker event pump lagged");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    fn handle_worker_event(
        self: &Arc<Self>,
        worker_id: &str,
        session: &Arc<dyn AgentSession>,
        event: AgentStreamEvent,
    ) {
        match &event {
            AgentStreamEvent::RunStart => {
                {
                    let mut map = self.worker_activity.write().expect("worker_activity lock");
                    let entry = map.entry(worker_id.to_string()).or_default();
                    entry.turn_active = true;
                    entry.idle_debounce_gen = entry.idle_debounce_gen.wrapping_add(1);
                }
                if let Ok(Some(current)) = self.store.get_worker(worker_id)
                    && matches!(current.status, WorkerStatus::Idle | WorkerStatus::Starting)
                    && let Ok(updated) = self.store.update_worker_status_and_summary(
                        worker_id,
                        WorkerStatus::Running,
                        None,
                    )
                {
                    self.broadcast(ServerMessage::WorkerUpdated { worker: updated });
                }
            }
            AgentStreamEvent::MessageEnd {
                role: ChatRole::User,
                ..
            } => {
                // Human prompts are already persisted and broadcast once by spawn_worker / send_worker_message.
                return;
            }
            AgentStreamEvent::MessageEnd { role, text } => {
                if !text.trim().is_empty() {
                    let _ = self.store.append_worker_event(
                        worker_id,
                        WorkerEventKind::Message,
                        &json!({ "role": role.as_str(), "text": text }),
                    );
                    if *role == ChatRole::Assistant {
                        let summary = summarize_concisely(text);
                        {
                            let mut map =
                                self.worker_activity.write().expect("worker_activity lock");
                            map.entry(worker_id.to_string())
                                .or_default()
                                .last_assistant_summary = Some(summary.clone());
                        }
                        let status = self
                            .store
                            .get_worker(worker_id)
                            .ok()
                            .flatten()
                            .map(|w| w.status)
                            .unwrap_or(WorkerStatus::Running);
                        if !status.is_terminal()
                            && let Ok(updated) = self.store.update_worker_status_and_summary(
                                worker_id,
                                status,
                                Some(&summary),
                            )
                        {
                            self.broadcast(ServerMessage::WorkerUpdated { worker: updated });
                        }
                    }
                }
                if *role == ChatRole::Assistant {
                    self.refresh_worker_context_usage(worker_id.to_string(), Arc::clone(session));
                }
            }
            AgentStreamEvent::ToolStart {
                call_id,
                tool_name,
                args,
            } => {
                let _ = self.store.append_worker_event(
                    worker_id,
                    WorkerEventKind::Tool,
                    &json!({
                        "phase": "start",
                        "call_id": call_id,
                        "tool_name": tool_name,
                        "args": args,
                    }),
                );
            }
            AgentStreamEvent::ToolEnd {
                call_id,
                tool_name,
                is_error,
                output,
                duration_ms,
            } => {
                let _ = self.store.append_worker_event(
                    worker_id,
                    WorkerEventKind::Tool,
                    &json!({
                        "phase": "end",
                        "call_id": call_id,
                        "tool_name": tool_name,
                        "is_error": is_error,
                        "output": output,
                        "duration_ms": duration_ms,
                    }),
                );
                if *is_error {
                    let summary =
                        summarize_concisely(&format!("Tool '{tool_name}' failed: {output}"));
                    if let Ok(Some(current)) = self.store.get_worker(worker_id)
                        && !current.status.is_terminal()
                            && let Ok(updated) = self.store.update_worker_status_and_summary(
                                worker_id,
                                current.status,
                                Some(&summary),
                            ) {
                                self.broadcast(ServerMessage::WorkerUpdated { worker: updated });
                            }
                }
            }
            AgentStreamEvent::NeedsInput {
                request_id,
                input_kind,
                prompt,
                options,
            } => {
                {
                    let mut map = self.worker_activity.write().expect("worker_activity lock");
                    let entry = map.entry(worker_id.to_string()).or_default();
                    entry.idle_debounce_gen = entry.idle_debounce_gen.wrapping_add(1);
                }
                let record = PendingInputRecord {
                    id: request_id.clone(),
                    worker_id: worker_id.to_string(),
                    kind: *input_kind,
                    prompt: prompt.clone(),
                    options: options.clone(),
                    status: PendingInputStatus::Open,
                    answer: None,
                    created_at: Utc::now().timestamp_millis(),
                    resolved_at: None,
                };
                if let Err(err) = self.store.insert_pending_input(&record) {
                    warn!(worker_id = %worker_id, error = %err, "failed to persist pending input");
                }
                let _ = self.store.append_worker_event(
                    worker_id,
                    WorkerEventKind::InputRequest,
                    &json!({
                        "request_id": request_id,
                        "kind": input_kind.as_str(),
                        "prompt": prompt,
                        "options": options,
                    }),
                );
                if let Ok(updated) = self.store.update_worker_status_and_summary(
                    worker_id,
                    WorkerStatus::WaitingInput,
                    Some(&summarize_concisely(&format!("Waiting for input: {prompt}"))),
                ) {
                    self.broadcast(ServerMessage::WorkerUpdated {
                        worker: updated.clone(),
                    });
                    let concise_prompt = summarize_concisely(prompt);
                    self.emit_central_notice(
                        worker_id,
                        format!(
                            "◆ Worker '{}' ({}) necesita respuesta: {}",
                            updated.label, updated.profile_id, concise_prompt
                        ),
                    );
                }
                self.broadcast(ServerMessage::WorkerNeedsInput { input: record });
            }
            AgentStreamEvent::BackgroundActivity {
                active_subagents,
                active_jobs,
                ..
            } => {
                let (turn_active, bg_total, schedule_debounce_gen) = {
                    let mut map = self.worker_activity.write().expect("worker_activity lock");
                    let entry = map.entry(worker_id.to_string()).or_default();
                    entry.active_subagents = *active_subagents;
                    entry.active_jobs = *active_jobs;
                    let bg_total = entry.active_subagents.saturating_add(entry.active_jobs);
                    if bg_total > 0 {
                        entry.idle_debounce_gen = entry.idle_debounce_gen.wrapping_add(1);
                        (entry.turn_active, bg_total, None)
                    } else if !entry.turn_active && !self.shutting_down.load(Ordering::SeqCst) {
                        entry.idle_debounce_gen = entry.idle_debounce_gen.wrapping_add(1);
                        (entry.turn_active, bg_total, Some(entry.idle_debounce_gen))
                    } else {
                        (entry.turn_active, bg_total, None)
                    }
                };
                if bg_total > 0 {
                    if let Ok(Some(current)) = self.store.get_worker(worker_id)
                        && !current.status.is_terminal()
                        && current.status != WorkerStatus::WaitingInput
                    {
                        let summary_override = if !turn_active {
                            Some(format_background_summary(*active_subagents, *active_jobs))
                        } else {
                            None
                        };
                        if let Ok(updated) = self.store.update_worker_status_and_summary(
                            worker_id,
                            WorkerStatus::Running,
                            summary_override.as_deref(),
                        ) {
                            self.broadcast(ServerMessage::WorkerUpdated { worker: updated });
                        }
                    }
                } else if let Some(debounce_gen) = schedule_debounce_gen {
                    let debounce = self.background_idle_debounce();
                    let manager = Arc::downgrade(self);
                    let wid = worker_id.to_string();
                    tokio::spawn(async move {
                        tokio::time::sleep(debounce).await;
                        let Some(mgr) = manager.upgrade() else {
                            return;
                        };
                        mgr.finalize_debounced_background_idle(&wid, debounce_gen);
                    });
                }
            }
            AgentStreamEvent::TurnSettled { aborted } => {
                let (active_subagents, active_jobs, bg_total, last_assistant_summary) = {
                    let mut map = self.worker_activity.write().expect("worker_activity lock");
                    let entry = map.entry(worker_id.to_string()).or_default();
                    entry.turn_active = false;
                    let bg_total = entry.active_subagents.saturating_add(entry.active_jobs);
                    if *aborted || bg_total == 0 {
                        entry.idle_debounce_gen = entry.idle_debounce_gen.wrapping_add(1);
                    }
                    (
                        entry.active_subagents,
                        entry.active_jobs,
                        bg_total,
                        entry.last_assistant_summary.clone(),
                    )
                };
                let _ = self.store.append_worker_event(
                    worker_id,
                    WorkerEventKind::Milestone,
                    &json!({ "kind": "turn_settled", "aborted": aborted }),
                );
                let open_inputs = self
                    .store
                    .list_open_pending_inputs(Some(worker_id))
                    .unwrap_or_default();
                if !*aborted && bg_total > 0 {
                    if let Ok(Some(current)) = self.store.get_worker(worker_id)
                        && !current.status.is_terminal()
                        && current.status != WorkerStatus::WaitingInput
                    {
                        let bg_summary = format_background_summary(active_subagents, active_jobs);
                        if let Ok(updated) = self.store.update_worker_status_and_summary(
                            worker_id,
                            WorkerStatus::Running,
                            Some(&bg_summary),
                        ) {
                            self.broadcast(ServerMessage::WorkerUpdated { worker: updated });
                        }
                    }
                } else if open_inputs.is_empty()
                    && let Ok(Some(current)) = self.store.get_worker(worker_id)
                    && !current.status.is_terminal()
                    && current.status != WorkerStatus::WaitingInput
                {
                    let transitioned_from_active = current.status != WorkerStatus::Idle;
                    let summary_override =
                        if current.latest_summary.starts_with("Working in background") {
                            last_assistant_summary.as_deref()
                        } else {
                            None
                        };
                    if let Ok(updated) = self.store.update_worker_status_and_summary(
                        worker_id,
                        WorkerStatus::Idle,
                        summary_override,
                    ) {
                        self.broadcast(ServerMessage::WorkerUpdated {
                            worker: updated.clone(),
                        });
                        if transitioned_from_active {
                            self.emit_turn_settled_notice(worker_id, &updated, *aborted);
                            if !*aborted {
                                self.wake_central_for_worker(&updated, "finished its turn");
                            }
                        }
                    }
                }
                self.refresh_worker_context_usage(worker_id.to_string(), Arc::clone(session));
            }
            AgentStreamEvent::Error { message } => {
                let _ = self.store.append_worker_event(
                    worker_id,
                    WorkerEventKind::Error,
                    &json!({ "message": message }),
                );
                let summary = summarize_concisely(&format!("Error: {message}"));
                if let Ok(Some(current)) = self.store.get_worker(worker_id)
                    && !current.status.is_terminal()
                        && let Ok(updated) = self.store.update_worker_status_and_summary(
                            worker_id,
                            current.status,
                            Some(&summary),
                        ) {
                            self.broadcast(ServerMessage::WorkerUpdated { worker: updated });
                        }
            }
            AgentStreamEvent::Exited { code } => {
                {
                    let mut map = self.live_workers.write().expect("live_workers lock");
                    if map.get(worker_id).is_some_and(|s| Arc::ptr_eq(s, session)) {
                        map.remove(worker_id);
                        self.worker_activity
                            .write()
                            .expect("worker_activity lock")
                            .remove(worker_id);
                    }
                }
                let _ = self.store.append_worker_event(
                    worker_id,
                    WorkerEventKind::State,
                    &json!({ "event": "exited", "code": code }),
                );
                if let Ok(Some(current)) = self.store.get_worker(worker_id)
                    && !current.status.is_terminal()
                {
                    if self.shutting_down.load(Ordering::SeqCst) {
                        let _ = self.cancel_open_pending_inputs(worker_id);
                        if let Ok(updated) = self.store.update_worker_status_and_summary(
                            worker_id,
                            WorkerStatus::Stopped,
                            None,
                        ) {
                            self.broadcast(ServerMessage::WorkerUpdated { worker: updated });
                        }
                    } else {
                        let next_status = if *code == Some(0) {
                            WorkerStatus::Completed
                        } else {
                            WorkerStatus::Failed
                        };
                        let summary = if next_status == WorkerStatus::Failed {
                            Some(format!("Process exited with code {:?}", code))
                        } else {
                            None
                        };
                        if let Ok(updated) = self.store.update_worker_status_and_summary(
                            worker_id,
                            next_status,
                            summary.as_deref(),
                        ) {
                            self.broadcast(ServerMessage::WorkerUpdated {
                                worker: updated.clone(),
                            });
                            if next_status == WorkerStatus::Failed {
                                let concise = summarize_concisely(&updated.latest_summary);
                                self.emit_central_notice(
                                    worker_id,
                                    format!(
                                        "✗ Worker '{}' ({}) falló: {}",
                                        updated.label, updated.profile_id, concise
                                    ),
                                );
                                self.wake_central_for_worker(&updated, "failed");
                            } else if next_status == WorkerStatus::Completed
                                && current.status != WorkerStatus::Idle
                            {
                                let concise = summarize_concisely(&updated.latest_summary);
                                self.emit_central_notice(
                                    worker_id,
                                    format!(
                                        "✓ Worker '{}' ({}) completado: {}",
                                        updated.label, updated.profile_id, concise
                                    ),
                                );
                                self.wake_central_for_worker(&updated, "completed");
                            }
                        }
                    }
                }
            }
            AgentStreamEvent::CompactionEnd { .. } => {
                self.refresh_worker_context_usage(worker_id.to_string(), Arc::clone(session));
            }
            AgentStreamEvent::TextDelta { .. }
            | AgentStreamEvent::ThinkingDelta { .. }
            | AgentStreamEvent::ToolUpdate { .. }
            | AgentStreamEvent::CompactionStart => {}
        }

        self.broadcast(ServerMessage::WorkerEvent {
            worker_id: worker_id.to_string(),
            event,
        });
    }

    fn finalize_debounced_background_idle(
        self: &Arc<Self>,
        worker_id: &str,
        expected_gen: u64,
    ) {
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let last_assistant_summary = {
            let map = self.worker_activity.read().expect("worker_activity lock");
            let Some(entry) = map.get(worker_id) else {
                return;
            };
            if entry.idle_debounce_gen != expected_gen
                || entry.turn_active
                || entry.active_subagents.saturating_add(entry.active_jobs) > 0
            {
                return;
            }
            entry.last_assistant_summary.clone()
        };
        let open_inputs = self
            .store
            .list_open_pending_inputs(Some(worker_id))
            .unwrap_or_default();
        if !open_inputs.is_empty() {
            return;
        }
        if let Ok(Some(current)) = self.store.get_worker(worker_id)
            && current.status == WorkerStatus::Running
            && let Ok(updated) = self.store.update_worker_status_and_summary(
                worker_id,
                WorkerStatus::Idle,
                last_assistant_summary.as_deref(),
            )
        {
            self.broadcast(ServerMessage::WorkerUpdated {
                worker: updated.clone(),
            });
            self.emit_turn_settled_notice(worker_id, &updated, false);
            self.wake_central_for_worker(&updated, "finished its turn");
        }
    }

    fn wake_central_for_worker(self: &Arc<Self>, worker: &WorkerRecord, outcome: &str) {
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let summary = summarize_concisely(&worker.latest_summary);
        let summary_display = if summary.is_empty() {
            "none".to_string()
        } else {
            summary
        };
        let wake_prompt = format!(
            "[Worker update] Worker '{}' (id={}, profile={}, status={}) {}. Latest summary: {}. Use agent_status or agent_output(limit=2) if you need more detail, then give the user a clear, concise update in their language.",
            worker.label,
            worker.id,
            worker.profile_id,
            worker.status.as_str(),
            outcome,
            summary_display,
        );
        let worker_id = worker.id.clone();
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            let Some(mgr) = manager.upgrade() else {
                return;
            };
            if mgr.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            let maybe_session = mgr.central_session.lock().await.clone();
            let Some(central_session) = maybe_session else {
                return;
            };
            if mgr.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            let mode = if mgr
                .central_busy
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                DeliveryMode::Default
            } else {
                DeliveryMode::FollowUp
            };
            match central_session.send(&wake_prompt, &[], mode).await {
                Ok(PromptDisposition::Handled) => {
                    if mode == DeliveryMode::Default {
                        mgr.central_busy.store(false, Ordering::SeqCst);
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    if mode == DeliveryMode::Default {
                        mgr.central_busy.store(false, Ordering::SeqCst);
                    }
                    warn!(
                        worker_id = %worker_id,
                        error = %err,
                        "failed to send proactive worker update wake prompt to central session"
                    );
                }
            }
        });
    }

    fn emit_turn_settled_notice(&self, worker_id: &str, updated: &WorkerRecord, aborted: bool) {
        let summary = summarize_concisely(&updated.latest_summary);
        let notice = if aborted {
            if summary.is_empty() {
                format!(
                    "✓ Worker '{}' ({}) terminó turno (abortado)",
                    updated.label, updated.profile_id
                )
            } else {
                format!(
                    "✓ Worker '{}' ({}) terminó turno (abortado): {}",
                    updated.label, updated.profile_id, summary
                )
            }
        } else if summary.is_empty() {
            format!(
                "✓ Worker '{}' ({}) terminó turno",
                updated.label, updated.profile_id
            )
        } else {
            format!(
                "✓ Worker '{}' ({}) terminó turno: {}",
                updated.label, updated.profile_id, summary
            )
        };
        self.emit_central_notice(worker_id, notice);
    }

    fn clear_central_pending_inputs(&self) {
        let mut cleared: Vec<String> = {
            let mut map = self
                .central_pending_inputs
                .write()
                .expect("central_pending_inputs lock");
            map.drain().map(|(id, _)| id).collect()
        };
        cleared.sort();
        for request_id in cleared {
            self.broadcast(ServerMessage::ChatInputResolved {
                request_id,
                status: PendingInputStatus::Cancelled,
            });
        }
    }

    fn cancel_open_pending_inputs(&self, worker_id: &str) -> Result<()> {
        let open_inputs = self.store.list_open_pending_inputs(Some(worker_id))?;
        for input in open_inputs {
            if self
                .store
                .resolve_pending_input(&input.id, PendingInputStatus::Cancelled, None)
                .is_ok()
            {
                self.broadcast(ServerMessage::WorkerInputResolved {
                    worker_id: worker_id.to_string(),
                    request_id: input.id,
                    status: PendingInputStatus::Cancelled,
                });
            }
        }
        Ok(())
    }

    fn get_live_worker(&self, worker_id: &str) -> Result<Arc<dyn AgentSession>> {
        self.live_workers
            .read()
            .expect("live_workers lock")
            .get(worker_id)
            .cloned()
            .ok_or_else(|| anyhow!("worker '{worker_id}' is not currently running"))
    }

    fn emit_central_notice(&self, worker_id: &str, text: String) {
        let bounded = bound_notice(&text);
        let session_id = self.active_chat_session_id();
        if let Err(err) = self.store.append_chat_message(
            &session_id,
            ChatRole::SystemNotice,
            &json!({ "text": bounded, "worker_id": worker_id }),
        ) {
            warn!(
                worker_id = %worker_id,
                error = %err,
                "failed to persist central system notice"
            );
        }
        self.broadcast(ServerMessage::ChatEvent {
            event: AgentStreamEvent::MessageEnd {
                role: ChatRole::SystemNotice,
                text: bounded,
            },
        });
    }

    fn broadcast(&self, msg: ServerMessage) {
        if self.events_tx.send(msg).is_err() {
            debug!("no active websocket subscribers for broadcast event");
        }
    }
}

fn format_background_summary(active_subagents: usize, active_jobs: usize) -> String {
    let subagent_word = |n: usize| if n == 1 { "subagent" } else { "subagents" };
    let job_word = |n: usize| if n == 1 { "job" } else { "jobs" };
    match (active_subagents, active_jobs) {
        (s, j) if s > 0 && j > 0 => format!(
            "Working in background: {s} {}, {j} {}",
            subagent_word(s),
            job_word(j)
        ),
        (s, _) if s > 0 => format!("Working in background: {s} {}", subagent_word(s)),
        (_, j) if j > 0 => format!("Working in background: {j} {}", job_word(j)),
        _ => "Working in background".to_string(),
    }
}

fn bound_notice(text: &str) -> String {
    let joined = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if joined.chars().count() <= NOTICE_MAX_CHARS {
        joined
    } else {
        let head: String = joined.chars().take(NOTICE_MAX_CHARS - 1).collect();
        format!("{head}…")
    }
}

fn default_worker_label(profile_name: &str, task: &str) -> String {
    let first_line = task.lines().find(|l| !l.trim().is_empty()).unwrap_or(task);
    let trimmed = first_line.trim();
    let short: String = trimmed.chars().take(48).collect();
    if trimmed.chars().count() > 48 {
        format!("{profile_name}: {short}…")
    } else if short.is_empty() {
        profile_name.to_string()
    } else {
        format!("{profile_name}: {short}")
    }
}

fn build_worker_prompt(task: &str, context: Option<&str>) -> String {
    match context.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ctx) => format!("{task}\n\nAdditional context:\n{ctx}"),
        None => task.to_string(),
    }
}

/// Condenses free-form text into a bounded 1–3 line progress summary (<= 240 chars).
pub fn summarize_concisely(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(SUMMARY_MAX_LINES)
        .collect();
    let joined = lines.join(" | ");
    let mut chars = joined.chars();
    let head: String = chars.by_ref().take(SUMMARY_MAX_CHARS - 1).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}
