# Empaquetado e instalación de openwiz

Este documento cubre el instalador universal, el ebuild de Gentoo y el flujo
de releases. Nada de esto instala servicios ni requiere systemd.

> **Estado (2026-12-06):** el tag `v0.1.0` está publicado y el release de GitHub
> incluye `openwiz_linux_x86_64.tar.gz`, `openwiz_linux_aarch64.tar.gz`,
> `openwiz_0.1.0-1_amd64.deb` y `SHA256SUMS`. `install.sh` ya fue probado contra
> el release real: descargó, verificó el checksum, instaló en un prefijo temporal
> y `openwiz --version` devolvió `0.1.0`. Siguen pendientes el `Manifest` de
> Gentoo, el `.SRCINFO` de Arch y reemplazar los `SKIP` de los PKGBUILD por los
> hashes reales antes de publicar en AUR o en el overlay.

## Instalador universal (`install.sh`)

```sh
# Usuario normal: instala en ~/.local/bin y ~/.local/share/openwiz
sh install.sh

# Forzar un prefijo concreto
sh install.sh --prefix "$HOME/.local"

# Compilar desde el checkout en vez de descargar un release
sh install.sh --from-source

# Instalar y además ejecutar install-sway.sh
NO_SUDO=1 sh install.sh --with-sway
```

Variables equivalentes a los flags:

| Variable      | Efecto                                                        |
|---------------|---------------------------------------------------------------|
| `VERSION`     | `latest` o un tag (`v0.1.0`, `0.1.0`).                        |
| `PREFIX`      | Prefijo de instalación.                                       |
| `FROM_SOURCE` | `1` compila con `cargo build --release --locked`.             |
| `NO_SUDO`     | `1` prohíbe usar sudo.                                        |
| `WITH_SWAY`   | `1` ejecuta `install-sway.sh` al final.                       |
| `NO_COLOR`    | Cualquier valor no vacío desactiva colores.                   |
| `OPENWIZ_INSECURE` | `1` permite instalar el tarball sin checksum verificable. Es inseguro. |

Comportamiento:

- Detecta `x86_64`, `aarch64`, `armv7` e `i686`; aborta con código 2 en otras
  arquitecturas.
- Por defecto descarga
  `https://github.com/ldgnu/openwiz/releases/latest/download/openwiz_linux_<arch>.tar.gz`.
  Si falla y hay un checkout con `Cargo.toml`, compila desde fuente.
- La instalación desde release exige `SHA256SUMS` verificable. Si falta o no
  se puede verificar, el instalador compila desde fuente cuando hay un checkout
  con `Cargo.toml`; si no lo hay, falla con código 1. `OPENWIZ_INSECURE=1`
  permite saltar la verificación a sabiendas.
- Instala:
  - `$PREFIX/bin/openwiz`
  - `$PREFIX/bin/openwiz-bg.sh`
  - `$PREFIX/share/openwiz/install-sway.sh`
- No arranca `openwiz-bg.sh` ni recarga Sway. Solo ejecuta `install-sway.sh`
  con `WITH_SWAY=1`.
- Códigos de salida: `0` éxito, `1` error de descarga/compilación/instalación,
  `2` uso o configuración inválida.

Prueba segura sin root ni instalación real:

```sh
FROM_SOURCE=1 NO_SUDO=1 sh install.sh --prefix /tmp/openwiz-test
```

## Formato de los releases

Los assets usan el nombre `openwiz_linux_<arch>.tar.gz`, con `<arch>` igual a
`x86_64`, `aarch64`, `armv7` o `i686`. El tarball contiene los archivos en la
raíz:

```text
openwiz
openwiz-bg.sh
install-sway.sh
LICENSE
```

Ejemplo de armado y publicación (no lo ejecuta el instalador):

```sh
cargo build --release --locked

mkdir -p dist
install -m755 target/release/openwiz dist/openwiz
install -m755 scripts/openwiz-bg.sh scripts/install-sway.sh dist/
install -m644 LICENSE dist/

tar -czf openwiz_linux_x86_64.tar.gz \
  -C dist openwiz openwiz-bg.sh install-sway.sh LICENSE
sha256sum openwiz_linux_*.tar.gz > SHA256SUMS

gh release create v0.1.0 \
  openwiz_linux_*.tar.gz SHA256SUMS \
  --title "openwiz 0.1.0" --notes "..."
```

El instalador busca `SHA256SUMS` junto al asset, tanto para `latest` como para
un tag concreto. El workflow de release (ver más abajo) produce únicamente
`x86_64` y `aarch64`; `install.sh` también reconoce `armv7` e `i686`, pero esos
tarballs habría que generarlos a mano.

