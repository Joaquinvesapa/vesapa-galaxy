//! Private filesystem store operations, symlink checks, and atomic rollback commits.

use crate::design::{Design, FeedbackEntry};
use crate::paths::{Paths, validate_design_id};
use crate::spawn::{ensure_private_dir, write_file_atomic_0600};
use anyhow::{Context, Result, bail};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const DESIGN_JSON: &str = "design.json";
pub(crate) const FEEDBACK_JSONL: &str = "feedback.jsonl";
pub(crate) const PREVIOUS_DIR: &str = ".previous";

#[cfg(test)]
fn check_commit_seam(step: usize, dest: &Path) -> Result<()> {
    seam::check(step, dest)
}

#[cfg(not(test))]
fn check_commit_seam(_step: usize, _dest: &Path) -> Result<()> {
    Ok(())
}

/// Checks that `path` is not a symlink; if it exists, it must be a directory.
/// Returns `Ok(true)` if the directory exists, `Ok(false)` if missing.
pub(crate) fn inspect_dir_no_symlink(path: &Path, what: &str) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!("refusing to use symlinked {what}: {}", path.display());
            }
            if !meta.is_dir() {
                bail!(
                    "{what} path exists and is not a directory: {}",
                    path.display()
                );
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => {
            Err(err).with_context(|| format!("failed to inspect {what} {}", path.display()))
        }
    }
}

/// Ensures `<config_dir>` and `<config_dir>/designs` are not symlinks.
/// When `create` is true, creates them with mode `0700`.
/// Returns `Ok(true)` if `<config_dir>/designs` exists.
pub(crate) fn ensure_designs_root(paths: &Paths, create: bool) -> Result<bool> {
    if !inspect_dir_no_symlink(&paths.config_dir, "config directory")? {
        if !create {
            return Ok(false);
        }
        if let Some(parent) = paths.config_dir.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!("failed to create parent directory {}", parent.display())
            })?;
        }
        ensure_private_dir(&paths.config_dir)?;
    }

    let designs_dir = paths.designs_dir();
    if !inspect_dir_no_symlink(&designs_dir, "designs directory")? {
        if !create {
            return Ok(false);
        }
        ensure_private_dir(&designs_dir)?;
    } else if create {
        ensure_private_dir(&designs_dir)?;
    }

    Ok(true)
}

/// Verifies `<config_dir>/designs/<id>` exists as a real directory (never a symlink) and returns it.
pub(crate) fn existing_design_dir(paths: &Paths, id: &str) -> Result<PathBuf> {
    validate_design_id(id)?;
    let _ = ensure_designs_root(paths, false)?;
    let dir = paths.design_dir(id)?;
    if !inspect_dir_no_symlink(&dir, "design directory")? {
        bail!(
            "design '{id}' does not exist at {}; create it with `vesapa-galaxy design new {id} --project <project> --brief <text>`",
            dir.display()
        );
    }
    Ok(dir)
}

/// Creates a brand new private `<config_dir>/designs/<id>` directory (mode `0700`), refusing if
/// anything already exists there (even a finished design or a symlink).
pub(crate) fn create_new_design_dir(paths: &Paths, id: &str) -> Result<PathBuf> {
    validate_design_id(id)?;
    ensure_designs_root(paths, true)?;
    let dir = paths.design_dir(id)?;
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked design directory: {}",
                    dir.display()
                );
            }
            bail!(
                "design '{id}' already exists at {}; pick another ID or reopen it with `vesapa-galaxy design open {id}`",
                dir.display()
            );
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect design directory {}", dir.display()));
        }
    }
    DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("failed to create design directory {}", dir.display()))?;
    ensure_private_dir(&dir)?;
    Ok(dir)
}

/// Checks that `path` is not a symlink and (if it exists) is a regular file.
pub(crate) fn ensure_regular_or_missing(path: &Path, what: &str) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!("refusing to use symlinked {what}: {}", path.display());
            }
            if !meta.is_file() {
                bail!(
                    "{what} path exists and is not a regular file: {}",
                    path.display()
                );
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => {
            Err(err).with_context(|| format!("failed to inspect {what} {}", path.display()))
        }
    }
}

/// Reads a regular file without following symlinks, verifying device+inode after opening and
/// optionally enforcing a byte cap.
pub(crate) fn read_regular_file_no_follow(
    path: &Path,
    what: &str,
    max_bytes: Option<u64>,
) -> Result<Vec<u8>> {
    let seen = fs::symlink_metadata(path)
        .with_context(|| format!("failed to inspect {what} {}", path.display()))?;
    if seen.file_type().is_symlink() {
        bail!("refusing to read symlinked {what}: {}", path.display());
    }
    if !seen.is_file() {
        bail!(
            "{what} path exists and is not a regular file: {}",
            path.display()
        );
    }
    if let Some(limit) = max_bytes
        && seen.len() > limit
    {
        bail!(
            "{what} {} is {} bytes, exceeding the {} KiB limit",
            path.display(),
            seen.len(),
            limit / 1024
        );
    }

    let file =
        File::open(path).with_context(|| format!("failed to open {what} {}", path.display()))?;
    let opened = file
        .metadata()
        .with_context(|| format!("failed to inspect opened {what} {}", path.display()))?;
    if (opened.dev(), opened.ino()) != (seen.dev(), seen.ino()) {
        bail!(
            "refusing to read {what} {}: it changed while being opened",
            path.display()
        );
    }

    let mut buf = Vec::new();
    if let Some(limit) = max_bytes {
        file.take(limit + 1)
            .read_to_end(&mut buf)
            .with_context(|| format!("failed to read {what} {}", path.display()))?;
        if (buf.len() as u64) > limit {
            bail!(
                "{what} {} exceeds the {} KiB limit",
                path.display(),
                limit / 1024
            );
        }
    } else {
        let mut reader = file;
        reader
            .read_to_end(&mut buf)
            .with_context(|| format!("failed to read {what} {}", path.display()))?;
    }
    Ok(buf)
}

