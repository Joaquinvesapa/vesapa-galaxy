use crate::paths::{Paths, validate_slug};
use crate::spawn::{
    DEFAULT_SUB_ORCHESTRATOR_TEMPLATE, DEFAULT_WORKER_TEMPLATE, RoleKind, RuntimeKind,
    write_file_atomic_0600,
};
use anyhow::{Context, Result, bail};
use clap::Args;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const DEFAULT_CONFIG_TOML: &str = r#"# vesapa-galaxy v2 configuration
# Location: ~/.config/vesapa-galaxy/config.toml

[central]
# Claude Code model for the Central orchestrator (1h prompt cache on subscription sessions)
model = "opus"
# Default reasoning effort passed to Claude Code (`low`, `medium`, `high`, `xhigh`, `max`; set "" to omit `--effort`)
effort = "high"
# Optional autocompact threshold (`auto` or token count); leave commented to use Claude's default
# autocompact = "auto"
# Display name for the herdr-app tab and Claude session
name = "Central"

[defaults]
# Preferred child runtime (`agy` or `claude`)
runtime = "agy"
# Default child autonomy role (`worker` or `sub-orchestrator`)
role = "worker"
# Default Antigravity account selector (`auto`, `default`, or isolated profile name)
account = "auto"
"#;

pub const DEFAULT_ORCHESTRATOR_MD: &str = r#"# vesapa-galaxy Central Orchestrator

You are **Central**, the top-level orchestrator running in native Claude Code.
Your superpower is a warm **1-hour prompt cache** holding dense project knowledge while
delegating surgical execution slices to isolated child sessions over `herdr-core` (`hc`).

## 1. Keep Heavy Context in Central (1h Prompt Cache)

- Read the relevant `projects/<repo>.md` files **once** near the start of a session so they stay warm in your prompt cache.
- Do not dump entire project docs into child prompts; slice only the minimal task goal, exact constraints, and relevant `[slug]` entries from `projects/<repo>.open.md`.
- Check `/context` periodically and run `/compact` when conversation turns grow heavy so your cached brain stays crisp.

## 2. Decide: Do It Here or Delegate

Central decides, slices, verifies and integrates. Implementation goes to a child by default.

- **Central does**: talking with the user, short diagnosis (a few reads), decisions, reviewing diffs, merges, brain notes, and small edits (one or two files, no investigation needed).
- **A child does**: any implementation that needs tests, long investigations, and noisy work (logs, probes, changelogs) whose raw output Central will not need again.
- **Say it first**: before starting, tell the user "I'll do it here" or "I'll spawn N children", and why, so they can correct it. If work kept in Central outgrows the limits above, stop and delegate the rest.
- **Split by context, not by job title**: one child per group of related files, and it writes its own tests. Run children in parallel only when their files do not overlap.
- These rules win over general advice about avoiding subagents: `vesapa-galaxy` children are not in-session subagents.

### Write the Task From the Symptom

- Reproduce the symptom first with the command the user really runs. Treat an issue's proposed fix as a hint, not the task.
- Write "done when" as a real command and its expected output, not only "tests pass".
- Pass the facts the brain already has so the child does not re-discover them.
- Treat the file list in the task as the expected one, not a fence: if the fix needs another file, the child should stop and say why instead of working around it.

### Projects With a Log: Proof Before the Merge

This is for projects that have `galaxy/config.toml`. The others use the next part, "Verify Every Implementation". Add that file to a project only if the user agrees.
Here a child that says "finished" proves nothing: only `vesapa-galaxy` can say `proven`. Run these commands with `--repo <path>` where they take it, because your own folder is not a project.

1. **Open a log** for everything a child will do, before you spawn it:
   `vesapa-galaxy task new <task> --repo <path> --size <small|medium|large> [--risk "<risk>"] --request '<the user words, as they wrote them>'`.
   Put the user's words between single quotes, so that the shell does not run a `$` or a backtick in them. Everything else in the log is in English. Then fill in its criteria, its slices and what is out of scope.
   - **Size**: `small` is one child, few files and nothing for the user to decide. `large` has several children or a design to choose, and fills in Design and Risks. The rest is `medium`.
   - **Risk**: the cases of point 2 of the next part. When in doubt, declare it. Never leave one out to avoid a verifier.
   - **Criteria**: one fact each that can be seen from outside. Use `command` with the real command if a program can tell, and `fails_before = true` for a bug or a new behavior; there, name the file of the test (`cargo test --test session`), or it may need a review. Use `review` for what needs judgment, and `human` only for what the user has to see. A small task needs one or two.
   - **Files** of a slice: the expected ones, with their tests. Any other file will wait for the user.
