use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use orchestrator_core::runtime::pi_rpc::{PiRpcRuntime, PiRpcSession};
use orchestrator_core::runtime::{
    AgentRole, AgentRuntime, AgentSession, McpServerConfig, PromptDisposition, SpawnSpec,
    ToolPolicy,
};
use orchestrator_protocol::{
    AgentStreamEvent, ChatRole, ContextUsage, DeliveryMode, ImageAttachment, InputResponse,
    PendingInputKind,
};
use serde_json::Value;
use tempfile::TempDir;
use tokio::sync::broadcast;
use tokio::time::timeout;

/// Deterministic fake Pi RPC agent implemented in Python 3.
/// Speaks strict LF-framed JSONL over binary stdin/stdout and logs every
/// received command and startup argv to files inside `FAKE_LOG_DIR`.
const FAKE_PI_RPC_SCRIPT: &str = r#"#!/usr/bin/env python3
import json
import os
import sys
import threading
import time

log_dir = os.environ.get("FAKE_LOG_DIR")
if log_dir:
    with open(os.path.join(log_dir, "argv.json"), "w", encoding="utf-8") as f:
        json.dump(sys.argv[1:], f)
    with open(os.path.join(log_dir, "env.json"), "w", encoding="utf-8") as f:
        json.dump({k: v for k, v in os.environ.items() if k.startswith("GENTLE_")}, f)

write_lock = threading.Lock()
state_lock = threading.Lock()

state = {
    "session_id": os.environ.get("FAKE_INITIAL_SESSION_ID", "sess-initial"),
    "session_file": os.environ.get("FAKE_INITIAL_SESSION_FILE", "/tmp/initial.jsonl"),
    "is_streaming": False,
    "is_compacting": False,
    "model_provider": "anthropic",
    "model_id": "claude-sonnet-4",
    "model_context_window": int(os.environ.get("FAKE_MODEL_CONTEXT_WINDOW", "0")),
    "context_usage_mode": os.environ.get("FAKE_CONTEXT_USAGE_MODE", "populated"),
    "thinking": "medium",
}

command_log = []
ui_responses = {}
ui_events = {}
abort_event = threading.Event()


def emit(obj, crlf=False):
    raw = json.dumps(obj, ensure_ascii=False).encode("utf-8")
    ending = b"\r\n" if crlf else b"\n"
    with write_lock:
        sys.stdout.buffer.write(raw + ending)
        sys.stdout.buffer.flush()


def record_cmd(cmd):
    with state_lock:
        command_log.append(cmd)
        if log_dir:
            with open(os.path.join(log_dir, "commands.jsonl"), "a", encoding="utf-8") as f:
                f.write(json.dumps(cmd, ensure_ascii=False) + "\n")


def respond(req_id, command, success=True, data=None, error=None):
    payload = {
        "type": "response",
        "command": command,
        "success": success,
    }
    if req_id is not None:
        payload["id"] = req_id
    if data is not None:
        payload["data"] = data
    if error is not None:
        payload["error"] = error
    emit(payload)


