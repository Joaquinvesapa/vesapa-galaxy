import { Euler, MathUtils, PerspectiveCamera, Quaternion, Vector3 } from "three";
import type { Place } from "../journey";
import { live } from "../live";
import { change, clock, comeOf, goOf, hangar, HANGAR, inAir, land, leaving, seenAt, shipAt, tick, type Spots, type Trip } from "../fleet";
import { DOCK_AT, LEAN, onOrbit, shapeOf, STAR_R, type Plan } from "../place";
import { needsYou, type Band, type Errand, type PlanetName, type Worker } from "../types";

/* The bodies at this moment. Where each one belongs comes from the plan (place.ts); here they turn, and glide there from where
 * they were seen. No drawing: the scene reads these positions on every frame. */

export interface Body {
  key: string;
  kind: "star" | "planet" | "moon" | "ship" | "belt";
  pos: Vector3;
  r: number;
  /** How far its whole system reaches: rings, moons, and moons of its moons. */
  reach: number;
}
export interface PlanetBody extends Body {
  id: string;
  name: PlanetName | "";
  band: Band;
  at: Vector3;
  /** What is left of a change of place. */
  off: Vector3;
  to: { r: number; reach: number };
  tilt: Quaternion;
  spin: number;
}
export interface MoonBody extends Body {
  id: string;
  project: string;
  /** The body in the middle: a planet or another moon. */
  host: Body;
  R: number;
  angle: number;
  speed: number;
  plane: Quaternion;
  off: Vector3;
  to: { r: number; reach: number; R: number };
  /** For its own craters. */
  seed: number;
  /** Where it belongs. pos is where it is seen: a ship may be bringing it, or taking it. */
  base: Vector3;
  /** How much of it is seen, of its orbit, and of its size. */
  show: number;
  ring: number;
  size: number;
}
/** A ship that flies: where it looks, how hard it pushes, how it leans, and how much of it is seen. */
export interface ShipBody extends Body { to: Vector3; gas: number; turn: number; show: number }

const { degToRad } = MathUtils, { mix, smooth } = GalaxyMotion;
const TAU = Math.PI * 2;

export const STAR = "star", DOCK = "dock", BELT = "belt";
export const planetKey = (id: string) => `p:${id}`;
export const moonKey = (id: string) => `w:${id}`;

/** The light comes from the star, a bit from above: so the planets in front of it still show an edge of day. */
const LIGHT_LIFT = 0.42;
/** Axis of each planet: [x, z] in degrees. Uranus lies on its side. */
const AXIS: Record<PlanetName | "", [number, number]> = {
  Saturno: [13, -14], "Júpiter": [3, 4], Neptuno: [8, 22], Urano: [14, 98], Tierra: [6, 23], Marte: [4, -24], Venus: [2, -6], Mercurio: [0, 3], "": [5, 12],
};
/** Turns per second. The quiet ones almost sleep. Venus turns backwards. */
const SPIN: Record<PlanetName | "", number> = {
  Saturno: 0.022, "Júpiter": 0.026, Neptuno: 0.02, Urano: 0.02, Tierra: 0.022, Marte: 0.022, Venus: -0.014, Mercurio: 0.012, "": 0.012,
};
const ASLEEP = 0.22;
/** How the ring of each moon leans, by its place around a planet or around another moon. */
const LEANS: [number, number][] = [[4, -5], [-5, -9], [5, 6], [-9, 8], [7, -2]];
const KID_LEANS: [number, number][] = [[14, 8], [18, -10], [-12, 10], [9, -14]];

const lean = (x: number, z: number) => new Quaternion().setFromEuler(new Euler(degToRad(x), 0, degToRad(z)));
const seedOf = (id: string) => [...id].reduce((n, c) => (n * 31 + c.charCodeAt(0)) % 997, 7) / 37;

const bodies = new Map<string, Body>();
const planets = new Map<string, PlanetBody>();
const moons = new Map<string, MoonBody>();
export const body = (key: string) => bodies.get(key);
export const planetBody = (id: string) => planets.get(id)!;
export const moonBody = (id: string) => moons.get(id)!;
export const allBodies = () => bodies.values();

