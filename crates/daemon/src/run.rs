//! Daemon entry point shared by `orchestrator-daemon` and `vesapa-galaxy daemon`.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::Args;
use orchestrator_core::manager::{OrchestratorConfig, OrchestratorManager};
use orchestrator_core::profiles::ProfileRegistry;
use orchestrator_core::rotation::RotationLimits;
use orchestrator_core::runtime::{AgentRuntime, McpServerConfig, PiRpcRuntime};
use orchestrator_core::store::StateStore;
use serde_json::json;
use tokio::net::TcpListener;
use tracing::{info, warn};
use uuid::Uuid;

use crate::auth::{
    enforce_dir_permissions, generate_random_token, load_or_create_token, reject_symlink,
    write_secret_file,
};
use crate::server::{
    CENTRAL_SYSTEM_PROMPT, DaemonState, build_router, seed_central_auth, seed_worker_auth,
};

pub const DEFAULT_HOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
pub const DEFAULT_PORT: u16 = 4390;

/// Discovery file the daemon writes after binding (`{url, port, pid}`).
pub const DAEMON_METADATA_FILE: &str = "daemon.json";
/// Lock held by the running daemon for its whole lifetime (single instance).
pub const DAEMON_LOCK_FILE: &str = "daemon.lock";

/// Daemon options, shared by every binary that can run the daemon.
#[derive(Debug, Clone, Args)]
pub struct DaemonArgs {
    /// Loopback address to bind (non-loopback addresses are refused).
    #[arg(long, default_value_t = DEFAULT_HOST)]
    pub host: IpAddr,

    /// TCP port to listen on.
    #[arg(long, default_value_t = DEFAULT_PORT)]
    pub port: u16,

    /// Configuration directory (default: ~/.config/vesapa-galaxy).
    #[arg(long)]
    pub config_dir: Option<PathBuf>,

    /// Persistent data directory (default: ~/.local/share/vesapa-galaxy).
    #[arg(long)]
    pub data_dir: Option<PathBuf>,

    /// Optional override for the Pi RPC runtime binary (default: gentle-shell).
    #[arg(long)]
    pub runtime_bin: Option<String>,
}

impl Default for DaemonArgs {
    fn default() -> Self {
        Self {
            host: DEFAULT_HOST,
            port: DEFAULT_PORT,
            config_dir: None,
            data_dir: None,
            runtime_bin: None,
        }
    }
}

/// Exclusive `flock` on `<config_dir>/daemon.lock`, released when dropped
/// (or when the process dies, so a crash never leaves a stale lock).
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    /// Takes the lock without waiting; fails if another daemon holds it.
    pub fn acquire(config_dir: &Path) -> Result<Self> {
        let path = config_dir.join(DAEMON_LOCK_FILE);
        let file = open_lock_file(&path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => bail!(
                "another orchestrator daemon is already running for '{}' (lock '{}' is held)",
                config_dir.display(),
                path.display()
            ),
            Err(TryLockError::Error(err)) => {
                Err(err).with_context(|| format!("failed to lock '{}'", path.display()))
            }
        }
    }

    /// True when some process currently holds the daemon lock.
    pub fn is_held(config_dir: &Path) -> Result<bool> {
        let path = config_dir.join(DAEMON_LOCK_FILE);
        if !path.exists() {
            return Ok(false);
        }
        let file = open_lock_file(&path)?;
        match file.try_lock() {
            Ok(()) => Ok(false),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(err)) => {
                Err(err).with_context(|| format!("failed to probe '{}'", path.display()))
            }
        }
    }
}

/// Opens (creating `0600` if needed) a lock file, refusing symlinks.
pub fn open_lock_file(path: &Path) -> Result<File> {
    reject_symlink(path)?;
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
        .with_context(|| format!("failed to open lock file '{}'", path.display()))
}

/// Creates `dir` (and parents) and enforces `0700` on it.
pub fn ensure_private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)
        .with_context(|| format!("failed to create directory '{}'", dir.display()))?;
    enforce_dir_permissions(dir)
}

/// Writes `daemon.json` atomically (temp file + rename) with `0600`.
pub fn write_daemon_metadata(path: &Path, ws_url: &str, port: u16, pid: u32) -> Result<()> {
    let payload = json!({ "url": ws_url, "port": port, "pid": pid });
    let bytes = serde_json::to_vec_pretty(&payload)?;
    write_secret_file(path, &bytes)
        .with_context(|| format!("failed to write daemon metadata '{}'", path.display()))
}

