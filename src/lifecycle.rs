use crate::hc::{HcClient, HcTerminalDetail, HcTerminalStatus};
use crate::paths::{Paths, validate_slug};
use crate::spawn::{RunMeta, utc_now_rfc3339, write_file_atomic_0600};
use anyhow::{Context, Result, bail};
use clap::Args;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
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

    /// Keep the Git worktree on disk (skips dirty-worktree removal)
    #[arg(long, conflicts_with = "delete_branch")]
    pub keep_worktree: bool,

    /// Delete the `orq/<slug>` Git branch after removing the worktree
    #[arg(long)]
    pub delete_branch: bool,

    /// Force removal even if the worktree has uncommitted changes (and force-delete branch with `--delete-branch`)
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
    pub learnings_captured: bool,
    pub learnings_target: Option<PathBuf>,
    pub pruned_files: usize,
    pub kept_files: usize,
    pub hc_killed: bool,
    pub hc_removed: bool,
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
            Some(dir) => load_run_meta_optional(paths, dir).ok().flatten(),
            None => None,
        };

        let detail = if meta.is_none() {
            get_hc_optional(hc, &term.address).ok().flatten()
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
        let Some(run_meta) = load_run_meta_optional(paths, &path).ok().flatten() else {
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
    validate_slug(slug)?;
    let run_dir = paths.run_dir(slug)?;
    let meta_file = run_dir.join("meta.json");

    let meta = load_run_meta_optional(paths, &run_dir)?;
    let hc_detail = get_hc_optional(hc, slug)?;

    if meta.is_none() && hc_detail.is_none() {
        bail!(
            "run '{slug}' not found: neither {} nor an hc terminal named '{slug}' exists",
            meta_file.display()
        );
    }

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

    let run_dir = paths.run_dir(&args.slug)?;
    ensure_runs_path_not_symlink(paths, &run_dir)?;

    let report_path = run_dir.join("report.md");
    let learnings_path = run_dir.join("learnings.md");

    if args.report {
        return read_regular_file(&report_path, "report");
    }
    if args.learnings {
        return read_regular_file(&learnings_path, "learnings");
    }
    if args.screen {
        return hc.read(&args.slug, args.lines);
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

    hc.read(&args.slug, args.lines)
}

/// Sends a follow-up message to a child terminal via `hc send`.
pub fn send_message(hc: &HcClient, args: &SendArgs) -> Result<()> {
    validate_slug(&args.slug)?;
    if args.message.trim().is_empty() {
        bail!("message cannot be empty");
    }
    hc.send(&args.slug, &args.message, args.force)
}

/// Safety-critical child lifecycle cleanup:
/// 1. Validate & load metadata (meta.json / hc get).
/// 2. Dirty-worktree guard BEFORE any mutation.
/// 3. Capture learnings.md -> <config_dir>/projects/<repo>.learnings.md (idempotent).
/// 4. Prune heavy/binary files from runs/<slug>/tmp/ without following symlinks, preserving tmp/.keep.
/// 5. Stop & remove hc terminal (`hc kill` + retry `hc rm`).
/// 6. Remove Git worktree (unless `--keep-worktree`) and preserve branch unless `--delete-branch`.
/// 7. Record `closed_at` in `meta.json`.
pub fn close_run(paths: &Paths, hc: &HcClient, args: &CloseArgs) -> Result<CloseResult> {
    // 1. Validate slug and resolve metadata
    validate_slug(&args.slug)?;
    let run_dir = paths.run_dir(&args.slug)?;
    let meta_file = run_dir.join("meta.json");

    let mut meta = load_run_meta_optional(paths, &run_dir)?;
    let hc_detail = get_hc_optional(hc, &args.slug)?;

    if meta.is_none() && hc_detail.is_none() {
        bail!(
            "run '{}' not found: neither {} nor an hc terminal named '{}' exists",
            args.slug,
            meta_file.display(),
            args.slug
        );
    }

    let worktree = meta
        .as_ref()
        .map(|m| m.worktree.clone())
        .or_else(|| worktree_from_hc(hc_detail.as_ref()));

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

    // 2. Dirty-worktree guard BEFORE any mutation
    if !args.keep_worktree
        && !args.force
        && let Some(wt) = worktree.as_deref()
        && wt.is_dir()
    {
        let dirty_count = check_worktree_dirty_count(wt).with_context(|| {
            format!(
                "failed to check git status for worktree {} before closing '{}'",
                wt.display(),
                args.slug
            )
        })?;
        if dirty_count > 0 {
            bail!(
                "refusing to close '{}': worktree {} has {} uncommitted file(s); commit or stash changes first, or pass --force (or --keep-worktree)",
                args.slug,
                wt.display(),
                dirty_count
            );
        }
    }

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
    let (pruned_files, kept_files) = prune_tmp_dir(&tmp_dir)?;

    // 5. Stop and remove hc terminal
    let (hc_killed, hc_removed) = stop_and_remove_hc(hc, &args.slug, hc_detail.as_ref())?;

    // 6. Remove Git worktree (unless --keep-worktree) and optionally delete branch
    let mut worktree_removed = false;
    if !args.keep_worktree
        && let (Some(wt), Some(rr)) = (worktree.as_deref(), repo_root.as_deref())
        && rr.is_dir()
    {
        if wt.exists() {
            remove_git_worktree(rr, wt, args.force)?;
            worktree_removed = true;
        } else if args.delete_branch {
            let _ = Command::new("git")
                .arg("-C")
                .arg(rr)
                .args(["worktree", "prune"])
                .output();
        }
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

    // 7. Record closed_at in meta.json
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
        learnings_captured,
        learnings_target,
        pruned_files,
        kept_files,
        hc_killed,
        hc_removed,
        worktree_removed,
        worktree_kept: args.keep_worktree,
        branch,
        branch_deleted,
    })
}

pub fn format_close_summary(res: &CloseResult) -> String {
    let mut out = String::new();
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
    let _ = writeln!(
        out,
        "  hc:        killed={}, removed={}",
        res.hc_killed, res.hc_removed
    );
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

fn ensure_runs_path_not_symlink(paths: &Paths, run_dir: &Path) -> Result<()> {
    let runs_dir = paths.runs_dir();
    if let Ok(meta) = fs::symlink_metadata(&runs_dir) {
        if meta.file_type().is_symlink() {
            bail!(
                "refusing to use symlinked runs directory: {}",
                runs_dir.display()
            );
        }
        if !meta.is_dir() {
            bail!(
                "runs path exists and is not a directory: {}",
                runs_dir.display()
            );
        }
    }
    if let Ok(meta) = fs::symlink_metadata(run_dir) {
        if meta.file_type().is_symlink() {
            bail!(
                "refusing to use symlinked run directory: {}",
                run_dir.display()
            );
        }
        if !meta.is_dir() {
            bail!(
                "run path exists and is not a directory: {}",
                run_dir.display()
            );
        }
    }
    Ok(())
}

fn load_run_meta_optional(paths: &Paths, run_dir: &Path) -> Result<Option<RunMeta>> {
    ensure_runs_path_not_symlink(paths, run_dir)?;
    let meta_file = run_dir.join("meta.json");
    match fs::symlink_metadata(&meta_file) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to read symlinked metadata file: {}",
                    meta_file.display()
                );
            }
            if !meta.is_file() {
                bail!(
                    "metadata path exists and is not a regular file: {}",
                    meta_file.display()
                );
            }
            let raw = fs::read_to_string(&meta_file)
                .with_context(|| format!("failed to read metadata file {}", meta_file.display()))?;
            let parsed: RunMeta = serde_json::from_str(&raw).with_context(|| {
                format!("failed to parse metadata file {}", meta_file.display())
            })?;
            Ok(Some(parsed))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err)
            .with_context(|| format!("failed to inspect metadata file {}", meta_file.display())),
    }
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

