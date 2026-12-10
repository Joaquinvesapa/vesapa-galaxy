//! Authentication tokens, constant-time comparison, and loopback Origin validation.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use rand::RngCore;

/// Generates a cryptographically random 256-bit token encoded as 64 lowercase hex characters.
pub fn generate_random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Loads an existing trimmed non-empty token from `path` or creates a new 256-bit random token.
///
/// On Unix platforms, parent directories are ensured with `0700` permissions and the token file
/// is created and enforced with `0600` permissions.
pub fn load_or_create_token(path: &Path) -> Result<String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).with_context(|| {
            format!("failed to create token parent directory '{}'", parent.display())
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).with_context(|| {
                format!(
                    "failed to set 0700 permissions on token directory '{}'",
                    parent.display()
                )
            })?;
        }
    }

    if path.exists() {
        let existing = fs::read_to_string(path)
            .with_context(|| format!("failed to read token file '{}'", path.display()))?;
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            enforce_token_file_permissions(path)?;
            return Ok(trimmed.to_string());
        }
    }

    let token = generate_random_token();
    write_secret_file(path, format!("{token}\n").as_bytes())?;
    enforce_token_file_permissions(path)?;
    Ok(token)
}

pub(crate) fn write_secret_file(path: &Path, contents: &[u8]) -> Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut file = opts
        .open(path)
        .with_context(|| format!("failed to open secret file '{}' for writing", path.display()))?;
    file.write_all(contents)
        .with_context(|| format!("failed to write secret file '{}'", path.display()))?;
    file.flush()
        .with_context(|| format!("failed to flush secret file '{}'", path.display()))?;
    Ok(())
}

pub(crate) fn enforce_token_file_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).with_context(|| {
            format!("failed to set 0600 permissions on '{}'", path.display())
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Compares two byte slices in constant time with respect to their contents.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Validates an HTTP `Origin` header for the loopback WebSocket endpoint.
///
/// Allows `None` (native / non-browser clients) or strictly loopback `http://` / `https://`
/// origins (`127.0.0.1`, `localhost`, `[::1]`) with an optional numeric `:port` and no path,
/// query, fragment, or userinfo components.
pub fn is_allowed_origin(origin: Option<&str>) -> bool {
    let Some(raw) = origin else {
        return true;
    };

    if raw.is_empty() || raw.bytes().any(|b| b.is_ascii_whitespace()) {
        return false;
    }

    let authority = if let Some(rest) = strip_prefix_ignore_ascii_case(raw, "http://") {
        rest
    } else if let Some(rest) = strip_prefix_ignore_ascii_case(raw, "https://") {
        rest
    } else {
        return false;
    };

    if authority.is_empty()
        || authority.contains('/')
        || authority.contains('?')
        || authority.contains('#')
        || authority.contains('@')
        || authority.contains('\\')
    {
        return false;
    }

    if let Some(ipv6_rest) = authority.strip_prefix('[') {
        let Some((host_inner, after_bracket)) = ipv6_rest.split_once(']') else {
            return false;
        };
        if host_inner != "::1" {
            return false;
        }
        return is_valid_optional_port(after_bracket);
    }

    let (host, port_part) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };

    let host_is_loopback =
        host.eq_ignore_ascii_case("127.0.0.1") || host.eq_ignore_ascii_case("localhost");
    if !host_is_loopback {
        return false;
    }

    match port_part {
        None => true,
        Some(port) => is_valid_port_digits(port),
    }
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() || !s.is_char_boundary(prefix.len()) {
        return None;
    }
    let (head, tail) = s.split_at(prefix.len());
    if head.eq_ignore_ascii_case(prefix) {
        Some(tail)
    } else {
        None
    }
}

fn is_valid_optional_port(rest: &str) -> bool {
    if rest.is_empty() {
        return true;
    }
    match rest.strip_prefix(':') {
        Some(port) => is_valid_port_digits(port),
        None => false,
    }
}

fn is_valid_port_digits(port: &str) -> bool {
    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_validation_handles_loopback_and_attack_vectors() {
        assert!(is_allowed_origin(None));
        assert!(is_allowed_origin(Some("http://127.0.0.1")));
        assert!(is_allowed_origin(Some("https://127.0.0.1:4390")));
        assert!(is_allowed_origin(Some("http://localhost")));
        assert!(is_allowed_origin(Some("https://LOCALHOST:8080")));
        assert!(is_allowed_origin(Some("http://[::1]")));
        assert!(is_allowed_origin(Some("https://[::1]:4390")));

        assert!(!is_allowed_origin(Some("")));
        assert!(!is_allowed_origin(Some("null")));
        assert!(!is_allowed_origin(Some("file://localhost")));
        assert!(!is_allowed_origin(Some("ws://127.0.0.1:4390")));
        assert!(!is_allowed_origin(Some("http://127.0.0.1@evil.example")));
        assert!(!is_allowed_origin(Some("http://localhost:80@evil.example")));
        assert!(!is_allowed_origin(Some("http://localhost/path")));
        assert!(!is_allowed_origin(Some("http://localhost?a=1")));
        assert!(!is_allowed_origin(Some("http://localhost#frag")));
        assert!(!is_allowed_origin(Some("http://localhost:99999")));
        assert!(!is_allowed_origin(Some("http://localhost:")));
        assert!(!is_allowed_origin(Some("http://[::1]evil.example")));
        assert!(!is_allowed_origin(Some("http://[::2]:4390")));
        assert!(!is_allowed_origin(Some(" http://127.0.0.1:4390")));
    }

    #[test]
    fn random_token_is_64_lowercase_hex_chars_and_unique() {
        let a = generate_random_token();
        let b = generate_random_token();
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(a, b);
    }
}
