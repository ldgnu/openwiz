//! Integración mínima con `openaula`.

use std::{
    env,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde::Deserialize;

pub const FLASH_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Deserialize)]
pub struct KeyboardStatus {
    pub available: bool,
    pub connected: bool,
    pub writable: bool,
}

pub fn available() -> bool {
    which("openaula").is_some()
}

pub fn flash(rgb: (u8, u8, u8), duration: Duration) -> Result<(), String> {
    let program = which("openaula").ok_or_else(|| "openaula no está en PATH".to_string())?;
    let mut child = Command::new(program)
        .arg("flash")
        .arg("--color")
        .arg(format!("{},{},{}", rgb.0, rgb.1, rgb.2))
        .arg("--duration")
        .arg(duration.as_millis().to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("no pude ejecutar openaula: {error}"))?;

    let deadline = Instant::now() + FLASH_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(format!("openaula falló con {status}"))
                };
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("openaula flash excedió 2 s".to_string());
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(error) => return Err(format!("openaula: {error}")),
        }
    }
}

pub fn keyboard_status() -> Option<KeyboardStatus> {
    let program = which("openaula")?;
    let output = Command::new(program)
        .arg("status")
        .arg("--json")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

fn which(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for directory in env::split_paths(&path) {
        let candidate = directory.join(name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable(path: &std::path::Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, sync::Mutex};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("openwiz-keyboard-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn keyboard_flash_invokes_openaula() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let dir = temp_dir("flash");
        let out = dir.join("args.txt");
        let script = dir.join("openaula");
        fs::write(
            &script,
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", out.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let old_path = env::var_os("PATH");
        unsafe {
            env::set_var("PATH", &dir);
        }
        assert!(available());
        let result = flash((1, 2, 3), Duration::from_millis(300));
        let args = fs::read_to_string(&out).unwrap();
        if let Some(path) = old_path {
            unsafe {
                env::set_var("PATH", path);
            }
        }
        assert!(result.is_ok(), "{result:?}");
        assert!(args.contains("flash"));
        assert!(args.contains("--color"));
        assert!(args.contains("1,2,3"));
        assert!(args.contains("--duration"));
        assert!(args.contains("300"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn keyboard_missing_is_not_an_error() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let dir = temp_dir("missing");
        let old_path = env::var_os("PATH");
        unsafe {
            env::set_var("PATH", &dir);
        }
        let available = available();
        let result = flash((1, 2, 3), Duration::from_millis(100));
        if let Some(path) = old_path {
            unsafe {
                env::set_var("PATH", path);
            }
        }
        assert!(!available);
        assert!(result.is_err());
        let _ = fs::remove_dir_all(dir);
    }
}
