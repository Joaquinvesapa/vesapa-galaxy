//! Daemon endpoint discovery: WebSocket URL and auth token resolution.
//!
//! Mirrors the herdr-app mod lookup order so every frontend finds the same
//! daemon: explicit flag, then `<config_dir>/daemon.json`, then the default
//! loopback URL. The token is read from `<config_dir>/token` unless a token file
//! is given explicitly.

use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use thiserror::Error;
use tokio_tungstenite::tungstenite::http::Uri;

/// Default daemon WebSocket URL (`orchestrator-daemon` default port 4390).
pub const DEFAULT_WS_URL: &str = "ws://127.0.0.1:4390/ws";

/// Name of the discovery file the daemon writes after binding.
pub const DAEMON_METADATA_FILE: &str = "daemon.json";

/// Name of the WebSocket token file inside the config directory.
pub const TOKEN_FILE: &str = "token";

/// User-provided discovery overrides (usually from CLI flags).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveryInput {
    pub url: Option<String>,
    pub token_file: Option<PathBuf>,
    pub config_dir: PathBuf,
}

/// Where the resolved URL came from, shown to the user while connecting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlSource {
    Flag,
    DaemonMetadata,
    Default,
}

/// A resolved daemon endpoint. `Debug` never prints the token.
#[derive(Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub url: String,
    pub url_source: UrlSource,
    pub token: String,
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Endpoint")
            .field("url", &self.url)
            .field("url_source", &self.url_source)
            .field("token", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("token file not found at {path}; start orchestrator-daemon first or pass --token-file")]
    TokenMissing { path: PathBuf },
    #[error("could not read token file {path}: {reason}")]
    TokenUnreadable { path: PathBuf, reason: String },
    #[error("token file {path} is empty")]
    TokenEmpty { path: PathBuf },
    #[error("invalid daemon url '{url}': {reason}")]
    InvalidUrl { url: String, reason: String },
    #[error("HOME is not set; pass --config-dir explicitly")]
    HomeMissing,
}

/// Default config directory: `$HOME/.config/vesapa-galaxy` (same as the daemon).
pub fn default_config_dir() -> Result<PathBuf, ConfigError> {
    let home = std::env::var_os("HOME").ok_or(ConfigError::HomeMissing)?;
    Ok(PathBuf::from(home).join(".config").join("vesapa-galaxy"))
}

/// Resolve the daemon URL and token from flags, metadata file, and defaults.
pub fn resolve(input: &DiscoveryInput) -> Result<Endpoint, ConfigError> {
    let (url, url_source) = match input.url.as_deref() {
        Some(url) => (url.to_string(), UrlSource::Flag),
        None => match read_metadata_url(&input.config_dir) {
            Some(url) => (url, UrlSource::DaemonMetadata),
            None => (DEFAULT_WS_URL.to_string(), UrlSource::Default),
        },
    };
    validate_loopback_ws_url(&url)?;

    let token_path = input
        .token_file
        .clone()
        .unwrap_or_else(|| input.config_dir.join(TOKEN_FILE));
    let token = read_token(&token_path)?;

    Ok(Endpoint {
        url,
        url_source,
        token,
    })
}

/// Reads `url` from `<config_dir>/daemon.json`; a missing or malformed file
/// falls back to the default URL, like the herdr-app mod does.
fn read_metadata_url(config_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(config_dir.join(DAEMON_METADATA_FILE)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    value
        .get("url")
        .and_then(|url| url.as_str())
        .map(str::to_string)
}

fn read_token(path: &Path) -> Result<String, ConfigError> {
    let raw = std::fs::read_to_string(path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => ConfigError::TokenMissing {
            path: path.to_path_buf(),
        },
        _ => ConfigError::TokenUnreadable {
            path: path.to_path_buf(),
            reason: err.to_string(),
        },
    })?;
    let token = raw.trim();
    if token.is_empty() {
        return Err(ConfigError::TokenEmpty {
            path: path.to_path_buf(),
        });
    }
    Ok(token.to_string())
}

