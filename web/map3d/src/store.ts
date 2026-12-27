import { useSyncExternalStore } from "react";
import { HOME, projectAt, samePlace, settle, step, travelTo, up, visit, workerAt, type Place } from "./journey";
import { live } from "./live";
import { plan as makePlan, type MoonSpot, type Plan } from "./place";
import { finish, forget, ghosts, sync } from "./scene/world";
import { needsYou, type Errand, type Project, type Scene, type Worker, type WorkerState } from "./types";

export type { Place };

/** What the page does for the sky: header, detail and notices are only there. */
export interface Host {
  /** The camera goes to another place. The detail is open for this worker, or closed. */
  moved: (worker: string | null, project: string | null) => void;
  /** The same as a total of the header: goes to the next worker in that state. */
  jump: (state: WorkerState) => void;
  /** The sky cannot go on. */
  failed: (why: "lost" | "broken") => void;
}

interface State {
  scene: Scene;
  plan: Plan;
  workers: Map<string, Worker>;
  projects: Map<string, Project>;
  /** Moons that are gone and can still be seen, as they were: their ship is on its way. */
  gone: Map<string, { worker: Worker; spot: MoonSpot }>;
  /** Somebody needs the user, and in which projects. */
  alert: boolean;
  hot: Set<string>;
  place: Place;
  /** The camera has (almost) got to its place. */
  arrived: boolean;
  /** The first frame of the 3D scene was drawn. */
  ready: boolean;
  /** Somebody can see it: not covered by the designs or the list, and not in a hidden window. */
  running: boolean;
}

let state: State;
let host: Host;
const listeners = new Set<() => void>();

export const get = () => state;
export const set = (patch: Partial<State>) => {
  state = { ...state, ...patch };
  listeners.forEach((l) => l());
};
export const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => { listeners.delete(l); };
};
export const useStore = <T>(pick: (s: State) => T) => useSyncExternalStore(subscribe, () => pick(state));
export const page = () => host;

const read = (scene: Scene) => {
  const urgent = scene.workers.filter(needsYou);
  return {
    scene, workers: new Map(scene.workers.map((w) => [w._rawId, w])), projects: new Map(scene.projects.map((p) => [p._rawId, p])),
    alert: urgent.length > 0, hot: new Set(urgent.map((w) => w._rawProject).filter(Boolean)),
  };
};

/** Opens the sky. It comes back with everybody where it left them. */
export const start = (scene: Scene, to: Host, at: { worker: string | null; project: string }) => {
  host = to;
  const plan = makePlan(scene, { tall: state?.plan.tall }, state?.plan);
  live.hover = null; live.livelyUntil = 0;
  state = { ...read(scene), plan, place: at.worker ? visit(at.worker, scene, plan) : travelTo(at.project, plan), gone: new Map(), arrived: true, ready: false, running: true };
  sync(state, null);
};

const stillSeen = () => new Map(ghosts().flatMap((id) => {
  const worker = state.workers.get(id), spot = state.plan.moons.find((m) => m.id === id), was = state.gone.get(id) ?? (worker && spot && { worker, spot });
  return was ? [[id, was] as const] : [];
}));

/** errands: what happened since the state before. While nobody sees the sky, everything just is where it is. */
export const update = (scene: Scene, errands: Errand[] = []) => {
  const next = { ...state, ...read(scene), plan: makePlan(scene, { tall: state.plan.tall, keep: workerAt(state.place) }, state.plan) };
  sync(next, state.running ? errands : null);
  next.gone = stillSeen();
  const place = settle(state.place, scene, next.plan), stays = place === state.place;
  set({ ...next, place, arrived: stays && state.arrived });
  if (!stays) host.moved(workerAt(place), projectAt(place));
};

/** The window decides the shape of the sky. */
export const reshape = (tall: boolean) => {
  if (tall === state.plan.tall) return;
  const plan = makePlan(state.scene, { tall, keep: workerAt(state.place) }, state.plan);
  sync({ ...state, plan }, null);
  set({ plan, gone: new Map() });
};

/** Nobody sees it, or somebody does again. What was in the air is over: later there are no ships that come late. */
export const run = (running: boolean) => {
  if (running === state.running) return;
  if (!running) finish();
  set({ running, gone: stillSeen() });
};
/** The moons whose ship took them leave the scene. */
export const letGo = () => { if (state.gone.size && ghosts().length !== state.gone.size) set({ gone: stillSeen() }); };

export const go = (place: Place) => {
  if (samePlace(place, state.place)) return;
  set({ place, arrived: false });
  host.moved(workerAt(place), projectAt(place));
};
export const goWorker = (id: string) => { if (state.workers.has(id)) go(visit(id, state.scene, state.plan)); };
export const goProject = (id: string) => go(travelTo(id, state.plan));
export const goHome = () => go(HOME);
export const back = () => go(up(state.place));
export const travel = (n: 1 | -1) => go(step(state.place, n, state.plan));
/** The detail was closed: from a moon to its planet. */
export const leaveWorker = () => { if (workerAt(state.place) !== null) back(); };
export { forget };
