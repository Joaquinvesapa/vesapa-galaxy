//! `land`: the only way a run reaches the branch of the main checkout with proof. The merge is made
//! without touching any branch or file of the user, the checks run on it, and only then the branch
//! moves to that exact commit. It never pushes.

use crate::check::{Checkout, Runner, Subject, commands_of, has_passed};
use crate::paths::{Paths, validate_slug};
use crate::proof::{
    self, CommandResult, ProjectConfig, ProofItem, ProofReport, ProofState, format_items, short,
};
use crate::review;
use crate::spawn::{ensure_private_dir, utc_now_rfc3339, write_file_atomic_0600};
use crate::tasks::{Landing, TaskRepo, refuse_runs};
use crate::worktree::{git_stdout, quote, resolve_commit, rev_parse_path};
use anyhow::{Context, Result, bail};
use clap::Args;
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Args)]
pub struct LandArgs {
    /// Name of the run (slug)
    pub slug: String,
    /// The task it works on, for a run that was started without one
    #[arg(long)]
    pub task_ref: Option<String>,
    /// Output structured JSON
    #[arg(long)]
    pub json: bool,
    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,
}

#[derive(Debug, Serialize)]
pub struct LandReport {
    pub landed: bool,
    pub task: String,
    pub run: String,
    /// Of the main checkout.
    pub branch: String,
    /// The one that was proven.
    pub commit: String,
    /// Where the branch was.
    pub onto: String,
    pub merge: String,
    /// How the checks ended on the merge.
    pub items: Vec<ProofItem>,
    pub notes: Vec<String>,
    /// The commit of the log, after the merge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_commit: Option<String>,
}

/// `tasks/<repo>/<task>/<run>/landing.json`: the last merge that was tried.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Attempt {
    commit: String,
    onto: String,
    merge: String,
    config: ProjectConfig,
    results: Vec<CommandResult>,
}

pub fn land_run(paths: &Paths, args: &LandArgs) -> Result<LandReport> {
    let slug = &args.slug;
    validate_slug(slug)?;
    refuse_runs(&args.hc_bin, "land a run")?;
    let load = || Subject::load(paths, slug, args.task_ref.as_deref(), "land");
    let subject = load()?;
    let Subject { repo, task, .. } = &subject;
    let root = repo.root();
    repo.check_can_commit()?;
    refuse_half_done(root)?;
    let branch = current_branch(root)?;
    let onto = resolve_commit(root, "HEAD")?;
    if repo.is_in_head(&subject.commit) {
        return finish_landed(paths, &subject, branch, onto);
    }

    let checkout = Checkout::lock(paths, repo.key(), root)?;
    let proof = {
        let _lock = repo.lock(paths)?;
        proven(paths, &subject)?
    };
    let folder = repo.proof_dir(task, slug);
    let file = folder.join("landing.json");
    let mut attempt = prepare(&subject, &onto, read_attempt(&file)?)?;
    let commands = commands_of(
        &subject.approved.contract,
        &subject.approved.slices,
        &subject.config,
    );

    ensure_private_dir(&folder)?;
    let mut results = std::mem::take(&mut attempt.results);
    let setup = Runner::new(&checkout, &folder, &subject.config).run_pending(
        &attempt.merge,
        &commands,
        ("land-setup", "land"),
        &mut results,
        |_, results| {
            let attempt = Attempt {
                results: results.to_vec(),
                ..attempt.clone()
            };
            write_file_atomic_0600(&file, &serde_json::to_vec_pretty(&attempt)?)
        },
    )?;
    let passed = setup.as_ref().is_none_or(|setup| setup.passed)
        && commands.iter().all(|run| has_passed(&results, run));
    let mut report = LandReport {
        landed: false,
        task: task.clone(),
        run: slug.clone(),
        branch,
        commit: subject.commit.clone(),
        onto,
        merge: attempt.merge,
        items: proof::merge_items(
            &subject.approved.contract,
            &subject.approved.slices,
            &subject.config,
            setup.as_ref(),
            &results,
        ),
        notes: proof.notes,
        log_commit: None,
    };
    if !passed {
        return Ok(report);
    }

    // Anything may have changed while the checks ran
    let _lock = repo.lock(paths)?;
    let now = load()?;
    let changed =
        if current_branch(root)? != report.branch || resolve_commit(root, "HEAD")? != report.onto {
            Some(format!("{} or its branch moved", root.display()))
        } else if now.commit != subject.commit {
            Some(format!("{} has other commits", subject.meta.branch))
        } else if now.config != subject.config
            || now.approved.contract != subject.approved.contract
            || now.approved.slices != subject.approved.slices
        {
            Some("the criteria or galaxy/config.toml changed".to_string())
        } else {
            None
        };
    if let Some(what) = changed {
        bail!("nothing was merged: {what} while the checks ran. Run `land` again");
    }
    refuse_half_done(root)?;
    proven(paths, &now)?;

    let landing = Landing {
        task: task.clone(),
        run: slug.clone(),
        commit: report.commit.clone(),
        merge: report.merge.clone(),
        branch: report.branch.clone(),
        landed_at: utc_now_rfc3339(),
    };
    // Before moving, so that being cut short does not leave a merge that looks unproven
    repo.add_landing(&landing)?;
    let said = move_branch(
        root,
        &report.branch,
        &report.merge,
        &folder.join("land-git.log"),
    )?;
    if !said.is_empty() {
        report.notes.push(format!("Git or a hook said: {said}"));
    }
    report.landed = true;
    record(repo, &landing, &mut report);
    Ok(report)
}