fn get_hc_optional(hc: &HcClient, target: &str) -> Result<Option<HcTerminalDetail>> {
    match hc.get(target) {
        Ok(detail) => Ok(Some(detail)),
        Err(err) if is_hc_not_found_error(&err) => Ok(None),
        Err(err) => Err(err),
    }
}

fn is_hc_not_found_error(err: &anyhow::Error) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    if msg.contains("failed to execute ") || msg.contains("failed to parse ") {
        return false;
    }
    msg.contains("not found")
        || msg.contains("no such")
        || msg.contains("does not exist")
        || msg.contains("unknown terminal")
        || msg.contains("no terminal")
}

fn worktree_from_hc(detail: Option<&HcTerminalDetail>) -> Option<PathBuf> {
    detail.and_then(|d| {
        d.labels
            .get("worktree")
            .map(PathBuf::from)
            .or_else(|| d.cwd.as_deref().map(PathBuf::from))
    })
}

fn derive_repo_root_from_worktree(worktree: &Path) -> Option<PathBuf> {
    if !worktree.is_dir() {
        return None;
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["rev-parse", "--git-common-dir"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let common_dir = if raw.is_absolute() {
        raw
    } else {
        worktree.join(raw)
    };
    let canonical = fs::canonicalize(&common_dir).unwrap_or(common_dir);
    if canonical.file_name().and_then(|n| n.to_str()) == Some(".git") {
        canonical.parent().map(Path::to_path_buf)
    } else {
        None
    }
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

fn check_worktree_dirty_count(worktree: &Path) -> Result<usize> {
    let output = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["status", "--porcelain"])
        .output()
        .with_context(|| format!("failed to run `git status` in {}", worktree.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!(
            "`git -C {} status --porcelain` failed: {stderr}",
            worktree.display()
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.lines().filter(|l| !l.trim().is_empty()).count())
}

fn inspect_git_worktree(worktree: &Path) -> Option<GitWorktreeStatus> {
    let changed_files = check_worktree_dirty_count(worktree).ok()?;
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

    let content = fs::read_to_string(learnings_file)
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
    let existing_bytes = match fs::symlink_metadata(&target_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to write symlinked project learnings file: {}",
                    target_path.display()
                );
            }
            if !meta.is_file() {
                bail!(
                    "project learnings path exists and is not a regular file: {}",
                    target_path.display()
                );
            }
            fs::read(&target_path).with_context(|| {
                format!(
                    "failed to read project learnings file {}",
                    target_path.display()
                )
            })?
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect project learnings file {}",
                    target_path.display()
                )
            });
        }
    };

    let today = &utc_now_rfc3339()[..10];
    let entry = format_learnings_entry(today, slug, runtime, role, trimmed);

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&target_path)
        .with_context(|| {
            format!(
                "failed to open project learnings file {} for appending",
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
            DirBuilder::new()
                .mode(0o700)
                .create(&projects_dir)
                .with_context(|| {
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

fn prune_tmp_dir(tmp_dir: &Path) -> Result<(usize, usize)> {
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
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect tmp directory {}", tmp_dir.display()));
        }
    }

    let mut pruned = 0usize;
    let mut kept = 0usize;
    prune_dir_recursive(tmp_dir, true, &mut pruned, &mut kept)?;
    Ok((pruned, kept))
}

fn prune_dir_recursive(
    dir: &Path,
    is_tmp_root: bool,
    pruned: &mut usize,
    kept: &mut usize,
) -> Result<()> {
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
                *kept += 1;
            } else if meta.file_type().is_dir() {
                *kept += count_regular_files_no_follow(&path)?;
            }
            continue;
        }

        if meta.file_type().is_symlink() {
            // Unlink symlink directly without ever following or touching its target
            fs::remove_file(&path)
                .with_context(|| format!("failed to unlink symlink {}", path.display()))?;
            *pruned += 1;
            continue;
        }

        if meta.file_type().is_dir() {
            prune_dir_recursive(&path, false, pruned, kept)?;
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
                *pruned += 1;
            } else {
                *kept += 1;
            }
            continue;
        }

        // Remove non-regular entries (FIFOs, sockets) without opening them
        fs::remove_file(&path)
            .with_context(|| format!("failed to remove special file {}", path.display()))?;
        *pruned += 1;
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

fn stop_and_remove_hc(
    hc: &HcClient,
    slug: &str,
    hc_detail: Option<&HcTerminalDetail>,
) -> Result<(bool, bool)> {
    let Some(detail) = hc_detail else {
        return Ok((false, false));
    };

    let is_finished = detail.state.as_deref() == Some("finished");
    let killed = if is_finished {
        false
    } else {
        hc.kill(slug)?;
        true
    };

    let removed = rm_hc_with_retry(hc, slug)?;
    Ok((killed, removed))
}

fn rm_hc_with_retry(hc: &HcClient, slug: &str) -> Result<bool> {
    let mut last_err = None;
    for attempt in 0..HC_RM_MAX_ATTEMPTS {
        match hc.rm(slug) {
            Ok(()) => return Ok(true),
            Err(err) if is_hc_not_found_error(&err) => return Ok(false),
            Err(err) => {
                last_err = Some(err);
                if attempt + 1 < HC_RM_MAX_ATTEMPTS {
                    let delay = HC_RM_RETRY_BASE_MS * (attempt as u64 + 1);
                    std::thread::sleep(Duration::from_millis(delay));
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("`{} rm {slug}` failed", hc.bin())))
}

fn remove_git_worktree(repo_root: &Path, worktree: &Path, force: bool) -> Result<()> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo_root).args(["worktree", "remove"]);
    if force {
        cmd.arg("--force");
    }
    cmd.arg(worktree);

    let output = cmd.output().with_context(|| {
        format!(
            "failed to run `git worktree remove` for {} in {}",
            worktree.display(),
            repo_root.display()
        )
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!(
            "`git -C {} worktree remove {}` failed: {stderr}",
            repo_root.display(),
            worktree.display()
        );
    }
    Ok(())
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
    use tempfile::TempDir;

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
    fn test_is_hc_not_found_error_distinguishes_missing_terminal_from_exec_errors() {
        assert!(is_hc_not_found_error(&anyhow::anyhow!(
            "`hc get` failed (exit status: 1): terminal 'foo' not found"
        )));
        assert!(is_hc_not_found_error(&anyhow::anyhow!(
            "`hc get` failed (exit status: 1): no such terminal"
        )));
        assert!(!is_hc_not_found_error(&anyhow::anyhow!(
            "failed to execute `hc get`: No such file or directory"
        )));
        assert!(!is_hc_not_found_error(&anyhow::anyhow!(
            "failed to parse `hc get foo` JSON output"
        )));
        assert!(!is_hc_not_found_error(&anyhow::anyhow!(
            "`hc get` failed (exit status: 1): connection refused"
        )));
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

        let (pruned, kept) = prune_tmp_dir(tmp.path()).unwrap();
        assert_eq!(pruned, 1);
        assert_eq!(kept, 2);
        assert!(dot_keep_file.exists());
        assert!(small_text.exists());
        assert!(!nul_file.exists());
    }
}
