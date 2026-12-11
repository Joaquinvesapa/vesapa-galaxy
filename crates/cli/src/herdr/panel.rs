//! The Central panel: a mod that travels inside the binary.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Error, Result, bail, ensure};

use super::{Change, exists, read_if_exists, temp_name, write_changes};

/// Path relative to the herdr-app config directory.
pub const DIR: &str = "mods/vesapa-orchestrator";

/// Marks the folder as ours.
const MARKER: &str = ".vesapa-galaxy";
const FILES: &[(&str, &str)] = &[
    (
        "main.js",
        include_str!("../../../../clients/herdr-app-mod/main.js"),
    ),
    (
        "mod.json",
        include_str!("../../../../clients/herdr-app-mod/mod.json"),
    ),
    (MARKER, "Installed by `vesapa-galaxy herdr install`.\n"),
];
/// What herdr-app leaves in the folder.
const GENERATED: &[&str] = &["gpui-kit.d.ts", "herdr.d.ts", "jsconfig.json"];

pub enum State {
    Missing,
    /// A symlink to a panel: not ours to change.
    Linked,
    Ours,
}

/// Anything else in its place is a conflict.
pub fn state(home: &Path) -> Result<State> {
    let dir = home.join(DIR);
    if !exists(&dir)? {
        return Ok(State::Missing);
    }
    let is_file = |name| dir.join(name).is_file();
    if dir.is_symlink() {
        if is_file("main.js") && is_file("mod.json") {
            return Ok(State::Linked);
        }
    } else if is_file(MARKER) {
        return Ok(State::Ours);
    }
    bail!(not_ours(&dir))
}

pub fn status(home: &Path) -> Result<&'static str> {
    let outdated = !install(home)?.is_empty();
    Ok(match state(home)? {
        State::Missing => "missing",
        State::Linked => "linked",
        State::Ours if outdated => "outdated",
        State::Ours => "installed",
    })
}

pub fn install(home: &Path) -> Result<Vec<Change>> {
    if let State::Linked = state(home)? {
        return Ok(Vec::new());
    }
    let mut changes = Vec::new();
    for (name, content) in FILES {
        let old = read(home, name)?;
        let new = Some(content.as_bytes().to_vec());
        if old != new {
            let path = Path::new(DIR).join(name);
            changes.push(Change { path, old, new });
        }
    }
    Ok(changes)
}

pub fn uninstall(home: &Path) -> Result<Vec<Change>> {
    let mut changes = Vec::new();
    if let State::Ours = state(home)? {
        // Our mark goes last: without it the folder is not ours.
        let names = GENERATED.iter().chain(FILES.iter().map(|(name, _)| name));
        for name in names {
            let old = read(home, name)?;
            if old.is_some() {
                let path = Path::new(DIR).join(name);
                changes.push(Change {
                    path,
                    old,
                    new: None,
                });
            }
        }
    }
    Ok(changes)
}

/// What is still in the folder.
pub fn leftovers(home: &Path) -> Vec<String> {
    let entries = fs::read_dir(home.join(DIR)).into_iter().flatten().flatten();
    entries
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

pub fn has(path: &Path) -> bool {
    path.starts_with(DIR)
}

fn read(home: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    let path = home.join(DIR).join(name);
    ensure!(
        !path.is_symlink(),
        "conflict in '{}': it is a symlink",
        path.display()
    );
    read_if_exists(&path)
}

/// Writes and removes files of the panel, and its folder with them.
pub fn write(home: &Path, changes: &[Change]) -> Result<()> {
    let dir = home.join(DIR);
    if !exists(&dir)? {
        return create(&dir, changes)
            .with_context(|| format!("failed to write '{}'", dir.display()));
    }
    ensure!(
        !dir.is_symlink(),
        "conflict in '{}': it is a symlink",
        dir.display()
    );
    // Our mark is new only in a folder of our own.
    let is_mark = |change: &&Change| change.path.ends_with(MARKER);
    if let Some(mark) = changes.iter().find(is_mark) {
        ensure!(mark.old.is_some(), not_ours(&dir));
    }
    write_changes(home, changes)?;
    if leftovers(home).is_empty()
        && let Err(error) = fs::remove_dir(&dir)
    {
        let undo: Vec<_> = changes.iter().map(Change::undo).collect();
        let undone = write_changes(home, &undo);
        let error = Error::new(error).context(format!("failed to remove '{}'", dir.display()));
        return Err(match undone {
            Ok(()) => error,
            Err(failed) => error.context(format!("not undone: {failed:#}")),
        });
    }
    Ok(())
}

fn not_ours(dir: &Path) -> String {
    format!(
        "conflict in '{}': vesapa-galaxy did not add it; move it away and try again",
        dir.display()
    )
}

/// Makes the folder appear complete: herdr-app picks up a new one just once.
fn create(dir: &Path, changes: &[Change]) -> io::Result<()> {
    let files: Vec<(PathBuf, _)> = changes
        .iter()
        .filter_map(|change| Some((change.path.file_name()?.into(), change.new.as_ref()?)))
        .collect();
    if files.is_empty() {
        return Ok(());
    }
    let temp = dir.with_file_name(temp_name());
    if let Some(mods) = dir.parent() {
        fs::create_dir_all(mods)?;
    }
    fs::create_dir(&temp)?;
    let created = files
        .iter()
        .try_for_each(|(name, bytes)| fs::write(temp.join(name), bytes))
        .and_then(|()| fs::rename(&temp, dir));
    if created.is_err() {
        let _ = fs::remove_dir_all(&temp);
    }
    created
}
