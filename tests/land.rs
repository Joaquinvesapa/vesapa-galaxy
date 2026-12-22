use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use tempfile::TempDir;

const CONTRACT: &str = r#"
[[criteria]]
id = "C1"
text = "The session expires in one day"
kind = "command"
run = "grep -q day app.sh"

[[slices]]
id = "T1"
covers = ["C1"]
files = ["app.sh", "new.txt", "seen.tmp", "zeta.txt"]
"#;

struct Env {
    root: TempDir,
    repo: PathBuf,
}

impl Env {
    /// A project that has joined, with the approved task `login-flow` and the run `kid`, which has
    /// not done anything yet. The project runs `check` for every task: `OUT` in it is a folder
    /// outside the repository.
    fn new(check: &str) -> Self {
        Self::with(check, false)
    }

    /// A `private` log is with the notes of Central, and so is the configuration.
    fn with(check: &str, private: bool) -> Self {
        let root = TempDir::new().unwrap();
        let repo = root.path().join("atlas-api");
        for dir in ["home", "out", "atlas-api/galaxy"] {
            fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        let env = Self { root, repo };
        env.git(&["init", "-q", "-b", "main"]);
        env.git(&["config", "user.name", "Test"]);
        env.git(&["config", "user.email", "test@example.com"]);
        fs::write(env.repo.join("app.sh"), "session=never\n").unwrap();
        fs::write(env.repo.join("other.txt"), "other\n").unwrap();
        fs::write(env.repo.join(".gitignore"), "*.tmp\n.orq/\n").unwrap();
        let check = check.replace("OUT", env.out("").to_str().unwrap());
        let config = format!("[[checks]]\nname = \"suite\"\nrun = '''{check}'''\n");
        fs::write(env.repo.join("galaxy/config.toml"), &config).unwrap();
        env.git(&["add", "."]);
        env.git(&["commit", "-q", "-m", "first"]);
        let mut new = vec!["task", "new", "login-flow", "--request", "x", "--json"];
        new.extend(private.then_some("--private"));
        let made: Value = serde_json::from_str(&env.ok(&new)).unwrap();
        let log = PathBuf::from(made["file"].as_str().unwrap());
        if private {
            fs::write(log.ancestors().nth(2).unwrap().join("config.toml"), config).unwrap();
        }
        let text = fs::read_to_string(&log).unwrap();
        fs::write(
            &log,
            text.replacen("\n+++\n# ", &format!("\n{CONTRACT}+++\n# "), 1),
        )
        .unwrap();
        env.ok(&["task", "approve", "login-flow", "--quote", "dale"]);
        let worktree = env.worktree();
        env.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "orq/kid",
            worktree.to_str().unwrap(),
        ]);
        let dir = env.root.path().join("state/runs/kid");
        fs::create_dir_all(&dir).unwrap();
        let meta = json!({
            "slug": "kid", "repo_name": "atlas-api", "repo_root": env.repo, "worktree": worktree,
            "branch": "orq/kid", "runtime": "agy", "role": "worker", "account": null,
            "model": null, "effort": null, "mode": null, "hc_address": "t1", "hc_name": "kid",
            "machine": null, "parent_terminal": null, "parent_run": null,
            "created_at": "2026-01-01T00:00:00Z", "task_ref": "login-flow",
            "prompt_file": dir.join("prompt.md"), "report_file": dir.join("report.md"),
            "learnings_file": dir.join("learnings.md"), "tmp_dir": dir.join("tmp"),
        });
        fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
        env
    }

    /// Its work was done and is proven.
    fn proven(check: &str) -> Self {
        let env = Self::new(check);
        env.work("app.sh", "session=day\n");
        env.ok(&["check", "kid"]);
        env
    }

    fn worktree(&self) -> PathBuf {
        self.repo.join(".orq/kid")
    }

    fn out(&self, name: &str) -> PathBuf {
        self.root.path().join("out").join(name)
    }

    fn log(&self) -> String {
        fs::read_to_string(self.repo.join("galaxy/tasks/login-flow.md")).unwrap()
    }

    fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(dir)
            .env("HOME", self.root.path().join("home"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.repo, args)
    }

    fn main(&self) -> String {
        self.git(&["rev-parse", "main"])
    }

    fn commit(&self, dir: &Path, file: &str, text: &str) {
        fs::write(dir.join(file), text).unwrap();
        self.git_in(dir, &["add", "-f", file]);
        self.git_in(dir, &["commit", "-q", "-m", &format!("change {file}")]);
    }

    fn work(&self, file: &str, text: &str) {
        self.commit(&self.worktree(), file, text);
    }

    fn hook(&self, name: &str, script: &str) {
        let hook = self.repo.join(".git/hooks").join(name);
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
        cmd.env("HOME", self.root.path().join("home"))
            .env_remove("VESAPA_GALAXY_REAL_HOME")
            .env_remove("HC_TERMINAL_ID")
            .current_dir(&self.repo)
            .arg("--config-dir")
            .arg(self.root.path().join("brain"))
            .arg("--data-dir")
            .arg(self.root.path().join("state"))
            .args(args);
        cmd
    }

    fn ok(&self, args: &[&str]) -> String {
        let out: Output = self.command(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// The report of a `land` that got to run the checks.
    fn land(&self) -> Value {
        let out = self.command(&["land", "kid", "--json"]).output().unwrap();
        let report: Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
        assert_eq!(out.status.success(), report["landed"] == true, "{report:#}");
        report
    }

    /// `land` has to refuse because of `why`, with `main` and the files of the user as they were.
    fn refused(&self, why: &str) {
        let before = (self.main(), self.git(&["status", "--porcelain"]));
        let out = self.command(&["land", "kid"]).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{out:?}");
        assert!(err.contains(why), "no {why:?} in: {err}");
        assert_eq!((self.main(), self.git(&["status", "--porcelain"])), before);
    }

    fn status(&self) -> Value {
        serde_json::from_str(&self.ok(&["task", "status", "--json"])).unwrap()
    }

    /// The subjects of what reached `main` without proof.
    fn unproven(&self) -> Vec<String> {
        self.status()["unproven"]
            .as_array()
            .unwrap()
            .iter()
            .map(|commit| commit["subject"].as_str().unwrap().to_string())
            .collect()
    }
}

fn wait(what: &str, is_done: impl Fn() -> bool) {
    for _ in 0..400 {
        if is_done() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("it took too long: {what}");
}

/// Ends `child` and its group, as Ctrl+C in a terminal. That signal is ignored in some shells.
fn interrupt(mut child: Child) {
    let group = format!("-{}", child.id());
    let killed = Command::new("kill").args(["-TERM", "--", &group]).status();
    assert!(killed.unwrap().success());
    assert!(!child.wait().unwrap().success());
}

fn item<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == id)
        .unwrap_or_else(|| panic!("no {id} in {report:#}"))
}

