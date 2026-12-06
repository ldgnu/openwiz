//! Integración mínima con `openaula`.

use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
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
    write_suppression_marker();
    let result = flash_inner(rgb, duration);
    write_suppression_marker();
    result
}

enum FlashAttemptError {
    Retryable(String),
    Fatal(String),
}

fn flash_inner(rgb: (u8, u8, u8), duration: Duration) -> Result<(), String> {
    for attempt in 0..2 {
        match flash_attempt(rgb, duration) {
            Ok(()) => return Ok(()),
            Err(FlashAttemptError::Retryable(message)) if attempt == 0 => {
                let _ = message;
                thread::sleep(Duration::from_millis(200));
            }
            Err(FlashAttemptError::Retryable(message)) | Err(FlashAttemptError::Fatal(message)) => {
                return Err(message);
            }
        }
    }
    Err("openaula flash falló".to_string())
}

fn flash_attempt(rgb: (u8, u8, u8), duration: Duration) -> Result<(), FlashAttemptError> {
    let program = which("openaula")
        .ok_or_else(|| FlashAttemptError::Fatal("openaula no está en PATH".to_string()))?;
    let mut child = Command::new(program)
        .arg("flash")
        .arg("--color")
        .arg(format!("{},{},{}", rgb.0, rgb.1, rgb.2))
        .arg("--duration")
        .arg(format!("{}ms", duration.as_millis()))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| FlashAttemptError::Fatal(format!("no pude ejecutar openaula: {error}")))?;

    let deadline = Instant::now() + FLASH_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else if status.code() == Some(2) {
                    Err(FlashAttemptError::Retryable(format!(
                        "openaula falló con {status}: cerrá la TUI de openaula o revisá el teclado"
                    )))
                } else {
                    Err(FlashAttemptError::Fatal(format!(
                        "openaula falló con {status}"
                    )))
                };
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(FlashAttemptError::Fatal(
                    "openaula flash excedió 2 s".to_string(),
                ));
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(error) => {
                return Err(FlashAttemptError::Fatal(format!("openaula: {error}")));
            }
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

pub fn suppression_marker_path() -> PathBuf {
    let base = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        })
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("openwiz").join("keyboard-flash")
}

