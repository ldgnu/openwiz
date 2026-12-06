#!/bin/sh
# Instalador universal de openwiz.
#
# Por defecto descarga el tarball del último release de GitHub; si no puede
# (o si FROM_SOURCE=1), compila desde el checkout con cargo --locked.
# La descarga exige verificar SHA256SUMS; si no hay checksum verificable y hay
# checkout, compila desde fuente. OPENWIZ_INSECURE=1 permite saltar la
# verificación a sabiendas (inseguro).
# No instala servicios ni toca la configuración de Sway salvo WITH_SWAY=1.
set -eu

REPO="${OPENWIZ_REPO:-ldgnu/openwiz}"
ASSET_PREFIX="openwiz_linux"
VERSION="${VERSION:-latest}"
FROM_SOURCE="${FROM_SOURCE:-0}"
OPENWIZ_INSECURE="${OPENWIZ_INSECURE:-0}"
NO_SUDO="${NO_SUDO:-0}"
WITH_SWAY="${WITH_SWAY:-0}"
NO_COLOR="${NO_COLOR:-}"

ROOT=$(
    CDPATH= cd -- "$(dirname -- "$0")" 2>/dev/null && pwd
) || ROOT=$PWD

# ---------------------------------------------------------------------------
# Utilidades de salida
# ---------------------------------------------------------------------------

setup_colors() {
    if [ -t 1 ] && [ -z "$NO_COLOR" ] && [ "${TERM:-dumb}" != "dumb" ]; then
        c_reset=$(printf '\033[0m')
        c_bold=$(printf '\033[1m')
        c_green=$(printf '\033[1;32m')
        c_yellow=$(printf '\033[1;33m')
        c_red=$(printf '\033[1;31m')
    else
        c_reset=''
        c_bold=''
        c_green=''
        c_yellow=''
        c_red=''
    fi
}

info() {
    printf '%s==>%s %s\n' "$c_bold" "$c_reset" "$*"
}

ok() {
    printf '%sOK%s  %s\n' "$c_green" "$c_reset" "$*"
}

warn() {
    printf '%saviso:%s %s\n' "$c_yellow" "$c_reset" "$*" >&2
}

die() {
    _code=$1
    shift
    printf '%serror:%s %s\n' "$c_red" "$c_reset" "$*" >&2
    exit "$_code"
}

usage() {
    cat <<'EOF'
Uso: install.sh [opciones]

Instala openwiz (binario, openwiz-bg.sh e install-sway.sh).
Por defecto descarga el release de GitHub; con --from-source compila.

Opciones:
  --version TAG     Release a instalar (tag o "latest"; por defecto latest).
  --prefix DIR      Prefijo de instalación (por defecto /usr/local como root
                    y ~/.local como usuario normal).
  --from-source     Compilar con cargo en vez de descargar un release.
  --no-sudo         Nunca usar sudo; si el prefijo no es escribible, falla.
  --with-sway       Ejecutar install-sway.sh al terminar.
  --no-color        Desactivar colores.
  -h, --help        Mostrar esta ayuda.

Variables equivalentes: VERSION, PREFIX, FROM_SOURCE, NO_SUDO, WITH_SWAY,
NO_COLOR, OPENWIZ_INSECURE.

OPENWIZ_INSECURE=1 permite instalar un tarball sin SHA256SUMS verificable.
Es inseguro y sólo debería usarse de forma consciente.

Ejemplos:
  sh install.sh
  NO_SUDO=1 sh install.sh --with-sway
  FROM_SOURCE=1 sh install.sh --prefix "$HOME/.local"
EOF
}

normalize_bool() {
    case "$1" in
        1|true|TRUE|yes|YES|on|ON) printf '1\n' ;;
        *) printf '0\n' ;;
    esac
}

# ---------------------------------------------------------------------------
# Argumentos
# ---------------------------------------------------------------------------

PREFIX_WAS_SET=0
if [ -n "${PREFIX:-}" ]; then
    PREFIX_WAS_SET=1
fi

