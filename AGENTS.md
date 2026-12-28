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

Rules for every test, in short:

- Test first: see it fail for the right reason, then make it pass.
- While you work, run only the tests of what you touch. Run the whole suite once, at the end, and again only if the code changes after that.
- Wait for events, not for fixed times. No test leaves a process running or touches what is real.
- Keep the 4 test threads. Do not build with `--release` to test, and do not leave extra `target/` folders behind.
- Never remove, ignore or weaken a test to make it pass.

The details are in the `testing` skill, [`.claude/skills/testing/SKILL.md`](.claude/skills/testing/SKILL.md). Read it before you write, change or run tests.

## Task board

The owner's ideas and tasks are on a private Trello board: [vesapa-galaxy](https://trello.com/b/VlZOvHsL/vesapa-galaxy).

- Lists: **Ideas** → **Por hacer** (to do) → **En curso** (in progress) → **A revisar** (to review) → **Listo** (done).
- The owner and Central keep it up to date. Workers, verifiers and any other agent do not create, move or edit cards unless the user asks.
- This repository is public: do not copy private content from the board into issues, commits or docs.

## Code conventions

- Errors that a user will read name the path or command involved.
- Account profile directories and private runtime state use `0700` directories and `0600` files.
- Never copy private credentials (e.g., `~/.ssh`, `~/.gitconfig`, OAuth tokens); isolated `agy` homes symlink user tooling and isolate only `.gemini/`.
- `test_` prefix on integration and unit test functions.
