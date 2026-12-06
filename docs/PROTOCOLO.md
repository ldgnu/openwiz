# Protocolo WiZ — notas verificadas

Todo lo de acá salió de hablar con el foco real y de leer `src/proto.rs`, `src/scenes.rs`
y `src/net.rs`. Si un campo no aparece, es porque el firmware no lo devuelve o el
cliente no lo usa; no hay relleno.

Última verificación: 2026-12-06.

## 1. El equipo con el que se probó

| Dato | Valor |
|---|---|
| IP | `192.168.100.12` |
| MAC | `a8bb50fa61f0` |
| `moduleName` | `ESP01_SHRGB1C_31` |
| `fwVersion` | `1.35.0` |
| `rgn` | `eu` |
| `cctRange` | `[2200, 2700, 6500, 6500]` |
| `dimming` | `0..100` |

El `cctRange` viene con cuatro valores: `[min, min2, max, max2]`. El cliente usa
el primero y el tercero (`2200..6500`); ver `ModelConfig::cct_bounds()` en
`src/proto.rs`.

## 2. Transporte

- UDP al puerto **38899**.
- Payload JSON en UTF-8, sin framing ni longitud: un datagrama = un mensaje.
- Sin autenticación, sin pairing, sin handshake. Se manda y se escucha.
- Cada request abre su propio socket (`UdpClient::request`), con read timeout.

### Envoltorio

Request:

```json
{"method": "<metodo>", "params": { ... }}
```

Response OK:

```json
{"method": "<metodo>", "env": "pro", "result": { ... }}
```

Response con error:

```json
{"method": "<metodo>", "error": {"code": -32601, "message": "Method not found"}}
```

`parse_response` exige que el `method` de la respuesta coincida con el pedido; si
no, es error de protocolo. También es error que falte `result` o que el cuerpo no
sea JSON.

### Ejemplo real (recortado)

```json
// →
{"method":"getPilot","params":{}}

// ←
{"method":"getPilot","env":"pro","result":{
  "mac":"a8bb50fa61f0","rssi":-48,"state":true,
  "dimming":40,"temp":2700,"sceneId":0,"c":128,"w":128
}}
```

Los valores de estado (`rssi`, `dimming`, etc.) cambian según el momento; la forma
del sobre y el `mac` son los del equipo de prueba.

## 3. Métodos usados

| Método | Params | Campos que se leen |
|---|---|---|
| `getPilot` | `{}` | `mac`, `rssi`, `state`, `dimming`, `temp`, `r`, `g`, `b`, `sceneId`, `c`, `w` |
| `getSystemConfig` | `{}` | `mac`, `moduleName`, `fwVersion`, `homeId`, `roomId`, `rgn`, `groupId` |
| `getModelConfig` | `{}` | `cctRange`, `pwmFreq`, `pwmRange` |
| `getUserConfig` | `{}` | se pide tal cual; el cliente no modela sus campos |
| `setPilot` | ver abajo | `success` |

`Pilot` tiene todos los campos opcionales salvo `mac`, `rssi` y `state`, porque
distintos firmwares omiten cosas. `rgb()` devuelve `Some` solo si vinieron los
tres canales.

### `setPilot`

Campos que el cliente puede mandar (los `None` no se serializan):

| Campo | Tipo | Nota |
|---|---|---|
| `state` | bool | encendido/apagado |
| `dimming` | 0..100 | brillo |
| `temp` | kelvin | blanco cálido/frío |
| `r` `g` `b` | 0..255 | color |
| `sceneId` | u32 | escena; `0` = manual |
| `speed` | u8 | velocidad de escena dinámica |

Respuesta esperada:

```json
{"method":"setPilot","env":"pro","result":{"success":true}}
```

El cliente **exige** `result.success == true`. Si falta o es `false`, devuelve
error de protocolo. No alcanza con que el datagrama haya llegado.

### Semántica observada

