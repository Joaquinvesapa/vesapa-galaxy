use serde_json::Value;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use vesapa_galaxy::design::{FeedbackPoint, UserAction, user_action};
use vesapa_galaxy::paths::Paths;

struct SpawnTestEnv {
    _root: TempDir,
    real_home: PathBuf,
    config_dir: PathBuf,
    data_dir: PathBuf,
    repo_dir: PathBuf,
    hc_state_dir: PathBuf,
    fake_hc: PathBuf,
    fake_agy: PathBuf,
    fake_claude: PathBuf,
}

impl SpawnTestEnv {
    fn new() -> Self {
        let root = TempDir::new().expect("create tempdir");
        let real_home = root.path().join("real-home");
        let config_dir = root.path().join("config");
        let data_dir = root.path().join("data");
        let repo_dir = root.path().join("demo-repo");
        let hc_state_dir = root.path().join("hc-state");

        fs::create_dir_all(&real_home).unwrap();
        fs::create_dir_all(real_home.join(".ssh")).unwrap();
        fs::create_dir_all(real_home.join(".config")).unwrap();
        fs::write(
            real_home.join(".gitconfig"),
            "[user]\n\tname = Test User\n\temail = test@example.com\n",
        )
        .unwrap();
        fs::create_dir_all(&repo_dir).unwrap();
        fs::create_dir_all(&hc_state_dir).unwrap();

        init_git_repo(&repo_dir, &real_home);

        let fake_hc = write_executable(&root.path().join("fake-hc"), FAKE_HC_SCRIPT);
        let fake_agy = write_executable(&root.path().join("fake-agy"), FAKE_AGY_SCRIPT);
        let fake_claude = write_executable(
            &root.path().join("fake-claude"),
            "#!/usr/bin/env sh\nexit 0\n",
        );

        Self {
            _root: root,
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
            .env("VESAPA_GALAXY_TRUST_WAIT_MS", "1000")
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

    fn read_hc_run_args(&self) -> Vec<String> {
        let dir = self.hc_state_dir.join("run-args");
        let mut entries: Vec<_> = fs::read_dir(&dir)
            .expect("read hc run-args dir")
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        entries
            .into_iter()
            .map(|p| fs::read_to_string(p).unwrap())
            .collect()
    }

    fn read_keys_log(&self) -> String {
        fs::read_to_string(self.hc_state_dir.join("keys-log.txt")).unwrap_or_default()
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

fn git_stdout(repo_dir: &Path, real_home: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn git_branch_exists(repo_dir: &Path, branch: &str) -> bool {
    Command::new("git")
        .current_dir(repo_dir)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .status()
        .expect("run git show-ref")
        .success()
}

const FAKE_HC_SCRIPT: &str = r#"#!/usr/bin/env sh
set -eu
state_dir="${FAKE_HC_STATE_DIR:?FAKE_HC_STATE_DIR must be set}"
sub="${1:-}"
shift || true

case "$sub" in
  ls)
    if [ -f "$state_dir/ls.json" ]; then
      cat "$state_dir/ls.json"
    else
      printf '{"terminals":[]}\n'
    fi
    exit 0
    ;;
  run)
    rm -rf "$state_dir/run-args"
    mkdir -p "$state_dir/run-args"
    idx=0
    name=""
    cwd=""
    prev=""
    for arg in "$@"; do
      fname=$(printf '%04d' "$idx")
      printf '%s' "$arg" > "$state_dir/run-args/$fname"
      if [ "$prev" = "--name" ]; then
        name="$arg"
      elif [ "$prev" = "--cwd" ]; then
        cwd="$arg"
      fi
      prev="$arg"
      idx=$((idx + 1))
    done

    if [ -f "$state_dir/fail-run" ]; then
      echo "simulated hc run failure" >&2
      exit 1
    fi

    printf '%s' "$name" > "$state_dir/last-name"
    printf '{"address":"t10f","agent":"agy","cwd":"%s","name":"%s","parent":"t74","state":"live","turn":0}\n' "$cwd" "$name"
    exit 0
    ;;
  get)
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

    # A terminal that a test describes itself, such as the one of a leader
    if [ -f "$state_dir/get-$target.json" ]; then
      cat "$state_dir/get-$target.json"
      exit 0
    fi
    # The caller: a terminal of the user, not a run
    if [ "$target" = "t74" ]; then
      echo '{"address":"t74","agent":"claude-code","state":"live","status":{"app":"claude-code","msg":"","state":"working"},"turn":1,"labels":{}}'
      exit 0
    fi
    if [ "$target" = "t10f" ] && [ -f "$state_dir/last-name" ]; then
      target=$(cat "$state_dir/last-name")
    fi

    count=0
    if [ -f "$state_dir/get-count" ]; then
      count=$(cat "$state_dir/get-count")
    fi
    count=$((count + 1))
    printf '%s' "$count" > "$state_dir/get-count"

    if [ -f "$state_dir/keys-called" ]; then
      printf '{"address":"t10f","agent":"agy","name":"%s","parent":"t74","state":"live","status":{"app":"antigravity","msg":"","state":"done"},"turn":1,"labels":{"galaxy":"1"}}\n' "$target"
      exit 0
    fi

    if [ -f "$state_dir/trust-on-poll" ]; then
      trigger=$(cat "$state_dir/trust-on-poll")
      if [ "$count" -ge "$trigger" ]; then
        printf '{"address":"t10f","agent":"agy","name":"%s","parent":"t74","state":"live","status":{"app":"antigravity","msg":"Trust this folder?","state":"blocked"},"turn":0,"labels":{"galaxy":"1"}}\n' "$target"
        exit 0
      fi
    fi

    printf '{"address":"t10f","agent":"agy","name":"%s","parent":"t74","state":"live","status":null,"turn":0,"labels":{"galaxy":"1"}}\n' "$target"
    exit 0
    ;;
  keys)
    printf '%s\n' "$*" >> "$state_dir/keys-log.txt"
    touch "$state_dir/keys-called"
    exit 0
    ;;
  send|kill|rm)
    printf '%s %s\n' "$sub" "$*" >> "$state_dir/cmd-log.txt"
    exit 0
    ;;
  read)
    printf 'screen output\n'
    exit 0
    ;;
  *)
    echo "unexpected hc subcommand: $sub" >&2
    exit 99
    ;;
esac
"#;

const FAKE_AGY_SCRIPT: &str = r#"#!/usr/bin/env sh
set -eu
if [ "${1:-}" = "usage" ] && [ "${2:-}" = "--json" ]; then
  case "$HOME" in
    */agy-accounts/acct-high)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.95,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.88,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      exit 0
      ;;
    */agy-accounts/acct-low)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.25,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.99,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      exit 0
      ;;
    *)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.40,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.50,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      exit 0
      ;;
  esac
fi
exit 0
"#;

#[test]
fn test_spawn_agy_isolated_account_creates_worktree_meta_prompt_and_auto_trusts() {
    let env = SpawnTestEnv::new();

    // Create isolated agy account first
    assert!(
        env.run(&["accounts", "add", "acct-high", "--no-login"])
            .status
            .success()
    );

    // Trigger "Trust this folder?" on the 2nd hc get poll
    fs::write(env.hc_state_dir.join("trust-on-poll"), "2").unwrap();

    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let out = env.run_with_env(
        &[
            "spawn",
            "--name",
            "auth-fix",
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "acct-high",
            "--model",
            "gemini-2.5-pro",
            "--effort",
            "high",
            "--mode",
            "auto",
            "--task",
            "Fix token refresh race condition",
            "--json",
        ],
        &[("HC_TERMINAL_ID", "t74")],
    );

    assert!(
        out.status.success(),
        "spawn should succeed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let json: Value = serde_json::from_slice(&out.stdout).expect("valid JSON output");
    assert_eq!(json["slug"], "auth-fix");
    assert_eq!(json["repo_name"], "demo-repo");
    assert_eq!(json["branch"], "orq/auth-fix");
    assert_eq!(json["runtime"], "agy");
    assert_eq!(json["role"], "worker");
    assert_eq!(json["account"], "acct-high");
    assert_eq!(json["model"], "gemini-2.5-pro");
    assert_eq!(json["effort"], "high");
    assert_eq!(json["mode"], "auto");
    assert_eq!(json["hc_address"], "t10f");
    assert_eq!(json["hc_name"], "auth-fix");
    assert_eq!(json["parent_terminal"], "t74");
    assert_eq!(json["auto_trusted"], true);
    assert!(
        json["created_at"].as_str().unwrap().ends_with('Z'),
        "created_at should be ISO-8601 UTC: {:?}",
        json["created_at"]
    );

    // Worktree & branch exist, and main repo stays clean (because .orq/ is in .git/info/exclude)
    let worktree = env.repo_dir.join(".orq/auth-fix");
    assert!(worktree.is_dir(), "worktree should exist");
    assert!(git_branch_exists(&env.repo_dir, "orq/auth-fix"));
    let status = git_stdout(&env.repo_dir, &env.real_home, &["status", "--short"]);
    assert!(
        status.trim().is_empty(),
        "main repo should remain clean via .git/info/exclude, got: {status}"
    );
    let exclude = fs::read_to_string(env.repo_dir.join(".git/info/exclude")).unwrap();
    assert!(exclude.lines().any(|l| l.trim() == ".orq/"));

    // Run dir, tmp dir, prompt.md, meta.json permissions & contents
    let run_dir = env.data_dir.join("runs/auth-fix");
    let tmp_dir = run_dir.join("tmp");
    let prompt_file = run_dir.join("prompt.md");
    let meta_file = run_dir.join("meta.json");

    assert_eq!(
        fs::metadata(&run_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&tmp_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&prompt_file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&meta_file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let prompt_text = fs::read_to_string(&prompt_file).unwrap();
    assert!(prompt_text.contains("Fix token refresh race condition"));
    assert!(prompt_text.contains("orq/auth-fix"));
    assert!(prompt_text.contains(&tmp_dir.to_string_lossy().to_string()));
    assert!(prompt_text.contains(&run_dir.join("report.md").to_string_lossy().to_string()));
    assert!(!prompt_text.contains("learnings.md"), "{prompt_text}");
    assert!(prompt_text.contains("hc send"));
    assert!(prompt_text.contains("t74"));
    assert!(prompt_text.contains("hc send t74"));
    assert!(!prompt_text.contains("hc send $HC_TERMINAL_ID"));

    let meta_on_disk: Value =
        serde_json::from_str(&fs::read_to_string(&meta_file).unwrap()).unwrap();
    assert_eq!(meta_on_disk["slug"], "auth-fix");
    assert_eq!(meta_on_disk["hc_address"], "t10f");
    assert_eq!(meta_on_disk["account"], "acct-high");

    // Verify hc run argv includes labels, isolated env, and agy flags
    let hc_args = env.read_hc_run_args();
    assert!(hc_args.contains(&"--bg".to_string()));
    assert!(hc_args.contains(&"galaxy=1".to_string()));
    assert!(hc_args.contains(&"slug=auth-fix".to_string()));
    assert!(hc_args.contains(&"repo=demo-repo".to_string()));
    assert!(hc_args.contains(&"role=worker".to_string()));
    assert!(hc_args.contains(&"runtime=agy".to_string()));
    assert!(hc_args.contains(&"account=acct-high".to_string()));
    assert!(hc_args.contains(&"branch=orq/auth-fix".to_string()));
    assert!(!hc_args.contains(&"--no-notify".to_string()));

    let sep_pos = hc_args.iter().position(|a| a == "--").expect("missing --");
    let child_argv = &hc_args[sep_pos + 1..];
    assert_eq!(child_argv[0], "env");
    let expected_home = format!(
        "HOME={}",
        env.data_dir.join("agy-accounts/acct-high").display()
    );
    assert!(child_argv.contains(&expected_home));
    assert!(child_argv.contains(&"AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1".to_string()));
    assert!(child_argv.contains(&env.fake_agy.to_string_lossy().to_string()));
    assert!(child_argv.contains(&"--model".to_string()));
    assert!(child_argv.contains(&"gemini-2.5-pro".to_string()));
    assert!(child_argv.contains(&"--effort".to_string()));
    assert!(child_argv.contains(&"high".to_string()));
    assert!(child_argv.contains(&"--mode".to_string()));
    assert!(child_argv.contains(&"auto".to_string()));
    assert!(child_argv.contains(&"-i".to_string()));
    assert!(child_argv.contains(&prompt_text));
    // The run dir must be in the agy workspace so the child can write its report
    assert!(
        child_argv
            .windows(2)
            .any(|w| w[0] == "--add-dir" && w[1] == run_dir.to_string_lossy()),
        "agy argv should add the run dir to the workspace: {child_argv:?}"
    );

    // Verify auto-trust pressed enter exactly once, on the terminal that `hc run` returned
    let keys_log = env.read_keys_log();
    let lines: Vec<_> = keys_log.lines().collect();
    assert_eq!(lines, vec!["-- t10f enter"]);
}

#[test]
fn test_spawn_agy_default_unsets_force_file_token_storage() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();

    let out = env.run(&[
        "spawn",
        "--name",
        "default-run",
        "--repo",
        &repo_str,
        "--runtime",
        "agy",
        "--account",
        "default",
        "--no-auto-trust",
        "--task",
        "Inspect default keyring launch",
        "--json",
    ]);

    assert!(
        out.status.success(),
        "spawn default should succeed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["account"], "default");
    assert_eq!(json["auto_trusted"], false);

    let hc_args = env.read_hc_run_args();
    let sep_pos = hc_args.iter().position(|a| a == "--").unwrap();
    let child_argv = &hc_args[sep_pos + 1..];

    assert_eq!(child_argv[0], "env");
    assert_eq!(child_argv[1], "-u");
    assert_eq!(child_argv[2], "AGY_CLI_FORCE_FILE_TOKEN_STORAGE");
    assert_eq!(child_argv[3], format!("HOME={}", env.real_home.display()));
    assert_eq!(child_argv[4], env.fake_agy.to_string_lossy());
    assert!(
        !child_argv.contains(&"AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1".to_string()),
        "default account must NOT set AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1"
    );
}

#[test]
fn test_spawn_agy_auto_account_picks_highest_quota() {
    let env = SpawnTestEnv::new();
    assert!(
        env.run(&["accounts", "add", "acct-low", "--no-login"])
            .status
            .success()
    );
    assert!(
        env.run(&["accounts", "add", "acct-high", "--no-login"])
            .status
            .success()
    );

    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let out = env.run(&[
        "spawn",
        "--name",
        "auto-pick",
        "--repo",
        &repo_str,
        "--runtime",
        "agy",
        "--account",
        "auto",
        "--no-auto-trust",
        "--task",
        "Auto-select healthiest agy account",
        "--json",
    ]);

    assert!(
        out.status.success(),
        "spawn --account auto should succeed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["account"], "acct-high");

    let hc_args = env.read_hc_run_args();
    assert!(hc_args.contains(&"account=acct-high".to_string()));
    let sep_pos = hc_args.iter().position(|a| a == "--").unwrap();
    let child_argv = &hc_args[sep_pos + 1..];
    assert!(child_argv.contains(&format!(
        "HOME={}",
        env.data_dir.join("agy-accounts/acct-high").display()
    )));
}

#[test]
fn test_spawn_claude_sub_orchestrator_uses_role_template_and_flags() {
    let env = SpawnTestEnv::new();
    let task_file = env._root.path().join("task.md");
    fs::write(&task_file, "Lead the multi-step refactor across modules.\n").unwrap();

    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let task_file_str = task_file.to_string_lossy().into_owned();
    let out = env.run(&[
        "spawn",
        "--name",
        "refactor-lead",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--role",
        "sub-orchestrator",
        "--model",
        "opus",
        "--effort",
        "xhigh",
        "--mode",
        "accept-edits",
        "--on",
        "gpu-box",
        "--task-file",
        &task_file_str,
        "--json",
    ]);

    assert!(
        out.status.success(),
        "claude spawn should succeed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["runtime"], "claude");
    assert_eq!(json["role"], "sub-orchestrator");
    assert!(json["account"].is_null());
    assert_eq!(json["machine"], "gpu-box");
    assert_eq!(json["auto_trusted"], false);

    let prompt = fs::read_to_string(env.data_dir.join("runs/refactor-lead/prompt.md")).unwrap();
    assert!(prompt.contains("Lead the multi-step refactor across modules."));
    let rules = fs::read_to_string(env.data_dir.join("runs/refactor-lead/role.md")).unwrap();
    assert!(
        rules.contains("sub-orchestrator") && rules.contains("subagent"),
        "expected the sub-orchestrator role:\n{rules}"
    );

    let hc_args = env.read_hc_run_args();
    assert!(hc_args.contains(&"--on".to_string()));
    assert!(hc_args.contains(&"gpu-box".to_string()));
    assert!(hc_args.contains(&"role=sub-orchestrator".to_string()));
    assert!(hc_args.contains(&"runtime=claude".to_string()));
    assert!(hc_args.contains(&"account=none".to_string()));

    let sep_pos = hc_args.iter().position(|a| a == "--").unwrap();
    let child_argv = &hc_args[sep_pos + 1..];
    assert_eq!(child_argv[0], env.fake_claude.to_string_lossy());
    assert!(child_argv.contains(&"--name".to_string()));
    assert!(child_argv.contains(&"refactor-lead".to_string()));
    assert!(child_argv.contains(&"--model".to_string()));
    assert!(child_argv.contains(&"opus".to_string()));
    assert!(child_argv.contains(&"--effort".to_string()));
    assert!(child_argv.contains(&"xhigh".to_string()));
    assert!(child_argv.contains(&"--permission-mode".to_string()));
    assert!(child_argv.contains(&"acceptEdits".to_string()));
    assert_eq!(child_argv.last().unwrap(), &prompt);

    // Claude spawns must never trigger agy trust-dialog polling
    assert!(!env.hc_state_dir.join("get-count").exists());
}

#[test]
fn test_spawn_rolls_back_worktree_branch_and_run_dir_when_hc_fails() {
    let env = SpawnTestEnv::new();
    fs::write(env.hc_state_dir.join("fail-run"), "1").unwrap();

    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let out = env.run(&[
        "spawn",
        "--name",
        "rollback-me",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Trigger hc failure",
    ]);

    assert!(!out.status.success(), "spawn must fail when hc run fails");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("simulated hc run failure"),
        "stderr should surface hc failure: {stderr}"
    );

    // Worktree, branch, and runs/<slug> must all be rolled back cleanly
    assert!(
        !env.repo_dir.join(".orq/rollback-me").exists(),
        "worktree directory must be removed on rollback"
    );
    assert!(
        !git_branch_exists(&env.repo_dir, "orq/rollback-me"),
        "branch orq/rollback-me must be deleted on rollback"
    );
    assert!(
        !env.data_dir.join("runs/rollback-me").exists(),
        "runs/rollback-me must be removed on rollback"
    );

    let wt_list = git_stdout(&env.repo_dir, &env.real_home, &["worktree", "list"]);
    assert!(
        !wt_list.contains("rollback-me"),
        "git worktree list should not contain rolled-back worktree: {wt_list}"
    );
}

#[test]
fn test_spawn_rejects_invalid_slug_missing_task_duplicate_terminal_and_non_git_repo() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();

    // 1. Invalid slug
    let bad_slug = env.run(&[
        "spawn",
        "--name",
        "BadSlug!",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "hello",
    ]);
    assert!(!bad_slug.status.success());
    assert!(
        String::from_utf8_lossy(&bad_slug.stderr).contains("invalid slug"),
        "stderr={}",
        String::from_utf8_lossy(&bad_slug.stderr)
    );

    // 2. Missing task (neither --task nor --task-file)
    let missing_task = env.run(&[
        "spawn",
        "--name",
        "no-task",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
    ]);
    assert!(!missing_task.status.success());
    assert!(!env.repo_dir.join(".orq/no-task").exists());
    assert!(!env.data_dir.join("runs/no-task").exists());

    // 3. Both --task and --task-file rejected
    let tf = env._root.path().join("both.md");
    fs::write(&tf, "file task").unwrap();
    let both_tasks = env.run(&[
        "spawn",
        "--name",
        "both-task",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "inline task",
        "--task-file",
        &tf.to_string_lossy(),
    ]);
    assert!(!both_tasks.status.success());

    // 4. --account rejected for claude runtime
    let claude_acct = env.run(&[
        "spawn",
        "--name",
        "bad-acct",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--account",
        "default",
        "--task",
        "should fail",
    ]);
    assert!(!claude_acct.status.success());
    assert!(
        String::from_utf8_lossy(&claude_acct.stderr).contains("--account"),
        "stderr={}",
        String::from_utf8_lossy(&claude_acct.stderr)
    );

    // 5. Non-git repo rejected cleanly without mutating anything
    let non_git = env._root.path().join("not-a-repo");
    fs::create_dir_all(&non_git).unwrap();
    let non_git_out = env.run(&[
        "spawn",
        "--name",
        "non-git",
        "--repo",
        &non_git.to_string_lossy(),
        "--runtime",
        "claude",
        "--task",
        "should fail",
    ]);
    assert!(!non_git_out.status.success());
    assert!(
        String::from_utf8_lossy(&non_git_out.stderr).contains("not-a-repo"),
        "error should name the invalid repo path: {}",
        String::from_utf8_lossy(&non_git_out.stderr)
    );

    // 6. Duplicate live hc terminal rejected without creating worktree or runs dir
    fs::write(
        env.hc_state_dir.join("ls.json"),
        r#"{"terminals":[{"address":"t99","agent":"agy","cwd":"/tmp","name":"dup-live","parent":"t1","state":"live","status":"working","turn":1}]}"#,
    )
    .unwrap();
    let dup_out = env.run(&[
        "spawn",
        "--name",
        "dup-live",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "should reject duplicate",
    ]);
    assert!(!dup_out.status.success());
    assert!(
        String::from_utf8_lossy(&dup_out.stderr).contains("dup-live"),
        "stderr={}",
        String::from_utf8_lossy(&dup_out.stderr)
    );
    assert!(!env.repo_dir.join(".orq/dup-live").exists());
    assert!(!git_branch_exists(&env.repo_dir, "orq/dup-live"));
    assert!(!env.data_dir.join("runs/dup-live").exists());
}

#[test]
fn test_spawn_ignores_unnamed_live_hc_terminals() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();

    // Real `hc ls --json` omits `name` for terminals started without one.
    fs::write(
        env.hc_state_dir.join("ls.json"),
        r#"{"terminals":[{"address":"t9v","agent":"fish","cwd":"/tmp","state":"live","turn":0,"where":"demo / 1"}]}"#,
    )
    .unwrap();

    let out = env.run(&[
        "spawn",
        "--name",
        "beside-unnamed",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "run beside unnamed terminals",
    ]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(env.repo_dir.join(".orq/beside-unnamed").is_dir());
}

#[test]
fn test_spawn_guards_existing_branch_worktree_dir_and_exclude_idempotency() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();

    // First spawn creates .orq/ and adds .orq/ to .git/info/exclude
    let first = env.run(&[
        "spawn",
        "--name",
        "first-wt",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "first task",
    ]);
    assert!(
        first.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&first.stderr)
    );

    // Second spawn does not duplicate .orq/ in .git/info/exclude
    let second = env.run(&[
        "spawn",
        "--name",
        "second-wt",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "second task",
    ]);
    assert!(
        second.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&second.stderr)
    );
    let exclude = fs::read_to_string(env.repo_dir.join(".git/info/exclude")).unwrap();
    let orq_count = exclude.lines().filter(|l| l.trim() == ".orq/").count();
    assert_eq!(
        orq_count, 1,
        ".orq/ must not be duplicated in exclude:\n{exclude}"
    );

    // A slug names one open run at a time, even if its terminal is gone
    let collide = || {
        env.run(&[
            "spawn",
            "--name",
            "first-wt",
            "--repo",
            &repo_str,
            "--runtime",
            "claude",
            "--task",
            "collision task",
        ])
    };
    let open_collision = collide();
    assert!(!open_collision.status.success());
    assert!(
        String::from_utf8_lossy(&open_collision.stderr).contains("vesapa-galaxy close first-wt"),
        "stderr={}",
        String::from_utf8_lossy(&open_collision.stderr)
    );
    let meta_file = env.data_dir.join("runs/first-wt/meta.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_file).unwrap()).unwrap();
    meta["closed_at"] = "2026-01-01T00:00:00Z".into();
    fs::write(&meta_file, meta.to_string()).unwrap();

    // Reusing a slug whose git branch orq/<slug> already exists fails cleanly without clobbering
    let branch_collision = collide();
    assert!(!branch_collision.status.success());
    assert!(
        String::from_utf8_lossy(&branch_collision.stderr).contains("orq/first-wt"),
        "stderr={}",
        String::from_utf8_lossy(&branch_collision.stderr)
    );

    // Custom --worktree-dir override and --no-notify flag
    let custom_wt = env._root.path().join("custom-worktrees/third-wt");
    let custom_wt_str = custom_wt.to_string_lossy().into_owned();
    let third = env.run(&[
        "spawn",
        "--name",
        "third-wt",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--worktree-dir",
        &custom_wt_str,
        "--no-notify",
        "--task",
        "custom worktree task",
        "--json",
    ]);
    assert!(
        third.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&third.stderr)
    );
    assert!(custom_wt.is_dir());
    let hc_args = env.read_hc_run_args();
    assert!(hc_args.contains(&"--no-notify".to_string()));
}

