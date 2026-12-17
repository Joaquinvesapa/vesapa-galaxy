use crate::map::assets::LIVE_PAGE_TITLE;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const HERDR_TIMEOUT: Duration = Duration::from_secs(5);
const HYPRCTL_TIMEOUT: Duration = Duration::from_secs(2);
const OPENER_WAIT_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CMD_OUTPUT_BYTES: usize = 64 * 1024;

struct BoundedOutput {
    success: bool,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

/// Focuses or peeks a live local terminal in `herdr-app`, then best-effort focuses the
/// `herdr-app` window via `hyprctl`.
pub fn open_worker_terminal(
    herdr_app_bin: &str,
    hyprctl_bin: &str,
    terminal_addr: &str,
) -> Result<(), String> {
    let addr = terminal_addr.trim();
    if addr.is_empty()
        || addr.contains('/')
        || addr.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("Dirección de terminal inválida.".to_string());
    }

    let payload = serde_json::to_string(&json!({ "terminal": addr }))
        .map_err(|_| "No se pudo armar la solicitud para herdr-app.".to_string())?;

    let herdr_bin = resolve_bin(herdr_app_bin, "herdr-app");
    let focus_res = run_herdr_do(herdr_bin, "pane.focus", &payload);
    if focus_res.is_err() {
        run_herdr_do(herdr_bin, "terminal.peek", &payload)?;
    }

    // Best effort: bring herdr-app window to the front when hyprctl exists.
    let hypr = resolve_bin(hyprctl_bin, "hyprctl");
    if binary_exists(hypr) {
        let first = run_hyprctl_dispatch(
            hypr,
            &[
                "dispatch",
                r#"hl.dsp.focus({ window = "class:herdr-app" })"#,
            ],
        );
        if !first {
            let _ = run_hyprctl_dispatch(hypr, &["dispatch", "focuswindow", "class:herdr-app"]);
        }
    }

    Ok(())
}

/// Opens or focuses the live map window using `omarchy-launch-or-focus-webapp` when present,
/// falling back to `xdg-open`. Never includes the URL/token in error messages.
pub fn open_map_window(webapp_bin: &str, xdg_open_bin: &str, url: &str) -> Result<()> {
    let webapp = resolve_bin(webapp_bin, "omarchy-launch-or-focus-webapp");
    let xdg = resolve_bin(xdg_open_bin, "xdg-open");

    let (bin, args): (&str, Vec<&str>) = if binary_exists(webapp) {
        (webapp, vec![LIVE_PAGE_TITLE, url])
    } else {
        (xdg, vec![url])
    };

    let mut child = Command::new(bin)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("failed to launch window opener `{bin}`"))?;

    let deadline = Instant::now() + OPENER_WAIT_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    bail!("window opener `{bin}` failed ({status})");
                }
                return Ok(());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    // Opener is still running (e.g. browser staying attached); leave it running.
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                return Err(anyhow!("failed waiting on window opener `{bin}`: {err}"));
            }
        }
    }
}

fn run_herdr_do(herdr_bin: &str, action: &str, payload: &str) -> Result<(), String> {
    let out = match run_bounded(herdr_bin, &["do", action, payload], HERDR_TIMEOUT) {
        Ok(o) => o,
        Err(_) => {
            return Err("No se pudo ejecutar herdr-app.".to_string());
        }
    };

    if out.timed_out {
        return Err("herdr-app tardó demasiado en responder.".to_string());
    }

    if let Some(err_msg) = extract_herdr_json_error(&out.stdout) {
        return Err(err_msg);
    }

    if !out.success {
        let detail = out.stderr.trim();
        if detail.is_empty() {
            return Err("herdr-app devolvió un error.".to_string());
        }
        return Err(short_error(detail));
    }

    Ok(())
}

fn extract_herdr_json_error(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    let obj = val.as_object()?;
    if let Some(err_val) = obj.get("error") {
        match err_val {
            Value::Null | Value::Bool(false) => {}
            Value::String(s) if s.trim().is_empty() => {}
            Value::String(s) => return Some(short_error(s)),
            Value::Object(map) => {
                if let Some(msg) = map.get("message").and_then(Value::as_str)
                    && !msg.trim().is_empty()
                {
                    return Some(short_error(msg));
                }
                return Some("herdr-app devolvió un error.".to_string());
            }
            _ => return Some("herdr-app devolvió un error.".to_string()),
        }
    }
    if obj.get("ok") == Some(&Value::Bool(false)) {
        return Some("herdr-app no pudo enfocar el terminal.".to_string());
    }
    None
}

fn short_error(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "herdr-app devolvió un error.".to_string();
    }
    match trimmed.char_indices().nth(160) {
        Some((idx, _)) => format!("{}…", &trimmed[..idx]),
        None => trimmed.to_string(),
    }
}

fn run_hyprctl_dispatch(hyprctl_bin: &str, args: &[&str]) -> bool {
    let Ok(out) = run_bounded(hyprctl_bin, args, HYPRCTL_TIMEOUT) else {
        return false;
    };
    if out.timed_out || !out.success {
        return false;
    }
    let trimmed = out.stdout.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("ok") {
        return true;
    }
    // `hyprctl dispatch` prints an error description (e.g. "Invalid dispatcher") on stdout
    // even when exiting 0 in some versions.
    let lower = trimmed.to_ascii_lowercase();
    !(lower.contains("invalid") || lower.contains("error") || lower.contains("failed"))
}

