(() => {
  const { cluster, place, glow, f, rad, shown, workerLabel, planetLabel, moreLabel, centralLabel, beltLabel, belt } = Galaxy;
  const Layout = GalaxyLayout;

  // Where each sky has its star and its orbits, and the angles we like for each orbit, in order. The first projects
  // take those angles; the rest look for free room near the next ones. On its orbit a project only drifts a little
  // around its angle; the distance is what changes, with time.
  const turns = (start) => Array.from({ length: 8 }, (_, i) => start + i * 137.5);
  const VIEW = {
    landscape: {
      center: [0.53, 0.5], rings: [[0.56, 0.52], [0.72, 0.69], [0.84, 0.81], [0.94, 0.9]],
      want: [[180, -40, 38, -96, 96, 0, -145, 145], turns(-104), turns(100), turns(-146)], belt: [76, 104, -104, -60, 130], bandAt: -72,
    },
    square: {
      center: [0.5, 0.5], rings: [[0.8, 0.55], [0.84, 0.7], [0.87, 0.82], [0.94, 0.91]],
      want: [[-90, 152, 28, 90, -20, 200, 60, 120], turns(102), turns(48), turns(130)], belt: [-60, -120, 50, 90], bandAt: -34,
    },
    tall: {
      center: [0.5, 0.13], rings: [[0.72, 0.46], [0.8, 0.68], [0.88, 0.75], [0.96, 0.8]],
      want: [[90, 160, 20, 55, 125, 0, 180], [112, 60, 85, 140, 35], [60, 112, 85, 140, 35], [96, 60, 120, 40, 145]], belt: [84, 100, 65, 120], bandAt: 76,
    },
  };

  const MINI = {
    landscape: { ...VIEW.landscape, center: [0.55, 0.47], rings: [[0.53, 0.56], [0.72, 0.74], [0.84, 0.84], [0.95, 0.93]] },
    square: { ...VIEW.square, center: [0.5, 0.5] },
    tall: VIEW.tall,
  };
  // What the map remembers between two drawings: the angle of each project in each sky, and the places of its moons.
  const seats = new Map();
  const BELT = Symbol("belt");
  // With few projects the sky is empty, so the planets that have workers grow to use it; with
  // many, their orbits shrink a little before the texts have to. How much to try, largest first.
  const FIT = [1, 0.9, 0.8], GROWTH = { 1: [2, 1.8, 1.6, 1.4, 1.2, ...FIT], 2: [1.6, 1.4, 1.2, ...FIT] };
  const remembered = (view) => { if (!seats.has(view)) seats.set(view, { angles: new Map(), moons: new Map() }); return seats.get(view); };
  const OLD_GRAINS = [[-0.4, -0.3, 0.26], [0.3, -0.5, 0.18], [0.45, 0.2, 0.28], [-0.2, 0.5, 0.22], [-0.65, 0.2, 0.14], [0.05, 0, 0.16]];
  // Many small granules, spread like sunflower seeds, flatter near the edge so that it looks like a ball.
  const FINE_GRAINS = Array.from({ length: 210 }, (_, i) => {
    const d = Math.sqrt((i + 0.5) / 210) * 0.95 + 0.02 * Math.sin(i * 5.1), t = i * 2.39996 + 0.12 * Math.sin(i * 3.7);
    return [d * Math.cos(t), d * Math.sin(t), 0.018 + 0.04 * Math.sin(i * 7.3) ** 2, d, t];
  });
  const SUN_DEFS = `<radialGradient id="sun-big" cx=".42" cy=".38" r=".68"><stop offset="0" class="sb-a"/><stop offset=".45" class="sb-b"/><stop offset="1" class="sb-c"/></radialGradient>
    <radialGradient id="sun-edge"><stop offset=".72" class="se-a"/><stop offset=".94" class="se-b"/><stop offset="1" class="se-c"/></radialGradient>
    <radialGradient id="sun-halo"><stop offset=".62" class="sh-a"/><stop offset="1" class="sh-b"/></radialGradient>`;

  // The fleet, seen from above and flying to the right. Each trip takes the next one. engines: where the fire comes out, and its width.
  const both = (d) => `<g>${d}</g><g transform="scale(1 -1)">${d}</g>`;
  const SHIPS = [
    { // the house rocket
      engines: [[-8, 0, 1]],
      craft: '<path class="fin" d="M-3 -3.4L-10 -8L-8 -2ZM-3 3.4L-10 8L-8 2Z"/><path class="hull" d="M11 0C7 -4 -1 -4.8 -8 -3.4V3.4C-1 4.8 7 4 11 0Z"/><circle class="glass" cx="3.4" r="1.7"/>',
    },
    { // tall steel ship: ogive nose, four flaps, dark heat shield on one side
      engines: [[-15, 0, 1.3]],
      craft: both('<path class="fin" d="M-5 -3.4L-11 -8.6H-15.4V-3.4ZM11 -2.6L7.4 -6.6H4.6V-3.4Z"/>') +
        '<path class="hull" d="M18 0C15 -2.7 11 -3.9 6 -3.9H-15V3.9H6C11 3.9 15 2.7 18 0Z"/><path class="shade" d="M18 0C15 2.7 11 3.9 6 3.9H-15V0.6H6C11 0.6 15 0.4 18 0Z"/><path class="seam" d="M-9 -3.9V0.6M-3 -3.9V0.6M3 -3.9V0.6"/>',
    },
    { // round freighter: two prongs ahead, cockpit on one side, wide engine behind
      engines: [[-9.6, 0, 1.9]],
      craft: '<path class="fin" d="M1 7L7.6 9.6V12.6L-1.5 10Z"/><circle class="hull" cx="8.6" cy="11.2" r="2.5"/><path class="glass" d="M9 9.7A1.6 1.6 0 0 1 9 12.7Z"/>' +
        both('<path class="hull" d="M3 -9.4L17 -4.6V-1.7H6Z"/>') + '<circle class="hull" r="10.4"/><path class="seam" d="M0 -10.4V-3.4M0 3.4V10.4M-7.4 -7.4L-2.4 -2.4M-7.4 7.4L-2.4 2.4M3.4 0H10"/><circle class="shade" r="3.4"/><circle class="seam" r="6.8"/><circle class="shade" cx="4.6" cy="-5.6" r="2.3"/><path class="burn" d="M-9.2 -4.9A10.4 10.4 0 0 0 -9.2 4.9"/>',
    },
    { // fighter: long nose, crossed wings with a gun on each tip, four engines
      engines: [[-11, -4.2, 0.6], [-11, 4.2, 0.6]],
      craft: both('<path class="fin" d="M-1 -3L-5 -12.4H-9.6V-3Z"/><path class="hull" d="M1.4 -3L-1.6 -14H-6.4V-3Z"/><path class="stripe" d="M-1.1 -10.4L-0.4 -8H-6.4V-10.4Z"/><path class="gun" d="M-8 -14H8"/><rect class="shade" x="-11" y="-5.8" width="9.4" height="3.1" rx="1"/>') +
        '<path class="hull" d="M20 -0.9L3 -2.7H-9.4V2.7H3L20 0.9Z"/><path class="glass" d="M4.6 -1.3L0 -1.7V1.7L4.6 1.3Z"/><circle class="stripe" cx="-2.4" r="1.2"/>',
    },
  ];

  Galaxy.mount({
    id: "01",
    mini: true,
    ships: SHIPS,
    forget: () => seats.clear(),
    render(c) {
      const view = c.mode === "tall" ? "tall" : c.wideSky ? "landscape" : "square", v = (c.mini ? MINI : VIEW)[view];
      const sun = { x: c.W * v.center[0], y: c.H * v.center[1] };
      let rings = v.rings;
      const rx = (i) => (rings[i][0] * c.W) / 2, ry = (i) => rings[i][1] * (view === "tall" ? c.H : c.H / 2);
      const on = (i, a, s = 0) => { a += (s / rx(i)) * 57.3; return { x: sun.x + rx(i) * Math.cos(rad(a)), y: sun.y + ry(i) * Math.sin(rad(a)) }; };
      const r0 = 40 * (c.mini ? Math.max(c.u, 0.7) : c.u);
      const topOf = (k, r) => r * (k === 1 ? 1.5 : Layout.starReach(k) - 0.06) + 10;
      const lit = c.central.open !== false;
      const drawSun = (k, r) => {
        const e = Layout.starReach(k), big = k > 1;
        if (lit) glow(sun.x, sun.y, r * (6.5 - 3.7 * Math.min(1, (k - 1) / 1.6)) * (c.alert ? 0.62 : 1), "rose");
        // The star: a ball with slow granules, a soft halo when enlarged, and two ragged coronas turning against each other.
        const flames = (n, a, b, seed) => Array.from({ length: n * 2 }, (_, j) => {
          const q = j % 2 ? a : a + (b - a) * (0.35 + 0.65 * Math.abs(Math.sin(j * seed))), t = (j * Math.PI) / n;
          return `${j ? "L" : "M"}${f(q * Math.cos(t))} ${f(q * Math.sin(t))}`;
        }).join("") + "Z";
        const grains = big
          ? FINE_GRAINS.map(([x, y, g, d, t], i) => `<ellipse class="grain ${i % 4 === 0 ? "hot" : i % 4 === 1 ? "cool" : "soft"}" transform="translate(${f(x * r)} ${f(y * r)}) rotate(${f((t * 180) / Math.PI)})" rx="${f(g * r * Math.sqrt(1 - d * d * 0.9))}" ry="${f(g * r)}"/>`).join("")
          : OLD_GRAINS.map(([x, y, g]) => `<ellipse class="grain" cx="${f(x * r)}" cy="${f(y * r)}" rx="${f(g * r)}" ry="${f(g * r * 0.6)}"/>`).join("");
        const layer = (html, spin, cls) => ({ html, spin, cls, k: Math.ceil(r * 1.8), x: sun.x, y: sun.y });
        const n = Math.round(Math.sqrt(k) * 34), m = Math.round(Math.sqrt(k) * 23), slow = 1 / Math.sqrt(k);
        if (!lit) return [layer(`<circle class="ember" r="${f(r)}"/>`, 0)];
        return [layer(`<path class="flame" d="${flames(n, r * 1.02, r * (e - 0.2 / Math.sqrt(k)), 1.7)}"/>`, 0.9 * slow), layer(`<path class="flame" d="${flames(m, r * 1.02, r * e, 2.9)}"/>`, -0.6 * slow),
          ...(big ? [layer(`<circle r="${f(r * 1.5)}" fill="url(#sun-halo)"/>`, 0)] : []),
          layer(`<circle r="${f(r)}" fill="url(#${big ? "sun-big" : "sun-ball"})"/>${grains}`, 1.6 * slow),
          ...(big ? [layer(`<circle r="${f(r)}" fill="url(#sun-edge)"/>`, 0)] : [])];
      };

      // Every text is measured before anything is placed, so the layout knows how much room each one takes.
      const asks = [{ html: centralLabel(c.central, c.workers), cls: "central-label central side-b" }];
      const ask = (html, cls, big, urgent) => asks.push({ html, cls, big, urgent }) - 1;
      const rocks = c.projects.filter((p) => !p.planet && !p.designs?.length && !c.workers.some((w) => w._rawProject === p._rawId));
      const crowd = new Set(c.workers.map((w) => w._rawProject)).size, growth = c.mini ? [1] : GROWTH[crowd] || FIT;
      const plans = c.projects.filter((p) => !rocks.includes(p)).map((p) => {
        const all = c.workers.filter((w) => w._rawProject === p._rawId), ws = shown(all);
        const texts = (big) => ({
          name: ask(planetLabel(p, all.length), `planet side-b ${all.length ? "" : "quiet"}`, big, ws.some(Galaxy.attn)),
          more: all.length > ws.length ? ask(moreLabel(all.length - ws.length), "more side-r", big) : -1,
          labels: new Map(ws.map((w) => [w, ask(workerLabel(w), `worker side-r st-${w.state}`, big, Galaxy.attn(w))])),
        });
        return { p, ws, small: texts(false), big: ws.length && growth[0] >= 1.3 ? texts(true) : null };
      });
      const beltAt = rocks.length ? ask(beltLabel(rocks.length), "planet side-b quiet") : -1;
      const sizes = c.measure(asks), box = (P, x, y, w, h) => ({ x: P.x + x, r: P.x + x + w, y: P.y + y, b: P.y + y + h });
      const dockAt = (k, r) => (k === 1 ? { x: sun.x + r * 2.5, y: sun.y - r * 0.9, side: "r" } : { x: sun.x + r * Layout.starReach(k) * 0.86 + 34 * c.su, y: sun.y - r * Layout.starReach(k) * 0.5 - 20 * c.su, side: "r" });
      const room = (k) => {
        const r = r0 * k, e = r * (Layout.starReach(k) + 0.05);
        const t = [box(sun, -e, -e, 2 * e, 2 * e), box(sun, -sizes[0].w / 2, topOf(k, r), sizes[0].w, sizes[0].h)];
        if (c.workers.some((w) => w.state === "review")) t.push(box(dockAt(k, r), -31 * c.su, -31 * c.su, 62 * c.su + 110, 62 * c.su));
        return t;
      };

      const memory = remembered(view + (c.mini ? " mini" : "")), busy = new Set(plans.filter((x) => x.ws.length).map((x) => x.p._rawId));
      [...memory.moons.keys()].forEach((id) => busy.has(id) || memory.moons.delete(id));
      const quietForm = (R, size) => ({ cost: () => 0, boxes: [{ x: -R.x, r: R.x, y: -R.y, b: R.y }, { x: -size.w / 2, r: size.w / 2, y: R.y, b: R.y + 8 + size.h }] });
      const still = plans.filter((x) => !x.ws.length).map(({ p, small }) => {
        const R = Layout.planetRadius(0) * c.u * (p.planet === "Urano" ? 1.6 : 1.15);
        const spec = { order: [], moons: new Map(), name: R / c.u, sweep: 0 };
        return { id: p._rawId, band: p.band, weight: 0, pad: 4, forms: [{ key: "quiet", spec, ...quietForm({ x: R, y: R }, sizes[small.name]) }] };
      });
      if (rocks.length) still.push({ id: BELT, band: 3, weight: -1, pad: 4, want: v.belt, forms: [{ key: "belt", ...quietForm({ x: 74 * c.u, y: 18 * c.u }, sizes[beltAt]) }] });
      const turning = (g) => plans.filter((x) => x.ws.length).map(({ p, ws, small, big }) => {
        const id = p._rawId, u = c.u * g, { name, more, labels } = g >= 1.3 ? big : small;
        if (!memory.moons.has(id)) memory.moons.set(id, {});
        const outer = (P) => (P.x >= sun.x ? "r" : "l");
        const forms = ["r", "l"].flatMap((side) => (ws.length > 1 ? [false, true] : [false]).map((split) => {
          const spec = Layout.system(ws, { planet: p.planet, mini: c.mini, u, side, split, memory: memory.moons.get(id), sizes: { worker: (w) => sizes[labels.get(w)], name: sizes[name], more: more < 0 ? null : sizes[more] } });
          return { key: side + (split ? "2" : ""), spec, boxes: spec.boxes, cost: (P) => (outer(P) === side ? 0 : 4) + (split ? 3 : 0) };
        }));
        return { id, band: p.band, weight: ws.length, pad: 4, drift: Galaxy.DRIFT * u, forms };
      });
      let { star: k, grown, plan } = Layout.fitStar({ W: c.W, H: c.H, on, want: v.want, memory: memory.angles, growth, items: (g) => [...turning(g), ...still], taken: room });
      if (plan.trouble) { // no room: the orbits open up, the near one the most
        const open = (i, k) => v.rings[i].map((x, j) => x + (v.rings[i + 1][j] - x) * k);
        rings = [open(0, 0.7), open(1, 0.6), open(2, 0.4), v.rings[3]];
        const closed = { plan, grown }, taken = room(k);
        for (grown of growth.filter((g) => g <= 1)) {
          plan = Layout.arrange([...turning(grown), ...still], { W: c.W, H: c.H, on, want: v.want, taken, memory: memory.angles });
          if (!plan.trouble) break;
        }
        if (plan.trouble >= closed.plan.trouble) { plan = closed.plan; grown = closed.grown; rings = v.rings; }
      }
      const r = r0 * k, dock = () => dockAt(k, r), clear = r * Math.max(Layout.starReach(k) + 0.05, k > 1 ? 1.5 : 0);
      plans.forEach(({ p, ws }) => { const s = plan.out.get(p._rawId); cluster(ws.length ? { ...c, u: c.u * grown, big: grown >= 1.3 } : c, p, (d) => on(p.band, s.angle, d), s.form.spec); });
      if (rocks.length) belt(c, on(3, plan.out.get(BELT).angle), rocks.length);
      const body = drawSun(k, r);
      place(centralLabel(c.central, c.workers), sun.x, sun.y, topOf(k, r), "b", { key: "central", cls: `central-label central ${lit ? "" : "central-off"}` });
      const svg = rings.map((_, i) => `<ellipse class="orbit ${i ? "far" : ""}" cx="${f(sun.x)}" cy="${f(sun.y)}" rx="${f(rx(i))}" ry="${f(ry(i))}"/>`).join("");
      const near = [...Array(120).keys()].map((k) => v.bandAt + (k % 2 ? -1 : 1) * Math.ceil(k / 2) * 3);
      // Only a drawing that is kept is remembered; a failed attempt must not move anybody later.
      return { svg, defs: SUN_DEFS, keep: () => Layout.remember(memory.angles, plan), tight: plan.trouble > 0, sun: body, star: { ...sun, r, clear }, dock, bands: rings.map((_, i) => near.map((a) => on(i, a))) };
    },
  });
})();
