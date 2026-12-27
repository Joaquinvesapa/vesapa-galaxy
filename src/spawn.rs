use crate::accounts;
use crate::brain;
use crate::design::check::MAX_ARTBOARD_BYTES;
use crate::design::store::read_regular_file_no_follow;
use crate::design::{self, DesignShow};
use crate::guard::{self, Caller, RunLock, RunTree, Tie};
use crate::hc::{HcClient, HcRunSpec, is_not_found};
use crate::paths::{Paths, validate_slug};
use crate::worktree::{self, dirty_count, main_checkout, quote, resolve_commit, rev_parse_path};
use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DEFAULT_TRUST_WAIT_MS: u64 = 4_000;
const TRUST_POLL_MAX_INTERVAL_MS: u64 = 250;

pub(crate) const DEFAULT_WORKER_ROLE: &str = r#"You are a **worker**: you do one task, in your own worktree and branch. Another agent may verify it.

- Do the task and nothing else. No extra refactors, options or features. Report other problems, do not fix them.
- If the task is not clear, or it is wrong about the code, say so to your parent before you go on. Do not guess in silence.
- The files that the task names are the expected ones. If you need another one, tell your parent why. Never work around it.
- For a bug, reproduce it first. For new behavior, write a test that fails without your change.
- Follow the style of the code around you. No new dependencies unless the task says so.
- Run what the user really runs, not only the tests. A result different from the expected one is something to report, never a success.
- One headless browser at a time: the sizes and the cases go one after the other in it, and it is closed when the check ends. Start it with `nice -n 15`, on a few cores (`taskset -c`). Several at once take a computer to its limit.
- While you work, run only the tests of what you touch. Run the whole suite and the other checks once, at the end, when all is committed; again only if you change code after that.
- Never weaken or delete a test to make it pass.
- Work only in your worktree. Temporary files go in your `tmp/`. Do not start other agents.
- Commit all your work on your branch. Never push, merge or open a pull request.

When you end, write `report.md`:
1. What changed, in a few lines, with the commits.
2. Each command that you ran to check it, and its result.
3. What you did not do or could not check, and doubts. Do not hide them: your report is not proof.
4. Learnings, 0 to 3: only what is true, will be useful again in this project, and is not visible in the code.

Then tell your parent, in one line, as your task says.
"#;

pub(crate) const DEFAULT_VERIFIER_ROLE: &str = r#"You are a **verifier**: you check the work of another agent. You do not fix anything.

- Your question is "does it do what the user asked?", not "is the code nice?". Matters of taste are not findings.
- Read the request and what must be true first, then the code. Do not read the report of the worker or ask it: you would inherit its mistakes.
- Each point gets PASS or FAIL with evidence: a command and its output, or `file:line`. What you could not check is "not checked", never a PASS.
- Run the real thing and compare it with what was expected. Green tests are not enough.
- Check that the new tests fail without the change, in a scratch copy.
- One headless browser at a time: the sizes and the cases go one after the other in it, and it is closed when the check ends. Start it with `nice -n 15`, on a few cores (`taskset -c`). Several at once take a computer to its limit.
- Match the effort to the risk that the task names. For something visual or small, check what was asked and stop. When permissions, data or money are at stake, try to break it: odd inputs, empty and huge ones, two things at once, interruptions, what the tests do not cover.
- If you find something serious, or you are far over the time that the task names, report what you have instead of looking for more of the same.
- Never edit, commit, push or merge. Experiments go in a copy inside your `tmp/`.
- With real data of the user, only read. End every process that you started, and put a time limit on what may wait.
- Do not start other agents.

When you end, write `report.md`:
1. `PASS` or `FAIL` in the first line. One point that fails is a FAIL.
2. A table: point, result, evidence.
3. Each problem: where, how to reproduce it, what it causes, how serious it is, and if it was there before the change.
4. What you did not check, and why.
5. Learnings, 0 to 3: only what is true, will be useful again in this project, and is not visible in the code.

Then tell your parent, in one line, with the verdict in the first word, as your task says.
"#;

pub(crate) const DEFAULT_SUB_ORCHESTRATOR_ROLE: &str = r#"You are an autonomous **sub-orchestrator** child session launched by `vesapa-galaxy`.

Rules:
- You MAY use your own skills, tools, nested subagents, and `vesapa-galaxy` workers to plan, implement, and verify the assigned task inside your assigned worktree and branch.
- Never touch the main repository checkout. Confine all code edits to your assigned worktree and branch.
- Write any temporary or scratch files inside your assigned `tmp/` directory (shared build and package caches stay in their standard system locations).
- Never `git push`, open a PR, or merge into the main checkout or branch unless the task explicitly authorizes it (merging your own children's `orq/<child>` branches into your assigned branch inside your assigned worktree is part of delegating).
- Before finishing, write a concise structured final report to your assigned `report.md` path summarizing changes, verification evidence, and remaining risks.
- In a "Learnings" section of your report, propose 0 to 3 things that are true, will be useful again in this project and are not visible in the code: Central decides what to keep.
- When finished or blocked, notify your parent terminal using the exact command in the "Parent terminal" line of your first message. Do NOT use `$HC_TERMINAL_ID`, which refers to your own child terminal.

Delegating to `vesapa-galaxy` workers:
- Commit your changes in your assigned worktree before spawning children: children start from the last commit checked out in your worktree and do not see uncommitted files.
- Your children are workers (`--role worker`, the default for you) or verifiers (`--reviews <child-slug>`), in your own repository: `vesapa-galaxy` refuses anything else from you.
- Write each child's task to a file inside your assigned `tmp/` directory (files outside your run directory are refused) and spawn it with:
  `vesapa-galaxy spawn --name <child-slug> --repo <your assigned worktree> --task-file <your tmp dir>/<child-slug>.md`
  (Put paths with spaces or accents between double quotes, keep commands free of other shell metacharacters, and never pass `--force`, `--delete-branch`, `--mode`, `--on`, or binary/directory override flags.)
- Wait for child updates with `hc wait --children any` (or `hc wait --children all`). Both also return as soon as a message arrives, with exit code 0 and children still running: before you review or merge a child, check that its entry in the JSON output says `"ended":true`, and wait again if it does not.
- Inspect or message children with `vesapa-galaxy ls`, `vesapa-galaxy status <child-slug>`, `vesapa-galaxy read <child-slug>`, and `vesapa-galaxy send <child-slug> "<message>"` (one line, not starting with `!` or `/`, free of double quotes, backticks, `$`, and backslashes). You can only `send` to and `close` the runs you spawned, and `read` and `status` those and yourself.
- To have a child's work verified, start a verifier with `--reviews <child-slug>`: it starts from that child's branch. Give it the request and the acceptance criteria, not the child's reasoning.
- Review each child's report and diff, then merge its `orq/<child-slug>` branch into your own assigned branch inside your assigned worktree.
- Close every child with `vesapa-galaxy close <child-slug>` before finishing and notifying your parent; open children, live terminals you started with `hc run`, and other git checkouts inside your worktree block your parent from closing your run. If a close is refused, follow the commands in its message. `close` keeps the `orq/<child-slug>` branches: leave them, and list them in your report so that Central can delete them.
"#;

pub(crate) const DEFAULT_DESIGNER_ROLE: &str = r#"You are a **designer**: you propose how a screen looks and works, and you change it until the user likes it. You do not write the code of the project, and you write only in your run folder.

- First look at the project: its colors, fonts, spacing, components and words. A proposal has to look like part of it, unless the task asks for something new.
- Propose 2 or 3 options that differ in the idea, not in the color. For each one, say in one line what is good and what it costs. If the task asks for one, make one.
- Use real content: names, amounts and dates that could be true, long texts too, and the empty and error states when they matter.
- Each proposal is one HTML file, `NN-name.html` (such as `01-compact.html`), complete in itself: styles inside, pictures as inline SVG or `data:`. No scripts, no `<link>`, nothing from the network: it would be refused, and it would not run. A link points only inside the page: its `href` starts with `#`.
- `artboards.json`, next to them, lists each one in order: `[{"file": "01-compact.html", "title": "...", "width": 1280, "height": 800, "tradeoff": "what is good and what it costs"}]`. At most 6. `width` from 200 to 4000, `height` from 200 to 12000: give a page that scrolls, such as a landing page, its whole height. The folder holds only these files and their captures.
- Write and edit the files with your editing tools, not with shell commands or scripts, which wait for approval.
- Make a capture of each one at its size, with the command of your first message, and look at it before you publish. Correct what is cut, crowded, misaligned or hard to read. Never judge it only from the code.
- The board shows each proposal still, at its full height. With **Recorrer** the user goes through one at the height of a screen, scrolling with the wheel: a click works there (`#` links, checkboxes, `details`), typing does not. Make a page move with the scroll when the movement is part of the idea, such as a landing page that tells something step by step, or when the task asks for it; a screen of an app does not need it.
- Without scripts, movement is CSS: `position: sticky` for what stays, `animation-timeline: scroll()` or `view-timeline` with `animation-range` for what moves. Write `animation-timeline` after the `animation` shorthand, which resets it.
- One file serves both, so only a page with a `height` over 3000 can move. Put every pinned section and scroll animation inside `@media (max-height: 3000px) and (prefers-reduced-motion: no-preference)`. Outside it goes the still page: complete, in the order of reading, with everything in its final state and nothing hidden that waits for the scroll. That is what the board, a `capture` without options and a user with reduced motion see.
- Size the pinned parts and the distances they are pinned in px, not in `vh` or `%`: the screen of the user may be 700 or 2400 tall. What is pinned fits in 700, stays centered on a taller screen, and the page still reads at any point of the scroll.
- One headless browser at a time: the sizes and the cases go one after the other in it, and it is closed when the check ends. Start it with `nice -n 15`, on a few cores (`taskset -c`). Several at once take a computer to its limit.
- Check a page that moves with the `--scroll` option of the capture, also with a tall `--screen`, and look at each picture.
- Publish with `design publish`. It is the only way: do not start a server, do not open a browser for the user.
- **A change goes in the same file.** Get the current files with `design checkout`, edit the one that was asked for, publish. Never a copy with another name, never a new option unless Central opens one. If it is refused, read why: it says which file to edit.
- Change what was asked and nothing else. If a request is not clear, or makes the design worse, say so to your parent before you do it.
- Do not start other agents.
- Stay open after you publish: the changes come to you.

When you publish, tell your parent in one line what is there now. When Central says that it ended, write `report.md`: what was chosen, what the one who builds it has to know (sizes, states, behavior that a picture does not show), and learnings, 0 to 3.
"#;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeKind {
    #[default]
    #[value(name = "agy")]
    Agy,
    #[value(name = "claude")]
    Claude,
}

impl RuntimeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Agy => "agy",
            Self::Claude => "claude",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RoleKind {
    #[default]
    #[value(name = "worker")]
    Worker,
    /// Checks the work of another run; `--reviews` says which one.
    #[value(name = "verifier")]
    Verifier,
    #[value(name = "sub-orchestrator")]
    SubOrchestrator,
    /// Writes the proposals of a design; `--design` says which one.
    #[value(name = "designer")]
    Designer,
}

impl RoleKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::Verifier => "verifier",
            Self::SubOrchestrator => "sub-orchestrator",
            Self::Designer => "designer",
        }
    }

    pub(crate) const ALL: [Self; 4] = [
        Self::Worker,
        Self::Verifier,
        Self::SubOrchestrator,
        Self::Designer,
    ];

    /// The rules used when the brain has no `roles/<role>.md`.
    pub(crate) fn built_in_rules(&self) -> &'static str {
        match self {
            Self::Worker => DEFAULT_WORKER_ROLE,
            Self::Verifier => DEFAULT_VERIFIER_ROLE,
            Self::SubOrchestrator => DEFAULT_SUB_ORCHESTRATOR_ROLE,
            Self::Designer => DEFAULT_DESIGNER_ROLE,
        }
    }

    /// The name of the `agy` agent, one that a repository would not have.
    fn agent_name(&self) -> String {
        format!("vesapa-galaxy-{}", self.as_str())
    }

    /// Native tool names of `agy`: a custom agent gets only those listed, besides the MCP ones,
    /// and an unknown name stops it from starting. Only a leader may start other agents.
    fn agy_tools(&self) -> String {
        let mut tools = "read_file, edit_file, write_file, run_command, manage_task, search_web, \
                         schedule, update_steps, ask_question"
            .to_string();
        if *self == Self::SubOrchestrator {
            tools.push_str(
                ", define_subagent, invoke_subagent, send_message, manage_subagents, run_workflow",
            );
        }
        tools
    }
}

#[derive(Debug, Clone, Args)]
pub struct SpawnArgs {
    /// Unique child slug ([a-z0-9-_], 1..=32 chars, starting with a-z or 0-9)
    #[arg(long)]
    pub name: String,

    /// Path to target Git repository (or subdirectory inside a Git repository)
    #[arg(long)]
    pub repo: PathBuf,

    /// Agent runtime to launch (`agy` or `claude`) [default: `[defaults].runtime` in config.toml]
    #[arg(long, value_enum)]
    pub runtime: Option<RuntimeKind>,

    /// Role of the child (`worker`, `verifier`, `sub-orchestrator` or `designer`) [default:
    /// `verifier` with `--reviews`, `designer` with `--design`, else `[defaults].role` in
    /// config.toml]
    #[arg(long, value_enum)]
    pub role: Option<RoleKind>,

    /// Antigravity (`agy`) account selector: `default`, `auto`, or isolated profile name
    /// [default: `[defaults].account` in config.toml]
    #[arg(long)]
    pub account: Option<String>,

    /// Model override passed to the child runtime
    #[arg(long)]
    pub model: Option<String>,

    /// Reasoning effort level passed to the child runtime (low|medium|high|xhigh|max)
    #[arg(long)]
    pub effort: Option<String>,

    /// Execution/permission mode passed to the child runtime (e.g. accept-edits, auto, plan)
    #[arg(long)]
    pub mode: Option<String>,

    /// Base Git ref for the new `orq/<slug>` worktree branch [default: HEAD of the given `--repo` checkout/worktree]
    #[arg(long)]
    pub base_ref: Option<String>,

    /// Existing run slug in the same repository that this verifier will check
    #[arg(long)]
    pub reviews: Option<String>,

    /// Active design of this repository's project that the child becomes the designer of (only
    /// Central or the user)
    #[arg(long)]
    pub design: Option<String>,

    /// Design whose chosen proposal the child has to build: its file is copied to the run folder
    #[arg(long)]
    pub builds: Option<String>,

    /// Override worktree directory path (default: <repo_root>/.orq/<slug>)
    #[arg(long)]
    pub worktree_dir: Option<PathBuf>,

    /// Optional `hc` target machine (`hc run --on <machine>`)
    #[arg(long)]
    pub on: Option<String>,

    /// Inline task text (mutually exclusive with --task-file)
    #[arg(long)]
    pub task: Option<String>,

    /// Path to a file containing the task text (mutually exclusive with --task)
    #[arg(long)]
    pub task_file: Option<PathBuf>,

    /// Pass `--no-notify` to `hc run` (suppress parent terminal notifications)
    #[arg(long)]
    pub no_notify: bool,

    /// Skip the post-spawn `agy` "Trust this folder?" watcher
    #[arg(long)]
    pub no_auto_trust: bool,

    /// Output JSON instead of human summary
    #[arg(long)]
    pub json: bool,

    /// Path or command name for `herdr-core` (`hc`) binary
    #[arg(long, env = "VESAPA_GALAXY_HC_BIN", default_value = "hc")]
    pub hc_bin: String,

    /// Path or command name for Antigravity (`agy`) binary
    #[arg(long, env = "VESAPA_GALAXY_AGY_BIN", default_value = "agy")]
    pub agy_bin: String,

