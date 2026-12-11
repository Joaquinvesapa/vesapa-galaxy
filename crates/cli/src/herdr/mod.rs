//! Integration with herdr-app: the Central panel and its button in the `noir`
//! layout. Every change is computed in memory before the first write.

mod edits;
mod layout;
mod panel;

use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Error, Result, ensure};
use chrono::Local;
use clap::{Args, Subcommand};
use orchestrator_daemon::run::ensure_private_dir;

use crate::paths::{self, Paths};

/// `herdr status` exit code when something is not installed.
const EXIT_NOT_INSTALLED: i32 = 3;

#[derive(Debug, Args)]
pub struct HerdrArgs {
    /// herdr-app config directory (default: $HERDR_APP_HOME, else
    /// ~/.config/herdr-app).
    #[arg(long, global = true)]
    herdr_home: Option<PathBuf>,

    #[command(subcommand)]
    command: HerdrCommand,
}

#[derive(Debug, Subcommand)]
enum HerdrCommand {
    /// Add the Central panel and its button to the noir layout.
    Install,
    /// Show whether they are installed (exit code 3 when they are not).
    Status,
    /// Remove what install added.
    Uninstall,
}

/// Runs a command; returns the process exit code.
pub fn run(args: &HerdrArgs, paths: &Paths) -> Result<i32> {
    let home = herdr_home(args)?;
    match args.command {
        HerdrCommand::Install => install(&home, &paths.state_dir)?,
        HerdrCommand::Status => return Ok(status(&home)),
        HerdrCommand::Uninstall => uninstall(&home, &paths.state_dir)?,
    }
    Ok(0)
}

fn herdr_home(args: &HerdrArgs) -> Result<PathBuf> {
    let from_env = || std::env::var_os("HERDR_APP_HOME").filter(|dir| !dir.is_empty());
    let home = match args
        .herdr_home
        .clone()
        .or_else(|| from_env().map(Into::into))
    {
        Some(dir) => dir,
        None => paths::home()?.join(".config").join("herdr-app"),
    };
    ensure!(
        home.is_dir(),
        "herdr-app config directory '{}' does not exist or is not a directory",
        home.display()
    );
    Ok(home)
}

fn install(home: &Path, state_dir: &Path) -> Result<()> {
    let mut changes = panel::install(home)?;
    changes.extend(button(home, Edit::Add)?.unwrap_or_default());
    let backup = save(home, state_dir, &changes)?;
    status(home);
    print_outcome(&changes, backup);
    Ok(())
}

fn uninstall(home: &Path, state_dir: &Path) -> Result<()> {
    let panel = panel::uninstall(home)?;
    let button = button(home, Edit::Remove)?;
    let panel_line = match panel::state(home)? {
        panel::State::Linked => "linked",
        _ if panel.is_empty() => "not installed",
        _ => "removed",
    };
    let button_line = match &button {
        None => "no noir layout",
        Some(changes) if changes.is_empty() => "not installed",
        Some(_) => "removed",
    };
    // What install does, backwards.
    let button = button.unwrap_or_default().into_iter().rev();
    let changes: Vec<_> = button.chain(panel).collect();
    let backup = save(home, state_dir, &changes)?;
    println!("panel: {panel_line}");
    println!("button: {button_line}");
    if panel_line == "removed" {
        let left = panel::leftovers(home);
        if !left.is_empty() {
            let dir = home.join(panel::DIR);
            println!("kept in {}: {}", dir.display(), left.join(", "));
        }
    }
    print_outcome(&changes, backup);
    Ok(())
}

fn print_outcome(changes: &[Change], backup: Option<PathBuf>) {
    if let Some(dir) = backup {
        println!("backup: {}", dir.display());
    } else if changes.is_empty() {
        println!("nothing changed");
    }
}

/// Prints what is installed; returns the process exit code.
fn status(home: &Path) -> i32 {
    let panel = panel::status(home);
    let button = button_status(home);
    let done = matches!(panel, Ok("installed" | "linked")) && matches!(button, Ok("installed"));
    for (name, status) in [("panel", panel), ("button", button)] {
        match status {
            Ok(status) => println!("{name}: {status}"),
            Err(error) => println!("{name}: needs attention ({error:#})"),
        }
    }
    if done { 0 } else { EXIT_NOT_INSTALLED }
}

