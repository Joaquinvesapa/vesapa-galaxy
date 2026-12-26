//! Checkout, publish (with full validation), change, and undo operations for designs.

use crate::design::check::{
    MAX_ARTBOARD_BYTES, MAX_ARTBOARDS, scan_html_safety, validate_artboard_filename,
    validate_artboard_meta,
};
use crate::design::store::{
    DESIGN_JSON, PREVIOUS_DIR, PlannedWrite, commit_atomic_batch, ensure_regular_or_missing,
    existing_design_dir, inspect_dir_no_symlink, read_design_file, read_regular_file_no_follow,
    serialize_design,
};
use crate::design::{
    ARTBOARDS_JSON, Artboard, ArtboardMeta, CheckoutResult, Design, PublishResult,
};
use crate::guard::{self, DesignLock};
use crate::hc::HcClient;
use crate::paths::{Paths, validate_design_id};
use crate::spawn::{ensure_private_dir, utc_now_rfc3339};
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Copies the published artboards and `artboards.json` to an empty or new folder.
pub fn checkout_design(
    paths: &Paths,
    hc: &HcClient,
    id: &str,
    target_dir: &Path,
) -> Result<CheckoutResult> {
    validate_design_id(id)?;
    let caller = guard::resolve_caller(hc)?;
    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let store_dir = existing_design_dir(paths, id)?;
    let (design, _) = read_design_file(&store_dir)?;
    guard::check_designer_or_central(&caller, "checkout", id, design.designer.as_deref())?;

    // Check target folder: must not be a symlink, and if it exists must be an empty directory.
    match fs::symlink_metadata(target_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to checkout into symlinked directory: {}",
                    target_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "checkout destination exists and is not a directory: {}",
                    target_dir.display()
                );
            }
            if fs::read_dir(target_dir)
                .with_context(|| format!("failed to inspect {}", target_dir.display()))?
                .next()
                .is_some()
            {
                bail!(
                    "refusing to checkout into non-empty directory {}: use an empty or new folder",
                    target_dir.display()
                );
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(target_dir).with_context(|| {
                format!(
                    "failed to create checkout directory {}",
                    target_dir.display()
                )
            })?;
        }
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect checkout directory {}",
                    target_dir.display()
                )
            });
        }
    }

    // Read all artboards from store first (verifying none is a symlink)
    let mut files_to_copy = Vec::with_capacity(design.artboards.len());
    let mut metas = Vec::with_capacity(design.artboards.len());
    for ab in &design.artboards {
        validate_artboard_filename(&ab.file)?;
        let bytes = read_regular_file_no_follow(
            &store_dir.join(&ab.file),
            "published artboard",
            Some(MAX_ARTBOARD_BYTES),
        )?;
        files_to_copy.push((ab.file.clone(), bytes));
        metas.push(ArtboardMeta {
            file: ab.file.clone(),
            title: ab.title.clone(),
            width: ab.width,
            height: ab.height,
            tradeoff: ab.tradeoff.clone(),
        });
    }

    for (name, bytes) in &files_to_copy {
        fs::write(target_dir.join(name), bytes).with_context(|| {
            format!(
                "failed to write artboard {}",
                target_dir.join(name).display()
            )
        })?;
    }
    let mut meta_bytes =
        serde_json::to_vec_pretty(&metas).context("failed to serialize artboards.json")?;
    meta_bytes.push(b'\n');
    fs::write(target_dir.join(ARTBOARDS_JSON), &meta_bytes).with_context(|| {
        format!(
            "failed to write {}",
            target_dir.join(ARTBOARDS_JSON).display()
        )
    })?;

    Ok(CheckoutResult {
        id: design.id,
        dir: target_dir.to_path_buf(),
        artboards: metas.len(),
    })
}

