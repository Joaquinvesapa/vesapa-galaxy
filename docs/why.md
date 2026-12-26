# Why vesapa-galaxy exists

This document explains the problem, the decisions, what was given up in each one, and how the project got here. For what
the program does today, see [architecture.md](architecture.md).

- [The problem](#the-problem)
- [The decisions](#the-decisions)
- [From version 1 to version 2](#from-version-1-to-version-2)
- [What the work taught](#what-the-work-taught)

## The problem

A coding agent is a conversation with a program that can read files, run commands and write code. One agent on one task
works well. The trouble starts when you have several tasks, in several projects, for a whole day.

### One conversation that does everything fills up

A language model has no memory between messages. The whole conversation is sent again every time, and the model reads it
again. So every log, every failed test run and every file that was opened "just to check" stays in the conversation and is
read, and paid for, in each following turn. Two things happen:

- **Cost and speed get worse.** The same old text is processed again and again.
- **Attention gets worse.** What matters, like the rules of the project and what you decided this morning, competes with
  thousands of lines that mattered for five minutes.

You can start a new conversation for each task. Then you lose the other half: each one starts without knowing your
projects, and you explain the same things again.

There is a middle way. Providers keep a *prompt cache*: if the beginning of a conversation is the same as a moment ago,
reading it again is much cheaper. The cache lasts for a limited time. So a conversation that starts with stable, dense
knowledge, and is used often, is cheap to keep. A conversation full of noise is not, because the noise also has to be read.

`vesapa-galaxy` is organized around that difference:

| | Central | Worker |
|---|---|---|
| What it holds | Notes about the projects, decisions, what is running | One task and the rules for it |
| How long it lives | The whole day, or more | Until the task is merged |
| Where its noise goes | It avoids producing any | It stays in its own session and disappears with it |
| What it gives back | Tasks and reviews | A branch and a short report |

This document gives no figures on purpose. What you save depends on the size of your notes, the tasks, the models and your
plan. The mechanism is what can be explained: less repeated text, and fewer irrelevant things in front of the model.

### Agents in the same folder step on each other

Two agents that edit the same working folder see each other's half-written files. One runs the tests while the other is in the
middle of a change. One switches branch and the other commits in the wrong place. Working in turns avoids it, but then you
wait for every task.

### Cleaning up is where work is lost

Each agent leaves a branch, a folder, a terminal and some notes. Removing them by hand is boring, so it gets done in a hurry.
And if an agent can clean up, it can also remove the folder of another agent, or a commit that was never in any branch. The
agent is not malicious. It is confident, which is enough.

### You cannot see them

When agents run as hidden processes, the only way to know what one is doing is to ask, and the only way to correct it is
to stop it. The usual result is finding out late: an agent waited twenty minutes for a permission that nobody saw.

## The decisions

### A conversation that directs, and separate sessions that execute

Central is a normal Claude Code session with your notes and the tools to start others. The workers are complete sessions, not
helpers inside the same conversation.

*Given up:* workers do not know what Central knows. If the task is badly written, the worker does the wrong thing. Writing a
good task takes effort, and small edits are still faster in Central.

### Knowledge in Markdown files

Each project has one short file of what it has taught: how to run it, its traps and what you decided. Agents propose entries in
their reports, only Central writes them, and every agent of the project gets them. The files can be read, corrected and versioned
like any other.

*Given up:* there is no clever search: every agent gets the whole file. Somebody has to keep the files short and true.

### One worktree and one branch for each task

A worktree is a second working folder of the same repository. It takes a moment to create, and the result of a task is always
a branch, which can be reviewed and merged with the tools you already use.

*Given up:* each worktree starts without the files that Git ignores, so dependencies may have to be installed again. Two tasks that
change the same lines still conflict when merging. Central has to split the work well.

### Real terminals instead of hidden processes

Every agent runs in a terminal kept alive by `hc`. You can look at it, type in it, and leave. Nothing has to be stopped and started
again to take control, because it was interactive from the beginning.

*Given up:* the program depends on `hc`, which is another tool to install. And what it knows about an agent is what the agent
says about itself through its terminal, such as "working" or "blocked".

### The agents as they come

`claude` and `agy` run unmodified, with their own commands, permissions and login. There is no layer that translates between them.

*Given up:* each one has its own options and its own habits, and the program has to know some of them. For example, `agy` asks
if it can trust every new folder, and Claude Code keeps that answer for each repository.

### Isolated accounts, one per task

`agy` keeps its login in the home folder, so one user has one account. `vesapa-galaxy` can create more, each one in its own
folder, while tools such as Git and Cargo keep working as usual. A task stays on the account it started with, and its requests are
never spread over several.

*Given up:* if an account runs out of quota in the middle of a task, the task waits. Whether using several accounts is allowed
depends on the terms of the provider, and each person has to check and follow them.

### No daemon and no database

A program that is always running has to be started, watched and updated. It also keeps its own idea of what is happening, which
can be wrong. Here, each command asks `hc` and reads the files, does its work and exits.

*Given up:* there is no history to query, and each command pays for asking again. Two commands at the same moment need locks
on disk, which took several attempts to get right.

### A map that lives only while you look at it

Seeing everything at a glance needs a window, and a live window needs a server. It starts when you open the map and exits
soon after you close it. It stores no state of its own, except which planet belongs to each project.

Designs made it write. Choosing a proposal or asking for a change is easier looking at it, so the view of a design records that
in the store of the design, and Central reads it with `design wait`. Nothing is typed into a terminal: a bug in the page must not
become an order for an agent. The designs are HTML of an agent, so they are shown without scripts.

*Given up:* the map cannot do much. It shows, it opens a terminal and it records decisions about designs. It does not send
messages or close workers, which keeps the server small and its risks low. And an artboard cannot be tried by clicking in it.

### Refuse first, explain how to go on

Everything that could lose work is checked before anything is touched, and when the answer is not certain, the command refuses.
Each refusal ends with the commands that solve it.

*Given up:* sometimes it refuses when you know it is fine. `--force` helps with the changes of the run itself, and never with the
work of others.

## From version 1 to version 2

**Version 1 was a system.** A daemon written in Rust ran Central and the workers as hidden processes. It kept them in a SQLite
database and spoke a protocol of its own over WebSocket. Two clients connected to it: a terminal interface, and a panel inside
`herdr-app`. Both had a chat, images, model selectors and a view of each worker. It worked. Its code is
still in the Git history.

Most of that code was not about directing agents. It was about things that already existed:

| Version 1 had to build | Version 2 uses |
|---|---|
| A process that keeps agents alive | `hc` |
| A database of what is running | Labels on the terminals of `hc`, and one small file per run |
| A protocol and a server for the clients | Nothing. Each command asks and exits |
| A chat, in two different interfaces | Claude Code itself, in a real terminal |
| A bridge to talk to hidden agents | Typing in their terminal |
| Session rotation, to keep the conversation small | Central compacts with its own tools, and the knowledge is in files |

Every improvement in the original agents had to be built again in the chat before it could be used. And with hidden workers,
taking control of one meant stopping it and continuing in another place.

**The change of idea** was to stop directing small helpers and start directing *complete sessions*: a Central that can start
workers, and also leaders with workers of their own. With that in mind, the daemon had no job left. Version 2 replaced
it with a single command-line program over `hc`.

The order in which it was built says something about what mattered:

1. Isolated `agy` accounts, and a real test of an agent inside `hc`.
2. `spawn`, then `ls`, `status`, `read`, `send` and `close`.
3. The Markdown brain and the launcher of Central.
4. Rules for Central: when to delegate, and how to verify.
5. The map: first its data, then the window, then positions worked out from the data.
6. Safe leaders: who may touch what, locks, and a `close` that can be trusted.
7. Steps, verifiers, and the motion of the map.

The map brought back a server and a drawn interface, two things that version 2 had removed. The rule was narrowed on purpose, not
forgotten: the server exists only while its window is open, it has no database, and there is no chat in it.

## What the work taught

Some lessons that are now part of the code:

- **A second agent finds what green tests do not.** Independent verifiers, with permission to attack, found ways of losing work that
  the tests did not cover. Each finding became a test in `tests/guards.rs`.
- **Names are better than addresses.** `hc` can give the address of a closed terminal to a new one. Deciding who belongs to
  whom by address could confuse two runs, so each run now records the name of the one that started it.
- **"I could not find out" is not "no".** If `hc` does not answer, or answers something strange, the program refuses. Only an
  explicit "not found" counts as absent.
- **A stand-in has to copy the real oddities.** The real `hc` writes a missing name as `null` in one command and leaves it out in
  another. The tests did not imitate that, and a serious bug passed all of them.
- **Check before the point of no return.** Git refuses to remove some worktrees. Finding out after stopping the terminal is too late,
  so `close` asks the same questions as Git before touching anything.
- **Every wait needs a limit.** A time limit on each read does not stop a client that sends one letter at a time. The limit has to
  cover the whole request.
- **The words matter.** "Finished" and "stopped without saying anything" look the same from outside, and ask for different things from
  you. The map says who has to act, not only what state a process is in.
