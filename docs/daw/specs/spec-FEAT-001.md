# Spec FEAT-001: Instalar la integración con herdr-app desde vesapa-galaxy

| Field | Value |
|-------|-------|
| Ticket | FEAT-001 |
| PRD | docs/daw/prd/prd-FEAT-001.md |
| Tier | FEATURE |
| Date | 2026-12-11 |
| Spec loops | 2 |
| Loops since last human decision | 2 |

## Summary

Un módulo nuevo `herdr` en `crates/cli` agrega `vesapa-galaxy herdr install|status|uninstall`.
En los mods `noir` el instalador solo **inserta** texto, siempre entre marcadores con nombre
(`/* vesapa-galaxy:begin <id> */` y `/* vesapa-galaxy:end <id> */`): borrar lo marcado devuelve el archivo
original, y reinstalar es borrar lo marcado y volver a insertarlo. En `layouts/noir.json` envuelve
el nodo `work` en un stack `stage` con la Central al lado. Todo se calcula en memoria antes de
escribir. El panel viaja dentro del binario.

## Coverage: PRD → blocks

| Requirement | Covered by |
|---|---|
| FR-01 | Block 1, Block 2, Block 3 |
| FR-02 | Block 1, Block 2 |
| FR-03 | Block 1, Block 2, Block 3 |
| FR-04 | Block 1, Block 2, Block 3 |
| FR-05 | Block 3 |
| FR-06 | Block 3 |
| FR-07 | Block 1, Block 2, Block 3 |
| FR-08 | Block 4 |
| NFR-01 | Strategy: solo lectura y escritura de 8 archivos locales, sin procesos hijos; un test mide < 2 s |
| NFR-02 | Strategy: el módulo `herdr` no usa red; el panel viene dentro del binario con `include_str!` |
| NFR-03 | Strategy: los tests pasan `--herdr-home`, `--state-dir` y `HOME` temporales |

## Dependencies between blocks

Block 1 y Block 2 son independientes. Block 3 depende de Block 1 y Block 2. Block 4 depende de
Block 3. Orden: 1 → 2 → 3 → 4.

## Block 1 — Inserciones marcadas en los mods noir

**Files**
- `crates/cli/src/herdr/mod.rs` (new) — declara `edits`; Block 3 le agrega los comandos
- `crates/cli/src/herdr/edits.rs` (new) — motor y lista de inserciones
- `crates/cli/src/herdr/assets/rail_central.js` (new) — métodos `isCentral`, `openCentral`, `openWork`, `centralRow`
- `crates/cli/src/herdr/assets/tabs_central.js` (new) — cabecera de la vista Central
- `crates/cli/src/main.rs` (modified) — `mod herdr;`
- `crates/cli/tests/fixtures/herdr-app/` (new) — mods y layout de `noir` sin la Central: `vsp/` completo y `pharo/` con los archivos que difieren

**Logic**

Implementa FR-01, FR-02, FR-03, FR-04 y FR-07 para los mods. Una inserción es
`{ id, before, after, count, text, style }`: el ancla es `before + after`, aparece exactamente `count`
veces y el texto entra entre las dos mitades. `style` es `Block` (líneas enteras) o `Inline`.

- `strip(content)` borra cada tramo entre un `begin <id>` y el `end` del mismo `<id>`. Si tras el marcador inicial hay un salto de línea es un
  `Block` y borra también el salto que sigue al marcador final.
- `apply(file, content)` hace `strip`, controla anclas y aplica las inserciones.

| Archivo | Inserción |
|---|---|
| `mods/noir-rail/main.js` | `import { setShared as vgSetShared } from "herdr";` después de `import { Inbox } from "./inbox.js";` |
| | `rail_central.js` antes de `  space({ w, i, g }, open, profile) {` |
| | `!this.isCentral() && ` en `const on = ` · `w.active;` |
| | `this.openWork(), ` en `else if (from === i) ` · `run("space.select", { id: w.id });` |
| | `this.openWork(); ` antes de `run("space.new", { machine: m ?? "" });` |
| | `.child(this.centralRow(open))` antes de `      .child(spacesBox)` |
| | `this.openWork() \|\| ` en `() => ` · `run("space.new"), open)` |
| `mods/noir-rail/inbox.js` | import de `setShared` y `vgOpenWork` después de `import { agentIcon, agentLabel, cleanTitle } from "./agents.js";` |
| | `vgOpenWork() \|\| ` antes de `run("agent.focus", { terminal: a.address })`, 3 veces |
| `mods/noir-tabs/main.js` | `import { props as vgProps } from "herdr";` después de `const MOD = "noir-tabs";` |
| | `tabs_central.js` antes de `    const panel = find(root, "panel"), body = find(root, "panel-body");` |
| `mods/noir-picker/main.js` | import de `setShared` y `vgOpenWork` después de `const MOD = "noir-picker";` |
| | `vgOpenWork(); ` antes de `run("space.select", { id: item.space.id });` y de `run("space.new", { machine: item.machine });` |

