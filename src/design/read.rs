//! Reading one artboard of an active design. Callers ask for it by ID and file name: where the
//! bytes are on disk is up to the store.

use crate::design::check::validate_artboard_filename;
use crate::design::store::{Record, Version, load, read_record, read_version};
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
    read_named(paths, id, |record| {
        if !record.active {
            bail!("design '{id}' is not active");
        }
        let artboard = record
            .artboard(file)
            .with_context(|| format!("artboard '{file}' is not part of design '{id}'"))?;
        let wanted = match which {
            Which::Current => &artboard.current,
            Which::Previous => artboard
                .previous
                .as_ref()
                .with_context(|| format!("no previous version for '{file}' in design '{id}'"))?,
        };
        Ok((file.to_string(), wanted.clone(), artboard.current.version))
    })
    .map(|(bytes, _, version)| (bytes, version))
}

/// Reads, without the lock, the version of an artboard that `pick` chooses from the record, and
/// returns its bytes, that version and the number that `pick` gives with it. A change that
/// removes the file meanwhile has replaced `design.json` first: then `pick` chooses again.
pub(crate) fn read_named(
    paths: &Paths,
    id: &str,
    pick: impl Fn(&Record) -> Result<(String, Version, u32)>,
) -> Result<(Vec<u8>, Version, u32)> {
    let (dir, mut record) = load(paths, id)?;
    loop {
        let (file, wanted, number) = pick(&record)?;
        match read_version(&dir, &file, wanted.version) {
            Ok(bytes) => return Ok((bytes, wanted, number)),
            Err(err) => {
                let now = read_record(&dir)?;
                if now == record {
                    return Err(err);
                }
                record = now;
            }
        }
    }
}
