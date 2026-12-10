# Arquitectura

```
┌──────────── wicterm (GUI) ────────────┐        ┌────────── wicterm daemon ───────────┐
│ winit window · wgpu renderer          │  unix  │ hub thread (estado único)           │
│ sidebar · file tree · overlay         │◀──────▶│ sesiones → tabs → Term + PTY        │
│ input → ClientMsg                     │ socket │ snapshots de pantalla (~140 fps máx)│
└───────────────────────────────────────┘        └─────────────────────────────────────┘
```

La GUI es un cliente del daemon: puede cerrarse, abrirse varias veces o
actualizarse sin que los shells se enteren.

## Código

| Archivo | Qué es |
|---|---|
| `src/daemon.rs` | servidor y modelo de sesiones y pestañas; sondeo del cwd y del proceso (libproc); bloques e histórico |
| `src/pty.rs` | lector de PTY propio: detecta las marcas OSC 133 (`A` prompt, `C;cmdline=` comando, `D;exit` fin) y las ancla en el grid como caracteres invisibles, de modo que las fronteras de bloque se mueven con el texto |
| `src/shell/` | scripts de integración: zsh vía `ZDOTDIR`, bash vía `--rcfile`, fish vía `XDG_DATA_DIRS` |
| `src/proto.rs` | protocolo GUI ↔ daemon (postcard con prefijo de longitud) |
| `src/config.rs`, `src/config.example.toml` | configuración, mezcla con la de cada proyecto, ejemplo comentado |
| `src/gui/mod.rs` | ventana, eventos, sidebar, acciones |
| `src/gui/render.rs`, `shader.wgsl`, `glyphs.rs` | renderer wgpu y atlas de glifos |
| `src/gui/editor.rs`, `highlight.rs`, `find.rs`, `workspace.rs` | editor, resaltado (syntect), buscar/reemplazar, pestañas de archivos |
| `src/gui/lsp.rs`, `gotodef.rs`, `usages.rs`, `outline.rs` | cliente LSP, ir a la definición, usos y outline (con alternativas sin servidor) |
| `src/gui/index.rs` | índice del proyecto en SQLite (`.wicterm/cache/index.db`): archivos, símbolos y texto completo, al día con FSEvents |
| `src/gui/project.rs` | proyectos wicterm (`.wicterm/`) y archivos ocultos |
| `src/gui/run.rs`, `rundialog.rs`, `docker.rs` | configuraciones de ejecución, entornos de Python, Docker |
| `src/gui/dockerview.rs` | vista de Docker (⇧⌘D): contenedores por *stack*, imágenes, volúmenes y redes, vía el CLI `docker` |
| `src/gui/debug.rs` | depurador: cliente DAP para debugpy, breakpoints, panel Debug |
| `src/gui/git.rs`, `prreview.rs` | panel de Git y revisión de PR |
| `src/mcp.rs`, `src/agents.rs`, `src/gui/agent.rs`, `src/gui/watch.rs` | servidor MCP, instalador en los agentes, revisión de diffs y vigilancia de los archivos que cambian |
| `src/gui/filetree.rs`, `filemenu.rs` | árbol de archivos y su menú contextual |
| `src/icon.rs` | los doce iconos, dibujados con tiny-skia |
| `src/update.rs`, `src/gui/updates.rs`, `src/gui/palette.rs` | actualizaciones desde GitHub y paleta de comandos |

## Archivos en disco

| Ruta | Contenido |
|---|---|
| `~/.config/wicterm/config.toml` | configuración global |
| `<proyecto>/.wicterm/settings.toml`, `run.toml` | ajustes y configuraciones de ejecución del proyecto |
| `~/Library/Application Support/wicterm/` (o `$WICTERM_RUNTIME_DIR`) | socket, pid y log del daemon, histórico, estado del editor, breakpoints, selección de ejecución |
| `~/Library/Caches/wicterm/` | debugpy, copias de librerías de contenedores Docker |
