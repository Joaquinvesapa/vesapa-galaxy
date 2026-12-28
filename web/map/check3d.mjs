// Development check of the 3D sky (no packages): node web/map/check3d.mjs [filter] [--shots=folder]
// Opens the page in headless chromium, on the real graphics card when there is one: the demo from disk, and the live page from a
// small server that sends the states each test needs, under the same content policy as the real one.
import { spawn } from "node:child_process";
import fs from "node:fs"; import http from "node:http"; import os from "node:os"; import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url)), only = process.argv.slice(2).find((a) => !a.startsWith("-")) || "";
const shots = process.argv.find((a) => a.startsWith("--shots="))?.slice(8);
const DEMO = `file://${path.join(here, "index.html")}`;
const pause = (ms) => new Promise((r) => setTimeout(r, ms));

/* ── The live page ──────────────────────────────────────────────────── */
const CSP = /CSP_HEADER: &str = "([^"]+)"/.exec(fs.readFileSync(path.join(here, "../../src/map/http.rs"), "utf8"))[1];
const TYPES = { ".js": "application/javascript", ".css": "text/css", ".html": "text/html" };
let state = {};
const instead = new Map(); // what the server answers in place of a file: path -> text
const streams = new Set();
const server = http.createServer((req, res) => {
  const url = new URL(req.url, "http://x").pathname;
  if (url === "/events") { res.writeHead(200, { "Content-Type": "text/event-stream" }); streams.add(res); req.on("close", () => streams.delete(res)); res.write(`retry: 200\nevent: state\ndata: ${JSON.stringify(state)}\n\n`); return; }
  if (url === "/open") { res.writeHead(200, { "Content-Type": "application/json" }); res.end('{"ok":true}'); return; }
  const file = path.join(here, url === "/" ? "index.html" : url);
  if (!file.startsWith(here) || !fs.existsSync(file)) { res.writeHead(404); res.end(); return; }
  let body = instead.get(url) ?? fs.readFileSync(file, "utf8");
  if (url === "/") body = body.replace('<html lang="es">', '<html lang="es" data-live="1">').replace('<script src="shared/data.js"></script>', "");
  res.writeHead(200, { "Content-Type": TYPES[path.extname(file)], "Content-Security-Policy": CSP, "Cache-Control": "no-store" }); res.end(body);
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const LIVE = `http://127.0.0.1:${server.address().port}/`;
const send = (next) => { state = next; streams.forEach((s) => s.write(`event: state\ndata: ${JSON.stringify(state)}\n\n`)); };

const PLANETS = ["Saturno", "Júpiter", "Neptuno", "Urano", "Marte", "Tierra", "Venus", "Mercurio"], HOURS = [2, 50, 400, 5];
const iso = (hours) => new Date(Date.now() - hours * 3600000).toISOString();
const PROJECTS = ["atlas-api", "lumen-ui", "paper-trail", "night-bus", "field-notes", "tiny-shop", "harbor", "moss"];
const sky = (workers = [], { projects = PROJECTS.slice(0, 5), ...more } = {}) => ({
  centrals: [{ state: "idle", order: { text: "Revisá el flujo de acceso", at: iso(0.8) } }], closed: [],
  projects: projects.map((id, i) => ({ id, planet: PLANETS[i], last_activity: iso(HOURS[i % 4]) })),
  workers: workers.map((w) => ({ role: "worker", state: "working", live: true, created_at: iso(0.5), state_since: iso(0.1), ...w })), ...more,
});
const CREW = [
  { slug: "search-index", alias: "Titán", project: "atlas-api", role: "sub-orchestrator", steps: [3, 7] }, { slug: "rate-limit", alias: "Rea", project: "atlas-api", parent: "search-index", steps: [2, 5] },
  { slug: "login-flow", alias: "Jápeto", project: "atlas-api" }, { slug: "dark-theme", alias: "Europa", project: "lumen-ui", steps: [4, 5] },
];

/* ── Chromium ───────────────────────────────────────────────────────── */
// One at a time. It is driven through a pipe, which closes with this script however it ends: then Chromium ends too, and the shell
// around it deletes its folder. That shell hangs from nobody and has a session of its own, so whoever cuts this script short, with
// everything that hangs from it, does not reach it.
const RUN = `command -v "$1" > /dev/null || exit 127; ("$@"; for i in 1 2 3 4 5; do rm -rf "$0" && break; sleep 0.2; done) &`;
const opened = [];
const launch = async (extra = []) => {
  if (opened.length) throw new Error("one browser at a time: close the other one first");
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "galaxy-3d-check-"));
  const ch = spawn("sh", ["-c", RUN, dir, "chromium", "--headless", "--remote-debugging-pipe", `--user-data-dir=${dir}`, "--no-first-run", "--enable-gpu", "--use-angle=vulkan", "--enable-features=Vulkan", "--ignore-gpu-blocklist", ...extra, "about:blank"], { detached: true, stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });
  ch.on("exit", (code) => { if (code === 127) { fs.rmdirSync(dir); console.error("chromium: not found"); process.exit(1); } });
  let id = 0, rest = "";
  const wait = new Map(), pages = new Map();
  ch.stdio[3].on("error", () => {}); // it ended first
  ch.stdio[4].setEncoding("utf8").on("data", (d) => {
    const parts = (rest + d).split("\0"); rest = parts.pop();
    parts.map((p) => JSON.parse(p)).forEach((m) => { if (m.id) { wait.get(m.id)(m); wait.delete(m.id); } else pages.get(m.sessionId)?.(m); });
  });
  const call = (method, params = {}, sessionId) => new Promise((r) => { wait.set(++id, r); ch.stdio[3].write(`${JSON.stringify({ id, method, params, sessionId })}\0`); });
  const browser = { call, pages, close: async () => { ch.stdio[3].end(); for (const end = Date.now() + 9000; fs.existsSync(dir) && Date.now() < end;) await pause(20); /* the last thing that goes */ opened.splice(opened.indexOf(browser), 1); } };
  opened.push(browser);
  return browser;
};

// Counts from outside what is really drawn: frames of WebGL, contexts that are alive, and paint of the flat map.
const PROBE = `(() => {
  const P = window.probe = { frames: 0, draws: 0, flat: 0, ticks: 0, calls: 0, now: 0, seen: -1, contexts: [] };
  const raf = window.requestAnimationFrame.bind(window), HZ = window.fakeHz;
  if (HZ) { // a screen of that many refreshes per second
    let n = 0, next = performance.now(); const list = new Map(), port = new MessageChannel();
    port.port1.onmessage = () => { const t = performance.now(); if (t >= next) { next = Math.max(next + 1000 / HZ, t - 20); P.ticks++; P.now = t; const now = [...list.values()]; list.clear(); now.forEach((f) => { P.calls++; f(t); }); } port.port2.postMessage(0); };
    window.requestAnimationFrame = (f) => { list.set(++n, f); return n; }; window.cancelAnimationFrame = (i) => list.delete(i); port.port2.postMessage(0);
  } else window.requestAnimationFrame = (f) => raf((t) => { if (P.now !== t) { P.now = t; P.ticks++; } P.calls++; f(t); });
  const G = WebGL2RenderingContext.prototype;
  for (const k of ["drawArrays", "drawElements", "drawArraysInstanced", "drawElementsInstanced"]) { const f = G[k]; G[k] = function (...a) { P.draws++; if (P.seen !== P.now) { P.seen = P.now; P.frames++; } return f.apply(this, a); }; }
  P.held = 0; for (const [make, drop] of [["createBuffer", "deleteBuffer"], ["createVertexArray", "deleteVertexArray"], ["createProgram", "deleteProgram"], ["createTexture", "deleteTexture"]]) {
    const m = G[make], d = G[drop]; G[make] = function () { P.held++; return m.call(this); }; G[drop] = function (x) { if (x) P.held--; return d.call(this, x); };
  }
  const C = CanvasRenderingContext2D.prototype, clear = C.clearRect; C.clearRect = function (...a) { if (this.canvas.isConnected) P.flat++; return clear.apply(this, a); };
  const get = HTMLCanvasElement.prototype.getContext; HTMLCanvasElement.prototype.getContext = function (kind, ...a) { const c = get.call(this, kind, ...a); if (c && String(kind).startsWith("webgl") && !P.contexts.includes(c)) P.contexts.push(c); return c; };
  P.alive = () => P.contexts.filter((c) => !c.isContextLost()).length;
})();`;