while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help)
            setup_colors
            usage
            exit 0
            ;;
        --version)
            [ $# -ge 2 ] || die 2 "falta el valor de --version"
            VERSION=$2
            shift
            ;;
        --version=*)
            VERSION=${1#--version=}
            ;;
        --prefix)
            [ $# -ge 2 ] || die 2 "falta el valor de --prefix"
            PREFIX=$2
            PREFIX_WAS_SET=1
            shift
            ;;
        --prefix=*)
            PREFIX=${1#--prefix=}
            PREFIX_WAS_SET=1
            ;;
        --from-source)
            FROM_SOURCE=1
            ;;
        --no-sudo)
            NO_SUDO=1
            ;;
        --with-sway)
            WITH_SWAY=1
            ;;
        --no-color)
            NO_COLOR=1
            ;;
        --)
            shift
            [ $# -eq 0 ] || die 2 "argumentos inesperados: $*"
            break
            ;;
        -*)
            die 2 "opción desconocida: $1 (usá --help)"
            ;;
        *)
            die 2 "argumento inesperado: $1 (usá --help)"
            ;;
    esac
    shift
done

FROM_SOURCE=$(normalize_bool "$FROM_SOURCE")
OPENWIZ_INSECURE=$(normalize_bool "$OPENWIZ_INSECURE")
NO_SUDO=$(normalize_bool "$NO_SUDO")
WITH_SWAY=$(normalize_bool "$WITH_SWAY")

setup_colors

# ---------------------------------------------------------------------------
# Prefijo y privilegios
# ---------------------------------------------------------------------------

if [ "$PREFIX_WAS_SET" = 0 ]; then
    if [ "$NO_SUDO" = 1 ] || [ "$(id -u)" -ne 0 ]; then
        [ -n "${HOME:-}" ] || die 2 "HOME no está definido; pasá --prefix"
        PREFIX="$HOME/.local"
    else
        PREFIX=/usr/local
    fi
fi