let tall = false, mood = { alert: false, hot: new Set<string>(), workers: new Map<string, Worker>() };
export const isTall = () => tall;
export const orbitAxes = () => shapeOf(tall).orbits;

const fixed = (key: string, kind: Body["kind"], pos: Vector3, r: number, reach: number) => bodies.set(key, { key, kind, pos, r, reach });
fixed(STAR, "star", new Vector3(), STAR_R, STAR_R * 2);
/** The ship that waits beside the star while there are reports to review. */
fixed(DOCK, "ship", new Vector3(...DOCK_AT), 1.75, 1.75);

/** One for each place of the hangar. Apart from the bodies: nobody visits them, and no text looks for another side for them. */
export const ships: ShipBody[] = Array.from({ length: HANGAR }, (_, i) => ({ key: `ship:${i}`, kind: "ship", pos: new Vector3(), r: 1, reach: 1, to: new Vector3(0, 0, 1), gas: 0, turn: 0, show: 0 }));

/** Forgets whoever is neither in the plan nor waiting for its ship. */
const prune = () => {
  const here = new Set([...plan!.planets.map((p) => planetKey(p.id)), ...plan!.moons.map((m) => moonKey(m.id)), ...[...leaving()].map(moonKey), STAR, DOCK, ...(plan!.belt ? [BELT] : [])]);
  bodies.forEach((_, key) => { if (!here.has(key)) { bodies.delete(key); live.px.delete(key); live.fade.delete(key); if (live.hover === key) live.hover = null; } });
  planets.forEach((_, id) => here.has(planetKey(id)) || planets.delete(id));
  moons.forEach((_, id) => here.has(moonKey(id)) || moons.delete(id));
};
/** The moons that are gone and can still be seen. */
export const ghosts = () => { const here = new Set(plan!.moons.map((m) => m.id)); return [...leaving()].filter((id) => moons.has(id) && !here.has(id)); };

let plan: Plan | null = null;
export interface Next { plan: Plan; alert: boolean; hot: Set<string>; workers: Map<string, Worker> }
/** Takes a new plan. Whoever stays goes on from where it is seen, and ships fly for what happened; without `errands` everybody
 *  is in place at once. */
