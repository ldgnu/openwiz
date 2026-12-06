//! Sincronización con el teclado AULA/openaula.
//!
//! `watch` usa polling deliberado de `state.json` cada 200 ms (sin `inotify`)
//! para ser determinista y no agregar dependencias.

use std::{
    collections::hash_map::DefaultHasher,
    env, fs,
    hash::{Hash, Hasher},
    io,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use serde::Deserialize;

use crate::{
    proto::{PORT, SetPilotParams, UdpClient},
    store::{Light, Store, SyncSettings},
    target::{self, Target},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Lighting {
    pub mode: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub brightness: u8,
    pub speed: u8,
    pub direction: u8,
    pub colorful: bool,
}

impl Default for Lighting {
    fn default() -> Self {
        Self {
            mode: 1,
            r: 255,
            g: 255,
            b: 255,
            brightness: 5,
            speed: 0,
            direction: 0,
            colorful: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Keyboard,
    User,
    Sync,
    Alert,
}

#[derive(Debug, Clone)]
pub struct SyncConfig {
    pub enabled: bool,
    pub reverse: bool,
    pub colorful: String,
}

impl From<&SyncSettings> for SyncConfig {
    fn from(settings: &SyncSettings) -> Self {
        Self {
            enabled: settings.enabled,
            reverse: settings.reverse,
            colorful: settings.colorful.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WizTarget {
    pub state: bool,
    pub dimming: Option<u8>,
    pub rgb: Option<(u8, u8, u8)>,
    pub scene: Option<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncOutcome {
    pub applied: Vec<String>,
    pub skipped: Vec<(String, String)>,
    pub target: Option<WizTarget>,
}

#[derive(Debug, Clone)]
pub enum SyncError {
    Unavailable,
    Parse(String),
    Io(String),
    NoColor(String),
    Target(String),
    Openaula(String),
    Config(String),
}

impl SyncError {
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Unavailable => 6,
            Self::Target(_) => 2,
            _ => 1,
        }
    }
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => f.write_str("openaula/state.json no está disponible"),
            Self::Parse(message) => write!(f, "state.json inválido: {message}"),
            Self::Io(message) => write!(f, "error de IO: {message}"),
            Self::NoColor(message) => write!(f, "no se puede hacer push: {message}"),
            Self::Target(message) => write!(f, "target inválido: {message}"),
            Self::Openaula(message) => write!(f, "openaula: {message}"),
            Self::Config(message) => write!(f, "config inválida: {message}"),
        }
    }
}

impl std::error::Error for SyncError {}

#[derive(Debug, Clone)]
pub struct LoopGuard {
    window: Duration,
    hash: Option<u64>,
    at: Option<Instant>,
    updated: Option<String>,
}

impl Default for LoopGuard {
    fn default() -> Self {
        Self::new(Duration::from_millis(500))
    }
}

impl LoopGuard {
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            hash: None,
            at: None,
            updated: None,
        }
    }

    pub fn clear(&mut self) {
        self.hash = None;
        self.at = None;
        self.updated = None;
    }

    pub fn record(&mut self, hash: u64, updated: Option<String>, now: Instant) {
        self.hash = Some(hash);
        self.at = Some(now);
        self.updated = updated;
    }

    pub fn is_own_echo(&self, hash: u64, now: Instant) -> bool {
        self.hash == Some(hash)
            && self
                .at
                .is_some_and(|at| now.saturating_duration_since(at) < self.window)
    }

    pub fn ignores_duplicate_updated(&self, updated: Option<&str>) -> bool {
        updated.is_some() && self.updated.as_deref() == updated
    }
}

static GLOBAL_GUARD: OnceLock<Mutex<LoopGuard>> = OnceLock::new();

pub fn global_guard() -> &'static Mutex<LoopGuard> {
    GLOBAL_GUARD.get_or_init(|| Mutex::new(LoopGuard::default()))
}

pub fn hash_lighting(lighting: &Lighting) -> u64 {
    let mut hasher = DefaultHasher::new();
    lighting.mode.hash(&mut hasher);
    lighting.r.hash(&mut hasher);
    lighting.g.hash(&mut hasher);
    lighting.b.hash(&mut hasher);
    lighting.brightness.hash(&mut hasher);
    lighting.speed.hash(&mut hasher);
    lighting.direction.hash(&mut hasher);
    lighting.colorful.hash(&mut hasher);
    hasher.finish()
}

pub fn parse_state(bytes: &[u8]) -> Result<Option<(Lighting, Option<String>)>, SyncError> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|error| SyncError::Parse(error.to_string()))?;
    let settings = value.get("settings");
    let lighting = value
        .get("lighting")
        .or_else(|| settings.and_then(|settings| settings.get("lighting")));
    let Some(lighting) = lighting else {
        return Ok(None);
    };
    let lighting: Lighting = serde_json::from_value(lighting.clone())
        .map_err(|error| SyncError::Parse(error.to_string()))?;
    let updated = value
        .get("updated")
        .or_else(|| settings.and_then(|settings| settings.get("updated")))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    Ok(Some((lighting, updated)))
}

