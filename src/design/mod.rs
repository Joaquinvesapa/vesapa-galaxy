//! Private design store and `vesapa-galaxy design ...` commands.

mod capture;
pub(crate) mod check;
mod chosen;
mod format;
#[cfg(test)]
mod kill_tests;
mod publish;
mod read;
pub(crate) mod store;
mod user;

pub use capture::{Scroll, capture_design};
pub use chosen::{ChosenArtboard, read_chosen};
pub use format::{
    format_change_result, format_design_show, format_designs_table, format_publish_result,
    format_wait_batches,
};
pub(crate) use publish::checkout_into_run;
pub use publish::{change_design, checkout_design, publish_design, undo_design};
pub use read::{Which, read_artboard};
pub use user::{ActionError, UserAction, user_action};

use crate::design::check::{
    normalize_and_validate_feedback_payload, validate_artboard_filename, validate_brief,
    validate_project_name,
};
use crate::design::store::{
    Record, commit, create_new_design_dir, ensure_designs_root, existing_design_dir, holds_design,
    inspect_dir_no_symlink, kill_point, load, read_record,
};
use crate::guard::{self, DesignLock};
use crate::hc::HcClient;
use crate::paths::{Paths, validate_design_id, validate_slug};
use crate::spawn::utc_now_rfc3339;
use anyhow::{Context, Result, bail};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const ARTBOARDS_JSON: &str = "artboards.json";
const DEFAULT_WAIT_POLL_MS: u64 = 100;
const MARK_GRACE: Duration = Duration::from_secs(1);
const WAIT_POLL_ENV: &str = "VESAPA_GALAXY_DESIGN_WAIT_POLL_MS";

