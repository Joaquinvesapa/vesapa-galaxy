//! End-to-end: discovery files -> WS handshake -> worker snapshot -> rendered
//! screen, against a real in-process daemon router (no agent runtime needed).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use orchestrator_core::manager::{OrchestratorConfig, OrchestratorManager};
use orchestrator_core::profiles::ProfileRegistry;
use orchestrator_core::rotation::RotationLimits;
use orchestrator_core::store::StateStore;
use orchestrator_daemon::auth::load_or_create_token;
use orchestrator_daemon::server::{DaemonState, build_router};
use orchestrator_protocol::{ServerMessage, WorkerRecord, WorkerStatus};
use orchestrator_tui::app::{App, ConnectionState};
use orchestrator_tui::client::{self, ClientError, ServerEvent};
use orchestrator_tui::config::{self, DiscoveryInput, Endpoint, UrlSource};
use orchestrator_tui::ui;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::time::timeout;

fn seeded_worker(id: &str, label: &str, status: WorkerStatus, updated_at: i64) -> WorkerRecord {
    WorkerRecord {
        id: id.into(),
        label: label.into(),
        profile_id: "coder".into(),
        runtime: "gentle-shell".into(),
        model: None,
        cwd: None,
        status,
        session_ref: None,
        latest_summary: format!("{label} finished its task"),
        created_at: 1,
        updated_at,
    }
}

/// Starts a daemon router with two seeded workers and writes `token` +
/// `daemon.json` into a temp config dir, like `orchestrator-daemon` does.
async fn start_daemon() -> (TempDir, String) {
    let dir = TempDir::new().unwrap();
    let store = StateStore::open_in_memory().unwrap();
    store
        .insert_worker(&seeded_worker(
            "w-old",
            "billing audit",
            WorkerStatus::Completed,
            10,
        ))
        .unwrap();
    store
        .insert_worker(&seeded_worker(
            "w-new",
            "auth tests",
            WorkerStatus::Failed,
            20,
        ))
        .unwrap();

    let manager = OrchestratorManager::new(
        store,
        ProfileRegistry::built_in(),
        HashMap::new(),
        OrchestratorConfig {
            data_dir: dir.path().to_path_buf(),
            default_runtime: "gentle-shell".into(),
            central_cwd: Some(dir.path().to_path_buf()),
            central_system_prompt: "test".into(),
            central_mcp_servers: vec![],
            rotation_limits: RotationLimits::default(),
        },
    )
    .unwrap();
    let ws_token = load_or_create_token(&dir.path().join("token")).unwrap();
    let state = Arc::new(DaemonState {
        daemon_id: "daemon-tui-test".into(),
        ws_token,
        mcp_token: "unused".into(),
        manager,
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "ws://127.0.0.1:{}/ws",
        listener.local_addr().unwrap().port()
    );
    tokio::spawn(async move {
        axum::serve(listener, build_router(state)).await.unwrap();
    });
    std::fs::write(
        dir.path().join("daemon.json"),
        format!(r#"{{"url":"{url}","port":0,"pid":1}}"#),
    )
    .unwrap();
    (dir, url)
}

async fn next_message(connection: &mut client::Connection) -> ServerMessage {
    match timeout(Duration::from_secs(5), connection.incoming.recv())
        .await
        .expect("daemon reply in time")
        .expect("connection open")
    {
        ServerEvent::Message(message) => message,
        other => panic!("unexpected event: {other:?}"),
    }
}

#[tokio::test]
async fn discovers_daemon_authenticates_and_renders_worker_list() {
    let (dir, url) = start_daemon().await;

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

    // bootstrap_requests() asked for worker.list; the daemon pushes nothing else.
    let snapshot = next_message(&mut connection).await;
    let ServerMessage::WorkerSnapshot { workers, .. } = &snapshot else {
        panic!("expected worker.snapshot, got {snapshot:?}");
    };
    assert_eq!(workers.len(), 2);

    let mut app = App::new(endpoint.url.clone());
    app.on_connected(connection.auth.clone());
    app.apply(snapshot);
    let screen = ui::render_to_string(&app, 110, 8);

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
    let (_dir, url) = start_daemon().await;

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
