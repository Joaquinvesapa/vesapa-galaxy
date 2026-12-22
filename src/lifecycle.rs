use crate::guard::{
    self, Access, RunLock, RunTree, Tie, check_access, get_terminal, load_run_meta, open_no_follow,
    run_terminal, set_aside_command,
};
use crate::hc::{HcClient, HcTerminalDetail, HcTerminalStatus, HcTerminalSummary, is_not_found};
use crate::paths::{Paths, validate_slug};
use crate::review;
use crate::spawn::{RoleKind, RunMeta, create_dir, utc_now_rfc3339, write_file_atomic_0600};
use crate::worktree::{self, WorktreeEntry, quote};
use anyhow::{Context, Result, bail};
use clap::Args;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const TMP_MAX_TEXT_BYTES: u64 = 64 * 1024;
const HC_RM_MAX_ATTEMPTS: usize = 6;
const HC_RM_RETRY_BASE_MS: u64 = 50;

#[derive(Debug, Clone, Args)]
pub struct LsArgs {
    /// Include finished `hc` terminals and runs on disk whose `hc` terminal is gone
    #[arg(long)]
    pub all: bool,

    /// Output JSON array
    #[arg(long)]
    pub json: bool,

    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,
}

#[derive(Debug, Clone, Args)]
pub struct StatusArgs {
    /// Child task slug
    pub slug: String,

    /// Output structured JSON
    #[arg(long)]
    pub json: bool,

    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,
}

#[derive(Debug, Clone, Args)]
pub struct ReadArgs {
    /// Child task slug
    pub slug: String,

    /// Read `runs/<slug>/report.md`
    #[arg(long, conflicts_with_all = ["learnings", "screen"])]
    pub report: bool,

    /// Read `runs/<slug>/learnings.md`
    #[arg(long, conflicts_with_all = ["report", "screen"])]
    pub learnings: bool,

    /// Read live terminal screen via `hc read`
    #[arg(long, conflicts_with_all = ["report", "learnings"])]
    pub screen: bool,

    /// Number of lines to read from the live terminal screen (`--screen` or fallback)
    #[arg(long, default_value_t = 100)]
    pub lines: usize,

    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,
}

#[derive(Debug, Clone, Args)]
pub struct SendArgs {
    /// Child task slug
    pub slug: String,

    /// Message text to send to the child terminal
    #[arg(allow_hyphen_values = true)]
    pub message: String,

    /// Pass `--force` to `hc send`
    #[arg(long)]
    pub force: bool,

    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,
}

#[derive(Debug, Clone, Args)]
pub struct CloseArgs {
    /// Child task slug
    pub slug: String,

    /// Keep the Git worktree on disk (skips worktree removal, dirty check, and nested worktree/.orq/ checks; open child runs still block)
    #[arg(long, conflicts_with = "delete_branch")]
    pub keep_worktree: bool,

    /// Delete the `orq/<slug>` Git branch after removing the worktree
    #[arg(long)]
    pub delete_branch: bool,

    /// Discard this run's own uncommitted changes and commits that no branch has (and force-delete branch with `--delete-branch`); never overrides open child runs, worktrees of other runs or nested worktrees
    #[arg(long)]
    pub force: bool,

    /// Output structured JSON
    #[arg(long)]
    pub json: bool,

    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunListEntry {
    pub slug: String,
    pub hc_address: Option<String>,
    pub runtime: Option<String>,
    pub account: Option<String>,
    pub role: Option<String>,
    pub repo_name: Option<String>,
    pub branch: Option<String>,
    pub worktree: Option<PathBuf>,
    pub hc_state: String,
    pub hc_status: Option<String>,
    pub has_report: bool,
    pub has_learnings: bool,
    pub closed_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HcStatusInfo {
    pub address: String,
    pub name: String,
    pub state: Option<String>,
    pub status: Option<HcTerminalStatus>,
    pub turn: Option<u64>,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitWorktreeStatus {
    pub dirty: bool,
    pub changed_files: usize,
    pub branch: String,
    pub head_commit: String,
    pub commits_ahead: Option<usize>,
    pub recent_commits: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactStatus {
    pub path: PathBuf,
    pub exists: bool,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunStatus {
    pub slug: String,
    pub run_dir: PathBuf,
    pub worktree: Option<PathBuf>,
    pub worktree_exists: bool,
    pub meta: Option<RunMeta>,
    pub hc: Option<HcStatusInfo>,
    pub git: Option<GitWorktreeStatus>,
    pub report: ArtifactStatus,
    pub learnings: ArtifactStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloseResult {
    pub slug: String,
    pub closed_at: String,
    /// The run was closed before and there was nothing left to do.
    pub already_closed: bool,
    pub learnings_captured: bool,
    pub learnings_target: Option<PathBuf>,
    pub pruned_files: usize,
    pub kept_files: usize,
    /// Checkouts and bare repositories in `tmp/`, left whole.
    pub kept_repositories: Vec<PathBuf>,
    pub hc_killed: bool,
    pub hc_removed: bool,
    /// What a verifier of a task left: `given`, `fail`, `void: ...` or `none: ...`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    pub worktree_removed: bool,
    pub worktree_kept: bool,
    pub branch: String,
    pub branch_deleted: bool,
}

/// Lists `vesapa-galaxy` child runs from `hc ls --label galaxy=1` (and disk runs when `all` is true).
pub fn list_runs(paths: &Paths, hc: &HcClient, all: bool) -> Result<Vec<RunListEntry>> {
    let terminals = hc.ls(all, &[("galaxy", "1")])?;
    let mut by_slug: BTreeMap<String, RunListEntry> = BTreeMap::new();

    for term in terminals {
        let slug = if !term.name.trim().is_empty() {
            term.name.clone()
        } else {
            term.address.clone()
        };

        let valid_run_dir = validate_slug(&slug)
            .ok()
            .and_then(|()| paths.run_dir(&slug).ok());

        let meta = match valid_run_dir.as_deref() {
            Some(dir) => load_run_meta(paths, dir).ok().flatten(),
            None => None,
        };

        let detail = if meta.is_none() {
            get_terminal(hc, &term.address).ok().flatten()
        } else {
            None
        };

        let (runtime, account, role, repo_name, branch, worktree, closed_at, report_p, learnings_p) =
            if let Some(m) = meta {
                (
                    Some(m.runtime.as_str().to_string()),
                    m.account,
                    Some(m.role.as_str().to_string()),
                    Some(m.repo_name),
                    Some(m.branch),
                    Some(m.worktree),
                    m.closed_at,
                    Some(m.report_file),
                    Some(m.learnings_file),
                )
            } else {
                let labels = detail.as_ref().map(|d| &d.labels);
                let runtime = labels
                    .and_then(|l| l.get("runtime"))
                    .cloned()
                    .or_else(|| term.agent.clone());
                let account = labels
                    .and_then(|l| l.get("account"))
                    .filter(|a| !a.is_empty() && a.as_str() != "none")
                    .cloned();
                let role = labels.and_then(|l| l.get("role")).cloned();
                let repo_name = labels.and_then(|l| l.get("repo")).cloned();
                let branch = labels.and_then(|l| l.get("branch")).cloned();
                let worktree = labels
                    .and_then(|l| l.get("worktree"))
                    .map(PathBuf::from)
                    .or_else(|| {
                        detail
                            .as_ref()
                            .and_then(|d| d.cwd.as_deref())
                            .or(term.cwd.as_deref())
                            .map(PathBuf::from)
                    });
                let report_p = valid_run_dir.as_ref().map(|d| d.join("report.md"));
                let learnings_p = valid_run_dir.as_ref().map(|d| d.join("learnings.md"));
                (
                    runtime,
                    account,
                    role,
                    repo_name,
                    branch,
                    worktree,
                    None,
                    report_p,
                    learnings_p,
                )
            };

        let hc_state = term.state.clone().unwrap_or_else(|| "unknown".to_string());
        let hc_status = term.status.clone().or_else(|| {
            detail
                .as_ref()
                .and_then(|d| d.status.as_ref())
                .and_then(|s| s.state.clone())
        });

        let entry = RunListEntry {
            slug: slug.clone(),
            hc_address: Some(term.address),
            runtime,
            account,
            role,
            repo_name,
            branch,
            worktree,
            hc_state,
            hc_status,
            has_report: report_p.as_deref().is_some_and(file_is_non_empty),
            has_learnings: learnings_p.as_deref().is_some_and(file_is_non_empty),
            closed_at,
        };

        by_slug.entry(slug).or_insert(entry);
    }

    if all {
        append_disk_runs(paths, &mut by_slug)?;
    }

    Ok(by_slug.into_values().collect())
}

fn append_disk_runs(paths: &Paths, by_slug: &mut BTreeMap<String, RunListEntry>) -> Result<()> {
    let runs_dir = paths.runs_dir();
    match fs::symlink_metadata(&runs_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to read symlinked runs directory: {}",
                    runs_dir.display()
                );
            }
            if !meta.is_dir() {
                return Ok(());
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(err).with_context(|| {
                format!("failed to inspect runs directory {}", runs_dir.display())
            });
        }
    }

    let entries = fs::read_dir(&runs_dir)
        .with_context(|| format!("failed to read runs directory {}", runs_dir.display()))?;

    for entry in entries {
        let entry = entry.with_context(|| {
            format!(
                "failed to read entry in runs directory {}",
                runs_dir.display()
            )
        })?;
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let Some(dir_slug) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if validate_slug(&dir_slug).is_err() {
            continue;
        }
        if by_slug.contains_key(&dir_slug) {
            continue;
        }
        let Some(run_meta) = load_run_meta(paths, &path).ok().flatten() else {
            continue;
        };

        by_slug.insert(
            dir_slug.clone(),
            RunListEntry {
                slug: dir_slug,
                hc_address: Some(run_meta.hc_address),
                runtime: Some(run_meta.runtime.as_str().to_string()),
                account: run_meta.account,
                role: Some(run_meta.role.as_str().to_string()),
                repo_name: Some(run_meta.repo_name),
                branch: Some(run_meta.branch),
                worktree: Some(run_meta.worktree),
                hc_state: "gone".to_string(),
                hc_status: None,
                has_report: file_is_non_empty(&run_meta.report_file),
                has_learnings: file_is_non_empty(&run_meta.learnings_file),
                closed_at: run_meta.closed_at,
            },
        );
    }

    Ok(())
}

pub fn format_runs_table(entries: &[RunListEntry]) -> String {
    let headers = [
        "SLUG",
        "RUNTIME",
        "ACCOUNT",
        "ROLE",
        "STATE",
        "STATUS",
        "BRANCH",
        "REPORT",
        "LEARNINGS",
    ];

    let rows: Vec<[String; 9]> = entries
        .iter()
        .map(|e| {
            let status = e
                .hc_status
                .as_deref()
                .or_else(|| e.closed_at.as_ref().map(|_| "closed"))
                .unwrap_or("-");
            [
                e.slug.clone(),
                e.runtime.clone().unwrap_or_else(|| "-".to_string()),
                e.account.clone().unwrap_or_else(|| "-".to_string()),
                e.role.clone().unwrap_or_else(|| "-".to_string()),
                e.hc_state.clone(),
                status.to_string(),
                e.branch.clone().unwrap_or_else(|| "-".to_string()),
                if e.has_report { "yes" } else { "no" }.to_string(),
                if e.has_learnings { "yes" } else { "no" }.to_string(),
            ]
        })
        .collect();

    let mut widths = headers.map(str::len);
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            if cell.len() > widths[i] {
                widths[i] = cell.len();
            }
        }
    }

    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {:<w4$}  {:<w5$}  {:<w6$}  {:<w7$}  {}",
        headers[0],
        headers[1],
        headers[2],
        headers[3],
        headers[4],
        headers[5],
        headers[6],
        headers[7],
        headers[8],
        w0 = widths[0],
        w1 = widths[1],
        w2 = widths[2],
        w3 = widths[3],
        w4 = widths[4],
        w5 = widths[5],
        w6 = widths[6],
        w7 = widths[7],
    );

    for row in &rows {
        let _ = writeln!(
            out,
            "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {:<w4$}  {:<w5$}  {:<w6$}  {:<w7$}  {}",
            row[0],
            row[1],
            row[2],
            row[3],
            row[4],
            row[5],
            row[6],
            row[7],
            row[8],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
            w4 = widths[4],
            w5 = widths[5],
            w6 = widths[6],
            w7 = widths[7],
        );
    }

    out
}

/// Inspects status of a child run combining `meta.json`, live `hc get`, Git worktree state,
/// and report/learnings artifact metadata.
pub fn status_run(paths: &Paths, hc: &HcClient, slug: &str) -> Result<RunStatus> {
    check_access(paths, hc, slug, "inspect", Access::Look)?;
    let run_dir = paths.run_dir(slug)?;
    let meta = load_run_meta(paths, &run_dir)?;
    let hc_detail = run_terminal(hc, slug)?;

    let worktree = meta
        .as_ref()
        .map(|m| m.worktree.clone())
        .or_else(|| worktree_from_hc(hc_detail.as_ref()));
    let worktree_exists = worktree.as_deref().is_some_and(Path::is_dir);

    let git = if let Some(wt) = worktree.as_deref()
        && worktree_exists
    {
        inspect_git_worktree(wt)
    } else {
        None
    };

    let report_path = meta
        .as_ref()
        .map(|m| m.report_file.clone())
        .unwrap_or_else(|| run_dir.join("report.md"));
    let learnings_path = meta
        .as_ref()
        .map(|m| m.learnings_file.clone())
        .unwrap_or_else(|| run_dir.join("learnings.md"));

    let hc_info = hc_detail.map(|d| HcStatusInfo {
        address: d.address,
        name: d.name,
        state: d.state,
        status: d.status,
        turn: d.turn,
        exit_code: d.exit_code,
    });

    Ok(RunStatus {
        slug: slug.to_string(),
        run_dir,
        worktree,
        worktree_exists,
        meta,
        hc: hc_info,
        git,
        report: inspect_artifact(&report_path),
        learnings: inspect_artifact(&learnings_path),
    })
}

pub fn format_status_summary(status: &RunStatus) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Run '{}'", status.slug);

