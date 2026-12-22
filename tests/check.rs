use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const CONFIG: &str = "[[checks]]\nname = \"syntax\"\nrun = \"sh -n app.sh\"\n";

/// `tests/session.sh` is the test, and `app.sh` the code.
const CRITERION: &str = r#"
[[criteria]]
id = "C1"
text = "The session expires in one day"
kind = "command"
run = "sh tests/session.sh"
fails_before = true
"#;

const SLICE: &str = r#"
[[slices]]
id = "T1"
covers = ["C1"]
files = ["app.sh", "tests/"]
"#;

struct Env {
    root: TempDir,
    repo: PathBuf,
}

impl Env {
    /// A project that has joined, with the approved task `login-flow` and the run `kid`.
    fn new(config: &str, contract: &str) -> Self {
        let root = TempDir::new().unwrap();
        let repo = root.path().join("atlas-api");
        fs::create_dir_all(root.path().join("home")).unwrap();
        fs::create_dir_all(repo.join("galaxy")).unwrap();
        let env = Self { root, repo };
        env.git(&["init", "-q", "-b", "main"]);
        env.git(&["config", "user.name", "Test"]);
        env.git(&["config", "user.email", "test@example.com"]);
        fs::write(env.repo.join("app.sh"), "session=never\n").unwrap();
        fs::write(env.repo.join(".gitignore"), "*.tmp\n.orq/\n").unwrap();
        fs::write(env.repo.join("galaxy/config.toml"), config).unwrap();
        env.git(&["add", "."]);
        env.git(&["commit", "-q", "-m", "first"]);
        env.ok(&["task", "new", "login-flow", "--request", "x"], true);
        env.edit_log("\n+++\n# ", &format!("\n{contract}+++\n# "));
        env.ok(&["task", "approve", "login-flow", "--quote", "dale"], true);
        let worktree = env.worktree();
        env.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "orq/kid",
            worktree.to_str().unwrap(),
        ]);
        env.write_meta("kid", json!({}));
        env
    }

    fn worktree(&self) -> PathBuf {
        self.repo.join(".orq/kid")
    }

    fn log(&self) -> PathBuf {
        self.repo.join("galaxy/tasks/login-flow.md")
    }

    fn edit_log(&self, from: &str, to: &str) {
        let text = fs::read_to_string(self.log()).unwrap();
        assert!(text.contains(from), "{from:?} is not in:\n{text}");
        fs::write(self.log(), text.replacen(from, to, 1)).unwrap();
    }

    fn write_meta(&self, slug: &str, extra: Value) {
        let dir = self.root.path().join("state/runs").join(slug);
        fs::create_dir_all(&dir).unwrap();
        let mut meta = json!({
            "slug": slug, "repo_name": "atlas-api", "repo_root": self.repo,
            "worktree": self.worktree(), "branch": "orq/kid", "runtime": "agy", "role": "worker",
            "account": null, "model": null, "effort": null, "mode": null,
            "hc_address": "t1", "hc_name": slug, "machine": null, "parent_terminal": null,
            "parent_run": null, "created_at": "2026-01-01T00:00:00Z",
            "prompt_file": dir.join("prompt.md"), "report_file": dir.join("report.md"),
            "learnings_file": dir.join("learnings.md"), "tmp_dir": dir.join("tmp"),
        });
        for (key, value) in extra.as_object().unwrap() {
            meta[key] = value.clone();
        }
        fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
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

    /// Runs the program and checks how it ended; its output is the standard one, or the error.
    fn ok(&self, args: &[&str], success: bool) -> String {
        let out: Output = self.command(args).output().unwrap();
        assert_eq!(out.status.success(), success, "{args:?}: {out:?}");
        let text = if success { out.stdout } else { out.stderr };
        String::from_utf8(text).unwrap()
    }

    /// The worker writes these files (`None` deletes one) and commits everything.
    fn work(&self, files: &[(&str, Option<&str>)]) {
        for (name, text) in files {
            let file = self.worktree().join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            match text {
                Some(text) => fs::write(file, text).unwrap(),
                None => fs::remove_file(file).unwrap(),
            }
        }
        self.git_in(&self.worktree(), &["add", "--all"]);
        self.git_in(&self.worktree(), &["commit", "-q", "-m", "work"]);
    }

    fn good_work(&self) {
        self.work(&[
            ("app.sh", Some("session=day\n")),
            ("tests/session.sh", Some("grep -q day app.sh\n")),
        ]);
    }

    fn check(&self) -> Value {
        let out = self
            .command(&["check", "kid", "--task-ref", "login-flow", "--json"])
            .output()
            .unwrap();
        let report: Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
        assert_eq!(
            out.status.success(),
            report["state"] == "proven",
            "{report:#}"
        );
        report
    }

    fn status(&self) -> Value {
        let text = self.ok(&["task", "status", "login-flow", "--json"], true);
        serde_json::from_str::<Value>(&text).unwrap()["tasks"][0]["proofs"][0].clone()
    }
}