#[derive(Debug, Subcommand)]
pub enum DesignAction {
    /// Create a new active, empty design
    New {
        /// Design ID ([a-z0-9-_], 1..=32 chars, starting with a-z or 0-9)
        id: String,
        /// Project name as the map knows it
        #[arg(long)]
        project: String,
        /// Short brief describing what is being designed
        #[arg(long)]
        brief: String,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Assign a run as the designer of a design (replaces any previous designer)
    Assign {
        /// Design ID
        id: String,
        /// Run slug of the designer
        run: String,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// List active designs (or all designs with `--all`)
    Ls {
        /// Include designs marked done
        #[arg(long)]
        all: bool,
        /// Output JSON array
        #[arg(long)]
        json: bool,
    },
    /// Show one design, its artboards, its folder, and its answers
    Show {
        /// Design ID
        id: String,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Copy published artboards and `artboards.json` into an empty or new folder
    Checkout {
        /// Design ID
        id: String,
        /// Target empty or new directory
        dir: PathBuf,
    },
    /// Take the picture of one artboard of a working folder, after the check of publish and without
    /// network. No option may follow its arguments, except `--scroll` and `--screen`
    Capture {
        /// Design ID
        id: String,
        /// Working folder with `artboards.json` and the artboard
        dir: PathBuf,
        /// Artboard file, `NN-name.html`; the picture is `NN-name.png` beside it
        file: String,
        /// Take pictures of one screen of the page at these points of its scroll, in percent (at
        /// most 11), as `NN-name.scroll-P.png`
        #[arg(long, value_delimiter = ',', num_args = 1, value_parser = clap::value_parser!(u32).range(0..=100))]
        scroll: Vec<u32>,
        /// Height of that screen, in px
        #[arg(long, requires = "scroll", default_value_t = 900, value_parser = clap::value_parser!(u32).range(200..=3000))]
        screen: u32,
    },
    /// Validate a working folder and replace changed artboards in the store
    Publish {
        /// Design ID
        id: String,
        /// Source directory containing `artboards.json` and `NN-name.html` artboards
        dir: PathBuf,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Open specific artboards for one change (keeping their previous version) or allow adding one
    Change {
        /// Design ID
        id: String,
        /// Artboard files to open for change
        files: Vec<String>,
        /// Allow the next publish that changes something to add one artboard (up to 6 total)
        #[arg(long)]
        add: bool,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Swap an artboard with its previous version
    Undo {
        /// Design ID
        id: String,
        /// Artboard file to restore
        file: String,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Choose an artboard (or clear the choice with `--none`), recording the answer
    Choose {
        /// Design ID
        id: String,
        /// Artboard file to choose
        #[arg(conflicts_with = "none", required_unless_present = "none")]
        file: Option<String>,
        /// Clear the current choice
        #[arg(long)]
        none: bool,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Wait for unread answers, print them, and mark them as read (exit 3 on timeout)
    Wait {
        /// Design IDs to watch (default: any active design)
        ids: Vec<String>,
        /// Maximum seconds to wait before exiting with code 3
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<f64>,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Mark a design as done without deleting its files
    Done {
        /// Design ID
        id: String,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Reopen a finished design
    Open {
        /// Design ID
        id: String,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artboard {
    pub file: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub tradeoff: String,
    pub version: u32,
    pub changed_at: String,
    /// Whether there is a version for `undo` to go back to.
    #[serde(default)]
    pub has_previous: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtboardMeta {
    pub file: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub tradeoff: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Design {
    pub id: String,
    pub project: String,
    pub brief: String,
    pub active: bool,
    pub since: String,
    pub designer: Option<String>,
    pub chosen: Option<String>,
    pub artboards: Vec<Artboard>,
    pub open_for_change: Vec<String>,
    #[serde(default)]
    pub allow_add: bool,
    pub seen: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FeedbackKind {
    Choose,
    Unchoose,
    Change,
    Done,
    Undo,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FeedbackPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedbackEntry {
    pub n: u64,
    pub at: String,
    pub kind: FeedbackKind,
    pub file: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    /// Version of `file` when a change was asked for: a later one answers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignSummary {
    pub id: String,
    pub project: String,
    pub active: bool,
    pub since: String,
    pub designer: Option<String>,
    pub chosen: Option<String>,
    pub artboards: usize,
    pub waiting: usize,
    pub answers: usize,
    pub dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignShow {
    pub design: Design,
    pub dir: PathBuf,
    pub waiting: usize,
    pub answers: Vec<FeedbackEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutResult {
    pub id: String,
    pub dir: PathBuf,
    pub artboards: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishResult {
    pub id: String,
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub unchanged: Vec<String>,
    pub chosen_cleared: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignFeedbackBatch {
    pub id: String,
    pub project: String,
    pub answers: Vec<FeedbackEntry>,
}

/// Creates a new active, empty design under `<config_dir>/designs/<id>/`.
pub fn new_design(
    paths: &Paths,
    hc: &HcClient,
    id: &str,
    project: &str,
    brief: &str,
) -> Result<Design> {
    guard::require_central(hc, "create a design")?;
    validate_design_id(id)?;
    validate_project_name(project)?;
    validate_brief(brief)?;

    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let dir = create_new_design_dir(paths, id)?;

    let record = Record {
        id: id.to_string(),
        project: project.to_string(),
        brief: brief.trim().to_string(),
        active: true,
        since: utc_now_rfc3339(),
        designer: None,
        chosen: None,
        artboards: Vec::new(),
        open_for_change: Vec::new(),
        allow_add: false,
        seen: 0,
        answers: Vec::new(),
    };
    commit(&dir, &record, &[])?;
    Ok(record.design())
}

/// Assigns `run` as the designer of design `id` (replacing any previous designer).
pub fn assign_design(paths: &Paths, hc: &HcClient, id: &str, run: &str) -> Result<Design> {
    guard::require_central(hc, "assign a designer")?;
    validate_design_id(id)?;
    validate_slug(run).with_context(|| format!("invalid designer run name '{run}'"))?;

    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let (dir, mut record) = load(paths, id)?;
    record.designer = Some(run.to_string());
    commit(&dir, &record, &[])?;
    Ok(record.design())
}

/// Design `id`, or how to create it.
fn existing_design(paths: &Paths, id: &str) -> Result<DesignShow> {
    let dir = paths.design_dir(id)?;
    if fs::symlink_metadata(&dir).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        bail!(
            "design '{id}' does not exist: create it with `vesapa-galaxy design new {id} --project <project> --brief <text>`, or see `vesapa-galaxy design ls --all`"
        );
    }
    show_design(paths, id)
}

/// Design `id` if it can be worked on.
pub(crate) fn active_design(paths: &Paths, id: &str) -> Result<DesignShow> {
    let shown = existing_design(paths, id)?;
    if !shown.design.active {
        bail!("design '{id}' is not active; run `vesapa-galaxy design open {id}` first");
    }
    Ok(shown)
}

/// The changes the user asked for that are not answered: a later version of the artboard answers
/// one. A request about the design as a whole has no version, so a later publish of any artboard
/// does; times have whole seconds, and a publish in the same second does not count.
pub(crate) fn pending_requests(shown: &DesignShow) -> Vec<&FeedbackEntry> {
    let answered = |request: &FeedbackEntry| {
        shown.design.artboards.iter().any(|board| {
            if request.file.as_ref().is_some_and(|f| *f != board.file) {
                return false;
            }
            match request.version {
                Some(asked) => board.version > asked,
                None => board.changed_at > request.at,
            }
        })
    };
    shown
        .answers
        .iter()
        .filter(|a| a.kind == FeedbackKind::Change && !answered(a))
        .collect()
}

/// Takes `run`, which is closing, off the designs that name it: a later run of that name gets
/// nothing of them.
pub(crate) fn release_designer(paths: &Paths, run: &str) -> Result<()> {
    for found in list_designs(paths, true)? {
        if found.designer.as_deref() == Some(run) {
            restore_designer(paths, &found.id, run, None)?;
        }
    }
    Ok(())
}

/// Makes `run` the designer of the active design `id`, whose designer is still `expected`, and
/// returns who was before.
pub(crate) fn take_designer(
    paths: &Paths,
    id: &str,
    run: &str,
    expected: Option<&str>,
) -> Result<Option<String>> {
    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let (dir, mut record) = load(paths, id)?;
    if !record.active {
        bail!("design '{id}' is not active; run `vesapa-galaxy design open {id}` first");
    }
    if record.designer.as_deref() != expected {
        bail!(
            "another run was made the designer of design '{id}' meanwhile; see `vesapa-galaxy design ls`"
        );
    }
    let previous = record.designer.replace(run.to_string());
    commit(&dir, &record, &[])?;
    Ok(previous)
}

/// Undoes [`take_designer`], unless somebody else was made the designer meanwhile.
pub(crate) fn restore_designer(
    paths: &Paths,
    id: &str,
    run: &str,
    previous: Option<String>,
) -> Result<()> {
    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let (dir, mut record) = load(paths, id)?;
    if record.designer.as_deref() != Some(run) {
        return Ok(());
    }
    record.designer = previous;
    commit(&dir, &record, &[])
}

/// The IDs of the folders of the store that hold a design, or that are damaged in a way that keeps
/// us from telling: whoever reads one of those finds out.
fn design_ids(paths: &Paths) -> Result<Vec<String>> {
    if !ensure_designs_root(paths, false)? {
        return Ok(Vec::new());
    }
    let root = paths.designs_dir();
    let entries = fs::read_dir(&root)
        .with_context(|| format!("failed to list designs directory {}", root.display()))?;

    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("failed to read entry in {}", root.display()))?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if validate_design_id(&name).is_err() {
            continue;
        }
        let empty = fs::symlink_metadata(entry.path()).is_ok_and(|m| {
            !m.file_type().is_symlink()
                && (!m.is_dir() || holds_design(&entry.path()).is_ok_and(|holds| !holds))
        });
        if !empty {
            ids.push(name);
        }
    }
    ids.sort();
    Ok(ids)
}

/// Like [`load`], but a damaged design is an error that names what is wrong with it.
fn load_listed(paths: &Paths, id: &str) -> Result<(PathBuf, Record)> {
    let dir = paths.design_dir(id)?;
    inspect_dir_no_symlink(&dir, "design directory")?;
    let record = read_record(&dir)?;
    Ok((dir, record))
}

fn warn_damaged(id: &str, err: &anyhow::Error) {
    eprintln!("warning: design '{id}' is damaged and was left out: {err:#}");
}

/// Lists active designs, or all designs when `all` is true. A damaged design is named in a warning
/// and left out.
pub fn list_designs(paths: &Paths, all: bool) -> Result<Vec<DesignSummary>> {
    let mut out = Vec::new();
    for id in design_ids(paths)? {
        let (dir, record) = match load_listed(paths, &id) {
            Ok(found) => found,
            Err(err) => {
                warn_damaged(&id, &err);
                continue;
            }
        };
        if !all && !record.active {
            continue;
        }
        out.push(DesignSummary {
            waiting: record.waiting(),
            answers: record.answers.len(),
            artboards: record.artboards.len(),
            id: record.id,
            project: record.project,
            active: record.active,
            since: record.since,
            designer: record.designer,
            chosen: record.chosen,
            dir,
        });
    }
    Ok(out)
}

/// Loads one design, its store folder, and its answers.
pub fn show_design(paths: &Paths, id: &str) -> Result<DesignShow> {
    let (dir, record) = load(paths, id)?;
    Ok(DesignShow {
        design: record.design(),
        dir,
        waiting: record.waiting(),
        answers: record.answers,
    })
}

/// Chooses an artboard (`Some(file)`) or clears the choice (`None`), recording the answer via
/// [`record_feedback`].
pub fn choose_design(
    paths: &Paths,
    hc: &HcClient,
    id: &str,
    file: Option<&str>,
) -> Result<FeedbackEntry> {
    guard::require_central(hc, "choose a design artboard")?;
    match file {
        Some(f) => record_feedback(paths, id, FeedbackKind::Choose, Some(f), "", None),
        None => record_feedback(paths, id, FeedbackKind::Unchoose, None, "", None),
    }
}

/// Public API for adding a user answer to a design (used by both `vesapa-galaxy design choose` and
/// the map server).
///
/// Validates:
/// - `id` is a valid existing active design (and the store contains no symlinks);
/// - `file` is required for `Choose` (and whenever `point` is set), forbidden for `Unchoose` and
///   `Done`, and whenever present must name a published artboard of that design;
/// - `text` is at most 2000 characters (CRLF normalized to LF; `\n` allowed, other control
///   characters refused; non-empty for `Change`);
/// - `point` coordinates `x` and `y` are finite numbers in `0.0..=100.0`.
pub fn record_feedback(
    paths: &Paths,
    id: &str,
    kind: FeedbackKind,
    file: Option<&str>,
    text: &str,
    point: Option<FeedbackPoint>,
) -> Result<FeedbackEntry> {
    validate_design_id(id)?;
    let normalized_text = normalize_and_validate_feedback_payload(text, point)?;

    match kind {
        FeedbackKind::Choose => {
            let Some(f) = file else {
                bail!("'choose' feedback requires an artboard file");
            };
            validate_artboard_filename(f)?;
        }
        FeedbackKind::Unchoose => {
            if file.is_some() {
                bail!("'unchoose' feedback must not specify a file");
            }
            if point.is_some() {
                bail!("'unchoose' feedback must not specify a point");
            }
        }
        FeedbackKind::Done => {
            if file.is_some() {
                bail!("'done' feedback must not specify a file");
            }
            if point.is_some() {
                bail!("'done' feedback must not specify a point");
            }
        }
        FeedbackKind::Undo => {
            let Some(f) = file else {
                bail!("'undo' feedback requires an artboard file");
            };
            validate_artboard_filename(f)?;
            if point.is_some() {
                bail!("'undo' feedback must not specify a point");
            }
        }
        FeedbackKind::Change => {
            if normalized_text.trim().is_empty() {
                bail!("'change' feedback requires non-empty text");
            }
            if let Some(f) = file {
                validate_artboard_filename(f)?;
            } else if point.is_some() {
                bail!("a marked point requires an artboard file");
            }
        }
    }

    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let (dir, mut record) = load(paths, id)?;

    if !record.active {
        bail!("design '{id}' is not active; run `vesapa-galaxy design open {id}` first");
    }

    if let Some(f) = file
        && record.artboard(f).is_none()
    {
        bail!("artboard '{f}' is not part of design '{id}'");
    }

    match kind {
        FeedbackKind::Choose => record.chosen = file.map(str::to_string),
        FeedbackKind::Unchoose => record.chosen = None,
        FeedbackKind::Change | FeedbackKind::Done | FeedbackKind::Undo => {}
    }
    let entry = add_answer(&mut record, kind, file, normalized_text, point);
    commit(&dir, &record, &[])?;
    Ok(entry)
}

/// Adds the next answer to `record`. The caller holds the lock of the design and commits it,
/// together with whatever else the answer does.
fn add_answer(
    record: &mut Record,
    kind: FeedbackKind,
    file: Option<&str>,
    text: String,
    point: Option<FeedbackPoint>,
) -> FeedbackEntry {
    let entry = FeedbackEntry {
        n: record.answers.last().map_or(1, |e| e.n + 1),
        at: utc_now_rfc3339(),
        kind,
        file: file.map(str::to_string),
        text,
        x: point.map(|p| p.x),
        y: point.map(|p| p.y),
        version: (kind == FeedbackKind::Change)
            .then(|| file.and_then(|f| record.artboard(f)))
            .flatten()
            .map(|a| a.current.version),
    };
    record.answers.push(entry.clone());
    entry
}

/// Waits until unread answers exist for any of `ids` (or any active design when `ids` is empty),
/// hands them to `deliver`, and only when it succeeds marks them as read: an answer may come twice,
/// but is never lost. Returns `Ok(false)` when `timeout_secs` elapses without unread answers.
pub fn wait_designs(
    paths: &Paths,
    hc: &HcClient,
    ids: &[String],
    timeout_secs: Option<f64>,
    deliver: impl FnOnce(&[DesignFeedbackBatch]) -> Result<()>,
) -> Result<bool> {
    guard::require_central(hc, "wait for design answers")?;

    if let Some(secs) = timeout_secs
        && (!secs.is_finite() || secs < 0.0)
    {
        bail!("invalid --timeout {secs}: expected a non-negative finite number of seconds");
    }

    let mut watched_ids = Vec::new();
    for id in ids {
        validate_design_id(id)?;
        // A damaged one is named in the warning of the loop, and does not stop the others.
        if !design_ids(paths)?.contains(id) {
            existing_design_dir(paths, id)?;
        }
        if !watched_ids.contains(id) {
            watched_ids.push(id.clone());
        }
    }

    let poll_ms = std::env::var(WAIT_POLL_ENV)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_WAIT_POLL_MS)
        .clamp(10, 5_000);
    let poll_interval = Duration::from_millis(poll_ms);
    let deadline = timeout_secs.map(|s| Instant::now() + Duration::from_secs_f64(s));
    let time_left = || deadline.map(|end| end.saturating_duration_since(Instant::now()));

    let mut warned = BTreeSet::new();
    // The claims keep another `wait` from printing the same answers meanwhile.
    let (batches, _claims) = loop {
        let candidates = if watched_ids.is_empty() {
            // Finished ones too: a design that the user ended in the map has one last answer.
            design_ids(paths)?
        } else {
            watched_ids.clone()
        };

        let mut batches = Vec::new();
        let mut claims = Vec::new();
        let mut damaged = 0;
        for id in &candidates {
            let mut read = || match load_listed(paths, id) {
                Ok((_, record)) => Some(record),
                Err(err) => {
                    if warned.insert(id.clone()) {
                        warn_damaged(id, &err);
                    }
                    None
                }
            };
            // Without the lock first: `design.json` is always whole.
            let Some(peek) = read() else {
                damaged += 1;
                continue;
            };
            if peek.waiting() == 0 {
                continue;
            }
            let Some(claim) = DesignLock::delivery(paths, id)? else {
                continue;
            };
            // A design that another command holds is looked at again in the next round.
            let limit = time_left().map_or(poll_interval, |left| left.min(poll_interval));
            let Some(_lock) = DesignLock::exclusive_within(paths, id, limit)? else {
                continue;
            };
            let Some(record) = read() else {
                continue;
            };
            let unseen: Vec<FeedbackEntry> = record
                .answers
                .into_iter()
                .filter(|a| a.n > record.seen)
                .collect();
            if unseen.is_empty() {
                continue;
            }
            claims.push(claim);
            batches.push(DesignFeedbackBatch {
                id: record.id,
                project: record.project,
                answers: unseen,
            });
        }

        if !batches.is_empty() {
            break (batches, claims);
        }
        if !watched_ids.is_empty() && damaged == watched_ids.len() {
            bail!(
                "none of the designs to watch can be read: {}",
                watched_ids.join(", ")
            );
        }

        match time_left() {
            Some(Duration::ZERO) => return Ok(false),
            Some(left) => thread::sleep(poll_interval.min(left)),
            None => thread::sleep(poll_interval),
        }
    };

    deliver(&batches)?;
    kill_point("answers printed");

    for batch in &batches {
        let last = batch.answers.last().map_or(0, |a| a.n);
        if let Err(err) = mark_read(paths, &batch.id, last, time_left()) {
            eprintln!(
                "warning: the answers of design '{}' were printed but not marked as read, so they will come again: {err:#}",
                batch.id
            );
        }
        kill_point("answers marked as read");
    }
    Ok(true)
}

/// Marks the answers of design `id` up to `last` as read, waiting for it at most `limit`.
fn mark_read(paths: &Paths, id: &str, last: u64, limit: Option<Duration>) -> Result<()> {
    let _lock = match limit {
        // The answers are out already: a short grace spares printing them again.
        Some(limit) => DesignLock::exclusive_within(paths, id, limit.max(MARK_GRACE))?
            .context("another command is using the design")?,
        None => DesignLock::wait_exclusive(paths, id)?,
    };
    let (dir, mut record) = load(paths, id)?;
    if record.seen < last {
        record.seen = last;
        commit(&dir, &record, &[])?;
    }
    Ok(())
}

/// Marks a design as done (`active = false`) without deleting any files.
pub fn done_design(paths: &Paths, hc: &HcClient, id: &str) -> Result<Design> {
    guard::require_central(hc, "finish a design")?;
    validate_design_id(id)?;

    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let (dir, mut record) = load(paths, id)?;
    if record.active {
        record.active = false;
        commit(&dir, &record, &[])?;
    }
    Ok(record.design())
}

/// Reopens a finished design (`active = true`).
pub fn open_design(paths: &Paths, hc: &HcClient, id: &str) -> Result<Design> {
    guard::require_central(hc, "reopen a design")?;
    validate_design_id(id)?;

    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let (dir, mut record) = load(paths, id)?;
    if !record.active {
        record.active = true;
        record.since = utc_now_rfc3339();
        commit(&dir, &record, &[])?;
    }
    Ok(record.design())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::design::store::{ARTBOARDS_DIR, DESIGN_JSON, seam};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use tempfile::TempDir;

    pub(super) fn test_paths(tmp: &TempDir) -> Paths {
        Paths::resolve(
            Some(tmp.path().join("cfg")),
            Some(tmp.path().join("data")),
            Some(tmp.path().to_path_buf()),
        )
        .unwrap()
    }

    /// Stub `hc` that always identifies the caller as Central/user (no `galaxy=1` label),
    /// even when the test runner itself runs inside an `hc` worker terminal.
    /// Written once to avoid Linux `ETXTBSY` when parallel test threads fork while writing.
    pub(super) fn central_hc() -> HcClient {
        static BIN: std::sync::OnceLock<(TempDir, PathBuf)> = std::sync::OnceLock::new();
        let (_, bin) = BIN.get_or_init(|| {
            let dir = TempDir::new().unwrap();
            let path = dir.path().join("stub-hc-user");
            fs::write(
                &path,
                "#!/bin/sh\nprintf '{\"address\":\"t0\",\"name\":null,\"parent\":null,\"state\":\"live\",\"labels\":{}}\\n'\n",
            )
            .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            (dir, path)
        });
        HcClient::new(bin.to_string_lossy().to_string())
    }

    pub(super) fn write_dir(dir: &Path, items: &[(&str, &str, &str)]) {
        fs::create_dir_all(dir).unwrap();
        let metas: Vec<ArtboardMeta> = items
            .iter()
            .map(|(file, title, html)| {
                fs::write(dir.join(file), html).unwrap();
                ArtboardMeta {
                    file: (*file).to_string(),
                    title: (*title).to_string(),
                    width: 1024,
                    height: 768,
                    tradeoff: "tradeoff".to_string(),
                }
            })
            .collect();
        fs::write(
            dir.join(ARTBOARDS_JSON),
            serde_json::to_string_pretty(&metas).unwrap(),
        )
        .unwrap();
    }

    /// Every file of the store folder of a design, and its content.
    fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        for sub in ["", ARTBOARDS_DIR] {
            let Ok(entries) = fs::read_dir(dir.join(sub)) else {
                continue;
            };
            for entry in entries.map(Result::unwrap) {
                if entry.path().is_file() {
                    let name = format!("{sub}/{}", entry.file_name().to_string_lossy());
                    out.push((name, fs::read(entry.path()).unwrap()));
                }
            }
        }
        out.sort();
        assert!(
            out.iter()
                .any(|(name, _)| name == &format!("/{DESIGN_JSON}"))
        );
        out
    }

    #[test]
    fn test_publish_halfway_failure_leaves_design_unchanged() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let hc = central_hc();

        new_design(&paths, &hc, "login-new", "atlas-api", "Rollback test").unwrap();
        let dir1 = tmp.path().join("v1");
        write_dir(
            &dir1,
            &[
                ("01-a.html", "A", "<html><body>A v1</body></html>"),
                ("02-b.html", "B", "<html><body>B v1</body></html>"),
            ],
        );
        publish_design(&paths, &hc, "login-new", &dir1).unwrap();
        choose_design(&paths, &hc, "login-new", Some("01-a.html")).unwrap();
        change_design(
            &paths,
            &hc,
            "login-new",
            &["01-a.html".to_string(), "02-b.html".to_string()],
            false,
        )
        .unwrap();

        let store_dir = paths.design_dir("login-new").unwrap();
        let before = snapshot(&store_dir);

        let dir2 = tmp.path().join("v2");
        write_dir(
            &dir2,
            &[
                ("01-a.html", "A v2", "<html><body>A v2</body></html>"),
                ("02-b.html", "B v2", "<html><body>B v2</body></html>"),
            ],
        );

        // Fail after both artboards are written, before design.json is replaced
        seam::fail_before_rename(true);
        let err = publish_design(&paths, &hc, "login-new", &dir2).unwrap_err();
        seam::fail_before_rename(false);
        assert!(format!("{err:#}").contains("simulated disk failure"));

        assert_eq!(snapshot(&store_dir), before);
    }

    #[test]
    fn test_undo_halfway_failure_leaves_design_unchanged() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let hc = central_hc();

        new_design(&paths, &hc, "login-new", "atlas-api", "Undo rollback").unwrap();
        let dir1 = tmp.path().join("v1");
        write_dir(&dir1, &[("01-a.html", "A", "<html><body>v1</body></html>")]);
        publish_design(&paths, &hc, "login-new", &dir1).unwrap();
        change_design(&paths, &hc, "login-new", &["01-a.html".to_string()], false).unwrap();

        let dir2 = tmp.path().join("v2");
        write_dir(&dir2, &[("01-a.html", "A", "<html><body>v2</body></html>")]);
        publish_design(&paths, &hc, "login-new", &dir2).unwrap();

        let store_dir = paths.design_dir("login-new").unwrap();
        let before = snapshot(&store_dir);

        seam::fail_before_rename(true);
        assert!(undo_design(&paths, &hc, "login-new", "01-a.html").is_err());
        seam::fail_before_rename(false);

        assert_eq!(snapshot(&store_dir), before);
    }

    #[test]
    fn test_record_feedback_halfway_failure_leaves_no_answer() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let hc = central_hc();

        new_design(&paths, &hc, "login-new", "atlas-api", "Feedback rollback").unwrap();
        let dir1 = tmp.path().join("v1");
        write_dir(&dir1, &[("01-a.html", "A", "<html><body>A</body></html>")]);
        publish_design(&paths, &hc, "login-new", &dir1).unwrap();

        let store_dir = paths.design_dir("login-new").unwrap();
        let before = snapshot(&store_dir);

        seam::fail_before_rename(true);
        assert!(
            record_feedback(
                &paths,
                "login-new",
                FeedbackKind::Choose,
                Some("01-a.html"),
                "",
                None
            )
            .is_err()
        );
        seam::fail_before_rename(false);

        assert_eq!(snapshot(&store_dir), before);
    }

    #[test]
    fn test_checkout_into_run_writes_only_into_the_folder_of_that_run() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let hc = central_hc();
        new_design(&paths, &hc, "login-new", "atlas-api", "Spawn").unwrap();
        let work = tmp.path().join("v1");
        write_dir(&work, &[("01-a.html", "A", "<p>a</p>")]);
        publish_design(&paths, &hc, "login-new", &work).unwrap();

        let own = paths.run_dir("designer-a").unwrap().join("tmp/v1");
        crate::design::publish::checkout_into_run(&paths, "login-new", "designer-a", &own).unwrap();
        assert!(own.join("01-a.html").is_file());

        let other = paths.run_dir("designer-b").unwrap().join("tmp/v1");
        let err =
            crate::design::publish::checkout_into_run(&paths, "login-new", "designer-a", &other)
                .unwrap_err();
        assert!(
            format!("{err:#}").contains("inside the data folder"),
            "{err:#}"
        );
        assert!(!other.exists());
    }
}