/// Removes `daemon.json` only if it still describes process `pid`.
pub fn remove_daemon_metadata(path: &Path, pid: u32) -> Result<bool> {
    let Ok(bytes) = fs::read(path) else {
        return Ok(false);
    };
    let owned = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| v.get("pid").and_then(serde_json::Value::as_u64))
        == Some(u64::from(pid));
    if owned {
        fs::remove_file(path)
            .with_context(|| format!("failed to remove daemon metadata '{}'", path.display()))?;
    }
    Ok(owned)
}

/// Runs the daemon until SIGINT/SIGTERM. Tracing is configured by the caller.
pub async fn run(args: DaemonArgs) -> Result<()> {
    validate_loopback_host(args.host)?;

    let config_dir = match args.config_dir {
        Some(dir) => dir,
        None => default_config_dir()?,
    };
    let data_dir = match args.data_dir {
        Some(dir) => dir,
        None => default_data_dir()?,
    };

    ensure_private_dir(&config_dir)?;
    ensure_private_dir(&data_dir)?;

    // Single instance per config dir: held until this function returns.
    let _lock = InstanceLock::acquire(&config_dir)?;

    let token_path = config_dir.join("token");
    let ws_token = load_or_create_token(&token_path)?;
    let mcp_token = generate_random_token();

    let store = StateStore::open(data_dir.join("state.db"))?;
    let profiles = ProfileRegistry::load_from_dir(config_dir.join("profiles"))
        .context("failed to load worker profiles")?;

    let mut pi_runtime = PiRpcRuntime::new();
    if let Some(bin) = args
        .runtime_bin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        pi_runtime = pi_runtime.with_default_binary(bin);
    }

    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert(pi_runtime.id().to_string(), Arc::new(pi_runtime));

    let bind_addr = SocketAddr::new(args.host, args.port);
    let listener = TcpListener::bind(bind_addr)
        .await
        .with_context(|| format!("failed to bind orchestrator-daemon to {bind_addr}"))?;
    let local_addr = listener.local_addr()?;
    let bound_port = local_addr.port();
    let url_host = format_url_host(local_addr.ip());

    let mcp_url = format!("http://{url_host}:{bound_port}/mcp");
    let ws_url = format!("ws://{url_host}:{bound_port}/ws");

    let central_home = data_dir.join("central").join("home");
    if let Err(err) = seed_central_auth(&central_home) {
        warn!(error = %err, "failed to seed central auth from ~/.gentle-shell/agent");
    }
    let worker_home = data_dir.join("workers").join("home");
    if let Err(err) = seed_worker_auth(&worker_home) {
        warn!(error = %err, "failed to seed worker home from ~/.gentle-shell/agent");
    }

    let central_workspace = default_central_workspace(&data_dir);
    fs::create_dir_all(&central_workspace).with_context(|| {
        format!(
            "failed to create central workspace directory '{}'",
            central_workspace.display()
        )
    })?;

    let manager = OrchestratorManager::new(
        store,
        profiles,
        runtimes,
        OrchestratorConfig {
            data_dir: data_dir.clone(),
            default_runtime: "gentle-shell".to_string(),
            central_cwd: Some(central_workspace),
            central_system_prompt: CENTRAL_SYSTEM_PROMPT.to_string(),
            central_mcp_servers: vec![
                McpServerConfig::http_bearer("vesapa-orchestrator", mcp_url, &mcp_token)
                    .with_exposure("direct"),
            ],
            rotation_limits: RotationLimits::default(),
        },
    )?;

    let pid = std::process::id();
    let metadata_path = config_dir.join(DAEMON_METADATA_FILE);
    write_daemon_metadata(&metadata_path, &ws_url, bound_port, pid)?;

    let daemon_id = Uuid::new_v4().to_string();
    let state = Arc::new(DaemonState {
        daemon_id: daemon_id.clone(),
        ws_token,
        mcp_token,
        manager: Arc::clone(&manager),
    });

    let app = build_router(state);
    info!(
        daemon_id = %daemon_id,
        pid,
        ws_url = %ws_url,
        config_dir = %config_dir.display(),
        data_dir = %data_dir.display(),
        "orchestrator-daemon listening"
    );

    let served = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("orchestrator-daemon HTTP server exited with error");

    info!("shutting down orchestrator manager");
    manager.shutdown().await;
    if let Err(err) = remove_daemon_metadata(&metadata_path, pid) {
        warn!(error = %err, "failed to remove daemon metadata");
    }
    served
}

