//! `design capture`: the picture of one artboard of a work folder, taken by a chromium that only
//! sees what `publish` would accept and that reaches no network.

use crate::design::check::{
    MAX_ARTBOARD_BYTES, scan_html_safety, validate_artboard_filename, validate_artboard_meta,
};
use crate::design::publish::{Runs, work_dir};
use crate::design::store::{inspect_dir_no_symlink, load, read_regular_file_no_follow};
use crate::design::{ARTBOARDS_JSON, ArtboardMeta};
use crate::guard::{self, Caller};
use crate::hc::HcClient;
use crate::paths::{Paths, validate_design_id};
use crate::spawn::{ensure_private_dir, write_file_atomic_0600};
use anyhow::{Context, Result, bail};
use std::fs::{self, File};
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CHROMIUM_ENV: &str = "VESAPA_GALAXY_CHROMIUM_BIN";
const TIMEOUT_ENV: &str = "VESAPA_GALAXY_CAPTURE_TIMEOUT_MS";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Leaves `<dir>/NN-name.png`, the picture of `<dir>/file` at the size that `artboards.json` gives
/// it, and returns its path. Who may, and in which folder, is as for `checkout`.
pub fn capture_design(
    paths: &Paths,
    hc: &HcClient,
    id: &str,
    dir: &Path,
    file: &str,
) -> Result<PathBuf> {
    validate_design_id(id)?;
    validate_artboard_filename(file)?;
    let caller = guard::resolve_caller(hc)?;
    let (_, record) = load(paths, id)?;
    guard::check_designer_or_central(&caller, "capture", id, record.designer.as_deref())?;
    let runs = match &caller {
        Caller::Run(run) => Runs::Of(&run.slug),
        Caller::User { .. } => Runs::None,
    };
    let dir = work_dir(paths, dir, runs, "capture in")?;
    if !inspect_dir_no_symlink(&dir, "work folder")? {
        bail!("work folder does not exist: {}", dir.display());
    }

    let list = dir.join(ARTBOARDS_JSON);
    let raw = read_regular_file_no_follow(&list, ARTBOARDS_JSON, Some(MAX_ARTBOARD_BYTES))?;
    let metas: Vec<ArtboardMeta> = serde_json::from_slice(&raw).with_context(|| {
        format!(
            "invalid {} (each entry requires file, title, width, height, tradeoff)",
            list.display()
        )
    })?;
    let meta = metas.iter().find(|m| m.file == file).with_context(|| {
        format!(
            "'{file}' is not listed in {}: add it with its width and height",
            list.display()
        )
    })?;
    validate_artboard_meta(meta)?;

    let source = dir.join(file);
    let html = read_regular_file_no_follow(&source, "artboard", Some(MAX_ARTBOARD_BYTES))?;
    let text = std::str::from_utf8(&html)
        .with_context(|| format!("artboard {} is not valid UTF-8", source.display()))?;
    scan_html_safety(file, text)?;

    let scratch = Scratch::new()?;
    // Chromium opens a copy of what was checked, which nobody changes meanwhile
    let page = scratch.0.join("page.html");
    let shot = scratch.0.join("shot.png");
    write_file_atomic_0600(&page, &html)?;
    run_chromium(&scratch.0, meta, &page, &shot)?;
    let png = read_regular_file_no_follow(&shot, "screenshot", None)
        .with_context(|| format!("chromium wrote no picture of {file}"))?;
    let target = dir.join(file).with_extension("png");
    write_file_atomic_0600(&target, &png)?;
    Ok(target)
}

/// A private folder for the profile of chromium and its files, deleted on the way out.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!(
            "vesapa-galaxy-capture-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
        let scratch = Self(dir);
        ensure_private_dir(&scratch.0)?;
        Ok(scratch)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs chromium in its own process group, which is ended whether it finishes or not.
fn run_chromium(scratch: &Path, meta: &ArtboardMeta, page: &Path, shot: &Path) -> Result<()> {
    let bin = std::env::var(CHROMIUM_ENV)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "chromium".to_string());
    let limit = std::env::var(TIMEOUT_ENV)
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(DEFAULT_TIMEOUT, Duration::from_millis);
    let log_path = scratch.join("chromium.log");
    // To a file: a process left behind could hold a pipe open for as long as it lives
    let log = File::create(&log_path)
        .with_context(|| format!("failed to create {}", log_path.display()))?;

    let spawned = Command::new(&bin)
        .args([
            "--headless",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--disable-background-networking",
            "--disable-breakpad",
            "--hide-scrollbars",
            "--force-device-scale-factor=1",
            // No network: no name resolves, and whatever goes by address meets a closed proxy
            "--host-resolver-rules=MAP * ~NOTFOUND",
            "--proxy-server=127.0.0.1:9",
            "--proxy-bypass-list=<-loopback>",
        ])
        .arg(format!(
            "--user-data-dir={}",
            scratch.join("profile").display()
        ))
        .arg(format!("--window-size={},{}", meta.width, meta.height))
        .arg(format!("--screenshot={}", shot.display()))
        .arg(page)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .process_group(0)
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(err) if err.kind() == io::ErrorKind::NotFound => bail!(
            "chromium is not installed (`{bin}` not found): install it, or set {CHROMIUM_ENV} to its path"
        ),
        Err(err) => return Err(err).with_context(|| format!("failed to execute `{bin}`")),
    };

    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            other => break other,
        }
    };
    end_group(child.id());
    let _ = child.kill();
    let _ = child.wait();

    match status.with_context(|| format!("failed to wait for `{bin}`"))? {
        Some(status) if status.success() => Ok(()),
        Some(status) => {
            let log = fs::read(&log_path).unwrap_or_default();
            let log = String::from_utf8_lossy(&log);
            let last = log.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("");
            bail!("`{bin}` failed ({status}): {last}")
        }
        None => bail!(
            "`{bin}` did not finish in {} seconds, and was ended",
            limit.as_secs_f32()
        ),
    }
}

/// Ends what is left of the group that `pgid` led.
fn end_group(pgid: u32) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pgid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}
