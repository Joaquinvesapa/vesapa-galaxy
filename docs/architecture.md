# vesapa-galaxy — Architecture

## 1. Purpose & Design Principles

`vesapa-galaxy` is a central agent-orchestration system: a single continuous orchestrator chat that spawns, monitors, queries, and coordinates multiple isolated worker agents running in parallel.

### Core Principles

1. **Agent-management domain, not ticket/project lock-in.**
   APIs, tools, data models, and crate identifiers use clear agent/worker terminology (`agent_spawn`, `agent_list`, `agent_status`, `agent_message`, `agent_stop`). Workers execute general tasks with an optional working directory—never hard-coded around tickets, repositories, or space metaphors.
2. **Core daemon strictly decoupled from frontends.**
   A standalone Rust daemon owns orchestration, worker lifecycles, context rotation, persistence, and runtime adapters. `herdr-app` is purely an optional visual frontend. The same daemon serves a standalone terminal TUI and any future native Rust desktop app without changing core logic.
3. **Runtime-agnostic adapters (orchestrator and workers).**
   Both the central orchestrator and individual workers run behind a common `AgentRuntime` abstraction. Phase 1 ships with `gentle-shell` (Pi `--mode rpc`); the design accommodates `vesapa-pi`, Claude Code, and other engines without rewriting orchestration.
4. **Role-based worker profiles.**
   Workers are instantiated from declarative profiles defining their system instructions, default runtime/model, allowed tools/MCP servers, isolation policy, and progress reporting cadence.
5. **Dual worker interaction.**
   Users can manage and answer workers through the central chat **and** open a direct view into any worker's live stream (Phase 1), with optional handoff to a real interactive terminal session later (Phase 3).

---

## 2. High-Level Topology

```
┌───────────────────────────┐   ┌───────────────────────────┐   ┌───────────────────────────┐
│ herdr-app Mod (Phase 1)   │   │ Standalone TUI (Phase 2)  │   │ Native Rust App (Future)  │
│ QuickJS + native GPUI     │   │ Ratatui (any terminal)    │   │ GPUI / iced               │
└─────────────┬─────────────┘   └─────────────┬─────────────┘   └─────────────┬─────────────┘
              └────────── ws://127.0.0.1:<port>/ws (token handshake) ─────────┘
                                              │
┌─────────────────────────────────────────────▼─────────────────────────────────────────────┐
│                                 orchestrator-daemon (Rust)                                │
│                                                                                           │
│  ┌─────────────────────┐  ┌──────────────────────────┐  ┌──────────────────────────────┐  │
│  │ Client Gateway (WS) │  │ Local MCP Server (HTTP)  │  │ State Store (SQLite)         │  │
│  │ chat + worker views │  │ agent_spawn/status/stop  │  │ registry, summaries, chains  │  │
│  └──────────┬──────────┘  └─────────────┬────────────┘  └──────────────┬───────────────┘  │
│             └───────────────────────────┼──────────────────────────────┘                  │
│                                         ▼                                                 │
│                           ┌───────────────────────────┐                                   │
│                           │     orchestrator-core     │                                   │
│                           │  WorkerManager · Profiles │                                   │
│                           │  ContextRotator · Events  │                                   │
│                           └─────────────┬─────────────┘                                   │
│                                         │ trait AgentRuntime                              │
│              ┌──────────────────────────┼──────────────────────────┐                      │
│              ▼                          ▼                          ▼                      │
│     [Pi RPC Adapter]           [vesapa-pi Adapter]       [Claude Code Adapter]            │
│     (Phase 1: gentle-shell)    (Phase 3)                 (Phase 3: Agent SDK)             │
└──────────────┬──────────────────────────┴──────────────────────────┴──────────────────────┘
               │
    ┌──────────┴──────────┐
    ▼                     ▼
┌────────────────┐   ┌────────────────┐  ┌────────────────┐
│ Central Agent  │   │ Worker A       │  │ Worker B       │   ...
│ (lean context) │   │ (role: coder)  │  │ (role: review) │
└────────────────┘   └────────────────┘  └────────────────┘
```

### Cargo Workspace Layout