    if let Some(meta) = status.meta.as_ref() {
        let _ = writeln!(
            out,
            "  runtime/role: {}/{}",
            meta.runtime.as_str(),
            meta.role.as_str()
        );
        if let Some(acct) = meta.account.as_deref() {
            let _ = writeln!(out, "  account:      {acct}");
        }
        let _ = writeln!(
            out,
            "  repo:         {} ({})",
            meta.repo_name,
            meta.repo_root.display()
        );
        let _ = writeln!(out, "  branch:       {}", meta.branch);
        let _ = writeln!(out, "  created_at:   {}", meta.created_at);
        if let Some(closed_at) = meta.closed_at.as_deref() {
            let _ = writeln!(out, "  closed_at:    {closed_at}");
        }
    }

    match status.hc.as_ref() {
        Some(hc) => {
            let state = hc.state.as_deref().unwrap_or("unknown");
            let app_state = hc
                .status
                .as_ref()
                .and_then(|s| s.state.as_deref())
                .unwrap_or("-");
            let turn = hc
                .turn
                .map(|t| t.to_string())
                .unwrap_or_else(|| "-".to_string());
            let _ = writeln!(
                out,
                "  hc:           {} (state={state}, status={app_state}, turn={turn})",
                hc.address
            );
        }
        None => {
            let _ = writeln!(out, "  hc:           gone");
        }
    }

    match (status.worktree.as_deref(), status.git.as_ref()) {
        (Some(wt), Some(git)) => {
            let dirty_label = if git.dirty {
                format!("dirty ({} changed)", git.changed_files)
            } else {
                "clean".to_string()
            };
            let ahead_label = match git.commits_ahead {
                Some(n) => format!(", {n} ahead"),
                None => String::new(),
            };
            let _ = writeln!(out, "  worktree:     {}", wt.display());
            let _ = writeln!(
                out,
                "  git:          {} @ {} ({dirty_label}{ahead_label})",
                git.branch, git.head_commit
            );
        }
        (Some(wt), None) => {
            let suffix = if status.worktree_exists {
                "present (not a git worktree)"
            } else {
                "missing"
            };
            let _ = writeln!(out, "  worktree:     {} ({suffix})", wt.display());
        }
        (None, _) => {
            let _ = writeln!(out, "  worktree:     -");
        }
    }

    let _ = writeln!(out, "  run_dir:      {}", status.run_dir.display());
    let _ = writeln!(
        out,
        "  report.md:    {} ({} bytes) — {}",
        if status.report.exists {
            "present"
        } else {
            "missing"
        },
        status.report.bytes,
        status.report.path.display()
    );
    let _ = writeln!(
        out,
        "  learnings.md: {} ({} bytes) — {}",
        if status.learnings.exists {
            "present"
        } else {
            "missing"
        },
        status.learnings.bytes,
        status.learnings.path.display()
    );

    out
}

/// Reads a child's `report.md`, `learnings.md`, or live `hc read` screen.
pub fn read_run(paths: &Paths, hc: &HcClient, args: &ReadArgs) -> Result<String> {
    validate_slug(&args.slug)?;
    if args.lines == 0 {
        bail!("--lines must be at least 1");
    }

    check_access(paths, hc, &args.slug, "read", Access::Look)?;
    let run_dir = paths.run_dir(&args.slug)?;

    let report_path = run_dir.join("report.md");
    let learnings_path = run_dir.join("learnings.md");

    if args.report {
        return read_regular_file(&report_path, "report");
    }
    if args.learnings {
        return read_regular_file(&learnings_path, "learnings");
    }
    if args.screen {
        return hc.read(&terminal_address(hc, &args.slug)?, args.lines);
    }

    // Default: print report.md if present and non-empty; otherwise fall back to hc read
    if let Ok(meta) = fs::symlink_metadata(&report_path)
        && meta.file_type().is_file()
    {
        let content = fs::read_to_string(&report_path)
            .with_context(|| format!("failed to read report file {}", report_path.display()))?;
        if !content.trim().is_empty() {
            return Ok(content);
        }
    }

    hc.read(&terminal_address(hc, &args.slug)?, args.lines)
}

fn terminal_address(hc: &HcClient, slug: &str) -> Result<String> {
    run_terminal(hc, slug)?
        .map(|t| t.address)
        .with_context(|| format!("run '{slug}' has no terminal in hc anymore"))
}

/// Sends a follow-up message to a child terminal via `hc send`.
pub fn send_message(paths: &Paths, hc: &HcClient, args: &SendArgs) -> Result<()> {
    validate_slug(&args.slug)?;
    if args.message.trim().is_empty() {
        bail!("message cannot be empty");
    }
    check_access(paths, hc, &args.slug, "send to", Access::Act)?;
    hc.send(
        &terminal_address(hc, &args.slug)?,
        &args.message,
        args.force,
    )
}