/// For a run that is already merged: completes a landing that could not write its log.
fn finish_landed(
    paths: &Paths,
    subject: &Subject,
    branch: String,
    onto: String,
) -> Result<LandReport> {
    let Subject { repo, task, .. } = subject;
    let run = &subject.meta.slug;
    let _lock = repo.lock(paths)?;
    let landing = repo.landings()?.into_iter().rev().find(|landing| {
        landing.task == *task
            && landing.run == *run
            && landing.commit == subject.commit
            && repo.is_in_head(&landing.merge)
    });
    let Some(landing) = landing else {
        bail!(
            "nothing to land: {} has no commits that are not already in {branch}",
            subject.meta.branch
        );
    };
    let mut report = LandReport {
        landed: true,
        task: task.clone(),
        run: run.clone(),
        branch,
        commit: landing.commit.clone(),
        onto,
        merge: landing.merge.clone(),
        items: Vec::new(),
        notes: vec!["it had already landed".to_string()],
        log_commit: None,
    };
    record(repo, &landing, &mut report);
    Ok(report)
}

/// The merge is done, so a problem with the log is only a note.
fn record(repo: &TaskRepo, landing: &Landing, report: &mut LandReport) {
    match repo.log_landing(landing) {
        Ok(commit) => report.log_commit = commit,
        Err(err) => report.notes.push(format!(
            "it was merged, but its log could not be updated: {err:#}. Run `land` again to write it"
        )),
    }
}

/// The report of the last check, only if it proves the commit where the branch is now. The lock of
/// the logs must be held.
fn proven(paths: &Paths, subject: &Subject) -> Result<ProofReport> {
    let Subject { repo, task, .. } = subject;
    let run = &subject.meta.slug;
    let saved = repo.proof(task, run)?.with_context(|| {
        format!("refusing to land '{run}': it has no check for '{task}'. Run `vesapa-galaxy check {run}` first")
    })?;
    review::collect(paths, repo, task, run, None)?;
    let report = repo
        .report(task, &saved, subject.approved.private)?
        .with_context(|| format!("'{task}' has no approval"))?;
    if saved.commit != subject.commit || saved.slices != subject.approved.slices {
        bail!(
            "refusing to land '{run}': its check is of another commit or of other slices. Run `vesapa-galaxy check {run}` again"
        );
    }
    if report.state != ProofState::Proven {
        bail!(
            "refusing to land '{run}': it is not proven\n\n{}",
            proof::format_proof(&report)
        );
    }
    Ok(report)
}

fn current_branch(root: &Path) -> Result<String> {
    let out = git_stdout(root, &["symbolic-ref", "--quiet", "HEAD"])
        .with_context(|| format!("{} is not on a branch", root.display()))?;
    let full = String::from_utf8_lossy(&out).trim().to_string();
    Ok(full
        .strip_prefix("refs/heads/")
        .unwrap_or(&full)
        .to_string())
}

/// A merge or something like it that the user left half done in the main checkout.
fn refuse_half_done(root: &Path) -> Result<()> {
    let git_dir = rev_parse_path(root, "--git-dir")?;
    for name in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"] {
        if git_dir.join(name).exists() {
            bail!(
                "refusing to land: {} has something half done ({name}); finish it first",
                root.display()
            );
        }
    }
    Ok(())
}

