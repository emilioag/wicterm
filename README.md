# wicterm

Terminal para macOS escrito en Rust, con renderizado por GPU (wgpu/Metal) y **sesiones persistentes**: un daemon mantiene los shells vivos aunque cierres la ventana, como tmux, herdr o rex, pero nativo.

## Características (v0.1)

- **Renderizado GPU**: un único pipeline instanciado de wgpu dibuja rectángulos y glifos desde un atlas de texturas. Los glifos se rasterizan con cosmic-text/swash y se colocan en una rejilla de celdas exacta. Emoji a color y fallback automático a Nerd Fonts para powerline e iconos.
- **Daemon de sesiones** (`wicterm daemon`, arranca solo): es dueño de los PTY y del estado del terminal (`alacritty_terminal`). La GUI es solo un cliente conectado por un socket Unix. Cierra la ventana y tus procesos siguen ahí; vuelve con `wicterm attach NOMBRE`.
- **Panel de sesiones** (⌘O): lista todas las sesiones con sus tabs, cwd y clientes conectados. Desde ahí puedes adjuntarte, crear, renombrar o matar sesiones.
- **Sidebar de tabs** a la izquierda o a la derecha (configurable, o ⌘⇧E en caliente). Cada tab muestra título, proceso en primer plano y cwd.
- **Separación de comandos (bloques)**: con la shell integration (zsh, bash y fish, se inyecta automáticamente), cada comando y su salida forman un bloque. Hay una línea con espacio por encima y por debajo (`terminal.block_spacing`, en líneas; 0 la pega al texto) bajo la salida de cada comando y una barra de estado en el margen izquierdo: verde si terminó bien, roja si falló, de color acento mientras se ejecuta. ⌘↑/⌘↓ saltan entre comandos y ⌘⇧C copia la salida del último.
- **Histórico de comandos**: el panel HISTORY del sidebar (⌘Y) lista los comandos de la tab con su estado y duración; clic salta al bloque y doble clic lo reescribe en el prompt. ⌘R abre un buscador global, persistente en disco (`history.jsonl`) y compartido por todas las sesiones, con cwd, sesión, duración y código de salida. Enter inserta el comando.
- **Pestañas verticales estilo Arc/Dia, agrupadas por sesión (estilo Rex)**: cada sesión es un grupo plegable con sus pestañas; filas redondeadas con icono del proceso (vim, python, ssh, git, top…), la activa elevada con sombra, × al pasar el ratón, arrastrar para reordenar. Clic en una pestaña de otra sesión cambia a esa sesión; «+» en la cabecera crea una pestaña en ella; «New Session» al final. Botón derecho sobre una sesión o pestaña: cambiar nombre de sesión (edición en línea, Enter/Esc), nueva pestaña, cerrar sesión/pestaña. Si se cierra la sesión actual, la ventana pasa a otra; solo se cierra cuando no queda ninguna.
- **Icono de la app elegible**: cuatro montañas (Mulhacén, Teide, Aneto, Cervino) en tres estilos: `alba` (colores de amanecer), `noche` (cresta como línea verde de terminal) y `minimo` (solo la silueta); el sol que asoma es el cursor del terminal. Se elige con `icon = "<montaña>-<estilo>"` en `[window]` (por defecto `mulhacen-minimo`) y el Dock cambia al guardar la config. `wicterm icon` los lista y `wicterm icon NOMBRE TAMAÑO salida.png` exporta uno. El icono del Finder sale de `scripts/bundle.sh` (`ICON=teide-alba scripts/bundle.sh` para usar otro).
- **Barra de iconos en el sidebar**: cambia el panel inferior entre Archivos, Historial y Git, y el engranaje abre la config. Pulsar el icono activo pliega el panel.
- **Panel Git** (⌘⌥G), al estilo de PyCharm. En la pestaña **Commit** muestra la rama con commits por subir/bajar (↑/↓) y los archivos cambiados agrupados en *Changes* y *Unversioned Files*, con casillas para elegir qué entra en el commit y colores por estado (modificado, añadido, borrado, sin versionar). Un clic muestra el diff con HEAD en el editor, con **Rollback…** (pide confirmación) y **Close** (Esc); doble clic abre el archivo; el clic derecho ofrece Show Diff, Open File, Copy Path y Rollback/Delete. Abajo, el mensaje y los botones **Commit** y **Commit and Push** (Enter hace commit dentro del mensaje); en la barra, actualizar ⟳, pull ↓ (`--ff-only`) y push ↑. La pestaña **Log** lista los últimos commits con sus ramas y etiquetas; al desplegar uno se ven sus archivos y un clic muestra el diff de ese commit.
- **Editor de archivos integrado**: clic en un archivo del árbol (o ⌘P para buscarlo por nombre) lo abre en una pestaña en la barra superior; el editor ocupa la parte de arriba y el terminal queda debajo (arrastra el separador para cambiar la proporción; ⌘J alterna el foco). ⌘-clic en el árbol escribe la ruta en el terminal como antes.
  - Resaltado de sintaxis (~200 lenguajes, incluidos TOML y TypeScript), números de línea, sangría automática, ⌘/ comentar, Tab/⇧Tab sangrar, ⌘Z/⇧⌘Z, ⌘S guardar (escritura atómica), recarga si el archivo cambia en disco, aviso al cerrar con cambios sin guardar.
  - **Archivos nuevos y guardar**: ⌘N crea un archivo sin título; ⌘S en un archivo que nunca se ha guardado abre el panel de macOS para elegir carpeta y nombre (⇧⌘S = Guardar como). Al cerrar un archivo o salir con cambios sin guardar aparece el aviso nativo «Save / Don't Save / Cancel».
  - **Sesión recordada**: al volver a abrir wicterm se reabren los mismos archivos, con el cursor, el scroll y el tamaño del editor.
  - **Buscar y reemplazar**: ⌘F busca (coincidencias resaltadas, «2 of 5», Enter / ⇧Enter o ⌘G / ⇧⌘G para moverse); ⌥⌘F añade reemplazar (Enter reemplaza una, ⌘Enter todas, en un solo paso de deshacer). Mayúsculas inteligentes: distingue mayúsculas en cuanto la búsqueda lleva alguna.
  - **Ir a la definición e información al pasar el ratón**: ⌘-clic o F12 salta a la definición (Ctrl+- vuelve atrás); al dejar el ratón quieto sobre un símbolo se muestra su firma y documentación, y los errores que haya en ese punto.
  - **Autocompletado con LSP**: usa el servidor de lenguaje que tengas en el PATH (rust-analyzer, clangd, pyright, typescript-language-server, gopls, sourcekit-lsp…), con diagnósticos subrayados en el código y el mensaje en la barra de estado del editor. Si no hay servidor, sugiere palabras de los archivos abiertos. Configurable en `[editor]` / `[editor.servers]`.
