//! `design capture`: the picture of one artboard of a work folder, taken by a chromium that only
//! sees what `publish` would accept and that reaches no network. With `--scroll`, pictures of one
//! screen of the page at several points of it.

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
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CHROMIUM_ENV: &str = "VESAPA_GALAXY_CHROMIUM_BIN";
const TIMEOUT_ENV: &str = "VESAPA_GALAXY_CAPTURE_TIMEOUT_MS";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// What a page gets to draw before each of its pictures of a scroll.
const SETTLE: Duration = Duration::from_millis(250);

/// The pictures of one screen of a page: how tall it is, and where down the page, from 0 to 100.
pub struct Scroll<'a> {
    pub points: &'a [u32],
    pub screen: u32,
}

/// Leaves `<dir>/NN-name.png`, the picture of `<dir>/file` at the size that `artboards.json` gives
/// it, or with `scroll` one `NN-name.scroll-P.png` for each point, and returns their paths. Who may,
/// and in which folder, is as for `checkout`.
pub fn capture_design(
    paths: &Paths,
    hc: &HcClient,
    id: &str,
    dir: &Path,
    file: &str,
    scroll: Option<Scroll>,
) -> Result<Vec<PathBuf>> {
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
    write_file_atomic_0600(&page, &html)?;
    let shots: Vec<(PathBuf, String)> = match &scroll {
        None => vec![(scratch.0.join("shot.png"), "png".to_string())],
        Some(scroll) => scroll
            .points
            .iter()
            .map(|p| {
                let name = format!("scroll-{p}.png");
                (scratch.0.join(&name), name)
            })
            .collect(),
    };
    match &scroll {
        None => run_chromium(&scratch.0, meta, &page, &shots[0].0)?,
        Some(scroll) => scroll_chromium(&scratch.0, meta.width, scroll, &page)?,
    }
    let mut targets = Vec::new();
    for (shot, extension) in shots {
        let png = read_regular_file_no_follow(&shot, "screenshot", None)
            .with_context(|| format!("chromium wrote no picture of {file}"))?;
        let target = dir.join(file).with_extension(extension);
        write_file_atomic_0600(&target, &png)?;
        targets.push(target);
    }
    Ok(targets)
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

/// The program, what it is asked for and how long it may take.
fn chromium() -> (String, Duration) {
    let bin = std::env::var(CHROMIUM_ENV)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "chromium".to_string());
    let limit = std::env::var(TIMEOUT_ENV)
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(DEFAULT_TIMEOUT, Duration::from_millis);
    (bin, limit)
}

fn chromium_args(scratch: &Path) -> Vec<String> {
    let mut args: Vec<String> = [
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
    ]
    .map(String::from)
    .to_vec();
    args.push(format!(
        "--user-data-dir={}",
        scratch.join("profile").display()
    ));
    args
}

/// Starts it in its own process group, with what it says of its errors in the scratch folder.
/// To a file: a process left behind could hold a pipe open for as long as it lives.
fn start(mut command: Command, scratch: &Path, bin: &str) -> Result<Child> {
    let log_path = scratch.join("chromium.log");
    let log = File::create(&log_path)
        .with_context(|| format!("failed to create {}", log_path.display()))?;
    match command.stderr(log).process_group(0).spawn() {
        Ok(child) => Ok(child),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Err(not_installed(bin)),
        Err(err) => Err(err).with_context(|| format!("failed to execute `{bin}`")),
    }
}

fn not_installed(bin: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "chromium is not installed (`{bin}` not found): install it, or set {CHROMIUM_ENV} to its path"
    )
}

fn end(child: &mut Child) {
    end_group(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

fn too_slow(bin: &str, limit: Duration) -> anyhow::Error {
    anyhow::anyhow!(
        "`{bin}` did not finish in {} seconds, and was ended",
        limit.as_secs_f32()
    )
}

fn last_line(scratch: &Path) -> String {
    let log = fs::read(scratch.join("chromium.log")).unwrap_or_default();
    let log = String::from_utf8_lossy(&log);
    let last = log.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("");
    last.to_string()
}

/// Runs chromium for one picture of the whole page; its group is ended whether it finishes or not.
fn run_chromium(scratch: &Path, meta: &ArtboardMeta, page: &Path, shot: &Path) -> Result<()> {
    let (bin, limit) = chromium();
    let mut command = Command::new(&bin);
    command
        .args(chromium_args(scratch))
        .arg(format!("--window-size={},{}", meta.width, meta.height))
        .arg(format!("--screenshot={}", shot.display()))
        .arg(page)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    let mut child = start(command, scratch, &bin)?;

    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            other => break other,
        }
    };
    end(&mut child);

    match status.with_context(|| format!("failed to wait for `{bin}`"))? {
        Some(status) if status.success() => Ok(()),
        Some(status) => bail!("`{bin}` failed ({status}): {}", last_line(scratch)),
        None => Err(too_slow(&bin, limit)),
    }
}

