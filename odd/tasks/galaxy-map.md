# Galaxy map: live view of the orchestration

Status: **done** (2026-12-17). All six phases are checked off below; later work on the same parts lives in other files of `odd/tasks/`.

## Goal

`vesapa-galaxy map` opens a window with the orbital system (mockup 1, `orq/galaxy-mockups` at `cbff4d8`)
fed by the real Central, projects and workers, updated live, with a click that takes the user to a worker's terminal.

## Decisions already made by the user

- Web page in a window of the Brave that is already running, served by Rust. Not Chromium apart, not a herdr-app mod.
- Ships only fly for real events: out when a worker receives an order, back when it finishes a turn.
- Projects show up as they are used; nothing is registered in advance.
- Own design: orbital system, Rose Pine Noir, real Solar System names, colored planets, moving orbits, fleet of four ships.
- Full map, compact map for small windows, list for about an eighth of a screen.

## Approach

- **On demand, not a daemon.** The server lives while a map window is connected and exits about 30 s after the last one
  closes. A second `vesapa-galaxy map` focuses the open window. No database: `hc`, `runs/*/meta.json` and the brain stay
  the only sources. This narrows the S2 rule ("no daemon, no custom UI") instead of dropping it; update the brain note.
- **No polling of `hc`.** One `hc events` process gives a full snapshot and then each change. A change only names the terminal
  and what changed (`labels`, `status`...), so the server re-reads that terminal with `hc get`.
- **No new dependencies.** Four local routes (page, state, event stream, open terminal) over `std::net`.
- **Page embedded in the binary** with `include_str!`, so `cargo install` is still the whole install.

### Security

- Bind to `127.0.0.1` only, random token per run, `Host` and `Origin` checks.
- `hc events` carries each terminal's full `argv`, which includes prompts and environment paths. The server sends the page an
  explicit list of fields and never forwards raw terminals.
- The page can only ask to open the terminal of a known slug. It cannot send text, run commands or close anything.

## Where each thing comes from

| On screen | Source | Ready |
|---|---|---|
| Central and its state | terminal whose `cwd` is the brain and whose app is `claude-code` | yes |
| Last order | `last-prompt` in Central's transcript, found through `~/.claude/sessions/<pid>.json` (pid is a child of the `hc` pid) | yes, internal Claude Code format |
| Projects | `projects/*.md` in the brain plus `repo_name` in `runs/*/meta.json` | yes |
| Workers, role, branch, parent | labels, `parent`, `meta.json` | yes |
| Needs you / error, and why | `status.state` `blocked` / `error`, `status.kind`, `status.msg` | yes |
| To review | not working, `report.md` has content, no `closed_at` | yes |
| Stopped without a report | not working, no report, no `closed_at` | yes, new state for the page |
| Closed today, project age | `closed_at` | yes |
| Steps `3/7` | `progress` label (`hc label <slug> progress=3/7`) | yes |
| Verifier and what it reviews | `spawn --reviews <slug>` (`reviews` label and `meta.json`) | yes |
| Leader with its own workers | `parent` works, but closing a leader can lose work | phase 5 |

## Phases

### Phase 0: clear the ground
- [x] Merge `orq/claude-trust`: it changes `spawn.rs`, which phases 4 and 5 also touch. Merged as `a4bb513`; `fmt`, `clippy` and 85 tests pass.
- [x] Bring only page 1 and its shared files to `web/map/`. Pages 2 and 3 stay in the mockups branch.

### Phase 1: real data, no window
- [x] `src/map/` model: turns `hc`, run metadata and the brain into one state object; worker states as in the table.
- [x] `vesapa-galaxy map --json` prints it.
- [x] Tests with stub `hc` output: blocked, error, to review, stopped, orphan run (no terminal and no `closed_at`), unnamed terminal, other machines.
- Done when: the output matches `vesapa-galaxy ls` and `hc ls` on the real machine, and contains no prompt or `argv`.

### Phase 2: live window
- [x] Server, event stream, token, exit with the last window, open or focus the window.
- [x] Page reads live state instead of `data.js` and shows "disconnected" when the server is gone.
- [x] The existing list view with real workers, and "Abrir terminal" through `herdr-app do pane.focus`, or `terminal.peek` when it has no pane.
- Done when: spawning, blocking and closing a real worker shows up without reloading, and the click lands on it. Security checks pass in an independent review.
- **First useful version.**

### Phase 3: the real map
- [x] Positions computed from data, replacing the hand-placed ones: active projects on the near orbit, moons and labels by count and free side.
- [x] Planet and moon names assigned once and remembered, so a project keeps its planet. Beyond eight projects, planets go to the most recent ones and the rest share an asteroid belt with a count.
- [x] Changes applied in place: a new worker appears, a closed one leaves as a star, nothing else jumps.
- [x] Ships tied to real events: out when a worker receives an order, back when it finishes a turn.
- [x] Automated check of overlaps with 0, 1, 3, 8 and 12 projects and 0 to 8 workers, in the real tile sizes from the mockup work.
- Done when: that check is clean or falls back to the list, and the user approves it with real work running.

### Phase 4: comfort
- [x] Button in `herdr-app` to open the map.
- [x] Steps: workers report with `hc label <slug> progress=3/7`; template text plus an exact permission rule for `agy`.
- [x] Verifiers: `spawn --reviews <slug>`, stored as a label and in `meta.json`.

### Phase 5: leaders
- [x] `[nested-close]`: `close` refuses when there are live children or nested worktrees with changes.
- [x] `[nested-spawn]`: resolve the main checkout when `--repo` is a worktree.
- [x] Live test with a `claude` leader (2026-12-17): two workers, a `--reviews` verifier, six refusals, and `close` refused while children were open.
- [x] Live test with an `agy` leader (2026-12-17).

### Phase 6: motion
- [x] A new state is drawn at once where it ends, and everything that stays glides there from where it was; the layout does not change.
- [x] One ship per project drops new moons, picks up closed ones, and takes orders and reports, over one smooth curve along the orbit. Whoever needs the user never waits for it.
- [x] Planets and asteroids turn on small canvases, at full pace with workers and almost asleep without them.
- [x] Pure logic in `shared/motion.js` (errands, routes, who is on the way) with tests; `shared/paint.js` paints planets and engine light.
- [x] Buttons in the demo that start, add, finish and close workers through the same code as live data.

## How the work is split

- One worker per phase, on its own branch from updated `main`; Central reviews and merges before the next.
- Phases 1 and 2 are well specified (`agy`). Phase 3 needs visual judgment (`claude`), and shows something to the user early.
- Independent verifier for phase 2 (local server) and phase 5 (data loss).
- Checks in every phase: `cargo fmt --check`, `cargo clippy --all-targets --no-deps -- -D warnings`, `cargo test --no-fail-fast`.

## Risks

- **Automatic layout (phase 3) is the hard part.** Mitigation: the compact map and the list already exist as fallbacks.
- `last-prompt` and the sessions file are Claude Code internals. If they change, hide the order and keep the rest working.
- `kind` and `msg` depend on each agent. If missing, show "te necesita" without a reason.
- Not measured: memory of the page in the user's Brave with real data.

## Out of scope

Chat or sending text from the map, closing workers from the map, cost tracking, other machines' workers, several Centrals at once
(the state object keeps a list of Centrals so it can be added later).