    /// Path or command name for Claude Code (`claude`) binary
    #[arg(long, env = "VESAPA_GALAXY_CLAUDE_BIN", default_value = "claude")]
    pub claude_bin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunMeta {
    pub slug: String,
    pub repo_name: String,
    pub repo_root: PathBuf,
    pub worktree: PathBuf,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    pub runtime: RuntimeKind,
    pub role: RoleKind,
    pub account: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    pub hc_address: String,
    pub hc_name: String,
    pub machine: Option<String>,
    pub parent_terminal: Option<String>,
    /// Slug of the run that spawned this one: `Some(None)` (`null`) when no run did, and `None`
    /// (no such key) in metadata older than this field or when it cannot be known.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_or_null"
    )]
    pub parent_run: Option<Option<String>>,
    pub created_at: String,
    #[serde(default)]
    pub closed_at: Option<String>,
    #[serde(default)]
    pub reviews: Option<String>,
    pub prompt_file: PathBuf,
    pub report_file: PathBuf,
    /// Only in runs of earlier versions, which gave the child a `learnings.md` to write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learnings_file: Option<PathBuf>,
    pub tmp_dir: PathBuf,
}

fn present_or_null<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpawnOutput {
    #[serde(flatten)]
    pub meta: RunMeta,
    pub auto_trusted: bool,
}

struct RepoContext {
    repo_name: String,
    repo_root: PathBuf,
    source_root: PathBuf,
    git_dir: PathBuf,
    git_common_dir: PathBuf,
}

impl RepoContext {
    fn is_linked_worktree(&self) -> bool {
        self.git_dir != self.git_common_dir
    }
}

struct RotatedReport {
    report_path: PathBuf,
    previous_path: PathBuf,
    previous_backup: Option<PathBuf>,
}

impl RotatedReport {
    /// Keeps the rotated state (`report.previous.md` holds the old report) and removes any
    /// staged backup of an even older `report.previous.md`.
    fn commit(mut self) {
        if let Some(backup) = self.previous_backup.take() {
            let _ = fs::remove_file(&backup);
        }
    }

    /// Restores `report.md` and any backed-up `report.previous.md` to their pre-spawn state.
    fn restore(mut self) {
        let _ = fs::rename(&self.previous_path, &self.report_path);
        if let Some(backup) = self.previous_backup.take() {
            let _ = fs::rename(&backup, &self.previous_path);
        }
    }
}

/// What `spawn` writes in the folder of a run besides the report.
const SPAWN_FILES: [&str; 5] = ["prompt.md", "role.md", ".agents", BUILDS_FILE, BUILDS_COPY];

/// Which proposal the run builds, and the copy of it that the run was given.
const BUILDS_FILE: &str = "design.json";
const BUILDS_COPY: &str = "design.html";

/// How many working folders, `tmp/v1` onwards, a designer publishes from without being asked.
const DESIGN_ROUNDS: u32 = 30;

/// The `SPAWN_FILES` of a closed run of the same name, set aside while the new ones are written.
struct StagedFiles {
    /// Each path that this spawn may write, and where what was there is now, if anything was.
    entries: Vec<(PathBuf, Option<PathBuf>)>,
}

impl StagedFiles {
    /// A link is moved, not followed. A folder where a file goes is left, so the write fails.
    fn stage(run_dir: &Path) -> Result<Self> {
        let mut staged = Self {
            entries: Vec::new(),
        };
        for name in SPAWN_FILES {
            let path = run_dir.join(name);
            let backup = match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() && name != ".agents" => continue,
                Ok(_) => {
                    let backup = pick_backup_path(run_dir, name);
                    if let Err(err) = fs::rename(&path, &backup) {
                        staged.restore();
                        return Err(err)
                            .with_context(|| format!("failed to set aside {}", path.display()));
                    }
                    Some(backup)
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => None,
                Err(err) => {
                    staged.restore();
                    return Err(err)
                        .with_context(|| format!("failed to inspect {}", path.display()));
                }
            };
            staged.entries.push((path, backup));
        }
        Ok(staged)
    }

    fn commit(self) {
        for backup in self.entries.into_iter().filter_map(|(_, backup)| backup) {
            remove_entry(&backup);
        }
    }

    fn restore(self) {
        for (path, backup) in self.entries {
            remove_entry(&path);
            if let Some(backup) = backup {
                let _ = fs::rename(backup, path);
            }
        }
    }
}

/// Removes a file, a link or a folder with what is in it, never following a link.
fn remove_entry(path: &Path) {
    let _ = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        _ => fs::remove_file(path),
    };
}

struct RollbackGuard<'a> {
    paths: &'a Paths,
    hc: &'a HcClient,
    repo_root: PathBuf,
    worktree: PathBuf,
    branch: String,
    run_dir: PathBuf,
    created_worktree: bool,
    created_run_dir: bool,
    rotated_report: Option<RotatedReport>,
    staged_files: Option<StagedFiles>,
    /// Address of the launched terminal. Not its name: that could be another terminal's address.
    launched: Option<String>,
    /// True when `hc run` failed and we could not confirm every terminal of this slug ended.
    terminal_may_be_running: bool,
    /// Why the worktree, branch and run folder must stay, and what to do about them.
    keep: Option<String>,
    /// The design that got this run as its designer, and who it had before.
    assigned: Option<(String, String, Option<String>)>,
    /// Folders made inside a run folder that was already there.
    made: Vec<PathBuf>,
    armed: bool,
}

impl<'a> RollbackGuard<'a> {
    fn disarm(&mut self) {
        self.armed = false;
        if let Some(rotated) = self.rotated_report.take() {
            rotated.commit();
        }
        if let Some(staged) = self.staged_files.take() {
            staged.commit();
        }
    }

    /// `hc run` failed, but it may have started the terminal before failing. Ends every terminal
    /// with this run's labels: the slug lock is held, and `check_slug_is_free` saw none before.
    /// If one may still be running, keeps what it works in, and says so.
    fn end_unconfirmed_launch(&mut self, slug: &str, err: anyhow::Error) -> anyhow::Error {
        let ended = self
            .hc
            .ls(true, &[("galaxy", "1"), ("slug", slug)])
            .and_then(|found| {
                for terminal in found {
                    if terminal.state.as_deref() != Some("finished") {
                        match self.hc.kill(&terminal.address) {
                            Ok(()) => {}
                            Err(err) if is_not_found(&err) => continue,
                            Err(err) => return Err(err),
                        }
                    }
                    // Ended is what matters: a finished terminal left in the list does no harm
                    let _ = self.hc.rm(&terminal.address);
                }
                Ok(())
            });
        if let Err(why) = ended {
            self.terminal_may_be_running = true;
            self.keep = Some(format!(
                "a terminal of '{slug}' may still be running there ({why:#}); check `{} ls --all --label slug={slug}`, end it, then remove them",
                self.hc.bin()
            ));
        }
        self.fail(err)
    }

    /// Undoes the spawn and adds to `err` what it had to keep.
    fn fail(&mut self, err: anyhow::Error) -> anyhow::Error {
        match self.rollback() {
            Some(reason) => err.context(format!(
                "kept its worktree {}, branch '{}' and run folder {}, since {reason}",
                self.worktree.display(),
                self.branch,
                self.run_dir.display(),
            )),
            None => err,
        }
    }

    /// Returns why the worktree, branch and run folder were kept, if they were.
    fn rollback(&mut self) -> Option<String> {
        if !self.armed {
            return None;
        }
        self.armed = false;

        if let Some((id, run, previous)) = self.assigned.take()
            && let Err(err) = design::restore_designer(self.paths, &id, &run, previous)
        {
            eprintln!("warning: design '{id}' still names '{run}' as its designer: {err:#}");
        }
        for folder in self.made.drain(..) {
            let _ = fs::remove_dir_all(folder);
        }

        if let Some(address) = self.launched.as_deref() {
            let _ = self.hc.kill(address);
            let _ = self.hc.rm(address);
        }

        if let Some(rotated) = self.rotated_report.take() {
            if self.terminal_may_be_running {
                // Keep the rotated state so a possibly-running terminal never mistakes or
                // overwrites the previous run's report, and drop the staged backup dotfile.
                rotated.commit();
            } else {
                rotated.restore();
            }
        }
        if let Some(staged) = self.staged_files.take() {
            if self.terminal_may_be_running {
                staged.commit();
            } else {
                staged.restore();
            }
        }

        // Git fails if a worktree disappears while another command looks at them all
        let worktrees_lock = match self.keep {
            Some(_) => None,
            None => match RunLock::worktrees(self.paths) {
                Ok(lock) => Some(lock),
                Err(why) => {
                    self.keep = Some(format!(
                        "`.worktrees.lock` cannot be taken ({why:#}), and removing a worktree without it may break another command that looks at them; remove them once it can"
                    ));
                    None
                }
            },
        };
        if self.keep.is_some() {
            return self.keep.take();
        }

        if self.created_worktree {
            if worktree::remove(&self.repo_root, &self.worktree, true).is_err() {
                // Without its folder git only forgets this one, while `git worktree prune` would
                // forget every worktree whose folder is away right now
                let _ = fs::remove_dir_all(&self.worktree);
                let _ = worktree::remove(&self.repo_root, &self.worktree, true);
            }

            let _ = Command::new("git")
                .arg("-C")
                .arg(&self.repo_root)
                .args(["branch", "-D", &self.branch])
                .status();
        }

        drop(worktrees_lock);

        if self.created_run_dir {
            let _ = fs::remove_dir_all(&self.run_dir);
        }
        None
    }
}

impl Drop for RollbackGuard<'_> {
    fn drop(&mut self) {
        let _ = self.rollback();
    }
}

