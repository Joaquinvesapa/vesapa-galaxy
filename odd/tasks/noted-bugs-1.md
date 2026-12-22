# Noted bugs, first batch: wrong reports, foreign worktrees, empty ranges

Status: **done** (2026-12-21), merged, installed and pushed (CI green). Approved with D1 and D2 as proposed.

## Goal

Fix the four most important bugs that were only written down in the brain, without a GitHub issue. The second batch (the map,
`central --init --dry-run` and what is left of issue 10) gets its own file later.

## Specs

- **S1**: `read`, `ls`, `status` and the map never show the report of an earlier run as the report of the current one.
- **S2**: closing a run never removes a worktree that belongs to another open run, with or without `--force`.
- **S3**: a verifier always gets the commits to review, also after the merge, or a clear text saying that they are not known.
- **S4**: a new installation gets instructions that match the commands of today.

## What was checked before planning

Reproduced on `a65f991` with real git repositories and the stub `hc` of `tests/guards.rs`, not with the real `hc`:

- **B1**: close `kid`, delete its branch, spawn `kid` again: `read` prints the old report and `ls` says REPORT yes. Known and
  written in `docs/run-lifecycle.md` as something to avoid with a new name.
- **B2**: a terminal named `ghost`, with `galaxy=1`, no `meta.json`, and started in the worktree of the live run `victim`:
  `close ghost` removes that worktree, also when the worker that made the terminal is the caller. Commits stay on the branch.
  Files ignored by git are lost, and with `--force` uncommitted work too. Without `--force`, uncommitted work makes it refuse.
- **B3**: `--reviews kid` gives `base..tip` before the merge and `tip..tip` after it. Also written in `docs/run-lifecycle.md`.
- **B4**: the `ORCHESTRATOR.md` that `brain init` writes names `--base-ref` once and `--reviews` never.

## Tasks

Two workers at once. `src/` files do not overlap; tests go to different files.

Worker `spawn-records`:
- [x] **T1** (S1): when `spawn` reuses the folder of a closed run, move the old `report.md` to `report.previous.md`, replacing an
  older one, before the terminal starts. If the spawn fails, the rollback puts it back. A link is moved, never followed.
- [x] **T2** (S3): record the start commit in `meta.json` as an optional `base_commit`. If the computed range is empty, use the
  recorded one. Old metadata without it, or a branch without commits, gets a sentence that says so instead of `A..A`. The range
  before a merge does not change.
- [x] **T3** (S4): in `DEFAULT_ORCHESTRATOR_MD`, verify with `--reviews <slug>`, and bring the general rules of the owner's copy
  ("write the task from the symptom", when to verify, run the real commands before merging), without personal facts.
- Files: `src/spawn.rs`, `src/brain.rs`, `tests/spawn.rs`, `tests/brain_central.rs`, `docs/run-lifecycle.md`, `docs/cli.md`.
- Done when: after a respawn, `read` shows the screen and `ls` says REPORT no; a verifier spawned after a merge has
  `<start>..<tip>` in `prompt.md`; `brain init` in an empty folder writes `--reviews`.

Worker `close-owner`, then a verifier with `--reviews close-owner`, before merging:
- [x] **T4** (S2): `close` refuses to remove a worktree that the `meta.json` of another open run records. For a run without
  `meta.json`, it also refuses if a live `galaxy` terminal of another run was started in it. Both are checked again after the
  kill, and `--force` skips neither. The message names the other run and offers `--keep-worktree`.
- Files: `src/lifecycle.rs`, `src/guard.rs` if needed, `tests/guards.rs`, `docs/safety.md`.
- Done when: `close ghost` refuses for the user, for the worker and with `--force`, and `victim` keeps its worktree;
  `close ghost --keep-worktree` ends only `ghost`; and `close victim` still works while `ghost` is alive. The last one is why
  the terminal check is only for runs without `meta.json`: otherwise a forged terminal could block the real owner.

### Close
- [x] **T5**: merge one branch at a time, run all checks on `main`, try the new binary read-only against the real `hc`, install,
  and remove the fixed items from the brain. Pushing needs the user's word.

## Decisions for the user

- **D1** (T1): keep the old report as `report.previous.md`, or delete it. Proposed: keep one.
- **D2** (T3): bring the general rules too, or only change `--base-ref` to `--reviews`. Proposed: bring them.

## Risks

- T4 can refuse a legitimate `close`. The existing tests for runs without `meta.json` must pass unchanged, and closed runs that
  recorded the same path must not count.
- T4 is a guard against mistakes. A hostile agent can still call `git worktree remove` itself, as `docs/safety.md` says.
- T2 adds a field to `meta.json`: older files must still load.

## Checks

Test first: each test fails on the old code for the reason above, then passes. Then `cargo fmt --check`,
`cargo clippy --all-targets --no-deps -- -D warnings`, `RUST_TEST_THREADS=4 cargo test --no-fail-fast` and
`node --test web/map/galaxy.test.mjs`.

## Log

- **L1** (2026-12-21, request): reproduce the noted bugs, give a verdict on each and order them; then plan the first four.
- **L2** (2026-12-21, approval): "Si, dale nomas avisame cuando termines". D1 and D2 as proposed.
- **L3** (2026-12-21, T1 to T3 done): `c20a4a7` (old report moved to `report.previous.md`, put back by the rollback), `9d708b1`
  (`base_commit` in `meta.json`, the range survives a merge), `ca428b9` (built-in instructions). Each test failed first. Central ran its
  own reproductions again: all three symptoms are gone.
- **L4** (2026-12-21, T4 done, three rounds): `95374df`, then an independent verifier, also with an isolated real `hc`.
  - Round 1: the bug was fixed, but the real owner of a reused `--worktree-dir` was refused because of an old open record. Fixed in
    `e8b4523` and `553d15c`: an old record does not count if the branch and the dates say so.
  - Round 2: equal dates still let the old run win, one message did not say to save work first, and another told `ghost` how to take the
    worktree. Fixed in `50708f3`, which only refuses more. Reviewed by Central with the verifier's attack tests, without a third verification.
  - Left as known limits in `docs/safety.md`: moved or nested worktrees, an owner with damaged metadata, and a clock set back.
- **L5** (2026-12-21, T5): checks on `main`: `fmt`, `clippy`, 275 Rust tests and 17 map tests pass. The new binary answered the same as the
  installed one on real data, read-only. Installed, and it closed the three runs of this work.
