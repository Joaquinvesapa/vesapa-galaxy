use serde_json::Value;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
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
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
        cmd.env("HOME", &self.real_home)
            .env("VESAPA_GALAXY_HC_BIN", &self.fake_hc)
            .env("VESAPA_GALAXY_AGY_BIN", &self.fake_agy)
            .env("VESAPA_GALAXY_CLAUDE_BIN", &self.fake_claude)
            .env("FAKE_HC_STATE_DIR", &self.hc_state_dir)
            .env("VESAPA_GALAXY_TRUST_WAIT_MS", "0")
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
    fs::write(path, content).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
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

case "$sub" in
  run)
    name=""
    cwd=""
    prev=""
    for arg in "$@"; do
      if [ "$prev" = "--name" ]; then
        name="$arg"
      elif [ "$prev" = "--cwd" ]; then
        cwd="$arg"
      fi
      prev="$arg"
    done
    addr="t_${name}"
    printf '{"address":"%s","agent":"claude","cwd":"%s","name":"%s","parent":"t0","state":"live","status":{"app":"claude","msg":"","state":"working"},"turn":1,"labels":{"galaxy":"1","slug":"%s","branch":"orq/%s"}}\n' "$addr" "$cwd" "$name" "$name" "$name" > "$state_dir/get-${name}.json"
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
    for arg in "$@"; do
      case "$arg" in
        --json) ;;
        *) target="$arg" ;;
      esac
    done
    if [ -f "$state_dir/get-${target}.json" ]; then
      cat "$state_dir/get-${target}.json"
      exit 0
    fi
    echo "terminal '${target}' not found" >&2
    exit 1
    ;;
  read)
    printf '%s\n' "$*" >> "$state_dir/read-log.txt"
    lines=""
    target=""
    prev=""
    for arg in "$@"; do
      if [ "$prev" = "--lines" ]; then
        lines="$arg"
      else
        target="$arg"
      fi
      prev="$arg"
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
    exit 0
    ;;
  kill)
    target="${1:-}"
    printf 'kill %s\n' "$target" >> "$state_dir/cmd-log.txt"
    touch "$state_dir/killed-${target}"
    if [ -f "$state_dir/get-${target}.json" ]; then
      printf '{"address":"t_%s","agent":"claude","name":"%s","state":"finished","status":null,"turn":1,"labels":{"galaxy":"1"}}\n' "$target" "$target" > "$state_dir/get-${target}.json"
    fi
    exit 0
    ;;
  rm)
    target="${1:-}"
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

    // Write report.md and learnings.md for alpha-run; empty report.md for gone-run
    fs::write(
        env.data_dir.join("runs/alpha-run/report.md"),
        "# Alpha Report\nAll tests passed.\n",
    )
    .unwrap();
    fs::write(
        env.data_dir.join("runs/alpha-run/learnings.md"),
        "- Useful insight\n",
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
        "t_orphan",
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
    assert_eq!(rows[0]["has_learnings"], true);

    assert_eq!(rows[1]["slug"], "orphan-term");
    assert_eq!(rows[1]["runtime"], "agy");
    assert_eq!(rows[1]["account"], "work-1");
    assert_eq!(rows[1]["role"], "worker");
    assert_eq!(rows[1]["branch"], "orq/orphan-term");
    assert_eq!(rows[1]["has_report"], false);
    assert_eq!(rows[1]["has_learnings"], false);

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
        "SLUG",
        "RUNTIME",
        "ACCOUNT",
        "ROLE",
        "STATE",
        "STATUS",
        "BRANCH",
        "REPORT",
        "LEARNINGS",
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

    // Write report.md and learnings.md with known byte sizes
    let report_content = "# Status Report\nDone.\n";
    let learnings_content = "- Found a shortcut\n";
    fs::write(env.data_dir.join("runs/stat-run/report.md"), report_content).unwrap();
    fs::write(
        env.data_dir.join("runs/stat-run/learnings.md"),
        learnings_content,
    )
    .unwrap();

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
    assert_eq!(json["learnings"]["exists"], true);
    assert_eq!(json["learnings"]["bytes"], learnings_content.len() as u64);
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
            .contains("--lines 100 read-run")
    );

    // Explicit --report fails clearly naming path when missing
    let missing_report = env.run(&["read", "read-run", "--report"]);
    assert!(!missing_report.status.success());
    let missing_report_err = String::from_utf8_lossy(&missing_report.stderr);
    assert!(
        missing_report_err.contains("report.md"),
        "expected report.md path in error: {missing_report_err}"
    );

    // Explicit --learnings fails clearly naming path when missing
    let missing_learnings = env.run(&["read", "read-run", "--learnings"]);
    assert!(!missing_learnings.status.success());
    let missing_learnings_err = String::from_utf8_lossy(&missing_learnings.stderr);
    assert!(
        missing_learnings_err.contains("learnings.md"),
        "expected learnings.md path in error: {missing_learnings_err}"
    );

    // 2. Once report.md and learnings.md exist, default prints report.md
    fs::write(
        env.data_dir.join("runs/read-run/report.md"),
        "# Final Report\nEverything works.\n",
    )
    .unwrap();
    fs::write(
        env.data_dir.join("runs/read-run/learnings.md"),
        "- Always run fmt\n",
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

    let explicit_learnings = env.run(&["read", "read-run", "--learnings"]);
    assert!(explicit_learnings.status.success());
    assert_eq!(
        String::from_utf8_lossy(&explicit_learnings.stdout),
        "- Always run fmt\n"
    );

    // 3. Explicit --screen --lines 42 calls hc read with --lines 42 even when report.md exists
    let explicit_screen = env.run(&["read", "read-run", "--screen", "--lines", "42"]);
    assert!(explicit_screen.status.success());
    assert_eq!(
        String::from_utf8_lossy(&explicit_screen.stdout),
        "live terminal line 1\nlive terminal line 2\n"
    );
    assert!(env.read_log("read-log.txt").contains("--lines 42 read-run"));

    // 4. Mutually exclusive flags rejected by clap
    let conflict = env.run(&["read", "read-run", "--report", "--screen"]);
    assert!(!conflict.status.success());
}

