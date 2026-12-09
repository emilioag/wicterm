# Vista de logs

La salida de cualquier pestaña de terminal se puede ver como en Datadog,
Better Stack o CloudWatch: una fila por entrada, con hora, nivel y
servicio; con búsqueda, filtros y un panel con los atributos de cada
entrada. Está pensada para lo que corres en local: `npm run dev`,
`uvicorn --reload`, `cargo run`, `docker compose logs -f`…

++cmd+shift+l++ cambia la pestaña activa entre el terminal y sus logs. Mientras
un comando corre en la pestaña, al pasar el ratón por el terminal aparece
arriba a la derecha el botón **≡ Logs**. También está en la paleta de comandos
(*Logs: Show / Hide Logs of the Terminal Tab*).

## Qué entiende

| Formato | Ejemplo |
|---|---|
| JSON por línea (pino, bunyan, structlog, zap, slog, logrus, Serilog…) | `{"level":"info","time":"…","msg":"request completed","http":{"status":200}}` |
| logfmt | `time=… level=warn msg="slow query" dur=1.5` |
| Texto con nivel | `INFO:     Uvicorn running…`, `[2024-05-01T10:00:00Z ERROR app] …`, `2024-05-01 10:00:00,123 - app - WARNING - …`, `E0501 12:00:00 …` (glog), `error: …` |
| Prefijo de docker compose | `api-1  \| {…}`: el nombre pasa a ser el servicio |

- **Nivel**: claves `level`, `severity`, `levelname`, `@l`… y los números de
  pino/bunyan (30 = info, 50 = error). `"status": 200` no se toma por un nivel.
- **Hora**: la del propio log (ISO 8601, epoch en s/ms/µs/ns); si no lleva, la
  de llegada, en gris más tenue.
- **Servicio**: `service`, `service.name`, `logger`, `name`, `component`…
- **Traza**: `trace_id`, `traceId`, `dd.trace_id`, `otelTraceID`… y `span_id`.
- **Varias líneas**: las líneas sangradas y los *tracebacks* de Python (hasta
  `ValueError: …`) se pliegan en la entrada de arriba (*+12 lines*).

Con la integración del shell activa solo se ven las líneas de los comandos,
no las del prompt. El daemon guarda las últimas 100 000 líneas de cada
pestaña, enteras: no depende del scrollback ni de que la línea quepa en la
pantalla.

## Buscar y filtrar

| Búsqueda | Qué hace |
|---|---|
| `timeout` | el texto aparece en la entrada (sin distinguir mayúsculas) |
| `"connection reset"` | la frase exacta |
| `-healthcheck` | excluye |
| `level:warn` | por nivel (`status:` y `severity:` también, salvo que sean un atributo numérico) |
| `service:api*` | por servicio, con comodín `*` |
| `http.status:>=500` | atributo anidado, con `>`, `>=`, `<`, `<=` |
| `@user.id:42` | la `@` del estilo Datadog es opcional |
| `message:slow*` | solo en el mensaje |

Los términos se combinan con Y. Encima de la tabla:

- **Chips de nivel** con el recuento de lo que coincide con la búsqueda: un
  clic oculta o muestra ese nivel; ⌥-clic deja solo ese.
- **Histograma** por nivel (errores en rojo, avisos en amarillo): al pasar el
  ratón muestra la hora y el recuento; un clic salta a esas entradas.
- **● Live / ❚❚ Paused**: sigue el final. Subir con la rueda lo pausa; *End*
  o el botón *↓ N newer* lo reanudan.
- **Last run**: solo la salida del último comando de la pestaña (útil al
  reiniciar el servidor).
- **Clear**: empieza de cero (el daemon no borra nada).

## Panel de detalle

Un clic en una fila abre a la derecha el mensaje completo, la hora con zona, el
servicio y los **atributos como árbol JSON**: ▸/▾ pliega y despliega, y los
strings que contienen JSON (`"payload": "{…}"`) también se despliegan. Un
**clic en un valor añade `clave:valor` a la búsqueda**; ⌥-clic lo excluye.
Botones: *Copy line*, *Copy JSON*, *Logs of this trace* (filtra por el
`trace_id`) y *‹ Prev* / *Next ›*.

## Teclado

| Tecla | Acción |
|---|---|
| ++slash++ o ++cmd+f++ | ir a la búsqueda (++enter++ o ++escape++ salen de ella) |
| ++up++ / ++down++ o ++k++ / ++j++ | entrada anterior / siguiente (abre el detalle) |
| ++enter++ | abrir el detalle de la entrada visible |
| ++escape++ | cerrar el detalle |
| ++page-up++ / ++page-down++ | página arriba / abajo |
| ++home++ / ++end++ (o ++g++ / ++shift+g++) | principio / final (Live) |
| ++f++ o ++space++ | Live / Paused |
| ++cmd+c++ | copiar la entrada seleccionada |
| ++ctrl+c++ | sigue llegando al programa (para parar el servidor) |

!!! note "Daemon de una versión anterior"
    La vista pide las líneas al daemon por una conexión propia. Si el daemon
    en marcha es anterior a esta función, la vista lo dice y el resto de
    wicterm sigue funcionando; para usarla hay que reiniciarlo con
    `wicterm kill-server` (cierra las sesiones).

## Próximamente: trazas

Cada entrada ya guarda su `trace_id` y su `span_id`. El siguiente paso es un
receptor OTLP local (`localhost:4318`) para ver las trazas de las apps
instrumentadas con OpenTelemetry junto a sus logs.