def handle_prompt_scenario(message):
    if message == "unicode_separators":
        emit({"type": "agent_start"})
        text = "before\u2028middle\u2029after"
        emit(
            {
                "type": "message_update",
                "usage": {},
                "assistantMessageEvent": {
                    "type": "text_delta",
                    "contentIndex": 0,
                    "delta": text,
                },
            },
            crlf=True,
        )
        emit(
            {
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": text}],
                },
            }
        )
        emit({"type": "agent_end", "messages": [], "willRetry": False})
        with state_lock:
            state["is_streaming"] = False
        emit({"type": "agent_settled", "aborted": False})
        return

    if message == "streaming_with_retry_and_tools":
        emit({"type": "agent_start"})
        emit(
            {
                "type": "message_update",
                "usage": {},
                "assistantMessageEvent": {
                    "type": "thinking_delta",
                    "contentIndex": 0,
                    "delta": "planning...",
                },
            }
        )
        emit(
            {
                "type": "message_update",
                "usage": {},
                "assistantMessageEvent": {
                    "type": "text_delta",
                    "contentIndex": 1,
                    "delta": "Running tool ",
                },
            }
        )
        emit(
            {
                "type": "tool_execution_start",
                "toolCallId": "call-1",
                "toolName": "bash",
                "args": {"command": "echo hi"},
            }
        )
        emit(
            {
                "type": "tool_execution_update",
                "toolCallId": "call-1",
                "toolName": "bash",
                "args": {"command": "echo hi"},
                "partialResult": {"content": [{"type": "text", "text": "h"}]},
            }
        )
        emit(
            {
                "type": "tool_execution_end",
                "toolCallId": "call-1",
                "toolName": "bash",
                "result": {"content": [{"type": "text", "text": "hi\n"}]},
                "isError": False,
                "durationMs": 42,
            }
        )
        emit(
            {
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "Running tool hi"}],
                },
            }
        )
        # First low-level agent_end with willRetry=True must NOT settle the turn!
        emit({"type": "agent_end", "messages": [], "willRetry": True})
        time.sleep(0.25)
        emit({"type": "compaction_start", "reason": "threshold"})
        emit(
            {
                "type": "compaction_end",
                "reason": "threshold",
                "result": {"summary": "Compacted context summary"},
                "aborted": False,
                "willRetry": False,
            }
        )
        emit(
            {
                "type": "message_update",
                "usage": {},
                "assistantMessageEvent": {
                    "type": "text_delta",
                    "contentIndex": 0,
                    "delta": "Final answer.",
                },
            }
        )
        emit({"type": "agent_end", "messages": [], "willRetry": False})
        with state_lock:
            state["is_streaming"] = False
        emit({"type": "agent_settled", "aborted": False})
        return

    if message == "ui_roundtrip":
        emit({"type": "agent_start"})
        # Fire-and-forget notification should NOT trigger NeedsInput
        emit(
            {
                "type": "extension_ui_request",
                "id": "ui-notify",
                "method": "notify",
                "message": "FYI only",
                "notifyType": "info",
            }
        )

        dialogs = [
            {
                "type": "extension_ui_request",
                "id": "ui-confirm",
                "method": "confirm",
                "title": "Proceed?",
                "message": "Apply changes",
            },
            {
                "type": "extension_ui_request",
                "id": "ui-select",
                "method": "select",
                "title": "Pick mode",
                "options": ["Allow", "Block"],
            },
            {
                "type": "extension_ui_request",
                "id": "ui-input",
                "method": "input",
                "title": "Enter tag",
                "placeholder": "v1.0",
            },
            {
                "type": "extension_ui_request",
                "id": "ui-cancel",
                "method": "input",
                "title": "Optional note",
            },
        ]
        collected = {}
        for d in dialogs:
            ev = threading.Event()
            with state_lock:
                ui_events[d["id"]] = ev
            emit(d)
            if not ev.wait(timeout=5.0):
                emit({"type": "extension_error", "error": f"timeout waiting for {d['id']}"})
                break
            with state_lock:
                collected[d["id"]] = ui_responses.get(d["id"])

        emit(
            {
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": json.dumps(collected, sort_keys=True)}],
                },
            }
        )
        emit({"type": "agent_end", "messages": [], "willRetry": False})
        with state_lock:
            state["is_streaming"] = False
        emit({"type": "agent_settled", "aborted": False})
        return

    if message == "stream_until_aborted":
        abort_event.clear()
        emit({"type": "agent_start"})
        emit(
            {
                "type": "message_update",
                "usage": {},
                "assistantMessageEvent": {
                    "type": "text_delta",
                    "contentIndex": 0,
                    "delta": "working...",
                },
            }
        )
        abort_event.wait(timeout=10.0)
        emit({"type": "agent_end", "messages": [], "willRetry": False})
        with state_lock:
            state["is_streaming"] = False
        emit({"type": "agent_settled", "aborted": True})
        return

    if message == "filter_internal_messages":
        emit({"type": "agent_start"})
        # Filtered custom messages
        emit({
            "type": "message_end",
            "message": {
                "role": "custom",
                "customType": "some.hidden",
                "display": False,
                "content": "hidden custom message",
            },
        })
        emit({
            "type": "message_end",
            "message": {
                "role": "custom",
                "customType": "gentle-pi.internal-note",
                "display": True,
                "content": "gentle-pi internal",
            },
        })
        emit({
            "type": "message_end",
            "message": {
                "role": "custom",
                "customType": "vesapa-galaxy.handoff",
                "display": True,
                "content": "handoff seed",
            },
        })
        emit({
            "type": "message_end",
            "message": {
                "role": "custom",
                "customType": "ext.custom",
                "display": True,
                "content": "[Harness note, not written by the human] synthetic custom",
            },
        })
        # Visible custom message (must pass through)
        emit({
            "type": "message_end",
            "message": {
                "role": "custom",
                "customType": "ext.visible",
                "display": True,
                "content": "Visible custom notice",
            },
        })
        # Filtered synthetic harness user messages
        for synthetic in [
            "[Harness note, not written by the human] keep going",
            "  [System-generated Gentle Agents notification] worker finished",
            "Exploration budget: 80% used",
            "Background job job-42 finished with exit 0",
            "Current todo list:\n- step 1",
            "The todo plan has not been reviewed yet",
            "[Worker update] Worker 'w' (id=1) finished. Latest summary: ok.",
        ]:
            emit({
                "type": "message_end",
                "message": {
                    "role": "user",
                    "content": synthetic,
                },
            })
        # Normal user message (must pass through)
        emit({
            "type": "message_end",
            "message": {
                "role": "user",
                "content": "Normal human message",
            },
        })
        # Assistant message starting with a harness prefix (must NOT be filtered)
        emit({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "Background job completed cleanly."}],
            },
        })
        emit({"type": "agent_end", "messages": [], "willRetry": False})
        with state_lock:
            state["is_streaming"] = False
        emit({"type": "agent_settled", "aborted": False})
        return

    if message == "background_activity_events":
        emit({"type": "agent_start"})
        # 1. setWidget with summary counts (running=1, waiting=1, queued=0 -> 2)
        emit({
            "type": "extension_ui_request",
            "id": "w-1",
            "method": "setWidget",
            "widgetKey": "gentle-agents",
            "widgetLines": [
                json.dumps({
                    "schema": "gentle-agents.activity/v1",
                    "summary": {"running": 1, "waiting": 1, "queued": 0, "done": 2},
                })
            ],
        })
        # 2. Duplicate total count (running=2, waiting=0 -> still 2): must NOT emit duplicate
        emit({
            "type": "extension_ui_request",
            "id": "w-2",
            "method": "setWidget",
            "widgetKey": "gentle-agents",
            "widgetLines": [
                json.dumps({
                    "schema": "gentle-agents.activity/v1",
                    "summary": {"running": 2, "waiting": 0, "queued": 0},
                })
            ],
        })
        # 3. setStatus for jobs with ANSI styling and integer count -> active_jobs = 2
        emit({
            "type": "extension_ui_request",
            "id": "s-1",
            "method": "setStatus",
            "statusKey": "gentle-agents-jobs",
            "statusText": "\u001b[33m2 jobs running\u001b[0m",
        })
        # 4. setWidget falling back to tasks[] without summary (1 waiting, 1 done -> 1)
        emit({
            "type": "extension_ui_request",
            "id": "w-3",
            "method": "setWidget",
            "widgetKey": "gentle-agents",
            "widgetLines": [
                json.dumps({
                    "schema": "gentle-agents.activity/v1",
                    "tasks": [
                        {"id": "t1", "summary": {"status": "waiting"}},
                        {"id": "t2", "summary": {"status": "completed"}},
                    ],
                })
            ],
        })
        # 5. setStatus non-empty without digits -> defaults to 1
        emit({
            "type": "extension_ui_request",
            "id": "s-2",
            "method": "setStatus",
            "statusKey": "BackgroundJobs",
            "statusText": "Running job",
        })
        # 6. setWidget cleared (empty widgetLines) -> active_subagents = 0
        emit({
            "type": "extension_ui_request",
            "id": "w-4",
            "method": "setWidget",
            "widgetKey": "gentle-agents",
            "widgetLines": [],
        })
        # 7. setStatus cleared (null statusText) -> active_jobs = 0
        emit({
            "type": "extension_ui_request",
            "id": "s-3",
            "method": "setStatus",
            "statusKey": "gentle-agents-jobs",
            "statusText": None,
        })
        emit({"type": "agent_end", "messages": [], "willRetry": False})
        with state_lock:
            state["is_streaming"] = False
        emit({"type": "agent_settled", "aborted": False})
        return

    # Default echo
    emit({"type": "agent_start"})
    emit(
        {
            "type": "message_end",
            "message": {"role": "assistant", "content": [{"type": "text", "text": f"echo:{message}"}]},
        }
    )
    emit({"type": "agent_end", "messages": [], "willRetry": False})
    with state_lock:
        state["is_streaming"] = False
    emit({"type": "agent_settled", "aborted": False})


