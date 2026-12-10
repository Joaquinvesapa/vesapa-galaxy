# `vesapa-galaxy` launcher: one command opens the Central in the TUI
Branch: `feat/vesapa-galaxy-launcher` (from `main` @ `b8cb361`) | Delivery: single feature branch, commits per task, no push/PR

## Specs

- **S1 — Origin (verbatim)**: "pensemos y diseñemos ... para que podamos levantar la central mas que nada en la TUI con un comando corte 'vesapa-galaxy' y que me abra la central de TUI".
- **S2 — Default flow**: `vesapa-galaxy` (no args) takes a launcher lock, probes `GET /health` (≤300 ms); if the daemon does not answer it spawns `vesapa-galaxy daemon` detached (`setsid`, stdin null, stdout/stderr to `~/.local/state/vesapa-galaxy/daemon.log`), polls `/health` every 100 ms up to 5 s (clear error naming the log path otherwise), releases the lock and runs the TUI on the Central. Closing the TUI does not stop the daemon.
- **S3 — Subcommands**: `daemon` (foreground), `start`, `status`, `stop` (SIGTERM only after checking the pid really is our daemon), `logs`.
- **S4 — Daemon startup (user decision)**: "AMBOS": on demand by default, plus an optional systemd `--user` unit in `contrib/` (documented, never installed or enabled by us).
- **S5 — Keep binaries (user decision)**: `orchestrator-daemon` and `orchestrator-tui` keep working as before.
- **S6 — Out of scope (user decision)**: `--worker <id>` comes later.
- **S7 — Daemon hardening**: real single-instance lock (flock), `daemon.json` written atomically and removed on clean exit, files `0600` / dirs `0700`.
- **S8 — Safety**: tests never touch the real daemon or the real `~/.config/vesapa-galaxy`; they use temp config/data/state dirs and a free port.

## Tasks

- [x] **T1** (S5, S7) — `crates/daemon`: `orchestrator_daemon::run`, `daemon.lock` flock, atomic `daemon.json` + removal on clean exit, 0600/0700, `/health` reports `pid`; tests. Commit `9d7a519`.
- [x] **T2** (S5) — `crates/tui`: `orchestrator_tui::run(TuiArgs)`; `orchestrator-tui` is a wrapper. Commits `c464a3b` (clippy, see L4), `111eedc`.
- [x] **T3** (S1, S3) — `crates/cli` (`vesapa-galaxy`, clap) in the workspace. Commit `8d9c248` (with T4).
- [x] **T4** (S2) — `ensure_daemon` (health, detached spawn, timeout) + integration test. Commit `8d9c248`.
- [x] **T5** (S3) — `status` / `stop` / `logs`. Commit `c47aa64`.
- [x] **T6** (S4) — `contrib/systemd/vesapa-galaxy.service` (user unit), documented. Commit `aa1f194`.
- [x] **T7** — README install (`cargo install --path crates/cli --locked`, fish `fish_add_path ~/.cargo/bin`); herdr-app-mod hint suggests `vesapa-galaxy start`. Commit `a0ca49b`.
- [x] **T8** (S7, S8) — two parallel `vesapa-galaxy start` leave one daemon: `crates/cli/tests/launcher.rs` `parallel_starts_leave_a_single_daemon_and_stop_removes_it` (automated, temp dirs + free port).

## Log

- **L1 (request)**: see S1. Design approved after a survey of `crates/daemon/src/main.rs`, `crates/tui/src/main.rs` and `clients/herdr-app-mod/main.js:943`.
- **L2 (user decisions)**: S4 "AMBOS", S5 keep both binaries, S6 `--worker` later.
- **L3 (design deviations)**: two locks instead of one: the daemon holds `daemon.lock` for its whole life (single instance, also answers "is one running?"), launchers serialize on `launch.lock` while they probe and spawn; one shared lock would block the spawned daemon from taking it. `/health` now also returns `pid`, so `stop` checks health pid == `daemon.json` pid and `/proc/<pid>/exe` is `vesapa-galaxy daemon` or `orchestrator-daemon`. A daemon that holds the lock but does not answer is never signalled. The health probe is a std `TcpStream` HTTP/1.0 GET (no HTTP client dependency); `libc` is used for `setsid` and `kill`. T3 and T4 landed in one commit (the crate skeleton had nothing to run without `ensure`).
- **L4 (pre-existing issues found)**: on `main` @ `b8cb361`, `cargo clippy -D warnings` failed on `clippy::large_enum_variant` for `orchestrator_tui::client::ServerEvent` (clippy 1.100); fixed with an `#[allow]` in its own commit before T2. `cargo fmt --all --check` fails on pre-existing drift in `crates/core`, `crates/daemon` (auth/mcp/server/ws/tests), `crates/protocol/tests` and `crates/tui` (app/ui); untouched here, every new/edited file of this branch is rustfmt-clean.
- **L5 (evidence)**: `cargo clippy --workspace --all-targets --no-deps -- -D warnings` → exit 0. `cargo test --workspace --no-fail-fast` → 286 passed, 0 failed (new: 4 daemon `run::` tests, 7 cli unit, 3 cli integration; `launcher` 3 consecutive green runs, no daemon left behind). Live smoke in tmux with temp HOME/config/data/state and port 47911: `vesapa-galaxy` started the daemon and opened the TUI on the Central; Ctrl-C closed the TUI and `status` still showed the daemon; `stop` stopped it. The user's running daemon (port 4390, an older build without the lock) was not touched; the launcher will reuse it since it answers `/health`.
