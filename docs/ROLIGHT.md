# rolight — acciones de luces en el launcher

## Qué es rolight

Launcher GTK con **modos** (media, peli, serie, etc.) y **acciones** que se
disparan desde el panel. No es parte de openwiz; openwiz solo se engancha como
un conjunto de acciones.

El punto de extensión es `local.py`, ubicado **junto a `rolight.py`** (en esta
máquina: `~/.local/share/rolight/local.py`). No va en
`~/.config/rolight/local.py`. rolight lo carga con `importlib` al iniciar, así
que los cambios requieren reiniciar el panel.

## Bloque openwiz

Hay dos piezas:

1. En `setup(r)`, entre los marcadores:

```python
# >>> openwiz >>>
_have.update(a[0] for a in r.ACTIONS)
r.ACTIONS.extend(a for a in _lights_actions(r) if a[0] not in _have)
# <<< openwiz <<<
```

2. La función `_lights_actions(r)` (con `OPENWIZ_BIN`) más abajo en el archivo.

El bloque agrega **21 acciones** a la sección **"Luces"**. Usa la ruta absoluta
`/home/ldgnu/.local/bin/openwiz` porque rolight no siempre tiene `~/.local/bin`
en `PATH`. Los comandos `key` ya son silenciosos; el resto lleva `--quiet`.

### Las 21 acciones

| Acción | Comando |
|---|---|
| Luces: encender | `openwiz --quiet on` |
| Luces: apagar | `openwiz --quiet off` |
| Luces: alternar | `openwiz key toggle` |
| Luces: brillo +10 | `openwiz --quiet dim +10` |
| Luces: brillo -10 | `openwiz --quiet dim -- -10` |
| Luces: rojo | `openwiz key preset:1` |
| Luces: naranja | `openwiz key preset:2` |
| Luces: amarillo | `openwiz key preset:3` |
| Luces: verde | `openwiz key preset:4` |
| Luces: cian | `openwiz key preset:5` |
| Luces: azul | `openwiz key preset:6` |
| Luces: violeta | `openwiz key preset:7` |
| Luces: magenta | `openwiz key preset:8` |
| Luces: rosa | `openwiz key preset:9` |
| Luces: cálida 2700K | `openwiz --quiet temp 2700` |
| Luces: neutra 4000K | `openwiz --quiet temp 4000` |
| Luces: fría 6500K | `openwiz --quiet temp 6500` |
| Luces: escena siguiente | `openwiz --quiet scene next` |
| Luces: escena anterior | `openwiz --quiet scene prev` |
| Luces: alerta crítica (prueba) | `openwiz --quiet alert --level critical --duration-ms 1500` |
| Luces: abrir TUI | `foot -a openwiz -e openwiz` |

El sync con el teclado ya no está expuesto en rolight: quedó como comando manual
opt-in (`openwiz sync`) y no se inicia solo.

## `dim -10` y el `--`

El bloque actual escribe:

```sh
openwiz --quiet dim -- -10
```

El `--` le dice a clap que lo que sigue es un valor, no una flag. Antes hacía
falta porque clap interpretaba `-10` como opción y salía con código 2.

Verificación: `src/cli.rs` tiene el test `clap_accepts_negative_dim_and_temp_values`,
que parsea `["openwiz", "dim", "-10", "--light", "x"]` sin error. Es decir, tras
el fix de clap **`dim -10` ya se acepta sin `--`**. El `--` sigue siendo válido
y no rompe nada; se deja por compatibilidad y para no depender de la versión
instalada.

## Validación

```sh
cd ~/.local/share/rolight
python3 -m py_compile local.py
python3 -c "import local"
python3 test_contrato.py
```

`test_contrato.py` puede fallar porque falta `kitty.desktop` en el sistema. Es
un fallo **preexistente** del entorno y no lo causa openwiz; no invalida el
bloque de luces.

## Backup y remoción

Backup previo a la edición: `local.py.bak-openwiz-20261206-043250`.

Para quitar el bloque:

1. Borrá lo que está entre `# >>> openwiz >>>` y `# <<< openwiz <<<` en
   `setup(r)`.
2. Borrá la función `_lights_actions` y la constante `OPENWIZ_BIN`.
3. Validá de nuevo y reiniciá el panel.

Reinicio del panel:

```sh
pkill -f roligh.py; roligh --daemon
```

Ojo: reiniciar **cierra el panel** y lo vuelve a levantar como daemon; si lo
tenías abierto, se te va a cerrar la ventana. Si el patrón no matchea en tu
máquina, comprobá el nombre real del proceso antes de matarlo.

## Pendiente

La **v2** (modo dedicado de luces con estado en vivo dentro de rolight) queda
pendiente. La v1 son acciones one-shot: no muestran si la luz está prendida ni
el brillo actual, porque el teclado es write-only y el estado vive en
`state.json`, no en el panel.
