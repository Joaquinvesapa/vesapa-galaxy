//! Directories and port shared by every `vesapa-galaxy` subcommand.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use clap::Args;
use orchestrator_daemon::DaemonArgs;
use orchestrator_daemon::run::{DAEMON_METADATA_FILE, DEFAULT_HOST, DEFAULT_PORT};

/// Log file name inside the state directory.
pub const LOG_FILE: &str = "daemon.log";
/// Lock serializing launchers while they check and spawn the daemon.
pub const LAUNCH_LOCK_FILE: &str = "launch.lock";

#[derive(Debug, Clone, Default, Args)]
pub struct Common {
    /// Config directory holding token, daemon.json and locks
    /// (default: ~/.config/vesapa-galaxy).
    #[arg(long, global = true)]
    pub config_dir: Option<PathBuf>,

    /// Daemon data directory (default: ~/.local/share/vesapa-galaxy).
    #[arg(long, global = true)]
    pub data_dir: Option<PathBuf>,

    /// Directory for daemon.log (default: ~/.local/state/vesapa-galaxy).
    #[arg(long, global = true)]
    pub state_dir: Option<PathBuf>,

    /// Daemon port (default: the port in daemon.json, else 4390).
    #[arg(long, global = true)]
    pub port: Option<u16>,

    /// Pi RPC runtime binary passed to a daemon started from here.
    #[arg(long, global = true)]
    pub runtime_bin: Option<String>,
}

/// Fully resolved locations.
#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: Option<PathBuf>,
    pub state_dir: PathBuf,
    pub port: Option<u16>,
    pub runtime_bin: Option<String>,
}

impl Paths {
    pub fn resolve(common: &Common) -> Result<Self> {
        let config_dir = match &common.config_dir {
            Some(dir) => dir.clone(),
            None => orchestrator_daemon::run::default_config_dir()?,
        };
        let state_dir = match &common.state_dir {
            Some(dir) => dir.clone(),
            None => home()?.join(".local").join("state").join("vesapa-galaxy"),
        };
        Ok(Self {
            config_dir,
            data_dir: common.data_dir.clone(),
            state_dir,
            port: common.port,
            runtime_bin: common.runtime_bin.clone(),
        })
    }

    pub fn host(&self) -> IpAddr {
        DEFAULT_HOST
    }

    pub fn metadata(&self) -> PathBuf {
        self.config_dir.join(DAEMON_METADATA_FILE)
    }

    pub fn log(&self) -> PathBuf {
        self.state_dir.join(LOG_FILE)
    }

    /// Port to probe: explicit flag, then daemon.json, then 4390.
    pub fn probe_port(&self) -> u16 {
        self.port
            .or_else(|| read_metadata(&self.metadata()).and_then(|m| m.port))
            .unwrap_or(DEFAULT_PORT)
    }

    /// Port a daemon started from here binds: explicit flag, else 4390.
    pub fn spawn_port(&self) -> u16 {
        self.port.unwrap_or(DEFAULT_PORT)
    }

    pub fn daemon_args(&self) -> DaemonArgs {
        DaemonArgs {
            host: self.host(),
            port: self.spawn_port(),
            config_dir: Some(self.config_dir.clone()),
            data_dir: self.data_dir.clone(),
            runtime_bin: self.runtime_bin.clone(),
        }
    }
}

/// Contents of `daemon.json`; every field is optional (older daemons).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Metadata {
    pub url: Option<String>,
    pub port: Option<u16>,
    pub pid: Option<u32>,
}

pub fn read_metadata(path: &Path) -> Option<Metadata> {
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some(Metadata {
        url: value
            .get("url")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        port: value
            .get("port")
            .and_then(serde_json::Value::as_u64)
            .and_then(|p| u16::try_from(p).ok()),
        pid: value
            .get("pid")
            .and_then(serde_json::Value::as_u64)
            .and_then(|p| u32::try_from(p).ok()),
    })
}

pub fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| anyhow!("HOME environment variable is not set"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(dir: &Path, port: Option<u16>) -> Paths {
        Paths::resolve(&Common {
            config_dir: Some(dir.to_path_buf()),
            state_dir: Some(dir.join("state")),
            port,
            ..Common::default()
        })
        .unwrap()
    }

    #[test]
    fn probe_port_prefers_flag_then_metadata_then_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(paths(dir.path(), None).probe_port(), DEFAULT_PORT);
        std::fs::write(
            dir.path().join(DAEMON_METADATA_FILE),
            r#"{"url":"ws://127.0.0.1:5000/ws","port":5000,"pid":12}"#,
        )
        .unwrap();
        assert_eq!(paths(dir.path(), None).probe_port(), 5000);
        assert_eq!(paths(dir.path(), None).spawn_port(), DEFAULT_PORT);
        assert_eq!(paths(dir.path(), Some(6000)).probe_port(), 6000);
        assert_eq!(
            read_metadata(&dir.path().join(DAEMON_METADATA_FILE))
                .unwrap()
                .pid,
            Some(12)
        );
    }

    #[test]
    fn malformed_metadata_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(DAEMON_METADATA_FILE), "{nope").unwrap();
        assert_eq!(paths(dir.path(), None).probe_port(), DEFAULT_PORT);
    }
}
