//! Watcher de notificaciones de escritorio vía `dbus-monitor`.

use std::{
    env, fmt,
    io::{BufRead, BufReader},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const DEBOUNCE: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub app: String,
    pub summary: String,
    pub body: String,
    pub urgency: u8,
}

#[derive(Debug)]
pub enum WatchError {
    Unavailable,
    Spawn(String),
}

impl fmt::Display for WatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("dbus-monitor no está disponible"),
            Self::Spawn(message) => write!(f, "no pude iniciar dbus-monitor: {message}"),
        }
    }
}

impl std::error::Error for WatchError {}

pub struct WatchHandle {
    child: Child,
    reader: Option<JoinHandle<()>>,
    assembler: Option<JoinHandle<()>>,
    debounce: Option<JoinHandle<()>>,
    stopped: bool,
}

impl WatchHandle {
    /// Mata `dbus-monitor` (y su grupo) y espera a los threads hasta 1 s.
    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        // El child se lanza como líder de su propio grupo: matamos el grupo
        // completo para no dejar hijos (p.ej. un `sleep` de prueba) vivos.
        let pid = self.child.id() as i32;
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let deadline = Instant::now() + Duration::from_secs(1);
        join_until(&mut self.reader, deadline);
        join_until(&mut self.assembler, deadline);
        join_until(&mut self.debounce, deadline);
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn join_until(handle: &mut Option<JoinHandle<()>>, deadline: Instant) {
    let Some(join) = handle.take() else {
        return;
    };
    while !join.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    if join.is_finished() {
        let _ = join.join();
    }
}

/// Lanza `dbus-monitor` y agrupa notificaciones críticas en ventanas de 150 ms.
pub fn watch<F>(handler: F) -> Result<WatchHandle, WatchError>
where
    F: Fn(Notification) + Send + 'static,
{
    let program = which("dbus-monitor").ok_or(WatchError::Unavailable)?;
    watch_with_program(program, handler)
}

fn watch_with_program<F>(program: PathBuf, handler: F) -> Result<WatchHandle, WatchError>
where
    F: Fn(Notification) + Send + 'static,
{
    let mut child = Command::new(program)
        .arg("--session")
        .arg("interface='org.freedesktop.Notifications',member='Notify'")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|error| WatchError::Spawn(error.to_string()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| WatchError::Spawn("dbus-monitor no expuso stdout".to_string()))?;

    let (line_tx, line_rx) = mpsc::channel::<String>();
    let (notification_tx, notification_rx) = mpsc::channel::<Notification>();
    let reader = thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            let Ok(line) = line else {
                break;
            };
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });
    let assembler = thread::spawn(move || {
        let mut block: Vec<String> = Vec::new();
        loop {
            match line_rx.recv_timeout(Duration::from_millis(120)) {
                Ok(line) => {
                    if is_block_start(&line) && !block.is_empty() {
                        flush_block(&block, &notification_tx);
                        block.clear();
                    }
                    block.push(line);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if !block.is_empty() {
                        flush_block(&block, &notification_tx);
                        block.clear();
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    flush_block(&block, &notification_tx);
                    return;
                }
            }
        }
    });

    let debounce = thread::spawn(move || debounce_loop(notification_rx, handler));

    Ok(WatchHandle {
        child,
        reader: Some(reader),
        assembler: Some(assembler),
        debounce: Some(debounce),
        stopped: false,
    })
}

fn is_block_start(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("method call") || line.starts_with("signal ")
}

fn flush_block(block: &[String], tx: &mpsc::Sender<Notification>) {
    if block.is_empty() {
        return;
    }
    let lines: Vec<&str> = block.iter().map(String::as_str).collect();
    if let Some(notification) = parse_block(&lines)
        && notification.urgency >= 2
    {
        let _ = tx.send(notification);
    }
}

fn debounce_loop<F>(rx: mpsc::Receiver<Notification>, handler: F)
where
    F: Fn(Notification),
{
    loop {
        let Ok(first) = rx.recv() else {
            return;
        };
        let mut pending = first;
        let mut deadline = Instant::now() + DEBOUNCE;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(remaining) {
                Ok(notification) => {
                    if notification.urgency >= pending.urgency {
                        pending = notification;
                    }
                    deadline = Instant::now() + DEBOUNCE;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    handler(pending);
                    return;
                }
            }
        }
        handler(pending);
    }
}

