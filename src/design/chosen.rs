//! The proposal the user chose in a design, for the one who builds it. A design is normally built
//! after it ended, so it does not have to be active.

use crate::design::check::MAX_ARTBOARD_BYTES;
use crate::design::show_design;
use crate::design::store::read_regular_file_no_follow;
use crate::paths::Paths;
use anyhow::{Result, bail};
use std::fs;
use std::io;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenArtboard {
    pub file: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub tradeoff: String,
    pub version: u32,
    pub bytes: Vec<u8>,
}

/// The chosen proposal of design `id`, active or ended, and never through a link.
pub fn read_chosen(paths: &Paths, id: &str) -> Result<ChosenArtboard> {
    let dir = paths.design_dir(id)?;
    if fs::symlink_metadata(&dir).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        bail!(
            "design '{id}' does not exist: create it with `vesapa-galaxy design new {id} --project <project> --brief <text>`, or see `vesapa-galaxy design ls --all`"
        );
    }
    let shown = show_design(paths, id)?;
    let chosen = shown.design.chosen.as_deref();
    let Some(board) = shown
        .design
        .artboards
        .iter()
        .find(|a| Some(a.file.as_str()) == chosen)
    else {
        let open = if shown.design.active {
            String::new()
        } else {
            format!("`vesapa-galaxy design open {id}`, then ")
        };
        bail!(
            "design '{id}' has no chosen proposal yet: the user chooses it in the map, or, when they said which, run {open}`vesapa-galaxy design choose {id} <file>`"
        );
    };
    let bytes = read_regular_file_no_follow(
        &shown.dir.join(&board.file),
        "chosen proposal",
        Some(MAX_ARTBOARD_BYTES),
    )?;
    Ok(ChosenArtboard {
        file: board.file.clone(),
        title: board.title.clone(),
        width: board.width,
        height: board.height,
        tradeoff: board.tradeoff.clone(),
        version: board.version,
        bytes,
    })
}
