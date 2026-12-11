// Noir workspace switcher ("01 Espejo del Rail"): mirrors noir-rail's machine identity
// and space tiles, lists spaces only (resuming each space's last active tab on select),
// sorted by attention urgency within each machine group.
import { View, div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, ScrollHandle } from "gpui-base";
import { spaces, agents, panes, machines, run, props, closeOverlay, checking } from "herdr";
import { C, F, S, icon, mark, machineProfile, machineIcon } from "./noir.js";

const MOD = "noir-picker";
const URGENCY = { blocked: 0, done: 1, working: 2, idle: 3 };

function tabLabel(tab, allPanes) {
  if (!tab) return "";
  if (tab.named && tab.name && !/^tb\d+$/.test(tab.name)) return tab.name;
  const agentPane = allPanes.find((p) => p.tab === tab.id && p.program?.agent);
  if (agentPane?.program?.name) return agentPane.program.name;
  const programPane = allPanes.find((p) => p.tab === tab.id && p.program && !p.program.shell);
  if (programPane?.program?.name) return programPane.program.name;
  if (tab.name && !/^tb\d+$/.test(tab.name)) return tab.name;
  return allPanes.find((p) => p.tab === tab.id)?.program?.name ?? String(tab.index ?? 1);
}

function spaceInitial(name) {
  return [...(name ?? "")][0]?.toUpperCase() ?? "?";
}

export default class NoirPicker extends View {
  init(_props, cx) {
    this.query = "";
    this.machineFilter = "all";
    this.selectedIdx = 0;
    this.inputFocused = true;
    this.scroll = ScrollHandle.new();
    this.handle = cx.focus_handle();
    this.input = InputState.new({ placeholder: "Filter workspaces by name, branch or machine…" });
    this.input.on("change", (_e, cx) => {
      this.query = this.input.value();
      this.selectedIdx = 0;
      this.scroll.scroll_to_item(0);
      cx.notify();
    });
    this.input.on("submit", () => {
      const { flatItems } = this.compute();
      this.activate(flatItems[this.selectedIdx]);
    });
    this.input.on("focus", (_e, cx) => {
      this.inputFocused = true;
      cx.notify();
    });
    this.input.on("blur", (_e, cx) => {
      this.inputFocused = false;
      cx.notify();
    });
    if (!checking()) {
      this.input.focus();
      cx.timer.after(100, () => this.input.focus());
      cx.timer.after(600, () => this.input.focus());
    }
  }

  close() {
    const id = props()?.overlay;
    if (id) closeOverlay(id);
  }

  clearFilter(cx) {
    this.query = "";
    this.machineFilter = "all";
    this.selectedIdx = 0;
    this.input.set_value("");
    this.scroll.scroll_to_item(0);
    if (!checking()) this.input.focus();
    cx.notify();
  }

  activate(item) {
    if (!item) return;
    this.close();
    if (item.kind === "space") {
      run("space.select", { id: item.space.id });
    } else if (item.kind === "action") {
      run("space.new", { machine: item.machine });
    }
  }