El comportamiento es el de la máquina VSP: la fila Central abre la vista, y elegir un espacio o un
agente vuelve a los espacios. `tabs_central.js` trae sus propios botones de ventana (`vgWinBtn`),
porque `winBtn` se declara más abajo. Todo import agregado usa alias `vg…` para no chocar.
Hasta Block 3 el módulo lleva `allow(dead_code)` fuera de los tests.

**Error handling**
- Ancla faltante o repetida — error `does not match` con el archivo y el ancla; no se escribe nada.
- Marcadores desbalanceados, anidados o con `id` distinto — error `invalid vesapa-galaxy markers` con el archivo.
- Botón puesto a mano (`centralRow(` u otra huella fuera de los marcadores) — error `was edited by hand` con el archivo y la ruta de la guía.

**Required tests**
- [ ] test_apply_then_strip_restores_the_original_bytes — validates AC-06
- [ ] test_apply_only_inserts_marked_text — validates AC-02
- [ ] test_apply_twice_gives_the_same_bytes — validates AC-03
- [ ] test_missing_anchor_is_an_error — ancla faltante (sad path), validates AC-04
- [ ] test_duplicate_anchor_is_an_error — ancla repetida (sad path), validates AC-04
- [ ] test_unbalanced_markers_are_invalid — marcadores inválidos o cruzados (sad path)
- [ ] test_hand_made_button_is_rejected — botón puesto a mano, rechazado (sad path)

**Completion criterion**
Los siete tests pasan, y `strip(apply(x)) == x` para los cuatro archivos en sus variantes VSP y PHARO.

## Block 2 — Vista Central en el layout noir

**Files**
- `crates/cli/src/herdr/layout.rs` (new) — envolver y desenvolver el nodo `work`
- `crates/cli/src/herdr/mod.rs` (modified) — declara `layout`
- `crates/cli/Cargo.toml` (modified) — `serde_json` con `preserve_order`
- `Cargo.lock` (modified) — dependencia `indexmap` de `serde_json`, ya presente en el árbol

**Logic**

Implementa FR-01, FR-02, FR-03, FR-04 y FR-07 para `layouts/noir.json`.

- `wrap(json)`: busca el único nodo con id `work` y lo reemplaza, en su misma posición, por un stack
  `stage` (`active: "central"`) con dos hijos: `central` (contenedor vertical, con una fila de 48 px con `noir-tabs` y
  `props.mode = "central"`, más un bloque con `vesapa-orchestrator`) y el `work` original intacto.
- Un `stage` es propio solo si es igual al que genera `wrap`, sin mirar `active` ni el contenido de
  `work`. Si ya existe uno propio, `wrap` devuelve los bytes sin tocar.
- `unwrap(json)`: reemplaza un `stage` propio por su hijo `work`; sin `stage`, no cambia nada.

`preserve_order` mantiene el orden de las claves; la salida es JSON con sangría de 2 espacios y salto final.

**Error handling**
- JSON inválido — error con el archivo y la posición; no se escribe nada.
- Nodo `work` faltante o repetido — error `does not match` con el archivo.
- Un nodo `stage` o `central` ajeno o modificado — error de conflicto con el archivo, al envolver y al desenvolver.

**Required tests**
- [ ] test_wrap_adds_the_central_next_to_work — validates AC-01
- [ ] test_wrap_keeps_every_other_value_and_the_key_order — validates AC-02
- [ ] test_wrap_twice_keeps_the_bytes — validates AC-03
- [ ] test_unwrap_restores_every_value — validates AC-06
- [ ] test_invalid_json_is_an_error — JSON inválido (sad path), validates AC-04
- [ ] test_missing_work_node_is_an_error — nodo faltante (sad path), validates AC-04
- [ ] test_foreign_stage_is_a_conflict — conflict con un `stage` ajeno o modificado, en `wrap` y `unwrap` (sad path)

**Completion criterion**
Los siete tests pasan y `unwrap(wrap(x))` es igual en valores a `x`.

## Block 3 — Comandos install, status y uninstall

**Files**
- `crates/cli/src/herdr/mod.rs` (modified) — comandos, copias de seguridad y escritura con vuelta atrás
- `crates/cli/src/herdr/panel.rs` (new) — panel embebido en `mods/vesapa-orchestrator`
- `crates/cli/src/main.rs` (modified) — subcomando `herdr`
- `crates/cli/src/paths.rs` (modified) — `home()` pasa a `pub`
- `crates/cli/Cargo.toml` y `Cargo.lock` (modified) — `chrono`, ya en el workspace, para fechar las copias
- `crates/cli/tests/herdr.rs` (new) — tests de punta a punta

**Logic**

Implementa FR-01, FR-03, FR-04, FR-05, FR-06 y FR-07.

- Plan: `install` y `uninstall` calculan en memoria panel, mods y layout, con los mismos controles
  (ancla, marcadores, botón a mano, `stage` ajeno). Recién si todo encaja escriben algo.
