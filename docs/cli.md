# Commands

Every command, its options, examples and JSON outputs. `vesapa-galaxy <command> --help` prints the same options.

The examples use invented names. In the JSON outputs, the paths are shortened: `/work` stands for the folder of your projects, `/brain` for
`~/.config/vesapa-galaxy`, and `/state` for `~/.local/share/vesapa-galaxy`. Real outputs have absolute paths.

| Command | What it does |
|---|---|
| [`brain`](#brain) | Creates and inspects the notes: `init`, `add-project`, `status` |
| [`central`](#central) | Starts Central |
| [`spawn`](#spawn) | Starts a worker, a leader, a verifier or a designer |
| [`ls`](#ls) | Lists the runs |
| [`overlap`](#overlap) | Shows which live runs change the same files, and which would conflict |
| [`status`](#status) | Shows one run in detail |
| [`read`](#read) | Prints the report or the screen of a run |
| [`send`](#send) | Sends a message to a run |
| [`close`](#close) | Ends a run and cleans up |
| [`map`](#map) | Opens the live map |
| [`design`](#design) | Manages private UI designs, artboards and review answers |
| [`accounts`](#accounts) | Manages `agy` accounts: `add`, `list`, `usage`, `remove` |

Also here: [options for every command](#options-for-every-command), [config.toml](#configtoml) and
[environment variables](#environment-variables).

## Options for every command

| Option | Meaning |
|---|---|
| `--config-dir <dir>` | Folder of the brain. Default: `~/.config/vesapa-galaxy` |
| `--data-dir <dir>` | Folder of the state. Default: `~/.local/share/vesapa-galaxy` |
| `-h`, `--help` | Help |
| `-V`, `--version` | Version. Only without a command |

The commands end with code 0 if they went well and 1 if there was an error, which is printed as `Error: ...`. Wrong options end with code 2. `design wait` ends with code 3 when `--timeout` runs out without unread answers.

When a run calls these commands from its own terminal, some are limited. See [safety.md](safety.md#who-may-touch-what).

## brain

### brain init

Creates `config.toml`, `ORCHESTRATOR.md`, the four role files in `roles/`, the skill `.claude/skills/trello-cards/SKILL.md` and the folder `learnings/`.
Files that already exist stay as they are, so running it again adds only what is missing. Nothing else in `.claude/` is touched.
An old `templates/` or `projects/` folder is not read any more: it says so and leaves it as it is.

```sh
vesapa-galaxy brain init
```

| Option | Meaning |
|---|---|
| `--force` | Overwrites `config.toml`, `ORCHESTRATOR.md`, the role files and the skill with the built-in ones. Your changes to them are lost. The learnings are not touched |
| `--json` | Output: `config_dir`, `created` and `skipped`, the last two as lists of paths |

### brain add-project

Creates `learnings/<name>.md`, the file of what a project has taught: the path of its repository and three empty sections,
`## How to run`, `## Traps` and `## Decisions of the user`.

```sh
vesapa-galaxy brain add-project atlas-api --repo ~/work/atlas-api
```

| Argument or option | Meaning |
|---|---|
| `<NAME>` | Name of the file, and of the planet in the map. Use the name of the folder of the repository |
| `--repo <path>` | Path written in the file, which makes the file belong to that repository. Without it, the file belongs to the repository whose folder is `<name>` |
| `--force` | Overwrites the file. Its entries are lost |
| `--json` | Output: `project`, `learnings_dir`, `created` and `skipped` |

A project does not have to be added to be used.

### brain status

Shows which files there are, and the size of the learnings of each project.

```text
$ vesapa-galaxy brain status
Brain: /brain
  config.toml:              present
  ORCHESTRATOR.md:          present (4985 bytes, ~1247 tokens)
  roles/worker.md:          present
  roles/verifier.md:        present
  roles/sub-orch...md:      present
  roles/designer.md:        present
  skills/trello-cards:      present
  Central cache footprint:  ~1354 tokens (ORCHESTRATOR.md + learnings/*.md)

PROJECT    ENTRIES  BYTES  EST_TOKENS  SIZE
atlas-api        1    233          59  ok
```

The tokens are an estimate: one for every four characters. An entry is a line that starts with `- `, with the lines that follow it.
A file over 8 KB shows `over 8 KB: cut it`.

With `--json`:

```json
{
  "config_dir": "/brain",
  "has_config_toml": true,
  "has_orchestrator_md": true,
  "orchestrator_bytes": 4985,
  "orchestrator_est_tokens": 1247,
  "has_worker_role": true,
  "has_verifier_role": true,
  "has_sub_orchestrator_role": true,
  "has_designer_role": true,
  "has_trello_cards_skill": true,
  "projects": [
    {
      "name": "atlas-api",
      "path": "/brain/learnings/atlas-api.md",
      "repo": "/work/atlas-api",
      "bytes": 233,
      "est_tokens": 59,
      "entries": 1,
      "over_limit": false
    }
  ],
  "total_est_tokens": 1306
}
```

## central

Starts Claude Code in the folder of the brain, with the instructions of Central and an index of the learnings files.

```sh
vesapa-galaxy central                          # in a new tab of herdr-app
vesapa-galaxy central --here                   # in this terminal
vesapa-galaxy central --init --space work      # creates the brain if it is missing
vesapa-galaxy central --here --resume Central  # goes on with an earlier session
vesapa-galaxy central --dry-run --json         # only shows what it would do
```

| Option | Meaning |
|---|---|
| `--here` | Uses this terminal instead of a tab of `herdr-app` |
| `--init` | Runs `brain init` if `ORCHESTRATOR.md` does not exist (with `--dry-run`, previews the plan without writing anything) |
| `--model <model>` | Model. Default: `[central].model` |
| `--effort <level>` | Reasoning effort: `low`, `medium`, `high`, `xhigh` or `max`. Default: `[central].effort` |
| `--autocompact <value>` | When to compact: `auto` or a number of tokens. Default: `[central].autocompact` |
| `--name <name>` | Name of the tab and the session. Default: `[central].name` |
| `--space <space>` | Space of `herdr-app` for the tab. Not with `--here` |
| `--resume <session>` | Session of Claude Code to go on with |
| `--claude-bin <bin>` | Program for Claude Code. Default: `claude` |
| `--herdr-app-bin <bin>` | Program for `herdr-app`. Default: `herdr-app` |
| `--dry-run` | Shows the plan without starting or writing anything |
| `--json` | JSON output. With `--here`, only together with `--dry-run` |

The JSON has `mode` (`herdr-app` or `here`), `cwd`, `argv`, `herdr_payload`, `dry_run` and `launched`, plus `herdr_output` if `herdr-app` answered something. With `--here`, the
command ends with the code of `claude`.

If no window of `herdr-app` is open on this machine, for example when you are connected from the `herdr-app` of another
one, Central says so and starts in this terminal, as with `--here`. It fails instead with `--space`, with `--json`, without
an interactive terminal, if `herdr-app` gives any other error, or if `herdr-app` does not answer within 10 seconds.

## spawn

Creates a branch, a worktree and a terminal, and starts an agent with a task. Step by step in
[run-lifecycle.md](run-lifecycle.md#1-spawn).

```sh
# A worker, with what config.toml says
vesapa-galaxy spawn --name login-flow --repo ~/work/atlas-api --task-file ./login-flow.md

# A worker with Claude Code
vesapa-galaxy spawn --name flaky-test --repo ~/work/night-bus --runtime claude --model opus \
  --task "Find out why the timetable test fails once in a while. Do not change the test."

# A leader, which can start its own workers
vesapa-galaxy spawn --name csv-import --repo ~/work/paper-trail --runtime claude \
  --role sub-orchestrator --task-file ./csv-import.md

# A verifier
vesapa-galaxy spawn --name login-flow-check --repo ~/work/atlas-api --reviews login-flow \
  --task "Verify: tests pass, sessions expire after one day."

# The designer of a design, and then the one who builds what the user chose
vesapa-galaxy spawn --name login-designer --repo ~/work/atlas-api --design login-new --task "Three layouts"
vesapa-galaxy spawn --name login-screen --repo ~/work/atlas-api --builds login-new --task "Build the screen"
```

| Option | Meaning |
|---|---|
| `--name <slug>` | Required. Name of the run: 1 to 32 lowercase letters, digits, `-` or `_`, starting with a letter or a digit |
| `--repo <path>` | Required. The repository, a folder inside it, or one of its worktrees |
| `--task <text>` | The task. Either this or `--task-file` is required |
| `--task-file <path>` | File with the task |
| `--runtime <agy or claude>` | Which agent. Default: `[defaults].runtime` |
| `--role <worker, verifier, sub-orchestrator or designer>` | Worker, verifier, leader or designer. Default: `verifier` with `--reviews`, `designer` with `--design`, else `[defaults].role` |
| `--account <name>` | Account of `agy`: `default`, `auto`, or an isolated one. Default: `[defaults].account`. Not with `--runtime claude` |
| `--model <model>` | Model, passed to the agent as it is. Default, only with Claude Code: `[defaults].claude_model` |
| `--effort <level>` | Reasoning effort, passed as it is: `low`, `medium`, `high`, `xhigh` or `max`. Default, only with Claude Code: `[defaults].claude_effort` |
| `--mode <mode>` | Permission mode, such as `accept-edits`, `auto` or `plan`. For Claude Code, `accept-edits` is translated to its own name |
| `--base-ref <ref>` | Where the branch starts. Default: the commit that `--repo` is on, or the branch of the reviewed run |
| `--reviews <slug>` | Makes it the verifier of that run. Not with `--role worker` or `--role sub-orchestrator`, and `--role verifier` needs it. An `agy` verifier cannot use `--on` |
| `--design <id>` | Makes it the designer of that design, which has to be active and of the project of `--repo`. Only you or Central. Not with another `--role`, `--reviews`, `--builds` or `--on`; `--role designer` needs it. Refused while the designer that the design names is running |
| `--builds <id>` | Gives the run the chosen proposal of that design to build: see [below](#designer-and-builder). The design may be finished. The design has to be of the project of `--repo`. Not with `--reviews` or `--on`, and the run is a worker or a leader |
| `--worktree-dir <dir>` | Another folder for the worktree. Default: `<repository>/.orq/<slug>` |
| `--on <machine>` | Runs the terminal on another machine of `hc`. The worktree and the folder of the run are still created on this one |
| `--no-notify` | `hc` does not write its own notices in the terminal of the parent |
| `--no-auto-trust` | Does not accept the question of `agy` about trusting the folder |
| `--json` | JSON output |
| `--hc-bin`, `--agy-bin`, `--claude-bin` `<bin>` | Other programs to use |

```text
Spawned 'login-flow' (agy/worker) -> hc t10 (login-flow)
  account:   default
  repo:      atlas-api (/work/atlas-api)
  branch:    orq/login-flow
  worktree:  /work/atlas-api/.orq/login-flow
  prompt:    /state/runs/login-flow/prompt.md
  report:    /state/runs/login-flow/report.md
  tmp:       /state/runs/login-flow/tmp
  trust:     auto-accepted
```

With `--json`, the content of `meta.json` plus `auto_trusted`. The fields are explained in [architecture.md](architecture.md#metajson).

```json
{
  "slug": "login-flow",
  "repo_name": "atlas-api",
  "repo_root": "/work/atlas-api",
  "worktree": "/work/atlas-api/.orq/login-flow",
  "branch": "orq/login-flow",
  "base_commit": "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
  "runtime": "agy",
  "role": "worker",
  "account": "default",
  "model": null,
  "effort": null,
  "mode": null,
  "hc_address": "t10",
  "hc_name": "login-flow",
  "machine": null,
  "parent_terminal": null,
  "parent_run": null,
  "created_at": "2026-12-17T19:32:50Z",
  "closed_at": null,
  "reviews": null,
  "prompt_file": "/state/runs/login-flow/prompt.md",
  "report_file": "/state/runs/login-flow/report.md",
  "tmp_dir": "/state/runs/login-flow/tmp",
  "auto_trusted": true
}
```

### Designer and builder

With `--design`, `spawn` puts what is published in `tmp/v1` of the run, makes the run the designer (replacing one that is not running any more), and
adds to the first message the ID, the brief, that folder, the commands `design publish`, `design checkout` and `design capture`, and the changes that the user asked for and no later version answers. If the spawn fails, the design is as it was.

With `--builds`, the run folder gets `design.html`, a copy of the chosen proposal, and `design.json`, which says which one and its
size. The first message says where it is, its size and that the result has to match it. A verifier of that run (`--reviews`)
gets the same copy, not what the design has by then, and is told to compare a capture of the same size with it.

What an agent may run without asking is in [safety.md](safety.md#designers).

**Learnings.** If the project has a `learnings/<repo>.md` in the brain with entries, they go in the first message, after the task.
Over 8 KB, the whole file is still given, and `spawn` warns with its size and path.

**Claude Code and trust.** If Claude Code has never been opened in the repository, `spawn` refuses. Run `claude` there once, accept the question, exit, and spawn again.

## ls

Lists the runs with a live terminal.

```text
$ vesapa-galaxy ls
SLUG        RUNTIME  ACCOUNT  ROLE    STATE  STATUS   BRANCH          REPORT
csv-import  claude   -        worker  live   working  orq/csv-import  no
login-flow  agy      default  worker  live   done     orq/login-flow  yes
```

| Option | Meaning |
|---|---|
| `--all` | Adds terminals that have ended, and runs that are only on disk, with the state `gone` |
| `--json` | A list of objects |
| `--hc-bin <bin>` | Another program for `hc` |

`STATE` is the terminal, and `STATUS` is what the agent says about itself.

```json
[
  {
    "slug": "login-flow",
    "hc_address": "t10",
    "runtime": "agy",
    "account": "default",
    "role": "worker",
    "repo_name": "atlas-api",
    "branch": "orq/login-flow",
    "worktree": "/work/atlas-api/.orq/login-flow",
    "hc_state": "live",
    "hc_status": "done",
    "has_report": true,
    "closed_at": null
  }
]
```

## overlap

Says, before anything lands, which live runs of a repository change the same files and which would conflict.

```text
$ vesapa-galaxy overlap
atlas-api (/work/atlas-api)
Would conflict:
  csv-import + login-flow: src/app.rs, src/old.rs (modify/delete); also share README.md
  login-flow -> main: src/app.rs
Share files, without a conflict:
  csv-import + flaky-test: docs/usage.md (not compared: not committed in flaky-test)
Clean: flaky-test + login-flow, csv-import -> main, flaky-test -> main
Behind main: csv-import 3, login-flow 3
Left out: login-flow-check (verifier of login-flow)
```

`a + b` are two runs, and `a -> main` is a run and the branch where it lands.

| Argument or option | Meaning |
|---|---|
| `[SLUG]...` | One name: that run with every other one of its repository. Several: only among them |
| `--repo <path>` | Only the repository of that folder, also with one run. Default: every repository with two or more live runs, or those of the names |
| `--json` | Every file. The text shows the first ones |
| `--hc-bin <bin>` | Another program for `hc` |

It ends with code 0 with or without conflicts: it informs, and stops nothing. It needs Git 2.38 or later.

**What it compares.** The commits of both, with a real merge in memory (`git merge-tree --write-tree`), so it follows renames as `git merge`
does. What is not committed counts as changed, but nobody can merge it yet: those files say `not compared`. A merge without conflicts can
still be broken, if one run uses what the other changed.

**Where a run lands.** In the branch of the leader that started it. Without a leader, in the branch that the main checkout is on, or else in `main`
or `master`. If its upstream, as it was fetched last, is ahead of that branch, the upstream counts (`login-flow -> origin/main`). If both have commits
that the other lacks, the local one counts, and a note says so. It never fetches.

**What it leaves out,** with the reason: verifiers and designers, which land nothing; runs with nothing new, with the worktree gone, in a detached `HEAD`,
on a branch without commits, or in the middle of a merge, a rebase, a cherry-pick or a revert. If it is the main checkout that is in the middle of one, the
last commit of its branch counts, and a note says so.

**What it touches.** No worktree, index, branch or ref, and it takes no lock, so it can run while the workers commit. The objects of the merges go to a
temporary folder, deleted at the end (if the command is killed, it stays in the temporary folder of the system, as `vesapa-galaxy-overlap-*`). One thing
remains: when a merge gives an object that the repository already has, Git sets the date of that file to now, and nothing else.

In the JSON, `landing` has the same fields as a pair, and `would_conflict` is `null` if the merge could not be tried, with the reason in `error`:

```json
{
  "repositories": [
    {
      "repo_name": "atlas-api",
      "repo_root": "/work/atlas-api",
      "notes": [],
      "runs": [
        {
          "slug": "login-flow",
          "branch": "orq/login-flow",
          "head": "fd99ca6...",
          "uncommitted": [],
          "left_out": null,
          "landing": { "branch": "main", "behind": 3, "ahead": 1, "would_conflict": true }
        }
      ],
      "pairs": [
        {
          "runs": ["csv-import", "login-flow"],
          "base": "0a1b2c3...",
          "shared": [{ "path": "README.md", "uncommitted_in": [] }],
          "would_conflict": true,
          "conflicts": [{ "path": "src/old.rs", "kinds": ["modify/delete"], "other_paths": [] }],
          "error": null
        }
      ]
    }
  ],
  "unplaced": []
}
```

`runs` and `landing` are shortened here. `unplaced` has the live runs whose repository cannot be read.

## status

Puts together the terminal, the worktree and the papers of a run.

```text
$ vesapa-galaxy status login-flow
Run 'login-flow'
  runtime/role: agy/worker
  account:      default
  repo:         atlas-api (/work/atlas-api)
  branch:       orq/login-flow
  created_at:   2026-12-17T19:32:50Z
  hc:           t10 (state=live, status=done, turn=1)
  worktree:     /work/atlas-api/.orq/login-flow
  git:          orq/login-flow @ fd99ca6 (clean, 1 ahead)
  run_dir:      /state/runs/login-flow
  report.md:    present (812 bytes) — /state/runs/login-flow/report.md
```

| Argument or option | Meaning |
|---|---|
| `<SLUG>` | Name of the run |
| `--json` | JSON output |
| `--hc-bin <bin>` | Another program for `hc` |

"Ahead" counts the commits that are not in `main`, or in `master` if there is no `main`.

With `--json`, `meta` is the content of `meta.json`, shortened here:

```json
{
  "slug": "login-flow",
  "run_dir": "/state/runs/login-flow",
  "worktree": "/work/atlas-api/.orq/login-flow",
  "worktree_exists": true,
  "meta": { "slug": "login-flow", "branch": "orq/login-flow" },
  "hc": {
    "address": "t10",
    "name": "login-flow",
    "state": "live",
    "status": { "app": "antigravity", "msg": null, "state": "done" },
    "turn": 1,
    "exit_code": null
  },
  "git": {
    "dirty": false,
    "changed_files": 0,
    "branch": "orq/login-flow",
    "head_commit": "fd99ca6",
    "commits_ahead": 1,
    "recent_commits": ["fd99ca6 feat: login flow"]
  },
  "report": { "path": "/state/runs/login-flow/report.md", "exists": true, "bytes": 812 }
}
```

`meta`, `hc` and `git` are `null` when there is no metadata, terminal or worktree.

## read

Prints the report of a run. If there is none yet, the last lines of its screen.

```sh
vesapa-galaxy read login-flow
vesapa-galaxy read login-flow --screen --lines 200
```

| Argument or option | Meaning |
|---|---|
| `<SLUG>` | Name of the run |
| `--report` | Only the report. An error if there is none |
| `--screen` | The screen of the terminal |
| `--lines <n>` | Lines of the screen. Default: 100 |
| `--hc-bin <bin>` | Another program for `hc` |

Only one of `--report` and `--screen` at a time.

## send

Writes a message in the terminal of a run and presses enter.

```sh
vesapa-galaxy send login-flow "Add a test for expired sessions."
```

| Argument or option | Meaning |
|---|---|
| `<SLUG>` | Name of the run |
| `<MESSAGE>` | The text. It cannot be empty |
| `--force` | Passed to `hc send` |
| `--hc-bin <bin>` | Another program for `hc` |

Messages starting with `-` (such as a Markdown list) work directly. To pass text that matches an option of `send` (such as `--force`), put `--` before `<SLUG>`:

```sh
vesapa-galaxy send -- login-flow "--force"
```

## close

Prints what the report proposes as learnings, cleans its `tmp/`, ends its terminal and removes its worktree. The branch stays. Before touching anything it checks that
nothing can be lost: see [safety.md](safety.md#what-close-refuses).

```sh
vesapa-galaxy close login-flow
vesapa-galaxy close login-flow --delete-branch        # also the branch, if it is merged
vesapa-galaxy close flaky-test --keep-worktree        # leaves the worktree where it is
vesapa-galaxy close csv-import --force                # throws away its unsaved work
```

| Argument or option | Meaning |
|---|---|
| `<SLUG>` | Name of the run |
| `--keep-worktree` | Does not remove or check the worktree. Open children still block. Not with `--delete-branch` |
| `--delete-branch` | Deletes the branch. Refuses if it is not merged, unless `--force` is used |
| `--force` | Discards the uncommitted files and the unsaved commits of this run. Never the work of others |
| `--json` | JSON output |
| `--hc-bin <bin>` | Another program for `hc` |

```text
Closed 'login-flow' at 2026-12-17T19:32:51Z
  learnings proposed in /state/runs/login-flow/report.md (nothing was saved; Central decides):
    - [auth] The tests need a fake clock. (2026-12-17)
  tmp:       pruned 1 file(s), kept 1 file(s)
  hc:        killed=true, removed=true
  worktree:  removed
  branch:    orq/login-flow (preserved)
```

```json
{
  "slug": "login-flow",
  "closed_at": "2026-12-17T19:32:51Z",
  "already_closed": false,
  "proposed_learnings": "- [auth] The tests need a fake clock. (2026-12-17)",
  "proposals": "proposed",
  "report_file": "/state/runs/login-flow/report.md",
  "old_learnings": null,
  "old_learnings_file": null,
  "pruned_files": 1,
  "kept_files": 1,
  "kept_repositories": [],
  "hc_killed": true,
  "hc_removed": true,
  "worktree_removed": true,
  "worktree_kept": false,
  "branch": "orq/login-flow",
  "branch_deleted": false
}
```

`close` writes nothing in the brain. It prints the "Learnings" section of the report, however it is written: a title, a numbered
point or a label. `proposals` says what it found: `proposed`, `none` (the section says so), `no-section`, `no-report`,
`unreadable` (such as a symbolic link), or `not-read` (the run was already closed). For a run of an earlier version that has a
`learnings.md`, it prints that too and leaves the file where it is.

`kept_repositories` lists the Git repositories found in `tmp/`, which are left whole.

## map

Opens the live map, or brings its window to the front. Its drawings, and the view of the [designs](#design) that are active, are
in [map.md](map.md).

```sh
vesapa-galaxy map
vesapa-galaxy map --port 4848
vesapa-galaxy map --no-open     # prints the address, with its token
vesapa-galaxy map --json        # prints the state once, without a server
```

| Option | Meaning |
|---|---|
| `--json` | Prints the state and exits |
| `--port <port>` | Port on `127.0.0.1`. Default: 4747. If a server is already running, its port is kept |
| `--no-open` | Prints the address instead of opening the window. The token gives access to the map: do not share it |
| `--hc-bin`, `--herdr-app-bin`, `--hyprctl-bin`, `--webapp-bin`, `--xdg-open-bin` `<bin>` | Other programs to use |

```json
{
  "generated_at": "2026-12-17T19:40:00Z",
  "centrals": [
    {
      "terminal": "t12",
      "state": "idle",
      "order": { "text": "Add a login flow to atlas-api", "at": "2026-12-17T19:30:00Z" }
    }
  ],
  "projects": [
    { "id": "atlas-api", "planet": "Saturno", "last_activity": "2026-12-17T19:32:50Z" }
  ],
  "workers": [
    {
      "slug": "login-flow",
      "alias": "Titán",
      "project": "atlas-api",
      "role": "worker",
      "runtime": "agy",
      "branch": "orq/login-flow",
      "terminal": "t10",
      "live": true,
      "parent": null,
      "reviews": null,
      "central": "t12",
      "state": "working",
      "ask": null,
      "message": "Running the tests",
      "created_at": "2026-12-17T19:32:50Z",
      "state_since": "2026-12-17T19:38:12Z",
      "steps": [2, 4]
    }
  ],
  "closed": [
    { "slug": "flaky-test", "project": "night-bus", "closed_at": "2026-12-17T15:02:00Z" }
  ]
}
```

`designs` has one entry for each active design, and `broken_designs` the ones that cannot be read (`id`, `error`), which are also
warned about on stderr:

```json
"designs": [
  {
    "id": "login-new", "project": "atlas-api", "brief": "Three login layouts", "chosen": null,
    "designer": { "run": "login-designer", "live": true },
    "artboards": [
      { "file": "01-split.html", "title": "Split", "width": 1280, "height": 800, "tradeoff": "Shows more",
        "version": 2, "has_previous": true, "is_open": false }
    ],
    "requests": [
      { "n": 2, "file": "01-split.html", "text": "Tighter", "x": 42.0, "y": 45.2, "done": true }
    ]
  }
]
```

`designer` is `null` without one, and `live` says whether its terminal is open. A request is `done` when its artboard was
published after it.

- `state` of a worker is `working`, `needs`, `error`, `review` or `stopped`. What each one means is in [map.md](map.md#the-state).
- `ask` says what it needs, in the words of the agent: `permission`, `question`, `auth`, or something else.
- `planet` and `alias` are `null` until the map has been opened and has given them names.
- `closed` has the last 48 hours. The page shows only those of today.

## design

Manages private sets of 1 to 6 UI proposals (artboards) under `~/.config/vesapa-galaxy/designs/<id>/`. Nothing is written in project repositories.

All subcommands accept `--hc-bin <bin>` (or `VESAPA_GALAXY_HC_BIN`) to check who is calling. `ls` and `show` are open to anyone; `checkout`, `publish` and `capture` allow Central or the assigned designer run; every other `design` subcommand is for Central or the user only. See [safety.md](safety.md#who-may-touch-what).

| Subcommand | What it does |
|---|---|
| `design new <id> --project <P> --brief <TEXT> [--json]` | Creates an active, empty design. The ID uses run-slug rules and must be unique, also among finished designs; a folder without `design.json` is not a design and is used. `<P>` is the name of the project's `learnings/<repo>.md` file, or the folder name of its repository when it has none |
| `design assign <id> <run> [--json]` | Sets `<run>` as the assigned designer (replacing any previous one) |
| `design ls [--all] [--json]` | Lists active designs and how many answers wait; `--all` adds finished ones. A damaged design is named in a warning and left out |
| `design show <id> [--json]` | Prints one design, its folder, its artboards and its answers |
| `design checkout <id> <dir>` | Copies the published artboards and `artboards.json` (`file`, `title`, `width`, `height`, `tradeoff`) into an empty or new folder ([where](#design-folders)) |
| `design capture <id> <dir> <file> [--scroll <P,...> [--screen <px>]]` | Writes `NN-name.png` beside `<dir>/NN-name.html`, at the width and height that `<dir>/artboards.json` gives it, or one screen of it at points of its scroll. See [below](#design-capture) |
| `design publish <id> <dir> [--json]` | Checks the folder ([where](#design-folders)) and replaces what changed. See rules below |
| `design change <id> <file>... [--add] [--json]` | Opens those artboards for one change and keeps their current version as the previous one. `--add` lets the next publish that changes something add one new artboard (up to 6 total); that publish uses it up whether it adds one or not |
| `design undo <id> <file> [--json]` | Swaps an artboard with its previous version: content, title, size and trade-off. `version` goes up |
| `design choose <id> <file> [--json]` / `design choose <id> --none [--json]` | Chooses an artboard or clears the choice, recording an answer |
| `design wait [<id>...] [--timeout <SECONDS>] [--json]` | Waits until there are unread answers, prints them (indenting lines after the first) and then marks them as read. With no ID, watches any design with unread answers. Exits 0 with answers, 3 on timeout. See [below](#answers-and-design-wait) |
| `design done <id> [--json]` / `design open <id> [--json]` | Marks a design as finished or active again without deleting any files |

```sh
vesapa-galaxy design new login-new --project atlas-api --brief "Three login layouts"
vesapa-galaxy design assign login-new login-designer   # `spawn --design` does it
vesapa-galaxy design publish login-new ./work-dir
vesapa-galaxy design choose login-new 02-compact.html
vesapa-galaxy design wait login-new --timeout 30
vesapa-galaxy design change login-new 02-compact.html
vesapa-galaxy design undo login-new 02-compact.html
vesapa-galaxy design done login-new
vesapa-galaxy design open login-new
```

### Answers and `design wait`

An answer is marked as read only after it was printed and flushed. If printing fails (a full disk, a closed pipe), `wait` ends with
code 1 and the answers stay unread. If `wait` is killed or cannot mark them after printing, they come again: the same answer twice is
better than one lost, so whoever reads them must accept a repeat (`#n` tells them apart).

`--timeout` also limits the wait for a design that another command holds: its answers stay unread for a later `wait`, and the other
designs are delivered. After printing, marking may take up to one more second. A damaged design is named in a warning, once, and the
others go on; when every ID given is damaged, `wait` fails.

### `design capture`

It runs the scan of `publish` on the file and only then starts `chromium`, headless, without network, with a temporary profile
that it deletes, for at most 30 seconds; its whole process group is ended. It opens a copy of the checked bytes, so the file
has to be complete in itself. No option may follow its arguments but `--scroll` and `--screen` (`--config-dir` and the like go
before `design`).

`--scroll 0,25,50,75,100` takes instead a picture of one screen at each of those points, as `NN-name.scroll-0.png` and so on:
how the page looks in *Recorrer* ([proposals that move](map.md#proposals-that-move-with-the-scroll)). The screen is as wide as
the artboard and `--screen` px tall (900; from 200 to 3000). The points are percents of the distance that can be scrolled, at
most 11. The command line of `chromium` cannot scroll, so it is told what to do through its DevTools pipe (`--remote-debugging-pipe`,
no port), with the scripts of the page turned off. `sh` has to be in the `PATH`. Without
`chromium` in the `PATH` it says so; `VESAPA_GALAXY_CHROMIUM_BIN` names another program. Who may use it, and in which folders,
is as for `checkout`. `publish` ignores the `NN-name.png` and `NN-name.scroll-P.png` files of the folder.

### Design folders

The folder given to `checkout`, `capture` or `publish` cannot be reached through a symbolic link, in the folder itself or in any of its
parents, with or without a slash at the end. It cannot be inside the brain or the data folder either, except:

- a run may use its own run folder, `<data>/runs/<run>/`;
- Central and the user may `publish` (which only reads) from any run folder, but `checkout` into none.

### What `design publish` checks

It refuses without changing anything when:

- the design does not exist, is not active, or the calling run is not its assigned designer;
- after the first publish, a file is new (without `--add`), renamed or missing — the error names the published file to edit in place;
- an artboard that is not in `open_for_change` differs from the published one;
- an entry in the folder is a symbolic link, not a regular file, not `artboards.json`, `NN-name.html` or a capture `NN-name.png` or `NN-name.scroll-P.png` (which are ignored), or an artboard exceeds 512 KiB; `artboards.json` lacks a required field, has fewer than 1 or more than 6 entries, or a width is outside `200..=4000` or a height outside `200..=12000` (a long page goes whole, as it scrolls);
- an artboard contains `<script`, `<iframe`, `<object`, `<embed`, `<link`, `<base`, `<frame`, `<frameset`, `<portal` or `<fencedframe`, or a `<meta` with `http-equiv` before its next `>`. These are looked for in the raw text, in any case, so also inside comments, `title`, `textarea`, `style` or quotes. The name has to end there (a space or new line, `/`, `>` or the end of the file): `<linear` and `<basefont` are allowed. To show one as text, write `&lt;link`;
- an artboard has an `href` or `xlink:href` that is not empty and does not start with `#`, a `src`, `poster` or `srcset` that does not start with `data:`, or an SVG `attributeName` that names an `href` (or has a `&`). Nothing is decoded and nothing may stand before, and these are looked for in the raw text, so also inside comments. To show one as text, write `href&#61;`;
- an artboard contains an `on...=` attribute, or a network reference (`http:`, `https:`, `//`) in CSS `url()` or CSS `@import` (`xmlns` attributes and URLs in plain text are allowed).

When `publish` succeeds, changed artboards increment `version`, update `changed_at`, and leave `open_for_change`. If the chosen artboard changed, `chosen` becomes `null`. Publishing identical files changes nothing and says so.

## accounts

Antigravity (`agy`) keeps one login for each user. These commands create more, each one isolated in its own folder. How it works is in
[architecture.md](architecture.md#isolated-agy-accounts). Each person must follow the terms of their provider.

### accounts add

```sh
vesapa-galaxy accounts add work-1
```

Creates the folder and runs `agy acp --login` for you to log in. If the login fails, the folder is deleted.

| Argument or option | Meaning |
|---|---|
| `<NAME>` | Name of the account, with the same rules as a run. It cannot be `default` or `auto` |
| `--no-login` | Creates the folder without logging in |
| `--agy-bin <bin>` | Another program for `agy` |

The first time that an account is used, `agy` asks some questions. Until they are answered, `accounts usage` says `setup pending` and `--account auto` skips it. To answer them, start a run with that
account and use `hc attach`.

### accounts list

```text
$ vesapa-galaxy accounts list
NAME     KIND      TOKEN    HOME
default  system    keyring  ~
work-1   isolated  yes      /state/agy-accounts/work-1
```

`--json` gives a list with `name`, `kind`, `home` and `has_token`.

### accounts usage

Asks every account how much quota it has left, all at the same time.

| Option | Meaning |
|---|---|
| `--account <name>` | Only one account |
| `--json` | JSON output |
| `--agy-bin <bin>` | Another program for `agy` |

```json
[
  {
    "name": "default",
    "kind": "system",
    "gemini_5h": { "remaining_fraction": 0.5, "reset_time": "2026-12-17T22:00:00Z" },
    "gemini_weekly": { "remaining_fraction": 0.75, "reset_time": "2026-12-20T00:00:00Z" },
    "third_party_5h": null,
    "third_party_weekly": null,
    "setup_pending": false,
    "error": null
  }
]
```

`remaining_fraction` goes from 0 to 1. The `third_party` fields are for models that are not Gemini. An account that could not be asked has its reason in `error`. Each account has 30 seconds to answer; if one hangs, it becomes an error on that account and the others still count. With several accounts, the table ends with the one that `--account auto`
would choose.

### accounts remove

```sh
vesapa-galaxy accounts remove work-1 --force
```

Deletes the folder of the account. It does not ask for confirmation.

| Argument or option | Meaning |
|---|---|
| `<NAME>` | Name of the account |
| `--force` | Deletes it even if there is a saved login or conversations. Without it, the command refuses |

## config.toml

Lives in the folder of the brain. `brain init` creates it with these values, and they are also the ones used if the file or a line is missing:

```toml
[central]
model = "opus"
effort = "high"       # low, medium, high, xhigh, max, or "" to omit --effort
# autocompact = "auto"
name = "Central"

[defaults]
runtime = "agy"       # agy or claude
role = "worker"       # worker or sub-orchestrator; a verifier needs --reviews, a designer --design
account = "auto"      # auto, default, or an isolated account
# claude_model = "opus"    # model of the children on Claude Code
# claude_effort = "high"   # and their effort: low, medium, high, xhigh or max
# cpus = "0-3"             # the only processors that all the children share
```

`[central]` is for `central`, and `[defaults]` for `spawn`. The options of the command always win. Commenting out `effort` falls back to `"high"`; set `effort = ""` to start Claude Code without `--effort`. An unknown key is an error, so that a typing mistake is noticed. `account` is ignored with Claude Code. Without `claude_model` and `claude_effort`, its children use the model and the effort of your Claude Code settings; `agy` never gets them. With `cpus` every child, and all that it starts (builds, tests, browsers), runs only on those processors and with low priority: together they never take more, however many they are. `lscpu -e` lists them; on a computer with two kinds, the slower ones heat less. It is not used with `--on`, and a child that is already running does not change.

## Environment variables

| Variable | Replaces |
|---|---|
| `VESAPA_GALAXY_CONFIG_DIR` | `--config-dir` |
| `VESAPA_GALAXY_DATA_DIR` | `--data-dir` |
| `VESAPA_GALAXY_HC_BIN` | `--hc-bin` |
| `VESAPA_GALAXY_AGY_BIN` | `--agy-bin` |
| `VESAPA_GALAXY_CLAUDE_BIN` | `--claude-bin` |
| `VESAPA_GALAXY_HERDR_APP_BIN` | `--herdr-app-bin` |
| `VESAPA_GALAXY_HYPRCTL_BIN` | `--hyprctl-bin` |
| `VESAPA_GALAXY_WEBAPP_BIN` | `--webapp-bin` |
| `VESAPA_GALAXY_XDG_OPEN_BIN` | `--xdg-open-bin` |
| `VESAPA_GALAXY_TRUST_WAIT_MS` | How long `spawn` waits for the question of `agy` about trust. Default: 4000. With 0 it does not wait |

Others that it reads: `HC_TERMINAL_ID`, set by `hc`, to know who is calling; `VESAPA_GALAXY_REAL_HOME`, set by `spawn` for isolated accounts; `CLAUDE_CONFIG_DIR`, to find the last order of Central; and `XDG_CONFIG_HOME` and `XDG_DATA_HOME`.

The times of the map server, `design wait`, and external calls can be changed for tests, in milliseconds: `VESAPA_GALAXY_MAP_IDLE_MS`, `VESAPA_GALAXY_MAP_STARTUP_MS`, `VESAPA_GALAXY_MAP_DEBOUNCE_MS`, `VESAPA_GALAXY_MAP_POLL_MS`, `VESAPA_GALAXY_MAP_HEARTBEAT_MS`, `VESAPA_GALAXY_MAP_RETRY_MS`, `VESAPA_GALAXY_MAP_REQ_TIMEOUT_MS`, `VESAPA_GALAXY_MAP_SNAPSHOT_TIMEOUT_MS`, `VESAPA_GALAXY_DESIGN_WAIT_POLL_MS`, `VESAPA_GALAXY_CAPTURE_TIMEOUT_MS`, `VESAPA_GALAXY_HC_TIMEOUT_MS`, `VESAPA_GALAXY_HC_SEND_TIMEOUT_MS`, `VESAPA_GALAXY_AGY_USAGE_TIMEOUT_MS` and `VESAPA_GALAXY_HERDR_APP_TIMEOUT_MS`.