#[test]
fn test_proven_work_lands_and_nothing_else_moves() {
    let env = Env::proven("true");
    // Work of the user, staged and not
    env.commit(&env.repo, "mine.txt", "one\n");
    fs::write(env.repo.join("mine.txt"), "two\n").unwrap();
    fs::write(env.repo.join("other.txt"), "staged\n").unwrap();
    env.git(&["add", "other.txt"]);
    fs::write(env.repo.join("untracked"), "x").unwrap();
    let dirty = env.git(&["status", "--porcelain"]);
    let onto = env.main();
    let kid = env.git(&["rev-parse", "orq/kid"]);

    let report = env.land();
    assert_eq!(item(&report, "C1")["status"], "passed");
    assert_eq!(item(&report, "suite")["status"], "passed");
    let merge = report["merge"].as_str().unwrap();
    assert_eq!(
        env.git(&["show", "-s", "--format=%P", merge]),
        format!("{onto} {kid}")
    );
    // Only the log goes on top
    assert_eq!(env.git(&["rev-parse", "main^"]), merge);
    assert_eq!(report["log_commit"], env.main());
    assert_eq!(
        env.git(&["show", "--format=", "--name-only", "main"]),
        "galaxy/tasks/login-flow.md"
    );
    assert!(env.log().contains("landed run `kid`"), "{}", env.log());
    assert!(env.log().contains("**proven**"), "{}", env.log());
    assert_eq!(
        fs::read_to_string(env.repo.join("app.sh")).unwrap(),
        "session=day\n"
    );
    assert_eq!(env.git(&["status", "--porcelain"]), dirty);
    assert_eq!(env.git(&["rev-parse", "orq/kid"]), kid);
    assert_eq!(env.git(&["stash", "list"]), "");
    assert_eq!(env.status()["tasks"][0]["landed"][0]["merge"], merge);
    assert_eq!(env.unproven(), ["change mine.txt"]);

    // Again, there is nothing to do
    let main = env.main();
    assert_eq!(env.land()["merge"], merge);
    assert_eq!(env.main(), main);

    env.git(&["checkout", "-q", "--", "mine.txt"]);
    env.ok(&["task", "done", "login-flow"]);
    let archived = fs::read_to_string(env.repo.join("galaxy/archive/login-flow.md")).unwrap();
    assert!(archived.contains(". Landed: `kid` as"), "{archived}");
}

