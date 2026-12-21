use serde_json::Value;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct TestEnv {
    _root: TempDir,
    real_home: PathBuf,
    config_dir: PathBuf,
    data_dir: PathBuf,
    fake_agy: PathBuf,
}

impl TestEnv {
    fn new(agy_script: &str) -> Self {
        let root = TempDir::new().expect("create tempdir");
        let real_home = root.path().join("real-home");
        let config_dir = root.path().join("config");
        let data_dir = root.path().join("data");
        fs::create_dir_all(&real_home).unwrap();
        fs::create_dir_all(real_home.join(".ssh")).unwrap();
        fs::create_dir_all(real_home.join(".config/gh")).unwrap();
        fs::write(real_home.join(".gitconfig"), "[user]\n\tname = Test\n").unwrap();
        fs::write(real_home.join(".ssh/config"), "Host example\n").unwrap();
        fs::write(real_home.join(".config/gh/hosts.yml"), "github.com: {}\n").unwrap();

        let fake_agy = root.path().join("fake-agy");
        fs::write(&fake_agy, agy_script).unwrap();
        let mut perms = fs::metadata(&fake_agy).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_agy, perms).unwrap();

        Self {
            _root: root,
            real_home,
            config_dir,
            data_dir,
            fake_agy,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
            .env("HOME", &self.real_home)
            .env("VESAPA_GALAXY_AGY_BIN", &self.fake_agy)
            .env_remove("VESAPA_GALAXY_REAL_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("CARGO_HOME")
            .env_remove("RUSTUP_HOME")
            .env_remove("GIT_CONFIG_GLOBAL")
            .arg("--config-dir")
            .arg(&self.config_dir)
            .arg("--data-dir")
            .arg(&self.data_dir)
            .args(args)
            .output()
            .expect("run vesapa-galaxy")
    }
}

const DEFAULT_FAKE_AGY: &str = r#"#!/usr/bin/env sh
set -eu
if [ "${1:-}" = "acp" ] && [ "${2:-}" = "--login" ]; then
  if [ "${AGY_CLI_FORCE_FILE_TOKEN_STORAGE:-}" != "1" ]; then
    echo "missing AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1" >&2
    exit 2
  fi
  mkdir -p "$HOME/.gemini/antigravity-cli"
  printf 'stub-token-for-test' > "$HOME/.gemini/antigravity-cli/antigravity-oauth-token"
  # Also record preserved env vars for verification
  printf 'XDG_CONFIG_HOME=%s\nCARGO_HOME=%s\nGIT_CONFIG_GLOBAL=%s\n' \
    "${XDG_CONFIG_HOME:-}" "${CARGO_HOME:-}" "${GIT_CONFIG_GLOBAL:-}" \
    > "$HOME/.gemini/antigravity-cli/env-probe.txt"
  exit 0
fi

if [ "${1:-}" = "usage" ] && [ "${2:-}" = "--json" ]; then
  case "$HOME" in
    */agy-accounts/acct-a)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.92,"reset_time":"2026-12-20T00:00:00Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":1.0,"reset_time":"2026-12-17T05:00:00Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":1.0,"reset_time":"1970-01-01T00:00:00Z"},{"id":"3p-5h","window":"5h","remaining_fraction":1.0,"reset_time":"1970-01-01T00:00:00Z"}]}]}}}'
      exit 0
      ;;
    */agy-accounts/acct-broken)
      echo "not authenticated" >&2
      exit 1
      ;;
    *)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.50,"reset_time":"2026-12-18T00:00:00Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":0.40,"reset_time":"2026-12-17T01:00:00Z"}]}]}}}'
      exit 0
      ;;
  esac
fi

echo "unexpected args: $*" >&2
exit 99
"#;