/// Safety-critical child lifecycle cleanup:
/// 1. Check the caller, take the run's lock (no child can be spawned meanwhile), check the caller
///    again (the run may have changed hands while we waited) and load metadata.
/// 2. Open-child, other-owner & nested-checkout guards BEFORE any mutation (`--force` never skips these;
///    `--keep-worktree` skips only the worktree checks).
/// 3. Everything git would refuse later (uncommitted changes, lock, submodules, unmerged branch),
///    also BEFORE any mutation.
/// 4. Capture learnings.md -> <config_dir>/projects/<repo>.learnings.md (idempotent).
/// 5. Prune heavy/binary files from runs/<slug>/tmp/ without following symlinks, preserving tmp/.keep.
/// 6. Stop & remove hc terminal (`hc kill` + retry `hc rm`).
/// 7. Check the worktree again as in 2 and 3, since the agent was alive until 6, and stop there
///    (without `closed_at`) if anything appeared.
/// 8. Remove Git worktree (unless `--keep-worktree`) and preserve branch unless `--delete-branch`.
/// 9. Record `closed_at` in `meta.json`.
pub fn close_run(paths: &Paths, hc: &HcClient, args: &CloseArgs) -> Result<CloseResult> {
    // 1. Check the caller, lock the run and resolve metadata. The first check refuses without
    // waiting; the second one sees the run as it is once nobody else can close or respawn it.
    check_access(paths, hc, &args.slug, "close", Access::Act)?;
    let _lock = RunLock::wait_exclusive(paths, &args.slug)?;
    check_access(paths, hc, &args.slug, "close", Access::Act)?;
    let run_dir = paths.run_dir(&args.slug)?;
    let meta_file = run_dir.join("meta.json");
    let mut meta = load_run_meta(paths, &run_dir).with_context(|| {
        format!(
            "cannot close '{}' with unreadable metadata; repair it, or set it aside with `{}` to close its terminal only by what hc knows",
            args.slug,
            set_aside_command(paths, &args.slug)
        )
    })?;
    let hc_detail = run_terminal(hc, &args.slug).with_context(|| {
        format!(
            "refusing to close '{}': cannot reach `{}` to check terminal and open child runs",
            args.slug,
            hc.bin()
        )
    })?;
    if meta.is_none() && hc_detail.is_none() {
        bail!("run '{}' is gone: another command closed it", args.slug);
    }

    // Without meta.json, only the folder hc started the terminal in, which no agent can change,
    // says which worktree (and so which repository) is the run's; never a label
    let worktree = meta
        .as_ref()
        .map(|m| m.worktree.clone())
        .or_else(|| started_in(hc_detail.as_ref()));

    let repo_root = meta
        .as_ref()
        .map(|m| m.repo_root.clone())
        .or_else(|| worktree.as_deref().and_then(derive_repo_root_from_worktree));

    let repo_name = meta
        .as_ref()
        .map(|m| m.repo_name.clone())
        .or_else(|| {
            hc_detail
                .as_ref()
                .and_then(|d| d.labels.get("repo"))
                .cloned()
        })
        .or_else(|| {
            repo_root
                .as_deref()
                .and_then(|r| r.file_name())
                .and_then(|n| n.to_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "unknown".to_string());

    let branch = meta
        .as_ref()
        .map(|m| m.branch.clone())
        .or_else(|| {
            hc_detail
                .as_ref()
                .and_then(|d| d.labels.get("branch"))
                .cloned()
        })
        .unwrap_or_else(|| format!("orq/{}", args.slug));

    let runtime_str = meta
        .as_ref()
        .map(|m| m.runtime.as_str().to_string())
        .or_else(|| {
            hc_detail
                .as_ref()
                .and_then(|d| d.labels.get("runtime"))
                .cloned()
        })
        .unwrap_or_else(|| "unknown".to_string());

    let role_str = meta
        .as_ref()
        .map(|m| m.role.as_str().to_string())
        .or_else(|| {
            hc_detail
                .as_ref()
                .and_then(|d| d.labels.get("role"))
                .cloned()
        })
        .unwrap_or_else(|| "unknown".to_string());

    let learnings_file = meta
        .as_ref()
        .map(|m| m.learnings_file.clone())
        .unwrap_or_else(|| run_dir.join("learnings.md"));

    let tmp_dir = meta
        .as_ref()
        .map(|m| m.tmp_dir.clone())
        .unwrap_or_else(|| run_dir.join("tmp"));

    let worktrees_lock = RunLock::worktrees(paths)?;
    let git = GitState::load(worktree.as_deref(), repo_root.as_deref());

    // Nothing left to do: somebody (maybe the command we waited for) already closed it
    if let Some(closed_at) = meta.as_ref().and_then(|m| m.closed_at.clone())
        && hc_detail.is_none()
        && !file_is_non_empty(&learnings_file)
        && (args.keep_worktree || git.as_ref().is_ok_and(|g| g.worktree_is_gone()))
        && !(args.delete_branch
            && repo_root
                .as_deref()
                .is_some_and(|rr| git_branch_exists(rr, &branch).unwrap_or(true)))
    {
        return Ok(CloseResult {
            slug: args.slug.clone(),
            closed_at,
            already_closed: true,
            learnings_captured: false,
            learnings_target: None,
            pruned_files: 0,
            kept_files: 0,
            kept_repositories: Vec::new(),
            hc_killed: false,
            hc_removed: false,
            verdict: None,
            worktree_removed: false,
            worktree_kept: args.keep_worktree,
            branch,
            branch_deleted: false,
        });
    }

    // 2. Open-child, other-owner & nested-checkout guards BEFORE any mutation (`--force` never skips these)
    let tree = RunTree::load(paths, hc).with_context(|| {
        format!(
            "refusing to close '{}': cannot reach `{}` to verify there are no open child runs",
            args.slug,
            hc.bin()
        )
    })?;
    for (slug, reason) in &tree.broken {
        eprintln!("warning: cannot read the metadata of run '{slug}': {reason}");
    }
    let mut blockers = open_child_blockers(
        paths,
        &tree,
        &args.slug,
        meta.as_ref(),
        hc_detail.as_ref(),
        |run| {
            // A worker has no children, and nobody has them in another repository
            role_str != RoleKind::Worker.as_str()
                && !repo_root
                    .as_deref()
                    .zip(tree.repo_of(run))
                    .is_some_and(|(own, other)| worktree::are_different_repositories(own, other))
        },
    );
    let git = if args.keep_worktree {
        None
    } else {
        Some(git.with_context(|| {
            format!(
                "refusing to close '{}': cannot check its worktree (pass --keep-worktree to close it without touching the worktree)",
                args.slug
            )
        })?)
    };
    if meta.is_none() {
        check_what_labels_name(args, hc_detail.as_ref(), worktree.as_deref(), &branch)?;
    }
    if let Some(git) = git.as_ref() {
        let owners = other_owner_blockers(paths, &tree, &args.slug, meta.as_ref(), git);
        // What is inside the worktree of another run is not for this one to clean
        if owners.is_empty() {
            nested_checkout_blockers(&tree, &args.slug, git, &mut blockers).with_context(|| {
                format!(
                    "refusing to close '{}': failed to inspect its worktree (pass --keep-worktree to close it without touching the worktree)",
                    args.slug
                )
            })?;
        }
        blockers.extend(owners);
    }
    if !blockers.is_empty() {
        bail!(refusal(&args.slug, &blockers));
    }

    if let Some(run) = other_branch_owner(args, &tree, repo_root.as_deref(), &branch) {
        bail!(
            "refusing to close '{}' with --delete-branch: branch '{branch}' belongs to run '{run}' (its meta.json records it); close without --delete-branch",
            args.slug
        );
    }

    // 3. Everything git would refuse after the terminal is gone, checked BEFORE any mutation
    if let Some(git) = git.as_ref() {
        check_worktree_removable(args, git, &branch)?;
    }
    drop(worktrees_lock);

    // 3. Capture learnings (idempotent-safe)
    let learnings_target = capture_learnings(
        paths,
        &learnings_file,
        &repo_name,
        &args.slug,
        &runtime_str,
        &role_str,
    )?;
    let learnings_captured = learnings_target.is_some();

    // 4. Prune heavy/binary files from runs/<slug>/tmp/
    let pruned = prune_tmp_dir(&tmp_dir)?;

    // 5. Stop and remove hc terminal
    let (hc_killed, hc_removed) = stop_and_remove_hc(hc, hc_detail.as_ref())?;

    // The verdict counts only if the worktree is as it was, so it is read before that goes
    let verdict = match meta.as_ref().filter(|m| m.closed_at.is_none()) {
        Some(meta) => review::collect_closing(paths, meta).unwrap_or_else(|err| {
            eprintln!(
                "warning: the verdict of '{}' was not read: {err:#}",
                args.slug
            );
            None
        }),
        None => None,
    };

    // 6. The agent lived until the kill: look at its worktree again, with the same checks, before
    // removing it (removing a worktree also deletes its reflog). Without `closed_at`, another
    // close goes on from here.
    let worktrees_lock = RunLock::worktrees(paths)?;
    let by_hand = |first: &str, force: bool, branch_owner: Option<&str>| {
        if meta.is_none() {
            finish_by_hand(
                &args.slug,
                worktree.as_deref(),
                repo_root.as_deref(),
                &branch,
                first,
                force,
                branch_owner,
            )
        } else {
            String::new()
        }
    };
    let git = match git {
        Some(git) => {
            let tree = match RunTree::load(paths, hc) {
                Ok(tree) => tree,
                // Nothing is left to remove, so it does not matter who else is there
                Err(_)
                    if git.worktree_is_gone() && !(args.delete_branch && repo_root.is_some()) =>
                {
                    tree
                }
                Err(err) => {
                    return Err(err.context(format!(
                        "'{}' is not closed: its terminal was ended, but its worktree and branch were not touched, because it cannot be checked whether another run uses that worktree{}",
                        args.slug,
                        by_hand(
                            "make sure that no other run uses it and save any work left in it (uncommitted files, commits on a detached HEAD)",
                            args.force,
                            None
                        )
                    )));
                }
            };
            // If git fails here, `recheck_worktree` says so
            let now = GitState::load(worktree.as_deref(), repo_root.as_deref()).unwrap_or(git);
            recheck_owners(paths, &tree, &args.slug, meta.as_ref(), &now)?;
            if let Some(run) = other_branch_owner(args, &tree, repo_root.as_deref(), &branch) {
                bail!(
                    "'{}' is not closed: its terminal was ended, but its worktree and branch were not touched, because branch '{branch}' belongs to run '{run}' (its meta.json records it){}",
                    args.slug,
                    if meta.is_some() {
                        "; close without --delete-branch".to_string()
                    } else {
                        by_hand("save any work left in it", args.force, Some(run))
                    }
                );
            }
            let now = recheck_worktree(
                args,
                &tree,
                worktree.as_deref(),
                repo_root.as_deref(),
                &branch,
            )
            .with_context(|| {
                format!(
                    "'{}' is not closed: its worktree changed while its terminal stopped; its terminal was ended, but its worktree and branch were not touched{}",
                    args.slug,
                    by_hand("save its work as said below", false, None)
                )
            })?;
            Some(now)
        }
        None => None,
    };

    // 7. Remove Git worktree (unless --keep-worktree) and optionally delete branch
    let mut worktree_removed = false;
    if let Some(GitState::Worktree {
        path,
        repo,
        entry: Some(_),
        ..
    }) = git.as_ref()
    {
        worktree_removed = path.exists();
        // Our own checks already required --force where git would
        worktree::remove(repo, path, args.force)?;
    }

    let mut branch_deleted = false;
    if args.delete_branch
        && let Some(rr) = repo_root.as_deref()
        && rr.is_dir()
        && git_branch_exists(rr, &branch)?
    {
        delete_git_branch(rr, &branch, args.force)?;
        branch_deleted = true;
    }
    drop(worktrees_lock);

    // 8. Record closed_at in meta.json
    let closed_at = utc_now_rfc3339();
    if let Some(ref mut m) = meta {
        m.closed_at = Some(closed_at.clone());
        let bytes =
            serde_json::to_vec_pretty(m).context("failed to serialize updated run metadata")?;
        write_file_atomic_0600(&meta_file, &bytes)?;
    }

    Ok(CloseResult {
        slug: args.slug.clone(),
        closed_at,
        already_closed: false,
        learnings_captured,
        learnings_target,
        pruned_files: pruned.pruned,
        kept_files: pruned.kept,
        kept_repositories: pruned.repositories,
        hc_killed,
        hc_removed,
        verdict,
        worktree_removed,
        worktree_kept: args.keep_worktree,
        branch,
        branch_deleted,
    })
}

pub fn format_close_summary(res: &CloseResult) -> String {
    let mut out = String::new();
    if res.already_closed {
        let _ = writeln!(
            out,
            "'{}' is already closed (at {}); nothing left to do",
            res.slug, res.closed_at
        );
        return out;
    }
    let _ = writeln!(out, "Closed '{}' at {}", res.slug, res.closed_at);
    if let Some(target) = res.learnings_target.as_deref() {
        let _ = writeln!(out, "  learnings: captured -> {}", target.display());
    } else {
        let _ = writeln!(out, "  learnings: none");
    }
    let _ = writeln!(
        out,
        "  tmp:       pruned {} file(s), kept {} file(s)",
        res.pruned_files, res.kept_files
    );
    for repository in &res.kept_repositories {
        let _ = writeln!(
            out,
            "             left whole, it is a git repository: {}",
            repository.display()
        );
    }
    let _ = writeln!(
        out,
        "  hc:        killed={}, removed={}",
        res.hc_killed, res.hc_removed
    );
    if let Some(verdict) = &res.verdict {
        let _ = writeln!(out, "  verdict:   {verdict}");
    }
    let wt_state = if res.worktree_kept {
        "kept (--keep-worktree)"
    } else if res.worktree_removed {
        "removed"
    } else {
        "already absent"
    };
    let _ = writeln!(out, "  worktree:  {wt_state}");
    let _ = writeln!(
        out,
        "  branch:    {} ({})",
        res.branch,
        if res.branch_deleted {
            "deleted"
        } else {
            "preserved"
        }
    );
    out
}

fn read_regular_file(path: &Path, label: &str) -> Result<String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to read symlinked {label} file: {}",
                    path.display()
                );
            }
            if !meta.is_file() {
                bail!(
                    "{label} path exists and is not a regular file: {}",
                    path.display()
                );
            }
            fs::read_to_string(path)
                .with_context(|| format!("failed to read {label} file {}", path.display()))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            bail!("{label} file does not exist: {}", path.display())
        }
        Err(err) => {
            Err(err).with_context(|| format!("failed to inspect {label} file {}", path.display()))
        }
    }
}

