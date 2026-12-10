# Depurador de Python

Un depurador al estilo PyCharm, integrado en el editor y en el sidebar.

## En 30 segundos

1. Clic en el **margen** de una línea (o ++cmd+f8++): aparece un punto rojo.
2. Elige la configuración en el selector de la barra de título y pulsa
   ++shift+f9++ o el **🐞**.
3. Cuando el programa llega al breakpoint, wicterm se pone delante, abre el
   archivo y resalta la línea que va a ejecutarse.
4. ++f8++ step over, ++f7++ step into, ++shift+f8++ step out, ++f9++ reanudar, ■ parar.

## Breakpoints

- **Clic en el margen** (números de línea) los pone y quita. Al pasar el ratón
  por el margen el cursor es una mano y se ve un punto tenue donde caería.
- ++cmd+f8++ pone o quita el de la línea del cursor.
- La línea con breakpoint se tiñe de rojo suave.
- Se guardan entre sesiones (`breakpoints.json` en el directorio de datos de
  wicterm) y **siguen a su línea** cuando editas por encima: añadir o borrar
  líneas los desplaza.
- ++cmd+shift+p++ › *Debug: Remove All Breakpoints* los quita todos.
- Se puede añadir o quitar breakpoints mientras se depura.

Además de los breakpoints, el depurador para en las **excepciones no
capturadas** y muestra cuál fue.

## Qué se puede depurar

La configuración elegida en el selector, si es de Python:

| Comando | Se depura como |
|---|---|
| `python script.py …` | `python -m debugpy --connect … script.py …` |
| `python -m uvicorn app:app --reload` | sin `--reload` |
| `uvicorn …`, `flask …`, `pytest …`, `hypercorn …` | como módulo (`-m uvicorn …`) |
| `python -m flask … run` | con `--no-reload` |
| `python manage.py runserver` (Django) | con `--noreload` |
| *Current File* de un `.py` | `python archivo.py` |

El comando de Python puede ir detrás de otros que lo ejecutan, como
`sh env.sh python manage.py runserver`, `uv run pytest` o `env X=1 python …`:
se conservan y se cambia el primer `python` (o `uvicorn`, `pytest`…). Lo que va
entre comillas (`sh -c '…'`) no se mira.

Los **recargadores se desactivan** porque ejecutan el programa en un proceso
hijo que el depurador no sigue.

Funciona con cualquier [entorno](ejecutar.md#entorno-de-python): venv, conda,
uv, Poetry, Pipenv, System y **Docker**.

## Mientras está parado

### En el editor

- La línea que va a ejecutarse se resalta en azul, con ▶ en el margen.
- Al final de cada línea por encima (hasta 60) aparecen los **valores de las
  variables locales que usa**: `total: 10   i: 4`.

### Panel Debug

++cmd+alt+d++ (o el icono del bicho en la barra del sidebar). Se abre solo al
empezar a depurar.

```
DEBUG  api
 ▶  ‖  ↷  ↓  ↑  ■
paused · breakpoint
FRAMES
  f  target.py:4
  <module>  target.py:9
VARIABLES
  expr = {int} 15            ← watch
▸ data = {dict} {'a': [1, 2, 3], 'b': 'hello'}
  i = {int} 4
  n = {int} 5
  total = {int} 10
▸ Globals
+ add a watch (expression)
```

- **Barra de control**: reanudar (▶, o *Start* si no se depura), pausar (‖),
  step over (↷), step into (↓), step out (↑) y parar (■).
- **Estado**: esperando a que el programa se conecte, *running*, o *paused* y
  el motivo (breakpoint, step, excepción con su mensaje).
- **Frames**: la pila; un clic muestra ese frame (su línea en el editor, sus
  variables). Los frames fuera del proyecto aparecen atenuados; *… n more
  frames* despliega el resto.
- **Variables**: las locales del frame a primer nivel y *Globals* plegado, en
  árbol: `nombre = {tipo} valor`. Un clic despliega diccionarios, listas y
  objetos. Lo desplegado **se recuerda de una parada a otra**.
- **Watches**: escribe una expresión en el campo de abajo y Enter. Se evalúa en
  el frame seleccionado en cada parada (los errores salen en rojo). × al pasar
  el ratón la quita.

## Atajos

| Atajo | Acción |
|---|---|
| ++shift+f9++ | depurar la configuración elegida |
| ++f9++ | reanudar |
| ++f8++ | step over |
| ++f7++ | step into |
| ++shift+f8++ | step out |
| ++cmd+f2++ o ■ | parar |
| ++cmd+f8++ | poner / quitar breakpoint en la línea del cursor |
| ++cmd+alt+d++ | panel Debug |

++f7++, ++f8++ y ++f9++ solo actúan mientras se depura; si no, llegan al terminal (por
ejemplo a mc o htop). Todos se pueden cambiar en `[keybindings]` (acciones
`debug`, `debug_resume`, `debug_pause`, `debug_step_over`, `debug_step_into`,
`debug_step_out`, `debug_stop`, `toggle_breakpoint`, `clear_breakpoints`,
`toggle_debug`).

## Cómo funciona

wicterm habla el **Debug Adapter Protocol** (el de VS Code) con
[debugpy](https://github.com/microsoft/debugpy):

1. wicterm escucha en un puerto local aleatorio (`127.0.0.1`).
2. Lanza la configuración en su pestaña como
   `python -m debugpy --connect 127.0.0.1:PUERTO …`; la salida y la entrada del
   programa siguen en el terminal.
3. El programa se conecta a wicterm, que envía los breakpoints y le deja
   continuar.

**debugpy se instala solo, una vez**, en la caché de wicterm
(`~/Library/Caches/wicterm/debugpy`) con
`pip install --target … --platform any debugpy`. Es Python puro, así que vale
para cualquier versión de Python (3.8 o posterior). Llega al programa por
`PYTHONPATH`: **tus entornos no se tocan** ni hace falta instalar nada en
ellos. Para instalarlo usa el `python3` del sistema.

### En Docker

Con un entorno Docker, la carpeta de debugpy se monta en el contenedor (en
`/opt/wicterm-debugpy`, solo lectura), el programa se conecta a
`host.docker.internal` y las rutas se traducen entre el contenedor (el
`WORKDIR`) y el proyecto, así que los breakpoints y los frames apuntan a tus
archivos.

## Problemas

- **«installing debugpy…» y no pasa nada**: la instalación necesita `python3`
  con pip en el `PATH` del shell de login y acceso a PyPI. Si falla, el aviso
  dice por qué; vuelve a pulsar ++shift+f9++.
- **«waiting for the program to connect…» se queda ahí**: mira la pestaña de
  ejecución; el programa pudo fallar antes de arrancar (dependencias, sintaxis).
  En Docker, comprueba que el contenedor llega a `host.docker.internal`.
- **No para en un breakpoint de una librería**: se depura con *justMyCode*,
  solo el código del proyecto.
- **Un servidor con varios procesos** (gunicorn con workers, recargadores): el
  depurador sigue el proceso principal; los hijos no se depuran.