fn item<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == id)
        .unwrap_or_else(|| panic!("no {id} in {report:#}"))
}

/// The findings of a report, as `text`.
fn findings(report: &Value) -> Vec<&str> {
    report["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["id"].as_str().unwrap().starts_with('E'))
        .map(|item| item["text"].as_str().unwrap())
        .collect()
}

fn contract() -> String {
    format!("{CRITERION}{SLICE}")
}

#[test]
fn test_good_work_is_proven_without_touching_the_repository() {
    let env = Env::new(CONFIG, &contract());
    env.good_work();
    let refs = env.git(&["for-each-ref"]);
    let worktrees = env.git(&["worktree", "list"]);
    let report = env.check();
    assert_eq!(report["state"], "proven", "{report:#}");
    assert_eq!(item(&report, "C1")["status"], "passed");
    assert_eq!(item(&report, "syntax")["status"], "passed");
    assert_eq!(env.status()["state"], "proven");
    assert_eq!(env.git(&["for-each-ref"]), refs);
    assert_eq!(env.git(&["worktree", "list"]), worktrees);
    assert_eq!(env.git(&["status", "--porcelain"]), "");
    let output = item(&report, "C1")["output"].as_str().unwrap();
    assert_eq!(
        fs::metadata(output).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // Later work is not covered by an earlier proof
    env.work(&[("app.sh", Some("session=day # better\n"))]);
    assert_eq!(env.status()["state"], "expired");
    assert_eq!(env.check()["state"], "proven");
}

#[test]
fn test_false_report_is_detected() {
    let env = Env::new(CONFIG, &contract());
    env.work(&[("tests/session.sh", Some("grep -q day app.sh\n"))]);
    // It would pass in the folder of the worker, thanks to work that was never committed
    fs::write(env.worktree().join("app.sh"), "session=day\n").unwrap();
    let report = env.check();
    assert_eq!(report["state"], "failed");
    assert_eq!(item(&report, "C1")["status"], "failed");
    assert!(
        report["notes"][0]
            .as_str()
            .unwrap()
            .contains("1 uncommitted")
    );
}

#[test]
fn test_ignored_files_do_not_stay_between_checks() {
    let env = Env::new(
        "keep = [\"kept.tmp\"]\n",
        &contract()
            .replace("sh tests/session.sh", "ls; touch kept.tmp left.tmp")
            .replace("fails_before = true", ""),
    );
    for (text, kept) in [("session=day\n", false), ("session=week\n", true)] {
        env.work(&[("app.sh", Some(text))]);
        let report = env.check();
        let output = item(&report, "C1")["output"].as_str().unwrap();
        let output = fs::read_to_string(output).unwrap();
        let files: Vec<&str> = output.lines().skip(1).collect();
        assert!(files.contains(&"app.sh"), "{output}");
        assert_eq!(files.contains(&"kept.tmp"), kept, "{output}");
        assert!(!files.contains(&"left.tmp"), "{output}");
    }
}

#[test]
fn test_useless_test_is_detected() {
    let env = Env::new(CONFIG, &contract());
    env.work(&[
        ("app.sh", Some("session=day\n")),
        ("tests/session.sh", Some("grep -q session app.sh\n")),
    ]);
    let report = env.check();
    assert_eq!(report["state"], "failed", "{report:#}");
    let note = item(&report, "C1")["note"].as_str().unwrap();
    assert!(note.contains("proves nothing"), "{note}");

    // Without a test of its own nothing can be said, and somebody has to look
    let env = Env::new(
        CONFIG,
        &contract().replace("sh tests/session.sh", "grep -q day app.sh"),
    );
    env.work(&[("app.sh", Some("session=day\n"))]);
    let report = env.check();
    assert_eq!(report["state"], "needs-review");
    assert_eq!(item(&report, "C1")["status"], "needs-review");
}

#[test]
fn test_extra_files_wait_for_the_user() {
    let env = Env::new(CONFIG, &contract());
    env.good_work();
    env.work(&[("notes.txt", Some("one\n")), ("other.txt", Some("x\n"))]);
    let report = env.check();
    assert_eq!(report["state"], "waits-for-user");
    assert_eq!(
        findings(&report),
        [
            "file nobody expected: notes.txt",
            "file nobody expected: other.txt"
        ]
    );
    let accept = |id: &str, quote: &[&str], success| {
        let mut args = vec![
            "task",
            "approve",
            "login-flow",
            "--run",
            "kid",
            "--accept",
            id,
        ];
        args.extend(quote);
        env.ok(&args, success)
    };
    assert!(accept("E1", &[], false).contains("--quote"));
    assert!(accept("C1", &["--quote", "dale"], false).contains("not waiting"));
    accept("E1", &["--quote", "dale, dejalo"], true);
    assert_eq!(env.status()["state"], "waits-for-user");
    assert_eq!(item(&env.status(), "E1")["status"], "passed");
    accept("E2", &["--quote", "también"], true);
    assert_eq!(env.status()["state"], "proven");
    let log = fs::read_to_string(env.log()).unwrap();
    assert!(
        log.contains("E1 file nobody expected: notes.txt. User: \"dale, dejalo\""),
        "{log}"
    );
    assert_eq!(env.git(&["status", "--porcelain"]), "");

    // It stays for that file in later commits, and it is not for other files
    env.work(&[("notes.txt", Some("two\n")), ("third.txt", Some("x\n"))]);
    assert!(accept("E3", &["--quote", "dale"], false).contains("expired"));
    let report = env.check();
    assert_eq!(report["state"], "waits-for-user");
    assert_eq!(item(&report, "E1")["status"], "passed");
    assert_eq!(item(&report, "E3")["status"], "waits-for-user");
}

#[test]
fn test_quiet_changes_are_shown() {
    let env = Env::new(
        CONFIG,
        &contract().replace("\"tests/\"", "\"tests/\", \"**\""),
    );
    fs::create_dir_all(env.repo.join("tests")).unwrap();
    fs::write(
        env.repo.join("tests/test_a.py"),
        "def test_one():\n    pass\ndef test_two():\n    pass\n",
    )
    .unwrap();
    fs::write(
        env.repo.join("package.json"),
        "{\"scripts\":{\"test\":\"run\",\"pretest\":\"lint\"}}",
    )
    .unwrap();
    env.git(&["add", "."]);
    env.git(&["commit", "-q", "-m", "more"]);
    env.git_in(&env.worktree(), &["merge", "-q", "main"]);
    env.good_work();
    env.work(&[
        (
            "tests/test_a.py",
            Some("@pytest.mark.skip\ndef test_two():\n    pass\n"),
        ),
        (
            "package.json",
            Some("{\"scripts\":{\"test\":\"true\"},\"dependencies\":{\"left\":\"1\"}}"),
        ),
        (".github/workflows/ci.yml", Some("on: push\n")),
    ]);
    let report = env.check();
    assert_eq!(report["state"], "waits-for-user");
    let mut found = findings(&report);
    found.sort_unstable();
    assert_eq!(
        found,
        [
            "change in what runs the checks: .github/workflows/ci.yml",
            "change in what runs the checks: package.json (test: true, pretest removed)",
            "new dependency: package.json (left)",
            "removed test: tests/test_a.py (test_one)",
            "skipped test: tests/test_a.py (@pytest.mark.skip in test_two)",
        ]
    );
}

#[test]
fn test_run_cannot_change_the_rules() {
    let env = Env::new(CONFIG, &contract());
    env.good_work();
    env.work(&[("galaxy/config.toml", Some("checks = []\n"))]);
    let report = env.check();
    assert_eq!(report["state"], "failed");
    assert!(
        item(&report, "galaxy")["note"]
            .as_str()
            .unwrap()
            .contains("galaxy/config.toml")
    );
    // The rules are still the ones of the main checkout
    assert_eq!(item(&report, "syntax")["status"], "passed");

    // There, only what is committed counts
    fs::write(env.repo.join("galaxy/config.toml"), "checks = []\n").unwrap();
    assert_eq!(item(&env.check(), "syntax")["status"], "passed");
}

#[test]
fn test_change_of_one_criterion_expires_only_its_proof() {
    let two = format!(
        "{CRITERION}\n[[criteria]]\nid = \"C2\"\ntext = \"Counts\"\nkind = \"command\"\nrun = \"echo x >> $COUNT\"\n{}",
        SLICE.replace("[\"C1\"]", "[\"C1\", \"C2\"]")
    );
    let env = Env::new(CONFIG, &two);
    env.good_work();
    let count = env.root.path().join("count");
    let check = |state: &str| {
        let out = env
            .command(&["check", "kid", "--task-ref", "login-flow", "--json"])
            .env("COUNT", &count)
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["state"], state, "{report:#}");
    };
    check("proven");
    env.edit_log(
        "run = \"sh tests/session.sh\"\nfails_before = true\n",
        "run = \"sh ./tests/session.sh\"\nfails_before = true\n",
    );
    assert!(
        env.ok(&["check", "kid", "--task-ref", "login-flow"], false)
            .contains("changed")
    );
    env.ok(&["task", "approve", "login-flow", "--quote", "ok"], true);
    let status = env.status();
    assert_eq!(status["state"], "expired");
    assert_eq!(item(&status, "C1")["status"], "expired");
    assert_eq!(item(&status, "C2")["status"], "passed");
    check("proven");
    // C2 was not run again
    assert_eq!(fs::read_to_string(&count).unwrap(), "x\n");
}

#[test]
fn test_unsteady_command_needs_two_passes_in_a_row() {
    let env = Env::new(
        "",
        &contract()
            .replace(
                "sh tests/session.sh",
                "echo x >> $COUNT; test $(wc -l < $COUNT) -ne 1 -a $(wc -l < $COUNT) -ne 3",
            )
            .replace("fails_before = true", ""),
    );
    env.good_work();
    let count = env.root.path().join("count");
    // Fails; passes and fails; passes twice
    for (state, runs) in [("failed", 1), ("failed", 3), ("proven", 5)] {
        let out = env
            .command(&["check", "kid", "--task-ref", "login-flow", "--json"])
            .env("COUNT", &count)
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["state"], state, "{report:#}");
        assert_eq!(fs::read_to_string(&count).unwrap().lines().count(), runs);
        if runs > 1 {
            assert!(
                item(&report, "C1")["note"]
                    .as_str()
                    .unwrap()
                    .contains("twice")
            );
        }
    }
}