def handle_command(cmd):
    record_cmd(cmd)
    req_id = cmd.get("id")
    cmd_type = cmd.get("type")

    if cmd_type == "extension_ui_response":
        resp_id = cmd.get("id")
        with state_lock:
            ui_responses[resp_id] = cmd
            ev = ui_events.get(resp_id)
        if ev is not None:
            ev.set()
        return

    if cmd_type == "get_state":
        # Support artificial delay for out-of-order response testing
        delay_ms = int(os.environ.get("FAKE_SLOW_FIRST_GET_STATE_MS", "0"))
        with state_lock:
            # Delay only the second get_state (first is startup readiness)
            get_state_count = sum(1 for c in command_log if c.get("type") == "get_state")
        if delay_ms > 0 and get_state_count == 2:
            def delayed():
                time.sleep(delay_ms / 1000.0)
                with state_lock:
                    data = {
                        "sessionId": "slow-first-response",
                        "sessionFile": state["session_file"],
                        "isStreaming": state["is_streaming"],
                        "isCompacting": state["is_compacting"],
                        "model": {"provider": state["model_provider"], "id": state["model_id"]},
                    }
                respond(req_id, "get_state", True, data)
            threading.Thread(target=delayed, daemon=True).start()
            return
        if delay_ms > 0 and get_state_count == 3:
            with state_lock:
                data = {
                    "sessionId": "fast-second-response",
                    "sessionFile": state["session_file"],
                    "isStreaming": state["is_streaming"],
                    "isCompacting": state["is_compacting"],
                    "model": {"provider": state["model_provider"], "id": state["model_id"]},
                }
            respond(req_id, "get_state", True, data)
            return

        with state_lock:
            model_obj = {"provider": state["model_provider"], "id": state["model_id"]}
            if state["model_context_window"] > 0:
                model_obj["contextWindow"] = state["model_context_window"]
            data = {
                "sessionId": state["session_id"],
                "sessionFile": state["session_file"],
                "isStreaming": state["is_streaming"],
                "isCompacting": state["is_compacting"],
                "model": model_obj,
            }
        respond(req_id, "get_state", True, data)
        return

    if cmd_type == "get_session_stats":
        with state_lock:
            mode = state["context_usage_mode"]
        if mode == "populated":
            data = {
                "contextUsage": {
                    "tokens": 45000,
                    "contextWindow": 200000,
                    "percent": 22.5,
                }
            }
        elif mode == "missing_percent":
            data = {
                "contextUsage": {
                    "tokens": 50000,
                    "contextWindow": 200000,
                    "percent": None,
                }
            }
        elif mode == "post_compaction":
            data = {
                "contextUsage": {
                    "tokens": None,
                    "contextWindow": 200000,
                    "percent": None,
                }
            }
        elif mode == "zero_window":
            data = {
                "contextUsage": {
                    "tokens": 100,
                    "contextWindow": 0,
                    "percent": 0.0,
                }
            }
        elif mode == "absent":
            data = {}
        else:
            data = {}
        respond(req_id, "get_session_stats", True, data)
        return

    if cmd_type == "prompt":
        msg = cmd.get("message", "")
        if msg.startswith("/stats_mode:"):
            with state_lock:
                state["context_usage_mode"] = msg.split(":", 1)[1]
            respond(req_id, "prompt", True, {"disposition": "handled"})
            return
        streaming_behavior = cmd.get("streamingBehavior")
        with state_lock:
            was_streaming = state["is_streaming"]
            if was_streaming and not streaming_behavior:
                respond(req_id, "prompt", False, error="Already streaming without streamingBehavior")
                return
            if was_streaming:
                respond(req_id, "prompt", True, {"disposition": "queued"})
                return
            if msg.startswith("/handled"):
                respond(req_id, "prompt", True, {"disposition": "handled"})
                return
            state["is_streaming"] = True
        respond(req_id, "prompt", True, {"disposition": "started"})
        threading.Thread(target=handle_prompt_scenario, args=(msg,), daemon=True).start()
        return

    if cmd_type == "clear_queue":
        respond(req_id, "clear_queue", True, {"steering": [], "followUp": []})
        return

    if cmd_type == "abort":
        abort_event.set()
        # Delay agent_settled slightly after abort response to exercise waiter
        respond(req_id, "abort", True)
        return

    if cmd_type == "switch_session":
        path = cmd.get("sessionPath")
        with state_lock:
            state["session_file"] = path
            state["session_id"] = "sess-switched"
        respond(req_id, "switch_session", True, {"cancelled": False})
        return

    if cmd_type == "new_session":
        with state_lock:
            state["session_file"] = "/tmp/new-session.jsonl"
            state["session_id"] = "sess-new"
        respond(req_id, "new_session", True, {"cancelled": False})
        return

    if cmd_type == "set_model":
        with state_lock:
            state["model_provider"] = cmd.get("provider", state["model_provider"])
            state["model_id"] = cmd.get("modelId", state["model_id"])
            data = {"provider": state["model_provider"], "id": state["model_id"]}
        respond(req_id, "set_model", True, data)
        return

    if cmd_type == "set_thinking_level":
        with state_lock:
            state["thinking"] = cmd.get("level", state["thinking"])
        respond(req_id, "set_thinking_level", True)
        return

    respond(req_id, cmd_type or "unknown", False, error=f"unknown command: {cmd_type}")


def main():
    sys.stderr.write("fake-pi-rpc started\n")
    sys.stderr.flush()
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            if os.environ.get("FAKE_IGNORE_STDIN_EOF") == "1":
                time.sleep(30.0)
            if log_dir:
                with open(os.path.join(log_dir, "shutdown.txt"), "w", encoding="utf-8") as f:
                    f.write("eof_clean")
            break
        line = line.rstrip(b"\r\n")
        if not line:
            continue
        cmd = json.loads(line.decode("utf-8"))
        handle_command(cmd)


if __name__ == "__main__":
    main()
"#;

fn write_fake_agent(dir: &TempDir) -> std::path::PathBuf {
    let script_path = dir.path().join("fake_pi_rpc.py");
    std::fs::write(&script_path, FAKE_PI_RPC_SCRIPT).expect("write fake script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();
    }
    script_path
}

fn base_spec(script: &Path, log_dir: &Path) -> SpawnSpec {
    let mut env = HashMap::new();
    env.insert(
        "FAKE_LOG_DIR".to_string(),
        log_dir.to_string_lossy().into_owned(),
    );
    SpawnSpec {
        runtime_id: "gentle-shell".to_string(),
        binary: Some(script.to_string_lossy().into_owned()),
        env,
        ..Default::default()
    }
}

async fn recv_event(rx: &mut broadcast::Receiver<AgentStreamEvent>) -> AgentStreamEvent {
    timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("timed out waiting for AgentStreamEvent")
        .expect("event channel closed unexpectedly")
}

