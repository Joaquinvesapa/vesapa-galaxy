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

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --no-deps -- -D warnings
cargo test --no-fail-fast
```