- **Integración con agentes (Claude Code, Codex, Gemini CLI, opencode)**: `wicterm agents install` registra wicterm como servidor MCP en los agentes que tengas instalados (`wicterm agents status` para ver el estado, `wicterm agents uninstall` para quitarlo; se guarda una copia `*.wicterm-backup` de cada configuración que se toca). Desde cualquier agente que corra en wicterm:
  - **Editor**: `editor_state` (archivos abiertos, archivo activo, cursor y texto seleccionado), `editor_open`, `editor_read` (incluye cambios sin guardar), `editor_diagnostics` y `editor_propose_edit`: el cambio aparece como un diff en el editor y tú decides con **⌘↩ aceptar** (se guarda) o **Esc rechazar**; el agente recibe la respuesta.
  - **Cambios hechos por el agente con sus propias herramientas**: mientras un agente (claude, codex, gemini, opencode) corre en una pestaña, wicterm vigila la carpeta del proyecto; cada archivo que el agente modifica o crea se abre en el editor con el diff (sin quitarte el foco del terminal) y eliges **Keep** (⌘↩) o **Undo** (Esc), que restaura la versión anterior.
  - **Terminal**: `terminal_list` (sesiones y pestañas), `terminal_read`, `terminal_commands` y `terminal_command_output` (comandos recientes con su salida y código de salida), `terminal_run` (ejecuta en una pestaña aparte que puedes ver y espera el resultado) y `terminal_send` (teclas, p. ej. Ctrl-C).
