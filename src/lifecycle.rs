use crate::hc::{HcClient, HcTerminalDetail, HcTerminalStatus, HcTerminalSummary};
use crate::paths::{Paths, validate_slug};
use crate::spawn::{RunMeta, utc_now_rfc3339, write_file_atomic_0600};
use anyhow::{Context, Result, bail};
use clap::Args;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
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

    /// Keep the Git worktree on disk (skips worktree removal, dirty check, and nested worktree/.orq/ checks; open child runs still block)
    #[arg(long, conflicts_with = "delete_branch")]
    pub keep_worktree: bool,

    /// Delete the `orq/<slug>` Git branch after removing the worktree
    #[arg(long)]
    pub delete_branch: bool,

    /// Discard this run's own uncommitted changes (and force-delete branch with `--delete-branch`); never overrides open child runs or nested worktrees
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
/// 2. Open-child & nested-worktree guards BEFORE any mutation (`--force` never skips these;
///    `--keep-worktree` skips only the nested worktree/.orq/ checks).
/// 3. Dirty-worktree guard for this run's own uncommitted changes BEFORE any mutation.
/// 4. Capture learnings.md -> <config_dir>/projects/<repo>.learnings.md (idempotent).
/// 5. Prune heavy/binary files from runs/<slug>/tmp/ without following symlinks, preserving tmp/.keep.
/// 6. Stop & remove hc terminal (`hc kill` + retry `hc rm`).
/// 7. Remove Git worktree (unless `--keep-worktree`) and preserve branch unless `--delete-branch`.
/// 8. Record `closed_at` in `meta.json`.
pub fn close_run(paths: &Paths, hc: &HcClient, args: &CloseArgs) -> Result<CloseResult> {
    // 1. Validate slug and resolve metadata
    validate_slug(&args.slug)?;
    let run_dir = paths.run_dir(&args.slug)?;
    let meta_file = run_dir.join("meta.json");

    let mut meta = load_run_meta_optional(paths, &run_dir)?;
    let hc_detail = get_hc_optional(hc, &args.slug).with_context(|| {
        format!(
            "refusing to close '{}': cannot reach `{}` to check terminal and open child runs",
            args.slug,
            hc.bin()
        )
    })?;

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

    // 2. Open-child & nested-worktree guards BEFORE any mutation (`--force` never skips these)
    check_close_children_and_nested_worktrees(
        paths,
        hc,
        &args.slug,
        meta.as_ref(),
        hc_detail.as_ref(),
        worktree.as_deref(),
        repo_root.as_deref(),
        args.keep_worktree,
    )?;

    // 3. Dirty-worktree guard for this run's own changes BEFORE any mutation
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
                "refusing to close '{}': worktree {} has {} uncommitted file(s); commit or stash changes first, or pass --force to discard this run's own changes (or --keep-worktree)",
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

struct CloseBlocker {
    detail: String,
    action: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GitWorktreeEntry {
    path: PathBuf,
    branch: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn check_close_children_and_nested_worktrees(
    paths: &Paths,
    hc: &HcClient,
    slug: &str,
    meta: Option<&RunMeta>,
    hc_detail: Option<&HcTerminalDetail>,
    worktree: Option<&Path>,
    repo_root: Option<&Path>,
    keep_worktree: bool,
) -> Result<()> {
    // Always query `hc` and fail closed if it cannot be reached: never assume there are no children.
    let galaxy_live = hc.ls(false, &[("galaxy", "1")]).with_context(|| {
        format!(
            "refusing to close '{slug}': cannot reach `{}` to verify there are no live child runs",
            hc.bin()
        )
    })?;
    let all_terminals = hc.ls(true, &[]).with_context(|| {
        format!(
            "refusing to close '{slug}': cannot reach `{}` to inspect terminal parent chains",
            hc.bin()
        )
    })?;

    let all_metas = load_all_run_metas(paths)?;
    let mut blockers: Vec<CloseBlocker> = Vec::new();
    let mut seen_child_slugs: HashSet<String> = HashSet::new();

    let leader_addr: Option<&str> = hc_detail
        .map(|d| d.address.as_str())
        .filter(|a| !a.is_empty())
        .or_else(|| meta.and_then(|m| (!m.hc_address.is_empty()).then_some(m.hc_address.as_str())));

    let leader_created_secs: Option<i64> = meta
        .and_then(|m| crate::map::parse_rfc3339_unix_secs(&m.created_at))
        .or_else(|| {
            hc_detail
                .and_then(|d| d.created_ms)
                .map(|ms| ms.div_euclid(1000))
        });

    let leader_closed_secs: Option<i64> = meta
        .and_then(|m| m.closed_at.as_deref())
        .and_then(crate::map::parse_rfc3339_unix_secs);

    // If the leader's terminal is gone from `hc` and another terminal currently holds the same
    // address, `hc` has reused that address.
    let addr_reused_by: Option<&HcTerminalSummary> = match (hc_detail, leader_addr) {
        (None, Some(addr)) => all_terminals
            .iter()
            .find(|t| t.address == addr && t.name != slug),
        _ => None,
    };

    // 1. Open child runs (never skipped by `--force` or `--keep-worktree`).
    if let Some(addr) = leader_addr {
        if addr_reused_by.is_none() {
            let mut parent_of: HashMap<&str, &str> = HashMap::new();
            for t in all_terminals.iter().chain(galaxy_live.iter()) {
                if let Some(parent) = t.parent.as_deref().filter(|p| !p.is_empty()) {
                    parent_of.entry(t.address.as_str()).or_insert(parent);
                }
            }

            for t in &galaxy_live {
                if t.state.as_deref() == Some("finished") {
                    continue;
                }
                if t.address == addr || (!t.name.is_empty() && t.name == slug) {
                    continue;
                }
                if !parent_chain_reaches(t.parent.as_deref(), addr, &parent_of) {
                    continue;
                }

                let child_created_secs = terminal_created_secs(t, &all_metas);
                if is_timestamp_outside_leader_window(
                    child_created_secs,
                    leader_created_secs,
                    leader_closed_secs,
                ) {
                    continue;
                }

                if !t.name.is_empty() {
                    seen_child_slugs.insert(t.name.clone());
                    blockers.push(CloseBlocker {
                        detail: format!(
                            "open child run '{}' (live hc terminal {}, parent chain reaches {})",
                            t.name, t.address, addr
                        ),
                        action: format!(
                            "review/merge its work and run `vesapa-galaxy close {}` first",
                            t.name
                        ),
                    });
                } else {
                    blockers.push(CloseBlocker {
                        detail: format!(
                            "open child terminal {} (live galaxy=1 terminal, parent chain reaches {})",
                            t.address, addr
                        ),
                        action: format!(
                            "inspect and stop/remove it (`hc kill {} && hc rm {}`) first",
                            t.address, t.address
                        ),
                    });
                }
            }
        }

        let holder_created_secs = addr_reused_by.and_then(|h| terminal_created_secs(h, &all_metas));

        for (child_slug, child_meta) in &all_metas {
            if child_slug == slug || seen_child_slugs.contains(child_slug) {
                continue;
            }
            if child_meta.closed_at.is_some() {
                continue;
            }
            if child_meta.parent_terminal.as_deref() != Some(addr) {
                continue;
            }

            let child_created_secs = crate::map::parse_rfc3339_unix_secs(&child_meta.created_at);
            if is_timestamp_outside_leader_window(
                child_created_secs,
                leader_created_secs,
                leader_closed_secs,
            ) {
                continue;
            }

            if addr_reused_by.is_some() {
                let belongs_to_reused_holder = all_terminals.iter().any(|t| {
                    t.address == child_meta.hc_address && t.parent.as_deref() == Some(addr)
                }) || match (holder_created_secs, child_created_secs)
                {
                    (Some(ht), Some(ct)) => ct >= ht,
                    _ => false,
                };
                if belongs_to_reused_holder {
                    continue;
                }
            }

            seen_child_slugs.insert(child_slug.clone());
            let meta_path = paths.runs_dir().join(child_slug).join("meta.json");
            blockers.push(CloseBlocker {
                detail: format!(
                    "open child run '{}' (unclosed run metadata at {}, parent_terminal={})",
                    child_slug,
                    meta_path.display(),
                    addr
                ),
                action: format!(
                    "review/merge its work and run `vesapa-galaxy close {}` first",
                    child_slug
                ),
            });
        }
    }

    // 2. Nested registered git worktrees and non-empty `.orq/` inside the leader's worktree
    // (skipped only when `--keep-worktree` is passed; never skipped by `--force`).
    if !keep_worktree
        && let Some(wt) = worktree
        && wt.is_dir()
    {
        let canonical_wt = canonicalize_best_effort(wt);
        let nested_worktrees = list_nested_git_worktrees(wt, &canonical_wt, repo_root)
            .with_context(|| {
                format!(
                    "refusing to close '{slug}': failed to inspect git worktrees under {}",
                    wt.display()
                )
            })?;

        for entry in &nested_worktrees {
            let canonical_entry = canonicalize_best_effort(&entry.path);
            let matched_run = all_metas.iter().find_map(|(run_slug, run_meta)| {
                let run_wt = canonicalize_best_effort(&run_meta.worktree);
                (run_wt == canonical_entry || run_meta.worktree == entry.path)
                    .then_some(run_slug.as_str())
            });
            let branch_desc = entry
                .branch
                .as_deref()
                .map(|b| format!("branch {b}"))
                .unwrap_or_else(|| "detached HEAD".to_string());
            if let Some(kid_slug) = matched_run {
                blockers.push(CloseBlocker {
                    detail: format!(
                        "nested git worktree at {} (run '{kid_slug}', {branch_desc})",
                        entry.path.display()
                    ),
                    action: format!(
                        "run `vesapa-galaxy close {kid_slug}` or `git worktree remove {}` first (or pass `--keep-worktree` to keep '{slug}'s worktree)",
                        entry.path.display()
                    ),
                });
            } else {
                blockers.push(CloseBlocker {
                    detail: format!(
                        "nested git worktree at {} ({branch_desc})",
                        entry.path.display()
                    ),
                    action: format!(
                        "remove it with `git worktree remove {}` first (or pass `--keep-worktree` to keep '{slug}'s worktree)",
                        entry.path.display()
                    ),
                });
            }
        }

        check_non_empty_orq_dir(wt, slug, &mut blockers)?;
    }

    if !blockers.is_empty() {
        let mut msg = format!(
            "refusing to close '{slug}': {} blocking item(s) belong to other work:\n",
            blockers.len()
        );
        for b in &blockers {
            let _ = writeln!(msg, "  - {}: {}", b.detail, b.action);
        }
        let _ = write!(
            msg,
            "Note: `--force` only discards '{slug}'s own uncommitted changes, not the work of children or nested worktrees."
        );
        bail!("{msg}");
    }

    Ok(())
}

fn terminal_created_secs(
    term: &HcTerminalSummary,
    all_metas: &BTreeMap<String, RunMeta>,
) -> Option<i64> {
    if let Some(ms) = term.created_ms {
        return Some(ms.div_euclid(1000));
    }
    if !term.name.is_empty()
        && let Some(m) = all_metas.get(&term.name)
        && m.hc_address == term.address
    {
        return crate::map::parse_rfc3339_unix_secs(&m.created_at);
    }
    None
}

fn is_timestamp_outside_leader_window(
    child_created_secs: Option<i64>,
    leader_created_secs: Option<i64>,
    leader_closed_secs: Option<i64>,
) -> bool {
    let Some(ct) = child_created_secs else {
        return false;
    };
    if let Some(lt) = leader_created_secs
        && ct < lt
    {
        return true;
    }
    if let Some(lclose) = leader_closed_secs
        && ct > lclose
    {
        return true;
    }
    false
}

fn parent_chain_reaches(
    start_parent: Option<&str>,
    target_addr: &str,
    parent_of: &HashMap<&str, &str>,
) -> bool {
    let mut visited = HashSet::new();
    let mut curr = start_parent.filter(|s| !s.is_empty());
    while let Some(addr) = curr {
        if addr == target_addr {
            return true;
        }
        if !visited.insert(addr) {
            break;
        }
        curr = parent_of.get(addr).copied();
    }
    false
}

fn load_all_run_metas(paths: &Paths) -> Result<BTreeMap<String, RunMeta>> {
    let mut metas = BTreeMap::new();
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
                return Ok(metas);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(metas),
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
        if let Some(run_meta) = load_run_meta_optional(paths, &path).ok().flatten() {
            metas.insert(dir_slug, run_meta);
        }
    }

    Ok(metas)
}

fn canonicalize_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let mut missing_components = Vec::new();
    let mut curr = path;
    while let Some(parent) = curr.parent() {
        if let Some(name) = curr.file_name() {
            missing_components.push(name.to_os_string());
        }
        if let Ok(canon_parent) = fs::canonicalize(parent) {
            let mut result = canon_parent;
            for comp in missing_components.into_iter().rev() {
                result.push(comp);
            }
            return result;
        }
        curr = parent;
    }
    path.to_path_buf()
}

fn list_nested_git_worktrees(
    worktree: &Path,
    canonical_wt: &Path,
    repo_root: Option<&Path>,
) -> Result<Vec<GitWorktreeEntry>> {
    let out = run_git_worktree_list(worktree).or_else(|wt_err| match repo_root {
        Some(rr) if rr.is_dir() && rr != worktree => run_git_worktree_list(rr),
        _ => Err(wt_err),
    })?;

    let entries = parse_git_worktree_list_porcelain_z(&out);
    let mut nested = Vec::new();
    for entry in entries {
        let canonical_entry = canonicalize_best_effort(&entry.path);
        if canonical_entry == canonical_wt || entry.path == worktree {
            continue;
        }
        if canonical_entry.starts_with(canonical_wt)
            || entry.path.starts_with(worktree)
            || entry.path.starts_with(canonical_wt)
        {
            nested.push(entry);
        }
    }
    nested.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(nested)
}

fn run_git_worktree_list(dir: &Path) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["worktree", "list", "--porcelain", "-z"])
        .output()
        .with_context(|| format!("failed to run `git worktree list` in {}", dir.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!(
            "`git -C {} worktree list --porcelain -z` failed: {stderr}",
            dir.display()
        );
    }
    Ok(output.stdout)
}

