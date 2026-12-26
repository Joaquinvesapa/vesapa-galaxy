//! The designs that are being worked on, as the map shows them. Only the active ones, each with what
//! the user asked for. A design that cannot be read is left out and named, and nothing else stops.

use crate::design::check::validate_project_name;
use crate::design::{Design, FeedbackEntry, FeedbackKind, Which, read_artboard, show_design};
use crate::map::memo::{Memo, Stamp};
use crate::map::{MapState, ProjectEntry, parse_rfc3339_unix_secs, update_newest_activity};
use crate::paths::{Paths, validate_design_id};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DesignEntry {
    pub id: String,
    pub project: String,
    pub brief: String,
    pub chosen: Option<String>,
    pub designer: Option<DesignerEntry>,
    pub artboards: Vec<ArtboardEntry>,
    pub requests: Vec<RequestEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DesignerEntry {
    pub run: String,
    /// Whether its terminal is open.
    pub live: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtboardEntry {
    pub file: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub tradeoff: String,
    pub version: u32,
    pub has_previous: bool,
    pub is_open: bool,
}

/// A change that the user asked for.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RequestEntry {
    pub n: u64,
    pub file: Option<String>,
    pub text: String,
    pub x: Option<f64>,
    pub y: Option<f64>,
    /// The artboard was published after it.
    pub done: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrokenDesign {
    pub id: String,
    pub error: String,
}

/// What a refresh keeps: each design, by the version of its folder it was read at. The store writes
/// by renaming into that folder, so every change shows there.
#[derive(Debug, Default)]
pub struct DesignCache {
    designs: Memo<Result<Option<StoredDesign>, String>>,
}

/// One active design as read from the store, before the runs say whether its designer is there.
#[derive(Debug, Clone)]
pub struct StoredDesign {
    design: Design,
    answers: Vec<FeedbackEntry>,
    /// The artboards that have a previous version.
    previous: Vec<String>,
}

/// Reads the active designs of the store, and names the ones that cannot be read.
pub fn scan_designs(
    paths: &Paths,
    cache: &mut DesignCache,
) -> (Vec<StoredDesign>, Vec<BrokenDesign>) {
    cache.designs.turn();
    let mut found = Vec::new();
    let mut broken = Vec::new();
    let ids = match design_ids(paths) {
        Ok(ids) => ids,
        Err(err) => {
            broken.push(BrokenDesign {
                id: String::new(),
                error: format!("{err:#}"),
            });
            return (found, broken);
        }
    };
    for (id, dir, stamp) in ids {
        let read = cache.designs.get_or(&dir, stamp, || {
            read_one(paths, &id).map_err(|err| format!("{err:#}"))
        });
        match read {
            Ok(Some(design)) => found.push(design),
            Ok(None) => {}
            Err(error) => broken.push(BrokenDesign { id, error }),
        }
    }
    (found, broken)
}

/// Every design of the store, with the version of its folder. Nothing inside one is looked at here.
fn design_ids(paths: &Paths) -> Result<Vec<(String, PathBuf, Stamp)>> {
    let root = paths.designs_dir();
    match fs::symlink_metadata(&root) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => bail!("{} is not a folder of the store", root.display()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to inspect {}", root.display()));
        }
    }
    let mut found = Vec::new();
    for entry in fs::read_dir(&root)
        .with_context(|| format!("failed to list designs directory {}", root.display()))?
        .flatten()
    {
        let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if validate_design_id(&id).is_err() {
            continue;
        }
        let dir = paths.design_dir(&id)?;
        if let Ok(meta) = fs::symlink_metadata(&dir)
            && !meta.is_file()
        {
            found.push((id, dir, Stamp::of(&meta)));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

/// `None` for a finished design.
fn read_one(paths: &Paths, id: &str) -> Result<Option<StoredDesign>> {
    let shown = show_design(paths, id)?;
    let design = shown.design;
    if !design.active {
        return Ok(None);
    }
    if design.id != id {
        bail!("design '{id}' says that it is '{}'", design.id);
    }
    validate_project_name(&design.project)?;

    let mut previous = Vec::new();
    for ab in &design.artboards {
        read_artboard(paths, id, &ab.file, Which::Current)?;
        if read_artboard(paths, id, &ab.file, Which::Previous).is_ok() {
            previous.push(ab.file.clone());
        }
    }

    Ok(Some(StoredDesign {
        design,
        answers: shown.answers,
        previous,
    }))
}

/// Puts the designs in `state`: each one with its requests and whether its designer is there, and
/// its project among the projects, with workers or not.
pub fn attach_designs(state: &mut MapState, designs: Vec<StoredDesign>) {
    let mut activity: BTreeMap<String, Option<(i64, String)>> = state
        .projects
        .drain(..)
        .map(|p| {
            let at = p
                .last_activity
                .and_then(|at| Some((parse_rfc3339_unix_secs(&at)?, at)));
            (p.id, at)
        })
        .collect();

    for stored in designs {
        let design = stored.design;
        let slot = activity.entry(design.project.clone()).or_insert(None);
        update_newest_activity(slot, Some(&design.since));
        for ab in &design.artboards {
            update_newest_activity(slot, Some(&ab.changed_at));
        }

        let designer = design.designer.as_ref().map(|run| DesignerEntry {
            run: run.clone(),
            live: state.workers.iter().any(|w| &w.slug == run && w.live),
        });
        let requests = stored
            .answers
            .iter()
            .filter(|a| a.kind == FeedbackKind::Change)
            .map(|a| RequestEntry {
                n: a.n,
                file: a.file.clone(),
                text: a.text.clone(),
                x: a.x,
                y: a.y,
                done: is_done(a, &design, &stored.answers),
            })
            .collect();
        let artboards = design
            .artboards
            .into_iter()
            .map(|ab| ArtboardEntry {
                has_previous: stored.previous.contains(&ab.file),
                is_open: design.open_for_change.contains(&ab.file),
                file: ab.file,
                title: ab.title,
                width: ab.width,
                height: ab.height,
                tradeoff: ab.tradeoff,
                version: ab.version,
            })
            .collect();
        state.designs.push(DesignEntry {
            id: design.id,
            project: design.project,
            brief: design.brief,
            chosen: design.chosen,
            designer,
            artboards,
            requests,
        });
    }

    state.projects = activity
        .into_iter()
        .map(|(id, at)| ProjectEntry {
            id,
            planet: None,
            last_activity: at.map(|(_, at)| at),
        })
        .collect();
}

/// Whether the artboard of `request` was published after it. An undo also raises the version, so
/// the ones that came later do not count.
fn is_done(request: &FeedbackEntry, design: &Design, answers: &[FeedbackEntry]) -> bool {
    let Some(file) = &request.file else {
        return design.artboards.iter().any(|a| a.changed_at > request.at);
    };
    let Some(artboard) = design.artboards.iter().find(|a| &a.file == file) else {
        return false;
    };
    let Some(asked_at) = request.version else {
        return artboard.changed_at > request.at;
    };
    let undone = answers
        .iter()
        .filter(|a| a.kind == FeedbackKind::Undo && a.n > request.n && a.file == request.file)
        .count();
    artboard.version as usize > asked_at as usize + undone
}
