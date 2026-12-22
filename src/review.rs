//! What a run gets from the log of its task: its instructions, and those of the verifier that
//! judges it. The verdict of a verifier counts only if the code is as it was when it started, so
//! it cannot approve something that it fixed itself.

use crate::guard;
use crate::paths::Paths;
use crate::proof::{ItemStatus, ProjectConfig, ProofState, covered, short};
use crate::spawn::{RunMeta, SpawnArgs};
use crate::tasks::{Contract, Criterion, CriterionKind, Slice, TaskRepo, fnv1a, split_log};
use crate::worktree::{self, resolve_commit};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const VERDICT_FILE: &str = "verdict.json";

/// How many times a run gets its work back from a verifier before the user has to decide.
pub(crate) const MAX_RETURNS: usize = 2;

pub(crate) fn verdict_file(run_dir: &Path) -> PathBuf {
    run_dir.join(VERDICT_FILE)
}

// ---------------------------------------------------------------------------------------------
// The verdict

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Mark {
    Pass,
    Fail,
    NotChecked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Answer {
    pub id: String,
    pub result: Mark,
    pub evidence: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Severity {
    Security,
    DataLoss,
    Other,
}

impl Severity {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Security => "security",
            Self::DataLoss => "data loss",
            Self::Other => "other",
        }
    }
}

/// Something outside the criteria.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Remark {
    pub severity: Severity,
    pub text: String,
}

/// `verdict.json`, written by the verifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Verdict {
    pub commit: String,
    pub criteria: Vec<Answer>,
    #[serde(default)]
    pub findings: Vec<Remark>,
}

impl Verdict {
    fn parse(raw: &[u8], commit: &str, asked: &[Criterion]) -> Result<Self> {
        let verdict: Self = serde_json::from_slice(raw).context("it is not in the format asked")?;
        if verdict.commit != commit {
            bail!("it is about the commit '{}', not {commit}", verdict.commit);
        }
        let mut seen = HashSet::new();
        for answer in &verdict.criteria {
            let id = &answer.id;
            if !asked.iter().any(|criterion| criterion.id == *id) {
                bail!("it answers '{id}', which was not asked");
            }
            if !seen.insert(id) {
                bail!("it answers '{id}' twice");
            }
            if answer.evidence.trim().is_empty() {
                bail!("'{id}' has no evidence");
            }
        }
        if let Some(missing) = asked.iter().find(|criterion| !seen.contains(&criterion.id)) {
            bail!("it does not answer '{}'", missing.id);
        }
        if verdict.findings.iter().any(|f| f.text.trim().is_empty()) {
            bail!("a finding has no text");
        }
        Ok(verdict)
    }

    fn fails(&self) -> bool {
        self.criteria
            .iter()
            .any(|answer| answer.result == Mark::Fail)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Outcome {
    Given(Verdict),
    /// Something changed, so what it approved does not count. What it refused does.
    Void {
        changes: Vec<String>,
        /// The whole verdict if it was read before the change. If not, only its findings: the
        /// criteria may have been judged on the changed code.
        said: Option<Verdict>,
    },
    /// It ended without a verdict that can be used, and why.
    Missing(String),
}

/// A verifier of a run, from its start. `tasks/<repo>/<task>/<run>/reviews.json` has them all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Review {
    pub verifier: String,
    /// `created_at` of the run of the verifier: its name can be used again.
    pub started_at: String,
    pub commit: String,
    pub criteria: Vec<Criterion>,
    before: Snapshot,
    pub outcome: Option<Outcome>,
    /// Its place among the verdicts, by when they were read. The numbers of the findings follow
    /// it: by the start, a late answer would give the number of one to another.
    #[serde(default)]
    pub read_order: Option<usize>,
}

impl Review {
    pub(crate) fn verdict(&self) -> Option<&Verdict> {
        match &self.outcome {
            Some(Outcome::Given(verdict)) => Some(verdict),
            Some(Outcome::Void { said, .. }) => said.as_ref(),
            _ => None,
        }
    }

