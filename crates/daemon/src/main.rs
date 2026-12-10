//! Executable entry point for `orchestrator-daemon`.

use anyhow::Result;
use clap::Parser;
use orchestrator_daemon::run::{DaemonArgs, init_tracing};

#[derive(Debug, Parser)]
#[command(
    name = "orchestrator-daemon",
    about = "Local orchestration daemon exposing a token-authenticated WebSocket gateway and local MCP server"
)]
struct Cli {
    #[command(flatten)]
    daemon: DaemonArgs,
}

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();
    orchestrator_daemon::run(Cli::parse().daemon).await
}
