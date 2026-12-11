// Noir rail: the whole left rail in one mod. 56px collapsed (tiles, pips, tooltips),
// 320px expanded (wordmark, named rows, the agents inbox below the spaces). Toggle: bottom button or the
// "toggle" command (ctrl-shift-b), both layout.resize {id:"sidebar"}.
// Git/reorder/menu behavior comes from vesapa-spaces; colors are kept by space id in
// shared "space.colors" (same names as vesapa) and mapped to noir SPACE_COLORS.

import { View, div, image } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { spaces, machines, agents, panes, run, openOverlay, exec, hc, shared, watchFolder, window, layout, updates, nextCommand, settings, readTextFile, appHome, setShared } from "herdr";
import { C, F, S, icon, mark, machineProfile, machineIcon } from "./noir.js";
import { Inbox } from "./inbox.js";

const RAIL = 56, OPEN = 320;
const CREST_RATIO = 198 / 86;
const FALLBACK = 60000;

function find(node, id) {
  if (node?.id === id) return node;
  for (const child of node?.children ?? []) {
    const found = find(child, id);
    if (found) return found;
  }
  return null;
}
const layoutPx = () => find(layout(), "sidebar")?.size?.px ?? RAIL;

function place(s, ps) {
  const tabs = new Set((s.tabs ?? []).map((c) => c.id));
  return ps.find((p) => tabs.has(p.tab) && p.cwd)?.cwd || s.folder;
}
const where = (s, ps) => JSON.stringify([s.machine ?? null, place(s, ps)]);
const base = (path) => path.replace(/\/+$/, "").split("/").pop();

export default class NoirRail extends View {
  // Which brand this computer wears (see machineProfile in noir.js): per machine, never committed.
  loadLocalIdentity(cx) {
    cx.spawn(async () => {
      const text = await readTextFile(`${appHome()}/local-machine.json`);
      let id = null;
      try { id = text ? (JSON.parse(text).identity ?? null) : null; } catch { id = null; }
      if ((shared("noir.local") ?? null) !== id) setShared("noir.local", id);
    });
  }

  init(_props, cx) {
    this.git = {};
    this.checked = {};
    this.unsure = new Set();
    this.pending = new Set();
    this.busy = {};
    this.ready = {};
    this.at = {};
    this.watching = new Set();
    this.shown = new Set(spaces().map((s) => s.id));
    this.born = {};
    this.pressed = null;
    this.over = null;
    this.width = null;
    this.height = null;
    this.known = [];
    this.folded = new Set(JSON.parse(localStorage.getItem("machines.folded") ?? "[]"));
    this.inbox = new Inbox();
    this.inbox.init(cx);
    this.refreshMachines(cx);
    this.loadLocalIdentity(cx);
    cx.timer.every(15000, (cx) => this.refreshMachines(cx));
    cx.timer.every(250, (cx) => this.checkNew(cx));
    cx.spawn(async (cx) => {
      for (;;) {
        const c = await nextCommand();
        if (c === "toggle") this.toggle();
        cx.notify();
      }
    });
  }

  // Measured width first (the edge can be dragged), the layout's px before the first layout.
  collapsed() {
    const z = settings()?.zoom || 1;
    const w = this.width != null ? this.width / z : layoutPx();
    return w < 160;
  }

  toggle() {
    run("layout.resize", { id: "sidebar", px: this.collapsed() ? OPEN : RAIL });
  }

  refreshMachines(cx) {
    cx.spawn(async (cx) => {
      try {
        const r = await hc(["machine", "ls", "--json"]);
        if (r.code === 0) this.known = (JSON.parse(r.stdout).machines ?? []).filter((m) => !m.temporary);
      } catch {}
      cx.notify();
    });
  }

  checkNew(cx) {
    const now = Date.now();
    const sp = spaces();
    for (const s of sp) if (!this.shown.has(s.id)) this.born[s.id] ??= now;
    const due = this.due(now, sp, panes());
    if (due.size) this.refreshGit(due, cx);
    if (sp.some((s) => !this.shown.has(s.id))) cx.notify();
  }