const open = async (browser, url, { size = [1600, 900], hz = 0, before = "", still = false } = {}) => {
  const { browserContextId } = (await browser.call("Target.createBrowserContext")).result;
  const { targetId } = (await browser.call("Target.createTarget", { url: "about:blank", browserContextId, width: size[0], height: size[1] })).result;
  const { sessionId } = (await browser.call("Target.attachToTarget", { targetId, flatten: true })).result;
  const errors = [], requests = [], call = (m, p) => browser.call(m, p, sessionId);
  let loaded = () => {};
  browser.pages.set(sessionId, (m) => {
    if (m.method === "Runtime.exceptionThrown") errors.push(m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text);
    if (m.method === "Log.entryAdded" && ["error", "warning"].includes(m.params.entry.level)) errors.push(m.params.entry.text);
    if (m.method === "Runtime.consoleAPICalled" && ["error", "warning"].includes(m.params.type)) errors.push(m.params.args.map((a) => a.value ?? a.description).join(" "));
    if (m.method === "Network.requestWillBeSent") requests.push(m.params.request.url);
    if (m.method === "Page.loadEventFired") loaded();
  });
  for (const d of ["Page", "Runtime", "Log", "Network"]) await call(`${d}.enable`);
  const page = {
    errors, requests, call,
    js: async (expression) => { const r = (await call("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true })).result; if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text); return r.result.value; },
    until: async (expression, what = expression, ms = 9000) => { for (const end = Date.now() + ms; ;) { if (await page.js(`!!(${expression})`)) return; if (Date.now() > end) throw new Error(`never: ${what}`); await pause(40); } },
    size: async (w, h) => { await call("Emulation.setDeviceMetricsOverride", { width: w, height: h, screenWidth: 2560, screenHeight: 1440, deviceScaleFactor: 1, mobile: false }); await page.until(`innerWidth === ${w} && innerHeight === ${h}`, "the new size"); await page.turns(3); },
    // Lets the page draw: that many of its refreshes go by.
    turns: (n) => page.js(`new Promise((r) => { let n = ${n}; const f = () => (n-- ? requestAnimationFrame(f) : r()); f(); })`),
    // Reads something until it stays the same for a while, and gives it back.
    steady: async (expression, what) => { let was, same = 0; for (const end = Date.now() + 9000; same < 4;) { if (Date.now() > end) throw new Error(`never still: ${what}`); const now = JSON.stringify(await page.js(expression)); same = now === was ? same + 1 : 0; was = now; await page.turns(4); } return JSON.parse(was); },
    go: async (to = url) => { const ready = new Promise((r) => (loaded = r)); await call("Page.navigate", { url: to }); await ready; },
    mouse: async (type, x, y, more = {}) => call("Input.dispatchMouseEvent", { type, x, y, button: "left", buttons: type === "mousePressed" ? 1 : 0, clickCount: 1, ...more }),
    tap: async (x, y) => { await page.mouse("mouseMoved", x, y, { button: "none" }); await page.turns(2); await page.mouse("mousePressed", x, y); await page.mouse("mouseReleased", x, y); },
    click: async (selector) => { const r = await page.js(`(() => { const n = document.querySelector(${JSON.stringify(selector)}); if (!n) return null; const b = n.getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()`); if (!r) throw new Error(`nothing to click: ${selector}`); await page.tap(...r); },
    key: async (key) => { for (const type of ["keyDown", "keyUp"]) await call("Input.dispatchKeyEvent", { type, key, code: key, windowsVirtualKeyCode: { Escape: 27, ArrowLeft: 37, ArrowRight: 39, Tab: 9, Enter: 13 }[key] }); },
    shot: async (file) => fs.writeFileSync(file, Buffer.from((await call("Page.captureScreenshot", { format: "png" })).result.data, "base64")),
    close: () => browser.call("Target.disposeBrowserContext", { browserContextId }),
    // What the tests ask the sky.
    in3d: () => page.js(`document.querySelector(".app").dataset.sky === "3d" && !!document.querySelector(".space.ready canvas")`),
    ready: async () => { await page.until(`window.galaxia && galaxia.get().ready`, "the 3D sky is drawn"); await page.until(`galaxia.flight.progress >= 1`, "the camera arrives"); },
    // After asking for another place: the trip begins in the next frame that is drawn, and it has to end.
    rest: async () => { const n = await page.js("probe.frames"); await page.until(`probe.frames > ${n} + 1 && galaxia.flight.progress >= 1`, "the camera arrives"); },
    // Nothing has just happened: labels and colors are where they stay.
    calm: () => page.until(`performance.now() > galaxia.live.livelyUntil`, "the sky calms down"),
    moves: async () => { const n = await page.js("probe.frames"); await page.until(`probe.frames > ${n} + 5`, "it draws again"); },
    // The server sends another state, and the sky has it.
    send: async (next) => { await page.js(`void (window.had = galaxia.get().scene)`); send(next); await page.until(`galaxia.get().scene !== window.had`, "the new state arrives"); },
    place: () => page.js(`(() => { const p = galaxia.get().place; return [p.kind, p.id].filter(Boolean).join(":"); })()`),
    camera: () => page.js(CAMERA),
    detail: () => page.js(`document.querySelector(".panel").hidden ? null : document.querySelector("#panel-title").textContent`),
    spot: (key) => page.js(`(() => { const s = galaxia.screen(${JSON.stringify(key)}), b = document.querySelector(".space canvas").getBoundingClientRect(); return [b.x + s.x, b.y + s.y, s.r]; })()`),
    // How much it grows in a fixed time: to measure a pace, or to prove that something does not happen. See NOTHING.
    during: async (what, ms) => { const a = await page.js(`probe.${what}`); await pause(ms); return (await page.js(`probe.${what}`)) - a; },
  };
  if (still) await call("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  await call("Page.addScriptToEvaluateOnNewDocument", { source: `${hz ? `window.fakeHz = ${hz};` : ""}${before}\n${PROBE}` });
  await page.size(...size);
  await page.go();
  return page;
};
const CAMERA = `galaxia.camera.position.toArray().concat(galaxia.camera.quaternion.toArray())`;
/** How long to look, in ms, before saying that nothing happens: the sky at its slowest draws 15 times meanwhile, and a trip, which
 *  moves the camera from its first frame, would be well on its way. */
const NOTHING = 500;
// What is seen of whoever comes and goes, in each frame: ships that fly, moons, stars of today, and the dock with its text.
const WATCH = `window.watch = () => { window.film = []; const from = performance.now(), look = () => {
  const now = { t: (performance.now() - from) / 1000, ships: [], moons: {}, stars: {}, dock: null, text: document.querySelector(".labels3d .dock-label")?.style.opacity === "1" };
  galaxia.scene.traverse((o) => { const { ship, moon, star } = o.userData; if (!o.visible || !(ship || moon || star)) return; const at = o.getWorldPosition(o.position.clone()).toArray();
    if (ship === "flying") now.ships.push({ id: o.id, at }); else if (ship === "docked") now.dock = at; else if (moon) now.moons[moon] = at; else if (star) now.stars[star] = at; });
  film.push(now); window.filming = requestAnimationFrame(look); }; look(); };`;
const far = (a, b = [0, 0, 0]) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
const PREFER = `try { localStorage.setItem("vesapa-galaxy.sky", "3d"); } catch (_) {}`;

/* ── Tests ──────────────────────────────────────────────────────────── */
const tests = [], test = (name, run) => tests.push([name, run]);
const same = (a, b, what) => { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(`${what}: ${JSON.stringify(a)}, and not ${JSON.stringify(b)}`); };
const ok = (x, what) => { if (!x) throw new Error(what); };
// React Three Fiber still uses a clock that three.js calls old: a warning of the library, once for each canvas.
const clean = (page) => same(page.errors.filter((e) => !e.startsWith("THREE.Clock:")), [], "errors in the console");
let gpu;

test("1. the first time it opens in 2D, and nothing of the 3D is loaded", async () => {
  send(sky(CREW));
  for (const url of [DEMO, LIVE]) {
    const page = await open(gpu, url);
    same(await page.js(`document.querySelectorAll(".dims button").length`), 2, "the button 2D/3D");
    same(await page.js(`[...document.querySelectorAll(".dims button")].map((b) => [b.textContent, b.getAttribute("aria-pressed")])`), [["2D", "true"], ["3D", "false"]], "it says 2D");
    await page.until(`document.querySelectorAll(".world .planet").length > 3`, "the flat map is drawn"); await page.turns(3); // it would be asked for in the first drawing
    same(page.requests.filter((r) => /galaxy3d/.test(r)), [], "files of the 3D");
    same(await page.js(`[probe.contexts.length, !!window.Galaxy3D]`), [0, false], "contexts and code of the 3D");
    clean(page); await page.close();
  }
});

test("2. it remembers the last sky, and changes without loading the page again", async () => {
  for (const url of [`${DEMO}?debug`, `${LIVE}?debug`]) {
    const page = await open(gpu, url);
    await page.js(`window.sameWindow = true`);
    await page.click('.dims [data-view="3d"]'); await page.ready();
    ok(await page.js(`window.sameWindow`), "the page was loaded again");
    await page.go(); await page.ready();
    ok(await page.in3d(), "after opening it again it is in 3D");
    same(await page.js(`document.querySelector('.dims [data-view="3d"]').getAttribute("aria-pressed")`), "true", "the button says 3D");
    await page.click('.dims [data-view="2d"]'); await page.go(); await page.until(`document.querySelectorAll(".world .planet").length > 3`, "the flat map is drawn"); await page.turns(3);
    same([await page.js(`document.querySelector(".app").dataset.sky`), await page.js(`probe.contexts.length`)], ["2d", 0], "and back in 2D");
    clean(page); await page.close();
  }
});

test("2b. without a place to remember it, the map works in 2D and also changes", async () => {
  const page = await open(gpu, `${DEMO}?debug`, { before: `Object.defineProperty(window, "localStorage", { get() { throw new Error("denied"); } });` });
  same(await page.js(`document.querySelector(".app").dataset.sky`), "2d", "sky");
  await page.click('.dims [data-view="3d"]'); await page.ready();
  clean(page); await page.close();
});

test("3. without WebGL it stays in 2D and says so, and keeps what was chosen", async () => {
  await gpu.close(); gpu = await launch(["--disable-3d-apis"]);
  try {
    const page = await open(gpu, DEMO, { before: PREFER });
    await page.until(`!document.querySelector(".notice").hidden`, "a notice");
    ok(/3D/.test(await page.js(`document.querySelector(".notice").textContent`)), "the notice talks about the 3D");
    ok(await page.js(`document.querySelectorAll(".world .planet").length`) > 3, "the flat map is there");
    same(await page.js(`[localStorage.getItem("vesapa-galaxy.sky"), document.querySelector('.dims [data-view="2d"]').getAttribute("aria-pressed")]`), ["3d", "true"], "the choice, and what is seen");
    await page.click('.dims [data-view="2d"]');
    ok(await page.js(`document.querySelector(".notice").hidden`), "choosing 2D takes the notice away");
  } finally { await gpu.close(); gpu = await launch(); }
});

test("3b. when the graphics card drops it, or its file is missing, the same", async () => {
  const page = await open(gpu, `${DEMO}?debug`, { before: PREFER }); await page.ready();
  await page.js(`probe.contexts.at(-1).getExtension("WEBGL_lose_context").loseContext()`);
  await page.until(`!document.querySelector(".notice").hidden && document.querySelectorAll(".world .planet").length > 3`, "the flat map with a notice");
  same(await page.js(`[localStorage.getItem("vesapa-galaxy.sky"), document.querySelectorAll(".space3d").length]`), ["3d", 0], "the choice, and what is left of the 3D");
  await page.click('.dims [data-view="3d"]'); await page.ready();
  ok(await page.js(`document.querySelector(".notice").hidden`), "it can be tried again");
  await page.close();
  const lone = await open(gpu, "about:blank");
  await lone.call("Network.setBlockedURLs", { urls: ["*galaxy3d.js*"] }); await lone.go(LIVE);
  await lone.click('.dims [data-view="3d"]');
  await lone.until(`!document.querySelector(".notice").hidden && document.querySelectorAll(".world .planet").length > 3`, "the flat map with a notice");
  await lone.close();
});

test("3c. when its file comes broken, or fails on opening, the same; and choosing it again asks for it again", async () => {
  for (const [why, code] of [["it does not define the sky", `throw new Error("broken file");`], ["it fails on opening", `window.Galaxy3D = { mount() { throw new Error("broken sky"); } };`]]) {
    instead.set("/3d/galaxy3d.js", code);
    const page = await open(gpu, `${LIVE}?debug`), asked = () => page.requests.filter((r) => /galaxy3d/.test(r)).length;
    const stays = async (when) => {
      await page.until(`!document.querySelector(".notice").hidden && document.querySelectorAll(".world .planet").length > 3`, `${why}, ${when}: the flat map with a notice`);
      ok(/3D/.test(await page.js(`document.querySelector(".notice").textContent`)), `${why}, ${when}: the notice talks about the 3D`);
      same(await page.js(`[localStorage.getItem("vesapa-galaxy.sky"), document.querySelector('.dims [data-view="2d"]').getAttribute("aria-pressed"), document.querySelectorAll(".space3d").length]`), ["3d", "true", 0], `${why}, ${when}: the choice, what is seen, and what is left of the 3D`);
    };
    await page.click('.dims [data-view="3d"]'); await stays("on choosing it");
    await page.go(); await stays("on opening the map again");
    instead.clear(); const before = asked();
    await page.click('.dims [data-view="3d"]'); await page.ready();
    same([asked() - before, await page.js(`document.querySelector(".notice").hidden`)], [1, true], `${why}: files asked for on trying again, and the notice is gone`);
    await page.close();
  }
});

test("3d. when its texts or the way around fail, on opening it or later, the same", async () => {
  const BREAK = `const make = Document.prototype.createElement; Document.prototype.createElement = function (name, ...a) { if (name === "nav") throw new Error("broken nav"); return make.call(this, name, ...a); };`;
  const TEXT = `Galaxy.stateText = () => { throw new Error("broken text"); }`;
  for (const [what, start, breaks, then, before = PREFER] of [
    ["the texts, on opening", sky(CREW), TEXT, (page) => page.click('.dims [data-view="3d"]'), ""],
    ["the texts, later", sky(CREW), TEXT, () => send(sky(CREW.slice(0, 2)))],
    ["where you are", sky(CREW), BREAK, (page) => page.click('.filter [data-filter="lumen-ui"]')],
    ["the place of the texts, in a frame", sky(CREW), `Object.defineProperty(galaxia.body("star"), "r", { get() { throw new Error("broken frame"); } })`, () => {}],
    ["the arrows to travel", sky([], { projects: [] }), BREAK, () => send(sky(CREW))],
  ]) {
    send(start);
    const page = await open(gpu, `${LIVE}?debug`, { before }); if (before) await page.ready();
    await page.js(`void (() => { ${breaks} })()`); await then(page);
    await page.until(`!document.querySelector(".notice").hidden && document.querySelectorAll(".world .planet").length > 3`, `${what}: the flat map with a notice`);
    ok(/3D/.test(await page.js(`document.querySelector(".notice").textContent`)), `${what}: the notice talks about the 3D`);
    same(await page.js(`[localStorage.getItem("vesapa-galaxy.sky"), document.querySelector('.dims [data-view="2d"]').getAttribute("aria-pressed"), document.querySelectorAll(".space3d").length, probe.alive()]`), ["3d", "true", 0, 0], `${what}: the choice, what is seen, and what is left of the 3D`);
    await page.close();
  }
});

test("4. in a small window there is the list, and with a larger one the 3D comes back", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  await page.size(600, 900);
  ok(await page.js(`document.querySelectorAll(".list .row").length === 4 && !document.querySelector(".space3d canvas")?.checkVisibility()`), "the list, and only the list");
  same(await page.during("draws", NOTHING), 0, "drawings of the 3D behind the list");
  await page.size(1600, 900);
  await page.until(`document.querySelector(".space3d canvas")?.checkVisibility() && !document.querySelector(".list")`, "the 3D is back");
  await page.moves();
  same(await page.js(`probe.contexts.filter((c) => !c.isContextLost()).length`), 1, "the same canvas");
  clean(page); await page.close();
  const small = await open(gpu, LIVE, { before: PREFER, size: [600, 900] });
  await small.until(`document.querySelectorAll(".list .row").length === 4`, "the list, opened small"); await small.turns(3);
  ok(await small.js(`!window.Galaxy3D && !document.querySelector(".space3d")`), "opened small, the 3D is not even loaded");
  await small.close();
});

test("5. twelve projects, four without a planet: eight planets and a belt with four", async () => {
  const page = await open(gpu, `${DEMO}?debug&proyectos=12&workers=0`, { before: PREFER }); await page.ready();
  same(await page.js(`[...galaxia.get().plan.planets.map((p) => p.name)].sort()`), [...PLANETS].sort(), "planets");
  same(await page.js(`[...document.querySelectorAll(".labels3d .planet")].filter((n) => n.style.opacity === "1").length`), 9, "names that can be read");
  same(await page.js(`document.querySelector('.labels3d [data-more=""]').textContent`), "Cinturón de asteroides4 proyectos", "the belt");
  await page.click('.labels3d [data-more=""]'); ok(await page.js(`!!document.querySelector(".list [data-map]")`), "the belt opens the list");
  clean(page); await page.close();
});

test("6. eight workers in a project: five moons and +3 más, which opens its list; and back to the 3D", async () => {
  const page = await open(gpu, `${DEMO}?debug&proyectos=3&workers=8&reparto=uno`, { before: PREFER }); await page.ready();
  same(await page.js(`galaxia.get().plan.moons.length`), 5, "moons");
  same(await page.js(`document.querySelector(".labels3d .p-more").textContent`), "+3 más", "the rest");
  await page.click(".labels3d .p-more");
  same(await page.js(`document.querySelectorAll(".list .row").length`), 8, "the list has all of them");
  same(await page.during("draws", NOTHING), 0, "drawings behind the list");
  await page.click("[data-map]");
  await page.until(`document.querySelector(".space3d canvas")?.checkVisibility()`, "back to the 3D");
  clean(page); await page.close();
});

test("7. a worker asks for permission: a golden moon with its sign, and the camera does not move", async () => {
  for (const at of ["overview", "planet:lumen-ui"]) {
    send(sky(CREW));
    const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
    if (at !== "overview") { await page.click('.filter [data-filter="lumen-ui"]'); await page.rest(); }
    const before = await page.steady(CAMERA, "the camera"), planet = await page.js(`galaxia.pos("p:lumen-ui").toArray()`);
    await page.send(sky(CREW.map((w) => (w.slug === "dark-theme" ? { ...w, state: "needs", ask: "permission", message: "Quiere borrar una carpeta" } : w))));
    await page.until(`document.querySelector('.labels3d .worker[data-open="dark-theme"]')?.style.opacity === "1"`, "its label shows");
    await pause(NOTHING);
    same([await page.camera(), await page.js(`galaxia.pos("p:lumen-ui").toArray()`), await page.place()], [before, planet, at], "camera and planet");
    same(await page.js(`(() => { const n = document.querySelector('.labels3d .worker[data-open="dark-theme"]'); return [n.classList.contains("st-needs"), n.querySelector(".l-state").textContent.includes("pide permiso"), n.querySelector(".l-reason").textContent]; })()`), [true, true, "Quiere borrar una carpeta"], "its label");
    // What is really painted: the sign is dark over gold, in the middle of its moon.
    const seen = `(() => { let hit = null; galaxia.scene.traverse((o) => { const u = o.material?.uniforms; if (u?.uSign?.value === 1 && u.uShow.value > 0.95) hit = "#" + u.uColor.value.getHexString("srgb-linear"); }); return hit; })()`;
    same(await page.steady(seen, "its color"), "#f6c177", "the color of the moon with the sign !");
    same(await page.js(`document.querySelector(".app").classList.contains("alert")`), true, "the rest steps back");
    clean(page); await page.close();
  }
});

test("8. the worker being looked at is closed: its detail closes and the camera goes to its planet", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  await page.click('.totals [data-jump="working"]'); await page.rest();
  const first = await page.detail(); ok(first && (await page.place()) === `moon:${first}`, "a total of the header leads to a worker");
  await page.send(sky(CREW.filter((w) => w.slug !== first && w.parent !== first)));
  const project = CREW.find((w) => w.slug === first).project;
  same([await page.place(), await page.detail()], [`planet:${project}`, null], "place and detail");
  await page.rest();
  await page.click(".totals [data-jump]"); ok((await page.place()).startsWith("moon:"), "looking at another one");
  await page.send(sky([], { projects: ["moss"] }));
  same([await page.place(), await page.detail()], ["overview", null], "when the project is gone too");
  await page.rest(); clean(page); await page.close();
});

const SHIPS = `(() => { const out = []; galaxia.scene.traverse((o) => { if (o.userData.ship && o.visible) out.push([o.userData.ship, ...o.getWorldPosition(o.position.clone()).toArray().map((n) => +n.toFixed(3))]); }); return out; })()`;
test("9. nobody does anything new: no ship flies", async () => {
  send(sky([...CREW, { slug: "csv-import", project: "paper-trail", state: "review" }]));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  const first = await page.js(SHIPS); await pause(1500); // the ship of the prototype was in the air from the opening and for 20 s
  same(first.map(([kind]) => kind), ["docked"], "ships: only the one that waits for a report to be reviewed");
  same(await page.js(SHIPS), first, "and it does not move");
  clean(page); await page.close();
});

test("10. on a screen of 200 Hz: about 30 frames per second at rest, and 60 on a trip", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER, hz: 200 }); await page.ready(); await page.calm();
  const hz = (await page.during("ticks", 2000)) / 2, calm = (await page.during("frames", 3000)) / 3;
  await page.click('.filter [data-filter="lumen-ui"]'); await page.until(`galaxia.flight.progress < 1`, "the trip begins");
  const trip = await page.during("frames", 1200) / 1.2;
  // With a ship in the air, and once it is back: only then does it draw more often.
  await page.rest(); await page.js(`${WATCH} watch()`); send(sky([...CREW, { slug: "csv-import", project: "paper-trail" }])); await page.until("film.at(-1).ships.length", "a ship flies"); await pause(1600); // what is new also counts as movement for 1.5 s
  const ship = await page.during("frames", 1500) / 1.5; ok(await page.js("film.at(-1).ships.length"), "the ship is still flying");
  await page.until("!film.at(-1).ships.length", "it comes back", 15000); await page.js("cancelAnimationFrame(filming)"); await page.calm(); const after = await page.during("frames", 3000) / 3;
  const detail = `screen ${hz.toFixed(0)}, at rest ${calm.toFixed(0)}, on a trip ${trip.toFixed(0)}, with a ship ${ship.toFixed(0)}, after it ${after.toFixed(0)}`;
  ok(hz > 170, detail); for (const n of [calm, after]) ok(n > 24 && n < 36, detail); for (const n of [trip, ship]) ok(n > 48 && n < 72, detail);
  clean(page); await page.close();
  return detail;
});

