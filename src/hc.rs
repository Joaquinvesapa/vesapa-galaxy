use anyhow::{Context, Result, anyhow, bail};
use serde::de::{self, IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub const DEFAULT_EVENTS_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(5);

/// Deadline for `hc` commands that answer at once (`ls`, `get`, `read`, `keys`, `kill`, `rm`).
const QUERY_TIMEOUT: Duration = Duration::from_secs(10);
/// Deadline for `hc run --bg`, which returns as soon as the background terminal starts (extra
/// headroom for starting `hc` or targeting another machine with `--on`).
const RUN_BG_TIMEOUT: Duration = Duration::from_secs(15);
/// Deadline for `hc send`: it waits on purpose for a person's unfinished draft in the terminal,
/// so it needs a long limit rather than giving up right away.
const SEND_TIMEOUT: Duration = Duration::from_secs(300);

const HC_TIMEOUT_ENV: &str = "VESAPA_GALAXY_HC_TIMEOUT_MS";
const HC_SEND_TIMEOUT_ENV: &str = "VESAPA_GALAXY_HC_SEND_TIMEOUT_MS";

/// `hc` answered that the terminal does not exist (`{"error":{"kind":"not_found",...}}`).
/// Any other failure says nothing about the terminal.
#[derive(Debug)]
pub struct HcNotFound(String);

impl std::fmt::Display for HcNotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HcNotFound {}

pub fn is_not_found(err: &anyhow::Error) -> bool {
    err.downcast_ref::<HcNotFound>().is_some()
}

/// Thin, testable wrapper around the `herdr-core` (`hc`) CLI.
#[derive(Debug, Clone)]
pub struct HcClient {
    bin: String,
}

#[derive(Debug, Clone)]
pub struct HcRunSpec {
    pub name: String,
    pub cwd: PathBuf,
    pub machine: Option<String>,
    pub labels: Vec<(String, String)>,
    pub no_notify: bool,
    pub argv: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HcRunResult {
    pub address: String,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub turn: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HcTerminalSummary {
    pub address: String,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Empty when the terminal is unnamed (`hc ls` omits the field, `hc get` says `null`).
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub created_ms: Option<i64>,
    #[serde(default)]
    pub turn: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HcTerminalStatus {
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub msg: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HcTerminalDetail {
    pub address: String,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Empty when the terminal is unnamed (`hc ls` omits the field, `hc get` says `null`).
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub status: Option<HcTerminalStatus>,
    #[serde(default)]
    pub created_ms: Option<i64>,
    #[serde(default)]
    pub turn: Option<u64>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default, deserialize_with = "deserialize_labels")]
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct HcLsResponse {
    terminals: Vec<HcTerminalSummary>,
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_labels<'de, D>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Option<BTreeMap<String, Option<String>>> = Option::deserialize(deserializer)?;
    Ok(raw
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| v.map(|val| (k, val)))
        .collect())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HcEventStatus {
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub msg: Option<String>,
}

/// Parsed `vesapa-galaxy central --here` command from `foreground.argv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CentralHereCmd<'a> {
    pub config_dir: Option<&'a str>,
}

fn is_galaxy_program(bin: &str) -> bool {
    !bin.ends_with('/')
        && Path::new(bin).file_name().and_then(|n| n.to_str()) == Some("vesapa-galaxy")
}

/// Recognizes a `vesapa-galaxy central --here` invocation (with optional path prefix and
/// options before or after `central`) and extracts any explicit `--config-dir`.
pub(crate) fn parse_central_here_argv(argv: &[String]) -> Option<CentralHereCmd<'_>> {
    let bin = argv.first()?;
    if !is_galaxy_program(bin) {
        return None;
    }

    let mut config_dir: Option<&str> = None;
    let mut i = 1;
    let mut saw_central = false;

    while i < argv.len() {
        let arg = argv[i].as_str();
        if arg == "--" {
            return None;
        }
        if arg == "--config-dir" {
            let val = argv.get(i + 1)?;
            config_dir = Some(val.as_str());
            i += 2;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--config-dir=") {
            config_dir = Some(val);
            i += 1;
            continue;
        }
        if arg == "--data-dir" {
            let _ = argv.get(i + 1)?;
            i += 2;
            continue;
        }
        if arg.starts_with("--data-dir=") {
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            return None;
        }
        if arg != "central" {
            return None;
        }
        saw_central = true;
        i += 1;
        break;
    }

    if !saw_central {
        return None;
    }

    let mut has_here = false;
    while i < argv.len() {
        let arg = argv[i].as_str();
        if arg == "--" {
            break;
        }
        if arg == "--here" {
            has_here = true;
            i += 1;
            continue;
        }
        if arg == "--dry-run" {
            return None;
        }
        if arg == "--config-dir" {
            let val = argv.get(i + 1)?;
            config_dir = Some(val.as_str());
            i += 2;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--config-dir=") {
            config_dir = Some(val);
            i += 1;
            continue;
        }
        if matches!(
            arg,
            "--data-dir"
                | "--model"
                | "--effort"
                | "--autocompact"
                | "--name"
                | "--space"
                | "--resume"
                | "--claude-bin"
                | "--herdr-app-bin"
        ) {
            let _ = argv.get(i + 1)?;
            i += 2;
            continue;
        }
        i += 1;
    }

    has_here.then_some(CentralHereCmd { config_dir })
}

/// Deserializes `foreground.argv` keeping only `vesapa-galaxy central --here` arguments.
/// Any other command's arguments (such as agent prompts) are skipped without allocating strings.
fn deserialize_central_here_argv<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct ArgvVisitor;

    impl<'de> Visitor<'de> for ArgvVisitor {
        type Value = Vec<String>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("null or a sequence of strings")
        }

        fn visit_unit<E: de::Error>(self) -> std::result::Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_none<E: de::Error>(self) -> std::result::Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_some<D: serde::Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> std::result::Result<Self::Value, D::Error> {
            deserializer.deserialize_any(self)
        }

        fn visit_seq<A: SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let Some(first) = seq.next_element::<String>()? else {
                return Ok(Vec::new());
            };
            if !is_galaxy_program(&first) {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                return Ok(Vec::new());
            }
            let mut argv = vec![first];
            while let Some(arg) = seq.next_element::<String>()? {
                argv.push(arg);
            }
            if parse_central_here_argv(&argv).is_some() {
                Ok(argv)
            } else {
                Ok(Vec::new())
            }
        }
    }

    deserializer.deserialize_option(ArgvVisitor)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HcEventForeground {
    #[serde(default)]
    pub pid: Option<i64>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default, deserialize_with = "deserialize_central_here_argv")]
    pub argv: Vec<String>,
}