fn worktree_from_hc(detail: Option<&HcTerminalDetail>) -> Option<PathBuf> {
    detail.and_then(|d| {
        d.labels
            .get("worktree")
            .map(PathBuf::from)
            .or_else(|| d.cwd.as_deref().map(PathBuf::from))
    })
}

/// Where to run git for a run without metadata: the main checkout, or the git directory itself when
/// there is none (bare repositories).
fn derive_repo_root_from_worktree(wt: &Path) -> Option<PathBuf> {
    let git_dir = worktree::rev_parse_path(wt, "--git-dir").ok()?;
    let common = worktree::rev_parse_path(wt, "--git-common-dir").ok()?;
    Some(worktree::main_checkout(wt, &git_dir, &common).unwrap_or(common))
}

fn file_is_non_empty(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() || meta.len() == 0 {
        return false;
    }
    match fs::read(path) {
        Ok(bytes) => bytes.iter().any(|b| !b.is_ascii_whitespace()),
        Err(_) => false,
    }
}

fn inspect_artifact(path: &Path) -> ArtifactStatus {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => ArtifactStatus {
            path: path.to_path_buf(),
            exists: true,
            bytes: meta.len(),
        },
        _ => ArtifactStatus {
            path: path.to_path_buf(),
            exists: false,
            bytes: 0,
        },
    }
}

struct CloseBlocker {
    detail: String,
    action: String,
}

fn refusal(slug: &str, blockers: &[CloseBlocker]) -> String {
    let mut msg = format!(
        "refusing to close '{slug}': {} blocking item(s) belong to other work:\n",
        blockers.len()
    );
    for b in blockers {
        let _ = writeln!(msg, "  - {}: {}", b.detail, b.action);
    }
    let _ = write!(
        msg,
        "Note: `--force` only discards '{slug}'s own uncommitted changes, not the work of children, of other runs or of nested worktrees."
    );
    msg
}

/// Open runs and live terminals that hang from `slug` (never skipped by `--force` or
/// `--keep-worktree`). Runs are matched by name; only metadata older than `parent_run` falls back
/// to terminal addresses, and then any doubt blocks if `may_be_child` says it is possible at all.
fn open_child_blockers(
    paths: &Paths,
    tree: &RunTree,
    slug: &str,
    meta: Option<&RunMeta>,
    hc_detail: Option<&HcTerminalDetail>,
    may_be_child: impl Fn(&str) -> bool,
) -> Vec<CloseBlocker> {
    let mut blockers = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let live_address = hc_detail.map(|d| d.address.as_str());
    let addresses: Vec<&str> = live_address
        .into_iter()
        .chain(meta.map(|m| m.hc_address.as_str()))
        .filter(|a| !a.is_empty())
        .collect();
    let meta_path = |run: &str| paths.runs_dir().join(run).join("meta.json");

    for term in tree.terminals.iter().filter(|t| guard::is_live(t)) {
        if Some(term.address.as_str()) == live_address {
            continue;
        }
        let is_run = tree.is_galaxy(term);
        let tie = if live_address.is_some_and(|a| tree.chain_reaches(term, a)) {
            Tie::Descendant
        } else if is_run && term.name != slug {
            tree.tie_of_terminal(term, slug, &addresses)
        } else {
            Tie::Unrelated
        };
        let why = match &tie {
            Tie::Unrelated => continue,
            Tie::Descendant => String::new(),
            Tie::Maybe(_) if !may_be_child(&term.name) => continue,
            Tie::Maybe(why) => format!("; it may belong to '{slug}': {why}"),
        };
        if is_run && !term.name.is_empty() {
            seen.insert(&term.name);
            let aside = if tree.broken.contains_key(&term.name) {
                format!(
                    "repair its metadata or set it aside with `{}`, then ",
                    set_aside_command(paths, &term.name)
                )
            } else {
                String::new()
            };
            blockers.push(CloseBlocker {
                detail: format!(
                    "open child run '{}' (live hc terminal {}{why})",
                    term.name, term.address
                ),
                action: format!(
                    "{aside}review/merge its work and run `vesapa-galaxy close {}` first{}",
                    term.name,
                    not_a_child_hint(tree, &tie, &term.name, slug, &meta_path(&term.name))
                ),
            });
        } else {
            blockers.push(CloseBlocker {
                detail: format!(
                    "live terminal {}{} started under this run{why}",
                    term.address,
                    if term.name.is_empty() {
                        String::new()
                    } else {
                        format!(" ('{}')", term.name)
                    }
                ),
                action: format!(
                    "it would end too; check it and run `hc kill {0} && hc rm {0}` first",
                    term.address
                ),
            });
        }
    }

    for child in tree.open_runs() {
        if child == slug || seen.contains(child) {
            continue;
        }
        let tie = tree.tie_of_run(child, slug, &addresses);
        let why = match &tie {
            Tie::Unrelated => continue,
            Tie::Descendant => String::new(),
            Tie::Maybe(_) if !may_be_child(child) => continue,
            Tie::Maybe(why) => format!("; it may belong to '{slug}': {why}"),
        };
        let path = meta_path(child);
        blockers.push(match tree.broken.get(child) {
            Some(reason) => CloseBlocker {
                detail: format!(
                    "run '{child}' with unreadable metadata {} ({reason}{why})",
                    path.display()
                ),
                action: format!(
                    "repair that file, or, once its work is safe, set it aside with `{}`",
                    set_aside_command(paths, child)
                ),
            },
            None => CloseBlocker {
                detail: format!(
                    "open child run '{child}' (not closed in {}{why})",
                    path.display()
                ),
                action: format!(
                    "review/merge its work and run `vesapa-galaxy close {child}` first{}",
                    not_a_child_hint(tree, &tie, child, slug, &path)
                ),
            },
        });
    }
    blockers
}

/// The way out when a run blocks only because of a doubt: say in its metadata that it has no parent.
fn not_a_child_hint(tree: &RunTree, tie: &Tie, run: &str, slug: &str, path: &Path) -> String {
    if matches!(tie, Tie::Maybe(_)) && tree.metas.contains_key(run) {
        format!(
            "; if it does not belong to '{slug}', set `\"parent_run\": null` in {}",
            path.display()
        )
    } else {
        String::new()
    }
}

/// What git says about the run's worktree.
enum GitState {
    /// No worktree is recorded, or neither it nor its repository exists.
    Nothing,
    Worktree {
        path: PathBuf,
        /// Where to run git commands about it.
        repo: PathBuf,
        /// Its registration, if git still has one, and its position (0 is the main checkout).
        entry: Option<(usize, WorktreeEntry)>,
        all: Vec<WorktreeEntry>,
    },
}

impl GitState {
    fn load(path: Option<&Path>, repo_root: Option<&Path>) -> Result<Self> {
        let Some(path) = path else {
            return Ok(Self::Nothing);
        };
        let exists = fs::symlink_metadata(path).is_ok();
        let repo = match repo_root.filter(|rr| rr.is_dir()) {
            Some(rr) => rr.to_path_buf(),
            None if exists => worktree::rev_parse_path(path, "--git-common-dir")?,
            None => return Ok(Self::Nothing),
        };
        let all = worktree::list_worktrees(&repo)?;
        let own = worktree::canonical(path);
        let entry = all
            .iter()
            .enumerate()
            .find(|(_, e)| worktree::canonical(&e.path) == own)
            .map(|(i, e)| (i, e.clone()));
        Ok(Self::Worktree {
            path: path.to_path_buf(),
            repo,
            entry,
            all,
        })
    }