fn parse_git_worktree_list_porcelain_z(raw: &[u8]) -> Vec<GitWorktreeEntry> {
    let mut entries = Vec::new();
    let mut current: Option<GitWorktreeEntry> = None;

    for record in raw.split(|&b| b == 0) {
        if record.is_empty() {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            continue;
        }
        let text = String::from_utf8_lossy(record);
        if let Some(path) = text.strip_prefix("worktree ") {
            if let Some(prev) = current.take() {
                entries.push(prev);
            }
            current = Some(GitWorktreeEntry {
                path: PathBuf::from(path),
                branch: None,
            });
        } else if let Some(branch_ref) = text.strip_prefix("branch ")
            && let Some(entry) = current.as_mut()
        {
            let short = branch_ref
                .strip_prefix("refs/heads/")
                .unwrap_or(branch_ref)
                .to_string();
            entry.branch = Some(short);
        }
    }

    if let Some(entry) = current {
        entries.push(entry);
    }

    entries
}

fn check_non_empty_orq_dir(
    worktree: &Path,
    slug: &str,
    blockers: &mut Vec<CloseBlocker>,
) -> Result<()> {
    let orq_dir = worktree.join(".orq");
    match fs::symlink_metadata(&orq_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                blockers.push(CloseBlocker {
                    detail: format!("symlinked .orq path inside worktree at {}", orq_dir.display()),
                    action: format!(
                        "inspect and remove {} first (or pass `--keep-worktree` to keep '{slug}'s worktree)",
                        orq_dir.display()
                    ),
                });
                return Ok(());
            }
            if !meta.is_dir() {
                return Ok(());
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect nested .orq directory {} before closing '{slug}'",
                    orq_dir.display()
                )
            });
        }
    }

    let mut names: Vec<String> = Vec::new();
    let entries = fs::read_dir(&orq_dir)
        .with_context(|| format!("failed to read nested .orq directory {}", orq_dir.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| {
            format!(
                "failed to read entry in nested .orq directory {}",
                orq_dir.display()
            )
        })?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();

    if !names.is_empty() {
        blockers.push(CloseBlocker {
            detail: format!(
                "non-empty .orq/ directory at {} (entries: {})",
                orq_dir.display(),
                names.join(", ")
            ),
            action: format!(
                "close any child runs inside it and remove leftover files from {} first (or pass `--keep-worktree` to keep '{slug}'s worktree)",
                orq_dir.display()
            ),
        });
    }

    Ok(())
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

    #[test]
    fn test_parent_chain_reaches_direct_nested_and_breaks_cycles() {
        let mut parent_of = HashMap::new();
        parent_of.insert("t2", "t1");
        parent_of.insert("t3", "t2");
        parent_of.insert("t4", "t5");
        parent_of.insert("t5", "t4");
        parent_of.insert("t6", "t6");

        assert!(parent_chain_reaches(Some("t1"), "t1", &parent_of));
        assert!(parent_chain_reaches(Some("t2"), "t1", &parent_of));
        assert!(parent_chain_reaches(Some("t3"), "t1", &parent_of));
        assert!(!parent_chain_reaches(Some("t4"), "t1", &parent_of));
        assert!(!parent_chain_reaches(Some("t6"), "t1", &parent_of));
        assert!(!parent_chain_reaches(None, "t1", &parent_of));
        assert!(!parent_chain_reaches(Some(""), "t1", &parent_of));
    }

    #[test]
    fn test_parse_git_worktree_list_porcelain_z_handles_branches_and_detached() {
        let raw = b"worktree /tmp/repo\0HEAD aaa\0branch refs/heads/main\0\0worktree /tmp/repo/.orq/lead\0HEAD bbb\0branch refs/heads/orq/lead\0\0worktree /tmp/repo/.orq/lead/.orq/kid\0HEAD ccc\0detached\0\0";
        let parsed = parse_git_worktree_list_porcelain_z(raw);
        assert_eq!(
            parsed,
            vec![
                GitWorktreeEntry {
                    path: PathBuf::from("/tmp/repo"),
                    branch: Some("main".to_string()),
                },
                GitWorktreeEntry {
                    path: PathBuf::from("/tmp/repo/.orq/lead"),
                    branch: Some("orq/lead".to_string()),
                },
                GitWorktreeEntry {
                    path: PathBuf::from("/tmp/repo/.orq/lead/.orq/kid"),
                    branch: None,
                },
            ]
        );
    }

    #[test]
    fn test_timestamp_window_prevents_address_reuse_false_matches() {
        // Older run from before leader existed -> outside window (skip)
        assert!(is_timestamp_outside_leader_window(
            Some(999),
            Some(1000),
            None
        ));
        // Same second or after leader creation -> inside window (match)
        assert!(!is_timestamp_outside_leader_window(
            Some(1000),
            Some(1000),
            None
        ));
        assert!(!is_timestamp_outside_leader_window(
            Some(1050),
            Some(1000),
            None
        ));
        // Created after leader already closed -> outside window (skip)
        assert!(is_timestamp_outside_leader_window(
            Some(1201),
            Some(1000),
            Some(1200)
        ));
        // Missing timestamps -> fail safe (inside window)
        assert!(!is_timestamp_outside_leader_window(None, Some(1000), None));
        assert!(!is_timestamp_outside_leader_window(Some(900), None, None));
    }
}
