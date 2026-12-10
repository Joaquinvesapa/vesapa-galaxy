# Phase 2: Standalone Ratatui TUI (`crates/tui`)
Branch: `feat/phase-2-tui` (stacked on `feat/phase-1-core-and-herdr-mod`) | Delivery: `feature-branch-chain` | Forecast: ~1800 authored lines across 5 testable sub-phases
Work phase by phase: each sub-phase ends with green `cargo test`/`clippy` and a manual test recipe before the next one starts.

## Specs

- **S1 — Phase 2 scope (architecture §9)**: "`crates/tui` (Ratatui) connecting to the same `ws://127.0.0.1:<port>/ws` protocol so the full orchestrator + direct worker views work in any terminal outside `herdr-app`." Origin (Phase 1 L3): "si lo quiero hacer en una terminal normalita tambien tener como una tui que me permita eso".
- **S2 — Same protocol, thin client**: The TUI speaks only `orchestrator-protocol` `ClientMessage`/`ServerMessage` over the loopback WS gateway: first text frame `{ "type": "auth", "token": "..." }`, wait for `auth.ok`, then request snapshots (`worker.list`, `chat.history`, `profile.list`) since the daemon pushes nothing automatically. No orchestration state or business logic lives in the TUI (same rule as the herdr-app mod: "Keep the mod thin: zero orchestration state or business logic").
- **S3 — Daemon discovery**: Resolve the endpoint like the herdr-app mod: `--url` flag, else `<config_dir>/daemon.json` `url`, else `ws://127.0.0.1:4390/ws`; token from `--token-file`, else `<config_dir>/token` (trimmed); `<config_dir>` defaults to `$HOME/.config/vesapa-galaxy` (`--config-dir` override). A missing token or `auth.error` is shown as a clear error, never a panic.
- **S4 — Worker list**: "worker status list" with status badge (`running`, `waiting_input`, `idle`, `done`, `failed`), profile tag, and 1-line progress; live updates from `worker.updated`, `worker.needs_input`, `worker.input_resolved`. Status is never color-only (label + distinct glyph), Noir palette tokens from `design/system.md`.
- **S5 — Central orchestrator chat**: "central orchestrator chat": `chat.history` snapshot, streaming `chat.event` (`text_delta`, `thinking_delta`, tool start/end, `message_end` incl. `system_notice`, `turn_settled`), composer sending `chat.send`, `chat.abort`. Layout follows the chosen artboard `design/orchestrator-workspace/01-terminal-stream.html` ("Me gusta la 01"): cardless stream, collapsible worker drawer above the composer, status strip.
- **S6 — Direct worker view**: "direct worker view": select a worker to `worker.subscribe` (render `worker.history` + live `worker.event`), `worker.unsubscribe` on leave, direct input via `worker.send`, plus `worker.abort` / `worker.stop`.
- **S7 — Answering `needs_input`**: "`needs_input` response flow": inline prompt for `confirm` / `select` / `input` kinds answered with `worker.respond_input { worker_id, request_id, response }` from both the chat and the direct worker view; cleared on `worker.input_resolved`.
- **S8 — Resilience & usability**: auto-reconnect with backoff (re-auth + re-request snapshots + re-subscribe), help overlay listing keybindings, clean terminal restore on exit/panic, README run instructions.

## Tasks

- [ ] **T1** (S1, S2, S3, S4) — Sub-phase 2.1 — Route: inline — `crates/tui` crate (`orchestrator-tui` binary), endpoint/token discovery, WS client with auth handshake, app state reducer, read-only worker list screen (status glyph + label + profile + summary, pending-input marker), header/status strip, `j/k` select, `r` refresh, `q`/`Ctrl-C` quit; unit + TestBackend render + live in-process daemon integration tests. Commit: _pending_
- [ ] **T2** (S5) — Sub-phase 2.2 — Route: inline — Central chat stream + composer (`chat.history`, `chat.event` streaming, `chat.send`, `chat.abort`), worker list moved into the collapsible drawer (design 01).
- [ ] **T3** (S6) — Sub-phase 2.3 — Route: inline — Direct worker view (subscribe/history/live events/unsubscribe, `worker.send`, `worker.abort`, `worker.stop`).
- [ ] **T4** (S7) — Sub-phase 2.4 — Route: inline — `needs_input` prompts (confirm/select/input) + `worker.respond_input` + resolution handling.
- [ ] **T5** (S8) — Sub-phase 2.5 — Route: inline — Reconnect with backoff, help overlay, panic-safe terminal restore, README + architecture doc update.

## Log

- **L1 (original request)**: "Quiero que sigamos con la fase 2 de vesapa-galaxy"
- **L2 (process preference, carried from Phase 1 L5)**: "fase por fase y vamos testeando fase por fase si te prece tambien" — Phase 2 is split into sub-phases 2.1–2.5, each independently runnable and testable; only 2.1 is implemented in this session.
- **L3 (defaults taken without a human available; confirm at 2.1 review)**: delivery `feature-branch-chain` on `feat/phase-2-tui` stacked on the Phase 1 branch; package/binary name `orchestrator-tui` (neutral agent-management naming, S1 of Phase 1); 2.1 keybindings `j`/`k`/`↑`/`↓` select, `r` refresh, `q`/`Esc`/`Ctrl-C` quit; status glyphs `●` ok/idle, `◐` working, `▲` waiting input, `■` failed, `○` stopped/other; no auto-reconnect until 2.5 (disconnect is shown in the status strip). Final layout follows design 01 from 2.2 onward.
