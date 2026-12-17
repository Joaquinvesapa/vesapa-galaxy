# vesapa-galaxy v2 — Architecture (Orchestrator of Orchestrators, No Daemon)

> **v1 Archive:** The original daemon + SQLite + Ratatui TUI + `gentle-shell` architecture is preserved at Git tag `v1-daemon-archive`.

## 1. Purpose & Core Shift

`vesapa-galaxy` v2 is a **no-daemon, CLI-first orchestration layer** built on top of **`herdr-core` (`hc`)**, **`herdr-app`**, **native Claude Code**, and **native Antigravity (`agy`)**.

### Why this shift (v1 → v2)

1. **Orchestrator of Orchestrators, not only shallow workers.**
   The Central session (Claude Opus 5.5) coordinates independent child sessions that can run either as scoped **workers** (focused execution, no nested subagents) or full **sub-orchestrators** (own skills, MCPs, and nested subagents) inside isolated Git worktrees.
2. **Heavy knowledge in Central, surgical slices in children (Prompt Cache economics).**
   - **Claude Code (Opus 5.5)** keeps a **1-hour prompt cache TTL** on the main conversation with `--system-prompt-snapshot on` (~90%+ cache hit rate). Loading curated Markdown project knowledge once into Central makes subsequent turns cheap.
   - **Antigravity (`agy`)** uses an implicit server-side KV cache with a **~5-minute retention cliff**, which fits bursty child execution (turns seconds apart) across multiple Google accounts, not an idle Central waiting between human replies.
   - Therefore: **Central holds the full project brain (`.md`)** and passes only the exact task slice, rules, and relevant open items to each child.
3. **No custom daemon, no SQLite, no custom chat UI.**
   `herdr-core` (`hc`) already provides persistent background terminals, bidirectional child-to-parent messaging (`hc send <parent terminal id>`), non-polling waits (`hc wait --children all|any`), metadata labels (`--label k=v`), and multi-machine execution. `herdr-app` already provides native instant interactive handoff (`terminal.peek`, `terminal.keep`, `terminal.park`, `hc attach`) without killing/resuming headless processes.
4. **Native CLIs only — no `gentle-shell`, no HTTP OAuth proxies (CPA/ECPA).**
   - Central runs native `claude` directly inside `herdr-app` (native `/context`, `/compact`, `/usage`, zero translation bugs).
   - Children run native `claude` or native `agy -i` (interactive mode, ToS-compliant unmodified harness, zero stateless proxy bugs).

---

## 2. High-Level Topology

```
┌─────────────────────────────────────────────────────────────────────────┐
│  herdr-app (window & native interactive handoff: peek / keep / park)    │
│                                                                         │
│  ┌───────────────────────────────┐   ┌────────────────────────────────┐ │
│  │ Central: Claude Code (Opus)   │   │ Live Children in hc (--bg)     │ │
│  │ • Native /context /compact    │   │ • claude  (isolated worktree)  │ │
│  │ • 1h cache over ~/.config/... │   │ • agy -i  (isolated .gemini/)  │ │
│  │ • Runs `vesapa-galaxy` + `hc` │   │ • Reports via hc send + .md    │ │
│  └───────────────┬───────────────┘   └────────────────▲───────────────┘ │
└──────────────────┼────────────────────────────────────┼─────────────────┘
                   │                                    │
                   ▼                                    │
    ┌──────────────────────────────┐       ┌────────────┴──────────────┐
    │  vesapa-galaxy CLI (Rust)    │──────▶│  herdr-core (`hc`)        │
    │  • central                   │       │  • persistent PTYs        │
    │  • accounts (add/list/usage) │       │  • hc wait / hc send      │
    │  • spawn / ls / status/close │       │  • labels = live registry │
    │  • brain (init/status)       │       │  • multi-machine support  │
    └──────────────┬───────────────┘       └───────────────────────────┘
                   │
                   ▼
    ┌──────────────────────────────────────────────────────┐
    │  ~/.config/vesapa-galaxy/  (Config + Markdown Brain) │
    │  ~/.local/share/vesapa-galaxy/ (Runtime State)       │
    └──────────────────────────────────────────────────────┘
```

---

## 3. Filesystem Layout

### Configuration & Markdown Brain (`~/.config/vesapa-galaxy/`)

Can be tracked in a private Git repo or dotfiles sync directly:

