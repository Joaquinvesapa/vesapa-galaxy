//! The log of a request (`galaxy/tasks/<task>.md`): what was asked, what has to be true, and what
//! was decided. It is read and written only in the main checkout, so closing a worktree cannot
//! lose it, and the criteria that were approved are kept outside the repository, so that an edit
//! of the log cannot pass for an approval.

use crate::guard::{self, Caller};
use crate::hc::HcClient;
use crate::notes;
use crate::paths::{Paths, validate_slug};
use crate::proof::{self, Accepted, ItemStatus, ProjectConfig, Proof, ProofReport, ProofState};
use crate::review::{self, Approved, ROUNDS_ID, Review};
use crate::spawn::{ensure_private_dir, resolve_repo, utc_now_rfc3339, write_file_atomic_0600};
use crate::worktree::{canonical, git_stdout, resolve_commit};
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const FENCE: &str = "+++";
const LOG_HEADING: &str = "## Log";

#[derive(Debug, Subcommand)]
pub enum TaskAction {
    /// Write a new log, still without criteria
    New(TaskNewArgs),
    /// Freeze the criteria of a log and commit it
    Approve(TaskApproveArgs),
    /// List the open logs, or show one
    Status(TaskStatusArgs),
    /// Archive the log of a finished task
    Done(TaskDoneArgs),
}

#[derive(Debug, Args)]
pub struct TaskNewArgs {
    /// Task name ([a-z0-9-_], 1..=32 chars, starting with a-z or 0-9)
    pub name: String,
    /// Repository of the task (any of its worktrees)
    #[arg(long, default_value = ".")]
    pub repo: PathBuf,
    /// Size of the task: medium and large ones need the user's approval
    #[arg(long, value_enum, default_value_t)]
    pub size: TaskSize,
    /// A risk of the task, such as `security` (repeatable); any risk needs the user's approval
    #[arg(long = "risk")]
    pub risks: Vec<String>,
    /// The request, in the user's own words
    #[arg(long)]
    pub request: String,
    /// Keep the log with the notes of Central instead of in the repository
    #[arg(long)]
    pub private: bool,
    /// Output structured JSON
    #[arg(long)]
    pub json: bool,
    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,
}

#[derive(Debug, Args)]
pub struct TaskApproveArgs {
    /// Task name
    pub name: String,
    /// Repository of the task (any of its worktrees)
    #[arg(long, default_value = ".")]
    pub repo: PathBuf,
    /// The user's approval, in their own words
    #[arg(long)]
    pub quote: Option<String>,
    /// Approve something that the last check of this run left waiting for the user
    #[arg(long, requires = "accept")]
    pub run: Option<String>,
    /// What the user approves of that check, such as `E1`, `C3`, `V1` or `R1` (repeatable)
    #[arg(long, requires = "run")]
    pub accept: Vec<String>,
    /// Output structured JSON
    #[arg(long)]
    pub json: bool,
    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,
}