#[test]
fn test_merge_that_breaks_the_checks_leaves_main_alone() {
    // Each side passes alone
    let env = Env::proven("! { grep -q day app.sh && grep -q strict other.txt; }");
    env.commit(&env.repo, "other.txt", "strict\n");
    let refs = env.git(&["for-each-ref"]);
    let report = env.land();
    assert_eq!(report["landed"], false);
    assert_eq!(item(&report, "suite")["status"], "failed");
    assert_eq!(item(&report, "C1")["status"], "passed");
    assert_eq!(env.git(&["for-each-ref"]), refs);
    assert_eq!(env.git(&["status", "--porcelain"]), "");
    assert_eq!(
        fs::read_to_string(env.repo.join("app.sh")).unwrap(),
        "session=never\n"
    );
    assert!(!env.log().contains("landed"));
    assert!(env.status()["tasks"][0].get("landed").is_none());
    let text = env.command(&["land", "kid"]).output().unwrap().stdout;
    let text = String::from_utf8(text).unwrap();
    assert!(text.contains("main is still at"), "{text}");

    // The worker corrects it, and it is proven and merged as usual
    env.git_in(&env.worktree(), &["merge", "-q", "main"]);
    env.work("app.sh", "session=1day\n");
    env.refused("other commit");
    env.command(&["check", "kid"]).output().unwrap();
    env.commit(&env.repo, "other.txt", "relaxed\n");
    env.git_in(&env.worktree(), &["merge", "-q", "main"]);
    env.ok(&["check", "kid"]);
    assert_eq!(env.land()["landed"], true);
}

#[test]
fn test_only_proven_work_lands() {
    let env = Env::new("true");
    env.refused("nothing to land");
    env.work("app.sh", "session=day\n");
    env.refused("it has no check");
    env.work("extra.txt", "x\n");
    env.command(&["check", "kid"]).output().unwrap();
    env.refused("waits for user");
    env.work("app.sh", "session=never # again\n");
    env.command(&["check", "kid"]).output().unwrap();
    env.refused("failed");

    let env = Env::proven("true");
    env.work("app.sh", "session=day # more\n");
    env.refused("other commit");

    let env = Env::proven("true");
    let config = env.repo.join("galaxy/config.toml");
    let text = fs::read_to_string(&config).unwrap();
    env.commit(
        &env.repo,
        "galaxy/config.toml",
        &format!("{text}[[checks]]\nname = \"new\"\nrun = \"echo\"\n"),
    );
    env.refused("expired");

    // Its criteria are not the approved ones any more
    let env = Env::proven("true");
    let log = env.log().replace("in one day", "in a day");
    fs::write(env.repo.join("galaxy/tasks/login-flow.md"), log).unwrap();
    env.refused("not approved");
}

