# Modules

Every file of `src/`: what it owns, how it works inside, what it refuses, who uses it and which tests cover it. Read
[architecture.md](architecture.md) first for the general picture.

- [Who calls whom](#who-calls-whom)
- [main.rs and lib.rs](#mainrs-and-librs)
- [paths.rs](#pathsrs)
- [hc.rs](#hcrs)
- [worktree.rs](#worktreers)
- [guard.rs](#guardrs)
- [accounts.rs](#accountsrs)
- [brain.rs](#brainrs)
- [notes.rs](#notesrs)
- [central.rs](#centralrs)
- [spawn.rs](#spawnrs)
- [lifecycle.rs](#lifecyclers)
- [tasks.rs](#tasksrs)
- [check.rs, proof.rs and changes.rs](#checkrs-proofrs-and-changesrs)
- [review.rs](#reviewrs)
- [land.rs](#landrs)
- [The map](#the-map)

## Who calls whom

```mermaid
flowchart TB
    main["main.rs"]
    central["central.rs"]
    spawn["spawn.rs"]
    life["lifecycle.rs"]
    tasks["tasks.rs"]
    check["check.rs"]
    proof["proof.rs"]
    changes["changes.rs"]
    review["review.rs"]
    land["land.rs"]
    map["map/"]
    accounts["accounts.rs"]
    brain["brain.rs"]
    notes["notes.rs"]
    guard["guard.rs"]
    worktree["worktree.rs"]
    hc["hc.rs"]

    main --> central
    main --> spawn
    main --> life
    main --> tasks
    main --> check
    main --> land
    main --> map
    main --> accounts
    main --> brain
    main --> notes
    central --> brain
    central --> notes
    spawn --> notes
    tasks --> notes
    notes --> guard
    notes --> worktree
    spawn --> accounts
    spawn --> brain
    spawn --> guard
    spawn --> worktree
    life --> guard
    life --> worktree
    tasks --> guard
    tasks --> worktree
    tasks --> proof
    land --> check
    land --> tasks
    land --> proof
    land --> review
    land --> worktree
    check --> tasks
    check --> proof
    check --> changes
    check --> review
    spawn --> review
    life --> review
    proof --> review
    review --> tasks
    review --> worktree
    check --> guard
    check --> worktree
    changes --> worktree
    guard --> hc
    map --> hc
```

To keep it readable, the diagram leaves out some arrows: everyone uses `paths.rs`; `spawn.rs` and `lifecycle.rs` also use `hc.rs` directly; and
`lifecycle.rs`, `guard.rs`, `brain.rs`, `tasks.rs`, `check.rs`, `land.rs` and `map/` take a few shared types and helpers from `spawn.rs`, such as `RunMeta`.

Some rules hold in every file:

- Errors use `anyhow`, with the path or the command that failed in the message.
- Everything is validated before the first change.
- Symbolic links are refused in the places that the program owns.
- Files that matter are written to a temporary name and then renamed, so nobody reads half a file.

## main.rs and lib.rs

**Owns** the command line. `Cli` and `Commands` describe the commands with `clap`, and each `handle_*` function calls its module and prints the
result, as text or as JSON. `lib.rs` only declares the modules. `guard` and `worktree` are private to the crate.

**How it works.** `run` works out the folders once, in a `Paths`, and passes it to everyone. Any error is printed as `Error: ...` and ends with code 1. The
exception is `central --here`, which ends with the code of `claude`.

**Tests:** `tests/cli_smoke.rs` checks the help, the version and the options of each command.

## paths.rs

**Owns** where everything is, and which names are valid.

- `Paths`: the real home, the folder of the brain and the folder of the state, with a function for each place, such as `run_dir`, `locks_dir` or `map_names_file`.
- `Paths::resolve`: an explicit option wins, then `XDG_CONFIG_HOME` or `XDG_DATA_HOME`, then the usual place in the home folder.
- `validate_slug`: 1 to 32 characters, lowercase letters, digits, `-` and `_`, starting with a letter or a digit.
- `validate_account_name`: the same, and it cannot be `default` or `auto`.

**The real home.** An isolated `agy` agent has a different `HOME`. So `VESAPA_GALAXY_REAL_HOME` wins over `HOME`, but only if it is an absolute path to a folder that exists.

**Refuses** names that could leave their folder, such as `../x`.

**Used by** all the others. **Tests:** in the same file, and `test_m6_real_home_is_treated_exactly_like_home` in `tests/guards.rs`.

## hc.rs

**Owns** the conversation with `hc`. Apart from the map server, which keeps its own `hc events` open, no other file runs `hc`.

- `HcClient`: one function for each subcommand: `run_bg`, `ls`, `get`, `keys`, `send`, `read`, `kill`, `rm` and `events_snapshot`.
- `HcRunSpec`, `HcTerminalSummary` and `HcTerminalDetail`: what is sent to start a terminal, and what comes back from `ls` and `get`.
- `HcEventTerminal`: a terminal in `hc events`, on purpose without the arguments of its process, which contain the prompts.
- `HcNotFound` and `is_not_found`: the only answer that means "that terminal does not exist".

**How it works.**

- Every `hc` call has a deadline and kills the process if it does not answer: ten seconds for `ls`, `get`, `read`, `keys`, `kill` and `rm`; fifteen seconds for `run --bg`; and five minutes for `send`, which may wait for you to finish writing a draft (its timeout error warns that the text may still arrive).
- `events_snapshot` reads only the first line of `hc events`, which is the complete state, and ends the process.
- It accepts the real differences between subcommands: a missing name is `null` in `get` and absent in `ls`, and the status is an object in one and a text in the other.

**Refuses** to take a strange answer as an empty list. If `ls` answers without `terminals`, it is an error.

**Used by** `guard.rs`, `spawn.rs`, `lifecycle.rs` and `map/`. **Tests:** in the same file; `test_m1_*`, `test_m8_*` and `test_l3_*` in `tests/guards.rs`; and the first ones in `tests/map.rs`.

## worktree.rs

**Owns** the questions that `spawn` and `close` ask Git, and what they look for on disk.

| Function | Question |
|---|---|
| `main_checkout` | Which is the main checkout, when this is a linked worktree or a submodule? |
| `resolve_commit` | Which commit is this, seen from that folder? |
| `list_worktrees` | Which worktrees does the repository have? |
| `dirty_count` | How many uncommitted files are there, whatever the settings of the user? |
| `unsaved_commits` | Which commits would be lost, because no branch, tag or remote has them? |
| `has_submodules` | Will Git ask for force to remove it? |
| `scan` | Are there other repositories inside, or folders that cannot be emptied? |
| `pinned_by_parent` | Does the folder that contains it let it go? |
| `remove` | Removes one worktree, and only that one |
| `quote` | Writes a path so that it can be pasted in a shell |

**How it works.** It runs `git` and reads outputs separated by zero bytes, because a path can contain a line break. `unsaved_commits` looks at `HEAD` and also at what Git keeps during
a rebase, a merge, a cherry-pick, a revert or a bisect. `scan` goes through every folder, ignored ones included, without following links, and recognizes bare repositories by what they have inside. Permissions are asked
of the system (`eaccess`), so groups and access lists count.

**Used by** `spawn.rs`, `lifecycle.rs` and, for `quote`, `guard.rs`. **Tests:** in the same file, and most of `tests/guards.rs`, with real Git repositories.

## guard.rs

**Owns** who may touch each run, which run is below which, and the locks. The ideas are in [safety.md](safety.md).

- `RunLock`: the lock of a run, with `try_exclusive`, `wait_exclusive` and `wait_shared`, and the one for all the worktrees, `worktrees`.
- `Caller` and `resolve_caller`: who is calling, from `HC_TERMINAL_ID` and the labels of that terminal.
- `check_access` with `Access::Look` or `Access::Act`: may the caller read, or act on, this run?
- `check_run_may_spawn` and `check_task_file`: what a leader may start, and from where.
- `RunTree`: all the runs and all the terminals at one moment. `tie_of_run` and `tie_of_terminal` answer with a `Tie`: `Unrelated`, `Descendant` or `Maybe`, with the reason.
- `run_terminal`: the terminal of a run, only if its name is exact and it has the label `galaxy=1`.
- `is_agent_terminal`: is there an agent there, or a shell that would run a text as a command?

**How it works.** `tie` goes up from a run to its parents. A name is certain. An address is only a guess, because `hc` may have given it to another terminal, so reaching the target through an address gives `Maybe`. `is_descendant`, which decides if a run may touch
another one, accepts only what is certain. Both remember where they have been, so a loop in the metadata does not hang them.

**Refuses** when `hc` cannot say who is calling, when a run acts outside its tree, and when a lock file is a symbolic link.

**Used by** `spawn.rs` and `lifecycle.rs`. The map server uses only `lock_file`. **Tests:** in the same file, and `test_c1_*`, `test_h1_*` to `test_h3_*`, `test_m2_*` and `test_n7_*` in `tests/guards.rs`.

## accounts.rs

**Owns** the isolated `agy` accounts and their quota.

- `add_account`, `list_accounts`, `remove_account` and `query_usage`: the commands.
- `build_isolated_env` and `build_agy_env`: the environment to run `agy` with an account, while keeping your tools.
- `pick_best_account`: the choice of `--account auto`.
- `is_setup_pending`: has `agy` not finished its first questions in that account?

**How it works.** `query_usage` asks all the accounts at the same time, one thread each, with a 30-second limit per account. An account that fails or hangs shows its error and does not stop the others. `pick_best_account` ranks eligible accounts with both five hour and weekly windows ahead of partial single-window accounts, scoring by the lower window and skipping accounts with errors, pending setup, or 0% quota. If the login of a new account
fails and there is no token, its folder is deleted.

**Refuses** reserved, repeated or invalid names, accounts that are symbolic links, and deleting one with a login or conversations without `--force`.

**Used by** `main.rs` and `spawn.rs`. **Tests:** in the same file, and `tests/accounts.rs`, with a stand-in for `agy`.

## brain.rs

**Owns** the folder of the brain: its settings, its notes and the built-in texts.

- `BrainConfig`, `CentralConfig` and `DefaultsConfig`, with `load_config`: the file `config.toml`.
- `init_brain` and `add_project`: create the files. Those that already exist stay as they are, unless `--force` is used.
- `brain_status`: sizes, pending learnings and open items.
- `DEFAULT_ORCHESTRATOR_MD`: the instructions of Central. The templates of the roles are in `spawn.rs`.

**How it works.** It checks all the files first and writes later, so a problem with one does not leave the others half done. Tokens are estimated as one for every four characters. It is a rough figure, not a measure.

**Refuses** unknown keys in `config.toml`, so a typing mistake is noticed, and symbolic links.

**Used by** `main.rs`, `central.rs` and `spawn.rs`. **Tests:** in the same file, and `tests/brain_central.rs`.

## notes.rs

**Owns** the local Git history of the brain.

- `save`: commits what changed. The first time, it creates the repository.
- `save_or_warn`: the same for the commands that write notes on the way to something else. A problem is only a warning.
- `refuse_as_project`: with a history, that folder looks like a project to Git, and it is not one.

**How it works.** It asks Git which files changed among those of a short list of patterns, `KEPT`, and commits exactly those, under a lock and with a time limit for each command. A list of what gets in is safer than a list of what stays out: a private
file that nobody thought of stays out alone. It ignores `GIT_DIR` and the like, so a call from a hook cannot write in another repository.

**Refuses** a `.git` that is a symbolic link, and a folder inside a larger repository.

**Used by** `main.rs`, `central.rs`, `spawn.rs` and `tasks.rs`. **Tests:** `tests/notes.rs`, which also checks that every command named in the instructions exists.

## central.rs

**Owns** starting Central.

- `run_central`: prepares the command and runs it, or only shows it with `--dry-run`.
- `CentralLaunchPlan` and `CentralLaunchResult`: what would be run, and what happened.

**How it works.** It joins `ORCHESTRATOR.md` with an index of the projects and passes both to `claude` with `--append-system-prompt`. The folder is that of the brain, which is also how the map recognizes Central. It opens a tab with
`herdr-app do tab.new` (with a 10-second limit), or uses the current terminal with `--here` or when no window of `herdr-app` is open on this machine.

**Refuses** to start without `ORCHESTRATOR.md`, unless `--init` is used; empty options; and combinations that make no sense, such as `--here` with `--space`.

**Used by** `main.rs`. **Tests:** `tests/brain_central.rs`.

## spawn.rs

**Owns** starting a run. The steps, in order, are in [run-lifecycle.md](run-lifecycle.md#1-spawn).

- `spawn`: the whole process. `SpawnArgs` has its options and `SpawnOutput` its result.
- `RunMeta`: the content of `meta.json`, which other modules also read.
- `RuntimeKind` and `RoleKind`: `agy` or `claude`, `worker` or `sub-orchestrator`.
- `RollbackGuard`: remembers what has been created. If it is dropped before the end, it undoes it.
- `render_prompt`: writes `prompt.md`. `load_role_template` picks the template of the brain or the built-in one.
- `agy_settings_for_child` with `LEADER_AGY_PERMISSION_RULES`: the commands that an `agy` agent may run without asking.
- `check_claude_repo_trust`: does Claude Code already trust this repository?
- `check_slug_is_free`: is the name free, also in old runs with open children?
- `watch_and_auto_trust`: accepts once the question of `agy` about the new folder.
- `write_file_atomic_0600` and `ensure_private_dir`: helpers that other modules also use.

**How it works.** The base commit is resolved to its number before creating anything, and it is always read from the worktree given in `--repo`: there, `HEAD` is the one of the leader and not that of the main checkout. `--settings` of `agy` replaces the saved permissions instead
of adding to them, so the function reads them first and adds its own.

**Refuses** what is listed in [safety.md](safety.md#what-spawn-refuses).

**Used by** `main.rs`. **Tests:** in the same file, with a list of commands that the rules must accept and another one that they must reject; `tests/spawn.rs`; and the races of `tests/guards.rs`.

## lifecycle.rs

**Owns** everything after the start: `ls`, `status`, `read`, `send` and `close`.

- `list_runs`: the terminals with the label `galaxy=1`, completed with `meta.json`. With `--all`, also the runs that are only on disk.
- `status_run`: the terminal, the worktree and the papers of a run, together.
- `read_run` and `send_message`: the report or the screen, and messages.
- `close_run`: the whole close. `CloseResult` says what was done.
- `open_child_blockers`: children and live terminals below the run.
- `nested_checkout_blockers`: other repositories inside its worktree.
- `check_worktree_removable`: everything that Git would refuse later.
- `capture_learnings` and `prune_tmp_dir`: the notes, and the cleaning of `tmp/`.

**How it works.** `close_run` has two halves. The first one only reads and collects reasons to refuse, with the advice for each. The second one acts. In between there is no way back, so the first one asks everything that could stop the second. `save_command` and `refuge` build commands with names that are
free, so that the advice works as written. Removing a terminal from `hc` is tried up to six times, because it may take a moment to end.

**Refuses** what is listed in [safety.md](safety.md#what-close-refuses).

**Used by** `main.rs`. **Tests:** in the same file, `tests/lifecycle.rs`, and almost all of `tests/guards.rs`, which also runs the commands that the messages advise.

## tasks.rs

**Owns** the logs of requests, in `galaxy/tasks/` and `galaxy/archive/` of each repository.

- `Contract`: the part of a log that the program reads, in TOML between two `+++` lines, with its `Criterion` and `Slice`. `parse_log` checks it and says the line of a mistake.
- `TaskRepo`: where the logs of a repository are, and its lock. `commit` commits only the given files.
- `new_task`, `approve_task`, `task_status` and `finish_task`: the four commands.
- `Landing`: a merge made by `land`. They are in `.landed.json`, for the whole repository, and `unproven` lists what reached the branch in another way.

**How it works.** `approve_task` saves a copy of the contract in `tasks/<repository>-<hash of its path>/` of the state folder, and the state of a task comes from comparing both. So an edit of the
file never counts as an approval. If a repository is moved, its open tasks are drafts again.

**Refuses** runs, except to look; symbolic links; a medium, large or risky task, or a change of an approved one, without the words of the user; and to commit without a branch.

**Used by** `main.rs`, `check.rs`, `review.rs` and `land.rs`. **Tests:** in the same file and `tests/tasks.rs`.

## check.rs, proof.rs and changes.rs

**Own** the proof of what a run did.

- `check.rs` runs things. `Subject` is a run with its task and configuration, as they are now. `Checkout` is the copy of the repository in `checks/<repository>/` of the state folder, for one check at a time. `Runner` runs a command there and `run_command` limits its time.
- `changes.rs` compares two commits and lists what the user has to see, as `Finding`. It knows the usual names of tests, dependency files and CI.
- `proof.rs` has `ProjectConfig` (`galaxy/config.toml`), `Proof` (the facts that a check saves) and `evaluate`, which says what those facts are worth now.

**How it works.** A `Proof` has no verdict. `evaluate` works it out each time from the criteria approved now, the configuration and the last commit of the branch, so a change expires only what
depends on it. The copy is a clone without remotes, and not a worktree, so a command run in it cannot move your branches. Its `.git` is made again before each command, and reads the objects of your repository without
hard links to them. Each command has a mark in its environment, and a small watcher, which is a program apart, ends every process with that mark: at the time limit, when the command ends, and if
`vesapa-galaxy` itself dies. Without `/proc`, as in macOS, it ends only the process group.

**Refuse** runs, verifiers, runs on another machine, tasks that are not approved, and projects without configuration.

**Used by** `main.rs` and `land.rs`, and `proof.rs` also by `tasks.rs`. **Tests:** in the same files and `tests/check.rs`.

## review.rs

**Owns** what a run gets from the log of its task, and what a verifier says about it.

- `assign`: called by `spawn`. It finds the task, checks that it can start and writes the instructions, with `worker_text` or `verifier_text`.
- `Verdict`: the content of `verdict.json`. `parse` compares it with what was asked.
- `Review`: a verifier from its start, with the `Snapshot` from before and its `Outcome`. They are kept in `reviews.json`, next to the proof.
- `collect`: reads the verdicts that are ready and voids those with changes. `check` calls it, and `close` through `collect_closing`, after the terminal has ended and before the worktree goes.
- `opinion` and `failed_rounds`: what `proof.rs` needs to say what the verdicts are worth.
- `Limits`: the rules that deny editing, for each agent.

**How it works.** `look` compares a worktree with its commit through an index of its own, because marks such as `assume-unchanged` in the usual one would hide a change. After a verdict is read, only
what belongs to the verifier is compared again: the worker goes on.

**Refuses** what is listed in [safety.md](safety.md#what-spawn-refuses).

**Used by** `spawn.rs`, `lifecycle.rs`, `check.rs`, `proof.rs`, `tasks.rs` and `land.rs`. **Tests:** in the same file and `tests/review.rs`.

## land.rs

**Owns** the merge of a run that is proven.

- `proven`: the last check, only if it still proves the last commit of the run.
- `merge_apart`: makes the merge with `git merge-tree` and `git commit-tree`, which touch no branch, index or file.
- `Attempt`: that merge and how its commands ended, in `landing.json`, next to the proof.
- `move_branch`: a fast-forward to that commit, so what gets in is what was checked. It does not let the settings of the user make another merge.

**How it works.** The checks run without the lock of the logs, because they can take long. Then it takes the lock, reads everything again and stops if something changed. The landing is recorded before the branch
moves: if the program dies in between, a recorded merge that is in no branch does no harm, but one that got in without a record would look unproven.

**Refuses** what is listed in [safety.md](safety.md#landing).

**Used by** `main.rs`. **Tests:** `tests/land.rs`.

## The map

How it works as a whole is in [map.md](map.md). Here, file by file.

### map/mod.rs

**Owns** the state of the map. `MapState` contains `CentralEntry`, `ProjectEntry`, `WorkerEntry` and `ClosedEntry`. `collect_map_state` gathers the data and `build_map_state` turns it into the state, without touching anything. `classify_worker_state` decides the state of a worker, and
`parse_progress` reads its steps. `run_map_command` decides between printing, serving and opening.

**Tolerates** almost everything: a damaged `meta.json` does not stop the map. It only fails if `hc` does not answer.

**Tests:** in the same file, with one case for each rule, and `tests/map.rs`.

### map/order.rs

**Owns** the last order that you gave Central. `read_central_order` goes from the process to the session and its transcript, and `parse_last_order_from_tail` looks for the last order in the final part. It never returns an error: if something is missing, there is no order. It refuses session names that could leave their
folder, and symbolic links.

**Tests:** in the same file.

### map/memo.rs

**Owns** what a refresh of the map keeps from the one before. `Stamp` is the version of a file (dates of writing and of last change, size and inode), and `Memo` keeps the result of reading each file with the stamp it was read at, so an unchanged file is not read again. `Memo::turn` starts a new refresh and forgets the files that the last one did not ask for. `ReadStats` counts the files opened and the bytes read, for the tests.

**Tests:** in `map/mod.rs` and `map/order.rs`, which count what each refresh reads.

### map/names.rs

**Owns** planets and nicknames. `NameBook` has them in memory and in `map-names.json`. `apply` gives the missing ones and saves; `fill` only writes down those that already exist. When it reads the file, it throws away unknown or repeated names.

**Tests:** in the same file.

### map/server.rs

**Owns** the local server. `launch_or_reuse_map` finds one or starts it. `serve_map` is the server: one thread for each connection, one that listens to `hc events` (`run_hc_events_supervisor`), and one that refreshes the state (`run_state_refresher`). `ServerRecord` is the content of
`map-server.json`, and `build_id` identifies the build that is running.

**How it works.** From the stream of `hc` it only counts lines: each one means "something changed", and the state is gathered again. A burst of changes counts as one: it waits until `hc` has been quiet for a quarter of a second, and never more than two seconds in all. If the result is the same, nothing is sent. Before stopping another server, it checks that it really is one of its own, with the token.

**Refuses** requests without a cookie, with another `Host` or `Origin`, or beyond its limits.

**Tests:** `tests/map.rs`.

### map/http.rs

**Owns** reading and writing HTTP, only what the map needs. `read_request_with_timeout` has one limit for the whole request. `validate_host`, `validate_origin` and `has_valid_cookie` check where it comes from, and `constant_time_eq` compares the token. `write_response` adds the security headers to every answer.

**Refuses** anything ambiguous: repeated headers, `Transfer-Encoding`, a body in a `GET`, strange characters, or sizes over the limit.

**Tests:** in the same file, and `test_map_b3_*` in `tests/map.rs`.

### map/open.rs

**Owns** opening windows. `open_map_window` opens the map and `open_worker_terminal` brings a terminal to the front. `run_bounded` runs each program with a time limit. Its errors are in Spanish, because the page shows them.

**Tests:** in the same file.

### map/assets.rs

**Owns** the files of the page, which are inside the binary. `live_index_html` turns the demo page into the live one: it removes the invented data and turns on the events. `asset_for_path` gives each file.

**Tests:** in the same file. One of them checks that every script that the page asks for is served.