#[tokio::test]
async fn lf_framing_preserves_unicode_u2028_and_u2029_and_crlf() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let runtime = PiRpcRuntime::new().with_startup_timeout(Duration::from_secs(5));

    let session = runtime
        .spawn(base_spec(&script, tmp.path()))
        .await
        .expect("spawn fake agent");
    let mut events = session.subscribe();

    let disposition = session
        .send("unicode_separators", &[], DeliveryMode::Default)
        .await
        .expect("send unicode prompt");
    assert_eq!(disposition, PromptDisposition::Started);

    let mut deltas = String::new();
    let mut final_msg = None;
    let mut settled = false;

    while !settled {
        match recv_event(&mut events).await {
            AgentStreamEvent::TextDelta { delta } => deltas.push_str(&delta),
            AgentStreamEvent::MessageEnd { role, text } => {
                assert_eq!(role, ChatRole::Assistant);
                final_msg = Some(text);
            }
            AgentStreamEvent::TurnSettled { aborted } => {
                assert!(!aborted);
                settled = true;
            }
            AgentStreamEvent::Error { message } => panic!("unexpected error event: {message}"),
            _ => {}
        }
    }

    let expected = "before\u{2028}middle\u{2029}after";
    assert_eq!(deltas, expected);
    assert_eq!(final_msg.as_deref(), Some(expected));

    session.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn async_out_of_order_response_correlation_by_id() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let mut spec = base_spec(&script, tmp.path());
    spec.env.insert(
        "FAKE_SLOW_FIRST_GET_STATE_MS".to_string(),
        "180".to_string(),
    );

    let runtime = PiRpcRuntime::new().with_startup_timeout(Duration::from_secs(5));
    let session: Arc<dyn AgentSession> = runtime.spawn(spec).await.expect("spawn fake agent");

    // Issue two get_state requests concurrently: the fake agent responds to the 2nd before the 1st.
    let s1 = Arc::clone(&session);
    let s2 = Arc::clone(&session);

    let first_fut = tokio::spawn(async move { s1.get_state().await });
    // Small stagger so first request arrives on stdin before the second
    tokio::time::sleep(Duration::from_millis(30)).await;
    let second_fut = tokio::spawn(async move { s2.get_state().await });

    let (first_res, second_res) = tokio::join!(first_fut, second_fut);
    let first_state = first_res.unwrap().expect("first get_state");
    let second_state = second_res.unwrap().expect("second get_state");

    assert_eq!(
        first_state.session_id.as_deref(),
        Some("slow-first-response")
    );
    assert_eq!(
        second_state.session_id.as_deref(),
        Some("fast-second-response")
    );

    session.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn streaming_deltas_tools_compaction_and_agent_settled_not_agent_end() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let runtime = PiRpcRuntime::new().with_startup_timeout(Duration::from_secs(5));

    let session: Arc<PiRpcSession> = runtime
        .spawn_typed(base_spec(&script, tmp.path()))
        .await
        .expect("spawn typed session");
    let mut events = session.subscribe();
    let settled_before = session.settled_runs();
    assert_eq!(settled_before, 0);

    let disposition = session
        .send("streaming_with_retry_and_tools", &[], DeliveryMode::Default)
        .await
        .expect("send prompt");
    assert_eq!(disposition, PromptDisposition::Started);

    let mut saw_run_start = false;
    let mut thinking = String::new();
    let mut text = String::new();
    let mut saw_tool_start = false;
    let mut saw_tool_update = false;
    let mut saw_tool_end = false;
    let mut saw_compaction_start = false;
    let mut compaction_summary = None;
    let mut verified_not_settled_on_agent_end = false;
    let settled_after_compaction;

    loop {
        match recv_event(&mut events).await {
            AgentStreamEvent::RunStart => saw_run_start = true,
            AgentStreamEvent::ThinkingDelta { delta } => thinking.push_str(&delta),
            AgentStreamEvent::TextDelta { delta } => text.push_str(&delta),
            AgentStreamEvent::ToolStart {
                call_id,
                tool_name,
                args,
            } => {
                assert_eq!(call_id, "call-1");
                assert_eq!(tool_name, "bash");
                assert_eq!(args["command"], "echo hi");
                saw_tool_start = true;
            }
            AgentStreamEvent::ToolUpdate {
                call_id,
                tool_name,
                content,
            } => {
                assert_eq!(call_id, "call-1");
                assert_eq!(tool_name, "bash");
                assert_eq!(content, "h");
                saw_tool_update = true;
            }
            AgentStreamEvent::ToolEnd {
                call_id,
                tool_name,
                is_error,
                output,
                duration_ms,
            } => {
                assert_eq!(call_id, "call-1");
                assert_eq!(tool_name, "bash");
                assert!(!is_error);
                assert_eq!(output, "hi\n");
                assert_eq!(duration_ms, Some(42));
                saw_tool_end = true;
            }
            AgentStreamEvent::MessageEnd {
                role: ChatRole::Assistant,
                ..
            } => {
                // Immediately after MessageEnd, the fake agent emits `agent_end` with willRetry=true
                // and sleeps 250ms before compaction & final `agent_settled`.
                // Verify we do NOT settle early on `agent_end`.
                let early = timeout(
                    Duration::from_millis(100),
                    session.wait_for_settled(settled_before),
                )
                .await;
                assert!(
                    early.is_err(),
                    "wait_for_settled must not resolve early on agent_end"
                );
                assert_eq!(session.settled_runs(), 0);
                verified_not_settled_on_agent_end = true;
            }
            AgentStreamEvent::CompactionStart => {
                saw_compaction_start = true;
            }
            AgentStreamEvent::CompactionEnd { summary } => {
                compaction_summary = summary;
            }
            AgentStreamEvent::TurnSettled { aborted } => {
                assert!(!aborted);
                settled_after_compaction = saw_compaction_start;
                break;
            }
            _ => {}
        }
    }

    assert!(saw_run_start);
    assert_eq!(thinking, "planning...");
    assert_eq!(text, "Running tool Final answer.");
    assert!(saw_tool_start);
    assert!(saw_tool_update);
    assert!(saw_tool_end);
    assert!(verified_not_settled_on_agent_end);
    assert!(saw_compaction_start);
    assert_eq!(
        compaction_summary.as_deref(),
        Some("Compacted context summary")
    );
    assert!(settled_after_compaction);
    assert_eq!(session.settled_runs(), 1);
    // wait_for_settled with previous count returns immediately (race-free)
    let aborted = session
        .wait_for_settled(settled_before)
        .await
        .expect("wait_for_settled");
    assert!(!aborted);

    session.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn extension_ui_request_and_response_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let runtime = PiRpcRuntime::new().with_startup_timeout(Duration::from_secs(5));

    let session = runtime
        .spawn(base_spec(&script, tmp.path()))
        .await
        .expect("spawn fake agent");
    let mut events = session.subscribe();

    session
        .send("ui_roundtrip", &[], DeliveryMode::Default)
        .await
        .expect("send ui_roundtrip");

    let mut seen_requests = Vec::new();
    let mut final_json_text = None;

    loop {
        match recv_event(&mut events).await {
            AgentStreamEvent::NeedsInput {
                request_id,
                input_kind,
                prompt,
                options,
            } => {
                seen_requests.push((
                    request_id.clone(),
                    input_kind,
                    prompt.clone(),
                    options.clone(),
                ));
                match request_id.as_str() {
                    "ui-confirm" => {
                        assert_eq!(input_kind, PendingInputKind::Confirm);
                        assert!(prompt.contains("Proceed?"));
                        assert!(prompt.contains("Apply changes"));
                        assert_eq!(options, None);
                        session
                            .respond_ui_request(
                                &request_id,
                                InputResponse::Confirmed { confirmed: true },
                            )
                            .await
                            .expect("respond confirm");
                    }
                    "ui-select" => {
                        assert_eq!(input_kind, PendingInputKind::Select);
                        assert_eq!(prompt, "Pick mode");
                        assert_eq!(
                            options,
                            Some(vec!["Allow".to_string(), "Block".to_string()])
                        );
                        session
                            .respond_ui_request(
                                &request_id,
                                InputResponse::Selected {
                                    value: "Allow".to_string(),
                                },
                            )
                            .await
                            .expect("respond select");
                    }
                    "ui-input" => {
                        assert_eq!(input_kind, PendingInputKind::Input);
                        assert_eq!(prompt, "Enter tag");
                        session
                            .respond_ui_request(
                                &request_id,
                                InputResponse::Text {
                                    value: "v1.2.3".to_string(),
                                },
                            )
                            .await
                            .expect("respond input");
                    }
                    "ui-cancel" => {
                        assert_eq!(input_kind, PendingInputKind::Input);
                        session
                            .respond_ui_request(&request_id, InputResponse::Cancelled)
                            .await
                            .expect("respond cancel");
                    }
                    other => panic!("unexpected NeedsInput request_id: {other}"),
                }
            }
            AgentStreamEvent::MessageEnd {
                role: ChatRole::Assistant,
                text,
            } => {
                final_json_text = Some(text);
            }
            AgentStreamEvent::TurnSettled { .. } => break,
            AgentStreamEvent::Error { message } => panic!("unexpected error: {message}"),
            _ => {}
        }
    }

    assert_eq!(
        seen_requests.len(),
        4,
        "fire-and-forget notify must not emit NeedsInput"
    );
    let collected: Value =
        serde_json::from_str(final_json_text.as_deref().expect("assistant summary")).unwrap();
    assert_eq!(collected["ui-confirm"]["type"], "extension_ui_response");
    assert_eq!(collected["ui-confirm"]["confirmed"], true);
    assert_eq!(collected["ui-select"]["value"], "Allow");
    assert_eq!(collected["ui-input"]["value"], "v1.2.3");
    assert_eq!(collected["ui-cancel"]["cancelled"], true);

    session.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn switch_session_while_streaming_sends_clear_queue_abort_waits_settled_then_switches() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let runtime = PiRpcRuntime::new().with_startup_timeout(Duration::from_secs(5));

    let session = runtime
        .spawn(base_spec(&script, tmp.path()))
        .await
        .expect("spawn fake agent");
    let mut events = session.subscribe();

    session
        .send("stream_until_aborted", &[], DeliveryMode::Default)
        .await
        .expect("start streaming");

    // Wait until streaming has started
    loop {
        if matches!(
            recv_event(&mut events).await,
            AgentStreamEvent::TextDelta { .. }
        ) {
            break;
        }
    }

    let target = tmp.path().join("rotated.jsonl");
    session
        .switch_session(&target)
        .await
        .expect("safe switch_session");

    let state = session.get_state().await.expect("get_state after switch");
    assert_eq!(
        state.session_file.as_deref(),
        Some(target.to_string_lossy().as_ref())
    );
    assert!(!state.is_streaming);

    // Inspect exact command ordering logged by the fake agent
    let raw = std::fs::read_to_string(tmp.path().join("commands.jsonl")).unwrap();
    let types: Vec<String> = raw
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();

    // Expected sequence:
    // get_state (startup), prompt, get_state (switch check), clear_queue, abort, switch_session, get_state (verify)
    let prompt_idx = types.iter().position(|t| t == "prompt").unwrap();
    let after_prompt = &types[prompt_idx + 1..];
    assert_eq!(
        after_prompt,
        &[
            "get_state",
            "clear_queue",
            "abort",
            "switch_session",
            "get_state"
        ]
    );

    session.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn orderly_shutdown_closes_stdin_cleanly_and_emits_exited() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let runtime = PiRpcRuntime::new()
        .with_startup_timeout(Duration::from_secs(5))
        .with_shutdown_timeout(Duration::from_secs(5));

    let session = runtime
        .spawn(base_spec(&script, tmp.path()))
        .await
        .expect("spawn fake agent");
    let mut events = session.subscribe();

    session.shutdown().await.expect("orderly shutdown");

    // Calling shutdown again is idempotent
    session.shutdown().await.expect("idempotent shutdown");

    let mut exit_code = None;
    while let Ok(Ok(ev)) = timeout(Duration::from_secs(2), events.recv()).await {
        if let AgentStreamEvent::Exited { code } = ev {
            exit_code = Some(code);
            break;
        }
    }
    assert_eq!(exit_code, Some(Some(0)));
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("shutdown.txt")).unwrap(),
        "eof_clean"
    );
}

