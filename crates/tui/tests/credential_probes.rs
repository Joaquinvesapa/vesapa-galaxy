//! Credential-handling regression tests (Risk item 2): the WS token is only
//! sent to loopback, never follows redirects, and never leaks into errors.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use orchestrator_tui::client::{self, ClientError, ensure_loopback_addrs};
use orchestrator_tui::config::{self, Endpoint, UrlSource};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

const SECRET: &str = "PROBE-SECRET-7f3a9c";

fn endpoint(url: &str) -> Endpoint {
    Endpoint {
        url: url.into(),
        url_source: UrlSource::Flag,
        token: SECRET.into(),
    }
}

#[test]
fn loopback_validation_edge_cases() {
    for url in [
        "ws://127.0.0.1@evil.com/ws",
        "ws://127.0.0.1:4390@evil.com/ws",
        "ws://localhost.evil.com/ws",
        "ws://127.0.0.1.nip.io/ws",
        "ws://0.0.0.0:4390/ws",
        "ws://[::]:4390/ws",
        "ws://[::ffff:127.0.0.1]:4390/ws",
        "WS://evil.com/ws",
        "ws://localhost./ws",
        "ws://127.1/ws",
        "ws://2130706433/ws",
        "",
    ] {
        let err = config::validate_loopback_ws_url(url).expect_err(url);
        assert!(!err.to_string().contains(SECRET));
    }
    for url in [
        "ws://127.0.0.1:4390/ws",
        "ws://LOCALHOST:4390/ws",
        "ws://[::1]:4390/ws",
        "ws://user@127.0.0.1:4390/ws",
    ] {
        assert!(config::validate_loopback_ws_url(url).is_ok(), "{url}");
    }
}

#[test]
fn localhost_must_resolve_only_to_loopback() {
    let loopback: SocketAddr = "127.0.0.1:4390".parse().unwrap();
    let v6_loopback: SocketAddr = "[::1]:4390".parse().unwrap();
    let remote: SocketAddr = "10.0.0.5:4390".parse().unwrap();

    assert!(ensure_loopback_addrs(&[loopback, v6_loopback]).is_ok());
    let err = ensure_loopback_addrs(&[loopback, remote]).unwrap_err();
    assert!(err.contains("non-loopback address 10.0.0.5"), "{err}");
    assert!(ensure_loopback_addrs(&[]).is_err());
}

#[tokio::test]
async fn localhost_endpoint_reaches_a_loopback_server() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
        let _ = ws.next().await;
        let _ = ws
            .send(Message::text(
                r#"{"type":"auth.ok","version":"1","daemon_id":"d"}"#,
            ))
            .await;
        // Keep the socket open long enough for the client to finish.
        tokio::time::sleep(Duration::from_millis(200)).await;
    });

    // `localhost` may resolve to ::1 first; the fake only listens on IPv4,
    // so accept either a successful auth or a plain connect failure — but
    // never an InvalidEndpoint on a normal loopback-only resolver.
    match client::connect(&endpoint(&format!("ws://localhost:{port}/ws"))).await {
        Ok(connection) => assert_eq!(connection.auth.daemon_id, "d"),
        Err(err) => assert!(
            matches!(err, ClientError::Connect { .. }),
            "unexpected error: {err:?}"
        ),
    }
}

#[tokio::test]
async fn redirect_is_not_followed() {
    let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_port = target.local_addr().unwrap().port();
    let hit = Arc::new(AtomicBool::new(false));
    let hit_flag = hit.clone();
    tokio::spawn(async move {
        if target.accept().await.is_ok() {
            hit_flag.store(true, Ordering::SeqCst);
        }
    });

    let redirector = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirect_port = redirector.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = redirector.accept().await.unwrap();
        let mut buf = [0u8; 2048];
        let _ = socket.read(&mut buf).await;
        let _ = socket
            .write_all(
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: ws://127.0.0.1:{target_port}/ws\r\nContent-Length: 0\r\n\r\n"
                )
                .as_bytes(),
            )
            .await;
    });

    let err = client::connect(&endpoint(&format!("ws://127.0.0.1:{redirect_port}/ws")))
        .await
        .unwrap_err();
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert!(matches!(err, ClientError::Connect { .. }), "{err:?}");
    assert!(!err.to_string().contains(SECRET));
    assert!(!hit.load(Ordering::SeqCst), "redirect target was dialed");
}

#[tokio::test]
async fn first_frame_is_auth_and_auth_error_is_a_rejection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "ws://127.0.0.1:{}/ws",
        listener.local_addr().unwrap().port()
    );
    let (first_tx, first_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
        if let Some(Ok(Message::Text(text))) = ws.next().await {
            let _ = first_tx.send(text.to_string());
        }
        let _ = ws
            .send(Message::text(
                r#"{"type":"auth.error","message":"invalid authentication token"}"#,
            ))
            .await;
        let _ = ws.close(None).await;
    });

    let err = client::connect(&endpoint(&url)).await.unwrap_err();
    let first: serde_json::Value = serde_json::from_str(&first_rx.await.unwrap()).unwrap();

    assert_eq!(first, serde_json::json!({"type": "auth", "token": SECRET}));
    assert_eq!(
        err,
        ClientError::AuthRejected("invalid authentication token".into())
    );
    assert!(!format!("{err:?}").contains(SECRET));
}