#[test]
fn test_risk_review_and_human_criteria_wait_for_somebody() {
    let more = "\n[[criteria]]\nid = \"C2\"\ntext = \"It looks good\"\nkind = \"human\"\n";
    let env = Env::new(
        &format!("risky_paths = [\"app.*\"]\n{CONFIG}"),
        &format!(
            "{CRITERION}{more}{}",
            SLICE.replace("[\"C1\"]", "[\"C1\", \"C2\"]")
        ),
    );
    env.good_work();
    assert_eq!(env.check()["state"], "waits-for-user");
    let accept = [
        "task",
        "approve",
        "login-flow",
        "--run",
        "kid",
        "--accept",
        "C2",
        "--quote",
        "queda lindo",
    ];
    env.ok(&accept, true);
    let status = env.status();
    assert_eq!(status["state"], "needs-review");
    assert!(status["notes"][0].as_str().unwrap().contains("app.sh"));

    // They approved what they saw, and not what came later
    env.work(&[("app.sh", Some("session=day # ugly\n"))]);
    assert_eq!(item(&env.check(), "C2")["status"], "waits-for-user");
}

#[test]
fn test_setup_runs_first_and_its_failure_is_not_a_pass() {
    let run = contract().replace(
        "sh tests/session.sh",
        "test -f ready.tmp && sh tests/session.sh",
    );
    let env = Env::new("setup = \"touch ready.tmp\"\n", &run);
    env.good_work();
    assert_eq!(env.check()["state"], "proven");

    let env = Env::new("setup = \"exit 7\"\n", &run);
    env.good_work();
    let report = env.check();
    assert_eq!(report["state"], "failed");
    assert!(
        item(&report, "setup")["note"]
            .as_str()
            .unwrap()
            .contains("code 7")
    );
    assert_eq!(item(&report, "C1")["status"], "expired");
}

