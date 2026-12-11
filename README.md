# vesapa-galaxy

Local agent orchestrator: a loopback daemon (`orchestrator-daemon`) runs the
Central agent and its workers; the TUI (`crates/tui`) and the herdr-app mod
(`clients/herdr-app-mod`) are thin clients over its WebSocket protocol.

## Install

```sh
cargo install --path crates/cli --locked
# fish, once, if ~/.cargo/bin is not on PATH yet:
fish_add_path ~/.cargo/bin
```

## herdr-app

```sh
vesapa-galaxy herdr install
```

adds the Central panel and its button to herdr-app. See
[docs/herdr-app-install.md](docs/herdr-app-install.md) for a new machine, how to
check it, how to undo it, and what to do when a file does not match.

## Use

```sh
vesapa-galaxy            # start the daemon if needed and open the Central in the TUI
vesapa-galaxy start      # only make sure the daemon is running (background)
vesapa-galaxy status     # running? pid, url, log path (exit 3 when not running)
vesapa-galaxy stop       # SIGTERM, only after checking the pid is our daemon
vesapa-galaxy logs [-f] [-n 200]
vesapa-galaxy daemon     # run the daemon in the foreground
```

Quitting the TUI leaves the daemon (and its workers) running; the next
`vesapa-galaxy` reattaches. A daemon started from the launcher runs in its own
session and logs to `~/.local/state/vesapa-galaxy/daemon.log`.

Global flags: `--config-dir` (default `~/.config/vesapa-galaxy`: `token`,
`daemon.json`, locks), `--data-dir` (default `~/.local/share/vesapa-galaxy`),
`--state-dir` (default `~/.local/state/vesapa-galaxy`), `--port` (default the
`daemon.json` port, else 4390), `--runtime-bin`.

Only one daemon runs per config dir: it holds an exclusive `flock` on
`<config-dir>/daemon.lock`, and launchers serialize on `launch.lock`, so two
`vesapa-galaxy` started at once share one daemon. `daemon.json` is written
atomically (`0600`) and removed on a clean exit.

### Start at login (optional)

`contrib/systemd/vesapa-galaxy.service` is a `systemd --user` unit that runs
`vesapa-galaxy daemon`; the header of the file has the install steps. It is
optional: without it the launcher starts the daemon on demand.

### Separate binaries

`orchestrator-daemon` and `orchestrator-tui` still work on their own with the
same flags (`cargo run -p orchestrator-daemon`, `cargo run -p
orchestrator-tui`); see `crates/tui/README.md`.

## Development

```sh
cargo fmt --check
cargo clippy --workspace --all-targets --no-deps -- -D warnings
cargo test --workspace --no-fail-fast
```