#[derive(Debug, Args)]
pub struct TaskStatusArgs {
    /// Task name; without it, every open log
    pub name: Option<String>,
    /// Repository of the task (any of its worktrees)
    #[arg(long, default_value = ".")]
    pub repo: PathBuf,
    /// Output structured JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct TaskDoneArgs {
    /// Task name
    pub name: String,
    /// Repository of the task (any of its worktrees)
    #[arg(long, default_value = ".")]
    pub repo: PathBuf,
    /// Output structured JSON
    #[arg(long)]
    pub json: bool,
    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskSize {
    #[default]
    Small,
    Medium,
    Large,
}

impl TaskSize {
    fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CriterionKind {
    /// A command that has to end with code 0.
    Command,
    /// Another agent judges it.
    Review,
    /// Only the user can judge it.
    Human,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Criterion {
    pub id: String,
    pub text: String,
    pub kind: CriterionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// Its new test has to fail on the code from before the change.
    #[serde(default)]
    pub fails_before: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slice {
    pub id: String,
    pub covers: Vec<String>,
    /// Files the worker is expected to change.
    #[serde(default)]
    pub files: Vec<String>,
}

/// The part of a log that the program reads, between two `+++` lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    pub task: String,
    pub size: TaskSize,
    #[serde(default)]
    pub risk: Vec<String>,
    #[serde(default)]
    pub criteria: Vec<Criterion>,
    #[serde(default)]
    pub slices: Vec<Slice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Approval {
    approved_at: String,
    quote: Option<String>,
    pub(crate) contract: Contract,
    /// Extra files and other things of a check.
    #[serde(default)]
    accepted: Vec<Accepted>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskState {
    Draft,
    Approved,
    /// Its criteria are not the approved ones any more.
    Changed,
    Archived,
}

impl TaskState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Approved => "approved",
            Self::Changed => "changed",
            Self::Archived => "archived",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskOutput {
    pub state: TaskState,
    pub file: PathBuf,
    /// Kept with the notes of Central, and not committed.
    pub private: bool,
    /// Commit made by this command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(flatten)]
    pub contract: Contract,
    /// Runs that `land` merged, and that are still in the branch of the main checkout.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub landed: Vec<Landing>,
    /// What was proven by each run, for an open task.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub proofs: Vec<ProofReport>,
}

/// A merge made by `land`. They are kept for the whole repository, because a task may be deleted by
/// hand and its merges stay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Landing {
    pub task: String,
    pub run: String,
    /// The one that was proven.
    pub commit: String,
    pub merge: String,
    pub branch: String,
    pub landed_at: String,
}

/// A commit that `land` did not put in the branch of the main checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnprovenCommit {
    pub commit: String,
    pub subject: String,
}

#[derive(Debug, Serialize)]
pub struct StatusOutput {
    pub tasks: Vec<TaskOutput>,
    pub unproven: Vec<UnprovenCommit>,
}

/// Where the logs of one repository are.
pub(crate) struct TaskRepo {
    root: PathBuf,
    /// `<repo>-<hash of its path>`
    key: String,
    /// `<data_dir>/tasks/<key>`
    state_dir: PathBuf,
    private_dir: PathBuf,
}

pub(crate) struct FoundLog {
    file: PathBuf,
    pub(crate) private: bool,
    archived: bool,
}

impl TaskRepo {
    pub(crate) fn resolve(paths: &Paths, repo: &Path) -> Result<Self> {
        let ctx = resolve_repo(repo)?;
        notes::refuse_as_project(paths, &ctx.repo_root)?;
        if ctx.repo_root == ctx.source_root && ctx.is_linked_worktree() {
            bail!(
                "{} has no main checkout to keep its logs in",
                ctx.repo_root.display()
            );
        }
        let root = canonical(&ctx.repo_root);
        let key = format!("{}-{:016x}", ctx.repo_name, fnv1a(&root));
        Ok(Self {
            root,
            state_dir: paths.tasks_state_dir().join(&key),
            private_dir: paths.private_tasks_dir().join(&key),
            key,
        })
    }

    fn base(&self, private: bool) -> PathBuf {
        if private {
            self.private_dir.clone()
        } else {
            self.root.join("galaxy")
        }
    }

    fn file(&self, name: &str, private: bool, archived: bool) -> PathBuf {
        let folder = if archived { "archive" } else { "tasks" };
        self.base(private).join(folder).join(format!("{name}.md"))
    }

    fn approval_file(&self, name: &str) -> PathBuf {
        self.state_dir.join(format!("{name}.json"))
    }

    /// Only one command at a time writes the logs of a repository.
    pub(crate) fn lock(&self, paths: &Paths) -> Result<File> {
        fs::create_dir_all(&paths.data_dir)
            .with_context(|| format!("failed to create {}", paths.data_dir.display()))?;
        ensure_private_dir(&paths.tasks_state_dir())?;
        ensure_private_dir(&self.state_dir)?;
        // No task name starts with a dot
        guard::lock_file(&self.state_dir.join(".lock"))
    }

    fn find(&self, name: &str) -> Result<Option<FoundLog>> {
        for archived in [false, true] {
            for private in [false, true] {
                let file = self.file(name, private, archived);
                if exists_without_links(&self.base(private), &file)? {
                    return Ok(Some(FoundLog {
                        file,
                        private,
                        archived,
                    }));
                }
            }
        }
        Ok(None)
    }

    pub(crate) fn find_open(&self, name: &str) -> Result<FoundLog> {
        validate_slug(name)?;
        match self.find(name)? {
            Some(found) if !found.archived => Ok(found),
            Some(found) => bail!("task '{name}' is archived: {}", found.file.display()),
            None => bail!(
                "task '{name}' not found: {} does not exist",
                self.file(name, false, false).display()
            ),
        }
    }

    pub(crate) fn approval(&self, name: &str) -> Result<Option<Approval>> {
        let file = self.approval_file(name);
        if !exists_without_links(&self.state_dir, &file)? {
            return Ok(None);
        }
        let raw = fs::read(&file).with_context(|| format!("failed to read {}", file.display()))?;
        serde_json::from_slice(&raw)
            .map(Some)
            .with_context(|| format!("failed to parse {}", file.display()))
    }

    fn state(&self, contract: &Contract) -> Result<TaskState> {
        Ok(match self.approval(&contract.task)? {
            None => TaskState::Draft,
            Some(approval) if approval.contract == *contract => TaskState::Approved,
            Some(_) => TaskState::Changed,
        })
    }

    pub(crate) fn output(&self, found: &FoundLog, commit: Option<String>) -> Result<TaskOutput> {
        let contract = read_log(&found.file)?.1;
        let state = if found.archived {
            TaskState::Archived
        } else {
            self.state(&contract)?
        };
        Ok(TaskOutput {
            state,
            file: found.file.clone(),
            private: found.private,
            commit,
            landed: self.landed(&contract.task)?,
            proofs: if found.archived {
                Vec::new()
            } else {
                self.reports(&contract.task, found.private)?
            },
            contract,
        })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    pub(crate) fn config_name(&self, private: bool) -> String {
        if private {
            self.private_dir.join("config.toml").display().to_string()
        } else {
            "galaxy/config.toml".to_string()
        }
    }

    /// How the project is checked. In the repository only what is committed counts, so that a
    /// change of the rules is always in its history.
    pub(crate) fn config(&self, private: bool) -> Result<Option<ProjectConfig>> {
        let name = self.config_name(private);
        let text = if private {
            let file = self.private_dir.join("config.toml");
            if !exists_without_links(&self.private_dir, &file)? {
                return Ok(None);
            }
            fs::read_to_string(&file).with_context(|| format!("failed to read {name}"))?
        } else {
            let listed = git_stdout(&self.root, &["ls-tree", "-z", "--full-tree", "HEAD", &name])?;
            if listed.is_empty() {
                return Ok(None);
            }
            let raw = git_stdout(&self.root, &["cat-file", "blob", &format!("HEAD:{name}")])?;
            String::from_utf8(raw).with_context(|| format!("{name} is not UTF-8"))?
        };
        ProjectConfig::parse(&name, &text).map(Some)
    }

    fn landings_file(&self) -> PathBuf {
        // No task name starts with a dot
        self.state_dir.join(".landed.json")
    }

    pub(crate) fn landings(&self) -> Result<Vec<Landing>> {
        let file = self.landings_file();
        if !exists_without_links(&self.state_dir, &file)? {
            return Ok(Vec::new());
        }
        let raw = fs::read(&file).with_context(|| format!("failed to read {}", file.display()))?;
        serde_json::from_slice(&raw).with_context(|| format!("failed to parse {}", file.display()))
    }

    /// The lock of the logs must be held.
    pub(crate) fn add_landing(&self, landing: &Landing) -> Result<()> {
        let mut landings = self.landings()?;
        if !landings.iter().any(|known| known.merge == landing.merge) {
            landings.push(landing.clone());
            write_file_atomic_0600(
                &self.landings_file(),
                &serde_json::to_vec_pretty(&landings)?,
            )?;
        }
        Ok(())
    }

    pub(crate) fn is_in_head(&self, commit: &str) -> bool {
        git_stdout(&self.root, &["merge-base", "--is-ancestor", commit, "HEAD"]).is_ok()
    }

    fn landed(&self, task: &str) -> Result<Vec<Landing>> {
        let mut landings = self.landings()?;
        // One whose proof is gone is of an older task with this name
        landings.retain(|landing| {
            landing.task == task
                && proof::proof_file(&self.proof_dir(task, &landing.run)).exists()
                && self.is_in_head(&landing.merge)
        });
        Ok(landings)
    }

    /// What reached the branch of the main checkout by another way than `land` since the project
    /// joined, newest first. Commits of logs do not count, and neither does what is in a remote
    /// branch: the user approved that push.
    pub(crate) fn unproven(&self) -> Result<Vec<UnprovenCommit>> {
        if resolve_commit(&self.root, "HEAD").is_err() {
            return Ok(Vec::new());
        }
        // Only what each commit or merge changed in this branch. Unlike `git log`, it does not
        // look at the settings of the user
        let list = |args: &[&str]| -> Result<String> {
            let mut all = vec!["rev-list", "--first-parent"];
            all.extend(args);
            let out = git_stdout(&self.root, &all)?;
            Ok(String::from_utf8_lossy(&out).into_owned())
        };
        let touched = list(&["HEAD", "--", "galaxy/config.toml"])?;
        let Some(joined) = touched.lines().last() else {
            return Ok(Vec::new());
        };
        // Apart from the filter by path: together, Git leaves out a merge of a branch that was pushed
        let not_pushed = list(&["HEAD", "--not", joined, "--remotes"])?;
        let not_pushed: HashSet<&str> = not_pushed.lines().collect();
        let commits = list(&[
            "--no-commit-header",
            "--format=%H %s",
            "HEAD",
            "--not",
            joined,
            "--",
            ".",
            ":(exclude)galaxy/tasks",
            ":(exclude)galaxy/archive",
        ])?;
        let landings = self.landings()?;
        Ok(commits
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(commit, _)| not_pushed.contains(commit))
            .filter(|(commit, _)| !landings.iter().any(|landing| landing.merge == *commit))
            .map(|(commit, subject)| UnprovenCommit {
                commit: commit.to_string(),
                subject: subject.to_string(),
            })
            .collect())
    }

    /// Writes in the log of `task` that a run landed, and commits it. The lock must be held.
    pub(crate) fn log_landing(&self, landing: &Landing) -> Result<Option<String>> {
        let task = &landing.task;
        let found = self.find_open(task)?;
        let (text, _) = read_log(&found.file)?;
        let entry = format!(
            "landed run `{}`, commit `{}`, in `{}` as `{}`: the checks passed again on the merge",
            landing.run,
            proof::short(&landing.commit),
            landing.branch,
            proof::short(&landing.merge)
        );
        if !text.contains(&entry) {
            let reports = self.reports(task, found.private)?;
            let updated = add_log_entry(
                &fill_proof(&text, &proof::render_section(&reports)),
                &landing.landed_at,
                &entry,
            );
            write_log(&found.file, &updated)?;
        } else if !found.private && self.is_committed(&found.file, &entry)? {
            return Ok(None);
        }
        // With the entry but without its commit, the last time was cut short in between
        if found.private {
            return Ok(None);
        }
        let message = format!("docs(galaxy): record the landing of {}", landing.run);
        match self.commit(&[&found.file], &message) {
            Ok(commit) => Ok(Some(commit)),
            Err(err) => {
                write_log(&found.file, &text)?;
                Err(err)
            }
        }
    }

    /// If the last commit has `file` with `text` in it.
    fn is_committed(&self, file: &Path, text: &str) -> Result<bool> {
        let name = file.strip_prefix(&self.root)?.display();
        Ok(git_stdout(&self.root, &["show", &format!("HEAD:{name}")])
            .is_ok_and(|out| String::from_utf8_lossy(&out).contains(text)))
    }

    pub(crate) fn proofs_dir(&self, task: &str) -> PathBuf {
        self.state_dir.join(task)
    }

    pub(crate) fn proof_dir(&self, task: &str, run: &str) -> PathBuf {
        self.proofs_dir(task).join(run)
    }

    pub(crate) fn proof(&self, task: &str, run: &str) -> Result<Option<Proof>> {
        let file = proof::proof_file(&self.proof_dir(task, run));
        if !exists_without_links(&self.state_dir, &file)? {
            return Ok(None);
        }
        let raw = fs::read(&file).with_context(|| format!("failed to read {}", file.display()))?;
        serde_json::from_slice(&raw)
            .map(Some)
            .with_context(|| format!("failed to parse {}", file.display()))
    }

    pub(crate) fn save_proof(&self, task: &str, proof: &Proof) -> Result<()> {
        write_file_atomic_0600(
            &proof::proof_file(&self.proof_dir(task, &proof.run)),
            &serde_json::to_vec_pretty(proof)?,
        )
    }

    /// The verifiers of a run, in the order they started.
    pub(crate) fn reviews(&self, task: &str, run: &str) -> Result<Vec<Review>> {
        let file = self.proof_dir(task, run).join("reviews.json");
        if !exists_without_links(&self.state_dir, &file)? {
            return Ok(Vec::new());
        }
        let raw = fs::read(&file).with_context(|| format!("failed to read {}", file.display()))?;
        serde_json::from_slice(&raw).with_context(|| format!("failed to parse {}", file.display()))
    }

    pub(crate) fn save_reviews(&self, task: &str, run: &str, reviews: &[Review]) -> Result<()> {
        write_file_atomic_0600(
            &self.proof_dir(task, run).join("reviews.json"),
            &serde_json::to_vec_pretty(reviews)?,
        )
    }

    /// The approved criteria of an open task, and its slices or only `slice`.
    pub(crate) fn approved(&self, task: &str, slice: Option<&str>) -> Result<Approved> {
        let found = self.find_open(task)?;
        let (text, contract) = read_log(&found.file)?;
        let state = self.state(&contract)?;
        if state != TaskState::Approved {
            bail!(
                "'{task}' is {}, not approved; run `vesapa-galaxy task approve {task}` first",
                state.as_str()
            );
        }
        let slices: Vec<Slice> = contract
            .slices
            .iter()
            .filter(|known| slice.is_none_or(|id| known.id == id))
            .cloned()
            .collect();
        if slices.is_empty() {
            bail!("task '{task}' has no slice '{}'", slice.unwrap_or_default());
        }
        if proof::covered(&contract, &slices).next().is_none() {
            bail!("'{task}' covers no criterion there");
        }
        Ok(Approved {
            file: found.file,
            private: found.private,
            text,
            contract,
            slices,
        })
    }

    /// What `proof` is worth now, or `None` if the task has no approved criteria.
    pub(crate) fn report(
        &self,
        task: &str,
        proof: &Proof,
        private: bool,
    ) -> Result<Option<ProofReport>> {
        let Some(approval) = self.approval(task)? else {
            return Ok(None);
        };
        let branch = format!("refs/heads/{}", proof.branch);
        // A branch that is gone was landed or thrown away: it has no newer commits
        let commit = resolve_commit(&self.root, &branch).ok();
        Ok(Some(proof::evaluate(
            &approval.contract,
            &approval.accepted,
            self.config(private)?.as_ref(),
            commit.as_deref(),
            proof,
            &self.reviews(task, &proof.run)?,
        )))
    }

    fn reports(&self, task: &str, private: bool) -> Result<Vec<ProofReport>> {
        let folder = self.proofs_dir(task);
        if !exists_without_links(&self.state_dir, &folder)? {
            return Ok(Vec::new());
        }
        let mut reports = Vec::new();
        for entry in
            fs::read_dir(&folder).with_context(|| format!("failed to read {}", folder.display()))?
        {
            let entry = entry.with_context(|| format!("failed to read {}", folder.display()))?;
            let name = entry.file_name();
            let Some(run) = name.to_str().filter(|name| validate_slug(name).is_ok()) else {
                continue;
            };
            if let Some(proof) = self.proof(task, run)? {
                reports.extend(self.report(task, &proof, private)?);
            }
        }
        reports.sort_by(|a, b| a.checked_at.cmp(&b.checked_at));
        Ok(reports)
    }

    pub(crate) fn check_can_commit(&self) -> Result<()> {
        git_stdout(&self.root, &["symbolic-ref", "--quiet", "HEAD"])
            .map(drop)
            .with_context(|| {
                format!(
                    "refusing to commit in {}: it is not on a branch",
                    self.root.display()
                )
            })
    }

    /// Commits only `files`, whatever else is staged or changed. No time limit: hooks and
    /// signing may wait for the user. A failure leaves nothing of `files` staged.
    fn commit(&self, files: &[&Path], message: &str) -> Result<String> {
        let git = |args: &[&str]| -> Result<()> {
            let output = Command::new("git")
                .arg("-C")
                .arg(&self.root)
                .arg("--literal-pathspecs")
                .args(args)
                .arg("--")
                .args(files)
                .output()
                .with_context(|| format!("failed to run `git {}`", args.join(" ")))?;
            if !output.status.success() {
                bail!(
                    "`git {}` failed in {}: {}{}",
                    args.join(" "),
                    self.root.display(),
                    String::from_utf8_lossy(&output.stderr).trim(),
                    String::from_utf8_lossy(&output.stdout).trim()
                );
            }
            Ok(())
        };
        if let Err(err) =
            git(&["add", "--all"]).and_then(|()| git(&["commit", "--quiet", "-m", message]))
        {
            let _ = git(&["reset", "--quiet"]);
            return Err(err);
        }
        resolve_commit(&self.root, "HEAD")
    }
}

pub fn new_task(paths: &Paths, args: &TaskNewArgs) -> Result<TaskOutput> {
    validate_slug(&args.name)?;
    refuse_runs(&args.hc_bin, "write a log")?;
    let request = args.request.trim();
    if request.is_empty() {
        bail!("--request is empty: write what the user asked for, in their own words");
    }
    let contract = Contract {
        task: args.name.clone(),
        size: args.size,
        risk: args.risks.clone(),
        criteria: Vec::new(),
        slices: Vec::new(),
    };
    let text = render_new_log(&contract, request)?;
    let repo = TaskRepo::resolve(paths, &args.repo)?;
    let file = repo.file(&args.name, args.private, false);
    parse_log(&file, &text)?;

    let _lock = repo.lock(paths)?;
    if let Some(found) = repo.find(&args.name)? {
        bail!(
            "task '{}' already exists: {}; choose another name",
            args.name,
            found.file.display()
        );
    }
    // Of an earlier log with this name, deleted by hand
    match fs::remove_file(repo.approval_file(&args.name)) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => {
            return Err(err).context("failed to remove an old approval");
        }
        _ => {}
    }
    match fs::remove_dir_all(repo.proofs_dir(&args.name)) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => {
            return Err(err).context("failed to remove an old proof");
        }
        _ => {}
    }
    write_log(&file, &text)?;
    repo.output(
        &FoundLog {
            file,
            private: args.private,
            archived: false,
        },
        None,
    )
}

pub fn approve_task(paths: &Paths, args: &TaskApproveArgs) -> Result<TaskOutput> {
    refuse_runs(&args.hc_bin, "approve a task")?;
    let repo = TaskRepo::resolve(paths, &args.repo)?;
    let _lock = repo.lock(paths)?;
    let found = repo.find_open(&args.name)?;
    let (text, contract) = read_log(&found.file)?;
    check_complete(&found.file, &text, &contract)?;

    let quote = args
        .quote
        .as_deref()
        .map(one_line)
        .filter(|quote| !quote.is_empty());
    let previous = repo.approval(&args.name)?;
    if let Some(run) = &args.run {
        let quote = quote.with_context(|| {
            format!("what a check left waiting needs the user's answer: pass it with --quote (task '{}')", args.name)
        })?;
        return accept_items(
            &repo,
            &found,
            &text,
            &contract,
            previous,
            run,
            &args.accept,
            quote,
        );
    }
    let mut entry = match &previous {
        None => {
            if quote.is_none() && (contract.size != TaskSize::Small || !contract.risk.is_empty()) {
                bail!(
                    "task '{}' needs the user's approval ({}): show them the criteria and pass their answer with --quote",
                    args.name,
                    describe_weight(&contract)
                );
            }
            format!("criteria approved ({})", describe_weight(&contract))
        }
        Some(previous) if previous.contract == contract => {
            bail!("task '{}' is already approved as it is", args.name)
        }
        Some(previous) => {
            let changes = describe_changes(&previous.contract, &contract);
            if quote.is_none() {
                bail!(
                    "task '{}' changed after it was approved ({changes}): show the user the change and pass their answer with --quote",
                    args.name
                );
            }
            format!("change approved: {changes}")
        }
    };
    if let Some(quote) = &quote {
        let _ = write!(entry, ". User: \"{quote}\"");
    }
    let approval = Approval {
        approved_at: utc_now_rfc3339(),
        quote,
        contract,
        accepted: previous.map(|p| p.accepted).unwrap_or_default(),
    };
    let message = format!("docs(galaxy): approve the criteria of {}", args.name);
    let when = approval.approved_at.clone();
    save_approval(&repo, &found, &text, &approval, (&when, &entry), &message)
}

/// Writes `entry` in the log, commits it and saves `approval`.
fn save_approval(
    repo: &TaskRepo,
    found: &FoundLog,
    text: &str,
    approval: &Approval,
    (when, entry): (&str, &str),
    message: &str,
) -> Result<TaskOutput> {
    let updated = add_log_entry(text, when, entry);
    let commit = if found.private {
        write_log(&found.file, &updated)?;
        None
    } else {
        repo.check_can_commit()?;
        write_log(&found.file, &updated)?;
        match repo.commit(&[&found.file], message) {
            Ok(commit) => Some(commit),
            Err(err) => {
                write_log(&found.file, text)?;
                return Err(err).context("nothing was approved");
            }
        }
    };
    write_file_atomic_0600(
        &repo.approval_file(&approval.contract.task),
        &serde_json::to_vec_pretty(approval)?,
    )
    .context("the log was written but its approval was not saved; approve it again")?;
    repo.output(found, commit)
}

/// Approves `ids`, which the last check of `run` left waiting for the user.
#[allow(clippy::too_many_arguments)]
fn accept_items(
    repo: &TaskRepo,
    found: &FoundLog,
    text: &str,
    contract: &Contract,
    approval: Option<Approval>,
    run: &str,
    ids: &[String],
    quote: String,
) -> Result<TaskOutput> {
    let task = &contract.task;
    let mut approval = approval
        .filter(|approval| approval.contract == *contract)
        .with_context(|| format!("approve the criteria of '{task}' first, without --run"))?;
    validate_slug(run)?;
    let proof = repo
        .proof(task, run)?
        .with_context(|| format!("run '{run}' has no check for '{task}'"))?;
    let report = repo
        .report(task, &proof, found.private)?
        .context("the task has no approval")?;
    if report.state == ProofState::Expired {
        bail!(
            "the check of '{run}' expired, so the user has not seen the current result: run `vesapa-galaxy check {run} --task-ref {task}` again"
        );
    }
    let reviews = repo.reviews(task, run)?;
    let when = utc_now_rfc3339();
    let mut accepted = Vec::new();
    for id in ids {
        let item = report
            .items
            .iter()
            .find(|item| item.id == *id && item.status == ItemStatus::WaitsForUser)
            .with_context(|| {
                format!("'{id}' is not waiting for the user in the check of '{run}'")
            })?;
        accepted.push(format!("{id} {}", one_line(&item.text)));
        let finding = id
            .strip_prefix('E')
            .and_then(|number| number.parse::<usize>().ok())
            .and_then(|number| proof.findings.get(number.checked_sub(1)?));
        let remark = id
            .strip_prefix('V')
            .and_then(|number| number.parse::<usize>().ok())
            .and_then(|number| proof::serious_remarks(&reviews).nth(number.checked_sub(1)?));
        approval.accepted.push(match (finding, remark) {
            (Some(finding), _) => Accepted::Finding {
                run: run.to_string(),
                finding: finding.clone(),
                quote: quote.clone(),
                accepted_at: when.clone(),
            },
            (None, Some((_, remark))) => Accepted::Remark {
                run: run.to_string(),
                remark: remark.clone(),
                quote: quote.clone(),
                accepted_at: when.clone(),
            },
            (None, None) if id == ROUNDS_ID => Accepted::Round {
                run: run.to_string(),
                failed: review::failed_rounds(&reviews),
                quote: quote.clone(),
                accepted_at: when.clone(),
            },
            (None, None) => Accepted::Criterion {
                criterion: contract
                    .criteria
                    .iter()
                    .find(|criterion| criterion.id == *id)
                    .with_context(|| format!("'{id}' is not a criterion of '{task}'"))?
                    .clone(),
                commit: proof.commit.clone(),
                quote: quote.clone(),
                accepted_at: when.clone(),
            },
        });
    }
    let entry = format!(
        "accepted in run `{run}`, commit `{}`: {}. User: \"{quote}\"",
        proof::short(&proof.commit),
        accepted.join("; ")
    );
    let message = format!("docs(galaxy): record what was accepted in {task}");
    save_approval(repo, found, text, &approval, (&when, &entry), &message)
}

pub fn task_status(paths: &Paths, args: &TaskStatusArgs) -> Result<StatusOutput> {
    let repo = TaskRepo::resolve(paths, &args.repo)?;
    let unproven = repo.unproven()?;
    if let Some(name) = &args.name {
        validate_slug(name)?;
        let found = repo.find(name)?.with_context(|| {
            format!(
                "task '{name}' not found: {} does not exist",
                repo.file(name, false, false).display()
            )
        })?;
        return Ok(StatusOutput {
            tasks: vec![repo.output(&found, None)?],
            unproven,
        });
    }

    let mut outputs = Vec::new();
    for private in [false, true] {
        let folder = repo.base(private).join("tasks");
        if !exists_without_links(&repo.base(private), &folder)? {
            continue;
        }
        let entries = fs::read_dir(&folder)
            .with_context(|| format!("failed to read {}", folder.display()))?;
        for entry in entries {
            let file = entry
                .with_context(|| format!("failed to read {}", folder.display()))?
                .path();
            let is_log = file.extension().is_some_and(|ext| ext == "md")
                && file
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| validate_slug(stem).is_ok());
            if is_log && exists_without_links(&folder, &file)? {
                let found = FoundLog {
                    file,
                    private,
                    archived: false,
                };
                outputs.push(repo.output(&found, None)?);
            }
        }
    }
    outputs.sort_by(|a, b| a.contract.task.cmp(&b.contract.task));
    Ok(StatusOutput {
        tasks: outputs,
        unproven,
    })
}

