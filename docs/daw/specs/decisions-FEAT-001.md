# Decisiones FEAT-001

Tomadas durante CODE, en modo `minimal` (sin revisión paso a paso del usuario).

| Decisión | Aprobó | Fecha | Bloque |
|---|---|---|---|
| `strip` acepta cualquier `id` balanceado, aunque ya no esté en la lista, para poder actualizar desde versiones viejas | Claude (modo `minimal`) | 2026-12-11 | 1 |
| Lo que el usuario escriba dentro de los marcadores se reemplaza al reinstalar; queda en la copia de seguridad | Claude (modo `minimal`) | 2026-12-11 | 1 |
| Huellas de botón puesto a mano: también `isCentral(`, `openWork(` y `vgOpenWork(` | Claude (modo `minimal`) | 2026-12-11 | 1 |
| Un `stage` sin `active` también es propio; con un `work` renombrado o ausente es conflicto | Claude (modo `minimal`) | 2026-12-11 | 2 |
| Los nodos de `floating` no se revisan: hoy `noir.json` no los usa | Claude (modo `minimal`) | 2026-12-11 | 2 |
| Un conflicto del panel en `status` se informa como `panel: needs attention (<motivo>)` y sale con 3 | Claude (modo `minimal`) | 2026-12-11 | 3 |
| Sin `layouts/noir.json`, `uninstall` limpia igual los mods que tengan el botón | Claude (modo `minimal`), por la auditoría | 2026-12-11 | 3 |
| Antes de cada escritura se compara el archivo con lo leído: si otro programa lo cambió, se aborta | Claude (modo `minimal`), por la auditoría | 2026-12-11 | 3 |
| Al revertir una desinstalación fallida, los archivos del panel vuelven con los permisos por defecto | Claude (modo `minimal`) | 2026-12-11 | 3 |
| El symlink del panel queda como opción de desarrollo | Claude (modo `minimal`) | 2026-12-11 | 4 |
| Los tests de este ticket llevan el prefijo `test_`, que exige la verificación de DAW | Claude (modo `minimal`) | 2026-12-11 | cierre |