test("11. in 2D, in the designs or in a hidden window, the 3D draws nothing", async () => {
  send(sky(CREW, { designs: [{ id: "login-nuevo", project: "lumen-ui", brief: "Uno", artboards: [{ file: "a.html", title: "Una", width: 800, height: 600, version: 1 }], requests: [] }] }));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  await page.moves();
  same(await page.during("flat", NOTHING), 0, "paint of the flat map while the 3D is seen");
  await page.js(`void (probe.from = [probe.ticks, probe.calls])`); await pause(NOTHING);
  same(await page.js(`Math.round((probe.calls - probe.from[1]) / (probe.ticks - probe.from[0]))`), 1, "loops that go on while the 3D is seen");
  await page.click(".to-designer"); await page.turns(4);
  same(await page.during("draws", NOTHING), 0, "drawings under the designs");
  await page.key("ArrowRight"); same(await page.place(), "overview", "nor do the arrows travel there");
  await page.key("Escape"); await page.moves();
  await page.js(`Object.defineProperty(document, "hidden", { configurable: true, get: () => true }); document.dispatchEvent(new Event("visibilitychange"));`); await page.turns(4);
  same(await page.during("draws", NOTHING), 0, "drawings in a hidden window");
  await page.js(`delete document.hidden; document.dispatchEvent(new Event("visibilitychange"));`); await page.moves();
  await page.click('.dims [data-view="2d"]'); await page.until("probe.alive() === 0", "the 3D leaves the graphics card");
  same([await page.during("draws", NOTHING), await page.js("probe.alive()"), await page.js(`document.querySelectorAll("canvas").length === document.querySelectorAll(".world canvas, .flights").length`)], [0, 0, true], "drawings, contexts and canvases in 2D");
  const flat = await page.js("probe.flat"); await page.until(`probe.flat > ${flat}`, "the flat map moves again");
  clean(page); await page.close();
});