export const sync = (s: Next, errands: Errand[] | null) => {
  const snap = !errands, before = plan, needs = (w?: Worker) => ({ attn: !!w && needsYou(w) });
  const was = new Map((before?.moons ?? []).filter((m) => moons.has(m.id)).map((m) => [m.id, needs(mood.workers.get(m.id))])), back = new Set(before ? ghosts() : []);
  const settled = clock.now >= clock.wait && [...planets.values()].every((p) => p.off.length() < 0.05), reports = [...s.workers.values()].filter((w) => w.state === "review").length;
  plan = s.plan; mood = s; tall = plan.tall;
  if (snap) land(reports);

  s.plan.planets.forEach((p, i) => {
    const at = new Vector3(...p.at), to = { r: p.r, reach: p.reach };
    let b = planets.get(p.id);
    if (!b) {
      b = { key: planetKey(p.id), id: p.id, kind: "planet", name: p.name, band: p.band, pos: at.clone(), at, off: new Vector3(), r: snap ? p.r : 0.01, reach: p.reach, to, tilt: lean(...AXIS[p.name]), spin: i * 0.13 };
      planets.set(p.id, b); bodies.set(b.key, b);
    }
    if (b.name !== p.name) { b.name = p.name; b.tilt = lean(...AXIS[p.name]); }
    Object.assign(b, { band: p.band, at, to });
    if (snap) { b.off.set(0, 0, 0); b.r = p.r; b.reach = p.reach; } else b.off.copy(b.pos).sub(at);
    b.pos.copy(at).add(b.off);
  });
  s.plan.moons.forEach((m) => {
    const w = s.workers.get(m.id)!, host = m.host === null ? planets.get(m.project)! : moons.get(m.host)!, to = { r: m.r, reach: m.reach, R: m.R };
    const period = w.kind === "verificador" ? 24 + 4 * m.seat : m.depth > 1 ? 27 + 6 * m.seat : w.kind === "lider" ? 84 : 60 + 9 * m.seat;
    let b = moons.get(m.id);
    const from = b && !snap ? b.pos.clone() : null, moved = b && (b.host !== host || back.has(m.id));
    if (!b) {
      b = {
        key: moonKey(m.id), id: m.id, kind: "moon", project: m.project, host, pos: new Vector3(), off: new Vector3(), R: m.R, r: m.r, reach: m.reach, to, plane: new Quaternion(), speed: 0, seed: seedOf(m.id), base: new Vector3(), show: 1, ring: 1, size: 1,
        angle: degToRad(40 + m.seat * 137.5 + m.depth * 160 + s.plan.planets.findIndex((p) => p.id === m.project) * 63),
      };
      moons.set(m.id, b); bodies.set(b.key, b);
    }
    const [x, z] = m.depth > 1 ? KID_LEANS[m.seat % KID_LEANS.length] : LEANS[m.seat % LEANS.length];
    // Triton goes around Neptune backwards.
    Object.assign(b, { project: m.project, host, to, plane: lean(x, z), speed: (TAU / period) * (m.depth === 1 && planets.get(m.project)!.name === "Neptuno" ? -1 : 1) });
    if (snap || moved) b.R = m.R;
    if (snap) { b.r = m.r; b.reach = m.reach; b.off.set(0, 0, 0); }
    place(b);
    if (from && moved) { b.off.add(from).sub(b.pos); place(b); } // around somebody else now, or back from its way out: it glides there
  });
  if (plan.belt) fixed(BELT, "belt", new Vector3(...plan.belt.at), plan.belt.reach * 0.5, plan.belt.reach);
  if (errands) {
    const lit = new Set(before?.stars), stars = new Set(s.plan.stars.filter((id) => !lit.has(id)));
    change({ was, is: new Map(s.plan.moons.map((m) => [m.id, needs(s.workers.get(m.id))])), errands, stars, settled, reports, spots });
  }
  prune();
  openAngles.clear();
  overview.stale = true; overview.snap ||= snap;
};
export const forget = () => { live.px.clear(); live.fade.clear(); live.hover = null; };
/** What was in the air is over: everybody is where the state says. */
export const finish = () => { if (plan) { land([...mood.workers.values()].filter((w) => w.state === "review").length); prune(); } };

/** The moons that a ship has to visit, around its planet. */
const spots = (job: Errand): Spots | null => {
  const p = planets.get(job.project);
  if (!p) return null;
  const at = (m: MoonBody) => ({ id: m.id, at: m.base.clone().sub(p.pos).toArray() }), here = plan!.moons.filter((m) => m.project === job.project).map((m) => m.id);
  const some = (ids: string[]) => ids.flatMap((id) => moons.get(id) ?? []).map(at), others = [...job.order, ...job.report].filter((id) => here.includes(id));
  return { planet: p.at.toArray(), body: p, drop: some(job.drop), pick: some(job.pick), others: some(others), any: some(here.slice(0, 1)) };
};

const seat = (h: Body) => ("base" in h ? (h as MoonBody).base : h.pos), out = new Vector3();
/** A point of its orbit: that much further on, and that part of the way out from its host. */
const onRing = (m: MoonBody, ahead: number, far: number, to: Vector3) => to.set(Math.cos(m.angle + ahead) * m.R * far, 0, Math.sin(m.angle + ahead) * m.R * far).applyQuaternion(m.plane).add(seat(m.host)).add(m.off);
const place = (m: MoonBody) => m.pos.copy(onRing(m, 0, 1, m.base));

/* A moon that comes waits for its ship, and then slides from it to its place; without one it comes out from behind its planet.
 * One that goes waits for its ship and gets into it, or goes on its own to be a star, or hides behind its planet. */
