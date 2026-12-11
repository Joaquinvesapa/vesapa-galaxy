//! `vesapa-galaxy`: starts the orchestrator daemon on demand and opens the
//! Central in the TUI.

mod control;
mod ensure;
mod health;
mod herdr;
mod paths;

use anyhow::Result;
use clap::{Parser, Subcommand};
use orchestrator_tui::TuiArgs;

use crate::ensure::{Ensured, ensure_daemon};
use crate::paths::{Common, Paths};

/// Opens the vesapa-galaxy Central in the terminal.
#[derive(Debug, Parser)]
#[command(name = "vesapa-galaxy", version, about)]
struct Cli {
    #[command(flatten)]
    common: Common,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the daemon in the foreground (Ctrl-C stops it).
    Daemon,
    /// Start the daemon in the background if it is not running.
    Start,
    /// Show whether the daemon is running (exit code 3 when it is not).
    Status,
    /// Stop the daemon (SIGTERM, only after checking the pid is ours).
    Stop,
    /// Show the daemon log.
    Logs {
        /// Number of lines to show.
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: usize,
        /// Keep following the log.
        #[arg(short, long)]
        follow: bool,
    },
    /// Add the Central to herdr-app.
    Herdr(herdr::HerdrArgs),
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = Paths::resolve(&cli.common)?;
    match cli.command {
        None => open_central(&paths),
        Some(Command::Daemon) => run_daemon(&paths),
        Some(Command::Start) => start(&paths),
        Some(Command::Status) => exit_with(control::status(&paths)?),
        Some(Command::Stop) => control::stop(&paths),
        Some(Command::Logs { lines, follow }) => exit_with(control::logs(&paths, lines, follow)?),
        Some(Command::Herdr(args)) => exit_with(herdr::run(&args, &paths)?),
    }
}

fn exit_with(code: i32) -> Result<()> {
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?)
}

fn run_daemon(paths: &Paths) -> Result<()> {
    orchestrator_daemon::run::init_tracing();
    runtime()?.block_on(orchestrator_daemon::run(paths.daemon_args()))
}

fn start(paths: &Paths) -> Result<()> {
    let ensured = ensure_daemon(paths)?;
    let verb = match ensured {
        Ensured::AlreadyRunning(_) => "already running",
        Ensured::Started(_) => "started",
    };
    let pid = ensured
        .health()
        .pid
        .map_or_else(|| "?".to_string(), |p| p.to_string());
    println!(
        "vesapa-galaxy daemon {verb} (pid {pid}, port {})",
        paths.probe_port()
    );
    Ok(())
}

/// Ensures the daemon, then runs the TUI, which opens on the Central and
/// finds the daemon through `<config_dir>/daemon.json`. Quitting the TUI
/// leaves the daemon running.
fn open_central(paths: &Paths) -> Result<()> {
    ensure_daemon(paths)?;
    let args = TuiArgs {
        config_dir: Some(paths.config_dir.clone()),
        ..TuiArgs::default()
    };
    runtime()?.block_on(orchestrator_tui::run(args))
}
