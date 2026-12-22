# Architecture

`vesapa-galaxy` is one command-line program. Each command asks for what it needs, does its work and exits. This document
describes the pieces, the files, how the state is known without a database, and how data moves. The reasons are in
[why.md](why.md), and each source file is in [modules.md](modules.md).

- [The pieces](#the-pieces)
- [Files on disk](#files-on-disk)
- [How the state is known without a database](#how-the-state-is-known-without-a-database)
- [Roles: worker, leader and verifier](#roles-worker-leader-and-verifier)
- [What goes into a prompt](#what-goes-into-a-prompt)
- [Isolated agy accounts](#isolated-agy-accounts)
- [Permissions of an agy worker](#permissions-of-an-agy-worker)
- [Data flows](#data-flows)
- [Taking over a terminal](#taking-over-a-terminal)

## The pieces

```mermaid
flowchart LR
    subgraph app["herdr-app, the window"]
        central["Central<br/>claude"]
    end
    cli["vesapa-galaxy"]
    subgraph core["hc, terminals that stay alive"]
        worker["worker<br/>agy or claude"]
        leader["leader<br/>agy or claude"]
        helper["worker of the leader"]
    end
    config[("~/.config/vesapa-galaxy<br/>brain")]
    data[("~/.local/share/vesapa-galaxy<br/>runs, accounts, locks")]
    git[("Git repository<br/>worktrees and branches")]

    central --> cli
    leader --> cli
    cli --> core
    cli --> config
    cli --> data
    cli --> git
    leader -.-> helper
```

| Piece | What it is | What `vesapa-galaxy` uses it for |
|---|---|---|
| `hc` (herdr-core) | Runs programs in terminals that stay alive in the background | Starting and stopping agents, reading screens, sending messages, labels, and knowing what is alive |
| `herdr-app` | A desktop window for those terminals | Opening Central in a tab, and bringing the terminal of a worker to the front |
| Claude Code (`claude`) | The coding agent of Anthropic, for the terminal | Central, and workers for delicate or ambiguous tasks |
| Antigravity (`agy`) | The coding agent of Google, for the terminal | Workers, usually for well specified tasks |
| Git | Version control | One branch and one worktree (a second working folder) for each run |
| `omarchy-launch-or-focus-webapp`, `xdg-open`, `hyprctl` | Desktop helpers | Opening the window of the map and focusing `herdr-app`. All optional except one way to open a page |

Two words used everywhere:

- A **run** is one task given to one agent. Its short name is the **slug**, for example `login-flow`. It has 1 to 32 characters:
  lowercase letters, digits, `-` and `_`, and it starts with a letter or a digit.
- A **child** is a run seen from whoever started it.

## Files on disk

### The brain: `~/.config/vesapa-galaxy/`

Portable and readable. It has its own local Git history, made by [`brain save`](cli.md#brain-save). It can also live inside a private repository of yours, and then that is its history. The folder itself cannot be a symbolic link.

```text
~/.config/vesapa-galaxy/
├── config.toml                  defaults for Central and for spawn
├── ORCHESTRATOR.md              how Central should work
├── templates/
│   ├── worker.md                rules for a worker
│   └── sub-orchestrator.md      rules for a leader
└── projects/
    ├── atlas-api.md             what matters about the project
    ├── atlas-api.learnings.md   inbox: what the workers learned, added by close
    └── atlas-api.open.md        open items, one per line
```

`brain init` writes copies of the built-in templates. From then on the copies win: a new version of the program does not change
them. To get the new texts, compare your copies with those of a `brain init` in an empty `--config-dir`. `config.toml` is described in [cli.md](cli.md#configtoml).

### Runtime state: `~/.local/share/vesapa-galaxy/`

It belongs to one computer and can hold credentials. It should never be published.

```text
~/.local/share/vesapa-galaxy/
├── runs/
│   └── login-flow/
│       ├── meta.json            facts about the run
│       ├── prompt.md            the exact prompt it received
│       ├── report.md            written by the agent at the end
│       ├── report.previous.md   previous report.md when a slug is reused
│       ├── learnings.md         written by the agent, if it learned something
│       └── tmp/                 scratch space of the agent
├── locks/
│   ├── login-flow.lock          one per run; it outlives the run
│   └── .worktrees.lock          shared by all the runs
├── agy-accounts/
│   └── work-1/                  home folder of an isolated agy account
├── map-names.json               planet of each project, moon of each worker
├── map-server.json              process, port and token of the map server, while it runs
└── map-server.lock              so that two starts do not race
```

After `close`, `learnings.md` is renamed to `learnings.captured.md`, and large or binary files are gone from `tmp/`. The folder
of the run stays, with its report.

Both locations respect `XDG_CONFIG_HOME` and `XDG_DATA_HOME`, and can be changed with `--config-dir` and `--data-dir`.
Private folders have mode `0700` and files written by the program have `0600`. Symbolic links in the places that matter
are refused, not followed.

### In the repository

The worktree is `<repository>/.orq/<slug>` and its branch is `orq/<slug>`. The folder `.orq/` is added to `.git/info/exclude`, which is
local, so nothing has to be committed. Another place can be chosen for one run with `--worktree-dir`.

### meta.json

`spawn` writes it once the terminal exists, and `close` adds the date. The fields:

| Field | Meaning |
|---|---|
| `slug`, `branch`, `worktree` | Name, branch and folder of the run |
| `base_commit` | Full commit hash the branch started from; missing in older metadata |
| `repo_name`, `repo_root` | Name and main checkout of the repository |
| `runtime`, `role`, `account` | `agy` or `claude`; `worker` or `sub-orchestrator`; the `agy` account, or `null` |
| `model`, `effort`, `mode` | Options given to the agent, or `null` |
| `hc_address`, `hc_name` | Address and name of its terminal |
| `machine` | Value of `--on`, or `null` |
| `parent_terminal` | Address of the terminal that started it, or `null` |
| `parent_run` | Slug of the run that started it; `null` when no run did; missing when it cannot be known |
| `reviews` | Slug of the run it verifies, or `null` |
| `task_ref` | Task that it works on or judges, such as `login-flow#T1`. Missing without one |
| `created_at`, `closed_at` | Dates in UTC. `closed_at` is `null` while the run is open |
| `prompt_file`, `report_file`, `learnings_file`, `tmp_dir` | Absolute paths |

## How the state is known without a database

There are three sources, and each one answers different questions:

| Question | Who knows |
|---|---|
| Is the agent alive? Is it working, blocked or done? | `hc`, live |
| What is this terminal? | Its labels in `hc`: `galaxy=1`, `slug`, `repo`, `role`, `runtime`, `account`, `branch`, `worktree`, and `reviews` for a verifier |
| How many steps are done? | The label `progress`, set by the agent itself |
| Who started it? When was it created or closed? | `meta.json` |
| Did it leave a report? | `report.md` is there and is not blank |
| Is there work that is not committed or not merged? | Git |

Nothing copies one source into another to keep it up to date, so there is nothing to synchronize. The state is put together
each time it is needed. For example, a worker *finished* if it is not working, it is not closed, and its report has text. If it
has no report, it *stopped without saying anything*. No program has to notice the moment it happened.

When the sources disagree:

- **`hc` wins about what is alive.** A run whose terminal is gone is shown as `gone` by `ls --all`.
- **`meta.json` wins about facts.** If it is missing, the labels are used.
- **Doubt blocks what is dangerous.** Reading commands show what they can. `close` and `spawn` refuse when they cannot be sure.

Two commands at the same moment are handled with locks on files. The system releases them when a process ends, even
if it crashes. See [safety.md](safety.md#locks).

## Roles: worker, leader and verifier

- A **worker** (`--role worker`) does one task and starts nobody.
- A **leader** (`--role sub-orchestrator`) may split its task and start workers in the same repository. It merges their branches into its own,
  and Central merges the branch of the leader. A leader cannot start another leader.
- A **verifier** is a worker started with `--reviews <slug>`. It starts from the branch of that run and is asked for a verdict, not for
  changes.

When a leader passes its own worktree to `--repo`, `spawn` finds the main checkout. The new worktree goes next to the one of the
leader, never inside it, and starts from the last commit of the leader.

## What goes into a prompt

The worker does not receive the notes of the project, only what is in `prompt.md`. `spawn` writes it in this order:

1. The task, as Central wrote it, or made from the log of the task with `--task-ref`.
2. For a verifier, which run, branch and commits to review, and how to answer.
3. The rules of its role, from `templates/` or the built-in ones.
4. Its paths: worktree, branch, `tmp/`, report and learnings.
5. How to report steps, and the exact command to tell its parent that it finished.

The stable part, like your notes, stays in Central. That conversation is used again and again, which is the case where a prompt
cache helps. Workers live for one task and work in bursts.

`vesapa-galaxy central` starts `claude` in the folder of the brain, with `ORCHESTRATOR.md` and an index of your projects as extra
system instructions. The index has names, paths, sizes and counts. Central reads the file of a project when it needs it.

## Isolated agy accounts

`agy` keeps its login under `.gemini/` in the home folder, or in the keyring of the system. To use another account without logging
out, `accounts add <name>` creates a separate home folder for it, and `agy` is started with:

- `HOME` set to that folder, and `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`, so that its login is kept in a file there and not in the keyring;
- `VESAPA_GALAXY_REAL_HOME` with your real home, so that a leader that calls `vesapa-galaxy` from there still finds everything;
- the `XDG_*` folders, `CARGO_HOME`, `RUSTUP_HOME`, `GOPATH`, `NPM_CONFIG_CACHE`, `GNUPGHOME` and `GIT_CONFIG_GLOBAL` pointing to your real ones.

Inside it there are links to `.gitconfig`, `.ssh`, `.config`, `.local` and `.cache` of your real home, if they exist. Only `.gemini/` is its own. No
credential is copied.

The account called `default` is your normal one, without any isolation.

**One account per task.** The account is chosen when the run starts and does not change, also when you take over its terminal. With
`--account auto`, `spawn` asks every account for its quota and skips accounts that failed to answer, have not finished their first setup, or have no quota left. Eligible accounts that report both five hour and weekly windows rank ahead of accounts that report only one window, scored by the lower of the two; a single-window account is picked only when no two-window account qualifies. If no account qualifies, `spawn` stops with an error listing why each account was skipped instead of falling back to a broken or empty `default`.

Having this option does not mean that your provider allows it. Each person must follow the terms of their provider.

## Permissions of an agy worker

`agy` asks for approval before running commands, and an agent that waits for approval in the background is stopped until someone
sees it. So `spawn` starts it with a few rules, valid only for that session and added to the ones the account already has:

- `hc label <own slug> progress=3/7`, to report its steps;
- `hc send <parent> "one line of plain text"`, to say that it finished. Only if an agent is running in the terminal of the parent at that moment,
  because a shell would run the text as a command;
- for a leader, the safe forms of `spawn`, `ls`, `status`, `read`, `send`, `close` and `hc wait --children`. Never with `--force`,
  `--delete-branch`, `--mode`, `--on`, or options that change programs or folders.

Each rule describes the whole command and admits no other shell syntax. Anything else goes through the usual approval. If the saved
settings of the account cannot be read, or with `--on`, no rules are added and the agent asks. The folder of the run is also added to its workspace,
so it can write its report. These rules only avoid a question. Who may touch which run is checked by the program itself, in
[safety.md](safety.md#who-may-touch-what).

Claude Code workers use your normal permissions, or the mode given with `--mode`.

The verifier of a task, with either agent, also gets rules that deny it to edit the repository. See [safety.md](safety.md#verifiers).

## Data flows

**A task goes down and a result comes back.** Central never reads the conversation of a worker, only its report.

```mermaid
flowchart LR
    notes["notes of the project"] --> central["Central"]
    central -- task --> spawn["spawn"]
    spawn -- "prompt.md" --> worker["worker"]
    worker -- commits --> branch["branch orq/slug"]
    worker -- "report.md" --> central
    worker -- "one line with hc send" --> central
    branch -- "reviewed and merged" --> main["main branch"]
    worker -- "learnings.md" --> close["close"]
    close -- inbox --> notes
```

**The state goes to the map.** The server of the map listens to `hc`, reads the files and sends the page a complete new state each
time something changes. It is described in [map.md](map.md#from-hc-to-the-window).

**What is learned goes back to the notes.** `close` adds `learnings.md` to the inbox of the project, with the date and the slug. Central reads the
inbox from time to time, moves what is worth keeping to the main file, and deletes the rest. The program never does this part by itself.

## Taking over a terminal

Every agent is a live, interactive terminal, so there is nothing to convert:

```sh
hc attach login-flow                                                           # in any terminal
herdr-app do terminal.peek '{"terminal":"login-flow"}'                         # a quick look
herdr-app do terminal.keep '{"terminal":"login-flow","place":"right"}'         # a pane beside yours
herdr-app do terminal.park '{"terminal":"login-flow"}'                         # back to the background
```

Workers end together with the terminal that started them, because `spawn` does not ask `hc` for anything else. Close them, or let them
finish, before you quit Central.