#[test]
fn test_conflict_is_explained_and_changes_nothing() {
    let env = Env::proven("true");
    env.commit(&env.repo, "app.sh", "session=week\n");
    env.refused("conflicts with the main checkout in app.sh");
}

#[test]
fn test_uncommitted_files_in_the_way_are_kept_and_checks_are_not_repeated() {
    let env = Env::new("echo x >> OUT/runs");
    env.work("app.sh", "session=day\n");
    env.work("new.txt", "theirs\n");
    env.work("seen.tmp", "theirs\n");
    env.ok(&["check", "kid"]);
    let runs = || fs::read_to_string(env.out("runs")).unwrap().lines().count();
    assert_eq!(runs(), 1);
    for (file, text) in [
        ("app.sh", "session=mine\n"),
        ("new.txt", "mine\n"),
        // Git ignores it, and by default it would write over it
        ("seen.tmp", "mine\n"),
    ] {
        let path = env.repo.join(file);
        let before = fs::read(&path).ok();
        fs::write(&path, text).unwrap();
        env.refused("Git refused to update");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        match before {
            Some(before) => fs::write(&path, before).unwrap(),
            None => fs::remove_file(&path).unwrap(),
        }
    }
    assert_eq!(env.land()["landed"], true);
    assert_eq!(runs(), 2);
}

#[test]
fn test_what_passed_on_one_merge_is_not_reused_for_another() {
    let env = Env::proven("! { grep -q day app.sh && grep -q strict other.txt; }");
    fs::write(env.repo.join("app.sh"), "session=mine\n").unwrap();
    env.refused("Git refused to update");
    env.git(&["checkout", "-q", "--", "app.sh"]);
    env.commit(&env.repo, "other.txt", "strict\n");
    assert_eq!(env.land()["landed"], false);
    assert_eq!(env.git(&["show", "main:app.sh"]), "session=never");
}

#[test]
fn test_command_that_failed_on_the_merge_has_to_pass_twice() {
    let env = Env::proven("echo x >> OUT/runs; [ ! -f OUT/broken ]");
    let runs = || fs::read_to_string(env.out("runs")).unwrap().lines().count();
    fs::write(env.out("broken"), "").unwrap();
    assert_eq!(env.land()["landed"], false);
    assert_eq!(runs(), 2);
    fs::remove_file(env.out("broken")).unwrap();
    // Also if the branch moves in between
    env.commit(&env.repo, "other.txt", "x\n");
    let report = env.land();
    assert_eq!(report["landed"], true);
    assert_eq!(runs(), 4);
    assert!(
        item(&report, "suite")["note"]
            .as_str()
            .unwrap()
            .contains("twice"),
        "{report:#}"
    );
}

#[test]
fn test_what_changes_while_the_checks_run_stops_it() {
    let commit = "git -c user.name=a -c user.email=a@example.com commit -q --allow-empty -m moved";
    for (action, why) in [
        (format!("cd REPO && {commit}"), "or its branch moved"),
        ("cd REPO && git checkout -q -b away".into(), "or its branch"),
        (format!("cd REPO/.orq/kid && {commit}"), "has other commits"),
        (
            "sed -i 's/in one day/in a day/' REPO/galaxy/tasks/login-flow.md".into(),
            "not approved",
        ),
    ] {
        let env = Env::proven("[ ! -f OUT/act ] || sh OUT/act");
        let action = action.replace("REPO", env.repo.to_str().unwrap());
        fs::write(env.out("act"), action).unwrap();
        let out = env.command(&["land", "kid"]).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{out:?}");
        assert!(err.contains(why), "no {why:?} in: {err}");
        assert_eq!(
            fs::read_to_string(env.repo.join("app.sh")).unwrap(),
            "session=never\n",
            "{why}"
        );
        assert!(!env.log().contains("landed"), "{why}");
    }
}

