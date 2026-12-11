# Threat model FEAT-001: Instalar la integración con herdr-app desde vesapa-galaxy

| Field | Value |
|-------|-------|
| Ticket | FEAT-001 |
| Spec | docs/daw/specs/spec-FEAT-001.md |
| Tier | FEATURE |
| Date | 2026-12-11 |

## Components

| Component | Source in the spec |
|---|---|
| `crates/cli/src/herdr/edits.rs` | Block 1 |
| `crates/cli/src/herdr/layout.rs` | Block 2 |
| `crates/cli/src/herdr/mod.rs` | Block 3 |
| `crates/cli/src/herdr/panel.rs` | Block 3 |

## Trust boundaries

- Binario `vesapa-galaxy` → `~/.config/herdr-app`: escribe JavaScript que herdr-app ejecuta con los permisos del usuario.
- `~/.config/herdr-app` → binario `vesapa-galaxy`: lee mods y `noir.json` que el usuario u otros programas editan; su contenido no es confiable como formato.

## STRIDE analysis

### `crates/cli/src/herdr/edits.rs`
- **Spoofing:** un texto ajeno puede imitar los marcadores `vesapa-galaxy:begin/end`; `strip` borra solo tramos balanceados con el mismo `id` y rechaza el resto (R-02).
- **Tampering:** insertar en el lugar equivocado rompe un mod; cada ancla aparece un número exacto de veces o se aborta (R-01).
- **Repudiation:** el texto insertado queda marcado en el archivo, así que se ve qué agregó el instalador.
- **Information Disclosure:** los errores muestran la ruta y el ancla buscada, nunca el contenido del archivo.
- **Denial of Service:** la búsqueda es lineal sobre archivos de menos de 100 KB.
- **Elevation of Privilege:** el texto insertado es una constante del binario; nada leído del disco se interpola en el JavaScript.

### `crates/cli/src/herdr/layout.rs`
- **Spoofing:** no hay identidades: opera sobre un archivo local del usuario.
- **Tampering:** un `stage` ajeno podría confundirse con el propio; se exige la forma exacta o se aborta (R-01).
- **Repudiation:** el cambio queda en la copia de seguridad previa que hace Block 3.
- **Information Disclosure:** el layout no contiene datos sensibles y los errores no lo imprimen.
- **Denial of Service:** `serde_json` corta la recursión a 128 niveles.
- **Elevation of Privilege:** solo agrega nodos constantes con los mods `noir-tabs` y `vesapa-orchestrator`.

### `crates/cli/src/herdr/mod.rs`
- **Spoofing:** `--herdr-home` y `HERDR_APP_HOME` los fija el mismo usuario que ejecuta el comando.
- **Tampering:** una escritura a medias deja herdr-app roto; temporal + rename, y restauración si una falla (R-01).
- **Repudiation:** cada cambio imprime la carpeta de la copia de seguridad.
- **Information Disclosure:** las copias quedan en una carpeta `0700` con archivos `0600` bajo `state_dir`.
- **Denial of Service:** las copias se crean solo cuando algo cambia, así que reejecutar no llena el disco.
- **Elevation of Privilege:** corre sin privilegios y no ejecuta procesos ni usa red.

### `crates/cli/src/herdr/panel.rs`
- **Spoofing:** una carpeta ajena en `mods/vesapa-orchestrator` podría pasar por propia; solo se toca si tiene el archivo `.vesapa-galaxy` (R-03).
- **Tampering:** un symlink podría desviar la escritura; un symlink nunca se sigue para escribir ni para borrar (R-03).
- **Repudiation:** `herdr status` dice si el panel es propio o enlazado.
- **Information Disclosure:** el panel embebido no contiene el token; lo lee en ejecución de un archivo `0600`.
- **Denial of Service:** escribe tres archivos de tamaño fijo.
- **Elevation of Privilege:** al desinstalar borra una lista fija de nombres, nunca de forma recursiva.

## Data classification

| Data | Class | At rest | In transit |
|---|---|---|---|
| Mods y layout del usuario | public | archivos locales del usuario; copia en carpeta `0700` | no salen de la máquina |

## Risks and mitigations

| ID | Risk | STRIDE | Likelihood | Impact | Mitigation |
|---|---|---|---|---|---|
| R-01 | Una edición parcial o mal ubicada deja herdr-app roto | T | M | H | Todo se calcula en memoria, anclas con conteo exacto, copia previa, rename atómico y restauración ante falla |
| R-02 | Marcadores alterados hacen borrar texto del usuario | T | L | M | `strip` exige marcadores balanceados, sin anidar y con el mismo `id`; si no, aborta sin escribir; además hay copia previa |
| R-03 | Un symlink o carpeta ajena desvía escrituras o borrados | E | L | H | Nunca se escribe ni borra a través de un symlink del panel; la carpeta propia lleva `.vesapa-galaxy`; borrado por nombre |

## Supply chain

Sin crates nuevos: `preserve_order` activa `indexmap`, que ya está en `Cargo.lock`.

## Availability

Fuera de alcance: es un comando local de una sola ejecución.
