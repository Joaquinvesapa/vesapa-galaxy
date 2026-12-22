//! The local Git history of the brain. It has the notes, the instructions and the settings, and
//! nothing else of that folder: what is not in `KEPT` never gets in by itself. Nothing is pushed.

use crate::guard;
use crate::hc::output_with_deadline;
use crate::paths::Paths;
use crate::spawn::ensure_private_dir;
use crate::worktree::canonical;
use anyhow::{Context, Result, bail};
use clap::Args;
use serde::Serialize;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

/// Notes and instructions in any folder, the settings, and those of the private logs.
const KEPT: &[&str] = &[
    ":(glob)**/*.md",
    ":(glob)config.toml",
    ":(glob)tasks/**/*.toml",
];

/// So that `git add .` by hand does not take them either.
const EXCLUDED: &str = "token\n*.lock\n.*.tmp.*\n";

const GIT_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Args)]
pub struct BrainSaveArgs {
    /// What changed, in one line
    #[arg(short, long, default_value = "Update the notes")]
    pub message: String,

    /// Output structured JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SavedNotes {
    pub config_dir: PathBuf,
    /// `None` if nothing had changed.
    pub commit: Option<String>,
    pub files: Vec<PathBuf>,
}

/// Commits what changed in the notes. The first time, it creates the repository.
pub fn save(paths: &Paths, message: &str) -> Result<SavedNotes> {
    let message = message.trim();
    if message.is_empty() {
        bail!("--message is empty: say what changed");
    }
    let dir = &paths.config_dir;
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => bail!("refusing to use {}: it is not a real folder", dir.display()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => bail!(
            "there are no notes in {}; run `vesapa-galaxy brain init` first",
            dir.display()
        ),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to inspect {}", dir.display()));
        }
    }
    fs::create_dir_all(&paths.data_dir)
        .with_context(|| format!("failed to create {}", paths.data_dir.display()))?;
    ensure_private_dir(&paths.locks_dir())?;
    let _lock = guard::lock_file(&paths.locks_dir().join("notes.lock"))?;

    if !has_history(dir)? {
        create_history(dir)?;
    }
    git(dir, &["symbolic-ref", "--quiet", "HEAD"], &[])
        .with_context(|| format!("the history of {} is not on a branch", dir.display()))?;

    let (changed, to_add) = changes(dir)?;
    let commit = if changed.is_empty() {
        None
    } else {
        let done = if to_add.is_empty() {
            Ok(Vec::new())
        } else {
            git(dir, &["--literal-pathspecs", "add", "--all"], &to_add)
        }
        .and_then(|_| {
            git(
                dir,
                &[
                    "--literal-pathspecs",
                    "commit",
                    "--quiet",
                    "--no-gpg-sign",
                    "-m",
                    message,
                ],
                &changed,
            )
        });
        if let Err(err) = done {
            let _ = git(dir, &["--literal-pathspecs", "reset", "--quiet"], &changed);
            return Err(err);
        }
        let head = git(dir, &["rev-parse", "HEAD"], &[])?;
        Some(String::from_utf8_lossy(&head).trim().to_string())
    };
    Ok(SavedNotes {
        config_dir: dir.clone(),
        commit,
        files: changed,
    })
}

/// `save`, for the commands that write notes on the way to something else: a problem with the
/// history never makes them fail.
pub fn save_or_warn(paths: &Paths, message: &str) {
    if inside_other_repository(&paths.config_dir) {
        return;
    }
    if let Err(err) = save(paths, message) {
        eprintln!(
            "warning: the notes are written, but their history was not updated: {err:#}. Run `vesapa-galaxy brain save` to try again."
        );
    }
}

pub fn format_saved(saved: &SavedNotes) -> String {
    match &saved.commit {
        None => "Nothing new in the notes\n".to_string(),
        Some(commit) => {
            let mut out = format!("Saved {}\n", commit.get(..10).unwrap_or(commit));
            for file in &saved.files {
                out.push_str(&format!("  {}\n", file.display()));
            }
            out
        }
    }
}

/// With its own history, the folder of the notes looks like a project to Git.
pub(crate) fn refuse_as_project(paths: &Paths, repo_root: &Path) -> Result<()> {
    if canonical(repo_root) == canonical(&paths.config_dir) {
        bail!(
            "{} is the folder of the notes, not a project: pass the project with --repo",
            repo_root.display()
        );
    }
    Ok(())
}

fn has_history(dir: &Path) -> Result<bool> {
    let git_dir = dir.join(".git");
    match fs::symlink_metadata(&git_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            bail!("refusing to use symlinked {}", git_dir.display())
        }
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", git_dir.display())),
    }
}

/// True if the folder is part of a larger repository, such as one of settings: its history is that one.
fn inside_other_repository(dir: &Path) -> bool {
    matches!(has_history(dir), Ok(false))
        && git(dir, &["rev-parse", "--show-toplevel"], &[]).is_ok()
}

fn create_history(dir: &Path) -> Result<()> {
    if inside_other_repository(dir) {
        bail!(
            "{} is inside another Git repository: commit the notes there",
            dir.display()
        );
    }
    // Without the hooks of a template of the user
    git(
        dir,
        &["init", "--quiet", "--initial-branch=main", "--template="],
        &[],
    )?;
    let info = dir.join(".git/info");
    fs::create_dir_all(&info).with_context(|| format!("failed to create {}", info.display()))?;
    let exclude = info.join("exclude");
    fs::write(&exclude, EXCLUDED).with_context(|| format!("failed to write {}", exclude.display()))
}

/// Every kept file that differs from the last commit, and those of them that are not staged yet.
fn changes(dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut args = vec![
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--no-renames",
        "--",
    ];
    args.extend(KEPT);
    let raw = git(dir, &args, &[])?;
    let mut changed = Vec::new();
    let mut to_add = Vec::new();
    for record in raw.split(|&byte| byte == 0) {
        let Some((marks, path)) = record.split_at_checked(3) else {
            continue;
        };
        let path = PathBuf::from(OsStr::from_bytes(path));
        if marks[1] != b' ' {
            to_add.push(path.clone());
        }
        changed.push(path);
    }
    Ok((changed, to_add))
}

/// Runs git on `dir` whatever the environment says, with the identity of the program.
fn git(dir: &Path, args: &[&str], files: &[PathBuf]) -> Result<Vec<u8>> {
    let mut cmd = Command::new("git");
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"] {
        cmd.env_remove(name);
    }
    for who in ["AUTHOR", "COMMITTER"] {
        cmd.env(format!("GIT_{who}_NAME"), "vesapa-galaxy")
            .env(format!("GIT_{who}_EMAIL"), "vesapa-galaxy@localhost");
    }
    cmd.arg("-C").arg(dir).args(args);
    if !files.is_empty() {
        cmd.arg("--").args(files);
    }
    let what = args.join(" ");
    let output: Output = output_with_deadline(cmd, GIT_TIMEOUT)
        .with_context(|| format!("failed to run `git {what}`"))?
        .with_context(|| {
            format!(
                "`git {what}` did not end within {} s",
                GIT_TIMEOUT.as_secs()
            )
        })?;
    if !output.status.success() {
        bail!(
            "`git {what}` failed in {}: {}{}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr).trim(),
            String::from_utf8_lossy(&output.stdout).trim()
        );
    }
    Ok(output.stdout)
}
