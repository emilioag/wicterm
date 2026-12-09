# Proyectos

Un **proyecto wicterm** es una carpeta con una carpeta `.wicterm/` dentro, como
los workspaces de VS Code con `.vscode/`. Mientras el terminal está en ella o
en cualquier subcarpeta, estás «en el proyecto»:

- El árbol de archivos muestra la **raíz del proyecto**, con las carpetas
  hasta el cwd desplegadas.
- `.wicterm/settings.toml` se aplica **encima de la configuración global**.
- El menú de ejecución detecta lo que se puede ejecutar
  ([Ejecutar](ejecutar.md)). Fuera de un proyecto no se detecta nada: pasar por
  un directorio con el terminal no lo analiza.
- El proyecto se **indexa** (ver [Índice del proyecto](#indice-del-proyecto)).

Al entrar en un proyecto aparece el aviso «project *nombre*»; al salir vuelve
la configuración global.

```
mi-api/
├── .wicterm/
│   ├── settings.toml   # ajustes del proyecto
│   ├── run.toml        # configuraciones de ejecución
│   └── cache/          # índice del proyecto (fuera de git)
├── app/
└── pyproject.toml
```

## Convertir una carpeta en proyecto

Cualquiera de estas:

- Clic derecho en la carpeta del árbol › **Open as Wicterm Project**. Crea
  `.wicterm/settings.toml` y hace `cd` a la carpeta.
- ++cmd+shift+p++ › **Project: Make Current Folder a Wicterm Project** (la
  carpeta del terminal).
- Guardar una configuración de ejecución (*Run › Edit Configurations…*) en una
  carpeta que aún no es proyecto.
- A mano: `mkdir .wicterm`.

La carpeta de inicio (`~`) y `/` nunca son proyectos.

## Abrir los ajustes del proyecto

- ++cmd+shift+p++ › **Preferences: Open Project Settings (.wicterm/settings.toml)**.
  Si el terminal no está en un proyecto, convierte su carpeta en uno.
- Clic derecho en la carpeta del proyecto › **Project Settings…**.

Igual que *Preferences: Open User Settings* (++cmd+comma++) abre la global, con el
mismo **autocompletado** de secciones, claves y valores. Al guardar se aplica.

## settings.toml

El archivo nuevo empieza así:

```toml
# wicterm project settings (like VS Code's .vscode/settings.json).

[files]
exclude = [".wicterm"]

[run]
detect = true
```

### Cualquier ajuste global

Cualquier sección de `config.toml` puede ir aquí y manda en este proyecto:

```toml
[editor]
tab_width = 2

[colors]
scheme = "tokyo-night"   # para distinguir este proyecto de un vistazo

[editor.servers]
python = ["pylsp"]
```

Cómo se combinan:

- Las **tablas** se mezclan clave a clave: lo que el proyecto no pone sale de
  la global.
- Los **valores** (también las listas) del proyecto sustituyen a los globales,
  salvo `[files] exclude`, que se **suma** a la lista global.

### Ocultar archivos

`[files] exclude` oculta archivos y carpetas del **árbol de archivos** y de
**++cmd+p++**. Son patrones glob:

| Patrón | Oculta |
|---|---|
| `"__pycache__"` | cualquier archivo o carpeta con ese nombre, a cualquier profundidad |
| `"*.pyc"` | por nombre, a cualquier profundidad (`*` no cruza `/`) |
| `"docs/build"` | con `/`: esa ruta desde la raíz del proyecto |
| `"**/tmp_*"` | `**` cruza carpetas |
| `"out/"` | con `/` al final: solo carpetas |

```toml
[files]
exclude = [".wicterm", "__pycache__", "*.pyc", ".pytest_cache", "htmlcov"]
```

`[files] exclude` también vale en la configuración global, para todo:

```toml
# ~/.config/wicterm/config.toml
[files]
exclude = [".DS_Store"]
```

!!! note
    Los archivos que empiezan por punto ya se ocultan con
    `[sidebar] show_hidden = false` (por defecto). `exclude` sirve para el
    resto, y para los de punto cuando activas `show_hidden`.

### Detección de configuraciones

```toml
[run]
detect = true    # false: solo las configuraciones de .wicterm/run.toml
```

Con `detect = true` el selector de ejecución busca apps FastAPI y Flask,
Django, scripts, `package.json`, Cargo, Go y Docker Compose. Con `false` solo
ofrece las que escribas tú en `.wicterm/run.toml` y *Current File*. Ver
[Ejecutar](ejecutar.md).

## Índice del proyecto

Dentro de un proyecto, wicterm mantiene un índice en
`.wicterm/cache/index.db` (SQLite). La carpeta `cache/` lleva su propio
`.gitignore`, así que no entra en git aunque subas `.wicterm/`.

Qué guarda:

- **Los archivos** del proyecto, sin las carpetas de dependencias, de build y
  ocultas (`node_modules`, `target`, `venv`, `.git`…) ni las de
  `[files] exclude`.
- **Los símbolos** de cada archivo de código: clases, funciones, métodos,
  constantes…
- **Las palabras** de cada archivo de código (un índice de texto completo).
- Lo que ofrece cada archivo de Python al menú de ejecución.

Qué se gana:

| | Sin índice | Con índice |
|---|---|---|
| ++cmd+p++ | recorre el disco cada vez | lista al instante |
| Ir a la definición sin servidor de lenguaje | lee hasta 5000 archivos | consulta los símbolos |
| Buscar usos sin servidor | lee hasta 5000 archivos | lee solo los que contienen la palabra |
| Ir a un símbolo (++cmd+shift+o++) | — | busca en todo el proyecto |
| Menú de ejecución y vista de tests | recorren el disco | consultan el índice |

La primera vez se construye en segundo plano: en un proyecto grande, unos
segundos (unos 13 s para 22 000 archivos), y aparece el aviso *project indexed*.
Mientras tanto todo funciona como sin índice. Después se mantiene al día con
los avisos de cambios de macOS (FSEvents): un archivo guardado, un `git
checkout` o un archivo que escribe un agente llegan al índice en menos de un
segundo. Al volver a abrir el proyecto solo se comprueban fechas y tamaños, y se
releen los archivos que cambiaron.

Para dejar fuera carpetas grandes (datos, artefactos), añádelas a
`[files] exclude`. Para reconstruir el índice desde cero, borra
`.wicterm/cache/`.