pub fn map_to_wiz(lighting: &Lighting, cfg: &SyncConfig) -> WizTarget {
    let brightness = lighting.brightness.clamp(0, 5);
    if brightness == 0 {
        return WizTarget {
            state: false,
            dimming: None,
            rgb: None,
            scene: None,
        };
    }
    let dimming = Some((20 * u16::from(brightness)).clamp(5, 100) as u8);
    let is_effect = lighting.colorful || lighting.mode == 6;
    let (rgb, scene) = if is_effect {
        let scene = (cfg.colorful == "scene_pulse").then_some(31);
        (None, scene)
    } else {
        (Some((lighting.r, lighting.g, lighting.b)), None)
    };
    WizTarget {
        state: true,
        dimming,
        rgb,
        scene,
    }
}

fn wiz_params(target: &WizTarget) -> SetPilotParams {
    let (r, g, b) = target.rgb.unwrap_or((0, 0, 0));
    SetPilotParams {
        state: Some(target.state),
        dimming: target.dimming,
        r: target.rgb.map(|_| r),
        g: target.rgb.map(|_| g),
        b: target.rgb.map(|_| b),
        scene_id: target.scene.map(u32::from),
        ..Default::default()
    }
}

fn read_state(path: &Path) -> Result<Option<(Lighting, Option<String>)>, SyncError> {
    let bytes = fs::read(path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            SyncError::Unavailable
        } else {
            SyncError::Io(error.to_string())
        }
    })?;
    parse_state(&bytes)
}

pub fn apply_once(
    store: &Store,
    targets: &[String],
    state_path: &Path,
    quiet: bool,
) -> Result<SyncOutcome, SyncError> {
    let Some((lighting, _updated)) = read_state(state_path)? else {
        return Ok(SyncOutcome::default());
    };
    let cfg = SyncConfig::from(&store.config.settings.sync);
    let target = map_to_wiz(&lighting, &cfg);
    let params = wiz_params(&target);
    let mut outcome = SyncOutcome {
        target: Some(target),
        ..Default::default()
    };
    for mac in targets {
        let Some(light) = store.lights.lights.iter().find(|light| light.mac == *mac) else {
            outcome
                .skipped
                .push((mac.clone(), "luz desconocida".to_string()));
            continue;
        };
        let Some(ip) = light
            .last_ip
            .as_deref()
            .and_then(|ip| ip.parse::<Ipv4Addr>().ok())
        else {
            outcome
                .skipped
                .push((mac.clone(), "sin IP conocida".to_string()));
            continue;
        };
        let client = UdpClient::with_options(
            SocketAddr::new(ip.into(), PORT),
            Duration::from_millis(700),
            1,
        );
        match client.set_pilot(&params) {
            Ok(()) => outcome.applied.push(mac.clone()),
            Err(error) => outcome.skipped.push((mac.clone(), error.to_string())),
        }
    }
    if !quiet && !outcome.skipped.is_empty() {
        for (mac, error) in &outcome.skipped {
            eprintln!("openwiz: sync {mac}: {error}");
        }
    }
    Ok(outcome)
}

