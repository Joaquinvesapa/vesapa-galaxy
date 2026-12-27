# Development

How to build the program, check a change, and write tests that do not touch your real data. The rules to contribute are in
[CONTRIBUTING.md](../CONTRIBUTING.md), and what each file does is in [modules.md](modules.md).

- [Setup](#setup)
- [Checks](#checks)
- [How the tests work](#how-the-tests-work)
- [Working on the map](#working-on-the-map)
- [Trying a new binary](#trying-a-new-binary)
- [Conventions](#conventions)
- [How work is tracked](#how-work-is-tracked)

## Setup

You need:

- **Linux.** The program reads `/proc` and uses Unix permissions and signals.
- **Rust 1.89 or newer**, with `rustfmt` and `clippy`. The code uses edition 2024 and the file locks of the standard library.
- **Git**, because the tests create real repositories.
- **Node**, for the tests of the map and for the stand-in of `hc` in `tests/guards.rs`.
- **Chromium**, only for the checks of the map in a browser.
- **pnpm**, only to change the 3D view of the map. Building the program does not need it.

You do not need `hc`, `agy`, `claude` or `herdr-app` to run the tests.

```sh
git clone <address of the repository>
cd vesapa-galaxy
cargo build
cargo install --path . --locked     # puts it in ~/.cargo/bin
```

## Checks

A change has to pass all of these (CI in `.github/workflows/ci.yml` runs them on stable, and builds and tests on Rust 1.89):

```sh
cargo fmt --check
cargo clippy --all-targets --no-deps -- -D warnings
cargo test --no-fail-fast
node --test web/map/galaxy.test.mjs
node --test web/map3d/test/*.test.mjs
```

If it changes how the map looks or moves, also this one, which takes one or two minutes:

```sh
node web/map/check.mjs
```

If it changes the 3D view, or what `galaxy.js` gives it, also the ones in [The 3D view](#the-3d-view).

To make the tests gentler on the computer, limit how many run at once: `RUST_TEST_THREADS=4 cargo test --no-fail-fast`.

## How the tests work

Most tests run the real program from outside, as a user would, with invented folders and programs.

| File | What it covers |
|---|---|
| `tests/cli_smoke.rs` | Help, version and options |
| `tests/accounts.rs` | Isolated accounts, links, quota |
| `tests/brain_central.rs` | The brain, `config.toml`, starting Central |
| `tests/spawn.rs` | Starting runs, prompts, permissions, undoing |
| `tests/lifecycle.rs` | `ls`, `status`, `read`, `send` and `close` |
| `tests/overlap.rs` | `overlap`, in real repositories |
| `tests/guards.rs` | Every way of losing work that was found, one test for each |
| `tests/map.rs` | The server of the map, with real connections |
| `web/map/galaxy.test.mjs` | The page: texts, errands, routes and layout |
| `web/map3d/test/` | The 3D view, without a browser: where each thing goes, where the camera goes, the ways of the ships, and texts |

The modules also have small tests of their own, for pure functions.

**They never touch your data.** Each test creates a temporary folder and passes `--config-dir`, `--data-dir`, a false `HOME` and false programs. It also removes the variables of the environment that could leak in.

**Stand-ins.** `hc`, `agy`, `claude` and `herdr-app` are replaced by small scripts. The one for `hc` in `tests/guards.rs` is the most complete: it keeps its terminals in files, answers like the real one and can be told to take long, hang or give a raw answer.

Some lessons about them:

- **Copy the oddities of the real program.** The real `hc` writes a missing name as `null` in `get` and leaves it out in `ls`. A stand-in that is too tidy hides bugs.
- **Write the script from another process**, or protect it with a lock, as `tests/spawn.rs` and `tests/map.rs` do. If one test is writing a script while another starts a program, Linux may answer "text file busy".
- **Nothing may stay alive.** `tests/guards.rs` starts each command in its own process group and ends the whole group when the test is over, even if it fails. A forgotten script in an endless loop can keep a processor busy for hours.
- **Retry only for the error you expect.** Otherwise a missing folder becomes an endless loop.

**The advice is tested too.** When `close` refuses, it prints commands. The tests take those commands from the message, run them, and check that closing works afterwards and that nothing was lost.

**Two commands at once.** The races, such as closing a leader while it starts a worker, are tested by making the stand-in slow at the right moment.

When you fix a bug, write first the test that shows it.

## Working on the map

Open `web/map/index.html` from disk. It shows invented data, and the buttons at the bottom start, add, finish and close workers through the same code as the real data.

Any other case can be asked for in the address:

```text
web/map/index.html?proyectos=8&workers=5&lider=1
```

| Parameter | Meaning |
|---|---|
| `proyectos` | Number of projects. It turns on the others |
| `workers` | Number of workers |
| `reparto` | `uno`, all in the first project, or `todos`, dealt among all |
| `lider=1` | The first worker is a leader |
| `verificador=1` | One of them is a verifier |
| `alerta=1` | Some need you |
| `pasos=1` | Some report steps |
| `central=0` | Central is not open |
| `estados` | The state of each one, like `working,review,needs` |
| `orden` | Text of the last order |
| `vista` | Forces `wide`, `tall` or `small` |

**The layout check.** `node web/map/check.mjs` opens the page in Chromium, without a window, in 8 sizes with 149 cases each: 1192 in total. In each one it advances the movement and looks for texts or bodies that overlap, and for errors. A text filters the cases, `-v` shows them all, and
`--lists` says which ones ended as a list.

```sh
node web/map/check.mjs "workers=5&reparto=todos" -v
```

It needs a Node with `WebSocket` included. With Node 20, add `--experimental-websocket`.

### The 3D view

Its source is in `web/map3d/` (TypeScript, React and three.js), and what the page loads is `web/map/3d/galaxy3d.js`, one plain script compiled from it. **That file is committed**, so `cargo install` needs no Node: after a change, compile it and commit both.

```sh
pnpm --dir web/map3d install --frozen-lockfile   # once
pnpm --dir web/map3d typecheck
pnpm --dir web/map3d build         # writes web/map/3d/galaxy3d.js
pnpm --dir web/map3d check:built   # writes nothing: fails if that file is not what the source gives
```

What decides where things go is in `src/place.ts`, `src/journey.ts` and `src/fleet.ts`, without three.js, and is tested with Node 22.18 or newer: `node --test web/map3d/test/*.test.mjs`.

`node web/map/check3d.mjs` tries it in Chromium, on the real graphics card, in about six minutes: the demo, and the live page with invented states. It covers the button, the trips, the ships, what is drawn while nobody sees it, the pace, and that nothing is left in the graphics card. A text filters the tests, and `--shots=<folder>` takes pictures instead:

```sh
node web/map/check3d.mjs "belt"
node web/map/check3d.mjs --shots=/tmp/map-3d
```

It measures frames per second, so run it alone. With `?debug` in the address of the demo, the page leaves the camera and the scene in `window.galaxia`.

### The real page

The files are inside the binary, so build again to see a change with real data. Opening the map with the new binary replaces the server of the old one.

Automatic captures of the live page need a fixed wait. The page keeps a connection open, so a tool that waits for the network to be quiet never ends.

## Trying a new binary

The tests use stand-ins, so a new version should also meet the real `hc` before you install it. Start with commands that only read:

```sh
cargo build
./target/debug/vesapa-galaxy ls
./target/debug/vesapa-galaxy ls --all
./target/debug/vesapa-galaxy status login-flow
./target/debug/vesapa-galaxy map --json
```

Run them from the terminal of Central and also from a normal one, because the program looks at who is calling. This matters: a difference between the stand-in and the real `hc` once passed every test, and would have locked Central out of its own runs.

Then try the whole life of a run in a repository that you can lose, with its own folders:

```sh
./target/debug/vesapa-galaxy --config-dir /tmp/try/brain --data-dir /tmp/try/state \
  spawn --name flaky-test --repo /tmp/try/night-bus --task "Say hello in report.md"
```

Those folders separate the notes and the runs, but the terminals are in your real `hc`, so they also appear in your real `ls` and map. Close what you open, with the same two options.

## Conventions

**Code**

- The minimum that solves the problem. Follow the style of the code around it. A new dependency needs a good reason.
- `anyhow` with context. An error that a person will read says which path or command failed, and, if possible, what to do.
- Check everything before the first change, and undo what was done if something fails halfway.
- Private folders with `0700` and files with `0600`. Symbolic links are refused, not followed.
- Never copy credentials, and never print them.
- Every wait on another program has a limit, or a written reason not to have one.
- If a question cannot be answered, the dangerous action does not happen.
- The names of the tests start with `test_`.
- Comments say why, not what.

**Map**

- What can be worked out without the page goes to `layout.js` or `motion.js`, with tests.
- All outside texts are escaped in one place, `adaptLiveState`.
- A state is never only a color.

**Git**

- Commits in English, in the conventional style: `fix(close): say which worktree is locked`.
- One idea for each commit. The documents change together with what they describe.

**Documents**

- The code is right. If a document says something else, fix the document.
- Invented names in the examples: projects `atlas-api`, `paper-trail` and `night-bus`; workers `login-flow`, `csv-import` and `flaky-test`.
- No personal data: names of other projects, accounts, machines or home folders.

## How work is tracked

The folder `odd/tasks/` has one file for each big piece of work. It is written before starting, and kept afterwards as a record:

- what is wanted, and what was decided, with who decided it;
- the tasks, as a list that is checked off;
- the evidence: commits, checks that were run, what a verifier found.

| File | What it follows |
|---|---|
| [odd/tasks/v2-no-daemon-orchestrator.md](../odd/tasks/v2-no-daemon-orchestrator.md) | The change from version 1 to version 2 |
| [odd/tasks/galaxy-map.md](../odd/tasks/galaxy-map.md) | The map, safe leaders, steps and verifiers |
| [odd/tasks/review-issues-3-11.md](../odd/tasks/review-issues-3-11.md) | The fixes for issues 3 to 11, from an outside review |
| [odd/tasks/noted-bugs-1.md](../odd/tasks/noted-bugs-1.md) | Wrong reports, foreign worktrees and empty review ranges |
| [odd/tasks/noted-bugs-2.md](../odd/tasks/noted-bugs-2.md) | The map server, a dry run that writes, and the rest of issue 10 |

They are a record of their moment, so some details have changed since then. For how things are today, read the code and these documents.

`AGENTS.md` has the short version for agents that work in this repository: what it is, the commands and the conventions.
