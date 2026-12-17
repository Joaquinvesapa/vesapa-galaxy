/* Where everything goes, worked out from the data. Pure functions: no DOM here, sizes of texts come measured.
 * Orbits and slots are in units of c.u, like Galaxy.cluster expects; boxes and points are in pixels. */
(function (global) {
  const FLAT = 0.6; // moon orbits are seen at an angle, so a moon passes in front of its planet and then behind
  const SHOWN = 5; // labels per planet; the rest goes behind one "+N más"
  // Orbit radii do not depend on how many moons there are, so a moon keeps its orbit when another one comes or goes.
  const SIZE = {
    full: { base: 88, ringed: 124, step: 28, inner: 60, ringedInner: 90, kid: 52, kidStep: 32, probe: 46, pitch: 78, lift: 18, up: 21, host: 30, own: 40 },
    mini: { base: 66, ringed: 78, step: 22, inner: 44, ringedInner: 44, kid: 38, kidStep: 22, probe: 40, pitch: 40, lift: 8, up: 14, host: 24, own: 34 },
  };
  // Labels fill a column from its middle outwards: a new one never moves the others.
  const ROWS = [0, -1, 1, -2, 2, -3, 3];

  const bodyRadius = (w, hosted) => (w.kind === "verificador" ? 14 : hosted ? 13 : w.kind === "lider" ? 22 : 18);
  const planetRadius = (n) => (n ? 24 + 5.5 * Math.min(n, 5) : 15);
  // Half of what a moon covers, with the frame of its state.
  const bodyReach = (w, hosted) => {
    const r = bodyRadius(w, hosted) * (w.kind === "verificador" ? 1.5 : 1);
    return w.state === "needs" || w.state === "stopped" ? r * 1.45 + 6 : w.state === "working" ? r : r + 6;
  };

  // Gives each id a number and never changes it: who was here keeps it, who arrives takes the lowest free one.
  const seats = (ids, prev = new Map()) => {
    const next = new Map(ids.filter((id) => prev.has(id)).map((id) => [id, prev.get(id)])), used = new Set(next.values());
    ids.filter((id) => !next.has(id)).forEach((id) => { let k = 0; while (used.has(k)) k++; used.add(k); next.set(id, k); });
    return next;
  };

  // Who turns around whom: a leader has its workers as moons, a reviewed worker has its verifier. A worker whose
  // parent is not on the map hangs from the planet, and so does everyone in a loop of parents.
  const family = (ws) => {
    const byId = new Map(ws.map((w) => [w._rawId, w]));
    const up = (w) => byId.get(w._rawParent) || byId.get(w._rawReviews);
    const rootOf = (w) => {
      const seen = new Set([w]);
      let top = w;
      for (let n = up(top); n; n = up(top)) { if (seen.has(n)) return w; seen.add(n); top = n; }
      return top;
    };
    const kids = new Map();
    ws.forEach((w) => { const top = rootOf(w); if (top !== w) kids.set(top, [...(kids.get(top) || []), w]); });
    const groups = [...kids].map(([host, own]) => ({ host, own })).sort((a, b) => (b.host.kind === "lider") - (a.host.kind === "lider") || b.own.length - a.own.length);
    const held = new Set(groups.flatMap((g) => [g.host, ...g.own]));
    return { groups, plain: ws.filter((w) => !held.has(w)) };
  };

  /* One planet with its moons. `sizes` has the measured labels in pixels: sizes.worker(w), sizes.name, sizes.more.
   * Returns the orbits and slots for Galaxy.cluster, and the boxes they cover, relative to the planet. */
  const system = (ws, { planet, mini, u, side, split, sizes, memory }) => {
    const k = mini ? SIZE.mini : SIZE.full, dir = side === "r" ? 1 : -1, ringed = planet === "Saturno";
    const { groups, plain } = family(ws), [main, second] = groups;
    const base = ringed ? k.ringed : k.base;
    const moons = new Map(), boxes = [];
    let reachX = planetRadius(ws.length) * (ringed ? 1.9 : 1.1), reachY = planetRadius(ws.length) * 1.1, edge = 0;

    memory.orbits = seats(plain.map((w) => w._rawId), memory.orbits);
    plain.forEach((w) => {
      const i = memory.orbits.get(w._rawId), r = base + k.step * i, body = bodyReach(w, false);
      moons.set(w._rawId, { r, a: (dir > 0 ? -24 : 204) + i * 137.5 });
      reachX = Math.max(reachX, r + body + 6); reachY = Math.max(reachY, r * FLAT + body + 1); edge = Math.max(edge, r + 24);
    });
    const own = (g) => {
      g.seats = memory[g.key] = seats(g.own.map((w) => w._rawId), memory[g.key]);
      let wide = 0, high = 0;
      g.own.forEach((w) => {
        const i = g.seats.get(w._rawId), r = w.kind === "verificador" && !i ? k.probe : k.kid + k.kidStep * i, body = bodyReach(w, true);
        moons.set(w._rawId, { r, a: w.kind === "verificador" ? 30 + 60 * i : [225, 140, 20, 290, 80][i % 5], host: g.host._rawId });
        wide = Math.max(wide, r + body + 3); high = Math.max(high, r * FLAT + body);
      });
      return { wide, high };
    };
    if (main) {
      main.key = "main";
      const { wide, high } = own(main), r = (edge || (ringed ? k.ringedInner : k.inner)) + wide;
      moons.set(main.host._rawId, { r, a: dir > 0 ? 0 : 180 });
      reachX = Math.max(reachX, r + wide); reachY = Math.max(reachY, r * FLAT + Math.max(high, bodyReach(main.host, false)));
    }

    const size = (w) => { const s = sizes.worker(w); return { w: s.w / u, h: s.h / u }; };
    const label = (id, x, y, at, s) => {
      moons.get(id) ? Object.assign(moons.get(id), { slot: [x, y], side: at > 0 ? "r" : "l" }) : null;
      boxes.push(at > 0 ? { x, r: x + 8 / u + s.w, y: y - 24 / u, b: y - 24 / u + s.h } : { x: x - 8 / u - s.w, r: x, y: y - 24 / u, b: y - 24 / u + s.h });
    };
    // Labels of everyone but the second family, in one column or in two.
    const shown = [...(main ? [main.host, ...main.own] : []), ...plain];
    memory.rows = seats(shown.map((w) => w._rawId), memory.rows);
    const items = shown.map((w) => ({ id: w._rawId, seat: memory.rows.get(w._rawId), s: size(w) }));
    let more = null;
    if (sizes.more) items.push({ more: true, seat: Math.max(-1, ...items.map((i) => i.seat)) + 1, s: { w: sizes.more.w / u, h: sizes.more.h / u } });
    const slotX = reachX + 2, bottoms = [];
    (split ? [0, 1] : [0]).forEach((col) => {
      const at = col ? -dir : dir, rows = new Map();
      items.filter((i) => !split || i.seat % 2 === col).forEach((i) => rows.set(ROWS[split ? i.seat >> 1 : i.seat] ?? i.seat, i));
      const gap = 10 / u, put = (i, y) => {
        if (i.more) more = { slot: [at * slotX, y], side: at > 0 ? "r" : "l" };
        label(i.id, at * slotX, y, at, i.s);
      };
      const first = rows.get(0), y0 = first && rows.size === 1 ? -k.lift : 0;
      if (first) put(first, y0);
      const tall = (i) => (i ? i.s.h : 0) + gap;
      for (let n = 1, y = y0 + Math.max(k.pitch, tall(first)); n <= 7; n++) { const i = rows.get(n); if (i) put(i, y); y += Math.max(k.pitch, tall(i)); }
      for (let n = -1, y = y0; n >= -7; n--) { const i = rows.get(n); y -= Math.max(k.pitch, tall(i)); if (i) put(i, y); }
      bottoms.push(...boxes.map((b) => b.b));
    });
    // The name goes under the orbits, and under the labels too when it is too long to fit between them.
    const nw = sizes.name.w / u / 2, nh = sizes.name.h / u;
    const name = nw > slotX - 4 ? Math.max(reachY, ...bottoms) : reachY;
    boxes.push({ x: -reachX, r: reachX, y: -reachY, b: reachY }, { x: -nw, r: nw, y: name, b: name + 8 / u + nh });

    // A second family rests above the sweep of the first one, on the other side, and its labels stay with it.
    if (second) {
      second.key = "second";
      const { wide, high } = own(second), x = -dir * ((moons.get(main.host._rawId).r) + 16), y = -(reachY + high + k.up - 14);
      moons.set(second.host._rawId, { at: [x, y] });
      boxes.push({ x: x - wide, r: x + wide, y: y - high - 6, b: y + high + 6 });
      const lx = x - dir * (wide + 6);
      let ly = y - k.host;
      [second.host, ...second.own].forEach((w) => { const s = size(w); label(w._rawId, lx, ly, -dir, s); ly += Math.max(k.host + k.own, s.h + 10 / u); });
    }
    return {
      order: [...groups.flatMap((g) => [g.host, ...g.own]), ...plain], moons, name, more, sweep: reachX,
      boxes: boxes.map((b) => ({ x: b.x * u, r: b.r * u, y: b.y * u, b: b.b * u })),
    };
  };

  const cross = (a, b) => Math.max(0, Math.min(a.r, b.r) - Math.max(a.x, b.x)) * Math.max(0, Math.min(a.b, b.b) - Math.max(a.y, b.y));
  const apart = (a, b) => Math.abs((((a - b) % 360) + 540) % 360 - 180);

  /* Finds the angle of every project on its orbit.
   * items: [{ id, band, forms: [{ key, boxes, cost(P) }], pad }], on(band, angle) = point, want[band] = angles we like, in order.
   * memory: Map id -> { band, angle, key }. Who already has a place keeps it while nothing is in the way. */
  const arrange = (items, { W, H, on, want, taken, memory }) => {
    const solve = (list, keep) => {
      const placed = [], seatsTaken = [], out = new Map();
      let trouble = 0;
      const hit = (it, form, angle) => {
        const P = on(it.band, angle);
        let sum = 0;
        for (const b of form.boxes) {
          const m = { x: P.x + b.x - it.pad, r: P.x + b.r + it.pad, y: P.y + b.y - it.pad, b: P.y + b.b + it.pad }, all = (m.r - m.x) * (m.b - m.y);
          sum += all - cross(m, { x: 6, y: 4, r: W - 6, b: H - 4 });
          for (const o of placed) sum += cross(m, o);
        }
        return sum;
      };
      placed.push(...taken);
      const settle = (it, form, angle) => {
        const P = on(it.band, angle);
        form.boxes.forEach((b) => placed.push({ x: P.x + b.x - it.pad, r: P.x + b.r + it.pad, y: P.y + b.y - it.pad, b: P.y + b.b + it.pad }));
        seatsTaken.push({ band: it.band, angle }); out.set(it.id, { band: it.band, angle, key: form.key, form });
      };
      const old = keep ? list.filter((it) => memory.get(it.id)?.band === it.band) : [];
      old.forEach((it) => {
        const m = memory.get(it.id), form = it.forms.find((x) => x.key === m.key) || it.forms[0];
        const first = [form, ...it.forms.filter((x) => x !== form)].find((x) => !hit(it, x, m.angle));
        if (first) settle(it, first, m.angle);
      });
      list.filter((it) => !out.has(it.id)).forEach((it) => {
        const target = want[it.band].find((a) => !seatsTaken.some((s) => s.band === it.band && apart(s.angle, a) < 24)) ?? want[it.band][0];
        let best = null;
        for (let d = 0; d < 360; d += 4) {
          const angle = target + (d % 8 ? -1 : 1) * Math.ceil(d / 8) * 4;
          for (const form of it.forms) {
            const over = hit(it, form, angle), cost = (over ? 1e5 + over : 0) + apart(angle, target) / 10 + form.cost(on(it.band, angle));
            if (!best || cost < best.cost) best = { cost, form, angle, over };
          }
        }
        trouble += best.over; settle(it, best.form, best.angle);
      });
      return { out, trouble };
    };
    const big = [...items].sort((a, b) => b.weight - a.weight);
    let best = solve(big, true);
    // No room with everyone in their old place: start again, trying other orders.
    for (const list of [big, [...big].reverse(), [...big.slice(1), ...big.slice(0, 1)]]) {
      if (!best.trouble) break;
      const next = solve(list, false);
      if (next.trouble < best.trouble) best = next;
    }
    best.out.forEach((s, id) => memory.set(id, { band: s.band, angle: s.angle, key: s.key }));
    const alive = new Set(items.map((i) => i.id));
    [...memory.keys()].forEach((id) => alive.has(id) || memory.delete(id));
    return best;
  };

  const api = { FLAT, SHOWN, bodyRadius, planetRadius, seats, family, system, arrange };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  else global.GalaxyLayout = api;
})(typeof window !== "undefined" ? window : globalThis);
