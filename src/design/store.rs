//! The design store on disk: symlink checks, `design.json` and the artboard files.
//!
//! `design.json` is the only thing that makes a change firm. A change writes its new artboard files
//! (`artboards/NN-name.<version>.html`, never overwritten) and syncs them, renames the new
//! `design.json` into place, and only then removes the files that nothing names. A process that
//! dies in between leaves the design as it was before or as it is after.

use crate::design::check::{MAX_ARTBOARD_BYTES, validate_artboard_filename};
use crate::design::{Artboard, Design, FeedbackEntry};
use crate::paths::{Paths, validate_design_id};
use crate::spawn::ensure_private_dir;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub(crate) const DESIGN_JSON: &str = "design.json";
/// The next `design.json`, before it is renamed into place.
const DESIGN_TMP: &str = ".design.json.tmp";
pub(crate) const ARTBOARDS_DIR: &str = "artboards";

/// A test can end the process here, as a kill between two steps would.
#[cfg(test)]
pub(crate) fn kill_point(step: &str) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static PASSED: AtomicUsize = AtomicUsize::new(0);
    let Ok(at) = std::env::var("VESAPA_GALAXY_TEST_KILL_AT") else {
        return;
    };
    if at.parse() == Ok(PASSED.fetch_add(1, Ordering::SeqCst) + 1) {
        eprintln!("killed: {step}");
        std::process::exit(86);
    }
}

#[cfg(not(test))]
pub(crate) fn kill_point(_step: &str) {}

/// Everything `design.json` holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Record {
    pub id: String,
    pub project: String,
    pub brief: String,
    pub active: bool,
    pub since: String,
    pub designer: Option<String>,
    pub chosen: Option<String>,
    pub artboards: Vec<StoredArtboard>,
    pub open_for_change: Vec<String>,
    pub allow_add: bool,
    /// The last answer that `design wait` printed.
    pub seen: u64,
    pub answers: Vec<FeedbackEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct StoredArtboard {
    pub file: String,
    pub current: Version,
    /// What `undo` goes back to. It may be the current one, right after `change`.
    pub previous: Option<Version>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Version {
    pub version: u32,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub tradeoff: String,
    pub changed_at: String,
}

/// The name under `artboards/` of one version of `file`.
pub(crate) fn version_file_name(file: &str, version: u32) -> String {
    let stem = file.strip_suffix(".html").unwrap_or(file);
    format!("{stem}.{version}.html")
}

impl Record {
    pub(crate) fn artboard(&self, file: &str) -> Option<&StoredArtboard> {
        self.artboards.iter().find(|a| a.file == file)
    }

    pub(crate) fn waiting(&self) -> usize {
        self.answers.iter().filter(|a| a.n > self.seen).count()
    }

    /// The design as the commands show it, without the answers.
    pub(crate) fn design(&self) -> Design {
        Design {
            id: self.id.clone(),
            project: self.project.clone(),
            brief: self.brief.clone(),
            active: self.active,
            since: self.since.clone(),
            designer: self.designer.clone(),
            chosen: self.chosen.clone(),
            artboards: self
                .artboards
                .iter()
                .map(|a| Artboard {
                    file: a.file.clone(),
                    title: a.current.title.clone(),
                    width: a.current.width,
                    height: a.current.height,
                    tradeoff: a.current.tradeoff.clone(),
                    version: a.current.version,
                    changed_at: a.current.changed_at.clone(),
                    has_previous: a.previous.is_some(),
                })
                .collect(),
            open_for_change: self.open_for_change.clone(),
            allow_add: self.allow_add,
            seen: self.seen,
        }
    }

    fn named_files(&self) -> BTreeSet<String> {
        self.artboards
            .iter()
            .flat_map(|a| {
                std::iter::once(&a.current)
                    .chain(&a.previous)
                    .map(|v| version_file_name(&a.file, v.version))
            })
            .collect()
    }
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

/// Whether `dir` holds a design: a folder without `design.json` is what a killed `new` leaves, and
/// does not count.
pub(crate) fn holds_design(dir: &Path) -> Result<bool> {
    let path = dir.join(DESIGN_JSON);
    match fs::symlink_metadata(&path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", path.display())),
    }
}

/// Verifies `<config_dir>/designs/<id>` holds a design in a real directory (never a symlink) and
/// returns it.
pub(crate) fn existing_design_dir(paths: &Paths, id: &str) -> Result<PathBuf> {
    validate_design_id(id)?;
    let _ = ensure_designs_root(paths, false)?;
    let dir = paths.design_dir(id)?;
    if !inspect_dir_no_symlink(&dir, "design directory")? || !holds_design(&dir)? {
        bail!(
            "design '{id}' does not exist at {}; create it with `vesapa-galaxy design new {id} --project <project> --brief <text>`",
            dir.display()
        );
    }
    Ok(dir)
}

/// The private folder for a new design `id`. Refuses when a design is there (even a finished one);
/// a folder without `design.json` is used.
pub(crate) fn create_new_design_dir(paths: &Paths, id: &str) -> Result<PathBuf> {
    validate_design_id(id)?;
    ensure_designs_root(paths, true)?;
    let dir = paths.design_dir(id)?;
    if inspect_dir_no_symlink(&dir, "design directory")? && holds_design(&dir)? {
        bail!(
            "design '{id}' already exists at {}; pick another ID or reopen it with `vesapa-galaxy design open {id}`",
            dir.display()
        );
    }
    ensure_private_dir(&dir)?;
    sync_dir(&paths.designs_dir())?;
    kill_point("design folder created");
    Ok(dir)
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

/// The record of the design in `dir`. No size limit: the answers grow with use.
pub(crate) fn read_record(dir: &Path) -> Result<Record> {
    let path = dir.join(DESIGN_JSON);
    let raw = read_regular_file_no_follow(&path, "design metadata", None)?;
    let record: Record = serde_json::from_slice(&raw)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    if dir.file_name().and_then(|n| n.to_str()) != Some(record.id.as_str()) {
        bail!("{} says it is design '{}'", path.display(), record.id);
    }
    // The names become paths.
    for artboard in &record.artboards {
        validate_artboard_filename(&artboard.file)
            .with_context(|| format!("invalid artboard in {}", path.display()))?;
    }
    Ok(record)
}

/// The record of design `id`, and its folder.
pub(crate) fn load(paths: &Paths, id: &str) -> Result<(PathBuf, Record)> {
    let dir = existing_design_dir(paths, id)?;
    let record = read_record(&dir)?;
    Ok((dir, record))
}

/// The bytes of one version of `file`.
pub(crate) fn read_version(dir: &Path, file: &str, version: u32) -> Result<Vec<u8>> {
    let artboards = dir.join(ARTBOARDS_DIR);
    inspect_dir_no_symlink(&artboards, "artboards directory")?;
    read_regular_file_no_follow(
        &artboards.join(version_file_name(file, version)),
        "published artboard",
        Some(MAX_ARTBOARD_BYTES),
    )
}

/// One version of an artboard that a change adds.
pub(crate) struct NewFile {
    pub file: String,
    pub version: u32,
    pub bytes: Vec<u8>,
}

fn sync_dir(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .with_context(|| format!("failed to sync directory {}", dir.display()))
}

/// Writes a `0600` file that does not exist yet, and syncs it. Whatever is at `path` is a leftover
/// of a killed change, which nothing names: it goes first, so no link is ever written through.
fn write_new_synced(path: &Path, bytes: &[u8]) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| format!("failed to remove {}", path.display()));
        }
    }
    let written = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if written.is_err() {
        let _ = fs::remove_file(path);
    }
    written.with_context(|| format!("failed to write {}", path.display()))
}