#[tokio::test]
async fn spawn_passes_cli_flags_writes_mcp_json_switches_session_and_supports_images_model_new_session()
 {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let home_dir = tmp.path().join("agent-home");
    let session_dir = tmp.path().join("sessions");
    let target_session = session_dir.join("resume.jsonl");

    let mut spec = base_spec(&script, tmp.path());
    spec.home_dir = Some(home_dir.clone());
    spec.session_dir = Some(session_dir.clone());
    spec.session_file = Some(target_session.clone());
    spec.system_prompt = Some("Base prompt".to_string());
    spec.append_system_prompt = vec!["Extra rule 1".to_string(), "Extra rule 2".to_string()];
    spec.model = Some("anthropic/claude-sonnet-4".to_string());
    spec.thinking = Some("high".to_string());
    spec.read_only = true;
    spec.load_context_files = false;
    spec.mcp_servers = vec![McpServerConfig::http_bearer(
        "orchestrator",
        "http://127.0.0.1:43210/mcp",
        "secret-token",
    )];

    let runtime = PiRpcRuntime::new().with_startup_timeout(Duration::from_secs(5));
    assert_eq!(runtime.id(), "gentle-shell");

    let session = runtime.spawn(spec).await.expect("spawn with full spec");

    // Verify mcp.json was written into isolated home_dir
    let mcp_json_raw = std::fs::read_to_string(home_dir.join("mcp.json")).expect("mcp.json exists");
    let mcp_json: Value = serde_json::from_str(&mcp_json_raw).unwrap();
    assert_eq!(
        mcp_json["mcpServers"]["orchestrator"]["url"],
        "http://127.0.0.1:43210/mcp"
    );
    assert_eq!(
        mcp_json["mcpServers"]["orchestrator"]["headers"]["Authorization"],
        "Bearer secret-token"
    );
    assert_eq!(
        mcp_json["mcpServers"]["orchestrator"]["exposure"], "direct",
        "Pi defaults omitted MCP exposure to hidden codemode; runtime-configured servers must default to direct"
    );

    // Verify CLI arguments passed to process
    let argv: Vec<String> =
        serde_json::from_str(&std::fs::read_to_string(tmp.path().join("argv.json")).unwrap())
            .unwrap();
    assert!(argv.windows(2).any(|w| w == ["--mode", "rpc"]));
    assert!(
        argv.windows(2)
            .any(|w| w == ["--home", home_dir.to_string_lossy().as_ref()])
    );
    assert!(
        argv.windows(2)
            .any(|w| w == ["--session-dir", session_dir.to_string_lossy().as_ref()])
    );
    assert!(
        argv.windows(2)
            .any(|w| w == ["--system-prompt", "Base prompt"])
    );
    assert_eq!(
        argv.windows(2)
            .filter(|w| w[0] == "--append-system-prompt")
            .count(),
        2
    );
    assert!(argv.contains(&"--no-context-files".to_string()));
    assert!(
        argv.windows(2)
            .any(|w| w == ["--model", "anthropic/claude-sonnet-4"])
    );
    assert!(argv.windows(2).any(|w| w == ["--thinking", "high"]));
    assert!(
        argv.windows(2)
            .any(|w| w == ["--tools", "read,grep,find,ls"])
    );

    // Verify startup auto-switched to spec.session_file
    let state = session.get_state().await.unwrap();
    assert_eq!(
        state.session_file.as_deref(),
        Some(target_session.to_string_lossy().as_ref())
    );

    // Verify set_model + thinking
    session
        .set_model("openai", "gpt-5", Some("low"))
        .await
        .expect("set_model");
    let state = session.get_state().await.unwrap();
    assert_eq!(state.model.as_deref(), Some("openai/gpt-5"));

    // Verify new_session
    let new_state = session
        .new_session(Some(&target_session))
        .await
        .expect("new_session");
    assert_eq!(new_state.session_id.as_deref(), Some("sess-new"));

    // Verify handled disposition and image attachment serialization
    let handled = session
        .send(
            "/handled-cmd",
            &[ImageAttachment {
                mime_type: "image/png".to_string(),
                data_base64: "AAAA".to_string(),
            }],
            DeliveryMode::FollowUp,
        )
        .await
        .expect("send handled");
    assert_eq!(handled, PromptDisposition::Handled);

    session.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn abort_clears_queue_aborts_and_waits_for_agent_settled() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let runtime = PiRpcRuntime::new().with_startup_timeout(Duration::from_secs(5));

    let session = runtime
        .spawn_typed(base_spec(&script, tmp.path()))
        .await
        .expect("spawn fake agent");
    let mut events = session.subscribe();

    session
        .send("stream_until_aborted", &[], DeliveryMode::Default)
        .await
        .expect("start streaming");

    loop {
        if matches!(
            recv_event(&mut events).await,
            AgentStreamEvent::TextDelta { .. }
        ) {
            break;
        }
    }

    // Queue a steer message while streaming and confirm queued disposition
    let queued = session
        .send("change course", &[], DeliveryMode::Steer)
        .await
        .expect("steer while streaming");
    assert_eq!(queued, PromptDisposition::Queued);

    // Abort must clear_queue + abort + wait until agent_settled
    session.abort().await.expect("abort");
    assert_eq!(session.settled_runs(), 1);

    let state = session.get_state().await.unwrap();
    assert!(!state.is_streaming);

    session.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn shutdown_force_kills_unresponsive_child_after_timeout() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let mut spec = base_spec(&script, tmp.path());
    spec.env
        .insert("FAKE_IGNORE_STDIN_EOF".to_string(), "1".to_string());

    let runtime = PiRpcRuntime::new()
        .with_startup_timeout(Duration::from_secs(5))
        .with_shutdown_timeout(Duration::from_millis(150));

    let session = runtime.spawn(spec).await.expect("spawn fake agent");
    let mut events = session.subscribe();

    timeout(Duration::from_secs(3), session.shutdown())
        .await
        .expect("shutdown did not hang")
        .expect("shutdown succeeded");

    let mut saw_exited = false;
    while let Ok(Ok(ev)) = timeout(Duration::from_secs(2), events.recv()).await {
        if matches!(ev, AgentStreamEvent::Exited { .. }) {
            saw_exited = true;
            break;
        }
    }
    assert!(saw_exited, "expected Exited event after force-kill");
}

