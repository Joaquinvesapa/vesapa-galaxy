//! `check`: runs what a task promised, on the exact commit of a run and in a checkout of its own,
//! so that neither the report of the worker nor a file left in its folder counts as proof.

use crate::changes::{self, Expected};
use crate::guard;
use crate::paths::{Paths, validate_slug};
use crate::proof::{CommandResult, OldOutcome, OldResult, Proof, ProofReport, covered};
use crate::spawn::{ensure_private_dir, utc_now_rfc3339};
use crate::tasks::{Slice, TaskRepo, TaskState, fnv1a, refuse_runs};
use crate::worktree::{self, git_stdout, resolve_commit};
use anyhow::{Context, Result, bail};
use clap::Args;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Name of the run (slug)
    pub slug: String,
    /// The task it works on, or one slice of it: `login-flow` or `login-flow#T1`
    #[arg(long)]
    pub task_ref: String,
    /// Output structured JSON
    #[arg(long)]
    pub json: bool,
    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,
}

pub fn check_run(paths: &Paths, args: &CheckArgs) -> Result<ProofReport> {
    let slug = &args.slug;
    validate_slug(slug)?;
    refuse_runs(&args.hc_bin, "check a run")?;
    let meta = guard::load_run_meta(paths, &paths.run_dir(slug)?)?
        .with_context(|| format!("run '{slug}' not found"))?;
    if let Some(machine) = &meta.machine {
        bail!("cannot check '{slug}': it works on another machine ({machine})");
    }
    if let Some(target) = &meta.reviews {
        bail!("'{slug}' is a verifier: check '{target}', the run it reviews");
    }

    let repo = TaskRepo::resolve(paths, &meta.repo_root)?;
    let (task, slice) = match args.task_ref.split_once('#') {
        Some((task, slice)) => (task, Some(slice)),
        None => (args.task_ref.as_str(), None),
    };
    let found = repo.find_open(task)?;
    let contract = match (repo.output(&found, None)?.state, repo.approval(task)?) {
        (TaskState::Approved, Some(approval)) => approval.contract,
        (state, _) => bail!(
            "cannot check against '{task}': it is {}, not approved; run `vesapa-galaxy task approve {task}` first",
            state.as_str()
        ),
    };
    let slices: Vec<Slice> = contract
        .slices
        .iter()
        .filter(|known| slice.is_none_or(|id| known.id == id))
        .cloned()
        .collect();
    if slices.is_empty() {
        bail!("task '{task}' has no slice '{}'", slice.unwrap_or_default());
    }
    let config = repo.config(found.private)?.with_context(|| {
        format!(
            "{} is missing: it says how the project is checked{}",
            repo.config_name(found.private),
            if found.private {
                ""
            } else {
                ", and it has to be committed in the main checkout"
            }
        )
    })?;

    let branch = format!("refs/heads/{}", meta.branch);
    let commit = resolve_commit(repo.root(), &branch)
        .with_context(|| format!("the branch of '{slug}' cannot be read: {}", meta.branch))?;
    let base = git_stdout(repo.root(), &["merge-base", "HEAD", &commit])
        .context("the branch of the run and the main checkout have nothing in common")?;
    let base = String::from_utf8_lossy(&base).trim().to_string();
    if base == commit {
        bail!(
            "nothing to check: {} has no commits that are not already in {}",
            meta.branch,
            repo.root().display()
        );
    }
    let changes = changes::inspect(
        repo.root(),
        &base,
        &commit,
        &Expected {
            files: slices
                .iter()
                .flat_map(|slice| slice.files.iter().map(String::as_str))
                .collect(),
            risky: &config.risky_paths,
            owns_folder: !found.private,
        },
    )?;

    let folder = repo.proof_dir(task, slug);
    let checkout = Checkout::lock(paths, repo.key())?;
    let previous = {
        let _lock = repo.lock(paths)?;
        ensure_private_dir(&repo.proofs_dir(task))?;
        ensure_private_dir(&folder)?;
        // What was run on this commit, prepared in the same way, is still true
        repo.proof(task, slug)?.filter(|previous| {
            previous.commit == commit
                && previous.config.setup == config.setup
                && previous.config.keep == config.keep
        })
    };
    let (results, old_code) = previous.map_or_else(Default::default, |p| {
        let old_code = if p.base == base {
            p.old_code
        } else {
            Vec::new()
        };
        (p.results, old_code)
    });
    let mut proof = Proof {
        run: slug.clone(),
        branch: meta.branch.clone(),
        base,
        commit,
        checked_at: utc_now_rfc3339(),
        config,
        slices,
        uncommitted: if worktree::has_own_git_dir(&meta.worktree) {
            worktree::dirty_count(&meta.worktree)?
        } else {
            0
        },
        forbidden: changes.forbidden,
        risky: changes.risky,
        findings: changes.findings,
        setup: None,
        results,
        old_code,
    };

    let mut commands: Vec<&str> = covered(&contract, &proof.slices)
        .filter_map(|criterion| criterion.run.as_deref())
        .chain(proof.config.checks.iter().map(|check| check.run.as_str()))
        .collect();
    let mut seen = std::collections::HashSet::new();
    commands.retain(|run| seen.insert(*run));
    let commands: Vec<String> = commands.into_iter().map(str::to_string).collect();
    let before: Vec<String> = covered(&contract, &proof.slices)
        .filter(|criterion| criterion.fails_before)
        .filter_map(|criterion| criterion.run.clone())
        .collect();

    let runner = Runner {
        checkout: &checkout,
        folder: &folder,
        setup: proof.config.setup.clone(),
        keep: proof.config.keep.clone(),
        limit: Duration::from_secs(proof.config.time_limit_minutes * 60),
    };
    // Saved after each command, so that a check that is cut short does not hide a failure
    let save = |proof: &Proof| -> Result<()> {
        let _lock = repo.lock(paths)?;
        repo.save_proof(task, proof)
    };
    let passed = |proof: &Proof, run: &str| proof.results.iter().any(|r| r.run == run && r.passed);

    let pending: Vec<&String> = commands.iter().filter(|run| !passed(&proof, run)).collect();
    let mut can_run = true;
    if !pending.is_empty() {
        checkout.fetch(repo.root(), &branch, &proof.commit)?;
        checkout.place(&proof.commit, None, Some(&runner.keep))?;
        proof.setup = runner.setup("setup")?;
        can_run = proof.setup.as_ref().is_none_or(|setup| setup.passed);
    }
    save(&proof)?;
    for run in pending.into_iter().filter(|_| can_run) {
        let known = proof.results.iter().position(|result| result.run == *run);
        // Kept only for this commit, so it failed on it
        let unsteady = known.is_some();
        let mut result = None;
        for pass in 0..if unsteady { 2 } else { 1 } {
            checkout.place(&proof.commit, None, None)?;
            let ended = runner.run(run, "run", pass > 0)?;
            let stop = !ended.passed;
            result = Some(CommandResult { unsteady, ..ended });
            if stop {
                break;
            }
        }
        let result = result.context("a command was not run")?;
        match known {
            Some(at) => proof.results[at] = result,
            None => proof.results.push(result),
        }
        save(&proof)?;
    }

    let pending: Vec<String> = before
        .into_iter()
        .filter(|run| {
            passed(&proof, run)
                && !proof
                    .old_code
                    .iter()
                    .any(|old| old.run == *run && old.outcome != OldOutcome::Unknown)
        })
        .collect();
    if !pending.is_empty() {
        proof.old_code.retain(|old| !pending.contains(&old.run));
        proof.old_code.extend(runner.try_on_old_code(
            &pending,
            repo.root(),
            &branch,
            &proof,
            &changes.test_files,
            changes.inline_tests,
        )?);
    }
    save(&proof)?;
    repo.report(task, &proof, found.private)?
        .with_context(|| format!("the approval of '{task}' disappeared during the check"))
}

