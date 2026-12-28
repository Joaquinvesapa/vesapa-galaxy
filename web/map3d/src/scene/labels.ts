import { Vector3, type PerspectiveCamera } from "three";
import { projectAt } from "../journey";
import { dock, textOf } from "../fleet";
import { labels, type Label } from "../labelBox";
import { live } from "../live";
import { FULL, RINGED, scatter, type Area } from "../place";
import { get } from "../store";
import { needsYou } from "../types";
import { allBodies, atHome, BELT, body, DOCK, homeCamera, isTall, orbitAxes, orbitPlanes, settleStars, STAR, starHomes, starReach, type Body, type MoonBody, type PlanetBody } from "./world";

/* The texts are HTML over the canvas. Each one follows its body, looks for a free side, and steps out when there is
 * no room: a hidden name is one click away, two names on top of each other cannot be read at all. */

interface Box { x: number; y: number; r: number; b: number }
interface Spot { x: number; y: number; side: string }

const v = new Vector3(), c = new Vector3();
interface Seen { x: number; y: number; r: number; z: number; hidden: boolean }
const seen = new Map<string, Seen>();
export const seenOf = (key: string) => seen.get(key);

const see = (pos: Vector3, r: number, camera: PerspectiveCamera, w: number, h: number, s: Seen) => {
  v.copy(pos).applyMatrix4(camera.matrixWorldInverse);
  const z = -v.z, focal = h / 2 / Math.tan((camera.fov * Math.PI) / 360);
  v.applyMatrix4(camera.projectionMatrix);
  s.x = ((v.x + 1) / 2) * w; s.y = ((1 - v.y) / 2) * h; s.z = z; s.r = z > 0.1 ? (r / z) * focal : 0;
  return s;
};
const look = (b: Body, camera: PerspectiveCamera, w: number, h: number) => {
  const s = see(b.pos, b.r, camera, w, h, seen.get(b.key) ?? { x: 0, y: 0, r: 0, z: 0, hidden: false });
  seen.set(b.key, s);
  live.px.set(b.key, s.r);
};
/** Another body stands between the camera and this one. */
const covered = (key: string) => {
  const s = seen.get(key)!;
  for (const o of allBodies()) {
    if (o.key === key || (o.kind !== "star" && o.kind !== "planet")) continue;
    const q = seen.get(o.key)!;
    if (q.z > 0.1 && q.z < s.z && Math.hypot(q.x - s.x, q.y - s.y) < q.r - s.r * 0.3) return true;
  }
  return false;
};

const overlap = (a: Box, b: Box, pad = 0) =>
  Math.max(0, Math.min(a.r, b.r) - Math.max(a.x, b.x) + pad) * Math.max(0, Math.min(a.b, b.b) - Math.max(a.y, b.y) + pad);

const wanted = (l: Label): number => {
  const { place, hot, arrived, workers } = get(), at = projectAt(place), whole = place.kind === "overview";
  if (l.kind === "band") return whole && arrived ? 1 : 0;
  if (l.kind === "central") return whole || place.kind === "central" ? 9 : 0;
  if (l.kind === "dock") return dock.coming ? 0 : whole || (place.kind === "central" && arrived) ? 5 : 0;
  if (l.kind === "belt") return place.kind === "belt" ? 8 : whole ? 6 : 0;
  const b = body(l.id);
  if (b?.kind === "planet") {
    const { id } = b as PlanetBody;
    if (place.kind === "moon") return at === id && arrived ? 4 : 0;
    if (at === id) return 8;
    if (place.kind !== "overview" && !arrived) return 0;
    return whole ? (hot.has(id) ? 8.6 : 6) : 2; // with the counts of its workers, so before the text of each one
  }
  const m = b as MoonBody | undefined, w = m && (workers.get(m.id) ?? get().gone.get(m.id)?.worker);
  if (!m || !w || textOf(m.id) < 0.5) return 0; // it has not come yet, or its ship is about to take it
  if (place.kind === "moon" && place.id === m.id) return 10;
  if (at === m.project) return arrived ? (needsYou(w) ? 9.5 : 7) : 0;
  return whole && needsYou(w) ? 8.5 : 0;
};