#[tokio::test]
async fn mcp_json_rejects_symlinks_hardens_home_dir_0700_and_writes_0600() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let runtime = PiRpcRuntime::new().with_startup_timeout(Duration::from_secs(5));

    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};

        // 1. Dangling symlink at home_dir/mcp.json must be rejected before spawning.
        let link_home = tmp.path().join("symlink-home");
        std::fs::create_dir_all(&link_home).unwrap();
        let target = tmp.path().join("outside-mcp.json");
        symlink(&target, link_home.join("mcp.json")).unwrap();

        let mut bad_spec = base_spec(&script, tmp.path());
        bad_spec.home_dir = Some(link_home.clone());
        bad_spec.mcp_servers = vec![McpServerConfig::http_bearer(
            "orchestrator",
            "http://127.0.0.1:43210/mcp",
            "top-secret-bearer-token",
        )];

        let err = match runtime.spawn(bad_spec).await {
            Ok(_) => panic!("expected symlink rejection when writing mcp.json"),
            Err(err) => err,
        };
        assert!(
            err.to_string().to_lowercase().contains("symlink"),
            "expected symlink error, got: {err:#}"
        );
        assert!(
            !target.exists(),
            "symlink target must not be created by write_mcp_json"
        );

        // 2. Existing loose 0755 home_dir must be hardened to 0700 and mcp.json written as 0600.
        let home_dir = tmp.path().join("hardened-home");
        std::fs::create_dir_all(&home_dir).unwrap();
        std::fs::set_permissions(&home_dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut spec = base_spec(&script, tmp.path());
        spec.home_dir = Some(home_dir.clone());
        spec.mcp_servers = vec![McpServerConfig::http_bearer(
            "orchestrator",
            "http://127.0.0.1:43210/mcp",
            "top-secret-bearer-token",
        )];

        let session = runtime.spawn(spec).await.expect("spawn with hardened home");

        let home_mode = std::fs::metadata(&home_dir).unwrap().permissions().mode() & 0o777;
        let mcp_mode = std::fs::metadata(home_dir.join("mcp.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(home_mode, 0o700, "home_dir should be hardened to 0700");
        assert_eq!(mcp_mode, 0o600, "mcp.json should have mode 0600");

        session.shutdown().await.expect("shutdown");
    }
}

#[test]
fn mcp_server_config_debug_redacts_bearer_token() {
    let secret = "super-secret-bearer-token-9876543210";
    let cfg = McpServerConfig::http_bearer("orchestrator", "http://127.0.0.1:43210/mcp", secret);

    let dbg = format!("{cfg:?}");
    assert!(
        !dbg.contains(secret),
        "Debug output must not leak bearer token: {dbg}"
    );
    assert!(
        dbg.contains("Authorization") && dbg.contains("<redacted>"),
        "Debug output should show header key with <redacted>: {dbg}"
    );

    let spec = SpawnSpec {
        mcp_servers: vec![cfg],
        ..Default::default()
    };
    let spec_dbg = format!("{spec:?}");
    assert!(
        !spec_dbg.contains(secret),
        "SpawnSpec Debug output must not leak bearer token: {spec_dbg}"
    );
}

#[tokio::test]
async fn filters_hidden_custom_and_synthetic_harness_messages() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let runtime = PiRpcRuntime::new().with_startup_timeout(Duration::from_secs(5));

    let session = runtime
        .spawn(base_spec(&script, tmp.path()))
        .await
        .expect("spawn fake agent");
    let mut events = session.subscribe();

    session
        .send("filter_internal_messages", &[], DeliveryMode::Default)
        .await
        .expect("send filter_internal_messages");

    let mut received_messages = Vec::new();
    loop {
        match recv_event(&mut events).await {
            AgentStreamEvent::MessageEnd { role, text } => {
                received_messages.push((role, text));
            }
            AgentStreamEvent::TurnSettled { .. } => break,
            AgentStreamEvent::Error { message } => panic!("unexpected error: {message}"),
            _ => {}
        }
    }

    assert_eq!(
        received_messages,
        vec![
            (ChatRole::SystemNotice, "Visible custom notice".to_string()),
            (ChatRole::User, "Normal human message".to_string()),
            (
                ChatRole::Assistant,
                "Background job completed cleanly.".to_string(),
            ),
        ]
    );

    session.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn maps_gentle_agents_widget_and_jobs_status_to_background_activity() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let runtime = PiRpcRuntime::new().with_startup_timeout(Duration::from_secs(5));

    let session = runtime
        .spawn(base_spec(&script, tmp.path()))
        .await
        .expect("spawn fake agent");
    let mut events = session.subscribe();

    session
        .send("background_activity_events", &[], DeliveryMode::Default)
        .await
        .expect("send background_activity_events");

    let mut activities = Vec::new();
    let mut saw_needs_input = false;
    loop {
        match recv_event(&mut events).await {
            AgentStreamEvent::BackgroundActivity {
                active_subagents,
                active_jobs,
                summary,
            } => {
                activities.push((active_subagents, active_jobs, summary));
            }
            AgentStreamEvent::NeedsInput { .. } => saw_needs_input = true,
            AgentStreamEvent::TurnSettled { .. } => break,
            AgentStreamEvent::Error { message } => panic!("unexpected error: {message}"),
            _ => {}
        }
    }

    assert!(
        !saw_needs_input,
        "setWidget and setStatus must not emit NeedsInput"
    );
    let counts: Vec<(usize, usize)> = activities.iter().map(|(s, j, _)| (*s, *j)).collect();
    assert_eq!(counts, vec![(2, 0), (2, 2), (1, 2), (1, 1), (0, 1), (0, 0)]);
    assert!(activities[0].2.is_some());
    assert!(activities[5].2.is_none());

    session.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn get_context_usage_parses_populated_computed_percent_post_compaction_fallback_and_model() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let runtime = PiRpcRuntime::new().with_startup_timeout(Duration::from_secs(5));

    // 1. Session with contextUsage absent at startup falls back to model + model.contextWindow from get_state.
    let mut spec = base_spec(&script, tmp.path());
    spec.env
        .insert("FAKE_CONTEXT_USAGE_MODE".to_string(), "absent".to_string());
    spec.env.insert(
        "FAKE_MODEL_CONTEXT_WINDOW".to_string(),
        "200000".to_string(),
    );

    let session = runtime.spawn(spec).await.expect("spawn fake agent");
    let startup_usage = session
        .get_context_usage()
        .await
        .expect("get_context_usage at startup");
    assert_eq!(
        startup_usage,
        Some(ContextUsage {
            tokens: None,
            context_window: 200_000,
            percent: None,
            model: Some("anthropic/claude-sonnet-4".into()),
            thinking_level: None,
            totals: None,
        })
    );

    // 2. Populated contextUsage returns tokens, context_window, percent, and cached model.
    session
        .send("/stats_mode:populated", &[], DeliveryMode::Default)
        .await
        .unwrap();
    let populated = session
        .get_context_usage()
        .await
        .expect("populated get_context_usage");
    assert_eq!(
        populated,
        Some(ContextUsage {
            tokens: Some(45_000),
            context_window: 200_000,
            percent: Some(22.5),
            model: Some("anthropic/claude-sonnet-4".into()),
            thinking_level: None,
            totals: None,
        })
    );

    // 3. set_model updates cached model, and missing percent is computed from tokens / context_window.
    session.set_model("openai", "gpt-5", None).await.unwrap();
    session
        .send("/stats_mode:missing_percent", &[], DeliveryMode::Default)
        .await
        .unwrap();
    let computed = session
        .get_context_usage()
        .await
        .expect("computed percent get_context_usage");
    assert_eq!(
        computed,
        Some(ContextUsage {
            tokens: Some(50_000),
            context_window: 200_000,
            percent: Some(25.0),
            model: Some("openai/gpt-5".into()),
            thinking_level: None,
            totals: None,
        })
    );

    // 4. Post-compaction (tokens: null, percent: null) preserves context_window and model.
    session
        .send("/stats_mode:post_compaction", &[], DeliveryMode::Default)
        .await
        .unwrap();
    let post_compaction = session
        .get_context_usage()
        .await
        .expect("post-compaction get_context_usage");
    assert_eq!(
        post_compaction,
        Some(ContextUsage {
            tokens: None,
            context_window: 200_000,
            percent: None,
            model: Some("openai/gpt-5".into()),
            thinking_level: None,
            totals: None,
        })
    );

    // 5. Explicit contextWindow == 0 returns None.
    session
        .send("/stats_mode:zero_window", &[], DeliveryMode::Default)
        .await
        .unwrap();
    assert_eq!(
        session
            .get_context_usage()
            .await
            .expect("zero_window get_context_usage"),
        None
    );

    session.shutdown().await.expect("shutdown");

    // 6. Absent contextUsage without cached model.contextWindow returns None.
    let mut no_window_spec = base_spec(&script, tmp.path());
    no_window_spec
        .env
        .insert("FAKE_CONTEXT_USAGE_MODE".to_string(), "absent".to_string());
    let session2 = runtime
        .spawn(no_window_spec)
        .await
        .expect("spawn fake agent without contextWindow");
    assert_eq!(
        session2
            .get_context_usage()
            .await
            .expect("absent without window"),
        None
    );
    session2.shutdown().await.expect("shutdown session2");
}

