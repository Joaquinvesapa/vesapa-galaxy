# SAST FEAT-001

| Field | Value |
|-------|-------|
| Ticket | FEAT-001 |
| Tools | lectura del código, cargo-audit 0.23.0 (1641 avisos) |
| Date | 2026-12-11 |

Alcance: los archivos de este ticket (`crates/cli/src/herdr/`, `main.rs`, `paths.rs`, `Cargo.toml`, `Cargo.lock`).

| Rule | Verdict | Notes |
|---|---|---|
| F-SAST-01 | ✅ | sin secretos; el panel embebido lee el token en ejecución de un archivo `0600` |
| F-SAST-02 | ✅ | no usa SQL |
| F-SAST-03 | ✅ | no ejecuta procesos |
| F-SAST-04 | ✅ | solo `serde_json` a `Value`, sin tipos ejecutables |
| F-SAST-05 | ✅ | las rutas relativas son constantes; `--herdr-home` la fija quien ejecuta el comando, con sus propios permisos |
| F-SAST-06 | ✅ | no genera HTML; el JavaScript insertado es constante y no interpola nada leído del disco |
| F-SAST-07 | ✅ | no hace conexiones de red |
| F-SAST-08 | ✅ | no usa criptografía |
| F-SAST-09 | ✅ | sin modo de depuración |
| F-SAST-10 | ✅ | los mensajes muestran rutas y anclas, no contenido de archivos |
| F-SAST-11 | ✅ | sin subida de archivos |
| F-SAST-12 | ✅ | no es una aplicación web |
| F-SAST-13 | ✅ | cargo-audit: 0 avisos Critical o High |
| F-SAST-14 | ✅ | `--herdr-home` se valida como carpeta existente; mods y layout se validan antes de escribir |
| F-SAST-15 | ✅ | errores con contexto, sin datos internos sensibles |
| F-SAST-16 | ✅ | el ticket no suma paquetes a `Cargo.lock`; ver el aviso previo más abajo |
| F-SAST-17 | ✅ | sin código dinámico |

## Avisos previos al ticket

`cargo audit` informa tres avisos de paquetes que ya estaban en `main`:

- RUSTSEC-2026-0459 (severidad media), `libsqlite3-sys` 0.30.1: SQLite puede devolver memoria sin
  inicializar al abrir una base y un WAL escritos por un tercero. El daemon solo abre su propia
  `state.db`, en una carpeta `0700`. Se corrige con `rusqlite` 0.41, en otro ticket.
- `bincode` 1.3.3 y `chrono` 0.4.45: sin mantenimiento. Este ticket usa `chrono` también desde
  `crates/cli`; `crates/core` ya lo usaba.

## Suppressions
None.

Total: 17 clean, 0 vulnerabilities (0 critical, 0 high)
Result: PASSED
