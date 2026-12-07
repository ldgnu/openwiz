# openwiz

Control de luces WiZ por UDP desde la terminal, en Rust. Trae una TUI para uso
interactivo y un CLI para scripting y atajos de teclado.

## Estado

Versión 0.1.2 (MIT). El core está aprobado por review, la TUI y las alertas
están completas, y el bloque de Sway está instalado y validado en la máquina de
desarrollo. La suite suma 179 tests. Hay un release `v0.1.0` con binarios
x86_64/aarch64 y `.deb`; AUR y el overlay de Gentoo todavía no están publicados.

Todavía no existen `status`, `serve` (HTTP), `wal`, el subcomando `config`, ni
`lights hide/unhide` desde el CLI. El release incluye binarios y `.deb`; la
publicación en AUR y en el overlay de Gentoo queda pendiente.

## Instalación provisoria

Desde el release, un one-liner:

```sh
curl -fsSL https://raw.githubusercontent.com/ldgnu/openwiz/main/install.sh | sh
```

Descarga el release, verifica `SHA256SUMS` y, si no hay release, compila desde
el checkout.

Desde el checkout, con Rust 1.88 o superior:

```sh
cargo build --release --locked
install -m755 target/release/openwiz ~/.local/bin/openwiz
```

O con el Makefile, que además instala `openwiz-bg.sh` en `~/.local/bin`:

```sh
make install-user
```

También está `install.sh`, que intenta bajar un release y, si no existe, compila
desde el checkout:

```sh
sh install.sh --from-source --prefix "$HOME/.local"
sh install.sh --with-sway          # agrega el bloque de Sway
```

Verificá que `~/.local/bin` esté en `PATH`.

## Uso rápido

Sin argumentos abre la TUI:

```sh
openwiz
openwiz tui
```

Ejemplos de CLI:

```sh
openwiz list
openwiz on --light escritorio
openwiz dim -20
openwiz color ff8800
openwiz scene next
```

Comandos disponibles:

| Comando | Qué hace |
| --- | --- |
| `list [--all]` | Lista las luces registradas (`--all` incluye las ocultas). |
| `discover [--subnet CIDR] [--add]` | Busca luces en la red; `--add` las guarda. |
| `on`, `off`, `toggle` | Prende, apaga o alterna. Aceptan `--light REF`. |
| `dim <N\|+N\|-N>` | Fija brillo absoluto o lo ajusta hacia arriba/abajo. |
| `color <hex\|r,g,b>` | Color en modo sólido. |
| `temp <K\|+N\|-N>` | Temperatura de blanco, absoluta o relativa. |
| `scene <1-36\|40\|1000\|next\|prev\|nombre>` | Escena por número, nombre o siguiente/anterior. |
| `alert --level critical\|warning\|info` | Alerta visual (ver abajo). |
| `watch` | Observa notificaciones D-Bus y dispara alertas. |
| `lights add\|remove\|rename` | Administra el inventario. |
| `target [REF\|all\|group:<g>]` | Fija el objetivo por defecto. |
| `key <acción>` | Ejecuta una acción como si fuera un atajo. |

Globales: `--quiet` para bajar el ruido y `--json` en `list` y `discover`.

`key` acepta `on`, `off`, `toggle`, `dim+`, `dim-`, `temp+`, `temp-`, `flash`
y `preset:1..9`. Está pensado para enganchar teclas del entorno. El antiguo
`sync-toggle` sigue existiendo solo como forma manual de cambiar el flag
`[settings.sync] enabled`; no se usa en ningún atajo ni en la TUI.

## Atajos de TUI

| Tecla | Acción |
| --- | --- |
| `q`, `Ctrl+C` | Salir |
| `?` | Ayuda |
| `Tab` / `Shift+Tab` | Cambiar panel |
| `j`/`k`, `↑`/`↓` | Mover selección |
| `Home` / `End` | Primera / última luz |
| `Espacio` | Prender / apagar |
| `←` / `→` | Brillo -5 / +5 |
| `c` / `t` | Color / temperatura |
| `s` | Escenas |
| `1`-`9` | Presets |
| `g` / `a` | Alcance / todas |
| `d` | Descubrir |
| `r` | Renombrar |
| `/` | Filtro |
| `h` | Ocultar de la lista |
| `f` | Flash |
| `l` | Log |

## Alertas

`alert` guarda el estado de las luces, aplica color y patrón, y después restaura
lo anterior:

```sh
openwiz alert --level critical --duration-ms 5000
openwiz alert --level warning --light escritorio --color ff0000 --pattern pulse
openwiz alert --level info --no-keyboard
```

