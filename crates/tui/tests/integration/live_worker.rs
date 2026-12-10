//! End-to-end direct worker view: Ctrl+O -> `worker.subscribe` ->
//! `worker.history`, live `worker.event`, composer -> `worker.send`, Esc ->
//! `worker.abort`, leaving -> `worker.unsubscribe`, and Ctrl+K twice ->
//! `worker.stop`, against a real in-process daemon router with a stub runtime.

use std::sync::Arc;
use std::time::Duration;

use crate::common::{self, Seed, StubRuntime, read_until, start_daemon};
use orchestrator_core::manager::SpawnWorkerRequest;
use orchestrator_protocol::{
    AgentStreamEvent, ClientMessage, DeliveryMode, ServerMessage, WorkerEventKind, WorkerStatus,
};
use orchestrator_tui::app::App;
use orchestrator_tui::chat::ChatEntry;
use orchestrator_tui::client::{self, Connection, ServerEvent};
use orchestrator_tui::config::{self, DiscoveryInput};
use orchestrator_tui::ui;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// A daemon with one live worker whose first turn (`task one`) has settled.
async fn daemon_with_worker() -> (common::Daemon, Arc<StubRuntime>, String) {
    let runtime = StubRuntime::new();
    let daemon = start_daemon(Seed {
        runtime: Some(runtime.clone()),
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
            return (daemon, runtime, worker.id);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the worker's first turn never settled");
}

/// Connects through discovery and applies the bootstrap snapshots.
async fn connect(daemon: &common::Daemon) -> (Connection, App) {
    let endpoint = config::resolve(&DiscoveryInput {
        url: None,
        token_file: None,
        config_dir: daemon.dir.path().to_path_buf(),
    })
    .unwrap();
    let mut connection = client::connect(&endpoint).await.unwrap();
    let mut app = App::new(endpoint.url.clone());
    app.on_connected(connection.auth.clone());
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::ChatSnapshot { .. })
    })
    .await;
    (connection, app)
}

