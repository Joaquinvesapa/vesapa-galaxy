//! Private design store and `vesapa-galaxy design ...` commands.

pub(crate) mod check;
mod chosen;
mod format;
mod into_run;
mod publish;
mod read;
pub(crate) mod store;
mod user;

pub use chosen::{ChosenArtboard, read_chosen};
pub use format::{
    format_change_result, format_design_show, format_designs_table, format_publish_result,
    format_wait_batches,
};
pub(crate) use into_run::checkout_into_run;
pub use publish::{change_design, checkout_design, publish_design, undo_design};
pub use read::{Which, read_artboard};
pub use user::{ActionError, UserAction, user_action};

use crate::design::check::{
    normalize_and_validate_feedback_payload, validate_artboard_filename, validate_brief,
    validate_project_name,
};
use crate::design::store::{
    DESIGN_JSON, FEEDBACK_JSONL, PlannedWrite, commit_atomic_batch, create_new_design_dir,
    ensure_designs_root, ensure_regular_or_missing, existing_design_dir, read_design_file,
    read_feedback_file, serialize_design,
};
use crate::guard::{self, DesignLock};
use crate::hc::HcClient;
use crate::paths::{Paths, validate_design_id, validate_slug};
use crate::spawn::{utc_now_rfc3339, write_file_atomic_0600};
use anyhow::{Context, Result, bail};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const ARTBOARDS_JSON: &str = "artboards.json";
const DEFAULT_WAIT_POLL_MS: u64 = 100;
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
    /// Open specific artboards for one change (saving `.previous/`) or allow adding one artboard
    Change {
        /// Design ID
        id: String,
        /// Artboard files to open for change
        files: Vec<String>,
        /// Allow the next publish to add one new artboard (up to 6 total)
        #[arg(long)]
        add: bool,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Swap an artboard with its previous version in `.previous/`
    Undo {
        /// Design ID
        id: String,
        /// Artboard file to restore
        file: String,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Choose an artboard (or clear the choice with `--none`), recording it in `feedback.jsonl`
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

    let design = Design {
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
    };
    let bytes = serialize_design(&design)?;
    if let Err(err) = write_file_atomic_0600(&dir.join(DESIGN_JSON), &bytes) {
        let _ = fs::remove_dir_all(&dir);
        return Err(err);
    }
    Ok(design)
}

/// Assigns `run` as the designer of design `id` (replacing any previous designer).
pub fn assign_design(paths: &Paths, hc: &HcClient, id: &str, run: &str) -> Result<Design> {
    guard::require_central(hc, "assign a designer")?;
    validate_design_id(id)?;
    validate_slug(run).with_context(|| format!("invalid designer run name '{run}'"))?;

    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let dir = existing_design_dir(paths, id)?;
    let (mut design, orig_json) = read_design_file(&dir)?;
    design.designer = Some(run.to_string());
    let new_json = serialize_design(&design)?;
    commit_atomic_batch(&[PlannedWrite {
        dest: dir.join(DESIGN_JSON),
        new_bytes: new_json,
        orig_bytes: Some(orig_json),
    }])?;
    Ok(design)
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

/// Makes `run` the designer of the active design `id`, and returns who was before.
pub(crate) fn take_designer(paths: &Paths, id: &str, run: &str) -> Result<Option<String>> {
    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let dir = existing_design_dir(paths, id)?;
    let (mut design, orig_json) = read_design_file(&dir)?;
    if !design.active {
        bail!("design '{id}' is not active; run `vesapa-galaxy design open {id}` first");
    }
    let previous = design.designer.replace(run.to_string());
    write_design(&dir, &design, orig_json)?;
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
    let dir = existing_design_dir(paths, id)?;
    let (mut design, orig_json) = read_design_file(&dir)?;
    if design.designer.as_deref() != Some(run) {
        return Ok(());
    }
    design.designer = previous;
    write_design(&dir, &design, orig_json)
}

fn write_design(dir: &std::path::Path, design: &Design, orig_json: Vec<u8>) -> Result<()> {
    commit_atomic_batch(&[PlannedWrite {
        dest: dir.join(DESIGN_JSON),
        new_bytes: serialize_design(design)?,
        orig_bytes: Some(orig_json),
    }])
}

/// Lists active designs, or all designs when `all` is true.
pub fn list_designs(paths: &Paths, all: bool) -> Result<Vec<DesignSummary>> {
    if !ensure_designs_root(paths, false)? {
        return Ok(Vec::new());
    }
    let root = paths.designs_dir();
    let entries = fs::read_dir(&root)
        .with_context(|| format!("failed to list designs directory {}", root.display()))?;

    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("failed to read entry in {}", root.display()))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .with_context(|| format!("failed to inspect {}", path.display()))?;
        if meta.file_type().is_symlink() {
            bail!(
                "refusing to use symlinked entry in designs store: {}",
                path.display()
            );
        }
        if !meta.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if validate_design_id(&name).is_ok() {
            ids.push(name);
        }
    }
    ids.sort();

    let mut out = Vec::new();
    for id in ids {
        let dir = paths.design_dir(&id)?;
        let (design, _) = read_design_file(&dir)?;
        if !all && !design.active {
            continue;
        }
        let (answers, _) = read_feedback_file(&dir)?;
        let waiting = answers.iter().filter(|a| a.n > design.seen).count();
        out.push(DesignSummary {
            id: design.id,
            project: design.project,
            active: design.active,
            since: design.since,
            designer: design.designer,
            chosen: design.chosen,
            artboards: design.artboards.len(),
            waiting,
            answers: answers.len(),
            dir,
        });
    }
    Ok(out)
}