  due(now, sp, ps) {
    const at = {};
    for (const s of sp) at[s.id] = where(s, ps);
    const keys = new Set(Object.values(at).filter((k) => JSON.parse(k)[1]));
    const due = new Set([...keys].filter((k) => !(k in this.git)));
    for (const [id, k] of Object.entries(at)) if (this.at[id] && this.at[id] !== k && keys.has(k)) due.add(k);
    this.at = at;
    const spaceOf = {};
    for (const s of sp) for (const t of s.tabs ?? []) spaceOf[t.id] = s;
    const busy = {};
    for (const p of ps) {
      if (!p.terminal || !spaceOf[p.tab]) continue;
      busy[p.pane] = p.status === "working" || !(p.program?.shell || p.program?.agent);
      if (this.busy[p.pane] && !busy[p.pane]) this.sameRepo(at[spaceOf[p.tab].id], keys).forEach((k) => due.add(k));
    }
    this.busy = busy;
    for (const m of machines()) {
      const ready = m.layout === "ready";
      if (ready && this.ready[m.name] === false) for (const k of keys) if (JSON.parse(k)[0] === m.name) due.add(k);
      this.ready[m.name] = ready;
    }
    if (window()?.active) {
      for (const k of keys) {
        const asks = this.git[k] || this.unsure.has(k);
        if (asks && !this.folded.has(JSON.parse(k)[0]) && now - (this.checked[k] ?? 0) > FALLBACK) due.add(k);
      }
    }
    return due;
  }

  sameRepo(key, keys) {
    const repo = this.git[key]?.repo;
    return [key, ...(repo ? [...keys].filter((k) => this.git[k]?.repo === repo) : [])];
  }

  refreshGit(keys, cx) {
    for (const k of keys) this.pending.add(k);
    if (this.refreshing) return;
    this.refreshing = true;
    cx.spawn(async (cx) => {
      while (this.pending.size) {
        const keys = [...this.pending];
        this.pending.clear();
        for (const key of keys) await this.check(key, cx);
      }
      const used = new Set(Object.values(this.git).filter(Boolean).map((g) => JSON.parse(g.repo)).filter(([on]) => !on).map(([, repo]) => repo));
      for (const repo of this.watching) if (!used.has(repo)) this.watching.delete(repo);
      this.refreshing = false;
      cx.notify();
    });
  }

  async check(key, cx) {
    const [on, cwd] = JSON.parse(key);
    this.checked[key] = Date.now();
    this.unsure.delete(key);
    try {
      const r = await exec("git", ["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain=v2", "--branch"], { cwd, on });
      if (r.code !== 0) {
        if (!/not a git repository/i.test(r.stderr)) this.unsure.add(key);
        this.git[key] = null;
        return;
      }
      const top = await exec("git", ["rev-parse", "--show-toplevel"], { cwd, on });
      const common = await exec("git", ["rev-parse", "--path-format=absolute", "--git-common-dir"], { cwd, on });
      const repo = common.stdout.trim();
      const name = repo.endsWith("/.git") ? base(repo.slice(0, -5)) : base(repo).replace(/\.git$/, "");
      const info = { name, branch: null, ahead: 0, behind: 0, repo: JSON.stringify([on, repo]), linked: repo !== `${top.stdout.trim()}/.git` };
      for (const line of r.stdout.split("\n")) {
        if (line.startsWith("# branch.head ")) info.branch = line.slice(14);
        else if (line.startsWith("# branch.ab ")) {
          const [a, b] = line.slice(12).split(" ");
          info.ahead = Math.abs(parseInt(a, 10)) || 0;
          info.behind = Math.abs(parseInt(b, 10)) || 0;
        }
      }
      this.git[key] = info;
      if (!on) this.watch(repo, cx);
    } catch {
      this.git[key] ??= null;
      this.unsure.add(key);
    }
  }

