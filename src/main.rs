use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use vesapa_galaxy::accounts;
use vesapa_galaxy::brain::{self, BrainAddProjectArgs, BrainInitArgs, BrainStatusArgs};
use vesapa_galaxy::central::{self, CentralArgs};
use vesapa_galaxy::check::{self, CheckArgs};
use vesapa_galaxy::hc::HcClient;
use vesapa_galaxy::land::{self, LandArgs};
use vesapa_galaxy::lifecycle::{self, CloseArgs, LsArgs, ReadArgs, SendArgs, StatusArgs};
use vesapa_galaxy::map::{self, MapArgs};
use vesapa_galaxy::notes::{self, BrainSaveArgs};
use vesapa_galaxy::paths::Paths;
use vesapa_galaxy::proof::{self, ProofState};
use vesapa_galaxy::spawn::{self, SpawnArgs};
use vesapa_galaxy::tasks::{self, TaskAction, TaskOutput};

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
    Central(Box<CentralArgs>),
    /// Spawn a child worker or sub-orchestrator in an isolated git worktree via hc
    Spawn(Box<SpawnArgs>),
    /// List active vesapa-galaxy children from hc labels
    Ls(LsArgs),
    /// Inspect status of a child task (hc + worktree + report)
    Status(StatusArgs),
    /// Read a child's report, learnings, or live screen
    Read(ReadArgs),
    /// Send a follow-up message to a child via hc
    Send(SendArgs),
    /// Capture learnings, prune tmp, stop hc terminal, and clean up worktree
    Close(CloseArgs),
    /// Manage the log of a request: what was asked, its criteria and what was approved
    Task {
        #[command(subcommand)]
        action: TaskAction,
    },
    /// Prove what a run did: run its criteria on its commit, in a clean copy (code 0 only if proven)
    Check(CheckArgs),
    /// Merge a proven run in the branch of the main checkout, if the merge passes the checks too
    Land(LandArgs),
    /// Open the live orchestration map window (or print state with `--json`)
    Map(Box<MapArgs>),
}

