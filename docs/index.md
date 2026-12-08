# wicterm

<p align="center">
  <img src="icons/mulhacen-noche.png" width="120" alt="wicterm">
</p>

**wicterm** es un terminal para macOS escrito en Rust. Lo dibuja todo con la GPU
(wgpu sobre Metal) y separa la ventana de los procesos: un daemon mantiene vivos
los shells aunque cierres la ventana, como tmux, pero nativo y con ratón.

Alrededor del terminal reúne lo que normalmente está repartido entre varias apps:

<div class="grid cards" markdown>

- :material-console: **Terminal y sesiones**

    Pestañas agrupadas por sesión que sobreviven a cerrar la ventana, bloques
    por comando e histórico global.

    [:octicons-arrow-right-24: Terminal](guia/terminal.md)

- :material-file-code: **Editor con LSP**

    Resaltado, autocompletado, ir a la definición, buscar usos, varios cursores
    y outline.

    [:octicons-arrow-right-24: Editor](guia/editor.md)

- :material-play: **Ejecutar y depurar**

    Configuraciones al estilo IntelliJ, entornos de Python (venv, uv, conda,
    Docker) y un depurador de Python como el de PyCharm.

    [:octicons-arrow-right-24: Depurador](guia/depurador.md)

- :material-folder-cog: **Proyectos**

    `.wicterm/settings.toml` por proyecto sobre la configuración global, como
    los workspaces de VS Code.

    [:octicons-arrow-right-24: Proyectos](guia/proyectos.md)

- :material-source-branch: **Git y revisión de PR**

    Panel de Git al estilo PyCharm y revisión de PRs con explicaciones de un
    agente de IA por cambio.

    [:octicons-arrow-right-24: Git](guia/git.md)

- :material-robot: **Agentes de código**

    Servidor MCP para Claude Code, Codex, Gemini CLI y opencode; los cambios
    que hacen se abren como diff para aceptarlos o deshacerlos.

    [:octicons-arrow-right-24: Agentes](guia/agentes.md)

</div>

## Doce iconos

Cuatro cumbres en tres estilos (alba, noche y mínimo). El sol que asoma es el
cursor del terminal.

| Mulhacén | Teide | Aneto | Cervino |
|:---:|:---:|:---:|:---:|
| ![](icons/mulhacen-alba.png){ width="72" } | ![](icons/teide-alba.png){ width="72" } | ![](icons/aneto-alba.png){ width="72" } | ![](icons/cervino-alba.png){ width="72" } |
| ![](icons/mulhacen-noche.png){ width="72" } | ![](icons/teide-noche.png){ width="72" } | ![](icons/aneto-noche.png){ width="72" } | ![](icons/cervino-noche.png){ width="72" } |
| ![](icons/mulhacen-minimo.png){ width="72" } | ![](icons/teide-minimo.png){ width="72" } | ![](icons/aneto-minimo.png){ width="72" } | ![](icons/cervino-minimo.png){ width="72" } |
| 3.479 m | 3.715 m | 3.404 m | 4.478 m |

Se elige con `icon = "<montaña>-<estilo>"` en `[window]`; ver
[Personalización](guia/personalizacion.md#icono-de-la-app).

!!! note "Estado"
    Es un proyecto joven (v0.1): se usa a diario, pero aún faltan cosas
    (ver [Pendiente](referencia/pendiente.md)).
