//! What the user does from the map. There is no caller to check: the map server only listens to
//! whoever holds its token. Each action leaves an answer for Central, which reads it with
//! `design wait`.

use crate::design::check::{normalize_and_validate_feedback_payload, validate_artboard_filename};
use crate::design::publish::plan_undo;
use crate::design::store::{
    DESIGN_JSON, PlannedWrite, commit_atomic_batch, existing_design_dir, read_design_file,
    serialize_design,
};
use crate::design::{Design, FeedbackEntry, FeedbackKind, FeedbackPoint, plan_feedback};
use crate::guard::DesignLock;
use crate::paths::Paths;
use anyhow::anyhow;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

/// One thing that the user asks for in the view of a design.
#[derive(Debug, Clone, PartialEq)]
pub enum UserAction {
    Choose {
        file: String,
    },
    Unchoose,
    Change {
        file: Option<String>,
        text: String,
        point: Option<FeedbackPoint>,
    },
    Undo {
        file: String,
    },
    End,
}

/// Why an action was not done, apart enough to tell the user.
#[derive(Debug)]
pub enum ActionError {
    /// No such design, or it is not active any more.
    NoDesign,
    NoArtboard,
    NoPrevious,
    /// Another command holds the design.
    Busy,
    Invalid(anyhow::Error),
    Failed(anyhow::Error),
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDesign => f.write_str("no active design with that ID"),
            Self::NoArtboard => f.write_str("that artboard is not part of the design"),
            Self::NoPrevious => f.write_str("there is no previous version of that artboard"),
            Self::Busy => f.write_str("another command is using the design"),
            Self::Invalid(err) | Self::Failed(err) => write!(f, "{err:#}"),
        }
    }
}

impl std::error::Error for ActionError {}

/// Does `action` on the design `id`, waiting for it at most `lock_limit`.
pub fn user_action(
    paths: &Paths,
    id: &str,
    action: &UserAction,
    lock_limit: Duration,
) -> Result<FeedbackEntry, ActionError> {
    // The text and the files are checked before anything is opened.
    let (kind, file, text, point) = match action {
        UserAction::Choose { file } => (FeedbackKind::Choose, Some(file.as_str()), "", None),
        UserAction::Unchoose => (FeedbackKind::Unchoose, None, "", None),
        UserAction::Change { file, text, point } => {
            (FeedbackKind::Change, file.as_deref(), text.as_str(), *point)
        }
        UserAction::Undo { file } => (FeedbackKind::Undo, Some(file.as_str()), "", None),
        UserAction::End => (FeedbackKind::Done, None, "", None),
    };
    let text =
        normalize_and_validate_feedback_payload(text, point).map_err(ActionError::Invalid)?;
    if kind == FeedbackKind::Change && text.trim().is_empty() {
        return Err(ActionError::Invalid(anyhow!("a change needs a text")));
    }
    if point.is_some() && file.is_none() {
        return Err(ActionError::Invalid(anyhow!(
            "a marked point needs an artboard"
        )));
    }
    if let Some(file) = file {
        validate_artboard_filename(file).map_err(ActionError::Invalid)?;
    }

    let (dir, _, _) = active_design(paths, id)?;
    let _lock = DesignLock::exclusive_within(paths, id, lock_limit)
        .map_err(ActionError::Failed)?
        .ok_or(ActionError::Busy)?;
    // Read again: it may have changed while we waited for it.
    let (_, mut design, orig_json) = active_design(paths, id)?;
    if let Some(file) = file
        && !design.artboards.iter().any(|a| a.file == file)
    {
        return Err(ActionError::NoArtboard);
    }

    let (entry, answer) =
        plan_feedback(&dir, &design, kind, file, text, point).map_err(ActionError::Failed)?;
    let mut writes = vec![answer];
    match action {
        UserAction::Choose { file } => design.chosen = Some(file.clone()),
        UserAction::Unchoose => design.chosen = None,
        UserAction::Change { .. } => {}
        UserAction::Undo { file } => {
            writes.extend(plan_undo(&dir, &mut design, file).map_err(|err| {
                if err.to_string().starts_with("no previous version") {
                    ActionError::NoPrevious
                } else {
                    ActionError::Failed(err)
                }
            })?);
        }
        UserAction::End => design.active = false,
    }
    if !matches!(action, UserAction::Change { .. }) {
        writes.push(PlannedWrite {
            dest: dir.join(DESIGN_JSON),
            new_bytes: serialize_design(&design).map_err(ActionError::Failed)?,
            orig_bytes: Some(orig_json),
        });
    }
    commit_atomic_batch(&writes).map_err(ActionError::Failed)?;
    Ok(entry)
}

fn active_design(paths: &Paths, id: &str) -> Result<(PathBuf, Design, Vec<u8>), ActionError> {
    let dir = existing_design_dir(paths, id).map_err(|_| ActionError::NoDesign)?;
    let (design, raw) = read_design_file(&dir).map_err(ActionError::Failed)?;
    if !design.active {
        return Err(ActionError::NoDesign);
    }
    Ok((dir, design, raw))
}
