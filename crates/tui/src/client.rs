//! WebSocket client for the daemon gateway.
//!
//! Performs the first-frame token handshake, then splits the socket into a
//! writer task (fed by [`Connection::outgoing`]) and a reader task that
//! forwards decoded [`ServerMessage`]s into [`Connection::incoming`].

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use orchestrator_protocol::{ClientMessage, ServerMessage};
use thiserror::Error;
use tokio::net::lookup_host;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::http::Uri;

use crate::config::{Endpoint, validate_loopback_ws_url};

/// Upper bound for TCP connect + WebSocket upgrade.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Matches the daemon's own auth handshake window.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

/// Identity reported by the daemon in `auth.ok`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthInfo {
    pub version: String,
    pub daemon_id: String,
}

/// Events delivered by the reader task.
#[derive(Debug, Clone, PartialEq)]
// Short-lived channel values; boxing every server message buys nothing.
#[allow(clippy::large_enum_variant)]
pub enum ServerEvent {
    Message(ServerMessage),
    /// A frame that could not be decoded; the connection stays open.
    Invalid(String),
    /// The socket closed or failed; no further events follow.
    Closed(String),
}

/// A live, authenticated connection.
#[derive(Debug)]
pub struct Connection {
    pub auth: AuthInfo,
    pub outgoing: mpsc::UnboundedSender<ClientMessage>,
    pub incoming: mpsc::UnboundedReceiver<ServerEvent>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ClientError {
    #[error("{0}")]
    InvalidEndpoint(String),
    #[error("could not connect to {url}: {reason}")]
    Connect { url: String, reason: String },
    #[error("timed out connecting to {url}")]
    ConnectTimeout { url: String },
    #[error("daemon rejected authentication: {0}")]
    AuthRejected(String),
    #[error("timed out waiting for auth.ok")]
    AuthTimeout,
    #[error("unexpected handshake reply: {0}")]
    Protocol(String),
}

/// Requests sent right after `auth.ok`: the daemon pushes no snapshot on its own.
pub fn bootstrap_requests() -> Vec<ClientMessage> {
    crate::app::refresh_requests()
}

/// Connects, authenticates with the first frame, and sends [`bootstrap_requests`].
pub async fn connect(endpoint: &Endpoint) -> Result<Connection, ClientError> {
    validate_loopback_ws_url(&endpoint.url)
        .map_err(|err| ClientError::InvalidEndpoint(err.to_string()))?;
    ensure_host_resolves_to_loopback(&endpoint.url).await?;

    let (socket, _response) = timeout(CONNECT_TIMEOUT, connect_async(endpoint.url.as_str()))
        .await
        .map_err(|_| ClientError::ConnectTimeout {
            url: endpoint.url.clone(),
        })?
        .map_err(|err| ClientError::Connect {
            url: endpoint.url.clone(),
            reason: err.to_string(),
        })?;
    let (mut sink, mut stream) = socket.split();

    let auth = encode(&ClientMessage::Auth {
        token: endpoint.token.clone(),
    });
    sink.send(Message::text(auth))
        .await
        .map_err(|err| ClientError::Connect {
            url: endpoint.url.clone(),
            reason: err.to_string(),
        })?;

    let auth_info = timeout(AUTH_TIMEOUT, async {
        loop {
            match stream.next().await {
                Some(Ok(Message::Text(text))) => {
                    return match serde_json::from_str::<ServerMessage>(text.as_str()) {
                        Ok(ServerMessage::AuthOk { version, daemon_id }) => {
                            Ok(AuthInfo { version, daemon_id })
                        }
                        Ok(ServerMessage::AuthError { message }) => {
                            Err(ClientError::AuthRejected(message))
                        }
                        Ok(other) => Err(ClientError::Protocol(format!("{other:?}"))),
                        Err(err) => Err(ClientError::Protocol(err.to_string())),
                    };
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => continue,
                Some(Ok(Message::Binary(_))) => {
                    return Err(ClientError::Protocol("binary frame".into()));
                }
                Some(Ok(Message::Close(_))) | None => {
                    return Err(ClientError::AuthRejected(
                        "connection closed during handshake".into(),
                    ));
                }
                Some(Err(err)) => return Err(ClientError::Protocol(err.to_string())),
            }
        }
    })
    .await
    .map_err(|_| ClientError::AuthTimeout)??;

    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<ClientMessage>();
    let (incoming_tx, incoming_rx) = mpsc::unbounded_channel::<ServerEvent>();

    tokio::spawn(async move {
        while let Some(message) = outgoing_rx.recv().await {
            if sink.send(Message::text(encode(&message))).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });

    tokio::spawn(async move {
        let reason = loop {
            match stream.next().await {
                Some(Ok(Message::Text(text))) => {
                    let event = match serde_json::from_str::<ServerMessage>(text.as_str()) {
                        Ok(message) => ServerEvent::Message(message),
                        Err(err) => ServerEvent::Invalid(err.to_string()),
                    };
                    if incoming_tx.send(event).is_err() {
                        return;
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    break frame
                        .map(|f| f.reason.to_string())
                        .filter(|r| !r.is_empty())
                        .unwrap_or_else(|| "daemon closed the connection".into());
                }
                Some(Ok(_)) => continue,
                Some(Err(err)) => break err.to_string(),
                None => break "connection lost".into(),
            }
        };
        let _ = incoming_tx.send(ServerEvent::Closed(reason));
    });

    for request in bootstrap_requests() {
        // The writer task is alive at this point; a failure surfaces as Closed.
        let _ = outgoing_tx.send(request);
    }

    Ok(Connection {
        auth: auth_info,
        outgoing: outgoing_tx,
        incoming: incoming_rx,
    })
}

/// `localhost` goes through the system resolver; refuse to send the token if
/// it maps to anything but loopback (e.g. a tampered `/etc/hosts`).
async fn ensure_host_resolves_to_loopback(url: &str) -> Result<(), ClientError> {
    let invalid = |reason: String| ClientError::InvalidEndpoint(format!("{url}: {reason}"));
    let uri: Uri = url.parse().map_err(|_| invalid("not a valid URL".into()))?;
    let host = uri.host().unwrap_or_default();
    if !host.eq_ignore_ascii_case("localhost") {
        return Ok(()); // IP literals were already checked by validate_loopback_ws_url.
    }
    let port = uri.port_u16().unwrap_or(80);
    let addrs: Vec<SocketAddr> = lookup_host((host, port))
        .await
        .map_err(|err| invalid(format!("could not resolve localhost: {err}")))?
        .collect();
    ensure_loopback_addrs(&addrs).map_err(invalid)
}

/// Every resolved address must be loopback; an empty resolution is refused.
pub fn ensure_loopback_addrs(addrs: &[SocketAddr]) -> Result<(), String> {
    if addrs.is_empty() {
        return Err("localhost resolved to no address".into());
    }
    match addrs.iter().find(|addr| !addr.ip().is_loopback()) {
        Some(addr) => Err(format!(
            "localhost resolves to non-loopback address {}; refusing to send the token",
            addr.ip()
        )),
        None => Ok(()),
    }
}

fn encode(message: &ClientMessage) -> String {
    serde_json::to_string(message).expect("ClientMessage always serializes")
}
