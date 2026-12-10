import { View, div } from "gpui-kit";
import {
  h_flex,
  v_flex,
  ScrollHandle,
  TextView,
  TextareaState,
  Textarea,
  InputState,
  Input,
} from "gpui-base";
import {
  checking,
  closeOverlay,
  home,
  nextCommand,
  props,
  readTextFile,
  theme,
  window,
} from "herdr";
import { WebSocket } from "websocket";

const DEFAULT_WS_URL = "ws://127.0.0.1:4390/ws";
const SPINNER_FRAMES = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const MAX_RECONNECT_MS = 10000;
const INITIAL_RECONNECT_MS = 1000;
const STATUS_PRIORITY = {
  waiting_input: 0,
  running: 1,
  starting: 2,
  idle: 3,
  paused: 4,
  handed_off: 5,
  completed: 6,
  failed: 7,
  stopped: 8,
};

function palette(t) {
  const src = t ?? {};
  return {
    bg: src.background ?? "#232136",
    chrome: src.chrome ?? "#1f1d2e",
    surface: src.surface ?? "#2a273f",
    raised: src.raised ?? "#393552",
    hover: src.hover ?? "#312e48",
    selected: src.selected ?? "#44415a",
    border: src.border ?? "#44415a",
    input: src.input ?? "#56526e",
    fg: src.foreground ?? "#e0def4",
    muted: src.muted ?? "#908caa",
    dim: src.dim ?? "#6e6a86",
    accent: src.accent ?? "#c4a7e7",
    accentFg: src.accent_foreground ?? "#191724",
    solid: src.solid ?? "#e0def4",
    solidFg: src.solid_foreground ?? "#191724",
    working: src.working ?? src.ansi4 ?? "#9ccfd8",
    blocked: src.blocked ?? src.ansi3 ?? "#f6c177",
    done: src.done ?? src.ansi2 ?? "#3e8fb0",
    idle: src.idle ?? src.muted ?? "#908caa",
    error: src.ansi1 ?? "#eb6f92",
    iris: src.ansi5 ?? "#c4a7e7",
    ink: "#13111e",
  };
}

function statusStyle(status, p) {
  switch (status) {
    case "running":
    case "starting":
      return { color: p.working, label: status, active: true };
    case "waiting_input":
      return { color: p.blocked, label: "waiting_input", active: false };
    case "completed":
      return { color: p.done, label: "completed", active: false };
    case "failed":
      return { color: p.error, label: "failed", active: false };
    case "stopped":
      return { color: p.dim, label: "stopped", active: false };
    case "paused":
      return { color: p.muted, label: "paused", active: false };
    case "handed_off":
      return { color: p.iris, label: "handed_off", active: false };
    case "idle":
    default:
      return { color: p.idle, label: status ?? "idle", active: false };
  }
}

function isTerminalStatus(status) {
  return status === "completed" || status === "failed" || status === "stopped";
}

function extractText(value) {
  if (value == null) return "";
  if (typeof value === "string") return value;
  if (typeof value === "object") {
    if (typeof value.text === "string") return value.text;
    if (typeof value.message === "string") return value.message;
    if (typeof value.summary === "string") return value.summary;
    if (typeof value.output === "string") return value.output;
    if (typeof value.prompt === "string") return value.prompt;
  }
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
}

function formatCompactJson(value, maxLen = 140) {
  if (value == null) return "";
  let s;
  if (typeof value === "string") {
    s = value;
  } else {
    try {
      s = JSON.stringify(value);
    } catch {
      s = String(value);
    }
  }
  const single = s.replace(/\s+/g, " ").trim();
  if (single.length <= maxLen) return single;
  return `${single.slice(0, maxLen - 1)}…`;
}

function formatTime(ts) {
  if (!ts || typeof ts !== "number") return "";
  const ms = ts > 1e12 ? ts : ts * 1000;
  try {
    const d = new Date(ms);
    const hh = String(d.getHours()).padStart(2, "0");
    const mm = String(d.getMinutes()).padStart(2, "0");
    return `${hh}:${mm}`;
  } catch {
    return "";
  }
}

function resolveDaemonUrl(cfg, modProps) {
  if (typeof modProps?.url === "string" && modProps.url.trim()) {
    return modProps.url.trim();
  }
  if (cfg && typeof cfg === "object") {
    if (typeof cfg.url === "string" && cfg.url.trim()) return cfg.url.trim();
    if (typeof cfg.ws_url === "string" && cfg.ws_url.trim()) return cfg.ws_url.trim();
    if (typeof cfg.port === "number" || typeof cfg.host === "string") {
      const host = typeof cfg.host === "string" && cfg.host.trim() ? cfg.host.trim() : "127.0.0.1";
      const port = typeof cfg.port === "number" ? cfg.port : 4390;
      return `ws://${host}:${port}/ws`;
    }
  }
  return DEFAULT_WS_URL;
}

function createEmptyWorkerStream() {
  return {
    history: [],
    liveItems: [],
    streaming: false,
    streamText: "",
    thinkingText: "",
    liveTools: [],
    notice: null,
  };
}

export default class VesapaOrchestrator extends View {
  init(_initProps, cx) {
    this.closed = false;
    this.connState = "offline"; // "offline" | "connecting" | "authenticating" | "connected" | "error"
    this.connError = null;
    this.daemonUrl = DEFAULT_WS_URL;
    this.daemonInfo = null;
    this.lastError = null;
    this.chatNotice = null;

    // Navigation: null means Central Orchestrator Chat; string means Direct Worker View
    this.activeWorkerId = null;
    this.subscribedWorkerId = null;

    // Central chat state
    this.chatSessionId = null;
    this.chatMessages = [];
    this.chatHasMore = false;
    this.chatNextCursor = null;
    this.loadingOlderChat = false;
    this.chatStreaming = false;
    this.chatStreamText = "";
    this.chatThinkingText = "";
    this.chatLiveTools = [];
    this.nextLocalId = 1;

    // Workers, profiles, and pending inputs
    this.workers = new Map();
    this.profiles = [];
    this.pendingInputs = new Map(); // request_id -> PendingInputRecord
    this.inputStates = new Map(); // request_id -> InputState (for kind === "input")
    this.workerStreams = new Map(); // worker_id -> stream state
    this.expandedTools = new Set();

    // Connection / task handles
    this.socket = null;
    this.writeChain = Promise.resolve();
    this.connectTask = null;
    this.reconnectTask = null;
    this.reconnectDelayMs = INITIAL_RECONNECT_MS;
    this.reconnectPaused = false;
    this.cmdTask = null;

    // Retained UI handles (needed during initial render and herdr-app check)
    this.focusHandle = cx.focus_handle();
    this.feedScroll = ScrollHandle.new();
    this.composerState = TextareaState.new({
      placeholder: "Message central orchestrator...",
      rows: 2,
    });
    this.composerState.set_auto_grow(2, 6);
    this.composerState.set_soft_wrap(true);
    this.composerState.on("submit", (ev, scx) => {
      if (!ev?.shift) {
        this.sendComposer(scx);
      }
    });

    // Guard all WebSocket, timer, command-listener, and file I/O during `herdr-app check`
    if (checking()) return;

    this.cmdTask = cx.spawn(async (tcx) => {
      for (;;) {
        let cmd;
        try {
          cmd = await nextCommand();
        } catch {
          break;
        }
        if (this.closed) break;
        if (cmd === "focus") {
          this.composerState?.focus();
        } else if (cmd === "reconnect") {
          this.manualReconnect(tcx);
        } else if (cmd === "chat") {
          this.selectCentralChat(tcx);
        }
        tcx.notify();
      }
    });

    this.connect(cx);
  }

  async close() {
    this.closed = true;
    this.reconnectPaused = false;
    if (this.reconnectTask) {
      this.reconnectTask.cancel();
      this.reconnectTask = null;
    }
    if (this.connectTask) {
      this.connectTask.cancel();
      this.connectTask = null;
    }
    if (this.cmdTask) {
      this.cmdTask.cancel();
      this.cmdTask = null;
    }

    for (const state of this.inputStates.values()) {
      try {
        state.release();
      } catch {}
    }
    this.inputStates.clear();

    try {
      this.composerState?.release();
    } catch {}
    try {
      this.feedScroll?.release();
    } catch {}

    const sock = this.socket;
    this.socket = null;
    if (sock) {
      try {
        await sock.close();
      } catch {}
    }
  }

  getWorkerStream(workerId) {
    let st = this.workerStreams.get(workerId);
    if (!st) {
      st = createEmptyWorkerStream();
      this.workerStreams.set(workerId, st);
    }
    return st;
  }

  ensureInputState(record) {
    if (!record || record.kind !== "input" || record.status !== "open") return;
    if (this.inputStates.has(record.id)) return;
    const state = InputState.new({
      placeholder: "Type response and press Enter...",
    });
    const reqId = record.id;
    const workerId = record.worker_id;
    state.on("submit", (_ev, icx) => {
      const val = state.value().trim();
      if (!val) return;
      this.respondInput(workerId, reqId, { kind: "text", value: val }, icx);
    });
    this.inputStates.set(record.id, state);
  }

