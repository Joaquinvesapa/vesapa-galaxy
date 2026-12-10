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
  exec,
  home,
  layout,
  nextCommand,
  notify,
  pickFiles,
  playSound,
  props,
  readTextFile,
  setShared,
  shared,
  window,
} from "herdr";
import { readFile } from "fs/promises";
import { Buffer } from "buffer";
import { WebSocket } from "websocket";

const DEFAULT_WS_URL = "ws://127.0.0.1:4390/ws";
const SPINNER_FRAMES = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const MAX_RECONNECT_MS = 10000;
const INITIAL_RECONNECT_MS = 1000;
const STREAM_MAX_WIDTH = 840;
const MAX_PENDING_IMAGES = 4;
const MAX_IMAGE_BYTES = 3 * 1024 * 1024;
const DEFAULT_THINKING_LEVELS = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
const EXEC_STDOUT_GUARD_BYTES = 8 * 1024 * 1024 - 1024;

const SUPPORTED_IMAGE_MIMES = new Set([
  "image/png",
  "image/jpeg",
  "image/webp",
]);

const EXT_TO_IMAGE_MIME = Object.freeze({
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  webp: "image/webp",
});

const MIME_TO_EXT = Object.freeze({
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/webp": "webp",
});

const CLIPBOARD_IMAGE_SCRIPT = [
  "set -e",
  'if [ -n "${WAYLAND_DISPLAY:-}" ] && command -v wl-paste >/dev/null 2>&1; then',
  '  types=$(wl-paste --list-types 2>/dev/null || true)',
  '  mime=""',
  "  for m in image/png image/jpeg image/webp; do",
  '    if printf "%s\\n" "$types" | tr -d "\\r" | grep -qx "$m"; then',
  '      mime="$m"',
  "      break",
  "    fi",
  "  done",
  '  [ -n "$mime" ] || exit 3',
  '  printf "%s\\n" "$mime"',
  '  wl-paste --no-newline -t "$mime" 2>/dev/null | base64 | tr -d "\\r\\n"',
  "elif command -v xclip >/dev/null 2>&1; then",
  '  types=$(xclip -selection clipboard -t TARGETS -o 2>/dev/null || true)',
  '  mime=""',
  "  for m in image/png image/jpeg image/webp; do",
  '    if printf "%s\\n" "$types" | tr -d "\\r" | grep -qx "$m"; then',
  '      mime="$m"',
  "      break",
  "    fi",
  "  done",
  '  [ -n "$mime" ] || exit 3',
  '  printf "%s\\n" "$mime"',
  '  xclip -selection clipboard -t "$mime" -o 2>/dev/null | base64 | tr -d "\\r\\n"',
  "elif command -v pngpaste >/dev/null 2>&1; then",
  '  data=$(pngpaste - 2>/dev/null | base64 | tr -d "\\r\\n" || true)',
  '  [ -n "$data" ] || exit 3',
  '  printf "image/png\\n%s" "$data"',
  "else",
  "  exit 4",
  "fi",
].join("\n");

// Strictly Noir Design System tokens (design/system.md)
const NOIR = Object.freeze({
  crust: "#020106",
  base: "#07040e",
  surface: "#0f0a17",
  overlay: "#1a1523",
  border: "#25202e",
  selection: "#382f48",
  text: "#e0def4",
  subtle: "#908caa",
  muted: "#7a7694",
  rose: "#ea9a97",
  primaryHover: "#f1b2b0",
  love: "#eb6f92",
  gold: "#f6c177",
  blue: "#8eb1f1",
  green: "#8ecfa4",
  foam: "#9ccfd8",
  iris: "#c4a7e7",
});

const FONTS = Object.freeze({
  serif: "IBM Plex Serif",
  sans: "IBM Plex Sans",
  mono: "IBM Plex Mono",
});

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

function statusMeta(status) {
  switch (status) {
    case "running":
    case "starting":
      return { color: NOIR.blue, glyph: "○", label: "working", active: true };
    case "waiting_input":
      return { color: NOIR.gold, glyph: "◆", label: "needs you", active: false };
    case "completed":
      return { color: NOIR.green, glyph: "●", label: "done", active: false };
    case "failed":
      return { color: NOIR.love, glyph: "■", label: "failed", active: false };
    case "stopped":
      return { color: NOIR.subtle, glyph: "◌", label: "stopped", active: false };
    case "paused":
      return { color: NOIR.subtle, glyph: "◌", label: "paused", active: false };
    case "handed_off":
      return { color: NOIR.iris, glyph: "◇", label: "handed off", active: false };
    case "idle":
      return { color: NOIR.foam, glyph: "●", label: "listo", active: false };
    default:
      return { color: NOIR.subtle, glyph: "◌", label: status ?? "idle", active: false };
  }
}

function baseName(filePath) {
  if (typeof filePath !== "string") return "imagen";
  const parts = filePath.split(/[/\\]/).filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1] : "imagen";
}

function mimeTypeFromPath(filePath) {
  const name = baseName(filePath);
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) return null;
  const ext = name.slice(dot + 1).toLowerCase();
  return EXT_TO_IMAGE_MIME[ext] ?? null;
}

function estimateBase64Bytes(b64) {
  const clean = b64.replace(/\s+/g, "");
  if (!clean) return 0;
  const pad = clean.endsWith("==") ? 2 : clean.endsWith("=") ? 1 : 0;
  return Math.max(0, Math.floor((clean.length * 3) / 4) - pad);
}

function formatImageSizeKb(bytes) {
  return Math.max(1, Math.round((bytes ?? 0) / 1024));
}

function formatImageCountTag(count) {
  return count === 1 ? "[1 imagen]" : `[${count} imágenes]`;
}

