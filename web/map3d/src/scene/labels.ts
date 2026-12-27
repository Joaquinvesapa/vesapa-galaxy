import { Vector3, type PerspectiveCamera } from "three";
import { projectAt } from "../journey";
import { dock, textOf } from "../fleet";
import { labels, type Label } from "../labelBox";
import { live } from "../live";
import { get } from "../store";
import { needsYou } from "../types";
import { allBodies, body, DOCK, isTall, orbitAxes, orbitPlanes, ships, type Body, type MoonBody, type PlanetBody, type ShipBody } from "./world";

/* The texts are HTML over the canvas. Each one follows its body, looks for a free side, and steps out when there is
 * no room: a hidden name is one click away, two names on top of each other cannot be read at all. */

interface Box { x: number; y: number; r: number; b: number }
interface Spot { x: number; y: number; side: string }

const v = new Vector3(), c = new Vector3();
interface Seen { x: number; y: number; r: number; z: number; hidden: boolean }
const seen = new Map<string, Seen>();
export const seenOf = (key: string) => seen.get(key);

const look = (b: Body, camera: PerspectiveCamera, w: number, h: number) => {
  v.copy(b.pos).applyMatrix4(camera.matrixWorldInverse);
  const z = -v.z, focal = h / 2 / Math.tan((camera.fov * Math.PI) / 360);
  v.applyMatrix4(camera.projectionMatrix);
  const s = seen.get(b.key) ?? { x: 0, y: 0, r: 0, z: 0, hidden: false };
  s.x = ((v.x + 1) / 2) * w; s.y = ((1 - v.y) / 2) * h; s.z = z; s.r = z > 0.1 ? (b.r / z) * focal : 0;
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
const spots = (l: Label, camera: PerspectiveCamera, w: number, h: number): Spot[] => {
  if (l.kind === "band") {
    const i = Number(l.id), [a, b] = orbitAxes()[i];
    return (isTall() ? [62, 75, 118, 105, -75] : [-66, -74, -58, -82, 60, 120]).map((deg) => {
      const t = (deg * Math.PI) / 180;
      c.set(Math.cos(t) * a, 0, Math.sin(t) * b).applyQuaternion(orbitPlanes[i]).project(camera);
      return { x: ((c.x + 1) / 2) * w - l.w / 2, y: ((1 - c.y) / 2) * h - l.h / 2, side: "c" };
    });
  }
  const s = seen.get(l.id), b = body(l.id);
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

/** Another body is under this text: it gets a background of its own until the body has passed. */
const crossed = (l: Label, x: number, y: number, all: Body[]) => {
  for (const b of all) {
    const s = seen.get(b.key)!, there = "show" in b ? (b as MoonBody | ShipBody).show : 1;
    if (b.key === l.id || b.kind === "belt" || b.key === DOCK || s.z <= 0.1 || (live.fade.get(b.key) ?? 1) * there < 0.3) continue;
    if (Math.hypot(s.x - Math.min(Math.max(s.x, x), x + l.w), s.y - Math.min(Math.max(s.y, y), y + l.h)) < s.r) return true;
  }
  return false;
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
export const placeLabels = (camera: PerspectiveCamera, w: number, h: number, dt: number, still: boolean) => {
  const everybody = [...allBodies(), ...ships];
  for (const b of everybody) look(b, camera, w, h);
  seen.forEach((_, key) => { if (!body(key) && !key.startsWith("ship:")) seen.delete(key); });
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
        const over = discs.reduce((sum, d) => sum + (d.id === l.id && l.kind !== "worker" ? 0 : overlap(box, d.box)), 0) / area;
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
  }
  labels.forEach((l) => {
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
    l.el.classList.toggle("paired", live.hover === l.id);
    if (l.kind !== "band") l.el.classList.toggle("crossed", crossed(l, x, y, everybody));
  });
};
