// Noir agents inbox, as a module of noir-rail: state, timers and the pieces the rail draws
// (expanded: title, meta, filter tabs, status sections and cards; collapsed: agent marks).
import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { agents, terminals, spaces, run, hc, setAgentOrder } from "herdr";
import { C, F, S, STATUS, icon, mark, machineProfile, machineFromAddress, machineIcon } from "./noir.js";
import { agentIcon, agentLabel, cleanTitle } from "./agents.js";

const MOD = "noir-rail";
const RANK = { blocked: 3, working: 2, done: 1, idle: 0 };
// error counts as blocked: it needs someone.
const norm = (s) => (s === "error" ? "blocked" : s);
const FILTERS = [
  { id: "all", label: "All" },
  { id: "blocked", label: "Needs you", mark: true },
  { id: "working", label: "Working" },
  { id: "done", label: "Done" },
];

function duration(ms) {
  const m = Math.floor(ms / 60000);
  if (m < 1) return "<1m";
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  return h < 24 ? `${h}h` : `${Math.floor(h / 24)}d`;
}

const mono = (el) => el.font_family(F.mono);
const sans = (el) => el.font_family(F.sans);

function machineChip(profile) {
  return h_flex().h(17).px(5).gap(4).items_center().flex_none().rounded(S.r)
    .bg(profile.tint).border(1).border_color(profile.border)
    .child(machineIcon(MOD, profile, 9))
    .child(div().font_family(F.mono).text_size(10).line_height("12px").font_semibold().text_color(profile.ink)
      .child(profile.shortLabel));
}

function button(id, label, primary, onClick) {
  return div().id(id).h(S.control).px(12).flex().items_center().rounded(S.r).cursor_pointer()
    .text_size(13).font_family(F.sans).text_color(primary ? C.text : C.subtle)
    .when(primary, (el) => el.bg(C.overlay).border(1).border_color(C.border)
      .hover((s) => s.bg(C.selection)))
    .when(!primary, (el) => el.hover((s) => s.bg(C.overlay).text_color(C.text)))
    .on_click((_e, cx) => { cx.stop_propagation(); onClick(); })
    .child(label);
}

export class Inbox {
  init(cx) {
    this.filter = localStorage.getItem("filter") ?? "all";
    this.idleOpen = false;
    this.hovered = null;
    this.excerpt = {};
    this.asked = {};
    this.changed = JSON.parse(localStorage.getItem("changed") ?? "{}");
    // Durations tick; blocked excerpts refresh slowly while something is blocked.
    cx.timer.every(30000, (cx) => cx.notify());
    cx.timer.every(5000, (cx) => {
      for (const a of agents()) if (norm(a.status) === "blocked") this.read(cx, a.address);
    });
  }

  read(cx, address) {
    cx.spawn(async (cx) => {
      try {
        const r = await hc(["read", address, "--lines", "6"]);
        const lines = (r.stdout ?? "").split("\n").map((l) => l.trimEnd()).filter((l) => l.trim());
        this.excerpt[address] = lines.slice(-2);
      } catch (_e) { /* keep the last excerpt */ }
      cx.notify();
    });
  }

  track(list, now) {
    let dirty = false;
    for (const a of list) {
      const s = a.status === "done" ? "idle" : norm(a.status);
      if (this.changed[a.address]?.s === s) continue;
      this.changed[a.address] = { s, at: now };
      dirty = true;
    }
    if (!dirty) return;
    const listed = new Set(list.map((a) => a.address));
    for (const [k, c] of Object.entries(this.changed)) if (!listed.has(k) && now - c.at > 30 * 86400000) delete this.changed[k];
    localStorage.setItem("changed", JSON.stringify(this.changed));
  }

  // A done agent you are looking at turns idle; it stays in Done until you leave it.
  rank(a) {
    const s = norm(a.status);
    if (a.address === this.held?.address && this.held.rank === RANK.done && s === "idle") return RANK.done;
    return RANK[s] ?? 0;
  }