function extractImageCount(obj) {
  if (!obj || typeof obj !== "object") return 0;
  if (typeof obj.image_count === "number" && obj.image_count > 0) {
    return obj.image_count;
  }
  if (Array.isArray(obj.images) && obj.images.length > 0) {
    return obj.images.length;
  }
  return 0;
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

function formatCompactJson(value, maxLen = 110) {
  if (value == null) return "";
  let s;
  if (typeof value === "string") {
    s = value;
  } else if (typeof value === "object" && !Array.isArray(value)) {
    const pairs = [];
    for (const [k, v] of Object.entries(value)) {
      if (v === undefined || v === null) continue;
      const rendered =
        typeof v === "string"
          ? v.includes(" ")
            ? `"${v}"`
            : v
          : typeof v === "number" || typeof v === "boolean"
            ? String(v)
            : JSON.stringify(v);
      pairs.push(`${k}=${rendered}`);
    }
    s = pairs.join(" ");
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

function formatDuration(ms) {
  if (typeof ms !== "number" || Number.isNaN(ms)) return "";
  if (ms >= 1000) return `${(ms / 1000).toFixed(1)}s`;
  return `${Math.round(ms)}ms`;
}

function formatTokensCompact(n) {
  if (n == null || typeof n !== "number" || Number.isNaN(n)) return "—";
  if (n >= 1_000_000) {
    return `${(n / 1_000_000).toFixed(n % 1_000_000 === 0 ? 0 : 1)}M`;
  }
  if (n >= 10_000) return `${Math.round(n / 1_000)}k`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return `${Math.round(n)}`;
}

function formatModelShort(model) {
  if (typeof model !== "string") return "";
  const trimmed = model.trim();
  if (!trimmed) return "";
  const slashIdx = trimmed.lastIndexOf("/");
  if (slashIdx >= 0 && slashIdx < trimmed.length - 1) {
    return trimmed.slice(slashIdx + 1);
  }
  return trimmed;
}

function formatModelWithThinking(model, thinking) {
  const short = formatModelShort(model);
  if (!short) return "";
  const t = typeof thinking === "string" ? thinking.trim() : "";
  return t ? `${short} · ${t}` : short;
}

function formatCostShort(usage) {
  const cost = usage?.totals?.cost_usd;
  if (typeof cost !== "number" || !Number.isFinite(cost) || cost <= 0) return "";
  return cost >= 0.01 ? `$${cost.toFixed(2)}` : `$${cost.toFixed(3)}`;
}

function formatContextLabel(usage) {
  if (!usage || !usage.context_window) return null;
  const used = formatTokensCompact(usage.tokens);
  const max = formatTokensCompact(usage.context_window);
  const pct =
    typeof usage.percent === "number" && !Number.isNaN(usage.percent)
      ? Math.round(usage.percent)
      : typeof usage.tokens === "number" &&
          !Number.isNaN(usage.tokens) &&
          usage.context_window > 0
        ? Math.round((usage.tokens / usage.context_window) * 100)
        : null;
  const cost = formatCostShort(usage);
  const costSuffix = cost ? ` · ${cost}` : "";
  const text =
    (pct !== null ? `ctx ${used} / ${max} (${pct}%)` : `ctx ${used} / ${max}`) + costSuffix;
  const shortText = (pct !== null ? `${used}/${max} · ${pct}%` : `${used}/${max}`) + costSuffix;
  const color =
    pct !== null && pct >= 85
      ? NOIR.love
      : pct !== null && pct >= 65
        ? NOIR.gold
        : NOIR.subtle;
  return { text, shortText, color };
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

function findLayoutNode(node, id) {
  if (!node || typeof node !== "object") return null;
  if (node.id === id) return node;
  if (Array.isArray(node.children)) {
    for (const child of node.children) {
      const found = findLayoutNode(child, id);
      if (found) return found;
    }
  }
  return null;
}

function findStageActive() {
  if (checking()) return null;
  try {
    const stage = findLayoutNode(layout(), "stage");
    if (stage && typeof stage.active === "string") {
      return stage.active;
    }
  } catch {}
  try {
    const fallback = shared("noir.central");
    if (fallback === true) return "central";
    if (fallback === false) return "work";
  } catch {}
  return null;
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
    backgroundActivity: null,
  };
}

function formatStateEventText(payload) {
  if (payload?.event === "exited") {
    const code = payload.code;
    if (code === 0) return "Proceso finalizado correctamente (código 0).";
    if (typeof code === "number") return `Proceso finalizado (código ${code}).`;
    return "Proceso finalizado.";
  }
  if (payload?.event === "resumed") {
    return "Sesión retomada.";
  }
  if (typeof payload?.message === "string" && payload.message.trim()) {
    return payload.message.replace(/\s+/g, " ").trim();
  }
  if (typeof payload?.event === "string" && payload.event.trim()) {
    return payload.event.replace(/\s+/g, " ").trim();
  }
  if (typeof payload?.status === "string" && payload.status.trim()) {
    const reason =
      typeof payload.reason === "string" && payload.reason.trim()
        ? ` — ${payload.reason.replace(/\s+/g, " ").trim()}`
        : "";
    return `Estado: ${payload.status.replace(/\s+/g, " ").trim()}${reason}`;
  }
  return "Cambio de estado";
}

// Merge start + end tool events sharing the same call_id in replayed worker.history
// and group consecutive tool calls into a single inline trace block.
function buildWorkerHistoryItems(events) {
  const items = [];
  const toolsByCallId = new Map();

  for (const ev of events ?? []) {
    const payload = ev?.payload ?? {};
    if (ev?.kind === "tool") {
      const callId =
        typeof payload.call_id === "string" && payload.call_id.length > 0
          ? payload.call_id
          : `ev-${ev.id}`;
      const phase = payload.phase;
      const existing = toolsByCallId.get(callId);

      if (existing) {
        if (payload.tool_name) existing.tool_name = payload.tool_name;
        if (payload.args !== undefined && existing.args === undefined) {
          existing.args = payload.args;
        }
        if (payload.output !== undefined) {
          existing.output = payload.output;
        } else if (payload.content !== undefined) {
          existing.output = existing.output
            ? `${existing.output}${payload.content}`
            : String(payload.content);
        }
        if (payload.is_error !== undefined) {
          existing.is_error = Boolean(payload.is_error);
        }
        if (typeof payload.duration_ms === "number") {
          existing.duration_ms = payload.duration_ms;
        }
        if (phase === "end" || payload.output !== undefined || payload.is_error !== undefined) {
          existing.status = existing.is_error ? "error" : "done";
        }
      } else {
        const isError = Boolean(payload.is_error);
        const tool = {
          call_id: callId,
          tool_name: payload.tool_name ?? "tool",
          args: payload.args,
          output: payload.output ?? payload.content ?? "",
          status: phase === "start" ? "running" : isError ? "error" : "done",
          is_error: isError,
          duration_ms: typeof payload.duration_ms === "number" ? payload.duration_ms : null,
        };
        toolsByCallId.set(callId, tool);
        const prev = items[items.length - 1];
        if (prev && prev.kind === "tool_group") {
          prev.tools.push(tool);
        } else {
          items.push({
            kind: "tool_group",
            id: `tg-${ev.id}`,
            tools: [tool],
          });
        }
      }
      continue;
    }

    if (ev?.kind === "milestone") {
      if (payload.kind === "turn_settled" && !payload.aborted) {
        continue;
      }
      const text =
        payload.kind === "turn_settled" && payload.aborted
          ? "Turno abortado."
          : extractText(payload);
      if (text.trim()) {
        items.push({
          kind: "notice",
          id: `ev-${ev.id}`,
          text,
          created_at: ev.created_at,
        });
      }
      continue;
    }

    if (ev?.kind === "background_activity") {
      continue;
    }

    if (ev?.kind === "message") {
      const role = payload.role ?? "assistant";
      const text = extractText(payload);
      const imageCount = extractImageCount(payload);
      if (role === "assistant" && !text.trim()) {
        continue;
      }
      if (role === "system_notice" && !text.trim()) {
        continue;
      }
      if (role === "user") {
        if (!text.trim() && imageCount === 0) {
          continue;
        }
        const prev = items[items.length - 1];
        if (
          prev &&
          prev.kind === "message" &&
          prev.role === "user" &&
          prev.text.trim() === text.trim()
        ) {
          if (imageCount > (prev.image_count ?? 0)) {
            prev.image_count = imageCount;
          }
          continue;
        }
      }
      items.push({
        kind: "message",
        id: `ev-${ev.id}`,
        role,
        text,
        image_count: imageCount,
        created_at: ev.created_at,
      });
      continue;
    }

    if (ev?.kind === "error") {
      items.push({
        kind: "error",
        id: `ev-${ev.id}`,
        text: extractText(payload),
        created_at: ev.created_at,
      });
      continue;
    }

    if (ev?.kind === "input_request") {
      const promptText = payload.prompt ?? extractText(payload);
      items.push({
        kind: "notice",
        id: `ev-${ev.id}`,
        text: `Solicitó input (${payload.kind ?? "input"}): ${promptText}`,
        created_at: ev.created_at,
      });
      continue;
    }

    if (ev?.kind === "input_response") {
      items.push({
        kind: "notice",
        id: `ev-${ev.id}`,
        text: `Respuesta enviada: ${formatCompactJson(payload.response ?? payload, 120)}`,
        created_at: ev.created_at,
      });
      continue;
    }

    if (ev?.kind === "state") {
      items.push({
        kind: "system_notice",
        id: `ev-${ev.id}`,
        text: formatStateEventText(payload),
        created_at: ev.created_at,
      });
      continue;
    }

    const fallbackText = formatStateEventText(payload);
    if (fallbackText.trim()) {
      items.push({
        kind: "system_notice",
        id: `ev-${ev.id}`,
        text: fallbackText,
        created_at: ev.created_at,
      });
    }
  }

  return items;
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

    // Navigation: null = Central Orchestrator Chat; string = Direct Worker View
    this.activeWorkerId = null;
    this.subscribedWorkerId = null;
    this.workerDrawerOpen = false;
    this.pinned = true;
    this.wasCentralActive = true;
    this.repinTask = null;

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
    this.centralContextUsage = null;
    this.centralModel = null;
    this.centralThinking = null;
    this.defaultWorkerModel = null;
    this.defaultWorkerThinking = null;
    this.models = [];
    this.modelsRuntime = null;
    this.modelsLoading = false;
    this.modelPickerOpen = false;
    this.modelPickerTarget = { kind: "central" }; // { kind: "central" | "worker" | "default_worker", workerId?, label? }
    this.modelPickerThinking = null;
    this.nextLocalId = 1;
    this.nextClipboardImageSeq = 1;
    this.pendingImages = [];
    this.attachError = null;

    // Workers, profiles, and pending inputs
    this.workers = new Map();
    this.workerContextUsage = new Map();
    this.prevWorkerStatus = new Map();
    this.profiles = [];
    this.pendingInputs = new Map(); // request_id -> PendingInputRecord
    this.centralPendingInputs = new Map(); // request_id -> { id, worker_id: null, kind, prompt, options, status: "open" }
    this.notifiedInputIds = new Set();
    this.inputStates = new Map(); // request_id -> InputState (for kind === "input")
    this.workerStreams = new Map(); // worker_id -> stream state
    this.expandedTools = new Set();
    this.expandedToolGroups = new Set();
    this.expandedThinking = new Set();
    this.lastPublishedStatusJson = null;

    // Connection / task handles
    this.socket = null;
    this.writeChain = Promise.resolve();
    this.connectTask = null;
    this.reconnectTask = null;
    this.reconnectDelayMs = INITIAL_RECONNECT_MS;
    this.reconnectPaused = false;
    this.cmdTask = null;

    // Retained UI handles (created outside render)
    this.focusHandle = cx.focus_handle();
    this.scroll = ScrollHandle.new();
    this.modelFilterState = InputState.new({
      placeholder: "Filtrar modelos por provider o nombre...",
    });
    this.modelFilterState.on("change", (_ev, icx) => {
      icx.notify();
    });
    this.composerState = TextareaState.new({
      placeholder: "Pedile una tarea, consultá estado o dirigí un worker...",
      rows: 1,
    });
    this.composerState.set_auto_grow(1, 6);
    this.composerState.set_soft_wrap(true);
    this.composerState.on("submit", (ev, scx) => {
      if (!ev?.shift) {
        this.sendComposer(scx);
      }
    });
    this.composerState.on("paste_other", (_ev, scx) => {
      if (!checking()) {
        this.pasteImageFromClipboard(scx);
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
        } else if (cmd === "toggle_workers") {
          this.workerDrawerOpen = !this.workerDrawerOpen;
          if (this.workerDrawerOpen) {
            this.modelPickerOpen = false;
          }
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
    if (this.repinTask) {
      this.repinTask.cancel();
      this.repinTask = null;
    }

    if (!checking()) {
      this.connState = "offline";
      this.chatStreaming = false;
      this.publishSharedStatus();
    }

    for (const state of this.inputStates.values()) {
      try {
        state.release();
      } catch {}
    }
    this.inputStates.clear();
    this.centralPendingInputs.clear();

    try {
      this.modelFilterState?.release();
    } catch {}
    try {
      this.composerState?.release();
    } catch {}
    try {
      this.scroll?.release();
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

  resetWorkerLiveBuffers(st) {
    if (!st) return;
    st.streaming = false;
    st.streamText = "";
    st.thinkingText = "";
    st.liveTools = [];
    st.backgroundActivity = null;
  }

  ensureInputState(record) {
    if (!record || record.kind !== "input" || record.status !== "open") return;
    if (this.inputStates.has(record.id)) return;
    const state = InputState.new({
      placeholder: "Escribí tu respuesta y presioná Enter...",
    });
    const reqId = record.id;
    const workerId = record.worker_id;
    state.on("submit", (_ev, icx) => {
      const val = state.value().trim();
      if (!val) return;
      if (workerId == null) {
        this.respondCentralInput(reqId, { kind: "text", value: val }, icx);
      } else {
        this.respondInput(workerId, reqId, { kind: "text", value: val }, icx);
      }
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

  clearCentralPendingInputs() {
    for (const reqId of Array.from(this.centralPendingInputs.keys())) {
      this.releaseInputState(reqId);
    }
    this.centralPendingInputs.clear();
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
      if (!nextOpenIds.has(existingId) && !this.centralPendingInputs.has(existingId)) {
        this.releaseInputState(existingId);
      }
    }
  }

  scheduleReconnect(cx, explicitDelayMs) {
    if (this.closed) return;
    if (
      this.connState === "connected" ||
      this.connState === "connecting" ||
      this.connState === "authenticating"
    ) {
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
    this.clearCentralPendingInputs();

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
    this.publishSharedStatus();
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
        this.connError = `Token no encontrado en ${tokenPath}. Iniciá el daemon con "vesapa-galaxy start".`;
        this.connectTask = null;
        this.publishSharedStatus();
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
        this.connError = `No se pudo conectar a ${this.daemonUrl}: ${err?.message ?? String(err)}`;
        this.connectTask = null;
        this.publishSharedStatus();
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
      this.publishSharedStatus();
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
        this.connError = `Falló el handshake: ${err?.message ?? String(err)}`;
        this.connectTask = null;
        this.publishSharedStatus();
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
            this.connError = `Desconectado del daemon (${err?.message ?? "conexión cerrada"})`;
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
            this.connError = "Conexión con el daemon cerrada.";
          }
          this.subscribedWorkerId = null;
          this.clearCentralPendingInputs();
          this.connectTask = null;
          this.publishSharedStatus();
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
        this.sendFrame({ type: "model.list" }, cx);
        if (this.activeWorkerId) {
          this.subscribedWorkerId = this.activeWorkerId;
          this.sendFrame({ type: "worker.subscribe", worker_id: this.activeWorkerId }, cx);
        }
        this.publishSharedStatus();
        break;
      }

      case "auth.error": {
        this.connState = "error";
        this.connError = `Error de autenticación: ${msg.message ?? "token inválido"}`;
        this.publishSharedStatus();
        break;
      }

      case "chat.snapshot": {
        const prevSessionId = this.chatSessionId;
        const sessionSwitched =
          msg.session_id != null && msg.session_id !== prevSessionId;
        this.chatSessionId = msg.session_id ?? this.chatSessionId;
        if (sessionSwitched) {
          this.chatStreaming = false;
          this.chatStreamText = "";
          this.chatThinkingText = "";
          this.chatLiveTools = [];
          if (prevSessionId != null) {
            this.centralContextUsage = null;
            this.clearCentralPendingInputs();
            this.publishSharedStatus();
          }
          this.pinned = true;
          this.loadingOlderChat = false;
          this.chatMessages = [];
        }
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
        if (!this.activeWorkerId) {
          this.pinned = !wasLoadingOlder;
        }
        break;
      }

      case "chat.event": {
        this.applyChatEvent(msg.event);
        this.publishSharedStatus();
        break;
      }

      case "chat.context_usage": {
        this.centralContextUsage = msg.usage ?? null;
        if (msg.usage?.model) {
          this.centralModel = msg.usage.model;
        }
        if (msg.usage?.thinking_level) {
          this.centralThinking = msg.usage.thinking_level;
        }
        break;
      }

      case "chat.model_updated": {
        this.centralModel = msg.model ?? this.centralModel;
        this.centralThinking = msg.thinking ?? null;
        if (this.centralContextUsage) {
          this.centralContextUsage = {
            ...this.centralContextUsage,
            model: this.centralModel,
            thinking_level: this.centralThinking,
          };
        }
        break;
      }

      case "model.snapshot": {
        this.modelsLoading = false;
        this.modelsRuntime = msg.runtime ?? this.modelsRuntime;
        this.models = Array.isArray(msg.models) ? msg.models : [];
        if (msg.central_model) this.centralModel = msg.central_model;
        if (msg.central_thinking !== undefined) this.centralThinking = msg.central_thinking;
        this.defaultWorkerModel = msg.default_worker_model ?? null;
        this.defaultWorkerThinking = msg.default_worker_thinking ?? null;
        break;
      }

      case "chat.needs_input": {
        if (!msg.request_id) break;
        const isNew = !this.centralPendingInputs.has(msg.request_id);
        const record = {
          id: msg.request_id,
          worker_id: null,
          kind: msg.kind ?? "input",
          prompt: msg.prompt ?? "Central necesita una confirmación para continuar.",
          options: msg.options ?? null,
          status: "open",
        };
        this.centralPendingInputs.set(msg.request_id, record);
        this.ensureInputState(record);
        if (isNew && !this.isUserLookingAtCentral()) {
          this.emitAttention({
            title: "Central necesita confirmación",
            body:
              (record.prompt ?? "").trim() ||
              "El Orquestador Central espera tu respuesta para continuar.",
            level: "warning",
            sound: "blocked",
          });
        }
        this.publishSharedStatus();
        break;
      }

      case "chat.input_resolved": {
        if (msg.request_id) {
          this.centralPendingInputs.delete(msg.request_id);
          this.releaseInputState(msg.request_id);
          this.publishSharedStatus();
        }
        break;
      }

      case "worker.snapshot": {
        this.workers.clear();
        this.prevWorkerStatus.clear();
        for (const w of msg.workers ?? []) {
          if (w && w.id) {
            this.workers.set(w.id, w);
            this.prevWorkerStatus.set(w.id, w.status);
            if (isTerminalStatus(w.status)) {
              this.resetWorkerLiveBuffers(this.workerStreams.get(w.id));
            }
          }
        }
        for (const wid of Array.from(this.workerContextUsage.keys())) {
          if (!this.workers.has(wid)) {
            this.workerContextUsage.delete(wid);
          }
        }
        if (this.activeWorkerId && !this.workers.has(this.activeWorkerId)) {
          this.activeWorkerId = null;
          this.subscribedWorkerId = null;
          this.pinned = true;
        }
        this.notifiedInputIds.clear();
        for (const rec of msg.pending_inputs ?? []) {
          if (rec && rec.id && rec.status === "open") {
            this.notifiedInputIds.add(rec.id);
          }
        }
        this.syncPendingInputs(msg.pending_inputs ?? []);
        this.publishSharedStatus();
        break;
      }

      case "worker.updated": {
        if (msg.worker && msg.worker.id) {
          const prevStatus = this.prevWorkerStatus.get(msg.worker.id);
          this.workers.set(msg.worker.id, msg.worker);
          this.prevWorkerStatus.set(msg.worker.id, msg.worker.status);
          if (isTerminalStatus(msg.worker.status)) {
            this.resetWorkerLiveBuffers(this.workerStreams.get(msg.worker.id));
          }
          this.handleWorkerStatusTransition(prevStatus, msg.worker);
          this.publishSharedStatus();
        }
        break;
      }

      case "worker.dismissed": {
        if (!msg.worker_id) break;
        this.workers.delete(msg.worker_id);
        this.workerStreams.delete(msg.worker_id);
        this.workerContextUsage.delete(msg.worker_id);
        this.prevWorkerStatus.delete(msg.worker_id);
        for (const [reqId, inp] of Array.from(this.pendingInputs.entries())) {
          if (inp?.worker_id === msg.worker_id) {
            this.pendingInputs.delete(reqId);
            this.notifiedInputIds.delete(reqId);
            this.releaseInputState(reqId);
          }
        }
        if (this.subscribedWorkerId === msg.worker_id) {
          this.subscribedWorkerId = null;
        }
        if (this.activeWorkerId === msg.worker_id) {
          this.activeWorkerId = null;
          this.lastError = null;
          this.pinned = true;
        }
        this.publishSharedStatus();
        break;
      }

      case "worker.history": {
        if (!msg.worker_id) break;
        const st = this.getWorkerStream(msg.worker_id);
        st.history = Array.isArray(msg.events) ? msg.events : [];
        st.liveItems = [];
        if (this.workers.get(msg.worker_id)?.status !== "running") {
          this.resetWorkerLiveBuffers(st);
        }
        if (this.activeWorkerId === msg.worker_id) {
          this.pinned = true;
        }
        break;
      }

      case "worker.event": {
        if (!msg.worker_id || !msg.event) break;
        this.applyWorkerEvent(msg.worker_id, msg.event);
        this.publishSharedStatus();
        break;
      }

      case "worker.context_usage": {
        if (msg.worker_id && msg.usage) {
          this.workerContextUsage.set(msg.worker_id, msg.usage);
        }
        break;
      }

      case "worker.needs_input": {
        if (msg.input && msg.input.id) {
          if (msg.input.status === "open") {
            const isNew = !this.notifiedInputIds.has(msg.input.id);
            this.pendingInputs.set(msg.input.id, msg.input);
            this.notifiedInputIds.add(msg.input.id);
            this.ensureInputState(msg.input);
            if (isNew) {
              this.notifyNeedsInput(msg.input);
            }
          } else {
            this.pendingInputs.delete(msg.input.id);
            this.notifiedInputIds.delete(msg.input.id);
            this.releaseInputState(msg.input.id);
          }
          this.publishSharedStatus();
        }
        break;
      }

      case "worker.input_resolved": {
        if (msg.request_id) {
          this.pendingInputs.delete(msg.request_id);
          this.notifiedInputIds.delete(msg.request_id);
          this.releaseInputState(msg.request_id);
          this.publishSharedStatus();
        }
        break;
      }

      case "profile.snapshot": {
        this.profiles = Array.isArray(msg.profiles) ? msg.profiles : [];
        break;
      }

      case "error": {
        if (msg.code === "model_list_failed") {
          this.modelsLoading = false;
        }
        this.lastError = {
          code: msg.code ?? "error",
          message: msg.message ?? "Error desconocido del daemon",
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
        if (role === "user" && text.trimStart().startsWith("[Worker update]")) break;
        const last = this.chatMessages[this.chatMessages.length - 1];
        if (
          role === "user" &&
          last &&
          last._optimistic &&
          extractText(last.content).trim() === text.trim()
        ) {
          last._optimistic = false;
        } else if (text.trim() || this.chatLiveTools.length > 0 || (role === "assistant" && this.chatThinkingText.trim())) {
          this.chatMessages.push({
            id: `live-${this.nextLocalId++}`,
            session_id: this.chatSessionId ?? "",
            role,
            content: { text },
            tools:
              role === "assistant" && this.chatLiveTools.length > 0
                ? [...this.chatLiveTools]
                : undefined,
            thinking:
              role === "assistant" ? this.chatThinkingText.trim() || undefined : undefined,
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
            ? `${this.chatStreamText}${this.chatStreamText ? "\n\n" : ""}_(abortado)_`
            : this.chatStreamText;
          this.chatMessages.push({
            id: `settled-${this.nextLocalId++}`,
            session_id: this.chatSessionId ?? "",
            role: "assistant",
            content: { text: finalText },
            tools: this.chatLiveTools.length > 0 ? [...this.chatLiveTools] : undefined,
            thinking: this.chatThinkingText.trim() || undefined,
            created_at: Math.floor(Date.now() / 1000),
          });
        }
        this.chatStreamText = "";
        this.chatThinkingText = "";
        this.chatLiveTools = [];
        break;
      }

      case "compaction_start":
        this.chatNotice = "Compactando contexto de la sesión central…";
        break;

      case "compaction_end":
        this.chatNotice = null;
        if (event.summary) {
          this.chatMessages.push({
            id: `compact-${this.nextLocalId++}`,
            session_id: this.chatSessionId ?? "",
            role: "system_notice",
            content: { text: `Contexto compactado: ${event.summary}` },
            created_at: Math.floor(Date.now() / 1000),
          });
        }
        break;

      case "background_activity":
        break;

      case "error":
        this.chatStreaming = false;
        this.lastError = { code: "chat_error", message: event.message ?? "Error del orquestador" };
        break;

      case "exited":
        this.chatStreaming = false;
        if (event.code != null && event.code !== 0) {
          this.chatNotice = `El runtime del orquestador finalizó con código ${event.code}`;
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
        if (
          event.call_id &&
          !st.liveTools.some((t) => t.call_id === event.call_id) &&
          st.history.some(
            (ev) => ev?.kind === "tool" && ev?.payload?.call_id === event.call_id,
          )
        ) {
          st.history.push({
            id: `hist-end-${this.nextLocalId++}`,
            kind: "tool",
            payload: {
              phase: "end",
              call_id: event.call_id,
              tool_name: event.tool_name ?? "tool",
              is_error: Boolean(event.is_error),
              output: event.output ?? "",
              duration_ms: event.duration_ms ?? null,
            },
          });
          break;
        }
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
        if (
          role === "user" &&
          last &&
          last._optimistic &&
          (last.text ?? "").trim() === text.trim()
        ) {
          last._optimistic = false;
        } else if (text.trim() || st.liveTools.length > 0) {
          st.liveItems.push({
            id: `wlive-${this.nextLocalId++}`,
            kind: "message",
            role,
            text,
            tools: role === "assistant" && st.liveTools.length > 0 ? [...st.liveTools] : undefined,
            thinking: role === "assistant" ? st.thinkingText.trim() || undefined : undefined,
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
        st.backgroundActivity = null;
        if (st.streamText.trim() || st.liveTools.length > 0) {
          const finalText = event.aborted
            ? `${st.streamText}${st.streamText ? "\n\n" : ""}_(abortado)_`
            : st.streamText;
          st.liveItems.push({
            id: `wsettled-${this.nextLocalId++}`,
            kind: "message",
            role: "assistant",
            text: finalText,
            tools: st.liveTools.length > 0 ? [...st.liveTools] : undefined,
            thinking: st.thinkingText.trim() || undefined,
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
            prompt: event.prompt ?? "El worker requiere input",
            options: event.options ?? null,
            status: "open",
            answer: null,
            created_at: Math.floor(Date.now() / 1000),
            resolved_at: null,
          };
          const isNew = !this.notifiedInputIds.has(rec.id);
          this.pendingInputs.set(rec.id, rec);
          this.notifiedInputIds.add(rec.id);
          this.ensureInputState(rec);
          if (isNew) {
            this.notifyNeedsInput(rec);
          }
        }
        break;
      }

      case "background_activity": {
        const hint = extractText(
          event.summary ?? event.activity ?? event.message ?? event.text ?? event.label,
        );
        st.backgroundActivity = hint.trim() || null;
        break;
      }

      case "compaction_start":
        st.notice = "Compactando contexto del worker…";
        break;

      case "compaction_end":
        st.notice = null;
        break;

      case "error":
        st.streaming = false;
        st.liveItems.push({
          id: `werr-${this.nextLocalId++}`,
          kind: "error",
          text: event.message ?? "Error del worker",
          created_at: Math.floor(Date.now() / 1000),
        });
        break;

      case "exited":
        this.resetWorkerLiveBuffers(st);
        st.liveItems.push({
          id: `wexit-${this.nextLocalId++}`,
          kind: "system_notice",
          text: formatStateEventText({ event: "exited", code: event.code }),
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

  publishSharedStatus() {
    if (checking()) return;
    const counts = this.workerCounts();
    const payload = {
      connected: this.connState === "connected",
      centralBusy: Boolean(this.chatStreaming),
      working: counts.working,
      needsInput: counts.needsInput,
      done: counts.done,
      failed: counts.failed,
      total: counts.total,
    };
    const serialized = JSON.stringify(payload);
    if (serialized === this.lastPublishedStatusJson) return;
    this.lastPublishedStatusJson = serialized;
    try {
      setShared("vesapa.orchestrator.status", payload);
    } catch {}
  }

  isUserLookingAtCentral() {
    if (checking()) return true;
    return (
      window()?.active !== false &&
      (findStageActive() === "central" || Boolean(props()?.overlay))
    );
  }

  isUserLookingDirectlyAtWorker(workerId) {
    return this.isUserLookingAtCentral() && this.activeWorkerId === workerId;
  }

  emitAttention({ title, body, level, sound }) {
    if (checking()) return;
    try {
      notify({
        title,
        body,
        level,
        action: { name: "layout.select", args: { stack: "stage", child: "central" } },
      });
    } catch {}
    if (sound) {
      try {
        playSound(sound);
      } catch {}
    }
    if (window()?.active === false) {
      try {
        exec("notify-send", ["-a", "Central", title, body]).catch(() => {});
      } catch {}
    }
  }

  notifyNeedsInput(record) {
    if (checking() || !record) return;
    if (this.isUserLookingDirectlyAtWorker(record.worker_id)) return;
    const worker = this.workers.get(record.worker_id);
    const label = worker?.label || record.worker_id || "worker";
    const title = `Worker necesita input · ${label}`;
    const body =
      (record.prompt ?? "").trim() || "El worker espera tu respuesta para continuar.";
    this.emitAttention({
      title,
      body,
      level: "warning",
      sound: "blocked",
    });
  }

  handleWorkerStatusTransition(prevStatus, worker) {
    if (checking() || !worker) return;
    const nextStatus = worker.status;
    if (prevStatus === nextStatus) return;

    const label = worker.label || worker.id;
    const summary = (worker.latest_summary ?? "").trim();

    if (prevStatus === "running" && nextStatus === "failed") {
      this.emitAttention({
        title: `Worker falló · ${label}`,
        body: summary || "El worker terminó con error.",
        level: "error",
        sound: "blocked",
      });
      return;
    }

    if (prevStatus === "running" && (nextStatus === "idle" || nextStatus === "completed")) {
      if (!this.isUserLookingAtCentral()) {
        const isCompleted = nextStatus === "completed";
        this.emitAttention({
          title: isCompleted ? `Worker completado · ${label}` : `Worker listo · ${label}`,
          body: summary || (isCompleted ? "Finalizó su tarea." : "Completó el turno actual."),
          level: isCompleted ? "success" : "info",
          sound: "done",
        });
      }
    }
  }

  scheduleRepin(cx) {
    if (this.closed || checking()) return;
    if (this.repinTask) {
      this.repinTask.cancel();
      this.repinTask = null;
    }
    this.repinTask = cx.timer.after(16, (tcx) => {
      this.repinTask = null;
      if (this.closed || !this.pinned) return;
      tcx.notify();
    });
  }

  visiblePendingInputsForCurrentView() {
    return Array.from(this.pendingInputs.values()).filter((inp) => {
      if (inp.status !== "open") return false;
      if (this.activeWorkerId) return inp.worker_id === this.activeWorkerId;
      return true;
    });
  }

  hasFeedMessages() {
    if (!this.activeWorkerId) {
      return (
        this.chatMessages.length > 0 ||
        this.chatStreaming ||
        Boolean(this.chatStreamText) ||
        this.chatLiveTools.length > 0 ||
        this.centralPendingInputs.size > 0
      );
    }
    const st = this.workerStreams.get(this.activeWorkerId);
    if (!st) return false;
    return (
      st.history.length > 0 ||
      st.liveItems.length > 0 ||
      st.streaming ||
      Boolean(st.streamText) ||
      st.liveTools.length > 0
    );
  }

  selectCentralChat(cx) {
    if (this.subscribedWorkerId && this.connState === "connected") {
      this.sendFrame({ type: "worker.unsubscribe", worker_id: this.subscribedWorkerId }, cx);
    }
    this.subscribedWorkerId = null;
    this.activeWorkerId = null;
    this.workerDrawerOpen = false;
    this.lastError = null;
    this.attachError = null;
    this.pinned = true;
    cx.notify();
  }

  selectWorker(workerId, cx) {
    this.workerDrawerOpen = false;
    if (this.activeWorkerId === workerId) {
      cx.notify();
      return;
    }
    if (
      this.subscribedWorkerId &&
      this.subscribedWorkerId !== workerId &&
      this.connState === "connected"
    ) {
      this.sendFrame({ type: "worker.unsubscribe", worker_id: this.subscribedWorkerId }, cx);
    }
    this.activeWorkerId = workerId;
    this.lastError = null;
    this.attachError = null;
    this.pinned = true;
    this.getWorkerStream(workerId);
    if (this.connState === "connected") {
      this.subscribedWorkerId = workerId;
      this.sendFrame({ type: "worker.subscribe", worker_id: workerId }, cx);
    } else {
      this.subscribedWorkerId = null;
    }
    cx.notify();
  }

  removePendingImage(imageId, cx) {
    this.pendingImages = this.pendingImages.filter((img) => img.id !== imageId);
    this.attachError = null;
    cx.notify();
  }

  pickImages(cx) {
    if (checking() || this.closed) return;
    if (this.pendingImages.length >= MAX_PENDING_IMAGES) {
      this.attachError = `Máximo ${MAX_PENDING_IMAGES} imágenes por mensaje.`;
      cx.notify();
      return;
    }
    this.attachError = null;
    cx.notify();
    cx.spawn(async (tcx) => {
      let paths;
      try {
        paths = await pickFiles({ prompt: "Adjuntar imágenes", multiple: true });
      } catch (err) {
        if (this.closed) return;
        this.attachError = `No se pudo abrir el selector: ${err?.message ?? String(err)}`;
        tcx.notify();
        return;
      }
      if (this.closed || !Array.isArray(paths) || paths.length === 0) return;
      await this.attachImagePathsAsync(paths, tcx);
    });
  }

  attachImagePaths(paths, cx) {
    if (checking() || this.closed || !Array.isArray(paths) || paths.length === 0) return;
    cx.spawn(async (tcx) => {
      await this.attachImagePathsAsync(paths, tcx);
    });
  }

  async attachImagePathsAsync(paths, cx) {
    let firstError = null;

    for (const filePath of paths) {
      if (this.closed) return;
      if (typeof filePath !== "string" || !filePath.trim()) continue;

      if (this.pendingImages.length >= MAX_PENDING_IMAGES) {
        firstError = firstError ?? `Máximo ${MAX_PENDING_IMAGES} imágenes por mensaje.`;
        break;
      }

      const name = baseName(filePath);
      const mime = mimeTypeFromPath(filePath);
      if (!mime) {
        firstError =
          firstError ?? `Formato no soportado (${name}). Usá PNG, JPG, WEBP o GIF.`;
        continue;
      }

      let dataBase64 = "";
      let bytes = 0;

      try {
        const raw = await readFile(filePath);
        if (this.closed) return;
        bytes = raw?.byteLength ?? raw?.length ?? 0;
        if (bytes === 0) {
          firstError = firstError ?? `El archivo está vacío (${name}).`;
          continue;
        }
        if (bytes > MAX_IMAGE_BYTES) {
          firstError = firstError ?? `Imagen demasiado grande (${name}, máx. 10 MiB).`;
          continue;
        }
        dataBase64 = Buffer.from(raw).toString("base64");
      } catch (err) {
        const errMsg = err?.message ?? String(err);
        if (/outside every granted read root/i.test(errMsg)) {
          try {
            const res = await exec(
              "sh",
              [
                "-lc",
                'size=$(wc -c < "$1" 2>/dev/null | tr -d "[:space:]") || exit 2; [ -n "$size" ] && [ "$size" -le 10485760 ] || exit 3; base64 "$1" | tr -d "\\r\\n"',
                "_",
                filePath,
              ],
              { timeout: 5000 },
            );
            if (this.closed) return;
            if (res.code === 3) {
              firstError = firstError ?? `Imagen demasiado grande (${name}, máx. 10 MiB).`;
              continue;
            }
            if (res.code !== 0 || !res.stdout) {
              firstError = firstError ?? `No se pudo leer ${name}.`;
              continue;
            }
            if (res.stdout.length >= EXEC_STDOUT_GUARD_BYTES) {
              firstError =
                firstError ?? `La imagen excede el límite de lectura por fallback (${name}).`;
              continue;
            }
            const cleanB64 = res.stdout.replace(/\s+/g, "");
            bytes = estimateBase64Bytes(cleanB64);
            if (bytes === 0) {
              firstError = firstError ?? `El archivo está vacío (${name}).`;
              continue;
            }
            if (bytes > MAX_IMAGE_BYTES) {
              firstError = firstError ?? `Imagen demasiado grande (${name}, máx. 10 MiB).`;
              continue;
            }
            dataBase64 = cleanB64;
          } catch (execErr) {
            if (this.closed) return;
            firstError =
              firstError ?? `No se pudo leer ${name}: ${execErr?.message ?? String(execErr)}`;
            continue;
          }
        } else {
          firstError = firstError ?? `No se pudo leer ${name}: ${errMsg}`;
          continue;
        }
      }

      if (this.pendingImages.length >= MAX_PENDING_IMAGES) {
        firstError = firstError ?? `Máximo ${MAX_PENDING_IMAGES} imágenes por mensaje.`;
        break;
      }

      this.pendingImages.push({
        id: `img-${this.nextLocalId++}`,
        name,
        mime_type: mime,
        data_base64: dataBase64,
        bytes,
      });
    }

    this.attachError = firstError;
    cx.notify();
  }

  pasteImageFromClipboard(cx) {
    if (checking() || this.closed) return;
    if (this.pendingImages.length >= MAX_PENDING_IMAGES) {
      this.attachError = `Máximo ${MAX_PENDING_IMAGES} imágenes por mensaje.`;
      cx.notify();
      return;
    }

    cx.spawn(async (tcx) => {
      let res;
      try {
        res = await exec("sh", ["-lc", CLIPBOARD_IMAGE_SCRIPT], { timeout: 5000 });
      } catch (err) {
        if (this.closed) return;
        this.attachError = `No se pudo leer el portapapeles: ${err?.message ?? String(err)}`;
        tcx.notify();
        return;
      }
      if (this.closed) return;

      if (res.code === 4) {
        this.attachError = "Falta wl-paste, xclip o pngpaste para pegar imágenes.";
        tcx.notify();
        return;
      }
      if (res.code === 3 || !res.stdout) {
        this.attachError = "El portapapeles no tiene una imagen compatible.";
        tcx.notify();
        return;
      }
      if (res.code !== 0) {
        this.attachError = "No se pudo leer la imagen del portapapeles.";
        tcx.notify();
        return;
      }
      if (res.stdout.length >= EXEC_STDOUT_GUARD_BYTES) {
        this.attachError = "La imagen del portapapeles supera el límite permitido.";
        tcx.notify();
        return;
      }

      const nlIdx = res.stdout.indexOf("\n");
      if (nlIdx <= 0) {
        this.attachError = "El portapapeles no tiene una imagen compatible.";
        tcx.notify();
        return;
      }

      const mime = res.stdout.slice(0, nlIdx).trim().toLowerCase();
      const dataBase64 = res.stdout.slice(nlIdx + 1).replace(/\s+/g, "");
      if (!SUPPORTED_IMAGE_MIMES.has(mime) || !dataBase64) {
        this.attachError = "El portapapeles no tiene una imagen compatible.";
        tcx.notify();
        return;
      }

      const bytes = estimateBase64Bytes(dataBase64);
      if (bytes === 0) {
        this.attachError = "El portapapeles no tiene una imagen compatible.";
        tcx.notify();
        return;
      }
      if (bytes > MAX_IMAGE_BYTES) {
        this.attachError = "La imagen del portapapeles supera el límite de 10 MiB.";
        tcx.notify();
        return;
      }
      if (this.pendingImages.length >= MAX_PENDING_IMAGES) {
        this.attachError = `Máximo ${MAX_PENDING_IMAGES} imágenes por mensaje.`;
        tcx.notify();
        return;
      }

      const ext = MIME_TO_EXT[mime] ?? "png";
      this.pendingImages.push({
        id: `img-${this.nextLocalId++}`,
        name: `clipboard-${this.nextClipboardImageSeq++}.${ext}`,
        mime_type: mime,
        data_base64: dataBase64,
        bytes,
      });
      this.attachError = null;
      tcx.notify();
    });
  }

  sendComposer(cx) {
    if (this.connState !== "connected") return;
    const raw = this.composerState?.value() ?? "";
    const text = raw.trim();
    const images = this.pendingImages.map(({ mime_type, data_base64 }) => ({
      mime_type,
      data_base64,
    }));
    if (!text && images.length === 0) return;

    if (!this.activeWorkerId && text === "/new" && images.length === 0) {
      this.composerState.set_value("");
      this.startNewCentralSession(cx);
      return;
    }

    if ((text === "/model" || text.startsWith("/model ")) && images.length === 0) {
      this.composerState.set_value("");
      const arg = text.slice(6).trim();
      const target =
        arg === "central"
          ? { kind: "central" }
          : arg === "default" || arg === "workers"
            ? { kind: "default_worker" }
            : this.activeWorkerId
              ? {
                  kind: "worker",
                  workerId: this.activeWorkerId,
                  label: this.workers.get(this.activeWorkerId)?.label || this.activeWorkerId,
                }
              : { kind: "central" };
      this.openModelPicker(target, cx);
      return;
    }

    this.composerState.set_value("");
    this.pendingImages = [];
    this.attachError = null;
    this.lastError = null;
    this.pinned = true;

    if (!this.activeWorkerId) {
      this.chatMessages.push({
        id: `local-${this.nextLocalId++}`,
        session_id: this.chatSessionId ?? "",
        role: "user",
        content: images.length > 0 ? { text, image_count: images.length } : { text },
        created_at: Math.floor(Date.now() / 1000),
        _optimistic: true,
      });
      this.sendFrame(
        { type: "chat.send", text, images, delivery_mode: "default" },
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
        image_count: images.length,
        created_at: Math.floor(Date.now() / 1000),
        _optimistic: true,
      });
      this.sendFrame(
        { type: "worker.send", worker_id: workerId, text, images, delivery_mode: "default" },
        cx,
      );
    }
    cx.notify();
  }

  startNewCentralSession(cx) {
    if (this.connState !== "connected" || this.activeWorkerId) return;
    this.chatStreaming = false;
    this.chatStreamText = "";
    this.chatThinkingText = "";
    this.chatLiveTools = [];
    this.centralContextUsage = null;
    this.pinned = true;
    this.lastError = null;
    this.sendFrame({ type: "chat.new_session" }, cx);
    cx.notify();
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

  resumeWorker(workerId, cx) {
    if (this.connState !== "connected") return;
    this.sendFrame({ type: "worker.resume", worker_id: workerId }, cx);
  }

  dismissWorker(workerId, cx) {
    if (this.connState !== "connected") return;
    this.sendFrame({ type: "worker.dismiss", worker_id: workerId }, cx);
  }

  respondCentralInput(requestId, response, cx) {
    if (this.connState !== "connected") return;
    this.sendFrame(
      {
        type: "chat.respond_input",
        request_id: requestId,
        response,
      },
      cx,
    );
    this.centralPendingInputs.delete(requestId);
    this.releaseInputState(requestId);
    this.publishSharedStatus();
    cx.notify();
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
    this.notifiedInputIds.delete(requestId);
    this.releaseInputState(requestId);
    this.publishSharedStatus();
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
    this.pinned = false;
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

  workerCounts() {
    let working = 0;
    let done = 0;
    let failed = 0;
    const needsSet = new Set();

    for (const inp of this.pendingInputs.values()) {
      if (inp.status === "open" && inp.worker_id) {
        needsSet.add(inp.worker_id);
      }
    }
    for (const w of this.workers.values()) {
      if (w.status === "waiting_input" || needsSet.has(w.id)) {
        needsSet.add(w.id);
      } else if (w.status === "running" || w.status === "starting") {
        working += 1;
      } else if (w.status === "completed" || w.status === "idle") {
        done += 1;
      } else if (w.status === "failed") {
        failed += 1;
      }
    }

    return {
      total: this.workers.size,
      working,
      needsInput: needsSet.size + this.centralPendingInputs.size,
      done,
      failed,
    };
  }

  renderButton(id, label, onClick, variant = "ghost", disabled = false) {
    const isPrimary = variant === "primary";
    const isDanger = variant === "danger";

    let el = div()
      .id(id)
      .h(30)
      .px(12)
      .rounded(2)
      .flex()
      .items_center()
      .justify_center()
      .font_family(FONTS.sans)
      .text_size(12.5)
      .font_medium()
      .whitespace_nowrap();

    if (disabled) {
      return el
        .bg(NOIR.surface)
        .border(1)
        .border_color(NOIR.border)
        .text_color(NOIR.subtle)
        .child(label);
    }

    if (isPrimary) {
      return el
        .bg(NOIR.rose)
        .text_color(NOIR.base)
        .cursor_pointer()
        .hover((s) => s.bg(NOIR.primaryHover))
        .on_click(onClick)
        .child(label);
    }

    if (isDanger) {
      return el
        .border(1)
        .border_color(NOIR.love)
        .text_color(NOIR.love)
        .cursor_pointer()
        .hover((s) => s.bg(NOIR.love).text_color(NOIR.base))
        .on_click(onClick)
        .child(label);
    }

    return el
      .border(1)
      .border_color(NOIR.border)
      .text_color(NOIR.subtle)
      .cursor_pointer()
      .hover((s) => s.bg(NOIR.overlay).text_color(NOIR.text))
      .on_click(onClick)
      .child(label);
  }

  renderUserTurn({ id, text, imageCount = 0, timestamp }) {
    const bodyText = (text ?? "").trim();
    const imageTag = imageCount > 0 ? formatImageCountTag(imageCount) : "";

    return h_flex()
      .id(`turn-user-${id}`)
      .w_full()
      .max_w(STREAM_MAX_WIDTH)
      .items_start()
      .gap(10)
      .bg(NOIR.surface)
      .border_l(2)
      .border_color(NOIR.rose)
      .rounded_r(2)
      .pl(12)
      .pr(14)
      .py(10)
      .child(
        div()
          .flex_none()
          .font_family(FONTS.mono)
          .text_size(15)
          .font_semibold()
          .text_color(NOIR.rose)
          .child("›"),
      )
      .child(
        v_flex()
          .flex_1()
          .min_w(0)
          .gap(6)
          .when(Boolean(bodyText), (el) =>
            el.child(
              div()
                .w_full()
                .font_family(FONTS.mono)
                .text_size(13.5)
                .text_color(NOIR.text)
                .child(bodyText),
            ),
          )
          .when(Boolean(imageTag), (el) =>
            el.child(
              h_flex()
                .items_center()
                .child(
                  div()
                    .px(6)
                    .py(1)
                    .rounded(2)
                    .bg(NOIR.overlay)
                    .border(1)
                    .border_color(NOIR.border)
                    .font_family(FONTS.mono)
                    .text_size(11.5)
                    .text_color(NOIR.foam)
                    .whitespace_nowrap()
                    .child(imageTag),
                ),
            ),
          ),
      )
      .when(Boolean(timestamp), (el) =>
        el.child(
          div()
            .flex_none()
            .font_family(FONTS.mono)
            .text_size(11)
            .text_color(NOIR.subtle)
            .child(timestamp),
        ),
      );
  }

  renderToolTraceBlock(tools, keyPrefix) {
    if (!Array.isArray(tools) || tools.length === 0) return null;
    const groupKey = `tg-${keyPrefix}`;
    const open = this.expandedToolGroups.has(groupKey);
    const shortName = (t) =>
      String(t?.tool_name ?? "tool").replace(/^mcp__vesapa_orchestrator__/, "");
    const counts = new Map();
    for (const t of tools) counts.set(shortName(t), (counts.get(shortName(t)) ?? 0) + 1);
    const allBash = counts.size === 1 && counts.has("bash");
    const n = tools.length;
    const head = allBash
      ? `${n} ${n === 1 ? "comando" : "comandos"}`
      : `${n} ${n === 1 ? "tool" : "tools"}`;
    const breakdown = [...counts.entries()]
      .sort((a, b) => b[1] - a[1])
      .slice(0, 3)
      .map(([name, c]) => (n === 1 || counts.size === 1 ? name : `${c} ${name}`))
      .join(", ");
    const running = tools.find((t) => t.status === "running");
    const errCount = tools.filter((t) => t.is_error).length;
    const totalMs = tools.reduce((acc, t) => acc + (Number(t.duration_ms) || 0), 0);
    const dur = totalMs > 0 ? formatDuration(totalMs) : "";
    let label;
    let rightText = "";
    let rightColor = NOIR.green;
    if (running) {
      label = `${head} · corriendo ${shortName(running)}…`;
    } else {
      label = allBash ? head : `${head} · ${breakdown}`;
      if (errCount > 0) {
        rightText = `${errCount} ${errCount === 1 ? "error" : "errores"}${dur ? ` · ${dur}` : ""}`;
        rightColor = NOIR.love;
      } else {
        rightText = dur ? `ok · ${dur}` : "ok";
      }
    }
    return v_flex()
      .id(`toolgroup-${keyPrefix}`)
      .w_full()
      .gap(4)
      .child(
        h_flex()
          .id(`toolgroup-${keyPrefix}-row`)
          .w_full()
          .items_center()
          .gap(8)
          .border_l(1)
          .border_color(NOIR.border)
          .pl(10)
          .py(3)
          .font_family(FONTS.mono)
          .text_size(12)
          .cursor_pointer()
          .hover((s) => s.bg(NOIR.overlay))
          .on_click((_e, cx) => {
            if (this.expandedToolGroups.has(groupKey)) this.expandedToolGroups.delete(groupKey);
            else this.expandedToolGroups.add(groupKey);
            cx.notify();
          })
          .child(div().flex_none().text_color(NOIR.subtle).child(open ? "▾" : "▸"))
          .child(
            div()
              .flex_1()
              .min_w(0)
              .truncate()
              .text_color(running ? NOIR.blue : NOIR.subtle)
              .child(label),
          )
          .when(Boolean(rightText), (row) =>
            row.child(
              div().flex_none().whitespace_nowrap().text_color(rightColor).child(rightText),
            ),
          ),
      )
      .when(open, (el) =>
        el.child(div().w_full().pl(14).child(this.renderToolTraceLines(tools, keyPrefix))),
      );
  }

  renderToolTraceLines(tools, keyPrefix) {

    return v_flex()
      .id(`tools-${keyPrefix}`)
      .w_full()
      .border_l(1)
      .border_color(NOIR.border)
      .pl(12)
      .py(2)
      .gap(4)
      .children(
        tools.map((tool, idx) => {
          const key = `${keyPrefix}-${tool.call_id ?? idx}`;
          const expanded = this.expandedTools.has(key);
          const isRunning = tool.status === "running";
          const compactArgs = formatCompactJson(tool.args, 100);
          const dur = formatDuration(tool.duration_ms);
          const outcomeText = isRunning
            ? "running…"
            : tool.is_error
              ? dur
                ? `error · ${dur}`
                : "error"
              : dur
                ? `ok · ${dur}`
                : "ok";
          const outcomeColor = isRunning
            ? NOIR.blue
            : tool.is_error
              ? NOIR.love
              : NOIR.green;
          const hasDetails =
            (tool.args !== undefined && tool.args !== null) || Boolean(tool.output);

          return v_flex()
            .id(key)
            .w_full()
            .gap(4)
            .child(
              h_flex()
                .id(`${key}-row`)
                .w_full()
                .items_center()
                .gap(8)
                .px(4)
                .py(1)
                .rounded(2)
                .font_family(FONTS.mono)
                .text_size(12)
                .when(hasDetails, (row) =>
                  row
                    .cursor_pointer()
                    .hover((s) => s.bg(NOIR.overlay))
                    .on_click((_e, cx) => {
                      if (this.expandedTools.has(key)) this.expandedTools.delete(key);
                      else this.expandedTools.add(key);
                      cx.notify();
                    }),
                )
                .child(
                  div()
                    .flex_none()
                    .text_color(NOIR.subtle)
                    .child(expanded ? "▾" : "▸"),
                )
                .child(
                  div()
                    .flex_none()
                    .text_color(NOIR.iris)
                    .whitespace_nowrap()
                    .child(tool.tool_name ?? "tool"),
                )
                .when(Boolean(compactArgs), (row) =>
                  row.child(
                    div()
                      .flex_1()
                      .min_w(0)
                      .truncate()
                      .text_color(NOIR.subtle)
                      .child(compactArgs),
                  ),
                )
                .when(!compactArgs, (row) => row.child(div().flex_1()))
                .child(
                  h_flex()
                    .flex_none()
                    .items_center()
                    .gap(5)
                    .when(isRunning, (right) =>
                      right.child(
                        div()
                          .text_size(11.5)
                          .text_color(NOIR.blue)
                          .frames(SPINNER_FRAMES, 90),
                      ),
                    )
                    .child(
                      div()
                        .text_color(outcomeColor)
                        .whitespace_nowrap()
                        .child(outcomeText),
                    ),
                ),
            )
            .when(expanded && hasDetails, (el) =>
              el.child(
                v_flex()
                  .w_full()
                  .bg(NOIR.crust)
                  .border(1)
                  .border_color(NOIR.border)
                  .rounded(4)
                  .px(10)
                  .py(8)
                  .gap(6)
                  .font_family(FONTS.mono)
                  .when(tool.args !== undefined && tool.args !== null, (inner) =>
                    inner.child(
                      div()
                        .w_full()
                        .text_size(11.5)
                        .text_color(NOIR.subtle)
                        .child(`args: ${extractText(tool.args)}`),
                    ),
                  )
                  .when(Boolean(tool.output), (inner) =>
                    inner.child(
                      div()
                        .w_full()
                        .text_size(12)
                        .text_color(tool.is_error ? NOIR.love : NOIR.text)
                        .child(String(tool.output)),
                    ),
                  ),
              ),
            );
        }),
      );
  }

  renderAssistantTurn({ id, text, tools, thinking }) {
    const bodyText = (text ?? "").trim();
    const hasTools = Array.isArray(tools) && tools.length > 0;

    return v_flex()
      .id(`turn-assistant-${id}`)
      .w_full()
      .max_w(STREAM_MAX_WIDTH)
      .pl(26)
      .gap(10)
      .when(Boolean(thinking), (el) =>
        el.child(this.renderThinkingTrace(`thinking-${id}`, thinking, false)),
      )
      .when(hasTools, (el) => el.child(this.renderToolTraceBlock(tools, `msgtool-${id}`)))
      .when(Boolean(bodyText), (el) =>
        el.child(
          div()
            .w_full()
            .font_family(FONTS.sans)
            .text_size(14.5)
            .text_color(NOIR.text)
            .child(
              TextView.markdown(`md-${id}`, bodyText)
                .raw_html(false)
                .selectable(true)
                .scrollable(false),
            ),
        ),
      );
  }

  renderNoticeLine(id, text, isError = false) {
    return div()
      .id(`notice-${id}`)
      .w_full()
      .max_w(STREAM_MAX_WIDTH)
      .pl(26)
      .child(
        div()
          .w_full()
          .border_l(isError ? 2 : 1)
          .border_color(isError ? NOIR.love : NOIR.border)
          .pl(12)
          .py(2)
          .font_family(FONTS.mono)
          .text_size(12)
          .text_color(isError ? NOIR.love : NOIR.muted)
          .child(text),
      );
  }

  renderThinkingTrace(id, thinkingText, isStreaming = false) {
    const open = this.expandedThinking.has(id);
    const body = String(thinkingText ?? "").trim();
    const lineCount = body ? body.split("\n").length : 0;
    const hint = lineCount > 0 ? ` · ${lineCount} ${lineCount === 1 ? "línea" : "líneas"}` : "";
    const title = open ? "Pensamiento" : isStreaming ? "Pensando…" : `Pensamiento${hint}`;
    return v_flex()
      .id(id)
      .w_full()
      .max_w(STREAM_MAX_WIDTH)
      .pl(26)
      .gap(4)
      .child(
        h_flex()
          .id(`${id}-toggle`)
          .items_center()
          .gap(8)
          .px(4)
          .py(2)
          .rounded(2)
          .font_family(FONTS.mono)
          .text_size(12)
          .text_color(NOIR.subtle)
          .cursor_pointer()
          .hover((s) => s.bg(NOIR.overlay))
          .on_click((_e, cx) => {
            if (this.expandedThinking.has(id)) this.expandedThinking.delete(id);
            else this.expandedThinking.add(id);
            cx.notify();
          })
          .child(div().flex_none().child(open ? "▾" : "▸"))
          .child(div().child(title)),
      )
      .when(open, (el) =>
        el.child(
          div()
            .w_full()
            .border_l(1)
            .border_color(NOIR.border)
            .pl(12)
            .py(2)
            .font_family(FONTS.mono)
            .text_size(12)
            .italic()
            .text_color(NOIR.subtle)
            .child(body),
        ),
      );
  }

  renderStreamingTurn(id, streamText) {
    const trimmed = (streamText ?? "").trim();
    return v_flex()
      .id(id)
      .w_full()
      .max_w(STREAM_MAX_WIDTH)
      .pl(26)
      .gap(8)
      .when(Boolean(trimmed), (el) =>
        el.child(
          div()
            .w_full()
            .font_family(FONTS.sans)
            .text_size(14.5)
            .text_color(NOIR.text)
            .child(
              TextView.markdown(`md-${id}`, streamText)
                .raw_html(false)
                .selectable(true)
                .scrollable(false),
            ),
        ),
      )
      .child(
        h_flex()
          .items_center()
          .gap(6)
          .font_family(FONTS.mono)
          .text_size(11.5)
          .child(div().text_color(NOIR.blue).frames(SPINNER_FRAMES, 90))
          .child(div().text_color(NOIR.muted).child("escribiendo…")),
      );
  }

  renderNeedsInputInline(record, { isCentral = false } = {}) {
    const worker = !isCentral && record.worker_id ? this.workers.get(record.worker_id) : null;
    const workerLabel = worker?.label ?? record.worker_id;
    const profileSuffix = worker?.profile_id ? ` (${worker.profile_id})` : "";
    const isCurrentWorker = !isCentral && this.activeWorkerId === record.worker_id;
    const showOpenDirect = !isCentral && !isCurrentWorker && Boolean(record.worker_id);
    const kind = record.kind ?? "input";
    const inputState = kind === "input" ? this.inputStates.get(record.id) : null;
    const isConnected = this.connState === "connected";
    const idPrefix = isCentral ? "cni" : "ni";
    const headerText = isCentral
      ? "◆ CONFIRMACIÓN · Central"
      : `◆ NEEDS INPUT · ${workerLabel}${profileSuffix}`;
    const defaultPrompt = isCentral
      ? "Central necesita una confirmación para continuar."
      : "El worker necesita una confirmación para continuar.";
    const sendResponse = (response, cx) => {
      if (isCentral) {
        this.respondCentralInput(record.id, response, cx);
      } else {
        this.respondInput(record.worker_id, record.id, response, cx);
      }
    };

    return div()
      .id(`${isCentral ? "central-" : ""}needs-input-${record.id}`)
      .w_full()
      .max_w(STREAM_MAX_WIDTH)
      .pl(isCurrentWorker ? 0 : 26)
      .child(
        div()
          .w_full()
          .bg(NOIR.surface)
          .border_t(1)
          .border_b(1)
          .border_color(NOIR.border)
          .child(
            v_flex()
              .w_full()
              .border_l(3)
              .border_color(NOIR.gold)
              .px(14)
              .py(10)
              .gap(8)
              .child(
                h_flex()
                  .w_full()
                  .items_center()
                  .gap(8)
                  .font_family(FONTS.mono)
                  .text_size(12)
                  .text_color(NOIR.gold)
                  .child(headerText),
              )
              .child(
                div()
                  .w_full()
                  .font_family(FONTS.sans)
                  .text_size(14)
                  .text_color(NOIR.text)
                  .child(record.prompt ?? defaultPrompt),
              )
              .when(kind === "confirm", (el) =>
                el.child(
                  h_flex()
                    .items_center()
                    .gap(8)
                    .flex_wrap()
                    .child(
                      this.renderButton(
                        `${idPrefix}-yes-${record.id}`,
                        "Aprobar",
                        (_e, cx) =>
                          sendResponse({ kind: "confirmed", confirmed: true }, cx),
                        "primary",
                        !isConnected,
                      ),
                    )
                    .when(showOpenDirect, (row) =>
                      row.child(
                        this.renderButton(
                          `${idPrefix}-open-${record.id}`,
                          "Abrir vista directa",
                          (_e, cx) => this.selectWorker(record.worker_id, cx),
                          "ghost",
                        ),
                      ),
                    )
                    .child(
                      this.renderButton(
                        `${idPrefix}-no-${record.id}`,
                        "Rechazar",
                        (_e, cx) =>
                          sendResponse({ kind: "confirmed", confirmed: false }, cx),
                        "danger",
                        !isConnected,
                      ),
                    ),
                ),
              )
              .when(kind === "select", (el) =>
                el.child(
                  h_flex()
                    .items_center()
                    .gap(8)
                    .flex_wrap()
                    .children(
                      (record.options ?? []).map((opt, idx) =>
                        this.renderButton(
                          `${idPrefix}-opt-${record.id}-${idx}`,
                          String(opt),
                          (_e, cx) =>
                            sendResponse({ kind: "selected", value: String(opt) }, cx),
                          idx === 0 ? "primary" : "ghost",
                          !isConnected,
                        ),
                      ),
                    )
                    .when(showOpenDirect, (row) =>
                      row.child(
                        this.renderButton(
                          `${idPrefix}-sel-open-${record.id}`,
                          "Abrir vista directa",
                          (_e, cx) => this.selectWorker(record.worker_id, cx),
                          "ghost",
                        ),
                      ),
                    )
                    .child(
                      this.renderButton(
                        `${idPrefix}-sel-cancel-${record.id}`,
                        "Cancelar",
                        (_e, cx) => sendResponse({ kind: "cancelled" }, cx),
                        "danger",
                        !isConnected,
                      ),
                    ),
                ),
              )
              .when(kind === "input", (el) =>
                el.child(
                  v_flex()
                    .w_full()
                    .gap(8)
                    .when(Boolean(inputState), (inner) =>
                      inner.child(
                        div()
                          .w_full()
                          .bg(NOIR.crust)
                          .border(1)
                          .border_color(NOIR.border)
                          .rounded(2)
                          .px(10)
                          .py(6)
                          .font_family(FONTS.mono)
                          .text_size(13)
                          .text_color(NOIR.text)
                          .child(Input.new(inputState)),
                      ),
                    )
                    .child(
                      h_flex()
                        .items_center()
                        .gap(8)
                        .flex_wrap()
                        .child(
                          this.renderButton(
                            `${idPrefix}-submit-${record.id}`,
                            "Enviar",
                            (_e, cx) => {
                              const val = inputState?.value()?.trim() ?? "";
                              if (!val) return;
                              sendResponse({ kind: "text", value: val }, cx);
                            },
                            "primary",
                            !isConnected,
                          ),
                        )
                        .when(showOpenDirect, (row) =>
                          row.child(
                            this.renderButton(
                              `${idPrefix}-in-open-${record.id}`,
                              "Abrir vista directa",
                              (_e, cx) => this.selectWorker(record.worker_id, cx),
                              "ghost",
                            ),
                          ),
                        )
                        .child(
                          this.renderButton(
                            `${idPrefix}-in-cancel-${record.id}`,
                            "Cancelar",
                            (_e, cx) => sendResponse({ kind: "cancelled" }, cx),
                            "danger",
                            !isConnected,
                          ),
                        ),
                    ),
                ),
              ),
          ),
      );
  }

  renderCentralFeed() {
    const nodes = [];

    // Subtle top hairline context line (01-terminal-stream.html .banner-meta)
    nodes.push(
      h_flex()
        .id("central-banner-meta")
        .w_full()
        .max_w(STREAM_MAX_WIDTH)
        .items_center()
        .justify_between()
        .gap(12)
        .pb(12)
        .border_b(1)
        .border_color(NOIR.border)
        .font_family(FONTS.mono)
        .text_size(12)
        .child(
          h_flex()
            .items_center()
            .gap(6)
            .min_w(0)
            .child(
              div()
                .text_color(NOIR.rose)
                .font_medium()
                .whitespace_nowrap()
                .child("Orquestador Central"),
            )
            .child(
              div()
                .text_color(NOIR.muted)
                .truncate()
                .child("· contexto neutral (multi-ubicación)"),
            ),
        )
        .child(
          div()
            .flex_none()
            .text_color(NOIR.muted)
            .whitespace_nowrap()
            .child("contexto acotado · workers aislados"),
        ),
    );

    if (this.chatHasMore) {
      nodes.push(
        h_flex()
          .id("load-older-row")
          .w_full()
          .max_w(STREAM_MAX_WIDTH)
          .justify_center()
          .child(
            this.renderButton(
              "load-older-btn",
              this.loadingOlderChat ? "Cargando…" : "Cargar mensajes anteriores",
              (_e, cx) => this.loadOlderChat(cx),
              "ghost",
              this.loadingOlderChat,
            ),
          ),
      );
    }

    const visibleChatMessages = this.chatMessages.filter((msg) => {
      const text = extractText(msg.content).trim();
      if (msg.role === "user") {
        return Boolean(text) || extractImageCount(msg.content) > 0;
      }
      if (msg.role === "system_notice") {
        return Boolean(text);
      }
      const hasTools = Array.isArray(msg.tools) && msg.tools.length > 0;
      return Boolean(text) || hasTools;
    });

    if (visibleChatMessages.length === 0 && !this.chatStreaming && !this.chatStreamText) {
      nodes.push(
        v_flex()
          .id("central-empty-state")
          .w_full()
          .max_w(STREAM_MAX_WIDTH)
          .py(12)
          .gap(10)
          .child(
            div()
              .font_family(FONTS.serif)
              .text_size(20)
              .font_semibold()
              .text_color(NOIR.text)
              .child("Orquestador Central"),
          )
          .child(
            div()
              .font_family(FONTS.sans)
              .text_size(14)
              .text_color(NOIR.subtle)
              .child(
                this.connState === "connected"
                  ? "Pedile una tarea, lanzá workers aislados en cualquier carpeta o consultá el estado de los agentes activos."
                  : `Esperando conexión con orchestrator-daemon en ${this.daemonUrl}.`,
              ),
          )
          .when(this.profiles.length > 0, (el) =>
            el.child(
              h_flex()
                .pt(2)
                .gap(6)
                .flex_wrap()
                .children(
                  this.profiles.map((prof) =>
                    div()
                      .px(7)
                      .py(2)
                      .rounded(2)
                      .border(1)
                      .border_color(NOIR.border)
                      .font_family(FONTS.mono)
                      .text_size(11)
                      .text_color(NOIR.iris)
                      .child(`${prof.id} · ${prof.name}`),
                  ),
                ),
            ),
          ),
      );
    }

    for (const msg of visibleChatMessages) {
      const text = extractText(msg.content);
      if (msg.role === "user") {
        nodes.push(
          this.renderUserTurn({
            id: `chat-${msg.id}`,
            text,
            imageCount: extractImageCount(msg.content),
            timestamp: formatTime(msg.created_at),
          }),
        );
      } else if (msg.role === "system_notice") {
        nodes.push(this.renderNoticeLine(`chat-${msg.id}`, text, false));
      } else {
        nodes.push(
          this.renderAssistantTurn({
            id: `chat-${msg.id}`,
            text,
            tools: msg.tools,
            thinking: msg.thinking,
          }),
        );
      }
    }

    if (this.chatThinkingText) {
      nodes.push(this.renderThinkingTrace("chat-thinking", this.chatThinkingText, this.chatStreaming));
    }

    if (this.chatLiveTools.length > 0) {
      nodes.push(
        div()
          .id("chat-live-tools-wrap")
          .w_full()
          .max_w(STREAM_MAX_WIDTH)
          .pl(26)
          .child(this.renderToolTraceBlock(this.chatLiveTools, "chat-live")),
      );
    }

    if (this.chatStreaming || this.chatStreamText) {
      nodes.push(this.renderStreamingTurn("chat-stream-live", this.chatStreamText));
    }

    for (const inp of this.centralPendingInputs.values()) {
      if (inp && inp.status === "open") {
        nodes.push(this.renderNeedsInputInline(inp, { isCentral: true }));
      }
    }

    for (const inp of this.visiblePendingInputsForCurrentView()) {
      nodes.push(this.renderNeedsInputInline(inp));
    }

    return nodes;
  }

  renderWorkerFeed(worker) {
    const st = this.getWorkerStream(worker.id);
    const historyItems = buildWorkerHistoryItems(st.history);
    const nodes = [];

    // Context hairline inside worker stream
    nodes.push(
      h_flex()
        .id(`worker-banner-meta-${worker.id}`)
        .w_full()
        .max_w(STREAM_MAX_WIDTH)
        .items_center()
        .justify_between()
        .gap(12)
        .pb(12)
        .border_b(1)
        .border_color(NOIR.border)
        .font_family(FONTS.mono)
        .text_size(12)
        .child(
          h_flex()
            .items_center()
            .gap(6)
            .min_w(0)
            .child(
              div()
                .text_color(NOIR.rose)
                .font_medium()
                .whitespace_nowrap()
                .child(worker.label || worker.id),
            )
            .child(
              div()
                .text_color(NOIR.muted)
                .truncate()
                .child(
                  `· perfil ${worker.profile_id || "worker"}${worker.cwd ? ` · ${worker.cwd}` : ""}`,
                ),
            ),
        )
        .child(
          div()
            .flex_none()
            .text_color(NOIR.muted)
            .whitespace_nowrap()
            .child("worker aislado · escribile directo abajo"),
        ),
    );

    if (
      historyItems.length === 0 &&
      st.liveItems.length === 0 &&
      !st.streaming &&
      !st.streamText &&
      st.liveTools.length === 0
    ) {
      nodes.push(
        div()
          .id(`worker-empty-${worker.id}`)
          .w_full()
          .max_w(STREAM_MAX_WIDTH)
          .py(10)
          .font_family(FONTS.mono)
          .text_size(12.5)
          .text_color(NOIR.muted)
          .child(
            worker.latest_summary ||
              "Suscripto al stream en vivo del worker. Esperando eventos…",
          ),
      );
    }

    for (const item of historyItems) {
      if (item.kind === "tool_group") {
        nodes.push(
          div()
            .id(`whist-tg-${worker.id}-${item.id}`)
            .w_full()
            .max_w(STREAM_MAX_WIDTH)
            .pl(26)
            .child(this.renderToolTraceBlock(item.tools, `whist-${worker.id}-${item.id}`)),
        );
      } else if (item.kind === "message") {
        if (item.role === "user") {
          const imageCount = item.image_count ?? 0;
          if (!(item.text ?? "").trim() && imageCount === 0) continue;
          nodes.push(
            this.renderUserTurn({
              id: `whist-${worker.id}-${item.id}`,
              text: item.text,
              imageCount,
              timestamp: formatTime(item.created_at),
            }),
          );
        } else if (item.role === "system_notice") {
          if (!(item.text ?? "").trim()) continue;
          nodes.push(this.renderNoticeLine(`whist-${worker.id}-${item.id}`, item.text, false));
        } else {
          const hasTools = Array.isArray(item.tools) && item.tools.length > 0;
          if (!(item.text ?? "").trim() && !hasTools) continue;
          nodes.push(
            this.renderAssistantTurn({
              id: `whist-${worker.id}-${item.id}`,
              text: item.text,
              tools: item.tools,
              thinking: item.thinking,
            }),
          );
        }
      } else if (item.kind === "error") {
        nodes.push(this.renderNoticeLine(`whist-${worker.id}-${item.id}`, item.text, true));
      } else if (item.kind === "system_notice") {
        nodes.push(this.renderNoticeLine(`whist-${worker.id}-${item.id}`, item.text, false));
      } else {
        nodes.push(this.renderNoticeLine(`whist-${worker.id}-${item.id}`, item.text, false));
      }
    }

    for (const item of st.liveItems) {
      if (item.kind === "error") {
        nodes.push(this.renderNoticeLine(`${worker.id}-${item.id}`, item.text, true));
      } else if (
        item.kind === "notice" ||
        item.kind === "system_notice" ||
        item.kind === "state"
      ) {
        nodes.push(this.renderNoticeLine(`${worker.id}-${item.id}`, item.text, false));
      } else if (item.role === "user") {
        const imageCount = item.image_count ?? 0;
        if (!(item.text ?? "").trim() && imageCount === 0) continue;
        nodes.push(
          this.renderUserTurn({
            id: `${worker.id}-${item.id}`,
            text: item.text,
            imageCount,
            timestamp: formatTime(item.created_at),
          }),
        );
      } else if (item.role === "system_notice") {
        if (!(item.text ?? "").trim()) continue;
        nodes.push(this.renderNoticeLine(`${worker.id}-${item.id}`, item.text, false));
      } else {
        const hasTools = Array.isArray(item.tools) && item.tools.length > 0;
        if (!(item.text ?? "").trim() && !hasTools) continue;
        nodes.push(
          this.renderAssistantTurn({
            id: `${worker.id}-${item.id}`,
            text: item.text,
            tools: item.tools,
            thinking: item.thinking,
          }),
        );
      }
    }

    if (st.thinkingText) {
      nodes.push(this.renderThinkingTrace(`worker-thinking-${worker.id}`, st.thinkingText, st.streaming));
    }

    if (st.liveTools.length > 0) {
      nodes.push(
        div()
          .id(`worker-live-tools-wrap-${worker.id}`)
          .w_full()
          .max_w(STREAM_MAX_WIDTH)
          .pl(26)
          .child(this.renderToolTraceBlock(st.liveTools, `wlive-${worker.id}`)),
      );
    }

    if (st.streaming || st.streamText) {
      nodes.push(this.renderStreamingTurn(`worker-stream-live-${worker.id}`, st.streamText));
    }

    for (const inp of this.visiblePendingInputsForCurrentView()) {
      nodes.push(this.renderNeedsInputInline(inp));
    }

    return nodes;
  }

  renderOverlayHeader(activeWorker, overlayId) {
    return h_flex()
      .id("overlay-header")
      .w_full()
      .h(42)
      .flex_none()
      .px(20)
      .items_center()
      .justify_between()
      .bg(NOIR.base)
      .border_b(1)
      .border_color(NOIR.border)
      .child(
        h_flex()
          .items_center()
          .gap(10)
          .min_w(0)
          .child(
            div()
              .font_family(FONTS.serif)
              .text_size(17)
              .font_semibold()
              .text_color(NOIR.text)
              .truncate()
              .child(activeWorker ? activeWorker.label || activeWorker.id : "Central"),
          )
          .child(
            div()
              .px(6)
              .py(1)
              .rounded(2)
              .border(1)
              .border_color(NOIR.border)
              .font_family(FONTS.mono)
              .text_size(11)
              .text_color(NOIR.muted)
              .child(activeWorker ? activeWorker.profile_id || "worker" : "sin workspace fijo"),
          ),
      )
      .child(
        div()
          .id("close-overlay-btn")
          .px(8)
          .py(3)
          .rounded(2)
          .font_family(FONTS.mono)
          .text_size(12)
          .text_color(NOIR.subtle)
          .cursor_pointer()
          .hover((s) => s.bg(NOIR.overlay).text_color(NOIR.text))
          .on_click(() => closeOverlay(overlayId))
          .child("✕"),
      );
  }

  openModelPicker(target, cx) {
    if (this.connState !== "connected") return;
    this.modelPickerTarget = target || { kind: "central" };
    this.modelPickerThinking = this.getTargetThinking(this.modelPickerTarget);
    this.modelPickerOpen = true;
    this.workerDrawerOpen = false;
    this.modelFilterState?.set_value("");
    this.modelFilterState?.focus();
    if (this.models.length === 0) {
      this.modelsLoading = true;
    }
    this.sendFrame({ type: "model.list" }, cx);
    cx.notify();
  }

  closeModelPicker(cx) {
    this.modelPickerOpen = false;
    cx.notify();
  }

  getTargetCurrentModel(target) {
    if (!target || target.kind === "central") {
      return this.centralContextUsage?.model || this.centralModel || null;
    }
    if (target.kind === "default_worker") {
      return this.defaultWorkerModel || null;
    }
    const w = this.workers.get(target.workerId);
    const u = this.workerContextUsage.get(target.workerId);
    return u?.model || w?.model || null;
  }

  getTargetThinking(target) {
    if (!target || target.kind === "central") {
      return this.centralContextUsage?.thinking_level || this.centralThinking || null;
    }
    if (target.kind === "default_worker") {
      return this.defaultWorkerThinking || null;
    }
    const w = this.workers.get(target.workerId);
    const u = this.workerContextUsage.get(target.workerId);
    return u?.thinking_level || w?.thinking || null;
  }

  applyModelSelection(modelInfo, cx) {
    if (this.connState !== "connected" || !modelInfo?.id) return;
    let thinking = undefined;
    if (modelInfo.supports_thinking && this.modelPickerThinking) {
      const allowed = Array.isArray(modelInfo.thinking_levels) ? modelInfo.thinking_levels : [];
      if (allowed.length === 0 || allowed.includes(this.modelPickerThinking)) {
        thinking = this.modelPickerThinking;
      }
    }
    const target = this.modelPickerTarget || { kind: "central" };
    if (target.kind === "central") {
      this.sendFrame({ type: "chat.set_model", model: modelInfo.id, thinking }, cx);
    } else if (target.kind === "worker" && target.workerId) {
      this.sendFrame(
        { type: "worker.set_model", worker_id: target.workerId, model: modelInfo.id, thinking },
        cx,
      );
    } else if (target.kind === "default_worker") {
      this.sendFrame(
        { type: "defaults.set_worker_model", model: modelInfo.id, thinking },
        cx,
      );
    }
    this.modelPickerOpen = false;
    cx.notify();
  }

  renderModelPicker(activeWorker) {
    const target = this.modelPickerTarget || { kind: "central" };
    const currentModel = this.getTargetCurrentModel(target);
    const rawQuery = (this.modelFilterState?.value() ?? "").trim().toLowerCase();
    const terms = rawQuery ? rawQuery.split(/\s+/) : [];
    const filtered = this.models.filter((m) => {
      if (terms.length === 0) return true;
      const hay = `${m.id || ""} ${m.provider || ""} ${m.model_id || ""} ${m.display_name || ""}`.toLowerCase();
      return terms.every((t) => hay.includes(t));
    });

    const targetLabel =
      target.kind === "central"
        ? "Central"
        : target.kind === "default_worker"
          ? "Default nuevos workers"
          : `Worker · ${target.label || target.workerId}`;

    const switchTarget = (nextTarget, cx) => {
      this.modelPickerTarget = nextTarget;
      this.modelPickerThinking = this.getTargetThinking(nextTarget);
      cx.notify();
    };

    return v_flex()
      .id("model-picker-drawer")
      .w_full()
      .flex_none()
      .bg(NOIR.surface)
      .border_t(1)
      .border_color(NOIR.iris)
      .px(24)
      .py(12)
      .items_center()
      .child(
        v_flex()
          .w_full()
          .max_w(STREAM_MAX_WIDTH)
          .gap(10)
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .gap(8)
              .child(
                h_flex()
                  .items_center()
                  .gap(8)
                  .child(
                    div()
                      .font_family(FONTS.mono)
                      .text_size(12)
                      .font_semibold()
                      .text_color(NOIR.rose)
                      .child(`Modelo · ${targetLabel}`),
                  )
                  .child(
                    this.renderButton(
                      "model-target-central",
                      "Central",
                      (_e, cx) => switchTarget({ kind: "central" }, cx),
                      target.kind === "central" ? "primary" : "ghost",
                    ),
                  )
                  .when(Boolean(activeWorker), (row) =>
                    row.child(
                      this.renderButton(
                        "model-target-active-worker",
                        activeWorker.label || "Worker",
                        (_e, cx) =>
                          switchTarget(
                            {
                              kind: "worker",
                              workerId: activeWorker.id,
                              label: activeWorker.label || activeWorker.id,
                            },
                            cx,
                          ),
                        target.kind === "worker" && target.workerId === activeWorker.id
                          ? "primary"
                          : "ghost",
                      ),
                    ),
                  )
                  .child(
                    this.renderButton(
                      "model-target-default-worker",
                      "Default workers",
                      (_e, cx) => switchTarget({ kind: "default_worker" }, cx),
                      target.kind === "default_worker" ? "primary" : "ghost",
                    ),
                  ),
              )
              .child(
                h_flex()
                  .items_center()
                  .gap(6)
                  .when(
                    target.kind === "default_worker" && Boolean(this.defaultWorkerModel),
                    (row) =>
                      row.child(
                        this.renderButton(
                          "model-picker-clear-default",
                          "Limpiar default",
                          (_e, cx) => {
                            this.sendFrame(
                              {
                                type: "defaults.set_worker_model",
                                model: null,
                                thinking: null,
                              },
                              cx,
                            );
                            this.closeModelPicker(cx);
                          },
                          "ghost",
                        ),
                      ),
                  )
                  .child(
                    this.renderButton(
                      "model-picker-close",
                      "Cerrar",
                      (_e, cx) => this.closeModelPicker(cx),
                      "ghost",
                    ),
                  ),
              ),
          )
          .child(
            h_flex()
              .w_full()
              .items_center()
              .gap(8)
              .child(
                div()
                  .flex_1()
                  .min_w(0)
                  .bg(NOIR.crust)
                  .border(1)
                  .border_color(NOIR.border)
                  .rounded(2)
                  .px(8)
                  .py(4)
                  .font_family(FONTS.mono)
                  .text_size(12)
                  .child(Input.new(this.modelFilterState)),
              )
              .child(
                h_flex()
                  .flex_none()
                  .items_center()
                  .gap(4)
                  .child(
                    div()
                      .font_family(FONTS.mono)
                      .text_size(11)
                      .text_color(NOIR.subtle)
                      .child("thinking:"),
                  )
                  .children(
                    DEFAULT_THINKING_LEVELS.map((lvl) => {
                      const active = this.modelPickerThinking === lvl;
                      return div()
                        .id(`model-think-${lvl}`)
                        .px(6)
                        .py(2)
                        .rounded(2)
                        .border(1)
                        .border_color(active ? NOIR.gold : NOIR.border)
                        .bg(active ? NOIR.selection : NOIR.crust)
                        .font_family(FONTS.mono)
                        .text_size(11)
                        .text_color(active ? NOIR.gold : NOIR.subtle)
                        .cursor_pointer()
                        .on_click((_e, cx) => {
                          this.modelPickerThinking = active ? null : lvl;
                          cx.notify();
                        })
                        .child(lvl);
                    }),
                  ),
              ),
          )
          .child(
            v_flex()
              .id("model-picker-list")
              .w_full()
              .max_h(260)
              .overflow_y_scrollbar()
              .bg(NOIR.crust)
              .border(1)
              .border_color(NOIR.border)
              .rounded(2)
              .when(filtered.length === 0, (col) =>
                col.child(
                  div()
                    .px(10)
                    .py(10)
                    .font_family(FONTS.mono)
                    .text_size(12)
                    .text_color(NOIR.subtle)
                    .child(
                      this.modelsLoading
                        ? "Cargando modelos disponibles del runtime..."
                        : "Sin modelos coincidentes.",
                    ),
                ),
              )
              .children(
                filtered.map((m, idx) => {
                  const isActive = currentModel === m.id || currentModel === m.model_id;
                  const ctx = m.context_window ? formatTokensCompact(m.context_window) : "";
                  return h_flex()
                    .id(`model-row-${idx}-${m.id}`)
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(10)
                    .px(10)
                    .py(6)
                    .cursor_pointer()
                    .when(idx > 0, (row) => row.border_t(1).border_color(NOIR.border))
                    .when(isActive, (row) => row.bg(NOIR.selection))
                    .when(!isActive, (row) => row.hover((s) => s.bg(NOIR.overlay)))
                    .on_click((_e, cx) => this.applyModelSelection(m, cx))
                    .child(
                      h_flex()
                        .flex_1()
                        .min_w(0)
                        .items_center()
                        .gap(8)
                        .child(
                          div()
                            .w(12)
                            .flex_none()
                            .font_family(FONTS.mono)
                            .text_size(11)
                            .text_color(isActive ? NOIR.green : NOIR.muted)
                            .child(isActive ? "●" : " "),
                        )
                        .child(
                          div()
                            .w(120)
                            .flex_none()
                            .truncate()
                            .font_family(FONTS.mono)
                            .text_size(11)
                            .text_color(NOIR.iris)
                            .child(m.provider || ""),
                        )
                        .child(
                          div()
                            .flex_1()
                            .min_w(0)
                            .truncate()
                            .font_family(FONTS.mono)
                            .text_size(12)
                            .text_color(NOIR.text)
                            .child(m.model_id || m.id),
                        ),
                    )
                    .child(
                      div()
                        .flex_none()
                        .font_family(FONTS.mono)
                        .text_size(11)
                        .text_color(NOIR.subtle)
                        .child(`${ctx}${m.supports_thinking ? " · think" : ""}`),
                    );
                }),
              ),
          ),
      );
  }

  renderDirectWorkerBanner(activeWorker, isStreaming) {
    const meta = statusMeta(activeWorker.status);
    const connected = this.connState === "connected";
    const isTerminal = isTerminalStatus(activeWorker.status);
    const workerUsage = this.workerContextUsage.get(activeWorker.id) ?? null;
    const contextLabel = formatContextLabel(workerUsage);
    const modelShort = formatModelWithThinking(
      workerUsage?.model || activeWorker.model,
      workerUsage?.thinking_level || activeWorker.thinking,
    );

    return h_flex()
      .id("direct-worker-banner")
      .w_full()
      .flex_none()
      .px(20)
      .py(8)
      .items_center()
      .justify_between()
      .gap(12)
      .bg(NOIR.surface)
      .border_b(1)
      .border_color(NOIR.border)
      .font_family(FONTS.mono)
      .text_size(12)
      .child(
        h_flex()
          .flex_1()
          .min_w(0)
          .items_center()
          .gap(10)
          .child(
            this.renderButton(
              "back-to-central-btn",
              "← Volver a Central",
              (_e, cx) => this.selectCentralChat(cx),
              "ghost",
            ),
          )
          .child(
            div()
              .flex_none()
              .text_color(meta.color)
              .child(meta.glyph),
          )
          .child(
            div()
              .text_color(NOIR.text)
              .font_medium()
              .whitespace_nowrap()
              .child(activeWorker.label || activeWorker.id),
          )
          .child(
            div()
              .px(6)
              .py(1)
              .rounded(2)
              .border(1)
              .border_color(NOIR.border)
              .text_size(11)
              .text_color(NOIR.iris)
              .whitespace_nowrap()
              .child(activeWorker.profile_id || "worker"),
          )
          .child(
            div()
              .id(`worker-banner-model-${activeWorker.id}`)
              .flex_none()
              .px(6)
              .py(1)
              .rounded(2)
              .border(1)
              .border_color(NOIR.border)
              .font_family(FONTS.mono)
              .text_size(11)
              .text_color(modelShort ? NOIR.subtle : NOIR.muted)
              .whitespace_nowrap()
              .cursor_pointer()
              .hover((s) => s.bg(NOIR.overlay).text_color(NOIR.text))
              .on_click((_e, cx) =>
                this.openModelPicker(
                  {
                    kind: "worker",
                    workerId: activeWorker.id,
                    label: activeWorker.label || activeWorker.id,
                  },
                  cx,
                ),
              )
              .child(modelShort ? `${modelShort} ▾` : "elegir modelo ▾"),
          )
          .when(Boolean(contextLabel), (el) =>
            el.child(
              div()
                .id(`worker-banner-context-${activeWorker.id}`)
                .flex_none()
                .px(6)
                .py(1)
                .rounded(2)
                .border(1)
                .border_color(NOIR.border)
                .font_family(FONTS.mono)
                .text_size(11)
                .text_color(contextLabel.color)
                .whitespace_nowrap()
                .child(contextLabel.text),
            ),
          )
          .when(activeWorker.status === "idle", (el) =>
            el.child(
              div()
                .flex_none()
                .font_family(FONTS.mono)
                .text_size(11.5)
                .text_color(NOIR.foam)
                .whitespace_nowrap()
                .child("listo · esperando instrucciones"),
            ),
          )
          .when(Boolean(activeWorker.cwd), (el) =>
            el.child(
              div()
                .flex_1()
                .min_w(0)
                .truncate()
                .text_size(11.5)
                .text_color(NOIR.subtle)
                .child(activeWorker.cwd),
            ),
          ),
      )
      .child(
        h_flex()
          .flex_none()
          .items_center()
          .gap(8)
          .when(isStreaming && !isTerminal && connected, (el) =>
            el.child(
              this.renderButton(
                "worker-abort-btn",
                "Abort",
                (_e, cx) => this.abortActive(cx),
                "danger",
              ),
            ),
          )
          .when(!isTerminal && connected, (el) =>
            el.child(
              this.renderButton(
                "worker-stop-btn",
                "Stop",
                (_e, cx) => this.stopWorker(activeWorker.id, cx),
                "danger",
              ),
            ),
          )
          .when(isTerminal && connected, (el) =>
            el
              .child(
                this.renderButton(
                  "worker-resume-btn",
                  "Retomar",
                  (_e, cx) => this.resumeWorker(activeWorker.id, cx),
                  "primary",
                ),
              )
              .child(
                this.renderButton(
                  "worker-dismiss-btn",
                  "Descartar",
                  (_e, cx) => this.dismissWorker(activeWorker.id, cx),
                  "danger",
                ),
              ),
          ),
      );
  }

  renderWorkerDrawer() {
    const sorted = this.sortedWorkers();

    return v_flex()
      .id("worker-drawer")
      .w_full()
      .flex_none()
      .bg(NOIR.surface)
      .border_t(1)
      .border_color(NOIR.border)
      .px(28)
      .py(8)
      .items_center()
      .child(
        v_flex()
          .w_full()
          .max_w(STREAM_MAX_WIDTH)
          .when(sorted.length === 0, (el) =>
            el.child(
              div()
                .py(6)
                .font_family(FONTS.mono)
                .text_size(12)
                .text_color(NOIR.subtle)
                .child("0 workers activos — pedile al Orquestador Central que lance uno."),
            ),
          )
          .children(
            sorted.map(({ worker, pendingCount }, idx) => {
              const meta = statusMeta(worker.status);
              const isSelected = this.activeWorkerId === worker.id;
              const isLast = idx === sorted.length - 1;
              const summary = (worker.latest_summary ?? "").trim() || "Sin novedades aún";
              const stateColor = pendingCount > 0 ? NOIR.gold : meta.color;
              const stateText = pendingCount > 0 ? "needs you" : meta.label;
              const glyph = pendingCount > 0 ? "◆" : meta.glyph;
              const workerUsage = this.workerContextUsage.get(worker.id) ?? null;
              const contextLabel = formatContextLabel(workerUsage);
              const modelShort = formatModelWithThinking(
                workerUsage?.model || worker.model,
                workerUsage?.thinking_level || worker.thinking,
              );

              return h_flex()
                .id(`drawer-worker-${worker.id}`)
                .w_full()
                .items_center()
                .gap(12)
                .px(8)
                .py(7)
                .cursor_pointer()
                .when(!isLast, (row) => row.border_b(1).border_color(NOIR.border))
                .when(isSelected, (row) => row.bg(NOIR.selection))
                .when(!isSelected, (row) => row.hover((s) => s.bg(NOIR.overlay)))
                .on_click((_e, cx) => this.selectWorker(worker.id, cx))
                .child(
                  div()
                    .w(14)
                    .flex_none()
                    .font_family(FONTS.mono)
                    .text_size(12)
                    .text_color(stateColor)
                    .child(glyph),
                )
                .child(
                  v_flex()
                    .w(168)
                    .flex_none()
                    .min_w(0)
                    .gap(1)
                    .child(
                      div()
                        .w_full()
                        .truncate()
                        .font_family(FONTS.sans)
                        .text_size(13)
                        .font_medium()
                        .text_color(NOIR.text)
                        .child(worker.label || worker.id),
                    )
                    .child(
                      div()
                        .id(`drawer-worker-model-${worker.id}`)
                        .w_full()
                        .truncate()
                        .font_family(FONTS.mono)
                        .text_size(10.5)
                        .text_color(modelShort ? NOIR.subtle : NOIR.muted)
                        .cursor_pointer()
                        .hover((s) => s.text_color(NOIR.rose))
                        .on_mouse_down("left", (_e, cx) => {
                          cx.stop_propagation();
                        })
                        .on_click((_e, cx) => {
                          cx.stop_propagation();
                          this.openModelPicker(
                            {
                              kind: "worker",
                              workerId: worker.id,
                              label: worker.label || worker.id,
                            },
                            cx,
                          );
                        })
                        .child(modelShort ? `${modelShort} ▾` : "elegir modelo ▾"),
                    ),
                )
                .child(
                  div()
                    .w(88)
                    .flex_none()
                    .truncate()
                    .font_family(FONTS.mono)
                    .text_size(11)
                    .text_color(NOIR.subtle)
                    .child(worker.profile_id || "worker"),
                )
                .child(
                  div()
                    .flex_1()
                    .min_w(0)
                    .truncate()
                    .font_family(FONTS.sans)
                    .text_size(12.5)
                    .text_color(NOIR.subtle)
                    .child(summary),
                )
                .when(Boolean(contextLabel), (row) =>
                  row.child(
                    div()
                      .id(`drawer-worker-ctx-${worker.id}`)
                      .flex_none()
                      .font_family(FONTS.mono)
                      .text_size(11)
                      .text_color(contextLabel.color)
                      .whitespace_nowrap()
                      .child(contextLabel.shortText),
                  ),
                )
                .child(
                  div()
                    .flex_none()
                    .font_family(FONTS.mono)
                    .text_size(11)
                    .text_color(stateColor)
                    .whitespace_nowrap()
                    .child(stateText),
                )
                .when(isTerminalStatus(worker.status), (row) =>
                  row.child(
                    div()
                      .id(`drawer-dismiss-${worker.id}`)
                      .flex_none()
                      .px(6)
                      .py(2)
                      .rounded(2)
                      .font_family(FONTS.mono)
                      .text_size(12)
                      .text_color(NOIR.subtle)
                      .cursor_pointer()
                      .hover((s) => s.bg(NOIR.overlay).text_color(NOIR.love))
                      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
                      .on_click((_e, cx) => {
                        cx.stop_propagation();
                        this.dismissWorker(worker.id, cx);
                      })
                      .child("×"),
                  ),
                );
            }),
          ),
      );
  }

  renderStatusStrip() {
    const counts = this.workerCounts();
    const toggleDrawer = (_e, cx) => {
      this.workerDrawerOpen = !this.workerDrawerOpen;
      if (this.workerDrawerOpen) {
        this.modelPickerOpen = false;
      }
      cx.notify();
    };

    const pill = (id, glyph, text, glyphColor, textColor = NOIR.subtle) =>
      h_flex()
        .id(id)
        .items_center()
        .gap(5)
        .px(5)
        .py(2)
        .rounded(2)
        .cursor_pointer()
        .hover((s) => s.bg(NOIR.overlay).text_color(NOIR.text))
        .on_click(toggleDrawer)
        .child(div().text_color(glyphColor).child(glyph))
        .child(div().text_color(textColor).child(text));

    const hasAnyTyped =
      counts.working > 0 || counts.needsInput > 0 || counts.done > 0 || counts.failed > 0;

    return h_flex()
      .id("worker-status-strip")
      .w_full()
      .items_center()
      .justify_between()
      .gap(12)
      .font_family(FONTS.mono)
      .text_size(12)
      .child(
        h_flex()
          .items_center()
          .gap(10)
          .flex_wrap()
          .when(counts.total === 0, (el) =>
            el.child(
              div()
                .id("strip-empty-workers")
                .px(4)
                .py(2)
                .rounded(2)
                .text_color(NOIR.muted)
                .cursor_pointer()
                .hover((s) => s.bg(NOIR.overlay).text_color(NOIR.subtle))
                .on_click(toggleDrawer)
                .child("0 workers activos"),
            ),
          )
          .when(counts.working > 0, (el) =>
            el.child(
              pill("strip-working", "○", `${counts.working} working`, NOIR.blue, NOIR.subtle),
            ),
          )
          .when(counts.needsInput > 0, (el) =>
            el.child(
              pill("strip-needs", "◆", `${counts.needsInput} needs you`, NOIR.gold, NOIR.gold),
            ),
          )
          .when(counts.done > 0, (el) =>
            el.child(pill("strip-done", "●", `${counts.done} listo`, NOIR.green, NOIR.subtle)),
          )
          .when(counts.failed > 0, (el) =>
            el.child(pill("strip-failed", "■", `${counts.failed} failed`, NOIR.love, NOIR.love)),
          )
          .when(counts.total > 0 && !hasAnyTyped, (el) =>
            el.child(
              pill("strip-inactive", "◌", `${counts.total} inactivos`, NOIR.subtle, NOIR.subtle),
            ),
          ),
      )
      .child(
        h_flex()
          .flex_none()
          .items_center()
          .gap(12)
          .when(!this.pinned && this.hasFeedMessages(), (el) =>
            el.child(
              div()
                .id("strip-scroll-bottom")
                .px(7)
                .py(2)
                .rounded(2)
                .bg(NOIR.surface)
                .border(1)
                .border_color(NOIR.border)
                .text_color(NOIR.rose)
                .cursor_pointer()
                .hover((s) => s.bg(NOIR.overlay).border_color(NOIR.rose).text_color(NOIR.text))
                .on_click((_e, cx) => {
                  this.pinned = true;
                  cx.notify();
                })
                .child("↓ Ir al final"),
            ),
          )
          .when(!this.activeWorkerId && this.connState === "connected" && !this.chatStreaming, (el) =>
            el.child(
              div()
                .id("strip-new-session")
                .px(5)
                .py(2)
                .rounded(2)
                .text_color(NOIR.subtle)
                .cursor_pointer()
                .hover((s) => s.bg(NOIR.overlay).text_color(NOIR.text))
                .on_click((_e, cx) => this.startNewCentralSession(cx))
                .child("Nueva sesión"),
            ),
          )
          .child(
            div()
              .id("strip-toggle-drawer")
              .px(5)
              .py(2)
              .rounded(2)
              .text_color(NOIR.subtle)
              .cursor_pointer()
              .hover((s) => s.bg(NOIR.overlay).text_color(NOIR.text))
              .on_click(toggleDrawer)
              .child(this.workerDrawerOpen ? "Workers ▴" : "Workers ▾"),
          )
          .when(this.connState === "connected", (el) =>
            el.child(
              h_flex()
                .items_center()
                .gap(5)
                .child(div().text_color(NOIR.green).child("●"))
                .child(div().text_color(NOIR.muted).child("conectado")),
            ),
          )
          .when(
            this.connState === "connecting" || this.connState === "authenticating",
            (el) =>
              el.child(
                h_flex()
                  .items_center()
                  .gap(5)
                  .child(div().text_color(NOIR.gold).child("○"))
                  .child(div().text_color(NOIR.muted).child("conectando…")),
              ),
          )
          .when(
            this.connState !== "connected" &&
              this.connState !== "connecting" &&
              this.connState !== "authenticating",
            (el) =>
              el.child(
                h_flex()
                  .id("strip-retry-btn")
                  .items_center()
                  .gap(5)
                  .px(5)
                  .py(2)
                  .rounded(2)
                  .cursor_pointer()
                  .hover((s) => s.bg(NOIR.overlay))
                  .on_click((_e, cx) => this.manualReconnect(cx))
                  .child(div().text_color(NOIR.love).child("■"))
                  .child(div().text_color(NOIR.subtle).child("Reintentar")),
              ),
          ),
      );
  }

  renderPendingImagesBar() {
    return v_flex()
      .id("pending-images-bar")
      .w_full()
      .gap(6)
      .when(this.pendingImages.length > 0, (el) =>
        el.child(
          h_flex()
            .id("pending-images-chips")
            .w_full()
            .items_center()
            .gap(6)
            .flex_wrap()
            .children(
              this.pendingImages.map((img) =>
                h_flex()
                  .id(`pending-img-${img.id}`)
                  .items_center()
                  .gap(6)
                  .bg(NOIR.surface)
                  .border(1)
                  .border_color(NOIR.border)
                  .rounded(2)
                  .pl(8)
                  .pr(4)
                  .py(3)
                  .font_family(FONTS.mono)
                  .text_size(11.5)
                  .child(
                    div()
                      .text_color(NOIR.text)
                      .whitespace_nowrap()
                      .child(`◫ ${img.name} · ${formatImageSizeKb(img.bytes)} KB`),
                  )
                  .child(
                    div()
                      .id(`remove-img-${img.id}`)
                      .px(4)
                      .py(1)
                      .rounded(2)
                      .text_color(NOIR.subtle)
                      .cursor_pointer()
                      .hover((s) => s.bg(NOIR.overlay).text_color(NOIR.love))
                      .on_click((_e, cx) => this.removePendingImage(img.id, cx))
                      .child("×"),
                  ),
              ),
            ),
        ),
      )
      .when(Boolean(this.attachError), (el) =>
        el.child(
          h_flex()
            .id("attach-error-row")
            .w_full()
            .items_center()
            .justify_between()
            .gap(8)
            .font_family(FONTS.mono)
            .text_size(11.5)
            .child(
              div()
                .flex_1()
                .min_w(0)
                .truncate()
                .text_color(NOIR.love)
                .child(this.attachError),
            )
            .child(
              div()
                .id("dismiss-attach-error-btn")
                .px(4)
                .py(1)
                .rounded(2)
                .text_color(NOIR.subtle)
                .cursor_pointer()
                .hover((s) => s.bg(NOIR.overlay).text_color(NOIR.text))
                .on_click((_e, cx) => {
                  this.attachError = null;
                  cx.notify();
                })
                .child("×"),
            ),
        ),
      );
  }

  renderComposer(activeWorker, isStreaming) {
    const connected = this.connState === "connected";
    const isTerminalWorker = Boolean(activeWorker && isTerminalStatus(activeWorker.status));
    const canStop = isStreaming && connected && !isTerminalWorker;
    const rightMeta = activeWorker
      ? `vista directa · ${activeWorker.label || activeWorker.id}`
      : `central${this.profiles.length > 0 ? ` · ${this.profiles.length} perfiles` : ""}${
          this.daemonInfo?.version ? ` · v${this.daemonInfo.version}` : ""
        }`;
    const activeContextUsage = activeWorker
      ? this.workerContextUsage.get(activeWorker.id) ?? null
      : this.centralContextUsage;
    const contextLabel = formatContextLabel(activeContextUsage);
    const activeModel = formatModelWithThinking(
      activeWorker
        ? activeContextUsage?.model || activeWorker.model
        : this.centralContextUsage?.model || this.centralModel,
      activeWorker
        ? activeContextUsage?.thinking_level || activeWorker.thinking
        : this.centralContextUsage?.thinking_level || this.centralThinking,
    );

    return v_flex()
      .id("composer-area")
      .w_full()
      .flex_none()
      .bg(NOIR.base)
      .border_t(1)
      .border_color(NOIR.border)
      .px(28)
      .pt(10)
      .pb(14)
      .items_center()
      .child(
        v_flex()
          .w_full()
          .max_w(STREAM_MAX_WIDTH)
          .gap(8)
          .child(this.renderStatusStrip())
          .when(this.pendingImages.length > 0 || Boolean(this.attachError), (el) =>
            el.child(this.renderPendingImagesBar()),
          )
          .child(
            h_flex()
              .id("prompt-box")
              .w_full()
              .items_start()
              .gap(10)
              .px(12)
              .py(9)
              .bg(NOIR.crust)
              .border(1)
              .border_color(NOIR.border)
              .rounded(2)
              .child(
                div()
                  .flex_none()
                  .pt(2)
                  .font_family(FONTS.mono)
                  .text_size(15)
                  .font_semibold()
                  .text_color(NOIR.rose)
                  .child("›"),
              )
              .child(
                div()
                  .flex_1()
                  .min_w(0)
                  .font_family(FONTS.mono)
                  .text_size(13.5)
                  .text_color(NOIR.text)
                  .child(Textarea.new(this.composerState)),
              )
              .child(
                this.renderButton(
                  "composer-attach-btn",
                  "+ Imagen",
                  (_e, cx) => this.pickImages(cx),
                  "ghost",
                  this.pendingImages.length >= MAX_PENDING_IMAGES,
                ),
              )
              .when(canStop, (el) =>
                el.child(
                  this.renderButton(
                    "composer-stop-btn",
                    "Detener",
                    (_e, cx) => this.abortActive(cx),
                    "danger",
                  ),
                ),
              )
              .when(!canStop, (el) =>
                el.child(
                  this.renderButton(
                    "composer-send-btn",
                    "Enviar",
                    (_e, cx) => this.sendComposer(cx),
                    "primary",
                    !connected,
                  ),
                ),
              ),
          )
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .gap(12)
              .font_family(FONTS.mono)
              .text_size(11)
              .text_color(NOIR.muted)
              .child(
                div()
                  .min_w(0)
                  .truncate()
                  .child(
                    isTerminalWorker
                      ? "escribile para retomar este worker · Enter enviar · Shift+Enter nueva línea"
                      : "Enter enviar · Shift+Enter nueva línea · Ctrl+V / arrastrar imagen",
                  ),
              )
              .child(
                h_flex()
                  .flex_none()
                  .min_w(0)
                  .items_center()
                  .gap(6)
                  .child(div().min_w(0).truncate().child(rightMeta))
                  .child(div().flex_none().text_color(NOIR.muted).child("·"))
                  .child(
                    div()
                      .id("composer-active-model")
                      .flex_none()
                      .px(5)
                      .py(1)
                      .rounded(2)
                      .font_family(FONTS.mono)
                      .text_size(11)
                      .text_color(activeModel ? NOIR.subtle : NOIR.muted)
                      .whitespace_nowrap()
                      .cursor_pointer()
                      .hover((s) => s.bg(NOIR.overlay).text_color(NOIR.text))
                      .on_click((_e, cx) => {
                        const target = activeWorker
                          ? {
                              kind: "worker",
                              workerId: activeWorker.id,
                              label: activeWorker.label || activeWorker.id,
                            }
                          : { kind: "central" };
                        if (this.modelPickerOpen) {
                          this.closeModelPicker(cx);
                        } else {
                          this.openModelPicker(target, cx);
                        }
                      })
                      .child(activeModel ? `${activeModel} ▾` : "elegir modelo ▾"),
                  )
                  .when(Boolean(contextLabel), (el) =>
                    el
                      .child(div().flex_none().text_color(NOIR.muted).child("·"))
                      .child(
                        div()
                          .id("composer-context-usage")
                          .flex_none()
                          .font_family(FONTS.mono)
                          .text_size(11)
                          .text_color(contextLabel.color)
                          .whitespace_nowrap()
                          .child(contextLabel.text),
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

    const overlayId = props()?.overlay;
    const stageActive = findStageActive();
    const nowCentralActive =
      Boolean(overlayId) || stageActive === null || stageActive === "central";
    const returnedToCentral = this.wasCentralActive === false && nowCentralActive === true;
    this.wasCentralActive = nowCentralActive;
    if (!checking() && returnedToCentral && this.pinned) {
      this.scheduleRepin(cx);
    }

    const activeWorker = this.activeWorkerId
      ? this.workers.get(this.activeWorkerId) ?? null
      : null;
    const workerStream = activeWorker ? this.workerStreams.get(activeWorker.id) : null;
    const isStreaming = activeWorker
      ? !isTerminalStatus(activeWorker.status) &&
        (Boolean(workerStream?.streaming) || activeWorker.status === "running")
      : this.chatStreaming;

    const noticeText = activeWorker ? workerStream?.notice : this.chatNotice;
    const bannerError = this.lastError?.message ?? this.connError;

    const feedNodes = activeWorker
      ? this.renderWorkerFeed(activeWorker)
      : this.renderCentralFeed();

    if (feedNodes.length > 0) {
      feedNodes[feedNodes.length - 1].on_size_change((_size, scx) => {
        if (!checking() && this.pinned) {
          scx.notify();
        }
      });
    }

    const sentinelIndex = feedNodes.length;
    if (!checking() && this.pinned && sentinelIndex > 0) {
      try {
        this.scroll.scroll_to_item(sentinelIndex);
      } catch {}
    }
    feedNodes.push(div().id("feed-end").flex_none().w_full().h(1));

    return v_flex()
      .id("vesapa-orchestrator-root")
      .size_full()
      .min_w(0)
      .min_h(0)
      .bg(NOIR.base)
      .text_color(NOIR.text)
      .font_family(FONTS.sans)
      .track_focus(this.focusHandle)
      .on_drop((e, dcx) => {
        if (!checking() && e?.paths?.length) {
          this.attachImagePaths(e.paths, dcx);
        }
      })
      .on_key_down((e, kcx) => {
        if (e.keystroke === "escape") {
          if (this.modelPickerOpen) {
            this.modelPickerOpen = false;
            kcx.stop_propagation();
            kcx.notify();
            return;
          }
          if (this.workerDrawerOpen) {
            this.workerDrawerOpen = false;
            kcx.stop_propagation();
            kcx.notify();
            return;
          }
          if (overlayId) {
            closeOverlay(overlayId);
            kcx.stop_propagation();
          }
        }
      })
      .when(Boolean(overlayId), (el) =>
        el.child(this.renderOverlayHeader(activeWorker, overlayId)),
      )
      .when(Boolean(activeWorker), (el) =>
        el.child(this.renderDirectWorkerBanner(activeWorker, isStreaming)),
      )
      .when(Boolean(bannerError), (el) =>
        el.child(
          div()
            .id("error-banner")
            .w_full()
            .flex_none()
            .bg(NOIR.surface)
            .border_b(1)
            .border_color(NOIR.border)
            .child(
              h_flex()
                .w_full()
                .border_l(3)
                .border_color(NOIR.love)
                .px(16)
                .py(7)
                .items_center()
                .justify_between()
                .gap(10)
                .font_family(FONTS.mono)
                .text_size(12)
                .child(
                  div()
                    .flex_1()
                    .min_w(0)
                    .truncate()
                    .text_color(NOIR.love)
                    .child(bannerError),
                )
                .child(
                  h_flex()
                    .flex_none()
                    .items_center()
                    .gap(8)
                    .when(this.connState !== "connected", (row) =>
                      row.child(
                        this.renderButton(
                          "banner-reconnect-btn",
                          "Reintentar",
                          (_e, rcx) => this.manualReconnect(rcx),
                          "ghost",
                        ),
                      ),
                    )
                    .when(Boolean(this.lastError), (row) =>
                      row.child(
                        div()
                          .id("dismiss-error-btn")
                          .px(6)
                          .py(2)
                          .rounded(2)
                          .text_color(NOIR.subtle)
                          .cursor_pointer()
                          .hover((s) => s.bg(NOIR.overlay).text_color(NOIR.text))
                          .on_click((_e, dcx) => {
                            this.lastError = null;
                            dcx.notify();
                          })
                          .child("✕"),
                      ),
                    ),
                ),
            ),
        ),
      )
      .when(Boolean(noticeText), (el) =>
        el.child(
          h_flex()
            .id("notice-banner")
            .w_full()
            .flex_none()
            .px(20)
            .py(6)
            .items_center()
            .gap(8)
            .bg(NOIR.surface)
            .border_b(1)
            .border_color(NOIR.border)
            .font_family(FONTS.mono)
            .text_size(12)
            .child(div().text_color(NOIR.blue).frames(SPINNER_FRAMES, 90))
            .child(div().text_color(NOIR.subtle).child(noticeText)),
        ),
      )
      .child(
        // Cardless gentle-shell / Claude Code chat stream
        v_flex()
          .id("feed-scroll")
          .flex_1()
          .min_h(0)
          .w_full()
          .items_center()
          .px(28)
          .py(24)
          .gap(20)
          .overflow_y_scrollbar()
          .track_scroll(this.scroll)
          .on_scroll_wheel((e, scx) => {
            const dy = e?.delta?.y ?? 0;
            if (dy > 0) {
              if (this.pinned) {
                this.pinned = false;
                scx.notify();
              }
            } else if (dy < 0 && !this.pinned) {
              try {
                const off = this.scroll.offset();
                const vp = this.scroll.viewport_size();
                const cs = this.scroll.content_size();
                if (cs.height > 0 && off.y + vp.height >= cs.height - 4) {
                  this.pinned = true;
                  scx.notify();
                }
              } catch {}
            }
          })
          .on_size_change((_size, scx) => {
            if (!checking() && this.pinned) {
              scx.notify();
            }
          })
          .children(feedNodes),
      )
      .when(this.modelPickerOpen, (el) => el.child(this.renderModelPicker(activeWorker)))
      .when(this.workerDrawerOpen, (el) => el.child(this.renderWorkerDrawer()))
      .child(this.renderComposer(activeWorker, isStreaming));
  }
}
