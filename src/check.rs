//! `check`: runs what a task promised, on the exact commit of a run and in a checkout of its own,
//! so that neither the report of the worker nor a file left in its folder counts as proof.

use crate::changes::{self, Expected};
use crate::guard;
use crate::paths::{Paths, validate_slug};
use crate::proof::{
    CommandResult, OldOutcome, OldResult, ProjectConfig, Proof, ProofReport, covered,
};
use crate::review::{self, Approved};
use crate::spawn::{RunMeta, ensure_private_dir, utc_now_rfc3339, write_file_atomic_0600};
use crate::tasks::{Contract, Slice, TaskRepo, fnv1a, refuse_runs};
use crate::worktree::{self, git_stdout, resolve_commit};
use anyhow::{Context, Result, bail};
use clap::Args;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Name of the run (slug)
    pub slug: String,
    /// The task it works on, or one slice of it: `login-flow` or `login-flow#T1` [default: the
    /// one it was started for]
    #[arg(long)]
    pub task_ref: Option<String>,
    /// Output structured JSON
    #[arg(long)]
    pub json: bool,
    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,
}

/// A run, its task and how its project is checked, as they are now.
pub(crate) struct Subject {
    pub repo: TaskRepo,
    pub meta: RunMeta,
    pub task: String,
    pub approved: Approved,
    pub config: ProjectConfig,
    /// Where its branch is.
    pub commit: String,
}

impl Subject {
    /// `given` is the task, for a run that was started without one.
    pub(crate) fn load(
        paths: &Paths,
        slug: &str,
        given: Option<&str>,
        action: &str,
    ) -> Result<Self> {
        let meta = guard::load_run_meta(paths, &paths.run_dir(slug)?)?
            .with_context(|| format!("run '{slug}' not found"))?;
        if let Some(machine) = &meta.machine {
            bail!("cannot {action} '{slug}': it works on another machine ({machine})");
        }
        if let Some(target) = &meta.reviews {
            bail!("'{slug}' is a verifier: {action} '{target}', the run it reviews");
        }

        let repo = TaskRepo::resolve(paths, &meta.repo_root)?;
        let task_ref = match (given, meta.task_ref.as_deref()) {
            (Some(given), Some(known)) if given != known => {
                bail!("'{slug}' was started for '{known}', not for '{given}'")
            }
            (given, known) => given.or(known).with_context(|| {
                format!("'{slug}' was started without a task: pass --task-ref <task>[#<slice>]")
            })?,
        };
        let (task, slice) = review::split_ref(task_ref);
        let task = task.to_string();
        let approved = repo
            .approved(&task, slice)
            .with_context(|| format!("cannot {action} against '{task_ref}'"))?;
        let private = approved.private;
        let config = repo.config(private)?.with_context(|| {
            format!(
                "{} is missing: it says how the project is checked{}",
                repo.config_name(private),
                if private {
                    ""
                } else {
                    ", and it has to be committed in the main checkout"
                }
            )
        })?;
        let commit = resolve_commit(repo.root(), &format!("refs/heads/{}", meta.branch))
            .with_context(|| format!("the branch of '{slug}' cannot be read: {}", meta.branch))?;
        Ok(Self {
            repo,
            meta,
            task,
            approved,
            config,
            commit,
        })
    }
}

/// The commands of the criteria of `slices` and of the project, each one once.
pub(crate) fn commands_of(
    contract: &Contract,
    slices: &[Slice],
    config: &ProjectConfig,
) -> Vec<String> {
    let mut seen = HashSet::new();
    covered(contract, slices)
        .filter_map(|criterion| criterion.run.as_ref())
        .chain(config.checks.iter().map(|check| &check.run))
        .filter(|run| seen.insert(run.as_str()))
        .cloned()
        .collect()
}