#[test]
fn test_check_refuses_what_it_cannot_prove() {
    let env = Env::new(CONFIG, &contract());
    let check = |slug: &str, task: &str| env.ok(&["check", slug, "--task-ref", task], false);
    assert!(check("kid", "login-flow").contains("nothing to check"));
    env.good_work();
    assert!(check("kid", "login-flow#T9").contains("no slice 'T9'"));
    assert!(check("kid", "other").contains("not found"));
    assert!(check("nobody", "login-flow").contains("not found"));
    env.write_meta("far", json!({"machine": "box"}));
    assert!(check("far", "login-flow").contains("another machine"));
    env.write_meta("judge", json!({"reviews": "kid"}));
    assert!(check("judge", "login-flow").contains("is a verifier"));

    let hc = env.root.path().join("hc");
    let made = Command::new("sh")
        .args(["-c", "printf '%s\\n' \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(&hc)
        .arg("#!/bin/sh\necho '{\"address\":\"t1\",\"name\":\"kid\",\"state\":\"live\",\"labels\":{\"galaxy\":\"1\",\"slug\":\"kid\",\"role\":\"worker\"}}'")
        .status()
        .unwrap();
    assert!(made.success());
    let out = env
        .command(&["check", "kid", "--task-ref", "login-flow"])
        .env("HC_TERMINAL_ID", "t1")
        .env("VESAPA_GALAXY_HC_BIN", &hc)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("the run 'kid'"));

    env.git(&["rm", "-q", "galaxy/config.toml"]);
    env.git(&["commit", "-q", "-m", "leave"]);
    assert!(check("kid", "login-flow").contains("galaxy/config.toml is missing"));
}

#[test]
fn test_command_of_a_check_cannot_move_the_branches_of_the_user() {
    let env = Env::new(
        CONFIG,
        &contract()
            .replace(
                "sh tests/session.sh",
                "git branch -f main HEAD && git update-ref refs/heads/new HEAD && echo x > app.sh",
            )
            .replace("fails_before = true", ""),
    );
    env.good_work();
    let refs = env.git(&["for-each-ref"]);
    let report = env.check();
    assert_eq!(report["state"], "proven", "{report:#}");
    assert_eq!(env.git(&["for-each-ref"]), refs);
    assert_eq!(env.git(&["status", "--porcelain"]), "");
}

#[test]
fn test_end_of_a_task_says_what_was_proven() {
    let env = Env::new(CONFIG, &contract());
    env.good_work();
    env.check();
    env.ok(&["task", "done", "login-flow"], true);
    let log = fs::read_to_string(env.repo.join("galaxy/archive/login-flow.md")).unwrap();
    assert!(log.contains("Passed in vesapa-galaxy: C1"), "{log}");
    assert!(
        log.contains("- Run `kid`, commit") && log.contains("**proven**"),
        "{log}"
    );
    assert!(!log.contains("/state/"), "{log}");
}

#[test]
fn test_nothing_that_a_command_left_helps_the_next_check() {
    let env = Env::new(
        CONFIG,
        &contract()
            .replace(
                "sh tests/session.sh",
                "git tag | grep -q left || grep -q day app.sh || { git tag left; git update-index --skip-worktree app.sh; echo session=day > app.sh; exit 1; }",
            )
            .replace("fails_before = true", ""),
    );
    for text in ["one\n", "two\n"] {
        env.work(&[("tests/other.txt", Some(text))]);
        assert_eq!(item(&env.check(), "C1")["status"], "failed");
    }
    // Neither does it on the same commit, when it runs twice
    assert_eq!(item(&env.check(), "C1")["status"], "failed");
}

#[test]
fn test_copy_does_not_share_files_with_the_repository() {
    use std::os::unix::fs::MetadataExt;
    let env = Env::new(CONFIG, &contract());
    env.good_work();
    env.check();
    let mut folders = vec![env.repo.join(".git/objects")];
    let mut objects = 0;
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                folders.push(entry.path());
            } else {
                objects += 1;
                assert_eq!(entry.metadata().unwrap().nlink(), 1, "{entry:?}");
            }
        }
    }
    assert!(objects > 0);
}