pub fn finish_task(paths: &Paths, args: &TaskDoneArgs) -> Result<TaskOutput> {
    refuse_runs(&args.hc_bin, "archive a task")?;
    let repo = TaskRepo::resolve(paths, &args.repo)?;
    let _lock = repo.lock(paths)?;
    let found = repo.find_open(&args.name)?;
    let (text, contract) = read_log(&found.file)?;
    match repo.state(&contract)? {
        TaskState::Approved => {}
        state => bail!(
            "refusing to archive '{}': it is {}, not approved; run `vesapa-galaxy task approve {}` first",
            args.name,
            state.as_str(),
            args.name
        ),
    }
    let target = FoundLog {
        file: repo.file(&args.name, found.private, true),
        private: found.private,
        archived: true,
    };
    if !found.private {
        repo.check_can_commit()?;
    }
    let reports = repo.reports(&args.name, found.private)?;
    let updated = add_log_entry(
        &fill_proof(&text, &proof::render_section(&reports)),
        &utc_now_rfc3339(),
        &describe_end(&contract, &reports, &repo.landed(&args.name)?),
    );
    write_log(&target.file, &updated)?;
    fs::remove_file(&found.file)
        .with_context(|| format!("failed to remove {}", found.file.display()))?;
    let commit = if found.private {
        None
    } else {
        let message = format!("docs(galaxy): archive {}", args.name);
        match repo.commit(&[&found.file, &target.file], &message) {
            Ok(commit) => Some(commit),
            Err(err) => {
                write_log(&found.file, &text)?;
                let _ = fs::remove_file(&target.file);
                return Err(err).context("the task was not archived");
            }
        }
    };
    repo.output(&target, commit)
}

