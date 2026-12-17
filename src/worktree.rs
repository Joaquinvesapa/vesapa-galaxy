//! What `spawn` and `close` need to know from git. Paths come one per git call or NUL-separated:
//! they are never split by line, since a path may contain line breaks.

use anyhow::{Context, Result, bail};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorktreeEntry {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub locked: bool,
}

pub(crate) fn git_stdout(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .with_context(|| {
            format!(
                "failed to run `git {}` in {}",
                args.join(" "),
                dir.display()
            )
        })?;
    if !output.status.success() {
        bail!(
            "`git -C {} {}` failed: {}",
            dir.display(),
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

/// Asks `git rev-parse` for exactly one path (`--show-toplevel`, `--git-dir`, `--git-common-dir`).
pub(crate) fn rev_parse_path(dir: &Path, flag: &str) -> Result<PathBuf> {
    let out = git_stdout(dir, &["rev-parse", flag])?;
    let raw = out.strip_suffix(b"\n").unwrap_or(&out);
    if raw.is_empty() {
        bail!(
            "`git -C {} rev-parse {flag}` returned nothing",
            dir.display()
        );
    }
    let path = dir.join(OsStr::from_bytes(raw));
    Ok(fs::canonicalize(&path).unwrap_or(path))
}

/// The commit `rev` names when read from `dir` (so `HEAD` is that worktree's own).
pub(crate) fn resolve_commit(dir: &Path, rev: &str) -> Result<String> {
    let out = git_stdout(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{rev}^{{commit}}"),
        ],
    )?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// The `core.worktree` recorded in a git directory: the checkout of a submodule.
fn recorded_checkout(git_dir: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["config", "--file"])
        .arg(git_dir.join("config"))
        .args(["--null", "--get", "core.worktree"])
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    let raw = out.stdout.strip_suffix(b"\0").unwrap_or(&out.stdout);
    fs::canonicalize(git_dir.join(OsStr::from_bytes(raw))).ok()
}

/// Resolves the main checkout root when it can be determined with certainty: the checkout itself
/// when it is not a linked worktree, the submodule's own checkout for a linked worktree of a
/// submodule, and the folder that holds a non-bare `.git` otherwise. `None` for bare repositories.
pub(crate) fn main_checkout(
    source_root: &Path,
    git_dir: &Path,
    git_common_dir: &Path,
) -> Option<PathBuf> {
    if git_dir == git_common_dir {
        return Some(source_root.to_path_buf());
    }
    if let Some(checkout) = recorded_checkout(git_common_dir) {
        return rev_parse_path(&checkout, "--git-common-dir")
            .is_ok_and(|common| common == git_common_dir)
            .then_some(checkout);
    }
    (git_common_dir.file_name() == Some(OsStr::new(".git")) && is_non_bare(git_common_dir))
        .then(|| git_common_dir.parent().map(Path::to_path_buf))
        .flatten()
}

fn is_non_bare(git_dir: &Path) -> bool {
    Command::new("git")
        .env_remove("GIT_WORK_TREE")
        .arg("--git-dir")
        .arg(git_dir)
        .args(["rev-parse", "--is-bare-repository"])
        .output()
        .is_ok_and(|out| out.status.success() && out.stdout.trim_ascii() == b"false")
}

/// Every worktree of the repository at `dir`; the first one is the main one.
pub(crate) fn list_worktrees(dir: &Path) -> Result<Vec<WorktreeEntry>> {
    git_stdout(dir, &["worktree", "list", "--porcelain", "-z"]).map(|raw| parse_worktrees(&raw))
}

fn parse_worktrees(raw: &[u8]) -> Vec<WorktreeEntry> {
    let mut entries: Vec<WorktreeEntry> = Vec::new();
    for record in raw.split(|&b| b == 0) {
        if let Some(path) = record.strip_prefix(b"worktree ") {
            entries.push(WorktreeEntry {
                path: PathBuf::from(OsString::from_vec(path.to_vec())),
                branch: None,
                locked: false,
            });
        } else if let Some(entry) = entries.last_mut() {
            if let Some(branch) = record.strip_prefix(b"branch ") {
                let branch = String::from_utf8_lossy(branch);
                entry.branch = Some(
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(&branch)
                        .to_string(),
                );
            } else if record == b"locked" || record.starts_with(b"locked ") {
                entry.locked = true;
            }
        }
    }
    entries
}

/// Number of uncommitted files, whatever the user's `status.*` settings hide.
pub(crate) fn dirty_count(worktree: &Path) -> Result<usize> {
    let out = git_stdout(
        worktree,
        &[
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
    )?;
    Ok(out.split(|&b| b == 0).filter(|r| !r.is_empty()).count())
}

/// Same test as `git worktree remove`, which then demands `--force`.
pub(crate) fn has_submodules(worktree: &Path) -> Result<bool> {
    if rev_parse_path(worktree, "--git-dir")?
        .join("modules")
        .is_dir()
    {
        return Ok(true);
    }
    let index = git_stdout(worktree, &["ls-files", "--stage", "-z"])?;
    Ok(index
        .split(|&b| b == 0)
        .any(|entry| entry.starts_with(b"160000 ")))
}

#[derive(Debug, Default)]
pub(crate) struct Scan {
    /// Folders below the root with their own `.git`, except the root's own submodules.
    pub checkouts: Vec<PathBuf>,
    /// Folders git could not empty.
    pub read_only: Vec<PathBuf>,
}

/// Walks everything below `root`, ignored folders included, without following symlinks. It only
/// lists folders, so a big `target/` costs little.
pub(crate) fn scan(root: &Path) -> Result<Scan> {
    let modules = rev_parse_path(root, "--git-dir")?.join("modules");
    let mut found = Scan::default();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            // Something may be building in there
            Err(err) if err.kind() == io::ErrorKind::NotFound && dir != root => continue,
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("failed to look inside {}", dir.display()));
            }
        };
        let mut subdirs = Vec::new();
        let mut has_git = false;
        let mut is_empty = true;
        for entry in entries {
            let entry = entry.with_context(|| format!("failed to list {}", dir.display()))?;
            is_empty = false;
            if entry.file_name() == ".git" {
                has_git = true;
            } else if entry.file_type().is_ok_and(|t| t.is_dir()) {
                subdirs.push(entry.path());
            }
        }
        if has_git && dir != root && !is_submodule_under(&dir, &modules) {
            found.checkouts.push(dir);
            continue;
        }
        if !is_empty
            && fs::symlink_metadata(&dir).is_ok_and(|m| m.permissions().mode() & 0o200 == 0)
        {
            found.read_only.push(dir);
        }
        pending.append(&mut subdirs);
    }
    found.checkouts.sort();
    found.read_only.sort();
    Ok(found)
}