#[test]
fn test_accounts_add_isolates_gemini_and_preserves_dev_tooling() {
    let env = TestEnv::new(DEFAULT_FAKE_AGY);
    let out = env.run(&["accounts", "add", "acct-a"]);
    assert!(
        out.status.success(),
        "add should succeed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let acct_dir = env.data_dir.join("agy-accounts/acct-a");
    assert!(acct_dir.is_dir());
    let mode = fs::metadata(&acct_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700, "account dir must be 0700");

    // .gemini must be a real directory, NOT a symlink
    let gemini_meta = fs::symlink_metadata(acct_dir.join(".gemini")).unwrap();
    assert!(gemini_meta.is_dir());
    assert!(!gemini_meta.file_type().is_symlink());
    assert!(
        acct_dir
            .join(".gemini/antigravity-cli/antigravity-oauth-token")
            .is_file()
    );

    // Dev tooling entries from real_home are symlinked, never copied
    for entry in [".gitconfig", ".ssh", ".config"] {
        let link = acct_dir.join(entry);
        let meta = fs::symlink_metadata(&link).unwrap();
        assert!(meta.file_type().is_symlink(), "{entry} should be a symlink");
        assert_eq!(fs::read_link(&link).unwrap(), env.real_home.join(entry));
    }

    // Preserved env vars reached the login process
    let probe = fs::read_to_string(acct_dir.join(".gemini/antigravity-cli/env-probe.txt")).unwrap();
    assert!(probe.contains(&format!(
        "XDG_CONFIG_HOME={}",
        env.real_home.join(".config").display()
    )));
    assert!(probe.contains(&format!(
        "CARGO_HOME={}",
        env.real_home.join(".cargo").display()
    )));
    assert!(probe.contains(&format!(
        "GIT_CONFIG_GLOBAL={}",
        env.real_home.join(".gitconfig").display()
    )));
}

#[test]
fn test_accounts_add_rejects_reserved_and_duplicate_names_without_mutating() {
    let env = TestEnv::new(DEFAULT_FAKE_AGY);

    let bad = env.run(&["accounts", "add", "default"]);
    assert!(!bad.status.success());
    assert!(!env.data_dir.join("agy-accounts/default").exists());

    let first = env.run(&["accounts", "add", "acct-a"]);
    assert!(first.status.success());

    let dup = env.run(&["accounts", "add", "acct-a"]);
    assert!(!dup.status.success());
    let stderr = String::from_utf8_lossy(&dup.stderr);
    assert!(
        stderr.contains("already exists"),
        "expected duplicate error, got: {stderr}"
    );
}

#[test]
fn test_accounts_add_cleans_up_directory_when_login_fails() {
    let failing_agy = "#!/usr/bin/env sh\necho 'login cancelled' >&2\nexit 1\n";
    let env = TestEnv::new(failing_agy);

    let out = env.run(&["accounts", "add", "acct-fail"]);
    assert!(!out.status.success());
    assert!(
        !env.data_dir.join("agy-accounts/acct-fail").exists(),
        "failed login must not leave an empty ghost profile"
    );
}

#[test]
fn test_accounts_list_and_usage_json() {
    let env = TestEnv::new(DEFAULT_FAKE_AGY);
    assert!(env.run(&["accounts", "add", "acct-a"]).status.success());
    assert!(
        env.run(&["accounts", "add", "acct-broken", "--no-login"])
            .status
            .success()
    );

    let list_out = env.run(&["accounts", "list", "--json"]);
    assert!(list_out.status.success());
    let list_json: Value = serde_json::from_slice(&list_out.stdout).expect("valid JSON");
    let items = list_json.as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["name"], "default");
    assert_eq!(items[0]["kind"], "system");
    assert_eq!(items[1]["name"], "acct-a");
    assert_eq!(items[1]["kind"], "isolated");
    assert_eq!(items[1]["has_token"], true);
    assert_eq!(items[2]["name"], "acct-broken");
    assert_eq!(items[2]["has_token"], false);

    let usage_out = env.run(&["accounts", "usage", "--json"]);
    assert!(
        usage_out.status.success(),
        "usage should succeed even if one account errors: stderr={}",
        String::from_utf8_lossy(&usage_out.stderr)
    );
    let usage_json: Value = serde_json::from_slice(&usage_out.stdout).expect("valid JSON");
    let reports = usage_json.as_array().unwrap();
    assert_eq!(reports.len(), 3);

    let acct_a = reports.iter().find(|r| r["name"] == "acct-a").unwrap();
    assert!(acct_a["error"].is_null());
    assert!((acct_a["gemini_5h"]["remaining_fraction"].as_f64().unwrap() - 1.0).abs() < 1e-6);
    assert!(
        (acct_a["gemini_weekly"]["remaining_fraction"]
            .as_f64()
            .unwrap()
            - 0.92)
            .abs()
            < 1e-6
    );

    let broken = reports.iter().find(|r| r["name"] == "acct-broken").unwrap();
    assert!(
        broken["error"]
            .as_str()
            .unwrap_or("")
            .contains("not authenticated")
    );
}