type OnWay = { from?: Vector3 };
const travel = (m: MoonBody) => {
  const come = comeOf(m.id), go = goOf(m.id), { now } = clock;
  m.show = m.ring = m.size = 1;
  if (come) {
    const v = GalaxyMotion.arrival(come, now), here = now >= come.at, e = come as OnWay;
    m.show = here ? v.body : 0; m.ring = here ? v.ring : 0; m.size = mix(0.5, 1, v.body);
    if (!come.trip) onRing(m, (1 - v.out) * 2, v.out, m.pos);
    else if (here) m.pos.addScaledVector((e.from ??= new Vector3(...shipAt(come.trip, come.at).at).sub(m.base)), v.slip);
  } else if (go) {
    const v = GalaxyMotion.departure(go, now, go.textAt), e = go as OnWay;
    m.show = v.body; m.ring = v.ring; m.size = v.size;
    if (go.trip) { if (v.lift) m.pos.lerp(out.set(...shipAt(go.trip, now).at), v.lift); }
    else if (go.star) { const star = starAt(m.id); if (star) bow((e.from ??= m.pos.clone()), star, v.lift, m.pos); }
    else onRing(m, (1 - v.out) * 2, v.out, m.pos);
  }
};
/** On the way from one place to another, along a bow. */
export const bow = (from: Vector3, to: [number, number, number], q: number, at: Vector3) => {
  const k = smooth(Math.max(0, Math.min(1, q)));
  return at.copy(from).lerp(out.set(...to), k).setY(at.y + from.distanceTo(out) * 0.12 * 4 * k * (1 - k));
};
const fly = (s: ShipBody, trip: Trip | null) => {
  s.show = trip ? seenAt(trip, clock.now - trip.t) : 0;
  if (!trip || !s.show) return;
  const c = shipAt(trip, clock.now);
  s.pos.set(...c.at); s.to.set(...c.to); s.gas = c.gas; s.turn = c.turn;
};

export const orbitPlanes = LEAN.map(([x, z]) => lean(x, z));

/** Direction from a point to the light. */
export const lightFrom = (pos: Vector3, out = new Vector3()) =>
  out.set(-pos.x, pos.length() * LIGHT_LIFT - pos.y, -pos.z).normalize();

/* ── Time ───────────────────────────────────────────────────────────── */

const flat = new Vector3(), dir = new Vector3(), toA = new Vector3(), toB = new Vector3();

/** The place on its orbit where a moon can be seen from the whole map and from the view of its planet. */
const openAngle = (m: MoonBody, views: Vector3[]) => {
  let best = m.angle, score = -Infinity;
  for (let i = 0; i < 72; i++) {
    const a = (i / 72) * TAU;
    dir.set(Math.cos(a), 0, Math.sin(a)).applyQuaternion(m.plane);
    const worst = Math.min(...views.map((v) => { const k = dir.dot(v); return Math.sqrt(1 - k * k) + 0.25 * k; }));
    if (worst > score) { score = worst; best = a; }
  }
  return best;
};
const openAngles = new Map<string, number>(), seenFrom: View = { pos: new Vector3(), focus: new Vector3() }, front: Look = { yaw: 0, pitch: 0, zoom: 1 };
const openAngleOf = (m: MoonBody) => {
  if (!openAngles.has(m.key)) {
    const at = planetBody(m.project).at;
    viewOf({ kind: "overview" }, front, 1.6, seenFrom); toA.copy(seenFrom.pos).sub(at).normalize();
    viewOf({ kind: "planet", id: m.project }, front, 1.6, seenFrom); toB.copy(seenFrom.pos).sub(at).normalize();
    openAngles.set(m.key, openAngle(m, [toA, toB]));
  }
  return openAngles.get(m.key)!;
};

export const sky = { time: 40, rate: 1 };
const shortest = (a: number) => MathUtils.euclideanModulo(a + Math.PI, TAU) - Math.PI;

