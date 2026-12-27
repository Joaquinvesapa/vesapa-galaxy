//! `overlap`: what live runs would clash on, in real repositories with a stand-in for `hc`.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

/// Answers only what `overlap` asks: `ls` from a file, and `get` like the real one, whose errors
/// are JSON on stderr with code 3.
const FAKE_HC: &str = r#"#!/bin/sh
case "$1" in
  ls) [ -f "$FAKE_HC_DIR/down" ] && { echo '{"error":{"kind":"unreachable","message":"no server"}}' >&2; exit 3; }
      cat "$FAKE_HC_DIR/ls.json" ;;
  get) for last; do :; done
       cat "$FAKE_HC_DIR/get-$last.json" 2>/dev/null || {
         echo '{"error":{"kind":"not_found","message":"no terminal"}}' >&2; exit 3; } ;;
  *) echo "unexpected: $*" >&2; exit 2 ;;
esac
"#;

struct Env {
    root: TempDir,
    repo: PathBuf,
    live: Vec<String>,
}

impl Env {
    /// A repository `demo` whose `main` has some files of 20 lines.
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let env = Self {
            repo: root.path().join("demo"),
            root,
            live: Vec::new(),
        };
        for dir in ["home", "hc", "tmp"] {
            fs::create_dir(env.path(dir)).unwrap();
        }
        fs::write(
            env.path("home/.gitconfig"),
            "[user]\n\tname = Test User\n\temail = test@example.com\n[init]\n\tdefaultBranch = main\n",
        )
        .unwrap();
        let mut sh = Command::new("sh")
            .args(["-c", r#"cat > "$0" && chmod 755 "$0""#])
            .arg(env.path("fake-hc"))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        sh.stdin
            .take()
            .unwrap()
            .write_all(FAKE_HC.as_bytes())
            .unwrap();
        assert!(sh.wait().unwrap().success());
        env.new_repo("demo");
        env
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn new_repo(&self, name: &str) -> PathBuf {
        let repo = self.path(name);
        fs::create_dir(&repo).unwrap();
        self.git(&repo, &["init", "-q"]);
        for file in ["app.txt", "list.txt", "old.txt", "notes.txt"] {
            fs::write(repo.join(file), lines(&[])).unwrap();
        }
        self.git(&repo, &["add", "."]);
        self.git(&repo, &["commit", "-qm", "base"]);
        fs::write(repo.join(".git/info/exclude"), ".orq/\n").unwrap();
        repo
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.git_output(dir, args);
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn git_output(&self, dir: &Path, args: &[&str]) -> Output {
        Command::new("git")
            .current_dir(dir)
            .env("HOME", self.path("home"))
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("XDG_CONFIG_HOME")
            .args(args)
            .output()
            .unwrap()
    }

    /// A live run with its worktree and its `meta.json`, on top of what `repo` has checked out.
    fn run_in(&mut self, repo: &Path, slug: &str, extra: Value) -> PathBuf {
        let worktree = repo.join(".orq").join(slug);
        let branch = format!("orq/{slug}");
        let path = worktree.to_str().unwrap();
        self.git(repo, &["worktree", "add", "-q", "-b", &branch, path]);
        let dir = self.path("data/runs").join(slug);
        fs::create_dir_all(&dir).unwrap();
        let mut meta = json!({
            "slug": slug, "repo_name": repo.file_name().unwrap().to_str(), "repo_root": repo,
            "worktree": worktree, "branch": branch, "runtime": "claude", "role": "worker",
            "base_commit": self.git(repo, &["rev-parse", "HEAD"]),
            "hc_address": format!("t_{slug}"), "hc_name": slug, "parent_run": null,
            "created_at": "2026-01-01T00:00:00Z", "prompt_file": dir.join("prompt.md"),
            "report_file": dir.join("report.md"), "tmp_dir": dir.join("tmp"),
        });
        for (key, value) in extra.as_object().unwrap() {
            meta[key] = value.clone();
        }
        fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
        self.live.push(slug.to_string());
        worktree
    }

    fn worker(&mut self, slug: &str) -> PathBuf {
        let repo = self.repo.clone();
        self.run_in(&repo, slug, json!({}))
    }

    /// A worker that committed `app.txt` with these lines changed.
    fn worker_on(&mut self, slug: &str, file: &str, changed: &[usize]) -> PathBuf {
        let worktree = self.worker(slug);
        self.commit(&worktree, file, &lines(changed));
        worktree
    }

    fn commit(&self, dir: &Path, file: &str, text: &str) {
        fs::write(dir.join(file), text).unwrap();
        self.git(dir, &["add", "-A"]);
        self.git(dir, &["commit", "-qm", "work"]);
    }

    fn overlap(&self, args: &[&str]) -> Output {
        let terminals: Vec<Value> = self
            .live
            .iter()
            .map(|slug| {
                json!({"address": format!("t_{slug}"), "agent": "claude", "name": slug,
                       "state": "live", "status": "working", "turn": 1})
            })
            .collect();
        fs::write(
            self.path("hc/ls.json"),
            json!({ "terminals": terminals }).to_string(),
        )
        .unwrap();
        Command::new(env!("CARGO_BIN_EXE_vesapa-galaxy"))
            .env("HOME", self.path("home"))
            .env("TMPDIR", self.path("tmp"))
            .env("FAKE_HC_DIR", self.path("hc"))
            .env("VESAPA_GALAXY_HC_BIN", self.path("fake-hc"))
            .env_remove("VESAPA_GALAXY_REAL_HOME")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("HC_TERMINAL_ID")
            .arg("--config-dir")
            .arg(self.path("config"))
            .arg("--data-dir")
            .arg(self.path("data"))
            .arg("overlap")
            .args(args)
            .output()
            .unwrap()
    }

    fn text(&self, args: &[&str]) -> String {
        let out = self.overlap(args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut args = args.to_vec();
        args.push("--json");
        serde_json::from_str(&self.text(&args)).unwrap()
    }

    /// The only repository of the answer.
    fn demo(&self) -> Value {
        let mut all = self.json(&[]);
        assert_eq!(all["repositories"].as_array().unwrap().len(), 1, "{all}");
        all["repositories"][0].take()
    }
}

/// 20 lines, with some of them changed in a way that no other call repeats.
fn lines(changed: &[usize]) -> String {
    (1..=20)
        .map(|n| match changed.contains(&n) {
            true => format!("line {n} changed with {changed:?}\n"),
            false => format!("line {n}\n"),
        })
        .collect()
}

fn pair<'a>(repo: &'a Value, a: &str, b: &str) -> &'a Value {
    repo["pairs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["runs"] == json!([a, b]))
        .unwrap_or_else(|| panic!("no pair {a} + {b} in {repo:#}"))
}

fn run<'a>(repo: &'a Value, slug: &str) -> &'a Value {
    repo["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["slug"] == slug)
        .unwrap_or_else(|| panic!("no run {slug} in {repo:#}"))
}

fn paths(list: &Value) -> Vec<&str> {
    let list = list.as_array().unwrap();
    list.iter().map(|f| f["path"].as_str().unwrap()).collect()
}

/// Every file below `dir`: its bytes, its inode and when it was written. Not when for the objects:
/// a merge that gives an object that is already there leaves it as it is, but with a new date.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, u64, i64, i64)> {
    let mut found = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let bytes = match meta.is_dir() {
                true => Vec::new(),
                false => fs::read(&path).unwrap(),
            };
            if meta.is_dir() {
                pending.push(path.clone());
            }
            let written = match path.components().any(|c| c.as_os_str() == "objects") {
                true => (0, 0),
                false => (meta.mtime(), meta.mtime_nsec()),
            };
            found.insert(path, (bytes, meta.ino(), written.0, written.1));
        }
    }
    found
}

