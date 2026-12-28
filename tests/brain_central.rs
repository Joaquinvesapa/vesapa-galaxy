use serde_json::Value;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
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
            .env_remove("VESAPA_GALAXY_REAL_HOME")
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
if [ -n "${FAKE_HERDR_HANG:-}" ]; then
  exec sleep 60
fi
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
    assert_eq!(first_json["created"].as_array().unwrap().len(), 7);
    assert_eq!(first_json["skipped"].as_array().unwrap().len(), 0);

    // Check 0700 directory permissions on config_dir, learnings/, roles/
    for dir in [
        env.config_dir.clone(),
        env.config_dir.join("learnings"),
        env.config_dir.join("roles"),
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
        "## 2. Decide: Do It Here or Delegate",
        "### Verify Every Implementation",
        "vesapa-galaxy spawn",
        "hc wait --children",
        "vesapa-galaxy close",
        "terminal.peek",
        "learnings/<repo>.md",
        "/compact",
        "## 7. Designs",
        "## 8. Several at Once in One Repository",
        "## 9. Trello, Only for a Project That Has a Board",
        "Without that line nothing of this section applies",
        "**Use the `trello-cards` skill**",
        "--design <id>",
        "--builds <id>",
    ] {
        assert!(
            orchestrator.contains(needle),
            "ORCHESTRATOR.md missing '{needle}'"
        );
    }

    for role in ["worker", "verifier", "sub-orchestrator", "designer"] {
        let file = env.config_dir.join(format!("roles/{role}.md"));
        let text = fs::read_to_string(file).unwrap();
        assert!(text.contains(&format!("**{role}**")), "{text}");
    }
    assert!(!env.config_dir.join("templates").exists());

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
    assert_eq!(second_json["skipped"].as_array().unwrap().len(), 7);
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
    assert_eq!(forced_json["created"].as_array().unwrap().len(), 7);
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

    // Symlinked learnings/ directory must also be refused
    fs::remove_file(&orchestrator_path).unwrap();
    let projects_dir = env.config_dir.join("learnings");
    fs::remove_dir_all(&projects_dir).unwrap();
    let external_dir = env._root.path().join("outside-dir");
    fs::create_dir_all(&external_dir).unwrap();
    symlink(&external_dir, &projects_dir).unwrap();

    let sym_dir = env.run(&["brain", "init"]);
    assert!(
        !sym_dir.status.success(),
        "brain init must fail on symlinked learnings/"
    );
    assert!(
        String::from_utf8_lossy(&sym_dir.stderr).contains("symlink"),
        "expected symlink error for learnings/"
    );
}

#[test]
fn test_brain_add_project_scaffolds_one_learnings_file_with_the_repository_path() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());
    assert!(env.config_dir.join("learnings").is_dir());
    assert!(!env.config_dir.join("projects").exists());

    let repo = env._root.path().join("atlas-api");
    let repo = repo.to_str().unwrap();
    let add = env.run(&[
        "brain",
        "add-project",
        "atlas-api",
        "--repo",
        repo,
        "--json",
    ]);
    assert!(
        add.status.success(),
        "brain add-project failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let add_json: Value = serde_json::from_slice(&add.stdout).unwrap();
    assert_eq!(add_json["created"].as_array().unwrap().len(), 1);

    let file = env.config_dir.join("learnings/atlas-api.md");
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        format!(
            "# atlas-api\n\n- **Repo**: `{repo}`\n\n## How to run\n\n## Traps\n\n## Decisions of the user\n"
        )
    );
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!env.config_dir.join("projects").exists());
}

#[test]
fn test_brain_status_shows_each_learnings_size_and_marks_those_over_8_kb() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());
    for name in ["atlas-api", "harbor"] {
        assert!(env.run(&["brain", "add-project", name]).status.success());
    }
    let atlas = "# atlas-api\n\n## Traps\n\n- [map] One. (2026-12-17)\n  and its second line\n- [cli] Two. (2026-12-18)\n";
    fs::write(env.config_dir.join("learnings/atlas-api.md"), atlas).unwrap();
    let harbor = format!("## Traps\n\n- [big] {}\n", "x".repeat(8192));
    fs::write(env.config_dir.join("learnings/harbor.md"), &harbor).unwrap();
    fs::write(env.config_dir.join("learnings/.hidden.md"), "- hidden\n").unwrap();

    let status = env.run(&["brain", "status", "--json"]);
    assert!(status.status.success());
    let json: Value = serde_json::from_slice(&status.stdout).unwrap();
    let projects = json["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2, "{projects:?}");
    assert_eq!(projects[0]["name"], "atlas-api");
    assert_eq!(projects[0]["bytes"], atlas.len() as u64);
    assert_eq!(projects[0]["entries"], 2);
    assert_eq!(projects[0]["over_limit"], false);
    assert_eq!(projects[1]["name"], "harbor");
    assert_eq!(projects[1]["bytes"], harbor.len() as u64);
    assert_eq!(projects[1]["over_limit"], true);
    let orchestrator = fs::read_to_string(env.config_dir.join("ORCHESTRATOR.md")).unwrap();
    assert_eq!(
        json["total_est_tokens"].as_u64().unwrap() as usize,
        orchestrator.chars().count().div_ceil(4)
            + atlas.chars().count().div_ceil(4)
            + harbor.chars().count().div_ceil(4)
    );

    let human = env.run(&["brain", "status"]);
    let human = String::from_utf8_lossy(&human.stdout).into_owned();
    let row = |name: &str| {
        human
            .lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_else(|| panic!("no row of {name} in:\n{human}"))
            .to_string()
    };
    assert!(row("atlas-api").contains(&atlas.len().to_string()));
    assert!(!row("atlas-api").contains("over 8 KB"), "{human}");
    assert!(row("harbor").contains(&harbor.len().to_string()));
    assert!(row("harbor").contains("over 8 KB"), "{human}");
}