pub fn check_run(paths: &Paths, args: &CheckArgs) -> Result<ProofReport> {
    let slug = &args.slug;
    validate_slug(slug)?;
    refuse_runs(&args.hc_bin, "check a run")?;
    let Subject {
        repo,
        meta,
        task,
        approved:
            Approved {
                private,
                contract,
                slices,
                ..
            },
        config,
        commit,
    } = Subject::load(paths, slug, args.task_ref.as_deref(), "check")?;
    let task = task.as_str();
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
            owns_folder: !private,
        },
    )?;

    let folder = repo.proof_dir(task, slug);
    let checkout = Checkout::lock(paths, repo.key(), repo.root())?;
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

    let commands = commands_of(&contract, &proof.slices, &proof.config);
    let before: Vec<String> = covered(&contract, &proof.slices)
        .filter(|criterion| criterion.fails_before)
        .filter_map(|criterion| criterion.run.clone())
        .collect();

    let runner = Runner::new(&checkout, &folder, &proof.config);
    let save = |proof: &Proof| -> Result<()> {
        let _lock = repo.lock(paths)?;
        repo.save_proof(task, proof)
    };
    let mut results = std::mem::take(&mut proof.results);
    proof.setup = runner.run_pending(
        &proof.commit,
        &commands,
        ("setup", "run"),
        &mut results,
        |setup, results| {
            save(&Proof {
                setup: setup.cloned(),
                results: results.to_vec(),
                ..proof.clone()
            })
        },
    )?;
    proof.results = results;

    let pending: Vec<String> = before
        .into_iter()
        .filter(|run| {
            has_passed(&proof.results, run)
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
            &proof,
            &changes.test_files,
            changes.inline_tests,
            &changes.other_files,
            changes.runner.as_deref(),
        )?);
    }
    save(&proof)?;
    {
        let _lock = repo.lock(paths)?;
        review::collect(paths, &repo, task, slug, None)?;
    }
    repo.report(task, &proof, private)?
        .with_context(|| format!("the approval of '{task}' disappeared during the check"))
}

pub(crate) fn has_passed(results: &[CommandResult], run: &str) -> bool {
    results.iter().any(|r| r.run == run && r.passed)
}

pub(crate) struct Runner<'a> {
    checkout: &'a Checkout,
    folder: &'a Path,
    setup: Option<String>,
    keep: Vec<String>,
    limit: Duration,
}

impl<'a> Runner<'a> {
    /// `folder` is where the outputs go.
    pub(crate) fn new(checkout: &'a Checkout, folder: &'a Path, config: &ProjectConfig) -> Self {
        Self {
            checkout,
            folder,
            setup: config.setup.clone(),
            keep: config.keep.clone(),
            limit: Duration::from_secs(config.time_limit_minutes * 60),
        }
    }

