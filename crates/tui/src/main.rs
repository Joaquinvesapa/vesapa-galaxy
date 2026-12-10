use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use orchestrator_protocol::ClientMessage;
use orchestrator_tui::app::App;
use orchestrator_tui::client::{self, AuthInfo, ServerEvent};
use orchestrator_tui::config::{self, DiscoveryInput};
use orchestrator_tui::ui;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyboardEnhancementFlags, MouseEventKind, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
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

    let mut terminal = ratatui::init();
    enable_input_extensions();
    // ratatui's hook restores raw mode and the alternate screen; undo our
    // extensions first so a panic never leaves mouse reporting on.
    let restore_terminal = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        disable_input_extensions();
        restore_terminal(info);
    }));

    let (tx, rx) = mpsc::unbounded_channel::<AppEvent>();
    spawn_input_reader(tx.clone());
    spawn_connection(endpoint.clone(), tx);

    let result = run(&mut terminal, App::new(endpoint.url.clone()), rx).await;
    disable_input_extensions();
    ratatui::restore();
    result
}

/// Bracketed paste keeps pasted newlines out of Enter-to-send. The kitty
/// keyboard protocol (Ghostty, kitty, …) lets Shift+Enter be told apart from
/// Enter; terminals without it ignore the request, and Alt+Enter remains the
/// portable newline key. The flags are pushed without querying support first:
/// the query blocks for seconds on terminals that never answer it.
/// Mouse capture makes the wheel scroll the chat stream; while it is on, the
/// terminal's own text selection needs Shift+drag.
fn enable_input_extensions() {
    let mut stdout = std::io::stdout();
    let _ = execute!(
        stdout,
        EnableBracketedPaste,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES),
        EnableMouseCapture
    );
}

fn disable_input_extensions() {
    let mut stdout = std::io::stdout();
    let _ = execute!(
        stdout,
        DisableMouseCapture,
        PopKeyboardEnhancementFlags,
        DisableBracketedPaste
    );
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
                let messages = app.on_key(key);
                if let Some(sender) = outgoing.as_ref() {
                    for message in messages {
                        let _ = sender.send(message);
                    }
                }
            }
            AppEvent::Input(Event::Paste(text)) => app.on_paste(&text),
            AppEvent::Input(Event::Mouse(mouse)) => {
                app.on_mouse(mouse);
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
/// Mouse events other than the vertical wheel are dropped here: mouse capture
/// reports every pointer move, and each forwarded event triggers a redraw.
fn spawn_input_reader(tx: mpsc::UnboundedSender<AppEvent>) {
    std::thread::spawn(move || {
        while let Ok(event) = event::read() {
            if let Event::Mouse(mouse) = &event
                && !matches!(
                    mouse.kind,
                    MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                )
            {
                continue;
            }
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
