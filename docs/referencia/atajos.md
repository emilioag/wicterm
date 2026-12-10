# Atajos de teclado

Todos se pueden redefinir en `[keybindings]` con el nombre de la acción:

```toml
[keybindings]
"cmd+shift+t" = "new_tab"
"cmd+k" = "none"           # "none" desactiva un atajo
```

El autocompletado de la config (++cmd+comma++) sugiere los atajos con su acción
por defecto y todas las acciones. La paleta (++cmd+shift+p++) muestra el atajo de
cada comando.

## Terminal y sesiones

| Atajo | Acción | Acción (`[keybindings]`) |
|---|---|---|
| ++cmd+t++ / ++cmd+w++ | nueva pestaña / cerrar pestaña | `new_tab` / `close_tab` |
| ++cmd+1++ … ++cmd+9++ | ir a la pestaña N (9 = la última) | `select_tab_N` |
| ++cmd+shift+bracket-right++ ++cmd+shift+bracket-left++, ++ctrl+tab++ | pestaña siguiente / anterior | `next_tab` / `prev_tab` |
| ++cmd+o++ | panel de sesiones | `sessions` |
| ++cmd+shift+n++ | nueva sesión | `new_session` |
| ++cmd+d++, ++cmd+q++, cerrar ventana | desconectarse (la sesión sigue viva) | `detach` / `quit` |
| ++cmd+r++ | buscar en el histórico global | `history` |
| ++cmd+arrow-up++ / ++cmd+arrow-down++ | comando anterior / siguiente | `prev_command` / `next_command` |
| ++cmd+shift+c++ | copiar la salida del último comando | `copy_last_output` |
| ++cmd+c++ / ++cmd+v++ | copiar / pegar | `copy` / `paste` |
| ++cmd+k++ | limpiar el scrollback | `clear_scrollback` |
| ++shift+page-up++ / ++shift+page-down++ | desplazar el scrollback | `scroll_page_up` / `scroll_page_down` |

## Ventana y sidebar

| Atajo | Acción | Acción |
|---|---|---|
| ++cmd+b++ | mostrar / ocultar el sidebar | `toggle_sidebar` |
| ++cmd+shift+e++ | sidebar a izquierda o derecha | `toggle_sidebar_position` |
| ++cmd+e++ | panel de archivos | `toggle_files` |
| ++cmd+y++ | panel de historial | `toggle_history` |
| ++cmd+alt+g++ | panel de Git | `toggle_git` |
| ++cmd+alt+r++ | revisión de PR | `toggle_review` |
| ++cmd+alt+o++ | outline | `toggle_outline` |
| ++cmd+alt+d++ | panel Debug | `toggle_debug` |
| ++cmd+alt+t++ | mostrar / ocultar el terminal bajo el editor | `toggle_terminal` |
| ++cmd+j++ | foco editor / terminal | `toggle_editor_focus` |
| ++cmd+p++ | abrir archivo por nombre | `open_file` |
| ++cmd+shift+o++ | ir a un símbolo del proyecto | `goto_symbol` |
| ++cmd+shift+p++ | paleta de comandos | `command_palette` |
| ++cmd+comma++ | abrir la configuración | `open_config` |
| ++cmd+equal++ ++cmd+minus++ ++cmd+0++ | tamaño de fuente | `font_bigger` / `font_smaller` / `font_reset` |
| ++cmd+h++ / ++cmd+alt+h++ / ++cmd+m++ | ocultar / ocultar otras / minimizar | `hide` / `hide_others` / `minimize` |

## Editor

| Atajo | Acción | Acción |
|---|---|---|
| ++cmd+n++ | archivo nuevo | `new_file` |
| ++cmd+s++ / ++cmd+shift+s++ | guardar / guardar como | `save_file` / `save_as` |
| ++cmd+w++ (con el editor enfocado) | cerrar archivo | `close_file` |
| ++cmd+f++ / ++cmd+alt+f++ | buscar / buscar y reemplazar | `find` / `replace` |
| ++cmd+g++ / ++cmd+shift+g++ | coincidencia siguiente / anterior | `find_next` / `find_prev` |
| ++cmd+shift+v++ | vista previa de Markdown (como en GitHub) | `toggle_markdown_preview` |
| ++cmd+shift+l++ | vista de logs de la pestaña de terminal | `toggle_logs` |
| ++cmd+shift+t++ | tests de la pestaña de terminal | `toggle_tests` |
| ++cmd+shift+d++ | vista de Docker (contenedores, imágenes, volúmenes, redes) | `toggle_docker` |
| ++ctrl+shift+r++ | ejecutar los tests (el del cursor en un archivo de tests) | `run_tests` |
| ++f12++ o ++cmd++ + clic | ir a la definición | `goto_definition` |
| ++ctrl+minus++ | volver | `go_back` |
| ++shift+f12++, ++alt+f7++ o ++cmd+shift++ + clic | buscar usos | `find_usages` |
| ++f4++ / ++shift+f4++ | uso siguiente / anterior | `next_usage` / `prev_usage` |
| ++cmd+d++ | seleccionar la palabra / añadir la siguiente aparición | — |
| ++alt++ + arrastrar | selección por columnas | — |
| ++cmd+slash++ | comentar | — |
| ++tab++ / ++shift+tab++ | sangrar / quitar sangría | — |
| ++cmd+z++ / ++cmd+shift+z++ | deshacer / rehacer | — |

## Ejecutar y depurar

| Atajo | Acción | Acción |
|---|---|---|
| ++cmd+shift+r++ | ejecutar la configuración elegida | `run` |
| ++cmd+f2++ | parar | `run_stop` |
| ++ctrl+alt+r++ | elegir configuración y entorno | `run_menu` |
| ++shift+f9++ | depurar la configuración elegida | `debug` |
| ++f9++ | reanudar | `debug_resume` |
| ++f8++ | step over | `debug_step_over` |
| ++f7++ | step into | `debug_step_into` |
| ++shift+f8++ | step out | `debug_step_out` |
| ++cmd+f8++ | poner / quitar breakpoint | `toggle_breakpoint` |

++f7++ / ++f8++ / ++f9++ solo actúan mientras se depura; si no, llegan al terminal.

## Solo desde la paleta

Sin atajo por defecto (puedes darles uno): `run_edit`, `debug_pause`,
`debug_stop`, `clear_breakpoints`, `open_project_settings`, `make_project`,
`toggle_usages`, `next_file`, `prev_file`, `check_updates`, `update_app`.
