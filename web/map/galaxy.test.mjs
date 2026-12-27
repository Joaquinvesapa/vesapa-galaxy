import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const Galaxy = require("./shared/galaxy.js");
const Layout = require("./shared/layout.js");
const Motion = require("./shared/motion.js");
const GALAXY_JS_PATH = path.join(path.dirname(fileURLToPath(import.meta.url)), "shared/galaxy.js");

function stripKnownSafeSvg(html) {
  // Remove only our own static icon/mark/body/sun SVGs so we can assert no untrusted tags remain.
  return html.replace(/<svg\b[^>]*>[\s\S]*?<\/svg>/g, "<svg/>");
}

const ALLOWED_TAGS = new Set([
  "button",
  "span",
  "b",
  "div",
  "section",
  "h2",
  "ul",
  "li",
  "p",
  "dl",
  "dt",
  "dd",
  "option",
  "i",
  "svg",
]);

const ALLOWED_ATTRS = new Set([
  "class",
  "data-jump",
  "data-filter",
  "data-open",
  "data-project",
  "data-attn",
  "data-since-ms",
  "data-ago-ms",
  "data-close",
  "data-open-terminal",
  "data-legend-close",
  "value",
  "type",
  "disabled",
  "id",
  "tabindex",
  "aria-label",
  "role",
]);

