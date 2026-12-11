  isCentral() {
    const stage = find(layout(), "stage");
    if (stage?.active) return stage.active === "central";
    return shared("noir.central") === true;
  }

  openCentral() {
    vgSetShared("noir.central", true);
    run("layout.select", { stack: "stage", child: "central" });
  }

  openWork() {
    vgSetShared("noir.central", false);
    run("layout.select", { stack: "stage", child: "work" });
  }

  centralRow(open) {
    const on = this.isCentral();
    const st = shared("vesapa.orchestrator.status") ?? null;
    const needs = st?.needsInput ?? 0;
    const working = (st?.working ?? 0) + (st?.centralBusy ? 1 : 0);
    const failed = st?.failed ?? 0;
    const done = st?.done ?? 0;
    const pip = needs > 0 ? "blocked" : failed > 0 ? "error" : working > 0 ? "working" : done > 0 ? "done" : null;
    const tipParts = ["Central · Orquestador"];
    if (needs > 0) tipParts.push(`${needs} needs you`);
    if (working > 0) tipParts.push(`${working} working`);
    if (failed > 0) tipParts.push(`${failed} failed`);
    const subRow = h_flex().gap(6).items_center().min_w(0).font_family(F.mono).text_size(12).line_height("16px").text_color(on ? C.text : C.subtle);
    if (needs > 0) subRow.child(div().flex_none().text_color(C.gold).child(`◆ ${needs} needs you`));
    else if (failed > 0) subRow.child(div().flex_none().text_color(C.love).child(`■ ${failed} failed`));
    else if (working > 0) subRow.child(div().flex_none().text_color(C.blue).child(`${working} working`));
    else if (done > 0) subRow.child(div().flex_none().text_color(C.green).child(`${done} done`));
    else subRow.child(div().min_w(0).truncate().child(st?.connected === false ? "desconectado" : "orquestador"));
    const badge = (st?.total ?? 0) > 0 ? `${st.total}w` : "1t";
    const tile = div().relative().size(32).flex_none().flex().items_center().justify_center()
      .rounded(S.r).border(1).border_color(on ? C.rose : C.border).bg(on ? C.crust : C.base)
      .child(div().absolute().left(0).top(0).bottom(0).w(3).bg(C.rose))
      .child(icon("noir-rail", "sparkle", 15, C.rose))
      .when(Boolean(pip), (el) => el.child(div().absolute().top(-4).right(-4).size(12).rounded_full().bg(C.crust).flex().items_center().justify_center().child(mark("noir-rail", pip, 10))));
    return v_flex().w_full().flex_none().gap(2).pb(6).mb(2).border_b(1).border_color(C.border)
      .child(div().id("space-central").relative().w_full().h(40).flex_none().flex().items_center().cursor_pointer()
        .when(on, (el) => el.bg(C.selection))
        .when(!on, (el) => el.hover((s) => s.bg(open ? C.surface : C.crust)))
        .when(!open, (el) => el.tooltip(tipParts.join(" · ")))
        .on_click((_e, cx) => {
          this.openCentral();
          cx.notify();
        })
        .when(on, (el) => el.child(div().absolute().left(0).top(4).bottom(4).w(3).bg(C.rose)))
        .child(div().w(RAIL).h_full().flex_none().flex().items_center().justify_center().child(tile))
        .when(open, (el) => el.child(v_flex().flex_1().min_w(0).gap(3).pr(12)
          .child(h_flex().gap(6).items_center().min_w(0)
            .child(div().flex_1().min_w(0).truncate().font_family(F.sans).text_size(14).line_height("16px").font_semibold().text_color(C.text).child("Central"))
            .child(div().flex_none().font_family(F.mono).text_size(10).line_height("14px").text_color(C.rose).child(badge)))
          .child(subRow))));
  }