#[tokio::test]
async fn tool_policy_translates_to_lean_pi_cli_flags_for_central_and_workers() {
    let tmp = TempDir::new().unwrap();
    let script = write_fake_agent(&tmp);
    let runtime = PiRpcRuntime::new().with_startup_timeout(Duration::from_secs(5));

    // 1. Central lean policy
    let mut central_spec = base_spec(&script, tmp.path());
    central_spec.role = AgentRole::Central;
    central_spec.system_prompt = Some("Central only".into());
    central_spec.tool_policy = ToolPolicy::central_orchestrator();
    let central = runtime.spawn(central_spec).await.expect("spawn central");
    let central_argv: Vec<String> =
        serde_json::from_str(&std::fs::read_to_string(tmp.path().join("argv.json")).unwrap())
            .unwrap();
    assert!(central_argv.contains(&"--no-builtin-tools".to_string()));
    assert!(central_argv.contains(&"--no-skills".to_string()));
    assert!(central_argv.contains(&"--no-skill-registry".to_string()));
    assert!(central_argv.contains(&"--no-prompt-templates".to_string()));
    assert!(central_argv.contains(&"--no-themes".to_string()));
    assert!(
        central_argv
            .windows(2)
            .any(|w| w == ["--tools", "mcp__*,mem_*,ask_user*"])
    );
    assert!(!central_argv.contains(&"--no-mcp".to_string()));
    let central_env: HashMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(tmp.path().join("env.json")).unwrap())
            .unwrap();
    assert_eq!(
        central_env
            .get("GENTLE_SHELL_INTERACTIVE_HOST")
            .map(String::as_str),
        Some("1"),
        "Central needs interactive host enabled so ask_user* tools work in RPC mode"
    );
    assert_eq!(
        central_env
            .get("GENTLE_PI_AGENTS_CHILD")
            .map(String::as_str),
        Some("1"),
        "Central must disable nested subagent/primary-session harness bloat"
    );
    assert_eq!(
        central_env
            .get("GENTLE_PI_AGENTS_NO_SKILLS_CATALOG")
            .map(String::as_str),
        Some("1"),
        "Central must suppress bundled gentle-pi skills catalog when allow_skills=false"
    );
    central.shutdown().await.unwrap();

    // 2. Worker read-only scoped policy
    let mut worker_spec = base_spec(&script, tmp.path());
    worker_spec.role = AgentRole::Worker;
    worker_spec.read_only = true;
    worker_spec.tool_policy = ToolPolicy::worker_scoped(true, false);
    let worker = runtime.spawn(worker_spec).await.expect("spawn worker");
    let worker_argv: Vec<String> =
        serde_json::from_str(&std::fs::read_to_string(tmp.path().join("argv.json")).unwrap())
            .unwrap();
    assert!(worker_argv.contains(&"--no-mcp".to_string()));
    assert!(worker_argv.contains(&"--no-skills".to_string()));
    assert!(
        worker_argv
            .windows(2)
            .any(|w| w == ["--tools", "read,grep,find,ls,ask_user*"])
    );
    let worker_env: HashMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(tmp.path().join("env.json")).unwrap())
            .unwrap();
    assert_eq!(
        worker_env
            .get("GENTLE_SHELL_INTERACTIVE_HOST")
            .map(String::as_str),
        Some("1"),
        "Workers must keep interactive host enabled so NeedsInput dialogs work"
    );
    assert_eq!(
        worker_env.get("GENTLE_PI_AGENTS_CHILD").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        worker_env
            .get("GENTLE_PI_AGENTS_NO_SKILLS_CATALOG")
            .map(String::as_str),
        Some("1")
    );
    worker.shutdown().await.unwrap();
}

#[test]
fn parse_list_models_table_extracts_providers_windows_and_capabilities() {
    let table = "\
No models available for some-other-provider right now
Error: failed to inspect optional bridge cache file
provider       model                        context  max-out  thinking  images
claude-bridge  claude-fable-5-2             1M       128K     yes       yes
openai-codex   gpt-5.6-luna                 272K     128K     yes       yes
cliproxy       gemini-3.8-flash-high        1.0M     65.5K    no        yes
";
    let models = orchestrator_core::runtime::pi_rpc::parse_list_models_table(table);
    assert_eq!(models.len(), 3);
    assert_eq!(models[0].id, "claude-bridge/claude-fable-5-2");
    assert_eq!(models[0].context_window, Some(1_000_000));
    assert_eq!(models[0].max_output_tokens, Some(128_000));
    assert!(models[0].supports_thinking);
    assert!(models[0].supports_images);
    assert!(!models[0].thinking_levels.is_empty());
    assert_eq!(models[1].context_window, Some(272_000));
    assert_eq!(models[2].max_output_tokens, Some(65_500));
    assert!(!models[2].supports_thinking);
    assert!(models[2].thinking_levels.is_empty());
}