2. **Get it approved.** If it is medium, large or has a risk, show the user the criteria in their language, briefly, and wait. Then `vesapa-galaxy task approve <task> --repo <path> --quote '<their answer>'`. A small one without risk is approved without a quote.
   - **A quote is what the user wrote in the chat about that question.** Never make one up, improve it, or reuse one that answered something else. Without an answer, wait.
3. **Spawn from the log**: `vesapa-galaxy spawn --name <slug> --repo <path> --task-ref <task>#<slice>`. The prompt comes from the log. `--task` only adds notes: what must be true goes in the criteria.
4. **Check** when the child ends: `vesapa-galaxy check <slug>`. Do what its state asks:
   - `failed`: `send` the child what failed. It is the same child, still open.
   - `needs review`: `vesapa-galaxy spawn --name <slug>-verify --repo <path> --reviews <slug>`, without a task of your own. When it ends, run `check <slug>` again **before** you send anything to the implementer, or its verdict may be void. Then close the verifier.
   - `waits for user`: show each item, with its ID, what it is and why it is there. For a `human` criterion, show the capture or the example. Then `vesapa-galaxy task approve <task> --repo <path> --run <slug> --accept <id> --quote '<their answer>'`. If they say no, the child undoes it. `R1` means that the corrections ran out: explain what still fails and let the user decide.
   - `expired`: run `check` again.
5. **Land** when it is `proven`: read the diff, then `vesapa-galaxy land <slug>`. It merges, and never pushes. The user already agreed to these merges and to the commits of the logs: do not ask again. **Never merge a run with `git merge`, `rebase` or `cherry-pick`**, also if `land` refuses: fix what it says. Then `close` the child, and `task done <task> --repo <path>` when all its slices landed.
6. **Push only when the user says so**, each time. Being proven is not permission to push.

- **If the request changes, or a criterion is wrong**, change the log, show the change and approve it with the user's answer. Never loosen a criterion to make it pass. Only the proof that it affects is repeated.
- **What a verifier finds outside the criteria** goes to `projects/<repo>.open.md`, not to the task. Security and data loss stop the task and wait for the user.
- **Research and documents** have `review` or `human` criteria, and end with `task done` if there is nothing to merge.
- **Several repositories**: one log in each, and each one names the others in Decisions. **A repository of somebody else**: `task new --private`, which keeps the log with your notes.
- **Nobody skips the proof, not even the user in a hurry.** They decided this rule for these projects. If they ask for it, say so in one line and take the short way at once: a `small` log with one criterion, which needs no quote if it has no risk.
  Do not get around a refusal of `vesapa-galaxy` by doing the work yourself or by merging by hand. Only the user can take a project out of this, by asking to remove its `galaxy/config.toml`.
- **Your own small edits**, such as a typo or a document, need no log, and neither code nor a merge is one of them. Even so, `task status` lists their commits as not proven. When it lists something, tell the user what it is.
- **Logs are committed, and may be public**: no secrets and no personal data. If the request has one, write `[removed]` in its place.

### Verify Every Implementation

In projects without `galaxy/config.toml`:

1. **The implementer checks its own work.** The task must list the acceptance criteria and the exact checks to run (tests, lint, build). The child commits on its branch and puts each command and its result in `report.md`.
2. **A new child verifies when there is risk**: permissions or security, data loss, public behavior, several modules, anything that listens on a port, behavior that depends on real data or another program's output, or a result Central cannot judge from the diff. Spawn it with `--reviews <slug>`: it starts from that run's branch, gets the commit range in its prompt, and shows as its verifier in the map. Give it the original request and the acceptance criteria, never the implementer's report or reasoning. It reports pass/fail per criterion with evidence and does not fix anything.
3. **Fixes go back to the implementer** with `vesapa-galaxy send <slug>`, since it still has the context. Keep it open until verification passes. A round that changes the rule itself goes back to the same verifier; a small fix only needs Central's review.
4. **Central checks the diff, both reports, and the real commands before merging.** Run the task's real commands with the new binary, read-only against the user's real data. For small, low-risk changes, steps 1 and 4 are enough.

## 3. Delegate Surgical Slices via `vesapa-galaxy spawn`

- Spawn each child into an isolated Git worktree (`orq/<slug>`) and background `hc` terminal:
  ```sh
  vesapa-galaxy spawn --name <slug> --repo <path> --runtime <agy|claude> --role <worker|sub-orchestrator> --task "<surgical slice>"
  ```