case "$PREFIX" in
    /*) ;;
    *) die 2 "PREFIX debe ser una ruta absoluta: $PREFIX" ;;
esac

# Quita la barra final salvo que PREFIX sea "/".
if [ "$PREFIX" != "/" ]; then
    PREFIX=${PREFIX%/}
fi

BINDIR="$PREFIX/bin"
SHAREDIR="$PREFIX/share/openwiz"

USE_SUDO=0

choose_sudo() {
    if [ "$(id -u)" -eq 0 ]; then
        USE_SUDO=0
        return 0
    fi

    _probe=$PREFIX
    while [ ! -e "$_probe" ] && [ "$_probe" != "/" ]; do
        _probe=$(dirname "$_probe")
    done

    if [ -w "$_probe" ]; then
        USE_SUDO=0
        return 0
    fi

    if [ "$NO_SUDO" = 1 ]; then
        die 2 "no puedo escribir en $PREFIX y NO_SUDO=1; usá PREFIX=\"\$HOME/.local\""
    fi

    if command -v sudo >/dev/null 2>&1; then
        USE_SUDO=1
        info "Se usará sudo para escribir en $PREFIX"
    else
        die 2 "no puedo escribir en $PREFIX y sudo no está disponible; usá NO_SUDO=1 o PREFIX=\"\$HOME/.local\""
    fi
}

as_root() {
    if [ "$USE_SUDO" = 1 ]; then
        sudo "$@"
    else
        "$@"
    fi
}

choose_sudo

# ---------------------------------------------------------------------------
# Detección de plataforma
# ---------------------------------------------------------------------------

UNAME_M=$(uname -m)
case "$UNAME_M" in
    x86_64|amd64) ARCH=x86_64 ;;
    aarch64|arm64) ARCH=aarch64 ;;
    armv7l|armv7*) ARCH=armv7 ;;
    i386|i486|i586|i686) ARCH=i686 ;;
    *) die 2 "arquitectura no soportada: $UNAME_M (soportadas: x86_64, aarch64, armv7, i686)" ;;
esac

DISTRO=$(sed -n 's/^PRETTY_NAME=//p' /etc/os-release 2>/dev/null | head -n 1 || true)
DISTRO=$(printf '%s' "$DISTRO" | tr -d "\"'")
[ -n "$DISTRO" ] || DISTRO=$(uname -s)

ASSET="${ASSET_PREFIX}_${ARCH}.tar.gz"

info "openwiz — instalador"
info "Arquitectura: $ARCH ($UNAME_M)"
info "Sistema: $DISTRO"
info "Prefijo: $PREFIX"

# ---------------------------------------------------------------------------
# Descarga / compilación
# ---------------------------------------------------------------------------

TMP=""
cleanup() {
    if [ -n "$TMP" ]; then
        rm -rf "$TMP"
    fi
}
trap cleanup EXIT

TMP=$(mktemp -d "${TMPDIR:-/tmp}/openwiz-install.XXXXXX") ||
    die 1 "no pude crear un directorio temporal"

http_get() {
    _url=$1
    _dest=$2
    if command -v curl >/dev/null 2>&1; then
        curl -fL --retry 2 --connect-timeout 15 -o "$_dest" "$_url"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$_dest" "$_url"
    else
        return 1
    fi
}

find_file() {
    find "$1" -type f -name "$2" -print 2>/dev/null | head -n 1
}

verify_checksum() {
    _sums=$1
    _asset=$2
    _file=$3

    if [ ! -s "$_sums" ]; then
        warn "no hay SHA256SUMS utilizable"
        return 1
    fi

    _expected=$(awk -v a="$_asset" '$2 == a || $2 == "*" a { print $1; exit }' "$_sums")
    if [ -z "$_expected" ]; then
        warn "SHA256SUMS no contiene $_asset"
        return 1
    fi

    if command -v sha256sum >/dev/null 2>&1; then
        _actual=$(sha256sum "$_file" | awk '{ print $1 }')
    elif command -v shasum >/dev/null 2>&1; then
        _actual=$(shasum -a 256 "$_file" | awk '{ print $1 }')
    else
        warn "no encontré sha256sum ni shasum"
        return 1
    fi

    if [ "$_actual" != "$_expected" ]; then
        die 1 "checksum incorrecto para $_asset (esperado $_expected, obtenido $_actual)"
    fi
    ok "Checksum de $_asset verificado"
}

BIN_PATH=''
BG_PATH=''
SWAY_PATH=''

if [ "$FROM_SOURCE" != 1 ]; then
    if ! command -v curl >/dev/null 2>&1 && ! command -v wget >/dev/null 2>&1; then
        warn "no hay curl ni wget; intento compilar desde fuente"
        FROM_SOURCE=1
    fi
fi

if [ "$FROM_SOURCE" != 1 ]; then
    if [ "$VERSION" = "latest" ]; then
        BASE="https://github.com/$REPO/releases/latest/download"
    else
        TAG=$VERSION
        case "$TAG" in
            v*) ;;
            *) TAG="v$TAG" ;;
        esac
        BASE="https://github.com/$REPO/releases/download/$TAG"
    fi

    ASSET_URL="$BASE/$ASSET"
    info "Descargando $ASSET_URL"

    if http_get "$ASSET_URL" "$TMP/$ASSET" 2>/dev/null; then
        checksum_ok=0
        if http_get "$BASE/SHA256SUMS" "$TMP/SHA256SUMS" 2>/dev/null; then
            if verify_checksum "$TMP/SHA256SUMS" "$ASSET" "$TMP/$ASSET"; then
                checksum_ok=1
            fi
        else
            warn "el release no publica SHA256SUMS"
        fi

        if [ "$checksum_ok" != 1 ]; then
            if [ "$OPENWIZ_INSECURE" = 1 ]; then
                warn "OPENWIZ_INSECURE=1: instalaré el tarball sin checksum verificado"
            elif [ -f "$ROOT/Cargo.toml" ]; then
                warn "no hay checksum verificable; compilo desde fuente"
                FROM_SOURCE=1
            else
                die 1 "no hay SHA256SUMS verificable para $ASSET y no hay checkout de openwiz para compilar.
Usá OPENWIZ_INSECURE=1 sólo si aceptás el riesgo de instalar sin verificar."
            fi
        fi

        if [ "$FROM_SOURCE" != 1 ]; then
            mkdir -p "$TMP/extract"
            if ! tar -xzf "$TMP/$ASSET" -C "$TMP/extract"; then
                warn "no pude extraer $ASSET"
            else
                BIN_PATH=$(find_file "$TMP/extract" openwiz || true)
                BG_PATH=$(find_file "$TMP/extract" openwiz-bg.sh || true)
                SWAY_PATH=$(find_file "$TMP/extract" install-sway.sh || true)
                if [ -z "$BIN_PATH" ] || [ -z "$BG_PATH" ] || [ -z "$SWAY_PATH" ]; then
                    warn "el tarball no contiene openwiz, openwiz-bg.sh e install-sway.sh"
                    BIN_PATH=''
                    BG_PATH=''
                    SWAY_PATH=''
                fi
            fi
        fi
    else
        warn "no pude descargar el release para $ARCH"
    fi

    if [ -z "$BIN_PATH" ]; then
        if [ -f "$ROOT/Cargo.toml" ]; then
            warn "paso a compilar desde $ROOT"
            FROM_SOURCE=1
        else
            die 1 "no pude descargar el release y no hay un checkout de openwiz para compilar.
Cloná el repo y volvé a intentar:
  git clone https://github.com/$REPO.git
  cd openwiz && sh install.sh --from-source"
        fi
    fi
fi

if [ "$FROM_SOURCE" = 1 ]; then
    [ -f "$ROOT/Cargo.toml" ] ||
        die 1 "FROM_SOURCE=1 requiere un checkout con Cargo.toml (ejecutá el script desde el repo)"
    command -v cargo >/dev/null 2>&1 ||
        die 1 "cargo no está instalado; instalá Rust o usá un release precompilado"
    [ -f "$ROOT/scripts/openwiz-bg.sh" ] ||
        die 1 "falta scripts/openwiz-bg.sh en el checkout"
    [ -f "$ROOT/scripts/install-sway.sh" ] ||
        die 1 "falta scripts/install-sway.sh en el checkout"

    info "Compilando desde fuente: cargo build --release --locked"
    if ! (cd "$ROOT" && cargo build --release --locked); then
        die 1 "falló cargo build --release --locked"
    fi

    BIN_PATH="$ROOT/target/release/openwiz"
    BG_PATH="$ROOT/scripts/openwiz-bg.sh"
    SWAY_PATH="$ROOT/scripts/install-sway.sh"
fi

[ -n "$BIN_PATH" ] && [ -f "$BIN_PATH" ] ||
    die 1 "no encontré el binario openwiz para instalar"
[ -n "$BG_PATH" ] && [ -f "$BG_PATH" ] ||
    die 1 "no encontré openwiz-bg.sh para instalar"
[ -n "$SWAY_PATH" ] && [ -f "$SWAY_PATH" ] ||
    die 1 "no encontré install-sway.sh para instalar"

# ---------------------------------------------------------------------------
# Instalación
# ---------------------------------------------------------------------------

info "Instalando en $BINDIR"
as_root install -d -m 755 "$BINDIR" "$SHAREDIR" ||
    die 1 "no pude crear $BINDIR y $SHAREDIR"
as_root install -m 755 "$BIN_PATH" "$BINDIR/openwiz" ||
    die 1 "no pude instalar $BINDIR/openwiz"
as_root install -m 755 "$BG_PATH" "$BINDIR/openwiz-bg.sh" ||
    die 1 "no pude instalar $BINDIR/openwiz-bg.sh"
as_root install -m 755 "$SWAY_PATH" "$SHAREDIR/install-sway.sh" ||
    die 1 "no pude instalar $SHAREDIR/install-sway.sh"

ok "openwiz instalado en $BINDIR/openwiz"
ok "openwiz-bg.sh instalado en $BINDIR/openwiz-bg.sh"
ok "install-sway.sh instalado en $SHAREDIR/install-sway.sh"

case ":${PATH:-}:" in
    *":$BINDIR:"*) ;;
    *) warn "$BINDIR no está en PATH; agregalo a tu shell o usá la ruta completa" ;;
esac

info "Sway:        sh $SHAREDIR/install-sway.sh"
info "Segundo plano: $BINDIR/openwiz-bg.sh"

if [ "$WITH_SWAY" = 1 ]; then
    info "Configurando Sway con $SHAREDIR/install-sway.sh"
    if OPENWIZ_BIN="$BINDIR/openwiz" OPENWIZ_BG_BIN="$BINDIR/openwiz-bg.sh" \
        sh "$SHAREDIR/install-sway.sh"; then
        ok "Configuración de Sway actualizada"
    else
        die 1 "openwiz quedó instalado, pero install-sway.sh falló (revisá el backup de Sway)"
    fi
fi

exit 0
