//! End-to-end reconnect (S8): the link supervisor keeps the view while the
//! daemon is unreachable, retries with backoff, and on reconnect the bootstrap
//! snapshots plus a fresh `worker.subscribe` bring the open worker back.
//! A local TCP proxy in front of the in-process daemon plays the outage.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::common::{self, Seed, StubRuntime, start_daemon};
use orchestrator_core::manager::SpawnWorkerRequest;
use orchestrator_protocol::{ClientMessage, ServerMessage, WorkerEventKind};
use orchestrator_tui::app::{App, ConnectionState};
use orchestrator_tui::client::ServerEvent;
use orchestrator_tui::config::{Endpoint, UrlSource};
use orchestrator_tui::link::{self, Backoff, LinkEvent};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc};
use tokio::task::AbortHandle;
use tokio::time::timeout;

/// Forwards TCP to the daemon; `cut` drops every live connection and
/// `reject` closes new ones right away (the daemon looks down).
struct Proxy {
    url: String,
    reject: Arc<AtomicBool>,
    live: Arc<Mutex<Vec<AbortHandle>>>,
}

impl Proxy {
    async fn start(daemon_url: &str) -> Self {
        let target = daemon_url
            .trim_start_matches("ws://")
            .trim_end_matches("/ws")
            .to_string();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let reject = Arc::new(AtomicBool::new(false));
        let live = Arc::new(Mutex::new(Vec::new()));
        let (reject_in, live_in) = (Arc::clone(&reject), Arc::clone(&live));
        tokio::spawn(async move {
            loop {
                let Ok((mut inbound, _)) = listener.accept().await else {
                    return;
                };
                if reject_in.load(Ordering::SeqCst) {
                    drop(inbound);
                    continue;
                }
                let target = target.clone();
                let task = tokio::spawn(async move {
                    let mut outbound = TcpStream::connect(target).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                });
                live_in.lock().unwrap().push(task.abort_handle());
            }
        });
        Self { url, reject, live }
    }

    fn cut(&self) {
        for task in self.live.lock().unwrap().drain(..) {
            task.abort();
        }
    }
}

/// What `main.rs` does with link events, without a terminal.
struct Tui {
    app: App,
    events: mpsc::UnboundedReceiver<LinkEvent>,
    outgoing: Option<mpsc::UnboundedSender<ClientMessage>>,
    wake: Arc<Notify>,
}

impl Tui {
    fn start(url: String, secret: String, backoff: Backoff) -> Self {
        let (tx, events) = mpsc::unbounded_channel();
        let wake = Arc::new(Notify::new());
        let endpoint = Endpoint {
            url: url.clone(),
            url_source: UrlSource::Flag,
            token: secret,
        };
        tokio::spawn(link::maintain(
            move || Ok(endpoint.clone()),
            tx,
            Arc::clone(&wake),
            backoff,
        ));
        Self {
            app: App::new(url),
            events,
            outgoing: None,
            wake,
        }
    }

    /// Handles link events until `done` matches one.
    async fn until(&mut self, mut done: impl FnMut(&LinkEvent) -> bool) {
        loop {
            let event = timeout(Duration::from_secs(5), self.events.recv())
                .await
                .expect("link event in time")
                .expect("link alive");
            let finished = done(&event);
            match event {
                LinkEvent::Connected {
                    url,
                    auth,
                    outgoing,
                } => {
                    self.app.url = url;
                    self.app.on_connected(auth);
                    for message in self.app.resume_requests() {
                        outgoing.send(message).unwrap();
                    }
                    self.outgoing = Some(outgoing);
                }
                LinkEvent::Server(event) => {
                    if matches!(event, ServerEvent::Closed(_)) {
                        self.outgoing = None;
                    }
                    self.app.on_server_event(event);
                }
                LinkEvent::Retrying {
                    attempt,
                    delay,
                    reason,
                } => self.app.on_link_retrying(attempt, delay, reason),
            }
            if finished {
                return;
            }
        }
    }

    fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        for message in self.app.on_key(KeyEvent::new(code, modifiers)) {
            if let Some(outgoing) = &self.outgoing {
                outgoing.send(message).unwrap();
            }
        }
        if std::mem::take(&mut self.app.reconnect_requested) {
            self.wake.notify_waiters();
        }
    }
}

fn is_message(event: &LinkEvent, pred: impl Fn(&ServerMessage) -> bool) -> bool {
    matches!(event, LinkEvent::Server(ServerEvent::Message(m)) if pred(m))
}

