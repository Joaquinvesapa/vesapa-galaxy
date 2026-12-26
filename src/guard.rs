//! Who may touch which run, which runs hang from which, and the lock each run has.
//!
//! This stops a confused or misled agent that uses `vesapa-galaxy`. It is not a barrier against a
//! hostile process of the same user, which can call `hc` and `git` directly.

use crate::hc::{self, HcClient, HcTerminalDetail, HcTerminalSummary};
use crate::paths::{Paths, validate_slug};
use crate::spawn::{RoleKind, RunMeta, ensure_private_dir};
use crate::worktree::quote;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------------------------
// Locks

/// Runs in tests just before a file is opened, to put something in its place.
#[cfg(test)]
pub(crate) mod seam {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    type Hook = Box<dyn FnOnce(&Path)>;

    thread_local! {
        static BEFORE_OPEN: RefCell<Option<(PathBuf, Hook)>> = const { RefCell::new(None) };
    }

    /// `hook` runs once, at the next open of `at` on this thread.
    pub(crate) fn before_open_once(at: &Path, hook: impl FnOnce(&Path) + 'static) {
        BEFORE_OPEN.with(|h| *h.borrow_mut() = Some((at.to_path_buf(), Box::new(hook))));
    }

    pub(crate) fn run(path: &Path) {
        let hook = BEFORE_OPEN.with(|h| {
            let mut h = h.borrow_mut();
            match h.as_ref() {
                Some((at, _)) if at == path => h.take().map(|(_, hook)| hook),
                _ => None,
            }
        });
        if let Some(hook) = hook {
            hook(path);
        }
    }
}

#[cfg(test)]
pub(crate) fn before_open(path: &Path) {
    seam::run(path);
}

#[cfg(not(test))]
pub(crate) fn before_open(_path: &Path) {}

/// Opens the regular file at `path` with `options`, never through a symbolic link, even one put
/// there between a look and the open. The standard library has no `O_NOFOLLOW` (its value differs
/// between platforms, and this crate takes no `libc`), so: a missing file is created with
/// `create_new` (`O_EXCL`, which fails on any link, even a dangling one), and an existing one is
/// opened and must be the very file (device and inode) seen just before. `options` must not ask
/// to create or truncate, and should ask to write: opening a FIFO that a link put in place only to
/// read would wait for a writer before the comparison could refuse it. A caller that falls back to
/// reading a file it may not write (a run's `report.md`) keeps that guard only for writable
/// files: a link to a FIFO it cannot write would still make the read-only open wait. `None` when
/// the file does not exist and `create` is false; a created file gets mode `0600`.
pub(crate) fn open_no_follow(
    path: &Path,
    options: &OpenOptions,
    create: bool,
    what: &str,
) -> Result<Option<File>> {
    let inspect = || {
        fs::symlink_metadata(path)
            .map(Some)
            .or_else(|err| match err.kind() {
                io::ErrorKind::NotFound => Ok(None),
                _ => {
                    Err(err).with_context(|| format!("failed to inspect {what} {}", path.display()))
                }
            })
    };
    let mut seen = inspect()?;
    if seen.is_none() {
        if !create {
            return Ok(None);
        }
        before_open(path);
        match options.clone().create_new(true).mode(0o600).open(path) {
            Ok(file) => return Ok(Some(file)),
            // Somebody else created it first, or put a link there: look again
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => seen = inspect()?,
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("failed to create {what} {}", path.display()));
            }
        }
    }
    let Some(seen) = seen else {
        bail!(
            "{what} {} disappeared while it was being opened",
            path.display()
        );
    };
    if seen.file_type().is_symlink() {
        bail!("refusing to use symlinked {what}: {}", path.display());
    }
    if !seen.is_file() {
        bail!(
            "{what} path exists and is not a regular file: {}",
            path.display()
        );
    }
    before_open(path);
    let file = options
        .open(path)
        .with_context(|| format!("failed to open {what} {}", path.display()))?;
    let opened = file
        .metadata()
        .with_context(|| format!("failed to inspect {what} {}", path.display()))?;
    if (opened.dev(), opened.ino()) != (seen.dev(), seen.ino()) {
        bail!(
            "refusing to use {what} {}: it was replaced while being opened, maybe by a symlink",
            path.display()
        );
    }
    Ok(Some(file))
}

/// Opens `path` as a lock file (mode `0600`), without locking it. Rust opens files with
/// `O_CLOEXEC`, so child processes never inherit it, and the OS releases the lock when the holder
/// exits or dies.
fn open_lock_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    let file = open_no_follow(path, &options, true, "lock file")?
        .with_context(|| format!("failed to open lock file {}", path.display()))?;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .with_context(|| format!("failed to set 0600 permissions on {}", path.display()))?;
    Ok(file)
}