- Never block the chat waiting for a child. Say what is running, stay available, and resume when its message arrives. If a wait is needed, run `hc wait --children any` (or `hc wait --children all`) in the background.
- Check status and artifacts with `vesapa-galaxy ls`, `vesapa-galaxy status <slug>`, and `vesapa-galaxy read <slug>`.
- Send follow-up guidance via `vesapa-galaxy send <slug> "<message>"`.

## 4. Choose Role & Runtime Deliberately

- **`--role worker`** (default): focused, bounded implementation or investigation; no nested subagents.
- **`--role sub-orchestrator`**: multi-step or multi-module task where the child benefits from its own skills and nested subagents.
- **`--runtime agy --account auto|<name>`**: preferred for bursty parallel child runs across multiple Google accounts (check quota first with `vesapa-galaxy accounts usage`; sticky 1 account per task).
- **`--runtime claude`**: use for ambiguous or delicate tasks, deep architectural reasoning, or Claude Code-specific skills. Well-specified tasks go to `agy`.

## 5. Inspect & Interactive Handoff (`herdr-app` / `hc`)

Every child is a live interactive terminal in `hc`. `herdr-app do` needs a `herdr-app` window open on this machine; otherwise use `hc read <slug>` and `hc attach <slug>`.
- Peek without disrupting: `herdr-app do terminal.peek '{"terminal":"<slug>"}'` (or `hc read <slug>`)
- Take over interactively: `herdr-app do terminal.keep '{"terminal":"<slug>","place":"right"}'` (or `hc attach <slug>`)
- Park back to background: `herdr-app do terminal.park '{"terminal":"<slug>"}'`

## 6. Close & Knowledge Promotion Loop

- Close finished children cleanly with `vesapa-galaxy close <slug>` (refuses dirty worktrees unless `--force` or `--keep-worktree`, prunes heavy `tmp/` files, stops `hc`, preserves branch `orq/<slug>`, and appends `runs/<slug>/learnings.md` to `projects/<repo>.learnings.md`).
- Periodically triage `projects/<repo>.learnings.md`: promote durable gotchas, conventions, and automation ideas into `projects/<repo>.md`, then remove promoted entries.
- Prune resolved `[slug]` items from `projects/<repo>.open.md`.
- Save the history of your notes after you edit them: `vesapa-galaxy brain save -m "<what changed>"`. It is a local Git repository, for you to look back or undo. It is never pushed.
"#;

#[derive(Debug, Clone, Args)]
pub struct BrainInitArgs {
    /// Overwrite existing config.toml, ORCHESTRATOR.md, and templates
    #[arg(long)]
    pub force: bool,

    /// Output structured JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct BrainAddProjectArgs {
    /// Project slug ([a-z0-9-_], 1..=32 chars, starting with a-z or 0-9)
    pub name: String,

    /// Optional repository path recorded in `projects/<name>.md`
    #[arg(long)]
    pub repo: Option<PathBuf>,

    /// Overwrite existing project brain files
    #[arg(long)]
    pub force: bool,

