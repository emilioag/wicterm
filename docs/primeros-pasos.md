# Primeros pasos

## La ventana

```
┌───────────────────────────────────────────────────────────────┐
│ ● ● ●  [main.py] [app.py]      [api ▾] ▶ 🐞 ■   Search   ⚙     │  barra de título
├──────────────┬────────────────────────────────────────────────┤
│ SESIONES     │                                                │
│  main        │   editor                                       │
│   ▸ zsh      │                                                │
│   ▸ claude   ├────────────────────────────────────────────────┤
│──────────────│                                                │
│ ▤ ≡ ↳ ✱ ⟲ ⎇  │   terminal                                     │
│ FILES        │                                                │
│  src/        │                                                │
└──────────────┴────────────────────────────────────────────────┘
```

- **Sidebar**: arriba las sesiones con sus pestañas; abajo un panel que
  cambia con la barra de iconos (archivos, outline, usos, depurador,
  historial, Git, revisión de PR).
- **Editor**: aparece arriba cuando abres un archivo; el terminal queda debajo.
- **Barra de título** (tema `wicterm`): pestañas de archivos, selector de
  ejecución con ▶, 🐞 y ■, búsqueda y ajustes.

## Cinco cosas para empezar

1. **Abre un archivo**: doble clic en el árbol, o ++cmd+p++ y escribe su nombre.
2. **Paleta de comandos**: ++cmd+shift+p++ lista todo lo que wicterm sabe hacer,
   con su atajo.
3. **Cambia el foco** entre editor y terminal con ++cmd+j++.
4. **Configura**: ++cmd+comma++ abre `~/.config/wicterm/config.toml` en el propio
   editor, con autocompletado; al guardar se aplica sola.
5. **Cierra la ventana sin miedo**: tus shells siguen en el daemon. Vuelve con
   `wicterm` o `wicterm attach NOMBRE`.

## Un proyecto de Python, de principio a fin

1. `cd` a la carpeta del proyecto en el terminal.
2. Clic derecho en la carpeta del árbol › **Open as Wicterm Project** (o
   ++cmd+shift+p++ › *Project: Make Current Folder a Wicterm Project*). Ver
   [Proyectos](guia/proyectos.md).
3. En el selector de la barra de título elige la configuración (FastAPI,
   Django, un script…) y el entorno (`.venv`, uv, Docker…). Ver
   [Ejecutar](guia/ejecutar.md).
4. Clic en el margen de una línea para poner un breakpoint y pulsa ++shift+f9++
   para depurar. Ver [Depurador](guia/depurador.md).
