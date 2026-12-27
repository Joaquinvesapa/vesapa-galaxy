---
name: testing
description: How to write and run tests in this repository without wasting time, CPU or disk. Use it before you write, change or run a test, when you work test first (TDD), when you fix a bug, when a test is slow or fails now and then, and when build folders take too much disk.
---

# Testing vesapa-galaxy

Compiling after a change takes about a second. What costs is running: the tests start real programs, servers and
Git repositories. So run few tests many times, and all of them once.

## The loop

1. **Reproduce.** For a bug, run the command that fails, as the user runs it. The test comes from that symptom, not from the
   fix you have in mind.
2. **Red.** Write one test and run only that one. It has to fail, and for the reason you expect: read the message. A test that
   passes before the change proves nothing.
3. **Green.** The smallest change that makes it pass. Run the same test.
4. **Around it.** Run the file of the test, or the module, when the change is complete.
5. **Next behavior**, back to 2.
6. **All, once.** When everything is committed, run the whole list below. Run it again only if you change code after that. Whoever
   merges runs it once on the merged tree.

| When | Command |
|---|---|
| One test | `cargo test --locked --test spawn test_name` |
| A unit test, or a module | `cargo test --locked --lib map::` |
| One file | `cargo test --locked --test lifecycle` |
| The page, without a browser | `node --test --test-name-pattern "<text>" web/map/galaxy.test.mjs` |
| The layout, some cases | `node web/map/check.mjs "workers=5&reparto=todos"` |

At the end, once:

```sh
set -o pipefail
cargo fmt --check
cargo clippy --all-targets --no-deps -- -D warnings
cargo test --locked --no-fail-fast
node --test web/map/galaxy.test.mjs
```

`node web/map/check.mjs` whole takes minutes. Run it once, and only if the change can move or resize something on the map.

Do not pipe a check into `tail` or `grep` before a commit without `pipefail`: the commit goes on when the check failed. Write the
output to a file and read what you need from it, instead of running it again to see another part.

## Writing a test that is cheap

- **As low as it can be.** A pure function gets a unit test. Start the binary only for what the binary does: arguments, files,
  processes, exit codes. Start the server only for what goes through HTTP.
- **Wait for the event, not for a time.** Poll with a limit, like `wait_until` in `tests/map.rs`. A fixed sleep is either too short
  on a slow computer or wasted on a fast one.
- **To prove that something does not happen** a fixed window is right. Make it as short as still proves it, write down why it is
  that long, and do not shorten one that you find without knowing that.
- **Limits of the product:** do not wait them out. The settings that end in `_MS` (`docs/cli.md`, "Environment variables") make
  them shorter. Do not add an option to the product only for a test.
- **Stand-ins for other programs** (`hc`, `claude`, `agy`): never a `node` or Python script if the product calls it many times.
  Starting an interpreter costs about 25 ms, and 2000 starts were 16 of the 22 seconds of `guards.rs`. Use a small shell script
  or the test binary itself, as `stub_hc` in `tests/guards.rs`.
- **A stand-in answers like the real program**, empty fields and errors included. Compare it with real output before you trust it: a
  serious bug once passed all the tests because the stand-in was kinder than `hc`.
- **One test, one behavior**, with a name that says it (`test_` first). Several inputs of the same rule go in one test with a list,
  not in several that repeat the same expensive start.

## What a test must not do

- **Touch what is real.** Temporary `--config-dir`, `--data-dir` and `HOME`, stand-ins for the programs, and no terminal of the user.
- **Leave something running.** Whatever it starts ends with it, also when it fails: a guard with `Drop`, such as `PidCleanupGuard`, and
  its own process group. An orphan in a loop heats the computer for hours.
- **Share.** No fixed port, no fixed path in `/tmp`, no order between tests.
- **Write an executable and start it while others do the same** without a lock such as `STUB_EXEC_LOCK` in `tests/map.rs`: it fails now
  and then with `ETXTBSY`.
- **Be weakened to pass.** Do not remove, ignore or loosen a test. If its expectation is wrong, say so and why.

A test that depends on time, processes or ports runs 10 times in a row before you call it done. If one fails now and then, find the
cause: running it again until it passes hides a real race.

## CPU

- Keep 4 test threads (`RUST_TEST_THREADS=4`). With 12, the suite was a quarter faster and the CPU went from 80 to 95 degrees.
- For something long, limit it: `CARGO_BUILD_JOBS=4 nice -n 15 cargo test ...`.
- One headless browser at a time, closed when the check ends. Five at once, each drawing without pause, took a computer to 99 degrees.
- Do not run two suites at the same time, or one while another agent runs its own, if it can wait.
- Before you make something faster, measure: `cargo test` prints the time of each file. Report the time **and** the CPU time
  (`time cargo test ...`, user + sys). More threads improve only the first.

## Disk

Each copy of the repository has its own `target/`, of about 450 MB, and it grows with each kind of build. It holds nothing that
cannot be built again.

- **Work with the `target/` of your copy.** Do not set `CARGO_TARGET_DIR` for each attempt.
- **Two versions side by side**, such as new tests on old code, need one `CARGO_TARGET_DIR` for each copy: put it in the temporary
  folder of your run, and delete it when you finish. In many systems `/tmp` is memory, not disk.
- **Do not build with `--release`** to test: it is a second set of everything. `cargo install` does it once, when it is installed.
- **Remove the worktree when its branch is merged** (`vesapa-galaxy close`, or `git worktree remove`): its `target/` goes with it. In
  a copy that stays but is not used, `cargo clean`.
- **Leave the profile as it is.** `debug = "line-tables-only"`, and `debug = 0` for the dependencies, keep the folder small and
  linking fast. A debugger needs more: use a profile of your own for that session.
- Do not add a tool (`sccache`, `cargo-nextest`) or a dependency without asking. Compiling is not the slow part here.

## Trying it for real

Tests do not replace one run of the real command. Try it once with temporary folders, and for the page look at it.

- A script of your own with a browser is for what `galaxy.test.mjs` and `check.mjs` cannot answer. It is the slowest check there is:
  decide first what it has to show, and stop when it did.
- **Check the instrument.** When it says that something fails, or that nothing happened, run the same on a case whose answer you
  know, before you blame the product.
- End what you started, by its process id, and delete its profile folder.

## In the report

The commands and their results, the time if it changed, what you did not run and why.
