# orchestrator-tui

Standalone terminal client (Ratatui) for `orchestrator-daemon`. It speaks the
same loopback WebSocket protocol as the herdr-app mod and holds no
orchestration state of its own.

Phase 2 is delivered in sub-phases (`odd/tasks/phase-2-tui.md`). This crate
currently implements **2.1: connection + live worker list**, **2.2: the
central orchestrator chat** (stream + composer, worker list in a drawer) and
**2.3: markdown replies + image attachments**.

## Layout

Top to bottom, following design `01-terminal-stream`:

1. Header: daemon id, protocol version and URL.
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

## Run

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

The composer always has focus: every printable key is typed into it.

| Key | Action |
| --- | --- |
| `Enter` | Send the message (`chat.send`) |
| `Shift+Enter` / `Alt+Enter` | New line (`Shift+Enter` needs a terminal with the kitty keyboard protocol, e.g. Ghostty or kitty) |
| `Ctrl+V` | Paste from the clipboard: a png/jpeg/webp image is attached, anything else is pasted as text |
| `Ctrl+X` | Remove the last attached image (so does `Backspace` while the composer is empty) |
| `Esc` | Abort the running turn (`chat.abort`); when idle, clear the composer |
| `Tab` | Expand / collapse the worker drawer |
| `↑` / `↓` | Select a worker while the drawer is open |
| Mouse wheel | Scroll the chat stream (3 lines per tick) |
| `PgUp` / `PgDn` | Scroll the chat stream (10 lines) |
| `Shift+drag` | Select text with the terminal (mouse capture is on, so a plain drag does not select) |
| `Ctrl-R` | Refresh workers and chat (`worker.list` + `chat.history`) |
| `Ctrl-C` | Quit |

Pasted text (bracketed paste) goes into the composer as-is, newlines included.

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

The connection does not reconnect yet (sub-phase 2.5). If the daemon goes
away, the header shows `disconnected` and you restart the TUI.
