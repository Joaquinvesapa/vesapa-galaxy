use serde_json::Value;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const CRITERIA: &str = r#"
[[criteria]]
id = "C1"
text = "The session expires in one day"
kind = "command"
run = "cargo test session"
fails_before = true

[[slices]]
id = "T1"
covers = ["C1"]
files = ["src/session.rs"]
"#;

struct Env {
    root: TempDir,
    repo: PathBuf,
}

impl Env {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let repo = root.path().join("atlas-api");
        fs::create_dir_all(root.path().join("home")).unwrap();
        fs::create_dir_all(&repo).unwrap();
        let env = Self { root, repo };
        env.git(&["init", "-q", "-b", "main"]);
        env.git(&["config", "user.name", "Test"]);
        env.git(&["config", "user.email", "test@example.com"]);
        fs::write(env.repo.join("README.md"), "hello\n").unwrap();
        env.git(&["add", "."]);
        env.git(&["commit", "-q", "-m", "first"]);
        env
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(&self.repo)
            .env("HOME", self.root.path().join("home"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn command(&self, args: &[&str], repo: &Path) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
        cmd.env("HOME", self.root.path().join("home"))
            .env_remove("VESAPA_GALAXY_REAL_HOME")
            .env_remove("HC_TERMINAL_ID")
            .arg("--config-dir")
            .arg(self.root.path().join("brain"))
            .arg("--data-dir")
            .arg(self.root.path().join("state"))
            .arg("task")
            .args(args)
            .arg("--repo")
            .arg(repo);
        cmd
    }

    fn task(&self, args: &[&str]) -> Output {
        self.command(args, &self.repo).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.task(args);
        assert!(out.status.success(), "task {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn fails(&self, args: &[&str]) -> String {
        let out = self.task(args);
        assert!(!out.status.success(), "task {args:?} should fail: {out:?}");
        String::from_utf8(out.stderr).unwrap()
    }

    fn state(&self, name: &str) -> String {
        let json: Value = serde_json::from_str(&self.ok(&["status", name, "--json"])).unwrap();
        json["tasks"][0]["state"].as_str().unwrap().to_string()
    }

    fn log(&self, name: &str) -> PathBuf {
        self.repo.join(format!("galaxy/tasks/{name}.md"))
    }

    fn edit(&self, name: &str, from: &str, to: &str) {
        let text = fs::read_to_string(self.log(name)).unwrap();
        assert!(text.contains(from), "{from:?} is not in:\n{text}");
        fs::write(self.log(name), text.replacen(from, to, 1)).unwrap();
    }

    fn new_with_criteria(&self, name: &str, extra: &[&str]) {
        let mut args = vec!["new", name, "--request", "Quiero que la sesión venza"];
        args.extend(extra);
        self.ok(&args);
        self.edit(name, "\n+++\n# ", &format!("\n{CRITERIA}+++\n# "));
    }
}

#[test]
fn test_task_goes_from_draft_to_archive() {
    let env = Env::new();
    env.new_with_criteria("login-flow", &[]);
    assert_eq!(env.state("login-flow"), "draft");
    assert_eq!(env.git(&["log", "--format=%s"]), "first");

    env.ok(&["approve", "login-flow"]);
    assert_eq!(env.state("login-flow"), "approved");
    assert!(env.ok(&["status"]).contains("login-flow"));
    assert_eq!(env.git(&["status", "--porcelain"]), "");

    env.ok(&["done", "login-flow"]);
    assert_eq!(env.state("login-flow"), "archived");
    assert_eq!(env.git(&["status", "--porcelain"]), "");
    let archived = fs::read_to_string(env.repo.join("galaxy/archive/login-flow.md")).unwrap();
    assert!(archived.contains("> Quiero que la sesión venza"));
    assert!(archived.contains("- **L1**") && archived.contains("- **L2**"));
    assert_eq!(env.ok(&["status"]), "No open tasks\n");
    // The name stays taken: an archived log is never written over
    assert!(
        env.fails(&["new", "login-flow", "--request", "x"])
            .contains("already exists")
    );
}

#[test]
fn test_log_written_from_a_worktree_survives_its_removal() {
    let env = Env::new();
    let worktree = env.root.path().join("wt");
    env.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "orq/x",
        worktree.to_str().unwrap(),
    ]);
    let out = env
        .command(&["new", "login-flow", "--request", "x"], &worktree)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(!worktree.join("galaxy").exists());
    env.git(&["worktree", "remove", "--force", worktree.to_str().unwrap()]);
    assert_eq!(env.state("login-flow"), "draft");
}

