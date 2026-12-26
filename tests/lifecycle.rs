use serde_json::Value;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::symlink;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct LifecycleTestEnv {
    root: TempDir,
    real_home: PathBuf,
    config_dir: PathBuf,
    data_dir: PathBuf,
    repo_dir: PathBuf,
    hc_state_dir: PathBuf,
    fake_hc: PathBuf,
    fake_agy: PathBuf,
    fake_claude: PathBuf,
}

impl LifecycleTestEnv {
    fn new() -> Self {
        let root = TempDir::new().expect("create tempdir");
        let real_home = root.path().join("real-home");
        let config_dir = root.path().join("config");
        let data_dir = root.path().join("data");
        let repo_dir = root.path().join("demo-repo");
        let hc_state_dir = root.path().join("hc-state");

        fs::create_dir_all(&real_home).unwrap();
        fs::write(
            real_home.join(".gitconfig"),
            "[user]\n\tname = Test User\n\temail = test@example.com\n",
        )
        .unwrap();
        fs::create_dir_all(&repo_dir).unwrap();
        fs::create_dir_all(&hc_state_dir).unwrap();

        init_git_repo(&repo_dir, &real_home);

        let fake_hc = write_executable(&root.path().join("fake-hc"), FAKE_HC_SCRIPT);
        let fake_agy =
            write_executable(&root.path().join("fake-agy"), "#!/usr/bin/env sh\nexit 0\n");
        let fake_claude = write_executable(
            &root.path().join("fake-claude"),
            "#!/usr/bin/env sh\nexit 0\n",
        );

        Self {
            root,
            real_home,
            config_dir,
            data_dir,
            repo_dir,
            hc_state_dir,
            fake_hc,
            fake_agy,
            fake_claude,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with_env(args, &[])
    }

    fn run_with_env(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
        cmd.env("HOME", &self.real_home)
            .env("VESAPA_GALAXY_HC_BIN", &self.fake_hc)
            .env("VESAPA_GALAXY_AGY_BIN", &self.fake_agy)
            .env("VESAPA_GALAXY_CLAUDE_BIN", &self.fake_claude)
            .env("FAKE_HC_STATE_DIR", &self.hc_state_dir)
            .env("VESAPA_GALAXY_TRUST_WAIT_MS", "0")
            .env_remove("VESAPA_GALAXY_REAL_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("CARGO_HOME")
            .env_remove("RUSTUP_HOME")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("HC_TERMINAL_ID")
            .arg("--config-dir")
            .arg(&self.config_dir)
            .arg("--data-dir")
            .arg(&self.data_dir)
            .args(args);

        for (k, v) in extra_env {
            cmd.env(k, v);
        }

        cmd.output().expect("run vesapa-galaxy")
    }

    fn spawn_claude(&self, slug: &str, role: &str, task: &str) -> Value {
        let repo_str = self.repo_dir.to_string_lossy().into_owned();
        let out = self.run(&[
            "spawn",
            "--name",
            slug,
            "--repo",
            &repo_str,
            "--runtime",
            "claude",
            "--role",
            role,
            "--task",
            task,
            "--json",
        ]);
        assert!(
            out.status.success(),
            "spawn {slug} failed: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("valid spawn JSON")
    }

    fn set_hc_get(&self, target: &str, json: &str) {
        fs::write(self.hc_state_dir.join(format!("get-{target}.json")), json).unwrap();
    }

    fn remove_hc_get(&self, target: &str) {
        let _ = fs::remove_file(self.hc_state_dir.join(format!("get-{target}.json")));
    }

    fn set_hc_ls(&self, json: &str) {
        fs::write(self.hc_state_dir.join("ls.json"), json).unwrap();
    }

    fn set_hc_ls_all(&self, json: &str) {
        fs::write(self.hc_state_dir.join("ls-all.json"), json).unwrap();
    }

    fn read_log(&self, filename: &str) -> String {
        fs::read_to_string(self.hc_state_dir.join(filename)).unwrap_or_default()
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(dir)
            .env("HOME", &self.real_home)
            .env("GIT_CONFIG_GLOBAL", self.real_home.join(".gitconfig"))
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} in {} failed: {}",
            args,
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    fn branch_exists(&self, branch: &str) -> bool {
        Command::new("git")
            .current_dir(&self.repo_dir)
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .status()
            .expect("git show-ref")
            .success()
    }
}

fn write_executable(path: &Path, content: &str) -> PathBuf {
    let mut writer = Command::new("sh")
        .args(["-c", r#"cat > "$0" && chmod 755 "$0""#])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn stub writer");
    let mut stdin = writer.stdin.take().unwrap();
    stdin.write_all(content.as_bytes()).unwrap();
    drop(stdin);
    assert!(writer.wait().unwrap().success());
    path.to_path_buf()
}

fn init_git_repo(repo_dir: &Path, real_home: &Path) {
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(repo_dir)
            .env("HOME", real_home)
            .env("GIT_CONFIG_GLOBAL", real_home.join(".gitconfig"))
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    run_git(&["init", "-b", "main"]);
    fs::write(repo_dir.join("README.md"), "# Demo Repo\n").unwrap();
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "initial commit"]);
}

const FAKE_HC_SCRIPT: &str = r#"#!/usr/bin/env sh
set -eu
state_dir="${FAKE_HC_STATE_DIR:?FAKE_HC_STATE_DIR must be set}"
sub="${1:-}"
shift || true
if [ -f "$state_dir/hang-${sub}" ]; then
  exec sleep 60
fi

# Every terminal answers to its name and to its address, `t_<name>`
not_found() {
  printf '{"error":{"hint":"see `hc ls --all`","kind":"not_found","message":"no terminal \\"%s\\""}}\n' "$1" >&2
  exit 3
}

case "$sub" in
  run)
    name=""
    cwd=""
    role=""
    prev=""
    for arg in "$@"; do
      case "$arg" in
        role=*) role="${arg#role=}" ;;
      esac
      if [ "$prev" = "--name" ]; then
        name="$arg"
      elif [ "$prev" = "--cwd" ]; then
        cwd="$arg"
      fi
      prev="$arg"
    done
    addr="t_${name}"
    printf '{"address":"%s","agent":"claude","cwd":"%s","name":"%s","parent":"t0","state":"live","status":{"app":"claude","msg":"","state":"working"},"turn":1,"labels":{"galaxy":"1","slug":"%s","role":"%s","branch":"orq/%s"}}\n' "$addr" "$cwd" "$name" "$name" "$role" "$name" > "$state_dir/get-${name}.json"
    printf '{"address":"%s","agent":"claude","cwd":"%s","name":"%s","parent":"t0","state":"live","turn":0}\n' "$addr" "$cwd" "$name"
    exit 0
    ;;
  ls)
    printf '%s\n' "$*" >> "$state_dir/ls-log.txt"
    has_all=0
    for arg in "$@"; do
      if [ "$arg" = "--all" ]; then
        has_all=1
      fi
    done
    if [ "$has_all" -eq 1 ] && [ -f "$state_dir/ls-all.json" ]; then
      cat "$state_dir/ls-all.json"
    elif [ -f "$state_dir/ls.json" ]; then
      cat "$state_dir/ls.json"
    else
      printf '{"terminals":[]}\n'
    fi
    exit 0
    ;;
  get)
    printf '%s\n' "$*" >> "$state_dir/get-log.txt"
    target=""
    after_dash=0
    for arg in "$@"; do
      if [ "$after_dash" -eq 0 ]; then
        case "$arg" in
          --) after_dash=1; continue ;;
          --json) continue ;;
          -?*)
            printf "error: unexpected argument '%s' found\n" "$arg" >&2
            exit 2
            ;;
        esac
      fi
      target="$arg"
    done
    target="${target#t_}"
    if [ -f "$state_dir/get-${target}.json" ]; then
      cat "$state_dir/get-${target}.json"
      exit 0
    fi
    not_found "$target"
    ;;
  read)
    printf '%s\n' "$*" >> "$state_dir/read-log.txt"
    lines=""
    target=""
    expect_lines=0
    after_dash=0
    for arg in "$@"; do
      if [ "$expect_lines" -eq 1 ]; then
        lines="$arg"
        expect_lines=0
        continue
      fi
      if [ "$after_dash" -eq 0 ]; then
        case "$arg" in
          --) after_dash=1; continue ;;
          --lines) expect_lines=1; continue ;;
          -?*)
            printf "error: unexpected argument '%s' found\n" "$arg" >&2
            exit 2
            ;;
        esac
      fi
      target="${arg#t_}"
    done
    if [ -f "$state_dir/screen-${target}.txt" ]; then
      cat "$state_dir/screen-${target}.txt"
    else
      printf 'screen:%s:lines=%s\n' "$target" "$lines"
    fi
    exit 0
    ;;
  send)
    printf '%s\n' "$*" >> "$state_dir/send-log.txt"
    if [ -f "$state_dir/fail-send" ]; then
      echo "simulated send failure" >&2
      exit 1
    fi
    force=0
    after_dash=0
    pos_count=0
    target=""
    text=""
    for arg in "$@"; do
      if [ "$after_dash" -eq 0 ]; then
        case "$arg" in
          --) after_dash=1; continue ;;
          --force) force=1; continue ;;
          -?*)
            printf "error: unexpected argument '%s' found\n" "$arg" >&2
            exit 2
            ;;
        esac
      fi
      pos_count=$((pos_count + 1))
      if [ "$pos_count" -eq 1 ]; then
        target="$arg"
      elif [ "$pos_count" -eq 2 ]; then
        text="$arg"
      fi
    done
    if [ "$pos_count" -lt 2 ]; then
      printf 'error: the following required arguments were not provided:\n  <TEXT>\n' >&2
      exit 2
    fi
    printf 'force=%s\t%s\t%s\n' "$force" "$target" "$text" >> "$state_dir/send-parsed.txt"
    exit 0
    ;;
  kill)
    if [ "${1:-}" = "--" ]; then
      shift
    fi
    target="${1#t_}"
    printf 'kill %s\n' "$target" >> "$state_dir/cmd-log.txt"
    touch "$state_dir/killed-${target}"
    if [ -f "$state_dir/get-${target}.json" ]; then
      printf '{"address":"t_%s","agent":"claude","name":"%s","state":"finished","status":null,"turn":1,"labels":{"galaxy":"1"}}\n' "$target" "$target" > "$state_dir/get-${target}.json"
    fi
    exit 0
    ;;
  rm)
    if [ "${1:-}" = "--" ]; then
      shift
    fi
    target="${1#t_}"
    printf 'rm %s\n' "$target" >> "$state_dir/cmd-log.txt"
    retry_file="$state_dir/rm-retry-${target}"
    if [ -f "$retry_file" ]; then
      rem=$(cat "$retry_file")
      if [ "$rem" -gt 0 ]; then
        rem=$((rem - 1))
        printf '%s' "$rem" > "$retry_file"
        echo "terminal '${target}' is still shutting down" >&2
        exit 1
      fi
    fi
    rm -f "$state_dir/get-${target}.json"
    touch "$state_dir/removed-${target}"
    exit 0
    ;;
  events)
    if [ -f "$state_dir/events.json" ]; then
      cat "$state_dir/events.json"
    else
      printf '{"seq":1,"terminals":[]}\n'
    fi
    exit 0
    ;;
  *)
    echo "unexpected hc subcommand: $sub" >&2
    exit 99
    ;;
