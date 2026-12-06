//! Cliente UDP del protocolo WiZ.
//!
//! Cada request usa su propio socket con timeout de 1 segundo y hasta 3
//! reintentos. Las respuestas se validan contra el envelope
//! `{"method":..., "result":...}` / `{"method":..., "error":...}`.

use std::{
    fmt, io,
    net::{IpAddr, SocketAddr, UdpSocket},
    time::Duration,
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub const PORT: u16 = 38899;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(1);
pub const DEFAULT_RETRIES: u32 = 3;
pub const DEFAULT_BACKOFF: Duration = Duration::from_millis(150);
const MAX_DATAGRAM: usize = 64 * 1024;

/// Errores del protocolo WiZ.
#[derive(Debug)]
pub enum ProtoError {
    /// No llegó ninguna respuesta dentro del timeout.
    Timeout { addr: SocketAddr, attempts: u32 },
    /// El socket no pudo enviar/recibir (host inalcanzable, red caída...).
    Unreachable {
        addr: SocketAddr,
        attempts: u32,
        source: io::Error,
    },
    /// La respuesta no tiene el envelope esperado.
    Protocol { addr: SocketAddr, message: String },
    /// El dispositivo respondió con `error`.
    Api {
        addr: SocketAddr,
        code: i64,
        message: Option<String>,
    },
    /// `setPilot` respondió `success != true`.
    Rejected { addr: SocketAddr, message: String },
}

impl ProtoError {
    /// Código de salida sugerido para la CLI.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Timeout { .. } | Self::Unreachable { .. } => 4,
            Self::Protocol { .. } | Self::Api { .. } | Self::Rejected { .. } => 1,
        }
    }
}

impl fmt::Display for ProtoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout { addr, attempts } => write!(
                f,
                "timeout hablando con {addr} después de {attempts} intento(s)"
            ),
            Self::Unreachable {
                addr,
                attempts,
                source,
            } => write!(
                f,
                "no se pudo alcanzar {addr} después de {attempts} intento(s): {source}"
            ),
            Self::Protocol { addr, message } => {
                write!(f, "respuesta inválida de {addr}: {message}")
            }
            Self::Api {
                addr,
                code,
                message,
            } => match message {
                Some(message) => write!(
                    f,
                    "el dispositivo {addr} devolvió el error {code}: {message}"
                ),
                None => write!(f, "el dispositivo {addr} devolvió el error {code}"),
            },
            Self::Rejected { addr, message } => {
                write!(f, "el dispositivo {addr} rechazó la orden: {message}")
            }
        }
    }
}

impl std::error::Error for ProtoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unreachable { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Resultado de `getPilot`. Todos los campos que el firmware puede omitir son
/// opcionales para tolerar las distintas versiones.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Pilot {
    #[serde(default)]
    pub mac: String,
    #[serde(default)]
    pub rssi: i32,
    #[serde(default)]
    pub state: bool,
    #[serde(default)]
    pub dimming: Option<u8>,
    #[serde(default)]
    pub temp: Option<u16>,
    #[serde(default)]
    pub r: Option<u8>,
    #[serde(default)]
    pub g: Option<u8>,
    #[serde(default)]
    pub b: Option<u8>,
    #[serde(rename = "sceneId", default)]
    pub scene_id: Option<u32>,
    #[serde(default)]
    pub c: Option<u8>,
    #[serde(default)]
    pub w: Option<u8>,
}

impl Pilot {
    /// Color RGB si el firmware lo informa.
    pub fn rgb(&self) -> Option<(u8, u8, u8)> {
        match (self.r, self.g, self.b) {
            (Some(r), Some(g), Some(b)) => Some((r, g, b)),
            _ => None,
        }
    }
}

/// Configuración de sistema de la luz.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemConfig {
    #[serde(default)]
    pub mac: String,
    #[serde(default)]
    pub module_name: String,
    #[serde(default)]
    pub fw_version: String,
    #[serde(default)]
    pub home_id: Value,
    #[serde(default)]
    pub room_id: Value,
    #[serde(default)]
    pub rgn: String,
    #[serde(default)]
    pub group_id: Value,
}

/// Configuración del modelo. `cctRange` viene como
/// `[min, min2, max, max2]` en el firmware 1.35.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelConfig {
    #[serde(default)]
    pub cct_range: Option<Vec<u16>>,
    #[serde(default)]
    pub pwm_freq: Option<u32>,
    #[serde(default)]
    pub pwm_range: Option<Vec<u16>>,
}

impl ModelConfig {
    /// Rango de temperatura de color en kelvin.
    pub fn cct_bounds(&self) -> Option<(u16, u16)> {
        let range = self.cct_range.as_ref()?;
        match range.as_slice() {
            [min, _, max, ..] if min <= max => Some((*min, *max)),
            [min, max] if min <= max => Some((*min, *max)),
            _ => None,
        }
    }
}

