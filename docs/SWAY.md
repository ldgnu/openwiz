# Sway — capa Super+Alt para openwiz

Contexto de esta máquina: **Sway 1.12**, `$mod = Mod4` (Super), `$alt = Mod1`
(Alt), layout **latam deadtilde**. El bloque agrega una capa de atajos para las
luces WiZ sin pisar los binds existentes.

## Por qué Super+Alt y no Alt solo

Alt ya está ocupado:

- `Alt+1..0` → workspaces **11..20**.
- `Alt+Shift+1..0` → mueve contenedores a esos workspaces.

Por eso la capa de luces usa `Super+Alt` (`$mod+$alt`). Usar `Alt+1` para un
preset rompería el acceso a los workspaces altos.

## Bloque instalado

Generado por `scripts/install-sway.sh` con la ruta absoluta del binario de esta
máquina. Copia literal:

```sway
# >>> openwiz >>>
# openwiz — luces WiZ. Capa Super+Alt. No usar Alt solo: Alt+1..0 = workspaces 11-20.
bindsym $mod+$alt+1 exec --no-startup-id /home/ldgnu/.local/bin/openwiz key preset:1
bindsym $mod+$alt+2 exec --no-startup-id /home/ldgnu/.local/bin/openwiz key preset:2
bindsym $mod+$alt+3 exec --no-startup-id /home/ldgnu/.local/bin/openwiz key preset:3
bindsym $mod+$alt+4 exec --no-startup-id /home/ldgnu/.local/bin/openwiz key preset:4
bindsym $mod+$alt+5 exec --no-startup-id /home/ldgnu/.local/bin/openwiz key preset:5
bindsym $mod+$alt+6 exec --no-startup-id /home/ldgnu/.local/bin/openwiz key preset:6
bindsym $mod+$alt+7 exec --no-startup-id /home/ldgnu/.local/bin/openwiz key preset:7
bindsym $mod+$alt+8 exec --no-startup-id /home/ldgnu/.local/bin/openwiz key preset:8
bindsym $mod+$alt+9 exec --no-startup-id /home/ldgnu/.local/bin/openwiz key preset:9
bindsym $mod+$alt+0 exec --no-startup-id /home/ldgnu/.local/bin/openwiz --quiet temp 4000
bindsym $mod+$alt+t exec --no-startup-id /home/ldgnu/.local/bin/openwiz key toggle
bindsym $mod+$alt+o exec --no-startup-id /home/ldgnu/.local/bin/openwiz --quiet off
bindsym $mod+$alt+f exec --no-startup-id /home/ldgnu/.local/bin/openwiz key flash
bindsym $mod+$alt+Return exec --no-startup-id foot -a openwiz -e /home/ldgnu/.local/bin/openwiz
bindsym --whole-window $mod+$alt+button4 exec --no-startup-id /home/ldgnu/.local/bin/openwiz --quiet dim +2
bindsym --whole-window $mod+$alt+button5 exec --no-startup-id /home/ldgnu/.local/bin/openwiz --quiet dim -2
# exec_always --no-startup-id /home/ldgnu/.local/bin/openwiz-bg.sh   # activar cuando se habiliten las alertas (el dueño pidió no encender la luz hasta mañana)
# <<< openwiz <<<
```

## Acciones

| Atajo | Acción |
|---|---|
| `Super+Alt+1..9` | preset de color 1..9 |
| `Super+Alt+0` | temperatura 4000 K |
| `Super+Alt+t` | toggle on/off |
| `Super+Alt+f` | flash de alerta |
| `Super+Alt+Return` | abre la TUI en `foot -a openwiz` |
| `Super+Alt+rueda arriba` | `dim +2` |
| `Super+Alt+rueda abajo` | `dim -2` |

## Rueda del mouse

- `--whole-window` es **obligatorio**. Sin ese flag, Sway solo entrega
  `button4/button5` cuando el puntero está sobre el fondo o una zona sin
  ventana; con una ventana enfocada el bind no dispara.
- Se usa `dim +2` / `dim -2` en vez de `key dim+` / `key dim-` por el
  **coalescing de 200 ms** de la tecla: la rueda produce muchos eventos
  seguidos y `key` los agruparía perdiendo muescas. `dim` es relativo y cada
  invocación suma su paso.
- Cada muesca mueve **2 %**.
- `dim +` con la luz apagada la **enciende a 70 %** (`DEFAULT_DIMMING`); no
  sube desde 0.

## Instalación

```sh
scripts/install-sway.sh            # aplica o actualiza el bloque
scripts/install-sway.sh --dry-run  # muestra el bloque, no toca nada
scripts/install-sway.sh --remove   # saca el bloque
```

Qué hace el script:

1. Resuelve el binario (`OPENWIZ_BIN` o `command -v openwiz`); en Sway no hay
   garantía de que `~/.local/bin` esté en `PATH`.
2. Quita un bloque previo completo entre los marcadores (idempotente).
3. Escribe en un temporal, corre `sway --validate -c` sobre ese temporal y solo
   entonces reemplaza el config real.
4. Deja un backup fechado: `~/.config/sway/config.bak-openwiz-YYYYmmdd-HHMMSS`.
5. Si hay `SWAYSOCK`, corre `swaymsg reload`.

Backup real de la instalación del **2026-12-06**:
`~/.config/sway/config.bak-openwiz-20261206-042425`.

Variables útiles: `SWAY_CONFIG` (otro config), `OPENWIZ_BIN`,
`OPENWIZ_BG_BIN`.

## Estado actual

- Bloque instalado y validado en esta máquina (`sway --validate` pasó).
- El watcher quedó **comentado** a pedido del dueño; no se enciende la luz
  sola al iniciar sesión. El sync con el teclado ya no se inicia solo: es manual.
- Para activarlo: descomentá la línea `exec_always ... openwiz-bg.sh` del bloque
  o corré a mano:

```sh
~/.local/bin/openwiz-bg.sh
```

- `openwiz-bg.sh --stop` mata el grupo de procesos completo (watch y sus
  hijos, incluido `dbus-monitor`; también un `sync` viejo si estaba en el
  pidfile) y `--restart` reinicia. El lock `bg.lock` no
  se hereda en los hijos (`9>&-`); si quedó un lock huérfano, el script detecta
  al que lo retiene y lo mata antes de reintentar.

## Troubleshooting

| Síntoma | Causa probable | Fix |
|---|---|---|
| El bind no hace nada | `openwiz` no está en el `PATH` de Sway | usá ruta absoluta (el bloque ya la trae) |
| La rueda no dispara sobre una ventana | falta `--whole-window` | agregalo al `bindsym` |
| El atajo quedó sin efecto | otro bind lo pisa | buscá el mismo `$mod+$alt+N` en el config y quitá el duplicado |
| Querés volver atrás | — | `scripts/install-sway.sh --remove` o restaurá el `config.bak-openwiz-*` |
| Quedó un `dbus-monitor` o el lock tomado | watcher viejo u orfandad | `openwiz-bg.sh --stop` y volvé a arrancar (o `--restart`) |

Después de editar a mano, validá y recargá:

```sh
sway --validate -c ~/.config/sway/config
swaymsg reload
```
