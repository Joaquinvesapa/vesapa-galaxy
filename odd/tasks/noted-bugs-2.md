# Noted bugs, second batch: the map server, a dry run that writes, and issue 10

Status: **done** (2026-12-21), merged and installed. Left: the push and the answer to issue 10, with the user's word. Approved with D1 and D2 as proposed.

## Goal

Fix the five low-priority bugs that were left after [noted-bugs-1.md](noted-bugs-1.md), and the two minor points that keep issue 10 open, so
that it can be closed.

## Specs

- **S1**: `vesapa-galaxy map` works at any moment, also while the old server is shutting down.
- **S2**: a map server with nothing to do sleeps, and no client can hold the thread that accepts connections.
- **S3**: the map keeps a worker next to its leader while the leader's run is open, also when the leader's terminal is gone.
- **S4**: clicks on the map leave no threads behind, and a report that changed is always read again.
- **S5**: `--dry-run` writes nothing.

## What was checked before planning

Reproduced on `a65f991` with stubs, real sockets and real processes; the first batch did not touch this code:

- **B1**: with `hc` slow (3 s) when the idle time ends, the old server keeps the port while it waits for its refresher, and `map` fails with
  "port ... is already in use by another process". With a quick `hc` it does not happen. Trying again works.
- **B2** (issue 10): 41 wakeups per second and about 0.1% of CPU with one quiet window. The 503 is written on the accept thread, with
  a limit of 100 ms; it took 15 ms in all with 32 connections held.
- **B3**: `kid.parent` is `lead` while the terminal of `lead` exists, also finished, and `null` once it is removed, although `meta.json` says
  `parent_run: lead`. `resolve_central` follows the same chain of terminals, so the link to Central is probably lost too (read, not tried).
- **B4**: five clicks with a `herdr-app` that leaves a process behind took the server from 3 to 13 threads, and back to 3 when it ended.
- **B5**: a report rewritten with the same length and its old date stays as it was in the map.
- **B6**: `central --init --dry-run` creates `config.toml`, `ORCHESTRATOR.md`, `projects/` and `templates/`.
  A test expects it today (`tests/brain_central.rs`, "With --init, central initializes the brain automatically"). See D2.

## Tasks

Two workers at once, with no files in common.

Worker `map-edges` (`claude`), then a verifier with `--reviews map-edges`, because it listens on a port:
- [x] **T1** (S1): on shutdown, close the listener first, then wait for the threads. A `map` that arrives meanwhile finds the port free, and the old
  server must not delete the record of the new one.
- [x] **T2** (S2, #10): wait for connections with `poll`, declared like the calls to `signal` and `kill` that are already there, instead of
  sleeping 25 ms. It wakes for a connection, a signal, or the end of the idle time, and once per second at most otherwise. Systems
  other than Linux keep today's loop. The 503 is one write that never waits.
- [x] **T3** (S3): the leader comes from `parent_run`, and from the terminal only for older metadata. If its chain of terminals is broken, a
  worker takes the Central of its leader.
- [x] **T4** (S4): the date of last change (`ctime`) joins the stamp in `memo.rs`. The output of `herdr-app` and `hyprctl` goes to a private
  temporary file instead of pipes with reader threads. See D1.
- Files: `src/map/`, `tests/map.rs`, `docs/map.md`.
- Done when: `map` starts at once with the slow `hc` of B1; a quiet server wakes at most 3 times per second, and still ends on time and on
  `SIGTERM`; `kid` stays with `lead` in B3; the five clicks of B4 leave the number of threads as it was; B5 shows the new state.

Worker `dry-init` (`agy`), no verifier:
- [x] **T5** (S5): `central --init --dry-run` shows the plan with the built-in instructions and default configuration, says that `--init` would
  create the brain, and writes nothing. Without `--init` it still fails if there is no brain.
- Files: `src/central.rs`, `src/brain.rs` if needed, `tests/brain_central.rs`, `docs/cli.md`.
- Done when: the command works with a `--config-dir` that does not exist, and it still does not exist afterwards.

Central:
- [x] **T6**: in `.github/workflows/ci.yml`, `actions/checkout` from v4 to v7 and `actions/setup-node` from v4 to v7: v4 uses Node 20, which GitHub
  has retired. Read their notes on breaking changes first. Only a push proves it.
- [x] **T7**: correct the status of `noted-bugs-1.md` (it was pushed), merge one branch at a time, run all checks, compare the new binary with
  the installed one read-only, look at the real map, and install. Then, with the user's word: push, wait for CI, answer issue 10 with the
  commits and close it.

## Decisions for the user

- **D1** (T4): the threads of `/open` are harmless and rare: they end with the process that `herdr-app` left. Simply closing the pipes could end
  that process when it writes, so the fix is the temporary file. Proposed: do it if it leaves less code than today; if not, write it
  down as a known limit.
- **D2** (T5): fixing B6 changes what that test asserts, so it is a change of behavior and not only a fix. Proposed: do it. The test keeps
  checking that `--init` creates the brain, but with a real launch (stub binaries), and a new one checks that the dry run does not.

## Risks

- T2 changes the main loop of the server: an error there means a server that never ends or a map that does not open. That is why it has a verifier.
- T2 adds one more `unsafe` call. The other way without it, a thread blocked in `accept`, needs a connection to itself to wake up.
- T1 and T2 touch the same function: one worker, one commit each.

## Checks

Test first: each test fails on the old code for the reason above, then passes. Then `cargo fmt --check`,
`cargo clippy --all-targets --no-deps -- -D warnings`, `RUST_TEST_THREADS=4 cargo test --no-fail-fast` and
`node --test web/map/galaxy.test.mjs`. Tests of the server use temporary folders and free ports.

## Log

- **L1** (2026-12-21, request): "Si, quiero el plan de la segunda tanda por favor".
- **L2** (2026-12-21, approval): "Si, apruebo mandale nomas". D1 and D2 as proposed.
- **L3** (2026-12-21, T5 done): `9c2e05c`. The dry run gives the same arguments and prompt as a real `--init` launch, and writes nothing. Central
  tried the real command, also with `--here`.
- **L4** (2026-12-21, T1 to T4 done): `ff7a82b` (the port is free before waiting for the threads), `fd75fb6` (`poll`, and a 503 that never waits),
  `d6b1f41` (`parent_run` first, and the Central of the leader), `7b2abef` (`ctime`), `23ed2d7` (files instead of reader threads; D1 was met, with 13 lines less).
  Wakeups in 10 s with one window: 409 before, 21 after. Each fix has a test that failed first.
  - Independent verifier: the code passed all its criteria, with 499 launches around the end of the idle time and no failure. One sentence of `docs/map.md` was false
    and one limit too narrow; Central corrected both.
  - Left as they are, small: a click needs to write in the data folder; with all 32 connections taken, `map` says that the port is in use (as before).
- **L5** (2026-12-21, T6 and T7): `actions/checkout` and `actions/setup-node` on v7, to be proven by the push. Checks on `main`: `fmt`, `clippy`, 291 Rust tests
  and 17 map tests pass. Same answers as the installed binary on real data, and a map with real data looked right. Installed.
