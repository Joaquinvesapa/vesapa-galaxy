//! The local history of the notes, and the instructions of Central that depend on the commands.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

struct Env {
    _root: TempDir,
    base: PathBuf,
    config: PathBuf,
}

impl Env {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let base = fs::canonicalize(root.path()).unwrap();
        fs::create_dir(base.join("home")).unwrap();
        Self {
            config: base.join("brain"),
            base,
            _root: root,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"));
        cmd.env("HOME", self.base.join("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("HC_TERMINAL_ID")
            .env_remove("VESAPA_GALAXY_REAL_HOME")
            .arg("--config-dir")
            .arg(&self.config)
            .arg("--data-dir")
            .arg(self.base.join("data"))
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(out.status.success(), "{args:?} failed: {err}");
        assert!(!err.contains("warning"), "{args:?} warned: {err}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "{args:?} should fail");
        String::from_utf8(out.stderr).unwrap()
    }

    fn write(&self, name: &str, text: &str) {
        let file = self.config.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.config, args)
    }

    fn commits(&self) -> usize {
        self.git(&["log", "--format=%H"]).lines().count()
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn test_history_takes_the_notes_and_never_the_private_files() {
    let env = Env::new();
    fs::create_dir(&env.config).unwrap();
    for name in [
        "token",
        "daemon.lock",
        "projects/.atlas-api.md.tmp.12.34",
        "research/page.html",
        "research/keys.toml",
    ] {
        env.write(name, "private\n");
    }
    env.write("research/idea.md", "An idea\n");
    env.write("tasks/atlas-api-1/config.toml", "keep = []\n");
    env.ok(&["brain", "init"]);
    env.ok(&["brain", "add-project", "atlas-api"]);

    assert_eq!(
        env.git(&["ls-files"]).lines().collect::<Vec<_>>(),
        [
            "ORCHESTRATOR.md",
            "config.toml",
            "projects/atlas-api.learnings.md",
            "projects/atlas-api.md",
            "projects/atlas-api.open.md",
            "research/idea.md",
            "tasks/atlas-api-1/config.toml",
            "templates/sub-orchestrator.md",
            "templates/worker.md",
        ]
    );
    // By hand they do not get in either
    env.git(&["add", "."]);
    let staged = env.git(&["ls-files"]);
    for name in ["token", ".lock", ".tmp."] {
        assert!(!staged.contains(name), "{name} is in:\n{staged}");
    }
    assert_eq!(env.git(&["remote"]), "");
    assert_eq!(
        env.git(&["log", "-1", "--format=%an <%ae>"]),
        "vesapa-galaxy <vesapa-galaxy@localhost>"
    );
}

#[test]
fn test_save_commits_edits_deletions_and_what_was_left_staged() {
    let env = Env::new();
    env.ok(&["brain", "init"]);
    env.ok(&["brain", "add-project", "atlas-api"]);
    let before = env.commits();
    assert_eq!(env.ok(&["brain", "save"]), "Nothing new in the notes\n");
    assert_eq!(env.commits(), before);

    env.write("projects/ñandú [1].md", "A name that is not simple\n");
    env.write("projects/atlas-api.md", "It uses port 4000\n");
    fs::remove_file(env.config.join("projects/atlas-api.open.md")).unwrap();
    env.ok(&["brain", "save", "-m", "The port of atlas-api"]);
    assert_eq!(env.commits(), before + 1);
    assert_eq!(
        env.git(&["log", "-1", "--format=%s"]),
        "The port of atlas-api"
    );
    assert_eq!(env.git(&["status", "--porcelain"]), "");

    // As an interrupted save leaves them
    env.write("projects/atlas-api.md", "It uses port 4001\n");
    env.git(&["add", "projects/atlas-api.md"]);
    env.git(&["rm", "-q", "projects/atlas-api.learnings.md"]);
    env.ok(&["brain", "save"]);
    assert_eq!(env.git(&["status", "--porcelain"]), "");
    assert!(env.fails(&["brain", "save", "-m", " "]).contains("empty"));
}

#[test]
fn test_force_keeps_what_it_overwrites_in_the_history() {
    let env = Env::new();
    env.ok(&["brain", "init"]);
    env.write("ORCHESTRATOR.md", "My own rules\n");
    env.ok(&["brain", "init", "--force"]);
    assert_eq!(env.git(&["show", "HEAD~1:ORCHESTRATOR.md"]), "My own rules");
}

#[test]
fn test_private_logs_are_in_the_history() {
    let env = Env::new();
    let repo = env.base.join("atlas-api");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "Start"]);
    env.ok(&["brain", "init"]);
    let path = repo.to_str().unwrap();
    env.ok(&[
        "task",
        "new",
        "login-flow",
        "--private",
        "--repo",
        path,
        "--request",
        "Expire it",
    ]);
    assert!(env.git(&["ls-files"]).contains("/tasks/login-flow.md"));
    assert_eq!(env.git(&["log", "-1", "--format=%s"]), "Log of login-flow");
}

#[test]
fn test_a_problem_with_the_history_does_not_stop_the_command() {
    let env = Env::new();
    env.ok(&["brain", "init"]);
    let hook = env.config.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let out = env.run(&["brain", "add-project", "atlas-api"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("warning"));
    assert!(env.config.join("projects/atlas-api.md").is_file());
    assert_eq!(env.git(&["diff", "--cached", "--name-only"]), "");
    env.fails(&["brain", "save"]);
    fs::remove_file(hook).unwrap();
    env.ok(&["brain", "save"]);
    assert_eq!(env.git(&["status", "--porcelain"]), "");
}

#[test]
fn test_a_larger_repository_keeps_its_own_history() {
    let env = Env::new();
    git(&env.base, &["init", "-q"]);
    env.ok(&["brain", "init"]);
    assert!(!env.config.join(".git").exists());
    assert!(
        env.fails(&["brain", "save"])
            .contains("another Git repository")
    );
    assert_eq!(git(&env.base, &["diff", "--cached", "--name-only"]), "");
}

#[test]
fn test_the_environment_and_links_do_not_move_the_history() {
    let env = Env::new();
    let other = env.base.join("other");
    fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q"]);
    let out = env
        .command(&["brain", "init"])
        .env("GIT_DIR", other.join(".git"))
        .env("GIT_WORK_TREE", &other)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(env.commits(), 1);
    assert_eq!(git(&other, &["status", "--porcelain"]), "");

    fs::rename(env.config.join(".git"), env.base.join("moved")).unwrap();
    symlink(env.base.join("moved"), env.config.join(".git")).unwrap();
    env.write("projects/new.md", "New\n");
    assert!(env.fails(&["brain", "save"]).contains("symlink"));
}

#[test]
fn test_the_folder_of_the_notes_is_not_a_project() {
    let env = Env::new();
    env.ok(&["brain", "init"]);
    let folder = env.config.to_str().unwrap().to_string();
    let inside = env.config.join("projects");
    for repo in [folder.as_str(), inside.to_str().unwrap()] {
        let task = ["task", "new", "oops", "--repo", repo, "--request", "Do it"];
        assert!(env.fails(&task).contains("not a project"));
        let spawn = ["spawn", "--name", "oops", "--repo", repo, "--task", "Do it"];
        assert!(env.fails(&spawn).contains("not a project"));
    }
    assert!(!env.config.join("galaxy").exists());
    assert!(!env.config.join(".orq").exists());
}

/// Each command that the instructions name has to exist, with those options.
#[test]
fn test_instructions_only_name_commands_and_options_that_exist() {
    let env = Env::new();
    env.ok(&["brain", "init"]);
    let mut seen = 0;
    for name in [
        "ORCHESTRATOR.md",
        "templates/worker.md",
        "templates/sub-orchestrator.md",
    ] {
        let text = fs::read_to_string(env.config.join(name)).unwrap();
        for piece in text.split('`').filter_map(|piece| {
            piece
                .trim_start_matches("sh\n")
                .trim()
                .strip_prefix("vesapa-galaxy ")
        }) {
            let words: Vec<&str> = piece.split_whitespace().collect();
            let depth = if ["task", "brain", "accounts"].contains(&words[0]) {
                2
            } else {
                1
            };
            let mut args = words[..depth].to_vec();
            args.push("--help");
            let help = env.ok(&args);
            for option in words
                .iter()
                .map(|word| word.trim_start_matches('['))
                .filter(|word| word.starts_with("--"))
            {
                assert!(
                    help.contains(option),
                    "{name}: `{piece}` uses {option}, which does not exist"
                );
            }
            seen += 1;
        }
    }
    assert!(seen > 20, "only {seen} commands were found");
}

#[test]
fn test_instructions_of_central_keep_the_rules_of_the_user() {
    let env = Env::new();
    env.ok(&["brain", "init"]);
    let text = fs::read_to_string(env.config.join("ORCHESTRATOR.md")).unwrap();
    for rule in [
        "### Projects With a Log: Proof Before the Merge",
        "Never make one up",
        "Never merge a run with `git merge`",
        "Push only when the user says so",
        "Never loosen a criterion",
        "no secrets and no personal data",
    ] {
        assert!(text.contains(rule), "missing: {rule}");
    }
    for name in ["worker", "sub-orchestrator"] {
        let text = fs::read_to_string(env.config.join(format!("templates/{name}.md"))).unwrap();
        assert!(text.contains("If your task comes from a log"), "{name}");
    }
}
