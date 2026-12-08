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
