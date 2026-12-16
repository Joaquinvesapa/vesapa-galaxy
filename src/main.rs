use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use vesapa_galaxy::paths::Paths;

#[derive(Debug, Parser)]
#[command(
    name = "vesapa-galaxy",
    version,
    about = "No-daemon orchestrator of orchestrators over herdr-core (hc), Claude Code, and Antigravity (agy)"
)]
struct Cli {
    /// Override config & Markdown brain directory (default: ~/.config/vesapa-galaxy)
    #[arg(long, env = "VESAPA_GALAXY_CONFIG_DIR", global = true)]
    config_dir: Option<PathBuf>,

    /// Override runtime state directory (default: ~/.local/share/vesapa-galaxy)
    #[arg(long, env = "VESAPA_GALAXY_DATA_DIR", global = true)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Manage isolated Antigravity (agy) account profiles and quota usage
    Accounts {
        #[command(subcommand)]
        action: AccountsAction,
    },
    /// Manage the Markdown project brain under ~/.config/vesapa-galaxy/
    Brain {
        #[command(subcommand)]
        action: BrainAction,
    },
    /// Launch or attach the Central Claude Code Opus orchestrator
    Central,
    /// Spawn a child worker or sub-orchestrator in an isolated git worktree via hc
    Spawn,
    /// List active vesapa-galaxy children from hc labels
    Ls,
    /// Inspect status of a child task (hc + worktree + report)
    Status,
    /// Read a child's report, learnings, or live screen
    Read,
    /// Send a follow-up message to a child via hc
    Send,
    /// Capture learnings, prune tmp, stop hc terminal, and clean up worktree
    Close,
}

#[derive(Debug, Subcommand)]
enum AccountsAction {
    /// Create an isolated agy profile and run interactive Google login
    Add { name: String },
    /// List configured agy accounts (system default + isolated profiles)
    List {
        #[arg(long)]
        json: bool,
    },
    /// Query 5h and weekly quota usage across configured agy accounts
    Usage {
        #[arg(long)]
        json: bool,
    },
    /// Remove an isolated agy profile
    Remove {
        name: String,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Subcommand)]
enum BrainAction {
    /// Initialize ~/.config/vesapa-galaxy/ with default ORCHESTRATOR.md and templates
    Init,
    /// Show brain projects, estimated sizes, and pending learnings
    Status,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let _paths = Paths::resolve(cli.config_dir, cli.data_dir, None)?;

    match cli.command {
        Commands::Accounts { .. } => bail!("`accounts` is scheduled for T2"),
        Commands::Brain { .. } | Commands::Central => {
            bail!("`brain` and `central` are scheduled for Phase 3 (T6)")
        }
        Commands::Spawn
        | Commands::Ls
        | Commands::Status
        | Commands::Read
        | Commands::Send
        | Commands::Close => {
            bail!("child lifecycle commands are scheduled for Phase 2 (T4-T5)")
        }
    }
}