/// Runs `spawn` with only the required flags plus `extra`, against `config_toml` if given.
fn spawn_with_config(
    env: &SpawnTestEnv,
    name: &str,
    config_toml: Option<&str>,
    extra: &[&str],
) -> Output {
    if let Some(raw) = config_toml {
        fs::create_dir_all(&env.config_dir).unwrap();
        fs::write(env.config_dir.join("config.toml"), raw).unwrap();
    }
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let mut args = vec![
        "spawn",
        "--name",
        name,
        "--repo",
        &repo_str,
        "--no-auto-trust",
        "--task",
        "Do the thing",
        "--json",
    ];
    args.extend_from_slice(extra);
    env.run(&args)
}

fn spawn_json(out: &Output) -> Value {
    assert!(
        out.status.success(),
        "spawn should succeed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid JSON output")
}

fn add_account(env: &SpawnTestEnv, name: &str) {
    assert!(
        env.run(&["accounts", "add", name, "--no-login"])
            .status
            .success()
    );
}

fn write_agy_state(home: &Path, rel: &str, content: &str) {
    let file = home.join(".gemini/antigravity-cli").join(rel);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, content).unwrap();
}

#[test]
fn test_spawn_uses_config_defaults_when_flags_omitted() {
    let env = SpawnTestEnv::new();
    add_account(&env, "acct-low");
    let cfg =
        "[defaults]\nruntime = \"agy\"\nrole = \"sub-orchestrator\"\naccount = \"acct-low\"\n";

    let json = spawn_json(&spawn_with_config(&env, "from-config", Some(cfg), &[]));
    assert_eq!(json["runtime"], "agy");
    assert_eq!(json["role"], "sub-orchestrator");
    assert_eq!(json["account"], "acct-low");

    let hc_args = env.read_hc_run_args();
    assert!(hc_args.contains(&"role=sub-orchestrator".to_string()));
    assert!(hc_args.contains(&"account=acct-low".to_string()));
    assert!(
        fs::read_to_string(env.data_dir.join("runs/from-config/role.md"))
            .unwrap()
            .contains("**sub-orchestrator**")
    );
}

#[test]
fn test_spawn_cli_flags_override_config_defaults() {
    let env = SpawnTestEnv::new();
    add_account(&env, "acct-high");
    let cfg =
        "[defaults]\nruntime = \"claude\"\nrole = \"sub-orchestrator\"\naccount = \"acct-low\"\n";

    let json = spawn_json(&spawn_with_config(
        &env,
        "from-flags",
        Some(cfg),
        &[
            "--runtime",
            "agy",
            "--role",
            "worker",
            "--account",
            "acct-high",
        ],
    ));
    assert_eq!(json["runtime"], "agy");
    assert_eq!(json["role"], "worker");
    assert_eq!(json["account"], "acct-high");
}

#[test]
fn test_spawn_missing_config_uses_builtin_defaults() {
    let env = SpawnTestEnv::new();
    add_account(&env, "acct-high");

    let json = spawn_json(&spawn_with_config(&env, "builtin", None, &[]));
    assert_eq!(json["runtime"], "agy");
    assert_eq!(json["role"], "worker");
    assert_eq!(json["account"], "acct-high", "built-in account is `auto`");
}

