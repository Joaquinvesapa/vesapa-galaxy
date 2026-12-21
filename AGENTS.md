# AGENTS.md

## What this project is

`vesapa-galaxy` v2 is a no-daemon CLI orchestrator of orchestrators built over `herdr-core` (`hc`),
native Claude Code (Central Opus 5.5), and native Antigravity (`agy -i` with isolated `.gemini/`
account profiles). See `docs/architecture.md`.

The legacy v1 daemon/SQLite/TUI codebase is only in the Git history.

## Stack

| Field | Value |
|-------|-------|
| Language | Rust, edition 2024 (single binary crate at repo root) |
| Runtime | Native Linux binary (`vesapa-galaxy`) orchestrating `hc`, `claude`, and `agy` |
| CLI framework | `clap` (derive + env) |
| Persistence | Markdown brain in `~/.config/vesapa-galaxy/`; runtime state in `~/.local/share/vesapa-galaxy/`; live process registry in `hc` labels |
| Test runner | `cargo test` and `node --test web/map/galaxy.test.mjs` |
| Linter / formatter | `clippy` + `rustfmt` |
| Package manager | `cargo` (`Cargo.lock` is committed) |

## Commands

```sh
cargo fmt --check
cargo clippy --all-targets --no-deps -- -D warnings
cargo test --no-fail-fast
node --test web/map/galaxy.test.mjs
cargo install --path . --locked
```

## Testing

| Field | Value |
|-------|-------|
| How the suite is run | `cargo test --no-fail-fast` and `node --test web/map/galaxy.test.mjs` |
| Isolation | Tests use temporary `--config-dir`, `--data-dir`, and fake `HOME`/binary stubs; they never touch the user's real `~/.config/vesapa-galaxy`, `~/.local/share/vesapa-galaxy`, or live `hc` sessions |

## Code conventions

- Errors that a user will read name the path or command involved.
- Account profile directories and private runtime state use `0700` directories and `0600` files.
- Never copy private credentials (e.g., `~/.ssh`, `~/.gitconfig`, OAuth tokens); isolated `agy` homes symlink user tooling and isolate only `.gemini/`.
- `test_` prefix on integration and unit test functions.
