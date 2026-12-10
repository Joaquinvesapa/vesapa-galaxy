//! TUI entry point shared by `orchestrator-tui` and `vesapa-galaxy`.

use std::path::PathBuf;

use crate::app::App;
use crate::client::ServerEvent;
use crate::config::{self, DiscoveryInput};
use crate::link::{self, Backoff, LinkEvent};
use crate::terminal::{self, Restorer};
use crate::ui;
use anyhow::Result;
use clap::Args;
use orchestrator_protocol::ClientMessage;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{self, Event, MouseEventKind};
use ratatui::crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use std::sync::Arc;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, mpsc};

/// Restores the terminal once, from a normal exit, an error, a signal or a panic.
static TERMINAL: Restorer = Restorer::new();

fn restore_terminal() {
    TERMINAL.restore(&mut std::io::stdout(), || {
        let _ = disable_raw_mode();
    });
}

/// TUI connection options, shared by `orchestrator-tui` and `vesapa-galaxy`.
#[derive(Debug, Clone, Default, Args)]
pub struct TuiArgs {
    /// Daemon WebSocket URL (loopback only). Defaults to `<config-dir>/daemon.json`
    /// `url`, then ws://127.0.0.1:4390/ws.
    #[arg(long)]
    pub url: Option<String>,
    /// Daemon config directory holding `token` and `daemon.json`.
    /// Defaults to $HOME/.config/vesapa-galaxy.
    #[arg(long)]
    pub config_dir: Option<PathBuf>,
    /// Token file to authenticate with. Defaults to `<config-dir>/token`.
    #[arg(long)]
    pub token_file: Option<PathBuf>,
}

// Short-lived channel values, as `ServerEvent`.
#[allow(clippy::large_enum_variant)]
enum AppEvent {
    Input(Event),
    Link(LinkEvent),
    /// SIGTERM / SIGHUP / SIGINT: quit and restore the terminal.
    Quit,
}

/// Runs the TUI (opens on the Central) until the user quits or a signal arrives.
pub async fn run(cli: TuiArgs) -> Result<()> {
    let config_dir = match cli.config_dir {
        Some(dir) => dir,
        None => config::default_config_dir()?,
    };
    // Resolve before touching the terminal so config errors print plainly;
    // reconnect attempts resolve again (the daemon may move port or token).
    let discovery = DiscoveryInput {
        url: cli.url,
        token_file: cli.token_file,
        config_dir,
    };
    let endpoint = config::resolve(&discovery)?;

    // A panic anywhere (UI or a background task) restores the terminal,
    // prints the report on the normal screen, and ends the process: a
    // half-dead UI on a restored terminal is worse than a clean exit.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        report(info);
        std::process::exit(101);
    }));

    enable_raw_mode()?;
    TERMINAL.arm();
    let result = async {
        terminal::enter_modes(&mut std::io::stdout())?;
        let mut terminal = Terminal::new(CrosstermBackend::new(std::io::stdout()))?;
        terminal.clear()?;

        let (tx, rx) = mpsc::unbounded_channel::<AppEvent>();
        spawn_input_reader(tx.clone());
        spawn_signal_listener(tx.clone())?;
        let wake = Arc::new(Notify::new());
        spawn_link(discovery, tx, Arc::clone(&wake));
        event_loop(&mut terminal, App::new(endpoint.url.clone()), rx, wake).await
    }
    .await;
    restore_terminal();
    result
}

/// Ctrl-C is a key in raw mode; these come from outside (`kill`, a closed
/// terminal window).
fn spawn_signal_listener(tx: mpsc::UnboundedSender<AppEvent>) -> std::io::Result<()> {
    let mut term = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    tokio::spawn(async move {
        tokio::select! {
            _ = term.recv() => {}
            _ = hangup.recv() => {}
            _ = interrupt.recv() => {}
        }
        let _ = tx.send(AppEvent::Quit);
    });
    Ok(())
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    mut app: App,
    mut rx: mpsc::UnboundedReceiver<AppEvent>,
    wake: Arc<Notify>,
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
            AppEvent::Link(LinkEvent::Connected {
                url,
                auth,
                outgoing: sender,
            }) => {
                app.url = url;
                app.on_connected(auth);
                for message in app.resume_requests() {
                    let _ = sender.send(message);
                }
                outgoing = Some(sender);
            }
            AppEvent::Link(LinkEvent::Server(server_event)) => {
                if matches!(server_event, ServerEvent::Closed(_)) {
                    outgoing = None;
                }
                app.on_server_event(server_event);
            }
            AppEvent::Link(LinkEvent::Retrying {
                attempt,
                delay,
                reason,
            }) => app.on_link_retrying(attempt, delay, reason),
            AppEvent::Quit => return Ok(()),
        }
        // Wakes a pending wait only; no permit is stored, so holding Ctrl-R
        // during an attempt does not skip the waits after it.
        if std::mem::take(&mut app.reconnect_requested) {
            wake.notify_waiters();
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

/// Keeps the daemon connection up, reconnecting with backoff (S8).
fn spawn_link(discovery: DiscoveryInput, tx: mpsc::UnboundedSender<AppEvent>, wake: Arc<Notify>) {
    let (link_tx, mut link_rx) = mpsc::unbounded_channel::<LinkEvent>();
    let resolve = move || config::resolve(&discovery).map_err(|err| err.to_string());
    tokio::spawn(link::maintain(resolve, link_tx, wake, Backoff::default()));
    tokio::spawn(async move {
        while let Some(event) = link_rx.recv().await {
            if tx.send(AppEvent::Link(event)).is_err() {
                return;
            }
        }
    });
}
