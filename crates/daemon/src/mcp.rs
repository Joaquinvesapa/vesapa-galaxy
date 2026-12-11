//! Local HTTP JSON-RPC 2.0 MCP server (`/mcp`) for engine-neutral orchestration.

use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::{AUTHORIZATION, ORIGIN};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use orchestrator_core::manager::{SpawnWorkerRequest, TurnOrigin};
use orchestrator_core::report;
use orchestrator_protocol::{
    DeliveryMode, InputResponse, WorkerEventKind, WorkerEventRecord, WorkerRecord,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::debug;

use crate::auth::constant_time_eq;
use crate::server::DaemonState;

const DEFAULT_MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const DEFAULT_STATUS_EVENTS_LIMIT: usize = 6;
const MAX_STATUS_EVENTS_LIMIT: usize = 20;
const STATUS_FETCH_WINDOW: usize = 60;
const STATUS_MAX_BYTES: usize = 3_500;
const STATUS_EVENT_MAX_CHARS: usize = 200;

const DEFAULT_OUTPUT_LIMIT: usize = 5;
const MAX_OUTPUT_LIMIT: usize = 20;
const OUTPUT_MAX_BYTES: usize = 8_000;
const OUTPUT_TOOL_ARGS_MAX_CHARS: usize = 160;
const OUTPUT_TOOL_RESULT_MAX_CHARS: usize = 500;
const OUTPUT_MESSAGE_MAX_CHARS: usize = 1_500;

const DEFAULT_RESULT_MAX_CHARS: usize = 6_000;
const MIN_RESULT_MAX_CHARS: usize = 200;
const MAX_RESULT_MAX_CHARS: usize = 16_000;

const DEFAULT_LIST_TERMINAL_LIMIT: usize = 10;
const MAX_LIST_LIMIT: usize = 50;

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
        return (
            StatusCode::FORBIDDEN,
            "Origin header is not allowed on /mcp",
        )
            .into_response();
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
                return Json(jsonrpc_error(
                    id,
                    -32602,
                    "Invalid params: missing tool name",
                ))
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
        "agent_result" => handle_agent_result(state, args),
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
    Ok(compact_worker_json(&worker))
}

fn handle_agent_list(state: &DaemonState, args: Value) -> Result<Value> {
    let status_filter = args
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let include_finished = args
        .get("include_finished")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let explicit_limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, MAX_LIST_LIMIT));

    let (mut workers, mut pending_inputs) = state.manager.list_workers()?;
    if let Some(filter) = status_filter {
        workers.retain(|w| w.status.as_str() == filter);
        let limit = explicit_limit.unwrap_or(MAX_LIST_LIMIT);
        workers.truncate(limit);
    } else if include_finished {
        let limit = explicit_limit.unwrap_or(MAX_LIST_LIMIT);
        workers.truncate(limit);
    } else {
        let terminal_limit = explicit_limit.unwrap_or(DEFAULT_LIST_TERMINAL_LIMIT);
        let mut active = Vec::new();
        let mut terminal = Vec::new();
        for w in workers {
            if w.status.is_terminal() {
                if terminal.len() < terminal_limit {
                    terminal.push(w);
                }
            } else {
                active.push(w);
            }
        }
        active.extend(terminal);
        workers = active;
    }

    let returned_ids: HashSet<&str> = workers.iter().map(|w| w.id.as_str()).collect();
    pending_inputs.retain(|p| returned_ids.contains(p.worker_id.as_str()));

    let compact_workers: Vec<Value> = workers.iter().map(compact_worker_json).collect();
    Ok(json!({
        "workers": compact_workers,
        "pending_inputs": pending_inputs,
    }))
}

