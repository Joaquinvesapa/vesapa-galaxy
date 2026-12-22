# Commands

Every command, its options, examples and JSON outputs. `vesapa-galaxy <command> --help` prints the same options.

The examples use invented names. In the JSON outputs, the paths are shortened: `/work` stands for the folder of your projects, `/brain` for
`~/.config/vesapa-galaxy`, and `/state` for `~/.local/share/vesapa-galaxy`. Real outputs have absolute paths.

| Command | What it does |
|---|---|
| [`brain`](#brain) | Creates, inspects and saves the notes: `init`, `add-project`, `status`, `save` |
| [`central`](#central) | Starts Central |
| [`spawn`](#spawn) | Starts a worker, a leader or a verifier |
| [`ls`](#ls) | Lists the runs |
| [`status`](#status) | Shows one run in detail |
| [`read`](#read) | Prints the report, the learnings or the screen of a run |
| [`send`](#send) | Sends a message to a run |
| [`close`](#close) | Ends a run and cleans up |
| [`task`](#task) | Keeps the log of a request: `new`, `approve`, `status`, `done` |
| [`check`](#check) | Proves what a run did, on its commit and in a clean copy |
| [`land`](#land) | Merges a proven run, if the merge passes the checks too |
| [`map`](#map) | Opens the live map |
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

The commands end with code 0 if they went well and 1 if there was an error, which is printed as `Error: ...`. Wrong options end with code 2.

When a run calls these commands from its own terminal, some are limited. See [safety.md](safety.md#who-may-touch-what).

## brain

### brain init

Creates `config.toml`, `ORCHESTRATOR.md`, the two templates and the folder `projects/`. Files that already exist stay as they are.

```sh
vesapa-galaxy brain init
```

| Option | Meaning |
|---|---|
| `--force` | Overwrites `config.toml`, `ORCHESTRATOR.md` and the templates with the built-in ones. Your changes to them stay only in the [history](#brain-save). The notes of the projects are not touched |
| `--json` | Output: `config_dir`, `created` and `skipped`, the last two as lists of paths |

### brain add-project

Creates the three files of a project: its notes, its inbox of learnings and its open items. They come almost empty, with the titles to fill in.

```sh
vesapa-galaxy brain add-project atlas-api --repo ~/work/atlas-api
```

| Argument or option | Meaning |
|---|---|
| `<NAME>` | Name of the project. Use the name of the folder of the repository: that is where `close` looks for the inbox |
| `--repo <path>` | Path that is written in the notes |
| `--force` | Overwrites the three files |
| `--json` | Output: `project`, `projects_dir`, `created` and `skipped` |

A project does not have to be added to be used. The first `close` with learnings creates its inbox.

### brain status

Shows which files there are, their size, and what is pending.

```text
$ vesapa-galaxy brain status
Brain: /brain
  config.toml:              present
  ORCHESTRATOR.md:          present (10685 bytes, ~2672 tokens)
  templates/worker.md:      present
  templates/sub-orch...md:  present
  Central cache footprint:  ~2779 tokens (ORCHESTRATOR.md + main projects/*.md)

PROJECT    MAIN.MD  MAIN_BYTES  EST_TOKENS  LEARNINGS  OPEN_ITEMS
atlas-api  yes             427         107          0           0
```

The tokens are an estimate: one for every four characters. Learnings are counted by their `##` titles, and open items by their lines that start with `- `.

With `--json`:

```json
{
  "config_dir": "/brain",
  "has_config_toml": true,
  "has_orchestrator_md": true,
  "orchestrator_bytes": 10685,
  "orchestrator_est_tokens": 2672,
  "has_worker_template": true,
  "has_sub_orchestrator_template": true,
  "projects": [
    {
      "name": "atlas-api",
      "has_main_md": true,
      "main_bytes": 427,
      "main_est_tokens": 107,
      "learnings_entries": 0,
      "learnings_bytes": 206,
      "open_items": 0,
      "open_bytes": 192
    }
  ],
  "total_est_tokens": 2779
}
```

### brain save

Commits what changed in the notes to a Git repository in the folder of the brain. It is only on your computer: **nothing is pushed**.

```sh
vesapa-galaxy brain save -m "The port of atlas-api"
git -C ~/.config/vesapa-galaxy log --stat        # look back
```

| Option | Meaning |
|---|---|
| `-m`, `--message <text>` | What changed. Default: `Update the notes` |
| `--json` | Output: `config_dir`, `commit` (`null` if nothing had changed) and `files` |

The first time, it creates the repository. These commands also save, so what you or Central edited by hand is not left out for long: `brain init`, `brain add-project`, `central`, `close` with
learnings, and those that write a `--private` log. If the history has a problem, they only give a warning.

- **It takes** the `.md` files of any folder, `config.toml`, and the settings of the private logs. **It takes nothing else**, such as an old `token` or a lock. A file that you add with `git add` and commit by hand is yours to keep up to date.
- The commits are not signed, and have the name `vesapa-galaxy`, not yours.
- If the folder is inside a larger repository, it does nothing there: commit the notes in that one.
- The folder of the brain is not a project: `spawn` and `task` refuse it.

## central

Starts Claude Code in the folder of the brain, with the instructions of Central and an index of your projects.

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

# The same, in a project with task logs: the instructions come from the log
vesapa-galaxy spawn --name login-flow --repo ~/work/atlas-api --task-ref login-flow#T1
vesapa-galaxy spawn --name login-flow-check --repo ~/work/atlas-api --reviews login-flow
```

| Option | Meaning |
|---|---|
| `--name <slug>` | Required. Name of the run: 1 to 32 lowercase letters, digits, `-` or `_`, starting with a letter or a digit |
| `--repo <path>` | Required. The repository, a folder inside it, or one of its worktrees |
| `--task <text>` | The task. Either this or `--task-file` is required, except with `--task-ref`, where it only adds notes for a worker |
| `--task-file <path>` | File with the task |
| `--runtime <agy or claude>` | Which agent. Default: `[defaults].runtime` |
| `--role <worker or sub-orchestrator>` | Worker or leader. Default: `[defaults].role` |
| `--account <name>` | Account of `agy`: `default`, `auto`, or an isolated one. Default: `[defaults].account`. Not with `--runtime claude` |
| `--model <model>` | Model, passed to the agent as it is |
| `--effort <level>` | Reasoning effort, passed as it is: `low`, `medium`, `high`, `xhigh` or `max` |
| `--mode <mode>` | Permission mode, such as `accept-edits`, `auto` or `plan`. For Claude Code, `accept-edits` is translated to its own name |
| `--base-ref <ref>` | Where the branch starts. Default: the commit that `--repo` is on, or the branch of the reviewed run |
| `--reviews <slug>` | Makes it the verifier of that run. Only for workers |
| `--task-ref <task>[#<slice>]` | The approved [task](#task) it works on, or one of its slices. Required in projects with `galaxy/config.toml`, except for the children of a leader, which cannot use it. For a verifier, the default is the task of the run it judges |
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
  learnings: /state/runs/login-flow/learnings.md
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
  "learnings_file": "/state/runs/login-flow/learnings.md",
  "tmp_dir": "/state/runs/login-flow/tmp",
  "auto_trusted": true
}
```

**With `--task-ref`**, the prompt has the request, the criteria of that part, the expected files, what is out of scope, the decisions and how the work will be proven. `meta.json` also gets
`task_ref`. It cannot be combined with `--on`. For a verifier, see [Verdicts](#verdicts).

**Claude Code and trust.** If Claude Code has never been opened in the repository, `spawn` refuses. Run `claude` there once, accept the question, exit, and spawn again.

## ls

Lists the runs with a live terminal.

```text
$ vesapa-galaxy ls
SLUG        RUNTIME  ACCOUNT  ROLE    STATE  STATUS   BRANCH          REPORT  LEARNINGS
csv-import  claude   -        worker  live   working  orq/csv-import  no      no
login-flow  agy      default  worker  live   done     orq/login-flow  yes     yes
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
    "has_learnings": true,
    "closed_at": null
  }
]
```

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
  learnings.md: present (96 bytes) — /state/runs/login-flow/learnings.md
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
  "report": { "path": "/state/runs/login-flow/report.md", "exists": true, "bytes": 812 },
  "learnings": { "path": "/state/runs/login-flow/learnings.md", "exists": true, "bytes": 96 }
}
```

`meta`, `hc` and `git` are `null` when there is no metadata, terminal or worktree.

## read

Prints the report of a run. If there is none yet, the last lines of its screen.

```sh
vesapa-galaxy read login-flow
vesapa-galaxy read login-flow --learnings
vesapa-galaxy read login-flow --screen --lines 200
```

| Argument or option | Meaning |
|---|---|
| `<SLUG>` | Name of the run |
| `--report` | Only the report. An error if there is none |
| `--learnings` | What it learned. An error if there is none, also after closing, when it has moved to the inbox |
| `--screen` | The screen of the terminal |
| `--lines <n>` | Lines of the screen. Default: 100 |
| `--hc-bin <bin>` | Another program for `hc` |

Only one of `--report`, `--learnings` and `--screen` at a time.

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

Keeps what the run learned, cleans its `tmp/`, ends its terminal and removes its worktree. The branch stays. Before touching anything it checks that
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
  learnings: captured -> /brain/projects/atlas-api.learnings.md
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
  "learnings_captured": true,
  "learnings_target": "/brain/projects/atlas-api.learnings.md",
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

`kept_repositories` lists the Git repositories found in `tmp/`, which are left whole.

## task

Keeps the log of a request in its repository, in `galaxy/tasks/<name>.md`: what was asked, what has to be true, and what was decided. It always
uses the main checkout, also when it is called from a worktree, so closing a worktree cannot lose it. Runs may only use `status`.

This part only keeps the log. [`check`](#check) runs the commands of the criteria, and [`land`](#land) merges what is proven.

```sh
vesapa-galaxy task new login-flow --size medium --risk security --request "I want the session to expire every day"
# write the criteria and the slices at the top of the file, then:
vesapa-galaxy task approve login-flow --quote "Go ahead"
vesapa-galaxy task status
vesapa-galaxy task done login-flow
```

| Command | What it does |
|---|---|
| `task new <NAME>` | Writes the file, without committing it. The top has commented examples of a criterion and a slice |
| `task approve <NAME>` | Checks the file, freezes its criteria and commits it |
| `task status [NAME]` | Lists the open logs, or shows one, also archived |
| `task done <NAME>` | Moves an approved log to `galaxy/archive/` and commits it |

| Option | Meaning |
|---|---|
| `--repo <dir>` | Repository, or any of its worktrees. Default: the current folder |
| `--request <text>` | `new`: the request, in the words of the user. Required |
| `--size <size>` | `new`: `small` (default), `medium` or `large` |
| `--risk <text>` | `new`: a risk of the task. Can be repeated |
| `--private` | `new`: keeps the log in `~/.config/vesapa-galaxy/tasks/`, for repositories that are not yours. It is only in the [history of the notes](#brain-save) |
| `--run <slug> --accept <id>` | `approve`: approves what the last check of that run left waiting for the user, such as `E1`, `C3`, `V1` or `R1`. `--accept` can be repeated. Needs `--quote` |
| `--quote <text>` | `approve`: the answer of the user. Required for medium, large or risky tasks, and for any change after the first approval |
| `--json` | JSON output. In `status`, an object with `tasks` and `unproven` |
| `--hc-bin <bin>` | `new`, `approve` and `done`: another program for `hc` |

A task is `draft` until it is approved, `approved`, `changed` if its criteria, slices, size or risks are not the approved ones, or `archived`. The text
below the criteria can change at any time. Each commit takes only the log, on the current branch of the main checkout. If it fails, the log stays as it was.

`vesapa-galaxy` cannot know if a quote is true: Central writes it. It stays in the log, where you can read it. **Do not write secrets in a log**: it is
committed with the project.

`task status <NAME>` also shows what was proven by each run, if it is still valid, and what landed. `task done` writes it in the section `## Proof`.

**What reached the branch without proof.** `task status` also lists the commits in the branch of the main checkout that `land` did not put there: a merge by hand, a commit of yours, or a change of
`galaxy/config.toml`. It looks from the commit that added that file. It leaves out the commits of the logs, and what is already in a remote branch that this repository knows, because every push is approved by the user. It is only a
warning. A `git pull` that makes a merge appears too, because nobody checked that merge. A rebase after landing gives the commits another number, so they appear in the list.

## check

Proves what a run did. It takes the last commit of its branch, puts it in a clean copy of the repository, runs the criteria of the task there, and looks at
what changed. What the worker says in its report does not count, and neither do its uncommitted files. Runs may not use it.

```sh
vesapa-galaxy check login-flow                              # the task it was started for
vesapa-galaxy check old-run --task-ref login-flow#T1        # a run that was started without one
vesapa-galaxy task approve login-flow --run login-flow --accept E1 --quote "Yes, keep that file"
```

| Option | Meaning |
|---|---|
| `--task-ref <task>[#<slice>]` | The approved task that the run works on, or one of its slices. Only needed if it was started without one |
| `--json` | JSON output |
| `--hc-bin <bin>` | Another program for `hc` |

It ends with code 0 only if everything is proven. The other states end with code 1, also when nothing failed:

| State | Meaning |
|---|---|
| `proven` | All its criteria and the checks of the project passed, and nothing waits |
| `failed` | A command failed, a verifier failed a criterion, a new test proves nothing, or the run changed `galaxy/` |
| `expired` | There are newer commits, or the criteria or the configuration changed. Run it again: what is still valid is not repeated |
| `waits for user` | A `human` criterion, something found in the changes, a serious finding of a verifier, or another round |
| `needs review` | A `review` criterion, a risk, a verifier that has not answered, or a test that could not be tried on the old code. Start a verifier with `spawn --reviews` |

**What waits for the user:** files that no slice names, new dependencies, removed, renamed or skipped tests, and changes in CI, in a `Makefile` or in the scripts of `package.json`. The
approval of a file is for that run, and stays in later commits. The approval of a `human` criterion is only for the commit that the user saw.

**The new tests on the old code.** With `fails_before = true`, the new test files are put on the code from before the change, and the command has to fail there. If
it passes, the test would pass without the work, and the criterion fails. The tests have to be in files of their own. If the change also has tests inside files with code, as in many Rust
projects, and the command is not a `cargo test` that names its files (`cargo test --test session`), or the command does not look like one that runs tests, or it uses a changed file that does not look like a test, or the change
touches a dependency file, a `Makefile` or a script that may run the tests, it says `needs review`. A failure there may also be a compilation error, so it does not prove that the test is good.

**Between commands.** Each one starts with the files of the commit and a new `.git`. What the setup and the earlier commands built stays until the next check, so a command can use what
another one built.

Removed and skipped tests are recognized by their usual forms in Rust, Python, JavaScript, TypeScript, Go, Java, Kotlin, Ruby, PHP, C# and Dart. In other languages only a deleted test file is
noticed.

**Unsteady commands.** A command that failed on a commit has to pass twice in a row on that same commit.

### Verdicts

A verifier of a run with a task starts from the commit that was checked, once that check has not failed. It gets the request, what is out of scope and the criteria, except the `human` ones. It gets
nothing else: `--task`, `--task-file` and `--base-ref` are refused, and it is told not to read the report of the worker. It writes `verdict.json` in its folder:

```json
{
  "commit": "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
  "criteria": [
    { "id": "C1", "result": "pass", "evidence": "tests/session.rs:12 covers both sides of the limit" }
  ],
  "findings": [{ "severity": "other", "text": "The name of the function is vague" }]
}
```

`result` is `pass`, `fail` or `not-checked`, and `severity` is `security`, `data-loss` or `other`. A verdict that leaves out a criterion, adds one or has no evidence cannot be used, and the verifier can
correct it while it is open. `check` reads the verdicts, and so does `close` for a verifier that ends. Once read, a verdict does not change.

**Run `check` before you send a failed work back to its worker.** Until the verdict is read, a change in the worktree or the branch of the worker voids it.

- **It is void if something changed while the verifier worked:** the files, the commit or the branch of its worktree or of the run it judges. New files count, and ignored ones do not. See [safety.md](safety.md#verifiers).
- **It is about one commit and the exact text of each criterion.** A failure stays for that commit, whatever another verifier says.
- **With a risk**, every criterion for a verifier has to pass. So each slice of such a task needs one that is not `human`, and `task approve` asks for it.
- **While a verifier has not answered**, its run is not `proven`, even if another one approved it. Close it if it is not needed.
- **Rounds.** After three commits that a verifier failed (the first one and two corrections), `R1` waits for the user, and no other verifier starts until they approve another round.
- **Findings.** `other` is only noted. `security` and `data-loss` wait for the user as `V1`, `V2`..., also in later commits.

### galaxy/config.toml

A project joins by having this file, committed in the main checkout. From then on, `spawn` asks for `--task-ref`. For a `--private` task it is `config.toml` in the folder of the private logs of that repository.

```toml
setup = "npm ci"                  # optional: once, before the commands
time_limit_minutes = 30           # for each command
keep = ["node_modules/"]          # ignored files that stay between checks, to go faster
risky_paths = ["src/auth/"]       # a change here needs a verifier

[[checks]]                        # for every task
name = "tests"
run = "npm test"
```

`keep` uses the patterns of `.gitignore`. Paths in `risky_paths` and in the `files` of a slice can be a file, a folder or a pattern such as `src/**/*.ts`.
**Keep only what the tools rebuild by themselves**, such as `target/`: something old that stays could make a test pass.

The commands run with `sh`, as you, with your permissions. They are not in a sandbox.

## land

Merges the branch of a run in the branch of the main checkout, and only if it is proven. Runs may not use it, and there is no option to skip a proof.

```sh
vesapa-galaxy land login-flow
```

1. It needs a `proven` check of the last commit of the run. It reads the verdicts that are ready, but does not repeat the check.
2. It makes the merge as a commit that is in no branch, without touching your files. If there is a conflict, it says in which files, and nothing changes.
3. It runs the commands of the criteria and of the project **on that merge**, in the clean copy that `check` uses. Two changes that are fine apart can break each other.
4. If they pass, it moves the branch to that exact commit, and writes and commits the log. If they fail, the branch stays where it was.

| Option | Meaning |
|---|---|
| `--task-ref <task>[#<slice>]` | Only needed if the run was started without a task |
| `--json` | JSON output |
| `--hc-bin <bin>` | Another program for `hc` |

It ends with code 0 only if the run landed. **It never pushes.** It uses the branch that is checked out in the main checkout, whatever its name, and says which one it is.

- **Your uncommitted files stay as they are**, staged or not. If the merge needs to write one of them, also one that Git ignores, it refuses. Move it and run `land` again: the checks that passed are not repeated.
- **If something moves while the checks run**, such as the branch, the run or the criteria, nothing is merged. Run it again.
- **A command that failed on a merge of the same work** has to pass twice in a row the next time. The `setup` does not: it only prepares the copy.
- **Ctrl+C while the branch moves** ends `land`, but Git finishes. Run `land` again to write the log. If Git itself is killed there, the branch does not move, but some files may stay changed: undo them with Git.
- **If Git fails halfway**, for example because of a filter, a folder without permission or a lock of the branch, the branch does not move, but some files may be written already. `land` does not undo them alone: it says which command does.
- **Git has no terminal while the branch moves**, so a filter or a `post-merge` hook that asks something there fails instead of waiting. What they say is in the notes.
- **If only the log could not be written**, for example because of a hook or Ctrl+C, the merge stays. Run `land` again to write it.
- Your merge strategy (`pull.twohead`, `mergeOptions`) is not used. With `commit.gpgSign`, the merge is signed. The hooks `pre-merge-commit` and `commit-msg` do not run for it; `post-merge` and the ones of the commit of the log do.

It needs Git 2.38 or newer.

## map

Opens the live map, or brings its window to the front. Its drawings are in [map.md](map.md).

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

- `state` of a worker is `working`, `needs`, `error`, `review` or `stopped`. What each one means is in [map.md](map.md#the-state).
- `ask` says what it needs, in the words of the agent: `permission`, `question`, `auth`, or something else.
- `planet` and `alias` are `null` until the map has been opened and has given them names.
- `closed` has the last 48 hours. The page shows only those of today.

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
role = "worker"       # worker or sub-orchestrator
account = "auto"      # auto, default, or an isolated account
```

`[central]` is for `central`, and `[defaults]` for `spawn`. The options of the command always win. Commenting out `effort` falls back to `"high"`; set `effort = ""` to start Claude Code without `--effort`. An unknown key is an error, so that a typing mistake is noticed. `account` is ignored with Claude Code.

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

The times of the map server and external calls can be changed for tests, in milliseconds: `VESAPA_GALAXY_MAP_IDLE_MS`, `VESAPA_GALAXY_MAP_STARTUP_MS`, `VESAPA_GALAXY_MAP_DEBOUNCE_MS`, `VESAPA_GALAXY_MAP_POLL_MS`, `VESAPA_GALAXY_MAP_HEARTBEAT_MS`, `VESAPA_GALAXY_MAP_RETRY_MS`, `VESAPA_GALAXY_MAP_REQ_TIMEOUT_MS`, `VESAPA_GALAXY_MAP_SNAPSHOT_TIMEOUT_MS`, `VESAPA_GALAXY_HC_TIMEOUT_MS`, `VESAPA_GALAXY_HC_SEND_TIMEOUT_MS`, `VESAPA_GALAXY_AGY_USAGE_TIMEOUT_MS` and `VESAPA_GALAXY_HERDR_APP_TIMEOUT_MS`.
