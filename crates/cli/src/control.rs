//! `status`, `stop` and `logs`.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use orchestrator_daemon::run::InstanceLock;

use crate::ensure::PROBE_TIMEOUT;
use crate::health::probe;
use crate::paths::{Paths, read_metadata};

/// `status` exit code when no daemon is running.
pub const EXIT_NOT_RUNNING: i32 = 3;
/// How long `stop` waits for the daemon to exit after SIGTERM.
const STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// Executables that may legitimately be our daemon.
const DAEMON_EXES: [&str; 2] = ["vesapa-galaxy", "orchestrator-daemon"];

/// Prints the daemon state; returns the process exit code.
pub fn status(paths: &Paths) -> Result<i32> {
    let port = paths.probe_port();
    let metadata = read_metadata(&paths.metadata()).unwrap_or_default();
    if let Some(health) = probe(paths.host(), port, PROBE_TIMEOUT) {
        let pid = health
            .pid
            .or(metadata.pid)
            .map_or_else(|| "?".into(), |p| p.to_string());
        let url = metadata
            .url
            .unwrap_or_else(|| format!("ws://127.0.0.1:{port}/ws"));
        println!(
            "vesapa-galaxy daemon running (pid {pid}, {url}, daemon_id {})",
            health.daemon_id
        );
        println!("log: {}", paths.log().display());
        return Ok(0);
    }
    if InstanceLock::is_held(&paths.config_dir)? {
        println!(
            "vesapa-galaxy daemon holds its lock but does not answer on port {port} (starting or stuck); log: {}",
            paths.log().display()
        );
        return Ok(1);
    }
    println!("vesapa-galaxy daemon not running (port {port})");
    Ok(EXIT_NOT_RUNNING)
}

/// Sends SIGTERM to the daemon after checking the pid really is it.
pub fn stop(paths: &Paths) -> Result<()> {
    let port = paths.probe_port();
    let metadata_path = paths.metadata();
    let metadata = read_metadata(&metadata_path).unwrap_or_default();

    let Some(health) = probe(paths.host(), port, PROBE_TIMEOUT) else {
        if InstanceLock::is_held(&paths.config_dir)? {
            bail!(
                "a daemon holds its lock but does not answer on port {port}; not signalling an unverified process (see `vesapa-galaxy status`)"
            );
        }
        if metadata_path.exists() {
            // No daemon holds the lock, so the file is stale.
            std::fs::remove_file(&metadata_path)
                .with_context(|| format!("failed to remove stale '{}'", metadata_path.display()))?;
        }
        println!("vesapa-galaxy daemon not running (port {port})");
        return Ok(());
    };

    let pid = match (health.pid, metadata.pid) {
        (Some(a), Some(b)) if a != b => bail!(
            "daemon on port {port} reports pid {a} but '{}' says {b}; refusing to guess",
            metadata_path.display()
        ),
        (Some(pid), _) | (None, Some(pid)) => pid,
        (None, None) => bail!("cannot tell the daemon's pid; stop it by hand"),
    };
    if !is_daemon_process(pid) {
        bail!(
            "pid {pid} is not a vesapa-galaxy/orchestrator-daemon process; refusing to signal it"
        );
    }

    let pid_t = libc::pid_t::try_from(pid).context("pid out of range")?;
    // SAFETY: plain syscall on a pid verified above.
    if unsafe { libc::kill(pid_t, libc::SIGTERM) } != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("failed to send SIGTERM to {pid}"));
    }

    let deadline = Instant::now() + STOP_TIMEOUT;
    while process_alive(pid) {
        if Instant::now() >= deadline {
            bail!(
                "sent SIGTERM to {pid} but it is still running after {}s",
                STOP_TIMEOUT.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("vesapa-galaxy daemon stopped (pid {pid})");
    Ok(())
}

/// Shows the daemon log with `tail`.
pub fn logs(paths: &Paths, lines: usize, follow: bool) -> Result<i32> {
    let log = paths.log();
    if !log.exists() {
        bail!(
            "no daemon log at '{}' yet (it is written by daemons started with `vesapa-galaxy` / `vesapa-galaxy start`)",
            log.display()
        );
    }
    let mut tail = Command::new("tail");
    tail.arg("-n").arg(lines.to_string());
    if follow {
        tail.arg("-F");
    }
    let status = tail.arg(&log).status().context("failed to run `tail`")?;
    Ok(status.code().unwrap_or(1))
}

/// True when `pid` runs one of our daemon executables (`vesapa-galaxy` only
/// in `daemon` mode).
pub fn is_daemon_process(pid: u32) -> bool {
    let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) else {
        return false;
    };
    let name = exe_name(&exe);
    if !DAEMON_EXES.contains(&name.as_str()) {
        return false;
    }
    if name == "vesapa-galaxy" {
        let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            return false;
        };
        return cmdline.split(|b| *b == 0).nth(1) == Some(b"daemon".as_slice());
    }
    true
}

/// File name of an executable, without the ` (deleted)` suffix Linux adds
/// after the binary is replaced (e.g. by `cargo install`).
fn exe_name(exe: &Path) -> String {
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    name.strip_suffix(" (deleted)").unwrap_or(&name).to_string()
}

fn process_alive(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        // Field 3 after the `(comm)` is the state; `Z` is a zombie.
        Ok(stat) => stat
            .rsplit_once(") ")
            .is_none_or(|(_, rest)| !rest.starts_with('Z')),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_foreign_process_is_not_our_daemon() {
        let mut sleeper = Command::new("sleep").arg("30").spawn().unwrap();
        assert!(!is_daemon_process(sleeper.id()));
        assert!(process_alive(sleeper.id()));
        sleeper.kill().unwrap();
        sleeper.wait().unwrap();
        assert!(!process_alive(sleeper.id()));
        assert!(!is_daemon_process(u32::MAX));
    }

    #[test]
    fn replaced_binaries_keep_their_name() {
        assert_eq!(
            exe_name(Path::new("/home/u/.cargo/bin/vesapa-galaxy (deleted)")),
            "vesapa-galaxy"
        );
        assert_eq!(
            exe_name(Path::new("/x/orchestrator-daemon")),
            "orchestrator-daemon"
        );
    }
}
