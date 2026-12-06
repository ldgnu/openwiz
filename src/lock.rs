//! Lock exclusivo para operaciones relativas (dim/temp/toggle/scene next-prev).
//!
//! Usa `flock(2)` sobre `$XDG_RUNTIME_DIR/openwiz/lock` y cae a
//! `$XDG_CACHE_HOME/openwiz/lock` cuando no hay runtime dir. El directorio se
//! crea con permisos 0700 y el lock se libera al soltar el guard.

use std::{
    env,
    fs::{self, File, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

use crate::coded;

pub const DEFAULT_LOCK_TIMEOUT: Duration = Duration::from_millis(750);
pub const KEY_LOCK_TIMEOUT: Duration = Duration::from_millis(200);

/// Guard del lock. Al dropearse libera el `flock`.
#[derive(Debug)]
pub struct Lock {
    _file: File,
}

impl Lock {
    /// Lock estándar con timeout de 750 ms.
    pub fn acquire() -> Result<Self> {
        Self::acquire_with_timeout(DEFAULT_LOCK_TIMEOUT)
    }

    /// Lock estándar con timeout explícito.
    pub fn acquire_with_timeout(timeout: Duration) -> Result<Self> {
        Self::acquire_at(&default_lock_path(), timeout)
    }

    /// Lock en una ruta arbitraria (tests).
    pub fn acquire_at(path: &Path, timeout: Duration) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("no pude crear {}", parent.display()))?;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
                .with_context(|| format!("no pude proteger {}", parent.display()))?;
        }

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("no pude abrir el lock {}", path.display()))?;

        let started = Instant::now();
        let mut eintr_retried = false;
        loop {
            let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if result == 0 {
                return Ok(Self { _file: file });
            }

            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EINTR) && !eintr_retried {
                eintr_retried = true;
                continue;
            }

            match error.raw_os_error() {
                Some(code) if code == libc::EAGAIN || code == libc::EWOULDBLOCK => {
                    if started.elapsed() >= timeout {
                        return Err(coded(
                            3,
                            "otra operación de openwiz está en curso; probá de nuevo en un momento",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    return Err(error)
                        .with_context(|| format!("no pude bloquear {}", path.display()));
                }
            }
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self._file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

/// Ruta estándar del lock: runtime dir, con fallback al cache dir.
pub fn default_lock_path() -> PathBuf {
    let base = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        })
        .or_else(dirs::cache_dir)
        .unwrap_or_else(std::env::temp_dir);
    base.join("openwiz").join("lock")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_lock() -> std::path::PathBuf {
        let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join(format!("openwiz-lock-{}-{nonce}", std::process::id()))
            .join("openwiz")
            .join("lock")
    }

    #[test]
    fn exclusive_lock_times_out_and_recovers() {
        let path = temp_lock();
        let first = Lock::acquire_at(&path, Duration::from_millis(100)).unwrap();
        let error = Lock::acquire_at(&path, Duration::from_millis(100)).unwrap_err();
        assert_eq!(crate::exit_code(&error), 3);
        assert!(error.to_string().contains("en curso"));
        drop(first);
        let _second = Lock::acquire_at(&path, Duration::from_millis(500)).unwrap();
        if let Some(root) = path.parent().and_then(Path::parent) {
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    fn lock_directory_is_private() {
        let path = temp_lock();
        let _lock = Lock::acquire_at(&path, Duration::from_millis(100)).unwrap();
        let mode = fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
        if let Some(root) = path.parent().and_then(Path::parent) {
            let _ = fs::remove_dir_all(root);
        }
    }
}
