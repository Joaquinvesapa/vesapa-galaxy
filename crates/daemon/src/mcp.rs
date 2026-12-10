//! Local HTTP JSON-RPC 2.0 MCP server (`/mcp`) for engine-neutral orchestration.

use std::sync::Arc;

use anyhow::{Result, anyhow};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::{AUTHORIZATION, ORIGIN};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use orchestrator_core::manager::SpawnWorkerRequest;
use orchestrator_protocol::{DeliveryMode, InputResponse};
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::debug;

use crate::auth::constant_time_eq;
use crate::server::DaemonState;

const DEFAULT_MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const DEFAULT_STATUS_EVENTS_LIMIT: usize = 20;
const DEFAULT_OUTPUT_LIMIT: usize = 20;
const MAX_OUTPUT_LIMIT: usize = 100;

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

/// Handles `POST /mcp` JSON-RPC 2.0 requests.
///
/// Security invariants:
/// - Any `Origin` header is rejected with `403 Forbidden`.
/// - Missing or mismatched `Authorization: Bearer <mcp_token>` is rejected with `401 Unauthorized`.
pub async fn handle_mcp_post(
    State(state): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if headers.contains_key(ORIGIN) {
        return (StatusCode::FORBIDDEN, "Origin header is not allowed on /mcp").into_response();
    }

    if !is_authorized(&headers, &state.mcp_token) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }

    let req: JsonRpcRequest = match serde_json::from_slice(&body) {
        Ok(req) => req,
        Err(err) => {
            return Json(jsonrpc_error(
                Value::Null,
                -32700,
                &format!("Parse error: {err}"),
            ))
            .into_response();
        }
    };

    if req.jsonrpc != "2.0" {
        return Json(jsonrpc_error(
            req.id.unwrap_or(Value::Null),
            -32600,
            "Invalid Request: jsonrpc must be \"2.0\"",
        ))
        .into_response();
    }

    debug!(method = %req.method, "handling local MCP request");

    if req.method == "notifications/initialized"
        || (req.id.is_none() && req.method.starts_with("notifications/"))
    {
        return StatusCode::ACCEPTED.into_response();
    }

    let id = req.id.unwrap_or(Value::Null);

    match req.method.as_str() {
        "initialize" => {
            let negotiated_version = req
                .params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .filter(|v| !v.trim().is_empty())
                .unwrap_or(DEFAULT_MCP_PROTOCOL_VERSION);

            Json(jsonrpc_result(
                id,
                json!({
                    "protocolVersion": negotiated_version,
                    "capabilities": {
                        "tools": {
                            "listChanged": false
                        }
                    },
                    "serverInfo": {
                        "name": "vesapa-orchestrator",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ))
            .into_response()
        }
        "ping" => Json(jsonrpc_result(id, json!({}))).into_response(),
        "tools/list" => {
            Json(jsonrpc_result(id, json!({ "tools": tool_definitions() }))).into_response()
        }
        "tools/call" => {
            let Some(name) = req.params.get("name").and_then(Value::as_str) else {
                return Json(jsonrpc_error(id, -32602, "Invalid params: missing tool name"))
                    .into_response();
            };
            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            match dispatch_tool_call(&state, name, args).await {
                ToolDispatch::Ok(payload) => {
                    Json(jsonrpc_result(id, mcp_tool_content(payload, false))).into_response()
                }
                ToolDispatch::ToolError(err) => Json(jsonrpc_result(
                    id,
                    mcp_tool_content(json!({ "error": err.to_string() }), true),
                ))
                .into_response(),
                ToolDispatch::UnknownTool(unknown) => Json(jsonrpc_error(
                    id,
                    -32602,
                    &format!("Unknown tool: {unknown}"),
                ))
                .into_response(),
            }
        }
        other => Json(jsonrpc_error(
            id,
            -32601,
            &format!("Method not found: {other}"),
        ))
        .into_response(),
    }
}

/// Explicitly returns `405 Method Not Allowed` for `GET /mcp`.
pub async fn handle_mcp_get() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [("allow", "POST")]).into_response()
}

