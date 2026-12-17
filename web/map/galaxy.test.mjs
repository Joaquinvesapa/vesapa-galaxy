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

test("live page switches document.title on disconnect and restores it on reconnect", () => {
  assert.equal(Galaxy.liveTitle(false), "Galaxia de agentes");
  assert.equal(Galaxy.liveTitle(true), "Galaxia sin conexión");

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

  const src = fs.readFileSync(GALAXY_JS_PATH, "utf8");
  vm.runInNewContext(src, sandbox, { filename: GALAXY_JS_PATH });
  sandbox.Galaxy.mount({ id: "01", render() { return {}; } });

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

test("ships only fly for what happened between two states", () => {
  const scene = (...workers) => ({ workers });
  const fly = (a, b) => Galaxy.flightsBetween(scene(...a), scene(...b)).map((x) => x.dir + (x.review ? ":review" : ""));
  assert.deepEqual(fly([worker("a")], [worker("a")]), []);
  assert.deepEqual(fly([], [worker("a")]), ["out"], "a new worker got an order");
  assert.deepEqual(fly([], [worker("a", "review")]), [], "it was already over when it showed up");
  assert.deepEqual(fly([worker("a", "review")], [worker("a")]), ["out"], "back to work");
  assert.deepEqual(fly([worker("a")], [worker("a", "review")]), ["back:review"]);
  assert.deepEqual(fly([worker("a")], [worker("a", "stopped")]), ["back"]);
  assert.deepEqual(fly([worker("a", "stopped")], [worker("a", "review")]), [], "a late report is not another trip");
  assert.deepEqual(fly([worker("a")], [worker("a", "needs")]), [], "whoever needs the user waits at its planet");
  assert.deepEqual(fly([worker("a")], []), []);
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