/// Validates `src_dir` and replaces changed artboards in the store atomically.
pub fn publish_design(
    paths: &Paths,
    hc: &HcClient,
    id: &str,
    src_dir: &Path,
) -> Result<PublishResult> {
    validate_design_id(id)?;
    let caller = guard::resolve_caller(hc)?;
    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let store_dir = existing_design_dir(paths, id)?;
    let (mut design, orig_json) = read_design_file(&store_dir)?;

    if !design.active {
        bail!(
            "refusing to publish design '{id}': it is not active; ask Central to reopen it with `vesapa-galaxy design open {id}`"
        );
    }
    guard::check_designer_or_central(&caller, "publish", id, design.designer.as_deref())?;

    // Check 4a: inspect source directory and all its entries
    if !inspect_dir_no_symlink(src_dir, "publish folder")? {
        bail!("publish folder does not exist: {}", src_dir.display());
    }

    let mut found_html_files: BTreeSet<String> = BTreeSet::new();
    let mut has_artboards_json = false;
    for entry in fs::read_dir(src_dir)
        .with_context(|| format!("failed to list publish folder {}", src_dir.display()))?
    {
        let entry =
            entry.with_context(|| format!("failed to read entry in {}", src_dir.display()))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .with_context(|| format!("failed to inspect {}", path.display()))?;
        if meta.file_type().is_symlink() {
            bail!(
                "refusing to publish: {} is a symbolic link; replace it with a regular file",
                path.display()
            );
        }
        if !meta.is_file() {
            bail!(
                "refusing to publish: {} is not a regular file; remove directories or special files from {}",
                path.display(),
                src_dir.display()
            );
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            bail!(
                "refusing to publish: non-UTF-8 filename in {}",
                src_dir.display()
            );
        };
        if name == ARTBOARDS_JSON {
            has_artboards_json = true;
            continue;
        }
        validate_artboard_filename(&name).with_context(|| {
            format!(
                "refusing to publish {}: remove or rename '{name}' to match 'NN-name.html'",
                path.display()
            )
        })?;
        found_html_files.insert(name);
    }

    if !has_artboards_json {
        bail!(
            "refusing to publish design '{id}': missing {} in {}",
            ARTBOARDS_JSON,
            src_dir.display()
        );
    }

    // Check 4b: parse and validate artboards.json
    let meta_path = src_dir.join(ARTBOARDS_JSON);
    let meta_raw =
        read_regular_file_no_follow(&meta_path, ARTBOARDS_JSON, Some(MAX_ARTBOARD_BYTES))?;
    let incoming_metas: Vec<ArtboardMeta> = serde_json::from_slice(&meta_raw).with_context(|| {
        format!(
            "refusing to publish: invalid {} (each entry requires file, title, width, height, tradeoff)",
            meta_path.display()
        )
    })?;

    if incoming_metas.is_empty() || incoming_metas.len() > MAX_ARTBOARDS {
        bail!(
            "refusing to publish design '{id}': expected between 1 and {MAX_ARTBOARDS} artboards, found {}",
            incoming_metas.len()
        );
    }

    let mut seen_meta_files = BTreeSet::new();
    for m in &incoming_metas {
        validate_artboard_meta(m)?;
        if !seen_meta_files.insert(m.file.clone()) {
            bail!(
                "refusing to publish: duplicate artboard '{}' in {}",
                m.file,
                meta_path.display()
            );
        }
    }

    for f in &seen_meta_files {
        if !found_html_files.contains(f) {
            bail!(
                "refusing to publish design '{id}': '{}' is listed in {} but missing from {}",
                f,
                ARTBOARDS_JSON,
                src_dir.display()
            );
        }
    }
    for f in &found_html_files {
        if !seen_meta_files.contains(f) {
            bail!(
                "refusing to publish design '{id}': '{}' is in {} but missing from {}",
                f,
                src_dir.display(),
                ARTBOARDS_JSON
            );
        }
    }

    // Check 2 (edit-in-place) after the first publish
    let existing_by_file: BTreeMap<String, &Artboard> = design
        .artboards
        .iter()
        .map(|ab| (ab.file.clone(), ab))
        .collect();

    if !design.artboards.is_empty() {
        let missing: Vec<&str> = design
            .artboards
            .iter()
            .filter(|ab| !seen_meta_files.contains(&ab.file))
            .map(|ab| ab.file.as_str())
            .collect();
        let extra: Vec<&str> = incoming_metas
            .iter()
            .filter(|m| !existing_by_file.contains_key(&m.file))
            .map(|m| m.file.as_str())
            .collect();

        if !missing.is_empty() {
            if !extra.is_empty() {
                bail!(
                    "refusing to publish design '{id}': artboard(s) {} were renamed or replaced by {}. Edit {} in place instead of creating a new file",
                    missing.join(", "),
                    extra.join(", "),
                    missing.join(", ")
                );
            }
            bail!(
                "refusing to publish design '{id}': published artboard(s) missing from folder: {}. Keep all published artboards and edit {} in place",
                missing.join(", "),
                missing.join(", ")
            );
        }

        if !extra.is_empty() {
            if !design.allow_add {
                let edit_hint = if !design.open_for_change.is_empty() {
                    format!(
                        "Edit {} in place instead (or ask Central to run `vesapa-galaxy design change {id} --add` if a new artboard is wanted)",
                        design.open_for_change.join(", ")
                    )
                } else {
                    let published: Vec<&str> =
                        design.artboards.iter().map(|a| a.file.as_str()).collect();
                    format!(
                        "Edit the existing file(s) ({}) after Central opens them with `vesapa-galaxy design change {id} <file>`, or ask Central for `vesapa-galaxy design change {id} --add`",
                        published.join(", ")
                    )
                };
                bail!(
                    "refusing to publish design '{id}': unexpected new file(s): {}. {edit_hint}",
                    extra.join(", ")
                );
            }
            if extra.len() > 1 {
                bail!(
                    "refusing to publish design '{id}': `--add` allows at most one new artboard, found {}: {}",
                    extra.len(),
                    extra.join(", ")
                );
            }
        }
    }

    // Check 4c & Check 5: read every incoming HTML file (<= 512 KiB, regular, UTF-8) and scan HTML
    let mut incoming_bytes: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for m in &incoming_metas {
        let path = src_dir.join(&m.file);
        let bytes = read_regular_file_no_follow(&path, "artboard", Some(MAX_ARTBOARD_BYTES))?;
        let text = std::str::from_utf8(&bytes).with_context(|| {
            format!(
                "refusing to publish: artboard {} is not valid UTF-8",
                path.display()
            )
        })?;
        scan_html_safety(&m.file, text)?;
        incoming_bytes.insert(m.file.clone(), bytes);
    }

    let now = utc_now_rfc3339();
    let mut added = Vec::new();
    let mut changed = Vec::new();
    let mut unchanged = Vec::new();
    let mut planned_writes: Vec<PlannedWrite> = Vec::new();
    let mut next_artboards = Vec::with_capacity(incoming_metas.len());

    let is_first_publish = design.artboards.is_empty();
    let open_set: BTreeSet<&str> = design.open_for_change.iter().map(String::as_str).collect();

    if !is_first_publish {
        let existing_order: Vec<&str> = design.artboards.iter().map(|a| a.file.as_str()).collect();
        let incoming_existing_order: Vec<&str> = incoming_metas
            .iter()
            .filter(|m| existing_by_file.contains_key(&m.file))
            .map(|m| m.file.as_str())
            .collect();
        if existing_order != incoming_existing_order {
            bail!(
                "refusing to publish design '{id}': artboards were reordered in {ARTBOARDS_JSON}; keep existing artboards in their published order ({})",
                existing_order.join(", ")
            );
        }
    }

    for m in &incoming_metas {
        let new_bytes = incoming_bytes.get(&m.file).unwrap();
        if let Some(old_ab) = existing_by_file.get(&m.file) {
            let store_file = store_dir.join(&m.file);
            let old_bytes = read_regular_file_no_follow(
                &store_file,
                "stored artboard",
                Some(MAX_ARTBOARD_BYTES),
            )?;
            let meta_changed = old_ab.title != m.title
                || old_ab.width != m.width
                || old_ab.height != m.height
                || old_ab.tradeoff != m.tradeoff;
            let content_changed = old_bytes.as_slice() != new_bytes.as_slice();

            if meta_changed || content_changed {
                if !open_set.contains(m.file.as_str()) {
                    let hint = if design.open_for_change.is_empty() {
                        format!(
                            "Revert '{}' to the published version or ask Central to run `vesapa-galaxy design change {id} {}`",
                            m.file, m.file
                        )
                    } else {
                        format!(
                            "Only {} is open for change; revert '{}' or ask Central to run `vesapa-galaxy design change {id} {}`",
                            design.open_for_change.join(", "),
                            m.file,
                            m.file
                        )
                    };
                    bail!(
                        "refusing to publish design '{id}': artboard '{}' differs from the published version and is not open for change. {hint}",
                        m.file
                    );
                }
                changed.push(m.file.clone());
                planned_writes.push(PlannedWrite {
                    dest: store_file,
                    new_bytes: new_bytes.clone(),
                    orig_bytes: Some(old_bytes),
                });
                next_artboards.push(Artboard {
                    file: m.file.clone(),
                    title: m.title.clone(),
                    width: m.width,
                    height: m.height,
                    tradeoff: m.tradeoff.clone(),
                    version: old_ab.version + 1,
                    changed_at: now.clone(),
                });
            } else {
                unchanged.push(m.file.clone());
                next_artboards.push((*old_ab).clone());
            }
        } else {
            let store_file = store_dir.join(&m.file);
            ensure_regular_or_missing(&store_file, "stored artboard")?;
            added.push(m.file.clone());
            planned_writes.push(PlannedWrite {
                dest: store_file,
                new_bytes: new_bytes.clone(),
                orig_bytes: None,
            });
            next_artboards.push(Artboard {
                file: m.file.clone(),
                title: m.title.clone(),
                width: m.width,
                height: m.height,
                tradeoff: m.tradeoff.clone(),
                version: 1,
                changed_at: now.clone(),
            });
        }
    }

    if added.is_empty() && changed.is_empty() {
        return Ok(PublishResult {
            id: design.id,
            added,
            changed,
            unchanged,
            chosen_cleared: false,
        });
    }

    design.artboards = next_artboards;
    let changed_set: BTreeSet<&str> = changed.iter().map(String::as_str).collect();
    design
        .open_for_change
        .retain(|f| !changed_set.contains(f.as_str()));
    if !added.is_empty() && !is_first_publish {
        design.allow_add = false;
    }
    let chosen_cleared = match design.chosen.as_deref() {
        Some(chosen) if changed_set.contains(chosen) => {
            design.chosen = None;
            true
        }
        _ => false,
    };

    // Always write design.json LAST in the atomic batch
    planned_writes.push(PlannedWrite {
        dest: store_dir.join(DESIGN_JSON),
        new_bytes: serialize_design(&design)?,
        orig_bytes: Some(orig_json),
    });

    commit_atomic_batch(&planned_writes)?;

    Ok(PublishResult {
        id: design.id,
        added,
        changed,
        unchanged,
        chosen_cleared,
    })
}