#[test]
fn test_accounts_remove_requires_force_when_token_exists_and_preserves_real_home() {
    let env = TestEnv::new(DEFAULT_FAKE_AGY);
    assert!(env.run(&["accounts", "add", "acct-a"]).status.success());

    // Without --force: refused and profile stays intact
    let blocked = env.run(&["accounts", "remove", "acct-a"]);
    assert!(!blocked.status.success());
    assert!(env.data_dir.join("agy-accounts/acct-a").is_dir());

    // With --force: removes profile ONLY, real_home files untouched
    let removed = env.run(&["accounts", "remove", "acct-a", "--force"]);
    assert!(
        removed.status.success(),
        "remove --force should succeed: stderr={}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert!(!env.data_dir.join("agy-accounts/acct-a").exists());
    assert!(Path::new(&env.real_home.join(".gitconfig")).is_file());
    assert!(Path::new(&env.real_home.join(".ssh/config")).is_file());
    assert!(Path::new(&env.real_home.join(".config/gh/hosts.yml")).is_file());
}

#[test]
fn test_accounts_symlinks_are_refused_and_ignored() {
    let env = TestEnv::new(DEFAULT_FAKE_AGY);
    assert!(
        env.run(&["accounts", "add", "acct-real", "--no-login"])
            .status
            .success()
    );

    // Check agy-accounts dir and .gemini permissions are 0700
    let accounts_mode = fs::metadata(env.data_dir.join("agy-accounts"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(accounts_mode, 0o700, "agy-accounts dir must be 0700");

    let gemini_mode = fs::metadata(env.data_dir.join("agy-accounts/acct-real/.gemini"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(gemini_mode, 0o700, ".gemini dir must be 0700");

    // Place a symlink inside agy-accounts/
    let external_target = env._root.path().join("external-dir");
    fs::create_dir_all(&external_target).unwrap();
    let linked_acct = env.data_dir.join("agy-accounts/acct-link");
    symlink(&external_target, &linked_acct).unwrap();

    // list ignores symlinks under agy-accounts/
    let list_out = env.run(&["accounts", "list", "--json"]);
    assert!(list_out.status.success());
    let items: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    let names: Vec<&str> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["default", "acct-real"]);

    // add refuses existing symlink with "already exists"
    let add_link = env.run(&["accounts", "add", "acct-link", "--no-login"]);
    assert!(!add_link.status.success());
    assert!(
        String::from_utf8_lossy(&add_link.stderr).contains("already exists"),
        "stderr={}",
        String::from_utf8_lossy(&add_link.stderr)
    );

    // remove refuses symlink and leaves target intact
    let rm_link = env.run(&["accounts", "remove", "acct-link", "--force"]);
    assert!(!rm_link.status.success());
    assert!(external_target.is_dir());
    assert!(fs::symlink_metadata(&linked_acct).is_ok());

    // Symlinked agy-accounts root directory itself is refused
    let env2 = TestEnv::new(DEFAULT_FAKE_AGY);
    fs::create_dir_all(&env2.data_dir).unwrap();
    let other_root = env2._root.path().join("other-accounts");
    fs::create_dir_all(&other_root).unwrap();
    symlink(&other_root, env2.data_dir.join("agy-accounts")).unwrap();

    let add_under_symlink = env2.run(&["accounts", "add", "acct-a", "--no-login"]);
    assert!(!add_under_symlink.status.success());
    assert!(
        String::from_utf8_lossy(&add_under_symlink.stderr).contains("symlink"),
        "stderr={}",
        String::from_utf8_lossy(&add_under_symlink.stderr)
    );
}

#[test]
fn test_accounts_usage_single_account_and_agy_bin_flag() {
    let probe_agy = r#"#!/usr/bin/env sh
set -eu
if [ "${1:-}" = "usage" ] && [ "${2:-}" = "--json" ]; then
  if [ "$HOME" = "$EXPECTED_REAL_HOME" ] && [ -n "${AGY_CLI_FORCE_FILE_TOKEN_STORAGE:-}" ]; then
    echo "default account must not force file token storage" >&2
    exit 3
  fi
  echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.80,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.70,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
  exit 0
fi
exit 1
"#;
    let env = TestEnv::new(probe_agy);
    assert!(
        env.run(&["accounts", "add", "acct-a", "--no-login"])
            .status
            .success()
    );

    // Explicitly pass --agy-bin without VESAPA_GALAXY_AGY_BIN env var
    let single_out = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
        .env("HOME", &env.real_home)
        .env("EXPECTED_REAL_HOME", &env.real_home)
        .env_remove("VESAPA_GALAXY_REAL_HOME")
        .env_remove("VESAPA_GALAXY_AGY_BIN")
        .arg("--config-dir")
        .arg(&env.config_dir)
        .arg("--data-dir")
        .arg(&env.data_dir)
        .args([
            "accounts",
            "usage",
            "--account",
            "acct-a",
            "--json",
            "--agy-bin",
        ])
        .arg(&env.fake_agy)
        .output()
        .expect("run usage --account acct-a");

    assert!(
        single_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&single_out.stderr)
    );
    let reports: Value = serde_json::from_slice(&single_out.stdout).unwrap();
    let arr = reports.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["name"], "acct-a");
    assert!(arr[0]["error"].is_null());

    // Querying default clears AGY_CLI_FORCE_FILE_TOKEN_STORAGE even if set in parent env
    let default_out = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
        .env("HOME", &env.real_home)
        .env("EXPECTED_REAL_HOME", &env.real_home)
        .env_remove("VESAPA_GALAXY_REAL_HOME")
        .env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1")
        .env("VESAPA_GALAXY_AGY_BIN", &env.fake_agy)
        .arg("--config-dir")
        .arg(&env.config_dir)
        .arg("--data-dir")
        .arg(&env.data_dir)
        .args(["accounts", "usage", "--account", "default", "--json"])
        .output()
        .expect("run usage --account default");
    assert!(
        default_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&default_out.stderr)
    );
    let default_reports: Value = serde_json::from_slice(&default_out.stdout).unwrap();
    assert!(default_reports[0]["error"].is_null());

    // Non-existent account fails cleanly
    let missing_out = env.run(&["accounts", "usage", "--account", "does-not-exist", "--json"]);
    assert!(!missing_out.status.success());
    assert!(
        String::from_utf8_lossy(&missing_out.stderr).contains("does-not-exist"),
        "stderr={}",
        String::from_utf8_lossy(&missing_out.stderr)
    );
}

#[test]
fn test_accounts_remove_conversations_guard_and_empty_removal() {
    let env = TestEnv::new(DEFAULT_FAKE_AGY);

    // Empty profile (--no-login) can be removed without --force
    assert!(
        env.run(&["accounts", "add", "acct-empty", "--no-login"])
            .status
            .success()
    );
    let rm_empty = env.run(&["accounts", "remove", "acct-empty"]);
    assert!(
        rm_empty.status.success(),
        "empty profile should remove without --force: stderr={}",
        String::from_utf8_lossy(&rm_empty.stderr)
    );
    assert!(!env.data_dir.join("agy-accounts/acct-empty").exists());

    // Profile with conversations requires --force
    assert!(
        env.run(&["accounts", "add", "acct-conv", "--no-login"])
            .status
            .success()
    );
    fs::create_dir_all(
        env.data_dir
            .join("agy-accounts/acct-conv/.gemini/antigravity-cli/conversations"),
    )
    .unwrap();

    let blocked = env.run(&["accounts", "remove", "acct-conv"]);
    assert!(!blocked.status.success());
    assert!(
        String::from_utf8_lossy(&blocked.stderr).contains("--force"),
        "stderr={}",
        String::from_utf8_lossy(&blocked.stderr)
    );
    assert!(env.data_dir.join("agy-accounts/acct-conv").is_dir());

    let forced = env.run(&["accounts", "remove", "acct-conv", "--force"]);
    assert!(forced.status.success());
    assert!(!env.data_dir.join("agy-accounts/acct-conv").exists());

    // Reserved names and missing accounts are rejected cleanly
    assert!(!env.run(&["accounts", "remove", "default"]).status.success());
    assert!(!env.run(&["accounts", "remove", "auto"]).status.success());
    assert!(!env.run(&["accounts", "remove", "missing"]).status.success());
}

#[test]
fn test_accounts_human_tables_and_symlinks_local_cache() {
    let env = TestEnv::new(DEFAULT_FAKE_AGY);
    fs::create_dir_all(env.real_home.join(".local")).unwrap();
    fs::create_dir_all(env.real_home.join(".cache")).unwrap();

    assert!(env.run(&["accounts", "add", "acct-a"]).status.success());
    let acct_dir = env.data_dir.join("agy-accounts/acct-a");
    for entry in [".local", ".cache"] {
        let link = acct_dir.join(entry);
        let meta = fs::symlink_metadata(&link).unwrap();
        assert!(meta.file_type().is_symlink(), "{entry} should be symlinked");
        assert_eq!(fs::read_link(&link).unwrap(), env.real_home.join(entry));
    }

    let list_human = env.run(&["accounts", "list"]);
    assert!(list_human.status.success());
    let list_stdout = String::from_utf8_lossy(&list_human.stdout);
    assert!(list_stdout.contains("NAME"));
    assert!(list_stdout.contains("default"));
    assert!(list_stdout.contains("acct-a"));

    let usage_human = env.run(&["accounts", "usage"]);
    assert!(usage_human.status.success());
    let usage_stdout = String::from_utf8_lossy(&usage_human.stdout);
    assert!(usage_stdout.contains("GEMINI 5H"));
    assert!(usage_stdout.contains("acct-a"));
    assert!(usage_stdout.contains("100%"));
    assert!(usage_stdout.contains("92%"));
    assert!(usage_stdout.contains("Recommended account: acct-a"));
}

#[test]
fn test_accounts_isolated_env_preserves_xdg_git_config_without_dot_gitconfig() {
    let probe_git_agy = r#"#!/usr/bin/env sh
set -eu
if [ "${1:-}" = "acp" ] && [ "${2:-}" = "--login" ]; then
  name="$(git config --get user.name)"
  if [ "$name" != "XDG Git User" ]; then
    echo "unexpected git user.name: $name" >&2
    exit 10
  fi
  git config --global --list >/dev/null
  exit 0
fi
exit 1
"#;
    let env = TestEnv::new(probe_git_agy);
    fs::remove_file(env.real_home.join(".gitconfig")).unwrap();
    fs::create_dir_all(env.real_home.join(".config/git")).unwrap();
    fs::write(
        env.real_home.join(".config/git/config"),
        "[user]\n\tname = XDG Git User\n\temail = xdg@example.com\n",
    )
    .unwrap();

    let out = env.run(&["accounts", "add", "git-xdg"]);
    assert!(
        out.status.success(),
        "isolated env should preserve XDG git config when ~/.gitconfig is absent: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn test_accounts_list_and_usage_ignore_invalid_or_reserved_directories() {
    let env = TestEnv::new(DEFAULT_FAKE_AGY);
    assert!(
        env.run(&["accounts", "add", "acct-a", "--no-login"])
            .status
            .success()
    );

    let accounts_dir = env.data_dir.join("agy-accounts");
    fs::create_dir_all(accounts_dir.join("default")).unwrap();
    fs::create_dir_all(accounts_dir.join("auto")).unwrap();
    fs::create_dir_all(accounts_dir.join(".hidden")).unwrap();
    fs::create_dir_all(accounts_dir.join("BadName")).unwrap();

    let list_out = env.run(&["accounts", "list", "--json"]);
    assert!(list_out.status.success());
    let items: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    let names: Vec<&str> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["default", "acct-a"]);

    let usage_out = env.run(&["accounts", "usage", "--json"]);
    assert!(usage_out.status.success());
    let reports: Value = serde_json::from_slice(&usage_out.stdout).unwrap();
    let report_names: Vec<&str> = reports
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(report_names, vec!["default", "acct-a"]);
}

#[test]
fn test_accounts_remove_nested_default_data_dir_does_not_follow_local_cycle() {
    let env = TestEnv::new(DEFAULT_FAKE_AGY);
    let sentinel = env.real_home.join(".local/share/other-app/important.txt");
    fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
    fs::write(&sentinel, "do-not-delete").unwrap();

    let run_default_data = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
            .env("HOME", &env.real_home)
            .env_remove("VESAPA_GALAXY_REAL_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .args(args)
            .output()
            .expect("run vesapa-galaxy")
    };

    assert!(
        run_default_data(&["accounts", "add", "acct-other", "--no-login"])
            .status
            .success()
    );
    assert!(
        run_default_data(&["accounts", "add", "acct-cycle", "--no-login"])
            .status
            .success()
    );

    let acct_cycle = env
        .real_home
        .join(".local/share/vesapa-galaxy/agy-accounts/acct-cycle");
    assert!(
        fs::symlink_metadata(acct_cycle.join(".local"))
            .unwrap()
            .file_type()
            .is_symlink()
    );

    assert!(
        run_default_data(&["accounts", "remove", "acct-cycle"])
            .status
            .success()
    );
    assert!(!acct_cycle.exists());
    assert!(
        env.real_home
            .join(".local/share/vesapa-galaxy/agy-accounts/acct-other")
            .is_dir()
    );
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "do-not-delete");
}