test("12. a trip from one planet to another takes 1.65 s at most, and with a detail open too", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  // From the click to the last step of the camera, and how far aside it is for the detail at half of the trip, in pixels.
  await page.js(`addEventListener("click", () => { const from = performance.now(); let left = false, half = null; window.trip = null; const look = () => { const at = galaxia.flight.progress; left ||= at < 1; if (left && at >= 0.5) half ??= galaxia.camera.view.offsetX; if (left && at >= 1) window.trip = [(performance.now() - from) / 1000, half]; else requestAnimationFrame(look); }; look(); }, true)`);
  const times = [], travel = async (selector) => { await page.click(selector); await page.until("window.trip", "the camera arrives"); const [time, aside] = await page.js("window.trip"); times.push(time); return aside; };
  for (const id of ["atlas-api", "lumen-ui", "night-bus", "paper-trail", "field-notes", "atlas-api"]) await travel(`.filter [data-filter="${id}"]`);
  // From a planet to its own moon, which is the shortest trip.
  const aside = await travel('.totals [data-jump="working"]'), end = await page.steady("galaxia.camera.view.offsetX", "the camera beside the detail");
  const detail = times.map((t) => t.toFixed(2)).join(", ");
  ok(Math.max(...times) < 1.65 + 0.1, `seconds: ${detail}`); // and the frames in which it is seen to leave and to arrive
  ok(end < -50 && aside / end > 0.95, `beside the detail at half of the trip: ${aside.toFixed(0)} of ${end.toFixed(0)}`);
  clean(page); await page.close();
  return `${detail} s`;
});

// Sends a state and films until every ship that left for it is back.
const flight = async (page, next) => {
  await page.js(`${WATCH} watch()`); send(next);
  await page.until("film.some((f) => f.ships.length)", "a ship flies"); await page.until("!film.at(-1).ships.length", "the ship comes back", 15000); await page.turns(3);
  return page.js("(cancelAnimationFrame(filming), film)");
};
const HOME = 9; // Central with its flames

test("13. a project gets workers: a ship leaves Central and drops their moons", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  const film = await flight(page, sky([...CREW, { slug: "csv-import", project: "paper-trail" }, { slug: "pdf-export", project: "paper-trail" }])), air = film.filter((f) => f.ships.length);
  same(new Set(air.map((f) => f.ships[0].id)).size, 1, "ships for both"); same(Math.max(...air.map((f) => f.ships.length)), 1, "ships at once");
  ok(far(air[0].ships[0].at) < HOME && far(air.at(-1).ships[0].at) < HOME, "it leaves Central and goes back");
  for (const id of ["csv-import", "pdf-export"]) {
    const seen = film.find((f) => f.moons[id]); ok(seen?.ships.length && seen.t > 1, `${id} waits for the ship (seen at ${seen?.t.toFixed(1)} s)`);
    ok(far(seen.moons[id], seen.ships[0].at) < 1.5, `${id} shows ${far(seen.moons[id], seen.ships[0].at).toFixed(1)} away from the ship`);
    const at = await page.js(`galaxia.body("w:${id}").base.toArray()`); ok(far(film.at(-1).moons[id], at) < 0.5, `${id} ends in its place`);
  }
  clean(page); await page.close();
});

// The stars of today as they are seen: painted in a color that nobody else has, and looked for in a picture of the window. Each one
// is a spot with its box. over: the planets, texts, buttons and edges that each box touches. moons: the ones that are passing by.
const STARS = `(() => {
  const inside = (a, b) => a.x < b.right && a.x + a.w > b.left && a.y < b.bottom && a.y + a.h > b.top;
  window.tint = () => { galaxia.scene.traverse((o) => { if (o.userData.star) { const u = o.material.uniforms; if (!u.tinted) { u.uColor.value = u.uColor.value.clone().setRGB(0, 1, 0); u.tinted = { value: 1 }; } } }); galaxia.live.wake(); };
  window.starsIn = async (png) => {
    const i = await createImageBitmap(new Blob([Uint8Array.from(atob(png), (x) => x.charCodeAt(0))])), W = i.width, H = i.height, c = document.createElement("canvas"); c.width = W; c.height = H; const g = c.getContext("2d", { willReadFrequently: true }); g.drawImage(i, 0, 0);
    const d = g.getImageData(0, 0, W, H).data, green = new Uint8Array(W * H), spots = [];
    for (let k = 0; k < W * H; k++) green[k] = d[4 * k + 1] > 1.8 * Math.max(d[4 * k], d[4 * k + 2]) + 10 ? 1 : 0;
    for (let k = 0; k < W * H; k++) if (green[k]) {
      const todo = [k]; let n = 0, l = W, r = 0, t = H, b = 0; green[k] = 0;
      while (todo.length) { const at = todo.pop(), x = at % W, y = (at - x) / W; n++; l = Math.min(l, x); r = Math.max(r, x); t = Math.min(t, y); b = Math.max(b, y); for (let v = -2; v <= 2; v++) for (let u = -2; u <= 2; u++) { const q = at + v * W + u; if (x + u >= 0 && x + u < W && green[q]) { green[q] = 0; todo.push(q); } } }
      if (n > 3) spots.push({ x: l, y: t, w: r - l + 1, h: b - t + 1 });
    }
    const stage = document.querySelector(".space3d").getBoundingClientRect(), seen = (n) => n.checkVisibility() && (!n.matches(".label") || n.style.opacity === "1");
    const things = [...document.querySelectorAll(".labels3d .label, .travel, .bar")].filter(seen).map((n) => [n.textContent.trim().slice(0, 20), n.getBoundingClientRect()]);
    for (const { id, name } of galaxia.get().plan.planets) { const s = galaxia.screen("p:" + id), r = s.r * (name === "Saturno" ? 1.6 : 1); things.push([id, { x: stage.x + s.x - r, y: stage.y + s.y - r, right: stage.x + s.x + r, bottom: stage.y + s.y + r }]); }
    spots.forEach((s) => { s.over = things.filter(([, b]) => inside(s, b)).map(([t]) => t); if (s.x <= stage.left || s.y <= stage.top || s.x + s.w >= stage.right || s.y + s.h >= stage.bottom) s.over.push("the edge"); });
    return spots;
  };
})()`;
/** How large each star should be seen, and the ones that a moon is passing in front of, which is allowed. */
const EXPECTED = `galaxia.get().scene.stars.map(({ id }) => { let o; galaxia.scene.traverse((x) => { if (x.userData.star === id) o = x; }); const box = document.querySelector(".space canvas").getBoundingClientRect(), p = o.getWorldPosition(o.position.clone()), far = p.distanceTo(galaxia.camera.position), r = o.scale.x / far * box.height / 2 / Math.tan(galaxia.camera.fov * Math.PI / 360), q = p.clone().project(galaxia.camera), x = box.x + (q.x + 1) / 2 * box.width, y = box.y + (1 - q.y) / 2 * box.height;
  return { id, r, x, y, at: [q.x * box.width / 2, q.y * box.height / 2, box.width, box.height], moon: [...galaxia.get().plan.moons].some((m) => { const s = galaxia.screen("w:" + m.id); return Math.hypot(box.x + s.x - x, box.y + s.y - y) < s.r * 2.2 + r; }) }; })`;
