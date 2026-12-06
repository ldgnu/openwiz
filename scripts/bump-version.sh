#!/bin/sh
# Sincroniza el empaquetado con la versión de Cargo.toml.
#
#   scripts/bump-version.sh            # usa la versión actual de Cargo.toml
#   scripts/bump-version.sh 0.2.0      # actualiza Cargo.toml y el empaquetado
#
# Actualiza el nombre y las referencias del ebuild de Gentoo y, si existe,
# el PKGBUILD de Arch. No toca Cargo.lock: eso lo hace cargo en el próximo
# build. Hace backup .bak de cada archivo modificado y muestra los diffs.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
CARGO_TOML="$ROOT/Cargo.toml"
PKGDIR="$ROOT/packaging/gentoo/app-misc/openwiz"

die() {
    _code=$1
    shift
    printf 'bump-version: error: %s\n' "$*" >&2
    exit "$_code"
}

usage() {
    cat <<'EOF'
Uso: bump-version.sh [VERSION]

Sin argumentos, lee la versión de [package] en Cargo.toml y actualiza el
ebuild/PKGBUILD para que coincidan.

Con VERSION (por ejemplo 0.2.0), actualiza primero Cargo.toml y después el
empaquetado. Cargo.lock no se modifica; corré cargo build para regenerarlo.

Opciones:
  -h, --help   Muestra esta ayuda.
EOF
}

case "${1:-}" in
    -h|--help)
        usage
        exit 0
        ;;
esac
[ $# -le 1 ] || die 2 "demasiados argumentos (usá --help)"

[ -f "$CARGO_TOML" ] || die 1 "no existe $CARGO_TOML"

get_cargo_version() {
    awk '
        /^\[package\]$/ { pkg = 1; next }
        /^\[/ { pkg = 0 }
        pkg && /^version[ \t]*=/ {
            line = $0
            sub(/^[^=]*=[ \t]*/, "", line)
            gsub(/"/, "", line)
            print line
            exit
        }
    ' "$CARGO_TOML"
}

CURRENT=$(get_cargo_version)
[ -n "$CURRENT" ] || die 1 "no pude leer version de [package] en Cargo.toml"

TARGET=${1:-$CURRENT}
case "$TARGET" in
    ''|*[!0-9A-Za-z.+_-]*)
        die 2 "versión inválida: $TARGET"
        ;;
esac
printf '%s\n' "$TARGET" |
    grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.+_-]+)?$' ||
    die 2 "versión inválida: $TARGET (se espera X.Y.Z)"

TMP=$(mktemp -d "${TMPDIR:-/tmp}/openwiz-bump.XXXXXX") ||
    die 1 "no pude crear un directorio temporal"
trap 'rm -rf "$TMP"' EXIT HUP INT TERM

CHANGED=0

show_diff() {
    _old=$1
    _new=$2
    if ! diff -u "$_old" "$_new"; then
        :
    fi
}

# ---------------------------------------------------------------------------
# Cargo.toml (solo si se pasó una versión distinta)
# ---------------------------------------------------------------------------

if [ "$TARGET" != "$CURRENT" ]; then
    awk -v new="$TARGET" '
        /^\[package\]$/ { pkg = 1 }
        /^\[/ && !/^\[package\]$/ { pkg = 0 }
        pkg && /^version[ \t]*=/ && !done {
            sub(/version[ \t]*=[ \t]*"[^"]*"/, "version = \"" new "\"")
            done = 1
        }
        { print }
        END { if (!done) exit 3 }
    ' "$CARGO_TOML" >"$TMP/Cargo.toml" ||
        die 1 "no pude reescribir la versión en Cargo.toml"

    cp -p "$CARGO_TOML" "$CARGO_TOML.bak"
    mv "$TMP/Cargo.toml" "$CARGO_TOML"
    printf '\n--- Cargo.toml (%s -> %s) ---\n' "$CURRENT" "$TARGET"
    show_diff "$CARGO_TOML.bak" "$CARGO_TOML"
    CHANGED=1
    printf '\n'
    printf 'Nota: Cargo.lock no se tocó. El próximo `cargo build` lo actualiza.\n'
fi

# ---------------------------------------------------------------------------
# Ebuild de Gentoo
# ---------------------------------------------------------------------------

OLD_EBUILD=''
for f in "$PKGDIR"/openwiz-*.ebuild; do
    [ -e "$f" ] || continue
    [ -z "$OLD_EBUILD" ] || die 1 "hay más de un ebuild en $PKGDIR"
    OLD_EBUILD=$f