```
~/.config/vesapa-galaxy/
├── config.toml                   # Defaults: central model, worktree root, default runtime/role
├── ORCHESTRATOR.md               # Central operating manual (delegation, rules, promotion loop)
├── templates/
│   ├── worker.md                 # Scoped child rules (no nested subagents, strict boundaries)
│   └── sub-orchestrator.md       # Autonomous child rules (may use skills/subagents, structured report)
└── projects/
    ├── <project>.md              # Dense project summary, architecture, conventions (loaded into Central cache)
    ├── <project>.learnings.md    # Sub-.md: discoveries & automation ideas captured from children for Central triage
    └── <project>.open.md         # Tagged open items `[slug]` so Central injects only relevant ones into a child
```

### Runtime State (`~/.local/share/vesapa-galaxy/`)

Machine-local, ephemeral or credential-bearing (never committed):

```
~/.local/share/vesapa-galaxy/
├── agy-accounts/
│   └── <account-name>/           # Isolated HOME for `agy` (0700)
│       ├── .gemini/              # Isolated per-account Antigravity token & conversations
│       └── <symlinks>            # Tooling links to real user config (see §4)
├── locks/
│   └── <slug>.lock               # One lock per run, held by `close` and `spawn`; outlives the run
└── runs/
    └── <slug>/
        ├── meta.json             # Run metadata; `parent_run` is the slug of the run that spawned it
        ├── prompt.md             # Exact rendered prompt dispatched to the child
        ├── report.md             # Structured final report written by the child
        ├── learnings.md          # Candidate learnings written by the child (triaged on close)
        └── tmp/                  # Child scratch space (heavy artifacts pruned on close; small text kept)
```

Worktrees live either inside `<repo>/.orq/<slug>` (matching `.gitignore` / repo-local isolation) or under `~/.local/share/vesapa-galaxy/worktrees/<repo>/<slug>` (configurable in `config.toml`), always on branch `orq/<slug>` so the user's primary working copy is never touched.

---

## 4. Multi-Account Antigravity (`agy`) Isolation Strategy

Verified facts on `agy 1.5.25`:
- Top-level interactive `agy` **does not accept `--gemini-dir`** (only `agy acp` does).
- `HOME=<isolated-home> AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1 agy ...` isolates Google account authentication cleanly without touching the OS keyring or logging out other accounts.
- `agy usage --json` returns exact `remaining_fraction` and `reset_time` for both `5h` and `weekly` buckets.

### Preserving developer tooling inside an isolated `HOME`

Because a coding child running under `agy` spawns `git`, `ssh`, `gh`, `cargo`, `rustup`, `npm`, `go`, etc., setting `HOME=<isolated-home>` naively would break those tools. `vesapa-galaxy accounts add <name>` prepares each account directory (`0700`) so **only `.gemini/` is isolated**:

