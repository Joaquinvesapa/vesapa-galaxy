use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::RwLock;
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
        .env_remove("VESAPA_GALAXY_CONFIG_DIR")
        .env_remove("VESAPA_GALAXY_DATA_DIR")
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

#[test]
fn test_map_without_json_fails_with_clear_message() {
    let tmp = TempDir::new().unwrap();
    let hc = write_executable(
        tmp.path(),
        "should-not-run-hc",
        "#!/usr/bin/env sh\nexit 99\n",
    );

    let output = run_output(map_cmd(tmp.path(), &hc));
    assert!(!output.status.success(), "map without --json must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.to_ascii_lowercase().contains("window") && stderr.contains("--json"),
        "expected clear message mentioning window and --json, got:\n{stderr}"
    );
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
    fs::create_dir_all(cfg.join("projects")).unwrap();
    fs::create_dir_all(data.join("runs/orphan-task")).unwrap();
    fs::create_dir_all(data.join("runs/corrupt-task")).unwrap();
    fs::create_dir_all(claude.join("sessions")).unwrap();
    fs::create_dir_all(claude.join("projects/brain")).unwrap();

    // Brain project files (.open.md and .learnings.md must be skipped)
    fs::write(cfg.join("projects/alpha.md"), "# alpha").unwrap();
    fs::write(cfg.join("projects/alpha.open.md"), "- open").unwrap();
    fs::write(cfg.join("projects/alpha.learnings.md"), "## learning").unwrap();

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
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0]["id"], "alpha");
    assert_eq!(projects[0]["last_activity"], Value::Null);
    assert_eq!(projects[1]["id"], "beta");
    assert_eq!(projects[1]["last_activity"], "2026-12-17T08:00:00Z");

    let workers = parsed["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2);
    assert_eq!(workers[0]["slug"], "corrupt-task");
    assert_eq!(workers[0]["state"], "needs");
    assert_eq!(workers[0]["central"], "t10");
    assert_eq!(workers[0]["ask"], "approval");
    assert_eq!(workers[0]["message"], "Run tests?");
    assert_eq!(workers[0]["steps"], Value::Null);

    assert_eq!(workers[1]["slug"], "orphan-task");
    assert_eq!(workers[1]["state"], "review");
    assert_eq!(workers[1]["terminal"], Value::Null);
}