esac
"#;

#[test]
fn test_ls_lists_galaxy_children_with_meta_and_all_flag() {
    let env = LifecycleTestEnv::new();

    // Spawn two real runs so meta.json exists on disk
    env.spawn_claude("alpha-run", "worker", "Alpha task");
    env.spawn_claude("gone-run", "sub-orchestrator", "Old gone task");

    // Write report.md for alpha-run; empty report.md for gone-run
    fs::write(
        env.data_dir.join("runs/alpha-run/report.md"),
        "# Alpha Report\nAll tests passed.\n",
    )
    .unwrap();
    fs::write(env.data_dir.join("runs/gone-run/report.md"), "   \n").unwrap();

    // Active hc ls returns alpha-run + an external/un-meta'd terminal whose labels come from hc get
    env.set_hc_ls(
        r#"{"terminals":[
            {"address":"t_alpha-run","agent":"claude","cwd":"/tmp/wt-alpha","name":"alpha-run","parent":"t0","state":"live","status":"working","turn":2},
            {"address":"t_orphan","agent":"agy","cwd":"/tmp/wt-orphan","name":"orphan-term","parent":"t0","state":"live","status":"done","turn":1}
        ]}"#,
    );
    env.set_hc_get(
        "orphan",
        r#"{"address":"t_orphan","agent":"agy","cwd":"/tmp/wt-orphan","name":"orphan-term","parent":"t0","state":"live","status":{"app":"antigravity","msg":"","state":"done"},"turn":1,"labels":{"galaxy":"1","slug":"orphan-term","runtime":"agy","account":"work-1","role":"worker","branch":"orq/orphan-term","repo":"demo-repo"}}"#,
    );

    // 1. Default `ls --json` (only active hc terminals, NOT gone-run)
    let out = env.run(&["ls", "--json"]);
    assert!(
        out.status.success(),
        "ls --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rows: Vec<Value> = serde_json::from_slice(&out.stdout).expect("valid JSON array");
    assert_eq!(rows.len(), 2, "expected 2 live runs, got: {rows:?}");
    assert_eq!(rows[0]["slug"], "alpha-run");
    assert_eq!(rows[0]["runtime"], "claude");
    assert_eq!(rows[0]["role"], "worker");
    assert_eq!(rows[0]["hc_state"], "live");
    assert_eq!(rows[0]["hc_status"], "working");
    assert_eq!(rows[0]["branch"], "orq/alpha-run");
    assert_eq!(rows[0]["has_report"], true);

    assert_eq!(rows[1]["slug"], "orphan-term");
    assert_eq!(rows[1]["runtime"], "agy");
    assert_eq!(rows[1]["account"], "work-1");
    assert_eq!(rows[1]["role"], "worker");
    assert_eq!(rows[1]["branch"], "orq/orphan-term");
    assert_eq!(rows[1]["has_report"], false);

    // Verify `hc ls` was queried with `--label galaxy=1`
    let ls_log = env.read_log("ls-log.txt");
    assert!(
        ls_log.contains("--label galaxy=1"),
        "expected galaxy=1 label filter in hc ls call: {ls_log}"
    );

    // 2. `ls --all --json` includes gone-run from disk with hc_state = "gone", sorted without duplicates
    let out_all = env.run(&["ls", "--all", "--json"]);
    assert!(
        out_all.status.success(),
        "ls --all --json failed: {}",
        String::from_utf8_lossy(&out_all.stderr)
    );
    let all_rows: Vec<Value> = serde_json::from_slice(&out_all.stdout).expect("valid JSON array");
    let slugs: Vec<&str> = all_rows
        .iter()
        .map(|r| r["slug"].as_str().unwrap())
        .collect();
    assert_eq!(slugs, vec!["alpha-run", "gone-run", "orphan-term"]);
    assert_eq!(all_rows[1]["hc_state"], "gone");
    assert_eq!(all_rows[1]["role"], "sub-orchestrator");
    assert_eq!(all_rows[1]["has_report"], false);

    // 3. Human table output includes expected headers and values
    let out_human = env.run(&["ls", "--all"]);
    assert!(out_human.status.success());
    let table = String::from_utf8_lossy(&out_human.stdout);
    for col in [
        "SLUG", "RUNTIME", "ACCOUNT", "ROLE", "STATE", "STATUS", "BRANCH", "REPORT",
    ] {
        assert!(table.contains(col), "missing header {col} in:\n{table}");
    }
    assert!(table.contains("alpha-run"));
    assert!(table.contains("gone-run"));
    assert!(table.contains("gone"));
    assert!(table.contains("orphan-term"));
}