    fn worktree_is_gone(&self) -> bool {
        match self {
            Self::Nothing => true,
            Self::Worktree { path, entry, .. } => {
                entry.is_none() && fs::symlink_metadata(path).is_err()
            }
        }
    }
}

/// Without `meta.json`, the run's branch is the one its name gives. The `branch` label of its
/// terminal can be changed by any agent.
fn is_own_branch(slug: &str, branch: &str) -> bool {
    branch == format!("orq/{slug}")
}

/// The folder `hc run --cwd` started the terminal in. `hc` keeps it whatever the agent does later
/// (a `cd` shows only in `foreground.cwd`), unlike labels, which any agent can change.
fn started_in(detail: Option<&HcTerminalDetail>) -> Option<PathBuf> {
    detail.and_then(|d| d.cwd.as_deref()).map(PathBuf::from)
}

/// Without `meta.json` the run is known only by its terminal, and any agent can change its labels
/// with `hc label`. The worktree, and so the repository, come from [`started_in`]; the branch is
/// the one the run's name gives, so a `branch` label that names another one refuses
/// `--delete-branch`. A `worktree` label that names another folder is only reported.
fn check_what_labels_name(
    args: &CloseArgs,
    detail: Option<&HcTerminalDetail>,
    worktree: Option<&Path>,
    branch: &str,
) -> Result<()> {
    let slug = &args.slug;
    if args.delete_branch && !is_own_branch(slug, branch) {
        bail!(
            "refusing to close '{slug}' with --delete-branch: it has no meta.json, and the label of its terminal names branch '{branch}', not 'orq/{slug}'; any agent can change that label, so close without --delete-branch, and delete the branch by hand if it really is the run's"
        );
    }
    let label = detail.and_then(|d| d.labels.get("worktree"));
    if let (Some(label), Some(wt)) = (label, worktree)
        && worktree::canonical(Path::new(label)) != worktree::canonical(wt)
    {
        eprintln!(
            "warning: the worktree label of '{slug}' names {label}, but its terminal was started in {}; that folder is the one taken as its worktree",
            wt.display()
        );
    }
    Ok(())
}

/// Without `meta.json`, `close` found the run only through its terminal, which is gone now. The
/// worktree is the one it was started in ([`started_in`]); a branch that is not the run's own, or
/// that `branch_owner` records, is left alone. `first` is what to do before removing anything.
fn finish_by_hand(
    slug: &str,
    worktree: Option<&Path>,
    repo_root: Option<&Path>,
    branch: &str,
    first: &str,
    force: bool,
    branch_owner: Option<&str>,
) -> String {
    let lost = format!(
        "; '{slug}' has no meta.json and its terminal is gone, so `close` cannot find it again"
    );
    if worktree.is_some_and(|wt| fs::symlink_metadata(wt).is_err()) {
        return format!(
            "{lost}; its worktree is already gone, and branch '{branch}' is left as it is"
        );
    }
    let lead = format!("{lost}: {first}, then");
    let force = if force { " --force" } else { "" };
    let left = if !is_own_branch(slug, branch) {
        Some(format!(
            "; the label of its terminal names branch '{branch}', not 'orq/{slug}', so that branch is left alone"
        ))
    } else {
        branch_owner.map(|run| format!("; leave branch '{branch}' to run '{run}'"))
    };
    if let Some(left) = left {
        return match (worktree, repo_root) {
            (Some(wt), Some(rr)) => format!(
                "{lead} remove its worktree with `git -C {} worktree remove{force} {}`{left}",
                quote(rr),
                quote(wt)
            ),
            (Some(wt), None) => format!(
                "{lead} remove its worktree {} with `git worktree remove{force}`{left}",
                wt.display()
            ),
            _ => format!("{lead} check its worktree and branch by hand{left}"),
        };
    }
    match (worktree, repo_root) {
        (Some(wt), Some(rr)) => format!(
            "{lead} remove its worktree and branch with `git -C {rr} worktree remove{force} {wt} && git -C {rr} branch -d {branch}`",
            rr = quote(rr),
            wt = quote(wt),
            branch = quote(Path::new(branch)),
        ),
        (Some(wt), None) => format!(
            "{lead} remove its worktree {} with `git worktree remove{force}` and its branch '{branch}' with `git branch -d`",
            wt.display()
        ),
        _ => format!("{lead} delete its branch '{branch}' with `git branch -d`"),
    }
}

/// Other runs that the worktree `slug` would remove belongs to (skipped only by
/// `--keep-worktree`, never by `--force`): open runs that record it and, only if `slug` has no
/// metadata, live runs started in it. With metadata a terminal does not count: anybody can open
/// one there, and it would keep the owner from closing.
///
/// A record may be old: its worktree was removed by hand and its folder given to `slug`. So it does
/// not count if the worktree is on the branch that `slug` records, the other run records another
/// one, and that run is strictly older: `spawn` only takes a folder that does not exist, so the last
/// run spawned there made it. Dates have only seconds, so a tie is a doubt. The branch alone is not
/// enough, since the new run may have switched to the branch of the old one.
fn other_owner_blockers(
    paths: &Paths,
    tree: &RunTree,
    slug: &str,
    meta: Option<&RunMeta>,
    git: &GitState,
) -> Vec<CloseBlocker> {
    let GitState::Worktree { path, all, .. } = git else {
        return Vec::new();
    };
    if git.worktree_is_gone() {
        return Vec::new();
    }
    // The innermost worktree that holds a folder: a terminal may start in a subfolder
    let roots: Vec<PathBuf> = all.iter().map(|e| worktree::canonical(&e.path)).collect();
    let holder = |dir: &Path| {
        let dir = worktree::canonical(dir);
        roots
            .iter()
            .enumerate()
            .filter(|(_, root)| dir.starts_with(root))
            .max_by_key(|(_, root)| root.components().count())
    };
    // Never the main checkout: `check_worktree_removable` refuses, and says why
    let Some((position, own)) = holder(path).filter(|(i, _)| *i != 0) else {
        return Vec::new();
    };
    let dates = |run: &str| tree.created_at(slug).zip(tree.created_at(run));
    let is_old_record = |run: &str| {
        meta.is_some_and(|m| {
            all[position].branch.as_ref() == Some(&m.branch)
                && tree.branch_of(run).is_some_and(|branch| branch != m.branch)
                && dates(run).is_some_and(|(own, other)| other < own)
        })
    };
    // The way out if the record is old after all. Only for a run that may be the owner: to others it
    // would say how to take the worktree
    let may_be_owner =
        |run: &str| meta.is_some() && !dates(run).is_some_and(|(own, other)| other > own);
    let free_first = |run: &str| {
        let is_live = |t: &HcTerminalSummary| guard::is_live(t) && t.name == run;
        if !may_be_owner(run) || tree.terminals.iter().any(is_live) {
            return String::new();
        }
        let command = if tree.broken.contains_key(run) {
            set_aside_command(paths, run)
        } else {
            format!("vesapa-galaxy close {run} --keep-worktree")
        };
        format!(
            "; or, if it is the worktree of '{slug}' and not of '{run}', which has no live terminal, run `{command}` first and close '{slug}' again"
        )
    };

    let mut owners: Vec<(String, String)> = tree
        .open_runs()
        .filter(|run| *run != slug)
        .filter(|run| {
            tree.worktree_of(run)
                .is_some_and(|wt| worktree::canonical(wt) == *own)
                && !is_old_record(run)
        })
        .map(|run| (run.to_string(), "its meta.json records it".to_string()))
        .collect();
    if meta.is_none() {
        for term in &tree.terminals {
            if guard::is_live(term)
                && tree.is_galaxy(term)
                && term.name != slug
                && !owners.iter().any(|(run, _)| *run == term.name)
                && term
                    .cwd
                    .as_deref()
                    .and_then(|cwd| holder(Path::new(cwd)))
                    .is_some_and(|(_, root)| root == own)
            {
                owners.push((
                    term.name.clone(),
                    format!("its live terminal {} was started in it", term.address),
                ));
            }
        }
    }
    owners
        .into_iter()
        .map(|(run, why)| CloseBlocker {
            detail: format!(
                "worktree {} belongs to {} ({why})",
                quote(own),
                if run.is_empty() {
                    "a run without a name".to_string()
                } else {
                    format!("run '{run}'")
                }
            ),
            action: format!(
                "run `vesapa-galaxy close {slug} --keep-worktree` to close only '{slug}' and leave the worktree there{}",
                free_first(&run)
            ),
        })
        .collect()
}

/// With `--delete-branch`, the other open run that records the branch, which `--force` does not
/// delete either. Git itself only keeps a branch that is checked out.
fn other_branch_owner<'a>(
    args: &CloseArgs,
    tree: &'a RunTree,
    repo_root: Option<&Path>,
    branch: &str,
) -> Option<&'a str> {
    let is_owner = |run: &&str| {
        *run != args.slug.as_str()
            && tree.branch_of(run) == Some(branch)
            && !repo_root
                .zip(tree.repo_of(run))
                .is_some_and(|(own, other)| worktree::are_different_repositories(own, other))
    };
    tree.open_runs()
        .filter(|_| args.delete_branch)
        .find(is_owner)
}

/// [`other_owner_blockers`] again after the kill, on the runs there are now.
fn recheck_owners(
    paths: &Paths,
    tree: &RunTree,
    slug: &str,
    meta: Option<&RunMeta>,
    git: &GitState,
) -> Result<()> {
    let owners = other_owner_blockers(paths, tree, slug, meta, git);
    if owners.is_empty() {
        return Ok(());
    }
    if meta.is_none() {
        // `close` cannot find it again, and there is nothing left to do by hand
        let details: Vec<&str> = owners.iter().map(|b| b.detail.as_str()).collect();
        bail!(
            "'{slug}' lost its worktree to another run while its terminal stopped: {}; its terminal was ended, and the worktree and the branch were not touched: leave them to that run",
            details.join("; ")
        );
    }
    bail!(
        "'{slug}' is not closed: its terminal was ended, but its worktree and branch were not touched\n{}",
        refusal(slug, &owners)
    );
}

/// The checks made before the kill, made again on what git says now.
fn recheck_worktree(
    args: &CloseArgs,
    tree: &RunTree,
    worktree: Option<&Path>,
    repo_root: Option<&Path>,
    branch: &str,
) -> Result<GitState> {
    let git = GitState::load(worktree, repo_root)?;
    let mut blockers = Vec::new();
    nested_checkout_blockers(tree, &args.slug, &git, &mut blockers)?;
    if !blockers.is_empty() {
        bail!(refusal(&args.slug, &blockers));
    }
    check_worktree_removable(args, &git, branch)?;
    Ok(git)
}