#[test]
fn test_log_that_cannot_be_committed_is_written_later() {
    let env = Env::proven("true");
    env.hook("pre-commit", "exit 1");
    let report = env.land();
    assert_eq!(report["landed"], true);
    assert_eq!(report["merge"], env.main());
    let note = report["notes"][0].as_str().unwrap();
    assert!(note.contains("its log could not be updated"), "{note}");
    assert_eq!(env.git(&["status", "--porcelain"]), "");
    assert!(env.unproven().is_empty());

    fs::remove_file(env.repo.join(".git/hooks/pre-commit")).unwrap();
    assert_eq!(env.land()["log_commit"], env.main());
    assert!(env.log().contains("landed run `kid`"));
}

#[test]
fn test_settings_and_hooks_of_the_user_do_not_change_the_merge() {
    let env = Env::proven("true");
    env.git(&["config", "merge.ff", "false"]);
    env.git(&["config", "merge.autoStash", "true"]);
    env.git(&["config", "branch.main.mergeOptions", "--squash"]);
    env.git(&["config", "log.follow", "true"]);
    env.git(&["config", "log.showSignature", "true"]);
    env.hook(
        "post-merge",
        "echo x > hooked.txt; git add hooked.txt; git commit -q -m hooked",
    );
    let report = env.land();
    assert_eq!(report["merge"], env.git(&["rev-parse", "main~2"]));
    assert_eq!(env.unproven(), ["hooked"]);
}

#[test]
fn test_main_checkout_has_to_be_ready() {
    let env = Env::proven("true");
    let main = env.main();
    env.git(&["checkout", "-q", "--detach"]);
    env.refused("not on a branch");
    env.git(&["checkout", "-q", "main"]);
    fs::write(env.repo.join(".git/REVERT_HEAD"), format!("{main}\n")).unwrap();
    env.refused("half done");
}

#[test]
fn test_status_lists_what_reached_main_without_proof() {
    let env = Env::proven("true");
    assert!(env.unproven().is_empty());
    // By hand, in the ways that Git has
    env.git(&["merge", "-q", "orq/kid"]);
    assert_eq!(env.unproven(), ["change app.sh"]);
    env.git(&["reset", "-q", "--hard", "HEAD^"]);
    env.git(&["merge", "-q", "--no-ff", "-m", "by hand", "orq/kid"]);
    env.commit(&env.repo, "galaxy/config.toml", "");
    assert_eq!(env.unproven(), ["change galaxy/config.toml", "by hand"]);
    let text = env.ok(&["task", "status"]);
    assert!(text.contains("without proof"), "{text}");
    assert!(text.contains("by hand"), "{text}");

    // The user approves each push
    let remote = env.root.path().join("remote.git");
    let remote = remote.to_str().unwrap();
    env.git(&["init", "-q", "--bare", remote]);
    env.git(&["remote", "add", "origin", remote]);
    env.git(&["push", "-q", "-u", "origin", "main"]);
    assert!(env.unproven().is_empty());
    env.commit(&env.repo, "other.txt", "x\n");
    assert_eq!(env.unproven(), ["change other.txt"]);
}

#[test]
fn test_merge_strategy_of_the_user_does_not_replace_what_was_checked() {
    for (name, value) in [
        ("pull.twohead", "ours"),
        ("branch.main.mergeOptions", "-s ours"),
        ("branch.main.mergeOptions", "-s subtree"),
        ("branch.main.mergeOptions", "-s ours --no-commit"),
    ] {
        let env = Env::proven("true");
        env.git(&["config", name, value]);
        let report = env.land();
        assert_eq!(
            report["merge"],
            env.git(&["rev-parse", "main^"]),
            "{name} {value}"
        );
        assert_eq!(env.git(&["show", "main:app.sh"]), "session=day", "{value}");
        assert_eq!(env.git(&["status", "--porcelain"]), "", "{value}");
    }
}