/// Spawns a child worker or sub-orchestrator in an isolated git worktree via `hc run --bg`.
pub fn spawn(paths: &Paths, hc: &HcClient, mut args: SpawnArgs) -> Result<SpawnOutput> {
    // 1. Validate slug
    let slug = args.name.clone();
    validate_slug(&slug)?;

    // 2. A run may only spawn workers for its own task
    let caller = guard::resolve_caller(hc)?;
    if let Caller::Run(run) = &caller
        && run.role == RoleKind::SubOrchestrator.as_str()
        && (args.design.is_some() || args.role == Some(RoleKind::Designer))
    {
        bail!(
            "refusing to spawn: only Central or the user may start a designer; ask your parent for it (`--role worker` is what the leader '{}' can start)",
            run.slug
        );
    }
    let task_file = match (&caller, args.task_file.as_deref()) {
        (Caller::Run(run), file) => {
            guard::check_run_may_spawn(run, args.role)?;
            file.map(|f| guard::check_task_file(paths, run, f))
                .transpose()?
        }
        (Caller::User { .. }, file) => file.map(Path::to_path_buf),
    };
    let task_text = resolve_task_text(args.task.as_deref(), task_file.as_deref())?;

    // Flags win over `[defaults]` in config.toml, which falls back to built-in defaults
    let defaults = brain::load_config(paths)?.defaults;
    let runtime = args.runtime.unwrap_or(defaults.runtime);
    if runtime == RuntimeKind::Claude {
        let set = |value: Option<String>| {
            let value = value?.trim().to_string();
            (!value.is_empty()).then_some(value)
        };
        args.model = args.model.or_else(|| set(defaults.claude_model));
        args.effort = args.effort.or_else(|| set(defaults.claude_effort));
    }
    // The processors of another machine are others
    let cpu_limit = match defaults.cpus.as_deref().map(str::trim) {
        Some(cpus) if !cpus.is_empty() && args.on.is_none() => cpu_limit(cpus)?,
        _ => Vec::new(),
    };
    let role = resolve_role(
        args.role,
        args.reviews.as_deref(),
        args.design.as_deref(),
        args.builds.as_deref(),
        match &caller {
            Caller::Run(_) => RoleKind::Worker,
            Caller::User { .. } => defaults.role,
        },
    )?;

    // Validate runtime-specific flags early before mutating any state. Only the flag is
    // rejected: a configured default account is simply irrelevant to `claude`.
    if runtime == RuntimeKind::Claude && args.account.is_some() {
        bail!("--account is only valid for --runtime agy (not claude)");
    }
    if let (Some(machine), Some(_)) = (args.on.as_deref(), args.design.as_ref()) {
        bail!("a designer works on the designs of this machine: drop `--on {machine}`");
    }
    // The account settings of an `agy` child are on the machine that runs it
    if role == RoleKind::Verifier && runtime == RuntimeKind::Agy && args.on.is_some() {
        bail!(
            "an `agy` verifier cannot run with --on: the rules that keep it from editing go in this machine's account settings; use --runtime claude, or drop --on"
        );
    }

    // 3. Resolve target git repository
    let repo_ctx = resolve_repo(&args.repo)?;
    if let Caller::Run(run) = &caller {
        check_own_repository(paths, &repo_ctx, &run.slug)?;
        // Both locks below would be the same file, and it would wait for itself forever
        if run.slug == slug {
            bail!("refusing to spawn: '{slug}' is this run's own name; choose another --name");
        }
    }

    // Validate `--reviews` target early (before mutating git, run dirs, or launching `hc`).
    let reviewed_run = match args.reviews.as_deref() {
        Some(target_slug) => Some(resolve_reviewed_run(paths, &repo_ctx, &slug, target_slug)?),
        None => None,
    };

    // What the run has to build: the chosen proposal, or what the reviewed run was given
    let builds = match (args.builds.as_deref(), reviewed_run.as_ref()) {
        (Some(id), _) => Some(chosen_proposal(paths, id)?),
        (None, Some(target)) => reviewed_proposal(paths, &target.slug)?,
        (None, None) => None,
    };
    if let (Some(machine), Some((built, _))) = (args.on.as_deref(), builds.as_ref()) {
        bail!(
            "the file of design '{}' is copied on this machine: drop `--on {machine}`",
            built.id
        );
    }

    // Refuse local `claude` spawns in repositories Claude Code does not trust yet, before
    // mutating git, run directories, or starting anything via `hc`.
    if runtime == RuntimeKind::Claude && args.on.is_none() {
        check_claude_repo_trust(paths, &repo_ctx)?;
    }

    // 4. Hold the new run's lock and its parent's until the child is on record, so that neither a
    // second `spawn` of this slug nor a `close` of the parent can miss it.
    let run_dir = paths.run_dir(&slug)?;
    let Some(_own_lock) = RunLock::try_exclusive(paths, &slug)? else {
        bail!("another command is spawning or closing '{slug}' right now; try again when it ends");
    };
    let parent_lock = match &caller {
        Caller::Run(run) => {
            let lock = RunLock::wait_shared(paths, &run.slug)?;
            check_parent_still_open(paths, hc, run)?;
            Some(lock)
        }
        Caller::User { .. } => None,
    };
    check_slug_is_free(paths, hc, &slug, &run_dir)?;

    // 5. Resolve agy account (if applicable) before creating worktree
    let agy_bin = resolve_bin(&args.agy_bin, "agy");
    let claude_bin = resolve_bin(&args.claude_bin, "claude");
    let (resolved_account, agy_env_vars) = match runtime {
        RuntimeKind::Agy => {
            let requested = args.account.as_deref().unwrap_or(&defaults.account);
            let acct = resolve_agy_account(paths, requested, agy_bin)?;
            let env_vars = accounts::build_agy_env(paths, &acct)?;
            if accounts::is_setup_pending(&accounts::account_home(paths, &acct)) {
                eprintln!(
                    "warning: agy account '{acct}' has not finished its first-run setup; the child will wait for it. Finish it with `hc attach {slug}`"
                );
            }
            (Some(acct), env_vars)
        }
        RuntimeKind::Claude => (None, Vec::new()),
    };

    // Where the rules of an `agy` verifier or designer go must be readable before anything is
    // created
    if role.is_limited()
        && let Some(acct) = resolved_account.as_deref()
    {
        let home = accounts::account_home(paths, acct);
        let limits = Limits::new(&run_dir, &repo_ctx.repo_root, &[]);
        if agy_settings_for_child(&home, &slug, None, role, Some(&limits)).is_none() {
            return Err(no_limits_error(&home, role));
        }
    }

    // 6. Compute worktree & branch paths and verify no collision
    let branch = format!("orq/{slug}");
    if git_branch_exists(&repo_ctx.repo_root, &branch)? {
        bail!(
            "git branch '{branch}' already exists in {}; choose a different --name or delete the branch first",
            repo_ctx.repo_root.display()
        );
    }

    let (worktree_path, using_default_orq_dir) =
        compute_worktree_path(&repo_ctx.repo_root, &slug, args.worktree_dir.as_deref())?;
    if fs::symlink_metadata(&worktree_path).is_ok() {
        bail!("worktree path already exists: {}", worktree_path.display());
    }

    // Check reusable run-folder report paths before mutating git so a directory at `report.md`
    // or `report.previous.md` fails cleanly without leaving a half-made spawn.
    check_report_rotation_paths(&run_dir)?;

    // Read the rules of the role before mutating git so read errors fail cleanly
    let rules = load_role_rules(paths, role)?;
    warn_old_templates(paths);
    brain::warn_old_projects(paths);
    let learnings = brain::learnings_for(paths, &repo_ctx.repo_root, &repo_ctx.repo_name)?;
    // The project of a design is the name of its learnings file, or of the folder of its repository
    let notes = learnings
        .as_ref()
        .and_then(|l| l.path.file_stem()?.to_str());
    let designing = match args.design.as_deref() {
        Some(id) => {
            let shown = design::active_design(paths, id)?;
            check_design_project(&shown, &repo_ctx, notes)?;
            if let Some(other) = shown.design.designer.as_deref()
                && other != slug
            {
                check_designer_is_gone(paths, hc, id, other)?;
            }
            Some(shown)
        }
        None => None,
    };
    if let Some(id) = args.builds.as_deref() {
        check_design_project(&design::show_design(paths, id)?, &repo_ctx, notes)?;
    }
    if let Some(found) = learnings.as_ref()
        && found.bytes > brain::LEARNINGS_LIMIT
    {
        eprintln!(
            "warning: {} is {} bytes, over the {} (8 KB) limit: cut it. The child gets all of it",
            found.path.display(),
            found.bytes,
            brain::LEARNINGS_LIMIT
        );
    }
    let learnings = learnings.map(|l| l.text).filter(|text| !text.is_empty());

    // Resolve the base commit before mutating git, always as seen from the `--repo` checkout:
    // `--base-ref`, or the reviewed run's branch, or the commit that checkout is on.
    let source = &repo_ctx.source_root;
    let (base_commit, base_desc) = match (args.base_ref.as_deref(), reviewed_run.as_ref()) {
        (Some(explicit), _) => (
            resolve_commit(source, explicit)
                .with_context(|| format!("--base-ref '{explicit}' does not name a commit"))?,
            format!("ref '{explicit}'"),
        ),
        (None, Some(target)) => {
            if !git_branch_exists(&repo_ctx.repo_root, &target.branch)? {
                bail!(
                    "reviewed run '{}' branch '{}' does not exist in {}; pass --base-ref to verify another ref",
                    target.slug,
                    target.branch,
                    repo_ctx.repo_root.display()
                );
            }
            (
                resolve_commit(source, &format!("refs/heads/{}", target.branch))?,
                format!("reviewed branch '{}'", target.branch),
            )
        }
        (None, None) => {
            let commit = resolve_commit(source, "HEAD").with_context(|| {
                format!(
                    "{} has no commit to start from; make a first commit and spawn again",
                    source.display()
                )
            })?;
            let desc = format!("commit {}", &commit[..commit.len().min(12)]);
            (commit, desc)
        }
    };

    let review_commit_range = reviewed_run
        .as_ref()
        .map(|target| resolve_review_commit_range(&repo_ctx, &base_commit, target));

    if repo_ctx.is_linked_worktree()
        && let Ok(dirty) = dirty_count(source)
        && dirty > 0
    {
        eprintln!(
            "warning: worktree {} has {} uncommitted change(s); child '{}' starts from {} and will not see uncommitted changes",
            source.display(),
            dirty,
            slug,
            base_desc,
        );
    }

    // Create worktree (and ensure .orq/ is locally excluded)
    if using_default_orq_dir {
        ensure_orq_dir(&repo_ctx.repo_root)?;
        ensure_orq_git_exclude(&repo_ctx.git_common_dir)?;
    } else if let Some(parent) = worktree_path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create parent directory for worktree {}",
                worktree_path.display()
            )
        })?;
    }

    let worktrees_lock = RunLock::worktrees(paths)?;
    create_git_worktree(&repo_ctx.repo_root, &branch, &worktree_path, &base_commit)?;
    drop(worktrees_lock);
    let canonical_worktree = fs::canonicalize(&worktree_path).unwrap_or(worktree_path);

    let mut rollback = RollbackGuard {
        paths,
        hc,
        repo_root: repo_ctx.repo_root.clone(),
        worktree: canonical_worktree.clone(),
        branch: branch.clone(),
        run_dir: run_dir.clone(),
        created_worktree: true,
        created_run_dir: false,
        rotated_report: None,
        staged_files: None,
        launched: None,
        terminal_may_be_running: false,
        keep: None,
        assigned: None,
        made: Vec::new(),
        armed: true,
    };

    // 7. Create runs/<slug> (0700) and runs/<slug>/tmp (0700), rotate any old report.md to
    // report.previous.md before starting the terminal, and render prompt.md (0600)
    let created_run_dir = prepare_run_dirs(paths, &run_dir).map_err(|err| rollback.fail(err))?;
    rollback.created_run_dir = created_run_dir;
    if !created_run_dir {
        rollback.rotated_report =
            rotate_previous_report(&run_dir).map_err(|err| rollback.fail(err))?;
        rollback.staged_files =
            Some(StagedFiles::stage(&run_dir).map_err(|err| rollback.fail(err))?);
    }

    let tmp_dir = run_dir.join("tmp");
    let prompt_file = run_dir.join("prompt.md");
    let report_file = run_dir.join("report.md");
    let meta_file = run_dir.join("meta.json");

    let env_parent_terminal = guard::caller_terminal_id();

    let review_ctx =
        reviewed_run
            .as_ref()
            .zip(review_commit_range.as_ref())
            .map(|(target, commit_range)| ReviewContext {
                slug: &target.slug,
                branch: &target.branch,
                commit_range,
            });

    let mut design_section = String::new();
    let build_copy = match &builds {
        Some((built, bytes)) => {
            let copy = run_dir.join(BUILDS_COPY);
            let record = serde_json::to_vec_pretty(built).context("failed to serialize design");
            record
                .and_then(|record| write_file_atomic_0600(&run_dir.join(BUILDS_FILE), &record))
                .and_then(|()| write_file_atomic_0600(&copy, bytes))
                .map_err(|err| rollback.fail(err))?;
            render_builds(
                &mut design_section,
                built,
                &copy,
                role == RoleKind::Verifier,
            );
            Some(copy)
        }
        None => None,
    };
    if let Some(shown) = &designing {
        let id = shown.design.id.as_str();
        let first = tmp_dir.join("v1");
        if fs::symlink_metadata(&first).is_err() {
            rollback.made.push(first.clone());
        }
        design::checkout_into_run(paths, id, &slug, &first)
            .and_then(|_| design::take_designer(paths, id, &slug, shown.design.designer.as_deref()))
            .map(|previous| {
                rollback.assigned = Some((id.to_string(), slug.clone(), previous));
            })
            .map_err(|err| rollback.fail(err))?;
        render_designer(&mut design_section, shown, &tmp_dir);
    }

    let prompt_text = render_prompt(&PromptContext {
        slug: &slug,
        repo_name: &repo_ctx.repo_name,
        repo_root: &repo_ctx.repo_root,
        worktree: &canonical_worktree,
        branch: &branch,
        task_text: &task_text,
        tmp_dir: &tmp_dir,
        report_file: &report_file,
        learnings: learnings.as_deref(),
        parent_terminal: env_parent_terminal.as_deref(),
        review: review_ctx,
        design: &design_section,
    });

    write_file_atomic_0600(&prompt_file, prompt_text.as_bytes())
        .map_err(|err| rollback.fail(err))?;
    let role_file =
        write_role_files(&run_dir, role, runtime, &rules).map_err(|err| rollback.fail(err))?;
    let limits = role.is_limited().then(|| {
        let mut worktrees: Vec<&Path> = vec![&canonical_worktree];
        worktrees.extend(
            reviewed_run
                .as_ref()
                .map(|target| target.worktree.as_path()),
        );
        let mut limits = Limits::new(&run_dir, &repo_ctx.repo_root, &worktrees);
        limits.design = designing.as_ref().map(|shown| DesignRules {
            id: shown.design.id.clone(),
            tmp: tmp_dir.clone(),
        });
        limits
    });
    // A `claude` that is not limited still has to read the proposal, outside its worktree
    let claude_settings = limits.as_ref().map(Limits::claude).or_else(|| {
        build_copy.as_ref().map(|copy| {
            json!({ "permissions": { "allow": [format!("Read(/{})", copy.display())] } })
                .to_string()
        })
    });

    // 8. Build child command argv and call hc.run_bg
    let agy_settings = match resolved_account.as_deref() {
        // With `--on` the account settings live on the other machine, so they can't be merged here
        Some(acct) if args.on.is_none() => agy_settings_for_child(
            &accounts::account_home(paths, acct),
            &slug,
            // A shell would run the text of a message as a command
            env_parent_terminal
                .as_deref()
                .filter(|id| guard::is_agent_terminal(hc, id)),
            role,
            limits.as_ref(),
        ),
        _ => None,
    };
    if let (Some(acct), Some(_), None) = (resolved_account.as_deref(), &limits, &agy_settings) {
        // Again, in case the file changed since it was checked
        let home = accounts::account_home(paths, acct);
        return Err(rollback.fail(no_limits_error(&home, role)));
    }
    let mut child_argv = cpu_limit;
    child_argv.extend(build_child_argv(
        paths,
        &args,
        runtime,
        agy_settings.as_deref(),
        claude_settings.as_deref(),
        role,
        &role_file,
        resolved_account.as_deref(),
        &agy_env_vars,
        agy_bin,
        claude_bin,
        &prompt_text,
    ));

    let mut labels = vec![
        ("galaxy".to_string(), "1".to_string()),
        ("slug".to_string(), slug.clone()),
        ("repo".to_string(), repo_ctx.repo_name.clone()),
        ("role".to_string(), role.as_str().to_string()),
        ("runtime".to_string(), runtime.as_str().to_string()),
        (
            "account".to_string(),
            resolved_account
                .clone()
                .unwrap_or_else(|| "none".to_string()),
        ),
        ("branch".to_string(), branch.clone()),
        // Without meta.json, `close` removes it only where hc started the terminal
        (
            "worktree".to_string(),
            canonical_worktree.to_string_lossy().into_owned(),
        ),
    ];
    if let Some(target) = reviewed_run.as_ref() {
        labels.push(("reviews".to_string(), target.slug.clone()));
    }

    let hc_result = hc
        .run_bg(&HcRunSpec {
            name: slug.clone(),
            cwd: canonical_worktree.clone(),
            machine: args.on.clone(),
            labels,
            no_notify: args.no_notify,
            argv: child_argv,
        })
        .with_context(|| format!("failed to launch child '{slug}' via `{}`", hc.bin()))
        .map_err(|err| rollback.end_unconfirmed_launch(&slug, err))?;

    rollback.launched = Some(hc_result.address.clone());

    // 9. Write runs/<slug>/meta.json (0600, atomic)
    let parent_terminal = hc_result
        .parent
        .clone()
        .filter(|s| !s.is_empty())
        .or(env_parent_terminal);

    let meta = RunMeta {
        slug: slug.clone(),
        repo_name: repo_ctx.repo_name,
        repo_root: repo_ctx.repo_root,
        worktree: canonical_worktree,
        branch,
        base_commit: Some(base_commit),
        runtime,
        role,
        account: resolved_account,
        model: args.model,
        effort: args.effort,
        mode: args.mode,
        hc_address: hc_result.address,
        hc_name: hc_result.name,
        machine: args.on,
        parent_terminal,
        parent_run: match caller {
            Caller::Run(run) => Some(Some(run.slug)),
            Caller::User { has_parent: false } => Some(None),
            // A helper terminal, maybe of a run: let `close` find out through `parent_terminal`
            Caller::User { has_parent: true } => None,
        },
        created_at: utc_now_rfc3339(),
        closed_at: None,
        reviews: reviewed_run.map(|r| r.slug),
        prompt_file,
        report_file,
        learnings_file: None,
        tmp_dir,
    };

    let meta_bytes = serde_json::to_vec_pretty(&meta).context("failed to serialize run metadata");
    meta_bytes
        .and_then(|bytes| write_file_atomic_0600(&meta_file, &bytes))
        .map_err(|err| rollback.fail(err))?;

    // Child is live and metadata is durably persisted; disarm rollback.
    rollback.disarm();
    drop(parent_lock);

    // 10. Bounded agy "Trust this folder?" watcher
    let auto_trusted = if runtime == RuntimeKind::Agy && !args.no_auto_trust {
        watch_and_auto_trust(hc, &meta.hc_address, &slug)
    } else {
        false
    };

    Ok(SpawnOutput { meta, auto_trusted })
}

pub fn format_spawn_summary(output: &SpawnOutput) -> String {
    let m = &output.meta;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Spawned '{}' ({}/{}) -> hc {} ({})",
        m.slug,
        m.runtime.as_str(),
        m.role.as_str(),
        m.hc_address,
        m.hc_name
    );
    if let Some(acct) = m.account.as_deref() {
        let _ = writeln!(out, "  account:   {acct}");
    }
    if let Some(machine) = m.machine.as_deref() {
        let _ = writeln!(out, "  machine:   {machine}");
    }
    if let Some(reviews) = m.reviews.as_deref() {
        let _ = writeln!(out, "  reviews:   {reviews}");
    }
    let _ = writeln!(
        out,
        "  repo:      {} ({})",
        m.repo_name,
        m.repo_root.display()
    );
    let _ = writeln!(out, "  branch:    {}", m.branch);
    let _ = writeln!(out, "  worktree:  {}", m.worktree.display());
    let _ = writeln!(out, "  prompt:    {}", m.prompt_file.display());
    let _ = writeln!(out, "  report:    {}", m.report_file.display());
    let _ = writeln!(out, "  tmp:       {}", m.tmp_dir.display());
    if m.runtime == RuntimeKind::Agy {
        let _ = writeln!(
            out,
            "  trust:     {}",
            if output.auto_trusted {
                "auto-accepted"
            } else {
                "not prompted / skipped"
            }
        );
    }
    out
}

fn resolve_task_text(task: Option<&str>, task_file: Option<&Path>) -> Result<String> {
    match (task, task_file) {
        (Some(_), Some(_)) => bail!("specify either --task or --task-file, not both"),
        (None, None) => bail!("a task is required: pass --task <text> or --task-file <path>"),
        (Some(inline), None) => {
            if inline.trim().is_empty() {
                bail!("--task cannot be empty");
            }
            Ok(inline.to_string())
        }
        (None, Some(path)) => {
            let content = fs::read_to_string(path)
                .with_context(|| format!("failed to read --task-file {}", path.display()))?;
            if content.trim().is_empty() {
                bail!("--task-file {} is empty", path.display());
            }
            Ok(content)
        }
    }
}

fn resolve_repo(repo: &Path) -> Result<RepoContext> {
    if !repo.exists() {
        bail!("repository path does not exist: {}", repo.display());
    }
    if !repo.is_dir() {
        bail!("repository path is not a directory: {}", repo.display());
    }
    let canonical_input = fs::canonicalize(repo)
        .with_context(|| format!("failed to canonicalize repository path {}", repo.display()))?;

    let source_root = rev_parse_path(&canonical_input, "--show-toplevel")
        .with_context(|| format!("path is not inside a Git repository: {}", repo.display()))?;
    let git_dir = rev_parse_path(&source_root, "--git-dir")?;
    let git_common_dir = rev_parse_path(&source_root, "--git-common-dir")?;

    // When `--repo` is a linked worktree, resolve the main checkout so project name, run metadata,
    // and default `.orq/<slug>` placement stay flat under it instead of nesting inside the
    // leader's worktree. Bare repos with worktrees have no main checkout and keep `source_root`.
    let repo_root = main_checkout(&source_root, &git_dir, &git_common_dir)
        .unwrap_or_else(|| source_root.clone());

    let repo_name = repo_root
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .with_context(|| {
            format!(
                "failed to derive repository name from {}",
                repo_root.display()
            )
        })?;

    Ok(RepoContext {
        repo_name,
        repo_root,
        source_root,
        git_dir,
        git_common_dir,
    })
}