#[test]
fn test_overlap_tells_conflicts_from_shared_files_and_clean_pairs() {
    let mut env = Env::new();
    env.worker_on("aa", "app.txt", &[3]);
    env.worker_on("bb", "app.txt", &[3, 4]);
    env.worker_on("cc", "app.txt", &[18]);
    env.worker_on("dd", "list.txt", &[1]);

    let repo = env.demo();
    let clash = pair(&repo, "aa", "bb");
    assert_eq!(clash["would_conflict"], true);
    assert_eq!(paths(&clash["shared"]), ["app.txt"]);
    assert_eq!(paths(&clash["conflicts"]), ["app.txt"]);
    let shares = pair(&repo, "aa", "cc");
    assert_eq!(shares["would_conflict"], false);
    assert_eq!(paths(&shares["shared"]), ["app.txt"]);
    assert_eq!(shares["conflicts"], json!([]));
    let clean = pair(&repo, "aa", "dd");
    assert_eq!(clean["would_conflict"], false);
    assert_eq!(clean["shared"], json!([]));
    assert_eq!(repo["pairs"].as_array().unwrap().len(), 6);

    let text = env.text(&[]);
    let at = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("no {needle:?} in:\n{text}"))
    };
    assert!(at("aa + bb: app.txt") < at("aa + cc: app.txt"));
    assert!(at("aa + cc: app.txt") < at("Clean: "));
    let clean = text.lines().find(|l| l.starts_with("Clean: ")).unwrap();
    assert!(
        clean.contains("aa + dd") && !clean.contains("aa + bb"),
        "{clean}"
    );
}

