# Tests

Los resultados de los tests que corren en una pestaña se ven como en el
*test runner* de PyCharm: un árbol con ✓, ✗ y ⊘ (archivo › clase › test) y la
duración de cada uno, una barra de progreso verde o roja con
*Tests failed: 2, passed: 10 of 12 tests – 1 s 230 ms* y, a la derecha, la
salida del test seleccionado.

- ++cmd+shift+t++ cambia la pestaña activa entre el terminal y sus tests.
  Cuando el último comando de la pestaña lanzó tests, al pasar el ratón por el
  terminal aparece arriba a la derecha el botón **✓ Tests**.
- ++ctrl+shift+r++ ejecuta los tests del proyecto en una pestaña propia
  (*tests*), dentro del entorno de Python elegido en el menú Run (venv, `uv`,
  Docker). Con el editor en un archivo de tests, ejecuta solo el test bajo el
  cursor, o su clase, o el archivo entero.

Las dos acciones están también en la paleta (*Tests: …*). Los tests que lanzas
a mano en cualquier pestaña también se ven: la vista lee la salida del comando.

## Una configuración de tests

Una [configuración de run](ejecutar.md) cuyo comando lanza pytest es una
configuración de tests. Con ▶ se ejecuta como las demás, en su pestaña y con
su entorno (Docker incluido), sus `env_file` y sus dependencias, y esa pestaña
abre la vista de tests. Así no hace falta un `make test`:

```toml
[[run]]
name = "tests"
command = "pytest --reuse-db"
environment = "Docker: backend"
env_file = [".envs/.local/.django", ".envs/.local/.postgres"]
depends_on = ["postgres", "valkey"]

[run.env]
POSTGRES_HOST = "host.docker.internal"
DATABASE_URL = "postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@${POSTGRES_HOST}:${POSTGRES_PORT}/${POSTGRES_DB}"
```

- Si el comando no lo lleva, se añade `-v` detrás de `pytest`: la vista
  necesita una línea por test. Si el `addopts` del proyecto (`pytest.ini`,
  `pyproject.toml`, `setup.cfg`, `tox.ini`) lleva `-q`, se añade un `v` más por
  cada `q` (`-vv`), porque si no se anulan.
- **Rerun**, **Rerun Failed** y el ▶ de una fila vuelven a ejecutar esa
  configuración (con su entorno) en su pestaña, limitada a esos tests.
- ++ctrl+shift+r++ también la usa: en un archivo de tests, solo el test bajo
  el cursor.
- 🐞 la depura y la vista de tests también se abre.
- Las rutas del contenedor en los errores (`/app/apps/x.py:12`) abren el
  archivo del proyecto.
- Un pytest entre comillas (`sh -c '… pytest'`) no cuenta: ni el `-v` ni los
  tests elegidos podrían ponerse detrás.

## Qué entiende

| Runner | Cómo se lanza | Árbol |
|---|---|---|
| pytest | `python -m pytest -v` (también `-n` de xdist y `--durations`) | archivo › clase › test › parámetros |
| unittest, Django | `python -m unittest -v`, `python manage.py test -v 2` | módulo › clase › test |
| cargo test | `cargo test` | binario › módulos › test |
| go test | `go test -v ./...` | paquete › test › subtests |
| Jest | `npx jest --verbose` | archivo › describe › test |
| Vitest | `npx vitest run --reporter=verbose` | archivo › describe › test |

Sin `-v`, pytest solo nombra los tests que fallan (en *FAILURES* y en el
resumen); el resto se cuenta pero no se lista. Para elegir el runner,
++ctrl+shift+r++ mira primero el lenguaje del archivo abierto y luego el
proyecto: `Cargo.toml`, `go.mod`, `package.json` con `jest` o `vitest`, y
para Python `pytest.ini`, `conftest.py`, `pytest` en `pyproject.toml`… o
`manage.py` (Django).

## El árbol

- El icono de cada carpeta resume lo de dentro: rojo si algo falló, girando
  mientras corre. Las duraciones son las del runner cuando las da y, si no, el
  tiempo entre un resultado y el siguiente.
- Al terminar se selecciona el primer test que ha fallado. Las carpetas con
  fallos se abren solas.
- Barra de arriba: **▶ Rerun** repite el comando, **⟳ Rerun Failed** solo los
  que han fallado, **■** lo para (Ctrl-C). **✓** y **⊘** muestran u ocultan
  los que pasaron y los ignorados, **⏱** ordena por duración, *Expand* y
  *Collapse* abren o cierran todo.
- Al pasar el ratón por una fila aparece **▶**: repite solo ese test, clase o
  archivo.
- Si la pestaña ha ejecutado tests varias veces, *‹ Run 2 of 3 ›* pasa de una
  ejecución a otra.

Para repetir solo unos tests, wicterm reescribe el comando con lo que cada
runner necesita: los *node ids* de pytest, `cargo test -- --exact a::b`,
`go test -run '^TestA$/^(sub)$' paquete`, `jest -t '^nombre$' archivo`…
Para eso necesita saber qué comando se lanzó, así que con tests lanzados a
mano hace falta la integración del shell.

## La salida

Con la raíz seleccionada se ve toda la salida del comando. Con un test, su
mensaje de error, su *traceback* o lo que imprimió, y los botones *Go to
test* (abre su definición en el editor), `archivo:línea` (donde falló) y
*▶ Run*. Con una carpeta, la salida de sus tests. Cualquier `archivo:línea`
de la salida (`File "x.py", line 12`, `src/x.rs:12:5`,
`(src/a.test.js:9:21)`…) es un enlace al editor.

## Ver la diferencia

Cuando un test falla al comparar dos valores, como en PyCharm aparece
**⇄ Show Difference** (o la tecla ++d++): el panel de salida pasa a mostrar
*Expected* y *Actual* lado a lado. Las líneas distintas se marcan en rojo y
verde, y lo que cambia dentro de una línea, más intenso. Cada lado tiene su
botón *Copy*. Los diccionarios, listas y structs largos se parten en una línea
por elemento para que la comparación se vea bien.

| Runner | De dónde salen los valores |
|---|---|
| pytest | `assert actual == expected`; con `-vv`, el *Full diff* completo |
| unittest | `assertEqual(first, second)`: `first != second` y su diff |
| cargo test | `assert_eq!(left, right)`: `left:` / `right:` |
| go test | testify (`expected:` / `actual:`) o mensajes `got X, want Y` |
| Jest, Vitest | el bloque `- Expected` / `+ Received`, o `Expected:` / `Received:` |

Sin `-vv`, pytest acorta los valores largos (`{'a': 1, ...}`), y la diferencia
se queda con lo que muestre.

## Teclado

| Tecla | Qué hace |
|---|---|
| ↑ / ↓ | test anterior / siguiente |
| ← / → | cerrar / abrir una carpeta (← en un test va a su carpeta) |
| ⏎ o F4 | ir al test (en una carpeta, abrirla o cerrarla) |
| D | ver / ocultar la diferencia entre lo esperado y lo obtenido |
| Inicio / Fin | primera / última fila |
| RePág / AvPág | desplazar la salida |
| ⌃C | llega al programa, como en el terminal |