const starsSeen = async (page, where) => {
  await page.js(STARS);
  // Until nothing glides any more; and again when a moon was just passing.
  for (let left = 12; ; left--) {
    await page.js("tint()"); await page.turns(3);
    const want = await page.js(EXPECTED), spots = await page.js(`starsIn(${JSON.stringify((await page.call("Page.captureScreenshot", { format: "png" })).result.data)})`);
    const whole = spots.filter((s) => want.some((w) => s.w > w.r * 1.3 && s.h > w.r * 1.3)), bad = spots.filter((s) => s.over.length);
    if (want.some((w) => w.moon) && left && whole.length < want.length) { await pause(400); continue; }
    ok(whole.length === want.length, `${where}: ${whole.length} of ${want.length} stars are seen whole (${JSON.stringify(want.map((w) => [w.id, Math.round(w.x), Math.round(w.y)]))})`);
    ok(!bad.length, `${where}: a star is under ${JSON.stringify(bad)}`);
    return want;
  }
};

test("14. a worker is closed: a ship picks it up, and once at home its star lights up", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  const film = await flight(page, sky(CREW.filter((w) => w.slug !== "dark-theme"), { closed: [{ slug: "dark-theme", project: "lumen-ui", closed_at: iso(0) }] })), air = film.filter((f) => f.ships.length);
  ok(far(air[0].ships[0].at) < HOME && far(air.at(-1).ships[0].at) < HOME, "it leaves Central and goes back");
  const last = film.filter((f) => f.moons["dark-theme"]).at(-1), near = far(last.moons["dark-theme"], last.ships[0]?.at);
  ok(last.t > 1 && near < 1.5, `its moon waits for the ship and gets into it (seen until ${last.t.toFixed(1)} s, ${near.toFixed(1)} away)`);
  const lit = film.find((f) => f.stars["dark-theme"]), home = air.at(-1).t;
  ok(lit && lit.t >= home - 0.1, `its star waits for the ship to be home (${lit?.t.toFixed(1)} and ${home.toFixed(1)} s)`);
  ok(far(lit.stars["dark-theme"], air.at(-1).ships[0].at) < 1.5, `its star comes out of the ship (${far(lit.stars["dark-theme"], air.at(-1).ships[0].at).toFixed(1)} away)`);
  await page.until("!galaxia.get().gone.size", "it is no longer there"); await page.calm();
  same(await page.js(`(() => { let stars = 0, moons = 0; galaxia.scene.traverse((o) => { if (o.userData.star && o.visible) stars++; if (o.userData.moon) moons++; }); return [stars, moons]; })()`), [1, 3], "stars, and moons left in the scene");
  // It stays in sight, and not only while it passes.
  await page.steady(`${EXPECTED}.map((s) => [Math.round(s.x), Math.round(s.y)])`, "the star"); const [there] = await starsSeen(page, "once in its place"); await pause(NOTHING * 2); const [later] = await starsSeen(page, "later");
  ok(Math.hypot(later.x - there.x, later.y - there.y) < 1.5, "it stays there");
  clean(page); await page.close();
});

const closedToday = (n) => Array.from({ length: n }, (_, i) => ({ slug: `done-${i}`, project: "atlas-api", closed_at: iso((n - i) / 3600) }));
const TWELVE = [...PROJECTS, "quiet-river", "blue-door", "long-way-home", "kit"];
test("14b. every task closed today is seen as a whole star in the whole map, and stays where it is when others come", async () => {
  // A few of each: how many projects, and how many closed. The rest of the combinations are in place.test.mjs, without a browser.
  for (const [size, n, all] of [[[1600, 900], 3, [1, 2, 9]], [[2560, 1330], 1, [1, 5]], [[1231, 1371], 8, [1, 9]], [[840, 1371], 12, [1, 30]], [[1412, 2492], 8, [1, 30]]]) {
    // From one that asks for something to a full map, with moons that stand still and texts that belong to them.
    const projects = TWELVE.slice(0, n), states = ["working", "needs", "review", "working", "stopped", "working", "error"], few = CREW.filter((w) => projects.includes(w.project)).map((w) => (w.slug === "login-flow" ? { ...w, state: "needs", ask: "permission" } : w));
    const crew = n < 8 ? few : Array.from({ length: 2 * n }, (_, i) => ({ slug: `task-${i}`, project: projects[(i * 5) % n], state: states[i % 7], ask: "permission", message: "Quiere borrar una carpeta" }));
    send(sky(crew, { projects, closed: closedToday(1) }));
    const page = await open(gpu, `${LIVE}?debug`, { before: PREFER, size }); await page.ready(); let was = [];
    for (const many of all) {
      const where = `${size.join("x")}, ${n} projects and ${many} closed`;
      if (many > 1) await page.send(sky(crew, { projects, closed: closedToday(30).slice(0, many) }));
      await page.calm(); await page.steady(`${EXPECTED}.map((s) => [Math.round(s.x), Math.round(s.y)])`, `${where}: the stars`);
      const now = await starsSeen(page, where);
      // The header may take another row with a larger number, and leave a bit less for the sky: a star keeps its part of it.
      for (const w of was) { const { at } = now.find((x) => x.id === w.id), jump = Math.hypot(at[0] - w.at[0] * at[2] / w.at[2], at[1] - w.at[1] * at[3] / w.at[3]); ok(jump < 1.5, `${where}: ${w.id} jumped ${jump.toFixed(0)} pixels when others came`); }
      was = now;
    }
    clean(page); await page.close();
  }
});

// The one that something happens to has others around its planet, on both sides of it: so it matters to which moon the ship goes.
const TEAM = [...CREW, { slug: "icon-set", project: "lumen-ui" }, { slug: "type-scale", project: "lumen-ui" }, { slug: "motion-kit", project: "lumen-ui" }], MATES = ["dark-theme", "icon-set", "type-scale", "motion-kit"];
const near = (all) => Object.entries(all).map(([id, d]) => `${id} ${d.toFixed(1)}`).join(", ");
test("15. a worker finishes: a ship brings its report and stays beside Central, with its text", async () => {
  send(sky(TEAM));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  const film = await flight(page, sky(TEAM.map((w) => (w.slug === "dark-theme" ? { ...w, state: "review" } : w)))), air = film.filter((f) => f.ships.length);
  const from = Object.fromEntries(MATES.map((id) => [id, far(air[0].ships[0].at, air[0].moons[id])])), others = MATES.filter((id) => id !== "dark-theme").map((id) => from[id]);
  ok(from["dark-theme"] < 1.5 && Math.min(...others) > 3, `it leaves from the moon that finished, and not from another one of its planet (away: ${near(from)})`);
  ok(air.every((f) => !f.dock && !f.text), "nobody waits beside Central while the report is on its way");
  const dock = film.at(-1).dock; ok(dock && far(dock, air.at(-1).ships[0].at) < 1, "it stays where it landed");
  await page.until(`document.querySelector(".labels3d .dock-label").style.opacity === "1"`, "its text"); same(await page.js(`document.querySelector(".labels3d .dock-label").textContent`), "terminó", "the text");
  // Central closes that one just when another one finishes: somebody goes on waiting there all the time.
  const next = await flight(page, sky(TEAM.filter((w) => w.slug !== "dark-theme").map((w) => (w.slug === "login-flow" ? { ...w, state: "review" } : w))));
  ok(next.every((f) => f.dock && f.text), "the one that was there does not go away meanwhile");
  clean(page); await page.close();
});

test("16. a worker that had stopped goes back to work: a ship takes the order there", async () => {
  const stopped = TEAM.map((w) => (w.slug === "dark-theme" ? { ...w, state: "stopped" } : w)); send(sky(stopped));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  const film = await flight(page, sky(TEAM)), air = film.filter((f) => f.ships.length), close = Object.fromEntries(MATES.map((id) => [id, Math.min(...air.map((f) => far(f.ships[0].at, f.moons[id])))]));
  ok(far(air[0].ships[0].at) < HOME && far(air.at(-1).ships[0].at) < HOME, "it leaves Central and goes back");
  ok(close["dark-theme"] < 3 && MATES.every((id) => close["dark-theme"] <= close[id]), `it gets to its moon, and not to another one of its planet (away: ${near(close)})`);
  ok(film.every((f) => f.moons["dark-theme"]) && !film.at(-1).dock, "the moon is always there, and nobody stays beside Central");
  clean(page); await page.close();
});

test("17. a worker that needs you is golden at once, without waiting for any ship", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  // Two new ones arrive together: one is at work, and the other one already asks for something.
  const fresh = (state) => sky([...CREW, { slug: "csv-import", project: "paper-trail", state }, { slug: "pdf-export", project: "paper-trail", state: "needs", ask: "permission" }]);
  const gold = (id) => `(() => { let hit = null; galaxia.scene.traverse((o) => { if (o.userData.moon === "${id}" && o.visible) o.traverse((x) => { const u = x.material?.uniforms; if (u?.uSign && u.uSign.value === 1 && u.uShow.value > 0.5) hit = "#" + u.uColor.value.getHexString("srgb-linear"); }); }); return hit === "#f6c177"; })()`;
  await page.js(`${WATCH} watch()`); send(fresh("working"));
  await page.until(gold("pdf-export"), "the golden moon with its sign"); const now = await page.js("film.at(-1)");
  ok(!now.moons["csv-import"], "the other one is still waiting for its ship"); ok(now.t < 1.5, `golden after ${now.t.toFixed(1)} s`);
  // And the one that was waiting asks for something too, with its ship still in the air.
  await page.until("film.at(-1).ships.length", "its ship"); send(fresh("needs")); await page.until(gold("csv-import"), "golden too");
  const [then, came] = await page.js(`[film.at(-1), film.filter((f) => f.moons["csv-import"]).length < film.length]`);
  ok(then.ships.length && came, "before its ship is back");
  ok(far(then.moons["csv-import"], await page.js(`galaxia.body("w:csv-import").base.toArray()`)) < 0.5, "and in its place");
  clean(page); await page.close();
});