#[test]
fn test_send_forwards_message_and_force_flag_to_hc() {
    let env = LifecycleTestEnv::new();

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
            "worker-1 Please run cargo test",
            "--force worker-1 Wrap up now"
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
    // 2. learnings.md was NOT moved or appended to config_dir/projects/
    assert!(run_dir.join("learnings.md").exists());
    assert!(!run_dir.join("learnings.captured.md").exists());
    assert!(
        !env.config_dir
            .join("projects/demo-repo.learnings.md")
            .exists()
    );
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
fn test_close_captures_learnings_prunes_heavy_tmp_keeps_small_text_and_dot_keep_kills_hc_and_preserves_branch()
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

    // Add learnings.md
    fs::write(
        run_dir.join("learnings.md"),
        "  - Cargo workspace builds faster with thin debuginfo.\n  - Reuse HcClient.\n\n",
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
    assert_eq!(json["learnings_captured"], true);
    assert_eq!(json["pruned_files"], 4);
    assert_eq!(json["kept_files"], 3); // small_txt + exact_64k + keep_heavy
    assert_eq!(json["hc_killed"], true);
    assert_eq!(json["hc_removed"], true);
    assert_eq!(json["worktree_removed"], true);
    assert_eq!(json["branch"], "orq/clean-run");
    assert_eq!(json["branch_deleted"], false);
    assert!(json["closed_at"].as_str().unwrap().ends_with('Z'));

    // Verify learnings appended with exact format and moved to learnings.captured.md
    let project_learnings_path = env.config_dir.join("projects/demo-repo.learnings.md");
    let project_learnings = fs::read_to_string(&project_learnings_path).unwrap();
    assert!(
        project_learnings.contains(" — clean-run (claude/sub-orchestrator)\n\n"),
        "expected formatted header in:\n{project_learnings}"
    );
    assert!(project_learnings.starts_with("## 20"));
    assert!(project_learnings.contains("- Cargo workspace builds faster with thin debuginfo."));
    assert!(!run_dir.join("learnings.md").exists());
    assert!(run_dir.join("learnings.captured.md").exists());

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

    // Idempotent retry of `close` does NOT duplicate learnings
    let retry = env.run(&["close", "clean-run", "--json"]);
    assert!(
        retry.status.success(),
        "retrying close should succeed cleanly: {}",
        String::from_utf8_lossy(&retry.stderr)
    );
    let retry_json: Value = serde_json::from_slice(&retry.stdout).unwrap();
    assert_eq!(retry_json["learnings_captured"], false);
    let project_learnings_after = fs::read_to_string(&project_learnings_path).unwrap();
    assert_eq!(project_learnings_after, project_learnings);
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
