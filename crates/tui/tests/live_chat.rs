//! End-to-end central chat: `chat.history` snapshot, composer -> `chat.send`
//! -> streamed `chat.event`, and Esc -> `chat.abort`, against a real
//! in-process daemon router with a stub agent runtime.

mod common;

use std::time::Duration;

use common::{Seed, StubRuntime, read_until, start_daemon};
use orchestrator_protocol::{AgentStreamEvent, ChatRole, ServerMessage};
use orchestrator_tui::app::App;
use orchestrator_tui::chat::ChatEntry;
use orchestrator_tui::client::{self, Connection};
use orchestrator_tui::config::{self, DiscoveryInput};
use orchestrator_tui::ui;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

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
    for message in read_until(&mut connection, |m| {
        matches!(m, ServerMessage::ChatSnapshot { .. })
    })
    .await
    {
        app.apply(message);
    }
    (connection, app)
}

/// Types `text` and presses Enter, forwarding what the app sends.
fn submit(app: &mut App, connection: &Connection, text: &str) {
    for c in text.chars() {
        assert!(
            app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .is_empty()
        );
    }
    let messages = app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(messages.len(), 1, "{messages:?}");
    for message in messages {
        connection.outgoing.send(message).unwrap();
    }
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
        ServerMessage::ChatEvent {
            event: AgentStreamEvent::TurnSettled { .. }
        }
    )
}

#[tokio::test]
async fn chat_history_snapshot_is_rendered_on_connect() {
    let daemon = start_daemon(Seed {
        chat: vec![
            (ChatRole::User, "spawn a coder for the flaky tests"),
            (
                ChatRole::Assistant,
                "Spawned worker w1 with the coder profile.",
            ),
            (ChatRole::SystemNotice, "worker w1 completed: 3 tests fixed"),
        ],
        ..Seed::default()
    })
    .await;

    let (_connection, app) = connect(&daemon).await;

    assert_eq!(app.chat.entries.len(), 3, "{:?}", app.chat.entries);
    let screen = ui::render_to_string(&app, 100, 16);
    assert!(
        screen.contains("› spawn a coder for the flaky tests"),
        "{screen}"
    );
    assert!(
        screen.contains("◆ Spawned worker w1 with the coder profile."),
        "{screen}"
    );
    assert!(
        screen.contains("◇ worker w1 completed: 3 tests fixed"),
        "{screen}"
    );
}

#[tokio::test]
async fn composer_sends_chat_and_renders_the_streamed_reply() {
    let runtime = StubRuntime::new();
    let daemon = start_daemon(Seed {
        runtime: Some(runtime.clone()),
        ..Seed::default()
    })
    .await;
    let (mut connection, mut app) = connect(&daemon).await;

    submit(&mut app, &connection, "ping orchestrator");
    apply_until(&mut app, &mut connection, is_settled).await;

    assert_eq!(
        *runtime.latest().sent.lock().unwrap(),
        ["ping orchestrator"]
    );
    assert!(!app.chat.busy);
    assert_eq!(
        app.chat.entries,
        [
            ChatEntry::user("ping orchestrator"),
            ChatEntry::Assistant("echo: ping orchestrator".into()),
        ]
    );
    let screen = ui::render_to_string(&app, 100, 14);
    assert!(screen.contains("› ping orchestrator"), "{screen}");
    assert!(screen.contains("◆ echo: ping orchestrator"), "{screen}");
    assert!(!screen.contains("working…"), "{screen}");

    // The daemon persisted both sides: a fresh chat.history shows them.
    connection
        .outgoing
        .send(orchestrator_protocol::ClientMessage::ChatHistory {
            cursor: None,
            limit: None,
        })
        .unwrap();
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::ChatSnapshot { .. })
    })
    .await;
    assert_eq!(app.chat.entries.len(), 2, "{:?}", app.chat.entries);
}