/// Narrow projection of a terminal in an `hc events` snapshot.
///
/// Intentionally omits `argv` and discards `foreground.argv` for anything other than
/// `vesapa-galaxy central --here`, so full prompts are never retained or echoed in output or
/// error messages.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HcEventTerminal {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub address: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub pid: Option<i64>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default, deserialize_with = "deserialize_labels")]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub status: Option<HcEventStatus>,
    #[serde(default)]
    pub foreground: Option<HcEventForeground>,
    #[serde(default)]
    pub status_ms: Option<i64>,
    #[serde(default)]
    pub created_ms: Option<i64>,
    #[serde(default)]
    pub turn: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct HcEventsSnapshot {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    terminals: Vec<HcEventTerminal>,
}

impl HcClient {
    pub fn new(bin: String) -> Self {
        let trimmed = bin.trim();
        let resolved = if trimmed.is_empty() {
            "hc".to_string()
        } else {
            trimmed.to_string()
        };
        Self { bin: resolved }
    }

    pub fn bin(&self) -> &str {
        &self.bin
    }

    pub fn run_bg(&self, spec: &HcRunSpec) -> Result<HcRunResult> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["run", "--bg", "--json", "--name", &spec.name, "--cwd"])
            .arg(&spec.cwd);

        if let Some(machine) = spec.machine.as_deref() {
            cmd.args(["--on", machine]);
        }
        if spec.no_notify {
            cmd.arg("--no-notify");
        }
        for (k, v) in &spec.labels {
            cmd.arg("--label").arg(format!("{k}={v}"));
        }
        if !spec.argv.is_empty() {
            cmd.arg("--").args(&spec.argv);
        }

        // `hc run --bg` returns as soon as the terminal starts; bounded by RUN_BG_TIMEOUT (15 s).
        let output = self.query(cmd, "run", env_timeout_ms(HC_TIMEOUT_ENV, RUN_BG_TIMEOUT))?;
        serde_json::from_slice(&output.stdout)
            .with_context(|| format!("failed to parse `{} run --bg` JSON output", self.bin))
    }

    pub fn ls(&self, all: bool, labels: &[(&str, &str)]) -> Result<Vec<HcTerminalSummary>> {
        let mut cmd = Command::new(&self.bin);
        cmd.arg("ls");
        if all {
            cmd.arg("--all");
        }
        for (k, v) in labels {
            cmd.arg("--label").arg(format!("{k}={v}"));
        }
        cmd.arg("--json");

        // `hc ls` answers at once; bounded by QUERY_TIMEOUT (10 s).
        let output = self.query(cmd, "ls", env_timeout_ms(HC_TIMEOUT_ENV, QUERY_TIMEOUT))?;
        let parsed: HcLsResponse = serde_json::from_slice(&output.stdout)
            .with_context(|| format!("failed to parse `{} ls --json` output", self.bin))?;
        Ok(parsed.terminals)
    }

    pub fn get(&self, target: &str) -> Result<HcTerminalDetail> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["get", "--json", "--", target]);

        // `hc get` answers at once; bounded by QUERY_TIMEOUT (10 s).
        let output = self.query(cmd, "get", env_timeout_ms(HC_TIMEOUT_ENV, QUERY_TIMEOUT))?;
        serde_json::from_slice(&output.stdout)
            .with_context(|| format!("failed to parse `{} get {target}` JSON output", self.bin))
    }

    pub fn keys(&self, target: &str, keys: &[&str]) -> Result<()> {
        if keys.is_empty() {
            bail!("`{} keys` requires at least one key name", self.bin);
        }
        let mut cmd = Command::new(&self.bin);
        cmd.args(["keys", "--", target]).args(keys);
        // `hc keys` answers at once; bounded by QUERY_TIMEOUT (10 s).
        self.query(cmd, "keys", env_timeout_ms(HC_TIMEOUT_ENV, QUERY_TIMEOUT))?;
        Ok(())
    }

    pub fn send(&self, target: &str, message: &str, force: bool) -> Result<()> {
        let mut cmd = Command::new(&self.bin);
        cmd.arg("send");
        if force {
            cmd.arg("--force");
        }
        cmd.args(["--", target, message]);
        // `hc send` may wait on purpose for a person's unfinished draft; bounded by SEND_TIMEOUT (300 s).
        let timeout = env_timeout_ms(HC_SEND_TIMEOUT_ENV, SEND_TIMEOUT);
        let output = output_with_deadline(cmd, timeout)
            .with_context(|| format!("failed to execute `{} send`", self.bin))?
            .with_context(|| {
                format!(
                    "`{} send` did not answer within {} ms (it may have been waiting for an unfinished draft; the text may still arrive)",
                    self.bin,
                    timeout.as_millis()
                )
            })?;
        self.check_status(output, "send")?;
        Ok(())
    }

    pub fn read(&self, target: &str, lines: usize) -> Result<String> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["read", "--lines", &lines.to_string(), "--", target]);
        // `hc read` answers at once; bounded by QUERY_TIMEOUT (10 s).
        let output = self.query(cmd, "read", env_timeout_ms(HC_TIMEOUT_ENV, QUERY_TIMEOUT))?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    pub fn kill(&self, target: &str) -> Result<()> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["kill", "--", target]);
        // `hc kill` answers at once; bounded by QUERY_TIMEOUT (10 s).
        self.query(cmd, "kill", env_timeout_ms(HC_TIMEOUT_ENV, QUERY_TIMEOUT))?;
        Ok(())
    }

    pub fn rm(&self, target: &str) -> Result<()> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["rm", "--", target]);
        // `hc rm` answers at once; bounded by QUERY_TIMEOUT (10 s).
        self.query(cmd, "rm", env_timeout_ms(HC_TIMEOUT_ENV, QUERY_TIMEOUT))?;
        Ok(())
    }

    /// Reads only the first JSON line (full snapshot) from `hc events` within the default 5 s
    /// deadline, then kills and reaps the streaming child process.
    pub fn events_snapshot(&self) -> Result<Vec<HcEventTerminal>> {
        self.events_snapshot_with_timeout(DEFAULT_EVENTS_SNAPSHOT_TIMEOUT)
    }

    /// Reads only the first JSON line (full snapshot) from `hc events` within `timeout`,
    /// killing and reaping the child process on every exit path (including timeout).
    pub fn events_snapshot_with_timeout(&self, timeout: Duration) -> Result<Vec<HcEventTerminal>> {
        let mut cmd = Command::new(&self.bin);
        cmd.arg("events")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to execute `{} events`", self.bin))?;

        let stdout = child
            .stdout
            .take()
            .with_context(|| format!("failed to capture stdout of `{} events`", self.bin))?;

        let (tx, rx) = mpsc::channel();
        let reader_handle = thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            let res = reader.read_until(b'\n', &mut line).map(|_| line);
            let _ = tx.send(res);
        });

        let read_res = match rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(_) => {
                drop(child.stderr.take());
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader_handle.join();
                bail!(
                    "`{} events` timed out after {} ms waiting for snapshot",
                    self.bin,
                    timeout.as_millis()
                );
            }
        };

        let _ = reader_handle.join();

        let line = match read_res {
            Ok(line) => line,
            Err(err) => {
                drop(child.stderr.take());
                let _ = child.kill();
                let _ = child.wait();
                return Err(err).with_context(|| {
                    format!("failed to read snapshot from `{} events`", self.bin)
                });
            }
        };

        if line.is_empty() {
            let mut stderr_buf = Vec::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_end(&mut stderr_buf);
            }
            let status = child
                .wait()
                .with_context(|| format!("failed to wait on `{} events`", self.bin))?;
            if !status.success() {
                let stderr = String::from_utf8_lossy(&stderr_buf).trim().to_string();
                let detail = if stderr.is_empty() {
                    format!("exit status {status}")
                } else {
                    stderr
                };
                bail!("`{} events` failed ({status}): {detail}", self.bin);
            }
            bail!("`{} events` exited without printing a snapshot", self.bin);
        }

        drop(child.stderr.take());
        let _ = child.kill();
        let _ = child.wait();

        self.parse_events_snapshot(&line)
    }

    fn parse_events_snapshot(&self, line: &[u8]) -> Result<Vec<HcEventTerminal>> {
        let snapshot: HcEventsSnapshot = serde_json::from_slice(line).map_err(|err| {
            anyhow!(
                "failed to parse `{} events` JSON snapshot (line {}, column {})",
                self.bin,
                err.line(),
                err.column()
            )
        })?;
        Ok(snapshot.terminals)
    }

    /// Runs `cmd` with a deadline, killing the process and returning an error if it does not
    /// finish within `timeout`.
    fn query(&self, cmd: Command, subcmd: &str, timeout: Duration) -> Result<Output> {
        let output = output_with_deadline(cmd, timeout)
            .with_context(|| format!("failed to execute `{} {subcmd}`", self.bin))?
            .with_context(|| {
                format!(
                    "`{} {subcmd}` did not answer within {} ms",
                    self.bin,
                    timeout.as_millis()
                )
            })?;
        self.check_status(output, subcmd)
    }

    fn check_status(&self, output: Output, subcmd: &str) -> Result<Output> {
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() {
                stderr
            } else if !stdout.is_empty() {
                stdout
            } else {
                format!("exit status {}", output.status)
            };
            let message = format!(
                "`{} {subcmd}` failed ({}): {detail}",
                self.bin, output.status
            );
            if [&output.stderr, &output.stdout]
                .iter()
                .any(|raw| is_not_found_answer(raw))
            {
                return Err(HcNotFound(message).into());
            }
            bail!(message);
        }
        Ok(output)
    }
}

