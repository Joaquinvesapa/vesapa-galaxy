use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// Terminals are files with their name; the address of `kid` is `t-kid`.
const FAKE_HC: &str = r#"#!/bin/sh
cd "$FAKE_HC_DIR" || exit 9
sub=$1; shift
show() {
  printf '{"address":"t-%s","name":"%s","agent":"agy","cwd":"/","state":"live","parent":null,"status":null,"turn":0,"labels":{"galaxy":"1"}}' "$1" "$1"
}
case "$sub" in
  ls)
    printf '{"terminals":['; sep=
    for name in *; do [ -f "$name" ] || continue; printf '%s' "$sep"; show "$name"; sep=,; done
    printf ']}\n' ;;
  run)
    name=; prev=
    for arg; do [ "$prev" = --name ] && name=$arg; prev=$arg; done
    printf '%s\n' "$@" > "$name"; show "$name" ;;
  get|kill|rm)
    for arg; do target=${arg#t-}; done
    if [ "$target" = central ]; then echo '{"address":"t-central","name":"central","state":"live","labels":{}}'; exit 0; fi
    [ -f "$target" ] || { echo "error: no terminal '$target'" >&2; echo '{"error":{"kind":"not_found"}}'; exit 1; }
    case "$sub" in get) show "$target" ;; rm) rm "$target" ;; esac ;;
esac
"#;

const CONTRACT: &str = r#"
[[criteria]]
id = "C1"
text = "The session expires in one day"
kind = "command"
run = "grep -q day app.sh"

[[criteria]]
id = "C2"
text = "The code is easy to follow"
kind = "review"

[[criteria]]
id = "C3"
text = "The page looks right"
kind = "human"

[[slices]]
id = "T1"
covers = ["C1", "C2"]
files = ["app.sh"]

[[slices]]
id = "T2"
covers = ["C3"]
"#;

struct Env {
    root: TempDir,
    repo: PathBuf,
}

impl Env {
    /// A project that has joined, with the approved task `login-flow`.
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let repo = root.path().join("atlas-api");
        for dir in ["home", "hc", "atlas-api/galaxy"] {
            fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        let hc = root.path().join("fake-hc");
        fs::write(&hc, FAKE_HC).unwrap();
        fs::set_permissions(&hc, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            root.path().join("home/.claude.json"),
            json!({"projects": {repo.to_str().unwrap(): {"hasTrustDialogAccepted": true}}})
                .to_string(),
        )
        .unwrap();
        let env = Self { root, repo };
        env.git(&["init", "-q", "-b", "main"]);
        env.git(&["config", "user.name", "Test"]);
        env.git(&["config", "user.email", "test@example.com"]);
        fs::write(env.repo.join("app.sh"), "session=never\n").unwrap();
        fs::write(env.repo.join(".gitignore"), "*.tmp\n").unwrap();
        fs::write(env.repo.join("galaxy/config.toml"), "").unwrap();
        env.git(&["add", "."]);
        env.git(&["commit", "-q", "-m", "first"]);
        env.ok(&[
            "task",
            "new",
            "login-flow",
            "--request",
            "Sessions of one day",
        ]);
        env.edit_log("\n+++\n# ", &format!("\n{CONTRACT}+++\n# "));
        env.edit_log(
            "## Out of scope\n",
            "## Out of scope\n\nThe logout button.\n",
        );
        env.edit_log("## Decisions\n", "## Decisions\n\nNo new library.\n");
        env.ok(&["task", "approve", "login-flow", "--quote", "dale"]);
        env
    }

    /// With the run `kid`, which has done its work and was checked.
    fn checked() -> Self {
        let env = Self::new();
        env.ok(&env.spawn("kid", &["--task-ref", "login-flow#T1"]));
        env.work("session=day\n");
        assert_eq!(env.check()["state"], "needs-review");
        env
    }

    fn log(&self) -> PathBuf {
        self.repo.join("galaxy/tasks/login-flow.md")
    }

    fn edit_log(&self, from: &str, to: &str) {
        let text = fs::read_to_string(self.log()).unwrap();
        assert!(text.contains(from), "{from:?} is not in:\n{text}");
        fs::write(self.log(), text.replacen(from, to, 1)).unwrap();
    }

