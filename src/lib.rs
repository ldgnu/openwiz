//! openwiz: control de luces WiZ por UDP.
//!
//! La biblioteca existe para poder probar el cliente de protocolo, el store y
//! la resolución de targets sin lanzar el binario.

pub mod alerts;
pub mod cli;
pub mod dbus;
pub mod discovery;
pub mod engine;
pub mod keyboard;
pub mod lock;
pub mod proto;
pub mod scenes;
pub mod store;
pub mod sync;
pub mod target;
pub mod tui;

use std::fmt;

/// Error con un código de salida asociado.
///
/// Los comandos devuelven `anyhow::Error`; cuando el error es de este tipo el
/// `main` usa su código en vez del 1 genérico.
#[derive(Debug, Clone)]
pub struct CodedError {
    pub code: i32,
    pub message: String,
}

impl CodedError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for CodedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CodedError {}

/// Construye un `anyhow::Error` que conserva un código de salida.
pub fn coded(code: i32, message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(CodedError::new(code, message))
}

/// Código de salida para un error de la aplicación.
pub fn exit_code(error: &anyhow::Error) -> i32 {
    error
        .downcast_ref::<CodedError>()
        .map(|coded| coded.code)
        .unwrap_or(1)
}