#[test]
fn test_overlap_names_conflicts_of_rename_and_delete() {
    let mut env = Env::new();
    let renames = env.worker("renames");
    env.git(&renames, &["mv", "old.txt", "new.txt"]);
    env.commit(&renames, "list.txt", &lines(&[2]));
    let deletes = env.worker("deletes");
    env.git(&deletes, &["rm", "-q", "old.txt", "list.txt"]);
    env.git(&deletes, &["commit", "-qm", "delete"]);
    env.worker_on("edits", "old.txt", &[7]);

    let repo = env.demo();
    let clash = pair(&repo, "deletes", "renames");
    assert_eq!(paths(&clash["conflicts"]), ["list.txt", "new.txt"]);
    assert_eq!(clash["conflicts"][0]["kinds"], json!(["modify/delete"]));
    assert_eq!(clash["conflicts"][1]["kinds"], json!(["rename/delete"]));
    // Git follows the rename, so an edit of the old name is no conflict
    let followed = pair(&repo, "edits", "renames");
    assert_eq!(followed["would_conflict"], false);
    assert_eq!(paths(&followed["shared"]), ["old.txt"]);
    let text = env.text(&[]);
    assert!(
        text.contains("deletes + renames: list.txt (modify/delete), new.txt (rename/delete)\n"),
        "{text}"
    );
}

#[test]
fn test_overlap_counts_what_is_not_committed_and_says_it_was_not_compared() {
    let mut env = Env::new();
    env.worker_on("aa", "app.txt", &[3]);
    let bb = env.worker("bb");
    fs::write(bb.join("app.txt"), lines(&[3, 4])).unwrap();
    fs::create_dir(bb.join("sub")).unwrap();
    fs::write(bb.join("sub/fresh.txt"), "new\n").unwrap();
    let cc = env.worker("cc");
    fs::create_dir(cc.join("sub")).unwrap();
    env.commit(&cc, "sub/fresh.txt", "other\n");

    let repo = env.demo();
    assert_eq!(
        run(&repo, "bb")["uncommitted"],
        json!(["app.txt", "sub/fresh.txt"])
    );
    let shares = pair(&repo, "aa", "bb");
    assert_eq!(shares["would_conflict"], false);
    assert_eq!(
        shares["shared"],
        json!([{"path": "app.txt", "uncommitted_in": ["bb"]}])
    );
    assert_eq!(paths(&pair(&repo, "bb", "cc")["shared"]), ["sub/fresh.txt"]);
    let text = env.text(&[]);
    assert!(
        text.contains("aa + bb: app.txt (not compared: not committed in bb)"),
        "{text}"
    );
}

#[test]
fn test_overlap_compares_each_run_with_the_branch_where_it_lands() {
    let mut env = Env::new();
    env.git(&env.repo, &["switch", "-qc", "develop"]);
    env.worker_on("aa", "app.txt", &[3]);
    let bb = env.worker_on("bb", "list.txt", &[3]);
    fs::write(bb.join("app.txt"), lines(&[9])).unwrap();
    let repo = env.repo.clone();
    env.commit(&repo, "app.txt", &lines(&[2, 3]));
    env.commit(&repo, "notes.txt", &lines(&[2, 3]));

    let demo = env.demo();
    let aa = &run(&demo, "aa")["landing"];
    assert_eq!(aa["branch"], "develop");
    assert_eq!((&aa["behind"], &aa["ahead"]), (&json!(2), &json!(1)));
    assert_eq!(aa["would_conflict"], true);
    assert_eq!(paths(&aa["conflicts"]), ["app.txt"]);
    let bb = &run(&demo, "bb")["landing"];
    assert_eq!(bb["would_conflict"], false);
    assert_eq!(
        bb["shared"],
        json!([{"path": "app.txt", "uncommitted_in": ["bb"]}])
    );
    let text = env.text(&[]);
    assert!(text.contains("aa -> develop: app.txt\n"), "{text}");
    assert!(text.contains("Behind develop: aa 2, bb 2\n"), "{text}");
}