/// The main checkout of the repository that `path` is in; `None` if it is in none.
pub(crate) fn main_repo_root(path: &Path) -> Option<PathBuf> {
    resolve_repo(path).ok().map(|repo| repo.repo_root)
}

/// A leader spawns only in the repository it works on.
fn check_own_repository(paths: &Paths, repo_ctx: &RepoContext, leader: &str) -> Result<()> {
    let meta = guard::load_run_meta(paths, &paths.run_dir(leader)?)?.with_context(|| {
        format!("refusing to spawn: the leader '{leader}' has no metadata to tell its repository")
    })?;
    if !is_same_repository(&meta, repo_ctx) {
        bail!(
            "refusing to spawn in {}: the leader '{leader}' may only spawn children in its own repository {}",
            repo_ctx.source_root.display(),
            meta.repo_root.display()
        );
    }
    Ok(())
}

/// Checked while holding the parent's lock.
fn check_parent_still_open(paths: &Paths, hc: &HcClient, parent: &guard::CallerRun) -> Result<()> {
    let is_open = guard::load_run_meta(paths, &paths.run_dir(&parent.slug)?)?
        .is_some_and(|m| m.closed_at.is_none());
    let is_live = guard::get_terminal(hc, &parent.address)?
        .is_some_and(|t| t.state.as_deref() != Some("finished"));
    if !is_open || !is_live {
        bail!("refusing to spawn: the leader '{}' is closed", parent.slug);
    }
    Ok(())
}

fn is_same_repository(run: &RunMeta, repo_ctx: &RepoContext) -> bool {
    let root = fs::canonicalize(&run.repo_root).unwrap_or_else(|_| run.repo_root.clone());
    root == repo_ctx.repo_root
        || rev_parse_path(&root, "--git-common-dir")
            .is_ok_and(|common| common == repo_ctx.git_common_dir)
}

fn resolve_reviewed_run(
    paths: &Paths,
    repo_ctx: &RepoContext,
    own_slug: &str,
    target_slug: &str,
) -> Result<RunMeta> {
    validate_slug(target_slug)
        .with_context(|| format!("invalid --reviews slug '{target_slug}'"))?;
    if target_slug == own_slug {
        bail!("--reviews cannot refer to this run's own slug '{own_slug}'");
    }

    let runs_dir = paths.runs_dir();
    if let Ok(meta) = fs::symlink_metadata(&runs_dir) {
        if meta.file_type().is_symlink() {
            bail!(
                "refusing to use symlinked runs directory: {}",
                runs_dir.display()
            );
        }
        if !meta.is_dir() {
            bail!(
                "runs path exists and is not a directory: {}",
                runs_dir.display()
            );
        }
    }

    let target_dir = paths.run_dir(target_slug)?;
    let dir_meta = match fs::symlink_metadata(&target_dir) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            bail!(
                "reviewed run '{target_slug}' not found (missing {})",
                target_dir.display()
            );
        }
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "failed to inspect reviewed run directory {}",
                    target_dir.display()
                )
            });
        }
    };
    if dir_meta.file_type().is_symlink() {
        bail!(
            "refusing to read symlinked run directory: {}",
            target_dir.display()
        );
    }
    if !dir_meta.is_dir() {
        bail!(
            "reviewed run path is not a directory: {}",
            target_dir.display()
        );
    }

    let meta_file = target_dir.join("meta.json");
    let file_meta = match fs::symlink_metadata(&meta_file) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            bail!(
                "reviewed run '{target_slug}' not found (missing {})",
                meta_file.display()
            );
        }
        Err(err) => {
            return Err(err).with_context(|| {
                format!("failed to inspect metadata file {}", meta_file.display())
            });
        }
    };
    if file_meta.file_type().is_symlink() {
        bail!(
            "refusing to read symlinked metadata file: {}",
            meta_file.display()
        );
    }
    if !file_meta.is_file() {
        bail!(
            "reviewed run metadata path is not a regular file: {}",
            meta_file.display()
        );
    }

    let raw = fs::read_to_string(&meta_file)
        .with_context(|| format!("failed to read metadata file {}", meta_file.display()))?;
    let reviewed: RunMeta = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse metadata file {}", meta_file.display()))?;

    if !is_same_repository(&reviewed, repo_ctx) {
        bail!(
            "reviewed run '{target_slug}' belongs to repository '{}' ({}), not '{}' ({})",
            reviewed.repo_name,
            reviewed.repo_root.display(),
            repo_ctx.repo_name,
            repo_ctx.repo_root.display()
        );
    }

    Ok(reviewed)
}

/// The proposal a run builds, kept in its folder as `design.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Builds {
    id: String,
    file: String,
    width: u32,
    height: u32,
}

fn check_design_project(
    shown: &DesignShow,
    repo_ctx: &RepoContext,
    notes: Option<&str>,
) -> Result<()> {
    let (id, project) = (&shown.design.id, shown.design.project.as_str());
    if project != repo_ctx.repo_name && notes != Some(project) {
        bail!(
            "design '{id}' is of project '{project}', and {} is '{}': give the repository of '{project}' to `--repo`, or create a design with `vesapa-galaxy design new <new-id> --project {} --brief <text>`",
            repo_ctx.repo_root.display(),
            repo_ctx.repo_name,
            repo_ctx.repo_name
        );
    }
    Ok(())
}

/// A design has one designer at work: `other`, which it names, must not be running.
fn check_designer_is_gone(paths: &Paths, hc: &HcClient, id: &str, other: &str) -> Result<()> {
    // Held by whoever is starting or closing it
    if RunLock::try_exclusive(paths, other)?.is_none() {
        bail!(
            "'{other}', the designer of design '{id}', is being started or closed right now; try again when that ends"
        );
    }
    if guard::run_terminal(hc, other)?.is_some_and(|t| t.state.as_deref() != Some("finished")) {
        bail!(
            "design '{id}' already has a designer at work, '{other}': send it the change with `vesapa-galaxy send {other} \"<the change>\"` (after `vesapa-galaxy design change {id} <file>`), or close it first with `vesapa-galaxy close {other}`"
        );
    }
    Ok(())
}

/// The chosen proposal of design `id`, and its file.
fn chosen_proposal(paths: &Paths, id: &str) -> Result<(Builds, Vec<u8>)> {
    let chosen = design::read_chosen(paths, id)?;
    let built = Builds {
        id: id.to_string(),
        file: chosen.file,
        width: chosen.width,
        height: chosen.height,
    };
    Ok((built, chosen.bytes))
}

/// What the run `slug` was given to build, if anything: the same file, even if the design changed.
fn reviewed_proposal(paths: &Paths, slug: &str) -> Result<Option<(Builds, Vec<u8>)>> {
    let dir = paths.run_dir(slug)?;
    let record = dir.join(BUILDS_FILE);
    if fs::symlink_metadata(&record).is_err() {
        return Ok(None);
    }
    let raw = read_regular_file_no_follow(&record, "design of the reviewed run", None)?;
    let built = serde_json::from_slice(&raw)
        .with_context(|| format!("failed to parse {}", record.display()))?;
    let bytes = read_regular_file_no_follow(
        &dir.join(BUILDS_COPY),
        "design that the reviewed run was given",
        Some(MAX_ARTBOARD_BYTES),
    )?;
    Ok(Some((built, bytes)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ReviewCommitRange {
    Range(String),
    NoCommits { tip: String },
    MissingBase { tip: String },
    RebasedBase { base: String, tip: String },
    UnresolvedRef { target: String },
}

fn short_commit(hash: &str) -> String {
    hash.chars().take(12).collect()
}

fn is_same_path(a: &Path, b: &Path) -> bool {
    let ca = fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

fn git_merge_base(repo_root: &Path, left: &str, right: &str) -> Option<String> {
    Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["merge-base", left, right])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

fn git_is_ancestor(repo_root: &Path, ancestor: &str, descendant: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .status()
        .is_ok_and(|s| s.success())
}

fn resolve_review_commit_range(
    repo_ctx: &RepoContext,
    target_ref: &str,
    reviewed: &RunMeta,
) -> ReviewCommitRange {
    let Ok(tip) = resolve_commit(&repo_ctx.repo_root, target_ref) else {
        return ReviewCommitRange::UnresolvedRef {
            target: target_ref.to_string(),
        };
    };
    let tip_short = short_commit(&tip);

    // Compare against the checkout passed in `--repo`. Only fall back to the main checkout when
    // `--repo` is the reviewed run's own worktree (whose HEAD is `tip`) and `base_commit` is absent.
    let mut base_head = resolve_commit(&repo_ctx.source_root, "HEAD").ok();
    if base_head.as_deref() == Some(tip.as_str())
        && repo_ctx.source_root != repo_ctx.repo_root
        && reviewed.base_commit.is_none()
        && is_same_path(&repo_ctx.source_root, &reviewed.worktree)
    {
        base_head = resolve_commit(&repo_ctx.repo_root, "HEAD").ok();
    }

    let merge_base = base_head.and_then(|head| git_merge_base(&repo_ctx.repo_root, &head, &tip));

    if let Some(base) = merge_base
        && base != tip
    {
        return ReviewCommitRange::Range(format!("{}..{tip_short}", short_commit(&base)));
    }

    // Computed range is empty (already merged or no commits) or has no common ancestor:
    // fall back to the start commit recorded in `meta.json`.
    let Some(recorded_raw) = reviewed
        .base_commit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ReviewCommitRange::MissingBase { tip: tip_short };
    };

    let Ok(recorded) = resolve_commit(&repo_ctx.repo_root, recorded_raw) else {
        return ReviewCommitRange::RebasedBase {
            base: short_commit(recorded_raw),
            tip: tip_short,
        };
    };

    if recorded == tip {
        return ReviewCommitRange::NoCommits { tip: tip_short };
    }

    if git_is_ancestor(&repo_ctx.repo_root, &recorded, &tip) {
        ReviewCommitRange::Range(format!("{}..{tip_short}", short_commit(&recorded)))
    } else {
        ReviewCommitRange::RebasedBase {
            base: short_commit(&recorded),
            tip: tip_short,
        }
    }
}

#[derive(Deserialize)]
struct ClaudeConfig {
    projects: Option<HashMap<String, Value>>,
}

/// Claude Code keys folder trust in `~/.claude.json` on the main checkout root rather than
/// individual linked worktrees. Which key it uses for a linked worktree of a submodule is not known,
/// so that case is `None`.
fn main_checkout_root(repo_ctx: &RepoContext) -> Option<PathBuf> {
    if repo_ctx.is_linked_worktree() && !repo_ctx.git_common_dir.ends_with(".git") {
        return None;
    }
    main_checkout(
        &repo_ctx.source_root,
        &repo_ctx.git_dir,
        &repo_ctx.git_common_dir,
    )
}

/// Checks whether Claude Code has accepted folder trust for `repo_root` itself
/// in `<real_home>/.claude.json`.
///
/// Claude Code keys trust on the git repository root and does not inherit trust from parent
/// folders. Unrelated entries in `projects` may have any JSON shape; returns `None` when the
/// file is missing, unreadable, invalid JSON, lacks a `projects` object, or this repository's
/// entry has an unexpected type. `None` does not stop the spawn: this check only spares a child
/// stuck at Claude Code's own trust dialog, which is what protects the folder.
fn claude_repo_trust(real_home: &Path, repo_root: &Path) -> Option<bool> {
    let raw = fs::read(real_home.join(".claude.json")).ok()?;
    let cfg: ClaudeConfig = serde_json::from_slice(&raw).ok()?;
    let projects = cfg.projects?;
    let entry = repo_root
        .to_str()
        .and_then(|key| projects.get(key))
        .or_else(|| {
            projects
                .iter()
                .find(|(path, _)| Path::new(path) == repo_root)
                .map(|(_, value)| value)
        });
    match entry {
        None | Some(Value::Null) => Some(false),
        Some(Value::Object(obj)) => match obj.get("hasTrustDialogAccepted") {
            Some(Value::Bool(trusted)) => Some(*trusted),
            None | Some(Value::Null) => Some(false),
            Some(_) => None,
        },
        Some(_) => None,
    }
}

fn check_claude_repo_trust(paths: &Paths, repo_ctx: &RepoContext) -> Result<()> {
    let Some(main_root) = main_checkout_root(repo_ctx) else {
        return Ok(());
    };
    if claude_repo_trust(&paths.real_home, &main_root) == Some(false) {
        bail!(
            "Claude Code does not trust {} yet; run `claude` in it once, choose \"Yes, I trust this folder\", exit, and spawn again",
            main_root.display()
        );
    }
    Ok(())
}

/// A slug names one open run at a time: children are found by name, so reusing the name of a run
/// that is open, or that still has open descendants, would lose them.
fn check_slug_is_free(paths: &Paths, hc: &HcClient, slug: &str, run_dir: &Path) -> Result<()> {
    let existing = guard::load_run_meta(paths, run_dir).with_context(|| {
        format!(
            "there is already a run '{slug}' with unreadable metadata; repair it, set it aside with `{}`, or choose another --name",
            guard::set_aside_command(paths, slug)
        )
    })?;
    let tree = RunTree::load(paths, hc)?;
    let mut live = tree.terminals.iter().filter(|t| guard::is_live(t));

    if let Some(found) = live.clone().find(|t| t.name == slug) {
        bail!(
            "a live hc terminal named '{slug}' already exists (address: {})",
            found.address
        );
    }
    if let Some(meta) = &existing
        && let Some(found) = live.find(|t| t.name == meta.hc_name || t.address == meta.hc_address)
    {
        bail!(
            "run '{slug}' ({}) is already tracked by a live hc terminal '{}' ({})",
            run_dir.join("meta.json").display(),
            found.name,
            found.address
        );
    }
    if existing.is_some_and(|m| m.closed_at.is_none()) {
        bail!(
            "there is already an open run '{slug}' ({}); run `vesapa-galaxy close {slug}` first or choose another --name",
            run_dir.join("meta.json").display()
        );
    }
    if let Some(child) = tree
        .open_runs()
        .find(|run| tree.tie_of_run(run, slug, &[]) == Tie::Descendant)
    {
        bail!(
            "an earlier run '{slug}' still has an open child '{child}'; run `vesapa-galaxy close {child}` first or choose another --name"
        );
    }
    Ok(())
}

fn resolve_agy_account(paths: &Paths, requested: &str, agy_bin: &str) -> Result<String> {
    match requested {
        "default" => Ok("default".to_string()),
        "auto" => {
            let reports = accounts::query_usage(paths, None, agy_bin)?;
            if let Some(best) = accounts::pick_best_account(&reports) {
                return Ok(best.to_string());
            }
            if reports
                .iter()
                .any(|r| r.name == "default" && accounts::auto_skip_reason(r).is_none())
            {
                return Ok("default".to_string());
            }
            if reports.is_empty() {
                bail!("failed to auto-select an agy account: no accounts found");
            }
            let details: Vec<String> = reports
                .iter()
                .map(|r| {
                    let reason =
                        accounts::auto_skip_reason(r).unwrap_or_else(|| "ineligible".to_string());
                    format!("{}: {reason}", r.name)
                })
                .collect();
            bail!(
                "failed to auto-select an agy account (no usable account): {}",
                details.join("; ")
            );
        }
        other => Ok(other.to_string()),
    }
}

fn git_branch_exists(repo_root: &Path, branch: &str) -> Result<bool> {
    let status = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .status()
        .with_context(|| {
            format!(
                "failed to check git branch '{branch}' in {}",
                repo_root.display()
            )
        })?;
    Ok(status.success())
}

fn compute_worktree_path(
    repo_root: &Path,
    slug: &str,
    worktree_override: Option<&Path>,
) -> Result<(PathBuf, bool)> {
    match worktree_override {
        Some(custom) => {
            let resolved = if custom.is_absolute() {
                custom.to_path_buf()
            } else {
                std::env::current_dir()
                    .context("failed to determine current working directory")?
                    .join(custom)
            };
            Ok((resolved, false))
        }
        None => Ok((repo_root.join(".orq").join(slug), true)),
    }
}

fn ensure_orq_dir(repo_root: &Path) -> Result<()> {
    let orq_dir = repo_root.join(".orq");
    match fs::symlink_metadata(&orq_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked .orq directory: {}",
                    orq_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    ".orq path exists and is not a directory: {}",
                    orq_dir.display()
                );
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            create_dir(&orq_dir, 0o755).with_context(|| {
                format!("failed to create .orq directory {}", orq_dir.display())
            })?;
            fs::set_permissions(&orq_dir, fs::Permissions::from_mode(0o755)).with_context(
                || format!("failed to set 0755 permissions on {}", orq_dir.display()),
            )?;
            Ok(())
        }
        Err(err) => Err(err)
            .with_context(|| format!("failed to inspect .orq directory {}", orq_dir.display())),
    }
}

fn ensure_orq_git_exclude(git_common_dir: &Path) -> Result<()> {
    let info_dir = git_common_dir.join("info");
    fs::create_dir_all(&info_dir)
        .with_context(|| format!("failed to create git info directory {}", info_dir.display()))?;

    let exclude_path = info_dir.join("exclude");
    let existing = match fs::read_to_string(&exclude_path) {
        Ok(content) => content,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            return Err(err).with_context(|| {
                format!("failed to read git exclude file {}", exclude_path.display())
            });
        }
    };

    if existing
        .lines()
        .any(|line| matches!(line.trim(), ".orq/" | ".orq"))
    {
        return Ok(());
    }

    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(".orq/\n");

    fs::write(&exclude_path, updated).with_context(|| {
        format!(
            "failed to update git exclude file {}",
            exclude_path.display()
        )
    })?;
    Ok(())
}

