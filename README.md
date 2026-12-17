# vesapa-galaxy

No-daemon orchestrator of orchestrators built on top of **`herdr-core` (`hc`)**,
**`herdr-app`**, native **Claude Code**, and native **Antigravity (`agy`)**.

See [docs/architecture-v2.md](docs/architecture-v2.md) for the full design.
*(The legacy v1 daemon + SQLite + Ratatui TUI architecture is preserved at Git tag `v1-daemon-archive`.)*

## How it works

- **Central (Claude Code Opus 5.5)** runs natively inside `herdr-app` and loads
  your Markdown brain from `~/.config/vesapa-galaxy/` once (kept warm in
  Anthropic's 1-hour prompt cache).
- **Children (`claude` or `agy -i`)** run interactively in background `hc`
  terminals inside isolated Git worktrees (`orq/<slug>`), with either a scoped
  `worker` profile or an autonomous `sub-orchestrator` profile.
- **Multi-account `agy`**: official `agy` binary with `.gemini/`-only isolated
  homes (`AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`), preserving `git`/`ssh`/`cargo`/`XDG`,
  and sticky 1 account per task.
- **Interactive handoff**: native `herdr-app` (`terminal.peek`, `terminal.keep`,
  `terminal.park`, or `hc attach`).

## Install

```sh
cargo install --path . --locked
```

## Markdown Brain (`vesapa-galaxy brain`)

Initialize and inspect the portable Markdown brain under `~/.config/vesapa-galaxy/`
(`config.toml`, `ORCHESTRATOR.md`, `templates/{worker,sub-orchestrator}.md`, and
`projects/<name>.{md,learnings.md,open.md}`):

```sh
# Initialize the brain directory (idempotent; add --force to reset defaults)
vesapa-galaxy brain init
vesapa-galaxy brain init --json

# Scaffold project docs, learnings inbox, and tagged open items
vesapa-galaxy brain add-project my-service --repo /path/to/my-service
vesapa-galaxy brain add-project my-service --force --json

# Inspect brain health, estimated Central prompt-cache tokens, pending learnings, and open items
vesapa-galaxy brain status
vesapa-galaxy brain status --json
```

## Central Orchestrator (`vesapa-galaxy central`)

Launch native Claude Code (Opus 5.5 by default) pointed at your Markdown brain
with `--append-system-prompt` (combining `ORCHESTRATOR.md` and a live `## Brain Index`)
inside a new `herdr-app` tab or directly in the current terminal:

```sh
# Open Central in a new herdr-app tab (auto-initializing the brain on first run)
vesapa-galaxy central --init

# Open Central in a specific herdr-app space with overrides
vesapa-galaxy central --space galaxy --model opus --effort high --autocompact auto

# Launch directly in the current terminal (no herdr-app required)
vesapa-galaxy central --here

# Resume an existing Claude session or inspect the exact launch plan first
vesapa-galaxy central --resume Central --here
vesapa-galaxy central --dry-run --json
```

Defaults are read from `~/.config/vesapa-galaxy/config.toml` (`[central]` here, `[defaults]` for `spawn`).
Override binary paths with `--claude-bin`/`VESAPA_GALAXY_CLAUDE_BIN` and
`--herdr-app-bin`/`VESAPA_GALAXY_HERDR_APP_BIN`.

## Multi-Account `agy` Profiles

Manage isolated Antigravity (`agy`) profiles that isolate only `.gemini/`
(`HOME=<isolated-home> AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`) while keeping your
existing `git`, `ssh`, `cargo`, `rustup`, `go`, `npm`, and `XDG` tooling intact:

```sh
# Create an isolated profile and run interactive Google login
vesapa-galaxy accounts add work-1
vesapa-galaxy accounts add work-2 --no-login

# List configured accounts (system `default` + isolated profiles)
vesapa-galaxy accounts list
vesapa-galaxy accounts list --json

# Check 5h and weekly quota buckets in parallel across accounts
vesapa-galaxy accounts usage
vesapa-galaxy accounts usage --account work-1 --json

# Remove an isolated profile (refuses when tokens/conversations exist unless --force)
vesapa-galaxy accounts remove work-1 --force
```

Override the `agy` binary path with `--agy-bin <bin>` or `VESAPA_GALAXY_AGY_BIN`.

## Spawning Children (`vesapa-galaxy spawn`)

Launch an isolated `agy` or `claude` child (`worker` or `sub-orchestrator`) inside
a fresh Git worktree (`<repo>/.orq/<slug>` on branch `orq/<slug>`, ignored locally
via `.git/info/exclude`) and a persistent background `hc` terminal:

```sh
# Spawn a scoped Antigravity worker on the highest-quota account
vesapa-galaxy spawn \
  --name auth-fix \
  --repo /path/to/repo \
  --runtime agy \
  --account auto \
  --mode auto \
  --task "Fix token refresh race condition and add regression tests"

# Spawn an autonomous Claude Code sub-orchestrator from a task file
vesapa-galaxy spawn \
  --name api-refactor \
  --repo /path/to/repo \
  --runtime claude \
  --role sub-orchestrator \
  --model opus \
  --effort high \
  --mode accept-edits \
  --task-file ./task.md \
  --json

# Spawn a read-only verifier for an existing run in the same repository
vesapa-galaxy spawn \
  --name verify-auth-fix \
  --repo /path/to/repo \
  --reviews auth-fix \
  --task "Verify auth-fix against acceptance criteria"
```

`--runtime`, `--role` and `--account` are optional: when omitted they come from `[defaults]` in
`config.toml`, then from the built-in `agy` / `worker` / `auto`. The default account is ignored
for `claude` children.

`--reviews <slug>` launches a `--role worker` verifier (not valid with `--role sub-orchestrator`)
for an existing run of the same repository. Without `--base-ref`, it starts from the reviewed run's
branch, stores `reviews` in `meta.json` and as an `hc` label, and adds a verification section to
the prompt (run, branch, commit range, read-only rules, and `PASS`/`FAIL` verdict with evidence,
without pointing to the implementer's report).

`--account auto` skips accounts whose `agy` first-run setup is unfinished (`setup pending` in
`accounts usage`). To finish it, spawn a child with that account explicitly and `hc attach` to it.

Local `agy` children get session-only anchored permission rules (`--settings`), on top of the rules
saved in the account: `hc label <slug> progress=[0-9]{1,2}/[0-9]{1,2}` (own slug only) and, when
launched from an `hc` terminal where `hc` reports an agent (not a plain shell), `hc send <parent> "<plain text>"`. For `--role sub-orchestrator`
only, `spawn` also adds exact anchored rules for safe worker delegation (`vesapa-galaxy spawn` with
`--task-file`, optional `--reviews`, and worker role, `ls`, `status`, `read`, `send`, `close`, and
`hc wait --children any|all`) with no shell metacharacters and never `--force`, `--delete-branch`,
`--mode`, `--on`, or binary/directory override flags. Paths with spaces or accents go between double
quotes. Other commands, including `hc send --force`, keep going through the usual approval.

### What a run may touch

Permission rules cannot know who owns a run, so every command checks it. A caller is a run when its
`HC_TERMINAL_ID` is a terminal labeled `galaxy=1`; Central and your own shells are not, and keep full
access. If `hc` cannot say who is calling, the command is refused.

| Command | Any caller | When a run calls |
|---------|------------|------------------|
| `read`, `status` | only on runs: metadata on disk, or a terminal with that exact name and `galaxy=1` | itself and its descendants |
| `send`, `close` | same; never an `hc` address or another terminal | its descendants |
| `spawn` | | only a `sub-orchestrator`, only `worker` children (whatever `config.toml` says), only in its own repository, and `--task-file` must be a regular file inside its own run directory |

This stops a confused or misled agent that uses the tool. It does not stop a hostile process of your
user, which can call `hc` and `git` directly or change its environment.

For plans of three or more steps, `spawn` tells both roles to report progress via
`hc label <slug> progress=0/N` and update it after each finished step (counts real steps, not a
percentage; `N/N` does not mark a run finished).

When `--repo` points inside a linked worktree, `spawn` resolves the main checkout (for a submodule, the
submodule's own checkout) for project name, run metadata, Claude trust, and default worktree placement (`<main>/.orq/<slug>`) so child
worktrees are never nested. Without `--base-ref`, the child starts from the commit checked out in that
worktree and warns if it has uncommitted changes, and `--base-ref` is read there too (`HEAD` is that
worktree's). A slug names one open run at a time: close a run before reusing its name. Bare repositories with worktrees keep their existing
behavior. Isolated `agy` children also receive `VESAPA_GALAXY_REAL_HOME` so leaders running in an isolated
account directory still resolve `--account default` and `~/.claude.json` against the user's real home.

Role templates default to built-in `worker` and `sub-orchestrator` rules and can be
overridden at `~/.config/vesapa-galaxy/templates/{worker,sub-orchestrator}.md`.
Run artifacts (`prompt.md`, `meta.json`, `tmp/`, `report.md`, `learnings.md`) are
stored under `~/.local/share/vesapa-galaxy/runs/<slug>/` (`0700` dirs, `0600` files).
For `agy` spawns, `spawn` briefly watches `hc get <slug>` and auto-accepts the
initial `"Trust this folder?"` prompt once (skip with `--no-auto-trust` or tune
wait via `VESAPA_GALAXY_TRUST_WAIT_MS`).
For local `claude` spawns (without `--on`), `spawn` checks `~/.claude.json` and refuses before
creating anything if Claude Code does not trust the repository's main checkout yet. Run
`claude` in that repository once, accept folder trust, exit, and spawn again.

A server left running by another build of `vesapa-galaxy` is stopped and replaced, so an update never shows the old page.

Each project keeps its planet, each worker a moon of that planet, and each verifier a real probe or telescope of that planet (even for planets without moons) until its run is closed. The server remembers them in `~/.local/share/vesapa-galaxy/map-names.json` (mode `0600`); `map --json` shows them but never writes the file. With more than eight projects, the ones without a planet share an asteroid belt.

Override binary paths with `--hc-bin`/`VESAPA_GALAXY_HC_BIN`,
`--agy-bin`/`VESAPA_GALAXY_AGY_BIN`, and `--claude-bin`/`VESAPA_GALAXY_CLAUDE_BIN`.

## Managing Children (`ls`, `status`, `read`, `send`, `close`)

Inspect, message, and safely clean up spawned children over `hc`:

```sh
# List active galaxy children (add --all to include finished/gone runs on disk)
vesapa-galaxy ls
vesapa-galaxy ls --all --json

# Inspect combined hc status, Git worktree state, and report/learnings metadata
vesapa-galaxy status auth-fix
vesapa-galaxy status auth-fix --json

# Read final report.md (falls back to live `hc read` screen if report.md is empty/missing)
vesapa-galaxy read auth-fix
vesapa-galaxy read auth-fix --report
vesapa-galaxy read auth-fix --learnings
vesapa-galaxy read auth-fix --screen --lines 200

# Forward a follow-up message to a running child via `hc send`
vesapa-galaxy send auth-fix "Add a regression test for expired refresh tokens"
vesapa-galaxy send auth-fix "Wrap up and write report.md" --force

# Safely close a child:
# - fails closed if `hc` is unreachable, and refuses before mutating if there are open descendant
#   runs, live terminals started by the run, or any other git checkout / non-empty `.orq/` inside its
#   worktree (`--force` only discards this run's own changes, never other work; `--keep-worktree`
#   skips only worktree checks while open child runs still block)
# - also refuses before mutating what git would refuse later: uncommitted changes or submodules
#   without --force, commits that no branch has (detached HEAD, unfinished rebase), a locked
#   worktree, folders you cannot delete, an unmerged branch with --delete-branch
# - captures runs/<slug>/learnings.md into ~/.config/vesapa-galaxy/projects/<repo>.learnings.md
# - prunes binary or >64 KiB files from runs/<slug>/tmp/ (keeping small text, tmp/.keep and whole
#   git repositories)
# - stops & removes the hc terminal and removes the worktree while preserving branch orq/<slug>
vesapa-galaxy close auth-fix
vesapa-galaxy close auth-fix --keep-worktree --json
vesapa-galaxy close auth-fix --force --delete-branch
```

Refusals end with commands you can paste as they are. Children are found by name (`parent_run` in
`meta.json`). Metadata from older versions only has a terminal address: if that leaves a doubt, `close`
refuses, and the message says how to settle it (`"parent_run": null`). Each run has a lock in
`~/.local/share/vesapa-galaxy/locks/`: a `spawn` cannot slip into a leader that is being closed, and a
second `close` of the same run waits and reports that it is already closed.

`hc ls` and `hc get` must answer within 10 seconds; `send` has no deadline, since it may wait for your draft.

All lifecycle commands accept `--hc-bin <bin>` / `VESAPA_GALAXY_HC_BIN` (default `hc`).

## Galaxy Map (`vesapa-galaxy map`)

Open a live browser window with the orbital map: Central is the star, projects are planets (nearer when they have workers, then today, this week, further away), workers are their moons (showing moon phase and step counts while working from the `progress` label), and verifiers are probes orbiting the moon they review (or the planet if the reviewed run is gone). Only working bodies move and leave a trail; tasks closed today are stars. Changes glide from the old place to the new one: a ship from Central drops the moons of new workers, picks up the ones of closed workers (they become stars when it is back), and brings the report of whoever finished. A worker that needs you is shown at once, without waiting for a ship. With `prefers-reduced-motion`, nothing is animated. The `?` button explains every drawing. Positions are computed from the data, and small or very crowded windows show a list instead. Selecting a worker opens its details (including who reviews whom) with an **Abrir terminal** button (via `herdr-app do pane.focus`, falling back to `terminal.peek`, plus best-effort `hyprctl` window focus), or print a single JSON snapshot:

```sh
# Start (or reuse) the on-demand localhost server and open/focus the map window
vesapa-galaxy map

# Choose a port or print the authenticated URL without launching a browser
vesapa-galaxy map --port 4848
vesapa-galaxy map --no-open

# Print a single JSON snapshot of the current orchestration state
vesapa-galaxy map --json
```

The map server listens on `127.0.0.1` only with a random per-run token (stored in `~/.local/share/vesapa-galaxy/map-server.json`, mode `0600`), streams updates over Server-Sent Events from one `hc events` process (plus a 5 s file refresh), and exits automatically 30 s after the last window closes (or 60 s after startup if no page connects).

Override binary paths with `--hc-bin`/`VESAPA_GALAXY_HC_BIN`, `--herdr-app-bin`/`VESAPA_GALAXY_HERDR_APP_BIN`, `--hyprctl-bin`/`VESAPA_GALAXY_HYPRCTL_BIN`, `--webapp-bin`/`VESAPA_GALAXY_WEBAPP_BIN`, and `--xdg-open-bin`/`VESAPA_GALAXY_XDG_OPEN_BIN`.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --no-deps -- -D warnings
cargo test --no-fail-fast
node --test web/map/galaxy.test.mjs
node web/map/check.mjs   # headless chromium: overlaps of the map in about 1100 cases, takes 1 to 2 minutes
```

Open `web/map/index.html` from disk to see the map with demo data (the buttons at the bottom start, add, finish and close workers through the same code as live data), or any other case from the address, for example `?proyectos=8&workers=5&lider=1` (see `web/map/shared/data.js`).
