# Task log, proof and landing for vesapa-galaxy

Status: **approved** (2026-12-22), P1 to P5 done, P6 rehearsed on `feat/task-log`; the install follows the merge of its pull request. Written against `f713ac5`.

## Goal

The worker says "finished"; only `vesapa-galaxy` can say "proven". Every request that uses a worker leaves a log in the project, and nothing
reaches `main` through `vesapa-galaxy` without proof.

## Decisions of the user (2026-12-21)

| # | Topic | Decision |
|---|---|---|
| 1, 2 | Place | In each repository, fully committed |
| 3 | Notes of Central | Local git, automatic commits |
| 4 | When | Everything that uses a worker; very short for small work |
| 5 | Sections | Request, criteria, out of scope, tasks, proof, decisions, log; large work adds design and risks |
| 6 | Language | English. The request is quoted as it was written |
| 7 | Seen before starting | Medium, large and risky work |
| 8 | Request changes midway | Recorded; only the affected proof expires |
| 9 | Finished logs | Archived, never deleted |
| 10 | Several repositories | One log each, linked |
| 11 | Verifier | Only when there is risk |
| 12 | Verifier must not implement | Editing tools denied where possible; code compared before and after; if it changed, the verdict is void |
| 13 | Verifier scope | Closed list of criteria |
| 14 | Findings outside the list | Noted apart; only security or data loss stops the task and asks the user |
| 15 | Verification fails | Back to the same worker, at most twice; then the user decides |
| 16 | Files beyond the expected ones | Block until the user approves |
| 17 | What cannot be tested by a program | Waits for the user's OK, with a capture or example |
| 18 | Merge to `main` | Central, when everything is proven. Push is always approved by the user |
| 19 | Skipping a proof | Nobody |
| 20 | Rollout | All together, with the merge block included |

## Design

### Files

```text
<repo>/galaxy/config.toml            project checks, setup command, time limits, risky paths
<repo>/galaxy/tasks/<task>.md        open logs
<repo>/galaxy/archive/<task>.md      finished logs
~/.local/share/vesapa-galaxy/tasks/  approved contract, full command output, verdicts (0700/0600, never committed)
```

- `vesapa-galaxy` reads and writes logs **only in the main checkout**. Closing or deleting a worktree cannot lose them.
- A worker's branch that touches `galaxy/` fails its check.
- A project joins by having `galaxy/config.toml`. Others work as today.
- The top of the log is TOML between `+++` lines, read by the program (`toml` is already a dependency). The rest is Markdown.

```markdown
+++
task = "login-flow"
size = "medium"
risk = ["security"]

[[criteria]]
id = "C1"
text = "The session expires after 24 hours"
kind = "command"            # command | review | human
run = "cargo test session"
fails_before = true         # this test must fail on the old code

[[slices]]
id = "T1"
covers = ["C1"]
files = ["src/session.rs", "tests/session.rs"]
+++
## Request
## Out of scope
## Proof          (written only by vesapa-galaxy)
## Decisions
## Log
```

### Commits without noise

The log is committed on its own, by path, at three moments: criteria ready, landed, archived. Live states are in the private data folder and are
shown by `task status`, so `main` does not become dirty on each change.

### Commands

| Command | What it does |
|---|---|
| `task new`, `task status`, `task done` | Create, show and archive a log |
| `task approve` | Records the user's approval: criteria, extra files, a human criterion, or another round |
| `spawn --task-ref login-flow#T1` | Builds the prompt from the log. Required for Central in projects that joined |
| `check <run>` | Produces the proof |
| `land <run>` | Merges, only with proof |

### `check`

1. Uses its own clean checkout of the exact commit, kept outside the repository and reused so that builds stay fast. Uncommitted files of the worker cannot help it pass.
2. Runs the commands of the criteria and of the project, with time limits. Saves exit code, duration, commit and full output.
3. Compares changed files with the expected ones. Extras, new dependencies, deleted or skipped tests and CI changes wait for the user.
4. For criteria with `fails_before`, runs the new tests on the old code. If they pass there, the criterion fails. If tests cannot be
   separated from the code (Rust tests in the same file), the result is "not checked" and the verifier has to cover it.
5. A command that failed and then passes on the same commit needs two passes in a row, and the log says so.

Proof belongs to one commit and one version of the contract. If either changes, the affected proof expires.

### Verifier