/// Refuses what git would refuse later, while nothing has been touched yet. The messages end with
/// commands that work as written.
fn check_worktree_removable(args: &CloseArgs, git: &GitState, branch: &str) -> Result<()> {
    let GitState::Worktree {
        path,
        repo,
        entry,
        all,
    } = git
    else {
        return Ok(());
    };
    let slug = &args.slug;
    let exists = fs::symlink_metadata(path).is_ok();
    match entry {
        None if exists => bail!(
            "refusing to close '{slug}': {} is not a registered worktree of {}; pass --keep-worktree to close the run and leave that folder alone",
            path.display(),
            repo.display()
        ),
        Some((0, _)) => bail!(
            "refusing to close '{slug}': {} is the main checkout of its repository; pass --keep-worktree to close the run and leave it alone",
            path.display()
        ),
        Some((_, entry)) if entry.locked => bail!(
            "refusing to close '{slug}': its worktree {} is locked; check why, then run `git -C {} worktree unlock {}` and close again (or pass --keep-worktree)",
            path.display(),
            quote(repo),
            quote(path)
        ),
        _ => {}
    }

    if exists && !worktree::has_own_git_dir(path) {
        bail!(
            "refusing to close '{slug}': the .git file of {} is missing or broken; run `git -C {} worktree repair` and close again (or pass --keep-worktree)",
            path.display(),
            quote(repo)
        );
    }

    if args.delete_branch && git_branch_exists(repo, branch)? {
        let own = entry.as_ref().map(|(i, _)| *i);
        if let Some((_, other)) = all
            .iter()
            .enumerate()
            .find(|(i, e)| Some(*i) != own && e.branch.as_deref() == Some(branch))
        {
            bail!(
                "refusing to close '{slug}': branch '{branch}' is checked out in {}; switch it with `git -C {} switch --detach`, or close without --delete-branch",
                other.path.display(),
                quote(&other.path)
            );
        }
        if !args.force {
            // The same question `git branch -d` asks: is it in its upstream, or else in HEAD?
            let full = format!("refs/heads/{branch}");
            let target = worktree::resolve_commit(repo, &format!("{full}@{{upstream}}"))
                .or_else(|_| worktree::resolve_commit(repo, "HEAD"))?;
            if worktree::git_stdout(repo, &["merge-base", "--is-ancestor", &full, &target]).is_err()
            {
                bail!(
                    "refusing to close '{slug}': branch '{branch}' is not fully merged; merge it first, close without --delete-branch, or pass --force to delete it anyway"
                );
            }
        }
    }

    // Before the checks below, whose advice may be --force
    if let Some((_, entry)) = entry.as_ref().filter(|_| !args.force) {
        let dying = args.delete_branch.then_some(branch);
        let unsaved = worktree::unsaved_commits(repo, entry, dying)?;
        if !unsaved.is_empty() {
            bail!(
                "refusing to close '{slug}': {} commit(s) of its worktree {} are in no branch, tag or remote{}; run `{}` to save them and close again (or pass --keep-worktree, or --force to lose them)",
                unsaved.len(),
                path.display(),
                if args.delete_branch {
                    " that would be left"
                } else {
                    ""
                },
                save_command(repo, entry, &unsaved, slug, &mut HashSet::new())?
            );
        }
    }

    if exists && !args.force {
        let dirty = worktree::dirty_count(path).with_context(|| {
            format!(
                "failed to check git status for worktree {} before closing '{slug}'",
                path.display()
            )
        })?;
        if dirty > 0 {
            bail!(
                "refusing to close '{slug}': worktree {} has {dirty} uncommitted file(s); commit or stash changes first, or pass --force to discard this run's own changes (or --keep-worktree)",
                path.display()
            );
        }
        if worktree::has_submodules(path)? {
            bail!(
                "refusing to close '{slug}': worktree {} has submodules, and git only removes it with --force; push any commit made inside them, then run `vesapa-galaxy close {slug} --force` (or pass --keep-worktree)",
                path.display()
            );
        }
    }
    Ok(())
}

/// Gives each of `commits` a branch with a free name.
fn save_command(
    repo: &Path,
    entry: &WorktreeEntry,
    commits: &[String],
    slug: &str,
    taken: &mut HashSet<String>,
) -> Result<String> {
    let mut commands = Vec::new();
    for commit in commits {
        let mut name = format!("orq/{slug}-saved");
        let mut n = 2;
        while git_branch_exists(repo, &name)? || !taken.insert(name.clone()) {
            name = format!("orq/{slug}-saved-{n}");
            n += 1;
        }
        // `HEAD` and not its id: the user may have to commit first
        let (dir, commit) = if entry.head.as_ref() == Some(commit) && entry.path.is_dir() {
            (entry.path.as_path(), "HEAD")
        } else {
            (repo, commit.as_str())
        };
        commands.push(format!("git -C {} branch {name} {commit}", quote(dir)));
    }
    Ok(commands.join(" && "))
}

/// A free path beside the worktree, for work that must leave it.
fn refuge(worktree: &Path, slug: &str, name: &Path, taken: &mut HashSet<PathBuf>) -> PathBuf {
    let parent = worktree.parent().unwrap_or(worktree);
    let name = name.file_name().unwrap_or_default().to_string_lossy();
    (1..)
        .map(|n| match n {
            1 => parent.join(format!("{slug}-{name}")),
            n => parent.join(format!("{slug}-{name}-{n}")),
        })
        .find(|p| fs::symlink_metadata(p).is_err() && taken.insert(p.clone()))
        .expect("there is always a free name")
}

/// Other checkouts and child work inside the run's worktree, which removing it would delete
/// (skipped only by `--keep-worktree`, never by `--force`).
fn nested_checkout_blockers(
    tree: &RunTree,
    slug: &str,
    git: &GitState,
    blockers: &mut Vec<CloseBlocker>,
) -> Result<()> {
    let GitState::Worktree {
        path,
        repo,
        all,
        entry,
    } = git
    else {
        return Ok(());
    };
    // Not a worktree of its own: `check_worktree_removable` refuses, and says why
    let exists = fs::symlink_metadata(path).is_ok();
    if matches!(entry, Some((0, _))) || (entry.is_none() && exists) {
        return Ok(());
    }
    let own = worktree::canonical(path);
    let keep = format!("(or pass `--keep-worktree` to keep '{slug}'s worktree)");
    let mut taken = HashSet::new();

    let mut nested: Vec<(PathBuf, &WorktreeEntry)> = all
        .iter()
        .map(|e| (worktree::canonical(&e.path), e))
        .filter(|(p, _)| *p != own && p.starts_with(&own))
        .collect();
    // Deepest first: removing an outer worktree would take the inner ones with it
    nested.sort_by_key(|(p, _)| std::cmp::Reverse(p.components().count()));
    let mut taken_branches = HashSet::new();
    for (canonical, entry) in &nested {
        let mut unsaved = worktree::unsaved_commits(repo, entry, None)?;
        let dirty = if worktree::has_own_git_dir(canonical) {
            worktree::dirty_count(canonical)?
        } else {
            0
        };
        // What is committed on a detached HEAD, following the advice, needs a branch too
        if let Some(head) = entry.head.as_ref()
            && dirty > 0
            && entry.branch.is_none()
            && !unsaved.contains(head)
        {
            unsaved.insert(0, head.clone());
        }
        let save = save_command(repo, entry, &unsaved, slug, &mut taken_branches)?;
        blockers.push(registered_worktree_blocker(
            tree, repo, canonical, entry, dirty, &save, &keep,
        ));
    }

    if !worktree::has_own_git_dir(path) {
        return Ok(());
    }
    let scan = worktree::scan(&own)?;
    for checkout in &scan.repositories {
        if nested.iter().any(|(p, _)| p == checkout) {
            continue;
        }
        let dest = refuge(path, slug, checkout, &mut taken);
        let repair = if worktree::is_linked_worktree(checkout) {
            format!(" && git -C {} worktree repair", quote(&dest))
        } else {
            String::new()
        };
        blockers.push(CloseBlocker {
            detail: format!("another git checkout or repository at {}", quote(checkout)),
            action: format!(
                "move it out with `mv {} {}{repair}`, or delete it if you do not need it {keep}",
                quote(checkout),
                quote(&dest)
            ),
        });
    }

    let orq_dir = path.join(".orq");
    match fs::symlink_metadata(&orq_dir) {
        Ok(meta) if meta.file_type().is_symlink() => blockers.push(CloseBlocker {
            detail: format!("symlinked .orq path inside worktree at {}", quote(&orq_dir)),
            action: format!("inspect it and run `rm {}` first {keep}", quote(&orq_dir)),
        }),
        Ok(meta) if meta.is_dir() => {
            let mut names = fs::read_dir(&orq_dir)
                .and_then(|entries| {
                    entries
                        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
                        .collect::<io::Result<Vec<_>>>()
                })
                .with_context(|| format!("failed to read {}", orq_dir.display()))?;
            names.sort();
            let has_checkouts = nested
                .iter()
                .map(|(p, _)| p)
                .chain(&scan.repositories)
                .any(|p| p.starts_with(own.join(".orq")));
            if !names.is_empty() {
                blockers.push(CloseBlocker {
                    detail: format!(
                        "non-empty .orq/ directory at {} (entries: {})",
                        quote(&orq_dir),
                        names.join(", ")
                    ),
                    action: if has_checkouts {
                        format!("deal with the checkouts inside it first, then look at what is left {keep}")
                    } else {
                        format!(
                            "move what is left there out with `mv {} {}`, or delete it if you do not need it {keep}",
                            quote(&orq_dir),
                            quote(&refuge(path, slug, Path::new("orq"), &mut taken))
                        )
                    },
                });
            }
        }
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| format!("failed to inspect {}", orq_dir.display()));
        }
    }

    // That folder is not this run's: say what is wrong, but never advise to change it
    if let (Some(why), Some(parent)) = (worktree::pinned_by_parent(&own), own.parent()) {
        blockers.push(CloseBlocker {
            detail: format!("the worktree cannot be removed from {}", quote(parent)),
            action: format!(
                "{why}; run `vesapa-galaxy close {slug} --keep-worktree` to close the run and leave the worktree there"
            ),
        });
    }
    if let Some(first) = scan.stuck.first() {
        let uid = worktree::current_uid();
        let is_foreign = |p: &PathBuf| fs::symlink_metadata(p).is_ok_and(|m| m.uid() != uid);
        let chown = if scan.stuck.iter().any(is_foreign) {
            format!("sudo chown -R {uid} {} && ", quote(&own))
        } else {
            String::new()
        };
        blockers.push(CloseBlocker {
            detail: format!(
                "{} folder(s) this user cannot empty, like {}",
                scan.stuck.len(),
                quote(first)
            ),
            action: format!("run `{chown}chmod -R u+rwX {}` first {keep}", quote(&own)),
        });
    }
    Ok(())
}

