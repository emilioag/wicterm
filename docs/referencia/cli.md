# Línea de comandos

```
wicterm                     ventana en la sesión más reciente (o crea "main")
wicterm new [NOMBRE]        ventana en una sesión nueva
wicterm new -d [NOMBRE]     sesión nueva en segundo plano
wicterm attach NOMBRE       ventana adjunta a NOMBRE
wicterm ls                  lista las sesiones
wicterm kill NOMBRE         mata una sesión
wicterm rename VIEJO NUEVO  renombra una sesión
wicterm send NOMBRE TEXTO   escribe en la tab activa (\n = Enter)
wicterm capture NOMBRE      imprime la pantalla visible de la tab activa
wicterm history [N]         últimos N comandos ejecutados (todas las sesiones)
wicterm kill-server         para el daemon (mata todas las sesiones)
wicterm config [--init]     muestra la ruta de la config / crea un ejemplo
wicterm agents [install|uninstall|status]
                            conecta Claude Code, Codex, Gemini CLI y opencode
wicterm update [--check]    instala la última versión de GitHub (--check: solo mira)
wicterm icon [list | NOMBRE TAMAÑO salida.png]
                            lista los iconos o exporta uno como PNG
```

## Ejemplos

```sh
# Una sesión en segundo plano que ejecuta el servidor de desarrollo
wicterm new -d api
wicterm send api 'cd ~/devel/api && uvicorn app.main:app --reload\n'
wicterm capture api            # ¿qué está pasando?

# Exportar el icono para otra cosa
wicterm icon teide-noche 512 teide.png
```