pub(crate) fn read_design_file(design_dir: &Path) -> Result<(Design, Vec<u8>)> {
    let path = design_dir.join(DESIGN_JSON);
    let raw = read_regular_file_no_follow(&path, "design metadata", Some(512 * 1024))?;
    let design: Design = serde_json::from_slice(&raw)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    Ok((design, raw))
}

pub(crate) fn read_feedback_file(design_dir: &Path) -> Result<(Vec<FeedbackEntry>, Vec<u8>)> {
    let path = design_dir.join(FEEDBACK_JSONL);
    if !ensure_regular_or_missing(&path, "feedback file")? {
        return Ok((Vec::new(), Vec::new()));
    }
    let raw = read_regular_file_no_follow(&path, "feedback file", None)?;
    let text = std::str::from_utf8(&raw)
        .with_context(|| format!("feedback file {} is not valid UTF-8", path.display()))?;
    let mut entries = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let entry: FeedbackEntry = serde_json::from_str(trimmed)
            .with_context(|| format!("failed to parse line {} of {}", idx + 1, path.display()))?;
        entries.push(entry);
    }
    Ok((entries, raw))
}

pub(crate) fn serialize_design(design: &Design) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(design).context("failed to serialize design.json")?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// One planned atomic file replacement in a multi-file commit.
pub(crate) struct PlannedWrite {
    pub dest: PathBuf,
    pub new_bytes: Vec<u8>,
    /// Original bytes of `dest` before the commit, or `None` if `dest` did not exist.
    pub orig_bytes: Option<Vec<u8>>,
}

/// Stages all writes into `0600` temp files and renames them into place in order.
/// If any write or rename fails halfway, every already-replaced file is restored to its
/// original content (and newly created files are removed) so the store is left as it was.
pub(crate) fn commit_atomic_batch(writes: &[PlannedWrite]) -> Result<()> {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);

    // Phase 1: verify destinations are not symlinks and stage all temp files
    let mut staged: Vec<PathBuf> = Vec::with_capacity(writes.len());
    for (idx, w) in writes.iter().enumerate() {
        ensure_regular_or_missing(&w.dest, "store file")?;
        let parent = w
            .dest
            .parent()
            .with_context(|| format!("path has no parent: {}", w.dest.display()))?;
        let name = w
            .dest
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        let tmp = parent.join(format!(".{name}.stage.{pid}.{nanos}.{idx}"));
        let stage_res: Result<()> = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)
                .with_context(|| format!("failed to create staged file {}", tmp.display()))?;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
                .with_context(|| format!("failed to set 0600 mode on {}", tmp.display()))?;
            file.write_all(&w.new_bytes)
                .with_context(|| format!("failed to write staged file {}", tmp.display()))?;
            file.flush()
                .with_context(|| format!("failed to flush staged file {}", tmp.display()))?;
            Ok(())
        })();
        if let Err(err) = stage_res {
            let _ = fs::remove_file(&tmp);
            for prev in &staged {
                let _ = fs::remove_file(prev);
            }
            return Err(err);
        }
        staged.push(tmp);
    }

    // Phase 2: rename staged files into place; rollback everything on any error
    for (idx, (w, tmp)) in writes.iter().zip(staged.iter()).enumerate() {
        let step_res = check_commit_seam(idx, &w.dest).and_then(|()| {
            fs::rename(tmp, &w.dest)
                .with_context(|| format!("failed to atomically replace {}", w.dest.display()))
        });
        if let Err(err) = step_res {
            // Remove all remaining staged temp files
            for leftover in &staged[idx..] {
                let _ = fs::remove_file(leftover);
            }
            // Restore already-committed files in reverse order
            for prev in writes[..idx].iter().rev() {
                match &prev.orig_bytes {
                    Some(old) => {
                        let _ = write_file_atomic_0600(&prev.dest, old);
                    }
                    None => {
                        let _ = fs::remove_file(&prev.dest);
                    }
                }
            }
            return Err(err);
        }
    }

    Ok(())
}

/// Test-only fault-injection hook invoked right before each file rename in `commit_atomic_batch`.
#[cfg(test)]
pub(crate) mod seam {
    use std::cell::RefCell;
    use std::path::Path;

    type Hook = Box<dyn FnMut(usize, &Path) -> anyhow::Result<()>>;

    thread_local! {
        static BEFORE_COMMIT: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    pub(crate) fn set_before_commit(
        hook: impl FnMut(usize, &Path) -> anyhow::Result<()> + 'static,
    ) {
        BEFORE_COMMIT.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    pub(crate) fn clear_before_commit() {
        BEFORE_COMMIT.with(|h| *h.borrow_mut() = None);
    }

    pub(crate) fn check(step: usize, dest: &Path) -> anyhow::Result<()> {
        BEFORE_COMMIT.with(|h| {
            if let Some(hook) = h.borrow_mut().as_mut() {
                hook(step, dest)
            } else {
                Ok(())
            }
        })
    }
}
