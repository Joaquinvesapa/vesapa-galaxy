import { DOCK_AT, STAR_R, STAR_ROOM, type Vec } from "./place.ts";
import type { Errand, Move, Way } from "./types.ts";

/* The ships of this sky. Why one flies, whom it takes, and who waits for it are the rules of the flat map: errandsBetween,
 * route, meetings and traffic in motion.js, and tripOf in galaxy.js. They work on a plane, in pixels: this sky seen from above,
 * with the same tilt as there. Here each way gets its height in space. No three.js, so Node tests it. */

/** Pixels of those rules for each unit of this sky. */
const PX = 10;
type Flat = { x: number; y: number };
const flat = ([x, , z]: Vec): Flat => ({ x: x * PX, y: z * PX * GalaxyMotion.FLAT });

/** A moon, by its place around its planet. */
export interface Spot { id: string; at: Vec }
/** Who the trip is for: see tripOf. planet is where it is going to be. */
export interface Spots { planet: Vec; body?: { pos: { x: number; y: number; z: number } }; drop?: Spot[]; pick?: Spot[]; others?: Spot[]; any?: Spot[] }
export interface Trip extends Way {
  /** Set by traffic when it takes off. */
  t: number;
  review: boolean;
  reports: number;
  /** Where its planet was going to be, and the planet itself, which may move meanwhile. */
  planet: Vec;
  body?: Spots["body"];
  /** How high each moon it visits is, by its angle. */
  tops: { a: number; y: number }[];
  /** How much it rises between the star and the planet, to pass over whoever is in the middle. */
  rise: number;
}

/** The way of a ship for an errand, or null when there is nobody to visit. */
export const chart = (job: Errand, { planet, body, drop = [], pick = [], others = [], any = [] }: Spots): Trip | null => {
  const above = (m: Spot) => { const p = flat(m.at); return { id: m.id, y: m.at[1], ...GalaxyMotion.above(p.x, p.y) }; };
  const all = { drop: drop.map(above), pick: pick.map(above), others: others.map(above), any: any.map(above) };
  const way = Galaxy.tripOf(job, { S: { x: 0, y: 0 }, gate: STAR_R * 1.1 * PX, P: flat(planet), u: 1, dock: flat(DOCK_AT), texts: [], ...all });
  if (!way) return null;
  const visit = [...all.drop, ...all.pick], tops = visit.length ? visit : all.others.length ? all.others : all.any;
  return { ...way, t: 0, review: false, reports: 0, planet, body, tops, rise: Math.min(5, Math.hypot(...planet) * 0.07) };
};

const spotAt = (trip: Trip, t: number, planet: Vec): Vec => {
  const c = trip.at(t), k = c.hold, { a } = GalaxyMotion.above(c.x - trip.P.x, c.y - trip.P.y);
  // As high as each moon when it passes by it, and in between in the middle.
  let high = 0, sum = 0;
  for (const m of trip.tops) { const w = 1 / (0.02 + GalaxyMotion.near(a - m.a) ** 2); high += w * m.y; sum += w; }
  const x = c.x / PX + k * (planet[0] - trip.planet[0]), z = c.y / PX / GalaxyMotion.FLAT + k * (planet[2] - trip.planet[2]), lands = trip.home && t > trip.leave;
  // On its way to the dock it may find Central in the middle: it passes over it.
  const over = lands ? 7 * Math.max(0, 1 - (x * x + z * z) / STAR_ROOM ** 2) ** 2 : 0;
  return [x, k * (planet[1] + high / sum) + (1 - k) * (lands ? DOCK_AT[1] : 0) + trip.rise * 4 * k * (1 - k) + over, z];
};
/** Where a ship is t seconds after it took off, with its planet where it is now, and which way it looks. */
export const whereIs = (trip: Trip, t: number, planet: Vec): { at: Vec; to: Vec; gas: number; turn: number } => {
  const now = Math.max(0, Math.min(trip.end, t)), a = spotAt(trip, Math.max(0, now - 0.02), planet), b = spotAt(trip, Math.min(trip.end, now + 0.02), planet);
  const d = Math.hypot(b[0] - a[0], b[1] - a[1], b[2] - a[2]) || 1, { gas, turn } = trip.at(now);
  return { at: spotAt(trip, now, planet), to: [(b[0] - a[0]) / d, (b[1] - a[1]) / d, (b[2] - a[2]) / d], gas, turn };
};