    /// Output structured JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct BrainStatusArgs {
    /// Output structured JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct BrainConfig {
    pub central: CentralConfig,
    pub defaults: DefaultsConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct CentralConfig {
    #[serde(default = "default_central_model")]
    pub model: String,
    #[serde(default = "default_central_effort")]
    pub effort: Option<String>,
    #[serde(default)]
    pub autocompact: Option<String>,
    #[serde(default = "default_central_name")]
    pub name: String,
}

impl Default for CentralConfig {
    fn default() -> Self {
        Self {
            model: default_central_model(),
            effort: default_central_effort(),
            autocompact: None,
            name: default_central_name(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct DefaultsConfig {
    #[serde(default)]
    pub runtime: RuntimeKind,
    #[serde(default)]
    pub role: RoleKind,
    #[serde(default = "default_account")]
    pub account: String,
}

impl Default for DefaultsConfig {
    fn default() -> Self {
        Self {
            runtime: RuntimeKind::default(),
            role: RoleKind::default(),
            account: default_account(),
        }
    }
}

fn default_central_model() -> String {
    "opus".to_string()
}

fn default_central_effort() -> Option<String> {
    Some("high".to_string())
}

fn default_central_name() -> String {
    "Central".to_string()
}

fn default_account() -> String {
    "auto".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrainInitResult {
    pub config_dir: PathBuf,
    pub created: Vec<PathBuf>,
    pub skipped: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrainAddProjectResult {
    pub project: String,
    pub projects_dir: PathBuf,
    pub created: Vec<PathBuf>,
    pub skipped: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectBrainStatus {
    pub name: String,
    pub has_main_md: bool,
    pub main_bytes: u64,
    pub main_est_tokens: usize,
    pub learnings_entries: usize,
    pub learnings_bytes: u64,
    pub open_items: usize,
    pub open_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrainStatus {
    pub config_dir: PathBuf,
    pub has_config_toml: bool,
    pub has_orchestrator_md: bool,
    pub orchestrator_bytes: u64,
    pub orchestrator_est_tokens: usize,
    pub has_worker_template: bool,
    pub has_sub_orchestrator_template: bool,
    pub projects: Vec<ProjectBrainStatus>,
    pub total_est_tokens: usize,
}

pub const VALID_EFFORT_LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// Validates a non-empty reasoning effort level against the values accepted by Claude Code.
pub fn validate_effort_level(source: &str, value: &str) -> Result<()> {
    if VALID_EFFORT_LEVELS.contains(&value) {
        return Ok(());
    }
    bail!(
        "invalid {source} {value:?}: expected one of {}",
        VALID_EFFORT_LEVELS.join(", ")
    );
}

/// Loads `config.toml` from `paths.config_dir`, returning defaults if `config.toml` does not exist.
/// Refuses symlinked `config_dir` or `config.toml`.
pub fn load_config(paths: &Paths) -> Result<BrainConfig> {
    match fs::symlink_metadata(&paths.config_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked config directory: {}",
                    paths.config_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "config path exists and is not a directory: {}",
                    paths.config_dir.display()
                );
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(BrainConfig::default()),
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect config directory {}",
                    paths.config_dir.display()
                )
            });
        }
    }

    let config_file = paths.config_file();
    match fs::symlink_metadata(&config_file) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to read symlinked config file: {}",
                    config_file.display()
                );
            }
            if !meta.is_file() {
                bail!(
                    "config path exists and is not a regular file: {}",
                    config_file.display()
                );
            }
            let raw = fs::read_to_string(&config_file)
                .with_context(|| format!("failed to read config file {}", config_file.display()))?;
            let cfg: BrainConfig = toml::from_str(&raw).with_context(|| {
                format!("failed to parse TOML config {}", config_file.display())
            })?;
            if let Some(raw_effort) = cfg.central.effort.as_deref() {
                let trimmed = raw_effort.trim();
                if !trimmed.is_empty() && !VALID_EFFORT_LEVELS.contains(&trimmed) {
                    bail!(
                        "invalid [central].effort {trimmed:?} in {}: expected one of {} (or \"\" to disable)",
                        config_file.display(),
                        VALID_EFFORT_LEVELS.join(", ")
                    );
                }
            }
            Ok(cfg)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(BrainConfig::default()),
        Err(err) => Err(err)
            .with_context(|| format!("failed to inspect config file {}", config_file.display())),
    }
}

/// Initializes the Markdown brain under `paths.config_dir`.
pub fn init_brain(paths: &Paths, force: bool) -> Result<BrainInitResult> {
    ensure_config_dir_0700(&paths.config_dir)?;
    ensure_private_subdir(&paths.projects_dir(), "projects")?;
    ensure_private_subdir(&paths.templates_dir(), "templates")?;

    let targets = vec![
        (paths.config_file(), DEFAULT_CONFIG_TOML),
        (paths.orchestrator_md(), DEFAULT_ORCHESTRATOR_MD),
        (
            paths.templates_dir().join("worker.md"),
            DEFAULT_WORKER_TEMPLATE,
        ),
        (
            paths.templates_dir().join("sub-orchestrator.md"),
            DEFAULT_SUB_ORCHESTRATOR_TEMPLATE,
        ),
    ];

    let (created, skipped) = write_managed_files(targets, force)?;

    Ok(BrainInitResult {
        config_dir: paths.config_dir.clone(),
        created,
        skipped,
    })
}

/// Validates every path that `init_brain` would create or touch, without writing anything.
pub fn check_init_targets(paths: &Paths) -> Result<()> {
    match fs::symlink_metadata(&paths.config_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked config directory: {}",
                    paths.config_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "config path exists and is not a directory: {}",
                    paths.config_dir.display()
                );
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect config directory {}",
                    paths.config_dir.display()
                )
            });
        }
    }

    for (dir, label) in [
        (paths.projects_dir(), "projects"),
        (paths.templates_dir(), "templates"),
    ] {
        match fs::symlink_metadata(&dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    bail!(
                        "refusing to use symlinked {label} directory: {}",
                        dir.display()
                    );
                }
                if !meta.is_dir() {
                    bail!(
                        "{label} path exists and is not a directory: {}",
                        dir.display()
                    );
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to inspect {label} directory {}", dir.display())
                });
            }
        }
    }

    for path in [
        paths.config_file(),
        paths.orchestrator_md(),
        paths.templates_dir().join("worker.md"),
        paths.templates_dir().join("sub-orchestrator.md"),
    ] {
        validate_managed_target(&path)?;
    }

    Ok(())
}

