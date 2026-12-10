//! Loopback WebSocket client gateway (`/ws`) with Origin guard and first-frame token auth.

use std::collections::HashSet;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use orchestrator_protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage};
use tokio::sync::{broadcast, mpsc};
use tokio::time::timeout;
use tracing::{debug, warn};

use crate::auth::{constant_time_eq, is_allowed_origin};
use crate::server::DaemonState;

const AUTH_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_CHAT_HISTORY_LIMIT: usize = 100;
const MAX_CHAT_HISTORY_LIMIT: usize = 500;
const DEFAULT_WORKER_HISTORY_LIMIT: usize = 200;
const OUTBOUND_CHANNEL_CAPACITY: usize = 256;

/// Upgrades `GET /ws` after enforcing strict loopback `Origin` validation.
pub async fn handle_ws_upgrade(
    State(state): State<Arc<DaemonState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let mut origins = headers.get_all(ORIGIN).iter();
    let origin = match (origins.next(), origins.next()) {
        (None, _) => None,
        (Some(_), Some(_)) => {
            return (StatusCode::FORBIDDEN, "duplicate Origin headers").into_response();
        }
        (Some(val), None) => match val.to_str() {
            Ok(s) => Some(s),
            Err(_) => {
                return (StatusCode::FORBIDDEN, "invalid Origin header").into_response();
            }
        },
    };

    if !is_allowed_origin(origin) {
        return (StatusCode::FORBIDDEN, "disallowed Origin header").into_response();
    }

    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(mut socket: WebSocket, state: Arc<DaemonState>) {
    if !perform_auth_handshake(&mut socket, &state).await {
        return;
    }

    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<ServerMessage>(OUTBOUND_CHANNEL_CAPACITY);
    let subscribed_workers: Arc<RwLock<HashSet<String>>> = Arc::new(RwLock::new(HashSet::new()));

    // Dedicated writer task serializes outbound ServerMessages to the WebSocket.
    let writer_handle = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let Ok(payload) = serde_json::to_string(&msg) else {
                warn!("failed to serialize ServerMessage");
                continue;
            };
            if ws_tx.send(Message::Text(payload.into())).await.is_err() {
                break;
            }
        }
        let _ = ws_tx.close().await;
    });

    // Dedicated broadcast forwarder relays manager events without blocking on client commands.
    let mut broadcast_rx = state.manager.subscribe();
    let broadcast_tx = out_tx.clone();
    let broadcast_subs = Arc::clone(&subscribed_workers);
    let broadcast_handle = tokio::spawn(async move {
        loop {
            match broadcast_rx.recv().await {
                Ok(msg) => {
                    let should_send = match &msg {
                        ServerMessage::ChatEvent { .. }
                        | ServerMessage::ChatSnapshot { .. }
                        | ServerMessage::ChatContextUsage { .. }
                        | ServerMessage::ChatModelUpdated { .. }
                        | ServerMessage::ModelSnapshot { .. }
                        | ServerMessage::ChatNeedsInput { .. }
                        | ServerMessage::ChatInputResolved { .. }
                        | ServerMessage::WorkerUpdated { .. }
                        | ServerMessage::WorkerContextUsage { .. }
                        | ServerMessage::WorkerNeedsInput { .. }
                        | ServerMessage::WorkerInputResolved { .. } => true,
                        ServerMessage::WorkerDismissed { worker_id } => {
                            broadcast_subs
                                .write()
                                .expect("subscribed_workers lock")
                                .remove(worker_id);
                            true
                        }
                        ServerMessage::WorkerEvent { worker_id, .. } => broadcast_subs
                            .read()
                            .expect("subscribed_workers lock")
                            .contains(worker_id),
                        _ => false,
                    };
                    if should_send && broadcast_tx.send(msg).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    warn!(
                        skipped,
                        "websocket client lagged behind daemon broadcast stream"
                    );
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    while let Some(frame) = ws_rx.next().await {
        match frame {
            Ok(Message::Text(text)) => {
                let parsed: ClientMessage = match serde_json::from_str(&text) {
                    Ok(msg) => msg,
                    Err(err) => {
                        let _ = out_tx
                            .send(ServerMessage::Error {
                                code: "invalid_message".to_string(),
                                message: format!("failed to parse client message: {err}"),
                            })
                            .await;
                        continue;
                    }
                };
                handle_client_message(&state, &subscribed_workers, &out_tx, parsed).await;
            }
            Ok(Message::Binary(_)) => {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "unsupported_frame".to_string(),
                        message: "binary WebSocket frames are not supported".to_string(),
                    })
                    .await;
            }
            Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => {}
            Ok(Message::Close(_)) => break,
            Err(err) => {
                debug!(error = %err, "websocket receive error");
                break;
            }
        }
    }

    broadcast_handle.abort();
    drop(out_tx);
    let _ = writer_handle.await;
}

async fn perform_auth_handshake(socket: &mut WebSocket, state: &DaemonState) -> bool {
    let handshake = timeout(AUTH_HANDSHAKE_TIMEOUT, async {
        loop {
            match socket.recv().await {
                Some(Ok(Message::Text(text))) => return Ok(text.to_string()),
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => continue,
                Some(Ok(Message::Close(_))) | None => return Err("connection closed before auth"),
                Some(Ok(Message::Binary(_))) => {
                    return Err("first frame must be a JSON auth frame");
                }
                Some(Err(_)) => return Err("websocket read error during auth"),
            }
        }
    })
    .await;

    let raw_text = match handshake {
        Ok(Ok(text)) => text,
        Ok(Err(reason)) => {
            send_auth_error_and_close(socket, reason).await;
            return false;
        }
        Err(_) => {
            send_auth_error_and_close(socket, "authentication handshake timed out").await;
            return false;
        }
    };

    match serde_json::from_str::<ClientMessage>(&raw_text) {
        Ok(ClientMessage::Auth { token }) => {
            if !constant_time_eq(token.as_bytes(), state.ws_token.as_bytes()) {
                send_auth_error_and_close(socket, "invalid authentication token").await;
                return false;
            }
        }
        Ok(_) => {
            send_auth_error_and_close(socket, "first frame must be an auth message").await;
            return false;
        }
        Err(_) => {
            send_auth_error_and_close(socket, "malformed auth message").await;
            return false;
        }
    }

    let ok_msg = ServerMessage::AuthOk {
        version: PROTOCOL_VERSION.to_string(),
        daemon_id: state.daemon_id.clone(),
    };
    let Ok(payload) = serde_json::to_string(&ok_msg) else {
        return false;
    };
    socket.send(Message::Text(payload.into())).await.is_ok()
}

async fn send_auth_error_and_close(socket: &mut WebSocket, message: &str) {
    let err_msg = ServerMessage::AuthError {
        message: message.to_string(),
    };
    if let Ok(payload) = serde_json::to_string(&err_msg) {
        let _ = socket.send(Message::Text(payload.into())).await;
    }
    let _ = socket.send(Message::Close(None)).await;
}

async fn handle_client_message(
    state: &DaemonState,
    subscribed_workers: &RwLock<HashSet<String>>,
    out_tx: &mpsc::Sender<ServerMessage>,
    msg: ClientMessage,
) {
    match msg {
        ClientMessage::Auth { .. } => {
            let _ = out_tx
                .send(ServerMessage::Error {
                    code: "already_authenticated".to_string(),
                    message: "connection is already authenticated".to_string(),
                })
                .await;
        }
        ClientMessage::ChatSend {
            text,
            images,
            delivery_mode,
        } => {
            if let Err(err) = state.manager.send_chat(&text, &images, delivery_mode).await {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "chat_send_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            }
        }
        ClientMessage::ChatAbort => {
            if let Err(err) = state.manager.abort_chat().await {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "chat_abort_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            }
        }
        ClientMessage::ChatNewSession => {
            // The fresh-session ChatSnapshot is delivered through the manager broadcast.
            if let Err(err) = state.manager.new_chat_session().await {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "chat_new_session_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            }
        }
        ClientMessage::ChatHistory { cursor, limit } => {
            let limit = limit
                .unwrap_or(DEFAULT_CHAT_HISTORY_LIMIT)
                .clamp(1, MAX_CHAT_HISTORY_LIMIT);
            match state.manager.chat_history(cursor, limit) {
                Ok((session_id, messages, has_more, next_cursor)) => {
                    let _ = out_tx
                        .send(ServerMessage::ChatSnapshot {
                            session_id,
                            messages,
                            has_more,
                            next_cursor,
                        })
                        .await;
                    for pending in state.manager.list_central_pending_inputs() {
                        let _ = out_tx
                            .send(ServerMessage::ChatNeedsInput {
                                request_id: pending.request_id,
                                kind: pending.kind,
                                prompt: pending.prompt,
                                options: pending.options,
                            })
                            .await;
                    }
                    if let Some(usage) = state.manager.central_context_usage() {
                        let _ = out_tx
                            .send(ServerMessage::ChatContextUsage { usage: Some(usage) })
                            .await;
                    }
                    let (runtime, model, thinking) = state.manager.central_model_config();
                    if model.is_some() || thinking.is_some() {
                        let _ = out_tx
                            .send(ServerMessage::ChatModelUpdated {
                                runtime,
                                model,
                                thinking,
                            })
                            .await;
                    }
                }
                Err(err) => {
                    let _ = out_tx
                        .send(ServerMessage::Error {
                            code: "chat_history_failed".to_string(),
                            message: err.to_string(),
                        })
                        .await;
                }
            }
        }
        ClientMessage::ChatRespondInput {
            request_id,
            response,
        } => {
            if let Err(err) = state
                .manager
                .respond_chat_input(&request_id, response)
                .await
            {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "chat_respond_input_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            }
        }
        ClientMessage::WorkerList => match state.manager.list_workers() {
            Ok((workers, pending_inputs)) => {
                let _ = out_tx
                    .send(ServerMessage::WorkerSnapshot {
                        workers,
                        pending_inputs,
                    })
                    .await;
                for (worker_id, usage) in state.manager.all_worker_context_usage() {
                    let _ = out_tx
                        .send(ServerMessage::WorkerContextUsage { worker_id, usage })
                        .await;
                }
            }
            Err(err) => {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "worker_list_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            }
        },
        ClientMessage::WorkerSubscribe { worker_id } => {
            subscribed_workers
                .write()
                .expect("subscribed_workers lock")
                .insert(worker_id.clone());
            match state
                .manager
                .list_worker_events(&worker_id, Some(DEFAULT_WORKER_HISTORY_LIMIT))
            {
                Ok(events) => {
                    let _ = out_tx
                        .send(ServerMessage::WorkerHistory {
                            worker_id: worker_id.clone(),
                            events,
                        })
                        .await;
                    if let Some(usage) = state.manager.worker_context_usage(&worker_id) {
                        let _ = out_tx
                            .send(ServerMessage::WorkerContextUsage { worker_id, usage })
                            .await;
                    }
                }
                Err(err) => {
                    subscribed_workers
                        .write()
                        .expect("subscribed_workers lock")
                        .remove(&worker_id);
                    let _ = out_tx
                        .send(ServerMessage::Error {
                            code: "worker_subscribe_failed".to_string(),
                            message: err.to_string(),
                        })
                        .await;
                }
            }
        }
        ClientMessage::WorkerUnsubscribe { worker_id } => {
            subscribed_workers
                .write()
                .expect("subscribed_workers lock")
                .remove(&worker_id);
        }
        ClientMessage::WorkerSend {
            worker_id,
            text,
            images,
            delivery_mode,
        } => {
            if let Err(err) = state
                .manager
                .send_worker_message(&worker_id, &text, &images, delivery_mode)
                .await
            {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "worker_send_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            }
        }
        ClientMessage::WorkerAbort { worker_id } => {
            if let Err(err) = state.manager.abort_worker(&worker_id).await {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "worker_abort_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            }
        }
        ClientMessage::WorkerStop { worker_id } => {
            if let Err(err) = state.manager.stop_worker(&worker_id).await {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "worker_stop_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            }
        }
        ClientMessage::WorkerResume { worker_id } => {
            if let Err(err) = state.manager.resume_worker(&worker_id).await {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "worker_resume_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            }
        }
        ClientMessage::WorkerDismiss { worker_id } => {
            match state.manager.dismiss_worker(&worker_id) {
                Ok(()) => {
                    subscribed_workers
                        .write()
                        .expect("subscribed_workers lock")
                        .remove(&worker_id);
                }
                Err(err) => {
                    let _ = out_tx
                        .send(ServerMessage::Error {
                            code: "worker_dismiss_failed".to_string(),
                            message: err.to_string(),
                        })
                        .await;
                }
            }
        }
        ClientMessage::WorkerRespondInput {
            worker_id,
            request_id,
            response,
        } => {
            if let Err(err) = state
                .manager
                .respond_worker_input(&worker_id, &request_id, response)
                .await
            {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "worker_respond_input_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            }
        }
        ClientMessage::ProfileList => {
            let profiles = state.manager.list_profiles();
            let _ = out_tx
                .send(ServerMessage::ProfileSnapshot { profiles })
                .await;
        }
        ClientMessage::ModelList { runtime } => {
            match state.manager.list_models(runtime.as_deref()).await {
                Ok((runtime, models)) => {
                    let (_, central_model, central_thinking) = state.manager.central_model_config();
                    let (default_worker_model, default_worker_thinking) =
                        state.manager.default_worker_model_config();
                    let _ = out_tx
                        .send(ServerMessage::ModelSnapshot {
                            runtime,
                            models,
                            central_model,
                            central_thinking,
                            default_worker_model,
                            default_worker_thinking,
                        })
                        .await;
                }
                Err(err) => {
                    let _ = out_tx
                        .send(ServerMessage::Error {
                            code: "model_list_failed".to_string(),
                            message: err.to_string(),
                        })
                        .await;
                }
            }
        }
        ClientMessage::ChatSetModel { model, thinking } => {
            if let Err(err) = state
                .manager
                .set_central_model(&model, thinking.as_deref())
                .await
            {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "chat_set_model_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            }
        }
        ClientMessage::WorkerSetModel {
            worker_id,
            model,
            thinking,
        } => {
            if let Err(err) = state
                .manager
                .set_worker_model(&worker_id, &model, thinking.as_deref())
                .await
            {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "worker_set_model_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            }
        }
        ClientMessage::DefaultsSetWorkerModel { model, thinking } => {
            if let Err(err) = state
                .manager
                .set_default_worker_model(model.as_deref(), thinking.as_deref())
            {
                let _ = out_tx
                    .send(ServerMessage::Error {
                        code: "defaults_set_worker_model_failed".to_string(),
                        message: err.to_string(),
                    })
                    .await;
            } else {
                state.manager.broadcast_model_snapshot(None).await;
            }
        }
    }
}