    /// What it says of `criterion`, if it was asked exactly that.
    fn answer(&self, criterion: &Criterion) -> Option<&Answer> {
        let verdict = self.verdict()?;
        self.criteria
            .iter()
            .any(|asked| asked == criterion)
            .then(|| verdict.criteria.iter().find(|a| a.id == criterion.id))?
            .filter(|a| a.result == Mark::Fail || matches!(self.outcome, Some(Outcome::Given(_))))
    }
}

/// What the verifiers say of `criterion` on `commit`. One that fails it is not outvoted by
/// another: that would be asking until somebody says yes.
pub(crate) fn opinion<'a>(
    reviews: &'a [Review],
    commit: &str,
    criterion: &Criterion,
) -> Option<(&'a Review, &'a Answer)> {
    let answers = || {
        reviews
            .iter()
            .filter(|review| review.commit == commit)
            .filter_map(|review| Some((review, review.answer(criterion)?)))
    };
    [Mark::Fail, Mark::Pass, Mark::NotChecked]
        .into_iter()
        .find_map(|mark| answers().rfind(|(_, a)| a.result == mark))
}

/// How many commits of the run a verifier has failed.
pub(crate) fn failed_rounds(reviews: &[Review]) -> usize {
    reviews
        .iter()
        .filter(|review| review.verdict().is_some_and(Verdict::fails))
        .map(|review| review.commit.as_str())
        .collect::<HashSet<_>>()
        .len()
}

/// The user judges `human` criteria; a verifier, the rest.
pub(crate) fn for_verifier<'a>(
    contract: &'a Contract,
    slices: &'a [Slice],
) -> impl Iterator<Item = &'a Criterion> {
    covered(contract, slices).filter(|criterion| criterion.kind != CriterionKind::Human)
}

// ---------------------------------------------------------------------------------------------
// Before and after

/// A worktree: where it is, and its files that are not as in its commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Folder {
    path: PathBuf,
    head: String,
    files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Snapshot {
    /// The worktree of the verifier.
    own: Folder,
    /// The one of the run it judges, if it was open.
    target: Option<Folder>,
    /// The branches of both, with their commits.
    branches: BTreeMap<String, String>,
}