pub fn format_task(output: &TaskOutput) -> String {
    let contract = &output.contract;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}  {}  ({})",
        contract.task,
        output.state.as_str(),
        describe_weight(contract)
    );
    let _ = writeln!(out, "  file:    {}", output.file.display());
    if let Some(commit) = &output.commit {
        let _ = writeln!(out, "  commit:  {commit}");
    }
    for criterion in &contract.criteria {
        let _ = writeln!(out, "  {}  {}", criterion.id, criterion.text);
        if let Some(run) = &criterion.run {
            let _ = writeln!(out, "      $ {run}");
        }
    }
    for slice in &contract.slices {
        let _ = writeln!(out, "  {}  covers {}", slice.id, slice.covers.join(", "));
    }
    for landing in &output.landed {
        let _ = writeln!(
            out,
            "  landed:  {}, commit {}, in {} as {}",
            landing.run,
            proof::short(&landing.commit),
            landing.branch,
            proof::short(&landing.merge)
        );
    }
    for report in &output.proofs {
        let _ = write!(out, "\n{}", proof::format_proof(report));
    }
    out
}

fn format_task_table(outputs: &[TaskOutput]) -> String {
    if outputs.is_empty() {
        return "No open tasks\n".to_string();
    }
    let mut out = format!("{:<32}  {:<8}  WEIGHT\n", "TASK", "STATE");
    for output in outputs {
        let _ = writeln!(
            out,
            "{:<32}  {:<8}  {}",
            output.contract.task,
            output.state.as_str(),
            describe_weight(&output.contract)
        );
    }
    out
}