1. Real environment variables forwarded explicitly at spawn time (when unset or pointing to real `$HOME`):
   - `VESAPA_GALAXY_REAL_HOME` (so nested `vesapa-galaxy` invocations inside an isolated `agy` leader still resolve the system `default` account and `~/.claude.json` against the real home, used only when it is an absolute existing directory; whoever controls it also controls `HOME`, so both are trusted the same way, and an unreadable `~/.claude.json` is "unknown" for both: `spawn` continues and Claude Code's own trust dialog decides)
   - `XDG_CONFIG_HOME`, `XDG_CACHE_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`
   - `CARGO_HOME`, `RUSTUP_HOME`, `GOPATH`, `NPM_CONFIG_CACHE`, `GIT_CONFIG_GLOBAL`, `GNUPGHOME`
2. Read-only convenience symlinks inside `<isolated-home>` pointing to the real user home (never copying private material):
   - `.gitconfig`, `.ssh`, `.config`, `.local`, `.cache` (only when present in real `$HOME`).
3. **Never symlinked**: `.gemini/` is a real directory owned exclusively by `<isolated-home>`.

### Account Selection Policy (ToS-conscious)

- **Sticky 1 account per child task**: once a child starts on account `X`, all turns and interactive handoffs for that child stay on account `X`.
- No request-level round-robin pooling across accounts.
- `vesapa-galaxy accounts usage` queries `agy usage --json` per configured account in parallel so either the human or Central can pick the healthiest account explicitly (or `--account auto` picks the highest remaining `5h`/`weekly` bucket among accounts with finished first-run setup at spawn time, sticky for the whole run).

---

## 5. CLI Surface (`vesapa-galaxy`)

Single Rust crate/binary (`crates/cli` or workspace root crate) with zero background daemon:

### `vesapa-galaxy brain`
- `brain init`: scaffolds `~/.config/vesapa-galaxy/` with default `config.toml`, `ORCHESTRATOR.md`, `templates/{worker,sub-orchestrator}.md`, and `projects/`.
- `brain status`: lists projects, sizes (chars/est. tokens) of `.md` / `.learnings.md` / `.open.md`, and pending unpromoted learnings.

### `vesapa-galaxy accounts`
- `accounts add <name>`: initializes `<isolated-home>` (preserving dev tooling) and runs interactive `agy` login (`AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`) once.
- `accounts list`: lists registered `agy` accounts (`default` keyring + isolated profiles).
- `accounts usage [--json]`: runs `agy usage --json` per account in parallel and prints `5h` / `weekly` remaining % and reset times.
- `accounts remove <name>`: removes an isolated profile directory after confirmation.

### `vesapa-galaxy spawn`
```sh
vesapa-galaxy spawn \
  --name <slug> \
  --repo <path-or-project-name> \
  [--runtime <agy|claude>] \
  [--role <worker|sub-orchestrator>] \
  [--account <name|auto>] \
  [--model <model>] \
  [--effort <low|medium|high|xhigh|max>] \
  [--mode <accept-edits|auto|plan>] \
  [--base-ref <branch-or-commit>] \
  [--reviews <slug>] \
  [--on <hc-machine>] \
  [--task <text> | --task-file <path>]
```
`--runtime`, `--role` and `--account` fall back to `[defaults]` in `config.toml`, then to `agy` / `worker` / `auto`.

What `spawn` executes deterministically:
1. Validates repo, slug (`[a-z0-9-_]{1,32}`), and ensures no active `hc` terminal uses `<slug>`. When `--reviews <slug>` is passed, requires `--role worker` and verifies the target run exists in the same repository; without `--base-ref`, starts from the reviewed run's branch. A slug names one open run at a time. When `--repo` points to a linked worktree, `spawn` resolves the main checkout (for a worktree of a submodule, the submodule's own checkout, from its `core.worktree`) for `repo_name`, `meta.json`, Claude folder trust, and default worktree placement (`<main>/.orq/<slug>`) so worktrees never nest; without `--base-ref` (or `--reviews`), the child starts from the commit checked out in that worktree (warning if that worktree has uncommitted changes). `--base-ref` is resolved to a commit in the worktree given to `--repo`, and a repository without commits is refused before touching anything. Bare repositories with worktrees (no main checkout) keep their existing behavior.
2. Creates an isolated Git worktree (`git worktree add -b orq/<slug> <worktree-path> <base-ref>`) and `~/.local/share/vesapa-galaxy/runs/<slug>/tmp/`.
3. Resolves account (for `agy`) and builds the rendered prompt (`runs/<slug>/prompt.md`):
   - Task specification from Central (plus a `## Verification Scope` section for `--reviews` naming the reviewed run, branch, and commit range, instructing read-only inspection and a `PASS`/`FAIL` verdict with evidence, without referencing the implementer's report)
   - Role template (`worker.md` or `sub-orchestrator.md`, where `sub-orchestrator.md` documents how leaders commit first, spawn `--role worker` children with `--task-file`, wait with `hc wait --children any`, review/merge child branches, and close children before finishing)
   - Worktree/branch/tmp guardrails (never touch main checkout, never push/PR/merge into main unless explicitly authorized)
   - Explicit reporting contract: write final structured findings to `runs/<slug>/report.md`, optional discoveries to `runs/<slug>/learnings.md`, report multi-step progress (3+ steps) via `hc label <slug> progress=0/N` and each finished step, and notify parent via `hc send <parent terminal id> "<one-line status + report path>"` when done or blocked.
4. Launches the interactive agent via `hc run --bg`:
   - Labels attached: `galaxy=1`, `slug=<slug>`, `repo=<repo>`, `role=<role>`, `runtime=<runtime>`, `account=<acct>`, `branch=orq/<slug>`, and `reviews=<target>` when `--reviews` is passed.
   - For `claude`: `hc run --bg --name <slug> --cwd <worktree> --label ... claude --model <m> --effort <e> --permission-mode <mode> "<prompt>"`
   - For `agy`: `hc run --bg --name <slug> --cwd <worktree> --label ... env HOME=<isolated> VESAPA_GALAXY_REAL_HOME=<real-home> AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1 <preserved-env...> agy --add-dir <run_dir> --settings <permissions> --model <m> --effort <e> --mode <mode> -i "<prompt>"` (`--add-dir` lets the child write its report, learnings and `tmp/` without approval prompts; `--settings` carries the saved permission rules plus anchored rules for `hc label <slug> progress=[0-9]{1,2}/[0-9]{1,2}` and `hc send <parent> "<plain text>"`, and for `--role sub-orchestrator` only, anchored rules for safe worker-delegation commands: `vesapa-galaxy spawn` with `--task-file` and optional `--reviews`, `ls`, `status`, `read`, `send`, `close`, and `hc wait --children any|all`, with no shell metacharacters and never `--force`, `--delete-branch`, `--mode`, `--on`, or binary/directory override flags; these rules only skip the approval, see "Who may touch what")
5. Prints structured JSON (when piped) or concise status with `hc` address, worktree path, branch, account, and `report.md` path.

### `vesapa-galaxy ls | status | read | send | close`
- `ls [--all] [--json]`: queries `hc ls --json`, filters `label galaxy=1`, shows slug, runtime, account, role, `hc` status, branch, and whether `report.md` / `learnings.md` exist.
- `status <slug>`: combines `hc get <slug>` + git diff/commit summary in the worktree + report/learnings presence.
- `read <slug> [--report | --learnings | --screen]`: reads structured `report.md`, `learnings.md`, or forwards to `hc read <slug>`.
- `send <slug> <message>`: forwards follow-up to `hc send <slug>`.
- `close <slug> [--keep-worktree] [--delete-branch] [--force]`:
  1. Takes the run's lock (a second `close` waits, then reports that the run is already closed). Before any mutation, fails closed if `hc` cannot be reached and refuses if there is open work of others (see "Children and locks") or, unless `--keep-worktree`, any registered Git worktree, any other checkout or bare repository (a `.git` file or folder, or `HEAD`, `objects` and `refs` together, also in ignored folders, without following symlinks, except the worktree's own submodules) or a non-empty `.orq/` directory inside the run's worktree. `--force` only discards this run's own uncommitted changes (and force-deletes its branch with `--delete-branch`) and never overrides open child runs or nested worktrees; `--keep-worktree` skips only the worktree checks while open child runs still block.
  2. Checks everything git would refuse once the terminal is gone: uncommitted changes and submodules (refused without `--force` or `--keep-worktree`), commits that no branch, tag or remote has (a detached `HEAD`, an unfinished rebase, merge, cherry-pick or bisect; the message gives the `git branch` command that saves them, and `--force` loses them), a locked or unregistered worktree, a broken `.git` file, folders this user cannot empty, and with `--delete-branch` a branch that is unmerged or checked out elsewhere. Every refusal gives commands that work as written.
  3. Appends non-empty `runs/<slug>/learnings.md` into `~/.config/vesapa-galaxy/projects/<project>.learnings.md` with date + slug header (for Central triage).
  4. Prunes heavy files from `runs/<slug>/tmp/` while keeping small text files (`<= 64 KiB`) and anything marked under `tmp/.keep` / `report.md`. Checkouts and bare repositories in `tmp/` are left whole, and the summary names them.
  5. Stops and removes the `hc` terminal (`hc kill` + `hc rm`).
  6. Removes the Git worktree (preserving the `orq/<slug>` branch unless `--delete-branch`). If its folder is already gone, git forgets that worktree only (`git worktree remove`, not `prune`, which would also forget others whose folder is missing for now).

