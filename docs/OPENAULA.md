# openaula — contrato del teclado AULA

Contrato verificado el **2026-12-06** contra el AULA F108 Pro conectado por
dongle 2.4 GHz. openaula es el puente entre openwiz y el teclado; openwiz no
habla el protocolo del teclado, solo lee/escribe `state.json` y ejecuta
`openaula`.

## Estado del dispositivo

`openaula status --json` devuelve, entre otros campos:

| Campo | Tipo | Significado |
|---|---|---|
| `device.connected` | bool | si el teclado está enlazado por el dongle |
| `transport` | string | transporte en uso (`2.4g`, etc.) |
| `writable` | bool | si openaula puede aplicar cambios |
| `settings.lighting.mode` | u8 | modo de iluminación (1 = sólido) |
| `settings.lighting.r/g/b` | u8 | color RGB base |
| `settings.lighting.brightness` | u8 | brillo **0..5** (no porcentaje) |
| `settings.lighting.speed` | u8 | velocidad de efectos |
| `settings.lighting.direction` | u8 | dirección de efectos |
| `settings.lighting.colorful` | bool | efecto multicolor activo |

`settings.lighting` es el bloque que openwiz consume. El resto del JSON
(`device`, `transport`, `writable`) sirve para diagnosticar por qué un apply
no prospera.

## Comandos que usa openwiz

| Comando | Efecto |
|---|---|
| `openaula flash --color R,G,B --duration 150ms` | pulso de color y vuelta al estado previo |
| `openaula light --mode 1 --color R,G,B --brightness 0..5` | deja el teclado en sólido con ese RGB y brillo |

`light` es la vía de escritura de `sync`/`push`; `flash` es la de alertas.
No hay comando de lectura del estado del teclado.

## `state.json`

Ruta por defecto: `~/.config/openaula/state.json`. openaula lo **reescribe en
cada apply**. `lighting` puede venir en la raíz del objeto (formato real de
esta máquina) o anidado bajo `settings`; openwiz acepta las dos formas. El
campo `updated` es un string opaco (timestamp), no se interpreta: solo se
compara por igualdad para descartar reescrituras repetidas.

El teclado es **write-only**: no se puede leer su estado real. Por eso
`state.json` es la fuente de verdad de *lo aplicado*, no de lo que el teclado
muestra en un momento dado. Si alguien tocó el teclado a mano, `state.json`
no se entera hasta el próximo apply.

Ruta alternativa para pruebas: `OPENWIZ_OPENAULA_STATE` (ver más abajo).

## Mapeo a WiZ

`map_to_wiz()` en `src/sync.rs` traduce `Lighting` a un `WizTarget`.

| Entrada openaula | Salida WiZ |
|---|---|
| `brightness == 0` | `state: false` (apagado), sin dimming ni color |
| `brightness 1..5` | `dimming = 20 × brightness` → 20, 40, 60, 80, 100 |
| `mode == 1`, sin efecto | `state: true` + `dimming` + RGB |
| `colorful == true` o `mode == 6` | solo `dimming`; sin RGB |
| efecto + `colorful == "scene_pulse"` | `scene: 31` en vez de RGB |
| otros efectos | RGB base + badge (sin escena) |

Detalle: el dimming se clampea a `5..100`, así que el mínimo encendido es 20 %
y nunca se manda `dimming: 0` con `state: true`. `brightness 0` es la única
forma de apagar.

## Anti-loop

El lazo teclado → WiZ → teclado se corta con `LoopGuard` (ventana de **500 ms**):

1. **Hash de `Lighting`**: `hash_lighting()` hashea los 8 campos del bloque. Si
   el hash coincide con el último aplicado dentro de la ventana, es eco propio
   y se ignora.
2. **`updated` duplicado**: si el string `updated` es igual al último visto, se
   descarta aunque el hash no coincida.
3. **Origen**: `push_once()` registra el hash antes de escribir en el teclado,
   así el rebote que genera openaula no se re-aplica a WiZ.

El reverse (WiZ → teclado) es **opt-in**: `reverse` está apagado por defecto y
solo se dispara ante cambios de usuario, no ante cada poll. Cuando está activo,
solo empuja el primer target y exige que la luz esté en modo RGB; si no hay
color, devuelve `NoColor` y no inventa un RGB.

`watch` hace polling cada 200 ms (sin inotify), espera 120 ms para coalescer
ráfagas y relee el archivo antes de aplicar.

## Supresión de flashes del teclado

`openaula flash` reescribe `state.json` al restaurar el estado previo. Sin
protección, `openwiz sync` interpretaría esa reescritura como un cambio del
usuario y aplicaría al foco el color/brillo del teclado, pisando lo que el
usuario acababa de elegir.

Para evitarlo, `keyboard::flash()` escribe un marcador en
`$XDG_RUNTIME_DIR/openwiz/keyboard-flash` (fallback
`$XDG_CACHE_HOME/openwiz/keyboard-flash`) antes y después de ejecutar
`openaula flash`. `sync watch` ignora los cambios de `state.json` cuyo mtime
esté dentro de una ventana de supresión de **2000 ms** por defecto. El cambio
se marca como visto para no aplicarlo más tarde. `sync --once` / `apply_once`
no se suprimen: son pasadas manuales explícitas.

La ventana es configurable en `WatchOptions.suppression_window` para tests.

## Por qué no `openaula watch --notifications`

Porque produce **doble pulso**: openaula notifica el cambio y openwiz, que ya
filtra urgencia y tiene su propio anti-loop, aplicaría una segunda vez. El
polling de `state.json` + `LoopGuard` alcanza y evita el parpadeo extra.

## Probar sin tocar las luces

Apuntá openwiz a un fixture y corré un solo ciclo:

```sh
OPENWIZ_OPENAULA_STATE=/ruta/fixture/state.json openwiz sync --once
```

Si el sync está deshabilitado en la config y querés forzar la aplicación:

```sh
OPENWIZ_OPENAULA_STATE=/ruta/fixture/state.json openwiz sync --once --force
```

`--force` saltea el `enabled` de la config, pero no saltea el anti-loop. El
fixture tiene la misma forma que `state.json` (con `lighting` en raíz o bajo
`settings`). Con esto validás parseo, mapeo y red sin encender el teclado.