```text
vesapa-galaxy/
├── Cargo.toml
├── docs/
│   └── architecture.md
├── crates/
│   ├── protocol/      # Shared wire types (WS daemon <-> clients, events, DTOs)
│   ├── core/          # Domain state, WorkerManager, ProfileLoader, ContextRotator, AgentRuntime + Pi RPC adapter
│   ├── daemon/        # Executable daemon: WS server, local MCP HTTP server, SQLite store, token auth
│   └── tui/           # Standalone Ratatui TUI client (Phase 2)
└── clients/
    └── herdr-app-mod/ # Thin QuickJS/GPUI mod for herdr-app (Phase 1)
```

---

## 3. Context & Memory Architecture

An LLM has no intrinsic memory; everything inside the prompt window is re-billed on every turn. The central orchestrator stays fast and bounded by splitting state across four tiers (informed by `gentle-dot`):

| Layer | Contents | Enters orchestrator prompt? |
|---|---|---|
| **1. Active context** | Orchestrator identity, recent user/assistant turns, tool results for current query | Yes (bounded) |
| **2. Compaction & session rotation** | Pi auto-compaction summaries; daemon rotates session file when idle past size/compaction thresholds (e.g., 20 MB or 10 compactions) by seeding a new Pi v3 `.jsonl` session with a hidden `custom_message` (`display: false`) containing the latest compaction summary (no extra model call), chaining files in SQLite for continuous UI history | Only latest summary |
| **3. Daemon registry (SQLite)** | Worker metadata, status, concise progress summaries (1–3 lines), pending input prompts, full event logs | **Never automatically** — queried on demand via MCP tools |
| **4. Long-term memory (Engram)** | Durable decisions, conventions, and cross-session knowledge | Only on explicit search |

### Strict Isolation Rule & Worker Reporting Protocol

**The central orchestrator never receives raw worker transcripts.**

- Each worker runs in its own isolated session and context window.
- Worker activity updates the daemon's registry continuously.
- Only compact, high-signal events surface to the orchestrator/user: structured handoff reports, milestone summaries, `waiting_input` requests, `completed`, and `failed`.
- Every worker receives a shared **Reporting Contract** via `SpawnSpec::append_system_prompt` (`orchestrator_core::report::WORKER_REPORT_INSTRUCTIONS`), structuring final replies with level-2 Markdown headings (`Status`, `Summary`, `Decisions Needed`, `Findings / Changes`, `Next Steps`, `Artifacts`, and optional `Details`).
  - Keeping the contract in human-readable Markdown preserves Direct Worker View readability and avoids adding MCP startup/token overhead to workers (`--no-mcp`).
  - `orchestrator_core::report` parses those sections tolerantly (handling code fences, numbered headings, and common aliases with plain-text fallback), extracts clean `latest_summary` lines, and priority-budgets proactive `[Worker update]` wakes so `Status`, `Summary`, `Decisions Needed`, `Artifacts`, and `Next Steps` are preserved ahead of verbose `Findings` or `Details`.
  - Whenever a wake exceeds its character budget or omits `Details`, the daemon persists the full untruncated message in SQLite (`worker_events`) and tells Central the exact `agent_result(...)` call (`section` or `offset`) to pull remaining content losslessly instead of messaging the worker to repeat itself.
- When the user asks "how is worker X doing?", the orchestrator calls `agent_status(id)` and gets a concise structured snapshot (plus `latest_result` metadata) instead of thousands of transcript tokens.

---

## 4. Local MCP Tool Surface (Engine-Neutral Orchestration)

Instead of binding orchestration tools to Pi-specific extensions, the daemon exposes a **local HTTP MCP server** (`http://127.0.0.1:<port>/mcp`) secured by a per-launch random bearer token. The central orchestrator connects to this MCP server regardless of whether it runs on `gentle-shell`, `vesapa-pi`, or Claude Code.

### Initial Orchestrator Tools

| Tool | Purpose |
|---|---|
| `profile_list` | List available worker profiles (id, description, default runtime/model, capabilities) |
| `agent_spawn` | Launch a worker with `{ profile, task, cwd?, label?, runtime?, model?, context? }` |
| `agent_list` | List active and recent workers with status, profile, label, and 1-line progress |
| `agent_status` | Return structured status, latest summary, `latest_result` metadata, pending input prompt, and recent milestones for one worker |
| `agent_message` | Send a follow-up instruction, steering message, or answer to a `waiting_input` worker |
| `agent_stop` | Gracefully abort/stop a worker |
| `agent_output` | Fetch a bounded tail of a worker's recent messages or tool outcomes on demand |
| `agent_result` | Read a worker's latest (or specific `event_seq`) full response losslessly from SQLite, with parsed report sections, `section` filtering, and `offset`/`max_chars` pagination |