#[test]
fn test_spawn_claude_ignores_config_account_but_rejects_account_flag() {
    let env = SpawnTestEnv::new();
    let cfg = "[defaults]\nruntime = \"claude\"\naccount = \"acct-high\"\n";

    for (name, extra) in [
        ("claude-cfg", &[][..]),
        ("claude-flag", &["--runtime", "claude"][..]),
    ] {
        let json = spawn_json(&spawn_with_config(&env, name, Some(cfg), extra));
        assert_eq!(json["runtime"], "claude");
        assert_eq!(json["account"], Value::Null);
    }

    let out = spawn_with_config(&env, "claude-acct", Some(cfg), &["--account", "acct-high"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--account is only valid"));
    assert!(!git_branch_exists(&env.repo_dir, "orq/claude-acct"));
}

#[test]
fn test_spawn_claude_takes_its_model_and_effort_from_config() {
    let env = SpawnTestEnv::new();
    add_account(&env, "acct-high");
    let cfg =
        "[defaults]\nruntime = \"claude\"\nclaude_model = \"opus\"\nclaude_effort = \"high\"\n";
    let given = |args: &[String]| {
        let after = |flag: &str| {
            let at = args.iter().position(|a| a == flag)?;
            args.get(at + 1).cloned()
        };
        (after("--model"), after("--effort"))
    };
    let some = |s: &str| Some(s.to_string());

    let json = spawn_json(&spawn_with_config(&env, "cfg-model", Some(cfg), &[]));
    assert_eq!(json["runtime"], "claude");
    assert_eq!(given(&env.read_hc_run_args()), (some("opus"), some("high")));
    let meta = fs::read_to_string(env.data_dir.join("runs/cfg-model/meta.json")).unwrap();
    let meta: Value = serde_json::from_str(&meta).unwrap();
    assert_eq!(meta["model"], "opus");
    assert_eq!(meta["effort"], "high");

    // The flags win
    spawn_json(&spawn_with_config(
        &env,
        "flag-model",
        Some(cfg),
        &["--model", "sonnet", "--effort", "low"],
    ));
    assert_eq!(
        given(&env.read_hc_run_args()),
        (some("sonnet"), some("low"))
    );

    // They are names of Claude Code: `agy` does not get them
    spawn_json(&spawn_with_config(
        &env,
        "agy-model",
        Some(cfg),
        &["--runtime", "agy"],
    ));
    assert_eq!(given(&env.read_hc_run_args()), (None, None));
}

#[test]
fn test_spawn_keeps_every_agent_on_the_configured_cpus() {
    let env = SpawnTestEnv::new();
    add_account(&env, "acct-high");
    let limited = |name: &str, cfg: &str, extra: &[&str]| {
        spawn_json(&spawn_with_config(&env, name, Some(cfg), extra));
        let args = env.read_hc_run_args();
        let dash = args.iter().position(|a| a == "--").unwrap();
        args[dash + 1..].to_vec()
    };
    let prefix = ["nice", "-n", "10", "taskset", "-c", "0"];

    let cfg = "[defaults]\ncpus = \"0\"\n";
    let claude = limited("cpus-claude", cfg, &["--runtime", "claude"]);
    assert_eq!(claude[..6], prefix);
    assert!(claude[6].ends_with("claude"), "{claude:?}");
    let agy = limited("cpus-agy", cfg, &["--runtime", "agy"]);
    assert_eq!(agy[..6], prefix);
    assert_eq!(agy[6], "env");

    let free = limited("cpus-free", "", &["--runtime", "claude"]);
    assert!(!free.contains(&"taskset".to_string()), "{free:?}");
}

#[test]
fn test_spawn_rejects_cpus_that_this_computer_does_not_have() {
    let env = SpawnTestEnv::new();
    for cpus in ["99999", "one", "0; id", "-p"] {
        let cfg = format!("[defaults]\nruntime = \"claude\"\ncpus = \"{cpus}\"\n");
        let out = spawn_with_config(&env, "bad-cpus", Some(&cfg), &[]);
        assert!(!out.status.success(), "should reject: {cpus}");
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(
            err.contains("[defaults].cpus") && err.contains(cpus),
            "{err}"
        );
        assert!(!git_branch_exists(&env.repo_dir, "orq/bad-cpus"));
        assert!(!env.data_dir.join("runs/bad-cpus").exists());
    }
}

#[test]
fn test_spawn_rejects_invalid_config_defaults_before_mutating() {
    let env = SpawnTestEnv::new();
    for cfg in [
        "[defaults]\nruntime = \"codex\"\n",
        "[defaults]\nrole = \"boss\"\n",
        "[defaults]\nclaude_effort = \"hihg\"\n",
    ] {
        let out = spawn_with_config(&env, "bad-config", Some(cfg), &[]);
        assert!(!out.status.success(), "should reject: {cfg}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("config.toml"));
        assert!(!git_branch_exists(&env.repo_dir, "orq/bad-config"));
        assert!(!env.data_dir.join("runs/bad-config").exists());
    }
}

#[test]
fn test_spawn_auto_skips_pending_setup_and_explicit_account_warns() {
    let env = SpawnTestEnv::new();
    add_account(&env, "acct-high");
    write_agy_state(
        &env.data_dir.join("agy-accounts/acct-high"),
        "cache/onboarding.json",
        r#"{"onboardingComplete": false}"#,
    );

    let out = spawn_with_config(&env, "skip-pending", None, &["--account", "auto"]);
    assert_eq!(spawn_json(&out)["account"], "default");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("first-run setup"));

    let out = spawn_with_config(&env, "use-pending", None, &["--account", "acct-high"]);
    assert_eq!(spawn_json(&out)["account"], "acct-high");
    assert!(String::from_utf8_lossy(&out.stderr).contains("hc attach use-pending"));
}

#[test]
fn test_spawn_agy_allows_only_the_parent_notification() {
    let env = SpawnTestEnv::new();
    add_account(&env, "acct-high");
    write_agy_state(
        &env.data_dir.join("agy-accounts/acct-high"),
        "settings.json",
        r#"{"permissions":{"allow":["command(ls)"]}}"#,
    );
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let settings_for = |name: &str, extra: &[&str], envs: &[(&str, &str)]| {
        let mut args = vec!["spawn", "--name", name, "--repo", &repo_str];
        args.extend_from_slice(&["--no-auto-trust", "--task", "Do the thing", "--json"]);
        args.extend_from_slice(extra);
        spawn_json(&env.run_with_env(&args, envs));
        let hc_args = env.read_hc_run_args();
        let pos = hc_args.iter().position(|a| a == "--settings")?;
        Some(serde_json::from_str::<Value>(&hc_args[pos + 1]).unwrap())
    };
    let parent = [("HC_TERMINAL_ID", "t74")];
    let agy = ["--runtime", "agy", "--account", "acct-high"];

    assert_eq!(
        settings_for("notify", &agy, &parent),
        Some(serde_json::json!({"permissions": {"allow": [
            "command(ls)",
            r#"command(regex:^hc send t74 "[^"$`\\!/\x00-\x20\x7f-\x9f][^"$`\\\x00-\x1f\x7f-\x9f]*"$)"#,
            r#"command(regex:^hc label notify progress=[0-9]{1,2}/[0-9]{1,2}$)"#,
        ]}}))
    );
    assert_eq!(
        settings_for("no-parent", &agy, &[]),
        Some(serde_json::json!({"permissions": {"allow": [
            "command(ls)",
            r#"command(regex:^hc label no-parent progress=[0-9]{1,2}/[0-9]{1,2}$)"#,
        ]}}))
    );
    assert_eq!(
        settings_for("remote", &[&agy[..], &["--on", "box"]].concat(), &parent),
        None
    );
    assert_eq!(
        settings_for("claude-child", &["--runtime", "claude"], &parent),
        None
    );
}

#[test]
fn test_spawn_claude_rejects_untrusted_repo_before_mutating() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let canonical_repo = fs::canonicalize(&env.repo_dir).unwrap();
    let claude_json = env.real_home.join(".claude.json");

    // 1. Repo absent from `projects` is rejected without mutating anything or leaking private data
    let raw_other = serde_json::json!({
        "oauthAccount": {"emailAddress": "private-secret@example.com"},
        "projects": {
            "/some/other/repo": {"hasTrustDialogAccepted": true}
        }
    })
    .to_string();
    fs::write(&claude_json, &raw_other).unwrap();
    let before = fs::read(&claude_json).unwrap();

    let out = env.run(&[
        "spawn",
        "--name",
        "untrusted-repo",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Should be refused",
    ]);
    assert!(
        !out.status.success(),
        "untrusted repo must be rejected; stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stderr.contains(&canonical_repo.to_string_lossy().into_owned()),
        "error should name the repository path: {stderr}"
    );
    assert!(
        stderr.contains("claude") && stderr.contains("Yes, I trust this folder"),
        "error should explain how to trust the folder: {stderr}"
    );
    assert!(
        !stderr.contains("private-secret@example.com")
            && !stderr.contains("oauthAccount")
            && !stdout.contains("private-secret@example.com"),
        "must not leak private fields from .claude.json: stderr={stderr}"
    );
    assert!(!env.repo_dir.join(".orq/untrusted-repo").exists());
    assert!(!env.repo_dir.join(".orq").exists());
    assert!(!git_branch_exists(&env.repo_dir, "orq/untrusted-repo"));
    assert!(!env.data_dir.join("runs/untrusted-repo").exists());
    assert!(!env.hc_state_dir.join("run-args").exists());
    assert_eq!(
        fs::read(&claude_json).unwrap(),
        before,
        ".claude.json must be unchanged byte for byte"
    );

    // 2. Explicit `hasTrustDialogAccepted: false` is rejected before mutating
    let raw_false = serde_json::json!({
        "projects": {
            canonical_repo.to_string_lossy(): {"hasTrustDialogAccepted": false}
        }
    })
    .to_string();
    fs::write(&claude_json, &raw_false).unwrap();
    let before_false = fs::read(&claude_json).unwrap();

    let out_false = env.run(&[
        "spawn",
        "--name",
        "explicit-false",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Should also be refused",
    ]);
    assert!(
        !out_false.status.success(),
        "hasTrustDialogAccepted: false must be rejected"
    );
    let stderr_false = String::from_utf8_lossy(&out_false.stderr);
    assert!(
        stderr_false.contains(&canonical_repo.to_string_lossy().into_owned()),
        "error should name the repository path: {stderr_false}"
    );
    assert!(!env.repo_dir.join(".orq/explicit-false").exists());
    assert!(!git_branch_exists(&env.repo_dir, "orq/explicit-false"));
    assert!(!env.data_dir.join("runs/explicit-false").exists());
    assert!(!env.hc_state_dir.join("run-args").exists());
    assert_eq!(fs::read(&claude_json).unwrap(), before_false);

    // 3. Effective runtime from `[defaults]` in config.toml also enforces trust
    let out_default = spawn_with_config(
        &env,
        "from-defaults",
        Some("[defaults]\nruntime = \"claude\"\n"),
        &[],
    );
    assert!(
        !out_default.status.success(),
        "untrusted repo must be rejected when runtime comes from [defaults]"
    );
    assert!(!env.repo_dir.join(".orq/from-defaults").exists());
    assert!(!git_branch_exists(&env.repo_dir, "orq/from-defaults"));
    assert!(!env.data_dir.join("runs/from-defaults").exists());
    assert_eq!(fs::read(&claude_json).unwrap(), before_false);

    // 4. Trusted parent directory or root directory does NOT cover a nested git repository
    let parent = canonical_repo.parent().unwrap();
    for (slug, trusted_dir) in [
        ("trusted-parent", parent.to_string_lossy().into_owned()),
        ("trusted-root", "/".to_string()),
    ] {
        let raw_ancestor = serde_json::json!({
            "projects": {
                trusted_dir: {"hasTrustDialogAccepted": true}
            }
        })
        .to_string();
        fs::write(&claude_json, &raw_ancestor).unwrap();
        let before_ancestor = fs::read(&claude_json).unwrap();

        let out_ancestor = env.run(&[
            "spawn",
            "--name",
            slug,
            "--repo",
            &repo_str,
            "--runtime",
            "claude",
            "--task",
            "Parent trust must not apply to nested git repo",
        ]);
        assert!(
            !out_ancestor.status.success(),
            "ancestor trust ({slug}) must not accept an untrusted repository"
        );
        let stderr_ancestor = String::from_utf8_lossy(&out_ancestor.stderr);
        assert!(
            stderr_ancestor.contains(&canonical_repo.to_string_lossy().into_owned()),
            "error should name the repository path: {stderr_ancestor}"
        );
        assert!(!env.repo_dir.join(".orq").join(slug).exists());
        assert!(!git_branch_exists(&env.repo_dir, &format!("orq/{slug}")));
        assert!(!env.data_dir.join("runs").join(slug).exists());
        assert!(!env.hc_state_dir.join("run-args").exists());
        assert_eq!(fs::read(&claude_json).unwrap(), before_ancestor);
    }
}

#[test]
fn test_spawn_claude_accepts_trusted_repo_and_linked_worktree() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let canonical_repo = fs::canonicalize(&env.repo_dir).unwrap();
    let claude_json = env.real_home.join(".claude.json");

    // 1. Exact trusted repo accepted
    let raw_repo = serde_json::json!({
        "projects": {
            canonical_repo.to_string_lossy(): {"hasTrustDialogAccepted": true}
        }
    })
    .to_string();
    fs::write(&claude_json, &raw_repo).unwrap();
    let before_repo = fs::read(&claude_json).unwrap();

    let out_repo = env.run(&[
        "spawn",
        "--name",
        "trusted-exact",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Trusted repo task",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_repo)["slug"], "trusted-exact");
    assert_eq!(fs::read(&claude_json).unwrap(), before_repo);

    // 2. Exact trusted repo key written with a trailing slash accepted
    let trailing_slash_key = format!("{}/", canonical_repo.to_string_lossy());
    let raw_trailing = serde_json::json!({
        "projects": {
            trailing_slash_key: {"hasTrustDialogAccepted": true}
        }
    })
    .to_string();
    fs::write(&claude_json, &raw_trailing).unwrap();
    let before_trailing = fs::read(&claude_json).unwrap();

    let out_trailing = env.run(&[
        "spawn",
        "--name",
        "trusted-slash",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Trusted repo key with trailing slash",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_trailing)["slug"], "trusted-slash");
    assert_eq!(fs::read(&claude_json).unwrap(), before_trailing);

    // 3. `--repo` pointing at a linked worktree of a trusted main checkout is accepted
    let external_wt = env._root.path().join("external-wt");
    let external_wt_str = external_wt.to_string_lossy().into_owned();
    git_stdout(
        &env.repo_dir,
        &env.real_home,
        &[
            "worktree",
            "add",
            "-b",
            "ext-base",
            &external_wt_str,
            "HEAD",
        ],
    );
    fs::write(&claude_json, &raw_repo).unwrap();
    let before_wt = fs::read(&claude_json).unwrap();

    let out_wt = env.run(&[
        "spawn",
        "--name",
        "from-worktree",
        "--repo",
        &external_wt_str,
        "--runtime",
        "claude",
        "--task",
        "Spawn from linked worktree",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_wt)["slug"], "from-worktree");
    assert_eq!(fs::read(&claude_json).unwrap(), before_wt);

    // 4. Trusting only the linked worktree path (not the main checkout) is still rejected
    let canonical_wt = fs::canonicalize(&external_wt).unwrap();
    let raw_wt_only = serde_json::json!({
        "projects": {
            canonical_wt.to_string_lossy(): {"hasTrustDialogAccepted": true}
        }
    })
    .to_string();
    fs::write(&claude_json, &raw_wt_only).unwrap();
    let before_wt_only = fs::read(&claude_json).unwrap();

    let out_wt_untrusted = env.run(&[
        "spawn",
        "--name",
        "wt-untrusted",
        "--repo",
        &external_wt_str,
        "--runtime",
        "claude",
        "--task",
        "Main checkout is not trusted",
    ]);
    assert!(
        !out_wt_untrusted.status.success(),
        "worktree whose main checkout is untrusted must be rejected"
    );
    let stderr_wt = String::from_utf8_lossy(&out_wt_untrusted.stderr);
    assert!(
        stderr_wt.contains(&canonical_repo.to_string_lossy().into_owned()),
        "error should name the main checkout root: {stderr_wt}"
    );
    assert!(!git_branch_exists(&env.repo_dir, "orq/wt-untrusted"));
    assert!(!env.data_dir.join("runs/wt-untrusted").exists());
    assert_eq!(fs::read(&claude_json).unwrap(), before_wt_only);
}

#[test]
fn test_spawn_claude_continues_when_trust_file_missing_invalid_or_without_projects() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let claude_json = env.real_home.join(".claude.json");

    // 1. Missing .claude.json
    assert!(!claude_json.exists());
    let out_missing = env.run(&[
        "spawn",
        "--name",
        "trust-missing",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Missing file should continue",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_missing)["slug"], "trust-missing");
    assert!(!claude_json.exists());

    // 2. Invalid JSON
    let invalid = "{not valid json";
    fs::write(&claude_json, invalid).unwrap();
    let out_invalid = env.run(&[
        "spawn",
        "--name",
        "trust-invalid",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Invalid JSON should continue",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_invalid)["slug"], "trust-invalid");
    assert_eq!(fs::read(&claude_json).unwrap(), invalid.as_bytes());

    // 3. Valid JSON without `projects` object
    let no_projects = r#"{"oauthAccount":{"emailAddress":"secret@example.com"}}"#;
    fs::write(&claude_json, no_projects).unwrap();
    let out_no_projects = env.run(&[
        "spawn",
        "--name",
        "trust-no-proj",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Missing projects key should continue",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_no_projects)["slug"], "trust-no-proj");
    assert_eq!(fs::read(&claude_json).unwrap(), no_projects.as_bytes());

    // 4. `projects` is not an object
    let bad_projects = r#"{"projects":[]}"#;
    fs::write(&claude_json, bad_projects).unwrap();
    let out_bad_projects = env.run(&[
        "spawn",
        "--name",
        "trust-bad-proj",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Non-object projects should continue",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_bad_projects)["slug"], "trust-bad-proj");
    assert_eq!(fs::read(&claude_json).unwrap(), bad_projects.as_bytes());

    // 5. Unreadable `.claude.json` (directory in place of file)
    fs::remove_file(&claude_json).unwrap();
    fs::create_dir(&claude_json).unwrap();
    let out_unreadable = env.run(&[
        "spawn",
        "--name",
        "trust-unread",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Unreadable .claude.json should continue",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_unreadable)["slug"], "trust-unread");
}

#[test]
fn test_spawn_claude_trust_check_skips_agy_and_remote_on() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let claude_json = env.real_home.join(".claude.json");

    let raw = r#"{"projects":{}}"#;
    fs::write(&claude_json, raw).unwrap();
    let before = fs::read(&claude_json).unwrap();

    // `agy` child is unaffected
    let out_agy = env.run(&[
        "spawn",
        "--name",
        "agy-untrusted",
        "--repo",
        &repo_str,
        "--runtime",
        "agy",
        "--account",
        "default",
        "--no-auto-trust",
        "--task",
        "agy does not check claude trust",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_agy)["slug"], "agy-untrusted");

    // Remote `--on` claude child is unaffected
    let out_remote = env.run(&[
        "spawn",
        "--name",
        "remote-claude",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--on",
        "gpu-box",
        "--task",
        "remote machine has its own trust store",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_remote)["slug"], "remote-claude");

    assert_eq!(
        fs::read(&claude_json).unwrap(),
        before,
        ".claude.json must be unchanged byte for byte"
    );
}

#[test]
fn test_spawn_claude_ignores_odd_unrelated_entries_and_handles_odd_target_types() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let canonical_repo = fs::canonicalize(&env.repo_dir).unwrap();
    let claude_json = env.real_home.join(".claude.json");

    // 1. Odd unrelated entries must not disable refusal when this repo is explicitly false
    let raw_odd_unrelated = serde_json::json!({
        "projects": {
            "/other": 123,
            "/another": {"hasTrustDialogAccepted": "yes"},
            canonical_repo.to_string_lossy(): {"hasTrustDialogAccepted": false}
        }
    })
    .to_string();
    fs::write(&claude_json, &raw_odd_unrelated).unwrap();
    let before = fs::read(&claude_json).unwrap();

    let out_refused = env.run(&[
        "spawn",
        "--name",
        "odd-unrelated",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Must still refuse despite odd unrelated entries",
    ]);
    assert!(
        !out_refused.status.success(),
        "explicit false must still be refused when unrelated entries have odd types"
    );
    assert!(!env.repo_dir.join(".orq/odd-unrelated").exists());
    assert!(!git_branch_exists(&env.repo_dir, "orq/odd-unrelated"));
    assert!(!env.data_dir.join("runs/odd-unrelated").exists());
    assert!(!env.hc_state_dir.join("run-args").exists());
    assert_eq!(fs::read(&claude_json).unwrap(), before);

    // 2. Null target entry is treated as untrusted
    let raw_null_entry = serde_json::json!({
        "projects": {
            canonical_repo.to_string_lossy(): null
        }
    })
    .to_string();
    fs::write(&claude_json, &raw_null_entry).unwrap();
    let out_null = env.run(&[
        "spawn",
        "--name",
        "null-entry",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Null target entry must be refused",
    ]);
    assert!(
        !out_null.status.success(),
        "null target entry must be rejected"
    );
    assert!(!git_branch_exists(&env.repo_dir, "orq/null-entry"));

    // 3. Non-boolean flag or non-object/non-null target entry is unknown and continues
    for (slug, target_val) in [
        (
            "odd-flag",
            serde_json::json!({"hasTrustDialogAccepted": "yes"}),
        ),
        ("odd-entry", serde_json::json!(123)),
    ] {
        let raw_odd_target = serde_json::json!({
            "projects": {
                canonical_repo.to_string_lossy(): target_val
            }
        })
        .to_string();
        fs::write(&claude_json, &raw_odd_target).unwrap();
        let before_target = fs::read(&claude_json).unwrap();

        let out_cont = env.run(&[
            "spawn",
            "--name",
            slug,
            "--repo",
            &repo_str,
            "--runtime",
            "claude",
            "--task",
            "Unknown target type should continue",
            "--json",
        ]);
        assert_eq!(spawn_json(&out_cont)["slug"], slug);
        assert_eq!(fs::read(&claude_json).unwrap(), before_target);
    }
}

#[test]
fn test_spawn_claude_trust_handles_bare_dotgit_and_submodule_layouts() {
    let env = SpawnTestEnv::new();
    let claude_json = env.real_home.join(".claude.json");
    let empty_projects = r#"{"projects":{}}"#;
    fs::write(&claude_json, empty_projects).unwrap();

    // 1. Bare repository stored in a directory named `.git` with a linked worktree beside it:
    //    no main checkout exists, so trust is unknown and spawn continues.
    let bare_wrap = env._root.path().join("bare-wrap");
    let bare_dotgit = bare_wrap.join(".git");
    fs::create_dir_all(&bare_dotgit).unwrap();
    git_stdout(
        &bare_dotgit,
        &env.real_home,
        &["init", "--bare", "-b", "main"],
    );
    git_stdout(
        &env.repo_dir,
        &env.real_home,
        &["push", &bare_dotgit.to_string_lossy(), "main:main"],
    );
    let bare_wt = bare_wrap.join("main-wt");
    let bare_wt_str = bare_wt.to_string_lossy().into_owned();
    git_stdout(
        &bare_dotgit,
        &env.real_home,
        &["worktree", "add", &bare_wt_str, "main"],
    );

    let out_bare = env.run(&[
        "spawn",
        "--name",
        "bare-dotgit-wt",
        "--repo",
        &bare_wt_str,
        "--runtime",
        "claude",
        "--task",
        "Bare .git layout should treat trust as unknown",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_bare)["slug"], "bare-dotgit-wt");
    assert_eq!(fs::read(&claude_json).unwrap(), empty_projects.as_bytes());

    // 2. Direct submodule: main checkout IS the submodule checkout, so the trust check stays active.
    let super_repo = env._root.path().join("super-repo");
    fs::create_dir_all(&super_repo).unwrap();
    init_git_repo(&super_repo, &env.real_home);
    git_stdout(
        &super_repo,
        &env.real_home,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            &env.repo_dir.to_string_lossy(),
            "sub",
        ],
    );
    git_stdout(&super_repo, &env.real_home, &["commit", "-m", "add sub"]);

    let sub_dir = super_repo.join("sub");
    let sub_dir_str = sub_dir.to_string_lossy().into_owned();
    let canonical_sub = fs::canonicalize(&sub_dir).unwrap();

    let out_sub_refused = env.run(&[
        "spawn",
        "--name",
        "direct-sub-no",
        "--repo",
        &sub_dir_str,
        "--runtime",
        "claude",
        "--task",
        "Untrusted direct submodule must be refused",
    ]);
    assert!(
        !out_sub_refused.status.success(),
        "untrusted direct submodule must still be rejected"
    );
    assert!(
        String::from_utf8_lossy(&out_sub_refused.stderr)
            .contains(&canonical_sub.to_string_lossy().into_owned())
    );
    assert!(!git_branch_exists(&sub_dir, "orq/direct-sub-no"));

    let raw_sub_trusted = serde_json::json!({
        "projects": {
            canonical_sub.to_string_lossy(): {"hasTrustDialogAccepted": true}
        }
    })
    .to_string();
    fs::write(&claude_json, &raw_sub_trusted).unwrap();
    let out_sub_ok = env.run(&[
        "spawn",
        "--name",
        "direct-sub-ok",
        "--repo",
        &sub_dir_str,
        "--runtime",
        "claude",
        "--task",
        "Trusted direct submodule should succeed",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_sub_ok)["slug"], "direct-sub-ok");

    // 3. Linked worktree created from a submodule: main checkout cannot be determined with
    //    certainty, so trust is unknown and spawn continues even with empty `projects`.
    let sub_wt = env._root.path().join("sub-linked-wt");
    let sub_wt_str = sub_wt.to_string_lossy().into_owned();
    git_stdout(
        &sub_dir,
        &env.real_home,
        &["worktree", "add", "-b", "sub-wt-base", &sub_wt_str, "HEAD"],
    );
    fs::write(&claude_json, empty_projects).unwrap();

    let out_sub_wt = env.run(&[
        "spawn",
        "--name",
        "sub-linked-wt",
        "--repo",
        &sub_wt_str,
        "--runtime",
        "claude",
        "--task",
        "Linked worktree of submodule should treat trust as unknown",
        "--json",
    ]);
    assert_eq!(spawn_json(&out_sub_wt)["slug"], "sub-linked-wt");
    assert_eq!(fs::read(&claude_json).unwrap(), empty_projects.as_bytes());
}

#[test]
fn test_spawn_from_linked_worktree_uses_main_checkout_starts_from_worktree_head_and_warns_when_dirty()
 {
    let env = SpawnTestEnv::new();
    let canonical_main = fs::canonicalize(&env.repo_dir).unwrap();
    let main_head = git_stdout(&env.repo_dir, &env.real_home, &["rev-parse", "HEAD"]);

    // Spawn a leader from the main checkout and make a commit unique to the leader's branch.
    let leader_out = env.run(&[
        "spawn",
        "--name",
        "lead-one",
        "--repo",
        &env.repo_dir.to_string_lossy(),
        "--runtime",
        "claude",
        "--role",
        "sub-orchestrator",
        "--task",
        "Lead work",
        "--json",
    ]);
    let leader_json = spawn_json(&leader_out);
    let leader_wt = PathBuf::from(leader_json["worktree"].as_str().unwrap());
    fs::create_dir_all(leader_wt.join("src")).unwrap();
    fs::write(leader_wt.join("src/leader.txt"), "committed by leader\n").unwrap();
    git_stdout(&leader_wt, &env.real_home, &["add", "src/leader.txt"]);
    git_stdout(
        &leader_wt,
        &env.real_home,
        &["commit", "-m", "leader progress"],
    );
    let leader_head = git_stdout(&leader_wt, &env.real_home, &["rev-parse", "HEAD"]);
    assert_ne!(leader_head, main_head);

    // 1. Spawn a child from inside the leader's worktree (subdirectory) WITHOUT `--base-ref`.
    // Must resolve main checkout for repo_name, repo_root, and worktree location (<main>/.orq/<kid>),
    // and start from the leader worktree's checked-out commit.
    let kid_sub_out = env.run(&[
        "spawn",
        "--name",
        "kid-from-lead",
        "--repo",
        &leader_wt.join("src").to_string_lossy(),
        "--runtime",
        "claude",
        "--task",
        "Child from leader subdir",
        "--json",
    ]);
    assert!(
        kid_sub_out.status.success(),
        "spawn from leader subdir failed: {}",
        String::from_utf8_lossy(&kid_sub_out.stderr)
    );
    assert!(
        !String::from_utf8_lossy(&kid_sub_out.stderr).contains("uncommitted"),
        "clean leader worktree should not warn about uncommitted changes"
    );
    let kid_json = spawn_json(&kid_sub_out);
    assert_eq!(kid_json["repo_name"], "demo-repo");
    assert_eq!(
        PathBuf::from(kid_json["repo_root"].as_str().unwrap()),
        canonical_main
    );
    let kid_wt = PathBuf::from(kid_json["worktree"].as_str().unwrap());
    assert_eq!(
        kid_wt,
        canonical_main.join(".orq/kid-from-lead"),
        "child worktree must live flat under <main>/.orq/<slug>, never nested in leader"
    );
    assert!(
        !leader_wt.join(".orq").exists(),
        "leader worktree must NOT get a nested .orq/ directory"
    );
    assert_eq!(
        git_stdout(&kid_wt, &env.real_home, &["rev-parse", "HEAD"]),
        leader_head,
        "without --base-ref, child must start from the leader worktree's checked-out commit"
    );
    assert_eq!(
        fs::read_to_string(kid_wt.join("src/leader.txt")).unwrap(),
        "committed by leader\n"
    );

    // 2. Explicit `--base-ref main` overrides and starts from main's HEAD.
    let kid_main_out = env.run(&[
        "spawn",
        "--name",
        "kid-explicit-base",
        "--repo",
        &leader_wt.to_string_lossy(),
        "--base-ref",
        "main",
        "--runtime",
        "claude",
        "--task",
        "Child from explicit main ref",
        "--json",
    ]);
    let kid_main_json = spawn_json(&kid_main_out);
    let kid_main_wt = PathBuf::from(kid_main_json["worktree"].as_str().unwrap());
    assert_eq!(kid_main_wt, canonical_main.join(".orq/kid-explicit-base"));
    assert_eq!(
        git_stdout(&kid_main_wt, &env.real_home, &["rev-parse", "HEAD"]),
        main_head
    );
    assert!(!kid_main_wt.join("src/leader.txt").exists());

    // 3. Uncommitted changes in the leader worktree emit a warning that the child will not see them.
    fs::write(leader_wt.join("uncommitted.txt"), "not committed yet\n").unwrap();
    let kid_dirty_out = env.run(&[
        "spawn",
        "--name",
        "kid-after-dirty",
        "--repo",
        &leader_wt.to_string_lossy(),
        "--runtime",
        "claude",
        "--task",
        "Child from dirty leader",
        "--json",
    ]);
    assert!(kid_dirty_out.status.success());
    let dirty_stderr = String::from_utf8_lossy(&kid_dirty_out.stderr);
    assert!(
        dirty_stderr.contains("warning:")
            && dirty_stderr.contains("uncommitted")
            && dirty_stderr.contains("will not see"),
        "expected dirty worktree warning on stderr, got: {dirty_stderr}"
    );
    let kid_dirty_wt = PathBuf::from(spawn_json(&kid_dirty_out)["worktree"].as_str().unwrap());
    assert!(!kid_dirty_wt.join("uncommitted.txt").exists());

    // 4. `--worktree-dir` override from a linked worktree keeps custom path while recording main checkout metadata.
    let custom_wt = env._root.path().join("custom-kid-wt");
    let custom_out = env.run(&[
        "spawn",
        "--name",
        "kid-custom-dir",
        "--repo",
        &leader_wt.to_string_lossy(),
        "--worktree-dir",
        &custom_wt.to_string_lossy(),
        "--runtime",
        "claude",
        "--task",
        "Child with custom worktree dir",
        "--json",
    ]);
    let custom_json = spawn_json(&custom_out);
    assert_eq!(custom_json["repo_name"], "demo-repo");
    assert_eq!(
        PathBuf::from(custom_json["repo_root"].as_str().unwrap()),
        canonical_main
    );
    assert_eq!(
        PathBuf::from(custom_json["worktree"].as_str().unwrap()),
        fs::canonicalize(&custom_wt).unwrap()
    );
    assert_eq!(
        git_stdout(&custom_wt, &env.real_home, &["rev-parse", "HEAD"]),
        leader_head
    );
}

#[test]
fn test_spawn_keeps_working_for_subdirectory_submodule_and_bare_repo_worktree() {
    let env = SpawnTestEnv::new();
    let canonical_main = fs::canonicalize(&env.repo_dir).unwrap();

    // 1. Subdirectory of main checkout
    let sub_in_main = env.repo_dir.join("nested/dir");
    fs::create_dir_all(&sub_in_main).unwrap();
    let sub_main_json = spawn_json(&env.run(&[
        "spawn",
        "--name",
        "from-main-sub",
        "--repo",
        &sub_in_main.to_string_lossy(),
        "--runtime",
        "claude",
        "--task",
        "From subdir of main checkout",
        "--json",
    ]));
    assert_eq!(sub_main_json["repo_name"], "demo-repo");
    assert_eq!(
        PathBuf::from(sub_main_json["repo_root"].as_str().unwrap()),
        canonical_main
    );
    assert_eq!(
        PathBuf::from(sub_main_json["worktree"].as_str().unwrap()),
        canonical_main.join(".orq/from-main-sub")
    );

    // 2. Direct submodule keeps submodule root as its repo_root
    let super_repo = env._root.path().join("super-keep");
    fs::create_dir_all(&super_repo).unwrap();
    init_git_repo(&super_repo, &env.real_home);
    git_stdout(
        &super_repo,
        &env.real_home,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            &env.repo_dir.to_string_lossy(),
            "submod",
        ],
    );
    git_stdout(&super_repo, &env.real_home, &["commit", "-m", "add submod"]);
    let submod_dir = fs::canonicalize(super_repo.join("submod")).unwrap();
    let submod_json = spawn_json(&env.run(&[
        "spawn",
        "--name",
        "from-submod",
        "--repo",
        &submod_dir.to_string_lossy(),
        "--runtime",
        "claude",
        "--task",
        "From direct submodule",
        "--json",
    ]));
    assert_eq!(submod_json["repo_name"], "submod");
    assert_eq!(
        PathBuf::from(submod_json["repo_root"].as_str().unwrap()),
        submod_dir
    );
    assert_eq!(
        PathBuf::from(submod_json["worktree"].as_str().unwrap()),
        submod_dir.join(".orq/from-submod")
    );

    // 3. Bare repository with linked worktree (no main checkout: keep today's behavior)
    let bare_repo = env._root.path().join("bare-repo.git");
    git_stdout(
        env._root.path(),
        &env.real_home,
        &[
            "clone",
            "--bare",
            &env.repo_dir.to_string_lossy(),
            &bare_repo.to_string_lossy(),
        ],
    );
    let bare_wt = env._root.path().join("bare-main-wt");
    git_stdout(
        &bare_repo,
        &env.real_home,
        &["worktree", "add", &bare_wt.to_string_lossy(), "main"],
    );
    let canonical_bare_wt = fs::canonicalize(&bare_wt).unwrap();
    let bare_json = spawn_json(&env.run(&[
        "spawn",
        "--name",
        "from-bare-wt",
        "--repo",
        &canonical_bare_wt.to_string_lossy(),
        "--runtime",
        "claude",
        "--task",
        "From bare repo worktree",
        "--json",
    ]));
    assert_eq!(bare_json["repo_name"], "bare-main-wt");
    assert_eq!(
        PathBuf::from(bare_json["repo_root"].as_str().unwrap()),
        canonical_bare_wt
    );
    assert_eq!(
        PathBuf::from(bare_json["worktree"].as_str().unwrap()),
        canonical_bare_wt.join(".orq/from-bare-wt")
    );
}

#[test]
fn test_spawn_isolated_agy_carries_real_home_so_leader_resolves_default_account() {
    let env = SpawnTestEnv::new();
    add_account(&env, "acct-lead");
    add_account(&env, "acct-other");

    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let real_home_str = env.real_home.to_string_lossy().into_owned();

    // 1. Spawning an isolated agy leader carries VESAPA_GALAXY_REAL_HOME=<real_home> in its env.
    let lead_out = env.run(&[
        "spawn",
        "--name",
        "agy-lead",
        "--repo",
        &repo_str,
        "--runtime",
        "agy",
        "--role",
        "sub-orchestrator",
        "--account",
        "acct-lead",
        "--no-auto-trust",
        "--task",
        "Lead from isolated agy account",
        "--json",
    ]);
    assert!(
        lead_out.status.success(),
        "spawn agy-lead failed: {}",
        String::from_utf8_lossy(&lead_out.stderr)
    );
    let lead_hc_args = env.read_hc_run_args();
    assert!(
        lead_hc_args.contains(&format!("VESAPA_GALAXY_REAL_HOME={real_home_str}")),
        "isolated agy spawn must pass VESAPA_GALAXY_REAL_HOME=<real_home>: {lead_hc_args:?}"
    );

    // 2. Simulate running `spawn --account default` from inside that isolated agy leader:
    // HOME is the leader's account dir, while VESAPA_GALAXY_REAL_HOME is the real home.
    let isolated_home = env.data_dir.join("agy-accounts/acct-lead");
    let isolated_home_str = isolated_home.to_string_lossy().into_owned();

    let default_child = env.run_with_env(
        &[
            "spawn",
            "--name",
            "kid-default",
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "default",
            "--no-auto-trust",
            "--task",
            "Spawn default from isolated leader",
            "--json",
        ],
        &[
            ("HOME", &isolated_home_str),
            ("VESAPA_GALAXY_REAL_HOME", &real_home_str),
            ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1"),
        ],
    );
    assert!(
        default_child.status.success(),
        "spawn default from isolated leader failed: {}",
        String::from_utf8_lossy(&default_child.stderr)
    );
    let default_hc_args = env.read_hc_run_args();
    let sep = default_hc_args.iter().position(|a| a == "--").unwrap();
    let child_argv = &default_hc_args[sep + 1..];
    assert!(
        child_argv.contains(&format!("HOME={real_home_str}")),
        "default account from isolated leader must resolve to real_home, got: {child_argv:?}"
    );
    assert!(
        !child_argv.contains(&format!("HOME={isolated_home_str}")),
        "default account must NOT point at leader's isolated account dir: {child_argv:?}"
    );

    // 3. Spawning another isolated account from the isolated leader still forwards the true real_home.
    let other_child = env.run_with_env(
        &[
            "spawn",
            "--name",
            "kid-other",
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "acct-other",
            "--no-auto-trust",
            "--task",
            "Spawn other isolated from isolated leader",
            "--json",
        ],
        &[
            ("HOME", &isolated_home_str),
            ("VESAPA_GALAXY_REAL_HOME", &real_home_str),
        ],
    );
    assert!(other_child.status.success());
    let other_hc_args = env.read_hc_run_args();
    assert!(
        other_hc_args.contains(&format!("VESAPA_GALAXY_REAL_HOME={real_home_str}")),
        "nested isolated spawn must preserve true real_home: {other_hc_args:?}"
    );
}

#[test]
fn test_spawn_agy_sub_orchestrator_gets_leader_rules_only_for_that_role_and_matches_brain_init_role()
 {
    let env = SpawnTestEnv::new();
    add_account(&env, "acct-lead");
    write_agy_state(
        &env.data_dir.join("agy-accounts/acct-lead"),
        "settings.json",
        r#"{"permissions":{"allow":["command(git status)"]}}"#,
    );

    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let settings_for = |name: &str, extra: &[&str], envs: &[(&str, &str)]| {
        let mut args = vec![
            "spawn",
            "--name",
            name,
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "acct-lead",
            "--no-auto-trust",
            "--task",
            "Check leader settings",
            "--json",
        ];
        args.extend_from_slice(extra);
        spawn_json(&env.run_with_env(&args, envs));
        let hc_args = env.read_hc_run_args();
        let pos = hc_args.iter().position(|a| a == "--settings")?;
        Some(serde_json::from_str::<Value>(&hc_args[pos + 1]).unwrap())
    };

    // 1. Worker role gets ONLY the parent notify + own-slug progress rules (no vesapa-galaxy or hc wait rules)
    let worker_settings = settings_for(
        "worker-only",
        &["--role", "worker"],
        &[("HC_TERMINAL_ID", "t74")],
    )
    .unwrap();
    let worker_allow = worker_settings["permissions"]["allow"].as_array().unwrap();
    assert_eq!(worker_allow.len(), 3);
    assert_eq!(
        worker_allow[2],
        r#"command(regex:^hc label worker-only progress=[0-9]{1,2}/[0-9]{1,2}$)"#
    );
    assert!(
        !worker_allow
            .iter()
            .any(|v| v.as_str().unwrap().contains("vesapa-galaxy")),
        "worker must NOT receive leader vesapa-galaxy rules: {worker_allow:?}"
    );

    // 2. Sub-orchestrator gets saved rules + hc send + own-slug progress + all 8 anchored leader rules
    let leader_settings = settings_for(
        "leader-with-parent",
        &["--role", "sub-orchestrator"],
        &[("HC_TERMINAL_ID", "t74")],
    )
    .unwrap();
    let leader_allow: Vec<&str> = leader_settings["permissions"]["allow"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(leader_allow[0], "command(git status)");
    assert_eq!(
        leader_allow[1],
        r#"command(regex:^hc send t74 "[^"$`\\!/\x00-\x20\x7f-\x9f][^"$`\\\x00-\x1f\x7f-\x9f]*"$)"#
    );
    assert_eq!(
        leader_allow[2],
        r#"command(regex:^hc label leader-with-parent progress=[0-9]{1,2}/[0-9]{1,2}$)"#
    );
    assert_eq!(leader_allow.len(), 11);
    for needle in [
        "^vesapa-galaxy spawn",
        "--task-file",
        "^vesapa-galaxy ls",
        "^vesapa-galaxy overlap",
        "^vesapa-galaxy status",
        "^vesapa-galaxy read",
        "^vesapa-galaxy send",
        "^vesapa-galaxy close",
        "^hc wait",
    ] {
        assert!(
            leader_allow.iter().any(|r| r.contains(needle)),
            "expected leader allow rule containing `{needle}`: {leader_allow:?}"
        );
    }

    // 3. Sub-orchestrator without parent terminal still gets saved rules + own-slug progress + 8 leader rules
    let leader_no_parent =
        settings_for("leader-no-parent", &["--role", "sub-orchestrator"], &[]).unwrap();
    let no_parent_allow = leader_no_parent["permissions"]["allow"].as_array().unwrap();
    assert_eq!(no_parent_allow.len(), 10);

    // 4. Remote `--on` sub-orchestrator does not pass local `--settings`
    assert_eq!(
        settings_for(
            "leader-remote",
            &["--role", "sub-orchestrator", "--on", "remote-box"],
            &[("HC_TERMINAL_ID", "t74")],
        ),
        None
    );

    // 5. The built-in sub-orchestrator role agrees with `brain init`
    let compiled =
        fs::read_to_string(env.data_dir.join("runs/leader-with-parent/role.md")).unwrap();
    assert!(env.run(&["brain", "init"]).status.success());
    let brain_template =
        fs::read_to_string(env.config_dir.join("roles/sub-orchestrator.md")).unwrap();
    assert_eq!(compiled, brain_template);
    for expected in [
        "Commit your changes",
        "--task-file",
        "hc wait --children any",
        "merge",
        "vesapa-galaxy close",
        "--role worker",
        "--reviews",
    ] {
        assert!(
            brain_template.contains(expected),
            "sub-orchestrator template missing `{expected}`:\n{brain_template}"
        );
    }
}

#[test]
fn test_spawn_reviews_starts_from_target_branch_labels_meta_and_renders_verifier_prompt() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let main_head = git_stdout(&env.repo_dir, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();

    // 1. Spawn the implementer run and add a commit on its branch
    let impl_out = env.run(&[
        "spawn",
        "--name",
        "feat-impl",
        "--repo",
        &repo_str,
        "--runtime",
        "agy",
        "--account",
        "default",
        "--no-auto-trust",
        "--task",
        "Implement feature X",
        "--json",
    ]);
    let impl_meta = spawn_json(&impl_out);
    let impl_wt = PathBuf::from(impl_meta["worktree"].as_str().unwrap());
    let impl_report = impl_meta["report_file"].as_str().unwrap().to_string();
    fs::write(impl_wt.join("feature.txt"), "feature x\n").unwrap();
    let _ = git_stdout(&impl_wt, &env.real_home, &["add", "feature.txt"]);
    let _ = git_stdout(
        &impl_wt,
        &env.real_home,
        &["commit", "-m", "feat: add feature x"],
    );
    let impl_head = git_stdout(&impl_wt, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    assert_ne!(impl_head, main_head);

    // 2. Spawn verifier with --reviews feat-impl (no --base-ref -> starts from orq/feat-impl)
    let ver_out = env.run(&[
        "spawn",
        "--name",
        "verify-feat",
        "--repo",
        &repo_str,
        "--runtime",
        "agy",
        "--account",
        "default",
        "--reviews",
        "feat-impl",
        "--no-auto-trust",
        "--task",
        "Verify feature X",
        "--json",
    ]);
    let ver_meta = spawn_json(&ver_out);
    assert_eq!(ver_meta["reviews"], "feat-impl");
    assert_eq!(ver_meta["role"], "verifier");

    let ver_wt = PathBuf::from(ver_meta["worktree"].as_str().unwrap());
    let ver_head = git_stdout(&ver_wt, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    assert_eq!(
        ver_head, impl_head,
        "verifier without --base-ref must start from the reviewed run's branch"
    );
    assert!(ver_wt.join("feature.txt").is_file());

    // `reviews` persisted in meta.json
    let saved_meta: Value = serde_json::from_str(
        &fs::read_to_string(env.data_dir.join("runs/verify-feat/meta.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(saved_meta["reviews"], "feat-impl");

    // `reviews=feat-impl` passed as an hc label
    let hc_args = env.read_hc_run_args();
    assert!(
        hc_args
            .windows(2)
            .any(|w| w[0] == "--label" && w[1] == "reviews=feat-impl"),
        "expected `--label reviews=feat-impl` in hc args: {hc_args:?}"
    );

    // Prompt has verifier scope with run, branch, commit range, read-only rule, PASS/FAIL + evidence,
    // and MUST NOT point to the implementer's report
    let prompt = fs::read_to_string(env.data_dir.join("runs/verify-feat/prompt.md")).unwrap();
    let expected_range = format!("{}..{}", &main_head[..12], &impl_head[..12]);
    assert!(prompt.contains("## Verification Scope"), "{prompt}");
    assert!(prompt.contains("feat-impl"), "{prompt}");
    assert!(prompt.contains("orq/feat-impl"), "{prompt}");
    assert!(
        prompt.contains(&expected_range),
        "expected commit range {expected_range} in prompt:\n{prompt}"
    );
    let rules = fs::read_to_string(env.data_dir.join("runs/verify-feat/role.md")).unwrap();
    assert!(rules.contains("do not fix"), "{rules}");
    assert!(rules.contains("PASS") && rules.contains("FAIL"), "{rules}");
    assert!(rules.contains("evidence"), "{rules}");
    assert!(
        !prompt.contains(&impl_report),
        "verifier prompt must not point to implementer report path {impl_report}:\n{prompt}"
    );
    assert!(
        !prompt.contains("runs/feat-impl"),
        "verifier prompt must not reference implementer run dir:\n{prompt}"
    );

    // 3. Explicit --base-ref overrides the reviewed run's branch
    let ver_explicit_out = env.run(&[
        "spawn",
        "--name",
        "verify-base",
        "--repo",
        &repo_str,
        "--runtime",
        "agy",
        "--account",
        "default",
        "--reviews",
        "feat-impl",
        "--base-ref",
        &main_head,
        "--no-auto-trust",
        "--task",
        "Verify from explicit base",
        "--json",
    ]);
    let ver_explicit = spawn_json(&ver_explicit_out);
    let ver_explicit_wt = PathBuf::from(ver_explicit["worktree"].as_str().unwrap());
    let ver_explicit_head = git_stdout(&ver_explicit_wt, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    assert_eq!(ver_explicit_head, main_head);
    assert_eq!(ver_explicit["reviews"], "feat-impl");
}

#[test]
fn test_spawn_reviews_rejects_unknown_foreign_self_and_sub_orchestrator_before_mutating() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();

    // Create a second repo with the EXACT SAME directory basename in another parent folder
    let other_parent = env._root.path().join("other-parent");
    let foreign_repo = other_parent.join("demo-repo");
    fs::create_dir_all(&foreign_repo).unwrap();
    init_git_repo(&foreign_repo, &env.real_home);
    let foreign_repo_str = foreign_repo.to_string_lossy().into_owned();

    // Spawn one run in main repo and one in foreign repo
    spawn_json(&env.run(&[
        "spawn",
        "--name",
        "local-run",
        "--repo",
        &repo_str,
        "--runtime",
        "agy",
        "--account",
        "default",
        "--no-auto-trust",
        "--task",
        "Local task",
        "--json",
    ]));
    spawn_json(&env.run(&[
        "spawn",
        "--name",
        "foreign-run",
        "--repo",
        &foreign_repo_str,
        "--runtime",
        "agy",
        "--account",
        "default",
        "--no-auto-trust",
        "--task",
        "Foreign task",
        "--json",
    ]));

    let assert_rejected_cleanly = |slug: &str, extra_args: &[&str], expected_err: &str| {
        let mut args = vec![
            "spawn",
            "--name",
            slug,
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "default",
            "--no-auto-trust",
            "--task",
            "Should fail",
        ];
        args.extend_from_slice(extra_args);
        let out = env.run(&args);
        assert!(
            !out.status.success(),
            "expected failure for {slug} ({extra_args:?})"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_err),
            "expected stderr containing {expected_err:?} for {slug}, got:\n{stderr}"
        );
        assert!(!git_branch_exists(&env.repo_dir, &format!("orq/{slug}")));
        assert!(!env.repo_dir.join(".orq").join(slug).exists());
        assert!(!env.data_dir.join("runs").join(slug).exists());
    };

    // 1. Unknown run
    assert_rejected_cleanly("bad-unknown", &["--reviews", "no-such-run"], "not found");

    // 2. Foreign run (same repo basename, different repo_root)
    assert_rejected_cleanly(
        "bad-foreign",
        &["--reviews", "foreign-run"],
        "belongs to repository",
    );

    // 3. Self-review
    assert_rejected_cleanly("bad-self", &["--reviews", "bad-self"], "own slug");

    // 4. Invalid slug
    assert_rejected_cleanly("bad-slug", &["--reviews", "../escape"], "invalid --reviews");

    // 5. Explicit --role sub-orchestrator
    assert_rejected_cleanly(
        "bad-role",
        &["--role", "sub-orchestrator", "--reviews", "local-run"],
        "drop `--role sub-orchestrator`",
    );
}

fn run_spawn_bounded(
    env: &SpawnTestEnv,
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
fn test_spawn_auto_does_not_hang_when_one_agy_account_hangs() {
    let env = SpawnTestEnv::new();
    let hung_agy = write_executable(
        &env._root.path().join("hung-agy"),
        r#"#!/usr/bin/env sh
set -eu
if [ "${1:-}" = "usage" ] && [ "${2:-}" = "--json" ]; then
  case "$HOME" in
    */agy-accounts/acct-hung)
      exec sleep 60
      ;;
    */agy-accounts/acct-ok)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.90,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.85,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      exit 0
      ;;
    *)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.40,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.50,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      exit 0
      ;;
  esac
fi
exit 0
"#,
    );
    assert!(
        env.run(&["accounts", "add", "acct-hung", "--no-login"])
            .status
            .success()
    );
    assert!(
        env.run(&["accounts", "add", "acct-ok", "--no-login"])
            .status
            .success()
    );

    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let hung_agy_str = hung_agy.to_string_lossy().into_owned();
    let out = run_spawn_bounded(
        &env,
        &[
            "spawn",
            "--name",
            "auto-hung",
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "auto",
            "--no-auto-trust",
            "--task",
            "Pick healthy account even if another hangs",
            "--json",
        ],
        &[
            ("VESAPA_GALAXY_AGY_BIN", &hung_agy_str),
            ("VESAPA_GALAXY_AGY_USAGE_TIMEOUT_MS", "300"),
        ],
        Duration::from_secs(3),
    );
    assert!(
        out.status.success(),
        "spawn --account auto should succeed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(json["account"], "acct-ok");
}

#[test]
fn test_spawn_cleans_up_terminal_when_hc_run_times_out() {
    let env = SpawnTestEnv::new();
    let hang_hc = write_executable(
        &env._root.path().join("hang-run-hc"),
        r#"#!/usr/bin/env sh
set -eu
state_dir="${FAKE_HC_STATE_DIR:?FAKE_HC_STATE_DIR must be set}"
sub="${1:-}"
shift || true
case "$sub" in
  ls)
    if [ -f "$state_dir/recorded.json" ]; then
      printf '{"terminals":[%s]}\n' "$(cat "$state_dir/recorded.json")"
    else
      printf '{"terminals":[]}\n'
    fi
    exit 0
    ;;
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
    printf '{"address":"t_hung","agent":"claude","cwd":"%s","name":"%s","parent":"t0","state":"live","turn":0}' "$cwd" "$name" > "$state_dir/recorded.json"
    exec sleep 60
    ;;
  kill)
    if [ "${1:-}" = "--" ]; then shift; fi
    printf 'kill %s\n' "$1" >> "$state_dir/cleanup.log"
    if [ -f "$state_dir/fail-kill" ]; then
      echo "simulated kill failure" >&2
      exit 1
    fi
    rm -f "$state_dir/recorded.json"
    exit 0
    ;;
  rm)
    if [ "${1:-}" = "--" ]; then shift; fi
    printf 'rm %s\n' "$1" >> "$state_dir/cleanup.log"
    exit 0
    ;;
  *)
    echo "unexpected subcmd: $sub" >&2
    exit 99
    ;;
esac
"#,
    );

    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let hang_hc_str = hang_hc.to_string_lossy().into_owned();

    // 1. hc run records a live terminal and then hangs: spawn times out, kills & removes the
    // terminal via end_unconfirmed_launch, and rolls back worktree, branch, and run dir.
    let out = run_spawn_bounded(
        &env,
        &[
            "spawn",
            "--name",
            "run-timeout",
            "--repo",
            &repo_str,
            "--runtime",
            "claude",
            "--task",
            "Timeout on hc run",
        ],
        &[
            ("VESAPA_GALAXY_HC_BIN", &hang_hc_str),
            ("VESAPA_GALAXY_HC_TIMEOUT_MS", "300"),
        ],
        Duration::from_secs(3),
    );
    assert!(
        !out.status.success(),
        "spawn must fail when hc run times out"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("did not answer within 300 ms"),
        "expected timeout error, got: {stderr}"
    );
    let log = fs::read_to_string(env.hc_state_dir.join("cleanup.log")).unwrap_or_default();
    assert!(
        log.contains("kill t_hung"),
        "expected kill of recorded terminal, log:\n{log}"
    );
    assert!(
        log.contains("rm t_hung"),
        "expected rm of recorded terminal, log:\n{log}"
    );
    assert!(
        !env.hc_state_dir.join("recorded.json").exists(),
        "recorded terminal should have been ended"
    );
    assert!(!env.repo_dir.join(".orq/run-timeout").exists());
    assert!(!git_branch_exists(&env.repo_dir, "orq/run-timeout"));
    assert!(!env.data_dir.join("runs/run-timeout").exists());

    // 2. If killing the unconfirmed terminal fails, worktree, branch and run folder stay.
    fs::write(env.hc_state_dir.join("fail-kill"), "1").unwrap();
    let out_keep = run_spawn_bounded(
        &env,
        &[
            "spawn",
            "--name",
            "run-timeout-keep",
            "--repo",
            &repo_str,
            "--runtime",
            "claude",
            "--task",
            "Timeout on hc run with unkillable terminal",
        ],
        &[
            ("VESAPA_GALAXY_HC_BIN", &hang_hc_str),
            ("VESAPA_GALAXY_HC_TIMEOUT_MS", "300"),
        ],
        Duration::from_secs(3),
    );
    assert!(!out_keep.status.success());
    let stderr_keep = String::from_utf8_lossy(&out_keep.stderr);
    assert!(
        stderr_keep.contains("kept its worktree"),
        "expected kept worktree notice when kill fails, got: {stderr_keep}"
    );
    assert!(env.repo_dir.join(".orq/run-timeout-keep").is_dir());
    assert!(git_branch_exists(&env.repo_dir, "orq/run-timeout-keep"));
    assert!(env.data_dir.join("runs/run-timeout-keep").is_dir());
}

#[test]
fn test_spawn_does_not_hang_when_hc_keys_hangs() {
    let env = SpawnTestEnv::new();
    let hang_keys_hc = write_executable(
        &env._root.path().join("hang-keys-hc"),
        r#"#!/usr/bin/env sh
set -eu
sub="${1:-}"
shift || true
case "$sub" in
  ls)
    printf '{"terminals":[]}\n'
    ;;
  run)
    printf '{"address":"t10f","agent":"agy","cwd":"/tmp/wt","name":"keys-hang","parent":"t74","state":"live","turn":0}\n'
    ;;
  get)
    printf '{"address":"t10f","agent":"agy","name":"keys-hang","parent":"t74","state":"live","status":{"app":"antigravity","msg":"Trust this folder?","state":"blocked"},"turn":0,"labels":{"galaxy":"1"}}\n'
    ;;
  keys)
    exec sleep 60
    ;;
  *)
    exit 0
    ;;
esac
"#,
    );
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let hang_keys_str = hang_keys_hc.to_string_lossy().into_owned();
    let out = run_spawn_bounded(
        &env,
        &[
            "spawn",
            "--name",
            "keys-hang",
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "default",
            "--task",
            "Auto-trust keys hang test",
            "--json",
        ],
        &[
            ("VESAPA_GALAXY_HC_BIN", &hang_keys_str),
            ("VESAPA_GALAXY_TRUST_WAIT_MS", "500"),
            ("VESAPA_GALAXY_HC_TIMEOUT_MS", "300"),
        ],
        Duration::from_secs(3),
    );
    assert!(
        out.status.success(),
        "spawn should still succeed with warning when hc keys times out: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("did not answer within 300 ms"),
        "expected timeout warning for hc keys, got: {stderr}"
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(json["auto_trusted"], false);
}

#[test]
fn test_spawn_auto_scores_by_lower_quota_and_skips_empty_accounts() {
    let env = SpawnTestEnv::new();
    let agy_bin = write_executable(
        &env._root.path().join("quota-agy"),
        r#"#!/usr/bin/env sh
set -eu
if [ "${1:-}" = "usage" ] && [ "${2:-}" = "--json" ]; then
  case "$HOME" in
    */agy-accounts/acct-empty-wk)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":1.0,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.0,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      ;;
    */agy-accounts/acct-good)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.90,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.80,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      ;;
    *)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.40,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.50,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      ;;
  esac
  exit 0
fi
exit 0
"#,
    );
    add_account(&env, "acct-empty-wk");
    add_account(&env, "acct-good");

    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let agy_str = agy_bin.to_string_lossy().into_owned();
    let out = env.run_with_env(
        &[
            "spawn",
            "--name",
            "score-min",
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "auto",
            "--no-auto-trust",
            "--task",
            "Pick account by lower quota",
            "--json",
        ],
        &[("VESAPA_GALAXY_AGY_BIN", &agy_str)],
    );
    assert!(
        out.status.success(),
        "spawn should succeed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(json["account"], "acct-good");
}

#[test]
fn test_spawn_auto_stops_when_all_accounts_have_zero_quota() {
    let env = SpawnTestEnv::new();
    let zero_agy = write_executable(
        &env._root.path().join("zero-agy"),
        r#"#!/usr/bin/env sh
set -eu
if [ "${1:-}" = "usage" ] && [ "${2:-}" = "--json" ]; then
  case "$HOME" in
    */agy-accounts/acct-zero)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.0,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.50,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      ;;
    *)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":1.0,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.0,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      ;;
  esac
  exit 0
fi
exit 0
"#,
    );
    add_account(&env, "acct-zero");

    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let agy_str = zero_agy.to_string_lossy().into_owned();
    let out = env.run_with_env(
        &[
            "spawn",
            "--name",
            "all-empty",
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "auto",
            "--no-auto-trust",
            "--task",
            "Should refuse empty accounts",
        ],
        &[("VESAPA_GALAXY_AGY_BIN", &agy_str)],
    );
    assert!(
        !out.status.success(),
        "spawn --account auto must refuse when every account is at 0%"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("default"),
        "stderr must list default: {stderr}"
    );
    assert!(
        stderr.contains("acct-zero"),
        "stderr must list acct-zero: {stderr}"
    );
    assert!(!env.repo_dir.join(".orq/all-empty").exists());
}

#[test]
fn test_spawn_auto_does_not_fall_back_to_failed_or_pending_default() {
    let env = SpawnTestEnv::new();
    let broken_default_agy = write_executable(
        &env._root.path().join("broken-default-agy"),
        r#"#!/usr/bin/env sh
set -eu
if [ "${1:-}" = "usage" ] && [ "${2:-}" = "--json" ]; then
  case "$HOME" in
    */agy-accounts/acct-pending)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":1.0,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":1.0,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      exit 0
      ;;
    *)
      echo "not logged in" >&2
      exit 1
      ;;
  esac
fi
exit 0
"#,
    );
    add_account(&env, "acct-pending");
    write_agy_state(
        &env.data_dir.join("agy-accounts/acct-pending"),
        "cache/onboarding.json",
        r#"{"onboardingComplete": false}"#,
    );

    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let agy_str = broken_default_agy.to_string_lossy().into_owned();
    let out = env.run_with_env(
        &[
            "spawn",
            "--name",
            "broken-default",
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "auto",
            "--no-auto-trust",
            "--task",
            "Must not fall back to errored default",
        ],
        &[("VESAPA_GALAXY_AGY_BIN", &agy_str)],
    );
    assert!(
        !out.status.success(),
        "spawn --account auto must refuse when default errored and other account is pending"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("default") && stderr.contains("not logged in"),
        "stderr must list default's error: {stderr}"
    );
    assert!(
        stderr.contains("acct-pending") && stderr.contains("setup pending"),
        "stderr must list acct-pending's reason: {stderr}"
    );
    assert!(!env.repo_dir.join(".orq/broken-default").exists());

    // Also: default with pending setup + isolated account at 0% must refuse rather than using default.
    let pending_default_agy = write_executable(
        &env._root.path().join("pending-default-agy"),
        r#"#!/usr/bin/env sh
set -eu
if [ "${1:-}" = "usage" ] && [ "${2:-}" = "--json" ]; then
  case "$HOME" in
    */agy-accounts/acct-pending)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.0,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.0,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      ;;
    *)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":1.0,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":1.0,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
      ;;
  esac
  exit 0
