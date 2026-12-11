// Noir tab bar (48px): space crumb, tabs with a rose underline, + menu, Files/Changes toggles.
import { View, div, svg, image } from "gpui-kit";
import { h_flex } from "gpui-base";
import { spaces, panes, run, openOverlay, window, shared, layout, settings } from "herdr";
import { C, F, S, icon, mark, machineProfile, machineIcon } from "./noir.js";

const MOD = "noir-tabs";
const PREFIX_ARMED = "vesapa.prefix";

function find(node, id) {
  if (node?.id === id) return node;
  for (const child of node?.children ?? []) {
    const found = find(child, id);
    if (found) return found;
  }
  return null;
}

export default class Tabs extends View {
  init() {
    this.pressed = null;
    this.panels = JSON.parse(localStorage.getItem("panels") ?? "{}");
  }

  // The side panel is remembered per space (same behavior as vesapa-tabs).
  syncPanel(space, panel, body, enabled) {
    if (!space || !panel) return;
    const now = panel.hidden ? null : body?.active ?? null;
    if (space.id !== this.space) {
      const first = this.space === undefined;
      this.space = space.id; this.pending = null;
      if (!(first && !(space.id in this.panels))) {
        const stored = this.panels[space.id] ?? null, want = enabled.includes(stored) ? stored : null;
        if (want !== now) {
          this.pending = { want, until: Date.now() + 1000 };
          if (want) { run("layout.select", { stack: "panel-body", child: want }); run("layout.show", { id: "panel" }); }
          else run("layout.hide", { id: "panel" });
          return;
        }
      }
    }
    if (this.pending) {
      if (this.pending.want !== now && Date.now() < this.pending.until) return;
      this.pending = null;
    }
    if (this.panels[space.id] === now) return;
    this.panels[space.id] = now;
    localStorage.setItem("panels", JSON.stringify(this.panels));
  }

