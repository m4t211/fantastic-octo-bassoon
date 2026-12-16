# sello

Control de versiones minimalista para **archivos normales**, escrito en Rust.
Guarda instantáneas (snapshots) de una carpeta, muestra el historial y permite
volver a cualquier versión anterior, tanto por línea de comandos como desde una
interfaz de terminal a pantalla completa.

La idea es parecida a git, pero sin ramas, índices ni remotos: solo lo
esencial.

## Instalación

```sh
cd ~/Proyectadas/sello
cargo build --release
# el binario queda en target/release/sello
```

Para tenerlo disponible en todo el sistema:

```sh
install -m 755 target/release/sello ~/.local/bin/sello
# asegúrate de que ~/.local/bin esté en PATH
```

## Uso

```sh
mkdir mis-notas && cd mis-notas
sello init
echo "hola" > nota.txt
sello status
sello commit -m "primera nota"
echo "más texto" >> nota.txt
sello status
sello commit -m "agrego texto"
sello log
```

Volver a una versión anterior:

```sh
# restaurar todo el proyecto a un commit (mueve HEAD)
sello restore 1a2b3c4d

# restaurar solo un archivo (no mueve HEAD)
sello restore 1a2b3c4d nota.txt
```

Ver un archivo tal como estaba:

```sh
sello cat 1a2b3c4d nota.txt
```

## Interfaz interactiva

Dentro de un repositorio, ejecuta `sello` sin argumentos (necesita una
terminal real; si la salida está redirigida muestra la ayuda):

```sh
cd mis-notas
sello
```

La pantalla se divide en:

```text
┌ sello  /ruta/al/proyecto          3 commits · 1 cambio · HEAD 22cf0f03 ┐
│ Historial                 │ Archivos del commit / cambios             │
│   ● Cambios sin guardar   │   M  diario.txt                   115 B   │
│   22cf0f03 día 2          │   A  script.sh                     22 B   │
│   1c0026a8 primer día     ├───────────────────────────────────────────┤
│                           │ Vista previa · M diario.txt               │
│                           │ Hola, este es mi diario…                  │
└───────────────────────────┴───────────────────────────────────────────┘
 ↑↓ mover  tab panel  enter ver  r restaurar  c commit  ? ayuda  q salir
```

| Tecla | Acción |
| --- | --- |
| `↑` `↓` / `j` `k` | Moverse por el panel activo (o desplazar la vista previa) |
| `Tab` / `Shift+Tab` | Cambiar de panel: historial → archivos → vista previa |
| `Enter` | Abrir el panel / enfocar la vista previa |
| `r` | Restaurar: commit completo si estás en el historial, archivo concreto si estás en archivos |
| `c` | Crear un commit escribiendo el mensaje |
| `R` | Recargar el repositorio desde el disco |
| `PgUp` / `PgDn` | Saltar en la vista previa |
| `?` | Ayuda con los atajos |
| `q` | Salir |

La fila **Cambios sin guardar** muestra lo que aún no está commiteado. Al
seleccionar un commit, `r` restaura todo el proyecto (con confirmación) o solo
el archivo seleccionado. En la vista de cambios, `r` descarta los cambios de un
archivo: restaura su versión de HEAD o elimina el archivo si era nuevo.

### Acceso directo en i3 y rofi

El lanzador `~/.local/bin/sello-abrir` abre sello en Alacritty sobre un
repositorio. Si no hay ninguno abierto, muestra con rofi la lista de
repositorios encontrados bajo tu carpeta personal y la opción de elegir otra
carpeta (creándola si hace falta):

```sh
# desde una terminal, dentro de un repositorio
sello-abrir

# abrir directamente una carpeta concreta
sello-abrir ~/Documentos/mis-notas
```

En i3 está enlazado a **Super+Shift+S**. También aparece como **sello** en el
menú de aplicaciones de rofi (**Super+D**, sección *Desarrollo*) gracias a
`~/.local/share/applications/sello.desktop`.

### Comandos

| Comando | Qué hace |
| --- | --- |
| `sello init [dir]` | Crea el repositorio (`.sello/`) |
| `sello status` | Lista archivos nuevos, modificados y borrados |
| `sello commit -m "msg"` | Guarda una instantánea de la carpeta |
| `sello log [-n N]` | Historial de instantáneas |
| `sello show <id>` | Detalle de un commit y sus archivos |
| `sello cat <id> <archivo>` | Contenido de un archivo en un commit |
| `sello restore <id> [archivo…]` | Restaura todo o archivos concretos |
| `sello check` | Verifica la integridad de los objetos |
| `sello help` | Ayuda |

Los ids son hashes SHA-256; se acepta cualquier prefijo único de 4 o más
caracteres. También existen alias en español: `iniciar`, `estado`, `guardar`,
`historial`, `mostrar`, `restaurar`, `verificar`.

## Qué se ignora

Siempre se excluyen `.sello/` y cualquier `.git/`. Además, cada proyecto puede
tener un `.selloignore` con patrones (estilo gitignore simplificado):

```text
# comentario
*.log
node_modules/
/build
**/temporales
```

Soporta `*` (cualquier cosa salvo `/`), `**` (cualquier cosa), `?` (un
carácter), reglas con `/` relativas a la raíz y `carpeta/` solo para
directorios. No soporta negaciones (`!patrón`).

## Cómo funciona

Todo vive en `.sello/`:

```text
.sello/
  HEAD                 id del commit actual
  objects/ab/cdef...   contenido guardado por hash SHA-256
```

- Cada archivo se guarda una sola vez (deduplicación por contenido).
- Un commit es un objeto de texto con padre, fecha, autor, mensaje y la lista
  de archivos (`modo`, `hash`, `tamaño`, `ruta`).
- `restore` escribe los blobs del commit elegido; al restaurar todo también
  elimina los archivos que estaban registrados en HEAD y ya no existen en el
  commit destino. Los archivos no registrados (no versionados) nunca se tocan.
- Se conservan permisos de archivo y enlaces simbólicos (en Unix).

### Limitaciones

- Sin compresión: los objetos se guardan tal cual (más espacio que git).
- Sin ramas, merges, remotos ni historial reescrito.
- La fecha del commit se guarda en UTC.
- Los nombres de archivo deben ser UTF-8.

## Desarrollo

```sh
cargo test      # unitarias + integración de la CLI/TUI
cargo clippy    # opcional, si está instalado
```

El núcleo (SHA-256, almacén, ignore) es Rust puro; solo la interfaz usa
`ratatui` y `crossterm`.

## Estructura

```text
src/main.rs    CLI y salida por pantalla
src/tui.rs     interfaz interactiva (historial, archivos, vista previa)
src/repo.rs    repositorio, objetos, commits, status y restore
src/sha256.rs  SHA-256 en Rust puro
src/ignore.rs  lectura de .selloignore y globs
tests/cli.rs   pruebas de integración del binario
```
