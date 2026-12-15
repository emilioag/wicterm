<p align="center">
  <img src="docs/icons/mulhacen-minimo.png" alt="Icono de Wicterm: la silueta del Mulhacén con el cursor del terminal como sol" width="128">
</p>

<h1 align="center">Wicterm</h1>

<p align="center">
  Terminal nativo para macOS, acelerado por GPU, con sesiones que sobreviven a la ventana,<br>
  editor con LSP, panel de Git e integración con agentes de código.
  <br><br>
  <a href="#acerca-de">Acerca de</a>
  ·
  <a href="#características">Características</a>
  ·
  <a href="#instalación">Instalación</a>
  ·
  <a href="#atajos-por-defecto">Atajos</a>
  ·
  <a href="#configuración">Configuración</a>
  ·
  <a href="#arquitectura">Arquitectura</a>
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-dea584?logo=rust&amp;logoColor=white">
  <img alt="macOS 12+" src="https://img.shields.io/badge/macOS-12%2B-1e2230?logo=apple&amp;logoColor=white">
  <img alt="GPU: wgpu / Metal" src="https://img.shields.io/badge/GPU-wgpu%20%2F%20Metal-7aa2f7">
</p>

<table align="center">
  <tr>
    <td align="center"><img src="docs/icons/mulhacen-alba.png" width="84" alt="Mulhacén, alba"></td>
    <td align="center"><img src="docs/icons/teide-alba.png" width="84" alt="Teide, alba"></td>
    <td align="center"><img src="docs/icons/aneto-alba.png" width="84" alt="Aneto, alba"></td>
    <td align="center"><img src="docs/icons/cervino-alba.png" width="84" alt="Cervino, alba"></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/icons/mulhacen-noche.png" width="84" alt="Mulhacén, noche"></td>
    <td align="center"><img src="docs/icons/teide-noche.png" width="84" alt="Teide, noche"></td>
    <td align="center"><img src="docs/icons/aneto-noche.png" width="84" alt="Aneto, noche"></td>
    <td align="center"><img src="docs/icons/cervino-noche.png" width="84" alt="Cervino, noche"></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/icons/mulhacen-minimo.png" width="84" alt="Mulhacén, mínimo"></td>
    <td align="center"><img src="docs/icons/teide-minimo.png" width="84" alt="Teide, mínimo"></td>
    <td align="center"><img src="docs/icons/aneto-minimo.png" width="84" alt="Aneto, mínimo"></td>
    <td align="center"><img src="docs/icons/cervino-minimo.png" width="84" alt="Cervino, mínimo"></td>
  </tr>
  <tr>
    <td align="center"><sub><b>Mulhacén</b><br>3.479 m</sub></td>
    <td align="center"><sub><b>Teide</b><br>3.715 m</sub></td>
    <td align="center"><sub><b>Aneto</b><br>3.404 m</sub></td>
    <td align="center"><sub><b>Cervino</b><br>4.478 m</sub></td>
  </tr>
</table>

<p align="center"><sub>Doce iconos para elegir: cuatro cumbres en tres estilos (alba, noche y mínimo). El sol que asoma es el cursor del terminal.</sub></p>

## Acerca de

Wicterm es un terminal para macOS escrito en Rust. Dibuja todo con la GPU (wgpu sobre Metal) y separa la ventana de los procesos: un daemon mantiene vivos los shells aunque cierres la ventana, como tmux, pero nativo y con ratón. Alrededor del terminal reúne lo que normalmente está repartido entre varias apps: pestañas agrupadas por sesión, árbol de archivos, histórico de comandos, un editor con servidor de lenguaje, un panel de Git al estilo de PyCharm y un servidor MCP para que los agentes de código (Claude Code, Codex, Gemini CLI, opencode) vean y usen el terminal y el editor.