/// `task status`: `one` shows the task in full instead of in a table.
pub fn format_status(status: &StatusOutput, one: bool) -> String {
    const SHOWN: usize = 10;
    let mut out = if one {
        status.tasks.iter().map(format_task).collect()
    } else {
        format_task_table(&status.tasks)
    };
    let unproven = &status.unproven;
    if !unproven.is_empty() {
        let _ = writeln!(
            out,
            "\nIn the branch of the main checkout without proof, and not pushed yet:"
        );
    }
    for commit in unproven.iter().take(SHOWN) {
        let _ = writeln!(
            out,
            "  {}  {}",
            proof::short(&commit.commit),
            commit.subject
        );
    }
    if unproven.len() > SHOWN {
        let _ = writeln!(out, "  and {} more", unproven.len() - SHOWN);
    }
    out
}

/// Runs do their part of a task; its log belongs to Central and the user.
pub(crate) fn refuse_runs(hc_bin: &str, action: &str) -> Result<()> {
    if let Caller::Run(run) = guard::resolve_caller(&HcClient::new(hc_bin.to_string()))? {
        bail!(
            "refusing to {action}: this terminal is the run '{}', and only Central or the user may do it",
            run.slug
        );
    }
    Ok(())
}

/// Whether `path` exists, refusing a symbolic link in it or in any folder from `base` down.
fn exists_without_links(base: &Path, path: &Path) -> Result<bool> {
    let below: Vec<&Path> = path
        .ancestors()
        .take_while(|part| part.starts_with(base))
        .collect();
    for part in below.into_iter().rev() {
        match fs::symlink_metadata(part) {
            Ok(meta) if meta.file_type().is_symlink() => {
                bail!("refusing to use a symbolic link: {}", part.display())
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(err) => {
                return Err(err).with_context(|| format!("failed to inspect {}", part.display()));
            }
        }
    }
    Ok(true)
}

/// Its callers have already looked for links with `find`.
fn write_log(file: &Path, text: &str) -> Result<()> {
    let folder = file.parent().context("a log needs a folder")?;
    if let Some(base) = folder.parent() {
        exists_without_links(base, folder)?;
    }
    fs::create_dir_all(folder).with_context(|| format!("failed to create {}", folder.display()))?;
    // Written apart and renamed, so nobody reads half a log
    let part = folder.join(format!(".log.tmp.{}", std::process::id()));
    fs::write(&part, text)
        .and_then(|()| fs::rename(&part, file))
        .inspect_err(|_| {
            let _ = fs::remove_file(&part);
        })
        .with_context(|| format!("failed to write {}", file.display()))
}

fn read_log(file: &Path) -> Result<(String, Contract)> {
    let text =
        fs::read_to_string(file).with_context(|| format!("failed to read {}", file.display()))?;
    let contract = parse_log(file, &text)?;
    Ok((text, contract))
}

/// Splits a log in its contract and its Markdown.
pub(crate) fn split_log<'a>(file: &Path, text: &'a str) -> Result<(&'a str, &'a str)> {
    text.strip_prefix("+++\n")
        .and_then(|rest| rest.split_once("\n+++\n"))
        .with_context(|| {
            format!(
                "{}: line 1: a log starts with its criteria between two `{FENCE}` lines",
                file.display()
            )
        })
}