  releaseInputState(requestId) {
    const state = this.inputStates.get(requestId);
    if (state) {
      try {
        state.release();
      } catch {}
      this.inputStates.delete(requestId);
    }
  }

  syncPendingInputs(records) {
    const nextOpenIds = new Set();
    this.pendingInputs.clear();
    for (const rec of records ?? []) {
      if (rec && rec.status === "open") {
        this.pendingInputs.set(rec.id, rec);
        nextOpenIds.add(rec.id);
        this.ensureInputState(rec);
      }
    }
    for (const existingId of Array.from(this.inputStates.keys())) {
      if (!nextOpenIds.has(existingId)) {
        this.releaseInputState(existingId);
      }
    }
  }

  scheduleReconnect(cx, explicitDelayMs) {
    if (this.closed) return;
    if (this.connState === "connected" || this.connState === "connecting" || this.connState === "authenticating") {
      return;
    }
    if (this.reconnectTask) return;

    if (window()?.visible === false) {
      this.reconnectPaused = true;
      return;
    }

    const delay = explicitDelayMs ?? this.reconnectDelayMs;
    this.reconnectDelayMs = Math.min(this.reconnectDelayMs * 2, MAX_RECONNECT_MS);
    this.reconnectPaused = false;

    this.reconnectTask = cx.timer.after(delay, (tcx) => {
      this.reconnectTask = null;
      if (this.closed) return;
      if (window()?.visible === false) {
        this.reconnectPaused = true;
        return;
      }
      this.connect(tcx);
    });
  }

  manualReconnect(cx) {
    if (this.closed) return;
    if (this.reconnectTask) {
      this.reconnectTask.cancel();
      this.reconnectTask = null;
    }
    this.reconnectPaused = false;
    this.reconnectDelayMs = INITIAL_RECONNECT_MS;
    this.connError = null;
    this.lastError = null;

    const oldSock = this.socket;
    this.socket = null;
    if (this.connectTask) {
      this.connectTask.cancel();
      this.connectTask = null;
    }
    this.connect(cx, oldSock);
  }

  connect(cx, previousSocket = null) {
    if (this.closed) return;
    if (this.connectTask) {
      this.connectTask.cancel();
      this.connectTask = null;
    }

    this.connState = "connecting";
    this.connError = null;
    cx.notify();

    this.connectTask = cx.spawn(async (tcx) => {
      if (previousSocket) {
        try {
          await previousSocket.close();
        } catch {}
      }

      const configDir = `${home()}/.config/vesapa-galaxy`;
      const modProps = props();

      let daemonCfg = null;
      try {
        const rawCfg = await readTextFile(`${configDir}/daemon.json`);
        if (rawCfg) daemonCfg = JSON.parse(rawCfg);
      } catch {
        daemonCfg = null;
      }
      if (this.closed) return;

      this.daemonUrl = resolveDaemonUrl(daemonCfg, modProps);
      const tokenPath =
        (typeof modProps?.token_path === "string" && modProps.token_path.trim()) ||
        (typeof daemonCfg?.token_path === "string" && daemonCfg.token_path.trim()) ||
        `${configDir}/token`;

      let token = null;
      try {
        const rawToken = await readTextFile(tokenPath);
        token = rawToken ? rawToken.trim() : null;
      } catch {
        token = null;
      }
      if (this.closed) return;

      if (!token) {
        this.connState = "offline";
        this.connError = `Token not found at ${tokenPath}. Start orchestrator-daemon first.`;
        this.connectTask = null;
        tcx.notify();
        this.scheduleReconnect(tcx);
        return;
      }

      let sock;
      try {
        sock = await WebSocket.connect(this.daemonUrl);
      } catch (err) {
        if (this.closed) return;
        this.connState = "offline";
        this.connError = `Cannot connect to ${this.daemonUrl}: ${err?.message ?? String(err)}`;
        this.connectTask = null;
        tcx.notify();
        this.scheduleReconnect(tcx);
        return;
      }

      if (this.closed) {
        try {
          await sock.close();
        } catch {}
        return;
      }

      this.socket = sock;
      this.writeChain = Promise.resolve();
      this.connState = "authenticating";
      tcx.notify();

      try {
        await sock.write(JSON.stringify({ type: "auth", token }));
      } catch (err) {
        if (this.socket === sock) this.socket = null;
        try {
          await sock.close();
        } catch {}
        if (this.closed) return;
        this.connState = "offline";
        this.connError = `Handshake failed: ${err?.message ?? String(err)}`;
        this.connectTask = null;
        tcx.notify();
        this.scheduleReconnect(tcx);
        return;
      }

      try {
        for (;;) {
          if (this.closed || this.socket !== sock) break;
          const frame = await sock.read();
          if (this.closed || this.socket !== sock) break;
          if (typeof frame !== "string") continue;
          let msg;
          try {
            msg = JSON.parse(frame);
          } catch {
            continue;
          }
          this.handleServerMessage(msg, tcx);
          tcx.notify();
        }
      } catch (err) {
        if (!this.closed && this.socket === sock) {
          if (this.connState !== "error") {
            this.connState = "offline";
            this.connError = `Disconnected from daemon (${err?.message ?? "connection closed"})`;
          }
        }
      } finally {
        if (this.socket === sock) {
          this.socket = null;
        }
        try {
          await sock.close();
        } catch {}
        if (!this.closed) {
          if (this.connState === "connected" || this.connState === "authenticating") {
            this.connState = "offline";
            this.connError = "Daemon connection closed.";
          }
          this.subscribedWorkerId = null;
          this.connectTask = null;
          tcx.notify();
          if (this.connState !== "error") {
            this.scheduleReconnect(tcx);
          }
        }
      }
    });
  }

  sendFrame(payload, cx) {
    const sock = this.socket;
    if (!sock) return;
    const text = JSON.stringify(payload);
    cx.spawn(async (tcx) => {
      const next = this.writeChain.then(async () => {
        if (this.closed || this.socket !== sock) return;
        await sock.write(text);
      });
      this.writeChain = next.catch(() => {});
      try {
        await next;
      } catch (err) {
        if (!this.closed && this.socket === sock) {
          this.lastError = { code: "send_failed", message: err?.message ?? String(err) };
          tcx.notify();
        }
      }
    });
  }

  handleServerMessage(msg, cx) {
    if (!msg || typeof msg.type !== "string") return;

    switch (msg.type) {
      case "auth.ok": {
        this.connState = "connected";
        this.connError = null;
        this.lastError = null;
        this.loadingOlderChat = false;
        this.reconnectDelayMs = INITIAL_RECONNECT_MS;
        this.daemonInfo = { version: msg.version ?? "1", daemon_id: msg.daemon_id ?? "" };
        this.sendFrame({ type: "chat.history", limit: 100 }, cx);
        this.sendFrame({ type: "worker.list" }, cx);
        this.sendFrame({ type: "profile.list" }, cx);
        if (this.activeWorkerId) {
          this.subscribedWorkerId = this.activeWorkerId;
          this.sendFrame({ type: "worker.subscribe", worker_id: this.activeWorkerId }, cx);
        }
        break;
      }

      case "auth.error": {
        this.connState = "error";
        this.connError = `Authentication failed: ${msg.message ?? "invalid token"}`;
        break;
      }

      case "chat.snapshot": {
        this.chatSessionId = msg.session_id ?? this.chatSessionId;
        const incoming = Array.isArray(msg.messages) ? msg.messages : [];
        const wasLoadingOlder = this.loadingOlderChat;
        this.loadingOlderChat = false;
        if (wasLoadingOlder && this.chatMessages.length > 0) {
          const existingIds = new Set(this.chatMessages.map((m) => m.id));
          this.chatMessages = [
            ...incoming.filter((m) => !existingIds.has(m.id)),
            ...this.chatMessages,
          ];
        } else {
          this.chatMessages = incoming;
        }
        this.chatHasMore = Boolean(msg.has_more);
        this.chatNextCursor = msg.next_cursor ?? null;
        if (!this.activeWorkerId && !wasLoadingOlder) {
          this.scrollFeedToEnd();
        }
        break;
      }

      case "chat.event": {
        this.applyChatEvent(msg.event);
        if (!this.activeWorkerId) {
          this.scrollFeedToEnd();
        }
        break;
      }

      case "worker.snapshot": {
        this.workers.clear();
        for (const w of msg.workers ?? []) {
          if (w && w.id) this.workers.set(w.id, w);
        }
        if (this.activeWorkerId && !this.workers.has(this.activeWorkerId)) {
          this.activeWorkerId = null;
          this.subscribedWorkerId = null;
        }
        this.syncPendingInputs(msg.pending_inputs ?? []);
        break;
      }

      case "worker.updated": {
        if (msg.worker && msg.worker.id) {
          this.workers.set(msg.worker.id, msg.worker);
        }
        break;
      }

      case "worker.history": {
        if (!msg.worker_id) break;
        const st = this.getWorkerStream(msg.worker_id);
        st.history = Array.isArray(msg.events) ? msg.events : [];
        st.liveItems = [];
        if (this.activeWorkerId === msg.worker_id) {
          this.scrollFeedToEnd();
        }
        break;
      }

      case "worker.event": {
        if (!msg.worker_id || !msg.event) break;
        this.applyWorkerEvent(msg.worker_id, msg.event);
        if (this.activeWorkerId === msg.worker_id) {
          this.scrollFeedToEnd();
        }
        break;
      }

      case "worker.needs_input": {
        if (msg.input && msg.input.id) {
          if (msg.input.status === "open") {
            this.pendingInputs.set(msg.input.id, msg.input);
            this.ensureInputState(msg.input);
          } else {
            this.pendingInputs.delete(msg.input.id);
            this.releaseInputState(msg.input.id);
          }
        }
        break;
      }

      case "worker.input_resolved": {
        if (msg.request_id) {
          this.pendingInputs.delete(msg.request_id);
          this.releaseInputState(msg.request_id);
        }
        break;
      }

      case "profile.snapshot": {
        this.profiles = Array.isArray(msg.profiles) ? msg.profiles : [];
        break;
      }

      case "error": {
        this.lastError = {
          code: msg.code ?? "error",
          message: msg.message ?? "Unknown daemon error",
        };
        break;
      }
    }
  }