fn is_authorized(headers: &HeaderMap, expected_token: &str) -> bool {
    let Some(header_val) = headers.get(AUTHORIZATION) else {
        return false;
    };
    let Ok(header_str) = header_val.to_str() else {
        return false;
    };
    let Some(provided) = header_str.strip_prefix("Bearer ") else {
        return false;
    };
    constant_time_eq(provided.as_bytes(), expected_token.as_bytes())
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn mcp_tool_content(payload: Value, is_error: bool) -> Value {
    let text = serde_json::to_string(&payload).unwrap_or_else(|_| payload.to_string());
    json!({
        "content": [
            {
                "type": "text",
                "text": text,
            }
        ],
        "isError": is_error,
    })
}

enum ToolDispatch {
    Ok(Value),
    ToolError(anyhow::Error),
    UnknownTool(String),
}

async fn dispatch_tool_call(state: &DaemonState, name: &str, args: Value) -> ToolDispatch {
    let res: Result<Value> = match name {
        "profile_list" => Ok(json!({
            "profiles": state.manager.list_profiles(),
        })),
        "agent_spawn" => handle_agent_spawn(state, args).await,
        "agent_list" => handle_agent_list(state, args),
        "agent_status" => handle_agent_status(state, args),
        "agent_message" => handle_agent_message(state, args).await,
        "agent_stop" => handle_agent_stop(state, args).await,
        "agent_output" => handle_agent_output(state, args),
        other => return ToolDispatch::UnknownTool(other.to_string()),
    };

    match res {
        Ok(v) => ToolDispatch::Ok(v),
        Err(err) => ToolDispatch::ToolError(err),
    }
}

async fn handle_agent_spawn(state: &DaemonState, args: Value) -> Result<Value> {
    let req: SpawnWorkerRequest = serde_json::from_value(args)
        .map_err(|err| anyhow!("invalid agent_spawn arguments: {err}"))?;
    if req.profile.trim().is_empty() {
        return Err(anyhow!("agent_spawn requires a non-empty 'profile'"));
    }
    if req.task.trim().is_empty() {
        return Err(anyhow!("agent_spawn requires a non-empty 'task'"));
    }
    let worker = state.manager.spawn_worker(req).await?;
    Ok(serde_json::to_value(worker)?)
}

fn handle_agent_list(state: &DaemonState, args: Value) -> Result<Value> {
    let status_filter = args
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (mut workers, pending_inputs) = state.manager.list_workers()?;
    if let Some(filter) = status_filter {
        workers.retain(|w| w.status.as_str() == filter);
    }

    Ok(json!({
        "workers": workers,
        "pending_inputs": pending_inputs,
    }))
}

fn handle_agent_status(state: &DaemonState, args: Value) -> Result<Value> {
    let worker_id = required_string(&args, "worker_id")?;
    let limit = args
        .get("recent_events_limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, MAX_OUTPUT_LIMIT))
        .unwrap_or(DEFAULT_STATUS_EVENTS_LIMIT);

    let snapshot = state.manager.get_worker_status(worker_id, limit)?;
    Ok(serde_json::to_value(snapshot)?)
}

#[derive(Debug, Deserialize)]
struct AgentMessageArgs {
    worker_id: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default, alias = "mode")]
    delivery_mode: Option<DeliveryMode>,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    confirmed: Option<bool>,
    #[serde(default)]
    selected: Option<String>,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    cancelled: Option<bool>,
}

async fn handle_agent_message(state: &DaemonState, args: Value) -> Result<Value> {
    let parsed: AgentMessageArgs = serde_json::from_value(args)
        .map_err(|err| anyhow!("invalid agent_message arguments: {err}"))?;

    let has_input_fields = parsed.request_id.is_some()
        || parsed.confirmed.is_some()
        || parsed.selected.is_some()
        || parsed.value.is_some()
        || parsed.cancelled == Some(true);

    if has_input_fields {
        let request_id = match parsed.request_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => id.to_string(),
            None => {
                let snapshot = state.manager.get_worker_status(&parsed.worker_id, 1)?;
                if snapshot.open_inputs.len() == 1 {
                    snapshot.open_inputs[0].id.clone()
                } else if snapshot.open_inputs.is_empty() {
                    return Err(anyhow!(
                        "worker '{}' has no open pending input requests",
                        parsed.worker_id
                    ));
                } else {
                    return Err(anyhow!(
                        "worker '{}' has multiple open pending inputs; specify 'request_id'",
                        parsed.worker_id
                    ));
                }
            }
        };

        let mut consumed_text_as_input = false;
        let response = if parsed.cancelled == Some(true) {
            InputResponse::Cancelled
        } else if let Some(confirmed) = parsed.confirmed {
            InputResponse::Confirmed { confirmed }
        } else if let Some(selected) = parsed.selected {
            InputResponse::Selected { value: selected }
        } else if let Some(value) = parsed.value {
            InputResponse::Text { value }
        } else if let Some(ref text) = parsed.text {
            consumed_text_as_input = true;
            InputResponse::Text {
                value: text.clone(),
            }
        } else {
            return Err(anyhow!(
                "answering a pending input requires one of: confirmed, selected, value, text, or cancelled=true"
            ));
        };

        let resolved = state
            .manager
            .respond_worker_input(&parsed.worker_id, &request_id, response)
            .await?;

        if !consumed_text_as_input
            && let Some(follow_up) = parsed.text.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let mode = parsed.delivery_mode.unwrap_or(DeliveryMode::FollowUp);
            let disposition = state
                .manager
                .send_worker_message(&parsed.worker_id, follow_up, &[], mode)
                .await?;
            return Ok(json!({
                "kind": "input_resolved_and_message_sent",
                "input": resolved,
                "disposition": disposition,
            }));
        }

        return Ok(json!({
            "kind": "input_resolved",
            "input": resolved,
        }));
    }

    let text = parsed
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow!(
                "agent_message requires 'text' (or 'request_id' with confirmed/selected/value/cancelled)"
            )
        })?;

    let mode = parsed.delivery_mode.unwrap_or_default();
    let disposition = state
        .manager
        .send_worker_message(&parsed.worker_id, text, &[], mode)
        .await?;

    Ok(json!({
        "kind": "message_sent",
        "worker_id": parsed.worker_id,
        "disposition": disposition,
    }))
}