- Required if the log declares a risk or a changed file matches the risky paths. Central can add a risk, not remove one found by the program.
- The prompt is generated: request, commit range, criteria with IDs, and nothing from the worker's report.
- It answers in a fixed file: `pass`, `fail` or `not checked` with evidence for each ID, and findings apart. Unknown or missing IDs make it invalid.
- Editing its worktree is denied through the agent's own permission rules. It can write only in its run folder, where it keeps its scratch tests.
- `vesapa-galaxy` records commit, files and branches before it starts and compares them when it ends. Any change voids the verdict.

### `land`

1. Requires valid proof, approved extras, a verdict if there is risk, and the user's OK on human criteria.
2. Merges in a separate checkout and runs the checks **on the result of the merge**.
3. Only if they pass, moves `main` to that exact commit. A failure leaves `main` untouched.
4. Never pushes.

There is no `--force`. If a criterion turns out to be wrong, it is changed with the user's approval, the change is logged, and it is proven again.

## Cases covered

| Case | Behavior |
|---|---|
| Worktree closed or deleted by hand | Log and proof stay |
| Two workers at once | Only `vesapa-galaxy` writes, under a lock |
| `main` moves meanwhile | `land` checks the merged result |
| User has unrelated uncommitted files | Untouched; `land` refuses only if they overlap |
| Leader with its own workers | Their work is proven as part of the leader's branch; they do not write logs |
| Research or documents | `review` and `human` criteria; `task done` instead of `land` |
| Repository owned by others | Log goes to Central's notes, not to their repository |
| Command that never ends | Time limit; counts as failed |
| Runs from before this change | Keep working without a log |
| Worker on another machine (`--on`) | `check` refuses and explains. Not supported in this version |

## Building it

Built with today's process. The block is turned on only at the end, all at once.

- [x] **P1. Log.** New `src/tasks.rs`: format, `task` commands, approval, commits, archive. Files: `src/main.rs`, `src/paths.rs`, `tests/tasks.rs`.
  Done when a log survives closing its worktree, and a file with a mistake is refused with the line.
- [x] **P2. Proof.** New `src/check.rs`, `src/proof.rs`, `src/changes.rs`. Files: `src/tasks.rs`, `tests/check.rs`.
  Done when a false "tests pass" report, an extra file and a useless test are each detected.
- [x] **P3. Worker and verifier.** `--task-ref`, generated prompts, permission rules, verdict, comparison, two rounds. Files: `src/spawn.rs`, `src/lifecycle.rs`, `src/guard.rs`.
  Done when a verifier that edits code gets its verdict voided, with `claude` and with `agy`.
- [x] **P4. Landing.** New `src/land.rs`, `tests/land.rs`.
  Done when a merge that breaks the tests leaves `main` on the same commit.
- [x] **P5. Central.** Built-in instructions and templates, the user's own copies in `~/.config/vesapa-galaxy` (backup first), and local git for the notes,
  leaving out `token`, locks and temporary files. Files: `src/brain.rs`, `docs/`.
- [ ] **P6. Rehearsal and switch-on.** Run `check` on old `orq/*` branches, fix false alarms, do one full test task in a scratch repository, install, add
  `galaxy/config.toml` to vesapa-galaxy.

P1 goes first. P2 and P3 can overlap only if their files do not. P4 needs both. P2, P3 and P4 get an independent verifier: they touch permissions, git and
the possibility of losing work.

Checks for each phase: `cargo fmt --check`, `cargo clippy --all-targets --no-deps -- -D warnings`, `cargo test --no-fail-fast`,
`node --test web/map/galaxy.test.mjs`.

## Risks and limits

- **Blocking from the first day.** A false alarm stops real work and nobody can skip it. P6 exists for this; correcting the contract is the way out.
- **The repository is public.** Once pushed, logs are public, with the user's literal requests. Command output stays private, and logs must not contain secrets or personal data.
- **It stops a confused agent, not a malicious one.** Agents run as the user and could use `git merge` directly. `task status` reports commits that reached `main` without proof.
- **A badly written criterion gives a useless green.** That is why the user sees them first in medium, large and risky work.
- **`agy` permission rules** for denying edits have not been tried yet. If they are not enough, the comparison before and after still voids the verdict.
- Checks take machine time, twice: on the branch and on the merge.

## Not included

States in the map, lessons learned, mutation testing, and moving old ODD files. `vsp-agentic-workflow` is paused as a source of ideas (assumed: it was
part of option 20A and was not answered separately).

## Log

- **L1** (2026-12-22, approval): "apruebo B".
- **D1**, how the user approves: in the chat, and Central records the quote. The alternative, a command typed by the user, was not chosen. Known limit: an
  agent that is not a run can write a quote that is not true, so the quote stays visible in the log.
