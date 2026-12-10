# Ejecutar

Al estilo IntelliJ: en la barra de título (tema `wicterm`) hay un **selector de
configuración** con tres botones:

| Botón | Atajo | Acción |
|---|---|---|
| ▶ (↻ si ya corre) | ++cmd+shift+r++ | ejecutar la configuración elegida (vuelve a ejecutarla si ya está corriendo) |
| 🐞 | ++shift+f9++ | depurarla ([Depurador](depurador.md)) |
| ■ | ++cmd+f2++ | parar: envía Ctrl-C y, cuando el programa termina, cierra su pestaña |

++ctrl+alt+r++ abre el menú del selector. Todo está también en la paleta
(«Run: …», «Debug: …»).

Cada configuración se ejecuta en una **pestaña de terminal propia**, con el
nombre de la configuración, que se reutiliza cada vez que la vuelves a
ejecutar. Ejecutar otra configuración abre otra pestaña: pueden correr varias
a la vez sin pisarse. ▶, ↻ y ■ actúan sobre la configuración elegida en el
selector. Si el terminal estaba oculto, se muestra. Si en esa pestaña arrancas
otra cosa (Claude Code, un editor…), deja de ser la de ejecución: ▶ abre una
nueva y ■ no la toca.

## Qué se detecta

Dentro de un [proyecto](proyectos.md) con `[run] detect = true`, el selector
encuentra:

- Apps **FastAPI** (`python -m uvicorn módulo:app --reload`, desde la carpeta
  correcta según los paquetes; también factorías `create_app()`) y **Flask**.
- `manage.py` de **Django** (`python manage.py runserver`).
- Scripts de Python con `if __name__ == "__main__"`.
- Scripts de `package.json` (npm, pnpm, yarn o bun según el lockfile; también
  en subcarpetas como `frontend/`).
- `cargo run` / `cargo test`, `go run .`.
- *compose up* / *compose down* por cada `compose.yaml` del proyecto (en una
  subcarpeta: *compose up (backend)*).
- **Current File**: el archivo abierto en el editor (Python, JS/TS, Go, Rust,
  shell, Ruby, Lua).

Los nombres son cortos (`apps/api/main.py` → «api»), con el tipo y el destino
al lado en el menú.

Fuera de un proyecto solo aparece **Current File**. Con `detect = false`, solo
las configuraciones de `.wicterm/run.toml` y *Current File*.

