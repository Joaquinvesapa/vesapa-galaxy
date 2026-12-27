/* The Designer view: one tab for each active design, a board with its proposals and a side panel to choose and
 * ask for changes. The engine gives it each new state; every text that comes from a design is already escaped
 * there. File names travel raw (_rawFile) for URLs, requests and keys, and only the escaped ones reach HTML. */
(function (global) {
  if (typeof document === "undefined") return;
  const Board = global.GalaxyBoard, LIVE = document.documentElement.dataset.live === "1";
  const POST_TIMEOUT_MS = 10000, WALK_WATCH_MS = 100, TAB_MS = 400;
  const esc = (s) => global.Galaxy.escapeHtml(s);

  let designs = [], waiting = 0, info = { attention: 0, disconnected: false }, current = null, view = null, entry = null, fly = 0;
  let asked = new URLSearchParams(location.search).get("design"); // the place to come back to after a reload
  const memory = new Map(); // design -> what it remembers: camera, selection, what the user is writing
  const nodes = new Map(); // key of a frame on the board -> { el, version }
  let walk = null; // the proposal that is being walked through: { file, version, frame, held, tabbed, byKey, watch }

  const remember = (id) => {
    if (!memory.has(id)) memory.set(id, { cam: null, sel: null, before: null, pick: false, pin: null, draft: "", versions: new Map(), fresh: new Set(), lost: null, chosen: null, error: "", busy: false });
    return memory.get(id);
  };
  const design = () => designs.find((d) => d._rawId === current);
  const artboard = (d, m) => d.artboards.find((a) => a._rawFile === m.sel) || d.artboards[0];

  const setUrl = (id) => {
    const q = new URLSearchParams(location.search);
    if (id) q.set("design", id); else q.delete("design");
    try { history.replaceState(null, "", q.toString() ? `?${q}` : location.pathname); } catch (_) { /* file:// may refuse it */ }
  };

  // HTML that changes only when it is different, so a button under the pointer or the keyboard stays.
  const setHtml = (node, html) => {
    if (node.html === html) return;
    const held = node.contains(document.activeElement) && document.activeElement.dataset;
    node.html = html; node.innerHTML = html;
    if (held) [...node.querySelectorAll("button")].find((b) => ["do", "art", "design"].every((k) => b.dataset[k] === held[k]))?.focus({ preventScroll: true });
  };

  const note = (html) => {
    document.querySelector(".dv-note")?.remove();
    const n = document.createElement("div"); n.className = "dv-note"; n.setAttribute("role", "status"); n.innerHTML = html;
    document.body.append(n); setTimeout(() => n.remove(), 6000);
  };

  /* ── Skeleton ───────────────────────────────────────────────────────── */
  const build = () => {
    view = document.createElement("section"); view.className = "dv"; view.hidden = true; view.setAttribute("role", "dialog"); view.setAttribute("aria-label", "Designer");
    view.innerHTML = `<header class="dv-top"><button class="dv-back" type="button" data-do="back">‹ Mapa</button><nav class="dv-tabs" role="tablist"></nav><span class="dv-alerts" aria-live="polite"></span></header>
      <div class="dv-board" tabindex="0" aria-label="Tablero"><div class="dv-world"></div><p class="dv-empty" hidden>Todavía no hay propuestas. El diseñador las está haciendo.</p>
        <div class="dv-zoom"><button type="button" data-do="out" aria-label="Alejar">−</button><button type="button" data-do="full" class="pct" aria-label="Tamaño real"></button><button type="button" data-do="in" aria-label="Acercar">+</button><button type="button" data-do="all">Ver todo</button><button type="button" data-do="one">Ver esta</button></div></div>
      <aside class="dv-side">
        <div class="dv-list"></div><div class="dv-info"></div><div class="acts dv-main"></div><div class="dv-central" role="status"></div>
        <div class="dv-ask"><h3></h3><textarea maxlength="2000" aria-label="Pedir un cambio" placeholder="Por ejemplo: hacela más compacta"></textarea><div class="acts"></div><p class="dv-error" role="alert"></p></div>
        <div class="dv-coms"></div><button class="dv-end" type="button" data-do="end">Terminar este diseño</button>
      </aside>
      <div class="dv-walk" role="dialog" aria-modal="true" hidden>
        <header><b></b><span role="status"></span><small>Rueda para recorrer · Esc para volver</small><button type="button" class="pri" data-do="leave">Volver</button></header>
        <div class="dv-stage" tabindex="-1"><div class="dv-screen"></div></div>
      </div>`;
    document.body.append(view);
    view.querySelector("textarea").addEventListener("input", (e) => { if (current) remember(current).draft = e.target.value; });
    view.addEventListener("click", click);
    listen(view.querySelector(".dv-board"));
  };
  const $ = (q) => view.querySelector(q);

  /* ── Camera ─────────────────────────────────────────────────────────── */
  const places = (d, m) => Board.places(d.artboards.map((a) => ({ file: a._rawFile, width: a.width, height: a.height, hasPrevious: a.hasPrevious })), m.before);
  const put = () => {
    const m = remember(current), c = m.cam, board = $(".dv-board"), world = $(".dv-world");
    if (!c) return;
    world.style.transform = `translate(${c.x}px,${c.y}px) scale(${c.s})`; world.style.setProperty("--s", c.s);
    world.querySelectorAll(".dv-cap").forEach((n) => { n.style.transform = `scale(${1 / c.s})`; });
    $(".pct").textContent = `${Math.round(c.s * 100)}%`;
    const dots = 24 * Math.max(0.5, c.s * 2);
    board.style.backgroundPosition = `${c.x}px ${c.y}px`; board.style.backgroundSize = `${dots}px ${dots}px`;
  };
  const goTo = (to, smooth = true) => {
    cancelAnimationFrame(fly);
    const m = remember(current), from = m.cam, t0 = performance.now();
    if (!from || !smooth || matchMedia("(prefers-reduced-motion: reduce)").matches) { m.cam = to; put(); return; }
    const step = (t) => {
      const k = Math.max(0, Math.min(1, (t - t0) / 260)), e = 1 - (1 - k) ** 3;
      m.cam = { x: from.x + (to.x - from.x) * e, y: from.y + (to.y - from.y) * e, s: from.s + (to.s - from.s) * e }; put();
      if (k < 1) fly = requestAnimationFrame(step);
    };
    fly = requestAnimationFrame(step);
  };
  const camera = (how, some) => { const b = $(".dv-board"); return how(some, b.clientWidth, b.clientHeight); };
  const all = (smooth = true) => { const d = design(); if (d && d.artboards.length) goTo(camera(Board.fit, places(d, remember(current))), smooth); };
  const one = (smooth = true) => { const d = design(), m = remember(current); if (d && d.artboards.length) goTo(camera(Board.read, places(d, m).filter((p) => p.file === artboard(d, m)._rawFile)), smooth); };
  const zoom = (k, cx, cy) => {
    cancelAnimationFrame(fly);
    const m = remember(current), b = $(".dv-board");
    if (!m.cam) return;
    m.cam = Board.zoomAt(m.cam, k, cx ?? b.clientWidth / 2, cy ?? b.clientHeight / 2); put();
  };
  const move = (dx, dy) => { const m = remember(current); if (!m.cam) return; cancelAnimationFrame(fly); m.cam = Board.pan(m.cam, dx, dy); put(); };

  /* ── Board: each frame stays in the page while its version does not change ── */
  const drawWorld = (d, m) => {
    const world = $(".dv-world"), placed = places(d, m), by = new Map(d.artboards.map((a) => [a._rawFile, a]));
    const key = (p) => `${d._rawId}/${Board.frameKey(p)}`;
    const loaded = new Map([...nodes].filter(([k]) => k.startsWith(`${d._rawId}/`)).map(([k, n]) => [k.slice(d._rawId.length + 1), n.version]));
    const plan = Board.frames(loaded, placed, d.artboards.map((a) => ({ file: a._rawFile, version: a.version })));
    const wanted = new Set(placed.map(key)), load = new Set(plan.load);
    nodes.forEach((n, k) => { if (!wanted.has(k)) { n.el.remove(); nodes.delete(k); } });
    placed.forEach((p) => {
      const a = by.get(p.file);
      let n = nodes.get(key(p));
      if (!n) {
        const el = document.createElement("div");
        el.innerHTML = `<div class="dv-cap"></div><iframe sandbox="" inert tabindex="-1"></iframe><div class="dv-line"></div><div class="dv-pins"></div>`;
        n = { el, version: null }; nodes.set(key(p), n); world.append(el);
      }
      n.el.className = `dv-art ${p.was ? "was" : d.chosen === p.file ? "chosen" : p.file === artboard(d, m)._rawFile ? "sel" : ""}`;
      if (n.flash && !p.was) n.el.classList.add("flash");
      n.el.dataset.file = p.file; if (p.was) n.el.dataset.was = "";
      n.el.style.cssText = `left:${p.x}px;top:0;width:${p.w}px;height:${p.h}px`;
      if (load.has(Board.frameKey(p))) { // a new frame in place of the old one: changing its src would add to the history
        const old = n.el.querySelector("iframe"), frame = document.createElement("iframe");
        frame.setAttribute("sandbox", "");
        frame.setAttribute("inert", ""); // nor the keyboard gets into it
        frame.setAttribute("tabindex", "-1");
        frame.src = LIVE ? Board.frameUrl(d._rawId, p.file, a.version, p.was) : "about:blank";
        if (n.version !== null && !p.was) { n.flash = true; n.el.classList.add("flash"); setTimeout(() => { n.flash = false; n.el.classList.remove("flash"); }, 1400); }
        old.replaceWith(frame); n.version = a.version;
      }
      const frame = n.el.querySelector("iframe");
      frame.width = p.w; frame.height = p.h; frame.title = a._rawTitle;
      const mark = p.was ? "<span>antes del último cambio</span>" : d.chosen === p.file ? `<span class="ok">✓ elegida</span>` : m.fresh.has(p.file) ? `<span class="new">● cambió recién</span>` : "";
      setHtml(n.el.querySelector(".dv-cap"), `<b>${a.title}</b>${mark}`);
      const pins = p.was ? "" : d.requests.filter((r) => r._rawFile === p.file && r.x !== null).map((r) => `<span class="dv-pin ${r.done ? "done" : ""}" style="left:${r.x}%;top:${r.y}%">${r.n}</span>`).join("") +
        (m.pin && m.pin.file === p.file ? `<span class="dv-pin" style="left:${m.pin.x}%;top:${m.pin.y}%">+</span>` : "");
      setHtml(n.el.querySelector(".dv-pins"), pins);
    });
    $(".dv-empty").hidden = d.artboards.length > 0;
  };

  /* ── Walking through a proposal: one frame at the height of a screen, which takes the mouse to scroll ── */
  const sizeWalk = () => {
    const a = design().artboards.find((x) => x._rawFile === walk.file), stage = $(".dv-stage"), screen = $(".dv-screen");
    const { s, w, h } = Board.walkSize(a.width, stage.clientWidth, stage.clientHeight);
    screen.style.width = `${w * s}px`; screen.style.height = `${h * s}px`;
    walk.frame.width = w; walk.frame.height = h; walk.frame.style.transform = `scale(${s})`;
  };

  const drawWalk = (d) => {
    const a = d.artboards.find((x) => x._rawFile === walk.file);
    if (!a) { const file = walk.file; leave(); note(`La propuesta <b>${esc(file)}</b> ya no está.`); return; }
    setHtml($(".dv-walk b"), a.title);
    $(".dv-walk").setAttribute("aria-label", `Recorrer ${a._rawTitle}`);
    if (walk.version !== a.version) { // a new frame, as on the board
      /* walk frame */
      const frame = document.createElement("iframe");
      frame.setAttribute("sandbox", "");
      frame.src = LIVE ? Board.frameUrl(d._rawId, walk.file, a.version, false) : "about:blank";
      /* end of walk frame */
      $(".dv-screen").replaceChildren(frame);
      if (walk.version !== null) setHtml($(".dv-walk [role=status]"), "El diseñador publicó una versión nueva.");
      walk.frame = frame; walk.version = a.version; walk.byKey = false;
    }
    walk.frame.title = a._rawTitle;
    sizeWalk();
  };

  /* A sandboxed frame keeps the keys to itself, Escape too: after a click in it, the focus comes back. It stays
   * there when Tab took it, so that the keyboard can scroll; Shift+Tab goes back. A click in a window that was not
   * focused sends no event here, hence the watch. */
  const reclaim = () => {
    if (!walk) return;
    if (document.activeElement !== walk.frame) { walk.byKey = false; return; }
    walk.byKey ||= performance.now() - walk.tabbed < TAB_MS;
    if (!walk.byKey) $(".dv-stage").focus({ preventScroll: true });
  };
  const behind = (on) => [".dv-top", ".dv-board", ".dv-side"].forEach((q) => { $(q).inert = on; });

  const enter = () => {
    const d = design(), m = remember(current);
    if (!d.artboards.length) return;
    walk = { file: artboard(d, m)._rawFile, version: null, frame: null, held: document.activeElement, tabbed: -Infinity, byKey: false, watch: setInterval(reclaim, WALK_WATCH_MS) };
    setHtml($(".dv-walk [role=status]"), "");
    $(".dv-walk").hidden = false; behind(true);
    drawWalk(d);
    $('[data-do="leave"]').focus({ preventScroll: true });
  };
  // The board was not touched: camera, selection and what was written are as they were.
  const leave = () => {
    if (!walk) return;
    const { held, watch } = walk;
    walk = null; clearInterval(watch);
    $(".dv-screen").replaceChildren(); $(".dv-walk").hidden = true; behind(false);
    const to = held?.isConnected && held !== document.body ? held : $('[data-do="walk"]') || $(".dv-board");
    to.focus({ preventScroll: true });
  };

  /* ── Header and side panel ──────────────────────────────────────────── */
  const STEP = { done: "hecho, en la misma propuesta", working: "el diseñador lo está haciendo", arrived: "llegó, todavía no lo empezó", "no-designer": "llegó, pero no hay diseñador" };
  const status = (d, m, a) => {
    const pending = d.requests.filter((r) => r._rawFile === a._rawFile && !r.done).at(-1);
    const alone = !d.designer || !d.designer.live ? " No hay diseñador trabajando en este diseño." : "";
    if (pending) {
      const step = Board.progress(d, pending);
      if (step === "no-designer") return "Tu pedido llegó. No hay diseñador: pedile a la Central que ponga uno.";
      if (step === "working") return `Tu pedido llegó. El diseñador está en eso: edita <b>${a.file}</b>, el mismo archivo.`;
      return "Tu pedido llegó. La Central se lo pasa al diseñador.";
    }
    if (m.fresh.has(a._rawFile)) return `Listo el cambio en <b>${a.title}</b>.${m.lost === a._rawFile ? " Como cambió, hay que volver a elegirla." : ""}${alone}`;
    if (d.chosen === a._rawFile) return `Elegiste <b>${a.title}</b>. Quedó anotado para la Central. Podés seguir pidiendo cambios.${alone}`;
    const chosen = d.artboards.find((x) => x._rawFile === d.chosen);
    if (chosen) return `Elegiste <b>${chosen.title}</b>.${alone}`;
    return `${d.artboards.length === 1 ? "Hay 1 propuesta" : `Hay ${d.artboards.length} propuestas`}. Elegí una o pedí cambios.${alone}`;
  };

  const drawChrome = (d, m) => {
    setHtml($(".dv-tabs"), designs.map((x) => `<button class="dv-tab ${x.wait ? "wait" : ""}" type="button" role="tab" aria-selected="${x === d}" data-design="${x.id}">${x.id} <small>${x.project}</small></button>`).join(""));
    setHtml($(".dv-alerts"), `${info.disconnected ? `<span class="dv-off">Sin conexión</span>` : ""}${info.attention ? `<button type="button" class="dv-need" data-do="back">${info.attention === 1 ? "1 te necesita" : `${info.attention} te necesitan`} · ver en el mapa</button>` : ""}`);
    const off = m.busy || info.disconnected ? " disabled" : "", a = d.artboards.length ? artboard(d, m) : null;
    setHtml($(".dv-list"), `<h3>Propuestas</h3><p class="dv-brief">${d.brief}</p>${d.artboards.map((x) => `<button type="button" data-art="${x.file}" aria-pressed="${x === a}"><span>${x.title}</span>${d.chosen === x._rawFile ? `<span class="ok">✓</span>` : `<span>${x.width} × ${x.height}</span>`}</button>`).join("")}`);
    ["info", "main", "central", "ask", "coms"].forEach((k) => { $(k === "main" ? ".dv-main" : `.dv-${k}`).hidden = !a; });
    setHtml($(".dv-end"), "Terminar este diseño"); $(".dv-end").disabled = !!off;
    const box = $(".dv-ask textarea"); if (box.value !== m.draft) box.value = m.draft;
    $(".dv-board").classList.toggle("pick", m.pick);
    if (!a) return;
    setHtml($(".dv-info"), `<h2>${a.title}</h2><p>${a.tradeoff}</p>`);
    setHtml($(".dv-main"), `${d.chosen === a._rawFile ? `<button type="button" data-do="unchoose"${off}>✓ Elegida · cambiar</button>` : `<button type="button" class="pri" data-do="choose"${off}>Elegir esta</button>`}<button type="button" data-do="walk"${info.disconnected ? " disabled" : ""}>Recorrer</button>${a.hasPrevious ? `<button type="button" data-do="before">${m.before === a._rawFile ? "Ocultar el antes" : "Ver antes"}</button><button type="button" data-do="undo"${off}>Deshacer cambio</button>` : ""}`);
    setHtml($(".dv-central"), `<b>Central</b><br>${status(d, m, a)}`);
    setHtml($(".dv-ask h3"), "Pedir un cambio");
    setHtml($(".dv-ask .acts"), `<button type="button" data-do="send"${off}>Enviar a Central</button><button type="button" data-do="pin">${m.pick ? "Tocá el diseño…" : m.pin ? "Mover el punto" : "Marcar un punto"}</button>`);
    setHtml($(".dv-error"), m.error ? esc(m.error) : "");
    setHtml($(".dv-coms"), d.requests.filter((r) => r._rawFile === a._rawFile).reverse().map((r) => `<div class="dv-com ${r.done ? "done" : ""}"><i>${r.n}</i><div>${r.text}<small>${STEP[Board.progress(d, r)]}</small></div></div>`).join(""));
  };

  const draw = () => {
    const d = design(); if (!d) return;
    const m = remember(current);
    if (!d.artboards.some((a) => a._rawFile === m.sel)) m.sel = d.artboards[0]?._rawFile ?? null;
    drawWorld(d, m); drawChrome(d, m);
    if (!m.cam && d.artboards.length) one(false); else put();
    if (walk) drawWalk(d);
  };

  /* ── Opening, closing and actions ───────────────────────────────────── */
  const show = (id) => {
    if (!designs.some((d) => d._rawId === id)) return;
    if (!view) build();
    const was = view.hidden;
    if (current !== id) leave();
    current = id; view.hidden = false; setUrl(id);
    if (was) { global.Galaxy.pause(true); document.querySelector(".app").inert = true; }
    draw(); $(".dv-board").focus({ preventScroll: true });
  };
  const hide = () => {
    if (!view || view.hidden) return;
    const id = current;
    leave();
    view.hidden = true; current = null; setUrl(null);
    nodes.forEach((n) => n.el.remove()); nodes.clear();
    document.querySelector(".app").inert = false; global.Galaxy.pause(false);
    ([...document.querySelectorAll(".app [data-design]")].find((n) => n.dataset.design === id) || entry)?.focus({ preventScroll: true });
  };

  const send = async (action, more = {}) => {
    const d = design(); if (!d) return false;
    const m = remember(d._rawId);
    if (m.busy) return false;
    m.busy = true; m.error = ""; draw();
    let error = "";
    try {
      const { ok, body } = await global.Galaxy.postJson("/design", { id: d._rawId, action, ...more }, POST_TIMEOUT_MS);
      if (!ok || !body || !body.ok) error = (body && typeof body.error === "string" && body.error) || "No se pudo guardar.";
    } catch (err) {
      error = err && err.name === "AbortError" ? "El servidor no respondió a tiempo." : "No se pudo conectar con el servidor.";
    }
    m.busy = false; m.error = error;
    if (current === d._rawId) draw();
    return !error;
  };

  const acts = {
    back: hide, walk: enter, leave, in: () => zoom(1.25), out: () => zoom(0.8), all: () => all(), one: () => one(),
    full: () => { const m = remember(current); if (m.cam) zoom(1 / m.cam.s); },
    choose: () => send("choose", { file: artboard(design(), remember(current))._rawFile }),
    unchoose: () => send("unchoose"),
    undo: () => send("undo", { file: artboard(design(), remember(current))._rawFile }),
    before: () => { const m = remember(current), file = artboard(design(), m)._rawFile; m.before = m.before === file ? null : file; draw(); one(); },
    pin: () => { const m = remember(current); m.pick = !m.pick; draw(); },
    end: () => send("end"),
    async send() {
      const d = design(), m = remember(current), box = $(".dv-ask textarea"), text = box.value.trim();
      if (!text) return box.focus();
      const file = artboard(d, m)._rawFile, pin = m.pin && m.pin.file === file ? m.pin : null, written = box.value;
      if (await send("change", { file, text, ...(pin ? { x: pin.x, y: pin.y } : {}) })) {
        if (m.draft === written) m.draft = ""; // what was written meanwhile stays
        if (m.pin === pin) m.pin = null;
        m.pick = false; if (current === d._rawId) draw();
      }
    },
  };

  function click(e) {
    const t = e.target.closest("[data-do],[data-art],[data-design]"); if (!t || t.disabled) return;
    if (t.dataset.design !== undefined) show(t.dataset.design);
    else if (t.dataset.do) acts[t.dataset.do]();
    else {
      const m = remember(current), file = t.dataset.art;
      if (design().artboards.some((x) => x._rawFile === file)) { m.sel = file; m.pin = null; draw(); one(); }
    }
  }
  // Moving around: drag anywhere, wheel or two fingers to pan, ctrl + wheel or pinch to zoom where the pointer is.
  const listen = (board) => {
    let hold = null;
    const pointers = new Map();
    board.addEventListener("pointerdown", (e) => {
      if (e.button > 0 || e.target.closest(".dv-zoom")) return;
      const m = remember(current); if (!m.cam) return;
      cancelAnimationFrame(fly); pointers.set(e.pointerId, e);
      hold = { x: e.clientX, y: e.clientY, cam: { ...m.cam }, moved: false, on: e.target.closest(".dv-art") };
      board.setPointerCapture(e.pointerId); board.focus({ preventScroll: true }); e.preventDefault();
    });
    board.addEventListener("pointermove", (e) => {
      if (!hold || !pointers.has(e.pointerId)) return;
      const r = board.getBoundingClientRect(), m = remember(current);
      if (pointers.size === 2) {
        const [a, b] = [...pointers.values()], was = Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY);
        pointers.set(e.pointerId, e);
        const [c, d] = [...pointers.values()], now = Math.hypot(c.clientX - d.clientX, c.clientY - d.clientY);
        if (was) zoom(now / was, (c.clientX + d.clientX) / 2 - r.left, (c.clientY + d.clientY) / 2 - r.top);
        hold.moved = true; return;
      }
      const dx = e.clientX - hold.x, dy = e.clientY - hold.y;
      if (!hold.moved && Math.hypot(dx, dy) < 4) return;
      hold.moved = true; board.classList.add("drag"); m.cam = Board.pan(hold.cam, dx, dy); put();
    });
    const drop = (e) => {
      pointers.delete(e.pointerId);
      if (!hold) return;
      if (pointers.size) { const [p] = pointers.values(), m = remember(current); hold = { ...hold, x: p.clientX, y: p.clientY, cam: { ...m.cam } }; return; }
      const h = hold; hold = null; board.classList.remove("drag");
      if (h.moved || e.type !== "pointerup" || !h.on || !h.on.isConnected) return;
      const m = remember(current), file = h.on.dataset.file;
      if (m.pick && h.on.dataset.was === undefined) {
        m.pin = { file, ...Board.pointAt(h.on.getBoundingClientRect(), e.clientX, e.clientY) }; m.pick = false; m.sel = file; draw();
        view.querySelector("textarea").focus({ preventScroll: true }); return;
      }
      if (file !== m.sel) { m.sel = file; m.pin = null; draw(); }
    };
    board.addEventListener("pointerup", drop); board.addEventListener("pointercancel", drop);
    board.addEventListener("dblclick", (e) => { if (!e.target.closest(".dv-zoom")) one(); });
    board.addEventListener("wheel", (e) => {
      e.preventDefault();
      const r = board.getBoundingClientRect(), k = e.deltaMode === 1 ? 32 : 1;
      if (e.ctrlKey || e.metaKey) return zoom(Board.wheelFactor(e.deltaY * k), e.clientX - r.left, e.clientY - r.top);
      const sideways = e.shiftKey && !e.deltaX;
      move(-(sideways ? e.deltaY : e.deltaX) * k, -(sideways ? 0 : e.deltaY) * k);
    }, { passive: false });
  };

  addEventListener("keydown", (e) => {
    if (!view || view.hidden) return;
    if (walk) {
      if (e.key === "Escape") { e.stopImmediatePropagation(); e.preventDefault(); leave(); } else if (e.key === "Tab") walk.tabbed = performance.now();
      return;
    }
    if (e.key === "Escape" && e.repeat) return; // the key that left a walk, still held, does not close the view too
    if (e.key === "Escape") { e.stopImmediatePropagation(); if (remember(current).pick) acts.pin(); else hide(); return; }
    if (e.target.closest?.("textarea, input") || e.altKey || e.ctrlKey || e.metaKey) return;
    const pan = { ArrowLeft: [80, 0], ArrowRight: [-80, 0], ArrowUp: [0, 80], ArrowDown: [0, -80] }[e.key];
    const act = { "+": "in", "=": "in", "-": "out", 0: "full", 1: "all", 2: "one" }[e.key];
    if (pan) { e.preventDefault(); move(...pan); } else if (act) { e.preventDefault(); acts[act](); }
  }, true);

  addEventListener("blur", () => setTimeout(reclaim)); // the focus went into a frame
  addEventListener("resize", () => { if (walk) sizeWalk(); });

  // The mark on the map and the button of the header.
  document.addEventListener("click", (e) => {
    const t = e.target.closest(".app [data-design], .app [data-designer]"); if (!t) return;
    if (t.dataset.design !== undefined) show(t.dataset.design);
    else show((designs.find((d) => d.wait) || designs[0])?._rawId);
  });

  const drawEntry = () => {
    const help = document.querySelector(".app .help");
    if (!designs.length) { entry?.remove(); entry = null; return; }
    if (!entry) { entry = document.createElement("button"); entry.type = "button"; entry.className = "to-designer"; entry.dataset.designer = ""; }
    setHtml(entry, `Designer${waiting ? ` <b>${waiting}</b>` : ""}`);
    entry.title = `${designs.length} en curso${waiting ? `, ${waiting} esperan que elijas` : ""}`;
    if (!entry.isConnected && help) help.before(entry);
  };

  // What the state says changed: versions that went up, and a choice that a change took away.
  const follow = (d) => {
    const m = remember(d._rawId), versions = d.artboards.map((a) => ({ file: a._rawFile, version: a.version }));
    const changed = Board.changed(m.versions, versions);
    changed.forEach((file) => m.fresh.add(file));
    if (m.chosen && !d.chosen && changed.includes(m.chosen)) m.lost = m.chosen;
    if (d.chosen) m.lost = null;
    m.chosen = d.chosen;
    m.versions = new Map(versions.map((a) => [a.file, a.version]));
    if (m.before && !d.artboards.some((a) => a._rawFile === m.before && a.hasPrevious)) m.before = null;
  };

  const update = (scene, now) => {
    info = { attention: scene.workers.filter((w) => w.state === "needs" || w.state === "error").length, disconnected: now.disconnected };
    designs = scene.designs || []; waiting = designs.filter((d) => d.wait).length;
    designs.forEach(follow);
    drawEntry();
    if (current && !design()) {
      const gone = current, next = designs[0];
      memory.delete(gone);
      if (next) show(next._rawId); else hide();
      note(`El diseño <b>${esc(gone)}</b> terminó.`);
    } else if (current) draw();
    if (asked !== null && now.ready) {
      const id = asked; asked = null;
      if (designs.some((d) => d._rawId === id)) show(id);
      else { setUrl(null); note(`No hay un diseño activo con el ID <b>${esc(id)}</b>.`); }
    }
  };

  global.GalaxyDesigns = { update };
})(typeof window !== "undefined" ? window : globalThis);