fi
exit 0
"#,
    );
    write_agy_state(
        &env.real_home,
        "cache/onboarding.json",
        r#"{"onboardingComplete": false}"#,
    );
    write_agy_state(
        &env.data_dir.join("agy-accounts/acct-pending"),
        "cache/onboarding.json",
        r#"{"onboardingComplete": true}"#,
    );

    let pending_agy_str = pending_default_agy.to_string_lossy().into_owned();
    let out2 = env.run_with_env(
        &[
            "spawn",
            "--name",
            "pending-default",
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "auto",
            "--no-auto-trust",
            "--task",
            "Must not fall back to setup-pending default",
        ],
        &[("VESAPA_GALAXY_AGY_BIN", &pending_agy_str)],
    );
    assert!(
        !out2.status.success(),
        "spawn --account auto must refuse when default has pending setup and other account is empty"
    );
    let stderr2 = String::from_utf8_lossy(&out2.stderr);
    assert!(
        stderr2.contains("default") && stderr2.contains("setup pending"),
        "stderr2 must list default's reason: {stderr2}"
    );
    assert!(
        stderr2.contains("acct-pending"),
        "stderr2 must list acct-pending: {stderr2}"
    );
}

#[test]
fn test_spawn_auto_prefers_full_two_bucket_account_over_weekly_only() {
    let env = SpawnTestEnv::new();
    let agy_bin = write_executable(
        &env._root.path().join("tier-agy"),
        r#"#!/usr/bin/env sh
set -eu
if [ "${1:-}" = "usage" ] && [ "${2:-}" = "--json" ]; then
  case "$HOME" in
    */agy-accounts/acct-free-a|*/agy-accounts/acct-free-b)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":1.0,"reset_time":"2026-12-28T00:00:00Z"}]}]}}}'
      exit 0
      ;;
    *)
      if [ "${FAKE_DEFAULT_MODE:-ok}" = "broken" ]; then
        echo "not logged in" >&2
        exit 1
      fi
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.70,"reset_time":"2026-12-21T18:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.92,"reset_time":"2026-12-28T13:00:00Z"}]}]}}}'
      exit 0
      ;;
  esac
