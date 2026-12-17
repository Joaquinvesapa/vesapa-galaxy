(() => {
  const { cluster, place, glow, f, rad } = Galaxy;

  // Saturn's system, in units of c.u: orbit radius, resting angle, and the fixed place of each label.
  const SATURN = {
    "cierre-lideres": { r: 190, a: 180, slot: [-292, 0], side: "l" },
    "cierre-anidado": { r: 52, a: 225, slot: [-292, -78], side: "l" },
    "repro-worktree": { r: 84, a: 140, slot: [-292, 78], side: "l" },
    "aviso-al-padre": { at: [206, -226], slot: [282, -256], side: "r" },
    "verifica-aviso": { r: 46, a: 30, slot: [282, -186], side: "r" },
  };
  const single = (id, side) => ({ [id]: { r: 88, a: side === "r" ? -24 : 204, slot: [side === "r" ? 112 : -112, -18], side } });

  // The same system for small windows: shorter orbits, and labels of a single line.
  const SATURN_MINI = {
    "cierre-lideres": { r: 120, a: 180, slot: [-206, 0], side: "l" },
    "cierre-anidado": { r: 38, a: 225, slot: [-206, -58], side: "l" },
    "repro-worktree": { r: 60, a: 140, slot: [-206, 58], side: "l" },
    "aviso-al-padre": { at: [136, -152], slot: [206, -176], side: "r" },
    "verifica-aviso": { r: 40, a: 30, slot: [206, -118], side: "r" },
  };
  const singleMini = (id, side) => ({ [id]: { r: 66, a: side === "r" ? -24 : 204, slot: [side === "r" ? 98 : -98, -8], side } });

  // Angle of every project on its orbit. It only drifts a little around it; the distance is what changes, with time.
  const VIEW = {
    landscape: {
      center: [0.53, 0.5], rings: [[0.56, 0.52], [0.72, 0.69], [0.84, 0.81], [0.94, 0.9]],
      at: { "vesapa-galaxy": 180, "vesapa-dots": -40, "agos-25": 38, "revista-bio-online": -104, "vesapa-pi": 100, "arca-judith": -146 },
      dots: "r", agos: "r", bandAt: -72,
    },
    square: {
      center: [0.5, 0.5], rings: [[0.8, 0.55], [0.84, 0.7], [0.87, 0.82], [0.94, 0.91]],
      at: { "vesapa-galaxy": -90, "vesapa-dots": 152, "agos-25": 28, "revista-bio-online": 102, "vesapa-pi": 48, "arca-judith": 130 },
      dots: "r", agos: "l", bandAt: -34,
    },
    tall: {
      center: [0.5, 0.13], rings: [[0.72, 0.46], [0.8, 0.68], [0.88, 0.75], [0.96, 0.8]],
      at: { "vesapa-galaxy": 90, "vesapa-dots": 160, "agos-25": 20, "revista-bio-online": 112, "vesapa-pi": 60, "arca-judith": 96 },
      dots: "r", agos: "l", bandAt: 76,
    },
  };

  const MINI = {
    landscape: { ...VIEW.landscape, center: [0.55, 0.47], rings: [[0.53, 0.56], [0.72, 0.74], [0.84, 0.84], [0.95, 0.93]] },
    square: { ...VIEW.square, center: [0.5, 0.5] },
    tall: VIEW.tall,
  };

  // The fleet, seen from above and flying to the right. Each trip takes the next one.
  const both = (d) => `<g>${d}</g><g transform="scale(1 -1)">${d}</g>`;
  const SHIPS = [
    { // the house rocket
      trail: '<path d="M-8 -2.4L-44 0L-8 2.4Z"/>',
      craft: '<path class="fin" d="M-3 -3.4L-10 -8L-8 -2ZM-3 3.4L-10 8L-8 2Z"/><path class="hull" d="M11 0C7 -4 -1 -4.8 -8 -3.4V3.4C-1 4.8 7 4 11 0Z"/><circle class="glass" cx="3.4" r="1.7"/>',
    },
    { // tall steel ship: ogive nose, four flaps, dark heat shield on one side
      trail: '<path d="M-15 -3L-54 0L-15 3Z"/>',
      craft: both('<path class="fin" d="M-5 -3.4L-11 -8.6H-15.4V-3.4ZM11 -2.6L7.4 -6.6H4.6V-3.4Z"/>') +
        '<path class="hull" d="M18 0C15 -2.7 11 -3.9 6 -3.9H-15V3.9H6C11 3.9 15 2.7 18 0Z"/><path class="shade" d="M18 0C15 2.7 11 3.9 6 3.9H-15V0.6H6C11 0.6 15 0.4 18 0Z"/><path class="seam" d="M-9 -3.9V0.6M-3 -3.9V0.6M3 -3.9V0.6"/>',
    },
    { // round freighter: two prongs ahead, cockpit on one side, wide engine behind
      trail: '<path d="M-9.4 -5.6L-40 0L-9.4 5.6Z"/>',
      craft: '<path class="fin" d="M1 7L7.6 9.6V12.6L-1.5 10Z"/><circle class="hull" cx="8.6" cy="11.2" r="2.5"/><path class="glass" d="M9 9.7A1.6 1.6 0 0 1 9 12.7Z"/>' +
        both('<path class="hull" d="M3 -9.4L17 -4.6V-1.7H6Z"/>') + '<circle class="hull" r="10.4"/><path class="seam" d="M0 -10.4V-3.4M0 3.4V10.4M-7.4 -7.4L-2.4 -2.4M-7.4 7.4L-2.4 2.4M3.4 0H10"/><circle class="shade" r="3.4"/><circle class="seam" r="6.8"/><circle class="shade" cx="4.6" cy="-5.6" r="2.3"/><path class="burn" d="M-9.2 -4.9A10.4 10.4 0 0 0 -9.2 4.9"/>',
    },
    { // fighter: long nose, crossed wings with a gun on each tip, four engines
      trail: both('<path d="M-11 -5.6L-36 -4.2L-11 -2.8Z"/>'),
      craft: both('<path class="fin" d="M-1 -3L-5 -12.4H-9.6V-3Z"/><path class="hull" d="M1.4 -3L-1.6 -14H-6.4V-3Z"/><path class="stripe" d="M-1.1 -10.4L-0.4 -8H-6.4V-10.4Z"/><path class="gun" d="M-8 -14H8"/><rect class="shade" x="-11" y="-5.8" width="9.4" height="3.1" rx="1"/>') +
        '<path class="hull" d="M20 -0.9L3 -2.7H-9.4V2.7H3L20 0.9Z"/><path class="glass" d="M4.6 -1.3L0 -1.7V1.7L4.6 1.3Z"/><circle class="stripe" cx="-2.4" r="1.2"/>',
    },
  ];

  Galaxy.mount({
    id: "01",
    mini: true,
    ships: SHIPS,
    render(c) {
      const view = c.mode === "tall" ? "tall" : c.wideSky ? "landscape" : "square", v = (c.mini ? MINI : VIEW)[view];
      const sun = { x: c.W * v.center[0], y: c.H * v.center[1] };
      const rx = (i) => (v.rings[i][0] * c.W) / 2, ry = (i) => v.rings[i][1] * (view === "tall" ? c.H : c.H / 2);
      const on = (i, a, s = 0) => { a += (s / rx(i)) * 57.3; return { x: sun.x + rx(i) * Math.cos(rad(a)), y: sun.y + ry(i) * Math.sin(rad(a)) }; };
      let svg = "";
      v.rings.forEach((_, i) => {
        svg += `<ellipse class="orbit ${i ? "far" : ""}" cx="${f(sun.x)}" cy="${f(sun.y)}" rx="${f(rx(i))}" ry="${f(ry(i))}"/>`;
      });
      const r = 40 * (c.mini ? Math.max(c.u, 0.7) : c.u);
      glow(sun.x, sun.y, r * (c.alert ? 4 : 6.5), "rose");
      // The star: a ball with slow granules, and two ragged coronas turning against each other.
      const flames = (n, a, b, seed) => Array.from({ length: n * 2 }, (_, j) => {
        const q = j % 2 ? a : a + (b - a) * (0.35 + 0.65 * Math.abs(Math.sin(j * seed))), t = (j * Math.PI) / n;
        return `${j ? "L" : "M"}${f(q * Math.cos(t))} ${f(q * Math.sin(t))}`;
      }).join("") + "Z";
      const grains = [[-0.4, -0.3, 0.26], [0.3, -0.5, 0.18], [0.45, 0.2, 0.28], [-0.2, 0.5, 0.22], [-0.65, 0.2, 0.14], [0.05, 0, 0.16]]
        .map(([x, y, k]) => `<ellipse class="grain" cx="${f(x * r)}" cy="${f(y * r)}" rx="${f(k * r)}" ry="${f(k * r * 0.6)}"/>`).join("");
      const layer = (html, spin, cls) => ({ html, spin, cls, k: Math.ceil(r * 1.8), x: sun.x, y: sun.y });
      const body = [layer(`<path class="flame" d="${flames(34, r * 1.02, r * 1.5, 1.7)}"/>`, 0.9), layer(`<path class="flame" d="${flames(23, r * 1.02, r * 1.7, 2.9)}"/>`, -0.6),
        layer(`<circle r="${f(r)}" fill="url(#sun-ball)"/>${grains}`, 1.6)];
      place(`<span class="c-name">Central</span><span class="c-state">${c.central.state}</span><span class="c-order">“${c.central.order}”</span><span class="c-ago">tu última orden, ${c.central.ago}</span>`,
        sun.x, sun.y, r * 1.5 + 10, "b", { cls: "central-label central" });
      const one = c.mini ? singleMini : single, name = c.mini ? 62 : 72;
      const specs = { "vesapa-galaxy": c.mini ? { moons: SATURN_MINI, name: 126 } : { moons: SATURN, name: 180 }, "vesapa-dots": { moons: one("tema-ghostty", v.dots), name }, "agos-25": { moons: one("importar-fotos", v.agos), name } };
      c.projects.forEach((p) => cluster(c, p, (s) => on(p.band, v.at[p.id], s), specs[p.id] || { moons: {}, name: 20 }, sun));
      const port = (P) => { const d = Math.hypot(P.x - sun.x, P.y - sun.y); return { x: sun.x + ((P.x - sun.x) / d) * r * 1.5, y: sun.y + ((P.y - sun.y) / d) * r * 1.5 }; };
      const dock = () => ({ x: sun.x + r * 2.5, y: sun.y - r * 0.9, side: "r" });
      const near = [...Array(120).keys()].map((k) => v.bandAt + (k % 2 ? -1 : 1) * Math.ceil(k / 2) * 3);
      return { svg, sun: body, port, dock, bands: v.rings.map((_, i) => near.map((a) => on(i, a))) };
    },
  });
})();
