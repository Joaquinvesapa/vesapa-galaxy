# PRD FEAT-001: Instalar la integración con herdr-app desde vesapa-galaxy

| Field | Value |
|-------|-------|
| Ticket | FEAT-001 |
| Tracker | none |
| Date | 2026-12-11 |
| PRD loops | 0 |
| Loops since last human decision | 0 |

## Context and Problem

La Central se ve dentro de herdr-app con dos piezas: el panel de la Central y el botón "Central"
arriba de la lista de espacios. El panel se instala a mano y el botón no está en ningún
repositorio: vivía sin commitear en la configuración de una sola máquina. Por eso, al instalar
vesapa-galaxy en una segunda máquina, el botón faltó.

Cada máquina tiene además su propia configuración del layout `noir` (identidad PHARO o VSP, fuente,
atajos), que no se toca al agregar la Central.

## Goals

- Que instalar la integración en una máquina sea un solo comando de vesapa-galaxy.
- Que una persona y un agente usen exactamente el mismo comando.
- Que la instalación conserve la configuración propia de cada máquina y sea reversible.

## Functional Requirements

- FR-01: El instalador debe agregar a herdr-app el panel de la Central y el botón "Central" arriba de los espacios del layout `noir`, con el mismo comportamiento que ya usa la máquina VSP. Motivo: es lo que faltó al instalar en la segunda máquina.
- FR-02: El instalador debe conservar todo el contenido que el usuario ya tiene en los archivos que modifica. Motivo: cada máquina tiene su identidad y sus preferencias.
- FR-03: El instalador debe dejar el mismo resultado al ejecutarse más de una vez. Motivo: se ejecuta de nuevo en cada actualización.
- FR-04: El instalador no debe modificar ningún archivo cuando alguno no coincide con lo que sabe editar, y debe nombrar ese archivo. Motivo: una edición parcial deja herdr-app roto.
- FR-05: El instalador debe guardar una copia de cada archivo antes de modificarlo. Motivo: volver atrás sin depender de la desinstalación.
- FR-06: El comando de estado debe informar si el panel y el botón están instalados. Motivo: un agente decide qué hacer según esa respuesta.
- FR-07: El desinstalador debe quitar lo que agregó el instalador y nada más. Motivo: la integración es opcional.
- FR-08: La documentación debe incluir una guía de instalación para agentes basada en el mismo comando, con los pasos para resolver un archivo que no coincide. Motivo: el usuario pidió que lo haga tanto un agente como el instalador.

## Non-Functional Requirements

- NFR-01: La instalación completa debe terminar en menos de 2 segundos en una máquina con herdr-app configurado.
- NFR-02: La instalación debe hacer 0 conexiones de red.
- NFR-03: Las pruebas automáticas deben leer o escribir 0 archivos de la configuración real del usuario.

## Acceptance Criteria

- AC-01 (FR-01, FR-05): WHEN el usuario ejecuta la instalación sobre un layout `noir` sin la Central, THE instalador SHALL agregar el panel y el botón "Central", y dejar una copia idéntica de cada archivo previo a su modificación.
- AC-02 (FR-02): WHEN la instalación termina sobre archivos con cambios propios de la máquina, THE instalador SHALL conservar cada línea previa de los mods y cada valor previo del layout.
- AC-03 (FR-03): WHILE la integración está instalada, WHEN el usuario ejecuta la instalación de nuevo, THE instalador SHALL dejar cada archivo byte a byte igual y salir con código 0.
- AC-04 (FR-04): IF algún archivo no coincide con lo que el instalador sabe editar, THEN THE instalador SHALL dejar todos los archivos sin cambios, nombrar el archivo que no coincide y salir con un código distinto de 0.
- AC-05 (FR-06): WHEN el usuario consulta el estado, THE comando SHALL informar por separado el panel y el botón, y salir con código 0 si ambos están instalados o con código 3 si falta alguno.
- AC-06 (FR-07): WHEN el usuario desinstala una integración hecha por el instalador, THE desinstalador SHALL dejar los mods byte a byte como antes de instalar, el layout con los mismos valores que antes, y el panel eliminado.
- AC-07 (FR-08): WHEN un agente lee la guía del repositorio, THE documentación SHALL darle el comando de instalación, la verificación posterior y los pasos para un archivo que no coincide.

## Out of Scope

- Instalar herdr-app, gentle-shell o Rust.
- Integrar el botón en layouts distintos de `noir`; en esos se instala solo el panel.
- Aplicar o commitear la integración en la máquina VSP.
- Cambiar los atajos de teclado o el comportamiento actual de la Central.
- Resolver automáticamente los archivos que no coinciden.

## Risks and Mitigations

- Los mods `noir` siguen cambiando y un cambio futuro impide la edición. Mitigación: FR-04 no modifica nada y la guía de FR-08 explica cómo resolverlo.
- Las dos máquinas ya tienen el botón puesto a mano. Mitigación: se trata como un archivo que no coincide, así no se duplica; la guía explica cómo pasarlo a la versión del instalador.

## Dependencies

- herdr-app con el layout `noir` y sus mods (repositorio herdr-app-vesapa).
- El mod de la Central y el comando `vesapa-galaxy` de este repositorio.
