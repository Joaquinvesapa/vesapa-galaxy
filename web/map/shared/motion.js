/* How things come, go and travel. Pure functions: no DOM here, times in seconds and places in pixels.
 * A change of state is drawn at once where it ends; what is kept here only says how each thing gets there. */
(function (global) {
  const TAU = Math.PI * 2, FLAT = 0.6; // same tilt as the orbits of GalaxyLayout
  const { sin, cos, abs, min, max, hypot, atan2 } = Math;
  const clamp = (x) => max(0, min(1, x)), mix = (a, b, k) => a + (b - a) * k;
  const smooth = (x) => x * x * (3 - 2 * x), outBack = (x) => 1 + 2.2 * (x - 1) ** 3 + 1.2 * (x - 1) ** 2;
  // An angle between -half a turn and half a turn.
  const near = (a) => ((((a + Math.PI) % TAU) + TAU) % TAU) - Math.PI;
  // Seen from above, where an orbit is a circle.
  const above = (x, y) => ({ a: atan2(y / FLAT, x), r: hypot(x, y / FLAT) });

  /* ── What happened between two states ───────────────────────────────── */
  const attn = (w) => w.state === "needs" || w.state === "error", done = (w) => w.state === "review" || w.state === "stopped";
  /* One errand per project, with the ids of its workers: drop = new ones to take there, pick = closed ones to bring back,
   * order = who goes back to work, report = who finished, review = there is something for Central to read.
   * Whoever needs the user never waits for a ship, so it is in none of them. */
  const errandsBetween = (prev, next) => {
    const was = new Map(prev.workers.map((w) => [w._rawId, w])), is = new Set(next.workers.map((w) => w._rawId)), out = new Map();
    const add = (w, kind) => {
      if (!w._rawProject) return;
      if (!out.has(w._rawProject)) out.set(w._rawProject, { project: w._rawProject, drop: [], pick: [], order: [], report: [], review: false });
      out.get(w._rawProject)[kind].push(w._rawId);
      if (kind === "report" && w.state === "review") out.get(w._rawProject).review = true;
    };
    next.workers.forEach((w) => {
      const before = was.get(w._rawId);
      if (!before) { if (w.state === "working") add(w, "drop"); }
      else if (w.state === "working" && before.state !== "working") add(w, "order");
      else if (done(w) && !done(before)) add(w, "report");
    });
    prev.workers.forEach((w) => { if (!is.has(w._rawId) && !attn(w)) add(w, "pick"); });
    const weight = (e) => (e.drop.length ? 0 : e.pick.length ? 1 : e.report.length ? 2 : 3);
    return [...out.values()].sort((a, b) => weight(a) - weight(b));
  };

  /* ── The way of a ship ──────────────────────────────────────────────── */
  /* One single curve: it leaves the star S, meets the orbit around P along its own direction, goes round the way the moons
   * turn, and comes off it the same way. It is measured once, smoothed, and run with a speed that only changes little by
   * little and eases off before a bend.
   * r0, r1: orbit where it enters and where it leaves. from: angle to start at, for a trip that begins at the planet.
   * home: where it ends when it is not the star. n: moons to handle. texts: boxes to keep away from. */
  const TURN = 1.45, LEG = 2.1, ROUND = 2.6, FASTEST = 1100, PUSH = 1300; // radians per second, seconds, and pixels per second (and again per second)
  const route = ({ S, gate, P, r0, r1, u, n = 1, from = null, home = null, texts = [] }) => {
    const unit = (A, B) => { const d = hypot(B[0] - A[0], B[1] - A[1]) || 1; return [(B[0] - A[0]) / d, (B[1] - A[1]) / d]; };
    const add = (A, d, l) => [A[0] + d[0] * l, A[1] + d[1] * l], rot = ([x, y], a) => [x * cos(a) - y * sin(a), x * sin(a) + y * cos(a)];
    // Seen from above, these are the two points where a straight line from the star just touches the orbit.
    const D = hypot(S.x - P.x, (S.y - P.y) / FLAT) || 1, phi = atan2((S.y - P.y) / FLAT, S.x - P.x);
    const till = phi + Math.acos(min(0.9, r1 / D)) + 0.12 - TAU, meet = phi - Math.acos(min(0.9, r0 / D)) - 0.12;
    const first = from === null ? meet : till + max(0.3, (((from - till) % TAU) + TAU) % TAU);
    const ring = (q) => { const b = mix(first, till, q), r = mix(r0, r1, smooth(q)); return [P.x + cos(b) * r, P.y + sin(b) * r * FLAT]; };
    const bez = (A, B, C, E) => Array.from({ length: 80 }, (_, i) => { const q = i / 80, z = 1 - q; return [0, 1].map((j) => z ** 3 * A[j] + 3 * z * z * q * B[j] + 3 * z * q * q * C[j] + q ** 3 * E[j]); });
    // Ships go behind the text, so each end takes the gentlest curve that covers the fewest labels.
    const covered = (line) => line.reduce((sum, [x, y]) => sum + (texts.some((r) => x > r.x - 14 && x < r.r + 14 && y > r.y - 14 && y < r.b + 14) ? 1 : 0), 0);
    const gentlest = (make) => {
      let best = null;
      for (const a of [0, 0.35, -0.35, 0.7, -0.7]) for (const h of [1, 0.75, 1.3]) {
        const line = make(a, h), cost = covered(line) + abs(a) * 8 + abs(h - 1) * 8;
        if (!best || cost < best.cost) best = { line, cost };
      }
      return best.line;
    };
    const sun = [S.x, S.y], E = ring(0), X = ring(1), din = unit(ring(0), ring(0.01)), dout = unit(ring(0.99), ring(1));
    const into = from !== null ? [] : gentlest((a, h) => {
      const d = rot(unit(sun, add(E, din, -90 * u)), a), A = add(sun, d, gate), l = hypot(E[0] - A[0], E[1] - A[1]);
      return bez(A, add(A, d, l * 0.35 * h), add(E, din, -l * 0.45 * h), E);
    });
    const away = gentlest((a, h) => {
      const d = rot(unit(home ? [home.x, home.y] : sun, add(X, dout, 90 * u)), a), B = home ? [home.x, home.y] : add(sun, d, gate), l = hypot(X[0] - B[0], X[1] - B[1]);
      return [...bez(X, add(X, dout, l * 0.45 * h), add(B, d, l * 0.35 * h), B), B];
    });
    const raw = [...into, ...Array.from({ length: 120 }, (_, i) => ring(i / 120)), ...away];
    const walked = [0]; for (let i = 1; i < raw.length; i++) walked.push(walked[i - 1] + hypot(raw[i][0] - raw[i - 1][0], raw[i][1] - raw[i - 1][1]));
    const STEP = 3 * u, N = Math.ceil(walked.at(-1) / STEP), s0 = walked[into.length] / STEP, s1 = walked[into.length + 120] / STEP;
    let line = [], j = 0;
    for (let i = 0; i <= N; i++) { const d = min(walked.at(-1), i * STEP); while (j < walked.length - 2 && walked[j + 1] < d) j++; const q = (d - walked[j]) / (walked[j + 1] - walked[j] || 1); line.push([mix(raw[j][0], raw[j + 1][0], q), mix(raw[j][1], raw[j + 1][1], q)]); }
    for (let pass = 0; pass < 4; pass++) line = line.map((c, i) => { const w = min(9, i, line.length - 1 - i); let x = 0, y = 0; for (let k = -w; k <= w; k++) { x += line[i + k][0]; y += line[i + k][1]; } return [x / (2 * w + 1), y / (2 * w + 1)]; });

    // Speed along the way, in steps per second: up, down to the pace of the orbit, up again, and down at home.
    const last = line.length - 1, bend = line.map((_, n) => { const i = max(7, min(last - 7, n)), a = line[i - 7], b = line[i], c = line[i + 7]; return abs(near(atan2(c[1] - b[1], c[0] - b[0]) - atan2(b[1] - a[1], b[0] - a[0]))) / 7; });
    // The lowest limit around each point, so that smoothing the speed does not go over it.
    const cap = bend.map((_, i) => { let m = 1e-6; for (let k = max(0, i - 12); k <= min(last, i + 12); k++) m = max(m, bend[k]); return TURN / m; });
    const soft = (v, w) => v.map((_, i) => { let x = 0, c = 0; for (let k = max(0, i - w); k <= min(v.length - 1, i + w); k++) { x += v[k]; c++; } return x / c; });
    const round = from === null ? (s1 - s0) / min(ROUND, 1.5 + 0.35 * n) : (s1 - s0) / max(0.5, (first - till) / 1.9);
    const wish = (top, i) => {
      if (i < s0) { const x = i / s0; return mix(mix(top * 0.16, top, smooth(clamp(x / 0.42))), round, smooth(clamp((x - 0.42) / 0.58))); }
      if (i <= s1) return from === null ? round : mix(round * 0.3, round, smooth(clamp((i / s1) * 2)));
      const x = (i - s1) / (last - s1); return mix(mix(round, top, smooth(clamp(x / 0.55))), top * 0.16, smooth(clamp((x - 0.55) / 0.45)));
    };
    // No harder push, nor harder brake, than PUSH.
    const ease = (w) => { const k = (2 * PUSH * u) / STEP; for (let i = 1; i <= last; i++) w[i] = min(w[i], Math.sqrt(w[i - 1] ** 2 + k)); for (let i = last - 1; i >= 0; i--) w[i] = min(w[i], Math.sqrt(w[i + 1] ** 2 + k)); return w; };
    const speed = (top) => soft(soft(ease(line.map((_, i) => min(cap[i], wish(top, i)))), 9), 9);
    const clock = (v) => { const t = [0]; for (let i = 1; i < v.length; i++) t.push(t[i - 1] + 2 / (v[i] + v[i - 1])); return t; };
    const leg = (t) => (from === null ? t[Math.round(s0)] : t.at(-1) - t[Math.round(s1)]);
    let lo = round * 0.5, hi = max(round, (FASTEST * u) / STEP); for (let i = 0; i < 16; i++) { const mid = (lo + hi) / 2; leg(clock(speed(mid))) > LEG ? (lo = mid) : (hi = mid); }
    const v = speed(lo), time = clock(v), end = time.at(-1);
    const index = (t) => { let a = 0, b = time.length - 1; t = max(0, min(end, t)); while (b - a > 1) { const m = (a + b) >> 1; time[m] <= t ? (a = m) : (b = m); } return a + (t - time[a]) / (time[b] - time[a] || 1); };
    const pos = (i) => { i = max(0, min(last - 0.001, i)); const a = Math.floor(i), q = i - a; return { x: mix(line[a][0], line[a + 1][0], q), y: mix(line[a][1], line[a + 1][1], q) }; };
    const at = (t) => {
      const i = index(t), k = Math.round(i), c = pos(i), a = pos(i - 4), b = pos(i + 4), d = hypot(b.x - a.x, b.y - a.y) || 1, e = pos(i - 12), g = pos(i + 12), k0 = max(0, k - 4), k1 = min(last, k + 4);
      const push = (v[k1] - v[k0]) / (time[k1] - time[k0] || 1) / lo;
      const turn = ((c.x - e.x) * (g.y - c.y) - (c.y - e.y) * (g.x - c.x)) / (hypot(c.x - e.x, c.y - e.y) * hypot(g.x - c.x, g.y - c.y) || 1);
      // hold: how much this point belongs to the planet, so the way follows it if it has to move meanwhile
      const hold = i < s0 ? smooth(i / s0) : i <= s1 ? 1 : smooth(clamp(1 - (i - s1) / (last - s1)));
      return { ...c, hx: (b.x - a.x) / d, hy: (b.y - a.y) / d, pace: (v[k] || 0) * STEP, gas: clamp(0.34 + push * 0.75), turn: max(-1, min(1, turn * 1.6)), hold };
    };
    return { at, end, enter: from === null ? time[Math.round(s0)] : 0, leave: time[Math.round(s1)], P };
  };
  // When the ship passes by each moon ({ id, a }), with a little time between one and the next, and never too late.
  const LATEST = 4.8, GAP = 0.3;
  const meetings = (way, moons) => {
    const spots = []; for (let t = way.enter; t <= way.leave; t += 0.04) { const c = way.at(t); spots.push([t, above(c.x - way.P.x, c.y - way.P.y).a]); }
    const list = moons.map(({ id, a }) => { let best = [9, way.enter]; for (const [t, b] of spots) { const d = abs(near(a - b)); if (d < best[0]) best = [d, t]; } return { id, t: best[1] }; }).sort((a, b) => a.t - b.t);
    list.forEach((o, i) => { if (i) o.t = max(o.t, list[i - 1].t + GAP); });
    list.forEach((o, i) => { o.t = min(o.t, LATEST - GAP * (list.length - 1 - i)); });
    return new Map(list.map((o) => [o.id, o.t]));
  };

  /* ── Who is on the way ──────────────────────────────────────────────── */
  /* come: moons that are drawn but not seen yet. go: moons that are no longer in the state but still seen. rise: stars that
   * wait to be lit. Every entry has a time and ends by itself, so whatever happens the sky ends as the state says.
   * An entry without a trip is for whoever got no ship. */
  const IN_AIR = 3, LINGER = 1.5, COMING = 1.8, TAKEN = 0.8, SINK = 0.9, SOAR = 1.6;
  const traffic = () => {
    const come = new Map(), go = new Map(), rise = new Map();
    let air = [];
    const tidy = (now) => {
      come.forEach((e, id) => { if (now >= e.at + COMING) come.delete(id); });
      go.forEach((e, id) => { if (now >= e.at + (e.trip ? TAKEN : e.star ? SOAR + 0.15 : SINK)) go.delete(id); });
      rise.forEach((e, id) => { if (now >= e.at + 1.1) rise.delete(id); });
      air = air.filter((t) => now < t.t + t.end + LINGER);
    };
    const clear = () => { come.clear(); go.clear(); rise.clear(); air = []; };
    /* was, is: Map id -> { attn } of the moons drawn before and now. stars: ids of the stars that were not there before.
     * fly(errand, parked) plans a trip ({ end, enter, leave, drop: Map, pick: Map }) or returns nothing; parked says that the
     * planets wait where they are. settled: they are not on their way to another place. Returns until when they wait. */
    const change = (now, { was, is, errands = [], stars = new Set(), settled = true, fly }) => {
      tidy(now);
      const unseen = (id) => come.has(id) && come.get(id).at > now;
      const left = [...was.keys()].filter((id) => !is.has(id) && !unseen(id) && !go.has(id)), back = new Set([...is.keys()].filter((id) => go.has(id)));
      const fresh = [...is.keys()].filter((id) => !was.has(id) && !back.has(id)), alarm = [...is].some(([id, m]) => m.attn && !was.get(id)?.attn);
      come.forEach((e, id) => { if (!is.has(id) || is.get(id).attn) come.delete(id); });
      back.forEach((id) => go.delete(id)); is.forEach((_, id) => rise.delete(id));
      // The map opens or closes ranks once the ship has the moons it came for, unless somebody arrives meanwhile.
      const parked = settled && !fresh.length && !alarm && !back.size && air.every((t) => t.parked || now >= t.t + t.leave);
      air.forEach((t) => { t.parked &&= parked; });
      errands.forEach((e) => {
        const job = { ...e, drop: e.drop.filter((id) => fresh.includes(id)), pick: e.pick.filter((id) => left.includes(id)) };
        if (!job.drop.length && !job.pick.length && !job.order.length && !job.report.length) return;
        if (air.filter((t) => now < t.t + t.end).length >= IN_AIR || air.some((t) => t.project === e.project && now < t.t + t.leave)) return;
        const trip = fly(job, parked);
        if (!trip) return;
        Object.assign(trip, { t: now, parked, project: e.project, review: e.review, reports: e.review ? job.report.length : 0 }); air.push(trip);
        trip.drop.forEach((t, id) => come.set(id, { at: now + t, trip }));
        trip.pick.forEach((t, id) => go.set(id, { at: now + t, trip }));
      });
      fresh.forEach((id) => { if (!come.has(id) && !is.get(id).attn) come.set(id, { at: now, trip: null }); });
      left.forEach((id) => { if (!go.has(id)) go.set(id, { at: now, trip: null, star: stars.has(id) }); });
      stars.forEach((id) => {
        const e = go.get(id);
        rise.set(id, e && e.trip ? { at: e.trip.t + e.trip.end, trip: e.trip } : { at: e && e.star ? e.at + SOAR - 1 : now, trip: null });
      });
      return parked ? max(now, ...[...go.values()].filter((e) => e.trip).map((e) => e.trip.t + e.trip.leave)) : now;
    };
    return { come, go, rise, get air() { return air; }, change, tidy, clear, get busy() { return come.size + go.size + rise.size + air.length > 0; } };
  };

  /* How a moon looks at each moment: body, ring and text go from 0 to 1, out says how far it is from behind its planet
   * and slip how much it still is where the ship left it. */
  const arrival = (e, now) => {
    const t = now - e.at;
    return e.trip ? { body: smooth(clamp(t / 0.3)), ring: smooth(clamp(t / 1.1)), text: smooth(clamp((t - 0.35) / 0.6)), out: 1, slip: 1 - smooth(clamp(t / 0.9)) }
      : { body: smooth(clamp((t - 0.15) / 0.3)), ring: smooth(clamp(t)), text: smooth(clamp((t - 1) / 0.6)), out: outBack(clamp((t - 0.15) / 1.3)), slip: 0 };
  };
  // lift: how far it is inside the ship, or on its way to be a star. textAt: when its label starts to leave.
  const departure = (e, now, textAt = e.at - 0.3) => {
    const t = now - e.at, text = 1 - smooth(clamp((now - textAt) / 0.35)), ring = 1 - smooth(clamp(t / 0.8));
    if (e.trip) { const k = clamp(t / 0.5) ** 2; return { body: t < 0.5 ? 1 : 0, ring, text, out: 1, lift: k, size: 1 - 0.85 * k }; }
    if (e.star) { const k = clamp((t / SOAR) * 2.2); return { body: 1 - k, ring, text, out: 1, lift: clamp(t / SOAR), size: 1 - k }; }
    return { body: 1 - smooth(clamp((t - 0.6) / 0.3)), ring, text, out: 1 - smooth(clamp(t / SINK)), lift: 0, size: 1 };
  };

  const api = { FLAT, TURN, IN_AIR, LINGER, LATEST, clamp, mix, smooth, near, above, errandsBetween, route, meetings, traffic, arrival, departure };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  else global.GalaxyMotion = api;
})(typeof window !== "undefined" ? window : globalThis);