/// Makes `record` the design in `dir`, with the `new` versions of artboards it names. The caller
/// holds the lock of the design.
pub(crate) fn commit(dir: &Path, record: &Record, new: &[NewFile]) -> Result<()> {
    let artboards = dir.join(ARTBOARDS_DIR);
    let tmp = dir.join(DESIGN_TMP);
    let mut written = Vec::new();
    let prepared = (|| {
        if !new.is_empty() {
            inspect_dir_no_symlink(&artboards, "artboards directory")?;
            ensure_private_dir(&artboards)?;
            for file in new {
                let path = artboards.join(version_file_name(&file.file, file.version));
                write_new_synced(&path, &file.bytes)?;
                written.push(path);
                kill_point("artboard written");
            }
            sync_dir(&artboards)?;
            // The first artboards also made the folder itself.
            sync_dir(dir)?;
        }
        let mut bytes =
            serde_json::to_vec_pretty(record).context("failed to serialize design.json")?;
        bytes.push(b'\n');
        write_new_synced(&tmp, &bytes)?;
        kill_point("design.json written beside");
        #[cfg(test)]
        seam::check()?;
        let path = dir.join(DESIGN_JSON);
        fs::rename(&tmp, &path)
            .with_context(|| format!("failed to atomically replace {}", path.display()))
    })();
    if let Err(err) = prepared {
        for path in written.iter().chain([&tmp]) {
            let _ = fs::remove_file(path);
        }
        return Err(err);
    }
    kill_point("design.json renamed");

    // The change is firm: what follows may fail without undoing it.
    if let Err(err) = sync_dir(dir) {
        eprintln!("warning: {err:#}");
    }
    sweep(&artboards, record);
    Ok(())
}

/// Removes the artboard files that `record` does not name.
fn sweep(artboards: &Path, record: &Record) {
    if !inspect_dir_no_symlink(artboards, "artboards directory").unwrap_or(false) {
        return;
    }
    let Ok(entries) = fs::read_dir(artboards) else {
        return;
    };
    let named = record.named_files();
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| named.contains(name))
        {
            continue;
        }
        if fs::remove_file(entry.path()).is_ok() {
            kill_point("unnamed file removed");
        }
    }
}

/// A test can make a change fail, as a full disk would, with everything written but `design.json`
/// not yet replaced.
#[cfg(test)]
pub(crate) mod seam {
    use std::cell::Cell;

    thread_local! {
        static FAIL: Cell<bool> = const { Cell::new(false) };
    }

    pub(crate) fn fail_before_rename(fail: bool) {
        FAIL.set(fail);
    }

    pub(crate) fn check() -> anyhow::Result<()> {
        anyhow::ensure!(!FAIL.get(), "simulated disk failure");
        Ok(())
    }
}
