#!/bin/sh
# Arranca openwiz en segundo plano para OpenRC/Sway (sin systemd):
#   - openwiz watch --quiet   (notificaciones críticas)
#
# El sync con el teclado (openaula) ya no se lanza automáticamente: quedó como
# comando manual opt-in (`openwiz sync`). El pidfile guarda solo el watcher.
#
# Uso:
#   openwiz-bg.sh            arranca (una sola instancia)
#   openwiz-bg.sh --stop     detiene los PIDs guardados y sus hijos
#   openwiz-bg.sh --restart  stop + start
#
# Los procesos se lanzan con `nohup` y se guardan sus PIDs directos (`$!`).
# Nunca se usan kills por grupo negativo: `--stop` mata PID por PID y hace un
# barrido de hijos (`pkill -P`) como red de seguridad para `dbus-monitor`.
# El lock `bg.lock` no se hereda (`9>&-`): si un `dbus-monitor` huérfano lo
# retiene, se detecta y se mata antes de reintentar.
#
# Variables para pruebas/entornos: OPENWIZ_BIN (binario), OPENWIZ_BG_RUNTIME
# (directorio de lock/pids), OPENWIZ_BG_LOG_DIR (directorio del log),
# OPENWIZ_BG_PATTERN (regex para detectar watcher o un sync viejo; por defecto
# `openwiz watch|openwiz sync`).
set -u

RUNTIME_DIR="${OPENWIZ_BG_RUNTIME:-${XDG_RUNTIME_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}}/openwiz}"
LOG_DIR="${OPENWIZ_BG_LOG_DIR:-${XDG_STATE_HOME:-$HOME/.local/state}/openwiz}"
PATTERN="${OPENWIZ_BG_PATTERN:-openwiz watch|openwiz sync}"
LOCK="$RUNTIME_DIR/bg.lock"
PIDFILE="$RUNTIME_DIR/bg.pids"
LOG="$LOG_DIR/bg.log"

mkdir -p "$RUNTIME_DIR" "$LOG_DIR"

log() {
    printf '%s %s\n' "$(date '+%Y-%m-%dT%H:%M:%S%z')" "$*" >>"$LOG"
}

read_pidfile() {
    [ -f "$PIDFILE" ] || return 0
    cat "$PIDFILE" 2>/dev/null || true
}

# Limpia un pidfile cuyos PIDs están todos muertos.
cleanup_stale_pidfile() {
    [ -f "$PIDFILE" ] || return 0
    alive=0
    for pid in $(read_pidfile); do
        kill -0 "$pid" 2>/dev/null && alive=1
    done
    if [ "$alive" -eq 0 ]; then
        rm -f "$PIDFILE"
    fi
}

lock_holder() {
    holder=""
    if command -v lslocks >/dev/null 2>&1; then
        holder=$(lslocks -n -o PID,PATH 2>/dev/null |
            awk -v p="$LOCK" '$2 == p { print $1; exit }')
    fi
    if [ -z "$holder" ] && command -v fuser >/dev/null 2>&1; then
        holder=$(fuser "$LOCK" 2>/dev/null | tr -s ' ' '\n' |
            grep -E '^[0-9]+$' | head -n 1)
    fi
    printf '%s' "$holder"
}

live_workers() {
    command -v pgrep >/dev/null 2>&1 &&
        pgrep -f "$PATTERN" >/dev/null 2>&1
}

is_own_script() {
    ps -p "$1" -o args= 2>/dev/null | grep -q 'openwiz-bg\.sh'
}

# Mata un proceso y sus descendientes con PIDs positivos (nunca grupos).
kill_tree() {
    sig=$1
    pid=$2
    for child in $(pgrep -P "$pid" 2>/dev/null || true); do
        kill_tree "$sig" "$child"
    done
    kill "-$sig" "$pid" 2>/dev/null || true
}

# Si flock falla, puede ser un watcher vivo o un lock huérfano (p.ej. un
# dbus-monitor viejo que heredó el fd). Resolvemos y reintentamos una vez.
recover_lock() {
    if live_workers; then
        log "ya hay watcher (o sync viejo) vivo; no arranco"
        exit 0
    fi
    holder=$(lock_holder)
    if [ -n "$holder" ] && [ "$holder" != "$$" ]; then
        if is_own_script "$holder"; then
            log "otra instancia de openwiz-bg.sh arrancando (pid $holder); salgo"
            exit 0
        fi
        log "lock huérfano retenido por pid $holder; lo mato"
        kill_tree TERM "$holder"
        i=0
        while [ "$i" -lt 20 ]; do
            if flock -n 9; then
                return 0
            fi
            sleep 0.1
            i=$((i + 1))
        done
        kill_tree KILL "$holder"
        if flock -n 9; then
            return 0
        fi
        log "no pude recuperar el lock; salgo"
        exit 0
    fi
    if ! flock -n 9; then
        log "no pude recuperar el lock; salgo"
        exit 0
    fi
}