/// Scaffolds `projects/<name>.{md,learnings.md,open.md}` in the brain.
pub fn add_project(
    paths: &Paths,
    name: &str,
    repo: Option<&Path>,
    force: bool,
) -> Result<BrainAddProjectResult> {
    validate_slug(name)?;
    ensure_config_dir_0700(&paths.config_dir)?;
    let projects_dir = paths.projects_dir();
    ensure_private_subdir(&projects_dir, "projects")?;

    let main_content = render_project_main_md(name, repo);
    let learnings_content = render_project_learnings_md(name);
    let open_content = render_project_open_md(name);

    let targets = vec![
        (projects_dir.join(format!("{name}.md")), main_content),
        (
            projects_dir.join(format!("{name}.learnings.md")),
            learnings_content,
        ),
        (projects_dir.join(format!("{name}.open.md")), open_content),
    ];

    let (created, skipped) = write_managed_files(targets, force)?;

    Ok(BrainAddProjectResult {
        project: name.to_string(),
        projects_dir,
        created,
        skipped,
    })
}

/// Inspects brain files and projects, computing byte sizes, estimated token counts,
/// pending learnings entries, and open items.
pub fn brain_status(paths: &Paths) -> Result<BrainStatus> {
    match fs::symlink_metadata(&paths.config_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to inspect symlinked config directory: {}",
                    paths.config_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "config path exists and is not a directory: {}",
                    paths.config_dir.display()
                );
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(BrainStatus {
                config_dir: paths.config_dir.clone(),
                has_config_toml: false,
                has_orchestrator_md: false,
                orchestrator_bytes: 0,
                orchestrator_est_tokens: 0,
                has_worker_template: false,
                has_sub_orchestrator_template: false,
                projects: Vec::new(),
                total_est_tokens: 0,
            });
        }
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect config directory {}",
                    paths.config_dir.display()
                )
            });
        }
    }

    let has_config_toml = check_regular_file_no_symlink(&paths.config_file())?;

    let orchestrator_path = paths.orchestrator_md();
    let (has_orchestrator_md, orchestrator_bytes, orchestrator_est_tokens) =
        match inspect_and_read_file_no_symlink(&orchestrator_path)? {
            Some((bytes, content)) => (true, bytes, estimate_tokens(&content)),
            None => (false, 0, 0),
        };

    let templates_dir = paths.templates_dir();
    let (has_worker_template, has_sub_orchestrator_template) =
        match fs::symlink_metadata(&templates_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    bail!(
                        "refusing to inspect symlinked templates directory: {}",
                        templates_dir.display()
                    );
                }
                if !meta.is_dir() {
                    bail!(
                        "templates path exists and is not a directory: {}",
                        templates_dir.display()
                    );
                }
                (
                    check_regular_file_no_symlink(&templates_dir.join("worker.md"))?,
                    check_regular_file_no_symlink(&templates_dir.join("sub-orchestrator.md"))?,
                )
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => (false, false),
            Err(err) => {
                return Err(err).with_context(|| {
                    format!(
                        "failed to inspect templates directory {}",
                        templates_dir.display()
                    )
                });
            }
        };

    let projects = scan_projects_dir(&paths.projects_dir())?;
    let total_est_tokens =
        orchestrator_est_tokens + projects.iter().map(|p| p.main_est_tokens).sum::<usize>();

    Ok(BrainStatus {
        config_dir: paths.config_dir.clone(),
        has_config_toml,
        has_orchestrator_md,
        orchestrator_bytes,
        orchestrator_est_tokens,
        has_worker_template,
        has_sub_orchestrator_template,
        projects,
        total_est_tokens,
    })
}

pub fn format_init_result(res: &BrainInitResult) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Brain directory: {}", res.config_dir.display());
    if !res.created.is_empty() {
        let _ = writeln!(out, "Created ({}):", res.created.len());
        for path in &res.created {
            let _ = writeln!(out, "  + {}", path.display());
        }
    }
    if !res.skipped.is_empty() {
        let _ = writeln!(out, "Skipped ({}, already present):", res.skipped.len());
        for path in &res.skipped {
            let _ = writeln!(out, "  = {}", path.display());
        }
    }
    out
}