Niveles: `critical`, `warning` e `info`. Se puede fijar `--color`, `--pattern`,
`--duration-ms`, `--no-keyboard` y `--force-lights`. Por defecto también titila
el teclado con `openaula flash`; con `--no-keyboard` se omite.

El horario decide los canales: de día (04:00–21:00) la alerta va **solo al
teclado**, y de noche (21:00–04:00) al foco **y** al teclado. Si el foco estaba
apagado, se enciende para alertar y vuelve a apagado. `--force-lights` fuerza el
pulso de luz fuera de la ventana nocturna (útil para probar de día). Se puede
cambiar la ventana en `config.toml` (ver abajo).

`watch` escucha D-Bus, filtra urgencia 2, aplica debounce de 150 ms y dispara la
alerta correspondiente respetando el mismo horario. Acepta `--once`,
`--no-keyboard`, `--light` y `--quiet`.

`key flash` (por ejemplo `Super+Alt+f`) también respeta el horario: de día solo
titila el teclado; de noche titila teclado y foco.

## Sync con teclado (manual, opt-in)

El sync está **apagado por defecto y no se inicia solo**: no lo lanza
`openwiz-bg.sh`, no está en la TUI ni en rolight. Es una herramienta manual para
quien quiera reflejar el estado de openaula en las luces.

`openwiz sync` lee `~/.config/openaula/state.json` cada 200 ms y refleja el estado
en las luces: brillo 0 apaga, 1..5 mapea a 20..100, y el RGB se aplica en modo
sólido. Tiene anti-eco de 500 ms para no pelearse con los cambios propios.

```sh
openwiz sync                 # sigue el estado (solo cuando lo ejecutás a mano)
openwiz sync --once          # una pasada y sale
openwiz sync --reverse       # openaula sigue a las luces
openwiz sync --force --light escritorio
```

Para habilitarlo hay que activar el flag manualmente con
`openwiz key sync-toggle` (alterna `[settings.sync] enabled`) o editando
`~/.config/openwiz/config.toml`. La ruta del estado se puede cambiar con
`OPENWIZ_OPENAULA_STATE`.

## Configuración y backups

- `~/.config/openwiz/config.toml`: opciones generales.
- `~/.config/openwiz/lights.json`: inventario de luces, con `schema_version: 1`.
- Los cambios dejan copias `.bak` y `.bak.<unix>` antes de reescribir.

`config.toml` acepta el horario de alertas en `[settings.alert]`; los campos
faltantes usan estos valores:

```toml
[settings.alert]
color = "#ff0000"
temp = 3000
dimming = 100
night_start = 21   # 0..23, inclusive
night_end = 4      # 0..23, exclusivo; puede cruzar la medianoche
day_keyboard = true
day_lights = false
night_keyboard = true
night_lights = true
```

Si `night_start` o `night_end` quedan fuera de 0..23, se usan los valores por
defecto y se avisa por `stderr`.

## Exit codes

| Código | Significado |
| --- | --- |
| 0 | OK |
| 1 | Error de configuración o E/S |
| 2 | Uso inválido o selector inválido |
| 3 | Lock ocupado |
| 4 | Luz inalcanzable |
| 5 | Éxito parcial |
| 6 | Falta una dependencia |

## Troubleshooting

- **Cambió la IP de una luz**: `openwiz discover --subnet 192.168.1.0/24 --add`,
  o corregí la entrada en `lights.json` y reiniciá el watcher.
- **Una luz no responde**: el comando sale con 4. Revisá que esté en la misma
  red, que `list` la muestre y que no esté bloqueada por el router.
- **Las alertas no titilan el teclado**: revisá que `openaula` esté en PATH y el teclado conectado. Si falta, la alerta de luces sigue funcionando; no es un error fatal. El que sale con 6 si no encuentra `dbus-monitor` es `openwiz watch`.
- **El sync no hace nada**: solo corre si lo lanzás a mano. Revisá que exista
  `~/.config/openaula/state.json` (o `OPENWIZ_OPENAULA_STATE`) y probá
  `openwiz sync --once`; no hay watcher de sync en segundo plano.
- **Lock ocupado (3)**: hay otra instancia usando el mismo recurso; esperá a que
  termine o cerrá el proceso anterior.

## Desarrollo

```sh
make build      # cargo build --release --locked
make test       # cargo test
make lint       # fmt --check + clippy -D warnings
make watch      # scripts/dev-rebuild.sh
make install-user
make sway       # scripts/install-sway.sh
scripts/install-sway.sh --with-bg   # activa el watcher en Sway
```

## Licencia

MIT.