const TALL_X: Partial<Record<string, number>> = { Saturno: 1.5, Urano: 1.62 };
const spots = (l: Label, camera: PerspectiveCamera, w: number, h: number, s = seen.get(l.id)): Spot[] => {
  if (l.kind === "band") {
    const i = Number(l.id), [a, b] = orbitAxes()[i];
    return (isTall() ? [62, 75, 118, 105, -75] : [-66, -74, -58, -82, 60, 120]).map((deg) => {
      const t = (deg * Math.PI) / 180;
      c.set(Math.cos(t) * a, 0, Math.sin(t) * b).applyQuaternion(orbitPlanes[i]).project(camera);
      return { x: ((c.x + 1) / 2) * w - l.w / 2, y: ((1 - c.y) / 2) * h - l.h / 2, side: "c" };
    });
  }
  const b = body(l.id);
  if (!s || !b) return [];
  if (l.kind === "central") return [{ x: -l.w / 2, y: s.r * 1.42 + 6, side: "b" }];
  if (l.kind === "dock") return [{ x: s.r * 1.1 + 8, y: -l.h / 2, side: "r" }, { x: -s.r * 1.1 - 8 - l.w, y: -l.h / 2, side: "l" }];
  if (l.kind === "belt") return [{ x: -l.w / 2, y: s.r * 0.62 + 6, side: "b" }, { x: -l.w / 2, y: -s.r * 0.62 - 6 - l.h, side: "b" }];
  if (l.kind === "planet") {
    const p = b as PlanetBody, up = s.r * (TALL_X[p.name] ?? 1.03) + 8;
    const down = get().hot.has(p.id) ? Math.max(up, s.r * ((b.r + 3.1) / b.r)) : up;
    const clear = Math.max(down, s.r * Math.min(4, b.reach / b.r) * 0.72 + 8);
    return [{ x: -l.w / 2, y: down, side: "b" }, { x: -l.w / 2, y: clear, side: "b" }, { x: -l.w / 2, y: -up - l.h, side: "b" }, { x: up + 6, y: -l.h / 2, side: "r" }, { x: -up - 6 - l.w, y: -l.h / 2, side: "l" }];
  }
  const { id } = b as MoonBody, worker = get().workers.get(id) ?? get().gone.get(id)?.worker;
  if (!worker) return [];
  const framed = needsYou(worker) || worker.state === "stopped", probe = worker.kind === "verificador", r = s.r * (probe ? 2.1 : framed ? 1.92 : 1.12) + 9, q = s.r * (probe ? 1.35 : framed ? 1.92 : 1.12) + 9;
  return [
    { x: r, y: -l.h / 2, side: "r" }, { x: -r - l.w, y: -l.h / 2, side: "l" }, { x: -l.w / 2, y: q, side: "b" }, { x: -l.w / 2, y: -q - l.h, side: "b" },
    { x: r * 0.8, y: r * 0.5, side: "r" }, { x: r * 0.8, y: -r * 0.5 - l.h, side: "r" }, { x: -r * 0.8 - l.w, y: r * 0.5, side: "l" }, { x: -r * 0.8 - l.w, y: -r * 0.5 - l.h, side: "l" },
  ];
};

/** Another body is under this text: it gets a background of its own until the body has passed. Not for a ship that flies, which is
 *  gone in a moment and is there to be seen. */