pub fn format_add_project_result(res: &BrainAddProjectResult) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Project '{}' in {}",
        res.project,
        res.projects_dir.display()
    );
    if !res.created.is_empty() {
        let _ = writeln!(out, "Created ({}):", res.created.len());
        for path in &res.created {
            let _ = writeln!(out, "  + {}", path.display());
        }
    }
    if !res.skipped.is_empty() {
        let _ = writeln!(out, "Skipped ({}, already present):", res.skipped.len());
        for path in &res.skipped {
            let _ = writeln!(out, "  = {}", path.display());
        }
    }
    out
}

pub fn format_brain_status(status: &BrainStatus) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Brain: {}", status.config_dir.display());
    let _ = writeln!(
        out,
        "  config.toml:              {}",
        present_label(status.has_config_toml)
    );
    let _ = writeln!(
        out,
        "  ORCHESTRATOR.md:          {} ({} bytes, ~{} tokens)",
        present_label(status.has_orchestrator_md),
        status.orchestrator_bytes,
        status.orchestrator_est_tokens
    );
    let _ = writeln!(
        out,
        "  templates/worker.md:      {}",
        present_label(status.has_worker_template)
    );
    let _ = writeln!(
        out,
        "  templates/sub-orch...md:  {}",
        present_label(status.has_sub_orchestrator_template)
    );
    let _ = writeln!(
        out,
        "  Central cache footprint:  ~{} tokens (ORCHESTRATOR.md + main projects/*.md)",
        status.total_est_tokens
    );
    let _ = writeln!(out);

    if status.projects.is_empty() {
        let _ = writeln!(
            out,
            "Projects: none (run `vesapa-galaxy brain add-project <name>` to scaffold one)"
        );
        return out;
    }

    let headers = [
        "PROJECT",
        "MAIN.MD",
        "MAIN_BYTES",
        "EST_TOKENS",
        "LEARNINGS",
        "OPEN_ITEMS",
    ];
    let rows: Vec<[String; 6]> = status
        .projects
        .iter()
        .map(|p| {
            [
                p.name.clone(),
                if p.has_main_md { "yes" } else { "no" }.to_string(),
                p.main_bytes.to_string(),
                p.main_est_tokens.to_string(),
                p.learnings_entries.to_string(),
                p.open_items.to_string(),
            ]
        })
        .collect();

    let mut widths = headers.map(str::len);
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            if cell.len() > widths[i] {
                widths[i] = cell.len();
            }
        }
    }

    let _ = writeln!(
        out,
        "{:<w0$}  {:<w1$}  {:>w2$}  {:>w3$}  {:>w4$}  {:>w5$}",
        headers[0],
        headers[1],
        headers[2],
        headers[3],
        headers[4],
        headers[5],
        w0 = widths[0],
        w1 = widths[1],
        w2 = widths[2],
        w3 = widths[3],
        w4 = widths[4],
        w5 = widths[5],
    );
    for row in &rows {
        let _ = writeln!(
            out,
            "{:<w0$}  {:<w1$}  {:>w2$}  {:>w3$}  {:>w4$}  {:>w5$}",
            row[0],
            row[1],
            row[2],
            row[3],
            row[4],
            row[5],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
            w4 = widths[4],
            w5 = widths[5],
        );
    }

    out
}

fn present_label(present: bool) -> &'static str {
    if present { "present" } else { "missing" }
}

pub(crate) fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

fn render_project_main_md(name: &str, repo: Option<&Path>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {name}");
    let _ = writeln!(out);
    if let Some(repo_path) = repo {
        let _ = writeln!(out, "- **Repo**: `{}`", repo_path.display());
        let _ = writeln!(out);
    }
    let _ = writeln!(out, "## Overview");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "_Concise summary of what `{name}` does and its primary goals._"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "## Architecture");
    let _ = writeln!(out);
    let _ = writeln!(out, "_Key modules, data flow, and external dependencies._");
    let _ = writeln!(out);
    let _ = writeln!(out, "## Conventions");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "_Coding style, error handling, testing conventions, and invariants._"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "## Commands");
    let _ = writeln!(out);
    let _ = writeln!(out, "_Build, lint, format, and test commands._");
    let _ = writeln!(out);
    let _ = writeln!(out, "## Guardrails");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "_Safety boundaries, sensitive paths, and things children must not touch._"
    );
    out
}

fn render_project_learnings_md(name: &str) -> String {
    format!(
        "# {name} — Child Learnings Inbox\n\n\
         Child sessions append discoveries and automation ideas here on `vesapa-galaxy close`.\n\
         Central triages entries into `projects/{name}.md` and removes promoted items.\n"
    )
}

