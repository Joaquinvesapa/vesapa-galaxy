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

/** What the sky takes from galaxy.js, so that both maps say the same. */
interface GalaxyApi {
  mark: (state: string) => string;
  stateText: (w: Worker) => string;
  summary: (ws: Worker[]) => string;
  formatDuration: (sinceMs: number) => string;
  formatAgo: (sinceMs: number) => string;
  beltLabel: (n: number) => string;
  dockLabel: (n: number) => string;
}
declare global { const Galaxy: GalaxyApi }