#[test]
fn test_brain_refuses_linked_learnings() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());
    let outside = env._root.path().join("outside.md");
    fs::write(&outside, "- outside\n").unwrap();
    let file = env.config_dir.join("learnings/atlas-api.md");
    symlink(&outside, &file).unwrap();

    for args in [
        &["brain", "status"][..],
        &["brain", "add-project", "atlas-api", "--force"][..],
    ] {
        let res = env.run(args);
        assert!(!res.status.success(), "{args:?} must refuse a link");
        let stderr = String::from_utf8_lossy(&res.stderr);
        assert!(stderr.contains("symlink"), "{stderr}");
        assert!(stderr.contains(file.to_str().unwrap()), "{stderr}");
    }
    assert_eq!(fs::read_to_string(&outside).unwrap(), "- outside\n");

    fs::remove_dir_all(env.config_dir.join("learnings")).unwrap();
    symlink(env._root.path(), env.config_dir.join("learnings")).unwrap();
    for args in [&["brain", "init"][..], &["brain", "status"][..]] {
        let res = env.run(args);
        assert!(
            !res.status.success(),
            "{args:?} must refuse a linked folder"
        );
        assert!(String::from_utf8_lossy(&res.stderr).contains("symlink"));
    }
}

#[test]
fn test_old_projects_folder_is_said_in_one_line_and_never_touched() {
    let env = BrainCentralTestEnv::new();
    let projects = env.config_dir.join("projects");
    fs::create_dir_all(&projects).unwrap();
    fs::write(projects.join("atlas-api.md"), "# old notes\n").unwrap();

    for args in [&["brain", "init"][..], &["brain", "status"][..]] {
        let res = env.run(args);
        assert!(res.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&res.stderr);
        let said: Vec<&str> = stderr
            .lines()
            .filter(|l| l.contains(projects.to_str().unwrap()))
            .collect();
        assert_eq!(said.len(), 1, "{args:?}: {stderr}");
        assert!(said[0].contains("not read"), "{stderr}");
        assert!(!String::from_utf8_lossy(&res.stdout).contains("atlas-api"));
    }
    assert_eq!(fs::read_dir(&projects).unwrap().count(), 1);
    assert_eq!(
        fs::read_to_string(projects.join("atlas-api.md")).unwrap(),
        "# old notes\n"
    );
}

#[test]
fn test_central_index_lists_learnings_with_sizes_and_not_projects() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());
    let notes = "## Traps\n\n- [x] A trap. (2026-12-17)\n";
    fs::write(env.config_dir.join("learnings/atlas-api.md"), notes).unwrap();
    let projects = env.config_dir.join("projects");
    fs::create_dir_all(&projects).unwrap();
    fs::write(projects.join("paper-trail.md"), "# old\n").unwrap();

    let out = env.run(&["central", "--dry-run", "--json"]);
    assert!(out.status.success());
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    let prompt = extract_system_prompt(&json);
    let file = env.config_dir.join("learnings/atlas-api.md");
    let line = prompt
        .lines()
        .find(|l| l.contains(file.to_str().unwrap()))
        .unwrap_or_else(|| panic!("no line of the file in:\n{prompt}"));
    assert!(line.contains(&format!("{} bytes", notes.len())), "{line}");
    assert!(!prompt.contains("paper-trail"), "{prompt}");
    assert!(!prompt.contains("projects/"), "{prompt}");
    assert!(!prompt.contains("learnings.md`"), "{prompt}");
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

    // With --init, a real launch initializes the brain automatically and succeeds
    let ok = env.run(&["central", "--init", "--json"]);
    assert!(
        ok.status.success(),
        "central --init failed: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let ok_json: Value = serde_json::from_slice(&ok.stdout).expect("parse central --init json");
    assert_eq!(ok_json["dry_run"], false);
    assert_eq!(ok_json["launched"], true);
    assert!(env.config_dir.join("config.toml").is_file());
    assert!(env.config_dir.join("ORCHESTRATOR.md").is_file());
    assert!(env.config_dir.join("learnings").is_dir());
    assert!(env.config_dir.join("roles").is_dir());
    assert_eq!(env.read_captured_args("herdr-args")[1], "tab.new");
}

fn extract_system_prompt(plan: &Value) -> String {
    let argv: Vec<&str> = plan["argv"]
        .as_array()
        .expect("argv array")
        .iter()
        .map(|v| v.as_str().expect("argv string"))
        .collect();
    let idx = argv
        .iter()
        .position(|a| *a == "--append-system-prompt")
        .expect("missing --append-system-prompt");
    argv[idx + 1].to_string()
}