/// Waits for an exclusive lock on `path`; dropping the file releases it.
pub(crate) fn lock_file(path: &Path) -> Result<File> {
    let file = open_lock_file(path)?;
    file.lock()
        .with_context(|| format!("failed to lock {}", path.display()))?;
    Ok(file)
}

/// The lock of one run. `close` holds it exclusively; `spawn` holds its parent's (shared, so a
/// leader may spawn several children at once) and the new run's own.
pub(crate) struct RunLock {
    _file: File,
}

impl RunLock {
    fn open(paths: &Paths, slug: &str) -> Result<(File, PathBuf)> {
        validate_slug(slug)?;
        fs::create_dir_all(&paths.data_dir).with_context(|| {
            format!(
                "failed to create data directory {}",
                paths.data_dir.display()
            )
        })?;
        ensure_private_dir(&paths.locks_dir())?;
        let path = paths.locks_dir().join(format!("{slug}.lock"));
        Ok((open_lock_file(&path)?, path))
    }

    /// Held while this tool reads or changes the worktrees of any repository, and never while
    /// waiting for another lock: git fails if a worktree disappears while it looks at them all.
    pub(crate) fn worktrees(paths: &Paths) -> Result<Self> {
        ensure_private_dir(&paths.locks_dir())?;
        // No slug starts with a dot
        let path = paths.locks_dir().join(".worktrees.lock");
        let file = open_lock_file(&path)?;
        if matches!(file.try_lock(), Err(TryLockError::WouldBlock)) {
            eprintln!("waiting: another command is looking at or changing git worktrees");
        }
        // Harmless if it is already ours
        file.lock()
            .with_context(|| format!("failed to lock {}", path.display()))?;
        Ok(Self { _file: file })
    }

    /// `None` when somebody else is spawning or closing this run.
    pub(crate) fn try_exclusive(paths: &Paths, slug: &str) -> Result<Option<Self>> {
        let (file, path) = Self::open(paths, slug)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(err)) => {
                Err(err).with_context(|| format!("failed to lock {}", path.display()))
            }
        }
    }

    pub(crate) fn wait_exclusive(paths: &Paths, slug: &str) -> Result<Self> {
        if let Some(lock) = Self::try_exclusive(paths, slug)? {
            return Ok(lock);
        }
        eprintln!("waiting: another command is closing '{slug}' or spawning under it");
        let (file, path) = Self::open(paths, slug)?;
        file.lock()
            .with_context(|| format!("failed to lock {}", path.display()))?;
        Ok(Self { _file: file })
    }

    pub(crate) fn wait_shared(paths: &Paths, slug: &str) -> Result<Self> {
        let (file, path) = Self::open(paths, slug)?;
        file.lock_shared()
            .with_context(|| format!("failed to lock {}", path.display()))?;
        Ok(Self { _file: file })
    }
}

/// Exclusive lock for one design, stored as `<data_dir>/locks/design.<id>.lock`.
/// Run slugs cannot contain `.`, so this never collides with a run lock.
pub(crate) struct DesignLock {
    _file: File,
}

impl DesignLock {
    pub(crate) fn wait_exclusive(paths: &Paths, id: &str) -> Result<Self> {
        validate_slug(id).with_context(|| format!("invalid design id '{id}'"))?;
        fs::create_dir_all(&paths.data_dir).with_context(|| {
            format!(
                "failed to create data directory {}",
                paths.data_dir.display()
            )
        })?;
        ensure_private_dir(&paths.locks_dir())?;
        let path = paths.locks_dir().join(format!("design.{id}.lock"));
        let file = open_lock_file(&path)?;
        file.lock()
            .with_context(|| format!("failed to lock {}", path.display()))?;
        Ok(Self { _file: file })
    }

    /// `None` when somebody else still holds it after `limit`, for a caller that must answer.
    pub(crate) fn exclusive_within(
        paths: &Paths,
        id: &str,
        limit: std::time::Duration,
    ) -> Result<Option<Self>> {
        Self::within(paths, id, &format!("design.{id}.lock"), limit)
    }

    /// Held by a `design wait` while it prints the answers of one design, so that two do not print
    /// the same ones. `None` while another holds it.
    pub(crate) fn delivery(paths: &Paths, id: &str) -> Result<Option<Self>> {
        let name = format!("design.{id}.wait.lock");
        Self::within(paths, id, &name, std::time::Duration::ZERO)
    }

