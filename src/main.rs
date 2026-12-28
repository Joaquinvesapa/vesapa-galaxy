use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use vesapa_galaxy::accounts;
use vesapa_galaxy::brain::{self, BrainAddProjectArgs, BrainInitArgs, BrainStatusArgs};
use vesapa_galaxy::central::{self, CentralArgs};
use vesapa_galaxy::design::{self, DesignAction};
use vesapa_galaxy::hc::HcClient;
use vesapa_galaxy::lifecycle::{self, CloseArgs, LsArgs, ReadArgs, SendArgs, StatusArgs};
use vesapa_galaxy::map::{self, MapArgs};
use vesapa_galaxy::overlap::{self, OverlapArgs};
use vesapa_galaxy::paths::Paths;
use vesapa_galaxy::spawn::{self, SpawnArgs};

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
    /// Show which live runs of a repository change the same files, and which would conflict
    Overlap(OverlapArgs),
    /// Inspect status of a child task (hc + worktree + report)
    Status(StatusArgs),
    /// Read a child's report or live screen
    Read(ReadArgs),
    /// Send a follow-up message to a child via hc
    Send(SendArgs),
    /// Print the proposed learnings, prune tmp, stop hc terminal, and clean up worktree
    Close(CloseArgs),
    /// Open the live orchestration map window (or print state with `--json`)
    Map(Box<MapArgs>),
    /// Manage private UI designs, artboards, and review answers
    Design {
        /// Path or command name for `hc` (used to check who is calling)
        #[arg(
            long,
            env = "VESAPA_GALAXY_HC_BIN",
            default_value = "hc",
            global = true
        )]
        hc_bin: String,

        #[command(subcommand)]
        action: DesignAction,
    },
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
    /// Initialize ~/.config/vesapa-galaxy/ with default config.toml, ORCHESTRATOR.md, role files, and the trello-cards skill
    Init(BrainInitArgs),
    /// Scaffold learnings/<name>.md in the Markdown brain
    AddProject(BrainAddProjectArgs),
    /// Show the learnings of each project, their sizes and estimated tokens
    Status(BrainStatusArgs),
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
        Commands::Overlap(args) => {
            handle_overlap(&paths, args)?;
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
        Commands::Map(args) => {
            handle_map(&paths, *args)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Design { hc_bin, action } => handle_design(&paths, hc_bin, action),
    }
}

fn handle_brain(paths: &Paths, action: BrainAction) -> Result<()> {
    match action {
        BrainAction::Init(args) => {
            let result = brain::init_brain(paths, args.force)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                print!("{}", brain::format_init_result(&result));
            }
            Ok(())
        }
        BrainAction::AddProject(args) => {
            let result = brain::add_project(paths, &args.name, args.repo.as_deref(), args.force)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                print!("{}", brain::format_add_project_result(&result));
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

fn handle_overlap(paths: &Paths, args: OverlapArgs) -> Result<()> {
    let hc = HcClient::new(args.hc_bin.clone());
    let found = overlap::overlap(paths, &hc, &args)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&found)?);
    } else {
        print!("{}", overlap::format_overlap(&found, args.repo.as_deref()));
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
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        print!("{}", lifecycle::format_close_summary(&result));
    }
    Ok(())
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

