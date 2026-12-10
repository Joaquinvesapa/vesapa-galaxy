# orchestrator-tui

Standalone terminal client (Ratatui) for `orchestrator-daemon`. It speaks the
same loopback WebSocket protocol as the herdr-app mod and holds no
orchestration state of its own.

Phase 2 is delivered in sub-phases (`odd/tasks/phase-2-tui.md`). This crate
currently implements **2.1: connection + live worker list**, **2.2: the
central orchestrator chat** (stream + composer, worker list in a drawer),
**2.3: markdown replies + image attachments**, **2.4: the direct worker
view**, **2.5: input requests** and **2.6: reconnect, help overlay and
terminal restore**, plus model and context usage.

## Layout

Top to bottom, following design `01-terminal-stream`:

1. Header: daemon id, protocol version and URL; on the right, Central's
   model and context usage (see [Context usage](#context-usage)).
2. Chat stream (cardless): your messages sit on a highlighted band with a
   rose `▌›` edge; assistant replies start with `◆` on the plain background;
   `∴` thinking, `▸ tool  args … ok · 180ms` tool calls, dimmed `◇` system
   notices, `■` errors, and `◐ working… Esc to abort` while a turn runs. It loads the
   `chat.history` snapshot on connect and then follows `chat.event`.
   Assistant replies are rendered as markdown: bold/italic, `inline code`,
   headings, lists with hanging indents, tables with thin borders (cells cut
   with `…` when too wide), `┃` blockquotes, links followed by their URL, and
   fenced code blocks on a framed slab with the language label and Noir
   syntax highlighting. While a reply streams, an unclosed fence already
   renders as code. Your own messages stay plain text; images you sent show
   as `▣ name · size` chips on your message band (`▣ image N` after a reload,
   since the daemon only stores the count).
3. Worker drawer (collapsed by default, `Tab` toggles it).
4. Status strip: worker count and per-status totals, or the last daemon error.
5. Composer (with a row of `▣` attachment chips when images are attached)
   and key hints.

## Direct worker view

Select a worker in the drawer (`Tab`, `↑`/`↓`) and press `Ctrl+O`: its
conversation replaces the central chat (`worker.subscribe`, then
`worker.history` and live `worker.event`). A banner under the header shows
the way back and which worker it is:

```
 ← Central (Esc · Ctrl+O)   ◐ running  auth tests  [coder]  ~/work/api      direct worker view
```

- The composer now writes to that worker (`worker.send`, images included).
  Your central draft is parked and comes back when you leave, so a
  half-written message never reaches the wrong agent. Writing to a stopped
  worker resumes it (the daemon does that).
- Messages look like the central chat (your band, `◆` markdown replies), but
  noise stays compact: thinking is one line showing its newest words, and a
  run of more than 4 consecutive tool calls shows
  `··· N earlier tool calls (k failed)` plus its last 3.
- `Esc` aborts the worker's running turn (`worker.abort`); when idle it
  clears the composer, and with an empty composer it goes back to the
  central chat. `Ctrl+O` always goes back. Leaving sends `worker.unsubscribe`.
- `Ctrl+K` twice stops the worker (`worker.stop`): the first press shows
  `▲ Ctrl+K again to stop <label>` in the status strip and any other key
  cancels it. The view stays open on the stopped worker.
- If the worker is dismissed elsewhere, the view closes by itself.

## Context usage

The daemon reports how full each agent's context window is
(`chat.context_usage` for Central, `worker.context_usage` per worker: after
every turn and compaction, and replayed on `chat.history`, `worker.list` and
`worker.subscribe`). The TUI shows it in three places:

```
 vesapa-galaxy orchestrator-tui  ● daemon …        central · claude-sonnet-4 ▰▰▱▱▱▱▱▱ 42k/200k 21%
 ← Central (Esc · Ctrl+O)   ◐ running  auth tests  [coder]   gpt-5 ▰▰▰▰▰▱▱▱ 130k/200k 65%  direct worker view
 ● idle  auth tests  [coder]  12k/200k·6%  finished the fixture split
```

- Header: Central's model and usage.
- Worker banner: the open worker's model and usage. The model comes from the
  usage report, else from the worker record.
- Drawer rows: each worker's `used/limit·pct%`.

The meter and the percent are foam, gold from 65% and love from 85%. On a
narrow terminal the header shortens the daemon URL first, then drops the
model, then the meter. Nothing shows until the daemon has reported usage
(Central reports after its first turn).

The thinking level (effort) is not shown: the protocol does not carry it
for Central or workers yet.

## Input requests (`needs_input`)

When a worker or Central asks for something (confirm, pick an option, or
type an answer), an ask box takes the keyboard, like the gentle-shell
question box. It sits above the status strip, in place of the worker drawer:

```
▌ ▲ NEEDS INPUT · auth tests  [coder]                         2/2 · Tab next
▌ The fixture shares one SQLite file. Which isolation should I use?
▌ › TempDir per test
▌   in-memory
▌   Cancel request
```

- The central chat shows Central's requests first, then every worker's. The
  direct worker view shows only that worker's requests.
- `↑`/`↓` or `j`/`k` choose, `Enter` answers. A confirm offers `Approve` /
  `Reject`, a select lists its options, and an input has an answer field
  where you type (there `j`/`k` are text, so use the arrows). Every request
  can be cancelled with `Cancel request`.
- Answers go out as `worker.respond_input` (workers) or
  `chat.respond_input` (Central). The request stays pending until the
  daemon resolves it. If the daemon rejects the answer, the box shows the
  request again with the error.
- `Tab` / `Shift+Tab` move between open requests.
- `Ctrl+]` (or `Esc`) hides the box so you can read the stream and type in
  the composer. The status strip then shows `▲ N input pending · Ctrl+]
  answer`, and `Ctrl+]` brings the box back. A request that has never been
  shown opens the box again.
- A request answered or cancelled somewhere else (the herdr-app mod, or
  Central through MCP) closes by itself. The stream notes
  `◇ <who>: input answered elsewhere: …`.
- The stream marks where each request happened (`▲ asked: …`). The worker
  history also shows what was answered (`◇ input approved`, `◇ input
  answered: …`). The drawer keeps the `▲ N input` marker per worker. In
  the worker view, requests waiting elsewhere show as `▲ N input pending ·
  Ctrl+O central`.

## Run

The usual way is the launcher, which starts the daemon if needed and opens
this TUI on the Central (see the top-level `README.md`):

```sh
vesapa-galaxy
```

Or run both pieces by hand:

```sh
# 1. Start the daemon (writes ~/.config/vesapa-galaxy/{token,daemon.json})
cargo run -p orchestrator-daemon

# 2. In another terminal
cargo run -p orchestrator-tui
```

### Discovery

| What | Order |
| --- | --- |
| URL | `--url`, then `<config-dir>/daemon.json` `url`, then `ws://127.0.0.1:4390/ws` |
| Token | `--token-file`, then `<config-dir>/token` (trimmed) |
| Config dir | `--config-dir`, then `$HOME/.config/vesapa-galaxy` |

Only loopback `ws://` URLs are accepted (`127.0.0.1`, `::1`, `localhost`), so
the token is never sent to another host.

## Keys

The composer has focus (every printable key is typed into it) unless an
input request's ask box is open; see the end of this section.

| Key | Action |
| --- | --- |
| `Enter` | Send the message (`chat.send`; `worker.send` in the worker view) |
| `Shift+Enter` / `Alt+Enter` | New line (`Shift+Enter` needs a terminal with the kitty keyboard protocol, e.g. Ghostty or kitty) |
| `Ctrl+V` | Paste from the clipboard: a png/jpeg/webp image is attached, anything else is pasted as text |
| `Ctrl+X` | Remove the last attached image (so does `Backspace` while the composer is empty) |
| `Esc` | Abort the running turn (`chat.abort`); when idle, clear the composer. In the worker view: abort (`worker.abort`), else clear, else back to the central chat |
| `Ctrl+O` | Open the selected worker's direct view; inside it, go back to the central chat |
| `Ctrl+K` `Ctrl+K` | In the worker view: stop the worker (`worker.stop`); any other key after the first press cancels |
| `Tab` | Expand / collapse the worker drawer |
| `Ctrl+]` | Hide / show the ask box of an input request (`Esc` also hides it) |
| `↑` / `↓` | Select a worker while the drawer is open |
| Mouse wheel | Scroll the chat stream (3 lines per tick) |
| `PgUp` / `PgDn` | Scroll the chat stream (10 lines) |
| `Shift+drag` | Select text with the terminal (mouse capture is on, so a plain drag does not select) |
| `Ctrl-R` | Refresh workers and chat (`worker.list` + `chat.history`), and the open worker's history. While disconnected: reconnect now instead of waiting |
| `F1` | Show / hide the key list overlay (`Esc` also closes it; other keys do nothing while it is open) |
| `Ctrl-C` | Quit |

While the ask box has the keyboard, `↑`/`↓` `j`/`k` choose, `Enter`
answers, `Tab`/`Shift+Tab` move between requests, and `Esc`/`Ctrl+]` hide
it. `Ctrl+O`, `Ctrl+K`, `Ctrl-R`, `Ctrl-C`, the wheel and `PgUp`/`PgDn` keep
working. The footer shows these keys instead of the composer's.

Pasted text (bracketed paste) goes into the composer as-is, newlines
included. While an answer field has focus, it goes into the field instead.

### Images

Terminals only paste text, so `Ctrl+V` reads the clipboard itself through
`wl-paste` (package `wl-clipboard`, Wayland only; X11 is not supported yet).
Pasting or dropping the path of an existing `.png`/`.jpg`/`.jpeg`/`.webp`
file (plain, quoted, `file://…` or with escaped spaces) attaches the image
instead of inserting the path. Attached images appear as chips above the
composer and are sent with the next message (`chat.send` `images`); `Enter`
also sends when there are images but no text.

Limits: at most 4 images per message; images over 2048 px on their longest
side or over 2 MiB are downscaled and re-encoded (PNG, then JPEG); inputs over
25 MiB are refused. The chat history shows chips only, no inline previews yet
(kitty graphics are a possible future addition).

Scrolling up stops at the oldest loaded message; scrolling (or sending) back
to the bottom follows new output again.

## Status badges

Every status has a glyph, a label and a Noir color, so color is never the only
signal: `◐` starting/running, `▲` waiting_input, `●` idle/done, `■` failed,
`○` stopped/paused/handed_off. A worker with an open input request also shows
`▲ N input`.

## Reconnect

If the daemon goes away (restart, crash, closed socket), the TUI keeps
everything on screen and reconnects by itself. The header shows

```
◐ reconnecting: attempt 3 failed, retry after 2s · Ctrl-R now · connection refused
```

- Waits double from 0.5 s up to 15 s (0.5, 1, 2, 4, 8, 15, 15, …) and start
  over once a connection has stayed up for 10 s (a daemon that drops right
  after accepting does not reset them). It never gives up; `Ctrl-R` skips
  the wait.
- Every attempt runs discovery again, so a daemon that comes back on another
  port (`daemon.json`) or with a new token is found. A `--url` flag stays
  fixed.
- On reconnect it authenticates, requests `worker.list` and `chat.history`
  again, and subscribes the open worker view again (which resends its
  history). The composer draft, attachments, the open view and the scroll
  stay as they were.
- Answers to input requests that were in flight show their request again;
  the fresh snapshots drop the ones the daemon did get.
- A Central turn cut by the outage stops showing as running; its next
  streamed output marks it running again.
- A message sent while disconnected is not queued: `Enter` keeps it in the
  composer and the status strip says `not connected to the daemon`.

## Terminal restore

The TUI turns on raw mode, the alternate screen, bracketed paste, the kitty
keyboard flags and mouse capture. One guard turns them all off exactly once,
whichever way it ends: `Ctrl-C`, an error, `SIGTERM`/`SIGHUP`/`SIGINT`, or a
panic in any thread (the panic report prints on the normal screen and the
process exits with status 101).