#[test]
fn test_central_init_dry_run_writes_nothing_and_matches_real_init_prompt() {
    // Case 1: config_dir does not exist at all
    let env = BrainCentralTestEnv::new();
    assert!(!env.config_dir.exists());

    let dry = env.run(&["central", "--init", "--dry-run", "--json"]);
    assert!(
        dry.status.success(),
        "central --init --dry-run failed: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    assert!(
        !env.config_dir.exists(),
        "central --init --dry-run must not create config_dir"
    );
    assert!(
        !env.data_dir.exists(),
        "central --init --dry-run must not create data_dir"
    );
    let dry_stderr = String::from_utf8_lossy(&dry.stderr);
    assert!(
        dry_stderr.contains("--init") && dry_stderr.contains(env.config_dir.to_str().unwrap()),
        "expected stderr to mention --init and config_dir, got: {dry_stderr}"
    );

    let dry_json: Value = serde_json::from_slice(&dry.stdout).expect("parse dry-run json");
    assert_eq!(dry_json["mode"], "herdr-app");
    assert_eq!(dry_json["cwd"], env.config_dir.to_str().unwrap());
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["launched"], false);
    assert!(dry_json["herdr_payload"].is_object());
    let dry_keys: std::collections::BTreeSet<&str> = dry_json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        dry_keys,
        std::collections::BTreeSet::from([
            "argv",
            "cwd",
            "dry_run",
            "herdr_payload",
            "launched",
            "mode",
        ])
    );

    // Same with --here: still writes nothing
    let dry_here = env.run(&["central", "--init", "--here", "--dry-run", "--json"]);
    assert!(
        dry_here.status.success(),
        "central --init --here --dry-run failed: {}",
        String::from_utf8_lossy(&dry_here.stderr)
    );
    assert!(
        !env.config_dir.exists(),
        "central --init --here --dry-run must not create config_dir"
    );
    let dry_here_stderr = String::from_utf8_lossy(&dry_here.stderr);
    assert!(
        dry_here_stderr.contains("--init")
            && dry_here_stderr.contains(env.config_dir.to_str().unwrap()),
        "expected stderr to mention --init and config_dir, got: {dry_here_stderr}"
    );
    let dry_here_json: Value =
        serde_json::from_slice(&dry_here.stdout).expect("parse dry-run --here json");
    assert_eq!(dry_here_json["mode"], "here");
    assert!(dry_here_json["herdr_payload"].is_null());
    assert_eq!(dry_here_json["argv"], dry_json["argv"]);

    // Now perform a real --init launch and compare the resolved plan and system prompt
    let real = env.run(&["central", "--init", "--json"]);
    assert!(
        real.status.success(),
        "real central --init failed: {}",
        String::from_utf8_lossy(&real.stderr)
    );
    let real_json: Value = serde_json::from_slice(&real.stdout).expect("parse real launch json");
    assert_eq!(dry_json["argv"], real_json["argv"]);
    assert_eq!(dry_json["herdr_payload"], real_json["herdr_payload"]);
    assert_eq!(
        extract_system_prompt(&dry_json),
        extract_system_prompt(&real_json)
    );
    assert!(extract_system_prompt(&dry_json).contains("## Brain Index"));

    // Once ORCHESTRATOR.md exists, --init --dry-run should not say it would create the brain
    let after = env.run(&["central", "--init", "--dry-run", "--json"]);
    assert!(after.status.success());
    let after_stderr = String::from_utf8_lossy(&after.stderr);
    assert!(
        after_stderr.trim().is_empty(),
        "did not expect init notice when ORCHESTRATOR.md already exists, got: {after_stderr}"
    );

    // Case 2: config_dir exists with custom config.toml and learnings/, but without ORCHESTRATOR.md
    let partial = BrainCentralTestEnv::new();
    fs::create_dir_all(partial.config_dir.join("learnings")).unwrap();
    fs::write(
        partial.config_dir.join("config.toml"),
        "[central]\nmodel = \"sonnet\"\neffort = \"medium\"\nname = \"AtlasCentral\"\n",
    )
    .unwrap();
    fs::write(
        partial.config_dir.join("learnings/atlas-api.md"),
        "# atlas-api\n\n## Traps\n\n- [auth] Check token TTL. (2026-01-01)\n",
    )
    .unwrap();

    let partial_dry = partial.run(&["central", "--init", "--dry-run", "--json"]);
    assert!(
        partial_dry.status.success(),
        "partial central --init --dry-run failed: {}",
        String::from_utf8_lossy(&partial_dry.stderr)
    );
    assert!(
        !partial.config_dir.join("ORCHESTRATOR.md").exists(),
        "dry-run must not create ORCHESTRATOR.md in partial brain"
    );
    assert!(
        !partial.config_dir.join("roles").exists(),
        "dry-run must not create roles/ in partial brain"
    );
    let partial_dry_stderr = String::from_utf8_lossy(&partial_dry.stderr);
    assert!(
        partial_dry_stderr.contains("--init")
            && partial_dry_stderr.contains(partial.config_dir.to_str().unwrap()),
        "expected stderr to mention --init and config_dir, got: {partial_dry_stderr}"
    );
    let partial_dry_json: Value =
        serde_json::from_slice(&partial_dry.stdout).expect("parse partial dry-run json");
    let partial_prompt = extract_system_prompt(&partial_dry_json);
    assert!(partial_prompt.contains("learnings/atlas-api.md"));
    assert!(partial_prompt.contains("1 entry)"), "{partial_prompt}");

    // Compare against a real --init launch on the same partial brain
    let partial_real = partial.run(&["central", "--init", "--json"]);
    assert!(
        partial_real.status.success(),
        "partial real central --init failed: {}",
        String::from_utf8_lossy(&partial_real.stderr)
    );
    let partial_real_json: Value =
        serde_json::from_slice(&partial_real.stdout).expect("parse partial real json");
    assert_eq!(partial_dry_json["argv"], partial_real_json["argv"]);
    assert_eq!(
        partial_dry_json["herdr_payload"],
        partial_real_json["herdr_payload"]
    );
    assert_eq!(partial_prompt, extract_system_prompt(&partial_real_json));
}

