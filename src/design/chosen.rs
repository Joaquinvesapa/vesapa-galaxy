//! The proposal that the user chose, which is what gets built.

use crate::design::read::read_named;
use crate::paths::Paths;
use anyhow::{Context, Result};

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

/// The chosen artboard of design `id`, also when the design is done: the user ends it and then it
/// is built. Never through a link.
pub fn read_chosen(paths: &Paths, id: &str) -> Result<ChosenArtboard> {
    let (bytes, artboard, chosen) = read_named(paths, id, |record| {
        let reopen = if record.active {
            String::new()
        } else {
            format!("`vesapa-galaxy design open {id}` and then ")
        };
        let artboard = record
            .chosen
            .as_deref()
            .and_then(|file| record.artboard(file))
            .with_context(|| {
                format!(
                    "design '{id}' has no chosen artboard; choose one in the map, or with {reopen}`vesapa-galaxy design choose {id} <file>`"
                )
            })?;
        Ok((artboard.clone(), artboard.current.clone()))
    })?;
    Ok(ChosenArtboard {
        file: artboard.file,
        title: chosen.title,
        width: chosen.width,
        height: chosen.height,
        tradeoff: chosen.tradeoff,
        version: chosen.version,
        bytes,
    })
}