#[test]
fn test_file_that_did_not_change_is_not_written_again() {
    let env = Env::new(CONFIG, &contract());
    env.good_work();
    env.check();
    let copies = env.root.path().join("state/checks");
    let copy = fs::read_dir(copies)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let file = copy.join("checkout/.gitignore");
    let date = || fs::metadata(&file).unwrap().modified().unwrap();
    let before = date();
    env.work(&[("app.sh", Some("session=day \n"))]);
    env.check();
    assert_eq!(date(), before);
}

#[test]
fn test_tests_that_cannot_be_tried_apart_need_a_review() {
    for (run, files) in [
        // Missing on the old code, so the command fails there whatever the test does
        (
            "python3 -m unittest calc.T.test_new",
            vec![(
                "calc.py",
                Some(
                    "import unittest\nclass T(unittest.TestCase):\n    def test_new(self):\n        pass\n",
                ),
            )],
        ),
        // It was there before, so on the old code its old content runs
        (
            "cd verify && sh old.sh",
            vec![("verify/old.sh", Some("true\n"))],
        ),
        (
            "sh verify/session.sh",
            vec![("verify/session.sh", Some("true\n"))],
        ),
    ] {
        let env = Env::new(
            CONFIG,
            &contract()
                .replace("sh tests/session.sh", run)
                .replace("\"tests/\"", "\"tests/\", \"calc.py\", \"verify/\""),
        );
        fs::create_dir_all(env.repo.join("verify")).unwrap();
        fs::write(env.repo.join("verify/old.sh"), "false\n").unwrap();
        env.git(&["add", "verify"]);
        env.git(&["commit", "-q", "-m", "more"]);
        env.git_in(&env.worktree(), &["merge", "-q", "main"]);
        env.work(&files);
        env.work(&[("tests/other.txt", Some("x\n"))]);
        let report = env.check();
        assert_eq!(report["state"], "needs-review", "{report:#}");
        assert_eq!(item(&report, "C1")["status"], "needs-review");
    }
}

