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

- [ ] **T1** (S5, S7) — `crates/daemon`: `orchestrator_daemon::run`, `daemon.lock` flock, atomic `daemon.json` + removal on clean exit, 0600/0700; tests.
- [ ] **T2** (S5) — `crates/tui`: `orchestrator_tui::run(cli)`; `orchestrator-tui` becomes a wrapper.
- [ ] **T3** (S1, S3) — `crates/cli` (`vesapa-galaxy`, clap) in the workspace.
- [ ] **T4** (S2) — `ensure_daemon` (health, detached spawn, timeout) + integration test.
- [ ] **T5** (S3) — `status` / `stop` / `logs`.
- [ ] **T6** (S4) — `contrib/systemd/vesapa-galaxy.service` (user unit), documented.
- [ ] **T7** — README install (`cargo install --path crates/cli --locked`, fish `fish_add_path ~/.cargo/bin`); herdr-app-mod hint suggests `vesapa-galaxy start`.
- [ ] **T8** (S7, S8) — two parallel `vesapa-galaxy start` leave one daemon (automated).

## Log

- **L1 (request)**: see S1. Design approved after a survey of `crates/daemon/src/main.rs`, `crates/tui/src/main.rs` and `clients/herdr-app-mod/main.js:943`.
- **L2 (user decisions)**: S4 "AMBOS", S5 keep both binaries, S6 `--worker` later.
