//! Central orchestrator manager coordinating the continuous chat session,
//! isolated worker lifecycles, concise progress summaries, and dual input routing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};
use chrono::Utc;
use orchestrator_protocol::{
    AgentStreamEvent, ChatMessage, ChatRole, ChatSessionRecord, ContextUsage, DeliveryMode,
    ImageAttachment, InputResponse, ModelInfo, PendingInputKind, PendingInputRecord,
    PendingInputStatus, ProfileSummary, ServerMessage, WorkerEventKind, WorkerEventRecord,
    WorkerRecord, WorkerStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tracing::{debug, warn};
use uuid::Uuid;

use crate::images;
use crate::profiles::ProfileRegistry;
use crate::report::{self, WORKER_REPORT_INSTRUCTIONS};
use crate::rotation::{RotationLimits, SessionRotator};
use crate::runtime::{
    AgentRole, AgentRuntime, AgentSession, McpServerConfig, PromptDisposition, RuntimeCapabilities,
    SpawnSpec, ToolPolicy,
};
use crate::store::StateStore;

const SUMMARY_MAX_CHARS: usize = 240;
const SUMMARY_MAX_LINES: usize = 3;
const WAKE_RESULT_MAX_CHARS: usize = 3_200;
const WAKE_BATCH_ITEM_MAX_CHARS: usize = 2_000;
const NOTICE_MAX_CHARS: usize = 280;
const BROADCAST_CAPACITY: usize = 512;
const MAX_CONSECUTIVE_WAKE_TURNS: usize = 6;

const PREF_CENTRAL_MODEL: &str = "central.model";
const PREF_CENTRAL_THINKING: &str = "central.thinking";
const PREF_CENTRAL_LAST_ACTIVITY_MS: &str = "central.last_activity_ms";
const PREF_CENTRAL_USAGE_EPOCH: &str = "central.usage_epoch";
const PREF_WORKER_DEFAULT_MODEL: &str = "worker.default_model";
const PREF_WORKER_DEFAULT_THINKING: &str = "worker.default_thinking";
const MODEL_CACHE_TTL: Duration = Duration::from_secs(60);

/// Default quiet period after background subagents/jobs drop to zero before
/// finalizing a worker's turn as `Idle`.
pub const DEFAULT_BACKGROUND_IDLE_DEBOUNCE: Duration = Duration::from_millis(2500);
/// Default coalescing window for batching concurrent worker updates into one Central wake.
pub const DEFAULT_WAKE_DEBOUNCE: Duration = Duration::from_millis(400);

/// Origin of the latest prompt dispatched to a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TurnOrigin {
    /// Initiated by Central (`agent_spawn` / MCP `agent_message`).
    #[default]
    Central,
    /// Initiated directly by the user from a client UI (`worker.send`).
    DirectUser,
}

#[derive(Debug, Clone)]
struct PendingWake {
    worker_id: String,
    label: String,
    profile_id: String,
    status: WorkerStatus,
    outcome: String,
    raw_result: Option<String>,
    fallback_summary: String,
    event_seq: Option<i64>,
}

#[derive(Debug, Default)]
struct PendingWakeQueue {
    items: Vec<PendingWake>,
    generation: u64,
}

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

/// Request payload for spawning a new isolated worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnWorkerRequest {
    #[serde(default = "default_worker_profile_id")]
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
    pub thinking: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
}

fn default_worker_profile_id() -> String {
    "general".to_string()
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
    last_assistant_raw: Option<String>,
    last_assistant_event_seq: Option<i64>,
    last_turn_origin: TurnOrigin,
}