    fn worktree(&self, run: &str) -> PathBuf {
        self.repo.join(".orq").join(run)
    }

    fn run_dir(&self, run: &str) -> PathBuf {
        self.root.path().join("state/runs").join(run)
    }

    fn prompt(&self, run: &str) -> String {
        fs::read_to_string(self.run_dir(run).join("prompt.md")).unwrap()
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

    fn spawn<'a>(&'a self, name: &'a str, rest: &[&'a str]) -> Vec<&'a str> {
        let mut args = vec!["spawn", "--name", name, "--repo"];
        args.push(self.repo.to_str().unwrap());
        args.push("--no-auto-trust");
        if !rest.contains(&"claude") {
            args.extend(["--account", "default"]);
        }
        args.extend(rest);
        args
    }

    fn command<S: AsRef<str>>(&self, args: &[S]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
        cmd.env("HOME", self.root.path().join("home"))
            .env("VESAPA_GALAXY_HC_BIN", self.root.path().join("fake-hc"))
            .env("VESAPA_GALAXY_AGY_BIN", "true")
            .env("VESAPA_GALAXY_CLAUDE_BIN", "true")
            .env("FAKE_HC_DIR", self.root.path().join("hc"))
            .env_remove("VESAPA_GALAXY_REAL_HOME")
            .env_remove("HC_TERMINAL_ID")
            .current_dir(&self.repo)
            .arg("--config-dir")
            .arg(self.root.path().join("brain"))
            .arg("--data-dir")
            .arg(self.root.path().join("state"))
            .args(args.iter().map(AsRef::as_ref));
        cmd
    }

    fn ok<S: AsRef<str>>(&self, args: &[S]) -> String {
        let out = self.command(args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// Runs what has to be refused, and looks for `why` in the error.
    fn refused<S: AsRef<str>>(&self, args: &[S], why: &str) {
        let out = self.command(args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{out:?}");
        assert!(err.contains(why), "no {why:?} in: {err}");
    }

    /// The worker commits this.
    fn work(&self, text: &str) {
        let worktree = self.worktree("kid");
        fs::write(worktree.join("app.sh"), text).unwrap();
        self.git_in(&worktree, &["commit", "-q", "-am", "work"]);
    }

    fn check(&self) -> Value {
        let out = self.command(&["check", "kid", "--json"]).output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"))
    }

    fn verify(&self, name: &str) {
        self.ok(&self.spawn(name, &["--reviews", "kid"]));
    }

    /// `verifier` answers this about C1 and C2.
    fn answer(&self, verifier: &str, results: [&str; 2], findings: Value) {
        let commit = self.git(&["rev-parse", &format!("orq/{verifier}")]);
        let criteria: Vec<Value> = ["C1", "C2"]
            .iter()
            .zip(results)
            .map(|(id, result)| json!({"id": id, "result": result, "evidence": "app.sh:1"}))
            .collect();
        fs::write(
            self.run_dir(verifier).join("verdict.json"),
            json!({"commit": commit, "criteria": criteria, "findings": findings}).to_string(),
        )
        .unwrap();
    }

    fn accept(&self, id: &str) {
        self.ok(&[
            "task",
            "approve",
            "login-flow",
            "--run",
            "kid",
            "--accept",
            id,
            "--quote",
            "si",
        ]);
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

fn has_note(report: &Value, text: &str) -> bool {
    report["notes"].to_string().contains(text)
}

#[test]
fn test_worker_gets_its_part_of_the_log() {
    let env = Env::new();
    env.ok(&env.spawn(
        "kid",
        &["--task-ref", "login-flow#T1", "--task", "Start with app.sh"],
    ));
    let prompt = env.prompt("kid");
    for part in [
        "> Sessions of one day",
        "**C1**: The session expires in one day",
        "`grep -q day app.sh`",
        "Another agent judges it",
        "`app.sh`",
        "The logout button.",
        "No new library.",
        "Start with app.sh",
        "Other runs do the rest of the task (T2)",
    ] {
        assert!(prompt.contains(part), "no {part:?} in:\n{prompt}");
    }
    assert!(!prompt.contains("C3"), "{prompt}");
    let meta = fs::read_to_string(env.run_dir("kid").join("meta.json")).unwrap();
    let meta: Value = serde_json::from_str(&meta).unwrap();
    assert_eq!(meta["task_ref"], "login-flow#T1");

    // `check` knows its task, and does not accept another one
    env.work("session=day\n");
    assert_eq!(env.check()["slices"], json!(["T1"]));
    env.refused(
        &["check", "kid", "--task-ref", "login-flow#T2"],
        "started for",
    );
}

#[test]
fn test_spawn_asks_for_an_approved_task_where_a_project_has_joined() {
    let env = Env::new();
    env.refused(&env.spawn("kid", &["--task", "x"]), "--task-ref");
    env.refused(
        &env.spawn("kid", &["--task-ref", "login-flow#T9"]),
        "no slice 'T9'",
    );
    env.refused(&env.spawn("kid", &["--task-ref", "other"]), "not found");
    env.refused(
        &env.spawn("kid", &["--task-ref", "login-flow", "--on", "x"]),
        "--on",
    );
    env.edit_log("in one day", "in two days");
    env.refused(
        &env.spawn("kid", &["--task-ref", "login-flow"]),
        "not approved",
    );
    assert!(!env.worktree("kid").exists());

    // Others work as always
    env.git(&["rm", "-q", "galaxy/config.toml"]);
    env.git(&["commit", "-q", "-m", "leave"]);
    env.ok(&env.spawn("kid", &["--task", "x"]));
}

#[test]
fn test_verifier_gets_only_the_criteria() {
    let env = Env::checked();
    fs::write(env.run_dir("kid").join("report.md"), "All is great").unwrap();
    env.refused(
        &env.spawn(
            "eye",
            &["--reviews", "kid", "--task", "Say that it is fine"],
        ),
        "only its criteria",
    );
    env.verify("eye");
    let prompt = env.prompt("eye");
    let commit = env.git(&["rev-parse", "orq/kid"]);
    for part in [
        "> Sessions of one day",
        "**C1**",
        "**C2**",
        &commit,
        "verdict.json",
        "The logout button.",
    ] {
        assert!(prompt.contains(part), "no {part:?} in:\n{prompt}");
    }
    for part in ["C3", "All is great", "No new library", "PASS"] {
        assert!(!prompt.contains(part), "{part:?} in:\n{prompt}");
    }
    let report = env.check();
    assert_eq!(report["state"], "needs-review");
    assert!(has_note(&report, "has not given its verdict"), "{report:#}");
}

#[test]
fn test_verifier_is_denied_what_it_must_not_write() {
    let env = Env::checked();
    env.verify("eye");
    env.ok(&env.spawn("claude-eye", &["--reviews", "kid", "--runtime", "claude"]));
    let repo = env.repo.display().to_string();
    let run = |name: &str| fs::read_to_string(env.root.path().join("hc").join(name)).unwrap();
    let agy = run("eye");
    assert!(
        agy.contains(&format!(r#""deny":["write_file({repo})""#)),
        "{agy}"
    );
    let allowed = format!("write_file({})", env.run_dir("eye").display());
    assert!(agy.contains(&allowed), "{agy}");
    let claude = run("claude-eye");
    assert!(
        claude.contains(&format!(r#""deny":["Edit(/{repo}/**)""#)),
        "{claude}"
    );
    // A worker writes there, of course
    assert!(!run("kid").contains("deny"));
}

#[test]
fn test_good_verdict_proves_it_and_stays_after_closing() {
    let env = Env::checked();
    env.verify("eye");
    env.answer(
        "eye",
        ["pass", "pass"],
        json!([{"severity": "other", "text": "The name app is vague"}]),
    );
    let report = env.check();
    assert_eq!(report["state"], "proven", "{report:#}");
    assert_eq!(item(&report, "C2")["evidence"], "app.sh:1");
    assert!(has_note(&report, "The name app is vague"), "{report:#}");
    env.ok(&["close", "eye", "--delete-branch", "--force"]);
    env.ok(&["close", "kid"]);
    assert_eq!(env.check()["state"], "proven");

    // It was about that commit
    env.git(&["worktree", "add", "-q", ".orq/kid", "orq/kid"]);
    env.work("session=day # better\n");
    assert_eq!(env.check()["state"], "needs-review");
}

#[test]
fn test_closing_a_verifier_keeps_its_verdict() {
    let env = Env::checked();
    env.verify("eye");
    env.answer("eye", ["pass", "pass"], json!([]));
    let closed = env.ok(&["close", "eye"]);
    assert!(closed.contains("verdict:   given"), "{closed}");
    assert_eq!(env.check()["state"], "proven");

    env.verify("eye-2");
    let closed = env.ok(&["close", "eye-2"]);
    assert!(closed.contains("verdict:   none"), "{closed}");
    // The verdict of an earlier run with this name does not count for a new one
    env.git(&["branch", "-D", "orq/eye"]);
    env.verify("eye");
    assert!(!env.run_dir("eye").join("verdict.json").exists());
}

#[test]
fn test_verdict_is_void_if_the_verifier_changed_something() {
    let edit: fn(&Env) = |env| fs::write(env.worktree("eye").join("app.sh"), "x\n").unwrap();
    let hidden: fn(&Env) = |env| {
        let worktree = env.worktree("eye");
        env.git_in(&worktree, &["update-index", "--assume-unchanged", "app.sh"]);
        fs::write(worktree.join("app.sh"), "x\n").unwrap();
    };
    let new_file: fn(&Env) = |env| fs::write(env.worktree("eye").join("new.sh"), "x\n").unwrap();
    let commit: fn(&Env) = |env| {
        env.git_in(
            &env.worktree("eye"),
            &["commit", "-q", "--allow-empty", "-m", "x"],
        );
    };
    let staged: fn(&Env) = |env| {
        env.git_in(
            &env.worktree("eye"),
            &["rm", "-q", "--cached", ".gitignore"],
        );
    };
    let other: fn(&Env) = |env| fs::write(env.worktree("kid").join("app.sh"), "x\n").unwrap();
    let cases = [
        (edit, "app.sh"),
        (hidden, "app.sh"),
        (new_file, "new.sh"),
        (staged, ".gitignore"),
        (commit, "orq/eye moved"),
        (other, "the worktree of the run has changes in app.sh"),
    ];
    std::thread::scope(|scope| {
        for (change, reason) in cases {
            scope.spawn(move || {
                let env = Env::checked();
                env.verify("eye");
                change(&env);
                env.answer("eye", ["pass", "pass"], json!([]));
                let text = env.run_dir("eye").join("verdict.json");
                let commit = env.git(&["rev-parse", "orq/kid"]);
                let mut verdict: Value =
                    serde_json::from_str(&fs::read_to_string(&text).unwrap()).unwrap();
                verdict["commit"] = json!(commit);
                fs::write(&text, verdict.to_string()).unwrap();
                let report = env.check();
                assert_eq!(report["state"], "needs-review", "{report:#}");
                assert!(has_note(&report, "is void"), "{report:#}");
                assert!(has_note(&report, reason), "no {reason}: {report:#}");
                // Undoing it does not bring the verdict back
                env.git_in(&env.worktree("eye"), &["checkout", "-q", "--", "."]);
                assert!(has_note(&env.check(), "is void"));
            });
        }
    });
}

#[test]
fn test_change_after_the_verdict_also_voids_it() {
    let env = Env::checked();
    env.verify("eye");
    env.answer("eye", ["pass", "pass"], json!([]));
    assert_eq!(env.check()["state"], "proven");
    fs::write(env.worktree("eye").join("app.sh"), "x\n").unwrap();
    env.refused(&["close", "eye"], "uncommitted");
    let closed = env.ok(&["close", "eye", "--force"]);
    assert!(closed.contains("verdict:   void"), "{closed}");
    assert_eq!(env.check()["state"], "needs-review");
}

#[test]
fn test_files_that_git_ignores_do_not_void_a_verdict() {
    let env = Env::checked();
    fs::write(env.worktree("kid").join("notes.txt"), "from before").unwrap();
    env.verify("eye");
    fs::write(env.worktree("eye").join("build.tmp"), "x").unwrap();
    env.answer("eye", ["pass", "pass"], json!([]));
    assert_eq!(env.check()["state"], "proven");
}

#[test]
fn test_verdict_that_cannot_be_used_can_be_corrected() {
    let env = Env::checked();
    env.verify("eye");
    fs::write(env.run_dir("eye").join("verdict.json"), "PASS").unwrap();
    let out = env.command(&["check", "kid"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("cannot be used"), "{err}");
    assert_eq!(env.check()["state"], "needs-review");
    env.answer("eye", ["pass", "pass"], json!([]));
    assert_eq!(env.check()["state"], "proven");
    // Once read, it stays as it was
    env.answer("eye", ["fail", "pass"], json!([]));
    assert_eq!(env.check()["state"], "proven");
}

#[test]
fn test_failure_is_not_outvoted_and_rounds_are_limited() {
    let env = Env::checked();
    env.verify("eye-0");
    // Two verifiers of the same commit are one round
    env.verify("eye-1");
    env.answer("eye-1", ["pass", "fail"], json!([]));
    assert_eq!(item(&env.check(), "C2")["status"], "failed");
    env.answer("eye-0", ["pass", "pass"], json!([]));
    assert_eq!(item(&env.check(), "C2")["status"], "failed");
    env.refused(&env.spawn("eye-x", &["--reviews", "kid"]), "failed");

    for round in 2..=3 {
        env.work(&format!("session=day # {round}\n"));
        assert_eq!(env.check()["state"], "needs-review");
        let name = format!("eye-{round}");
        env.verify(&name);
        env.answer(&name, ["pass", "fail"], json!([]));
        assert_eq!(env.check()["state"], "failed");
    }

    // The third failure is for the user
    let text = env.command(&["check", "kid"]).output().unwrap();
    let text = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(text.contains("--accept R1"), "{text}");
    env.work("session=day # 4\n");
    assert_eq!(env.check()["state"], "waits-for-user");
    env.refused(&env.spawn("eye-4", &["--reviews", "kid"]), "3 times");
    env.accept("R1");
    env.verify("eye-4");
    env.answer("eye-4", ["pass", "pass"], json!([]));
    assert_eq!(env.check()["state"], "proven");

    // That answer was for one round
    env.work("session=day # 5\n");
    env.check();
    env.verify("eye-5");
    env.answer("eye-5", ["pass", "fail"], json!([]));
    env.check();
    env.work("session=day # 6\n");
    assert_eq!(item(&env.check(), "R1")["status"], "waits-for-user");
    env.refused(&env.spawn("eye-6", &["--reviews", "kid"]), "4 times");
}

#[test]
fn test_voiding_a_verdict_keeps_what_it_refused() {
    for (results, findings, state) in [
        (["pass", "fail"], json!([]), "failed"),
        (
            ["pass", "pass"],
            json!([{"severity": "data-loss", "text": "It deletes the sessions"}]),
            "waits-for-user",
        ),
    ] {
        let env = Env::checked();
        env.verify("eye");
        env.verify("eye-2");
        env.answer("eye", results, findings);
        env.answer("eye-2", ["pass", "pass"], json!([]));
        assert_eq!(env.check()["state"], state);
        fs::write(env.worktree("eye").join("new.sh"), "x\n").unwrap();
        let closed = env.ok(&["close", "eye", "--force"]);
        assert!(closed.contains("verdict:   void"), "{closed}");
        assert_eq!(env.check()["state"], state);
    }
}

#[test]
fn test_verdict_is_about_the_criterion_that_was_read() {
    let env = Env::checked();
    env.verify("eye");
    env.answer("eye", ["pass", "pass"], json!([]));
    assert_eq!(env.check()["state"], "proven");
    env.edit_log("easy to follow", "easy to follow and has comments");
    env.ok(&["task", "approve", "login-flow", "--quote", "si"]);
    let report = env.check();
    assert_eq!(item(&report, "C1")["status"], "passed");
    assert_eq!(item(&report, "C2")["status"], "needs-review");
}

#[test]
fn test_moving_the_branch_of_the_run_voids_the_verdict() {
    let env = Env::checked();
    env.verify("eye");
    env.ok(&["close", "kid"]);
    env.answer("eye", ["pass", "pass"], json!([]));
    let commit = env.git(&["rev-parse", "orq/kid"]);
    let other = env.git(&["commit-tree", "orq/kid^{tree}", "-p", "orq/kid", "-m", "x"]);
    env.git(&["update-ref", "refs/heads/orq/kid", &other]);
    env.check();
    env.git(&["update-ref", "refs/heads/orq/kid", &commit]);
    let report = env.check();
    assert_eq!(report["state"], "needs-review", "{report:#}");
    assert!(has_note(&report, "orq/kid moved"), "{report:#}");
}

#[test]
fn test_damaged_verifier_does_not_lose_the_verdict_of_another() {
    let env = Env::checked();
    env.verify("eye");
    env.verify("eye-2");
    let meta = env.run_dir("eye").join("meta.json");
    let good = fs::read_to_string(&meta).unwrap();
    fs::write(&meta, "{").unwrap();
    env.answer("eye-2", ["pass", "fail"], json!([]));
    let closed = env.ok(&["close", "eye-2"]);
    assert!(closed.contains("verdict:   fail"), "{closed}");
    fs::write(&meta, good).unwrap();
    env.answer("eye", ["pass", "pass"], json!([]));
    assert_eq!(env.check()["state"], "failed");
}

#[test]
fn test_verifier_at_work_can_still_find_something() {
    let env = Env::checked();
    env.verify("eye");
    env.verify("eye-2");
    env.answer("eye", ["pass", "pass"], json!([]));
    assert_eq!(env.check()["state"], "needs-review");
    env.ok(&["close", "eye-2"]);
    assert_eq!(env.check()["state"], "proven");
}

#[test]
fn test_failed_start_with_an_old_name_leaves_it_free() {
    let env = Env::checked();
    env.verify("eye");
    env.ok(&["close", "eye", "--delete-branch", "--force"]);
    let reviews = env
        .root
        .path()
        .join("state/tasks")
        .read_dir()
        .unwrap()
        .map(|entry| entry.unwrap().path().join("login-flow/kid/reviews.json"))
        .find(|file| file.exists())
        .unwrap();
    // It is read once to decide and again to add to it, so damage it when the terminal starts
    let hc = env.root.path().join("fake-hc");
    let broken = FAKE_HC.replace(
        "  run)\n",
        &format!("  run)\n    echo '{{' > '{}'\n", reviews.display()),
    );
    let good = fs::read_to_string(&reviews).unwrap();
    fs::write(&hc, broken).unwrap();
    env.refused(&env.spawn("eye", &["--reviews", "kid"]), "failed to parse");
    fs::write(&hc, FAKE_HC).unwrap();
    fs::write(&reviews, good).unwrap();
    assert!(!env.worktree("eye").exists());
    env.verify("eye");
}

#[test]
fn test_relative_data_folder() {
    let env = Env::checked();
    let state = env.root.path().join("state");
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
            .current_dir(env.root.path())
            .env("HOME", env.root.path().join("home"))
            .env("VESAPA_GALAXY_HC_BIN", env.root.path().join("fake-hc"))
            .env("FAKE_HC_DIR", env.root.path().join("hc"))
            .env_remove("VESAPA_GALAXY_REAL_HOME")
            .env_remove("HC_TERMINAL_ID")
            .args(["--config-dir", "brain", "--data-dir", "state"])
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    run(&env.spawn("eye", &["--reviews", "kid"]));
    let file = state.join("runs/eye/verdict.json");
    let prompt = env.prompt("eye");
    assert!(
        prompt.contains(&format!("`{}`", file.display())),
        "{prompt}"
    );
    env.answer("eye", ["pass", "pass"], json!([]));
    let closed = run(&["close", "eye"]);
    assert!(closed.contains("verdict:   given"), "{closed}");
}

fn finding(text: &str) -> Value {
    json!([{"severity": "security", "text": text}])
}

#[test]
fn test_late_finding_does_not_take_the_number_of_another() {
    let env = Env::checked();
    env.verify("eye-0");
    env.verify("eye-1");
    env.answer("eye-1", ["pass", "pass"], finding("seen"));
    assert_eq!(item(&env.check(), "V1")["status"], "waits-for-user");
    env.answer("eye-0", ["pass", "pass"], finding("not seen"));
    env.ok(&["close", "eye-0"]);
    env.accept("V1");
    let report = env.check();
    for (id, text, status) in [
        ("V1", ": seen", "passed"),
        ("V2", ": not seen", "waits-for-user"),
    ] {
        let item = item(&report, id);
        assert!(item["text"].as_str().unwrap().ends_with(text), "{item}");
        assert_eq!(item["status"], status);
    }
}

#[test]
fn test_finding_of_a_verdict_that_was_never_valid_is_kept() {
    let env = Env::checked();
    env.verify("eye");
    fs::write(env.worktree("eye").join("new.sh"), "x\n").unwrap();
    env.answer(
        "eye",
        ["pass", "pass"],
        finding("The token is in the output"),
    );
    let report = env.check();
    assert!(has_note(&report, "is void"), "{report:#}");
    assert_eq!(item(&report, "V1")["status"], "waits-for-user");
}

#[test]
fn test_worker_can_go_on_once_the_verdict_was_read() {
    let env = Env::checked();
    env.verify("eye");
    env.answer("eye", ["pass", "fail"], json!([]));
    assert_eq!(env.check()["state"], "failed");
    fs::write(env.worktree("kid").join("app.sh"), "session=day # 2\n").unwrap();
    let closed = env.ok(&["close", "eye"]);
    assert!(closed.contains("verdict:   fail"), "{closed}");
}

#[test]
fn test_record_of_an_older_verifier_does_not_take_a_new_verdict() {
    let env = Env::checked();
    env.verify("eye");
    // It was closed by an older version, which did not read verdicts
    let file = env.run_dir("eye").join("meta.json");
    let mut meta: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    meta["closed_at"] = json!("2026-01-01T00:00:00Z");
    fs::write(&file, meta.to_string()).unwrap();
    fs::remove_file(env.root.path().join("hc/eye")).unwrap();
    let worktree = env.worktree("eye");
    env.git(&["worktree", "remove", worktree.to_str().unwrap()]);
    env.git(&["branch", "-D", "orq/eye"]);
    // The dates of the runs have seconds
    std::thread::sleep(std::time::Duration::from_millis(1100));
    env.verify("eye");
    env.answer("eye", ["pass", "pass"], json!([]));
    let report = env.check();
    assert_eq!(report["state"], "proven", "{report:#}");
    assert!(has_note(&report, "ended without a verdict"), "{report:#}");
}

#[test]
fn test_serious_finding_waits_for_the_user_also_in_later_commits() {
    let env = Env::checked();
    env.verify("eye");
    env.answer(
        "eye",
        ["pass", "pass"],
        json!([{"severity": "security", "text": "The token is in the output"}]),
    );
    let report = env.check();
    assert_eq!(report["state"], "waits-for-user", "{report:#}");
    assert_eq!(item(&report, "V1")["status"], "waits-for-user");
    env.work("session=day # 2\n");
    assert_eq!(item(&env.check(), "V1")["status"], "waits-for-user");
    env.accept("V1");
    env.verify("eye-2");
    env.answer("eye-2", ["pass", "pass"], json!([]));
    assert_eq!(env.check()["state"], "proven");
    assert!(
        fs::read_to_string(env.log())
            .unwrap()
            .contains("The token is in the output")
    );
}

#[test]
fn test_verifier_starts_only_from_a_good_check() {
    let env = Env::new();
    env.ok(&env.spawn("kid", &["--task-ref", "login-flow#T1"]));
    env.work("session=week\n");
    let spawn = env.spawn("eye", &["--reviews", "kid"]);
    env.refused(&spawn, "no check yet");
    assert_eq!(env.check()["state"], "failed");
    env.refused(&spawn, "has to be fixed first");
    env.work("session=day\n");
    env.refused(&spawn, "expired");
    assert_eq!(env.check()["state"], "needs-review");
    env.ok(&spawn);
}

#[test]
fn test_risk_needs_every_criterion_to_pass() {
    let env = Env::new();
    env.edit_log("risk = []", "risk = [\"security\"]");
    env.edit_log("kind = \"review\"", "kind = \"human\"");
    // With a risk, a verifier needs something to judge in each part
    let approve = ["task", "approve", "login-flow", "--quote", "si"];
    env.refused(&approve, "slice 'T2'");
    env.edit_log(r#"covers = ["C3"]"#, r#"covers = ["C1", "C3"]"#);
    env.ok(&approve);
    env.ok(&env.spawn("kid", &["--task-ref", "login-flow#T1"]));
    env.work("session=day\n");
    env.check();
    env.accept("C2");
    let report = env.check();
    assert_eq!(report["state"], "needs-review", "{report:#}");
    assert!(has_note(&report, "needs a verifier"), "{report:#}");
    for (name, result, state) in [
        ("eye-1", "not-checked", "needs-review"),
        ("eye-2", "pass", "proven"),
    ] {
        env.verify(name);
        env.answer(name, [result, "pass"], json!([]));
        // Only C1 was asked
        let file = env.run_dir(name).join("verdict.json");
        let mut verdict: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        verdict["criteria"].as_array_mut().unwrap().pop();
        fs::write(&file, verdict.to_string()).unwrap();
        assert_eq!(env.check()["state"], state, "{name}");
    }
}

#[test]
fn test_only_central_lands_and_not_before_every_verdict() {
    let env = Env::checked();
    env.verify("eye");
    env.verify("eye-2");
    env.answer("eye", ["pass", "pass"], json!([]));
    env.check();
    let main = env.git(&["rev-parse", "main"]);
    env.refused(&["land", "kid"], "has not given its verdict");
    env.refused(&["land", "eye"], "is a verifier");
    // Read by `land` itself
    env.answer("eye-2", ["pass", "fail"], json!([]));
    env.refused(&["land", "kid"], "failed");
    assert_eq!(env.git(&["rev-parse", "main"]), main);

    let env = Env::checked();
    env.verify("eye");
    env.answer("eye", ["pass", "pass"], json!([]));
    let out = env
        .command(&["land", "kid"])
        .env("HC_TERMINAL_ID", "t-kid")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("only Central or the user"), "{err}");
    env.ok(&["land", "kid"]);
    env.ok(&["close", "eye", "--delete-branch", "--force"]);
    env.ok(&["close", "kid", "--delete-branch"]);
    assert_eq!(env.git(&["show", "main:app.sh"]), "session=day");
}

#[test]
fn test_verifier_that_starts_while_the_checks_run_stops_the_landing() {
    let env = Env::new();
    let act = env.root.path().join("act");
    let config = format!(
        "[[checks]]\nname = \"suite\"\nrun = \"[ ! -f {0} ] || sh {0}\"\n",
        act.display()
    );
    fs::write(env.repo.join("galaxy/config.toml"), config).unwrap();
    env.git(&["commit", "-q", "-am", "checks"]);
    env.ok(&env.spawn("kid", &["--task-ref", "login-flow#T1"]));
    env.work("session=day\n");
    env.check();
    env.verify("eye");
    env.answer("eye", ["pass", "pass"], json!([]));
    assert_eq!(env.check()["state"], "proven");

    let root = env.root.path().display();
    let spawn = env.spawn("eye-2", &["--reviews", "kid"]).join(" ");
    let program = env!("CARGO_BIN_EXE_vesapa-galaxy");
    fs::write(
        &act,
        format!("{program} --config-dir {root}/brain --data-dir {root}/state {spawn}"),
    )
    .unwrap();
    let main = env.git(&["rev-parse", "main"]);
    env.refused(&["land", "kid"], "`eye-2` has not given its verdict");
    assert_eq!(env.git(&["rev-parse", "main"]), main);
}
