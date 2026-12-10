//! Executable entry point for `orchestrator-daemon`.

use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::Parser;
use orchestrator_core::manager::{OrchestratorConfig, OrchestratorManager};
use orchestrator_core::profiles::ProfileRegistry;
use orchestrator_core::rotation::RotationLimits;
use orchestrator_core::runtime::{AgentRuntime, McpServerConfig, PiRpcRuntime};
use orchestrator_core::store::StateStore;
use orchestrator_daemon::auth::{generate_random_token, load_or_create_token};
use orchestrator_daemon::server::{
    CENTRAL_SYSTEM_PROMPT, DaemonState, build_router, seed_central_auth, seed_worker_auth,
};
use serde_json::json;
use tokio::net::TcpListener;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

const DEFAULT_HOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const DEFAULT_PORT: u16 = 4390;

#[derive(Debug, Parser)]
#[command(
    name = "orchestrator-daemon",
    about = "Local orchestration daemon exposing a token-authenticated WebSocket gateway and local MCP server"
)]
struct Cli {
    /// Loopback address to bind (non-loopback addresses are refused).
    #[arg(long, default_value_t = DEFAULT_HOST)]
    host: IpAddr,

    /// TCP port to listen on.
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,

    /// Configuration directory (default: ~/.config/vesapa-galaxy).
    #[arg(long)]
    config_dir: Option<PathBuf>,

    /// Persistent data directory (default: ~/.local/share/vesapa-galaxy).
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Optional override for the Pi RPC runtime binary (default: gentle-shell).
    #[arg(long)]
    runtime_bin: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("orchestrator_daemon=info,orchestrator_core=info")),
        )
        .init();

    let cli = Cli::parse();
    validate_loopback_host(cli.host)?;

    let config_dir = match cli.config_dir {
        Some(dir) => dir,
        None => default_config_dir()?,
    };
    let data_dir = match cli.data_dir {
        Some(dir) => dir,
        None => default_data_dir()?,
    };

    fs::create_dir_all(&config_dir).with_context(|| {
        format!("failed to create config directory '{}'", config_dir.display())
    })?;
    fs::create_dir_all(&data_dir)
        .with_context(|| format!("failed to create data directory '{}'", data_dir.display()))?;

    let token_path = config_dir.join("token");
    let ws_token = load_or_create_token(&token_path)?;
    let mcp_token = generate_random_token();

    let store = StateStore::open(data_dir.join("state.db"))?;
    let profiles = ProfileRegistry::load_from_dir(config_dir.join("profiles"))
        .context("failed to load worker profiles")?;

    let mut pi_runtime = PiRpcRuntime::new();
    if let Some(bin) = cli.runtime_bin.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        pi_runtime = pi_runtime.with_default_binary(bin);
    }

    let mut runtimes: HashMap<String, Arc<dyn AgentRuntime>> = HashMap::new();
    runtimes.insert(pi_runtime.id().to_string(), Arc::new(pi_runtime));

    let bind_addr = SocketAddr::new(cli.host, cli.port);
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
            central_mcp_servers: vec![McpServerConfig::http_bearer(
                "vesapa-orchestrator",
                mcp_url,
                &mcp_token,
            )
            .with_exposure("direct")],
            rotation_limits: RotationLimits::default(),
        },
    )?;

    write_daemon_metadata(&config_dir.join("daemon.json"), &ws_url, bound_port)?;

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
        ws_url = %ws_url,
        config_dir = %config_dir.display(),
        data_dir = %data_dir.display(),
        "orchestrator-daemon listening"
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("orchestrator-daemon HTTP server exited with error")?;

    info!("shutting down orchestrator manager");
    manager.shutdown().await;
    Ok(())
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

fn default_config_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join(".config").join("vesapa-galaxy"))
}

fn default_data_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join(".local").join("share").join("vesapa-galaxy"))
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

fn write_daemon_metadata(path: &Path, ws_url: &str, port: u16) -> Result<()> {
    let payload = json!({
        "url": ws_url,
        "port": port,
        "pid": std::process::id(),
    });
    let bytes = serde_json::to_vec_pretty(&payload)?;
    fs::write(path, bytes)
        .with_context(|| format!("failed to write daemon metadata '{}'", path.display()))?;
    Ok(())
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
}
