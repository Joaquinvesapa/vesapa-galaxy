// Development check of the map (no packages): node web/map/check.mjs [filter] [-v] [--lists]
// Opens the page in headless chromium at each size and reports the mode used, overlaps during the whole dance, and errors.
import { spawn } from "node:child_process";
import fs from "node:fs"; import os from "node:os"; import path from "node:path";
import { fileURLToPath } from "node:url";

const page = `file://${path.join(path.dirname(fileURLToPath(import.meta.url)), "index.html")}`;
const only = process.argv.slice(2).find((a) => !a.startsWith("-")) || "";
const SIZES = [[2532, 1371], [1231, 1371], [1412, 807], [1231, 680], [840, 1371], [1412, 2492, 1440, 2560], [1412, 1240, 1440, 2560], [696, 1240, 1440, 2560]];
const CASES = ["escenario=trabajando", "escenario=necesitan", "escenario=quieto", "proyectos=0&workers=0&central=0"];
for (const p of [1, 3, 8, 12]) for (let w = 0; w <= 8; w++) for (const deal of p > 1 && w > 1 ? ["uno", "todos"] : ["uno"]) for (const lead of w > 1 ? ["", "&lider=1"] : [""]) {
  CASES.push(`proyectos=${p}&workers=${w}&reparto=${deal}${lead}`);
  if (w === 3 || w === 6) CASES.push(`proyectos=${p}&workers=${w}&reparto=${deal}${lead}&alerta=1`);
}
for (const q of [
  "proyectos=1&workers=1&verificador=1&pasos=1",
  "proyectos=1&workers=2&reparto=uno&verificador=1&pasos=1",
  "proyectos=3&workers=5&reparto=uno&lider=1&verificador=1&pasos=1",
  "proyectos=3&workers=6&reparto=todos&verificador=1&pasos=1",
  "proyectos=8&workers=4&reparto=todos&verificador=1&pasos=1&alerta=1",
  // Marks of designs under the planets: with workers, without any, several on one planet, and crowded.
  "proyectos=1&workers=0&disenos=1",
  "proyectos=1&workers=5&reparto=uno&disenos=3",
  "proyectos=3&workers=1&reparto=uno&disenos=3",
  "proyectos=3&workers=6&reparto=todos&lider=1&disenos=2&alerta=1",
  "proyectos=8&workers=8&reparto=todos&disenos=6",
  "proyectos=12&workers=4&reparto=todos&disenos=4",
]) CASES.push(q);

const prof = fs.mkdtempSync(path.join(os.tmpdir(), "galaxy-check-"));
const ch = spawn("chromium", ["--headless", "--remote-debugging-port=0", `--user-data-dir=${prof}`, "--no-first-run", "about:blank"], { stdio: ["ignore", "ignore", "pipe"] });
const finish = async (code) => {
  ch.kill(); await new Promise((r) => (ch.exitCode === null && ch.signalCode === null ? ch.on("exit", r) : r()));
  fs.rmSync(prof, { recursive: true, force: true }); process.exit(code);
};
setTimeout(() => { console.error("timeout"); finish(1); }, 540000).unref();
const ws = new WebSocket(await new Promise((r) => { let b = ""; ch.stderr.on("data", (d) => { b += d; const m = b.match(/ws:\S+/); if (m) r(m[0]); }); }));
await new Promise((r) => (ws.onopen = r));
let id = 0, sid, errors = [], loaded = () => {};
const wait = {};
ws.onmessage = (e) => {
  const m = JSON.parse(e.data);
  if (m.id) { wait[m.id](m); delete wait[m.id]; }
  if (m.method === "Runtime.exceptionThrown") errors.push(m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text);
  if (m.method === "Log.entryAdded" && m.params.entry.level === "error") errors.push(m.params.entry.text);
  if (m.method === "Page.loadEventFired") loaded();
};
const send = (method, params = {}) => new Promise((r) => { wait[++id] = r; ws.send(JSON.stringify({ id, method, params, sessionId: sid })); });
const t = await send("Target.createTarget", { url: "about:blank" });
sid = (await send("Target.attachToTarget", { targetId: t.result.targetId, flatten: true })).result.sessionId;
for (const d of ["Page", "Runtime", "Log"]) await send(`${d}.enable`);

// Moments beyond the ones the page rehearses by itself.
const PROBE = `document.fonts.ready.then(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))).then(() => {
  const app = document.querySelector(".app"), hits = new Set();
  if (app.dataset.mode !== "small") for (let t = 0; t < 700; t += 17.3) Galaxy.check(t).forEach((h) => hits.add(h));
  return { mode: app.dataset.mode, level: +app.dataset.level, first: app.dataset.first, why: app.dataset.hits, hits: [...hits] };
})`;
let bad = 0;
const tally = {}, lists = [];
for (const [w, h, sw = 2560, sh = 1440] of SIZES) {
  await send("Emulation.setDeviceMetricsOverride", { width: w, height: h, screenWidth: sw, screenHeight: sh, deviceScaleFactor: 1, mobile: false });
  for (const q of CASES) {
    const name = `${w}x${h} ${q}`;
    if (!name.includes(only)) continue;
    errors = [];
    const ready = new Promise((r) => (loaded = r));
    await send("Page.navigate", { url: `${page}?${q}` }); await ready;
    const res = await send("Runtime.evaluate", { expression: PROBE, awaitPromise: true, returnByValue: true });
    const v = res.result?.result?.value || { mode: "?", hits: [JSON.stringify(res.result?.exceptionDetails?.exception?.description || res)] };
    const shape = v.mode === "small" ? "list" : `${v.mode}/${v.level}`;
    (tally[`${w}x${h}`] ||= {})[shape] = (tally[`${w}x${h}`][shape] || 0) + 1;
    if (v.mode === "small") lists.push(`${name} <- ${(v.why || "size limit").slice(0, 160)}`);
    const wrong = v.hits.length || errors.length; if (wrong) bad++;
    if (wrong || only || process.argv.includes("-v")) console.log(`${wrong ? "BAD " : "ok  "} ${name}: ${shape}${v.first ? `\n       level 0: ${v.first.slice(0, 300)}` : ""}${v.why ? `\n       last: ${v.why.slice(0, 300)}` : ""}${v.hits.map((x) => `\n       ${x}`).join("")}${errors.map((x) => `\n       error: ${x}`).join("")}`);
  }
}
if (process.argv.includes("--lists")) console.log(lists.join("\n"));
console.log("Mode per size (mode/level: cases):", tally);
console.log(bad ? `${bad} cases with problems` : "No overlaps and no errors");
await finish(bad ? 1 : 0);