fi
exit 0
"#,
    );
    add_account(&env, "acct-free-a");
    add_account(&env, "acct-free-b");

    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let agy_str = agy_bin.to_string_lossy().into_owned();

    // 1. default reports both buckets (0.70 / 0.92) while two accounts report only weekly 1.0:
    // default must win.
    let out = env.run_with_env(
        &[
            "spawn",
            "--name",
            "prefer-both",
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "auto",
            "--no-auto-trust",
            "--task",
            "Prefer account with both Gemini buckets",
            "--json",
        ],
        &[("VESAPA_GALAXY_AGY_BIN", &agy_str)],
    );
    assert!(
        out.status.success(),
        "spawn should succeed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(json["account"], "default");

    // 2. When default is broken, a weekly-only account may win.
    let out_fallback = env.run_with_env(
        &[
            "spawn",
            "--name",
            "weekly-fallback",
            "--repo",
            &repo_str,
            "--runtime",
            "agy",
            "--account",
            "auto",
            "--no-auto-trust",
            "--task",
            "Fallback to weekly-only account when default is broken",
            "--json",
        ],
        &[
            ("VESAPA_GALAXY_AGY_BIN", &agy_str),
            ("FAKE_DEFAULT_MODE", "broken"),
        ],
    );
    assert!(
        out_fallback.status.success(),
        "spawn should succeed using weekly-only account: stderr={}",
        String::from_utf8_lossy(&out_fallback.stderr)
    );
    let json_fb: Value = serde_json::from_slice(&out_fallback.stdout).expect("valid JSON");
    assert_eq!(json_fb["account"], "acct-free-a");
}

/// Stateful `hc` stub matching real `hc` output (`ls` omits `labels` and empty `name`; `get`
/// returns `null` for empty fields). Controlled by flag files in `$FAKE_HC_STATE_DIR`:
/// `err-run`, `garble-run`, `err-kill`.
const STATEFUL_HC_SCRIPT: &str = r#"#!/usr/bin/env node
const fs = require('fs');
const dir = process.env.FAKE_HC_STATE_DIR;
const [sub, ...args] = process.argv.slice(2);
const at = (f) => `${dir}/${f}`;
const has = (f) => fs.existsSync(at(f));
const text = (f) => fs.readFileSync(at(f), 'utf8');
const termsDir = at('terms');
fs.mkdirSync(termsDir, { recursive: true });
const file = (a) => `${termsDir}/${a}.json`;
const all = () => fs.readdirSync(termsDir).map((f) => JSON.parse(fs.readFileSync(`${termsDir}/${f}`, 'utf8')));
const save = (t) => fs.writeFileSync(file(t.address), JSON.stringify(t));
const find = (target) => {
  const found = all().filter((t) => t.address === target || t.name === target);
  const t = found.find((t) => t.state === 'live') || found[0];
  if (t) return t;
  process.stderr.write(JSON.stringify({ error: { kind: 'not_found', message: `no terminal "${target}"` } }) + '\n');
  process.exit(3);
};
const option = (name) => { const i = args.indexOf(name); return i < 0 ? undefined : args[i + 1]; };
const labels = (argv) => Object.fromEntries(argv.flatMap((a, i) =>
  a === '--label' ? [argv[i + 1].split(/=(.*)/s).slice(0, 2)] : []));
const posArgs = (argv, flags = [], valueOpts = []) => {
  const pos = [];
  let afterDash = false;
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (afterDash) { pos.push(a); continue; }
    if (a === '--') { afterDash = true; continue; }
    if (flags.includes(a)) continue;
    if (valueOpts.includes(a)) { i++; continue; }
    pos.push(a);
  }
  return pos;
};
if (sub === 'run') {
  if (has('err-run')) {
    process.stderr.write('simulated hc run failure\n');
    process.exit(1);
  }
  const own = args.slice(0, args.indexOf('--'));
  const next = has('next-id') ? Number(text('next-id')) : 10;
  fs.writeFileSync(at('next-id'), String(next + 1));
  const t = {
    address: `t${next}`,
    name: option('--name') || '',
    cwd: option('--cwd'),
    state: 'live',
    parent: process.env.HC_TERMINAL_ID || null,
    labels: labels(own),
    turn: 0,
  };
  save(t);
  console.log(has('garble-run') ? 'not-json-output' : JSON.stringify(t));
} else if (sub === 'ls') {
  const want = Object.entries(labels(args));
  const terminals = all()
    .filter((t) => args.includes('--all') || t.state === 'live')
    .filter((t) => want.every(([k, v]) => (t.labels || {})[k] === v))
    .map(({ labels: _l, name, parent, status, ...rest }) => ({
      ...rest,
      ...(name ? { name } : {}),
      ...(parent ? { parent } : {}),
      ...(status ? { status: status.state } : {}),
    }));
  console.log(JSON.stringify({ hidden_finished: 0, machines: [], terminals }));
} else if (sub === 'get') {
  const pos = posArgs(args, ['--json']);
  const t = find(pos[0]);
  console.log(JSON.stringify({ ...t, name: t.name || null, parent: t.parent || null, status: t.status || null }));
} else if (sub === 'kill') {
  if (has('err-kill')) {
    process.stderr.write('simulated hc kill failure\n');
    process.exit(1);
  }
  const pos = posArgs(args);
  save({ ...find(pos[0]), state: 'finished' });
} else if (sub === 'rm') {
  const pos = posArgs(args);
  fs.unlinkSync(file(find(pos[0]).address));
} else if (sub === 'read') {
  const pos = posArgs(args, [], ['--lines']);
  const t = find(pos[0]);
  console.log(`live screen of ${t.name || t.address} (${t.address})`);
} else {
  process.stderr.write(`unexpected hc subcommand: ${sub}\n`);
  process.exit(2);
}
"#;

fn make_stateful_hc(env: &SpawnTestEnv) -> String {
    write_executable(&env._root.path().join("stateful-hc"), STATEFUL_HC_SCRIPT)
        .to_string_lossy()
        .into_owned()
}

fn spawn_claude_with_hc(env: &SpawnTestEnv, hc_bin: &str, slug: &str, task: &str) -> Output {
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    env.run_with_env(
        &[
            "spawn",
            "--name",
            slug,
            "--repo",
            &repo_str,
            "--runtime",
            "claude",
            "--task",
            task,
            "--json",
        ],
        &[("VESAPA_GALAXY_HC_BIN", hc_bin)],
    )
}

#[test]
fn test_spawn_reuse_rotates_old_report_so_read_and_ls_start_clean() {
    let env = SpawnTestEnv::new();
    let hc_bin = make_stateful_hc(&env);

    // 1. First spawn of `kid`, writes report.md, then close --delete-branch
    let first = spawn_claude_with_hc(&env, &hc_bin, "kid", "First run of kid");
    assert!(
        first.status.success(),
        "first spawn failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let run_dir = env.data_dir.join("runs/kid");
    let report_path = run_dir.join("report.md");
    let prev_path = run_dir.join("report.previous.md");
    fs::write(&report_path, "OLD REPORT FROM FIRST RUN\n").unwrap();

    let close1 = env.run_with_env(
        &["close", "kid", "--delete-branch"],
        &[("VESAPA_GALAXY_HC_BIN", &hc_bin)],
    );
    assert!(
        close1.status.success(),
        "first close failed: {}",
        String::from_utf8_lossy(&close1.stderr)
    );

    // 2. Second spawn of `kid` reuses runs/kid: report.md moves to report.previous.md
    let second = spawn_claude_with_hc(&env, &hc_bin, "kid", "Second run of kid");
    assert!(
        second.status.success(),
        "second spawn failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(
        fs::symlink_metadata(&report_path).is_err(),
        "report.md should be moved aside before second terminal starts"
    );
    assert_eq!(
        fs::read_to_string(&prev_path).unwrap(),
        "OLD REPORT FROM FIRST RUN\n"
    );

    // `read kid` prints the live screen, NOT the old report
    let read_out = env.run_with_env(&["read", "kid"], &[("VESAPA_GALAXY_HC_BIN", &hc_bin)]);
    assert!(
        read_out.status.success(),
        "read kid failed: {}",
        String::from_utf8_lossy(&read_out.stderr)
    );
    let read_text = String::from_utf8_lossy(&read_out.stdout);
    assert!(
        read_text.contains("live screen of kid"),
        "read kid should print live screen, got:\n{read_text}"
    );
    assert!(
        !read_text.contains("OLD REPORT FROM FIRST RUN"),
        "read kid must not print old report:\n{read_text}"
    );

    // `ls` says REPORT no
    let ls_out = env.run_with_env(&["ls"], &[("VESAPA_GALAXY_HC_BIN", &hc_bin)]);
    assert!(ls_out.status.success());
    let ls_text = String::from_utf8_lossy(&ls_out.stdout);
    let kid_line = ls_text
        .lines()
        .find(|l| l.starts_with("kid"))
        .expect("kid row in ls");
    assert!(
        kid_line.contains("no"),
        "ls should say REPORT no for fresh respawn, got:\n{ls_text}"
    );
    let ls_json_out = env.run_with_env(&["ls", "--json"], &[("VESAPA_GALAXY_HC_BIN", &hc_bin)]);
    let ls_json: Value = serde_json::from_slice(&ls_json_out.stdout).unwrap();
    assert_eq!(ls_json[0]["has_report"], false);

    // 3. Second run writes a new report, closes, and third spawn replaces report.previous.md
    fs::write(&report_path, "SECOND REPORT\n").unwrap();
    let close2 = env.run_with_env(
        &["close", "kid", "--delete-branch"],
        &[("VESAPA_GALAXY_HC_BIN", &hc_bin)],
    );
    assert!(close2.status.success());

    let third = spawn_claude_with_hc(&env, &hc_bin, "kid", "Third run of kid");
    assert!(
        third.status.success(),
        "third spawn failed: {}",
        String::from_utf8_lossy(&third.stderr)
    );
    assert!(fs::symlink_metadata(&report_path).is_err());
    assert_eq!(fs::read_to_string(&prev_path).unwrap(), "SECOND REPORT\n");

    // No leftover temp backup files in runs/kid/
    let leftovers: Vec<_> = fs::read_dir(&run_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".report.previous"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "no backup dotfiles should remain: {leftovers:?}"
    );
}

#[test]
fn test_spawn_reuse_rollback_restores_report_and_previous_report() {
    let env = SpawnTestEnv::new();
    let hc_bin = make_stateful_hc(&env);

    // Create a closed `kid` run with only report.md (no report.previous.md yet)
    assert!(
        spawn_claude_with_hc(&env, &hc_bin, "kid", "Initial run")
            .status
            .success()
    );
    let run_dir = env.data_dir.join("runs/kid");
    let report_path = run_dir.join("report.md");
    let prev_path = run_dir.join("report.previous.md");
    fs::write(&report_path, "REPORT ONE\n").unwrap();
    assert!(
        env.run_with_env(
            &["close", "kid", "--delete-branch"],
            &[("VESAPA_GALAXY_HC_BIN", &hc_bin)],
        )
        .status
        .success()
    );

    // 1. Failed spawn when only report.md existed -> restores report.md and leaves no report.previous.md
    fs::write(env.hc_state_dir.join("err-run"), "1").unwrap();
    let fail1 = spawn_claude_with_hc(&env, &hc_bin, "kid", "Failing spawn 1");
    assert!(!fail1.status.success());
    assert_eq!(fs::read_to_string(&report_path).unwrap(), "REPORT ONE\n");
    assert!(
        fs::symlink_metadata(&prev_path).is_err(),
        "report.previous.md should not exist after rollback when it did not exist before"
    );

    // 2. Failed spawn when BOTH report.md and report.previous.md existed -> restores both
    fs::write(&prev_path, "OLDER PREVIOUS\n").unwrap();
    fs::write(&report_path, "REPORT TWO\n").unwrap();
    let fail2 = spawn_claude_with_hc(&env, &hc_bin, "kid", "Failing spawn 2");
    assert!(!fail2.status.success());
    assert_eq!(fs::read_to_string(&report_path).unwrap(), "REPORT TWO\n");
    assert_eq!(fs::read_to_string(&prev_path).unwrap(), "OLDER PREVIOUS\n");
    let leftovers: Vec<_> = fs::read_dir(&run_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".report.previous"))
        .collect();
    assert!(leftovers.is_empty(), "leftover backups: {leftovers:?}");
    fs::remove_file(env.hc_state_dir.join("err-run")).unwrap();

    // 3. Rollback keeps the run folder because a terminal may still be running (garble-run + err-kill):
    // keep the rotated state so the live terminal never mistakes or overwrites the old report.
    fs::write(env.hc_state_dir.join("garble-run"), "1").unwrap();
    fs::write(env.hc_state_dir.join("err-kill"), "1").unwrap();
    let fail3 = spawn_claude_with_hc(&env, &hc_bin, "kid", "Unconfirmed terminal");
    assert!(!fail3.status.success());
    let stderr3 = String::from_utf8_lossy(&fail3.stderr);
    assert!(
        stderr3.contains("kept its worktree"),
        "expected kept notice, got: {stderr3}"
    );
    assert!(
        fs::symlink_metadata(&report_path).is_err(),
        "report.md should stay free while the unconfirmed terminal may be running"
    );
    assert_eq!(
        fs::read_to_string(&prev_path).unwrap(),
        "REPORT TWO\n",
        "old report should remain safe in report.previous.md"
    );
    let leftovers3: Vec<_> = fs::read_dir(&run_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".report.previous"))
        .collect();
    assert!(leftovers3.is_empty(), "leftover backups: {leftovers3:?}");
}