Es un proyecto joven (v0.1): se usa a diario, pero aún faltan cosas (ver [Pendiente](#pendiente-para-próximas-versiones)).

## Características

### Terminal y sesiones

- **Renderizado GPU**: un único pipeline instanciado de wgpu dibuja rectángulos y glifos desde un atlas de texturas. Los glifos se rasterizan con cosmic-text/swash y se colocan en una rejilla de celdas exacta. Emoji a color y fallback automático a Nerd Fonts para powerline e iconos.
- **Daemon de sesiones** (`wicterm daemon`, arranca solo): es dueño de los PTY y del estado del terminal (`alacritty_terminal`). La GUI es solo un cliente conectado por un socket Unix. Cierra la ventana y tus procesos siguen ahí; vuelve con `wicterm attach NOMBRE`.
- **Panel de sesiones** (⌘O): lista todas las sesiones con sus tabs, cwd y clientes conectados. Desde ahí puedes adjuntarte, crear, renombrar o matar sesiones.
- **Separación de comandos (bloques)**: con la shell integration (zsh, bash y fish, se inyecta automáticamente), cada comando y su salida forman un bloque. Hay una línea con espacio por encima y por debajo (`terminal.block_spacing`, en líneas; 0 la pega al texto) bajo la salida de cada comando y una barra de estado en el margen izquierdo: verde si terminó bien, roja si falló, de color acento mientras se ejecuta. ⌘↑/⌘↓ saltan entre comandos y ⌘⇧C copia la salida del último.
- **Vista de logs, al estilo Datadog** (⇧⌘L, o el botón *≡ Logs* que aparece sobre un comando en marcha): la salida de la pestaña como en una plataforma de logs, ideal para lo que corres en local (`npm run dev`, `uvicorn --reload`, `docker compose logs -f`…). Entiende JSON por línea (pino, structlog, zap, slog…), logfmt y texto con nivel y hora, el prefijo `servicio |` de compose, y pliega los *tracebacks*. Tabla con hora, nivel y servicio; búsqueda con `key:value`, `-exclusión`, comodines y `http.status:>=500`; chips de nivel con recuento, histograma, Live / Paused y *Last run*. Un clic en una fila abre sus atributos como árbol JSON (también el JSON dentro de strings), y un clic en un valor lo añade como filtro. El daemon guarda las últimas 100 000 líneas de cada pestaña completas, sin depender del scrollback. Detalles en la [guía](docs/guia/logs.md).
- **Tests, al estilo PyCharm** (⇧⌘T, o el botón *✓ Tests* sobre un comando que lanzó tests): árbol de resultados con ✓ / ✗ / ⊘ y duraciones, barra de progreso y la salida de cada test, con `archivo:línea` como enlace al editor. Si un test falla al comparar valores, *Show Difference* muestra *Expected* y *Actual* lado a lado, con los cambios dentro de cada línea resaltados. Entiende pytest, unittest y Django, cargo test, go test, Jest y Vitest. *Rerun*, *Rerun Failed* y ▶ en cada fila repiten el comando solo con esos tests; ⌃⇧R ejecuta los tests del proyecto, o el test bajo el cursor en un archivo de tests. Detalles en la [guía](docs/guia/tests.md).
- **Docker, al estilo Dockge** (⇧⌘D, o la ballena de la barra de título): contenedores agrupados por *stack* de compose (con los compose del proyecto aún sin levantar), imágenes, volúmenes y redes, con CPU y memoria en vivo. Start, Stop, Restart, Pause, Kill, Remove, Up / Down / Pull de *stacks*, Run de imágenes, Prune, logs y shell en una pestaña propia, `docker inspect` (o el compose) en un panel de detalle, y una barra para cualquier comando `docker …`. Varias filas a la vez: ⌘-clic marca o desmarca, ⇧-clic marca un rango y ⌘A todo lo que se ve; abajo aparecen las acciones que admiten (Start, Stop, Restart, Pause, Kill, Down, Remove…, con cuántas si no son todas), que también da el botón derecho sobre una marcada y las teclas (s, R, p, d, ⌫). Lo destructivo pregunta una sola vez; Esc desmarca. Detalles en la [guía](docs/guia/docker.md).
- **Histórico de comandos**: el panel HISTORY del sidebar (⌘Y) lista los comandos de la tab con su estado y duración; clic salta al bloque y doble clic lo reescribe en el prompt. ⌘R abre un buscador global, persistente en disco (`history.jsonl`) y compartido por todas las sesiones, con cwd, sesión, duración y código de salida. Enter inserta el comando.
- **Edición del comando con ratón y teclado** (zsh): clic para mover el cursor, doble clic selecciona palabra, triple clic el comando, ⇧+clic extiende; escribir, ⌫ o pegar sobre una selección la reemplaza. La integración de zsh informa a wicterm de la posición del cursor y la longitud del comando (`OSC 133;X`), así que el borrado es exacto. En bash/fish solo funciona clic para mover.
- **Los mismos atajos de edición en todos los campos de texto** (renombrar sesión en el sidebar o en ⌘O, búsqueda de ⌘R): ⌥←/→, ⌘←/→, ⇧ para seleccionar, ⌥⌫/⌘⌫, ⌘A/C/X/V, y Ctrl-A/E/U/K/W como en el shell. Al renombrar, el nombre aparece seleccionado.
- **Menú con el botón derecho**: en el terminal, *Copy* (con texto seleccionado), *Paste*, *Split Right* / *Split Down*, *Close Pane* (o *Close Tab*), *New Tab*, *Find…*, *Copy Output of Last Command* y *Clear Scrollback*; en un panel sin foco, primero le da el foco. En el editor, *Undo* / *Redo*, *Cut* / *Copy* / *Paste*, *Select All*, *Go to Definition*, *Find Usages*, *Toggle Comment*, *Find…* y *Replace…*; el cursor va donde se hace clic, salvo dentro de la selección. Cada opción muestra su atajo. Si el programa del terminal usa el ratón (vim, htop), el clic derecho es para él: ⇧+clic derecho abre el menú.
- **Paneles divididos**: ⌘⌥V divide el terminal en dos, uno al lado del otro, con una pestaña nueva en la misma carpeta; ⌘⌥S, uno encima del otro. Cada panel se puede volver a dividir, en cualquier dirección. Un clic en un panel, o ⌘⌥←→↑↓, le da el foco: el que no lo tiene se ve atenuado y la rueda del ratón desplaza el panel que está debajo. Arrastrando un divisor se cambia el reparto. ⌘W cierra el panel con foco y su espacio pasa al de al lado. Cada panel es una pestaña de la sesión, con su propio tamaño, y la disposición la guarda el daemon: sigue igual al cerrar y reabrir la ventana. Necesita el daemon de esta versión.
- **Buscar en el terminal** (⌘F con el foco en el terminal): una barra en la esquina busca en todo el historial de la pestaña (scrollback y pantalla), también texto partido entre dos líneas. Resalta las coincidencias, dice «3 of 12» y Enter / ↑ van a la anterior (más antigua) y ⇧Enter / ↓ a la siguiente, desplazando el terminal hasta ella; ⌘G / ⇧⌘G también. Mayúsculas inteligentes, como en el editor: distingue mayúsculas en cuanto la búsqueda lleva alguna. La selección de una línea se busca al abrirla, sigue buscando mientras llega salida, y Esc la cierra. Necesita el daemon de esta versión.
- **Enlaces en el terminal**: con ⌘ pulsado, los enlaces se subrayan al pasar el ratón y ⌘-clic los abre: las URL en el navegador y las rutas (con `:línea:columna`, como las imprimen compiladores y tests) en el editor. También los **hipervínculos OSC 8** que marcan los programas (`ls --hyperlink`, `gcc`, `cargo`, `git`, `delta`…), aunque el texto visible no sea la dirección; los `file://` abren el archivo en el editor.
- **Copiar desde los programas (OSC 52)**: vim/neovim, tmux, Helix o un shell remoto por **SSH** pueden copiar al portapapeles del Mac. Solo copiar: ningún programa puede leer tu portapapeles. Se desactiva con `[terminal] osc52 = false`.
- **Acentos y métodos de entrada (IME)**: lo que se está componiendo (el `´` de una tecla muerta antes de la vocal, kana o pinyin antes de elegir) se ve subrayado donde irá el texto, en el terminal, el editor y los campos de texto, y la ventana de candidatos del sistema aparece junto al cursor.
- **Cursor parpadeante**: parpadea cuando el programa lo pide (vim en modo inserción, por ejemplo) o siempre con `[terminal] cursor_blink = true` (se aplica al guardar la config, también a las pestañas abiertas). Se queda fijo al escribir y tras 30 s sin moverse, y en segundo plano.

### Barra lateral

- **Pestañas verticales estilo Arc/Dia, agrupadas por sesión (estilo Rex)**: cada sesión es un grupo plegable con sus pestañas; filas redondeadas con icono del proceso (vim, python, ssh, git, top…), la activa elevada con sombra, × al pasar el ratón, arrastrar para reordenar. Clic en una pestaña de otra sesión cambia a esa sesión; «+» en la cabecera crea una pestaña en ella; «New Session» al final. Botón derecho sobre una sesión o pestaña: cambiar nombre de sesión (edición en línea, Enter/Esc), nueva pestaña, cerrar sesión/pestaña. Si se cierra la sesión actual, la ventana pasa a otra; solo se cierra cuando no queda ninguna.
- **Sidebar de tabs** a la izquierda o a la derecha (configurable, o ⌘⇧E en caliente). Cada tab muestra título, proceso en primer plano y cwd.
- **Barra de iconos en el sidebar**: cambia el panel inferior entre Archivos, Historial, Git y Review, y el engranaje abre la config en el editor de wicterm (al guardar se aplica sola). Pulsar el icono activo pliega el panel.
- **Árbol de ficheros** con iconos y colores por tipo (Nerd Font, detectada automáticamente) y carpetas tabuladas con guías por nivel, del cwd de la tab activa: clic para expandir; doble clic en un directorio hace `cd`; clic en un fichero escribe su ruta; doble clic lo abre.

### Editor

- **Editor de archivos integrado**: clic en un archivo del árbol (o ⌘P para buscarlo por nombre) lo abre en una pestaña en la barra superior; el editor ocupa la parte de arriba y el terminal queda debajo (arrastra el separador para cambiar la proporción; ⌘J alterna el foco). ⌘-clic en el árbol escribe la ruta en el terminal como antes.
  - Resaltado de sintaxis (~200 lenguajes, incluidos TOML y TypeScript), números de línea, sangría automática, ⌘/ comentar, Tab/⇧Tab sangrar, ⌘Z/⇧⌘Z, ⌘S guardar (escritura atómica), varios cursores al estilo Sublime Text (⌘D selecciona la palabra y añade la siguiente aparición; ⌥+arrastrar selecciona por columnas; Esc vuelve a un cursor; ⌘C/⌘V copian y pegan una línea por cursor), recarga si el archivo cambia en disco, aviso al cerrar con cambios sin guardar.
  - **Archivos nuevos y guardar**: ⌘N crea un archivo sin título; ⌘S en un archivo que nunca se ha guardado abre el panel de macOS para elegir carpeta y nombre (⇧⌘S = Guardar como). Al cerrar un archivo o salir con cambios sin guardar aparece el aviso nativo «Save / Don't Save / Cancel».
  - **Archivos por sesión**: cada sesión tiene sus propias pestañas del editor; al cambiar de sesión se ven solo los archivos abiertos en ella (los de las demás siguen abiertos, con sus cambios sin guardar, y vuelven al regresar). Con `files_per_session = false` en `[editor]` todas las sesiones comparten los mismos archivos.
  - **Sesión recordada**: al volver a abrir wicterm se reabren los mismos archivos de cada sesión, con el cursor, el scroll y el tamaño del editor.
  - **Vista previa de Markdown, como en GitHub**: ⇧⌘V (o el botón *Preview* de la barra inferior) muestra un `.md` renderizado con los colores de GitHub, claros u oscuros según el tema: tablas, listas de tareas, alertas `> [!NOTE]`, código resaltado, imágenes locales y el HTML típico de los README (`<p align="center">`, `<img width>`, `<table>`, `<details>`…). Los enlaces `#ancla` saltan al título y los relativos abren el archivo.
  - **Buscar y reemplazar**: ⌘F busca (coincidencias resaltadas, «2 of 5», Enter / ⇧Enter o ⌘G / ⇧⌘G para moverse); ⌥⌘F añade reemplazar (Enter reemplaza una, ⌘Enter todas, en un solo paso de deshacer). Mayúsculas inteligentes: distingue mayúsculas en cuanto la búsqueda lleva alguna.
  - **Ir a la definición e información al pasar el ratón**: ⌘-clic o F12 salta a la definición (Ctrl+- vuelve atrás); al dejar el ratón quieto sobre un símbolo se muestra su firma y documentación, y los errores que haya en ese punto.
  - **Autocompletado con LSP**: usa el servidor de lenguaje que tengas en el PATH (rust-analyzer, clangd, pyright, typescript-language-server, gopls, sourcekit-lsp…), con diagnósticos subrayados en el código y el mensaje en la barra de estado del editor. Si no hay servidor, sugiere palabras de los archivos abiertos. Configurable en `[editor]` / `[editor.servers]`.
- **Proyectos, al estilo VS Code**: una carpeta con `.wicterm/` dentro es un proyecto wicterm. Mientras el terminal está en ella (o en una subcarpeta), el árbol de archivos muestra la raíz del proyecto con las carpetas hasta el cwd desplegadas, y `.wicterm/settings.toml` se aplica **encima de la config global**: cualquier sección de `config.toml` (`[editor]`, `[font]`, `[colors]`…) puede ir ahí y manda en ese proyecto; al salir vuelve la global. Se recarga al guardar. Además tiene `[files] exclude`, patrones glob que se ocultan del árbol y de ⌘P (`"*.pyc"`, `"__pycache__"`, `"docs/build"`; sin `/` valen a cualquier profundidad; se suman a los de la config global), y `[run] detect`, que decide si el menú de ejecución detecta configuraciones solo. **Para convertir una carpeta en proyecto**: clic derecho en el árbol › *Open as Wicterm Project* (hace `cd` a ella), ⇧⌘P › *Project: Make Current Folder a Wicterm Project*, o simplemente guardar una configuración de ejecución (*Edit Configurations…*). El `settings.toml` nuevo trae `.wicterm` oculto. ⇧⌘P › *Preferences: Open Project Settings* lo abre (como *Open User Settings* abre la global), con el mismo autocompletado que la config; en el árbol, clic derecho en la carpeta del proyecto › *Project Settings…*.
- **Ejecutar, al estilo IntelliJ**: en la barra de título (tema `wicterm`), junto al botón de mostrar/ocultar terminal, un selector de configuración con ▶ (ejecutar; ↻ vuelve a ejecutar si ya está corriendo) y ■ (parar: envía Ctrl-C y, cuando el programa termina, cierra su pestaña). La configuración elegida se ejecuta en una pestaña de terminal propia, que se reutiliza en cada ejecución; si el terminal estaba oculto, se muestra. El selector detecta lo que hay en el **proyecto wicterm** (ver *Proyectos*; fuera de un proyecto solo ofrece **Current File**, y con `[run] detect = false` solo las de `.wicterm/run.toml`): apps **FastAPI** (`python -m uvicorn módulo:app --reload`, desde la carpeta correcta según los paquetes) y **Flask**, `manage.py` de **Django**, scripts de Python con `if __name__ == "__main__"`, scripts de `package.json` (npm/pnpm/yarn/bun según el lockfile, también en subcarpetas como `frontend/`), `cargo run`/`cargo test`, `go run .` y **Current File** (el archivo abierto). En el mismo menú se elige el **entorno de Python**: venvs del proyecto (`.venv`, `backend/.venv`…, con su versión), uv, Poetry, Pipenv, entornos de conda o System. La selección se recuerda por proyecto. *Edit Configurations…* (o *Add Configuration…* si no se detecta nada) abre el diálogo **Run Configurations**, como en IntelliJ: lista de configuraciones a la izquierda (**+** añade una vacía o una copia de una detectada para retocarla, **−** la quita) y a la derecha nombre, comando, carpeta de trabajo, variables de entorno (`KEY=valor; OTRA=valor`) y entorno de Python (el del proyecto, uno concreto o ninguno), con la línea exacta que se ejecutará. Tab cambia de campo, Enter = OK, Esc = cancelar. Se guardan en `.wicterm/run.toml`, que también se puede editar a mano (*Edit run.toml…*). **Docker**: los servicios de `compose.yaml` construidos con un Dockerfile de Python (o un `Dockerfile` suelto) aparecen como entornos «Docker: servicio». Con uno elegido, ▶ ejecuta con `docker compose run`: monta el proyecto sobre el `WORKDIR` de la imagen conservando su `.venv`, usa la carpeta de la configuración como directorio de trabajo, publica los puertos (los del servicio, los `EXPOSE` o el del servidor) y hace que uvicorn/Flask/Django escuchen en `0.0.0.0`; arranca también las dependencias del servicio (bases de datos…). También se detectan *compose up* y *compose down*. Para el editor, el servidor de lenguaje de Python corre **dentro del contenedor** (con el proyecto montado en su misma ruta), así que imports, autocompletado, hover y diagnósticos usan el intérprete y las librerías de la imagen, y no hace falta instalar pyright en el Mac: usa el pyright/basedpyright de la imagen si lo tiene y, si no, instala basedpyright la primera vez en el volumen `wicterm-lsp` (compartido entre proyectos). Ir a la definición de una librería abre una copia de solo lectura del archivo del contenedor. *Restart Language Server* en el menú lo reinicia tras cambiar dependencias. Con un venv, conda o uv elegido, el editor usa también ese intérprete. Los nombres detectados son cortos (`apps/api/main.py` → «api»), con el tipo y el destino al lado en el menú. ⇧⌘R ejecuta, ⌘F2 para, ⌃⌥R abre el menú; también en la paleta («Run: …»).
- **Depurador de Python, al estilo PyCharm**: clic en el margen del editor (o ⌘F8) pone o quita un **breakpoint** (punto rojo; al pasar el ratón se ve dónde caería). Los breakpoints se guardan entre sesiones y siguen a su línea cuando editas encima. ⇧F9, o el **bicho** de la barra de título junto a ▶, depura la configuración elegida en su pestaña de terminal (la salida y la entrada siguen ahí): `python …`, `python -m uvicorn`, Flask, Django (`manage.py runserver`), pytest o el archivo actual, con el entorno de Python elegido, también **Docker**. Al parar en un breakpoint (o en una excepción no capturada) wicterm se pone delante, abre el archivo con la **línea que va a ejecutarse resaltada** y, al final de cada línea, los **valores de las variables** que usa. El panel **Debug** del sidebar (⌘⌥D) tiene la barra de control (reanudar, pausar, step over, step into, step out, parar), los **frames** de la pila (un clic muestra ese frame), las **variables** como un árbol desplegable (`nombre = {tipo} valor`, que recuerda lo desplegado de una parada a otra) y **watches**: escribe una expresión abajo y se evalúa en cada parada (× la quita). F8 step over, F7 step into, ⇧F8 step out, F9 reanudar, ■ o ⌘F2 paran; las F solo actúan mientras se depura, si no llegan al terminal. Por dentro habla DAP con **debugpy**, que wicterm instala la primera vez en su propia caché (`pip install --target`, solo Python puro) y pasa al programa con `PYTHONPATH`: no toca tus venvs. Los recargadores (`--reload`) se desactivan al depurar. Se pueden depurar varias configuraciones a la vez (los servidores de dos proyectos): depurar o ejecutar una solo termina su propia sesión; el panel muestra una y lista las demás bajo el estado («also: …», un clic cambia), y la que para en un breakpoint pasa a mostrarse. ■ para la configuración elegida; el ■ del panel, la sesión que muestra. En Docker la carpeta de debugpy se monta en el contenedor, el programa se conecta a `host.docker.internal` y las rutas se traducen entre contenedor y proyecto. También en la paleta («Debug: …»).
- **Panel Make**: el botón del sidebar (o «View: Show Make Targets» en la paleta) lista las tareas del `Makefile` (o `GNUmakefile`, `makefile`) del proyecto, o de la carpeta de la pestaña activa fuera de uno, también las de los archivos que incluye. Debajo de cada una va su descripción: el `## texto` tras sus dependencias o el comentario justo encima. Un clic ejecuta `make <tarea>` en una pestaña nueva de la sesión, con su nombre. La lista se actualiza sola al cambiar el archivo.

### Git

- **Outline** (⌘⌥O, o el icono ≡ junto al de archivos): las funciones, métodos, clases, structs, enums, variables y constantes del archivo abierto (también las variables locales de cada función, una vez por nombre), anidados como en el código y con su firma o tipo al lado. Marca el símbolo donde está el cursor y lo sigue al moverte; un clic lleva el cursor a ese símbolo (⌃- vuelve atrás). Los símbolos vienen del servidor de lenguaje (LSP) cuando hay uno; si no, de un análisis del texto que reconoce Rust, Python, JavaScript/TypeScript, Go, C/C++, Java, Kotlin, Swift, Lua, Ruby, Zig, shell, y los títulos de Markdown y las secciones de TOML. Abajo del panel se indica de dónde salen.
- **Usos** (⇧F12 o ⌥F7 con el cursor en un símbolo, ⌘⇧-clic sobre él, o ⌘-clic sobre su propia declaración, como en JetBrains, VS Code o Zed): abre en el sidebar el panel Usages con todos los sitios donde se usa la clase, función o variable, agrupados por archivo (el actual primero) y con la línea de cada uso, el nombre resaltado. Un clic lleva a ese uso con el nombre seleccionado (⌃- vuelve atrás); F4 / ⇧F4 recorren la lista y un clic en un archivo pliega sus usos. Vienen del servidor de lenguaje (`textDocument/references`); sin servidor, o si no encuentra nada, de una búsqueda de la palabra completa en los archivos del proyecto del mismo lenguaje. Abajo se indica cuántos hay y de dónde salen.
- **Paletas de color** (`[colors] scheme`): Catppuccin (Mocha, Macchiato, Frappé y Latte), Monokai, Dracula, Nord, Gruvbox, Tokyo Night, One Dark, Solarized y Rosé Pine, con sus colores publicados para la terminal, la interfaz y el sidebar. El resaltado del editor sigue a la paleta (`[editor] theme = "auto"`): usa el tema de resaltado oficial cuando existe (Monokai Extended, Dracula, Nord…) y, si no, uno hecho con la misma paleta. Los colores que pongas a mano en `[colors]` siguen mandando sobre la paleta, y se cambia en vivo al guardar.
- **Set de iconos** (`[icons] set`): los iconos de todo wicterm (árbol de archivos, tabs, procesos, botones de los paneles y de la barra de título, run) salen del mismo set: `wicterm` (el propio: iconos de línea redondeada, como los IDE modernos; los archivos son una hoja con un símbolo dentro y los lenguajes llevan su logo en color), `devicons` (logos de los lenguajes, el de siempre), `material` (Material Design, como el Material Icon Theme), `vscode` (iconos Seti y Codicons de VS Code, de línea), `nativo` (iconos de línea e insignias de color dibujados por wicterm), `boceto` (los de `nativo` a mano alzada, estilo wireframe en papel) o `unicode` (símbolos normales, sin Nerd Font). `auto` usa devicons si hay una Nerd Font instalada; sin ella, cualquier set se dibuja como `unicode`.
- **Autocompletado en la config** (⌘,): al escribir al principio de una línea se sugieren las opciones de la sección en la que estás (en `[sidebar]`, `f` sugiere `file_icon_scale`, pero no en otra sección), con su valor por defecto y su descripción, y sin las que ya tienes puestas; aceptar inserta `clave = valor por defecto`. Después de `= `, al abrir comillas o `[`, se sugieren los valores: las opciones que admite (`"material"`, `"vscode"`…), `true` / `false`, el valor por defecto, las fuentes monoespaciadas instaladas (`family`, `fallback`), los temas del editor, los iconos de la app, los shells de `/etc/shells`, los agentes de IA, los paneles de `panels` (sin repetir los que ya están) y, en `[keybindings]`, los atajos con su acción por defecto y todas las acciones. En `[editor.servers]` se sugieren los lenguajes con su servidor por defecto. Tras `[` se sugieren los nombres de las secciones que faltan.
- **Panel Git** (⌘⌥G), al estilo de PyCharm. En la pestaña **Commit** muestra la rama con commits por subir/bajar (↑/↓) y los archivos cambiados agrupados en *Changes* y *Unversioned Files*, con casillas para elegir qué entra en el commit y colores por estado (modificado, añadido, borrado, sin versionar). Un clic muestra el diff con HEAD en el editor, con **Rollback…** (pide confirmación) y **Close** (Esc); doble clic abre el archivo; el clic derecho ofrece Show Diff, Open File, Copy Path y Rollback/Delete. Abajo, el mensaje y los botones **Commit** y **Commit and Push** (Enter hace commit dentro del mensaje); en la barra, actualizar ⟳, pull ↓ (`--ff-only`) y push ↑. La pestaña **Log** lista los últimos commits con sus ramas y etiquetas; al desplegar uno se ven sus archivos y un clic muestra el diff de ese commit.

- **Revisión de PR** (⌘⌥R, o el icono junto al de Git). El panel lista lo que se puede revisar: **esta rama** frente a su base (`origin/HEAD`, o `main`/`master`), con los commits que lleva por delante, y las **pull requests abiertas** del repositorio, que obtiene con `gh`. También puede **comparar commits**: la sección *Compare commits* lista los commits recientes de tus ramas, y un clic compara ese commit con la base que aparece en *against* (por defecto `main`; un clic en ella cambia a otra rama). Si el commit es antiguo y ya está en la base, se ve lo que ha cambiado desde él; si no, lo que su historia añade sobre la base, como en una PR. Con el clic derecho, *Use as Base for Comparisons* lo convierte en la base, para comparar un commit con otro. Los mensajes de los commits del rango se pasan al agente para que explique también por qué se hizo cada cambio. Al elegir una se abre su diff sobre el editor y el terminal: archivos con `+`/`−`, números de línea y cada cambio (hunk) con su cabecera. En la barra de arriba, **✦ Explain** pregunta a un agente de código qué hace el cambio actual y por qué importa ("añade el parámetro `x` a `y` para…") y muestra la respuesta debajo de su cabecera; el cambio actual se elige con un clic o con ← →. **✦ Explain all** explica todos los que faltan (tres agentes a la vez; el resto espera turno). **Change by change** recorre los cambios uno a uno (← →, o ‹ Prev / Next ›) y explica cada uno al llegar. El agente es el primero instalado de Claude Code, Codex, Gemini CLI y opencode, o el que elijas en `[ai]`, donde también vale un comando propio (por ejemplo `ollama run llama3.2`). Sin ninguno, **Explain** aparece deshabilitado. Las explicaciones salen en el idioma del sistema. Teclas en la vista: ↑↓ y espacio para desplazarse, `e` explica el cambio actual, `a` explica todos, `m` cambia de modo y Esc cierra.

### Agentes de código

- **Subagentes en el sidebar**: cuando Claude Code u opencode lanzan subagentes, aparecen como un árbol debajo de la pestaña del agente, con su icono, su tipo y lo que hacen (● trabajando, ✓ terminado). Un clic abre lo que ha hecho: el encargo, cada paso y el resultado, actualizado mientras trabaja. No desaparecen solos: × al pasar el ratón quita uno terminado. Claude Code se lee de `~/.claude/projects/…/subagents` y opencode de sus sesiones hijas; cada proceso se asocia a su pestaña por la variable `WICTERM_TAB` que hereda.
- **Integración con agentes (Claude Code, Codex, Gemini CLI, opencode)**: `wicterm agents install` registra wicterm como servidor MCP en los agentes que tengas instalados (`wicterm agents status` para ver el estado, `wicterm agents uninstall` para quitarlo; se guarda una copia `*.wicterm-backup` de cada configuración que se toca). Desde cualquier agente que corra en wicterm:
  - **Editor**: `editor_state` (archivos abiertos, archivo activo, cursor y texto seleccionado), `editor_open`, `editor_read` (incluye cambios sin guardar), `editor_diagnostics` y `editor_propose_edit`: el cambio aparece como un diff en el editor y tú decides con **⌘↩ aceptar** (se guarda) o **Esc rechazar**; el agente recibe la respuesta.
  - **Cambios hechos por el agente con sus propias herramientas**: mientras un agente (claude, codex, gemini, opencode) corre en una pestaña, wicterm vigila la carpeta del proyecto; cada archivo que el agente modifica o crea se abre en el editor con el diff (sin quitarte el foco del terminal) y eliges **Keep** (⌘↩) o **Undo** (Esc), que restaura la versión anterior.
  - **Terminal**: `terminal_list` (sesiones y pestañas), `terminal_read`, `terminal_commands` y `terminal_command_output` (comandos recientes con su salida y código de salida), `terminal_run` (ejecuta en una pestaña aparte que puedes ver y espera el resultado) y `terminal_send` (teclas, p. ej. Ctrl-C).

### Personalización

- **Icono de la app elegible**: cuatro montañas (Mulhacén, Teide, Aneto, Cervino) en tres estilos: `alba` (colores de amanecer), `noche` (cresta como línea verde de terminal) y `minimo` (solo la silueta); el sol que asoma es el cursor del terminal. Se elige con `icon = "<montaña>-<estilo>"` en `[window]` (por defecto `mulhacen-minimo`) y el Dock cambia al guardar la config. `wicterm icon` los lista y `wicterm icon NOMBRE TAMAÑO salida.png` exporta uno. El icono del Finder sale de `scripts/bundle.sh` (`ICON=teide-alba scripts/bundle.sh` para usar otro). Cada pestaña nueva empieza con esa montaña dibujada con bloques de colores (`[terminal] banner = false` la quita; `wicterm icon banner` la imprime).
- **Paleta de comandos** (⇧⌘P), como en VS Code: todos los comandos de wicterm agrupados por categoría (Preferences, File, Edit, Go, View, Terminal, Session, Window) con su atajo, búsqueda difusa y los usados recientemente arriba. Desde ella se abre la configuración y se cambia el icono de la app con vista previa en el Dock (se guarda en `config.toml`). Comparte la caja con ⌘P: escribir `>` pasa a comandos y borrarlo vuelve a archivos.
- **Actualizaciones desde GitHub**: comprueba al arrancar y cada 6 horas si hay una versión nueva en las releases. Si la hay, aparece un botón «↑ 0.2.0» en la barra del sidebar; un clic (o ⇧⌘P › *Update to Latest Version*) la descarga, verifica su SHA-256, sustituye `Wicterm.app` y ofrece reiniciar (las sesiones siguen vivas). En `[updates]` decides de qué te avisa: `notify = "patch"` (todas, por defecto), `"minor"` (minor y major) o `"major"`; `check = false` lo desactiva. También desde el terminal: `wicterm update` o `wicterm update --check`.
- **Tema `wicterm`** (por defecto): paleta grafito neutra y los archivos abiertos como pestañas redondeadas en la barra de título, junto a los semáforos, con botón para mostrar u ocultar el sidebar, un campo *Search* que abre la paleta y el engranaje de ajustes. Las terminales siguen en el sidebar. `[window] theme = "classic"` vuelve al aspecto anterior (pestañas de archivos sobre el editor). Los colores de `[colors]` sustituyen uno a uno los del tema.
- **Configuración por dotfile** (`~/.config/wicterm/config.toml`) con **recarga en caliente**: fuente, colores, sidebar, shell, scrollback y keybindings.
- **Fuente por zona**: `[font]` es la fuente base y `[font.terminal]`, `[font.editor]`, `[font.sidebar]` (pestañas y barra de paneles), `[font.files]` (árbol de archivos, historial, git, review) y `[font.ui]` (barra de título, paleta, menús) cambian `family`, `size` o `line_height` de cada zona; lo que no pongas se hereda de `[font]`. ⌘= / ⌘- agrandan o reducen todas a la vez.

### Además

- Selección con ratón y copiar/pegar (con bracketed paste), reporte de ratón SGR para vim/htop/etc., IME (acentos y teclas muertas), Option como Alt, scrollback, campana visual, foco.

## Documentación

La documentación completa (guías del editor, proyectos, ejecutar, depurador, Git, agentes y la referencia de configuración y atajos) está en [`docs/`](docs/) y se publica con MkDocs en **https://emilioag.github.io/wicterm/**. Para verla en local:

```sh
pip install -r docs/requirements.txt
mkdocs serve        # http://127.0.0.1:8000
```

## Instalación

Necesitas macOS 12 o posterior y Rust estable (edición 2024). Para el autocompletado del editor, el servidor de lenguaje de cada lenguaje en el `PATH` (rust-analyzer, clangd, pyright…).

```sh
cargo build --release
./target/release/wicterm            # abre una ventana
scripts/bundle.sh --install         # crea /Applications/Wicterm.app
```

Al abrirse, la app enlaza el comando `wicterm` en una carpeta escribible del `PATH` de tu shell (`/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin`…) y lo rehace si la mueves o actualizas; si ya tienes otro `wicterm` en el `PATH`, no lo toca. Si no hay ninguna escribible, ⇧⌘P › *Shell Command: Install 'wicterm' Command in PATH* lo pone en `/usr/local/bin` con la contraseña de administrador.

## CLI

```
wicterm                     ventana en la sesión más reciente (o crea "main")
wicterm new [NOMBRE]        ventana en una sesión nueva
wicterm new -d [NOMBRE]     sesión nueva en segundo plano
wicterm attach NOMBRE       ventana adjunta a NOMBRE
wicterm ls                  lista las sesiones
wicterm kill NOMBRE         mata una sesión
wicterm rename VIEJO NUEVO  renombra una sesión
wicterm send NOMBRE TEXTO   escribe en la tab activa (\n = Enter)
wicterm capture NOMBRE      imprime la pantalla visible de la tab activa
wicterm history [N]         últimos N comandos ejecutados (todas las sesiones)
wicterm kill-server         para el daemon (mata todas las sesiones)
wicterm config [--init]     muestra la ruta de la config / crea un ejemplo
wicterm agents [install|uninstall|status]
                            conecta Claude Code, Codex, Gemini CLI y opencode
wicterm update [--check]    instala la última versión de GitHub (--check: solo mira)
wicterm icon [list | NOMBRE TAMAÑO salida.png]
                            lista los iconos o exporta uno como PNG
```

## Atajos por defecto

| Atajo | Acción |
|---|---|
| ⌘T / ⌘W | nueva tab / cerrar tab (o el panel con foco) |
| ⌘⌥V / ⌘⌥S | dividir el panel: al lado / debajo |
| ⌘⌥← ⌘⌥→ ⌘⌥↑ ⌘⌥↓ | foco al panel de al lado |
| ⌘1…⌘9, ⌘⇧[ ⌘⇧], ⌃Tab | cambiar de tab |
| ⌘B | mostrar u ocultar el sidebar |
| ⌘E | panel de ficheros en el sidebar |
| ⌘Y | panel de histórico de la tab en el sidebar |
| ⌘⌥G | panel de Git en el sidebar |
| ⌘⌥R | revisión de PR en el sidebar |
| ⌘⌥O | outline del archivo abierto en el sidebar |
| ⌘D (en el editor) | seleccionar la palabra / añadir la siguiente aparición (en la terminal sigue siendo desconectar) |
| ⌥ + arrastrar (en el editor) | selección por columnas |
| ⇧⌘R / ⌘F2 / ⌃⌥R | ejecutar la configuración elegida / parar / elegir configuración y entorno |
| ⌘P | abrir archivo por nombre |
| ⇧⌘P | paleta de comandos |
| ⌘J | alternar foco editor / terminal |
| ⇧⌘V | vista previa de Markdown (como en GitHub) |
| ⇧⌘L | vista de logs de la pestaña (como Datadog) |
| ⇧⌘T | tests de la pestaña (como PyCharm) |
| ⇧⌘D | vista de Docker (como Dockge) |
| ⌃⇧R | ejecutar los tests (el del cursor en un archivo de tests) |
| ⌘N | archivo nuevo |
| ⌘S / ⇧⌘S | guardar / guardar como |
| ⌘W | cerrar archivo (con el editor enfocado) |
| ⌘F / ⌥⌘F | buscar / buscar y reemplazar |
| ⌘G / ⇧⌘G | siguiente / anterior coincidencia |
| F12 o ⌘-clic / Ctrl+- | ir a la definición / volver |
| ⇧F12, ⌥F7 o ⌘⇧-clic | buscar usos del símbolo (⌘-clic sobre la propia declaración también) |
| F4 / ⇧F4 | siguiente / anterior uso de la lista |
| ⌘H / ⌘M | ocultar / minimizar |
| ⌥← / ⌥→ | palabra anterior / siguiente |
| ⌘← / ⌘→ | inicio / fin de la línea |
| ⌥⌫ / ⌘⌫ | borrar palabra / hasta el inicio (⌥⌦ / ⌘⌦ hacia delante) |
| ⇧← ⇧→ (+⌥ palabra, +⌘ línea) | seleccionar en el comando |
| ⌘A / ⌘X | seleccionar el comando / cortar |
| ⌘R | buscar en el histórico global |
| ⌘↑ / ⌘↓ | comando anterior / siguiente |
| ⌘⇧C | copiar la salida del último comando |
| ⌘⇧E | sidebar a izquierda o derecha |
| ⌘O | panel de sesiones |
| ⌘⇧N | nueva sesión |
| ⌘D / ⌘Q / cerrar ventana | desconectarse (la sesión sigue viva) |
| ⌘C / ⌘V | copiar / pegar |
| ⌘K | limpiar scrollback |
| ⌘= ⌘- ⌘0 | tamaño de fuente (todas las zonas) |
| ⌘, | abrir la config en el editor de wicterm (con autocompletado de las opciones de cada sección) |
| ⇧PgUp / ⇧PgDn | desplazar el scrollback |

Todos se pueden redefinir en `[keybindings]` (`"cmd+shift+t" = "new_tab"`, `"cmd+k" = "none"`).

## Configuración

`wicterm config --init` escribe un ejemplo comentado. Se busca en `$WICTERM_CONFIG`, `$XDG_CONFIG_HOME/wicterm/config.toml`, `~/.config/wicterm/config.toml` y `~/.wicterm.toml`, por ese orden.

```toml
[font]
family = "Menlo"
fallback = []          # vacío = Nerd Fonts instaladas
size = 14.0

[font.files]           # también: terminal, editor, sidebar, ui
size = 12.0            # lo que falte sale de [font]

[sidebar]
position = "right"     # "left" | "right"
width = 30
show_files = true
panel = "files"        # "files" | "outline" | "usages" | "debug" | "make" | "history" | "git" | "review"
panels = ["files", "outline", "usages", "debug", "make", "history", "git", "review"]  # botones del panel, en este orden (uno que falte no tiene botón)
show_hidden = false
file_icon_scale = 1.6  # tamaño de los iconos del árbol de archivos respecto a su fuente
panel_icon_scale = 1.6 # tamaño de los iconos de los botones de los paneles

[icons]
set = "auto"           # "auto" | "wicterm" | "nativo" | "boceto" | "devicons" | "material" | "vscode" | "unicode": el mismo set en árbol de archivos, tabs, paneles y barra de título

[window]
icon = "mulhacen-minimo"   # <montaña>-<estilo>; `wicterm icon` los lista
theme = "wicterm"          # "wicterm" (archivos como pestañas en la barra de título) | "classic"

[terminal]
block_spacing = 0.8    # espacio alrededor del separador entre comandos

[shell]
args = ["-l"]
integration = true     # bloques + histórico (zsh/bash/fish)

[updates]
check = true           # buscar versiones nuevas al arrancar y cada 6 horas
notify = "patch"       # avisar de: "patch" (todas), "minor" (minor y major), "major"

[ai]                   # quién explica los cambios en la revisión de PR
agent = "auto"         # "auto", "claude", "codex", "gemini", "opencode" o "none"
command = ""           # o un comando propio: el prompt por stdin, la respuesta por stdout
language = "auto"      # idioma de las explicaciones ("auto" = el del sistema)

[colors]               # sustituye colores del tema, uno a uno
scheme = "auto"        # paleta: "auto" | "catppuccin-mocha" | "catppuccin-macchiato" | "catppuccin-frappe" | "catppuccin-latte" | "monokai" | "dracula" | "nord" | "gruvbox-dark" | "tokyo-night" | "one-dark" | "solarized-dark" | "rose-pine"
accent = "#7aa2f7"
```

## Arquitectura

```
┌──────────── wicterm (GUI) ────────────┐        ┌────────── wicterm daemon ──────────┐
│ winit window · wgpu renderer          │  unix  │ hub thread (estado único)          │
│ sidebar · file tree · overlay         │◀──────▶│ sesiones → tabs → Term + PTY       │
│ input → ClientMsg                     │ socket │ snapshots de pantalla (~140 fps máx)│
└───────────────────────────────────────┘        └────────────────────────────────────┘
```

- `src/daemon.rs`: servidor y modelo de sesiones/tabs, polling del cwd y del proceso (libproc), bloques e histórico.
- `src/pty.rs`: lector de PTY propio. Detecta las marcas OSC 133 (`A` prompt, `C;cmdline=` comando, `D;exit` fin) y las ancla en el grid como caracteres invisibles de uso privado, de modo que las fronteras de bloque se mueven con el texto al hacer scroll, al redimensionar y cuando el scrollback descarta líneas.
- `src/shell/`: scripts de integración. zsh se carga vía `ZDOTDIR`, bash vía `--rcfile` y fish vía `XDG_DATA_DIRS`; los ficheros de configuración del usuario se cargan igual que siempre.
- `src/proto.rs`: protocolo (postcard con prefijo de longitud).
- `src/gui/`: ventana, renderer (`render.rs`, `shader.wgsl`), atlas de glifos (`glyphs.rs`), teclado (`input.rs`), árbol de ficheros (`filetree.rs`).
- `src/gui/editor.rs`, `highlight.rs`, `lsp.rs`, `find.rs`, `workspace.rs`: editor, resaltado (syntect), cliente LSP, buscar/reemplazar y pestañas de archivos.
- `src/gui/git.rs`: panel de Git (llama a `git` en hilos aparte).
- `src/gui/prreview.rs`: revisión de PR (diff de la rama o de una PR con `gh`) y explicaciones por cambio con el agente de `[ai]` (`agents::explainer`).
- `src/mcp.rs`, `src/agents.rs`, `src/gui/agent.rs`, `src/gui/watch.rs`: servidor MCP para agentes, instalador de su configuración, socket de cada ventana con la revisión de diffs, y vigilancia de los archivos que cambian los agentes.
- `src/icon.rs`: los doce iconos, dibujados con tiny-skia.
- `src/update.rs`, `src/gui/updates.rs`, `src/gui/palette.rs`: actualización desde las releases de GitHub y paleta de comandos.
- Socket, pid y log del daemon: `~/Library/Application Support/wicterm/` (o `$WICTERM_RUNTIME_DIR`).

## Pendiente para próximas versiones

Sesiones que sobrevivan a un reinicio del daemon.