async fn handle_agent_stop(state: &DaemonState, args: Value) -> Result<Value> {
    let worker_id = required_string(&args, "worker_id")?;
    let stopped = state.manager.stop_worker(worker_id).await?;
    Ok(serde_json::to_value(stopped)?)
}

fn handle_agent_output(state: &DaemonState, args: Value) -> Result<Value> {
    let worker_id = required_string(&args, "worker_id")?;
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, MAX_OUTPUT_LIMIT))
        .unwrap_or(DEFAULT_OUTPUT_LIMIT);

    let events = state.manager.list_worker_events(worker_id, Some(limit))?;
    Ok(json!({
        "worker_id": worker_id,
        "events": events,
    }))
}

fn required_string<'a>(args: &'a Value, field: &str) -> Result<&'a str> {
    args.get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("missing required string argument '{field}'"))
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "profile_list",
            "description": "List available declarative worker profiles with their descriptions, default runtime, model, and read-only policy.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "agent_spawn",
            "description": "Spawn a new isolated worker agent from a profile to work on a scoped task in parallel.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": {
                        "type": "string",
                        "description": "Profile ID (for example: general, coder, researcher, reviewer)."
                    },
                    "task": {
                        "type": "string",
                        "description": "Clear, self-contained task prompt for the worker."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Optional working directory path for the worker."
                    },
                    "label": {
                        "type": "string",
                        "description": "Optional short human-readable label for the worker."
                    },
                    "runtime": {
                        "type": "string",
                        "description": "Optional runtime override (defaults to profile runtime)."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional provider/model override."
                    },
                    "context": {
                        "type": "string",
                        "description": "Optional concise background context to append to the worker prompt."
                    }
                },
                "required": ["profile", "task"]
            }
        },
        {
            "name": "agent_list",
            "description": "List all active and recent workers with their status, profile, concise progress summary, and open pending input requests.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status": {
                        "type": "string",
                        "description": "Optional status filter (starting, running, waiting_input, idle, completed, failed, stopped)."
                    }
                }
            }
        },
        {
            "name": "agent_status",
            "description": "Get structured status, latest concise summary, open pending inputs, and recent milestones for one worker.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "worker_id": {
                        "type": "string",
                        "description": "ID of the worker to inspect."
                    },
                    "recent_events_limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "description": "Maximum number of recent worker events to include (default 20)."
                    }
                },
                "required": ["worker_id"]
            }
        },
        {
            "name": "agent_message",
            "description": "Send a follow-up or steering message to a worker, or answer/cancel an open waiting_input request. Automatically resumes a stopped, completed, or failed worker onto its saved session—use this to continue an existing worker rather than spawning a duplicate one.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "worker_id": {
                        "type": "string",
                        "description": "ID of the target worker."
                    },
                    "text": {
                        "type": "string",
                        "description": "Follow-up or steering instruction text (or text answer when paired with request_id)."
                    },
                    "delivery_mode": {
                        "type": "string",
                        "enum": ["default", "steer", "follow_up"],
                        "description": "Delivery mode for messages to an active worker."
                    },
                    "request_id": {
                        "type": "string",
                        "description": "Pending input request ID to answer when the worker is waiting_input."
                    },
                    "confirmed": {
                        "type": "boolean",
                        "description": "Boolean answer for a confirm pending input request."
                    },
                    "selected": {
                        "type": "string",
                        "description": "Selected option for a select pending input request."
                    },
                    "value": {
                        "type": "string",
                        "description": "Text value for an input pending input request."
                    },
                    "cancelled": {
                        "type": "boolean",
                        "description": "Set true to cancel the pending input request."
                    }
                },
                "required": ["worker_id"]
            }
        },
        {
            "name": "agent_stop",
            "description": "Gracefully stop a worker agent and cancel any open pending inputs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "worker_id": {
                        "type": "string",
                        "description": "ID of the worker to stop."
                    }
                },
                "required": ["worker_id"]
            }
        },
        {
            "name": "agent_output",
            "description": "Fetch a bounded tail of a worker's recent normalized messages and tool outcomes on demand.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "worker_id": {
                        "type": "string",
                        "description": "ID of the worker."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "description": "Maximum number of recent events to return (default 20, max 100)."
                    }
                },
                "required": ["worker_id"]
            }
        }
    ])
}