async fn daemon_with_worker() -> (common::Daemon, String) {
    let runtime = StubRuntime::new();
    let daemon = start_daemon(Seed {
        runtime: Some(runtime),
        ..Seed::default()
    })
    .await;
    let worker = daemon
        .manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "task one".into(),
            cwd: None,
            label: Some("auth tests".into()),
            runtime: None,
            model: None,
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    for _ in 0..500 {
        let events = daemon.manager.list_worker_events(&worker.id, None).unwrap();
        if events.iter().any(|e| e.kind == WorkerEventKind::Milestone) {
            return (daemon, worker.id);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the worker's first turn never settled");
}

/// The throwaway credential the in-process daemon wrote to its temp dir.
fn test_secret(daemon: &common::Daemon) -> String {
    std::fs::read_to_string(daemon.dir.path().join("token"))
        .unwrap()
        .trim()
        .to_string()
}

#[tokio::test]
async fn an_outage_keeps_the_view_retries_and_resubscribes_the_open_worker() {
    let (daemon, worker_id) = daemon_with_worker().await;
    let proxy = Proxy::start(&daemon.url).await;
    let mut tui = Tui::start(
        proxy.url.clone(),
        test_secret(&daemon),
        Backoff::new(Duration::from_millis(30), Duration::from_millis(120)),
    );
    tui.until(|e| is_message(e, |m| matches!(m, ServerMessage::ChatSnapshot { .. })))
        .await;
    assert!(tui.app.is_connected());
    tui.press(KeyCode::Char('o'), KeyModifiers::CONTROL);
    tui.until(|e| is_message(e, |m| matches!(m, ServerMessage::WorkerHistory { .. })))
        .await;
    assert_eq!(tui.app.viewed_worker_id(), Some(worker_id.as_str()));
    let history = tui.app.active_stream().entries.clone();
    assert!(!history.is_empty());
    tui.press(KeyCode::Char('h'), KeyModifiers::NONE);
    tui.press(KeyCode::Char('i'), KeyModifiers::NONE);

    // Outage: the live connection drops and new ones are refused.
    proxy.reject.store(true, Ordering::SeqCst);
    proxy.cut();
    tui.until(|e| matches!(e, LinkEvent::Server(ServerEvent::Closed(_))))
        .await;
    assert!(matches!(
        tui.app.connection,
        ConnectionState::Disconnected { .. }
    ));
    tui.until(|e| matches!(e, LinkEvent::Retrying { attempt: 3, .. }))
        .await;
    match &tui.app.connection {
        ConnectionState::Reconnecting {
            attempt, delay_ms, ..
        } => {
            assert_eq!(*attempt, 3);
            assert_eq!(*delay_ms, 120, "doubling from 30 ms, capped at 120 ms");
        }
        other => panic!("{other:?}"),
    }
    // Nothing of the view is lost meanwhile.
    assert_eq!(tui.app.viewed_worker_id(), Some(worker_id.as_str()));
    assert_eq!(tui.app.active_stream().entries, history);
    assert_eq!(tui.app.composer.text(), "hi");
    assert_eq!(tui.app.workers.len(), 1);

    // Back up: snapshots again and the open worker is subscribed again.
    proxy.reject.store(false, Ordering::SeqCst);
    tui.until(|e| matches!(e, LinkEvent::Connected { .. }))
        .await;
    assert!(tui.app.is_connected());
    tui.until(|e| {
        is_message(
            e,
            |m| matches!(m, ServerMessage::WorkerHistory { worker_id: id, .. } if *id == worker_id),
        )
    })
    .await;
    assert_eq!(tui.app.viewed_worker_id(), Some(worker_id.as_str()));
    assert_eq!(
        tui.app.active_stream().entries,
        history,
        "history reloaded, not duplicated"
    );
    assert_eq!(tui.app.composer.text(), "hi");

    // Live events reach the view again through the new subscription.
    tui.press(KeyCode::Enter, KeyModifiers::NONE);
    tui.until(|e| {
        matches!(
            e,
            LinkEvent::Server(ServerEvent::Message(ServerMessage::WorkerEvent { .. }))
        )
    })
    .await;
}

#[tokio::test]
async fn ctrl_r_skips_the_wait_while_disconnected() {
    let (daemon, _worker_id) = daemon_with_worker().await;
    let proxy = Proxy::start(&daemon.url).await;
    let mut tui = Tui::start(
        proxy.url.clone(),
        test_secret(&daemon),
        Backoff::new(Duration::from_secs(60), Duration::from_secs(60)),
    );
    tui.until(|e| matches!(e, LinkEvent::Connected { .. }))
        .await;
    proxy.cut();
    tui.until(|e| matches!(e, LinkEvent::Retrying { .. })).await;
    assert!(matches!(
        tui.app.connection,
        ConnectionState::Reconnecting {
            delay_ms: 60_000,
            ..
        }
    ));
    tui.press(KeyCode::Char('r'), KeyModifiers::CONTROL);
    tui.until(|e| matches!(e, LinkEvent::Connected { .. }))
        .await;
    assert!(tui.app.is_connected());
}