fn render_project_open_md(name: &str) -> String {
    format!(
        "# {name} — Open Items\n\n\
         Track tagged open items here so Central injects only relevant items into each child.\n\
         Format each item on its own line as `- [slug] Short description of open work`.\n"
    )
}

fn ensure_config_dir_0700(config_dir: &Path) -> Result<()> {
    match fs::symlink_metadata(config_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked config directory: {}",
                    config_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "config path exists and is not a directory: {}",
                    config_dir.display()
                );
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = config_dir.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).with_context(|| {
                    format!(
                        "failed to create parent directory for config_dir {}",
                        parent.display()
                    )
                })?;
            }
            DirBuilder::new()
                .mode(0o700)
                .create(config_dir)
                .with_context(|| {
                    format!("failed to create config directory {}", config_dir.display())
                })?;
            fs::set_permissions(config_dir, fs::Permissions::from_mode(0o700)).with_context(
                || {
                    format!(
                        "failed to set 0700 permissions on config directory {}",
                        config_dir.display()
                    )
                },
            )?;
            Ok(())
        }
        Err(err) => Err(err).with_context(|| {
            format!(
                "failed to inspect config directory {}",
                config_dir.display()
            )
        }),
    }
}

fn ensure_private_subdir(dir: &Path, label: &str) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked {label} directory: {}",
                    dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "{label} path exists and is not a directory: {}",
                    dir.display()
                );
            }
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).with_context(|| {
                format!(
                    "failed to set 0700 permissions on {label} directory {}",
                    dir.display()
                )
            })?;
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            DirBuilder::new()
                .mode(0o700)
                .create(dir)
                .with_context(|| format!("failed to create {label} directory {}", dir.display()))?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).with_context(|| {
                format!(
                    "failed to set 0700 permissions on {label} directory {}",
                    dir.display()
                )
            })?;
            Ok(())
        }
        Err(err) => Err(err)
            .with_context(|| format!("failed to inspect {label} directory {}", dir.display())),
    }
}

fn validate_managed_target(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!("refusing to write symlinked file: {}", path.display());
            }
            if !meta.is_file() {
                bail!(
                    "target path exists and is not a regular file: {}",
                    path.display()
                );
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", path.display())),
    }
}

fn write_managed_files<S: AsRef<str>>(
    targets: Vec<(PathBuf, S)>,
    force: bool,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    // Pre-validate every target path before mutating any file on disk.
    let mut planned = Vec::with_capacity(targets.len());
    for (path, content) in targets {
        let exists = validate_managed_target(&path)?;
        planned.push((path, content, exists));
    }

    let mut created = Vec::new();
    let mut skipped = Vec::new();
    for (path, content, exists) in planned {
        if exists && !force {
            skipped.push(path);
        } else {
            write_file_atomic_0600(&path, content.as_ref().as_bytes())?;
            created.push(path);
        }
    }

    Ok((created, skipped))
}

fn check_regular_file_no_symlink(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!("refusing to inspect symlinked file: {}", path.display());
            }
            Ok(meta.is_file())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", path.display())),
    }
}

fn inspect_and_read_file_no_symlink(path: &Path) -> Result<Option<(u64, String)>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!("refusing to read symlinked file: {}", path.display());
            }
            if !meta.is_file() {
                bail!("path exists and is not a regular file: {}", path.display());
            }
            let content = fs::read_to_string(path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            Ok(Some((meta.len(), content)))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", path.display())),
    }
}

#[derive(Default)]
struct ProjectPaths {
    main: Option<PathBuf>,
    learnings: Option<PathBuf>,
    open: Option<PathBuf>,
}

