# Estado de openwiz

Fecha: 2026-12-06 · Versión: 0.1.2 · Licencia: MIT

## Resumen

El core, la TUI, las alertas y el sync están implementados y cubiertos por 174
tests. En esta máquina el binario quedó instalado en `~/.local/bin/openwiz` y el
bloque de Sway está instalado y validado. El release `v0.1.0` está publicado y
verificado. Falta publicar en AUR y en el overlay de Gentoo, cerrar documentación
y reactivar el watcher y el sync en segundo plano, que quedaron comentados a
pedido del dueño hasta el día siguiente.

## Hitos

| Hito | Alcance | Estado | Notas |
| --- | --- | --- | --- |
| M1 | Core: cliente UDP, configuración, CLI base, exit codes | Aprobado por review | 114 tests de librería. |
| M2 | TUI | Completo | Navegación, control, descubrimiento y renombrado. |
| M3 | Alertas, D-Bus y sync con openaula | Completo | Snapshot/restore, debounce, anti-eco. |
| M4 | TUI final | Completo | Presets, filtro, log y atajos definitivos. |
| M5 | Integración con Sway | Instalado en esta máquina | Script listo y bloque validado; watcher/sync comentados. |
| M6 | Packaging | Release publicado | `v0.1.0` con tarballs, `.deb` y `SHA256SUMS`; `install.sh` verificado contra el release. AUR y overlay de Gentoo pendientes. |
| M7 | rolight | Parcial | Acciones v1 en `local.py`, validadas; v2 con modo dedicado pendiente. |

## Verificación

- 179 tests: 120 de librería, 5 de alertas, 10 de engine y 44 de integración.
- Binario 0.1.2 instalado en `~/.local/bin/openwiz`.
- Bloque de Sway instalado y validado en esta máquina.
- `openwiz-bg.sh` e `install-sway.sh` instalados por `install.sh`/Makefile.
- Release `v0.1.0` publicado en GitHub con `openwiz_linux_x86_64.tar.gz`,
  `openwiz_linux_aarch64.tar.gz`, `openwiz_0.1.0-1_amd64.deb` y `SHA256SUMS`.
- CI de `main` verde (fmt, clippy, test, build) y workflow Release verde
  (tres jobs y publicación).
- `install.sh` probado contra el release real: descargó, verificó checksum,
  instaló en un prefijo temporal y `openwiz --version` devolvió `0.1.0`.
- Watcher y sync en background desactivados temporalmente (comentados).

## Deuda conocida

| Deuda | Severidad | Qué falta para cerrarla |
| --- | --- | --- |
| Latencia de fallo de `key` | Media | En hardware real no se garantiza fallo en menos de 300 ms; medir, ajustar timeout/reintentos y documentar el límite. |
| Discovery limitado a /24 | Media | Soportar CIDR arbitrarios o recorrer varias interfaces/subredes sin asumir /24. |
| Sync por luz | Media | La tecla `y` y el modo actual sincronizan el conjunto; falta estado y anti-eco por luz. |
| Publicar en AUR y overlay de Gentoo | Alta | Generar `Manifest` de Gentoo y `.SRCINFO` de Arch, reemplazar los `SKIP` de los PKGBUILD por los hashes reales y publicar (requiere hashes reales y cuenta). |
| Documentación de protocolo y guías | Media | Documentar protocolo UDP, atajos, integración con openaula, bloque de Sway y rol de rolight. |
| rolight v2 | Media | Sacar las acciones de `local.py` a un modo dedicado y estabilizar su interfaz. |
| `lights hide/unhide` por CLI | Baja | Exponer en CLI lo que la TUI ya hace con `h`. |
| `status`, `serve` (HTTP), `config`, `wal` | Baja | Definir si entran en v1 o v2; hoy no existen y no se documentan como disponibles. |
| Watcher/sync en background | Operativa | Reactivar y validar al día siguiente; se activa con `scripts/install-sway.sh --with-bg`. |

## Riesgos y notas

- `install.sh` descarga el release `v0.1.0` y verifica `SHA256SUMS`; ese camino
  ya fue probado contra el release real. `--from-source` sigue disponible para
  compilar desde el checkout.
- Las alertas dependen de `dbus-monitor` y, para el teclado, de `openaula`; si
  faltan, el comando termina con exit 6.
- El sync depende de `~/.config/openaula/state.json` (o
  `OPENWIZ_OPENAULA_STATE`); si openaula no escribe ese archivo, no hay nada que
  sincronizar.
- El lock compartido puede devolver exit 3 si queda una instancia viva.