const crossed = (l: Label, x: number, y: number) => {
  for (const b of allBodies()) {
    const s = seen.get(b.key)!, there = "show" in b ? (b as MoonBody).show : 1;
    if (b.key === l.id || b.kind === "belt" || b.key === DOCK || s.z <= 0.1 || (live.fade.get(b.key) ?? 1) * there < 0.3) continue;
    if (Math.hypot(s.x - Math.min(Math.max(s.x, x), x + l.w), s.y - Math.min(Math.max(s.y, y), y + l.h)) < s.r) return true;
  }
  return false;
};

/* ── The stars of today ─────────────────────────────────────────────── */

/* They go to the sky that is free in the view of the whole map: out of the bodies, and of the texts and moons that stay still. */
const drawn = new Map<string, [number, number]>(), before = new Map<string, [number, number]>(), held = new Map<string, Area>();
let heldIn = "";
const round = (x: number, y: number, rx: number, ry: number, cost: number): Area => ({ x: x - rx, y: y - ry, r: x + rx, b: y + ry, round: true, cost });
/** home: the camera is there, and nobody turned it. From anywhere else what was seen there still counts. */
const placeStars = (w: number, h: number, home: boolean) => {
  const { plan, workers, hot } = get();
  if (heldIn !== `${w}x${h}`) { heldIn = `${w}x${h}`; held.clear(); before.clear(); }
  if (home && atHome()) {
    const there = new Set(["travel"]), hold = (key: string, x: number, y: number, area: Area) => {
      const was = before.get(key);
      there.add(key); before.set(key, [x, y]);
      if (was && Math.hypot(was[0] - x, was[1] - y) < 1) held.set(key, area);
    };
    labels.forEach((l, key) => { const at = drawn.get(key); if (l.shown && at) hold(key, ...at, { x: at[0], y: at[1], r: at[0] + l.w, b: at[1] + l.h, cost: FULL }); });
    plan.moons.forEach((m) => {
      const b = body(`w:${m.id}`), s = seen.get(`w:${m.id}`), k = workers.get(m.id);
      if (b && s && k && (k.state !== "working" || hot.has(m.project))) hold(b.key, s.x, s.y, round(s.x, s.y, s.r * 2.1, s.r * 2.1, FULL));
    });
    held.forEach((_, key) => { if (!there.has(key)) { held.delete(key); before.delete(key); } });
  }
  if (!plan.stars.length) { settleStars(new Map()); return; }
  const nav = document.querySelector<HTMLElement>(".travel");
  if (nav?.offsetWidth && (home || !held.has("travel"))) { const x = w / 2 - nav.offsetWidth / 2; held.set("travel", { x, y: nav.offsetTop, r: x + nav.offsetWidth, b: nav.offsetTop + nav.offsetHeight, cost: FULL }); }
  const areas = [...held.values()], from = (pos: Vector3, r: number) => see(pos, r, homeCamera, w, h, { x: 0, y: 0, r: 0, z: 0, hidden: false }), at = new Map<string, Seen>();
  const disc = (key: string, pos: Vector3, r: number, wide: number, high: number) => { const s = from(pos, r); at.set(key, s); areas.push(round(s.x, s.y, s.r * wide, s.r * high, FULL)); return s; };
  disc(STAR, body(STAR)!.pos, body(STAR)!.r, 1.75, 1.75);
  disc(DOCK, body(DOCK)!.pos, body(DOCK)!.r, 1.2, 1.2);
  const belt = body(BELT);
  if (belt) disc(BELT, belt.pos, belt.r, 2, 1);
  plan.planets.forEach((p) => {
    const b = body(`p:${p.id}`) as PlanetBody, k = (RINGED[p.name] ?? 1) + 0.08, s = disc(b.key, b.at, p.r, k, k), all = s.r * (p.reach / p.r);
    areas.push(round(s.x, s.y, all, all * 0.8, 2)); // its moons pass there
  });
  // A text may go to any of its sides later: better not there either, if there is room.
  labels.forEach((l) => {
    if (l.kind === "worker") return;
    const s = l.kind === "band" ? { x: 0, y: 0 } : at.get(l.id);
    if (s) spots(l, homeCamera, w, h, at.get(l.id)).forEach((p) => areas.push({ x: s.x + p.x, y: s.y + p.y, r: s.x + p.x + l.w, b: s.y + p.y + l.h, cost: 1 }));
  });
  settleStars(scatter(plan.stars, { w, h }, starReach(h) + 2, areas, starHomes()));
};