  watch(repo, cx) {
    if (this.watching.has(repo)) return;
    this.watching.add(repo);
    cx.spawn(async (cx) => {
      try {
        while (this.watching.has(repo)) {
          await watchFolder(repo);
          const mine = JSON.stringify([null, repo]);
          if (this.watching.has(repo)) this.refreshGit(Object.keys(this.git).filter((k) => this.git[k]?.repo === mine), cx);
        }
      } catch { this.watching.delete(repo); }
    });
  }

  menu(w) {
    openOverlay({ mod: "vesapa-menu", kind: "popup", width: 200, height: 260, props: { tab: "space", target: { id: w.id } } });
  }

  // Spaces in order, worktree spaces moved under their main checkout's.
  ordered() {
    const sp = spaces(), ps = panes();
    const ready = (w) => this.shown.has(w.id) || where(w, ps) in this.git || Date.now() - (this.born[w.id] ??= Date.now()) > 1500;
    for (const w of sp) if (!this.shown.has(w.id) && ready(w)) this.shown.add(w.id);
    const list = sp.map((w, i) => ({ w, i, g: this.git[where(w, ps)] ?? null })).filter((r) => this.shown.has(r.w.id));
    const mains = new Set(list.filter((r) => r.g && !r.g.linked).map((r) => r.g.repo));
    const nested = (r) => r.g?.linked && mains.has(r.g.repo);
    const out = [];
    const placed = new Set();
    for (const r of list) {
      if (nested(r)) continue;
      out.push(r);
      if (!r.g || r.g.linked || placed.has(r.g.repo)) continue;
      placed.add(r.g.repo);
      list.filter((k) => nested(k) && k.g.repo === r.g.repo).forEach((k) => out.push(k));
    }
    return out;
  }

  // ---- drawing -------------------------------------------------------------

  tile(w, on, open, profile) {
    const info = agents().filter((a) => a.space === w.id);
    const blocked = info.some((a) => a.status === "blocked") || w.status === "blocked";
    const working = info.filter((a) => a.status === "working").length;
    const done = info.some((a) => a.status === "done") || w.status === "done";
    const pip = blocked ? "blocked" : working ? "working" : done ? "done" : null;
    return { pip, working, blocked, el: div().relative().size(32).flex_none().flex().items_center().justify_center()
      .rounded(S.r).border(1).border_color(on ? profile.accent : C.border).bg(on ? C.crust : C.base)
      .font_family(F.serif).font_semibold().text_size(15).text_color(C.text)
      .child(div().absolute().left(0).top(0).bottom(0).w(3).bg(profile.accent))
      .child([...w.name][0]?.toUpperCase() ?? "?")
      // Pip: crust disc behind it so it cuts out of the tile corner.
      .when(Boolean(pip), (el) => el.child(div().absolute().top(-4).right(-4).size(12).rounded_full().bg(C.crust).flex().items_center().justify_center().child(mark("noir-rail", pip, 10)))) };
  }

  second(g, w, t, on) {
    const sub = on ? C.text : C.subtle;
    const branch = g?.branch ?? "";
    const row = h_flex().gap(6).items_center().min_w(0).font_family(F.mono).text_size(12).line_height("16px").text_color(sub);
    if (t.blocked) row.child(div().flex_none().text_color(C.gold).child("◆ needs you"));
    if (branch) row.child(div().min_w(0).truncate().child(branch));
    if (g?.ahead > 0) row.child(div().flex_none().text_color(C.green).child(`↑${g.ahead}`));
    if (g?.behind > 0) row.child(div().flex_none().text_color(C.love).child(`↓${g.behind}`));
    if (t.working && !t.blocked) row.child(div().flex_none().child(`${branch ? "· " : ""}${t.working} working`));
    return row;
  }

