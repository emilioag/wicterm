# Barra lateral

El sidebar (++cmd+b++ lo muestra u oculta) tiene dos partes: las **pestañas**
arriba y un **panel** abajo. Se coloca a la izquierda o a la derecha
(`[sidebar] position`, o ++cmd+shift+e++ en caliente) y su ancho se cambia
arrastrando su borde interior (doble clic vuelve a `[sidebar] width`).

## Pestañas

Pestañas verticales al estilo Arc, agrupadas por sesión:

- Cada sesión es un grupo plegable; «+» en su cabecera crea una pestaña en ella
  y «New Session» al final crea otra sesión.
- Cada fila muestra el icono del proceso en primer plano (vim, python, ssh,
  git, claude…), el título y el cwd; la activa aparece elevada.
- Arrastra para reordenar; × al pasar el ratón la cierra.
- Clic derecho en una sesión o pestaña: renombrar la sesión (en línea, Enter /
  Esc), nueva pestaña, cerrar.

Si cierras la sesión actual, la ventana pasa a otra; solo se cierra cuando no
queda ninguna.

## Paneles

La barra de iconos cambia el panel inferior. Pulsar el icono activo lo pliega.
El engranaje de la derecha abre la configuración.

| Panel | Atajo | Contenido |
|---|---|---|
| Files | ++cmd+e++ | árbol de archivos |
| Outline | ++cmd+alt+o++ | símbolos del archivo abierto ([Editor](editor.md#outline)) |
| Usages | — | usos del último símbolo buscado ([Editor](editor.md#buscar-usos)) |
| Debug | ++cmd+alt+d++ | depurador ([Depurador](depurador.md)) |
| Cells | ++cmd+y++ | celdas de la pestaña: comandos con su hora, y las celdas de IPython ([Terminal](terminal.md#historico-de-comandos)) |
| Git | ++cmd+alt+g++ | cambios y log ([Git](git.md)) |
| Review | ++cmd+alt+r++ | revisión de PR ([Git](git.md#revision-de-pr)) |

Qué botones aparecen y en qué orden lo decide `[sidebar] panels`:

```toml
[sidebar]
panels = ["files", "outline", "usages", "debug", "history", "git", "review"]
```

Un panel que no esté en la lista no tiene botón, pero su atajo sigue
funcionando.

## Árbol de archivos

- Muestra el cwd de la pestaña activa, o la **raíz del proyecto** si estás
  dentro de uno ([Proyectos](proyectos.md)), con las carpetas hasta el cwd
  desplegadas.
- Iconos y colores por tipo de archivo (con Nerd Font) y guías por nivel.
- Clic expande una carpeta; doble clic en una carpeta hace `cd`; doble clic en
  un archivo lo abre en el editor; ++cmd++ + clic escribe su ruta en el terminal.
- `[sidebar] show_hidden` muestra los archivos que empiezan por punto, y
  `[files] exclude` oculta los que quieras
  ([Proyectos](proyectos.md#ocultar-archivos)).

### Menú contextual

Clic derecho en un archivo, carpeta o el espacio vacío del árbol:

- **Open**, **Open in** (la app por defecto) y **Open With ›** (todas las apps
  que macOS ofrece para ese archivo, más *Choose Application…*).
- **Reveal in Finder**, **Open in Terminal** (`cd` a esa carpeta).
- **Open as Wicterm Project** en una carpeta que no lo es, o **Project
  Settings…** en una que sí ([Proyectos](proyectos.md)).
- **New File…**, **New Folder…** (el nombre se escribe en línea).
- **Cut**, **Copy**, **Paste**, **Duplicate**: usan el portapapeles del sistema,
  así que funcionan con el Finder.
- **Copy Path**, **Copy Relative Path**, **Copy Name**.
- **Rename…**, **Move to Trash**.