    /// Runs on `commit` the `commands` that have not passed in `results`, and gives how the setup
    /// ended if it had to run. One that is there and did not pass has to pass twice in a row.
    /// `names` are the ones of the output files of the setup and of the commands. `save` is called
    /// after each command, so that being cut short does not hide a failure.
    pub(crate) fn run_pending(
        &self,
        commit: &str,
        commands: &[String],
        names: (&str, &str),
        results: &mut Vec<CommandResult>,
        save: impl Fn(Option<&CommandResult>, &[CommandResult]) -> Result<()>,
    ) -> Result<Option<CommandResult>> {
        let pending: Vec<&String> = commands
            .iter()
            .filter(|run| !has_passed(results, run))
            .collect();
        let mut setup = None;
        if !pending.is_empty() {
            self.checkout.place(commit, None, Some(&self.keep))?;
            setup = self.setup(names.0)?;
        }
        save(setup.as_ref(), results)?;
        if setup.as_ref().is_some_and(|setup| !setup.passed) {
            return Ok(setup);
        }
        for run in pending {
            let known = results.iter().position(|result| result.run == *run);
            let unsteady = known.is_some();
            let mut result = None;
            for pass in 0..if unsteady { 2 } else { 1 } {
                self.checkout.place(commit, None, None)?;
                let ended = self.run(run, names.1, pass > 0)?;
                let stop = !ended.passed;
                result = Some(CommandResult { unsteady, ..ended });
                if stop {
                    break;
                }
            }
            let result = result.context("a command was not run")?;
            match known {
                Some(at) => results[at] = result,
                None => results.push(result),
            }
            save(setup.as_ref(), results)?;
        }
        Ok(setup)
    }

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
    #[allow(clippy::too_many_arguments)]
    fn try_on_old_code(
        &self,
        commands: &[String],
        proof: &Proof,
        test_files: &[String],
        inline_tests: bool,
        other_files: &[String],
        runner: Option<&str>,
    ) -> Result<Vec<OldResult>> {
        let unknown = |run: &String, detail: &str, output: Option<PathBuf>| OldResult {
            run: run.clone(),
            outcome: OldOutcome::Unknown,
            detail: detail.to_string(),
            output,
        };
        let changed_runner = runner.map(|file| {
            format!("{file} changed too, so the command may fail there only because of what is missing in it")
        });
        let why = if test_files.is_empty() {
            "the change has no test in a file of its own"
        } else if let Some(why) = &changed_runner {
            why
        } else {
            ""
        };
        if !why.is_empty() {
            return Ok(commands.iter().map(|run| unknown(run, why, None)).collect());
        }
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
            let why = if inline_tests && !runs_only_cargo_test_files(run) {
                // Without them the command may fail there only because they are missing
                "some new tests are in files that also have code, so they cannot be put there apart"
                    .to_string()
            } else if let Some(file) = other_files.iter().find(|file| names_file(run, file)) {
                format!("it uses {file}, which changed and is not recognized as a test")
            } else if let Some(file) = other_files
                .iter()
                .find(|file| changes::is_script(file) && !names_test(run))
            {
                format!("{file} changed too, and it may be what runs the tests")
            } else if !runs_tests(run) {
                "it is not recognized as a command that runs tests".to_string()
            } else {
                String::new()
            };
            if !why.is_empty() {
                results.push(unknown(run, &why, None));
                continue;
            }
            self.checkout.place(&proof.base, tests, None)?;
            let ended = self.run(run, "old", false)?;
            let output = Some(ended.output);
            results.push(if ended.passed {
                OldResult {
                    run: run.clone(),
                    outcome: OldOutcome::Passes,
                    detail: "its test also passes on the old code, so it proves nothing"
                        .to_string(),
                    output,
                }
            } else if matches!(
                ended.detail.as_str(),
                "ended with code 126" | "ended with code 127"
            ) || !ended.detail.starts_with("ended")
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

/// The words of each simple command of `command`, without quotes. A look at it, not a shell.
fn words(command: &str) -> impl Iterator<Item = Vec<&str>> {
    command
        .split([';', '&', '|', '(', ')', '`', '\n'])
        .map(|simple| {
            simple
                .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '=' | '<' | '>'))
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|words| !words.is_empty())
}

/// Whether `command` names `file`: by its path, by the end of it (after a `cd`), or as a Python
/// module.
fn names_file(command: &str, file: &str) -> bool {
    let is_end = |end: &str| {
        file.strip_suffix(end)
            .is_some_and(|before| before.is_empty() || before.ends_with('/'))
    };
    words(command).any(|words| {
        words.iter().enumerate().any(|(at, word)| {
            let path = word.trim_start_matches("../").trim_start_matches("./");
            is_end(path)
                || at > 0 && words[at - 1] == "-m" && {
                    let module = word.replace('.', "/");
                    is_end(&format!("{module}.py")) || is_end(&format!("{module}/__main__.py"))
                }
        })
    })
}

/// Whether `command` uses a known program for tests or names a test. For anything else, failing
/// on the old code may only mean that something it needs is not there.
fn runs_tests(command: &str) -> bool {
    words(command).any(|words| {
        words.iter().enumerate().any(|(at, word)| {
            // As the first word, `test` is the one of the shell
            matches!(*word, "test" | "tests" | "--test") && at > 0
                || word.starts_with("test:")
                || matches!(
                    word.rsplit('/').next(),
                    Some(
                        "pytest"
                            | "unittest"
                            | "nextest"
                            | "jest"
                            | "vitest"
                            | "mocha"
                            | "playwright"
                            | "rspec"
                            | "phpunit"
                            | "ctest"
                    )
                )
        })
    }) || names_test(command)
}

/// Whether `command` is one `cargo test` that only runs files of `tests/`, chosen with `--test`.
/// It does not run the tests that are next to the code, so it does not miss them on the old code.
fn runs_only_cargo_test_files(command: &str) -> bool {
    let plain = |c: char| c.is_alphanumeric() || " -_.,:=/".contains(c);
    let mut words = command.split_whitespace();
    if !command.chars().all(plain) || (words.next(), words.next()) != (Some("cargo"), Some("test"))
    {
        return false;
    }
    let options: Vec<&str> = words
        .take_while(|word| *word != "--")
        .map(|word| word.split('=').next().unwrap_or(word))
        .collect();
    options.contains(&"--test")
        && !options.iter().any(|option| {
            matches!(
                *option,
                "--lib" | "--bin" | "--bins" | "--doc" | "--tests" | "--all-targets"
            ) || option.starts_with("--bench")
                || option.starts_with("--example")
        })
}

fn names_test(command: &str) -> bool {
    words(command)
        .flatten()
        .any(|word| word.contains(['/', '.']) && changes::is_test_path(word))
}

/// A copy of the repository for one check at a time. It is a clone and not a worktree, so a
/// command run in it cannot move the branches of the user. The clone reads the objects of the
/// user's repository from where they are: hard links to them, as `git clone` makes, would let a
/// `chmod -R` in here reach them.
pub(crate) struct Checkout {
    dir: PathBuf,
    /// The repository of the user.
    root: PathBuf,
    /// The commits whose files are in `dir`, one in each line.
    placed: PathBuf,
    _lock: File,
}

impl Checkout {
    pub(crate) fn lock(paths: &Paths, key: &str, root: &Path) -> Result<Self> {
        let folder = paths.checks_dir().join(key);
        fs::create_dir_all(&paths.data_dir)
            .with_context(|| format!("failed to create {}", paths.data_dir.display()))?;
        ensure_private_dir(&paths.checks_dir())?;
        ensure_private_dir(&folder)?;
        let lock = guard::try_lock_file(&folder.join(".lock"))?.with_context(|| {
            format!("another check of {key} is running: try again when it ends")
        })?;
        let dir = folder.join("checkout");
        ensure_private_dir(&dir)?;
        Ok(Self {
            dir,
            root: root.to_path_buf(),
            placed: folder.join("placed"),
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

    /// Whether `commit` can still be read.
    fn has(&self, commit: &str) -> bool {
        self.git_here(&["cat-file", "-e", &format!("{commit}^{{commit}}")])
            .is_ok()
    }

    /// The folders of the submodules of the commit that is placed.
    fn submodules(&self) -> Result<Vec<PathBuf>> {
        let index = git_stdout(&self.dir, &["ls-files", "--stage", "-z"])?;
        Ok(index
            .split(|&b| b == 0)
            .filter(|entry| entry.starts_with(b"160000 "))
            .filter_map(|entry| entry.splitn(2, |&b| b == b'\t').nth(1))
            .map(|path| self.dir.join(OsStr::from_bytes(path)))
            .collect())
    }

    /// Makes a new `.git`: the marks, tags and settings that a command left in the last one could
    /// change what the next one sees.
    /// With `keep_modules`, the submodules that the setup brought stay usable.
    fn renew_git_dir(&self, keep_modules: bool) -> Result<()> {
        let part = self.dir.with_extension("part");
        let git_dir = self.dir.join(".git");
        let modules = self.dir.with_extension("modules");
        remove_any(&part)?;
        remove_any(&modules)?;
        if keep_modules && git_dir.join("modules").is_dir() {
            fs::rename(git_dir.join("modules"), &modules)
                .with_context(|| format!("failed to move the modules of {}", git_dir.display()))?;
        }
        remove_any(&git_dir)?;
        self.git(&[
            OsStr::new("clone"),
            OsStr::new("--quiet"),
            OsStr::new("--shared"),
            OsStr::new("--no-checkout"),
            OsStr::new("--template="),
            OsStr::new("--origin=user"),
            self.root.as_os_str(),
            part.as_os_str(),
        ])?;
        fs::rename(part.join(".git"), &git_dir)
            .with_context(|| format!("failed to create {}", git_dir.display()))?;
        if modules.is_dir() {
            fs::rename(&modules, git_dir.join("modules"))
                .with_context(|| format!("failed to create {}/modules", git_dir.display()))?;
        }
        fs::remove_dir(&part).with_context(|| format!("failed to delete {}", part.display()))?;
        self.git_here(&["remote", "remove", "user"])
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
        self.renew_git_dir(clean.is_none())?;
        let before = fs::read_to_string(&self.placed).unwrap_or_default();
        let mut now = vec![commit];
        now.extend(on_top.map(|(from, _)| from));
        let write =
            |commits: &[&str]| write_file_atomic_0600(&self.placed, commits.join("\n").as_bytes());
        // Both, in case this is cut short
        write(
            &before
                .lines()
                .chain(now.iter().copied())
                .collect::<Vec<_>>(),
        )?;

        // A tracked file that is not in `commit` has to go, also from a folder that is kept. Git
        // only removes what is in its index, so the index starts with what was placed before
        let mut all_known = true;
        for old in before.lines().chain([commit]) {
            if !self.has(old) {
                all_known = false;
                continue;
            }
            self.git_here(&["read-tree", old])?;
            // A file with the same content keeps its date, so it is not built again
            let _ = self.git_here(&["update-index", "-q", "--refresh"]);
            self.git_here(&["reset", "--quiet", "--hard", commit])?;
        }
        self.git_here(&["checkout", "--quiet", "--detach", commit])?;
        if clean.is_some() {
            // `git clean` does not look inside them
            for folder in self.submodules()? {
                remove_any(&folder)?;
                fs::create_dir_all(&folder)
                    .with_context(|| format!("failed to create {}", folder.display()))?;
            }
        }
        if let Some(keep) = clean {
            let mut args = vec!["clean", "-ffdxq"];
            // Something of an unknown commit may be in the folders to keep
            for pattern in keep.iter().filter(|_| all_known) {
                args.extend(["-e", pattern]);
            }
            self.git_here(&args)?;
        }
        if let Some((from, files)) = on_top {
            let mut args = vec!["--literal-pathspecs", "checkout", "--quiet", from, "--"];
            args.extend(files.iter().map(String::as_str));
            self.git_here(&args)?;
        }
        write(&now)
    }
}

/// Deletes a file, a link or a whole folder, if it is there.
fn remove_any(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
    .with_context(|| format!("failed to delete {}", path.display()))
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

/// Every process of a command has it, with a different value for each command.
const MARK: &str = "VESAPA_GALAXY_CHECK";

/// Waits until its input closes, and then ends the process group it was told and every process
/// with the mark `$1`: `timeout` and `setsid` leave the group. It is a program apart, so that it
/// also works if this one is killed. Where there is no `/proc`, only the group ends.
const WATCHER: &str = r#"read -r group
cat >/dev/null
while :; do
    kill -KILL "-$group"
    marked=$(grep -lzxF -e "$1" /proc/[0-9]*/environ) || true
    [ -n "$marked" ] || break
    for file in $marked; do
        pid=${file#/proc/}
        kill -KILL "${pid%/environ}"
    done
    sleep 0.05
done"#;

fn run_command(dir: &Path, command: &str, limit: Duration, output: &File) -> Result<Ended> {
    let clone = || output.try_clone().context("failed to share an output file");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    let mark = format!("{}-{nanos}", std::process::id());
    let mut watcher = Command::new("sh")
        .args(["-c", WATCHER, "sh", &format!("{MARK}={mark}")])
        // It must outlive a check that runs this one inside
        .env_remove(MARK)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .context("failed to run sh")?;
    let mut leash = watcher.stdin.take().context("a watcher has no input")?;

    let mut shell = Command::new("sh");
    forget_caller(&mut shell);
    let start = Instant::now();
    let ended = (|| {
        let mut child = shell
            .args(["-c", command])
            .env(MARK, &mark)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(clone()?)
            .stderr(clone()?)
            .process_group(0)
            .spawn()
            .context("failed to run sh")?;
        writeln!(leash, "{}", child.id()).context("failed to talk to the watcher")?;
        let failed = || format!("failed to wait for `{command}`");
        loop {
            if let Some(status) = child.try_wait().with_context(failed)? {
                return Ok((status.code(), false));
            }
            if start.elapsed() >= limit {
                child.kill().with_context(failed)?;
                child.wait().with_context(failed)?;
                return Ok((None, true));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    })();
    let seconds = start.elapsed().as_secs();
    // The next command starts when nothing of this one is left
    drop(leash);
    watcher.wait().context("failed to wait for the watcher")?;
    ended.map(|(code, timed_out)| Ended {
        code,
        timed_out,
        seconds,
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
    fn test_only_cargo_with_named_test_files_leaves_out_the_tests_next_to_the_code() {
        for command in [
            "cargo test --test map",
            "cargo test --locked --test=map --test spawn test_one -- --exact",
        ] {
            assert!(runs_only_cargo_test_files(command), "{command}");
        }
        for command in [
            "cargo test",
            "cargo test test_one",
            "cargo test -- --test map",
            "cargo test --lib --test map",
            "cargo test --test map --bin=atlas",
            "cargo test --tests --test map",
            "cargo test --test map && cargo test --lib",
            "cargo test --test map\ncargo test",
            "cargo build --test map",
            "python3 -m unittest --test map",
        ] {
            assert!(!runs_only_cargo_test_files(command), "{command}");
        }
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
        std::thread::scope(|scope| {
            for (command, limit, timed_out) in [
                ("sleep 60 & echo $!", 20_000, false),
                ("setsid sleep 60 & echo $!; sleep 0.3", 20_000, false),
                ("sleep 60 & echo $!; wait", 500, true),
                (
                    "timeout 50 sh -c 'echo $$; exec sleep 60'; echo end",
                    500,
                    true,
                ),
                (
                    "trap '' TERM; echo $$; kill 0; sleep 60; sleep 60",
                    500,
                    true,
                ),
            ] {
                scope.spawn(move || {
                    let (ended, output) = run(command, Duration::from_millis(limit));
                    assert_eq!(ended.timed_out, timed_out, "{command}");
                    assert!(ended.seconds < 20, "{command}");
                    assert!(!is_alive(output.trim()), "{command}: {output}");
                });
            }
        });
    }

    #[test]
    fn test_files_named_by_a_command() {
        for (command, file) in [
            ("python3 verify/session.py", "verify/session.py"),
            ("cd verify && python3 ./session.py", "verify/session.py"),
            ("python3 -m verify.session", "verify/session.py"),
            ("python3 -m session_check", "session_check.py"),
        ] {
            assert!(names_file(command, file), "{command}");
        }
        assert!(!names_file("cargo test session", "src/session.rs"));
        assert!(!names_file("sh a.sh", "extra.sh"));
    }

    #[test]
    fn test_commands_that_run_tests() {
        for command in [
            "cargo test session",
            "npm run test:unit",
            "cd web && npx vitest run",
            "node --test web/a.test.mjs",
            "sh ./tests/session.sh",
            "python3 -m unittest calc",
        ] {
            assert!(runs_tests(command), "{command}");
        }
        for command in ["test -f a", "true; test -f a", "npm run verify", "sh go.sh"] {
            assert!(!runs_tests(command), "{command}");
        }
    }
}