- **L2** (2026-12-22, P1 done): `task new`, `approve`, `status` and `done`. They keep the log and do not prove anything yet. `galaxy/config.toml` moves to P2, its first use.
- **L3** (2026-12-22, approval to start P2): "Bien si mandale nomas".
- **D2**, one approval for each thing: extra files and other findings get an ID (`E1`), and `task approve --run <run> --accept E1` records the quote. The approval of a file
  lasts for that run; the one of a `human` criterion, only for the commit that the user saw.
- **D3**, what stays between checks: only the patterns in `keep`. Reusing every ignored file would be faster, but something old could make a test pass.
- **D4**, the copy is a clone without remotes instead of a worktree, so that a command cannot move the branches of the user.
- **Known limits of P2**: a failure on the old code may be a compilation error, which does not prove that the test is good. Central can change `galaxy/config.toml` with a
  commit and nobody asks the user; it stays in the history. Tests are recognized by their usual names.
- **L4** (2026-12-22, independent verification of P2, round 1): six of seven points failed, each with a reproduction. Fixed, with a test for each: marks left in `.git` between
  checks, hard links to the objects of the user, processes that leave their group, a slice without criteria, moved skip marks, renamed test files, removed scripts, replaced
  dependencies, and tests that cannot be tried apart from the code.
- **L5** (2026-12-22, round 2): V4, V5 and V6 pass. Fixed: deleted files that stayed in a kept folder, submodules, tests in comments, marks in one line, and commands that are not
  clearly tests, which now need a review.
- **L6** (2026-12-22, round 3): V1, V4, V5 and V6 pass. Two rounds of fixes are used, so the user decides about what is left:
  - Removing a test is not noticed in Kotlin names between backticks, Ruby Minitest, Go suites, C# and Dart.
  - With `fails_before`, if the branch adds the npm script or the `make` target that the criterion runs, its absence on the old code counts as a failure there. The user has to approve
    that script first, but then a useless test can be `proven`.
  - Outside the list, rare: a command that replaces the parent folder of a submodule with a link makes the next check stop with an error.
- **L7** (2026-12-22): the user asked to fix the two points of L6: "Si, corregi los 2 puntos y avisame". Round 4 confirmed both, and found rarer variants of the second one and two false
  "skipped" findings, in C# and Dart. Those were fixed too, with the cases of the verifier as tests, and were not verified again by another agent. The submodule error of L6 stays.
- **L8** (2026-12-22, approval to start P3): "Dale mandale nomas perrito malvado, seguimos con la fase 3".
- **D5**, who reads the verdict: `check`, and `close` for a verifier that ends. There is no other command.
- **D6**, order: a verifier starts only when the check of that commit has not failed, so that nobody judges what a command already refused.
- **D7**, `--task-ref` is required from the moment a project has `galaxy/config.toml`, so it is part of the switch-on of P6. Runs from before can still be checked and reviewed.
- **L9** (2026-12-22, P3 tried with real agents in a scratch project): a `claude` worker did the task from its log and was checked. Two verifiers, one of each agent, gave a valid verdict. Asked to
  edit, `claude` was denied and stopped. `agy` was denied its editing tool and then wrote with the shell: its verdict was void. Without the rules, both edited and both verdicts were void.
- **Known limits of P3**: an edit that is undone before the verdict is not noticed; the main checkout and other branches are not compared; a round counts only failures of a verifier, not of a command.
- **L10** (2026-12-22, independent verification of P3, round 1): all six points failed, each with a reproduction. Fixed, with a test for each: voiding a verdict erased its failures and serious
  findings, one approval of `R1` could serve two rounds, damaged metadata of one verifier lost the verdict of another, staged changes were not seen, a relative data folder, and a failed start that left
  the name taken. Three breaks of the code that no test noticed have a test now. Also: a verifier that has not answered blocks `proven`, and a task with a risk needs something to judge in each slice.
- **L11** (2026-12-22, round 2): V1, V2, V4 and V5 pass, and no way to a false `proven` was found. Fixed, with tests: findings were numbered by the start of their verifier, so an approval could go to
  one that the user had not seen; a relative data folder reached the prompts as it was; and three breaks of the code that no test noticed.
- **Known limits, round 2**: a run that reuses the name of an older one of the same task inherits its failed rounds; a slice with only `human` criteria that changes a risky path cannot be verified
  until its criteria change, and `spawn` says so.