fn create_git_worktree(
    repo_root: &Path,
    branch: &str,
    worktree_path: &Path,
    base_ref: &str,
) -> Result<()> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["worktree", "add", "-b", branch])
        .arg(worktree_path)
        .arg(base_ref)
        .output()
        .with_context(|| {
            format!(
                "failed to run `git worktree add` for branch '{branch}' in {}",
                repo_root.display()
            )
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!(
            "`git -C {} worktree add -b {branch} {} {base_ref}` failed: {stderr}",
            repo_root.display(),
            worktree_path.display()
        );
    }

    Ok(())
}

fn prepare_run_dirs(paths: &Paths, run_dir: &Path) -> Result<bool> {
    fs::create_dir_all(&paths.data_dir).with_context(|| {
        format!(
            "failed to create data directory {}",
            paths.data_dir.display()
        )
    })?;

    let runs_dir = paths.runs_dir();
    ensure_private_dir(&runs_dir)?;

    let created_run_dir = match fs::symlink_metadata(run_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked run directory: {}",
                    run_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "run path exists and is not a directory: {}",
                    run_dir.display()
                );
            }
            set_mode_0700(run_dir)?;
            false
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            DirBuilder::new()
                .mode(0o700)
                .create(run_dir)
                .with_context(|| format!("failed to create run directory {}", run_dir.display()))?;
            set_mode_0700(run_dir)?;
            true
        }
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect run directory {}", run_dir.display()));
        }
    };

    let tmp_dir = run_dir.join("tmp");
    ensure_private_dir(&tmp_dir)?;

    Ok(created_run_dir)
}

fn check_report_rotation_paths(run_dir: &Path) -> Result<()> {
    match fs::symlink_metadata(run_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "refusing to use symlinked run directory: {}",
                    run_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "run path exists and is not a directory: {}",
                    run_dir.display()
                );
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect run directory {}", run_dir.display()));
        }
    }

    let report_path = run_dir.join("report.md");
    match fs::symlink_metadata(&report_path) {
        Ok(meta) => {
            if meta.is_dir() {
                bail!(
                    "cannot reuse run folder: {} is a directory; move or remove it first",
                    report_path.display()
                );
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect {}", report_path.display()));
        }
    }

    let previous_path = run_dir.join("report.previous.md");
    match fs::symlink_metadata(&previous_path) {
        Ok(meta) => {
            if meta.is_dir() {
                bail!(
                    "cannot rotate previous report: {} is a directory; move or remove it first",
                    previous_path.display()
                );
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect {}", previous_path.display()));
        }
    }

    Ok(())
}

fn rotate_previous_report(run_dir: &Path) -> Result<Option<RotatedReport>> {
    let report_path = run_dir.join("report.md");
    match fs::symlink_metadata(&report_path) {
        Ok(meta) => {
            if meta.is_dir() {
                bail!(
                    "cannot reuse run folder: {} is a directory; move or remove it first",
                    report_path.display()
                );
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect {}", report_path.display()));
        }
    }

    let previous_path = run_dir.join("report.previous.md");
    let previous_backup = match fs::symlink_metadata(&previous_path) {
        Ok(meta) => {
            if meta.is_dir() {
                bail!(
                    "cannot rotate previous report: {} is a directory; move or remove it first",
                    previous_path.display()
                );
            }
            let backup = pick_backup_path(run_dir, "report.previous.md");
            fs::rename(&previous_path, &backup).with_context(|| {
                format!(
                    "failed to stage previous report {} -> {}",
                    previous_path.display(),
                    backup.display()
                )
            })?;
            Some(backup)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect {}", previous_path.display()));
        }
    };

    if let Err(err) = fs::rename(&report_path, &previous_path) {
        if let Some(backup) = previous_backup.as_deref() {
            let _ = fs::rename(backup, &previous_path);
        }
        return Err(err).with_context(|| {
            format!(
                "failed to move previous report {} -> {}",
                report_path.display(),
                previous_path.display()
            )
        });
    }

    Ok(Some(RotatedReport {
        report_path,
        previous_path,
        previous_backup,
    }))
}

fn pick_backup_path(run_dir: &Path, name: &str) -> PathBuf {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    for attempt in 0u32.. {
        let candidate = if attempt == 0 {
            run_dir.join(format!(".{name}.bak.{pid}.{nanos}"))
        } else {
            run_dir.join(format!(".{name}.bak.{pid}.{nanos}.{attempt}"))
        };
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    unreachable!()
}

/// Creates a folder, or leaves it be if another process has just created it.
pub(crate) fn create_dir(path: &Path, mode: u32) -> io::Result<()> {
    match DirBuilder::new().mode(mode).create(path) {
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

pub(crate) fn ensure_private_dir(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!("refusing to use symlinked directory: {}", path.display());
            }
            if !meta.is_dir() {
                bail!("path exists and is not a directory: {}", path.display());
            }
            set_mode_0700(path)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            create_dir(path, 0o700)
                .with_context(|| format!("failed to create directory {}", path.display()))?;
            ensure_private_dir(path)
        }
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", path.display())),
    }
}

fn set_mode_0700(path: &Path) -> Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("failed to set 0700 permissions on {}", path.display()))
}

pub(crate) fn write_file_atomic_0600(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .with_context(|| format!("path has no parent directory: {}", path.display()))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}.{nanos}"));

    let write_res: Result<()> = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)
            .with_context(|| format!("failed to create temp file {}", tmp_path.display()))?;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("failed to set 0600 permissions on {}", tmp_path.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("failed to write temp file {}", tmp_path.display()))?;
        file.flush()
            .with_context(|| format!("failed to flush temp file {}", tmp_path.display()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "failed to atomically rename {} -> {}",
                tmp_path.display(),
                path.display()
            )
        });
    }

    Ok(())
}

fn no_limits_error(account_home: &Path, role: RoleKind) -> anyhow::Error {
    anyhow::anyhow!(
        "not starting the {}: the rules that keep it from editing cannot be added to {}; repair that file, or use --runtime claude",
        role.as_str(),
        accounts::settings_path(account_home).display()
    )
}

/// `--reviews` alone means verifier and `--design` alone designer, and no other role goes with
/// them. `default` is what the caller gets when it names none of these.
fn resolve_role(
    role: Option<RoleKind>,
    reviews: Option<&str>,
    design: Option<&str>,
    builds: Option<&str>,
    default: RoleKind,
) -> Result<RoleKind> {
    if let Some(id) = design {
        if let Some(run) = reviews {
            bail!(
                "--design starts a designer, which checks nobody's work: drop `--reviews {run}`, or drop `--design {id}`"
            );
        }
        if let Some(built) = builds {
            bail!(
                "--design starts the designer and --builds the one who builds what it designed: drop `--builds {built}`, or drop `--design {id}`"
            );
        }
        return match role {
            None | Some(RoleKind::Designer) => Ok(RoleKind::Designer),
            Some(other) => bail!(
                "--design starts a designer: drop `--role {}` (or write `--role designer`), or drop `--design {id}`",
                other.as_str()
            ),
        };
    }
    if let (Some(built), Some(run)) = (builds, reviews) {
        bail!(
            "a verifier gets the design of the run that it checks: drop `--builds {built}`, or drop `--reviews {run}`"
        );
    }
    match (role, reviews) {
        (None | Some(RoleKind::Verifier), Some(_)) => Ok(RoleKind::Verifier),
        (Some(other), Some(run)) => bail!(
            "--reviews starts a verifier: drop `--role {}` (or write `--role verifier`), or drop `--reviews {run}`",
            other.as_str()
        ),
        (Some(RoleKind::Verifier), None) => {
            bail!("a verifier needs the run that it checks: add `--reviews <run>`")
        }
        (None, None) if default == RoleKind::Verifier => bail!(
            "`[defaults].role` in config.toml is verifier, and a verifier needs the run that it checks: add `--reviews <run>`, or pass `--role worker`"
        ),
        (Some(RoleKind::Designer), None) => {
            bail!("a designer needs its design: add `--design <id>`")
        }
        (None, None) if default == RoleKind::Designer => bail!(
            "`[defaults].role` in config.toml is designer, and a designer needs its design: add `--design <id>`, or pass `--role worker`"
        ),
        (role, None) => Ok(role.unwrap_or(default)),
    }
}

fn load_role_rules(paths: &Paths, role: RoleKind) -> Result<String> {
    let file = paths.roles_dir().join(format!("{}.md", role.as_str()));
    match fs::read_to_string(&file) {
        Ok(custom) => Ok(custom),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(role.built_in_rules().to_string()),
        Err(err) => {
            Err(err).with_context(|| format!("failed to read role file {}", file.display()))
        }
    }
}

/// `templates/` held the rules before `roles/`. It is the user's: said, never moved or deleted.
pub(crate) fn warn_old_templates(paths: &Paths) {
    let old = paths.templates_dir();
    if fs::symlink_metadata(&old).is_ok() {
        eprintln!(
            "note: {} is not read any more: the rules of the roles are in {}",
            old.display(),
            paths.roles_dir().display()
        );
    }
}

/// Keeps the exact rules of the role in the run folder and, for `agy`, defines the agent that
/// carries them, which it finds through the `--add-dir` of that folder. Returns the former file.
fn write_role_files(
    run_dir: &Path,
    role: RoleKind,
    runtime: RuntimeKind,
    rules: &str,
) -> Result<PathBuf> {
    let role_file = run_dir.join("role.md");
    write_file_atomic_0600(&role_file, rules.as_bytes())?;

    if runtime == RuntimeKind::Agy {
        let dot_agents = run_dir.join(".agents");
        let agents = dot_agents.join("agents");
        ensure_private_dir(&dot_agents)?;
        ensure_private_dir(&agents)?;
        let name = role.agent_name();
        // Without `tools` an agent has no terminal and cannot edit
        let text = format!(
            "---\nname: {name}\ndescription: Rules of the {} role of vesapa-galaxy\nmainAgent: true\ntools: [{}]\n---\n\n{rules}",
            role.as_str(),
            role.agy_tools()
        );
        write_file_atomic_0600(&agents.join(format!("{name}.md")), text.as_bytes())?;
    }
    Ok(role_file)
}

const DENIED_GIT: &[&str] = &["commit", "push", "merge", "rebase", "cherry-pick"];

impl RoleKind {
    /// A verifier and a designer may not edit the code.
    fn is_limited(self) -> bool {
        matches!(self, Self::Verifier | Self::Designer)
    }
}

/// The commands of a designer that run without asking: those of its design, on its own folders.
struct DesignRules {
    id: String,
    tmp: PathBuf,
}

impl DesignRules {
    /// Exact commands, since in a rule of Claude Code a `*` also matches further options, such as
    /// `--hc-bin <program>`. The one exception is `capture`, whose file name varies: it refuses
    /// every option.
    fn claude(&self) -> Vec<String> {
        let id = &self.id;
        let mut commands = vec![
            format!("vesapa-galaxy design show {id}"),
            format!("vesapa-galaxy design show {id} --json"),
        ];
        for round in 1..=DESIGN_ROUNDS {
            let folder = quote(&self.tmp.join(format!("v{round}")));
            // A `*` in the path would be taken as a pattern
            if folder.contains('*') {
                break;
            }
            for verb in ["checkout", "publish"] {
                commands.push(format!("vesapa-galaxy design {verb} {id} {folder}"));
            }
            commands.push(format!("vesapa-galaxy design capture {id} {folder} *"));
        }
        commands.iter().map(|c| format!("Bash({c})")).collect()
    }

    fn agy(&self) -> Vec<String> {
        let id = &self.id;
        let rounds: Vec<String> = (1..=DESIGN_ROUNDS).map(|n| n.to_string()).collect();
        let round = format!("v({})", rounds.join("|"));
        let tmp = self.tmp.to_string_lossy();
        // `quote` puts a path with odd characters between single quotes, as the message does
        let quoted = quote(&self.tmp);
        let folder = if quoted == tmp {
            format!("{}/{round}", regex_literal(&tmp))
        } else {
            format!("'{}/{round}'", regex_literal(quoted.trim_matches('\'')))
        };
        let name = "[0-9]{2}-[a-z0-9][a-z0-9_-]{0,63}";
        let scroll = "( --scroll [0-9]{1,3}(,[0-9]{1,3}){0,10}( --screen [0-9]{3,4})?)?";
        vec![
            format!("command(regex:^vesapa-galaxy design (checkout|publish) {id} {folder}$)"),
            format!(
                r"command(regex:^vesapa-galaxy design capture {id} {folder} {name}\.html{scroll}$)"
            ),
            format!("command(regex:^vesapa-galaxy design show {id}( --json)?$)"),
        ]
    }
}

fn regex_literal(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if r"\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// What a verifier or a designer may write, and what it may not. It stops the editing tools and the
/// plain git commands, not what a shell command writes.
struct Limits {
    run_dir: PathBuf,
    read_only: Vec<PathBuf>,
    design: Option<DesignRules>,
}

impl Limits {
    fn new(run_dir: &Path, repo_root: &Path, worktrees: &[&Path]) -> Self {
        let mut read_only = vec![repo_root.to_path_buf()];
        for worktree in worktrees {
            if !worktree.starts_with(repo_root) {
                read_only.push(worktree.to_path_buf());
            }
        }
        Self {
            run_dir: run_dir.to_path_buf(),
            read_only,
            design: None,
        }
    }

    /// Rules to allow and to deny, for `agy`. It takes a folder as all that is in it; a pattern
    /// such as `<folder>/**` matches nothing.
    fn agy(&self) -> (Vec<String>, Vec<String>) {
        let mut deny: Vec<String> = self
            .read_only
            .iter()
            .map(|folder| format!("write_file({})", folder.display()))
            .collect();
        deny.push(format!(
            r"command(regex:^git( +-C +[^ ]+)? +({})( .*)?$)",
            DENIED_GIT.join("|")
        ));
        let mut allow = vec![format!("write_file({})", self.run_dir.display())];
        allow.extend(self.design.iter().flat_map(DesignRules::agy));
        (allow, deny)
    }

    /// The `--settings` of Claude Code. In its rules an absolute path starts with `//`. The run
    /// folder is only allowed, not added with `--add-dir`: that opens a dialog that asks to trust
    /// it, and the agent waits there.
    fn claude(&self) -> String {
        let rule = |tool: &str, folder: &PathBuf| format!("{tool}(/{}/**)", folder.display());
        let edit = |folder: &PathBuf| rule("Edit", folder);
        let deny: Vec<String> = self
            .read_only
            .iter()
            .map(edit)
            .chain(DENIED_GIT.iter().map(|name| format!("Bash(git {name}:*)")))
            .collect();
        let mut allow = vec![edit(&self.run_dir), rule("Read", &self.run_dir)];
        allow.extend(self.design.iter().flat_map(DesignRules::claude));
        json!({
            "permissions": {
                "allow": allow,
                "deny": deny
            }
        })
        .to_string()
    }
}

struct ReviewContext<'a> {
    slug: &'a str,
    branch: &'a str,
    commit_range: &'a ReviewCommitRange,
}

