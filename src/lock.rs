//! Lock exclusivo para operaciones relativas (dim/temp/toggle).
//!
//! Usa `flock(2)` sobre `$XDG_CACHE_HOME/openwiz/lock`. El lock se libera al
//! soltar el guard.

use std::{
    fs::{self, File, OpenOptions},
    io,
    os::fd::AsRawFd,
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

use crate::{coded, store::Paths};

pub const DEFAULT_LOCK_TIMEOUT: Duration = Duration::from_millis(750);

/// Guard del lock. Al dropearse libera el `flock`.
#[derive(Debug)]
pub struct Lock {
    _file: File,
}

impl Lock {
    /// Lock en la ruta estándar de caché.
    pub fn acquire() -> Result<Self> {
        let paths = Paths::from_env();
        Self::acquire_at(&paths.lock_file(), DEFAULT_LOCK_TIMEOUT)
    }

    /// Lock en una ruta arbitraria (tests).
    pub fn acquire_at(path: &Path, timeout: Duration) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("no pude crear {}", parent.display()))?;
        }

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .with_context(|| format!("no pude abrir el lock {}", path.display()))?;

        let started = Instant::now();
        loop {
            let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if result == 0 {
                return Ok(Self { _file: file });
            }

            let error = io::Error::last_os_error();
            match error.raw_os_error() {
                Some(code) if code == libc::EAGAIN || code == libc::EWOULDBLOCK => {
                    if started.elapsed() >= timeout {
                        return Err(coded(
                            1,
                            "otra operación de openwiz está en curso; probá de nuevo en un momento",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(20));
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_lock() -> std::path::PathBuf {
        let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join(format!("openwiz-lock-{}-{nonce}", std::process::id()))
            .join("lock")
    }

    #[test]
    fn exclusive_lock_times_out_and_recovers() {
        let path = temp_lock();
        let first = Lock::acquire_at(&path, Duration::from_millis(100)).unwrap();
        let error = Lock::acquire_at(&path, Duration::from_millis(100)).unwrap_err();
        assert_eq!(crate::exit_code(&error), 1);
        assert!(error.to_string().contains("en curso"));
        drop(first);
        let _second = Lock::acquire_at(&path, Duration::from_millis(500)).unwrap();
        if let Some(root) = path.parent() {
            let _ = fs::remove_dir_all(root);
        }
    }
}