/// Loads one design, its store folder, and its answers.
pub fn show_design(paths: &Paths, id: &str) -> Result<DesignShow> {
    let dir = existing_design_dir(paths, id)?;
    let (design, _) = read_design_file(&dir)?;
    let (answers, _) = read_feedback_file(&dir)?;
    let waiting = answers.iter().filter(|a| a.n > design.seen).count();
    Ok(DesignShow {
        design,
        dir,
        waiting,
        answers,
    })
}

/// Chooses an artboard (`Some(file)`) or clears the choice (`None`), recording the answer in
/// `feedback.jsonl` via [`record_feedback`].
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

/// Public API for adding a user answer to `<config_dir>/designs/<id>/feedback.jsonl` (used by
/// both `vesapa-galaxy design choose` and the map server).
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
    let store_dir = existing_design_dir(paths, id)?;
    let (mut design, orig_json) = read_design_file(&store_dir)?;

    if !design.active {
        bail!("design '{id}' is not active; run `vesapa-galaxy design open {id}` first");
    }

    if let Some(f) = file
        && !design.artboards.iter().any(|ab| ab.file == f)
    {
        bail!("artboard '{f}' is not part of design '{id}'");
    }

    let (entry, write) = plan_feedback(&store_dir, &design, kind, file, normalized_text, point)?;
    let mut writes = vec![write];

    match kind {
        FeedbackKind::Choose => {
            design.chosen = file.map(str::to_string);
            writes.push(PlannedWrite {
                dest: store_dir.join(DESIGN_JSON),
                new_bytes: serialize_design(&design)?,
                orig_bytes: Some(orig_json),
            });
        }
        FeedbackKind::Unchoose => {
            design.chosen = None;
            writes.push(PlannedWrite {
                dest: store_dir.join(DESIGN_JSON),
                new_bytes: serialize_design(&design)?,
                orig_bytes: Some(orig_json),
            });
        }
        FeedbackKind::Change | FeedbackKind::Done | FeedbackKind::Undo => {}
    }

    commit_atomic_batch(&writes)?;
    Ok(entry)
}

