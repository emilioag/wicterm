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

- El panel **HISTORY** del sidebar (++cmd+y++) lista los comandos de la pestaña
  con su estado y duración. Un clic salta al bloque; doble clic lo reescribe
  en el prompt.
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
  (`[window] option_as_alt`), scrollback, campana visual.
- ++cmd+k++ limpia el scrollback; ++shift+page-up++ / ++shift+page-down++ lo
  desplazan.