fn handle_agent_status(state: &DaemonState, args: Value) -> Result<Value> {
    let worker_id = required_string(&args, "worker_id")?;
    let limit = args
        .get("recent_events_limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).min(MAX_STATUS_EVENTS_LIMIT))
        .unwrap_or(DEFAULT_STATUS_EVENTS_LIMIT);

    let fetch_limit = if limit == 0 {
        0
    } else {
        STATUS_FETCH_WINDOW.max(limit * 3)
    };
    let snapshot = state.manager.get_worker_status(worker_id, fetch_limit)?;
    let (recent_events, truncated) = compact_status_events(&snapshot.recent_events, limit);

    let latest_result = state
        .manager
        .get_worker_result_event(worker_id, None)
        .ok()
        .and_then(|(_, ev)| ev)
        .and_then(|ev| {
            let text = ev.payload.get("text").and_then(Value::as_str)?;
            let parsed = report::parse_worker_report(text);
            let section_ids: Vec<&str> = parsed
                .sections
                .iter()
                .take(12)
                .map(|s| s.id.as_str())
                .collect();
            Some(json!({
                "event_seq": ev.seq,
                "structured": parsed.structured,
                "report_status": parsed.status.map(|s| s.as_str()),
                "total_chars": parsed.total_chars,
                "sections": section_ids,
            }))
        });

    Ok(json!({
        "worker": compact_worker_json(&snapshot.worker),
        "open_inputs": snapshot.open_inputs,
        "recent_events": recent_events,
        "latest_result": latest_result,
        "truncated": truncated,
    }))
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
        let request_id = match parsed
            .request_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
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
            && let Some(follow_up) = parsed
                .text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            let mode = parsed.delivery_mode.unwrap_or(DeliveryMode::FollowUp);
            let disposition = state
                .manager
                .send_worker_message_with_origin(
                    &parsed.worker_id,
                    follow_up,
                    &[],
                    mode,
                    TurnOrigin::Central,
                )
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
        .send_worker_message_with_origin(&parsed.worker_id, text, &[], mode, TurnOrigin::Central)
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
    Ok(compact_worker_json(&stopped))
}

fn handle_agent_output(state: &DaemonState, args: Value) -> Result<Value> {
    let worker_id = required_string(&args, "worker_id")?;
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, MAX_OUTPUT_LIMIT))
        .unwrap_or(DEFAULT_OUTPUT_LIMIT);

    let events = state.manager.list_worker_events(worker_id, Some(limit))?;
    let (bounded_events, truncated, omitted_events) = compact_output_events(&events);
    Ok(json!({
        "worker_id": worker_id,
        "events": bounded_events,
        "truncated": truncated,
        "omitted_events": omitted_events,
    }))
}

