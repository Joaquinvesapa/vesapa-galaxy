use orchestrator_protocol::{
    AgentStreamEvent, ChatMessage, ChatRole, ClientMessage, ContextUsage, DeliveryMode,
    ImageAttachment, InputResponse, ModelInfo, PendingInputKind, PendingInputRecord,
    PendingInputStatus, ProfileSummary, ServerMessage, UsageTotals, WorkerEventKind,
    WorkerEventRecord, WorkerRecord, WorkerStatus,
};
use serde_json::json;

#[test]
fn client_message_wire_tags_match_architecture() {
    let cases = vec![
        (
            ClientMessage::Auth {
                token: "secret-token".into(),
            },
            "auth",
        ),
        (
            ClientMessage::ChatSend {
                text: "hello".into(),
                images: vec![],
                delivery_mode: DeliveryMode::Default,
            },
            "chat.send",
        ),
        (ClientMessage::ChatAbort, "chat.abort"),
        (ClientMessage::ChatNewSession, "chat.new_session"),
        (
            ClientMessage::ChatHistory {
                cursor: Some(42),
                limit: Some(50),
            },
            "chat.history",
        ),
        (
            ClientMessage::ChatRespondInput {
                request_id: "chat-req-1".into(),
                response: InputResponse::Confirmed { confirmed: true },
            },
            "chat.respond_input",
        ),
        (ClientMessage::WorkerList, "worker.list"),
        (
            ClientMessage::WorkerSubscribe {
                worker_id: "w-1".into(),
            },
            "worker.subscribe",
        ),
        (
            ClientMessage::WorkerUnsubscribe {
                worker_id: "w-1".into(),
            },
            "worker.unsubscribe",
        ),
        (
            ClientMessage::WorkerSend {
                worker_id: "w-1".into(),
                text: "continue".into(),
                images: vec![],
                delivery_mode: DeliveryMode::Steer,
            },
            "worker.send",
        ),
        (
            ClientMessage::WorkerAbort {
                worker_id: "w-1".into(),
            },
            "worker.abort",
        ),
        (
            ClientMessage::WorkerStop {
                worker_id: "w-1".into(),
            },
            "worker.stop",
        ),
        (
            ClientMessage::WorkerResume {
                worker_id: "w-1".into(),
            },
            "worker.resume",
        ),
        (
            ClientMessage::WorkerDismiss {
                worker_id: "w-1".into(),
            },
            "worker.dismiss",
        ),
        (
            ClientMessage::WorkerRespondInput {
                worker_id: "w-1".into(),
                request_id: "req-1".into(),
                response: InputResponse::Confirmed { confirmed: true },
            },
            "worker.respond_input",
        ),
        (ClientMessage::ProfileList, "profile.list"),
        (
            ClientMessage::ModelList { runtime: None },
            "model.list",
        ),
        (
            ClientMessage::ChatSetModel {
                model: "claude-bridge/claude-sonnet-5-5".into(),
                thinking: Some("low".into()),
            },
            "chat.set_model",
        ),
        (
            ClientMessage::WorkerSetModel {
                worker_id: "w-1".into(),
                model: "openai-codex/gpt-6-luna".into(),
                thinking: Some("medium".into()),
            },
            "worker.set_model",
        ),
        (
            ClientMessage::DefaultsSetWorkerModel {
                model: Some("claude-bridge/claude-sonnet-5-5".into()),
                thinking: Some("medium".into()),
            },
            "defaults.set_worker_model",
        ),
    ];

    for (msg, expected_tag) in cases {
        let value = serde_json::to_value(&msg).expect("serialize client message");
        assert_eq!(value["type"], expected_tag);
        let decoded: ClientMessage =
            serde_json::from_value(value).expect("deserialize client message");
        assert_eq!(decoded, msg);
    }
}

#[test]
fn client_chat_send_defaults_optional_fields() {
    let raw = json!({
        "type": "chat.send",
        "text": "status update?"
    });
    let parsed: ClientMessage = serde_json::from_value(raw).expect("parse minimal chat.send");
    assert_eq!(
        parsed,
        ClientMessage::ChatSend {
            text: "status update?".into(),
            images: vec![],
            delivery_mode: DeliveryMode::Default,
        }
    );
}