#[test]
fn test_weight_and_changes_need_the_words_of_the_user() {
    let env = Env::new();
    env.new_with_criteria("medium", &["--size", "medium"]);
    env.new_with_criteria("risky", &["--risk", "security"]);
    for name in ["medium", "risky"] {
        assert!(env.fails(&["approve", name]).contains("--quote"));
        assert!(
            env.fails(&["approve", name, "--quote", "  "])
                .contains("--quote")
        );
        assert_eq!(env.state(name), "draft");
        env.ok(&["approve", name, "--quote", "dale,\nmandale"]);
        let text = fs::read_to_string(env.log(name)).unwrap();
        assert!(text.contains("User: \"dale, mandale\""), "{text}");
    }

    // A small task starts without asking, but its criteria cannot be relaxed later in silence
    env.new_with_criteria("small", &[]);
    env.ok(&["approve", "small"]);
    env.edit("small", "in one day", "in one month");
    assert_eq!(env.state("small"), "changed");
    assert!(env.fails(&["done", "small"]).contains("changed"));
    assert!(env.fails(&["approve", "small"]).contains("C1 changed"));
    env.ok(&["approve", "small", "--quote", "ok"]);
    assert_eq!(env.state("small"), "approved");
    assert!(
        fs::read_to_string(env.log("small"))
            .unwrap()
            .contains("change approved: C1 changed")
    );

    // Notes outside the criteria are not a change
    env.edit("small", "## Decisions\n", "## Decisions\n\n- D1: UTC\n");
    assert_eq!(env.state("small"), "approved");
}

#[test]
fn test_commit_takes_only_the_log() {
    let env = Env::new();
    fs::write(env.repo.join("README.md"), "changed\n").unwrap();
    fs::write(env.repo.join("staged.txt"), "staged\n").unwrap();
    env.git(&["add", "staged.txt"]);
    env.new_with_criteria("login-flow", &[]);
    env.ok(&["approve", "login-flow"]);
    assert_eq!(
        env.git(&["show", "--format=", "--name-only", "HEAD"]),
        "galaxy/tasks/login-flow.md"
    );
    assert_eq!(
        env.git(&["status", "--porcelain"]),
        "M README.md\nA  staged.txt"
    );
}

#[test]
fn test_failed_commit_leaves_everything_as_it_was() {
    let env = Env::new();
    env.new_with_criteria("login-flow", &[]);
    let hook = env.repo.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho no-commits-today >&2\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    let before = fs::read_to_string(env.log("login-flow")).unwrap();
    assert!(
        env.fails(&["approve", "login-flow"])
            .contains("no-commits-today")
    );
    assert_eq!(fs::read_to_string(env.log("login-flow")).unwrap(), before);
    assert_eq!(env.state("login-flow"), "draft");
    assert_eq!(env.git(&["diff", "--cached", "--name-only"]), "");

    fs::rename(&hook, hook.with_extension("off")).unwrap();
    env.ok(&["approve", "login-flow"]);
    let approved = fs::read_to_string(env.log("login-flow")).unwrap();
    fs::rename(hook.with_extension("off"), &hook).unwrap();
    env.fails(&["done", "login-flow"]);
    assert_eq!(fs::read_to_string(env.log("login-flow")).unwrap(), approved);
    assert_eq!(env.state("login-flow"), "approved");
    assert_eq!(env.git(&["status", "--porcelain"]), "");

    env.git(&["checkout", "-q", "--detach"]);
    assert!(
        env.fails(&["done", "login-flow"])
            .contains("not on a branch")
    );
}

