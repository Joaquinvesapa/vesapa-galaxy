# AGENTS.md

## What this project is

Local agent orchestrator: a loopback daemon runs the Central agent and its workers; a TUI and a
herdr-app mod are thin clients over its WebSocket protocol. See `docs/architecture.md`.

## Stack

| Field | Value |
|-------|-------|
| Language | Rust, edition 2024 (workspace in `crates/`); plain JavaScript for the herdr-app mod (`clients/herdr-app-mod/`) |
| Runtime | Native Linux binary (`vesapa-galaxy`); the mod runs in herdr-app's QuickJS |
| Framework | tokio + axum (daemon), ratatui (TUI), clap (CLI) |
| Database | SQLite through rusqlite (bundled) |
| Test runner | `cargo test` |
| Linter / formatter | clippy + rustfmt |
| Package manager | cargo (`Cargo.lock` is committed) |

## Commands

```sh
cargo fmt --check
cargo clippy --workspace --all-targets --no-deps -- -D warnings
cargo test --workspace --no-fail-fast
cargo install --path crates/cli --locked
```

On a machine where Rust comes from mise, prefix them with `mise x rust --`.

## Testing

| Field | Value |
|-------|-------|
| How the suite is run | `cargo test --workspace --no-fail-fast` |
| Isolation | Tests use temp config/data/state/home dirs and a free port; they never touch the user's daemon or real `~/.config` |

## Architecture conventions

- **Folder structure:** `crates/protocol` (wire types), `crates/core` (domain), `crates/daemon`,
  `crates/tui`, `crates/cli` (launcher), `clients/` (other front ends).
- **Layer separation:** the daemon owns all orchestration state; clients only speak the WebSocket
  protocol.
- **Naming:** agent/worker vocabulary in code and APIs, no galaxy or space metaphors.
- **Error handling:** `anyhow` with context in binaries, `thiserror` in `core`.

## Code conventions

- Errors that a user will read name the path involved.
- Files that hold secrets or state are written atomically, `0600`, in `0700` directories, and
  symlinks are refused.
