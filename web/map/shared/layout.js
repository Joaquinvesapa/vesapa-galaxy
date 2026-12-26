/* Where everything goes, worked out from the data. Pure functions: no DOM here, sizes of texts come measured.
 * Orbits and slots are in units of c.u, like Galaxy.cluster expects; boxes and points are in pixels. */
(function (global) {
  const FLAT = 0.6; // moon orbits are seen at an angle, so a moon passes in front of its planet and then behind
  const SHOWN = 5; // labels per planet; the rest goes behind one "+N más"
  // Orbit radii do not depend on how many moons there are, so a moon keeps its orbit when another one comes or goes.
  const SIZE = {
    full: { base: 88, ringed: 116, step: 26, inner: 60, ringedInner: 90, kid: 52, kidStep: 32, probe: 46, pitch: 78, lift: 18, up: 21, host: 30, own: 40 },
    mini: { base: 66, ringed: 78, step: 22, inner: 44, ringedInner: 44, kid: 38, kidStep: 22, probe: 40, pitch: 40, lift: 8, up: 14, host: 24, own: 34 },
  };
  // Labels fill a column from its middle outwards: a new one never moves the others.
  const ROWS = [0, -1, 1, -2, 2, -3, 3];

  const bodyRadius = (w, hosted) => (w.kind === "verificador" ? 14 : hosted ? 13 : w.kind === "lider" ? 22 : 18);
  const planetRadius = (n) => (n ? 24 + 5.5 * Math.min(n, 5) : 15);
  // Half of what a moon covers, with the frame of its state.
  const bodyReach = (w, hosted) => {
    const r = bodyRadius(w, hosted) * (w.kind === "verificador" ? 1.5 : 1);
    return w.state === "needs" || w.state === "stopped" ? r * 1.45 + 6 : w.state === "error" ? r + 6 : r;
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
    const moons = new Map(), boxes = [], ids = (list) => list.map((w) => w._rawId);

    // Which label goes on which row. Two columns keep a family together on one side and the rest on the other.
    const kin = main ? [main.host, ...main.own] : [];
    const columns = !split ? [[...kin, ...plain]] : main ? [kin, plain] : [0, 1].map((c) => {
      memory.halves = seats(ids(plain), memory.halves);
      return plain.filter((w) => memory.halves.get(w._rawId) % 2 === c);
    });
    const rowOf = new Map();
    const cols = columns.map((list, c) => {
      const key = `rows${split ? c : ""}`, at = memory[key] = seats(ids(list), memory[key]);
      list.forEach((w) => rowOf.set(w._rawId, { row: ROWS[at.get(w._rawId)] ?? at.get(w._rawId), at: c ? -dir : dir }));
      return { dir: c ? -dir : dir, at };
    });
    // A moon rests at the height of its label, so the hairlines start out without crossing.
    const restAt = ({ row, at }, step) => (at > 0 ? row * step : 180 - row * step);

    let reachX = planetRadius(ws.length) * (ringed ? 1.9 : 1.1), reachY = planetRadius(ws.length) * 1.1, edge = 0;
    memory.orbits = seats(ids(plain), memory.orbits);
    plain.forEach((w) => {
      const i = memory.orbits.get(w._rawId), r = base + k.step * i, body = bodyReach(w, false), place = rowOf.get(w._rawId);
      moons.set(w._rawId, { r, a: ws.length === 1 ? (dir > 0 ? -24 : 204) : restAt(place, 38) });
      reachX = Math.max(reachX, r + body + 6); reachY = Math.max(reachY, r * FLAT + body + 1); edge = Math.max(edge, r + 14);
    });
    const own = (g) => {
      const at = memory[g.key] = seats(ids(g.own), memory[g.key]);
      let wide = 0, high = 0;
      g.own.forEach((w) => {
        const i = at.get(w._rawId), r = w.kind === "verificador" && !i ? k.probe : k.kid + k.kidStep * i, body = bodyReach(w, true);
        const place = rowOf.get(w._rawId), host = rowOf.get(g.host._rawId);
        moons.set(w._rawId, { r, a: place ? restAt({ at: place.at, row: Math.max(-3, Math.min(3, place.row - host.row)) }, 42) : 30 + i * 137.5, host: g.host._rawId });
        wide = Math.max(wide, r + body + 3); high = Math.max(high, r * FLAT + body);
      });
      return { wide, high };
    };
    if (main) {
      main.key = "main";
      const { wide, high } = own(main), r = (edge || (ringed ? k.ringedInner : k.inner)) + wide;
      moons.set(main.host._rawId, { r, a: restAt(rowOf.get(main.host._rawId), 20) });
      reachX = Math.max(reachX, r + wide); reachY = Math.max(reachY, r * FLAT + Math.max(high, bodyReach(main.host, false)));
    }

    const size = (w) => { const s = sizes.worker(w); return { w: s.w / u, h: s.h / u }; };
    const box = (x, y, at, s) => boxes.push({ x: at > 0 ? x : x - 8 / u - s.w, r: at > 0 ? x + 8 / u + s.w : x, y: y - 24 / u, b: y - 24 / u + s.h });
    const slot = (w, x, y, at, s) => { Object.assign(moons.get(w._rawId), { slot: [x, y], side: at > 0 ? "r" : "l" }); box(x, y, at, s); };

    const slotX = reachX + 2, gap = 10 / u;
    let more = null;
    cols.forEach((col, c) => {
      const rows = new Map(columns[c].map((w) => [rowOf.get(w._rawId).row, { w, s: size(w) }]));
      if (sizes.more && c === cols.length - 1) {
        const i = Math.max(-1, ...col.at.values()) + 1;
        rows.set(ROWS[i] ?? i, { s: { w: sizes.more.w / u, h: sizes.more.h / u } });
      }
      const put = (i, y) => {
        if (i.w) slot(i.w, col.dir * slotX, y, col.dir, i.s);
        else { more = { slot: [col.dir * slotX, y], side: col.dir > 0 ? "r" : "l" }; box(col.dir * slotX, y, col.dir, i.s); }
      };
      const first = rows.get(0), y0 = main && !c ? 0 : -k.lift, tall = (i) => (i ? i.s.h : 0) + gap;
      if (first) put(first, y0);
      for (let n = 1, y = y0 + Math.max(k.pitch, tall(first)); n <= 7; n++) { const i = rows.get(n); if (i) put(i, y); y += Math.max(k.pitch, tall(i)); }
      for (let n = -1, y = y0; n >= -7; n--) { const i = rows.get(n); y -= Math.max(k.pitch, tall(i)); if (i) put(i, y); }
    });
    const bottoms = boxes.map((b) => b.b);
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
      [second.host, ...second.own].forEach((w) => { const s = size(w); slot(w, lx, ly, -dir, s); ly += Math.max(k.host + k.own, s.h + gap); });
    }
    return {
      order: [...groups.flatMap((g) => [g.host, ...g.own]), ...plain], moons, name, more, sweep: reachX,
      boxes: boxes.map((b) => ({ x: b.x * u, r: b.r * u, y: b.y * u, b: b.b * u })),
    };
  };

  const area = (boxes) => boxes.reduce((n, b) => n + (b.r - b.x) * (b.b - b.y), 0);
  const cross = (a, b) => Math.max(0, Math.min(a.r, b.r) - Math.max(a.x, b.x)) * Math.max(0, Math.min(a.b, b.b) - Math.max(a.y, b.y));
  const apart = (a, b) => Math.abs((((a - b) % 360) + 540) % 360 - 180);

  /* Finds the angle of every project on its orbit.
   * items: [{ id, band, forms: [{ key, boxes, cost(P) }], pad }], on(band, angle) = point, want[band] = angles we like, in order.
   * memory: Map id -> { band, angle, key }. Who already has a place keeps it while nothing is in the way.
   * strict: stop each order at the first item that cannot fit without overlapping, skipping repair passes. */
  const arrange = (items, { W, H, on, want, taken, memory, strict = false }) => {
    const solve = (list, keep) => {
      const out = new Map();
      const others = (it) => {
        const res = [];
        for (const [id, s] of out) if (id !== it.id) res.push(s);
        return res;
      };
      // Where a box can be: at its place, or swaying along the orbit.
      const reachOf = (it, form, angle) => {
        const P = on(it.band, angle), A = it.drift ? on(it.band, angle, it.drift) : P;
        const dx = Math.abs(A.x - P.x) + it.pad, dy = Math.abs(A.y - P.y) + it.pad;
        return form.boxes.map((b) => ({ x: P.x + b.x - dx, r: P.x + b.r + dx, y: P.y + b.y - dy, b: P.y + b.b + dy }));
      };
      const hitAt = (boxes, px, py, dx, dy, busy, stop) => {
        let sum = 0;
        for (let i = 0; i < boxes.length; i++) {
          const b = boxes[i];
          const x = px + b.x - dx, r = px + b.r + dx, y = py + b.y - dy, bot = py + b.b + dy;
          const all = (r - x) * (bot - y);
          const ix = Math.min(r, W - 2) - Math.max(x, 2);
          const iy = Math.min(bot, H - 2) - Math.max(y, 2);
          sum += all - (ix > 0 && iy > 0 ? ix * iy : 0);
          if (stop && sum) return sum;
          for (let j = 0; j < busy.length; j++) {
            const o = busy[j];
            if (x < o.r && o.x < r && y < o.b && o.y < bot) {
              sum += (Math.min(r, o.r) - Math.max(x, o.x)) * (Math.min(bot, o.b) - Math.max(y, o.y));
              if (stop && sum) return sum;
            }
          }
        }
        return sum;
      };
      const hit = (boxes, busy, stop = false) => hitAt(boxes, 0, 0, 0, 0, busy, stop);
      const busyFor = (it) => {
        const res = taken.slice();
        for (const [id, s] of out) {
          if (id === it.id) continue;
          for (let i = 0; i < s.boxes.length; i++) res.push(s.boxes[i]);
        }
        return res;
      };
      const settle = (it, form, angle, over) => out.set(it.id, { band: it.band, angle, key: form.key, form, boxes: reachOf(it, form, angle), over });
      const search = (it) => {
        const busy = busyFor(it), near = others(it), likes = it.want || want[it.band];
        const target = likes.find((a) => !near.some((s) => s.band === it.band && apart(s.angle, a) < 24)) ?? likes[0];
        const drift = it.drift || 0, pad = it.pad;
        let best = null;
        for (let d = 0; d < 360; d += 4) {
          const dist = Math.ceil(d / 8) * 4;
          if (best && !best.over && dist / 10 > best.cost + 1e-9) break;
          const angle = target + (d % 8 ? -1 : 1) * dist;
          const P = on(it.band, angle), A = drift ? on(it.band, angle, drift) : P;
          const dx = Math.abs(A.x - P.x) + pad, dy = Math.abs(A.y - P.y) + pad;
          const nearCost = apart(angle, target) / 10;
          for (let fi = 0; fi < it.forms.length; fi++) {
            const form = it.forms[fi];
            const baseCost = nearCost + form.cost(P);
            if (best && !best.over && baseCost >= best.cost) continue;
            const over = hitAt(form.boxes, P.x, P.y, dx, dy, busy, strict || !!(best && !best.over));
            const cost = (over ? 1e5 + over : 0) + baseCost;
            if (!best || cost < best.cost) best = { cost, form, angle, over };
          }
        }
        settle(it, best.form, best.angle, best.over);
        return best.over;
      };
      if (keep && memory && memory.size) {
        // Whoever changed the least goes first: if someone has to move, it is the one that grew.
        const formOf = (it) => it.forms.find((x) => x.key === memory.get(it.id).key) || it.forms[0];
        const change = new Map(list.filter((it) => memory.get(it.id)?.band === it.band).map((it) => [it, Math.abs(area(formOf(it).boxes) / memory.get(it.id).area - 1)]));
        [...change.keys()].sort((a, b) => change.get(a) - change.get(b)).forEach((it) => {
          const m = memory.get(it.id), form = formOf(it), busy = busyFor(it);
          const P = on(it.band, m.angle), A = it.drift ? on(it.band, m.angle, it.drift) : P;
          const dx = Math.abs(A.x - P.x) + it.pad, dy = Math.abs(A.y - P.y) + it.pad;
          const first = [form, ...it.forms.filter((x) => x !== form)].find((x) => !hitAt(x.boxes, P.x, P.y, dx, dy, busy, true));
          if (first) settle(it, first, m.angle, 0);
        });
      }
      for (const it of list) {
        if (out.has(it.id)) continue;
        const over = search(it);
        if (strict && over) return { out, trouble: over };
      }
      if (strict) return { out, trouble: 0 };
      // Someone is still on top of someone: everybody involved looks again, now that the rest is in place.
      const touching = (it) => hit(out.get(it.id).boxes, busyFor(it));
      const total = () => list.reduce((n, it) => n + touching(it), 0);
      let trouble = total();
      for (let pass = 0; trouble && pass < 5; pass++) {
        list.forEach((it) => { if (touching(it)) search(it); });
        const now = total();
        if (now >= trouble) break;
        trouble = now;
      }
      return { out, trouble };
    };
    const big = [...items].sort((a, b) => b.weight - a.weight);
    const hasMemory = !!(memory && memory.size);
    let best = solve(big, hasMemory);
    if (!best.trouble) return best;
    // No room with everyone in their old place: start again, trying other orders.
    const orders = hasMemory
      ? [big, [...big].reverse(), [...big.slice(1), ...big.slice(0, 1)]]
      : [[...big].reverse(), [...big.slice(1), ...big.slice(0, 1)]];
    for (const list of orders) {
      const next = solve(list, false);
      if (!next.trouble) return next;
      if (next.trouble < best.trouble) best = next;
    }
    return best;
  };
  const remember = (memory, { out }) => { memory.clear(); out.forEach((s, id) => memory.set(id, { band: s.band, angle: s.angle, key: s.key, area: area(s.form.boxes) })); };

  // How much bigger the star may be, largest first; never smaller than the old size (1).
  const SUN = [2, 1.8, 1.6, 1.4, 1.2, 1];
  // A larger star has shorter flames for its size, so it grows without pushing its text away.
  const starReach = (k) => 1.7 - 0.34 * Math.min(1, (k - 1) / 1.2);

  /* Chooses the largest star scale (from sizes, largest first) and planet growth (from growth) that fit without overlaps.
   * The star goes first: planets give up extra growth above 1 (and never exceed max(1, star * 0.62)) before the star
   * shrinks, and never shrink below 1 for a larger star. While star > 1, taken boxes must also fit inside the stage.
   * Phase 1 finds the largest enlarged size that fits cheaply (strict, all orders); Phase 2 runs full repair search only
   * for sizes above that floor, and only when the base size fits. */
  const fitStar = ({ W, H, on, want, memory, growth, items, taken, sizes = SUN }) => {
    const full = growth.filter((g) => g >= 1);
    const inside = (boxes) => boxes.every((b) => b.x >= 2 && b.y >= 2 && b.r <= W - 2 && b.b <= H - 2);
    const built = new Map(), rooms = new Map();
    const itemsOf = (g) => { if (!built.has(g)) built.set(g, items(g)); return built.get(g); };
    const takenOf = (s) => { if (!rooms.has(s)) rooms.set(s, taken(s)); return rooms.get(s); };

    const bigPairs = [];
    for (const star of sizes) {
      if (star <= 1) continue;
      const busy = takenOf(star);
      if (!inside(busy)) continue;
      const cap = Math.max(1, star * 0.62);
      for (const grown of full) {
        if (grown <= cap) bigPairs.push({ star, grown, busy });
      }
    }

    let floorIdx = bigPairs.length, floorHit = null;
    for (let i = 0; i < bigPairs.length; i++) {
      const { star, grown, busy } = bigPairs[i];
      const plan = arrange(itemsOf(grown), { W, H, on, want, taken: busy, memory, strict: true });
      if (!plan.trouble) { floorIdx = i; floorHit = { star, grown, plan }; break; }
    }
    if (floorIdx === 0 && floorHit) return floorHit;

    let fallback = null;
    if (!floorHit) {
      const baseStar = sizes[sizes.length - 1];
      const busy = takenOf(baseStar);
      for (const grown of growth) {
        const plan = arrange(itemsOf(grown), { W, H, on, want, taken: busy, memory });
        fallback = { star: baseStar, grown, plan };
        if (!plan.trouble) break;
      }
      if (fallback.plan.trouble) return fallback;
    }

    for (let i = 0; i < floorIdx; i++) {
      const { star, grown, busy } = bigPairs[i];
      const plan = arrange(itemsOf(grown), { W, H, on, want, taken: busy, memory });
      if (!plan.trouble) return { star, grown, plan };
    }
    return floorHit || fallback;
  };

  const api = { FLAT, SHOWN, SUN, bodyRadius, planetRadius, starReach, seats, family, system, arrange, fitStar, remember };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  else global.GalaxyLayout = api;
})(typeof window !== "undefined" ? window : globalThis);