fn button_status(home: &Path) -> Result<&'static str> {
    Ok(match button(home, Edit::Add)? {
        None => "no noir layout",
        Some(changes) if changes.is_empty() => "installed",
        Some(_) => match button(home, Edit::Remove)? {
            Some(changes) if !changes.is_empty() => "outdated",
            _ => "missing",
        },
    })
}

#[derive(Clone, Copy)]
enum Edit {
    Add,
    Remove,
}

/// What adding or removing the button changes; `None` without a noir layout.
fn button(home: &Path, edit: Edit) -> Result<Option<Vec<Change>>> {
    if !exists(&home.join(layout::LAYOUT_PATH))? {
        return match edit {
            Edit::Add => Ok(None),
            Edit::Remove => strip_mods(home),
        };
    }
    let mut changes = Vec::new();
    // Both edits always run, so removing has the same checks as adding.
    for file in edits::MOD_FILES {
        let old = read_text(&home.join(file.path))?;
        let (added, removed) = (edits::apply(file, &old)?, edits::strip(file, &old)?);
        changes.push((file.path, old, added, removed));
    }
    let old = read_text(&home.join(layout::LAYOUT_PATH))?;
    let (added, removed) = (layout::wrap(&old)?, layout::unwrap(&old)?);
    changes.push((layout::LAYOUT_PATH, old, added, removed));

    let changes = changes.into_iter().map(|(path, old, added, removed)| {
        let new = match edit {
            Edit::Add => added,
            Edit::Remove => removed,
        };
        Change {
            path: path.into(),
            old: Some(old.into_bytes()),
            new: Some(new.into_bytes()),
        }
    });
    Ok(Some(changes.filter(|c| c.old != c.new).collect()))
}

/// Removing what is left of the button once the noir layout is gone.
fn strip_mods(home: &Path) -> Result<Option<Vec<Change>>> {
    let mut changes = Vec::new();
    for file in edits::MOD_FILES {
        let path = home.join(file.path);
        if exists(&path)? {
            let old = read_text(&path)?;
            let new = edits::strip(file, &old)?;
            if old != new {
                changes.push(Change {
                    path: file.path.into(),
                    old: Some(old.into_bytes()),
                    new: Some(new.into_bytes()),
                });
            }
        }
    }
    Ok((!changes.is_empty()).then_some(changes))
}

/// A file before and after; `None` where it does not exist.
struct Change {
    /// Relative to the herdr-app config directory.
    path: PathBuf,
    old: Option<Vec<u8>>,
    new: Option<Vec<u8>>,
}

impl Change {
    fn undo(&self) -> Self {
        Self {
            path: self.path.clone(),
            old: self.new.clone(),
            new: self.old.clone(),
        }
    }
}

/// Writes every change or none; returns the backup of the previous files.
fn save(home: &Path, state_dir: &Path, changes: &[Change]) -> Result<Option<PathBuf>> {
    let backup = back_up(state_dir, changes)?;
    // The panel files go together.
    let steps: Vec<_> = changes
        .chunk_by(|a, b| panel::has(&a.path) && panel::has(&b.path))
        .collect();
    for (at, step) in steps.iter().enumerate() {
        let Err(mut error) = write_step(home, step) else {
            continue;
        };
        // The step that failed undid itself.
        for done in steps[..at].iter().rev() {
            let undo: Vec<_> = done.iter().map(Change::undo).collect();
            if let Err(failed) = write_step(home, &undo) {
                error = error.context(format!("not undone: {failed:#}"));
            }
        }
        return Err(match &backup {
            Some(dir) => error.context(format!("failed; backup: {}", dir.display())),
            None => error,
        });
    }
    Ok(backup)
}

fn write_step(home: &Path, step: &[Change]) -> Result<()> {
    match step.iter().all(|change| panel::has(&change.path)) {
        true => panel::write(home, step),
        false => write_changes(home, step),
    }
}

/// Writes every change or none.
fn write_changes(home: &Path, changes: &[Change]) -> Result<()> {
    for (at, change) in changes.iter().enumerate() {
        let Err(mut error) = write_change(home, change) else {
            continue;
        };
        for done in changes[..at].iter().rev() {
            if let Err(failed) = write_change(home, &done.undo()) {
                error = error.context(format!("not undone: {failed:#}"));
            }
        }
        return Err(error);
    }
    Ok(())
}

/// Never over something that is not what the plan read.
fn write_change(home: &Path, change: &Change) -> Result<()> {
    let path = home.join(&change.path);
    let current = read_if_exists(&path)?;
    if current == change.new {
        return Ok(());
    }
    ensure!(
        current == change.old,
        "'{}' changed meanwhile; try again",
        path.display()
    );
    match &change.new {
        Some(new) => write_file(&path, new),
        None => {
            fs::remove_file(&path).with_context(|| format!("failed to remove '{}'", path.display()))
        }
    }
}

