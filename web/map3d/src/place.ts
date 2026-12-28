import { type Band, type PlanetName, type Project, type Scene, type Worker } from "./types.ts";

/* Where everything goes, worked out from the scene. Pure functions: no three.js and no page here, so Node tests them.
 * Nobody touches anybody, at any moment of the dance: each moon has a ring of its own around its host, wide enough for its own
 * moons, and each planet has room for all of them. A plan starts from the one before, so whoever was there stays. */

declare const GalaxyLayout: { seats: (ids: string[], prev?: Map<string, number>) => Map<string, number> };

export type Vec = [number, number, number];
export interface PlanetSpot {
  id: string;
  name: PlanetName | "";
  band: Band;
  /** On its orbit, in degrees. 90 is the front. */
  angle: number;
  r: number;
  /** How far its whole system reaches: rings, moons, and moons of its moons. */
  reach: number;
  at: Vec;
}
export interface MoonSpot {
  id: string;
  project: string;
  /** The worker it turns around, or null when that is the planet. */
  host: string | null;
  /** Which ring of its host it has. */
  seat: number;
  depth: number;
  R: number;
  r: number;
  reach: number;
}
type Angles = Map<string, { band: Band; angle: number }>;
export interface Plan {
  tall: boolean;
  /** Hosts always come before their moons. */
  planets: PlanetSpot[];
  moons: MoonSpot[];
  /** The quiet projects without a planet, all together. */
  belt: { ids: string[]; count: number; angle: number; at: Vec; reach: number } | null;
  /** Workers without a moon of their own, by project. */
  more: Map<string, number>;
  /** Tasks closed today. Where each one goes depends on the window: see scatter. */
  stars: string[];
  angles: { wide: Angles; tall: Angles };
  rings: Map<string, Map<string, number>>;
}

/* ── The shape of the sky ───────────────────────────────────────────── */

interface Shape {
  orbits: [number, number][];
  /** The angle that each planet likes. The first three have workers most of the time, so they get the best places. */
  likes: Record<PlanetName, number>;
  belt: number;
  planets: number;
  /** What is always inside the view of the whole map: half its width beside the star, how much of it each step to the front
   *  takes, and how far to the front it goes. */
  view: [number, number, number];
}
// Like the flat map, the sky has another shape in a tall window: the orbits get narrow and long.
const WIDE: Shape = {
  orbits: [[45, 35], [60, 46], [75, 57], [88, 68]],
  likes: { Saturno: 176, "Júpiter": -38, Neptuno: 33, Urano: -106, Tierra: 4, Marte: 101, Venus: -147, Mercurio: -30 },
  belt: -92, planets: 1.1, view: [66, 0.35, 58],
};
const TALL: Shape = {
  orbits: [[19, 35], [25, 47], [30, 58], [34, 69]],
  likes: { Saturno: 97, "Júpiter": -44, Neptuno: 172, Urano: -112, Tierra: 32, Marte: 126, Venus: -118, Mercurio: -58 },
  belt: -88, planets: 1.2, view: [30, 0.1, 56],
};
export const shapeOf = (tall: boolean) => (tall ? TALL : WIDE);
/** Each orbit leans its own way, so that they read as four rings in space and not as a target on a wall. */
export const LEAN: [number, number][] = [[0, 0], [1.6, -2], [-1.4, 2.6], [2.2, 2.4]];
const rad = (deg: number) => (deg * Math.PI) / 180;

export const onOrbit = (tall: boolean, band: Band, angle: number): Vec => {
  const [rx, rz] = shapeOf(tall).orbits[band], a = rad(angle), [lx, lz] = LEAN[band].map(rad);
  const x = Math.cos(a) * rx, z = Math.sin(a) * rz, y = x * Math.sin(lz);
  return [x * Math.cos(lz), y * Math.cos(lx) - z * Math.sin(lx), y * Math.sin(lx) + z * Math.cos(lx)];
};

/* ── Sizes ──────────────────────────────────────────────────────────── */

export const STAR_R = 4.2;
/** Central with its flames: nobody comes closer. */
export const STAR_ROOM = 9;
/** Where the ship that brought a report waits, beside the star. */
export const DOCK_AT: Vec = [9.4, 3.6, 5];
const RADIUS: Record<PlanetName | "", number> = { Saturno: 3, "Júpiter": 2.8, Neptuno: 2.35, Urano: 1.75, Tierra: 1.6, Marte: 1.4, Venus: 1.55, Mercurio: 1.25, "": 1.5 };
/** Where the rings of a planet end, in radiuses of it. */
export const RINGED: Partial<Record<PlanetName | "", number>> = { Saturno: 1.97, Urano: 1.66 };
const BELT_REACH = 8, GAP = 1;
/** Room that is kept around a planet when it gets its place, so that it can grow later: with workers, and without. */
const ROOM = { busy: 15, quiet: 8 };