/// The project of `cargo test --test session`, with a new test next to the code too.
#[test]
fn test_a_named_cargo_test_file_is_tried_although_there_are_tests_next_to_the_code() {
    for (asserted, state) in [("day", "proven"), ("session", "failed")] {
        let env = Env::new(
            CONFIG,
            &contract()
                .replace("sh tests/session.sh", "cargo test --offline --test session")
                .replace("app.sh", "src/lib.rs"),
        );
        fs::create_dir_all(env.repo.join("src")).unwrap();
        let old = "pub fn name() -> &'static str {\n    \"session=never\"\n}\n";
        fs::write(env.repo.join("src/lib.rs"), old).unwrap();
        fs::write(
            env.repo.join("Cargo.toml"),
            "[package]\nname = \"atlas\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            env.repo.join("Cargo.lock"),
            "version = 3\n\n[[package]]\nname = \"atlas\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        env.git(&["add", "."]);
        env.git(&["commit", "-q", "-m", "more"]);
        env.git_in(&env.worktree(), &["merge", "-q", "main"]);
        let new = format!(
            "{}\n#[cfg(test)]\nmod tests {{\n    #[test]\n    fn test_near() {{}}\n}}\n",
            old.replace("never", "day")
        );
        let test = format!(
            "#[test]\nfn test_name() {{\n    assert!(atlas::name().contains(\"{asserted}\"));\n}}\n"
        );
        env.work(&[
            ("src/lib.rs", Some(new.as_str())),
            ("tests/session.rs", Some(test.as_str())),
        ]);
        let report = env.check();
        assert_eq!(report["state"], state, "{report:#}");
    }
}

#[test]
fn test_moved_marks_and_renamed_tests_are_shown() {
    let env = Env::new(CONFIG, &contract());
    fs::create_dir_all(env.repo.join("tests")).unwrap();
    let skip = "@pytest.mark.skip\n";
    let [one, two] = ["def test_one():\n    pass\n", "def test_two():\n    pass\n"];
    fs::write(
        env.repo.join("tests/test_a.py"),
        format!("{skip}{one}{two}"),
    )
    .unwrap();
    fs::write(
        env.repo.join("tests/test_b.py"),
        "def test_b():\n    pass\n",
    )
    .unwrap();
    env.git(&["add", "."]);
    env.git(&["commit", "-q", "-m", "more"]);
    env.git_in(&env.worktree(), &["merge", "-q", "main"]);
    env.good_work();
    env.work(&[
        ("tests/test_a.py", Some(&format!("{one}{skip}{two}"))),
        ("tests/test_b.py", None),
        ("tests/old_b.py", Some("def test_b():\n    pass\n")),
    ]);
    assert_eq!(
        findings(&env.check()),
        [
            "removed test: tests/test_b.py (the whole file)",
            "skipped test: tests/test_a.py (@pytest.mark.skip in test_two)",
        ]
    );
}

#[test]
fn test_slice_without_criteria_is_refused() {
    let env = Env::new(CONFIG, &contract());
    env.good_work();
    env.edit_log(
        SLICE,
        &format!("{SLICE}\n[[slices]]\nid = \"T2\"\ncovers = []\n"),
    );
    assert!(
        env.ok(&["task", "approve", "login-flow", "--quote", "x"], false)
            .contains("'T2' covers no criterion")
    );
}

#[test]
fn test_deleted_file_does_not_stay_in_a_folder_that_is_kept() {
    let env = Env::new(
        "keep = [\"gen/\"]\n",
        &contract()
            .replace("sh tests/session.sh", "test -f gen/data && touch gen/built")
            .replace("fails_before = true", "")
            .replace("\"tests/\"", "\"gen/\""),
    );
    env.work(&[("gen/data", Some("x\n"))]);
    assert_eq!(env.check()["state"], "proven");
    env.work(&[("gen/data", None), ("app.sh", Some("session=day\n"))]);
    assert_eq!(env.check()["state"], "failed");
    let copies = env.root.path().join("state/checks");
    let copy = fs::read_dir(copies)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(copy.join("checkout/gen/built").exists());
}

#[test]
fn test_submodules_of_the_setup_work_and_start_clean() {
    let env = Env::new(
        "setup = \"git -c protocol.file.allow=always submodule update --init -q\"\n",
        &contract()
            .replace(
                "sh tests/session.sh",
                "git -C lib rev-parse HEAD && test -f lib/code && { test -f lib/left || { touch lib/left; exit 1; }; }",
            )
            .replace("fails_before = true", ""),
    );
    let lib = env.root.path().join("lib");
    fs::create_dir_all(&lib).unwrap();
    env.git_in(&lib, &["init", "-q", "-b", "main"]);
    fs::write(lib.join("code"), "x\n").unwrap();
    env.git_in(&lib, &["add", "."]);
    let who = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
    env.git_in(&lib, &[&who[..], &["commit", "-q", "-m", "lib"]].concat());
    env.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "--quiet",
        "add",
        lib.to_str().unwrap(),
        "lib",
    ]);
    env.git(&["commit", "-q", "-m", "lib"]);
    env.git_in(&env.worktree(), &["merge", "-q", "main"]);
    for text in ["one\n", "two\n"] {
        env.work(&[("tests/other.txt", Some(text))]);
        let report = env.check();
        let result = item(&report, "C1");
        // It gets to the end, and what the last check left is not there
        assert_eq!(result["note"], "ended with code 1", "{report:#}");
    }
}

