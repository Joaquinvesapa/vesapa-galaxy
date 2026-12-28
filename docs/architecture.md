# Architecture

`vesapa-galaxy` is one command-line program. Each command asks for what it needs, does its work and exits. This document
describes the pieces, the files, how the state is known without a database, and how data moves. The reasons are in
[why.md](why.md), and each source file is in [modules.md](modules.md).

- [The pieces](#the-pieces)
- [Files on disk](#files-on-disk)
- [How the state is known without a database](#how-the-state-is-known-without-a-database)
- [Roles: worker, leader, verifier and designer](#roles-worker-leader-verifier-and-designer)
- [What an agent is given](#what-an-agent-is-given)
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

Portable and readable. It can live in a private Git repository, but the folder itself cannot be a symbolic link.

```text
~/.config/vesapa-galaxy/
├── config.toml                  defaults for Central and for spawn
├── ORCHESTRATOR.md              how Central should work
├── roles/
│   ├── worker.md                rules for a worker
│   ├── verifier.md              rules for a verifier
│   ├── sub-orchestrator.md      rules for a leader
│   └── designer.md              rules for a designer
├── .claude/skills/
│   └── trello-cards/SKILL.md    how Central writes a Trello card
├── learnings/
│   └── atlas-api.md             what this project has taught, given to every agent
└── designs/                     private UI designs (mode 0700 / 0600, never links)
    └── login-new/
        ├── design.json          everything but the HTML: project, brief, state, designer, choice, answers
        └── artboards/           1 to 6 artboards, each in its current and its previous version
            ├── 01-split.1.html
            └── 01-split.2.html  NN-name.<version>.html, never overwritten
```

`design.json` is the only thing that makes a change of a design firm. A change writes its new artboard files and syncs them, renames
the new `design.json` into place (one atomic step), and then removes the files that it does not name. A process that dies in between
leaves the design as it was before or as it is after. A file that nothing names is never listed, and the next change of that design
removes it. A folder without `design.json` is not a design.

A file of `learnings/` has the path of the repository and three sections, `## How to run`, `## Traps` and `## Decisions of the user`,
with one or two lines for each entry, its area and its date:

```text
- **Repo**: `/work/atlas-api`

## Traps

- [map] Captures: use shot.mjs, chromium --screenshot hangs. (2026-12-17)
```

Only Central writes these files. A file belongs to the repository whose path it names; one that names none belongs to the
repository whose folder has its name. So two repositories with the same folder name do not share one. Older versions kept
notes in `projects/`: that folder is not read any more, `brain init`, `brain status`, `spawn` and `close` say so, and it is
yours to move or remove.

`brain init` writes copies of the built-in role files. From then on the copies win: a new version of the program does not change
them. If a role file is missing, the built-in text is used. Older versions kept these rules in `templates/`: that folder is not
read any more, `brain init` and `spawn` say so, and it is yours to remove. `config.toml` is described in [cli.md](cli.md#configtoml).

`brain init` also writes the skill `trello-cards`, a copy of [`skills/trello-cards/SKILL.md`](../skills/trello-cards/SKILL.md).
Claude Code loads it by itself, because Central starts in this folder. `ORCHESTRATOR.md` says to use it only for a project whose
learnings have a **Trello** line. `.claude/` can hold things of yours, such as other skills or `settings.local.json`: their content
and their permissions stay as they are.

### Runtime state: `~/.local/share/vesapa-galaxy/`

It belongs to one computer and can hold credentials. It should never be published.

```text
~/.local/share/vesapa-galaxy/
├── runs/
│   └── login-flow/
│       ├── meta.json            facts about the run
│       ├── prompt.md            the exact first message it received
│       ├── role.md              the exact rules of its role
│       ├── .agents/agents/      for agy: the agent that carries those rules
│       ├── report.md            written by the agent at the end
│       ├── report.previous.md   previous report.md when a slug is reused
│       └── tmp/                 scratch space of the agent
├── locks/
│   ├── login-flow.lock          one per run; it outlives the run
│   ├── design.login-new.lock    one per design; never collides with run slugs
│   ├── design.login-new.wait.lock  held while a `design wait` prints the answers of that design
│   └── .worktrees.lock          shared by all the runs
├── agy-accounts/
│   └── work-1/                  home folder of an isolated agy account
├── map-names.json               planet of each project, moon of each worker
├── map-server.json              process, port and token of the map server, while it runs
└── map-server.lock              so that two starts do not race
```

After `close`, large or binary files are gone from `tmp/`. The folder of the run stays, with its report. A run of an earlier
version may also have a `learnings.md`: `close` prints it and leaves it there.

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
| `runtime`, `role`, `account` | `agy` or `claude`; `worker`, `verifier`, `sub-orchestrator` or `designer`; the `agy` account, or `null` |
| `model`, `effort`, `mode` | Options given to the agent, or `null` |
| `hc_address`, `hc_name` | Address and name of its terminal |
| `machine` | Value of `--on`, or `null` |
| `parent_terminal` | Address of the terminal that started it, or `null` |
| `parent_run` | Slug of the run that started it; `null` when no run did; missing when it cannot be known |
| `reviews` | Slug of the run it verifies, or `null` |
| `created_at`, `closed_at` | Dates in UTC. `closed_at` is `null` while the run is open |
| `prompt_file`, `report_file`, `tmp_dir` | Absolute paths. Runs of earlier versions also have `learnings_file` |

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

## Roles: worker, leader, verifier and designer

- A **worker** (`--role worker`) does one task and starts nobody.
- A **leader** (`--role sub-orchestrator`) may split its task and start workers in the same repository. It merges their branches into its own,
  and Central merges the branch of the leader. A leader cannot start another leader.
- A **verifier** (`--reviews <slug>`, which alone means `--role verifier`) starts from the branch of that run and gives a verdict, not
  changes. Its editing tools cannot touch the code: see [safety.md](safety.md#verifiers). A leader may start verifiers of its children.
  Runs made before this role existed say `worker` and have `reviews`; they work as before.
- A **designer** (`--design <id>`, which alone means `--role designer`) writes the proposals of a design and changes them until the user
  likes one. It writes no code of the project and starts nobody. Only you or Central start it. The run that builds the chosen proposal is
  a worker or a leader with `--builds <id>`.

When a leader passes its own worktree to `--repo`, `spawn` finds the main checkout. The new worktree goes next to the one of the
leader, never inside it, and starts from the last commit of the leader.

## What an agent is given

A child does not receive the notes of the project. It gets two things, kept apart like the instructions and the task of a subagent.

**The rules of its role**, from `roles/<role>.md` or the built-in text, copied to `role.md` in the folder of the run:

| Runtime | How they are passed |
|---|---|
| `claude` | `--append-system-prompt-file <run folder>/role.md` |
| `agy` | `--agent vesapa-galaxy-<role>`, an agent defined in `<run folder>/.agents/agents/`, which `agy` finds through the `--add-dir` of that folder |

Nothing of this is written in the repository, in `~/.gemini` or in `~/.claude`.

**The first message**, `prompt.md`, in this order:

1. The task, as Central wrote it.
2. The entries of the learnings of the project, if it has any: facts learned before, which the task wins over, and which the
   agent reports if one is false.
3. For a verifier, which run, branch and commits to review.
   For a designer, its design, its folders and commands, and the requests of the user not done; for a run that builds a design (and
   its verifier), where the chosen proposal is and its size.
4. Its paths: worktree, branch, `tmp/` and report.
5. How to report steps, and the exact command to tell its parent that it finished.

With `agy`, `--agent` changes more than the rules. This was tried with `agy` 1.5.25:

- It still reads the `AGENTS.md` of the repository, your global rules, your skills and your MCP servers. `/compact` and `--mode` still work.
- The agent has only the tools that its definition lists, besides the MCP ones. `spawn` lists the tools to read, edit and run commands,
  and, for a leader only, those that start other agents. The `swarm` tool of the default agent is not available to a custom one, and
  naming it stops `agy` from starting.
- Some built-in instructions of the default agent are not given: what it is, how the terminal sandbox works, where the transcripts of
  conversations are, which slash commands to suggest to you, and that it is running in a terminal and not in the desktop app.

The stable part, like what your projects have taught, stays in Central. That conversation is used again and again, which is the case where a prompt
cache helps. Workers live for one task and work in bursts.

`vesapa-galaxy central` starts `claude` in the folder of the brain, with `ORCHESTRATOR.md` and an index of the learnings files as extra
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
- for a leader, the safe forms of `spawn`, `ls`, `overlap` (without `--repo`), `status`, `read`, `send`, `close` and `hc wait --children`. Never with `--force`,
  `--delete-branch`, `--mode`, `--on`, or options that change programs or folders.

Each rule describes the whole command and admits no other shell syntax. Anything else goes through the usual approval. If the saved
settings of the account cannot be read, or with `--on`, no rules are added and the agent asks. The folder of the run is also added to its workspace,
so it can write its report. These rules only avoid a question. Who may touch which run is checked by the program itself, in
[safety.md](safety.md#who-may-touch-what).

Claude Code workers use your normal permissions, or the mode given with `--mode`.

## Data flows

**A task goes down and a result comes back.** Central never reads the conversation of a worker, only its report.

```mermaid
flowchart LR
    notes["learnings of the project"] --> central["Central"]
    central -- task --> spawn["spawn"]
    notes --> spawn
    spawn -- "role + prompt.md" --> worker["worker"]
    worker -- commits --> branch["branch orq/slug"]
    worker -- "report.md" --> central
    worker -- "one line with hc send" --> central
    branch -- "reviewed and merged" --> main["main branch"]
    central -- "writes what is worth keeping" --> notes
```

**The state goes to the map.** The server of the map listens to `hc`, reads the files and sends the page a complete new state each
time something changes. It is described in [map.md](map.md#from-hc-to-the-window).

**What is learned goes to the next agent.** An agent proposes what it learned in the "Learnings" section of its report. `close`
prints that section and saves nothing: Central decides what goes in `learnings/<repo>.md`. From then on `spawn` gives it to every
agent of the project. Each file has a limit of 8 KB: over it, `spawn` still gives all of it and warns that it has to be cut.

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
