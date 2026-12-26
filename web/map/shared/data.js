/* Made-up demo data. No real sessions here. */
(function () {
  const closedToday = [
    ["spawn-defaults", "09:12"], ["agy-run-dir", "09:40"], ["notas-delegacion", "10:25"],
    ["hc-rows", "11:03"], ["tildes-portada", "11:48"], ["limpiar-waybar", "12:30"],
    ["indice-autores", "14:15"], ["tests-kill", "15:02"], ["readme-v2", "15:37"],
  ].map(([name, at]) => ({ name, at }));

  // alias: a real moon of the project's planet (or, for a verifier, a probe that visited it).
  // It is a nickname: the id (task slug) is what the user types in commands.
  // state: working | needs | error | review | stopped. now: what it is doing at this moment, if it says. steps: [done, total], or null when the worker reports none.
  const workers = [
    { id: "cierre-lideres", alias: "Titán", project: "vesapa-galaxy", kind: "lider", state: "working", steps: [3, 7], minutes: 48, now: "Corriendo los tests del cierre", branch: "orq/cierre-lideres" },
    { id: "cierre-anidado", alias: "Rea", project: "vesapa-galaxy", kind: "worker", parent: "cierre-lideres", state: "working", steps: [1, 4], minutes: 21, branch: "orq/cierre-anidado" },
    { id: "repro-worktree", alias: "Encélado", project: "vesapa-galaxy", kind: "worker", parent: "cierre-lideres", state: "working", steps: null, minutes: 17, branch: "orq/repro-worktree" },
    { id: "aviso-al-padre", alias: "Jápeto", project: "vesapa-galaxy", kind: "worker", state: "review", steps: [5, 5], minutes: 64, branch: "orq/aviso-al-padre" },
    { id: "verifica-aviso", alias: "Cassini", project: "vesapa-galaxy", kind: "verificador", reviews: "aviso-al-padre", state: "working", steps: [4, 6], minutes: 9, branch: "orq/verifica-aviso" },
    { id: "tema-ghostty", alias: "Europa", project: "paper-trail", kind: "worker", state: "working", steps: [5, 6], minutes: 33, branch: "orq/tema-ghostty" },
    { id: "importar-fotos", alias: "Tritón", project: "harbor", kind: "worker", state: "working", steps: null, minutes: 12, branch: "orq/importar-fotos" },
  ];

  // planet: the real planet that lends its name. Mercurio and Venus have no moons, so only quiet projects use them.
  // hours: time since the last activity. It only counts for projects without workers.
  const projects = (over = {}) => [
    { id: "vesapa-galaxy", planet: "Saturno", hours: 0 }, { id: "paper-trail", planet: "Júpiter", hours: 0 }, { id: "harbor", planet: "Neptuno", hours: 0 },
    { id: "field-notes-online", planet: "Urano", hours: 2, ago: "hace 2 horas" },
    { id: "tiny-shop", planet: "Mercurio", hours: 120, ago: "hace 5 días" },
    { id: "lumen-board", planet: "Venus", hours: 504, ago: "hace 3 semanas" },
  ].map((p) => ({ ...p, ...(over[p.id] || {}) }));

  const patch = (changes) => workers.map((w) => ({ ...w, ...(changes[w.id] || {}) }));
  const order = "Arreglá el cierre de los líderes y verificalo aparte";

  /* Any other case from the address, so a person can look at it too:
   * ?proyectos=8&workers=5 [&reparto=uno|todos] [&lider=1] [&verificador=1] [&alerta=1] [&central=0] [&pasos=1]
   * [&estados=working,review,needs] [&orden=texto]
   * reparto: every worker on the first project, or dealt among all (default). alerta: some of them need the user. */
  const custom = () => {
    const q = new URLSearchParams(location.search);
    if (!q.has("proyectos")) return null;
    const count = Math.min(40, Math.max(0, Number(q.get("proyectos")) || 0)), n = count ? Math.min(60, Math.max(0, Number(q.get("workers")) || 0)) : 0;
    const planets = ["Saturno", "Júpiter", "Neptuno", "Urano", "Marte", "Tierra", "Venus", "Mercurio"], moons = ["Titán", "Rea", "Encélado", "Jápeto", "Dione", "Tetis"];
    const probes = ["Cassini", "Juno", "Voyager 2", "Herschel", "Perseverance", "Landsat", "Venera 9", "Messenger"];
    const names = ["vesapa-galaxy", "paper-trail", "harbor", "field-notes-online", "tiny-shop", "lumen-board", "atlas-core", "meadow", "tides", "lighthouse-2026", "api-clocks", "kit"];
    const tasks = ["cierre-lideres", "aviso-al-padre", "repro-worktree", "cierre-anidado", "importar-fotos", "tema-ghostty", "mapa-orbitas", "tests"];
    const ages = [[2, "hace 2 horas"], [120, "hace 5 días"], [504, "hace 3 semanas"], [5, "hace 5 horas"]];
    const list = Array.from({ length: n }, (_, i) => {
      const at = q.get("reparto") === "uno" ? 0 : i % count, first = at === 0 && i > 0;
      const w = { id: tasks[i % 8] + (i > 7 ? `-${i}` : ""), alias: moons[i] || "", project: names[at % 12] + (at > 11 ? `-${at}` : ""), kind: "worker", state: ["working", "review", "working", "stopped", "working"][i % 5], steps: q.get("pasos") && i % 3 ? [i % 4, 5] : null, minutes: 7 + i * 13, branch: `orq/${tasks[i % 8]}` };
      if (q.get("lider") && i === 0) { w.kind = "lider"; w.state = "working"; }
      if (q.get("lider") && first && i < 4) w.parent = tasks[0];
      const asked = (q.get("estados") || "").split(",")[i];
      if (["working", "review", "stopped", "needs", "error"].includes(asked)) w.state = asked;
      if (asked === "needs" || asked === "error") Object.assign(w, { ask: "te pregunta", reason: "¿Uso la API vieja o la nueva?", waiting: 3 });
      if (q.get("alerta") && i % 4 === 1) Object.assign(w, { state: "needs", ask: "te pregunta", reason: "¿Uso la API vieja o la nueva?", waiting: 3 });
      if (q.get("alerta") && i % 4 === 2) Object.assign(w, { state: "error", reason: "Falló el enlace: ya existe otro archivo de tema", waiting: 6 });
      return w;
    });
    if (q.get("verificador") && list.length) {
      const v = list.length > 1 ? list[list.length - 1] : list[0];
      const host = list.find((x) => x !== v && x.project === v.project && x.kind !== "lider" && !x.parent)
        || list.find((x) => x !== v && x.project === v.project && x.kind !== "lider");
      const pIdx = names.indexOf(v.project);
      v.kind = "verificador";
      v.parent = "";
      v.reviews = host ? host.id : "cerrada";
      v.alias = probes[pIdx >= 0 ? pIdx % probes.length : 0] || "";
      if (q.get("pasos")) v.steps = [4, 6];
    }
    const busy = new Set(list.map((w) => w.project));
    // disenos=N: invented designs on the first projects, in the shape the server sends. Every other one is chosen.
    const ids = ["login-nuevo", "panel-ventas", "portada", "alta-de-cuenta-con-nombre-largo", "tablero", "ajustes"];
    const rawDesigns = Array.from({ length: count ? Math.min(6, Number(q.get("disenos")) || 0) : 0 }, (_, i) => ({
      id: ids[i], project: names[(i % count) % 12] + (i % count > 11 ? `-${i % count}` : ""), brief: "Un pedido inventado", chosen: i % 2 ? "01-a.html" : null,
      designer: null, artboards: [{ file: "01-a.html", title: "Una", width: 1280, height: 800, tradeoff: "Inventada", version: 1 }], requests: [],
    }));
    return {
      rawDesigns,
      label: "A medida", central: q.get("central") === "0" ? { open: false, state: "no está abierta", order: "" } : { state: n ? "escuchando" : "en reposo", order: (q.get("orden") || order).replace(/[<>&"]/g, ""), ago: "hace 48 min" },
      projects: Array.from({ length: count }, (_, i) => { const id = names[i % 12] + (i > 11 ? `-${i}` : ""), [hours, ago] = ages[i % 4]; return { id, planet: planets[i] || "", hours: busy.has(id) ? 0 : hours, ago }; }),
      workers: list,
    };
  };
  const made = custom();

  /* The buttons that make things happen. The demo turns into the JSON the server would send, and every button returns a
   * whole new one, so the page goes through the same code as with live data. */
  const MIN = 60000, ASK = { "pide permiso": "permission", "te pregunta": "question" };
  const iso = (ms) => new Date(ms).toISOString();
  const state = (sc, closed) => {
    const now = Date.now(), ago = /(\d+) (min|hora)/.exec(sc.central.ago || "") || [0, 0, "min"];
    return {
      centrals: sc.central.open === false ? [] : [{ state: "idle", order: { text: sc.central.order, at: iso(now - ago[1] * (ago[2] === "min" ? 1 : 60) * MIN) } }],
      projects: sc.projects.map((p) => ({ id: p.id, planet: p.planet, last_activity: iso(now - p.hours * 60 * MIN) })),
      workers: sc.workers.map((w) => ({ slug: w.id, alias: w.alias, project: w.project, role: w.kind, parent: w.parent, reviews: w.reviews, state: w.state, ask: ASK[w.ask], message: w.reason || w.now, live: true, steps: w.steps, branch: w.branch, created_at: iso(w.createdAtMs), state_since: iso(now - (w.waiting || 0) * MIN) })),
      closed: closed.map((t, i) => { const at = new Date(now); at.setHours(...t.at.split(":"), 0, 0); return { slug: t.name, project: "", closed_at: iso(Math.min(at.getTime(), now - (closed.length - i) * MIN)) }; }),
    };
  };
  const NEW = ["importar-datos", "pantalla-inicio", "tests-de-carga", "menu-teclado", "ajustar-colores", "migrar-notas", "arreglar-enlaces", "medir-tiempos"];
  let count = 0, latest = "";
  const busy = (s) => s.projects.filter((p) => s.workers.some((w) => w.project === p.id)), quiet = (s) => s.projects.filter((p) => !busy(s).includes(p));
  const hero = (s) => busy(s).find((p) => p.id === latest) || busy(s)[0];
  // Nobody that still has others below, and first the ones that are over.
  const next = (s, ok) => [...s.workers].sort((a, b) => (b.project === latest) - (a.project === latest)).filter((w) => ok(w) && !s.workers.some((x) => x.parent === w.slug || x.reviews === w.slug)).sort((a, b) => (a.state === "working") - (b.state === "working"))[0];
  const worker = (project) => { const i = count++; return { slug: NEW[i % 8] + (i > 7 ? `-${i}` : ""), alias: "", project, role: "worker", state: "working", live: true, steps: [i % 3, 4 + (i % 3)], branch: `orq/${NEW[i % 8]}`, created_at: iso(Date.now()) }; };
  const shut = (s, gone) => ({ ...s, workers: s.workers.filter((w) => !gone(w)), closed: [...s.closed, ...s.workers.filter(gone).map((w, i) => ({ slug: w.slug, project: w.project, closed_at: iso(Date.now() + i) }))],
    projects: s.projects.map((p) => (s.workers.some((w) => w.project === p.id) ? { ...p, last_activity: iso(Date.now()) } : p)) });
  const ACTS = {
    start: (s) => { const p = quiet(s).find((x) => x.planet) || quiet(s)[0]; if (!p) return null; return () => { latest = p.id; return { ...s, workers: [...s.workers, worker(p.id), worker(p.id)] }; }; },
    add: (s) => { const p = hero(s); return p && (() => ({ ...s, workers: [...s.workers, worker(p.id)] })); },
    finish: (s) => { const w = next(s, (x) => x.state === "working"); return w && (() => ({ ...s, workers: s.workers.map((x) => (x === w ? { ...w, state: "review" } : x)) })); },
    close: (s) => { const w = next(s, () => true); return w && (() => shut(s, (x) => x === w)); },
    stop: (s) => { const p = hero(s); return p && (() => shut(s, (x) => x.project === p.id)); },
  };
  const demo = {
    acts: { start: "Arrancar proyecto", add: "Sumar worker", finish: "Terminar worker", close: "Cerrar worker", stop: "Cerrar proyecto" },
    state, can: (s, k) => !!ACTS[k](s), act: (s, k) => { const go = ACTS[k](s); return go ? go() : s; },
  };

  window.GALAXY_DATA = {
    closedToday, demo,
    custom: !!made,
    scenarios: {
      ...(made ? { medida: made } : {}),
      trabajando: {
        label: "Trabajando",
        central: { state: "escuchando", order, ago: "hace 48 min" },
        projects: projects(), workers: patch({}),
      },
      necesitan: {
        label: "Te necesitan",
        central: { state: "escuchando", order, ago: "hace 48 min" },
        projects: projects(),
        workers: patch({
          "importar-fotos": { state: "needs", ask: "pide permiso", reason: "Quiere leer un archivo fuera de su carpeta", waiting: 4 },
          "repro-worktree": { state: "needs", ask: "te pregunta", reason: "¿Uso la API vieja o la nueva?", waiting: 2 },
          "tema-ghostty": { state: "error", reason: "Falló el enlace: ya existe otro archivo de tema", waiting: 6 },
        }),
      },
      quieto: {
        label: "Todo quieto",
        central: { state: "en reposo", order, ago: "hace 3 horas" },
        projects: projects({
          "vesapa-galaxy": { hours: 0.7, ago: "hace 40 min" },
          "paper-trail": { hours: 3, ago: "hace 3 horas" },
          "harbor": { hours: 26, ago: "ayer" },
        }),
        workers: [],
      },
    },
  };
})();