#### Who may touch what

`agy` permission patterns cannot know who owns a terminal, so `src/guard.rs` checks it in every command:
- `read`, `status`, `send` and `close` accept only runs: metadata on disk, or a terminal with that exact name and the label `galaxy=1`. The address of the checked terminal is what reaches `hc`.
- The caller is a run when its `HC_TERMINAL_ID` is a terminal labeled `galaxy=1`. Then `send` and `close` work only on its descendants, and `read` and `status` also on itself. Its `spawn` needs the role `sub-orchestrator`, creates only `worker` children whatever `[defaults].role` says, only in its own repository, and takes `--task-file` only from its own run directory (after resolving symlinks).
- Central and the user's shells are not runs and keep full access. If `hc` cannot say who the caller is, the command is refused.

**What this is:** a way to stop a confused or misled agent that uses the tool. **What it is not:** a barrier against a hostile process of the same user, which can call `hc` and `git`, edit `meta.json`, unset `HC_TERMINAL_ID`, or act from a terminal it opened without the label.

The rule that lets an `agy` child run `hc send <parent>` without approval is given only if `hc` reports an agent (`claude-code` or `antigravity`) in the parent terminal at spawn time. A shell would run the text as a command, so for anything else the child asks. Messages cannot start with `!` or `/`, nor contain control characters.

