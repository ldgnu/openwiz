# Estado de openwiz

Fecha: 2026-12-06 · Versión: 0.1.0 · Licencia: MIT

## Resumen

El core, la TUI, las alertas y el sync están implementados y cubiertos por 172
tests. En esta máquina el binario quedó instalado en `~/.local/bin/openwiz` y el
bloque de Sway está instalado y validado. Falta cerrar packaging y documentación,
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
| M6 | Packaging | En progreso | Gentoo e `install.sh`; Arch, Debian y CI pendientes. |
| M7 | rolight | Parcial | Acciones v1 en `local.py`, validadas; v2 con modo dedicado pendiente. |

## Verificación

- 172 tests: 114 de librería, 4 de alertas, 10 de engine y 44 de integración.
- Binario 0.1.0 instalado en `~/.local/bin/openwiz`.
- Bloque de Sway instalado y validado en esta máquina.
- `openwiz-bg.sh` e `install-sway.sh` instalados por `install.sh`/Makefile.
- Watcher y sync en background desactivados temporalmente (comentados).

## Deuda conocida

| Deuda | Severidad | Qué falta para cerrarla |
| --- | --- | --- |
| Latencia de fallo de `key` | Media | En hardware real no se garantiza fallo en menos de 300 ms; medir, ajustar timeout/reintentos y documentar el límite. |
| Discovery limitado a /24 | Media | Soportar CIDR arbitrarios o recorrer varias interfaces/subredes sin asumir /24. |
| Sync por luz | Media | La tecla `y` y el modo actual sincronizan el conjunto; falta estado y anti-eco por luz. |
| Packaging Arch/Debian/CI | Alta | PKGBUILD, `debian/`, workflow de release con artefactos y `SHA256SUMS` para que `install.sh` no caiga siempre a compilar. |
| Documentación de protocolo y guías | Media | Documentar protocolo UDP, atajos, integración con openaula, bloque de Sway y rol de rolight. |
| rolight v2 | Media | Sacar las acciones de `local.py` a un modo dedicado y estabilizar su interfaz. |
| `lights hide/unhide` por CLI | Baja | Exponer en CLI lo que la TUI ya hace con `h`. |
| `status`, `serve` (HTTP), `config`, `wal` | Baja | Definir si entran en v1 o v2; hoy no existen y no se documentan como disponibles. |
| Watcher/sync en background | Operativa | Reactivar y validar al día siguiente, con el bloque de Sway ya probado. |
| Paquetes publicados | Alta | Publicar releases firmados; hoy solo hay instalación desde fuente o `install.sh`. |

## Riesgos y notas

- `install.sh` intenta descargar un release y verificar `SHA256SUMS`; mientras no
  haya releases publicados, el camino real es `--from-source`.
- Las alertas dependen de `dbus-monitor` y, para el teclado, de `openaula`; si
  faltan, el comando termina con exit 6.
- El sync depende de `~/.config/openaula/state.json` (o
  `OPENWIZ_OPENAULA_STATE`); si openaula no escribe ese archivo, no hay nada que
  sincronizar.
- El lock compartido puede devolver exit 3 si queda una instancia viva.