fn write_suppression_marker() {
    let path = suppression_marker_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let _ = fs::write(path, millis.to_string());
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
        let old_runtime = env::var_os("XDG_RUNTIME_DIR");
        unsafe {
            env::set_var("PATH", &dir);
            env::set_var("XDG_RUNTIME_DIR", &dir);
        }
        assert!(available());
        let result = flash((1, 2, 3), Duration::from_millis(300));
        let args = fs::read_to_string(&out).unwrap();
        if let Some(path) = old_path {
            unsafe {
                env::set_var("PATH", path);
            }
        }
        if let Some(path) = old_runtime {
            unsafe {
                env::set_var("XDG_RUNTIME_DIR", path);
            }
        } else {
            unsafe {
                env::remove_var("XDG_RUNTIME_DIR");
            }
        }
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(args.trim_end(), "flash\n--color\n1,2,3\n--duration\n300ms");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn keyboard_missing_is_not_an_error() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let dir = temp_dir("missing");
        let old_path = env::var_os("PATH");
        let old_runtime = env::var_os("XDG_RUNTIME_DIR");
        unsafe {
            env::set_var("PATH", &dir);
            env::set_var("XDG_RUNTIME_DIR", &dir);
        }
        let available = available();
        let result = flash((1, 2, 3), Duration::from_millis(100));
        if let Some(path) = old_path {
            unsafe {
                env::set_var("PATH", path);
            }
        }
        if let Some(path) = old_runtime {
            unsafe {
                env::set_var("XDG_RUNTIME_DIR", path);
            }
        } else {
            unsafe {
                env::remove_var("XDG_RUNTIME_DIR");
            }
        }
        assert!(!available);
        assert!(result.is_err());
        let _ = fs::remove_dir_all(dir);
    }
    #[test]
    fn keyboard_flash_writes_suppression_marker() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let dir = temp_dir("marker");
        let old_runtime = env::var_os("XDG_RUNTIME_DIR");
        let old_path = env::var_os("PATH");
        unsafe {
            env::set_var("XDG_RUNTIME_DIR", &dir);
            env::set_var("PATH", dir.join("empty"));
        }
        fs::create_dir_all(dir.join("empty")).unwrap();
        let result = flash((1, 2, 3), Duration::from_millis(50));
        let marker = suppression_marker_path();
        if let Some(path) = old_runtime {
            unsafe {
                env::set_var("XDG_RUNTIME_DIR", path);
            }
        } else {
            unsafe {
                env::remove_var("XDG_RUNTIME_DIR");
            }
        }
        if let Some(path) = old_path {
            unsafe {
                env::set_var("PATH", path);
            }
        }
        assert!(result.is_err());
        assert!(
            marker.exists(),
            "el marcador debe escribirse antes del spawn"
        );
        let modified = fs::metadata(&marker).unwrap().modified().unwrap();
        assert!(SystemTime::now().duration_since(modified).unwrap() < Duration::from_secs(2));
        let _ = fs::remove_dir_all(dir);
    }
    #[test]
    fn keyboard_flash_retries_once_on_exit_2() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let dir = temp_dir("retry-ok");
        let counter = dir.join("count");
        let args_file = dir.join("args.txt");
        let script = dir.join("openaula");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nf='{}'\na='{}'\nn=0\n[ -f \"$f\" ] && read -r n < \"$f\"\nn=$((n+1))\nprintf '%s\\n' \"$n\" > \"$f\"\nprintf '%s\\n' \"$@\" >> \"$a\"\n[ \"$n\" -eq 1 ] && exit 2\nexit 0\n",
                counter.display(),
                args_file.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let old_path = env::var_os("PATH");
        let old_runtime = env::var_os("XDG_RUNTIME_DIR");
        unsafe {
            env::set_var("PATH", &dir);
            env::set_var("XDG_RUNTIME_DIR", &dir);
        }
        let result = flash((1, 2, 3), Duration::from_millis(50));
        if let Some(path) = old_path {
            unsafe {
                env::set_var("PATH", path);
            }
        }
        if let Some(path) = old_runtime {
            unsafe {
                env::set_var("XDG_RUNTIME_DIR", path);
            }
        } else {
            unsafe {
                env::remove_var("XDG_RUNTIME_DIR");
            }
        }
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(fs::read_to_string(&counter).unwrap().trim(), "2");
        assert_eq!(
            fs::read_to_string(&args_file).unwrap(),
            "flash\n--color\n1,2,3\n--duration\n50ms\nflash\n--color\n1,2,3\n--duration\n50ms\n"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn keyboard_flash_fails_after_second_exit_2() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let dir = temp_dir("retry-fail");
        let counter = dir.join("count");
        let args_file = dir.join("args.txt");
        let script = dir.join("openaula");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nf='{}'\na='{}'\nn=0\n[ -f \"$f\" ] && read -r n < \"$f\"\nn=$((n+1))\nprintf '%s\\n' \"$n\" > \"$f\"\nprintf '%s\\n' \"$@\" >> \"$a\"\nexit 2\n",
                counter.display(),
                args_file.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let old_path = env::var_os("PATH");
        let old_runtime = env::var_os("XDG_RUNTIME_DIR");
        unsafe {
            env::set_var("PATH", &dir);
            env::set_var("XDG_RUNTIME_DIR", &dir);
        }
        let result = flash((1, 2, 3), Duration::from_millis(50));
        if let Some(path) = old_path {
            unsafe {
                env::set_var("PATH", path);
            }
        }
        if let Some(path) = old_runtime {
            unsafe {
                env::set_var("XDG_RUNTIME_DIR", path);
            }
        } else {
            unsafe {
                env::remove_var("XDG_RUNTIME_DIR");
            }
        }
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&counter).unwrap().trim(), "2");
        assert_eq!(
            fs::read_to_string(&args_file).unwrap(),
            "flash\n--color\n1,2,3\n--duration\n50ms\nflash\n--color\n1,2,3\n--duration\n50ms\n"
        );
        assert!(result.unwrap_err().contains("cerrá la TUI"));
        let _ = fs::remove_dir_all(dir);
    }
}