#[test]
fn test_status_combines_hc_git_worktree_and_report_metadata() {
    let env = LifecycleTestEnv::new();
    let spawned = env.spawn_claude("stat-run", "worker", "Inspect status");
    let worktree = PathBuf::from(spawned["worktree"].as_str().unwrap());

    // Make one commit ahead of main + one uncommitted file in the worktree
    fs::write(worktree.join("committed.txt"), "hello committed\n").unwrap();
    env.git(&worktree, &["add", "committed.txt"]);
    env.git(&worktree, &["commit", "-m", "feat: add committed file"]);
    fs::write(worktree.join("untracked.txt"), "dirty file\n").unwrap();

    // Write report.md with a known byte size
    let report_content = "# Status Report\nDone.\n";
    fs::write(env.data_dir.join("runs/stat-run/report.md"), report_content).unwrap();

    // Query live status --json
    let out = env.run(&["status", "stat-run", "--json"]);
    assert!(
        out.status.success(),
        "status --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid status JSON");
    assert_eq!(json["slug"], "stat-run");
    assert_eq!(json["hc"]["address"], "t_stat-run");
    assert_eq!(json["hc"]["state"], "live");
    assert_eq!(json["hc"]["turn"], 1);
    assert_eq!(json["git"]["dirty"], true);
    assert_eq!(json["git"]["changed_files"], 1);
    assert_eq!(json["git"]["branch"], "orq/stat-run");
    assert!(
        !json["git"]["head_commit"].as_str().unwrap().is_empty(),
        "head_commit should be non-empty"
    );
    assert_eq!(json["git"]["commits_ahead"], 1);
    assert_eq!(json["report"]["exists"], true);
    assert_eq!(json["report"]["bytes"], report_content.len() as u64);
    assert_eq!(
        json["run_dir"],
        env.data_dir
            .join("runs/stat-run")
            .to_string_lossy()
            .as_ref()
    );

    // Human summary works
    let human = env.run(&["status", "stat-run"]);
    assert!(human.status.success());
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(human_stdout.contains("stat-run"));
    assert!(human_stdout.contains("orq/stat-run"));
    assert!(human_stdout.contains("dirty"));

    // When hc terminal is gone but meta.json still exists, status succeeds with hc: null
    env.remove_hc_get("stat-run");
    let gone_out = env.run(&["status", "stat-run", "--json"]);
    assert!(
        gone_out.status.success(),
        "status should succeed with hc: null when meta.json exists: {}",
        String::from_utf8_lossy(&gone_out.stderr)
    );
    let gone_json: Value = serde_json::from_slice(&gone_out.stdout).unwrap();
    assert!(gone_json["hc"].is_null());
    assert_eq!(gone_json["git"]["branch"], "orq/stat-run");

    // Missing both meta.json and hc terminal fails clearly
    let missing = env.run(&["status", "nonexistent-run"]);
    assert!(!missing.status.success());
    let missing_err = String::from_utf8_lossy(&missing.stderr);
    assert!(
        missing_err.contains("nonexistent-run"),
        "expected slug in error: {missing_err}"
    );
}

#[test]
fn test_read_defaults_to_report_falls_back_to_screen_and_honors_explicit_flags() {
    let env = LifecycleTestEnv::new();
    env.spawn_claude("read-run", "worker", "Read test");

    fs::write(
        env.hc_state_dir.join("screen-read-run.txt"),
        "live terminal line 1\nlive terminal line 2\n",
    )
    .unwrap();

    // 1. Default without report.md falls back to --screen (default 100 lines)
    let fallback = env.run(&["read", "read-run"]);
    assert!(
        fallback.status.success(),
        "read fallback failed: {}",
        String::from_utf8_lossy(&fallback.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&fallback.stdout),
        "live terminal line 1\nlive terminal line 2\n"
    );
    assert!(
        env.read_log("read-log.txt")
            .contains("--lines 100 -- t_read-run")
    );

    // Explicit --report fails clearly naming path when missing
    let missing_report = env.run(&["read", "read-run", "--report"]);
    assert!(!missing_report.status.success());
    let missing_report_err = String::from_utf8_lossy(&missing_report.stderr);
    assert!(
        missing_report_err.contains("report.md"),
        "expected report.md path in error: {missing_report_err}"
    );

    // 2. Once report.md exists, default prints it
    fs::write(
        env.data_dir.join("runs/read-run/report.md"),
        "# Final Report\nEverything works.\n",
    )
    .unwrap();
    let default_report = env.run(&["read", "read-run"]);
    assert!(default_report.status.success());
    assert_eq!(
        String::from_utf8_lossy(&default_report.stdout),
        "# Final Report\nEverything works.\n"
    );

    let explicit_report = env.run(&["read", "read-run", "--report"]);
    assert!(explicit_report.status.success());
    assert_eq!(
        String::from_utf8_lossy(&explicit_report.stdout),
        "# Final Report\nEverything works.\n"
    );

    // 3. Explicit --screen --lines 42 calls hc read with --lines 42 even when report.md exists
    let explicit_screen = env.run(&["read", "read-run", "--screen", "--lines", "42"]);
    assert!(explicit_screen.status.success());
    assert_eq!(
        String::from_utf8_lossy(&explicit_screen.stdout),
        "live terminal line 1\nlive terminal line 2\n"
    );
    assert!(
        env.read_log("read-log.txt")
            .contains("--lines 42 -- t_read-run")
    );

    // 4. Mutually exclusive flags rejected by clap
    let conflict = env.run(&["read", "read-run", "--report", "--screen"]);
    assert!(!conflict.status.success());
}

#[test]
fn test_send_forwards_message_and_force_flag_to_hc() {
    let env = LifecycleTestEnv::new();
    env.spawn_claude("worker-1", "worker", "Send test");

    let normal = env.run(&["send", "worker-1", "Please run cargo test"]);
    assert!(
        normal.status.success(),
        "send failed: {}",
        String::from_utf8_lossy(&normal.stderr)
    );

    let forced = env.run(&["send", "worker-1", "Wrap up now", "--force"]);
    assert!(
        forced.status.success(),
        "send --force failed: {}",
        String::from_utf8_lossy(&forced.stderr)
    );

    let log = env.read_log("send-log.txt");
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(
        lines,
        vec![
            "-- t_worker-1 Please run cargo test",
            "--force -- t_worker-1 Wrap up now"
        ]
    );

    // Rejects empty message and invalid slug before calling hc
    let empty_msg = env.run(&["send", "worker-1", "   "]);
    assert!(!empty_msg.status.success());
    let bad_slug = env.run(&["send", "BAD SLUG!", "hello"]);
    assert!(!bad_slug.status.success());

    // Log must remain unchanged after rejected calls
    let log_after = env.read_log("send-log.txt");
    assert_eq!(log_after, log);
}