test("18. five projects change at once: three ships fly, and the rest shows up without one", async () => {
  const five = PROJECTS.slice(0, 5); send(sky([], { projects: five }));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  const film = await flight(page, sky(five.map((project) => ({ slug: `new-${project}`, project })), { projects: five })), first = (id) => film.find((f) => f.moons[id]);
  same(Math.max(...film.map((f) => f.ships.length)), 3, "ships at once"); same(new Set(film.flatMap((f) => f.ships.map((x) => x.id))).size, 3, "ships in all");
  const moons = five.map((p) => { const seen = first(`new-${p}`); return { t: seen?.t, ship: !!seen && seen.ships.some((x) => far(x.at, seen.moons[`new-${p}`]) < 3) }; });
  same(moons.filter((m) => m.ship && m.t > 1).length, 3, `moons that came in a ship: ${JSON.stringify(moons)}`); same(moons.filter((m) => !m.ship && m.t < 1).length, 2, `moons that came without one: ${JSON.stringify(moons)}`);
  same(Object.keys(film.at(-1).moons).length, 5, "moons at the end");
  clean(page); await page.close();
});

test("19. on opening the map, and when the connection comes back, no ship flies: it shows how things are", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.until("window.galaxia", "the 3D"); await page.js(`${WATCH} watch()`); await page.ready();
  await page.until("film.at(-1).t > 2.5", "time for a ship to be on its way"); same(await page.js("film.filter((f) => f.ships.length).length"), 0, "ships on opening it");
  state = sky([...CREW.slice(1, 3), { slug: "csv-import", project: "paper-trail" }]); await page.js("void (film.length = 0)"); streams.forEach((s) => s.end()); // the server goes away, and is there again with other workers
  await page.until(`document.querySelector(".totals .st-working b").textContent === "3" && film.at(-1).moons["csv-import"]`, "the new state"); await pause(NOTHING * 2);
  same(await page.js("film.filter((f) => f.ships.length).length"), 0, "ships when it comes back");
  same(await page.js(`Object.keys(film.at(-1).moons).sort()`), ["csv-import", "login-flow", "rate-limit"], "moons");
  // The same instrument, with something that does happen.
  const film = await flight(page, sky(CREW.slice(1, 3))); ok(film.some((f) => f.ships.length), "a ship flies for what happens later");
  clean(page); await page.close();
});

test("19b. what happens while nobody sees the sky brings no ships later", async () => {
  const designs = [{ id: "login-nuevo", project: "lumen-ui", brief: "Uno", artboards: [{ file: "a.html", title: "Una", width: 800, height: 600, version: 1 }], requests: [] }];
  const HIDE = (on) => `${on ? `Object.defineProperty(document, "hidden", { configurable: true, get: () => true })` : "delete document.hidden"}; document.dispatchEvent(new Event("visibilitychange"))`;
  for (const [what, away, back, news = true] of [
    ["the list", (page) => page.size(600, 900), (page) => page.size(1600, 900)], ["the designs", (page) => page.click(".to-designer"), (page) => page.key("Escape")],
    ["a hidden window", (page) => page.js(HIDE(true)), (page) => page.js(HIDE(false))], ["a hidden window, with nothing new", (page) => page.js(HIDE(true)), (page) => page.js(HIDE(false)), false],
  ]) {
    send(sky(CREW, { designs }));
    const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
    // One is on its way with a moon when nobody looks any more, and then somebody else arrives and another one leaves.
    await page.js(`${WATCH} watch()`); send(sky([...CREW, { slug: "csv-import", project: "paper-trail" }], { designs })); await page.until("film.at(-1).ships.length", `${what}: a ship flies`);
    await away(page); if (news) send(sky([...CREW.slice(1), { slug: "csv-import", project: "paper-trail" }, { slug: "pdf-export", project: "night-bus" }], { designs })); await page.until(`document.querySelector(".totals .st-working b").textContent === "5"`, `${what}: the new state`); await page.turns(4);
    await page.js("void (film.length = 0)"); await back(page); await page.moves(); await page.js("void (film.length = 0)"); await pause(NOTHING * 2);
    const film = await page.js("(cancelAnimationFrame(filming), film)");
    same(film.filter((f) => f.ships.length).length, 0, `${what}: ships that come late`);
    same([Object.keys(film[0].moons).sort(), Object.keys(film.at(-1).moons).length], [["csv-import", "dark-theme", "login-flow", ...(news ? ["pdf-export"] : []), "rate-limit", ...(news ? [] : ["search-index"])], 5], `${what}: who is there from the first moment`);
    clean(page); await page.close();
  }
});

test("20. a moon that passes under the text of another one leaves it readable", async () => {
  const page = await open(gpu, `${DEMO}?debug&proyectos=3&workers=2&reparto=uno&estados=working,needs`, { before: PREFER, size: [2560, 1330] }); await page.ready();
  await page.click('.filter [data-filter="vesapa-galaxy"]'); await page.rest(); await page.calm();
  await page.until(`document.querySelector('.labels3d [data-open="aviso-al-padre"]').style.opacity === "1"`, "its text");
  await page.js(`galaxia.live.hover = "nobody"`); await page.steady(`galaxia.pos("w:cierre-lideres").toArray()`, "the sky, stopped as under the pointer"); // so that only what the test moves is moving
  // The letters are taken away, and the other texts with them, so that what is seen in their place is only what they are read against.
  await page.js(`(() => {
    const label = document.querySelector('.labels3d [data-open="aviso-al-padre"]'), lines = [".slug", ".l-state"].map((q) => label.querySelector(q)), inks = lines.map((n) => getComputedStyle(n).color.match(/[\\d.]+/g).slice(0, 3).map(Number));
    document.head.append(Object.assign(document.createElement("style"), { textContent: '[data-open="aviso-al-padre"] * { color: transparent !important; text-shadow: none !important; } [data-open="aviso-al-padre"] .mark-box { opacity: 0; } .labels3d .label:not([data-open="aviso-al-padre"]) { visibility: hidden; }' }));
    const light = (c) => { const [r, g, b] = c.map((v) => { v /= 255; return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; }); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
    window.boxes = () => lines.map((n) => { const b = n.getBoundingClientRect(); return [b.x, b.y, b.width, b.height]; });
    window.under = () => { const s = galaxia.screen("w:cierre-lideres"), b = document.querySelector(".space canvas").getBoundingClientRect(), t = label.getBoundingClientRect(), x = b.x + s.x, y = b.y + s.y; return Math.hypot(x - Math.max(t.left, Math.min(x, t.right)), y - Math.max(t.top, Math.min(y, t.bottom))) < s.r - 6; };
    window.contrast = async (png, at) => { // the worst of both lines, without counting the odd star behind
      const i = new Image(); i.src = "data:image/png;base64," + png; await i.decode(); const c = document.createElement("canvas"); c.width = i.width; c.height = i.height; const g = c.getContext("2d", { willReadFrequently: true }); g.drawImage(i, 0, 0);
      return Math.min(...at.map((b, n) => { const d = g.getImageData(...b.map(Math.round)).data, all = []; for (let k = 0; k < d.length; k += 4) all.push(light([d[k], d[k + 1], d[k + 2]])); return (light(inks[n]) + 0.05) / (all.sort((x, y) => x - y)[Math.floor(all.length * 0.98)] + 0.05); }));
    };
    // Holds the other moon at a place of the window, with that radius. It does not glide back meanwhile.
    window.hold = (place, size) => {
      const b = galaxia.body("w:cierre-lideres"), s = galaxia.screen(b.key), box = document.querySelector(".space canvas").getBoundingClientRect(), [x, y] = place(), p = b.pos.clone().project(galaxia.camera);
      b.off.multiplyScalar = () => b.off; p.x = (x - box.x) / box.width * 2 - 1; p.y = 1 - (y - box.y) / box.height * 2; p.unproject(galaxia.camera).sub(b.pos); b.off.add(p); b.pos.add(p); if (size) { b.r *= size / s.r; s.r = size; }
      window.there = Math.hypot(box.x + s.x - x, box.y + s.y - y) < 2; window.held = requestAnimationFrame(() => hold(place, size));
    };
    // Under the end of the text that is far from its own moon, and only a little: 20 pixels.
    window.tip = () => { const t = label.getBoundingClientRect(), own = galaxia.screen("w:aviso-al-padre").x, r = galaxia.screen("w:cierre-lideres").r - 20; return [t.left > own ? t.right + r : t.left - r, (t.top + t.bottom) / 2]; };
  })()`);
  const read = async () => { const [at, under] = await page.js("[boxes(), under()]"), png = (await page.call("Page.captureScreenshot", { format: "png" })).result.data; return { under, contrast: await page.js(`contrast(${JSON.stringify(png)}, ${JSON.stringify(at)})`) }; };
  await page.steady("boxes()[0].map(Math.round)", "the text"); const free = await read(); ok(!free.under && free.contrast > 4, `the test itself: ${JSON.stringify(free)}`);
  // One that stays under an end of the text: the text goes to another side, so both are seen.
  await page.js("(() => { const at = tip(); hold(() => at); })()"); await page.until("there", "the moon is where the text was"); await page.until("!under()", "the text goes to another side");
  const aside = await page.steady("boxes()[0].map(Math.round)", "the text") && await read();
  // One so large, all around its own moon, that no side is free: who needs the user keeps its text there.
  const [x, y] = await page.spot("w:aviso-al-padre");
  await page.js(`cancelAnimationFrame(held); hold(() => [${x}, ${y}], 420)`); await page.until("under()", "it is under the text"); await page.steady("boxes()[0].map(Math.round)", "the text"); await page.turns(20);
  const over = await read(), detail = `contrast ${free.contrast.toFixed(1)} on the empty sky, ${aside.contrast.toFixed(1)} beside a moon and ${over.contrast.toFixed(1)} over one`;
  same([aside.under, over.under], [false, true], "whether it is under the text");
  ok(Math.min(aside.contrast, over.contrast) > free.contrast * 0.85, detail);
  clean(page); await page.close();
  return detail;
});

