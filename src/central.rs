use crate::brain::{self, BrainStatus};
use crate::hc::{env_timeout_ms, output_with_deadline};
use crate::notes;
use crate::paths::Paths;
use anyhow::{Context, Result, bail};
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

/// What `herdr-app do` prints when no window is open on this machine, for example when the user is
/// connected from the `herdr-app` of another one. Nothing was launched in that case.
const NO_HERDR_WINDOW: &str = "no Herdr window at";

/// Deadline for `herdr-app do tab.new`, which talks to the local window over IPC and answers at
/// once. Keeps `central` from hanging if the window is frozen.
const HERDR_APP_TIMEOUT: Duration = Duration::from_secs(10);
const HERDR_APP_TIMEOUT_ENV: &str = "VESAPA_GALAXY_HERDR_APP_TIMEOUT_MS";

#[derive(Debug, Clone, Args)]
pub struct CentralArgs {
    /// Launch `claude` directly in the current terminal instead of opening a `herdr-app` tab
    #[arg(long)]
    pub here: bool,

    /// Automatically run `brain init` if `ORCHESTRATOR.md` does not exist yet
    #[arg(long)]
    pub init: bool,

    /// Override `config.toml` `[central].model`
    #[arg(long)]
    pub model: Option<String>,

    /// Override `config.toml` `[central].effort`
    #[arg(long)]
    pub effort: Option<String>,

    /// Override `config.toml` `[central].autocompact`
    #[arg(long)]
    pub autocompact: Option<String>,

    /// Override tab and Claude session display name (default from config: "Central")
    #[arg(long)]
    pub name: Option<String>,

    /// Optional `herdr-app` space id or name for `tab.new`
    #[arg(long, conflicts_with = "here")]
    pub space: Option<String>,

    /// Optional Claude session id or name to pass `--resume <session>`
    #[arg(long)]
    pub resume: Option<String>,

    /// Path or command name for Claude Code (`claude`) binary
    #[arg(long, env = "VESAPA_GALAXY_CLAUDE_BIN", default_value = "claude")]
    pub claude_bin: String,

    /// Path or command name for `herdr-app` binary
    #[arg(long, env = "VESAPA_GALAXY_HERDR_APP_BIN", default_value = "herdr-app")]
    pub herdr_app_bin: String,

    /// Print resolved launch plan without executing or writing files
    #[arg(long)]
    pub dry_run: bool,