  applyChatEvent(event) {
    if (!event || typeof event.kind !== "string") return;

    switch (event.kind) {
      case "run_start":
        this.chatStreaming = true;
        this.chatStreamText = "";
        this.chatThinkingText = "";
        this.chatLiveTools = [];
        this.chatNotice = null;
        break;

      case "text_delta":
        this.chatStreaming = true;
        this.chatStreamText += event.delta ?? "";
        break;

      case "thinking_delta":
        this.chatStreaming = true;
        this.chatThinkingText += event.delta ?? "";
        break;

      case "tool_start":
        this.chatStreaming = true;
        this.upsertTool(this.chatLiveTools, {
          call_id: event.call_id,
          tool_name: event.tool_name ?? "tool",
          args: event.args,
          output: "",
          status: "running",
          is_error: false,
          duration_ms: null,
        });
        break;

      case "tool_update":
        this.chatStreaming = true;
        this.upsertTool(this.chatLiveTools, {
          call_id: event.call_id,
          tool_name: event.tool_name ?? "tool",
          output: event.content ?? "",
          status: "running",
          appendOutput: true,
        });
        break;

      case "tool_end":
        this.upsertTool(this.chatLiveTools, {
          call_id: event.call_id,
          tool_name: event.tool_name ?? "tool",
          output: event.output ?? "",
          status: event.is_error ? "error" : "done",
          is_error: Boolean(event.is_error),
          duration_ms: event.duration_ms ?? null,
        });
        break;

      case "message_end": {
        const role = event.role ?? "assistant";
        const text = event.text ?? "";
        const last = this.chatMessages[this.chatMessages.length - 1];
        if (role === "user" && last && last._optimistic && extractText(last.content) === text) {
          last._optimistic = false;
        } else if (text.trim() || this.chatLiveTools.length > 0) {
          this.chatMessages.push({
            id: `live-${this.nextLocalId++}`,
            session_id: this.chatSessionId ?? "",
            role,
            content: { text },
            tools: role === "assistant" && this.chatLiveTools.length > 0 ? [...this.chatLiveTools] : undefined,
            created_at: Math.floor(Date.now() / 1000),
          });
        }
        if (role === "assistant") {
          this.chatStreamText = "";
          this.chatThinkingText = "";
          this.chatLiveTools = [];
        }
        break;
      }

      case "turn_settled": {
        this.chatStreaming = false;
        if (this.chatStreamText.trim() || this.chatLiveTools.length > 0) {
          const finalText = event.aborted
            ? `${this.chatStreamText}${this.chatStreamText ? "\n\n" : ""}_(aborted)_`
            : this.chatStreamText;
          this.chatMessages.push({
            id: `settled-${this.nextLocalId++}`,
            session_id: this.chatSessionId ?? "",
            role: "assistant",
            content: { text: finalText },
            tools: this.chatLiveTools.length > 0 ? [...this.chatLiveTools] : undefined,
            created_at: Math.floor(Date.now() / 1000),
          });
        }
        this.chatStreamText = "";
        this.chatThinkingText = "";
        this.chatLiveTools = [];
        break;
      }

      case "compaction_start":
        this.chatNotice = "Compacting central session context…";
        break;

      case "compaction_end":
        this.chatNotice = null;
        if (event.summary) {
          this.chatMessages.push({
            id: `compact-${this.nextLocalId++}`,
            session_id: this.chatSessionId ?? "",
            role: "system_notice",
            content: { text: `Context compacted: ${event.summary}` },
            created_at: Math.floor(Date.now() / 1000),
          });
        }
        break;

      case "error":
        this.chatStreaming = false;
        this.lastError = { code: "chat_error", message: event.message ?? "Orchestrator error" };
        break;

      case "exited":
        this.chatStreaming = false;
        if (event.code != null && event.code !== 0) {
          this.chatNotice = `Orchestrator runtime exited with code ${event.code}`;
        }
        break;
    }
  }

  applyWorkerEvent(workerId, event) {
    const st = this.getWorkerStream(workerId);
    if (!event || typeof event.kind !== "string") return;

    switch (event.kind) {
      case "run_start":
        st.streaming = true;
        st.streamText = "";
        st.thinkingText = "";
        st.liveTools = [];
        st.notice = null;
        break;

      case "text_delta":
        st.streaming = true;
        st.streamText += event.delta ?? "";
        break;

      case "thinking_delta":
        st.streaming = true;
        st.thinkingText += event.delta ?? "";
        break;

      case "tool_start":
        st.streaming = true;
        this.upsertTool(st.liveTools, {
          call_id: event.call_id,
          tool_name: event.tool_name ?? "tool",
          args: event.args,
          output: "",
          status: "running",
          is_error: false,
          duration_ms: null,
        });
        break;

      case "tool_update":
        st.streaming = true;
        this.upsertTool(st.liveTools, {
          call_id: event.call_id,
          tool_name: event.tool_name ?? "tool",
          output: event.content ?? "",
          status: "running",
          appendOutput: true,
        });
        break;

      case "tool_end":
        this.upsertTool(st.liveTools, {
          call_id: event.call_id,
          tool_name: event.tool_name ?? "tool",
          output: event.output ?? "",
          status: event.is_error ? "error" : "done",
          is_error: Boolean(event.is_error),
          duration_ms: event.duration_ms ?? null,
        });
        break;

      case "message_end": {
        const role = event.role ?? "assistant";
        const text = event.text ?? "";
        const last = st.liveItems[st.liveItems.length - 1];
        if (role === "user" && last && last._optimistic && last.text === text) {
          last._optimistic = false;
        } else if (text.trim() || st.liveTools.length > 0) {
          st.liveItems.push({
            id: `wlive-${this.nextLocalId++}`,
            kind: "message",
            role,
            text,
            tools: role === "assistant" && st.liveTools.length > 0 ? [...st.liveTools] : undefined,
            created_at: Math.floor(Date.now() / 1000),
          });
        }
        if (role === "assistant") {
          st.streamText = "";
          st.thinkingText = "";
          st.liveTools = [];
        }
        break;
      }

      case "turn_settled": {
        st.streaming = false;
        if (st.streamText.trim() || st.liveTools.length > 0) {
          const finalText = event.aborted
            ? `${st.streamText}${st.streamText ? "\n\n" : ""}_(aborted)_`
            : st.streamText;
          st.liveItems.push({
            id: `wsettled-${this.nextLocalId++}`,
            kind: "message",
            role: "assistant",
            text: finalText,
            tools: st.liveTools.length > 0 ? [...st.liveTools] : undefined,
            created_at: Math.floor(Date.now() / 1000),
          });
        }
        st.streamText = "";
        st.thinkingText = "";
        st.liveTools = [];
        break;
      }

      case "needs_input": {
        if (event.request_id && !this.pendingInputs.has(event.request_id)) {
          const rec = {
            id: event.request_id,
            worker_id: workerId,
            kind: event.input_kind ?? "input",
            prompt: event.prompt ?? "Worker requires input",
            options: event.options ?? null,
            status: "open",
            answer: null,
            created_at: Math.floor(Date.now() / 1000),
            resolved_at: null,
          };
          this.pendingInputs.set(rec.id, rec);
          this.ensureInputState(rec);
        }
        break;
      }

      case "compaction_start":
        st.notice = "Worker compacting context…";
        break;

      case "compaction_end":
        st.notice = null;
        break;

      case "error":
        st.streaming = false;
        st.liveItems.push({
          id: `werr-${this.nextLocalId++}`,
          kind: "error",
          text: event.message ?? "Worker error",
          created_at: Math.floor(Date.now() / 1000),
        });
        break;

      case "exited":
        st.streaming = false;
        st.liveItems.push({
          id: `wexit-${this.nextLocalId++}`,
          kind: "state",
          text: `Worker process exited${event.code != null ? ` (code ${event.code})` : ""}.`,
          created_at: Math.floor(Date.now() / 1000),
        });
        break;
    }
  }

