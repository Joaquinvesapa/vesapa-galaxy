    if (vgProps()?.mode === "central") {
      const vgWinBtn = (id, label, action) => div().id(id).size(S.control).flex_none().flex().items_center().justify_center().rounded(S.r)
        .hover(s => s.bg(C.overlay)).on_mouse_down("left", stop).on_click(action).font_family(F.sans).text_size(14).text_color(C.subtle).child(label);
      return h_flex().size_full().min_w(0).pl(lightsPadding).items_center().bg(C.base).border_b(1).border_color(C.border).font_medium()
        .child(h_flex().h_full().flex_none().items_center().gap(9).px(S.s3).border_r(1).border_color(C.border)
          .child(icon(MOD, "sparkle", 14, C.rose))
          .child(div().font_family(F.serif).font_normal().text_size(20).text_color(C.text).child("Central"))
          .child(div().flex_none().font_family(F.mono).text_size(12).text_color(C.muted).child("/"))
          .child(div().font_family(F.mono).text_size(12).text_color(C.muted).child("sin workspace fijo")))
        .child(h_flex().flex_1().min_w(0).h_full().items_center()
          .child(h_flex().id("tab-central-only").h_full().px(14).gap(8).items_center().flex_none().relative()
            .font_family(F.sans).text_size(13).font_semibold().text_color(C.text)
            .child("Orquestador")
            .child(div().absolute().left(0).right(0).bottom(0).h(2).bg(C.rose))))
        .when(w?.buttons, el => el.child(h_flex().flex_none().gap(2).px(S.s2)
          .child(vgWinBtn("minimize", "−", () => run("window.minimize")))
          .child(vgWinBtn("maximize", "□", () => run("window.maximize")))
          .child(div().id("close-window").size(S.control).flex_none().flex().items_center().justify_center().rounded(S.r)
            .hover(s => s.bg(C.overlay)).on_mouse_down("left", stop).on_click(() => run("window.close")).child(icon(MOD, "x", 14, C.subtle)))));
    }
