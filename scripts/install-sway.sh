#!/bin/sh
# Instala/actualiza el bloque de openwiz en ~/.config/sway/config.
# Uso: install-sway.sh [--dry-run] [--remove] [--with-bg]
# WITH_BG=1 equivale a --with-bg y deja el exec_always del watcher activo.
# No usa systemd. No requiere root.
set -u

CONFIG="${SWAY_CONFIG:-$HOME/.config/sway/config}"
MODE=apply
WITH_BG="${WITH_BG:-0}"
for arg in "$@"; do
    case "$arg" in
        --dry-run) MODE=dry-run ;;
        --remove) MODE=remove ;;
        --with-bg) WITH_BG=1 ;;
        -h|--help)
            echo "uso: $0 [--dry-run] [--remove] [--with-bg]"
            exit 0
            ;;
        *)
            echo "opción desconocida: $arg" >&2
            exit 2
            ;;
    esac
done
case "$WITH_BG" in
    1|true|TRUE|yes|YES|on|ON) WITH_BG=1 ;;
    *) WITH_BG=0 ;;
esac

# Resolver el binario: Sway no garantiza ~/.local/bin en PATH.
OPENWIZ_BIN="${OPENWIZ_BIN:-$HOME/.local/bin/openwiz}"
if [ ! -x "$OPENWIZ_BIN" ]; then
    if found=$(command -v openwiz 2>/dev/null) && [ -n "$found" ]; then
        OPENWIZ_BIN="$found"
    elif [ "$MODE" = dry-run ]; then
        echo "install-sway: openwiz no encontrado; muestro la ruta prevista $OPENWIZ_BIN" >&2
    else
        echo "install-sway: no encontré openwiz en $OPENWIZ_BIN ni en PATH" >&2
        exit 1
    fi
fi
OPENWIZ_BG_BIN="${OPENWIZ_BG_BIN:-$(dirname "$OPENWIZ_BIN")/openwiz-bg.sh}"

print_block() {
    cat <<OPENWIZ_BLOCK
# >>> openwiz >>>
# openwiz — luces WiZ. Capa Super+Alt. No usar Alt solo: Alt+1..0 = workspaces 11-20.
# Super+Alt+o = apagar; Super+Alt+t = toggle.
bindsym \$mod+\$alt+1 exec --no-startup-id $OPENWIZ_BIN key preset:1
bindsym \$mod+\$alt+2 exec --no-startup-id $OPENWIZ_BIN key preset:2
bindsym \$mod+\$alt+3 exec --no-startup-id $OPENWIZ_BIN key preset:3
bindsym \$mod+\$alt+4 exec --no-startup-id $OPENWIZ_BIN key preset:4
bindsym \$mod+\$alt+5 exec --no-startup-id $OPENWIZ_BIN key preset:5
bindsym \$mod+\$alt+6 exec --no-startup-id $OPENWIZ_BIN key preset:6
bindsym \$mod+\$alt+7 exec --no-startup-id $OPENWIZ_BIN key preset:7
bindsym \$mod+\$alt+8 exec --no-startup-id $OPENWIZ_BIN key preset:8
bindsym \$mod+\$alt+9 exec --no-startup-id $OPENWIZ_BIN key preset:9
bindsym \$mod+\$alt+0 exec --no-startup-id $OPENWIZ_BIN --quiet temp 4000
bindsym \$mod+\$alt+t exec --no-startup-id $OPENWIZ_BIN key toggle
bindsym \$mod+\$alt+o exec --no-startup-id $OPENWIZ_BIN --quiet off
bindsym \$mod+\$alt+f exec --no-startup-id $OPENWIZ_BIN key flash
bindsym \$mod+\$alt+Return exec --no-startup-id foot -a openwiz -e $OPENWIZ_BIN
bindsym --whole-window \$mod+\$alt+button4 exec --no-startup-id $OPENWIZ_BIN --quiet dim +2
bindsym --whole-window \$mod+\$alt+button5 exec --no-startup-id $OPENWIZ_BIN --quiet dim -2
OPENWIZ_BLOCK
    if [ "$WITH_BG" = 1 ]; then
        printf 'exec_always --no-startup-id %s\n' "$OPENWIZ_BG_BIN"
    else
        printf '# exec_always --no-startup-id %s   # activar cuando se habiliten alertas/sync (el dueño pidió no encender la luz hasta mañana)\n' "$OPENWIZ_BG_BIN"
    fi
    cat <<'OPENWIZ_BLOCK'
# <<< openwiz <<<
OPENWIZ_BLOCK
}

if [ "$MODE" = dry-run ]; then
    print_block
    exit 0
fi

if [ ! -f "$CONFIG" ]; then
    echo "install-sway: no existe $CONFIG" >&2
    exit 1
fi

tmp=$(mktemp "${CONFIG}.openwiz.XXXXXX") || exit 1
trap 'rm -f "$tmp"' EXIT INT TERM

# Quita un bloque previo completo.
awk '
    /^# >>> openwiz >>>$/ { skip=1; next }
    /^# <<< openwiz <<<$/ { skip=0; next }
    !skip { print }
' "$CONFIG" >"$tmp"

if [ "$MODE" = apply ]; then
    if [ -s "$tmp" ]; then
        printf '\n' >>"$tmp"
    fi
    print_block >>"$tmp"
fi

backup="$CONFIG.bak-openwiz-$(date '+%Y%m%d-%H%M%S')"
cp -p "$CONFIG" "$backup" || {
    echo "install-sway: no pude crear backup $backup" >&2
    exit 1
}

if ! command -v sway >/dev/null 2>&1; then
    echo "install-sway: sway no está disponible; no puedo validar" >&2
    exit 1
fi
if ! sway --validate -c "$tmp" >/dev/null 2>&1; then
    echo "install-sway: la config nueva no pasó sway --validate; no se aplicó" >&2
    echo "backup intacto: $backup" >&2
    exit 1
fi

chmod --reference="$CONFIG" "$tmp" 2>/dev/null || true
mv "$tmp" "$CONFIG" || exit 1
trap - EXIT INT TERM

if [ "$MODE" = remove ]; then
    echo "bloque de openwiz eliminado de $CONFIG (backup: $backup)"
else
    echo "bloque de openwiz instalado en $CONFIG (backup: $backup)"
fi

if [ -n "${SWAYSOCK:-}" ] && command -v swaymsg >/dev/null 2>&1; then
    if swaymsg reload >/dev/null 2>&1; then
        echo "sway recargado"
    else
        echo "install-sway: no pude recargar sway; revisá el backup $backup" >&2
    fi
fi
