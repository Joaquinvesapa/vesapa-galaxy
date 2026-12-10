# orchestrator-tui

Standalone terminal client (Ratatui) for `orchestrator-daemon`. It speaks the
same loopback WebSocket protocol as the herdr-app mod and holds no
orchestration state of its own.

Phase 2 is delivered in sub-phases (`odd/tasks/phase-2-tui.md`). This crate
currently implements **2.1: connection + live worker list**.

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

| Key | Action |
| --- | --- |
| `j` / `↓` | Select next worker |
| `k` / `↑` | Select previous worker |
| `r` | Refresh the worker list (`worker.list`) |
| `q` / `Esc` / `Ctrl-C` | Quit |

## Status badges

Every status has a glyph, a label and a Noir color, so color is never the only
signal: `◐` starting/running, `▲` waiting_input, `●` idle/done, `■` failed,
`○` stopped/paused/handed_off. A worker with an open input request also shows
`▲ N input`.

The connection does not reconnect yet (sub-phase 2.5). If the daemon goes
away, the header shows `disconnected` and you restart the TUI.