/** Moves the sky. Who works, moves; the project where somebody needs you, waits. */
export const advance = (dt: number, at: Place, still: boolean) => {
  if (!still) tick(dt); else if (inAir()) finish();
  const { alert, hot, workers } = mood, waits = clock.now < clock.wait, calm = live.hover ? 0 : (at.kind === "moon" ? 0.35 : 1) * (alert ? 0.5 : 1);
  sky.rate += (calm - sky.rate) * (1 - Math.exp(-5 * dt));
  const step = still ? 0 : dt * sky.rate, near = still ? 1 : waits ? 0 : 1 - Math.exp(-2.6 * dt);
  sky.time += step;
  planets.forEach((b) => {
    if (!hot.has(b.id)) b.spin += step * SPIN[b.name] * (b.band ? ASLEEP : 1);
    b.off.multiplyScalar(1 - near);
    b.pos.copy(b.at).add(b.off);
    b.r += (b.to.r - b.r) * near; b.reach += (b.to.reach - b.reach) * near;
  });
  moons.forEach((m) => { // hosts come first
    const w = workers.get(m.id); // none: it is gone, and goes on turning until its ship comes
    if (w && needsYou(w)) {
      const d = shortest(openAngleOf(m) - m.angle);
      m.angle += still ? d : d * (1 - Math.exp(-2.4 * dt));
    } else if (!hot.has(m.project) && (!w || w.state === "working")) m.angle += step * m.speed;
    m.off.multiplyScalar(1 - near);
    m.r += (m.to.r - m.r) * near; m.reach += (m.to.reach - m.reach) * near; m.R += (m.to.R - m.R) * near;
    place(m);
  });
  moons.forEach(travel);
  ships.forEach((s, i) => fly(s, hangar[i]));
  (["d", "x", "z"] as const).forEach((k) => { overview[k] += (overview.to[k] - overview[k]) * near; });
  today.forEach((s) => { s.at[0] += (s.home[0] - s.at[0]) * near; s.at[1] += (s.home[1] - s.at[1]) * near; });
};

/** Whether a body stands between the camera and what is being looked at. room: how much of it has to stay clear, in radiuses. */
export const blocks = (b: Body, eye: Vector3, goal: Body, room: number) => {
  line.copy(goal.pos).sub(eye);
  const k = to.copy(b.pos).sub(eye).dot(line) / line.lengthSq();
  return k > -0.1 && k < 0.98 && to.addScaledVector(line, -k).length() < b.r * 1.15 + goal.r * k * room;
};
const line = new Vector3(), to = new Vector3();
/** Who is being looked at. */
export const goalOf = (at: Place): Body | undefined => (at.kind === "moon" ? moons.get(at.id) : at.kind === "planet" ? planets.get(at.id) : at.kind === "belt" ? bodies.get(BELT) : undefined);

/* ── Points of view ─────────────────────────────────────────────────── */

export interface View { pos: Vector3; focus: Vector3 }
/** What the person did with the pointer: turn, tilt and get closer, inside some limits. */
export interface Look { yaw: number; pitch: number; zoom: number }
export const FOV = 30;
const HALF = Math.tan(degToRad(FOV / 2));

export const limitsOf = (at: Place) =>
  at.kind === "overview"
    ? { yaw: degToRad(50), low: degToRad(14), high: degToRad(80), near: 0.42, far: 1.18 }
    : { yaw: degToRad(110), low: degToRad(-28), high: degToRad(72), near: 0.62, far: 1.55 };

const polar = (yaw: number, pitch: number, d: number, out: Vector3) =>
  out.set(Math.cos(yaw) * Math.cos(pitch), Math.sin(pitch), Math.sin(yaw) * Math.cos(pitch)).multiplyScalar(d);

const overview = { window: "", stale: true, snap: true, d: 100, x: 0, z: 0, to: { d: 100, x: 0, z: 0 } };
const YAW = Math.PI / 2, pitchOf = () => degToRad(tall ? 60 : 37);
const fitCam = new PerspectiveCamera(FOV, 1, 0.1, 1000), p3 = new Vector3();
/** What the view of the whole map always has inside, with or without somebody there: so a new state does not move the camera. */
const ALWAYS: [Band, number, number][] = [[0, 176, 17], [0, -38, 7], [0, 33, 7], [1, 4, 4], [2, 101, 3.6], [3, -147, 3.6], [3, -30, 3.2]];
const ALWAYS_TALL: [Band, number, number][] = [[0, 97, 7], [0, 172, 6], [1, 32, 4], [2, 126, 3.4], [3, -118, 4], [3, -58, 3.4]];