- **Los mismos atajos de edición en todos los campos de texto** (renombrar sesión en el sidebar o en ⌘O, búsqueda de ⌘R): ⌥←/→, ⌘←/→, ⇧ para seleccionar, ⌥⌫/⌘⌫, ⌘A/C/X/V, y Ctrl-A/E/U/K/W como en el shell. Al renombrar, el nombre aparece seleccionado.
- **Edición del comando con ratón y teclado** (zsh): clic para mover el cursor, doble clic selecciona palabra, triple clic el comando, ⇧+clic extiende; escribir, ⌫ o pegar sobre una selección la reemplaza. La integración de zsh informa a wicterm de la posición del cursor y la longitud del comando (`OSC 133;X`), así que el borrado es exacto. En bash/fish solo funciona clic para mover.
- **Árbol de ficheros** con iconos y colores por tipo (Nerd Font, detectada automáticamente) y carpetas tabuladas con guías por nivel, del cwd de la tab activa: clic para expandir; doble clic en un directorio hace `cd`; clic en un fichero escribe su ruta; doble clic lo abre.
- **Configuración por dotfile** (`~/.config/wicterm/config.toml`) con **recarga en caliente**: fuente, colores, sidebar, shell, scrollback y keybindings.
- Selección con ratón y copiar/pegar (con bracketed paste), reporte de ratón SGR para vim/htop/etc., IME (acentos y teclas muertas), Option como Alt, scrollback, campana visual, foco.

## Instalación

```sh
cargo build --release
./target/release/wicterm            # abre una ventana
scripts/bundle.sh --install         # crea /Applications/Wicterm.app
```

## CLI

```
wicterm                     ventana en la sesión más reciente (o crea "main")
wicterm new [NOMBRE]        ventana en una sesión nueva
wicterm new -d [NOMBRE]     sesión nueva en segundo plano
wicterm attach NOMBRE       ventana adjunta a NOMBRE
wicterm ls                  lista las sesiones
wicterm kill NOMBRE         mata una sesión
wicterm rename VIEJO NUEVO  renombra una sesión
wicterm send NOMBRE TEXTO   escribe en la tab activa (\n = Enter)
wicterm capture NOMBRE      imprime la pantalla visible de la tab activa
wicterm history [N]         últimos N comandos ejecutados (todas las sesiones)
wicterm kill-server         para el daemon (mata todas las sesiones)
wicterm config [--init]     muestra la ruta de la config / crea un ejemplo
```

## Atajos por defecto