fn handle_agent_result(state: &DaemonState, args: Value) -> Result<Value> {
    let worker_id = required_string(&args, "worker_id")?;

    let event_seq = match args.get("event_seq") {
        None | Some(Value::Null) => None,
        Some(val) => {
            let seq = val
                .as_i64()
                .filter(|&n| n >= 1)
                .ok_or_else(|| anyhow!("'event_seq' must be a positive integer"))?;
            Some(seq)
        }
    };

    let offset = match args.get("offset") {
        None | Some(Value::Null) => 0usize,
        Some(val) => val
            .as_u64()
            .ok_or_else(|| anyhow!("'offset' must be a non-negative integer"))?
            as usize,
    };

    let max_chars = match args.get("max_chars") {
        None | Some(Value::Null) => DEFAULT_RESULT_MAX_CHARS,
        Some(val) => {
            let n = val
                .as_u64()
                .ok_or_else(|| anyhow!("'max_chars' must be a positive integer"))?;
            (n as usize).clamp(MIN_RESULT_MAX_CHARS, MAX_RESULT_MAX_CHARS)
        }
    };

    let section_query = args
        .get("section")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (worker, maybe_event) = state
        .manager
        .get_worker_result_event(worker_id, event_seq)?;

    let Some(event) = maybe_event else {
        if let Some(seq) = event_seq {
            return Err(anyhow!(
                "event seq {seq} not found for worker '{worker_id}'"
            ));
        }
        return Ok(json!({
            "worker_id": worker.id,
            "worker_status": worker.status.as_str(),
            "event_seq": Value::Null,
            "structured": false,
            "report_status": Value::Null,
            "sections": [],
            "section": section_query,
            "offset": offset,
            "returned_chars": 0,
            "total_chars": 0,
            "has_more": false,
            "next_offset": Value::Null,
            "text": "",
        }));
    };

    if event.kind != WorkerEventKind::Message {
        return Err(anyhow!(
            "event seq {} for worker '{}' is a '{}' event, not a message; use agent_output to inspect tool events",
            event.seq,
            worker_id,
            event.kind.as_str()
        ));
    }

    let raw_text = event
        .payload
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let parsed = report::parse_worker_report(raw_text);
    let sections_meta = parsed.section_metadata();

    let (selected_section_id, target_text) = match section_query {
        Some(query) => {
            let Some(found) = parsed.find_section(query) else {
                if sections_meta.is_empty() {
                    return Err(anyhow!(
                        "message seq {} is not a structured report (no sections); omit 'section' and paginate with 'offset' instead",
                        event.seq
                    ));
                }
                let available: Vec<&str> = sections_meta.iter().map(|s| s.id.as_str()).collect();
                return Err(anyhow!(
                    "section '{}' not found in message seq {}; available sections: {}",
                    query,
                    event.seq,
                    available.join(", ")
                ));
            };
            (Some(found.id.clone()), found.content.as_str())
        }
        None => (None, raw_text),
    };

    let page = report::paginate_chars(target_text, offset, max_chars);

    Ok(json!({
        "worker_id": worker.id,
        "worker_status": worker.status.as_str(),
        "event_seq": event.seq,
        "structured": parsed.structured,
        "report_status": parsed.status.map(|s| s.as_str()),
        "sections": sections_meta,
        "section": selected_section_id,
        "offset": page.offset,
        "returned_chars": page.returned_chars,
        "total_chars": page.total_chars,
        "has_more": page.has_more,
        "next_offset": page.next_offset,
        "text": page.text,
    }))
}

fn compact_worker_json(worker: &WorkerRecord) -> Value {
    let mut val = serde_json::to_value(worker).unwrap_or_else(|_| json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.remove("session_ref");
    }
    val
}

fn compact_status_events(events: &[WorkerEventRecord], limit: usize) -> (Vec<Value>, bool) {
    if limit == 0 {
        return (Vec::new(), false);
    }

    let mut candidates = Vec::new();
    for event in events {
        let maybe_payload = match event.kind {
            WorkerEventKind::Tool => {
                // Skip tool start (args can contain entire files) and omit raw tool output.
                if event.payload.get("phase").and_then(Value::as_str) != Some("end") {
                    continue;
                }
                let tool_name = event
                    .payload
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                let is_error = event
                    .payload
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let duration_ms = event.payload.get("duration_ms").and_then(Value::as_u64);
                let mut obj = json!({
                    "tool_name": tool_name,
                    "is_error": is_error,
                    "duration_ms": duration_ms,
                });
                if is_error
                    && let Some(out) = event.payload.get("output").and_then(Value::as_str)
                    && !out.trim().is_empty()
                {
                    obj["error_preview"] =
                        Value::String(clip_chars(out.trim(), STATUS_EVENT_MAX_CHARS));
                }
                Some(obj)
            }
            WorkerEventKind::Message => {
                // Omit raw user prompts and full transcripts; worker.latest_summary covers them.
                continue;
            }
            WorkerEventKind::Error => {
                let msg = event
                    .payload
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                Some(json!({ "message": clip_chars(msg, STATUS_EVENT_MAX_CHARS) }))
            }
            WorkerEventKind::InputRequest => {
                let prompt = event
                    .payload
                    .get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                Some(json!({
                    "request_id": event.payload.get("request_id"),
                    "kind": event.payload.get("kind"),
                    "prompt": clip_chars(prompt, STATUS_EVENT_MAX_CHARS),
                }))
            }
            WorkerEventKind::Milestone
            | WorkerEventKind::State
            | WorkerEventKind::InputResponse => {
                Some(clip_json_strings(&event.payload, STATUS_EVENT_MAX_CHARS))
            }
        };

        if let Some(payload) = maybe_payload {
            candidates.push(json!({
                "seq": event.seq,
                "kind": event.kind.as_str(),
                "payload": payload,
                "created_at": event.created_at,
            }));
        }
    }

    let mut truncated = false;
    if candidates.len() > limit {
        let drop_n = candidates.len() - limit;
        candidates.drain(0..drop_n);
        truncated = true;
    }

    let (bounded, byte_truncated, _) = enforce_byte_budget(candidates, STATUS_MAX_BYTES);
    (bounded, truncated || byte_truncated)
}

