//! End-to-end: discovery files -> WS handshake -> worker snapshot -> rendered
//! screen, against a real in-process daemon router (no agent runtime needed).

mod common;

use common::{Seed, next_message, read_until, seeded_worker, start_daemon};
use orchestrator_protocol::{ServerMessage, WorkerStatus};
use orchestrator_tui::app::{App, ConnectionState};
use orchestrator_tui::client::{self, ClientError};
use orchestrator_tui::config::{self, DiscoveryInput, Endpoint, UrlSource};
use orchestrator_tui::ui;
use tokio::net::TcpListener;

async fn start_seeded_daemon() -> (tempfile::TempDir, String) {
    let daemon = start_daemon(Seed {
        workers: vec![
            seeded_worker("w-old", "billing audit", WorkerStatus::Completed, 10),
            seeded_worker("w-new", "auth tests", WorkerStatus::Failed, 20),
        ],
        ..Seed::default()
    })
    .await;
    (daemon.dir, daemon.url)
}

#[tokio::test]
async fn discovers_daemon_authenticates_and_renders_worker_list() {
    let (dir, url) = start_seeded_daemon().await;

    let endpoint = config::resolve(&DiscoveryInput {
        url: None,
        token_file: None,
        config_dir: dir.path().to_path_buf(),
    })
    .unwrap();
    assert_eq!(endpoint.url, url);
    assert_eq!(endpoint.url_source, UrlSource::DaemonMetadata);

    let mut connection = client::connect(&endpoint).await.unwrap();
    assert_eq!(connection.auth.daemon_id, "daemon-tui-test");
    assert_eq!(
        connection.auth.version,
        orchestrator_protocol::PROTOCOL_VERSION
    );

    // bootstrap_requests() asked for worker.list and chat.history; the daemon
    // pushes nothing else.
    let replies = read_until(&mut connection, |m| {
        matches!(m, ServerMessage::ChatSnapshot { .. })
    })
    .await;
    assert_eq!(replies.len(), 2, "{replies:?}");
    let ServerMessage::WorkerSnapshot { workers, .. } = &replies[0] else {
        panic!("expected worker.snapshot first, got {replies:?}");
    };
    assert_eq!(workers.len(), 2);

    let mut app = App::new(endpoint.url.clone());
    app.on_connected(connection.auth.clone());
    for reply in replies {
        app.apply(reply);
    }
    app.drawer_open = true;
    let screen = ui::render_to_string(&app, 110, 12);

    assert!(screen.contains("daemon daemon-tui-test"), "{screen}");
    assert!(screen.contains("Workers (2)"), "{screen}");
    let rows: Vec<&str> = screen
        .lines()
        .filter(|l| l.contains("auth tests") || l.contains("billing audit"))
        .collect();
    assert_eq!(rows.len(), 2, "{screen}");
    assert!(
        rows[0].contains("■ failed") && rows[0].contains("auth tests"),
        "{screen}"
    );
    assert!(
        rows[1].contains("● done") && rows[1].contains("billing audit"),
        "{screen}"
    );

    // Refresh sends worker.list again over the same socket.
    connection
        .outgoing
        .send(orchestrator_protocol::ClientMessage::WorkerList)
        .unwrap();
    assert!(matches!(
        next_message(&mut connection).await,
        ServerMessage::WorkerSnapshot { .. }
    ));
}

#[tokio::test]
async fn wrong_token_is_reported_as_auth_rejection() {
    let (_dir, url) = start_seeded_daemon().await;

    let err = client::connect(&Endpoint {
        url,
        url_source: UrlSource::Flag,
        token: "not-the-token".into(),
    })
    .await
    .unwrap_err();

    assert!(matches!(err, ClientError::AuthRejected(_)), "{err:?}");
    assert!(!err.to_string().contains("not-the-token"));

    let mut app = App::new("ws://127.0.0.1/ws");
    app.on_connect_failed(err.to_string());
    assert!(matches!(app.connection, ConnectionState::Failed { .. }));
}

#[tokio::test]
async fn unreachable_daemon_is_a_connect_error() {
    // Bind then drop to get a free port nobody listens on.
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };

    let err = client::connect(&Endpoint {
        url: format!("ws://127.0.0.1:{port}/ws"),
        url_source: UrlSource::Flag,
        token: "t".into(),
    })
    .await
    .unwrap_err();

    assert!(matches!(err, ClientError::Connect { .. }), "{err:?}");
}

#[tokio::test]
async fn connect_refuses_non_loopback_endpoint_without_dialing() {
    let err = client::connect(&Endpoint {
        url: "ws://example.com:4390/ws".into(),
        url_source: UrlSource::Flag,
        token: "secret".into(),
    })
    .await
    .unwrap_err();

    assert!(matches!(err, ClientError::InvalidEndpoint(_)), "{err:?}");
}
