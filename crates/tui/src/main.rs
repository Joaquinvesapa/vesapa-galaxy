//! Executable entry point for `orchestrator-tui`.

use anyhow::Result;
use clap::Parser;
use orchestrator_tui::TuiArgs;

/// Terminal client for the vesapa-galaxy orchestrator daemon.
#[derive(Debug, Parser)]
#[command(name = "orchestrator-tui", version, about)]
struct Cli {
    #[command(flatten)]
    tui: TuiArgs,
}

#[tokio::main]
async fn main() -> Result<()> {
    orchestrator_tui::run(Cli::parse().tui).await
}
