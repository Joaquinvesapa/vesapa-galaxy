// Where everything goes in the 3D sky, without a browser and without packages: node --test web/map3d/test/*.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const Galaxy = require("../../map/shared/galaxy.js");
globalThis.GalaxyLayout = require("../../map/shared/layout.js");
const { FULL, plan, scatter, STAR_ROOM } = await import("../src/place.ts");

const NAMES = ["Saturno", "Júpiter", "Neptuno", "Urano", "Marte", "Tierra", "Venus", "Mercurio"];
const ago = (hours) => new Date(Date.now() - hours * 3600000).toISOString();
// The same way as in the page: from what the server sends to what the sky gets.
const sky = (projects, workers = [], more = {}) => ({
  ...Galaxy.skyScene(Galaxy.adaptLiveState({
    projects: projects.map((p, i) => ({ id: `p${i}`, planet: NAMES[i], last_activity: ago([2, 50, 400, 5][i % 4]), ...p })),
    workers: workers.map((w, i) => ({ slug: `w${i}`, project: "p0", role: "worker", state: "working", ...w })), ...more,
  })), stars: more.stars || [],
});
const many = (n, make = () => ({})) => Array.from({ length: n }, (_, i) => make(i));
const moon = (p, id) => p.moons.find((m) => m.id === id), planet = (p, id) => p.planets.find((x) => x.id === id);

test("twelve projects, four of them quiet and without a planet: eight planets and a belt with four", () => {
  const p = plan(sky(many(12)));
  assert.deepEqual(p.planets.map((x) => x.name), NAMES);
  assert.equal(p.belt.count, 4);
});

test("a project with workers or with a design never goes to the belt, also without a planet", () => {
  const p = plan(sky(many(12), [{ project: "p9" }], { designs: [{ id: "d", project: "p10" }] }));
  assert.equal(p.belt.count, 2);
  assert.deepEqual([planet(p, "p9")?.name, planet(p, "p10")?.name], ["", ""]);
  assert.equal(planet(p, "p9").band, 0);
});

test("eight workers in a project: five moons, and three more", () => {
  const states = ["working", "review", "stopped", "working", "needs", "review", "error", "working"];
  const p = plan(sky(many(3), many(8, (i) => ({ state: states[i] }))));
  assert.deepEqual(p.moons.map((m) => m.id).sort(), ["w0", "w3", "w4", "w6", "w7"], "the ones that matter most, as in the flat map");
  assert.equal(p.more.get("p0"), 3);
  assert.equal(plan(sky(many(3), many(5))).more.size, 0);
});

test("the moon that is being looked at stays when a more urgent one takes its place", () => {
  const before = sky(many(1), many(6)), first = plan(before), seen = first.moons.at(-1).id;
  const out = many(6).map((_, i) => `w${i}`).find((id) => !moon(first, id));
  const next = sky(many(1), many(6, (i) => ({ state: `w${i}` === out ? "needs" : "working" })));
  const p = plan(next, { keep: seen }, first);
  assert.ok(moon(p, seen) && moon(p, out));
  assert.equal(p.moons.length, 5);
});

test("workers turn around their leader, a verifier around the moon it reviews, or around the planet when that one is closed", () => {
  const p = plan(sky(many(1), [
    { slug: "boss", role: "sub-orchestrator" }, { slug: "kid", parent: "boss" }, { slug: "check", reviews: "kid", parent: "boss" }, { slug: "late", reviews: "closed-one", parent: "boss" }, { slug: "alone", parent: "gone" },
  ]));
  assert.deepEqual(Object.fromEntries(p.moons.map((m) => [m.id, m.host])), { boss: null, kid: "boss", check: "kid", late: null, alone: null });
});

test("a loop of parents hangs from the planet, and a host always comes before its moons", () => {
  const p = plan(sky(many(1), [{ slug: "c", parent: "a" }, { slug: "a", parent: "b" }, { slug: "b", parent: "a" }, { slug: "self", parent: "self" }]));
  assert.equal(p.moons.length, 4);
  p.moons.forEach((m, i) => assert.ok(m.host === null || p.moons.findIndex((x) => x.id === m.host) < i, `${m.id} after its host`));
});