/// Presses a key and forwards what the app sends; returns those messages.
fn press(
    app: &mut App,
    connection: &Connection,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> Vec<ClientMessage> {
    let messages = app.on_key(KeyEvent::new(code, modifiers));
    for message in &messages {
        connection.outgoing.send(message.clone()).unwrap();
    }
    messages
}

fn ctrl(app: &mut App, connection: &Connection, c: char) -> Vec<ClientMessage> {
    press(app, connection, KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn submit(app: &mut App, connection: &Connection, text: &str) -> Vec<ClientMessage> {
    for c in text.chars() {
        assert!(press(app, connection, KeyCode::Char(c), KeyModifiers::NONE).is_empty());
    }
    press(app, connection, KeyCode::Enter, KeyModifiers::NONE)
}

/// Applies daemon messages to the app until `done` matches one.
async fn apply_until(
    app: &mut App,
    connection: &mut Connection,
    done: impl FnMut(&ServerMessage) -> bool,
) {
    for message in read_until(connection, done).await {
        app.apply(message);
    }
}

fn is_settled(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::WorkerEvent {
            event: AgentStreamEvent::TurnSettled { .. },
            ..
        }
    )
}

fn is_history(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::WorkerHistory { .. })
}

fn entries(app: &App) -> &[ChatEntry] {
    &app.worker_view
        .as_ref()
        .expect("worker view")
        .stream
        .entries
}

#[tokio::test]
async fn worker_view_loads_history_then_sends_and_streams_the_reply() {
    let (daemon, runtime, worker_id) = daemon_with_worker().await;
    let (mut connection, mut app) = connect(&daemon).await;
    assert_eq!(app.selected_worker_id.as_deref(), Some(worker_id.as_str()));

    assert_eq!(
        ctrl(&mut app, &connection, 'o'),
        [ClientMessage::WorkerSubscribe {
            worker_id: worker_id.clone()
        }]
    );
    apply_until(&mut app, &mut connection, is_history).await;

    let [
        ChatEntry::User { text: task, .. },
        ChatEntry::Assistant(reply),
    ] = entries(&app)
    else {
        panic!("{:?}", entries(&app));
    };
    assert!(task.contains("task one"), "{task}");
    assert_eq!(reply, &format!("echo: {task}"));
    let screen = ui::render_to_string(&app, 160, 30);
    assert!(screen.contains("← Central (Esc · Ctrl+O)"), "{screen}");
    assert!(screen.contains("auth tests  [coder]"), "{screen}");
    assert!(
        screen.contains("› Write directly to auth tests…"),
        "{screen}"
    );

    let sent = submit(&mut app, &connection, "also lint");
    assert_eq!(
        sent,
        [ClientMessage::WorkerSend {
            worker_id: worker_id.clone(),
            text: "also lint".into(),
            images: vec![],
            delivery_mode: DeliveryMode::Default,
        }]
    );
    apply_until(&mut app, &mut connection, is_settled).await;

    assert_eq!(
        runtime.latest().sent.lock().unwrap().last().unwrap(),
        "also lint"
    );
    assert!(!app.worker_view.as_ref().unwrap().stream.busy);
    assert_eq!(
        &entries(&app)[2..],
        [
            ChatEntry::user("also lint"),
            ChatEntry::Assistant("echo: also lint".into()),
        ]
    );
    // The daemon may tell Central that the worker finished, but what was
    // written to the worker never shows up as a central turn.
    assert!(
        !app.chat.entries.contains(&ChatEntry::user("also lint")),
        "{:?}",
        app.chat.entries
    );
    let screen = ui::render_to_string(&app, 160, 30);
    assert!(screen.contains("▌› also lint"), "{screen}");
    assert!(screen.contains("◆ echo: also lint"), "{screen}");

    // The daemon stored the exchange: reloading the history shows it once.
    ctrl(&mut app, &connection, 'r');
    apply_until(&mut app, &mut connection, is_history).await;
    assert_eq!(entries(&app).len(), 4, "{:?}", entries(&app));
}

#[tokio::test]
async fn esc_aborts_the_worker_turn_and_then_leaves_with_unsubscribe() {
    let (daemon, runtime, worker_id) = daemon_with_worker().await;
    let (mut connection, mut app) = connect(&daemon).await;
    ctrl(&mut app, &connection, 'o');
    apply_until(&mut app, &mut connection, is_history).await;

    submit(&mut app, &connection, "hold");
    apply_until(&mut app, &mut connection, |m| {
        matches!(
            m,
            ServerMessage::WorkerEvent {
                event: AgentStreamEvent::TextDelta { .. },
                ..
            }
        )
    })
    .await;
    assert!(app.worker_view.as_ref().unwrap().stream.busy);

    assert_eq!(
        press(&mut app, &connection, KeyCode::Esc, KeyModifiers::NONE),
        [ClientMessage::WorkerAbort {
            worker_id: worker_id.clone()
        }]
    );
    apply_until(&mut app, &mut connection, is_settled).await;
    assert_eq!(*runtime.latest().aborts.lock().unwrap(), 1);
    assert_eq!(
        entries(&app).last(),
        Some(&ChatEntry::Notice("turn aborted".into()))
    );

    // Idle and with an empty composer, Esc goes back to the central chat.
    assert_eq!(
        press(&mut app, &connection, KeyCode::Esc, KeyModifiers::NONE),
        [ClientMessage::WorkerUnsubscribe {
            worker_id: worker_id.clone()
        }]
    );
    assert!(app.worker_view.is_none());
    // A snapshot round-trip proves the daemon processed the unsubscribe.
    ctrl(&mut app, &connection, 'r');
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::ChatSnapshot { .. })
    })
    .await;

    // The worker keeps working, but its stream no longer reaches this client.
    daemon
        .manager
        .send_worker_message(&worker_id, "background", &[], DeliveryMode::Default)
        .await
        .unwrap();
    while let Ok(event) =
        tokio::time::timeout(Duration::from_millis(300), connection.incoming.recv()).await
    {
        match event.expect("connection open") {
            ServerEvent::Message(ServerMessage::WorkerEvent { event, .. }) => {
                panic!("worker.event after unsubscribe: {event:?}")
            }
            ServerEvent::Message(message) => app.apply(message),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    // Opening it again loads what happened meanwhile.
    ctrl(&mut app, &connection, 'o');
    apply_until(&mut app, &mut connection, is_history).await;
    assert!(
        entries(&app).contains(&ChatEntry::user("background")),
        "{:?}",
        entries(&app)
    );
}

#[tokio::test]
async fn ctrl_k_twice_stops_the_worker_through_the_daemon() {
    let (daemon, _runtime, worker_id) = daemon_with_worker().await;
    let (mut connection, mut app) = connect(&daemon).await;
    ctrl(&mut app, &connection, 'o');
    apply_until(&mut app, &mut connection, is_history).await;

    assert!(ctrl(&mut app, &connection, 'k').is_empty());
    let screen = ui::render_to_string(&app, 160, 30);
    assert!(
        screen.contains("▲ Ctrl+K again to stop auth tests"),
        "{screen}"
    );
    assert_eq!(
        ctrl(&mut app, &connection, 'k'),
        [ClientMessage::WorkerStop {
            worker_id: worker_id.clone()
        }]
    );
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::WorkerUpdated { worker }
            if worker.status == WorkerStatus::Stopped)
    })
    .await;

    assert_eq!(
        app.viewed_worker().map(|w| w.status),
        Some(WorkerStatus::Stopped)
    );
    let screen = ui::render_to_string(&app, 160, 30);
    assert!(screen.contains("○ stopped  auth tests"), "{screen}");
    assert_eq!(
        daemon
            .manager
            .list_workers()
            .unwrap()
            .0
            .iter()
            .find(|w| w.id == worker_id)
            .map(|w| w.status),
        Some(WorkerStatus::Stopped)
    );
    assert!(app.worker_view.is_some(), "the stopped worker stays open");
}