/// Opens specified artboards for one change (saving their current files in `.previous/`),
/// and optionally allows adding one new artboard on the next publish (`--add`).
pub fn change_design(
    paths: &Paths,
    hc: &HcClient,
    id: &str,
    files: &[String],
    add: bool,
) -> Result<Design> {
    guard::require_central(hc, "open artboards for change")?;
    validate_design_id(id)?;
    if files.is_empty() && !add {
        bail!("provide at least one artboard file to open for change, or pass `--add`");
    }
    for f in files {
        validate_artboard_filename(f)?;
    }

    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let store_dir = existing_design_dir(paths, id)?;
    let (mut design, orig_json) = read_design_file(&store_dir)?;

    if !design.active {
        bail!("design '{id}' is not active; run `vesapa-galaxy design open {id}` first");
    }
    if design.artboards.is_empty() {
        bail!("design '{id}' has no published artboards yet; publish the initial proposals first");
    }
    if add && design.artboards.len() >= MAX_ARTBOARDS {
        bail!(
            "design '{id}' already has the maximum of {MAX_ARTBOARDS} artboards; cannot use `--add`"
        );
    }

    let published: BTreeSet<&str> = design.artboards.iter().map(|a| a.file.as_str()).collect();
    let mut unique_files = Vec::new();
    for f in files {
        if !published.contains(f.as_str()) {
            let known: Vec<&str> = design.artboards.iter().map(|a| a.file.as_str()).collect();
            bail!(
                "artboard '{f}' is not in design '{id}' (published: {})",
                known.join(", ")
            );
        }
        if !unique_files.contains(f) {
            unique_files.push(f.clone());
        }
    }

    let mut writes = Vec::new();
    if !unique_files.is_empty() {
        let prev_dir = store_dir.join(PREVIOUS_DIR);
        let _ = inspect_dir_no_symlink(&prev_dir, "previous versions directory")?;
        ensure_private_dir(&prev_dir)?;

        for f in &unique_files {
            let current_bytes = read_regular_file_no_follow(
                &store_dir.join(f),
                "published artboard",
                Some(MAX_ARTBOARD_BYTES),
            )?;
            let prev_file = prev_dir.join(f);
            let orig_prev = if ensure_regular_or_missing(&prev_file, "previous artboard")? {
                Some(read_regular_file_no_follow(
                    &prev_file,
                    "previous artboard",
                    Some(MAX_ARTBOARD_BYTES),
                )?)
            } else {
                None
            };
            writes.push(PlannedWrite {
                dest: prev_file,
                new_bytes: current_bytes,
                orig_bytes: orig_prev,
            });
            if !design.open_for_change.contains(f) {
                design.open_for_change.push(f.clone());
            }
        }
    }

    if add {
        design.allow_add = true;
    }

    writes.push(PlannedWrite {
        dest: store_dir.join(DESIGN_JSON),
        new_bytes: serialize_design(&design)?,
        orig_bytes: Some(orig_json),
    });
    commit_atomic_batch(&writes)?;
    Ok(design)
}

