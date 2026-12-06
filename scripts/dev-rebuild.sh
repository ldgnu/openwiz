#!/bin/sh
# Rebuild en caliente para desarrollo. Sin dependencias: usa inotifywait si
# existe y, si no, polling cada 2 s. No usa systemd.
set -u

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/openwiz"
STAMP="$CACHE_DIR/dev-rebuild.stamp"
OUT="$HOME/.local/bin/openwiz"

mkdir -p "$CACHE_DIR" "$HOME/.local/bin"

log() {
    printf '%s %s\n' "$(date '+%Y-%m-%dT%H:%M:%S%z')" "$*"
}

rebuild() {
    log "cambio detectado; compilando"
    if (cd "$ROOT" && cargo build --release --locked); then
        if install -m755 "$ROOT/target/release/openwiz" "$OUT"; then
            log "instalado en $OUT"
        else
            log "no pude instalar en $OUT" >&2
        fi
    else
        log "build falló; sigo esperando cambios" >&2
    fi
    touch "$STAMP"
}

trap 'log "dev-rebuild detenido"; exit 0' INT TERM

touch "$STAMP"

if command -v inotifywait >/dev/null 2>&1; then
    log "vigilando con inotifywait"
    while :; do
        if inotifywait -qq -r -e close_write,create,delete,move \
            "$ROOT/src" "$ROOT/Cargo.toml"; then
            rebuild
        else
            sleep 1
        fi
    done
fi

log "inotifywait no disponible; polling cada 2 s"
while :; do
    sleep 2
    if [ -n "$(find "$ROOT/src" "$ROOT/Cargo.toml" -newer "$STAMP" -print -quit 2>/dev/null)" ]; then
        rebuild
    fi
done
