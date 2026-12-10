//! Reconnect safety (S3, S8; Risk item 2): every attempt re-runs discovery
//! and its loopback checks before the token goes out, and every failure path
//! waits its backoff, including a daemon that drops right after `auth.ok`.
//! A fake daemon records the first frame of each connection.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use orchestrator_tui::config::{self, DiscoveryInput};
use orchestrator_tui::link::{self, Backoff, LinkEvent};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{Notify, mpsc};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

const SECRET: &str = "s3cr3t-test-credential";

#[derive(Clone, Copy)]
enum Reply {
    /// `auth.ok`, then close after `hold`.
    Ok {
        hold: Duration,
    },
    AuthError,
}

/// Loopback WebSocket server answering every auth frame with `reply`.
async fn fake_daemon(reply: Reply) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&frames);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let seen = Arc::clone(&seen);
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                if let Some(Ok(Message::Text(text))) = ws.next().await {
                    seen.lock().unwrap().push(text.to_string());
                }
                match reply {
                    Reply::Ok { hold } => {
                        let ok = r#"{"type":"auth.ok","version":"1","daemon_id":"fake"}"#;
                        let _ = ws.send(Message::text(ok)).await;
                        tokio::time::sleep(hold).await;
                    }
                    Reply::AuthError => {
                        let err = r#"{"type":"auth.error","message":"invalid token"}"#;
                        let _ = ws.send(Message::text(err)).await;
                    }
                }
                let _ = ws.close(None).await;
            });
        }
    });
    (port, frames)
}

fn write_discovery(dir: &Path, url: &str, with_token: bool) {
    std::fs::write(
        dir.join("daemon.json"),
        format!(r#"{{"url":"{url}","port":0,"pid":1}}"#),
    )
    .unwrap();
    if with_token {
        std::fs::write(dir.join("token"), SECRET).unwrap();
    }
}

/// Runs `link::maintain` over real discovery in `dir`, like `main.rs`.
fn start_link(dir: &Path, backoff: Backoff) -> mpsc::UnboundedReceiver<LinkEvent> {
    let discovery = DiscoveryInput {
        url: None,
        token_file: None,
        config_dir: dir.to_path_buf(),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let resolve = move || config::resolve(&discovery).map_err(|err| err.to_string());
    tokio::spawn(link::maintain(
        resolve,
        tx,
        Arc::new(Notify::new()),
        backoff,
    ));
    rx
}

async fn next(rx: &mut mpsc::UnboundedReceiver<LinkEvent>) -> LinkEvent {
    timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("link event in time")
        .expect("link alive")
}

/// The next `n` retries: (announced delay, reason, wall-clock gap since the
/// previous retry).
async fn retries(
    rx: &mut mpsc::UnboundedReceiver<LinkEvent>,
    n: usize,
) -> Vec<(Duration, String, Duration)> {
    let mut out = Vec::new();
    let mut last = Instant::now();
    while out.len() < n {
        if let LinkEvent::Retrying { delay, reason, .. } = next(rx).await {
            out.push((delay, reason, last.elapsed()));
            last = Instant::now();
        }
    }
    out
}

fn ms(values: &[u64]) -> Vec<Duration> {
    values.iter().map(|v| Duration::from_millis(*v)).collect()
}

#[tokio::test]
async fn daemon_json_flipped_to_non_loopback_never_gets_the_token() {
    let (port, frames) = fake_daemon(Reply::Ok {
        hold: Duration::from_millis(50),
    })
    .await;
    let dir = TempDir::new().unwrap();
    write_discovery(dir.path(), &format!("ws://127.0.0.1:{port}/ws"), true);
    let mut rx = start_link(
        dir.path(),
        Backoff::new(Duration::from_millis(20), Duration::from_millis(40)),
    );
    while !matches!(next(&mut rx).await, LinkEvent::Connected { .. }) {}

    // 0.0.0.0 reaches a 127.0.0.1 listener on Linux, so only the check stops it.
    write_discovery(dir.path(), &format!("ws://0.0.0.0:{port}/ws"), false);
    let seen = retries(&mut rx, 5).await;
    assert_eq!(frames.lock().unwrap().len(), 1, "no token after the flip");
    for (_, reason, _) in &seen[1..] {
        assert!(reason.contains("host must be loopback"), "{reason}");
    }
    assert!(seen.iter().all(|(_, reason, _)| !reason.contains(SECRET)));

    write_discovery(dir.path(), &format!("ws://localhost:{port}/ws"), false);
    while !matches!(next(&mut rx).await, LinkEvent::Connected { .. }) {}
    let frames = frames.lock().unwrap().clone();
    assert_eq!(frames.len(), 2);
    assert!(
        frames
            .iter()
            .all(|f| f.contains(r#""type":"auth""#) && f.contains(SECRET))
    );
}

#[tokio::test]
async fn every_failure_path_waits_its_backoff_and_hides_the_token() {
    let expected = ms(&[40, 80, 160, 160, 160]);
    let backoff = || Backoff::new(Duration::from_millis(40), Duration::from_millis(160));

    // Resolve error: no token file yet.
    let missing = TempDir::new().unwrap();
    write_discovery(missing.path(), "ws://127.0.0.1:9/ws", false);
    // Connect error: nothing listens on a freshly freed port.
    let free_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let refused = TempDir::new().unwrap();
    write_discovery(
        refused.path(),
        &format!("ws://127.0.0.1:{free_port}/ws"),
        true,
    );
    // Auth rejected.
    let (port, _) = fake_daemon(Reply::AuthError).await;
    let rejected = TempDir::new().unwrap();
    write_discovery(rejected.path(), &format!("ws://127.0.0.1:{port}/ws"), true);

    for dir in [&missing, &refused, &rejected] {
        let mut rx = start_link(dir.path(), backoff());
        let seen = retries(&mut rx, 5).await;
        let delays: Vec<Duration> = seen.iter().map(|(d, _, _)| *d).collect();
        assert_eq!(delays, expected);
        for window in seen.windows(2) {
            let (announced, _, _) = window[0];
            let (_, reason, gap) = &window[1];
            assert!(
                *gap + Duration::from_millis(5) >= announced,
                "{gap:?} < {announced:?}"
            );
            assert!(!reason.contains(SECRET), "{reason}");
        }
    }
}

#[tokio::test]
async fn a_daemon_that_drops_right_after_auth_still_backs_off() {
    let (port, frames) = fake_daemon(Reply::Ok {
        hold: Duration::from_millis(5),
    })
    .await;
    let dir = TempDir::new().unwrap();
    write_discovery(dir.path(), &format!("ws://127.0.0.1:{port}/ws"), true);
    let mut rx = start_link(
        dir.path(),
        Backoff::new(Duration::from_millis(20), Duration::from_millis(80)),
    );
    let seen = retries(&mut rx, 4).await;
    let delays: Vec<Duration> = seen.iter().map(|(d, _, _)| *d).collect();
    assert_eq!(
        delays,
        ms(&[20, 40, 80, 80]),
        "a short-lived connection does not reset it"
    );
    assert!(frames.lock().unwrap().len() >= 4);
}