- Al mandar `r`/`g`/`b`, el `temp` desaparece del estado y `sceneId` pasa a `0`.
- Al mandar `temp`, desaparecen `r`/`g`/`b`.
- `sceneId: 0` significa "sin escena", o sea control manual.
- Mandar solo `state` o `dimming` no pisa el modo de color actual.

## 4. Discovery

1. Broadcast a `255.255.255.255:38899`.
2. Broadcast dirigido a la `/24` calculada desde la IP local de la interfaz.
3. `--subnet CIDR` permite fijar la red a mano.
4. Se escucha alrededor de **2,5 s** juntando respuestas.
5. Se deduplica por MAC: si dos respuestas traen la misma MAC, queda una.
6. Se hace un probe unicast al `last_ip` recordado, para no depender del broadcast.

Cualquiera en la LAN puede contestar un discovery: no hay firma ni verificación de
origen. El `mac` es el único identificador estable que se usa para deduplicar.

## 5. Timeouts y reintentos

| Uso | Timeout | Intentos | Backoff |
|---|---|---|---|
| Operación normal | 1 s | 3 | 150 ms |
| Lectura de estado en `list` | 300 ms | 1 | — |
| Acciones relativas (`dim+`, `temp+`, etc.) | — | 1 envío | — |

Las acciones relativas usan `set_pilot_once` a propósito: si se reintentara un
`dim+`, se sumaría el paso dos veces. Mejor perder una muesca que duplicar el
cambio.

## 6. Escenas

La tabla está en `src/scenes.rs`. `SCENES` tiene 32 entradas y es la grilla 8×4 de
la TUI. `EXTRA_SCENES` tiene las que el CLI acepta por ID/nombre pero no entran en
la grilla.

| ID | Nombre | ID | Nombre |
|---:|---|---:|---|
| 1 | Ocean | 17 | True colors |
| 2 | Romance | 18 | TV time |
| 3 | Sunset | 19 | Plantgrowth |
| 4 | Party | 20 | Spring |
| 5 | Fireplace | 21 | Summer |
| 6 | Cozy | 22 | Fall |
| 7 | Forest | 23 | Deep dive |
| 8 | Pastel colors | 24 | Jungle |
| 9 | Wake-up | 25 | Mojito |
| 10 | Bedtime | 26 | Club |
| 11 | Warm white | 27 | Christmas |
| 12 | Daylight | 28 | Halloween |
| 13 | Cool white | 29 | Candlelight |
| 14 | Night light | 30 | Golden white |
| 15 | Focus | 31 | Pulse |
| 16 | Relax | 32 | Steampunk |

Extras:

| ID | Nombre |
|---:|---|
| 33 | Diwali |
| 34 | White |
| 35 | Alarm |
| 36 | Snowy sky |
| 40 | Dim-to-warm |
| 1000 | Rhythm |

`scene next` / `scene prev` recorren **1..32**, o sea la grilla, y dan la vuelta.
Los extras se piden por ID o por nombre, no entran en el ciclo.

## 7. Limitaciones

- La LAN no tiene autenticación: cualquier host puede mandar `setPilot` al foco.
- Cualquiera puede responder un discovery; el dedupe por MAC no prueba identidad.
- No hay forma de leer el nombre de la escena activa: `getPilot` solo da `sceneId`.
- `speed` no está verificado en todas las escenas; puede ser ignorado según el modo.
- `getUserConfig` se pide pero el cliente no interpreta sus campos.
- El estado que se muestra es el último leído, no un push del equipo.

## 8. Cómo re-verificar

```sh
openwiz discover --json      # quién contesta y con qué MAC
openwiz list --json          # estado leído (300 ms, 1 intento)
openwiz color                # setPilot RGB; mirar que temp desaparezca
openwiz temp 2700            # setPilot temp; mirar que r/g/b desaparezcan
openwiz scene 5              # setPilot sceneId; después getPilot para confirmar
```

Para chequear el contrato de `setPilot`, cualquier respuesta que no traiga
`"success":true` tiene que hacer fallar el comando. Si no falla, el parseo está
laxo.