  render() {
    const space = spaces().find(p => p.active);
    const profile = machineProfile(space?.machine ?? null);
    const shown = space?.tabs ?? [];
    const stop = (_e, cx) => cx.stop_propagation();
    const armed = shared(PREFIX_ARMED) === true;
    const accent = armed ? C.gold : profile.accent;

    const ibtn = (id, name, action) => div().id(id).size(S.control).flex_none().flex().items_center().justify_center()
      .rounded(S.r).hover(s => s.bg(C.overlay)).on_mouse_down("left", stop).on_click(action)
      .child(icon(MOD, name, 16, C.subtle));

    const item = (c, i) => {
      const program = panes().find(p => p.tab === c.id && p.program?.agent)?.program ?? panes().find(p => p.tab === c.id)?.program;
      const name = /^tb\d+$/.test(c.name) ? program?.name ?? "Terminal" : c.name;
      const fg = c.active ? (armed ? C.gold : C.text) : C.subtle;
      return h_flex().id(`tab-${c.id}`).h_full().px(14).gap(8).items_center().flex_none().relative()
        .font_family(F.sans).text_size(13).text_color(fg)
        .when(c.active, el => el.font_semibold())
        .when(!c.active, el => el.hover(s => s.text_color(C.text)))
        .on_mouse_down("left", (e, cx) => { cx.stop_propagation(); this.pressed = i; if (e.click_count === 2) run("tab.rename", { id: c.id }); })
        .on_mouse_up("left", () => {
          const from = this.pressed; this.pressed = null;
          if (from !== null && from !== i) run("tab.move", { id: shown[from].id, index: space.tabs.findIndex(x => x.id === c.id) + 1 });
          else run("tab.select", { id: c.id });
        })
        .on_mouse_down("right", (_e, cx) => { cx.stop_propagation(); openOverlay({ mod: "vesapa-menu", kind: "popup", width: 200, props: { tab: "tab", target: { id: c.id, space: space.id } } }); })
        .when(Boolean(program?.icon), el => el.child(program.tint ? svg(program.icon).size(14).flex_none().text_color(fg) : image(program.icon).w(14).h(14).flex_none()))
        .child(div().max_w(170).truncate().child(c.zoomed ? `${name} Z` : name))
        .when(c.status && c.status !== "idle", el => el.child(mark(MOD, c.status, 10)))
        .when(c.active && armed, el => el.child(div().flex_none().px(5).h(18).flex().items_center().rounded(S.r).bg(C.overlay)
          .font_family(F.mono).text_size(11).text_color(C.gold).child("Ctrl A")))
        .when(c.active, el => el.child(div().id(`close-${c.id}`).size(18).flex_none().flex().items_center().justify_center().rounded(S.r)
          .hover(s => s.bg(C.overlay)).on_mouse_down("left", stop)
          .on_click((_e, cx) => { cx.stop_propagation(); run("tab.close", { id: c.id }); }).child(icon(MOD, "x", 12, fg)))
        )
        .when(c.active, el => el.child(div().absolute().left(0).right(0).bottom(0).h(2).bg(accent)));
    };

    const root = layout(), sidebar = find(root, "sidebar"), w = window();
    const lightsPadding = w?.platform === "macos" && w.titlebar === "none" && !w.fullscreen && root?.traffic_lights
      ? Math.max(10, (root.traffic_lights[0] + 64) / settings().zoom - (sidebar?.hidden ? 0 : sidebar?.size?.px ?? 0))
      : 0;
    const panel = find(root, "panel"), body = find(root, "panel-body");
    const enabled = shared("workspace.panels") ?? ["files", "changes"];
    this.syncPanel(space, panel, body, enabled);

    const panelButton = (id, name) => {
      const on = panel && !panel.hidden && body?.active === id;
      return div().id(`panel-${id}`).h_full().px(8).flex_none().flex().items_center().relative()
        .on_mouse_down("left", stop)
        .on_click(() => {
          if (on) run("layout.hide", { id: "panel" });
          else { run("layout.select", { stack: "panel-body", child: id }); run("layout.show", { id: "panel" }); }
        })
        .child(div().size(S.control).flex().items_center().justify_center().rounded(S.r).hover(s => s.bg(C.overlay))
          .child(icon(MOD, name, 16, on ? C.text : C.subtle)))
        .when(on, el => el.child(div().absolute().left(8).right(8).bottom(0).h(2).bg(C.rose)));
    };

    const winBtn = (id, label, action) => div().id(id).size(S.control).flex_none().flex().items_center().justify_center().rounded(S.r)
      .hover(s => s.bg(C.overlay)).on_mouse_down("left", stop).on_click(action).font_family(F.sans).text_size(14).text_color(C.subtle).child(label);

    const machinePill = h_flex().h(22).px(8).gap(6).items_center().flex_none().rounded(S.r)
      .bg(profile.tint).border(1).border_color(profile.border)
      .child(machineIcon(MOD, profile, 12))
      .child(div().font_family(F.mono).text_size(11).line_height("14px").font_semibold().text_color(profile.ink)
        .child(profile.pillLabel));

    return h_flex().size_full().min_w(0).pl(lightsPadding).items_center().bg(C.base).border_b(1).border_color(C.border).font_medium()
      .on_mouse_up("left", () => { this.pressed = null; })
      .on_scroll_wheel(e => { if (Math.abs(e.delta.y) >= 1) run(e.delta.y > 0 ? "tab.prev" : "tab.next"); })
      .child(h_flex().h_full().flex_none().items_center().gap(9).px(S.s3).border_r(1).border_color(C.border)
        .child(machinePill)
        .child(div().flex_none().font_family(F.mono).text_size(12).text_color(C.muted).child("/"))
        .child(div().max_w(220).truncate().font_family(F.serif).font_normal().text_size(20).text_color(C.text).child(space?.name ?? ""))
        .when(Boolean(space?.branch), el => el.child(div().max_w(160).truncate().font_family(F.mono).text_size(12).text_color(C.subtle).child(space.branch))))
      .child(h_flex().id("tab-scroll").flex_1().min_w(0).h_full().items_center().overflow_x_scrollbar()
        .children(shown.map(item))
        .child(div().px(S.s2).flex_none().child(ibtn("tab-new", "plus", () => openOverlay({ mod: "vesapa-new-menu", kind: "popup", width: 250, height: 512 })))))
      .child(h_flex().h_full().flex_none().items_center().px(S.s1)
        .when(enabled.includes("files"), el => el.child(panelButton("files", "folder")))
        .when(enabled.includes("changes"), el => el.child(panelButton("changes", "git-diff"))))
      .when(w?.buttons, el => el.child(h_flex().flex_none().gap(2).px(S.s2)
        .child(winBtn("minimize", "−", () => run("window.minimize")))
        .child(winBtn("maximize", "□", () => run("window.maximize")))
        .child(div().id("close-window").size(S.control).flex_none().flex().items_center().justify_center().rounded(S.r)
          .hover(s => s.bg(C.overlay)).on_mouse_down("left", stop).on_click(() => run("window.close")).child(icon(MOD, "x", 14, C.subtle)))));
  }
}