fn compact_output_events(events: &[WorkerEventRecord]) -> (Vec<Value>, bool, usize) {
    let mut any_clipped = false;
    let mut compacted = Vec::with_capacity(events.len());
    for event in events {
        let payload = match event.kind {
            WorkerEventKind::Tool => {
                let phase = event
                    .payload
                    .get("phase")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                if phase == "start" {
                    let args_str = event
                        .payload
                        .get("args")
                        .map(|v| v.to_string())
                        .unwrap_or_default();
                    let (clipped, was_clipped) =
                        clip_chars_flagged(&args_str, OUTPUT_TOOL_ARGS_MAX_CHARS);
                    if was_clipped {
                        any_clipped = true;
                    }
                    json!({
                        "phase": "start",
                        "call_id": event.payload.get("call_id"),
                        "tool_name": event.payload.get("tool_name"),
                        "args_preview": clipped,
                    })
                } else {
                    let raw_out = event
                        .payload
                        .get("output")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let (clipped, was_clipped) =
                        clip_head_tail_flagged(raw_out, OUTPUT_TOOL_RESULT_MAX_CHARS);
                    if was_clipped {
                        any_clipped = true;
                    }
                    json!({
                        "phase": phase,
                        "call_id": event.payload.get("call_id"),
                        "tool_name": event.payload.get("tool_name"),
                        "is_error": event.payload.get("is_error"),
                        "duration_ms": event.payload.get("duration_ms"),
                        "output": clipped,
                    })
                }
            }
            WorkerEventKind::Message => {
                let raw_text = event
                    .payload
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let (clipped, was_clipped) = clip_chars_flagged(raw_text, OUTPUT_MESSAGE_MAX_CHARS);
                if was_clipped {
                    any_clipped = true;
                }
                let mut msg = json!({
                    "role": event.payload.get("role"),
                    "text": clipped,
                });
                if was_clipped {
                    msg["truncated"] = Value::Bool(true);
                    msg["total_chars"] = Value::from(raw_text.chars().count());
                }
                if let Some(count) = event.payload.get("image_count") {
                    msg["image_count"] = count.clone();
                }
                msg
            }
            _ => clip_json_strings(&event.payload, OUTPUT_TOOL_RESULT_MAX_CHARS),
        };
        compacted.push(json!({
            "seq": event.seq,
            "kind": event.kind.as_str(),
            "payload": payload,
            "created_at": event.created_at,
        }));
    }

    let (bounded, byte_truncated, omitted) = enforce_byte_budget(compacted, OUTPUT_MAX_BYTES);
    (bounded, any_clipped || byte_truncated, omitted)
}

fn enforce_byte_budget(items: Vec<Value>, max_bytes: usize) -> (Vec<Value>, bool, usize) {
    // Keep a contiguous tail of the newest items that fit within max_bytes.
    let mut kept_rev = Vec::new();
    let mut used = 2usize; // "[]"
    let mut omitted = 0usize;
    let total = items.len();
    for (idx, item) in items.into_iter().rev().enumerate() {
        let size = serde_json::to_string(&item).map(|s| s.len()).unwrap_or(0) + 1;
        if used + size > max_bytes && !kept_rev.is_empty() {
            omitted = total - idx;
            break;
        }
        used += size;
        kept_rev.push(item);
    }
    kept_rev.reverse();
    (kept_rev, omitted > 0, omitted)
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    clip_chars_flagged(text, max_chars).0
}