const moonRadius = (w: Worker, depth: number) => (depth > 2 ? 0.5 : depth > 1 || w.kind === "verificador" ? 0.62 : w.kind === "lider" ? 1.15 : 0.92);
/** A probe is as wide as its panels. */
const bodyReach = (w: Worker, r: number) => r * (w.kind === "verificador" ? 2.1 : 1.12);
/** An empty ring keeps its width, so nobody moves when somebody in the middle leaves. */
const EMPTY = 0.92 * 1.12;

/* ── One planet with its moons ──────────────────────────────────────── */

const system = (p: Project, ids: string[], workers: Map<string, Worker>, r: number, was?: Plan) => {
  const here = new Set(ids);
  const above = (id: string) => { const w = workers.get(id)!, up = w._rawReviews || w._rawParent; return here.has(up) ? up : null; };
  const looped = (id: string) => { const seen = new Set<string>(); for (let up = above(id); up && !seen.has(up); up = above(up)) { if (up === id) return true; seen.add(up); } return false; };
  const hostOf = new Map(ids.map((id) => [id, looped(id) ? null : above(id)]));
  const moonsOf = (host: string | null) => ids.filter((id) => hostOf.get(id) === host);
  const rings = new Map<string, Map<string, number>>(), out: MoonSpot[] = [];

  // From the outside in: how much room a body needs depends on who turns around it.
  const surround = (host: string | null, clear: number, depth: number): { reach: number; moons: MoonSpot[] } => {
    const own = moonsOf(host);
    if (!own.length) return { reach: 0, moons: [] };
    const bodies = new Map(own.map((id) => {
      const w = workers.get(id)!, size = moonRadius(w, depth), kids = surround(id, size * 1.5, depth + 1);
      return [id, { size, kids, reach: Math.max(bodyReach(w, size), kids.reach) }];
    }));
    // A name for the ring list that a project and a worker with the same name do not share.
    const key = JSON.stringify([p._rawId, host]), families = [...own].sort((a, b) => Number(bodies.get(b)!.kids.moons.length > 0) - Number(bodies.get(a)!.kids.moons.length > 0));
    const seats = GalaxyLayout.seats(families, was?.rings.get(key)), at = new Map([...seats].map(([id, seat]) => [seat, id])), gap = depth > 1 ? 0.3 : 0.5;
    rings.set(key, seats);
    const moons: MoonSpot[] = [];
    let edge = clear;
    for (let seat = 0; seat <= Math.max(...seats.values()); seat++) {
      const id = at.get(seat), b = id !== undefined ? bodies.get(id)! : null, reach = b ? b.reach : EMPTY, R = edge + gap + reach;
      edge = R + reach;
      if (b) moons.push({ id: id!, project: p._rawId, host, seat, depth, R, r: b.size, reach }, ...b.kids.moons);
    }
    return { reach: edge, moons };
  };
  const ring = RINGED[p.planet], bare = r * (ring ?? 1.05), all = surround(null, ring ? bare + 0.3 : r * 1.65, 1);
  out.push(...all.moons);
  return { moons: out, reach: Math.max(bare, all.reach), rings };
};

/* ── All of them ────────────────────────────────────────────────────── */

interface Item { key: string; band: Band; like: number; busy: boolean; need: number; room: number }
const BELT = "belt", keyOf = (id: string) => `p:${id}`;
const between = (a: Vec, b: Vec) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
const apart = (a: number, b: number) => Math.abs(((((a - b) % 360) + 540) % 360) - 180);

/** In a wide sky the text of Central is in front of the star: nobody at work stands there. */
const FRONT = 26;
const inFront = (tall: boolean, band: Band, angle: number) => !tall && band === 0 && apart(angle, 90) < FRONT;
/** The way around the first orbit from its front, in steps of one degree, and how long it is up to each angle. */
const lengths = (tall: boolean) => {
  const from = 90 + (tall ? 0 : FRONT), sum = [0];
  for (let a = 1; a <= (tall ? 360 : 360 - 2 * FRONT); a++) sum.push(sum[a - 1] + between(onOrbit(tall, 0, from + a - 1), onOrbit(tall, 0, from + a)));
  return { from, sum, all: sum.at(-1)! };
};
/** Shares it out, to each one as much as it needs. */
const evenly = (items: Item[], tall: boolean) => {
  const { from: start, sum, all } = lengths(tall), needs = items.reduce((n, it) => n + it.need, 0), turn = (a: number) => (((a - start) % 360) + 360) % 360;
  let from = 0;
  return [...items].sort((a, b) => turn(a.like) - turn(b.like)).map((it) => {
    const at = from + (it.need / needs) * all / 2;
    from += (it.need / needs) * all;
    return { it, angle: start + sum.findIndex((x) => x >= at) };
  });
};

