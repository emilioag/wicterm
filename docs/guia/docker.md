# Docker

Un gestor de Docker dentro de wicterm, en la línea de Dockge o Docker
Desktop: los contenedores agrupados por *stack* de compose, las imágenes,
los volúmenes y las redes, con todo lo necesario para arrancarlos,
pararlos, borrarlos o lanzarlos, sin salir del terminal.

++cmd+shift+d++ cambia el área del terminal por la vista de Docker (y al revés).
También está el botón con la ballena en la barra de título y, en la paleta de
comandos, *Docker: Show / Hide Containers, Images, Volumes and Networks*.

Todo pasa por el CLI `docker` (el del PATH de tu shell de login), así que
funciona igual con Docker Desktop, OrbStack, colima o un `DOCKER_HOST`
remoto. Mientras la vista está abierta se actualiza cada 2 s (las métricas de
CPU y memoria cada 3 s); cerrada no consulta nada. Si Docker no está en
marcha lo dice y sigue intentándolo.

## Secciones

| Sección | Columnas |
|---|---|
| **Containers** | estado (● verde en marcha, amarillo en pausa o arrancando, rojo *unhealthy*), nombre, imagen, estado, puertos, CPU, memoria |
| **Images** | `repo:tag`, ID, tamaño, antigüedad y cuántos contenedores la usan |
| **Volumes** | nombre (los anónimos al final), *stack* y driver |
| **Networks** | nombre, driver, alcance, *stack* e ID |

En **Containers** cada proyecto de compose es una fila de *stack* (▾/▸ lo
pliega) con sus servicios debajo, como en Dockge; los contenedores sueltos van
al final, en *Standalone containers*. Los archivos compose del proyecto abierto
que todavía no se han levantado aparecen como *stacks* «not created», listos
para ▲ Up. **● Running only** oculta lo parado.

El filtro (++slash++) busca en nombre, imagen, puertos, estado y servicio; en
un *stack* por su nombre muestra todos sus contenedores.

## Acciones

Al pasar el ratón por una fila aparecen sus botones principales; todas las
acciones están en el menú del botón derecho y en el panel de detalle.

| Fila | Acciones |
|---|---|
| Contenedor | ▶ Start, ■ Stop, ↻ Restart, ❚❚ Pause / ▶ Resume, Kill, ✕ Remove…, ≡ Logs, ›_ Shell, ↗ Open in Browser (el primer puerto publicado), Copy ID / Name |
| *Stack* | ▲ Up (`compose up -d --remove-orphans`: crea, recrea lo que cambió y arranca), Start, ■ Stop, ↻ Restart, ▼ Down…, ⤓ Pull, ≡ Logs, ✎ Edit Compose File |
| Imagen | ▶ Run… (deja `docker run -it --rm IMAGEN` en la barra de comandos para completarlo), ⤓ Pull, ✕ Remove…, Force Remove… |
| Volumen | ›_ Browse (un `sh` en un `alpine` temporal con el volumen en `/volume`), ✕ Remove… |
| Red | ✕ Remove… (no en `bridge`, `host` ni `none`) |

- Lo que borra (Remove, Down, Prune) pide confirmación. *Down* conserva los
  volúmenes y las imágenes.
- Las acciones rápidas (start, stop, rm…) se ejecutan en segundo plano: la
  fila muestra *stopping…* y al acabar un aviso dice si fue bien o el error de
  docker.
- **Logs**, **Shell**, **Up**, **Pull** y **Browse** se abren en una pestaña de
  terminal propia (una por contenedor o *stack*, con su nombre), así ves el
  progreso y puedes escribir. En la pestaña de logs, ++cmd+shift+l++ los
  muestra en la [vista de logs](logs.md).
- Doble clic en un contenedor: sus logs si está en marcha, si no lo arranca.
  En un *stack*: pliega o despliega.
- **Prune…** limpia lo de la sección: contenedores parados, imágenes
  *dangling*, volúmenes anónimos sin usar o redes sin usar.
- **+ New…** prepara la barra de comandos: `docker run -d --name NAME -p 8080:80 IMAGE`
  (con `NAME` seleccionado), `docker pull`, `docker volume create` o
  `docker network create`.

## Varias a la vez

++cmd++-clic marca o desmarca una fila (la seleccionada se marca con ella la
primera vez), ++shift++-clic marca el rango desde la última marcada y
++cmd+a++ marca todo lo que se ve. Con filas marcadas, la barra de comandos
deja sitio a lo que se les puede hacer: **Start**, **Stop**, **Restart**,
**Pause** / **Resume**, **Kill**, **Up**, **Down…** y **Remove…**. Cada acción
se aplica a las marcadas que la admiten; si no son todas, el botón dice a
cuántas (*■ Stop (3)*). Lo mismo con el botón derecho sobre una fila marcada,
y con las teclas ++s++ (parar o arrancar), ++shift+r++, ++p++, ++d++ y ++backspace++.

Remove, Down y Kill preguntan una sola vez, con la lista de lo que afecta.
++esc++ o **Unmark** desmarcan; un clic normal en una fila también.

## Panel de detalle

Un clic en una fila abre a la derecha (o en toda el área si es estrecha) sus
acciones, un resumen (estado, imagen, puertos, *stack*, CPU / memoria,
comando, redes…) y debajo el `docker inspect` completo; en un *stack*, su
archivo compose. *Copy* copia ese texto. La rueda desplaza el panel.

## Barra de comandos

Abajo, cualquier línea de docker (`docker` delante es opcional):
`run -d -p 8080:80 nginx`, `network create dev`, `system df`,
`compose -f otro.yaml up -d`… Las que necesitan un terminal (interactivas con
`-it`, `logs -f`, `exec`, `run` sin `-d`, `build`, `pull`, `up` sin `-d`,
`stats`) van a una pestaña *docker*; el resto se ejecuta en segundo plano y su
resultado sale en un aviso.

## Teclado

| Tecla | Acción |
|---|---|
| ++up++ / ++down++ o ++k++ / ++j++ | fila anterior / siguiente (abre el detalle) |
| ++page-up++ / ++page-down++, ++home++ / ++end++ | por páginas, principio / final |
| ++tab++ / ++shift+tab++, ++1++…++4++ | sección siguiente / anterior, o una en concreto |
| ++slash++ o ++cmd+f++ | filtrar |
| ++colon++ | barra de comandos (++enter++ ejecuta) |
| ++enter++ / ++space++ | plegar o desplegar el *stack* |
| ++s++ | arrancar o parar (Up en un *stack* sin crear) |
| ++shift+r++ | reiniciar |
| ++l++ | logs |
| ++e++ o ++x++ | shell (`exec`) |
| ++p++ | pausar / reanudar |
| ++u++ / ++d++ | Up / Down del *stack* |
| ++o++ | abrir el puerto en el navegador |
| ++backspace++ / ++delete++ | borrar (pide confirmación) |
| ++a++ | solo en marcha |
| ++n++ | nuevo… |
| ++r++ o ++cmd+r++ | actualizar ya |
| ++cmd+c++ | copiar el ID (el nombre en *stacks* y volúmenes) |
| ++escape++ | cerrar el detalle; sin detalle, volver al terminal |