/// Parámetros de `setPilot`. Los campos `None` no se envían.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SetPilotParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dimming: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub g: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub b: Option<u8>,
    #[serde(rename = "sceneId", skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<u8>,
}

#[derive(Debug, Deserialize)]
struct SetPilotResult {
    #[serde(default)]
    success: bool,
}

/// Cliente para una dirección concreta.
#[derive(Debug, Clone)]
pub struct UdpClient {
    addr: SocketAddr,
    timeout: Duration,
    retries: u32,
    backoff: Duration,
}

impl UdpClient {
    /// Cliente con los valores por defecto (puerto 38899, 1 s, 3 reintentos).
    pub fn new(ip: IpAddr) -> Self {
        Self::with_options(SocketAddr::new(ip, PORT), DEFAULT_TIMEOUT, DEFAULT_RETRIES)
    }

    /// Cliente con dirección y timeout/reintentos explícitos (tests).
    pub fn with_options(addr: SocketAddr, timeout: Duration, retries: u32) -> Self {
        Self {
            addr,
            timeout,
            retries,
            backoff: DEFAULT_BACKOFF,
        }
    }

    /// Cambia el backoff entre reintentos (tests).
    pub fn with_backoff(mut self, backoff: Duration) -> Self {
        self.backoff = backoff;
        self
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Envía un método y deserializa `result`.
    pub fn request<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T, ProtoError> {
        let payload = build_request(method, params);
        let attempts = self.retries.saturating_add(1);
        let mut last_error = None;

        for attempt in 0..attempts {
            match self.exchange(&payload) {
                Ok(bytes) => return parse_response(&bytes, method, self.addr),
                Err(ProtoError::Timeout { .. }) => {
                    last_error = Some(ProtoError::Timeout {
                        addr: self.addr,
                        attempts: attempt + 1,
                    });
                    if attempt + 1 < attempts {
                        std::thread::sleep(self.backoff);
                    }
                }
                Err(ProtoError::Unreachable { source, .. }) => {
                    last_error = Some(ProtoError::Unreachable {
                        addr: self.addr,
                        attempts: attempt + 1,
                        source,
                    });
                    if attempt + 1 < attempts {
                        std::thread::sleep(self.backoff);
                    }
                }
                Err(error) => return Err(error),
            }
        }

        Err(last_error.expect("siempre hay al menos un intento"))
    }

    fn exchange(&self, payload: &[u8]) -> Result<Vec<u8>, ProtoError> {
        let socket = UdpSocket::bind(("0.0.0.0", 0)).map_err(|source| ProtoError::Unreachable {
            addr: self.addr,
            attempts: 1,
            source,
        })?;
        socket
            .set_read_timeout(Some(self.timeout))
            .map_err(|source| ProtoError::Unreachable {
                addr: self.addr,
                attempts: 1,
                source,
            })?;
        socket
            .connect(self.addr)
            .map_err(|source| ProtoError::Unreachable {
                addr: self.addr,
                attempts: 1,
                source,
            })?;
        socket
            .send(payload)
            .map_err(|source| ProtoError::Unreachable {
                addr: self.addr,
                attempts: 1,
                source,
            })?;

        let mut buffer = vec![0_u8; MAX_DATAGRAM];
        match socket.recv(&mut buffer) {
            Ok(size) => {
                buffer.truncate(size);
                Ok(buffer)
            }
            Err(source) if is_timeout(&source) => Err(ProtoError::Timeout {
                addr: self.addr,
                attempts: 1,
            }),
            Err(source) => Err(ProtoError::Unreachable {
                addr: self.addr,
                attempts: 1,
                source,
            }),
        }
    }

    pub fn get_pilot(&self) -> Result<Pilot, ProtoError> {
        self.request("getPilot", json!({}))
    }

    pub fn get_system_config(&self) -> Result<SystemConfig, ProtoError> {
        self.request("getSystemConfig", json!({}))
    }

    pub fn get_model_config(&self) -> Result<ModelConfig, ProtoError> {
        self.request("getModelConfig", json!({}))
    }

    /// Envía `setPilot` y exige `result.success == true`.
    pub fn set_pilot(&self, params: &SetPilotParams) -> Result<(), ProtoError> {
        let value = serde_json::to_value(params).map_err(|error| ProtoError::Protocol {
            addr: self.addr,
            message: format!("no se pudieron serializar los parámetros: {error}"),
        })?;
        let result: SetPilotResult = self.request("setPilot", value)?;
        if result.success {
            Ok(())
        } else {
            Err(ProtoError::Rejected {
                addr: self.addr,
                message: "success=false".to_string(),
            })
        }
    }

    /// `setPilot` con un único intento de envío.
    ///
    /// Es obligatorio para mutaciones relativas o de estado: si se pierde la
    /// respuesta no se puede distinguir si la orden se aplicó, así que nunca se
    /// debe reenviar automáticamente.
    pub fn set_pilot_once(&self, params: &SetPilotParams) -> Result<(), ProtoError> {
        let once = Self {
            retries: 0,
            ..self.clone()
        };
        once.set_pilot(params)
    }
}

fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// Serializa `{"method":..., "params":...}`.
pub fn build_request(method: &str, params: Value) -> Vec<u8> {
    json!({ "method": method, "params": params })
        .to_string()
        .into_bytes()
}

/// Valida el envelope y deserializa `result`.
pub fn parse_response<T: DeserializeOwned>(
    bytes: &[u8],
    expected_method: &str,
    addr: SocketAddr,
) -> Result<T, ProtoError> {
    let value: Value = serde_json::from_slice(bytes).map_err(|error| ProtoError::Protocol {
        addr,
        message: format!("JSON inválido: {error}"),
    })?;
    let object = value.as_object().ok_or_else(|| ProtoError::Protocol {
        addr,
        message: "la respuesta no es un objeto JSON".to_string(),
    })?;

    if let Some(method) = object.get("method") {
        match method.as_str() {
            Some(method) if method == expected_method => {}
            Some(method) => {
                return Err(ProtoError::Protocol {
                    addr,
                    message: format!(
                        "método inesperado: se pidió {expected_method} y llegó {method}"
                    ),
                });
            }
            None => {
                return Err(ProtoError::Protocol {
                    addr,
                    message: "el campo method no es un string".to_string(),
                });
            }
        }
    }

    if let Some(error) = object.get("error") {
        let code =
            error
                .get("code")
                .and_then(Value::as_i64)
                .ok_or_else(|| ProtoError::Protocol {
                    addr,
                    message: "el campo error no contiene un code numérico".to_string(),
                })?;
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string);
        return Err(ProtoError::Api {
            addr,
            code,
            message,
        });
    }

