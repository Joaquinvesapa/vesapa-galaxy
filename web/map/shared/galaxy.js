/* Engine of the map: state, drawing pieces, header, panel, list and motion on the page (worked out in motion.js, painted by paint.js).
 * The page provides its own sky: Galaxy.mount({ id, render(c) }). Plain script, works over file://. */
(function (global) {
  const HAS_DOM = typeof document !== "undefined" && typeof window !== "undefined";
  const IS_LIVE = HAS_DOM && document.documentElement && document.documentElement.dataset.live === "1";
  const DATA = HAS_DOM ? window.GALAXY_DATA : null;
  const LAYOUT = HAS_DOM ? window.GalaxyLayout : typeof require === "function" ? require("./layout.js") : null;
  const MOTION = HAS_DOM ? window.GalaxyMotion : typeof require === "function" ? require("./motion.js") : null;
  const PAINT = HAS_DOM ? window.GalaxyPaint : null;
  const params = HAS_DOM ? new URLSearchParams(location.search) : new URLSearchParams();

  const hasOwn = (obj, key) => Object.prototype.hasOwnProperty.call(obj, key);
  // In order of importance: who needs the user, then who is working, then who is not.
  const STATE = {
    needs: { label: "te necesita", rank: 0 },
    error: { label: "con error", rank: 1 },
    working: { label: "trabajando", rank: 2 },
    review: { label: "terminó", rank: 3, note: "La Central lo tiene que revisar." },
    stopped: { label: "frenó sin avisar", rank: 4, full: "se detuvo y no dejó informe" },
  };
  const ASK_LABEL = {
    permission: "pide permiso",
    question: "te pregunta",
    auth: "necesita que inicies sesión",
  };
  const KIND = { lider: "Líder", worker: "Worker", verificador: "Verificador" };
  const MARK_SVG = {
    working: '<circle cx="6" cy="6" r="5" fill="currentColor"/>',
    needs: '<path d="M6 0 12 6 6 12 0 6Z" fill="currentColor"/><path class="cut" d="M6 3v3.6M6 8.2v1"/>',
    stopped: '<path d="M6 .8 11.2 6 6 11.2 .8 6Z" fill="none" stroke="currentColor" stroke-width="1.2"/><path d="M4.8 4.2v3.6M7.2 4.2v3.6" fill="none" stroke="currentColor" stroke-width="1.3"/>',
    review: '<path d="M1.2 6.6 4.5 9.8 10.8 2.6" fill="none" stroke="currentColor" stroke-width="2"/>',
    error: '<path d="M.5 .5h11v11H.5Z" fill="currentColor"/><path class="cut" d="M3.4 3.4l5.2 5.2M8.6 3.4 3.4 8.6"/>',
    closed: '<path d="M6 0 7.2 4.8 12 6 7.2 7.2 6 12 4.8 7.2 0 6 4.8 4.8Z" fill="currentColor"/>',
  };
  const BANDS = ["ahora", "hoy", "esta semana", "más lejos"];
  const ICON = {
    terminal: "M128,128a8,8,0,0,1-3,6.25l-40,32a8,8,0,1,1-10-12.5L107.19,128,75,102.25a8,8,0,1,1,10-12.5l40,32A8,8,0,0,1,128,128Zm48,24H136a8,8,0,0,0,0,16h40a8,8,0,0,0,0-16Zm56-96V200a16,16,0,0,1-16,16H40a16,16,0,0,1-16-16V56A16,16,0,0,1,40,40H216A16,16,0,0,1,232,56ZM216,200V56H40V200H216Z",
    close: "M205.66,194.34a8,8,0,0,1-11.32,11.32L128,139.31,61.66,205.66a8,8,0,0,1-11.32-11.32L116.69,128,50.34,61.66A8,8,0,0,1,61.66,50.34L128,116.69l66.34-66.35a8,8,0,0,1,11.32,11.32L139.31,128Z",
  };
  const icon = (n, s = 16) => `<svg class="icon" width="${s}" height="${s}" viewBox="0 0 256 256" fill="currentColor" aria-hidden="true"><path d="${ICON[n]}"/></svg>`;
  const rad = (d) => (d * Math.PI) / 180;
  const f = (n) => Math.round(n * 100) / 100;

  /* ── Single-place HTML escaping & live state adapter ────────────────── */
  const escapeHtml = (value) =>
    String(value)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");

  const parseTs = (raw) => {
    if (typeof raw !== "string" || !raw.trim()) return null;
    const ms = Date.parse(raw);
    return Number.isFinite(ms) ? ms : null;
  };

  const formatDuration = (sinceMs, nowMs = Date.now()) => {
    const m = Math.max(0, Math.floor((nowMs - sinceMs) / 60000));
    if (m < 60) return `${m} min`;
    const h = Math.floor(m / 60);
    if (h < 24) return `${h} h ${String(m % 60).padStart(2, "0")}`;
    const d = Math.floor(h / 24);
    return `${d} d ${h % 24} h`;
  };

  const formatAgo = (sinceMs, nowMs = Date.now()) => {
    const m = Math.max(0, Math.floor((nowMs - sinceMs) / 60000));
    if (m < 1) return "recién";
    if (m < 60) return `hace ${m} min`;
    const h = Math.floor(m / 60);
    if (h === 1) return "hace 1 hora";
    if (h < 24) return `hace ${h} horas`;
    const d = Math.floor(h / 24);
    if (d === 1) return "ayer";
    if (d < 14) return `hace ${d} días`;
    const weeks = Math.floor(d / 7);
    return weeks === 1 ? "hace 1 semana" : `hace ${weeks} semanas`;
  };

  const isSameLocalDay = (tsMs, nowMs = Date.now()) => {
    if (!Number.isFinite(tsMs)) return false;
    const a = new Date(tsMs);
    const b = new Date(nowMs);
    return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
  };

  const countClosedToday = (closed, nowMs = Date.now()) =>
    (closed || []).filter((c) => isSameLocalDay(c.closedAtMs, nowMs)).length;

  const mapRoleToKind = (role) => {
    if (role === "sub-orchestrator" || role === "lider") return "lider";
    if (role === "verificador" || role === "verifier") return "verificador";
    return "worker";
  };

  const LIVE_TITLE = "Galaxia de agentes";
  const DISCONNECTED_TITLE = "Galaxia sin conexión";
  const liveTitle = (disconnected) => (disconnected ? DISCONNECTED_TITLE : LIVE_TITLE);

  const mapCentralState = (rawState, hasWorkers) => {
    const s = typeof rawState === "string" ? rawState.trim() : "";
    if (s === "working") return "trabajando";
    if (s === "idle" || s === "done") return hasWorkers ? "escuchando" : "en reposo";
    if (s === "blocked") return "te necesita";
    if (s === "error") return "con error";
    if (!s || s === "unknown") return "activa";
    return escapeHtml(s);
  };

  const sanitizeSteps = (rawSteps) => {
    if (!Array.isArray(rawSteps) || rawSteps.length !== 2) return null;
    const [done, total] = rawSteps;
    if (!Number.isInteger(done) || !Number.isInteger(total)) return null;
    if (total < 1 || total > 99 || done < 0 || done > total) return null;
    return [done, total];
  };

  // The designs of a state, escaped once. File names are also kept raw, for URLs and requests.
  const adaptDesigns = (raw) => {
    const num = (n) => (typeof n === "number" && Number.isFinite(n) ? n : null);
    const list = (x) => (Array.isArray(x) ? x : []);
    const text = (x) => (x == null ? "" : String(x));
    return list(raw).filter((d) => d && d.id && d.project).map((d) => {
      const chosen = d.chosen ? String(d.chosen) : null;
      const artboards = list(d.artboards).map((a) => ({
        _rawFile: text(a.file), _rawTitle: text(a.title), file: escapeHtml(text(a.file)), title: escapeHtml(text(a.title)), tradeoff: escapeHtml(text(a.tradeoff)),
        width: num(a.width) || 800, height: num(a.height) || 600, version: num(a.version) || 0, hasPrevious: a.has_previous === true, isOpen: a.is_open === true,
      }));
      return {
        _rawId: text(d.id), _rawProject: text(d.project), id: escapeHtml(d.id), project: escapeHtml(d.project), brief: escapeHtml(text(d.brief)), chosen, artboards,
        wait: !chosen && artboards.length > 0,
        designer: d.designer ? { run: escapeHtml(text(d.designer.run)), live: d.designer.live === true } : null,
        requests: list(d.requests).map((r) => ({ n: num(r.n) || 0, _rawFile: r.file ? String(r.file) : null, text: escapeHtml(text(r.text)), x: num(r.x), y: num(r.y), done: r.done === true })),
      };
    });
  };
  // Gives a scene its designs, and each project the marks of its own.
  const withDesigns = (sc, designs) => {
    sc.designs = designs;
    sc.projects.forEach((p) => { p.designs = designs.filter((d) => d._rawProject === p._rawId); });
    return sc;
  };

  // Every string from live state is escaped here once before it reaches any HTML template.
  const adaptLiveState = (raw, nowMs = Date.now()) => {
    const rawWorkers = Array.isArray(raw && raw.workers) ? raw.workers : [];
    const rawProjects = Array.isArray(raw && raw.projects) ? raw.projects : [];
    const rawCentrals = Array.isArray(raw && raw.centrals) ? raw.centrals : [];
    const rawClosed = Array.isArray(raw && raw.closed) ? raw.closed : [];

    const workers = rawWorkers.map((rw) => {
      const rawSlug = rw && rw.slug != null ? String(rw.slug) : "";
      const rawProject = rw && rw.project != null ? String(rw.project) : "";
      const rawParent = rw && rw.parent != null ? String(rw.parent) : "";
      const rawReviews = rw && rw.reviews != null ? String(rw.reviews) : "";
      const state = rw && hasOwn(STATE, rw.state) ? rw.state : "stopped";
      const kind = rawReviews ? "verificador" : mapRoleToKind(rw && rw.role);
      const rawAsk = rw && rw.ask;
      const ask = state === "needs" ? (hasOwn(ASK_LABEL, rawAsk) ? ASK_LABEL[rawAsk] : STATE.needs.label) : "";
      const now = state === "working" && rw && rw.message ? escapeHtml(rw.message) : "";
      const reason = (state === "needs" || state === "error") && rw && rw.message ? escapeHtml(rw.message) : "";
      return {
        _rawId: rawSlug,
        _rawProject: rawProject,
        _rawParent: rawParent,
        _rawReviews: rawReviews,
        id: escapeHtml(rawSlug),
        alias: rw && rw.alias ? escapeHtml(rw.alias) : "",
        project: rawProject ? escapeHtml(rawProject) : "",
        kind,
        state,
        ask,
        reason,
        now,
        branch: rw && rw.branch ? escapeHtml(rw.branch) : "",
        parent: rawParent ? escapeHtml(rawParent) : "",
        reviews: rawReviews ? escapeHtml(rawReviews) : "",
        live: Boolean(rw && rw.live === true),
        steps: sanitizeSteps(rw && rw.steps),
        createdAtMs: parseTs(rw && rw.created_at),
        stateSinceMs: parseTs(rw && rw.state_since),
      };
    });

    const designs = adaptDesigns(raw && raw.designs);
    const brokenDesigns = (Array.isArray(raw && raw.broken_designs) ? raw.broken_designs : []).map((b) => escapeHtml((b && b.id) || "?"));
    const activeProjects = new Set(workers.map((w) => w._rawProject).filter(Boolean));
    const projectMap = new Map();
    rawProjects.forEach((rp) => {
      const rawId = rp && rp.id != null ? String(rp.id) : "";
      if (!rawId) return;
      const lastActivityMs = parseTs(rp && rp.last_activity);
      const active = activeProjects.has(rawId);
      projectMap.set(rawId, {
        _rawId: rawId,
        id: escapeHtml(rawId),
        planet: PLANETS.includes(rp.planet) ? rp.planet : "",
        active,
        lastActivityMs,
        hours: active ? 0 : (lastActivityMs != null ? Math.max(0.01, (nowMs - lastActivityMs) / 3600000) : 9999),
        ago: lastActivityMs != null ? formatAgo(lastActivityMs, nowMs) : "",
      });
    });
    activeProjects.forEach((rawId) => {
      if (!projectMap.has(rawId)) {
        projectMap.set(rawId, {
          _rawId: rawId,
          id: escapeHtml(rawId),
          planet: "",
          active: true,
          lastActivityMs: null,
          hours: 0,
          ago: "",
        });
      }
    });
    const projects = [...projectMap.values()];

    let central;
    if (rawCentrals.length === 0) {
      central = { open: false, state: "no está abierta", order: "", orderAtMs: null, ago: "" };
    } else {
      const c0 = rawCentrals[0] || {};
      const orderText = c0.order && c0.order.text ? escapeHtml(c0.order.text) : "";
      const orderAtMs = parseTs(c0.order && c0.order.at);
      central = {
        open: true,
        state: mapCentralState(c0.state, workers.length > 0),
        order: orderText,
        orderAtMs,
        ago: orderAtMs != null ? formatAgo(orderAtMs, nowMs) : "",
      };
    }

    const closed = rawClosed.map((rc) => ({
      _rawId: rc && rc.slug != null ? String(rc.slug) : "",
      slug: rc && rc.slug != null ? escapeHtml(rc.slug) : "",
      project: rc && rc.project != null ? escapeHtml(rc.project) : "",
      closedAtMs: parseTs(rc && rc.closed_at),
    }));

    return withDesigns({ central, projects, workers, closed, brokenDesigns }, designs);
  };

  /* ── App state ──────────────────────────────────────────────────────── */
  const scenarioParam = params.get("escenario");
  const defaultScenario = DATA && DATA.scenarios && hasOwn(DATA.scenarios, scenarioParam) ? scenarioParam : DATA && DATA.custom ? "medida" : "trabajando";
  const S = {
    scenario: defaultScenario,
    filter: "",
    asList: false, // the user asked for the list of one project from its "+N más"
    selected: null,
    liveScene: null,
    sourceUnavailable: false,
    disconnected: false,
    ended: false, // the stream was refused (a server that restarted): EventSource never retries
    openError: "",
    opening: false,
  };
  const emptyLiveScene = () => ({
    central: { open: false, state: "no está abierta", order: "", orderAtMs: null, ago: "" },
    projects: [],
    workers: [],
    closed: [],
    designs: [],
  });
  const live = () => IS_LIVE || !!S.liveScene; // in the demo, from the first button that changes something
  const scene = () => S.liveScene || (IS_LIVE ? emptyLiveScene() : DATA.scenarios[S.scenario]);
  const attn = (w) => w.state === "needs" || w.state === "error";
  const byId = (id, sc = scene()) => sc.workers.find((w) => w._rawId === id);
  const stateText = (w) => (w.state === "needs" && w.ask) || STATE[w.state].label;
  const band = (p) => {
    const hours = p.hours === 0 || p.lastActivityMs == null ? p.hours : (Date.now() - p.lastActivityMs) / 3600000;
    return p.hours === 0 ? 0 : hours < 24 ? 1 : hours < 168 ? 2 : 3;
  };
  const sorted = (sc = scene()) => [...sc.workers].sort((a, b) => STATE[a.state].rank - STATE[b.state].rank);
  const bornAt = Date.now();
  // The demo data is trusted and has no raw ids nor timestamps: give it the ones live data has, so the map reads only one shape.
  if (DATA) Object.values(DATA.scenarios).forEach((sc) => {
    sc.projects.forEach((p) => { p._rawId = p.id; });
    if (sc.rawDesigns) withDesigns(sc, adaptDesigns(sc.rawDesigns));
    sc.workers.forEach((w) => Object.assign(w, { _rawId: w.id, _rawProject: w.project, _rawParent: w.parent || "", _rawReviews: w.reviews || "", createdAtMs: bornAt - w.minutes * 60000, now: w.now || "" }));
  });
  const clock = (min) => {
    const m = Math.floor(min + (Date.now() - bornAt) / 60000);
    return m < 60 ? `${m} min` : `${Math.floor(m / 60)} h ${String(m % 60).padStart(2, "0")}`;
  };
  const time = (min) => `<span class="num" data-min="${min}">${clock(min)}</span>`;
  const timeSince = (sinceMs, nowMs = Date.now()) =>
    sinceMs != null ? `<span class="num" data-since-ms="${sinceMs}">${formatDuration(sinceMs, nowMs)}</span>` : "";

  /* ── Pieces ─────────────────────────────────────────────────────────── */

  // Small state mark for text: disc, diamond, outlined diamond, ring, square. Never only a color.
  const mark = (state) => {
    const d = hasOwn(MARK_SVG, state) ? MARK_SVG[state] : "";
    return `<svg class="mark st-${state}" width="12" height="12" viewBox="0 0 12 12" aria-hidden="true">${d}</svg>`;
  };

  // Lit part of a disc. Fills from the left: that is how the moon grows in the southern hemisphere,
  // and it also reads like a progress bar.
  const phasePath = (r, p) => {
    if (p <= 0) return "";
    const a = f(Math.abs(r * (1 - 2 * p)));
    return `M0 ${-r}A${r} ${r} 0 0 0 0 ${r}A${a} ${r} 0 0 ${p < 0.5 ? 1 : 0} 0 ${-r}Z`;
  };

  // Frame around the body. It makes the state readable from its outline alone. Whoever finished asks for nothing: no frame.
  const frame = (state, r) => {
    if (state === "needs" || state === "stopped") { const k = f(r * 1.45 + 6); return `<path class="frame" d="M0 ${-k}L${k} 0L0 ${k}L${-k} 0Z"/>`; }
    if (state === "error") { const k = f(r + 6); return `<rect class="frame" x="${-k}" y="${-k}" width="${2 * k}" height="${2 * k}"/>`; }
    return "";
  };
  const reach = (w, r) => (w.state === "needs" || w.state === "stopped" ? r * 1.45 + 6 : w.state === "error" ? r + 6 : r);

  // What a body that is not working says, drawn inside it.
  const sign = (state, r) => {
    const n = (k) => f(k * r), d = {
      needs: `M0 ${n(-0.55)}V${n(0.12)}M0 ${n(0.5)}V${n(0.54)}`,
      error: `M${n(-0.36)} ${n(-0.36)}L${n(0.36)} ${n(0.36)}M${n(0.36)} ${n(-0.36)}L${n(-0.36)} ${n(0.36)}`,
      review: `M${n(-0.46)} ${n(0.04)}L${n(-0.12)} ${n(0.38)}L${n(0.48)} ${n(-0.34)}`,
      stopped: `M${n(-0.24)} ${n(-0.38)}V${n(0.38)}M${n(0.24)} ${n(-0.38)}V${n(0.38)}`,
    }[state];
    return d ? `<path class="sign" stroke-width="${f(Math.max(1.6, r * 0.2))}" d="${d}"/>` : "";
  };
  // Light left behind by whoever is working, pointing to the left. Only they have it.
  const trailShape = (r) => `<path class="wake" d="M0 ${f(-r * 0.82)}Q${f(-r * 1.5)} ${f(-r * 0.5)} ${f(-r * 3)} 0Q${f(-r * 1.5)} ${f(r * 0.5)} 0 ${f(r * 0.82)}Z"/>`;

  // Working: a bright moon, with its phase when it reports steps. Who needs the user is lit too; the others are dark.
  const moonShape = (w, r) => {
    const hot = attn(w), lit = w.state === "working" && w.steps ? phasePath(r, w.steps[0] / w.steps[1]) : "";
    const full = hot || (w.state === "working" && !w.steps);
    return `<circle r="${r}" class="${full ? "lit" : "dark"}"/>${lit ? `<path class="lit" d="${lit}"/>` : ""}<circle r="${r}" class="rim"/>${sign(w.state, r)}${frame(w.state, r)}`;
  };

  // Verifier: a probe. Its solar cells light up one by one, so it never borrows the moon's phase.
  const probeShape = (w, r) => {
    const on = w.state === "working", [rawDone, rawTotal] = (on && w.steps) || [on ? 6 : 0, 6];
    const total = rawTotal > 6 ? 6 : rawTotal;
    const done = rawTotal > 6
      ? (rawDone >= rawTotal ? total : rawDone <= 0 ? 0 : Math.max(1, Math.min(total - 1, Math.round((rawDone / rawTotal) * total))))
      : rawDone;
    const half = Math.ceil(total / 2), cw = f(r * 0.5), ch = f(r * 0.95), bw = f(r * 0.42);
    let cells = "";
    for (let i = 0; i < total; i++) {
      const left = i < half, k = left ? half - 1 - i : i - half;
      const x = left ? -bw - 3 - (k + 1) * cw : bw + 3 + k * cw;
      cells += `<rect class="${i < done ? "cell on" : "cell"}" x="${f(x)}" y="${f(-ch / 2)}" width="${cw}" height="${ch}"/>`;
    }
    const arm = f(bw + 3);
    return `<g transform="rotate(-24)"><path class="truss" d="M${-arm} 0H${arm}M0 ${f(-r * 0.6)}V${f(-r * 1.05)}"/>${cells}` +
      `<rect class="${attn(w) ? "bus lit" : "bus"}" x="${-bw}" y="${f(-r * 0.6)}" width="${2 * bw}" height="${f(r * 1.2)}"/>` +
      `<path class="truss" d="M${f(-r * 0.4)} ${f(-r * 1.3)}Q0 ${f(-r * 0.8)} ${f(r * 0.4)} ${f(-r * 1.3)}"/></g>${sign(w.state, r * 0.62)}${frame(w.state, r * 1.5)}`;
  };
  const shapeOf = (w, r) => (w.kind === "verificador" ? probeShape(w, r) : moonShape(w, r));
  // The same drawing for the list and the legend, where nothing moves: the light goes along.
  const iconOf = (w, r) => (w.state === "working" ? `<g transform="translate(${f(r * 0.7)} 0)">${trailShape(r)}${shapeOf(w, r)}</g>` : shapeOf(w, r));

  // Planets recall the real one (paint.js draws them).
  const PLANETS = ["Mercurio", "Venus", "Tierra", "Marte", "Júpiter", "Saturno", "Urano", "Neptuno"];
  let fadeId = 0;
  const closedStar = (x, y, r, t) =>
    `<g class="closed" transform="translate(${f(x)} ${f(y)})"><title>${t.name}, cerrada ${t.at}</title><path d="M0 ${-r}L${f(r * 0.17)} ${f(-r * 0.17)}L${r} 0L${f(r * 0.17)} ${f(r * 0.17)}L0 ${r}L${f(-r * 0.17)} ${f(r * 0.17)}L${-r} 0L${f(-r * 0.17)} ${f(-r * 0.17)}Z"/></g>`;

  // Every glow comes from --glow-alpha (see .glow in galaxy.css). Each one is a layer of its own, so its slow
  // breath costs a compositor step and not a repaint. With a moon it goes where the moon goes.
  const glow = (x, y, r, c, moon = null) => {
    const n = document.createElement("div");
    n.className = `glow glow-${c}`; n.style.cssText = `left:${f(x - r)}px;top:${f(y - r)}px;width:${f(2 * r)}px;height:${f(2 * r)}px`;
    halos.append(n);
    const e = { n, moon, key: moon ? `g:${moon.w._rawId}` : "g:star", since: -9 };
    M.glows.push(e);
    part(e.key, [x, y, r], ([X, Y, R]) => { if (!moon) n.style.transform = shift(X - x, Y - y, R / r); });
  };
  const shift = (x, y, k = 1) => (x || y || k !== 1 ? `translate(${f(x)}px,${f(y)}px)${k === 1 ? "" : ` scale(${k.toFixed(4)})`}` : "");
  // Everything with a place of its own that can glide to another one. rest: where it belongs; now: where it is seen;
  // put: how it gets there. Numbers are x, y and sizes, in pixels of the stage, or of its project p.
  const part = (key, rest, put, more = {}) => { const e = { key, rest, now: rest, put, ...more }; M.parts.push(e); return e; };
  const SHARED_DEFS = `<radialGradient id="sun-ball"><stop offset="0" class="sun-a"/><stop offset=".62" class="sun-b"/><stop offset="1" class="sun-c"/></radialGradient>
    <linearGradient id="wake"><stop offset="0" stop-color="var(--blue)" stop-opacity="0"/><stop offset="1" stop-color="var(--blue)" stop-opacity=".6"/></linearGradient>`;

  /* ── Pure HTML renderers (shared by browser and unit tests) ─────────── */
  const progress = (w) => (w.steps ? `${w.steps[0]}/${w.steps[1]}` : "");

  // One line that sums up the workers, in the order of the header. It names them, so it is not taken for the state of Central.
  const summary = (ws) => {
    const n = (s) => ws.filter((w) => w.state === s).length;
    const parts = [["needs", "te necesita", "te necesitan"], ["error", "con error", "con error"], ["working", "trabajando", "trabajando"], ["review", "terminó", "terminaron"], ["stopped", "frenó sin avisar", "frenaron sin avisar"]]
      .filter(([s]) => n(s)).map(([s, one, many]) => [n(s), n(s) === 1 ? one : many]);
    const list = parts.map((p) => p.join(" ")).join(", ");
    if (!ws.some((w) => w.state === "working" || attn(w))) return `nadie trabajando${list ? `, ${list}` : ""}`;
    const all = `${ws.length} ${ws.length === 1 ? "worker" : "workers"}`;
    return parts.length === 1 ? `${all} ${parts[0][1]}` : `${all}: ${list}`;
  };

  const renderTotalsHtml = (sc, closedCount) => {
    const ws = sc.workers, n = (s) => ws.filter((w) => w.state === s).length;
    const total = (s, one, many) => {
      const k = n(s); if (!k) return "";
      return `<button class="total st-${s}" data-jump="${s}">${mark(s)}<b>${k}</b> ${k === 1 ? one : many}</button>`;
    };
    return (
      total("needs", "te necesita", "te necesitan") +
      total("error", "con error", "con error") +
      total("working", "trabajando", "trabajando") +
      total("review", "terminó", "terminaron") +
      total("stopped", "frenó sin avisar", "frenaron sin avisar") +
      (ws.length ? "" : '<span class="total">Nadie trabajando</span>') +
      `<span class="total closed-total">${mark("closed")}<b>${closedCount}</b> cerradas hoy</span>`
    );
  };

  const renderFilterButtonsHtml = (ps) =>
    [["", "Todos"], ...ps.map((p) => [p.id, p.id])].map(([id, l]) => `<button data-filter="${id}">${l}</button>`).join("");

  const renderFilterOptionsHtml = (ps) =>
    [["", "Todos los proyectos"], ...ps.map((p) => [p.id, p.id])].map(([id, l]) => `<option value="${id}">${l}</option>`).join("");

  const renderPanelHtml = (w, sc, nowMs = Date.now(), opts = {}) => {
    const liveMode = Boolean(opts.isLive);
    const p = sc.projects.find((x) => (liveMode ? x._rawId === w._rawProject : x.id === w.project));
    const kids = sc.workers.filter((x) => (liveMode ? x._rawParent === w._rawId : x.parent === w.id));
    const reviewers = sc.workers.filter((x) => (liveMode ? x._rawReviews === w._rawId : x.reviews === w.id));
    const row = (k, v, cls = "") => (v ? `<div><dt>${k}</dt><dd class="${cls}">${v}</dd></div>` : "");
    const projectVal = w.project ? (p && p.planet ? `${w.project} <i>${p.planet}</i>` : w.project) : "";
    const runningVal = liveMode ? timeSince(w.createdAtMs, nowMs) : time(w.minutes);
    const waitingVal = liveMode
      ? (attn(w) && w.stateSinceMs != null ? `hace ${timeSince(w.stateSinceMs, nowMs)}` : "")
      : (w.waiting ? `hace ${time(w.waiting)}` : "");

    let actionHtml = "";
    if (!liveMode) {
      actionHtml = `<button class="primary" type="button">${icon("terminal", 20)} Abrir terminal</button>`;
    } else if (!opts.disconnected) {
      if (w.live) {
        const disabled = opts.opening ? " disabled" : "";
        actionHtml =
          `<button class="primary" type="button" data-open-terminal${disabled}>${icon("terminal", 20)} Abrir terminal</button>` +
          (opts.openError ? `<p class="p-error" role="alert">${escapeHtml(opts.openError)}</p>` : "");
      } else {
        actionHtml =
          `<button class="primary" type="button" disabled>${icon("terminal", 20)} Abrir terminal</button>` +
          `<p class="p-note">Sin terminal abierta.</p>`;
      }
    }

    return `
      <button class="ghost close" data-close aria-label="Cerrar detalle">${icon("close")}</button>
      <p class="p-kind">${hasOwn(KIND, w.kind) ? KIND[w.kind] : KIND.worker}${w.alias ? ` <i>${w.alias}</i>` : ""}</p>
      <h2 id="panel-title" tabindex="-1">${w.id}</h2>
      <p class="p-state st-${w.state}">${mark(w.state)} ${STATE[w.state].full || stateText(w)}</p>
      ${STATE[w.state].note ? `<p class="p-note">${STATE[w.state].note}</p>` : ""}
      ${w.reason ? `<p class="p-reason">${w.reason}</p>` : ""}
      <dl>
        ${row("Ahora", w.now)}
        ${row("Proyecto", projectVal)}
        ${row("Avance", w.steps ? `${progress(w)} pasos` : "No informa pasos")}
        ${row("En marcha", runningVal)}
        ${row("Te espera", waitingVal)}
        ${row("Depende de", w.parent, "mono")}
        ${row("Revisa a", w.reviews, "mono")}
        ${row("Revisado por", reviewers.map((x) => x.id).join(", "), "mono")}
        ${row("Dirige a", kids.map((x) => x.id).join(", "), "mono")}
        ${row("Rama", w.branch, "mono")}
      </dl>
      ${actionHtml}`;
  };

  // What every drawing means. `ship` is the drawing of one of the ships.
  const renderLegendHtml = (ship = "") => {
    const row = (drawing, name, text) => `<li><svg class="legend-art" viewBox="-25 -25 50 50" width="44" height="44" aria-hidden="true">${drawing}</svg><p><b>${name}</b> ${text}</p></li>`;
    const body = (state) => `<g class="st-${state}">${iconOf({ state, kind: "worker", steps: null }, 12)}</g>`;
    return `<button class="ghost close" type="button" data-legend-close aria-label="Cerrar la ayuda">${icon("close")}</button>
      <h2 id="legend-title" tabindex="-1">Qué significa cada dibujo</h2>
      <ul>${row(body("needs"), "Te necesita.", "Espera tu permiso, tu respuesta o que inicies sesión.")}
        ${row(body("error"), "Con error.", "Algo falló y no puede seguir.")}
        ${row(body("working"), "Trabajando.", "Es la única luna que se mueve y deja una estela.")}
        ${row(body("review"), "Terminó.", "Dejó su informe. Lo revisa la Central, vos no tenés que hacer nada.")}
        ${row(body("stopped"), "Frenó sin avisar.", "Se detuvo y no dejó informe. La Central se ocupa.")}
        ${row(`<g class="ship" transform="scale(1.35)">${ship}</g>`, "Naves.", "Llevan las lunas nuevas, traen los informes y retiran a los workers que se cierran.")}
        ${row('<g class="closed"><path d="M0 -12L2 -2L12 0L2 2L0 12L-2 2L-12 0L-2 -2Z"/></g>', "Estrellas.", "Tareas cerradas hoy.")}</ul>`;
  };

  const renderListHtml = (sc, nowMs = Date.now(), opts = {}) => {
    const liveMode = Boolean(opts.isLive);
    const rows = sorted(sc).map((w) => {
      const subParts = [];
      if (w.project) subParts.push(w.project);
      if (w.parent) subParts.push(`de ${w.parent}`);
      if (w.reviews) subParts.push(`revisa ${w.reviews}`);
      const subHtml = subParts.join(", ");
      const timeHtml = liveMode ? timeSince(w.createdAtMs, nowMs) : time(w.minutes);
      return `
      <button class="row st-${w.state}" data-open="${w.id}" data-project="${w.project}"${attn(w) ? " data-attn" : ""}>
        <svg class="row-body st-${w.state}" viewBox="-25 -25 50 50" width="44" height="44" aria-hidden="true">${iconOf(w, w.kind === "verificador" ? 10 : 12)}</svg>
        <span class="row-main"><span class="l-name"><span class="slug">${w.id}</span>${w.alias ? ` <i class="alias">${w.alias}</i>` : ""}</span>
          ${subHtml ? `<span class="row-sub">${subHtml}</span>` : ""}
          ${attn(w) && w.reason ? `<span class="l-reason">${w.reason}</span>` : ""}${STATE[w.state].note ? `<span class="row-sub">${STATE[w.state].note}</span>` : ""}</span>
        <span class="row-side"><span class="l-state">${mark(w.state)}<span>${stateText(w)}</span></span><span>${w.steps ? `<span class="num">${progress(w)}</span>` : ""}${timeHtml}</span></span>
      </button>`;
    }).join("");

    const quietList = liveMode ? sc.projects.filter((p) => !p.active) : sc.projects.filter((p) => p.hours > 0);
    const quiet = quietList.map((p) => {
      const agoHtml = liveMode
        ? (p.lastActivityMs != null ? `<span class="ago" data-ago-ms="${p.lastActivityMs}">${formatAgo(p.lastActivityMs, nowMs)}</span>` : "")
        : `<span class="ago">${p.ago}</span>`;
      return `<li data-project="${p.id}"><span class="slug">${p.id}</span>${p.planet ? ` <i class="alias">${p.planet}</i>` : ""}${agoHtml}</li>`;
    }).join("");

    const back = opts.back ? '<button class="back" type="button" data-map>Volver al mapa</button>' : "";
    const centralOpen = !liveMode || sc.central.open;
    const centralBody = centralOpen
      ? `<p class="c-state"><b>Central</b> ${sc.central.state}</p><p class="c-sum">${summary(sc.workers)}</p>${sc.central.order ? `<p class="c-order">“${sc.central.order}”${liveMode && sc.central.orderAtMs != null ? `<span class="c-ago" data-ago-ms="${sc.central.orderAtMs}">${formatAgo(sc.central.orderAtMs, nowMs)}</span>` : ""}</p>` : ""}`
      : `<p class="c-state c-off"><b>Central</b> no está abierta</p>`;

    return `<div class="list">${back}
      <section class="l-central"><svg width="28" height="28" viewBox="-14 -14 28 28" aria-hidden="true"><circle r="9" class="sun"/><circle r="13" class="corona"/></svg>
        <div>${centralBody}</div></section>
      ${rows ? `<section class="rows" aria-label="Workers">${rows}</section>` : '<p class="calm">Todo en calma.</p>'}
      ${sc.designs?.length ? `<section class="sleep designs"><h2>Diseños</h2><ul>${sc.designs.map((d) => `<li data-project="${d.project}">${designMarks([d])} <span class="slug">${d.project}</span></li>`).join("")}</ul></section>` : ""}
      ${quiet ? `<section class="sleep"><h2>Proyectos quietos</h2><ul>${quiet}</ul></section>` : ""}</div>`;
  };

  /* ── Page skeleton ──────────────────────────────────────────────────── */
  let page, root, notice, stage, svg, halos, world, labels, flights, panel, legend, lastFocus = null;
  // sim: simulated seconds of what never ends (projects sway, moons turn, the star spins); it slows down and stops.
  // T: real seconds of what begins and ends (glides, ships). A new drawing goes on from the same moment in both.
  let sim = 0, T = 0;
  const blank = () => ({ projects: [], moons: [], ships: [], spins: [], glows: [], parts: [], globes: [], stars: [], ghosts: [], origin: { x: 0, y: 0 } });
  let M = blank();

  const findRowById = (id) => [...labels.querySelectorAll("[data-open]")].find((n) => n.dataset.open === id) || null;

  const updateNotice = () => {
    if (IS_LIVE) document.title = liveTitle(S.disconnected);
    if (!notice) return;
    if (S.disconnected) {
      notice.className = "notice notice-err";
      notice.innerHTML = S.ended
        ? 'Esta ventana perdió la conexión para siempre. Corré <code>vesapa-galaxy map</code> de nuevo'
        : 'Sin conexión. Volvé a abrirla con <code>vesapa-galaxy map</code>';
      notice.hidden = false;
    } else if (S.sourceUnavailable) {
      notice.className = "notice notice-warn";
      notice.textContent = "Sin datos de hc por ahora. Reintentando…";
      notice.hidden = false;
    } else if (sky.error) {
      notice.className = "notice notice-warn";
      notice.textContent = sky.error;
      notice.hidden = false;
    } else if (scene().brokenDesigns?.length) {
      notice.className = "notice notice-warn";
      notice.innerHTML = `Diseño dañado, no se muestra: ${scene().brokenDesigns.join(", ")}`;
      notice.hidden = false;
    } else {
      notice.hidden = true;
      notice.textContent = "";
    }
  };

  const build = () => {
    if (IS_LIVE) document.title = liveTitle(S.disconnected);
    root = document.createElement("div");
    root.className = `app page-${page.id}${IS_LIVE ? " live" : ""}`;
    const mockFooter = IS_LIVE
      ? ""
      : `<footer class="mock" aria-label="Controles de la maqueta">
        <span class="mock-tag">maqueta</span>
        <span class="mock-group">${Object.entries(DATA.scenarios).map(([k, v]) => `<button data-scenario="${k}">${v.label}</button>`).join("")}</span>
        <span class="mock-group">${Object.entries(DATA.demo.acts).map(([k, l]) => `<button data-act="${k}">${l}</button>`).join("")}</span>
      </footer>`;
    root.innerHTML = `
      <header class="bar">
        <h1 class="brand">Galaxia</h1>
        <div class="totals" aria-live="polite"></div>
        <nav class="filter" aria-label="Filtrar por proyecto"></nav>
        <div class="dims" role="group" aria-label="Vista del mapa"><button type="button" data-view="2d" title="Ver el mapa en 2D">2D</button><button type="button" data-view="3d" title="Ver el mapa en 3D">3D</button></div>
        <button class="help" type="button" data-legend aria-expanded="false" aria-controls="legend" aria-label="Qué significa cada dibujo" title="Qué significa cada dibujo">?</button>
        <label class="filter-select"><span class="sr">Proyecto</span><select></select></label>
      </header>
      <div class="notice" role="status" aria-live="polite" hidden></div>
      <svg class="defs" width="0" height="0" aria-hidden="true"><defs>${SHARED_DEFS}</defs></svg>
      <main class="stage"><div class="halos" aria-hidden="true"></div><svg class="sky" aria-hidden="true"></svg><canvas class="flights" aria-hidden="true" hidden></canvas><div class="world" aria-hidden="true"></div><div class="labels"></div></main>
      <aside class="panel" role="dialog" aria-labelledby="panel-title" hidden></aside>
      <aside class="legend" id="legend" role="dialog" aria-labelledby="legend-title" hidden>${renderLegendHtml(page.ships ? page.ships[0].craft : "")}</aside>
      ${mockFooter}`;
    document.body.append(root);
    notice = root.querySelector(".notice");
    stage = root.querySelector(".stage"); svg = root.querySelector(".sky"); halos = root.querySelector(".halos");
    labels = root.querySelector(".labels"); world = root.querySelector(".world"); flights = root.querySelector(".flights"); panel = root.querySelector(".panel"); legend = root.querySelector(".legend");

    root.addEventListener("click", (e) => {
      const t = e.target.closest("[data-scenario],[data-act],[data-open],[data-filter],[data-jump],[data-close],[data-open-terminal],[data-more],[data-map],[data-view],[data-legend],[data-legend-close]");
      if (!legend.hidden && !e.target.closest(".legend") && !(t && "legend" in t.dataset)) toggleLegend(false, false);
      if (!t) return;
      if ("legend" in t.dataset) { toggleLegend(legend.hidden); return; }
      if ("legendClose" in t.dataset) { toggleLegend(false); return; }
      if (t.dataset.scenario && !IS_LIVE) { S.scenario = t.dataset.scenario; S.filter = ""; S.liveScene = null; demo = null; close(); sim = 0; placed = false; turnsOf.clear(); drifts.clear(); homes.clear(); page.forget?.(); render(); }
      else if (t.dataset.act) { demo = DATA.demo.act(demoState(), t.dataset.act); receive(demo); }
      else if (t.hasAttribute("data-open-terminal")) { openTerminal(); }
      else if (t.dataset.view) chooseSky(t.dataset.view === "3d");
      else if ("more" in t.dataset) { S.asList = true; S.filter = t.dataset.more; render(); labels.querySelector("[data-map]")?.focus(); }
      else if ("map" in t.dataset) { const id = S.filter; S.asList = false; S.filter = ""; render(); [...stage.querySelectorAll("[data-more]")].find((n) => n.dataset.more === id)?.focus(); }
      else if (t.dataset.open) open(t.dataset.open);
      else if (t.dataset.jump) jump(t.dataset.jump);
      else if ("filter" in t.dataset) filterBy(t.dataset.filter);
      else close();
    });
    // Pointing at a label or at its moon lights up both and the line between them.
    const pair = (e) => {
      const n = e.type === "pointerout" ? null : e.target.closest?.("[data-open]"), id = n && n.dataset.open;
      M.moons.forEach((m) => [m.el, m.tie, m.label].forEach((x) => x.classList.toggle("paired", m.w._rawId === id)));
    };
    ["pointerover", "pointerout", "focusin"].forEach((k) => stage.addEventListener(k, pair));
    root.querySelector("select").addEventListener("change", (e) => filterBy(e.target.value));
    addEventListener("keydown", (e) => {
      if (e.key === "Escape") { if (!legend.hidden) toggleLegend(false); else if (inSpace()) sky.space.back(); else close(); return; }
      const way = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
      if (!way || !inSpace() || paused || e.defaultPrevented || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || e.target.closest?.("select, input, textarea")) return;
      e.preventDefault(); sky.space.step(way);
    });
  };
  // The next worker in a state, after the one whose detail is open.
  const jump = (state) => {
    const list = scene().workers.filter((w) => w.state === state);
    if (list.length) open(list[(list.findIndex((w) => w._rawId === S.selected) + 1) % list.length]._rawId);
  };
  const filterBy = (id) => { if (inSpace()) sky.space.travel(id); else { S.filter = id; applyFilter(); } };

  const toggleLegend = (show, refocus = true) => {
    const button = root.querySelector("[data-legend]");
    legend.hidden = !show; button.setAttribute("aria-expanded", String(show));
    if (show) legend.querySelector("h2").focus({ preventScroll: true }); else if (refocus) button.focus({ preventScroll: true });
  };

  const chrome = () => {
    const sc = scene();
    const closedCount = live() ? countClosedToday(sc.closed, Date.now()) : DATA.closedToday.length;
    root.querySelector(".totals").innerHTML = renderTotalsHtml(sc, closedCount);
    const ps = sc.projects;
    if (live() && S.filter && !ps.some((p) => p._rawId === S.filter)) S.filter = "";
    root.querySelector(".filter").innerHTML = renderFilterButtonsHtml(ps);
    root.querySelector("select").innerHTML = renderFilterOptionsHtml(ps);
    fitDims();
    if (!IS_LIVE) {
      root.querySelectorAll("[data-scenario]").forEach((b) => b.setAttribute("aria-pressed", b.dataset.scenario === S.scenario));
      root.querySelectorAll("[data-act]").forEach((b) => { b.disabled = !DATA.demo.can(demoState(), b.dataset.act); });
      const q = new URLSearchParams(params); q.set("escenario", S.scenario);
      try { history.replaceState(null, "", `?${q}`); } catch (_) { /* file:// may refuse it */ }
    }
  };

  // The demo answers like the server does, with a whole new state each time.
  let demo = null;
  const demoState = () => demo || (demo = DATA.demo.state(scene(), DATA.closedToday));

  // A filter makes other projects recede, but it never hides someone who needs the user.
  const applyFilter = () => {
    root.querySelectorAll("[data-filter]").forEach((b) => b.setAttribute("aria-pressed", b.dataset.filter === S.filter));
    root.querySelector("select").value = S.filter;
    root.querySelectorAll("[data-project]").forEach((n) =>
      n.classList.toggle("off", !!S.filter && n.dataset.project !== S.filter && !n.hasAttribute("data-attn")));
  };

  /* ── Worker detail ──────────────────────────────────────────────────── */
  const renderSelectedPanel = () => {
    if (!S.selected) return;
    const w = byId(S.selected);
    if (!w) { hideDetail(); return; }
    panel.innerHTML = renderPanelHtml(w, scene(), Date.now(), {
      isLive: live(),
      disconnected: S.disconnected,
      openError: S.openError,
      opening: S.opening,
    });
  };

  // In the 3D sky the detail is part of where the camera is: it opens on the way there, and closes on the way back.
  const open = (id) => { if (inSpace()) sky.space.visit(id); else showDetail(id); };
  const close = () => { if (inSpace()) sky.space.leave(); else hideDetail(); };
  const showDetail = (id) => {
    const w = byId(id); if (!w) return;
    if (panel.hidden) lastFocus = document.activeElement;
    if (S.selected !== id) { S.openError = ""; S.opening = false; }
    S.selected = id;
    renderSelectedPanel();
    panel.hidden = false;
    dock();
    if (root.dataset.mode === "small") {
      const row = findRowById(id);
      if (row) row.scrollIntoView({ block: "start" });
    }
    markSelected();
    panel.querySelector("h2").focus({ preventScroll: true });
  };

  // A request to the server with a time limit, body included: one that never answers must not leave
  // the button dead. It rejects with an AbortError when the time is up.
  const OPEN_TIMEOUT_MS = 20000; // more than the server's own limits for herdr-app and hyprctl
  const postJson = async (url, payload, ms, fetchFn = fetch) => {
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), ms);
    try {
      const res = await fetchFn(url, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload),
        signal: ctl.signal,
      });
      let body = null;
      try { body = await res.json(); } catch (err) { if (err && err.name === "AbortError") throw err; }
      return { ok: res.ok, body };
    } finally {
      clearTimeout(timer);
    }
  };

  const openTerminal = async () => {
    if (!IS_LIVE || S.disconnected || S.opening || !S.selected) return;
    const w = byId(S.selected);
    if (!w || !w.live) return;
    S.opening = true;
    S.openError = "";
    renderSelectedPanel();
    const slug = w._rawId;
    try {
      const { ok, body } = await postJson("/open", { slug }, OPEN_TIMEOUT_MS);
      if (!ok || !body || !body.ok) {
        S.openError = (body && typeof body.error === "string" && body.error) || "No se pudo abrir la terminal.";
      }
    } catch (err) {
      S.openError = err && err.name === "AbortError" ? "El servidor no respondió a tiempo." : "No se pudo conectar con el servidor.";
    } finally {
      S.opening = false;
      if (S.selected === slug && !panel.hidden) {
        const hadBtnFocus = document.activeElement && panel.contains(document.activeElement);
        renderSelectedPanel();
        if (hadBtnFocus) {
          const btn = panel.querySelector("[data-open-terminal]") || panel.querySelector("#panel-title");
          if (btn) btn.focus({ preventScroll: true });
        }
      }
    }
  };

  // The detail takes the corner that covers the least: never the selected worker, nor another one that needs the user.
  const dock = () => {
    if (root.dataset.mode !== "wide") { delete panel.dataset.corner; return; }
    if (root.dataset.sky === "3d") { panel.dataset.corner = "top left"; return; } // the camera makes room for it there
    const cost = (corner) => {
      panel.dataset.corner = corner;
      const b = panel.getBoundingClientRect();
      return [...stage.querySelectorAll(".label, .body, .margin .note")].reduce((sum, n) => {
        const r = n.getBoundingClientRect();
        if (r.left > b.right || r.right < b.left || r.top > b.bottom || r.bottom < b.top) return sum;
        return sum + ((n.dataset.open || n.dataset.body) === S.selected ? 100 : n.hasAttribute("data-attn") ? 20 : n.classList.contains("quiet") ? 1 : 3);
      }, 0);
    };
    const best = ["top right", "top left", "bottom right", "bottom left"].map((k) => [cost(k), k]).sort((a, b) => a[0] - b[0])[0];
    panel.dataset.corner = best[1];
  };
  const hideDetail = () => {
    if (panel.hidden) return;
    const id = S.selected;
    panel.hidden = true; S.selected = null; S.openError = ""; S.opening = false; markSelected();
    const back = lastFocus && lastFocus.isConnected ? lastFocus : findRowById(id);
    if (back) back.focus({ preventScroll: true });
  };
  const markSelected = () => root.querySelectorAll("[data-open],[data-body]").forEach((n) =>
    n.classList.toggle("selected", !!S.selected && (n.dataset.open || n.dataset.body) === S.selected));

  /* ── Map labels ─────────────────────────────────────────────────────── */
  const workerLabel = (w) => `
    <span class="l-name"><span class="slug">${w.id}</span>${w.alias ? ` <i class="alias">${w.alias}</i>` : ""}</span>
    <span class="l-state">${mark(w.state)}<span>${stateText(w)}</span>${w.steps && w.state !== "review" ? `<span class="num">${progress(w)}</span>` : ""}${timeSince(w.createdAtMs)}</span>
    ${attn(w) && w.reason ? `<span class="l-reason">${w.reason}</span>` : ""}`;
  const agoSpan = (ms, text) => (ms != null ? `<span data-ago-ms="${ms}">${formatAgo(ms)}</span>` : `<span>${text}</span>`);
  const planetLabel = (p, n) =>
    `<span class="p-name">${p.id}</span><span class="p-meta">${p.planet ? `<i class="alias">${p.planet}</i>` : ""}${n ? `<span>${n} ${n === 1 ? "worker" : "workers"}</span>` : agoSpan(p.lastActivityMs, p.ago)}</span>${designMarks(p.designs)}`;
  const designMarks = (designs) => (designs || []).map((d) => `<button class="p-design${d.wait ? " wait" : ""}" type="button" data-design="${d.id}">${d.id}</button>`).join("");
  const beltLabel = (n) => `<span class="p-name">Cinturón de asteroides</span><span class="p-meta"><span>${n} ${n === 1 ? "proyecto" : "proyectos"}</span></span>`;
  const dockLabel = (n) => (n > 1 ? `${n} terminaron` : "terminó");
  const moreLabel = (n) => `<span class="l-name">+${n} más</span>`;
  const centralLabel = (c, ws) => `<span class="c-name">Central</span><span class="c-state">${c.state}</span><span class="c-sum">${summary(ws).replace(/(\d) /g, "$1\u00a0")}</span>${c.order ? `<span class="c-order">“${c.order}”</span>${c.ago ? `<span class="c-ago">tu última orden, ${agoSpan(c.orderAtMs, c.ago)}</span>` : ""}` : ""}`;
  // The workers of one planet that get a label and a moon: the ones that matter most, in the order of the list.
  const shown = (ws) => sorted({ workers: ws }).slice(0, LAYOUT.SHOWN);
  // A scene as the 3D sky takes it: each project also says its orbit and which of its workers get a moon.
  const skyScene = (sc) => ({ ...sc, projects: sc.projects.map((p) => ({ ...p, band: band(p), moons: shown(sc.workers.filter((w) => w._rawProject === p._rawId)).map((w) => w._rawId) })) });

  // The last order takes two lines at most; the whole text stays in its tooltip.
  const ORDER_LINES = 2;
  const cutOrder = (n) => {
    const q = n.querySelector(".c-order"); if (!q) return;
    const full = q.textContent.slice(1, -1), limit = ORDER_LINES * parseFloat(getComputedStyle(q).lineHeight) + 2;
    if (q.offsetHeight <= limit) return;
    let lo = 0, hi = full.length;
    while (hi - lo > 1) {
      const mid = (lo + hi) >> 1; q.textContent = `“${full.slice(0, mid)}…”`;
      if (q.offsetHeight <= limit) lo = mid; else hi = mid;
    }
    q.textContent = `“${full.slice(0, lo).replace(/\s+\S*$/, "").replace(/[\s.,;:…]+$/, "")}…”`;
    q.title = full;
  };

  /* side: l, r = beside the point, growing down; b = centered below. Positions are relative to the project p, if any. */
  const place = (html, x, y, gap, side, o = {}) => {
    const n = document.createElement(o.open || o.jump || "more" in o ? "button" : "div");
    n.className = `label ${o.cls || ""} side-${side}`;
    n.innerHTML = html;
    if (o.open) n.dataset.open = o.open;
    if (o.jump) n.dataset.jump = o.jump;
    if ("more" in o) n.dataset.more = o.more;
    if (o.project) n.dataset.project = o.project;
    if (o.attn) n.dataset.attn = "";
    const ax = Math.round(side === "r" ? x + gap : side === "l" ? x - gap : x), ay = Math.round(side === "b" ? y + gap : y - 24), st = n.style;
    if (side === "l") st.right = `${-ax}px`; else st.left = `${ax}px`;
    const own = side === "b" ? "translateX(-50%) " : "";
    st.top = `${ay}px`; st.transform = own; st.transformOrigin = { r: "0 0", l: "100% 0", b: "50% 0" }[side];
    (o.p ? o.p.lg : labels).append(n);
    cutOrder(n);
    const e = part(o.key || `w:${o.open}`, [ax, ay, 1], ([X, Y, size]) => { st.transform = `translate(${f(X - ax)}px,${f(Y - ay)}px) ${own}scale(${(size / e.rest[2]).toFixed(4)})`; }, { n, p: o.p, side });
    n.spot = e;
    return n;
  };
  const group = (parent, cls) => { const n = document.createElement("div"); n.className = cls; parent.append(n); return n; };
  // A drawing centered on its own origin, so moving it is only a transform.
  const sprite = (parent, html, k, cls, data = {}) => {
    parent.insertAdjacentHTML("beforeend", `<svg class="${cls}" width="${f(2 * k)}" height="${f(2 * k)}" viewBox="${-k} ${-k} ${2 * k} ${2 * k}" style="left:${-k}px;top:${-k}px">${html}</svg>`);
    Object.assign(parent.lastElementChild.dataset, data);
    return parent.lastElementChild;
  };

  /* ── Projects ───────────────────────────────────────────────────────── */
  const FLAT = LAYOUT ? LAYOUT.FLAT : 0.6;
  const TURN = { lider: 260, worker: 200, child: 130, verificador: 100 }; // seconds for a full turn

  /* Draws a project. Its moons turn around it; their labels do not: each one keeps a fixed place beside the
     planet, tied to its moon by a hairline. That is what keeps every label readable and apart at any moment.
     at(s) = point of the project when it drifted s pixels along its orbit.
     spec comes from GalaxyLayout.system: spec.order = workers to draw, hosts first; spec.moons.get(id) =
     { r: orbit radius, a: resting angle, host, slot: [x, y], side } in units of c.u, or { at: [x, y] } instead of
     r and a for a moon that rests outside the sweep of the others. */
  const cluster = (c, p, at, spec) => {
    const id = p._rawId, ws = spec.order, u = c.u, n = c.workers.filter((w) => w._rawProject === id).length;
    const R = f(u * LAYOUT.planetRadius(ws.length)), amp = ws.length ? DRIFT * u : 0;
    const hot = ws.some(attn), led = ws.some((w) => w.kind === "lider");
    const drift = driftOf(id, hot), P = at(hot ? amp * drift.held : 0);
    const el = group(world, "cl"), lg = group(labels, `lg${c.big ? " big" : ""}`);
    const project = { id, planet: p.planet, sweep: 0, at, P, R, r: R, now: P, el, lg, hot, active: ws.length > 0, amp: hot ? 0 : amp, phase: drift.phase };
    M.projects.push(project);
    const data = (w) => ({ project: id, ...(w ? { body: w._rawId, open: w._rawId } : {}), ...(w ? attn(w) : hot) ? { attn: "" } : {} });
    const models = new Map();
    let orbits = "", reachX = 0;
    ws.forEach((w) => {
      const m = spec.moons.get(w._rawId), host = models.get(m.host), probe = w.kind === "verificador";
      const r = f(u * LAYOUT.bodyRadius(w, !!host));
      const rest = w.state !== "working" || ws.some((k) => spec.moons.get(k._rawId).host === w._rawId && attn(k)); // a leader waits with its blocked worker
      const rx = (m.r || 0) * u;
      // Moons around the same planet share one pace, so they keep their distance.
      const kind = host ? (probe ? "verificador" : "child") : led ? "lider" : "worker";
      const speed = rest ? 0 : (2 * Math.PI) / TURN[kind];
      const a = turnOf(w._rawId, rad(m.a || 0), speed);
      const mo = { w, host, project, u, r, rx, ry: rx * FLAT, a, speed, fixed: m.at && { x: m.at[0] * u, y: m.at[1] * u } };
      if (attn(w)) { // it stays where its glow is
        const h = !host ? { x: 0, y: 0 } : host.fixed || { x: Math.cos(host.a) * host.rx, y: Math.sin(host.a) * host.ry }, own = mo.fixed || { x: Math.cos(a) * mo.rx, y: Math.sin(a) * mo.ry };
        glow(P.x + h.x + own.x, P.y + h.y + own.y, r * 5.5, w.state === "error" ? "love" : "gold", mo);
      }
      if (!host && rx) orbits += `<path class="orbit local" data-of="${ws.indexOf(w)}" d="${arc(rx)}"/>`;
      if (!host && rx) reachX = Math.max(reachX, rx);
      if (mo.fixed) { // only the stretch of its wide orbit where it rests
        const left = mo.fixed.x < 0 ? -1 : 1, ox = Math.hypot(mo.fixed.x, mo.fixed.y / FLAT), at0 = (d) => `${f(left * ox * Math.cos(rad(d)))} ${f(ox * FLAT * Math.sin(rad(d)))}`;
        const fade = `fade${fadeId++}`, from = left * ox * Math.cos(rad(98));
        orbits += `<linearGradient id="${fade}" gradientUnits="userSpaceOnUse" x1="${f(from)}" y1="0" x2="${f(mo.fixed.x)}" y2="0"><stop offset="0" stop-color="var(--muted)" stop-opacity="0"/><stop offset="1" stop-color="var(--muted)"/></linearGradient>` +
          `<path class="orbit local" data-of="${ws.indexOf(w)}" style="stroke:url(#${fade})" d="M${at0(-98)}A${f(ox)} ${f(ox * FLAT)} 0 0 ${left > 0 ? 1 : 0} ${at0(-60)}"/>`;
      }
      if (host) { host.el.insertAdjacentHTML("afterbegin", `<path class="orbit local" d="${arc(rx)}"/>`); mo.arc = host.el.firstElementChild; }
      const k = Math.ceil(reach(w, probe ? r * 1.5 : r) + 4);
      mo.el = sprite(el, `<g class="shape">${shapeOf(w, r)}</g>`, k, `body moon st-${w.state}`, data(w)); mo.shape = mo.el.querySelector(".shape");
      if (w.state === "working") mo.wake = sprite(el, trailShape(r * (probe ? 0.8 : 1)), Math.ceil(r * 3), "wake-layer", { project: id });
      const side = m.side, sx = m.slot[0] * u, sy = m.slot[1] * u;
      mo.label = place(workerLabel(w), sx, sy, 8, side, { open: w._rawId, project: id, attn: attn(w), cls: `worker st-${w.state}`, p: project });
      mo.tie = group(el, `tie st-${w.state}`); mo.tie.dataset.project = id; if (attn(w)) mo.tie.dataset.attn = "";
      mo.slot = { x: sx, y: sy - 12 }; mo.edge = reach(w, probe ? r * 1.2 : r) + 2;
      mo.lit = attn(w) ? 0.8 : c.alert ? 0.2 : 0.45; // strength of the hairline
      if (ws.length === 1) project.side = Math.sign(sx);
      models.set(w._rawId, mo); M.moons.push(mo);
    });
    project.sweep = Math.max(0, spec.sweep * u - reachX); // how far the moons reach beyond the orbit
    if (orbits) {
      const k = Math.ceil(reachX + 2); project.orbits = sprite(el, orbits, k, "orbits", { project: id }); if (hot) project.orbits.dataset.attn = "";
      project.orbits.querySelectorAll("[data-of]").forEach((x) => { models.get(ws[x.dataset.of]._rawId).arc = x; });
    }
    project.body = globe(id, p.planet, project, `body planet ${ws.length ? "" : "quiet"}`, data());
    if (spec.more) place(moreLabel(n - ws.length), spec.more.slot[0] * u, spec.more.slot[1] * u, 8, spec.more.side, { more: id, project: id, cls: "more", key: `more:${id}`, p: project });
    project.name = place(planetLabel(p, n), 0, spec.name * u, 8, "b", { project: id, attn: hot, cls: `planet ${ws.length ? "" : "quiet"}`, key: `name:${id}`, p: project });
  };
  // A moon orbit, whole or only a stretch that starts at an angle and goes the way the moons turn.
  const arc = (rx, from = 0, sweep = 2 * Math.PI) => {
    const at = (a) => `${f(rx * Math.cos(a))} ${f(rx * FLAT * Math.sin(a))}`, r = `A${f(rx)} ${f(rx * FLAT)} 0 0 0`;
    return sweep <= 0 ? "" : `M${at(from)}${r} ${at(from - sweep / 2)}${r} ${at(from - sweep)}`;
  };
  // Quiet projects without a planet, all together: a few small rocks and how many projects they stand for.
  const belt = (c, P, n) => {
    const el = group(world, "cl"), lg = group(labels, "lg"), u = c.u, own = { now: P, lg };
    M.belt = { el, lg };
    part("belt", [P.x, P.y], ([x, y]) => { own.now = { x, y }; [el, lg].forEach((k) => { k.style.transform = `translate(${f(x)}px,${f(y)}px)`; }); }).put([P.x, P.y]);
    [[14, -6, 7], [-12, 5, 6], [-36, -8, 8], [40, 8, 6], [-60, 7, 5], [64, -3, 5], [0, -14, 4]].slice(0, Math.max(3, n)).forEach(([x, y, r], i) => {
      const rock = globe(`belt ${i}`, "", { el, R: f(r * u), r: f(r * u), get now() { return own.now; } }, "body planet quiet");
      rock.style.transform = `translate(${f(x * u)}px,${f(y * u)}px)`;
    });
    place(beltLabel(n), 0, 18 * u, 8, "b", { more: "", cls: "planet quiet", key: "belt name", p: own });
  };

  /* ── Planets in motion ──────────────────────────────────────────────── */
  // Each planet has a small canvas of its own. How much it has turned, and how awake it is, survive every drawing.
  const spins = new Map();
  const globe = (id, planet, p, cls, data = {}) => {
    const k = Math.ceil(p.R * 1.1 + 2), n = group(p.el, cls), canvas = document.createElement("canvas");
    n.style.cssText = `left:${-k}px;top:${-k}px;width:${2 * k}px;height:${2 * k}px`; Object.assign(n.dataset, data); n.append(canvas);
    if (!spins.has(id)) spins.set(id, { ph: spins.size * 1.7, life: p.active ? 1 : 0 });
    M.globes.push({ planet, p, k, canvas, g: canvas.getContext("2d"), spin: spins.get(id) });
    return n;
  };
  const ASLEEP = 0.15, SEEN = 0.6; // pace of a quiet planet, and the pixels its surface has to move before it is painted again
  const turnGlobes = (dt) => M.globes.forEach((o) => {
    const { p, spin, planet } = o, star = M.sky.star, sun = Math.atan2(star.y - p.now.y, star.x - p.now.x), R = p.r;
    spin.life += ((p.active ? 1 : 0) - spin.life) * Math.min(1, dt * 1.2);
    spin.ph += dt * steady * PAINT.rateOf(planet) * (ASLEEP + (1 - ASLEEP) * spin.life);
    if (o.R && Math.abs(spin.ph - o.ph) * R < SEEN && Math.abs(R - o.R) < 0.25 && Math.abs(MOTION.near(sun - o.sun)) < 0.04) return;
    Object.assign(o, { R, sun, ph: spin.ph });
    const dpr = Math.min(2, devicePixelRatio || 1), half = Math.ceil((PAINT.extentOf(planet) * Math.max(R, p.R) + 2) / 8) * 8; // in steps, so a planet that grows does not ask for a new canvas each time
    if (half !== o.half) { o.half = half; o.canvas.width = o.canvas.height = 2 * half * dpr; o.canvas.style.cssText = `left:${o.k - half}px;top:${o.k - half}px;width:${2 * half}px;height:${2 * half}px`; }
    o.g.setTransform(dpr, 0, 0, dpr, half * dpr, half * dpr); o.g.clearRect(-half, -half, 2 * half, 2 * half);
    PAINT.planet(o.g, planet, R, sun, spin.ph);
  });

  // Projects sway a little along their orbit. Whoever needs the user stays where it was, and goes on from there later.
  const DRIFT = 13, SWAY = (2 * Math.PI) / 170, drifts = new Map();
  const driftOf = (id, hot) => {
    const d = drifts.get(id) || { phase: drifts.size * 2.1, held: null };
    if (hot && d.held === null) d.held = Math.sin(sim * SWAY + d.phase);
    if (!hot && d.held !== null) { d.phase = Math.asin(d.held) - sim * SWAY; d.held = null; }
    drifts.set(id, d);
    return d;
  };
  // Angle of a moon at second 0. When its pace changes it goes on from where it is, so it never jumps.
  const turnsOf = new Map();
  const turnOf = (id, rest, speed) => {
    const was = turnsOf.get(id), a = was ? was.a + (speed - was.speed) * sim : rest + speed * sim;
    turnsOf.set(id, { a, speed });
    return a;
  };

  /* ── Ships ──────────────────────────────────────────────────────────── */
  // They fly for what happened between two states (see errandsBetween): they drop new moons, pick up closed ones, take an
  // order or bring a report. One ship waits at the planet of whoever needs the user, and one at Central while there is
  // something to review.
  /* What both skies share. The trip of an errand around the planet P: drop and pick are the moons it comes for, others whoever it
   * has something for, and any is one of its moons when there is nobody else. All of them with their place as above() gives it. */
  const tripOf = (job, { S, gate, P, u, dock, texts, drop, pick, others, any }) => {
    const visit = [...drop, ...pick], list = visit.length ? visit : others.length ? others : any;
    if (!list.length) return null;
    const rs = list.map((m) => m.r).sort((x, y) => x - y), back = pick.length && !drop.length, only = !visit.length && !job.order.length, home = job.review ? dock : null;
    const way = MOTION.route({
      S, gate, P, u, n: Math.max(1, visit.length), texts, home, from: only ? list[0].a : null,
      r0: only ? list[0].r : back ? rs.at(-1) : rs[0], r1: only ? list[0].r : back ? rs[0] : rs.at(-1),
    });
    const meet = MOTION.meetings(way, visit), of = (some) => new Map(some.map((m) => [m.id, meet.get(m.id)]));
    return { ...way, drop: of(drop), pick: of(pick), only, home };
  };
  // Whether every report that waits at Central is still on its way, and when the last one lands.
  const reportsComing = (air, count, now) => {
    const on = air.filter((t) => t.review && now < t.t + t.end);
    return { coming: on.length > 0 && on.reduce((n, t) => n + t.reports, 0) >= count, land: Math.max(...on.map((t) => t.t + t.end)) };
  };
  // How much of a star of today is lit, from 0 to 1: one that is on its way lights up when it gets there.
  const starLit = (traffic, id, now) => { const e = traffic.rise.get(id); return !e ? 1 : MOTION.clamp(e.trip || traffic.go.get(id)?.star ? (now - e.at - 0.95) / 0.15 : now - e.at); };

  const traffic = MOTION && MOTION.traffic(), SIZE = 1.35; // SIZE: pixels of a ship per unit of its drawing
  let trips = 0, lastReport = null;
  const hulls = new Set(), berths = new Map(); // ships in the air, and which one waits at each place
  const hull = (model, cls, data = {}) => sprite(world, `<g transform="scale(${f(SIZE * M.sky.su)})">${page.ships[model].craft}</g>`, Math.ceil(64 * M.sky.su), `ship ${cls}`, data);
  const nextShip = () => trips++ % page.ships.length;
  const ships = (c) => {
    const hot = M.projects.filter((p) => p.hot), reviews = c.workers.filter((w) => w.state === "review");
    [...berths.keys()].forEach((k) => { if (k === "dock" ? !reviews.length : !hot.some((p) => p.id === k)) berths.delete(k); });
    const berth = (k, model = nextShip) => { if (!berths.has(k)) berths.set(k, model()); return berths.get(k); };
    hot.forEach((p) => M.ships.push({ key: `held:${p.id}`, p, el: hull(berth(p.id), "held", { project: p.id }) }));
    if (!reviews.length) return;
    const d = c.dock(), ring = sprite(world, `<circle class="frame" r="${f(26 * c.su)}"/>`, Math.ceil(29 * c.su), "dock-ring st-review");
    const dock = M.dock = { x: d.x, y: d.y, count: reviews.length, ring, el: hull(berth("dock", () => lastReport ?? nextShip()), "docked") };
    dock.label = place(dockLabel(reviews.length), d.x, d.y + 12, 31 * c.su, d.side || "l", { jump: "review", cls: "dock-label", key: "dock name" });
    part("dock", [d.x, d.y], ([x, y]) => { ring.style.transform = shift(x, y); dock.el.style.transform = `translate(${f(x)}px,${f(y)}px) rotate(-90deg)`; }, { n: ring }).put([d.x, d.y]);
    M.ships.push({ key: "docked", el: dock.el });
  };
  // Parked under its planet, or across from its stopped moon when the name is right below.
  const park = ({ p, el }) => {
    const stop = p.r * (p.planet === "Saturno" ? 1.2 : 1) + 26 * M.sky.su, beside = M.sky.mini && p.side;
    el.style.transform = `translate(${f(p.now.x - (beside ? p.side * stop : 0))}px,${f(p.now.y + (beside ? 0 : stop))}px) rotate(-90deg)`;
  };
  // Where a ship is x seconds after it left. If its planet or the star had to move meanwhile, its way moves with them.
  const where = (trip, x) => {
    const c = trip.at(x), k = trip.bend ? MOTION.smooth(MOTION.clamp((T - trip.bend.t) / GLIDE)) : 0;
    if (!trip.bend) return c;
    const { a, b } = trip.bend, by = [0, 1, 2, 3].map((i) => MOTION.mix(a[i], b[i], k));
    trip.by = by;
    return { ...c, x: c.x + c.hold * by[0] + (1 - c.hold) * by[2], y: c.y + c.hold * by[1] + (1 - c.hold) * by[3] };
  };
  // Plans the trip of an errand over the new drawing. parked: the planets stay where they are until the ship leaves.
  const fly = (old, texts) => (job, parked) => {
    const p = M.projects.find((x) => x.id === job.project), b = old.projects.find((x) => x.id === job.project), was = new Map(old.moons.map((m) => [m.w._rawId, m]));
    const P = b && (parked || !p) ? { x: b.now.x + old.dx, y: b.now.y + old.dy } : p && p.now;
    if (!P) return null;
    const spot = (m) => ({ id: m.w._rawId, ...MOTION.above(m.gx ?? m.bx, m.gy ?? m.by) }), here = (ids) => M.moons.filter((m) => ids.includes(m.w._rawId)).map((m) => ({ id: m.w._rawId, ...MOTION.above(m.bx, m.by) }));
    const drop = here(job.drop), pick = job.pick.filter((id) => was.has(id)).map((id) => spot(was.get(id))), others = here([...job.order, ...job.report]);
    const { star, su } = M.sky, any = here(M.moons.filter((m) => m.project === p).map((m) => m.w._rawId)).slice(0, 1);
    const way = tripOf(job, { S: star, gate: star.r * 1.1, P, u: su, dock: M.sky.dock(), texts, drop, pick, others, any });
    if (!way) return null;
    const model = nextShip(); if (job.review) lastReport = model;
    const trip = { ...way, S: { ...star }, z: SIZE * su, engines: page.ships[model].engines, el: hull(model, "event") };
    hulls.add(trip);
    return trip;
  };

  /* ── From the last drawing to the new one ───────────────────────────── */
  /* A new state is drawn at once where everything belongs. Then each thing starts from where it was seen and glides to its
   * place: every distance, size and color fades with the same curve, so whatever belongs together stays together. */
  const GLIDE = 1.7, SOON = 0.6, quiet = () => !MOTION || calm.matches || document.hidden || paused || pickMode() === "small";
  let glide = null, fades = [], leaving = [], bare = false; // bare: while drawing and measuring, everything is where it belongs
  const leftover = () => (glide && !bare ? 1 - MOTION.smooth(MOTION.clamp((T - glide.t) / GLIDE)) : 0);
  // Everything whose strength or color may change between two drawings.
  const faces = () => [
    ...M.parts.filter((e) => e.n).flatMap((e) => [{ key: e.key, n: e.n, own: !!e.n.dataset.open }, ...[...e.n.querySelectorAll("[class]")].map((n) => { const cls = n.getAttribute("class").split(" ")[0]; return { key: `${e.key}.${cls}`, n, text: e.n, cls }; })]),
    ...M.projects.flatMap((p) => [{ key: `b:${p.id}`, n: p.body }, ...(p.orbits ? [{ key: `o:${p.id}`, n: p.orbits, own: true }] : [])]),
    ...M.moons.map((m) => ({ key: `m:${m.w._rawId}`, n: m.el, own: true, ink: true })), ...M.ships.map((s) => ({ key: s.key, n: s.el })),
    ...(M.belt ? [...M.belt.el.children].map((n, i) => ({ key: `rock:${i}`, n })) : []), ...M.spins.map((s, i) => ({ key: `s:${i}`, n: s.el })), ...[...svg.querySelectorAll(".closed-sky")].map((n) => ({ key: "stars", n, own: true })),
  ];
  const look = (n) => { const s = getComputedStyle(n); return { o: +s.opacity, c: s.color }; };
  const fade = (was, t = T) => {
    fades = [];
    faces().forEach((e) => {
      const b = was.get(e.key), a = look(e.n);
      if (!b) { if (!e.text && !e.own) fades.push({ ...e, t, d: SOON, prop: "opacity", from: 0, to: a.o }); return; }
      if (e.n.closest("[data-attn]") && a.o >= b.o) return; // whoever needs the user is seen at once
      if (Math.abs(a.o - b.o) > 0.01 && !(e.own && e.key.startsWith("w:"))) fades.push({ ...e, t, d: GLIDE, prop: "opacity", from: b.o, to: a.o });
      if (a.c !== b.c && (e.text || e.ink)) fades.push({ ...e, t, d: GLIDE, prop: "color", from: b.c, to: a.c });
    });
  };
  const runFades = () => {
    fades = fades.filter((e) => {
      const q = MOTION.smooth(MOTION.clamp((T - e.t) / e.d)), on = q < 1;
      e.n.style[e.prop] = !on ? "" : e.prop === "opacity" ? f(MOTION.mix(e.from, e.to, q)) : `color-mix(in srgb, ${e.to} ${f(q * 100)}%, ${e.from})`;
      return on;
    });
    leaving = leaving.filter((e) => { const k = e.o * (1 - MOTION.clamp((T - e.t) / SOON)); if (k > 0) e.n.style.opacity = f(k); else e.n.remove(); return k > 0; });
  };
  // Back where it was in the layers of the new drawing, only to be seen: nobody can pick it.
  const keepSeen = (n, layer, pid) => {
    const p = M.projects.find((x) => x.id === pid) || M.lost.get(pid);
    n.inert = true; n.classList.add("leaving"); [n, ...n.querySelectorAll("[data-open]")].forEach((x) => { delete x.dataset.open; });
    ({ labels, world, halos })[layer]?.append(n); if (layer === "el" || layer === "lg") p[layer].append(n);
  };
  const leave = (n, layer, pid, o = 1) => { if (n && o > 0.01) leaving.push({ n, layer, pid, o, t: T }); };
  const opacityOf = (was, key) => was.get(key)?.o ?? 1;

  const settle = (old, was, errands) => {
    const ids = (ms) => new Map(ms.map((m) => [m.w._rawId, { attn: attn(m.w) }])), by = (list, key) => new Map(list.map((x) => [key(x), x]));
    const dx = old.dx = old.origin.x - M.origin.x, dy = old.dy = old.origin.y - M.origin.y; // the header may have changed its height
    const texts = errands.length ? rectsOf().text.filter((r) => !r.n.classList.contains("dock-label")) : [];
    const lit = new Set(old.stars.map((s) => s.id)), stars = new Set(M.stars.map((s) => s.id).filter((id) => !lit.has(id)));
    const until = traffic.change(T, { was: ids(old.moons), is: ids(M.moons), errands, stars, settled: !glide || glide.t > T, fly: fly(old, texts) });
    glide = { t: until };

    const parts = by(old.parts, (e) => e.key), projects = by(old.projects, (p) => p.id), moons = by(old.moons, (m) => m.w._rawId), ghosts = by(old.ghosts, (g) => g.id);
    // Planets. A project that comes out of the belt starts there.
    M.projects.forEach((p) => {
      const b = projects.get(p.id), from = b ? { x: b.now.x + dx, y: b.now.y + dy, r: b.r } : !p.planet && parts.has("belt") ? { x: parts.get("belt").now[0] + dx, y: parts.get("belt").now[1] + dy, r: p.R * 0.4 } : { ...p.now, r: p.R * 0.6 };
      p.off = { x: from.x - p.now.x, y: from.y - p.now.y, r: from.r - p.R };
    });
    M.lost = new Map(old.projects.filter((p) => !M.projects.some((x) => x.id === p.id)).map((p) => {
      const now = { x: p.now.x + dx, y: p.now.y + dy }, lost = { now, el: group(world, "cl"), lg: group(labels, "lg") };
      [lost.el, lost.lg].forEach((n) => { n.style.transform = `translate(${f(now.x)}px,${f(now.y)}px)`; });
      return [p.id, lost];
    }));
    old.lost?.forEach((l, id) => { if (!M.lost.has(id) && !M.projects.some((p) => p.id === id)) { M.lost.set(id, l); world.append(l.el); labels.append(l.lg); } });
    // Texts, orbits, stars and the rest. A text that changes side keeps the place of its letters, not of its edge.
    M.parts.forEach((e) => {
      const b = parts.get(e.key); if (!b) return;
      const v = [...b.now]; if (!e.p) { v[0] += dx; v[1] += dy; }
      if (e.side && b.side !== e.side) { const W = (b.width * b.now[2]) / b.rest[2], at = { r: 0, b: 0.5, l: 1 }; v[0] += (at[e.side] - at[b.side]) * W; }
      if (v.some((x, i) => Math.abs(x - e.rest[i]) > 0.2)) e.off = v.map((x, i) => x - e.rest[i]);
    });
    M.glows.forEach((g) => { const b = old.glows.find((x) => x.key === g.key); g.since = b ? b.since : T; });
    // Moons that stay, and the ones that come back before their ship had left with them.
    M.moons.forEach((m) => {
      const id = m.w._rawId, b = moons.get(id) || ghosts.get(id); m.come = traffic.come.get(id) || null;
      if (b && !(b.come && T < b.come.at)) m.off = { x: (m.come ? b.gx : b.x) - m.bx, y: (m.come ? b.gy : b.y) - m.by, r: b.size / m.r - 1, rx: b.orbit - m.rx, lit: b.shade - m.lit };
      if (b && b.wake && !m.wake) { b.wake.style.opacity = ""; leave(b.wake, "el", m.project.id); }
    });
    // Moons that are gone from the state and still wait for their ship, or are on their way out.
    M.ghosts = [...traffic.go].flatMap(([id, e]) => {
      const g = ghosts.get(id); if (g) return [g];
      const m = moons.get(id); if (!m) return [];
      const { a, r } = MOTION.above(m.gx, m.gy), h = m.host;
      if (m.arc) { m.arc.remove(); if (h) m.arc.setAttribute("transform", `translate(${f(h.x)} ${f(h.y)})`); }
      const s = m.label.spot.now;
      return [{ id, e, pid: m.project.id, el: m.el, shape: m.shape, wake: m.wake, label: m.label, tie: m.tie, arc: m.arc, a, r, speed: h || !m.speed ? 0 : m.speed, sim, r0: m.r, size: m.size, edge: m.edge, u: m.u, w: m.w, gx: m.gx, gy: m.gy, orbit: m.orbit, lit: m.shade, shade: m.shade, slot: { x: m.slot.x + s[0] - m.label.spot.rest[0], y: m.slot.y + s[1] - m.label.spot.rest[1] }, textAt: until > T ? e.at - 0.3 : T }];
    });
    M.ghosts.forEach((g) => {
      if (until === T) g.textAt = Math.min(g.textAt, T); // the others are already taking its room
      g.el.querySelectorAll(".orbit").forEach((n) => n.remove());
      [g.el, g.wake, g.tie].forEach((n) => n && keepSeen(n, "el", g.pid)); keepSeen(g.label, "lg", g.pid);
      if (g.arc) { const p = M.projects.find((x) => x.id === g.pid) || M.lost.get(g.pid); if (!p.orbits) p.orbits = sprite(p.el, "", 2, "orbits", { project: g.pid }); p.orbits.append(g.arc); }
    });
    if (M.dock) M.dock.lit = !!old.dock && !old.dock.coming; // already seen, so it does not wait for a ship
    // What has no place in the new drawing goes out softly.
    const keys = new Set([...M.parts, ...M.ships, ...M.glows].map((e) => e.key));
    if (old.belt && !M.belt) { leave(old.belt.el, "world"); leave(old.belt.lg, "labels"); }
    old.parts.forEach((e) => { if (e.n && !keys.has(e.key) && !e.key.startsWith("w:") && !(e.p && !e.p.id)) leave(e.n, e.p ? "lg" : e.key === "dock" ? "world" : "labels", e.p && e.p.id, opacityOf(was, e.key)); });
    old.ships.forEach((s) => { if (!keys.has(s.key)) leave(s.el, "world", null, opacityOf(was, s.key)); });
    old.glows.forEach((g) => { if (!keys.has(g.key)) leave(g.n, "halos", null, +g.n.style.opacity || 1); });
    old.projects.forEach((p) => { if (M.lost.has(p.id)) leave(p.body, "el", p.id, opacityOf(was, `b:${p.id}`)); });
    leaving = leaving.filter((e) => e.layer !== "lg" && e.layer !== "el" || M.projects.some((p) => p.id === e.pid) || M.lost.has(e.pid));
    leaving.forEach((e) => keepSeen(e.n, e.layer, e.pid));
    // Ships in the air go on, towards where their planet and their port are now.
    const home = M.sky.dock();
    traffic.air.forEach((t) => {
      world.append(t.el);
      if (t.t === T || until > T) return;
      const p = M.projects.find((x) => x.id === t.project), a = t.by ? [...t.by] : [0, 0, 0, 0], b = [...a], S = t.home ? home : M.sky.star, S0 = t.home || t.S;
      [0, 2].forEach((i) => { a[i] += dx; a[i + 1] += dy; });
      if (p && T < t.t + t.leave) { b[0] = p.now.x - t.P.x; b[1] = p.now.y - t.P.y; } else { b[0] = a[0]; b[1] = a[1]; }
      b[2] = S.x - S0.x; b[3] = S.y - S0.y;
      t.by = a; t.bend = { a, b, t: T };
    });
    fade(was);
  };
  // Everything at its end at once: reduced motion, a hidden tab, the list, or a drawing that does not come from another one.
  const finish = () => {
    traffic?.clear(); glide = null;
    fades.forEach((e) => { e.n.style[e.prop] = ""; }); leaving.forEach((e) => e.n.remove()); hulls.forEach((t) => t.el.remove());
    fades = []; leaving = []; hulls.clear();
    M.ghosts.forEach(drop); M.ghosts = []; M.moons.forEach(reveal);
    M.parts.forEach((e) => { if (e.off) { e.off = null; e.now = e.rest; e.put(e.rest); } });
    M.projects.forEach((p) => { p.off = null; p.moved = true; }); M.moons.forEach((m) => { m.off = null; m.done = false; });
    M.stars.forEach((s) => { s.n.style.opacity = ""; });
    if (flights) { flights.hidden = true; flights.width = flights.height = 1; }
  };
  const drop = (g) => [g.el, g.wake, g.label, g.tie, g.arc].forEach((n) => n && n.remove());
  const reveal = (m) => {
    m.come = null; m.done = false; m.shape.style.opacity = "";
    [m.el, m.wake, m.label, m.tie].forEach((n) => { if (n) { n.style.visibility = ""; if (n !== m.tie) n.style.opacity = ""; } });
    if (m.arc) { m.arc.style.visibility = ""; m.arc.style.opacity = ""; if (!m.fixed) m.arc.setAttribute("d", arc(m.rx)); }
  };

  /* ── Position of everything at simulated second t ───────────────────── */
  const stretch = (m, sx, sy, strength) => {
    const dx = m.x - sx, dy = m.y - sy, d = Math.hypot(dx, dy);
    // Far from its label the hairline steps back instead of crossing the whole system.
    const far = attn(m.w) ? 1 : Math.max(0.2, Math.min(1, 1.5 - d / (260 * m.u)));
    m.tie.style.transform = `translate(${f(sx)}px,${f(sy)}px) rotate(${f((Math.atan2(dy, dx) * 180) / Math.PI)}deg) scaleX(${f(Math.max(0, d - m.edge))})`;
    m.tie.style.opacity = f(strength * far);
  };
  const trail = (m, size) => { // along its own orbit, away from where it is going
    const { a } = MOTION.above(m.ox ?? m.x, m.oy ?? m.y);
    m.wake.style.transform = `translate(${f(m.x)}px,${f(m.y)}px) rotate(${f((Math.atan2(-Math.cos(a) * FLAT, Math.sin(a)) * 180) / Math.PI)}deg)${size === 1 ? "" : ` scale(${f(size)})`}`;
  };
  const moveMoon = (m, t, k) => {
    const a = m.a - m.speed * t, h = m.host, off = k && m.off, e = bare ? null : m.come;
    const ox = m.ox = m.fixed ? m.fixed.x : Math.cos(a) * m.rx, oy = m.oy = m.fixed ? m.fixed.y : Math.sin(a) * m.ry;
    m.bx = (h ? h.bx : 0) + ox; m.by = (h ? h.by : 0) + oy;
    if (m.done && !m.speed && !(h && h.speed) && !off && !e) return;
    m.done = !off;
    let grow = off ? 1 + k * off.r : 1, seen = null, behind = oy < 0;
    m.x = m.gx = m.bx + (off ? k * off.x : 0); m.y = m.gy = m.by + (off ? k * off.y : 0);
    m.size = m.r * grow; m.orbit = m.rx + (off ? k * off.rx : 0); m.shade = m.lit + (off ? k * off.lit : 0);
    if (e) {
      seen = MOTION.arrival(e, T);
      const here = T >= e.at, P = MOTION.above(m.gx, m.gy);
      if (here && e.trip && !e.slip) { const c = where(e.trip, e.at - e.trip.t), q = MOTION.above(c.x - m.project.now.x, c.y - m.project.now.y); e.slip = { a: MOTION.near(q.a - P.a), r: q.r / P.r }; }
      const b = P.a + (e.slip ? e.slip.a * seen.slip : 0) + (1 - seen.out) * 2, r = P.r * seen.out * (e.slip ? MOTION.mix(1, e.slip.r, seen.slip) : 1);
      m.x = Math.cos(b) * r; m.y = Math.sin(b) * r * FLAT; behind = Math.sin(b) < 0 || seen.out < 0.4; grow *= MOTION.mix(0.5, 1, seen.body);
      [m.el, m.wake, m.label, m.tie, m.arc].forEach((n) => { if (n) n.style.visibility = here ? "" : "hidden"; });
      m.shape.style.opacity = f(seen.body); m.label.style.opacity = f(seen.text); if (m.wake) m.wake.style.opacity = f(seen.body);
      if (m.arc && !h) { if (m.fixed) m.arc.style.opacity = f(seen.ring); else m.arc.setAttribute("d", arc(m.orbit, e.from ??= b, seen.ring * 2 * Math.PI)); } else if (m.arc) m.arc.style.opacity = f(seen.ring);
    } else if (off && m.arc && !m.fixed && Math.abs(off.rx) > 0.2) m.arc.setAttribute("d", arc(m.orbit));
    const z = (h ? h.z : 20) + (behind ? -1 : 1) * (h ? 1 : 8);
    if (z !== m.z) { m.z = z; m.el.style.zIndex = z; if (m.wake) m.wake.style.zIndex = z - 1; }
    m.el.style.transform = `translate(${f(m.x)}px,${f(m.y)}px)${grow === 1 ? "" : ` scale(${f(grow)})`}`;
    if (m.wake) trail(m, grow);
    const s = m.label.spot;
    stretch(m, m.slot.x + s.now[0] - s.rest[0], m.slot.y + s.now[1] - s.rest[1], m.shade * (seen ? seen.text : 1));
    if (e && T >= e.at + 1.8) reveal(m);
  };
  // A moon that is no longer in the state: it waits for its ship, or becomes a star, or goes behind its planet.
  const moveGhost = (g) => {
    const { e } = g, v = MOTION.departure(e, T, g.textAt), p = M.projects.find((x) => x.id === g.pid) || M.lost.get(g.pid), a = g.a - g.speed * (sim - g.sim) + (1 - v.out) * 2, r = g.r * v.out;
    g.gx = Math.cos(a) * r; g.gy = Math.sin(a) * r * FLAT; g.x = g.gx; g.y = g.gy;
    if (v.lift && e.trip) { const c = where(e.trip, T - e.trip.t); g.x = MOTION.mix(g.x, c.x - p.now.x, v.lift); g.y = MOTION.mix(g.y, c.y - p.now.y, v.lift); }
    if (v.lift && e.star) {
      const s = M.stars.find((x) => x.id === g.id)?.part.now; g.start ||= { x: p.now.x + g.x, y: p.now.y + g.y };
      if (s) { const c = PAINT.bow(g.start, { x: s[0], y: s[1] }, v.lift); g.x = c.x - p.now.x; g.y = c.y - p.now.y; }
    }
    const size = (g.size / g.r0) * v.size;
    g.el.style.transform = `translate(${f(g.x)}px,${f(g.y)}px) scale(${f(size)})`; g.el.style.zIndex = v.out < 0.4 ? 10 : g.z ??= g.el.style.zIndex;
    g.shape.style.opacity = f(v.body); g.label.style.opacity = f(v.text);
    if (g.wake) { trail(g, size); g.wake.style.opacity = f(v.body * (1 - v.lift)); }
    if (g.arc) g.arc.style.opacity = f(v.ring);
    stretch(g, g.slot.x, g.slot.y, g.lit * v.text);
  };
  const seek = (t) => {
    const k = leftover();
    M.projects.forEach((p) => {
      if (!p.amp && !k && p.set && !p.moved) return;
      const o = p.amp ? p.at(p.amp * Math.sin(t * SWAY + p.phase)) : p.P, off = k && p.off;
      p.set = true; p.moved = !!off;
      p.now = off ? { x: o.x + k * off.x, y: o.y + k * off.y } : o; p.r = p.R + (off ? k * off.r : 0);
      p.el.style.transform = p.lg.style.transform = `translate(${f(p.now.x)}px,${f(p.now.y)}px)`;
    });
    M.parts.forEach((e) => {
      if (!e.off || bare) return;
      e.now = k ? e.rest.map((x, i) => x + k * e.off[i]) : e.rest; e.put(e.now);
      if (!k) e.off = null;
    });
    M.moons.forEach((m) => moveMoon(m, t, k));
    M.spins.forEach((n) => { const [x, y, r] = n.part.now; n.el.style.transform = `translate(${f(x)}px,${f(y)}px) ${n.sway ? `rotate(${(n.sway * Math.sin(t / 24)).toFixed(3)}deg)` : `rotate(${f(n.spin * t)}deg)`}${r === n.part.rest[2] ? "" : ` scale(${(r / n.part.rest[2]).toFixed(4)})`}`; });
    if (bare) return;
    M.ships.forEach((s) => s.p && park(s));
    M.ghosts.forEach(moveGhost);
    if (glide && !k) glide = null;
  };
  /* What happens apart from the slow dance: ships, stars that light up, colors that change. */
  const moving = () => !!glide || fades.length > 0 || leaving.length > 0 || traffic.busy || hulls.size > 0;
  const perform = () => {
    traffic.tidy(T);
    M.ghosts = M.ghosts.filter((g) => traffic.go.get(g.id) === g.e || (drop(g), false));
    hulls.forEach((t) => {
      const x = T - t.t; if (x > t.end) { t.el.style.visibility = "hidden"; if (!traffic.air.includes(t)) { t.el.remove(); hulls.delete(t); } return; }
      const c = where(t, x), o = PAINT.seenAt(t.end, x), size = MOTION.mix(0.6, 1, o); // the hull leans into the turn
      t.el.style.transform = `translate(${f(c.x)}px,${f(c.y)}px) rotate(${f((Math.atan2(c.hy, c.hx) * 180) / Math.PI)}deg) scale(${f(size)},${f(size * (1 - 0.26 * Math.abs(c.turn)))})`;
      t.el.firstElementChild.style.opacity = f(o);
    });
    M.glows.forEach((g) => { if (g.moon) { const m = g.moon, q = m.project; g.n.style.transform = shift(q.now.x + m.x - q.P.x - m.bx, q.now.y + m.y - q.P.y - m.by); } });
    // The only report is still on its way: nothing is waiting at Central yet.
    if (M.dock) {
      const { coming, land } = reportsComing(M.dock.lit ? [] : traffic.air, M.dock.count, T);
      if (coming !== M.dock.coming) { M.dock.coming = coming; [M.dock.ring, M.dock.label].forEach((n) => n.classList.toggle("waiting", coming)); }
      M.dock.el.firstElementChild.style.opacity = coming ? f(MOTION.smooth(MOTION.clamp((T - land + 0.4) / 0.4))) : "";
    }
    M.stars.forEach((s) => { const o = starLit(traffic, s.id, T); if (o !== s.o) { s.o = o; s.n.style.opacity = o === 1 ? "" : f(o); } });
    runFades(); paint();
  };
  // The canvas behind the moons: light of the engines, flashes, and moons on their way to be stars.
  const paint = () => {
    const jobs = [], u = M.sky.su, starOf = (id) => { const s = M.stars.find((x) => x.id === id); return s && { x: s.part.now[0], y: s.part.now[1] }; };
    hulls.forEach((t) => {
      const x = T - t.t; jobs.push((g) => PAINT.wake(g, { at: (q) => where(t, q), end: t.end, engines: t.engines, z: t.z }, x, u));
      if (t.only && x < 0.8) jobs.push((g) => { const c = where(t, 0); PAINT.flash(g, c.x, c.y, 17 * u, x / 0.8); });
    });
    M.moons.forEach((m) => { const q = m.come && m.come.trip ? (T - m.come.at) / 0.8 : -1; if (q >= 0 && q < 1) jobs.push((g) => PAINT.flash(g, m.project.now.x + m.x, m.project.now.y + m.y, m.r, q)); });
    traffic.rise.forEach((e, id) => { const q = T - e.at, B = starOf(id); if (e.trip && B && q >= 0 && q < 1.05) jobs.push((g) => PAINT.star(g, where(e.trip, e.trip.end), B, Math.min(1, q), u, 1)); });
    M.ghosts.forEach((g) => { const q = (T - g.e.at) / 1.6, B = starOf(g.id); if (g.e.star && B && g.start) jobs.push((x) => PAINT.star(x, g.start, B, Math.min(1, q), u, MOTION.clamp(q * 2.2))); });
    if (flights.hidden !== !jobs.length) { flights.hidden = !jobs.length; if (!jobs.length) flights.width = flights.height = 1; }
    if (!jobs.length) return;
    const dpr = Math.min(2, devicePixelRatio || 1), W = stage.clientWidth * dpr, H = stage.clientHeight * dpr, g = flights.getContext("2d");
    if (flights.width !== Math.round(W) || flights.height !== Math.round(H)) { flights.width = Math.round(W); flights.height = Math.round(H); }
    g.setTransform(dpr, 0, 0, dpr, 0, 0); g.clearRect(0, 0, W, H); jobs.forEach((job) => job(g)); g.globalAlpha = 1;
  };

  const overlaps = (a, b) => a.x < b.r && b.x < a.r && a.y < b.b && b.y < a.b;
  const rect = (n, o, pad = 0) => { const b = n.getBoundingClientRect(); return { n, x: b.left - o.left - pad, y: b.top - o.top - pad, r: b.right - o.left + pad, b: b.bottom - o.top + pad }; };
  const rectsOf = () => {
    const o = stage.getBoundingClientRect();
    return { text: [...labels.querySelectorAll(".label, .band")].map((n) => rect(n, o)), bodies: [...world.querySelectorAll(".body, .dock-ring")].map((n) => rect(n, o)) };
  };
  // Looks for trouble at one moment: text over text, text over a body, two projects touching, or text cut by the window.
  const collisions = ({ text, bodies } = rectsOf()) => {
    const W = stage.clientWidth, H = stage.clientHeight, out = [];
    const name = (r) => r.n.dataset.open || r.n.dataset.project || r.n.textContent.trim().slice(0, 24);
    text.forEach((a, i) => {
      if (a.x < 4 || a.y < 2 || a.r > W - 4 || a.b > H - 2) out.push(`fuera: ${name(a)}`);
      text.slice(i + 1).forEach((b) => overlaps(a, b) && out.push(`texto: ${name(a)} × ${name(b)}`));
      bodies.forEach((b) => overlaps(a, b) && out.push(`cuerpo: ${name(a)} × ${name(b)}`));
    });
    bodies.forEach((a, i) => bodies.slice(i + 1).forEach((b) => a.n.dataset.project !== b.n.dataset.project && overlaps(a, b) && out.push(`choque: ${name(a)} × ${name(b)}`)));
    return out;
  };
  // The layout has to hold during the whole dance, not only at the start.
  let occupied = [];
  const rehearse = (tight) => {
    const found = new Set(), o = stage.getBoundingClientRect(); occupied = [];
    // More moments when the layout itself says that things are close.
    for (let i = 0, n = tight ? 60 : 14; i < n; i++) {
      seek(i * (tight ? 11.3 : 23.7));
      const now = rectsOf(); occupied.push(...now.text, ...now.bodies);
      collisions(now).forEach((h) => found.add(h));
    }
    seek(0);
    occupied.push(...M.projects.filter((p) => p.active).map((p) => rect(p.el.querySelector(".orbits"), o, p.sweep)));
    return [...found];
  };
  // Orbit names are secondary: each one takes the first free point of its orbit, or stays out.
  const bandLabel = (text, points) => {
    const n = document.createElement("span");
    n.className = "band keep-out"; n.textContent = text; labels.append(n);
    const busy = occupied;
    const w = n.offsetWidth / 2 + 6, h = n.offsetHeight / 2 + 4;
    const p = points.find(({ x, y }) => x > w + 8 && x < stage.clientWidth - w - 8 && y > h && y < stage.clientHeight - h &&
      !busy.some((r) => overlaps(r, { x: x - w, r: x + w, y: y - h, b: y + h })));
    if (!p) { n.remove(); return; }
    n.style.left = `${p.x}px`; n.style.top = `${p.y}px`;
    part(`band:${text}`, [p.x, p.y], ([x, y]) => { n.style.transform = `translate(${f(x - p.x)}px,${f(y - p.y)}px) translate(-50%,-50%)`; }, { n });
    occupied.push(rect(n, stage.getBoundingClientRect()));
  };
  // Closed tasks go to free sky. A star stays where it is while that place is free; the rest take the first free spots,
  // always the same ones for the same window. Oldest first.
  const homes = new Map(); // id -> place in the last drawing that was kept, as a part of the window
  const closedStars = () => (!live() ? DATA.closedToday.map((t) => ({ id: t.name, ...t })) : scene().closed.filter((t) => isSameLocalDay(t.closedAtMs)).sort((a, b) => a.closedAtMs - b.closedAtMs)
    .map((t) => ({ id: t._rawId, name: t.slug, at: new Date(t.closedAtMs).toTimeString().slice(0, 5) })));
  const scatter = (c, stars, box = { x: 0, y: 0, w: c.W, h: c.H }, { busy: boxes = occupied, star = M.sky && M.sky.star, homes: keep = homes } = {}) => {
    const busy = boxes.map((r) => ({ x: r.x - 26, y: r.y - 22, r: r.r + 26, b: r.b + 22 }));
    const sunR = star ? (star.clear || star.r * 1.75) + 24 : 0;
    const halton = (i, b) => { let v = 0, k = 1; while (i) { k /= b; v += k * (i % b); i = Math.floor(i / b); } return v; };
    const spots = [], min = Math.sqrt((box.w * box.h) / Math.max(9, stars.length)) * 0.55;
    const free = (x, y, room) =>
      !(star && Math.hypot(x - star.x, y - star.y) < sunR) &&
      !busy.some((r) => x > r.x && x < r.r && y > r.y && y < r.b) &&
      !(c.blocked && c.blocked(x, y)) &&
      !spots.some((s) => Math.hypot(s.x - x, s.y - y) < room);
    const homeless = stars.map((st, i) => ({ star: st, i })).filter(({ star: st, i }) => {
      const at = keep.get(st.id), x = at && at.x * c.W, y = at && at.y * c.H;
      if (!at || !free(x, y, 30)) return true;
      spots.push({ star: st, i, x, y }); return false;
    });
    for (let k = 7; k < 900 && homeless.length; k++) {
      const x = box.x + 24 + halton(k, 2) * (box.w - 48), y = box.y + 24 + halton(k, 3) * (box.h - 48);
      if (free(x, y, min * (1 - k / 1200))) spots.push({ ...homeless.shift(), x, y });
    }
    return spots;
  };

  /* ── The 3D sky ─────────────────────────────────────────────────────── */
  /* Another drawing of the same scene, only inside the stage: header, detail, help, notices, list and designs are the ones of
   * always. It comes in a file of its own (compiled from web/map3d), asked for the first time it is going to be seen.
   * want: what the user chose. space: the sky while it is open. error: why it cannot be, until the user chooses again. */
  const SKY_KEY = "vesapa-galaxy.sky", SKY_SRC = "3d/galaxy3d.js";
  const sky = { want: false, error: "", space: null, box: null, code: null };
  // Without a place to remember it (a browser that denies it), the map just opens in 2D.
  const recallSky = () => { try { return localStorage.getItem(SKY_KEY) === "3d"; } catch (_) { return false; } };
  const rememberSky = () => { try { localStorage.setItem(SKY_KEY, sky.want ? "3d" : "2d"); } catch (_) { /* only this time, then */ } };
  const wants3d = () => sky.want && !sky.error && pickMode() !== "small";
  const inSpace = () => !!sky.space && root.dataset.sky === "3d";

  const chooseSky = (three) => {
    sky.want = three; sky.error = ""; rememberSky();
    if (S.asList) { S.asList = false; S.filter = ""; }
    render({ snap: true });
  };
  const loadSky = () => (sky.code ||= new Promise((done, fail) => {
    const script = document.createElement("script");
    script.src = SKY_SRC; script.onerror = () => fail(new Error(`${SKY_SRC} did not arrive`));
    script.onload = () => (global.Galaxy3D ? done(global.Galaxy3D) : fail(new Error(`${SKY_SRC} arrived broken`)));
    document.head.append(script);
  }));
  // Code that failed is not used again: the next time it is asked for from the start.
  const dropSky = () => { document.querySelector(`script[src="${SKY_SRC}"]`)?.remove(); global.Galaxy3D = undefined; sky.code = null; };
  const forSky = () => ({ ...skyScene(scene()), stars: closedStars() });
  const openSky = () => {
    if (sky.box) return;
    const box = sky.box = document.createElement("div");
    box.className = "space3d"; box.innerHTML = '<p class="loading">Abriendo el mapa…</p>';
    stage.append(box);
    loadSky().then((code) => {
      if (sky.box !== box) return; // 2D again meanwhile
      sky.space = code.mount(box, forSky(), { moved: skyMoved, jump, failed: () => failSky("La vista 3D se cortó. Seguís en 2D. Podés volver a tocar 3D para probar otra vez.") }, { worker: S.selected, project: S.filter });
      if (!sky.space) { failSky("No se puede abrir la vista 3D: este navegador no tiene WebGL 2. Seguís en 2D."); return; }
      S.filter = "";
      markPlace(); motion();
    }).catch((error) => {
      console.error(error); dropSky();
      if (sky.box === box) failSky("No se pudo cargar la vista 3D. Seguís en 2D. Podés volver a tocar 3D para probar otra vez.");
    });
  };
  const closeSky = () => { sky.space?.unmount(); sky.box?.remove(); sky.space = sky.box = null; };
  const failSky = (text) => { closeSky(); sky.error = text; render({ snap: true }); };
  // The camera goes to another place: the detail and the header follow.
  const skyMoved = (worker) => { if (worker) showDetail(worker); else hideDetail(); markPlace(); };
  const markPlace = () => {
    if (!inSpace()) return;
    const at = sky.space.project();
    root.querySelectorAll("[data-filter]").forEach((b) => b.setAttribute("aria-pressed", b.dataset.filter === at));
    root.querySelector("select").value = at;
  };
  const markSky = (three) => {
    root.dataset.sky = three ? "3d" : "2d";
    root.querySelectorAll("[data-view]").forEach((b) => b.setAttribute("aria-pressed", (b.dataset.view === "3d") === (sky.want && !sky.error)));
    const dims = root.querySelector(".dims"); if (dims) dims.hidden = naturalMode() === "small"; // there is only the list there
  };
  // The button never makes the header taller: with no room for both names it only shows the other one.
  const fitDims = () => {
    const bar = root.querySelector(".bar"), dims = root.querySelector(".dims");
    if (!bar || !dims || dims.hidden) return;
    dims.classList.remove("short");
    const tall = bar.offsetHeight; dims.hidden = true; const bare = bar.offsetHeight; dims.hidden = false;
    dims.classList.toggle("short", tall > bare);
  };
  const renderSky = (errands) => {
    const focused = captureFocus(), scroll = panel.scrollTop, back = root.dataset.sky !== "3d";
    if (back) { // the flat map leaves the stage
      finish(); M = blank(); placed = false;
      [labels, svg, halos, world].forEach((n) => { n.innerHTML = ""; });
      root.classList.remove("tight", "mini"); root.dataset.level = 0;
    }
    root.dataset.mode = pickMode(); markSky(true);
    root.classList.toggle("alert", scene().workers.some(attn));
    root.classList.toggle("xl", stage.clientWidth * stage.clientHeight > 2.6e6);
    updateNotice(); chrome();
    root.style.setProperty("--stage-top", `${stage.getBoundingClientRect().top}px`);
    drawn = signature();
    openSky(); sky.box.hidden = false;
    if (sky.space) {
      sky.space.update(forSky(), errands);
      if (back) { if (S.selected) sky.space.visit(S.selected); else sky.space.leave(); } // the list may have opened or closed it
    }
    renderOpenPanel(scroll); markPlace(); restoreFocus(focused);
    motion();
  };

  /* ── Compact list ───────────────────────────────────────────────────── */
  const list = () => {
    labels.innerHTML = renderListHtml(scene(), Date.now(), { isLive: live(), page, back: S.asList && naturalMode() !== "small" });
  };

  /* ── Focus & scroll preservation across live updates ────────────────── */
  const captureFocus = () => {
    const el = document.activeElement;
    if (!el || !root || !root.contains(el)) return null;
    if (panel.contains(el)) {
      if (el.hasAttribute("data-close")) return { area: "panel", key: "close" };
      if (el.hasAttribute("data-open-terminal")) return { area: "panel", key: "open-terminal" };
      return { area: "panel", key: "title" };
    }
    if (el.matches("[data-design]")) return { area: "design", key: el.dataset.design };
    if (el.matches("[data-open]")) return { area: "row", key: el.dataset.open };
    if (el.matches("[data-more]")) return { area: "more", key: el.dataset.more };
    if (el.matches("[data-map]")) return { area: "map" };
    if (el.matches("[data-filter]")) return { area: "filter", key: el.dataset.filter };
    if (el.matches("select")) return { area: "select" };
    if (el.matches("[data-jump]")) return { area: "jump", key: el.dataset.jump };
    return null;
  };

  const restoreFocus = (saved) => {
    if (!saved || !root) return;
    let target = null;
    if (saved.area === "panel" && !panel.hidden) {
      if (saved.key === "close") target = panel.querySelector("[data-close]");
      else if (saved.key === "open-terminal") target = panel.querySelector("[data-open-terminal]");
      if (!target) target = panel.querySelector("#panel-title");
    } else if (saved.area === "design") {
      target = [...labels.querySelectorAll("[data-design]")].find((n) => n.dataset.design === saved.key) || null;
    } else if (saved.area === "row") {
      target = findRowById(saved.key);
    } else if (saved.area === "filter") {
      target = [...root.querySelectorAll("[data-filter]")].find((n) => n.dataset.filter === saved.key) || null;
    } else if (saved.area === "more") {
      target = [...labels.querySelectorAll("[data-more]")].find((n) => n.dataset.more === saved.key) || null;
    } else if (saved.area === "map") {
      target = labels.querySelector("[data-map]");
    } else if (saved.area === "select") {
      target = root.querySelector("select");
    } else if (saved.area === "jump") {
      target = [...root.querySelectorAll("[data-jump]")].find((n) => n.dataset.jump === saved.key) || null;
    }
    if (target) target.focus({ preventScroll: true });
  };

  /* ── Layout choice ──────────────────────────────────────────────────── */
  // A half of the horizontal monitor (1280x1400) and a half of the vertical one (1440x1280) are both almost
  // square, so the window alone cannot tell them apart. In that range the monitor's own orientation decides.
  const pickMode = () => (S.asList ? "small" : naturalMode());
  const naturalMode = () => {
    const forced = params.get("vista"); if (forced) return forced;
    const w = innerWidth, h = innerHeight, a = w / h;
    if (w < 640 || h < 460 || w * h < 480000) return "small";
    if (a > 1.3) return "wide";
    if (a < 0.75) return "tall";
    const known = screen.width > w + 40 || screen.height > h + 40;
    return known && screen.height > screen.width ? "tall" : "wide";
  };

  // Clocks and progress change in place: a little spare room keeps them inside.
  const roomOf = (n) => ({ w: n.offsetWidth + 9, h: n.offsetHeight });
  let placed = false; // there is a drawing to start from

  // level: 0 everything, 1 without nicknames, 2 compact (only for pages that bring a compact layout).
  const draw = (mode, level) => {
    root.dataset.mode = mode;
    root.dataset.level = level;
    root.classList.toggle("tight", level > 0);
    root.classList.toggle("mini", level > 1);
    root.classList.toggle("alert", scene().workers.some(attn));
    M = blank(); bare = true;
    [labels, svg, halos, world].forEach((n) => { n.innerHTML = ""; });
    stage.querySelectorAll(".extra").forEach((n) => n.remove());
    if (mode === "small") { list(); return []; }
    const W = stage.clientWidth, H = stage.clientHeight;
    root.classList.toggle("xl", W * H > 2.6e6);
    svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
    const c = {
      W, H, mode, mini: level > 1, u: level > 1 ? Math.max(0.55, Math.min(0.85, Math.sqrt(W * H) / 1500)) : Math.max(0.78, Math.min(1.2, Math.sqrt(W * H) / 1600)), wideSky: W / H > 1.3,
      workers: scene().workers, projects: scene().projects.map((p) => ({ ...p, band: band(p) })), central: scene().central, alert: scene().workers.some(attn),
    };
    c.su = Math.max(c.u, 0.72); // ships keep a size that can be told apart
    c.measure = (texts) => {
      const bigOnes = group(labels, "lg big");
      const ns = texts.map(({ html, cls, big, urgent }) => { const n = document.createElement("div"); n.className = `label ${cls}`; n.innerHTML = html; if (urgent) n.dataset.attn = ""; (big ? bigOnes : labels).append(n); cutOrder(n); return n; });
      // Clocks and progress change in place: a little spare room keeps them inside.
      const out = ns.map(roomOf);
      ns.forEach((n) => n.remove()); bigOnes.remove();
      return out;
    };
    const back = page.render(c);
    svg.innerHTML = `<defs>${back.defs || ""}</defs>${back.svg}`;
    if (back.under) halos.insertAdjacentHTML("afterbegin", back.under);
    (back.sun || []).forEach((l) => { const el = sprite(world, l.html, l.k, `sunlayer ${l.cls || ""}`); M.spins.push({ el, spin: l.spin || 0, sway: l.sway, part: part(`sun:${M.spins.length}`, [l.x, l.y, l.k], () => {}) }); });
    svg.querySelectorAll(".orbit").forEach((n, i) => { const at = ["cx", "cy", "rx", "ry"]; part(`ring:${i}`, at.map((k) => +n.getAttribute(k)), (v) => at.forEach((k, j) => n.setAttribute(k, f(v[j])))); });
    M.sky = { su: c.su, mini: c.mini, star: back.star, dock: back.dock };
    ships({ ...c, dock: back.dock });
    const hits = rehearse(back.tight);
    if (!hits.length) back.keep?.();
    (back.bands || []).forEach((points, i) => bandLabel(BANDS[i], points));
    const spots = scatter(c, closedStars(), back.starBox);
    if (!hits.length) { homes.clear(); spots.forEach(({ star, x, y }) => homes.set(star.id, { x: x / W, y: y / H })); }
    svg.insertAdjacentHTML("beforeend", `<g class="closed-sky">${spots.map(({ star, i, x, y }) => closedStar(x, y, 7 + (i % 3), star)).join("")}</g>`);
    M.stars = [...svg.querySelectorAll(".closed")].map((n, i) => ({ id: spots[i].star.id, n, o: 1, part: part(`star:${spots[i].star.id}`, [spots[i].x, spots[i].y], ([x, y]) => n.setAttribute("transform", `translate(${f(x)} ${f(y)})`)) }));
    // Labels of the same project travel together, so their boxes are kept relative to it.
    labels.querySelectorAll(".label").forEach((n) => { n.room = roomOf(n); });
    const o = stage.getBoundingClientRect(); M.origin = { x: o.left, y: o.top };
    M.parts.forEach((e) => { if (e.side) { e.width = e.n.offsetWidth; e.rest[2] = parseFloat(getComputedStyle(e.n.querySelector("span") || e.n).fontSize); } });
    M.boxes = M.projects.flatMap((p) => [...p.lg.children].map((n) => { const b = rect(n, o); return { p, x: b.x - p.now.x, y: b.y - p.now.y, r: b.r - p.now.x, b: b.b - p.now.y }; }));
    return hits;
  };

  /* errands: what happened since the last drawing. snap: nothing glides (first drawing, a new window size, another scenario). */
  // While the designer view covers the map nothing of it is drawn, but its state goes on.
  let paused = false;
  const pause = (on) => {
    paused = on;
    if (on) motion();
    else render({ snap: true });
  };
  const tellDesigns = () => global.GalaxyDesigns?.update(scene(), { disconnected: S.disconnected, ready: !IS_LIVE || !!S.liveScene });

  const render = ({ errands = [], snap = false } = {}) => {
    tellDesigns();
    if (paused) return;
    if (wants3d()) { renderSky(errands); return; }
    if (sky.want && !sky.error) { if (sky.box) sky.box.hidden = true; } else closeSky(); // behind the list it only waits
    markSky(false);
    const from = placed && !snap && M.sky && root.dataset.mode !== "small" && !quiet() ? M : null, was = from && new Map(faces().map((e) => [e.key, look(e.n)]));
    const prevList = labels.querySelector(".list"), listScroll = prevList ? prevList.scrollTop : 0, panelScroll = panel.scrollTop;
    const focused = captureFocus();
    if (!from) finish();
    updateNotice();
    chrome();
    const mode = pickMode();
    let hits = draw(mode, 0);
    root.dataset.first = hits.join(" | ");
    // Crowded: nicknames go first, then the compact map. Still crowded: the list always reads well.
    if (hits.length) hits = draw(mode, 1);
    if (hits.length && page.mini) hits = draw(mode, 2);
    if (hits.length) draw("small", 0);
    root.dataset.hits = hits.join(" | ");
    drawn = signature();
    const map = root.dataset.mode !== "small";
    if (map) seek(sim);
    renderOpenPanel(panelScroll);
    applyFilter(); markSelected();
    const nextList = labels.querySelector(".list");
    if (nextList) nextList.scrollTop = listScroll;
    restoreFocus(focused);
    bare = false;
    if (map && from) settle(from, was, errands); else if (from) finish();
    placed = map && (!IS_LIVE || !!S.liveScene);
    if (map) { seek(sim); perform(); turnGlobes(0); }
    motion();
  };
  const renderOpenPanel = (scroll) => {
    if (!S.selected) return;
    if (!byId(S.selected)) { hideDetail(); return; }
    renderSelectedPanel(); panel.scrollTop = scroll; dock();
  };

  // Everything that decides where things go. While it stays the same, a new state only changes texts.
  let drawn = "";
  const signature = () => {
    const sc = scene();
    return JSON.stringify([root.dataset.mode, stage.clientWidth, stage.clientHeight, sc.central.open, !!sc.central.order, sc.projects.map((p) => [p._rawId, p.planet, band(p), (p.designs || []).map((d) => [d._rawId, d.wait])]),
      sc.workers.map((w) => [w._rawId, w._rawProject, w._rawParent, w._rawReviews, w.kind, w.state, w.alias]), closedStars().map((t) => t.id)]);
  };
  const setText = (n, html) => {
    if (n.html !== html) {
      n.html = html; n.innerHTML = html; cutOrder(n);
      if (n.spot) n.spot.width = n.offsetWidth;
      fades.forEach((e) => { if (e.text === n) e.n = n.querySelector(`.${e.cls}`) || e.n; });
    }
    return n.offsetWidth <= n.room.w && n.offsetHeight <= n.room.h;
  };
  // New texts in their places. False when one of them outgrew its room, and the map has to be drawn again.
  const retext = () => {
    const sc = scene(), ok = [];
    M.moons.forEach((m) => {
      const w = byId(m.w._rawId), steps = String(m.w.steps) !== String(w.steps);
      m.w = w; ok.push(setText(m.label, workerLabel(w)));
      if (steps) m.shape.innerHTML = shapeOf(w, m.r);
    });
    M.projects.forEach((m) => ok.push(setText(m.name, planetLabel(sc.projects.find((p) => p._rawId === m.id), sc.workers.filter((w) => w._rawProject === m.id).length))));
    ok.push(setText(labels.querySelector(".central-label"), centralLabel(sc.central, sc.workers)));
    return ok.every(Boolean);
  };
  const update = (errands = []) => {
    tellDesigns();
    if (paused) return;
    if (root.dataset.sky === "3d") { render({ errands }); return; }
    const notices = notice.hidden; updateNotice();
    if (root.dataset.mode === "small" || notices !== notice.hidden || signature() !== drawn || !retext()) { render({ errands }); return; }
    const focused = captureFocus(), scroll = panel.scrollTop;
    chrome(); renderOpenPanel(scroll); applyFilter(); markSelected(); restoreFocus(focused);
  };

  // A whole new state, from the server or from the buttons of the demo. happened: it follows the one on screen.
  const receive = (raw, happened = true) => {
    const prev = scene();
    S.liveScene = adaptLiveState(raw, Date.now());
    update(happened ? MOTION.errandsBetween(prev, S.liveScene) : []);
  };

  /* ── Live SSE connection ────────────────────────────────────────────── */
  const connectEvents = () => {
    const es = new EventSource("/events");
    let first = true; // the first state after connecting is where things are, not something that happened
    es.addEventListener("open", () => {
      if (S.disconnected) {
        S.disconnected = false;
        update();
      }
    });
    es.addEventListener("state", (ev) => {
      let raw;
      try { raw = JSON.parse(ev.data); } catch (_) { return; }
      S.disconnected = false;
      receive(raw, !first);
      first = false;
    });
    es.addEventListener("source", (ev) => {
      let info;
      try { info = JSON.parse(ev.data); } catch (_) { return; }
      const unavailable = info && info.available === false;
      if (S.sourceUnavailable !== unavailable) {
        S.sourceUnavailable = unavailable;
        update();
      }
    });
    es.addEventListener("error", () => {
      first = true;
      const ended = es.readyState === 2; // EventSource.CLOSED: refused, it will not retry
      if (!S.disconnected || S.ended !== ended) {
        S.disconnected = true;
        S.ended = ended;
        update();
      }
    });
  };

  /* ── Motion: one loop, 30 fps at most, off when hidden or when reduced motion is on ── */
  const calm = HAS_DOM && typeof matchMedia === "function" ? matchMedia("(prefers-reduced-motion: reduce)") : { matches: false, addEventListener() {} };
  let raf = 0, last = 0, pace = 1, steady = 1, pointer = null; // steady: pace of the planets, which only stop with the sky
  // The sky holds still while the user is about to pick something.
  const holding = () => {
    if (!panel.hidden) return true;
    const focus = document.activeElement;
    if (focus && labels.contains(focus) && focus.matches(":focus-visible")) return true;
    if (!pointer) return false;
    const x = pointer.x - M.origin.x, y = pointer.y - M.origin.y;
    return M.moons.some((m) => Math.hypot(m.project.now.x + m.x - x, m.project.now.y + m.y - y) < m.r + 60) ||
      (M.boxes || []).some((b) => x > b.p.now.x + b.x - 28 && x < b.p.now.x + b.r + 28 && y > b.p.now.y + b.y - 28 && y < b.p.now.y + b.b + 28);
  };
  const loop = (t) => {
    raf = requestAnimationFrame(loop);
    if (t - last < 1000 / 30 - 1) return;
    const dt = Math.min(0.1, (t - last) / 1000); last = t;
    const held = holding(), goal = held ? 0 : root.classList.contains("alert") ? 0.5 : scene().workers.length ? 1 : 0.35, ease = Math.min(1, dt * 3.5);
    pace += (goal - pace) * ease; steady += ((held ? 0 : 1) - steady) * ease;
    if (held && pace < 0.01) pace = steady = 0;
    T += dt; sim += dt * pace;
    const busy = moving();
    if (pace || busy) seek(sim);
    if (busy) perform();
    turnGlobes(dt);
    const b = 0.82 + 0.18 * Math.cos(t / 1100);
    M.glows.forEach((g) => { g.n.style.opacity = f(b * Math.min(1, (T - g.since) / SOON)); });
  };
  const motion = () => {
    cancelAnimationFrame(raf); raf = 0;
    sky.space?.run(inSpace() && !paused && !document.hidden);
    if (root.dataset.mode === "small" || root.dataset.sky === "3d") return;
    if (quiet()) { finish(); seek(sim); turnGlobes(0); M.glows.forEach((g) => { g.n.style.opacity = 1; }); } else raf = requestAnimationFrame(loop);
  };

  const tickClocks = () => {
    if (document.hidden || paused || !root) return;
    // Time alone can move a project to a further orbit, turn the day, or make a text outgrow its room.
    if (live() && root.dataset.mode !== "small" && (signature() !== drawn || (root.dataset.sky !== "3d" && !retext()))) render();
    const nowMs = Date.now();
    root.querySelectorAll("[data-min]").forEach((n) => { n.textContent = clock(+n.dataset.min); });
    root.querySelectorAll("[data-since-ms]").forEach((n) => {
      const ms = Number(n.dataset.sinceMs);
      if (Number.isFinite(ms)) n.textContent = formatDuration(ms, nowMs);
    });
    root.querySelectorAll("[data-ago-ms]").forEach((n) => {
      const ms = Number(n.dataset.agoMs);
      if (Number.isFinite(ms)) n.textContent = formatAgo(ms, nowMs);
    });
    if (S.liveScene) {
      const closedEl = root.querySelector(".closed-total b");
      if (closedEl) closedEl.textContent = String(countClosedToday(S.liveScene.closed, nowMs));
    }
  };

  const mount = (p) => {
    page = p; build();
    sky.want = recallSky();
    root.addEventListener("pointermove", (e) => { pointer = { x: e.clientX, y: e.clientY }; });
    document.documentElement.addEventListener("pointerleave", () => { pointer = null; });
    let size = "", wait = 0;
    const onSize = () => {
      const now = `${innerWidth}x${innerHeight}x${screen.width}x${screen.height}x${devicePixelRatio}`;
      if (now === size) return; size = now; cancelAnimationFrame(wait); wait = requestAnimationFrame(() => render({ snap: true }));
    };
    addEventListener("resize", onSize);
    size = `${innerWidth}x${innerHeight}x${screen.width}x${screen.height}x${devicePixelRatio}`;
    render();
    if (IS_LIVE) connectEvents();
    document.fonts?.ready.then(() => render({ snap: true }));
    document.addEventListener("visibilitychange", motion);
    calm.addEventListener("change", motion);
    setInterval(tickClocks, 15000);
  };

  const api = {
    mount, cluster, shown, skyScene, tripOf, reportsComing, starLit, workerLabel, planetLabel, DRIFT, moreLabel, beltLabel, dockLabel, centralLabel, belt, place, glow, mark, stateText, sorted, attn, f, rad, shapeOf, scatter, PLANETS,
    escapeHtml, adaptLiveState, adaptDesigns, designMarks, pause, formatDuration, formatAgo, isSameLocalDay, countClosedToday, liveTitle, postJson,
    renderTotalsHtml, renderFilterButtonsHtml, renderFilterOptionsHtml, renderListHtml, renderPanelHtml, renderLegendHtml, summary,
    STATE,
    get closed() { return IS_LIVE ? (S.liveScene ? S.liveScene.closed : []) : (DATA ? DATA.closedToday : []); },
    check(t) { cancelAnimationFrame(raf); finish(); seek(t); return collisions(); }, // used by the screenshots script
  };

  if (typeof module !== "undefined" && module.exports) {
    module.exports = api;
  } else if (global) {
    global.Galaxy = api;
  }
})(typeof window !== "undefined" ? window : globalThis);