/// Runs chromium to take `scratch/scroll-P.png` for each point. The command line cannot scroll, so
/// it is told what to do through its DevTools pipe (no port), with the scripts of the page off.
fn scroll_chromium(scratch: &Path, width: u32, scroll: &Scroll, page: &Path) -> Result<()> {
    let (bin, limit) = chromium();
    // The pipe is on fd 3 and 4: the shell puts stdin and stdout there
    let mut command = Command::new("sh");
    command
        .args(["-c", r#"exec "$0" "$@" 3<&0 4>&1 0</dev/null 1>&2"#, &bin])
        .args(chromium_args(scratch))
        .args(["--remote-debugging-pipe", "about:blank"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut child = start(command, scratch, &bin)?;
    let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
        end(&mut child);
        bail!("failed to open the pipes of `{bin}`");
    };

    let (points, screen) = (scroll.points.to_vec(), scroll.screen);
    let (folder, url) = (scratch.to_path_buf(), file_url(page));
    let (done, finished) = mpsc::channel();
    let talk = thread::spawn(move || {
        let mut pipe = DevTools {
            input,
            output: BufReader::new(output),
            session: None,
            sent: 0,
            loaded: false,
        };
        let _ = done.send(pipe.shoot(&url, width, screen, &points, &folder));
    });
    let result = finished.recv_timeout(limit);
    // It ends what may still hold the pipes, so the thread ends too
    let status = child.try_wait();
    end(&mut child);
    let _ = talk.join();

    match result {
        Ok(Ok(())) => Ok(()),
        // The code of a shell that found no program
        Ok(Err(_)) if matches!(status, Ok(Some(s)) if s.code() == Some(127)) => {
            Err(not_installed(&bin))
        }
        Ok(Err(err)) => Err(err).with_context(|| format!("`{bin}` failed: {}", last_line(scratch))),
        Err(_) => Err(too_slow(&bin, limit)),
    }
}

fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for byte in path.as_os_str().as_encoded_bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'.' | b'-' | b'_' => {
                url.push(char::from(*byte))
            }
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

/// The DevTools protocol of one page: a JSON message before each NUL byte, both ways.
struct DevTools {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    session: Option<String>,
    sent: u64,
    loaded: bool,
}

impl DevTools {
    fn shoot(
        &mut self,
        url: &str,
        width: u32,
        screen: u32,
        points: &[u32],
        folder: &Path,
    ) -> Result<()> {
        let target = self.call("Target.createTarget", json!({ "url": "about:blank" }))?;
        let attached = self.call(
            "Target.attachToTarget",
            json!({ "targetId": target["targetId"], "flatten": true }),
        )?;
        self.session = attached["sessionId"].as_str().map(str::to_owned);
        self.call(
            "Emulation.setScriptExecutionDisabled",
            json!({ "value": true }),
        )?;
        self.call(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": width, "height": screen, "deviceScaleFactor": 1, "mobile": false }),
        )?;
        self.call("Page.enable", json!({}))?;
        self.call("Page.navigate", json!({ "url": url }))?;
        while !self.loaded {
            self.read()?;
        }
        thread::sleep(SETTLE);
        for point in points {
            // `instant`: a page with smooth scrolling would still be on its way
            let to = format!(
                "scrollTo({{ behavior: 'instant', top: (document.documentElement.scrollHeight - innerHeight) * {point} / 100 }})"
            );
            self.call("Runtime.evaluate", json!({ "expression": to }))?;
            // The first picture makes the frame in which the scroll animations move
            for _ in 0..2 {
                thread::sleep(SETTLE);
                let shot = self.call("Page.captureScreenshot", json!({ "format": "png" }))?;
                let data = shot["data"].as_str().context("no picture came back")?;
                write_file_atomic_0600(
                    &folder.join(format!("scroll-{point}.png")),
                    &decode_base64(data)?,
                )?;
            }
        }
        Ok(())
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.sent += 1;
        let mut message = json!({ "id": self.sent, "method": method, "params": params });
        if let Some(session) = &self.session {
            message["sessionId"] = json!(session);
        }
        let mut bytes = serde_json::to_vec(&message)?;
        bytes.push(0);
        self.input.write_all(&bytes)?;
        loop {
            let mut answer = self.read()?;
            if answer["id"] == self.sent {
                if let Some(error) = answer.get("error") {
                    bail!("{method} was refused: {error}");
                }
                return Ok(answer["result"].take());
            }
        }
    }

    fn read(&mut self) -> Result<Value> {
        let mut bytes = Vec::new();
        self.output.read_until(0, &mut bytes)?;
        if bytes.pop() != Some(0) {
            bail!("it closed its pipe");
        }
        let message: Value = serde_json::from_slice(&bytes)?;
        self.loaded |= message["method"] == "Page.loadEventFired";
        Ok(message)
    }
}

fn decode_base64(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut held) = (0u32, 0);
    for byte in text.bytes().take_while(|b| *b != b'=') {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => bail!("a picture came back that is not base64"),
        };
        bits = (bits << 6) | u32::from(value);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    Ok(out)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_base64_and_file_url() {
        for (text, bytes) in [
            ("", &b""[..]),
            ("Zg==", b"f"),
            ("Zm8=", b"fo"),
            ("Zm9v", b"foo"),
            ("iVBORw0K/+8=", b"\x89PNG\r\n\xff\xef"),
        ] {
            assert_eq!(decode_base64(text).unwrap(), bytes, "{text}");
        }
        assert!(decode_base64("a*b=").is_err());
        assert_eq!(
            file_url(Path::new("/tmp/a b#1?%/page.html")),
            "file:///tmp/a%20b%231%3F%25/page.html"
        );
    }
}