struct Runner<'a> {
    checkout: &'a Checkout,
    folder: &'a Path,
    setup: Option<String>,
    keep: Vec<String>,
    limit: Duration,
}

impl Runner<'_> {
    /// Runs `command` in the checkout, with its output in a private file.
    fn run(&self, command: &str, prefix: &str, append: bool) -> Result<CommandResult> {
        let name = format!("{prefix}-{:016x}.log", fnv1a(Path::new(command)));
        let output = self.folder.join(name);
        let mut options = OpenOptions::new();
        options.write(true).mode(0o600);
        if append {
            options.append(true);
        } else {
            // A new file, so nothing that was put in its place is followed
            match fs::remove_file(&output) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => {
                    return Err(err)
                        .with_context(|| format!("failed to replace {}", output.display()));
                }
                _ => {}
            }
            options.create_new(true);
        }
        let mut file = options
            .open(&output)
            .with_context(|| format!("failed to write {}", output.display()))?;
        writeln!(file, "$ {command}")
            .with_context(|| format!("failed to write {}", output.display()))?;
        eprintln!("running: {command}");
        let ended = run_command(&self.checkout.dir, command, self.limit, &file)?;
        Ok(CommandResult {
            run: command.to_string(),
            passed: ended.code == Some(0),
            detail: match ended.code {
                Some(0) => String::new(),
                Some(code) => format!("ended with code {code}"),
                None if ended.timed_out => format!(
                    "did not end in {} minutes",
                    self.limit.as_secs().div_ceil(60)
                ),
                None => "was killed by a signal".to_string(),
            },
            seconds: ended.seconds,
            output,
            unsteady: false,
        })
    }

    fn setup(&self, prefix: &str) -> Result<Option<CommandResult>> {
        self.setup
            .as_ref()
            .map(|setup| self.run(setup, prefix, false))
            .transpose()
    }

    /// Runs `commands` on the code from before the change, with the new tests put on it. A test
    /// that passes there would also pass if nothing had been done.
    fn try_on_old_code(
        &self,
        commands: &[String],
        root: &Path,
        branch: &str,
        proof: &Proof,
        test_files: &[String],
        inline_tests: bool,
    ) -> Result<Vec<OldResult>> {
        let unknown = |run: &String, detail: &str, output: Option<PathBuf>| OldResult {
            run: run.clone(),
            outcome: OldOutcome::Unknown,
            detail: detail.to_string(),
            output,
        };
        if test_files.is_empty() {
            let why = "the change has no test in a file of its own";
            return Ok(commands.iter().map(|run| unknown(run, why, None)).collect());
        }
        self.checkout.fetch(root, branch, &proof.commit)?;
        let tests = Some((proof.commit.as_str(), test_files));
        self.checkout.place(&proof.base, tests, Some(&self.keep))?;
        if let Some(setup) = self.setup("old-setup")?.filter(|setup| !setup.passed) {
            let why = format!("the setup of the project {} there", setup.detail);
            return Ok(commands
                .iter()
                .map(|run| unknown(run, &why, Some(setup.output.clone())))
                .collect());
        }
        let mut results = Vec::new();
        for run in commands {
            self.checkout.place(&proof.base, tests, None)?;
            let ended = self.run(run, "old", false)?;
            let output = Some(ended.output);
            results.push(if ended.passed && inline_tests {
                unknown(
                    run,
                    "it passes there, but some new tests are in files that also have code, and those were left out",
                    output,
                )
            } else if ended.passed {
                OldResult {
                    run: run.clone(),
                    outcome: OldOutcome::Passes,
                    detail: "its test also passes on the old code, so it proves nothing".to_string(),
                    output,
                }
            } else if matches!(ended.detail.as_str(), "ended with code 126" | "ended with code 127")
                || !ended.detail.starts_with("ended")
            {
                // It could not start or did not end: that says nothing about the test
                unknown(run, &format!("it {}", ended.detail), output)
            } else {
                OldResult {
                    run: run.clone(),
                    outcome: OldOutcome::Fails,
                    detail: ended.detail,
                    output,
                }
            });
        }
        Ok(results)
    }
}

