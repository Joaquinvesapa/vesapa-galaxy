//! The first checkout of a designer, made by `spawn` into the folder of the run that it starts:
//! the caller of `spawn` has no run folder of its own to name.

use crate::design::store::{existing_design_dir, read_design_file};
use crate::design::{ARTBOARDS_JSON, ArtboardMeta, CheckoutResult, Which, read_artboard};
use crate::guard::DesignLock;
use crate::paths::Paths;
use anyhow::{Context, Result, bail};
use std::fs;
use std::path::Path;

/// Copies what design `id` has published into `dir`, a new or empty folder of the run `run_slug`.
pub(crate) fn checkout_into_run(
    paths: &Paths,
    id: &str,
    run_slug: &str,
    dir: &Path,
) -> Result<CheckoutResult> {
    let run_dir = paths.run_dir(run_slug)?;
    if !dir.starts_with(&run_dir) {
        bail!(
            "refusing to checkout into {}: it is not in the run folder {}",
            dir.display(),
            run_dir.display()
        );
    }
    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let (design, _) = read_design_file(&existing_design_dir(paths, id)?)?;
    fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    if fs::read_dir(dir)
        .with_context(|| format!("failed to inspect {}", dir.display()))?
        .next()
        .is_some()
    {
        bail!(
            "refusing to checkout into non-empty directory {}",
            dir.display()
        );
    }
    let write = |name: &str, bytes: &[u8]| {
        let file = dir.join(name);
        fs::write(&file, bytes).with_context(|| format!("failed to write {}", file.display()))
    };
    let mut metas = Vec::with_capacity(design.artboards.len());
    for board in &design.artboards {
        let (bytes, _) = read_artboard(paths, id, &board.file, Which::Current)?;
        write(&board.file, &bytes)?;
        metas.push(ArtboardMeta {
            file: board.file.clone(),
            title: board.title.clone(),
            width: board.width,
            height: board.height,
            tradeoff: board.tradeoff.clone(),
        });
    }
    let list = serde_json::to_vec_pretty(&metas).context("failed to serialize artboards.json")?;
    write(ARTBOARDS_JSON, &list)?;
    Ok(CheckoutResult {
        id: design.id,
        dir: dir.to_path_buf(),
        artboards: metas.len(),
    })
}