#[test]
fn test_central_init_dry_run_keeps_symlink_and_type_refusals() {
    // Symlinked config_dir is refused
    let sym_cfg_env = BrainCentralTestEnv::new();
    let outside_dir = sym_cfg_env._root.path().join("outside-cfg");
    fs::create_dir_all(&outside_dir).unwrap();
    symlink(&outside_dir, &sym_cfg_env.config_dir).unwrap();
    let res = sym_cfg_env.run(&["central", "--init", "--dry-run"]);
    assert!(!res.status.success(), "must refuse symlinked config_dir");
    assert!(
        String::from_utf8_lossy(&res.stderr).contains("symlink"),
        "stderr: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    assert!(!outside_dir.join("ORCHESTRATOR.md").exists());

    // Non-directory config_dir is refused
    let file_cfg_env = BrainCentralTestEnv::new();
    fs::write(&file_cfg_env.config_dir, "not a dir").unwrap();
    let res = file_cfg_env.run(&["central", "--init", "--dry-run"]);
    assert!(!res.status.success(), "must refuse file config_dir");
    assert!(
        String::from_utf8_lossy(&res.stderr).contains("not a directory"),
        "stderr: {}",
        String::from_utf8_lossy(&res.stderr)
    );

    // Partial config_dir with invalid targets when ORCHESTRATOR.md is missing
    let env = BrainCentralTestEnv::new();
    fs::create_dir_all(&env.config_dir).unwrap();
    let ext_dir = env._root.path().join("ext-dir");
    let ext_file = env._root.path().join("ext-file");
    fs::create_dir_all(&ext_dir).unwrap();
    fs::write(&ext_file, "outside").unwrap();

    // Symlinked learnings/
    symlink(&ext_dir, env.config_dir.join("learnings")).unwrap();
    let res = env.run(&["central", "--init", "--dry-run"]);
    assert!(!res.status.success(), "must refuse symlinked learnings/");
    assert!(String::from_utf8_lossy(&res.stderr).contains("symlink"));
    fs::remove_file(env.config_dir.join("learnings")).unwrap();

    // Non-directory learnings/
    fs::write(env.config_dir.join("learnings"), "not a dir").unwrap();
    let res = env.run(&["central", "--init", "--dry-run"]);
    assert!(!res.status.success(), "must refuse file at learnings/");
    assert!(String::from_utf8_lossy(&res.stderr).contains("not a directory"));
    fs::remove_file(env.config_dir.join("learnings")).unwrap();

    // Symlinked roles/
    symlink(&ext_dir, env.config_dir.join("roles")).unwrap();
    let res = env.run(&["central", "--init", "--dry-run"]);
    assert!(!res.status.success(), "must refuse symlinked roles/");
    assert!(String::from_utf8_lossy(&res.stderr).contains("symlink"));
    fs::remove_file(env.config_dir.join("roles")).unwrap();

    // Non-directory roles/
    fs::write(env.config_dir.join("roles"), "not a dir").unwrap();
    let res = env.run(&["central", "--init", "--dry-run"]);
    assert!(!res.status.success(), "must refuse file at roles/");
    assert!(String::from_utf8_lossy(&res.stderr).contains("not a directory"));
    fs::remove_file(env.config_dir.join("roles")).unwrap();

    // Symlinked config.toml
    symlink(&ext_file, env.config_dir.join("config.toml")).unwrap();
    let res = env.run(&["central", "--init", "--dry-run"]);
    assert!(!res.status.success(), "must refuse symlinked config.toml");
    assert!(String::from_utf8_lossy(&res.stderr).contains("symlink"));
    fs::remove_file(env.config_dir.join("config.toml")).unwrap();

    // Directory at config.toml
    fs::create_dir(env.config_dir.join("config.toml")).unwrap();
    let res = env.run(&["central", "--init", "--dry-run"]);
    assert!(
        !res.status.success(),
        "must refuse directory at config.toml"
    );
    assert!(String::from_utf8_lossy(&res.stderr).contains("not a regular file"));
    fs::remove_dir(env.config_dir.join("config.toml")).unwrap();

    // Directory at roles/worker.md
    fs::create_dir_all(env.config_dir.join("roles/worker.md")).unwrap();
    let res = env.run(&["central", "--init", "--dry-run"]);
    assert!(
        !res.status.success(),
        "must refuse directory at roles/worker.md"
    );
    assert!(String::from_utf8_lossy(&res.stderr).contains("not a regular file"));
    fs::remove_dir_all(env.config_dir.join("roles")).unwrap();

    // Directory at ORCHESTRATOR.md
    fs::create_dir(env.config_dir.join("ORCHESTRATOR.md")).unwrap();
    let res = env.run(&["central", "--init", "--dry-run"]);
    assert!(
        !res.status.success(),
        "must refuse directory at ORCHESTRATOR.md"
    );
    assert!(String::from_utf8_lossy(&res.stderr).contains("not a regular file"));
    fs::remove_dir(env.config_dir.join("ORCHESTRATOR.md")).unwrap();

    // Symlink at ORCHESTRATOR.md
    symlink(&ext_file, env.config_dir.join("ORCHESTRATOR.md")).unwrap();
    let res = env.run(&["central", "--init", "--dry-run"]);
    assert!(
        !res.status.success(),
        "must refuse symlinked ORCHESTRATOR.md"
    );
    assert!(String::from_utf8_lossy(&res.stderr).contains("symlink"));
    fs::remove_file(env.config_dir.join("ORCHESTRATOR.md")).unwrap();

    // Invalid TOML in config.toml when ORCHESTRATOR.md is missing
    fs::write(env.config_dir.join("config.toml"), "[central\nbroken =").unwrap();
    let res = env.run(&["central", "--init", "--dry-run"]);
    assert!(!res.status.success(), "must refuse broken config.toml");
    assert!(String::from_utf8_lossy(&res.stderr).contains("config.toml"));
    assert!(!env.config_dir.join("ORCHESTRATOR.md").exists());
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
        env.config_dir.join("learnings/core-api.md"),
        "# core-api\n\n## Traps\n\n- [db] Always run migrations. (2026-01-01)\n",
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
    assert!(prompt.contains("learnings/core-api.md"));
    assert!(prompt.contains("1 entry)"), "{prompt}");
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

const NO_WINDOW_STDERR: &str =
    "herdr-app: no Herdr window at /tmp/herdr-app.sock: Connection refused (os error 111)";

/// Runs `central` inside a pseudo-terminal made by `script`, which returns its exit code.
fn run_central_in_pty(env: &BrainCentralTestEnv, args: &str, extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new("script");
    cmd.args([
        "-qec",
        &format!("\"$GALAXY_BIN\" central {args}"),
        "/dev/null",
    ])
    .env("SHELL", "/bin/sh")
    .env("GALAXY_BIN", env!("CARGO_BIN_EXE_vesapa-galaxy"))
    .env("HOME", &env.real_home)
    .env("VESAPA_GALAXY_CONFIG_DIR", &env.config_dir)
    .env("VESAPA_GALAXY_DATA_DIR", &env.data_dir)
    .env("VESAPA_GALAXY_CLAUDE_BIN", &env.fake_claude)
    .env("VESAPA_GALAXY_HERDR_APP_BIN", &env.fake_herdr_app)
    .env("FAKE_CAPTURE_DIR", &env.capture_dir)
    .stdin(std::process::Stdio::null());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("run script")
}

#[test]
fn test_central_falls_back_to_this_terminal_without_herdr_window() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());

    let out = run_central_in_pty(
        &env,
        "",
        &[
            ("FAKE_HERDR_FAIL_STDERR", NO_WINDOW_STDERR),
            ("FAKE_CLAUDE_EXIT_CODE", "7"),
        ],
    );
    let screen = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(7), "screen: {screen}");
    assert!(
        screen.contains("No herdr-app window on this machine"),
        "screen: {screen}"
    );
    assert!(!screen.contains("Launched Central"), "screen: {screen}");
    assert_eq!(env.read_captured_args("herdr-args")[1], "tab.new");
    let captured = env.read_captured_args("claude-args");
    assert!(captured.iter().any(|a| a == "--append-system-prompt"));
}