  upsertTool(list, patch) {
    const id = patch.call_id ?? `tool-${list.length + 1}`;
    const existing = list.find((t) => t.call_id === id);
    if (existing) {
      if (patch.tool_name) existing.tool_name = patch.tool_name;
      if (patch.args !== undefined) existing.args = patch.args;
      if (patch.appendOutput && patch.output) {
        existing.output = `${existing.output}${patch.output}`;
      } else if (patch.output !== undefined) {
        existing.output = patch.output;
      }
      if (patch.status) existing.status = patch.status;
      if (patch.is_error !== undefined) existing.is_error = patch.is_error;
      if (patch.duration_ms !== undefined) existing.duration_ms = patch.duration_ms;
    } else {
      list.push({
        call_id: id,
        tool_name: patch.tool_name ?? "tool",
        args: patch.args,
        output: patch.output ?? "",
        status: patch.status ?? "running",
        is_error: Boolean(patch.is_error),
        duration_ms: patch.duration_ms ?? null,
      });
    }
  }

  scrollFeedToEnd() {
    if (checking()) return;
    try {
      const count = this.currentFeedItemCount();
      if (count > 0) {
        this.feedScroll.scroll_to_item(count - 1);
      }
    } catch {}
  }

  currentFeedItemCount() {
    if (!this.activeWorkerId) {
      let n = this.chatMessages.length + (this.chatHasMore ? 1 : 0);
      if (this.chatThinkingText) n += 1;
      if (this.chatLiveTools.length > 0) n += 1;
      if (this.chatStreaming || this.chatStreamText) n += 1;
      return n;
    }
    const st = this.workerStreams.get(this.activeWorkerId);
    if (!st) return 0;
    let n = st.history.length + st.liveItems.length;
    if (st.thinkingText) n += 1;
    if (st.liveTools.length > 0) n += 1;
    if (st.streaming || st.streamText) n += 1;
    return n;
  }

  selectCentralChat(cx) {
    if (this.subscribedWorkerId && this.connState === "connected") {
      this.sendFrame({ type: "worker.unsubscribe", worker_id: this.subscribedWorkerId }, cx);
    }
    this.subscribedWorkerId = null;
    this.activeWorkerId = null;
    this.lastError = null;
    cx.notify();
    this.scrollFeedToEnd();
  }

  selectWorker(workerId, cx) {
    if (this.activeWorkerId === workerId) return;
    if (this.subscribedWorkerId && this.subscribedWorkerId !== workerId && this.connState === "connected") {
      this.sendFrame({ type: "worker.unsubscribe", worker_id: this.subscribedWorkerId }, cx);
    }
    this.activeWorkerId = workerId;
    this.lastError = null;
    this.getWorkerStream(workerId);
    if (this.connState === "connected") {
      this.subscribedWorkerId = workerId;
      this.sendFrame({ type: "worker.subscribe", worker_id: workerId }, cx);
    } else {
      this.subscribedWorkerId = null;
    }
    cx.notify();
    this.scrollFeedToEnd();
  }

  sendComposer(cx) {
    if (this.connState !== "connected") return;
    const raw = this.composerState?.value() ?? "";
    const text = raw.trim();
    if (!text) return;

    this.composerState.set_value("");
    this.lastError = null;

    if (!this.activeWorkerId) {
      this.chatMessages.push({
        id: `local-${this.nextLocalId++}`,
        session_id: this.chatSessionId ?? "",
        role: "user",
        content: { text },
        created_at: Math.floor(Date.now() / 1000),
        _optimistic: true,
      });
      this.sendFrame(
        { type: "chat.send", text, images: [], delivery_mode: "default" },
        cx,
      );
    } else {
      const workerId = this.activeWorkerId;
      const st = this.getWorkerStream(workerId);
      st.liveItems.push({
        id: `wlocal-${this.nextLocalId++}`,
        kind: "message",
        role: "user",
        text,
        created_at: Math.floor(Date.now() / 1000),
        _optimistic: true,
      });
      this.sendFrame(
        { type: "worker.send", worker_id: workerId, text, delivery_mode: "default" },
        cx,
      );
    }
    cx.notify();
    this.scrollFeedToEnd();
  }

  abortActive(cx) {
    if (this.connState !== "connected") return;
    if (!this.activeWorkerId) {
      this.sendFrame({ type: "chat.abort" }, cx);
    } else {
      this.sendFrame({ type: "worker.abort", worker_id: this.activeWorkerId }, cx);
    }
  }

  stopWorker(workerId, cx) {
    if (this.connState !== "connected") return;
    this.sendFrame({ type: "worker.stop", worker_id: workerId }, cx);
  }

  respondInput(workerId, requestId, response, cx) {
    if (this.connState !== "connected") return;
    this.sendFrame(
      {
        type: "worker.respond_input",
        worker_id: workerId,
        request_id: requestId,
        response,
      },
      cx,
    );
    this.pendingInputs.delete(requestId);
    this.releaseInputState(requestId);
    cx.notify();
  }

  loadOlderChat(cx) {
    if (
      this.connState !== "connected" ||
      !this.chatHasMore ||
      this.chatNextCursor == null ||
      this.loadingOlderChat
    ) {
      return;
    }
    this.loadingOlderChat = true;
    this.sendFrame({ type: "chat.history", cursor: this.chatNextCursor, limit: 100 }, cx);
  }

  sortedWorkers() {
    const pendingCounts = new Map();
    for (const inp of this.pendingInputs.values()) {
      if (inp.status === "open") {
        pendingCounts.set(inp.worker_id, (pendingCounts.get(inp.worker_id) ?? 0) + 1);
      }
    }
    return Array.from(this.workers.values())
      .map((w) => ({ worker: w, pendingCount: pendingCounts.get(w.id) ?? 0 }))
      .sort((a, b) => {
        const pa = STATUS_PRIORITY[a.worker.status] ?? 99;
        const pb = STATUS_PRIORITY[b.worker.status] ?? 99;
        if (pa !== pb) return pa - pb;
        return (b.worker.updated_at ?? 0) - (a.worker.updated_at ?? 0);
      });
  }

  renderToolCard(tool, keyPrefix, p) {
    const key = `${keyPrefix}-${tool.call_id}`;
    const expanded = this.expandedTools.has(key);
    const isRunning = tool.status === "running";
    const badgeColor = isRunning ? p.working : tool.is_error ? p.error : p.done;
    const badgeText = isRunning ? "running" : tool.is_error ? "error" : "done";
    const previewArgs = formatCompactJson(tool.args, 96);
    const previewOut = formatCompactJson(tool.output, 120);

    return v_flex()
      .id(key)
      .w_full()
      .bg(p.surface)
      .border(1)
      .border_color(tool.is_error ? p.error : p.border)
      .rounded(4)
      .px(10)
      .py(6)
      .gap(4)
      .child(
        h_flex()
          .id(`${key}-hdr`)
          .w_full()
          .items_center()
          .justify_between()
          .gap(8)
          .cursor_pointer()
          .on_click((_e, cx) => {
            if (this.expandedTools.has(key)) this.expandedTools.delete(key);
            else this.expandedTools.add(key);
            cx.notify();
          })
          .child(
            h_flex()
              .flex_1()
              .min_w(0)
              .items_center()
              .gap(6)
              .when(isRunning, (el) =>
                el.child(
                  div()
                    .text_size(11)
                    .text_color(p.working)
                    .frames(SPINNER_FRAMES, 90),
                ),
              )
              .when(!isRunning, (el) =>
                el.child(div().size(6).rounded(3).flex_none().bg(badgeColor)),
              )
              .child(
                div()
                  .text_size(12)
                  .font_semibold()
                  .text_color(p.fg)
                  .whitespace_nowrap()
                  .child(tool.tool_name ?? "tool"),
              )
              .when(Boolean(previewArgs), (el) =>
                el.child(
                  div()
                    .flex_1()
                    .min_w(0)
                    .truncate()
                    .text_size(11)
                    .text_color(p.dim)
                    .child(previewArgs),
                ),
              ),
          )
          .child(
            h_flex()
              .flex_none()
              .items_center()
              .gap(6)
              .when(typeof tool.duration_ms === "number", (el) =>
                el.child(
                  div()
                    .text_size(10.5)
                    .text_color(p.dim)
                    .child(`${tool.duration_ms}ms`),
                ),
              )
              .child(
                div()
                  .text_size(10.5)
                  .font_medium()
                  .text_color(badgeColor)
                  .child(badgeText),
              )
              .child(
                div()
                  .text_size(10.5)
                  .text_color(p.muted)
                  .child(expanded ? "▾" : "▸"),
              ),
          ),
      )
      .when(!expanded && Boolean(previewOut), (el) =>
        el.child(
          div()
            .w_full()
            .truncate()
            .text_size(11.5)
            .text_color(tool.is_error ? p.error : p.muted)
            .child(previewOut),
        ),
      )
      .when(expanded, (el) =>
        el
          .when(tool.args !== undefined && tool.args !== null, (inner) =>
            inner.child(
              div()
                .w_full()
                .bg(p.bg)
                .rounded(3)
                .px(8)
                .py(5)
                .text_size(11)
                .text_color(p.muted)
                .child(`args: ${extractText(tool.args)}`),
            ),
          )
          .when(Boolean(tool.output), (inner) =>
            inner.child(
              div()
                .w_full()
                .bg(p.bg)
                .rounded(3)
                .px(8)
                .py(5)
                .text_size(11.5)
                .text_color(tool.is_error ? p.error : p.fg)
                .child(String(tool.output)),
            ),
          ),
      );
  }