#[tokio::test]
async fn pasted_image_path_is_sent_with_chat_send_and_kept_in_history() {
    let runtime = StubRuntime::new();
    let daemon = start_daemon(Seed {
        runtime: Some(runtime.clone()),
        ..Seed::default()
    })
    .await;
    let (mut connection, mut app) = connect(&daemon).await;

    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(3, 2, image::Rgb([200, 10, 30]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let path = daemon.dir.path().join("captura.png");
    std::fs::write(&path, &png).unwrap();
    app.on_paste(&path.display().to_string());
    assert_eq!(app.attachments.len(), 1);
    assert_eq!(app.composer.text(), "");

    submit(&mut app, &connection, "what is this");
    apply_until(&mut app, &mut connection, is_settled).await;

    let session = runtime.latest();
    assert_eq!(*session.sent.lock().unwrap(), ["what is this"]);
    let images = session.images.lock().unwrap().clone();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].len(), 1);
    assert_eq!(images[0][0].mime_type, "image/png");
    use base64::Engine;
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&images[0][0].data_base64)
            .unwrap(),
        png
    );
    assert!(app.attachments.is_empty());
    let screen = ui::render_to_string(&app, 100, 14);
    assert!(screen.contains("▣ captura.png ·"), "{screen}");

    connection
        .outgoing
        .send(orchestrator_protocol::ClientMessage::ChatHistory {
            cursor: None,
            limit: None,
        })
        .unwrap();
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::ChatSnapshot { .. })
    })
    .await;
    let screen = ui::render_to_string(&app, 100, 14);
    assert!(screen.contains("› what is this"), "{screen}");
    assert!(screen.contains("▣ image 1"), "{screen}");
}

#[tokio::test]
async fn esc_aborts_a_running_turn_through_the_daemon() {
    let runtime = StubRuntime::new();
    let daemon = start_daemon(Seed {
        runtime: Some(runtime.clone()),
        ..Seed::default()
    })
    .await;
    let (mut connection, mut app) = connect(&daemon).await;

    submit(&mut app, &connection, "hold");
    apply_until(&mut app, &mut connection, |m| {
        matches!(
            m,
            ServerMessage::ChatEvent {
                event: AgentStreamEvent::TextDelta { .. }
            }
        )
    })
    .await;
    assert!(app.chat.busy);
    let screen = ui::render_to_string(&app, 100, 14);
    assert!(screen.contains("◐ working… Esc to abort"), "{screen}");

    let messages = app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(messages, [orchestrator_protocol::ClientMessage::ChatAbort]);
    for message in messages {
        connection.outgoing.send(message).unwrap();
    }
    apply_until(&mut app, &mut connection, is_settled).await;

    assert_eq!(*runtime.latest().aborts.lock().unwrap(), 1);
    assert!(!app.chat.busy);
    assert_eq!(
        app.chat.entries.last(),
        Some(&ChatEntry::Notice("turn aborted".into()))
    );
}

#[tokio::test]
async fn chat_send_failure_is_shown_in_the_stream() {
    // No runtime registered: the daemon answers chat.send with an error.
    let daemon = start_daemon(Seed::default()).await;
    let (mut connection, mut app) = connect(&daemon).await;

    submit(&mut app, &connection, "anyone there?");
    apply_until(&mut app, &mut connection, |m| {
        matches!(m, ServerMessage::Error { .. })
    })
    .await;

    assert_eq!(
        app.last_error.as_deref(),
        Some("chat_send_failed: default runtime 'gentle-shell' is not registered")
    );
    let screen = ui::render_to_string(&app, 110, 14);
    assert!(screen.contains("› anyone there?"), "{screen}");
    assert!(
        screen.contains("■ message not sent: default runtime 'gentle-shell' is not registered"),
        "{screen}"
    );
    // Nothing else arrives for the failed send.
    assert!(
        tokio::time::timeout(Duration::from_millis(200), connection.incoming.recv())
            .await
            .is_err()
    );
}
