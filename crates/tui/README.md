# orchestrator-tui

Standalone terminal client (Ratatui) for `orchestrator-daemon`. It speaks the
same loopback WebSocket protocol as the herdr-app mod and holds no
orchestration state of its own.

Phase 2 is delivered in sub-phases (`odd/tasks/phase-2-tui.md`). This crate
currently implements **2.1: connection + live worker list** and **2.2: the
central orchestrator chat** (stream + composer, worker list in a drawer).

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
   renders as code. Your own messages stay plain text.
3. Worker drawer (collapsed by default, `Tab` toggles it).
4. Status strip: worker count and per-status totals, or the last daemon error.
5. Composer and key hints.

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
| `Esc` | Abort the running turn (`chat.abort`); when idle, clear the composer |
| `Tab` | Expand / collapse the worker drawer |
| `↑` / `↓` | Select a worker while the drawer is open |
| Mouse wheel | Scroll the chat stream (3 lines per tick) |
| `PgUp` / `PgDn` | Scroll the chat stream (10 lines) |
| `Shift+drag` | Select text with the terminal (mouse capture is on, so a plain drag does not select) |
| `Ctrl-R` | Refresh workers and chat (`worker.list` + `chat.history`) |
| `Ctrl-C` | Quit |

Pasted text (bracketed paste) goes into the composer as-is, newlines included.

Scrolling up stops at the oldest loaded message; scrolling (or sending) back
to the bottom follows new output again.

## Status badges

Every status has a glyph, a label and a Noir color, so color is never the only
signal: `◐` starting/running, `▲` waiting_input, `●` idle/done, `■` failed,
`○` stopped/paused/handed_off. A worker with an open input request also shows
`▲ N input`.

The connection does not reconnect yet (sub-phase 2.5). If the daemon goes
away, the header shows `disconnected` and you restart the TUI.
