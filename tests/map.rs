use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::RwLock;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// Serializes stub script writes against concurrent `fork`/`exec` across parallel tests so Linux
/// cannot observe an open writable fd on a newly created script and fail with `ETXTBSY`.
static STUB_EXEC_LOCK: RwLock<()> = RwLock::new(());

fn galaxy_bin() -> &'static str {
    env!("CARGO_BIN_EXE_vesapa-galaxy")
}

fn write_executable(dir: &Path, name: &str, body: &str) -> PathBuf {
    let _write_guard = STUB_EXEC_LOCK.write().unwrap();
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    path
}

fn run_output(mut cmd: Command) -> Output {
    let child = {
        let _read_guard = STUB_EXEC_LOCK.read().unwrap();
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    child.wait_with_output().unwrap()
}

fn run_map_json(tmp: &Path, hc_bin: &Path) -> Output {
    let mut cmd = map_cmd(tmp, hc_bin);
    cmd.arg("--json");
    run_output(cmd)
}

fn map_cmd(tmp: &Path, hc_bin: &Path) -> Command {
    let cfg = tmp.join("config");
    let data = tmp.join("data");
    let home = tmp.join("home");
    let claude = tmp.join("claude");
    fs::create_dir_all(&cfg).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&claude).unwrap();

    let mut cmd = Command::new(galaxy_bin());
    cmd.env_remove("VESAPA_GALAXY_HC_BIN")
        .env_remove("VESAPA_GALAXY_HERDR_APP_BIN")
        .env_remove("VESAPA_GALAXY_HYPRCTL_BIN")
        .env_remove("VESAPA_GALAXY_WEBAPP_BIN")
        .env_remove("VESAPA_GALAXY_XDG_OPEN_BIN")
        .env_remove("VESAPA_GALAXY_CONFIG_DIR")
        .env_remove("VESAPA_GALAXY_DATA_DIR")
        .env_remove("VESAPA_GALAXY_REAL_HOME")
        .env_remove("VESAPA_GALAXY_MAP_IDLE_MS")
        .env_remove("VESAPA_GALAXY_MAP_STARTUP_MS")
        .env_remove("VESAPA_GALAXY_MAP_DEBOUNCE_MS")
        .env_remove("VESAPA_GALAXY_MAP_POLL_MS")
        .env_remove("VESAPA_GALAXY_MAP_HEARTBEAT_MS")
        .env_remove("VESAPA_GALAXY_MAP_RETRY_MS")
        .env_remove("VESAPA_GALAXY_MAP_REQ_TIMEOUT_MS")
        .env_remove("VESAPA_GALAXY_MAP_SNAPSHOT_TIMEOUT_MS")
        .env("HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &claude)
        .arg("--config-dir")
        .arg(&cfg)
        .arg("--data-dir")
        .arg(&data)
        .arg("map")
        .arg("--hc-bin")
        .arg(hc_bin);
    cmd
}

struct PidCleanupGuard {
    pid: u32,
}

impl Drop for PidCleanupGuard {
    fn drop(&mut self) {
        if self.pid > 0 && proc_alive(self.pid) {
            let _ = Command::new("kill")
                .args(["-TERM", &self.pid.to_string()])
                .status();
            let _ = wait_until(Duration::from_secs(2), || !proc_alive(self.pid));
        }
    }
}

fn proc_alive(pid: u32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    if let Some(rparen) = stat.rfind(')') {
        let state = stat[rparen + 1..].trim_start().chars().next();
        return !matches!(state, Some('Z') | Some('X'));
    }
    true
}

fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    cond()
}

fn free_port() -> u16 {
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    l.local_addr().unwrap().port()
}

fn read_server_record(tmp: &Path) -> Value {
    let raw = fs::read_to_string(tmp.join("data/map-server.json")).unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn send_raw_http(port: u16, raw: &[u8]) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream.write_all(raw).unwrap();
    stream.flush().unwrap();
    let mut resp = Vec::new();
    let _ = stream.read_to_end(&mut resp);
    String::from_utf8_lossy(&resp).into_owned()
}

fn exchange_token_for_cookie(port: u16, token: &str) -> (String, String) {
    let req =
        format!("GET /?k={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    let resp = send_raw_http(port, req.as_bytes());
    let cookie = resp
        .lines()
        .find_map(|line| {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("set-cookie:") {
                let val = line.split_once(':')?.1.trim();
                Some(val.split(';').next()?.trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();
    (resp, cookie)
}

fn connect_sse(port: u16, cookie: &str) -> BufReader<TcpStream> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let req = format!(
        "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nAccept: text/event-stream\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();

    let mut reader = BufReader::new(stream);
    let mut status = String::new();
    reader.read_line(&mut status).unwrap();
    assert!(
        status.starts_with("HTTP/1.1 200 "),
        "expected 200 on /events, got: {status}"
    );
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line == "\n" || line.is_empty() {
            break;
        }
    }
    reader
}

/// Reads the next SSE message (`(event_name, data)` or `(":comment", "")`) before `timeout`.
fn read_sse_frame(
    reader: &mut BufReader<TcpStream>,
    timeout: Duration,
) -> Option<(String, String)> {
    reader.get_ref().set_read_timeout(Some(timeout)).unwrap();
    let mut event_name = String::new();
    let mut data_lines = Vec::new();
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return None,
            Ok(_) => {
                let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                if trimmed.is_empty() {
                    if !event_name.is_empty() || !data_lines.is_empty() {
                        return Some((event_name, data_lines.join("\n")));
                    }
                    continue;
                }
                if trimmed.starts_with(':') {
                    // Heartbeat comment ends on the next blank line; read blank line if present.
                    let mut blank = String::new();
                    let _ = reader.read_line(&mut blank);
                    return Some((trimmed.to_string(), String::new()));
                }
                if let Some(ev) = trimmed.strip_prefix("event:") {
                    event_name = ev.trim().to_string();
                } else if let Some(d) = trimmed.strip_prefix("data:") {
                    data_lines.push(d.trim().to_string());
                }
            }
            Err(_) => return None,
        }
    }
}

#[test]
fn test_map_kills_and_reaps_streaming_hc_process() {
    let tmp = TempDir::new().unwrap();
    let pid_file = tmp.path().join("hc.pid");
    let script = format!(
        r#"#!/usr/bin/env sh
set -eu
echo $$ > "{pid_file}"
printf '%s\n' '{{"seq":1,"terminals":[]}}'
exec sleep 60
"#,
        pid_file = pid_file.display()
    );
    let hc = write_executable(tmp.path(), "stub-hc-stream", &script);

    let start = Instant::now();
    let output = run_map_json(tmp.path(), &hc);
    let elapsed = start.elapsed();

    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "command did not return promptly: {elapsed:?}"
    );

    let parsed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(parsed["workers"], Value::Array(vec![]));
    assert_eq!(parsed["centrals"], Value::Array(vec![]));
    assert!(parsed["generated_at"].as_str().unwrap().ends_with('Z'));

    let pid: u32 = fs::read_to_string(&pid_file)
        .expect("stub hc should have recorded its pid")
        .trim()
        .parse()
        .unwrap();
    let proc_path = PathBuf::from(format!("/proc/{pid}"));
    assert!(
        !proc_path.exists(),
        "stub hc process {pid} was left behind after command exited"
    );
}

#[test]
fn test_map_reports_clear_error_when_hc_fails() {
    let tmp = TempDir::new().unwrap();
    let failing_hc = write_executable(
        tmp.path(),
        "stub-hc-fail",
        "#!/usr/bin/env sh\necho 'socket unreachable' >&2\nexit 1\n",
    );

    let output = run_map_json(tmp.path(), &failing_hc);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("stub-hc-fail") && stderr.contains("events"),
        "expected error naming failing command, got:\n{stderr}"
    );
    assert!(
        stderr.contains("socket unreachable"),
        "expected stderr detail from hc, got:\n{stderr}"
    );

    let missing_hc = tmp.path().join("nonexistent-hc-bin");
    let output_missing = run_map_json(tmp.path(), &missing_hc);
    assert!(!output_missing.status.success());
    let stderr_missing = String::from_utf8_lossy(&output_missing.stderr);
    assert!(
        stderr_missing.contains("nonexistent-hc-bin") && stderr_missing.contains("events"),
        "expected error naming missing command, got:\n{stderr_missing}"
    );
}

#[test]
fn test_map_never_leaks_argv_or_foreground_secrets_valid_or_malformed() {
    let tmp = TempDir::new().unwrap();
    let secret_argv = "FAKE_SECRET_ARGV_TOKEN_987654";
    let secret_fg = "FAKE_SECRET_FG_TOKEN_123456";

    // 1. Valid snapshot containing secrets in argv and foreground
    let valid_script = format!(
        r#"#!/usr/bin/env sh
set -eu
printf '%s\n' '{{"seq":1,"terminals":[{{"address":"t1","name":"demo","labels":{{"galaxy":"1","repo":"proj","role":"worker","runtime":"agy","branch":"orq/demo"}},"state":"live","status":{{"app":"antigravity","state":"working","msg":"Working"}},"turn":1,"argv":["agy","-i","{secret_argv}"],"foreground":{{"cmd":"agy","argv":["{secret_fg}"]}}}}]}}'
"#
    );
    let hc_valid = write_executable(tmp.path(), "stub-hc-valid", &valid_script);
    let out_valid = run_map_json(tmp.path(), &hc_valid);
    assert!(out_valid.status.success());
    let stdout = String::from_utf8_lossy(&out_valid.stdout);
    let stderr = String::from_utf8_lossy(&out_valid.stderr);
    assert!(!stdout.contains(secret_argv));
    assert!(!stdout.contains(secret_fg));
    assert!(!stderr.contains(secret_argv));
    assert!(!stderr.contains(secret_fg));

    // 2. Malformed JSON (syntax error) containing secrets
    let malformed_syntax_script = format!(
        r#"#!/usr/bin/env sh
set -eu
printf '%s\n' '{{"seq":1,"terminals":[{{"address":"t1","argv":["{secret_argv}"],"foreground":"{secret_fg}"'
"#
    );
    let hc_bad_syntax =
        write_executable(tmp.path(), "stub-hc-bad-syntax", &malformed_syntax_script);
    let out_bad_syntax = run_map_json(tmp.path(), &hc_bad_syntax);
    assert!(!out_bad_syntax.status.success());
    let stdout = String::from_utf8_lossy(&out_bad_syntax.stdout);
    let stderr = String::from_utf8_lossy(&out_bad_syntax.stderr);
    assert!(!stdout.contains(secret_argv));
    assert!(!stdout.contains(secret_fg));
    assert!(!stderr.contains(secret_argv));
    assert!(!stderr.contains(secret_fg));

    // 3. Malformed JSON (schema/type error where serde's default error would quote the string)
    let malformed_type_script = format!(
        r#"#!/usr/bin/env sh
set -eu
printf '%s\n' '{{"seq":1,"terminals":[{{"address":"t1","turn":"{secret_argv}","argv":["{secret_argv}"],"foreground":"{secret_fg}"}}]}}'
"#
    );
    let hc_bad_type = write_executable(tmp.path(), "stub-hc-bad-type", &malformed_type_script);
    let out_bad_type = run_map_json(tmp.path(), &hc_bad_type);
    assert!(!out_bad_type.status.success());
    let stdout = String::from_utf8_lossy(&out_bad_type.stdout);
    let stderr = String::from_utf8_lossy(&out_bad_type.stderr);
    assert!(!stdout.contains(secret_argv));
    assert!(!stdout.contains(secret_fg));
    assert!(!stderr.contains(secret_argv));
    assert!(!stderr.contains(secret_fg));
}