  space({ w, i, g }, open, profile) {
    const on = w.active;
    const t = this.tile(w, on, open, profile);
    const tip = [profile.shortLabel, w.name, g?.branch].filter(Boolean).join(" · ");
    const tabsCount = (w.tabs ?? []).length;
    return div().id(`space-${w.id}`).relative().w_full().h(40).flex_none().flex().items_center()
      .when(on, (el) => el.bg(profile.select))
      .when(!on, (el) => el.hover((s) => s.bg(open ? C.surface : C.crust)))
      .when(!open, (el) => el.tooltip(tip))
      .when(this.pressed === i && this.over !== i, (el) => el.opacity(0.5))
      .when(this.pressed !== null && this.over === i && this.pressed !== i, (el) => el.child(
        div().absolute().left(0).right(0).h(2).bg(C.iris).when(this.pressed < i, (l) => l.bottom(0)).when(this.pressed > i, (l) => l.top(0))))
      .on_mouse_down("left", () => { this.pressed = i; this.over = i; })
      .on_mouse_move((_e, cx) => {
        const source = spaces()[this.pressed];
        const over = source && (source.machine ?? null) === (w.machine ?? null) ? i : null;
        if (this.pressed !== null && this.over !== over) { this.over = over; cx.notify(); }
      })
      .on_mouse_up("left", (_e, cx) => {
        const from = this.pressed, over = this.over;
        this.pressed = null; this.over = null;
        if (from !== null && over === i && from !== i) run("space.move", { id: spaces()[from].id, index: i + 1 });
        else if (from === i) run("space.select", { id: w.id });
        cx.notify();
      })
      .on_mouse_down("right", () => this.menu(w))
      .when(on, (el) => el.child(div().absolute().left(0).top(4).bottom(4).w(3).bg(profile.accent)))
      .child(div().w(RAIL).h_full().flex_none().flex().items_center().justify_center().child(t.el))
      .when(open, (el) => el.child(v_flex().flex_1().min_w(0).gap(3).pr(12)
        .child(h_flex().gap(6).items_center().min_w(0)
          .child(div().flex_1().min_w(0).truncate().font_family(F.sans).text_size(14).line_height("16px").font_semibold().text_color(C.text).child(w.name))
          .child(div().flex_none().font_family(F.mono).text_size(10).line_height("14px").text_color(C.subtle).child(`${tabsCount}t`)))
        .child(this.second(g, w, t, on))));
  }

  machineRow(m, open, folded, count, profile) {
    const remote = m !== null;
    const machine = remote ? this.known.find((k) => k.name === m) : null;
    const connected = !remote || machine?.state === "connected" || machines().some((k) => k.name === m && k.layout === "ready");
    const logoBox = div().size(22).flex_none().flex().items_center().justify_center()
      .rounded(S.r).bg(profile.tint).border(1).border_color(profile.border)
      .child(machineIcon("noir-rail", profile, 12));
    return div().id(`machine-${m ?? "local"}`).w_full().h(30).flex_none().flex().items_center().cursor_pointer()
      .when(!open, (el) => el.tooltip(profile.label))
      .on_click((_e, cx) => {
        folded ? this.folded.delete(m) : this.folded.add(m);
        localStorage.setItem("machines.folded", JSON.stringify([...this.folded]));
        cx.notify();
      })
      .child(div().w(RAIL).h_full().flex_none().flex().items_center().justify_center().child(logoBox))
      .when(open, (el) => el
        .child(div().flex_1().min_w(0).truncate().font_family(F.mono).text_size(11).font_semibold().text_color(profile.ink).child(profile.label))
        .when(remote && !connected, (el) => el.child(div().flex_none().pr(6).font_family(F.mono).text_size(10).text_color(C.muted).child((machine?.state ?? "offline").replace(/_/g, " "))))
        .child(div().flex_none().mr(4).px(5).py(1).rounded(S.r).border(1).border_color(C.border)
          .font_family(F.mono).text_size(10).line_height("12px").text_color(C.subtle).child(String(count)))
        .when(connected, (el) => el.child(div().id(`machine-add-${m ?? "local"}`).size(22).mr(4).flex_none().flex().items_center().justify_center()
          .rounded(S.r).cursor_pointer().hover((s) => s.bg(C.overlay))
          .tooltip(remote ? `New space on ${m}` : "New space")
          .on_click((_e, cx) => {
            cx.stop_propagation();
            if (this.folded.has(m)) {
              this.folded.delete(m);
              localStorage.setItem("machines.folded", JSON.stringify([...this.folded]));
            }
            run("space.new", { machine: m ?? "" });
            cx.notify();
          })
          .child(icon("noir-rail", "plus", 12, C.subtle))))
        .child(div().pr(12).child(icon("noir-rail", folded ? "caret-right" : "caret-down", 10, C.muted))));
  }