fn is_not_found_answer(raw: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(raw)
        .is_ok_and(|answer| answer["error"]["kind"] == "not_found")
}

/// Runs `cmd` to its end, or returns `None` after killing it at the deadline. The reader threads
/// are not joined: something started by `cmd` may keep the pipes open.
pub(crate) fn output_with_deadline(
    mut cmd: Command,
    timeout: Duration,
) -> io::Result<Option<Output>> {
    let deadline = Instant::now() + timeout;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = read_in_background(child.stdout.take());
    let stderr = read_in_background(child.stderr.take());

    let mut finish = || -> io::Result<Option<Output>> {
        let left = || deadline.saturating_duration_since(Instant::now());
        let Ok(stdout) = stdout.recv_timeout(left()) else {
            return Ok(None);
        };
        let Ok(stderr) = stderr.recv_timeout(left()) else {
            return Ok(None);
        };
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(Some(Output {
                    status,
                    stdout: stdout?,
                    stderr: stderr?,
                }));
            }
            if left().is_zero() {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(2));
        }
    };
    let result = finish();
    if !matches!(result, Ok(Some(_))) {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

pub(crate) fn env_timeout_ms(key: &str, default: Duration) -> Duration {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(default)
}

fn read_in_background(
    pipe: Option<impl Read + Send + 'static>,
) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let result = pipe.map_or(Ok(0), |mut pipe| pipe.read_to_end(&mut buf));
        let _ = tx.send(result.map(|_| buf));
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use tempfile::TempDir;

    fn make_stub_hc(dir: &std::path::Path, script: &str) -> HcClient {
        let path = dir.join("stub-hc");
        // A child process writes the file: if this one did, another test forking at that moment could
        // inherit the open descriptor, and running the stub would fail with "text file busy".
        let mut writer = Command::new("sh")
            .args(["-c", r#"cat > "$0" && chmod 755 "$0""#])
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = writer.stdin.take().unwrap();
        stdin.write_all(script.as_bytes()).unwrap();
        drop(stdin);
        assert!(writer.wait().unwrap().success());
        HcClient::new(path.to_string_lossy().into_owned())
    }

    #[test]
    fn test_hc_client_parses_all_commands_against_stub() {
        let tmp = TempDir::new().unwrap();
        let log_file = tmp.path().join("calls.log");
        let script = format!(
            r#"#!/usr/bin/env sh
set -eu
echo "$*" >> "{log}"
case "$1" in
  run)
    echo '{{"address":"t10f","agent":"agy","cwd":"/tmp/wt","name":"demo","parent":"t74","state":"live","turn":0}}'
    ;;
  ls)
    echo '{{"terminals":[{{"address":"t10f","agent":"agy","cwd":"/tmp/wt","name":"demo","parent":"t74","state":"live","status":"working","turn":1}}]}}'
    ;;
  get)
    echo '{{"address":"t10f","agent":"agy","cwd":"/tmp/wt","name":"demo","parent":"t74","state":"live","status":{{"app":"antigravity","msg":"Trust this folder?","state":"blocked"}},"turn":0,"labels":{{"galaxy":"1","slug":"demo"}}}}'
    ;;
  events)
    echo '{{"seq":1,"terminals":[{{"address":"t10f","name":"demo","state":"live","turn":1}}]}}'
    ;;
  read)
    echo "line 1"
    echo "line 2"
    ;;
  keys|send|kill|rm)
    ;;
  *)
    echo "bad subcmd: $1" >&2
    exit 2
    ;;
