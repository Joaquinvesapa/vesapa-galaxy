//! `overlap`: which live runs of a repository change the same files, and which would conflict.
//!
//! It only looks. Git reads the repository from an empty temporary folder, writes the objects of
//! its merges there, and takes no lock, so a worker that is committing does not notice. One thing
//! remains: when a merge gives an object that the repository already has, Git sets the date of that
//! file (or of its pack) to now, as any `git add` does. No option avoids it.

use crate::guard::{get_terminal, load_run_meta};
use crate::hc::HcClient;
use crate::lifecycle::{RunListEntry, list_runs};
use crate::paths::Paths;
use crate::spawn::{RoleKind, RunMeta, ensure_private_dir};
use crate::worktree::{canonical, git_stdout, has_own_git_dir, rev_parse_path};
use anyhow::{Context, Result, bail};
use clap::Args;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

/// The first Git with `merge-tree --write-tree`.
const MIN_GIT: (u32, u32) = (2, 38);
/// How many names a line of the text holds; `--json` has them all.
const SHOWN_CONFLICTS: usize = 10;
const SHOWN_SHARED: usize = 5;
const SHOWN_CLEAN: usize = 8;

#[derive(Debug, Clone, Args)]
pub struct OverlapArgs {
    /// Only these runs: one is compared with every other run of its repository, several among them
    #[arg(value_name = "SLUG")]
    pub slugs: Vec<String>,

    /// Only the repository of this folder. Default: every one with two or more live runs
    #[arg(long)]
    pub repo: Option<PathBuf>,

