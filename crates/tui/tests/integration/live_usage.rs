//! End-to-end context usage (S11): `chat.context_usage` after a central turn
//! and on `chat.history`, `worker.context_usage` on `worker.list` and
//! `worker.subscribe`, rendered in the header, drawer rows and worker banner,
//! against a real in-process daemon router with a stub runtime.

use std::sync::Arc;
use std::time::Duration;

use crate::common::{self, Seed, StubRuntime, read_until, start_daemon};
use orchestrator_core::manager::SpawnWorkerRequest;
use orchestrator_protocol::{ContextUsage, ServerMessage, WorkerEventKind};
use orchestrator_tui::app::App;
use orchestrator_tui::client::{self, Connection};
use orchestrator_tui::config::{self, DiscoveryInput};
use orchestrator_tui::ui;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn usage(tokens: u64, model: Option<&str>) -> ContextUsage {
    ContextUsage {
        tokens: Some(tokens),
        context_window: 200_000,
        percent: None,
        model: model.map(str::to_string),
        thinking_level: None,
        totals: None,
    }
}

async fn daemon_reporting(usage: ContextUsage) -> (common::Daemon, Arc<StubRuntime>) {
    let runtime = StubRuntime::new();
    *runtime.usage.lock().unwrap() = Some(usage);
    let daemon = start_daemon(Seed {
        runtime: Some(runtime.clone()),
        ..Seed::default()
    })
    .await;
    (daemon, runtime)
}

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

async fn apply_until(
    app: &mut App,
    connection: &mut Connection,
    done: impl FnMut(&ServerMessage) -> bool,
) {
    for message in read_until(connection, done).await {
        app.apply(message);
    }
}

fn press(app: &mut App, connection: &Connection, code: KeyCode, modifiers: KeyModifiers) {
    for message in app.on_key(KeyEvent::new(code, modifiers)) {
        connection.outgoing.send(message).unwrap();
    }
}

fn header(app: &App) -> String {
    ui::render_to_string(app, 160, 12)
        .lines()
        .next()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn central_usage_reaches_the_header_after_a_turn_and_on_reconnect() {
    let (daemon, _runtime) =
        daemon_reporting(usage(42_000, Some("anthropic/claude-sonnet-4"))).await;
    let (mut connection, mut app) = connect(&daemon).await;
    assert_eq!(app.central_usage, None, "Central has not run yet");

    for c in "hi".chars() {
        press(&mut app, &connection, KeyCode::Char(c), KeyModifiers::NONE);
    }
    press(&mut app, &connection, KeyCode::Enter, KeyModifiers::NONE);
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::ChatContextUsage { usage: Some(_) })
    })
    .await;
    let top = header(&app);
    assert!(
        top.contains("central · claude-sonnet-4 ▰▰▱▱▱▱▱▱ 42k/200k 21%"),
        "{top}"
    );

    // A fresh client gets the cached usage right after `chat.history`.
    let (mut second, mut fresh) = connect(&daemon).await;
    if fresh.central_usage.is_none() {
        apply_until(&mut fresh, &mut second, |m| {
            matches!(m, ServerMessage::ChatContextUsage { .. })
        })
        .await;
    }
    assert_eq!(
        fresh.central_usage,
        Some(usage(42_000, Some("anthropic/claude-sonnet-4")))
    );
}

#[tokio::test]
async fn worker_usage_reaches_the_drawer_and_the_worker_banner() {
    let (daemon, _runtime) = daemon_reporting(usage(12_000, None)).await;
    let worker = daemon
        .manager
        .spawn_worker(SpawnWorkerRequest {
            profile: "coder".into(),
            task: "task one".into(),
            cwd: None,
            label: Some("auth tests".into()),
            runtime: None,
            model: Some("openai/gpt-5".into()),
            thinking: None,
            context: None,
        })
        .await
        .unwrap();
    for _ in 0..500 {
        let events = daemon.manager.list_worker_events(&worker.id, None).unwrap();
        if events.iter().any(|e| e.kind == WorkerEventKind::Milestone) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let (mut connection, mut app) = connect(&daemon).await;
    assert_eq!(app.worker_usage(&worker.id), Some(&usage(12_000, None)));
    app.drawer_open = true;
    let screen = ui::render_to_string(&app, 160, 14);
    let row = screen.lines().find(|l| l.contains("[coder]")).unwrap();
    assert!(row.contains("[coder]  12k/200k·6%"), "{row}");

    press(
        &mut app,
        &connection,
        KeyCode::Char('o'),
        KeyModifiers::CONTROL,
    );
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::WorkerContextUsage { .. })
    })
    .await;
    let screen = ui::render_to_string(&app, 160, 14);
    let banner = screen.lines().find(|l| l.contains(ui::BACK_HINT)).unwrap();
    assert!(
        banner.contains("gpt-5 ▰▱▱▱▱▱▱▱ 12k/200k 6%  direct worker view"),
        "{banner}"
    );
}
