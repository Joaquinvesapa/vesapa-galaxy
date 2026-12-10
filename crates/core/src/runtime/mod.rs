//! Runtime-agnostic agent adapter traits and Phase 1 Pi RPC implementation.

pub mod pi_rpc;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use orchestrator_protocol::{
    AgentStreamEvent, ContextUsage, DeliveryMode, ImageAttachment, InputResponse, ModelInfo,
};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

pub use pi_rpc::{PiRpcRuntime, PiRpcSession};

/// Transport configuration for a single MCP server written to an agent's isolated `mcp.json`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "snake_case")]
pub enum McpTransport {
    Http {
        url: String,
        #[serde(default)]
        headers: HashMap<String, String>,
    },
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: HashMap<String, String>,
        #[serde(default)]
        cwd: Option<PathBuf>,
    },
}

impl fmt::Debug for McpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http { url, headers } => {
                let redacted_headers: BTreeMap<&str, &str> = headers
                    .keys()
                    .map(|k| (k.as_str(), "<redacted>"))
                    .collect();
                f.debug_struct("Http")
                    .field("url", url)
                    .field("headers", &redacted_headers)
                    .finish()
            }
            Self::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                let redacted_env: BTreeMap<&str, &str> = env
                    .keys()
                    .map(|k| (k.as_str(), "<redacted>"))
                    .collect();
                f.debug_struct("Stdio")
                    .field("command", command)
                    .field("args", args)
                    .field("env", &redacted_env)
                    .field("cwd", cwd)
                    .finish()
            }
        }
    }
}

/// Declarative MCP server entry attached to a spawned agent session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub name: String,
    #[serde(flatten)]
    pub transport: McpTransport,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub exposure: Option<String>,
}

impl McpServerConfig {
    /// Create a streamable HTTP MCP server entry without auth headers.
    pub fn http(name: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            transport: McpTransport::Http {
                url: url.into(),
                headers: HashMap::new(),
            },
            description: None,
            exposure: None,
        }
    }

    /// Create a streamable HTTP MCP server entry authenticated with a bearer token.
    pub fn http_bearer(
        name: impl Into<String>,
        url: impl Into<String>,
        bearer_token: impl AsRef<str>,
    ) -> Self {
        let mut headers = HashMap::new();
        headers.insert(
            "Authorization".to_string(),
            format!("Bearer {}", bearer_token.as_ref()),
        );
        Self {
            name: name.into(),
            transport: McpTransport::Http {
                url: url.into(),
                headers,
            },
            description: None,
            exposure: None,
        }
    }

    /// Sets how the runtime exposes this MCP server's tools (e.g. `"direct"`, `"deferred"`, `"codemode"`).
    pub fn with_exposure(mut self, exposure: impl Into<String>) -> Self {
        self.exposure = Some(exposure.into());
        self
    }

    /// Create a stdio MCP server entry.
    pub fn stdio(
        name: impl Into<String>,
        command: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        Self {
            name: name.into(),
            transport: McpTransport::Stdio {
                command: command.into(),
                args,
                env: HashMap::new(),
                cwd: None,
            },
            description: None,
            exposure: None,
        }
    }
}

/// Disposition reported by the runtime when accepting a prompt submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptDisposition {
    Started,
    Queued,
    Handled,
}

impl FromStr for PromptDisposition {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "started" => Ok(Self::Started),
            "queued" => Ok(Self::Queued),
            "handled" => Ok(Self::Handled),
            other => Err(format!("unknown prompt disposition: {other}")),
        }
    }
}

/// Logical role of an agent session; lets each [`AgentRuntime`] adapter apply
/// engine-appropriate defaults without leaking runtime flags into core logic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    Central,
    #[default]
    Worker,
}

/// Built-in coding tool surface requested for a spawned session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuiltinToolAccess {
    None,
    ReadOnly,
    #[default]
    Full,
}

/// Runtime-agnostic tool, extension, and harness isolation policy.
///
/// Adapters translate these semantic flags into engine-specific tool allowlists
/// (e.g. Pi's lowercase `read/bash/ask_user*` vs Claude Code's `Read/Bash/AskUserQuestion`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPolicy {
    pub builtins: BuiltinToolAccess,
    #[serde(default)]
    pub allow_tools: Option<Vec<String>>,
    #[serde(default)]
    pub deny_tools: Vec<String>,
    #[serde(default)]
    pub allow_mcp: bool,
    #[serde(default)]
    pub allow_memory: bool,
    #[serde(default)]
    pub allow_user_input: bool,
    #[serde(default)]
    pub allow_skills: bool,
    #[serde(default)]
    pub allow_prompt_templates: bool,
    #[serde(default)]
    pub allow_themes: bool,
    #[serde(default)]
    pub allow_nested_subagents: bool,
}

impl Default for ToolPolicy {
    fn default() -> Self {
        Self {
            builtins: BuiltinToolAccess::Full,
            allow_tools: None,
            deny_tools: Vec::new(),
            allow_mcp: true,
            allow_memory: true,
            allow_user_input: true,
            allow_skills: true,
            allow_prompt_templates: true,
            allow_themes: true,
            allow_nested_subagents: true,
        }
    }
}

impl ToolPolicy {
    /// Lean policy for Central: no built-in coding tools, no skills/templates/themes,
    /// no nested subagents, only orchestration MCP + memory + interactive user-input tools.
    pub fn central_orchestrator() -> Self {
        Self {
            builtins: BuiltinToolAccess::None,
            allow_tools: None,
            deny_tools: Vec::new(),
            allow_mcp: true,
            allow_memory: true,
            allow_user_input: true,
            allow_skills: false,
            allow_prompt_templates: false,
            allow_themes: false,
            allow_nested_subagents: false,
        }
    }