  renderNeedsInputCard(record, p) {
    const worker = this.workers.get(record.worker_id);
    const workerLabel = worker?.label ?? record.worker_id;
    const isCurrentWorker = this.activeWorkerId === record.worker_id;
    const kind = record.kind ?? "input";

    const actionButton = (id, label, onClick, variant = "default") => {
      const isPrimary = variant === "primary";
      const isDanger = variant === "danger";
      return div()
        .id(id)
        .px(10)
        .py(5)
        .rounded(4)
        .border(1)
        .border_color(isPrimary ? p.blocked : isDanger ? p.error : p.border)
        .bg(isPrimary ? p.blocked : p.surface)
        .text_size(12)
        .font_medium()
        .text_color(isPrimary ? p.ink : isDanger ? p.error : p.fg)
        .cursor_pointer()
        .hover((s) => s.bg(isPrimary ? p.solid : p.hover))
        .on_click(onClick)
        .child(label);
    };

    const inputState = kind === "input" ? this.inputStates.get(record.id) : null;

    return v_flex()
      .id(`needs-input-${record.id}`)
      .w_full()
      .flex_none()
      .bg(p.surface)
      .border(1)
      .border_color(p.blocked)
      .rounded(5)
      .px(12)
      .py(9)
      .gap(7)
      .child(
        h_flex()
          .w_full()
          .items_center()
          .justify_between()
          .gap(8)
          .child(
            h_flex()
              .items_center()
              .gap(7)
              .min_w(0)
              .child(
                div()
                  .px(6)
                  .py(1)
                  .rounded(3)
                  .bg(p.blocked)
                  .text_size(10.5)
                  .font_bold()
                  .text_color(p.ink)
                  .child("NEEDS INPUT"),
              )
              .child(
                div()
                  .text_size(12)
                  .font_semibold()
                  .text_color(p.fg)
                  .truncate()
                  .child(workerLabel),
              )
              .child(
                div()
                  .text_size(11)
                  .text_color(p.dim)
                  .child(`[${kind}]`),
              ),
          )
          .when(!isCurrentWorker, (el) =>
            el.child(
              div()
                .id(`ni-open-${record.id}`)
                .px(7)
                .py(2)
                .rounded(3)
                .border(1)
                .border_color(p.border)
                .text_size(11)
                .text_color(p.muted)
                .cursor_pointer()
                .hover((s) => s.bg(p.hover).text_color(p.fg))
                .on_click((_e, cx) => this.selectWorker(record.worker_id, cx))
                .child("Inspect worker →"),
            ),
          ),
      )
      .child(
        div()
          .w_full()
          .text_size(12.5)
          .text_color(p.fg)
          .child(record.prompt ?? "Worker is waiting for input."),
      )
      .when(kind === "confirm", (el) =>
        el.child(
          h_flex()
            .gap(8)
            .flex_wrap()
            .child(
              actionButton(
                `ni-yes-${record.id}`,
                "Confirm",
                (_e, cx) =>
                  this.respondInput(record.worker_id, record.id, { kind: "confirmed", confirmed: true }, cx),
                "primary",
              ),
            )
            .child(
              actionButton(
                `ni-no-${record.id}`,
                "Deny",
                (_e, cx) =>
                  this.respondInput(record.worker_id, record.id, { kind: "confirmed", confirmed: false }, cx),
                "danger",
              ),
            )
            .child(
              actionButton(`ni-cancel-${record.id}`, "Cancel", (_e, cx) =>
                this.respondInput(record.worker_id, record.id, { kind: "cancelled" }, cx),
              ),
            ),
        ),
      )
      .when(kind === "select", (el) =>
        el.child(
          h_flex()
            .gap(6)
            .flex_wrap()
            .children(
              (record.options ?? []).map((opt, idx) =>
                actionButton(
                  `ni-opt-${record.id}-${idx}`,
                  String(opt),
                  (_e, cx) =>
                    this.respondInput(
                      record.worker_id,
                      record.id,
                      { kind: "selected", value: String(opt) },
                      cx,
                    ),
                  idx === 0 ? "primary" : "default",
                ),
              ),
            )
            .child(
              actionButton(`ni-sel-cancel-${record.id}`, "Cancel", (_e, cx) =>
                this.respondInput(record.worker_id, record.id, { kind: "cancelled" }, cx),
              ),
            ),
        ),
      )
      .when(kind === "input", (el) =>
        el.child(
          h_flex()
            .w_full()
            .gap(6)
            .items_center()
            .when(Boolean(inputState), (row) =>
              row.child(
                div()
                  .flex_1()
                  .min_w(0)
                  .bg(p.bg)
                  .border(1)
                  .border_color(p.input)
                  .rounded(4)
                  .px(8)
                  .py(4)
                  .text_size(12.5)
                  .text_color(p.fg)
                  .child(Input.new(inputState)),
              ),
            )
            .child(
              actionButton(
                `ni-submit-${record.id}`,
                "Send",
                (_e, cx) => {
                  const val = inputState?.value()?.trim() ?? "";
                  if (!val) return;
                  this.respondInput(record.worker_id, record.id, { kind: "text", value: val }, cx);
                },
                "primary",
              ),
            )
            .child(
              actionButton(`ni-in-cancel-${record.id}`, "Cancel", (_e, cx) =>
                this.respondInput(record.worker_id, record.id, { kind: "cancelled" }, cx),
              ),
            ),
        ),
      );
  }

  renderMessageCard({ id, role, label, text, tools, timestamp, accentColor }, p) {
    const isUser = role === "user";
    const isSystem = role === "system_notice" || role === "state" || role === "milestone";
    const isError = role === "error";
    const bg = isUser ? p.raised : isError ? p.surface : isSystem ? p.chrome : p.surface;
    const borderCol = isError ? p.error : isUser ? p.input : p.border;
    const roleColor =
      accentColor ?? (isUser ? p.accent : isError ? p.error : isSystem ? p.dim : p.working);
    const bodyText = (text ?? "").trim();

    return v_flex()
      .id(`card-${id}`)
      .w_full()
      .bg(bg)
      .border(1)
      .border_color(borderCol)
      .rounded(5)
      .px(12)
      .py(9)
      .gap(6)
      .child(
        h_flex()
          .w_full()
          .items_center()
          .justify_between()
          .gap(8)
          .child(
            div()
              .text_size(11)
              .font_semibold()
              .text_color(roleColor)
              .child(label),
          )
          .when(Boolean(timestamp), (el) =>
            el.child(div().text_size(10.5).text_color(p.dim).child(timestamp)),
          ),
      )
      .when(Array.isArray(tools) && tools.length > 0, (el) =>
        el.child(
          v_flex()
            .w_full()
            .gap(4)
            .children(tools.map((tool) => this.renderToolCard(tool, `msgtool-${id}`, p))),
        ),
      )
      .when(Boolean(bodyText), (el) =>
        el.child(
          TextView.markdown(`md-${id}`, bodyText)
            .raw_html(false)
            .selectable(true)
            .scrollable(false),
        ),
      );
  }

