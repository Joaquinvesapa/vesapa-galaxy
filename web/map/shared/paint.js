/* What is painted on canvas: the planets, what the engine of a ship leaves behind, and the light of moons and stars on the
 * way. Every function gets the context to paint on; nothing here knows about the state. */
(function (global) {
  const { clamp, mix, smooth, LINGER } = global.GalaxyMotion;
  const TAU = Math.PI * 2, { sin, cos, abs, min, max, sqrt, atan2 } = Math;
  const seeds = Array.from({ length: 240 }, (_, i) => { const r = sin(i * 127.1 + 3.7) * 43758.5453; return r - Math.floor(r); });

  // Colors come from tokens.css and planets.css, read once.
  const NAMES = ["Mercurio", "Venus", "Tierra", "Marte", "Júpiter", "Saturno", "Urano", "Neptuno"], ROCK = "asteroide";
  let K = null, PAL = null;
  const colors = () => {
    if (K) return;
    const css = getComputedStyle(document.documentElement);
    K = Object.fromEntries(["base", "text", "subtle", "muted", "blue", "gold", "rose", "foam", "love"].map((n) => [n, css.getPropertyValue(`--${n}`).trim()]));
    PAL = Object.fromEntries([...NAMES, ROCK].map((n) => {
      const el = document.createElement("i"); el.className = `pl-${n.normalize("NFD").replace(/[^\x00-\x7f]/g, "").toLowerCase()}`; document.body.append(el);
      const tones = [1, 2, 3, 4].map((i) => { el.style.color = `var(--p${i}, var(--p3))`; return getComputedStyle(el).color; }); el.remove();
      return [n, tones];
    }));
  };
  const disc = (g, x, y, r, c, a = 1) => { g.globalAlpha = a; g.beginPath(); g.arc(x, y, max(0, r), 0, TAU); g.fillStyle = c; g.fill(); };

  /* ── Planets ────────────────────────────────────────────────────────── */
  // How fast each one turns, how fast its quickest detail goes, and how far it reaches beyond its ball.
  const RATE = { Mercurio: 0.3, Venus: -0.5, Tierra: 0.8, Marte: 0.8, "Júpiter": 1.3, Saturno: 1.1, Urano: 0.8, Neptuno: 1.1, [ROCK]: 0.35 };
  const EXTENT = { Mercurio: 2.6, Saturno: 2, Urano: 1.7 };
  const rateOf = (planet) => (TAU / 15) * RATE[planet || ROCK], extentOf = (planet) => EXTENT[planet] || 1.06;

  // A lumpy rock that tumbles slowly. The light stays where the star is.
  const LUMPS = [1, 0.86, 0.97, 0.8, 0.95, 1, 0.84, 0.98, 0.88], CRATERS = [[-0.35, -0.2, 0.17], [0.25, 0.25, 0.2], [0.35, -0.35, 0.11], [-0.2, 0.4, 0.1]];
  const rock = (g, P, A, sx, sy, ph, R) => {
    const flat = 0.86 + 0.1 * sin(ph * 0.7), at = LUMPS.map((k, i) => { const a = (i * TAU) / 9; return [k * cos(a), k * flat * sin(a)]; }), c = cos(ph), s = sin(ph), turn = ([x, y]) => [x * c - y * s, x * s + y * c];
    const pts = at.map(turn), half = (a, b) => [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2];
    g.beginPath(); g.moveTo(...half(pts[8], pts[0])); pts.forEach((p, i) => g.quadraticCurveTo(...p, ...half(p, pts[(i + 1) % 9]))); g.closePath();
    g.save(); g.clip(); light(g, P, sx, sy, A);
    CRATERS.forEach(([x, y, k]) => { const p = turn([x, y * flat]); g.beginPath(); g.ellipse(p[0], p[1], k, k * 0.8, ph, 0, TAU); A(0.8); g.fillStyle = P[2]; g.fill(); });
    shade(g, sx, sy, A); g.restore();
    A(0.55); g.lineWidth = 1 / R; g.strokeStyle = P[0]; g.stroke();
  };
  const light = (g, P, sx, sy, A) => { const ball = g.createRadialGradient(sx * 0.5, sy * 0.5, 0, sx * 0.5, sy * 0.5, 1.7); ball.addColorStop(0, P[0]); ball.addColorStop(0.45, P[1]); ball.addColorStop(1, P[2]); A(1); g.fillStyle = ball; g.fillRect(-1, -1, 2, 2); };
  const shade = (g, sx, sy, A) => { const dark = g.createLinearGradient(sx, sy, -sx, -sy); dark.addColorStop(0.42, "rgba(7,4,14,0)"); dark.addColorStop(1, "rgba(7,4,14,.84)"); A(1); g.fillStyle = dark; g.fillRect(-1, -1, 2, 2); };

  // Everything is drawn on a ball of radius 1 at the origin. ph: how much it has turned. sun: direction of the light.
  const planet = (g, name, R, sun, ph) => {
    colors();
    const P = PAL[name || ROCK], A = (k) => { g.globalAlpha = clamp(k); }, sx = cos(sun), sy = sin(sun);
    const turned = (deg, fn) => { g.save(); g.rotate((deg * Math.PI) / 180); fn(); g.restore(); };
    // A strip along a parallel. Its waves are laid on the ball, so they get closer together at the edges.
    const band = (lat, w, tone, o = {}) => {
      const rho = sqrt(1 - lat * lat), amp = o.amp ?? 0.02, n = 26, pts = [];
      for (let i = 0; i <= n; i++) { const l = (i / n - 0.5) * Math.PI, q = l - ph * (o.v ?? 1); pts.push([rho * sin(l) * 1.02, lat + (o.bow ?? 0.1) * cos(l), amp * (sin((o.f ?? 5) * q) + 0.5 * sin((o.f ?? 5) * 2 * q + lat * 9))]); }
      g.beginPath(); pts.forEach(([a, b, d], i) => g[i ? "lineTo" : "moveTo"](a, b - w / 2 + d)); pts.reverse().forEach(([a, b, d]) => g.lineTo(a, b + w / 2 + d * 0.6)); g.closePath();
      A(o.a ?? 0.75); g.fillStyle = tone; g.fill();
    };
    const at = (lat, lon, v = 1) => { const l = lon + ph * v, c = cos(l); return { x: sqrt(1 - lat * lat) * sin(l), y: lat, c }; };
    const spot = (lat, lon, rx, ry, tone, o = {}) => {
      const p = at(lat, lon, o.v); if (p.c <= 0.02) return null;
      g.beginPath(); g.ellipse(p.x, p.y, max(0.004, rx * p.c), ry, 0, 0, TAU); A((o.a ?? 0.8) * min(1, p.c * 2.5)); g.fillStyle = tone; g.fill(); return p;
    };
    // Rings: the half behind the ball and the half in front, with grains that run faster the closer they are.
    const rings = (front, list, flat, grains) => {
      list.forEach(([k, w, tone]) => { g.beginPath(); g.ellipse(0, 0, k, k * flat, 0, front ? 0 : Math.PI, front ? Math.PI : TAU); A(1); g.lineWidth = w; g.strokeStyle = tone; g.stroke(); });
      const from = list[0][0] - list[0][1] / 2, wide = list.at(-1)[0] + list.at(-1)[1] / 2 - from;
      for (let i = 0; i < grains; i++) {
        const k = from + seeds[i] * wide, a = seeds[i + 60] * TAU + (ph * 2.4) / k ** 1.5;
        if (sin(a) > 0 !== front) continue;
        g.beginPath(); g.ellipse(k * cos(a), k * flat * sin(a), 0.028, 0.013, 0, 0, TAU); A(0.35 + 0.5 * seeds[i + 120]); g.fillStyle = K.text; g.fill();
      }
    };
    const SAT = [[1.42, 0.09, P[2]], [1.62, 0.2, P[0]], [1.88, 0.11, P[1]]], URA = [[1.6, 0.06, P[0]]];
    const skin = {
      "Júpiter"() {
        band(-0.72, 0.2, P[2], { v: 0.8 }); band(-0.36, 0.22, P[3], { v: 1.2, amp: 0.028, f: 6 }); band(-0.04, 0.14, P[0], { v: 1.6 }); band(0.26, 0.22, P[3], { v: 0.7, amp: 0.03, f: 5 }); band(0.62, 0.14, P[2], { v: 1 });
        const s = spot(0.42, 0.4, 0.25, 0.145, P[3], { a: 1 }); if (!s) return;
        [1, 0.6].forEach((k, i) => { g.beginPath(); g.ellipse(s.x, s.y, 0.2 * k * s.c, 0.105 * k, 0, -ph * 5 + i * 2, -ph * 5 + i * 2 + 4.2); A(0.85 * min(1, s.c * 2)); g.lineWidth = 0.025; g.strokeStyle = P[0]; g.stroke(); });
      },
      Saturno() { turned(-16, () => { band(-0.55, 0.16, P[2], { amp: 0.012 }); band(-0.12, 0.12, P[0], { amp: 0.014, v: 1.5 }); band(0.45, 0.2, P[2], { amp: 0.012, v: 0.8 }); }); },
      Neptuno() {
        band(-0.5, 0.14, P[0], { bow: 0.2, amp: 0.03, v: 1.7, a: 0.6 }); band(0.45, 0.24, P[2], { bow: 0.2, amp: 0.03, v: 1.2 }); spot(0.1, 0, 0.26, 0.13, P[2], { v: 0.8, a: 1 });
        for (let i = 0; i < 9; i++) spot(-0.75 + i * 0.18, seeds[i] * TAU, 0.2 + 0.16 * seeds[i + 9], 0.029, i % 3 ? P[0] : K.text, { v: 1.6 + seeds[i + 20] * 1.6, a: 0.75 });
      },
      Urano() { turned(98, () => { band(-0.35, 0.3, P[0], { amp: 0.014 }); band(0.3, 0.16, P[2], { amp: 0.014, v: 0.7, a: 0.5 }); for (let i = 0; i < 4; i++) spot(-0.1 + i * 0.2, seeds[i + 33] * TAU, 0.16, 0.02, K.text, { v: 1.4, a: 0.5 }); }); },
      Marte() {
        [[0.1, 0, 0.5, 0.16], [0.4, 2.2, 0.34, 0.12], [-0.25, 3.8, 0.4, 0.13], [-0.45, 1.3, 0.22, 0.09], [0.2, 5, 0.26, 0.1]].forEach(([a, b, c, d]) => spot(a, b, c, d, P[2])); spot(-0.93, -ph, 0.4, 0.15, K.text, { a: 0.6 }); spot(0.95, -ph, 0.26, 0.09, K.text, { a: 0.4 });
        const big = smooth(clamp(sin(ph * 0.9) * 1.6)); // a dust storm that grows, travels and settles
        for (let i = 0; i < 12 && big; i++) spot(0.12 + (seeds[i] - 0.5) * 0.55, seeds[i + 12] * 1.5 - 0.7, (0.14 + 0.2 * seeds[i + 24]) * big, (0.07 + 0.08 * seeds[i + 36]) * big, P[0], { v: 1.35, a: 0.42 });
      },
      Venus() { [[-0.62, 0.17, P[0]], [-0.28, 0.1, P[2]], [0.02, 0.2, P[0]], [0.34, 0.1, P[2]], [0.62, 0.2, P[0]]].forEach(([l, w, t], i) => band(l, w, t, { amp: 0.07, f: 2, v: 1 + i * 0.12, a: 0.6, bow: 0.02 })); },
      Mercurio() { [[-0.25, 0, 0.2], [0.1, 1, 0.15], [0.45, 0.2, 0.17], [-0.55, 0.9, 0.11], [0.2, 2.4, 0.2], [-0.35, 3, 0.16], [0.5, 3.6, 0.13], [-0.05, 4.2, 0.22], [-0.6, 5, 0.12], [0.3, 5.5, 0.14]].forEach(([a, b, r]) => { spot(a, b, r, r, P[2]); spot(a - r * 0.15, b - 0.04, r * 0.6, r * 0.55, P[1], { a: 0.5 }); }); },
      Tierra() {
        [[-0.35, 0, 0.36, 0.24], [0.1, 0.35, 0.2, 0.22], [0.42, 0.3, 0.13, 0.2], [-0.4, 2.1, 0.46, 0.26], [0.05, 1.8, 0.22, 0.28], [0.45, 3.4, 0.2, 0.12], [-0.2, 4.4, 0.24, 0.3], [0.3, 4.8, 0.17, 0.3]].forEach(([a, b, c, d]) => spot(a, b, c, d, P[3], { a: 0.9 }));
        spot(-0.96, -ph, 0.36, 0.12, K.text, { a: 0.6 }); spot(0.97, -ph, 0.36, 0.1, K.text, { a: 0.6 });
        for (let i = 0; i < 13; i++) spot(-0.7 + i * 0.115, seeds[i + 70] * TAU, 0.2 + 0.2 * seeds[i + 80], 0.028 + 0.02 * seeds[i + 90], K.text, { v: 1.5 + 0.3 * (i % 3), a: 0.5 });
      },
    };
    g.save(); g.scale(R, R); g.lineCap = "butt";
    if (!name) { rock(g, P, A, sx, sy, ph, R); g.restore(); g.globalAlpha = 1; return; }
    if (name === "Mercurio") for (let i = 0; i < 34; i++) { // the star blows a faint tail off it
      const d = (seeds[i] + ph * 0.5 * (0.6 + seeds[i + 40])) % 1, off = (seeds[i + 80] - 0.5) * (1.5 - d * 0.5), l = 0.7 + d * 1.8;
      g.beginPath(); g.ellipse(-sx * l - sy * off, -sy * l + sx * off, 0.05, 0.012, sun, 0, TAU); A((1 - d) * 0.6); g.fillStyle = P[0]; g.fill();
    }
    if (name === "Saturno") turned(-16, () => rings(false, SAT, 0.27, 44));
    if (name === "Urano") turned(102, () => rings(false, URA, 0.22, 16));
    g.save(); g.beginPath(); g.arc(0, 0, 1, 0, TAU); g.clip(); light(g, P, sx, sy, A); skin[name](); shade(g, sx, sy, A);
    if (name === "Tierra") for (let i = 0; i < 26; i++) { // cities, only at night
      const p = at(-0.55 + seeds[i] * 1.05, seeds[i + 26] * TAU), night = -(p.x * sx + p.y * sy) - 0.12; if (p.c < 0.12 || night <= 0) continue;
      g.beginPath(); g.arc(p.x, p.y, 0.022, 0, TAU); A(min(1, night * 3)); g.fillStyle = K.gold; g.fill();
    }
    g.restore();
    A(0.55); g.beginPath(); g.arc(0, 0, 1, 0, TAU); g.lineWidth = 1 / R; g.strokeStyle = P[0]; g.stroke();
    if (name === "Saturno") turned(-16, () => rings(true, SAT, 0.27, 44));
    if (name === "Urano") { // ring, and an aurora over the pole: two soft curtains that ripple
      turned(102, () => rings(true, URA, 0.22, 16));
      [[1, 0], [0.6, 2]].forEach(([k, o]) => {
        g.beginPath(); g.arc(0, 0, 1, -0.6, 0.55); for (let i = 24; i >= 0; i--) { const q = i / 24, a = -0.6 + q * 1.15, h = k * (0.05 + 0.12 * (0.55 + 0.45 * sin(ph * 4 + o + i * 0.5) * cos(ph * 2.3 + i * 0.21))) * sin(q * Math.PI) ** 0.6; g.lineTo((1 + h) * cos(a), (1 + h) * sin(a)); } g.closePath();
        A(0.34); g.fillStyle = K.foam; g.fill();
      });
    }
    g.restore(); g.globalAlpha = 1;
  };

  /* ── Ships ──────────────────────────────────────────────────────────── */
  const SPARKS = 80;
  const seenAt = (end, x) => smooth(clamp(x / 0.35)) * smooth(clamp((end - x) / 0.4));
  /* What the engine leaves behind. Nothing is stored: every piece is worked out from where the ship was at each moment.
   * s: { at(t), end, engines: [[x, y, width]] in the units of the drawing of the ship, z: their size in pixels }. */
  const wake = (g, s, t, u) => {
    colors();
    const { z, engines } = s, nozzle = (c, [x, y]) => ({ ...c, x: c.x + (c.hx * (x - 3) - c.hy * y) * z, y: c.y + (c.hy * (x - 3) + c.hx * y) * z });
    // A ribbon of light over the path already flown: wide and bright where the engine pushed, thinner with age.
    const path = Array.from({ length: 37 }, (_, i) => { const age = (i / 36) * LINGER, x = t - age; return x < 0 || x > s.end ? null : { ...s.at(x), age: age / LINGER, e: seenAt(s.end, x) }; }).filter(Boolean);
    g.lineJoin = "round";
    engines.forEach((engine) => {
      const rib = path.map((c) => nozzle(c, engine));
      [[1, 5.2, 0.07, K.love], [0.72, 4.2, 0.1, K.rose], [0.48, 3, 0.14, K.rose], [0.26, 1.9, 0.26, K.text]].forEach(([reach, w, alpha, tone]) => {
        const part = rib.filter((c) => c.age <= reach); if (part.length < 3) return;
        const half = (c) => w * engine[2] * z * 0.62 * (0.35 + 0.65 * c.gas) * c.e * (1 - c.age / reach) ** 0.8 * min(1, 0.45 + c.age * 9);
        g.beginPath(); part.forEach((c, i) => g[i ? "lineTo" : "moveTo"](c.x - c.hy * half(c), c.y + c.hx * half(c))); part.reverse().forEach((c) => g.lineTo(c.x + c.hy * half(c), c.y - c.hx * half(c))); g.closePath();
        g.globalAlpha = alpha * 1.4; g.fillStyle = tone; g.fill();
      });
    });
    // Sparks: they are thrown back, slow down, and keep some of the ship's own motion, so they drift outwards in a turn.
    for (let j = Math.ceil(max(0, t - LINGER) * SPARKS); j <= min(t, s.end) * SPARKS; j++) {
      const a = seeds[j % 240], b = seeds[(j * 7 + 31) % 240], x = j / SPARKS, age = t - x, life = 0.45 + 1.05 * a; if (age > life) continue;
      const c = nozzle(s.at(x), engines[j % engines.length]); if (b > 0.25 + c.gas * 0.8) continue;
      const k = age / life, drag = (1 - Math.exp(-3.2 * age)) / 3.2, away = c.pace * 0.28 - (70 + 110 * c.gas) * u * (0.6 + 0.6 * b), wide = (seeds[(j * 13 + 7) % 240] - 0.5) * (26 + 44 * c.gas) * u;
      disc(g, c.x + (c.hx * away - c.hy * wide) * drag, c.y + (c.hy * away + c.hx * wide) * drag, (0.7 + 1.5 * b) * u * (1 + 0.5 * k), k < 0.18 ? K.text : k < 0.5 ? K.gold : K.rose, (1 - k) ** 1.4 * 0.85 * seenAt(s.end, x));
    }
    if (t > s.end) return;
    // The flame bends a little to the outside of the turn.
    const c = s.at(t), o = seenAt(s.end, t), lick = 1 + 0.1 * sin(t * 61) + 0.07 * sin(t * 97 + 1), size = z * mix(0.6, 1, o);
    g.save(); g.translate(c.x, c.y); g.rotate(atan2(c.hy, c.hx)); g.scale(size, size);
    engines.forEach(([x, y, w]) => {
      const long = (7 + 30 * c.gas) * lick * min(1, 0.5 + w / 2), fat = (2.1 + 1.2 * c.gas) * w;
      [[1, 1, 0.38, K.rose], [0.66, 0.68, 0.6, K.gold], [0.38, 0.4, 0.95, K.text]].forEach(([l, k, alpha, tone]) => {
        const off = -c.turn * 5 * l; g.beginPath(); g.moveTo(x + 0.5, y - fat * k); g.quadraticCurveTo(x - long * l * 0.35, y - fat * k * 1.5 + off * 0.2, x - long * l, y + off); g.quadraticCurveTo(x - long * l * 0.35, y + fat * k * 1.5 + off * 0.2, x + 0.5, y + fat * k); g.closePath();
        g.globalAlpha = alpha * o; g.fillStyle = tone; g.fill();
      });
    });
    g.restore();
  };

  /* ── Moons and stars on the way ─────────────────────────────────────── */
  const flash = (g, x, y, r, q) => { colors(); g.globalAlpha = 1 - q; g.beginPath(); g.arc(x, y, r * (1 + 2 * q), 0, TAU); g.lineWidth = 1; g.strokeStyle = K.blue; g.stroke(); };
  // Where something is on its way from A to B, along a bow.
  const bow = (A, B, q) => { const b = smooth(clamp(q)), mx = (A.x + B.x) / 2 - (B.y - A.y) * 0.18, my = (A.y + B.y) / 2 + (B.x - A.x) * 0.18; return { x: (1 - b) ** 2 * A.x + 2 * b * (1 - b) * mx + b * b * B.x, y: (1 - b) ** 2 * A.y + 2 * b * (1 - b) * my + b * b * B.y }; };
  // A light that becomes a star; its trail goes behind. full: how much of the star can be seen already.
  const star = (g, A, B, q, u, full) => {
    colors();
    for (let i = 1; i < 16; i++) { const p = bow(A, B, q - i * 0.014); disc(g, p.x, p.y, 4 * u * (1 - i / 16), K.blue, 0.5 * (1 - i / 16) * full); }
    const p = bow(A, B, q), r = mix(16, 8, q) * u; g.save(); g.translate(p.x, p.y); g.globalAlpha = full; g.beginPath();
    for (let i = 0; i < 8; i++) { const k = i % 2 ? r * 0.24 : r, b = (i * TAU) / 8; g[i ? "lineTo" : "moveTo"](k * sin(b), -k * cos(b)); }
    g.closePath(); g.fillStyle = K.text; g.fill(); g.restore();
  };

  global.GalaxyPaint = { planet, rateOf, extentOf, wake, flash, star, bow, seenAt };
})(window);