/* ── Who is in the air ──────────────────────────────────────────────── */

const { clamp, smooth, LINGER } = GalaxyMotion, traffic = GalaxyMotion.traffic<Trip>();
type Going = Move<Trip> & { textAt?: number };

/** Three fly at once at most, and each one leaves its trail for a while after it lands. They take turns. */
export const HANGAR = 6;
export const MODELS = ["rocket", "steel"] as const;
export const hangar: (Trip | null)[] = Array.from({ length: HANGAR }, () => null);
let turn = 0;
/** The reports that wait for Central. coming: all of them are still on their way. model: which ship brought the last one. */
export const dock = { count: 0, coming: false, model: 0 };
/** Seconds of what has an end: ships, and changes of place. It never stops in the middle. wait: until when the planets do not
 *  move, so that a ship finds its moons where they were. */
export const clock = { now: 0, wait: 0 };

export const inAir = () => traffic.busy;
export const comeOf = (id: string) => traffic.come.get(id);
export const goOf = (id: string): Going | undefined => traffic.go.get(id);
export const leaving = () => traffic.go.keys();
export const riseOf = (id: string) => traffic.rise.get(id);
export const starLit = (id: string) => Galaxy.starLit(traffic as never, id, clock.now);
/** How much of its text is seen. */
export const textOf = (id: string) => {
  const come = comeOf(id), go = goOf(id);
  return come ? (clock.now < come.at ? 0 : GalaxyMotion.arrival(come, clock.now).text) : go ? GalaxyMotion.departure(go, clock.now, go.textAt).text : 1;
};
/** Where a ship is at a moment, around its planet as it is now. */
export const shipAt = (trip: Trip, when: number) => { const p = trip.body?.pos; return whereIs(trip, when - trip.t, p ? [p.x, p.y, p.z] : trip.planet); };
/** It appears when it leaves and goes when it gets home, unless it stays there. */
export const seenAt = (trip: Trip, t: number) => (t < 0 || t > trip.end ? 0 : smooth(clamp(t / 0.35)) * (trip.home && dock.coming ? 1 : smooth(clamp((trip.end - t) / 0.4))));

const berth = (trip: Trip) => {
  const free = (i: number) => { const t = hangar[i]; return !t || clock.now > t.t + t.end + LINGER; };
  const own = hangar.findIndex((_, i) => i % MODELS.length === turn % MODELS.length && free(i)), at = own < 0 ? hangar.findIndex((_, i) => free(i)) : own;
  turn++;
  if (at < 0) return;
  hangar[at] = trip;
  if (trip.home) dock.model = at % MODELS.length;
};

export interface Change {
  /** The moons that were drawn and the ones that are, and whether each one needs the user. */
  was: Map<string, { attn: boolean }>;
  is: Map<string, { attn: boolean }>;
  errands: Errand[];
  /** Stars that were not there. */
  stars: Set<string>;
  settled: boolean;
  /** Reports to review. */
  reports: number;
  spots: (job: Errand) => Spots | null;
}
export const change = ({ reports, spots, ...what }: Change) => {
  const { now } = clock;
  lit = dock.count > 0 && !dock.coming; // already there, so it does not wait for a ship
  dock.count = reports;
  clock.wait = traffic.change(now, { ...what, fly: (job) => { const s = spots(job), trip = s && chart(job, s); if (trip) berth(trip); return trip; } });
  // Whoever waits for its ship is read until just before, unless the others are already taking its room.
  traffic.go.forEach((e: Going) => { e.textAt = Math.min(e.textAt ?? Infinity, clock.wait > now ? e.at - 0.3 : now); });
  expect();
};
let lit = false;
const expect = () => { dock.coming = Galaxy.reportsComing(lit ? [] : traffic.air, dock.count, clock.now).coming; };

export const tick = (dt: number) => {
  clock.now += dt;
  if (!traffic.busy) return;
  traffic.tidy(clock.now);
  hangar.forEach((t, i) => { if (t && !traffic.air.includes(t)) hangar[i] = null; });
  expect();
};
/** Everything where the state says, at once. */
export const land = (reports: number) => { traffic.clear(); hangar.fill(null); clock.wait = 0; dock.count = reports; dock.coming = false; };
