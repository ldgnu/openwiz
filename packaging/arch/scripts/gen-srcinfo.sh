#!/bin/sh
# Regenera .SRCINFO para los PKGBUILD de packaging/arch/.
#
# Requiere `makepkg` (paquete pacman/Arch). No inventa hashes: solo refleja el
# contenido actual de cada PKGBUILD. Si todavía no hay tag/release, los
# checksums quedan como 'SKIP' hasta que los reemplaces.
#
# Uso:
#   packaging/arch/scripts/gen-srcinfo.sh          # todos los PKGBUILD
#   packaging/arch/scripts/gen-srcinfo.sh --check  # solo verifica que exista
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)

command -v makepkg >/dev/null 2>&1 || {
    echo "gen-srcinfo: no encontré makepkg; instalá base-devel en Arch" >&2
    exit 2
}

check_only=0
case "${1:-}" in
    -h|--help)
        cat <<'EOF'
Uso: gen-srcinfo.sh [--check]

  --check   Comprueba que makepkg existe y que hay PKGBUILD; no escribe nada.
  -h        Muestra esta ayuda.
EOF
        exit 0
        ;;
    --check)
        check_only=1
        shift
        ;;
esac
[ $# -eq 0 ] || {
    echo "gen-srcinfo: argumentos inesperados: $*" >&2
    exit 2
}

found=0
for dir in "$ROOT" "$ROOT/openwiz-bin"; do
    [ -f "$dir/PKGBUILD" ] || continue
    found=1
    if [ "$check_only" = 1 ]; then
        printf 'OK: %s\n' "$dir/PKGBUILD"
        continue
    fi
    printf 'Generando %s/.SRCINFO\n' "$dir"
    (
        cd "$dir"
        trap 'rm -f .SRCINFO.tmp' EXIT HUP INT TERM
        makepkg --printsrcinfo > .SRCINFO.tmp
        mv .SRCINFO.tmp .SRCINFO
    )
done

[ "$found" = 1 ] || {
    echo "gen-srcinfo: no encontré PKGBUILD en $ROOT" >&2
    exit 1
}
