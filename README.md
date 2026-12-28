# vesapa-galaxy

`vesapa-galaxy` is a command-line tool for directing several coding agents at once from a single conversation.
You talk to one long session, called Central. Central splits the work and hands each piece to another agent, which
works in its own copy of the repository, in a real terminal that you can open at any moment. When the work comes
back, it is checked, merged and cleaned up without losing anything on the way. A live map shows everything that is
happening.

![A ship leaves the central star, flies along the orbit of a planet and drops two new moons: Central has just started two workers](docs/images/map-ship.webp)

*Central is the star, each project is a planet, and each worker is a moon. Here Central starts two workers.*

## Why it exists

**Care for context.** Every time you send a message to an agent, it reads its whole conversation again. One session
that investigates, writes code, runs tests and reads logs for five tasks soon carries a lot of text that no longer
matters. Here, Central keeps the heavy knowledge: what each project has taught, loaded once and kept in the prompt
cache. Each worker receives only its task and the few rules it needs. Its logs and failed attempts stay in its own
session, and Central reads a short report.

**Work in parallel.** Several agents can work at the same time without stepping on each other, because each one has its
own branch and its own *worktree* (a second working folder of the same Git repository). Each task can go to
[Claude Code](https://claude.com/claude-code), the coding agent of Anthropic for the terminal, or to Antigravity
(`agy`), the one from Google. You can mix them in the same project.

**Do not lose work.** Agents make mistakes, and cleaning up after them is when work disappears. A run can only touch
the runs it started. A separate agent can verify what another one did. And `close` checks everything first: if
something could be lost, it refuses, touches nothing, and prints the command that solves it.

**See them and take over.** An agent here is not a hidden process. It is a terminal that stays alive in the background.
You can look at it, type in it, and leave it working again. The map shows all of them at a glance, and says first who
needs you.

[docs/why.md](docs/why.md) goes deeper into the problem, the decisions, and what each one cost.

## How it works

Two outside tools do a good part of the job:

- `hc` (herdr-core) runs programs in terminals that stay alive in the background. It can read them, type in them, send
  them messages and put labels on them.
- `herdr-app` is a desktop window that shows those terminals in tabs and panes.

`vesapa-galaxy` is the piece in the middle. It knows about tasks, branches, reports and who started whom.

```mermaid
flowchart TB
    you(["You"])
    central["Central<br/>Claude Code"]
    cli["vesapa-galaxy"]
    hc["hc<br/>terminals that stay alive"]
    w1["worker login-flow<br/>agy"]
    w2["worker csv-import<br/>Claude Code"]
    brain[("Markdown brain")]
    map["Map<br/>browser window"]

    you <--> central
    central -- reads --> brain
    central -- "spawn, read, send, close" --> cli
    cli -- "starts and stops" --> hc
    hc --- w1
    hc --- w2
    w1 -. "short message when done" .-> central
    w2 -. "short message when done" .-> central
    cli -- serves --> map
    map --> you
```

There is no process of its own running in the background and no database. The list of live agents is what `hc` says.
The rest is plain files: one folder per task, and one Markdown file for each project with what it has taught.
[docs/architecture.md](docs/architecture.md) explains the pieces.

## One task, from the order to the merge

Suppose you are in Central and ask for a login flow in the project `atlas-api`.

**1. Central writes the task and starts a worker.** It decides what the worker needs to know, and nothing else.

```sh
vesapa-galaxy spawn --name login-flow --repo ~/work/atlas-api \
  --task "Add the login flow. Acceptance: tests pass, sessions expire after one day."
```

`spawn` creates the branch `orq/login-flow`, a worktree for it, a folder for its papers, and a terminal with the agent
already working. If any of those steps fails, it undoes the previous ones.

**2. The worker works.** Your own copy of the repository is not touched. In a long task the worker reports its steps,
and the map shows them as the phase of its moon. If it needs a permission or an answer, the map says so.

**3. It finishes.** It commits on its branch, writes `report.md`, and sends one line to Central.

```sh
vesapa-galaxy read login-flow      # the report
vesapa-galaxy status login-flow    # branch, commits, uncommitted files
```

**4. Another agent verifies it.** This is optional, and worth it when the change is risky. The verifier starts from the
branch of the worker. It is told what to check, not what the worker thought, and answers `PASS` or `FAIL` with evidence. Its editing
tools cannot change the code.

```sh
vesapa-galaxy spawn --name login-flow-check --repo ~/work/atlas-api --reviews login-flow \
  --task "Verify: tests pass, sessions expire after one day."
```

**A screen first?** `vesapa-galaxy design new` and `spawn --design <id>` start a designer, which publishes 2 or 3 proposals and
changes the same file until you choose one. `spawn --builds <id>` then gives that file to the agent that writes the code, and to
its verifier. See [docs/cli.md](docs/cli.md#spawn).

**5. Something is wrong, so it goes back.** The worker is still open and still remembers everything.

```sh
vesapa-galaxy send login-flow "Sessions never expire when the clock changes. Fix it and add a test."
```

**6. Central merges the branch and closes both.** `close` prints what the worker proposes to remember, stops the terminal and removes
the worktree. The branch stays, unless you ask to delete it.

```sh
git -C ~/work/atlas-api merge orq/login-flow
vesapa-galaxy close login-flow-check
vesapa-galaxy close login-flow
```

If there were uncommitted files in the worktree, the last command would have refused:

```text
Error: refusing to close 'login-flow': worktree ... has 1 uncommitted file(s); commit or stash changes first,
or pass --force to discard this run's own changes (or --keep-worktree)
```

Central types these commands for you, but they are ordinary commands and you can run them yourself.
[docs/run-lifecycle.md](docs/run-lifecycle.md) follows a run step by step.

## The map

`vesapa-galaxy map` opens a window that follows everything live. Its texts are in Spanish; the words are translated here.

![The map: a star in the center, planets around it on four orbits, and moons with their names and states beside each planet](docs/images/map-overview.png)

Projects with workers are on the nearest orbit. The others move away as days pass without activity. Only who is working
moves and leaves a trail, so a quiet sky means that nobody is working.

| The map says | It means | What you do |
|---|---|---|
| *te necesita* | It needs you: it waits for a permission, an answer or a login | Open its terminal and answer |
| *con error* | Something failed and it cannot go on | Look at its terminal |
| *trabajando* | It is working | Nothing |
| *terminó* | It finished and left a report | Nothing, Central reviews it |
| *frenó sin avisar* | It stopped and left no report | Nothing, Central takes care of it |

When someone needs you, the rest of the sky goes dim:

![The map in alert: two moons with a gold diamond around them and one with a red square stand out over a dimmed sky](docs/images/map-needs-you.png)

Click a worker to see its details and a button that opens its terminal:

![The detail panel of a worker, with its state, project, steps, branch and the button that opens its terminal](docs/images/map-detail.png)

Closed workers are picked up by a ship and become stars. The stars you see are the tasks closed today.

![A ship picks up two moons, flies back to the star, and the moons become small stars in free sky](docs/images/map-close.webp)

The window adapts to a [vertical screen](docs/images/map-vertical.png) and becomes a [list](docs/images/map-list.png)
when it is small or crowded. [docs/map.md](docs/map.md) covers the drawings, the local server and how the motion works.

## What it is made of

| Choice | Why |
|---|---|
| **Rust, one binary** | It installs with one command and starts at once. The types help in code that deletes folders. |
| **`hc` for the terminals** | It already solves terminals that stay alive, messages between them, and labels. Writing that again was the mistake of the first version. |
| **The original agents** | Central and the workers run the `claude` and `agy` programs as they are, with all their own commands. |
| **Git worktrees** | Real isolation between agents, with a tool that is already there. The result is always a normal branch. |
| **Markdown files** | You, Central and the workers can all read and edit them. They can live in a private Git repository. |
| **Plain JavaScript, SVG and canvas for the map** | No packages and no build step. The page is inside the binary. |

Some usual pieces were left out on purpose:

- **A daemon.** Nothing to keep alive, update or restart. The map server is the only exception, and it exits about 30
  seconds after its last window closes.
- **A database.** `hc` already knows what is running. A second record of the same thing would sooner or later disagree.
- **A web framework.** The map has one page, one stream of events and one action, over the standard library.
- **An async runtime.** A few threads are enough for one user and a handful of connections.

In total there are five direct dependencies: `anyhow`, `clap`, `serde`, `serde_json` and `toml`.

## The repository

```text
src/                 the program
  main.rs            commands and options
  spawn.rs           starting a run, and undoing it when it fails
  lifecycle.rs       ls, status, read, send, close
  overlap.rs         which live runs would conflict
  guard.rs           who may touch what, the tree of runs, locks
  worktree.rs        what spawn and close ask Git
  hc.rs              the only place that talks to hc
  accounts.rs        isolated agy accounts and quota
  brain.rs           config.toml and the learnings of each project
  central.rs         starting Central
  paths.rs           folders and valid names
  map/               state, names, local server, opening windows
web/map/             the page of the map, its tests and its layout check
tests/               the program from outside, with stand-ins for hc and agy
docs/                these documents
skills/              the skills that brain init gives to Central
odd/                 how the work was planned and what proved it
```

## Quick start

You need Linux, Git, a recent stable Rust, [`hc`](https://github.com/herdrdev/herdr-core), and at least one of `claude` or `agy`
already logged in. [`herdr-app`](https://github.com/herdrdev/herdr-app) is optional: without it, Central runs in your terminal, and the map cannot open the terminal of a worker.

```sh
cargo install --path . --locked

vesapa-galaxy brain init                                             # config.toml, learnings and role files
vesapa-galaxy brain add-project atlas-api --repo ~/work/atlas-api    # what a project has taught, for every agent
vesapa-galaxy central                                                # Central in a herdr-app tab
vesapa-galaxy central --here                                         # or in this terminal
vesapa-galaxy map                                                    # the map
```

By default the workers use `agy`. To use Claude Code, set `runtime = "claude"` under `[defaults]` in
`~/.config/vesapa-galaxy/config.toml`, or pass `--runtime claude`. All commands and options are in
[docs/cli.md](docs/cli.md).

## Status and limits

This is version 0.2.0 of a personal tool. Commands and files may change without notice.

- It is built for **one person on one Linux computer**. The map ignores terminals on other machines.
- The rules about who may touch what stop **a confused agent, not a hostile one**. A process of your own user can always
  call `hc` and `git` directly. See [docs/safety.md](docs/safety.md).
- **Files that Git ignores are deleted** with the worktree, without a warning.
- It depends on how `hc`, `agy` and Claude Code behave today. The last order shown under Central comes from internal
  files of Claude Code, and disappears if their format changes.
- `agy` can use more than one account. Each account is isolated, and a task stays on one account from start to finish.
  Each person must follow the terms of their own provider.
- The map and its messages are only in Spanish.

## Task board

The owner keeps the ideas and tasks of this project on a private [Trello board](https://trello.com/b/VlZOvHsL/vesapa-galaxy).
To report a bug or suggest something, open an issue.

## Documentation

| Document | What it answers |
|---|---|
| [docs/why.md](docs/why.md) | What problem is this, which decisions were made, what was given up, and what happened to version 1 |
| [docs/architecture.md](docs/architecture.md) | The pieces, the files on disk, and how the state is known without a database |
| [docs/run-lifecycle.md](docs/run-lifecycle.md) | What happens to a run from `spawn` to `close`, and how failures are undone |
| [docs/safety.md](docs/safety.md) | Who may touch what, everything `close` refuses, and what this does not protect from |
| [docs/map.md](docs/map.md) | How the map works, on the server and on the page |
| [docs/modules.md](docs/modules.md) | Every source file: what it owns, how it works, and its tests |
| [docs/cli.md](docs/cli.md) | Every command, option and JSON output |
| [docs/development.md](docs/development.md) | Setup, checks, tests and conventions |

## Contributing and license

Issues and pull requests from forks are welcome. Only the owner pushes and merges, and a pull request may be closed, or
rewritten in another way, without being merged. [CONTRIBUTING.md](CONTRIBUTING.md) says how to report a bug and what a
pull request must pass. The code is under the [MIT license](LICENSE).