/// The next line of `feedback.jsonl` and the write that adds it. The caller holds the lock of the
/// design and commits the write, alone or with others.
fn plan_feedback(
    store_dir: &Path,
    design: &Design,
    kind: FeedbackKind,
    file: Option<&str>,
    text: String,
    point: Option<FeedbackPoint>,
) -> Result<(FeedbackEntry, PlannedWrite)> {
    let fb_path = store_dir.join(FEEDBACK_JSONL);
    let had_fb_file = ensure_regular_or_missing(&fb_path, "feedback file")?;
    let (existing_entries, orig_fb_bytes) = read_feedback_file(store_dir)?;
    let next_n = existing_entries.last().map_or(1, |e| e.n + 1);

    let entry = FeedbackEntry {
        n: next_n,
        at: utc_now_rfc3339(),
        kind,
        file: file.map(str::to_string),
        text,
        x: point.map(|p| p.x),
        y: point.map(|p| p.y),
        version: (kind == FeedbackKind::Change)
            .then(|| {
                design
                    .artboards
                    .iter()
                    .find(|a| Some(a.file.as_str()) == file)
            })
            .flatten()
            .map(|a| a.version),
    };

    let mut new_fb_bytes = orig_fb_bytes.clone();
    if !new_fb_bytes.is_empty() && !new_fb_bytes.ends_with(b"\n") {
        new_fb_bytes.push(b'\n');
    }
    let line = serde_json::to_string(&entry).context("failed to serialize feedback entry")?;
    new_fb_bytes.extend_from_slice(line.as_bytes());
    new_fb_bytes.push(b'\n');

    Ok((
        entry,
        PlannedWrite {
            dest: fb_path,
            new_bytes: new_fb_bytes,
            orig_bytes: had_fb_file.then_some(orig_fb_bytes),
        },
    ))
}

