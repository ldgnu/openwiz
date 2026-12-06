#!/bin/sh
# Arranca openwiz en segundo plano para OpenRC (sin systemd):
#   - openwiz watch --quiet   (notificaciones críticas)
#   - openwiz sync --quiet    (sync con teclado AULA/openaula)
#
# Uso:
#   openwiz-bg.sh          arranca (una sola instancia)
#   openwiz-bg.sh --stop   detiene los procesos registrados
set -u

RUNTIME_BASE="${XDG_RUNTIME_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}}"
RUNTIME_DIR="$RUNTIME_BASE/openwiz"
LOCK="$RUNTIME_DIR/bg.lock"
PIDFILE="$RUNTIME_DIR/bg.pids"
STATE_BASE="${XDG_STATE_HOME:-$HOME/.local/state}"
LOG_DIR="$STATE_BASE/openwiz"
LOG="$LOG_DIR/bg.log"

mkdir -p "$RUNTIME_DIR" "$LOG_DIR"

log() {
    printf '%s %s\n' "$(date '+%Y-%m-%dT%H:%M:%S%z')" "$*" >>"$LOG"
}

if [ "${1:-}" = "--stop" ]; then
    if [ -f "$PIDFILE" ]; then
        while IFS= read -r pid; do
            [ -n "$pid" ] || continue
            kill "$pid" 2>/dev/null || true
        done <"$PIDFILE"
        rm -f "$PIDFILE"
        log "detenido"
        sleep 1
    fi
    exit 0
fi

# Lock de instancia única. El fd queda heredado por los hijos para que el
# lock viva mientras ellos vivan.
exec 9>"$LOCK"
if ! flock -n 9; then
    exit 0
fi

if [ -x "$HOME/.local/bin/openwiz" ]; then
    OPENWIZ="$HOME/.local/bin/openwiz"
elif [ -x /usr/local/bin/openwiz ]; then
    OPENWIZ=/usr/local/bin/openwiz
elif OPENWIZ=$(command -v openwiz 2>/dev/null) && [ -n "$OPENWIZ" ]; then
    :
else
    echo "openwiz-bg: no encontré openwiz en ~/.local/bin, /usr/local/bin ni PATH" >&2
    exit 1
fi

log "arrancando con $OPENWIZ"
nohup "$OPENWIZ" watch --quiet >>"$LOG" 2>&1 &
watch_pid=$!
nohup "$OPENWIZ" sync --quiet >>"$LOG" 2>&1 &
sync_pid=$!

printf '%s\n%s\n' "$watch_pid" "$sync_pid" >"$PIDFILE"
log "watch pid=$watch_pid sync pid=$sync_pid"
exit 0