  tree(all, addr) {
    const walk = (p, depth) => all.filter((k) => k.parent === p && k.state === "live")
      .flatMap((k) => [{ t: k, depth }, ...walk(k.address, depth + 1)]);
    return walk(addr, 0);
  }

  subRow(s, listed) {
    const k = s.t;
    const raw = listed.get(k.address) ?? k.status;
    const st = raw === "error" ? "blocked" : raw === "done" ? "idle" : raw;
    return h_flex().id(`sub-${k.address}`).mt(6).ml(16 + s.depth * 12).gap(8).items_center()
      .cursor_pointer().text_size(12).font_family(F.sans).text_color(C.subtle)
      .on_click((_e, cx) => { cx.stop_propagation(); run("terminal.peek", { terminal: k.address }); })
      .child(div().font_family(F.mono).text_color(C.subtle).child("└"))
      .child(mark(MOD, st, 10))
      .when(Boolean(agentIcon(k, 12)), (el) => el.child(agentIcon(k, 12)))
      .child(div().min_w(0).truncate().child(cleanTitle(k.name || k.template || k.title) || k.program?.name || k.address));
  }

  section(status, count) {
    return h_flex().px(16).pt(16).pb(6).gap(8).items_center().flex_none()
      .child(mark(MOD, status, 10))
      .child(div().text_size(11).font_family(F.mono).font_semibold().text_color(C.subtle)
        .child(`${STATUS[status].label.toUpperCase()}  ${count}`));
  }

  card(a, all, listed, where, now) {
    const status = this.rank(a) === RANK.done ? "done" : norm(a.status);
    const blocked = status === "blocked";
    const sel = a.focused;
    const subs = this.tree(all, a.address);
    const profile = machineProfile(machineFromAddress(a.address));
    const at = this.changed[a.address]?.at;
    const lines = this.excerpt[a.address];
    const edge = sel ? profile.accent : blocked ? C.gold : null;
    const hover = this.hovered === a.address;
    const name = a.pane_name || cleanTitle(a.title) || a.program?.name || a.space_name || a.address;
    const glyph = agentIcon(a, 14);
    // Text under the name lines up with it: 10 (mark) + 8 + 14 (icon) + 8, or 18 without an icon.
    const indent = glyph ? 40 : 18;
    return h_flex().id(`ag-${a.address}`).w_full().flex_none().border_t(1).border_color(C.border)
      .cursor_pointer()
      .bg(sel ? profile.select : C.crust + "00")
      .when(!sel, (el) => el.hover((s) => s.bg(C.surface)))
      .on_hover((on, cx) => {
        if (on) this.hovered = a.address;
        else if (this.hovered === a.address) this.hovered = null;
        cx.notify();
      })
      .on_click(() => run("agent.focus", { terminal: a.address }))
      .child(div().w(3).flex_none().self_stretch().bg(edge ?? C.crust + "00"))
      .child(v_flex().flex_1().min_w(0).py(12).pl(13).pr(16)
        .child(h_flex().gap(8).items_center()
          .child(mark(MOD, status, 10))
          .when(Boolean(glyph), (el) => el.child(glyph))
          .child(div().flex_1().min_w(0).truncate().text_size(14).font_family(F.sans).font_semibold().text_color(C.text).child(name))
          .when(a.pinned || hover, (el) => el.child(div().id(`pin-${a.address}`).flex_none().cursor_pointer()
            .on_click((_e, cx) => {
              cx.stop_propagation();
              run("terminal.pin", { terminal: a.address, pinned: !a.pinned });
              this.hovered = null;
              cx.notify();
            })
            .child(icon(MOD, "push-pin", 12, a.pinned ? C.text : C.subtle))))
          .when(Boolean(at), (el) => el.child(div().flex_none().text_size(12).font_family(F.mono)
            .text_color(sel ? C.text : C.subtle).child(duration(now - at)))))
        .child(h_flex().mt(3).ml(indent).gap(6).items_center().min_w(0)
          .child(machineChip(profile))
          .child(div().flex_1().min_w(0).truncate().text_size(11).font_family(F.mono)
            .text_color(sel ? C.text : C.subtle).child(where)))
        .when(blocked && lines?.length > 0, (el) => el.child(
          v_flex().mt(8).ml(indent).px(8).py(6).bg(C.base).border(1).border_color(C.border).rounded(S.r)
            .text_size(12).font_family(F.mono).text_color(C.text)
            .children(lines.map((l) => div().truncate().child(l)))))
        .when(blocked, (el) => el.child(h_flex().mt(10).ml(indent).gap(8)
          .child(button(`go-${a.address}`, "Go to agent", true, () => run("agent.focus", { terminal: a.address })))
          .child(button(`peek-${a.address}`, "Peek", false, () => run("terminal.peek", { terminal: a.address })))))
        .children(subs.map((s) => this.subRow(s, listed))));
  }