/** Hidden labels keep following their body until they have faded out. */
const fading = new WeakMap<HTMLElement, number>();
const gone = (l: Label) => {
  if (l.shown) { fading.delete(l.el); return false; }
  const since = fading.get(l.el);
  if (since === undefined) fading.set(l.el, performance.now());
  return since !== undefined && performance.now() - since > 350;
};

const inside = (x: number, l: Label, w: number) => Math.min(Math.max(x, 8), Math.max(8, w - l.w - 8));

let clock = 1, lastPlace: unknown = null, lastKey = "";
/** home: the camera shows the whole map, and stays there. */
export const placeLabels = (camera: PerspectiveCamera, w: number, h: number, dt: number, still: boolean, home: boolean) => {
  for (const b of allBodies()) look(b, camera, w, h);
  seen.forEach((_, key) => { if (!body(key)) seen.delete(key); });
  clock += dt;
  const { place } = get();
  const decide = still || clock > 0.12 || place !== lastPlace;
  if (decide) {
    clock = 0;
    // A new place is a new composition: nobody insists on the side they had.
    const key = `${place.kind}${projectAt(place)}${"id" in place ? place.id : ""}${get().arrived}`;
    if (key !== lastKey) labels.forEach((l) => { l.side = -1; });
    lastKey = key;
    lastPlace = place;
    const stage = document.querySelector(".space3d")!.getBoundingClientRect();
    const crowded = place.kind === "overview" && [...labels.values()].filter((l) => l.kind === "worker" && wanted(l) > 8).length > 6;
    document.querySelector(".labels3d")!.classList.toggle("crowded", crowded); // so many that each one says less
    const taken: Box[] = [...document.querySelectorAll<HTMLElement>(".where, .travel, .panel, .legend")].filter((e) => e.offsetWidth).map((e) => {
      const r = e.getBoundingClientRect();
      return { x: r.left - stage.left, y: r.top - stage.top, r: r.right - stage.left, b: r.bottom - stage.top };
    });
    const ui = taken.length;
    const { workers } = get(), framed = (b: Body) => { const w = b.kind === "moon" && workers.get((b as MoonBody).id); return !!w && needsYou(w); };
    const discs = [...allBodies()].filter((b) => seen.get(b.key)!.z > 0.1).map((b) => {
      const s = seen.get(b.key)!, k = b.kind === "planet" ? 0.85 : b.kind === "belt" ? 0.5 : framed(b) ? 1.75 : 1, wide = b.kind === "belt" ? 1.8 : b.kind === "planet" && (b as PlanetBody).name === "Saturno" ? 1.85 : k;
      return { id: b.key, box: { x: s.x - s.r * wide, y: s.y - s.r * k, r: s.x + s.r * wide, b: s.y + s.r * k } };
    });
    // The names of the orbits have where to choose, so it is them who leave the stars of today alone.
    const reach = starReach(h) + 2, stars = home ? [...starHomes().values()].map(([u, q]): Box => ({ x: u * w - reach, y: q * h - reach, r: u * w + reach, b: q * h + reach })) : [];
    const order = [...labels.values()].map((l) => ({ l, rank: wanted(l) })).sort((a, b) => b.rank - a.rank);
    order.forEach(({ l, rank }) => {
      const s = l.kind === "band" ? { x: 0, y: 0, z: 1, r: 1 } : seen.get(l.id) ?? { x: 0, y: 0, z: 0, r: 0 };
      let ok = rank > 0 && s.z > 0.1 && l.w > 0;
      if (ok && l.kind !== "band") ok = s.x > -20 && s.x < w + 20 && s.y > -20 && s.y < h + 20;
      if (ok && rank < 8 && l.kind !== "band" && covered(l.id)) ok = false;
      const all = ok ? spots(l, camera, w, h) : [];
      let best = -1, cost = Infinity, bestBox: Box | null = null;
      const area = l.w * l.h;
      all.forEach((p, i) => {
        const x = l.kind === "worker" ? inside(s.x + p.x, l, w) : s.x + p.x, y = s.y + p.y, box = { x, y, r: x + l.w, b: y + l.h };
        const hit = taken.reduce((sum, t, j) => sum + overlap(box, t, j < ui ? 10 : 5), 0) / area;
        const over = discs.reduce((sum, d) => sum + (d.id === l.id && l.kind !== "worker" ? 0 : overlap(box, d.box)), 0) / area + (l.kind === "band" ? stars.reduce((sum, b) => sum + overlap(box, b), 0) / area : 0);
        const on = l.kind === "worker" && discs.some((d) => d.id !== l.id && overlap(box, d.box) > 0.004 * area); // it would hide who is there
        const out = 1 - Math.max(0, Math.min(box.r, w - 6) - Math.max(box.x, 6)) * Math.max(0, Math.min(box.b, h - 4) - Math.max(box.y, 4)) / area;
        const k = hit * 9 + out * 12 + over * (l.kind === "band" ? 9 : 1.6) + (l.kind === "planet" && over > 0.004 ? (rank < 6 ? 2 : 0.5) : 0) + (on ? 0.3 : 0) + i * (l.kind === "planet" ? 0.12 : 0.05) - (l.shown && i === l.side ? 0.2 : 0);
        if (k < cost) { cost = k; best = i; bestBox = box; }
      });
      // Two texts on top of each other cannot be read: whoever comes later steps out. Its moon still shines, with its sign.
      const clash = bestBox ? taken.slice(ui).some((t) => overlap(bestBox!, t) > 24) : false;
      const limit = rank >= 9 ? Infinity : rank >= 8 ? 6 : l.kind === "planet" && rank >= 6 ? 3 : 1.05;
      const show = best >= 0 && cost < limit && (!clash || rank >= 10);
      if (show && bestBox) {
        l.side = best;
        taken.push(bestBox);
        const side = all[best].side;
        if (l.el.dataset.side !== side) l.el.dataset.side = side;
      }
      if (show !== l.shown) {
        l.shown = show;
        l.el.style.opacity = show ? "1" : "0";
        l.el.inert = !show;
        if (show) l.placed = false;
      }
    });
    placeStars(w, h, home);
  }
  drawn.clear();
  labels.forEach((l, key) => {
    if (gone(l)) return;
    const all = spots(l, camera, w, h), p = all[Math.min(Math.max(0, l.side), all.length - 1)], s = l.kind === "band" ? { x: 0, y: 0 } : seen.get(l.id);
    if (!p || !s) return;
    // It changes sides with a short glide; it never jumps.
    const k = l.placed && !still ? 1 - Math.exp(-11 * dt) : 1;
    l.ox += (p.x - l.ox) * k;
    l.oy += (p.y - l.oy) * k;
    l.placed = true;
    let x = s.x + l.ox, y = s.y + l.oy;
    if (l.kind !== "band" && l.kind !== "dock") x = inside(x, l, w);
    if (l.kind === "worker" && get().place.kind !== "overview") y = Math.min(Math.max(y, 6), Math.max(6, h - l.h - 6));
    l.el.style.transform = `translate3d(${x.toFixed(1)}px, ${y.toFixed(1)}px, 0)`;
    drawn.set(key, [x, y]);
    l.el.classList.toggle("paired", live.hover === l.id);
    if (l.kind !== "band") l.el.classList.toggle("crossed", crossed(l, x, y));
  });
};
