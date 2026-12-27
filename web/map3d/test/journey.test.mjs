// Where the camera goes, what a detail is open for, and how texts read: without a browser.
import test from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const Galaxy = require("../../map/shared/galaxy.js");
globalThis.GalaxyLayout = require("../../map/shared/layout.js");
const { plan } = await import("../src/place.ts");
const { HOME, projectAt, settle, step, travelTo, up, visit, workerAt } = await import("../src/journey.ts");
const { cellsOf, plain } = await import("../src/text.ts");

const NAMES = ["Saturno", "Júpiter", "Neptuno", "Urano", "Marte", "Tierra", "Venus", "Mercurio"];
const make = (projects, workers, was) => {
  const scene = { ...Galaxy.skyScene(Galaxy.adaptLiveState({ projects: projects.map((id, i) => ({ id, planet: NAMES[i] })), workers: workers.map((w) => ({ role: "worker", state: "working", ...w })) })), stars: [] };
  return [scene, plan(scene, {}, was)];
};
const six = Array.from({ length: 7 }, (_, i) => ({ slug: `w${i}`, project: "atlas-api" }));

test("a worker is visited at its moon, or at its planet when it has none, and its detail is open", () => {
  const [scene, p] = make(["atlas-api"], [...six, { slug: "loose", project: "" }]);
  assert.deepEqual(visit("w1", scene, p), { kind: "moon", id: "w1", project: "atlas-api" });
  const hidden = visit("w6", scene, p);
  assert.deepEqual(hidden, { kind: "planet", id: "atlas-api", worker: "w6" });
  assert.deepEqual([workerAt(hidden), projectAt(hidden)], ["w6", "atlas-api"]);
  assert.deepEqual(visit("loose", scene, p), { kind: "overview", worker: "loose" });
  assert.equal(workerAt(visit("w1", scene, p)), "w1");
});

test("back goes from a moon to its planet, from there to the whole map, and there it ends", () => {
  const moon = { kind: "moon", id: "w1", project: "atlas-api" }, planet = up(moon);
  assert.deepEqual(planet, { kind: "planet", id: "atlas-api" });
  assert.deepEqual(up({ kind: "planet", id: "atlas-api", worker: "w6" }), planet, "first the detail closes");
  assert.deepEqual(up(planet), HOME);
  assert.deepEqual(up({ kind: "belt", id: "moss" }), HOME);
  assert.deepEqual(up({ kind: "central" }), HOME);
  assert.equal(up(HOME), HOME);
});

test("the arrows go around all the planets, in both directions, and from anywhere", () => {
  const [, p] = make(["atlas-api", "lumen-ui", "moss"], [{ slug: "w1", project: "lumen-ui" }]);
  let at = HOME;
  const seen = [1, 1, 1, 1].map((n) => (at = step(at, n, p)).id);
  assert.deepEqual(seen, ["atlas-api", "lumen-ui", "moss", "atlas-api"]);
  assert.equal(step(HOME, -1, p).id, "moss");
  assert.equal(step({ kind: "moon", id: "w1", project: "lumen-ui" }, 1, p).id, "moss");
  assert.equal(step(HOME, 1, make([], [])[1]), HOME);
});

test("a project of the header leads to its planet, to the belt when it is there, and Todos to the whole map", () => {
  const [, p] = make([...NAMES, "moss"], []);
  assert.deepEqual(travelTo("Urano", p), { kind: "planet", id: "Urano" });
  assert.deepEqual(travelTo("moss", p), { kind: "belt", id: "moss" });
  assert.equal(projectAt(travelTo("moss", p)), "moss");
  assert.deepEqual(travelTo("", p), HOME);
});

test("the worker being looked at is closed: back to its planet, or to the whole map when the project is gone too", () => {
  const at = { kind: "moon", id: "w1", project: "atlas-api" };
  const [scene, p] = make(["atlas-api"], [{ slug: "w1", project: "atlas-api" }]);
  assert.equal(settle(at, scene, p), at, "nothing changed: the same place, and the camera stays");
  assert.deepEqual(settle(at, ...make(["atlas-api"], [], p)), { kind: "planet", id: "atlas-api" });
  assert.deepEqual(settle(at, ...make(["lumen-ui"], [], p)), HOME);
  assert.deepEqual(settle({ kind: "planet", id: "atlas-api", worker: "w6" }, scene, p), { kind: "planet", id: "atlas-api" }, "a worker without a moon");
  assert.deepEqual(settle({ kind: "planet", id: "atlas-api" }, ...make(["lumen-ui"], [], p)), HOME);
  assert.deepEqual(settle({ kind: "overview", worker: "w6" }, scene, p), HOME);
});

test("a text of the scene reads as it was written, and is never turned back twice", () => {
  for (const text of ["<b>hola</b>", "a & b", `"it's" <img src=x onerror=alert(1)>`, "&lt;b&gt; &amp;amp;", "ñandú 'ok'"]) assert.equal(plain(Galaxy.escapeHtml(text)), text);
});

test("a probe lights one cell for each step, six at most, and all of them when it reports no steps", () => {
  assert.deepEqual(cellsOf(true, [2, 4]), [2, 4]);
  assert.deepEqual(cellsOf(true, null), [6, 6]);
  assert.deepEqual(cellsOf(false, [2, 4]), [0, 6]);
  assert.deepEqual([[0, 20], [1, 20], [19, 20], [20, 20]].map((s) => cellsOf(true, s)), [[0, 6], [1, 6], [5, 6], [6, 6]], "never full before the end, never empty once it began");
});
