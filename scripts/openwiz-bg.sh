#!/bin/sh
# Arranca openwiz en segundo plano para OpenRC/Sway (sin systemd):
#   - openwiz watch --quiet   (notificaciones críticas)
#   - openwiz sync --quiet    (sync con teclado AULA/openaula)
#
# Uso:
#   openwiz-bg.sh            arranca (una sola instancia)
#   openwiz-bg.sh --stop     detiene los grupos de procesos y sus hijos
#   openwiz-bg.sh --restart  stop + start
#
# Cada proceso se lanza en su propia sesión/grupo (`setsid`, o `set -m` como
# fallback), así `--stop` puede matar el grupo completo y también los hijos
# (`dbus-monitor`) que queden. El lock `bg.lock` no se hereda (`9>&-`): si un
# `dbus-monitor` huérfano lo retiene, se detecta y se mata antes de reintentar.
#
# Variables para pruebas/entornos: OPENWIZ_BIN (binario), OPENWIZ_BG_RUNTIME
# (directorio de lock/pids), OPENWIZ_BG_LOG_DIR (directorio del log),
# OPENWIZ_BG_PATTERN (regex para detectar watcher/sync; por defecto
# `openwiz (watch|sync)`).
set -u

RUNTIME_DIR="${OPENWIZ_BG_RUNTIME:-${XDG_RUNTIME_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}}/openwiz}"
LOG_DIR="${OPENWIZ_BG_LOG_DIR:-${XDG_STATE_HOME:-$HOME/.local/state}/openwiz}"
PATTERN="${OPENWIZ_BG_PATTERN:-openwiz (watch|sync)}"
LOCK="$RUNTIME_DIR/bg.lock"
PIDFILE="$RUNTIME_DIR/bg.pids"
LOG="$LOG_DIR/bg.log"

mkdir -p "$RUNTIME_DIR" "$LOG_DIR"

log() {
    printf '%s %s\n' "$(date '+%Y-%m-%dT%H:%M:%S%z')" "$*" >>"$LOG"
}

# sleep fraccionario si se puede; si no, un segundo.
nap() {
    sleep 0.2 2>/dev/null || sleep 1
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

# Mata un proceso y sus descendientes (dbus-monitor puede heredar el fd).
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
        log "lock tomado y hay watcher/sync vivos; salgo"
        exit 0
    fi
    holder=$(lock_holder)
    if [ -n "$holder" ] && [ "$holder" != "$$" ]; then
        # Otra instancia del propio script arrancando: no la matamos.
        if ps -p "$holder" -o args= 2>/dev/null | grep -q 'openwiz-bg'; then
            log "otra instancia de openwiz-bg.sh arrancando (pid $holder); salgo"
            exit 0
        fi
        log "lock huérfano retenido por pid $holder; lo mato"
        kill_tree TERM "$holder"
        i=0
        while [ "$i" -lt 10 ]; do
            if flock -n 9; then
                return 0
            fi
            nap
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

# Lanza en su propia sesión/grupo y con el fd 9 cerrado. Devuelve el PGID.
launch() {
    if command -v setsid >/dev/null 2>&1; then
        setsid "$@" >>"$LOG" 2>&1 9>&- </dev/null &
    elif command -v nohup >/dev/null 2>&1; then
        set -m
        nohup "$@" >>"$LOG" 2>&1 9>&- </dev/null &
        set +m
    else
        set -m
        "$@" >>"$LOG" 2>&1 9>&- </dev/null &
        set +m
    fi
    printf '%s' "$!"
}

# Recolecta descendientes dbus-monitor de un PID (antes de matarlo, para
# poder barrerlos si quedan huérfanos tras un KILL).
collect_dbus() {
    pid=$1
    for child in $(pgrep -P "$pid" 2>/dev/null || true); do
        if ps -p "$child" -o args= 2>/dev/null |
            grep -q 'dbus-monitor.*org.freedesktop.Notifications.*Notify'; then
            dbus_pids="$dbus_pids $child"
        fi
        collect_dbus "$child"
    done
}

stop_all() {
    pids=""
    if [ -f "$PIDFILE" ]; then
        pids=$(cat "$PIDFILE" 2>/dev/null || true)
    fi
    if command -v pgrep >/dev/null 2>&1; then
        extra=$(pgrep -f "$PATTERN" 2>/dev/null || true)
        pids="$pids $extra"
    fi

    # Recolectar descendientes dbus-monitor antes de matar los grupos.
    dbus_pids=""
    for pid in $pids; do
        [ -n "$pid" ] || continue
        [ "$pid" = "$$" ] && continue
        collect_dbus "$pid"
    done

    # Matar el grupo completo (TERM) de cada PID.
    seen=""
    for pid in $pids; do
        [ -n "$pid" ] || continue
        [ "$pid" = "$$" ] && continue
        case " $seen " in *" $pid "*) continue ;; esac
        seen="$seen $pid"
        kill -TERM -- "-$pid" 2>/dev/null || kill -TERM "$pid" 2>/dev/null || true
    done

    # Esperar hasta ~2 s a que mueran.
    i=0
    while [ "$i" -lt 10 ]; do
        alive=0
        for pid in $seen; do
            kill -0 "$pid" 2>/dev/null && alive=1
        done
        [ "$alive" -eq 0 ] && break
        nap
        i=$((i + 1))
    done

    # KILL a los que sigan vivos.
    for pid in $seen; do
        if kill -0 "$pid" 2>/dev/null; then
            kill -KILL -- "-$pid" 2>/dev/null || kill -KILL "$pid" 2>/dev/null || true
        fi
    done

    # Barrido de dbus-monitor recolectados que hayan quedado vivos.
    for pid in $dbus_pids; do
        if kill -0 "$pid" 2>/dev/null; then
            kill -KILL -- "-$pid" 2>/dev/null || kill -KILL "$pid" 2>/dev/null || true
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

    if command -v flock >/dev/null 2>&1; then
        exec 9>"$LOCK"
        if ! flock -n 9; then
            recover_lock
        fi
    fi

    if live_workers; then
        log "ya hay watcher/sync vivos; no arranco"
        exit 0
    fi

    log "arrancando con $OPENWIZ"
    watch_pid=$(launch "$OPENWIZ" watch --quiet)
    sync_pid=$(launch "$OPENWIZ" sync --quiet)

    printf '%s\n%s\n' "$watch_pid" "$sync_pid" >"$PIDFILE"
    log "watch pgid=$watch_pid sync pgid=$sync_pid"
}

case "${1:-}" in
    --stop)
        stop_all
        ;;
    --restart)
        stop_all
        start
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