#[test]
fn test_interrupting_it_does_not_leave_half_a_merge() {
    let env = Env::proven("true");
    let started = env.out("started");
    // Git writes the files slowly
    let slow = format!("echo x > {}; sleep 1; cat", started.display());
    env.git(&["config", "filter.slow.smudge", &slow]);
    env.git(&["config", "filter.slow.clean", "cat"]);
    fs::write(
        env.repo.join(".git/info/attributes"),
        "app.sh filter=slow\n",
    )
    .unwrap();
    let child = env
        .command(&["land", "kid"])
        .process_group(0)
        .spawn()
        .unwrap();
    wait("Git writes", || started.exists());
    interrupt(child);
    wait("the merge", || {
        env.git(&["show", "main:app.sh"]) == "session=day"
    });
    wait("the lock", || !env.repo.join(".git/index.lock").exists());
    assert_eq!(env.git(&["status", "--porcelain"]), "");
    assert!(env.unproven().is_empty());
    assert_eq!(env.land()["log_commit"], env.main());
}

#[test]
fn test_another_setup_runs_the_checks_again() {
    for setting in ["setup = \"true\"", "keep = [\"target\"]"] {
        let env = Env::with("echo x >> OUT/runs", true);
        env.work("app.sh", "session=day\n");
        env.ok(&["check", "kid"]);
        let runs = || fs::read_to_string(env.out("runs")).unwrap().lines().count();
        fs::write(env.repo.join("app.sh"), "session=mine\n").unwrap();
        env.refused("Git refused to update");
        assert_eq!(runs(), 2);

        let status = env.status();
        let log = PathBuf::from(status["tasks"][0]["file"].as_str().unwrap());
        let config = log.ancestors().nth(2).unwrap().join("config.toml");
        let text = fs::read_to_string(&config).unwrap();
        fs::write(&config, format!("{setting}\n{text}")).unwrap();
        env.ok(&["check", "kid"]);
        let before = runs();
        env.git(&["checkout", "-q", "--", "app.sh"]);
        assert_eq!(env.land()["landed"], true);
        assert_eq!(runs(), before + 1, "{setting}");
        // Nothing of a private log goes to the repository
        assert_eq!(
            env.git(&["log", "-1", "--format=%s"]),
            "Merge branch 'orq/kid'"
        );
    }
}

#[test]
fn test_pushed_commits_are_not_listed_whatever_the_settings() {
    let env = Env::new("true");
    env.git(&["config", "log.showRoot", "false"]);
    env.commit(&env.repo, "other.txt", "x\n");
    assert_eq!(env.unproven(), ["change other.txt"]);
    let remote = env.root.path().join("remote.git");
    let remote = remote.to_str().unwrap();
    env.git(&["init", "-q", "--bare", remote]);
    env.git(&["remote", "add", "origin", remote]);
    // Without an upstream
    env.git(&["push", "-q", "origin", "main"]);
    assert!(env.unproven().is_empty());
    env.git(&["checkout", "-q", "-b", "away"]);
    assert!(env.unproven().is_empty());
}

#[test]
fn test_merge_by_hand_of_a_pushed_branch_is_listed() {
    let env = Env::proven("true");
    let remote = env.root.path().join("remote.git");
    let remote = remote.to_str().unwrap();
    env.git(&["init", "-q", "--bare", remote]);
    env.git(&["remote", "add", "origin", remote]);
    env.git(&["push", "-q", "origin", "orq/kid"]);
    env.git(&["merge", "-q", "--no-ff", "-m", "by hand", "orq/kid"]);
    assert_eq!(env.unproven(), ["by hand"]);
    env.git(&["push", "-q", "origin", "main"]);
    assert!(env.unproven().is_empty());
}

