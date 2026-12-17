/* Made-up demo data. No real sessions here. */
(function () {
  const closedToday = [
    ["spawn-defaults", "09:12"], ["agy-run-dir", "09:40"], ["notas-delegacion", "10:25"],
    ["hc-rows", "11:03"], ["tildes-portada", "11:48"], ["limpiar-waybar", "12:30"],
    ["indice-autores", "14:15"], ["tests-kill", "15:02"], ["readme-v2", "15:37"],
  ].map(([name, at]) => ({ name, at }));

  // alias: a real moon of the project's planet (or, for a verifier, a probe that visited it).
  // It is a nickname: the id (task slug) is what the user types in commands.
  // state: working | needs | error | review. steps: [done, total], or null when the worker reports none.
  const workers = [
    { id: "cierre-lideres", alias: "Titán", project: "vesapa-galaxy", kind: "lider", state: "working", steps: [3, 7], minutes: 48, branch: "orq/cierre-lideres" },
    { id: "cierre-anidado", alias: "Rea", project: "vesapa-galaxy", kind: "worker", parent: "cierre-lideres", state: "working", steps: [1, 4], minutes: 21, branch: "orq/cierre-anidado" },
    { id: "repro-worktree", alias: "Encélado", project: "vesapa-galaxy", kind: "worker", parent: "cierre-lideres", state: "working", steps: null, minutes: 17, branch: "orq/repro-worktree" },
    { id: "aviso-al-padre", alias: "Jápeto", project: "vesapa-galaxy", kind: "worker", state: "review", steps: [5, 5], minutes: 64, reason: "Terminó y espera tu revisión.", branch: "orq/aviso-al-padre" },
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

  window.GALAXY_DATA = {
    closedToday,
    scenarios: {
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