## Gentoo

El ebuild vive en:

```text
packaging/gentoo/app-misc/openwiz/
├── metadata.xml
└── openwiz-0.1.1.ebuild
```

Usa EAPI 8, `inherit cargo`, `LICENSE=MIT`, `SLOT=0` y
`KEYWORDS="~amd64"`. La lista `CRATES` se genera desde `Cargo.lock` con
`scripts/gen-gentoo-crates.sh`. El ebuild instala:

- `/usr/bin/openwiz`
- `/usr/bin/openwiz-bg.sh`
- `/usr/share/openwiz/install-sway.sh`
- documentación en `/usr/share/doc/openwiz-0.1.1/`

### Overlay local

```sh
mkdir -p /var/db/repos/local/{metadata,profiles,app-misc}
echo local > /var/db/repos/local/profiles/repo_name
printf 'masters = gentoo\n' > /var/db/repos/local/metadata/layout.conf

mkdir -p /var/db/repos/local/app-misc/openwiz
cp packaging/gentoo/app-misc/openwiz/* /var/db/repos/local/app-misc/openwiz/
```

Registrá el overlay:

```sh
mkdir -p /etc/portage/repos.conf
cat >/etc/portage/repos.conf/local.conf <<'EOF'
[local]
location = /var/db/repos/local
EOF
```

Como el ebuild está en `~amd64`, aceptá la keyword:

```sh
mkdir -p /etc/portage/package.accept_keywords
echo '=app-misc/openwiz-0.1.1 ~amd64' \
  >>/etc/portage/package.accept_keywords/openwiz
```

Instalación:

```sh
emerge --ask =app-misc/openwiz-0.1.1
```

### Manifest

El `Manifest` **todavía no se versiona**: falta generarlo ahora que el tag
`v0.1.0` existe. Antes de commitearlo, verificá que el archivo descargado sea
realmente un gzip (antes, con el tag inexistente, GitHub devolvía una página HTML
con estado 200 y `ebuild manifest` la habría tomado como tarball):

```sh
curl -fL -o /tmp/openwiz-0.1.0.tar.gz \
  https://github.com/ldgnu/openwiz/archive/refs/tags/v0.1.0.tar.gz
tar -tzf /tmp/openwiz-0.1.0.tar.gz >/dev/null   # debe funcionar

cd packaging/gentoo/app-misc/openwiz
ebuild openwiz-0.1.0.ebuild manifest
```

Alternativa con `pkgdev` (si está instalado):

```sh
cd packaging/gentoo/app-misc/openwiz
pkgdev manifest
```

`ebuild ... manifest` descarga los crates de `CRATES` y el tarball del tag, y
escribe `Manifest` en el directorio del ebuild. En un overlay copiado, el
comando es el mismo dentro de
`/var/db/repos/local/app-misc/openwiz/`.

### Regenerar la lista de crates

Cada vez que cambie `Cargo.lock` (por ejemplo, al agregar una dependencia):

```sh
scripts/gen-gentoo-crates.sh --block
```

Reemplazá el bloque `CRATES="..."` del ebuild por la salida y volvé a generar
el Manifest. El script solo incluye paquetes del registro de crates.io; si en
el futuro se agrega una dependencia git, hay que declararla con `GIT_CRATES`
en el ebuild. Verificá que la lista sigue coincidiendo:

```sh
scripts/gen-gentoo-crates.sh |
  diff - <(sed -n '/^CRATES="$/,/^"$/p' \
    packaging/gentoo/app-misc/openwiz/openwiz-0.1.1.ebuild |
    sed '1d;$d;s/^\t//')
```

### Integración con Sway después de emerger

El ebuild no toca la configuración del usuario. Ejecutala a mano:

```sh
sh /usr/share/openwiz/install-sway.sh --dry-run
OPENWIZ_BIN=/usr/bin/openwiz sh /usr/share/openwiz/install-sway.sh
```

`install-sway.sh` hace backup de la config, valida con `sway --validate` y solo
recarga Sway si `SWAYSOCK` está definido.

## Arch Linux

Los archivos viven en `packaging/arch/`:

```text
packaging/arch/
├── PKGBUILD              # compila desde el tarball del tag
├── openwiz-bin/
│   └── PKGBUILD          # usa los binarios del release
└── scripts/
    └── gen-srcinfo.sh    # regenera .SRCINFO con makepkg
```

Ambos PKGBUILD publican el mismo payload: `/usr/bin/openwiz`,
`/usr/bin/openwiz-bg.sh`, `/usr/share/openwiz/install-sway.sh`,
`/usr/share/licenses/openwiz/LICENSE` y, si existe,
`/usr/share/doc/openwiz/PACKAGING.md`.