    fn within(
        paths: &Paths,
        id: &str,
        name: &str,
        limit: std::time::Duration,
    ) -> Result<Option<Self>> {
        validate_slug(id).with_context(|| format!("invalid design id '{id}'"))?;
        fs::create_dir_all(&paths.data_dir).with_context(|| {
            format!(
                "failed to create data directory {}",
                paths.data_dir.display()
            )
        })?;
        ensure_private_dir(&paths.locks_dir())?;
        let path = paths.locks_dir().join(name);
        let file = open_lock_file(&path)?;
        let deadline = std::time::Instant::now() + limit;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(Self { _file: file })),
                Err(TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(err)) => {
                    return Err(err).with_context(|| format!("failed to lock {}", path.display()));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Runs on disk and in `hc`

pub(crate) fn ensure_runs_path_not_symlink(paths: &Paths, run_dir: &Path) -> Result<()> {
    for (path, label) in [(paths.runs_dir().as_path(), "runs"), (run_dir, "run")] {
        if let Ok(meta) = fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked {label} directory: {}",
                    path.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "{label} path exists and is not a directory: {}",
                    path.display()
                );
            }
        }
    }
    Ok(())
}

/// Text of `<run_dir>/meta.json`, or `None` when there is no such file.
fn read_meta_text(paths: &Paths, run_dir: &Path) -> Result<Option<String>> {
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
            fs::read_to_string(&meta_file)
                .map(Some)
                .with_context(|| format!("failed to read metadata file {}", meta_file.display()))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err)
            .with_context(|| format!("failed to inspect metadata file {}", meta_file.display())),
    }
}

pub(crate) fn load_run_meta(paths: &Paths, run_dir: &Path) -> Result<Option<RunMeta>> {
    read_meta_text(paths, run_dir)?
        .map(|raw| {
            serde_json::from_str(&raw).with_context(|| {
                format!(
                    "failed to parse metadata file {}",
                    run_dir.join("meta.json").display()
                )
            })
        })
        .transpose()
}

pub(crate) fn get_terminal(hc: &HcClient, target: &str) -> Result<Option<HcTerminalDetail>> {
    match hc.get(target) {
        Ok(detail) => Ok(Some(detail)),
        Err(err) if hc::is_not_found(&err) => Ok(None),
        Err(err) => Err(err),
    }
}

fn is_galaxy(detail: &HcTerminalDetail) -> bool {
    detail.labels.get("galaxy").is_some_and(|v| v == "1")
}

/// The terminal of run `slug`: named exactly like it and labeled `galaxy=1`. Use its address from
/// here on, since `slug` may also be the address or the name of somebody else's terminal.
pub(crate) fn run_terminal(hc: &HcClient, slug: &str) -> Result<Option<HcTerminalDetail>> {
    match get_terminal(hc, slug)? {
        None => return Ok(None),
        Some(detail) if detail.name == slug && is_galaxy(&detail) => return Ok(Some(detail)),
        Some(_) => {}
    }
    let runs = hc.ls(true, &[("galaxy", "1")])?;
    match prefer_live(runs.iter().filter(|t| t.name == slug)) {
        Some(found) => get_terminal(hc, &found.address),
        None => Ok(None),
    }
}

pub(crate) fn is_live(term: &HcTerminalSummary) -> bool {
    term.state.as_deref() != Some("finished")
}

fn prefer_live<'a>(
    terminals: impl Iterator<Item = &'a HcTerminalSummary>,
) -> Option<&'a HcTerminalSummary> {
    terminals.max_by_key(|t| is_live(t))
}

// ---------------------------------------------------------------------------------------------
// Which run hangs from which

/// Who spawned a run, as far as its metadata tells.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Parent {
    Run(String),
    /// Spawned by Central or by the user.
    NoRun,
    /// Metadata older than `parent_run`: only the parent's terminal address, which `hc` may have
    /// given to another terminal since.
    Address(Option<String>),
    Unreadable,
}

#[derive(Debug, Clone)]
struct Link {
    parent: Parent,
    address: Option<String>,
    repo_root: Option<PathBuf>,
    worktree: Option<PathBuf>,
    branch: Option<String>,
    created_at: Option<String>,
    closed: bool,
}