  // Full-width row (New space): icon cell plus label when open.
  row(id, ic, label, action, open) {
    return div().id(id).relative().w_full().h(32).flex_none().flex().items_center().cursor_pointer()
      .hover((s) => s.bg(C.overlay)).on_click(action).when(!open, (el) => el.tooltip(label))
      .child(div().w(RAIL).h_full().flex_none().flex().items_center().justify_center().child(icon("noir-rail", ic, 14, C.subtle)))
      .when(open, (el) => el.child(div().flex_1().min_w(0).font_family(F.sans).text_size(13).text_color(C.subtle).child(label)));
  }

  // Bottom icon button: 32px wide in the open row, a 56x36 rail cell when collapsed.
  ibtn(id, ic, label, action, open, dot) {
    return div().id(id).relative().flex_none().h(open ? 32 : 36).w(open ? 32 : RAIL).flex().items_center().justify_center()
      .cursor_pointer().rounded(open ? S.r : 0).hover((s) => s.bg(C.overlay)).on_click(action).tooltip(label)
      .child(icon("noir-rail", ic, 16, C.subtle))
      .when(Boolean(dot), (el) => el.child(div().absolute().top(open ? 6 : 8).right(open ? 6 : 16).size(6).rounded_full().bg(C.rose)));
  }

  kbd(text, on = false) {
    return div().flex_none().px(5).h(18).flex().items_center().rounded(S.r).border(1)
      .border_color(on ? C.iris : C.border).text_size(11).line_height("14px").font_family(F.mono)
      .text_color(on ? C.iris : C.subtle).child(text);
  }

  bottom(open) {
    const items = [
      this.ibtn("search", "magnifying-glass", "Workspaces (Ctrl Shift K)", () => run("mod.open", { name: "noir-picker" }), open),
      this.ibtn("settings", "gear", "Settings", () => run("app.settings"), open, Boolean(updates().app.ready)),
      this.ibtn("toggle", "sidebar-simple", open ? "Contraer (Ctrl Shift B)" : "Expandir (Ctrl Shift B)", () => this.toggle(), open),
    ];
    if (!open) return v_flex().w_full().flex_none().border_t(1).border_color(C.border).py(4).items_center().children(items);
    const armed = Boolean(shared("vesapa.prefix"));
    return h_flex().w_full().flex_none().border_t(1).border_color(C.border).px(8).py(6).gap(2).items_center()
      .children(items)
      .child(div().flex_1())
      .child(h_flex().gap(6).items_center().font_family(F.mono).text_size(12).line_height("18px").text_color(C.subtle)
        .child(this.kbd("Ctrl A", armed)).child(div().child("prefix")).child(this.kbd("Ctrl Shift B")));
  }