#[test]
fn test_change_in_what_runs_the_tests_needs_a_review() {
    // Each stand-in fails without what the branch adds, like the real program
    for (run, file, text) in [
        ("make test", "Makefile", "test:\n"),
        ("make test", "GNUmakefile", "test:\n"),
        ("npm test", "scripts/v.sh", "true\n"),
        (
            "npm run test:day",
            "package.json",
            "{\"scripts\":{\"test:day\":\"x\"}}",
        ),
        (
            "cargo test --features day",
            "Cargo.toml",
            "[features]\nday = []\n",
        ),
    ] {
        let env = Env::new(
            CONFIG,
            &contract()
                .replace("sh tests/session.sh", run)
                .replace("\"tests/\"", &format!("\"tests/\", \"{file}\"")),
        );
        let bin = env.root.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        // Written by another process, so that no test of this one keeps it open
        let made = Command::new("sh")
            .args([
                "-c",
                "printf '%s\\n' '#!/bin/sh' \"test -f $2\" > \"$1\" && chmod 755 \"$1\"",
                "sh",
            ])
            .arg(bin.join(run.split(' ').next().unwrap()))
            .arg(file)
            .status()
            .unwrap();
        assert!(made.success());
        env.work(&[(file, Some(text)), ("tests/session.sh", Some("true\n"))]);
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let out = env
            .command(&["check", "kid", "--task-ref", "login-flow", "--json"])
            .env("PATH", path)
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            item(&report, "C1")["status"],
            "needs-review",
            "{run}: {report:#}"
        );
        if !findings(&report).is_empty() {
            env.ok(
                &[
                    "task",
                    "approve",
                    "login-flow",
                    "--run",
                    "kid",
                    "--accept",
                    "E1",
                    "--quote",
                    "dale",
                ],
                true,
            );
        }
        assert_eq!(env.status()["state"], "needs-review", "{run}");
    }
}