  renderSidebar(p) {
    const sorted = this.sortedWorkers();
    const totalPending = Array.from(this.pendingInputs.values()).filter((i) => i.status === "open").length;
    const inCentral = this.activeWorkerId === null;
    const overlayId = props()?.overlay;

    const connDotColor =
      this.connState === "connected"
        ? p.done
        : this.connState === "connecting" || this.connState === "authenticating"
          ? p.blocked
          : p.error;

    const connLabel =
      this.connState === "connected"
        ? "Connected"
        : this.connState === "connecting"
          ? "Connecting…"
          : this.connState === "authenticating"
            ? "Authenticating…"
            : this.connState === "error"
              ? "Auth Error"
              : "Offline";

    return v_flex()
      .id("sidebar")
      .w(268)
      .flex_none()
      .h_full()
      .bg(p.chrome)
      .border_r(1)
      .border_color(p.border)
      .child(
        // Sidebar header
        h_flex()
          .w_full()
          .h(42)
          .flex_none()
          .px(12)
          .items_center()
          .justify_between()
          .border_b(1)
          .border_color(p.border)
          .child(
            h_flex()
              .items_center()
              .gap(7)
              .min_w(0)
              .child(div().size(8).rounded(4).flex_none().bg(connDotColor))
              .child(
                div()
                  .text_size(12)
                  .font_bold()
                  .text_color(p.fg)
                  .truncate()
                  .child("VESAPA ORCHESTRATOR"),
              ),
          )
          .when(Boolean(overlayId), (el) =>
            el.child(
              div()
                .id("close-overlay-btn")
                .px(6)
                .py(2)
                .rounded(3)
                .text_size(12)
                .text_color(p.muted)
                .cursor_pointer()
                .hover((s) => s.bg(p.hover).text_color(p.fg))
                .on_click(() => closeOverlay(overlayId))
                .child("✕"),
            ),
          ),
      )
      .child(
        // Central Chat button
        div()
          .w_full()
          .flex_none()
          .p(8)
          .border_b(1)
          .border_color(p.border)
          .child(
            v_flex()
              .id("nav-central-chat")
              .w_full()
              .px(10)
              .py(8)
              .rounded(4)
              .gap(3)
              .cursor_pointer()
              .border(1)
              .border_color(inCentral ? p.accent : p.border)
              .bg(inCentral ? p.selected : p.surface)
              .when(!inCentral, (el) => el.hover((s) => s.bg(p.hover)))
              .on_click((_e, cx) => this.selectCentralChat(cx))
              .child(
                h_flex()
                  .w_full()
                  .items_center()
                  .justify_between()
                  .gap(6)
                  .child(
                    h_flex()
                      .items_center()
                      .gap(6)
                      .child(
                        div()
                          .text_size(12.5)
                          .font_semibold()
                          .text_color(p.fg)
                          .child("Central Chat"),
                      ),
                  )
                  .when(this.chatStreaming, (el) =>
                    el.child(
                      div()
                        .text_size(11)
                        .text_color(p.working)
                        .frames(SPINNER_FRAMES, 90),
                    ),
                  ),
              )
              .child(
                div()
                  .text_size(11)
                  .text_color(p.muted)
                  .truncate()
                  .child(
                    this.profiles.length > 0
                      ? `${this.profiles.length} profile${this.profiles.length === 1 ? "" : "s"} available`
                      : "Orchestrator session",
                  ),
              ),
          ),
      )
      .child(
        // Workers section header
        h_flex()
          .w_full()
          .flex_none()
          .px(12)
          .py(7)
          .items_center()
          .justify_between()
          .border_b(1)
          .border_color(p.border)
          .child(
            div()
              .text_size(10.5)
              .font_semibold()
              .text_color(p.muted)
              .child(`WORKERS (${sorted.length})`),
          )
          .when(totalPending > 0, (el) =>
            el.child(
              div()
                .px(6)
                .py(1)
                .rounded(3)
                .bg(p.blocked)
                .text_size(10.5)
                .font_bold()
                .text_color(p.ink)
                .child(`${totalPending} input`),
            ),
          ),
      )
      .child(
        // Scrollable worker list
        v_flex()
          .id("worker-list-scroll")
          .flex_1()
          .min_h(0)
          .w_full()
          .p(8)
          .gap(6)
          .overflow_y_scrollbar()
          .when(sorted.length === 0, (el) =>
            el.child(
              v_flex()
                .w_full()
                .px(10)
                .py(14)
                .rounded(4)
                .bg(p.surface)
                .border(1)
                .border_color(p.border)
                .gap(4)
                .child(
                  div()
                    .text_size(12)
                    .font_medium()
                    .text_color(p.muted)
                    .child("No active workers"),
                )
                .child(
                  div()
                    .text_size(11)
                    .text_color(p.dim)
                    .child("Ask Central Chat to spawn a worker with any available profile."),
                ),
            ),
          )
          .children(
            sorted.map(({ worker, pendingCount }) => {
              const selected = this.activeWorkerId === worker.id;
              const st = statusStyle(worker.status, p);
              const summary = (worker.latest_summary ?? "").trim() || "No updates yet";
              return v_flex()
                .id(`worker-item-${worker.id}`)
                .w_full()
                .px(9)
                .py(7)
                .rounded(4)
                .gap(4)
                .cursor_pointer()
                .border(1)
                .border_color(selected ? p.accent : pendingCount > 0 ? p.blocked : p.border)
                .bg(selected ? p.selected : p.surface)
                .when(!selected, (el) => el.hover((s) => s.bg(p.hover)))
                .on_click((_e, cx) => this.selectWorker(worker.id, cx))
                .child(
                  h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(6)
                    .child(
                      h_flex()
                        .flex_1()
                        .min_w(0)
                        .items_center()
                        .gap(6)
                        .when(st.active, (row) =>
                          row.child(
                            div()
                              .text_size(11)
                              .text_color(st.color)
                              .frames(SPINNER_FRAMES, 90),
                          ),
                        )
                        .when(!st.active, (row) =>
                          row.child(div().size(7).rounded(4).flex_none().bg(st.color)),
                        )
                        .child(
                          div()
                            .flex_1()
                            .min_w(0)
                            .truncate()
                            .text_size(12)
                            .font_semibold()
                            .text_color(p.fg)
                            .child(worker.label || worker.id),
                        ),
                    )
                    .when(pendingCount > 0, (row) =>
                      row.child(
                        div()
                          .px(5)
                          .py(1)
                          .rounded(3)
                          .flex_none()
                          .bg(p.blocked)
                          .text_size(10)
                          .font_bold()
                          .text_color(p.ink)
                          .child(String(pendingCount)),
                      ),
                    ),
                )
                .child(
                  h_flex()
                    .w_full()
                    .items_center()
                    .gap(5)
                    .child(
                      div()
                        .px(5)
                        .py(1)
                        .rounded(3)
                        .bg(p.bg)
                        .text_size(10)
                        .font_medium()
                        .text_color(st.color)
                        .child(st.label),
                    )
                    .child(
                      div()
                        .px(5)
                        .py(1)
                        .rounded(3)
                        .bg(p.bg)
                        .text_size(10)
                        .text_color(p.iris)
                        .truncate()
                        .child(worker.profile_id || "worker"),
                    ),
                )
                .child(
                  div()
                    .w_full()
                    .truncate()
                    .text_size(11)
                    .text_color(p.muted)
                    .child(summary),
                );
            }),
          ),
      )
      .child(
        // Sidebar footer: daemon connection pill + reconnect
        h_flex()
          .w_full()
          .flex_none()
          .px(10)
          .py(8)
          .items_center()
          .justify_between()
          .gap(6)
          .border_t(1)
          .border_color(p.border)
          .child(
            h_flex()
              .flex_1()
              .min_w(0)
              .items_center()
              .gap(6)
              .child(div().size(7).rounded(4).flex_none().bg(connDotColor))
              .child(
                div()
                  .text_size(11)
                  .text_color(p.muted)
                  .truncate()
                  .child(connLabel),
              ),
          )
          .when(this.connState !== "connected", (el) =>
            el.child(
              div()
                .id("sidebar-reconnect-btn")
                .px(7)
                .py(3)
                .rounded(3)
                .bg(p.surface)
                .border(1)
                .border_color(p.border)
                .text_size(11)
                .text_color(p.fg)
                .cursor_pointer()
                .hover((s) => s.bg(p.hover))
                .on_click((_e, cx) => this.manualReconnect(cx))
                .child("Reconnect"),
            ),
          ),
      );
  }