Lo que ofrece cada archivo de Python sale del
[índice del proyecto](proyectos.md#indice-del-proyecto): el menú y *Edit
Configurations…* se abren al instante, y un archivo nuevo o cambiado aparece en
la lista en cuanto se guarda. Las carpetas de `[files] exclude` no se miran: es
la forma de dejar fuera carpetas de datos grandes.

## Entorno de Python

En el mismo menú se elige el entorno en el que corren las configuraciones de
Python:

- Venvs del proyecto (`.venv`, `backend/.venv`…, con su versión).
- uv, Poetry, Pipenv (`uv run`, `poetry run`, `pipenv run`).
- Entornos de conda.
- Docker (ver abajo).
- System.

La selección (configuración y entorno) se recuerda por proyecto. El editor usa
también ese intérprete para el servidor de lenguaje.

## Configuraciones propias

*Edit Configurations…* (o *Add Configuration…* si no se detecta nada) abre el
diálogo **Run Configurations**:

- A la izquierda, la lista: **+** añade una vacía o una copia de una detectada
  para retocarla; **−** la quita.
- A la derecha: nombre, comando, carpeta de trabajo, variables de entorno
  (`KEY=valor; OTRA=valor`) y entorno de Python (el del proyecto, uno concreto o
  ninguno), con la línea exacta que se ejecutará.
- ++tab++ cambia de campo, Enter = OK, ++esc++ = cancelar.

Se guardan en `.wicterm/run.toml`, que también se edita a mano:

```toml
environment = ".venv"        # entorno por defecto (nombre como en el menú)

[[run]]
name = "API"
command = "uvicorn app.main:app --reload --port 8000"
cwd = "backend"              # relativo a la raíz del proyecto
env = { DEBUG = "1" }
python = true                # ejecutar dentro del entorno de Python elegido
environment = "uv"           # opcional: entorno de esta configuración
depends_on = ["DB"]          # opcional: configuraciones que arrancan antes
```

Guardar una configuración en una carpeta que no es proyecto la convierte en
uno.

### Variables de ficheros `.env`

`env_file` lee uno o varios ficheros `.env` (rutas relativas a la raíz del
proyecto) antes de `env`. Los valores de `env` pueden usar sus variables, y
también las de otros valores de `env`, con `${VAR}`, `$VAR` o
`${VAR:-por defecto}`. Así no hace falta un script que cargue las variables
y luego haga `exec "$@"`:

```toml
[[run]]
name = "backend"
command = "python manage.py runserver"
environment = "Docker: backend"
env_file = [".envs/.local/.django", ".envs/.local/.postgres"]

[run.env]
POSTGRES_HOST = "host.docker.internal"   # sustituye al del fichero
DATABASE_URL = "postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@${POSTGRES_HOST}:${POSTGRES_PORT}/${POSTGRES_DB}"
REDIS_URL = "redis://host.docker.internal:6379/0"
CELERY_BROKER_URL = "${REDIS_URL}"
```

- En los ficheros vale `CLAVE=valor`, `export CLAVE=valor`, comentarios con
  `#`, `"comillas dobles"` (se expanden) y `'simples'` (tal cual).
- Wicterm escribe el resultado en un fichero privado y lo pasa con
  `--env-file` en Docker, o con `set -a; . fichero` fuera de Docker: la línea
  que se ve en la terminal no muestra las contraseñas.
- El diálogo no edita `env_file`, pero lo conserva al guardar.

## Dependencias entre configuraciones

Como en PyCharm, una configuración puede depender de otras: el API de la base
de datos, el worker del API y de Redis… Al darle ▶ arrancan antes sus
dependencias (y las de estas), cada una en su propia terminal, que aparece en
el sidebar **debajo de la pestaña del run**, como los subagentes:

```toml
[[run]]
name = "DB"
command = "docker compose up db"
python = false
ready = "port:5432"          # el siguiente espera a que el puerto acepte conexiones

[[run]]
name = "API"
command = "uvicorn app.main:app --reload"
depends_on = ["DB"]
```

- Arrancan en orden: primero lo que no depende de nada. Por defecto, cada una
  sin esperar a la anterior. Con `ready = "port:5432"`, la siguiente espera a
  que ese puerto de localhost acepte conexiones (como mucho 2 minutos);
  con `ready = "5s"`, a que pasen 5 segundos.
- Si una dependencia **ya está corriendo** (su contenedor `--name`, o algo en
  el puerto de su `ready = "port:…"`, como un postgres de otra vez o de
  `docker compose up`), no se lanza otra vez: su terminal sigue los logs de
  ese contenedor (`docker logs -f`). ■ deja de seguirlos, pero no para el
  contenedor, porque no lo arrancó wicterm.
- **▶ otra vez** (rerun) reinicia solo la configuración: las dependencias que
  siguen corriendo se quedan como están; las que han terminado se arrancan de
  nuevo.
- **■** las para todas (Ctrl-C) y cierra sus terminales cuando han terminado,
  igual que la del run. Cerrar la pestaña del run también las para.
- Una dependencia puede ser cualquier configuración por su nombre, también una
  detectada. En el diálogo son los campos *Depends on* (su **▾** abre la lista
  de configuraciones para marcarlas) y *Ready when*; un nombre que no existe o
  un ciclo (A → B → A) se avisa al guardar.

## Configuraciones compuestas

Para arrancar juntas varias configuraciones que no dependen unas de otras (el
backend, el worker de Celery y Celery beat), crea una **compuesta** (las
*Compound* de PyCharm): una configuración sin comando que lista las demás.

```toml
[[run]]
name = "Todo"
compound = ["Backend", "Celery", "Beat"]
```

- ▶ en «Todo» abre su pestaña y debajo una terminal por cada parte, cada una
  con su nombre. Cada parte arranca antes sus propias dependencias
  (`depends_on`) y respeta su `ready`.
- **■** en «Todo» las para todas y cierra sus terminales; ▶ otra vez arranca
  las que hayan terminado.
- Cada parte sigue siendo una configuración normal: puedes lanzar el backend
  solo, en su propia pestaña.
- En el diálogo es el campo *Run together*, con su **▾** para marcar las
  configuraciones. Una configuración puede tener comando y además *Run
  together*: entonces arranca las demás a su lado.

Usa `depends_on` para lo que de verdad tiene que estar antes (la base de datos
antes que el backend) y `compound` para lo que simplemente quieres arrancar a
la vez.

### Solo tus configuraciones

La casilla **Detected configurations** del diálogo (o `detect_configurations =
false` en `run.toml`) quita del menú las configuraciones detectadas y *Current
File*: quedan solo las tuyas. Los entornos (venvs, Docker…) se siguen
detectando. Las detectadas siguen disponibles en el **+** del diálogo, para
copiar una y retocarla.

### Si run.toml tiene un error

Si `run.toml` no es TOML válido (por ejemplo, al pegar también las líneas
```` ``` ```` de un bloque de código), wicterm avisa con la línea del error y
no usa nada de él hasta que lo arregles. *Edit Configurations…* abre entonces
el fichero en el editor en vez del diálogo, para no escribir encima. Cada vez
que el diálogo guarda, la versión anterior queda en `.wicterm/run.toml.bak`.

## Docker

Los servicios de un `compose.yaml` construidos con un Dockerfile de Python, y
los `Dockerfile` sueltos de Python, aparecen como entornos **«Docker:
servicio»**. Se buscan en la raíz del proyecto y en sus carpetas (hasta tres
niveles): un proyecto con `backend/compose.yaml` y `worker/Dockerfile` ofrece
«Docker: api (backend)» y «Docker: Dockerfile (worker)». Un `Dockerfile` que
construye un servicio de compose, o que está junto a un compose, no aparece
por separado.

También se reconocen los compose con nombre propio dentro de carpetas como
`docker/`, `compose/`, `deploy/` u `ops/` (cualquier YAML con `services:`), como
el `docker/local.yml` de cookiecutter-django: «Docker: django
(docker/local.yml)». Se entienden las anclas y la herencia de YAML
(`django: &django`, `<<: *django`), los campos `x-…` y `extends`, y un volumen
con ruta relativa como `..:/app:z`: ese es el proyecto en el contenedor, así que
la configuración se ejecuta en `/app` sin montar nada más.

Con uno elegido, ▶ ejecuta con `docker compose run` (o `docker build` +
`docker run`) desde la carpeta del compose o del contexto de construcción:

- Monta esa carpeta sobre el `WORKDIR` de la imagen, conservando su `.venv`.
- Usa la carpeta de la configuración como directorio de trabajo.
- Si el comando es un servidor (runserver, uvicorn, gunicorn, Flask, npm…),
  publica los puertos (los del servicio, los `EXPOSE` o el del servidor) y hace
  que uvicorn, Flask y Django escuchen en `0.0.0.0`. Los demás (celery, beat,
  scripts) no publican nada, así que pueden correr a la vez que el servidor en
  la misma imagen sin chocar por el puerto.
- Arranca también las dependencias del servicio (bases de datos…).

Para el editor, el servidor de lenguaje de Python corre **dentro del
contenedor** (con el proyecto montado en su misma ruta): imports,
autocompletado y diagnósticos usan el intérprete y las librerías de la imagen,
sin instalar pyright en el Mac. Usa el pyright/basedpyright de la imagen si lo
tiene y, si no, instala basedpyright la primera vez en el volumen `wicterm-lsp`
(compartido entre proyectos). Ir a la definición de una librería abre una copia
de solo lectura del archivo del contenedor. *Restart Language Server* en el
menú lo reinicia tras cambiar dependencias.

### Configurar los entornos Docker

Cuando la detección no basta (un compose con otro nombre, un
`Dockerfile.dev`, un contexto distinto de la carpeta del Dockerfile, un
servicio que no usa Python a la vista), decláralos en *Edit Configurations…*:

- En la lista de la izquierda, bajo las configuraciones, está el grupo
  **Docker environments**. **+ › Docker environment** añade uno vacío; los de
  debajo parten de uno detectado para retocarlo. **−** lo quita.
- A la derecha: nombre, archivo (el **▾** lista los compose y Dockerfiles del
  proyecto), servicios (separados por comas), carpeta en el contenedor y
  contexto de construcción. Debajo, **Offers** muestra los entornos que dará y
  **Runs** cómo se ejecutará un comando en él.
- La casilla **Detect Docker files**, abajo a la izquierda, decide si además
  se buscan los del proyecto.

Se guardan en `.wicterm/run.toml`, que también puedes editar a mano:

```toml
detect_docker = true            # además, buscar los del proyecto (por defecto)

[[docker]]
file = "backend/compose.yaml"   # un compose o un Dockerfile, relativo al proyecto
services = ["api", "worker"]    # compose: solo estos (por defecto, los de Python)
workdir = "/code"               # dónde se monta la carpeta en el contenedor

[[docker]]
file = "ops/docker-compose.dev.yml"   # cualquier nombre: se usa `-f`

[[docker]]
file = "tools/Dockerfile.dev"
context = "."                   # contexto de construcción (por defecto, su carpeta)
name = "Tools"                  # nombre en el menú
```

- Los declarados van primero en el menú y se ofrecen aunque no parezcan de
  Python.
- Con `detect_docker = false` solo se usan los declarados (y no aparece *compose
  up* de los demás).
- `workdir` corrige la carpeta del contenedor cuando no se deduce bien (por
  defecto: el volumen `.:/ruta` del servicio, su `working_dir`, el último
  `WORKDIR` del Dockerfile o `/app`).
- El nombre del menú es el que usa `environment = "…"` en `run.toml` para
  elegirlo por defecto o para una configuración concreta.
- *Edit Configurations…* guarda las configuraciones, los entornos Docker y
  `detect_docker`, y conserva cualquier otra clave que escribas a mano.