function assertNoUnescapedMarkup(html, label) {
  const cleaned = stripKnownSafeSvg(html);
  // Check raw text outside tags contains no stray `<` or `>`
  const withoutTags = cleaned.replace(/<\/?[a-zA-Z][a-zA-Z0-9-]*(?:\s+[a-zA-Z0-9_-]+(?:="[^"]*")?)*\s*\/?>/g, "");
  assert.equal(
    withoutTags.includes("<") || withoutTags.includes(">"),
    false,
    `${label} contained unescaped angle bracket in text:\n${withoutTags}`
  );

  // Parse every raw HTML tag and every attribute name strictly.
  const tagRe = /<\/?([a-zA-Z][a-zA-Z0-9-]*)([^>]*)>/g;
  let match;
  while ((match = tagRe.exec(cleaned)) !== null) {
    const tagName = match[1].toLowerCase();
    const rawAttrs = match[2].replace(/\/$/, "");
    assert.ok(
      ALLOWED_TAGS.has(tagName),
      `${label} contained unexpected HTML tag <${tagName}>:\n${cleaned}`
    );
    const attrRe = /\s+([a-zA-Z0-9_-]+)(?:="([^"]*)")?/g;
    let consumed = 0;
    let am;
    while ((am = attrRe.exec(rawAttrs)) !== null) {
      assert.equal(am.index, consumed, `${label} had malformed attribute syntax in <${tagName}${rawAttrs}>`);
      consumed = attrRe.lastIndex;
      const attrName = am[1].toLowerCase();
      assert.ok(
        ALLOWED_ATTRS.has(attrName),
        `${label} contained disallowed attribute ${attrName} in <${tagName}${rawAttrs}>`
      );
    }
    assert.equal(
      rawAttrs.slice(consumed).trim(),
      "",
      `${label} had trailing unparsed attribute text in <${tagName}${rawAttrs}>`
    );
  }
}

test("escapes markup in every single live state field across totals, filters, list and panel", () => {
  const nowMs = Date.parse("2026-12-17T12:00:00Z");
  const hostile = {
    generated_at: "2026-12-17T12:00:00Z",
    centrals: [
      {
        terminal: 't1"><script>alert(1)</script>',
        state: '<img src=x onerror=alert("cstate")>',
        order: {
          text: '"><script>alert("order")</script> & <img src=x onerror=1> \'quotes\'',
          at: "2026-12-17T11:30:00Z",
        },
      },
    ],
    projects: [
      {
        id: 'proj"><img src=x onerror=alert("p1")>',
        planet: '<img src=x onerror=alert("planet")>',
        last_activity: "2026-12-17T11:00:00Z",
      },
      {
        id: "quiet'<script>alert('p2')</script>",
        last_activity: "2026-12-16T10:00:00Z",
      },
    ],
    workers: [
      {
        slug: 'w-needs"><img src=x onerror=alert("slug")>',
        project: 'proj"><img src=x onerror=alert("p1")>',
        role: '<script>alert("role")</script>',
        runtime: '<img src=x onerror=alert("rt")>',
        branch: 'orq/"><script>alert("branch")</script>',
        terminal: 't2"><script>alert("term")</script>',
        live: true,
        parent: 'parent"><img src=x onerror=alert("parent")>',
        reviews: 'rev"><script>alert("rev")</script>',
        central: 't1"><script>alert(1)</script>',
        state: "needs",
        ask: '<img src=x onerror=alert("ask")>',
        message: 'Allow <b>rm</b> "><img src=x onerror=alert("msg")> \'now\' & always',
        created_at: "2026-12-17T11:15:00Z",
        state_since: "2026-12-17T11:55:00Z",
        steps: [2, 5],
      },
      {
        slug: "parent\"><img src=x onerror=alert(\"parent\")>",
        project: 'proj"><img src=x onerror=alert("p1")>',
        alias: '<img src=x onerror=alert("alias")>',
        role: "sub-orchestrator",
        runtime: "claude",
        branch: "orq/parent'onload=alert(1)",
        terminal: "t3",
        live: false,
        parent: null,
        central: "t1",
        state: "error",
        ask: null,
        message: "<script>alert('err')</script>",
        created_at: "2026-12-17T10:00:00Z",
        state_since: "2026-12-17T11:50:00Z",
        steps: null,
      },
      {
        slug: "w-bad-state",
        project: 'proj"><img src=x onerror=alert("p1")>',
        role: "worker",
        runtime: "agy",
        branch: "orq/safe",
        terminal: null,
        live: false,
        parent: null,
        central: null,
        state: '"><script>alert("state")</script>',
        ask: null,
        message: "<script>should-not-appear-for-stopped</script>",
        created_at: "2026-12-17T11:00:00Z",
        state_since: null,
        steps: ["<script>", 4],
      },
      {
        slug: "w-now",
        alias: "Titán",
        project: 'proj"><img src=x onerror=alert("p1")>',
        role: "worker",
        live: true,
        state: "working",
        message: 'Running <script>alert("now")</script>',
        created_at: "2026-12-17T11:00:00Z",
      },
    ],
    closed: [
      {
        slug: '<script>alert("closed")</script>',
        project: '<img src=x onerror=alert("cp")>',
        closed_at: "2026-12-17T09:00:00Z",
      },
    ],
  };

  const adapted = Galaxy.adaptLiveState(hostile, nowMs);

  // Unknown worker state must be coerced safely to "stopped", and invalid steps to null.
  const badWorker = adapted.workers.find((w) => w._rawId === "w-bad-state");
  assert.equal(badWorker.state, "stopped");
  assert.equal(badWorker.steps, null);
  assert.equal(badWorker.reason, "");

  const totalsHtml = Galaxy.renderTotalsHtml(adapted, Galaxy.countClosedToday(adapted.closed, nowMs));
  const filterButtonsHtml = Galaxy.renderFilterButtonsHtml(adapted.projects);
  const filterOptionsHtml = Galaxy.renderFilterOptionsHtml(adapted.projects);
  const listHtml = Galaxy.renderListHtml(adapted, nowMs, { isLive: true });

  assertNoUnescapedMarkup(totalsHtml, "totals");
  assertNoUnescapedMarkup(filterButtonsHtml, "filter buttons");
  assertNoUnescapedMarkup(filterOptionsHtml, "filter options");
  assertNoUnescapedMarkup(listHtml, "list");

  // The map: every text on it comes from one of these.
  adapted.workers.forEach((w) => assertNoUnescapedMarkup(Galaxy.workerLabel(w), `map label(${w._rawId})`));
  adapted.projects.forEach((p) => [0, 1, 2].forEach((n) => assertNoUnescapedMarkup(Galaxy.planetLabel(p, n), `planet label(${p._rawId})`)));
  assertNoUnescapedMarkup(Galaxy.centralLabel(adapted.central, adapted.workers), "central label");
  [1, 2].forEach((n) => [Galaxy.moreLabel, Galaxy.beltLabel, Galaxy.dockLabel].forEach((label) => assertNoUnescapedMarkup(label(n), "map counts")));
  assertNoUnescapedMarkup(Galaxy.renderLegendHtml(), "legend");
  assert.equal(adapted.projects[0].planet, "", "a planet we do not know is not drawn");
  assert.ok(Galaxy.workerLabel(adapted.workers[1]).includes("&lt;img src=x onerror=alert(&quot;alias&quot;)&gt;"));
  const nowPanel = Galaxy.renderPanelHtml(adapted.workers.find((w) => w._rawId === "w-now"), adapted, nowMs, { isLive: true });
  assert.ok(nowPanel.includes("Running &lt;script&gt;alert(&quot;now&quot;)&lt;/script&gt;"));

  // Escaped content must actually be rendered (not dropped).
  assert.ok(listHtml.includes("&lt;script&gt;alert(&quot;order&quot;)&lt;/script&gt;"));
  assert.ok(listHtml.includes("&lt;img src=x onerror=alert(&quot;msg&quot;)&gt;"));
  assert.ok(listHtml.includes("&lt;img src=x onerror=alert(&quot;slug&quot;)&gt;"));
  assert.ok(filterButtonsHtml.includes("&lt;script&gt;alert(&#39;p2&#39;)&lt;/script&gt;"));

  for (const w of adapted.workers) {
    const panelHtml = Galaxy.renderPanelHtml(w, adapted, nowMs, {
      isLive: true,
      disconnected: false,
      openError: '<img src=x onerror=alert("openErr")>',
    });
    assertNoUnescapedMarkup(panelHtml, `panel(${w._rawId})`);
  }
});

test("state ranking, ask labels, reason filtering, nicknames, central, and local-day closed count", () => {
  const nowMs = new Date(2026, 11, 17, 15, 0, 0).getTime(); // local 2026-12-17 15:00
  const todayIso = new Date(2026, 11, 17, 9, 30, 0).toISOString();
  const yesterdayIso = new Date(2026, 11, 16, 23, 59, 0).toISOString();

  const state = Galaxy.adaptLiveState(
    {
      generated_at: new Date(nowMs).toISOString(),
      centrals: [],
      projects: [{ id: "alpha", last_activity: todayIso }],
      workers: [
        { slug: "w-work", project: "alpha", state: "working", message: "ignore me", live: true, created_at: todayIso },
        { slug: "w-rev", project: "alpha", state: "review", message: "ignore me too", live: true, created_at: todayIso },
        { slug: "w-stop", project: "alpha", state: "stopped", message: "ignore stopped msg", live: false, created_at: todayIso },
        { slug: "w-err", project: "alpha", state: "error", message: "boom", live: true, created_at: todayIso },
        { slug: "w-perm", project: "alpha", state: "needs", ask: "permission", message: "ok?", live: true, created_at: todayIso },
        { slug: "w-q", project: "alpha", state: "needs", ask: "question", message: "which?", live: true, created_at: todayIso },
        { slug: "w-auth", project: "alpha", state: "needs", ask: "auth", message: "login", live: true, created_at: todayIso },
        { slug: "w-other", project: "alpha", state: "needs", ask: "something-else", message: "help", live: true, created_at: todayIso },
        { slug: "w-null", project: "alpha", state: "needs", ask: null, message: "wait", live: true, created_at: todayIso },
      ],
      closed: [
        { slug: "c-today", project: "alpha", closed_at: todayIso },
        { slug: "c-yesterday", project: "alpha", closed_at: yesterdayIso },
      ],
    },
    nowMs
  );

  // Ranking: needs < error < working < review < stopped
  const order = Galaxy.sorted(state).map((w) => w.state);
  assert.deepEqual(order, [
    "needs",
    "needs",
    "needs",
    "needs",
    "needs",
    "error",
    "working",
    "review",
    "stopped",
  ]);

  // Ask mapping
  const bySlug = Object.fromEntries(state.workers.map((w) => [w._rawId, w]));
  assert.equal(Galaxy.stateText(bySlug["w-perm"]), "pide permiso");
  assert.equal(Galaxy.stateText(bySlug["w-q"]), "te pregunta");
  assert.equal(Galaxy.stateText(bySlug["w-auth"]), "necesita que inicies sesión");
  assert.equal(Galaxy.stateText(bySlug["w-other"]), "te necesita");
  assert.equal(Galaxy.stateText(bySlug["w-null"]), "te necesita");
  assert.equal(Galaxy.stateText(bySlug["w-stop"]), "frenó sin avisar");

  // Reason only for needs and error
  assert.equal(bySlug["w-err"].reason, "boom");
  assert.equal(bySlug["w-perm"].reason, "ok?");
  assert.equal(bySlug["w-stop"].reason, "");
  assert.equal(bySlug["w-rev"].reason, "");
  assert.equal(bySlug["w-work"].reason, "");

  // A message of someone who is working says what it is doing now, and only the panel shows it.
  assert.equal(bySlug["w-work"].now, "ignore me");
  assert.equal(bySlug["w-rev"].now, "");
  const panelOf = (slug) => Galaxy.renderPanelHtml(bySlug[slug], state, nowMs, { isLive: true });
  assert.ok(panelOf("w-work").includes("<dt>Ahora</dt>"));
  assert.equal(panelOf("w-rev").includes("<dt>Ahora</dt>"), false);
  assert.ok(panelOf("w-rev").includes("La Central lo tiene que revisar"));
  assert.ok(panelOf("w-stop").includes("se detuvo y no dejó informe"));
  assert.equal(Galaxy.summary(state.workers), "9 workers: 5 te necesitan, 1 con error, 1 trabajando, 1 terminó, 1 frenó sin avisar");
  assert.equal(Galaxy.summary([]), "nadie trabajando");
  const sum = (...states) => Galaxy.summary(states.map((x) => ({ state: x })));
  assert.equal(sum("working"), "1 worker trabajando");
  assert.equal(sum("working", "working"), "2 workers trabajando");
  assert.equal(sum("review", "working"), "2 workers: 1 trabajando, 1 terminó");
  assert.equal(sum("review"), "nadie trabajando, 1 terminó");

  // Header order: needs, error, working, finished, stopped, closed today.
  const jumps = [...Galaxy.renderTotalsHtml(state, 1).matchAll(/data-jump="(\w+)"/g)].map((m) => m[1]);
  assert.deepEqual(jumps, ["needs", "error", "working", "review", "stopped"]);

  // Local day closed count
  assert.equal(Galaxy.countClosedToday(state.closed, nowMs), 1);

  // Absent Central + no nickname tags in live list
  const listHtml = Galaxy.renderListHtml(state, nowMs, { isLive: true });
  assert.ok(listHtml.includes("no está abierta"));
  assert.equal(listHtml.includes('class="alias"'), false);

  // Stopped worker with live=false has disabled button with short reason
  const panelStopped = Galaxy.renderPanelHtml(bySlug["w-stop"], state, nowMs, {
    isLive: true,
    disconnected: false,
  });
  assert.ok(panelStopped.includes("disabled"));
  assert.ok(panelStopped.includes("Sin terminal abierta."));
  assert.equal(panelStopped.includes("<i>"), false);

  // Disconnected panel has NO action buttons
  const panelDisconnected = Galaxy.renderPanelHtml(bySlug["w-work"], state, nowMs, {
    isLive: true,
    disconnected: true,
  });
  assert.equal(panelDisconnected.includes("Abrir terminal"), false);
  assert.equal(panelDisconnected.includes("data-open-terminal"), false);
});

// Mounts the live page on a minimal DOM with a fake EventSource.
function mountLive() {
  // Minimal DOM + EventSource harness to exercise connectEvents -> updateNotice -> document.title.
  const makeNode = (cls = "") => {
    const classes = new Set(cls.split(/\s+/).filter(Boolean));
    const node = {
      className: cls,
      dataset: {},
      style: {},
      hidden: false,
      innerHTML: "",
      textContent: "",
      value: "",
      scrollTop: 0,
      children: [],
      classList: {
        toggle(name, force) {
          if (force === undefined) {
            if (classes.has(name)) classes.delete(name);
            else classes.add(name);
          } else if (force) classes.add(name);
          else classes.delete(name);
        },
        contains(name) { return classes.has(name); },
      },
      addEventListener() {},
      setAttribute() {},
      hasAttribute() { return false; },
      matches() { return false; },
      contains() { return false; },
      append(...xs) { this.children.push(...xs); },
      querySelector(sel) { return node._bySelector?.get(sel) || null; },
      querySelectorAll() { return []; },
    };
    return node;
  };

  let esInstance = null;
  class FakeEventSource {
    constructor(url) {
      this.url = url;
      this.listeners = new Map();
      esInstance = this;
    }
    addEventListener(type, fn) {
      if (!this.listeners.has(type)) this.listeners.set(type, []);
      this.listeners.get(type).push(fn);
    }
    emit(type, ev = {}) {
      for (const fn of this.listeners.get(type) || []) fn(ev);
    }
  }

  const notice = makeNode("notice");
  const totals = makeNode("totals");
  const filter = makeNode("filter");
  const select = makeNode("select");
  const stage = makeNode("stage");
  const sky = makeNode("sky");
  const halos = makeNode("halos");
  const world = makeNode("world");
  const labels = makeNode("labels");
  const panel = makeNode("panel");
  panel.hidden = true;

  const root = makeNode("app");
  root._bySelector = new Map([
    [".notice", notice],
    [".totals", totals],
    [".filter", filter],
    ["select", select],
    [".stage", stage],
    [".sky", sky],
    [".halos", halos],
    [".world", world],
    [".labels", labels],
    [".panel", panel],
  ]);

  const doc = {
    title: "Galaxia de agentes",
    hidden: false,
    activeElement: null,
    documentElement: { dataset: { live: "1" }, addEventListener() {} },
    body: { append() {} },
    createElement() { return root; },
    addEventListener() {},
  };

  const sandbox = {
    document: doc,
    location: { search: "" },
    innerWidth: 500,
    innerHeight: 400,
    screen: { width: 2560, height: 1440 },
    devicePixelRatio: 1,
    URLSearchParams,
    EventSource: FakeEventSource,
    matchMedia: () => ({ matches: false, addEventListener() {} }),
    addEventListener() {},
    setInterval: () => 1,
    cancelAnimationFrame() {},
    requestAnimationFrame: () => 1,
    Date,
    Math,
    Number,
    String,
    Boolean,
    Array,
    Object,
    Set,
    Map,
    JSON,
  };
  sandbox.window = sandbox;
  sandbox.globalThis = sandbox;

  vm.runInNewContext(fs.readFileSync(path.join(path.dirname(GALAXY_JS_PATH), "motion.js"), "utf8"), sandbox);
  const src = fs.readFileSync(GALAXY_JS_PATH, "utf8");
  vm.runInNewContext(src, sandbox, { filename: GALAXY_JS_PATH });
  sandbox.Galaxy.mount({ id: "01", render() { return {}; } });

  return { doc, notice, es: esInstance };
}

test("live page switches document.title on disconnect and restores it on reconnect", () => {
  assert.equal(Galaxy.liveTitle(false), "Galaxia de agentes");
  assert.equal(Galaxy.liveTitle(true), "Galaxia sin conexión");

  const { doc, notice, es: esInstance } = mountLive();
  assert.equal(doc.title, "Galaxia de agentes");
  assert.equal(esInstance.url, "/events");

  // Server disconnects -> title changes so a new `vesapa-galaxy map` will not focus the dead window.
  esInstance.emit("error");
  assert.equal(doc.title, "Galaxia sin conexión");
  assert.equal(notice.hidden, false);
  assert.ok(notice.innerHTML.includes("Sin conexión. Volvé a abrirla con"));

  // Reconnect via `open` -> title restored to live title.
  esInstance.emit("open");
  assert.equal(doc.title, "Galaxia de agentes");
  assert.equal(notice.hidden, true);

  // Disconnect again and reconnect via `state` event -> title restored too.
  esInstance.emit("error");
  assert.equal(doc.title, "Galaxia sin conexión");
  esInstance.emit("state", {
    data: JSON.stringify({
      generated_at: "2026-12-17T12:00:00Z",
      centrals: [],
      projects: [],
      workers: [],
      closed: [],
    }),
  });
  assert.equal(doc.title, "Galaxia de agentes");
  assert.equal(notice.hidden, true);
});

test("a stream closed for good asks to run vesapa-galaxy map again", () => {
  const { doc, notice, es } = mountLive();
  // While EventSource retries (CONNECTING), the page waits for the server.
  es.readyState = 0;
  es.emit("error");
  assert.equal(doc.title, "Galaxia sin conexión");
  assert.ok(notice.innerHTML.includes("Sin conexión. Volvé a abrirla con"));
  es.emit("open");
  assert.equal(notice.hidden, true);

  // A non-200 answer (the 403 of a server that restarted) closes it for good (CLOSED).
  es.readyState = 2;
  es.emit("error");
  assert.equal(doc.title, "Galaxia sin conexión");
  assert.equal(notice.hidden, false);
  assert.ok(
    notice.innerHTML.includes("Corré <code>vesapa-galaxy map</code> de nuevo"),
    notice.innerHTML,
  );
});

test("opening a terminal gives up after its time limit", async () => {
  let seen = null;
  const never = (url, opts) =>
    new Promise((_, reject) => {
      seen = { url, opts };
      opts.signal.addEventListener("abort", () => reject(Object.assign(new Error("aborted"), { name: "AbortError" })));
    });
  const started = Date.now();
  await assert.rejects(Galaxy.postJson("/open", { slug: "login-flow" }, 50, never), { name: "AbortError" });
  assert.ok(Date.now() - started < 1000, "it waited too long");
  assert.equal(seen.url, "/open");
  assert.equal(seen.opts.method, "POST");
  assert.equal(seen.opts.headers["Content-Type"], "application/json");
  assert.equal(seen.opts.body, JSON.stringify({ slug: "login-flow" }));

  // A body that never ends is also cut by the same limit.
  const slowBody = (url, opts) =>
    Promise.resolve({
      ok: true,
      json: () => new Promise((_, reject) => opts.signal.addEventListener("abort", () => reject(Object.assign(new Error("aborted"), { name: "AbortError" })))),
    });
  await assert.rejects(Galaxy.postJson("/open", { slug: "login-flow" }, 50, slowBody), { name: "AbortError" });

  const fine = async () => ({ ok: true, json: async () => ({ ok: true }) });
  assert.deepEqual(await Galaxy.postJson("/open", { slug: "login-flow" }, 50, fine), { ok: true, body: { ok: true } });
});

test("prototype property names in ask, state, role, or mark never render native code", () => {
  const nowMs = Date.parse("2026-12-17T12:00:00Z");
  const protoKeys = ["toString", "constructor", "__proto__", "valueOf", "hasOwnProperty"];

  const workers = protoKeys.map((key, i) => ({
    slug: `w-proto-${i}`,
    project: key,
    role: key,
    state: "needs",
    ask: key,
    message: "ok",
    live: true,
    created_at: "2026-12-17T11:50:00Z",
  }));
  // Also test prototype names in `state` itself.
  workers.push({
    slug: "w-proto-state",
    project: "constructor",
    role: "toString",
    state: "constructor",
    ask: "toString",
    message: "ignored",
    live: false,
    created_at: "2026-12-17T11:50:00Z",
  });

  const adapted = Galaxy.adaptLiveState(
    {
      generated_at: "2026-12-17T12:00:00Z",
      centrals: [{ terminal: "t1", state: "toString", order: null }],
      projects: [{ id: "constructor", last_activity: "2026-12-17T11:00:00Z" }],
      workers,
      closed: [],
    },
    nowMs
  );

  for (let i = 0; i < protoKeys.length; i++) {
    const w = adapted.workers[i];
    assert.equal(Galaxy.stateText(w), "te necesita");
    assert.equal(w.kind, "worker");
  }
  const badStateWorker = adapted.workers.find((w) => w._rawId === "w-proto-state");
  assert.equal(badStateWorker.state, "stopped");
  assert.equal(Galaxy.stateText(badStateWorker), "frenó sin avisar");

  const listHtml = Galaxy.renderListHtml(adapted, nowMs, { isLive: true });
  assert.equal(listHtml.includes("native code"), false);
  assert.equal(listHtml.includes("function "), false);

  for (const w of adapted.workers) {
    const panelHtml = Galaxy.renderPanelHtml(w, adapted, nowMs, {
      isLive: true,
      disconnected: false,
    });
    assert.equal(panelHtml.includes("native code"), false);
    assert.equal(panelHtml.includes("function "), false);
  }

  // `mark()` itself must not return inherited properties.
  assert.equal(Galaxy.mark("toString").includes("native code"), false);
  assert.equal(Galaxy.mark("constructor").includes("function"), false);
});

const worker = (id, state = "working", more = {}) => ({ _rawId: id, _rawProject: "p", _rawParent: "", _rawReviews: "", kind: "worker", state, ...more });

test("ships only fly for what happened between two states, one errand per project", () => {
  const scene = (...workers) => ({ workers });
  const errands = (a, b) => Motion.errandsBetween(scene(...a), scene(...b)).map((e) => ["drop", "pick", "order", "report"].filter((k) => e[k].length).map((k) => `${k} ${e[k].join("+")}`).join(", ") + (e.review ? ", review" : ""));
  assert.deepEqual(errands([worker("a")], [worker("a")]), []);
  assert.deepEqual(errands([], [worker("a"), worker("b")]), ["drop a+b"], "one ship takes both");
  assert.deepEqual(errands([], [worker("a", "review")]), [], "it was already over when it showed up");
  assert.deepEqual(errands([], [worker("a", "needs")]), [], "whoever needs the user waits for nobody");
  assert.deepEqual(errands([worker("a", "review")], [worker("a")]), ["order a"], "back to work");
  assert.deepEqual(errands([worker("a")], [worker("a", "review")]), ["report a, review"]);
  assert.deepEqual(errands([worker("a")], [worker("a", "stopped")]), ["report a"]);
  assert.deepEqual(errands([worker("a", "stopped")], [worker("a", "review")]), [], "a late report is not another trip");
  assert.deepEqual(errands([worker("a")], [worker("a", "needs")]), [], "whoever needs the user waits at its planet");
  assert.deepEqual(errands([worker("a"), worker("b", "error")], []), ["pick a"]);
  assert.deepEqual(errands([worker("a")], [worker("b")]), ["drop b, pick a"], "the same ship leaves one and takes the other");
  assert.deepEqual(errands([worker("a", "working", { _rawProject: "" })], []), []);
});

// Planets all around the star, near and far, in a large and in a small window.
const ways = [];
for (const u of [0.6, 1, 1.2]) for (const deg of [0, 45, 90, 135, 180, 225, 270, 315]) for (const far of [1, 1.6]) for (const [r0, r1] of [[88, 88], [88, 192], [192, 88]]) {
  const a = (deg * Math.PI) / 180, S = { x: 1000, y: 600 }, P = { x: 1000 + Math.cos(a) * 420 * u * far, y: 600 + Math.sin(a) * 300 * u * far };
  const texts = [{ x: P.x + 110 * u, r: P.x + 300 * u, y: P.y - 30, b: P.y + 30 }, { x: 900, r: 1100, y: 670, b: 760 }];
  const base = { S, gate: 44 * u, P, r0: r0 * u, r1: r1 * u, u, texts };
  ways.push(["full", base], ["five", { ...base, n: 5 }], ["report", { ...base, r0: base.r1, from: a + 1 }], ["to the dock", { ...base, r0: base.r1, from: a + 4, home: { x: 1100, y: 560 } }]);
}

test("a ship never turns sharply, never jumps, and meets the orbit along its own direction", () => {
  for (const [kind, o] of ways) {
    const way = Motion.route(o), name = `${kind} ${JSON.stringify(o)}`, dt = 1 / 30;
    let turned = 0, jump = 0, speedUp = 0;
    for (let t = dt; t < way.end; t += dt) {
      const a = way.at(t - dt), b = way.at(t);
      turned = Math.max(turned, Math.abs(Motion.near(Math.atan2(b.hy, b.hx) - Math.atan2(a.hy, a.hx))) / dt);
      jump = Math.max(jump, Math.hypot(b.x - a.x, b.y - a.y)); speedUp = Math.max(speedUp, Math.abs(b.pace - a.pace));
    }
    assert.ok(turned < Motion.TURN * 1.35, `turns ${turned.toFixed(2)} rad/s: ${name}`);
    assert.ok(jump < 40 * o.u, `jumps ${jump.toFixed(1)} px: ${name}`);
    assert.ok(speedUp < 60 * o.u, `speed changes ${speedUp.toFixed(1)}: ${name}`);
    assert.ok(way.end < 11, `takes ${way.end.toFixed(1)} s: ${name}`);
    // Along the orbit, the way the moons turn: towards smaller angles. At the sharp tips of the ellipse the curve is rounded.
    for (const [t, r] of [...(o.from === undefined ? [[way.enter, o.r0]] : []), [way.leave, o.r1]]) {
      const c = way.at(t), p = Motion.above(c.x - o.P.x, c.y - o.P.y), along = Math.atan2(-Math.cos(p.a) * Motion.FLAT, Math.sin(p.a));
      assert.ok(Math.abs(Motion.near(Math.atan2(c.hy, c.hx) - along)) < 0.48, `off the orbit: ${name}`);
      assert.ok(Math.abs(p.r - r) < 14 * o.u, `${p.r} is not ${r}: ${name}`);
    }
    if (o.home) { const c = way.at(way.end); assert.ok(Math.hypot(c.x - o.home.x, c.y - o.home.y) < 1, name); }
  }
});

test("every moon meets the ship, one after the other, before five seconds", () => {
  for (const [, o] of ways.filter(([kind]) => kind === "five")) {
    const at = [...Motion.meetings(Motion.route(o), [0, 1, 2, 3, 4].map((i) => ({ id: i, a: i * 1.2 }))).values()].sort((a, b) => a - b);
    assert.equal(at.length, 5);
    at.forEach((t, i) => { assert.ok(t > 0.9 && t <= Motion.LATEST + 1e-9, String(t)); if (i) assert.ok(t - at[i - 1] > 0.29); });
  }
});

const trip = (e) => ({ end: 7, enter: 2, leave: 4.6, drop: new Map(e.drop.map((id, i) => [id, 2.5 + i * 0.3])), pick: new Map(e.pick.map((id, i) => [id, 2.5 + i * 0.3])) });
// The same steps the page takes with each state.
const sky = () => {
  const tr = Motion.traffic(); let prev = [], lit = new Set();
  const moons = (ws) => new Map(ws.map((w) => [w._rawId, { attn: w.state === "needs" || w.state === "error" }]));
  return {
    tr,
    show(now, ws, closed = []) {
      const stars = new Set(closed.filter((id) => !lit.has(id)));
      const until = tr.change(now, { was: moons(prev), is: moons(ws), errands: Motion.errandsBetween({ workers: prev }, { workers: ws }), stars, fly: trip });
      prev = ws; lit = new Set(closed); return until;
    },
  };
};

test("one ship drops the new moons; whoever needs the user is seen at once; whoever gets no ship does not wait", () => {
  const { tr, show } = sky(), of = (p, id, state) => worker(id, state, { _rawProject: p });
  show(0, [of("p", "a"), of("p", "b"), of("p", "c", "needs"), of("q", "d"), of("r", "e"), of("s", "f")]);
  assert.equal(tr.air.length, 3);
  assert.equal(tr.come.get("a").trip, tr.come.get("b").trip);
  assert.equal(tr.come.has("c"), false, "shown at once");
  assert.deepEqual({ ...tr.come.get("f") }, { at: 0, trip: null }, "fourth project: no ship and no waiting");
  show(1, [of("p", "a", "error"), of("p", "b"), of("p", "c", "needs"), of("q", "d"), of("r", "e"), of("s", "f")]);
  assert.equal(tr.come.has("a"), false, "it broke before the ship arrived: shown at once");
  assert.equal(tr.come.get("b").at, 2.8, "the others still come with the ship");
});

test("closed moons wait for the ship and become stars; the planets wait too, unless somebody arrives", () => {
  const { tr, show } = sky();
  show(0, [worker("a"), worker("b")]); tr.tidy(20);
  assert.equal(show(20, [worker("b")], ["a"]), 24.6, "planets stay until the ship leaves the orbit");
  assert.equal(tr.go.get("a").at, 22.5);
  assert.equal(tr.rise.get("a").at, 27, "the star is lit when the ship is back at Central");
  assert.equal(show(21, [worker("b"), worker("c", "needs")], ["a"]), 21, "now somebody needs room");
  assert.equal(tr.go.get("a").at, 22.5, "and the ship still picks up its moon");
  show(22, [worker("a"), worker("b"), worker("c", "needs")], []);
  assert.equal(tr.go.has("a"), false, "reopened: it stays"); assert.equal(tr.rise.has("a"), false);
  show(40, [worker("b"), worker("c")], ["a"]);
  assert.ok(tr.go.get("a").trip); tr.clear(); assert.equal(tr.busy, false);
});

test("a moon closed before it was ever seen leaves nothing behind but its star", () => {
  const { tr, show } = sky();
  show(0, [worker("a")]); show(1, [], ["a"]);
  assert.equal(tr.come.size + tr.go.size, 0);
  assert.deepEqual({ ...tr.rise.get("a") }, { at: 1, trip: null });
});

test("whatever happens while ships fly, no moon is lost or repeated and the sky ends as the state says", () => {
  let seed = 7; const rnd = (n) => { seed = (seed * 48271) % 2147483647; return seed % n; };
  for (let run = 0; run < 60; run++) {
    const { tr, show } = sky(), born = new Map(); let ws = [], closed = [], now = 0, made = 0;
    for (let i = 0; i < 25; i++) {
      now += rnd(40) / 10;
      for (let k = rnd(3); k >= 0; k--) {
        const n = rnd(ws.length + 2);
        if (n >= ws.length) { const id = closed.length && !rnd(4) ? closed.pop() : `w${made++}`; ws = [...ws, worker(id, ["working", "working", "needs", "review"][rnd(4)], { _rawProject: `p${rnd(5)}` })]; }
        else if (rnd(2)) { closed = [...closed, ws[n]._rawId]; ws = ws.filter((_, j) => j !== n); }
        else ws = ws.map((w, j) => (j === n ? { ...w, state: ["working", "needs", "error", "review", "stopped"][rnd(5)] } : w));
      }
      show(now, ws, closed);
      const ids = new Set(ws.map((w) => w._rawId));
      ids.forEach((id) => born.has(id) || born.set(id, now)); born.forEach((_, id) => ids.has(id) || born.delete(id));
      assert.ok(tr.air.filter((t) => now < t.t + t.end).length <= Motion.IN_AIR);
      tr.come.forEach((e, id) => { assert.ok(ids.has(id), "only moons of the state arrive"); assert.ok(e.at - born.get(id) <= 5, "nobody waits more than 5 s"); });
      tr.go.forEach((e, id) => { assert.ok(!ids.has(id), "a moon is never drawn twice"); });
      tr.rise.forEach((e, id) => assert.ok(closed.includes(id), "a star is for someone closed"));
      ws.filter((w) => w.state === "needs" || w.state === "error").forEach((w) => assert.equal(tr.come.has(w._rawId), false));
    }
    tr.tidy(now + 10);
    assert.equal(tr.busy, false, "nothing is left half way");
  }
});

test("moons and labels keep their place when others come and go", () => {
  const memory = {}, sizes = { worker: () => ({ w: 150, h: 46 }), name: { w: 120, h: 50 }, more: null };
  const plan = (ws) => Layout.system(ws, { planet: "Marte", mini: false, u: 1, side: "r", split: false, sizes, memory });
  const two = plan([worker("a"), worker("b")]);
  const three = plan([worker("new"), worker("a"), worker("b")]);
  const one = plan([worker("new"), worker("b")]);
  for (const id of ["a", "b"]) {
    assert.equal(three.moons.get(id).r, two.moons.get(id).r);
    assert.equal(three.moons.get(id).slot[1], two.moons.get(id).slot[1], "same row");
  }
  assert.equal(one.moons.get("b").r, two.moons.get("b").r);
});

test("a leader has its workers as moons, on the same side; a missing parent or a loop hangs from the planet", () => {
  const ws = [worker("lead", "working", { kind: "lider" }), worker("k1", "working", { _rawParent: "lead" }), worker("k2", "needs", { _rawParent: "lead" }), worker("x", "working", { _rawParent: "gone" }),
    worker("l1", "working", { _rawParent: "l2" }), worker("l2", "working", { _rawParent: "l1" })];
  const { groups, plain } = Layout.family(ws);
  assert.deepEqual(groups.map((g) => [g.host._rawId, g.own.map((w) => w._rawId)]), [["lead", ["k1", "k2"]]]);
  assert.deepEqual(plain.map((w) => w._rawId), ["x", "l1", "l2"]);
  const sizes = { worker: () => ({ w: 150, h: 46 }), name: { w: 120, h: 50 }, more: null };
  for (const split of [false, true]) {
    const { moons } = Layout.system(ws.slice(0, 4), { planet: "Saturno", mini: false, u: 1, side: "l", split, sizes, memory: {} });
    assert.deepEqual(["lead", "k1", "k2"].map((id) => moons.get(id).side), ["l", "l", "l"]);
    assert.equal(moons.get("x").side, split ? "r" : "l");
  }
});

test("projects keep their angle, and the one that grew is the one that moves", () => {
  const memory = new Map(), on = (band, a, s = 0) => ({ x: 500 + 300 * Math.cos(a * Math.PI / 180) + s, y: 400 + 250 * Math.sin(a * Math.PI / 180) });
  const item = (id, w) => ({ id, band: 0, weight: w, pad: 2, forms: [{ key: "r", cost: () => 0, boxes: [{ x: -w, r: w, y: -50, b: 50 }] }] });
  const run = (items) => { const plan = Layout.arrange(items, { W: 1000, H: 800, on, want: [[0, 40, 180]], taken: [], memory }); Layout.remember(memory, plan); return plan; };
  run([item("a", 60), item("b", 60)]);
  const before = memory.get("a").angle;
  assert.equal(run([item("a", 60), item("b", 60), item("c", 60)]).trouble, 0);
  assert.equal(memory.get("a").angle, before);
  assert.equal(run([item("a", 60), item("b", 190), item("c", 60)]).trouble, 0);
  assert.equal(memory.get("a").angle, before);
});

test("verifiers render as probes around the reviewed moon (or planet when gone) and both panels link each other with escaping", () => {
  const nowMs = Date.parse("2026-12-17T12:00:00Z");
  const raw = {
    generated_at: "2026-12-17T12:00:00Z",
    centrals: [],
    projects: [{ id: "vesapa-galaxy", planet: "Saturno", last_activity: "2026-12-17T11:55:00Z" }],
    workers: [
      {
        slug: "feat-impl",
        alias: "Titán",
        project: "vesapa-galaxy",
        role: "worker",
        live: true,
        state: "working",
        steps: [7, 7],
        created_at: "2026-12-17T11:00:00Z",
      },
      {
        slug: 'ver"><img src=x onerror=alert("v")>',
        alias: "Cassini",
        project: "vesapa-galaxy",
        role: "worker",
        reviews: "feat-impl",
        live: true,
        state: "working",
        steps: [5, 12],
        created_at: "2026-12-17T11:20:00Z",
      },
      {
        slug: "ver-orphan",
        alias: "Huygens",
        project: "vesapa-galaxy",
        role: "worker",
        reviews: 'gone"><script>alert("r")</script>',
        live: true,
        state: "working",
        steps: [7, 3],
        created_at: "2026-12-17T11:30:00Z",
      },
    ],
    closed: [],
  };

  const adapted = Galaxy.adaptLiveState(raw, nowMs);
  const bySlug = Object.fromEntries(adapted.workers.map((w) => [w._rawId, w]));

  // 7/7 stays working (does not mean finished); invalid [7, 3] becomes null.
  assert.equal(bySlug["feat-impl"].state, "working");
  assert.deepEqual(bySlug["feat-impl"].steps, [7, 7]);
  assert.equal(bySlug["feat-impl"].kind, "worker");
  assert.ok(Galaxy.workerLabel(bySlug["feat-impl"]).includes("7/7"));

  // A worker with `reviews` becomes kind "verificador" even when `role` is "worker".
  const ver = bySlug['ver"><img src=x onerror=alert("v")>'];
  const orphan = bySlug["ver-orphan"];
  assert.equal(ver.kind, "verificador");
  assert.equal(orphan.kind, "verificador");
  assert.equal(orphan.steps, null);

  // Probe SVG renders solar cells (capped at 6 cells even for 5/12) and moon phase renders full disc for 7/7.
  const probeSvg = Galaxy.shapeOf(ver, 14);
  assert.ok(probeSvg.includes("bus"), "verifier must render as a probe");
  assert.equal((probeSvg.match(/class="cell/g) || []).length, 6);
  assert.ok(Galaxy.shapeOf(bySlug["feat-impl"], 18).includes("<path class=\"lit\""));

  // Layout puts `ver` around `feat-impl` and hangs `ver-orphan` directly from the planet.
  const { groups, plain } = Layout.family(adapted.workers);
  assert.deepEqual(
    groups.map((g) => [g.host._rawId, g.own.map((w) => w._rawId)]),
    [["feat-impl", [ver._rawId]]]
  );
  assert.deepEqual(plain.map((w) => w._rawId), ["ver-orphan"]);

  // Panel of each says who reviews whom, with full HTML escaping.
  const targetPanel = Galaxy.renderPanelHtml(bySlug["feat-impl"], adapted, nowMs, { isLive: true });
  const verPanel = Galaxy.renderPanelHtml(ver, adapted, nowMs, { isLive: true });
  const orphanPanel = Galaxy.renderPanelHtml(orphan, adapted, nowMs, { isLive: true });
  assertNoUnescapedMarkup(targetPanel, "reviewed panel");
  assertNoUnescapedMarkup(verPanel, "verifier panel");
  assertNoUnescapedMarkup(orphanPanel, "orphan verifier panel");

  assert.ok(targetPanel.includes("<dt>Revisado por</dt>"));
  assert.ok(targetPanel.includes("&lt;img src=x onerror=alert(&quot;v&quot;)&gt;"));
  assert.ok(verPanel.includes("<dt>Revisa a</dt>"));
  assert.ok(verPanel.includes("feat-impl"));
  assert.ok(orphanPanel.includes("<dt>Revisa a</dt>"));
  assert.ok(orphanPanel.includes("&lt;script&gt;alert(&quot;r&quot;)&lt;/script&gt;"));

  // List also escapes `reviews`
  const listHtml = Galaxy.renderListHtml(adapted, nowMs, { isLive: true });
  assertNoUnescapedMarkup(listHtml, "list with verifiers");
  assert.ok(listHtml.includes("revisa feat-impl"));
  assert.ok(listHtml.includes("revisa gone&quot;&gt;&lt;script&gt;alert(&quot;r&quot;)&lt;/script&gt;"));

  // Invalid steps shapes all normalize to null.
  for (const bad of [[7, 3], [1, 0], [0, 0], [100, 100], [1, 100], [-1, 5], [1.5, 5], ["3", "7"], [1, 2, 3]]) {
    const s = Galaxy.adaptLiveState({
      generated_at: "2026-12-17T12:00:00Z",
      centrals: [],
      projects: [],
      workers: [{ slug: "w", state: "working", steps: bad }],
      closed: [],
    }, nowMs);
    assert.equal(s.workers[0].steps, null, `expected null for steps=${JSON.stringify(bad)}`);
  }
});

test("star takes twice its old size when there is room and caps planet growth at 1.24x", () => {
  assert.deepEqual(Layout.SUN, [2, 1.8, 1.6, 1.4, 1.2, 1]);
  const W = 1600, H = 900, sun = { x: 800, y: 450 };
  const on = (_, a) => ({ x: sun.x + 480 * Math.cos((a * Math.PI) / 180), y: sun.y + 260 * Math.sin((a * Math.PI) / 180) });
  const taken = (k) => {
    const e = 40 * k * (Layout.starReach(k) + 0.05);
    return [{ x: sun.x - e, r: sun.x + e, y: sun.y - e, b: sun.y + e }];
  };
  const items = (g) => [{
    id: "p1", band: 0, weight: 2, pad: 4,
    forms: [{ key: "r", cost: () => 0, boxes: [{ x: -80 * g, r: 80 * g, y: -60 * g, b: 60 * g }] }],
  }];

  const standard = Layout.fitStar({ W, H, on, want: [[180, 0]], memory: new Map(), growth: [2, 1.8, 1.6, 1.4, 1.2, 1, 0.9, 0.8], items, taken });
  assert.equal(standard.star, 2);
  assert.equal(standard.grown, 1.2);
  assert.equal(standard.plan.trouble, 0);

  // Even when a growth step sits right above the 1.24 cap (2 * 0.62), it is skipped while the star is at 2x.
  const boundary = Layout.fitStar({ W, H, on, want: [[180, 0]], memory: new Map(), growth: [2, 1.25, 1.24, 1.2, 1], items, taken });
  assert.equal(boundary.star, 2);
  assert.equal(boundary.grown, 1.24);
  assert.equal(boundary.plan.trouble, 0);
});

test("star goes first, shrinks to the largest size that fits, and never drops below 1x", () => {
  const W = 1000, H = 800, sun = { x: 500, y: 400 };
  // A single point on the orbit makes the horizontal clearance to the star exact.
  const on = () => ({ x: 760, y: 400 });
  const taken = (k) => [{ x: sun.x - 100 * k, r: sun.x + 100 * k, y: sun.y - 100 * k, b: sun.y + 100 * k }];
  const box = (half) => (g) => [{
    id: "p1", band: 0, weight: 2, pad: 0,
    forms: [{ key: "r", cost: () => 0, boxes: [{ x: -half * g, r: half * g, y: -40 * g, b: 40 * g }] }],
  }];

  // Clearance between star edge (500 + 200 = 700) and planet center (760) is 60px:
  // at half=55, g=1.2 needs 66px (collides) while g=1 needs 55px (fits), so the planet gives up growth before the star shrinks.
  const gaveUpGrowth = Layout.fitStar({ W, H, on, want: [[0]], memory: new Map(), growth: [2, 1.6, 1.2, 1, 0.9, 0.8], items: box(55), taken });
  assert.equal(gaveUpGrowth.star, 2);
  assert.equal(gaveUpGrowth.grown, 1);
  assert.equal(gaveUpGrowth.plan.trouble, 0);

  // At half=95, clearance needs 260 - 100*k >= 95 => k <= 1.65, so the star picks 1.6 (largest smaller size that fits).
  const smallerStar = Layout.fitStar({ W, H, on, want: [[0]], memory: new Map(), growth: [2, 1.6, 1.2, 1, 0.9, 0.8], items: box(95), taken });
  assert.equal(smallerStar.star, 1.6);
  assert.equal(smallerStar.grown, 1);
  assert.equal(smallerStar.plan.trouble, 0);

  // At half=180, even k=1 gives 160px clearance: planets only shrink below 1 after the star has reached 1x.
  const crowded = Layout.fitStar({ W, H, on, want: [[0]], memory: new Map(), growth: [1, 0.9, 0.8], items: box(180), taken });
  assert.equal(crowded.star, 1);
  assert.equal(crowded.grown, 0.8);
  assert.equal(crowded.plan.trouble, 0);

  // When nothing fits at all, the star still never goes below 1x.
  const impossible = Layout.fitStar({ W, H, on, want: [[0]], memory: new Map(), growth: [1, 0.9, 0.8], items: box(240), taken });
  assert.equal(impossible.star, 1);
  assert.ok(impossible.plan.trouble > 0);

  // In a vertical window with limited room above the star, the star only grows as far as that top space allows.
  const tallTaken = (k) => {
    const e = 50 * k;
    return [{ x: 400 - e, r: 400 + e, y: 80 - e, b: 80 + e }];
  };
  const tall = Layout.fitStar({ W: 800, H: 1200, on: () => ({ x: 400, y: 700 }), want: [[90]], memory: new Map(), growth: [1], items: box(40), taken: tallTaken });
  assert.equal(tall.star, 1.4, "80 - 50*1.6 = 0 (< 2), while 80 - 50*1.4 = 10 (>= 2)");
  assert.equal(tall.plan.trouble, 0);
});

test("closed task stars never land under the sun and move out if the sun grows over their old spot", () => {
  const W = 1600, H = 900;
  const star = { x: 848, y: 450, r: 80, clear: 120 };
  const stars = Array.from({ length: 30 }, (_, i) => ({ id: `task-${i}`, name: `task-${i}`, at: "12:00" }));
  const spots = Galaxy.scatter({ W, H }, stars, undefined, { busy: [], star, homes: new Map() });
  assert.equal(spots.length, 30);
  for (const s of spots) {
    assert.ok(
      Math.hypot(s.x - star.x, s.y - star.y) >= star.clear + 24,
      `closed star ${s.star.id} at (${s.x}, ${s.y}) landed inside the sun clearance`
    );
  }

  // A star remembered inside the larger sun's disc/halo must be evicted rather than kept underneath it.
  const homes = new Map([["under-sun", { x: (star.x + 30) / W, y: (star.y - 20) / H }]]);
  const moved = Galaxy.scatter({ W, H }, [{ id: "under-sun", name: "under-sun", at: "12:00" }], undefined, { busy: [], star, homes });
  assert.equal(moved.length, 1);
  assert.ok(Math.hypot(moved[0].x - star.x, moved[0].y - star.y) >= star.clear + 24);

  // Without `clear`, scatter still falls back to `r * 1.75 + 24` around the star.
  const fallbackStar = { x: 848, y: 450, r: 80 };
  const fallback = Galaxy.scatter({ W, H }, [{ id: "under-sun", name: "under-sun", at: "12:00" }], undefined, { busy: [], star: fallbackStar, homes });
  assert.equal(fallback.length, 1);
  assert.ok(Math.hypot(fallback[0].x - fallbackStar.x, fallback[0].y - fallbackStar.y) >= fallbackStar.r * 1.75 + 24);
});

test("strict arrange stops at the first item that cannot fit without changing cases that fit at once", () => {
  const W = 800, H = 600, on = () => ({ x: 400, y: 300 });
  const taken = [{ x: 300, r: 500, y: 200, b: 400 }];
  const make = (id) => ({ id, band: 0, weight: 1, pad: 0, forms: [{ key: "r", cost: () => 0, boxes: [{ x: -40, r: 40, y: -40, b: 40 }] }] });
  const failing = Layout.arrange([make("a"), make("b"), make("c")], { W, H, on, want: [[0]], taken, memory: new Map(), strict: true });
  assert.ok(failing.trouble > 0);
  assert.equal(failing.out.size, 1, "gives up on the first colliding item instead of placing the rest");

  const okOn = (_, a) => ({ x: 400 + 240 * Math.cos((a * Math.PI) / 180), y: 300 + 180 * Math.sin((a * Math.PI) / 180) });
  const opts = { W, H, on: okOn, want: [[0, 180]], taken, memory: new Map() };
  const normal = Layout.arrange([make("a"), make("b")], opts);
  const strict = Layout.arrange([make("a"), make("b")], { ...opts, strict: true });
  assert.equal(strict.trouble, 0);
  assert.equal(strict.out.get("a").angle, normal.out.get("a").angle);
  assert.equal(strict.out.get("b").angle, normal.out.get("b").angle);
});

test("fitStar still reaches 2x when only another placement order or dropping stale memory fits", () => {
  const W = 1000, H = 600;
  // Two pockets on the orbit: right pocket (around 0 deg) is full height; left pocket (around 180 deg) is 120px tall.
  const on = (_, a) => ({ x: 500 + 300 * Math.cos((a * Math.PI) / 180), y: 300 });
  const taken = (k) => [
    { x: 500 - 100 * k, r: 500 + 100 * k, y: 2, b: 598 },
    { x: 2, r: 300, y: 2, b: 240 },
    { x: 2, r: 300, y: 360, b: 598 },
  ];
  // `big` (higher weight) fits in both pockets and grabs the right pocket first in weight order, blocking `tall` (which
  // only fits in the right pocket). Reverse order places `tall` on the right and `big` on the left.
  const items = () => [
    { id: "big", band: 0, weight: 5, pad: 0, forms: [{ key: "r", cost: () => 0, boxes: [{ x: -95, r: 95, y: -40, b: 40 }] }] },
    { id: "tall", band: 0, weight: 1, pad: 0, forms: [{ key: "r", cost: () => 0, boxes: [{ x: -95, r: 95, y: -100, b: 100 }] }] },
  ];

  const fresh = Layout.fitStar({ W, H, on, want: [[0]], memory: new Map(), growth: [1], items, taken });
  assert.equal(fresh.star, 2);
  assert.equal(fresh.plan.trouble, 0);

  // Even when stale memory locks `big` at 0 deg (blocking `tall`), fitStar tries empty-memory orders and grows back to 2x.
  const stale = new Map([["big", { band: 0, angle: 0, key: "r", area: 190 * 80 }]]);
  const grownBack = Layout.fitStar({ W, H, on, want: [[0]], memory: stale, growth: [1], items, taken });
  assert.equal(grownBack.star, 2);
  assert.equal(grownBack.plan.trouble, 0);
});

/* ── Designs ───────────────────────────────────────────────────────── */
const Board = require("./shared/board.js");
const art = (file, width = 800, height = 600, version = 1, hasPrevious = false) => ({ file, width, height, version, hasPrevious });

test("artboards stand in a row, and the version before a change beside its own one", () => {
  const list = [art("01-a.html", 800, 600, 2, true), art("02-b.html", 400, 700)];
  assert.deepEqual(Board.places(list, null).map((p) => [p.file, p.was, p.x]), [["01-a.html", false, 0], ["02-b.html", false, 960]]);
  assert.deepEqual(Board.places(list, "01-a.html").map((p) => [p.file, p.was, p.x]), [["01-a.html", true, 0], ["01-a.html", false, 880], ["02-b.html", false, 1840]]);
  assert.equal(Board.places(list, "02-b.html").length, 2, "without a previous version there is nothing to show");
});

test("the camera fits what it is asked for, inside the board, and never past 150%", () => {
  const places = Board.places([art("01-a.html", 1280, 800), art("02-b.html", 390, 844)], null);
  for (const [W, H] of [[1200, 800], [760, 500], [3000, 2000]]) {
    for (const some of [places, [places[1]]]) {
      const c = Board.fit(some, W, H);
      assert.ok(c.s <= 1.5);
      for (const p of some) {
        assert.ok(c.x + p.x * c.s >= 39 && c.x + (p.x + p.w) * c.s <= W - 39, `${W}x${H} width`);
        assert.ok(c.y >= 30 && c.y + p.h * c.s <= H - 60, `${W}x${H} height`);
      }
    }
  }
  assert.equal(Board.fit([{ x: 0, w: 200, h: 200 }], 3000, 3000).s, 1.5);
  assert.deepEqual(Board.fit([], 800, 600), { x: 0, y: 0, s: 1 });
});

test("zooming keeps what is under the pointer, within limits; panning only moves", () => {
  const cam = { x: 40, y: -20, s: 0.5 }, world = (c, x, y) => [(x - c.x) / c.s, (y - c.y) / c.s];
  for (const k of [1.25, 0.8, 3, 0.01, 1000]) {
    const next = Board.zoomAt(cam, k, 300, 200);
    assert.ok(next.s >= Board.MIN && next.s <= Board.MAX);
    world(next, 300, 200).forEach((v, i) => assert.ok(Math.abs(v - world(cam, 300, 200)[i]) < 1e-6));
  }
  assert.deepEqual(Board.pan(cam, 10, -5), { x: 50, y: -25, s: 0.5 });
  assert.ok(Board.wheelFactor(-100) > 1 && Board.wheelFactor(100) < 1);
  assert.equal(Board.wheelFactor(10000), Board.wheelFactor(120), "one notch never jumps too far");
  assert.deepEqual(Board.pointAt({ left: 100, top: 50, width: 400, height: 200 }, 200, 100), { x: 25, y: 25 });
  assert.deepEqual(Board.pointAt({ left: 100, top: 50, width: 400, height: 200 }, 0, 999), { x: 0, y: 100 });
});

test("only what changed is loaded again", () => {
  const before = [art("01-a.html"), art("02-b.html", 800, 600, 1, true)];
  const loaded = new Map([["01-a.html", 1], ["02-b.html", 1]]);
  assert.deepEqual(Board.frames(loaded, Board.places(before, null), before), { load: [], drop: [] });
  const after = [art("01-a.html"), art("02-b.html", 800, 600, 2, true)];
  assert.deepEqual(Board.frames(loaded, Board.places(after, null), after), { load: ["02-b.html"], drop: [] });
  assert.deepEqual(Board.frames(loaded, Board.places(after, "02-b.html"), after), { load: ["was:02-b.html", "02-b.html"], drop: [] });
  assert.deepEqual(Board.frames(new Map([...loaded, ["was:02-b.html", 1]]), Board.places(before, null), before), { load: [], drop: ["was:02-b.html"] });
  assert.deepEqual(Board.changed(new Map(loaded), after), ["02-b.html"]);
  assert.deepEqual(Board.changed(new Map(), after), [], "the first sight of a design is not a change");
  assert.deepEqual(Board.changed(new Map(loaded), [...before, art("03-c.html")]), []);
  assert.equal(Board.frameUrl("login-new", "01-a.html", 3, false), "/design/login-new/01-a.html?v=3");
  assert.equal(Board.frameUrl("login-new", "01-a.html", 3, true), "/design/login-new/previous/01-a.html?v=3");
});

test("what is happening with a request comes from the state", () => {
  const design = (live, isOpen) => ({ designer: live === null ? null : { live }, artboards: [{ _rawFile: "01-a.html", isOpen }] });
  const asked = { _rawFile: "01-a.html", done: false };
  assert.equal(Board.progress(design(true, false), asked), "arrived");
  assert.equal(Board.progress(design(true, true), asked), "working");
  assert.equal(Board.progress(design(false, true), asked), "no-designer");
  assert.equal(Board.progress(design(null, false), asked), "no-designer");
  assert.equal(Board.progress(design(null, false), { ...asked, done: true }), "done");
});

test("every text of a design is escaped once, and only active ones leave marks", () => {
  const hostile = '"><img src=x onerror=alert(1)> &';
  const sc = Galaxy.adaptLiveState({
    projects: [{ id: hostile }],
    designs: [{ id: hostile, project: hostile, brief: hostile, designer: { run: hostile, live: true }, artboards: [{ file: hostile, title: hostile, tradeoff: hostile, width: "9", version: 2 }], requests: [{ n: 1, file: hostile, text: hostile, x: "1", y: 2, done: false }] }],
    broken_designs: [{ id: hostile }],
  });
  const [d] = sc.designs, once = Galaxy.escapeHtml(hostile);
  for (const text of [d.id, d.project, d.brief, d.designer.run, d.artboards[0].file, d.artboards[0].title, d.artboards[0].tradeoff, d.requests[0].text, sc.brokenDesigns[0]]) assert.equal(text, once);
  assert.equal(d._rawId, hostile);
  assert.equal(d.requests[0].x, null, "a point that is not a number is no point");
  assert.equal(sc.projects[0].designs.length, 1);
  const marks = Galaxy.designMarks(sc.projects[0].designs);
  assert.ok(!marks.includes("<img") && marks.includes('class="p-design wait"'));
  assert.equal(Galaxy.designMarks(Galaxy.adaptLiveState({ projects: [{ id: "a" }] }).projects[0].designs), "");
});

test("the frames of the artboards never get scripts or the origin of the map", () => {
  const dir = path.dirname(fileURLToPath(import.meta.url));
  const files = ["index.html", "page.js", ...fs.readdirSync(path.join(dir, "shared")).map((f) => `shared/${f}`)];
  for (const file of files) assert.doesNotMatch(fs.readFileSync(path.join(dir, file), "utf8"), /allow-(scripts|same-origin)/, file);
  const view = fs.readFileSync(path.join(dir, "shared/designs.js"), "utf8");
  const frames = view.match(/createElement\("iframe"\)|<iframe[^>]*>/g), sandboxes = view.match(/setAttribute\("sandbox", ""\)|<iframe sandbox=""[ >]/g);
  assert.ok(frames.length && sandboxes.length === frames.length, "every frame is sandboxed");
  assert.doesNotMatch(view, /srcdoc|\.sandbox\b|removeAttribute\("sandbox"\)/);
});

const viewSource = () => fs.readFileSync(path.join(path.dirname(fileURLToPath(import.meta.url)), "shared/designs.js"), "utf8");
// The one frame that takes the mouse and the keyboard: the page of "Recorrer", which has to scroll.
const WALK_FRAME = /\/\* walk frame \*\/[\s\S]*?\/\* end of walk frame \*\//g;

test("the keyboard does not get into the frames of the board", () => {
  const view = viewSource().replace(WALK_FRAME, "");
  const frames = view.match(/createElement\("iframe"\)|<iframe[^>]*>/g);
  for (const [made, markup] of [[/setAttribute\("inert", ""\)/g, / inert[ >]/], [/setAttribute\("tabindex", "-1"\)/g, /tabindex="-1"/]]) {
    assert.equal((view.match(made) || []).length + frames.filter((f) => markup.test(f)).length, frames.length);
  }
  assert.doesNotMatch(view, /removeAttribute\("(inert|tabindex)"\)/);
});

test("only the walk has a frame that takes the mouse, sandboxed as the others", () => {
  const found = viewSource().match(WALK_FRAME) || [];
  assert.equal(found.length, 1);
  const [walk] = found;
  assert.equal(walk.match(/createElement\("iframe"\)/g).length, 1);
  assert.match(walk, /setAttribute\("sandbox", ""\)/);
  assert.doesNotMatch(walk, /inert|allow|srcdoc/);
});

test("a walk has the width of the artboard, scaled down to fit and never up, and the height of a screen", () => {
  for (const [width, W, H] of [[1440, 1412, 1152], [1440, 1412, 2427], [1280, 2500, 1300], [390, 1412, 2427], [4000, 760, 900], [1920, 1412, 2427]]) {
    const { s, w, h } = Board.walkSize(width, W, H);
    assert.equal(w, width);
    assert.equal(s, Math.min(1, W / width));
    assert.ok(w * s <= W + 1e-6 && h * s <= H + 1e-6, `${width} in ${W}x${H} fits`);
    // The page tells the walk from the board by this height, so no walk is taller.
    assert.ok(h <= 3000);
    if (H / s < 3000) assert.ok(H - h * s < 1, "as tall as the space there is");
    else assert.equal(h, 3000);
  }
});

test("a proposal much taller than the board is shown to its width, from its top", () => {
  const long = [{ x: 0, w: 1440, h: 9000 }], W = 1080, H = 800;
  const c = Board.read(long, W, H);
  assert.ok(Math.abs(c.s - (W - 80) / 1440) < 1e-9);
  assert.ok(Math.abs(c.x - 40) < 1e-9 && c.y > 0 && c.y < 80, "the top is in sight");
  assert.ok(long[0].h * c.s > 2 * H, "the rest is reached with the wheel");
  // Never past its real size.
  assert.equal(Board.read([{ x: 0, w: 390, h: 6000 }], 1600, 800).s, 1);
  // The usual sizes are shown whole, as before.
  for (const some of [[{ x: 0, w: 1280, h: 800 }], [{ x: 0, w: 390, h: 844 }], [{ x: 0, w: 1440, h: 900 }]]) assert.deepEqual(Board.read(some, W, H), Board.fit(some, W, H));
  // And everything can be seen at once, even the longest.
  const all = Board.fit([{ x: 0, w: 4000, h: 12000 }], 760, 470);
  assert.ok(12000 * all.s <= 470);
});
