use serde_json::Value;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

struct BrainCentralTestEnv {
    _root: TempDir,
    real_home: PathBuf,
    config_dir: PathBuf,
    data_dir: PathBuf,
    capture_dir: PathBuf,
    fake_claude: PathBuf,
    fake_herdr_app: PathBuf,
}

impl BrainCentralTestEnv {
    fn new() -> Self {
        let root = TempDir::new().expect("create tempdir");
        let real_home = root.path().join("real-home");
        let config_dir = root.path().join("config");
        let data_dir = root.path().join("data");
        let capture_dir = root.path().join("capture");

        fs::create_dir_all(&real_home).unwrap();
        fs::create_dir_all(&capture_dir).unwrap();

        let fake_claude = write_executable(&root.path().join("fake-claude"), FAKE_CLAUDE_SCRIPT);
        let fake_herdr_app =
            write_executable(&root.path().join("fake-herdr-app"), FAKE_HERDR_APP_SCRIPT);

        Self {
            _root: root,
            real_home,
            config_dir,
            data_dir,
            capture_dir,
            fake_claude,
            fake_herdr_app,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with_env(args, &[])
    }

    fn run_with_env(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
        cmd.env("HOME", &self.real_home)
            .env("VESAPA_GALAXY_CLAUDE_BIN", &self.fake_claude)
            .env("VESAPA_GALAXY_HERDR_APP_BIN", &self.fake_herdr_app)
            .env("FAKE_CAPTURE_DIR", &self.capture_dir)
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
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

    fn read_captured_args(&self, prefix: &str) -> Vec<String> {
        let dir = self.capture_dir.join(prefix);
        let mut entries: Vec<_> = fs::read_dir(&dir)
            .expect("read captured args dir")
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        entries
            .into_iter()
            .map(|p| fs::read_to_string(p).unwrap())
            .collect()
    }
}

fn write_executable(path: &Path, content: &str) -> PathBuf {
    fs::write(path, content).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
    path.to_path_buf()
}

const FAKE_CLAUDE_SCRIPT: &str = r#"#!/usr/bin/env sh
set -eu
DIR="${FAKE_CAPTURE_DIR}/claude-args"
mkdir -p "$DIR"
pwd > "${FAKE_CAPTURE_DIR}/claude-cwd.txt"
i=0
for arg in "$@"; do
  i=$((i + 1))
  printf '%s' "$arg" > "$DIR/$(printf '%03d' "$i").arg"
done
if [ -n "${FAKE_CLAUDE_EXIT_CODE:-}" ]; then
  exit "$FAKE_CLAUDE_EXIT_CODE"
fi
printf 'fake-claude-ok\n'
"#;

const FAKE_HERDR_APP_SCRIPT: &str = r#"#!/usr/bin/env sh
set -eu
DIR="${FAKE_CAPTURE_DIR}/herdr-args"
mkdir -p "$DIR"
i=0
for arg in "$@"; do
  i=$((i + 1))
  printf '%s' "$arg" > "$DIR/$(printf '%03d' "$i").arg"
done
if [ -n "${FAKE_HERDR_FAIL_STDERR:-}" ]; then
  printf '%s\n' "$FAKE_HERDR_FAIL_STDERR" >&2
  exit 1
fi
printf '{"ok":true,"tab":"tab-1"}\n'
"#;

#[test]
fn test_brain_init_creates_expected_files_and_is_idempotent_without_force() {
    let env = BrainCentralTestEnv::new();

    let first = env.run(&["brain", "init", "--json"]);
    assert!(
        first.status.success(),
        "brain init failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_json: Value = serde_json::from_slice(&first.stdout).expect("parse init json");
    assert_eq!(
        first_json["config_dir"].as_str().unwrap(),
        env.config_dir.to_str().unwrap()
    );
    assert_eq!(first_json["created"].as_array().unwrap().len(), 4);
    assert_eq!(first_json["skipped"].as_array().unwrap().len(), 0);

    // Check 0700 directory permissions on config_dir, projects/, templates/
    for dir in [
        env.config_dir.clone(),
        env.config_dir.join("projects"),
        env.config_dir.join("templates"),
    ] {
        assert!(dir.is_dir(), "expected dir {}", dir.display());
        let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "expected 0700 on {}", dir.display());
    }

    // Check created files & content highlights
    let config_toml = fs::read_to_string(env.config_dir.join("config.toml")).unwrap();
    assert!(config_toml.contains("[central]"));
    assert!(config_toml.contains("[defaults]"));

    let orchestrator = fs::read_to_string(env.config_dir.join("ORCHESTRATOR.md")).unwrap();
    for needle in [
        "vesapa-galaxy spawn",
        "hc wait --children",
        "vesapa-galaxy close",
        "terminal.peek",
        "learnings.md",
        "/compact",
    ] {
        assert!(
            orchestrator.contains(needle),
            "ORCHESTRATOR.md missing '{needle}'"
        );
    }

    let worker_tpl = fs::read_to_string(env.config_dir.join("templates/worker.md")).unwrap();
    assert!(worker_tpl.contains("worker"));
    let sub_tpl = fs::read_to_string(env.config_dir.join("templates/sub-orchestrator.md")).unwrap();
    assert!(sub_tpl.contains("sub-orchestrator"));

    // Customize ORCHESTRATOR.md and re-run without --force -> idempotent skip
    fs::write(env.config_dir.join("ORCHESTRATOR.md"), "# Custom Manual\n").unwrap();

    let second = env.run(&["brain", "init", "--json"]);
    assert!(
        second.status.success(),
        "second brain init failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let second_json: Value = serde_json::from_slice(&second.stdout).expect("parse second json");
    assert_eq!(second_json["created"].as_array().unwrap().len(), 0);
    assert_eq!(second_json["skipped"].as_array().unwrap().len(), 4);
    assert_eq!(
        fs::read_to_string(env.config_dir.join("ORCHESTRATOR.md")).unwrap(),
        "# Custom Manual\n"
    );
}

#[test]
fn test_brain_init_force_overwrites_and_refuses_symlinks() {
    let env = BrainCentralTestEnv::new();

    let init = env.run(&["brain", "init"]);
    assert!(
        init.status.success(),
        "initial brain init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    let orchestrator_path = env.config_dir.join("ORCHESTRATOR.md");
    fs::write(&orchestrator_path, "# Modified\n").unwrap();

    // --force overwrites existing files
    let forced = env.run(&["brain", "init", "--force", "--json"]);
    assert!(
        forced.status.success(),
        "forced brain init failed: {}",
        String::from_utf8_lossy(&forced.stderr)
    );
    let forced_json: Value = serde_json::from_slice(&forced.stdout).unwrap();
    assert_eq!(forced_json["created"].as_array().unwrap().len(), 4);
    assert_eq!(forced_json["skipped"].as_array().unwrap().len(), 0);
    assert!(
        fs::read_to_string(&orchestrator_path)
            .unwrap()
            .contains("vesapa-galaxy spawn")
    );

    // Replace ORCHESTRATOR.md with a symlink -> brain init --force must refuse without touching target
    let external_target = env._root.path().join("outside.txt");
    fs::write(&external_target, "DO NOT OVERWRITE\n").unwrap();
    fs::remove_file(&orchestrator_path).unwrap();
    symlink(&external_target, &orchestrator_path).unwrap();

    let sym_file = env.run(&["brain", "init", "--force"]);
    assert!(
        !sym_file.status.success(),
        "brain init --force must fail on symlinked target file"
    );
    let stderr = String::from_utf8_lossy(&sym_file.stderr);
    assert!(
        stderr.contains("symlink"),
        "expected symlink error, got: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(&external_target).unwrap(),
        "DO NOT OVERWRITE\n"
    );

    // Symlinked projects/ directory must also be refused
    fs::remove_file(&orchestrator_path).unwrap();
    let projects_dir = env.config_dir.join("projects");
    fs::remove_dir_all(&projects_dir).unwrap();
    let external_dir = env._root.path().join("outside-dir");
    fs::create_dir_all(&external_dir).unwrap();
    symlink(&external_dir, &projects_dir).unwrap();

    let sym_dir = env.run(&["brain", "init"]);
    assert!(
        !sym_dir.status.success(),
        "brain init must fail on symlinked projects/"
    );
    assert!(
        String::from_utf8_lossy(&sym_dir.stderr).contains("symlink"),
        "expected symlink error for projects/"
    );
}

#[test]
fn test_brain_add_project_and_status_counts_tokens_learnings_and_open_items() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());

    let repo_hint = env._root.path().join("my-repo");
    let add = env.run(&[
        "brain",
        "add-project",
        "galaxy-app",
        "--repo",
        repo_hint.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        add.status.success(),
        "brain add-project failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let add_json: Value = serde_json::from_slice(&add.stdout).unwrap();
    assert_eq!(add_json["created"].as_array().unwrap().len(), 3);
    assert_eq!(add_json["skipped"].as_array().unwrap().len(), 0);

    let main_md = env.config_dir.join("projects/galaxy-app.md");
    let learnings_md = env.config_dir.join("projects/galaxy-app.learnings.md");
    let open_md = env.config_dir.join("projects/galaxy-app.open.md");
    assert!(
        fs::read_to_string(&main_md)
            .unwrap()
            .contains(repo_hint.to_str().unwrap())
    );

    // Populate deterministic content to verify exact counts
    fs::write(&main_md, "123456789").unwrap(); // 9 chars -> (9 + 3) / 4 = 3 est tokens
    fs::write(
        &learnings_md,
        "# Learnings\n\n## 2026-01-01 — fix-a (agy/worker)\n\nNote A\n\n## 2026-01-02 — fix-b (claude/worker)\n\nNote B\n",
    )
    .unwrap();
    fs::write(
        &open_md,
        "# Open items\n\n- [auth] Fix token refresh\n- [cli] Add zsh completions\n  - nested note (not top-level `- `)\n- [docs] Update architecture\n",
    )
    .unwrap();

    // Add a dotfile and a symlink inside projects/ that status must ignore
    fs::write(env.config_dir.join("projects/.hidden.md"), "hidden").unwrap();
    let external = env._root.path().join("ext.md");
    fs::write(&external, "external").unwrap();
    symlink(&external, env.config_dir.join("projects/linked.md")).unwrap();

    let status = env.run(&["brain", "status", "--json"]);
    assert!(
        status.status.success(),
        "brain status failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let status_json: Value = serde_json::from_slice(&status.stdout).unwrap();

    let projects = status_json["projects"].as_array().unwrap();
    assert_eq!(
        projects.len(),
        1,
        "dotfile and symlink must be ignored: {projects:?}"
    );
    let p = &projects[0];
    assert_eq!(p["name"], "galaxy-app");
    assert_eq!(p["has_main_md"], true);
    assert_eq!(p["main_bytes"], 9);
    assert_eq!(p["main_est_tokens"], 3);
    assert_eq!(p["learnings_entries"], 2);
    assert!(p["learnings_bytes"].as_u64().unwrap() > 0);
    assert_eq!(p["open_items"], 3);
    assert!(p["open_bytes"].as_u64().unwrap() > 0);

    let orch_content = fs::read_to_string(env.config_dir.join("ORCHESTRATOR.md")).unwrap();
    let expected_orch_tokens = orch_content.chars().count().div_ceil(4);
    assert_eq!(
        status_json["total_est_tokens"].as_u64().unwrap() as usize,
        expected_orch_tokens + 3
    );

    // Human output also succeeds and displays the project name
    let human = env.run(&["brain", "status"]);
    assert!(human.status.success());
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(human_stdout.contains("galaxy-app"));
}

#[test]
fn test_central_requires_init_unless_init_flag_is_passed() {
    let env = BrainCentralTestEnv::new();

    // Without init, central must fail naming ORCHESTRATOR.md and suggesting brain init / --init
    let fail = env.run(&["central", "--dry-run"]);
    assert!(
        !fail.status.success(),
        "central must fail before brain init"
    );
    let stderr = String::from_utf8_lossy(&fail.stderr);
    assert!(
        stderr.contains("ORCHESTRATOR.md"),
        "expected error to name ORCHESTRATOR.md, got: {stderr}"
    );
    assert!(
        stderr.contains("brain init"),
        "expected error to suggest `brain init`, got: {stderr}"
    );

    // With --init, central initializes the brain automatically and succeeds
    let ok = env.run(&["central", "--init", "--dry-run", "--json"]);
    assert!(
        ok.status.success(),
        "central --init --dry-run failed: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(env.config_dir.join("ORCHESTRATOR.md").is_file());
}

#[test]
fn test_central_dry_run_renders_claude_argv_with_brain_index_and_config_overrides() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());
    assert!(
        env.run(&["brain", "add-project", "core-api"])
            .status
            .success()
    );
    fs::write(
        env.config_dir.join("projects/core-api.learnings.md"),
        "# Learnings\n\n## 2026-01-01 — s1 (agy/worker)\n\nAlways run migrations.\n",
    )
    .unwrap();

    // Write custom config.toml defaults
    fs::write(
        env.config_dir.join("config.toml"),
        r#"
[central]
model = "opus"
effort = "medium"
autocompact = "auto"
name = "MissionControl"
"#,
    )
    .unwrap();

    // Override model and add resume via CLI flags
    let out = env.run(&[
        "central",
        "--dry-run",
        "--json",
        "--model",
        "sonnet",
        "--resume",
        "sess-42",
    ]);
    assert!(
        out.status.success(),
        "central --dry-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let plan: Value = serde_json::from_slice(&out.stdout).expect("parse dry-run json");
    assert_eq!(plan["mode"], "herdr-app");
    assert_eq!(plan["cwd"], env.config_dir.to_str().unwrap());

    let argv: Vec<String> = plan["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();

    assert_eq!(argv[0], env.fake_claude.to_str().unwrap());
    assert!(argv.windows(2).any(|w| w == ["--model", "sonnet"]));
    assert!(argv.windows(2).any(|w| w == ["--name", "MissionControl"]));
    assert!(argv.windows(2).any(|w| w == ["--effort", "medium"]));
    assert!(argv.windows(2).any(|w| w == ["--autocompact", "auto"]));
    assert!(argv.windows(2).any(|w| w == ["--resume", "sess-42"]));
    assert!(
        argv.windows(2)
            .any(|w| w[0] == "--add-dir" && w[1] == env.config_dir.to_str().unwrap())
    );
    assert!(
        !argv.iter().any(|a| a == "--append-system-prompt-file"),
        "must never pass --append-system-prompt-file"
    );

    let prompt_idx = argv
        .iter()
        .position(|a| a == "--append-system-prompt")
        .expect("missing --append-system-prompt");
    let prompt = &argv[prompt_idx + 1];
    assert!(prompt.contains("## Brain Index"));
    assert!(prompt.contains(env.config_dir.to_str().unwrap()));
    assert!(prompt.contains("core-api.md"));
    assert!(prompt.contains("1 pending learning"));
}

#[test]
fn test_central_launches_herdr_app_tab_new_with_exact_json_payload() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());

    let out = env.run(&[
        "central",
        "--space",
        "galaxy",
        "--name",
        "CentralOpus",
        "--json",
    ]);
    assert!(
        out.status.success(),
        "central launch failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let captured = env.read_captured_args("herdr-args");
    assert_eq!(captured.len(), 3, "expected `do tab.new <json>`");
    assert_eq!(captured[0], "do");
    assert_eq!(captured[1], "tab.new");

    let payload: Value = serde_json::from_str(&captured[2]).expect("parse tab.new json");
    assert_eq!(payload["name"], "CentralOpus");
    assert_eq!(payload["folder"], env.config_dir.to_str().unwrap());
    assert_eq!(payload["focus"], true);
    assert_eq!(payload["space"], "galaxy");
    let argv = payload["argv"].as_array().unwrap();
    assert_eq!(argv[0], env.fake_claude.to_str().unwrap());
    assert!(argv.iter().any(|a| a == "--append-system-prompt"));

    // Verify failure path suggests --here
    let fail = env.run_with_env(&["central"], &[("FAKE_HERDR_FAIL_STDERR", "ipc closed")]);
    assert!(!fail.status.success());
    let stderr = String::from_utf8_lossy(&fail.stderr);
    assert!(stderr.contains("ipc closed"), "stderr: {stderr}");
    assert!(stderr.contains("--here"), "stderr: {stderr}");
}

#[test]
fn test_central_here_runs_claude_directly_in_config_dir() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());

    let out = env.run(&["central", "--here", "--effort", "xhigh"]);
    assert!(
        out.status.success(),
        "central --here failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("fake-claude-ok"));

    let cwd = fs::read_to_string(env.capture_dir.join("claude-cwd.txt")).unwrap();
    assert_eq!(
        fs::canonicalize(cwd.trim()).unwrap(),
        fs::canonicalize(&env.config_dir).unwrap()
    );

    let captured = env.read_captured_args("claude-args");
    assert!(captured.windows(2).any(|w| w == ["--model", "opus"]));
    assert!(captured.windows(2).any(|w| w == ["--effort", "xhigh"]));
    assert!(captured.windows(2).any(|w| w == ["--name", "Central"]));
    assert!(captured.iter().any(|a| a == "--append-system-prompt"));

    // Non-zero claude exit code propagates as failure
    let fail = env.run_with_env(&["central", "--here"], &[("FAKE_CLAUDE_EXIT_CODE", "7")]);
    assert!(!fail.status.success());
    let stderr = String::from_utf8_lossy(&fail.stderr);
    assert!(stderr.contains("7"), "expected exit code 7 in: {stderr}");

    // Dry-run in --here mode reports mode="here" and null herdr_payload
    let dry_here = env.run(&["central", "--here", "--dry-run", "--json"]);
    assert!(dry_here.status.success());
    let dry_json: Value = serde_json::from_slice(&dry_here.stdout).unwrap();
    assert_eq!(dry_json["mode"], "here");
    assert!(dry_json["herdr_payload"].is_null());
}

#[test]
fn test_central_refuses_symlinks_and_reports_invalid_config_toml() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());

    // Invalid config.toml syntax must produce path-named error
    fs::write(env.config_dir.join("config.toml"), "[central\nbroken = ").unwrap();
    let bad_toml = env.run(&["central", "--dry-run"]);
    assert!(!bad_toml.status.success());
    let bad_stderr = String::from_utf8_lossy(&bad_toml.stderr);
    assert!(
        bad_stderr.contains("config.toml"),
        "expected config.toml in error: {bad_stderr}"
    );

    // Restore valid config.toml, then replace ORCHESTRATOR.md with symlink
    assert!(env.run(&["brain", "init", "--force"]).status.success());
    let ext = env._root.path().join("external-orch.md");
    fs::write(&ext, "# External\n").unwrap();
    let orch = env.config_dir.join("ORCHESTRATOR.md");
    fs::remove_file(&orch).unwrap();
    symlink(&ext, &orch).unwrap();

    let sym_orch = env.run(&["central", "--dry-run"]);
    assert!(!sym_orch.status.success());
    let sym_stderr = String::from_utf8_lossy(&sym_orch.stderr);
    assert!(
        sym_stderr.contains("symlink") && sym_stderr.contains("ORCHESTRATOR.md"),
        "expected symlink + ORCHESTRATOR.md error: {sym_stderr}"
    );
}

#[test]
fn test_brain_add_project_validates_slug_idempotency_and_fresh_zero_counts() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());

    // Invalid slug rejected
    let bad = env.run(&["brain", "add-project", "../escape"]);
    assert!(!bad.status.success());

    // Fresh project starts with 0 learnings and 0 open items
    let first = env.run(&["brain", "add-project", "demo-svc", "--json"]);
    assert!(first.status.success());
    let status = env.run(&["brain", "status", "--json"]);
    assert!(status.status.success());
    let status_json: Value = serde_json::from_slice(&status.stdout).unwrap();
    let p = &status_json["projects"][0];
    assert_eq!(p["name"], "demo-svc");
    assert_eq!(p["learnings_entries"], 0);
    assert_eq!(p["open_items"], 0);

    // Re-running without --force skips all 3 files
    let second = env.run(&["brain", "add-project", "demo-svc", "--json"]);
    assert!(second.status.success());
    let second_json: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second_json["created"].as_array().unwrap().len(), 0);
    assert_eq!(second_json["skipped"].as_array().unwrap().len(), 3);
}