pub fn push_once(
    _store: &Store,
    light: &Light,
    state_path: &Path,
    _quiet: bool,
) -> Result<(), SyncError> {
    let _ = state_path;
    let ip = light
        .last_ip
        .as_deref()
        .and_then(|ip| ip.parse::<Ipv4Addr>().ok())
        .ok_or_else(|| SyncError::Config(format!("«{}» sin IP conocida", light.name)))?;
    let client = UdpClient::with_options(
        SocketAddr::new(ip.into(), PORT),
        Duration::from_millis(700),
        1,
    );
    let pilot = client
        .get_pilot()
        .map_err(|error| SyncError::Io(error.to_string()))?;
    let (r, g, b) = pilot
        .rgb()
        .ok_or_else(|| SyncError::NoColor("la luz no está en modo RGB".to_string()))?;
    let brightness =
        ((f32::from(pilot.dimming.unwrap_or(0)) / 20.0).round() as i32).clamp(0, 5) as u8;
    let lighting = Lighting {
        mode: 1,
        r,
        g,
        b,
        brightness,
        speed: 0,
        direction: 0,
        colorful: false,
    };
    global_guard()
        .lock()
        .map_err(|_| SyncError::Config("loop guard envenenado".to_string()))?
        .record(hash_lighting(&lighting), None, Instant::now());

    let program = which("openaula").ok_or(SyncError::Unavailable)?;
    let mut child = Command::new(program)
        .arg("light")
        .arg("--mode")
        .arg("1")
        .arg("--color")
        .arg(format!("{r},{g},{b}"))
        .arg("--brightness")
        .arg(brightness.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| SyncError::Openaula(error.to_string()))?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(SyncError::Openaula(format!("falló con {status}"))),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SyncError::Openaula("timeout de 2 s".to_string()));
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(error) => return Err(SyncError::Openaula(error.to_string())),
        }
    }
}