/** Finds the closest point of view from which every planet, its moons and its name fit in the window. */
export const fitOverview = (w: number, h: number) => {
  const key = `${w}x${h}${tall}`;
  if (key !== overview.window) { overview.window = key; overview.snap = overview.stale = true; }
  if (!overview.stale) return;
  overview.stale = false;
  const pitch = pitchOf(), focus = new Vector3();
  fitCam.aspect = w / h;
  fitCam.updateProjectionMatrix();
  const px = 2 / h, side = 0.95, top = 1 - 34 * px, bottom = -1 + (tall ? 122 : 128) * px;
  const points = [
    ...(tall ? ALWAYS_TALL : ALWAYS).map(([band, angle, half]) => ({ at: new Vector3(...onOrbit(tall, band, angle)), half, r: 2 })),
    ...[...planets.values()].map((o) => ({ at: o.at, half: Math.max(o.to.r * 2.4, tall ? o.to.r * 2 : o.to.reach * 0.86), r: o.to.r })),
    ...(bodies.has(BELT) ? [{ at: body(BELT)!.pos, half: body(BELT)!.reach, r: 2 }] : []),
  ];
  // The whole back of the last orbit shows too: it closes the drawing at the top.
  const back = new Vector3(...onOrbit(tall, 3, -90));
  let d = 100;
  const box = () => {
    let l = 9, r = -9, t = -9, b = 9;
    fitCam.position.copy(polar(YAW, pitch, d, p3)).add(focus);
    fitCam.lookAt(focus);
    fitCam.updateMatrixWorld();
    points.forEach((o) => [[-o.half, 0], [o.half, 0], [0, o.r], [0, -o.r]].forEach(([x, y]) => {
      p3.set(o.at.x + x, o.at.y + y, o.at.z).project(fitCam);
      l = Math.min(l, p3.x); r = Math.max(r, p3.x); t = Math.max(t, p3.y); b = Math.min(b, p3.y);
    }));
    t = Math.max(t, p3.copy(back).project(fitCam).y);
    return { l, r, t, b };
  };
  let lo = 40, hi = 520;
  for (let i = 0; i < 22; i++) {
    d = (lo + hi) / 2;
    for (let j = 0; j < 5; j++) {
      const e = box(), unit = d * HALF;
      focus.x += ((e.l + e.r) / 2) * unit * fitCam.aspect;
      focus.z -= (((e.t + e.b) / 2 - (top + bottom) / 2) * unit) / Math.sin(pitch);
    }
    const e = box();
    if (e.r - e.l < 2 * side && e.t - e.b < top - bottom) hi = d; else lo = d;
  }
  overview.to = { d: hi, x: focus.x, z: focus.z };
  if (overview.snap) Object.assign(overview, overview.to);
  overview.snap = false;
  fitCam.position.copy(polar(YAW, pitch, hi, p3)).add(focus);
  fitCam.lookAt(focus);
  fitCam.updateMatrixWorld();
};
/** The camera of the whole map, where it stays when nobody turns it. */
export const homeCamera = fitCam;
/** The camera in use is there, or almost: whatever is still is where it is going to be. */
export const atHome = () => (["d", "x", "z"] as const).every((k) => Math.abs(overview.to[k] - overview[k]) < 0.1);

/* ── Tasks closed today ─────────────────────────────────────────────── */

/* The place of a star is a place of the window in the view of the whole map (see scatter), so there it is always seen, however the
 * camera has to stand for the planets to fit. Behind that place, it is in space like everybody else. */