### Compilar desde fuente con makepkg

```sh
cd packaging/arch
makepkg -si                              # pide confirmación para instalar
makepkg --printsrcinfo > .SRCINFO        # o: scripts/gen-srcinfo.sh
```

El `PKGBUILD` todavía usa `sha256sums=('SKIP')`. Como el tag `v0.1.0` ya está
publicado, el hash del tarball se puede calcular ahora y hay que reemplazar
`SKIP` antes de publicar:

```sh
curl -fL -o /tmp/openwiz-0.1.0.tar.gz \
  https://github.com/ldgnu/openwiz/archive/refs/tags/v0.1.0.tar.gz
sha256sum /tmp/openwiz-0.1.0.tar.gz
```

Copiá ese valor a `sha256sums=('<hash>')` en `packaging/arch/PKGBUILD`.

`build()` exporta un `CARGO_HOME` dentro de `$srcdir` para no ensuciar el HOME
del usuario, y compila con `cargo build --release --locked`.

### Variante binaria y AUR

`openwiz-bin/PKGBUILD` descarga `openwiz_linux_x86_64.tar.gz` o
`openwiz_linux_aarch64.tar.gz` del release, según `$CARCH`. Sus
`sha256sums_x86_64` / `sha256sums_aarch64` también son `SKIP`: los tarballs ya
están publicados, así que el hash se puede calcular ahora y hay que reemplazar
los `SKIP` antes de publicar en el AUR.

```sh
gh release download v0.1.0 -p 'openwiz_linux_*.tar.gz' -p SHA256SUMS
sha256sum openwiz_linux_*.tar.gz          # mismos valores que SHA256SUMS
```

Poné el hash de `openwiz_linux_x86_64.tar.gz` en `sha256sums_x86_64` y el de
`openwiz_linux_aarch64.tar.gz` en `sha256sums_aarch64`. Declara
`provides=(openwiz)` y `conflicts=(openwiz)`.

Para publicar en el AUR:

```sh
git clone ssh://aur@aur.archlinux.org/openwiz-bin.git
cp packaging/arch/openwiz-bin/PKGBUILD openwiz-bin/
cd openwiz-bin
makepkg --printsrcinfo > .SRCINFO
git add PKGBUILD .SRCINFO
git commit -m "openwiz-bin 0.1.0-1"
git push
```

No subas un `PKGBUILD` con `SKIP`: el AUR exige hashes reales para los assets
ya publicados.

## Debian y Ubuntu

El árbol de Debian está en `packaging/debian/` y se copia a `debian/` en la
raíz antes de compilar. Requiere `debhelper-compat (= 13)`, `cargo` y `rustc`.

```sh
cp -a packaging/debian debian
dpkg-buildpackage -us -uc -b
ls ../openwiz_0.1.0-1_*.deb
```

Si `cargo`/`rustc` vienen de rustup en vez de apt, `dpkg-buildpackage` no
encontrará esos paquetes instalados y abortará en el chequeo de
Build-Depends; en ese caso agregá `-d` (como hace CI).

`rules` compila con `cargo build --release --locked` e instala a mano el
binario, `openwiz-bg.sh`, `install-sway.sh` y `docs/PACKAGING.md`. El paquete
declara `Depends: ${shlibs:Depends}, ${misc:Depends}` porque el binario enlaza
dinámicamente contra la libc del sistema. `debian/copyright` es DEP-5 con la
licencia MIT.

### Sin red más allá de crates.io

`cargo build --release --locked` descarga crates de crates.io si no están en
el cache. En un entorno sin red, usá un `CARGO_HOME` ya poblado o vendorizá:

```sh
cargo vendor vendor/
mkdir -p .cargo
cat > .cargo/config.toml <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
EOF
```

En ese caso, agregá `vendor/` y `.cargo/` al árbol que construye
`dpkg-buildpackage` (o copialos al `debian/` temporal correspondiente). No los
commitees si preferís mantener el repo liviano. El job `deb` de CI descarga
los crates en el runner, así que no necesita vendoring.

## CI y releases (GitHub Actions)

Los workflows viven en `.github/workflows/`.

### `ci.yml`