/// A copy of the repository for one check at a time. It is a clone without remotes and not a
/// worktree, so a command run in it cannot move the branches of the user.
struct Checkout {
    dir: PathBuf,
    _lock: File,
}

impl Checkout {
    fn lock(paths: &Paths, key: &str) -> Result<Self> {
        let folder = paths.checks_dir().join(key);
        fs::create_dir_all(&paths.data_dir)
            .with_context(|| format!("failed to create {}", paths.data_dir.display()))?;
        ensure_private_dir(&paths.checks_dir())?;
        ensure_private_dir(&folder)?;
        let lock = guard::try_lock_file(&folder.join(".lock"))?.with_context(|| {
            format!("another check of {key} is running: try again when it ends")
        })?;
        Ok(Self {
            dir: folder.join("checkout"),
            _lock: lock,
        })
    }

    fn git(&self, args: &[&OsStr]) -> Result<()> {
        let mut command = Command::new("git");
        forget_caller(&mut command);
        let shown = args.join(OsStr::new(" "));
        let output = command
            // The hooks of the user are for their own checkouts
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .output()
            .with_context(|| format!("failed to run `git {}`", shown.display()))?;
        if !output.status.success() {
            bail!(
                "`git {}` failed: {}\nIt is only a copy for checks: if it is damaged, delete {} and try again",
                shown.display(),
                String::from_utf8_lossy(&output.stderr).trim(),
                self.dir.display()
            );
        }
        Ok(())
    }

