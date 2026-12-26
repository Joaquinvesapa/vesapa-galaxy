//! Reading one artboard of an active design. Callers ask for it by ID and file name: where the
//! bytes are on disk is up to the store.

use crate::design::check::{MAX_ARTBOARD_BYTES, validate_artboard_filename};
use crate::design::store::{
    PREVIOUS_DIR, existing_design_dir, inspect_dir_no_symlink, read_design_file,
    read_regular_file_no_follow,
};
use crate::paths::Paths;
use anyhow::{Context, Result, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Current,
    /// The version before the last change.
    Previous,
}

/// The bytes of `file` and the version of its artboard, only for an active design that lists it,
/// and never through a link.
pub fn read_artboard(paths: &Paths, id: &str, file: &str, which: Which) -> Result<(Vec<u8>, u32)> {
    validate_artboard_filename(file)?;
    let dir = existing_design_dir(paths, id)?;
    let (design, _) = read_design_file(&dir)?;
    if !design.active {
        bail!("design '{id}' is not active");
    }
    let artboard = design
        .artboards
        .iter()
        .find(|a| a.file == file)
        .with_context(|| format!("artboard '{file}' is not part of design '{id}'"))?;
    let folder = match which {
        Which::Current => dir,
        Which::Previous => {
            let previous = dir.join(PREVIOUS_DIR);
            if !inspect_dir_no_symlink(&previous, "previous versions directory")? {
                bail!("no previous version for '{file}' in design '{id}'");
            }
            previous
        }
    };
    let bytes = read_regular_file_no_follow(
        &folder.join(file),
        "published artboard",
        Some(MAX_ARTBOARD_BYTES),
    )?;
    Ok((bytes, artboard.version))
}