impl Snapshot {
    /// `scratch` is a private folder.
    pub(crate) fn take(
        scratch: &Path,
        worktree: &Path,
        branch: &str,
        target: &RunMeta,
    ) -> Result<Self> {
        let branches = [branch, &target.branch]
            .into_iter()
            .map(|name| Ok((name.to_string(), branch_commit(worktree, name)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            own: look(scratch, worktree)?,
            target: if worktree::has_own_git_dir(&target.worktree) {
                Some(look(scratch, &target.worktree)?)
            } else {
                None
            },
            branches,
        })
    }

    /// What is not as it was. With `only_own`, only in what belongs to the verifier: after a
    /// verdict, the run it judged goes on working, and the verifier may be cleaned up by hand.
    fn changes(&self, scratch: &Path, meta: &RunMeta, only_own: bool) -> Result<Vec<String>> {
        let mut changes = Vec::new();
        if worktree::has_own_git_dir(&self.own.path) {
            let now = look(scratch, &self.own.path)?;
            self.own.compare(&now, "its worktree", &mut changes);
        } else if !only_own {
            changes.push("its worktree is gone".to_string());
        }
        if let Some(target) = self.target.as_ref().filter(|_| !only_own)
            // `close` removes it, and nothing can be lost there
            && worktree::has_own_git_dir(&target.path)
        {
            let now = look(scratch, &target.path)?;
            target.compare(&now, "the worktree of the run", &mut changes);
        }
        for (name, commit) in &self.branches {
            if only_own && *name != meta.branch {
                continue;
            }
            match branch_commit(&meta.repo_root, name) {
                Ok(now) if now == *commit => {}
                Ok(now) => changes.push(format!("the branch {name} moved to {}", short(&now))),
                Err(_) if only_own => {}
                Err(_) => changes.push(format!("the branch {name} is gone")),
            }
        }
        Ok(changes)
    }
}

impl Folder {
    fn compare(&self, now: &Self, name: &str, changes: &mut Vec<String>) {
        if self.head != now.head {
            changes.push(format!("{name} is on {}, not on {}", now.head, self.head));
        }
        let names: std::collections::BTreeSet<&String> =
            self.files.keys().chain(now.files.keys()).collect();
        let changed: Vec<&str> = names
            .into_iter()
            .filter(|file| self.files.get(*file) != now.files.get(*file))
            .map(String::as_str)
            .collect();
        if !changed.is_empty() {
            let more = match changed.len() {
                0..=5 => String::new(),
                all => format!(" and {} more", all - 5),
            };
            let shown = changed[..changed.len().min(5)].join(", ");
            changes.push(format!("{name} has changes in {shown}{more}"));
        }
    }
}

fn branch_commit(repo: &Path, name: &str) -> Result<String> {
    resolve_commit(repo, &format!("refs/heads/{name}"))
}

/// Compares the files of `worktree` with its commit through an index of its own: marks such as
/// `assume-unchanged`, or something staged, would hide a change in the one it has.
fn look(scratch: &Path, worktree: &Path) -> Result<Folder> {
    // Git takes a relative path from the worktree
    let index = std::path::absolute(scratch)
        .with_context(|| format!("failed to find {}", scratch.display()))?
        .join(format!(".index.{}", std::process::id()));
    let git = |args: &[&str]| -> Result<Vec<u8>> {
        let output = Command::new("git")
            .arg("-C")
            .arg(worktree)
            .args(args)
            .env("GIT_INDEX_FILE", &index)
            .output()
            .with_context(|| format!("failed to run `git {}`", args.join(" ")))?;
        if !output.status.success() {
            bail!(
                "`git {}` failed in {}: {}",
                args.join(" "),
                worktree.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(output.stdout)
    };
    let seen = git(&["read-tree", "HEAD"]).and_then(|_| {
        git(&[
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ])
    });
    let _ = fs::remove_file(&index);
    let mut files = seen?
        .split(|&b| b == 0)
        .filter_map(|entry| entry.split_at_checked(3))
        .map(|(state, name)| {
            let state = String::from_utf8_lossy(state).trim().to_string();
            let content = describe_file(&worktree.join(OsStr::from_bytes(name)));
            Ok((
                String::from_utf8_lossy(name).into_owned(),
                format!("{state} {content}"),
            ))
        })
        .collect::<Result<BTreeMap<String, String>>>()?;
    // What is only staged does not show above
    let staged = worktree::git_stdout(
        worktree,
        &["diff-index", "--cached", "--no-renames", "-z", "HEAD"],
    )?;
    let mut fields = staged.split(|&b| b == 0);
    while let (Some(what), Some(name)) = (fields.next(), fields.next()) {
        let entry = files
            .entry(String::from_utf8_lossy(name).into_owned())
            .or_default();
        let _ = write!(entry, " staged {}", String::from_utf8_lossy(what));
    }
    let commit = resolve_commit(worktree, "HEAD")?;
    // Fails on a detached `HEAD`
    let head = match worktree::git_stdout(worktree, &["symbolic-ref", "--quiet", "HEAD"]) {
        Ok(name) => format!(
            "{} {}",
            String::from_utf8_lossy(&name).trim(),
            short(&commit)
        ),
        Err(_) => short(&commit).to_string(),
    };
    Ok(Folder {
        path: worktree.to_path_buf(),
        head,
        files,
    })
}

/// A file that cannot be read is a change too, if it could be before.
fn describe_file(path: &Path) -> String {
    let read = || -> io::Result<String> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok("deleted".to_string()),
            Err(err) => return Err(err),
        };
        let content = if meta.is_symlink() {
            fs::read_link(path)?.into_os_string()
        } else if meta.is_file() {
            std::ffi::OsString::from_vec(fs::read(path)?)
        } else {
            return Ok("folder".to_string());
        };
        Ok(format!(
            "{:o} {:016x}",
            meta.permissions().mode(),
            fnv1a(Path::new(&content))
        ))
    };
    read().unwrap_or_else(|err| format!("unreadable: {}", err.kind()))
}

// ---------------------------------------------------------------------------------------------
// Reading the verdicts

/// Reads the verdicts that the verifiers of `run` have left. `closing` is a verifier that ends
/// now: it will not write anything else. The lock of the logs must be held.
pub(crate) fn collect(
    paths: &Paths,
    repo: &TaskRepo,
    task: &str,
    run: &str,
    closing: Option<&str>,
) -> Result<Vec<Review>> {
    let mut reviews = repo.reviews(task, run)?;
    let before = reviews.clone();
    let scratch = repo.proof_dir(task, run);
    for review in &mut reviews {
        let ends = closing == Some(review.verifier.as_str());
        // A problem with one must not lose the verdict of another
        if let Err(err) = read_one(paths, &scratch, review, ends) {
            eprintln!(
                "warning: the verdict of '{}' cannot be used: {err:#}",
                review.verifier
            );
        }
    }
    let mut last = reviews.iter().filter_map(|r| r.read_order).max();
    for review in &mut reviews {
        if review.read_order.is_none() && review.verdict().is_some() {
            last = Some(last.map_or(0, |last| last + 1));
            review.read_order = last;
        }
    }
    if reviews != before {
        repo.save_reviews(task, run, &reviews)?;
    }
    Ok(reviews)
}

/// Updates the outcome of `review`. An error means that there is none yet.
fn read_one(paths: &Paths, scratch: &Path, review: &mut Review, ends: bool) -> Result<()> {
    if matches!(
        review.outcome,
        Some(Outcome::Void { .. } | Outcome::Missing(_))
    ) {
        return Ok(());
    }
    let run_dir = paths.run_dir(&review.verifier)?;
    let meta = guard::load_run_meta(paths, &run_dir)?
        .filter(|meta| meta.created_at == review.started_at && meta.closed_at.is_none());
    let Some(meta) = meta else {
        if review.outcome.is_none() {
            review.outcome = Some(Outcome::Missing("it ended without a verdict".to_string()));
        }
        return Ok(());
    };
    let given = review.verdict().cloned();
    let raw = read_verdict(&verdict_file(&run_dir));
    // Until it answers it may be looking at another commit
    if given.is_none() && !ends && matches!(raw, Ok(None)) {
        return Ok(());
    }
    let answer = raw.and_then(|raw| {
        let raw = raw.with_context(|| format!("it did not write {VERDICT_FILE}"))?;
        Verdict::parse(&raw, &review.commit, &review.criteria)
    });
    let changes = match review.before.changes(scratch, &meta, given.is_some()) {
        // Its worktree goes now, so this is the last look
        Err(err) if ends => vec![format!("it cannot be compared: {err:#}")],
        changes => changes?,
    };
    if !changes.is_empty() {
        let said = given.or_else(|| {
            answer.ok().map(|verdict| Verdict {
                criteria: Vec::new(),
                ..verdict
            })
        });
        review.outcome = Some(Outcome::Void { changes, said });
        return Ok(());
    }
    if given.is_some() {
        return Ok(());
    }
    review.outcome = match answer {
        Ok(verdict) => Some(Outcome::Given(verdict)),
        Err(err) if ends => Some(Outcome::Missing(format!("{err:#}"))),
        // It can still correct it
        Err(err) => return Err(err),
    };
    Ok(())
}

fn read_verdict(file: &Path) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(file) {
        Ok(meta) if meta.is_file() => fs::read(file)
            .map(Some)
            .with_context(|| format!("failed to read {}", file.display())),
        Ok(_) => bail!("{} is not a regular file", file.display()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", file.display())),
    }
}

/// Keeps the verdict of a verifier whose terminal has ended, before its worktree goes. `None` if
/// `meta` is not the verifier of a task.
pub(crate) fn collect_closing(paths: &Paths, meta: &RunMeta) -> Result<Option<String>> {
    let (Some(run), Some(task_ref)) = (&meta.reviews, &meta.task_ref) else {
        return Ok(None);
    };
    let (task, _) = split_ref(task_ref);
    let repo = TaskRepo::resolve(paths, &meta.repo_root)?;
    let _lock = repo.lock(paths)?;
    let reviews = collect(paths, &repo, task, run, Some(&meta.slug))?;
    Ok(reviews
        .iter()
        .find(|review| review.verifier == meta.slug && review.started_at == meta.created_at)
        .map(|review| match &review.outcome {
            Some(Outcome::Given(verdict)) if verdict.fails() => "fail".to_string(),
            Some(Outcome::Given(_)) => "given".to_string(),
            Some(Outcome::Void { changes, .. }) => format!("void: {}", changes.join("; ")),
            Some(Outcome::Missing(why)) => format!("none: {why}"),
            None => "none".to_string(),
        }))
}

// ---------------------------------------------------------------------------------------------
// Instructions

/// `login-flow#T1` is a slice of `login-flow`.
pub(crate) fn split_ref(task_ref: &str) -> (&str, Option<&str>) {
    match task_ref.split_once('#') {
        Some((task, slice)) => (task, Some(slice)),
        None => (task_ref, None),
    }
}

/// What `spawn` needs to start a run for a task.
pub(crate) struct Assignment {
    pub task_ref: String,
    pub text: String,
    pub review: Option<ReviewPlan>,
}

/// What a verifier has to judge.
pub(crate) struct ReviewPlan {
    repo: TaskRepo,
    task: String,
    pub base: String,
    pub commit: String,
    criteria: Vec<Criterion>,
}

impl ReviewPlan {
    pub(crate) fn snapshot(
        &self,
        worktree: &Path,
        branch: &str,
        target: &RunMeta,
    ) -> Result<Snapshot> {
        let scratch = self.repo.proof_dir(&self.task, &target.slug);
        Snapshot::take(&scratch, worktree, branch, target)
    }