fn read_attempt(file: &Path) -> Result<Option<Attempt>> {
    match fs::read(file) {
        Ok(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .with_context(|| format!("failed to parse {}", file.display())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("failed to read {}", file.display())),
    }
}

/// The merge to try, with what is still true of the last one.
fn prepare(subject: &Subject, onto: &str, last: Option<Attempt>) -> Result<Attempt> {
    let root = subject.repo.root();
    let config = &subject.config;
    let mut last = last.filter(|last| last.commit == subject.commit);
    if let Some(last) = &mut last {
        let is_same = last.onto == onto
            && last.config.setup == config.setup
            && last.config.keep == config.keep
            && resolve_commit(root, &last.merge).is_ok();
        if !is_same {
            // A command that failed on this work still has to pass twice, wherever it goes now
            last.results.retain(|result| !result.passed);
            last.merge.clear();
        }
    }
    let (merge, results) = last.map_or_else(Default::default, |last| (last.merge, last.results));
    Ok(Attempt {
        commit: subject.commit.clone(),
        onto: onto.to_string(),
        merge: if merge.is_empty() {
            merge_apart(subject, onto)?
        } else {
            merge
        },
        config: config.clone(),
        results,
    })
}

/// Makes the merge as a commit that is in no branch: it touches no file of the user.
fn merge_apart(subject: &Subject, onto: &str) -> Result<String> {
    let root = subject.repo.root();
    let branch = &subject.meta.branch;
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["merge-tree", "--write-tree", "--name-only", "--no-messages"])
        .args(["-z", onto, &subject.commit])
        .output()
        .context("failed to run `git merge-tree`")?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut parts = text.split('\0').filter(|part| !part.is_empty());
    let tree = parts.next().unwrap_or_default().trim().to_string();
    match output.status.code() {
        Some(0) if !tree.is_empty() => {}
        Some(1) if !tree.is_empty() => {
            let files: Vec<&str> = parts.collect();
            bail!(
                "nothing was merged: {branch} conflicts with the main checkout in {}. Its worker has to merge that branch into its own, solve it and commit; then run `check` again",
                files.join(", ")
            );
        }
        _ => bail!(
            "`git merge-tree` failed (it needs Git 2.38 or newer): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }

    let slices: Vec<&str> = subject
        .approved
        .slices
        .iter()
        .map(|slice| slice.id.as_str())
        .collect();
    let message = format!(
        "Merge branch '{branch}'\n\nTask {}, {}. Proven by vesapa-galaxy at {}.\n",
        subject.task,
        slices.join(" "),
        short(&subject.commit)
    );
    let mut args = vec!["commit-tree", "-p", onto, "-p", &subject.commit];
    // Unlike `git commit`, it does not look at this setting
    let signs = git_stdout(root, &["config", "--type=bool", "--get", "commit.gpgSign"])
        .is_ok_and(|out| out.trim_ascii() == b"true");
    if signs {
        args.push("-S");
    }
    args.extend(["-m", &message, &tree]);
    let out = git_stdout(root, &args).context("the merge could not be written")?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// The files that differ between two commits, each with whether `from` has it, and a mark that
/// changes if somebody writes it.
type Marks = Vec<(PathBuf, bool, Option<(u64, u64, i64, i64)>)>;

fn mark_files(root: &Path, from: &str, to: &str) -> Result<Marks> {
    let args = ["diff-tree", "-r", "-z", "--no-renames", "--name-status"];
    let out = git_stdout(root, &[&args[..], &[from, to]].concat())?;
    let mut parts = out.split(|byte| *byte == 0);
    let mut marks = Vec::new();
    while let (Some(status), Some(name)) = (parts.next(), parts.next()) {
        let path = PathBuf::from(OsStr::from_bytes(name));
        let mark = fs::symlink_metadata(root.join(&path))
            .ok()
            .map(|meta| (meta.ino(), meta.len(), meta.mtime(), meta.mtime_nsec()));
        marks.push((path, status != b"A", mark));
    }
    Ok(marks)
}

/// How to undo what Git wrote before it stopped, or nothing if it wrote nothing. It is not undone
/// here: nobody can tell for sure that the user did not write in those files meanwhile.
fn describe_leftovers(root: &Path, before: &Marks, after: &Marks) -> Option<String> {
    let changed: Vec<_> = before
        .iter()
        .zip(after)
        .filter(|(before, after)| before.2 != after.2)
        .map(|(_, after)| after)
        .collect();
    let names = |had: bool| -> String {
        changed
            .iter()
            .filter(|(_, was_there, _)| *was_there == had)
            .map(|(path, ..)| format!(" {}", quote(path)))
            .collect()
    };
    let (old, new) = (names(true), names(false));
    let mut commands = vec![format!("cd {}", quote(root))];
    if !old.is_empty() {
        commands.push(format!("git --literal-pathspecs checkout HEAD --{old}"));
    }
    if !new.is_empty() {
        commands.push(format!(
            "git --literal-pathspecs rm -q --cached --ignore-unmatch --{new}"
        ));
        commands.push(format!("rm -f --{new}"));
    }
    (!changed.is_empty()).then(|| commands.join(" && "))
}

/// Moves the branch of the main checkout to `merge`, and gives what Git and the hooks said. Git
/// refuses, before touching anything, if a file that is not committed is in the way, also an
/// ignored one.
fn move_branch(root: &Path, branch: &str, merge: &str, said: &Path) -> Result<String> {
    const NOTHING: &str = "VESAPA_GALAXY_NOTHING";
    let before = resolve_commit(root, "HEAD")?;
    let marks = mark_files(root, &before, merge)?;
    // A file and not a pipe: if this program dies, Git would die too when it writes to it
    write_file_atomic_0600(said, b"")?;
    let open = || {
        OpenOptions::new()
            .append(true)
            .open(said)
            .with_context(|| format!("failed to open {}", said.display()))
    };
    let mut git = Command::new("git");
    git.arg("-C")
        .arg(root)
        // Some strategies of the user, such as `ours`, would make another merge in spite of
        // `--ff-only`, and with other content
        .env(NOTHING, "")
        .args(["-c", "pull.twohead=ort"])
        .arg(format!(
            "--config-env=branch.{branch}.mergeOptions={NOTHING}"
        ))
        .args([
            "merge",
            "--ff-only",
            "--no-squash",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--quiet",
            merge,
        ])
        .stdin(Stdio::null())
        .stdout(open()?)
        .stderr(open()?);
    // Ctrl+C ends this program, and not Git while it writes the files. Only another group is not
    // enough: a filter or a hook that reads the terminal would be stopped there for ever, and
    // without a terminal it fails
    // SAFETY: between fork and exec it only makes one call, which is async-signal-safe
    unsafe {
        git.pre_exec(|| match sys::setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    git.status().context("failed to run `git merge`")?;
    let said = fs::read(said).with_context(|| format!("failed to read {}", said.display()))?;
    let said = String::from_utf8_lossy(&said).trim().to_string();
    // A hook of the user may have added commits after it, but not another merge on top of the old
    // place of the branch
    let not_before = format!("^{before}");
    let steps = git_stdout(root, &["rev-list", "--first-parent", "HEAD", &not_before])?;
    if String::from_utf8_lossy(&steps).lines().any(|c| c == merge) {
        return Ok(said);
    }
    let now = resolve_commit(root, "HEAD")?;
    if now != before {
        bail!(
            "{} moved to {}, which is not the merge that was checked ({}): look at it before going on. {said}",
            root.display(),
            short(&now),
            short(merge)
        );
    }
    let after = mark_files(root, &before, merge)?;
    if let Some(undo) = describe_leftovers(root, &marks, &after) {
        bail!(
            "nothing was merged: {} is still at {}, but Git had already written some files when it stopped: {said}\nSolve that, and undo those files with:\n  {undo}\nThen run `land` again: it does not repeat the checks",
            root.display(),
            short(&now)
        );
    }
    bail!(
        "nothing was merged: Git refused to update {}, which is still at {}: {said}\nThe checks are saved: once that is solved, `land` does not repeat them",
        root.display(),
        short(&now)
    );
}

mod sys {
    unsafe extern "C" {
        pub fn setsid() -> i32;
    }
}

pub fn format_landing(report: &LandReport) -> String {
    let mut out = String::new();
    let state = if report.landed {
        "landed"
    } else {
        "not landed"
    };
    let _ = writeln!(
        out,
        "{}: {state}  (task {}, commit {}, in {})",
        report.run,
        report.task,
        short(&report.commit),
        report.branch
    );
    out.push_str(&format_items(&report.items));
    for note in &report.notes {
        let _ = writeln!(out, "  note: {note}");
    }
    if report.landed {
        let _ = writeln!(
            out,
            "  {} has it as {}. It was not pushed: that needs the user's approval",
            report.branch,
            short(&report.merge)
        );
    } else {
        let _ = writeln!(
            out,
            "  the checks fail on the result of the merge, so {} is still at {}",
            report.branch,
            short(&report.onto)
        );
    }
    out
}