#### Children and locks

- Each run stores the slug of the run that spawned it (`parent_run`; `null` when nobody did). `close` walks those names through the whole tree, closed runs included. No addresses, no clocks.
- Any live terminal whose parent chain in `hc` reaches the run's terminal blocks too, run or not: `hc` would end it together with its parent.
- Metadata without `parent_run` (older versions) is matched by terminal address. That address may have changed hands, so any doubt blocks, and the message says how to settle it. The same goes for a chain that breaks at unreadable or missing metadata. A doubt never blocks a worker, which has no children, nor a run whose repository is known to be another one.
- A lock shared by all runs (`locks/.worktrees.lock`) makes `spawn` and `close` take turns to look at and change git worktrees, since git fails if one disappears meanwhile. It is not held while the terminal is being ended.
- `close` holds the run's lock exclusively. `spawn` holds its parent's while it creates the child, and refuses if the parent is closed by then.

#### Known limits

- Plain files that git ignores are deleted with the worktree, without a warning, as `git worktree remove` does.
- `close` waits without a deadline while a `spawn` under the same run is stuck in `hc run`. It says that it is waiting.
- A clone made in an ignored folder while `close` is ending the terminal, after the checks, is deleted.
- A `claude` leader can pass `--mode`, `--on` and `--worktree-dir` to `spawn`. The `agy` rules ask for approval.
- A bare repository committed to the project, like a test fixture, blocks every `close` there: use `--force` after moving it out, or `--keep-worktree`.
- Commits left behind on a detached `HEAD` by switching back to a branch are lost without a warning: only the worktree's reflog had them.
- An `agy` child keeps its `hc send <parent>` rule if the parent's agent exits later and leaves a shell in that terminal.

### `vesapa-galaxy central`
- Launches native Claude Code (`claude --model opus --name Central --append-system-prompt-file ...`) inside `herdr-app` (or current terminal with `--here`), pointing Central at `~/.config/vesapa-galaxy/ORCHESTRATOR.md` and the index of `projects/*.md`.
- Central loads the project `.md` files once (kept warm in Anthropic's 1-hour cache) and orchestrates children using `vesapa-galaxy` + `hc wait --children`.

---

## 6. Interactive Handoff in `herdr-app`

Because every child is a live interactive terminal inside `herdr-core` (`hc`):
- **Inspect without disrupting:** `herdr-app do terminal.peek '{"terminal":"<slug>"}'`
- **Take over in a real pane/tab:** `herdr-app do terminal.keep '{"terminal":"<slug>","place":"right"}'` (or `hc attach <slug>` in any terminal)
- **Send back to background:** `herdr-app do terminal.park '{"terminal":"<slug>"}'`

No headless-to-interactive teardown/resume state machine is needed.

---

## 7. Phased Delivery Plan

- **Phase 0 — Archive v1 & Lock v2 Spec (current)**
  - Tag current `main` as `v1-daemon-archive`.
  - Write `docs/architecture-v2.md` and ODD tracking document `odd/tasks/v2-no-daemon-orchestrator.md`.
  - Strip legacy v1 daemon/SQLite/TUI crates from `main` (keep clean Rust workspace for v2 CLI).
- **Phase 1 — Multi-Account `agy` Profiles & Live `hc` Verification**
  - Implement `vesapa-galaxy accounts add | list | usage | remove` with `.gemini/`-only isolation and dev-tool env/symlink preservation.
  - Smoke-test `agy -i` inside `hc run --bg` end-to-end (verify startup, `git`/`ssh`/`cargo` access, `hc send <parent terminal id>` callback, and `herdr-app` `peek`/`keep`).
- **Phase 2 — Child Lifecycle CLI over `hc`**
  - Implement `spawn`, `ls`, `status`, `read`, `send`, `close` (worktree lifecycle, `runs/<slug>/tmp/` pruning, `worker` vs `sub-orchestrator` templates, `hc` label registry, safety guards on dirty worktrees).
- **Phase 3 — Markdown Brain & Central Launcher**
  - Implement `brain init | status` and `central` launcher (`ORCHESTRATOR.md`, `projects/<repo>.md`, `*.learnings.md`, `*.open.md`, learnings capture on `close`, prompt-cache-friendly Central system instructions).
- **Phase 4 (Optional) — Thin `herdr-app` Dashboard Mod**
  - Replace the heavy v1 chat mod with a minimal status panel reading `vesapa-galaxy ls --json` + `vesapa-galaxy accounts usage --json` with one-click `terminal.peek`, `terminal.keep`, and `close`.