#[derive(Debug, Subcommand)]
enum AccountsAction {
    /// Create an isolated agy profile and run interactive Google login
    Add {
        /// Isolated profile name ([a-z0-9-_], 1..=32 chars; cannot be `default` or `auto`)
        name: String,
        /// Create the isolated profile directory without launching `agy acp --login`
        #[arg(long)]
        no_login: bool,
        /// Path or command name for the Antigravity (`agy`) binary
        #[arg(long, env = "VESAPA_GALAXY_AGY_BIN", default_value = "agy")]
        agy_bin: String,
    },
    /// List configured agy accounts (system default + isolated profiles)
    List {
        /// Output JSON array
        #[arg(long)]
        json: bool,
    },
    /// Query 5h and weekly quota usage across configured agy accounts
    Usage {
        /// Query only a single account (`default` or an isolated profile name)
        #[arg(long)]
        account: Option<String>,
        /// Output JSON array
        #[arg(long)]
        json: bool,
        /// Path or command name for the Antigravity (`agy`) binary
        #[arg(long, env = "VESAPA_GALAXY_AGY_BIN", default_value = "agy")]
        agy_bin: String,
    },
    /// Remove an isolated agy profile
    Remove {
        /// Isolated profile name to remove
        name: String,
        /// Remove even when saved OAuth credentials or conversations exist
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Subcommand)]
enum BrainAction {
    /// Initialize ~/.config/vesapa-galaxy/ with default config.toml, ORCHESTRATOR.md, and templates
    Init(BrainInitArgs),
    /// Scaffold projects/<name>.{md,learnings.md,open.md} in the Markdown brain
    AddProject(BrainAddProjectArgs),
    /// Show brain projects, estimated token sizes, and pending learnings
    Status(BrainStatusArgs),
    /// Commit what changed in the notes to their local Git history (never pushed)
    Save(BrainSaveArgs),
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("Error: {err:?}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let paths = Paths::resolve(cli.config_dir, cli.data_dir, None)?;

    match cli.command {
        Commands::Accounts { action } => {
            handle_accounts(&paths, action)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Brain { action } => {
            handle_brain(&paths, action)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Central(args) => handle_central(&paths, *args),
        Commands::Spawn(args) => {
            handle_spawn(&paths, *args)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Ls(args) => {
            handle_ls(&paths, args)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Status(args) => {
            handle_status(&paths, args)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Read(args) => {
            handle_read(&paths, args)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Send(args) => {
            handle_send(&paths, args)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Close(args) => {
            handle_close(&paths, args)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Task { action } => {
            handle_task(&paths, action)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Check(args) => handle_check(&paths, args),
        Commands::Land(args) => handle_land(&paths, args),
        Commands::Map(args) => {
            handle_map(&paths, *args)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn handle_brain(paths: &Paths, action: BrainAction) -> Result<()> {
    match action {
        BrainAction::Init(args) => {
            if args.force {
                // What --force overwrites stays in the history
                notes::save_or_warn(paths, "Before `brain init --force`");
            }
            let result = brain::init_brain(paths, args.force)?;
            notes::save_or_warn(paths, "Create the notes");
            if args.json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                print!("{}", brain::format_init_result(&result));
            }
            Ok(())
        }
        BrainAction::AddProject(args) => {
            if args.force {
                notes::save_or_warn(paths, "Before `brain add-project --force`");
            }
            let result = brain::add_project(paths, &args.name, args.repo.as_deref(), args.force)?;
            notes::save_or_warn(paths, &format!("Add project {}", args.name));
            if args.json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                print!("{}", brain::format_add_project_result(&result));
            }
            Ok(())
        }
        BrainAction::Save(args) => {
            let saved = notes::save(paths, &args.message)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&saved)?);
            } else {
                print!("{}", notes::format_saved(&saved));
            }
            Ok(())
        }
        BrainAction::Status(args) => {
            let status = brain::brain_status(paths)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                print!("{}", brain::format_brain_status(&status));
            }
            Ok(())
        }
    }
}

fn handle_central(paths: &Paths, args: CentralArgs) -> Result<ExitCode> {
    let result = central::run_central(paths, &args)?;
    if result.dry_run || result.plan.mode != "here" {
        if args.json {
            println!("{}", serde_json::to_string_pretty(&result)?);
        } else {
            print!("{}", central::format_central_result(&result));
        }
        return Ok(ExitCode::SUCCESS);
    }

    Ok(match result.exit_code {
        Some(0) | None => ExitCode::SUCCESS,
        Some(code) if (1..=255).contains(&code) => ExitCode::from(code as u8),
        Some(code) => ExitCode::from((code as u8).max(1)),
    })
}

fn handle_ls(paths: &Paths, args: LsArgs) -> Result<()> {
    let hc = HcClient::new(args.hc_bin);
    let entries = lifecycle::list_runs(paths, &hc, args.all)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
    } else {
        print!("{}", lifecycle::format_runs_table(&entries));
    }
    Ok(())
}

fn handle_status(paths: &Paths, args: StatusArgs) -> Result<()> {
    let hc = HcClient::new(args.hc_bin);
    let status = lifecycle::status_run(paths, &hc, &args.slug)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&status)?);
    } else {
        print!("{}", lifecycle::format_status_summary(&status));
    }
    Ok(())
}

fn handle_read(paths: &Paths, args: ReadArgs) -> Result<()> {
    let hc = HcClient::new(args.hc_bin.clone());
    let content = lifecycle::read_run(paths, &hc, &args)?;
    print!("{content}");
    Ok(())
}

fn handle_send(paths: &Paths, args: SendArgs) -> Result<()> {
    let hc = HcClient::new(args.hc_bin.clone());
    lifecycle::send_message(paths, &hc, &args)?;
    println!("Sent message to '{}'", args.slug);
    Ok(())
}

fn handle_close(paths: &Paths, args: CloseArgs) -> Result<()> {
    let json = args.json;
    let hc = HcClient::new(args.hc_bin.clone());
    let result = lifecycle::close_run(paths, &hc, &args)?;
    if result.learnings_captured {
        notes::save_or_warn(paths, &format!("Learnings of {}", args.slug));
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        print!("{}", lifecycle::format_close_summary(&result));
    }
    Ok(())
}

fn handle_task(paths: &Paths, action: TaskAction) -> Result<()> {
    let print = |output: TaskOutput, json: bool| -> Result<()> {
        if output.private {
            notes::save_or_warn(paths, &format!("Log of {}", output.contract.task));
        }
        if json {
            println!("{}", serde_json::to_string_pretty(&output)?);
        } else {
            print!("{}", tasks::format_task(&output));
        }
        Ok(())
    };
    match action {
        TaskAction::New(args) => print(tasks::new_task(paths, &args)?, args.json),
        TaskAction::Approve(args) => print(tasks::approve_task(paths, &args)?, args.json),
        TaskAction::Done(args) => print(tasks::finish_task(paths, &args)?, args.json),
        TaskAction::Status(args) => {
            let status = tasks::task_status(paths, &args)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                print!("{}", tasks::format_status(&status, args.name.is_some()));
            }
            Ok(())
        }
    }
}

fn handle_check(paths: &Paths, args: CheckArgs) -> Result<ExitCode> {
    let report = check::check_run(paths, &args)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", proof::format_proof(&report));
    }
    Ok(match report.state {
        ProofState::Proven => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    })
}

fn handle_land(paths: &Paths, args: LandArgs) -> Result<ExitCode> {
    let report = land::land_run(paths, &args)?;
    if report.landed && paths.private_tasks_dir().is_dir() {
        notes::save_or_warn(paths, &format!("Log of {}", report.task));
    }
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", land::format_landing(&report));
    }
    Ok(if report.landed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn handle_map(paths: &Paths, args: MapArgs) -> Result<()> {
    match map::run_map_command(paths, &args)? {
        map::MapCommandOutput::Json(state) => {
            println!("{}", serde_json::to_string_pretty(&state)?);
        }
        map::MapCommandOutput::Launched(url) => {
            println!("{url}");
        }
        map::MapCommandOutput::Served => {}
    }
    Ok(())
}

fn handle_spawn(paths: &Paths, args: SpawnArgs) -> Result<()> {
    let json = args.json;
    let hc = HcClient::new(args.hc_bin.clone());
    let output = spawn::spawn(paths, &hc, args)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        print!("{}", spawn::format_spawn_summary(&output));
    }
    Ok(())
}

fn handle_accounts(paths: &Paths, action: AccountsAction) -> Result<()> {
    match action {
        AccountsAction::Add {
            name,
            no_login,
            agy_bin,
        } => {
            let info = accounts::add_account(paths, &name, no_login, &agy_bin)?;
            println!(
                "Added agy account '{}' at {} (token: {})",
                info.name,
                info.home.display(),
                if info.has_token { "present" } else { "none" }
            );
            Ok(())
        }
        AccountsAction::List { json } => {
            let list = accounts::list_accounts(paths)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                print!("{}", accounts::format_accounts_table(&list));
            }
            Ok(())
        }
        AccountsAction::Usage {
            account,
            json,
            agy_bin,
        } => {
            let reports = accounts::query_usage(paths, account.as_deref(), &agy_bin)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&reports)?);
            } else {
                print!("{}", accounts::format_usage_table(&reports));
            }
            Ok(())
        }
        AccountsAction::Remove { name, force } => {
            let removed = accounts::remove_account(paths, &name, force)?;
            println!("Removed agy account '{name}' at {}", removed.display());
            Ok(())
        }
    }
}
