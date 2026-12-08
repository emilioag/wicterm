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

Al entrar en un proyecto aparece el aviso «project *nombre*»; al salir vuelve
la configuración global.

```
mi-api/
├── .wicterm/
│   ├── settings.toml   # ajustes del proyecto
│   └── run.toml        # configuraciones de ejecución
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