fn handle_design(paths: &Paths, hc_bin: String, action: DesignAction) -> Result<ExitCode> {
    let hc = HcClient::new(hc_bin);
    match action {
        DesignAction::New {
            id,
            project,
            brief,
            json,
        } => {
            let design = design::new_design(paths, &hc, &id, &project, &brief)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&design)?);
            } else {
                println!(
                    "Created design '{}' for project '{}' at {}",
                    design.id,
                    design.project,
                    paths.design_dir(&design.id)?.display()
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        DesignAction::Assign { id, run, json } => {
            let design = design::assign_design(paths, &hc, &id, &run)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&design)?);
            } else {
                println!("Assigned designer '{}' to design '{}'", run, design.id);
            }
            Ok(ExitCode::SUCCESS)
        }
        DesignAction::Ls { all, json } => {
            let list = design::list_designs(paths, all)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                print!("{}", design::format_designs_table(&list, all));
            }
            Ok(ExitCode::SUCCESS)
        }
        DesignAction::Show { id, json } => {
            let shown = design::show_design(paths, &id)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&shown)?);
            } else {
                print!("{}", design::format_design_show(&shown));
            }
            Ok(ExitCode::SUCCESS)
        }
        DesignAction::Checkout { id, dir } => {
            let result = design::checkout_design(paths, &hc, &id, &dir)?;
            println!(
                "Checked out {} artboard(s) of design '{}' to {}",
                result.artboards,
                result.id,
                result.dir.display()
            );
            Ok(ExitCode::SUCCESS)
        }
        DesignAction::Capture {
            id,
            dir,
            file,
            scroll,
            screen,
        } => {
            // An agent may run this without asking with any last argument, so only the options of
            // the scroll may follow: `--hc-bin` would name the program that says who is calling
            let mut after = std::env::args_os()
                .skip_while(|a| a != "design")
                .skip_while(|a| a != "capture");
            let other = after.any(|a| {
                let a = a.to_string_lossy();
                let name = a.split_once('=').map_or(&*a, |(name, _)| name);
                a.starts_with('-') && !matches!(name, "--scroll" | "--screen")
            });
            if other {
                anyhow::bail!(
                    "`design capture` takes no options after its arguments but those of the scroll: `vesapa-galaxy design capture <id> <dir> <file> [--scroll 0,50,100 [--screen 900]]`"
                );
            }
            if scroll.len() > 11 {
                anyhow::bail!("`design capture --scroll` takes at most 11 points");
            }
            let scroll = (!scroll.is_empty()).then_some(design::Scroll {
                points: &scroll,
                screen,
            });
            for picture in design::capture_design(paths, &hc, &id, &dir, &file, scroll)? {
                println!("Captured {}", picture.display());
            }
            Ok(ExitCode::SUCCESS)
        }
        DesignAction::Publish { id, dir, json } => {
            let result = design::publish_design(paths, &hc, &id, &dir)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else if result.changed.is_empty() && result.added.is_empty() {
                println!("No changes to publish for design '{}'", result.id);
            } else {
                print!("{}", design::format_publish_result(&result));
            }
            Ok(ExitCode::SUCCESS)
        }
        DesignAction::Change {
            id,
            files,
            add,
            json,
        } => {
            let design = design::change_design(paths, &hc, &id, &files, add)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&design)?);
            } else {
                print!("{}", design::format_change_result(&design, &files, add));
            }
            Ok(ExitCode::SUCCESS)
        }
        DesignAction::Undo { id, file, json } => {
            let design = design::undo_design(paths, &hc, &id, &file)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&design)?);
            } else {
                println!(
                    "Restored previous version of '{}' in design '{}'",
                    file, design.id
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        DesignAction::Choose {
            id,
            file,
            none,
            json,
        } => {
            let target = if none { None } else { file.as_deref() };
            let entry = design::choose_design(paths, &hc, &id, target)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entry)?);
            } else if let Some(chosen) = entry.file.as_deref() {
                println!(
                    "Chose '{}' for design '{}' (answer #{})",
                    chosen, id, entry.n
                );
            } else {
                println!("Cleared choice for design '{}' (answer #{})", id, entry.n);
            }
            Ok(ExitCode::SUCCESS)
        }
        DesignAction::Wait { ids, timeout, json } => {
            // The answers count as read only if this succeeds, so no `print!`, which panics.
            let answered = design::wait_designs(paths, &hc, &ids, timeout, |batches| {
                let text = if json {
                    serde_json::to_string_pretty(batches)? + "\n"
                } else {
                    design::format_wait_batches(batches)
                };
                let mut out = std::io::stdout().lock();
                out.write_all(text.as_bytes())
                    .and_then(|()| out.flush())
                    .context("failed to print the answers, so they stay unread")
            })?;
            Ok(if answered {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(3)
            })
        }
        DesignAction::Done { id, json } => {
            let design = design::done_design(paths, &hc, &id)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&design)?);
            } else {
                println!("Marked design '{}' as done", design.id);
            }
            Ok(ExitCode::SUCCESS)
        }
        DesignAction::Open { id, json } => {
            let design = design::open_design(paths, &hc, &id)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&design)?);
            } else {
                println!("Reopened design '{}'", design.id);
            }
            Ok(ExitCode::SUCCESS)
        }
    }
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