---

## 5. Runtime Adapter Contract (`AgentRuntime`)

Both the central orchestrator and workers run behind the same Rust trait pair:

- **`AgentRuntime`**: spawns or resumes a session from a `SpawnSpec` (`runtime_id`, `cwd`, `system_prompt` / `append_system_prompt`, `model`, `thinking`, `mcp_config`, `tool_policy`, `isolation`, `session_path_or_id`).
- **`AgentSession`**: handle to a live agent process providing:
  - `send(message, images, delivery_mode)` (`Default | Steer | FollowUp`)
  - `abort()` → waits for settled state
  - `open_session(target)` (in-place switch or respawn depending on runtime)
  - `set_model(provider, model, thinking?)`
  - `respond_ui_request(request_id, response)`
  - `events()` → normalized async stream (`TextDelta`, `ThinkingDelta`, `ToolStart`, `ToolUpdate`, `ToolEnd`, `MessageEnd`, `TurnSettled`, `NeedsInput`, `CompactionStart/End`, `Error`, `Exited`)

### Phase 1 Adapter: Pi RPC (`gentle-shell --mode rpc`)

Verified against `@earendil-works/pi-coding-agent` v1.8.0 and `gentle-dot`'s supervisor:

- **Framing:** strict LF (`0x0a`) byte-delimited JSONL over stdin/stdout (never split on Unicode `U+2028`/`U+2029`). Stderr drained separately for diagnostics.
- **Correlation:** async request/response matched by `id`, never by arrival order.
- **Turn completion:** wait for **`agent_settled`**, never `agent_end` (auto-retry or compaction may follow) and never the immediate `prompt` response (`disposition: "started"|"queued"|"handled"`). Track a settled-run counter to prevent fast-settle races.
- **Safe session switching:** send `clear_queue`, then `abort`, wait for `agent_settled`, then send `switch_session` or `new_session`.
- **Disk flush barrier:** issue a `get_state` round-trip before reading session `.jsonl` files from disk.
- **Isolation & role injection:** dedicated `--home` / `--agent-dir` and `--session-dir`, generated `mcp.json`, and `--append-system-prompt <file>` for profile instructions.
- **Interactive requests:** map Pi `extension_ui_request` (`confirm`, `select`, `input`) to normalized `NeedsInput` events and return `extension_ui_response`.

### Future Adapters (Phase 3)

- **`vesapa-pi`:** expected to share the Pi `--mode rpc` wire protocol with wrapper-specific CLI flags (to be verified against `vesapa-pi` before implementation).
- **Claude Code:** wrap the official Agent SDK (preferable over undocumented raw stdin `stream-json` framing). Differences handled inside the adapter:
  - No native `steer` vs `followUp` queueing → daemon implements a fallback message queue.
  - No live `switch_session` → `open_session` respawns with `--resume <session_id>`.
  - System prompt appending (`SpawnSpec::append_system_prompt`, carrying profile instructions + `WORKER_REPORT_INSTRUCTIONS`) maps directly by joining entries with `\n\n` into `--append-system-prompt` / Agent SDK `systemPrompt: { type: "preset", preset: "claude_code", append }`. Workers emit Markdown rather than Claude-only `outputFormat: json_schema` so Direct Worker View and multi-turn chats stay natural while `orchestrator_core::report` and `agent_result` work identically across engines.
  - Emit the turn's final assistant output (`ResultMessage.result` / final assistant text block) as `AgentStreamEvent::MessageEnd { role: ChatRole::Assistant, text }` before `TurnSettled` so wake rendering and SQLite `agent_result` work without runtime-specific logic in core.

---

## 6. Worker Profiles & Lifecycle

### Declarative Profiles

Stored under `~/.config/vesapa-galaxy/profiles/*.toml` (with instructions inline or referencing a sibling `.md` file):

```toml
id = "coder"
name = "Code Implementer"
description = "Implements scoped changes, runs tests, and reports concise status."
runtime = "gentle-shell"
# model = "provider/model-id"
# thinking = "medium"
instructions = """
Work methodically in the assigned directory. Keep updates concise and factual.
If a product decision or risky action requires human approval, ask clearly and wait.
"""

[isolation]
read_only = false
load_context_files = true

[tools]
# allow = [...]
# deny = [...]
mcp_servers = []

[progress]
report_every_seconds = 60
report_on_tool_milestone = true
```