    let result = object.get("result").ok_or_else(|| ProtoError::Protocol {
        addr,
        message: "la respuesta no tiene result".to_string(),
    })?;
    serde_json::from_value(result.clone()).map_err(|error| ProtoError::Protocol {
        addr,
        message: format!("result inválido: {error}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr() -> SocketAddr {
        "192.0.2.1:38899".parse().unwrap()
    }

    #[test]
    fn envelope_ok() {
        let pilot: Pilot = parse_response(
            br#"{"method":"getPilot","env":"pro","result":{"mac":"a8bb50fa61f0","state":true,"dimming":40}}"#,
            "getPilot",
            addr(),
        )
        .unwrap();
        assert_eq!(pilot.mac, "a8bb50fa61f0");
        assert!(pilot.state);
        assert_eq!(pilot.dimming, Some(40));
    }

    #[test]
    fn envelope_error_has_code() {
        let error = parse_response::<Pilot>(
            br#"{"method":"getPilot","error":{"code":-32601,"message":"Method not found"}}"#,
            "getPilot",
            addr(),
        )
        .unwrap_err();
        match error {
            ProtoError::Api { code, .. } => assert_eq!(code, -32601),
            other => panic!("error inesperado: {other:?}"),
        }
    }

    #[test]
    fn envelope_wrong_method_is_protocol() {
        let error =
            parse_response::<Pilot>(br#"{"method":"setPilot","result":{}}"#, "getPilot", addr())
                .unwrap_err();
        assert!(matches!(error, ProtoError::Protocol { .. }));
    }

    #[test]
    fn malformed_json_is_protocol() {
        let error = parse_response::<Pilot>(b"no soy json", "getPilot", addr()).unwrap_err();
        assert!(matches!(error, ProtoError::Protocol { .. }));
    }

    #[test]
    fn missing_result_is_protocol() {
        let error =
            parse_response::<Pilot>(br#"{"method":"getPilot","env":"pro"}"#, "getPilot", addr())
                .unwrap_err();
        assert!(matches!(error, ProtoError::Protocol { .. }));
    }

    #[test]
    fn cct_range_uses_first_and_third_values() {
        let model = ModelConfig {
            cct_range: Some(vec![2200, 2700, 6500, 6500]),
            ..Default::default()
        };
        assert_eq!(model.cct_bounds(), Some((2200, 6500)));
    }

    #[test]
    fn set_pilot_params_skip_none() {
        let params = SetPilotParams {
            state: Some(true),
            dimming: Some(40),
            ..Default::default()
        };
        let value = serde_json::to_value(params).unwrap();
        assert_eq!(value, json!({"state": true, "dimming": 40}));
    }
}
