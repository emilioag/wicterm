# Personalización

Todo se configura en `~/.config/wicterm/config.toml` (++cmd+comma++ lo abre en el
editor, con autocompletado) y se aplica al guardar. Ver la
[referencia completa](../referencia/configuracion.md). Cada
[proyecto](proyectos.md) puede cambiar cualquier ajuste para él.

## Tema de la ventana

```toml
[window]
theme = "wicterm"   # o "classic"
```

- **`wicterm`** (por defecto): paleta grafito neutra; los archivos abiertos
  como pestañas redondeadas en la barra de título, junto a los semáforos, con
  botón para el sidebar, el selector de ejecución, un campo *Search* que abre la
  paleta y el engranaje de ajustes.
- **`classic`**: las pestañas de archivos sobre el editor.

Cambiar de tema pide reabrir wicterm (la barra de título se crea al abrir).

## Paletas de color

```toml
[colors]
scheme = "catppuccin-mocha"
accent = "#ff0000"   # un color puesto a mano manda sobre la paleta
```

Disponibles: `catppuccin-mocha`, `catppuccin-macchiato`, `catppuccin-frappe`,
`catppuccin-latte`, `monokai`, `dracula`, `nord`, `gruvbox-dark`, `tokyo-night`,
`one-dark`, `solarized-dark`, `rose-pine`, y `auto` (la del tema).

El resaltado del editor sigue a la paleta (`[editor] theme = "auto"`): usa el
tema oficial cuando existe (Monokai Extended, Dracula, Nord…) y, si no, uno
hecho con la misma paleta.

## Fuentes

`[font]` es la fuente base; cada zona puede cambiar `family`, `size` o
`line_height`, y lo que no ponga se hereda:

```toml
[font]
family = "JetBrainsMono Nerd Font"
size = 14.0

[font.editor]
size = 13.0

[font.files]     # árbol de archivos, historial, git, review, debug
size = 12.0
```

Zonas: `terminal`, `editor`, `sidebar` (pestañas y barra de paneles), `files` y
`ui` (barra de título, paleta, menús). ++cmd+equal++ / ++cmd+minus++ / ++cmd+0++ cambian el
tamaño de todas a la vez.

## Iconos

```toml
[icons]
set = "auto"   # "wicterm" | "nativo" | "boceto" | "devicons" | "material" | "vscode" | "unicode"
```

El mismo set en árbol de archivos, pestañas, paneles y barra de título:

- `wicterm`: iconos de línea redondeada, como los IDE modernos.
- `nativo`: iconos de línea finos y archivos como insignias de color, dibujados
  por wicterm (no hace falta Nerd Font).
- `boceto` (o `sketch`): los iconos de `nativo` dibujados a mano alzada, como un
  wireframe en papel: trazo doble que tiembla y se pasa en los extremos, e
  insignias con el contorno a mano y sombreado de rayas.
- `devicons`: logos de los lenguajes.
- `material`: Material Design.
- `vscode`: Seti y Codicons.
- `unicode`: símbolos normales, sin Nerd Font.

`auto` usa `nativo` con el tema «nativo» y si no devicons si hay una Nerd Font
instalada; sin ella, los sets de Nerd Font se dibujan como `unicode` (`nativo`
y `boceto` no la necesitan). `[sidebar] file_icon_scale` y `panel_icon_scale` cambian
su tamaño.

## Icono de la app

Cuatro montañas (Mulhacén, Teide, Aneto, Cervino) en tres estilos: `alba`,
`noche` y `minimo`.

```toml
[window]
icon = "teide-alba"
```

El Dock cambia al guardar. También desde la paleta: *Preferences: Change App
Icon…*, con vista previa. `wicterm icon` los lista y
`wicterm icon NOMBRE TAMAÑO salida.png` exporta uno.

Cada pestaña nueva del terminal empieza con la montaña del icono dibujada con
bloques de colores, junto a la versión de wicterm y el nombre y la altura del
pico. `wicterm icon banner [NOMBRE]` la imprime. Para quitarla:

```toml
[terminal]
banner = false
```

## Paleta de comandos

++cmd+shift+p++, como en VS Code: todos los comandos agrupados por categoría
(Preferences, Project, File, Edit, Go, View, Run, Debug, Terminal…) con su
atajo, búsqueda difusa y los usados recientemente arriba. Comparte la caja con
++cmd+p++: escribir `>` pasa a comandos y borrarlo vuelve a archivos.

## Atajos

Todos se redefinen en `[keybindings]`:

```toml
[keybindings]
"cmd+shift+t" = "new_tab"
"cmd+k" = "none"           # desactivar
```

Ver [Atajos de teclado](../referencia/atajos.md).

## Autocompletado en la config

Al escribir al principio de una línea se sugieren las opciones de la sección en
la que estás, con su valor por defecto y su descripción, y sin las que ya
tienes. Después de `= ` se sugieren los valores: las opciones que admite,
`true` / `false`, las fuentes monoespaciadas instaladas, los temas, los iconos,
los shells de `/etc/shells`, los paneles… En `[keybindings]`, los atajos con su
acción por defecto y todas las acciones. Tras `[`, las secciones que faltan.
Funciona igual en el `settings.toml` de cada proyecto.