### Worker States

```
starting ──► running ◄──► waiting_input
                │  ▲
                ▼  │
               idle ◄──► paused ◄──► handed_off (Phase 3: interactive terminal)
                │
                ▼
       completed / failed / stopped
```

### Dual Interaction Model

1. **Central chat + Direct worker view (Phase 1):**
   - Users can ask the orchestrator for status or tell it to relay instructions/answers to any worker.
   - Users can also select any worker in the UI (`herdr-app` mod or TUI) to open its **direct view**: live streaming messages, tool calls, inline `NeedsInput` prompts, and a direct input box talking straight to that worker's RPC session.
2. **Interactive terminal handoff (Phase 3):**
   - For cases where full native agent TUI control is wanted, the daemon can pause a worker's RPC process and launch an interactive terminal pane (`gentle-shell --session <path>` or `claude --resume <id>`) via `herdr-core` / `~/.config/herdr-app/herdr-app.sock` (or the user's current terminal).

---

## 7. Client Protocol & Security (Daemon ↔ Frontends)

### Transport & Authentication

- **Endpoint:** `ws://127.0.0.1:<port>/ws` (loopback only, configurable port).
- **Why localhost WebSocket (not Unix socket only):** `herdr-app` QuickJS mods expose native Rust `WebSocket.connect` (`tungstenite`) and `fetch`, but no Unix socket client. Using localhost WS lets `herdr-app`, the Ratatui TUI, and a future native Rust app speak the **exact same protocol**.
- **Auth:** Daemon generates a random 256-bit token in `~/.config/vesapa-galaxy/token` (`0600`). Because `herdr-app`'s `WebSocket.connect` blocks `Authorization` headers, the client reads the token from disk and sends `{ "type": "auth", "token": "..." }` as the **first WebSocket frame**. Unauthenticated sockets are closed immediately; non-local `Origin` headers are rejected.

### Core Messages (v1)

- **Client → Daemon:**
  - `auth { token }`
  - `chat.send { text, images? }`, `chat.abort`, `chat.history { cursor?, limit? }`
  - `worker.list`, `worker.subscribe { worker_id }`, `worker.unsubscribe { worker_id }`
  - `worker.send { worker_id, text, mode? }`, `worker.abort { worker_id }`, `worker.stop { worker_id }`
  - `worker.respond_input { worker_id, request_id, response }`
  - `profile.list`
- **Daemon → Client:**
  - `auth.ok { version, daemon_id }` / `auth.error`
  - `chat.snapshot` / `chat.event` (streaming deltas, tool cards, settled)
  - `worker.snapshot` / `worker.updated` (registry metadata, status, 1-line summary)
  - `worker.event` (stream for subscribed direct-view clients)
  - `worker.needs_input { worker_id, request_id, prompt, options? }`
  - `chat.context_usage { usage? }` / `worker.context_usage { worker_id, usage }` (`{ tokens?, context_window, percent?, model? }`; pushed after turns and compactions, replayed on `chat.history`, `worker.list` and `worker.subscribe`)
  - `error { code, message }`

### Client Connection Lifecycle

The daemon keeps no per-client state beyond the socket, so a client that loses the connection recovers by repeating its bootstrap. The standalone TUI does this automatically:

1. Re-run discovery (`daemon.json` URL, `token` file) on every attempt, so a daemon restarted on another port or with a new token is found again.
2. Retry with exponential backoff (0.5 s doubling to a 15 s cap, reset once a connection stayed up 10 s; a manual "reconnect now" skips the wait). View state (drafts, open worker view, scroll) is kept meanwhile.
3. After `auth.ok`: request `worker.list` and `chat.history` again and re-send `worker.subscribe` for the open direct view, which also replays its history and context usage. Snapshots replace the client's mirror, so nothing is duplicated.
4. Answers to input requests that were in flight are treated as unconfirmed: the fresh snapshots show which requests are still open.

---

## 8. `herdr-app` Mod Design (Phase 1 Frontend)

Verified against `herdr-app` v0.1.21 (`~/.config/herdr-app/{AGENTS.md,herdr.d.ts,gpui-kit.d.ts}`):

