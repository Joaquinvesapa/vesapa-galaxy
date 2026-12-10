//! Authentication tokens, constant-time comparison, and loopback Origin validation.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail};
use rand::RngCore;
use uuid::Uuid;

/// Generates a cryptographically random 256-bit token encoded as 64 lowercase hex characters.
pub fn generate_random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Loads an existing trimmed non-empty token from `path` or creates a new 256-bit random token.
///
/// On Unix platforms, parent directories are ensured with `0700` permissions and the token file
/// is created and enforced with `0600` permissions. Symlinks at `path` or its parent are rejected.
pub fn load_or_create_token(path: &Path) -> Result<String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        reject_symlink(parent)?;
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create token parent directory '{}'",
                parent.display()
            )
        })?;
        enforce_dir_permissions(parent)?;
    }

    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to follow symlink at token file '{}'",
                    path.display()
                );
            }
            if !meta.file_type().is_file() {
                bail!(
                    "refusing to use non-regular file as token file '{}'",
                    path.display()
                );
            }
            let existing = fs::read_to_string(path)
                .with_context(|| format!("failed to read token file '{}'", path.display()))?;
            let trimmed = existing.trim();
            if !trimmed.is_empty() {
                enforce_token_file_permissions(path)?;
                return Ok(trimmed.to_string());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| {
                format!("failed to inspect token file metadata '{}'", path.display())
            });
        }
    }

    let token = generate_random_token();
    write_secret_file(path, format!("{token}\n").as_bytes())?;
    enforce_token_file_permissions(path)?;
    Ok(token)
}

pub(crate) fn reject_symlink(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!("refusing to follow symlink at '{}'", path.display());
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => {
            Err(err).with_context(|| format!("failed to inspect metadata for '{}'", path.display()))
        }
    }
}

pub(crate) fn enforce_dir_permissions(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("failed to inspect directory metadata '{}'", path.display()))?;
    if meta.file_type().is_symlink() {
        bail!(
            "refusing to follow symlink at directory '{}'",
            path.display()
        );
    }
    if !meta.file_type().is_dir() {
        bail!("expected directory at '{}'", path.display());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).with_context(|| {
            format!(
                "failed to set 0700 permissions on directory '{}'",
                path.display()
            )
        })?;
    }
    Ok(())
}

pub(crate) fn write_secret_file(path: &Path, contents: &[u8]) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to follow symlink at secret file '{}'",
                    path.display()
                );
            }
            if !meta.file_type().is_file() {
                bail!(
                    "refusing to overwrite non-regular file '{}'",
                    path.display()
                );
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect secret file metadata '{}'",
                    path.display()
                )
            });
        }
    }

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("secret");
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", Uuid::new_v4()));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let write_res = (|| -> Result<()> {
        let mut file = opts.open(&tmp_path).with_context(|| {
            format!(
                "failed to create temporary secret file '{}'",
                tmp_path.display()
            )
        })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .with_context(|| {
                    format!(
                        "failed to set 0600 permissions on temporary secret file '{}'",
                        tmp_path.display()
                    )
                })?;
        }

        file.write_all(contents)
            .with_context(|| format!("failed to write secret file '{}'", tmp_path.display()))?;
        file.flush()
            .with_context(|| format!("failed to flush secret file '{}'", tmp_path.display()))?;
        drop(file);

        reject_symlink(path)?;
        fs::rename(&tmp_path, path).with_context(|| {
            format!(
                "failed to atomically replace secret file '{}'",
                path.display()
            )
        })?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

pub(crate) fn enforce_token_file_permissions(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path).with_context(|| {
        format!(
            "failed to inspect secret file metadata '{}'",
            path.display()
        )
    })?;
    if meta.file_type().is_symlink() {
        bail!(
            "refusing to change permissions on symlink '{}'",
            path.display()
        );
    }
    if !meta.file_type().is_file() {
        bail!(
            "refusing to change permissions on non-regular file '{}'",
            path.display()
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("failed to set 0600 permissions on '{}'", path.display()))?;
    }
    Ok(())
}

/// Compares two byte slices in constant time without early-returning on length mismatch.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut byte_diff = 0u8;
    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        byte_diff |= x ^ y;
    }
    let diff = (a.len() ^ b.len()) | usize::from(std::hint::black_box(byte_diff));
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