fn clip_chars_flagged(text: &str, max_chars: usize) -> (String, bool) {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        (format!("{head}…"), true)
    } else {
        (head, false)
    }
}

fn clip_head_tail_flagged(text: &str, max_chars: usize) -> (String, bool) {
    let total = text.chars().count();
    if total <= max_chars || max_chars < 16 {
        return clip_chars_flagged(text, max_chars);
    }
    let keep = (max_chars - 5) / 2;
    let head: String = text.chars().take(keep).collect();
    let tail: String = text
        .chars()
        .rev()
        .take(keep)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    (format!("{head}\n…\n{tail}"), true)
}

fn clip_json_strings(val: &Value, max_chars: usize) -> Value {
    match val {
        Value::String(s) => Value::String(clip_chars(s, max_chars)),
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|v| clip_json_strings(v, max_chars))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), clip_json_strings(v, max_chars)))
                .collect(),
        ),
        other => other.clone(),
    }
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
                    "thinking": {
                        "type": "string",
                        "description": "Optional thinking/reasoning level override (off, low, medium, high, xhigh)."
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
            "description": "List active workers and up to 10 recent finished workers with status, concise summary, and open pending inputs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status": {
                        "type": "string",
                        "description": "Optional status filter (starting, running, waiting_input, idle, completed, failed, stopped)."
                    },
                    "include_finished": {
                        "type": "boolean",
                        "description": "Include historical terminal workers beyond the default 10."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "description": "Maximum number of finished/filtered workers to return."
                    }
                }
            }
        },
        {
            "name": "agent_status",
            "description": "Get structured status, latest concise summary, open pending inputs, and compact recent milestones (no raw tool outputs) for one worker.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "worker_id": {
                        "type": "string",
                        "description": "ID of the worker to inspect."
                    },
                    "recent_events_limit": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 20,
                        "description": "Maximum number of compact milestone events to include (default 6, max 20)."
                    }
                },
                "required": ["worker_id"]
            }
        },
        {
            "name": "agent_message",
            "description": "Send a follow-up or steering message to a worker, or answer/cancel an open waiting_input request. Automatically resumes a stopped, completed, or failed worker onto its saved session—use this to continue an existing worker for follow-ups on the same scoped task; spawn a fresh worker for a new or unrelated phase.",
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
            "description": "Fetch a bounded, byte-capped tail of a worker's recent messages and truncated tool outcomes on demand. For full untruncated assistant responses, use agent_result.",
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
                        "maximum": 20,
                        "description": "Maximum number of recent events to return (default 5, max 20)."
                    }
                },
                "required": ["worker_id"]
            }
        },
        {
            "name": "agent_result",
            "description": "Read a worker's latest (or specific event_seq) full assistant response losslessly from daemon storage, with parsed structured report sections, optional section filtering, and character-offset pagination. Prefer this over asking the worker via agent_message to resend truncated output.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "worker_id": {
                        "type": "string",
                        "description": "ID of the worker."
                    },
                    "event_seq": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional specific message event seq to fetch; defaults to the latest assistant message."
                    },
                    "section": {
                        "type": "string",
                        "description": "Optional structured report section id or title (e.g. summary, decisions_needed, findings, next_steps, artifacts, details)."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Character offset into the selected text for lossless pagination (default 0)."
                    },
                    "max_chars": {
                        "type": "integer",
                        "minimum": 200,
                        "maximum": 16000,
                        "description": "Maximum characters to return per call (default 6000, max 16000)."
                    }
                },
                "required": ["worker_id"]
            }
        }
    ])
}