#[test]
fn test_send_delivers_dash_prefixed_messages_as_plain_text() {
    let env = LifecycleTestEnv::new();
    env.spawn_claude("worker-dash", "worker", "Dash send test");

    for (label, args) in [
        (
            "markdown list",
            vec!["send", "--", "worker-dash", "- a list item"],
        ),
        ("short option", vec!["send", "--", "worker-dash", "-x go"]),
        (
            "force as text",
            vec!["send", "--", "worker-dash", "--force"],
        ),
        (
            "force option with force text",
            vec!["send", "--force", "--", "worker-dash", "--force"],
        ),
        (
            "force option with list text",
            vec!["send", "--force", "--", "worker-dash", "- a list item"],
        ),
    ] {
        let out = env.run(&args);
        assert!(
            out.status.success(),
            "{label} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let parsed = env.read_log("send-parsed.txt");
    let lines: Vec<&str> = parsed.lines().collect();
    assert_eq!(
        lines,
        vec![
            "force=0\tt_worker-dash\t- a list item",
            "force=0\tt_worker-dash\t-x go",
            "force=0\tt_worker-dash\t--force",
            "force=1\tt_worker-dash\t--force",
            "force=1\tt_worker-dash\t- a list item",
        ]
    );
}

#[test]
fn test_send_accepts_dash_prefixed_messages_without_double_dash() {
    let env = LifecycleTestEnv::new();
    env.spawn_claude("worker-1", "worker", "No-double-dash send test");

    for (label, args) in [
        ("markdown list", vec!["send", "worker-1", "- a list item"]),
        ("short option", vec!["send", "worker-1", "-x go"]),
        (
            "force before slug with list text",
            vec!["send", "--force", "worker-1", "- a list item"],
        ),
        (
            "force after list text",
            vec!["send", "worker-1", "- a list item", "--force"],
        ),
    ] {
        let out = env.run(&args);
        assert!(
            out.status.success(),
            "{label} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let parsed = env.read_log("send-parsed.txt");
    let lines: Vec<&str> = parsed.lines().collect();
    assert_eq!(
        lines,
        vec![
            "force=0\tt_worker-1\t- a list item",
            "force=0\tt_worker-1\t-x go",
            "force=1\tt_worker-1\t- a list item",
            "force=1\tt_worker-1\t- a list item",
        ]
    );
}

#[test]
fn test_close_refuses_dirty_worktree_without_force_and_leaves_everything_intact() {
    let env = LifecycleTestEnv::new();
    let spawned = env.spawn_claude("dirty-run", "worker", "Dirty close guard");
    let worktree = PathBuf::from(spawned["worktree"].as_str().unwrap());
    let run_dir = env.data_dir.join("runs/dirty-run");
    let tmp_dir = run_dir.join("tmp");

    // Create uncommitted worktree changes + learnings + heavy tmp file
    fs::write(worktree.join("wip.rs"), "fn unfinished() {}\n").unwrap();
    fs::write(worktree.join("notes.txt"), "more wip\n").unwrap();
    fs::write(run_dir.join("learnings.md"), "- Important discovery\n").unwrap();
    let big_file = tmp_dir.join("huge.log");
    fs::write(&big_file, vec![b'x'; 80 * 1024]).unwrap();

    // Attempt close WITHOUT --force or --keep-worktree
    let out = env.run(&["close", "dirty-run"]);
    assert!(
        !out.status.success(),
        "close MUST refuse dirty worktree without --force"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&worktree.to_string_lossy().to_string()),
        "error must name worktree path: {stderr}"
    );
    assert!(
        stderr.contains('2'),
        "error must mention uncommitted file count (2): {stderr}"
    );
    assert!(
        stderr.contains("--force") && stderr.contains("--keep-worktree"),
        "error must instruct --force or --keep-worktree: {stderr}"
    );

    // Verify ZERO mutations occurred:
    // 1. hc kill / rm were NOT called
    assert!(
        env.read_log("cmd-log.txt").is_empty(),
        "hc kill/rm must NOT run when dirty guard aborts"
    );
    assert!(env.hc_state_dir.join("get-dirty-run.json").exists());
    // 2. learnings.md was not moved, and nothing was written in the brain
    assert!(run_dir.join("learnings.md").exists());
    assert!(!run_dir.join("learnings.captured.md").exists());
    assert!(!env.config_dir.join("projects").exists());
    // 3. tmp/ heavy file was NOT pruned
    assert!(big_file.exists());
    // 4. worktree and branch are intact
    assert!(worktree.is_dir());
    assert!(env.branch_exists("orq/dirty-run"));
    // 5. meta.json still has closed_at = null
    let meta: Value =
        serde_json::from_str(&fs::read_to_string(run_dir.join("meta.json")).unwrap()).unwrap();
    assert!(meta["closed_at"].is_null());
}

#[test]
fn test_close_prints_learnings_prunes_heavy_tmp_keeps_small_text_and_dot_keep_kills_hc_and_preserves_branch()
 {
    let env = LifecycleTestEnv::new();
    let spawned = env.spawn_claude("clean-run", "sub-orchestrator", "Clean close test");
    let worktree = PathBuf::from(spawned["worktree"].as_str().unwrap());
    let run_dir = env.data_dir.join("runs/clean-run");
    let tmp_dir = run_dir.join("tmp");

    // Make a real commit on branch orq/clean-run (leaving worktree clean!)
    fs::write(
        worktree.join("feature.rs"),
        "pub fn ok() -> bool { true }\n",
    )
    .unwrap();
    env.git(&worktree, &["add", "feature.rs"]);
    env.git(&worktree, &["commit", "-m", "feat: implement feature"]);

    // A report that proposes learnings
    fs::write(
        run_dir.join("report.md"),
        "## Learnings\n\n- Cargo workspace builds faster with thin debuginfo.\n- Reuse HcClient.\n",
    )
    .unwrap();

    // Populate tmp/ with:
    // - small UTF-8 text (<= 64 KiB) -> KEPT
    // - exact 64 KiB UTF-8 text -> KEPT
    // - > 64 KiB UTF-8 text -> PRUNED
    // - small binary file (contains NUL byte) -> PRUNED
    // - small invalid UTF-8 file -> PRUNED
    // - nested subdir with only heavy file -> file PRUNED and empty subdir REMOVED
    // - tmp/.keep/ with a 100 KiB binary file -> KEPT UNTOUCHED!
    let small_txt = tmp_dir.join("notes.txt");
    let exact_64k = tmp_dir.join("exact64k.txt");
    let heavy_txt = tmp_dir.join("heavy.log");
    let bin_file = tmp_dir.join("small.bin");
    let bad_utf8 = tmp_dir.join("invalid.utf8");
    let nested_dir = tmp_dir.join("nested/deep");
    let nested_heavy = nested_dir.join("dump.bin");
    let keep_dir = tmp_dir.join(".keep");
    let keep_heavy = keep_dir.join("preserve.bin");

    fs::create_dir_all(&nested_dir).unwrap();
    fs::create_dir_all(&keep_dir).unwrap();
    fs::write(&small_txt, "short utf-8 note\n").unwrap();
    fs::write(&exact_64k, vec![b'a'; 64 * 1024]).unwrap();
    fs::write(&heavy_txt, vec![b'b'; 64 * 1024 + 1]).unwrap();
    fs::write(&bin_file, b"header\x00binary-payload").unwrap();
    fs::write(&bad_utf8, [0xff, 0xfe, 0xfd]).unwrap();
    fs::write(&nested_heavy, vec![0u8; 256]).unwrap();
    fs::write(&keep_heavy, vec![0u8; 100 * 1024]).unwrap();

    // Simulate hc rm needing 2 retries after kill before succeeding
    fs::write(env.hc_state_dir.join("rm-retry-clean-run"), "2").unwrap();

    let out = env.run(&["close", "clean-run", "--json"]);
    assert!(
        out.status.success(),
        "close failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let json: Value = serde_json::from_slice(&out.stdout).expect("valid close JSON");
    assert_eq!(json["slug"], "clean-run");
    assert_eq!(json["proposals"], "proposed");
    assert_eq!(
        json["proposed_learnings"],
        "- Cargo workspace builds faster with thin debuginfo.\n- Reuse HcClient."
    );
    assert_eq!(json["pruned_files"], 4);
    assert_eq!(json["kept_files"], 3); // small_txt + exact_64k + keep_heavy
    assert_eq!(json["hc_killed"], true);
    assert_eq!(json["hc_removed"], true);
    assert_eq!(json["worktree_removed"], true);
    assert_eq!(json["branch"], "orq/clean-run");
    assert_eq!(json["branch_deleted"], false);
    assert!(json["closed_at"].as_str().unwrap().ends_with('Z'));

    // Nothing was written in the brain, and the report stays
    assert!(!env.config_dir.join("projects").exists());
    assert!(!env.config_dir.join("learnings").exists());
    assert!(run_dir.join("report.md").exists());

    // Verify tmp/ pruning results
    assert!(small_txt.exists(), "small UTF-8 file must be kept");
    assert!(exact_64k.exists(), "exact 64 KiB UTF-8 file must be kept");
    assert!(!heavy_txt.exists(), ">64 KiB file must be pruned");
    assert!(!bin_file.exists(), "binary NUL file must be pruned");
    assert!(!bad_utf8.exists(), "non-UTF8 file must be pruned");
    assert!(!nested_heavy.exists(), "nested binary file must be pruned");
    assert!(
        !tmp_dir.join("nested").exists(),
        "empty subdir left behind must be removed"
    );
    assert!(keep_heavy.exists(), "files under tmp/.keep must be kept");
    assert!(tmp_dir.exists(), "tmp/ itself must remain");

    // Verify hc kill and hc rm (with retries) ran
    let cmd_log = env.read_log("cmd-log.txt");
    assert!(cmd_log.contains("kill clean-run"));
    assert!(cmd_log.contains("rm clean-run"));
    assert!(env.hc_state_dir.join("removed-clean-run").exists());

    // Verify worktree removed AND branch orq/clean-run PRESERVED with its commit!
    assert!(!worktree.exists(), "worktree should be removed");
    assert!(
        env.branch_exists("orq/clean-run"),
        "branch orq/clean-run MUST be preserved by default"
    );
    let log_on_branch = env.git(&env.repo_dir, &["log", "-1", "--oneline", "orq/clean-run"]);
    assert!(log_on_branch.contains("feat: implement feature"));

    // Verify meta.json updated with closed_at
    let meta: Value =
        serde_json::from_str(&fs::read_to_string(run_dir.join("meta.json")).unwrap()).unwrap();
    assert!(meta["closed_at"].as_str().unwrap().ends_with('Z'));

    // A retry of `close` has nothing left to do
    let retry = env.run(&["close", "clean-run", "--json"]);
    assert!(
        retry.status.success(),
        "retrying close should succeed cleanly: {}",
        String::from_utf8_lossy(&retry.stderr)
    );
    let retry_json: Value = serde_json::from_slice(&retry.stdout).unwrap();
    assert_eq!(retry_json["already_closed"], true);
    assert_eq!(retry_json["proposed_learnings"], Value::Null);
}

#[test]
fn test_close_force_and_delete_branch_cleans_dirty_worktree_and_branch() {
    let env = LifecycleTestEnv::new();
    let spawned = env.spawn_claude("force-del", "worker", "Force delete test");
    let worktree = PathBuf::from(spawned["worktree"].as_str().unwrap());

    // Add an unmerged commit AND uncommitted changes so only `--force --delete-branch` deletes both
    fs::write(worktree.join("unmerged.txt"), "unmerged commit\n").unwrap();
    env.git(&worktree, &["add", "unmerged.txt"]);
    env.git(&worktree, &["commit", "-m", "unmerged commit"]);
    fs::write(worktree.join("dirty.txt"), "uncommitted change\n").unwrap();

    let out = env.run(&["close", "force-del", "--force", "--delete-branch", "--json"]);
    assert!(
        out.status.success(),
        "close --force --delete-branch failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["worktree_removed"], true);
    assert_eq!(json["branch_deleted"], true);
    assert!(!worktree.exists());
    assert!(
        !env.branch_exists("orq/force-del"),
        "branch should be deleted when --delete-branch --force is passed"
    );
}

#[test]
fn test_close_tmp_pruning_never_follows_symlinks() {
    let env = LifecycleTestEnv::new();
    env.spawn_claude("symlink-run", "worker", "Symlink safety test");
    let tmp_dir = env.data_dir.join("runs/symlink-run/tmp");

    // Create external directory and external heavy file outside runs/<slug>/tmp/
    let outside_dir = env.root.path().join("outside-precious");
    fs::create_dir_all(&outside_dir).unwrap();
    let outside_dir_file = outside_dir.join("precious.bin");
    fs::write(&outside_dir_file, vec![0u8; 128 * 1024]).unwrap();

    let outside_single = env.root.path().join("outside-big.bin");
    fs::write(&outside_single, vec![0u8; 128 * 1024]).unwrap();

    // Place symlinks inside tmp/ pointing to the external directory and file
    let dir_link = tmp_dir.join("link-to-dir");
    let file_link = tmp_dir.join("sub/link-to-file");
    fs::create_dir_all(tmp_dir.join("sub")).unwrap();
    symlink(&outside_dir, &dir_link).unwrap();
    symlink(&outside_single, &file_link).unwrap();

    let out = env.run(&["close", "symlink-run", "--keep-worktree", "--json"]);
    assert!(
        out.status.success(),
        "close with symlinks in tmp/ failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["worktree_kept"], true);
    assert_eq!(json["worktree_removed"], false);
    assert_eq!(json["pruned_files"], 2);

    // Symlinks themselves are unlinked, and empty subdir removed
    assert!(fs::symlink_metadata(&dir_link).is_err());
    assert!(fs::symlink_metadata(&file_link).is_err());
    assert!(!tmp_dir.join("sub").exists());

    // External targets MUST be completely untouched!
    assert!(
        outside_dir_file.exists(),
        "pruning MUST NEVER recurse into symlinked directories"
    );
    assert!(
        outside_single.exists(),
        "pruning MUST NEVER delete symlink targets"
    );
    assert_eq!(fs::metadata(&outside_dir_file).unwrap().len(), 128 * 1024);
    assert_eq!(fs::metadata(&outside_single).unwrap().len(), 128 * 1024);
}

#[test]
fn test_close_refuses_nested_git_worktree_with_uncommitted_files_even_with_force() {
    let env = LifecycleTestEnv::new();
    let leader = env.spawn_claude("lead-nested", "sub-orchestrator", "Leader task");
    let leader_wt = PathBuf::from(leader["worktree"].as_str().unwrap());
    let leader_run_dir = env.data_dir.join("runs/lead-nested");
    let leader_learnings = leader_run_dir.join("learnings.md");
    fs::write(&leader_learnings, "- leader learning\n").unwrap();

    // Create a nested child worktree inside <leader_wt>/.orq/kid with real uncommitted work.
    // Because `.orq/` is ignored in `.git/info/exclude`, git status on the leader sees nothing.
    let nested_wt = leader_wt.join(".orq/kid");
    fs::create_dir_all(leader_wt.join(".orq")).unwrap();
    env.git(
        &leader_wt,
        &[
            "worktree",
            "add",
            "-b",
            "orq/kid",
            &nested_wt.to_string_lossy(),
            "HEAD",
        ],
    );
    let kid_file = nested_wt.join("uncommitted-work.txt");
    fs::write(&kid_file, "precious child edits\n").unwrap();

    // Confirm the bug precondition: leader's own git status is clean.
    assert!(
        env.git(&leader_wt, &["status", "--porcelain"])
            .trim()
            .is_empty(),
        "leader worktree looks clean to git because .orq/ is excluded"
    );

    // 1. Plain `close` refuses and names the nested worktree & .orq/, preserving all files.
    let out = env.run(&["close", "lead-nested"]);
    assert!(!out.status.success(), "close MUST refuse nested worktree");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&nested_wt.to_string_lossy().into_owned()),
        "error should name nested worktree: {stderr}"
    );
    assert!(
        stderr.contains("worktree remove") && stderr.contains("commit its 1 uncommitted file(s)"),
        "error should explain what to do: {stderr}"
    );
    assert!(
        stderr.contains("--force"),
        "error should clarify --force scope: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(&kid_file).unwrap(),
        "precious child edits\n",
        "child's uncommitted file MUST survive refusal"
    );
    assert!(leader_learnings.exists(), "no mutations before refusal");
    assert!(!env.hc_state_dir.join("killed-lead-nested").exists());

    // 2. `--force` MUST NOT skip the nested worktree check.
    let out_force = env.run(&["close", "lead-nested", "--force"]);
    assert!(
        !out_force.status.success(),
        "close --force MUST NOT delete nested child worktree"
    );
    assert_eq!(
        fs::read_to_string(&kid_file).unwrap(),
        "precious child edits\n",
        "child's uncommitted file MUST survive --force refusal"
    );
    assert!(!env.hc_state_dir.join("killed-lead-nested").exists());

    // 3. Even a CLEAN nested registered worktree (inside or outside `.orq/`) still blocks.
    env.git(&nested_wt, &["add", "uncommitted-work.txt"]);
    env.git(&nested_wt, &["commit", "-m", "commit kid work"]);
    let out_clean_nested = env.run(&["close", "lead-nested", "--force"]);
    assert!(
        !out_clean_nested.status.success(),
        "clean nested registered git worktree MUST still block close --force"
    );
    assert!(kid_file.exists());

    // 4. Remove the nested worktree -> leader closes cleanly (even with empty `.orq/` remaining).
    env.git(
        &env.repo_dir,
        &["worktree", "remove", &nested_wt.to_string_lossy()],
    );
    assert!(leader_wt.join(".orq").is_dir());
    let out_ok = env.run(&["close", "lead-nested", "--json"]);
    assert!(
        out_ok.status.success(),
        "leader should close once nested worktree is removed: stderr={}",
        String::from_utf8_lossy(&out_ok.stderr)
    );
    assert!(!leader_wt.exists());
}

#[test]
fn test_close_refuses_clean_nested_worktree_outside_orq_and_non_empty_orq_and_keep_worktree_skips_only_worktree()
 {
    let env = LifecycleTestEnv::new();
    let leader = env.spawn_claude("lead-misc", "sub-orchestrator", "Leader misc");
    let leader_wt = PathBuf::from(leader["worktree"].as_str().unwrap());

    // 1. Clean registered git worktree outside `.orq/`
    let outside_orq_wt = leader_wt.join("sub-worktree");
    env.git(
        &leader_wt,
        &[
            "worktree",
            "add",
            "-b",
            "orq/sub-wt",
            &outside_orq_wt.to_string_lossy(),
            "HEAD",
        ],
    );
    let out = env.run(&["close", "lead-misc", "--force"]);
    assert!(
        !out.status.success(),
        "nested worktree outside .orq/ MUST block close even with --force"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&outside_orq_wt.to_string_lossy().into_owned()),
        "stderr={stderr}"
    );
    assert!(outside_orq_wt.is_dir());

    // Remove the outside_orq_wt and instead leave a non-empty unregistered `.orq/` directory.
    env.git(
        &env.repo_dir,
        &["worktree", "remove", &outside_orq_wt.to_string_lossy()],
    );
    let orphan_dir = leader_wt.join(".orq/leftover-kid");
    fs::create_dir_all(&orphan_dir).unwrap();
    let orphan_file = orphan_dir.join("draft.rs");
    fs::write(&orphan_file, "fn draft() {}\n").unwrap();

    let out_orq = env.run(&["close", "lead-misc", "--force"]);
    assert!(
        !out_orq.status.success(),
        "non-empty .orq/ directory MUST block close even with --force"
    );
    let stderr_orq = String::from_utf8_lossy(&out_orq.stderr);
    assert!(stderr_orq.contains("leftover-kid"), "stderr={stderr_orq}");
    assert_eq!(fs::read_to_string(&orphan_file).unwrap(), "fn draft() {}\n");

    // `--keep-worktree` skips the worktree/.orq/ part (when no open child runs exist) and keeps the files intact.
    let out_keep = env.run(&["close", "lead-misc", "--keep-worktree", "--json"]);
    assert!(
        out_keep.status.success(),
        "close --keep-worktree should succeed when only worktree/.orq/ is present: stderr={}",
        String::from_utf8_lossy(&out_keep.stderr)
    );
    assert_eq!(fs::read_to_string(&orphan_file).unwrap(), "fn draft() {}\n");
    assert!(leader_wt.is_dir());
}

#[test]
fn test_close_refuses_open_child_runs_live_chain_and_unclosed_meta_even_with_force_or_keep_worktree()
 {
    let env = LifecycleTestEnv::new();
    let leader = env.spawn_claude("lead-live", "sub-orchestrator", "Leader with live kids");
    let leader_addr = leader["hc_address"].as_str().unwrap().to_string();
    let leader_wt = PathBuf::from(leader["worktree"].as_str().unwrap());

    // 1. Live `galaxy=1` grandchild reachable via an intermediate non-galaxy terminal.
    env.set_hc_ls(
        r#"{"terminals":[
            {"address":"t_grandkid","agent":"agy","cwd":"/tmp/gk","name":"grandkid","parent":"t_mid","state":"live","status":"working","turn":1}
        ]}"#,
    );
    env.set_hc_ls_all(&format!(
        r#"{{"terminals":[
            {{"address":"{leader_addr}","agent":"claude","cwd":"{}","name":"lead-live","parent":"t0","state":"live","turn":1}},
            {{"address":"t_mid","agent":"sh","cwd":"/tmp/mid","name":"helper-shell","parent":"{leader_addr}","state":"live","turn":0}},
            {{"address":"t_grandkid","agent":"agy","cwd":"/tmp/gk","name":"grandkid","parent":"t_mid","state":"live","status":"working","turn":1}}
        ]}}"#,
        leader_wt.display()
    ));

    for extra in [&[][..], &["--force"][..], &["--keep-worktree"][..]] {
        let mut args = vec!["close", "lead-live"];
        args.extend_from_slice(extra);
        let out = env.run(&args);
        assert!(
            !out.status.success(),
            "close with {extra:?} MUST refuse while live descendant exists"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("grandkid"), "stderr={stderr}");
        assert!(
            stderr.contains("vesapa-galaxy close grandkid"),
            "stderr={stderr}"
        );
        assert!(stderr.contains("--force"), "stderr={stderr}");
        assert!(!env.hc_state_dir.join("killed-lead-live").exists());
    }

    // Clear live terminals so only an unclosed child run on disk (no `closed_at`) remains.
    env.set_hc_ls(r#"{"terminals":[]}"#);
    env.set_hc_ls_all(r#"{"terminals":[]}"#);

    // Spawn a real child run with parent_terminal = leader_addr, and put an uncommitted file in its worktree.
    let kid_out = env.run_with_env(
        &[
            "spawn",
            "--name",
            "kid-run",
            "--repo",
            &env.repo_dir.to_string_lossy(),
            "--runtime",
            "claude",
            "--role",
            "worker",
            "--task",
            "Child task",
            "--json",
        ],
        &[("HC_TERMINAL_ID", &leader_addr)],
    );
    assert!(
        kid_out.status.success(),
        "spawn kid-run failed: {}",
        String::from_utf8_lossy(&kid_out.stderr)
    );
    let kid_json: Value = serde_json::from_slice(&kid_out.stdout).unwrap();
    let kid_wt = PathBuf::from(kid_json["worktree"].as_str().unwrap());
    let kid_meta_path = env.data_dir.join("runs/kid-run/meta.json");
    // Ensure kid's meta.json records parent_terminal == leader_addr (FAKE_HC_SCRIPT returns "t0" on run).
    let mut kid_meta: Value =
        serde_json::from_str(&fs::read_to_string(&kid_meta_path).unwrap()).unwrap();
    kid_meta["parent_terminal"] = Value::String(leader_addr.clone());
    fs::write(
        &kid_meta_path,
        serde_json::to_vec_pretty(&kid_meta).unwrap(),
    )
    .unwrap();
    let kid_file = kid_wt.join("child-changes.txt");
    fs::write(&kid_file, "uncommitted child work\n").unwrap();

    // Remove kid from hc so only its unclosed meta.json exists.
    env.remove_hc_get("kid-run");

    for extra in [&[][..], &["--force"][..], &["--keep-worktree"][..]] {
        let mut args = vec!["close", "lead-live"];
        args.extend_from_slice(extra);
        let out = env.run(&args);
        assert!(
            !out.status.success(),
            "close with {extra:?} MUST refuse while unclosed child metadata exists"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("kid-run"), "stderr={stderr}");
        assert!(
            stderr.contains("vesapa-galaxy close kid-run"),
            "stderr={stderr}"
        );
        assert_eq!(
            fs::read_to_string(&kid_file).unwrap(),
            "uncommitted child work\n"
        );
    }

    // Commit kid's work, close kid normally, then leader closes normally!
    env.git(&kid_wt, &["add", "child-changes.txt"]);
    env.git(&kid_wt, &["commit", "-m", "kid commit"]);
    let close_kid = env.run(&["close", "kid-run", "--json"]);
    assert!(
        close_kid.status.success(),
        "closing kid should succeed: {}",
        String::from_utf8_lossy(&close_kid.stderr)
    );

    let close_lead = env.run(&["close", "lead-live", "--json"]);
    assert!(
        close_lead.status.success(),
        "closing leader after closing its child should succeed: {}",
        String::from_utf8_lossy(&close_lead.stderr)
    );
    assert!(!leader_wt.exists());
}

#[test]
fn test_close_blocks_on_older_metadata_in_doubt_until_it_names_its_parent() {
    let env = LifecycleTestEnv::new();
    let leader = env.spawn_claude("lead-new", "sub-orchestrator", "New leader");
    let leader_addr = leader["hc_address"].as_str().unwrap().to_string();

    // An open run from before `parent_run` existed whose parent_terminal equals leader_addr: maybe
    // a child, maybe the child of somebody who had that address before. No clock can tell.
    let old_run_dir = env.data_dir.join("runs/old-orphan");
    fs::create_dir_all(old_run_dir.join("tmp")).unwrap();
    let mut old_meta = serde_json::json!({
        "slug": "old-orphan",
        "repo_name": "demo-repo",
        "repo_root": env.repo_dir,
        "worktree": env.root.path().join("gone-old-wt"),
        "branch": "orq/old-orphan",
        "runtime": "agy",
        "role": "worker",
        "account": "default",
        "model": null,
        "effort": null,
        "mode": null,
        "hc_address": "t_old",
        "hc_name": "old-orphan",
        "machine": null,
        "parent_terminal": leader_addr,
        "created_at": "2020-01-01T00:00:00Z",
        "closed_at": null,
        "prompt_file": old_run_dir.join("prompt.md"),
        "report_file": old_run_dir.join("report.md"),
        "learnings_file": old_run_dir.join("learnings.md"),
        "tmp_dir": old_run_dir.join("tmp")
    });
    fs::write(
        old_run_dir.join("meta.json"),
        serde_json::to_vec_pretty(&old_meta).unwrap(),
    )
    .unwrap();

    let refused = env.run(&["close", "lead-new", "--json"]);
    assert!(!refused.status.success(), "in doubt, close MUST refuse");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("vesapa-galaxy close old-orphan")
            && stderr.contains(r#"set `"parent_run": null`"#),
        "stderr={stderr}"
    );

    // The way out of the message works
    old_meta["parent_run"] = Value::Null;
    fs::write(old_run_dir.join("meta.json"), old_meta.to_string()).unwrap();
    let out = env.run(&["close", "lead-new", "--json"]);
    assert!(
        out.status.success(),
        "a run without a parent run must not block: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Also test idempotent retry of closing `lead-new` after its address was reused in `hc` by a
    // newer terminal that spawned its own live child: must NOT falsely block `lead-new`.
    env.set_hc_ls(&format!(
        r#"{{"terminals":[
            {{"address":"t_fresh_kid","agent":"agy","cwd":"/tmp/fk","name":"fresh-kid","parent":"{leader_addr}","state":"live","status":"working","turn":1}}
        ]}}"#
    ));
    env.set_hc_ls_all(&format!(
        r#"{{"terminals":[
            {{"address":"{leader_addr}","agent":"claude","cwd":"/tmp/other","name":"brand-new-leader","parent":"t0","state":"live","turn":1}},
            {{"address":"t_fresh_kid","agent":"agy","cwd":"/tmp/fk","name":"fresh-kid","parent":"{leader_addr}","state":"live","status":"working","turn":1}}
        ]}}"#
    ));
    let retry = env.run(&["close", "lead-new", "--json"]);
    assert!(
        retry.status.success(),
        "reused terminal address owned by another leader must not block close: stderr={}",
        String::from_utf8_lossy(&retry.stderr)
    );
}