impl Link {
    /// Reads only what the tree needs, so metadata that is merely incomplete still counts.
    fn from_text(raw: &str) -> Self {
        let value: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
        let text = |key: &str| {
            value[key]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let parent = match value.get("parent_run") {
            Some(Value::String(slug)) if !slug.is_empty() => Parent::Run(slug.clone()),
            Some(Value::Null) => Parent::NoRun,
            Some(_) => Parent::Unreadable,
            None if value.get("parent_terminal").is_some() => {
                Parent::Address(text("parent_terminal"))
            }
            None => Parent::Unreadable,
        };
        Self {
            parent,
            address: text("hc_address"),
            repo_root: text("repo_root").map(PathBuf::from),
            worktree: text("worktree").map(PathBuf::from),
            branch: text("branch"),
            created_at: text("created_at"),
            closed: text("closed_at").is_some(),
        }
    }
}

/// How a run or terminal relates to the run being closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Tie {
    Unrelated,
    Descendant,
    /// Cannot be ruled out, and why.
    Maybe(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Node {
    Run(String),
    Terminal(String),
}

pub(crate) struct RunTree {
    links: BTreeMap<String, Link>,
    pub(crate) metas: BTreeMap<String, RunMeta>,
    /// Runs whose `meta.json` cannot be read, with the reason.
    pub(crate) broken: BTreeMap<String, String>,
    pub(crate) terminals: Vec<HcTerminalSummary>,
    galaxy: HashSet<String>,
}

impl RunTree {
    /// Fails if `hc` or the runs directory cannot be read: nothing may be assumed then.
    pub(crate) fn load(paths: &Paths, hc: &HcClient) -> Result<Self> {
        let terminals = hc.ls(true, &[])?;
        let galaxy = hc
            .ls(true, &[("galaxy", "1")])?
            .into_iter()
            .map(|t| t.address)
            .collect();
        let mut tree = Self {
            links: BTreeMap::new(),
            metas: BTreeMap::new(),
            broken: BTreeMap::new(),
            terminals,
            galaxy,
        };
        tree.load_metas(paths)?;
        Ok(tree)
    }

    fn load_metas(&mut self, paths: &Paths) -> Result<()> {
        let runs_dir = paths.runs_dir();
        ensure_runs_path_not_symlink(paths, &runs_dir)?;
        let entries = match fs::read_dir(&runs_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to read runs directory {}", runs_dir.display())
                });
            }
        };
        for entry in entries {
            let entry = entry.with_context(|| format!("failed to list {}", runs_dir.display()))?;
            let Some(slug) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if validate_slug(&slug).is_err() || !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            match read_meta_text(paths, &entry.path()) {
                Ok(None) => {}
                Ok(Some(raw)) => {
                    self.links.insert(slug.clone(), Link::from_text(&raw));
                    match serde_json::from_str(&raw) {
                        Ok(meta) => {
                            self.metas.insert(slug, meta);
                        }
                        Err(err) => {
                            self.broken.insert(slug, err.to_string());
                        }
                    }
                }
                Err(err) => {
                    self.links.insert(slug.clone(), Link::from_text(""));
                    self.broken.insert(slug, format!("{err:#}"));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn is_galaxy(&self, term: &HcTerminalSummary) -> bool {
        self.galaxy.contains(&term.address)
    }

    fn terminal_at(&self, address: &str) -> Option<&HcTerminalSummary> {
        self.terminals.iter().find(|t| t.address == address)
    }

    fn terminal_of(&self, slug: &str) -> Option<&HcTerminalSummary> {
        prefer_live(
            self.terminals
                .iter()
                .filter(|t| t.name == slug && self.is_galaxy(t)),
        )
    }

    /// The repository of a run, if its metadata says so.
    pub(crate) fn repo_of(&self, slug: &str) -> Option<&Path> {
        self.links.get(slug)?.repo_root.as_deref()
    }

    /// The worktree of a run, if its metadata says so.
    pub(crate) fn worktree_of(&self, slug: &str) -> Option<&Path> {
        self.links.get(slug)?.worktree.as_deref()
    }

    /// The branch of a run, if its metadata says so.
    pub(crate) fn branch_of(&self, slug: &str) -> Option<&str> {
        self.links.get(slug)?.branch.as_deref()
    }

    /// When a run was spawned, if its metadata says so as `spawn` writes it: only then does the
    /// order of the text say which run came first.
    pub(crate) fn created_at(&self, slug: &str) -> Option<&str> {
        let date = self.links.get(slug)?.created_at.as_deref()?;
        let shape = b"0000-00-00T00:00:00Z";
        let fits = |(c, s): (u8, &u8)| {
            if *s == b'0' {
                c.is_ascii_digit()
            } else {
                c == *s
            }
        };
        (date.len() == shape.len() && date.bytes().zip(shape).all(fits)).then_some(date)
    }

    /// Runs on disk that are not closed.
    pub(crate) fn open_runs(&self) -> impl Iterator<Item = &str> {
        self.links
            .iter()
            .filter(|(_, link)| !link.closed)
            .map(|(slug, _)| slug.as_str())
    }

    /// Whether the chain of live parents in `hc` goes from `term` to `address`.
    pub(crate) fn chain_reaches(&self, term: &HcTerminalSummary, address: &str) -> bool {
        let mut seen = HashSet::new();
        let mut next = term.parent.as_deref();
        while let Some(parent) = next.filter(|p| !p.is_empty() && seen.insert(p.to_string())) {
            if parent == address {
                return true;
            }
            next = self.terminal_at(parent).and_then(|t| t.parent.as_deref());
        }
        false
    }

    pub(crate) fn tie_of_run(&self, slug: &str, leader: &str, leader_addresses: &[&str]) -> Tie {
        self.tie(Node::Run(slug.to_string()), leader, leader_addresses)
    }

    pub(crate) fn tie_of_terminal(
        &self,
        term: &HcTerminalSummary,
        leader: &str,
        leader_addresses: &[&str],
    ) -> Tie {
        match (term.name.as_str(), term.parent.as_deref()) {
            ("", None | Some("")) => Tie::Unrelated,
            ("", Some(parent)) => {
                self.tie(Node::Terminal(parent.to_string()), leader, leader_addresses)
            }
            (name, _) => self.tie_of_run(name, leader, leader_addresses),
        }
    }

    /// Walks up from `start`. Names are certain. Addresses may have changed hands, so reaching
    /// the leader through one is only a "maybe", and so is a chain that breaks at a run nobody
    /// knows anything about.
    fn tie(&self, start: Node, leader: &str, leader_addresses: &[&str]) -> Tie {
        let mut doubt: Option<String> = None;
        let mut seen = HashSet::new();
        let mut pending = vec![(start, None::<String>)];
        while let Some((node, guess)) = pending.pop() {
            if !seen.insert((node.clone(), guess.is_some())) {
                continue;
            }
            let is_leader = match &node {
                Node::Run(slug) => slug == leader,
                Node::Terminal(address) => leader_addresses.contains(&address.as_str()),
            };
            if is_leader {
                match guess {
                    None => return Tie::Descendant,
                    Some(why) => doubt = Some(why),
                }
                continue;
            }
            match node {
                Node::Run(slug) => match self.links.get(&slug).map(|l| &l.parent) {
                    Some(Parent::Run(parent)) => pending.push((Node::Run(parent.clone()), guess)),
                    Some(Parent::NoRun) | Some(Parent::Address(None)) => {}
                    Some(Parent::Address(Some(address))) => {
                        let why = format!(
                            "the metadata of '{slug}' is from an older version and only names terminal {address}"
                        );
                        pending.push((Node::Terminal(address.clone()), guess.or(Some(why))));
                    }
                    Some(Parent::Unreadable) | None => {
                        let why = format!("there is no readable metadata of '{slug}'");
                        match self.terminal_of(&slug) {
                            Some(term) => {
                                if let Some(parent) = term.parent.clone().filter(|p| !p.is_empty())
                                {
                                    pending.push((Node::Terminal(parent), guess.or(Some(why))));
                                }
                            }
                            None => doubt = Some(guess.unwrap_or(why)),
                        }
                    }
                },
                Node::Terminal(address) => {
                    let why = guess.or_else(|| Some(format!("it only names terminal {address}")));
                    if let Some(term) = self.terminal_at(&address) {
                        if self.is_galaxy(term) && !term.name.is_empty() {
                            pending.push((Node::Run(term.name.clone()), why.clone()));
                        } else if let Some(parent) = term.parent.clone().filter(|p| !p.is_empty()) {
                            pending.push((Node::Terminal(parent), why.clone()));
                        }
                    }
                    for (slug, link) in &self.links {
                        if link.address.as_deref() == Some(address.as_str()) {
                            pending.push((Node::Run(slug.clone()), why.clone()));
                        }
                    }
                }
            }
        }
        doubt.map_or(Tie::Unrelated, Tie::Maybe)
    }

    /// Whether `slug` certainly hangs from `caller`: by name, or, for metadata older than
    /// `parent_run`, by the parents `hc` knows right now.
    fn is_descendant(&self, slug: &str, caller: &CallerRun) -> bool {
        let mut seen = HashSet::new();
        let mut node = Node::Run(slug.to_string());
        while seen.insert(node.clone()) {
            let next = match &node {
                Node::Run(run) if *run == caller.slug => return true,
                Node::Terminal(address) if *address == caller.address => return true,
                Node::Run(run) => match self.links.get(run).map(|l| &l.parent) {
                    Some(Parent::Run(parent)) => Some(Node::Run(parent.clone())),
                    Some(Parent::NoRun) => None,
                    _ => self
                        .terminal_of(run)
                        .and_then(|t| t.parent.clone())
                        .map(Node::Terminal),
                },
                Node::Terminal(address) => self.terminal_at(address).and_then(|t| {
                    if self.is_galaxy(t) && !t.name.is_empty() {
                        Some(Node::Run(t.name.clone()))
                    } else {
                        t.parent.clone().map(Node::Terminal)
                    }
                }),
            };
            match next {
                Some(next) => node = next,
                None => return false,
            }
        }
        false
    }
}

/// How to get an unreadable `meta.json` out of the way without losing it.
pub(crate) fn set_aside_command(paths: &Paths, slug: &str) -> String {
    let file = paths.runs_dir().join(slug).join("meta.json");
    format!(
        "mv {} {}",
        quote(&file),
        quote(&file.with_extension("json.broken"))
    )
}

// ---------------------------------------------------------------------------------------------
// Callers

#[derive(Debug, Clone)]
pub(crate) struct CallerRun {
    pub slug: String,
    pub address: String,
    pub role: String,
}

#[derive(Debug, Clone)]
pub(crate) enum Caller {
    /// Central, the user's own shells, or outside `hc`: full access.
    User {
        /// The terminal was itself started from another one (none of them a run).
        has_parent: bool,
    },
    /// A terminal labeled `galaxy=1`, or one that such a terminal started.
    Run(CallerRun),
}

pub(crate) fn caller_terminal_id() -> Option<String> {
    std::env::var("HC_TERMINAL_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Whether `hc` reports one of the agents this tool works with in the terminal. The status comes
/// from the agent itself, and `hc` clears it when the terminal goes back to its shell, even if the
/// agent was started from that shell.
fn runs_agent(detail: &HcTerminalDetail) -> bool {
    detail.state.as_deref() == Some("live")
        && detail.status.as_ref().is_some_and(|status| {
            status.state.is_some()
                && matches!(status.app.as_deref(), Some("claude-code" | "antigravity"))
        })
}

/// Whether text sent to terminal `id` reaches an agent, and not a shell that would run it. False
/// when it cannot be known.
pub(crate) fn is_agent_terminal(hc: &HcClient, id: &str) -> bool {
    hc.get(id).is_ok_and(|detail| runs_agent(&detail))
}

/// Tells who is calling from `HC_TERMINAL_ID`. A terminal that a run started (with `hc run`, at
/// any depth) acts as the nearest run up its chain of parents. If `hc` cannot say, nobody gets the
/// benefit of the doubt.
pub(crate) fn resolve_caller(hc: &HcClient) -> Result<Caller> {
    let Some(id) = caller_terminal_id() else {
        return Ok(Caller::User { has_parent: false });
    };
    let cannot_tell =
        || format!("refusing to continue: cannot tell who is calling from terminal {id}");
    let mut detail = hc.get(&id).with_context(cannot_tell)?;
    let has_parent = detail.parent.as_deref().is_some_and(|p| !p.is_empty());
    let mut seen = HashSet::from([detail.address.clone()]);
    while !is_galaxy(&detail) {
        let Some(parent) = detail.parent.clone().filter(|p| !p.is_empty()) else {
            return Ok(Caller::User { has_parent });
        };
        if !seen.insert(parent.clone()) {
            bail!("{}: its chain of parent terminals loops", cannot_tell());
        }
        let child = detail;
        detail = hc.get(&parent).with_context(|| {
            format!(
                "{}: `{}` cannot say what its parent terminal {parent} is",
                cannot_tell(),
                hc.bin()
            )
        })?;
        // `hc get` also finds terminals by name
        if detail.address != parent {
            bail!(
                "{}: `{}` answered for {} when asked for its parent terminal {parent}",
                cannot_tell(),
                hc.bin(),
                detail.address
            );
        }
        // `hc` gives the address of a removed terminal to a new one: a parent opened after its
        // child is somebody else now
        match (detail.created_ms, child.created_ms) {
            (Some(parent_ms), Some(child_ms)) if parent_ms <= child_ms => {}
            (None, _) | (_, None) => bail!(
                "{}: `{}` does not say when {parent} or {} was opened",
                cannot_tell(),
                hc.bin(),
                child.address
            ),
            _ => bail!(
                "{}: its parent terminal {parent} was opened after {}, so it is not the one that started it (hc gives the address of a removed terminal to a new one)",
                cannot_tell(),
                child.address
            ),
        }
    }
    let slug = detail
        .labels
        .get("slug")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or(detail.name);
    validate_slug(&slug)
        .with_context(|| format!("cannot tell which run is calling from terminal {id}"))?;
    Ok(Caller::Run(CallerRun {
        slug,
        address: detail.address,
        role: detail.labels.get("role").cloned().unwrap_or_default(),
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    /// `read`, `status`: descendants and itself.
    Look,
    /// `send`, `close`: descendants only.
    Act,
}

/// Checks that `slug` is a run (metadata on disk, or a terminal of its own) and that the caller may
/// touch it.
pub(crate) fn check_access(
    paths: &Paths,
    hc: &HcClient,
    slug: &str,
    verb: &str,
    access: Access,
) -> Result<()> {
    validate_slug(slug)?;
    let run_dir = paths.run_dir(slug)?;
    ensure_runs_path_not_symlink(paths, &run_dir)?;
    let caller = resolve_caller(hc)?;
    let meta_file = run_dir.join("meta.json");
    if !fs::symlink_metadata(&meta_file).is_ok_and(|m| m.is_file())
        && run_terminal(hc, slug)
            .with_context(|| {
                format!(
                    "refusing to {verb} '{slug}': cannot reach `{}` to check its terminal",
                    hc.bin()
                )
            })?
            .is_none()
    {
        bail!(
            "run '{slug}' not found: neither {} nor an hc terminal named '{slug}' with the label galaxy=1 exists",
            meta_file.display()
        );
    }
    if let Caller::Run(caller) = caller {
        let allowed = if caller.slug == slug {
            access == Access::Look
        } else {
            RunTree::load(paths, hc)?.is_descendant(slug, &caller)
        };
        if !allowed {
            bail!(
                "refusing to {verb} '{slug}': this terminal is the run '{}', which may {verb} only {}",
                caller.slug,
                match access {
                    Access::Look => "itself and the runs it spawned (and theirs)",
                    Access::Act => "the runs it spawned (and theirs)",
                }
            );
        }
    }
    Ok(())
}

/// Refuses when a run calls a Central-only command.
pub(crate) fn require_central(hc: &HcClient, verb: &str) -> Result<()> {
    if let Caller::Run(run) = resolve_caller(hc)? {
        bail!(
            "refusing to {verb}: this terminal is the run '{}', and only Central or the user may run this command",
            run.slug
        );
    }
    Ok(())
}

/// Checks that the resolved caller is Central/user or the run assigned as the design's designer.
pub(crate) fn check_designer_or_central(
    caller: &Caller,
    verb: &str,
    design_id: &str,
    designer: Option<&str>,
) -> Result<()> {
    if let Caller::Run(run) = caller {
        match designer {
            Some(assigned) if assigned == run.slug => {}
            Some(assigned) => bail!(
                "refusing to {verb} design '{design_id}': this terminal is the run '{}', but its assigned designer is '{assigned}'",
                run.slug
            ),
            None => bail!(
                "refusing to {verb} design '{design_id}': this terminal is the run '{}', and design '{design_id}' has no assigned designer",
                run.slug
            ),
        }
    }
    Ok(())
}

/// What a run may spawn: only leaders, only workers.
pub(crate) fn check_run_may_spawn(caller: &CallerRun, role: Option<RoleKind>) -> Result<()> {
    if caller.role != RoleKind::SubOrchestrator.as_str() {
        bail!(
            "refusing to spawn: this terminal is the run '{}', and only sub-orchestrators may spawn children",
            caller.slug
        );
    }
    if role == Some(RoleKind::SubOrchestrator) {
        bail!(
            "refusing to spawn: the leader '{}' may only spawn workers (`--role worker`) and verifiers (`--reviews <run>`)",
            caller.slug
        );
    }
    Ok(())
}

/// Resolves `--task-file` for a leader: a regular file inside its own run directory.
pub(crate) fn check_task_file(paths: &Paths, caller: &CallerRun, file: &Path) -> Result<PathBuf> {
    let run_dir = paths.run_dir(&caller.slug)?;
    let resolved = fs::canonicalize(file)
        .with_context(|| format!("failed to read --task-file {}", file.display()))?;
    let inside = fs::canonicalize(&run_dir).is_ok_and(|dir| resolved.starts_with(dir));
    if !inside || !fs::metadata(&resolved).is_ok_and(|m| m.is_file()) {
        bail!(
            "refusing --task-file {}: the leader '{}' may only use regular files inside its own run directory {}",
            file.display(),
            caller.slug,
            run_dir.display()
        );
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// Puts a link to `target` at `at` just before it is opened.
    fn link_before_open(at: &Path, target: &Path) {
        let target = target.to_path_buf();
        seam::before_open_once(at, move |path| {
            let _ = fs::remove_file(path);
            symlink(&target, path).unwrap();
        });
    }

    #[test]
    fn test_lock_file_refuses_a_link_put_in_after_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("kid.lock");
        let target = dir.path().join("precious");
        fs::write(&lock, "").unwrap();
        fs::write(&target, "precious").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        link_before_open(&lock, &target);
        let err = format!("{:#}", open_lock_file(&lock).unwrap_err());
        assert!(err.contains("symlink"), "{err}");
        let meta = fs::metadata(&target).unwrap();
        assert_eq!(
            meta.permissions().mode() & 0o777,
            0o644,
            "target was changed"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "precious");

        // Missing at the check: a dangling link must not create its target
        let lock = dir.path().join("new.lock");
        let target = dir.path().join("created");
        link_before_open(&lock, &target);
        let err = format!("{:#}", open_lock_file(&lock).unwrap_err());
        assert!(err.contains("symlink"), "{err}");
        assert!(fs::symlink_metadata(&target).is_err(), "target was created");

        // Nothing in between: it opens, also when it already exists
        let lock = dir.path().join("plain.lock");
        open_lock_file(&lock).unwrap();
        open_lock_file(&lock).unwrap();
    }

    fn term(address: &str, name: &str, parent: Option<&str>) -> HcTerminalSummary {
        serde_json::from_value(serde_json::json!({
            "address": address, "name": name, "parent": parent, "state": "live"
        }))
        .unwrap()
    }

    fn tree(links: &[(&str, &str)], terminals: Vec<HcTerminalSummary>) -> RunTree {
        RunTree {
            links: links
                .iter()
                .map(|(slug, raw)| (slug.to_string(), Link::from_text(raw)))
                .collect(),
            metas: BTreeMap::new(),
            broken: BTreeMap::new(),
            galaxy: terminals
                .iter()
                .filter(|t| !t.name.starts_with("shell"))
                .map(|t| t.address.clone())
                .collect(),
            terminals,
        }
    }

    #[test]
    fn test_tie_by_name_by_address_and_in_doubt() {
        let tree = tree(
            &[
                ("kid", r#"{"parent_run":"lead","parent_terminal":"t9"}"#),
                (
                    "mid",
                    r#"{"parent_run":"lead","hc_address":"t11","closed_at":"x"}"#,
                ),
                ("deep", r#"{"parent_run":"mid"}"#),
                ("mine", r#"{"parent_run":null,"parent_terminal":"t10"}"#),
                ("old", r#"{"parent_terminal":"t10"}"#),
                ("old-deep", r#"{"parent_terminal":"t11"}"#),
                ("old-other", r#"{"parent_terminal":"t50"}"#),
                ("lost", r#"{"parent_run":"vanished"}"#),
                ("bad", "not json"),
                ("loop-a", r#"{"parent_run":"loop-b"}"#),
                ("loop-b", r#"{"parent_run":"loop-a"}"#),
            ],
            vec![],
        );
        let tie = |slug: &str| tree.tie_of_run(slug, "lead", &["t10"]);
        for slug in ["kid", "mid", "deep"] {
            assert_eq!(tie(slug), Tie::Descendant, "{slug}");
        }
        for slug in ["mine", "old-other", "loop-a"] {
            assert_eq!(tie(slug), Tie::Unrelated, "{slug}");
        }
        for slug in ["old", "old-deep", "lost", "bad"] {
            assert!(matches!(tie(slug), Tie::Maybe(_)), "{slug}");
        }
    }

    #[test]
    fn test_descendants_are_certain_and_chains_do_not_loop() {
        let tree = tree(
            &[
                ("kid", r#"{"parent_run":"lead"}"#),
                ("old", r#"{"parent_terminal":"t10"}"#),
                ("old-live", r#"{"parent_terminal":"t10"}"#),
                ("other", r#"{"parent_run":null}"#),
            ],
            vec![
                term("t10", "lead", None),
                term("t20", "shell", Some("t10")),
                term("t21", "old-live", Some("t20")),
                term("t30", "shell-a", Some("t31")),
                term("t31", "shell-b", Some("t30")),
            ],
        );
        let caller = CallerRun {
            slug: "lead".to_string(),
            address: "t10".to_string(),
            role: "sub-orchestrator".to_string(),
        };
        assert!(tree.is_descendant("kid", &caller));
        assert!(tree.is_descendant("old-live", &caller));
        // Only an address on disk says so: not enough to let a run touch it
        assert!(!tree.is_descendant("old", &caller));
        assert!(!tree.is_descendant("other", &caller));
        assert!(!tree.is_descendant("unknown", &caller));

        assert!(tree.chain_reaches(&term("t22", "", Some("t21")), "t10"));
        assert!(!tree.chain_reaches(&term("t32", "", Some("t30")), "t10"));
    }
}
