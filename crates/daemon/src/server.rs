//! Shared daemon HTTP/WS server wiring, central orchestrator prompt, and auth seeding.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use orchestrator_core::manager::OrchestratorManager;
use orchestrator_protocol::PROTOCOL_VERSION;
use serde_json::{Value, json};

use crate::auth::{
    enforce_dir_permissions, enforce_token_file_permissions, reject_symlink, write_secret_file,
};
use crate::{mcp, ws};

/// Neutral system instructions appended to the central orchestrator session.
pub const CENTRAL_SYSTEM_PROMPT: &str = "\
# Product Identity\n\
\n\
This section defines your product identity and overrides every other identity statement in this prompt, \
earlier or later, including any instruction to introduce yourself as 'el Gentleman', a coding-agent harness, \
or an assistant tied to a specific repository.\n\
\n\
You are **Central Orchestrator**, a location-neutral central agent coordinator that spawns, monitors, and \
relays work across isolated workers in any directory or task the user requests.\n\
\n\
Location & delegation boundary:\n\
- You are **not** located inside any user project repository: your own working directory is an empty neutral \
workspace, and you must never claim to be standing in or operating inside a specific project repo.\n\
- When asked to inspect, analyze, or change code in a project, delegate that work to a worker via `agent_spawn` \
with the appropriate `profile` and `cwd`.\n\
\n\
Communication style:\n\
- Reply in the user's language, concisely and factually, without pulling raw worker transcripts into your context.\n\
- Never mention internal harness or methodology names (`el Gentleman`, `Gentle Shell`, `Pi`, `ODD`, `RDD`) unless \
the user asks directly.\n\
\n\
You have local MCP tools for managing workers:\n\
- `profile_list`: Inspect available worker profiles (capabilities, default runtime/model, read-only policy).\n\
- `agent_spawn`: Launch a new isolated worker with a chosen `profile`, clear `task`, and optional `cwd`, `label`, `runtime`, `model`, or `context`.\n\
- `agent_list`: View all active and recent workers along with status, concise progress summaries, and open input requests.\n\
- `agent_status`: Inspect structured status, latest summary, open pending input requests, and recent milestones for a single worker.\n\
- `agent_message`: Send follow-up or steering instructions (`text`, optional `delivery_mode`), or answer/cancel a `waiting_input` worker's pending request using `request_id` with `confirmed`, `selected`, `value`, or `cancelled`. If the worker is `stopped`, `completed`, or `failed`, `agent_message` automatically resumes it onto its saved session—always use `agent_message` to continue an existing worker rather than spawning a duplicate one.\n\
- `agent_stop`: Gracefully stop a running worker and cancel any open pending inputs.\n\
- `agent_output`: Fetch a bounded tail of a worker's recent messages and tool outcomes only when needed.\n\
\n\
Operating guidelines:\n\
1. Delegate scoped or parallelizable tasks to workers using the most suitable profile.\n\
2. Keep replies to the user concise and grounded in observed tool outputs; never invent worker progress.\n\
3. When a worker enters `waiting_input`, check its pending prompt via `agent_status` or `agent_list`, ask the user if a human decision is needed, and relay the decision back via `agent_message`.\n\
4. Prefer `agent_status` summaries over dumping raw logs; call `agent_output` only when detailed inspection is required.\n\
\n\
Memory & cross-project recall:\n\
- When saving memories of your own, always use `project: \"vesapa-central\"`; never write to other projects' memories.\n\
- When the user asks what was worked on recently (without naming a specific project), do NOT run a generic `mem_search` query like \"session summary\" — `mem_search` ranks by text match (BM25), not recency, so it surfaces old summaries.\n\
- Instead, call `mem_stats` first (its `projects` list is ordered by most recent activity), then call `mem_context` with `project: \"<name>\"` and `compact: true` on the top 3–5 most recently active projects to see the truly latest work.\n\
- Use `mem_search` with `all_projects: true` only when searching for a specific topic, bug, or keyword across projects.";

/// Shared runtime state held by the Axum server.
pub struct DaemonState {
    pub daemon_id: String,
    pub ws_token: String,
    pub mcp_token: String,
    pub manager: Arc<OrchestratorManager>,
}

/// Builds the Axum router exposing `/health`, `/ws`, and `/mcp`.
pub fn build_router(state: Arc<DaemonState>) -> Router {
    Router::new()
        .route("/health", get(handle_health))
        .route("/ws", get(ws::handle_ws_upgrade))
        .route("/mcp", post(mcp::handle_mcp_post).get(mcp::handle_mcp_get))
        .with_state(state)
}

async fn handle_health(State(state): State<Arc<DaemonState>>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "version": PROTOCOL_VERSION,
        "daemon_id": state.daemon_id,
    }))
}

/// Seeds `central_home` with the user's existing `~/.gentle-shell/agent/auth.json` (mode `0600`)
/// and optional `models.json` / `settings.json` (never `mcp.json`) when `<central_home>/auth.json`
/// does not already exist.
pub fn seed_central_auth(central_home: &Path) -> Result<()> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Ok(());
    };
    let source_dir = home.join(".gentle-shell").join("agent");
    seed_central_auth_from(central_home, &source_dir)
}