fn run_bounded(bin: &str, args: &[&str], timeout: Duration) -> Result<BoundedOutput> {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to execute `{bin}`"))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = thread::spawn(move || read_capped(stdout_pipe));
    let stderr_handle = thread::spawn(move || read_capped(stderr_pipe));

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();

    Ok(BoundedOutput {
        success: !timed_out && status.is_some_and(|s| s.success()),
        stdout,
        stderr,
        timed_out,
    })
}

fn read_capped<R: Read>(pipe: Option<R>) -> String {
    let Some(pipe) = pipe else {
        return String::new();
    };
    let mut buf = Vec::new();
    let _ = pipe.take(MAX_CMD_OUTPUT_BYTES as u64).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

pub fn resolve_bin<'a>(bin: &'a str, default: &'a str) -> &'a str {
    let trimmed = bin.trim();
    if trimmed.is_empty() { default } else { trimmed }
}

pub fn binary_exists(bin: &str) -> bool {
    let trimmed = bin.trim();
    if trimmed.is_empty() {
        return false;
    }
    let path = Path::new(trimmed);
    if path.components().count() > 1 {
        return is_executable_file(path);
    }
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    for dir in env::split_paths(&path_var) {
        let candidate: PathBuf = dir.join(trimmed);
        if is_executable_file(&candidate) {
            return true;
        }
    }
    false
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::RwLock;
    use tempfile::TempDir;

    static STUB_LOCK: RwLock<()> = RwLock::new(());

    fn write_stub(dir: &Path, name: &str, body: &str) -> String {
        let _guard = STUB_LOCK.write().unwrap();
        let path = dir.join(name);
        fs::write(&path, body).unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn test_open_worker_terminal_falls_back_from_pane_focus_to_peek_and_hyprctl() {
        let tmp = TempDir::new().unwrap();
        let herdr_log = tmp.path().join("herdr.log");
        let hypr_log = tmp.path().join("hypr.log");

        let herdr = write_stub(
            tmp.path(),
            "stub-herdr",
            &format!(
                r#"#!/usr/bin/env sh
printf '%s|%s|%s\n' "$1" "$2" "$3" >> "{log}"
if [ "$2" = "pane.focus" ]; then
  printf '%s\n' '{{"error":"no pane for terminal"}}'
  exit 0
fi
printf '%s\n' '{{"ok":true}}'
exit 0
"#,
                log = herdr_log.display()
            ),
        );

        let hypr = write_stub(
            tmp.path(),
            "stub-hypr",
            &format!(
                r#"#!/usr/bin/env sh
printf '%s\n' "$*" >> "{log}"
case "$2" in
  hl.dsp.focus*)
    echo "Invalid dispatcher"
    exit 1
    ;;
  *)
    echo "ok"
    exit 0
    ;;
esac
"#,
                log = hypr_log.display()
            ),
        );

        let _read = STUB_LOCK.read().unwrap();
        open_worker_terminal(&herdr, &hypr, "t42").unwrap();

        let h_calls = fs::read_to_string(&herdr_log).unwrap();
        assert!(h_calls.contains(r#"do|pane.focus|{"terminal":"t42"}"#));
        assert!(h_calls.contains(r#"do|terminal.peek|{"terminal":"t42"}"#));

        let hypr_calls = fs::read_to_string(&hypr_log).unwrap();
        assert!(hypr_calls.contains(r#"dispatch hl.dsp.focus({ window = "class:herdr-app" })"#));
        assert!(hypr_calls.contains("dispatch focuswindow class:herdr-app"));
    }

    #[test]
    fn test_open_worker_terminal_reports_error_when_both_herdr_calls_fail() {
        let tmp = TempDir::new().unwrap();
        let herdr = write_stub(
            tmp.path(),
            "stub-herdr-fail",
            "#!/usr/bin/env sh\nprintf '%s\\n' '{\"error\":\"terminal not found\"}'\nexit 1\n",
        );

        let _read = STUB_LOCK.read().unwrap();
        let err = open_worker_terminal(&herdr, "/nonexistent/hyprctl", "t9").unwrap_err();
        assert!(err.contains("terminal not found"));
    }

    #[test]
    fn test_open_map_window_prefers_webapp_and_falls_back_to_xdg_open() {
        let tmp = TempDir::new().unwrap();
        let log1 = tmp.path().join("webapp.log");
        let log2 = tmp.path().join("xdg.log");

        let webapp = write_stub(
            tmp.path(),
            "stub-webapp",
            &format!(
                "#!/usr/bin/env sh\nprintf '%s|%s\\n' \"$1\" \"$2\" >> \"{}\"\n",
                log1.display()
            ),
        );
        let xdg = write_stub(
            tmp.path(),
            "stub-xdg",
            &format!(
                "#!/usr/bin/env sh\nprintf '%s\\n' \"$1\" >> \"{}\"\n",
                log2.display()
            ),
        );

        let _read = STUB_LOCK.read().unwrap();
        open_map_window(&webapp, &xdg, "http://127.0.0.1:4747/?k=tok1").unwrap();
        let out1 = fs::read_to_string(&log1).unwrap();
        assert_eq!(
            out1.trim(),
            "Galaxia de agentes|http://127.0.0.1:4747/?k=tok1"
        );
        assert!(!log2.exists());

        open_map_window(
            "/nonexistent/omarchy-launch-or-focus-webapp",
            &xdg,
            "http://127.0.0.1:4747/?k=tok2",
        )
        .unwrap();
        let out2 = fs::read_to_string(&log2).unwrap();
        assert_eq!(out2.trim(), "http://127.0.0.1:4747/?k=tok2");
    }
}