fn parse_log(file: &Path, text: &str) -> Result<Contract> {
    let (front, _) = split_log(file, text)?;
    // The empty line stands for the first fence, so that the line of an error is that of the file
    let contract: Contract = toml::from_str(&format!("\n{front}"))
        .with_context(|| format!("failed to read the criteria of {}", file.display()))?;
    // Points to the last line that has `value`: with a repeated one, that is the wrong one
    let refuse = |value: &str, problem: String| -> anyhow::Error {
        let line = front
            .lines()
            .enumerate()
            .filter(|(_, line)| line.contains(&format!("\"{value}\"")))
            .last()
            .map_or(1, |(index, _)| index + 2);
        anyhow::anyhow!("{}: line {line}: {problem}", file.display())
    };

    if file.file_stem().and_then(|stem| stem.to_str()) != Some(contract.task.as_str()) {
        return Err(refuse(
            &contract.task,
            format!(
                "task '{}' does not match the name of the file",
                contract.task
            ),
        ));
    }
    if contract.risk.iter().any(|risk| one_line(risk).is_empty()) {
        return Err(refuse("", "a risk is empty".to_string()));
    }
    let mut criteria = HashSet::new();
    for criterion in &contract.criteria {
        let id = &criterion.id;
        if !is_numbered(id, 'C') {
            return Err(refuse(id, format!("criterion '{id}' is not C1, C2...")));
        }
        if !criteria.insert(id.as_str()) {
            return Err(refuse(id, format!("criterion '{id}' is repeated")));
        }
        if criterion.text.trim().is_empty() {
            return Err(refuse(id, format!("criterion '{id}' has no text")));
        }
        let has_command = criterion
            .run
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty());
        if criterion.kind == CriterionKind::Command && !has_command {
            return Err(refuse(
                id,
                format!("criterion '{id}' needs a command in `run`"),
            ));
        }
        if criterion.kind != CriterionKind::Command
            && (criterion.run.is_some() || criterion.fails_before)
        {
            return Err(refuse(
                id,
                format!(
                    "criterion '{id}' has `run` or `fails_before`, which are only for kind = \"command\""
                ),
            ));
        }
    }
    let mut slices = HashSet::new();
    for slice in &contract.slices {
        let id = &slice.id;
        if !is_numbered(id, 'T') {
            return Err(refuse(id, format!("slice '{id}' is not T1, T2...")));
        }
        if !slices.insert(id.as_str()) {
            return Err(refuse(id, format!("slice '{id}' is repeated")));
        }
        if let Some(unknown) = slice.covers.iter().find(|c| !criteria.contains(c.as_str())) {
            return Err(refuse(
                unknown,
                format!("slice '{id}' covers '{unknown}', which is not a criterion"),
            ));
        }
        if let Some(bad) = slice.files.iter().find(|file| !is_inside_repo(file)) {
            return Err(refuse(
                bad,
                format!("slice '{id}' names '{bad}', which is not a path inside the repository"),
            ));
        }
    }
    Ok(contract)
}

