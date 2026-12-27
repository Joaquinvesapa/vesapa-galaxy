//! Checkout, publish (with full validation), change, and undo operations for designs.

use crate::design::check::{
    MAX_ARTBOARD_BYTES, MAX_ARTBOARDS, scan_html_safety, validate_artboard_filename,
    validate_artboard_meta,
};
use crate::design::store::{
    NewFile, Record, StoredArtboard, Version, commit, inspect_dir_no_symlink, load,
    read_regular_file_no_follow, read_version,
};
use crate::design::{ARTBOARDS_JSON, ArtboardMeta, CheckoutResult, Design, PublishResult};
use crate::guard::{self, Caller, DesignLock};
use crate::hc::HcClient;
use crate::paths::{Paths, validate_design_id};
use crate::spawn::utc_now_rfc3339;
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

/// Which folders of runs a work folder may be in: the rest of the brain and of the data folder is
/// out of bounds.
#[derive(Clone, Copy)]
pub(super) enum Runs<'a> {
    None,
    Of(&'a str),
    Any,
}

/// The folder that `checkout` writes into or `publish` reads, without `.`, `..` or a slash at the
/// end: reached through no link, and outside the brain and the data folder but for `runs`.
pub(super) fn work_dir(paths: &Paths, dir: &Path, runs: Runs, verb: &str) -> Result<PathBuf> {
    let absolute = std::path::absolute(dir)
        .with_context(|| format!("refusing to {verb} {:?}", dir.display()))?;
    let mut at = PathBuf::new();
    for part in absolute.components() {
        if part == Component::ParentDir {
            // What it leaves was looked at and is no link.
            at.pop();
            continue;
        }
        at.push(part);
        match fs::symlink_metadata(&at) {
            Ok(meta) if meta.file_type().is_symlink() => bail!(
                "refusing to {verb} {}: {} is a symlink; give a folder reached through no link",
                dir.display(),
                at.display()
            ),
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("failed to inspect {}", at.display()));
            }
        }
    }

    // `at` has no links: compare it with where these folders really are.
    let real = |path: &Path| {
        fs::canonicalize(path)
            .or_else(|_| std::path::absolute(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let data = real(&paths.data_dir);
    let all_runs = real(&paths.runs_dir());
    let allowed = match runs {
        Runs::None => false,
        Runs::Of(slug) => at.starts_with(all_runs.join(slug)),
        Runs::Any => at.starts_with(&all_runs) && at != all_runs,
    };
    for (root, what, excused) in [
        (real(&paths.config_dir), "the brain", false),
        (data, "the data folder", allowed),
    ] {
        if at.starts_with(&root) && !excused {
            bail!(
                "refusing to {verb} {}: it is inside {what} ({}); use a folder of your own",
                dir.display(),
                root.display()
            );
        }
    }
    Ok(at)
}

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
    let (store_dir, record) = load(paths, id)?;
    guard::check_designer_or_central(&caller, "checkout", id, record.designer.as_deref())?;
    let runs = match &caller {
        Caller::Run(run) => Runs::Of(&run.slug),
        Caller::User { .. } => Runs::None,
    };
    copy_out(paths, &store_dir, &record, target_dir, runs)
}

/// [`checkout_design`] into the folder of the run `run`, which whoever spawns it prepares. The
/// caller has already checked that it may.
pub(crate) fn checkout_into_run(
    paths: &Paths,
    id: &str,
    run: &str,
    target_dir: &Path,
) -> Result<CheckoutResult> {
    crate::paths::validate_slug(run)?;
    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let (store_dir, record) = load(paths, id)?;
    copy_out(paths, &store_dir, &record, target_dir, Runs::Of(run))
}

fn copy_out(
    paths: &Paths,
    store_dir: &Path,
    record: &Record,
    target_dir: &Path,
    runs: Runs,
) -> Result<CheckoutResult> {
    let target = work_dir(paths, target_dir, runs, "checkout into")?;
    match fs::symlink_metadata(&target) {
        Ok(meta) => {
            if !meta.is_dir() {
                bail!(
                    "checkout destination exists and is not a directory: {}",
                    target_dir.display()
                );
            }
            if fs::read_dir(&target)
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
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(&target).with_context(|| {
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
    let mut files_to_copy = Vec::with_capacity(record.artboards.len());
    let mut metas = Vec::with_capacity(record.artboards.len());
    for ab in &record.artboards {
        let bytes = read_version(store_dir, &ab.file, ab.current.version)?;
        files_to_copy.push((ab.file.as_str(), bytes));
        metas.push(ArtboardMeta {
            file: ab.file.clone(),
            title: ab.current.title.clone(),
            width: ab.current.width,
            height: ab.current.height,
            tradeoff: ab.current.tradeoff.clone(),
        });
    }

    let mut meta_bytes =
        serde_json::to_vec_pretty(&metas).context("failed to serialize artboards.json")?;
    meta_bytes.push(b'\n');
    files_to_copy.push((ARTBOARDS_JSON, meta_bytes));

    for (name, bytes) in &files_to_copy {
        let path = target.join(name);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut file| file.write_all(bytes))
            .with_context(|| format!("failed to write {}", path.display()))?;
    }

    Ok(CheckoutResult {
        id: record.id.clone(),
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
    let (store_dir, mut design) = load(paths, id)?;

    if !design.active {
        bail!(
            "refusing to publish design '{id}': it is not active; ask Central to reopen it with `vesapa-galaxy design open {id}`"
        );
    }
    guard::check_designer_or_central(&caller, "publish", id, design.designer.as_deref())?;

    // Check 4a: inspect source directory and all its entries. Central may publish what a run
    // left in its folder.
    let runs = match &caller {
        Caller::Run(run) => Runs::Of(&run.slug),
        Caller::User { .. } => Runs::Any,
    };
    let src_dir = &work_dir(paths, src_dir, runs, "publish from")?;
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
        // The pictures that `design capture` leaves beside the files are not published
        if name.strip_suffix(".png").is_some_and(|stem| {
            let stem = match stem.rsplit_once(".scroll-") {
                Some((stem, point)) if point.parse::<u8>().is_ok_and(|p| p <= 100) => stem,
                _ => stem,
            };
            validate_artboard_filename(&format!("{stem}.html")).is_ok()
        }) {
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
    let existing_by_file: BTreeMap<String, &StoredArtboard> = design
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
    let mut new_files = Vec::new();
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
        let next = |version| Version {
            version,
            title: m.title.clone(),
            width: m.width,
            height: m.height,
            tradeoff: m.tradeoff.clone(),
            changed_at: now.clone(),
        };
        let artboard = if let Some(old_ab) = existing_by_file.get(&m.file) {
            let old = &old_ab.current;
            let old_bytes = read_version(&store_dir, &m.file, old.version)?;
            let meta_changed = old.title != m.title
                || old.width != m.width
                || old.height != m.height
                || old.tradeoff != m.tradeoff;
            let content_changed = old_bytes.as_slice() != new_bytes.as_slice();

            if !meta_changed && !content_changed {
                unchanged.push(m.file.clone());
                next_artboards.push((*old_ab).clone());
                continue;
            }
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
            StoredArtboard {
                file: m.file.clone(),
                current: next(old.version + 1),
                previous: old_ab.previous.clone(),
            }
        } else {
            added.push(m.file.clone());
            StoredArtboard {
                file: m.file.clone(),
                current: next(1),
                previous: None,
            }
        };
        new_files.push(NewFile {
            file: m.file.clone(),
            version: artboard.current.version,
            bytes: new_bytes.clone(),
        });
        next_artboards.push(artboard);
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
    // `--add` was for this publish, whether it added one or not.
    design.allow_add = false;
    let chosen_cleared = match design.chosen.as_deref() {
        Some(chosen) if changed_set.contains(chosen) => {
            design.chosen = None;
            true
        }
        _ => false,
    };

    commit(&store_dir, &design, &new_files)?;

    Ok(PublishResult {
        id: design.id,
        added,
        changed,
        unchanged,
        chosen_cleared,
    })
}

/// Opens specified artboards for one change (keeping their current version as the previous one),
/// and optionally allows adding one new artboard on the next publish that changes something
/// (`--add`).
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
    let (store_dir, mut design) = load(paths, id)?;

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

    for ab in &mut design.artboards {
        if unique_files.contains(&ab.file) {
            ab.previous = Some(ab.current.clone());
        }
    }
    for f in unique_files {
        if !design.open_for_change.contains(&f) {
            design.open_for_change.push(f);
        }
    }

    if add {
        design.allow_add = true;
    }

    commit(&store_dir, &design, &[])?;
    Ok(design.design())
}

/// Swaps `file` with its previous version: its content, title, size and trade-off.
pub fn undo_design(paths: &Paths, hc: &HcClient, id: &str, file: &str) -> Result<Design> {
    guard::require_central(hc, "undo an artboard change")?;
    validate_design_id(id)?;
    validate_artboard_filename(file)?;

    let _lock = DesignLock::wait_exclusive(paths, id)?;
    let (store_dir, mut design) = load(paths, id)?;

    if !design.active {
        bail!("design '{id}' is not active; run `vesapa-galaxy design open {id}` first");
    }
    let restored = apply_undo(&store_dir, &mut design, file)?;
    commit(&store_dir, &design, &[restored])?;

    Ok(design.design())
}

/// Swaps `file` with its previous version in `design` and returns the artboard file that the
/// caller commits with it. The version goes up: what comes back is written as a new one.
pub(crate) fn apply_undo(store_dir: &Path, design: &mut Record, file: &str) -> Result<NewFile> {
    let id = design.id.clone();
    let Some(ab) = design.artboards.iter_mut().find(|a| a.file == file) else {
        bail!("artboard '{file}' is not part of design '{id}'");
    };
    let Some(previous) = ab.previous.take() else {
        bail!("no previous version for '{file}' in design '{id}'");
    };
    let bytes = read_version(store_dir, file, previous.version)?;

    let version = ab.current.version + 1;
    let restored = Version {
        version,
        changed_at: utc_now_rfc3339(),
        ..previous
    };
    ab.previous = Some(std::mem::replace(&mut ab.current, restored));
    if design.chosen.as_deref() == Some(file) {
        design.chosen = None;
    }

    Ok(NewFile {
        file: file.to_string(),
        version,
        bytes,
    })
}