    /// Records the verifier `meta`, which has just started. Until `meta` is written nobody may
    /// read the verdicts, so it returns their lock.
    pub(crate) fn start(&self, paths: &Paths, meta: &RunMeta, before: Snapshot) -> Result<File> {
        let run = meta.reviews.as_deref().context("it reviews no run")?;
        let lock = self.repo.lock(paths)?;
        let mut reviews = self.repo.reviews(&self.task, run)?;
        reviews.push(Review {
            verifier: meta.slug.clone(),
            started_at: meta.created_at.clone(),
            commit: self.commit.clone(),
            criteria: self.criteria.clone(),
            before,
            outcome: None,
            read_order: None,
        });
        self.repo.save_reviews(&self.task, run, &reviews)?;
        Ok(lock)
    }
}

/// The part of a task that the user asks a run to do or to judge, or `None` if it has no log.
/// Only Central and the user call this: the work of the children of a leader is proven as part
/// of the leader's.
pub(crate) fn assign(
    paths: &Paths,
    repo_root: &Path,
    args: &SpawnArgs,
    extra: Option<&str>,
    target: Option<&RunMeta>,
    run_dir: &Path,
) -> Result<Option<Assignment>> {
    let known = target.and_then(|target| target.task_ref.as_ref());
    let task_ref = match (&args.task_ref, known) {
        (Some(given), Some(known)) if given != known => bail!(
            "'{}' was started for '{known}', not for '{given}'",
            target.map_or("", |target| &target.slug)
        ),
        (given, known) => given.as_ref().or(known),
    };
    let Some(task_ref) = task_ref else {
        // A repository without a main checkout has no logs. Runs from before it joined can still
        // be reviewed as they were
        if target.is_none()
            && let Ok(repo) = TaskRepo::resolve(paths, repo_root)
            // Without commits there is no config either, and `spawn` says what is missing
            && resolve_commit(repo_root, "HEAD").is_ok()
        {
            for private in [false, true] {
                if repo.config(private)?.is_some() {
                    bail!(
                        "this project has {}, so its runs work on the log of a task: pass --task-ref <task>[#<slice>] (`vesapa-galaxy task new` starts a log)",
                        repo.config_name(private)
                    );
                }
            }
        }
        return Ok(None);
    };
    if args.on.is_some() {
        bail!("--task-ref cannot be combined with --on: `check` only proves work of this machine");
    }

    let repo = TaskRepo::resolve(paths, repo_root)?;
    let (task, slice) = split_ref(task_ref);
    let approved = repo.approved(task, slice)?;
    let config = repo.config(approved.private)?;
    let Some(target) = target else {
        return Ok(Some(Assignment {
            task_ref: task_ref.clone(),
            text: worker_text(&approved, config.as_ref(), task_ref, extra)?,
            review: None,
        }));
    };

    if extra.is_some() {
        bail!(
            "a verifier of a task gets only its criteria: leave out --task and --task-file (to ask for something else, change the criteria with the user's approval)"
        );
    }
    if args.base_ref.is_some() {
        bail!(
            "--base-ref cannot be used here: the verifier starts from the commit that was checked"
        );
    }
    let run = &target.slug;
    let again = format!("run `vesapa-galaxy check {run} --task-ref {task_ref}` first");
    let proof = repo
        .proof(task, run)?
        .with_context(|| format!("'{run}' has no check yet: {again}"))?;
    if proof.slices != approved.slices {
        bail!("the last check of '{run}' was not for '{task_ref}': {again}");
    }
    let report = repo
        .report(task, &proof, approved.private)?
        .context("the task has no approval")?;
    match report.state {
        ProofState::Expired => bail!("the last check of '{run}' expired: {again}"),
        ProofState::Failed => bail!(
            "refusing to start a verifier: the check of '{run}' failed, so it has to be fixed first (see `vesapa-galaxy task status {task}`)"
        ),
        _ => {}
    }
    if report
        .items
        .iter()
        .any(|item| item.id == ROUNDS_ID && item.status == ItemStatus::WaitsForUser)
    {
        bail!(
            "refusing to start another verifier: '{run}' failed {} times. Ask the user, and record their answer with `vesapa-galaxy task approve {task} --run {run} --accept {ROUNDS_ID} --quote \"<their answer>\"`",
            failed_rounds(&repo.reviews(task, run)?)
        );
    }
    let criteria: Vec<Criterion> = for_verifier(&approved.contract, &approved.slices)
        .cloned()
        .collect();
    if criteria.is_empty() {
        bail!(
            "'{task_ref}' has nothing for a verifier: only the user can judge its criteria. Add one of kind \"review\" and ask the user to approve the change"
        );
    }
    Ok(Some(Assignment {
        task_ref: task_ref.clone(),
        text: verifier_text(
            &approved,
            task,
            &criteria,
            &proof.commit,
            &verdict_file(run_dir),
        )?,
        review: Some(ReviewPlan {
            base: proof.base,
            commit: proof.commit,
            criteria,
            task: task.to_string(),
            repo,
        }),
    }))
}

/// Of the item that asks the user for another round.
pub(crate) const ROUNDS_ID: &str = "R1";

/// The approved part of a task, with the text of its log.
pub(crate) struct Approved {
    pub file: PathBuf,
    pub private: bool,
    pub text: String,
    pub contract: Contract,
    pub slices: Vec<Slice>,
}

/// Adds the sections `names` of the log that are not empty.
fn add_sections(out: &mut String, approved: &Approved, names: &[&str]) -> Result<()> {
    let (_, body) = split_log(&approved.file, &approved.text)?;
    for name in names {
        let content = format!("\n{body}")
            .split_once(&format!("\n## {name}\n"))
            .map(|(_, rest)| {
                rest.split("\n## ")
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            })
            .filter(|content| !content.is_empty());
        if let Some(content) = content {
            let _ = write!(out, "\n## {name}\n\n{content}\n");
        }
    }
    Ok(())
}

fn worker_text(
    approved: &Approved,
    config: Option<&ProjectConfig>,
    task_ref: &str,
    extra: Option<&str>,
) -> Result<String> {
    let mut out = format!("You work on `{task_ref}`. This is its log.\n");
    add_sections(&mut out, approved, &["Request"])?;
    out.push_str("\n## What has to be true\n\n");
    for criterion in covered(&approved.contract, &approved.slices) {
        let _ = writeln!(out, "- **{}**: {}", criterion.id, criterion.text);
        let how = match (criterion.kind, &criterion.run) {
            (CriterionKind::Command, Some(run)) => format!("Proven by `{run}`."),
            (CriterionKind::Human, _) => {
                "The user judges it: leave a capture or an example in your `tmp/` and name it in your report.".to_string()
            }
            _ => "Another agent judges it.".to_string(),
        };
        let _ = writeln!(out, "  {how}");
        if criterion.fails_before {
            out.push_str("  Its new test must fail on the code from before your change. Keep it in a test file of its own if the language allows it.\n");
        }
    }
    let files: Vec<String> = approved
        .slices
        .iter()
        .flat_map(|slice| &slice.files)
        .map(|file| format!("`{file}`"))
        .collect();
    if !files.is_empty() {
        let _ = write!(out, "\n## Expected files\n\n{}\n", files.join(", "));
    }
    let others: Vec<&str> = approved
        .contract
        .slices
        .iter()
        .filter(|slice| !approved.slices.contains(slice))
        .map(|slice| slice.id.as_str())
        .collect();
    if !others.is_empty() {
        let _ = write!(
            out,
            "\nOther runs do the rest of the task ({}): leave it to them.\n",
            others.join(", ")
        );
    }
    add_sections(
        &mut out,
        approved,
        &["Out of scope", "Design", "Risks", "Decisions"],
    )?;
    if let Some(extra) = extra {
        let _ = write!(out, "\n## Notes for this run\n\n{}\n", extra.trim());
    }
    out.push_str("\n## How it is proven\n\n");
    out.push_str("- `vesapa-galaxy` runs the commands itself, on the last commit of your branch and in a clean copy. Commit all your work: what is not committed does not count, and neither does what your report says.\n");
    for check in config.iter().flat_map(|config| &config.checks) {
        let _ = writeln!(out, "- It also runs `{}`.", check.run);
    }
    out.push_str("- Files beyond the expected ones, new dependencies, removed or skipped tests and changes to the automation stop the task until the user approves them. If you need one, say why in your report.\n");
    out.push_str("- Do not change anything in `galaxy/`.\n");
    out.push_str(
        "- If a criterion is wrong or cannot be met, stop and say so. Do not work around it.\n",
    );
    Ok(out)
}

fn verifier_text(
    approved: &Approved,
    task: &str,
    criteria: &[Criterion],
    commit: &str,
    file: &Path,
) -> Result<String> {
    let mut out = format!(
        "Judge whether the work done for `{task}` meets its criteria. You judge it; you do not fix it.\n"
    );
    add_sections(&mut out, approved, &["Request", "Out of scope"])?;
    out.push_str("\n## Criteria\n\nThis list is closed: judge these, and nothing else.\n\n");
    for criterion in criteria {
        let _ = writeln!(out, "- **{}**: {}", criterion.id, criterion.text);
        if let Some(run) = &criterion.run {
            let _ = writeln!(
                out,
                "  `{run}` has already passed. Judge whether what it tests is what the criterion says."
            );
        }
        if criterion.fails_before {
            out.push_str("  Check also that its new test fails without the change.\n");
        }
    }
    let answers: Vec<_> = criteria
        .iter()
        .map(|criterion| Answer {
            id: criterion.id.clone(),
            result: Mark::NotChecked,
            evidence: "what you ran or read, and what you saw".to_string(),
        })
        .collect();
    let example = serde_json::to_string_pretty(&Verdict {
        commit: commit.to_string(),
        criteria: answers,
        findings: vec![Remark {
            severity: Severity::Other,
            text: "something outside the criteria".to_string(),
        }],
    })?;
    let _ = write!(
        out,
        r#"
## How to work

- Do not change any file, commit or branch of the repository, in your worktree or in any other: your verdict would be void. New files count too.
- To run something that writes files, or to try a change, use a copy: `git clone --quiet . <your tmp dir>/copy`.
- Do not read the report of the run you judge. Judge the code.

## Your verdict

Write it in `{}`, with exactly this form:

```json
{example}
```

- `result` is `pass`, `fail` or `not-checked`. Answer every criterion once. If you are not sure, it is `not-checked`.
- `evidence` says how you know, with commands and `file:line`. No secrets, personal data or paths outside the repository.
- `findings` is for problems outside the criteria. `severity` is `security`, `data-loss` or `other`. The first two stop the task and ask the user, so use them only for a real one that this change brings. Leave the list empty if there are none.
- Write it once, when you have finished.
"#,
        file.display()
    );
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Permissions

const DENIED_GIT: &[&str] = &["commit", "push", "merge", "rebase", "cherry-pick"];

/// What a verifier may write, and what it may not. The comparison is what voids a verdict: this
/// only stops most attempts before they happen.
pub(crate) struct Limits {
    pub run_dir: PathBuf,
    pub read_only: Vec<PathBuf>,
}

impl Limits {
    pub(crate) fn new(run_dir: &Path, repo_root: &Path, worktrees: &[&Path]) -> Self {
        let mut read_only = vec![repo_root.to_path_buf()];
        for worktree in worktrees {
            if !worktree.starts_with(repo_root) {
                read_only.push(worktree.to_path_buf());
            }
        }
        Self {
            run_dir: run_dir.to_path_buf(),
            read_only,
        }
    }

    /// Rules to allow and to deny, for `agy`. It takes a folder as all that is in it; a pattern
    /// such as `<folder>/**` matches nothing. The shell can still write there.
    pub(crate) fn agy(&self) -> (Vec<String>, Vec<String>) {
        let mut deny: Vec<String> = self
            .read_only
            .iter()
            .map(|folder| format!("write_file({})", folder.display()))
            .collect();
        deny.push(format!(
            r"command(regex:^git( +-C +[^ ]+)? +({})( .*)?$)",
            DENIED_GIT.join("|")
        ));
        (
            vec![format!("write_file({})", self.run_dir.display())],
            deny,
        )
    }

    /// The `--settings` of Claude Code. In its rules an absolute path starts with `//`.
    pub(crate) fn claude(&self) -> String {
        let edit = |folder: &PathBuf| format!("Edit(/{}/**)", folder.display());
        let deny: Vec<String> = self
            .read_only
            .iter()
            .map(edit)
            .chain(DENIED_GIT.iter().map(|name| format!("Bash(git {name}:*)")))
            .collect();
        serde_json::json!({
            "permissions": { "allow": [edit(&self.run_dir)], "deny": deny }
        })
        .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn criterion(id: &str) -> Criterion {
        Criterion {
            id: id.to_string(),
            text: "x".to_string(),
            kind: CriterionKind::Review,
            run: None,
            fails_before: false,
        }
    }

    #[test]
    fn test_verdict_answers_exactly_what_was_asked() {
        let asked = [criterion("C1"), criterion("C2")];
        let answer = |id: &str| format!(r#"{{"id":"{id}","result":"pass","evidence":"a.rs:1"}}"#);
        let verdict = |answers: &[String], rest: &str| {
            format!(
                r#"{{"commit":"abc","criteria":[{}]{rest}}}"#,
                answers.join(",")
            )
        };
        let both = [answer("C1"), answer("C2")];
        let parse = |text: &str| Verdict::parse(text.as_bytes(), "abc", &asked);
        assert!(parse(&verdict(&both, "")).is_ok());
        for (text, problem) in [
            (verdict(&both[..1], ""), "does not answer 'C2'"),
            (verdict(&[&both[..], &[answer("C3")]].concat(), ""), "'C3'"),
            (verdict(&[&both[..], &[answer("C1")]].concat(), ""), "twice"),
            (verdict(&both, "").replace("a.rs:1", " "), "no evidence"),
            (verdict(&both, "").replace("pass", "ok"), "format"),
            (verdict(&both, "").replace("abc", "def"), "def"),
            (verdict(&both, r#","fixed":true"#), "format"),
            ("PASS".to_string(), "format"),
            (
                verdict(&both, r#","findings":[{"severity":"other","text":""}]"#),
                "no text",
            ),
        ] {
            let err = format!("{:#}", parse(&text).unwrap_err());
            assert!(err.contains(problem), "{text}: {err}");
        }
    }

    #[test]
    fn test_limits_of_a_verifier() {
        let limits = Limits::new(
            Path::new("/state/runs/check"),
            Path::new("/work/atlas-api"),
            &[
                Path::new("/work/atlas-api/.orq/check"),
                Path::new("/other/kid"),
            ],
        );
        let (allow, deny) = limits.agy();
        assert_eq!(allow, ["write_file(/state/runs/check)"]);
        assert_eq!(
            deny[..2],
            ["write_file(/work/atlas-api)", "write_file(/other/kid)"]
        );
        let claude: serde_json::Value = serde_json::from_str(&limits.claude()).unwrap();
        assert_eq!(
            claude["permissions"]["allow"][0],
            "Edit(//state/runs/check/**)"
        );
        assert_eq!(
            claude["permissions"]["deny"][0],
            "Edit(//work/atlas-api/**)"
        );
    }
}
