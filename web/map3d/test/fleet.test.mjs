// The ways of the ships in the 3D sky, without a browser: from the rules of the flat map (motion.js) to places in space.
import test from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
globalThis.GalaxyMotion = require("../../map/shared/motion.js");
globalThis.Galaxy = require("../../map/shared/galaxy.js");
const { DOCK_AT, STAR_R, STAR_ROOM } = await import("../src/place.ts");
const { chart, whereIs } = await import("../src/fleet.ts");

const job = (more) => ({ project: "p", drop: [], pick: [], order: [], report: [], review: false, ...more });
const apart = (a, b) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
// A moon around its planet: its angle, how far it is, and how high over it.
const moon = (id, deg, r, y = 0) => ({ id, at: [Math.cos((deg * Math.PI) / 180) * r, y, Math.sin((deg * Math.PI) / 180) * r] });
// Planets near and far, on every side, a bit higher or lower than the star.
const PLANETS = [0, 60, 120, 180, 240, 300].flatMap((deg) => [[45, -1], [88, 3]].map(([far, y]) => [Math.cos((deg * Math.PI) / 180) * far, y, Math.sin((deg * Math.PI) / 180) * far * 0.78]));
const all = (run) => PLANETS.forEach((planet) => run(planet, `planet at ${planet.map((n) => n.toFixed(0))}`));

test("a ship leaves Central, passes by every moon on the far side of its planet, and goes back", () => all((planet, name) => {
  const far = (Math.atan2(planet[2], planet[0]) * 180) / Math.PI, two = [moon("a", far + 45, 7, 2.5), moon("b", far - 40, 7, -2.5)], trip = chart(job({ drop: ["a", "b"] }), { planet, drop: two });
  assert.ok(Math.hypot(...whereIs(trip, 0, planet).at) < STAR_ROOM && Math.hypot(...whereIs(trip, trip.end, planet).at) < STAR_ROOM, `from the flames of the star and back: ${name}`);
  for (const m of two) {
    const at = whereIs(trip, trip.drop.get(m.id), planet).at, there = m.at.map((n, i) => n + planet[i]);
    assert.ok(apart(at, there) < 1.5, `${apart(at, there).toFixed(1)} away from moon ${m.id}: ${name}`);
  }
}));

test("a report leaves from the moon that finished and lands at the dock", () => all((planet, name) => {
  const m = moon("a", 75, 9, 1), trip = chart(job({ report: ["a"], review: true }), { planet, others: [m] });
  assert.ok(apart(whereIs(trip, 0, planet).at, m.at.map((n, i) => n + planet[i])) < 1, `from its moon: ${name}`);
  assert.ok(apart(whereIs(trip, trip.end, planet).at, DOCK_AT) < 0.5, `to the dock: ${name}`);
}));

test("a ship never jumps, never goes through Central or the planet, and looks where it goes", () => all((planet, name) => {
  const dt = 1 / 60, deg = (Math.atan2(planet[2], planet[0]) * 180) / Math.PI;
  const trips = [
    ["a change", chart(job({ drop: ["a"], pick: ["b"] }), { planet, drop: [moon("a", 130, 6)], pick: [moon("b", 10, 12, 2)] })],
    ...[0, 90, 180, 270].map((turn) => [`a report, ${turn}`, chart(job({ report: ["a"], review: true }), { planet, others: [moon("a", deg + turn, 7, 1)] })]),
  ];
  for (const [what, trip] of trips) for (let t = dt; t < trip.end; t += dt) {
    const a = whereIs(trip, t - dt, planet), b = whereIs(trip, t, planet), step = apart(a.at, b.at), when = `${what}, at ${t.toFixed(1)} s of ${trip.end.toFixed(1)}: ${name}`;
    assert.ok(step < 3.5, `jumps ${step.toFixed(1)}: ${when}`);
    assert.ok(Math.hypot(...b.at) > STAR_R + (trip.home ? 1 : 0), `${Math.hypot(...b.at).toFixed(1)} from the middle of Central: ${when}`); assert.ok(apart(b.at, planet) > 3.5, `inside the planet: ${when}`);
    const along = b.at.map((n, i) => (n - a.at[i]) / step), same = along.reduce((n, x, i) => n + x * b.to[i], 0);
    assert.ok(step < 0.02 || same > 0.9, `looks away from where it goes (${same.toFixed(2)}): ${when}`);
  }
}));

test("when the planet moves meanwhile, the ship goes where the planet is, and still comes back", () => {
  const planet = [45, 0, 10], trip = chart(job({ order: ["a"] }), { planet, others: [moon("a", 90, 8)] }), later = [38, 1, 22], half = (trip.enter + trip.leave) / 2;
  const by = whereIs(trip, half, later).at.map((n, i) => n - whereIs(trip, half, planet).at[i]);
  assert.ok(apart(by, [-7, 1, 12]) < 1e-6, `it moves with it: ${by}`);
  assert.ok(apart(whereIs(trip, trip.end, later).at, whereIs(trip, trip.end, planet).at) < 0.1, "home does not move");
});

test("without anybody to visit there is no trip", () => assert.equal(chart(job({ order: ["x"] }), { planet: [45, 0, 0] }), null));