Se ejecuta en cada push y pull request, con toolchain stable y cache de
`~/.cargo` y `target` vía `actions/cache`:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
```

Permisos: solo lectura (`contents: read`).

### `release.yml`

Se dispara con tags `v*` y tiene tres jobs:

1. `build`: matriz `x86_64`/`aarch64` sobre `*-unknown-linux-musl`.
   `x86_64` compila con `cargo` nativo y `musl-tools`; `aarch64` usa `cross`
   (Docker en el runner). Genera `openwiz_linux_<arch>.tar.gz` con `openwiz`,
   `openwiz-bg.sh`, `install-sway.sh` y `LICENSE` en la raíz del tarball.
2. `deb`: copia `packaging/debian` a `debian/` y ejecuta
   `dpkg-buildpackage -us -uc -b -d`; sube el `.deb` como artefacto. `-d`
   omite el chequeo de Build-Depends porque `cargo`/`rustc` provienen del
   toolchain rustup del runner, no de paquetes apt.
3. `release`: descarga los artefactos, calcula `SHA256SUMS` sobre los tarballs
   y publica tarballs, `.deb` y checksums con `softprops/action-gh-release`
   usando `GITHUB_TOKEN`. Solo este job declara `permissions: contents: write`.

No se necesitan secretos adicionales.

## Tag, Manifest y checksums

Procedimiento para el primer release (y los siguientes):

1. `scripts/bump-version.sh` deja `Cargo.toml`, el ebuild y los PKGBUILD en la
   misma versión. Revisá el `git diff` y commiteá.
2. Creá y subí el tag (el push dispara `release.yml`):

   ```sh
   git tag -a v0.1.0 -m "openwiz 0.1.0"
   git push origin v0.1.0
   ```

3. El release está publicado: calculá los hashes reales (desde `SHA256SUMS` o
   con `sha256sum openwiz_linux_*.tar.gz` sobre los assets descargados) y
   reemplazá los `SKIP`:
   - `packaging/arch/PKGBUILD`: SHA-256 del tarball del tag
     (`archive/refs/tags/v0.1.0.tar.gz`).
   - `packaging/arch/openwiz-bin/PKGBUILD`: SHA-256 de cada tarball del
     release (mismos valores que `SHA256SUMS`).
4. Regenerá el `Manifest` de Gentoo (ver [Manifest](#manifest)) y el
   `.SRCINFO` de Arch con `packaging/arch/scripts/gen-srcinfo.sh`.
5. Recién ahí publicá en el AUR o en el overlay. Ningún paquete debe quedar con
   `SKIP` ni con hashes inventados.

Si el release se crea desde `release.yml`, no hace falta subir los assets a
mano.

## Actualizar la versión

`Cargo.toml` es la fuente de verdad. Dos formas:

```sh
# 1) Editar [package] version en Cargo.toml y sincronizar el empaquetado
$EDITOR Cargo.toml
scripts/bump-version.sh

# 2) Que el script actualice Cargo.toml y el empaquetado
scripts/bump-version.sh 0.2.0
```

El script:

- Renombra `openwiz-<vieja>.ebuild` a `openwiz-<nueva>.ebuild` y actualiza
  referencias literales (`v<vieja>`, `PV=`, `MY_PV=`). No toca las líneas
  `CRATES`, donde hay versiones de crates que podrían coincidir.
- Actualiza `pkgver` y reinicia `pkgrel=1` en cualquier `PKGBUILD` del repo.
- Hace backup `.bak` de Cargo.toml, ebuild y PKGBUILD antes de modificarlos.
- Si cambia la versión y existe `Manifest`, lo mueve a `Manifest.bak` y lo
  elimina; hay que regenerarlo después de crear el tag.
- No toca `Cargo.lock`. Si actualizaste `Cargo.toml`, corré `cargo build` (sin
  `--locked`) para que cargo regenere el lock, y después verificá con
  `cargo build --release --locked`.
- No toca `packaging/debian/changelog`: agregá la entrada a mano o con `dch`
  (`dch -v 0.2.0-1`), y ajustá la fecha antes de taggear.

## Validaciones

```sh
sh -n install.sh
sh -n scripts/gen-gentoo-crates.sh
sh -n scripts/bump-version.sh
sh -n packaging/arch/scripts/gen-srcinfo.sh
bash -n packaging/arch/PKGBUILD
bash -n packaging/arch/openwiz-bin/PKGBUILD
bash -n packaging/gentoo/app-misc/openwiz/openwiz-0.1.1.ebuild
make -n -f packaging/debian/rules override_dh_auto_build
cargo build --release --locked
```

Los YAML se pueden validar con PyYAML (o `yamllint` si está instalado):

```sh
python3 -c 'import sys, yaml; [yaml.safe_load(open(p)) for p in sys.argv[1:]]' \
  .github/workflows/ci.yml .github/workflows/release.yml
```

Prueba del instalador sin tocar el sistema:

```sh
FROM_SOURCE=1 NO_SUDO=1 sh install.sh \
  --prefix /tmp/openwiz-test --no-color
```
