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
- [central.rs](#centralrs)
- [spawn.rs](#spawnrs)
- [lifecycle.rs](#lifecyclers)
- [overlap.rs](#overlaprs)
- [design/](#design)
- [The map](#the-map)

## Who calls whom

```mermaid
flowchart TB
    main["main.rs"]
    central["central.rs"]
    spawn["spawn.rs"]
    life["lifecycle.rs"]
    overlap["overlap.rs"]
    design["design/"]
    map["map/"]
    accounts["accounts.rs"]
    brain["brain.rs"]
    guard["guard.rs"]
    worktree["worktree.rs"]
    hc["hc.rs"]

    main --> central
    main --> spawn
    main --> life
    main --> overlap
    main --> design
    main --> map
    main --> accounts
    main --> brain
    central --> brain
    spawn --> accounts
    spawn --> brain
    spawn --> guard
    spawn --> worktree
    life --> guard
    life --> worktree
    overlap --> life
    overlap --> guard
    overlap --> worktree
    design --> guard
    map --> design
    guard --> hc
    map --> hc
```

To keep it readable, the diagram leaves out some arrows: everyone uses `paths.rs`; `spawn.rs` and `lifecycle.rs` also use `hc.rs` directly; and
`lifecycle.rs`, `guard.rs`, `brain.rs` and `map/` take a few shared types and helpers from `spawn.rs`, such as `RunMeta`.

Some rules hold in every file:

- Errors use `anyhow`, with the path or the command that failed in the message.
- Everything is validated before the first change.
- Symbolic links are refused in the places that the program owns.
- Files that matter are written to a temporary name and then renamed, so nobody reads half a file.

## main.rs and lib.rs

**Owns** the command line. `Cli` and `Commands` describe the commands with `clap`, and each `handle_*` function calls its module and prints the
result, as text or as JSON. `lib.rs` only declares the modules. `guard` and `worktree` are private to the crate.

**How it works.** `run` works out the folders once, in a `Paths`, and passes it to everyone. Any error is printed as `Error: ...` and ends with code 1. The
exceptions are `central --here`, which ends with the code of `claude`, and `design wait`, which ends with code 3 when its timeout runs out.

**Tests:** `tests/cli_smoke.rs` checks the help, the version and the options of each command.

## paths.rs

**Owns** where everything is, and which names are valid.

- `Paths`: the real home, the folder of the brain and the folder of the state, with a function for each place, such as `run_dir`, `design_dir`, `locks_dir` or `map_names_file`.
- `Paths::resolve`: an explicit option wins, then `XDG_CONFIG_HOME` or `XDG_DATA_HOME`, then the usual place in the home folder.
- `validate_slug`: 1 to 32 characters, lowercase letters, digits, `-` and `_`, starting with a letter or a digit.
- `validate_design_id`: the same rules as `validate_slug`.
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
- `DesignLock`: exclusive lock `locks/design.<id>.lock` for one design (`exclusive_within` gives up after a time limit, for the map), and `locks/design.<id>.wait.lock` for whoever prints its answers.
- `Caller` and `resolve_caller`: who is calling, from `HC_TERMINAL_ID` and the labels of that terminal.
- `require_central` and `check_designer_or_central`: caller rules for `design` commands.
- `check_access` with `Access::Look` or `Access::Act`: may the caller read, or act on, this run?
- `check_run_may_spawn` and `check_task_file`: what a leader may start, and from where.
- `RunTree`: all the runs and all the terminals at one moment. `tie_of_run` and `tie_of_terminal` answer with a `Tie`: `Unrelated`, `Descendant` or `Maybe`, with the reason.
- `run_terminal`: the terminal of a run, only if its name is exact and it has the label `galaxy=1`.
- `is_agent_terminal`: is there an agent there, or a shell that would run a text as a command?

**How it works.** `tie` goes up from a run to its parents. A name is certain. An address is only a guess, because `hc` may have given it to another terminal, so reaching the target through an address gives `Maybe`. `is_descendant`, which decides if a run may touch
another one, accepts only what is certain. Both remember where they have been, so a loop in the metadata does not hang them.

**Refuses** when `hc` cannot say who is calling, when a run acts outside its tree, and when a lock file is a symbolic link.

**Used by** `spawn.rs`, `lifecycle.rs` and `design/`. The map server uses only `lock_file`. **Tests:** in the same file, and `test_c1_*`, `test_h1_*` to `test_h3_*`, `test_m2_*` and `test_n7_*` in `tests/guards.rs`.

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

**Owns** the folder of the brain: its settings, the learnings of each project and the built-in texts.

- `BrainConfig`, `CentralConfig` and `DefaultsConfig`, with `load_config`: the file `config.toml`.
- `init_brain` and `add_project`: create the files. Those that already exist stay as they are, unless `--force` is used.
- `brain_status`: which files there are, the size and the entries of each learnings file, and which are over 8 KB.
- `learnings_for`: the learnings of the repository that `spawn` works on.
- `DEFAULT_ORCHESTRATOR_MD`: the instructions of Central. The built-in rules of the roles are in `spawn.rs`.
- `TRELLO_CARDS_SKILL`: the skill of Central for Trello cards, taken from `skills/trello-cards/SKILL.md` when it is built.

**How it works.** It checks all the files first and writes later, so a problem with one does not leave the others half done. Tokens are estimated as one for every four characters. It is a rough figure, not a measure.

**Refuses** unknown keys in `config.toml`, so a typing mistake is noticed, and symbolic links.

**Used by** `main.rs`, `central.rs` and `spawn.rs`. **Tests:** in the same file, and `tests/brain_central.rs`.

## central.rs

**Owns** starting Central.

- `run_central`: prepares the command and runs it, or only shows it with `--dry-run`.
- `CentralLaunchPlan` and `CentralLaunchResult`: what would be run, and what happened.

**How it works.** It joins `ORCHESTRATOR.md` with an index of the learnings files and passes both to `claude` with `--append-system-prompt`. The folder is that of the brain, which is also how the map recognizes Central. It opens a tab with
`herdr-app do tab.new` (with a 10-second limit), or uses the current terminal with `--here` or when no window of `herdr-app` is open on this machine.

**Refuses** to start without `ORCHESTRATOR.md`, unless `--init` is used; empty options; and combinations that make no sense, such as `--here` with `--space`.

**Used by** `main.rs`. **Tests:** `tests/brain_central.rs`.

## spawn.rs

**Owns** starting a run. The steps, in order, are in [run-lifecycle.md](run-lifecycle.md#1-spawn).

- `spawn`: the whole process. `SpawnArgs` has its options and `SpawnOutput` its result.
- `RunMeta`: the content of `meta.json`, which other modules also read.
- `RuntimeKind` and `RoleKind`: `agy` or `claude`; `worker`, `verifier`, `sub-orchestrator` or `designer`.
- `RollbackGuard`: remembers what has been created. If it is dropped before the end, it undoes it.
- `render_prompt`: writes `prompt.md`, the first message, without rules.
- `load_role_rules` picks the role file of the brain or the built-in text, and `write_role_files` keeps it in the folder of the run, with the agent definition for `agy`.
- `Limits`: what a verifier or a designer may write and what it may not, as permission rules of each runtime. `DesignRules` are the commands of a designer that run without asking.
- `chosen_proposal` and `reviewed_proposal`: what a run with `--builds`, and its verifier, get copied into their folder.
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
- `learnings_section`: finds the "Learnings" section of a report, which `close` prints.
- `prune_tmp_dir`: the cleaning of `tmp/`.

**How it works.** `close_run` has two halves. The first one only reads and collects reasons to refuse, with the advice for each. The second one acts. In between there is no way back, so the first one asks everything that could stop the second. `save_command` and `refuge` build commands with names that are
free, so that the advice works as written. Removing a terminal from `hc` is tried up to six times, because it may take a moment to end.

**Refuses** what is listed in [safety.md](safety.md#what-close-refuses).

**Used by** `main.rs`. **Tests:** in the same file, `tests/lifecycle.rs`, and almost all of `tests/guards.rs`, which also runs the commands that the messages advise.

## overlap.rs

**Owns** `overlap`: which live runs change the same files, and which would conflict.

- `overlap`: takes the runs of `list_runs`, puts them together by the common git directory, and compares.
- `inspect`: what a worktree has committed and what not, or why it cannot be compared.
- `Repo::compare`: the files that both changed since `merge-base`, and what `merge-tree` says. The same for two runs and for a run and its landing.
- `main_landing`, `leader_landing` and `Repo::or_upstream`: the branch where a run lands.
- `format_overlap`: the text, with long lists cut.

**How it works.** `Repo::output` runs Git with the repository in `--git-dir`, an empty temporary folder as the working folder, and the new objects in
another one (`GIT_OBJECT_DIRECTORY`, with those of the repository as alternates). The working folder matters: a merge driver of the user writes its files there. Since there is no
worktree to read `.gitattributes` from, `GIT_ATTR_SOURCE` names the commit that has them; Git before 2.41 ignores it, and then a file with `merge=union` may show a conflict that is not one.
`status` runs with `--no-optional-locks`, because otherwise it writes the index. It is read before `HEAD`: what is committed in between counts twice, and not never.

**Refuses** a Git older than 2.38, a name that is not a live run, and a `--repo` that is no repository. A run or a pair that cannot be read does not stop the others.

**Used by** `main.rs`. **Tests:** in the same file, and `tests/overlap.rs`, which also checks that the repository stays the same, byte by byte.

## design/

**Owns** the private design store under `<config_dir>/designs/<id>/` and every `vesapa-galaxy design ...` command.

- `design/mod.rs`: what `spawn` needs (`active_design`, `pending_requests`, `take_designer`, `restore_designer`, and `release_designer` for `close`); `DesignAction`, data types (`Design`, `Artboard`, `ArtboardMeta`, `FeedbackEntry`, `FeedbackKind` with `undo`, `FeedbackPoint`), lifecycle commands (`new_design`, `assign_design`, `list_designs`, `show_design`, `choose_design`, `wait_designs`, `done_design`, `open_design`), and the public `record_feedback` function behind `design choose`. `wait_designs` receives the function that prints the answers.
- `design/publish.rs`: `checkout_design`, `publish_design`, `change_design`, `undo_design`, the check of the folders of `checkout` and `publish`, and `checkout_into_run` for whoever prepares the folder of a new run (`spawn --design`).
- `design/read.rs`: `read_artboard`, one version of an artboard of an active design.
- `design/capture.rs`: `capture_design`, the picture of an artboard of a work folder, taken after the scan of `publish` by a chromium without network.
- `design/chosen.rs`: `read_chosen`, the chosen artboard, also of a finished design.
- `design/user.rs`: `user_action`, what the user does from the map (choose, unchoose, change, undo, end): no caller to check, a limit for the lock, and each action leaves an answer.
- `design/store.rs`: symlink checks, private directory creation, the `Record` that `design.json` holds, and `commit`, the only way to change a design: new artboard files first (`0600`, synced), then one rename of `design.json`, then removal of the files that nothing names.
- `design/check.rs`: validation of project names, briefs, `NN-name.html` filenames, `artboards.json` entries (width `200..=4000`, height `200..=12000`), feedback text (at most 2000 characters, allowing `\n` with CRLF normalized to LF and refusing other control characters) and points (`0..=100`), plus the hand-written HTML/CSS safety scan.
- `design/format.rs`: human-readable tables and summaries.

**How it works.** Every write takes the lock of its design and ends in `commit`. Reads take none: `design.json` is always whole, and a reader that loses an artboard to a change reads it again. `publish` validates the entire folder and reads every artboard into memory before touching the store. `wait` claims the unread answers (`n > seen`) of each design, prints them, and only then marks them as read.

**Refuses** symbolic links in both the store and the publish and checkout folders, those folders inside the brain or the data folder (see [cli.md](cli.md#design-folders)), traversal in names, wrong callers, new/renamed/missing artboards after the first publish (unless `--add` allows one new file), edits to artboards outside `open_for_change`, files over 512 KiB, and forbidden HTML/CSS constructs.

**Used by** `main.rs` and `map/`. **Tests:** unit tests in `design/check.rs`, `design/mod.rs` (including a failure before the rename) and `design/kill_tests.rs` (a kill at every step of every change), and integration tests in `tests/design.rs`.

## The map

How it works as a whole is in [map.md](map.md). Here, file by file.

### map/mod.rs

**Owns** the state of the map. `MapState` contains `CentralEntry`, `ProjectEntry`, `WorkerEntry`, `ClosedEntry`, and the active designs. `collect_map_state` gathers the data and `build_map_state` turns it into the state, without touching anything. `classify_worker_state` decides the state of a worker, and
`parse_progress` reads its steps. `run_map_command` decides between printing, serving and opening.

**Tolerates** almost everything: a damaged `meta.json` does not stop the map. It only fails if `hc` does not answer.

**Tests:** in the same file, with one case for each rule, and `tests/map.rs`.

### map/designs.rs

**Owns** the designs as the map shows them. `scan_designs` reads the active ones through `show_design` and `read_artboard`, again only when something was written in the folder of one, and names the ones that cannot be read. `attach_designs` adds their projects, their requests and whether the designer is there.

**Tests:** `test_map_json_carries_the_active_designs_*` and `test_map_post_design_*` in `tests/map.rs`.

### map/design_routes.rs

**Owns** `POST /design` and the artboards: which body each action takes, and the answers for the user. It only calls `src/design/`.

**Refuses** unknown or extra fields, and any path that is not an artboard of an active design. An artboard that the scan of `publish` refuses is answered with a fixed page instead.

**Tests:** `test_map_serves_only_listed_artboards_*` and `test_map_post_design_*` in `tests/map.rs`.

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

**Owns** the files of the page, which are inside the binary. `live_index_html` turns the demo page into the live one: it removes the invented data and turns on the events. `asset_for_path` gives each file, also the 3D sky (`web/map/3d/galaxy3d.js`), which is
compiled from `web/map3d/` and committed.

**Tests:** in the same file. One of them checks that every script that the page asks for is served, and another one that the 3D sky is, without the page asking for it on opening.