    /// Machine-readable JSON output (for `--dry-run` or `herdr-app` launch)
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CentralLaunchPlan {
    pub mode: String,
    pub cwd: PathBuf,
    pub argv: Vec<String>,
    pub herdr_payload: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CentralLaunchResult {
    #[serde(flatten)]
    pub plan: CentralLaunchPlan,
    pub dry_run: bool,
    pub launched: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub herdr_output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

/// Resolves and launches (or dry-runs) the Central Claude Code orchestrator.
pub fn run_central(paths: &Paths, args: &CentralArgs) -> Result<CentralLaunchResult> {
    if args.here && args.space.is_some() {
        bail!("--space cannot be used with --here");
    }
    if args.here && args.json && !args.dry_run {
        bail!("--json cannot be used with --here unless --dry-run is also set");
    }

    let cli_model = validate_optional_non_empty("--model", &args.model)?;
    let cli_effort = validate_optional_non_empty("--effort", &args.effort)?;
    if let Some(ref eff) = cli_effort {
        brain::validate_effort_level("--effort", eff)?;
    }
    let cli_autocompact = validate_optional_non_empty("--autocompact", &args.autocompact)?;
    let cli_name = validate_optional_non_empty("--name", &args.name)?;
    let cli_resume = validate_optional_non_empty("--resume", &args.resume)?;
    let cli_space = validate_optional_non_empty("--space", &args.space)?;

    let ready = ensure_orchestrator_ready(paths, args.init, args.dry_run)?;

    let config = brain::load_config(paths)?;
    let mut brain_status = brain::brain_status(paths)?;

    let orchestrator_path = paths.orchestrator_md();
    let orchestrator_md = match ready {
        OrchestratorReady::OnDisk => fs::read_to_string(&orchestrator_path).with_context(|| {
            format!(
                "failed to read ORCHESTRATOR.md at {}",
                orchestrator_path.display()
            )
        })?,
        OrchestratorReady::WouldInit => {
            let orchestrator_est_tokens = brain::estimate_tokens(brain::DEFAULT_ORCHESTRATOR_MD);
            brain_status.has_orchestrator_md = true;
            brain_status.orchestrator_bytes = brain::DEFAULT_ORCHESTRATOR_MD.len() as u64;
            brain_status.orchestrator_est_tokens = orchestrator_est_tokens;
            brain_status.total_est_tokens += orchestrator_est_tokens;
            brain::DEFAULT_ORCHESTRATOR_MD.to_string()
        }
    };

    let system_prompt = render_central_system_prompt(paths, &orchestrator_md, &brain_status);

    let claude_bin = resolve_bin(&args.claude_bin, "claude");
    let herdr_app_bin = resolve_bin(&args.herdr_app_bin, "herdr-app");

    let model = cli_model
        .or_else(|| non_empty_trimmed(Some(config.central.model.as_str())))
        .unwrap_or_else(|| "opus".to_string());
    let effort = cli_effort.or_else(|| non_empty_trimmed(config.central.effort.as_deref()));
    let autocompact =
        cli_autocompact.or_else(|| non_empty_trimmed(config.central.autocompact.as_deref()));
    let name = cli_name
        .or_else(|| non_empty_trimmed(Some(config.central.name.as_str())))
        .unwrap_or_else(|| "Central".to_string());
    let resume = cli_resume;
    let space = cli_space;

    let config_dir_str = paths.config_dir.to_string_lossy().into_owned();
    let mut argv = vec![
        claude_bin.to_string(),
        "--model".to_string(),
        model,
        "--name".to_string(),
        name.clone(),
        "--add-dir".to_string(),
        config_dir_str.clone(),
        "--append-system-prompt".to_string(),
        system_prompt,
    ];

    if let Some(eff) = effort {
        argv.push("--effort".to_string());
        argv.push(eff);
    }
    if let Some(ac) = autocompact {
        argv.push("--autocompact".to_string());
        argv.push(ac);
    }
    if let Some(res) = resume {
        argv.push("--resume".to_string());
        argv.push(res);
    }

    let mode = if args.here {
        "here".to_string()
    } else {
        "herdr-app".to_string()
    };

    let herdr_payload = if args.here {
        None
    } else {
        let mut payload = json!({
            "name": name,
            "folder": config_dir_str,
            "argv": argv,
            "focus": true,
        });
        if let Some(sp) = space {
            payload["space"] = Value::String(sp);
        }
        Some(payload)
    };

    let plan = CentralLaunchPlan {
        mode,
        cwd: paths.config_dir.clone(),
        argv,
        herdr_payload,
    };

    if args.dry_run {
        if matches!(ready, OrchestratorReady::WouldInit) {
            eprintln!(
                "Dry run: --init would create the brain at {}.",
                paths.config_dir.display()
            );
        }
        return Ok(CentralLaunchResult {
            plan,
            dry_run: true,
            launched: false,
            herdr_output: None,
            exit_code: None,
        });
    }

    // Whatever was edited by hand since the last time
    notes::save_or_warn(paths, "Before starting Central");

    if args.here {
        return launch_here(claude_bin, plan);
    }

    let payload = plan
        .herdr_payload
        .as_ref()
        .expect("herdr_payload present in herdr-app mode");
    let payload_str =
        serde_json::to_string(payload).context("failed to serialize herdr-app tab.new payload")?;

    let mut cmd = Command::new(herdr_app_bin);
    cmd.args(["do", "tab.new", &payload_str]);
    let timeout = env_timeout_ms(HERDR_APP_TIMEOUT_ENV, HERDR_APP_TIMEOUT);
    let output = output_with_deadline(cmd, timeout)
        .map_err(|err| {
            anyhow::anyhow!(
                "failed to execute `{herdr_app_bin}` do tab.new: {err} (is herdr-app running? Use `--here` to launch Claude directly in the current terminal)"
            )
        })?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "`{herdr_app_bin} do tab.new` did not answer within {} ms — try `--here` to launch Claude directly in the current terminal",
                timeout.as_millis()
            )
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        let can_run_here = args.space.is_none()
            && !args.json
            && io::stdin().is_terminal()
            && io::stdout().is_terminal();
        if can_run_here && detail.contains(NO_HERDR_WINDOW) {
            eprintln!("No herdr-app window on this machine: starting Central in this terminal.");
            return launch_here(
                claude_bin,
                CentralLaunchPlan {
                    mode: "here".to_string(),
                    herdr_payload: None,
                    ..plan
                },
            );
        }
        bail!(
            "`{herdr_app_bin} do tab.new` failed ({}): {detail} — try `--here` to launch Claude directly in the current terminal",
            output.status
        );
    }

    let herdr_stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok(CentralLaunchResult {
        plan,
        dry_run: false,
        launched: true,
        herdr_output: (!herdr_stdout.is_empty()).then_some(herdr_stdout),
        exit_code: None,
    })
}

/// Runs Claude Code interactively in the current terminal and waits for it to end (no time limit:
/// it is the user's interactive session).
fn launch_here(claude_bin: &str, plan: CentralLaunchPlan) -> Result<CentralLaunchResult> {
    let status = Command::new(claude_bin)
        .args(&plan.argv[1..])
        .current_dir(&plan.cwd)
        .status()
        .with_context(|| format!("failed to execute `{claude_bin}` in {}", plan.cwd.display()))?;

    let exit_code = match status.code() {
        Some(code) => code,
        None => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                match status.signal() {
                    Some(sig) => 128 + sig,
                    None => bail!("`{claude_bin}` terminated by signal"),
                }
            }
            #[cfg(not(unix))]
            {
                bail!("`{claude_bin}` terminated by signal");
            }
        }
    };

    Ok(CentralLaunchResult {
        plan,
        dry_run: false,
        launched: true,
        herdr_output: None,
        exit_code: Some(exit_code),
    })
}

