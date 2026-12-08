# Git y revisión de PR

## Panel Git

++cmd+alt+g++, al estilo de PyCharm. Tiene dos pestañas.

### Commit

- La rama, con los commits por subir y bajar (↑ / ↓).
- Los archivos cambiados agrupados en *Changes* y *Unversioned Files*, con
  casillas para elegir qué entra en el commit y colores por estado
  (modificado, añadido, borrado, sin versionar).
- Un clic muestra el diff con HEAD en el editor, con **Rollback…** (pide
  confirmación) y **Close** (++esc++). Doble clic abre el archivo.
- Clic derecho: *Show Diff*, *Open File*, *Copy Path* y *Rollback / Delete*.
- Abajo, el mensaje y los botones **Commit** y **Commit and Push** (Enter hace
  commit desde el mensaje).
- En la barra: actualizar ⟳, pull ↓ (`--ff-only`) y push ↑.

### Log

Los últimos commits con sus ramas y etiquetas. Al desplegar uno se ven sus
archivos; un clic muestra el diff de ese commit.

## Revisión de PR

++cmd+alt+r++. El panel lista lo que se puede revisar:

- **Esta rama** frente a su base (`origin/HEAD`, o `main` / `master`), con los
  commits que lleva por delante.
- Las **pull requests abiertas** del repositorio (con `gh`).
- **Compare commits**: los commits recientes de tus ramas; un clic compara ese
  commit con la base que aparece en *against* (por defecto `main`; un clic en
  ella cambia de rama). Clic derecho › *Use as Base for Comparisons* lo
  convierte en la base, para comparar un commit con otro.

Al elegir una se abre su diff sobre el editor y el terminal: archivos con
`+` / `−`, números de línea y cada cambio (hunk) con su cabecera.

### Explicaciones con IA

En la barra de arriba:

- **✦ Explain** pregunta a un agente de código qué hace el cambio actual y por
  qué importa, y muestra la respuesta bajo su cabecera. El cambio actual se
  elige con un clic o con ++arrow-left++ ++arrow-right++.
- **✦ Explain all** explica todos los que faltan (tres agentes a la vez).
- **Change by change** recorre los cambios uno a uno y explica cada uno al
  llegar.

Los mensajes de los commits del rango se pasan al agente para que explique
también el porqué. Las explicaciones salen en el idioma del sistema.

El agente es el primero instalado de Claude Code, Codex, Gemini CLI y opencode,
o el que elijas:

```toml
[ai]
agent = "auto"        # "auto", "claude", "codex", "gemini", "opencode" o "none"
command = ""          # o un comando propio: prompt por stdin, respuesta por stdout
language = "auto"     # idioma de las explicaciones
```

Por ejemplo `command = "ollama run llama3.2"`. Sin ninguno, *Explain* aparece
deshabilitado.

Teclas en la vista: ++arrow-up++ ++arrow-down++ y ++space++ para desplazarse, ++e++
explica el cambio actual, ++a++ explica todos, ++m++ cambia de modo y ++esc++ cierra.