#[test]
fn test_central_does_not_fall_back_when_it_should_fail() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());

    // Another error may come after the tab was created: a fallback could open a second Central
    for (args, stderr) in [
        ("", "ipc closed"),
        ("--space galaxy", NO_WINDOW_STDERR),
        ("--json", NO_WINDOW_STDERR),
    ] {
        let out = run_central_in_pty(&env, args, &[("FAKE_HERDR_FAIL_STDERR", stderr)]);
        let screen = String::from_utf8_lossy(&out.stdout);
        assert!(!out.status.success(), "args: {args}, screen: {screen}");
        assert!(screen.contains(stderr), "args: {args}, screen: {screen}");
    }

    // Without an interactive terminal
    let out = env.run_with_env(
        &["central"],
        &[("FAKE_HERDR_FAIL_STDERR", NO_WINDOW_STDERR)],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--here"));

    assert!(!env.capture_dir.join("claude-args").exists());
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

    // Non-zero claude exit code propagates exact numeric exit code
    let fail = env.run_with_env(&["central", "--here"], &[("FAKE_CLAUDE_EXIT_CODE", "7")]);
    assert_eq!(fail.status.code(), Some(7));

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

    // Fresh project starts with no entries
    let first = env.run(&["brain", "add-project", "demo-svc", "--json"]);
    assert!(first.status.success());
    let status = env.run(&["brain", "status", "--json"]);
    assert!(status.status.success());
    let status_json: Value = serde_json::from_slice(&status.stdout).unwrap();
    let p = &status_json["projects"][0];
    assert_eq!(p["name"], "demo-svc");
    assert_eq!(p["entries"], 0);

    // Re-running without --force skips the file
    let second = env.run(&["brain", "add-project", "demo-svc", "--json"]);
    assert!(second.status.success());
    let second_json: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second_json["created"].as_array().unwrap().len(), 0);
    assert_eq!(second_json["skipped"].as_array().unwrap().len(), 1);
}

#[test]
fn test_brain_init_and_add_project_set_0600_file_permissions() {
    let env = BrainCentralTestEnv::new();

    let init = env.run(&["brain", "init"]);
    assert!(
        init.status.success(),
        "brain init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    for rel in [
        "config.toml",
        "ORCHESTRATOR.md",
        "roles/worker.md",
        "roles/verifier.md",
        "roles/sub-orchestrator.md",
    ] {
        let path = env.config_dir.join(rel);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "expected 0600 on {}", path.display());
    }

    let add = env.run(&["brain", "add-project", "perm-check"]);
    assert!(
        add.status.success(),
        "brain add-project failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );

    let path = env.config_dir.join("learnings/perm-check.md");
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "expected 0600 on {}", path.display());
}

#[test]
fn test_brain_init_and_add_project_force_do_not_mutate_on_symlink_failure() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());

    // Customize earlier init targets
    let config_path = env.config_dir.join("config.toml");
    let orch_path = env.config_dir.join("ORCHESTRATOR.md");
    let worker_tpl_path = env.config_dir.join("roles/worker.md");
    let sub_tpl_path = env.config_dir.join("roles/sub-orchestrator.md");

    let custom_config = "# custom config sentinel\n[central]\nmodel = \"opus\"\n";
    let custom_orch = "# Custom Orchestrator Sentinel\n";
    let custom_worker = "# Custom Worker Template Sentinel\n";
    fs::write(&config_path, custom_config).unwrap();
    fs::write(&orch_path, custom_orch).unwrap();
    fs::write(&worker_tpl_path, custom_worker).unwrap();

    // Replace the last init target with a symlink
    let ext_sub = env._root.path().join("external-sub.md");
    fs::write(&ext_sub, "EXTERNAL SUB DO NOT TOUCH\n").unwrap();
    fs::remove_file(&sub_tpl_path).unwrap();
    symlink(&ext_sub, &sub_tpl_path).unwrap();

    let init_fail = env.run(&["brain", "init", "--force"]);
    assert!(
        !init_fail.status.success(),
        "brain init --force must fail when a later target is a symlink"
    );
    let init_stderr = String::from_utf8_lossy(&init_fail.stderr);
    assert!(
        init_stderr.contains("symlink"),
        "expected symlink error, got: {init_stderr}"
    );
    assert_eq!(fs::read_to_string(&config_path).unwrap(), custom_config);
    assert_eq!(fs::read_to_string(&orch_path).unwrap(), custom_orch);
    assert_eq!(fs::read_to_string(&worker_tpl_path).unwrap(), custom_worker);
    assert_eq!(
        fs::read_to_string(&ext_sub).unwrap(),
        "EXTERNAL SUB DO NOT TOUCH\n"
    );

    // Replace the symlink with a directory on the last target -> also must not mutate earlier files
    fs::remove_file(&sub_tpl_path).unwrap();
    fs::create_dir(&sub_tpl_path).unwrap();
    let dir_fail = env.run(&["brain", "init", "--force"]);
    assert!(
        !dir_fail.status.success(),
        "brain init --force must fail when a later target is a directory"
    );
    assert_eq!(fs::read_to_string(&config_path).unwrap(), custom_config);
    assert_eq!(fs::read_to_string(&orch_path).unwrap(), custom_orch);
    assert_eq!(fs::read_to_string(&worker_tpl_path).unwrap(), custom_worker);
    fs::remove_dir(&sub_tpl_path).unwrap();

    // `add-project --force` must not write through a link either
    let learnings_md = env.config_dir.join("learnings/alpha.md");
    let outside = env._root.path().join("external-learnings.md");
    fs::write(&outside, "EXTERNAL DO NOT TOUCH\n").unwrap();
    symlink(&outside, &learnings_md).unwrap();

    let add_fail = env.run(&["brain", "add-project", "alpha", "--force"]);
    assert!(
        !add_fail.status.success(),
        "brain add-project --force must fail on a symlinked file"
    );
    let add_stderr = String::from_utf8_lossy(&add_fail.stderr);
    assert!(
        add_stderr.contains("symlink"),
        "expected symlink error, got: {add_stderr}"
    );
    assert_eq!(
        fs::read_to_string(&outside).unwrap(),
        "EXTERNAL DO NOT TOUCH\n"
    );
}