/// Copies the files that will change to a new private directory.
fn back_up(state_dir: &Path, changes: &[Change]) -> Result<Option<PathBuf>> {
    let files: Vec<_> = changes
        .iter()
        .filter_map(|change| Some((&change.path, change.old.as_ref()?)))
        .collect();
    if files.is_empty() {
        return Ok(None);
    }
    let backups = state_dir.join("backups");
    ensure_private_dir(state_dir)?;
    ensure_private_dir(&backups)?;
    let dir = backups.join(
        Local::now()
            .format("herdr-app-%Y%m%d-%H%M%S%.3f")
            .to_string(),
    );
    let copy = || -> io::Result<()> {
        // Not recursive: it must be a new one.
        DirBuilder::new().mode(0o700).create(&dir)?;
        for (path, bytes) in files {
            let to = dir.join(path);
            if let Some(parent) = to.parent() {
                let mut builder = DirBuilder::new();
                builder.recursive(true).mode(0o700).create(parent)?;
            }
            let mut options = OpenOptions::new();
            let mut file = options.write(true).create_new(true).mode(0o600).open(to)?;
            file.write_all(bytes)?;
        }
        Ok(())
    };
    copy().with_context(|| format!("failed to back up to '{}'", dir.display()))?;
    Ok(Some(dir))
}

/// Replaces a file atomically. A symlink stays: its target is replaced.
fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let replace = || -> io::Result<()> {
        let (path, permissions) = match fs::canonicalize(path) {
            Ok(real) => {
                let permissions = fs::metadata(&real)?.permissions();
                (real, Some(permissions))
            }
            Err(error) if error.kind() == ErrorKind::NotFound => (path.to_path_buf(), None),
            Err(error) => return Err(error),
        };
        let temp = path.with_file_name(temp_name());
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let written = file
            .write_all(bytes)
            .and_then(|()| permissions.map_or(Ok(()), |p: Permissions| file.set_permissions(p)))
            .and_then(|()| fs::rename(&temp, &path));
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        written
    };
    replace().with_context(|| format!("failed to write '{}'", path.display()))
}

/// Hidden name for what is renamed into place when complete.
fn temp_name() -> String {
    format!(".vesapa-galaxy-{}", std::process::id())
}

/// Whether there is something at the path, also a broken symlink.
fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(read_error(path, error)),
    }
}

fn read_text(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|error| read_error(path, error))
}

fn read_if_exists(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(read_error(path, error)),
    }
}

fn read_error(path: &Path, error: io::Error) -> Error {
    Error::new(error).context(format!("failed to read '{}'", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A herdr-app directory, its state directory and both inside a temp dir.
    fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let (home, state) = (root.path().join("herdr-app"), root.path().join("state"));
        fs::create_dir_all(home.join("mods")).unwrap();
        (root, home, state)
    }

    #[test]
    fn test_a_file_changed_meanwhile_is_not_overwritten() {
        let (_root, home, state) = dirs();
        let change = |path: &str| Change {
            path: path.into(),
            old: Some(b"old".to_vec()),
            new: Some(b"new".to_vec()),
        };
        fs::write(home.join("a.js"), "old").unwrap();
        fs::write(home.join("b.js"), "saved by herdr-app").unwrap();

        let error = save(&home, &state, &[change("a.js"), change("b.js")]).unwrap_err();

        assert!(format!("{error:#}").contains("b.js"), "{error:#}");
        let read = |name: &str| fs::read_to_string(home.join(name)).unwrap();
        assert_eq!(read("a.js"), "old");
        assert_eq!(read("b.js"), "saved by herdr-app");
    }

    #[test]
    fn test_a_panel_folder_that_appears_meanwhile_is_left_alone() {
        for content in [
            "// not ours",
            include_str!("../../../../clients/herdr-app-mod/main.js"),
        ] {
            let (_root, home, state) = dirs();
            let changes = panel::install(&home).unwrap();
            let dir = home.join(panel::DIR);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("main.js"), content).unwrap();

            assert!(save(&home, &state, &changes).is_err());

            assert_eq!(fs::read_to_string(dir.join("main.js")).unwrap(), content);
            assert_eq!(panel::leftovers(&home), ["main.js"]);
        }
    }
}