  // Shared work for both modes: tracking, excerpts, grouping, navigation order.
  // Returns the data the draw helpers need.
  prepare(cx) {
    const list0 = agents();
    const all = terminals();
    const now = Date.now();
    this.track(list0, now);
    const cur = list0.find((a) => a.focused);
    if (!cur || cur.address !== this.held?.address || cur.status !== "idle")
      this.held = cur ? { address: cur.address, rank: RANK[norm(cur.status)] ?? 0 } : null;
    const listed = new Map(list0.map((a) => [a.address, a.status]));

    // Blocked excerpts: once per blocked episode, then the slow timer.
    for (const a of list0) {
      const key = norm(a.status) === "blocked" ? `b${this.changed[a.address]?.at ?? 0}` : null;
      if (key && this.asked[a.address] !== key) { this.asked[a.address] = key; this.read(cx, a.address); }
      if (!key) delete this.asked[a.address];
    }

    const order = (x, y) => Number(y.pinned) - Number(x.pinned) || y.seq - x.seq;
    const groups = { blocked: [], working: [], done: [], idle: [] };
    for (const a of list0) groups[["idle", "done", "working", "blocked"][this.rank(a)]].push(a);
    for (const k of Object.keys(groups)) groups[k].sort(order);

    const f = this.filter;
    const shownKeys = f === "all" ? ["blocked", "working", "done"] : [f];
    const idleShown = f === "all" && groups.idle.length > 0;
    const visible = shownKeys.flatMap((k) => groups[k]);
    const ordered = idleShown && this.idleOpen ? [...visible, ...groups.idle] : visible;
    setAgentOrder(ordered.map((a) => a.address));
    return { list0, all, now, listed, groups, shownKeys, idleShown };
  }

  // Collapsed rail: one mark per non-idle agent (blocked, working, done), then "+N" idle.
  marks(d) {
    const live = [...d.groups.blocked, ...d.groups.working, ...d.groups.done];
    const idle = d.groups.idle.length;
    if (!live.length && !idle) return null;
    return v_flex().w_full().flex_none().items_center().gap(4).pt(10).mt(6).border_t(1).border_color(C.border).font_medium()
      .children(live.map((a) => {
        const status = this.rank(a) === RANK.done ? "done" : norm(a.status);
        const name = a.pane_name || cleanTitle(a.title) || a.program?.name || a.space_name || a.address;
        const glyph = agentIcon(a, 14);
        const profile = machineProfile(machineFromAddress(a.address));
        return div().id(`am-${a.address}`).relative().w(36).h(28).flex_none().flex().items_center().justify_center().gap(4).rounded(S.r).cursor_pointer()
          .bg(a.focused ? profile.select : C.crust).when(!a.focused, (el) => el.hover((s) => s.bg(C.overlay)))
          .tooltip(`${profile.shortLabel} · ${name} · ${agentLabel(a)} · ${STATUS[status].label}`)
          .on_click(() => run("agent.focus", { terminal: a.address }))
          .child(div().absolute().left(0).top(4).bottom(4).w(2).bg(profile.accent))
          .child(mark(MOD, status, glyph ? 8 : 12))
          .when(Boolean(glyph), (el) => el.child(glyph));
      }))
      .when(idle > 0, (el) => el.child(div().font_family(F.mono).text_size(11).line_height("16px").text_color(C.muted).child(`+${idle}`)));
  }

