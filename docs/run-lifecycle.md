# The life of a run

A run is one task given to one agent. This document follows it from `spawn` to `close`: what happens in each step, what is on
disk, and what is undone when something fails. The options of each command are in [cli.md](cli.md). Everything `close` refuses is
in [safety.md](safety.md#what-close-refuses).

- [The whole trip](#the-whole-trip)
- [1. Spawn](#1-spawn)
- [2. Work](#2-work)
- [3. Progress](#3-progress)
- [4. Report](#4-report)
- [5. Verify](#5-verify)
- [6. Fix](#6-fix)
- [7. Merge](#7-merge)
- [8. Close](#8-close)
- [What is on disk at each moment](#what-is-on-disk-at-each-moment)
- [When something fails](#when-something-fails)
- [Runs with workers of their own](#runs-with-workers-of-their-own)

## The whole trip

```mermaid
sequenceDiagram
    actor You
    participant C as Central
    participant G as vesapa-galaxy
    participant H as hc
    participant W as Worker
    participant V as Verifier

    You->>C: Add a login flow to atlas-api
    C->>G: spawn login-flow
    G->>H: run in the background
    H->>W: starts with its prompt
    W->>H: label progress 1/4 ... 4/4
    W->>W: commits and writes report.md
    W->>H: send one line to Central
    H->>C: finished
    C->>G: read login-flow
    C->>G: spawn login-flow-check with reviews
    G->>H: run in the background
    H->>V: starts on the branch of the worker
    V->>C: FAIL, with evidence
    C->>G: send login-flow, what to fix
    W->>C: fixed
    C->>C: reviews and merges the branch
    C->>G: close both runs
    C->>You: done
```

## 1. Spawn

```sh
vesapa-galaxy spawn --name login-flow --repo ~/work/atlas-api --task-file ./login-flow.md
```

`spawn` does as much as possible without changing anything. Only then does it start to create things.

**It checks:**

1. The name is valid.
2. Who is calling. If a run is calling, it must be a leader, working in its own repository, starting a worker or a verifier (never a designer).
   See [safety.md](safety.md#who-may-touch-what).
3. The task is there and is not empty. Exactly one of `--task` and `--task-file`.
4. The options make sense together. Those that are missing come from `config.toml`, and then from the built-in values.
5. `--repo` is inside a Git repository. From a linked worktree, it finds the main checkout.
6. With `--reviews`, the other run exists and belongs to the same repository. With `--builds`, the design has a chosen proposal; with
   `--design`, it is active and of the project of `--repo`.
7. For Claude Code on this computer, the repository is already trusted. Otherwise the worker would be stuck at a question that nobody
   sees. If the trust file cannot be read, it goes on, and Claude Code asks.
8. It takes the locks: its own name, and its parent if there is one. Two commands cannot start the same name, and a leader
   cannot be closed while it is starting a worker.
9. The name is free: no live terminal with it, no open run, and no open children of an older run with the same name.
10. The `agy` account. With `auto`, it asks for the quota of each one.
11. The branch `orq/login-flow` and the folder of the worktree do not exist yet.
12. The starting commit exists: `--base-ref`, or the branch under review, or the commit that `--repo` is on.

**It creates:**

1. `.orq/` in the repository, and its line in `.git/info/exclude`.
2. The branch and the worktree, with `git worktree add`.
3. The folder of the run, with `tmp/`, `prompt.md` and the rules of the role. When reusing the folder of a closed run, any old `report.md` is moved to `report.previous.md` (replacing an older one) before the terminal starts.
4. The terminal, with `hc run --bg` and the labels. The agent starts with the rules of its role as instructions, and `prompt.md` as its first message.
5. `meta.json`.

With `--design`, before the terminal starts, the published files go to `tmp/v1` and the run becomes the designer of the design; a
spawn that fails after that gives the design its previous designer back. With `--builds`, `design.html` and `design.json` are
written in the folder of the run.

For `agy`, it then watches for up to four seconds in case it asks "Trust this folder?", and accepts once. `agy` asks this for each new folder,
and the worktree is always new. Use `--no-auto-trust` to answer it yourself.

If the worktree given in `--repo` has uncommitted changes, `spawn` warns: the new run starts from a commit and does not see them.

## 2. Work

The agent works in its worktree, on its branch. Its rules, from the file of its role, tell a worker to stay within the task,
not to start other agents, to work only in its worktree, to use its own `tmp/`, and never to push or merge.
[architecture.md](architecture.md#what-an-agent-is-given) says how they are passed.

These are instructions to a model, not walls. What the program itself enforces is in [safety.md](safety.md).

You can look at any moment, without disturbing:

```sh
vesapa-galaxy status login-flow
vesapa-galaxy read login-flow --screen --lines 200
```

To take control, use `hc attach login-flow` or open the terminal from the map. The agent does not notice the difference.

When the agent asks for a permission or an answer, `hc` reports it as `blocked`. The map shows that it needs you.

## 3. Progress

For a task with three or more steps, the agent reports them with a label on its own terminal:

```sh
hc label login-flow progress=0/4
hc label login-flow progress=1/4
```

They are finished steps, not a percentage. The map shows them as the phase of the moon. The total goes from 1 to 99, and anything that
does not look like `2/5` is ignored. Reaching `4/4` does not mean that the run finished: that is decided by its state and its report.

## 4. Report

When it finishes, the agent commits, writes `report.md`, with what it learned in a "Learnings" section, and sends one line to
whoever started it:

```sh
hc send t12 "login-flow finished, report in report.md"
```

Central reads it when it is ready. Without options, `read` prints the report, or the screen of the terminal if there is no report yet.

```sh
vesapa-galaxy read login-flow
```

From outside, a worker that is not working any more is in one of two states:

- it **finished**: there is a report with text;
- it **stopped without saying anything**: there is no report. Somebody has to look at it.

## 5. Verify

The agent that wrote the code checks its own work first. When the change is risky, another one looks at it with fresh eyes:

```sh
vesapa-galaxy spawn --name login-flow-check --repo ~/work/atlas-api \
  --reviews login-flow --task "Verify: tests pass, sessions expire after one day."
```

What `--reviews` adds:

- The new run starts from the branch of the reviewed one, unless `--base-ref` says something else.
- It gets the role `verifier`. Its rules ask it not to fix anything, and to start the report with `PASS` or `FAIL` and then the
  evidence. Its first message names the run, the branch and the commits to review.
- Its editing tools cannot change the code. See [safety.md](safety.md#verifiers).
- It does not point to the report of the other agent, so the verifier looks at the code and not at somebody's explanation of it.
- The map shows it as a probe around the moon that it reviews.

The range of commits is worked out when the verifier starts. Before a merge it uses the merge base with `--repo`; once the branch is merged (so the merge base is the tip itself), it falls back to the `base_commit` recorded in `meta.json`. If there is no recorded start commit (metadata older than the field), the run has no commits, or the recorded commit is no longer an ancestor of the tip (for example after a rebase), the prompt states plainly what is missing or not known instead of an empty range.

## Designs

A design is worked on by one designer, which stays open (another is refused while it runs): Central opens the file that the user wants changed (`design change`) and
sends the request with `send`. If the designer died, `spawn --design <id>` starts another, which gets the published files and the
requests not done. Only the user ends a design; then the one who builds it starts with `--builds <id>`.

## 6. Fix

If the verdict is `FAIL`, the fix goes back to the agent that wrote the code. It still has all the context.

```sh
vesapa-galaxy send login-flow "Sessions never expire when the clock changes. Fix it and add a test."
```

`send` types the message in the terminal of the run. If you are writing something there, `hc` waits for you to finish, so `send` allows
up to five minutes before giving up (and warns that the text may still arrive). `--force` is passed to `hc send`.

This is why a run stays open until its work is merged.

## 7. Merge

The program never merges. Central, or you, reviews the diff and uses Git as always:

```sh
git -C ~/work/atlas-api diff main...orq/login-flow
git -C ~/work/atlas-api merge orq/login-flow
```

## 8. Close

Closing a designer also takes it off its design.

```sh
vesapa-galaxy close login-flow
```

```mermaid
flowchart TB
    start["close login-flow"] --> caller{"May the caller<br/>close it?"}
    caller -- no --> refuse["Refuse.<br/>Nothing was touched"]
    caller -- yes --> lock["Take the lock of the run"]
    lock --> again{"May the caller<br/>still close it?"}
    again -- no --> refuse
    again -- yes --> done{"Already closed,<br/>nothing left?"}
    done -- yes --> say["Say so and exit"]
    done -- no --> kids{"Open children or<br/>live terminals below?"}
    kids -- "yes, or in doubt" --> refuse
    kids -- no --> keep{"--keep-worktree?"}
    keep -- yes --> act
    keep -- no --> nested{"Worktree of another open run,<br/>other repositories inside, or<br/>folders it cannot delete?"}
    nested -- yes --> refuse
    nested -- no --> own{"Locked, broken, or branch<br/>that cannot be deleted?"}
    own -- yes --> refuse
    own -- no --> dirty{"Unsaved work of its own,<br/>and no --force?"}
    dirty -- yes --> refuse
    dirty -- no --> act["tmp, terminal,<br/>worktree, date"]
```

The caller is checked twice: first without waiting, and again once the lock is held, because while `close` waited the run may have
been closed and started again by someone the caller may not touch.

Once everything is checked, it works in this order:

1. **Brain.** Nothing is written in it. What the report proposes as learnings is printed at the end, once the agent is gone,
   for Central to decide.
2. **`tmp/`.** Binary files and files over 64 KiB are deleted, along with symbolic links (never what they point to). Small text files stay.
   So does `tmp/.keep`, whether it is a file or a folder, and any Git repository in there, whole.
3. **Terminal.** It is stopped and removed from `hc`.
4. **A second look.** The agent was alive until the step before, so the checks on the worktree run again: another open run that owns it, other repositories inside,
   commits in no branch, uncommitted files, and the rest. If something appeared, `close` stops here with a message that says what,
   with the terminal already ended, but without touching the worktree or the branch and without writing `closed_at`. Running `close` again,
   once it is settled, goes on from here, except for a run without `meta.json`: `close` found it only through its terminal and cannot
   find it again, so the message ends with the commands that remove its worktree and branch by hand, once its work is saved.
5. **Worktree.** It is removed with `git worktree remove`. With `--delete-branch`, the branch goes too.
6. **Date.** `closed_at` is written in `meta.json`.

Closing twice is safe. If a close was interrupted, running it again does what was left. If another command is closing the same run, the second one
waits and then says that it is already closed.

## What is on disk at each moment

| Moment | Repository | Folder of the run | `hc` | Brain |
|---|---|---|---|---|
| Before | Nothing | Nothing | Nothing | Learnings of the project |
| After `spawn` | Branch and worktree | `prompt.md`, `role.md`, `.agents/agents/` (only `agy`), `meta.json`, `tmp/` (empty, or `v1/` for a designer), `design.html` and `design.json` with `--builds` | Live terminal with labels | The same |
| Working | Commits on the branch | Files in `tmp/` | Label `progress`, if it reports steps | The same |
| Finished | The same | `report.md` | Terminal alive, not working | The same |
| After `close` | Branch, no worktree | `report.md`, small text files in `tmp/`, `closed_at` in `meta.json` | Nothing | The same, until Central writes |

The lock file `locks/login-flow.lock` appears with the first command about the run and is never deleted. It is empty.

The name can be used again after closing, once the branch `orq/login-flow` is deleted. When `spawn` reuses the folder, it moves any old `report.md` to `report.previous.md` (replacing an older one, and moving symbolic links as links without following them) before the terminal starts, so `read`, `ls`, `status` and the map never show the old report as the new run's. If `report.md` (or a `report.previous.md` that would be replaced) is a directory, `spawn` refuses so nothing is lost.

## When something fails

**`spawn` fails while creating.** It undoes what it did, in the opposite order: it ends the terminal it started (by its address, so it cannot end
another one), removes the worktree and the branch, deletes the folder of the run if it created it, and puts any rotated `report.md` and `report.previous.md` back as they were. It holds `.worktrees.lock` meanwhile
(if it cannot take it, it keeps the worktree, the branch and the folder of the run, and the error says so), and if Git cannot remove the worktree, it deletes the folder and makes Git forget that worktree alone: never `git worktree prune`, which
would also forget any other worktree whose folder is away at that moment.

`hc run` can fail after starting the terminal, for example when its answer cannot be read. Then `spawn` has no address, so before removing
anything it ends every terminal with the labels `galaxy=1` and `slug=login-flow`. That is safe: it holds the lock of the name, and it already
saw that no other terminal had it. If one cannot be ended, it keeps the worktree, the branch and the folder of the run (leaving the old report in `report.previous.md` so the running terminal cannot mistake or overwrite it), and the error says so. The folder `.orq/` and the line in
`.git/info/exclude` stay. They do no harm.

```mermaid
sequenceDiagram
    participant G as spawn
    participant R as Git
    participant D as Run folder
    participant H as hc

    G->>R: add worktree and branch
    G->>D: create folder and prompt.md
    G->>H: run in the background
    H-->>G: error
    G->>R: remove worktree and branch
    G->>D: delete folder
    Note over G: reports the error, nothing is left
```

**`close` fails after the checks.** It does not go back, because ending a terminal cannot be undone. It stops where it is and reports the error. The
branch and the report are still there, and running `close` again goes on from that point. A run without `meta.json` is the exception once
its terminal is gone: `close` cannot find it any more, and its worktree and branch are removed by hand with `git worktree remove` and `git branch -d`.

**The agent dies, or the computer restarts.** The worktree, the branch and the folder of the run are still there. `ls` does not show the run any more, but
`ls --all` does, with the state `finished`, or `gone` if `hc` forgot the terminal. You can read its report, look at its branch and close it.

**`hc` does not answer.** `ls`, `status` and the rest report the error. Questions that `hc` should answer at once have a limit of ten seconds.
`close` and `spawn` refuse, because without `hc` they cannot know what is alive.

**`meta.json` is damaged.** `close` says which file it is, and gives the command to set it aside without losing it. After that, the run
can be closed with what its terminal says. Any agent can change its labels, so `close` then takes the worktree, and so the repository,
from the folder `hc` started the terminal in, never from a label, and deletes only the branch `orq/<slug>`: if the `branch` label names
another one, it refuses `--delete-branch` and says why. The commands to finish by hand follow the same rule.

## Runs with workers of their own

A leader is a run with the role `sub-orchestrator`. Its task is bigger, and it may start workers and verifiers:

```mermaid
sequenceDiagram
    participant C as Central
    participant L as Leader
    participant A as csv-import
    participant B as flaky-test

    C->>L: spawn with role sub-orchestrator
    L->>L: plans and commits
    L->>A: spawn
    L->>B: spawn
    A->>L: finished
    L->>L: merges csv-import into its branch, closes it
    B->>L: finished
    L->>L: merges flaky-test into its branch, closes it
    L->>C: finished, one branch with everything
    C->>L: reviews, merges and closes
```

- Workers start from the last commit of the leader, so it has to commit before starting them.
- The leader writes each task in a file inside its own folder and passes it with `--task-file`.
- It waits with `hc wait --children any`. This also returns when a message arrives, with the workers still running, so it has to check each one.
- The leader cannot be closed while it has open children. This is checked by the program, and no option skips it.
