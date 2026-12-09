# Agentes de código

wicterm se lleva bien con Claude Code, Codex, Gemini CLI y opencode: les da
acceso al editor y al terminal por MCP, y te enseña lo que cambian.

## Conectarlos

```sh
wicterm agents install     # registra wicterm como servidor MCP en los agentes instalados
wicterm agents status      # qué agentes lo tienen
wicterm agents uninstall   # lo quita
```

Antes de tocar la configuración de cada agente se guarda una copia
`*.wicterm-backup`.

## Saltos de línea con Shift+Enter

En Claude Code y los demás agentes, ++shift+enter++ escribe un salto de línea
en lugar de enviar el mensaje. wicterm implementa el protocolo de teclado de
kitty, que estos programas activan para distinguir ++shift+enter++ de
++enter++. Si un agente no lo activa, wicterm le envía ++shift+enter++ como
++option+enter++ (`ESC` + `CR`), que también entienden como salto de línea.

!!! note
    El protocolo de kitty vive en el daemon de sesiones: tras actualizar desde
    una versión anterior a la 0.1.17, las pestañas que ya estaban abiertas usan
    el respaldo de ++option+enter++ hasta que reinicies el daemon
    (`wicterm kill-server`, que cierra las sesiones).

## Herramientas MCP

Desde cualquier agente que corra en wicterm:

### Editor

| Herramienta | Qué hace |
|---|---|
| `editor_state` | archivos abiertos, archivo activo, cursor y texto seleccionado |
| `editor_open` | abrir un archivo (en una línea) |
| `editor_read` | leer un archivo, con los cambios sin guardar |
| `editor_diagnostics` | errores y avisos del servidor de lenguaje |
| `editor_propose_edit` | proponer un cambio: aparece como diff y tú decides con ++cmd+enter++ (aceptar y guardar) o ++esc++ (rechazar); el agente recibe la respuesta |

### Terminal

| Herramienta | Qué hace |
|---|---|
| `terminal_list` | sesiones y pestañas |
| `terminal_read` | la pantalla de una pestaña |
| `terminal_commands`, `terminal_command_output` | comandos recientes con su salida y código de salida |
| `terminal_run` | ejecutar en una pestaña aparte que puedes ver, esperando el resultado |
| `terminal_send` | enviar teclas (p. ej. Ctrl-C) |

## Subagentes en el sidebar

Cuando un agente lanza subagentes, aparecen en el sidebar **debajo de la
pestaña del agente**, como un árbol, con el icono del agente, su tipo y lo que
hacen:

```
 ✳ claude
 ├ ✳ Explore · Find auth handlers        ●
 └ ✳ web-fetch · Read the API docs       ✓
```

● está trabajando; ✓ ha terminado. **Un clic abre lo que ha hecho** en el
editor: el encargo que recibió, cada paso (las herramientas que usó, con su
argumento principal, y lo que fue diciendo) y el resultado final. La vista se
actualiza sola mientras trabaja.

Los subagentes **no desaparecen solos**: cuando uno termina, pasa el ratón por
encima y pulsa **×** para quitarlo. Se ven los que ha lanzado el agente desde
que arrancó, mientras siga abierto.

- **Claude Code**: los subagentes de la herramienta *Agent* (`~/.claude/projects/…/subagents`).
- **opencode**: las sesiones hijas que crean sus subagentes.

Codex y Gemini CLI todavía no.

## Ver lo que cambia el agente

Mientras un agente corre en una pestaña, wicterm **vigila la carpeta del
proyecto** (la raíz del repositorio git). Cada archivo que el agente modifica o
crea, con la herramienta que sea, se abre en el editor con el diff, sin quitarte
el foco del terminal. Eliges:

- **Keep** (++cmd+enter++): te quedas el cambio.
- **Undo** (++esc++): vuelve a la versión anterior.

Varios cambios seguidos en el mismo archivo amplían el mismo diff.

Se reconoce a cada agente por su proceso: `claude` (también el Claude Code
nativo, que aparece con su número de versión, p. ej. `2.1.339`), `codex`,
`gemini`, `opencode`, o `node` / `bun` con el nombre del agente en el título.

Se ignoran `.git`, `node_modules`, `.venv`, `target`, `__pycache__`, `dist`,
`build` y similares, y no se vigila la carpeta de inicio ni `/`.