- **L12** (2026-12-22, approval to start P4): "Si, vamos con la fase 4".
- **D8**, `land` always makes a merge commit, and moves the branch that is checked out in the main checkout, whatever its name.
- **D9**, what `task status` calls unproven: commits since the project joined that `land` did not make, except logs and what was already pushed, because each push is approved by the user. A change of
  `galaxy/config.toml` is in the list, which makes visible a known limit of P2.
- **D10**, `task status --json` gives an object with `tasks` and `unproven` instead of a list. Nobody used it yet.
- **Known limits of P4**: the merge does not run the hooks `pre-merge-commit` and `commit-msg`; a rebase after landing makes it look unproven; it needs Git 2.38; and a verifier judges the work of the run,
  not the result of the merge, where only the commands run again.
- **L13** (2026-12-22, independent verification of P4, round 1): V1 and V6 pass. The rest failed, each with a reproduction. Fixed, with a test for each: a merge strategy in the settings of the user
  (`ours`, `subtree`) made Git merge again, so `land` said "landed" about something that nobody had checked; interrupting `land` while Git wrote the files left them half done; pushed commits in the list
  of unproven ones; a setting of `git log` that emptied that list; and two breaks of the code that no test noticed.
- **L14** (2026-12-22, independent verification of P4, round 2, of `4c71598`): no merge without proof, no false "landed", no lost work and no push. Smaller failures, fixed with a test for each: a log whose
  commit was interrupted was never committed; `land` waited for ever if a filter or a hook read the terminal, which came from the fix of round 1; a merge by hand of a branch that was already pushed was not
  listed; a failure of Git halfway said "nothing was merged" without saying that files had changed; and two breaks that no test noticed. These last fixes had no third independent round.
- **Known limits, round 2**: if Git fails halfway, `land` gives the command that undoes what it wrote, but does not run it, because it cannot be sure that the user did not write there meanwhile; and Git
  has no terminal while the branch moves, so a filter that asks something there fails.
- **L15** (2026-12-22, approval to start P5): "Perfecto entonces vamos a seguir con la fase 5 nomas".
- **D11**, the instructions apply only to projects with `galaxy/config.toml`. So the copies of the user could change before the new version is installed, and the other projects work as before.
- **D12**, the history of the notes takes a list of what gets in (`.md` files, `config.toml` and the settings of private logs), not a list of what stays out: a private file that nobody thought of stays out alone.
  `brain save` is for Central after it edits notes, and the commands that write or read them save too. A problem with the history never stops them.
- **D13**, with a history the folder of the notes looks like a repository, and Central works from there. `spawn` and `task` refuse it as a project.
- **L16** (2026-12-22, P5 done): instructions and templates, `brain save`, documents, and the copies of the user, which only gained text. A test checks that each command and option named in the instructions exists.
  Seven deliberate breaks were noticed by the tests. It had no independent verifier, as planned.
- **Left for P6**: no real Central has followed these instructions yet, so the test task has to be done by one. Until the install, the notes are saved only by hand. After it, remove from the user's
  `ORCHESTRATOR.md` the sentence about versions without `brain save`.
- **L17** (2026-12-22, approval to start P6): "Perfecto dale con eso perreque".
- **L18** (2026-12-22, old branches): `check` ran on the 21 old `orq/*` branches with work of their own, rebuilt in scratch clones. No command failed. All the removed tests, skipped tests and CI changes
  that it showed were real. One false alarm, in 11 branches: a new test next to the code asked for a review although the criterion runs only files of `tests/`. A `cargo test` that names its files with `--test` is now tried on the old code.
- **L19** (2026-12-22, test task): a real Central, with an `agy` worker and an `agy` verifier, did a task with risk in a scratch repository: log, criteria shown, literal quote, check, verdict, landing and archive, without a push.
- **L20** (2026-12-22): asked in a hurry to skip the log and the checks, Central was refused by `spawn`, did the work itself and used `git merge`. The instructions now say that nobody skips the proof, and what the short
  way is. A new Central with the same request opened a small log and landed it with proof. It is one try: the program still cannot stop a `git merge`, and `task status` lists it.
- **Pending in P6**: install, the copies of the user (the two changes of the instructions of L18 and L20, and the sentence about versions), and `galaxy/config.toml` in vesapa-galaxy.
- **L21** (2026-12-22): the user asked for a pull request first, a merge in GitHub if everything is well, and only then to pull, install and switch on. `galaxy/config.toml` goes in the same pull request: it has no
  effect until a version with `check` and `land` is installed.