| Atajo | Acción |
|---|---|
| ⌘T / ⌘W | nueva tab / cerrar tab |
| ⌘1…⌘9, ⌘⇧[ ⌘⇧], ⌃Tab | cambiar de tab |
| ⌘B | mostrar u ocultar el sidebar |
| ⌘E | panel de ficheros en el sidebar |
| ⌘Y | panel de histórico de la tab en el sidebar |
| ⌘P | abrir archivo por nombre |
| ⌘J | alternar foco editor / terminal |
| ⌘N | archivo nuevo |
| ⌘S / ⇧⌘S | guardar / guardar como |
| ⌘W | cerrar archivo (con el editor enfocado) |
| ⌘F / ⌥⌘F | buscar / buscar y reemplazar |
| ⌘G / ⇧⌘G | siguiente / anterior coincidencia |
| F12 o ⌘-clic / Ctrl+- | ir a la definición / volver |
| ⌘H / ⌘M | ocultar / minimizar |
| ⌥← / ⌥→ | palabra anterior / siguiente |
| ⌘← / ⌘→ | inicio / fin de la línea |
| ⌥⌫ / ⌘⌫ | borrar palabra / hasta el inicio (⌥⌦ / ⌘⌦ hacia delante) |
| ⇧← ⇧→ (+⌥ palabra, +⌘ línea) | seleccionar en el comando |
| ⌘A / ⌘X | seleccionar el comando / cortar |
| ⌘R | buscar en el histórico global |
| ⌘↑ / ⌘↓ | comando anterior / siguiente |
| ⌘⇧C | copiar la salida del último comando |
| ⌘⇧E | sidebar a izquierda o derecha |
| ⌘O | panel de sesiones |
| ⌘⇧N | nueva sesión |
| ⌘D / ⌘Q / cerrar ventana | desconectarse (la sesión sigue viva) |
| ⌘C / ⌘V | copiar / pegar |
| ⌘K | limpiar scrollback |
| ⌘= ⌘- ⌘0 | tamaño de fuente |
| ⌘, | abrir la config |
| ⇧PgUp / ⇧PgDn | desplazar el scrollback |

Todos se pueden redefinir en `[keybindings]` (`"cmd+shift+t" = "new_tab"`, `"cmd+k" = "none"`).

## Configuración

`wicterm config --init` escribe un ejemplo comentado. Se busca en `$WICTERM_CONFIG`, `$XDG_CONFIG_HOME/wicterm/config.toml`, `~/.config/wicterm/config.toml` y `~/.wicterm.toml`, por ese orden.

```toml
[font]
family = "Menlo"
fallback = []          # vacío = Nerd Fonts instaladas
size = 14.0

[sidebar]
position = "right"     # "left" | "right"
width = 30
show_files = true
panel = "files"        # "files" | "history"
show_hidden = false

[terminal]
block_spacing = 0.8    # espacio alrededor del separador entre comandos

[shell]
args = ["-l"]
integration = true     # bloques + histórico (zsh/bash/fish)

[colors]
background = "#16181d"
accent = "#7aa2f7"
```

## Arquitectura

```
┌──────────── wicterm (GUI) ────────────┐        ┌────────── wicterm daemon ──────────┐
│ winit window · wgpu renderer          │  unix  │ hub thread (estado único)          │
│ sidebar · file tree · overlay         │◀──────▶│ sesiones → tabs → Term + PTY       │
│ input → ClientMsg                     │ socket │ snapshots de pantalla (~140 fps máx)│
└───────────────────────────────────────┘        └────────────────────────────────────┘
```

- `src/daemon.rs`: servidor y modelo de sesiones/tabs, polling del cwd y del proceso (libproc), bloques e histórico.
- `src/pty.rs`: lector de PTY propio. Detecta las marcas OSC 133 (`A` prompt, `C;cmdline=` comando, `D;exit` fin) y las ancla en el grid como caracteres invisibles de uso privado, de modo que las fronteras de bloque se mueven con el texto al hacer scroll, al redimensionar y cuando el scrollback descarta líneas.
- `src/shell/`: scripts de integración. zsh se carga vía `ZDOTDIR`, bash vía `--rcfile` y fish vía `XDG_DATA_DIRS`; los ficheros de configuración del usuario se cargan igual que siempre.
- `src/proto.rs`: protocolo (postcard con prefijo de longitud).
- `src/gui/`: ventana, renderer (`render.rs`, `shader.wgsl`), atlas de glifos (`glyphs.rs`), teclado (`input.rs`), árbol de ficheros (`filetree.rs`).
- Socket, pid y log del daemon: `~/Library/Application Support/wicterm/` (o `$WICTERM_RUNTIME_DIR`).

## Pendiente para próximas versiones

Splits de paneles; diffs de frames en lugar de snapshots completos; búsqueda en el scrollback; hipervínculos OSC 8; portapapeles OSC 52; cursor parpadeante; preedit visible del IME; sesiones que sobrevivan a un reinicio del daemon.