const today = new Map<string, { at: [number, number]; home: [number, number] }>();
export const starHomes = () => new Map([...today].map(([id, s]) => [id, s.home]));
/** One that arrives is there at once, and one that has to move glides. */
export const settleStars = (homes: Map<string, [number, number]>) => {
  today.forEach((_, id) => homes.has(id) || today.delete(id));
  homes.forEach((home, id) => { const s = today.get(id); if (s) s.home = home; else today.set(id, { at: [...home], home }); });
};
/** Some farther than others: when the camera travels, they pass at different speeds. */
const deepOf = (id: string) => 1 + 0.3 * (seedOf(id) % 1);
/** How large a star is, by its distance: a readable size from far away, and never in the way from close. */
export const starSize = (far: number) => Math.min(1.15, far * 0.0062);
/** Pixels from the middle of the closest one to its points. */
export const starReach = (h: number) => ((starSize(overview.to.d) / overview.to.d) * h) / 2 / HALF;
const across = new Vector3(), upward = new Vector3(), spot: [number, number, number] = [0, 0, 0];
export const starAt = (id: string) => {
  const s = today.get(id);
  if (!s) return null;
  const pitch = pitchOf(), far = overview.d * deepOf(id), half = far * HALF;
  polar(YAW, pitch, 1, across); // towards the camera
  upward.set(0, Math.cos(pitch), -Math.sin(pitch)).multiplyScalar((1 - 2 * s.at[1]) * half);
  across.multiplyScalar(overview.d - far).add(upward);
  spot[0] = overview.x + across.x + (2 * s.at[0] - 1) * half * fitCam.aspect; spot[1] = across.y; spot[2] = overview.z + across.z;
  return spot;
};

/** Of the day and the night of a planet, how much of each the camera sees. */
const PHASE: Record<PlanetName | "", number> = {
  Saturno: 58, "Júpiter": 60, Neptuno: 62, Urano: 58, Tierra: 74, Marte: 60, Venus: 66, Mercurio: 66, "": 64,
};

/** Writes where the camera should be for a place. `aspect` is that of the free part of the window. */
export const viewOf = (at: Place, look: Look, aspect: number, out: View) => {
  const lim = limitsOf(at);
  let yaw = YAW, pitch = pitchOf(), d = overview.d;
  const planet = at.kind === "planet" ? planets.get(at.id) : undefined, moon = at.kind === "moon" ? moons.get(at.id) : undefined;
  if (at.kind === "central") {
    yaw = Math.PI / 2 - 0.5; pitch = degToRad(14); d = tall ? 76 : 42;
    out.focus.copy(body(STAR)!.pos);
  } else if (planet) {
    const b = planet, sun = Math.atan2(-b.pos.z, -b.pos.x), turn = degToRad(PHASE[b.name]);
    // Of the two sides from which the planet shows both day and night, the one closer to the front of the map.
    yaw = Math.sin(sun + turn) > Math.sin(sun - turn) ? sun + turn : sun - turn;
    pitch = degToRad(tall ? 36 : b.reach > b.r * 2.2 ? 21 : 13);
    const wide = tall ? Math.max(b.reach * 0.78, Math.min(b.reach * 1.14, b.r * 3.4)) : b.reach * 1.12;
    d = Math.max(b.r / (HALF * (tall ? 0.27 : 0.42)), wide / (HALF * aspect), b.reach / (HALF * 1.7));
    out.focus.copy(b.pos);
  } else if (moon) {
    flat.copy(moon.base).sub(seat(moon.host));
    // From outside, with its planet (or its leader) behind and to one side.
    yaw = Math.atan2(flat.z, flat.x) + degToRad(tall ? 26 : 40);
    pitch = degToRad(9);
    d = (moon.r / HALF) * (tall ? 5.4 : 3.6);
    out.focus.copy(moon.base);
  } else if (at.kind === "belt" && bodies.has(BELT)) {
    const b = body(BELT)!;
    yaw = Math.atan2(b.pos.z, b.pos.x) + degToRad(24); pitch = degToRad(18); d = b.reach / (HALF * Math.min(0.8, aspect * 0.62));
    out.focus.copy(b.pos);
  } else out.focus.set(overview.x, 0, overview.z);
  pitch = MathUtils.clamp(pitch + look.pitch, lim.low, lim.high);
  polar(yaw + look.yaw, pitch, d * look.zoom, out.pos).add(out.focus);
};