/// Waits until unread answers exist for any of `ids` (or any active design when `ids` is empty),
/// marks them as read in `design.json`, and returns them. Returns `Ok(None)` when `timeout_secs`
/// elapses without unread answers.
pub fn wait_designs(
    paths: &Paths,
    hc: &HcClient,
    ids: &[String],
    timeout_secs: Option<f64>,
) -> Result<Option<Vec<DesignFeedbackBatch>>> {
    guard::require_central(hc, "wait for design answers")?;

    if let Some(secs) = timeout_secs
        && (!secs.is_finite() || secs < 0.0)
    {
        bail!("invalid --timeout {secs}: expected a non-negative finite number of seconds");
    }

    let mut watched_ids = Vec::new();
    for id in ids {
        validate_design_id(id)?;
        let _ = existing_design_dir(paths, id)?;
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

    loop {
        let candidates = if watched_ids.is_empty() {
            // A design that the user ended in the map has one last answer to deliver.
            list_designs(paths, true)?
                .into_iter()
                .filter(|d| d.active || d.waiting > 0)
                .map(|d| d.id)
                .collect::<Vec<_>>()
        } else {
            watched_ids.clone()
        };

        let mut batches = Vec::new();
        for id in &candidates {
            if !has_unseen_peek(paths, id)? {
                continue;
            }
            let _lock = DesignLock::wait_exclusive(paths, id)?;
            let dir = existing_design_dir(paths, id)?;
            let (mut design, orig_json) = read_design_file(&dir)?;
            let (answers, _) = read_feedback_file(&dir)?;
            let unseen: Vec<FeedbackEntry> =
                answers.into_iter().filter(|a| a.n > design.seen).collect();
            if unseen.is_empty() {
                continue;
            }
            if let Some(last) = unseen.last() {
                design.seen = last.n;
            }
            commit_atomic_batch(&[PlannedWrite {
                dest: dir.join(DESIGN_JSON),
                new_bytes: serialize_design(&design)?,
                orig_bytes: Some(orig_json),
            }])?;
            batches.push(DesignFeedbackBatch {
                id: design.id,
                project: design.project,
                answers: unseen,
            });
        }

        if !batches.is_empty() {
            return Ok(Some(batches));
        }

        match deadline {
            Some(end) => {
                let now = Instant::now();
                if now >= end {
                    return Ok(None);
                }
                thread::sleep(poll_interval.min(end - now));
            }
            None => thread::sleep(poll_interval),
        }
    }
}

fn has_unseen_peek(paths: &Paths, id: &str) -> Result<bool> {
    let dir = existing_design_dir(paths, id)?;
    let (design, _) = read_design_file(&dir)?;
    let (answers, _) = read_feedback_file(&dir)?;
    Ok(answers.iter().any(|a| a.n > design.seen))
}

/// Marks a design as done (`active = false`) without deleting any files.
pub fn done_design(paths: &Paths, hc: &HcClient, id: &str) -> Result<Design> {
    guard::require_central(hc, "finish a design")?;
    validate_design_id(id)?;

    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let dir = existing_design_dir(paths, id)?;
    let (mut design, orig_json) = read_design_file(&dir)?;
    if design.active {
        design.active = false;
        commit_atomic_batch(&[PlannedWrite {
            dest: dir.join(DESIGN_JSON),
            new_bytes: serialize_design(&design)?,
            orig_bytes: Some(orig_json),
        }])?;
    }
    Ok(design)
}

/// Reopens a finished design (`active = true`).
pub fn open_design(paths: &Paths, hc: &HcClient, id: &str) -> Result<Design> {
    guard::require_central(hc, "reopen a design")?;
    validate_design_id(id)?;

    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let dir = existing_design_dir(paths, id)?;
    let (mut design, orig_json) = read_design_file(&dir)?;
    if !design.active {
        design.active = true;
        design.since = utc_now_rfc3339();
        commit_atomic_batch(&[PlannedWrite {
            dest: dir.join(DESIGN_JSON),
            new_bytes: serialize_design(&design)?,
            orig_bytes: Some(orig_json),
        }])?;
    }
    Ok(design)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::store::{PREVIOUS_DIR, seam};
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn test_paths(tmp: &TempDir) -> Paths {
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
    fn central_hc() -> HcClient {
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

    fn write_dir(dir: &Path, items: &[(&str, &str, &str)]) {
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
        let before_json = fs::read(store_dir.join(DESIGN_JSON)).unwrap();
        let before_a = fs::read(store_dir.join("01-a.html")).unwrap();
        let before_b = fs::read(store_dir.join("02-b.html")).unwrap();

        let dir2 = tmp.path().join("v2");
        write_dir(
            &dir2,
            &[
                ("01-a.html", "A v2", "<html><body>A v2</body></html>"),
                ("02-b.html", "B v2", "<html><body>B v2</body></html>"),
            ],
        );

        // Fail after 01-a.html is renamed into place, before 02-b.html and design.json
        seam::set_before_commit(|step, _dest| {
            if step == 1 {
                bail!("simulated halfway disk failure");
            }
            Ok(())
        });
        let err = publish_design(&paths, &hc, "login-new", &dir2).unwrap_err();
        seam::clear_before_commit();
        assert!(format!("{err:#}").contains("simulated halfway disk failure"));

        assert_eq!(fs::read(store_dir.join(DESIGN_JSON)).unwrap(), before_json);
        assert_eq!(fs::read(store_dir.join("01-a.html")).unwrap(), before_a);
        assert_eq!(fs::read(store_dir.join("02-b.html")).unwrap(), before_b);

        for entry in fs::read_dir(&store_dir).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().to_string();
            assert!(!name.contains(".stage."), "leftover temp file: {name}");
        }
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
        let before_cur = fs::read(store_dir.join("01-a.html")).unwrap();
        let before_prev = fs::read(store_dir.join(PREVIOUS_DIR).join("01-a.html")).unwrap();
        let before_json = fs::read(store_dir.join(DESIGN_JSON)).unwrap();

        seam::set_before_commit(|step, _dest| {
            if step == 2 {
                bail!("simulated design.json failure during undo");
            }
            Ok(())
        });
        assert!(undo_design(&paths, &hc, "login-new", "01-a.html").is_err());
        seam::clear_before_commit();

        assert_eq!(fs::read(store_dir.join("01-a.html")).unwrap(), before_cur);
        assert_eq!(
            fs::read(store_dir.join(PREVIOUS_DIR).join("01-a.html")).unwrap(),
            before_prev
        );
        assert_eq!(fs::read(store_dir.join(DESIGN_JSON)).unwrap(), before_json);
    }

    #[test]
    fn test_record_feedback_halfway_failure_rolls_back_feedback_jsonl() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(&tmp);
        let hc = central_hc();

        new_design(&paths, &hc, "login-new", "atlas-api", "Feedback rollback").unwrap();
        let dir1 = tmp.path().join("v1");
        write_dir(&dir1, &[("01-a.html", "A", "<html><body>A</body></html>")]);
        publish_design(&paths, &hc, "login-new", &dir1).unwrap();

        let store_dir = paths.design_dir("login-new").unwrap();
        let before_json = fs::read(store_dir.join(DESIGN_JSON)).unwrap();

        seam::set_before_commit(|step, _dest| {
            if step == 1 {
                bail!("simulated design.json write failure");
            }
            Ok(())
        });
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
        seam::clear_before_commit();

        assert_eq!(fs::read(store_dir.join(DESIGN_JSON)).unwrap(), before_json);
        assert!(!store_dir.join(FEEDBACK_JSONL).exists());
    }
}
