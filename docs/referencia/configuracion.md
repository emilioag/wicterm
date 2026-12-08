# Configuración

## Dónde está

wicterm busca la configuración, por este orden, en:

1. `$WICTERM_CONFIG`
2. `$XDG_CONFIG_HOME/wicterm/config.toml`
3. `~/.config/wicterm/config.toml`
4. `~/.wicterm.toml`

`wicterm config` muestra la ruta y `wicterm config --init` escribe el ejemplo
comentado de abajo. ++cmd+comma++ la abre en el editor de wicterm, con
autocompletado. Todas las claves son opcionales: lo que falte toma el valor por
defecto. Los cambios se aplican al guardar (los del shell, en pestañas nuevas).

## Por proyecto

`.wicterm/settings.toml` en un [proyecto](../guia/proyectos.md) admite las
mismas secciones y se aplica encima de esta configuración mientras trabajas en
él.

## Ejemplo completo

Es el archivo que escribe `wicterm config --init`, con todas las secciones y
sus valores por defecto:

```toml
--8<-- "src/config.example.toml"
```
