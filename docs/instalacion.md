# Instalación

## Requisitos

- macOS 12 o posterior.
- Rust estable (edición 2024), para compilar.
- Opcional: los servidores de lenguaje que quieras usar en el editor en el
  `PATH` (rust-analyzer, clangd, pyright/basedpyright, typescript-language-server,
  gopls, sourcekit-lsp…). Ver [Editor](guia/editor.md#autocompletado-y-lsp).
- Opcional: una [Nerd Font](https://www.nerdfonts.com/) para los iconos. Sin
  ella todo se dibuja con símbolos Unicode.

## Desde el código

```sh
git clone https://github.com/emilioag/wicterm
cd wicterm
cargo build --release
./target/release/wicterm            # abre una ventana
scripts/bundle.sh --install         # crea /Applications/Wicterm.app
```

`scripts/bundle.sh` construye `target/release/Wicterm.app` con el icono de la
app; `--install` además lo copia a `/Applications`. Para usar otro icono en el
Finder: `ICON=teide-alba scripts/bundle.sh --install`.

## El comando `wicterm`

Al abrirse, la app enlaza su binario
(`/Applications/Wicterm.app/Contents/MacOS/wicterm`) en una carpeta del `PATH`
de tu shell en la que puedas escribir sin contraseña (`/opt/homebrew/bin`,
`/usr/local/bin`, `~/.local/bin`…), así que `wicterm` funciona en cualquier
terminal. El enlace se rehace si mueves o actualizas la app. Si ya tienes otro
`wicterm` en el `PATH` (por ejemplo de `cargo install`), no se toca.

Si ninguna carpeta del `PATH` es escribible, ⇧⌘P › *Shell Command: Install
'wicterm' Command in PATH* lo instala en `/usr/local/bin` pidiendo la
contraseña de administrador.

## Actualizaciones

wicterm busca versiones nuevas en las releases de GitHub al arrancar y cada 6
horas. Cuando hay una, aparece un botón «↑ 0.2.0» en la barra del sidebar; un
clic (o ++cmd+shift+p++ › *Update to Latest Version*) la descarga, verifica su
SHA-256, sustituye `Wicterm.app` y ofrece reiniciar. **Las sesiones siguen
vivas**: viven en el daemon, no en la ventana.

Desde el terminal:

```sh
wicterm update           # instala la última versión
wicterm update --check   # solo mira si hay una nueva
```

En `[updates]` decides de qué te avisa:

```toml
[updates]
check = true      # false: no buscar
notify = "patch"  # "patch" (todas), "minor" (minor y major) o "major"
```

## Conectar los agentes de código

```sh
wicterm agents install    # registra wicterm como servidor MCP
wicterm agents status
```

Ver [Agentes de código](guia/agentes.md).