fn registered_worktree_blocker(
    tree: &RunTree,
    repo: &Path,
    canonical: &Path,
    entry: &WorktreeEntry,
    dirty: usize,
    save: &str,
    keep: &str,
) -> CloseBlocker {
    let exists = canonical.is_dir();
    let run = tree
        .metas
        .iter()
        .find(|(_, m)| worktree::canonical(&m.worktree) == canonical)
        .map(|(run, _)| run);
    let (repo, path) = (quote(repo), quote(&entry.path));
    let (force, push) = if exists && worktree::has_submodules(canonical).unwrap_or(false) {
        (
            " --force",
            "push any commit made inside its submodules, then ",
        )
    } else {
        ("", "")
    };
    let mut command = String::new();
    if !save.is_empty() {
        let _ = write!(command, "{save} && ");
    }
    if entry.locked {
        let _ = write!(command, "git -C {repo} worktree unlock {path} && ");
    }
    match run {
        Some(run) => {
            let _ = write!(command, "vesapa-galaxy close {run}{force}");
        }
        None => {
            let _ = write!(command, "git -C {repo} worktree remove{force} {path}");
        }
    }
    let first = if dirty > 0 {
        format!("commit its {dirty} uncommitted file(s) or move them away, then {push}")
    } else {
        push.to_string()
    };
    let branch = match entry.branch.as_deref() {
        Some(branch) => format!("branch {branch}"),
        None => "detached HEAD".to_string(),
    };
    CloseBlocker {
        detail: format!(
            "nested git worktree at {path} ({}{branch}{}{})",
            run.map(|r| format!("run '{r}', ")).unwrap_or_default(),
            if entry.locked { ", locked" } else { "" },
            if exists { "" } else { ", folder already gone" }
        ),
        action: format!("{first}run `{command}` first {keep}"),
    }
}

fn inspect_git_worktree(worktree: &Path) -> Option<GitWorktreeStatus> {
    let changed_files = worktree::dirty_count(worktree).ok()?;
    let dirty = changed_files > 0;

    let branch = git_stdout_opt(worktree, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    let head_commit = git_stdout_opt(worktree, &["rev-parse", "--short", "HEAD"])?;

    let base_ref = find_base_ref(worktree, &branch);
    let commits_ahead = base_ref.as_deref().and_then(|base| {
        let range = format!("{base}..HEAD");
        git_stdout_opt(worktree, &["rev-list", "--count", &range])
            .and_then(|s| s.parse::<usize>().ok())
    });

    let recent_commits = match base_ref.as_deref() {
        Some(base) => {
            let range = format!("{base}..HEAD");
            git_stdout_opt(worktree, &["log", "-n", "5", "--oneline", &range])
                .map(|s| {
                    s.lines()
                        .filter(|l| !l.trim().is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        }
        None => git_stdout_opt(worktree, &["log", "-n", "5", "--oneline"])
            .map(|s| {
                s.lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    };

    Some(GitWorktreeStatus {
        dirty,
        changed_files,
        branch,
        head_commit,
        commits_ahead,
        recent_commits,
    })
}

fn find_base_ref(worktree: &Path, current_branch: &str) -> Option<String> {
    for candidate in ["main", "master", "origin/HEAD"] {
        if candidate == current_branch {
            continue;
        }
        let ok = Command::new("git")
            .arg("-C")
            .arg(worktree)
            .args(["rev-parse", "--verify", "--quiet", candidate])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            return Some(candidate.to_string());
        }
    }
    None
}

fn git_stdout_opt(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn capture_learnings(
    paths: &Paths,
    learnings_file: &Path,
    repo_name: &str,
    slug: &str,
    runtime: &str,
    role: &str,
) -> Result<Option<PathBuf>> {
    match fs::symlink_metadata(learnings_file) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to capture symlinked learnings file: {}",
                    learnings_file.display()
                );
            }
            if !meta.is_file() {
                return Ok(None);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect learnings file {}",
                    learnings_file.display()
                )
            });
        }
    }

    let mut content = String::new();
    // Also for writing, though nothing is written: opening a FIFO only to read waits for a writer.
    // A file the agent made read-only is opened to read, with the same checks, so the guard
    // against a FIFO holds only for writable files.
    let open =
        |options: &OpenOptions| open_no_follow(learnings_file, options, false, "learnings file");
    let Some(mut source) = (match open(OpenOptions::new().read(true).write(true)) {
        Err(err) if is_permission_denied(&err) => open(OpenOptions::new().read(true)),
        other => other,
    })?
    else {
        return Ok(None);
    };
    source
        .read_to_string(&mut content)
        .with_context(|| format!("failed to read learnings file {}", learnings_file.display()))?;
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    validate_project_filename_stem(repo_name)?;
    ensure_config_projects_dir(paths)?;

    let target_path = paths
        .projects_dir()
        .join(format!("{repo_name}.learnings.md"));
    let today = &utc_now_rfc3339()[..10];
    let entry = format_learnings_entry(today, slug, runtime, role, trimmed);

    let mut file = open_no_follow(
        &target_path,
        OpenOptions::new().read(true).append(true),
        true,
        "project learnings file",
    )?
    .with_context(|| {
        format!(
            "failed to open project learnings file {} for appending",
            target_path.display()
        )
    })?;
    let mut existing_bytes = Vec::new();
    file.read_to_end(&mut existing_bytes).with_context(|| {
        format!(
            "failed to read project learnings file {}",
            target_path.display()
        )
    })?;

    if !existing_bytes.is_empty() {
        if existing_bytes.ends_with(b"\n\n") {
            // already separated by a blank line
        } else if existing_bytes.ends_with(b"\n") {
            file.write_all(b"\n")?;
        } else {
            file.write_all(b"\n\n")?;
        }
    }
    file.write_all(entry.as_bytes())
        .with_context(|| format!("failed to append learnings to {}", target_path.display()))?;
    file.flush().with_context(|| {
        format!(
            "failed to flush project learnings file {}",
            target_path.display()
        )
    })?;

    let captured_path = learnings_file.with_file_name("learnings.captured.md");
    fs::rename(learnings_file, &captured_path).with_context(|| {
        format!(
            "failed to mark learnings captured ({} -> {})",
            learnings_file.display(),
            captured_path.display()
        )
    })?;

    Ok(Some(target_path))
}

fn is_permission_denied(err: &anyhow::Error) -> bool {
    err.chain()
        .filter_map(|cause| cause.downcast_ref::<io::Error>())
        .any(|cause| cause.kind() == io::ErrorKind::PermissionDenied)
}

fn format_learnings_entry(date: &str, slug: &str, runtime: &str, role: &str, body: &str) -> String {
    format!("## {date} — {slug} ({runtime}/{role})\n\n{body}\n")
}

fn validate_project_filename_stem(repo_name: &str) -> Result<()> {
    if repo_name.is_empty()
        || repo_name == "."
        || repo_name == ".."
        || repo_name.contains('/')
        || repo_name.contains('\\')
        || repo_name.contains('\0')
    {
        bail!("invalid repository name for project learnings file: '{repo_name}'");
    }
    Ok(())
}

fn ensure_config_projects_dir(paths: &Paths) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(&paths.config_dir) {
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
    } else {
        fs::create_dir_all(&paths.config_dir).with_context(|| {
            format!(
                "failed to create config directory {}",
                paths.config_dir.display()
            )
        })?;
    }

    let projects_dir = paths.projects_dir();
    match fs::symlink_metadata(&projects_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked projects directory: {}",
                    projects_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "projects path exists and is not a directory: {}",
                    projects_dir.display()
                );
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            // Another run may be closing at the same time
            create_dir(&projects_dir, 0o700).with_context(|| {
                format!(
                    "failed to create projects directory {}",
                    projects_dir.display()
                )
            })?;
            fs::set_permissions(&projects_dir, fs::Permissions::from_mode(0o700)).with_context(
                || {
                    format!(
                        "failed to set 0700 permissions on {}",
                        projects_dir.display()
                    )
                },
            )?;
            Ok(())
        }
        Err(err) => Err(err).with_context(|| {
            format!(
                "failed to inspect projects directory {}",
                projects_dir.display()
            )
        }),
    }
}

#[derive(Debug, Default)]
struct Pruned {
    pruned: usize,
    kept: usize,
    repositories: Vec<PathBuf>,
}

fn prune_tmp_dir(tmp_dir: &Path) -> Result<Pruned> {
    match fs::symlink_metadata(tmp_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to prune symlinked tmp directory: {}",
                    tmp_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "tmp path exists and is not a directory: {}",
                    tmp_dir.display()
                );
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Pruned::default()),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect tmp directory {}", tmp_dir.display()));
        }
    }

    let mut report = Pruned::default();
    prune_dir_recursive(tmp_dir, true, &mut report)?;
    report.repositories.sort();
    Ok(report)
}