/// What a log needs before anybody works on it.
fn check_complete(file: &Path, text: &str, contract: &Contract) -> Result<()> {
    let name = file.display();
    if contract.criteria.is_empty() {
        bail!("{name}: it has no criteria yet");
    }
    if let Some(orphan) = contract
        .criteria
        .iter()
        .find(|c| !contract.slices.iter().any(|s| s.covers.contains(&c.id)))
    {
        bail!("{name}: no slice covers criterion '{}'", orphan.id);
    }
    if let Some(empty) = contract.slices.iter().find(|s| s.covers.is_empty()) {
        bail!("{name}: slice '{}' covers no criterion", empty.id);
    }
    let is_human = |id: &String| {
        let criterion = contract.criteria.iter().find(|c| c.id == *id);
        criterion.is_some_and(|c| c.kind == CriterionKind::Human)
    };
    if !contract.risk.is_empty()
        && let Some(slice) = contract
            .slices
            .iter()
            .find(|s| s.covers.iter().all(is_human))
    {
        bail!(
            "{name}: the task has a risk, and a verifier has nothing to judge in slice '{}': add a criterion of kind \"review\"",
            slice.id
        );
    }
    let (_, body) = split_log(file, text)?;
    let request = body
        .split_once("## Request\n")
        .map(|(_, rest)| rest.split("\n## ").next().unwrap_or_default());
    if request.is_none_or(|request| request.trim().is_empty()) {
        bail!("{name}: the section `## Request` is missing or empty");
    }
    Ok(())
}

fn is_numbered(id: &str, letter: char) -> bool {
    id.strip_prefix(letter).is_some_and(|number| {
        !number.is_empty() && number.len() <= 3 && number.bytes().all(|b| b.is_ascii_digit())
    })
}