- **Runtime:** ES module JS (`clients/herdr-app-mod/main.js` + `mod.json`) rendered natively in **GPUI** via QuickJS-JIT.
- **Entrypoint:** a button integrated into the user's `vesapa` chrome/layout (plus keybinding in `keys.json` and command palette entry) toggling a native GPUI panel (tab, split pane, collapsible layout block, or overlay).
- **UI Structure (Phase 1):**
  - Left/top strip: active workers list with status badge (`running`, `waiting_input`, `idle`, `done`, `failed`), profile tag, and 1-line progress.
  - Main area: switches between **Central Orchestrator Chat** and **Direct Worker View** using native `Textarea`, `TextView.markdown`, and `v_virtual_list`.
  - Inline banner/cards whenever a worker emits `worker.needs_input`.
- **Hard `herdr-app` Constraints Respected:**
  - Use `cx.timer` / `cx.spawn` (no `setTimeout`/`setInterval`), pause background activity when `!window()?.visible`.
  - No 60 FPS JS animation loops (`cx.notify()` repaints the full window).
  - Mod `close()` has a 250 ms budget — **the Rust daemon runs independently** (e.g., systemd user service or lazily started detached binary), never owned by the mod's lifetime.
  - Keep the mod thin: zero orchestration state or business logic in JS.

### Future Visual View (Phase 4)

Because the daemon already emits clean worker lifecycle and state events (`worker.updated`), a visual solar-system / orbital view plugs in later as a pure subscriber:

- **Inside `herdr-app`:** ambient, event-driven orbital view built with GPUI `PathBuilder` + `window.paint_path`, positioned `div`/`svg` nodes, click-to-inspect, and GPU-native `.loop`/`.spin`/`.transition` animations (no JS frame loops).
- **In a future standalone native Rust app:** full custom GPU rendering / 60 FPS animations / shaders if desired, talking to the exact same daemon (or embedding `orchestrator-core` directly).

---

## 9. Phased Delivery Roadmap

### Phase 1 — Vertical Slice: Rust Daemon + Minimal `herdr-app` Mod
- Cargo workspace (`protocol`, `core`, `daemon`) with SQLite persistence and token-authenticated localhost WebSocket server.
- Pi RPC adapter (`gentle-shell --mode rpc`) with strict LF framing and `gentle-dot` lifecycle guards (`agent_settled`, safe abort/switch, flush barrier).
- Local HTTP MCP server exposing `profile_list`, `agent_spawn`, `agent_list`, `agent_status`, `agent_message`, `agent_stop`, `agent_output`.
- Declarative worker profile loader (`~/.config/vesapa-galaxy/profiles/*.toml`) + 2–3 starter profiles.
- Minimal `herdr-app` mod: launcher button, central orchestrator chat, worker status list, direct worker view, and `needs_input` response flow.
- Context rotation for the central orchestrator session.

### Phase 2 — Standalone Terminal TUI
- `crates/tui` (Ratatui) connecting to the same `ws://127.0.0.1:<port>/ws` protocol so the full orchestrator + direct worker views work in any terminal outside `herdr-app`.
- Delivered as `orchestrator-tui` in six sub-phases (`odd/tasks/phase-2-tui.md`): connection + worker list, central chat (design `01-terminal-stream`), markdown replies + image paste, direct worker view, `needs_input` ask box, and resilience (auto-reconnect with backoff, F1 key overlay, terminal restore on exit/signal/panic). It also shows each agent's model and context usage. Run instructions and keys: `crates/tui/README.md`.

### Phase 3 — Multi-Runtime & Interactive Handoff
- `vesapa-pi` adapter (verify CLI flags first).
- Claude Code adapter (via Agent SDK with daemon-side queue fallback and `--resume` session open).
- Optional interactive terminal handoff via `herdr-core` / `herdr-app.sock` (`gentle-shell --session` / `claude --resume`).

### Phase 4 — Visual Layer & Optional Native App
- Ambient orbital status view in `herdr-app` (GPUI `PathBuilder` + GPU animations), and/or a dedicated native Rust desktop frontend reusing `protocol` and `daemon`.

---

## 10. Pre-Implementation Checks

Before starting Phase 1 code:
1. Initialize the Git repository in `/home/joaquinvesapa/work/vesapa-galaxy` and verify local Rust toolchain (`rustc`, `cargo`).
2. Inspect `~/.config/herdr-app/layouts/vesapa.json` and `~/.config/herdr-app/mods/vesapa-workspace-chrome/` to pick the cleanest slot for the orchestrator launcher button.
3. Verify `gentle-shell --mode rpc` spawn flags in this environment.