- Copia: carpeta nueva `<state_dir>/backups/herdr-app-<fecha con milisegundos>/`, en `0700`, con
  cada archivo que cambia en su ruta relativa y `0600`. Sin cambios no hay copia ni escritura.
- Escritura: temporal oculto + rename en la carpeta real del archivo (si es un symlink se escribe su
  destino), conservando permisos. `install`: panel, mods, layout. `uninstall`: al revés. Si una
  falla, restaura las anteriores.
- Panel nuevo: se arma en una carpeta oculta y se renombra, porque herdr-app acopla solo una carpeta
  que todavía no tiene `mod.json`. Lleva `.vesapa-galaxy`, que la identifica como propia. Panel
  propio existente: se actualiza archivo por archivo. Un symlink a una carpeta con `main.js` y
  `mod.json` se respeta, al instalar y al desinstalar.
- Al desinstalar el panel propio borra `main.js`, `mod.json`, `.vesapa-galaxy` y lo que herdr-app
  genera ahí (`gpui-kit.d.ts`, `herdr.d.ts`, `jsconfig.json`), y después la carpeta si quedó vacía.
- `herdr status`: línea `panel` (`installed`, `linked`, `outdated`, `missing`) y línea `button`
  (`installed` si reinstalar no cambiaría mods ni layout; `outdated`, `missing`, `needs attention`
  con el motivo, o `no noir layout`). Código 0 con panel `installed`/`linked` y botón `installed`; si no, 3.
- Sin `layouts/noir.json`, `install` pone solo el panel y lo informa.

**Input validation**
- `--herdr-home`: ruta a una carpeta existente; por defecto `$HERDR_APP_HOME` y si no `~/.config/herdr-app`.

**Error handling**
- Carpeta de herdr-app faltante o que no es carpeta — error con la ruta; código 1.
- Archivo de un mod noir faltante o que no coincide — error que lo nombra; código 1; nada cambia.
- Carpeta `mods/vesapa-orchestrator` ajena o symlink roto — error de conflicto con la ruta; nada cambia.
- Falla al escribir — error con la ruta; se restaura lo escrito.

**Required tests**
- [ ] test_install_adds_panel_and_button_with_a_backup — validates AC-01, NFR-01
- [ ] test_install_keeps_local_changes_of_both_machines — validates AC-02
- [ ] test_install_twice_changes_nothing — validates AC-03
- [ ] test_mismatched_file_error_leaves_everything_untouched — error (sad path), validates AC-04
- [ ] test_status_reports_panel_and_button — validates AC-05
- [ ] test_uninstall_restores_the_original_files — validates AC-06
- [ ] test_install_updates_an_outdated_panel — panel propio viejo con archivos generados por herdr-app
- [ ] test_uninstall_removes_files_generated_by_herdr_app — validates AC-06
- [ ] test_uninstall_of_a_hand_made_button_is_rejected — error, nada cambia (sad path)
- [ ] test_symlinked_file_is_written_through — el symlink sigue siendo symlink
- [ ] test_install_without_noir_layout_adds_only_the_panel — layout ausente
- [ ] test_linked_panel_is_kept — panel enlazado por symlink
- [ ] test_missing_herdr_home_is_an_error — carpeta faltante (sad path)
- [ ] test_foreign_panel_is_a_conflict — conflict con un panel ajeno (sad path)
- [ ] test_write_error_rolls_back — error al escribir (sad path)

**Completion criterion**
Los quince tests pasan y `vesapa-galaxy herdr status` sale con 3 antes de instalar y con 0 después.

## Block 4 — Guía de instalación

**Files**
- `docs/herdr-app-install.md` (new) — guía para personas y agentes
- `README.md` (modified) — paso de instalación de herdr-app
- `clients/herdr-app-mod/README.md` (modified) — reemplaza el symlink con ruta de otra máquina
- `crates/cli/tests/herdr.rs` (modified) — test de la guía

**Logic**

Implementa FR-08. La guía da el comando de instalación, la verificación (`herdr status` y
`herdr-app status` sin errores), cómo volver atrás y qué hacer con un archivo que no coincide:
leer el error, ajustar ese archivo o la lista de inserciones, y repetir. Incluye cómo pasar un botón
puesto a mano a la versión del instalador.

**Error handling**
- None — es documentación.

**Required tests**
- [ ] test_guide_names_every_command — validates AC-07

**Completion criterion**
El test pasa y la guía nombra `herdr install`, `herdr status`, `herdr uninstall` y el caso de un archivo que no coincide.

## Final verification

`cargo fmt --check`, `cargo clippy --workspace --all-targets --no-deps -- -D warnings` y
`cargo test --workspace --no-fail-fast` pasan. Sobre copias de la configuración real de las dos
máquinas, `herdr install` encaja, `herdr-app check` aprueba los mods y `herdr uninstall` devuelve
los originales.