  compute() {
    const allSpaces = spaces();
    const allAgents = agents();
    const allPanes = panes();
    const q = this.query.trim().toLowerCase();

    const byMachine = new Map();
    const remoteSet = new Set();
    let hasLocal = false;

    allSpaces.forEach((s, origIndex) => {
      const m = s.machine ?? null;
      if (m === null) hasLocal = true;
      else remoteSet.add(m);
      if (!byMachine.has(m)) byMachine.set(m, []);
      byMachine.get(m).push({ s, origIndex });
    });

    const machineKeys = [
      ...(hasLocal ? [null] : []),
      ...[...remoteSet].sort((a, b) => a.localeCompare(b)),
    ];

    const activeFilter =
      this.machineFilter === "all" || machineKeys.includes(this.machineFilter)
        ? this.machineFilter
        : "all";

    const groups = [];
    const flatItems = [];

    for (const m of machineKeys) {
      if (activeFilter !== "all" && m !== activeFilter) continue;
      const profile = machineProfile(m);
      const host = m ? `ssh · ${m}` : "local";

      const enriched = (byMachine.get(m) ?? [])
        .map(({ s, origIndex }) => {
          const tabs = s.tabs ?? [];
          const spaceAgents = allAgents.filter((a) => a.space === s.id);
          const blocked = s.status === "blocked" || spaceAgents.some((a) => a.status === "blocked");
          const working = spaceAgents.filter((a) => a.status === "working").length;
          const done = s.status === "done" || spaceAgents.some((a) => a.status === "done");
          const effectiveStatus = blocked
            ? "blocked"
            : done
              ? "done"
              : working > 0 || s.status === "working"
                ? "working"
                : (s.status ?? "idle");
          const pip = blocked
            ? "blocked"
            : working > 0 || s.status === "working"
              ? "working"
              : done
                ? "done"
                : null;
          const activeTab = tabs.find((t) => t.active) ?? tabs[0] ?? null;
          const lastTab = tabLabel(activeTab, allPanes);
          const tabNames = tabs.flatMap((t) => [t.name ?? "", tabLabel(t, allPanes)]);
          return {
            s,
            origIndex,
            blocked,
            working,
            done,
            effectiveStatus,
            pip,
            tabsCount: tabs.length,
            lastTab,
            tabNames,
          };
        })
        .filter((entry) => {
          if (!q) return true;
          const haystack = [
            entry.s.name ?? "",
            entry.s.branch ?? "",
            entry.s.folder ?? "",
            profile.label,
            profile.shortLabel,
            m ?? "local",
            host,
            ...entry.tabNames,
          ]
            .join(" ")
            .toLowerCase();
          return haystack.includes(q);
        })
        .sort((a, b) => {
          const diff = (URGENCY[a.effectiveStatus] ?? 3) - (URGENCY[b.effectiveStatus] ?? 3);
          return diff !== 0 ? diff : a.origIndex - b.origIndex;
        });

      if (enriched.length) {
        groups.push({ machine: m, profile, host, entries: enriched });
        for (const entry of enriched) {
          flatItems.push({ kind: "space", space: entry.s, entry, profile });
        }
      }
    }

    const actions = [];
    if (!q) {
      const local = machineProfile(null);
      actions.push({
        kind: "action",
        id: "new-local",
        label: `New workspace on ${local.label}`,
        machine: "",
        badge: local.shortLabel,
      });
      const onlineRemotes = [
        ...new Set(
          machines()
            .filter((m) => m.name && m.layout !== "unavailable")
            .map((m) => m.name),
        ),
      ].sort((a, b) => a.localeCompare(b));
      for (const name of onlineRemotes) {
        const prof = machineProfile(name);
        actions.push({
          kind: "action",
          id: `new-${name}`,
          label: `New workspace on ${prof.label}`,
          machine: name,
          badge: prof.shortLabel,
        });
      }
      for (const act of actions) flatItems.push(act);
    }

    return {
      allSpaces,
      byMachine,
      machineKeys,
      activeFilter,
      groups,
      actions,
      flatItems,
      spaceCount: groups.reduce((acc, g) => acc + g.entries.length, 0),
    };
  }

  kbd(text) {
    return div()
      .flex_none()
      .min_w(20)
      .h(18)
      .px(5)
      .flex()
      .items_center()
      .justify_center()
      .bg(C.base)
      .border(1)
      .border_color(C.border)
      .rounded(S.r)
      .font_family(F.mono)
      .text_size(10)
      .line_height("12px")
      .text_color(C.text)
      .child(text);
  }

  chip(id, label, count, active, activeStyle, onClick) {
    return h_flex()
      .id(id)
      .h(24)
      .px(8)
      .gap(6)
      .items_center()
      .flex_none()
      .rounded(S.r)
      .border(1)
      .cursor_pointer()
      .font_family(F.mono)
      .text_size(11)
      .line_height("14px")
      .font_semibold()
      .when(active, (el) =>
        el
          .bg(activeStyle.bg)
          .border_color(activeStyle.border)
          .text_color(activeStyle.ink),
      )
      .when(!active, (el) =>
        el
          .bg(C.surface)
          .border_color(C.border)
          .text_color(C.subtle)
          .hover((st) => st.bg(C.selection).text_color(C.text)),
      )
      .on_click(onClick)
      .child(div().child(label))
      .child(div().font_normal().text_color(C.subtle).child(String(count)));
  }

