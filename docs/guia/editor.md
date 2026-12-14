# Editor

Un archivo abierto aparece en una pestaña (en la barra de título con el tema
`wicterm`); el editor ocupa la parte de arriba y el terminal queda debajo.
Arrastra el separador para cambiar la proporción; doble clic en él (o
++cmd+alt+t++) oculta el terminal. ++cmd+j++ alterna el foco entre editor y
terminal.

## Abrir y guardar

- Doble clic en el árbol de archivos, o ++cmd+p++ para buscar por nombre
  (búsqueda difusa).
- ++cmd+shift+o++ (o escribir `#` en ++cmd+p++) busca un **símbolo** en todo
  el proyecto: clases, funciones, métodos y constantes, con su archivo y su
  línea. Usa el [índice del proyecto](proyectos.md#indice-del-proyecto).
- ++cmd+n++ crea un archivo sin título; ++cmd+s++ en uno que nunca se ha guardado
  abre el panel de macOS (++cmd+shift+s++ = Guardar como). La escritura es
  atómica.
- Al cerrar con cambios sin guardar aparece el aviso nativo *Save / Don't Save
  / Cancel*.
- ++cmd+alt+w++ cierra todos los archivos (paleta: *File: Close All Files*);
  *File: Close Other Files* deja solo el activo. Los que tienen cambios sin
  guardar preguntan antes, y *Cancel* para ahí.
- Si el archivo cambia en disco, se recarga.

**Archivos por sesión**: cada sesión tiene sus propias pestañas del editor; al
cambiar de sesión ves solo los suyos (los demás siguen abiertos, con sus
cambios, y vuelven al regresar). Con `[editor] files_per_session = false` todas
comparten los mismos. Al volver a abrir wicterm se reabren los archivos de cada
sesión con cursor, scroll y tamaño del editor.

## Edición

- Resaltado de sintaxis de unos 200 lenguajes (syntect), números de línea,
  sangría automática.
- ++cmd+slash++ comenta, ++tab++ / ++shift+tab++ sangran, ++cmd+z++ / ++cmd+shift+z++.
- **Varios cursores**, al estilo Sublime Text:
    - ++cmd+d++ selecciona la palabra y añade la siguiente aparición.
    - ++alt++ + arrastrar selecciona por columnas, un cursor por línea.
    - ++esc++ vuelve a un cursor.
    - ++cmd+c++ / ++cmd+v++ copian y pegan una línea por cursor.
- **Clic derecho**: un menú con deshacer y rehacer, cortar, copiar, pegar,
  seleccionar todo, ir a la definición, buscar usos, comentar, buscar y
  reemplazar, cada opción con su atajo. El cursor va donde haces clic, salvo
  que sea dentro de la selección: así cortar y copiar actúan sobre ella.

## Vista previa de Markdown

Los archivos `.md` se pueden ver renderizados **como en GitHub**: ++cmd+shift+v++,
el botón *Preview* a la derecha de la barra inferior del editor o ⇧⌘P ›
*Markdown: Toggle Preview*. Lo mismo vuelve al texto (*Source*).

- Colores de GitHub (Primer): claros si el tema de wicterm es claro, oscuros si
  es oscuro. Misma tipografía (SF Pro), tamaños, márgenes y ancho máximo.
- GFM: tablas con alineación, listas de tareas, tachado, notas al pie, bloques
  de código con el resaltado de GitHub y las alertas `> [!NOTE]`, `[!TIP]`,
  `[!IMPORTANT]`, `[!WARNING]` y `[!CAUTION]`.
- El HTML que usan los README: `<p align="center">`, `<h1 align>`, `<img
  width>`, `<table>`, `<a>`, `<br>`, `<b>`, `<sub>`, `<sup>`, `<kbd>` y
  `<details>` (un clic en el resumen lo abre).
- Imágenes PNG locales (relativas al archivo, o a la raíz del repositorio si
  empiezan por `/`). Las remotas (badges…) se muestran como una etiqueta con su
  texto alternativo.
- Enlaces: `#ancla` salta al título, las URL se abren en el navegador y las
  rutas relativas se abren en el editor (los `.md`, ya renderizados).
- Se desplaza con la rueda, ↑ ↓, espacio, RePág / AvPág, Inicio y Fin. Los
  cambios en el texto (o en disco) se ven al volver a la vista previa.

## Buscar y reemplazar

++cmd+f++ busca, con las coincidencias resaltadas y «2 of 5»; Enter / ++shift+enter++
o ++cmd+g++ / ++cmd+shift+g++ para moverse. ++cmd+alt+f++ añade reemplazar: Enter
reemplaza una, ++cmd+enter++ todas, en un solo paso de deshacer. Las mayúsculas
cuentan en cuanto la búsqueda lleva alguna.

## Autocompletado y LSP

wicterm usa el servidor de lenguaje que tengas en el `PATH`: rust-analyzer,
clangd, pyright/basedpyright, typescript-language-server, gopls,
sourcekit-lsp… Los diagnósticos aparecen subrayados y su mensaje en la barra de
estado del editor. Sin servidor, sugiere palabras de los archivos abiertos.

```toml
[editor]
lsp = true

[editor.servers]        # el servidor de cada lenguaje ([] lo desactiva)
python = ["pylsp"]
rust = ["rust-analyzer"]
```

Para Python, el servidor usa el intérprete del entorno elegido en el menú de
ejecución (venv, conda, uv) y, con un entorno Docker, corre **dentro del
contenedor** ([Ejecutar](ejecutar.md#docker)).

## Ir a la definición

++cmd++ + clic o ++f12++ salta a la definición; ++ctrl+minus++ vuelve atrás. Sin
servidor de lenguaje, wicterm busca la definición en el texto del proyecto (en
un proyecto, en su [índice](proyectos.md#indice-del-proyecto), sin leer
archivos).

Al dejar el ratón quieto sobre un símbolo se muestra su firma, su documentación
y los errores de ese punto.

## Buscar usos

++shift+f12++, ++alt+f7++, ++cmd+shift++ + clic sobre un símbolo, o ++cmd++ + clic sobre su
propia declaración (como en JetBrains) abre el panel **Usages** con todos los
sitios donde se usa, agrupados por archivo (el actual primero) y con la línea
de cada uso.

- Un clic lleva a ese uso con el nombre seleccionado (++ctrl+minus++ vuelve).
- ++f4++ / ++shift+f4++ recorren la lista.
- Los usos vienen del servidor de lenguaje (`textDocument/references`); sin
  servidor, o si no encuentra nada, de una búsqueda de la palabra completa en
  los archivos del proyecto del mismo lenguaje. En un proyecto, el
  [índice](proyectos.md#indice-del-proyecto) dice qué archivos contienen la
  palabra y solo se leen esos.

## Outline

++cmd+alt+o++ muestra las funciones, métodos, clases, structs, enums, variables y
constantes del archivo abierto, anidados como en el código y con su firma.
Marca el símbolo donde está el cursor y lo sigue; un clic lleva a él.

Los símbolos vienen del servidor de lenguaje o, sin él, de un análisis del
texto que reconoce Rust, Python, JavaScript/TypeScript, Go, C/C++, Java,
Kotlin, Swift, Lua, Ruby, Zig, shell, títulos de Markdown y secciones de TOML.

## Depurar

Clic en el margen de una línea pone un breakpoint. Ver
[Depurador de Python](depurador.md).