done
[ -n "$OLD_EBUILD" ] || die 1 "no encontré $PKGDIR/openwiz-*.ebuild"

OLD_BASE=${OLD_EBUILD##*/}
OLD_VER=${OLD_BASE#openwiz-}
OLD_VER=${OLD_VER%.ebuild}

if [ "$OLD_VER" != "$TARGET" ]; then
    NEW_EBUILD="$PKGDIR/openwiz-$TARGET.ebuild"

    [ ! -e "$NEW_EBUILD" ] ||
        die 1 "ya existe $NEW_EBUILD; borralo o revisá la versión"

    cp -p "$OLD_EBUILD" "$OLD_EBUILD.bak"

    # Referencias literales a la versión (el ebuild normal usa ${PV}, pero
    # cubrimos SRC_URI/MY_PV si alguien los escribió a mano). No tocamos las
    # líneas CRATES: ahí hay versiones de crates que podrían coincidir.
    sed \
        -e "s/v${OLD_VER}/v${TARGET}/g" \
        -e "s/^\(MY_PV=\).*/\1\"${TARGET}\"/" \
        -e "s/^\(PV=\).*/\1\"${TARGET}\"/" \
        "$OLD_EBUILD" >"$TMP/ebuild" ||
        die 1 "no pude preparar el ebuild nuevo"

    mv "$TMP/ebuild" "$NEW_EBUILD"
    chmod --reference="$OLD_EBUILD.bak" "$NEW_EBUILD" 2>/dev/null || true
    rm -f "$OLD_EBUILD"

    printf '\n--- ebuild: %s -> %s (PV=%s) ---\n' \
        "$OLD_BASE" "${NEW_EBUILD##*/}" "$TARGET"
    show_diff "$OLD_EBUILD.bak" "$NEW_EBUILD"
    CHANGED=1

    if [ -f "$PKGDIR/Manifest" ]; then
        cp -p "$PKGDIR/Manifest" "$PKGDIR/Manifest.bak"
        rm -f "$PKGDIR/Manifest"
        printf '\nManifest viejo apartado en %s/Manifest.bak y eliminado.\n' "$PKGDIR"
        printf 'Regeneralo con:\n  (cd %s && ebuild openwiz-%s.ebuild manifest)\n' \
            "$PKGDIR" "$TARGET"
    fi
fi

# ---------------------------------------------------------------------------
# PKGBUILD de Arch (si existe)
# ---------------------------------------------------------------------------

PKGBUILDS=$(find "$ROOT" -type f -name PKGBUILD \
    -not -path "$ROOT/target/*" -not -path "$ROOT/.git/*" 2>/dev/null || true)

OLD_IFS=$IFS
IFS='
'
for pkgbuild in $PKGBUILDS; do
    old_pkgver=$(sed -n 's/^pkgver=//p' "$pkgbuild" | head -n 1)
    old_pkgrel=$(sed -n 's/^pkgrel=//p' "$pkgbuild" | head -n 1)
    [ -n "$old_pkgver" ] || {
        printf 'bump-version: aviso: %s no tiene pkgver=; lo salto\n' "$pkgbuild" >&2
        continue
    }

    if [ "$old_pkgver" = "$TARGET" ] && [ "$old_pkgrel" = "1" ]; then
        continue
    fi

    awk -v new="$TARGET" '
        /^pkgver=/ { print "pkgver=" new; found = 1; next }
        /^pkgrel=/ { print "pkgrel=1"; next }
        { print }
        END { if (!found) exit 3 }
    ' "$pkgbuild" >"$TMP/PKGBUILD" ||
        die 1 "no pude reescribir pkgver en $pkgbuild"

    cp -p "$pkgbuild" "$pkgbuild.bak"
    mv "$TMP/PKGBUILD" "$pkgbuild"
    printf '\n--- PKGBUILD: %s (%s -> %s) ---\n' "$pkgbuild" "$old_pkgver" "$TARGET"
    show_diff "$pkgbuild.bak" "$pkgbuild"
    CHANGED=1
done
IFS=$OLD_IFS

if [ "$CHANGED" = 0 ]; then
    printf 'bump-version: todo ya está en %s; nada que hacer.\n' "$TARGET"
else
    printf '\nbump-version: empaquetado actualizado a %s.\n' "$TARGET"
fi

exit 0