    /// Lean policy for an isolated worker: scoped coding tools + user-input dialogs only,
    /// no user MCP schema bleed unless explicitly attached, no skills/templates/nested subagents.
    pub fn worker_scoped(read_only: bool, has_mcp_servers: bool) -> Self {
        Self {
            builtins: if read_only {
                BuiltinToolAccess::ReadOnly
            } else {
                BuiltinToolAccess::Full
            },
            allow_tools: None,
            deny_tools: Vec::new(),
            allow_mcp: has_mcp_servers,
            allow_memory: false,
            allow_user_input: true,
            allow_skills: false,
            allow_prompt_templates: false,
            allow_themes: false,
            allow_nested_subagents: false,
        }
    }
}

/// Capabilities supported by an [`AgentRuntime`] implementation (e.g. `gentle-shell`, `claude-code`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeCapabilities {
    pub supports_live_model_switch: bool,
    pub supports_thinking_levels: bool,
    pub supports_session_switch: bool,
    pub supports_compact: bool,
}

impl Default for RuntimeCapabilities {
    fn default() -> Self {
        Self {
            supports_live_model_switch: true,
            supports_thinking_levels: true,
            supports_session_switch: true,
            supports_compact: true,
        }
    }
}

/// Runtime-agnostic specification for spawning or resuming an agent session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnSpec {
    pub runtime_id: String,
    pub role: AgentRole,
    pub binary: Option<String>,
    pub extra_args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
    pub session_dir: Option<PathBuf>,
    pub session_file: Option<PathBuf>,
    pub system_prompt: Option<String>,
    pub append_system_prompt: Vec<String>,
    pub model: Option<String>,
    pub thinking: Option<String>,
    pub read_only: bool,
    pub load_context_files: bool,
    pub tool_policy: ToolPolicy,
    pub mcp_servers: Vec<McpServerConfig>,
    pub env: HashMap<String, String>,
}

impl Default for SpawnSpec {
    fn default() -> Self {
        Self {
            runtime_id: "gentle-shell".to_string(),
            role: AgentRole::Worker,
            binary: None,
            extra_args: Vec::new(),
            cwd: None,
            home_dir: None,
            session_dir: None,
            session_file: None,
            system_prompt: None,
            append_system_prompt: Vec::new(),
            model: None,
            thinking: None,
            read_only: false,
            load_context_files: true,
            tool_policy: ToolPolicy::default(),
            mcp_servers: Vec::new(),
            env: HashMap::new(),
        }
    }
}

/// Snapshot of a live agent session's state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionState {
    pub session_id: Option<String>,
    pub session_file: Option<String>,
    pub is_streaming: bool,
    pub is_compacting: bool,
    pub model: Option<String>,
    pub thinking_level: Option<String>,
}

/// Handle to a live agent runtime session.
#[async_trait]
pub trait AgentSession: Send + Sync {
    async fn send(
        &self,
        message: &str,
        images: &[ImageAttachment],
        mode: DeliveryMode,
    ) -> Result<PromptDisposition>;

    /// Clear queued steering/follow-up messages, abort any active run, and wait
    /// for `agent_settled` when busy.
    async fn abort(&self) -> Result<()>;

    /// Query the runtime for its authoritative state (also acts as a disk flush barrier).
    async fn get_state(&self) -> Result<SessionState>;

    /// Query the runtime for the current context window usage.
    async fn get_context_usage(&self) -> Result<Option<ContextUsage>> {
        Ok(None)
    }

    /// Return the models selectable on this live session's runtime, if supported.
    async fn available_models(&self) -> Result<Vec<ModelInfo>> {
        Ok(Vec::new())
    }

    /// Return the thinking/reasoning effort levels supported for the current model.
    async fn available_thinking_levels(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    /// Safely switch to another session file (`clear_queue` + `abort` + wait settled if busy).
    async fn switch_session(&self, session_path: &Path) -> Result<()>;

    /// Create a fresh session, optionally linked to `parent_session`, and return its state.
    async fn new_session(&self, parent_session: Option<&Path>) -> Result<SessionState>;

    /// Switch the active provider/model and optional thinking level.
    async fn set_model(
        &self,
        provider: &str,
        model_id: &str,
        thinking: Option<&str>,
    ) -> Result<()>;

    /// Update only the thinking/reasoning effort level on the live session.
    async fn set_thinking_level(&self, _level: &str) -> Result<()> {
        Ok(())
    }

    /// Trigger an explicit compaction on the live session when supported by the runtime.
    async fn compact(&self, _custom_instructions: Option<&str>) -> Result<()> {
        anyhow::bail!("runtime does not support live compaction")
    }

    /// Respond to an interactive UI dialog (`NeedsInput`) emitted by the agent.
    async fn respond_ui_request(&self, request_id: &str, response: InputResponse) -> Result<()>;

    /// Subscribe to the normalized stream of agent events.
    fn subscribe(&self) -> broadcast::Receiver<AgentStreamEvent>;

    /// Gracefully shut down the underlying agent process.
    async fn shutdown(&self) -> Result<()>;
}

/// Factory for spawning sessions on a concrete agent runtime backend.
#[async_trait]
pub trait AgentRuntime: Send + Sync {
    fn id(&self) -> &str;

    fn capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities::default()
    }

    /// Lists selectable models available from this runtime (without requiring a live session).
    async fn list_models(&self, _home_dir: Option<&Path>) -> Result<Vec<ModelInfo>> {
        Ok(Vec::new())
    }

    async fn spawn(&self, spec: SpawnSpec) -> Result<Arc<dyn AgentSession>>;
}