pub fn format_central_result(res: &CentralLaunchResult) -> String {
    let mut out = String::new();
    if res.dry_run {
        let _ = writeln!(out, "Central launch plan (dry-run):");
    } else {
        let _ = writeln!(out, "Launched Central:");
    }
    let _ = writeln!(out, "  mode: {}", res.plan.mode);
    let _ = writeln!(out, "  cwd:  {}", res.plan.cwd.display());
    let _ = writeln!(out, "  argv: {:?}", res.plan.argv);
    if let Some(payload) = res.plan.herdr_payload.as_ref() {
        let _ = writeln!(
            out,
            "  herdr_payload: {}",
            serde_json::to_string(payload).unwrap_or_default()
        );
    }
    if let Some(ref output) = res.herdr_output {
        let _ = writeln!(out, "  herdr_output: {output}");
    }
    out
}

enum OrchestratorReady {
    OnDisk,
    WouldInit,
}

fn ensure_orchestrator_ready(
    paths: &Paths,
    auto_init: bool,
    dry_run: bool,
) -> Result<OrchestratorReady> {
    match fs::symlink_metadata(&paths.config_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked config directory: {}",
                    paths.config_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "config path exists and is not a directory: {}",
                    paths.config_dir.display()
                );
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect config directory {}",
                    paths.config_dir.display()
                )
            });
        }
    }

    let orchestrator_path = paths.orchestrator_md();
    match fs::symlink_metadata(&orchestrator_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to read symlinked ORCHESTRATOR.md: {}",
                    orchestrator_path.display()
                );
            }
            if !meta.is_file() {
                bail!(
                    "ORCHESTRATOR.md path exists and is not a regular file: {}",
                    orchestrator_path.display()
                );
            }
            Ok(OrchestratorReady::OnDisk)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if auto_init {
                if dry_run {
                    brain::check_init_targets(paths)?;
                    Ok(OrchestratorReady::WouldInit)
                } else {
                    brain::init_brain(paths, false)?;
                    Ok(OrchestratorReady::OnDisk)
                }
            } else {
                bail!(
                    "Central brain is not initialized: missing {}. Run `vesapa-galaxy brain init` or pass `--init`.",
                    orchestrator_path.display()
                )
            }
        }
        Err(err) => Err(err).with_context(|| {
            format!(
                "failed to inspect ORCHESTRATOR.md at {}",
                orchestrator_path.display()
            )
        }),
    }
}

fn render_central_system_prompt(
    paths: &Paths,
    orchestrator_md: &str,
    status: &BrainStatus,
) -> String {
    let mut out = String::new();
    out.push_str(orchestrator_md.trim_end());
    let _ = writeln!(out);
    let _ = writeln!(out);
    let _ = writeln!(out, "## Brain Index");
    let _ = writeln!(out);
    let _ = writeln!(out, "- Brain directory: `{}`", paths.config_dir.display());
    let _ = writeln!(
        out,
        "- Estimated core prompt-cache footprint: ~{} tokens",
        status.total_est_tokens
    );

    let projects_dir = paths.projects_dir();
    if status.projects.is_empty() {
        let _ = writeln!(
            out,
            "- Projects: none yet (run `vesapa-galaxy brain add-project <name>` to scaffold project docs)."
        );
    } else {
        let _ = writeln!(
            out,
            "- Read relevant `projects/*.md` files once to warm your 1h prompt cache:"
        );
        for p in &status.projects {
            let main_path = projects_dir.join(format!("{}.md", p.name));
            let learning_word = if p.learnings_entries == 1 {
                "learning"
            } else {
                "learnings"
            };
            let open_word = if p.open_items == 1 { "item" } else { "items" };
            if p.has_main_md {
                let _ = writeln!(
                    out,
                    "  - `{}`: `{}` (~{} tokens, {} pending {}, {} open {})",
                    p.name,
                    main_path.display(),
                    p.main_est_tokens,
                    p.learnings_entries,
                    learning_word,
                    p.open_items,
                    open_word
                );
            } else {
                let _ = writeln!(
                    out,
                    "  - `{}`: (no `{}` yet; {} pending {}, {} open {})",
                    p.name,
                    main_path.display(),
                    p.learnings_entries,
                    learning_word,
                    p.open_items,
                    open_word
                );
            }
        }
    }

    out
}

fn validate_optional_non_empty(flag_name: &str, value: &Option<String>) -> Result<Option<String>> {
    match value.as_deref() {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                bail!("{flag_name} cannot be empty or whitespace-only");
            }
            Ok(Some(trimmed.to_string()))
        }
    }
}

fn non_empty_trimmed(val: Option<&str>) -> Option<String> {
    val.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn resolve_bin<'a>(bin: &'a str, default: &'a str) -> &'a str {
    let trimmed = bin.trim();
    if trimmed.is_empty() { default } else { trimmed }
}
