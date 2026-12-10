use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::str::FromStr;

pub const PROTOCOL_VERSION: &str = "1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryMode {
    #[default]
    Default,
    Steer,
    FollowUp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub mime_type: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerStatus {
    Starting,
    Running,
    WaitingInput,
    Idle,
    Paused,
    HandedOff,
    Completed,
    Failed,
    Stopped,
}

impl WorkerStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::WaitingInput => "waiting_input",
            Self::Idle => "idle",
            Self::Paused => "paused",
            Self::HandedOff => "handed_off",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Stopped)
    }
}

impl FromStr for WorkerStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "starting" => Ok(Self::Starting),
            "running" => Ok(Self::Running),
            "waiting_input" => Ok(Self::WaitingInput),
            "idle" => Ok(Self::Idle),
            "paused" => Ok(Self::Paused),
            "handed_off" => Ok(Self::HandedOff),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "stopped" => Ok(Self::Stopped),
            other => Err(format!("unknown worker status: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerRecord {
    pub id: String,
    pub label: String,
    pub profile_id: String,
    pub runtime: String,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    pub cwd: Option<String>,
    pub status: WorkerStatus,
    pub session_ref: Option<String>,
    pub latest_summary: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerEventKind {
    State,
    Milestone,
    Message,
    Tool,
    Error,
    InputRequest,
    InputResponse,
}

impl WorkerEventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Milestone => "milestone",
            Self::Message => "message",
            Self::Tool => "tool",
            Self::Error => "error",
            Self::InputRequest => "input_request",
            Self::InputResponse => "input_response",
        }
    }
}

impl FromStr for WorkerEventKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "state" => Ok(Self::State),
            "milestone" => Ok(Self::Milestone),
            "message" => Ok(Self::Message),
            "tool" => Ok(Self::Tool),
            "error" => Ok(Self::Error),
            "input_request" => Ok(Self::InputRequest),
            "input_response" => Ok(Self::InputResponse),
            other => Err(format!("unknown worker event kind: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerEventRecord {
    pub id: i64,
    pub worker_id: String,
    pub seq: i64,
    pub kind: WorkerEventKind,
    pub payload: Value,
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingInputKind {
    Confirm,
    Select,
    Input,
}

impl PendingInputKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Confirm => "confirm",
            Self::Select => "select",
            Self::Input => "input",
        }
    }
}

impl FromStr for PendingInputKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "confirm" => Ok(Self::Confirm),
            "select" => Ok(Self::Select),
            "input" => Ok(Self::Input),
            other => Err(format!("unknown pending input kind: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingInputStatus {
    Open,
    Answered,
    Cancelled,
}

impl PendingInputStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Answered => "answered",
            Self::Cancelled => "cancelled",
        }
    }
}

impl FromStr for PendingInputStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "open" => Ok(Self::Open),
            "answered" => Ok(Self::Answered),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(format!("unknown pending input status: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingInputRecord {
    pub id: String,
    pub worker_id: String,
    pub kind: PendingInputKind,
    pub prompt: String,
    pub options: Option<Vec<String>>,
    pub status: PendingInputStatus,
    pub answer: Option<Value>,
    pub created_at: i64,
    pub resolved_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputResponse {
    Confirmed { confirmed: bool },
    Selected { value: String },
    Text { value: String },
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    User,
    Assistant,
    SystemNotice,
}

impl ChatRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::SystemNotice => "system_notice",
        }
    }
}