  // Expanded rail: the agents section, scrolling on its own below the spaces.
  panel(d) {
    const { list0, all, now, listed, groups, shownKeys, idleShown } = d;
    const f = this.filter;
    const needs = groups.blocked.length;
    const live = all.filter((t) => t.state === "live").length;
    const count = (id) => (id === "all" ? list0.length : groups[id].length);

    const tabs = h_flex().flex_none().px(6).mt(10).border_b(1).border_color(C.border)
      .children(FILTERS.map((t) => {
        const on = f === t.id;
        return div().id(`ft-${t.id}`).relative().px(10).py(9).flex().items_center().gap(6).cursor_pointer()
          .text_size(13).line_height("13px").font_family(F.sans).text_color(on ? C.text : C.subtle)
          .hover((s) => s.text_color(C.text))
          .on_click((_e, cx) => { this.filter = t.id; localStorage.setItem("filter", t.id); cx.notify(); })
          .when(t.mark, (el) => el.child(mark(MOD, "blocked", 9)))
          .child(t.label)
          .child(div().text_size(11).font_family(F.mono).text_color(C.muted).child(String(count(t.id))))
          .when(on, (el) => el.child(div().absolute().left(10).right(10).bottom(-1).h(2).bg(C.rose)));
      }));

    const rows = [];
    const sp = spaces();
    for (const k of shownKeys) {
      if (!groups[k].length) continue;
      rows.push(this.section(k, groups[k].length));
      for (const a of groups[k]) rows.push(this.card(a, all, listed, this.where(a, sp), now));
    }
    if (idleShown) {
      rows.push(h_flex().id("idle-toggle").w_full().flex_none().px(16).py(10).gap(8).items_center()
        .border_t(1).border_color(C.border).cursor_pointer().text_size(13).font_family(F.sans).text_color(C.subtle)
        .hover((s) => s.bg(C.overlay).text_color(C.text))
        .on_click((_e, cx) => { this.idleOpen = !this.idleOpen; cx.notify(); })
        .child(icon(MOD, this.idleOpen ? "caret-down" : "caret-right", 12, C.subtle))
        .child(mark(MOD, "idle", 10))
        .child(`${groups.idle.length} idle`));
      if (this.idleOpen) for (const a of groups.idle) rows.push(this.card(a, all, listed, this.where(a, sp), now));
    }

    const empty = list0.length === 0;
    return v_flex().w_full().flex_1().min_h(120).mt(6).border_t(1).border_color(C.border).font_medium()
      .child(v_flex().flex_none().px(16).pt(14)
        .child(h_flex().gap(6).items_baseline().text_size(20).line_height("28px").font_family(F.serif).font_normal().text_color(C.text)
          .child(div().child("Agents"))
          .child(div().italic().text_color(C.rose).child("inbox")))
        .child(div().mt(2).text_size(12).line_height("18px").font_family(F.mono).text_color(C.subtle)
          .child(`${live} terminals · ${sp.length} spaces · ${needs} needs you`)))
      .child(tabs)
      .child(empty
        ? v_flex().flex_1().px(16).pt(24).gap(6)
          .child(div().text_size(20).font_family(F.serif).font_normal().text_color(C.text).child("Sin agentes"))
          .child(div().text_size(13).font_family(F.sans).text_color(C.subtle).child("Los agentes aparecen acá cuando reportan su estado."))
        : v_flex().id("ib-list").flex_1().min_h(0).pb(8).overflow_y_scrollbar().children(rows));
  }

  // "space › agent" (machine chip sits beside it).
  where(a) {
    return `${a.space_name} › ${agentLabel(a)}`;
  }
}
