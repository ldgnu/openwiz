#!/bin/sh
# Genera la lista CRATES que necesita el ebuild de Gentoo (cargo.eclass)
# a partir de Cargo.lock. Solo incluye crates del registro de crates.io.
#
# Uso:
#   scripts/gen-gentoo-crates.sh            # una entrada por línea
#   scripts/gen-gentoo-crates.sh --block    # bloque CRATES="..." listo para pegar
#   scripts/gen-gentoo-crates.sh Cargo.lock # elegir otro lockfile
#
# Después de actualizar Cargo.lock, regenerá la lista, reemplazá el bloque
# CRATES del ebuild y volvé a generar el Manifest:
#   ebuild openwiz-<PV>.ebuild manifest
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)

MODE=list
LOCK="$ROOT/Cargo.lock"

case "${1:-}" in
    -h|--help)
        cat <<'EOF'
Uso: gen-gentoo-crates.sh [--block] [Cargo.lock]

  --block   Emite un bloque CRATES="..." listo para pegar en el ebuild.
  -h        Muestra esta ayuda.
EOF
        exit 0
        ;;
    --block)
        MODE=block
        shift
        ;;
esac

if [ $# -gt 0 ]; then
    LOCK=$1
    shift
fi
if [ $# -gt 0 ]; then
    echo "gen-gentoo-crates: argumentos inesperados: $*" >&2
    exit 2
fi

[ -f "$LOCK" ] || {
    echo "gen-gentoo-crates: no existe $LOCK" >&2
    exit 1
}

crates=$(
    awk '
        function flush() {
            if (name != "" && version != "" &&
                index(source, "registry+https://github.com/rust-lang/crates.io-index") > 0) {
                print name "-" version
            }
            name = ""
            version = ""
            source = ""
            in_pkg = 0
        }

        /^\[\[package\]\]$/ {
            flush()
            in_pkg = 1
            next
        }

        /^\[/ {
            flush()
            next
        }

        in_pkg && /^name = / {
            name = $0
            sub(/^name = "/, "", name)
            sub(/"$/, "", name)
            next
        }

        in_pkg && /^version = / {
            version = $0
            sub(/^version = "/, "", version)
            sub(/"$/, "", version)
            next
        }

        in_pkg && /^source = / {
            source = $0
            sub(/^source = /, "", source)
            next
        }

        END {
            flush()
        }
    ' "$LOCK" | LC_ALL=C sort -u
)

if [ -z "$crates" ]; then
    echo "gen-gentoo-crates: no encontré crates de crates.io en $LOCK" >&2
    exit 1
fi

if [ "$MODE" = block ]; then
    printf 'CRATES="\n'
    printf '%s\n' "$crates" | sed 's/^/\t/'
    printf '"\n'
else
    printf '%s\n' "$crates"
fi
