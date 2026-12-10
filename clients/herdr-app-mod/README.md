# Vesapa Orchestrator (`herdr-app` Mod)

Thin native GPUI frontend for the `vesapa-galaxy` Rust orchestrator daemon (`orchestrator-daemon`).
All orchestration state, worker lifecycles, context rotation, and persistence live in the standalone daemon; this mod connects over localhost WebSocket (`ws://127.0.0.1:4390/ws`) using first-frame token authentication.

## Install into `herdr-app`

Symlink this directory into `~/.config/herdr-app/mods/vesapa-orchestrator`:

```sh
ln -s /home/joaquinvesapa/work/vesapa-galaxy/clients/herdr-app-mod \
  ~/.config/herdr-app/mods/vesapa-orchestrator
```

Validate the mod before opening it:

```sh
herdr-app check ~/.config/herdr-app/mods/vesapa-orchestrator
```

## Opening the Orchestrator

Once linked, `mod.json` registers two Command Palette entries (`Ctrl+Shift+P` / `Cmd+Shift+P`):

- **Vesapa Orchestrator (Overlay)** — runs `mod.open` (`{ "name": "vesapa-orchestrator" }`) as a centered 86% dialog.
- **Vesapa Orchestrator (Tab)** — runs `tab.new` (`{ "name": "Orchestrator", "mod": "vesapa-orchestrator" }`) as a full tab pane.

### Optional Keybind (`~/.config/herdr-app/keys.json`)

Add a global shortcut under `"global"`:

```json
{
  "global": {
    "ctrl-shift-g": {
      "command": "mod.open",
      "args": { "name": "vesapa-orchestrator" }
    }
  }
}
```

Or open it in a dedicated tab instead:

```json
{
  "global": {
    "ctrl-shift-g": {
      "command": "tab.new",
      "args": { "name": "Orchestrator", "mod": "vesapa-orchestrator" }
    }
  }
}
```

### Optional Launcher Button (Custom Tab Bar / Chrome)

In a personal tab bar or chrome mod (e.g. a cloned `vesapa-tabs`), add a button calling:

```js
run("mod.open", { name: "vesapa-orchestrator" });
```

## Configuration

- **Daemon URL:** defaults to `ws://127.0.0.1:4390/ws`. Override via `props.url` (in a layout block or `tab.new` props) or `~/.config/vesapa-galaxy/daemon.json` (`{ "url": "ws://127.0.0.1:4390/ws" }` or `{ "host": "127.0.0.1", "port": 4390 }`).
- **Auth token:** read from `~/.config/vesapa-galaxy/token` (or `token_path` in `props` / `daemon.json`) and sent in the first WebSocket frame (`{ "type": "auth", "token": "..." }`).