// Any sky the page may show: how many projects, how many workers, who leads and who reviews.
const random = (n) => { let seed = n * 7654321 % 2147483647; return () => ((seed = (seed * 16807) % 2147483647) / 2147483647); };
const anySky = (seed) => {
  const rnd = random(seed), n = Math.floor(rnd() * 13), pick = (list) => list[Math.floor(rnd() * list.length)];
  const workers = n ? many(Math.floor(rnd() * 31), (i) => ({ project: `p${Math.floor(rnd() ** 2 * n)}`, state: pick(["working", "working", "review", "stopped", "needs"]), role: rnd() < 0.2 ? "lider" : "worker", ...(i && rnd() < 0.4 ? { [rnd() < 0.5 ? "parent" : "reviews"]: `w${Math.floor(rnd() * i)}` } : {}) })) : [];
  return sky(many(n), workers);
};
const far = (a, b) => Math.hypot(...a.map((x, i) => x - b[i]));
const noTouch = (p, name) => {
  const all = [...p.planets, ...(p.belt ? [{ id: "belt", ...p.belt }] : [])];
  all.forEach((a, i) => {
    assert.ok(far(a.at, [0, 0, 0]) >= a.reach + STAR_ROOM - 1e-6, `${name}: ${a.id} on the star`);
    all.slice(i + 1).forEach((b) => assert.ok(far(a.at, b.at) >= a.reach + b.reach - 1e-6, `${name}: ${a.id} (${a.reach.toFixed(1)}) on ${b.id} (${b.reach.toFixed(1)}), ${far(a.at, b.at).toFixed(1)} apart`));
  });
  // Each moon has a ring of its own around its host, whatever the angle of each one is.
  p.moons.forEach((m) => {
    const host = m.host ? moon(p, m.host) : planet(p, m.project);
    assert.ok(m.R - m.reach >= host.r * (host.name === "Saturno" ? 1.97 : 1) - 1e-6, `${name}: ${m.id} on its host`);
    p.moons.filter((x) => x !== m && x.host === m.host && x.project === m.project).forEach((x) => assert.ok(Math.abs(x.R - m.R) >= x.reach + m.reach - 1e-6, `${name}: ${m.id} on ${x.id}`));
    assert.ok(m.R + m.reach <= host.reach + 1e-6, `${name}: ${m.id} out of the room of its host`);
  });
};

test("no planet, no system of moons and no moon is ever on another, in any sky and in both shapes", () => {
  let seen = 0;
  for (let seed = 1; seed <= 400; seed++) for (const tall of [false, true]) { const p = plan(anySky(seed), { tall }); seen += p.planets.length; noTouch(p, `sky ${seed}${tall ? " tall" : ""}`); }
  assert.ok(seen > 2000);
});

test("bodies keep a size that can be seen, also with twelve projects at work", () => {
  const p = plan(sky(many(12), many(60, (i) => ({ project: `p${i % 12}` }))));
  assert.deepEqual([p.planets.length, p.moons.length], [12, 60]);
  p.planets.forEach((x) => assert.ok(x.r >= 0.7, `${x.id} ${x.r.toFixed(2)}`));
  p.moons.forEach((m) => assert.ok(m.r >= 0.3, `${m.id} ${m.r.toFixed(2)}`));
});

test("in a wide sky nobody stands in front of the star, where the text of Central is, however many there are", () => {
  for (const n of [1, 3, 5, 8, 12]) {
    const p = plan(sky(many(n), many(n * 3, (i) => ({ project: `p${i % n}` }))));
    p.planets.forEach((x) => assert.ok(Math.abs(x.angle - 90) >= 24 || x.band, `${n} projects: ${x.id} at ${x.angle}`));
  }
});

test("whoever was there keeps its place while others come, go and change", () => {
  let moved = 0;
  for (let seed = 1; seed <= 120; seed++) {
    const rnd = random(seed), n = 3 + Math.floor(rnd() * 9);
    let workers = many(4, (i) => ({ slug: `w${i}`, project: `p${i % n}` })), next = 4, was = plan(sky(many(n), workers));
    for (let step = 0; step < 12; step++) {
      const what = rnd();
      if (what < 0.5) workers = [...workers, { slug: `w${next++}`, project: `p${Math.floor(rnd() * n)}`, ...(rnd() < 0.3 && workers.length ? { reviews: workers[0].slug } : {}) }];
      else if (what < 0.75) workers = workers.filter((_, i) => i !== Math.floor(rnd() * workers.length));
      else workers = workers.map((w, i) => (i % 2 ? w : { ...w, state: "review" }));
      const p = plan(sky(many(n), workers), {}, was);
      noTouch(p, `life ${seed}.${step}`);
      p.planets.forEach((x) => { const b = planet(was, x.id); if (b && b.band === x.band) { assert.equal(x.angle, b.angle, `${x.id} jumped`); moved++; } });
      p.moons.forEach((m) => { const b = moon(was, m.id); if (b && b.host === m.host) assert.equal(m.seat, b.seat, `${m.id} changed its orbit`); });
      was = p;
    }
  }
  assert.ok(moved > 3000);
});

test("a state that only changes texts, steps or what a worker is doing leaves everything where it was", () => {
  const make = (state, steps, message) => sky(many(6), many(7, (i) => ({ project: `p${i % 3}`, state: i === 1 ? state : "working", steps, message })));
  const was = plan(make("working", [1, 5], "Uno")), next = plan(make("needs", [3, 5], "Dos"), {}, was);
  const places = (p) => ({ planets: p.planets, moons: [...p.moons].sort((a, b) => a.id.localeCompare(b.id)), belt: p.belt });
  assert.ok(was.moons.length === 7);
  assert.deepEqual(places(next), places(was));
});

