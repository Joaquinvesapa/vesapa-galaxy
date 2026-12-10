//! End-to-end `needs_input` (S7): a request from a worker or from Central
//! shows the ask box, Enter answers it through `worker.respond_input` /
//! `chat.respond_input`, and a request answered by another client (e.g. the
//! herdr-app mod) closes the box, against a real in-process daemon router
//! with a stub runtime.

use std::sync::Arc;
use std::time::Duration;

use crate::common::{self, Seed, StubRuntime, StubSession, read_until, start_daemon};
use orchestrator_core::manager::SpawnWorkerRequest;
use orchestrator_protocol::{
    AgentStreamEvent, ClientMessage, InputResponse, PendingInputKind, PendingInputStatus,
    ServerMessage, WorkerEventKind,
};
use orchestrator_tui::app::App;
use orchestrator_tui::chat::ChatEntry;
use orchestrator_tui::client::{self, Connection};
use orchestrator_tui::config::{self, DiscoveryInput};
use orchestrator_tui::ui;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// A daemon with one live worker (`auth tests`) whose first turn settled.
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

async fn open_connection(daemon: &common::Daemon) -> Connection {
    let endpoint = config::resolve(&DiscoveryInput {
        url: None,
        token_file: None,
        config_dir: daemon.dir.path().to_path_buf(),
    })
    .unwrap();
    client::connect(&endpoint).await.unwrap()
}

/// Connects the TUI and applies the bootstrap snapshots.
async fn connect(daemon: &common::Daemon) -> (Connection, App) {
    let mut connection = open_connection(daemon).await;
    let mut app = App::new(daemon.url.clone());
    app.on_connected(connection.auth.clone());
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::ChatSnapshot { .. })
    })
    .await;
    (connection, app)
}

fn press(app: &mut App, connection: &Connection, code: KeyCode) -> Vec<ClientMessage> {
    let messages = app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    for message in &messages {
        connection.outgoing.send(message.clone()).unwrap();
    }
    messages
}

fn ctrl(app: &mut App, connection: &Connection, c: char) -> Vec<ClientMessage> {
    let messages = app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    for message in &messages {
        connection.outgoing.send(message.clone()).unwrap();
    }
    messages
}

async fn apply_until(
    app: &mut App,
    connection: &mut Connection,
    done: impl FnMut(&ServerMessage) -> bool,
) {
    for message in read_until(connection, done).await {
        app.apply(message);
    }
}

fn session(runtime: &StubRuntime, idx: usize) -> Arc<StubSession> {
    runtime.sessions.lock().unwrap()[idx].clone()
}

fn needs_input(
    id: &str,
    kind: PendingInputKind,
    prompt: &str,
    options: &[&str],
) -> AgentStreamEvent {
    AgentStreamEvent::NeedsInput {
        request_id: id.into(),
        input_kind: kind,
        prompt: prompt.into(),
        options: (!options.is_empty()).then(|| options.iter().map(|o| o.to_string()).collect()),
    }
}

fn is_worker_resolved(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::WorkerInputResolved { .. })
}

#[tokio::test]
async fn a_worker_request_is_shown_answered_and_closed_by_the_daemon() {
    let (daemon, runtime, worker_id) = daemon_with_worker().await;
    let (mut connection, mut app) = connect(&daemon).await;

    session(&runtime, 0).emit(needs_input(
        "r1",
        PendingInputKind::Confirm,
        "Isolate SQLite per test?",
        &[],
    ));
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::WorkerNeedsInput { .. })
    })
    .await;
    assert!(app.ask_open());
    let screen = ui::render_to_string(&app, 160, 30);
    assert!(
        screen.contains("▲ NEEDS INPUT · auth tests  [coder]"),
        "{screen}"
    );
    assert!(screen.contains("Isolate SQLite per test?"), "{screen}");

    assert_eq!(
        press(&mut app, &connection, KeyCode::Enter),
        [ClientMessage::WorkerRespondInput {
            worker_id: worker_id.clone(),
            request_id: "r1".into(),
            response: InputResponse::Confirmed { confirmed: true },
        }]
    );
    apply_until(&mut app, &mut connection, is_worker_resolved).await;

    assert_eq!(
        *session(&runtime, 0).responses.lock().unwrap(),
        [(
            "r1".to_string(),
            InputResponse::Confirmed { confirmed: true }
        )]
    );
    assert!(!app.ask_open());
    assert_eq!(app.pending_count(&worker_id), 0);
    assert!(app.ask.answering.is_empty());
    let screen = ui::render_to_string(&app, 160, 30);
    assert!(!screen.contains("NEEDS INPUT"), "{screen}");
    assert!(screen.contains("◇ auth tests: input approved"), "{screen}");

    // The worker's own history keeps where it asked and what was answered.
    ctrl(&mut app, &connection, 'o');
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::WorkerHistory { .. })
    })
    .await;
    let entries = &app.worker_view.as_ref().unwrap().stream.entries;
    assert!(
        entries.contains(&ChatEntry::Asked("Isolate SQLite per test?".into())),
        "{entries:?}"
    );
    assert!(
        entries.contains(&ChatEntry::Notice("input approved".into())),
        "{entries:?}"
    );
}