esac
"#,
            log = log_file.display()
        );

        let hc = make_stub_hc(tmp.path(), &script);

        let run_res = hc
            .run_bg(&HcRunSpec {
                name: "demo".to_string(),
                cwd: PathBuf::from("/tmp/wt"),
                machine: Some("box-1".to_string()),
                labels: vec![("galaxy".to_string(), "1".to_string())],
                no_notify: true,
                argv: vec!["echo".to_string(), "hi".to_string()],
            })
            .unwrap();
        assert_eq!(run_res.address, "t10f");
        assert_eq!(run_res.name, "demo");
        assert_eq!(run_res.parent.as_deref(), Some("t74"));

        let list = hc.ls(true, &[("galaxy", "1")]).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].address, "t10f");
        assert_eq!(list[0].status.as_deref(), Some("working"));

        let detail = hc.get("demo").unwrap();
        assert_eq!(detail.labels.get("slug").map(String::as_str), Some("demo"));
        assert_eq!(
            detail.status.as_ref().and_then(|s| s.msg.as_deref()),
            Some("Trust this folder?")
        );

        hc.keys("demo", &["enter"]).unwrap();
        hc.send("demo", "continue", true).unwrap();
        let screen = hc.read("demo", 50).unwrap();
        assert!(screen.contains("line 2"));
        hc.kill("demo").unwrap();
        hc.rm("demo").unwrap();
        let snap = hc.events_snapshot().unwrap();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].address, "t10f");

        let calls = fs::read_to_string(&log_file).unwrap();
        assert!(calls.contains("get --json -- demo"));
        assert!(calls.contains("keys -- demo enter"));
        assert!(calls.contains("send --force -- demo continue"));
        assert!(calls.contains("read --lines 50 -- demo"));
        assert!(calls.contains("kill -- demo"));
        assert!(calls.contains("rm -- demo"));
    }

    #[test]
    fn test_hc_client_separates_positionals_with_double_dash() {
        let tmp = TempDir::new().unwrap();
        let parsed_log = tmp.path().join("parsed.log");
        let raw_log = tmp.path().join("raw.log");
        let script = format!(
            r#"#!/usr/bin/env sh
set -eu
sub="$1"
shift
printf '%s %s\n' "$sub" "$*" >> "{raw}"
case "$sub" in
  send)
    force=0
    after_dash=0
    pos_count=0
    target=""
    text=""
    for arg in "$@"; do
      if [ "$after_dash" -eq 0 ]; then
        case "$arg" in
          --) after_dash=1; continue ;;
          --force) force=1; continue ;;
          -?*)
            printf "error: unexpected argument '%s' found\n" "$arg" >&2
            exit 2
            ;;
        esac
      fi
      pos_count=$((pos_count + 1))
      if [ "$pos_count" -eq 1 ]; then
        target="$arg"
      elif [ "$pos_count" -eq 2 ]; then
        text="$arg"
      fi
    done
    if [ "$pos_count" -lt 2 ]; then
      printf 'error: the following required arguments were not provided:\n  <TEXT>\n' >&2
      exit 2
    fi
    printf 'send force=%s target=%s text=%s\n' "$force" "$target" "$text" >> "{parsed}"
    ;;
  get)
    printf '{{"address":"t10f","name":"demo","state":"live","labels":{{}}}}\n'
    ;;
  read)
    printf 'ok\n'
    ;;
  keys|kill|rm)
    ;;
  *)
    exit 99
    ;;
