# Terminal y sesiones

## Sesiones que sobreviven a la ventana

wicterm tiene dos partes: la **ventana** (GUI) y un **daemon** (`wicterm daemon`,
arranca solo). El daemon es dueño de los PTY y del estado del terminal
(`alacritty_terminal`); la ventana es solo un cliente conectado por un socket
Unix. Si cierras la ventana, tus procesos siguen ahí:

```sh
wicterm                  # ventana en la sesión más reciente
wicterm attach trabajo   # ventana adjunta a la sesión "trabajo"
wicterm ls               # lista las sesiones
```

Una **sesión** es un grupo de pestañas. En el sidebar cada sesión es un grupo
plegable; un clic en una pestaña de otra sesión cambia a ella.

### Panel de sesiones

++cmd+o++ lista todas las sesiones con sus pestañas, cwd y clientes conectados.
Desde ahí te adjuntas, creas, renombras o matas sesiones. ++cmd+shift+n++ crea
una sesión nueva. ++cmd+d++ (con el terminal enfocado), ++cmd+q++ o cerrar la ventana
te desconecta: la sesión sigue viva.

## Paneles divididos

++cmd+alt+v++ divide el terminal en dos paneles, uno al lado del otro; ++cmd+alt+s++,
uno encima del otro. El panel nuevo es una pestaña nueva de la sesión, en la
misma carpeta, y cada panel se puede volver a dividir.

- Un clic en un panel, o ++cmd+alt+left++ ++cmd+alt+right++ ++cmd+alt+up++
  ++cmd+alt+down++, le da el foco. Los demás se ven atenuados.
- La rueda del ratón desplaza el panel que está debajo, tenga o no el foco.
- Arrastra un divisor para cambiar el reparto.
- ++cmd+w++ cierra el panel con foco: su espacio pasa al de al lado.
- En el sidebar, los paneles aparecen como pestañas normales. Al elegir una que
  está en un grupo se ve el grupo entero, con el foco en ella.

El clic derecho en el terminal abre un menú con *Split Right*, *Split Down* y
*Close Pane*, además de copiar, pegar, buscar, copiar la salida del último
comando y limpiar el scrollback. Si el programa usa el ratón (vim, htop), el
clic derecho es para él; con ++shift++ se abre el menú.

Cada panel tiene su propio tamaño. La disposición la guarda el daemon, así que
sigue igual al cerrar y reabrir la ventana. Hace falta el daemon de la misma
versión: con uno anterior, wicterm avisa de que hay que reiniciarlo
(`wicterm kill-server`, que cierra los shells).

## Bloques por comando

Con la *shell integration* (zsh, bash y fish; se inyecta automáticamente,
`[shell] integration = true`) cada comando y su salida forman un **bloque**:

- Una barra en el margen izquierdo: verde si terminó bien, roja si falló, de
  color acento mientras se ejecuta.
- Un separador con espacio bajo la salida de cada comando
  (`[terminal] block_spacing`, en líneas; `0` lo pega al texto).
- ++cmd+arrow-up++ / ++cmd+arrow-down++ saltan entre comandos.
- ++cmd+shift+c++ copia la salida del último comando.

## Histórico de comandos

- El panel **CELLS** del sidebar (++cmd+y++) lista las celdas de la pestaña, de
  la más nueva a la más vieja: cada comando que lanzas es una celda, con su
  número (`[3]`), la hora a la que empezó, su estado y su duración. Un clic
  salta a la celda en el terminal; doble clic la reescribe en el prompt.
- **IPython**: las celdas de un `ipython` (`In [n]`) aparecen debajo del
  comando que lo lanzó, con el mismo número que en IPython. Wicterm mantiene
  para ello `~/.ipython/profile_default/startup/99-wicterm.py` (o el de
  `$IPYTHONDIR`), que fuera de wicterm y en los kernels de Jupyter no hace
  nada. Se instala solo si ya has usado IPython alguna vez (existe
  `~/.ipython`); `[shell] ipython = false` lo desactiva. Funciona con cualquier
  forma de lanzarlo: `ipython`, `uv run ipython`, `python -m IPython`,
  `manage.py shell`…
- Donde ese fichero no llega (IPython dentro de Docker, por ssh), wicterm
  reconoce las celdas en pantalla por el prompt `In [n]:`: cuando aparece el
  siguiente número, la celda anterior ha terminado (con su código, la hora a
  la que pulsaste Enter y error si hubo un traceback). Así no se ve la celda
  mientras corre, solo cuando acaba.
- Lo mismo con la consola de Python (`>>>` / `...`): `python`,
  `manage.py shell` o `shell_plus` sin IPython, bpython. Una celda termina
  cuando vuelve a aparecer un `>>>` vacío; se numeran en orden.
- ++cmd+r++ abre un buscador **global**, persistente en disco (`history.jsonl`)
  y compartido por todas las sesiones, con cwd, sesión, duración y código de
  salida. Enter inserta el comando.
- `wicterm history [N]` imprime los últimos comandos.

## Editar el comando con el ratón

En zsh: clic mueve el cursor, doble clic selecciona una palabra, triple clic el
comando entero, ++shift++ + clic extiende. Escribir, ++backspace++ o pegar sobre una
selección la reemplaza. La integración de zsh informa a wicterm de la posición
del cursor y la longitud del comando (`OSC 133;X`), así que el borrado es
exacto. En bash y fish solo funciona clic para mover.

Atajos de edición en el prompt:

| Atajo | Acción |
|---|---|
| ++alt+arrow-left++ / ++alt+arrow-right++ | palabra anterior / siguiente |
| ++cmd+arrow-left++ / ++cmd+arrow-right++ | inicio / fin de la línea |
| ++alt+backspace++ / ++cmd+backspace++ | borrar palabra / hasta el inicio |
| ++shift+arrow-left++ ++shift+arrow-right++ (+ ++alt++ palabra, + ++cmd++ línea) | seleccionar |
| ++cmd+a++ / ++cmd+x++ | seleccionar el comando / cortar |

Los mismos atajos funcionan en todos los campos de texto de wicterm (renombrar
sesión, buscador de ++cmd+r++…), además de ++ctrl+a++ ++ctrl+e++ ++ctrl+u++ ++ctrl+k++ ++ctrl+w++
como en el shell.

## Además

- Renderizado GPU: un único pipeline de wgpu dibuja rectángulos y glifos desde
  un atlas; emoji a color y fallback automático a Nerd Fonts.
- Selección con ratón, copiar/pegar con *bracketed paste*, reporte de ratón SGR
  para vim/htop, IME (acentos y teclas muertas), ++option++ como Alt
  (`[window] option_as_alt`; los símbolos que ++option++ escribe en tu teclado,
  como la `@` de ++option+2++ en español o `# [ ] { } \ | ~`, se escriben
  igualmente), scrollback, campana visual.
- **Arrastrar archivos** a la ventana escribe su ruta en el terminal, como
  Terminal.app (`Captura\ de\ pantalla.png`): así se le pasa una imagen a
  Claude Code. Un archivo de texto soltado sobre el editor se abre ahí.
- ++cmd+k++ limpia el scrollback; ++shift+page-up++ / ++shift+page-down++ lo
  desplazan.