#[test]
fn test_overlap_lands_in_the_upstream_when_it_is_ahead_of_the_local_branch() {
    let mut env = Env::new();
    let repo = env.repo.clone();
    let remote = env.path("remote");
    env.git(
        env.root.path(),
        &["clone", "-q", "--bare", "demo", "remote"],
    );
    env.git(
        &repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    env.git(&repo, &["fetch", "-q"]);
    env.git(&repo, &["branch", "-q", "-u", "origin/main"]);
    env.worker_on("aa", "app.txt", &[3]);
    env.worker_on("bb", "list.txt", &[3]);
    assert_eq!(run(&env.demo(), "aa")["landing"]["branch"], "main");

    // Somebody lands through the remote, first without a fetch here
    let other = env.path("other");
    env.git(env.root.path(), &["clone", "-q", "remote", "other"]);
    env.commit(&other, "app.txt", &lines(&[2, 3]));
    env.git(&other, &["push", "-q"]);
    let landing = run(&env.demo(), "aa")["landing"].clone();
    assert_eq!(
        (&landing["branch"], &landing["behind"]),
        (&json!("main"), &json!(0)),
        "it never fetches"
    );
    env.git(&repo, &["fetch", "-q"]);
    let demo = env.demo();
    let landing = &run(&demo, "aa")["landing"];
    assert_eq!(landing["branch"], "origin/main");
    assert_eq!(landing["behind"], 1);
    assert_eq!(landing["would_conflict"], true);
    assert_eq!(demo["notes"], json!([]));
    let text = env.text(&[]);
    assert!(text.contains("aa -> origin/main: app.txt\n"), "{text}");
    assert!(text.contains("Behind origin/main: aa 1, bb 1\n"), "{text}");

    // Diverged: the local one, and it says so
    env.commit(&repo, "notes.txt", &lines(&[1]));
    let demo = env.demo();
    assert_eq!(run(&demo, "aa")["landing"]["branch"], "main");
    assert_eq!(run(&demo, "aa")["landing"]["would_conflict"], false);
    let note = "main and origin/main have diverged: compared with main";
    assert_eq!(demo["notes"], json!([note]));
    assert!(env.text(&[]).contains(note));
}

#[test]
fn test_overlap_lands_the_child_of_a_leader_in_the_branch_of_the_leader() {
    let mut env = Env::new();
    let repo = env.repo.clone();
    let lead = env.run_in(&repo, "lead", json!({"role": "sub-orchestrator"}));
    env.run_in(&repo, "kid", json!({"parent_run": "lead"}));
    let kid = repo.join(".orq/kid");
    env.commit(&kid, "app.txt", &lines(&[3]));
    env.commit(&lead, "app.txt", &lines(&[3, 4]));

    let demo = env.demo();
    let landing = &run(&demo, "kid")["landing"];
    assert_eq!(landing["branch"], "orq/lead");
    assert_eq!(landing["would_conflict"], true);
    assert_eq!(run(&demo, "lead")["landing"]["branch"], "main");
}

#[test]
fn test_overlap_names_the_runs_that_it_leaves_out_with_the_reason() {
    let mut env = Env::new();
    let repo = env.repo.clone();
    env.worker_on("aa", "app.txt", &[3]);
    env.worker_on("bb", "app.txt", &[3, 4]);
    env.git(&repo, &["switch", "-q", "orq/aa", "--detach"]);
    env.run_in(&repo, "check", json!({"role": "verifier", "reviews": "aa"}));
    // Runs from before the role `verifier` existed
    env.run_in(&repo, "old-check", json!({"reviews": "aa"}));
    env.git(&repo, &["switch", "-q", "main"]);
    let draw = env.run_in(&repo, "draw", json!({"role": "designer"}));
    fs::write(draw.join("app.txt"), "x").unwrap();
    env.worker("idle");
    let gone = env.worker_on("gone", "app.txt", &[3]);
    fs::remove_dir_all(gone).unwrap();
    let loose = env.worker_on("loose", "app.txt", &[3]);
    env.git(&loose, &["switch", "-q", "--detach"]);
    let unborn = env.worker("unborn");
    env.git(&unborn, &["switch", "-q", "--orphan", "fresh"]);
    let merging = env.worker_on("merging", "app.txt", &[3, 5]);
    assert!(
        !env.git_output(&merging, &["merge", "orq/bb"])
            .status
            .success()
    );
    let rebasing = env.worker_on("rebasing", "app.txt", &[3, 6]);
    assert!(
        !env.git_output(&rebasing, &["rebase", "orq/bb"])
            .status
            .success()
    );
    let foreign = env.worker_on("foreign", "app.txt", &[3]);
    fs::remove_file(foreign.join(".git")).unwrap();

    let demo = env.demo();
    assert_eq!(demo["pairs"].as_array().unwrap().len(), 1, "{demo:#}");
    assert_eq!(pair(&demo, "aa", "bb")["would_conflict"], true);
    let text = env.text(&[]);
    for (slug, reason) in [
        ("check", "verifier of aa"),
        ("old-check", "verifier of aa"),
        ("draw", "designer"),
        ("idle", "nothing that main does not have"),
        ("gone", "its worktree is gone"),
        ("loose", "detached HEAD"),
        ("unborn", "its branch has no commits"),
        ("merging", "in the middle of a merge"),
        ("rebasing", "in the middle of a rebase"),
        ("foreign", "its folder is not a worktree of this repository"),
    ] {
        assert_eq!(run(&demo, slug)["left_out"], reason, "{slug}");
        assert!(text.contains(&format!("{slug} ({reason})")), "{text}");
    }
    assert_eq!(run(&demo, "aa")["left_out"], Value::Null);
}

#[test]
fn test_overlap_goes_on_when_the_main_checkout_is_in_the_middle_of_something() {
    for operation in ["merge", "rebase"] {
        let mut env = Env::new();
        let repo = env.repo.clone();
        env.git(&repo, &["switch", "-qc", "develop"]);
        env.worker_on("aa", "app.txt", &[3]);
        env.worker_on("bb", "app.txt", &[3, 4]);
        env.commit(&repo, "app.txt", &lines(&[2, 3]));
        assert!(
            !env.git_output(&repo, &[operation, "orq/bb"])
                .status
                .success()
        );

        let demo = env.demo();
        assert_eq!(pair(&demo, "aa", "bb")["would_conflict"], true);
        assert_eq!(run(&demo, "aa")["landing"]["branch"], "develop");
        assert_eq!(run(&demo, "aa")["landing"]["behind"], 1);
        let note = format!("the main checkout is in the middle of a {operation}");
        assert!(
            demo["notes"][0].as_str().unwrap().starts_with(&note),
            "{demo:#}"
        );
        assert!(env.text(&[]).contains(&note));
    }
}

#[test]
fn test_overlap_touches_nothing_in_the_repository() {
    let mut env = Env::new();
    let aa = env.worker_on("aa", "app.txt", &[3]);
    let bb = env.worker_on("bb", "app.txt", &[3, 4]);
    let cc = env.worker_on("cc", "app.txt", &[18]);
    // So the merges give a tree that the repository does not have
    env.commit(&cc, "notes.txt", &lines(&[18]));
    // The same bytes with a new date: a plain `git status` would write the index
    let file = fs::File::options()
        .write(true)
        .open(bb.join("list.txt"))
        .unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    // Somebody is committing: whoever wants this lock would fail or wait
    let git_dir = env.git(&aa, &["rev-parse", "--absolute-git-dir"]);
    fs::write(Path::new(&git_dir).join("index.lock"), "").unwrap();
    // A merge driver writes its files in the current folder
    fs::write(env.repo.join(".git/info/attributes"), "app.txt merge=own\n").unwrap();
    env.git(
        &env.repo,
        &["config", "merge.own.driver", "pwd > %A.cwd; false"],
    );

    let before = snapshot(&env.repo);
    assert_eq!(pair(&env.demo(), "aa", "cc")["would_conflict"], true);
    env.text(&[]);
    let after = snapshot(&env.repo);
    let differ: Vec<_> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .collect();
    assert!(differ.is_empty(), "changed: {differ:?}");
    assert_eq!(fs::read_dir(env.path("tmp")).unwrap().count(), 0);
    assert!(!env.path("data/locks").exists());
}

#[test]
fn test_overlap_merges_with_the_attributes_of_the_repository() {
    let mut env = Env::new();
    let repo = env.repo.clone();
    env.commit(&repo, ".gitattributes", "notes.txt merge=union\n");
    for slug in ["aa", "bb"] {
        let worktree = env.worker(slug);
        env.commit(&worktree, "notes.txt", &(lines(&[]) + slug + "\n"));
    }
    assert_eq!(pair(&env.demo(), "aa", "bb")["would_conflict"], false);
}

#[test]
fn test_overlap_chooses_repositories_and_runs() {
    let mut env = Env::new();
    env.worker_on("aa", "app.txt", &[3]);
    env.worker_on("bb", "app.txt", &[3, 4]);
    env.worker_on("cc", "app.txt", &[3, 5]);
    let single = env.new_repo("single");
    let alone = env.run_in(&single, "alone", json!({}));
    env.commit(&alone, "app.txt", &lines(&[3]));

    let names = |all: &Value| -> Vec<String> {
        all["repositories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["repo_name"].as_str().unwrap().to_string())
            .collect()
    };
    let pairs = |all: &Value| -> Vec<Value> {
        all["repositories"][0]["pairs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["runs"].clone())
            .collect()
    };
    // Without `--repo`, only where there are two or more
    assert_eq!(names(&env.json(&[])), ["demo"]);
    // With it, also from inside a worktree, and with only one run
    let one = env.json(&["--repo", alone.to_str().unwrap()]);
    assert_eq!(names(&one), ["single"]);
    assert_eq!(run(&one["repositories"][0], "alone")["landing"]["ahead"], 1);
    // One name: against all the others. Several: among them
    let one = env.json(&["bb"]);
    assert_eq!(pairs(&one), [json!(["aa", "bb"]), json!(["bb", "cc"])]);
    assert_eq!(
        run(&one["repositories"][0], "aa")["landing"],
        Value::Null,
        "nobody asked about aa alone"
    );
    assert_eq!(pairs(&env.json(&["cc", "aa"])), [json!(["aa", "cc"])]);
    assert_eq!(names(&env.json(&["alone"])), ["single"]);

    env.live = vec!["alone".into()];
    assert_eq!(env.text(&[]), "No repository has two or more live runs\n");
    assert_eq!(
        env.text(&["--repo", env.repo.to_str().unwrap()]),
        format!("No live runs in {}\n", env.repo.display())
    );
}

#[test]
fn test_overlap_errors_name_what_failed() {
    let mut env = Env::new();
    env.worker_on("aa", "app.txt", &[3]);
    let single = env.new_repo("single");
    let plain = env.path("home");
    let fails = |args: &[&str], needle: &str| {
        let out = env.overlap(args);
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
        assert!(err.starts_with("Error: ") && err.contains(needle), "{err}");
    };
    fails(&["nobody"], "'nobody'");
    fails(&["--repo", single.to_str().unwrap(), "aa"], "'aa'");
    fails(
        &["--repo", plain.to_str().unwrap()],
        plain.to_str().unwrap(),
    );
    fs::write(env.path("hc/down"), "").unwrap();
    fails(&[], "fake-hc");
}

#[test]
fn test_overlap_reads_the_labels_of_a_run_without_metadata() {
    let mut env = Env::new();
    env.worker_on("aa", "app.txt", &[3]);
    let bb = env.worker_on("bb", "app.txt", &[3, 4]);
    env.worker_on("old-check", "app.txt", &[3]);
    env.live.push("lost".into());
    let label = |slug: &str, labels: Value| {
        let _ = fs::remove_file(env.path("data/runs").join(slug).join("meta.json"));
        let detail = json!({"address": format!("t_{slug}"), "name": slug, "cwd": null,
                            "parent": null, "state": "live", "status": null, "labels": labels});
        fs::write(
            env.path(&format!("hc/get-t_{slug}.json")),
            detail.to_string(),
        )
        .unwrap();
    };
    label("bb", json!({"galaxy": "1", "worktree": bb}));
    label(
        "old-check",
        json!({"galaxy": "1", "worktree": bb, "reviews": "aa"}),
    );
    label("lost", json!({"galaxy": "1"}));

    let all = env.json(&[]);
    let demo = &all["repositories"][0];
    assert_eq!(pair(demo, "aa", "bb")["would_conflict"], true);
    assert_eq!(run(demo, "bb")["landing"]["branch"], "main");
    assert_eq!(run(demo, "old-check")["left_out"], "verifier of aa");
    assert_eq!(all["unplaced"], json!(["lost"]));
    assert!(
        env.text(&[])
            .contains("of no repository that can be read: lost\n")
    );
}