#[test]
fn test_close_fails_closed_when_hc_is_unreachable() {
    let env = LifecycleTestEnv::new();
    let leader = env.spawn_claude("lead-down", "sub-orchestrator", "HC down test");
    let leader_wt = PathBuf::from(leader["worktree"].as_str().unwrap());
    let leader_file = leader_wt.join("keep-me.txt");
    fs::write(&leader_file, "important\n").unwrap();

    // Stub hc that fails with a connection error on `ls` (even if `get` says not found or fails).
    let broken_hc = write_executable(
        &env.root.path().join("broken-hc"),
        "#!/usr/bin/env sh\necho 'connection refused: hc daemon not running' >&2\nexit 1\n",
    );
    let broken_hc_str = broken_hc.to_string_lossy().into_owned();

    let out = env.run_with_env(
        &["close", "lead-down", "--force"],
        &[("VESAPA_GALAXY_HC_BIN", &broken_hc_str)],
    );
    assert!(
        !out.status.success(),
        "close MUST refuse when hc is unreachable, even with --force"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("cannot reach") || stderr.contains("connection refused"),
        "stderr={stderr}"
    );
    assert!(
        leader_wt.is_dir(),
        "worktree MUST remain intact when hc is unreachable"
    );
    assert_eq!(fs::read_to_string(&leader_file).unwrap(), "important\n");

    // Also test when `hc get` returns not-found, but `hc ls` is unreachable: must still refuse!
    let ls_broken_hc = write_executable(
        &env.root.path().join("ls-broken-hc"),
        "#!/usr/bin/env sh\nif [ \"$1\" = \"get\" ]; then echo '{\"error\":{\"kind\":\"not_found\"}}' >&2; exit 3; fi\necho 'daemon socket error' >&2\nexit 1\n",
    );
    let ls_broken_str = ls_broken_hc.to_string_lossy().into_owned();
    let out_ls = env.run_with_env(
        &["close", "lead-down", "--force"],
        &[("VESAPA_GALAXY_HC_BIN", &ls_broken_str)],
    );
    assert!(
        !out_ls.status.success(),
        "close MUST refuse when hc ls fails even if hc get said not found"
    );
    assert!(leader_wt.is_dir());
    assert_eq!(fs::read_to_string(&leader_file).unwrap(), "important\n");
}

