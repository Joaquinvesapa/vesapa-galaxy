# Safety

This document is about losing work: who may touch each run, what `close` refuses and why, and where the protection ends. It also
covers the local server of the map, in short.

- [What this is, and what it is not](#what-this-is-and-what-it-is-not)
- [Who may touch what](#who-may-touch-what)
- [The tree of runs](#the-tree-of-runs)
- [Locks](#locks)
- [What close refuses](#what-close-refuses)
- [What spawn refuses](#what-spawn-refuses)
- [Verifiers](#verifiers)
- [Designers](#designers)
- [Files and credentials](#files-and-credentials)
- [The map server](#the-map-server)
- [Known limits](#known-limits)

## What this is, and what it is not

**It is** a way to stop a confused or misled agent that uses this tool. An agent that closes the wrong run, reuses a name, cleans too much
or tries to start more agents than it should, gets a refusal and an explanation.

**It is not** a barrier against a hostile process. Every agent runs as your own user. It can call `hc` and `git` directly, edit `meta.json`, remove
`HC_TERMINAL_ID` from its environment, open a terminal without labels, or start one with `hc run --no-parent` (or `--parent` another terminal), so that its chain of
parents reaches no run. If you need to contain code that you do not trust, use a
separate user, a container or a virtual machine.

It also does not judge the quality of the work. That is the job of tests, verifiers and your own review.

## Who may touch what

Each command finds out who is calling. `hc` gives every program in its terminals the address of that terminal, in `HC_TERMINAL_ID`. The program asks
`hc` about it:

- If the terminal has the label `galaxy=1`, **a run is calling**, and the rules below apply.
- If it does not, but it was started from the terminal of a run (with `hc run`, at any depth), **that run is calling**: the nearest one
  up the chain of parents in `hc`. A shell that an agent opens with a plain `hc run` does not give it more access than the agent has (`--no-parent` is out of scope, see above).
- If neither, or there is no such variable, **you or Central are calling**, with full access.
- If `hc` cannot answer, about the terminal or about one of its parents, **the command is refused**. Nobody gets the benefit of the doubt.
  A parent that `hc` opened after its child counts as unknown too: `hc` gives the address of a removed terminal to a new one, so that
  parent is somebody else now.

| Command | You or Central | A run |
|---|---|---|
| `read`, `status` | Any run | Itself, and the runs below it |
| `send`, `close` | Any run | Only the runs below it, not itself |
| `spawn` | Anything | Only a leader. Only workers and verifiers, never a designer. Only in its own repository. `--task-file` only from its own folder |
| `design new`, `assign`, `change`, `undo`, `choose`, `wait`, `done`, `open` | Any design | Refused (the [map](#the-map-server) does `choose`, `undo` and `done` for you) |
| `design checkout`, `publish`, `capture` | Any design | Only the run named in `designer` for that design |
| `ls`, `overlap`, `map`, `brain`, `accounts`, `central`, `design ls`, `design show` | Anything | Not restricted |

"Below it" means the runs that it started, the ones those started, and so on.

For everyone, `read`, `status`, `send` and `close` work only on runs: there must be a `meta.json` for that name, or a terminal with exactly that name and
the label `galaxy=1`. Passing the address of another terminal does not work. So `send` cannot type in your own shell by mistake.

Permission rules of the agents themselves cannot do this. They see the text of a command, not who owns a run. Both things
work together: the rules say which commands run without asking, and the program checks each one. See
[architecture.md](architecture.md#permissions-of-an-agy-worker).

## The tree of runs

To know who is below whom, each run records in `meta.json` the name of the run that started it, in `parent_run`. `close` follows
those names through the whole tree, including runs that are already closed.

Names are used because addresses change hands. `hc` can give the address of a terminal that ended to a new one, and then an old
record would point to a stranger.

There are three possible answers about two runs:

- **Related.** The chain of names arrives. It blocks `close`.
- **Not related.** It does not block.
- **Maybe.** The metadata is from an older version and only has an address, or a link of the chain is missing or unreadable. This also
  blocks, and the message says how to settle it: by writing `"parent_run": null` in the file of the other run. A doubt does not
  block a worker or a verifier, which cannot have children, or a run that is known to be in another repository.

Acting on others asks for more than blocking does: for a run to touch another one, the relation has to be certain. A doubt is a no.

Live terminals count too. If a run opened a terminal with `hc run`, it blocks `close` even without labels, because `hc` would end
it together with its parent.

## Locks

Locks are files under `~/.local/share/vesapa-galaxy/locks/`. The system releases them when the process ends, for any reason, so a crash leaves
nothing blocked.

| Lock | Who takes it | What it prevents |
|---|---|---|
| `<slug>.lock` of the run | `close`, alone. `spawn`, alone, for the name it is creating | Two commands closing or creating the same run |
| `<slug>.lock` of the parent | `spawn`, shared with other `spawn` | Closing a leader while it is starting a worker |
| `design.<id>.lock` | Any writing `design` command, `checkout`, `wait` (when reading and when marking read) and `record_feedback`, alone | Two publishes or feedback writes racing on the same design |
| `design.<id>.wait.lock` | `design wait`, from reading the answers to marking them read | Two waits printing the same answers |
| `.worktrees.lock` | `spawn` and `close`, while they look at or change worktrees | Git failing because a worktree disappeared while it was looking |

If `close` arrives while a leader is starting a worker, it waits, and then sees the worker and refuses. If `spawn` arrives while
its leader is being closed, it waits, and then sees that the leader is closed and refuses. Two `spawn` with the same name do not wait:
the second one is refused.

`.worktrees.lock` is not held while a terminal is being ended, which can take a moment.

The map has its own lock, `map-server.lock`, so that two launches share one server.

## What close refuses

All of this is checked **before touching anything**. If `close` refuses, the terminal, the files and the branch are as they were.

The agent works until its terminal ends, so the checks on the worktree run once more after that, before the worktree is removed. If something
appeared meanwhile, such as a commit on a detached `HEAD`, `close` stops there and says what: the terminal was ended (and `tmp/`
cleaned), but the worktree and the branch were not touched and the run is not marked closed, so running `close` again goes on once it is settled.
A run without `meta.json` (for example, after setting a damaged one aside) is found only through its terminal, so `close` cannot find it again
after that: the message then ends with the commands that remove its worktree and branch by hand, to run once its work is saved. If what
appeared is another run that owns the worktree, there are no such commands: the worktree is left to that run. If that run owns only the
branch, the command removes the worktree and leaves the branch. If the folder is already gone, there is no command.

### The work of others

`--force` never skips these checks. `--keep-worktree` skips the ones about the worktree.

| What it finds | Why it matters | What it tells you to do |
|---|---|---|
| A child that is still open | Its work may not be merged | Review it and close it first |
| A live terminal started by the run | It would end too | Check it, then `hc kill` and `hc rm` |
| A child with unreadable metadata | It cannot know if it is finished | Repair the file, or set it aside with the given command |
| The worktree is recorded in the `meta.json` of another open run | It is the worktree of that run | Close with `--keep-worktree`, which ends only this run |
| Only if this run has no `meta.json`: a live run was started in the worktree, or in a subfolder | The same. It covers an owner whose own `meta.json` is missing or unreadable | The same |
| With `--delete-branch`: the branch is recorded in the `meta.json` of another open run | It is the branch of that run | Close without `--delete-branch` |
| Another worktree of the repository inside | Removing the outer folder would delete it | Save its commits, then close that run or remove that worktree |
| Another repository inside, even in an ignored folder | It may have commits that exist nowhere else | Move it out with the given command |
| Something in an `.orq/` folder inside | It may be the work of children | Move it out or delete it |
| Folders that your user cannot empty | The removal would stop halfway | The `chmod` or `chown` that fixes it |
| A parent folder that does not let the worktree go | The same | Close with `--keep-worktree` |

The submodules of the worktree itself are not "another repository".

A run that has a `meta.json` is not stopped by a terminal started in its worktree: anybody can open one there, and it would keep the
owner from closing. Closed runs that recorded the same worktree do not count.

An old record does not count either. It is left when a worktree made with `--worktree-dir` is removed by hand, its run is never closed, and
another run gets the same folder. `close` takes the run it is closing as the owner if it has a `meta.json`, the worktree is on the branch
recorded there, the other run records another branch, and the other run was created earlier (`spawn` never takes a folder that exists).
If any of that is missing, for example on a detached `HEAD` or with dates that are equal or unreadable, it refuses. If the other run has no
live terminal, the message then also says how to free the worktree: close that run first with `--keep-worktree`, or set its `meta.json`
aside if it is damaged.
It does not say so to a run without `meta.json`, nor to one that is older than the other: they can only close with `--keep-worktree`.

### The work of the run itself

| What it finds | `--force` | `--keep-worktree` |
|---|---|---|
| Uncommitted files, counting new ones that are not ignored | Deletes them | Skips the check |
| Commits that are in no branch, tag or remote | Loses them | Skips the check |
| Submodules, which Git only removes by force | Goes on | Skips the check |
| A locked worktree | Still refuses | Skips the check |
| A worktree with a broken `.git`, or not registered, or that is the main checkout | Still refuses | Skips the check |
| With `--delete-branch`: the branch is checked out elsewhere | Still refuses | Cannot be combined |
| With `--delete-branch`: the branch is not merged | Deletes it | Cannot be combined |

Commits in no branch are easy to have without noticing: an agent in the middle of a rebase, a merge, a cherry-pick or a bisect, on a
detached `HEAD`, or with a ref of its own worktree (`refs/worktree/...`). Git deletes their last reference together with the worktree. The message gives the command that saves them in a new branch,
such as `orq/login-flow-saved`.

### Without `meta.json`

A run whose `meta.json` was set aside is known only by its terminal, and any agent can change the labels of its own terminal with
`hc label`. So `close` trusts only what belongs to the run by its name or by where `hc` started it:

- The worktree is the folder the terminal was started in (`cwd` in `hc get`). `hc` keeps it as `hc run --cwd` gave it, whatever the
  agent does later: a `cd` shows only in `foreground.cwd`. The repository is the one that worktree belongs to. The `worktree` label
  never chooses either: if it names another folder, `close` says so and goes on with the starting folder.
- That folder may be the worktree of another run, since a terminal can be started anywhere. Then `close` refuses, as the table above
  says. If two runs without `meta.json` were started in one worktree, close one with `--keep-worktree`, and then the other.
- `--delete-branch` deletes only the branch `orq/<slug>` of that repository. If the `branch` label names another one, `close` refuses
  `--delete-branch`.

The commands to finish by hand, after a late refusal, follow the same rule: a branch that is not `orq/<slug>` is left alone.

### Who decides

`close` also refuses when the caller may not close that run, when `hc` does not answer, and when `meta.json` is damaged. It checks the caller
again once it holds the lock of the run, in case the run changed hands while it waited.

Refusals end with commands that can be pasted as they are. Paths with spaces or odd characters are already quoted, and the tests run
those commands to check that they work.

## What spawn refuses

`spawn` refuses, before creating anything:

- a name that is not valid, or that belongs to an open run, a live terminal or an existing branch;
- a name whose earlier run still has open children;
- a run that is not a leader, or a leader that asks for another leader, works in another repository, uses its own name, or takes a task
  from outside its folder;
- a leader that is closed, or whose terminal has ended;
- a verifier for a run that does not exist, or belongs to another repository;
- `--role verifier` without `--reviews`, or `--reviews` with another role;
- a designer for a design that does not exist, is finished, belongs to another project or has a designer at work, or one asked
  for by a run;
- `--role designer` without `--design`, `--design` with another role, `--reviews`, `--builds` or `--on`;
- `--builds` for a design with no chosen proposal or of another project, with `--reviews` or with `--on`;
- an `agy` designer whose rules cannot be added to the settings of its account;
- an `agy` verifier with `--on`, or one whose rules against editing cannot be added to the settings of its account;
- Claude Code in a repository that it does not trust yet;
- a repository without commits, or a starting point that is not a commit;
- a `config.toml` with mistakes or unknown keys;
- a linked `learnings/` folder, or a `learnings/<folder of the repository>.md` that is linked or cannot be read. Another
  project's file with that problem gives a warning.

## Verifiers

An agent that checks its own work tends to agree with itself. A verifier is another session, with no memory of how the code was written. It receives the
request and what has to be true, starts from the same commits, and gives a verdict with evidence.

It is told not to fix anything. If it fixed things, nobody would be checking its changes. Its permissions also deny it:

- editing, with the editing tools of its agent, the main checkout, its own worktree (and every other one under `.orq/`) and the
  worktree of the run that it reviews;
- the plain commands `git commit`, `push`, `merge`, `rebase` and `cherry-pick`, also in its scratch copies.

It can write in the folder of its run: the report and copies to try things. For `claude` the rules go in `--settings`, which adds to
yours; for `agy`, in the `--settings` of the session, after the permissions of the account.

Limits:

- **It is not a wall.** A command in the terminal can still write anywhere, and so can an MCP tool that writes files. A `git` command
  written another way (`git -c ... commit`, or inside a script) is not matched.
- Only the folders known when it starts are covered: not the worktree of a third run that lives outside the repository.
- **The verdict does not block anything.** `close` does not look for a `PASS`. Central or you decide.

## Designers

A designer has the limits of a verifier: its editing tools cannot touch the main checkout or a worktree, the plain git commands
that change history are denied, and it writes in the folder of its run. It may run without asking:

- `design show <its design>`, with or without `--json`;
- `design checkout`, `design publish` and `design capture` of its design on `tmp/v1` to `tmp/v30` of its run.

The rules are the whole command, so that none takes a further option such as `--hc-bin <program>`: in Claude Code a `*` in a
rule matches any text. The one rule with a `*` is `design capture`, whose file name varies, and that command refuses every
option after it but `--scroll` and `--screen`, which take only numbers. The requests of the user in the first message are text that the user typed in the map.

`design capture` is how the designer looks at what it made. The HTML is not opened before it is checked: the command runs the
scan of `publish`, copies the checked bytes to a private folder that it deletes, and opens that copy with a headless chromium
that has its own empty profile, resolves no name (`--host-resolver-rules`), sends what goes by address to a closed proxy, is
ended with its process group after 30 seconds, and writes only the PNGs beside the file. With `--scroll` the same chromium is
also told through a pipe, which only the command holds, to turn the scripts of the page off, to scroll and to take the pictures.
It may be used by whoever may `checkout`, in the same folders. It is not a wall either: the agent can still start a browser from its terminal, which asks
for approval.

A design has one designer at work: `spawn --design` refuses while the run that the design names is running, and `close` takes
a run off the designs that name it, so that a later run of the same name gets nothing.

`--builds` adds one rule to a `claude` run: to read its copy of the proposal. The run can change that copy, and its verifier gets
it as it is.

## Files and credentials

- Folders with private state have mode `0700`, and files written by the program `0600`.
- `.claude/` and `.claude/skills/` in the folder of the brain may be yours: if they exist, `brain init` keeps their permissions and adds only its skill.
- Symbolic links are refused, not followed, in the folder of the brain, the designs store (and publish/checkout folders), the runs, the accounts, the locks, the reports and the learnings.
  A lock file, or a report that `close` reads, replaced by a link while it is being opened is refused too: a new file is created
  only if nothing is there, and an existing one must still be the same file once it is open. `close` does not fail on a report it
  cannot read: it says so and leaves it there.
- The learnings of a project go in the first message of every agent that works on it, so only what Central decides to write
  should be there. The program never writes entries: `close` prints what a report proposes, without control characters. This is
  not a barrier against an agent: one that may write in your home folder can edit these files.
- `design publish` also refuses scripts, frames, embedded objects, `<link>`, `<base>`, `<meta http-equiv`, `on...=` event attributes and network URLs in `src`, `href`, `url()` or `@import` as an early check for designers; the actual isolation wall belongs to the map server.
- `design checkout` and `design publish` refuse a folder reached through a symbolic link, and one inside the brain or the data folder other than a run folder ([which](cli.md#design-folders)), so a designer cannot write into another design.
- A kill in the middle of a `design` command leaves the design as before or as after it ([how](architecture.md#files-on-disk)), and `design wait` marks an answer as read only after printing it.
- Isolated accounts have links to your `.ssh` and `.gitconfig`. Nothing is copied. `accounts remove` deletes the links, not what they point to.
- `accounts remove` refuses if there is a saved login or conversations, unless you pass `--force`.
- A prompt is visible to other programs of your user: it is in `prompt.md`, and also in the arguments of the process. **Do not write
  secrets in a task.**

## The map server

It listens only on `127.0.0.1`, asks for a random token, checks where each request comes from, and has limits for size, time and number of
connections. Details in [map.md](map.md#the-local-server).

**What it can do.** Ask to open the terminal of a worker that it already shows, and record what you decide about an active design
(`POST /design`): choose or unchoose an artboard, leave a comment of up to 2000 characters, swap an artboard with its previous
version, or end the design. It writes only in the store of that design, through the same code as the `design` commands.

**What it cannot do.** Type in a terminal, send a message to an agent, run a command for a design, create or publish a design,
open an artboard for change, or close a run. A comment reaches Central only as the output of `design wait`, not as something you
typed. Since the token is what stands for you here, a run that gets it (from `map-server.json`, or with `map --no-open`) could
decide in your name; that is the hostile process of the [first section](#what-this-is-and-what-it-is-not), which can also edit
the files.

**Artboards are HTML written by an agent**, so they are never trusted:

- They are served only for a file that an active design lists, behind the cookie, from the store, never through a link.
- Each one is shown in an `<iframe sandbox="">`: no scripts, no access to the map, no forms. `allow-scripts` and
  `allow-same-origin` are never added; a test fails if one appears. The frames of the board are also `inert`, so the keyboard
  does not get into them: the map takes no click in them, and Tab and Enter would have followed a link.
- The one exception is the frame of *Recorrer*, which has to take the wheel: it is not `inert`, so a click and the keyboard
  act in it. The same sandbox, policy and scan apply.
- Its answer replaces the policy of the map with `sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:;
  font-src data:; form-action 'none'; base-uri 'none'; frame-ancestors 'self'`, which holds also when the address is opened by itself.
- The page allows only frames of its own origin, so an artboard cannot navigate its frame elsewhere.

- Before it is served, it goes through the scan of `design publish` again. One that the scan refuses is not sent: a small fixed
  page, with the same policy, says that the proposal has something that is not allowed. The tags that could reach outside, `<link`
  among them, are refused wherever they are written, also inside comments or text, because a browser and the scan do not agree on
  where those end. Links are allowed by a list, not forbidden by one: `href` only empty or to a `#` of the page, `src`,
  `poster` and `srcset` only `data:`, and no SVG animation of an `href`. It is one more layer; the sandbox and the policy stay
  the wall.

**What still gets out.** Tried with Chromium, with hostile artboards written straight into a scratch store: `<link rel="prerender">`,
also hidden after `<!-->`, `--!>` or a comment inside a `<title>`, scripts, `<meta http-equiv>`, and links with a scheme written
as `&#104;ttp:`, `&#47;&#47;` or `ht&#9;tp:`. None was served, and no server got a request from one.

In *Recorrer*, tried with Chromium on artboards that pass the scan: links to `#` and empty ones (also with `target` or
`download`), `ping` on links and areas, forms (GET, POST, `formaction`), `:hover` styles with `image-set()` and a file field,
by mouse (also with `ctrl`, `shift` and the middle button) and by keyboard. No outside server got anything. A `ctrl` or middle
click on a link to `#` can open the artboard by itself in a new tab, with its own sandbox and policy.

The policy and the sandbox do not stop everything by themselves. What follows gets out only from an artboard that got past the
scan, and lets it tell an outside server that it was opened, with text that its author already wrote; it reads nothing from the
map.

- `<link rel="prerender">` sends one request without cookies, and `preconnect` and `dns-prefetch` resolve a name and open a
  connection, as soon as the artboard is shown.
- A link to an outside address, followed. In *Recorrer* a click or the keyboard can open a connection to it, although the
  policy blocks the page. On the board the frames are inert; the address of the artboard opened by itself navigates there. Before the frames were inert, Tab and Enter in the map got a name resolved and a connection
  opened, although the policy blocked the page.

The scan reads HTML more simply than a browser does, so it is not proof that nothing else gets past. `<meta http-equiv>` is
looked for only up to the next `>`, so one with a `>` in an earlier value, written after `<!-->`, gets through; a refresh sent
nothing when it was tried, because the sandbox stops it.

## Known limits

**Work that can be lost without a warning**

- Plain files that Git ignores are deleted with the worktree, as `git worktree remove` does. Examples: a local `.env`, or a small database made for
  testing.
- The worktree of a run whose `meta.json` cannot be read at all and whose terminal has ended, if a run without `meta.json` was started in
  it and is closed. Nothing is left that says whose worktree it is. `close` only warns about the unreadable file.
- A worktree that its run moved with `git worktree move`, or an extra one that it made inside its own. No `meta.json` records them, so
  closing a run without `meta.json` that was started there can remove them.
- The worktree of a live run whose own `meta.json` is damaged or set aside, if an older run that is still open has a `meta.json` that
  records the same folder, and that older run is closed. A terminal does not stop a run that has a `meta.json`.
- The worktree of a run that got the folder of an older one and works on the branch of that older one, if the clock of the computer was set
  back between the two `spawn` and the older run is closed: the dates then say that the older run is the owner.
- Commits made on a detached `HEAD` and then left behind by going back to a branch. Only the record of that worktree had them.

**Cases that refuse or wait more than needed**

- A bare repository that is part of the project, like a test fixture, blocks every `close` in that project. Close with `--keep-worktree`.
- `close` waits on the run lock while a `spawn` under the same run finishes its `hc` or `agy usage` calls (each bounded by its own deadline). It says that it is waiting.

**Rules that are weaker than they look**

- A leader that runs Claude Code can pass `--mode`, `--on` and `--worktree-dir` to `spawn`. The rules for `agy` ask for approval instead.
- An `agy` worker keeps its permission to write to its parent, even if the agent there ends later and leaves a shell.

**Other computers**

- With `--on`, `hc` starts the agent on another machine, but the worktree and the folder of the run are created on this one. It only makes sense if
  both see the same paths. The map does not show those workers.

**Workers depend on their parent**

- `hc` ends the terminals started by Central when Central ends. The branch and the files stay, but the conversation is cut.