  renderCentralFeed(p) {
    const nodes = [];

    if (this.chatHasMore) {
      nodes.push(
        h_flex()
          .id("load-older-row")
          .w_full()
          .justify_center()
          .py(2)
          .child(
            div()
              .id("load-older-btn")
              .px(10)
              .py(4)
              .rounded(4)
              .bg(p.surface)
              .border(1)
              .border_color(p.border)
              .text_size(11.5)
              .text_color(p.muted)
              .cursor_pointer()
              .hover((s) => s.bg(p.hover).text_color(p.fg))
              .on_click((_e, cx) => this.loadOlderChat(cx))
              .child("Load earlier messages"),
          ),
      );
    }

    if (this.chatMessages.length === 0 && !this.chatStreaming && !this.chatStreamText) {
      nodes.push(
        v_flex()
          .id("central-empty-state")
          .w_full()
          .py(24)
          .px(16)
          .bg(p.surface)
          .border(1)
          .border_color(p.border)
          .rounded(6)
          .gap(6)
          .child(
            div()
              .text_size(13.5)
              .font_semibold()
              .text_color(p.fg)
              .child("Central Orchestrator"),
          )
          .child(
            div()
              .text_size(12)
              .text_color(p.muted)
              .child(
                this.connState === "connected"
                  ? "Ask the orchestrator to plan work, spawn role-based workers, or report progress across active agents."
                  : `Waiting for orchestrator-daemon connection on ${this.daemonUrl}.`,
              ),
          )
          .when(this.profiles.length > 0, (el) =>
            el.child(
              h_flex()
                .pt(4)
                .gap(6)
                .flex_wrap()
                .children(
                  this.profiles.map((prof) =>
                    div()
                      .px(7)
                      .py(2)
                      .rounded(3)
                      .bg(p.bg)
                      .border(1)
                      .border_color(p.border)
                      .text_size(11)
                      .text_color(p.iris)
                      .child(`${prof.id} · ${prof.name}`),
                  ),
                ),
            ),
          ),
      );
    }

    for (const msg of this.chatMessages) {
      const roleLabel =
        msg.role === "user"
          ? "You"
          : msg.role === "system_notice"
            ? "System"
            : "Orchestrator";
      nodes.push(
        this.renderMessageCard(
          {
            id: `chat-${msg.id}`,
            role: msg.role,
            label: roleLabel,
            text: extractText(msg.content),
            tools: msg.tools,
            timestamp: formatTime(msg.created_at),
          },
          p,
        ),
      );
    }

    if (this.chatThinkingText) {
      nodes.push(
        v_flex()
          .id("chat-thinking-card")
          .w_full()
          .bg(p.chrome)
          .border(1)
          .border_color(p.border)
          .rounded(5)
          .px(10)
          .py(7)
          .gap(4)
          .child(
            div()
              .text_size(10.5)
              .font_semibold()
              .text_color(p.dim)
              .child("Thinking…"),
          )
          .child(
            div()
              .text_size(11.5)
              .text_color(p.muted)
              .italic()
              .child(formatCompactJson(this.chatThinkingText, 280)),
          ),
      );
    }

    if (this.chatLiveTools.length > 0) {
      nodes.push(
        v_flex()
          .id("chat-live-tools")
          .w_full()
          .gap(4)
          .children(this.chatLiveTools.map((tool) => this.renderToolCard(tool, "chat-live", p))),
      );
    }

    if (this.chatStreaming || this.chatStreamText) {
      nodes.push(
        v_flex()
          .id("chat-streaming-card")
          .w_full()
          .bg(p.surface)
          .border(1)
          .border_color(p.working)
          .rounded(5)
          .px(12)
          .py(9)
          .gap(6)
          .child(
            h_flex()
              .items_center()
              .gap(6)
              .child(
                div()
                  .text_size(11)
                  .text_color(p.working)
                  .frames(SPINNER_FRAMES, 90),
              )
              .child(
                div()
                  .text_size(11)
                  .font_semibold()
                  .text_color(p.working)
                  .child("Orchestrator (streaming)"),
              ),
          )
          .when(Boolean(this.chatStreamText.trim()), (el) =>
            el.child(
              TextView.markdown("md-chat-stream", this.chatStreamText)
                .raw_html(false)
                .selectable(true)
                .scrollable(false),
            ),
          ),
      );
    }

    return nodes;
  }

  renderWorkerFeed(worker, p) {
    const st = this.getWorkerStream(worker.id);
    const nodes = [];

    if (
      st.history.length === 0 &&
      st.liveItems.length === 0 &&
      !st.streaming &&
      !st.streamText &&
      st.liveTools.length === 0
    ) {
      nodes.push(
        v_flex()
          .id(`worker-empty-${worker.id}`)
          .w_full()
          .py(20)
          .px(14)
          .bg(p.surface)
          .border(1)
          .border_color(p.border)
          .rounded(5)
          .gap(5)
          .child(
            div()
              .text_size(12.5)
              .font_semibold()
              .text_color(p.fg)
              .child(worker.label || worker.id),
          )
          .child(
            div()
              .text_size(12)
              .text_color(p.muted)
              .child(worker.latest_summary || "Subscribed to live worker stream. Waiting for events…"),
          ),
      );
    }

    for (const ev of st.history) {
      const payload = ev.payload ?? {};
      if (ev.kind === "tool") {
        nodes.push(
          this.renderToolCard(
            {
              call_id: payload.call_id ?? `ev-${ev.id}`,
              tool_name: payload.tool_name ?? "tool",
              args: payload.args,
              output: payload.output ?? payload.content ?? "",
              status: payload.is_error ? "error" : "done",
              is_error: Boolean(payload.is_error),
              duration_ms: payload.duration_ms ?? null,
            },
            `whist-${worker.id}-${ev.id}`,
            p,
          ),
        );
      } else {
        const role =
          ev.kind === "message"
            ? payload.role ?? "assistant"
            : ev.kind === "error"
              ? "error"
              : "system_notice";
        const label =
          ev.kind === "message"
            ? role === "user"
              ? "You (direct)"
              : worker.label || "Worker"
            : ev.kind === "milestone"
              ? "Milestone"
              : ev.kind === "input_request"
                ? "Input Request"
                : ev.kind === "input_response"
                  ? "Input Response"
                  : ev.kind === "error"
                    ? "Error"
                    : "State";
        nodes.push(
          this.renderMessageCard(
            {
              id: `whist-${worker.id}-${ev.id}`,
              role,
              label,
              text: extractText(payload),
              timestamp: formatTime(ev.created_at),
            },
            p,
          ),
        );
      }
    }

    for (const item of st.liveItems) {
      const role = item.kind === "error" ? "error" : item.kind === "state" ? "state" : item.role;
      const label =
        item.kind === "error"
          ? "Error"
          : item.kind === "state"
            ? "State"
            : item.role === "user"
              ? "You (direct)"
              : worker.label || "Worker";
      nodes.push(
        this.renderMessageCard(
          {
            id: `${worker.id}-${item.id}`,
            role,
            label,
            text: item.text,
            tools: item.tools,
            timestamp: formatTime(item.created_at),
          },
          p,
        ),
      );
    }

    if (st.thinkingText) {
      nodes.push(
        v_flex()
          .id(`worker-thinking-${worker.id}`)
          .w_full()
          .bg(p.chrome)
          .border(1)
          .border_color(p.border)
          .rounded(5)
          .px(10)
          .py(7)
          .gap(4)
          .child(div().text_size(10.5).font_semibold().text_color(p.dim).child("Thinking…"))
          .child(
            div()
              .text_size(11.5)
              .text_color(p.muted)
              .italic()
              .child(formatCompactJson(st.thinkingText, 280)),
          ),
      );
    }

    if (st.liveTools.length > 0) {
      nodes.push(
        v_flex()
          .id(`worker-live-tools-${worker.id}`)
          .w_full()
          .gap(4)
          .children(
            st.liveTools.map((tool) => this.renderToolCard(tool, `wlive-${worker.id}`, p)),
          ),
      );
    }

    if (st.streaming || st.streamText) {
      nodes.push(
        v_flex()
          .id(`worker-streaming-${worker.id}`)
          .w_full()
          .bg(p.surface)
          .border(1)
          .border_color(p.working)
          .rounded(5)
          .px(12)
          .py(9)
          .gap(6)
          .child(
            h_flex()
              .items_center()
              .gap(6)
              .child(div().text_size(11).text_color(p.working).frames(SPINNER_FRAMES, 90))
              .child(
                div()
                  .text_size(11)
                  .font_semibold()
                  .text_color(p.working)
                  .child(`${worker.label || "Worker"} (streaming)`),
              ),
          )
          .when(Boolean(st.streamText.trim()), (el) =>
            el.child(
              TextView.markdown(`md-worker-stream-${worker.id}`, st.streamText)
                .raw_html(false)
                .selectable(true)
                .scrollable(false),
            ),
          ),
      );
    }

    return nodes;
  }