#[test]
fn test_spawn_reuse_moves_symlink_report_as_link_and_refuses_directory_report() {
    let env = SpawnTestEnv::new();
    let hc_bin = make_stateful_hc(&env);

    assert!(
        spawn_claude_with_hc(&env, &hc_bin, "kid", "Base run")
            .status
            .success()
    );
    assert!(
        env.run_with_env(
            &["close", "kid", "--delete-branch"],
            &[("VESAPA_GALAXY_HC_BIN", &hc_bin)],
        )
        .status
        .success()
    );

    let run_dir = env.data_dir.join("runs/kid");
    let report_path = run_dir.join("report.md");
    let prev_path = run_dir.join("report.previous.md");
    let external = env._root.path().join("external-report.txt");
    fs::write(&external, "EXTERNAL TARGET\n").unwrap();
    let dangling = env._root.path().join("does-not-exist.txt");

    // 1. Symlink report.md + dangling symlink report.previous.md: rollback restores both as links
    std::os::unix::fs::symlink(&external, &report_path).unwrap();
    std::os::unix::fs::symlink(&dangling, &prev_path).unwrap();
    fs::write(env.hc_state_dir.join("err-run"), "1").unwrap();
    let fail_sym = spawn_claude_with_hc(&env, &hc_bin, "kid", "Rollback symlink");
    assert!(!fail_sym.status.success());
    assert!(
        fs::symlink_metadata(&report_path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_link(&report_path).unwrap(), external);
    assert!(
        fs::symlink_metadata(&prev_path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_link(&prev_path).unwrap(), dangling);
    assert_eq!(fs::read_to_string(&external).unwrap(), "EXTERNAL TARGET\n");
    fs::remove_file(env.hc_state_dir.join("err-run")).unwrap();

    // 2. Successful respawn moves symlink as a link without following or touching target
    let ok_sym = spawn_claude_with_hc(&env, &hc_bin, "kid", "Respawn symlink");
    assert!(
        ok_sym.status.success(),
        "respawn with symlink report failed: {}",
        String::from_utf8_lossy(&ok_sym.stderr)
    );
    assert!(fs::symlink_metadata(&report_path).is_err());
    assert!(
        fs::symlink_metadata(&prev_path)
            .unwrap()
            .file_type()
            .is_symlink(),
        "report.previous.md must remain a symlink"
    );
    assert_eq!(fs::read_link(&prev_path).unwrap(), external);
    assert_eq!(fs::read_to_string(&external).unwrap(), "EXTERNAL TARGET\n");

    assert!(
        env.run_with_env(
            &["close", "kid", "--delete-branch"],
            &[("VESAPA_GALAXY_HC_BIN", &hc_bin)],
        )
        .status
        .success()
    );

    // 3. Dangling symlink and symlink-to-directory at report.md are both moved as links
    let ext_dir = env._root.path().join("external-dir");
    fs::create_dir(&ext_dir).unwrap();
    fs::write(ext_dir.join("inside.txt"), "STAY PUT\n").unwrap();
    std::os::unix::fs::symlink(&ext_dir, &report_path).unwrap();
    let ok_dir_link = spawn_claude_with_hc(&env, &hc_bin, "kid", "Respawn symlink to dir");
    assert!(
        ok_dir_link.status.success(),
        "respawn with symlink-to-dir failed: {}",
        String::from_utf8_lossy(&ok_dir_link.stderr)
    );
    assert!(fs::symlink_metadata(&report_path).is_err());
    assert!(
        fs::symlink_metadata(&prev_path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_link(&prev_path).unwrap(), ext_dir);
    assert_eq!(
        fs::read_to_string(ext_dir.join("inside.txt")).unwrap(),
        "STAY PUT\n"
    );
    assert!(
        env.run_with_env(
            &["close", "kid", "--delete-branch"],
            &[("VESAPA_GALAXY_HC_BIN", &hc_bin)],
        )
        .status
        .success()
    );

    std::os::unix::fs::symlink(&dangling, &report_path).unwrap();
    let ok_dangling = spawn_claude_with_hc(&env, &hc_bin, "kid", "Respawn dangling");
    assert!(
        ok_dangling.status.success(),
        "respawn with dangling symlink failed: {}",
        String::from_utf8_lossy(&ok_dangling.stderr)
    );
    assert!(fs::symlink_metadata(&report_path).is_err());
    assert!(
        fs::symlink_metadata(&prev_path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_link(&prev_path).unwrap(), dangling);

    assert!(
        env.run_with_env(
            &["close", "kid", "--delete-branch"],
            &[("VESAPA_GALAXY_HC_BIN", &hc_bin)],
        )
        .status
        .success()
    );

    // 4. Directory at report.md must not be lost or cause a half-made spawn
    fs::create_dir(&report_path).unwrap();
    fs::write(report_path.join("keep.txt"), "PRECIOUS DIR\n").unwrap();
    let fail_dir = spawn_claude_with_hc(&env, &hc_bin, "kid", "Dir at report.md");
    assert!(
        !fail_dir.status.success(),
        "spawn must refuse when report.md is a directory"
    );
    let err_dir = String::from_utf8_lossy(&fail_dir.stderr);
    assert!(
        err_dir.contains("report.md"),
        "error should name report.md: {err_dir}"
    );
    assert_eq!(
        fs::read_to_string(report_path.join("keep.txt")).unwrap(),
        "PRECIOUS DIR\n"
    );
    assert!(!env.repo_dir.join(".orq/kid").exists());
    assert!(!git_branch_exists(&env.repo_dir, "orq/kid"));

    // 5. Directory at report.previous.md when report.md is a file must also refuse cleanly
    fs::remove_dir_all(&report_path).unwrap();
    fs::remove_file(&prev_path).unwrap();
    fs::write(&report_path, "CURRENT FILE\n").unwrap();
    fs::create_dir(&prev_path).unwrap();
    fs::write(prev_path.join("keep-prev.txt"), "PRECIOUS PREV DIR\n").unwrap();
    let fail_prev_dir = spawn_claude_with_hc(&env, &hc_bin, "kid", "Dir at report.previous.md");
    assert!(
        !fail_prev_dir.status.success(),
        "spawn must refuse when report.previous.md is a directory"
    );
    let err_prev_dir = String::from_utf8_lossy(&fail_prev_dir.stderr);
    assert!(
        err_prev_dir.contains("report.previous.md"),
        "error should name report.previous.md: {err_prev_dir}"
    );
    assert_eq!(fs::read_to_string(&report_path).unwrap(), "CURRENT FILE\n");
    assert_eq!(
        fs::read_to_string(prev_path.join("keep-prev.txt")).unwrap(),
        "PRECIOUS PREV DIR\n"
    );
    assert!(!env.repo_dir.join(".orq/kid").exists());
    assert!(!git_branch_exists(&env.repo_dir, "orq/kid"));
}

#[test]
fn test_spawn_reviews_keeps_commit_range_after_no_ff_and_ff_merges() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let main_start = git_stdout(&env.repo_dir, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();

    // 1. Spawn `kid`, check base_commit is recorded in meta.json, add a commit
    let kid_meta = spawn_json(&env.run(&[
        "spawn",
        "--name",
        "kid",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Implement feature",
        "--json",
    ]));
    assert_eq!(kid_meta["base_commit"], main_start);
    let kid_wt = PathBuf::from(kid_meta["worktree"].as_str().unwrap());
    fs::write(kid_wt.join("a.txt"), "hello\n").unwrap();
    let _ = git_stdout(&kid_wt, &env.real_home, &["add", "a.txt"]);
    let _ = git_stdout(&kid_wt, &env.real_home, &["commit", "-m", "feat: add a"]);
    let kid_tip = git_stdout(&kid_wt, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    let expected_range = format!("{}..{}", &main_start[..12], &kid_tip[..12]);
    let empty_range = format!("{}..{}", &kid_tip[..12], &kid_tip[..12]);

    // Pre-merge verifier v1
    spawn_json(&env.run(&[
        "spawn",
        "--name",
        "v1",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--reviews",
        "kid",
        "--task",
        "Verify kid before merge",
        "--json",
    ]));
    let v1_prompt = fs::read_to_string(env.data_dir.join("runs/v1/prompt.md")).unwrap();
    assert!(
        v1_prompt.contains(&expected_range),
        "v1 prompt should contain {expected_range}:\n{v1_prompt}"
    );

    // Merge --no-ff in main checkout, then spawn v2
    let _ = git_stdout(
        &env.repo_dir,
        &env.real_home,
        &["merge", "--no-ff", "orq/kid", "-m", "merge kid"],
    );
    spawn_json(&env.run(&[
        "spawn",
        "--name",
        "v2",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--reviews",
        "kid",
        "--task",
        "Verify kid after no-ff merge",
        "--json",
    ]));
    let v2_prompt = fs::read_to_string(env.data_dir.join("runs/v2/prompt.md")).unwrap();
    assert!(
        v2_prompt.contains(&expected_range),
        "v2 prompt after --no-ff merge should have same range {expected_range}:\n{v2_prompt}"
    );
    assert!(
        !v2_prompt.contains(&empty_range),
        "v2 prompt must never contain empty range {empty_range}:\n{v2_prompt}"
    );

    // 2. Fast-forward merge in main checkout
    let ff_start = git_stdout(&env.repo_dir, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    let kid_ff_meta = spawn_json(&env.run(&[
        "spawn",
        "--name",
        "kid-ff",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Implement ff feature",
        "--json",
    ]));
    let kid_ff_wt = PathBuf::from(kid_ff_meta["worktree"].as_str().unwrap());
    fs::write(kid_ff_wt.join("b.txt"), "ff\n").unwrap();
    let _ = git_stdout(&kid_ff_wt, &env.real_home, &["add", "b.txt"]);
    let _ = git_stdout(&kid_ff_wt, &env.real_home, &["commit", "-m", "feat: add b"]);
    let ff_tip = git_stdout(&kid_ff_wt, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    let ff_expected = format!("{}..{}", &ff_start[..12], &ff_tip[..12]);
    let ff_empty = format!("{}..{}", &ff_tip[..12], &ff_tip[..12]);

    let _ = git_stdout(
        &env.repo_dir,
        &env.real_home,
        &["merge", "--ff-only", "orq/kid-ff"],
    );
    spawn_json(&env.run(&[
        "spawn",
        "--name",
        "v-ff",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--reviews",
        "kid-ff",
        "--task",
        "Verify kid-ff after fast-forward merge",
        "--json",
    ]));
    let v_ff_prompt = fs::read_to_string(env.data_dir.join("runs/v-ff/prompt.md")).unwrap();
    assert!(
        v_ff_prompt.contains(&ff_expected),
        "v-ff prompt after ff merge should have {ff_expected}:\n{v_ff_prompt}"
    );
    assert!(
        !v_ff_prompt.contains(&ff_empty),
        "v-ff prompt must never contain {ff_empty}:\n{v_ff_prompt}"
    );
}

#[test]
fn test_spawn_reviews_keeps_commit_range_after_leader_merges_child_in_worktree() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let main_head = git_stdout(&env.repo_dir, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();

    // Leader starts from main and makes its own commit L1
    let lead_meta = spawn_json(&env.run(&[
        "spawn",
        "--name",
        "lead",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--role",
        "sub-orchestrator",
        "--task",
        "Lead work",
        "--json",
    ]));
    let lead_wt = PathBuf::from(lead_meta["worktree"].as_str().unwrap());
    let lead_wt_str = lead_wt.to_string_lossy().into_owned();
    fs::write(lead_wt.join("lead.txt"), "leader commit\n").unwrap();
    let _ = git_stdout(&lead_wt, &env.real_home, &["add", "lead.txt"]);
    let _ = git_stdout(
        &lead_wt,
        &env.real_home,
        &["commit", "-m", "feat: leader prep"],
    );
    let l1 = git_stdout(&lead_wt, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();

    // 1. Child merged with --no-ff in leader's worktree
    let c1_meta = spawn_json(&env.run(&[
        "spawn",
        "--name",
        "child-noff",
        "--repo",
        &lead_wt_str,
        "--runtime",
        "claude",
        "--task",
        "Child 1",
        "--json",
    ]));
    let c1_wt = PathBuf::from(c1_meta["worktree"].as_str().unwrap());
    fs::write(c1_wt.join("c1.txt"), "child 1\n").unwrap();
    let _ = git_stdout(&c1_wt, &env.real_home, &["add", "c1.txt"]);
    let _ = git_stdout(&c1_wt, &env.real_home, &["commit", "-m", "feat: child 1"]);
    let k1 = git_stdout(&c1_wt, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    let c1_expected = format!("{}..{}", &l1[..12], &k1[..12]);

    spawn_json(&env.run(&[
        "spawn",
        "--name",
        "v-c1-pre",
        "--repo",
        &lead_wt_str,
        "--runtime",
        "claude",
        "--reviews",
        "child-noff",
        "--task",
        "Verify child-noff before merge",
        "--json",
    ]));
    let v_c1_pre = fs::read_to_string(env.data_dir.join("runs/v-c1-pre/prompt.md")).unwrap();
    assert!(v_c1_pre.contains(&c1_expected), "{v_c1_pre}");

    let _ = git_stdout(
        &lead_wt,
        &env.real_home,
        &["merge", "--no-ff", "orq/child-noff", "-m", "merge child 1"],
    );
    spawn_json(&env.run(&[
        "spawn",
        "--name",
        "v-c1-post",
        "--repo",
        &lead_wt_str,
        "--runtime",
        "claude",
        "--reviews",
        "child-noff",
        "--task",
        "Verify child-noff after merge",
        "--json",
    ]));
    let v_c1_post = fs::read_to_string(env.data_dir.join("runs/v-c1-post/prompt.md")).unwrap();
    assert!(
        v_c1_post.contains(&c1_expected),
        "leader --no-ff merge should keep range {c1_expected}:\n{v_c1_post}"
    );

    // 2. Child merged with --ff-only in leader's worktree: must NOT jump to main's HEAD!
    let l2 = git_stdout(&lead_wt, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    let c2_meta = spawn_json(&env.run(&[
        "spawn",
        "--name",
        "child-ff",
        "--repo",
        &lead_wt_str,
        "--runtime",
        "claude",
        "--task",
        "Child 2",
        "--json",
    ]));
    let c2_wt = PathBuf::from(c2_meta["worktree"].as_str().unwrap());
    fs::write(c2_wt.join("c2.txt"), "child 2\n").unwrap();
    let _ = git_stdout(&c2_wt, &env.real_home, &["add", "c2.txt"]);
    let _ = git_stdout(&c2_wt, &env.real_home, &["commit", "-m", "feat: child 2"]);
    let k2 = git_stdout(&c2_wt, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    let c2_expected = format!("{}..{}", &l2[..12], &k2[..12]);
    let wrong_main_range = format!("{}..{}", &main_head[..12], &k2[..12]);

    let _ = git_stdout(
        &lead_wt,
        &env.real_home,
        &["merge", "--ff-only", "orq/child-ff"],
    );
    spawn_json(&env.run(&[
        "spawn",
        "--name",
        "v-c2-post",
        "--repo",
        &lead_wt_str,
        "--runtime",
        "claude",
        "--reviews",
        "child-ff",
        "--task",
        "Verify child-ff after ff merge in leader worktree",
        "--json",
    ]));
    let v_c2_post = fs::read_to_string(env.data_dir.join("runs/v-c2-post/prompt.md")).unwrap();
    assert!(
        v_c2_post.contains(&c2_expected),
        "leader ff merge should keep range {c2_expected}:\n{v_c2_post}"
    );
    assert!(
        !v_c2_post.contains(&wrong_main_range),
        "leader ff merge must not blame leader commits ({wrong_main_range}):\n{v_c2_post}"
    );
}

#[test]
fn test_spawn_reviews_handles_no_commits_legacy_meta_and_rebased_base_without_empty_range() {
    let env = SpawnTestEnv::new();
    let repo_str = env.repo_dir.to_string_lossy().into_owned();
    let start = git_stdout(&env.repo_dir, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    let start_empty = format!("{}..{}", &start[..12], &start[..12]);

    // 1. Run with no commits: never A..A, states plainly there are no commits
    spawn_json(&env.run(&[
        "spawn",
        "--name",
        "kid-empty",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "No commits yet",
        "--json",
    ]));
    spawn_json(&env.run(&[
        "spawn",
        "--name",
        "v-empty",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--reviews",
        "kid-empty",
        "--task",
        "Verify empty run",
        "--json",
    ]));
    let empty_prompt = fs::read_to_string(env.data_dir.join("runs/v-empty/prompt.md")).unwrap();
    assert!(
        !empty_prompt.contains(&start_empty),
        "prompt must never contain {start_empty}:\n{empty_prompt}"
    );
    assert!(
        empty_prompt.to_ascii_lowercase().contains("no commits"),
        "prompt should plainly say there are no commits:\n{empty_prompt}"
    );

    // 2. Legacy meta.json without base_commit (after merge): still loads, never A..A
    let old_meta = spawn_json(&env.run(&[
        "spawn",
        "--name",
        "kid-legacy",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Legacy run",
        "--json",
    ]));
    let old_wt = PathBuf::from(old_meta["worktree"].as_str().unwrap());
    fs::write(old_wt.join("legacy.txt"), "legacy\n").unwrap();
    let _ = git_stdout(&old_wt, &env.real_home, &["add", "legacy.txt"]);
    let _ = git_stdout(&old_wt, &env.real_home, &["commit", "-m", "feat: legacy"]);
    let old_tip = git_stdout(&old_wt, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    let old_empty = format!("{}..{}", &old_tip[..12], &old_tip[..12]);
    let _ = git_stdout(
        &env.repo_dir,
        &env.real_home,
        &["merge", "--no-ff", "orq/kid-legacy", "-m", "merge legacy"],
    );

    // Remove `base_commit` from runs/kid-legacy/meta.json to simulate older metadata
    let legacy_meta_path = env.data_dir.join("runs/kid-legacy/meta.json");
    let mut legacy_json: Value =
        serde_json::from_str(&fs::read_to_string(&legacy_meta_path).unwrap()).unwrap();
    legacy_json.as_object_mut().unwrap().remove("base_commit");
    fs::write(
        &legacy_meta_path,
        serde_json::to_vec_pretty(&legacy_json).unwrap(),
    )
    .unwrap();

    spawn_json(&env.run(&[
        "spawn",
        "--name",
        "v-legacy",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--reviews",
        "kid-legacy",
        "--task",
        "Verify legacy run",
        "--json",
    ]));
    let legacy_prompt = fs::read_to_string(env.data_dir.join("runs/v-legacy/prompt.md")).unwrap();
    assert!(
        !legacy_prompt.contains(&old_empty),
        "legacy prompt must never contain {old_empty}:\n{legacy_prompt}"
    );
    assert!(
        legacy_prompt.contains("no recorded start commit")
            || legacy_prompt.contains("no start commit"),
        "legacy prompt should explain missing start commit:\n{legacy_prompt}"
    );

    // 3. Rebased branch where recorded base_commit is no longer an ancestor of tip
    let _ = git_stdout(&env.repo_dir, &env.real_home, &["branch", "alt", &start]);
    fs::write(env.repo_dir.join("main-only.txt"), "main\n").unwrap();
    let _ = git_stdout(&env.repo_dir, &env.real_home, &["add", "main-only.txt"]);
    let _ = git_stdout(
        &env.repo_dir,
        &env.real_home,
        &["commit", "-m", "chore: diverge main"],
    );
    let diverged_base = git_stdout(&env.repo_dir, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();

    let reb_meta = spawn_json(&env.run(&[
        "spawn",
        "--name",
        "kid-rebased",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--task",
        "Will be rebased",
        "--json",
    ]));
    let reb_wt = PathBuf::from(reb_meta["worktree"].as_str().unwrap());
    fs::write(reb_wt.join("reb.txt"), "rebased work\n").unwrap();
    let _ = git_stdout(&reb_wt, &env.real_home, &["add", "reb.txt"]);
    let _ = git_stdout(&reb_wt, &env.real_home, &["commit", "-m", "feat: reb"]);
    // Rebase onto `alt` so `diverged_base` is no longer an ancestor of `orq/kid-rebased`
    let _ = git_stdout(
        &reb_wt,
        &env.real_home,
        &["rebase", "--onto", "alt", &diverged_base],
    );
    let reb_tip = git_stdout(&reb_wt, &env.real_home, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    let reb_empty = format!("{}..{}", &reb_tip[..12], &reb_tip[..12]);
    let reb_invalid = format!("{}..{}", &diverged_base[..12], &reb_tip[..12]);
    // Merge the rebased branch into main so merge-base(main, tip) == tip
    let _ = git_stdout(
        &env.repo_dir,
        &env.real_home,
        &["merge", "--no-ff", "orq/kid-rebased", "-m", "merge rebased"],
    );

    spawn_json(&env.run(&[
        "spawn",
        "--name",
        "v-rebased",
        "--repo",
        &repo_str,
        "--runtime",
        "claude",
        "--reviews",
        "kid-rebased",
        "--task",
        "Verify rebased run",
        "--json",
    ]));
    let reb_prompt = fs::read_to_string(env.data_dir.join("runs/v-rebased/prompt.md")).unwrap();
    assert!(
        !reb_prompt.contains(&reb_empty),
        "rebased prompt must never contain {reb_empty}:\n{reb_prompt}"
    );
    assert!(
        !reb_prompt.contains(&reb_invalid),
        "rebased prompt must not emit non-ancestor range {reb_invalid}:\n{reb_prompt}"
    );
    assert!(
        reb_prompt.contains("not an ancestor"),
        "rebased prompt should explain base is not an ancestor:\n{reb_prompt}"
    );
}

// ---------------------------------------------------------------------------------------------
// Roles: the rules go to the agent as its instructions, apart from the first message

/// Spawns with `--json` and returns the metadata and the argv of the child.
#[track_caller]
fn spawn_child(env: &SpawnTestEnv, name: &str, extra: &[&str]) -> (Value, Vec<String>) {
    let repo = env.repo_dir.to_string_lossy().into_owned();
    let mut args = vec![
        "spawn",
        "--name",
        name,
        "--repo",
        &repo,
        "--no-auto-trust",
        "--task",
        "Do the small thing",
        "--json",
    ];
    args.extend_from_slice(extra);
    let meta = spawn_json(&env.run(&args));
    let hc_args = env.read_hc_run_args();
    let sep = hc_args.iter().position(|a| a == "--").unwrap();
    (meta, hc_args[sep + 1..].to_vec())
}

fn value_after<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    let pos = argv.iter().position(|a| a == flag)?;
    argv.get(pos + 1).map(String::as_str)
}

const RULE_PHRASES: &[&str] = &[
    "Role Rules",
    "You are a",
    "Do not fix",
    "Never push",
    "Never edit",
    "DO NOT edit",
    "verdict",
];

#[test]
fn test_first_message_has_the_task_and_no_rules_of_the_role() {
    let env = SpawnTestEnv::new();
    let claude = ["--runtime", "claude"];
    spawn_child(&env, "impl", &claude);
    spawn_child(&env, "check", &["--runtime", "claude", "--reviews", "impl"]);
    spawn_child(
        &env,
        "lead",
        &["--runtime", "claude", "--role", "sub-orchestrator"],
    );
    for name in ["impl", "check", "lead"] {
        let prompt =
            fs::read_to_string(env.data_dir.join(format!("runs/{name}/prompt.md"))).unwrap();
        assert!(prompt.contains("Do the small thing"), "{prompt}");
        assert!(prompt.contains("report.md"), "{prompt}");
        assert!(prompt.contains("Parent terminal"), "{prompt}");
        assert!(
            prompt.contains(&format!("hc label {name} progress=")),
            "{prompt}"
        );
        for phrase in RULE_PHRASES {
            assert!(!prompt.contains(phrase), "{name} has {phrase:?}:\n{prompt}");
        }
    }
    let check = fs::read_to_string(env.data_dir.join("runs/check/prompt.md")).unwrap();
    assert!(
        check.contains("## Verification Scope") && check.contains("orq/impl"),
        "{check}"
    );
}

#[test]
fn test_claude_gets_the_rules_of_each_role_as_an_appended_system_prompt_file() {
    let env = SpawnTestEnv::new();
    let cases: [(&str, &[&str], &str, &str); 3] = [
        ("impl", &[], "worker", "You are a **worker**"),
        (
            "check",
            &["--reviews", "impl"],
            "verifier",
            "You are a **verifier**",
        ),
        (
            "lead",
            &["--role", "sub-orchestrator"],
            "sub-orchestrator",
            "**sub-orchestrator**",
        ),
    ];
    for (name, extra, role, opening) in cases {
        let mut args = vec!["--runtime", "claude"];
        args.extend_from_slice(extra);
        let (meta, argv) = spawn_child(&env, name, &args);
        assert_eq!(meta["role"], role);
        let file = env.data_dir.join(format!("runs/{name}/role.md"));
        assert_eq!(
            value_after(&argv, "--append-system-prompt-file"),
            file.to_str(),
            "{argv:?}"
        );
        assert!(!argv.contains(&"--agent".to_string()), "{argv:?}");
        assert!(fs::read_to_string(&file).unwrap().contains(opening));
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Only a verifier is limited
        assert_eq!(
            value_after(&argv, "--settings").is_some(),
            role == "verifier"
        );
    }
}

#[test]
fn test_agy_gets_the_rules_of_each_role_as_an_agent_of_the_run_folder() {
    let env = SpawnTestEnv::new();
    let cases: [(&str, &[&str], &str); 3] = [
        ("impl", &[], "worker"),
        ("check", &["--reviews", "impl"], "verifier"),
        ("lead", &["--role", "sub-orchestrator"], "sub-orchestrator"),
    ];
    for (name, extra, role) in cases {
        let mut args = vec!["--runtime", "agy", "--account", "default"];
        args.extend_from_slice(extra);
        let (_, argv) = spawn_child(&env, name, &args);
        let run_dir = env.data_dir.join(format!("runs/{name}"));
        let agent = format!("vesapa-galaxy-{role}");
        assert_eq!(
            value_after(&argv, "--agent"),
            Some(agent.as_str()),
            "{argv:?}"
        );
        assert_eq!(
            value_after(&argv, "--add-dir"),
            run_dir.to_str(),
            "{argv:?}"
        );

        let rules = fs::read_to_string(run_dir.join("role.md")).unwrap();
        let text = fs::read_to_string(run_dir.join(format!(".agents/agents/{agent}.md"))).unwrap();
        let (front, body) = text
            .strip_prefix("---\n")
            .and_then(|t| t.split_once("\n---\n"))
            .unwrap_or_else(|| panic!("no frontmatter:\n{text}"));
        assert_eq!(body.trim_start_matches('\n'), rules);
        assert!(front.contains(&format!("name: {agent}\n")), "{front}");
        assert!(front.contains("description: "), "{front}");
        assert!(front.contains("mainAgent: true"), "{front}");
        let tools = front
            .lines()
            .find_map(|l| l.strip_prefix("tools: ["))
            .unwrap_or_else(|| panic!("no tools:\n{front}"));
        for tool in ["read_file", "edit_file", "write_file", "run_command"] {
            assert!(tools.contains(tool), "{tools}");
        }
        // Only a leader may start other agents
        assert_eq!(
            tools.contains("invoke_subagent"),
            role == "sub-orchestrator",
            "{tools}"
        );
    }
    // Nothing of this goes in the repository or in the folders of the agents
    assert!(!env.repo_dir.join(".agents").exists());
    assert!(!env.repo_dir.join(".orq/impl/.agents").exists());
    assert!(!env.real_home.join(".gemini/agents").exists());
    assert!(!env.real_home.join(".claude").exists());
}

#[test]
fn test_a_reused_run_folder_keeps_only_the_agent_of_its_new_role() {
    let env = SpawnTestEnv::new();
    let agy = ["--runtime", "agy", "--account", "default"];
    spawn_child(&env, "impl", &agy);
    spawn_child(&env, "again", &agy);
    let repo = env.repo_dir.to_string_lossy().into_owned();
    let closed = env.run(&["close", "again"]);
    assert!(
        closed.status.success(),
        "{}",
        String::from_utf8_lossy(&closed.stderr)
    );
    git_stdout(
        Path::new(&repo),
        &env.real_home,
        &["branch", "-D", "orq/again"],
    );

    // A link left where the folder goes is not followed
    let elsewhere = env._root.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let agents = env.data_dir.join("runs/again/.agents");
    fs::remove_dir_all(&agents).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &agents).unwrap();

    let mut args = agy.to_vec();
    args.extend(["--reviews", "impl"]);
    spawn_child(&env, "again", &args);
    let names: Vec<_> = fs::read_dir(agents.join("agents"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["vesapa-galaxy-verifier.md"]);
    assert!(
        !fs::symlink_metadata(&agents)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(fs::read_dir(&elsewhere).unwrap().next().is_none());
}

#[test]
fn test_role_refusals_say_what_to_write_and_change_nothing() {
    let env = SpawnTestEnv::new();
    spawn_child(&env, "impl", &["--runtime", "claude"]);
    let repo = env.repo_dir.to_string_lossy().into_owned();
    let refused = |extra: &[&str]| {
        let mut args = vec![
            "spawn",
            "--name",
            "no",
            "--repo",
            &repo,
            "--runtime",
            "claude",
            "--task",
            "Should fail",
        ];
        args.extend_from_slice(extra);
        let out = env.run(&args);
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "{extra:?}");
        assert!(!env.data_dir.join("runs/no").exists(), "{extra:?}");
        assert!(!git_branch_exists(&env.repo_dir, "orq/no"), "{extra:?}");
        err
    };
    let err = refused(&["--role", "verifier"]);
    assert!(err.contains("--reviews <run>"), "{err}");
    for role in ["worker", "sub-orchestrator"] {
        let err = refused(&["--role", role, "--reviews", "impl"]);
        assert!(err.contains(&format!("drop `--role {role}`")), "{err}");
    }
    fs::create_dir_all(&env.config_dir).unwrap();
    fs::write(
        env.config_dir.join("config.toml"),
        "[defaults]\nrole = \"verifier\"\n",
    )
    .unwrap();
    let err = refused(&[]);
    assert!(
        err.contains("--reviews <run>") && err.contains("config.toml"),
        "{err}"
    );

    // With `--on` the rules of an `agy` verifier cannot be given to it
    let out = env.run(&[
        "spawn",
        "--name",
        "no",
        "--repo",
        &repo,
        "--runtime",
        "agy",
        "--account",
        "default",
        "--task",
        "Should fail",
        "--reviews",
        "impl",
        "--on",
        "box",
    ]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && err.contains("--runtime claude"),
        "{err}"
    );
    assert!(!git_branch_exists(&env.repo_dir, "orq/no"));
}

#[test]
fn test_reviews_alone_means_verifier_whatever_the_configured_role() {
    let env = SpawnTestEnv::new();
    spawn_child(&env, "impl", &["--runtime", "claude"]);
    fs::create_dir_all(&env.config_dir).unwrap();
    fs::write(
        env.config_dir.join("config.toml"),
        "[defaults]\nrole = \"sub-orchestrator\"\n",
    )
    .unwrap();
    for (name, extra) in [("v1", &[][..]), ("v2", &["--role", "verifier"][..])] {
        let mut args = vec!["--runtime", "claude", "--reviews", "impl"];
        args.extend_from_slice(extra);
        let (meta, _) = spawn_child(&env, name, &args);
        assert_eq!(meta["role"], "verifier");
        assert!(
            env.read_hc_run_args()
                .contains(&"role=verifier".to_string())
        );
    }
}

#[test]
fn test_a_role_file_of_the_brain_wins_and_a_missing_one_gives_the_built_in_text() {
    let env = SpawnTestEnv::new();
    let roles = env.config_dir.join("roles");
    fs::create_dir_all(&roles).unwrap();
    let custom = "CUSTOM_WORKER_RULE: run clippy before reporting.\n";
    fs::write(roles.join("worker.md"), custom).unwrap();

    let claude = ["--runtime", "claude"];
    let (_, argv) = spawn_child(&env, "impl", &claude);
    let copy = value_after(&argv, "--append-system-prompt-file").unwrap();
    assert_eq!(fs::read_to_string(copy).unwrap(), custom);

    // No roles/verifier.md
    spawn_child(&env, "check", &["--runtime", "claude", "--reviews", "impl"]);
    let built_in = fs::read_to_string(env.data_dir.join("runs/check/role.md")).unwrap();
    assert!(built_in.contains("You are a **verifier**"), "{built_in}");
}

#[test]
fn test_spawn_says_that_old_templates_are_not_read_and_leaves_them() {
    let env = SpawnTestEnv::new();
    let templates = env.config_dir.join("templates");
    fs::create_dir_all(&templates).unwrap();
    fs::write(templates.join("worker.md"), "OLD_TEMPLATE_RULE\n").unwrap();
    let repo = env.repo_dir.to_string_lossy().into_owned();

    let out = env.run(&[
        "spawn",
        "--name",
        "impl",
        "--repo",
        &repo,
        "--runtime",
        "claude",
        "--task",
        "Do it",
    ]);
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    let notes: Vec<_> = err
        .lines()
        .filter(|l| l.contains("not read any more"))
        .collect();
    assert_eq!(notes.len(), 1, "{err}");
    assert!(notes[0].contains(templates.to_str().unwrap()), "{err}");
    let rules = fs::read_to_string(env.data_dir.join("runs/impl/role.md")).unwrap();
    assert!(!rules.contains("OLD_TEMPLATE_RULE"), "{rules}");
    assert_eq!(
        fs::read_to_string(templates.join("worker.md")).unwrap(),
        "OLD_TEMPLATE_RULE\n"
    );
}

#[test]
fn test_a_verifier_may_not_edit_the_checkout_its_worktree_or_the_reviewed_one() {
    let env = SpawnTestEnv::new();
    add_account(&env, "acct-check");
    write_agy_state(
        &env.data_dir.join("agy-accounts/acct-check"),
        "settings.json",
        r#"{"permissions":{"allow":["command(git status)"],"deny":["command(rm)"]}}"#,
    );
    let repo = env.repo_dir.to_string_lossy().into_owned();
    let outside = env._root.path().join("impl-wt");
    let (impl_meta, _) = spawn_child(
        &env,
        "impl",
        &[
            "--runtime",
            "claude",
            "--worktree-dir",
            outside.to_str().unwrap(),
        ],
    );
    let reviewed = impl_meta["worktree"].as_str().unwrap().to_string();
    let main = fs::canonicalize(&repo).unwrap();
    let main = main.to_str().unwrap();

    let (_, argv) = spawn_child(&env, "cl", &["--runtime", "claude", "--reviews", "impl"]);
    let run_dir = env.data_dir.join("runs/cl");
    // `--add-dir` would stop the agent at a "trust this folder" dialog of the run folder
    assert!(!argv.contains(&"--add-dir".to_string()), "{argv:?}");
    let settings: Value = serde_json::from_str(value_after(&argv, "--settings").unwrap()).unwrap();
    assert_eq!(
        settings["permissions"]["allow"],
        serde_json::json!([
            format!("Edit(/{}/**)", run_dir.display()),
            format!("Read(/{}/**)", run_dir.display())
        ])
    );
    let deny = settings["permissions"]["deny"].as_array().unwrap();
    for rule in [
        format!("Edit(/{main}/**)"),
        format!("Edit(/{reviewed}/**)"),
        "Bash(git commit:*)".to_string(),
        "Bash(git push:*)".to_string(),
    ] {
        assert!(
            deny.contains(&Value::from(rule.clone())),
            "{rule}: {deny:?}"
        );
    }

    let (_, argv) = spawn_child(
        &env,
        "ag",
        &[
            "--runtime",
            "agy",
            "--account",
            "acct-check",
            "--reviews",
            "impl",
        ],
    );
    let settings: Value = serde_json::from_str(value_after(&argv, "--settings").unwrap()).unwrap();
    let permissions = &settings["permissions"];
    let allow = permissions["allow"].as_array().unwrap();
    let deny = permissions["deny"].as_array().unwrap();
    assert!(
        allow.contains(&Value::from("command(git status)")),
        "{allow:?}"
    );
    let own = env.data_dir.join("runs/ag");
    assert!(allow.contains(&Value::from(format!("write_file({})", own.display()))));
    for rule in [
        "command(rm)".to_string(),
        format!("write_file({main})"),
        format!("write_file({reviewed})"),
    ] {
        assert!(
            deny.contains(&Value::from(rule.clone())),
            "{rule}: {deny:?}"
        );
    }
    assert!(
        deny.iter()
            .any(|r| r.as_str().unwrap().contains("commit|push|merge")),
        "{deny:?}"
    );
}

#[test]
fn test_a_verifier_does_not_start_without_its_rules_against_editing() {
    let env = SpawnTestEnv::new();
    add_account(&env, "acct-broken");
    write_agy_state(
        &env.data_dir.join("agy-accounts/acct-broken"),
        "settings.json",
        "not json",
    );
    spawn_child(&env, "impl", &["--runtime", "claude"]);
    let repo = env.repo_dir.to_string_lossy().into_owned();
    let out = env.run(&[
        "spawn",
        "--name",
        "check",
        "--repo",
        &repo,
        "--runtime",
        "agy",
        "--account",
        "acct-broken",
        "--reviews",
        "impl",
        "--task",
        "Check it",
    ]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(err.contains("settings.json"), "{err}");
    assert!(!env.data_dir.join("runs/check").exists());
    assert!(!git_branch_exists(&env.repo_dir, "orq/check"));
}

// ---------------------------------------------------------------------------------------------
// A spawn that does not happen leaves things as they were

/// Every file of a run folder with its content, without `tmp/`.
fn run_folder(dir: &Path) -> std::collections::BTreeMap<PathBuf, String> {
    let mut files = std::collections::BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(dir).unwrap().to_path_buf();
            if name == Path::new("tmp") {
                continue;
            }
            if path.is_dir() {
                files.insert(name, String::new());
                pending.push(path);
            } else {
                files.insert(name, fs::read_to_string(&path).unwrap());
            }
        }
    }
    files
}

#[test]
fn test_a_failed_spawn_on_the_name_of_a_closed_run_puts_its_files_back() {
    let env = SpawnTestEnv::new();
    let claude: &[&str] = &["--runtime", "claude"];
    let agy: &[&str] = &["--runtime", "agy", "--account", "default"];
    let claude_check: &[&str] = &["--runtime", "claude", "--reviews", "impl"];
    let agy_check: &[&str] = &[
        "--runtime",
        "agy",
        "--account",
        "default",
        "--reviews",
        "impl",
    ];
    spawn_child(&env, "impl", claude);
    let repo = env.repo_dir.to_string_lossy().into_owned();
    let cases = [
        ("same", agy, agy, false),
        ("other-role", agy, agy_check, false),
        ("to-claude", agy, claude_check, false),
        ("to-agy", claude, agy_check, false),
        ("no-role-file", claude, agy, true),
    ];
    for (name, before, after, older_run) in cases {
        spawn_child(&env, name, before);
        let closed = env.run(&["close", name]);
        assert!(
            closed.status.success(),
            "{}",
            String::from_utf8_lossy(&closed.stderr)
        );
        git_stdout(
            &env.repo_dir,
            &env.real_home,
            &["branch", "-D", &format!("orq/{name}")],
        );
        let run_dir = env.data_dir.join(format!("runs/{name}"));
        if older_run {
            fs::remove_file(run_dir.join("role.md")).unwrap();
        }
        let was = run_folder(&run_dir);

        fs::write(env.hc_state_dir.join("fail-run"), "1").unwrap();
        let mut args = vec![
            "spawn",
            "--name",
            name,
            "--repo",
            &repo,
            "--task",
            "Another task",
        ];
        args.extend_from_slice(after);
        let out = env.run(&args);
        assert!(!out.status.success(), "{name}");
        assert_eq!(run_folder(&run_dir), was, "{name}");
        fs::remove_file(env.hc_state_dir.join("fail-run")).unwrap();

        // And one that works leaves nothing of the earlier one aside
        spawn_child(&env, name, after);
        let names: Vec<PathBuf> = run_folder(&run_dir).into_keys().collect();
        assert!(
            !names.iter().any(|n| n.to_string_lossy().contains(".bak")),
            "{name}: {names:?}"
        );
    }
}

#[test]
fn test_broken_account_settings_stop_a_verifier_before_anything_is_created() {
    let env = SpawnTestEnv::new();
    add_account(&env, "acct-broken");
    let repo = env.repo_dir.to_string_lossy().into_owned();
    let outside = env._root.path().join("impl-wt");
    spawn_child(
        &env,
        "impl",
        &[
            "--runtime",
            "claude",
            "--worktree-dir",
            outside.to_str().unwrap(),
        ],
    );
    let exclude = env.repo_dir.join(".git/info/exclude");
    let was = fs::read_to_string(&exclude).unwrap_or_default();
    assert!(!env.repo_dir.join(".orq").exists());

    for settings in ["not json", r#"{"permissions":{"deny":"all"}}"#] {
        write_agy_state(
            &env.data_dir.join("agy-accounts/acct-broken"),
            "settings.json",
            settings,
        );
        let out = env.run(&[
            "spawn",
            "--name",
            "check",
            "--repo",
            &repo,
            "--runtime",
            "agy",
            "--account",
            "acct-broken",
            "--reviews",
            "impl",
            "--task",
            "Check it",
        ]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{err}");
        assert!(err.contains("settings.json"), "{err}");
        assert!(!env.repo_dir.join(".orq").exists(), "{settings}");
        assert_eq!(fs::read_to_string(&exclude).unwrap_or_default(), was);
        assert!(!env.data_dir.join("runs/check").exists());
        assert!(!git_branch_exists(&env.repo_dir, "orq/check"));
    }
}

#[test]
fn test_a_relative_data_dir_reaches_the_agents_as_an_absolute_path() {
    let env = SpawnTestEnv::new();
    spawn_child(&env, "impl", &["--runtime", "claude"]);
    let root = fs::canonicalize(env._root.path()).unwrap();
    let data = root.join("data");
    let spawn = |name: &str, runtime: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
            .current_dir(&root)
            .env("HOME", &env.real_home)
            .env("VESAPA_GALAXY_HC_BIN", &env.fake_hc)
            .env("VESAPA_GALAXY_AGY_BIN", &env.fake_agy)
            .env("VESAPA_GALAXY_CLAUDE_BIN", &env.fake_claude)
            .env("FAKE_HC_STATE_DIR", &env.hc_state_dir)
            .env_remove("VESAPA_GALAXY_REAL_HOME")
            .env_remove("HC_TERMINAL_ID")
            .arg("--config-dir")
            .arg(&env.config_dir)
            .args(["--data-dir", "data", "spawn", "--name", name, "--repo"])
            .arg(&env.repo_dir)
            .args([
                "--reviews",
                "impl",
                "--no-auto-trust",
                "--task",
                "Check",
                "--json",
            ])
            .args(runtime)
            .output()
            .unwrap();
        let meta = spawn_json(&out);
        let hc_args = env.read_hc_run_args();
        let sep = hc_args.iter().position(|a| a == "--").unwrap();
        (meta, hc_args[sep + 1..].to_vec())
    };

    let (meta, argv) = spawn("cl", &["--runtime", "claude"]);
    let run_dir = data.join("runs/cl");
    assert_eq!(
        value_after(&argv, "--append-system-prompt-file"),
        run_dir.join("role.md").to_str()
    );
    let settings: Value = serde_json::from_str(value_after(&argv, "--settings").unwrap()).unwrap();
    assert_eq!(
        settings["permissions"]["allow"][0],
        format!("Edit(/{}/**)", run_dir.display())
    );
    assert_eq!(
        meta["report_file"].as_str(),
        run_dir.join("report.md").to_str()
    );
    let prompt = argv.last().unwrap();
    assert!(prompt.contains(&format!("`{}`", run_dir.join("report.md").display())));

    let (_, argv) = spawn("ag", &["--runtime", "agy", "--account", "default"]);
    let run_dir = data.join("runs/ag");
    assert_eq!(value_after(&argv, "--add-dir"), run_dir.to_str());
    let settings: Value = serde_json::from_str(value_after(&argv, "--settings").unwrap()).unwrap();
    let allow = settings["permissions"]["allow"].as_array().unwrap();
    assert!(allow.contains(&Value::from(format!("write_file({})", run_dir.display()))));
}

#[test]
fn test_the_verifier_rules_ask_for_effort_in_proportion_to_the_risk() {
    let env = SpawnTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());
    let rules = fs::read_to_string(env.config_dir.join("roles/verifier.md")).unwrap();
    let lines: Vec<&str> = rules.lines().collect();
    let first = lines
        .iter()
        .position(|l| l.starts_with("- Match the effort to the risk that the task names."))
        .unwrap_or_else(|| panic!("{rules}"));
    assert!(
        lines[first].contains("check what was asked and stop"),
        "{rules}"
    );
    assert!(
        lines[first].contains("try to break it: odd inputs"),
        "{rules}"
    );
    assert!(
        lines[first + 1].starts_with("- If you find something serious,")
            && lines[first + 1].contains("report what you have"),
        "{rules}"
    );
    assert!(!rules.contains("\n- Try to break it"), "{rules}");
}

const HEADING: &str = "## Learnings of this project";

impl SpawnTestEnv {
    fn write_learnings(&self, name: &str, body: &str) -> PathBuf {
        let dir = self.config_dir.join("learnings");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{name}.md"));
        fs::write(&file, body).unwrap();
        file
    }

    /// Spawns a `claude` child and returns its first message and what it said on stderr.
    fn first_message(&self, slug: &str, repo: &Path, extra: &[&str]) -> (String, String) {
        let mut args = vec![
            "spawn",
            "--name",
            slug,
            "--repo",
            repo.to_str().unwrap(),
            "--runtime",
            "claude",
            "--task",
            "Count the ships",
        ];
        args.extend_from_slice(extra);
        let out = self.run(&args);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "spawn {slug} failed: {stderr}");
        let prompt =
            fs::read_to_string(self.data_dir.join("runs").join(slug).join("prompt.md")).unwrap();
        (prompt, stderr)
    }
}

#[test]
fn test_spawn_gives_the_learnings_of_the_project_to_every_role() {
    let env = SpawnTestEnv::new();
    env.write_learnings(
        "demo-repo",
        "# demo-repo\n\n## How to run\n\n## Traps\n\n- [map] Use shot.mjs, the other\n  way hangs. (2026-12-17)\n\n## Decisions of the user\n\n- [ui] Keep it dark. (2026-12-18)\n",
    );

    for (slug, extra) in [
        ("kid", &["--role", "worker"][..]),
        ("checker", &["--reviews", "kid"][..]),
        ("lead", &["--role", "sub-orchestrator"][..]),
    ] {
        let (prompt, _) = env.first_message(slug, &env.repo_dir, extra);
        let task = prompt.find("Count the ships").unwrap();
        let section = prompt
            .find(HEADING)
            .unwrap_or_else(|| panic!("{slug}: no learnings in:\n{prompt}"));
        let environment = prompt.find("## Execution Environment").unwrap();
        assert!(task < section && section < environment, "{prompt}");
        let section = &prompt[section..environment];
        for needle in [
            "learned before",
            "the task wins",
            "false",
            "report",
            "### Traps\n\n- [map] Use shot.mjs, the other\n  way hangs. (2026-12-17)\n",
            "### Decisions of the user\n\n- [ui] Keep it dark. (2026-12-18)\n",
        ] {
            assert!(
                section.contains(needle),
                "{slug}: no {needle:?} in:\n{section}"
            );
        }
        assert!(!section.contains("How to run"), "{section}");
        assert!(!section.contains("**Repo**"), "{section}");
    }
}

#[test]
fn test_spawn_reads_the_learnings_each_time_and_adds_no_section_without_entries() {
    let env = SpawnTestEnv::new();
    let (prompt, _) = env.first_message("none", &env.repo_dir, &[]);
    assert!(!prompt.contains(HEADING), "{prompt}");

    let assert_ok = env.run(&[
        "brain",
        "add-project",
        "demo-repo",
        "--repo",
        env.repo_dir.to_str().unwrap(),
    ]);
    assert!(assert_ok.status.success());
    let (prompt, _) = env.first_message("empty", &env.repo_dir, &[]);
    assert!(!prompt.contains(HEADING), "{prompt}");

    env.write_learnings("demo-repo", "## Traps\n\n- [a] First lesson.\n");
    let (prompt, _) = env.first_message("first", &env.repo_dir, &[]);
    assert!(prompt.contains("- [a] First lesson."), "{prompt}");

    env.write_learnings("demo-repo", "## Traps\n\n- [b] Second lesson.\n");
    let (prompt, _) = env.first_message("second", &env.repo_dir, &[]);
    assert!(prompt.contains("- [b] Second lesson."), "{prompt}");
    assert!(!prompt.contains("First lesson"), "{prompt}");
}

#[test]
fn test_spawn_does_not_mix_two_repositories_of_the_same_folder_name() {
    let env = SpawnTestEnv::new();
    let other = env._root.path().join("elsewhere/demo-repo");
    fs::create_dir_all(&other).unwrap();
    init_git_repo(&other, &env.real_home);
    // Named as the folder, but it says it belongs to `other`
    env.write_learnings(
        "demo-repo",
        &format!(
            "- **Repo**: `{}`\n\n## Traps\n\n- [o] Of the other one.\n",
            other.display()
        ),
    );

    let (prompt, _) = env.first_message("mine", &env.repo_dir, &[]);
    assert!(!prompt.contains(HEADING), "{prompt}");
    let (prompt, _) = env.first_message("theirs", &other, &[]);
    assert!(prompt.contains("- [o] Of the other one."), "{prompt}");

    // A file of any name belongs to the repository whose path it names
    env.write_learnings(
        "demo-mine",
        &format!(
            "- **Repo**: `{}`\n\n## Traps\n\n- [m] Of my own.\n",
            env.repo_dir.display()
        ),
    );
    let (prompt, _) = env.first_message("mine-two", &env.repo_dir, &[]);
    assert!(prompt.contains("- [m] Of my own."), "{prompt}");
    assert!(!prompt.contains("Of the other one"), "{prompt}");
}

#[test]
fn test_spawn_gives_all_of_an_oversized_file_and_warns() {
    let env = SpawnTestEnv::new();
    let body = format!(
        "## Traps\n\n- [big] {}\n- [end] The last one.\n",
        "x".repeat(8192)
    );
    let file = env.write_learnings("demo-repo", &body);

    let (prompt, stderr) = env.first_message("big", &env.repo_dir, &[]);
    assert!(prompt.contains("- [end] The last one."));
    assert!(prompt.contains(&"x".repeat(8192)));
    let warning = stderr
        .lines()
        .find(|l| l.contains(file.to_str().unwrap()))
        .unwrap_or_else(|| panic!("no warning: {stderr}"));
    assert!(warning.contains(&body.len().to_string()), "{warning}");
    assert!(warning.contains("cut"), "{warning}");

    env.write_learnings("demo-repo", "## Traps\n\n- [small] Short.\n");
    let (_, stderr) = env.first_message("small", &env.repo_dir, &[]);
    assert!(!stderr.contains(file.to_str().unwrap()), "{stderr}");
}

#[test]
fn test_spawn_refuses_linked_learnings_and_leaves_nothing() {
    let env = SpawnTestEnv::new();
    let outside = env._root.path().join("outside.md");
    fs::write(&outside, "## Traps\n\n- [x] Secret.\n").unwrap();
    let dir = env.config_dir.join("learnings");
    fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(&outside, dir.join("demo-repo.md")).unwrap();

    let out = env.run(&[
        "spawn",
        "--name",
        "linked",
        "--repo",
        env.repo_dir.to_str().unwrap(),
        "--runtime",
        "claude",
        "--task",
        "Count the ships",
    ]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("symlink"), "{stderr}");
    assert!(!env.data_dir.join("runs/linked").exists());
    assert!(!env.repo_dir.join(".orq/linked").exists());
}

#[test]
fn test_spawn_says_the_old_projects_folder_is_not_read() {
    let env = SpawnTestEnv::new();
    let projects = env.config_dir.join("projects");
    fs::create_dir_all(&projects).unwrap();
    fs::write(projects.join("demo-repo.md"), "- [old] Old notes.\n").unwrap();
    let (prompt, stderr) = env.first_message("kid", &env.repo_dir, &[]);
    assert!(!prompt.contains("Old notes"));
    assert_eq!(
        stderr
            .lines()
            .filter(|l| l.contains(projects.to_str().unwrap()) && l.contains("not read"))
            .count(),
        1,
        "{stderr}"
    );
}

// ---------------------------------------------------------------------------------------------
// Designs: the designer, and the one who builds what was chosen

const ARTBOARDS: &str = r#"[
{"file":"01-compact.html","title":"Compact","width":800,"height":600,"tradeoff":"dense but small"},
{"file":"02-roomy.html","title":"Roomy","width":1024,"height":768,"tradeoff":"clear but long"}
]"#;

/// Runs a command that has to work, and returns what it printed.
fn ok(env: &SpawnTestEnv, args: &[&str]) -> String {
    let out = env.run(args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn design_json(env: &SpawnTestEnv, id: &str) -> Value {
    let shown: Value = serde_json::from_str(&ok(env, &["design", "show", id, "--json"])).unwrap();
    shown["design"].clone()
}

/// A design of the demo project with its two published proposals.
fn published_design(env: &SpawnTestEnv, id: &str) {
    ok(
        env,
        &[
            "design",
            "new",
            id,
            "--project",
            "demo-repo",
            "--brief",
            "A login screen for Acme",
        ],
    );
    let dir = env._root.path().join(format!("work-{id}"));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("artboards.json"), ARTBOARDS).unwrap();
    for (file, body) in [("01-compact.html", "compact"), ("02-roomy.html", "roomy")] {
        fs::write(dir.join(file), format!("<p>{body}</p>")).unwrap();
    }
    ok(env, &["design", "publish", id, dir.to_str().unwrap()]);
}

fn prompt_of(env: &SpawnTestEnv, name: &str) -> String {
    fs::read_to_string(env.data_dir.join(format!("runs/{name}/prompt.md"))).unwrap()
}

#[test]
fn test_design_alone_means_designer_and_the_first_message_has_what_it_needs() {
    let env = SpawnTestEnv::new();
    published_design(&env, "login-new");
    let paths = Paths::resolve(
        Some(env.config_dir.clone()),
        Some(env.data_dir.clone()),
        Some(env.real_home.clone()),
    )
    .unwrap();
    let ask = |file: Option<&str>, text: &str, point: Option<FeedbackPoint>| {
        let action = UserAction::Change {
            file: file.map(str::to_string),
            text: text.to_string(),
            point,
        };
        user_action(&paths, "login-new", &action, Duration::from_secs(5)).unwrap();
    };
    // Answered by the new version that is published next; the ones after it are not
    ask(Some("01-compact.html"), "OLD_AND_DONE", None);
    ok(&env, &["design", "change", "login-new", "01-compact.html"]);
    let dir = env._root.path().join("work-login-new");
    fs::write(dir.join("01-compact.html"), "<p>compact, again</p>").unwrap();
    ok(
        &env,
        &["design", "publish", "login-new", dir.to_str().unwrap()],
    );
    let point = FeedbackPoint { x: 12.5, y: 40.0 };
    ask(
        Some("02-roomy.html"),
        "Bigger button\nand in green",
        Some(point),
    );
    ask(None, "Use the brand font", None);
    ok(&env, &["design", "choose", "login-new", "02-roomy.html"]);
    // A configured role does not win over `--design`
    fs::create_dir_all(&env.config_dir).unwrap();
    fs::write(
        env.config_dir.join("config.toml"),
        "[defaults]\nrole = \"sub-orchestrator\"\n",
    )
    .unwrap();

    let (meta, argv) = spawn_child(
        &env,
        "login-designer",
        &["--runtime", "claude", "--design", "login-new"],
    );
    assert_eq!(meta["role"], "designer");
    assert_eq!(design_json(&env, "login-new")["designer"], "login-designer");
    assert!(!argv.is_empty());
    assert!(
        env.read_hc_run_args()
            .contains(&"role=designer".to_string())
    );

    let tmp = env.data_dir.join("runs/login-designer/tmp");
    assert_eq!(
        fs::read_to_string(tmp.join("v1/02-roomy.html")).unwrap(),
        "<p>roomy</p>"
    );
    assert!(tmp.join("v1/artboards.json").is_file());

    let prompt = prompt_of(&env, "login-designer");
    let t = tmp.display();
    for needle in [
        "Do the small thing".to_string(),
        "`login-new`".to_string(),
        "A login screen for Acme".to_string(),
        format!("`vesapa-galaxy design publish login-new {t}/v1`"),
        format!("`vesapa-galaxy design checkout login-new {t}/v2`"),
        format!("`vesapa-galaxy design capture login-new {t}/v1 NN-name.html`"),
        "02-roomy.html".to_string(),
        "12.5".to_string(),
        "40.0".to_string(),
        "Bigger button".to_string(),
        "and in green".to_string(),
        "Use the brand font".to_string(),
    ] {
        assert!(prompt.contains(&needle), "{needle}:\n{prompt}");
    }
    assert!(!prompt.contains("OLD_AND_DONE"), "{prompt}");
    let rules = fs::read_to_string(env.data_dir.join("runs/login-designer/role.md")).unwrap();
    assert!(rules.contains("You are a **designer**"), "{rules}");
    assert!(ok(&env, &["brain", "init"]).contains("designer.md"));
    assert_eq!(
        fs::read_to_string(env.config_dir.join("roles/designer.md")).unwrap(),
        rules
    );
    assert!(ok(&env, &["brain", "status"]).contains("roles/designer.md"));
}

#[test]
fn test_design_refusals_say_what_to_write_and_change_nothing() {
    let env = SpawnTestEnv::new();
    published_design(&env, "login-new");
    published_design(&env, "finished");
    ok(&env, &["design", "done", "finished"]);
    ok(
        &env,
        &[
            "design",
            "new",
            "elsewhere",
            "--project",
            "atlas-api",
            "--brief",
            "Another project",
        ],
    );
    spawn_child(&env, "impl", &["--runtime", "claude"]);
    fs::write(
        env.hc_state_dir.join("get-t50.json"),
        r#"{"address":"t50","name":"lead","parent":null,"state":"live","status":null,"labels":{"galaxy":"1","slug":"lead","role":"sub-orchestrator"}}"#,
    )
    .unwrap();
    let repo = env.repo_dir.to_string_lossy().into_owned();

    let refused = |extra: &[&str], envs: &[(&str, &str)]| {
        let mut args = vec![
            "spawn",
            "--name",
            "no",
            "--repo",
            &repo,
            "--runtime",
            "claude",
            "--task",
            "Should fail",
        ];
        args.extend_from_slice(extra);
        let out = env.run_with_env(&args, envs);
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "{extra:?}");
        assert!(!env.data_dir.join("runs/no").exists(), "{extra:?}");
        assert!(!git_branch_exists(&env.repo_dir, "orq/no"), "{extra:?}");
        assert_eq!(
            design_json(&env, "login-new")["designer"],
            Value::Null,
            "{extra:?}"
        );
        err
    };
    let cases: &[(&[&str], &str)] = &[
        (&["--role", "designer"], "--design <id>"),
        (
            &["--design", "login-new", "--role", "worker"],
            "drop `--role worker`",
        ),
        (
            &["--design", "login-new", "--reviews", "impl"],
            "drop `--reviews impl`",
        ),
        (
            &["--design", "login-new", "--builds", "login-new"],
            "drop `--builds login-new`",
        ),
        (&["--design", "nowhere"], "vesapa-galaxy design new nowhere"),
        (
            &["--design", "finished"],
            "vesapa-galaxy design open finished",
        ),
        (&["--design", "elsewhere"], "atlas-api"),
        (&["--design", "login-new", "--on", "box"], "drop `--on box`"),
    ];
    for (extra, needle) in cases {
        let err = refused(extra, &[]);
        assert!(err.contains(needle), "{extra:?}: {err}");
    }
    let err = refused(&["--design", "login-new"], &[("HC_TERMINAL_ID", "t50")]);
    assert!(err.contains("only Central or the user"), "{err}");

    fs::create_dir_all(&env.config_dir).unwrap();
    fs::write(
        env.config_dir.join("config.toml"),
        "[defaults]\nrole = \"designer\"\n",
    )
    .unwrap();
    let err = refused(&[], &[]);
    assert!(
        err.contains("--design <id>") && err.contains("config.toml"),
        "{err}"
    );
}

#[test]
fn test_a_designer_that_does_not_start_leaves_the_design_as_it_was() {
    let env = SpawnTestEnv::new();
    published_design(&env, "login-new");
    ok(&env, &["design", "assign", "login-new", "earlier"]);
    ended_terminal(&env, "earlier");
    let was = design_json(&env, "login-new");
    fs::write(env.hc_state_dir.join("fail-run"), "1").unwrap();
    let repo = env.repo_dir.to_string_lossy().into_owned();
    let out = env.run(&[
        "spawn",
        "--name",
        "no",
        "--repo",
        &repo,
        "--runtime",
        "claude",
        "--task",
        "x",
        "--design",
        "login-new",
    ]);
    assert!(!out.status.success());
    assert!(!env.data_dir.join("runs/no").exists());
    assert!(!git_branch_exists(&env.repo_dir, "orq/no"));
    assert_eq!(design_json(&env, "login-new"), was);
    // It did reach the launch: assigned there, then undone
    assert!(env.hc_state_dir.join("run-args").exists());
}

#[test]
fn test_a_claude_designer_edits_no_code_and_runs_only_its_design_commands_unasked() {
    let env = SpawnTestEnv::new();
    published_design(&env, "login-new");
    let (meta, argv) = spawn_child(
        &env,
        "des",
        &["--runtime", "claude", "--design", "login-new"],
    );
    let settings: Value = serde_json::from_str(value_after(&argv, "--settings").unwrap()).unwrap();
    let list = |kind: &str| -> Vec<String> {
        settings["permissions"][kind]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };
    let (allow, deny) = (list("allow"), list("deny"));
    let run_dir = env.data_dir.join("runs/des");
    let main = fs::canonicalize(&env.repo_dir).unwrap();
    assert!(allow.contains(&format!("Edit(/{}/**)", run_dir.display())));
    assert!(
        deny.contains(&format!("Edit(/{}/**)", main.display())),
        "{deny:?}"
    );
    assert!(deny.contains(&"Bash(git commit:*)".to_string()), "{deny:?}");
    assert!(
        meta["worktree"]
            .as_str()
            .unwrap()
            .starts_with(main.to_str().unwrap())
    );

    let commands: Vec<&String> = allow.iter().filter(|r| r.starts_with("Bash(")).collect();
    // A wildcard would also take `--hc-bin <program>`: only `capture` has one, for the name of the
    // file, and it refuses every option
    assert!(
        commands
            .iter()
            .all(|r| !r.contains('*') || r.starts_with("Bash(vesapa-galaxy design capture ")),
        "{commands:?}"
    );
    let t = run_dir.join("tmp");
    let t = t.display();
    for rule in [
        "Bash(vesapa-galaxy design show login-new)".to_string(),
        format!("Bash(vesapa-galaxy design publish login-new {t}/v1)"),
        format!("Bash(vesapa-galaxy design checkout login-new {t}/v2)"),
        format!("Bash(vesapa-galaxy design publish login-new {t}/v2)"),
        format!("Bash(vesapa-galaxy design capture login-new {t}/v2 *)"),
    ] {
        assert!(allow.contains(&rule), "{rule}: {commands:?}");
    }
    assert!(
        !commands.iter().any(|r| r.contains("chromium")),
        "{commands:?}"
    );
}

#[test]
fn test_an_agy_designer_has_its_agent_its_limits_and_exact_rules() {
    let env = SpawnTestEnv::new();
    published_design(&env, "login-new");
    let (_, argv) = spawn_child(
        &env,
        "des",
        &[
            "--runtime",
            "agy",
            "--account",
            "default",
            "--design",
            "login-new",
        ],
    );
    assert_eq!(
        value_after(&argv, "--agent"),
        Some("vesapa-galaxy-designer")
    );
    let run_dir = env.data_dir.join("runs/des");
    let agent =
        fs::read_to_string(run_dir.join(".agents/agents/vesapa-galaxy-designer.md")).unwrap();
    assert!(
        agent.contains("read_file") && !agent.contains("invoke_subagent"),
        "{agent}"
    );
    let settings: Value = serde_json::from_str(value_after(&argv, "--settings").unwrap()).unwrap();
    let permissions = &settings["permissions"];
    let allow = permissions["allow"].as_array().unwrap();
    let deny = permissions["deny"].as_array().unwrap();
    let main = fs::canonicalize(&env.repo_dir).unwrap();
    assert!(allow.contains(&Value::from(format!("write_file({})", run_dir.display()))));
    assert!(deny.contains(&Value::from(format!("write_file({})", main.display()))));
    for start in [
        "command(regex:^vesapa-galaxy design (checkout|publish) login-new ",
        "command(regex:^vesapa-galaxy design show login-new",
        "command(regex:^vesapa-galaxy design capture login-new ",
    ] {
        assert!(
            allow.iter().any(|r| {
                let r = r.as_str().unwrap();
                r.starts_with(start) && r.ends_with("$)")
            }),
            "{start}: {allow:?}"
        );
    }
}

#[test]
fn test_builds_copies_the_chosen_proposal_for_the_builder_and_for_its_verifier() {
    let env = SpawnTestEnv::new();
    published_design(&env, "login-new");
    ok(&env, &["design", "choose", "login-new", "02-roomy.html"]);
    // The normal order: the user ends the design, and then it is built
    ok(&env, &["design", "done", "login-new"]);
    let claude = ["--runtime", "claude", "--builds", "login-new"];
    for (name, role) in [("build", "worker"), ("lead", "sub-orchestrator")] {
        let mut args = claude.to_vec();
        args.extend(["--role", role]);
        let (meta, argv) = spawn_child(&env, name, &args);
        assert_eq!(meta["role"], role);
        let copy = env.data_dir.join(format!("runs/{name}/design.html"));
        assert_eq!(fs::read_to_string(&copy).unwrap(), "<p>roomy</p>");
        assert_eq!(
            fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let prompt = prompt_of(&env, name);
        for needle in [copy.to_str().unwrap(), "1024x768", "has to match it"] {
            assert!(prompt.contains(needle), "{needle}:\n{prompt}");
        }
        let settings: Value =
            serde_json::from_str(value_after(&argv, "--settings").unwrap()).unwrap();
        assert_eq!(
            settings["permissions"],
            serde_json::json!({"allow": [format!("Read(/{})", copy.display())]})
        );
    }

    // The design moves on: the verifier gets what the run was given
    ok(&env, &["design", "open", "login-new"]);
    ok(&env, &["design", "change", "login-new", "02-roomy.html"]);
    let dir = env._root.path().join("work-login-new");
    fs::write(dir.join("02-roomy.html"), "<p>later</p>").unwrap();
    ok(
        &env,
        &["design", "publish", "login-new", dir.to_str().unwrap()],
    );

    spawn_child(
        &env,
        "check",
        &["--runtime", "claude", "--reviews", "build"],
    );
    let copy = env.data_dir.join("runs/check/design.html");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "<p>roomy</p>");
    let prompt = prompt_of(&env, "check");
    for needle in [
        copy.to_str().unwrap(),
        "1024x768",
        "compare a capture of the real thing",
    ] {
        assert!(prompt.contains(needle), "{needle}:\n{prompt}");
    }

    // The name of a closed builder, used again without a design, keeps nothing of it
    ok(&env, &["close", "build"]);
    git_stdout(
        &env.repo_dir,
        &env.real_home,
        &["branch", "-D", "orq/build"],
    );
    spawn_child(&env, "build", &["--runtime", "claude"]);
    assert!(!env.data_dir.join("runs/build/design.html").exists());
    assert!(!env.data_dir.join("runs/build/design.json").exists());
}

#[test]
fn test_builds_refusals_say_what_to_write_and_change_nothing() {
    let env = SpawnTestEnv::new();
    published_design(&env, "login-new");
    published_design(&env, "finished");
    ok(&env, &["design", "choose", "finished", "01-compact.html"]);
    ok(&env, &["design", "done", "finished"]);
    published_design(&env, "ended-unchosen");
    ok(&env, &["design", "done", "ended-unchosen"]);
    spawn_child(&env, "impl", &["--runtime", "claude"]);
    let repo = env.repo_dir.to_string_lossy().into_owned();
    let cases: &[(&[&str], &str)] = &[
        (
            &["--builds", "login-new"],
            "vesapa-galaxy design choose login-new",
        ),
        (&["--builds", "nowhere"], "vesapa-galaxy design new nowhere"),
        (
            &["--builds", "ended-unchosen"],
            "vesapa-galaxy design open ended-unchosen",
        ),
        (
            &["--builds", "login-new", "--reviews", "impl"],
            "drop `--builds login-new`",
        ),
        (
            &["--builds", "login-new", "--role", "verifier"],
            "--reviews <run>",
        ),
        (&["--builds", "finished", "--on", "box"], "drop `--on box`"),
    ];
    for (extra, needle) in cases {
        let mut args = vec![
            "spawn",
            "--name",
            "no",
            "--repo",
            &repo,
            "--runtime",
            "claude",
            "--task",
            "Should fail",
        ];
        args.extend_from_slice(extra);
        let out = env.run(&args);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{extra:?}");
        assert!(err.contains(needle), "{extra:?}: {err}");
        assert!(!env.data_dir.join("runs/no").exists(), "{extra:?}");
        assert!(!git_branch_exists(&env.repo_dir, "orq/no"), "{extra:?}");
    }
}

/// The terminal of the run `name` has ended.
fn ended_terminal(env: &SpawnTestEnv, name: &str) {
    fs::write(
        env.hc_state_dir.join(format!("get-{name}.json")),
        format!(
            r#"{{"address":"t60","name":"{name}","parent":null,"state":"finished","status":null,"labels":{{"galaxy":"1"}}}}"#
        ),
    )
    .unwrap();
}

#[test]
fn test_a_design_has_one_live_designer_and_close_leaves_it_without_one() {
    let env = SpawnTestEnv::new();
    published_design(&env, "login-new");
    let designer = ["--runtime", "claude", "--design", "login-new"];
    spawn_child(&env, "first", &designer);

    let repo = env.repo_dir.to_string_lossy().into_owned();
    let out = env.run(&[
        "spawn",
        "--name",
        "second",
        "--repo",
        &repo,
        "--runtime",
        "claude",
        "--task",
        "x",
        "--design",
        "login-new",
    ]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    for needle in ["vesapa-galaxy close first", "vesapa-galaxy send first"] {
        assert!(err.contains(needle), "{needle}: {err}");
    }
    assert!(!env.data_dir.join("runs/second").exists());
    assert!(!git_branch_exists(&env.repo_dir, "orq/second"));
    assert_eq!(design_json(&env, "login-new")["designer"], "first");

    // Its terminal ended: another may take over, without closing it first
    ended_terminal(&env, "first");
    spawn_child(&env, "second", &designer);
    assert_eq!(design_json(&env, "login-new")["designer"], "second");

    // Closing one that is not the designer any more changes nothing
    ok(&env, &["close", "first"]);
    assert_eq!(design_json(&env, "login-new")["designer"], "second");
    ok(&env, &["close", "second"]);
    assert_eq!(design_json(&env, "login-new")["designer"], Value::Null);
}

#[test]
fn test_builds_checks_the_project_of_the_design_as_design_does() {
    let env = SpawnTestEnv::new();
    published_design(&env, "login-new");
    ok(&env, &["design", "choose", "login-new", "01-compact.html"]);
    let other = env._root.path().join("other-repo");
    fs::create_dir_all(&other).unwrap();
    init_git_repo(&other, &env.real_home);
    let repo = other.to_string_lossy().into_owned();
    let out = env.run(&[
        "spawn",
        "--name",
        "no",
        "--repo",
        &repo,
        "--runtime",
        "claude",
        "--task",
        "x",
        "--builds",
        "login-new",
    ]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(
        err.contains("of project 'demo-repo'") && err.contains("--repo"),
        "{err}"
    );
    assert!(!env.data_dir.join("runs/no").exists());
    assert!(!git_branch_exists(&other, "orq/no"));
}