#[test]
fn test_map_end_to_end_combines_brain_runs_and_hc_snapshot() {
    let tmp = TempDir::new().unwrap();
    let cfg = tmp.path().join("config");
    let data = tmp.path().join("data");
    let claude = tmp.path().join("claude");
    fs::create_dir_all(cfg.join("learnings")).unwrap();
    fs::create_dir_all(data.join("runs/orphan-task")).unwrap();
    fs::create_dir_all(data.join("runs/corrupt-task")).unwrap();
    fs::create_dir_all(claude.join("sessions")).unwrap();
    fs::create_dir_all(claude.join("projects/brain")).unwrap();

    // The learnings files name the projects; `projects/` is not read any more
    fs::write(cfg.join("learnings/alpha.md"), "# alpha").unwrap();
    fs::write(cfg.join("learnings/.hidden.md"), "- hidden").unwrap();
    fs::write(cfg.join("learnings/notes.txt"), "not a project").unwrap();
    fs::write(cfg.join("learnings/gamma.md"), "# gamma").unwrap();
    fs::create_dir_all(cfg.join("projects")).unwrap();
    fs::write(cfg.join("projects/delta.md"), "# delta").unwrap();

    // Orphan run on disk (no terminal, no closed_at, non-blank report.md -> review)
    let orphan_report = data.join("runs/orphan-task/report.md");
    fs::write(&orphan_report, "# Report\nAll done.\n").unwrap();
    let orphan_meta = serde_json::json!({
        "slug": "orphan-task",
        "repo_name": "beta",
        "repo_root": "/tmp/beta",
        "worktree": "/tmp/beta/.orq/orphan-task",
        "branch": "orq/orphan-task",
        "runtime": "agy",
        "role": "worker",
        "account": "default",
        "model": null,
        "effort": null,
        "mode": null,
        "hc_address": "t999",
        "hc_name": "orphan-task",
        "machine": null,
        "parent_terminal": null,
        "created_at": "2026-12-17T08:00:00Z",
        "closed_at": null,
        "prompt_file": data.join("runs/orphan-task/prompt.md"),
        "report_file": orphan_report,
        "learnings_file": data.join("runs/orphan-task/learnings.md"),
        "tmp_dir": data.join("runs/orphan-task/tmp")
    });
    fs::write(
        data.join("runs/orphan-task/meta.json"),
        serde_json::to_vec_pretty(&orphan_meta).unwrap(),
    )
    .unwrap();

    // Corrupt meta.json for a live worker
    fs::write(data.join("runs/corrupt-task/meta.json"), "{broken json").unwrap();

    // Fake Claude session matching our own PID so depth-0 lookup works without real /proc walking
    let my_pid = std::process::id();
    fs::write(
        claude.join(format!("sessions/{my_pid}.json")),
        r#"{"sessionId":"sess-e2e"}"#,
    )
    .unwrap();
    fs::write(
        claude.join("projects/brain/sess-e2e.jsonl"),
        concat!(
            r#"{"type":"user","origin":{"kind":"human"},"timestamp":"2026-12-17T11:45:00Z","message":{"role":"user","content":"Implement phase 1"}}"#,
            "\n",
            r#"{"type":"last-prompt","lastPrompt":"Implement phase 1"}"#,
            "\n"
        ),
    )
    .unwrap();

    let snapshot = serde_json::json!({
        "seq": 7,
        "terminals": [
            {
                "address": "t10",
                "name": "Central",
                "pid": my_pid,
                "cwd": cfg.to_string_lossy(),
                "labels": {},
                "state": "live",
                "status": { "app": "claude-code", "state": "working" },
                "turn": 4
            },
            {
                "address": "t11",
                "name": "corrupt-task",
                "parent": "t10",
                "labels": { "galaxy": "1", "repo": "alpha", "role": "worker", "runtime": "agy", "branch": "orq/corrupt-task" },
                "state": "live",
                "status": { "app": "antigravity", "state": "blocked", "kind": "approval", "msg": "Run tests?" },
                "turn": 1
            }
        ]
    });

    let hc = write_executable(
        tmp.path(),
        "stub-hc-e2e",
        &format!("#!/usr/bin/env sh\nprintf '%s\\n' '{}'\n", snapshot),
    );

    let output = run_map_json(tmp.path(), &hc);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let parsed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(parsed["centrals"][0]["terminal"], "t10");
    assert_eq!(parsed["centrals"][0]["state"], "working");
    assert_eq!(parsed["centrals"][0]["order"]["text"], "Implement phase 1");
    assert_eq!(parsed["centrals"][0]["order"]["at"], "2026-12-17T11:45:00Z");

    let projects = parsed["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 3, "{projects:?}");
    assert_eq!(projects[0]["id"], "alpha");
    assert_eq!(projects[0]["last_activity"], Value::Null);
    // `--json` only reads the names: nothing assigned yet, and no file left behind.
    assert_eq!(projects[0]["planet"], Value::Null);
    assert!(!tmp.path().join("data/map-names.json").exists());
    assert_eq!(projects[1]["id"], "beta");
    assert_eq!(projects[1]["last_activity"], "2026-12-17T08:00:00Z");
    assert_eq!(projects[2]["id"], "gamma");

    let workers = parsed["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2);
    assert_eq!(workers[0]["slug"], "corrupt-task");
    assert_eq!(workers[0]["state"], "needs");
    assert_eq!(workers[0]["live"], true);
    assert_eq!(workers[0]["central"], "t10");
    assert_eq!(workers[0]["ask"], "approval");
    assert_eq!(workers[0]["message"], "Run tests?");
    assert_eq!(workers[0]["steps"], Value::Null);

    assert_eq!(workers[1]["slug"], "orphan-task");
    assert_eq!(workers[1]["state"], "review");
    assert_eq!(workers[1]["live"], false);
    assert_eq!(workers[1]["terminal"], Value::Null);
}

#[test]
fn test_map_b1_lifecycle_reuse_stale_port_taken_idle_exit_and_sigterm() {
    let tmp = TempDir::new().unwrap();
    let hc_pids_log = tmp.path().join("hc-stream.pids");
    let opener_log = tmp.path().join("opener.log");
    let hc_script = format!(
        r#"#!/usr/bin/env sh
set -eu
echo $$ >> "{pids}"
printf '%s\n' '{{"seq":1,"terminals":[]}}'
exec sleep 60
"#,
        pids = hc_pids_log.display()
    );
    let hc = write_executable(tmp.path(), "stub-hc-b1", &hc_script);
    let opener = write_executable(
        tmp.path(),
        "stub-webapp-b1",
        &format!(
            "#!/usr/bin/env sh\nprintf '%s|%s\\n' \"$1\" \"$2\" >> \"{}\"\n",
            opener_log.display()
        ),
    );

    // 1. Stale runtime file with dead PID must not block a start.
    fs::create_dir_all(tmp.path().join("data")).unwrap();
    let runtime_file = tmp.path().join("data/map-server.json");
    fs::write(
        &runtime_file,
        r#"{"pid":99999999,"port":49999,"token":"stale-token"}"#,
    )
    .unwrap();

    // 2. Port taken by another listener fails with a clear error naming the port.
    let blocker = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let blocked_port = blocker.local_addr().unwrap().port();
    let mut blocked_cmd = map_cmd(tmp.path(), &hc);
    blocked_cmd
        .arg("--port")
        .arg(blocked_port.to_string())
        .arg("--webapp-bin")
        .arg(&opener);
    let blocked_out = run_output(blocked_cmd);
    assert!(!blocked_out.status.success(), "taken port must fail");
    let blocked_err = String::from_utf8_lossy(&blocked_out.stderr);
    assert!(
        blocked_err.contains(&blocked_port.to_string()) && blocked_err.contains("already in use"),
        "expected clear taken-port error, got:\n{blocked_err}"
    );
    drop(blocker);

    // 3. First run starts detached server, opens window, prints address WITHOUT token.
    let port = free_port();
    let mut cmd1 = map_cmd(tmp.path(), &hc);
    cmd1.env("VESAPA_GALAXY_MAP_IDLE_MS", "350")
        .env("VESAPA_GALAXY_MAP_STARTUP_MS", "15000")
        .env("VESAPA_GALAXY_MAP_HEARTBEAT_MS", "200")
        .arg("--port")
        .arg(port.to_string())
        .arg("--webapp-bin")
        .arg(&opener);
    let out1 = run_output(cmd1);
    assert!(
        out1.status.success(),
        "first map launch failed:\n{}",
        String::from_utf8_lossy(&out1.stderr)
    );

    let rec1 = read_server_record(tmp.path());
    let server_pid = rec1["pid"].as_u64().unwrap() as u32;
    let _guard = PidCleanupGuard { pid: server_pid };
    let token = rec1["token"].as_str().unwrap().to_string();
    assert!(token.len() >= 32, "token must be at least 128 bits hex");
    assert_eq!(rec1["port"].as_u64().unwrap() as u16, port);

    // Runtime file permissions must be 0600.
    let mode = fs::metadata(&runtime_file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "map-server.json must be mode 0600");

    // Stdout must contain address WITHOUT token.
    let stdout1 = String::from_utf8_lossy(&out1.stdout);
    assert_eq!(stdout1.trim(), format!("http://127.0.0.1:{port}"));
    assert!(
        !stdout1.contains(&token),
        "default run must never print token"
    );

    // Opener received window title and URL with token.
    let opener_calls1 = fs::read_to_string(&opener_log).unwrap();
    assert_eq!(
        opener_calls1.trim(),
        format!("Galaxia de agentes|http://127.0.0.1:{port}/?k={token}")
    );

    // 4. Second run reuses the exact same running server (same PID and token).
    let mut cmd2 = map_cmd(tmp.path(), &hc);
    cmd2.arg("--port")
        .arg(port.to_string())
        .arg("--webapp-bin")
        .arg(&opener);
    let out2 = run_output(cmd2);
    assert!(out2.status.success());
    let rec2 = read_server_record(tmp.path());
    assert_eq!(rec2["pid"].as_u64().unwrap() as u32, server_pid);
    assert_eq!(rec2["token"].as_str().unwrap(), token);
    assert_eq!(
        fs::read_to_string(&opener_log).unwrap().lines().count(),
        2,
        "second run should invoke opener/focus again"
    );

    // 5. `--no-open` prints full URL WITH token and does not invoke opener.
    let mut cmd3 = map_cmd(tmp.path(), &hc);
    cmd3.arg("--no-open").arg("--webapp-bin").arg(&opener);
    let out3 = run_output(cmd3);
    assert!(out3.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out3.stdout).trim(),
        format!("http://127.0.0.1:{port}/?k={token}")
    );
    assert_eq!(
        fs::read_to_string(&opener_log).unwrap().lines().count(),
        2,
        "--no-open must not call opener"
    );

    // 6. Connect an SSE client, then disconnect -> server exits after idle timeout and cleans up.
    let (_resp, cookie) = exchange_token_for_cookie(port, &token);
    let mut sse = connect_sse(port, &cookie);
    let (ev, _data) = read_sse_frame(&mut sse, Duration::from_secs(3)).expect("initial SSE state");
    assert_eq!(ev, "state");
    drop(sse);

    assert!(
        wait_until(Duration::from_secs(5), || !proc_alive(server_pid)),
        "server {server_pid} did not exit after last client left"
    );
    assert!(
        wait_until(Duration::from_secs(2), || !runtime_file.exists()),
        "map-server.json was not removed on exit"
    );

    // Every stub `hc events` spawned by the server must be gone too.
    let pids_text = fs::read_to_string(&hc_pids_log).unwrap_or_default();
    for line in pids_text.lines() {
        if let Ok(hc_pid) = line.trim().parse::<u32>() {
            assert!(
                wait_until(Duration::from_secs(2), || !proc_alive(hc_pid)),
                "hc events process {hc_pid} was left behind after idle exit"
            );
        }
    }

    // 7. SIGTERM also cleans up runtime file and `hc events` with nothing left behind.
    let port2 = free_port();
    let hc_pids_log2 = tmp.path().join("hc-sigterm.pids");
    let hc2 = write_executable(
        tmp.path(),
        "stub-hc-sigterm",
        &format!(
            "#!/usr/bin/env sh\necho $$ >> \"{}\"\nprintf '%s\\n' '{{\"seq\":1,\"terminals\":[]}}'\nexec sleep 60\n",
            hc_pids_log2.display()
        ),
    );
    let mut cmd_term = map_cmd(tmp.path(), &hc2);
    cmd_term
        .env("VESAPA_GALAXY_MAP_STARTUP_MS", "30000")
        .arg("--port")
        .arg(port2.to_string())
        .arg("--no-open");
    let out_term = run_output(cmd_term);
    assert!(out_term.status.success());
    let rec_term = read_server_record(tmp.path());
    let term_pid = rec_term["pid"].as_u64().unwrap() as u32;
    let _guard2 = PidCleanupGuard { pid: term_pid };

    // Wait until long-lived hc events process has recorded its PID.
    assert!(wait_until(Duration::from_secs(3), || {
        fs::read_to_string(&hc_pids_log2)
            .map(|s| s.lines().count() >= 2)
            .unwrap_or(false)
    }));

    let kill_status = Command::new("kill")
        .args(["-TERM", &term_pid.to_string()])
        .status()
        .unwrap();
    assert!(kill_status.success());

    assert!(
        wait_until(Duration::from_secs(4), || !proc_alive(term_pid)),
        "server {term_pid} did not exit on SIGTERM"
    );
    assert!(
        wait_until(Duration::from_secs(2), || !runtime_file.exists()),
        "map-server.json was not removed on SIGTERM"
    );
    for line in fs::read_to_string(&hc_pids_log2).unwrap().lines() {
        if let Ok(hc_pid) = line.trim().parse::<u32>() {
            assert!(
                wait_until(Duration::from_secs(2), || !proc_alive(hc_pid)),
                "hc events process {hc_pid} was left behind after SIGTERM"
            );
        }
    }

    // 8. Startup timeout: if no page ever connects, server exits on its own and leaves no hc behind.
    let port3 = free_port();
    let hc_pids_log3 = tmp.path().join("hc-startup-timeout.pids");
    let hc3 = write_executable(
        tmp.path(),
        "stub-hc-startup-timeout",
        &format!(
            "#!/usr/bin/env sh\necho $$ >> \"{}\"\nprintf '%s\\n' '{{\"seq\":1,\"terminals\":[]}}'\nexec sleep 60\n",
            hc_pids_log3.display()
        ),
    );
    let mut cmd_startup = map_cmd(tmp.path(), &hc3);
    cmd_startup
        .env("VESAPA_GALAXY_MAP_STARTUP_MS", "450")
        .arg("--port")
        .arg(port3.to_string())
        .arg("--no-open");
    let out_startup = run_output(cmd_startup);
    assert!(out_startup.status.success());
    let rec_startup = read_server_record(tmp.path());
    let startup_pid = rec_startup["pid"].as_u64().unwrap() as u32;
    let _guard3 = PidCleanupGuard { pid: startup_pid };

    assert!(
        wait_until(Duration::from_secs(4), || !proc_alive(startup_pid)),
        "server {startup_pid} did not exit after startup timeout with no clients"
    );
    assert!(
        wait_until(Duration::from_secs(2), || !runtime_file.exists()),
        "map-server.json was not removed after startup timeout"
    );
    for line in fs::read_to_string(&hc_pids_log3)
        .unwrap_or_default()
        .lines()
    {
        if let Ok(hc_pid) = line.trim().parse::<u32>() {
            assert!(
                wait_until(Duration::from_secs(2), || !proc_alive(hc_pid)),
                "hc events process {hc_pid} was left behind after startup timeout"
            );
        }
    }
}

#[test]
fn test_map_b2_sse_pushes_changes_dedupes_unchanged_and_reports_source_loss() {
    let tmp = TempDir::new().unwrap();
    let snap_file = tmp.path().join("snapshot.json");
    let change_trigger = tmp.path().join("trigger.txt");
    let kill_stream_flag = tmp.path().join("kill_stream");

    let secret_prompt = "SUPER_SECRET_RAW_HC_PROMPT_XYZ";
    let snap_v1 = serde_json::json!({
        "seq": 1,
        "terminals": [{
            "address": "t1",
            "name": "worker-a",
            "labels": {"galaxy": "1", "repo": "demo", "role": "worker", "runtime": "agy"},
            "state": "live",
            "status": {"app": "antigravity", "state": "working"},
            "turn": 1,
            "argv": ["agy", "-i", secret_prompt]
        }]
    });
    fs::write(&snap_file, format!("{snap_v1}\n")).unwrap();

    // Stub `hc events`: prints current snapshot line, then polls `trigger.txt` to emit change lines
    // (or exits when `kill_stream` appears so we can test source-unavailable reporting).
    let hc_script = format!(
        r#"#!/usr/bin/env sh
set -eu
cat "{snap}"
last=""
while true; do
  if [ -f "{kill_flag}" ]; then
    exit 1
  fi
  if [ -f "{trig}" ]; then
    cur=$(cat "{trig}")
    if [ "$cur" != "$last" ]; then
      last="$cur"
      printf '{{"seq":2,"event":"status","argv":["{secret}"]}}\n'
    fi
  fi
  sleep 0.05
done
"#,
        snap = snap_file.display(),
        trig = change_trigger.display(),
        kill_flag = kill_stream_flag.display(),
        secret = secret_prompt,
    );
    let hc = write_executable(tmp.path(), "stub-hc-b2", &hc_script);

    let port = free_port();
    let mut cmd = map_cmd(tmp.path(), &hc);
    cmd.env("VESAPA_GALAXY_MAP_DEBOUNCE_MS", "80")
        .env("VESAPA_GALAXY_MAP_POLL_MS", "60000")
        .env("VESAPA_GALAXY_MAP_HEARTBEAT_MS", "250")
        .env("VESAPA_GALAXY_MAP_IDLE_MS", "400")
        .env("VESAPA_GALAXY_MAP_RETRY_MS", "150")
        .arg("--port")
        .arg(port.to_string())
        .arg("--no-open");
    let out = run_output(cmd);
    assert!(out.status.success());

    let rec = read_server_record(tmp.path());
    let server_pid = rec["pid"].as_u64().unwrap() as u32;
    let _guard = PidCleanupGuard { pid: server_pid };
    let token = rec["token"].as_str().unwrap();

    let (_resp, cookie) = exchange_token_for_cookie(port, token);
    let mut sse = connect_sse(port, &cookie);

    // 1. Initial full state arrives on connect and never leaks raw prompts.
    let (ev1, data1) = read_sse_frame(&mut sse, Duration::from_secs(3)).expect("initial state");
    assert_eq!(ev1, "state");
    assert!(!data1.contains(secret_prompt));
    let parsed1: Value = serde_json::from_str(&data1).unwrap();
    assert_eq!(parsed1["workers"][0]["slug"], "worker-a");
    assert_eq!(parsed1["workers"][0]["state"], "working");

    // The server assigns and remembers the names; `--json` then shows them.
    assert_eq!(parsed1["projects"][0]["id"], "demo");
    assert_eq!(parsed1["projects"][0]["planet"], "Saturno");
    assert_eq!(parsed1["workers"][0]["alias"], "Titán");
    let names_file = tmp.path().join("data/map-names.json");
    let names = fs::read_to_string(&names_file).unwrap();
    let json_out = run_map_json(
        tmp.path(),
        &write_executable(
            tmp.path(),
            "stub-hc-b2-once",
            &format!("#!/usr/bin/env sh\ncat \"{}\"\n", snap_file.display()),
        ),
    );
    let json_state: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(json_state["workers"][0]["alias"], "Titán");
    assert_eq!(fs::read_to_string(&names_file).unwrap(), names);

    // 2. Trigger a change line WITHOUT changing snapshot -> must NOT push a duplicate `state`.
    fs::write(&change_trigger, "noop-1").unwrap();
    let mut got_heartbeat = false;
    let deadline = Instant::now() + Duration::from_millis(700);
    while Instant::now() < deadline {
        if let Some((ev, data)) = read_sse_frame(&mut sse, Duration::from_millis(350)) {
            assert_ne!(
                ev, "state",
                "unchanged state (only generated_at differs) must not be pushed again: {data}"
            );
            if ev.starts_with(':') {
                got_heartbeat = true;
            }
        }
    }
    assert!(got_heartbeat, "expected SSE heartbeat comment");

    // 3. Update snapshot AND trigger change line -> new state arrives over SSE.
    let snap_v2 = serde_json::json!({
        "seq": 2,
        "terminals": [{
            "address": "t1",
            "name": "worker-a",
            "labels": {"galaxy": "1", "repo": "demo", "role": "worker", "runtime": "agy"},
            "state": "live",
            "status": {"app": "antigravity", "state": "blocked", "kind": "permission", "msg": "Run cargo test?"},
            "turn": 2,
            "argv": ["agy", "-i", secret_prompt]
        }]
    });
    fs::write(&snap_file, format!("{snap_v2}\n")).unwrap();
    fs::write(&change_trigger, "changed-2").unwrap();

    let mut received_v2 = None;
    let deadline2 = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline2 {
        if let Some((ev, data)) = read_sse_frame(&mut sse, Duration::from_secs(1)) {
            assert!(!data.contains(secret_prompt));
            if ev == "state" {
                received_v2 = Some(data);
                break;
            }
        }
    }
    let v2_str = received_v2.expect("expected updated SSE state event");
    let parsed2: Value = serde_json::from_str(&v2_str).unwrap();
    assert_eq!(parsed2["workers"][0]["state"], "needs");
    assert_eq!(parsed2["workers"][0]["ask"], "permission");
    assert_eq!(parsed2["workers"][0]["message"], "Run cargo test?");

    // 4. `hc events` exits -> client gets `source` event with available=false, then recovers.
    fs::write(&kill_stream_flag, "1").unwrap();
    let mut saw_unavailable = false;
    let deadline3 = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline3 {
        if let Some((ev, data)) = read_sse_frame(&mut sse, Duration::from_secs(1))
            && ev == "source"
        {
            let v: Value = serde_json::from_str(&data).unwrap();
            if v["available"] == false {
                saw_unavailable = true;
                break;
            }
        }
    }
    assert!(
        saw_unavailable,
        "expected source available=false event when hc events ends"
    );

    fs::remove_file(&kill_stream_flag).unwrap();
    let mut saw_recovered = false;
    let deadline4 = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline4 {
        if let Some((ev, data)) = read_sse_frame(&mut sse, Duration::from_secs(1))
            && ev == "source"
        {
            let v: Value = serde_json::from_str(&data).unwrap();
            if v["available"] == true {
                saw_recovered = true;
                break;
            }
        }
    }
    assert!(
        saw_recovered,
        "expected source available=true event after hc events recovers"
    );

    drop(sse);
    assert!(wait_until(Duration::from_secs(4), || !proc_alive(
        server_pid
    )));
}

#[test]
fn test_map_b3_security_headers_auth_host_origin_limits_connections_and_open() {
    let tmp = TempDir::new().unwrap();
    let herdr_log = tmp.path().join("herdr.log");
    let hypr_log = tmp.path().join("hypr.log");

    let snap = serde_json::json!({
        "seq": 1,
        "terminals": [
            {
                "address": "t10",
                "name": "live-worker",
                "labels": {"galaxy": "1", "repo": "demo", "role": "worker", "runtime": "agy"},
                "state": "live",
                "status": {"app": "antigravity", "state": "working"},
                "turn": 1
            },
            {
                "address": "t11",
                "name": "dead-worker",
                "labels": {"galaxy": "1", "repo": "demo", "role": "worker", "runtime": "agy"},
                "state": "finished",
                "turn": 1
            }
        ]
    });
    let hc = write_executable(
        tmp.path(),
        "stub-hc-b3",
        &format!(
            "#!/usr/bin/env sh\nprintf '%s\\n' '{}'\nexec sleep 60\n",
            snap
        ),
    );
    let herdr = write_executable(
        tmp.path(),
        "stub-herdr-b3",
        &format!(
            r#"#!/usr/bin/env sh
printf '%s|%s|%s\n' "$1" "$2" "$3" >> "{log}"
if [ "$2" = "pane.focus" ]; then
  printf '%s\n' '{{"error":"no pane"}}'
  exit 0
fi
printf '%s\n' '{{"ok":true}}'
"#,
            log = herdr_log.display()
        ),
    );
    let hypr = write_executable(
        tmp.path(),
        "stub-hypr-b3",
        &format!(
            "#!/usr/bin/env sh\nprintf '%s\\n' \"$*\" >> \"{}\"\necho ok\n",
            hypr_log.display()
        ),
    );

    let port = free_port();
    let mut cmd = map_cmd(tmp.path(), &hc);
    cmd.env("VESAPA_GALAXY_MAP_STARTUP_MS", "30000")
        .env("VESAPA_GALAXY_MAP_IDLE_MS", "15000")
        .arg("--port")
        .arg(port.to_string())
        .arg("--no-open")
        .arg("--herdr-app-bin")
        .arg(&herdr)
        .arg("--hyprctl-bin")
        .arg(&hypr);
    let out = run_output(cmd);
    assert!(out.status.success());

    let rec = read_server_record(tmp.path());
    let server_pid = rec["pid"].as_u64().unwrap() as u32;
    let _guard = PidCleanupGuard { pid: server_pid };
    let token = rec["token"].as_str().unwrap();

    // 1. Missing or wrong token rejected on `/`, assets, `/events`, `/open`.
    for raw in [
        format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        format!(
            "GET /?k=wrongtoken HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
        format!(
            "GET /shared/galaxy.js HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
        format!(
            "GET /shared/galaxy.js?k={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
        format!(
            "GET /events?k={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
        format!(
            "POST /open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 22\r\nConnection: close\r\n\r\n{{\"slug\":\"live-worker\"}}"
        ),
    ] {
        let resp = send_raw_http(port, raw.as_bytes());
        assert!(
            resp.starts_with("HTTP/1.1 403 "),
            "expected 403 for unauthenticated request:\n{raw}\ngot:\n{resp}"
        );
    }

    // 2. Bad Host rejected even with valid token or cookie.
    let bad_host = send_raw_http(
        port,
        format!("GET /?k={token} HTTP/1.1\r\nHost: evil.com:{port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    );
    assert!(bad_host.starts_with("HTTP/1.1 403 "));

    // 3. Valid `?k=<token>` sets HttpOnly SameSite=Strict cookie, redirects to `/`, and includes security headers.
    let (auth_resp, cookie) = exchange_token_for_cookie(port, token);
    assert!(auth_resp.starts_with("HTTP/1.1 302 "));
    assert!(auth_resp.contains("Location: /"));
    assert!(auth_resp.contains("HttpOnly"));
    assert!(auth_resp.contains("SameSite=Strict"));
    assert!(auth_resp.contains("Content-Security-Policy: default-src 'none'; script-src 'self'"));
    assert!(auth_resp.contains("X-Content-Type-Options: nosniff"));
    assert!(auth_resp.contains("Referrer-Policy: no-referrer"));
    assert!(auth_resp.contains("Cache-Control: no-store"));
    assert!(!cookie.is_empty());

    // 4. Cookie grants access to `/` and assets; unknown routes are 404, wrong methods are 405.
    let page_resp = send_raw_http(
        port,
        format!("GET / HTTP/1.1\r\nHost: localhost:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    );
    assert!(page_resp.starts_with("HTTP/1.1 200 "));
    assert!(page_resp.contains("<title>Galaxia de agentes</title>"));
    assert!(page_resp.contains("data-live=\"1\""));
    assert!(!page_resp.contains("shared/data.js"));

    // The 3D sky is one more file of the page: whole, under the same policy, and only with the cookie.
    let sky = |cookie: &str| {
        send_raw_http(
            port,
            format!("GET /3d/galaxy3d.js HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{cookie}Connection: close\r\n\r\n")
                .as_bytes(),
        )
    };
    let sky_resp = sky(&format!("Cookie: {cookie}\r\n"));
    assert!(sky_resp.starts_with("HTTP/1.1 200 "));
    assert!(sky_resp.contains("Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; frame-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n"));
    assert!(sky_resp.ends_with(include_str!("../web/map/3d/galaxy3d.js")));
    assert!(sky("").starts_with("HTTP/1.1 403 "));

    let not_found = send_raw_http(
        port,
        format!("GET /nope HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    );
    assert!(not_found.starts_with("HTTP/1.1 404 "));

    let method_not_allowed = send_raw_http(
        port,
        format!("GET /open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    );
    assert!(method_not_allowed.starts_with("HTTP/1.1 405 "));

    // 5. POST /open checks Origin, Content-Type, unknown slug, non-live slug, and valid live slug.
    let bad_origin = send_raw_http(
        port,
        format!("POST /open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://evil.com\r\nContent-Type: application/json\r\nContent-Length: 22\r\nConnection: close\r\n\r\n{{\"slug\":\"live-worker\"}}")
            .as_bytes(),
    );
    assert!(bad_origin.starts_with("HTTP/1.1 403 "));

    let missing_origin = send_raw_http(
        port,
        format!("POST /open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: 22\r\nConnection: close\r\n\r\n{{\"slug\":\"live-worker\"}}")
            .as_bytes(),
    );
    assert!(missing_origin.starts_with("HTTP/1.1 403 "));

    let bad_ct = send_raw_http(
        port,
        format!("POST /open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: text/plain\r\nContent-Length: 22\r\nConnection: close\r\n\r\n{{\"slug\":\"live-worker\"}}")
            .as_bytes(),
    );
    assert!(bad_ct.starts_with("HTTP/1.1 415 "));

    let unknown_slug = send_raw_http(
        port,
        format!("POST /open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 18\r\nConnection: close\r\n\r\n{{\"slug\":\"unknown\"}}")
            .as_bytes(),
    );
    assert!(unknown_slug.starts_with("HTTP/1.1 404 "));

    let dead_slug = send_raw_http(
        port,
        format!("POST /open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 22\r\nConnection: close\r\n\r\n{{\"slug\":\"dead-worker\"}}")
            .as_bytes(),
    );
    assert!(dead_slug.starts_with("HTTP/1.1 409 "));
    assert!(
        !herdr_log.exists(),
        "herdr-app must not be called for non-live slug"
    );

    let ok_open = send_raw_http(
        port,
        format!("POST /open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 22\r\nConnection: close\r\n\r\n{{\"slug\":\"live-worker\"}}")
            .as_bytes(),
    );
    assert!(ok_open.starts_with("HTTP/1.1 200 "), "got:\n{ok_open}");
    assert!(ok_open.contains(r#"{"ok":true}"#));
    let h_log = fs::read_to_string(&herdr_log).unwrap();
    assert!(h_log.contains(r#"do|pane.focus|{"terminal":"t10"}"#));
    assert!(h_log.contains(r#"do|terminal.peek|{"terminal":"t10"}"#));
    let hypr_calls = fs::read_to_string(&hypr_log).unwrap();
    assert!(hypr_calls.contains(r#"dispatch hl.dsp.focus({ window = "class:herdr-app" })"#));

    // 6. Oversized headers (> 8 KiB), oversized body (> 4 KiB), and malformed request.
    let huge_hdr = format!(
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nX-Big: {}\r\n\r\n",
        "x".repeat(9000)
    );
    let huge_hdr_resp = send_raw_http(port, huge_hdr.as_bytes());
    assert!(
        huge_hdr_resp.starts_with("HTTP/1.1 431 "),
        "got:\n{huge_hdr_resp}"
    );

    let huge_body_hdr = format!(
        "POST /open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 5000\r\nConnection: close\r\n\r\n"
    );
    let huge_body_resp = send_raw_http(port, huge_body_hdr.as_bytes());
    assert!(
        huge_body_resp.starts_with("HTTP/1.1 413 "),
        "got:\n{huge_body_resp}"
    );

    let malformed_resp = send_raw_http(port, b"NOT A VALID REQUEST\r\n\r\n");
    assert!(
        malformed_resp.starts_with("HTTP/1.1 400 "),
        "got:\n{malformed_resp}"
    );

    // 7. Connection cap: hold > 32 idle TCP sockets open, verify excess gets 503 without blocking,
    //    then drop them and verify server stays healthy.
    let mut held = Vec::new();
    for _ in 0..32 {
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        held.push(s);
    }
    // Give the accept loop a moment to accept all 32 sockets.
    thread::sleep(Duration::from_millis(120));
    let overflow_resp = send_raw_http(
        port,
        format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    );
    assert!(
        overflow_resp.starts_with("HTTP/1.1 503 "),
        "expected 503 when connection cap reached, got:\n{overflow_resp}"
    );
    drop(held);
    thread::sleep(Duration::from_millis(100));

    // Server must still respond normally after all hostile/overflow traffic.
    let still_ok = send_raw_http(
        port,
        format!("GET /page.js HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    );
    assert!(still_ok.starts_with("HTTP/1.1 200 "));
}

#[test]
fn test_map_slow_trickle_client_hits_total_request_deadline() {
    let tmp = TempDir::new().unwrap();
    let hc = write_executable(
        tmp.path(),
        "stub-hc-slow",
        "#!/usr/bin/env sh\nprintf '%s\\n' '{\"seq\":1,\"terminals\":[]}'\nexec sleep 60\n",
    );

    let port = free_port();
    let mut cmd = map_cmd(tmp.path(), &hc);
    cmd.env("VESAPA_GALAXY_MAP_REQ_TIMEOUT_MS", "350")
        .env("VESAPA_GALAXY_MAP_STARTUP_MS", "15000")
        .arg("--port")
        .arg(port.to_string())
        .arg("--no-open");
    let out = run_output(cmd);
    assert!(out.status.success());

    let rec = read_server_record(tmp.path());
    let server_pid = rec["pid"].as_u64().unwrap() as u32;
    let _guard = PidCleanupGuard { pid: server_pid };

    // Trickle 1 byte every 60ms (much faster than the 350ms per-read timeout,
    // but slower than the 350ms total deadline across headers + body).
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(1)))
        .unwrap();

    let payload = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Slow: ");
    let start = Instant::now();
    for b in payload.as_bytes() {
        if stream.write_all(&[*b]).is_err() {
            break;
        }
        let _ = stream.flush();
        thread::sleep(Duration::from_millis(60));
        if start.elapsed() > Duration::from_millis(900) {
            break;
        }
    }

    let mut resp_buf = Vec::new();
    let _ = stream.read_to_end(&mut resp_buf);
    let elapsed = start.elapsed();
    let resp = String::from_utf8_lossy(&resp_buf);
    assert!(
        resp.starts_with("HTTP/1.1 408 "),
        "expected 408 Request Timeout for slow trickle client, got:\n{resp}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "slow trickle client held connection too long: {elapsed:?}"
    );
}

#[test]
fn test_map_hanging_hc_snapshot_times_out_and_server_still_exits() {
    let tmp = TempDir::new().unwrap();
    let hc_pids_log = tmp.path().join("hang-hc.pids");
    // Stub `hc events` that never prints its first line and never exits on its own.
    let hc = write_executable(
        tmp.path(),
        "stub-hc-hang",
        &format!(
            "#!/usr/bin/env sh\necho $$ >> \"{}\"\nexec sleep 60\n",
            hc_pids_log.display()
        ),
    );

    let port = free_port();
    let mut cmd = map_cmd(tmp.path(), &hc);
    cmd.env("VESAPA_GALAXY_MAP_SNAPSHOT_TIMEOUT_MS", "250")
        .env("VESAPA_GALAXY_MAP_STARTUP_MS", "600")
        .env("VESAPA_GALAXY_MAP_POLL_MS", "200")
        .arg("--port")
        .arg(port.to_string())
        .arg("--no-open");

    let start = Instant::now();
    let out = run_output(cmd);
    assert!(
        out.status.success(),
        "server should still start cleanly even when hc events hangs:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "startup hung waiting for hc events: {:?}",
        start.elapsed()
    );

    let rec = read_server_record(tmp.path());
    let server_pid = rec["pid"].as_u64().unwrap() as u32;
    let _guard = PidCleanupGuard { pid: server_pid };

    // Server must still exit promptly on startup timeout (never stuck in refresher join).
    assert!(
        wait_until(Duration::from_secs(4), || !proc_alive(server_pid)),
        "server {server_pid} failed to exit when hc events hangs"
    );
    assert!(
        wait_until(Duration::from_secs(2), || !tmp
            .path()
            .join("data/map-server.json")
            .exists()),
        "map-server.json was not removed on exit"
    );

    for line in fs::read_to_string(&hc_pids_log).unwrap_or_default().lines() {
        if let Ok(hc_pid) = line.trim().parse::<u32>() {
            assert!(
                wait_until(Duration::from_secs(2), || !proc_alive(hc_pid)),
                "hanging hc events process {hc_pid} was left behind"
            );
        }
    }
}

#[test]
fn test_map_concurrent_launches_serialize_and_share_single_server() {
    for use_ephemeral_port in [false, true] {
        let tmp = TempDir::new().unwrap();
        let hc = write_executable(
            tmp.path(),
            "stub-hc-concurrent",
            "#!/usr/bin/env sh\nprintf '%s\\n' '{\"seq\":1,\"terminals\":[]}'\nexec sleep 60\n",
        );

        let port_arg = if use_ephemeral_port { 0 } else { free_port() };

        // Hold read lock on STUB_EXEC_LOCK while spawning both processes simultaneously.
        let mut cmd_a = map_cmd(tmp.path(), &hc);
        cmd_a
            .env("VESAPA_GALAXY_MAP_STARTUP_MS", "20000")
            .arg("--port")
            .arg(port_arg.to_string())
            .arg("--no-open");
        let mut cmd_b = map_cmd(tmp.path(), &hc);
        cmd_b
            .env("VESAPA_GALAXY_MAP_STARTUP_MS", "20000")
            .arg("--port")
            .arg(port_arg.to_string())
            .arg("--no-open");

        let (child_a, child_b) = {
            let _read_guard = STUB_EXEC_LOCK.read().unwrap();
            let a = cmd_a
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let b = cmd_b
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            (a, b)
        };

        let out_a = child_a.wait_with_output().unwrap();
        let out_b = child_b.wait_with_output().unwrap();

        assert!(
            out_a.status.success(),
            "first concurrent launch (ephemeral={use_ephemeral_port}) failed:\n{}",
            String::from_utf8_lossy(&out_a.stderr)
        );
        assert!(
            out_b.status.success(),
            "second concurrent launch (ephemeral={use_ephemeral_port}) failed:\n{}",
            String::from_utf8_lossy(&out_b.stderr)
        );

        let url_a = String::from_utf8_lossy(&out_a.stdout).trim().to_string();
        let url_b = String::from_utf8_lossy(&out_b.stdout).trim().to_string();
        assert_eq!(
            url_a, url_b,
            "both concurrent launches must reuse the same server URL (ephemeral={use_ephemeral_port})"
        );

        let rec = read_server_record(tmp.path());
        let server_pid = rec["pid"].as_u64().unwrap() as u32;
        let _guard = PidCleanupGuard { pid: server_pid };
        let actual_port = rec["port"].as_u64().unwrap() as u16;
        let token = rec["token"].as_str().unwrap();
        assert_eq!(url_a, format!("http://127.0.0.1:{actual_port}/?k={token}"));
        assert!(proc_alive(server_pid));

        // Lock file must have mode 0600 and must NEVER be inherited by the detached server.
        let lock_path = tmp.path().join("data/map-server.lock");
        let lock_mode = fs::metadata(&lock_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(lock_mode, 0o600, "map-server.lock must be mode 0600");

        let lock_canon = fs::canonicalize(&lock_path).unwrap();
        let fd_dir = format!("/proc/{server_pid}/fd");
        for entry in fs::read_dir(&fd_dir).unwrap().flatten() {
            if let Ok(target) = fs::read_link(entry.path()) {
                assert_ne!(
                    target, lock_canon,
                    "detached server {server_pid} must not inherit map-server.lock fd"
                );
            }
        }
    }
}

#[test]
fn test_map_replaces_the_server_of_another_build_and_never_signals_a_stranger() {
    let tmp = TempDir::new().unwrap();
    let hc = write_executable(
        tmp.path(),
        "stub-hc-build",
        "#!/usr/bin/env sh\nprintf '%s\\n' '{\"seq\":1,\"terminals\":[]}'\nexec sleep 60\n",
    );
    let port = free_port();
    let start = || {
        let mut cmd = map_cmd(tmp.path(), &hc);
        cmd.env("VESAPA_GALAXY_MAP_STARTUP_MS", "30000")
            .arg("--port")
            .arg(port.to_string())
            .arg("--no-open");
        let out = run_output(cmd);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        read_server_record(tmp.path())
    };
    let pid_of = |rec: &Value| rec["pid"].as_u64().unwrap() as u32;
    let record_path = tmp.path().join("data/map-server.json");

    let first = start();
    let _g1 = PidCleanupGuard {
        pid: pid_of(&first),
    };
    let build = first["build"].as_str().unwrap().to_string();
    assert_eq!(pid_of(&start()), pid_of(&first), "same build is reused");

    // Healthy, but from another build: it is stopped and replaced on the same port.
    let mut other = first.clone();
    other["build"] = Value::from("1:2:3.0");
    fs::write(&record_path, other.to_string()).unwrap();
    let second = start();
    let _g2 = PidCleanupGuard {
        pid: pid_of(&second),
    };
    assert_ne!(pid_of(&second), pid_of(&first));
    assert!(!proc_alive(pid_of(&first)), "the old server is gone");
    assert_eq!(second["build"], build.as_str());
    assert_eq!(second["port"], port);

    // Records written before this field existed count as another build.
    let mut old = second.clone();
    old.as_object_mut().unwrap().remove("build");
    fs::write(&record_path, old.to_string()).unwrap();
    let third = start();
    let _g3 = PidCleanupGuard {
        pid: pid_of(&third),
    };
    assert_ne!(pid_of(&third), pid_of(&second));
    assert!(!proc_alive(pid_of(&second)));

    // The recorded token does not open the server on that port, so the recorded pid is not proven
    // to be ours: nobody gets a signal.
    let mut stranger = Command::new("sleep").arg("30").spawn().unwrap();
    let mut fake = third.clone();
    fake["pid"] = Value::from(stranger.id());
    fake["token"] = Value::from("f".repeat(64));
    fake["build"] = Value::from("1:2:3.0");
    fs::write(&record_path, fake.to_string()).unwrap();
    let mut cmd = map_cmd(tmp.path(), &hc);
    cmd.arg("--port").arg(port.to_string()).arg("--no-open");
    let out = run_output(cmd);
    let untouched = stranger.try_wait().unwrap().is_none();
    let _ = stranger.kill();
    let _ = stranger.wait();
    assert!(untouched, "a process that is not our server was signalled");
    assert!(!out.status.success(), "the port is still taken");
    assert!(proc_alive(pid_of(&third)));
}

#[test]
fn test_map_sse_pushes_progress_label_updates() {
    let tmp = TempDir::new().unwrap();
    let snap_file = tmp.path().join("snapshot.json");
    let trigger_file = tmp.path().join("trigger.txt");

    let make_snap = |seq: u64, progress: Option<&str>| {
        let mut labels = serde_json::json!({
            "galaxy": "1",
            "repo": "demo",
            "role": "worker",
            "runtime": "agy"
        });
        if let Some(p) = progress {
            labels["progress"] = Value::from(p);
        }
        serde_json::json!({
            "seq": seq,
            "terminals": [{
                "address": "t1",
                "name": "worker-steps",
                "labels": labels,
                "state": "live",
                "status": {"app": "antigravity", "state": "working"},
                "turn": 2
            }]
        })
    };

    fs::write(&snap_file, format!("{}\n", make_snap(1, None))).unwrap();

    let hc_script = format!(
        r#"#!/usr/bin/env sh
set -eu
cat "{snap}"
last=""
while true; do
  if [ -f "{trig}" ]; then
    cur=$(cat "{trig}")
    if [ "$cur" != "$last" ]; then
      last="$cur"
      printf '{{"seq":2,"event":"labels","terminal":"t1"}}\n'
    fi
  fi
  sleep 0.05
done
"#,
        snap = snap_file.display(),
        trig = trigger_file.display(),
    );
    let hc = write_executable(tmp.path(), "stub-hc-progress", &hc_script);

    let port = free_port();
    let mut cmd = map_cmd(tmp.path(), &hc);
    cmd.env("VESAPA_GALAXY_MAP_DEBOUNCE_MS", "60")
        .env("VESAPA_GALAXY_MAP_POLL_MS", "60000")
        .env("VESAPA_GALAXY_MAP_IDLE_MS", "400")
        .arg("--port")
        .arg(port.to_string())
        .arg("--no-open");
    assert!(run_output(cmd).status.success());

    let rec = read_server_record(tmp.path());
    let _guard = PidCleanupGuard {
        pid: rec["pid"].as_u64().unwrap() as u32,
    };
    let (_resp, cookie) = exchange_token_for_cookie(port, rec["token"].as_str().unwrap());
    let mut sse = connect_sse(port, &cookie);

    let (ev, data) = read_sse_frame(&mut sse, Duration::from_secs(3)).expect("initial state");
    assert_eq!(ev, "state");
    let v1: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(v1["workers"][0]["steps"], Value::Null);
    assert_eq!(v1["workers"][0]["state"], "working");

    // Helper to wait for the next `state` SSE event (skipping heartbeat comments).
    let next_state = |reader: &mut BufReader<TcpStream>| -> Value {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Some((e, d)) = read_sse_frame(reader, Duration::from_secs(1))
                && e == "state"
            {
                return serde_json::from_str(&d).unwrap();
            }
        }
        panic!("timed out waiting for SSE state event");
    };

    // Label changes to progress=3/7 -> pushed to open page
    fs::write(&snap_file, format!("{}\n", make_snap(2, Some("3/7")))).unwrap();
    fs::write(&trigger_file, "step-3").unwrap();
    let v2 = next_state(&mut sse);
    assert_eq!(v2["workers"][0]["steps"], serde_json::json!([3, 7]));
    assert_eq!(v2["workers"][0]["state"], "working");

    // Label changes to progress=7/7 -> still working, not review
    fs::write(&snap_file, format!("{}\n", make_snap(3, Some("7/7")))).unwrap();
    fs::write(&trigger_file, "step-7").unwrap();
    let v3 = next_state(&mut sse);
    assert_eq!(v3["workers"][0]["steps"], serde_json::json!([7, 7]));
    assert_eq!(v3["workers"][0]["state"], "working");
}

#[test]
fn test_map_verifiers_expose_reviews_and_receive_probe_aliases() {
    let tmp = TempDir::new().unwrap();
    let snap = serde_json::json!({
        "seq": 1,
        "terminals": [
            {
                "address": "t1",
                "name": "feat-impl",
                "labels": {
                    "galaxy": "1",
                    "repo": "vesapa-galaxy",
                    "role": "worker",
                    "runtime": "agy",
                    "progress": "3/7"
                },
                "state": "live",
                "status": {"app": "antigravity", "state": "working"},
                "turn": 2
            },
            {
                "address": "t2",
                "name": "verify-feat",
                "labels": {
                    "galaxy": "1",
                    "repo": "vesapa-galaxy",
                    "role": "worker",
                    "runtime": "agy",
                    "reviews": "feat-impl",
                    "progress": "2/4"
                },
                "state": "live",
                "status": {"app": "antigravity", "state": "working"},
                "turn": 1
            }
        ]
    });
    let snap_file = tmp.path().join("snapshot.json");
    fs::write(&snap_file, format!("{snap}\n")).unwrap();
    let hc = write_executable(
        tmp.path(),
        "stub-hc-verifiers",
        &format!(
            "#!/usr/bin/env sh\ncat \"{}\"\nexec sleep 60\n",
            snap_file.display()
        ),
    );

    let port = free_port();
    let mut cmd = map_cmd(tmp.path(), &hc);
    cmd.env("VESAPA_GALAXY_MAP_IDLE_MS", "400")
        .arg("--port")
        .arg(port.to_string())
        .arg("--no-open");
    assert!(run_output(cmd).status.success());

    let rec = read_server_record(tmp.path());
    let _guard = PidCleanupGuard {
        pid: rec["pid"].as_u64().unwrap() as u32,
    };
    let (_resp, cookie) = exchange_token_for_cookie(port, rec["token"].as_str().unwrap());
    let mut sse = connect_sse(port, &cookie);
    let (ev, data) = read_sse_frame(&mut sse, Duration::from_secs(3)).expect("initial state");
    assert_eq!(ev, "state");
    let state: Value = serde_json::from_str(&data).unwrap();
    let by_slug: std::collections::HashMap<&str, &Value> = state["workers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| (w["slug"].as_str().unwrap(), w))
        .collect();

    assert_eq!(state["projects"][0]["planet"], "Saturno");
    assert_eq!(by_slug["feat-impl"]["alias"], "Titán");
    assert_eq!(by_slug["feat-impl"]["steps"], serde_json::json!([3, 7]));
    assert_eq!(by_slug["feat-impl"]["reviews"], Value::Null);
    assert_eq!(by_slug["verify-feat"]["alias"], "Cassini");
    assert_eq!(by_slug["verify-feat"]["reviews"], "feat-impl");
    assert_eq!(by_slug["verify-feat"]["steps"], serde_json::json!([2, 4]));

    // `map --json` also exposes `reviews`, `steps`, and the saved probe alias
    let once_hc = write_executable(
        tmp.path(),
        "stub-hc-verifiers-once",
        &format!("#!/usr/bin/env sh\ncat \"{}\"\n", snap_file.display()),
    );
    let out = run_map_json(tmp.path(), &once_hc);
    assert!(out.status.success());
    let json_state: Value = serde_json::from_slice(&out.stdout).unwrap();
    let json_by_slug: std::collections::HashMap<&str, &Value> = json_state["workers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| (w["slug"].as_str().unwrap(), w))
        .collect();
    assert_eq!(json_by_slug["verify-feat"]["reviews"], "feat-impl");
    assert_eq!(json_by_slug["verify-feat"]["alias"], "Cassini");
    assert_eq!(
        json_by_slug["verify-feat"]["steps"],
        serde_json::json!([2, 4])
    );
}

/// Starts a map server on a free port with `env` and returns `(port, pid, token)`.
fn start_server(tmp: &Path, hc: &Path, env: &[(&str, &str)]) -> (u16, u32, String) {
    let port = free_port();
    let mut cmd = map_cmd(tmp, hc);
    for (key, value) in env {
        cmd.env(key, value);
    }
    cmd.arg("--port").arg(port.to_string()).arg("--no-open");
    let out = run_output(cmd);
    assert!(
        out.status.success(),
        "map launch failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rec = read_server_record(tmp);
    (
        port,
        rec["pid"].as_u64().unwrap() as u32,
        rec["token"].as_str().unwrap().to_string(),
    )
}

fn quiet_hc(tmp: &Path) -> PathBuf {
    write_executable(
        tmp,
        "stub-hc-quiet",
        "#!/usr/bin/env sh\nprintf '%s\\n' '{\"seq\":1,\"terminals\":[]}'\nexec sleep 60\n",
    )
}

#[test]
fn test_map_reuse_and_token_exchange_restart_the_idle_clock() {
    let tmp = TempDir::new().unwrap();
    let hc = quiet_hc(tmp.path());
    let (port, pid, token) = start_server(
        tmp.path(),
        &hc,
        &[
            ("VESAPA_GALAXY_MAP_IDLE_MS", "3000"),
            ("VESAPA_GALAXY_MAP_STARTUP_MS", "15000"),
            ("VESAPA_GALAXY_MAP_HEARTBEAT_MS", "100"),
        ],
    );
    let _guard = PidCleanupGuard { pid };
    let (_resp, cookie) = exchange_token_for_cookie(port, &token);

    // The last window closes; 2 s later (of an idle time of 3 s) `vesapa-galaxy map` reuses the server.
    let mut sse = connect_sse(port, &cookie);
    assert!(read_sse_frame(&mut sse, Duration::from_secs(3)).is_some());
    drop(sse);
    let closed = Instant::now();
    thread::sleep(Duration::from_millis(2000));
    let mut reuse = map_cmd(tmp.path(), &hc);
    reuse.arg("--port").arg(port.to_string()).arg("--no-open");
    assert!(run_output(reuse).status.success());
    assert_eq!(
        read_server_record(tmp.path())["pid"].as_u64(),
        Some(pid as u64)
    );

    // The page takes its time to connect: the server must still be there 3.8 s after the window closed.
    thread::sleep(Duration::from_millis(3800).saturating_sub(closed.elapsed()));
    assert!(
        proc_alive(pid),
        "server exited {:?} after the last window closed although it was reused 2 s after",
        closed.elapsed()
    );
    let mut sse = connect_sse(port, &cookie);
    assert!(read_sse_frame(&mut sse, Duration::from_secs(3)).is_some());
    drop(sse);

    // Same with only the token exchange `GET /?k=`, which is what the new window does first.
    let closed = Instant::now();
    thread::sleep(Duration::from_millis(2000));
    let (resp, _) = exchange_token_for_cookie(port, &token);
    assert!(resp.starts_with("HTTP/1.1 302 "), "{resp}");
    thread::sleep(Duration::from_millis(3800).saturating_sub(closed.elapsed()));
    assert!(
        proc_alive(pid),
        "server exited {:?} after the last window closed although the token was exchanged 2 s after",
        closed.elapsed()
    );
    let mut sse = connect_sse(port, &cookie);
    assert!(read_sse_frame(&mut sse, Duration::from_secs(3)).is_some());
}

#[test]
fn test_map_server_notices_a_closed_stream_at_once() {
    let tmp = TempDir::new().unwrap();
    let hc = quiet_hc(tmp.path());
    // The default heartbeat (10 s): the end of the stream must not wait for it.
    let (port, pid, token) = start_server(
        tmp.path(),
        &hc,
        &[
            ("VESAPA_GALAXY_MAP_IDLE_MS", "300"),
            ("VESAPA_GALAXY_MAP_STARTUP_MS", "15000"),
        ],
    );
    let _guard = PidCleanupGuard { pid };
    let (_resp, cookie) = exchange_token_for_cookie(port, &token);
    let mut sse = connect_sse(port, &cookie);
    assert!(read_sse_frame(&mut sse, Duration::from_secs(3)).is_some());
    drop(sse);
    let closed = Instant::now();
    assert!(
        wait_until(Duration::from_secs(3), || !proc_alive(pid)),
        "server still alive {:?} after its only window closed (idle time 300 ms)",
        closed.elapsed()
    );
}

#[test]
fn test_map_cookie_name_carries_the_port() {
    let tmp = TempDir::new().unwrap();
    let hc = quiet_hc(tmp.path());
    let (port, pid, token) = start_server(
        tmp.path(),
        &hc,
        &[("VESAPA_GALAXY_MAP_STARTUP_MS", "15000")],
    );
    let _guard = PidCleanupGuard { pid };
    let (_resp, cookie) = exchange_token_for_cookie(port, &token);
    assert_eq!(cookie, format!("vesapa_galaxy_map_{port}={token}"));

    // The cookie of a server on another port, even with the right token, is not ours.
    let other = format!(
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: vesapa_galaxy_map_{}={token}\r\nConnection: close\r\n\r\n",
        port.wrapping_add(1)
    );
    let resp = send_raw_http(port, other.as_bytes());
    assert!(resp.starts_with("HTTP/1.1 403 "), "{resp}");
    let ours = format!(
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
    );
    let resp = send_raw_http(port, ours.as_bytes());
    assert!(resp.starts_with("HTTP/1.1 200 "), "{resp}");
}

#[test]
fn test_map_burst_of_hc_lines_gives_one_refresh() {
    let tmp = TempDir::new().unwrap();
    let calls = tmp.path().join("hc-calls.log");
    let go = tmp.path().join("go");
    // Every `hc events` logs itself and prints its snapshot. When `go` appears, the long stream
    // prints 15 change lines 50 ms apart: one burst of 750 ms.
    let hc = write_executable(
        tmp.path(),
        "stub-hc-burst",
        &format!(
            r#"#!/usr/bin/env sh
echo call >> "{calls}"
printf '%s\n' '{{"seq":1,"terminals":[]}}'
while [ ! -f "{go}" ]; do sleep 0.02; done
i=0
while [ $i -lt 15 ]; do
  printf '%s\n' '{{"seq":2}}'
  i=$((i + 1))
  sleep 0.05
done
exec sleep 60
"#,
            calls = calls.display(),
            go = go.display()
        ),
    );
    let (_port, pid, _token) = start_server(
        tmp.path(),
        &hc,
        &[
            ("VESAPA_GALAXY_MAP_STARTUP_MS", "15000"),
            ("VESAPA_GALAXY_MAP_POLL_MS", "60000"),
            ("VESAPA_GALAXY_MAP_DEBOUNCE_MS", "250"),
        ],
    );
    let _guard = PidCleanupGuard { pid };
    let count = || {
        fs::read_to_string(&calls)
            .map(|s| s.lines().count())
            .unwrap_or(0)
    };
    // The first snapshot, the long stream and the refresh of its first line.
    assert!(wait_until(Duration::from_secs(5), || count() >= 3));
    thread::sleep(Duration::from_millis(500));
    let before = count();

    fs::write(&go, "").unwrap();
    thread::sleep(Duration::from_millis(2500));
    let refreshes = count() - before;
    assert_eq!(
        refreshes, 1,
        "a burst of 15 lines in 750 ms gave {refreshes} refreshes"
    );
}

#[test]
fn test_map_starts_at_once_on_the_same_port_while_the_old_server_waits_for_a_slow_hc() {
    let tmp = TempDir::new().unwrap();
    let slow = tmp.path().join("slow");
    let hc = write_executable(
        tmp.path(),
        "stub-hc-slow",
        &format!(
            "#!/usr/bin/env sh\n[ -e '{}' ] && sleep 3\nprintf '%s\\n' '{{\"seq\":1,\"terminals\":[]}}'\nexec sleep 60\n",
            slow.display()
        ),
    );
    let (port, old_pid, _token) = start_server(
        tmp.path(),
        &hc,
        &[
            ("VESAPA_GALAXY_MAP_STARTUP_MS", "2000"),
            ("VESAPA_GALAXY_MAP_POLL_MS", "200"),
        ],
    );
    let _old = PidCleanupGuard { pid: old_pid };
    fs::write(&slow, "").unwrap();
    // Its idle time is over, and its last refresh still waits for `hc`.
    thread::sleep(Duration::from_millis(2300));
    fs::remove_file(&slow).unwrap();
    assert!(proc_alive(old_pid), "the old server ended too early");

    let started = Instant::now();
    let mut again = map_cmd(tmp.path(), &hc);
    again.arg("--port").arg(port.to_string()).arg("--no-open");
    let out = run_output(again);
    let took = started.elapsed();
    assert!(
        out.status.success(),
        "map failed while the old server was ending:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let record = read_server_record(tmp.path());
    let new_pid = record["pid"].as_u64().unwrap() as u32;
    let _new = PidCleanupGuard { pid: new_pid };
    assert_ne!(new_pid, old_pid);
    assert_eq!(record["port"], port);
    assert!(took < Duration::from_secs(2), "map took {took:?}");
    assert!(proc_alive(old_pid), "the old server did not overlap");

    // The old one ends later and leaves the record of the new one alone.
    assert!(wait_until(Duration::from_secs(8), || !proc_alive(old_pid)));
    assert_eq!(read_server_record(tmp.path()), record);
    let (resp, _) = exchange_token_for_cookie(port, record["token"].as_str().unwrap());
    assert!(resp.starts_with("HTTP/1.1 302 "), "{resp}");
}

#[test]
fn test_map_server_leaves_the_record_of_another_server_alone_when_it_ends() {
    let tmp = TempDir::new().unwrap();
    let hc = quiet_hc(tmp.path());
    let (_port, pid, _token) = start_server(tmp.path(), &hc, &[]);
    let _guard = PidCleanupGuard { pid };
    let mut record = read_server_record(tmp.path());
    record["pid"] = Value::from(pid + 1);
    fs::write(tmp.path().join("data/map-server.json"), record.to_string()).unwrap();

    terminate(pid);
    assert!(wait_until(Duration::from_secs(4), || !proc_alive(pid)));
    assert_eq!(read_server_record(tmp.path()), record);
}

fn terminate(pid: u32) {
    let status = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

/// Times that the threads of `pid` have gone to sleep and been woken up so far.
fn wakeups(pid: u32) -> u64 {
    fs::read_dir(format!("/proc/{pid}/task"))
        .unwrap()
        .filter_map(|task| fs::read_to_string(task.ok()?.path().join("status")).ok())
        .filter_map(|status| {
            let line = status
                .lines()
                .find(|l| l.starts_with("voluntary_ctxt_switches"))?;
            line.split_whitespace().last()?.parse::<u64>().ok()
        })
        .sum()
}

#[test]
fn test_map_server_with_a_quiet_window_sleeps_and_still_ends_at_once_on_sigterm() {
    let tmp = TempDir::new().unwrap();
    let hc = quiet_hc(tmp.path());
    let (port, pid, token) = start_server(tmp.path(), &hc, &[]);
    let _guard = PidCleanupGuard { pid };
    let (_resp, cookie) = exchange_token_for_cookie(port, &token);
    let mut sse = connect_sse(port, &cookie);
    assert!(read_sse_frame(&mut sse, Duration::from_secs(3)).is_some());
    thread::sleep(Duration::from_secs(1));

    let before = wakeups(pid);
    thread::sleep(Duration::from_secs(10));
    let woken = wakeups(pid) - before;
    println!("wakeups in 10 s: {woken}");
    assert!(woken <= 30, "the server woke up {woken} times in 10 s");

    let asked = Instant::now();
    terminate(pid);
    assert!(wait_until(Duration::from_secs(4), || !proc_alive(pid)));
    let took = asked.elapsed();
    println!("ended {took:?} after SIGTERM");
    assert!(took < Duration::from_millis(1500), "took {took:?} to end");
}

#[test]
fn test_map_server_answers_many_waiting_connections_without_delay() {
    let tmp = TempDir::new().unwrap();
    let hc = quiet_hc(tmp.path());
    let (port, pid, token) = start_server(tmp.path(), &hc, &[]);
    let _guard = PidCleanupGuard { pid };
    thread::sleep(Duration::from_millis(300));

    let started = Instant::now();
    let mut waiting: Vec<TcpStream> = (0..20)
        .map(|_| {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let req = format!("GET /?k={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
            s.write_all(req.as_bytes()).unwrap();
            s
        })
        .collect();
    for stream in &mut waiting {
        let mut resp = String::new();
        stream.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 302 "), "{resp}");
    }
    let took = started.elapsed();
    assert!(
        took < Duration::from_millis(900),
        "20 answers took {took:?}"
    );
}

#[test]
fn test_map_server_without_file_descriptors_does_not_spin_and_recovers() {
    let tmp = TempDir::new().unwrap();
    let hc = quiet_hc(tmp.path());
    let port = free_port();
    let serve = map_cmd(tmp.path(), &hc);
    // The same command under `ulimit -n`, which the detached server inherits.
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "ulimit -n 20; exec \"$0\" \"$@\""])
        .arg(serve.get_program())
        .args(serve.get_args())
        .env("VESAPA_GALAXY_MAP_REQ_TIMEOUT_MS", "20000")
        .arg("--port")
        .arg(port.to_string())
        .arg("--no-open");
    for (key, value) in serve.get_envs() {
        match value {
            Some(value) => cmd.env(key, value),
            None => cmd.env_remove(key),
        };
    }
    let out = run_output(cmd);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let record = read_server_record(tmp.path());
    let pid = record["pid"].as_u64().unwrap() as u32;
    let _guard = PidCleanupGuard { pid };

    let held: Vec<TcpStream> = (0..25)
        .map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap())
        .collect();
    let open_files = || {
        fs::read_dir(format!("/proc/{pid}/fd"))
            .map(|d| d.count())
            .unwrap_or(0)
    };
    assert!(
        wait_until(Duration::from_secs(5), || open_files() >= 20),
        "the server still has file descriptors: {}",
        open_files()
    );
    let cpu = || {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let fields: Vec<&str> = stat[stat.rfind(')').unwrap() + 2..].split(' ').collect();
        fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
    };
    let before = cpu();
    thread::sleep(Duration::from_secs(2));
    let ticks = cpu() - before;
    println!("CPU ticks (10 ms) in 2 s without file descriptors: {ticks}");
    assert!(ticks < 50, "the server is spinning: {ticks} ticks in 2 s");

    drop(held);
    thread::sleep(Duration::from_millis(500));
    let (resp, _) = exchange_token_for_cookie(port, record["token"].as_str().unwrap());
    assert!(resp.starts_with("HTTP/1.1 302 "), "{resp}");
}

/// Writes the `meta.json` of a run of `atlas-api`, with `fields` over the usual ones.
fn write_run(tmp: &Path, slug: &str, fields: Value) -> PathBuf {
    let run = tmp.join("data/runs").join(slug);
    fs::create_dir_all(&run).unwrap();
    let mut meta = serde_json::json!({
        "slug": slug,
        "repo_name": "atlas-api",
        "repo_root": "/work/atlas-api",
        "worktree": format!("/work/atlas-api/.orq/{slug}"),
        "branch": format!("orq/{slug}"),
        "runtime": "agy",
        "role": "worker",
        "account": "default",
        "model": null,
        "effort": null,
        "mode": null,
        "hc_address": "t999",
        "hc_name": slug,
        "machine": null,
        "parent_terminal": null,
        "parent_run": null,
        "created_at": "2026-12-17T08:00:00Z",
        "closed_at": null,
        "prompt_file": run.join("prompt.md"),
        "report_file": run.join("report.md"),
        "learnings_file": run.join("learnings.md"),
        "tmp_dir": run.join("tmp")
    });
    for (key, value) in fields.as_object().unwrap() {
        meta[key] = value.clone();
    }
    fs::write(run.join("meta.json"), meta.to_string()).unwrap();
    run
}

#[test]
fn test_map_json_keeps_a_worker_with_its_leader_after_the_leader_terminal_is_removed() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join("config")).unwrap();
    let brain = fs::canonicalize(tmp.path().join("config")).unwrap();
    write_run(
        tmp.path(),
        "lead",
        serde_json::json!({"role": "sub-orchestrator", "hc_address": "t2", "parent_terminal": "t1"}),
    );
    write_run(
        tmp.path(),
        "kid",
        serde_json::json!({"hc_address": "t3", "parent_terminal": "t2", "parent_run": "lead"}),
    );
    let terminal = |address: &str, slug: &str, parent: &str| {
        serde_json::json!({"address": address, "name": slug, "parent": parent, "state": "live", "turn": 1,
            "labels": {"galaxy": "1", "slug": slug, "repo": "atlas-api"},
            "status": {"app": "antigravity", "state": "working"}})
    };
    let central = serde_json::json!({"address": "t1", "name": null, "parent": null, "cwd": brain, "labels": null,
        "state": "live", "turn": 3, "status": {"app": "claude-code", "state": "idle"}});
    let lead = terminal("t2", "lead", "t1");
    let kid = terminal("t3", "kid", "t2");

    for (name, terminals) in [
        ("stub-hc-before", vec![&central, &lead, &kid]),
        ("stub-hc-after", vec![&central, &kid]),
    ] {
        let snapshot = serde_json::json!({"seq": 1, "terminals": terminals});
        let hc = write_executable(
            tmp.path(),
            name,
            &format!("#!/usr/bin/env sh\nprintf '%s\\n' '{snapshot}'\nexec sleep 60\n"),
        );
        let out = run_map_json(tmp.path(), &hc);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let map: Value = serde_json::from_slice(&out.stdout).unwrap();
        let kid = &map["workers"][0];
        let lead = &map["workers"][1];
        assert_eq!(kid["slug"], "kid");
        assert_eq!(lead["central"], "t1", "{name}");
        assert_eq!(kid["parent"], "lead", "{name}");
        assert_eq!(kid["central"], lead["central"], "{name}");
    }
}

fn one_worker_hc(tmp: &Path) -> PathBuf {
    write_executable(
        tmp,
        "stub-hc-one",
        "#!/usr/bin/env sh\nprintf '%s\\n' '{\"seq\":1,\"terminals\":[{\"address\":\"t11\",\"name\":\"kid\",\"labels\":{\"galaxy\":\"1\",\"slug\":\"kid\",\"repo\":\"atlas-api\",\"role\":\"worker\"},\"state\":\"live\",\"status\":{\"app\":\"antigravity\",\"state\":\"idle\"},\"turn\":1}]}'\nexec sleep 60\n",
    )
}

#[test]
fn test_map_reads_again_a_report_rewritten_with_the_same_length_and_its_old_date() {
    let tmp = TempDir::new().unwrap();
    let hc = one_worker_hc(tmp.path());
    let run = tmp.path().join("data/runs/kid");
    fs::create_dir_all(&run).unwrap();
    let report = run.join("report.md");
    fs::write(&report, "done").unwrap();
    let (port, pid, token) = start_server(tmp.path(), &hc, &[("VESAPA_GALAXY_MAP_POLL_MS", "200")]);
    let _guard = PidCleanupGuard { pid };
    let (_resp, cookie) = exchange_token_for_cookie(port, &token);
    let mut sse = connect_sse(port, &cookie);
    let mut next_state = || {
        while let Some((event, data)) = read_sse_frame(&mut sse, Duration::from_secs(3)) {
            if event == "state" {
                let state: Value = serde_json::from_str(&data).unwrap();
                return state["workers"][0]["state"].as_str().map(str::to_string);
            }
        }
        None
    };
    assert_eq!(next_state().as_deref(), Some("review"));

    let old = fs::metadata(&report).unwrap().modified().unwrap();
    let mut file = fs::OpenOptions::new().write(true).open(&report).unwrap();
    file.write_all(b"    ").unwrap();
    file.set_modified(old).unwrap();
    assert_eq!(next_state().as_deref(), Some("stopped"));
}

#[test]
fn test_map_clicks_leave_no_threads_behind_when_herdr_app_leaves_a_process() {
    let tmp = TempDir::new().unwrap();
    let hc = one_worker_hc(tmp.path());
    let left = tmp.path().join("left.pids");
    let herdr = write_executable(
        tmp.path(),
        "stub-herdr-leaves",
        &format!(
            "#!/usr/bin/env sh\nsleep 20 &\necho $! >> \"{}\"\necho '{{}}'\n",
            left.display()
        ),
    );
    let port = free_port();
    let mut cmd = map_cmd(tmp.path(), &hc);
    cmd.arg("--herdr-app-bin")
        .arg(&herdr)
        .arg("--hyprctl-bin")
        .arg("/nonexistent/hyprctl")
        .arg("--port")
        .arg(port.to_string())
        .arg("--no-open");
    assert!(run_output(cmd).status.success());
    let record = read_server_record(tmp.path());
    let pid = record["pid"].as_u64().unwrap() as u32;
    let _guard = PidCleanupGuard { pid };
    let (_resp, cookie) = exchange_token_for_cookie(port, record["token"].as_str().unwrap());
    let threads = || {
        fs::read_dir(format!("/proc/{pid}/task"))
            .map(|d| d.count())
            .unwrap_or(0)
    };
    thread::sleep(Duration::from_millis(500));
    let before = threads();

    for _ in 0..5 {
        let resp = send_raw_http(
            port,
            format!("POST /open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 14\r\nConnection: close\r\n\r\n{{\"slug\":\"kid\"}}")
                .as_bytes(),
        );
        assert!(resp.starts_with("HTTP/1.1 200 "), "{resp}");
    }
    let settled = wait_until(Duration::from_secs(3), || threads() <= before);
    let after = threads();
    println!("threads before {before}, after five clicks {after}");

    let pids: Vec<u32> = fs::read_to_string(&left)
        .unwrap()
        .lines()
        .map(|l| l.parse().unwrap())
        .collect();
    let alive = pids.iter().filter(|&&p| proc_alive(p)).count();
    for pid in &pids {
        terminate(*pid);
    }
    assert_eq!(alive, 5, "the processes left behind must live on");
    assert!(settled, "{before} threads before, {after} after");
    let names: Vec<_> = fs::read_dir(tmp.path().join("data"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.contains("open"))
        .collect();
    assert!(names.is_empty(), "files left behind: {names:?}");
}

struct ChildCleanupGuard {
    child: std::process::Child,
}

impl Drop for ChildCleanupGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn write_fake_claude_session(claude: &Path, pid: u32, session_id: &str, text: &str, at: &str) {
    fs::create_dir_all(claude.join("sessions")).unwrap();
    fs::create_dir_all(claude.join("projects/demo-brain")).unwrap();
    fs::write(
        claude.join(format!("sessions/{pid}.json")),
        format!(r#"{{"sessionId":"{session_id}"}}"#),
    )
    .unwrap();
    let transcript = format!(
        "{}\n{}\n",
        serde_json::json!({
            "type": "user",
            "origin": { "kind": "human" },
            "timestamp": at,
            "message": { "role": "user", "content": text }
        }),
        serde_json::json!({
            "type": "last-prompt",
            "lastPrompt": text
        })
    );
    fs::write(
        claude.join(format!("projects/demo-brain/{session_id}.jsonl")),
        transcript,
    )
    .unwrap();
}

#[test]
fn test_map_central_here_from_other_folder_with_workers_and_child_order() {
    let tmp = TempDir::new().unwrap();
    let claude = tmp.path().join("claude");
    let other_dir = tmp.path().join("demo-app");
    fs::create_dir_all(&other_dir).unwrap();

    // Real process tree under this test process (playing the shell):
    //   test process (term.pid)
    //     |-- sibling_claude (unrelated session; must never be picked)
    //     +-- fg_parent (foreground.pid, plays `vesapa-galaxy central --here`)
    //           +-- fg_child (plays `claude`; holds the real Central session)
    let sibling = Command::new("sleep")
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let sibling_pid = sibling.id();
    let _sibling_guard = ChildCleanupGuard { child: sibling };

    let mut fg_parent = Command::new("sh")
        .args(["-c", "sleep 30 & echo $!; wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let fg_parent_pid = fg_parent.id();
    let mut fg_stdout = BufReader::new(fg_parent.stdout.take().unwrap());
    let mut child_pid_line = String::new();
    fg_stdout.read_line(&mut child_pid_line).unwrap();
    let fg_child_pid: u32 = child_pid_line.trim().parse().unwrap();
    let _fg_parent_guard = ChildCleanupGuard { child: fg_parent };
    let _fg_child_guard = PidCleanupGuard { pid: fg_child_pid };

    // Wait until /proc reflects fg_child under fg_parent.
    assert!(wait_until(Duration::from_secs(2), || {
        fs::read_to_string(format!(
            "/proc/{fg_parent_pid}/task/{fg_parent_pid}/children"
        ))
        .unwrap_or_default()
        .split_whitespace()
        .any(|tok| tok.parse::<u32>().ok() == Some(fg_child_pid))
    }));

    write_fake_claude_session(
        &claude,
        sibling_pid,
        "sess-sibling",
        "Wrong sibling session",
        "2026-12-17T09:00:00Z",
    );
    write_fake_claude_session(
        &claude,
        fg_parent_pid,
        "sess-stale-parent",
        "Stale reused pid session",
        "2026-12-17T09:30:00Z",
    );
    write_fake_claude_session(
        &claude,
        fg_child_pid,
        "sess-central-here",
        "Ship central-here support",
        "2026-12-17T12:10:00Z",
    );

    let snapshot = serde_json::json!({
        "seq": 1,
        "terminals": [
            {
                "address": "t10",
                "name": null,
                "pid": std::process::id(),
                "cwd": other_dir.to_string_lossy(),
                "labels": {},
                "state": "live",
                "status": { "app": "claude-code", "state": "working" },
                "foreground": {
                    "pid": fg_parent_pid,
                    "cwd": other_dir.to_string_lossy(),
                    "name": "vesapa-galaxy",
                    "argv": ["/usr/local/bin/vesapa-galaxy", "central", "--name", "Central", "--here"]
                },
                "turn": 5
            },
            {
                "address": "t11",
                "name": "task-a",
                "parent": "t10",
                "labels": { "galaxy": "1", "repo": "demo-app", "role": "worker", "runtime": "agy" },
                "state": "live",
                "status": { "app": "antigravity", "state": "working" },
                "turn": 1
            },
            {
                "address": "t12",
                "name": "task-b",
                "parent": "t11",
                "labels": { "galaxy": "1", "repo": "demo-app", "role": "worker", "runtime": "agy" },
                "state": "live",
                "status": { "app": "antigravity", "state": "working" },
                "turn": 1
            }
        ]
    });

    let hc = write_executable(
        tmp.path(),
        "stub-hc-central-here",
        &format!("#!/usr/bin/env sh\nprintf '%s\\n' '{}'\n", snapshot),
    );

    let output = run_map_json(tmp.path(), &hc);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let parsed: Value = serde_json::from_slice(&output.stdout).unwrap();
    let centrals = parsed["centrals"].as_array().unwrap();
    assert_eq!(centrals.len(), 1, "expected one Central: {parsed}");
    assert_eq!(centrals[0]["terminal"], "t10");
    assert_eq!(centrals[0]["state"], "working");
    assert_eq!(centrals[0]["order"]["text"], "Ship central-here support");
    assert_eq!(centrals[0]["order"]["at"], "2026-12-17T12:10:00Z");

    let workers = parsed["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2);
    assert_eq!(workers[0]["slug"], "task-a");
    assert_eq!(workers[0]["central"], "t10");
    assert_eq!(workers[1]["slug"], "task-b");
    assert_eq!(workers[1]["central"], "t10");

    // When the child session is missing, Central is still shown without an order (never the
    // sibling shell session or a stale session on foreground.pid).
    fs::remove_file(claude.join(format!("sessions/{fg_child_pid}.json"))).unwrap();
    let output_missing = run_map_json(tmp.path(), &hc);
    assert!(output_missing.status.success());
    let parsed_missing: Value = serde_json::from_slice(&output_missing.stdout).unwrap();
    assert_eq!(parsed_missing["centrals"].as_array().unwrap().len(), 1);
    assert_eq!(parsed_missing["centrals"][0]["terminal"], "t10");
    assert_eq!(parsed_missing["centrals"][0]["order"], Value::Null);
}

#[test]
fn test_map_central_here_config_dir_plain_claude_and_ended() {
    let tmp = TempDir::new().unwrap();
    let cfg = tmp.path().join("config");
    let other_cfg = tmp.path().join("other-brain");
    let other_dir = tmp.path().join("demo-app");
    fs::create_dir_all(&cfg).unwrap();
    fs::create_dir_all(&other_cfg).unwrap();
    fs::create_dir_all(&other_dir).unwrap();

    let snapshot = serde_json::json!({
        "seq": 1,
        "terminals": [
            // Valid: --config-dir before `central` pointing to THIS brain
            {
                "address": "t20",
                "cwd": other_dir.to_string_lossy(),
                "labels": {},
                "state": "live",
                "status": { "app": "claude-code", "state": "idle" },
                "foreground": {
                    "pid": 1001,
                    "cwd": other_dir.to_string_lossy(),
                    "argv": ["vesapa-galaxy", "--config-dir", cfg.to_string_lossy(), "central", "--here"]
                }
            },
            // Rejected: --config-dir pointing to ANOTHER brain (before `central`)
            {
                "address": "t21",
                "cwd": other_dir.to_string_lossy(),
                "labels": {},
                "state": "live",
                "status": { "app": "claude-code", "state": "idle" },
                "foreground": {
                    "pid": 1002,
                    "cwd": other_dir.to_string_lossy(),
                    "argv": ["vesapa-galaxy", "--config-dir", other_cfg.to_string_lossy(), "central", "--here"]
                }
            },
            // Rejected: --config-dir=OTHER after `central`
            {
                "address": "t22",
                "cwd": other_dir.to_string_lossy(),
                "labels": {},
                "state": "live",
                "status": { "app": "claude-code", "state": "idle" },
                "foreground": {
                    "pid": 1003,
                    "cwd": other_dir.to_string_lossy(),
                    "argv": ["vesapa-galaxy", "central", "--here", format!("--config-dir={}", other_cfg.display())]
                }
            },
            // Rejected: another --config-dir even when shell started in this brain
            {
                "address": "t23",
                "cwd": cfg.to_string_lossy(),
                "labels": {},
                "state": "live",
                "status": { "app": "claude-code", "state": "idle" },
                "foreground": {
                    "pid": 1004,
                    "cwd": cfg.to_string_lossy(),
                    "argv": ["vesapa-galaxy", "central", "--here", "--config-dir", other_cfg.to_string_lossy()]
                }
            },
            // Rejected: plain `claude` run by hand in another folder
            {
                "address": "t24",
                "cwd": other_dir.to_string_lossy(),
                "labels": {},
                "state": "live",
                "status": { "app": "claude-code", "state": "working" },
                "foreground": {
                    "pid": 1005,
                    "cwd": other_dir.to_string_lossy(),
                    "argv": ["claude", "--model", "opus"]
                }
            },
            // Rejected: `central --here` already ended (back at shell)
            {
                "address": "t25",
                "cwd": other_dir.to_string_lossy(),
                "labels": {},
                "state": "live",
                "status": { "app": "claude-code", "state": "idle" },
                "foreground": {
                    "pid": 1006,
                    "cwd": other_dir.to_string_lossy(),
                    "argv": ["/usr/bin/fish"]
                }
            },
            // Rejected: terminal already finished
            {
                "address": "t26",
                "cwd": other_dir.to_string_lossy(),
                "labels": {},
                "state": "finished",
                "status": { "app": "claude-code", "state": "done" },
                "foreground": {
                    "pid": 1007,
                    "cwd": other_dir.to_string_lossy(),
                    "argv": ["vesapa-galaxy", "central", "--here"]
                }
            }
        ]
    });

    let hc = write_executable(
        tmp.path(),
        "stub-hc-central-filters",
        &format!("#!/usr/bin/env sh\nprintf '%s\\n' '{}'\n", snapshot),
    );

    let output = run_map_json(tmp.path(), &hc);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: Value = serde_json::from_slice(&output.stdout).unwrap();
    let terminals: Vec<&str> = parsed["centrals"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["terminal"].as_str())
        .collect();
    assert_eq!(terminals, vec!["t20"], "unexpected centrals: {parsed}");
}

/// Runs `vesapa-galaxy design ...` as the user on the store of `tmp`.
fn design(tmp: &Path, args: &[&str]) {
    let mut cmd = Command::new(galaxy_bin());
    cmd.env_remove("HC_TERMINAL_ID")
        .env("HOME", tmp.join("home"))
        .arg("--config-dir")
        .arg(tmp.join("config"))
        .arg("--data-dir")
        .arg(tmp.join("data"))
        .arg("design")
        .args(args);
    let out = run_output(cmd);
    assert!(
        out.status.success(),
        "design {args:?} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write_artboards(dir: &Path, files: &[(&str, &str)]) {
    fs::create_dir_all(dir).unwrap();
    let metas: Vec<Value> = files
        .iter()
        .map(|(file, html)| {
            fs::write(dir.join(file), html).unwrap();
            serde_json::json!({"file": file, "title": "Title <b>", "width": 800, "height": 600, "tradeoff": "Trade-off"})
        })
        .collect();
    fs::write(
        dir.join("artboards.json"),
        serde_json::to_string(&metas).unwrap(),
    )
    .unwrap();
}

/// `login-new` of `atlas-api`: two artboards, the first one changed once and open again.
fn make_design(tmp: &Path) {
    design(
        tmp,
        &[
            "new",
            "login-new",
            "--project",
            "atlas-api",
            "--brief",
            "Login",
        ],
    );
    let work = tmp.join("work");
    let folder = work.to_str().unwrap();
    write_artboards(
        &work,
        &[("01-a.html", "<p>a1</p>"), ("02-b.html", "<p>b1</p>")],
    );
    design(tmp, &["publish", "login-new", folder]);
    design(tmp, &["change", "login-new", "01-a.html"]);
    fs::write(work.join("01-a.html"), "<p>a2</p>").unwrap();
    design(tmp, &["publish", "login-new", folder]);
}

fn store(tmp: &Path, id: &str) -> PathBuf {
    tmp.join("config/designs").join(id)
}

/// The answers that `login-new` keeps for Central.
fn answers(tmp: &Path) -> Vec<Value> {
    let raw = fs::read_to_string(store(tmp, "login-new").join("design.json")).unwrap();
    let record: Value = serde_json::from_str(&raw).unwrap();
    record["answers"].as_array().cloned().unwrap_or_default()
}

#[test]
fn test_map_json_carries_the_active_designs_and_leaves_out_the_damaged_ones() {
    let tmp = TempDir::new().unwrap();
    make_design(tmp.path());
    design(tmp.path(), &["assign", "login-new", "live-worker"]);
    design(tmp.path(), &["change", "login-new", "02-b.html"]);
    for id in ["finished", "broken", "linked"] {
        design(tmp.path(), &["new", id, "--project", id, "--brief", "x"]);
    }
    design(tmp.path(), &["done", "finished"]);
    fs::write(store(tmp.path(), "broken").join("design.json"), "{broken").unwrap();
    fs::remove_dir_all(store(tmp.path(), "linked")).unwrap();
    std::os::unix::fs::symlink(store(tmp.path(), "login-new"), store(tmp.path(), "linked"))
        .unwrap();

    let hc = write_executable(
        tmp.path(),
        "stub-hc-designs",
        "#!/usr/bin/env sh\nprintf '%s\\n' '{\"seq\":1,\"terminals\":[{\"address\":\"t5\",\"name\":\"live-worker\",\"labels\":{\"galaxy\":\"1\",\"repo\":\"other\"},\"state\":\"live\"}]}'\n",
    );
    let out = run_map_json(tmp.path(), &hc);
    assert!(out.status.success());
    let warnings = String::from_utf8_lossy(&out.stderr);
    assert!(
        warnings.contains("design 'broken' is left out"),
        "{warnings}"
    );
    assert!(
        warnings.contains("design 'linked' is left out"),
        "{warnings}"
    );

    let state: Value = serde_json::from_slice(&out.stdout).unwrap();
    let designs = state["designs"].as_array().unwrap();
    assert_eq!(designs.len(), 1, "{designs:?}");
    let d = &designs[0];
    assert_eq!(d["id"], "login-new");
    assert_eq!(d["project"], "atlas-api");
    assert_eq!(d["brief"], "Login");
    assert_eq!(d["chosen"], Value::Null);
    assert_eq!(
        d["designer"],
        serde_json::json!({"run": "live-worker", "live": true})
    );
    assert_eq!(
        d["artboards"][0],
        serde_json::json!({"file": "01-a.html", "title": "Title <b>", "width": 800, "height": 600,
            "tradeoff": "Trade-off", "version": 2, "has_previous": true, "is_open": false})
    );
    assert_eq!(d["artboards"][1]["has_previous"], true);
    assert_eq!(d["artboards"][1]["is_open"], true);
    let projects: Vec<&str> = state["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(projects, ["atlas-api", "other"]);
    assert!(state["projects"][0]["last_activity"].is_string());
    assert_eq!(state["broken_designs"].as_array().unwrap().len(), 2);
}

struct Client {
    port: u16,
    cookie: String,
}

impl Client {
    fn get(&self, path: &str) -> String {
        let Client { port, cookie } = self;
        send_raw_http(
            *port,
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
    }

    fn post_with(&self, host: &str, cookie: &str, origin: &str, kind: &str, body: &str) -> String {
        let origin = if origin.is_empty() {
            String::new()
        } else {
            format!("Origin: {origin}\r\n")
        };
        send_raw_http(
            self.port,
            format!(
                "POST /design HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\n{origin}Content-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
    }

    fn post(&self, body: &Value) -> String {
        let host = format!("127.0.0.1:{}", self.port);
        self.post_with(
            &host,
            &self.cookie,
            &format!("http://{host}"),
            "application/json",
            &body.to_string(),
        )
    }
}

fn status_of(response: &str) -> &str {
    response.split(' ').nth(1).unwrap_or("")
}

fn design_server(tmp: &Path) -> (Client, PidCleanupGuard) {
    make_design(tmp);
    let hc = quiet_hc(tmp);
    let (port, pid, token) = start_server(
        tmp,
        &hc,
        &[
            ("VESAPA_GALAXY_MAP_IDLE_MS", "15000"),
            ("VESAPA_GALAXY_MAP_POLL_MS", "200"),
        ],
    );
    let (_, cookie) = exchange_token_for_cookie(port, &token);
    (Client { port, cookie }, PidCleanupGuard { pid })
}

#[test]
fn test_map_serves_only_listed_artboards_of_active_designs_in_a_sandbox() {
    let tmp = TempDir::new().unwrap();
    let (client, _guard) = design_server(tmp.path());

    let page = client.get("/");
    assert!(page.contains("frame-src 'self'"));
    assert!(page.contains("frame-ancestors 'none'"));

    // A reload keeps the place: the page, still behind the cookie.
    assert_eq!(status_of(&client.get("/?design=login-new")), "200");
    assert_eq!(status_of(&client.get("/?design=login-new&k=x")), "200");
    assert_eq!(status_of(&client.get("/?other=1")), "403");

    let artboard = client.get("/design/login-new/01-a.html?v=2");
    assert_eq!(status_of(&artboard), "200", "{artboard}");
    assert!(artboard.ends_with("<p>a2</p>"));
    let policies: Vec<&str> = artboard
        .lines()
        .filter(|l| l.starts_with("Content-Security-Policy:"))
        .collect();
    assert_eq!(
        policies,
        [
            "Content-Security-Policy: sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; form-action 'none'; base-uri 'none'; frame-ancestors 'self'"
        ]
    );
    assert!(artboard.contains("Content-Type: text/html; charset=utf-8"));
    assert!(artboard.contains("X-Content-Type-Options: nosniff"));
    assert!(
        client
            .get("/design/login-new/previous/01-a.html")
            .ends_with("<p>a1</p>")
    );

    let port = client.port;
    let no_cookie = Client {
        port,
        cookie: String::new(),
    };
    assert_eq!(status_of(&no_cookie.get("/?design=login-new")), "403");
    assert_eq!(
        status_of(&no_cookie.get("/design/login-new/01-a.html")),
        "403"
    );
    for path in [
        "/design/nobody/01-a.html",
        "/design/login-new/09-z.html",
        "/design/login-new/design.json",
        "/design/login-new/feedback.jsonl",
        "/design/login-new/artboards.json",
        "/design/login-new/previous/02-b.html",
        "/design/login-new/.previous/01-a.html",
        "/design/login-new/../login-new/01-a.html",
        "/design/login-new/%30%31-a.html",
        "/design/login-new",
    ] {
        assert_eq!(status_of(&client.get(path)), "404", "{path}");
    }

    // Never through a link.
    let listed = store(tmp.path(), "login-new").join("artboards/02-b.1.html");
    fs::remove_file(&listed).unwrap();
    std::os::unix::fs::symlink(tmp.path().join("work/02-b.html"), &listed).unwrap();
    assert_eq!(status_of(&client.get("/design/login-new/02-b.html")), "404");

    design(tmp.path(), &["done", "login-new"]);
    assert_eq!(status_of(&client.get("/design/login-new/01-a.html")), "404");
}

#[test]
fn test_map_post_design_has_every_guard() {
    let tmp = TempDir::new().unwrap();
    let (client, _guard) = design_server(tmp.path());
    let port = client.port;
    let host = format!("127.0.0.1:{port}");
    let origin = format!("http://{host}");
    let good = r#"{"id":"login-new","action":"end"}"#;
    let json = "application/json";

    for (host, cookie, origin, kind, expected) in [
        (host.as_str(), "", origin.as_str(), json, "403"),
        (&host, "vesapa_galaxy_map_1=nope", &origin, json, "403"),
        (&host, &client.cookie, "", json, "403"),
        (&host, &client.cookie, "http://127.0.0.1:1", json, "403"),
        (&host, &client.cookie, "null", json, "403"),
        ("evil.test:80", &client.cookie, &origin, json, "403"),
        (&host, &client.cookie, &origin, "text/plain", "415"),
    ] {
        let resp = client.post_with(host, cookie, origin, kind, good);
        assert_eq!(
            status_of(&resp),
            expected,
            "{host} {cookie} {origin} {kind}"
        );
    }
    assert_eq!(status_of(&client.get("/design")), "405");
    // A body of the right values in the wrong shape.
    for body in [
        r#"["login-new","end",null,null,null,null]"#,
        r#"  ["login-new","choose","02-b.html",null,null,null]"#,
    ] {
        let resp = client.post_with(&host, &client.cookie, &origin, json, body);
        assert_eq!(status_of(&resp), "400", "{body}\n{resp}");
    }
    assert!(answers(tmp.path()).is_empty());
    let open = r#"["login-new"]"#;
    let resp = send_raw_http(
        port,
        format!(
            "POST /open HTTP/1.1\r\nHost: {host}\r\nCookie: {}\r\nOrigin: {origin}\r\nContent-Type: {json}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{open}",
            client.cookie,
            open.len()
        )
        .as_bytes(),
    );
    assert_eq!(status_of(&resp), "400", "{resp}");

    for body in [
        "not json",
        r#"{"id":"login-new"}"#,
        r#"{"id":"login-new","action":"delete"}"#,
        r#"{"id":"login-new","action":"end","path":"/etc"}"#,
        r#"{"id":"login-new","action":"end","file":"01-a.html"}"#,
        r#"{"id":"login-new","action":"choose"}"#,
        r#"{"id":"login-new","action":"choose","file":"01-a.html","text":"x"}"#,
        r#"{"id":"login-new","action":"change","file":"01-a.html"}"#,
        r#"{"id":"login-new","action":"change","text":"x","x":10}"#,
        r#"{"id":"login-new","action":"change","text":"x","x":10,"y":10}"#,
        r#"{"id":"login-new","action":"change","file":"01-a.html","text":"x","x":101,"y":1}"#,
        r#"{"id":"login-new","action":"change","text":"   "}"#,
        r#"{"id":"login-new","action":"change","text":"bell\u0007"}"#,
        r#"{"id":"login-new","action":"choose","file":"../design.json"}"#,
    ] {
        let resp = client.post_with(&host, &client.cookie, &origin, json, body);
        assert_eq!(status_of(&resp), "400", "{body}\n{resp}");
    }
    let change = |text: String| serde_json::json!({"id": "login-new", "action": "change", "file": "01-a.html", "text": text});
    assert_eq!(status_of(&client.post(&change("a".repeat(2001)))), "400");
    let huge = client.post(&change("a".repeat(13 * 1024)));
    assert_eq!(status_of(&huge), "413", "{huge}");
    assert_eq!(
        status_of(&client.post(&serde_json::json!({"id": "nobody", "action": "end"}))),
        "404"
    );
    assert_eq!(
        status_of(&client.post(&serde_json::json!({"id": "../x", "action": "end"}))),
        "404"
    );
    assert_eq!(answers(tmp.path()), Vec::<Value>::new());
    // 2000 characters of four bytes each: more than the 4 KiB of the other routes.
    let long = client.post(&change("\u{1F6F0}".repeat(2000)));
    assert_eq!(status_of(&long), "200", "{long}");
}

#[test]
fn test_map_post_design_does_each_action_and_the_stream_shows_it() {
    let tmp = TempDir::new().unwrap();
    let (client, _guard) = design_server(tmp.path());
    let mut events = connect_sse(client.port, &client.cookie);
    let mut next_state = |ok: &dyn Fn(&Value) -> bool| {
        let mut last = String::new();
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if let Some((event, data)) = read_sse_frame(&mut events, Duration::from_secs(4))
                && event == "state"
            {
                if ok(&serde_json::from_str(&data).unwrap()) {
                    return;
                }
                last = data;
            }
        }
        panic!("the expected state did not arrive, the last one: {last}");
    };
    let act = |body: Value| {
        let resp = client.post(&body);
        assert_eq!(status_of(&resp), "200", "{body}\n{resp}");
    };

    act(serde_json::json!({"id": "login-new", "action": "choose", "file": "02-b.html"}));
    next_state(&|s| s["designs"][0]["chosen"] == "02-b.html");
    act(serde_json::json!({"id": "login-new", "action": "unchoose"}));
    next_state(&|s| s["designs"][0]["chosen"].is_null());
    act(
        serde_json::json!({"id": "login-new", "action": "change", "file": "01-a.html",
        "text": "Tighter", "x": 12.5, "y": 40}),
    );
    next_state(&|s| {
        let r = &s["designs"][0]["requests"][0];
        r["text"] == "Tighter" && r["x"] == 12.5 && r["done"] == false
    });
    // An undo raises the version, but it does not answer the request.
    act(serde_json::json!({"id": "login-new", "action": "undo", "file": "01-a.html"}));
    next_state(&|s| {
        s["designs"][0]["artboards"][0]["version"] == 3
            && s["designs"][0]["requests"][0]["done"] == false
    });
    let work = tmp.path().join("work");
    design(tmp.path(), &["change", "login-new", "01-a.html"]);
    fs::write(work.join("01-a.html"), "<p>a3</p>").unwrap();
    design(
        tmp.path(),
        &["publish", "login-new", work.to_str().unwrap()],
    );
    next_state(&|s| s["designs"][0]["requests"][0]["done"] == true);
    let no_previous =
        client.post(&serde_json::json!({"id": "login-new", "action": "undo", "file": "02-b.html"}));
    assert_eq!(status_of(&no_previous), "409", "{no_previous}");
    act(serde_json::json!({"id": "login-new", "action": "end"}));
    next_state(&|s| s["designs"].as_array().unwrap().is_empty());

    let kinds: Vec<Value> = answers(tmp.path())
        .iter()
        .map(|a| a["kind"].clone())
        .collect();
    assert_eq!(kinds, ["choose", "unchoose", "change", "undo", "done"]);
}

#[test]
fn test_map_does_not_serve_an_artboard_that_the_publish_scan_refuses() {
    let tmp = TempDir::new().unwrap();
    let (client, _guard) = design_server(tmp.path());
    // Written straight into the store, so that `publish` does not stop it.
    let hostile = r#"<link rel="prerender" href="http://127.0.0.1:1/opened"><p>secret words</p>"#;
    let files = store(tmp.path(), "login-new").join("artboards");
    fs::write(files.join("01-a.2.html"), hostile).unwrap();
    fs::write(files.join("01-a.1.html"), "<script>x()</script>").unwrap();
    fs::write(files.join("02-b.1.html"), [b'<', b'p', b'>', 0xff]).unwrap();

    for path in [
        "/design/login-new/01-a.html",
        "/design/login-new/previous/01-a.html",
        "/design/login-new/02-b.html",
    ] {
        let resp = client.get(path);
        assert_eq!(status_of(&resp), "200", "{path}");
        assert!(resp.contains("Content-Security-Policy: sandbox; default-src 'none';"));
        assert!(resp.contains("no está permitido y no se mostró"), "{resp}");
        for leaked in ["<link", "<script", "secret words", "/opened"] {
            assert!(!resp.contains(leaked), "{path} leaked {leaked}");
        }
    }
}

#[test]
fn test_map_every_answer_under_design_has_the_policy_of_artboards() {
    let tmp = TempDir::new().unwrap();
    let (client, _guard) = design_server(tmp.path());
    let port = client.port;
    let request = |method: &str, path: &str, host: &str, cookie: &str| {
        send_raw_http(
            port,
            format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
    };
    let host = format!("127.0.0.1:{port}");
    let file = "/design/login-new/01-a.html";
    for (response, status) in [
        (request("GET", file, &host, &client.cookie), "200"),
        (request("GET", file, &host, ""), "403"),
        (request("GET", file, "evil.test:80", &client.cookie), "403"),
        (
            request("GET", "/design/login-new/09-z.html", &host, &client.cookie),
            "404",
        ),
        (request("GET", "/design/", &host, &client.cookie), "404"),
        (request("POST", file, &host, &client.cookie), "405"),
    ] {
        assert_eq!(status_of(&response), status, "{response}");
        let policies: Vec<&str> = response
            .lines()
            .filter(|l| l.starts_with("Content-Security-Policy:"))
            .collect();
        assert_eq!(policies.len(), 1, "{response}");
        assert!(
            policies[0].contains("sandbox; default-src 'none';"),
            "{response}"
        );
    }
}