/// Default `tracing` setup for daemon binaries (`RUST_LOG` overrides it).
pub fn init_tracing() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                tracing_subscriber::EnvFilter::new(
                    "orchestrator_daemon=info,orchestrator_core=info",
                )
            }),
        )
        .init();
}

fn validate_loopback_host(host: IpAddr) -> Result<()> {
    if !host.is_loopback() {
        bail!(
            "refusing to bind to non-loopback address '{host}'; orchestrator-daemon only accepts loopback addresses (e.g. 127.0.0.1 or ::1)"
        );
    }
    Ok(())
}

fn format_url_host(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

pub fn default_config_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join(".config").join("vesapa-galaxy"))
}

pub fn default_data_dir() -> Result<PathBuf> {
    Ok(home_dir()?
        .join(".local")
        .join("share")
        .join("vesapa-galaxy"))
}

fn default_central_workspace(data_dir: &Path) -> PathBuf {
    data_dir.join("central").join("vesapa-central")
}

fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| anyhow::anyhow!("HOME environment variable is not set"))
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            warn!(error = %err, "failed to install Ctrl+C signal handler");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(err) => {
                warn!(error = %err, "failed to install SIGTERM signal handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn rejects_non_loopback_hosts() {
        assert!(validate_loopback_host(IpAddr::V4(Ipv4Addr::LOCALHOST)).is_ok());
        assert!(validate_loopback_host(IpAddr::V6(Ipv6Addr::LOCALHOST)).is_ok());
        assert!(validate_loopback_host(IpAddr::V4(Ipv4Addr::UNSPECIFIED)).is_err());
        assert!(validate_loopback_host(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))).is_err());
        assert!(validate_loopback_host(IpAddr::V6(Ipv6Addr::UNSPECIFIED)).is_err());
    }

    #[test]
    fn default_central_workspace_lives_under_data_dir() {
        let data_dir = Path::new("/tmp/vesapa-galaxy-test-data");
        assert_eq!(
            default_central_workspace(data_dir),
            PathBuf::from("/tmp/vesapa-galaxy-test-data/central/vesapa-central")
        );
    }

    #[test]
    fn instance_lock_is_exclusive_and_released_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!InstanceLock::is_held(dir.path()).unwrap());
        let first = InstanceLock::acquire(dir.path()).unwrap();
        assert!(InstanceLock::is_held(dir.path()).unwrap());
        let err = InstanceLock::acquire(dir.path()).unwrap_err();
        assert!(err.to_string().contains("already running"), "{err}");
        drop(first);
        assert!(!InstanceLock::is_held(dir.path()).unwrap());
        InstanceLock::acquire(dir.path()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_files_and_dirs_get_owner_only_modes() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("cfg");
        ensure_private_dir(&dir).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        let _lock = InstanceLock::acquire(&dir).unwrap();
        assert_eq!(mode(&dir.join(DAEMON_LOCK_FILE)), 0o600);
        let meta = dir.join(DAEMON_METADATA_FILE);
        write_daemon_metadata(&meta, "ws://127.0.0.1:1/ws", 1, 42).unwrap();
        assert_eq!(mode(&meta), 0o600);
    }

    #[test]
    fn metadata_is_replaced_atomically_and_removed_only_by_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let meta = dir.path().join(DAEMON_METADATA_FILE);
        write_daemon_metadata(&meta, "ws://127.0.0.1:1/ws", 1, 7).unwrap();
        write_daemon_metadata(&meta, "ws://127.0.0.1:2/ws", 2, 8).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&meta).unwrap()).unwrap();
        assert_eq!(value["port"], 2);
        assert_eq!(value["pid"], 8);
        // Only the metadata file is left: no temp files behind.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(!remove_daemon_metadata(&meta, 7).unwrap());
        assert!(meta.exists());
        assert!(remove_daemon_metadata(&meta, 8).unwrap());
        assert!(!meta.exists());
        assert!(!remove_daemon_metadata(&meta, 8).unwrap());
    }

    #[tokio::test]
    async fn run_refuses_to_start_while_another_daemon_holds_the_lock() {
        let root = tempfile::tempdir().unwrap();
        let config_dir = root.path().join("cfg");
        ensure_private_dir(&config_dir).unwrap();
        let _held = InstanceLock::acquire(&config_dir).unwrap();
        let err = run(DaemonArgs {
            port: 0,
            config_dir: Some(config_dir.clone()),
            data_dir: Some(root.path().join("data")),
            ..DaemonArgs::default()
        })
        .await
        .unwrap_err();
        assert!(err.to_string().contains("already running"), "{err}");
        assert!(!config_dir.join(DAEMON_METADATA_FILE).exists());
    }
}