test("a sky without projects, and workers without a project, break nothing", () => {
  const empty = plan(sky([])), loose = plan(sky(many(1), [{ project: "" }, { project: "p0" }]));
  assert.deepEqual([empty.planets, empty.moons, empty.belt], [[], [], null]);
  assert.deepEqual(loose.moons.map((m) => m.id), ["w1"]);
});

// The sky of a window with so many projects: Central and the arrows with their texts, and each planet with its text, all over it.
// Nobody may be covered by those; a wider ring around each planet, where its moons pass, is only better left alone.
const WINDOWS = [[1600, 850], [2560, 1280], [1231, 1285], [840, 1285], [1412, 2440]].map(([w, h]) => ({ w, h })), [WINDOW] = WINDOWS, SIZE = 12;
const box = (x, y, w, h, more = {}) => ({ x, y, r: x + w, b: y + h, cost: FULL, ...more });
const taken = ({ w, h }, projects, seed) => {
  const rnd = random(seed), disc = (x, y, r, more) => box(x - r, y - r, 2 * r, 2 * r, { round: true, ...more });
  return [disc(w / 2, h * 0.4, 90), box(w / 2 - 125, h * 0.4 + 60, 250, 120), box(w / 2 - 200, h - 56, 400, 40), ...many(projects).flatMap(() => {
    const x = 80 + rnd() * (w - 160), y = 60 + rnd() * (h - 200), r = 14 + rnd() * 40;
    return [disc(x, y, r), box(x - 75, y + r + 8, 150, 46), disc(x, y, r * 2, { cost: 2 })];
  })];
};
const stars = (n) => many(n, (i) => `t${i}`), pixels = ([u, v], { w, h } = WINDOW) => [u * w, v * h];
const under = (a, [x, y]) => {
  if (!a.round) return x > a.x - SIZE && x < a.r + SIZE && y > a.y - SIZE && y < a.b + SIZE;
  return Math.hypot(x - (a.x + a.r) / 2, y - (a.y + a.b) / 2) < (a.r - a.x) / 2 + SIZE - 0.01;
};

test("each task closed today is a star that is seen whole, apart from the others, in any window and with any number of projects", () => {
  for (const size of WINDOWS) for (const projects of [1, 3, 8, 12]) for (const n of [1, 2, 5, 9, 30]) for (let seed = 1; seed <= 10; seed++) {
    const areas = taken(size, projects, seed), at = [...scatter(stars(n), size, SIZE, areas, new Map())];
    assert.deepEqual(at.map(([id]) => id), stars(n));
    at.forEach(([id, home], i) => {
      const [x, y] = pixels(home, size), name = `${size.w}x${size.h}, ${projects} projects, sky ${seed}: ${id} of ${n}`;
      assert.ok(x >= SIZE && x <= size.w - SIZE && y >= SIZE && y <= size.h - SIZE, `${name} is out of the window`);
      areas.filter((a) => a.cost >= FULL).forEach((a) => assert.ok(!under(a, [x, y]), `${name} is covered`));
      at.slice(i + 1).forEach(([other, o]) => assert.ok(far([x, y], pixels(o, size)) >= 2 * SIZE, `${name} is on ${other}`));
    });
  }
});

test("a star stays where it is when others come and go, and moves only when something takes its place or the window leaves it out", () => {
  const areas = taken(WINDOW, 8, 3), first = scatter(stars(5), WINDOW, SIZE, areas, new Map());
  const more = scatter([...stars(30).slice(1)], WINDOW, SIZE, areas, first);
  stars(5).slice(1).forEach((id) => assert.deepEqual(more.get(id), first.get(id), `${id} when 25 others came and one left`));
  const [x, y] = pixels(first.get("t2")), text = box(x - 40, y - 8, 90, 20), next = scatter(stars(5), WINDOW, SIZE, [...areas, text], first);
  assert.ok(!under(text, pixels(next.get("t2"))), "a text came to its place");
  stars(5).filter((id) => id !== "t2").forEach((id) => assert.deepEqual(next.get(id), first.get(id), `${id}, far from that text`));
  const narrow = { w: 60, h: 850 }, [nx] = pixels(scatter(["t0"], narrow, SIZE, [], new Map([["t0", [0.95, 0.5]]])).get("t0"), narrow);
  assert.ok(nx <= narrow.w - SIZE, "it would be cut by the edge of the window");
});

test("a star goes where a text may come later only when there is no other place", () => {
  const later = box(0, 0, 1200, 850, { cost: 1 }), at = (areas) => [...scatter(stars(4), WINDOW, SIZE, areas, new Map()).values()].map((p) => pixels(p));
  assert.ok(at([later]).every((p) => !under(later, p)));
  assert.ok(at([later, box(1190, 0, 410, 850)]).every((p) => under(later, p) && p[0] < 1190 - SIZE), "but never under what is there now");
});