/** Gives an angle to each one that has none, and how much of what it needs each one can have. */
const arrange = (items: Item[], tall: boolean, was?: Angles) => {
  const { view } = shapeOf(tall), placed = new Map<string, { it: Item; angle: number; at: Vec }>();
  const put = (it: Item, angle: number) => placed.set(it.key, { it, angle, at: onOrbit(tall, it.band, angle) });
  items.forEach((it) => { const b = was?.get(it.key); if (b && b.band === it.band) put(it, b.angle); });

  const cost = (it: Item, angle: number) => {
    const at = onOrbit(tall, it.band, angle);
    let free = Math.min(1, (between(at, [0, 0, 0]) - STAR_ROOM) / it.room);
    placed.forEach((o) => { free = Math.min(free, (between(at, o.at) - GAP) / (it.room + o.it.room)); });
    // Too far out is not in the view of the whole map.
    const hidden = inFront(tall, it.band, angle) || Math.abs(at[0]) + at[2] * view[1] > view[0] || at[2] > view[2];
    return apart(angle, it.like) / 10 + (1 - free) * 60 + (hidden ? 20 : 0);
  };
  const search = (it: Item) => {
    let best = { angle: it.like, cost: Infinity };
    for (let d = 0; d < 360; d += 3) { const angle = it.like + (d % 2 ? -1 : 1) * Math.ceil(d / 2), c = cost(it, angle); if (c < best.cost) best = { angle, cost: c }; }
    put(it, best.angle);
  };
  // A crowd that arrives together goes around its orbit in even steps, in the order of the angles they like.
  const crowd = items.filter((it) => it.busy && !placed.has(it.key));
  if (crowd.reduce((sum, it) => sum + 2 * it.room + GAP, 0) > lengths(tall).all * 0.8 && crowd.length === items.filter((it) => it.busy).length) evenly(crowd, tall).forEach(({ it, angle }) => put(it, angle));
  [...items].filter((it) => !placed.has(it.key)).sort((a, b) => Number(b.busy) - Number(a.busy) || b.need - a.need).forEach(search);

  // Two that are too close share the distance: the smaller one takes what it needs, up to a half.
  const share = new Map(items.map((it) => [it.key, Math.min(it.need, between(placed.get(it.key)!.at, [0, 0, 0]) - STAR_ROOM)]));
  const all = [...placed.values()];
  all.forEach((a, i) => all.slice(i + 1).forEach((b) => {
    const room = between(a.at, b.at) - GAP;
    if (a.it.need + b.it.need <= room) return;
    const mine = a.it.need <= room / 2 ? a.it.need : b.it.need <= room / 2 ? room - b.it.need : room / 2;
    share.set(a.it.key, Math.min(share.get(a.it.key)!, mine)); share.set(b.it.key, Math.min(share.get(b.it.key)!, room - mine));
  }));
  return { placed, share };
};

/* ── Tasks closed today ─────────────────────────────────────────────── */

/** A part of the window, in pixels. round: only the ellipse inside of it. cost: how bad it is for a star to be there. */
export interface Area { x: number; y: number; r: number; b: number; round?: boolean; cost: number }
/** From this cost on, a star would not be seen there. */
export const FULL = 100;
/** Pixels around a star that arrives, so that a text may grow a bit later without moving it. */
const ELBOW = 12;
const halton = (i: number, base: number) => { let v = 0; for (let k = 1 / base; i; k /= base) { v += k * (i % base); i = Math.floor(i / base); } return v; };
const touches = (a: Area, x: number, y: number, m: number) =>
  a.round
    ? ((x - (a.x + a.r) / 2) / ((a.r - a.x) / 2 + m)) ** 2 + ((y - (a.y + a.b) / 2) / ((a.b - a.y) / 2 + m)) ** 2 < 1
    : x > a.x - m && x < a.r + m && y > a.y - m && y < a.b + m;

/** Where each star of today is seen in the view of the whole map, as a part of the window. As in the flat map they go to free sky: one
 *  that has a home stays there while it is free, and the others take the first good place, always the same ones. size: how far a star
 *  reaches from its middle, in pixels. */