impl FromStr for ChatRole {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "user" => Ok(Self::User),
            "assistant" => Ok(Self::Assistant),
            "system_notice" => Ok(Self::SystemNotice),
            other => Err(format!("unknown chat role: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSessionRecord {
    pub id: String,
    pub seq: i64,
    pub runtime: String,
    pub session_ref: Option<String>,
    pub handoff_summary: Option<String>,
    pub active: bool,
    pub created_at: i64,
    pub rotated_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: i64,
    pub session_id: String,
    pub role: ChatRole,
    pub content: Value,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub runtime: String,
    pub model: Option<String>,
    pub read_only: bool,
}

/// Cumulative token and USD spend reported by an agent session or ledger.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageTotals {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub cost_usd: f64,
    #[serde(default)]
    pub turns: u64,
}

/// Runtime-agnostic descriptor for a selectable model offered by an agent runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// Canonical model identifier (e.g. `claude-bridge/claude-sonnet-5-5`).
    pub id: String,
    /// Provider prefix within the runtime (e.g. `claude-bridge`, `openai-codex`).
    pub provider: String,
    /// Provider-local model identifier (e.g. `claude-sonnet-5-5`).
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(default)]
    pub supports_thinking: bool,
    #[serde(default)]
    pub supports_images: bool,
    #[serde(default)]
    pub thinking_levels: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContextUsage {
    #[serde(default)]
    pub tokens: Option<u64>,
    pub context_window: u64,
    #[serde(default)]
    pub percent: Option<f64>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totals: Option<UsageTotals>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentStreamEvent {
    RunStart,
    TextDelta {
        delta: String,
    },
    ThinkingDelta {
        delta: String,
    },
    ToolStart {
        call_id: String,
        tool_name: String,
        args: Value,
    },
    ToolUpdate {
        call_id: String,
        tool_name: String,
        content: String,
    },
    ToolEnd {
        call_id: String,
        tool_name: String,
        is_error: bool,
        output: String,
        duration_ms: Option<u64>,
    },
    MessageEnd {
        role: ChatRole,
        text: String,
    },
    TurnSettled {
        aborted: bool,
    },
    BackgroundActivity {
        active_subagents: usize,
        active_jobs: usize,
        summary: Option<String>,
    },
    NeedsInput {
        request_id: String,
        input_kind: PendingInputKind,
        prompt: String,
        options: Option<Vec<String>>,
    },
    CompactionStart,
    CompactionEnd {
        summary: Option<String>,
    },
    Error {
        message: String,
    },
    Exited {
        code: Option<i32>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ClientMessage {
    #[serde(rename = "auth")]
    Auth { token: String },
    #[serde(rename = "chat.send")]
    ChatSend {
        text: String,
        #[serde(default)]
        images: Vec<ImageAttachment>,
        #[serde(default)]
        delivery_mode: DeliveryMode,
    },
    #[serde(rename = "chat.abort")]
    ChatAbort,
    #[serde(rename = "chat.new_session")]
    ChatNewSession,
    #[serde(rename = "chat.history")]
    ChatHistory {
        #[serde(default)]
        cursor: Option<i64>,
        #[serde(default)]
        limit: Option<usize>,
    },
    #[serde(rename = "chat.respond_input")]
    ChatRespondInput {
        request_id: String,
        response: InputResponse,
    },
    #[serde(rename = "worker.list")]
    WorkerList,
    #[serde(rename = "worker.subscribe")]
    WorkerSubscribe { worker_id: String },
    #[serde(rename = "worker.unsubscribe")]
    WorkerUnsubscribe { worker_id: String },
    #[serde(rename = "worker.send")]
    WorkerSend {
        worker_id: String,
        text: String,
        #[serde(default)]
        images: Vec<ImageAttachment>,
        #[serde(default)]
        delivery_mode: DeliveryMode,
    },
    #[serde(rename = "worker.abort")]
    WorkerAbort { worker_id: String },
    #[serde(rename = "worker.stop")]
    WorkerStop { worker_id: String },
    #[serde(rename = "worker.resume")]
    WorkerResume { worker_id: String },
    #[serde(rename = "worker.dismiss")]
    WorkerDismiss { worker_id: String },
    #[serde(rename = "worker.respond_input")]
    WorkerRespondInput {
        worker_id: String,
        request_id: String,
        response: InputResponse,
    },
    #[serde(rename = "profile.list")]
    ProfileList,
    #[serde(rename = "model.list")]
    ModelList {
        #[serde(default)]
        runtime: Option<String>,
    },
    #[serde(rename = "chat.set_model")]
    ChatSetModel {
        model: String,
        #[serde(default)]
        thinking: Option<String>,
    },
    #[serde(rename = "worker.set_model")]
    WorkerSetModel {
        worker_id: String,
        model: String,
        #[serde(default)]
        thinking: Option<String>,
    },
    #[serde(rename = "defaults.set_worker_model")]
    DefaultsSetWorkerModel {
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        thinking: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ServerMessage {
    #[serde(rename = "auth.ok")]
    AuthOk { version: String, daemon_id: String },
    #[serde(rename = "auth.error")]
    AuthError { message: String },
    #[serde(rename = "chat.snapshot")]
    ChatSnapshot {
        session_id: String,
        messages: Vec<ChatMessage>,
        has_more: bool,
        next_cursor: Option<i64>,
    },
    #[serde(rename = "chat.event")]
    ChatEvent { event: AgentStreamEvent },
    #[serde(rename = "chat.context_usage")]
    ChatContextUsage { usage: Option<ContextUsage> },
    #[serde(rename = "chat.needs_input")]
    ChatNeedsInput {
        request_id: String,
        kind: PendingInputKind,
        prompt: String,
        options: Option<Vec<String>>,
    },
    #[serde(rename = "chat.input_resolved")]
    ChatInputResolved {
        request_id: String,
        status: PendingInputStatus,
    },
    #[serde(rename = "worker.snapshot")]
    WorkerSnapshot {
        workers: Vec<WorkerRecord>,
        pending_inputs: Vec<PendingInputRecord>,
    },
    #[serde(rename = "worker.updated")]
    WorkerUpdated { worker: WorkerRecord },
    #[serde(rename = "worker.context_usage")]
    WorkerContextUsage {
        worker_id: String,
        usage: ContextUsage,
    },
    #[serde(rename = "worker.dismissed")]
    WorkerDismissed { worker_id: String },
    #[serde(rename = "worker.history")]
    WorkerHistory {
        worker_id: String,
        events: Vec<WorkerEventRecord>,
    },
    #[serde(rename = "worker.event")]
    WorkerEvent {
        worker_id: String,
        event: AgentStreamEvent,
    },
    #[serde(rename = "worker.needs_input")]
    WorkerNeedsInput { input: PendingInputRecord },
    #[serde(rename = "worker.input_resolved")]
    WorkerInputResolved {
        worker_id: String,
        request_id: String,
        status: PendingInputStatus,
    },
    #[serde(rename = "profile.snapshot")]
    ProfileSnapshot { profiles: Vec<ProfileSummary> },
    #[serde(rename = "model.snapshot")]
    ModelSnapshot {
        runtime: String,
        models: Vec<ModelInfo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        central_model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        central_thinking: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_worker_model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_worker_thinking: Option<String>,
    },
    #[serde(rename = "chat.model_updated")]
    ChatModelUpdated {
        runtime: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinking: Option<String>,
    },
    #[serde(rename = "error")]
    Error { code: String, message: String },
}