esac
"#,
            raw = raw_log.display(),
            parsed = parsed_log.display(),
        );

        let hc = make_stub_hc(tmp.path(), &script);

        hc.send("t10f", "- a list item", false).unwrap();
        hc.send("t10f", "-x go", false).unwrap();
        hc.send("t10f", "--force", false).unwrap();
        hc.send("t10f", "--force", true).unwrap();
        hc.send("t10f", "- a list item", true).unwrap();
        hc.get("t10f").unwrap();
        hc.read("t10f", 25).unwrap();
        hc.keys("t10f", &["enter"]).unwrap();
        hc.kill("t10f").unwrap();
        hc.rm("t10f").unwrap();

        let parsed = fs::read_to_string(&parsed_log).unwrap();
        assert_eq!(
            parsed.lines().collect::<Vec<_>>(),
            vec![
                "send force=0 target=t10f text=- a list item",
                "send force=0 target=t10f text=-x go",
                "send force=0 target=t10f text=--force",
                "send force=1 target=t10f text=--force",
                "send force=1 target=t10f text=- a list item",
            ]
        );

        let raw = fs::read_to_string(&raw_log).unwrap();
        assert_eq!(
            raw.lines().collect::<Vec<_>>(),
            vec![
                "send -- t10f - a list item",
                "send -- t10f -x go",
                "send -- t10f --force",
                "send --force -- t10f --force",
                "send --force -- t10f - a list item",
                "get --json -- t10f",
                "read --lines 25 -- t10f",
                "keys -- t10f enter",
                "kill -- t10f",
                "rm -- t10f",
            ]
        );
    }

    #[test]
    fn test_hc_ls_without_terminals_is_an_error() {
        let tmp = TempDir::new().unwrap();
        for answer in ["{}", r#"{"terminals":null}"#, r#"{"error":"later"}"#, ""] {
            let hc = make_stub_hc(
                tmp.path(),
                &format!("#!/usr/bin/env sh\nprintf '%s' '{answer}'\n"),
            );
            let err = hc.ls(false, &[]).unwrap_err().to_string();
            assert!(err.contains("failed to parse"), "answer {answer:?}: {err}");
        }
    }

    #[test]
    fn test_hc_not_found_is_only_the_structured_answer() {
        let tmp = TempDir::new().unwrap();
        let get_error = |line: &str| {
            let script = format!("#!/usr/bin/env sh\necho '{line}' >&2\nexit 3\n");
            make_stub_hc(tmp.path(), &script).get("demo").unwrap_err()
        };
        assert!(is_not_found(&get_error(
            r#"{"error":{"hint":"see `hc ls --all`","kind":"not_found","message":"no terminal \"demo\""}}"#
        )));
        for other in [
            "connect: unix socket not found",
            "no such file or directory",
            r#"{"error":{"kind":"unavailable","message":"core not found"}}"#,
        ] {
            assert!(!is_not_found(&get_error(other)), "{other}");
        }
        let missing_bin = HcClient::new(tmp.path().join("nope").to_string_lossy().into_owned());
        assert!(!is_not_found(&missing_bin.get("demo").unwrap_err()));
    }

    #[test]
    fn test_hc_query_gives_up_at_the_deadline_even_if_a_grandchild_keeps_the_pipe() {
        let tmp = TempDir::new().unwrap();
        let pid_file = tmp.path().join("sleep.pid");
        let script = format!(
            "#!/usr/bin/env sh\nsleep 5 &\necho $! > '{}'\nwait\n",
            pid_file.display()
        );
        let hc = make_stub_hc(tmp.path(), &script);
        let start = Instant::now();
        let err = hc
            .query(Command::new(hc.bin()), "ls", Duration::from_millis(500))
            .unwrap_err()
            .to_string();
        let elapsed = start.elapsed();
        let _ = Command::new("sh")
            .args(["-c", r#"kill "$(cat "$0")""#])
            .arg(&pid_file)
            .status();
        assert!(err.contains("did not answer within 500 ms"), "{err}");
        assert!(elapsed < Duration::from_secs(3));
    }

    #[test]
    fn test_hc_client_default_bin_fallback_and_empty_keys_guard() {
        let hc = HcClient::new("   ".to_string());
        assert_eq!(hc.bin(), "hc");
        let err = hc.keys("demo", &[]).unwrap_err().to_string();
        assert!(err.contains("at least one key"));
    }

    #[test]
    fn test_hc_events_snapshot_omits_argv_foreground_and_handles_nulls() {
        let hc = HcClient::new("hc".to_string());
        let raw = br#"{"seq":42,"terminals":[{"address":"t1","name":null,"parent":null,"pid":1234,"cwd":"/tmp/work","labels":{"galaxy":"1","repo":"demo"},"state":"live","status":{"app":"antigravity","state":"blocked","kind":"permission","msg":"Allow?"},"status_ms":1797483600000,"created_ms":1797480000000,"turn":1,"argv":["agy","-i","SECRET_PROMPT"],"foreground":{"cmd":"agy","args":["SECRET_FG"]}},{"address":"t2","status":null,"labels":null}]}"#;
        let terminals = hc.parse_events_snapshot(raw).unwrap();
        assert_eq!(terminals.len(), 2);
        assert_eq!(terminals[0].address, "t1");
        assert_eq!(terminals[0].name, None);
        assert_eq!(terminals[0].pid, Some(1234));
        assert_eq!(
            terminals[0].status.as_ref().and_then(|s| s.kind.as_deref()),
            Some("permission")
        );
        assert_eq!(terminals[0].status_ms, Some(1_797_483_600_000));
        assert_eq!(terminals[0].created_ms, Some(1_797_480_000_000));
        assert_eq!(terminals[1].address, "t2");
        assert_eq!(terminals[1].status, None);
        assert!(terminals[1].labels.is_empty());
    }

    #[test]
    fn test_hc_events_snapshot_malformed_json_does_not_leak_secrets() {
        let hc = HcClient::new("hc".to_string());
        let raw = br#"{"seq":1,"terminals":[{"address":"t1","argv":["TOP_SECRET_ARGV"],"foreground":"TOP_SECRET_FG","turn":"not_a_number"}]}"#;
        let err = hc.parse_events_snapshot(raw).unwrap_err().to_string();
        assert!(err.contains("events"));
        assert!(!err.contains("TOP_SECRET_ARGV"));
        assert!(!err.contains("TOP_SECRET_FG"));
        assert!(!err.contains("not_a_number"));
    }

    #[test]
    fn test_hc_events_snapshot_times_out_and_kills_and_reaps_hanging_process() {
        let tmp = TempDir::new().unwrap();
        let pid_file = tmp.path().join("hang.pid");
        let script = format!(
            "#!/usr/bin/env sh\necho $$ > \"{}\"\nexec sleep 60\n",
            pid_file.display()
        );
        let hc = make_stub_hc(tmp.path(), &script);

        let start = std::time::Instant::now();
        let err = hc
            .events_snapshot_with_timeout(Duration::from_millis(250))
            .unwrap_err()
            .to_string();
        let elapsed = start.elapsed();

        assert!(
            err.contains("timed out") && err.contains("events"),
            "expected timeout error, got: {err}"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "events_snapshot did not enforce timeout promptly: {elapsed:?}"
        );

        let pid: u32 = fs::read_to_string(&pid_file)
            .expect("hanging stub should have written its pid")
            .trim()
            .parse()
            .unwrap();
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "hanging hc events process {pid} was left behind after timeout"
        );
    }

    #[test]
    fn test_hc_events_foreground_keeps_only_central_here_argv() {
        let hc = HcClient::new("hc".to_string());
        let raw = br#"{"seq":1,"terminals":[
            {"address":"t1","foreground":{"pid":11,"cwd":"/work/app","argv":["vesapa-galaxy","central","--here"]}},
            {"address":"t2","foreground":{"pid":22,"cwd":"/work/app","argv":["agy","-i","SECRET_PROMPT"]}},
            {"address":"t3","foreground":{"pid":33,"cwd":"/work/app","argv":["vesapa-galaxy","spawn","--prompt","SECRET_SPAWN"]}},
            {"address":"t4","foreground":null}
        ]}"#;
        let terms = hc.parse_events_snapshot(raw).unwrap();
        assert_eq!(
            terms[0].foreground.as_ref().unwrap().argv,
            vec!["vesapa-galaxy", "central", "--here"]
        );
        assert_eq!(terms[0].foreground.as_ref().unwrap().pid, Some(11));
        assert!(terms[1].foreground.as_ref().unwrap().argv.is_empty());
        assert!(terms[2].foreground.as_ref().unwrap().argv.is_empty());
        assert_eq!(terms[3].foreground, None);
    }

    #[test]
    fn test_parse_central_here_argv_handles_paths_options_and_non_matches() {
        let s = |items: &[&str]| items.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();

        assert_eq!(
            parse_central_here_argv(&s(&["vesapa-galaxy", "central", "--here"])),
            Some(CentralHereCmd { config_dir: None })
        );
        assert_eq!(
            parse_central_here_argv(&s(&[
                "/usr/local/bin/vesapa-galaxy",
                "--config-dir",
                "/brain/a",
                "central",
                "--name",
                "Work",
                "--here"
            ])),
            Some(CentralHereCmd {
                config_dir: Some("/brain/a")
            })
        );
        assert_eq!(
            parse_central_here_argv(&s(&[
                "./target/debug/vesapa-galaxy",
                "central",
                "--here",
                "--config-dir=/brain/b"
            ])),
            Some(CentralHereCmd {
                config_dir: Some("/brain/b")
            })
        );
        assert_eq!(
            parse_central_here_argv(&s(&[
                "vesapa-galaxy",
                "--data-dir",
                "/tmp/d",
                "central",
                "--model",
                "opus",
                "--here"
            ])),
            Some(CentralHereCmd { config_dir: None })
        );

        for non_match in [
            &["claude", "--model", "opus"][..],
            &["/usr/bin/fish"],
            &["vesapa-galaxy", "central"],
            &["vesapa-galaxy", "central", "--here", "--dry-run"],
            &["vesapa-galaxy", "central", "--name", "--here"],
            &[
                "vesapa-galaxy",
                "--config-dir",
                "central",
                "spawn",
                "--here",
            ],
            &["vesapa-galaxy", "central", "--", "--here"],
            &["vesapa-galaxy", "central", "--here", "--config-dir"],
            &["my-vesapa-galaxy", "central", "--here"],
            &["vesapa-galaxy/", "central", "--here"],
        ] {
            assert_eq!(
                parse_central_here_argv(&s(non_match)),
                None,
                "expected None for {non_match:?}"
            );
        }
    }
}
