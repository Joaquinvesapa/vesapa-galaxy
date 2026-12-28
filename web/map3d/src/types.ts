/* What the page hands to the 3D sky: the scene of adaptLiveState in galaxy.js, with a few things worked out for it
 * (see skyScene there). Every text comes escaped for HTML; _raw ones do not. */

export type PlanetName = "Saturno" | "Júpiter" | "Neptuno" | "Urano" | "Marte" | "Tierra" | "Venus" | "Mercurio";
export type WorkerState = "working" | "needs" | "error" | "review" | "stopped";
export type Band = 0 | 1 | 2 | 3;

export interface Worker {
  _rawId: string;
  _rawProject: string;
  _rawParent: string;
  _rawReviews: string;
  alias: string;
  kind: "lider" | "worker" | "verificador";
  state: WorkerState;
  ask?: string;
  reason?: string;
  steps: [number, number] | null;
  createdAtMs: number | null;
}
export interface Design { _rawId: string; wait: boolean }
export interface Project {
  _rawId: string;
  /** Empty when the eight planets were already taken. */
  planet: PlanetName | "";
  band: Band;
  /** The workers that get a moon, chosen by galaxy.js; the others are behind "+3 más". */
  moons: string[];
  designs?: Design[];
  lastActivityMs?: number | null;
  ago?: string;
}
export interface Central { open?: boolean; state: string; order: string; orderAtMs?: number | null; ago?: string }
export interface Scene {
  central: Central;
  projects: Project[];
  workers: Worker[];
  /** Tasks closed today, oldest first. */
  stars: { id: string }[];
}

export const needsYou = (w: Worker) => w.state === "needs" || w.state === "error";

/* ── The rules of the ships, which are those of the flat map (motion.js) ── */

/** What a ship has to do at a project, with the ids of its workers. See errandsBetween. */
export interface Errand { project: string; drop: string[]; pick: string[]; order: string[]; report: string[]; review: boolean }
interface Turn { id: string; a: number; r: number }
export interface Way {
  /** hold: how much this point belongs to the planet. gas: how hard the engine pushes. turn: to which side, from -1 to 1. */
  at: (t: number) => { x: number; y: number; hold: number; gas: number; turn: number };
  end: number;
  enter: number;
  leave: number;
  P: { x: number; y: number };
  /** When it meets each moon. */
  drop: Map<string, number>;
  pick: Map<string, number>;
  /** It only brings a report, so it starts at the planet. */
  only: boolean;
  home: { x: number; y: number } | null;
}
/** A moon or a star on its way: from when, and with which ship when there is one. star: it becomes one on its own. */
export interface Move<T> { at: number; trip: T | null; star?: boolean }
export interface Traffic<T> {
  /** Moons that are drawn but not seen yet, moons that are gone but still seen, and stars that wait to be lit. */
  come: Map<string, Move<T>>;
  go: Map<string, Move<T>>;
  rise: Map<string, Move<T>>;
  readonly air: T[];
  readonly busy: boolean;
  tidy: (now: number) => void;
  clear: () => void;
  /** Returns until when the planets wait where they are. */
  change: (now: number, what: { was: Map<string, { attn: boolean }>; is: Map<string, { attn: boolean }>; errands: Errand[]; stars: Set<string>; settled: boolean; fly: (job: Errand) => T | null }) => number;
}
interface MotionApi {
  FLAT: number;
  LINGER: number;
  clamp: (x: number) => number;
  mix: (a: number, b: number, k: number) => number;
  smooth: (x: number) => number;
  near: (angle: number) => number;
  above: (x: number, y: number) => { a: number; r: number };
  traffic: <T>() => Traffic<T>;
  arrival: (e: Move<unknown>, now: number) => { body: number; ring: number; text: number; out: number; slip: number };
  departure: (e: Move<unknown>, now: number, textAt?: number) => { body: number; ring: number; text: number; out: number; lift: number; size: number };
}
declare global { const GalaxyMotion: MotionApi }

/** What the sky takes from galaxy.js, so that both maps say the same. */
interface GalaxyApi {
  mark: (state: string) => string;
  stateText: (w: Worker) => string;
  summary: (ws: Worker[]) => string;
  formatDuration: (sinceMs: number) => string;
  formatAgo: (sinceMs: number) => string;
  beltLabel: (n: number) => string;
  dockLabel: (n: number) => string;
  tripOf: (job: Errand, sky: { S: { x: number; y: number }; gate: number; P: { x: number; y: number }; u: number; dock: { x: number; y: number }; texts: []; drop: Turn[]; pick: Turn[]; others: Turn[]; any: Turn[] }) => Way | null;
  reportsComing: (air: { t: number; end: number; review: boolean; reports: number }[], count: number, now: number) => { coming: boolean };
  starLit: (traffic: Traffic<never>, id: string, now: number) => number;
}
declare global { const Galaxy: GalaxyApi }