#[test]
fn client_worker_send_preserves_images_and_defaults_optional_fields() {
    // Backward compatibility: minimal JSON without `images` or `delivery_mode` still parses.
    let minimal = json!({
        "type": "worker.send",
        "worker_id": "w-1",
        "text": "continue"
    });
    let parsed_min: ClientMessage =
        serde_json::from_value(minimal).expect("parse minimal worker.send");
    assert_eq!(
        parsed_min,
        ClientMessage::WorkerSend {
            worker_id: "w-1".into(),
            text: "continue".into(),
            images: vec![],
            delivery_mode: DeliveryMode::Default,
        }
    );

    // With images: deserializing and re-serializing must preserve the image attachments.
    let attachment = ImageAttachment {
        mime_type: "image/png".into(),
        data_base64: "iVBORw0KGgo=".into(),
    };
    let with_images = json!({
        "type": "worker.send",
        "worker_id": "w-1",
        "text": "inspect screenshot",
        "images": [attachment],
        "delivery_mode": "follow_up"
    });
    let parsed: ClientMessage =
        serde_json::from_value(with_images.clone()).expect("parse worker.send with images");
    let reencoded = serde_json::to_value(&parsed).expect("serialize worker.send with images");
    assert_eq!(reencoded, with_images);
}

#[test]
fn server_message_round_trip_covers_worker_and_stream_events() {
    let worker = WorkerRecord {
        id: "w-1".into(),
        label: "Implement auth".into(),
        profile_id: "coder".into(),
        runtime: "gentle-shell".into(),
        model: Some("anthropic/claude-sonnet".into()),
        thinking: None,
        cwd: Some("/tmp/demo".into()),
        status: WorkerStatus::WaitingInput,
        session_ref: Some("/tmp/s1.jsonl".into()),
        latest_summary: "Waiting for migration confirmation".into(),
        created_at: 1_700_000_000,
        updated_at: 1_700_000_010,
    };

    let input = PendingInputRecord {
        id: "req-9".into(),
        worker_id: "w-1".into(),
        kind: PendingInputKind::Confirm,
        prompt: "Run database migration?".into(),
        options: None,
        status: PendingInputStatus::Open,
        answer: None,
        created_at: 1_700_000_010,
        resolved_at: None,
    };

    let messages = vec![
        ServerMessage::AuthOk {
            version: "0.1.0".into(),
            daemon_id: "d-1".into(),
        },
        ServerMessage::ChatSnapshot {
            session_id: "s-1".into(),
            messages: vec![ChatMessage {
                id: 1,
                session_id: "s-1".into(),
                role: ChatRole::Assistant,
                content: json!({ "text": "Ready." }),
                created_at: 1_700_000_001,
            }],
            has_more: false,
            next_cursor: None,
        },
        ServerMessage::ChatNeedsInput {
            request_id: "chat-req-1".into(),
            kind: PendingInputKind::Select,
            prompt: "Confirm removing worktree?".into(),
            options: Some(vec!["yes".into(), "no".into()]),
        },
        ServerMessage::ChatInputResolved {
            request_id: "chat-req-1".into(),
            status: PendingInputStatus::Answered,
        },
        ServerMessage::WorkerSnapshot {
            workers: vec![worker.clone()],
            pending_inputs: vec![input.clone()],
        },
        ServerMessage::WorkerUpdated { worker },
        ServerMessage::WorkerDismissed {
            worker_id: "w-1".into(),
        },
        ServerMessage::WorkerHistory {
            worker_id: "w-1".into(),
            events: vec![WorkerEventRecord {
                id: 1,
                worker_id: "w-1".into(),
                seq: 1,
                kind: WorkerEventKind::Milestone,
                payload: json!({ "summary": "Tests passing" }),
                created_at: 1_700_000_005,
            }],
        },
        ServerMessage::WorkerEvent {
            worker_id: "w-1".into(),
            event: AgentStreamEvent::ToolEnd {
                call_id: "c-1".into(),
                tool_name: "bash".into(),
                is_error: false,
                output: "ok".into(),
                duration_ms: Some(120),
            },
        },
        ServerMessage::WorkerEvent {
            worker_id: "w-1".into(),
            event: AgentStreamEvent::BackgroundActivity {
                active_subagents: 2,
                active_jobs: 1,
                summary: Some("Waiting on 2 subagents and 1 job".into()),
            },
        },
        ServerMessage::WorkerNeedsInput { input },
        ServerMessage::ProfileSnapshot {
            profiles: vec![ProfileSummary {
                id: "coder".into(),
                name: "Code Implementer".into(),
                description: "Implements scoped tasks".into(),
                runtime: "gentle-shell".into(),
                model: None,
                read_only: false,
            }],
        },
        ServerMessage::ModelSnapshot {
            runtime: "gentle-shell".into(),
            models: vec![ModelInfo {
                id: "claude-bridge/claude-sonnet-5-5".into(),
                provider: "claude-bridge".into(),
                model_id: "claude-sonnet-5-5".into(),
                display_name: Some("Claude Sonnet 5.5".into()),
                context_window: Some(1_000_000),
                max_output_tokens: Some(128_000),
                supports_thinking: true,
                supports_images: true,
                thinking_levels: vec!["off".into(), "low".into(), "medium".into(), "high".into()],
            }],
            central_model: Some("claude-bridge/claude-sonnet-5-5".into()),
            central_thinking: Some("low".into()),
            default_worker_model: None,
            default_worker_thinking: None,
        },
        ServerMessage::ChatModelUpdated {
            runtime: "gentle-shell".into(),
            model: Some("claude-bridge/claude-sonnet-5-5".into()),
            thinking: Some("low".into()),
        },
        ServerMessage::Error {
            code: "unauthorized".into(),
            message: "invalid token".into(),
        },
    ];

    for msg in messages {
        let encoded = serde_json::to_string(&msg).expect("serialize server message");
        let decoded: ServerMessage =
            serde_json::from_str(&encoded).expect("deserialize server message");
        assert_eq!(decoded, msg);
    }

    let dismissed_val = serde_json::to_value(ServerMessage::WorkerDismissed {
        worker_id: "w-1".into(),
    })
    .expect("serialize worker.dismissed");
    assert_eq!(dismissed_val["type"], "worker.dismissed");
    assert_eq!(dismissed_val["worker_id"], "w-1");

    let chat_needs_val = serde_json::to_value(ServerMessage::ChatNeedsInput {
        request_id: "chat-req-2".into(),
        kind: PendingInputKind::Confirm,
        prompt: "Remove worktree?".into(),
        options: None,
    })
    .expect("serialize chat.needs_input");
    assert_eq!(chat_needs_val["type"], "chat.needs_input");
    assert_eq!(chat_needs_val["request_id"], "chat-req-2");
    assert_eq!(chat_needs_val["kind"], "confirm");

    let chat_resolved_val = serde_json::to_value(ServerMessage::ChatInputResolved {
        request_id: "chat-req-2".into(),
        status: PendingInputStatus::Cancelled,
    })
    .expect("serialize chat.input_resolved");
    assert_eq!(chat_resolved_val["type"], "chat.input_resolved");
    assert_eq!(chat_resolved_val["request_id"], "chat-req-2");
    assert_eq!(chat_resolved_val["status"], "cancelled");
}