    fn git_here(&self, args: &[&str]) -> Result<()> {
        let mut all = vec![OsStr::new("-C"), self.dir.as_os_str()];
        all.extend(args.iter().map(OsStr::new));
        self.git(&all)
    }

    /// Brings `commit`, which is in `branch` of the repository at `root`.
    fn fetch(&self, root: &Path, branch: &str, commit: &str) -> Result<()> {
        if fs::symlink_metadata(&self.dir).is_err() {
            // Cloned apart and renamed, so that a clone that is cut short is not used
            let part = self.dir.with_extension("part");
            if part.exists() {
                fs::remove_dir_all(&part)
                    .with_context(|| format!("failed to delete {}", part.display()))?;
            }
            self.git(&[
                OsStr::new("clone"),
                OsStr::new("--quiet"),
                OsStr::new("--no-checkout"),
                OsStr::new("--origin=user"),
                root.as_os_str(),
                part.as_os_str(),
            ])?;
            fs::rename(&part, &self.dir)
                .with_context(|| format!("failed to create {}", self.dir.display()))?;
            self.git_here(&["remote", "remove", "user"])?;
        }
        if !worktree::has_own_git_dir(&self.dir) {
            bail!("{} is damaged: delete it and try again", self.dir.display());
        }
        self.git(&[
            OsStr::new("-C"),
            self.dir.as_os_str(),
            OsStr::new("fetch"),
            OsStr::new("--quiet"),
            root.as_os_str(),
            OsStr::new(&format!("+{branch}:refs/galaxy/run")),
        ])?;
        self.git_here(&["cat-file", "-e", &format!("{commit}^{{commit}}")])
            .context("the branch changed during the check")
    }

