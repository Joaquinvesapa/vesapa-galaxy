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

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --no-deps -- -D warnings
cargo test --no-fail-fast
```