/// Parte texto de `dbus-monitor` en bloques de método/señal.
pub fn split_blocks(lines: &[&str]) -> Vec<Vec<String>> {
    let mut blocks = Vec::new();
    let mut current = Vec::new();
    for line in lines {
        if is_block_start(line) && !current.is_empty() {
            blocks.push(std::mem::take(&mut current));
        }
        current.push((*line).to_string());
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

pub fn parse_block(lines: &[&str]) -> Option<Notification> {
    if !lines.iter().any(|line| line.contains("member=Notify")) {
        return None;
    }
    let strings: Vec<String> = lines
        .iter()
        .filter(|line| line.trim_start().starts_with("string "))
        .filter_map(|line| quoted(line))
        .collect();
    let app = strings.first().cloned().unwrap_or_default();
    let (summary, body) = match strings.len() {
        0 | 1 => (String::new(), String::new()),
        2 => (strings[1].clone(), String::new()),
        3 => (strings[1].clone(), strings[2].clone()),
        _ => (strings[2].clone(), strings[3].clone()),
    };
    let urgency = parse_urgency(lines);
    Some(Notification {
        app,
        summary,
        body,
        urgency,
    })
}

fn parse_urgency(lines: &[&str]) -> u8 {
    for (index, line) in lines.iter().enumerate() {
        if !line.contains("\"urgency\"") {
            continue;
        }
        for line in &lines[index + 1..] {
            if let Some(position) = line.find("byte")
                && let Some(token) = line[position + 4..].split_whitespace().next()
                && let Ok(value) = token.parse::<u8>()
            {
                return value;
            }
        }
    }
    1
}

fn quoted(line: &str) -> Option<String> {
    let start = line.find('"')?;
    let end = line.rfind('"')?;
    if end <= start {
        return None;
    }
    Some(
        line[start + 1..end]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\"),
    )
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
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        sync::{Arc, Mutex},
    };

    const CAPTURE: &str = r#"method call time=1.0 sender=:1.2 -> destination=org.freedesktop.Notifications serial=3 path=/org/freedesktop/Notifications; interface=org.freedesktop.Notifications; member=Notify
   string "openwiz-test"
   uint32 0
   string ""
   string "openwiz test"
   string "critical hint"
   array [
   ]
   array [
      dict entry(
         string "urgency"
         variant             byte 2
      )
   ]
   int32 1000"#;

    fn notification(urgency: u8) -> Notification {
        Notification {
            app: "app".to_string(),
            summary: "summary".to_string(),
            body: "body".to_string(),
            urgency,
        }
    }

    #[test]
    fn parses_critical_notification() {
        let lines: Vec<&str> = CAPTURE.lines().collect();
        let notification = parse_block(&lines).unwrap();
        assert_eq!(notification.urgency, 2);
        assert_eq!(notification.app, "openwiz-test");
        assert_eq!(notification.summary, "openwiz test");
        assert_eq!(notification.body, "critical hint");
    }

    #[test]
    fn normal_urgency_does_not_trigger() {
        for urgency in [0, 1] {
            let text = CAPTURE.replace("byte 2", &format!("byte {urgency}"));
            let lines: Vec<&str> = text.lines().collect();
            assert!(parse_block(&lines).unwrap().urgency < 2);
        }
    }

    #[test]
    fn block_without_urgency_is_normal() {
        let text = CAPTURE.replace(
            "      dict entry(\n         string \"urgency\"\n         variant             byte 2\n      )\n",
            "",
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(parse_block(&lines).unwrap().urgency, 1);
    }

    #[test]
    fn multiple_blocks_split_correctly() {
        let text = format!("{CAPTURE}\n{CAPTURE}");
        let lines: Vec<&str> = text.lines().collect();
        let blocks = split_blocks(&lines);
        assert_eq!(blocks.len(), 2);
        assert!(blocks.iter().all(|block| {
            parse_block(&block.iter().map(String::as_str).collect::<Vec<_>>()).is_some()
        }));
    }

    #[test]
    fn debounce_groups_burst() {
        let (tx, rx) = mpsc::channel();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_thread = Arc::clone(&seen);
        let thread = thread::spawn(move || {
            debounce_loop(rx, move |notification| {
                seen_thread.lock().unwrap().push(notification);
            });
        });
        for _ in 0..3 {
            tx.send(notification(2)).unwrap();
        }
        drop(tx);
        thread.join().unwrap();
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn ctrl_c_stops_cleanly_at_handle_level() {
        let dir = std::env::temp_dir().join(format!("openwiz-dbus-stop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("child.pid");
        let grandchild = dir.join("grandchild.pid");
        let script = dir.join("dbus-monitor");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s' \"$$\" > '{}'\nsleep 5 &\nprintf '%s' \"$!\" > '{}'\nwait\n",
                pidfile.display(),
                grandchild.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let mut handle = watch_with_program(script, |_| {}).unwrap();
        thread::sleep(Duration::from_millis(150));
        let started = Instant::now();
        handle.stop();
        assert!(started.elapsed() < Duration::from_secs(1));

        // El child y su descendiente deben estar muertos.
        for (label, file) in [("child", &pidfile), ("grandchild", &grandchild)] {
            let pid = fs::read_to_string(file).unwrap();
            let pid = pid.trim();
            let alive = std::process::Command::new("kill")
                .args(["-0", pid])
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
            assert!(!alive, "el {label} {pid} sigue vivo tras stop()");
        }
        let _ = fs::remove_dir_all(dir);
    }
}