#[test]
fn test_central_here_propagates_exact_exit_code() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());

    for expected in [42, 7, 0] {
        let code_str = expected.to_string();
        let out = env.run_with_env(
            &["central", "--here"],
            &[("FAKE_CLAUDE_EXIT_CODE", &code_str)],
        );
        assert_eq!(
            out.status.code(),
            Some(expected),
            "expected exact exit code {expected}, got {:?}; stderr: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn test_central_rejects_conflicting_and_empty_cli_flags() {
    let env = BrainCentralTestEnv::new();

    // Validation must fail BEFORE --init creates brain files
    let pre_init_conflict = env.run(&["central", "--init", "--here", "--json"]);
    assert!(!pre_init_conflict.status.success());
    let pre_stderr = String::from_utf8_lossy(&pre_init_conflict.stderr);
    assert!(
        pre_stderr.contains("--json cannot be used with --here unless --dry-run is also set"),
        "unexpected stderr: {pre_stderr}"
    );
    assert!(
        !env.config_dir.join("ORCHESTRATOR.md").exists(),
        "--init must not mutate config_dir when CLI flags are invalid"
    );

    assert!(env.run(&["brain", "init"]).status.success());

    // --here conflicts with --space
    let here_space = env.run(&["central", "--here", "--space", "galaxy"]);
    assert!(!here_space.status.success());
    let hs_stderr = String::from_utf8_lossy(&here_space.stderr);
    assert!(
        hs_stderr.contains("--space") && hs_stderr.contains("--here"),
        "expected conflict error mentioning --space and --here, got: {hs_stderr}"
    );

    // --here + --json without --dry-run is rejected
    let here_json = env.run(&["central", "--here", "--json"]);
    assert!(!here_json.status.success());
    let hj_stderr = String::from_utf8_lossy(&here_json.stderr);
    assert!(
        hj_stderr.contains("--json cannot be used with --here unless --dry-run is also set"),
        "unexpected stderr: {hj_stderr}"
    );

    // --here + --json + --dry-run remains allowed
    let here_json_dry = env.run(&["central", "--here", "--json", "--dry-run"]);
    assert!(
        here_json_dry.status.success(),
        "--here --json --dry-run should succeed: {}",
        String::from_utf8_lossy(&here_json_dry.stderr)
    );

    // Empty / whitespace-only values for string flags are rejected
    for (flag, value) in [
        ("--model", ""),
        ("--effort", "   "),
        ("--autocompact", ""),
        ("--name", "   "),
        ("--resume", ""),
        ("--space", ""),
    ] {
        let out = env.run(&["central", "--dry-run", flag, value]);
        assert!(
            !out.status.success(),
            "expected `central --dry-run {flag} {value:?}` to fail"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(flag),
            "expected stderr to mention {flag}, got: {stderr}"
        );
    }
}

#[test]
fn test_config_toml_rejects_unknown_fields() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());

    for (toml_body, expected_field) in [
        ("unknown_top = true\n", "unknown_top"),
        ("[central]\nmodle = \"opus\"\n", "modle"),
        ("[defaults]\nrol = \"worker\"\n", "rol"),
    ] {
        fs::write(env.config_dir.join("config.toml"), toml_body).unwrap();
        let out = env.run(&["central", "--dry-run"]);
        assert!(
            !out.status.success(),
            "expected unknown field `{expected_field}` to fail config parsing"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("config.toml") && stderr.contains(expected_field),
            "expected config.toml and `{expected_field}` in stderr, got: {stderr}"
        );
    }
}

#[test]
fn test_central_validates_effort_from_config_and_cli_and_allows_empty_config() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());

    // Wrong [central].effort in config.toml must fail before launching herdr-app or claude,
    // naming config.toml and all valid levels.
    fs::write(
        env.config_dir.join("config.toml"),
        "[central]\neffort = \"hihg\"\n",
    )
    .unwrap();
    let bad_cfg = env.run(&["central"]);
    assert!(
        !bad_cfg.status.success(),
        "expected invalid [central].effort in config.toml to fail before launching"
    );
    let bad_cfg_stderr = String::from_utf8_lossy(&bad_cfg.stderr);
    for needle in [
        "config.toml",
        "hihg",
        "low",
        "medium",
        "high",
        "xhigh",
        "max",
    ] {
        assert!(
            bad_cfg_stderr.contains(needle),
            "expected stderr to mention `{needle}`, got: {bad_cfg_stderr}"
        );
    }
    assert!(
        !env.capture_dir.join("herdr-args").exists(),
        "herdr-app must not be launched on invalid config.toml effort"
    );
    assert!(
        !env.capture_dir.join("claude-args").exists(),
        "claude must not be launched on invalid config.toml effort"
    );

    // Empty effort = "" in config.toml turns off --effort without error.
    fs::write(
        env.config_dir.join("config.toml"),
        "[central]\neffort = \"\"\n",
    )
    .unwrap();
    let empty_cfg = env.run(&["central", "--dry-run", "--json"]);
    assert!(
        empty_cfg.status.success(),
        "effort = \"\" in config.toml should disable --effort, stderr: {}",
        String::from_utf8_lossy(&empty_cfg.stderr)
    );
    let empty_plan: Value = serde_json::from_slice(&empty_cfg.stdout).unwrap();
    let empty_argv: Vec<&str> = empty_plan["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        !empty_argv.contains(&"--effort"),
        "effort = \"\" must omit --effort from claude argv: {empty_argv:?}"
    );

    // Every valid effort level is accepted in config.toml.
    for level in ["low", "medium", "high", "xhigh", "max"] {
        fs::write(
            env.config_dir.join("config.toml"),
            format!("[central]\neffort = \"{level}\"\n"),
        )
        .unwrap();
        let ok = env.run(&["central", "--dry-run", "--json"]);
        assert!(
            ok.status.success(),
            "expected valid config effort `{level}` to succeed: {}",
            String::from_utf8_lossy(&ok.stderr)
        );
        let plan: Value = serde_json::from_slice(&ok.stdout).unwrap();
        let argv: Vec<&str> = plan["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(
            argv.windows(2).any(|w| w == ["--effort", level]),
            "expected --effort {level} in argv: {argv:?}"
        );
    }

    // Wrong --effort on the command line must also fail before launching anything.
    let bad_cli = env.run(&["central", "--here", "--effort", "hihg"]);
    assert!(
        !bad_cli.status.success(),
        "expected invalid CLI --effort to fail before launching"
    );
    let bad_cli_stderr = String::from_utf8_lossy(&bad_cli.stderr);
    for needle in ["--effort", "hihg", "low", "medium", "high", "xhigh", "max"] {
        assert!(
            bad_cli_stderr.contains(needle),
            "expected stderr to mention `{needle}`, got: {bad_cli_stderr}"
        );
    }
    assert!(
        !env.capture_dir.join("herdr-args").exists(),
        "herdr-app must not be launched on invalid CLI --effort"
    );
    assert!(
        !env.capture_dir.join("claude-args").exists(),
        "claude must not be launched on invalid CLI --effort"
    );
}