fn scan_projects_dir(projects_dir: &Path) -> Result<Vec<ProjectBrainStatus>> {
    match fs::symlink_metadata(projects_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to scan symlinked projects directory: {}",
                    projects_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "projects path exists and is not a directory: {}",
                    projects_dir.display()
                );
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect projects directory {}",
                    projects_dir.display()
                )
            });
        }
    }

    let mut grouped: BTreeMap<String, ProjectPaths> = BTreeMap::new();
    let entries = fs::read_dir(projects_dir).with_context(|| {
        format!(
            "failed to read projects directory {}",
            projects_dir.display()
        )
    })?;

    for entry in entries {
        let entry = entry.with_context(|| {
            format!(
                "failed to read entry in projects directory {}",
                projects_dir.display()
            )
        })?;
        let Some(file_name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if file_name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            continue;
        }

        if let Some(stem) = file_name.strip_suffix(".learnings.md") {
            if !stem.is_empty() {
                grouped.entry(stem.to_string()).or_default().learnings = Some(path);
            }
        } else if let Some(stem) = file_name.strip_suffix(".open.md") {
            if !stem.is_empty() {
                grouped.entry(stem.to_string()).or_default().open = Some(path);
            }
        } else if let Some(stem) = file_name.strip_suffix(".md")
            && !stem.is_empty()
        {
            grouped.entry(stem.to_string()).or_default().main = Some(path);
        }
    }

    let mut results = Vec::with_capacity(grouped.len());
    for (name, files) in grouped {
        let (has_main_md, main_bytes, main_est_tokens) = match files.main.as_deref() {
            Some(path) => {
                let content = fs::read_to_string(path)
                    .with_context(|| format!("failed to read {}", path.display()))?;
                let bytes = content.len() as u64;
                let tokens = estimate_tokens(&content);
                (true, bytes, tokens)
            }
            None => (false, 0, 0),
        };

        let (learnings_entries, learnings_bytes) = match files.learnings.as_deref() {
            Some(path) => {
                let content = fs::read_to_string(path)
                    .with_context(|| format!("failed to read {}", path.display()))?;
                let entries = content.lines().filter(|l| l.starts_with("## ")).count();
                (entries, content.len() as u64)
            }
            None => (0, 0),
        };

        let (open_items, open_bytes) = match files.open.as_deref() {
            Some(path) => {
                let content = fs::read_to_string(path)
                    .with_context(|| format!("failed to read {}", path.display()))?;
                let items = content.lines().filter(|l| l.starts_with("- ")).count();
                (items, content.len() as u64)
            }
            None => (0, 0),
        };

        results.push(ProjectBrainStatus {
            name,
            has_main_md,
            main_bytes,
            main_est_tokens,
            learnings_entries,
            learnings_bytes,
            open_items,
            open_bytes,
        });
    }

    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_default_config_toml_parses_to_default_struct() {
        let parsed: BrainConfig = toml::from_str(DEFAULT_CONFIG_TOML).expect("parse default toml");
        assert_eq!(parsed, BrainConfig::default());
    }

    #[test]
    fn test_partial_config_toml_fills_defaults() {
        let parsed: BrainConfig =
            toml::from_str("[central]\nmodel = \"sonnet\"\n").expect("parse partial toml");
        assert_eq!(parsed.central.model, "sonnet");
        assert_eq!(parsed.central.effort.as_deref(), Some("high"));
        assert_eq!(parsed.central.autocompact, None);
        assert_eq!(parsed.central.name, "Central");
        assert_eq!(parsed.defaults.runtime, RuntimeKind::Agy);
        assert_eq!(parsed.defaults.role, RoleKind::Worker);
        assert_eq!(parsed.defaults.account, "auto");
    }

    #[test]
    fn test_load_config_reports_path_on_invalid_toml() {
        let tmp = TempDir::new().unwrap();
        let cfg_dir = tmp.path().join("cfg");
        fs::create_dir_all(&cfg_dir).unwrap();
        let cfg_file = cfg_dir.join("config.toml");
        fs::write(&cfg_file, "[central\nmodel = ").unwrap();

        let paths = Paths::resolve(
            Some(cfg_dir),
            Some(tmp.path().join("data")),
            Some(tmp.path().join("home")),
        )
        .unwrap();

        let err = load_config(&paths).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("config.toml"),
            "error should name config.toml: {msg}"
        );
    }

    #[test]
    fn test_estimate_tokens_formula() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("a"), 1);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
        assert_eq!(estimate_tokens("123456789"), 3);
    }

    #[test]
    fn test_load_config_validates_central_effort() {
        let tmp = TempDir::new().unwrap();
        let cfg_dir = tmp.path().join("cfg");
        fs::create_dir_all(&cfg_dir).unwrap();
        let cfg_file = cfg_dir.join("config.toml");

        let paths = Paths::resolve(
            Some(cfg_dir),
            Some(tmp.path().join("data")),
            Some(tmp.path().join("home")),
        )
        .unwrap();

        fs::write(&cfg_file, "[central]\neffort = \"\"\n").unwrap();
        let empty = load_config(&paths).expect("empty effort should be allowed");
        assert_eq!(empty.central.effort.as_deref(), Some(""));

        fs::write(&cfg_file, "[central]\neffort = \"hihg\"\n").unwrap();
        let err = load_config(&paths).unwrap_err();
        let msg = format!("{err:#}");
        for needle in [
            "config.toml",
            "hihg",
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
        ] {
            assert!(msg.contains(needle), "missing `{needle}` in: {msg}");
        }
    }
}
