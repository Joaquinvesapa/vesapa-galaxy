# Vesapa Orchestrator (`herdr-app` Mod)

Native GPUI frontend for the `vesapa-galaxy` Rust orchestrator daemon (`orchestrator-daemon`), implementing **Direction 01 — Terminal Stream** (`design/orchestrator-workspace/01-terminal-stream.html`) with the **Noir Design System** (`design/system.md`: Rose Pine Noir palette + IBM Plex Serif / Sans / Mono typography).

All orchestration state, worker lifecycles, context rotation, and persistence live in the standalone daemon; this mod connects over localhost WebSocket (`ws://127.0.0.1:4390/ws`) using first-frame token authentication.

## Layout & UI Highlights

- **Single-pane, no internal worker sidebar**: Fills the full workspace pane on `base` (`#07040e`). Designed to embed cleanly as a primary workspace block (where `noir-tabs` renders the outer tab bar) or open via Command Palette.
- **Cardless `gentle-shell` chat stream** (`max_w(840)`):
  - User turns: `surface` (`#0f0a17`) strip with `2px` `rose` (`#ea9a97`) left bar, `›` prompt glyph, and `IBM Plex Mono`.
  - Assistant turns: open cardless `IBM Plex Sans` prose (`TextView.markdown`) with inline live streaming.
  - Tool calls: compact inline `IBM Plex Mono` traces (`▸ <tool> <args> ok · 120ms`) clickable to expand output in `crust` (`#020106`), with `start`/`end` events merged per `call_id` on history replay.
  - Inline `needs_input` prompt bars (`◆ NEEDS INPUT`, `3px` `gold` left bar) supporting `confirm`, `select`, and `input`.
- **Collapsible Worker Drawer above the composer**: Status strip with shape+color counts (`○ N working`, `◆ N needs you`, `● N done`) expands a hairline worker list; clicking a worker enters Direct Worker View (`← Volver a Central`, `Abort`, `Stop`).

## Install into `herdr-app`

```sh
vesapa-galaxy herdr install
```

It adds this panel and its button in the `noir` layout. See [docs/herdr-app-install.md](../../docs/herdr-app-install.md).

### Development

To run the panel straight from the checkout, link it from the root of the repository. If the installer already added its own, run `vesapa-galaxy herdr uninstall` first, and `install` again after linking: it keeps the link.

```sh
ln -sT "$PWD/clients/herdr-app-mod" ~/.config/herdr-app/mods/vesapa-orchestrator
```

Validate the mod before opening it:

```sh
herdr-app check "$PWD/clients/herdr-app-mod"
```

## Opening & Embedding

`mod.json` (`"place": "none"`) works both as an embedded layout block (e.g. referenced from a `herdr-app` layout JSON) and via Command Palette (`Ctrl+Shift+P` / `Cmd+Shift+P`):

- **Central — Vesapa Orchestrator (Tab)** — runs `tab.new` (`{ "name": "Central", "mod": "vesapa-orchestrator" }`).
- **Central — Vesapa Orchestrator (Overlay)** — runs `mod.open` (`{ "name": "vesapa-orchestrator" }`) with an overlay header and `Esc` close handling.

## Configuration

- **Daemon URL:** defaults to `ws://127.0.0.1:4390/ws`. Override via `props.url` (in a layout block or `tab.new` props) or `~/.config/vesapa-galaxy/daemon.json` (`{ "url": "ws://127.0.0.1:4390/ws" }` or `{ "host": "127.0.0.1", "port": 4390 }`).
- **Auth token:** read from `~/.config/vesapa-galaxy/token` (or `token_path` in `props` / `daemon.json`) and sent in the first WebSocket frame (`{ "type": "auth", "token": "..." }`).