export const scatter = (ids: string[], { w, h }: { w: number; h: number }, size: number, areas: Area[], homes: Map<string, [number, number]>) => {
  const out = new Map<string, [number, number]>(), full = areas.filter((a) => a.cost >= FULL), wide = Math.sqrt((w * h) / Math.max(9, ids.length)) * 0.55;
  ids.forEach((id) => {
    const home = homes.get(id), [x, y] = home ? [home[0] * w, home[1] * h] : [-1, -1];
    if (home && x >= size && x <= w - size && y >= size && y <= h - size && !full.some((a) => touches(a, x, y, size))) out.set(id, home);
  });
  ids.filter((id) => !out.has(id)).forEach((id) => {
    const edge = size + ELBOW;
    let best: [number, number] = [0.5, 0.5], least = Infinity;
    for (let k = 7; k < 900 && least > 0; k++) {
      const x = edge + halton(k, 2) * (w - 2 * edge), y = edge + halton(k, 3) * (h - 2 * edge);
      let near = Infinity, cost = 0;
      out.forEach(([u, v]) => { near = Math.min(near, Math.hypot(u * w - x, v * h - y)); });
      if (near < wide) cost = near < 2 * edge ? FULL : 1 - near / wide;
      for (const a of areas) { if (cost >= least) break; if (touches(a, x, y, size + ELBOW)) cost += a.cost * (touches(a, x, y, size) ? 1 : 0.1); }
      if (cost < least) { least = cost; best = [x / w, y / h]; }
    }
    out.set(id, best);
  });
  return out;
};

/** keep: the worker that is being looked at. It never loses its moon to a more urgent one. */
export const plan = (scene: Scene, { tall = false, keep = null }: { tall?: boolean; keep?: string | null } = {}, was?: Plan): Plan => {
  const workers = new Map(scene.workers.map((w) => [w._rawId, w])), shape = shapeOf(tall), side = tall ? "tall" : "wide";
  const count = new Map<string, number>();
  scene.workers.forEach((w) => count.set(w._rawProject, (count.get(w._rawProject) ?? 0) + 1));
  const rocks = scene.projects.filter((p) => !p.planet && !p.designs?.length && !count.get(p._rawId));
  const own = scene.projects.filter((p) => !rocks.includes(p));

  const watched = keep !== null && was?.moons.some((m) => m.id === keep) ? workers.get(keep) : undefined;
  const systems = own.map((p) => {
    const ids = [...new Set(p.moons)];
    if (watched && watched._rawProject === p._rawId && !ids.includes(watched._rawId)) ids[ids.length - 1] = watched._rawId;
    const r = RADIUS[p.planet] * shape.planets;
    return { p, r, shown: ids.length, ...system(p, ids, workers, r, was) };
  });

  // Projects without a planet of their own like places that nobody else likes.
  let loose = 0;
  const items: Item[] = systems.map(({ p, reach }) => {
    const busy = p.band === 0, before = was?.angles[side].get(keyOf(p._rawId)), like = p.planet ? shape.likes[p.planet] : 68 + 137.508 * loose++;
    return { key: keyOf(p._rawId), band: p.band, like: before ? before.angle : like, busy, need: reach, room: Math.max(reach, busy ? ROOM.busy : ROOM.quiet) };
  });
  if (rocks.length) items.push({ key: BELT, band: 3, like: shape.belt, busy: false, need: BELT_REACH, room: BELT_REACH });
  const { placed, share } = arrange(items, tall, was?.angles[side]);

  const planets: PlanetSpot[] = [], moons: MoonSpot[] = [], rings: Plan["rings"] = new Map();
  systems.forEach((s) => {
    const key = keyOf(s.p._rawId), { angle, at } = placed.get(key)!, reach = share.get(key)!, k = reach / s.reach;
    planets.push({ id: s.p._rawId, name: s.p.planet, band: s.p.band, angle, r: s.r * k, reach, at });
    s.moons.forEach((m) => moons.push({ ...m, R: m.R * k, r: m.r * k, reach: m.reach * k }));
    s.rings.forEach((seats, name) => rings.set(name, seats));
  });
  const spot = placed.get(BELT);
  return {
    tall, planets, moons, rings,
    belt: spot ? { ids: rocks.map((p) => p._rawId), count: rocks.length, angle: spot.angle, at: spot.at, reach: share.get(BELT)! } : null,
    more: new Map(systems.map((s): [string, number] => [s.p._rawId, (count.get(s.p._rawId) ?? 0) - s.shown]).filter(([, n]) => n > 0)),
    stars: scene.stars.map((s) => s.id),
    angles: { wide: was?.angles.wide ?? new Map(), tall: was?.angles.tall ?? new Map(), [side]: new Map([...placed].map(([key, { it, angle }]) => [key, { band: it.band, angle }])) },
  };
};