pub fn default_state_path() -> PathBuf {
    if let Some(path) = env::var_os("OPENWIZ_OPENAULA_STATE") {
        return PathBuf::from(path);
    }
    let home = env::var_os("HOME").map(PathBuf::from);
    let config = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home.map(|home| home.join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"));
    config.join("openaula").join("state.json")
}

pub struct WatchOptions {
    pub once: bool,
    pub reverse: bool,
    pub force: bool,
    pub light: Option<String>,
    pub quiet: bool,
    pub state_path: PathBuf,
    pub stop: Option<Arc<AtomicBool>>,
    /// Ventana para ignorar cambios causados por `openaula flash`.
    pub suppression_window: Duration,
    /// Ruta del marcador; tests pueden inyectarla.
    pub marker_path: Option<PathBuf>,
}

static SYNC_STOP: AtomicBool = AtomicBool::new(false);

pub fn request_stop() {
    SYNC_STOP.store(true, Ordering::SeqCst);
}

fn stop_requested(opts: &WatchOptions) -> bool {
    SYNC_STOP.load(Ordering::SeqCst)
        || opts
            .stop
            .as_ref()
            .is_some_and(|stop| stop.load(Ordering::SeqCst))
}

fn resolve_targets(store: &Store, reference: Option<&str>) -> Result<Vec<String>, SyncError> {
    if store.lights.lights.is_empty() {
        return Err(SyncError::Config(
            "no hay luces configuradas; ejecutá `openwiz discover --add`".to_string(),
        ));
    }
    let target = match reference {
        Some(reference) => Target::Light(
            target::resolve_light(&store.lights.lights, reference)
                .map_err(|error| SyncError::Target(error.to_string()))?,
        ),
        None => target::active_target(&store.lights.lights, &store.config.settings.target),
    };
    let indices = target::indices_for(&store.lights.lights, &target);
    if indices.is_empty() {
        return Err(SyncError::Target("el target no tiene luces".to_string()));
    }
    Ok(indices
        .into_iter()
        .map(|index| store.lights.lights[index].mac.clone())
        .collect())
}

fn suppression_active(opts: &WatchOptions) -> bool {
    let path = opts
        .marker_path
        .clone()
        .unwrap_or_else(crate::keyboard::suppression_marker_path);
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .map(|elapsed| elapsed < opts.suppression_window)
        .unwrap_or(true)
}

pub fn watch(store: &mut Store, opts: WatchOptions) -> Result<(), SyncError> {
    SYNC_STOP.store(false, Ordering::SeqCst);
    let targets = resolve_targets(store, opts.light.as_deref())?;
    let cfg = SyncConfig::from(&store.config.settings.sync);

    if opts.once {
        read_state(&opts.state_path)?;
        if !cfg.enabled && !opts.force {
            if !opts.quiet {
                eprintln!("openwiz: sync deshabilitado; no se aplica nada");
            }
            return Ok(());
        }
        let outcome = apply_once(store, &targets, &opts.state_path, opts.quiet)?;
        if !opts.quiet {
            eprintln!(
                "openwiz: sync aplicado en {} luz/luces, {} omitida(s)",
                outcome.applied.len(),
                outcome.skipped.len()
            );
        }
        if (opts.reverse || cfg.reverse)
            && let Some(light) = targets
                .first()
                .and_then(|mac| store.lights.lights.iter().find(|light| light.mac == *mac))
        {
            push_once(store, light, &opts.state_path, opts.quiet)?;
        }
        return Ok(());
    }

    let mut last_signature: Option<(Option<SystemTime>, Option<String>)> = None;
    let mut warned_missing = false;
    let mut last_config_reload = Instant::now();
    global_guard()
        .lock()
        .map_err(|_| SyncError::Config("loop guard envenenado".to_string()))?
        .clear();

    loop {
        if stop_requested(&opts) {
            return Ok(());
        }
        if last_config_reload.elapsed() >= Duration::from_secs(5) {
            if let Ok(reloaded) = Store::load_from(store.paths.clone()) {
                store.config = reloaded.config;
            }
            last_config_reload = Instant::now();
        }

        let metadata = match fs::metadata(&opts.state_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if !opts.quiet && !warned_missing {
                    eprintln!(
                        "openwiz: esperando {} (openaula no escribió estado)",
                        opts.state_path.display()
                    );
                    warned_missing = true;
                }
                thread::sleep(Duration::from_millis(200));
                continue;
            }
            Err(error) => return Err(SyncError::Io(error.to_string())),
        };
        let mtime = metadata.modified().ok();
        let parsed = match read_state(&opts.state_path) {
            Ok(parsed) => parsed,
            Err(SyncError::Unavailable) => {
                thread::sleep(Duration::from_millis(200));
                continue;
            }
            Err(error) => return Err(error),
        };
        let Some((lighting, updated)) = parsed else {
            last_signature = Some((mtime, None));
            thread::sleep(Duration::from_millis(200));
            continue;
        };
        let signature = (mtime, updated.clone());
        if last_signature.as_ref() == Some(&signature) {
            thread::sleep(Duration::from_millis(200));
            continue;
        }
        let hash = hash_lighting(&lighting);
        let now = Instant::now();
        let guard = global_guard()
            .lock()
            .map_err(|_| SyncError::Config("loop guard envenenado".to_string()))?;
        let ignore =
            guard.ignores_duplicate_updated(updated.as_deref()) || guard.is_own_echo(hash, now);
        drop(guard);
        if ignore {
            last_signature = Some(signature);
            thread::sleep(Duration::from_millis(200));
            continue;
        }

        if !SyncConfig::from(&store.config.settings.sync).enabled && !opts.force {
            thread::sleep(Duration::from_millis(200));
            continue;
        }

        thread::sleep(Duration::from_millis(120));
        if stop_requested(&opts) {
            return Ok(());
        }
        let latest = match read_state(&opts.state_path) {
            Ok(Some(value)) => value,
            _ => {
                last_signature = Some(signature);
                thread::sleep(Duration::from_millis(200));
                continue;
            }
        };
        let (latest_lighting, latest_updated) = latest;
        let latest_hash = hash_lighting(&latest_lighting);

        if suppression_active(&opts) {
            if !opts.quiet {
                eprintln!(
                    "openwiz: sync ignora cambio de state.json por flash de teclado reciente"
                );
            }
            last_signature = Some((
                fs::metadata(&opts.state_path)
                    .ok()
                    .and_then(|metadata| metadata.modified().ok()),
                latest_updated,
            ));
            thread::sleep(Duration::from_millis(200));
            continue;
        }

        let cfg = SyncConfig::from(&store.config.settings.sync);
        let mut pushed = false;
        let outcome = apply_once(store, &targets, &opts.state_path, opts.quiet)?;
        if !opts.quiet {
            eprintln!(
                "openwiz: sync aplicado en {} luz/luces, {} omitida(s)",
                outcome.applied.len(),
                outcome.skipped.len()
            );
        }
        if (opts.reverse || cfg.reverse)
            && let Some(light) = targets
                .first()
                .and_then(|mac| store.lights.lights.iter().find(|light| light.mac == *mac))
        {
            pushed = push_once(store, light, &opts.state_path, opts.quiet).is_ok();
        }
        if !pushed {
            let mut guard = global_guard()
                .lock()
                .map_err(|_| SyncError::Config("loop guard envenenado".to_string()))?;
            guard.record(latest_hash, latest_updated.clone(), Instant::now());
        }
        last_signature = Some((
            fs::metadata(&opts.state_path)
                .ok()
                .and_then(|m| m.modified().ok()),
            latest_updated,
        ));
        thread::sleep(Duration::from_millis(200));
    }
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

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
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
    use serde_json::json;

    fn lighting(mode: u8, brightness: u8, colorful: bool) -> Lighting {
        Lighting {
            mode,
            r: 160,
            g: 0,
            b: 255,
            brightness,
            speed: 2,
            direction: 0,
            colorful,
        }
    }

    fn cfg(colorful: &str) -> SyncConfig {
        SyncConfig {
            enabled: true,
            reverse: false,
            colorful: colorful.to_string(),
        }
    }

    #[test]
    fn parse_accepts_root_and_settings_lighting() {
        let base = json!({"mode":1,"r":160,"g":0,"b":255,"brightness":5,"speed":2,"direction":0,"colorful":false});
        let root = json!({"lighting": base, "updated":"2026-11-28T18:47:09-03:00"});
        let settings =
            json!({"settings":{"lighting": base, "updated":"2026-11-28T18:47:09-03:00"}});
        assert_eq!(
            parse_state(root.to_string().as_bytes()).unwrap().unwrap().0,
            Lighting {
                mode: 1,
                r: 160,
                g: 0,
                b: 255,
                brightness: 5,
                speed: 2,
                direction: 0,
                colorful: false
            }
        );
        assert_eq!(
            parse_state(settings.to_string().as_bytes())
                .unwrap()
                .unwrap()
                .1
                .as_deref(),
            Some("2026-11-28T18:47:09-03:00")
        );
    }

    #[test]
    fn map_brightness_0_to_5() {
        assert_eq!(
            map_to_wiz(&lighting(1, 0, false), &cfg("dim_only")),
            WizTarget {
                state: false,
                dimming: None,
                rgb: None,
                scene: None
            }
        );
        for (brightness, dimming) in [(1, 20), (3, 60), (5, 100)] {
            let target = map_to_wiz(&lighting(1, brightness, false), &cfg("dim_only"));
            assert!(target.state);
            assert_eq!(target.dimming, Some(dimming));
            assert_eq!(target.rgb, Some((160, 0, 255)));
            assert_ne!(target.dimming, Some(0));
        }
    }

    #[test]
    fn map_colorful_and_effect_modes() {
        let dim = map_to_wiz(&lighting(1, 3, true), &cfg("dim_only"));
        assert_eq!(dim.rgb, None);
        assert_eq!(dim.scene, None);
        let pulse = map_to_wiz(&lighting(6, 3, false), &cfg("scene_pulse"));
        assert_eq!(pulse.scene, Some(31));
        assert_eq!(pulse.rgb, None);
        assert_eq!(pulse.dimming, Some(60));
    }

    #[test]
    fn loop_guard_ignores_own_echo_within_500ms() {
        let now = Instant::now();
        let mut guard = LoopGuard::default();
        guard.record(7, None, now);
        assert!(guard.is_own_echo(7, now + Duration::from_millis(400)));
        assert!(!guard.is_own_echo(7, now + Duration::from_millis(600)));
        assert!(!guard.is_own_echo(8, now + Duration::from_millis(100)));
    }

    #[test]
    fn ignores_duplicate_updated() {
        let now = Instant::now();
        let mut guard = LoopGuard::default();
        guard.record(1, Some("2026-01-01T00:00:00Z".to_string()), now);
        assert!(guard.ignores_duplicate_updated(Some("2026-01-01T00:00:00Z")));
        assert!(!guard.ignores_duplicate_updated(Some("2027-01-01T00:00:00Z")));
        assert!(!guard.ignores_duplicate_updated(None));
    }

    #[test]
    fn parse_invalid_is_error() {
        assert!(matches!(parse_state(b"no json"), Err(SyncError::Parse(_))));
        assert!(matches!(
            parse_state(br#"{"lighting":"bad"}"#),
            Err(SyncError::Parse(_))
        ));
        assert_eq!(parse_state(br#"{"other":1}"#).unwrap(), None);
    }
    use std::{
        net::UdpSocket,
        sync::atomic::{AtomicBool, AtomicU64, Ordering},
    };

    use serde_json::Value;

    use crate::store::{Config, LightsFile, Paths};

    static SYNC_PORT_LOCK: Mutex<()> = Mutex::new(());

    struct FakeUdp {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        seen: Arc<Mutex<Vec<Value>>>,
        handle: thread::JoinHandle<()>,
    }

    impl FakeUdp {
        fn spawn() -> Self {
            Self::spawn_with_get(json!({
                "mac":"a8bb50fa61f0","state":true,"dimming":40,"r":1,"g":2,"b":3
            }))
        }

        fn spawn_with_get(pilot: Value) -> Self {
            let socket = UdpSocket::bind(("127.0.0.1", PORT)).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_millis(20)))
                .unwrap();
            let addr = socket.local_addr().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let seen = Arc::new(Mutex::new(Vec::new()));
            let stop_thread = Arc::clone(&stop);
            let seen_thread = Arc::clone(&seen);
            let handle = thread::spawn(move || {
                let mut buffer = [0_u8; 8192];
                while !stop_thread.load(Ordering::SeqCst) {
                    let Ok((size, peer)) = socket.recv_from(&mut buffer) else {
                        continue;
                    };
                    let request: Value =
                        serde_json::from_slice(&buffer[..size]).unwrap_or(Value::Null);
                    seen_thread.lock().unwrap().push(request.clone());
                    let response = match request["method"].as_str() {
                        Some("setPilot") => {
                            json!({"method":"setPilot","env":"pro","result":{"success":true}})
                        }
                        Some("getPilot") => json!({
                            "method":"getPilot","env":"pro","result":pilot.clone()
                        }),
                        _ => continue,
                    };
                    let _ = socket.send_to(response.to_string().as_bytes(), peer);
                }
            });
            Self {
                addr,
                stop,
                seen,
                handle,
            }
        }

        fn set_pilots(&self) -> Vec<Value> {
            self.seen
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request["method"].as_str() == Some("setPilot"))
                .map(|request| request["params"].clone())
                .collect()
        }

        fn finish(self) {
            self.stop.store(true, Ordering::SeqCst);
            self.handle.join().unwrap();
        }
    }

    static SYNC_TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_root(label: &str) -> PathBuf {
        let nonce = SYNC_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "openwiz-sync-{label}-{}-{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn store_for(addr: SocketAddr, enabled: bool) -> (Store, PathBuf) {
        let root = temp_root("store");
        let paths = Paths::new(root.join("config"), root.join("cache"));
        let mut config = Config::default();
        config.settings.sync.enabled = enabled;
        let light = Light {
            id: "prueba".to_string(),
            name: "Prueba".to_string(),
            mac: "a8bb50fa61f0".to_string(),
            last_ip: Some(addr.ip().to_string()),
            order: 10,
            ..Default::default()
        };
        let store = Store {
            paths,
            config,
            lights: LightsFile {
                schema_version: 1,
                lights: vec![light],
                extra: Default::default(),
            },
        };
        (store, root)
    }

    fn write_state(path: &Path, brightness: u8, updated: &str) {
        let value = json!({
            "lighting": {
                "mode": 1, "r": 160, "g": 0, "b": 255,
                "brightness": brightness, "speed": 2, "direction": 0, "colorful": false
            },
            "updated": updated
        });
        fs::write(path, value.to_string()).unwrap();
    }

    #[test]
    fn apply_once_applies_mapped_state() {
        let _port = SYNC_PORT_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let fake = FakeUdp::spawn();
        let (store, root) = store_for(fake.addr, true);
        let state = root.join("state.json");
        write_state(&state, 3, "2026-01-01T00:00:00Z");
        let outcome = apply_once(&store, &["a8bb50fa61f0".to_string()], &state, true).unwrap();
        assert_eq!(outcome.applied.len(), 1);
        let sets = fake.set_pilots();
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0]["dimming"].as_u64(), Some(60));
        assert_eq!(sets[0]["r"].as_u64(), Some(160));
        assert_eq!(sets[0]["state"].as_bool(), Some(true));
        fake.finish();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn watch_picks_up_file_change_and_coalesces() {
        let _port = SYNC_PORT_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let fake = FakeUdp::spawn();
        let (store, root) = store_for(fake.addr, true);
        let state = root.join("state.json");
        let stop = Arc::new(AtomicBool::new(false));
        let options = WatchOptions {
            once: false,
            reverse: false,
            force: false,
            light: None,
            quiet: true,
            state_path: state.clone(),
            stop: Some(Arc::clone(&stop)),
            suppression_window: Duration::from_millis(100),
            marker_path: Some(root.join("keyboard-flash")),
        };
        let mut watch_store = store;
        let handle = thread::spawn(move || watch(&mut watch_store, options));
        thread::sleep(Duration::from_millis(100));
        write_state(&state, 3, "2026-01-01T00:00:01Z");
        thread::sleep(Duration::from_millis(30));
        write_state(&state, 5, "2026-01-01T00:00:02Z");
        thread::sleep(Duration::from_millis(900));
        stop.store(true, Ordering::SeqCst);
        handle.join().unwrap().unwrap();
        let sets = fake.set_pilots();
        assert_eq!(sets.len(), 1, "sets: {sets:?}");
        assert_eq!(sets[0]["dimming"].as_u64(), Some(100));
        fake.finish();
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn push_without_rgb_does_not_invent_color() {
        let _port = SYNC_PORT_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let fake = FakeUdp::spawn_with_get(json!({
            "mac":"a8bb50fa61f0","state":true,"dimming":40,"temp":2700
        }));
        let (store, root) = store_for(fake.addr, true);
        let light = &store.lights.lights[0];
        let error = push_once(&store, light, &root.join("state.json"), true).unwrap_err();
        assert!(matches!(error, SyncError::NoColor(_)));
        assert!(fake.set_pilots().is_empty());
        fake.finish();
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn sync_once_ignores_suppression_marker() {
        let _port = SYNC_PORT_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let fake = FakeUdp::spawn();
        let (store, root) = store_for(fake.addr, true);
        let state = root.join("state.json");
        let marker = root.join("keyboard-flash");
        write_state(&state, 3, "2026-01-01T00:00:00Z");
        fs::write(&marker, "ahora").unwrap();
        let outcome = apply_once(&store, &["a8bb50fa61f0".to_string()], &state, true).unwrap();
        assert_eq!(outcome.applied.len(), 1);
        assert_eq!(fake.set_pilots().len(), 1);
        fake.finish();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn sync_watch_ignores_state_change_right_after_flash() {
        let _port = SYNC_PORT_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let fake = FakeUdp::spawn();
        let (store, root) = store_for(fake.addr, true);
        let state = root.join("state.json");
        let marker = root.join("keyboard-flash");
        let stop = Arc::new(AtomicBool::new(false));
        let options = WatchOptions {
            once: false,
            reverse: false,
            force: false,
            light: None,
            quiet: true,
            state_path: state.clone(),
            stop: Some(Arc::clone(&stop)),
            suppression_window: Duration::from_millis(500),
            marker_path: Some(marker.clone()),
        };
        let mut watch_store = store;
        let handle = thread::spawn(move || watch(&mut watch_store, options));
        thread::sleep(Duration::from_millis(100));

        fs::write(&marker, "flash").unwrap();
        write_state(&state, 5, "2026-01-01T00:00:01Z");
        thread::sleep(Duration::from_millis(900));

        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&marker)
            .unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(2))
            .unwrap();
        drop(file);
        write_state(&state, 3, "2026-01-01T00:00:02Z");
        thread::sleep(Duration::from_millis(700));

        stop.store(true, Ordering::SeqCst);
        handle.join().unwrap().unwrap();
        let sets = fake.set_pilots();
        assert_eq!(
            sets.len(),
            1,
            "sólo debe aplicarse el estado posterior: {sets:?}"
        );
        assert_eq!(sets[0]["dimming"].as_u64(), Some(60));
        fake.finish();
        let _ = fs::remove_dir_all(root);
    }
}
