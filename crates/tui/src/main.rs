use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use orchestrator_protocol::ClientMessage;
use orchestrator_tui::app::App;
use orchestrator_tui::client::{self, AuthInfo, ServerEvent};
use orchestrator_tui::config::{self, DiscoveryInput};
use orchestrator_tui::ui;
use ratatui::crossterm::event::{self, Event};
use tokio::sync::mpsc;

/// Terminal client for the vesapa-galaxy orchestrator daemon.
#[derive(Debug, Parser)]
#[command(name = "orchestrator-tui", version, about)]
struct Cli {
    /// Daemon WebSocket URL (loopback only). Defaults to `<config-dir>/daemon.json`
    /// `url`, then ws://127.0.0.1:4390/ws.
    #[arg(long)]
    url: Option<String>,
    /// Daemon config directory holding `token` and `daemon.json`.
    /// Defaults to $HOME/.config/vesapa-galaxy.
    #[arg(long)]
    config_dir: Option<PathBuf>,
    /// Token file to authenticate with. Defaults to `<config-dir>/token`.
    #[arg(long)]
    token_file: Option<PathBuf>,
}

enum AppEvent {
    Input(Event),
    Connected(AuthInfo, mpsc::UnboundedSender<ClientMessage>),
    ConnectFailed(String),
    Server(ServerEvent),
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let config_dir = match cli.config_dir {
        Some(dir) => dir,
        None => config::default_config_dir()?,
    };
    // Resolve before touching the terminal so config errors print plainly.
    let endpoint = config::resolve(&DiscoveryInput {
        url: cli.url,
        token_file: cli.token_file,
        config_dir,
    })?;

    let (tx, rx) = mpsc::unbounded_channel::<AppEvent>();
    spawn_input_reader(tx.clone());
    spawn_connection(endpoint.clone(), tx);

    let mut terminal = ratatui::init();
    let result = run(&mut terminal, App::new(endpoint.url.clone()), rx).await;
    ratatui::restore();
    result
}

async fn run(
    terminal: &mut ratatui::DefaultTerminal,
    mut app: App,
    mut rx: mpsc::UnboundedReceiver<AppEvent>,
) -> Result<()> {
    let mut outgoing: Option<mpsc::UnboundedSender<ClientMessage>> = None;
    loop {
        terminal.draw(|frame| ui::render(frame, &app))?;
        let Some(event) = rx.recv().await else {
            return Ok(());
        };
        match event {
            AppEvent::Input(Event::Key(key)) => {
                if let (Some(message), Some(sender)) = (app.on_key(key), outgoing.as_ref()) {
                    let _ = sender.send(message);
                }
            }
            AppEvent::Input(_) => {}
            AppEvent::Connected(auth, sender) => {
                app.on_connected(auth);
                outgoing = Some(sender);
            }
            AppEvent::ConnectFailed(message) => app.on_connect_failed(message),
            AppEvent::Server(server_event) => {
                if matches!(server_event, ServerEvent::Closed(_)) {
                    outgoing = None;
                }
                app.on_server_event(server_event);
            }
        }
        if app.should_quit {
            return Ok(());
        }
    }
}

/// crossterm's `event::read` blocks, so it lives on its own OS thread.
fn spawn_input_reader(tx: mpsc::UnboundedSender<AppEvent>) {
    std::thread::spawn(move || {
        while let Ok(event) = event::read() {
            if tx.send(AppEvent::Input(event)).is_err() {
                break;
            }
        }
    });
}

fn spawn_connection(endpoint: config::Endpoint, tx: mpsc::UnboundedSender<AppEvent>) {
    tokio::spawn(async move {
        match client::connect(&endpoint).await {
            Ok(mut connection) => {
                if tx
                    .send(AppEvent::Connected(connection.auth, connection.outgoing))
                    .is_err()
                {
                    return;
                }
                while let Some(event) = connection.incoming.recv().await {
                    if tx.send(AppEvent::Server(event)).is_err() {
                        return;
                    }
                }
            }
            Err(err) => {
                let _ = tx.send(AppEvent::ConnectFailed(err.to_string()));
            }
        }
    });
}
