# Verification FEAT-001

| Field | Value |
|---|---|
| Module | crates/cli/src/herdr/ |
| Line coverage | 97% |
| Branch coverage | 84% |
| Function coverage | 99% |
| Coverage floor | 80% (method default — .daw/rules/testing.instructions.md) |
| Lint | `cargo clippy --workspace --all-targets --no-deps -- -D warnings`, `cargo fmt --check` — clean |

## Acceptance criteria
- ✅ AC-01 — `test_install_adds_panel_and_button_with_a_backup`, `test_wrap_adds_the_central_next_to_work`
- ✅ AC-02 — `test_install_keeps_local_changes_of_both_machines`, `test_apply_only_inserts_marked_text`, `test_wrap_keeps_every_other_value_and_the_key_order`
- ✅ AC-03 — `test_install_twice_changes_nothing`, `test_apply_twice_gives_the_same_bytes`, `test_wrap_twice_keeps_the_bytes`
- ✅ AC-04 — `test_mismatched_file_error_leaves_everything_untouched`, `test_missing_anchor_is_an_error`, `test_duplicate_anchor_is_an_error`, `test_invalid_json_is_an_error`, `test_missing_work_node_is_an_error`
- ✅ AC-05 — `test_status_reports_panel_and_button`
- ✅ AC-06 — `test_uninstall_restores_the_original_files`, `test_apply_then_strip_restores_the_original_bytes`, `test_unwrap_restores_every_value`, `test_uninstall_removes_files_generated_by_herdr_app`
- ✅ AC-07 — `test_guide_names_every_command`

## Spec blocks
- ✅ Block 1 — también `test_unbalanced_markers_are_invalid`, `test_hand_made_button_is_rejected`
- ✅ Block 2 — también `test_foreign_stage_is_a_conflict`
- ✅ Block 3 — también `test_install_updates_an_outdated_panel`, `test_uninstall_of_a_hand_made_button_is_rejected`, `test_symlinked_file_is_written_through`, `test_install_without_noir_layout_adds_only_the_panel`, `test_linked_panel_is_kept`, `test_missing_herdr_home_is_an_error`, `test_foreign_panel_is_a_conflict`, `test_write_error_rolls_back`
- ✅ Block 4 — la guía y los dos README

Cada bloque mostró sus tests en rojo antes de implementar; lo revisó un agente verificador por bloque.

## Tests
- ✅ Sad-path tests: `test_mismatched_file_error_leaves_everything_untouched`, `test_missing_herdr_home_is_an_error`, `test_foreign_panel_is_a_conflict` y `test_write_error_rolls_back` cubren la entrada inválida
- ✅ Suite completa: 319 de 319

## Verificación sobre la configuración real
Sobre copias de la configuración de las dos máquinas (PHARO y VSP): `herdr install` encaja,
`herdr status` sale con 0, `herdr-app check` aprueba `noir-rail`, `noir-tabs`, `noir-picker` y
`vesapa-orchestrator`, y `herdr uninstall` devuelve los mods originales.

## Vueltas
1. F-VER-06 no pudo leer los nombres de los tests del spec, porque solo reconoce los que empiezan con `test_`. Se renombraron en el spec y en el código, sin cambiar lo que prueban.
2. Esta corrida.

## Advertencias que no bloquean
- `AGENTS.md` y `.gitignore` cambian y no están en ningún bloque: los pide la clasificación de DAW.
- Un aviso de seguridad medio de SQLite ya estaba en `main` (ver `sast-FEAT-001.md`).
- En una corrida intermedia falló una vez `pi_rpc_adapter::shutdown_force_kills_unresponsive_child_after_timeout` (`Text file busy`), ajeno a este ticket; en las siguientes pasó.

Result: PASSED