struct PromptContext<'a> {
    slug: &'a str,
    repo_name: &'a str,
    repo_root: &'a Path,
    worktree: &'a Path,
    branch: &'a str,
    task_text: &'a str,
    tmp_dir: &'a Path,
    report_file: &'a Path,
    learnings: Option<&'a str>,
    parent_terminal: Option<&'a str>,
    review: Option<ReviewContext<'a>>,
    /// What the run designs or builds, ready to be written; empty for the rest.
    design: &'a str,
}

fn render_builds(out: &mut String, built: &Builds, copy: &Path, verifier: bool) {
    let Builds {
        id,
        file,
        width,
        height,
    } = built;
    let _ = writeln!(out, "\n## The design to build\n");
    let _ = writeln!(
        out,
        "- The user chose `{file}` of design `{id}`. Your copy: `{}`, {width}x{height} pixels.",
        copy.display()
    );
    let _ = writeln!(
        out,
        "{}",
        if verifier {
            format!(
                "- The result of the run that you review has to match it: compare a capture of the real thing, of the same size ({width}x{height}), with it."
            )
        } else {
            "- The result has to match it.".to_string()
        }
    );
}

fn render_designer(out: &mut String, shown: &DesignShow, tmp: &Path) {
    let d = &shown.design;
    let id = &d.id;
    let folder = |n: u32| quote(&tmp.join(format!("v{n}")));
    let _ = writeln!(out, "\n## Your design\n");
    let _ = writeln!(out, "- ID: `{id}` (project `{}`)", d.project);
    let _ = writeln!(out, "- Brief: {}", d.brief.replace('\n', "\n  "));
    let _ = writeln!(
        out,
        "- Your folder `{}` has what is published now, with its `artboards.json`.",
        folder(1)
    );
    let _ = writeln!(
        out,
        "- Publish: `vesapa-galaxy design publish {id} {}`",
        folder(1)
    );
    let _ = writeln!(
        out,
        "- Before a change, get the current files into a new folder: `vesapa-galaxy design checkout {id} {}`, then edit and publish that folder. Use v3 the next time, and so on up to v{DESIGN_ROUNDS}.",
        folder(2)
    );
    let _ = writeln!(
        out,
        "- Capture: `vesapa-galaxy design capture {id} {} NN-name.html` leaves `NN-name.png` beside the file, at the size that `artboards.json` gives it (use the folder of the file that you edit).",
        folder(1)
    );
    let _ = writeln!(
        out,
        "- A page that moves with the scroll: the same command with ` --scroll 0,25,50,75,100` at the end leaves `NN-name.scroll-0.png` and so on, one screen as wide as the artboard and 900 tall (another height: ` --screen 1400` after it)."
    );
    let _ = writeln!(
        out,
        "- Run each of these as its own command, written as here, or it waits for approval."
    );

    let pending = design::pending_requests(shown);
    if pending.is_empty() {
        return;
    }
    let _ = writeln!(out, "\n## Requests of the user not done yet\n");
    for request in pending {
        let target = request.file.as_deref().unwrap_or("the design as a whole");
        let point = match (request.x, request.y) {
            (Some(x), Some(y)) => format!(", at {x:.1}% from the left and {y:.1}% from the top"),
            _ => String::new(),
        };
        let open = match request.file.as_deref() {
            Some(file) if !d.open_for_change.iter().any(|f| f == file) => {
                " (not open for change yet: ask your parent)"
            }
            _ => "",
        };
        let _ = writeln!(
            out,
            "- {target}{point}{open}: {}",
            request.text.replace('\n', "\n  ")
        );
    }
}

fn render_prompt(ctx: &PromptContext<'_>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Task: {}", ctx.slug);
    let _ = writeln!(out);
    let _ = writeln!(out, "{}", ctx.task_text.trim_end());
    if let Some(learnings) = ctx.learnings {
        let _ = writeln!(out);
        let _ = writeln!(out, "## Learnings of this project");
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Facts learned before in this project. If the task disagrees with one, the task wins. If one is false, say so in your report."
        );
        let _ = writeln!(out);
        let _ = writeln!(out, "{}", learnings.trim_end());
    }
    if let Some(review) = &ctx.review {
        let _ = writeln!(out);
        let _ = writeln!(out, "## Verification Scope");
        let _ = writeln!(out);
        match review.commit_range {
            ReviewCommitRange::Range(range) => {
                let _ = writeln!(
                    out,
                    "- Reviewing run `{}` on branch `{}` (commit range `{range}`).",
                    review.slug, review.branch
                );
            }
            ReviewCommitRange::NoCommits { tip } => {
                let _ = writeln!(
                    out,
                    "- Reviewing run `{}` on branch `{}` (no commits to review: tip `{tip}` matches its recorded start commit).",
                    review.slug, review.branch
                );
            }
            ReviewCommitRange::MissingBase { tip } => {
                let _ = writeln!(
                    out,
                    "- Reviewing run `{}` on branch `{}` (commit range unknown: tip is `{tip}`, and no start commit is recorded in run metadata).",
                    review.slug, review.branch
                );
            }
            ReviewCommitRange::RebasedBase { base, tip } => {
                let _ = writeln!(
                    out,
                    "- Reviewing run `{}` on branch `{}` (commit range unknown: tip is `{tip}`, and the recorded start commit `{base}` is not an ancestor of it, for example after a rebase).",
                    review.slug, review.branch
                );
            }
            ReviewCommitRange::UnresolvedRef { target } => {
                let _ = writeln!(
                    out,
                    "- Reviewing run `{}` on branch `{}` (commit range unknown: could not resolve `{target}`).",
                    review.slug, review.branch
                );
            }
        }
    }
    out.push_str(ctx.design);
    let _ = writeln!(out);
    let _ = writeln!(out, "## Execution Environment & Paths");
    let _ = writeln!(out);
    let _ = writeln!(out, "- Slug: `{}`", ctx.slug);
    let _ = writeln!(
        out,
        "- Repository: `{}` (main checkout: `{}`)",
        ctx.repo_name,
        ctx.repo_root.display()
    );
    let _ = writeln!(out, "- Assigned worktree: `{}`", ctx.worktree.display());
    let _ = writeln!(out, "- Assigned branch: `{}`", ctx.branch);
    let _ = writeln!(
        out,
        "- Scratch `tmp/` directory: `{}`",
        ctx.tmp_dir.display()
    );
    let _ = writeln!(out, "- Final report file: `{}`", ctx.report_file.display());
    let _ = writeln!(
        out,
        "- Progress: once you have a plan of 3 or more steps, report `0/N` and each finished step with `hc label {} progress=3/7` (counts completed steps, not a percentage; not needed for small tasks)",
        ctx.slug
    );
    match ctx.parent_terminal {
        Some(parent) => {
            let _ = writeln!(
                out,
                "- Parent terminal: `{parent}` (report completion or blockers via `hc send {parent} \"<status + report path>\"`; run it as its own command, start the message with a word, not `!` or `/`, and keep it on one line and free of double quotes, backticks, `$` and backslashes, or it will wait for approval)"
            );
        }
        None => {
            let _ = writeln!(
                out,
                "- Parent terminal: none (no parent terminal to notify; writing the final report file is enough)"
            );
        }
    }
    out
}

/// One line of plain text between double quotes: nothing the shell expands, no control characters,
/// and not starting with what an agent takes as a command (`!`, `/`) or with a space before it.
const MESSAGE: &str = r#""[^"$`\\!/\x00-\x20\x7f-\x9f][^"$`\\\x00-\x1f\x7f-\x9f]*""#;

/// Commands a leader may run without approval. `MESSAGE` stands for the pattern above. A pattern cannot know who owns a run or a file:
/// `guard` checks that in every command.
const LEADER_AGY_PERMISSION_RULES: &[&str] = &[
    // `vesapa-galaxy spawn` requiring `--task-file`, the role of a worker or verifier, no shell metacharacters,
    // and none of `--force`, `--delete-branch`, `--mode`, `--agy-bin`, `--claude-bin`, `--hc-bin`,
    // `--config-dir`, `--data-dir`, `--on`, `--worktree-dir`, or inline `--task`. Paths with spaces
    // or accents go between double quotes.
    r#"command(regex:^vesapa-galaxy spawn( +(--name( +|=)[a-z0-9][a-z0-9_-]{0,31}|--repo( +|=)([A-Za-z0-9._/][A-Za-z0-9._/-]*|"[^"$`\\\r\n-][^"$`\\\r\n]*")|--runtime( +|=)(agy|claude)|--role( +|=)(worker|verifier)|--account( +|=)[a-z0-9][a-z0-9_-]{0,31}|--model( +|=)[A-Za-z0-9][A-Za-z0-9._:-]*|--effort( +|=)(low|medium|high|xhigh|max)|--base-ref( +|=)[A-Za-z0-9._/][A-Za-z0-9._/-]*|--reviews( +|=)[a-z0-9][a-z0-9_-]{0,31}|--no-notify|--no-auto-trust|--json))* +--task-file( +|=)([A-Za-z0-9._/][A-Za-z0-9._/-]*|"[^"$`\\\r\n-][^"$`\\\r\n]*")( +(--name( +|=)[a-z0-9][a-z0-9_-]{0,31}|--repo( +|=)([A-Za-z0-9._/][A-Za-z0-9._/-]*|"[^"$`\\\r\n-][^"$`\\\r\n]*")|--runtime( +|=)(agy|claude)|--role( +|=)(worker|verifier)|--account( +|=)[a-z0-9][a-z0-9_-]{0,31}|--model( +|=)[A-Za-z0-9][A-Za-z0-9._:-]*|--effort( +|=)(low|medium|high|xhigh|max)|--base-ref( +|=)[A-Za-z0-9._/][A-Za-z0-9._/-]*|--reviews( +|=)[a-z0-9][a-z0-9_-]{0,31}|--no-notify|--no-auto-trust|--json))*$)"#,
    r#"command(regex:^vesapa-galaxy ls( +(--all|--json))*$)"#,
    // Without `--repo`: git runs what the settings of a repository say
    r#"command(regex:^vesapa-galaxy overlap( +(--json|[a-z0-9][a-z0-9_-]{0,31}))*$)"#,
    r#"command(regex:^vesapa-galaxy status( +--json)? +[a-z0-9][a-z0-9_-]{0,31}( +--json)?$)"#,
    r#"command(regex:^vesapa-galaxy read( +(--report|--screen|--lines( +|=)[0-9]+))* +[a-z0-9][a-z0-9_-]{0,31}( +(--report|--screen|--lines( +|=)[0-9]+))*$)"#,
    r#"command(regex:^vesapa-galaxy send +[a-z0-9][a-z0-9_-]{0,31} +MESSAGE$)"#,
    r#"command(regex:^vesapa-galaxy close( +(--keep-worktree|--json))* +[a-z0-9][a-z0-9_-]{0,31}( +(--keep-worktree|--json))*$)"#,
    r#"command(regex:^hc wait( +(--json|--timeout( +|=)[0-9]+))* +--children( +|=)(any|all)( +(--json|--timeout( +|=)[0-9]+))*$)"#,
];

