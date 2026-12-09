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

La configuración se ejecuta en una **pestaña de terminal propia**, que se
reutiliza en cada ejecución. Si el terminal estaba oculto, se muestra.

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
- *compose up* / *compose down* si hay un `compose.yaml`.
- **Current File**: el archivo abierto en el editor (Python, JS/TS, Go, Rust,
  shell, Ruby, Lua).

Los nombres son cortos (`apps/api/main.py` → «api»), con el tipo y el destino
al lado en el menú.

Fuera de un proyecto solo aparece **Current File**. Con `detect = false`, solo
las configuraciones de `.wicterm/run.toml` y *Current File*.

La búsqueda de archivos de Python se hace en segundo plano y se guarda en
`.wicterm/cache/index.json` (fuera de git: la carpeta lleva su propio
`.gitignore`). El menú y *Edit Configurations…* se abren al instante con lo que
dice el índice, y la búsqueda solo vuelve a leer los archivos que cambiaron
desde la última vez. Las carpetas de `[files] exclude` no se recorren: es la
forma de dejar fuera carpetas de datos grandes.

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
```

Guardar una configuración en una carpeta que no es proyecto la convierte en
uno.

## Docker

Los servicios de `compose.yaml` construidos con un Dockerfile de Python (o un
`Dockerfile` suelto) aparecen como entornos **«Docker: servicio»**. Con uno
elegido, ▶ ejecuta con `docker compose run`:

- Monta el proyecto sobre el `WORKDIR` de la imagen, conservando su `.venv`.
- Usa la carpeta de la configuración como directorio de trabajo.
- Publica los puertos (los del servicio, los `EXPOSE` o el del servidor) y hace
  que uvicorn, Flask y Django escuchen en `0.0.0.0`.
- Arranca también las dependencias del servicio (bases de datos…).

Para el editor, el servidor de lenguaje de Python corre **dentro del
contenedor** (con el proyecto montado en su misma ruta): imports,
autocompletado y diagnósticos usan el intérprete y las librerías de la imagen,
sin instalar pyright en el Mac. Usa el pyright/basedpyright de la imagen si lo
tiene y, si no, instala basedpyright la primera vez en el volumen `wicterm-lsp`
(compartido entre proyectos). Ir a la definición de una librería abre una copia
de solo lectura del archivo del contenedor. *Restart Language Server* en el
menú lo reinicia tras cambiar dependencias.