#[test]
fn test_log_whose_commit_was_interrupted_is_committed_later() {
    let env = Env::proven("true");
    let started = env.out("started");
    env.hook(
        "pre-commit",
        &format!("echo x > {}; sleep 2", started.display()),
    );
    let mut land = env.command(&["land", "kid"]);
    let child = land.process_group(0).spawn().unwrap();
    wait("the hook", || started.exists());
    interrupt(child);
    wait("the lock", || !env.repo.join(".git/index.lock").exists());
    assert!(env.log().contains("landed run `kid`"));
    assert_ne!(env.git(&["status", "--porcelain"]), "");

    fs::remove_file(env.repo.join(".git/hooks/pre-commit")).unwrap();
    assert_eq!(env.land()["log_commit"], env.main());
    assert_eq!(env.git(&["status", "--porcelain"]), "");
    assert_eq!(env.log().matches("landed run `kid`").count(), 1);
    // Once is enough
    assert!(env.land().get("log_commit").is_none());
}

#[test]
fn test_hook_that_leaves_another_commit_is_not_a_landing() {
    let env = Env::proven("true");
    env.hook(
        "post-merge",
        "git reset -q --hard HEAD^1; git commit -q --allow-empty -m other",
    );
    let out = env.command(&["land", "kid"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{out:?}");
    assert!(err.contains("not the merge that was checked"), "{err}");
    assert!(!env.log().contains("landed"));
}

#[test]
fn test_git_does_not_wait_for_a_terminal() {
    let env = Env::proven("true");
    // `script` gives it a terminal where nobody writes
    env.hook("post-merge", "read answer < /dev/tty; echo asked >&2");
    let land = env.command(&["land", "kid"]);
    let mut line = land.get_program().to_str().unwrap().to_string();
    for arg in land.get_args() {
        line.push_str(&format!(" '{}'", arg.to_str().unwrap()));
    }
    let mut child = Command::new("script")
        .args(["-qec", &line, "/dev/null"])
        .env("HOME", env.root.path().join("home"))
        .env_remove("HC_TERMINAL_ID")
        .current_dir(&env.repo)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut end = None;
    for _ in 0..400 {
        end = child.try_wait().unwrap();
        if end.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if end.is_none() {
        child.kill().unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(end.is_some_and(|end| end.success()), "{text}");
    assert!(text.contains("Git or a hook said"), "{text}");
    assert!(env.log().contains("landed run `kid`"));
}

#[test]
fn test_what_git_wrote_before_it_failed_is_explained() {
    for ignored in [false, true] {
        let new = if ignored { "seen.tmp" } else { "new.txt" };
        let env = Env::new("true");
        env.work("app.sh", "session=day\n");
        env.work(new, "theirs\n");
        env.work("zeta.txt", "last\n");
        env.ok(&["check", "kid"]);
        env.git(&["config", "filter.bad.smudge", "exit 1"]);
        env.git(&["config", "filter.bad.clean", "cat"]);
        env.git(&["config", "filter.bad.required", "true"]);
        let attributes = env.repo.join(".git/info/attributes");
        fs::write(&attributes, "zeta.txt filter=bad\n").unwrap();
        fs::write(env.repo.join("other.txt"), "mine\n").unwrap();
        let main = env.main();
        let out = env.command(&["land", "kid"]).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{out:?}");
        assert_eq!(env.main(), main);
        assert!(err.contains("had already written some files"), "{err}");

        // What it says to do is enough
        fs::remove_file(&attributes).unwrap();
        let undo = err.lines().find(|line| line.starts_with("  cd ")).unwrap();
        let undone = Command::new("sh").args(["-c", undo]).output().unwrap();
        assert!(undone.status.success(), "{undone:?}");
        assert_eq!(env.git(&["status", "--porcelain"]), "M other.txt");
        assert!(!env.repo.join(new).exists());
        assert_eq!(env.land()["landed"], true);
    }
}