/// The token grants full daemon control, so it is only ever sent to a
/// loopback `ws://` endpoint (the daemon itself refuses non-loopback binds).
pub fn validate_loopback_ws_url(url: &str) -> Result<(), ConfigError> {
    let invalid = |reason: &str| ConfigError::InvalidUrl {
        url: url.to_string(),
        reason: reason.to_string(),
    };
    let uri: Uri = url.parse().map_err(|_| invalid("not a valid URL"))?;
    if uri.scheme_str() != Some("ws") {
        return Err(invalid("scheme must be ws://"));
    }
    let host = uri.host().ok_or_else(|| invalid("missing host"))?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let is_loopback = host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !is_loopback {
        return Err(invalid(
            "host must be loopback (127.0.0.1, ::1 or localhost); the token is never sent elsewhere",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn input(dir: &TempDir) -> DiscoveryInput {
        DiscoveryInput {
            url: None,
            token_file: None,
            config_dir: dir.path().to_path_buf(),
        }
    }

    #[test]
    fn uses_default_url_and_trimmed_token_when_no_metadata() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("token"), "abc123\n").unwrap();

        let endpoint = resolve(&input(&dir)).unwrap();

        assert_eq!(endpoint.url, "ws://127.0.0.1:4390/ws");
        assert_eq!(endpoint.url_source, UrlSource::Default);
        assert_eq!(endpoint.token, "abc123");
    }

    #[test]
    fn prefers_daemon_metadata_url_over_default() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("token"), "t").unwrap();
        fs::write(
            dir.path().join("daemon.json"),
            r#"{"url":"ws://127.0.0.1:5555/ws","port":5555,"pid":1}"#,
        )
        .unwrap();

        let endpoint = resolve(&input(&dir)).unwrap();

        assert_eq!(endpoint.url, "ws://127.0.0.1:5555/ws");
        assert_eq!(endpoint.url_source, UrlSource::DaemonMetadata);
    }

    #[test]
    fn flag_url_and_token_file_override_everything() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("token"), "from-config").unwrap();
        fs::write(
            dir.path().join("daemon.json"),
            r#"{"url":"ws://127.0.0.1:5555/ws"}"#,
        )
        .unwrap();
        let other = dir.path().join("other-token");
        fs::write(&other, "  from-flag  ").unwrap();

        let endpoint = resolve(&DiscoveryInput {
            url: Some("ws://localhost:6000/ws".into()),
            token_file: Some(other),
            config_dir: dir.path().to_path_buf(),
        })
        .unwrap();

        assert_eq!(endpoint.url, "ws://localhost:6000/ws");
        assert_eq!(endpoint.url_source, UrlSource::Flag);
        assert_eq!(endpoint.token, "from-flag");
    }

    #[test]
    fn malformed_metadata_falls_back_to_default_url() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("token"), "t").unwrap();
        fs::write(dir.path().join("daemon.json"), "{not json").unwrap();

        let endpoint = resolve(&input(&dir)).unwrap();

        assert_eq!(endpoint.url, DEFAULT_WS_URL);
        assert_eq!(endpoint.url_source, UrlSource::Default);
    }

    #[test]
    fn missing_token_is_a_clear_error() {
        let dir = TempDir::new().unwrap();

        let err = resolve(&input(&dir)).unwrap_err();

        assert_eq!(
            err,
            ConfigError::TokenMissing {
                path: dir.path().join("token")
            }
        );
        assert!(err.to_string().contains("start orchestrator-daemon first"));
    }

    #[test]
    fn blank_token_is_rejected() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("token"), " \n").unwrap();

        assert!(matches!(
            resolve(&input(&dir)),
            Err(ConfigError::TokenEmpty { .. })
        ));
    }

    #[test]
    fn refuses_non_loopback_or_non_ws_urls_before_reading_token() {
        let dir = TempDir::new().unwrap();
        for url in [
            "ws://example.com:4390/ws",
            "ws://192.168.1.10:4390/ws",
            "wss://127.0.0.1:4390/ws",
            "http://127.0.0.1:4390/ws",
            "not a url",
        ] {
            let err = resolve(&DiscoveryInput {
                url: Some(url.into()),
                ..input(&dir)
            })
            .unwrap_err();
            assert!(
                matches!(err, ConfigError::InvalidUrl { .. }),
                "{url} should be rejected, got {err:?}"
            );
        }
    }

    #[test]
    fn accepts_ipv6_loopback() {
        assert!(validate_loopback_ws_url("ws://[::1]:4390/ws").is_ok());
    }

    #[test]
    fn debug_output_redacts_token() {
        let endpoint = Endpoint {
            url: DEFAULT_WS_URL.into(),
            url_source: UrlSource::Default,
            token: "super-secret".into(),
        };
        let printed = format!("{endpoint:?}");
        assert!(!printed.contains("super-secret"));
        assert!(printed.contains("<redacted>"));
    }
}