#[test]
fn test_accounts_list_from_isolated_agy_home_resolves_default_to_real_home_only_when_valid() {
    let env = TestEnv::new(DEFAULT_FAKE_AGY);
    assert!(
        env.run(&["accounts", "add", "leader-acct", "--no-login"])
            .status
            .success()
    );
    let isolated_home = env.data_dir.join("agy-accounts/leader-acct");
    let regular_file = env._root.path().join("not-a-dir");
    fs::write(&regular_file, "file").unwrap();

    // When running inside an isolated agy leader (HOME=<account dir>, VESAPA_GALAXY_REAL_HOME=<real home>),
    // `default` resolves to `<real home>`, not `<account dir>`.
    let out = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
        .env("HOME", &isolated_home)
        .env("VESAPA_GALAXY_REAL_HOME", &env.real_home)
        .arg("--config-dir")
        .arg(&env.config_dir)
        .arg("--data-dir")
        .arg(&env.data_dir)
        .args(["accounts", "list", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let list: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(list[0]["name"], "default");
    assert_eq!(
        PathBuf::from(list[0]["home"].as_str().unwrap()),
        env.real_home
    );

    // Invalid VESAPA_GALAXY_REAL_HOME values (relative, missing, regular file) are ignored.
    for bad in [
        "relative/home".to_string(),
        env._root
            .path()
            .join("missing-home")
            .to_string_lossy()
            .into_owned(),
        regular_file.to_string_lossy().into_owned(),
    ] {
        let out_bad = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
            .env("HOME", &isolated_home)
            .env("VESAPA_GALAXY_REAL_HOME", &bad)
            .arg("--config-dir")
            .arg(&env.config_dir)
            .arg("--data-dir")
            .arg(&env.data_dir)
            .args(["accounts", "list", "--json"])
            .output()
            .unwrap();
        assert!(out_bad.status.success());
        let bad_list: Value = serde_json::from_slice(&out_bad.stdout).unwrap();
        assert_eq!(
            PathBuf::from(bad_list[0]["home"].as_str().unwrap()),
            isolated_home,
            "invalid VESAPA_GALAXY_REAL_HOME '{bad}' must be ignored"
        );
    }
}

fn run_bounded_output(mut cmd: Command, limit: Duration) -> Output {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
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
fn test_accounts_usage_times_out_hung_account_and_keeps_healthy_ones() {
    let hung_agy = r#"#!/usr/bin/env sh
set -eu
if [ "${1:-}" = "usage" ] && [ "${2:-}" = "--json" ]; then
  case "$HOME" in
    */agy-accounts/acct-hung)
      exec sleep 60
      ;;
    */agy-accounts/acct-ok)
      echo '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.90,"reset_time":"2026-12-17T05:00:00Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.80,"reset_time":"2026-12-20T00:00:00Z"}]}]}}}'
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
    let env = TestEnv::new(hung_agy);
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

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
    cmd.env("HOME", &env.real_home)
        .env("VESAPA_GALAXY_AGY_BIN", &env.fake_agy)
        .env("VESAPA_GALAXY_AGY_USAGE_TIMEOUT_MS", "300")
        .env_remove("VESAPA_GALAXY_REAL_HOME")
        .arg("--config-dir")
        .arg(&env.config_dir)
        .arg("--data-dir")
        .arg(&env.data_dir)
        .args(["accounts", "usage", "--json"]);

    let out = run_bounded_output(cmd, Duration::from_secs(3));
    assert!(
        out.status.success(),
        "usage should succeed with a timed-out account: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let reports: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    let arr = reports.as_array().unwrap();
    assert_eq!(arr.len(), 3);

    let hung = arr.iter().find(|r| r["name"] == "acct-hung").unwrap();
    let err = hung["error"]
        .as_str()
        .expect("hung account must have error");
    assert!(
        err.contains("did not answer within 300 ms"),
        "expected timeout error, got: {err}"
    );

    let ok = arr.iter().find(|r| r["name"] == "acct-ok").unwrap();
    assert!(ok["error"].is_null(), "acct-ok should succeed: {ok}");
    assert!((ok["gemini_5h"]["remaining_fraction"].as_f64().unwrap() - 0.90).abs() < 1e-6);

    let def = arr.iter().find(|r| r["name"] == "default").unwrap();
    assert!(def["error"].is_null(), "default should succeed: {def}");
}
