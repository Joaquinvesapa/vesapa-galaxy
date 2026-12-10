//! Makes sure a daemon is answering, starting one in the background if not.

use std::fs::OpenOptions;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use orchestrator_daemon::run::{
    DAEMON_LOCK_FILE, InstanceLock, ensure_private_dir, open_lock_file,
};

use crate::health::{Health, probe};
use crate::paths::{LAUNCH_LOCK_FILE, Paths};

/// First probe: a running daemon answers well within this.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(300);
/// How often a freshly spawned daemon is polled.
pub const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// How long a freshly spawned daemon has to answer `/health`.
pub const START_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether `ensure_daemon` found a daemon or started one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ensured {
    AlreadyRunning(Health),
    Started(Health),
}

impl Ensured {
    pub fn health(&self) -> &Health {
        match self {
            Self::AlreadyRunning(h) | Self::Started(h) => h,
        }
    }
}

/// Probes `/health`; when nothing answers, spawns `vesapa-galaxy daemon`
/// detached and waits for it. Launchers are serialized by
/// `<config_dir>/launch.lock`, so parallel calls start one daemon at most.
pub fn ensure_daemon(paths: &Paths) -> Result<Ensured> {
    ensure_private_dir(&paths.config_dir)?;
    let lock_path = paths.config_dir.join(LAUNCH_LOCK_FILE);
    let lock = open_lock_file(&lock_path)?;
    lock.lock()
        .with_context(|| format!("failed to lock '{}'", lock_path.display()))?;

    let result = ensure_locked(paths);
    drop(lock);
    result
}

fn ensure_locked(paths: &Paths) -> Result<Ensured> {
    let host = paths.host();
    if let Some(health) = probe(host, paths.probe_port(), PROBE_TIMEOUT) {
        return Ok(Ensured::AlreadyRunning(health));
    }

    // A daemon that holds its lock but does not answer yet (still starting,
    // or started by hand): wait for it instead of starting a second one.
    if InstanceLock::is_held(&paths.config_dir)? {
        if let Some(health) = wait_healthy(paths, paths.probe_port(), || Ok(None))? {
            return Ok(Ensured::AlreadyRunning(health));
        }
        bail!(
            "a daemon holds '{}' but does not answer on port {}; check it with `vesapa-galaxy status` or its log '{}'",
            paths.config_dir.join(DAEMON_LOCK_FILE).display(),
            paths.probe_port(),
            paths.log().display()
        );
    }

    let mut child = spawn_detached(paths)?;
    let health = wait_healthy(paths, paths.spawn_port(), || {
        Ok(child
            .try_wait()
            .context("failed to poll the daemon process")?
            .map(|status| status.to_string()))
    })?;
    match health {
        Some(health) => Ok(Ensured::Started(health)),
        None => bail!(
            "the daemon did not answer on 127.0.0.1:{} within {}s; see '{}'",
            paths.spawn_port(),
            START_TIMEOUT.as_secs(),
            paths.log().display()
        ),
    }
}

/// Polls every 100 ms up to 5 s. `exited` reports an early child exit.
fn wait_healthy(
    paths: &Paths,
    port: u16,
    mut exited: impl FnMut() -> Result<Option<String>>,
) -> Result<Option<Health>> {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Some(health) = probe(paths.host(), port, POLL_INTERVAL) {
            return Ok(Some(health));
        }
        if let Some(status) = exited()? {
            bail!(
                "the daemon exited during startup ({status}); see '{}'",
                paths.log().display()
            );
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        sleep(POLL_INTERVAL);
    }
}

/// `vesapa-galaxy daemon ...` in its own session, stdin closed, output
/// appended to `<state_dir>/daemon.log`. It outlives this process.
fn spawn_detached(paths: &Paths) -> Result<std::process::Child> {
    ensure_private_dir(&paths.state_dir)?;
    let log_path = paths.log();
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let log = opts
        .open(&log_path)
        .with_context(|| format!("failed to open daemon log '{}'", log_path.display()))?;
    let log_err = log.try_clone()?;

    let exe = std::env::current_exe().context("failed to locate the vesapa-galaxy binary")?;
    let mut command = Command::new(exe);
    command
        .arg("daemon")
        .arg("--config-dir")
        .arg(&paths.config_dir)
        .arg("--state-dir")
        .arg(&paths.state_dir)
        .arg("--port")
        .arg(paths.spawn_port().to_string());
    if let Some(dir) = &paths.data_dir {
        command.arg("--data-dir").arg(dir);
    }
    if let Some(bin) = &paths.runtime_bin {
        command.arg("--runtime-bin").arg(bin);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    command
        .spawn()
        .with_context(|| format!("failed to start the daemon; see '{}'", log_path.display()))
}
