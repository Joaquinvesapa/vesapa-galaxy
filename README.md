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
```

Role templates default to built-in `worker` and `sub-orchestrator` rules and can be
overridden at `~/.config/vesapa-galaxy/templates/{worker,sub-orchestrator}.md`.
Run artifacts (`prompt.md`, `meta.json`, `tmp/`, `report.md`, `learnings.md`) are
stored under `~/.local/share/vesapa-galaxy/runs/<slug>/` (`0700` dirs, `0600` files).
For `agy` spawns, `spawn` briefly watches `hc get <slug>` and auto-accepts the
initial `"Trust this folder?"` prompt once (skip with `--no-auto-trust` or tune
wait via `VESAPA_GALAXY_TRUST_WAIT_MS`).

Override binary paths with `--hc-bin`/`VESAPA_GALAXY_HC_BIN`,
`--agy-bin`/`VESAPA_GALAXY_AGY_BIN`, and `--claude-bin`/`VESAPA_GALAXY_CLAUDE_BIN`.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --no-deps -- -D warnings
cargo test --no-fail-fast
```