/// Coordinates the central orchestrator chat and all isolated worker sessions.
pub struct OrchestratorManager {
    store: StateStore,
    profiles: ProfileRegistry,
    runtimes: HashMap<String, Arc<dyn AgentRuntime>>,
    config: OrchestratorConfig,
    background_idle_debounce: RwLock<Duration>,
    wake_debounce: RwLock<Duration>,
    rotator: SessionRotator,
    central_turn_lock: AsyncMutex<()>,
    central_session: AsyncMutex<Option<Arc<dyn AgentSession>>>,
    central_session_id: RwLock<String>,
    central_usage_epoch: RwLock<String>,
    central_busy: AtomicBool,
    central_dispatched_worker_this_turn: AtomicBool,
    central_last_activity: RwLock<Option<SystemTime>>,
    consecutive_wake_turns: AtomicUsize,
    wake_pause_notified: AtomicBool,
    pending_wakes: StdMutex<PendingWakeQueue>,
    central_pending_inputs: RwLock<HashMap<String, CentralPendingInput>>,
    central_context_usage: RwLock<Option<ContextUsage>>,
    shutting_down: AtomicBool,
    live_workers: RwLock<HashMap<String, Arc<dyn AgentSession>>>,
    worker_activity: RwLock<HashMap<String, WorkerRuntimeActivity>>,
    worker_op_locks: RwLock<HashMap<String, Arc<AsyncMutex<()>>>>,
    worker_home_init_lock: AsyncMutex<()>,
    worker_context_usage: RwLock<HashMap<String, ContextUsage>>,
    model_cache: RwLock<HashMap<String, (Instant, Vec<ModelInfo>)>>,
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
        let initial_epoch = match store.get_preference(PREF_CENTRAL_USAGE_EPOCH)? {
            Some(epoch) if !epoch.trim().is_empty() => epoch,
            _ => {
                let _ = store.set_preference(PREF_CENTRAL_USAGE_EPOCH, Some(&active_session.id));
                active_session.id.clone()
            }
        };
        let initial_last_activity = store
            .get_preference(PREF_CENTRAL_LAST_ACTIVITY_MS)
            .ok()
            .flatten()
            .and_then(|raw| raw.parse::<u64>().ok())
            .map(|ms| UNIX_EPOCH + Duration::from_millis(ms))
            .or_else(|| {
                active_session
                    .session_ref
                    .as_deref()
                    .and_then(|p| std::fs::metadata(p).ok())
                    .and_then(|m| m.modified().ok())
            });
        let (events_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let rotator = SessionRotator::new(config.rotation_limits);

        Ok(Arc::new(Self {
            store,
            profiles,
            runtimes,
            config,
            background_idle_debounce: RwLock::new(DEFAULT_BACKGROUND_IDLE_DEBOUNCE),
            wake_debounce: RwLock::new(DEFAULT_WAKE_DEBOUNCE),
            rotator,
            central_turn_lock: AsyncMutex::new(()),
            central_session: AsyncMutex::new(None),
            central_session_id: RwLock::new(active_session.id),
            central_usage_epoch: RwLock::new(initial_epoch),
            central_busy: AtomicBool::new(false),
            central_dispatched_worker_this_turn: AtomicBool::new(false),
            central_last_activity: RwLock::new(initial_last_activity),
            consecutive_wake_turns: AtomicUsize::new(0),
            wake_pause_notified: AtomicBool::new(false),
            pending_wakes: StdMutex::new(PendingWakeQueue::default()),
            central_pending_inputs: RwLock::new(HashMap::new()),
            central_context_usage: RwLock::new(None),
            shutting_down: AtomicBool::new(false),
            live_workers: RwLock::new(HashMap::new()),
            worker_activity: RwLock::new(HashMap::new()),
            worker_op_locks: RwLock::new(HashMap::new()),
            worker_home_init_lock: AsyncMutex::new(()),
            worker_context_usage: RwLock::new(HashMap::new()),
            model_cache: RwLock::new(HashMap::new()),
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

    /// Overrides the coalescing debounce window for worker-to-Central wake prompts.
    pub fn set_wake_debounce(&self, debounce: Duration) {
        *self.wake_debounce.write().expect("wake_debounce lock") = debounce;
    }

    /// Returns the configured worker-to-Central wake coalescing window.
    pub fn wake_debounce(&self) -> Duration {
        *self.wake_debounce.read().expect("wake_debounce lock")
    }

    /// Subscribe to real-time [`ServerMessage`] updates broadcast by the manager.
    pub fn subscribe(&self) -> broadcast::Receiver<ServerMessage> {
        self.events_tx.subscribe()
    }

    pub fn list_profiles(&self) -> Vec<ProfileSummary> {
        self.profiles.summaries()
    }

    pub fn default_runtime_id(&self) -> &str {
        &self.config.default_runtime
    }

    /// Returns `(runtime, model, thinking)` currently configured for Central.
    pub fn central_model_config(&self) -> (String, Option<String>, Option<String>) {
        let model = self
            .store
            .get_preference(PREF_CENTRAL_MODEL)
            .ok()
            .flatten()
            .or_else(|| self.central_context_usage().and_then(|u| u.model));
        let thinking = self
            .store
            .get_preference(PREF_CENTRAL_THINKING)
            .ok()
            .flatten()
            .or_else(|| self.central_context_usage().and_then(|u| u.thinking_level));
        (self.config.default_runtime.clone(), model, thinking)
    }

    /// Returns `(default_worker_model, default_worker_thinking)` persisted in SQLite.
    pub fn default_worker_model_config(&self) -> (Option<String>, Option<String>) {
        let model = self
            .store
            .get_preference(PREF_WORKER_DEFAULT_MODEL)
            .ok()
            .flatten();
        let thinking = self
            .store
            .get_preference(PREF_WORKER_DEFAULT_THINKING)
            .ok()
            .flatten();
        (model, thinking)
    }

    /// Lists selectable models for `runtime_id` (or the default runtime).
    ///
    /// Queries a live session's `available_models()` first (instant, full metadata) and falls
    /// back to `AgentRuntime::list_models()` when no session is live yet.
    pub async fn list_models(&self, runtime_id: Option<&str>) -> Result<(String, Vec<ModelInfo>)> {
        let rid = runtime_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.config.default_runtime)
            .to_string();

        if let Some((cached_at, models)) = self
            .model_cache
            .read()
            .expect("model_cache lock")
            .get(&rid)
            .cloned()
            && cached_at.elapsed() < MODEL_CACHE_TTL
            && !models.is_empty()
        {
            return Ok((rid, models));
        }

        let runtime = self
            .runtimes
            .get(&rid)
            .cloned()
            .ok_or_else(|| anyhow!("unknown agent runtime '{rid}'"))?;

        // 1. Prefer querying an already-live session on this runtime (zero process spawn).
        let live_candidate: Option<Arc<dyn AgentSession>> = if rid == self.config.default_runtime {
            self.central_session.lock().await.clone()
        } else {
            None
        }
        .or_else(|| {
            let live = self.live_workers.read().expect("live_workers lock");
            for (wid, sess) in live.iter() {
                if self
                    .store
                    .get_worker(wid)
                    .ok()
                    .flatten()
                    .is_some_and(|w| w.runtime == rid)
                {
                    return Some(Arc::clone(sess));
                }
            }
            None
        });

        let mut models = if let Some(sess) = live_candidate {
            sess.available_models().await.unwrap_or_default()
        } else {
            Vec::new()
        };

        // 2. Fallback to runtime-level CLI/API catalog discovery (using seeded central home).
        if models.is_empty() {
            let central_home = self.config.data_dir.join("central").join("home");
            let home_opt = central_home.is_dir().then_some(central_home.as_path());
            models = runtime.list_models(home_opt).await?;
        }

        if !models.is_empty() {
            self.model_cache
                .write()
                .expect("model_cache lock")
                .insert(rid.clone(), (Instant::now(), models.clone()));
        }
        Ok((rid, models))
    }

    /// Validates a requested `(model, thinking)` pair against the runtime's catalog when available,
    /// returning `(canonical_model_id, sanitized_thinking)`.
    async fn validate_model_choice(
        &self,
        runtime_id: &str,
        model: &str,
        thinking: Option<&str>,
    ) -> Result<(String, Option<String>)> {
        let model_trimmed = model.trim();
        if model_trimmed.is_empty() {
            return Err(anyhow!("model must not be empty"));
        }
        let mut thinking_clean = thinking
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let catalog = self
            .list_models(Some(runtime_id))
            .await
            .map(|(_, models)| models)
            .unwrap_or_default();
        if !catalog.is_empty() {
            let matched = catalog
                .iter()
                .find(|m| m.id == model_trimmed || m.model_id == model_trimmed)
                .ok_or_else(|| {
                    anyhow!("unknown model '{model_trimmed}' for runtime '{runtime_id}'")
                })?;
            if !matched.supports_thinking {
                thinking_clean = None;
            } else if let Some(lvl) = thinking_clean.as_deref()
                && !matched.thinking_levels.is_empty()
                && !matched.thinking_levels.iter().any(|allowed| allowed == lvl)
            {
                return Err(anyhow!(
                    "unsupported thinking level '{lvl}' for model '{}' (supported: {})",
                    matched.id,
                    matched.thinking_levels.join(", ")
                ));
            }
            return Ok((matched.id.clone(), thinking_clean));
        }

        Ok((model_trimmed.to_string(), thinking_clean))
    }

    /// Selects the active model and optional thinking effort for Central.
    ///
    /// Validates the model against the runtime catalog, applies the live switch BEFORE
    /// persisting in SQLite (so rejected models never poison startup), and broadcasts
    /// `chat.model_updated` + refreshed usage.
    pub async fn set_central_model(
        self: &Arc<Self>,
        model: &str,
        thinking: Option<&str>,
    ) -> Result<(String, Option<String>, Option<String>)> {
        let runtime_id = self.config.default_runtime.clone();
        let (canonical_model, mut effective_thinking) = self
            .validate_model_choice(&runtime_id, model, thinking)
            .await?;

        let supports_live = self
            .runtime_capabilities(&runtime_id)
            .supports_live_model_switch;

        let maybe_live = self.central_session.lock().await.clone();
        if let Some(session) = maybe_live {
            if supports_live {
                let (provider, model_id) = split_provider_model(&canonical_model);
                session
                    .set_model(provider, model_id, effective_thinking.as_deref())
                    .await?;
                if effective_thinking.is_some()
                    && let Ok(state) = session.get_state().await
                    && let Some(actual_thinking) = state
                        .thinking_level
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    effective_thinking = Some(actual_thinking.to_string());
                }
                self.refresh_central_context_usage(session);
            } else {
                // Non-live-switching runtime: gracefully shut down so next turn respawns onto
                // the persisted session_ref with the newly selected model.
                let _ = session.shutdown().await;
                let mut guard = self.central_session.lock().await;
                if guard.as_ref().is_some_and(|s| Arc::ptr_eq(s, &session)) {
                    *guard = None;
                }
            }
        }

        self.store
            .set_preference(PREF_CENTRAL_MODEL, Some(&canonical_model))?;
        self.store
            .set_preference(PREF_CENTRAL_THINKING, effective_thinking.as_deref())?;

        // Keep cached usage model/thinking in sync immediately for UI responsiveness.
        {
            let mut guard = self
                .central_context_usage
                .write()
                .expect("central_context_usage lock");
            if let Some(u) = guard.as_mut() {
                u.model = Some(canonical_model.clone());
                u.thinking_level = effective_thinking.clone();
            }
        }

        self.broadcast(ServerMessage::ChatModelUpdated {
            runtime: runtime_id.clone(),
            model: Some(canonical_model.clone()),
            thinking: effective_thinking.clone(),
        });
        if let Some(u) = self.central_context_usage() {
            self.broadcast(ServerMessage::ChatContextUsage { usage: Some(u) });
        }

        Ok((runtime_id, Some(canonical_model), effective_thinking))
    }

    /// Selects the model and optional thinking effort for a specific worker.
    ///
    /// Validates the model, applies the live switch (or cleanly shuts down non-live runtimes
    /// for respawn) BEFORE persisting on the worker record in SQLite, and broadcasts
    /// `worker.updated` + refreshed usage.
    pub async fn set_worker_model(
        self: &Arc<Self>,
        worker_id: &str,
        model: &str,
        thinking: Option<&str>,
    ) -> Result<WorkerRecord> {
        let existing = self
            .store
            .get_worker(worker_id)?
            .ok_or_else(|| anyhow!("worker '{worker_id}' not found"))?;
        let (canonical_model, mut effective_thinking) = self
            .validate_model_choice(&existing.runtime, model, thinking)
            .await?;

        let supports_live = self
            .runtime_capabilities(&existing.runtime)
            .supports_live_model_switch;

        let mut respawn_needed = false;
        let mut live_to_refresh: Option<Arc<dyn AgentSession>> = None;
        if let Ok(session) = self.get_live_worker(worker_id) {
            if supports_live {
                let (provider, model_id) = split_provider_model(&canonical_model);
                session
                    .set_model(provider, model_id, effective_thinking.as_deref())
                    .await?;
                if effective_thinking.is_some()
                    && let Ok(state) = session.get_state().await
                    && let Some(actual_thinking) = state
                        .thinking_level
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    effective_thinking = Some(actual_thinking.to_string());
                }
                live_to_refresh = Some(session);
            } else {
                // Non-live-switching runtime: stop the live process so the next message
                // respawns onto the saved session_ref with the newly selected model.
                let removed = self
                    .live_workers
                    .write()
                    .expect("live_workers lock")
                    .remove(worker_id);
                self.worker_activity
                    .write()
                    .expect("worker_activity lock")
                    .remove(worker_id);
                if let Some(s) = removed {
                    let _ = s.shutdown().await;
                }
                respawn_needed = true;
            }
        }

        let mut updated = self.store.update_worker_model_and_thinking(
            worker_id,
            Some(&canonical_model),
            effective_thinking.as_deref(),
        )?;
        if respawn_needed && !updated.status.is_terminal() {
            updated = self.store.update_worker_status_and_summary(
                worker_id,
                WorkerStatus::Stopped,
                None,
            )?;
        }

        if let Some(session) = live_to_refresh {
            self.refresh_worker_context_usage(worker_id.to_string(), session);
        }

        {
            let mut guard = self
                .worker_context_usage
                .write()
                .expect("worker_context_usage lock");
            if let Some(u) = guard.get_mut(worker_id) {
                u.model = Some(canonical_model);
                u.thinking_level = effective_thinking;
            }
        }

        self.broadcast(ServerMessage::WorkerUpdated {
            worker: updated.clone(),
        });
        if let Some(u) = self.worker_context_usage(worker_id) {
            self.broadcast(ServerMessage::WorkerContextUsage {
                worker_id: worker_id.to_string(),
                usage: u,
            });
        }
        Ok(updated)
    }

    /// Persists optional default model and thinking level inherited by newly spawned workers.
    pub fn set_default_worker_model(
        &self,
        model: Option<&str>,
        thinking: Option<&str>,
    ) -> Result<()> {
        let model_clean = model.map(str::trim).filter(|s| !s.is_empty());
        let thinking_clean = thinking.map(str::trim).filter(|s| !s.is_empty());
        self.store
            .set_preference(PREF_WORKER_DEFAULT_MODEL, model_clean)?;
        self.store
            .set_preference(PREF_WORKER_DEFAULT_THINKING, thinking_clean)?;
        Ok(())
    }

    /// Broadcasts a fresh `ModelSnapshot` to all connected clients (e.g., after default-model updates).
    pub async fn broadcast_model_snapshot(&self, runtime_id: Option<&str>) {
        let (runtime, models) = self
            .list_models(runtime_id)
            .await
            .unwrap_or_else(|_| (self.default_runtime_id().to_string(), Vec::new()));
        let (_, central_model, central_thinking) = self.central_model_config();
        let (default_worker_model, default_worker_thinking) = self.default_worker_model_config();
        self.broadcast(ServerMessage::ModelSnapshot {
            runtime,
            models,
            central_model,
            central_thinking,
            default_worker_model,
            default_worker_thinking,
        });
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
        let normalized_images = normalize_images_async(images).await?;
        let session = self.ensure_central_session().await?;

        let _turn_guard = self.central_turn_lock.lock().await;

        // Preventive rotation when returning after a long idle gap (past prompt-cache TTL)
        // with a sizable window, avoiding a cold full-window cache rewrite.
        self.maybe_rotate_central_after_idle(&session).await;

        let session_id = self.active_chat_session_id();

        let content = if normalized_images.is_empty() {
            json!({ "text": text })
        } else {
            json!({ "text": text, "image_count": normalized_images.len() })
        };
        self.store
            .append_chat_message(&session_id, ChatRole::User, &content)?;

        // Any explicit user turn resets the automatic wake-loop guard and delivers any
        // worker updates that were held back while wakes were paused (zero extra LLM calls).
        let was_paused = self.consecutive_wake_turns.swap(0, Ordering::SeqCst)
            >= MAX_CONSECUTIVE_WAKE_TURNS
            || self.wake_pause_notified.swap(false, Ordering::SeqCst);
        let deferred_wakes = if was_paused {
            let mut q = self.pending_wakes.lock().expect("pending_wakes lock");
            q.generation = q.generation.wrapping_add(1);
            std::mem::take(&mut q.items)
        } else {
            Vec::new()
        };
        let prompt_to_send = if deferred_wakes.is_empty() {
            text.to_string()
        } else {
            format!(
                "{}\n\n[User message]\n{}",
                format_batched_wake_prompt(&deferred_wakes),
                text
            )
        };
        self.touch_central_activity();

        let acquired_busy = self
            .central_busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok();
        let res = session
            .send(&prompt_to_send, &normalized_images, mode)
            .await;
        if let Err(err) = res {
            if acquired_busy {
                self.central_busy.store(false, Ordering::SeqCst);
            }
            return Err(err);
        }
        let disposition = res.unwrap();
        if disposition == PromptDisposition::Handled && acquired_busy {
            self.central_busy.store(false, Ordering::SeqCst);
        }
        Ok(disposition)
    }

    /// Starts a fresh central chat session with clean model context.
    pub async fn new_chat_session(self: &Arc<Self>) -> Result<ChatSessionRecord> {
        let _turn_guard = self.central_turn_lock.lock().await;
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
        self.central_dispatched_worker_this_turn
            .store(false, Ordering::SeqCst);
        self.consecutive_wake_turns.store(0, Ordering::SeqCst);
        self.wake_pause_notified.store(false, Ordering::SeqCst);
        {
            let mut q = self.pending_wakes.lock().expect("pending_wakes lock");
            q.items.clear();
            q.generation = q.generation.wrapping_add(1);
        }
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
        *self
            .central_usage_epoch
            .write()
            .expect("central_usage_epoch lock") = record.id.clone();
        let _ = self
            .store
            .set_preference(PREF_CENTRAL_USAGE_EPOCH, Some(&record.id));
        self.touch_central_activity();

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
    pub async fn spawn_worker(self: &Arc<Self>, req: SpawnWorkerRequest) -> Result<WorkerRecord> {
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

        let (default_worker_model, default_worker_thinking) = self.default_worker_model_config();
        let model = req
            .model
            .or(default_worker_model)
            .or_else(|| profile.model.clone());
        let thinking = req
            .thinking
            .or(default_worker_thinking)
            .or_else(|| profile.thinking.clone());
        let now = Utc::now().timestamp_millis();
        let initial_record = WorkerRecord {
            id: worker_id.clone(),
            label,
            profile_id: profile.id.clone(),
            runtime: runtime_id.clone(),
            model: model.clone(),
            thinking: thinking.clone(),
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

        let session_dir = self
            .config
            .data_dir
            .join("workers")
            .join(&worker_id)
            .join("sessions");
        std::fs::create_dir_all(&session_dir).with_context(|| {
            format!(
                "failed to create worker session dir '{}'",
                session_dir.display()
            )
        })?;

        let worker_home = self.worker_home_dir();
        std::fs::create_dir_all(&worker_home).with_context(|| {
            format!(
                "failed to create worker home directory '{}'",
                worker_home.display()
            )
        })?;

        let mut tool_policy = ToolPolicy::worker_scoped(profile.isolation.read_only, false);
        if let Some(allow) = &profile.tools.allow {
            tool_policy.allow_tools = Some(allow.clone());
        }
        if !profile.tools.deny.is_empty() {
            tool_policy.deny_tools = profile.tools.deny.clone();
        }

        let needs_cold_home_init =
            worker_home.join("settings.json").is_file() && !worker_home.join("npm").exists();
        let spec = SpawnSpec {
            runtime_id: runtime_id.clone(),
            role: AgentRole::Worker,
            cwd: req.cwd.as_ref().map(PathBuf::from),
            home_dir: Some(worker_home),
            session_dir: Some(session_dir),
            append_system_prompt: vec![
                profile.instructions.clone(),
                WORKER_REPORT_INSTRUCTIONS.to_string(),
            ],
            model,
            thinking,
            read_only: profile.isolation.read_only,
            load_context_files: profile.isolation.load_context_files,
            tool_policy,
            ..SpawnSpec::default()
        };

        let _cold_init_guard = if needs_cold_home_init {
            Some(self.worker_home_init_lock.lock().await)
        } else {
            None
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
                return Err(err);
            }
        };

        if let Ok(state) = session.get_state().await
            && let Some(session_file) = state.session_file.as_deref()
        {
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

        self.central_dispatched_worker_this_turn
            .store(true, Ordering::SeqCst);

        let running = self.store.update_worker_status_and_summary(
            &worker_id,
            WorkerStatus::Running,
            Some(&summarize_concisely(&format!("Working on: {}", req.task))),
        )?;
        self.broadcast(ServerMessage::WorkerUpdated {
            worker: running.clone(),
        });

        if let Err(err) = session.send(&prompt, &[], DeliveryMode::Default).await {
            self.live_workers
                .write()
                .expect("live_workers lock")
                .remove(&worker_id);
            self.worker_activity
                .write()
                .expect("worker_activity lock")
                .remove(&worker_id);
            self.worker_op_locks
                .write()
                .expect("worker_op_locks lock")
                .remove(&worker_id);
            let _ = session.shutdown().await;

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

    /// Fetches the worker record along with either the requested `event_seq` or the
    /// latest `assistant` message event persisted in SQLite.
    pub fn get_worker_result_event(
        &self,
        worker_id: &str,
        event_seq: Option<i64>,
    ) -> Result<(WorkerRecord, Option<WorkerEventRecord>)> {
        let worker = self
            .store
            .get_worker(worker_id)?
            .ok_or_else(|| anyhow!("worker '{worker_id}' not found"))?;
        let event = match event_seq {
            Some(seq) => self.store.get_worker_event_by_seq(worker_id, seq)?,
            None => self
                .store
                .get_latest_worker_message_event(worker_id, ChatRole::Assistant.as_str())?,
        };
        Ok((worker, event))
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

        let worker_home = self.worker_home_dir();
        std::fs::create_dir_all(&worker_home).with_context(|| {
            format!(
                "failed to create worker home directory '{}'",
                worker_home.display()
            )
        })?;

        let mut tool_policy = ToolPolicy::worker_scoped(profile.isolation.read_only, false);
        if let Some(allow) = &profile.tools.allow {
            tool_policy.allow_tools = Some(allow.clone());
        }
        if !profile.tools.deny.is_empty() {
            tool_policy.deny_tools = profile.tools.deny.clone();
        }

        let needs_cold_home_init =
            worker_home.join("settings.json").is_file() && !worker_home.join("npm").exists();
        let spec = SpawnSpec {
            runtime_id: worker.runtime.clone(),
            role: AgentRole::Worker,
            cwd: worker.cwd.as_ref().map(PathBuf::from),
            home_dir: Some(worker_home),
            session_dir: Some(session_dir),
            session_file,
            append_system_prompt: vec![
                profile.instructions.clone(),
                WORKER_REPORT_INSTRUCTIONS.to_string(),
            ],
            model: worker.model.clone().or_else(|| profile.model.clone()),
            thinking: worker.thinking.clone().or_else(|| profile.thinking.clone()),
            read_only: profile.isolation.read_only,
            load_context_files: profile.isolation.load_context_files,
            tool_policy,
            ..SpawnSpec::default()
        };

        let _cold_init_guard = if needs_cold_home_init {
            Some(self.worker_home_init_lock.lock().await)
        } else {
            None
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

    /// Sends a follow-up or steering message directly to a worker session from a user UI,
    /// automatically resuming a stopped, completed, or failed worker onto its saved session first.
    pub async fn send_worker_message(
        self: &Arc<Self>,
        worker_id: &str,
        text: &str,
        images: &[ImageAttachment],
        mode: DeliveryMode,
    ) -> Result<PromptDisposition> {
        self.send_worker_message_with_origin(worker_id, text, images, mode, TurnOrigin::DirectUser)
            .await
    }

    /// Sends a follow-up or steering message to a worker session with explicit [`TurnOrigin`].
    ///
    /// Turns initiated via [`TurnOrigin::DirectUser`] suppress proactive Central wake prompts
    /// when the worker settles, avoiding hidden Central turns during direct worker chats.
    pub async fn send_worker_message_with_origin(
        self: &Arc<Self>,
        worker_id: &str,
        text: &str,
        images: &[ImageAttachment],
        mode: DeliveryMode,
        origin: TurnOrigin,
    ) -> Result<PromptDisposition> {
        if origin == TurnOrigin::Central {
            self.central_dispatched_worker_this_turn
                .store(true, Ordering::SeqCst);
        }
        // Normalize images off the async executor and BEFORE resuming or mutating activity.
        let normalized_images = normalize_images_async(images).await?;

        let wlock = self.worker_lock(worker_id);
        let _worker_guard = wlock.lock().await;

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
            // User steering during an active Central-originated turn keeps Central as the owner
            // so Central still hears when the delegated task completes.
            let preserve_central_origin = mode == DeliveryMode::Steer
                && origin == TurnOrigin::DirectUser
                && entry.turn_active
                && entry.last_turn_origin == TurnOrigin::Central;
            if !preserve_central_origin {
                entry.last_turn_origin = origin;
            }
        }
        let payload = if normalized_images.is_empty() {
            json!({ "role": "user", "text": text })
        } else {
            json!({ "role": "user", "text": text, "image_count": normalized_images.len() })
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
        let disposition = session.send(text, &normalized_images, mode).await?;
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
            )
        {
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
        self.worker_op_locks
            .write()
            .expect("worker_op_locks lock")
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
        self.worker_op_locks
            .write()
            .expect("worker_op_locks lock")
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
        self.worker_op_locks
            .write()
            .expect("worker_op_locks lock")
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

        let central_prompt = self.config.central_system_prompt.trim();
        let central_model = self.store.get_preference(PREF_CENTRAL_MODEL).ok().flatten();
        let central_thinking = self
            .store
            .get_preference(PREF_CENTRAL_THINKING)
            .ok()
            .flatten();
        let spec = SpawnSpec {
            runtime_id: self.config.default_runtime.clone(),
            role: AgentRole::Central,
            cwd: Some(central_cwd),
            home_dir: Some(home_dir),
            session_dir: Some(session_dir),
            session_file: resume_file,
            system_prompt: if central_prompt.is_empty() {
                None
            } else {
                Some(self.config.central_system_prompt.clone())
            },
            model: central_model,
            thinking: central_thinking,
            load_context_files: false,
            tool_policy: ToolPolicy::central_orchestrator(),
            mcp_servers: self.config.central_mcp_servers.clone(),
            ..SpawnSpec::default()
        };

        let session = runtime.spawn(spec).await?;
        if let Ok(state) = session.get_state().await
            && let Some(session_file) = state.session_file.as_deref()
        {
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

    fn record_and_merge_central_usage(&self, mut usage: ContextUsage) -> ContextUsage {
        if let Some(totals) = usage.totals.as_ref() {
            let sid = self.active_chat_session_id();
            let epoch = self
                .central_usage_epoch
                .read()
                .expect("central_usage_epoch lock")
                .clone();
            let _ = self.store.upsert_usage_totals("chat_session", &sid, totals);
            let epoch_key = format!("{epoch}:{sid}");
            let _ = self
                .store
                .upsert_usage_totals("chat_epoch", &epoch_key, totals);
            if let Ok(summed) = self
                .store
                .sum_usage_totals_by_prefix("chat_epoch", &format!("{epoch}:"))
                && (summed.turns > 0
                    || summed.cost_usd > 0.0
                    || summed.input_tokens > 0
                    || summed.output_tokens > 0
                    || summed.cache_read_tokens > 0)
            {
                usage.totals = Some(summed);
            }
        }
        usage
    }

    fn record_and_merge_worker_usage(
        &self,
        worker_id: &str,
        mut usage: ContextUsage,
    ) -> ContextUsage {
        if let Some(totals) = usage.totals.as_ref() {
            let session_key = self
                .store
                .get_worker(worker_id)
                .ok()
                .flatten()
                .and_then(|w| w.session_ref)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "initial".to_string());
            let scope_id = format!("{worker_id}:{session_key}");
            let _ = self
                .store
                .upsert_usage_totals("worker_session", &scope_id, totals);
            if let Ok(summed) = self
                .store
                .sum_usage_totals_by_prefix("worker_session", &format!("{worker_id}:"))
                && (summed.turns > 0
                    || summed.cost_usd > 0.0
                    || summed.input_tokens > 0
                    || summed.output_tokens > 0
                    || summed.cache_read_tokens > 0)
            {
                usage.totals = Some(summed);
            }
        }
        usage
    }

    fn refresh_central_context_usage(self: &Arc<Self>, session: Arc<dyn AgentSession>) {
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            let Ok(Some(raw_usage)) = session.get_context_usage().await else {
                return;
            };
            let Some(mgr) = manager.upgrade() else {
                return;
            };
            let usage = mgr.record_and_merge_central_usage(raw_usage);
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
            let Ok(Some(raw_usage)) = session.get_context_usage().await else {
                return;
            };
            let Some(mgr) = manager.upgrade() else {
                return;
            };
            if mgr.store.get_worker(&worker_id).ok().flatten().is_none() {
                return;
            }
            let usage = mgr.record_and_merge_worker_usage(&worker_id, raw_usage);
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
                self.central_dispatched_worker_this_turn
                    .store(false, Ordering::SeqCst);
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
                self.touch_central_activity();
                // If Central settled cleanly without dispatching more worker work, this is not
                // a runaway ping-pong loop — reset the consecutive wake counter.
                if !aborted
                    && !self
                        .central_dispatched_worker_this_turn
                        .swap(false, Ordering::SeqCst)
                {
                    self.consecutive_wake_turns.store(0, Ordering::SeqCst);
                    self.wake_pause_notified.store(false, Ordering::SeqCst);
                }
                self.broadcast(ServerMessage::ChatEvent { event });

                let latest_usage = self.fetch_and_cache_central_usage(session).await;
                let current_tokens = latest_usage.as_ref().and_then(|u| u.tokens);

                let _turn_guard = self.central_turn_lock.lock().await;
                if !aborted && !self.central_busy.load(Ordering::SeqCst) {
                    let fallback_cwd = self.central_fallback_cwd();
                    let caps = self.runtime_capabilities(&self.config.default_runtime);
                    match self
                        .rotator
                        .maybe_rotate_central(
                            session,
                            &self.store,
                            &self.config.default_runtime,
                            &fallback_cwd,
                            current_tokens,
                            false,
                            caps,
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
                            self.refresh_central_context_usage(Arc::clone(session));
                        }
                        Ok(false) => {}
                        Err(err) => warn!(error = %err, "central session rotation failed"),
                    }
                }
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
                    // Clear prior turn's raw response so an empty/errored turn never replays stale text.
                    entry.last_assistant_raw = None;
                    entry.last_assistant_event_seq = None;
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
                    let persisted_seq = self
                        .store
                        .append_worker_event(
                            worker_id,
                            WorkerEventKind::Message,
                            &json!({ "role": role.as_str(), "text": text }),
                        )
                        .ok()
                        .map(|ev| ev.seq);
                    if *role == ChatRole::Assistant {
                        let parsed = report::parse_worker_report(text);
                        let summary =
                            parsed.concise_summary(text, SUMMARY_MAX_LINES, SUMMARY_MAX_CHARS);
                        {
                            let mut map =
                                self.worker_activity.write().expect("worker_activity lock");
                            let entry = map.entry(worker_id.to_string()).or_default();
                            entry.last_assistant_summary = Some(summary.clone());
                            entry.last_assistant_raw = Some(text.clone());
                            entry.last_assistant_event_seq = persisted_seq;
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
                        )
                    {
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
                    Some(&summarize_concisely(&format!(
                        "Waiting for input: {prompt}"
                    ))),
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
                let (
                    active_subagents,
                    active_jobs,
                    bg_total,
                    last_assistant_summary,
                    last_assistant_raw,
                    last_assistant_event_seq,
                    last_turn_origin,
                ) = {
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
                        entry.last_assistant_raw.clone(),
                        entry.last_assistant_event_seq,
                        entry.last_turn_origin,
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
                            if !*aborted && last_turn_origin == TurnOrigin::Central {
                                self.wake_central_for_worker(
                                    &updated,
                                    "finished its turn",
                                    last_assistant_raw.as_deref(),
                                    last_assistant_event_seq,
                                );
                            }
                        }
                    }
                }
                let should_check_rotation = !*aborted && bg_total == 0 && open_inputs.is_empty();
                self.refresh_worker_usage_and_maybe_rotate(
                    worker_id.to_string(),
                    Arc::clone(session),
                    should_check_rotation,
                );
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
                    )
                {
                    self.broadcast(ServerMessage::WorkerUpdated { worker: updated });
                }
            }
            AgentStreamEvent::Exited { code } => {
                let (last_assistant_raw, last_assistant_event_seq, last_turn_origin) = {
                    let mut map = self.live_workers.write().expect("live_workers lock");
                    if map.get(worker_id).is_some_and(|s| Arc::ptr_eq(s, session)) {
                        map.remove(worker_id);
                        self.worker_activity
                            .write()
                            .expect("worker_activity lock")
                            .remove(worker_id)
                            .map(|e| {
                                (
                                    e.last_assistant_raw,
                                    e.last_assistant_event_seq,
                                    e.last_turn_origin,
                                )
                            })
                            .unwrap_or((None, None, TurnOrigin::Central))
                    } else {
                        (None, None, TurnOrigin::Central)
                    }
                };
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
                                // Always inform Central on worker failure so crashes never go silently unobserved.
                                self.wake_central_for_worker(&updated, "failed", None, None);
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
                                if last_turn_origin == TurnOrigin::Central {
                                    self.wake_central_for_worker(
                                        &updated,
                                        "completed",
                                        last_assistant_raw.as_deref(),
                                        last_assistant_event_seq,
                                    );
                                }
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

    fn finalize_debounced_background_idle(self: &Arc<Self>, worker_id: &str, expected_gen: u64) {
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let (
            last_assistant_summary,
            last_assistant_raw,
            last_assistant_event_seq,
            last_turn_origin,
        ) = {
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
            (
                entry.last_assistant_summary.clone(),
                entry.last_assistant_raw.clone(),
                entry.last_assistant_event_seq,
                entry.last_turn_origin,
            )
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
            if last_turn_origin == TurnOrigin::Central {
                self.wake_central_for_worker(
                    &updated,
                    "finished its turn",
                    last_assistant_raw.as_deref(),
                    last_assistant_event_seq,
                );
            }
            if let Ok(session) = self.get_live_worker(worker_id) {
                self.refresh_worker_usage_and_maybe_rotate(worker_id.to_string(), session, true);
            }
        }
    }

    fn wake_central_for_worker(
        self: &Arc<Self>,
        worker: &WorkerRecord,
        outcome: &str,
        raw_result: Option<&str>,
        event_seq: Option<i64>,
    ) {
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let cleaned_raw = raw_result
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let fallback_summary = {
            let s = summarize_concisely(&worker.latest_summary);
            if s.is_empty() { "none".to_string() } else { s }
        };

        let pending = PendingWake {
            worker_id: worker.id.clone(),
            label: worker.label.clone(),
            profile_id: worker.profile_id.clone(),
            status: worker.status,
            outcome: outcome.to_string(),
            raw_result: cleaned_raw,
            fallback_summary,
            event_seq,
        };

        let flush_gen = {
            let mut q = self.pending_wakes.lock().expect("pending_wakes lock");
            // Replace any earlier buffered update for the same worker so Central sees only the latest state.
            q.items.retain(|item| item.worker_id != pending.worker_id);
            q.items.push(pending);
            q.generation = q.generation.wrapping_add(1);
            q.generation
        };

        let debounce = self.wake_debounce();
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            if !debounce.is_zero() {
                tokio::time::sleep(debounce).await;
            }
            let Some(mgr) = manager.upgrade() else {
                return;
            };
            mgr.flush_pending_wakes(flush_gen).await;
        });
    }

    async fn flush_pending_wakes(self: &Arc<Self>, expected_gen: u64) {
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        // Check loop guard BEFORE draining items so suppressed updates are retained
        // and delivered on the user's next prompt rather than silently discarded.
        let current_wakes = self.consecutive_wake_turns.load(Ordering::SeqCst);
        if current_wakes >= MAX_CONSECUTIVE_WAKE_TURNS {
            let pending_count = {
                let q = self.pending_wakes.lock().expect("pending_wakes lock");
                if q.generation != expected_gen || q.items.is_empty() {
                    return;
                }
                q.items.len()
            };
            warn!(
                consecutive_wake_turns = current_wakes,
                pending_count,
                "pausing proactive worker wakes after reaching consecutive wake loop limit"
            );
            if !self.wake_pause_notified.swap(true, Ordering::SeqCst) {
                self.emit_central_notice(
                    "central",
                    format!(
                        "⚠ Notificaciones automáticas a Central pausadas tras {} turnos consecutivos ({} pendientes). Enviá un mensaje para reanudar.",
                        MAX_CONSECUTIVE_WAKE_TURNS, pending_count
                    ),
                );
            }
            return;
        }

        let _turn_guard = self.central_turn_lock.lock().await;
        let maybe_session = self.central_session.lock().await.clone();
        let Some(central_session) = maybe_session else {
            return;
        };
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }

        let batch = {
            let mut q = self.pending_wakes.lock().expect("pending_wakes lock");
            if q.generation != expected_gen || q.items.is_empty() {
                return;
            }
            std::mem::take(&mut q.items)
        };

        // Also check idle-TTL rotation before wake-driven turns so returning wakes do not
        // rewrite a cold window either.
        self.maybe_rotate_central_after_idle(&central_session).await;

        let wake_prompt = format_batched_wake_prompt(&batch);
        let mode = if self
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
                self.consecutive_wake_turns.fetch_add(1, Ordering::SeqCst);
                self.touch_central_activity();
                if mode == DeliveryMode::Default {
                    self.central_busy.store(false, Ordering::SeqCst);
                }
            }
            Ok(_) => {
                self.consecutive_wake_turns.fetch_add(1, Ordering::SeqCst);
                self.touch_central_activity();
            }
            Err(err) => {
                if mode == DeliveryMode::Default {
                    self.central_busy.store(false, Ordering::SeqCst);
                }
                warn!(
                    batch_len = batch.len(),
                    error = %err,
                    "failed to send proactive worker update wake prompt to central session"
                );
            }
        }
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

    fn central_fallback_cwd(&self) -> PathBuf {
        self.config
            .central_cwd
            .clone()
            .unwrap_or_else(|| self.config.data_dir.join("central").join("vesapa-central"))
    }

    async fn fetch_and_cache_central_usage(
        &self,
        session: &Arc<dyn AgentSession>,
    ) -> Option<ContextUsage> {
        let Ok(Some(raw_usage)) = session.get_context_usage().await else {
            return self.central_context_usage();
        };
        let usage = self.record_and_merge_central_usage(raw_usage);
        let changed = {
            let mut guard = self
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
            self.broadcast(ServerMessage::ChatContextUsage {
                usage: Some(usage.clone()),
            });
        }
        Some(usage)
    }

    async fn maybe_rotate_central_after_idle(self: &Arc<Self>, session: &Arc<dyn AgentSession>) {
        let limits = self.rotator.limits();
        if limits.idle_ttl_secs == 0 || self.central_busy.load(Ordering::SeqCst) {
            return;
        }
        let idle_elapsed = {
            let guard = self
                .central_last_activity
                .read()
                .expect("central_last_activity lock");
            guard.and_then(|t| SystemTime::now().duration_since(t).ok())
        };
        let Some(elapsed) = idle_elapsed else {
            return;
        };
        if elapsed < Duration::from_secs(limits.idle_ttl_secs) {
            return;
        }
        let tokens = match self.central_context_usage().and_then(|u| u.tokens) {
            Some(t) => t,
            None => self
                .fetch_and_cache_central_usage(session)
                .await
                .and_then(|u| u.tokens)
                .unwrap_or(0),
        };
        if tokens < limits.idle_rotate_min_tokens {
            return;
        }
        let fallback_cwd = self.central_fallback_cwd();
        let caps = self.runtime_capabilities(&self.config.default_runtime);
        if let Ok(true) = self
            .rotator
            .maybe_rotate_central(
                session,
                &self.store,
                &self.config.default_runtime,
                &fallback_cwd,
                Some(tokens),
                true,
                caps,
            )
            .await
            && let Ok(Some(active)) = self.store.get_active_chat_session()
        {
            *self
                .central_session_id
                .write()
                .expect("central_session_id lock") = active.id;
            self.refresh_central_context_usage(Arc::clone(session));
        }
    }

    fn refresh_worker_usage_and_maybe_rotate(
        self: &Arc<Self>,
        worker_id: String,
        session: Arc<dyn AgentSession>,
        check_rotation: bool,
    ) {
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            let raw_usage = session.get_context_usage().await.ok().flatten();
            let Some(mgr) = manager.upgrade() else {
                return;
            };
            if mgr.store.get_worker(&worker_id).ok().flatten().is_none() {
                return;
            }
            let current_tokens = raw_usage.as_ref().and_then(|u| u.tokens);
            if let Some(raw) = raw_usage {
                let u = mgr.record_and_merge_worker_usage(&worker_id, raw);
                let changed = {
                    let mut guard = mgr
                        .worker_context_usage
                        .write()
                        .expect("worker_context_usage lock");
                    if guard.get(&worker_id) != Some(&u) {
                        guard.insert(worker_id.clone(), u.clone());
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    mgr.broadcast(ServerMessage::WorkerContextUsage {
                        worker_id: worker_id.clone(),
                        usage: u,
                    });
                }
            }
            if check_rotation {
                // Serialize against send_worker_message_with_origin so switch_session can never
                // race with and abort a freshly sent prompt.
                let wlock = mgr.worker_lock(&worker_id);
                let _worker_guard = wlock.lock().await;

                let still_same_live = mgr
                    .live_workers
                    .read()
                    .expect("live_workers lock")
                    .get(&worker_id)
                    .is_some_and(|s| Arc::ptr_eq(s, &session));
                if !still_same_live {
                    return;
                }
                let still_idle = {
                    let map = mgr.worker_activity.read().expect("worker_activity lock");
                    map.get(&worker_id).is_none_or(|e| {
                        !e.turn_active && e.active_subagents.saturating_add(e.active_jobs) == 0
                    })
                };
                if !still_idle {
                    return;
                }
                if !mgr
                    .store
                    .list_open_pending_inputs(Some(&worker_id))
                    .unwrap_or_default()
                    .is_empty()
                {
                    return;
                }

                let worker_rec = mgr.store.get_worker(&worker_id).ok().flatten();
                let fallback_cwd = worker_rec
                    .as_ref()
                    .and_then(|w| w.cwd.as_deref().map(PathBuf::from))
                    .unwrap_or_else(|| mgr.config.data_dir.join("workers").join(&worker_id));
                let caps = worker_rec
                    .as_ref()
                    .map(|w| mgr.runtime_capabilities(&w.runtime))
                    .unwrap_or_default();
                match mgr
                    .rotator
                    .maybe_rotate_worker(
                        &session,
                        &mgr.store,
                        &worker_id,
                        &fallback_cwd,
                        current_tokens,
                        caps,
                    )
                    .await
                {
                    Ok(true) => {
                        mgr.refresh_worker_context_usage(worker_id, session);
                    }
                    Ok(false) => {}
                    Err(err) => {
                        warn!(worker_id = %worker_id, error = %err, "worker rotation failed")
                    }
                }
            }
        });
    }

    fn runtime_capabilities(&self, runtime_id: &str) -> RuntimeCapabilities {
        self.runtimes
            .get(runtime_id)
            .map(|r| r.capabilities())
            .unwrap_or_default()
    }

    fn touch_central_activity(&self) {
        let now = SystemTime::now();
        *self
            .central_last_activity
            .write()
            .expect("central_last_activity lock") = Some(now);
        if let Ok(dur) = now.duration_since(UNIX_EPOCH) {
            let ms = dur.as_millis().to_string();
            let _ = self
                .store
                .set_preference(PREF_CENTRAL_LAST_ACTIVITY_MS, Some(&ms));
        }
    }

    fn worker_lock(&self, worker_id: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self.worker_op_locks.write().expect("worker_op_locks lock");
        Arc::clone(
            guard
                .entry(worker_id.to_string())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    fn worker_home_dir(&self) -> PathBuf {
        self.config.data_dir.join("workers").join("home")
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

fn split_provider_model(canonical: &str) -> (&str, &str) {
    match canonical.split_once('/') {
        Some((provider, model_id)) if !provider.is_empty() && !model_id.is_empty() => {
            (provider, model_id)
        }
        _ => ("", canonical),
    }
}

async fn normalize_images_async(images: &[ImageAttachment]) -> Result<Vec<ImageAttachment>> {
    if images.is_empty() {
        return Ok(Vec::new());
    }
    let owned = images.to_vec();
    tokio::task::spawn_blocking(move || images::normalize_images(&owned))
        .await
        .context("image normalization worker panicked")?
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

fn render_pending_wake_body(w: &PendingWake, max_chars: usize) -> (String, Option<String>) {
    let Some(raw) = w.raw_result.as_deref() else {
        return (w.fallback_summary.clone(), None);
    };
    let rendered = report::render_for_wake(raw, max_chars);
    if !rendered.truncated {
        return (rendered.body, None);
    }

    let seq_suffix = w
        .event_seq
        .map(|s| format!(", event_seq={s}"))
        .unwrap_or_default();
    let fetch_hint = if let Some(first_omitted) = rendered.omitted_sections.first() {
        let example_section = first_omitted
            .strip_suffix(" (partial)")
            .unwrap_or(first_omitted);
        format!(
            "omitted/partial sections: {}. Call `agent_result(worker_id=\"{}\", section=\"{}\")` (or omit `section` with `offset`)",
            rendered.omitted_sections.join(", "),
            w.worker_id,
            example_section,
        )
    } else if let Some(next_offset) = rendered.next_offset {
        format!(
            "call `agent_result(worker_id=\"{}\", offset={})`",
            w.worker_id, next_offset
        )
    } else {
        format!("call `agent_result(worker_id=\"{}\")`", w.worker_id)
    };

    let note = format!(
        "[Truncated: full worker response is {} chars{seq_suffix}; {fetch_hint} to read the rest from daemon storage. Do NOT call `agent_message` to ask the worker to resend it.]",
        rendered.total_chars
    );
    (rendered.body, Some(note))
}

fn format_batched_wake_prompt(batch: &[PendingWake]) -> String {
    if batch.len() == 1 {
        let w = &batch[0];
        let (body, truncation_note) = render_pending_wake_body(w, WAKE_RESULT_MAX_CHARS);
        let note_block = truncation_note
            .map(|n| format!("\n\n{n}"))
            .unwrap_or_default();
        return format!(
            "[Worker update] Worker '{}' (id={}, profile={}, status={}) {}.\nResult:\n{}{}\n\nRelay this concisely to the user in their language without calling agent_status or agent_output unless essential details are missing or an error needs investigation.",
            w.label,
            w.worker_id,
            w.profile_id,
            w.status.as_str(),
            w.outcome,
            body,
            note_block,
        );
    }

    let mut out = format!("[Worker update] {} worker updates:\n", batch.len());
    for w in batch {
        let (body, truncation_note) = render_pending_wake_body(w, WAKE_BATCH_ITEM_MAX_CHARS);
        out.push_str(&format!(
            "\n- Worker '{}' (id={}, profile={}, status={}) {}:\n  {}\n",
            w.label,
            w.worker_id,
            w.profile_id,
            w.status.as_str(),
            w.outcome,
            body.replace('\n', "\n  "),
        ));
        if let Some(note) = truncation_note {
            out.push_str(&format!("  {note}\n"));
        }
    }
    out.push_str("\nRelay these updates concisely to the user in their language without calling agent_status or agent_output unless essential details are missing.");
    out
}
