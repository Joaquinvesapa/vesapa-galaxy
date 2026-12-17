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
    { id: "tema-ghostty", alias: "Europa", project: "vesapa-dots", kind: "worker", state: "working", steps: [5, 6], minutes: 33, branch: "orq/tema-ghostty" },
    { id: "importar-fotos", alias: "Tritón", project: "agos-25", kind: "worker", state: "working", steps: null, minutes: 12, branch: "orq/importar-fotos" },
  ];

  // planet: the real planet that lends its name. Mercurio and Venus have no moons, so only quiet projects use them.
  // hours: time since the last activity. It only counts for projects without workers.
  const projects = (over = {}) => [
    { id: "vesapa-galaxy", planet: "Saturno", hours: 0 }, { id: "vesapa-dots", planet: "Júpiter", hours: 0 }, { id: "agos-25", planet: "Neptuno", hours: 0 },
    { id: "revista-bio-online", planet: "Urano", hours: 2, ago: "hace 2 horas" },
    { id: "vesapa-pi", planet: "Mercurio", hours: 120, ago: "hace 5 días" },
    { id: "arca-judith", planet: "Venus", hours: 504, ago: "hace 3 semanas" },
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
    const names = ["vesapa-galaxy", "vesapa-dots", "agos-25", "revista-bio-online", "vesapa-pi", "arca-judith", "herdr-core", "cortex", "notas", "portafolio-2026", "api-turnos", "lab"];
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
    return {
      label: "A medida", central: q.get("central") === "0" ? { open: false, state: "no está abierta", order: "" } : { state: n ? "escuchando" : "en reposo", order: (q.get("orden") || order).replace(/[<>&"]/g, ""), ago: "hace 48 min" },
      projects: Array.from({ length: count }, (_, i) => { const id = names[i % 12] + (i > 11 ? `-${i}` : ""), [hours, ago] = ages[i % 4]; return { id, planet: planets[i] || "", hours: busy.has(id) ? 0 : hours, ago }; }),
      workers: list,
    };
  };
  const made = custom();

  window.GALAXY_DATA = {
    closedToday,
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
          "vesapa-dots": { hours: 3, ago: "hace 3 horas" },
          "agos-25": { hours: 26, ago: "ayer" },
        }),
        workers: [],
      },
    },
  };
})();