#[test]
fn server_context_usage_round_trips_and_defaults_optional_fields() {
    let populated = ContextUsage {
        tokens: Some(42_000),
        context_window: 200_000,
        percent: Some(21.0),
        model: Some("anthropic/claude-sonnet-4".into()),
        thinking_level: Some("medium".into()),
        totals: Some(UsageTotals {
            input_tokens: 1_200,
            output_tokens: 4_500,
            cache_read_tokens: 80_000,
            cache_write_tokens: 12_000,
            cost_usd: 0.24,
            turns: 3,
        }),
    };
    let post_compaction = ContextUsage {
        tokens: None,
        context_window: 200_000,
        percent: None,
        model: Some("anthropic/claude-sonnet-4".into()),
        thinking_level: None,
        totals: None,
    };

    let cases = vec![
        (
            ServerMessage::ChatContextUsage {
                usage: Some(populated.clone()),
            },
            "chat.context_usage",
        ),
        (
            ServerMessage::ChatContextUsage {
                usage: Some(post_compaction.clone()),
            },
            "chat.context_usage",
        ),
        (
            ServerMessage::ChatContextUsage { usage: None },
            "chat.context_usage",
        ),
        (
            ServerMessage::WorkerContextUsage {
                worker_id: "w-1".into(),
                usage: populated,
            },
            "worker.context_usage",
        ),
        (
            ServerMessage::WorkerContextUsage {
                worker_id: "w-2".into(),
                usage: post_compaction,
            },
            "worker.context_usage",
        ),
    ];

    for (msg, expected_tag) in cases {
        let value = serde_json::to_value(&msg).expect("serialize context usage message");
        assert_eq!(value["type"], expected_tag);
        let decoded: ServerMessage =
            serde_json::from_value(value).expect("deserialize context usage message");
        assert_eq!(decoded, msg);
    }

    // Minimal payload with optional fields omitted must default tokens/percent/model to None.
    let minimal = json!({
        "type": "worker.context_usage",
        "worker_id": "w-min",
        "usage": {
            "context_window": 128000
        }
    });
    let parsed: ServerMessage =
        serde_json::from_value(minimal).expect("parse minimal worker.context_usage");
    assert_eq!(
        parsed,
        ServerMessage::WorkerContextUsage {
            worker_id: "w-min".into(),
            usage: ContextUsage {
                tokens: None,
                context_window: 128_000,
                percent: None,
                model: None,
                thinking_level: None,
                totals: None,
            },
        }
    );
}