    /// Output structured JSON, with every file
    #[arg(long)]
    pub json: bool,

    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Overlap {
    pub repositories: Vec<RepoOverlap>,
    /// Live runs whose repository is gone or cannot be known.
    pub unplaced: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RepoOverlap {
    pub repo_name: String,
    pub repo_root: PathBuf,
    /// What to know about the branch where the runs land.
    pub notes: Vec<String>,
    pub runs: Vec<RunOverlap>,
    pub pairs: Vec<PairOverlap>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RunOverlap {
    pub slug: String,
    /// The one checked out now, which may not be the one that the run started with.
    pub branch: Option<String>,
    pub head: Option<String>,
    pub uncommitted: Vec<String>,
    /// Why it is in no pair.
    pub left_out: Option<String>,
    pub landing: Option<Landing>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Landing {
    pub branch: String,
    pub behind: usize,
    pub ahead: usize,
    #[serde(flatten)]
    pub comparison: Comparison,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PairOverlap {
    pub runs: [String; 2],
    #[serde(flatten)]
    pub comparison: Comparison,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct Comparison {
    /// The commit that both left.
    pub base: Option<String>,
    /// Files that both changed since the base, committed or not.
    pub shared: Vec<SharedFile>,
    /// What a merge of the commits says; `None` if it could not be tried.
    pub would_conflict: Option<bool>,
    pub conflicts: Vec<Conflict>,
    /// Why it could not be tried.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SharedFile {
    pub path: String,
    /// The runs that did not commit it yet: that part was not compared.
    pub uncommitted_in: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct Conflict {
    pub path: String,
    /// As Git calls them: `contents`, `modify/delete`, `rename/delete`...
    pub kinds: Vec<String>,
    /// Other names of the same file, such as the one before a rename.
    pub other_paths: Vec<String>,
}

type Files = BTreeSet<Vec<u8>>;

/// The folder where Git works: empty, private, and deleted on the way out.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!(
            "vesapa-galaxy-overlap-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
        let scratch = Self(dir);
        ensure_private_dir(&scratch.0)?;
        for name in ["objects", "work"] {
            ensure_private_dir(&scratch.0.join(name))?;
        }
        Ok(scratch)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A repository read through its common git directory, never from a worktree.
struct Repo<'a> {
    git_dir: &'a Path,
    scratch: &'a Scratch,
}

/// One side of a comparison.
struct Side<'a> {
    name: &'a str,
    head: &'a str,
    dirty: &'a Files,
}

impl Repo<'_> {
    /// Runs git with its working folder and its new objects in the scratch folder. A merge driver
    /// of the user writes its files in the working folder. `attributes` names the commit whose
    /// `.gitattributes` count (older versions of Git than 2.41 ignore it).
    fn output(&self, attributes: Option<&str>, args: &[&str]) -> Result<Output> {
        let work = self.scratch.0.join("work");
        let mut cmd = Command::new("git");
        cmd.arg("--git-dir")
            .arg(self.git_dir)
            .args(args)
            .current_dir(&work)
            .env("GIT_WORK_TREE", &work)
            .env("GIT_OBJECT_DIRECTORY", self.scratch.0.join("objects"))
            .env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                quote_alternate(&self.git_dir.join("objects")),
            )
            .env("GIT_OPTIONAL_LOCKS", "0")
            // A partial clone would download what it lacks
            .env("GIT_NO_LAZY_FETCH", "1");
        if let Some(commit) = attributes {
            cmd.env("GIT_ATTR_SOURCE", commit);
        }
        cmd.output().with_context(|| {
            format!(
                "failed to run `git {}` in {}",
                args.join(" "),
                self.git_dir.display()
            )
        })
    }

    fn failed(&self, args: &[&str], output: &Output) -> anyhow::Error {
        anyhow::anyhow!(
            "`git --git-dir {} {}` failed: {}",
            self.git_dir.display(),
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }

    fn stdout(&self, args: &[&str]) -> Result<Vec<u8>> {
        let output = self.output(None, args)?;
        match output.status.success() {
            true => Ok(output.stdout),
            false => Err(self.failed(args, &output)),
        }
    }

    fn text(&self, args: &[&str]) -> Result<String> {
        self.stdout(args)
            .map(|out| String::from_utf8_lossy(&out).trim().to_string())
    }

    /// The commit of a full ref name, if there is one.
    fn tip(&self, full_ref: &str) -> Option<String> {
        let commit = format!("{full_ref}^{{commit}}");
        self.text(&["rev-parse", "--verify", "--end-of-options", &commit])
            .ok()
    }

    /// Commits that only `a` has, and that only `b` has.
    fn apart(&self, a: &str, b: &str) -> Result<(usize, usize)> {
        let range = format!("{a}...{b}");
        let args = ["rev-list", "--left-right", "--count", &range];
        let text = self.text(&args)?;
        text.split_once('\t')
            .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
            .with_context(|| format!("`git {}` answered `{text}`", args.join(" ")))
    }

    /// Both names of a renamed file count as changed.
    fn changed(&self, base: &str, head: &str) -> Result<Files> {
        let args = [
            "diff-tree",
            "-r",
            "-z",
            "--name-only",
            "--no-renames",
            base,
            head,
        ];
        Ok(nul_separated(&self.stdout(&args)?))
    }

    fn compare(&self, a: &Side, b: &Side) -> Comparison {
        let mut found = Comparison::default();
        if let Err(err) = self.try_compare(a, b, &mut found) {
            found.error = Some(format!("{err:#}"));
        }
        found
    }

    fn try_compare(&self, a: &Side, b: &Side, found: &mut Comparison) -> Result<()> {
        let args = ["merge-base", a.head, b.head];
        let output = self.output(None, &args)?;
        let base = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if output.status.code() == Some(1) && base.is_empty() {
            bail!("they have no commit in common");
        }
        if !output.status.success() {
            return Err(self.failed(&args, &output));
        }
        found.base = Some(base.clone());

        let mut changed = Vec::new();
        for side in [a, b] {
            let mut files = self.changed(&base, side.head)?;
            files.extend(side.dirty.iter().cloned());
            changed.push(files);
        }
        found.shared = changed[0]
            .intersection(&changed[1])
            .map(|path| SharedFile {
                path: lossy(path),
                uncommitted_in: [a, b]
                    .iter()
                    .filter(|side| side.dirty.contains(path))
                    .map(|side| side.name.to_string())
                    .collect(),
            })
            .collect();

        let args = [
            "merge-tree",
            "--write-tree",
            "-z",
            "--name-only",
            "--messages",
            a.head,
            b.head,
        ];
        let output = self.output(Some(a.head), &args)?;
        match output.status.code() {
            Some(0) => found.would_conflict = Some(false),
            Some(1) => {
                found.would_conflict = Some(true);
                found.conflicts = parse_conflicts(&output.stdout);
            }
            _ => return Err(self.failed(&args, &output)),
        }
        Ok(())
    }

    /// Where a branch lands for real: its upstream, if what is already fetched is ahead of it.
    fn or_upstream(&self, branch: &str, notes: &mut Vec<String>) -> Option<(String, String)> {
        let full_ref = format!("refs/heads/{branch}");
        let tip = self.tip(&full_ref)?;
        let local = (branch.to_string(), tip.clone());
        let upstream = self
            .text(&[
                "for-each-ref",
                "--format=%(upstream) %(upstream:short)",
                &full_ref,
            ])
            .unwrap_or_default();
        // An upstream may also be another local branch, where nobody lands by a pull request
        let Some((full, short)) = upstream
            .split_once(' ')
            .filter(|(full, _)| full.starts_with("refs/remotes/"))
        else {
            return Some(local);
        };
        let Some(upstream) = self.tip(full) else {
            return Some(local);
        };
        match self.apart(&tip, &upstream) {
            Ok((0, 1..)) => Some((short.to_string(), upstream)),
            Ok((1.., 1..)) => {
                let note = format!("{branch} and {short} have diverged: compared with {branch}");
                if !notes.contains(&note) {
                    notes.push(note);
                }
                Some(local)
            }
            _ => Some(local),
        }
    }
}

/// A path as `GIT_ALTERNATE_OBJECT_DIRECTORIES` takes it, which separates them with `:`.
fn quote_alternate(path: &Path) -> OsString {
    let mut quoted = b"\"".to_vec();
    for &byte in path.as_os_str().as_bytes() {
        match byte {
            b'"' | b'\\' => quoted.extend([b'\\', byte]),
            b'\n' => quoted.extend(b"\\n"),
            _ => quoted.push(byte),
        }
    }
    quoted.push(b'"');
    OsString::from_vec(quoted)
}

fn nul_separated(raw: &[u8]) -> Files {
    raw.split(|&b| b == 0)
        .filter(|path| !path.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

fn lossy(path: &[u8]) -> String {
    String::from_utf8_lossy(path).into_owned()
}

/// Reads `merge-tree -z --name-only --messages`: the tree, the files in conflict, an empty field,
/// and messages made of a count, that many paths, a type and a text.
fn parse_conflicts(raw: &[u8]) -> Vec<Conflict> {
    let mut fields = raw.split(|&b| b == 0).skip(1);
    let mut found: Vec<Conflict> = fields
        .by_ref()
        .take_while(|path| !path.is_empty())
        .map(|path| Conflict {
            path: lossy(path),
            ..Conflict::default()
        })
        .collect();
    // Some conflicts of folders leave no file in conflict: then the messages name them
    let only_messages = found.is_empty();
    while let Some(count) = fields
        .next()
        .and_then(|count| std::str::from_utf8(count).ok()?.parse::<usize>().ok())
    {
        let paths: Vec<String> = fields.by_ref().take(count).map(lossy).collect();
        let (Some(kind), Some(_text)) = (fields.next().map(lossy), fields.next()) else {
            break;
        };
        let Some(kind) = kind.strip_prefix("CONFLICT") else {
            continue;
        };
        let kind = kind.trim().trim_matches(['(', ')']).to_string();
        if only_messages {
            for path in &paths {
                if !found.iter().any(|c| c.path == *path) {
                    found.push(Conflict {
                        path: path.clone(),
                        ..Conflict::default()
                    });
                }
            }
        }
        for conflict in found.iter_mut().filter(|c| paths.contains(&c.path)) {
            if !conflict.kinds.contains(&kind) {
                conflict.kinds.push(kind.clone());
            }
            for path in &paths {
                if *path != conflict.path && !conflict.other_paths.contains(path) {
                    conflict.other_paths.push(path.clone());
                }
            }
        }
    }
    found
}

/// The version in `git version 2.38.1 (something)`.
fn parse_git_version(text: &str) -> Option<(u32, u32)> {
    let mut numbers = text.split_whitespace().nth(2)?.split('.');
    Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
}

fn check_git_version() -> Result<()> {
    let output = Command::new("git")
        .arg("--version")
        .output()
        .context("failed to run `git --version`")?;
    let text = String::from_utf8_lossy(&output.stdout);
    // An answer that nobody expected is no reason to stop
    if parse_git_version(&text).is_some_and(|version| version < MIN_GIT) {
        bail!(
            "`vesapa-galaxy overlap` needs Git {}.{} or later, for `git merge-tree --write-tree`, and this is `{}`",
            MIN_GIT.0,
            MIN_GIT.1,
            text.trim()
        );
    }
    Ok(())
}

/// What a git directory is in the middle of.
fn unfinished(git_dir: &Path) -> Option<&'static str> {
    [
        ("rebase-merge", "a rebase"),
        ("rebase-apply", "a rebase"),
        ("MERGE_HEAD", "a merge"),
        ("CHERRY_PICK_HEAD", "a cherry-pick"),
        ("REVERT_HEAD", "a revert"),
    ]
    .into_iter()
    .find(|(name, _)| git_dir.join(name).exists())
    .map(|(_, operation)| operation)
}

/// The branch that `checkout` is on.
fn current_branch(checkout: &Path) -> Option<String> {
    let out = git_stdout(checkout, &["symbolic-ref", "--quiet", "HEAD"]).ok()?;
    let name = String::from_utf8_lossy(&out).trim().to_string();
    name.strip_prefix("refs/heads/").map(str::to_string)
}

/// The branch that a rebase in `git_dir` will move when it ends.
fn branch_in_rebase(git_dir: &Path) -> Option<String> {
    ["rebase-merge", "rebase-apply"].iter().find_map(|dir| {
        let name = fs::read_to_string(git_dir.join(dir).join("head-name")).ok()?;
        name.trim().strip_prefix("refs/heads/").map(str::to_string)
    })
}

/// A live run, with what says where it belongs.
struct Run {
    entry: RunListEntry,
    meta: Option<RunMeta>,
    reviews: Option<String>,
}

impl Run {
    fn load(paths: &Paths, hc: &HcClient, entry: RunListEntry) -> Self {
        let meta = paths
            .run_dir(&entry.slug)
            .ok()
            .and_then(|dir| load_run_meta(paths, &dir).ok().flatten());
        let reviews = match (&meta, entry.hc_address.as_deref()) {
            (Some(meta), _) => meta.reviews.clone(),
            (None, Some(address)) => get_terminal(hc, address)
                .ok()
                .flatten()
                .and_then(|detail| detail.labels.get("reviews").cloned()),
            (None, None) => None,
        };
        Self {
            entry,
            meta,
            reviews,
        }
    }

    /// The common git directory of its repository.
    fn repository(&self) -> Option<PathBuf> {
        let root = self.meta.as_ref().map(|m| m.repo_root.as_path());
        [root, self.entry.worktree.as_deref()]
            .into_iter()
            .flatten()
            .find_map(|dir| rev_parse_path(dir, "--git-common-dir").ok())
    }

    /// Verifiers and designers have nothing to land.
    fn never_lands(&self) -> Option<String> {
        let is = |role: RoleKind| self.entry.role.as_deref() == Some(role.as_str());
        if let Some(reviewed) = self.reviews.as_deref() {
            return Some(format!("verifier of {reviewed}"));
        }
        if is(RoleKind::Verifier) {
            return Some("verifier".to_string());
        }
        is(RoleKind::Designer).then(|| "designer".to_string())
    }
}

/// What a worktree holds now.
struct Work {
    branch: String,
    head: String,
    dirty: Files,
}

impl Work {
    fn side<'a>(&'a self, name: &'a str) -> Side<'a> {
        Side {
            name,
            head: &self.head,
            dirty: &self.dirty,
        }
    }
}

/// Reads a worktree, or says why it cannot be compared.
fn inspect(worktree: Option<&Path>, common: &Path) -> std::result::Result<Work, String> {
    let foreign = || "its folder is not a worktree of this repository".to_string();
    let worktree = worktree.ok_or("its worktree is not known")?;
    if !worktree.is_dir() {
        return Err("its worktree is gone".to_string());
    }
    if !has_own_git_dir(worktree)
        || !rev_parse_path(worktree, "--git-common-dir").is_ok_and(|dir| dir == common)
    {
        return Err(foreign());
    }
    let git_dir = rev_parse_path(worktree, "--git-dir").map_err(|_| foreign())?;
    if let Some(operation) = unfinished(&git_dir) {
        return Err(format!("in the middle of {operation}"));
    }
    // Before the commit: what is committed meanwhile counts twice, and not never
    let dirty = uncommitted(worktree).map_err(|err| format!("{err:#}"))?;
    let branch = current_branch(worktree).ok_or("detached HEAD")?;
    let head = git_stdout(worktree, &["rev-parse", "--verify", "--quiet", "HEAD"])
        .map_err(|_| "its branch has no commits")?;
    Ok(Work {
        branch,
        head: lossy(head.trim_ascii()),
        dirty,
    })
}

/// Files that are not committed, new ones included. Without the optional locks, since `status`
/// writes the index otherwise, and without starting a monitor of the file system.
fn uncommitted(worktree: &Path) -> Result<Files> {
    let out = git_stdout(
        worktree,
        &[
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?;
    // Two letters and a space go before each path
    Ok(out
        .split(|&b| b == 0)
        .filter_map(|record| record.get(3..))
        .map(<[u8]>::to_vec)
        .collect())
}

/// The branch of the main checkout, where a run without a leader lands, or else `main` or `master`.
fn main_landing(repo: &Repo, root: &Path, notes: &mut Vec<String>) -> Option<(String, String)> {
    let git_dir = rev_parse_path(root, "--git-dir").ok();
    let operation = git_dir.as_deref().and_then(unfinished);
    let checked_out =
        current_branch(root).or_else(|| git_dir.as_deref().and_then(branch_in_rebase));
    let landing = checked_out
        .into_iter()
        .chain(["main".to_string(), "master".to_string()])
        .find_map(|branch| repo.or_upstream(&branch, notes));
    match (&landing, operation) {
        (Some((branch, _)), Some(operation)) => notes.push(format!(
            "the main checkout is in the middle of {operation}: compared with the last commit of {branch}"
        )),
        (None, _) => notes.push(
            "the main checkout is on no branch with commits, and there is no main or master: not compared with where the runs land"
                .to_string(),
        ),
        _ => {}
    }
    landing
}

/// The branch of the leader that started a run, if it is of the same repository.
fn leader_landing(
    paths: &Paths,
    repo: &Repo,
    run: &Run,
    notes: &mut Vec<String>,
) -> Option<(String, String)> {
    let meta = run.meta.as_ref()?;
    let leader = meta.parent_run.as_ref()?.as_ref()?;
    let leader = load_run_meta(paths, &paths.run_dir(leader).ok()?).ok()??;
    (leader.repo_root == meta.repo_root)
        .then(|| repo.or_upstream(&leader.branch, notes))
        .flatten()
}

/// Compares the live runs of each repository, in pairs and with the branch where they land.
pub fn overlap(paths: &Paths, hc: &HcClient, args: &OverlapArgs) -> Result<Overlap> {
    check_git_version()?;
    let wanted_repo = args
        .repo
        .as_deref()
        .map(|dir| {
            rev_parse_path(dir, "--git-common-dir")
                .with_context(|| format!("--repo {} is not a Git repository", dir.display()))
        })
        .transpose()?;

    let mut unplaced = Vec::new();
    let mut groups: BTreeMap<PathBuf, Vec<Run>> = BTreeMap::new();
    for entry in list_runs(paths, hc, false)? {
        let run = Run::load(paths, hc, entry);
        match run.repository() {
            Some(common) => groups.entry(common).or_default().push(run),
            None => unplaced.push(run.entry.slug),
        }
    }
    if let Some(wanted) = &wanted_repo {
        groups.retain(|common, _| common == wanted);
    }
    let names: BTreeSet<&str> = args.slugs.iter().map(String::as_str).collect();
    for name in &names {
        if !groups.values().flatten().any(|r| r.entry.slug == *name) {
            let place = match &args.repo {
                Some(dir) => format!(" in {}", dir.display()),
                None => " in a repository that can be read".to_string(),
            };
            bail!("there is no live run '{name}'{place}: `vesapa-galaxy ls` lists them");
        }
    }
    if names.is_empty() && wanted_repo.is_none() {
        groups.retain(|_, runs| runs.len() > 1);
    } else {
        groups.retain(|_, runs| {
            names.is_empty() || runs.iter().any(|r| names.contains(r.entry.slug.as_str()))
        });
        unplaced.clear();
    }

    let scratch = Scratch::new()?;
    let repositories = groups
        .iter()
        .map(|(common, runs)| {
            let repo = Repo {
                git_dir: common,
                scratch: &scratch,
            };
            compare_runs(paths, &repo, runs, &names)
        })
        .collect();
    Ok(Overlap {
        repositories,
        unplaced,
    })
}

fn compare_runs(paths: &Paths, repo: &Repo, runs: &[Run], names: &BTreeSet<&str>) -> RepoOverlap {
    let meta = runs.iter().find_map(|r| r.meta.as_ref());
    let root = match meta {
        Some(meta) => canonical(&meta.repo_root),
        None if repo.git_dir.file_name() == Some(OsStr::new(".git")) => {
            repo.git_dir.parent().unwrap_or(repo.git_dir).to_path_buf()
        }
        None => repo.git_dir.to_path_buf(),
    };
    let mut notes = Vec::new();
    let main = main_landing(repo, &root, &mut notes);

    let mut seen = Vec::new();
    let mut works = Vec::new();
    for run in runs {
        let slug = run.entry.slug.as_str();
        let named = names.is_empty() || names.contains(slug);
        // With one name, the others are there to be compared with it
        if !named && names.len() > 1 {
            continue;
        }
        let mut row = RunOverlap {
            slug: slug.to_string(),
            branch: run.entry.branch.clone(),
            head: None,
            uncommitted: Vec::new(),
            left_out: run.never_lands(),
            landing: None,
        };
        if row.left_out.is_none() {
            match inspect(run.entry.worktree.as_deref(), repo.git_dir) {
                Err(reason) => row.left_out = Some(reason),
                Ok(work) => {
                    row.branch = Some(work.branch.clone());
                    row.head = Some(work.head.clone());
                    row.uncommitted = work.dirty.iter().map(|path| lossy(path)).collect();
                    let landing = leader_landing(paths, repo, run, &mut notes).or(main.clone());
                    let has_commits = match &landing {
                        Some((branch, tip)) => {
                            let (behind, ahead) = match repo.apart(tip, &work.head) {
                                Ok(counts) => counts,
                                Err(err) => {
                                    row.left_out = Some(format!("{err:#}"));
                                    seen.push(row);
                                    continue;
                                }
                            };
                            row.landing = named.then(|| Landing {
                                branch: branch.clone(),
                                behind,
                                ahead,
                                comparison: repo.compare(
                                    &Side {
                                        name: branch,
                                        head: tip,
                                        dirty: &Files::new(),
                                    },
                                    &work.side(slug),
                                ),
                            });
                            ahead > 0
                        }
                        None => {
                            let start = run.meta.as_ref().and_then(|m| m.base_commit.as_ref());
                            start != Some(&work.head)
                        }
                    };
                    if has_commits || !work.dirty.is_empty() {
                        works.push((slug, work));
                    } else {
                        let place = landing.map_or("its start".to_string(), |(branch, _)| branch);
                        row.left_out = Some(format!("nothing that {place} does not have"));
                    }
                }
            }
        }
        seen.push(row);
    }

    let mut pairs = Vec::new();
    for (i, (a, work_a)) in works.iter().enumerate() {
        for (b, work_b) in &works[i + 1..] {
            if names.len() == 1 && !names.contains(a) && !names.contains(b) {
                continue;
            }
            pairs.push(PairOverlap {
                runs: [a.to_string(), b.to_string()],
                comparison: repo.compare(&work_a.side(a), &work_b.side(b)),
            });
        }
    }

    RepoOverlap {
        repo_name: meta.map_or_else(
            || {
                root.file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
            },
            |meta| meta.repo_name.clone(),
        ),
        repo_root: root,
        notes,
        runs: seen,
        pairs,
    }
}

/// A name chosen by somebody else, safe for a terminal.
fn shown(text: &str) -> String {
    match text.chars().any(char::is_control) {
        true => format!("{text:?}"),
        false => text.to_string(),
    }
}

/// The first `limit` of `items`, and how many more there are.
fn listed(items: &[String], limit: usize) -> String {
    let mut out = items[..items.len().min(limit)].join(", ");
    if items.len() > limit {
        let _ = write!(out, " and {} more", items.len() - limit);
    }
    out
}

fn conflict_list(found: &Comparison) -> String {
    let files: Vec<String> = found
        .conflicts
        .iter()
        .map(|conflict| {
            let kinds: Vec<&str> = conflict
                .kinds
                .iter()
                .map(String::as_str)
                .filter(|kind| *kind != "contents")
                .collect();
            match kinds.is_empty() {
                true => shown(&conflict.path),
                false => format!("{} ({})", shown(&conflict.path), kinds.join(", ")),
            }
        })
        .collect();
    let mut out = match files.is_empty() {
        true => "a conflict that Git ties to no file".to_string(),
        false => listed(&files, SHOWN_CONFLICTS),
    };
    let others: Vec<&SharedFile> = found
        .shared
        .iter()
        .filter(|file| {
            !found
                .conflicts
                .iter()
                .any(|c| c.path == file.path || c.other_paths.contains(&file.path))
        })
        .collect();
    if !others.is_empty() {
        let _ = write!(out, "; also share {}", shared_list(&others));
    }
    out
}

fn shared_list(files: &[&SharedFile]) -> String {
    // Those that nobody compared go first: they are what may still clash
    let mut files = files.to_vec();
    files.sort_by_key(|file| file.uncommitted_in.is_empty());
    let names: Vec<String> = files
        .iter()
        .map(|file| match file.uncommitted_in.is_empty() {
            true => shown(&file.path),
            false => format!(
                "{} (not compared: not committed in {})",
                shown(&file.path),
                file.uncommitted_in.join(" and ")
            ),
        })
        .collect();
    listed(&names, SHOWN_SHARED)
}

pub fn format_overlap(found: &Overlap, repo: Option<&Path>) -> String {
    if found.repositories.is_empty() {
        let mut out = match repo {
            Some(dir) => format!("No live runs in {}\n", dir.display()),
            None => "No repository has two or more live runs\n".to_string(),
        };
        write_unplaced(&mut out, &found.unplaced);
        return out;
    }
    let mut out = String::new();
    for (i, repo) in found.repositories.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        write_repo(&mut out, repo);
    }
    write_unplaced(&mut out, &found.unplaced);
    out
}

fn write_unplaced(out: &mut String, slugs: &[String]) {
    if !slugs.is_empty() {
        let slugs: Vec<String> = slugs.iter().map(|slug| shown(slug)).collect();
        let _ = writeln!(
            out,
            "Left out, of no repository that can be read: {}",
            slugs.join(", ")
        );
    }
}

fn write_repo(out: &mut String, repo: &RepoOverlap) {
    let root = shown(&repo.repo_root.to_string_lossy());
    let _ = writeln!(out, "{} ({root})", shown(&repo.repo_name));
    let landings = repo.runs.iter().filter_map(|run| {
        // What has nothing to land cannot clash there
        let landing = run.landing.as_ref().filter(|_| run.left_out.is_none())?;
        let title = format!("{} -> {}", shown(&run.slug), landing.branch);
        Some((title, &landing.comparison))
    });
    let pairs = repo.pairs.iter().map(|pair| {
        let title = format!("{} + {}", shown(&pair.runs[0]), shown(&pair.runs[1]));
        (title, &pair.comparison)
    });

    let (mut clash, mut share, mut failed, mut clean) = (vec![], vec![], vec![], vec![]);
    for (title, found) in pairs.chain(landings) {
        if found.would_conflict == Some(true) {
            clash.push(format!("{title}: {}", conflict_list(found)));
        } else if let Some(error) = &found.error {
            failed.push(format!("{title}: {}", error.trim()));
        } else if !found.shared.is_empty() {
            let files: Vec<&SharedFile> = found.shared.iter().collect();
            share.push(format!("{title}: {}", shared_list(&files)));
        } else {
            clean.push(title);
        }
    }
    for (heading, lines) in [
        ("Would conflict:", clash),
        ("Share files, without a conflict:", share),
        ("Could not be compared:", failed),
    ] {
        if !lines.is_empty() {
            let _ = writeln!(out, "{heading}");
            for line in lines {
                let _ = writeln!(out, "  {line}");
            }
        }
    }
    if !clean.is_empty() {
        let _ = writeln!(out, "Clean: {}", listed(&clean, SHOWN_CLEAN));
    }

    let mut behind: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for run in &repo.runs {
        if let Some(landing) = &run.landing {
            let runs = behind.entry(landing.branch.as_str()).or_default();
            if landing.behind > 0 {
                runs.push(format!("{} {}", shown(&run.slug), landing.behind));
            }
        }
    }
    for (branch, runs) in behind {
        let runs = match runs.is_empty() {
            true => "none".to_string(),
            false => runs.join(", "),
        };
        let _ = writeln!(out, "Behind {branch}: {runs}");
    }
    let left_out: Vec<String> = repo
        .runs
        .iter()
        .filter_map(|run| Some(format!("{} ({})", shown(&run.slug), run.left_out.as_ref()?)))
        .collect();
    if !left_out.is_empty() {
        let _ = writeln!(out, "Left out: {}", left_out.join(", "));
    }
    for note in &repo.notes {
        let _ = writeln!(out, "Note: {note}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_conflicts_reads_files_kinds_and_messages_without_files() {
        let raw = b"tree\0a.txt\0new\nname\0\0\
            1\0a.txt\0Auto-merging\0Auto-merging a.txt\n\0\
            1\0a.txt\0CONFLICT (contents)\0CONFLICT (content): in a.txt\n\0\
            2\0new\nname\0old\0CONFLICT (rename/delete)\0old renamed\n\0\
            1\0a.txt\0CONFLICT (contents)\0again\n\0";
        let conflict = |path: &str, kind: &str, other: &[&str]| Conflict {
            path: path.to_string(),
            kinds: vec![kind.to_string()],
            other_paths: other.iter().map(|p| p.to_string()).collect(),
        };
        assert_eq!(
            parse_conflicts(raw),
            [
                conflict("a.txt", "contents", &[]),
                conflict("new\nname", "rename/delete", &["old"]),
            ]
        );
        assert_eq!(
            parse_conflicts(b"tree\0\x001\0dir\0CONFLICT (directory rename split)\0text\n\0"),
            [conflict("dir", "directory rename split", &[])]
        );
        // Cut or empty answers
        for raw in [&b""[..], b"tree\0", b"tree\0\x005\0a"] {
            assert_eq!(parse_conflicts(raw), []);
        }
    }

    #[test]
    fn test_git_version_is_read_with_and_without_a_suffix() {
        assert_eq!(parse_git_version("git version 2.38.1\n"), Some((2, 38)));
        assert_eq!(
            parse_git_version("git version 2.39.3 (Apple Git-146)"),
            Some((2, 39))
        );
        assert_eq!(parse_git_version("git version 3.0.rc1"), Some((3, 0)));
        assert_eq!(parse_git_version("something else"), None);
        assert!((2, 9) < MIN_GIT && (3, 0) > MIN_GIT);
    }

    #[test]
    fn test_text_is_cut_and_hides_control_characters() {
        let comparison = Comparison {
            would_conflict: Some(true),
            conflicts: (0..12)
                .map(|n| Conflict {
                    path: format!("f{n:02}\x1b[31m"),
                    ..Conflict::default()
                })
                .collect(),
            shared: (0..12)
                .map(|n| SharedFile {
                    path: format!("s{n:02}"),
                    uncommitted_in: if n == 11 { vec!["bb".into()] } else { vec![] },
                })
                .collect(),
            ..Comparison::default()
        };
        let text = conflict_list(&comparison);
        assert!(text.starts_with(r#""f00\u{1b}[31m", "#), "{text}");
        assert!(text.contains(" and 2 more; also share "), "{text}");
        assert!(
            text.contains("share s11 (not compared: not committed in bb), s00, "),
            "{text}"
        );
        assert!(text.ends_with("s03 and 7 more"), "{text}");
    }
}