#[test]
fn test_close_help_explains_force_does_not_override_children_or_nested_worktrees() {
    let env = LifecycleTestEnv::new();
    let out = env.run(&["close", "--help"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("open child") && stdout.contains("nested worktree"),
        "close --help should explain --force scope:\n{stdout}"
    );
}

fn run_lifecycle_bounded(
    env: &LifecycleTestEnv,
    args: &[&str],
    extra_env: &[(&str, &str)],
    limit: Duration,
) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
    cmd.env("HOME", &env.real_home)
        .env("VESAPA_GALAXY_HC_BIN", &env.fake_hc)
        .env("VESAPA_GALAXY_AGY_BIN", &env.fake_agy)
        .env("VESAPA_GALAXY_CLAUDE_BIN", &env.fake_claude)
        .env("FAKE_HC_STATE_DIR", &env.hc_state_dir)
        .env("VESAPA_GALAXY_TRUST_WAIT_MS", "0")
        .env_remove("VESAPA_GALAXY_REAL_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME")
        .env_remove("CARGO_HOME")
        .env_remove("RUSTUP_HOME")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env_remove("HC_TERMINAL_ID")
        .arg("--config-dir")
        .arg(&env.config_dir)
        .arg("--data-dir")
        .arg(&env.data_dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    for (k, v) in extra_env {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().expect("spawn vesapa-galaxy");
    let pgid = child.id();
    let deadline = Instant::now() + limit;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = Command::new("sh")
                .args(["-c", r#"kill -s KILL -- "-$0" 2>/dev/null"#])
                .arg(pgid.to_string())
                .status();
            let _ = child.kill();
            let _ = child.wait();
            panic!("command did not finish within {limit:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_end(&mut stderr)
        .unwrap();
    let status = child.wait().unwrap();
    Output {
        status,
        stdout,
        stderr,
    }
}

#[test]
fn test_hc_send_times_out_and_warns_text_may_still_arrive() {
    let env = LifecycleTestEnv::new();
    env.spawn_claude("send-hang", "worker", "Hang send test");
    fs::write(env.hc_state_dir.join("hang-send"), "1").unwrap();

    let out = run_lifecycle_bounded(
        &env,
        &["send", "send-hang", "hello"],
        &[("VESAPA_GALAXY_HC_SEND_TIMEOUT_MS", "300")],
        Duration::from_secs(3),
    );
    assert!(!out.status.success(), "hung send must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("did not answer within 300 ms"),
        "expected timeout in stderr, got: {stderr}"
    );
    assert!(
        stderr.contains("may still arrive"),
        "send timeout must warn that text may still arrive, got: {stderr}"
    );
}

#[test]
fn test_hc_read_kill_and_rm_time_out_promptly() {
    let env = LifecycleTestEnv::new();
    let spawned = env.spawn_claude("ops-hang", "worker", "Hang ops test");
    let worktree = PathBuf::from(spawned["worktree"].as_str().unwrap());

    // 1. read --screen
    fs::write(env.hc_state_dir.join("hang-read"), "1").unwrap();
    let read_out = run_lifecycle_bounded(
        &env,
        &["read", "ops-hang", "--screen"],
        &[("VESAPA_GALAXY_HC_TIMEOUT_MS", "300")],
        Duration::from_secs(3),
    );
    fs::remove_file(env.hc_state_dir.join("hang-read")).unwrap();
    assert!(!read_out.status.success(), "hung read must fail");
    let read_err = String::from_utf8_lossy(&read_out.stderr);
    assert!(
        read_err.contains("did not answer within 300 ms"),
        "read stderr: {read_err}"
    );

    // 2. kill during close
    fs::write(env.hc_state_dir.join("hang-kill"), "1").unwrap();
    let kill_out = run_lifecycle_bounded(
        &env,
        &["close", "ops-hang"],
        &[("VESAPA_GALAXY_HC_TIMEOUT_MS", "300")],
        Duration::from_secs(3),
    );
    fs::remove_file(env.hc_state_dir.join("hang-kill")).unwrap();
    assert!(!kill_out.status.success(), "hung kill must fail close");
    let kill_err = String::from_utf8_lossy(&kill_out.stderr);
    assert!(
        kill_err.contains("did not answer within 300 ms"),
        "kill stderr: {kill_err}"
    );
    assert!(
        worktree.is_dir(),
        "worktree must remain when hc kill times out"
    );

    // 3. rm during close (close retries rm, each attempt bounded so it fails well before hanging)
    fs::write(env.hc_state_dir.join("hang-rm"), "1").unwrap();
    let rm_out = run_lifecycle_bounded(
        &env,
        &["close", "ops-hang"],
        &[("VESAPA_GALAXY_HC_TIMEOUT_MS", "150")],
        Duration::from_secs(5),
    );
    fs::remove_file(env.hc_state_dir.join("hang-rm")).unwrap();
    assert!(!rm_out.status.success(), "hung rm must fail close");
    let rm_err = String::from_utf8_lossy(&rm_out.stderr);
    assert!(
        rm_err.contains("did not answer within 150 ms"),
        "rm stderr: {rm_err}"
    );
}

#[test]
fn test_legacy_meta_with_task_ref_works_across_commands() {
    let env = LifecycleTestEnv::new();
    let spawned = env.spawn_claude("legacy-run", "worker", "Legacy metadata test");
    let worktree = PathBuf::from(spawned["worktree"].as_str().unwrap());
    let run_dir = env.data_dir.join("runs/legacy-run");
    let meta_path = run_dir.join("meta.json");

    fs::write(
        run_dir.join("report.md"),
        "# Legacy Report\nCompleted cleanly.\n",
    )
    .unwrap();

    // Inject the retired `task_ref` field that older runs recorded in meta.json.
    let mut raw_meta: Value =
        serde_json::from_str(&fs::read_to_string(&meta_path).unwrap()).unwrap();
    raw_meta["task_ref"] = Value::String("legacy-task#T1".to_string());
    fs::write(&meta_path, serde_json::to_vec_pretty(&raw_meta).unwrap()).unwrap();

    // Live terminal views: `ls`, `status`, `read`, `map --json`.
    let wt_str = worktree.to_string_lossy();
    env.set_hc_ls(&format!(
        r#"{{"terminals":[{{"address":"t_legacy-run","agent":"claude","cwd":"{wt_str}","name":"legacy-run","parent":"t0","state":"live","status":"working","turn":1}}]}}"#
    ));
    fs::write(
        env.hc_state_dir.join("events.json"),
        format!(
            r#"{{"seq":1,"terminals":[{{"address":"t_legacy-run","agent":"claude","cwd":"{wt_str}","name":"legacy-run","parent":"t0","state":"live","status":{{"app":"claude","msg":"","state":"working"}},"turn":1,"labels":{{"galaxy":"1","slug":"legacy-run","repo":"demo-repo","role":"worker","runtime":"claude","branch":"orq/legacy-run"}}}}]}}"#
        ),
    )
    .unwrap();

    let ls_out = env.run(&["ls", "--json"]);
    assert!(
        ls_out.status.success(),
        "ls failed: {}",
        String::from_utf8_lossy(&ls_out.stderr)
    );
    let ls_entries: Value = serde_json::from_slice(&ls_out.stdout).unwrap();
    let ls_arr = ls_entries.as_array().unwrap();
    assert_eq!(ls_arr.len(), 1);
    assert_eq!(ls_arr[0]["slug"], "legacy-run");
    assert_eq!(ls_arr[0]["repo_name"], "demo-repo");
    assert_eq!(ls_arr[0]["branch"], "orq/legacy-run");
    assert_eq!(ls_arr[0]["has_report"], true);

    let status_out = env.run(&["status", "legacy-run", "--json"]);
    assert!(
        status_out.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_json: Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(status_json["slug"], "legacy-run");
    assert_eq!(status_json["meta"]["slug"], "legacy-run");
    assert_eq!(status_json["meta"]["branch"], "orq/legacy-run");
    assert!(status_json["meta"].get("task_ref").is_none());

    let read_out = env.run(&["read", "legacy-run", "--report"]);
    assert!(
        read_out.status.success(),
        "read --report failed: {}",
        String::from_utf8_lossy(&read_out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&read_out.stdout),
        "# Legacy Report\nCompleted cleanly.\n"
    );

    let map_live = env.run(&["map", "--json"]);
    assert!(
        map_live.status.success(),
        "map --json (live) failed: {}",
        String::from_utf8_lossy(&map_live.stderr)
    );
    let map_live_json: Value = serde_json::from_slice(&map_live.stdout).unwrap();
    let live_workers = map_live_json["workers"].as_array().unwrap();
    assert_eq!(live_workers.len(), 1);
    assert_eq!(live_workers[0]["slug"], "legacy-run");
    assert_eq!(live_workers[0]["project"], "demo-repo");

    // Disk-only views (no terminal in `hc`): `ls --all` and `map --json` still load meta.json.
    env.set_hc_ls_all(r#"{"terminals":[]}"#);
    fs::write(
        env.hc_state_dir.join("events.json"),
        r#"{"seq":1,"terminals":[]}"#,
    )
    .unwrap();

    let ls_all_out = env.run(&["ls", "--all", "--json"]);
    assert!(
        ls_all_out.status.success(),
        "ls --all failed: {}",
        String::from_utf8_lossy(&ls_all_out.stderr)
    );
    let ls_all_entries: Value = serde_json::from_slice(&ls_all_out.stdout).unwrap();
    let ls_all_arr = ls_all_entries.as_array().unwrap();
    assert_eq!(ls_all_arr.len(), 1);
    assert_eq!(ls_all_arr[0]["slug"], "legacy-run");
    assert_eq!(ls_all_arr[0]["hc_state"], "gone");
    assert_eq!(ls_all_arr[0]["has_report"], true);

    let map_disk = env.run(&["map", "--json"]);
    assert!(
        map_disk.status.success(),
        "map --json (disk) failed: {}",
        String::from_utf8_lossy(&map_disk.stderr)
    );
    let map_disk_json: Value = serde_json::from_slice(&map_disk.stdout).unwrap();
    let disk_workers = map_disk_json["workers"].as_array().unwrap();
    assert_eq!(disk_workers.len(), 1);
    assert_eq!(disk_workers[0]["slug"], "legacy-run");
    assert_eq!(disk_workers[0]["project"], "demo-repo");

    // `close` reads the legacy meta.json, cleans up, and records `closed_at`.
    let close_out = env.run(&["close", "legacy-run", "--json"]);
    assert!(
        close_out.status.success(),
        "close failed: {}",
        String::from_utf8_lossy(&close_out.stderr)
    );
    let close_json: Value = serde_json::from_slice(&close_out.stdout).unwrap();
    assert_eq!(close_json["slug"], "legacy-run");
    assert_eq!(close_json["worktree_removed"], true);
    assert!(!close_json["closed_at"].as_str().unwrap().is_empty());
    assert!(!worktree.exists());

    let updated_meta: Value =
        serde_json::from_str(&fs::read_to_string(&meta_path).unwrap()).unwrap();
    assert!(updated_meta["closed_at"].as_str().is_some());
    assert!(updated_meta.get("task_ref").is_none());
}

/// Spawns a worker, gives it `report` as its report and closes it; returns what `close` printed.
fn close_with_report(env: &LifecycleTestEnv, slug: &str, report: Option<&str>) -> String {
    env.spawn_claude(slug, "worker", "Count the ships");
    if let Some(report) = report {
        fs::write(env.data_dir.join(format!("runs/{slug}/report.md")), report).unwrap();
    }
    let out = env.run(&["close", slug]);
    assert!(
        out.status.success(),
        "close {slug} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn test_close_prints_the_learnings_the_report_proposes_and_copies_nothing() {
    let env = LifecycleTestEnv::new();

    let out = close_with_report(
        &env,
        "bare",
        Some("# Report\n\n## What changed\n\nAll of it.\n"),
    );
    assert!(out.contains("no \"Learnings\" section"), "{out}");
    assert!(!out.contains("All of it"), "{out}");

    let out = close_with_report(&env, "silent", None);
    assert!(out.contains("no report"), "{out}");

    let out = close_with_report(
        &env,
        "empty",
        Some("## 4. Learnings\n\nNone.\n\n## Notes\n\nx\n"),
    );
    assert!(out.contains("the report says none"), "{out}");

    let out = close_with_report(
        &env,
        "full",
        Some(
            "# Report\n\n## 4. Learnings\n\n- [build] Run it with nice.\n\n### More\n\n- [cli] Quote paths.\n\n## Doubts\n\nA doubt.\n",
        ),
    );
    assert!(out.contains("- [build] Run it with nice."), "{out}");
    assert!(out.contains("- [cli] Quote paths."), "{out}");
    assert!(!out.contains("A doubt"), "{out}");

    let out = close_with_report(
        &env,
        "numbered",
        Some("1. Changed.\n4. **Learnings**: the tests need git.\n5. Doubts: many.\n"),
    );
    assert!(out.contains("the tests need git"), "{out}");
    assert!(!out.contains("many"), "{out}");

    assert!(
        !env.config_dir.join("learnings").exists() && !env.config_dir.join("projects").exists(),
        "close must write nothing in the brain"
    );
}

#[test]
fn test_close_prints_the_learnings_md_of_an_older_run_and_leaves_it() {
    let env = LifecycleTestEnv::new();
    env.spawn_claude("old-run", "worker", "Count the ships");
    let run_dir = env.data_dir.join("runs/old-run");
    // As a version before this one recorded it
    let meta_file = run_dir.join("meta.json");
    let mut meta: Value = serde_json::from_str(&fs::read_to_string(&meta_file).unwrap()).unwrap();
    meta["learnings_file"] = Value::from(run_dir.join("learnings.md").to_str().unwrap());
    fs::write(&meta_file, serde_json::to_vec(&meta).unwrap()).unwrap();
    fs::write(run_dir.join("learnings.md"), "- From before.\n").unwrap();

    let out = env.run(&["close", "old-run", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["old_learnings"], "- From before.");
    assert_eq!(
        fs::read_to_string(run_dir.join("learnings.md")).unwrap(),
        "- From before.\n"
    );
    assert!(!run_dir.join("learnings.captured.md").exists());
    assert!(!env.config_dir.join("projects").exists());
}

#[test]
fn test_ls_status_and_read_no_longer_name_a_learnings_file() {
    let env = LifecycleTestEnv::new();
    env.spawn_claude("plain", "worker", "Count the ships");
    for args in [&["ls", "--all"][..], &["status", "plain"][..]] {
        for json in [false, true] {
            let mut args = args.to_vec();
            if json {
                args.push("--json");
            }
            let out = env.run(&args);
            assert!(out.status.success(), "{args:?}");
            let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
            assert!(!text.contains("learnings"), "{args:?}: {text}");
        }
    }
    let out = env.run(&["read", "plain", "--learnings"]);
    assert!(!out.status.success());
}

#[test]
fn test_close_says_the_old_projects_folder_is_not_read() {
    let env = LifecycleTestEnv::new();
    env.spawn_claude("kid", "worker", "Count the ships");
    let projects = env.config_dir.join("projects");
    fs::create_dir_all(&projects).unwrap();
    fs::write(projects.join("demo-repo.md"), "old\n").unwrap();

    let out = env.run(&["close", "kid"]);
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr
            .lines()
            .filter(|l| l.contains(projects.to_str().unwrap()) && l.contains("not read"))
            .count(),
        1,
        "{stderr}"
    );
    assert_eq!(
        fs::read_to_string(projects.join("demo-repo.md")).unwrap(),
        "old\n"
    );
}