  renderMainPanel(p) {
    const activeWorker = this.activeWorkerId ? this.workers.get(this.activeWorkerId) ?? null : null;
    const workerStream = activeWorker ? this.workerStreams.get(activeWorker.id) : null;
    const isStreaming = activeWorker
      ? Boolean(workerStream?.streaming) || activeWorker.status === "running"
      : this.chatStreaming;

    const visiblePendingInputs = Array.from(this.pendingInputs.values()).filter((inp) => {
      if (inp.status !== "open") return false;
      if (activeWorker) return inp.worker_id === activeWorker.id;
      return true;
    });

    const noticeText = activeWorker ? workerStream?.notice : this.chatNotice;
    const bannerError = this.lastError?.message ?? this.connError;

    const headerButton = (id, label, onClick, danger = false) =>
      div()
        .id(id)
        .px(9)
        .py(4)
        .rounded(4)
        .bg(p.surface)
        .border(1)
        .border_color(danger ? p.error : p.border)
        .text_size(11.5)
        .font_medium()
        .text_color(danger ? p.error : p.fg)
        .cursor_pointer()
        .hover((s) => s.bg(p.hover))
        .on_click(onClick)
        .child(label);

    const feedNodes = activeWorker
      ? this.renderWorkerFeed(activeWorker, p)
      : this.renderCentralFeed(p);

    const wStatus = activeWorker ? statusStyle(activeWorker.status, p) : null;
    const connPillColor =
      this.connState === "connected"
        ? p.done
        : this.connState === "connecting" || this.connState === "authenticating"
          ? p.blocked
          : p.error;

    return v_flex()
      .id("main-panel")
      .flex_1()
      .min_w(0)
      .h_full()
      .bg(p.bg)
      .child(
        // Top header bar
        h_flex()
          .w_full()
          .h(42)
          .flex_none()
          .px(14)
          .items_center()
          .justify_between()
          .gap(10)
          .bg(p.chrome)
          .border_b(1)
          .border_color(p.border)
          .child(
            h_flex()
              .flex_1()
              .min_w(0)
              .items_center()
              .gap(8)
              .when(Boolean(activeWorker), (el) =>
                el.child(
                  div()
                    .id("back-to-central-btn")
                    .px(7)
                    .py(2)
                    .rounded(3)
                    .bg(p.surface)
                    .border(1)
                    .border_color(p.border)
                    .text_size(11)
                    .text_color(p.muted)
                    .cursor_pointer()
                    .hover((s) => s.bg(p.hover).text_color(p.fg))
                    .on_click((_e, cx) => this.selectCentralChat(cx))
                    .child("← Chat"),
                ),
              )
              .child(
                div()
                  .text_size(13)
                  .font_semibold()
                  .text_color(p.fg)
                  .truncate()
                  .child(activeWorker ? activeWorker.label || activeWorker.id : "Central Orchestrator"),
              )
              .when(Boolean(activeWorker && wStatus), (el) =>
                el
                  .child(
                    div()
                      .px(6)
                      .py(1)
                      .rounded(3)
                      .bg(p.surface)
                      .text_size(10.5)
                      .font_medium()
                      .text_color(wStatus.color)
                      .child(wStatus.label),
                  )
                  .child(
                    div()
                      .px(6)
                      .py(1)
                      .rounded(3)
                      .bg(p.surface)
                      .text_size(10.5)
                      .text_color(p.iris)
                      .child(activeWorker.profile_id || "worker"),
                  )
                  .when(Boolean(activeWorker.cwd), (inner) =>
                    inner.child(
                      div()
                        .text_size(11)
                        .text_color(p.dim)
                        .truncate()
                        .child(activeWorker.cwd),
                    ),
                  ),
              ),
          )
          .child(
            h_flex()
              .flex_none()
              .items_center()
              .gap(6)
              .when(isStreaming && this.connState === "connected", (el) =>
                el.child(
                  headerButton("hdr-abort-btn", "Abort", (_e, cx) => this.abortActive(cx), true),
                ),
              )
              .when(
                Boolean(activeWorker && !isTerminalStatus(activeWorker.status) && this.connState === "connected"),
                (el) =>
                  el.child(
                    headerButton(
                      "hdr-stop-worker-btn",
                      "Stop Worker",
                      (_e, cx) => this.stopWorker(activeWorker.id, cx),
                      true,
                    ),
                  ),
              ),
          ),
      )
      .when(Boolean(bannerError), (el) =>
        el.child(
          h_flex()
            .id("error-banner")
            .w_full()
            .flex_none()
            .px(14)
            .py(7)
            .items_center()
            .justify_between()
            .gap(8)
            .bg(p.surface)
            .border_b(1)
            .border_color(p.error)
            .child(
              div()
                .flex_1()
                .min_w(0)
                .text_size(11.5)
                .text_color(p.error)
                .truncate()
                .child(bannerError),
            )
            .child(
              h_flex()
                .flex_none()
                .items_center()
                .gap(6)
                .when(this.connState !== "connected", (row) =>
                  row.child(
                    div()
                      .id("banner-reconnect-btn")
                      .px(8)
                      .py(2)
                      .rounded(3)
                      .bg(p.bg)
                      .border(1)
                      .border_color(p.border)
                      .text_size(11)
                      .text_color(p.fg)
                      .cursor_pointer()
                      .hover((s) => s.bg(p.hover))
                      .on_click((_e, cx) => this.manualReconnect(cx))
                      .child("Reconnect"),
                  ),
                )
                .when(Boolean(this.lastError), (row) =>
                  row.child(
                    div()
                      .id("dismiss-error-btn")
                      .px(5)
                      .py(1)
                      .rounded(3)
                      .text_size(11)
                      .text_color(p.muted)
                      .cursor_pointer()
                      .hover((s) => s.bg(p.hover))
                      .on_click((_e, cx) => {
                        this.lastError = null;
                        cx.notify();
                      })
                      .child("✕"),
                  ),
                ),
            ),
        ),
      )
      .when(Boolean(noticeText), (el) =>
        el.child(
          h_flex()
            .w_full()
            .flex_none()
            .px(14)
            .py(5)
            .items_center()
            .gap(7)
            .bg(p.chrome)
            .border_b(1)
            .border_color(p.border)
            .child(div().text_size(11).text_color(p.working).frames(SPINNER_FRAMES, 90))
            .child(div().text_size(11.5).text_color(p.muted).child(noticeText)),
        ),
      )
      .when(visiblePendingInputs.length > 0, (el) =>
        el.child(
          v_flex()
            .id("pending-inputs-bar")
            .w_full()
            .flex_none()
            .px(14)
            .py(8)
            .gap(6)
            .bg(p.chrome)
            .border_b(1)
            .border_color(p.border)
            .children(visiblePendingInputs.map((inp) => this.renderNeedsInputCard(inp, p))),
        ),
      )
      .child(
        // Main scrollable message/event feed
        v_flex()
          .id("feed-scroll")
          .flex_1()
          .min_h(0)
          .w_full()
          .px(14)
          .py(12)
          .gap(8)
          .overflow_y_scrollbar()
          .track_scroll(this.feedScroll)
          .children(feedNodes),
      )
      .child(
        // Bottom composer & connection bar
        v_flex()
          .id("composer-area")
          .w_full()
          .flex_none()
          .px(14)
          .py(10)
          .gap(7)
          .bg(p.chrome)
          .border_t(1)
          .border_color(p.border)
          .child(
            h_flex()
              .w_full()
              .items_end()
              .gap(8)
              .child(
                div()
                  .flex_1()
                  .min_w(0)
                  .bg(p.surface)
                  .border(1)
                  .border_color(p.input)
                  .rounded(5)
                  .px(10)
                  .py(6)
                  .text_size(13)
                  .text_color(p.fg)
                  .child(Textarea.new(this.composerState)),
              )
              .when(isStreaming && this.connState === "connected", (el) =>
                el.child(
                  div()
                    .id("composer-stop-btn")
                    .px(12)
                    .py(8)
                    .rounded(5)
                    .bg(p.surface)
                    .border(1)
                    .border_color(p.error)
                    .text_size(12)
                    .font_semibold()
                    .text_color(p.error)
                    .cursor_pointer()
                    .hover((s) => s.bg(p.hover))
                    .on_click((_e, cx) => this.abortActive(cx))
                    .child("Stop"),
                ),
              )
              .child(
                div()
                  .id("composer-send-btn")
                  .px(14)
                  .py(8)
                  .rounded(5)
                  .bg(this.connState === "connected" ? p.accent : p.raised)
                  .text_size(12)
                  .font_semibold()
                  .text_color(this.connState === "connected" ? p.accentFg : p.dim)
                  .when(this.connState === "connected", (btn) =>
                    btn
                      .cursor_pointer()
                      .hover((s) => s.bg(p.solid).text_color(p.solidFg))
                      .on_click((_e, cx) => this.sendComposer(cx)),
                  )
                  .child("Send"),
              ),
          )
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .gap(8)
              .child(
                div()
                  .text_size(11)
                  .text_color(p.dim)
                  .truncate()
                  .child(
                    activeWorker
                      ? `Direct to worker: ${activeWorker.label || activeWorker.id} · Enter to send`
                      : "Central Orchestrator · Enter to send · Shift+Enter newline",
                  ),
              )
              .child(
                h_flex()
                  .flex_none()
                  .items_center()
                  .gap(6)
                  .child(
                    h_flex()
                      .items_center()
                      .gap(5)
                      .px(7)
                      .py(2)
                      .rounded(3)
                      .bg(p.surface)
                      .border(1)
                      .border_color(p.border)
                      .child(div().size(6).rounded(3).bg(connPillColor))
                      .child(
                        div()
                          .text_size(10.5)
                          .text_color(p.muted)
                          .child(
                            this.connState === "connected"
                              ? `daemon v${this.daemonInfo?.version ?? "1"}`
                              : this.connState === "connecting"
                                ? "connecting"
                                : "offline",
                          ),
                      ),
                  )
                  .when(this.connState !== "connected", (el) =>
                    el.child(
                      div()
                        .id("footer-reconnect-btn")
                        .px(7)
                        .py(2)
                        .rounded(3)
                        .bg(p.surface)
                        .border(1)
                        .border_color(p.border)
                        .text_size(10.5)
                        .text_color(p.fg)
                        .cursor_pointer()
                        .hover((s) => s.bg(p.hover))
                        .on_click((_e, cx) => this.manualReconnect(cx))
                        .child("Reconnect"),
                    ),
                  ),
              ),
          ),
      );
  }

  render(cx) {
    // Resume paused reconnect loop when window becomes visible again
    if (!checking() && this.reconnectPaused && window()?.visible === true) {
      this.reconnectPaused = false;
      this.scheduleReconnect(cx, 150);
    }

    const p = palette(theme());

    return h_flex()
      .id("vesapa-orchestrator-root")
      .size_full()
      .min_w(0)
      .min_h(0)
      .bg(p.bg)
      .text_color(p.fg)
      .track_focus(this.focusHandle)
      .on_key_down((e, kcx) => {
        if (e.keystroke === "escape" && props()?.overlay) {
          closeOverlay(props().overlay);
          kcx.stop_propagation();
        }
      })
      .child(this.renderSidebar(p))
      .child(this.renderMainPanel(p));
  }
}