/// Session settings for `agy --settings` that let the child report progress on its own slug,
/// notify its parent unattended, and, for `sub-orchestrator` leaders only, run safe
/// worker-delegation commands without approval prompts.
///
/// Every rule is an anchored regex. `--settings` replaces the saved `permissions` instead of
/// merging them, so the account's own rules are carried over.
///
/// Returns `None` (the child asks for approval, as without the rules) when there are no rules to
/// add or when saved settings cannot be read safely.
fn agy_settings_for_child(
    account_home: &Path,
    slug: &str,
    parent: Option<&str>,
    role: RoleKind,
    limits: Option<&Limits>,
) -> Option<String> {
    if validate_slug(slug).is_err() {
        return None;
    }

    let mut extra_rules: Vec<String> = Vec::new();

    if let Some(parent) = parent {
        if !parent
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.'))
        {
            return None;
        }
        extra_rules.push(format!(
            r#"command(regex:^hc send {} {MESSAGE}$)"#,
            parent.replace('.', r"\.")
        ));
    }

    extra_rules.push(format!(
        r#"command(regex:^hc label {slug} progress=[0-9]{{1,2}}/[0-9]{{1,2}}$)"#
    ));

    if role == RoleKind::SubOrchestrator {
        extra_rules.extend(
            LEADER_AGY_PERMISSION_RULES
                .iter()
                .map(|rule| rule.replace("MESSAGE", MESSAGE)),
        );
    }

    let (allowed, deny) = limits.map(Limits::agy).unwrap_or_default();
    extra_rules.extend(allowed);

    let settings_file = accounts::settings_path(account_home);
    let mut settings: Value = match fs::read(&settings_file) {
        Ok(raw) => match serde_json::from_slice(&raw) {
            Ok(value) => value,
            Err(err) => {
                eprintln!(
                    "warning: could not parse {}; the child will ask before running unattended commands: {err}",
                    settings_file.display()
                );
                return None;
            }
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => json!({}),
        Err(err) => {
            eprintln!(
                "warning: could not read {}; the child will ask before running unattended commands: {err}",
                settings_file.display()
            );
            return None;
        }
    };

    let mut permissions = match settings.get_mut("permissions").map(Value::take) {
        None | Some(Value::Null) => json!({}),
        Some(value) => value,
    };
    for (kind, rules) in [("allow", extra_rules), ("deny", deny)] {
        if rules.is_empty() {
            continue;
        }
        let known = permissions
            .as_object_mut()?
            .entry(kind)
            .or_insert_with(|| json!([]));
        if known.is_null() {
            *known = json!([]);
        }
        known
            .as_array_mut()?
            .extend(rules.into_iter().map(Value::from));
    }

    Some(json!({ "permissions": permissions }).to_string())
}

#[allow(clippy::too_many_arguments)]
fn build_child_argv(
    paths: &Paths,
    args: &SpawnArgs,
    runtime: RuntimeKind,
    agy_settings: Option<&str>,
    claude_settings: Option<&str>,
    role: RoleKind,
    role_file: &Path,
    resolved_account: Option<&str>,
    agy_env_vars: &[(String, String)],
    agy_bin: &str,
    claude_bin: &str,
    prompt_text: &str,
) -> Vec<String> {
    match runtime {
        RuntimeKind::Agy => {
            let mut argv = Vec::new();
            argv.push("env".to_string());
            if resolved_account == Some("default") {
                argv.push("-u".to_string());
                argv.push("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_string());
                argv.push(format!("HOME={}", paths.real_home.display()));
            } else {
                for (k, v) in agy_env_vars {
                    argv.push(format!("{k}={v}"));
                }
            }

            argv.push(agy_bin.to_string());
            // `agy` asks for approval on writes outside its workspace, which would block the
            // child on its own report.md, learnings.md and tmp/.
            argv.push("--add-dir".to_string());
            argv.push(
                paths
                    .runs_dir()
                    .join(&args.name)
                    .to_string_lossy()
                    .into_owned(),
            );
            if let Some(settings) = agy_settings {
                argv.push("--settings".to_string());
                argv.push(settings.to_string());
            }
            argv.push("--agent".to_string());
            argv.push(role.agent_name());
            if let Some(model) = args.model.as_deref() {
                argv.push("--model".to_string());
                argv.push(model.to_string());
            }
            if let Some(effort) = args.effort.as_deref() {
                argv.push("--effort".to_string());
                argv.push(effort.to_string());
            }
            if let Some(mode) = args.mode.as_deref() {
                argv.push("--mode".to_string());
                argv.push(mode.to_string());
            }
            argv.push("-i".to_string());
            argv.push(prompt_text.to_string());
            argv
        }
        RuntimeKind::Claude => {
            let mut argv = vec![
                claude_bin.to_string(),
                "--name".to_string(),
                args.name.clone(),
            ];
            if let Some(settings) = claude_settings {
                argv.push("--settings".to_string());
                argv.push(settings.to_string());
            }
            argv.push("--append-system-prompt-file".to_string());
            argv.push(role_file.to_string_lossy().into_owned());
            if let Some(model) = args.model.as_deref() {
                argv.push("--model".to_string());
                argv.push(model.to_string());
            }
            if let Some(effort) = args.effort.as_deref() {
                argv.push("--effort".to_string());
                argv.push(effort.to_string());
            }
            if let Some(mode) = args.mode.as_deref() {
                argv.push("--permission-mode".to_string());
                argv.push(normalize_claude_permission_mode(mode).to_string());
            }
            argv.push(prompt_text.to_string());
            argv
        }
    }
}

/// What goes before the command of a child so that it, and all that it starts, runs only on `cpus` and
/// gives way to the user. Every child gets the same ones, so together they never take more. A limit of
/// a cgroup would not do: a browser moves itself out of it, and the processors are inherited.
fn cpu_limit(cpus: &str) -> Result<Vec<String>> {
    let looks_right = cpus.starts_with(|c: char| c.is_ascii_digit())
        && cpus
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ',' | '-' | ':'));
    if !looks_right {
        bail!(
            "invalid [defaults].cpus {cpus:?} in config.toml: expected a list such as 0-3 or 0,2"
        );
    }
    let out = Command::new("taskset")
        .args(["-c", cpus, "true"])
        .output()
        .context("[defaults].cpus in config.toml needs `taskset` (util-linux)")?;
    if !out.status.success() {
        bail!(
            "cannot use [defaults].cpus {cpus:?} of config.toml on this computer: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(["nice", "-n", "10", "taskset", "-c", cpus]
        .map(String::from)
        .to_vec())
}

fn normalize_claude_permission_mode(mode: &str) -> &str {
    match mode {
        "accept-edits" => "acceptEdits",
        "bypass-permissions" => "bypassPermissions",
        "dont-ask" => "dontAsk",
        other => other,
    }
}

fn watch_and_auto_trust(hc: &HcClient, address: &str, slug: &str) -> bool {
    let wait_ms = std::env::var("VESAPA_GALAXY_TRUST_WAIT_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_TRUST_WAIT_MS);

    if wait_ms == 0 {
        return false;
    }

    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let poll_interval = Duration::from_millis((wait_ms / 4).clamp(25, TRUST_POLL_MAX_INTERVAL_MS));

    loop {
        if let Ok(detail) = hc.get(address) {
            if let Some(status) = detail.status.as_ref()
                && status.state.as_deref() == Some("blocked")
                && status
                    .msg
                    .as_deref()
                    .is_some_and(|m| m.to_ascii_lowercase().contains("trust this folder"))
            {
                match hc.keys(address, &["enter"]) {
                    Ok(()) => return true,
                    Err(err) => {
                        eprintln!(
                            "warning: failed to auto-accept trust prompt for '{slug}': {err}"
                        );
                        return false;
                    }
                }
            }
            if detail.state.as_deref() == Some("finished") {
                return false;
            }
        }

        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let sleep_for = poll_interval.min(deadline - now);
        std::thread::sleep(sleep_for);
    }
}

fn resolve_bin<'a>(bin: &'a str, default: &'a str) -> &'a str {
    let trimmed = bin.trim();
    if trimmed.is_empty() { default } else { trimmed }
}

/// Formats the current UTC system time as an ISO-8601 / RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
pub(crate) fn utc_now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_secs_rfc3339(secs)
}

pub(crate) fn format_unix_secs_rfc3339(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let secs_of_day = unix_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant's `civil_from_days` algorithm: days since 1970-01-01 -> (year, month, day).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_unix_secs_rfc3339_known_dates_and_leap_years() {
        assert_eq!(format_unix_secs_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(
            format_unix_secs_rfc3339(951_868_799),
            "2000-02-29T23:59:59Z"
        );
        assert_eq!(
            format_unix_secs_rfc3339(1_709_210_096),
            "2024-02-29T12:34:56Z"
        );
        assert_eq!(
            format_unix_secs_rfc3339(1_797_483_600),
            "2026-12-17T05:00:00Z"
        );
    }

    #[test]
    fn test_agy_settings_allowing_notify_keeps_saved_rules() {
        let tmp = tempfile::TempDir::new().unwrap();
        let home = tmp.path();
        let send_rule = format!("command(regex:^hc send t74 {MESSAGE}$)");
        let progress_rule = r#"command(regex:^hc label child-1 progress=[0-9]{1,2}/[0-9]{1,2}$)"#;
        let settings = |parent: &str| {
            agy_settings_for_child(home, "child-1", Some(parent), RoleKind::Worker, None)
                .map(|s| serde_json::from_str::<Value>(&s).unwrap())
        };

        // No saved settings
        assert_eq!(
            settings("t74"),
            Some(json!({"permissions": {"allow": [send_rule, progress_rule]}}))
        );
        assert_eq!(
            agy_settings_for_child(home, "child-1", None, RoleKind::Worker, None)
                .map(|s| serde_json::from_str::<Value>(&s).unwrap()),
            Some(json!({"permissions": {"allow": [progress_rule]}}))
        );
        // Invalid slug fails safe
        assert_eq!(
            agy_settings_for_child(home, "bad|.*", Some("t74"), RoleKind::Worker, None),
            None
        );

        // Saved rules are carried over, unrelated settings are not repeated
        let file = accounts::settings_path(home);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            r#"{"model":"m","permissions":{"allow":["command(ls)"],"deny":["command(rm)"]}}"#,
        )
        .unwrap();
        assert_eq!(
            settings("t74"),
            Some(
                json!({"permissions": {"allow": ["command(ls)", send_rule, progress_rule], "deny": ["command(rm)"]}})
            )
        );

        // Remote addresses are allowed and escaped; anything else gets no rule
        let remote = settings("box.lan/t7").unwrap();
        assert_eq!(
            remote["permissions"]["allow"][1],
            format!(r"command(regex:^hc send box\.lan/t7 {MESSAGE}$)")
        );
        assert_eq!(remote["permissions"]["allow"][2], progress_rule);
        assert_eq!(settings("t7|.*"), None);

        // Sub-orchestrator carries saved rules + progress rule + leader rules even without a parent terminal
        let lead_no_parent: Value = serde_json::from_str(
            &agy_settings_for_child(home, "child-1", None, RoleKind::SubOrchestrator, None)
                .unwrap(),
        )
        .unwrap();
        let lead_allow = lead_no_parent["permissions"]["allow"].as_array().unwrap();
        assert_eq!(lead_allow[0], "command(ls)");
        assert_eq!(lead_allow[1], progress_rule);
        assert_eq!(lead_allow.len(), 2 + LEADER_AGY_PERMISSION_RULES.len());
        assert_eq!(
            lead_no_parent["permissions"]["deny"],
            json!(["command(rm)"])
        );

        // Never replace rules that could not be read
        for raw in [
            "not json",
            r#"{"permissions":[]}"#,
            r#"{"permissions":{"allow":"x"}}"#,
        ] {
            fs::write(&file, raw).unwrap();
            assert_eq!(settings("t74"), None, "content: {raw}");
            assert_eq!(
                agy_settings_for_child(
                    home,
                    "child-1",
                    Some("t74"),
                    RoleKind::SubOrchestrator,
                    None
                ),
                None,
                "leader must also fail safe on unreadable settings: {raw}"
            );
        }
    }

    #[test]
    fn test_leader_agy_permission_patterns_match_safe_and_reject_unsafe_commands() {
        let tmp = tempfile::TempDir::new().unwrap();
        let raw_settings = agy_settings_for_child(
            tmp.path(),
            "my-lead",
            Some("t74"),
            RoleKind::SubOrchestrator,
            None,
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&raw_settings).unwrap();
        let rules: Vec<String> = parsed["permissions"]["allow"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                let s = v.as_str().unwrap();
                let inner = s
                    .strip_prefix("command(regex:")
                    .and_then(|rest| rest.strip_suffix(')'))
                    .unwrap_or_else(|| panic!("expected anchored command(regex:...) rule: {s}"));
                assert!(
                    inner.starts_with('^') && inner.ends_with('$'),
                    "rule must be anchored with ^ and $: {s}"
                );
                inner.to_string()
            })
            .collect();
        assert_eq!(rules.len(), 2 + LEADER_AGY_PERMISSION_RULES.len());

        let must_match: &[&str] = &[
            // Parent notification
            r#"hc send t74 "Done: report at /tmp/report.md""#,
            r#"hc send t74 "¡Listo! Terminó bien: 3/3""#,
            // Own-slug progress reporting
            "hc label my-lead progress=0/3",
            "hc label my-lead progress=3/7",
            "hc label my-lead progress=12/99",
            "hc label my-lead progress=7/7",
            // spawn with --task-file in various orders and safe flags
            "vesapa-galaxy spawn --name kid-1 --repo /home/user/work/repo/.orq/lead --task-file /home/user/.local/share/vesapa-galaxy/runs/lead/tmp/kid-1.md",
            "vesapa-galaxy spawn --task-file=./tmp/task.md --name=kid_2 --repo=. --runtime=agy --role=worker --account=auto --model=gemini-2.5-pro --effort=high --base-ref=orq/lead --no-notify --no-auto-trust --json",
            "vesapa-galaxy spawn --repo /work/repo --name kid3 --runtime claude --role worker --task-file /tmp/t.md --json",
            "vesapa-galaxy spawn --name verify-kid --repo /work/repo/.orq/lead --reviews kid-1 --task-file /tmp/verify.md",
            "vesapa-galaxy spawn --task-file=/tmp/verify.md --name=verify_2 --repo=. --reviews=kid_2 --json",
            "vesapa-galaxy spawn --name v --repo . --role verifier --reviews kid-1 --task-file /tmp/verify.md",
            r#"vesapa-galaxy spawn --name kid --repo "/work/Mis Proyectos/año/.orq/lead" --task-file="/data/runs/lead/tmp/kid 1.md""#,
            // ls
            "vesapa-galaxy ls",
            "vesapa-galaxy ls --all",
            "vesapa-galaxy ls --json",
            "vesapa-galaxy ls --all --json",
            "vesapa-galaxy ls --json --all",
            // overlap
            "vesapa-galaxy overlap",
            "vesapa-galaxy overlap --json",
            "vesapa-galaxy overlap kid-1 kid_2 --json",
            // status
            "vesapa-galaxy status kid-1",
            "vesapa-galaxy status kid-1 --json",
            "vesapa-galaxy status --json kid_2",
            // read
            "vesapa-galaxy read kid-1",
            "vesapa-galaxy read kid-1 --report",
            "vesapa-galaxy read kid-1 --report",
            "vesapa-galaxy read kid-1 --screen --lines 200",
            "vesapa-galaxy read --screen --lines=50 kid-1",
            // send
            r#"vesapa-galaxy send kid-1 "Add a regression test for edge case""#,
            r#"vesapa-galaxy send kid_2 "Don't forget report.md""#,
            // close
            "vesapa-galaxy close kid-1",
            "vesapa-galaxy close kid-1 --json",
            "vesapa-galaxy close kid-1 --keep-worktree",
            "vesapa-galaxy close --keep-worktree --json kid-1",
            // hc wait
            "hc wait --children any",
            "hc wait --children all",
            "hc wait --children=any",
            "hc wait --children=all --json",
            "hc wait --children any --timeout 180",
            "hc wait --timeout=60 --children all --json",
        ];

        let must_not_match: &[&str] = &[
            // Forbidden flags on spawn (space and `=`, before/middle/after)
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --force",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --delete-branch",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --mode auto",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --mode=auto",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --agy-bin /tmp/evil",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --agy-bin=/tmp/evil",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --claude-bin /tmp/evil",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --hc-bin /tmp/evil",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --config-dir /tmp/cfg",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --data-dir /tmp/data",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --on remote-box",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --on=remote-box",
            "vesapa-galaxy --config-dir /tmp/cfg spawn --name kid --repo /work/repo --task-file /tmp/t.md",
            "vesapa-galaxy --data-dir /tmp/data spawn --name kid --repo /work/repo --task-file /tmp/t.md",
            // Disallowed spawn role, inline --task, missing --task-file, --worktree-dir
            "vesapa-galaxy spawn --name kid --repo /work/repo --role sub-orchestrator --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name kid --repo /work/repo --role=sub-orchestrator --task-file /tmp/t.md",
            r#"vesapa-galaxy spawn --name kid --repo /work/repo --task "inline task""#,
            r#"vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --task "extra""#,
            "vesapa-galaxy spawn --name kid --repo /work/repo",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --worktree-dir /tmp/wt",
            // Value smuggling starting with '-'
            "vesapa-galaxy spawn --name -bad --repo /work/repo --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name kid --repo --mode --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file --force",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md --base-ref --force",
            // Invalid --reviews smuggling / metacharacters / role combinations
            "vesapa-galaxy spawn --name ver --repo /work/repo --reviews -bad --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name ver --repo /work/repo --reviews --force --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name ver --repo /work/repo --reviews ../escape --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name ver --repo /work/repo --reviews Upper --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name ver --repo /work/repo --reviews kid-1 --role sub-orchestrator --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name ver --repo /work/repo --reviews kid-1",
            "vesapa-galaxy spawn --name ver --repo /work/repo --reviews kid;id --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name ver --repo /work/repo --reviews $(id) --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name ver --repo /work/repo --reviews aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa --task-file /tmp/t.md",
            // Forbidden flags on lifecycle commands
            "vesapa-galaxy ls --hc-bin /tmp/evil",
            "vesapa-galaxy overlap --hc-bin /tmp/evil",
            "vesapa-galaxy overlap kid-1 --repo /work/other",
            "vesapa-galaxy overlap --repo=.",
            "vesapa-galaxy overlap ../other",
            "vesapa-galaxy overlap; id",
            "vesapa-galaxy --config-dir /tmp/cfg ls",
            "vesapa-galaxy --data-dir /tmp/data ls",
            "vesapa-galaxy status kid-1 --hc-bin /tmp/evil",
            "vesapa-galaxy status kid-1 --data-dir /tmp/data",
            "vesapa-galaxy read kid-1 --hc-bin /tmp/evil",
            "vesapa-galaxy read kid-1 --config-dir /tmp/cfg",
            r#"vesapa-galaxy send kid-1 "hello" --force"#,
            r#"vesapa-galaxy send --force kid-1 "hello""#,
            r#"vesapa-galaxy send kid-1 --hc-bin /tmp/evil "hello""#,
            "vesapa-galaxy close kid-1 --force",
            "vesapa-galaxy close kid-1 --delete-branch",
            "vesapa-galaxy close kid-1 --force --delete-branch",
            "vesapa-galaxy close kid-1 --hc-bin /tmp/evil",
            "vesapa-galaxy close kid-1 --config-dir /tmp/cfg",
            "vesapa-galaxy close kid-1 --data-dir /tmp/data",
            "vesapa-galaxy close -- kid-1",
            // hc wait restrictions
            "hc wait --children other",
            "hc wait --children any t74",
            "hc wait t74",
            "hc wait --children any --output secret",
            // hc send restrictions
            r#"hc send t74 --force "hi""#,
            r#"hc send t99 "hi""#,
            "hc send t74 \"line1\nline2\"",
            "hc send t74 \"line1\rline2\"",
            r#"hc send t74 "!id""#,
            r#"hc send t74 "/clear""#,
            r#"hc send t74 " !id""#,
            "hc send t74 \"a\u{1b}[201~!id\"",
            "hc send t74 \"a\u{9b}x\"",
            "hc send t74 \"a\tb\"",
            r#"vesapa-galaxy send kid-1 "!id""#,
            r#"vesapa-galaxy send kid-1 "/clear""#,
            "vesapa-galaxy send kid-1 \"a\u{7f}b\"",
            // Quoted paths
            "vesapa-galaxy spawn --name kid --repo \"$(id)\" --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name kid --repo \"--on=box\" --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file \"/tmp/a\nb.md\"",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file \"/tmp/a\"; id \"b\"",
            // hc label restrictions (own slug and progress=DD/DD only)
            "hc label other-slug progress=3/7",
            "hc label my-lead2 progress=3/7",
            "hc label x-my-lead progress=3/7",
            "hc label my-lead galaxy=0",
            "hc label my-lead reviews=other",
            "hc label my-lead progress=3/7 galaxy=0",
            "hc label my-lead progress=100/100",
            "hc label my-lead progress=1/100",
            "hc label my-lead progress=a/b",
            "hc label my-lead progress=1/2/3",
            "hc label my-lead progress=3/7 ",
            "hc label  my-lead progress=3/7",
            "hc label --force my-lead progress=3/7",
            "hc label my-lead progress=3/7; id",
            "hc label my-lead progress=3/7 && id",
            "hc label my-lead progress=3/7\nid",
            "hc label my-lead progress=<b>1/2</b>",
            // Other subcommands / binaries
            "vesapa-galaxy accounts remove acct-1 --force",
            "vesapa-galaxy brain init --force",
            "vesapa-galaxy central",
            "vesapa-galaxy map",
            "hc kill kid-1",
            "hc rm kid-1",
            // Shell metacharacters & command chaining across all commands
            "vesapa-galaxy ls; id",
            "vesapa-galaxy ls && id",
            "vesapa-galaxy ls || id",
            "vesapa-galaxy ls | cat",
            "vesapa-galaxy ls > /tmp/out",
            "vesapa-galaxy ls < /etc/passwd",
            "vesapa-galaxy ls &",
            "vesapa-galaxy ls\nid",
            "id && vesapa-galaxy ls",
            "vesapa-galaxy spawn --name kid --repo $(pwd) --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name kid --repo `pwd` --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name kid --repo $PWD --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/t.md; id",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file '/tmp/t.md'",
            "vesapa-galaxy spawn --name kid --repo /work/repo --task-file /tmp/*.md",
            "vesapa-galaxy spawn --name kid --repo ~/repo --task-file /tmp/t.md",
            "vesapa-galaxy spawn --name kid --repo /work/{a,b} --task-file /tmp/t.md",
            r#"vesapa-galaxy send kid-1 "$(id)""#,
            "vesapa-galaxy send kid-1 \"`id`\"",
            "vesapa-galaxy send kid-1 \"hi\\\" && id #\"",
            "vesapa-galaxy send kid-1 \"hi\\\"",
            "vesapa-galaxy send kid-1 \"line1\nline2\"",
            "vesapa-galaxy send kid-1 \"hi\" && id",
            "vesapa-galaxy close kid-1; rm -rf /",
            "hc wait --children any; id",
            "hc wait --children any && id",
            "hc wait --children any | cat",
            "hc wait --children any\nid",
            "vesapa-galaxy status kid-1\tid",
        ];

        assert_regexes(&rules, must_match, must_not_match);
    }

    fn assert_regexes(rules: &[String], must_match: &[&str], must_not_match: &[&str]) {
        let payload = json!({
            "rules": rules,
            "must_match": must_match,
            "must_not_match": must_not_match,
        })
        .to_string();

        // Evaluate the exact generated regexes using Node's RegExp (same ^/$ end-of-string
        // semantics as Go RE2 without multiline flag).
        let checker_js = r#"
const fs = require('fs');
const data = JSON.parse(fs.readFileSync(0, 'utf8'));
const regexes = data.rules.map((r) => new RegExp(r));
const failures = [];
for (const cmd of data.must_match) {
  if (!regexes.some((re) => re.test(cmd))) {
    failures.push('EXPECTED MATCH: ' + JSON.stringify(cmd));
  }
}
for (const cmd of data.must_not_match) {
  const hit = data.rules.find((r, i) => regexes[i].test(cmd));
  if (hit !== undefined) {
    failures.push('UNEXPECTED MATCH: ' + JSON.stringify(cmd) + ' matched ' + hit);
  }
}
if (failures.length > 0) {
  console.error(failures.join('\n'));
  process.exit(1);
}
"#;

        let mut child = Command::new("node")
            .args(["-e", checker_js])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("node must be available to validate permission regexes");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "permission regex validation failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn test_designer_agy_patterns_match_its_own_commands_only() {
        let run = "/home/ann/.local/share/vesapa-galaxy/runs/des/tmp";
        let design = DesignRules {
            id: "login-new".to_string(),
            tmp: PathBuf::from(run),
        };
        let rules: Vec<String> = design
            .agy()
            .iter()
            .map(|rule| {
                rule.strip_prefix("command(regex:")
                    .and_then(|r| r.strip_suffix(')'))
                    .unwrap_or_else(|| panic!("expected command(regex:...): {rule}"))
                    .to_string()
            })
            .collect();
        assert!(rules.iter().all(|r| r.starts_with('^') && r.ends_with('$')));
        let capture = format!("vesapa-galaxy design capture login-new {run}/v1 01-a.html");
        let publish = format!("vesapa-galaxy design publish login-new {run}/v1");
        let must_match = [
            publish.clone(),
            format!("vesapa-galaxy design checkout login-new {run}/v30"),
            "vesapa-galaxy design show login-new".to_string(),
            "vesapa-galaxy design show login-new --json".to_string(),
            capture.clone(),
            format!("{capture} --scroll 0,25,50,75,100"),
            format!("{capture} --scroll 0 --screen 2400"),
        ];
        let must_not_match = [
            format!("{capture} --scroll 0 --hc-bin /tmp/x"),
            format!("{capture} --scroll --hc-bin"),
            format!("{publish} --hc-bin /tmp/x"),
            format!("{capture} --hc-bin /tmp/x"),
            format!("{publish} && id"),
            format!("vesapa-galaxy design publish other {run}/v1"),
            format!("vesapa-galaxy design publish login-new {run}/v31"),
            format!("vesapa-galaxy design publish login-new {run}/v1/.."),
            "vesapa-galaxy design publish login-new /etc".to_string(),
            "vesapa-galaxy design show other".to_string(),
            "vesapa-galaxy design done login-new".to_string(),
            "vesapa-galaxy design choose login-new 01-a.html".to_string(),
            capture.replace("01-a.html", "../role.md"),
            capture.replace("/home/ann/.local", "/home/annx.local"),
            capture.replace("login-new", "other"),
            format!("chromium --headless --screenshot={run}/a.png file://{run}/v1/01-a.html"),
        ];
        let must_match: Vec<&str> = must_match.iter().map(String::as_str).collect();
        let must_not_match: Vec<&str> = must_not_match.iter().map(String::as_str).collect();
        assert_regexes(&rules, &must_match, &must_not_match);
    }

    #[test]
    fn test_normalize_claude_permission_mode() {
        assert_eq!(
            normalize_claude_permission_mode("accept-edits"),
            "acceptEdits"
        );
        assert_eq!(
            normalize_claude_permission_mode("bypass-permissions"),
            "bypassPermissions"
        );
        assert_eq!(normalize_claude_permission_mode("dont-ask"), "dontAsk");
        assert_eq!(normalize_claude_permission_mode("auto"), "auto");
        assert_eq!(normalize_claude_permission_mode("plan"), "plan");
    }

    #[test]
    fn test_render_prompt_parent_terminal_notification() {
        let base_ctx = |parent_terminal| PromptContext {
            slug: "parent-notify",
            repo_name: "demo-repo",
            repo_root: Path::new("/tmp/demo-repo"),
            worktree: Path::new("/tmp/demo-repo/.orq/parent-notify"),
            branch: "orq/parent-notify",
            task_text: "Fix parent notification",
            tmp_dir: Path::new("/tmp/runs/parent-notify/tmp"),
            report_file: Path::new("/tmp/runs/parent-notify/report.md"),
            learnings: None,
            parent_terminal,
            review: None,
            design: "",
        };

        let with_parent = render_prompt(&base_ctx(Some("t74")));
        assert!(
            with_parent.contains("hc send t74"),
            "prompt with parent t74 should include `hc send t74`:\n{with_parent}"
        );
        assert!(
            with_parent.contains("hc label parent-notify progress=3/7"),
            "prompt should include exact progress command with real slug:\n{with_parent}"
        );
        assert!(
            with_parent.contains("0/N") && with_parent.contains("not a percentage"),
            "prompt should explain 0/N and that progress is not a percentage:\n{with_parent}"
        );
        assert!(
            !with_parent.contains("hc send $HC_TERMINAL_ID"),
            "prompt must never tell children to run `hc send $HC_TERMINAL_ID`:\n{with_parent}"
        );

        let without_parent = render_prompt(&base_ctx(None));
        assert!(
            without_parent.contains("Parent terminal: none"),
            "prompt without parent should state there is no parent terminal:\n{without_parent}"
        );
        assert!(
            !without_parent.contains("hc send $HC_TERMINAL_ID"),
            "prompt without parent must never tell children to run `hc send $HC_TERMINAL_ID`:\n{without_parent}"
        );
    }

    #[test]
    fn test_claude_repo_trust_matching_and_unknown_cases() {
        let tmp = tempfile::TempDir::new().unwrap();
        let home = tmp.path();
        let file = home.join(".claude.json");
        let repo = Path::new("/work/team/demo-repo");

        // Missing file -> unknown
        assert_eq!(claude_repo_trust(home, repo), None);

        // Unparseable, missing/non-object `projects`, or unexpected target entry types -> unknown
        for raw in [
            "not json",
            "[]",
            "{}",
            r#"{"projects":null}"#,
            r#"{"projects":[]}"#,
            r#"{"projects":{"/work/team/demo-repo":{"hasTrustDialogAccepted":"yes"}}}"#,
            r#"{"projects":{"/work/team/demo-repo":123}}"#,
        ] {
            fs::write(&file, raw).unwrap();
            assert_eq!(claude_repo_trust(home, repo), None, "content: {raw}");
        }

        // Trusted cases: exact match, with or without a trailing slash, even beside odd entries
        for raw in [
            r#"{"projects":{"/work/team/demo-repo":{"hasTrustDialogAccepted":true}}}"#,
            r#"{"projects":{"/work/team/demo-repo/":{"hasTrustDialogAccepted":true}}}"#,
            r#"{"projects":{"/other":123,"/another":{"hasTrustDialogAccepted":"yes"},"/work/team/demo-repo":{"hasTrustDialogAccepted":true}}}"#,
        ] {
            fs::write(&file, raw).unwrap();
            assert_eq!(claude_repo_trust(home, repo), Some(true), "content: {raw}");
        }

        // Untrusted cases: empty projects, false, null entry/flag, missing flag, odd unrelated
        // entries beside explicit false, parent/root directories, sibling prefix, child dir,
        // empty or relative key
        for raw in [
            r#"{"projects":{}}"#,
            r#"{"projects":{"/work/team/demo-repo":null}}"#,
            r#"{"projects":{"/work/team/demo-repo":{"hasTrustDialogAccepted":false}}}"#,
            r#"{"projects":{"/work/team/demo-repo":{"hasTrustDialogAccepted":null}}}"#,
            r#"{"projects":{"/work/team/demo-repo":{}}}"#,
            r#"{"projects":{"/other":123,"/work/team/demo-repo":{"hasTrustDialogAccepted":false}}}"#,
            r#"{"projects":{"/other":{"hasTrustDialogAccepted":"yes"},"/work/team/demo-repo":{"hasTrustDialogAccepted":false}}}"#,
            r#"{"projects":{"/work/team":{"hasTrustDialogAccepted":true}}}"#,
            r#"{"projects":{"/work/team/":{"hasTrustDialogAccepted":true}}}"#,
            r#"{"projects":{"/":{"hasTrustDialogAccepted":true}}}"#,
            r#"{"projects":{"/work/team/demo":{"hasTrustDialogAccepted":true}}}"#,
            r#"{"projects":{"/work/team/demo-repo/sub":{"hasTrustDialogAccepted":true}}}"#,
            r#"{"projects":{"":{"hasTrustDialogAccepted":true}}}"#,
            r#"{"projects":{"work/team/demo-repo":{"hasTrustDialogAccepted":true}}}"#,
        ] {
            fs::write(&file, raw).unwrap();
            assert_eq!(claude_repo_trust(home, repo), Some(false), "content: {raw}");
        }
    }

    #[test]
    fn test_main_checkout_root_resolves_certain_layouts_and_returns_none_when_uncertain() {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();

        let normal = root.join("normal");
        fs::create_dir_all(&normal).unwrap();
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&normal)
                .args(["init", "-q"])
                .status()
                .unwrap()
                .success()
        );

        let bare_dotgit = root.join("bare-wrap/.git");
        fs::create_dir_all(&bare_dotgit).unwrap();
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&bare_dotgit)
                .args(["init", "--bare", "-q"])
                .status()
                .unwrap()
                .success()
        );

        // Normal checkout (`git_dir == git_common_dir`) -> Some(repo_root)
        let normal_ctx = RepoContext {
            repo_name: "normal".to_string(),
            repo_root: normal.clone(),
            source_root: normal.clone(),
            git_dir: normal.join(".git"),
            git_common_dir: normal.join(".git"),
        };
        assert_eq!(main_checkout_root(&normal_ctx), Some(normal.clone()));

        // Direct submodule (`git_dir == git_common_dir`, not named `.git`) -> Some(repo_root)
        let direct_sub = RepoContext {
            repo_name: "sub".to_string(),
            repo_root: root.join("super/sub"),
            source_root: root.join("super/sub"),
            git_dir: root.join("super/.git/modules/sub"),
            git_common_dir: root.join("super/.git/modules/sub"),
        };
        assert_eq!(
            main_checkout_root(&direct_sub),
            Some(root.join("super/sub"))
        );

        // Linked worktree of normal repo -> Some(main checkout)
        let linked_normal = RepoContext {
            repo_name: "normal".to_string(),
            repo_root: normal.clone(),
            source_root: root.join("wt"),
            git_dir: normal.join(".git/worktrees/wt"),
            git_common_dir: normal.join(".git"),
        };
        assert_eq!(main_checkout_root(&linked_normal), Some(normal));

        // Linked worktree of bare repo stored in `.git` -> None
        let linked_bare_dotgit = RepoContext {
            repo_name: "main-wt".to_string(),
            repo_root: root.join("bare-wrap/main-wt"),
            source_root: root.join("bare-wrap/main-wt"),
            git_dir: bare_dotgit.join("worktrees/main-wt"),
            git_common_dir: bare_dotgit,
        };
        assert_eq!(main_checkout_root(&linked_bare_dotgit), None);

        // Linked worktree of bare repo named `*.git` -> None
        let linked_bare_named = RepoContext {
            repo_name: "wt".to_string(),
            repo_root: root.join("wt"),
            source_root: root.join("wt"),
            git_dir: root.join("main-repo.git/worktrees/wt"),
            git_common_dir: root.join("main-repo.git"),
        };
        assert_eq!(main_checkout_root(&linked_bare_named), None);

        // Linked worktree of a submodule -> None
        let linked_sub = RepoContext {
            repo_name: "sub-wt".to_string(),
            repo_root: root.join("sub-wt"),
            source_root: root.join("sub-wt"),
            git_dir: root.join("super/.git/modules/sub/worktrees/sub-wt"),
            git_common_dir: root.join("super/.git/modules/sub"),
        };
        assert_eq!(main_checkout_root(&linked_sub), None);
    }
}