  render() {
    const data = this.compute();
    const { allSpaces, byMachine, machineKeys, activeFilter, groups, actions, flatItems, spaceCount } = data;
    const q = this.query.trim();

    if (flatItems.length === 0) {
      this.selectedIdx = 0;
    } else if (this.selectedIdx >= flatItems.length) {
      this.selectedIdx = flatItems.length - 1;
    } else if (this.selectedIdx < 0) {
      this.selectedIdx = 0;
    }

    // Build flat direct children for ScrollHandle.scroll_to_item(childIndex)
    // while keeping seamless 2px machine spines across each group.
    const resultChildren = [];
    const childIndexOfItem = new Map();
    let flatIdx = 0;

    if (spaceCount === 0 && (q || activeFilter !== "all")) {
      const emptyTitle = q
        ? `No workspaces match “${q}”`
        : `No workspaces on ${machineProfile(activeFilter).label}`;
      resultChildren.push(
        v_flex()
          .id("np-empty")
          .w_full()
          .px(24)
          .py(36)
          .items_center()
          .gap(10)
          .child(
            div()
              .font_family(F.serif)
              .text_size(17)
              .line_height("22px")
              .text_color(C.text)
              .child(emptyTitle),
          )
          .child(
            div()
              .font_family(F.sans)
              .text_size(13)
              .line_height("18px")
              .text_color(C.subtle)
              .child("Try a workspace name, git branch, or switch the machine filter."),
          )
          .child(
            div()
              .id("np-clear")
              .mt(4)
              .h(32)
              .px(14)
              .flex()
              .items_center()
              .justify_center()
              .rounded(S.r)
              .bg(C.surface)
              .border(1)
              .border_color(C.muted)
              .font_family(F.sans)
              .text_size(13)
              .line_height("18px")
              .font_medium()
              .text_color(C.text)
              .cursor_pointer()
              .hover((st) => st.bg(C.selection).border_color(C.subtle))
              .on_click((_e, cx) => this.clearFilter(cx))
              .child("Clear filter"),
          ),
      );
    } else {
      groups.forEach((group, groupIdx) => {
        const { profile, host, entries } = group;
        if (groupIdx > 0) {
          resultChildren.push(div().h(1).w_full().my(6).bg(C.border).flex_none());
        }

        // Machine group header (1:1 with noir-rail)
        const logoBox = div()
          .size(22)
          .flex_none()
          .flex()
          .items_center()
          .justify_center()
          .rounded(S.r)
          .bg(profile.tint)
          .border(1)
          .border_color(profile.border)
          .child(machineIcon(MOD, profile, 12));

        resultChildren.push(
          h_flex()
            .id(`np-group-${group.machine ?? "local"}`)
            .relative()
            .w_full()
            .h(30)
            .pl(14)
            .pr(16)
            .items_center()
            .justify_between()
            .flex_none()
            .child(div().absolute().left(0).top(4).bottom(0).w(2).bg(profile.spine))
            .child(
              h_flex()
                .items_center()
                .gap(8)
                .min_w(0)
                .child(logoBox)
                .child(
                  div()
                    .font_family(F.mono)
                    .text_size(11)
                    .line_height("14px")
                    .font_semibold()
                    .text_color(profile.ink)
                    .child(profile.label),
                )
                .child(
                  div()
                    .px(5)
                    .py(1)
                    .rounded(S.r)
                    .border(1)
                    .border_color(C.border)
                    .bg(C.surface)
                    .font_family(F.mono)
                    .text_size(10)
                    .line_height("12px")
                    .text_color(C.subtle)
                    .child(String(entries.length)),
                ),
            )
            .child(
              div()
                .flex_none()
                .font_family(F.mono)
                .text_size(11)
                .line_height("14px")
                .text_color(C.subtle)
                .child(host),
            ),
        );

        entries.forEach((entry, entryIdx) => {
          const item = flatItems[flatIdx];
          const sel = flatIdx === this.selectedIdx;
          const isLast = entryIdx === entries.length - 1;
          const { s, blocked, working, done, pip, tabsCount, lastTab } = entry;
          childIndexOfItem.set(flatIdx, resultChildren.length);
          flatIdx++;

          const tile = div()
            .relative()
            .size(32)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(S.r)
            .border(1)
            .border_color(sel || s.active ? profile.accent : C.border)
            .bg(sel || s.active ? C.crust : C.base)
            .child(div().absolute().left(0).top(0).bottom(0).w(3).bg(profile.accent))
            .child(
              div()
                .pl(2)
                .font_family(F.serif)
                .font_semibold()
                .text_size(15)
                .line_height("15px")
                .text_color(C.text)
                .child(spaceInitial(s.name)),
            )
            .when(Boolean(pip), (el) =>
              el.child(
                div()
                  .absolute()
                  .top(-4)
                  .right(-4)
                  .size(12)
                  .rounded_full()
                  .bg(sel ? profile.select : C.overlay)
                  .flex()
                  .items_center()
                  .justify_center()
                  .child(mark(MOD, pip, 10)),
              ),
            );

          const meta = h_flex()
            .items_center()
            .gap(8)
            .min_w(0)
            .font_family(F.mono)
            .text_size(12)
            .line_height("16px")
            .text_color(sel ? C.text : C.subtle);

          if (blocked) {
            meta.child(div().flex_none().font_semibold().text_color(C.gold).child("◆ needs you"));
          }
          if (s.branch) {
            meta.child(div().min_w(0).truncate().child(s.branch));
          }
          if (!blocked && working > 0) {
            meta.child(
              div()
                .flex_none()
                .text_color(C.blue)
                .child(`${s.branch ? "· " : ""}${working} working`),
            );
          }
          if (done && !blocked) {
            meta.child(div().flex_none().text_color(C.green).child("● done"));
          }

          resultChildren.push(
            h_flex()
              .id(`np-space-${s.id}`)
              .relative()
              .w_full()
              .min_h(52)
              .py(6)
              .pl(14)
              .pr(16)
              .gap(12)
              .items_center()
              .flex_none()
              .cursor_pointer()
              .child(div().absolute().left(0).top(0).bottom(isLast ? 4 : 0).w(2).bg(profile.spine))
              .when(sel, (el) =>
                el
                  .bg(profile.select)
                  .child(div().absolute().left(0).top(4).bottom(4).w(3).bg(profile.accent)),
              )
              .when(!sel, (el) => el.hover((st) => st.bg(C.surface)))
              .on_click(() => this.activate(item))
              .child(tile)
              .child(
                v_flex()
                  .flex_1()
                  .min_w(0)
                  .gap(3)
                  .child(
                    h_flex()
                      .items_center()
                      .gap(8)
                      .min_w(0)
                      .child(
                        div()
                          .min_w(0)
                          .truncate()
                          .font_family(F.sans)
                          .text_size(14)
                          .line_height("16px")
                          .font_semibold()
                          .text_color(C.text)
                          .child(s.name),
                      )
                      .child(
                        div()
                          .flex_none()
                          .font_family(F.mono)
                          .text_size(11)
                          .line_height("14px")
                          .text_color(C.subtle)
                          .child(`${tabsCount}t`),
                      )
                      .when(Boolean(s.active), (el) =>
                        el.child(
                          div()
                            .flex_none()
                            .h(16)
                            .px(5)
                            .flex()
                            .items_center()
                            .rounded(S.r)
                            .bg(profile.tint)
                            .border(1)
                            .border_color(profile.border)
                            .font_family(F.mono)
                            .text_size(10)
                            .line_height("12px")
                            .font_semibold()
                            .text_color(profile.ink)
                            .child("CURRENT"),
                        ),
                      ),
                  )
                  .child(meta),
              )
              .when(Boolean(lastTab), (el) =>
                el.child(
                  h_flex()
                    .flex_none()
                    .max_w(175)
                    .h(24)
                    .px(8)
                    .gap(6)
                    .items_center()
                    .rounded(S.r)
                    .bg(sel ? C.base : C.surface)
                    .border(1)
                    .border_color(sel ? profile.border : C.border)
                    .font_family(F.mono)
                    .text_size(11)
                    .line_height("14px")
                    .text_color(sel ? C.text : C.subtle)
                    .tooltip(`Resumes last active tab: ${lastTab}`)
                    .child(div().flex_none().font_semibold().text_color(profile.ink).child("↩"))
                    .child(div().min_w(0).truncate().child(lastTab)),
                ),
              ),
          );
        });
      });

      if (actions.length > 0) {
        if (groups.length > 0) {
          resultChildren.push(div().h(1).w_full().my(6).bg(C.border).flex_none());
        }
        for (const act of actions) {
          const item = flatItems[flatIdx];
          const sel = flatIdx === this.selectedIdx;
          childIndexOfItem.set(flatIdx, resultChildren.length);
          flatIdx++;

          resultChildren.push(
            h_flex()
              .id(`np-act-${act.id}`)
              .relative()
              .w_full()
              .h(36)
              .pl(14)
              .pr(16)
              .items_center()
              .justify_between()
              .flex_none()
              .cursor_pointer()
              .when(sel, (el) =>
                el
                  .bg(C.selection)
                  .child(div().absolute().left(0).top(4).bottom(4).w(3).bg(C.rose)),
              )
              .when(!sel, (el) => el.hover((st) => st.bg(C.selection)))
              .on_click(() => this.activate(item))
              .child(
                h_flex()
                  .items_center()
                  .gap(10)
                  .min_w(0)
                  .child(icon(MOD, "plus", 14, sel ? C.text : C.subtle))
                  .child(
                    div()
                      .truncate()
                      .font_family(F.sans)
                      .text_size(13)
                      .line_height("18px")
                      .font_medium()
                      .text_color(sel ? C.text : C.subtle)
                      .child(act.label),
                  ),
              )
              .child(
                div()
                  .flex_none()
                  .px(5)
                  .py(1)
                  .rounded(S.r)
                  .border(1)
                  .border_color(C.border)
                  .bg(C.surface)
                  .font_family(F.mono)
                  .text_size(10)
                  .line_height("12px")
                  .text_color(C.subtle)
                  .child(act.badge),
              ),
          );
        }
      }
    }

    const cycleOrder = ["all", ...machineKeys];
    const filterChips = [
      this.chip(
        "np-chip-all",
        "All",
        allSpaces.length,
        activeFilter === "all",
        { bg: C.selection, border: C.subtle, ink: C.text },
        (_e, cx) => {
          this.machineFilter = "all";
          this.selectedIdx = 0;
          this.scroll.scroll_to_item(0);
          if (!checking()) this.input.focus();
          cx.notify();
        },
      ),
      ...machineKeys.map((m) => {
        const prof = machineProfile(m);
        const count = (byMachine.get(m) ?? []).length;
        return this.chip(
          `np-chip-${m ?? "local"}`,
          prof.label,
          count,
          activeFilter === m,
          { bg: prof.tint, border: prof.border, ink: prof.ink },
          (_e, cx) => {
            this.machineFilter = m;
            this.selectedIdx = 0;
            this.scroll.scroll_to_item(0);
            if (!checking()) this.input.focus();
            cx.notify();
          },
        );
      }),
    ];

    const moveSelection = (delta, cx) => {
      if (!flatItems.length) return;
      this.selectedIdx = (this.selectedIdx + delta + flatItems.length) % flatItems.length;
      const targetChild = childIndexOfItem.get(this.selectedIdx);
      if (targetChild !== undefined) this.scroll.scroll_to_item(targetChild);
      cx.stop_propagation();
      cx.notify();
    };

    return v_flex()
      .id("noir-picker-host")
      .size_full()
      .on_mouse_down("left", () => this.close())
      .child(
        v_flex()
          .id("noir-picker")
          .track_focus(this.handle)
          .w_full()
          .max_h_full()
          .min_h(0)
          .bg(C.overlay)
          .border(1)
          .border_color(C.muted)
          .rounded(S.card)
          .shadow_lg()
          .overflow_hidden()
          .font_family(F.sans)
          .text_color(C.text)
          .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_key_down((e, cx) => {
        const k = e.key;
        const ctrl = Boolean(e.modifiers?.control);
        if (k === "escape") {
          cx.stop_propagation();
          this.close();
          return;
        }
        if (k === "down" || k === "arrowdown" || (ctrl && (k === "n" || k === "j"))) {
          moveSelection(1, cx);
          return;
        }
        if (k === "up" || k === "arrowup" || (ctrl && (k === "p" || k === "k"))) {
          moveSelection(-1, cx);
          return;
        }
        if (k === "tab") {
          cx.stop_propagation();
          if (cycleOrder.length > 1) {
            const idx = Math.max(0, cycleOrder.indexOf(activeFilter));
            const step = e.modifiers?.shift ? -1 : 1;
            this.machineFilter = cycleOrder[(idx + step + cycleOrder.length) % cycleOrder.length];
            this.selectedIdx = 0;
            this.scroll.scroll_to_item(0);
            if (!checking()) this.input.focus();
            cx.notify();
          }
          return;
        }
        if (k === "enter") {
          cx.stop_propagation();
          this.activate(flatItems[this.selectedIdx]);
        }
      })
      // Header
      .child(
        h_flex()
          .w_full()
          .flex_none()
          .px(16)
          .pt(14)
          .pb(10)
          .gap(12)
          .items_center()
          .justify_between()
          .child(
            h_flex()
              .items_baseline()
              .gap(10)
              .min_w(0)
              .child(
                div()
                  .font_family(F.serif)
                  .text_size(18)
                  .line_height("22px")
                  .font_semibold()
                  .text_color(C.text)
                  .child("Workspaces"),
              )
              .child(
                div()
                  .font_family(F.mono)
                  .text_size(11)
                  .line_height("14px")
                  .text_color(C.subtle)
                  .child("resumes last active tab"),
              ),
          )
          .child(
            div()
              .id("np-esc")
              .h(24)
              .px(7)
              .flex_none()
              .flex()
              .items_center()
              .justify_center()
              .bg(C.surface)
              .border(1)
              .border_color(C.border)
              .rounded(S.r)
              .font_family(F.mono)
              .text_size(11)
              .line_height("14px")
              .text_color(C.subtle)
              .cursor_pointer()
              .hover((st) => st.bg(C.selection).text_color(C.text))
              .on_click(() => this.close())
              .child("Esc"),
          ),
      )
      // Search & Machine Filter area
      .child(
        v_flex()
          .w_full()
          .flex_none()
          .px(16)
          .pb(12)
          .gap(10)
          .border_b(1)
          .border_color(C.border)
          .child(
            h_flex()
              .id("np-search-box")
              .w_full()
              .h(40)
              .px(12)
              .gap(10)
              .items_center()
              .bg(C.surface)
              .border(1)
              .border_color(this.inputFocused ? C.iris : C.muted)
              .rounded(S.r)
              .cursor_text()
              .on_mouse_down("left", () => {
                if (!checking()) this.input.focus();
              })
              .child(icon(MOD, "magnifying-glass", 15, C.subtle))
              .child(
                Input.new(this.input)
                  .flex_1()
                  .h_full()
                  .font_family(F.sans)
                  .text_size(14)
                  .text_color(C.text),
              )
              .child(
                div()
                  .flex_none()
                  .font_family(F.mono)
                  .text_size(11)
                  .line_height("14px")
                  .text_color(C.subtle)
                  .child(`${spaceCount} ${spaceCount === 1 ? "space" : "spaces"}`),
              ),
          )
          .child(
            h_flex()
              .w_full()
              .items_center()
              .justify_between()
              .gap(8)
              .child(h_flex().items_center().gap(6).flex_wrap().children(filterChips))
              .child(
                div()
                  .flex_none()
                  .font_family(F.mono)
                  .text_size(11)
                  .line_height("14px")
                  .text_color(C.subtle)
                  .child("sorted by attention"),
              ),
          ),
      )
      // Results list
      .child(
        v_flex()
          .id("np-results")
          .w_full()
          .flex_shrink_1()
          .min_h(0)
          .py(8)
          .overflow_y_scrollbar()
          .track_scroll(this.scroll)
          .children(resultChildren),
      )
      // Footer bar
      .child(
        h_flex()
          .w_full()
          .flex_none()
          .px(16)
          .py(10)
          .gap(12)
          .items_center()
          .justify_between()
          .bg(C.surface)
          .border_t(1)
          .border_color(C.border)
          .font_family(F.mono)
          .text_size(11)
          .line_height("14px")
          .text_color(C.subtle)
          .child(
            h_flex()
              .items_center()
              .gap(12)
              .child(
                h_flex()
                  .items_center()
                  .gap(5)
                  .child(this.kbd("↑"))
                  .child(this.kbd("↓"))
                  .child(div().child("navigate")),
              )
              .child(
                h_flex()
                  .items_center()
                  .gap(5)
                  .child(this.kbd("↵"))
                  .child(div().child("resume space")),
              )
              .child(
                h_flex()
                  .items_center()
                  .gap(5)
                  .child(this.kbd("Tab"))
                  .child(div().child("machine")),
              ),
          )
          .child(
            h_flex()
              .items_center()
              .gap(5)
              .child(this.kbd("Ctrl"))
              .child(this.kbd("A"))
              .child(this.kbd("W")),
          ),
      ),
    );
  }
}