#[test]
fn test_mistakes_are_refused_with_their_line() {
    let env = Env::new();
    env.new_with_criteria("login-flow", &[]);
    let good = fs::read_to_string(env.log("login-flow")).unwrap();
    for (from, to, problem) in [
        ("size = \"small\"", "size = \"tiny\"", "tiny"),
        ("fails_before", "fail_before", "fail_before"),
        (
            "id = \"T1\"\ncovers = [\"C1\"]",
            "id = \"T1\"\ncovers = [\"C9\"]",
            "C9",
        ),
        (
            "run = \"cargo test session\"\nfails_before = true\n",
            "",
            "needs a command",
        ),
        ("[\"src/session.rs\"]\n+++", "[\"../x\"]\n+++", "../x"),
    ] {
        assert!(good.contains(from), "{from:?}");
        // The commented example of a new log has some of the same texts, so change the last one
        let at = good.rfind(from).unwrap();
        let bad = format!("{}{to}{}", &good[..at], &good[at + from.len()..]);
        fs::write(env.log("login-flow"), &bad).unwrap();
        let err = env.fails(&["approve", "login-flow"]);
        assert!(err.contains(problem), "{problem}: {err}");
        let line: usize = err
            .split("line ")
            .nth(1)
            .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|number| number.parse().ok())
            .unwrap_or_else(|| panic!("no line in: {err}"));
        let wrong = bad.lines().nth(line - 1).unwrap();
        let expected = if to.is_empty() {
            "\"C1\""
        } else {
            to.lines().last().filter(|l| *l != "+++").unwrap_or("../x")
        };
        assert!(wrong.contains(expected), "line {line} is {wrong:?}: {err}");
    }
    fs::write(
        env.log("login-flow"),
        good.replace("covers = [\"C1\"]", "covers = []"),
    )
    .unwrap();
    assert!(
        env.fails(&["approve", "login-flow"])
            .contains("no slice covers")
    );
    env.ok(&["new", "empty", "--request", "x"]);
    assert!(env.fails(&["approve", "empty"]).contains("no criteria"));
}

#[test]
fn test_runs_only_look_and_links_are_refused() {
    let env = Env::new();
    env.new_with_criteria("login-flow", &[]);
    let hc = env.root.path().join("hc");
    fs::write(
        &hc,
        "#!/bin/sh\necho '{\"address\":\"t1\",\"name\":\"kid\",\"state\":\"live\",\"labels\":{\"galaxy\":\"1\",\"slug\":\"kid\",\"role\":\"worker\"}}'\n",
    )
    .unwrap();
    fs::set_permissions(&hc, fs::Permissions::from_mode(0o755)).unwrap();
    let as_run = |args: &[&str]| {
        env.command(args, &env.repo)
            .env("HC_TERMINAL_ID", "t1")
            .env("VESAPA_GALAXY_HC_BIN", &hc)
            .output()
            .unwrap()
    };
    for args in [
        vec!["new", "other", "--request", "x"],
        vec!["approve", "login-flow", "--quote", "dale"],
        vec!["done", "login-flow"],
    ] {
        let out = as_run(&args);
        assert!(!out.status.success(), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("the run 'kid'"));
    }
    assert!(as_run(&["status", "login-flow"]).status.success());

    let outside = env.root.path().join("outside");
    fs::rename(env.repo.join("galaxy"), &outside).unwrap();
    symlink(&outside, env.repo.join("galaxy")).unwrap();
    assert!(
        env.fails(&["approve", "login-flow"])
            .contains("symbolic link")
    );
    assert!(
        env.fails(&["new", "other", "--request", "x"])
            .contains("symbolic link")
    );
}

#[test]
fn test_private_log_never_touches_the_repository() {
    let env = Env::new();
    env.ok(&["new", "login-flow", "--request", "x", "--private"]);
    let json: Value = serde_json::from_str(&env.ok(&["status", "login-flow", "--json"])).unwrap();
    let file = PathBuf::from(json["tasks"][0]["file"].as_str().unwrap());
    assert!(
        file.starts_with(env.root.path().join("brain/tasks")),
        "{file:?}"
    );
    let text = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        text.replacen("\n+++\n# ", &format!("\n{CRITERIA}+++\n# "), 1),
    )
    .unwrap();
    env.ok(&["approve", "login-flow"]);
    env.ok(&["done", "login-flow"]);
    assert_eq!(env.state("login-flow"), "archived");
    assert!(!env.repo.join("galaxy").exists());
    assert_eq!(env.git(&["log", "--format=%s"]), "first");
}