    /// Leaves the tracked files as they are in `commit`, with the files of another commit on top.
    /// With `clean`, it deletes everything else but those patterns; without it, what the setup
    /// and the builds made stays.
    fn place(
        &self,
        commit: &str,
        on_top: Option<(&str, &[String])>,
        clean: Option<&[String]>,
    ) -> Result<()> {
        // Left by a git that was killed; nobody else uses this copy
        let _ = fs::remove_file(self.dir.join(".git/index.lock"));
        self.git_here(&["reset", "--quiet", "--hard"])?;
        self.git_here(&["checkout", "--quiet", "--force", "--detach", commit])?;
        if let Some(keep) = clean {
            let mut args = vec!["clean", "-ffdxq"];
            for pattern in keep {
                args.extend(["-e", pattern]);
            }
            self.git_here(&args)?;
        }
        if let Some((from, files)) = on_top {
            let mut args = vec!["--literal-pathspecs", "checkout", "--quiet", from, "--"];
            args.extend(files.iter().map(String::as_str));
            self.git_here(&args)?;
        }
        Ok(())
    }
}

/// The variables that tell a program which repository or terminal it was called from.
fn forget_caller(command: &mut Command) {
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_PREFIX",
        "HC_TERMINAL_ID",
    ] {
        command.env_remove(name);
    }
}

struct Ended {
    /// `None` when it was killed.
    code: Option<i32>,
    timed_out: bool,
    seconds: u64,
}

/// `$1` runs in a process group with a watcher that ends the whole group when the other side of
/// its input closes: at the time limit, when the command ends leaving something behind, and also
/// if this program dies.
const WATCHED: &str = r#"exec 3<&0
( (cat <&3; kill -KILL 0) >/dev/null 2>&1 & )
exec sh -c "$1" 3<&- </dev/null"#;

fn run_command(dir: &Path, command: &str, limit: Duration, output: &File) -> Result<Ended> {
    let clone = || output.try_clone().context("failed to share an output file");
    let mut shell = Command::new("sh");
    forget_caller(&mut shell);
    let start = Instant::now();
    let mut child = shell
        .args(["-c", WATCHED, "sh", command])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(clone()?)
        .stderr(clone()?)
        .process_group(0)
        .spawn()
        .context("failed to run sh")?;
    let leash = child.stdin.take();
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .with_context(|| format!("failed to wait for `{command}`"))?
        {
            break status;
        }
        if start.elapsed() >= limit {
            timed_out = true;
            break {
                drop(leash);
                child
                    .wait()
                    .with_context(|| format!("failed to wait for `{command}`"))?
            };
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    Ok(Ended {
        code: status.code().filter(|_| !timed_out),
        timed_out,
        seconds: start.elapsed().as_secs(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(command: &str, limit: Duration) -> (Ended, String) {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("out");
        let ended = run_command(dir.path(), command, limit, &File::create(&path).unwrap());
        (ended.unwrap(), fs::read_to_string(path).unwrap())
    }

    fn is_alive(pid: &str) -> bool {
        // A zombie waiting for its parent is not alive
        fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|stat| !stat.rsplit(')').next().unwrap().starts_with(" Z"))
    }

    #[test]
    fn test_command_gives_its_code_and_all_its_output() {
        let (ended, output) = run(
            "cat; echo out; echo err >&2; exit 3",
            Duration::from_secs(20),
        );
        assert_eq!((ended.code, ended.timed_out), (Some(3), false));
        assert_eq!(output, "out\nerr\n");
        let (ended, _) = run("kill -TERM $$", Duration::from_secs(20));
        assert_eq!((ended.code, ended.timed_out), (None, false));
    }

    #[test]
    fn test_nothing_stays_alive_after_the_end_or_the_limit() {
        for (command, limit, timed_out) in [
            ("sleep 60 & echo $!", 20_000, false),
            ("sleep 60 & echo $!; wait", 500, true),
        ] {
            let (ended, output) = run(command, Duration::from_millis(limit));
            assert_eq!(ended.timed_out, timed_out, "{command}");
            let start = Instant::now();
            while is_alive(output.trim()) {
                assert!(start.elapsed() < Duration::from_secs(10), "{command}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