#[tokio::test]
async fn a_request_answered_by_another_client_closes_the_box_in_the_worker_view() {
    let (daemon, runtime, worker_id) = daemon_with_worker().await;
    let (mut connection, mut app) = connect(&daemon).await;
    ctrl(&mut app, &connection, 'o');
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::WorkerHistory { .. })
    })
    .await;

    session(&runtime, 0).emit(needs_input(
        "r2",
        PendingInputKind::Select,
        "Which database?",
        &["sqlite", "postgres"],
    ));
    // The daemon sends `worker.needs_input`, then the stream's own event.
    apply_until(&mut app, &mut connection, |m| {
        matches!(
            m,
            ServerMessage::WorkerEvent {
                event: AgentStreamEvent::NeedsInput { .. },
                ..
            }
        )
    })
    .await;
    assert!(app.ask_open());
    let screen = ui::render_to_string(&app, 160, 30);
    assert!(screen.contains("› sqlite"), "{screen}");
    assert!(screen.contains("▲ asked: Which database?"), "{screen}");

    // Another client (the herdr-app mod, say) answers it.
    let other = open_connection(&daemon).await;
    other
        .outgoing
        .send(ClientMessage::WorkerRespondInput {
            worker_id: worker_id.clone(),
            request_id: "r2".into(),
            response: InputResponse::Selected {
                value: "postgres".into(),
            },
        })
        .unwrap();
    apply_until(&mut app, &mut connection, is_worker_resolved).await;

    assert!(!app.ask_open());
    assert_eq!(
        app.worker_view.as_ref().unwrap().stream.entries.last(),
        Some(&ChatEntry::Notice(
            "input answered elsewhere: Which database?".into()
        ))
    );
    assert_eq!(
        *session(&runtime, 0).responses.lock().unwrap(),
        [(
            "r2".to_string(),
            InputResponse::Selected {
                value: "postgres".into()
            }
        )]
    );
    // The keyboard is back in the composer.
    press(&mut app, &connection, KeyCode::Char('x'));
    assert_eq!(app.composer.text(), "x");
}

#[tokio::test]
async fn a_central_request_is_answered_with_chat_respond_input() {
    let runtime = StubRuntime::new();
    let daemon = start_daemon(Seed {
        runtime: Some(runtime.clone()),
        ..Seed::default()
    })
    .await;
    let (mut connection, mut app) = connect(&daemon).await;

    // Central's session starts with its first message.
    for c in "hi".chars() {
        press(&mut app, &connection, KeyCode::Char(c));
    }
    press(&mut app, &connection, KeyCode::Enter);
    apply_until(&mut app, &mut connection, |m| {
        matches!(
            m,
            ServerMessage::ChatEvent {
                event: AgentStreamEvent::TurnSettled { .. }
            }
        )
    })
    .await;

    session(&runtime, 0).emit(needs_input(
        "c1",
        PendingInputKind::Input,
        "Branch name?",
        &[],
    ));
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::ChatNeedsInput { .. })
    })
    .await;
    assert!(app.ask_open());
    let screen = ui::render_to_string(&app, 160, 30);
    assert!(screen.contains("▲ NEEDS INPUT · Central"), "{screen}");
    assert!(screen.contains("› Type your answer…"), "{screen}");

    // Ctrl-R: the daemon resends the open request after the snapshot; it stays one request.
    ctrl(&mut app, &connection, 'r');
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::ChatNeedsInput { .. })
    })
    .await;
    assert_eq!(app.central_inputs.len(), 1);
    assert!(app.ask_open());

    for c in "feat/x".chars() {
        press(&mut app, &connection, KeyCode::Char(c));
    }
    assert_eq!(
        press(&mut app, &connection, KeyCode::Enter),
        [ClientMessage::ChatRespondInput {
            request_id: "c1".into(),
            response: InputResponse::Text {
                value: "feat/x".into()
            },
        }]
    );
    apply_until(&mut app, &mut connection, |m| {
        matches!(
            m,
            ServerMessage::ChatInputResolved {
                status: PendingInputStatus::Answered,
                ..
            }
        )
    })
    .await;
    assert!(app.central_inputs.is_empty());
    assert!(!app.ask_open());
    assert_eq!(
        *session(&runtime, 0).responses.lock().unwrap(),
        [(
            "c1".to_string(),
            InputResponse::Text {
                value: "feat/x".into()
            }
        )]
    );
    let screen = ui::render_to_string(&app, 160, 30);
    assert!(
        screen.contains("◇ Central: input answered: feat/x"),
        "{screen}"
    );
}