test("going from one sky to the other many times leaves nothing behind", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`); let most = 0;
  for (let i = 0; i < 24; i++) { await page.click('.dims [data-view="3d"]'); if (i % 3) await page.until(i % 3 > 1 ? `document.querySelector(".space.ready")` : `document.querySelector(".space3d canvas")`, "the 3D"); /* or not even that: it leaves halfway */ most = Math.max(most, await page.js("probe.alive()")); await page.click('.dims [data-view="2d"]'); }
  await page.until("probe.alive() === 0", "the last one leaves the graphics card");
  same([most <= 1, await page.js("probe.alive()"), await page.js(`document.querySelectorAll(".space3d").length`)], [true, 0, 0], `contexts at once (${most}), contexts and boxes at the end`);
  ok(await page.js(`probe.contexts.length`) > 20, "it really opened them");
  clean(page); await page.close();
});

test("workers that come and go all day leave nothing in the graphics card", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  const count = `(() => { let n = 0; galaxia.scene.traverse(() => n++); return n; })()`, crew = await page.steady(count, "the scene");
  const day = async (from) => { for (let i = from; i < from + 12; i++) { await page.send(sky([...CREW, { slug: `day-${i}`, project: "paper-trail" }, { slug: `check-${i}`, project: "lumen-ui", reviews: "dark-theme", steps: [i % 6, 6] }, { slug: `ask-${i}`, project: PROJECTS[i % 5], state: "needs" }])); await page.moves(); } await page.send(sky(CREW)); await page.until(`${count} === ${crew}`, "they leave the scene"); return page.steady("probe.held", "what is kept"); };
  const first = await day(0); await day(12);
  same(await day(24), first, "buffers, programs and textures after two more rounds");
  clean(page); await page.close();
});

test("a planet, a moon and a project of the header lead there; Escape and the arrows", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  const [x, y, r] = await page.spot("p:lumen-ui"); await page.tap(x, y - r * 0.5); same(await page.place(), "planet:lumen-ui", "click on a planet"); await page.rest();
  same(await page.js(`document.querySelector('.filter [aria-pressed="true"]').textContent`), "lumen-ui", "the header follows");
  await page.click(".where-back"); same(await page.place(), "overview", "the button Volver"); await page.rest();
  await page.click('.filter [data-filter="atlas-api"]'); same(await page.place(), "planet:atlas-api", "a project of the header"); await page.rest();
  // The sky stops under the pointer, so that a moon can be clicked.
  await page.until(`document.querySelector('.labels3d [data-open="login-flow"]').style.opacity === "1"`, "its label");
  for (let i = 0; i < 40 && (await page.js("galaxia.live.hover")) !== "w:login-flow"; i++) { const [mx, my] = await page.spot("w:login-flow"); await page.mouse("mouseMoved", mx, my, { button: "none" }); await page.turns(2); }
  const now = await page.steady(`(() => { const s = galaxia.screen("w:login-flow"); return [Math.round(s.x), Math.round(s.y)]; })()`, "the moon under the pointer"), top = await page.js(`document.querySelector(".space canvas").getBoundingClientRect().top`);
  await page.tap(now[0], now[1] + top);
  same([await page.place(), await page.detail()], ["moon:login-flow", "login-flow"], "click on a moon"); await page.rest();
  ok(await page.js(`!!document.querySelector(".panel [data-open-terminal]")`), "with the button of the terminal");
  await page.click(".help"); await page.key("Escape"); same([await page.js(`document.querySelector(".legend").hidden`), await page.place()], [true, "moon:login-flow"], "Escape closes the help first");
  await page.key("Escape"); same([await page.place(), await page.detail()], ["planet:atlas-api", null], "then goes to the planet");
  await page.key("Escape"); await page.key("Escape"); same(await page.place(), "overview", "and to the whole map");
  await page.key("ArrowRight"); same(await page.place(), "planet:atlas-api", "right"); await page.key("ArrowLeft"); same(await page.place(), "planet:field-notes", "left");
  await page.js(`document.querySelector(".filter-select").style.display = "block"; document.querySelector(".filter-select select").focus()`); await page.key("ArrowRight");
  same(await page.place(), "planet:field-notes", "with the focus on a field the arrows are for the field");
  await page.click('.filter [data-filter=""]'); same(await page.place(), "overview", "Todos"); await page.rest();
  await page.click('.totals [data-jump="working"]'); const one = await page.detail(); await page.rest(); await page.click('.totals [data-jump="working"]'); const two = await page.detail();
  ok(one && two && one !== two, "a total goes to the next worker each time");
  await page.click(".panel [data-close]"); ok((await page.place()).startsWith("planet:") && (await page.detail()) === null, "closing the detail goes up to the planet");
  clean(page); await page.close();
});

test("a new state that only changes texts or steps changes them in place", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  await page.click('.filter [data-filter="lumen-ui"]'); await page.rest(); const camera = await page.steady(CAMERA, "the camera");
  await page.js(`window.was = { label: document.querySelector('.labels3d [data-open="dark-theme"]'), count: 0, plan: JSON.stringify(galaxia.get().plan.planets) }; galaxia.scene.traverse(() => was.count++)`);
  await page.send(sky(CREW.map((w) => (w.slug === "dark-theme" ? { ...w, steps: [5, 5], message: "Otra cosa" } : w))));
  await page.until(`document.querySelector('.labels3d [data-open="dark-theme"] .num').textContent === "5/5"`, "the new step"); await pause(NOTHING);
  same(await page.js(`(() => { let n = 0; galaxia.scene.traverse(() => n++); return [n === was.count, was.label === document.querySelector('.labels3d [data-open="dark-theme"]'), was.plan === JSON.stringify(galaxia.get().plan.planets)]; })()`), [true, true, true], "scene, label and places");
  same(await page.camera(), camera, "camera");
  clean(page); await page.close();
});

test("names with signs of HTML read as they were written, and insert nothing", async () => {
  send(sky([{ slug: "<b>hola</b>", alias: "a & b", project: "x <i>y</i> & z", state: "needs", ask: "question", message: '"><img src=x onerror=alert(1)> &amp;' }, { slug: "other", project: "x <i>y</i> & z" }], { projects: ["x <i>y</i> & z"], centrals: [{ state: "<u>raro</u>", order: { text: "1 < 2 && 3 > 2", at: iso(1) } }] }));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  await page.click(".filter button:nth-child(2)"); await page.rest(); await page.until(`document.querySelector(".labels3d .worker")?.style.opacity === "1"`, "its label");
  same(await page.js(`[".worker .slug", ".worker .alias", ".worker .l-reason", ".planet .p-name", ".c-state", ".c-order"].map((q) => document.querySelector(".labels3d " + q).textContent)`),
    ["<b>hola</b>", "a & b", '"><img src=x onerror=alert(1)> &amp;', "x <i>y</i> & z", "<u>raro</u>", "“1 < 2 && 3 > 2”"], "texts of the sky");
  same(await page.js(`document.querySelector(".where").textContent`), " VolverGalaxiax <i>y</i> & z Saturno", "where you are");
  same(await page.js(`document.querySelectorAll(".space3d :is(b, u, img)").length`), 0, "tags that came from a name");
  clean(page); await page.close();
});

test("Central closed, a sky without projects, and a worker without a project", async () => {
  send({ centrals: [], projects: [], workers: [], closed: [] });
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  same(await page.js(`[document.querySelector(".labels3d .c-state").textContent, galaxia.get().plan.planets.length, !!document.querySelector(".travel")]`), ["no está abierta", 0, false], "only the star");
  await page.send(sky([{ slug: "loose", project: "" }], { projects: [] })); await page.until(`document.querySelector(".totals .st-working b")?.textContent === "1"`, "it counts in the totals");
  await page.click(".totals .st-working"); same([await page.detail(), await page.place()], ["loose", "overview"], "its detail opens");
  await page.key("Escape"); same(await page.detail(), null, "and closes");
  clean(page); await page.close();
});

test("a worker behind +3 más opens its detail at its planet", async () => {
  send(sky(Array.from({ length: 8 }, (_, i) => ({ slug: `w${i}`, project: "atlas-api", state: i > 6 ? "stopped" : "working" }))));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  await page.click(".totals .st-stopped"); same([await page.place(), await page.detail()], ["planet:atlas-api", "w7"], "place and detail");
  await page.key("Escape"); same([await page.place(), await page.detail()], ["planet:atlas-api", null], "Escape closes the detail");
  await page.key("Escape"); same(await page.place(), "overview", "and then goes up");
  clean(page); await page.close();
});

test("the mark of a design under its planet opens the designs", async () => {
  const page = await open(gpu, `${DEMO}?debug&proyectos=3&workers=2&disenos=2`, { before: PREFER }); await page.ready();
  await page.click('.labels3d [data-design="login-nuevo"]');
  ok(await page.js(`!document.querySelector(".dv").hidden`), "the view of the designs"); same(await page.place(), "overview", "and the camera stays");
  clean(page); await page.close();
});

test("with less motion nothing is animated, and each state shows in its place", async () => {
  send(sky(CREW));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER, still: true }); await page.ready(); await page.steady("probe.draws", "the drawing");
  same(await page.during("draws", NOTHING), 0, "drawings while nothing changes");
  await page.click('.filter [data-filter="lumen-ui"]'); await page.rest(); const camera = await page.camera(); await pause(NOTHING); same(await page.camera(), camera, "it arrives without flying");
  await page.send(sky(CREW.map((w) => (w.slug === "dark-theme" ? { ...w, state: "needs", ask: "permission" } : w))));
  await page.until(`document.querySelector('.labels3d .st-needs[data-open="dark-theme"]')?.style.opacity === "1"`, "the new state"); await page.steady("probe.draws", "the drawing");
  same(await page.during("draws", NOTHING), 0, "drawings after it");
  await page.js(`${WATCH} watch()`); await page.send(sky([...CREW.slice(1), { slug: "csv-import", project: "paper-trail" }])); await page.until(`film.at(-1).moons["csv-import"]`, "the new moon"); await page.steady("probe.draws", "the drawing");
  same(await page.js(`[film.filter((f) => f.ships.length).length, !!film.at(-1).moons["search-index"]]`), [0, false], "ships, and the moon that is gone");
  clean(page); await page.close();
});

test("the button fits in the header, also in the compact map and in a narrow window", async () => {
  for (const [w, h] of [[1231, 680], [840, 1371], [696, 1240], [1600, 900], [1920, 1000]]) for (const before of ["", PREFER]) for (const q of ["proyectos=8&workers=8&reparto=todos&alerta=1", "proyectos=12&workers=0", "proyectos=12&workers=20&reparto=todos"]) {
    const page = await open(gpu, `${DEMO}?debug&${q}`, { size: [w, h], before }); if (before) await page.ready();
    const [bar, room, rows, bare, wide, edge] = await page.js(`(() => {
      const b = document.querySelector(".bar"), d = document.querySelector(".dims"), r = [...document.querySelectorAll(".dims, .help")].map((n) => n.getBoundingClientRect().right), now = [b.scrollWidth, b.clientWidth, b.offsetHeight];
      d.style.display = "none"; const bare = [b.offsetHeight, b.scrollWidth]; d.style.display = ""; return [...now, ...bare, Math.max(...r)];
    })()`), where = `${w}x${h} ${before ? "3D" : "2D"} ${q}`;
    ok(bar <= Math.max(room, wide) && edge <= w, `${where}: ${bar} of ${room} (${wide} without it), up to ${edge}`);
    same(rows, bare, `${where}: height with the button, and without it`);
    await page.close();
  }
});

test("the header of the 3D is the one of the 2D, with the same window and the same data", async () => {
  const names = [...PROJECTS, "quiet-river", "blue-door", "long-way-home", "kit"], closed = ["one", "two", "three"].map((slug) => ({ slug, project: names[0], closed_at: iso(0) }));
  const design = { id: "login-nuevo", project: names[0], brief: "Uno", artboards: [{ file: "a.html", title: "Una", width: 800, height: 600, version: 1 }], requests: [] };
  const crew = (projects, workers, states, designs = []) => sky(Array.from({ length: workers }, (_, i) => ({ slug: `task-${i}`, project: names[i % projects], state: states[i] || "working" })), { projects: names.slice(0, projects), closed, designs });
  const some = ["needs", "review"], every = ["needs", "error", "review", "stopped"];
  const DATA = [[3, 4, some, ["1 te necesita", "2 trabajando", "1 terminó"]], [8, 20, some, ["1 te necesita", "18 trabajando", "1 terminó"]], [12, 6, some, ["1 te necesita", "4 trabajando", "1 terminó"]],
    [5, 6, every, ["1 te necesita", "1 con error", "2 trabajando", "1 terminó", "1 frenó sin avisar"]], // in a narrow window the 2D takes three rows for these
    [3, 4, some, ["1 te necesita", "2 trabajando", "1 terminó"], [design]]];
  // Every part that is seen, with its place. Of the button 2D/3D it only counts that it is there: each view offers the other one.
  const look = (page) => page.js(`(() => {
    const seen = (n) => n.checkVisibility() && n.offsetWidth > 0, bar = document.querySelector(".bar"), app = document.querySelector(".app");
    const parts = [...bar.querySelectorAll(".brand, .total, .filter button, .filter-select select, .to-designer, .help, .dims")].filter(seen).map((n) => {
      const b = n.getBoundingClientRect();
      return n.matches(".dims") ? ["2D/3D"] : [n.matches("select") ? "select of " + n.options.length : n.textContent.trim().replace(/\\s+/g, " "), ...[b.x, b.y, b.width, b.height].map(Math.round)];
    });
    return { compact: app.classList.contains("mini") || app.dataset.mode === "small", height: bar.offsetHeight, parts };
  })()`);
  const two = await open(gpu, `${LIVE}?debug`), three = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await three.ready(); let compact = 0, tallest = 0;
  for (const [w, h] of [[700, 1240], [840, 1371], [900, 1371], [901, 1371], [1231, 680], [1600, 900]]) for (const [projects, workers, states, totals, designs = []] of DATA) {
    const where = `${w}x${h}, ${projects} projects, ${workers} workers and ${designs.length} designs`;
    send(crew(projects, workers, states, designs));
    const [flat, deep] = await Promise.all([two, three].map(async (page) => {
      await page.size(w, h);
      await page.until(`document.querySelectorAll(".filter button").length === ${projects + 1} && document.querySelector(".totals .st-working b").textContent === "${workers - states.length}" && document.querySelectorAll(".to-designer").length === ${designs.length}`, "the new state"); await page.turns(3);
      return look(page);
    }));
    same([await two.in3d(), await three.in3d()], [false, true], `${where}: which one is in 3D`);
    // With no room for its drawing the 2D also makes its header smaller. The 3D does not need to: it may show the whole one.
    const all = ["Galaxia", ...totals, "3 cerradas hoy", "Todos", ...names.slice(0, projects), "2D/3D", ...designs.map(() => "Designer 1"), "?"], text = (x) => x.parts.map(([t]) => t);
    if (flat.compact) { compact++; if (JSON.stringify(deep.parts) !== JSON.stringify(flat.parts)) same(text(deep), all, `${where}: neither the header of the 2D nor the whole one`); continue; }
    same(text(flat), all, `${where}: the header of the 2D`);
    same(deep.parts, flat.parts, `${where}: the header of the 3D`); same(deep.height, flat.height, `${where}: its height`); tallest = Math.max(tallest, flat.height);
  }
  ok(compact > 2 && compact < 16 && tallest > 110, `both headers of the 2D were compared, also with three rows (${compact} of 30 compact, up to ${tallest} high)`);
  for (const page of [two, three]) { clean(page); await page.close(); }
  return `${compact} of 30 compact in 2D, up to ${tallest} high`;
});

test("however many need the user, no text of the sky is over another", async () => {
  for (const q of ["proyectos=12&workers=40&lider=1&verificador=1&pasos=1&alerta=1", "proyectos=8&workers=20&reparto=todos&disenos=4&alerta=1", "escenario=necesitan", "proyectos=3&workers=12&alerta=1"]) for (const size of [[1600, 900], [2560, 1330], [840, 1371]]) {
    const page = await open(gpu, `${DEMO}?debug&${q}`, { before: PREFER, size }); await page.ready(); await page.calm();
    // A text that changes sides may cross another one for up to 0.2 s: what counts is the ones that stay like that.
    const [over, texts] = await page.js(`new Promise((done) => {
      const from = performance.now(), since = new Map(), bad = new Set(); let n = 0;
      const look = () => {
        const t = performance.now(), all = [...document.querySelectorAll(".labels3d .label")].filter((x) => x.style.opacity === "1").map((x) => ({ name: x.textContent.slice(0, 24), b: x.getBoundingClientRect() })), now = new Set(); n = all.length;
        all.forEach((a, i) => all.slice(i + 1).forEach((c) => { if (Math.min(a.b.right, c.b.right) - Math.max(a.b.left, c.b.left) > 6 && Math.min(a.b.bottom, c.b.bottom) - Math.max(a.b.top, c.b.top) > 6) now.add(a.name + " x " + c.name); }));
        since.forEach((_, k) => now.has(k) || since.delete(k)); now.forEach((k) => { if (!since.has(k)) since.set(k, t); if (t - since.get(k) > 400) bad.add(k); });
        if (t - from < 1000) requestAnimationFrame(look); else done([[...bad], n]);
      };
      look();
    })`);
    same(over, [], `${q} ${size.join("x")}`); ok(texts > 5, "there are texts");
    clean(page); await page.close();
  }
});

test("nobody stands between the camera and the worker being looked at", async () => {
  send(sky([{ slug: "boss", project: "atlas-api", role: "sub-orchestrator" }, ...Array.from({ length: 4 }, (_, i) => ({ slug: `kid${i}`, project: "atlas-api", parent: "boss", state: i ? "working" : "needs", ask: "question" }))]));
  const page = await open(gpu, `${LIVE}?debug`, { before: PREFER }); await page.ready();
  await page.click(".totals .st-needs"); await page.rest(); await page.calm();
  // The other moon is taken right in front of it, as close as its orbit may bring it.
  await page.js(`(() => { const b = galaxia.body("w:kid1"), g = galaxia.body("w:kid0"); window.hold = () => { b.off.add(g.pos.clone().lerp(galaxia.camera.position, 0.45).sub(b.pos)); requestAnimationFrame(hold); }; hold(); })()`);
  await page.until(`galaxia.screen("w:kid1").r > 40 && galaxia.fade("w:kid1") < 0.05`, "it covers it, and lets see through it");
  ok(await page.js(`galaxia.fade("w:kid0") > 0.95`), "the one being looked at is seen whole");
  clean(page); await page.close();
});

/* ── Run ────────────────────────────────────────────────────────────── */
let bad = 0;
setTimeout(() => { console.error("timeout"); process.exit(1); }, 600000).unref();
gpu = await launch();
if (shots) {
  // The pictures of a review: node web/map/check3d.mjs --shots=/tmp/shots
  fs.mkdirSync(shots, { recursive: true });
  for (const [name, query, go] of [
    ["1-vista-general", ""], ["2-alguien-te-necesita", "&escenario=necesitan"], ["3-doce-proyectos", "&proyectos=12&workers=6&pasos=1"], ["4-lider-y-verificador", "", '.filter [data-filter="vesapa-galaxy"]'],
  ]) {
    const page = await open(gpu, `${DEMO}?debug${query}`, { before: PREFER, size: [2560, 1330] }); await page.ready(); await page.calm();
    if (go) { await page.click(go); await page.rest(); await page.calm(); }
    await page.shot(path.join(shots, `${name}.png`)); console.log(name, page.errors.join(" | ") || "without errors"); await page.close();
  }
} else for (const [name, run] of tests) {
  if (!name.includes(only)) continue;
  state = sky(CREW); instead.clear(); // each test starts from the same state, whatever the one before sent
  try { const more = await run(); console.log(`ok   ${name}${more ? `  (${more})` : ""}`); } catch (e) { bad++; console.log(`BAD  ${name}\n       ${e.message.split("\n")[0].slice(0, 400)}`); }
}
await Promise.all([...opened].map((b) => b.close())); server.closeAllConnections(); server.close();
if (!shots) console.log(bad ? `${bad} with problems` : "All good");
process.exit(bad ? 1 : 0);
