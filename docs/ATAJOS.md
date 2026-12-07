# Atajos

Tres capas distintas: la TUI, la lista cerrada de `openwiz key` y la capa de Sway.
Ninguna tecla de acá es inventada: sale de `src/tui/keys.rs`, de los subcomandos
del binario o de `scripts/install-sway.sh`.

## 1. TUI

La TUI tiene un modo por contexto (`UiMode` en `src/tui/keys.rs`). Las teclas de
cada modo no se pisan con las de otro: en el filtro, `q` escribe `q`, no sale.

### Global

| Tecla | Acción |
|---|---|
| `Ctrl+C` | Sale de la TUI desde cualquier modo |

`Ctrl+C` se evalúa antes del modo, así que funciona incluso con un modal abierto.

### Lista (modo normal)

| Tecla | Acción |
|---|---|
| `q` | Sale |
| `j` / `↓` | Baja |
| `k` / `↑` | Sube |
| `Home` / `End` | Primera / última luz |
| `Tab` / `Shift+Tab` | Cambia el foco de panel |

### Alcance

| Tecla | Acción |
|---|---|
| `g` | Rota el objetivo entre las luces |
| `a` | Apunta a todas |

### Control

| Tecla | Acción |
|---|---|
| `Espacio` | Prende / apaga el objetivo |
| `←` / `→` | Baja / sube brillo |
| `c` | Abre el editor de color |
| `t` | Entra al modo temperatura |
| `s` | Abre la grilla de escenas |
| `1`..`9` | Aplica el preset correspondiente |
| `f` | Flash |
| `l` | Muestra / oculta el log |
| `h` | Oculta la luz de la lista |
| `r` | Renombra la luz |
| `/` | Abre el filtro |
| `d` | Abre el descubrimiento |
| `?` | Ayuda |

`Esc` en modo normal no hace nada.

### Editor de color

| Tecla | Acción |
|---|---|
| `h` / `←` | Baja el canal actual de a 1 (`Shift`: de a 10) |
| `l` / `→` | Sube el canal actual de a 1 (`Shift`: de a 10) |
| `j` / `↓` | Siguiente canal |
| `k` / `↑` | Canal anterior |
| `r` | Resetea el color |
| `Enter` | Confirma |
| `Esc` | Cancela |

### Temperatura

| Tecla | Acción |
|---|---|
| `←` | Baja 100 K (`Shift`: 500 K) |
| `→` | Sube 100 K (`Shift`: 500 K) |
| `Esc` | Sale del modo |

### Escenas

| Tecla | Acción |
|---|---|
| `h` / `←` | Una escena a la izquierda |
| `l` / `→` | Una escena a la derecha |
| `j` / `↓` | Una fila abajo |
| `k` / `↑` | Una fila arriba |
| `Enter` | Aplica |
| `Esc` | Cancela |

La grilla es 8×4 sobre las escenas 1..32.

### Rename

| Tecla | Acción |
|---|---|
| Caracteres | Se agregan al nombre |
| `Backspace` | Borra |
| `Enter` | Confirma |
| `Esc` | Cancela |

### Filtro

| Tecla | Acción |
|---|---|
| Caracteres | Se agregan al filtro |
| `Backspace` | Borra |
| `Enter` | Aplica |
| `Esc` | Cancela |

### Descubrimiento

| Tecla | Acción |
|---|---|
| `j` / `↓` | Baja |
| `k` / `↑` | Sube |
| `a` | Agrega la seleccionada |
| `A` | Agrega todas |
| `Enter` | Confirma |
| `Esc` | Cancela |

### Ayuda

| Tecla | Acción |
|---|---|
| `?` o `Esc` | Cierra la ayuda |

## 2. CLI: `openwiz key`

Lista cerrada. Si no está acá, no existe:

| Key | Efecto |
|---|---|
| `on` | Prende |
| `off` | Apaga |
| `toggle` | Invierte |
| `dim+` | Sube brillo |
| `dim-` | Baja brillo |
| `temp+` | Sube temperatura |
| `temp-` | Baja temperatura |
| `flash` | Flash |
| `preset:1`..`preset:9` | Aplica el preset N |

Nada de `next`, `prev`, `set` ni colores sueltos: para eso están los otros
subcomandos (`color`, `temp`, `scene`, `dim`).

## 3. Capa de Sway

Instalada el 2026-12-06. Vive en la capa **Super+Alt**, delimitada con marcadores en
la config para poder sacarla sin tocar el resto.

| Atajo | Ejecuta |
|---|---|
| `Super+Alt+1`..`9` | `key preset:1` .. `key preset:9` |
| `Super+Alt+0` | `temp 4000` (blanco neutro) |
| `Super+Alt+t` | `key toggle` |
| `Super+Alt+o` | `off` (apaga directo) |
| `Super+Alt+f` | `key flash` |
| `Super+Alt+Return` | Abre la TUI en `foot` |
| `Super+Alt+rueda arriba` | `dim +2` |
| `Super+Alt+rueda abajo` | `dim -2` |

`t` alterna el estado (prende si está apagada, apaga si está prendida); `o` apaga
directo, sin alternar.

### Por qué Super+Alt y no Alt

`Alt+1`..`Alt+0` ya están tomados: son los workspaces 11 a 20. Si la capa fuera
`Alt+1`, cada preset te cambiaría de escritorio. Con `Super+Alt` no se pisa nada y
sigue siendo un combo de una mano.

### Por qué la rueda usa `dim` y no `key`

`openwiz key` coalesce los envíos en una ventana de 200 ms: dos muescas seguidas
pueden quedar en una sola. `dim` no pasa por esa lógica y manda cada paso. Por eso
la rueda mueve de a 2 puntos con `dim ±2` y no con `key dim+`/`dim-`.

### Por qué `--whole-window`

`bindsym --whole-window $mod+$alt+button4 ...` es obligatorio. Sin ese flag, Sway
solo recibe la rueda cuando el puntero está sobre el borde o el fondo de la
ventana; con el puntero sobre el contenido (terminal, navegador) el binding no
dispara. `--whole-window` hace que el atajo funcione en toda la superficie.

## 4. Instalación y rollback

Todo con `scripts/install-sway.sh`:

| Uso | Qué hace |
|---|---|
| `scripts/install-sway.sh` | Backup de la config, inserta o reemplaza el bloque, valida y recarga |
| `scripts/install-sway.sh --dry-run` | Muestra qué haría, sin escribir |
| `scripts/install-sway.sh --remove` | Saca el bloque de la config |
| `sway --validate -c <config>` | Valida antes de aplicar (lo corre el script) |
| `swaymsg reload` | Recarga la config viva |

El bloque está delimitado por marcadores, así que reinstalar reemplaza lo anterior
en lugar de duplicarlo, y `--remove` borra solo ese tramo.

## 5. Watcher en segundo plano

`openwiz-bg.sh` lanza **solo** `openwiz watch` (notificaciones críticas). El sync
con el teclado ya no se inicia automáticamente: quedó como comando manual opt-in
(`openwiz sync`) y no está expuesto en la TUI ni en rolight.

El arranque del watcher está **comentado** hasta habilitarlo: no se ejecuta solo al
entrar a la sesión. Para activarlo, descomentá el bloque correspondiente en la
config de Sway (el que llama a `scripts/openwiz-bg.sh`) y recargá con
`swaymsg reload`. También se puede lanzar a mano:

```sh
scripts/openwiz-bg.sh
```

Mientras esté comentado, el watcher y las actualizaciones en segundo plano no
corren; la TUI y los atajos funcionan igual, pero contra el último estado leído.
El sync, si se quiere, se corre a mano con `openwiz sync`.