  brand(open) {
    if (!open) {
      return div().w_full().h(40).flex_none().flex().items_center().justify_center().mb(6)
        .child(div().id("brand-toggle-mini").size(40).rounded(S.r).flex().items_center().justify_center()
          .cursor_pointer().hover((s) => s.bg(C.overlay)).on_click(() => this.toggle()).tooltip("Expandir (Ctrl Shift B)")
          .child(image("mods/noir-rail/icons/vsp-solo.png").size(34).flex_none()));
    }
    const z = settings()?.zoom || 1;
    const inner = (this.width != null ? this.width / z : OPEN) - 28;
    const logoW = Math.max(124, Math.min(200, Math.floor(inner - 118)));
    const logoH = Math.round(logoW / CREST_RATIO);
    const off = machines().filter((m) => m.layout === "unavailable").length;
    const sync = off === 0
      ? h_flex().gap(5).items_center().text_color(C.green).child(icon("noir-rail", "st-done", 9, C.green)).child(div().child("OPERANDO"))
      : h_flex().gap(5).items_center().text_color(C.gold).child(icon("noir-rail", "st-needs", 9, C.gold)).child(div().child(`OFFLINE ${off}`));
    return h_flex().id("brand-toggle").w_full().flex_none().px(14).pt(4).pb(12).mb(4).gap(12).items_center()
      .border_b(1).border_color(C.border).cursor_pointer().on_click(() => this.toggle()).tooltip("Contraer (Ctrl Shift B)")
      .child(image("mods/noir-rail/icons/vsp-crest.png").w(logoW).h(logoH).flex_none())
      .child(v_flex().flex_1().min_w(0).border_l(1).border_color(C.border).pl(10).gap(4).justify_center()
        .font_family(F.mono).text_size(10).line_height("12px")
        .child(div().font_semibold().text_color(C.love).child("HERDR"))
        .child(div().text_color(C.subtle).child("NOIR · 01"))
        .child(div().h(1).w(24).bg(C.border).my(2))
        .child(div().font_semibold().child(sync)));
  }

  render(cx) {
    const open = !this.collapsed();
    const rows = this.ordered();
    const remote = [...new Set([...rows.map((r) => r.w.machine).filter(Boolean), ...this.known.map((m) => m.name)])].sort();
    const names = [null, ...remote];
    let total = 0;
    const body = names.flatMap((m, n) => {
      const mine = rows.filter((r) => (r.w.machine ?? null) === m);
      const folded = this.folded.has(m);
      const profile = machineProfile(m);
      const out = [];
      if (n > 0 && open) { out.push(div().h(1).mx(16).my(6).bg(C.border).flex_none()); total += 15; }
      const group = [];
      // A lone local machine needs no header on the rail; with remotes every group has one.
      if (remote.length || open) { group.push(this.machineRow(m, open, folded, mine.length, profile)); total += 32; }
      if (!folded) { group.push(...mine.map((r) => this.space(r, open, profile))); total += 42 * mine.length; }
      if (group.length) {
        out.push(v_flex().id(`m-group-${m ?? "local"}`).relative().w_full().flex_none().gap(2)
          .children(group)
          .child(div().absolute().left(0).top(4).bottom(4).w(2).bg(profile.spine)));
        total += 2;
      }
      return out;
    });

    const d = this.inbox.prepare(cx);
    const vh = this.height ?? 800;
    const cap = open ? Math.max(160, Math.floor((vh - 260) * 0.55)) : Math.max(120, vh - 340);
    const spacesBox = v_flex().id("spaces").w_full().flex_none().h(Math.min(total, cap)).gap(2).overflow_y_scrollbar()
      .on_mouse_up("left", (_e, cx) => { this.pressed = null; cx.notify(); })
      .children(body);

    return v_flex().id("rail").size_full().min_h(0).bg(C.crust).border_r(1).border_color(C.border).pt(12).gap(2).font_medium()
      .on_size_change((size, cx) => {
        const h = size.height / (settings()?.zoom || 1);
        if (this.width !== size.width || this.height !== h) { this.width = size.width; this.height = h; cx.notify(); }
      })
      .child(this.brand(open))
      .child(spacesBox)
      .child(this.row("space-new", "plus", "New space", () => run("space.new"), open))
      .child(open ? this.inbox.panel(d) : v_flex().w_full().flex_1().min_h(0).overflow_y_scrollbar().child(this.inbox.marks(d) ?? div()))
      .child(this.bottom(open));
  }
}
