import type { Plan } from "./place.ts";
import type { Scene } from "./types.ts";

/* Where the camera is, or is going to. The detail of a worker is open while the place has one: its moon, or any other place
 * when the worker has no moon of its own. Pure functions. */
export type Place =
  | { kind: "overview"; worker?: string }
  | { kind: "central" }
  | { kind: "belt"; id: string }
  | { kind: "planet"; id: string; worker?: string }
  | { kind: "moon"; id: string; project: string };

export const HOME: Place = { kind: "overview" };

export const workerAt = (p: Place) => (p.kind === "moon" ? p.id : "worker" in p ? p.worker ?? null : null);
export const projectAt = (p: Place) => (p.kind === "moon" ? p.project : p.kind === "planet" || p.kind === "belt" ? p.id : null);
export const samePlace = (a: Place, b: Place) => a.kind === b.kind && projectAt(a) === projectAt(b) && workerAt(a) === workerAt(b);

const hasPlanet = (id: string, plan: Plan) => plan.planets.some((p) => p.id === id);

export const visit = (id: string, scene: Scene, plan: Plan): Place => {
  const moon = plan.moons.find((m) => m.id === id), project = scene.workers.find((w) => w._rawId === id)?._rawProject ?? "";
  if (moon) return { kind: "moon", id, project: moon.project };
  return hasPlanet(project, plan) ? { kind: "planet", id: project, worker: id } : { kind: "overview", worker: id };
};

export const travelTo = (project: string, plan: Plan): Place =>
  hasPlanet(project, plan) ? { kind: "planet", id: project } : plan.belt?.ids.includes(project) ? { kind: "belt", id: project } : HOME;

/** One level up: from a moon to its planet, and from there to the whole map. */
export const up = (p: Place): Place => {
  if (p.kind === "moon") return { kind: "planet", id: p.project };
  if (p.kind === "planet" && p.worker) return { kind: "planet", id: p.id };
  return p.kind === "overview" && !p.worker ? p : HOME;
};

export const neighbour = (p: Place, n: 1 | -1, plan: Plan) => {
  const all = plan.planets, at = all.findIndex((x) => x.id === projectAt(p));
  return all[at < 0 ? (n > 0 ? 0 : all.length - 1) : (at + n + all.length) % all.length];
};
export const step = (p: Place, n: 1 | -1, plan: Plan): Place => (plan.planets.length ? { kind: "planet", id: neighbour(p, n, plan).id } : p);

/** The same place in a new state, or the closest one that is left. */
export const settle = (p: Place, scene: Scene, plan: Plan): Place => {
  const next = nearest(p, scene, plan);
  return samePlace(p, next) ? p : next;
};
const nearest = (p: Place, scene: Scene, plan: Plan): Place => {
  if (p.kind === "belt") return travelTo(p.id, plan);
  if (p.kind === "central") return p;
  const worker = workerAt(p), alive = worker !== null && scene.workers.some((w) => w._rawId === worker);
  if (p.kind === "moon" && alive) return visit(p.id, scene, plan);
  const project = projectAt(p), there = project !== null && hasPlanet(project, plan);
  return { ...(there ? { kind: "planet", id: project } : { kind: "overview" }), ...(alive ? { worker } : {}) } as Place;
};
