/* Engine of the map: state, drawing pieces, header, panel, list and slow motion.
 * The page provides its own sky: Galaxy.mount({ id, render(c) }). Plain script, works over file://. */
(function (global) {
  const HAS_DOM = typeof document !== "undefined" && typeof window !== "undefined";
  const IS_LIVE = HAS_DOM && document.documentElement && document.documentElement.dataset.live === "1";
  const DATA = HAS_DOM ? window.GALAXY_DATA : null;
  const LAYOUT = HAS_DOM ? window.GalaxyLayout : null;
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

    return { central, projects, workers, closed };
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
    openError: "",
    opening: false,
  };
  const emptyLiveScene = () => ({
    central: { open: false, state: "no está abierta", order: "", orderAtMs: null, ago: "" },
    projects: [],
    workers: [],
    closed: [],
  });
  const scene = () => (IS_LIVE ? (S.liveScene || emptyLiveScene()) : DATA.scenarios[S.scenario]);
  const attn = (w) => w.state === "needs" || w.state === "error";
  const rawIdOf = (w) => (IS_LIVE ? w._rawId : w.id);
  const byId = (id, sc = scene()) => sc.workers.find((w) => (IS_LIVE ? w._rawId === id : w.id === id));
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

  // Planets recall the real one. Their palettes (--p1 light, --p2 body, --p3 dark) live in planets.css.
  const PLANETS = ["Mercurio", "Venus", "Tierra", "Marte", "Júpiter", "Saturno", "Urano", "Neptuno"];
  const ROCK = "asteroide"; // palette of a project without a planet
  const palette = (planet) => `pl-${(planet || ROCK).normalize("NFD").replace(/[^\x00-\x7f]/g, "").toLowerCase()}`;
  let clipId = 0;
  const planetShape = (planet, r, sunAngle, opt = {}) => {
    const id = `pc${clipId++}`, pal = palette(planet);
    const chord = (k, bow = 0.1) => { const y = k * r, x = Math.sqrt(1 - k * k) * r; return `M${f(-x)} ${f(y)}Q0 ${f(y + bow * r)} ${f(x)} ${f(y)}`; };
    const belt = (k, w, tone, bow) => `<path class="belt ${tone}" d="${chord(k, bow)}" stroke-width="${f(w * r)}"/>`;
    const spot = (x, y, rx, ry, tone) => `<ellipse class="spot ${tone}" cx="${f(x * r)}" cy="${f(y * r)}" rx="${f(rx * r)}" ry="${f(ry * r)}"/>`;
    let back = "", skin = "", front = "";
    if (planet === "Saturno") {
      const ring = (k, w, half, tone) => `<path class="ring ${tone}" stroke-width="${f(w * r)}" d="M${f(-r * k)} 0A${f(r * k)} ${f(r * k * 0.27)} 0 0 ${half} ${f(r * k)} 0"/>`;
      const rings = (half) => `<g transform="rotate(-16)">${ring(1.42, 0.09, half, "t3")}${ring(1.62, 0.2, half, "t1")}${ring(1.88, 0.11, half, "t2")}</g>`;
      back = rings(1); front = rings(0);
      skin = `<g transform="rotate(-16)">${belt(-0.55, 0.16, "t3")}${belt(-0.12, 0.12, "t1")}${belt(0.45, 0.2, "t3")}</g>`;
    } else if (planet === "Júpiter") {
      skin = belt(-0.72, 0.2, "t3") + belt(-0.36, 0.22, "t4") + belt(-0.04, 0.16, "t1") + belt(0.26, 0.24, "t4") + belt(0.62, 0.14, "t3") + spot(0.3, 0.4, 0.2, 0.12, "t4");
    } else if (planet === "Neptuno") {
      skin = belt(-0.5, 0.14, "t1", 0.2) + belt(0.45, 0.24, "t3", 0.2) + spot(-0.2, 0.05, 0.22, 0.11, "t3") + spot(-0.12, 0.2, 0.14, 0.025, "t1");
    } else if (planet === "Urano") {
      const ring = (h) => `<g transform="rotate(12)"><path class="ring t1" stroke-width="${f(0.07 * r)}" d="M0 ${f(-r * 1.6)}A${f(r * 0.36)} ${f(r * 1.6)} 0 0 ${h} 0 ${f(r * 1.6)}"/></g>`;
      back = ring(1); front = ring(0); skin = `<g transform="rotate(100)">${belt(-0.3, 0.3, "t1")}</g>`;
    } else if (planet === "Mercurio") {
      skin = [[-0.35, -0.25, 0.2], [0.35, 0.1, 0.15], [-0.1, 0.45, 0.17], [0.2, -0.55, 0.11], [-0.6, 0.2, 0.1]].map(([x, y, k]) => spot(x, y, k, k, "t3")).join("");
    } else if (planet === "Venus") {
      const swirl = (k, w, tone) => `<path class="belt ${tone}" stroke-width="${f(w * r)}" d="M${-r} ${f(k * r)}Q${f(-r * 0.3)} ${f((k - 0.35) * r)} ${f(r * 0.1)} ${f(k * r)}T${r} ${f((k + 0.1) * r)}"/>`;
      skin = swirl(-0.45, 0.18, "t1") + swirl(0, 0.14, "t3") + swirl(0.45, 0.2, "t1");
    } else if (planet === "Marte") {
      skin = spot(0.15, 0.1, 0.5, 0.16, "t3") + spot(-0.35, 0.4, 0.26, 0.12, "t3") + spot(0, -0.92, 0.36, 0.16, "t1");
    } else if (planet === "Tierra") {
      skin = spot(-0.3, -0.3, 0.34, 0.26, "t4") + spot(-0.1, 0.35, 0.2, 0.34, "t4") + spot(0.55, 0.05, 0.22, 0.36, "t4") + belt(-0.05, 0.07, "t1") + spot(0, -0.95, 0.4, 0.14, "t1");
    }
    const turn = `transform="rotate(${f(sunAngle)})"`;
    if (!planet) { // an asteroid: a lumpy rock with a few craters
      const lumps = [1, 0.86, 0.97, 0.8, 0.95, 1, 0.84, 0.98, 0.88], at = lumps.map((k, i) => [k * r * Math.cos(rad(i * 40)), k * r * 0.86 * Math.sin(rad(i * 40))]);
      const d = at.map(([x, y], i) => { const n = at[(i + 1) % at.length]; return `${i ? "Q" : `M${f((at[8][0] + x) / 2)} ${f((at[8][1] + y) / 2)}Q`}${f(x)} ${f(y)} ${f((x + n[0]) / 2)} ${f((y + n[1]) / 2)}`; }).join("") + "Z";
      const craters = [[-0.35, -0.2, 0.17], [0.25, 0.25, 0.2], [0.35, -0.35, 0.11], [-0.2, 0.4, 0.1]].map(([x, y, k]) => spot(x, y, k, k * 0.8, "t3")).join("");
      return `<g class="${pal}"><clipPath id="${id}"><path d="${d}"/></clipPath><g clip-path="url(#${id})"><g ${turn}><circle r="${r}" fill="url(#${pal}-ball)"/></g>${craters}<g ${turn}><circle r="${r}" fill="url(#terminator)"/></g></g><path class="edge" d="${d}"/></g>`;
    }
    const ball = opt.hatch
      ? `<circle class="paper" r="${r}"/><g clip-path="url(#${id})"><circle class="wash" r="${r}" cx="${f(r * 0.07)}" cy="${f(r * 0.06)}"/>${skin}<g ${turn}><path class="hatch" d="M0 ${-r}A${r} ${r} 0 0 1 0 ${r}A${f(r * 0.45)} ${r} 0 0 0 0 ${-r}Z"/></g></g>`
      : `<g clip-path="url(#${id})"><g ${turn}><circle r="${r}" fill="url(#${pal}-ball)"/></g>${skin}<g ${turn}><circle r="${r}" fill="url(#terminator)"/></g></g>`;
    return `<g class="${pal}"><clipPath id="${id}"><circle r="${r}"/></clipPath>${back}${ball}<circle class="edge" r="${r}"/>${front}</g>`;
  };
  const closedStar = (x, y, r, t) =>
    `<g class="closed" transform="translate(${f(x)} ${f(y)})"><title>${t.name}, cerrada ${t.at}</title><path d="M0 ${-r}L${f(r * 0.17)} ${f(-r * 0.17)}L${r} 0L${f(r * 0.17)} ${f(r * 0.17)}L0 ${r}L${f(-r * 0.17)} ${f(r * 0.17)}L${-r} 0L${f(-r * 0.17)} ${f(-r * 0.17)}Z"/></g>`;

  // Every glow comes from --glow-alpha (see .glow in galaxy.css). Each one is a layer of its own, so its slow
  // breath costs a compositor step and not a repaint.
  const glow = (x, y, r, c) => {
    const n = document.createElement("div");
    n.className = `glow glow-${c}`; n.style.cssText = `left:${f(x - r)}px;top:${f(y - r)}px;width:${f(2 * r)}px;height:${f(2 * r)}px`;
    halos.append(n);
  };
  const SHARED_DEFS = [...PLANETS, ROCK].map((p) => `<radialGradient id="${palette(p)}-ball" class="${palette(p)}" cx=".25" cy=".5" r=".85"><stop offset="0" stop-color="var(--p1)"/><stop offset=".45" stop-color="var(--p2)"/><stop offset="1" stop-color="var(--p3)"/></radialGradient>`).join("") +
    `<linearGradient id="terminator"><stop offset=".42" stop-color="var(--base)" stop-opacity="0"/><stop offset="1" stop-color="var(--base)" stop-opacity=".82"/></linearGradient>
    <radialGradient id="sun-ball"><stop offset="0" class="sun-a"/><stop offset=".62" class="sun-b"/><stop offset="1" class="sun-c"/></radialGradient>
    <linearGradient id="wake"><stop offset="0" stop-color="var(--blue)" stop-opacity="0"/><stop offset="1" stop-color="var(--blue)" stop-opacity=".6"/></linearGradient>
    <pattern id="hatch" width="4" height="4" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><path d="M0 0V4" stroke="var(--subtle)" stroke-width="1"/></pattern>`;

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
        ${row(`<g class="ship" transform="scale(1.35)">${ship}</g>`, "Naves.", "Salen cuando la Central da una orden y vuelven cuando un worker termina.")}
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
      ${quiet ? `<section class="sleep"><h2>Proyectos quietos</h2><ul>${quiet}</ul></section>` : ""}</div>`;
  };

  /* ── Page skeleton ──────────────────────────────────────────────────── */
  let page, root, notice, stage, svg, halos, world, labels, panel, legend, lastFocus = null;
  // What moves: projects drift, moons turn, ships travel, the star spins.
  let sim = 0; // simulated seconds; a new drawing goes on from the same moment
  let M = { projects: [], moons: [], ships: [], spins: [], glows: [] };

  const findRowById = (id) => [...labels.querySelectorAll("[data-open]")].find((n) => n.dataset.open === id) || null;

  const updateNotice = () => {
    if (IS_LIVE) document.title = liveTitle(S.disconnected);
    if (!notice) return;
    if (S.disconnected) {
      notice.className = "notice notice-err";
      notice.innerHTML = 'Sin conexión. Volvé a abrirla con <code>vesapa-galaxy map</code>';
      notice.hidden = false;
    } else if (S.sourceUnavailable) {
      notice.className = "notice notice-warn";
      notice.textContent = "Sin datos de hc por ahora. Reintentando…";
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
      </footer>`;
    root.innerHTML = `
      <header class="bar">
        <h1 class="brand">Galaxia</h1>
        <div class="totals" aria-live="polite"></div>
        <nav class="filter" aria-label="Filtrar por proyecto"></nav>
        <button class="help" type="button" data-legend aria-expanded="false" aria-controls="legend" aria-label="Qué significa cada dibujo" title="Qué significa cada dibujo">?</button>
        <label class="filter-select"><span class="sr">Proyecto</span><select></select></label>
      </header>
      <div class="notice" role="status" aria-live="polite" hidden></div>
      <svg class="defs" width="0" height="0" aria-hidden="true"><defs>${SHARED_DEFS}</defs></svg>
      <main class="stage"><div class="halos" aria-hidden="true"></div><svg class="sky" aria-hidden="true"></svg><div class="world" aria-hidden="true"></div><div class="labels"></div></main>
      <aside class="panel" role="dialog" aria-labelledby="panel-title" hidden></aside>
      <aside class="legend" id="legend" role="dialog" aria-labelledby="legend-title" hidden>${renderLegendHtml(page.ships ? page.ships[0].craft : "")}</aside>
      ${mockFooter}`;
    document.body.append(root);
    notice = root.querySelector(".notice");
    stage = root.querySelector(".stage"); svg = root.querySelector(".sky"); halos = root.querySelector(".halos");
    labels = root.querySelector(".labels"); world = root.querySelector(".world"); panel = root.querySelector(".panel"); legend = root.querySelector(".legend");

    root.addEventListener("click", (e) => {
      const t = e.target.closest("[data-scenario],[data-open],[data-filter],[data-jump],[data-close],[data-open-terminal],[data-more],[data-map],[data-legend],[data-legend-close]");
      if (!legend.hidden && !e.target.closest(".legend") && !(t && "legend" in t.dataset)) toggleLegend(false, false);
      if (!t) return;
      if ("legend" in t.dataset) { toggleLegend(legend.hidden); return; }
      if ("legendClose" in t.dataset) { toggleLegend(false); return; }
      if (t.dataset.scenario && !IS_LIVE) { S.scenario = t.dataset.scenario; S.filter = ""; close(); sim = 0; known = null; turnsOf.clear(); drifts.clear(); page.forget?.(); render(); }
      else if (t.hasAttribute("data-open-terminal")) { openTerminal(); }
      else if ("more" in t.dataset) { S.asList = true; S.filter = t.dataset.more; render(); labels.querySelector("[data-map]")?.focus(); }
      else if ("map" in t.dataset) { const id = S.filter; S.asList = false; S.filter = ""; render(); [...labels.querySelectorAll("[data-more]")].find((n) => n.dataset.more === id)?.focus(); }
      else if (t.dataset.open) open(t.dataset.open);
      else if (t.dataset.jump) {
        const list = scene().workers.filter((w) => w.state === t.dataset.jump);
        if (list.length) open(rawIdOf(list[(list.findIndex((w) => rawIdOf(w) === S.selected) + 1) % list.length]));
      } else if ("filter" in t.dataset) { S.filter = t.dataset.filter; applyFilter(); }
      else close();
    });
    // Pointing at a label or at its moon lights up both and the line between them.
    const pair = (e) => {
      const n = e.type === "pointerout" ? null : e.target.closest?.("[data-open]"), id = n && n.dataset.open;
      M.moons.forEach((m) => [m.el, m.tie, m.label].forEach((x) => x.classList.toggle("paired", m.w._rawId === id)));
    };
    ["pointerover", "pointerout", "focusin"].forEach((k) => stage.addEventListener(k, pair));
    root.querySelector("select").addEventListener("change", (e) => { S.filter = e.target.value; applyFilter(); });
    addEventListener("keydown", (e) => { if (e.key === "Escape") { if (legend.hidden) close(); else toggleLegend(false); } });
  };

  const toggleLegend = (show, refocus = true) => {
    const button = root.querySelector("[data-legend]");
    legend.hidden = !show; button.setAttribute("aria-expanded", String(show));
    if (show) legend.querySelector("h2").focus({ preventScroll: true }); else if (refocus) button.focus({ preventScroll: true });
  };

  const chrome = () => {
    const sc = scene();
    const closedCount = IS_LIVE ? countClosedToday(sc.closed, Date.now()) : DATA.closedToday.length;
    root.querySelector(".totals").innerHTML = renderTotalsHtml(sc, closedCount);
    const ps = sc.projects;
    if (IS_LIVE && S.filter && !ps.some((p) => p._rawId === S.filter)) S.filter = "";
    root.querySelector(".filter").innerHTML = renderFilterButtonsHtml(ps);
    root.querySelector("select").innerHTML = renderFilterOptionsHtml(ps);
    if (!IS_LIVE) {
      root.querySelectorAll("[data-scenario]").forEach((b) => b.setAttribute("aria-pressed", b.dataset.scenario === S.scenario));
      const q = new URLSearchParams(params); q.set("escenario", S.scenario);
      try { history.replaceState(null, "", `?${q}`); } catch (_) { /* file:// may refuse it */ }
    }
  };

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
    if (!w) { close(); return; }
    panel.innerHTML = renderPanelHtml(w, scene(), Date.now(), {
      isLive: IS_LIVE,
      disconnected: S.disconnected,
      openError: S.openError,
      opening: S.opening,
    });
  };

  const open = (id) => {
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

  const openTerminal = async () => {
    if (!IS_LIVE || S.disconnected || S.opening || !S.selected) return;
    const w = byId(S.selected);
    if (!w || !w.live) return;
    S.opening = true;
    S.openError = "";
    renderSelectedPanel();
    const slug = w._rawId;
    try {
      const res = await fetch("/open", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ slug }),
      });
      let body = null;
      try { body = await res.json(); } catch (_) { body = null; }
      if (!res.ok || !body || !body.ok) {
        S.openError = (body && typeof body.error === "string" && body.error) || "No se pudo abrir la terminal.";
      }
    } catch (_) {
      S.openError = "No se pudo conectar con el servidor.";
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
  const close = () => {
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
    `<span class="p-name">${p.id}</span><span class="p-meta">${p.planet ? `<i class="alias">${p.planet}</i>` : ""}${n ? `<span>${n} ${n === 1 ? "worker" : "workers"}</span>` : agoSpan(p.lastActivityMs, p.ago)}</span>`;
  const beltLabel = (n) => `<span class="p-name">Cinturón de asteroides</span><span class="p-meta"><span>${n} ${n === 1 ? "proyecto" : "proyectos"}</span></span>`;
  const dockLabel = (n) => (n > 1 ? `${n} terminaron` : "terminó");
  const moreLabel = (n) => `<span class="l-name">+${n} más</span>`;
  const centralLabel = (c, ws) => `<span class="c-name">Central</span><span class="c-state">${c.state}</span><span class="c-sum">${summary(ws).replace(/(\d) /g, "$1\u00a0")}</span>${c.order ? `<span class="c-order">“${c.order}”</span>${c.ago ? `<span class="c-ago">tu última orden, ${agoSpan(c.orderAtMs, c.ago)}</span>` : ""}` : ""}`;
  // The workers of one planet that get a label and a moon: the ones that matter most, in the order of the list.
  const shown = (ws) => sorted({ workers: ws }).slice(0, LAYOUT.SHOWN);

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

  /* side: l, r = beside the point, growing down; b = centered below. Positions are relative to `into`. */
  const place = (html, x, y, gap, side, o = {}) => {
    const n = document.createElement(o.open || o.jump || "more" in o ? "button" : "div");
    n.className = `label ${o.cls || ""} side-${side}`;
    n.innerHTML = html;
    if (o.open) n.dataset.open = o.open;
    if (o.jump) n.dataset.jump = o.jump;
    if ("more" in o) n.dataset.more = o.more;
    if (o.project) n.dataset.project = o.project;
    if (o.attn) n.dataset.attn = "";
    const px = (v) => `${Math.round(v)}px`, st = n.style;
    if (side === "r") st.left = px(x + gap);
    if (side === "l") st.right = px(-x + gap);
    if (side === "b") { st.left = px(x); st.transform = "translateX(-50%)"; }
    st.top = px(side === "b" ? y + gap : y - 24);
    (o.into || labels).append(n);
    cutOrder(n);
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
  const cluster = (c, p, at, spec, sun) => {
    const id = p._rawId, ws = spec.order, u = c.u, n = c.workers.filter((w) => w._rawProject === id).length;
    const R = f(u * LAYOUT.planetRadius(ws.length)), amp = ws.length ? DRIFT * u : 0;
    const hot = ws.some(attn), led = ws.some((w) => w.kind === "lider");
    const drift = driftOf(id, hot), P = at(hot ? amp * drift.held : 0);
    const ang = (Math.atan2(sun.y - P.y, sun.x - P.x) * 180) / Math.PI + 180;
    const el = group(world, "cl"), lg = group(labels, `lg${c.big ? " big" : ""}`);
    const project = { id, planet: p.planet, sweep: 0, at, P, R, el, lg, hot, active: ws.length > 0, amp: hot ? 0 : amp, phase: drift.phase };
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
        glow(P.x + h.x + own.x, P.y + h.y + own.y, r * 5.5, w.state === "error" ? "love" : "gold");
      }
      if (!host && rx) orbits += `<ellipse class="orbit local" rx="${f(rx)}" ry="${f(rx * FLAT)}"/>`;
      if (!host && rx) reachX = Math.max(reachX, rx);
      if (mo.fixed) { // only the stretch of its wide orbit where it rests
        const left = mo.fixed.x < 0 ? -1 : 1, ox = Math.hypot(mo.fixed.x, mo.fixed.y / FLAT), at0 = (d) => `${f(left * ox * Math.cos(rad(d)))} ${f(ox * FLAT * Math.sin(rad(d)))}`;
        const fade = `fade${clipId++}`, from = left * ox * Math.cos(rad(98));
        orbits += `<linearGradient id="${fade}" gradientUnits="userSpaceOnUse" x1="${f(from)}" y1="0" x2="${f(mo.fixed.x)}" y2="0"><stop offset="0" stop-color="var(--muted)" stop-opacity="0"/><stop offset="1" stop-color="var(--muted)"/></linearGradient>` +
          `<path class="orbit local" style="stroke:url(#${fade})" d="M${at0(-98)}A${f(ox)} ${f(ox * FLAT)} 0 0 ${left > 0 ? 1 : 0} ${at0(-60)}"/>`;
      }
      if (host) { host.el.insertAdjacentHTML("afterbegin", `<ellipse class="orbit local" rx="${f(rx)}" ry="${f(rx * FLAT)}"/>`); }
      const k = Math.ceil(reach(w, probe ? r * 1.5 : r) + 4);
      mo.el = sprite(el, `<g class="shape">${shapeOf(w, r)}</g>`, k, `body moon st-${w.state}`, data(w));
      if (w.state === "working") mo.wake = sprite(el, trailShape(r * (probe ? 0.8 : 1)), Math.ceil(r * 3), "wake-layer", { project: id });
      const side = m.side, sx = m.slot[0] * u, sy = m.slot[1] * u;
      mo.label = place(workerLabel(w), sx, sy, 8, side, { open: w._rawId, project: id, attn: attn(w), cls: `worker st-${w.state}`, into: lg });
      mo.tie = group(el, `tie st-${w.state}`); mo.tie.dataset.project = id; if (attn(w)) mo.tie.dataset.attn = "";
      mo.slot = { x: sx, y: sy - 12 }; mo.edge = reach(w, probe ? r * 1.2 : r) + 2;
      if (c.fresh(w._rawId)) [mo.el, mo.label, mo.tie, mo.wake].forEach((x) => x && x.classList.add("arrive"));
      if (ws.length === 1) project.side = Math.sign(sx);
      models.set(w._rawId, mo); M.moons.push(mo);
    });
    project.sweep = Math.max(0, spec.sweep * u - reachX); // how far the moons reach beyond the orbit
    if (orbits) { const k = Math.ceil(reachX + 2); const o = sprite(el, orbits, k, "orbits", { project: id }); if (hot) o.dataset.attn = ""; }
    sprite(el, planetShape(p.planet, R, ang, page), Math.ceil(R * 1.1 + 2), `body planet ${ws.length ? "" : "quiet"}`, data());
    if (spec.more) place(moreLabel(n - ws.length), spec.more.slot[0] * u, spec.more.slot[1] * u, 8, spec.more.side, { more: id, project: id, cls: "more", into: lg });
    project.name = place(planetLabel(p, n), 0, spec.name * u, 8, "b", { project: id, attn: hot, cls: `planet ${ws.length ? "" : "quiet"}`, into: lg });
  };
  // Quiet projects without a planet, all together: a few small rocks and how many projects they stand for.
  const belt = (c, P, n) => {
    const el = group(world, "cl"), lg = group(labels, "lg"), u = c.u;
    [el, lg].forEach((x) => { x.style.transform = `translate(${f(P.x)}px,${f(P.y)}px)`; });
    [[14, -6, 7], [-12, 5, 6], [-36, -8, 8], [40, 8, 6], [-60, 7, 5], [64, -3, 5], [0, -14, 4]].slice(0, Math.max(3, n)).forEach(([x, y, r], i) => {
      const rock = sprite(el, `<g transform="rotate(${i * 50})">${planetShape("", f(r * u), 0, page)}</g>`, Math.ceil(r * u + 2), "body planet quiet");
      rock.style.transform = `translate(${f(x * u)}px,${f(y * u)}px)`;
    });
    place(beltLabel(n), 0, 18 * u, 8, "b", { more: "", cls: "planet quiet", into: lg });
  };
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
  // Out is an order, back is a report. In the demo one of them is always in the air; with live data they only fly for
  // real events. A ship waits at the planet of whoever needs the user, and one waits at Central while there is
  // something to review.
  const LEG = 9, REST = 6, SLOT = 2 * LEG + REST + 8;
  const addShip = (p, job, more = {}) => {
    const c = M.sky, k = Math.ceil(64 * c.su);
    const el = sprite(world, `<g transform="scale(${f(1.35 * c.su)})"></g>`, k, `ship ${job}`, p ? { project: p.id } : {});
    const s = { p, el, job, order: M.ships.length, port: c.port, dock: c.dock, u: c.su, mini: c.mini, ...more };
    M.ships.push(s);
    return s;
  };
  const ships = (c) => {
    const busy = M.projects.filter((p) => p.active), reviews = c.workers.filter((w) => w.state === "review");
    const flyers = IS_LIVE ? [] : busy.filter((p) => !p.hot && !reviews.some((w) => w._rawProject === p.id));
    busy.forEach((p) => {
      if (p.hot) addShip(p, "held");
      else if (flyers.includes(p)) addShip(p, "flying", { turn: flyers.indexOf(p), n: flyers.length });
    });
    if (reviews.length) {
      const d = c.dock(), from = busy.find((p) => p.id === reviews[0]._rawProject);
      M.dockLabel = place(dockLabel(reviews.length), d.x, d.y + 12, 31 * c.su, d.side || "l", { jump: "review", cls: "dock-label" });
      M.dockRing = sprite(world, `<circle class="frame" r="${f(26 * c.su)}"/>`, Math.ceil(29 * c.su), "dock-ring st-review");
      M.dockRing.style.transform = `translate(${f(d.x)}px,${f(d.y)}px)`;
      addShip(from, "docked", { count: reviews.length });
    }
    air = air.filter((fl) => M.projects.some((p) => p.id === fl.project));
    air.forEach(board);
  };

  /* Flights of live data. */
  const IN_AIR = 3, WAITING = 4, STALE = 30000;
  let air = [], waiting = [], trips = 0;
  // What happened between two states: a ship goes out with an order and comes back with a report.
  const flightsBetween = (prev, next) => {
    const was = new Map(prev.workers.map((w) => [w._rawId, w.state])), done = (s) => s === "review" || s === "stopped";
    return next.workers.filter((w) => w._rawProject).flatMap((w) => {
      const before = was.get(w._rawId), trip = (dir) => [{ project: w._rawProject, dir, review: w.state === "review" }];
      if (before === undefined) return done(w.state) ? [] : trip("out");
      if (w.state === "working" && before !== "working") return trip("out");
      if (done(w.state) && !done(before)) return trip("back");
      return [];
    });
  };
  const queueFlights = (list, now = Date.now()) => {
    if (calm.matches || document.hidden || root.dataset.mode === "small") { waiting = []; return; }
    list.forEach((n) => {
      waiting = waiting.filter((o) => o.project !== n.project || o.dir !== n.dir);
      waiting.push({ ...n, at: now });
    });
    waiting = waiting.slice(-WAITING);
    launch(now);
  };
  const board = (fl) => {
    const s = addShip(M.projects.find((p) => p.id === fl.project), "event", { flight: fl });
    if (fl.bend === undefined) { chart(rectsOf().text.filter((r) => !r.n.classList.contains("dock-label")), [s]); fl.bend = fl.dir === "out" ? s.out : s.back; }
  };
  const launch = (now = Date.now()) => {
    waiting = waiting.filter((n) => now - n.at < STALE && M.projects.some((p) => p.id === n.project && p.active));
    for (const n of [...waiting]) {
      if (air.length >= IN_AIR) return;
      if (air.some((a) => a.project === n.project)) continue;
      waiting.splice(waiting.indexOf(n), 1);
      const fl = { ...n, start: sim, model: trips++ };
      air.push(fl); board(fl);
    }
  };
  const land = () => {
    const over = air.filter((fl) => sim - fl.start >= LEG);
    if (over.length) {
      air = air.filter((fl) => !over.includes(fl));
      M.ships = M.ships.filter((s) => !over.includes(s.flight) || (s.el.remove(), false));
    }
    if (over.length || waiting.length) launch();
  };
  const ease = (x) => x * x * (3 - 2 * x);
  // Pages bring one drawing (ship) or a fleet (ships). It only changes between trips, never in the air.
  const dress = (s, i) => {
    const fleet = page.ships || [{ trail: "", craft: page.ship }], m = i % fleet.length;
    if (m === s.model) return;
    s.model = m; s.el.dataset.model = m;
    s.el.firstElementChild.innerHTML = `<g class="trail">${fleet[m].trail}</g><g class="craft">${fleet[m].craft}</g>`;
  };
  // Both ends of a trip: the port at the star (or the dock) and the parking spot at the planet.
  const ends = (s) => {
    const P = s.p.now || s.p.P, A = s.port(P), len = Math.hypot(P.x - A.x, P.y - A.y) || 1;
    const stop = s.p.R * (s.p.planet === "Saturno" ? 1.2 : 1) + (s.job === "held" ? 26 : 28) * s.u;
    const B = { x: P.x + ((A.x - P.x) / len) * stop, y: P.y + ((A.y - P.y) / len) * stop };
    if (s.job === "held") { // parked under its planet, or across from its stopped moon when the name is right below
      if (s.mini && s.p.side) { B.x = P.x - s.p.side * stop; B.y = P.y; } else { B.x = P.x; B.y = P.y + stop; }
    }
    return { home: s.job === "docked" || (s.flight && s.flight.review && s.flight.dir === "back") ? s.dock() : A, B };
  };
  const curve = (home, B, bend, q) => {
    const mx = (home.x + B.x) / 2 - (B.y - home.y) * bend, my = (home.y + B.y) / 2 + (B.x - home.x) * bend;
    return {
      x: (1 - q) ** 2 * home.x + 2 * q * (1 - q) * mx + q * q * B.x, y: (1 - q) ** 2 * home.y + 2 * q * (1 - q) * my + q * q * B.y,
      tx: 2 * (1 - q) * (mx - home.x) + 2 * q * (B.x - mx), ty: 2 * (1 - q) * (my - home.y) + 2 * q * (B.y - my),
    };
  };
  // Ships go behind the text, so each trip takes the gentlest curve that keeps clear of every label.
  const chart = (texts, list = M.ships.filter((s) => s.job !== "event")) => list.forEach((s) => {
    const { home, B } = ends(s), bends = Array.from({ length: 47 }, (_, i) => f(-0.92 + i * 0.04));
    const inside = (p, pad) => texts.some((r) => p.x > r.x - pad && p.x < r.r + pad && p.y > r.y - pad && p.y < r.b + pad);
    // Touching a label costs far more than passing near it, and a wide detour costs a little.
    const cost = (bend, want) => {
      let n = Math.abs(bend - want);
      for (let q = 0.02; q < 0.99; q += 0.02) { const p = curve(home, B, bend, q); n += inside(p, 27 * s.u) ? 20 : inside(p, 36 * s.u) ? 1 : 0; }
      return n;
    };
    const pick = (want) => bends.map((bend) => [cost(bend, want), bend]).sort((x, y) => x[0] - y[0])[0][1];
    s.out = pick(0.2); s.back = pick(-0.2);
  });
  const moveShip = (s, t, still) => {
    const { home, B } = ends(s);
    let q = 0, dir = 0; // dir: 1 out, -1 back, 0 resting
    // Trips are counted over the whole sky, with one extra step per lap so a planet does not always get the same ship.
    const trip = s.turn + s.n * Math.max(0, Math.floor((t - s.turn * SLOT) / (s.n * SLOT)));
    dress(s, s.job === "flying" ? trip + 1 + Math.floor(trip / 4) : s.flight ? s.flight.model + Math.floor(s.flight.model / 4) : s.order);
    if (s.job === "held") q = 1;
    else if (s.flight) { // it follows the real clock of the sky, not the moment being rehearsed
      const k = ease(Math.max(0, Math.min(1, (sim - s.flight.start) / LEG)));
      dir = s.flight.dir === "out" ? 1 : -1; q = dir > 0 ? k : 1 - k;
    } else if (s.job === "docked") { if (!IS_LIVE && !still && t < LEG) { dir = -1; q = 1 - ease(t / LEG); } }
    else {
      const k = still ? LEG * 0.55 : (((t - s.turn * SLOT) % (s.n * SLOT)) + s.n * SLOT) % (s.n * SLOT);
      if (k < LEG) { dir = 1; q = ease(k / LEG); } else if (k < LEG + REST) q = 1; else if (k < 2 * LEG + REST) { dir = -1; q = 1 - ease((k - LEG - REST) / LEG); }
    }
    const { x, y, tx, ty } = curve(home, B, s.flight ? s.flight.bend ?? 0.2 : dir < 0 || s.job === "docked" ? s.back ?? -0.2 : s.out ?? 0.2, q);
    let a = (Math.atan2(ty, tx) * 180) / Math.PI + (dir < 0 ? 180 : 0);
    if (s.job !== "flying" && !dir) a = -90;
    // The only report is still on its way: nothing is waiting at Central yet.
    const coming = s.job === "docked" && IS_LIVE && s.count === 1 && air.some((fl) => fl.review && fl.dir === "back");
    s.el.style.transform = `translate(${f(x)}px,${f(y)}px) rotate(${f(a)}deg)`;
    const look = coming ? "coming" : dir > 0 ? "out" : dir < 0 ? "back" : "rest";
    if (look !== s.look) {
      s.look = look; s.el.dataset.look = look;
      if (s.job === "docked") [M.dockRing, M.dockLabel].forEach((n) => n.classList.toggle("waiting", look !== "rest"));
    }
    // A resting flyer is inside its port: it only shows while it travels or waits at the planet.
    const seen = !coming && (dir || q === 1 || s.job === "docked") ? 1 : 0;
    if (seen !== s.seen) { s.seen = seen; s.el.style.visibility = seen ? "" : "hidden"; }
  };

  /* ── Position of everything at simulated second t ───────────────────── */
  const seek = (t, still = false) => {
    M.projects.forEach((p) => {
      p.now = p.amp ? p.at(p.amp * Math.sin(t * SWAY + p.phase)) : p.P;
      if (p.amp || !p.set) {
        p.set = true;
        p.el.style.transform = `translate(${f(p.now.x)}px,${f(p.now.y)}px)`;
        p.lg.style.transform = `translate(${f(p.now.x)}px,${f(p.now.y)}px)`;
      }
    });
    M.moons.forEach((m) => {
      const a = m.a - m.speed * t, h = m.host;
      const ox = m.fixed ? m.fixed.x : Math.cos(a) * m.rx, oy = m.fixed ? m.fixed.y : Math.sin(a) * m.ry;
      m.x = (h ? h.x : 0) + ox; m.y = (h ? h.y : 0) + oy;
      if (m.done && !m.speed && !(h && h.speed)) return;
      m.done = true;
      const z = (h ? h.z : 20) + (oy < 0 ? -1 : 1) * (h ? 1 : 8);
      if (z !== m.z) { m.z = z; m.el.style.zIndex = z; }
      m.el.style.transform = `translate(${f(m.x)}px,${f(m.y)}px)`;
      if (m.wake) { // along its own orbit, away from where it is going
        const fx = m.fixed ? ox : Math.cos(a), fy = m.fixed ? oy / FLAT : Math.sin(a);
        m.wake.style.zIndex = z - 1;
        m.wake.style.transform = `translate(${f(m.x)}px,${f(m.y)}px) rotate(${f((Math.atan2(-fx * FLAT, fy) * 180) / Math.PI)}deg)`;
      }
      const dx = m.x - m.slot.x, dy = m.y - m.slot.y, d = Math.hypot(dx, dy);
      m.tie.style.transform = `translate(${f(m.slot.x)}px,${f(m.slot.y)}px) rotate(${f((Math.atan2(dy, dx) * 180) / Math.PI)}deg) scaleX(${f(Math.max(0, d - m.edge))})`;
      // Far from its label the hairline steps back instead of crossing the whole system.
      if (!attn(m.w)) m.tie.style.setProperty("--far", f(Math.max(0.2, Math.min(1, 1.5 - d / (260 * m.u)))));
    });
    M.ships.forEach((s) => moveShip(s, t, still));
    M.spins.forEach((n) => { n.el.style.transform = `translate(${n.x}px,${n.y}px) ${n.sway ? `rotate(${(n.sway * Math.sin(t / 24)).toFixed(3)}deg)` : `rotate(${f(n.spin * t)}deg)`}`; });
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
    seek(0, true);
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
    occupied.push(rect(n, stage.getBoundingClientRect()));
  };
  // Closed tasks go to free sky, always in the same spots for the same window.
  // Oldest first, so a new one takes a new spot and the others stay.
  const closedStars = () => (!IS_LIVE ? DATA.closedToday : scene().closed.filter((t) => isSameLocalDay(t.closedAtMs)).sort((a, b) => a.closedAtMs - b.closedAtMs)
    .map((t) => ({ id: t._rawId, name: t.slug, at: new Date(t.closedAtMs).toTimeString().slice(0, 5) })));
  const scatter = (c, stars, box = { x: 0, y: 0, w: c.W, h: c.H }) => {
    const busy = occupied.map((r) => ({ x: r.x - 26, y: r.y - 22, r: r.r + 26, b: r.b + 22 }));
    const halton = (i, b) => { let v = 0, k = 1; while (i) { k /= b; v += k * (i % b); i = Math.floor(i / b); } return v; };
    const spots = [], min = Math.sqrt((box.w * box.h) / Math.max(9, stars.length)) * 0.55;
    for (let i = 7; i < 900 && spots.length < stars.length; i++) {
      const x = box.x + 24 + halton(i, 2) * (box.w - 48), y = box.y + 24 + halton(i, 3) * (box.h - 48);
      if (busy.some((r) => x > r.x && x < r.r && y > r.y && y < r.b)) continue;
      if (c.blocked && c.blocked(x, y)) continue;
      if (spots.some((s) => Math.hypot(s.x - x, s.y - y) < min * (1 - i / 1200))) continue;
      spots.push({ x, y });
    }
    return spots;
  };

  /* ── Compact list ───────────────────────────────────────────────────── */
  const list = () => {
    labels.innerHTML = renderListHtml(scene(), Date.now(), { isLive: IS_LIVE, page, back: S.asList && naturalMode() !== "small" });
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
  let before = new Map(); // where each moon was in the last drawing
  let known = null; // workers in the last drawing of the map; null before the first one

  // level: 0 everything, 1 without nicknames, 2 compact (only for pages that bring a compact layout).
  const draw = (mode, level) => {
    root.dataset.mode = mode;
    root.dataset.level = level;
    root.classList.toggle("tight", level > 0);
    root.classList.toggle("mini", level > 1);
    root.classList.toggle("alert", scene().workers.some(attn));
    M = { projects: [], moons: [], ships: [], spins: [], glows: [] };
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
    c.fresh = (id) => known !== null && !known.has(id);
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
    (back.sun || []).forEach((l) => { const el = sprite(world, l.html, l.k, `sunlayer ${l.cls || ""}`); M.spins.push({ el, x: f(l.x), y: f(l.y), spin: l.spin || 0, sway: l.sway }); });
    M.sky = { su: c.su, mini: c.mini, port: back.port, dock: back.dock };
    ships({ ...c, dock: back.dock });
    const hits = rehearse(back.tight);
    if (!hits.length) back.keep?.();
    chart(rectsOf().text.filter((r) => !r.n.classList.contains("dock-label")));
    (back.bands || []).forEach((points, i) => bandLabel(BANDS[i], points));
    const stars = closedStars(), spots = scatter(c, stars, back.starBox);
    svg.insertAdjacentHTML("beforeend", `<g class="closed-sky">${spots.map((s, i) => {
      // Whoever was a moon until now travels to its new place as a star.
      const from = stars[i].id !== undefined && before.get(stars[i].id), star = closedStar(s.x, s.y, 7 + (i % 3), stars[i]);
      return from ? `<g class="born" style="--fx:${f(from.x - s.x)}px;--fy:${f(from.y - s.y)}px">${star}</g>` : star;
    }).join("")}</g>`);
    M.glows = [...halos.querySelectorAll(".glow, .breath")];
    // Labels of the same project travel together, so their boxes are kept relative to it.
    labels.querySelectorAll(".label").forEach((n) => { n.room = roomOf(n); });
    M.boxes = M.projects.flatMap((p) => [...p.lg.children].map((n) => { const b = rect(n, stage.getBoundingClientRect()); return { p, x: b.x - p.now.x, y: b.y - p.now.y, r: b.r - p.now.x, b: b.b - p.now.y }; }));
    return hits;
  };

  const render = () => {
    const prevList = labels.querySelector(".list"), listScroll = prevList ? prevList.scrollTop : 0, panelScroll = panel.scrollTop;
    const focused = captureFocus();
    if (root.dataset.mode !== "small") before = new Map(M.moons.map((m) => [m.w._rawId, { x: m.project.now.x + m.x, y: m.project.now.y + m.y }]));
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
    known = IS_LIVE && !S.liveScene ? null : new Set(scene().workers.map((w) => w._rawId));
    renderOpenPanel(panelScroll);
    applyFilter(); markSelected();
    const nextList = labels.querySelector(".list");
    if (nextList) nextList.scrollTop = listScroll;
    restoreFocus(focused);
    if (root.dataset.mode !== "small") { seek(sim); launch(); } else { air = []; waiting = []; }
    motion();
  };
  const renderOpenPanel = (scroll) => {
    if (!S.selected) return;
    if (!byId(S.selected)) { close(); return; }
    renderSelectedPanel(); panel.scrollTop = scroll; dock();
  };

  // Everything that decides where things go. While it stays the same, a new state only changes texts.
  let drawn = "";
  const signature = () => {
    const sc = scene();
    return JSON.stringify([root.dataset.mode, stage.clientWidth, stage.clientHeight, sc.central.open, !!sc.central.order, sc.projects.map((p) => [p._rawId, p.planet, band(p)]),
      sc.workers.map((w) => [w._rawId, w._rawProject, w._rawParent, w._rawReviews, w.kind, w.state, w.alias]), IS_LIVE ? closedStars().map((t) => t.id) : 0]);
  };
  const setText = (n, html) => {
    if (n.html !== html) { n.html = html; n.innerHTML = html; cutOrder(n); }
    return n.offsetWidth <= n.room.w && n.offsetHeight <= n.room.h;
  };
  // New texts in their places. False when one of them outgrew its room, and the map has to be drawn again.
  const retext = () => {
    const sc = scene(), ok = [];
    M.moons.forEach((m) => {
      const w = byId(m.w._rawId), steps = String(m.w.steps) !== String(w.steps);
      m.w = w; ok.push(setText(m.label, workerLabel(w)));
      if (steps) m.el.querySelector(".shape").innerHTML = shapeOf(w, m.r, page);
    });
    M.projects.forEach((m) => ok.push(setText(m.name, planetLabel(sc.projects.find((p) => p._rawId === m.id), sc.workers.filter((w) => w._rawProject === m.id).length))));
    ok.push(setText(labels.querySelector(".central-label"), centralLabel(sc.central, sc.workers)));
    return ok.every(Boolean);
  };
  const update = () => {
    const notices = notice.hidden; updateNotice();
    if (root.dataset.mode === "small" || notices !== notice.hidden || signature() !== drawn || !retext()) { render(); return; }
    const focused = captureFocus(), scroll = panel.scrollTop;
    chrome(); renderOpenPanel(scroll); applyFilter(); markSelected(); restoreFocus(focused);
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
      const prev = S.liveScene;
      S.liveScene = adaptLiveState(raw, Date.now());
      update();
      if (!first && prev) queueFlights(flightsBetween(prev, S.liveScene));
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
      if (!S.disconnected) {
        S.disconnected = true;
        update();
      }
    });
  };

  /* ── Motion: one loop, 30 fps at most, off when hidden or when reduced motion is on ── */
  const calm = HAS_DOM && typeof matchMedia === "function" ? matchMedia("(prefers-reduced-motion: reduce)") : { matches: false, addEventListener() {} };
  let raf = 0, last = 0, pace = 1, pointer = null;
  // The sky holds still while the user is about to pick something.
  const holding = () => {
    if (!panel.hidden) return true;
    const focus = document.activeElement;
    if (focus && labels.contains(focus) && focus.matches(":focus-visible")) return true;
    if (!pointer) return false;
    const o = stage.getBoundingClientRect(), x = pointer.x - o.left, y = pointer.y - o.top;
    return M.moons.some((m) => Math.hypot(m.project.now.x + m.x - x, m.project.now.y + m.y - y) < m.r + 60) ||
      (M.boxes || []).some((b) => x > b.p.now.x + b.x - 28 && x < b.p.now.x + b.r + 28 && y > b.p.now.y + b.y - 28 && y < b.p.now.y + b.b + 28);
  };
  const loop = (t) => {
    raf = requestAnimationFrame(loop);
    if (t - last < 1000 / 30 - 1) return;
    const dt = Math.min(0.1, (t - last) / 1000); last = t;
    const goal = holding() ? 0 : root.classList.contains("alert") ? 0.5 : scene().workers.length ? 1 : 0.35;
    pace += (goal - pace) * Math.min(1, dt * 3.5);
    if (goal === 0 && pace < 0.01) pace = 0;
    if (pace) { sim += dt * pace; land(); seek(sim); }
    const b = f(0.82 + 0.18 * Math.cos(t / 1100));
    M.glows.forEach((n) => { n.style.opacity = b; });
  };
  const motion = () => {
    cancelAnimationFrame(raf); raf = 0;
    if (root.dataset.mode === "small") return;
    if (calm.matches) { seek(0, true); M.glows.forEach((n) => { n.style.opacity = 1; }); } else if (!document.hidden) raf = requestAnimationFrame(loop);
  };

  const tickClocks = () => {
    if (document.hidden || !root) return;
    // Time alone can move a project to a further orbit, turn the day, or make a text outgrow its room.
    if (IS_LIVE && root.dataset.mode !== "small" && (signature() !== drawn || !retext())) render();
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
    if (IS_LIVE && S.liveScene) {
      const closedEl = root.querySelector(".closed-total b");
      if (closedEl) closedEl.textContent = String(countClosedToday(S.liveScene.closed, nowMs));
    }
  };

  const mount = (p) => {
    page = p; build();
    root.addEventListener("pointermove", (e) => { pointer = { x: e.clientX, y: e.clientY }; });
    document.documentElement.addEventListener("pointerleave", () => { pointer = null; });
    let size = "", wait = 0;
    const onSize = () => {
      const now = `${innerWidth}x${innerHeight}x${screen.width}x${screen.height}x${devicePixelRatio}`;
      if (now === size) return; size = now; cancelAnimationFrame(wait); wait = requestAnimationFrame(render);
    };
    addEventListener("resize", onSize);
    size = `${innerWidth}x${innerHeight}x${screen.width}x${screen.height}x${devicePixelRatio}`;
    render();
    if (IS_LIVE) connectEvents();
    document.fonts?.ready.then(render);
    document.addEventListener("visibilitychange", motion);
    calm.addEventListener("change", motion);
    setInterval(tickClocks, 15000);
  };

  const api = {
    mount, cluster, shown, workerLabel, planetLabel, DRIFT, moreLabel, beltLabel, dockLabel, centralLabel, belt, flightsBetween, place, glow, mark, stateText, sorted, attn, f, rad, shapeOf, planetShape, PLANETS, SHARED_DEFS,
    escapeHtml, adaptLiveState, formatDuration, formatAgo, isSameLocalDay, countClosedToday, liveTitle,
    renderTotalsHtml, renderFilterButtonsHtml, renderFilterOptionsHtml, renderListHtml, renderPanelHtml, renderLegendHtml, summary,
    STATE,
    get closed() { return IS_LIVE ? (S.liveScene ? S.liveScene.closed : []) : (DATA ? DATA.closedToday : []); },
    check(t) { cancelAnimationFrame(raf); seek(t); return collisions(); }, // used by the screenshots script
  };

  if (typeof module !== "undefined" && module.exports) {
    module.exports = api;
  } else if (global) {
    global.Galaxy = api;
  }
})(typeof window !== "undefined" ? window : globalThis);
