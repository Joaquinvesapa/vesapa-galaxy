//! End-to-end tests of the `vesapa-galaxy` binary against real daemons.
//!
//! Every test runs with its own temp HOME, config, data and state dirs and a
//! free port, so the user's daemon and `~/.config/vesapa-galaxy` are never
//! touched.

use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

struct Env {
    root: TempDir,
    port: u16,
}

impl Env {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
            port: free_port(),
        }
    }

    fn config_dir(&self) -> PathBuf {
        self.root.path().join("config")
    }

    fn state_dir(&self) -> PathBuf {
        self.root.path().join("state")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
        cmd.args(args)
            .arg("--config-dir")
            .arg(self.config_dir())
            .arg("--data-dir")
            .arg(self.root.path().join("data"))
            .arg("--state-dir")
            .arg(self.state_dir())
            .arg("--port")
            .arg(self.port.to_string())
            .arg("--runtime-bin")
            .arg(self.root.path().join("no-such-runtime"))
            .env("HOME", self.root.path().join("home"))
            .env_remove("RUST_LOG");
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn metadata_pid(&self) -> Option<u32> {
        let bytes = std::fs::read(self.config_dir().join("daemon.json")).ok()?;
        let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        value["pid"].as_u64().map(|p| p as u32)
    }
}

/// Safety net: a failing test must not leave a daemon behind.
impl Drop for Env {
    fn drop(&mut self) {
        if let Some(pid) = self.metadata_pid()
            && is_our_test_daemon(pid, self.root.path())
        {
            unsafe {
                libc_kill(pid as i32, 15);
            }
        }
    }
}

unsafe extern "C" {
    #[link_name = "kill"]
    fn libc_kill(pid: i32, sig: i32) -> i32;
}

/// Only signal a process whose command line mentions this test's temp dir.
fn is_our_test_daemon(pid: u32, root: &Path) -> bool {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|raw| String::from_utf8_lossy(&raw).contains(&*root.to_string_lossy()))
        .unwrap_or(false)
}

fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn text(output: &Output) -> String {
    format!(
        "status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn process_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
        && !std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .map(|s| s.contains(") Z "))
            .unwrap_or(true)
}

fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    done()
}

#[test]
fn parallel_starts_leave_a_single_daemon_and_stop_removes_it() {
    let env = Env::new();
    let children: Vec<_> = (0..2)
        .map(|_| {
            env.command(&["start"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let outputs: Vec<Output> = children
        .into_iter()
        .map(|c| c.wait_with_output().unwrap())
        .collect();
    for output in &outputs {
        assert!(output.status.success(), "{}", text(output));
    }
    let said: Vec<String> = outputs
        .iter()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .collect();
    assert_eq!(
        said.iter().filter(|s| s.contains("started")).count(),
        1,
        "{said:?}"
    );
    assert_eq!(
        said.iter()
            .filter(|s| s.contains("already running"))
            .count(),
        1,
        "{said:?}"
    );

    let pid = env.metadata_pid().expect("daemon.json with pid");
    assert!(process_alive(pid));
    for output in &said {
        assert!(output.contains(&format!("pid {pid}")), "{said:?}");
    }

    // A third start finds the same daemon.
    let again = env.run(&["start"]);
    assert!(again.status.success(), "{}", text(&again));
    assert!(
        String::from_utf8_lossy(&again.stdout).contains(&format!("already running (pid {pid}"))
    );

    // A second foreground daemon refuses to run: the lock is held.
    let second = env.run(&["daemon"]);
    assert!(!second.status.success(), "{}", text(&second));
    assert!(
        text(&second).contains("already running"),
        "{}",
        text(&second)
    );

    let status = env.run(&["status"]);
    assert!(status.status.success(), "{}", text(&status));
    assert!(
        text(&status).contains(&format!("pid {pid}")),
        "{}",
        text(&status)
    );

    let stop = env.run(&["stop"]);
    assert!(stop.status.success(), "{}", text(&stop));
    assert!(wait_until(Duration::from_secs(10), || !process_alive(pid)));
    assert!(!env.config_dir().join("daemon.json").exists());

    let status = env.run(&["status"]);
    assert_eq!(status.status.code(), Some(3), "{}", text(&status));
    assert!(text(&status).contains("not running"), "{}", text(&status));

    let logs = env.run(&["logs", "-n", "50"]);
    assert!(logs.status.success(), "{}", text(&logs));
    assert!(
        text(&logs).contains("orchestrator-daemon listening"),
        "{}",
        text(&logs)
    );
}

#[test]
fn start_reports_the_log_when_the_daemon_cannot_start() {
    let env = Env::new();
    // Something that is not our daemon already owns the port.
    let squatter = TcpListener::bind((Ipv4Addr::LOCALHOST, env.port)).unwrap();
    let started = Instant::now();
    let output = env.run(&["start"]);
    drop(squatter);
    assert!(!output.status.success(), "{}", text(&output));
    let log = env.state_dir().join("daemon.log");
    assert!(
        text(&output).contains(&*log.to_string_lossy()),
        "{}",
        text(&output)
    );
    assert!(started.elapsed() < Duration::from_secs(8));
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(logged.contains("failed to bind"), "{logged}");
}

#[test]
fn stop_never_signals_a_process_that_is_not_our_daemon() {
    let env = Env::new();
    std::fs::create_dir_all(env.config_dir()).unwrap();
    let mut bystander = Command::new("sleep").arg("30").spawn().unwrap();
    let pid = bystander.id();
    std::fs::write(
        env.config_dir().join("daemon.json"),
        format!(
            r#"{{"url":"ws://127.0.0.1:{}/ws","port":{},"pid":{pid}}}"#,
            env.port, env.port
        ),
    )
    .unwrap();

    let stop = env.run(&["stop"]);
    assert!(stop.status.success(), "{}", text(&stop));
    assert!(text(&stop).contains("not running"), "{}", text(&stop));
    assert!(
        bystander.try_wait().unwrap().is_none(),
        "bystander was killed"
    );
    // The stale metadata is cleaned up since no daemon holds the lock.
    assert!(!env.config_dir().join("daemon.json").exists());
    bystander.kill().unwrap();
    bystander.wait().unwrap();
}