fn run_command_bounded(mut cmd: Command, limit: Duration) -> Output {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = cmd.spawn().expect("spawn command");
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
fn test_central_times_out_when_herdr_app_hangs_and_suggests_here() {
    let env = BrainCentralTestEnv::new();
    assert!(env.run(&["brain", "init"]).status.success());

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
    cmd.env("HOME", &env.real_home)
        .env("VESAPA_GALAXY_CLAUDE_BIN", &env.fake_claude)
        .env("VESAPA_GALAXY_HERDR_APP_BIN", &env.fake_herdr_app)
        .env("FAKE_CAPTURE_DIR", &env.capture_dir)
        .env("FAKE_HERDR_HANG", "1")
        .env("VESAPA_GALAXY_HERDR_APP_TIMEOUT_MS", "300")
        .env_remove("VESAPA_GALAXY_REAL_HOME")
        .arg("--config-dir")
        .arg(&env.config_dir)
        .arg("--data-dir")
        .arg(&env.data_dir)
        .arg("central");

    let out = run_command_bounded(cmd, Duration::from_secs(3));
    assert!(!out.status.success(), "hung herdr-app must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("did not answer within 300 ms"),
        "expected timeout message, got: {stderr}"
    );
    assert!(
        stderr.contains("--here"),
        "timeout error must keep naming --here, got: {stderr}"
    );
    assert!(
        !env.capture_dir.join("claude-args").exists(),
        "timeout must not launch claude directly"
    );

    // Even in an interactive PTY, a timeout must fail rather than falling back to launching a
    // second Central directly.
    let mut pty_cmd = Command::new("script");
    pty_cmd
        .args(["-qec", "\"$GALAXY_BIN\" central", "/dev/null"])
        .env("SHELL", "/bin/sh")
        .env("GALAXY_BIN", env!("CARGO_BIN_EXE_vesapa-galaxy"))
        .env("HOME", &env.real_home)
        .env("VESAPA_GALAXY_CONFIG_DIR", &env.config_dir)
        .env("VESAPA_GALAXY_DATA_DIR", &env.data_dir)
        .env("VESAPA_GALAXY_CLAUDE_BIN", &env.fake_claude)
        .env("VESAPA_GALAXY_HERDR_APP_BIN", &env.fake_herdr_app)
        .env("FAKE_CAPTURE_DIR", &env.capture_dir)
        .env("FAKE_HERDR_HANG", "1")
        .env("VESAPA_GALAXY_HERDR_APP_TIMEOUT_MS", "300");

    let pty_out = run_command_bounded(pty_cmd, Duration::from_secs(3));
    assert!(!pty_out.status.success(), "PTY timeout must fail");
    let screen = String::from_utf8_lossy(&pty_out.stdout);
    assert!(
        screen.contains("did not answer within 300 ms") && screen.contains("--here"),
        "PTY timeout screen: {screen}"
    );
    assert!(
        !env.capture_dir.join("claude-args").exists(),
        "PTY timeout must not fall back to claude"
    );
}

#[test]
fn test_brain_init_orchestrator_md_uses_reviews_and_current_rules() {
    let env = BrainCentralTestEnv::new();
    let init = env.run(&["brain", "init"]);
    assert!(
        init.status.success(),
        "brain init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    let orch = fs::read_to_string(env.config_dir.join("ORCHESTRATOR.md")).unwrap();
    assert!(
        orch.contains("--reviews <slug>"),
        "ORCHESTRATOR.md must document --reviews <slug>:\n{orch}"
    );
    assert!(
        !orch.contains("--base-ref orq/"),
        "ORCHESTRATOR.md must not tell Central to verify with --base-ref orq/:\n{orch}"
    );
    assert!(
        !orch.to_ascii_lowercase().contains("verifier.md")
            && !orch.to_ascii_lowercase().contains("verifier template"),
        "ORCHESTRATOR.md must not mention a verifier template:\n{orch}"
    );

    let symptom_pos = orch
        .find("### Write the Task From the Symptom")
        .expect("missing '### Write the Task From the Symptom' section");
    let verify_pos = orch
        .find("### Verify Every Implementation")
        .expect("missing '### Verify Every Implementation' section");
    assert!(
        symptom_pos < verify_pos,
        "'Write the Task From the Symptom' must appear before 'Verify Every Implementation'"
    );

    for needle in [
        "hint, not the task",
        "not a fence",
        "listens on a port",
        "real data or another program's output",
        "never the implementer's report or reasoning",
        "same verifier",
        "read-only against the user's real data",
        "hc read <slug>",
        "hc attach <slug>",
    ] {
        assert!(
            orch.contains(needle),
            "ORCHESTRATOR.md missing '{needle}':\n{orch}"
        );
    }
}

#[test]
fn test_brain_init_says_that_old_templates_are_not_read_and_leaves_them() {
    let env = BrainCentralTestEnv::new();
    let templates = env.config_dir.join("templates");
    fs::create_dir_all(&templates).unwrap();
    fs::write(templates.join("worker.md"), "OLD_TEMPLATE_RULE\n").unwrap();

    for args in [&["brain", "init"][..], &["brain", "init", "--force"][..]] {
        let out = env.run(args);
        assert!(out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        let notes: Vec<_> = err
            .lines()
            .filter(|l| l.contains("not read any more"))
            .collect();
        assert_eq!(notes.len(), 1, "{err}");
        assert!(notes[0].contains(templates.to_str().unwrap()), "{err}");
    }
    assert_eq!(
        fs::read_to_string(templates.join("worker.md")).unwrap(),
        "OLD_TEMPLATE_RULE\n"
    );
    assert_eq!(fs::read_dir(&templates).unwrap().count(), 1);
}

const TRELLO_SKILL: &str = include_str!("../skills/trello-cards/SKILL.md");
const TRELLO_SKILL_DIRS: [&str; 3] = [".claude", ".claude/skills", ".claude/skills/trello-cards"];
const TRELLO_SKILL_FILE: &str = ".claude/skills/trello-cards/SKILL.md";

fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Every file under `dir` with its content and its mode, and every folder with its mode.
fn tree_of(dir: &Path) -> std::collections::BTreeMap<PathBuf, (u32, Vec<u8>)> {
    let mut tree = std::collections::BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            tree.insert(path.clone(), (mode_of(&path), Vec::new()));
            tree.extend(tree_of(&path));
        } else {
            tree.insert(path.clone(), (mode_of(&path), fs::read(&path).unwrap()));
        }
    }
    tree
}

fn init_json(env: &BrainCentralTestEnv, args: &[&str]) -> Value {
    let out = env.run(&[&["brain", "init", "--json"], args].concat());
    assert!(
        out.status.success(),
        "brain init failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("parse init json")
}

#[test]
fn test_brain_init_creates_the_trello_skill_where_central_starts() {
    let env = BrainCentralTestEnv::new();
    init_json(&env, &[]);

    let plan = env.run(&["central", "--dry-run", "--json"]);
    let plan: Value = serde_json::from_slice(&plan.stdout).unwrap();
    let file = Path::new(plan["cwd"].as_str().unwrap()).join(TRELLO_SKILL_FILE);
    assert_eq!(fs::read(&file).unwrap(), TRELLO_SKILL.as_bytes());
    assert_eq!(mode_of(&file), 0o600);
    for dir in TRELLO_SKILL_DIRS {
        assert_eq!(mode_of(&env.config_dir.join(dir)), 0o700, "{dir}");
    }
}

#[test]
fn test_brain_init_adds_only_the_trello_skill_to_a_brain_without_it() {
    let env = BrainCentralTestEnv::new();
    init_json(&env, &[]);
    let _ = fs::remove_dir_all(env.config_dir.join(".claude"));

    // What the user has there, with modes that are not ours
    let skills = env.config_dir.join(".claude/skills");
    fs::create_dir_all(skills.join("mine")).unwrap();
    fs::write(skills.join("mine/SKILL.md"), "mine\n").unwrap();
    fs::write(env.config_dir.join(".claude/settings.local.json"), "{}\n").unwrap();
    for dir in [".claude", ".claude/skills", ".claude/skills/mine"] {
        fs::set_permissions(env.config_dir.join(dir), fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(env.config_dir.join("ORCHESTRATOR.md"), "# Mine\n").unwrap();
    let before = tree_of(&env.config_dir);

    let json = init_json(&env, &[]);
    let file = env.config_dir.join(TRELLO_SKILL_FILE);
    assert_eq!(json["created"], serde_json::json!([file]));
    assert_eq!(json["skipped"].as_array().unwrap().len(), 6);

    let mut after = tree_of(&env.config_dir);
    assert_eq!(
        after.remove(&file),
        Some((0o600, TRELLO_SKILL.as_bytes().to_vec()))
    );
    assert_eq!(
        after.remove(file.parent().unwrap()),
        Some((0o700, Vec::new()))
    );
    assert_eq!(after, before);

    // Neither does `--force` touch what is not ours
    fs::set_permissions(file.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
    let before = tree_of(&env.config_dir.join(".claude"));
    init_json(&env, &["--force"]);
    assert_eq!(tree_of(&env.config_dir.join(".claude")), before);
}

#[test]
fn test_brain_init_keeps_an_edited_trello_skill_until_force() {
    let env = BrainCentralTestEnv::new();
    init_json(&env, &[]);
    let file = env.config_dir.join(TRELLO_SKILL_FILE);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "edited\n").unwrap();

    let json = init_json(&env, &[]);
    assert!(
        json["skipped"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!(file)),
        "{json}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "edited\n");

    let json = init_json(&env, &["--force"]);
    assert!(
        json["created"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!(file)),
        "{json}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), TRELLO_SKILL);
}

#[test]
fn test_brain_init_and_its_dry_run_refuse_links_and_wrong_types_on_the_way_to_the_trello_skill() {
    for rel in TRELLO_SKILL_DIRS.into_iter().chain([TRELLO_SKILL_FILE]) {
        for kind in ["link", "dangling link", "wrong type"] {
            let env = BrainCentralTestEnv::new();
            let path = env.config_dir.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let outside = env._root.path().join("outside");
            let is_file = rel == TRELLO_SKILL_FILE;
            match (kind, is_file) {
                ("link", true) => fs::write(&outside, "outside\n").unwrap(),
                ("link", false) => fs::create_dir(&outside).unwrap(),
                ("wrong type", true) => fs::create_dir(&path).unwrap(),
                ("wrong type", false) => fs::write(&path, "a file\n").unwrap(),
                _ => {}
            }
            if kind != "wrong type" {
                symlink(&outside, &path).unwrap();
            }
            let expected = match (kind, is_file) {
                ("wrong type", true) => "not a regular file",
                ("wrong type", false) => "not a directory",
                _ => "symlink",
            };

            for args in [
                &["central", "--init", "--dry-run"][..],
                &["brain", "init"],
                &["brain", "init", "--force"],
            ] {
                let out = env.run(args);
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert!(!out.status.success(), "{args:?} took {kind} at {rel}");
                assert!(
                    stderr.contains(expected) && stderr.contains(path.to_str().unwrap()),
                    "{args:?}, {kind} at {rel}: {stderr}"
                );
                assert!(!env.config_dir.join("config.toml").exists(), "{args:?}");
                if args[0] == "central" {
                    assert!(!env.config_dir.join("roles").exists(), "dry run wrote");
                }
            }
            if kind == "link" && !is_file {
                assert_eq!(fs::read_dir(&outside).unwrap().count(), 0, "{rel}");
            } else if kind == "link" {
                assert_eq!(fs::read_to_string(&outside).unwrap(), "outside\n");
            } else {
                assert!(!outside.exists(), "{rel}");
            }
        }
    }
}

#[test]
fn test_brain_status_shows_if_the_trello_skill_is_there() {
    let env = BrainCentralTestEnv::new();
    let status = |present: bool| {
        let json = env.run(&["brain", "status", "--json"]);
        let json: Value = serde_json::from_slice(&json.stdout).unwrap();
        assert_eq!(json["has_trello_cards_skill"], present, "{json}");
        let text = env.run(&["brain", "status"]);
        let text = String::from_utf8_lossy(&text.stdout).into_owned();
        let label = if present { "present" } else { "missing" };
        assert!(
            text.contains(&format!("  {:<26}{label}\n", "skills/trello-cards:")),
            "{text}"
        );
    };
    status(false);
    init_json(&env, &[]);
    status(true);
    fs::remove_file(env.config_dir.join(TRELLO_SKILL_FILE)).unwrap();
    status(false);
}

#[test]
fn test_central_starts_without_the_trello_skill_and_with_a_linked_claude_folder() {
    let env = BrainCentralTestEnv::new();
    init_json(&env, &[]);
    let dot_claude = env.config_dir.join(".claude");
    let _ = fs::remove_dir_all(&dot_claude);
    assert!(env.run(&["central", "--here"]).status.success());
    assert!(!dot_claude.exists());

    let outside = env._root.path().join("outside");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, &dot_claude).unwrap();
    let out = env.run(&["central", "--here"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