fn prune_dir_recursive(dir: &Path, is_tmp_root: bool, report: &mut Pruned) -> Result<()> {
    // Deleting the binary files of a repository would break it
    if worktree::is_repository(dir) {
        report.repositories.push(dir.to_path_buf());
        return Ok(());
    }
    let entries =
        fs::read_dir(dir).with_context(|| format!("failed to read directory {}", dir.display()))?;

    for entry in entries {
        let entry = entry.with_context(|| format!("failed to read entry in {}", dir.display()))?;
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(err).with_context(|| format!("failed to inspect {}", path.display()));
            }
        };

        // Keep tmp/.keep (file or directory) completely untouched
        if is_tmp_root && entry.file_name() == ".keep" {
            if meta.file_type().is_file() {
                report.kept += 1;
            } else if meta.file_type().is_dir() {
                report.kept += count_regular_files_no_follow(&path)?;
            }
            continue;
        }

        if meta.file_type().is_symlink() {
            // Unlink symlink directly without ever following or touching its target
            fs::remove_file(&path)
                .with_context(|| format!("failed to unlink symlink {}", path.display()))?;
            report.pruned += 1;
            continue;
        }

        if meta.file_type().is_dir() {
            prune_dir_recursive(&path, false, report)?;
            let is_empty = fs::read_dir(&path)
                .with_context(|| format!("failed to re-read directory {}", path.display()))?
                .next()
                .is_none();
            if is_empty {
                fs::remove_dir(&path)
                    .with_context(|| format!("failed to remove empty dir {}", path.display()))?;
            }
            continue;
        }

        if meta.file_type().is_file() {
            if should_prune_file(&path, meta.len())? {
                fs::remove_file(&path)
                    .with_context(|| format!("failed to delete {}", path.display()))?;
                report.pruned += 1;
            } else {
                report.kept += 1;
            }
            continue;
        }

        // Remove non-regular entries (FIFOs, sockets) without opening them
        fs::remove_file(&path)
            .with_context(|| format!("failed to remove special file {}", path.display()))?;
        report.pruned += 1;
    }

    Ok(())
}

fn count_regular_files_no_follow(dir: &Path) -> Result<usize> {
    let mut count = 0usize;
    let entries =
        fs::read_dir(dir).with_context(|| format!("failed to read directory {}", dir.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("failed to read entry in {}", dir.display()))?;
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(err).with_context(|| format!("failed to inspect {}", path.display()));
            }
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_file() {
            count += 1;
        } else if meta.file_type().is_dir() {
            count += count_regular_files_no_follow(&path)?;
        }
    }
    Ok(count)
}

fn should_prune_file(path: &Path, len: u64) -> Result<bool> {
    if len > TMP_MAX_TEXT_BYTES {
        return Ok(true);
    }
    let bytes =
        fs::read(path).with_context(|| format!("failed to read file {}", path.display()))?;
    if bytes.contains(&0) {
        return Ok(true);
    }
    Ok(std::str::from_utf8(&bytes).is_err())
}

fn stop_and_remove_hc(hc: &HcClient, terminal: Option<&HcTerminalDetail>) -> Result<(bool, bool)> {
    let Some(terminal) = terminal else {
        return Ok((false, false));
    };
    let killed = if terminal.state.as_deref() == Some("finished") {
        false
    } else {
        match hc.kill(&terminal.address) {
            Ok(()) => true,
            Err(err) if is_not_found(&err) => return Ok((false, false)),
            Err(err) => return Err(err),
        }
    };
    let removed = rm_hc_with_retry(hc, &terminal.address)?;
    Ok((killed, removed))
}

fn rm_hc_with_retry(hc: &HcClient, address: &str) -> Result<bool> {
    let mut last_err = None;
    for attempt in 0..HC_RM_MAX_ATTEMPTS {
        match hc.rm(address) {
            Ok(()) => return Ok(true),
            Err(err) if is_not_found(&err) => return Ok(false),
            Err(err) => {
                last_err = Some(err);
                if attempt + 1 < HC_RM_MAX_ATTEMPTS {
                    let delay = HC_RM_RETRY_BASE_MS * (attempt as u64 + 1);
                    std::thread::sleep(Duration::from_millis(delay));
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("`{} rm {address}` failed", hc.bin())))
}

fn git_branch_exists(repo_root: &Path, branch: &str) -> Result<bool> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .output()
        .with_context(|| {
            format!(
                "failed to check git branch '{branch}' in {}",
                repo_root.display()
            )
        })?;
    Ok(output.status.success())
}

fn delete_git_branch(repo_root: &Path, branch: &str, force: bool) -> Result<()> {
    let flag = if force { "-D" } else { "-d" };
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["branch", flag, branch])
        .output()
        .with_context(|| {
            format!(
                "failed to run `git branch {flag} {branch}` in {}",
                repo_root.display()
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!(
            "`git -C {} branch {flag} {branch}` failed: {stderr}",
            repo_root.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::seam;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    fn link_before_open(at: &Path, target: &Path) {
        let target = target.to_path_buf();
        seam::before_open_once(at, move |path| {
            let _ = fs::remove_file(path);
            symlink(&target, path).unwrap();
        });
    }

    /// Opening a FIFO to read waits for a writer: `close` would hang while it holds the run lock.
    #[test]
    fn test_learnings_link_to_a_fifo_is_refused_without_waiting() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, mpsc};
        use std::time::Duration;

        let tmp = TempDir::new().unwrap();
        let paths = Paths {
            real_home: tmp.path().join("home"),
            config_dir: tmp.path().join("config"),
            data_dir: tmp.path().join("data"),
        };
        let run_dir = tmp.path().join("run");
        fs::create_dir_all(&run_dir).unwrap();
        let learnings = run_dir.join("learnings.md");
        fs::write(&learnings, "- a lesson\n").unwrap();
        let fifo = tmp.path().join("fifo");
        let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(made.success());
        link_before_open(&learnings, &fifo);

        // The seam is per thread: the capture runs here, a watchdog unblocks it from another one
        let (done, wait) = mpsc::channel::<()>();
        let hung = Arc::new(AtomicBool::new(false));
        let watchdog = {
            let (hung, fifo) = (hung.clone(), fifo.clone());
            std::thread::spawn(move || {
                if wait.recv_timeout(Duration::from_secs(3)).is_err() {
                    hung.store(true, Ordering::SeqCst);
                    let _ = OpenOptions::new().write(true).open(&fifo);
                }
            })
        };
        let result = capture_learnings(&paths, &learnings, "atlas-api", "kid", "claude", "worker");
        let _ = done.send(());
        watchdog.join().unwrap();
        assert!(
            !hung.load(Ordering::SeqCst),
            "opening the link to a FIFO waited"
        );
        let err = format!("{:#}", result.unwrap_err());
        assert!(err.contains("symlink"), "{err}");
        assert!(!paths.projects_dir().exists(), "nothing was captured");
    }

    #[test]
    fn test_learnings_refuse_a_link_put_in_after_the_check() {
        let tmp = TempDir::new().unwrap();
        let paths = Paths {
            real_home: tmp.path().join("home"),
            config_dir: tmp.path().join("config"),
            data_dir: tmp.path().join("data"),
        };
        let run_dir = tmp.path().join("run");
        fs::create_dir_all(&run_dir).unwrap();
        let learnings = run_dir.join("learnings.md");
        let capture = |paths: &Paths| {
            capture_learnings(paths, &learnings, "atlas-api", "kid", "claude", "worker")
        };

        // The project file is replaced by a link: its target is not written
        fs::write(&learnings, "- a lesson\n").unwrap();
        fs::create_dir_all(paths.projects_dir()).unwrap();
        let project = paths.projects_dir().join("atlas-api.learnings.md");
        fs::write(&project, "old\n").unwrap();
        let victim = tmp.path().join("victim.md");
        fs::write(&victim, "victim\n").unwrap();
        link_before_open(&project, &victim);
        let err = format!("{:#}", capture(&paths).unwrap_err());
        assert!(err.contains("symlink"), "{err}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "victim\n");
        assert!(
            learnings.is_file(),
            "learnings must stay to be captured again"
        );

        // The run's file is replaced by a link: what it points to is not copied
        fs::remove_file(&project).unwrap();
        let secret = tmp.path().join("secret.txt");
        fs::write(&secret, "secret\n").unwrap();
        link_before_open(&learnings, &secret);
        let err = format!("{:#}", capture(&paths).unwrap_err());
        assert!(err.contains("symlink"), "{err}");
        assert!(
            fs::symlink_metadata(&project).is_err(),
            "nothing was captured"
        );

        // Nothing in between: captured
        fs::remove_file(&learnings).unwrap();
        fs::write(&learnings, "- a lesson\n").unwrap();
        assert_eq!(capture(&paths).unwrap(), Some(project.clone()));
        assert!(fs::read_to_string(&project).unwrap().contains("- a lesson"));
    }

    #[test]
    fn test_run_meta_backwards_compatible_without_closed_at() {
        let legacy_json = r#"{
            "slug": "legacy-run",
            "repo_name": "demo",
            "repo_root": "/tmp/demo",
            "worktree": "/tmp/demo/.orq/legacy-run",
            "branch": "orq/legacy-run",
            "runtime": "claude",
            "role": "worker",
            "account": null,
            "model": null,
            "effort": null,
            "mode": null,
            "hc_address": "t1",
            "hc_name": "legacy-run",
            "machine": null,
            "parent_terminal": null,
            "created_at": "2026-01-01T00:00:00Z",
            "prompt_file": "/tmp/runs/legacy-run/prompt.md",
            "report_file": "/tmp/runs/legacy-run/report.md",
            "learnings_file": "/tmp/runs/legacy-run/learnings.md",
            "tmp_dir": "/tmp/runs/legacy-run/tmp"
        }"#;

        let parsed: RunMeta = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.slug, "legacy-run");
        assert_eq!(parsed.closed_at, None);
    }

    #[test]
    fn test_format_learnings_entry_matches_expected_markdown() {
        let formatted = format_learnings_entry(
            "2026-12-17",
            "auth-fix",
            "agy",
            "worker",
            "- Token refresh requires mutex",
        );
        assert_eq!(
            formatted,
            "## 2026-12-17 — auth-fix (agy/worker)\n\n- Token refresh requires mutex\n"
        );
    }

    #[test]
    fn test_prune_tmp_preserves_dot_keep_file_and_prunes_binary() {
        let tmp = TempDir::new().unwrap();
        let dot_keep_file = tmp.path().join(".keep");
        fs::write(&dot_keep_file, vec![0u8; 70 * 1024]).unwrap();
        let small_text = tmp.path().join("ok.md");
        fs::write(&small_text, "hello world\n").unwrap();
        let nul_file = tmp.path().join("bin.dat");
        fs::write(&nul_file, b"abc\x00def").unwrap();

        let report = prune_tmp_dir(tmp.path()).unwrap();
        assert_eq!(report.pruned, 1);
        assert_eq!(report.kept, 2);
        assert!(dot_keep_file.exists());
        assert!(small_text.exists());
        assert!(!nul_file.exists());
    }
}