# Lanza con `nohup`, fd 9 cerrado, y devuelve el PID directo.
launch() {
    if command -v nohup >/dev/null 2>&1; then
        nohup "$@" >>"$LOG" 2>&1 9>&- </dev/null &
    else
        "$@" >>"$LOG" 2>&1 9>&- </dev/null &
    fi
    printf '%s' "$!"
}

stop_all() {
    pids=$(read_pidfile)

    # Red de seguridad: hijos (dbus-monitor) antes de matar a los padres.
    children=""
    for pid in $pids; do
        [ -n "$pid" ] || continue
        [ "$pid" = "$$" ] && continue
        is_own_script "$pid" && continue
        if kill -0 "$pid" 2>/dev/null; then
            kids=$(pgrep -P "$pid" 2>/dev/null || true)
            children="$children $kids"
            if command -v pkill >/dev/null 2>&1; then
                pkill -TERM -P "$pid" 2>/dev/null || true
            fi
        fi
    done

    # TERM a cada PID guardado (nunca al grupo).
    for pid in $pids; do
        [ -n "$pid" ] || continue
        [ "$pid" = "$$" ] && continue
        is_own_script "$pid" && continue
        if kill -0 "$pid" 2>/dev/null; then
            kill -TERM "$pid" 2>/dev/null || true
        fi
    done

    # Esperar hasta ~2 s (loop de 100 ms).
    i=0
    while [ "$i" -lt 20 ]; do
        alive=0
        for pid in $pids; do
            [ -n "$pid" ] || continue
            kill -0 "$pid" 2>/dev/null && alive=1
        done
        [ "$alive" -eq 0 ] && break
        sleep 0.1
        i=$((i + 1))
    done

    # KILL a los que sigan vivos y a los hijos recolectados.
    for pid in $pids $children; do
        [ -n "$pid" ] || continue
        [ "$pid" = "$$" ] && continue
        is_own_script "$pid" && continue
        if kill -0 "$pid" 2>/dev/null; then
            kill -KILL "$pid" 2>/dev/null || true
        fi
    done

    rm -f "$PIDFILE"
    log "detenido"
}

start() {
    if [ -n "${OPENWIZ_BIN:-}" ] && [ -x "${OPENWIZ_BIN}" ]; then
        OPENWIZ="$OPENWIZ_BIN"
    elif [ -x "$HOME/.local/bin/openwiz" ]; then
        OPENWIZ="$HOME/.local/bin/openwiz"
    elif [ -x /usr/local/bin/openwiz ]; then
        OPENWIZ=/usr/local/bin/openwiz
    elif OPENWIZ=$(command -v openwiz 2>/dev/null) && [ -n "$OPENWIZ" ]; then
        :
    else
        echo "openwiz-bg: no encontré openwiz en ~/.local/bin, /usr/local/bin ni PATH" >&2
        exit 1
    fi

    cleanup_stale_pidfile

    if command -v flock >/dev/null 2>&1; then
        exec 9>"$LOCK"
        if ! flock -n 9; then
            recover_lock
        fi
    fi

    if live_workers; then
        log "ya hay watcher (o sync viejo) vivo; no arranco"
        exit 0
    fi

    log "arrancando con $OPENWIZ"
    watch_pid=$(launch "$OPENWIZ" watch --quiet)

    printf '%s\n' "$watch_pid" >"$PIDFILE"
    log "watch pid=$watch_pid"
}

restart() {
    old_pids=$(read_pidfile)
    stop_all

    # Esperar a que no queden PIDs vivos del arranque anterior (máx 2 s).
    i=0
    while [ "$i" -lt 20 ]; do
        alive=0
        for pid in $old_pids; do
            [ -n "$pid" ] || continue
            kill -0 "$pid" 2>/dev/null && alive=1
        done
        [ "$alive" -eq 0 ] && break
        sleep 0.1
        i=$((i + 1))
    done

    start
}

case "${1:-}" in
    --stop)
        stop_all
        ;;
    --restart)
        restart
        ;;
    "")
        start
        ;;
    -h | --help)
        echo "uso: $0 [--stop] [--restart]"
        ;;
    *)
        echo "opción desconocida: $1" >&2
        echo "uso: $0 [--stop] [--restart]" >&2
        exit 2
        ;;
esac

exit 0
