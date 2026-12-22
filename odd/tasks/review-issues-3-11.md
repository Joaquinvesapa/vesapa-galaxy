# Fixes for the outside review (issues #3 to #11)

Status: **done** (2026-12-21). Approved with the proposals of D1 to D5, and `test/native-stub-hc` left for later. Issue 10 was closed later, with [noted-bugs-2.md](noted-bugs-2.md).

## Goal

Close the nine issues that `gonzalonicolasr` opened on 2026-12-18 after reading the code. Order by what is most likely to
happen first, then by what can lose work. Each fix comes with a test that fails without it.

## Specs

- **S1 (#5)**: any text can be sent to a worker, also when it starts with `-`.
- **S2 (#11)**: the repository builds on a normal Linux machine, every check runs by itself on GitHub, and agents that follow
  `AGENTS.md` run the map tests too.
- **S3 (#3)**: `close` never loses a commit or a change made while it runs, and never closes a run that the caller may not touch.
- **S4 (#4)**: a failed `spawn` leaves nothing of its own behind (terminal, worktree, branch) and touches nothing of others.
- **S5 (#8)**: what `docs/safety.md` promises about who may touch what is true at the edges too.
- **S6 (#9)**: opening the map always ends in a live page, or in a message that says what to do.
- **S7 (#10)**: the cost of a map refresh does not grow with the number of closed runs.
- **S8 (#6)**: no command waits forever for another program while it holds a lock.
- **S9 (#7)**: `--account auto` never picks an account that is known to be empty or broken.

## What was checked before planning

Read in the code at `d00138b`: the order of steps in `close`, the global `prune`, `launched` being set too late, `send`
without `--`, `agy usage` and `exec` without a limit, the account score, the caller without `galaxy=1`, the missing
`refs/worktree`, the fixed cookie name, the idle clock, the reports read on every refresh, and the missing CI and
`rust-version`.

Reproduced (2026-12-21): `-Wl,--threads=4` fails to link with GNU ld (`-fuse-ld=bfd`). It works on the owner's machine only
because a personal `~/.cargo/config.toml` forces `lld`.

The rest is not reproduced yet. Each task starts by reproducing its problem; if it does not happen, say so in the log and
in the issue instead of changing code.

## Before starting

- [x] **P1**: commit the pending change of `central` (it falls back to the current terminal without a `herdr-app` window).
  Workers start from the last commit, and T3 and T8 touch the same file.
- [x] **P2**: decide about the branch `test/native-stub-hc`, which rewrites the `hc` stub of `tests/guards.rs` and has
  uncommitted work. Phases 1 and 2 change that stub: merge it first, or leave it for later and accept the conflict. Decided: later.

## Tasks

### Phase 1: what happens every day (#5, #11)
Two workers at once, with no files in common. No verifier: small changes that Central can judge from the diff.

Worker `send-dash` (`agy`):
- [x] **T1** (S1, #5): `hc send [--force] -- <target> <text>`, and the same `--` in `get`, `read`, `keys`, `kill` and `rm`.
  Stubs must accept it. Check each form against the real `hc` with a terminal that does not exist.
- Files: `src/hc.rs`, the `hc` stubs in `tests/`.
- Done when: `vesapa-galaxy send` delivers `- a list`, `-x` and `--force` as text, in a test and against the real `hc`.

Worker `repo-tooling` (`agy`):
- [x] **T2** (S2, #11): remove `jobs` and the `--threads` link option from `.cargo/config.toml` (they belong in the owner's own
  configuration); keep `RUST_TEST_THREADS = "4"` there only if the user says so. Add `rust-version` to `Cargo.toml`: the
  floor is 1.89 (`File::lock`); there is no `rustup` here, so CI confirms it. Add `.github/workflows/ci.yml` with `fmt`,
  `clippy`, `cargo test` and `node --test web/map/galaxy.test.mjs`, on stable and on that minimum. Add the map tests to
  `AGENTS.md`.
- [x] **T3** (S2, #11): check `[central].effort` when the configuration is read (`low`, `medium`, `high`, `xhigh`, `max`),
  and document that `effort = ""` turns it off.
- Files: `.cargo/config.toml`, `Cargo.toml`, `.github/`, `AGENTS.md`, `CONTRIBUTING.md`, `src/brain.rs`, `src/central.rs`,
  `tests/brain_central.rs`, `docs/cli.md`.
- Done when: the build links with `-C link-arg=-fuse-ld=bfd`, and a wrong `effort` fails before opening a tab. The workflow
  can only be seen running after a push, which needs the user's word.

### Phase 2: rare, but it loses work (#3, #4, #8)
After merging phase 1. One worker at a time, because all of them touch `close`, `spawn` and `tests/guards.rs`.

Worker `safe-close` (`claude`), then a verifier with `--reviews safe-close`:
- [x] **T4** (S3, #3): after the terminal is gone, take the worktrees lock, read the git state again and repeat the same
  checks as before. If something changed, stop before deleting and without `closed_at`; a second `close` must be able to go on.
  Repeat `check_access` once the run's lock is taken, and keep the first one, which refuses without waiting.
- [x] **T5** (S4, #4): the rollback takes the worktrees lock and uses `worktree::remove`, never `git worktree prune`. If
  `run_bg` fails, look for the terminal by its `slug` and `galaxy` labels and kill it before removing the folder. If it
  cannot be killed, keep the folder and say so.
- Files: `src/lifecycle.rs`, `src/spawn.rs`, `tests/{guards,lifecycle,spawn}.rs`.
- Done when: a stub that commits between the check and the kill loses nothing; another worktree whose folder is missing
  survives a failed `spawn`; an unreadable answer of `hc run` leaves no terminal alive.

Worker `guard-edges` (`claude`), after merging `safe-close`, then a verifier with `--reviews guard-edges`:
- [x] **T6** (S5, #8): a terminal opened by a run counts as that run; without `meta.json`, `close` only deletes a branch
  `orq/<slug>` and a worktree under `<repo>/.orq/<slug>`, and `spawn` adds the `worktree` label; `refs/worktree/*` counts
  as commits to save; lock and learnings files are opened without following links, with no new dependency.
- Check that Central and a plain terminal of the user keep full access, with the new binary in read-only commands against
  the real `hc`, before installing it.
- Files: `src/guard.rs`, `src/lifecycle.rs`, `src/spawn.rs`, `src/worktree.rs`, `tests/guards.rs`, `docs/safety.md`.

### Phase 3: the map (#9, #10)
Worker `map-life` (`claude`). It shares no files with phase 2, so it may run alongside it (see D4).

- [x] **T7** (S6, S7, #9, #10): the reuse check and the token exchange restart the idle clock; the stream notices at once that
  the window is gone; the cookie name carries the port; the page says to run `vesapa-galaxy map` again when the stream is
  dead; `herdr-app do` runs in its own process group with a limit, and the page's request has one too. Then skip runs
  closed more than 48 hours ago before touching their report, stop reading a report at the first character that is not blank,
  keep results by date and size (reports and Central's transcript), and make the 250 ms wait a real debounce.
- Files: `src/map/`, `web/map/`, `tests/map.rs`, `docs/map.md`.
- Done when: closing the map and reopening it at 28 s ends live; a new build replaces the server and the old window says what
  to do; a refresh with 500 invented runs costs about the same as with 30, measured before and after.

### Phase 4: only with several `agy` accounts (#6, #7)
Worker `call-limits` (`agy`), after merging phase 2:
- [x] **T8** (S8, #6): a limit for `agy usage` (about 30 s), for every call to `hc`, and for `herdr-app do tab.new`. When `hc run`
  reaches its limit the terminal may exist: it must go through the cleanup of T5.
- [x] **T9** (S9, #7): score each account by the lower of its two quotas, skip the empty ones, and fall back to `default` only if
  its own report is healthy; otherwise stop with an error.
- Files: `src/hc.rs`, `src/accounts.rs`, `src/central.rs`, `src/spawn.rs`, `tests/{accounts,brain_central,spawn}.rs`.

### Close
- [x] **T10**: correct the status line of `odd/tasks/galaxy-map.md`, add this file to the table in `docs/development.md`, install,
  and answer and close each issue with its commit, with the user's word.

## Decisions for the user

- **D1** (#9): the link of the map carries its key, which other users of the same computer could read. A one-time code closes
  that. Proposed: leave it out for now and answer it in the issue.
- **D2** (#10): keeping the state from the long `hc events` stream is the complete solution, but a bigger change. Proposed: do the
  cheap ones, measure, and decide with the numbers.
- **D3** (#11): a first tag or release, so that a bug report can name a version. Proposed: after phase 4.
- **D4**: run phase 3 alongside phase 2 (faster, two workers on the machine at once) or after it. Proposed: alongside.
- **D5** (#11): keep `RUST_TEST_THREADS = "4"` in the repository, which affects everyone, or move it to the owner's own
  configuration with the rest. Proposed: move it.

## Checks in every phase

**Test first** (user decision, 2026-12-21). For each fix: write the test, run it and see it fail for the reason the issue
gives, then fix, then see it pass. The report shows the failing line and the passing one. Besides the tests, try each fix
for real wherever it is safe: the real `hc` with terminals that do not exist, the real map in a browser, a real build.

`cargo fmt --check`, `cargo clippy --all-targets --no-deps -- -D warnings`, `RUST_TEST_THREADS=4 cargo test --no-fail-fast` and
`node --test web/map/galaxy.test.mjs`. Two workers at once share the machine: low priority and few threads.
Central reads the diff and the reports, and merges one branch at a time. Pushing needs the user's word.

## Log

- **L1** (2026-12-18, request): "Si, vamos a hacer un plan para lo 9".
- **L2** (2026-12-21, request): "quiero que armemos un plan de implementación en este orden de prioridad que me decis primero
  antes de mandar a implementar TODO". The order: what happens every day (#5, #11), rare but it loses work (#3, #4, #8), the
  map (#9, #10), and only with several accounts (#6, #7).
- **L3** (2026-12-21, approval): "Bien me sirve asi. recordemos de hacer TDD para lo que vayamos a implementar y tratemos de
  probar lo que podamos". D1 to D5 as proposed; `test/native-stub-hc` stays for later.
- **L4** (2026-12-21, phase 1 done):
  - **T1 (`41f3c17`, `b325423`)**: `--` before the positional arguments of every `hc` call, and `allow_hyphen_values` on the
    message of `vesapa-galaxy send`. Central's review found that the first commit fixed only the call to `hc`: `vesapa-galaxy
    send <slug> "- a list"` still failed in our own argument parsing, because the test used `--`. Real tries: every new `hc`
    form against a terminal that does not exist answers "not found" instead of a usage error; a two-line list sent to a live
    worker without `--` arrived as text.
  - **T2 (`811d015`, `fe7c27e`)**: `.cargo/config.toml` removed (the build now links with GNU ld, red before and green after),
    `rust-version = "1.89"`, `.github/workflows/ci.yml` on stable and 1.89, map tests in `AGENTS.md`. The workflow and the
    minimum version are only proven after a push. The owner's options went to their own Cargo configuration (D5).
  - **T3 (`ade8daf`)**: a wrong `effort`, in `config.toml` or on the command line, fails before launching anything; `effort = ""`
    is documented.
  - Checks on `main` after both merges: `fmt`, `clippy`, 208 Rust tests and 15 map tests pass.
- **L5** (2026-12-21, T4 and T5 done):
  - Commits `d7afcae` (caller checked again under the run's lock), `7c23950` (second look after the terminal stops),
    `7be38bc` (rollback forgets only its own worktree, under `.worktrees.lock`), `8820b26` (a terminal started before a
    failed answer is ended). Each new test failed on the old code first.
  - Real tries with the real `hc`: an agent that commits while it is killed makes `close` refuse, and the commit is saved
    and closed by a second `close`; an unreadable answer of `hc run` leaves no agent alive.
  - Independent verifier (`--reviews safe-close`): 7 of 8 criteria passed. Found: a run without `meta.json` refused by the
    second look could never be closed again (its terminal was its only trace); the refusal claimed that nothing was removed;
    the rollback went on without `.worktrees.lock` if it could not take it. Fixed in `ce8a412`, `1863f0b` and `05d9867`,
    test first; the commands in the new message were run as written against the real `hc`.
  - Accepted by design: `close --force` still discards a commit made during the kill, as it did before.
  - Checks on `main` after the merge: `fmt`, `clippy`, 214 Rust tests and 15 map tests pass. Installed.
- **L6** (2026-12-21, T7 done): nine commits, `ab4127b` to `6d88d5e`, each fix with a test that failed first.
  - #9: the token exchange (also the reuse check) restarts the idle clock; a watcher on each stream notices at once that the
    window closed (the server now ends 30 s after the last window, measured 48.6 s before); the cookie name carries the port,
    and the page asks to run `vesapa-galaxy map` again when the stream is refused for good; `/open` runs in its own process
    group, killed whole on timeout, and the page gives up after 20 s. D1 left out.
  - #10: closed runs never have their report read, a report is read up to its first character, unchanged files are kept by
    date, size and inode (`src/map/memo.rs`), and a burst of `hc` lines gives one refresh (quiet for 250 ms, at most 2 s).
    Median refresh, stub `hc`: 1.3 ms with 30 runs and 4.5 ms with 500 before; 0.9 ms and 1.9 ms after, reading nothing.
    D2 not needed: the rest is starting `hc events` and one `stat` per run.
  - Real tries in headless Chromium with temporary folders and other ports: reopening at 28 s ends live, and a new build
    replacing the server shows the new message instead of a dead page.
  - Central reviewed the process-group kill and the stream watcher, and added `memo.rs` to `docs/modules.md`. Checks on `main`:
    `fmt`, `clippy`, 224 Rust tests, 17 map tests, and the layout sweep for `workers=5&reparto=todos`. Installed.
  - Not done, from the issue's minor notes: the accept loop still polls every 25 ms.
- **L7** (2026-12-21, T6 done): `8eff19d` (`refs/worktree` counts as unsaved), `711fe5a` (no link followed between check and
  open, without `libc`: `create_new`, then device and inode compared), `6a3b13a` (a terminal started by a run is that run),
  `3bd2e3b` (without `meta.json`, only the run's own branch and worktree). Each test failed on the old code first.
  - Verifier, round 1: failed B1. Without `meta.json` the repository came from the `worktree` label itself, so a relabeled
    worktree could name another repository's `.orq/<slug>`. Also: a link to a FIFO hung `close`, old `--worktree-dir` runs
    could not be closed, and reused parent addresses were trusted.
  - Round 2 (`7e1f890`, `9b4008e`, `a280b9e`, `435b52d`): worktree and repository come only from the `cwd` that `hc` keeps
    (a worker cannot change it; checked against the real `hc`), the label only warns; `learnings.md` opened read and write;
    a parent created after its child counts as unknown. Verifier, round 2: pass; nothing refused before the range is
    accepted now (old test suite and an attack matrix on three versions).
  - Round 3 (`425cff9`): a read-only `learnings.md` is read again instead of blocking `close`, a regression of round 2.
  - Out of scope, kept as an open item: a terminal that a worker forges with the labels of another run can make `close`
    remove a third run's clean worktree. Same before this work (the "hostile agent" class in `docs/safety.md`).
  - Checks on `main`: `fmt`, `clippy`, 236 Rust tests, 17 map tests. The new binary was tried read-only from Central before
    installing (full access kept), and closed both runs.
- **L8** (2026-12-21, T8 and T9 done): `c4755ee` (`agy usage` limited to 30 s; a hung account is its own error), `7667fd7`
  (every `hc` call has a written limit: 10 s for queries, 15 s for `run --bg`, 300 s for `send`, which may wait on purpose
  for a person's draft; a `run --bg` that times out goes through the cleanup of T5), `69f4cc7` (`herdr-app do tab.new` 10 s),
  `f3e36ed` (automatic account by the lower quota, empty accounts skipped, `default` only if healthy). Each test failed first;
  real tries with hanging stubs and, read-only, the real `agy`.
  - Central's review: on the real `agy` the branch recommended an isolated Free account, which reports only a weekly bucket,
    over `default`. Fixed in `bb2feb5`: accounts with both buckets rank first; the real try recommends `default` again.
  - Checks on `main`: `fmt`, `clippy`, 250 Rust tests, 17 map tests. Installed.
- **L9** (2026-12-21, close, local part of T10): status line of `odd/tasks/galaxy-map.md` corrected, this file added to the
  table in `docs/development.md`. Left: push, then answer and close issues 3 to 11 with their commits, with the user's word.
- **L10** (2026-12-21, close): pushed `main` (`d00138b..c0da203`) with the user's word. The first CI run passed on stable and on
  Rust 1.89, which confirms `rust-version`. Each issue got an answer with its commits; 3 to 9 and 11 are closed. Issue 10 stays
  open for its minor points: the accept loop still wakes every 25 ms, and the 503 of the connection cap is written on the
  accept thread.
- **L11** (2026-12-21, late verification of T7): a verifier, spawned after the merge with the range written by hand, passed all
  ten criteria (reuse at 0.9 of the idle time, exit 30.04 s after the last window against 47.03 s before, two servers, `/open`
  with leftover processes, security unchanged, no thread or fd left, no stale cache, debounce, measurements, checks).
  Three minor problems, kept as an open item: the cache stamp has no `ctime`, so a same-length rewrite that restores the old
  mtime stays stale; `/open` reader threads live as long as a process that `herdr-app` left behind; and, already there before,
  `map` right after the idle time can fail with "port already in use" while the old server joins its refresher.