/// The git directory a `.git` file points to.
fn linked_git_dir(checkout: &Path) -> Option<PathBuf> {
    let dot_git = checkout.join(".git");
    if !fs::symlink_metadata(&dot_git).ok()?.is_file() {
        return None;
    }
    let raw = fs::read(&dot_git).ok()?;
    let target = raw.strip_prefix(b"gitdir: ")?;
    let target = target.strip_suffix(b"\n").unwrap_or(target);
    fs::canonicalize(checkout.join(OsStr::from_bytes(target))).ok()
}

/// True for the one checkout of a submodule whose git directory is inside `modules`: not for a
/// linked worktree or a copy of it.
fn is_submodule_under(checkout: &Path, modules: &Path) -> bool {
    linked_git_dir(checkout).is_some_and(|git_dir| {
        git_dir.starts_with(modules)
            && !git_dir.join("commondir").exists()
            && recorded_checkout(&git_dir).is_some_and(|recorded| recorded == checkout)
    })
}

/// True when `checkout` is a linked worktree, which needs `git worktree repair` after being moved.
pub(crate) fn is_linked_worktree(checkout: &Path) -> bool {
    linked_git_dir(checkout).is_some_and(|git_dir| git_dir.join("commondir").exists())
}

/// Removes exactly this worktree. If its folder is already gone, git only forgets it: unlike
/// `git worktree prune`, that leaves alone other worktrees whose folder is missing right now.
pub(crate) fn remove(repo: &Path, worktree: &Path, force: bool) -> Result<()> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo).args(["worktree", "remove"]);
    if force {
        cmd.arg("--force");
    }
    let output = cmd.arg(worktree).output().with_context(|| {
        format!(
            "failed to run `git worktree remove` for {} in {}",
            worktree.display(),
            repo.display()
        )
    })?;
    if !output.status.success() {
        bail!(
            "`git -C {} worktree remove {}` failed: {}",
            quote(repo),
            quote(worktree),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Resolves symlinks in the part of `path` that exists.
pub(crate) fn canonical(path: &Path) -> PathBuf {
    if let Ok(found) = fs::canonicalize(path) {
        return found;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
            canonical(parent).join(name)
        }
        _ => path.to_path_buf(),
    }
}

/// `path` as one word for the shell (Bash, Zsh and Fish), ready to paste.
pub(crate) fn quote(path: &Path) -> String {
    let text = path.to_string_lossy();
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+=@%,:".contains(c))
    {
        return text.into_owned();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_worktrees_handles_branches_detached_locked_and_newlines() {
        let raw = b"worktree /tmp/repo\0HEAD aaa\0branch refs/heads/main\0\0worktree /tmp/a\nb\0HEAD bbb\0detached\0locked\0\0worktree /tmp/c\0HEAD ccc\0branch refs/heads/orq/c\0locked on a\nusb disk\0\0";
        let entry = |path: &str, branch: Option<&str>, locked| WorktreeEntry {
            path: PathBuf::from(path),
            branch: branch.map(str::to_string),
            locked,
        };
        assert_eq!(
            parse_worktrees(raw),
            vec![
                entry("/tmp/repo", Some("main"), false),
                entry("/tmp/a\nb", None, true),
                entry("/tmp/c", Some("orq/c"), true),
            ]
        );
    }

    #[test]
    fn test_quote_gives_back_the_same_path_through_a_shell() {
        assert_eq!(quote(Path::new("/tmp/plain-1.x")), "/tmp/plain-1.x");
        for path in [
            "/tmp/with space",
            "/tmp/it's",
            "/tmp/a\nb",
            "/tmp/ñ$(id)`x`",
        ] {
            let out = Command::new("sh")
                .args(["-c", &format!("printf %s {}", quote(Path::new(path)))])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(out.stdout).unwrap(), path);
        }
    }
}