/// Also for patterns such as `src/**/*.rs`. Git gives a meaning to `:` at the start.
pub(crate) fn is_inside_repo(path: &str) -> bool {
    !path.trim().is_empty()
        && !path.starts_with(':')
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn describe_weight(contract: &Contract) -> String {
    if contract.risk.is_empty() {
        contract.size.as_str().to_string()
    } else {
        format!(
            "{}, risk: {}",
            contract.size.as_str(),
            contract.risk.join(", ")
        )
    }
}

fn describe_changes(old: &Contract, new: &Contract) -> String {
    fn compare<T: PartialEq>(old: &[T], new: &[T], id: fn(&T) -> &str, out: &mut Vec<String>) {
        for item in new {
            match old.iter().find(|other| id(other) == id(item)) {
                None => out.push(format!("{} added", id(item))),
                Some(other) if other != item => out.push(format!("{} changed", id(item))),
                Some(_) => {}
            }
        }
        for item in old {
            if !new.iter().any(|other| id(other) == id(item)) {
                out.push(format!("{} removed", id(item)));
            }
        }
    }
    let mut changes = Vec::new();
    if old.size != new.size || old.risk != new.risk {
        changes.push(format!(
            "{} -> {}",
            describe_weight(old),
            describe_weight(new)
        ));
    }
    compare(&old.criteria, &new.criteria, |c| &c.id, &mut changes);
    compare(&old.slices, &new.slices, |s| &s.id, &mut changes);
    if changes.is_empty() {
        changes.push("order".to_string());
    }
    changes.join(", ")
}

fn render_new_log(contract: &Contract, request: &str) -> Result<String> {
    #[derive(Serialize)]
    struct Head<'a> {
        task: &'a str,
        size: TaskSize,
        risk: &'a [String],
    }
    let head = toml::to_string(&Head {
        task: &contract.task,
        size: contract.size,
        risk: &contract.risk,
    })
    .context("failed to write the head of the log")?;
    let quoted: Vec<String> = request
        .lines()
        .map(|line| format!("> {line}").trim_end().to_string())
        .collect();
    let large = if contract.size == TaskSize::Large {
        "## Design\n\n## Risks\n\n"
    } else {
        ""
    };
    Ok(format!(
        r#"{FENCE}
{head}
# kind: "command" (needs `run`), "review" (another agent judges it) or "human" (the user does).
# fails_before = true: its new test has to fail on the old code.
# [[criteria]]
# id = "C1"
# text = "The session expires after 24 hours"
# kind = "command"
# run = "cargo test session"

# [[slices]]
# id = "T1"
# covers = ["C1"]
# files = ["src/session.rs"]
{FENCE}
# {task}

## Request

{request}

## Out of scope

{large}## Proof

## Decisions

{LOG_HEADING}
"#,
        task = contract.task,
        request = quoted.join("\n"),
    ))
}

/// Adds a numbered entry at the end of `## Log`, which is created if it is missing.
fn add_log_entry(text: &str, when: &str, entry: &str) -> String {
    let heading = format!("\n{LOG_HEADING}\n");
    let (before, log, after) = match text.rfind(&heading) {
        Some(start) => {
            let (before, rest) = text.split_at(start + heading.len());
            let end = rest.find("\n## ").unwrap_or(rest.len());
            (before.to_string(), &rest[..end], &rest[end..])
        }
        None => (format!("{}\n{heading}", text.trim_end()), "", ""),
    };
    let number = log
        .lines()
        .filter_map(|line| line.strip_prefix("- **L")?.split_once("**")?.0.parse().ok())
        .max()
        .unwrap_or(0u32)
        + 1;
    let entries = log.trim();
    let gap = if entries.is_empty() { "" } else { "\n" };
    format!("{before}\n{entries}{gap}- **L{number}** ({when}): {entry}\n{after}")
}

/// Writes `section` as the whole `## Proof`, which only this program writes.
fn fill_proof(text: &str, section: &str) -> String {
    let heading = "\n## Proof\n";
    if section.is_empty() {
        return text.to_string();
    }
    match text.find(heading) {
        Some(start) => {
            let (before, rest) = text.split_at(start + heading.len());
            let end = rest.find("\n## ").unwrap_or(rest.len());
            format!("{before}\n{section}{}", &rest[end..])
        }
        None => format!("{}\n{heading}\n{section}", text.trim_end()),
    }
}

/// What the end of a log says about its criteria.
fn describe_end(contract: &Contract, reports: &[ProofReport], landed: &[Landing]) -> String {
    let proven = |id: &str| {
        reports
            .iter()
            .filter(|report| !matches!(report.state, ProofState::Failed | ProofState::Expired))
            .flat_map(|report| &report.items)
            .any(|item| item.id == id && item.status == ItemStatus::Passed)
    };
    let (yes, no): (Vec<&str>, Vec<&str>) = contract
        .criteria
        .iter()
        .map(|criterion| criterion.id.as_str())
        .partition(|id| proven(id));
    let mut end = match (yes.is_empty(), no.is_empty()) {
        (true, _) => "archived. Nothing here was proven by vesapa-galaxy".to_string(),
        (false, true) => format!("archived. Passed in vesapa-galaxy: {}", yes.join(", ")),
        (false, false) => format!(
            "archived. Passed in vesapa-galaxy: {}. Not proven: {}",
            yes.join(", "),
            no.join(", ")
        ),
    };
    if !landed.is_empty() {
        let runs: Vec<String> = landed
            .iter()
            .map(|landing| format!("`{}` as `{}`", landing.run, proof::short(&landing.merge)))
            .collect();
        let _ = write!(end, ". Landed: {}", runs.join(", "));
    }
    end
}

/// FNV-1a, because the hashes of the standard library may change between versions.
pub(crate) fn fnv1a(path: &Path) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str()
        .as_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_log_entries_are_numbered_and_stay_in_their_section() {
        let text = "x\n\n## Log\n\n## Later\n\nkept\n";
        let one = add_log_entry(text, "now", "first");
        let two = add_log_entry(&one, "now", "second");
        assert_eq!(
            two,
            "x\n\n## Log\n\n- **L1** (now): first\n- **L2** (now): second\n\n## Later\n\nkept\n"
        );
        assert_eq!(
            add_log_entry("x\n", "now", "first"),
            "x\n\n## Log\n\n- **L1** (now): first\n"
        );
    }

    #[test]
    fn test_expected_files_stay_inside_the_repository() {
        for good in ["src/a.rs", "docs"] {
            assert!(is_inside_repo(good), "{good}");
        }
        for bad in ["", "/etc/passwd", "../x", "a/../../x", ":!src"] {
            assert!(!is_inside_repo(bad), "{bad}");
        }
    }
}