/// Swaps `file` in the store with its previous version in `.previous/<file>`.
pub fn undo_design(paths: &Paths, hc: &HcClient, id: &str, file: &str) -> Result<Design> {
    guard::require_central(hc, "undo an artboard change")?;
    validate_design_id(id)?;
    validate_artboard_filename(file)?;

    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let store_dir = existing_design_dir(paths, id)?;
    let (mut design, orig_json) = read_design_file(&store_dir)?;

    if !design.active {
        bail!("design '{id}' is not active; run `vesapa-galaxy design open {id}` first");
    }
    let mut writes = plan_undo(&store_dir, &mut design, file)?;
    writes.push(PlannedWrite {
        dest: store_dir.join(DESIGN_JSON),
        new_bytes: serialize_design(&design)?,
        orig_bytes: Some(orig_json),
    });
    commit_atomic_batch(&writes)?;

    Ok(design)
}

/// Swaps `file` with its previous version in `design` and returns the writes of the two artboards,
/// so that the caller commits them together with `design.json`.
pub(crate) fn plan_undo(
    store_dir: &Path,
    design: &mut Design,
    file: &str,
) -> Result<Vec<PlannedWrite>> {
    let id = design.id.clone();
    let Some(ab_idx) = design.artboards.iter().position(|a| a.file == file) else {
        bail!("artboard '{file}' is not part of design '{id}'");
    };

    let prev_dir = store_dir.join(PREVIOUS_DIR);
    if !inspect_dir_no_symlink(&prev_dir, "previous versions directory")? {
        bail!("no previous version for '{file}' in design '{id}'");
    }
    let prev_path = prev_dir.join(file);
    if !ensure_regular_or_missing(&prev_path, "previous artboard")? {
        bail!("no previous version for '{file}' in design '{id}'");
    }

    let current_path = store_dir.join(file);
    let current_bytes = read_regular_file_no_follow(
        &current_path,
        "published artboard",
        Some(MAX_ARTBOARD_BYTES),
    )?;
    let prev_bytes =
        read_regular_file_no_follow(&prev_path, "previous artboard", Some(MAX_ARTBOARD_BYTES))?;

    design.artboards[ab_idx].version += 1;
    design.artboards[ab_idx].changed_at = utc_now_rfc3339();
    if design.chosen.as_deref() == Some(file) {
        design.chosen = None;
    }

    Ok(vec![
        PlannedWrite {
            dest: current_path,
            new_bytes: prev_bytes.clone(),
            orig_bytes: Some(current_bytes.clone()),
        },
        PlannedWrite {
            dest: prev_path,
            new_bytes: current_bytes,
            orig_bytes: Some(prev_bytes),
        },
    ])
}