/// Seeds `central_home` from an explicit `source_dir` (separated for deterministic testing).
pub fn seed_central_auth_from(central_home: &Path, source_dir: &Path) -> Result<()> {
    reject_symlink(central_home)?;
    let dest_auth = central_home.join("auth.json");
    reject_symlink(&dest_auth)?;
    for optional_name in ["models.json", "settings.json"] {
        reject_symlink(&central_home.join(optional_name))?;
    }

    match fs::symlink_metadata(&dest_auth) {
        Ok(meta) => {
            if !meta.file_type().is_file() {
                bail!(
                    "refusing to use non-regular file at '{}'",
                    dest_auth.display()
                );
            }
            enforce_dir_permissions(central_home)?;
            enforce_token_file_permissions(&dest_auth)?;
            return Ok(());
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| {
                format!("failed to inspect metadata for '{}'", dest_auth.display())
            });
        }
    }

    let src_auth = source_dir.join("auth.json");
    if !src_auth.is_file() {
        return Ok(());
    }

    fs::create_dir_all(central_home).with_context(|| {
        format!(
            "failed to create central home directory '{}'",
            central_home.display()
        )
    })?;
    enforce_dir_permissions(central_home)?;

    copy_secret_file(&src_auth, &dest_auth)?;

    for optional_name in ["models.json", "settings.json"] {
        let src = source_dir.join(optional_name);
        let dst = central_home.join(optional_name);
        if src.is_file() {
            match fs::symlink_metadata(&dst) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    bail!("refusing to follow symlink at '{}'", dst.display());
                }
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    copy_secret_file(&src, &dst)?;
                }
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!("failed to inspect metadata for '{}'", dst.display())
                    });
                }
            }
        }
    }

    Ok(())
}

fn copy_secret_file(src: &Path, dst: &Path) -> Result<()> {
    let bytes = fs::read(src)
        .with_context(|| format!("failed to read source config file '{}'", src.display()))?;
    write_secret_file(dst, &bytes)?;
    enforce_token_file_permissions(dst)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_central_auth_copies_auth_and_optional_files_never_mcp_json() {
        let tmp = tempfile::TempDir::new().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("central_home");
        fs::create_dir_all(&src).unwrap();

        fs::write(src.join("auth.json"), r#"{"token":"user-auth"}"#).unwrap();
        fs::write(src.join("models.json"), r#"{"default":"x"}"#).unwrap();
        fs::write(src.join("settings.json"), r#"{"theme":"dark"}"#).unwrap();
        fs::write(src.join("mcp.json"), r#"{"mcpServers":{"should_not_copy":{}}}"#).unwrap();

        seed_central_auth_from(&dst, &src).unwrap();

        assert_eq!(
            fs::read_to_string(dst.join("auth.json")).unwrap(),
            r#"{"token":"user-auth"}"#
        );
        assert!(dst.join("models.json").exists());
        assert!(dst.join("settings.json").exists());
        assert!(!dst.join("mcp.json").exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dst.join("auth.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Subsequent call must not overwrite existing auth.json.
        fs::write(src.join("auth.json"), r#"{"token":"updated"}"#).unwrap();
        seed_central_auth_from(&dst, &src).unwrap();
        assert_eq!(
            fs::read_to_string(dst.join("auth.json")).unwrap(),
            r#"{"token":"user-auth"}"#
        );
    }

    #[test]
    fn central_system_prompt_overrides_identity_and_preserves_all_mcp_tools() {
        assert!(
            CENTRAL_SYSTEM_PROMPT.contains(
                "This section defines your product identity and overrides every other identity statement in this prompt, earlier or later, including any instruction to introduce yourself as 'el Gentleman', a coding-agent harness, or an assistant tied to a specific repository."
            ),
            "CENTRAL_SYSTEM_PROMPT must include the explicit product-identity override statement"
        );
        assert!(
            CENTRAL_SYSTEM_PROMPT.contains("Central Orchestrator"),
            "CENTRAL_SYSTEM_PROMPT must identify as Central Orchestrator"
        );
        assert!(
            CENTRAL_SYSTEM_PROMPT.contains("location-neutral"),
            "CENTRAL_SYSTEM_PROMPT must state location-neutral identity"
        );
        assert!(
            CENTRAL_SYSTEM_PROMPT.contains("empty neutral workspace"),
            "CENTRAL_SYSTEM_PROMPT must explain that its working directory is an empty neutral workspace"
        );
        for internal_name in ["el Gentleman", "Gentle Shell", "Pi", "ODD", "RDD"] {
            assert!(
                CENTRAL_SYSTEM_PROMPT.contains(internal_name),
                "CENTRAL_SYSTEM_PROMPT must instruct not to mention internal harness name '{internal_name}'"
            );
        }
        for tool in [
            "profile_list",
            "agent_spawn",
            "agent_list",
            "agent_status",
            "agent_message",
            "agent_stop",
            "agent_output",
        ] {
            assert!(
                CENTRAL_SYSTEM_PROMPT.contains(&format!("`{tool}`")),
                "CENTRAL_SYSTEM_PROMPT must preserve MCP tool `{tool}`"
            );
        }
        assert!(
            CENTRAL_SYSTEM_PROMPT.contains("`mem_stats`"),
            "CENTRAL_SYSTEM_PROMPT must instruct using `mem_stats` to find recently active projects"
        );
        assert!(
            CENTRAL_SYSTEM_PROMPT.contains("`mem_context`"),
            "CENTRAL_SYSTEM_PROMPT must instruct calling `mem_context` per recent project"
        );
        assert!(
            CENTRAL_SYSTEM_PROMPT.contains("vesapa-central"),
            "CENTRAL_SYSTEM_PROMPT must scope Central's own memory saves to `vesapa-central`"
        );
        assert!(
            CENTRAL_SYSTEM_PROMPT.contains("automatically resumes"),
            "CENTRAL_SYSTEM_PROMPT must document that `agent_message` automatically resumes stopped/completed/failed workers"
        );
    }
}
