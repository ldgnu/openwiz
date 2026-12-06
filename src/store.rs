//! Persistencia en `$XDG_CONFIG_HOME/openwiz`.
//!
//! La configuración principal vive en `config.toml` y el inventario de luces en
//! `lights.json`. Las escrituras son atómicas y dejan un backup `.bak`.

use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::coded;

pub const DEFAULT_TARGET: &str = "all";
pub const DEFAULT_BRIGHTNESS_STEP: u8 = 10;
pub const MAX_NAME_CHARS: usize = 40;
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

fn default_schema_version() -> u32 {
    CURRENT_SCHEMA_VERSION
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Rutas que usa la aplicación. Se pueden inyectar en tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl Paths {
    /// Respeta `XDG_CONFIG_HOME`, `XDG_CACHE_HOME` y `HOME`. Si no hay una
    /// base segura no inventa `.`; devuelve un error claro.
    pub fn from_env() -> Result<Self> {
        let home = home_dir_from_env();
        let config_root = xdg_dir("XDG_CONFIG_HOME")
            .or_else(|| home.as_ref().map(|home| home.join(".config")))
            .ok_or_else(|| {
                coded(
                    1,
                    "no pude determinar el directorio de configuración: definí HOME o XDG_CONFIG_HOME",
                )
            })?;
        let cache_root = xdg_dir("XDG_CACHE_HOME")
            .or_else(|| home.as_ref().map(|home| home.join(".cache")))
            .ok_or_else(|| {
                coded(
                    1,
                    "no pude determinar el directorio de caché: definí HOME o XDG_CACHE_HOME",
                )
            })?;
        Ok(Self {
            config_dir: config_root.join("openwiz"),
            cache_dir: cache_root.join("openwiz"),
        })
    }

    pub fn new(config_dir: PathBuf, cache_dir: PathBuf) -> Self {
        Self {
            config_dir,
            cache_dir,
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn lights_file(&self) -> PathBuf {
        self.config_dir.join("lights.json")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.cache_dir.join("lock")
    }
}

fn xdg_dir(variable: &str) -> Option<PathBuf> {
    let value = std::env::var_os(variable)?;
    let path = PathBuf::from(value);
    // El estándar XDG exige rutas absolutas; ignoramos valores relativos.
    path.is_absolute().then_some(path)
}

fn home_dir_from_env() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    home.is_absolute().then_some(home)
}

/// Capacidades conocidas de una luz.
///
/// El formato actual usa `cct_range: [min, max]`. El deserializador acepta
/// también los campos viejos `cct_min`/`cct_max` y los migra en memoria.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Capabilities {
    pub rgb: bool,
    pub cct_range: Option<[u16; 2]>,
    pub dimmable: bool,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            rgb: false,
            cct_range: None,
            dimmable: true,
        }
    }
}

impl<'de> Deserialize<'de> for Capabilities {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Repr {
            rgb: bool,
            cct_range: Option<[u16; 2]>,
            dimmable: Option<bool>,
            cct_min: Option<u16>,
            cct_max: Option<u16>,
        }

        let repr = Repr::deserialize(deserializer)?;
        let legacy_range = match (repr.cct_min, repr.cct_max) {
            (Some(min), Some(max)) => Some([min, max]),
            _ => None,
        };
        let cct_range = repr
            .cct_range
            .or(legacy_range)
            .filter(|[min, max]| min <= max);
        Ok(Self {
            rgb: repr.rgb,
            cct_range,
            dimmable: repr.dimmable.unwrap_or(true),
        })
    }
}

/// Una luz guardada en el inventario.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Light {
    /// Slug estable; no cambia al renombrar.
    pub id: String,
    pub name: String,
    /// MAC normalizada: 12 hex minúsculas, sin separadores.
    pub mac: String,
    pub room: String,
    pub group: Option<String>,
    pub order: u32,
    pub hidden: bool,
    pub last_ip: Option<String>,
    pub capabilities: Capabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fw_version: Option<String>,
    /// Campos que este binario todavía no conoce; se preservan al guardar.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
    /// Unix epoch en segundos.
    pub added_at: u64,
}

/// Ajustes de usuario editables en `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Settings {
    /// `all`, `group:<g>`, un id, un nombre o una MAC.
    pub target: String,
    pub hotkey_brightness_step: u8,
    pub alert: AlertDefaults,
    pub sync: SyncSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            target: DEFAULT_TARGET.to_string(),
            hotkey_brightness_step: DEFAULT_BRIGHTNESS_STEP,
            alert: AlertDefaults::default(),
            sync: SyncSettings::default(),
        }
    }
}

/// Valores por defecto para futuras alertas/notificaciones.
///
/// El horario define qué canales se usan durante el día y durante la noche:
/// la ventana nocturna empieza en `night_start` y termina en `night_end`
/// (exclusivo), y puede cruzar la medianoche. De día las alertas van solo al
/// teclado y de noche al foco (y al teclado).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AlertDefaults {
    pub color: String,
    pub temp: u16,
    pub dimming: u8,
    /// Hora (0..23) en la que empieza la ventana nocturna.
    pub night_start: u8,
    /// Hora (0..23) en la que termina la ventana nocturna.
    pub night_end: u8,
    /// De día: titilar el teclado.
    pub day_keyboard: bool,
    /// De día: pulsar el foco.
    pub day_lights: bool,
    /// De noche: titilar el teclado.
    pub night_keyboard: bool,
    /// De noche: pulsar el foco.
    pub night_lights: bool,
}

impl AlertDefaults {
    /// Corrige horas fuera de 0..23 usando los valores por defecto y avisa.
    /// Devuelve `true` si hubo que corregir algo.
    pub fn validate_schedule(&mut self) -> bool {
        let defaults = Self::default();
        let mut changed = false;
        if self.night_start > 23 {
            eprintln!(
                "openwiz: config.toml: alert.night_start={} fuera de 0..23; uso {}",
                self.night_start, defaults.night_start
            );
            self.night_start = defaults.night_start;
            changed = true;
        }
        if self.night_end > 23 {
            eprintln!(
                "openwiz: config.toml: alert.night_end={} fuera de 0..23; uso {}",
                self.night_end, defaults.night_end
            );
            self.night_end = defaults.night_end;
            changed = true;
        }
        changed
    }
}

impl Default for AlertDefaults {
    fn default() -> Self {
        Self {
            color: "#ff0000".to_string(),
            temp: 3000,
            dimming: 100,
            night_start: 21,
            night_end: 4,
            day_keyboard: true,
            day_lights: false,
            night_keyboard: true,
            night_lights: true,
        }
    }
}

/// Sincronización con el teclado AULA/openaula.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SyncSettings {
    pub enabled: bool,
    pub reverse: bool,
    pub colorful: String,
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            reverse: false,
            colorful: "dim_only".to_string(),
        }
    }
}

/// Contenido de `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub settings: Settings,
    /// Secciones que este binario todavía no conoce (`[network]`, `[ui]`, ...).
    #[serde(flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            settings: Settings::default(),
            extra: BTreeMap::new(),
        }
    }
}

/// Contenido de `lights.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LightsFile {
    #[serde(default = "default_schema_version", alias = "version")]
    pub schema_version: u32,
    #[serde(default)]
    pub lights: Vec<Light>,
    /// Campos raíz desconocidos; se preservan al guardar.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for LightsFile {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            lights: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum LightsRepr {
    Wrapped(LightsFile),
    Bare(Vec<Light>),
}

/// Store cargado en memoria. Guardar es explícito para no sorprender al usuario.
#[derive(Debug, Clone)]
pub struct Store {
    pub paths: Paths,
    pub config: Config,
    pub lights: LightsFile,
}

impl Store {
    pub fn load() -> Result<Self> {
        Self::load_from(Paths::from_env()?)
    }

    pub fn load_from(paths: Paths) -> Result<Self> {
        let mut config = match read_optional(&paths.config_file())? {
            Some(bytes) => {
                let text = String::from_utf8(bytes).context("config.toml no es UTF-8 válido")?;
                let mut config: Config =
                    toml::from_str(&text).context("no pude interpretar config.toml")?;
                if config.schema_version > CURRENT_SCHEMA_VERSION {
                    return Err(coded(
                        1,
                        format!(
                            "{}: schema_version {} no soportada (máximo {})",
                            paths.config_file().display(),
                            config.schema_version,
                            CURRENT_SCHEMA_VERSION
                        ),
                    ));
                }
                if config.schema_version == 0 {
                    config.schema_version = CURRENT_SCHEMA_VERSION;
                }
                config
            }
            None => Config::default(),
        };
        config.settings.alert.validate_schedule();

        let mut original_lights = None;
        let mut file_mtime = None;
        let mut needs_save = false;
        let lights = match read_optional(&paths.lights_file())? {
            Some(bytes) => {
                original_lights = Some(bytes.clone());
                file_mtime = fs::metadata(paths.lights_file())
                    .and_then(|metadata| metadata.modified())
                    .ok()
                    .and_then(system_time_to_unix);
                let raw: Value =
                    serde_json::from_slice(&bytes).context("no pude interpretar lights.json")?;

                let root_version = raw
                    .as_object()
                    .and_then(|object| {
                        object
                            .get("schema_version")
                            .or_else(|| object.get("version"))
                    })
                    .and_then(Value::as_u64);
                if let Some(version) = root_version
                    && version > u64::from(CURRENT_SCHEMA_VERSION)
                {
                    return Err(coded(
                        1,
                        format!(
                            "{}: schema_version {version} no soportada (máximo {CURRENT_SCHEMA_VERSION})",
                            paths.lights_file().display()
                        ),
                    ));
                }
                let legacy_version = raw.as_object().is_some_and(|object| {
                    object.contains_key("version") && !object.contains_key("schema_version")
                });
                let legacy_cct = contains_key(&raw, "cct_min") || contains_key(&raw, "cct_max");

                let mut file = match serde_json::from_value::<LightsRepr>(raw) {
                    Ok(LightsRepr::Wrapped(file)) => file,
                    Ok(LightsRepr::Bare(lights)) => {
                        needs_save = true;
                        LightsFile {
                            schema_version: CURRENT_SCHEMA_VERSION,
                            lights,
                            extra: BTreeMap::new(),
                        }
                    }
                    Err(error) => {
                        return Err(error).context("no pude interpretar lights.json");
                    }
                };
                if file.schema_version == 0 {
                    file.schema_version = CURRENT_SCHEMA_VERSION;
                    needs_save = true;
                }
                if file.schema_version > CURRENT_SCHEMA_VERSION {
                    return Err(coded(
                        1,
                        format!(
                            "{}: schema_version {} no soportada (máximo {})",
                            paths.lights_file().display(),
                            file.schema_version,
                            CURRENT_SCHEMA_VERSION
                        ),
                    ));
                }
                validate_light_macs(&file, &paths.lights_file())?;
                needs_save |= legacy_version || legacy_cct;
                file
            }
            None => LightsFile::default(),
        };

        let before = lights.clone();
        let mut store = Self {
            paths,
            config,
            lights,
        };
        store.migrate(file_mtime, now_unix());
        if before != store.lights {
            needs_save = true;
        }
        if needs_save {
            if let Some(bytes) = original_lights {
                write_timestamp_backup(&store.paths.lights_file(), &bytes)?;
            }
            store.save_lights()?;
        }
        Ok(store)
    }

    /// Completa campos faltantes de configuraciones viejas.
    pub fn migrate(&mut self, file_mtime: Option<u64>, now: u64) {
        if self.config.schema_version == 0 {
            self.config.schema_version = CURRENT_SCHEMA_VERSION;
        }
        self.config.settings.target = self.config.settings.target.trim().to_string();
        if self.config.settings.target.is_empty() {
            self.config.settings.target = DEFAULT_TARGET.to_string();
        }
        if self.config.settings.hotkey_brightness_step == 0 {
            self.config.settings.hotkey_brightness_step = DEFAULT_BRIGHTNESS_STEP;
        }
        self.lights.schema_version = CURRENT_SCHEMA_VERSION;

        // Primero deduplicamos MACs; conservamos la primera aparición.
        let mut seen_macs = HashSet::new();
        let mut deduped = Vec::new();
        for mut light in std::mem::take(&mut self.lights.lights) {
            let Some(mac) = normalize_mac(&light.mac) else {
                // load_from valida antes; esto es una red de seguridad.
                continue;
            };
            if !seen_macs.insert(mac.clone()) {
                eprintln!(
                    "openwiz: lights.json: MAC duplicada {} en «{}»; se descarta esta entrada",
                    mac, light.name
                );
                continue;
            }
            light.mac = mac;
            light.name = light.name.trim().to_string();
            light.room = light.room.trim().to_string();
            light.group = light
                .group
                .as_deref()
                .map(str::trim)
                .filter(|group| !group.is_empty())
                .map(str::to_string);
            light.model = light
                .model
                .map(|model| model.trim().to_string())
                .filter(|model| !model.is_empty());
            light.fw_version = light
                .fw_version
                .map(|version| version.trim().to_string())
                .filter(|version| !version.is_empty());
            deduped.push(light);
        }

        let mut used_names = HashSet::new();
        let mut used_ids = HashSet::new();
        let mut lights = Vec::with_capacity(deduped.len());
        for (index, mut light) in deduped.into_iter().enumerate() {
            if light.name.is_empty() {
                light.name = format!("WiZ {}", short_mac(&light.mac));
            }
            light.name = unique_migration_name(&light.name, &mut used_names);

            let base_id = if is_valid_id(&light.id) {
                light.id.clone()
            } else {
                slugify(&light.id)
            };
            let base_id = if base_id.is_empty() {
                slugify(&light.name)
            } else {
                base_id
            };
            let base_id = if base_id.is_empty() {
                "luz".to_string()
            } else {
                base_id
            };
            light.id = unique_id(&base_id, &used_ids);
            used_ids.insert(light.id.clone());

            if light.order == 0 {
                light.order = ((index + 1) * 10) as u32;
            }
            if light.added_at == 0 {
                light.added_at = file_mtime.unwrap_or(now);
            }
            lights.push(light);
        }

        lights.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
        });

        // M9: una IP solo puede pertenecer a una luz. Como ya está ordenado por
        // `order`, la primera aparición es la que conserva la IP.
        let mut seen_ips = HashSet::new();
        for light in &mut lights {
            if let Some(ip) = light.last_ip.take() {
                if seen_ips.insert(ip.clone()) {
                    light.last_ip = Some(ip);
                } else {
                    eprintln!(
                        "openwiz: lights.json: IP duplicada {ip} en «{}»; se quita de esta luz",
                        light.name
                    );
                }
            }
        }

        self.lights.lights = lights;
    }

    pub fn save_config(&self) -> Result<()> {
        let text =
            toml::to_string_pretty(&self.config).context("no pude serializar config.toml")?;
        atomic_write(&self.paths.config_file(), text.as_bytes())
            .context("no pude guardar config.toml")
    }

    pub fn save_lights(&self) -> Result<()> {
        let mut file = self.lights.clone();
        file.lights.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
        });
        let mut bytes =
            serde_json::to_vec_pretty(&file).context("no pude serializar lights.json")?;
        bytes.push(b'\n');
        atomic_write(&self.paths.lights_file(), &bytes).context("no pude guardar lights.json")
    }

    pub fn next_order(&self) -> u32 {
        self.lights
            .lights
            .iter()
            .map(|light| light.order)
            .max()
            .unwrap_or(0)
            .saturating_add(10)
    }

    pub fn find_by_mac(&self, mac: &str) -> Option<usize> {
        normalize_mac(mac)
            .and_then(|mac| self.lights.lights.iter().position(|light| light.mac == mac))
    }

    pub fn add_light(&mut self, mut light: Light) -> Result<usize> {
        light.mac = normalize_mac(&light.mac)
            .ok_or_else(|| coded(1, format!("MAC inválida «{}»", light.mac)))?;
        if self.find_by_mac(&light.mac).is_some() {
            return Err(coded(
                1,
                format!("ya existe una luz con la MAC {}", light.mac),
            ));
        }
        let name = validate_name(&light.name, &self.lights.lights, None)?;
        let id = unique_id(&slugify(&name), &self.id_set());
        light.id = if id.is_empty() {
            unique_id("luz", &self.id_set())
        } else {
            id
        };
        light.name = name;
        if light.order == 0 {
            light.order = self.next_order();
        }
        if light.added_at == 0 {
            light.added_at = now_unix();
        }
        self.lights.lights.push(light);
        Ok(self.lights.lights.len() - 1)
    }

    fn id_set(&self) -> HashSet<String> {
        self.lights
            .lights
            .iter()
            .map(|light| light.id.clone())
            .collect()
    }
}

/// MAC canónica: 12 caracteres hex en minúsculas, con separadores `:` o `-`
/// opcionales. Cualquier otro carácter invalida la entrada.
pub fn normalize_mac(input: &str) -> Option<String> {
    let mut mac = String::with_capacity(12);
    for character in input.chars() {
        if character.is_ascii_hexdigit() {
            mac.push(character.to_ascii_lowercase());
        } else if character != ':' && character != '-' {
            return None;
        }
    }
    (mac.len() == 12).then_some(mac)
}

fn short_mac(mac: &str) -> &str {
    if mac.len() == 12 {
        mac.get(8..).unwrap_or("????")
    } else {
        "????"
    }
}

fn validate_light_macs(file: &LightsFile, path: &Path) -> Result<()> {
    for (index, light) in file.lights.iter().enumerate() {
        if normalize_mac(&light.mac).is_none() {
            return Err(coded(
                1,
                format!(
                    "{}: entrada {} tiene una MAC inválida «{}» (se esperan 12 hex)",
                    path.display(),
                    index + 1,
                    light.mac
                ),
            ));
        }
    }
    Ok(())
}

fn unique_migration_name(name: &str, used: &mut HashSet<String>) -> String {
    let base = truncate_chars(name.trim(), MAX_NAME_CHARS);
    let base = if base.is_empty() {
        "WiZ".to_string()
    } else {
        base
    };
    let mut candidate = base.clone();
    let mut suffix = 2;
    while used.contains(&candidate.to_lowercase()) {
        let suffix_text = format!(" ({suffix})");
        let keep = MAX_NAME_CHARS.saturating_sub(suffix_text.chars().count());
        candidate = format!("{}{}", truncate_chars(&base, keep), suffix_text);
        suffix += 1;
    }
    used.insert(candidate.to_lowercase());
    candidate
}

fn is_valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    match chars.next() {
        Some(character) if character.is_ascii_lowercase() || character.is_ascii_digit() => {}
        _ => return false,
    }
    chars.all(|character| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
    })
}

/// Slug ASCII estable para ids.
pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(character.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    slug
}

/// Genera un id único con sufijo numérico cuando hace falta.
pub fn unique_id(base: &str, used: &HashSet<String>) -> String {
    let base = if base.is_empty() { "luz" } else { base };
    if !used.contains(base) {
        return base.to_string();
    }
    for suffix in 2.. {
        let candidate = format!("{base}-{suffix}");
        if !used.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Nombre visible único (case-insensitive), recortado a 40 caracteres.
pub fn unique_display_name(base: &str, lights: &[Light]) -> String {
    let base = base.trim();
    let base = if base.is_empty() { "WiZ" } else { base };
    let mut candidate = truncate_chars(base, MAX_NAME_CHARS);
    let mut suffix = 2;
    while lights
        .iter()
        .any(|light| light.name.eq_ignore_ascii_case(&candidate))
    {
        let suffix_text = format!(" {suffix}");
        let keep = MAX_NAME_CHARS.saturating_sub(suffix_text.chars().count());
        candidate = format!("{}{}", truncate_chars(base, keep), suffix_text);
        suffix += 1;
    }
    candidate
}

/// Nombre sugerido para una luz recién descubierta.
pub fn suggested_name(module: &str, mac: &str, lights: &[Light]) -> String {
    let short = short_mac(mac);
    let module = module.trim();
    let base = if module.is_empty() {
        format!("WiZ {short}")
    } else {
        format!("{module} {short}")
    };
    unique_display_name(&base, lights)
}

/// Valida y devuelve el nombre limpio.
pub fn validate_name(name: &str, lights: &[Light], exclude: Option<usize>) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(coded(1, "el nombre no puede estar vacío"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(coded(
            1,
            format!("el nombre no puede superar los {MAX_NAME_CHARS} caracteres"),
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(coded(
            1,
            "el nombre no puede contener caracteres de control",
        ));
    }
    if lights
        .iter()
        .enumerate()
        .any(|(index, light)| Some(index) != exclude && light.name.eq_ignore_ascii_case(name))
    {
        return Err(coded(1, format!("ya existe una luz llamada «{name}»")));
    }
    Ok(name.to_string())
}

/// Escribe bytes de forma atómica y deja `<archivo>.bak` si ya existía.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "ruta sin directorio padre"))?;
    fs::create_dir_all(parent)?;

    if path.exists() {
        fs::copy(path, backup_path(path))?;
    }

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("openwiz");
    let nonce = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{file_name}.tmp-{}-{nonce}", std::process::id()));

    let result = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        if let Ok(directory) = File::open(parent) {
            directory.sync_all()?;
        }
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// `<archivo>.bak`, conservando la extensión original.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

/// `<archivo>.bak.<unix>`, copia previa a una migración.
pub fn timestamp_backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".bak.{}", now_unix()));
    PathBuf::from(name)
}

fn write_timestamp_backup(path: &Path, bytes: &[u8]) -> Result<()> {
    let backup = timestamp_backup_path(path);
    fs::write(&backup, bytes)
        .with_context(|| format!("no pude crear el backup {}", backup.display()))
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("no pude leer {}", path.display())),
    }
}

fn contains_key(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(map) => {
            map.contains_key(key) || map.values().any(|value| contains_key(value, key))
        }
        Value::Array(items) => items.iter().any(|value| contains_key(value, key)),
        _ => false,
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn system_time_to_unix(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_paths() -> Paths {
        let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("openwiz-test-{}-{nonce}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        Paths::new(root.join("config"), root.join("cache"))
    }

    fn temp_light(name: &str, mac: &str) -> Light {
        Light {
            id: slugify(name),
            name: name.to_string(),
            mac: mac.to_string(),
            last_ip: Some("192.168.100.12".to_string()),
            ..Default::default()
        }
    }

    fn cleanup(paths: &Paths) {
        if let Some(root) = paths.config_dir.parent() {
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    fn macs_are_normalized() {
        assert_eq!(
            normalize_mac("A8:BB:50:FA:61:F0").as_deref(),
            Some("a8bb50fa61f0")
        );
        assert_eq!(
            normalize_mac("a8bb50fa61f0").as_deref(),
            Some("a8bb50fa61f0")
        );
        assert_eq!(normalize_mac("a8:bb:50"), None);
    }

    #[test]
    fn slug_is_stable_and_unique() {
        assert_eq!(slugify("Luz Cocina"), "luz-cocina");
        assert_eq!(slugify("  ¡Hola, mundo!  "), "hola-mundo");
        assert_eq!(slugify("--"), "");
        let used = HashSet::from(["luz".to_string(), "luz-2".to_string()]);
        assert_eq!(unique_id("luz", &used), "luz-3");
    }

    #[test]
    fn names_are_validated() {
        let lights = vec![
            temp_light("Sala", "a8bb50fa61f0"),
            temp_light("Cocina", "a8bb50fa61f1"),
        ];
        assert!(validate_name("", &lights, None).is_err());
        assert!(validate_name("   ", &lights, None).is_err());
        assert!(validate_name(&"x".repeat(41), &lights, None).is_err());
        assert!(validate_name("a\nb", &lights, None).is_err());
        assert!(validate_name("sala", &lights, None).is_err());
        assert!(validate_name("sala", &lights, Some(0)).is_ok());
        assert_eq!(
            validate_name("  Escritorio  ", &lights, None).unwrap(),
            "Escritorio"
        );
    }

    #[test]
    fn suggested_names_are_unique_and_short() {
        let lights = vec![temp_light("ESP01_SHRGB1C_31 61f0", "a8bb50fa61f0")];
        let name = suggested_name("ESP01_SHRGB1C_31", "a8bb50fa61f0", &lights);
        assert_eq!(name, "ESP01_SHRGB1C_31 61f0 2");
        assert!(name.chars().count() <= MAX_NAME_CHARS);
    }

    #[test]
    fn config_and_lights_roundtrip() {
        let paths = temp_paths();
        let mut store = Store::load_from(paths.clone()).unwrap();
        assert_eq!(store.config.settings.target, "all");
        store.config.settings.target = "group:sala".to_string();
        store.config.settings.hotkey_brightness_step = 20;
        let mut light = temp_light("Sala", "A8:BB:50:FA:61:F0");
        light.capabilities = Capabilities {
            rgb: true,
            cct_range: Some([2200, 6500]),
            dimmable: true,
        };
        store.add_light(light).unwrap();
        store.save_config().unwrap();
        store.save_lights().unwrap();
        // Segunda escritura: deja los backups .bak.
        store.save_config().unwrap();
        store.save_lights().unwrap();

        let loaded = Store::load_from(paths.clone()).unwrap();
        assert_eq!(loaded.config.settings.target, "group:sala");
        assert_eq!(loaded.config.settings.hotkey_brightness_step, 20);
        assert_eq!(loaded.lights.lights.len(), 1);
        assert_eq!(loaded.lights.lights[0].mac, "a8bb50fa61f0");
        assert_eq!(loaded.lights.lights[0].id, "sala");
        assert!(!loaded.lights.lights[0].hidden);

        assert!(paths.config_file().with_extension("toml.bak").exists());
        assert!(paths.lights_file().with_extension("json.bak").exists());
        cleanup(&paths);
    }

    #[test]
    fn atomic_write_leaves_backup_and_no_temp() {
        let paths = temp_paths();
        let file = paths.config_dir.join("data.txt");
        atomic_write(&file, b"primero").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"primero");
        atomic_write(&file, b"segundo").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"segundo");
        let backup = backup_path(&file);
        assert_eq!(fs::read(&backup).unwrap(), b"primero");
        let leftovers: Vec<_> = fs::read_dir(paths.config_dir.as_path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "quedaron temporales: {leftovers:?}");
        cleanup(&paths);
    }

    #[test]
    fn migrates_bare_array_and_missing_fields() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(
            paths.lights_file(),
            br#"[{"name":"Vieja","mac":"A8:BB:50:FA:61:F0","last_ip":"192.168.100.12"}]"#,
        )
        .unwrap();
        let store = Store::load_from(paths.clone()).unwrap();
        let light = &store.lights.lights[0];
        assert_eq!(light.id, "vieja");
        assert_eq!(light.mac, "a8bb50fa61f0");
        assert_eq!(light.order, 10);
        assert!(!light.hidden);
        assert!(!light.capabilities.rgb);
        assert!(light.capabilities.dimmable);
        let disk = fs::read_to_string(paths.lights_file()).unwrap();
        assert!(
            disk.contains("\"schema_version\""),
            "el array se migra a objeto: {disk}"
        );
        assert!(!disk.contains("\"version\":"));
        assert!(backup_path(&paths.lights_file()).exists());
        cleanup(&paths);
    }

    #[test]
    fn migrates_legacy_cct_fields_on_load() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(
            paths.lights_file(),
            br#"{"version":1,"lights":[{
                "id":"sala","name":"Sala","mac":"a8bb50fa61f0",
                "capabilities":{"rgb":true,"cct_min":2200,"cct_max":6500}
            }]}"#,
        )
        .unwrap();

        let store = Store::load_from(paths.clone()).unwrap();
        let capabilities = &store.lights.lights[0].capabilities;
        assert_eq!(capabilities.cct_range, Some([2200, 6500]));
        assert!(capabilities.rgb);
        assert!(capabilities.dimmable);

        let disk = fs::read_to_string(paths.lights_file()).unwrap();
        assert!(disk.contains("\"cct_range\""), "quedó: {disk}");
        assert!(!disk.contains("cct_min"), "quedó: {disk}");
        assert!(!disk.contains("cct_max"), "quedó: {disk}");
        let backup = fs::read_to_string(backup_path(&paths.lights_file())).unwrap();
        assert!(backup.contains("cct_min"));
        cleanup(&paths);
    }

    #[test]
    fn invalid_cct_range_is_discarded() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(
            paths.lights_file(),
            br#"{"version":1,"lights":[{
                "id":"sala","name":"Sala","mac":"a8bb50fa61f0",
                "capabilities":{"cct_min":6500,"cct_max":2200}
            }]}"#,
        )
        .unwrap();

        let store = Store::load_from(paths.clone()).unwrap();
        assert_eq!(store.lights.lights[0].capabilities.cct_range, None);
        cleanup(&paths);
    }

    #[test]
    fn duplicate_ids_are_migrated() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(
            paths.lights_file(),
            br#"{"version":1,"lights":[
                {"id":"luz","name":"Uno","mac":"a8bb50fa61f0"},
                {"id":"luz","name":"Dos","mac":"a8bb50fa61f1"}
            ]}"#,
        )
        .unwrap();
        let store = Store::load_from(paths.clone()).unwrap();
        assert_eq!(store.lights.lights[0].id, "luz");
        assert_eq!(store.lights.lights[1].id, "luz-2");
        cleanup(&paths);
    }

    #[test]
    fn duplicate_ips_keep_the_lowest_order() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(
            paths.lights_file(),
            br#"{"schema_version":1,"lights":[
                {"id":"alto","name":"Alto","mac":"a8bb50fa61f0","order":20,"last_ip":"192.0.2.10"},
                {"id":"bajo","name":"Bajo","mac":"a8bb50fa61f1","order":10,"last_ip":"192.0.2.10"}
            ]}"#,
        )
        .unwrap();
        let store = Store::load_from(paths.clone()).unwrap();
        assert_eq!(store.lights.lights[0].id, "bajo");
        assert_eq!(
            store.lights.lights[0].last_ip.as_deref(),
            Some("192.0.2.10")
        );
        assert_eq!(store.lights.lights[1].id, "alto");
        assert_eq!(store.lights.lights[1].last_ip, None);
        cleanup(&paths);
    }

    #[test]
    fn rejects_duplicate_mac() {
        let paths = temp_paths();
        let mut store = Store::load_from(paths.clone()).unwrap();
        store.add_light(temp_light("Sala", "a8bb50fa61f0")).unwrap();
        let error = store
            .add_light(temp_light("Otra", "A8:BB:50:FA:61:F0"))
            .unwrap_err();
        assert_eq!(crate::exit_code(&error), 1);
        cleanup(&paths);
    }

    #[test]
    fn invalid_mac_is_a_controlled_error_without_writes() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();
        let original = r#"{"lights":[{"mac":"😀ab","name":""}]}"#;
        fs::write(paths.lights_file(), original).unwrap();

        let error = Store::load_from(paths.clone()).unwrap_err();
        assert_eq!(crate::exit_code(&error), 1);
        let message = error.to_string();
        assert!(message.contains("MAC inválida"), "{message}");
        assert!(message.contains("lights.json"), "{message}");

        assert_eq!(fs::read(paths.lights_file()).unwrap(), original.as_bytes());
        let backups: Vec<_> = fs::read_dir(&paths.config_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().contains(".bak"))
            .collect();
        assert!(backups.is_empty(), "no debía escribir backups: {backups:?}");
        cleanup(&paths);
    }

    #[test]
    fn short_mac_is_safe_for_multibyte_input() {
        assert_eq!(short_mac("a8bb50fa61f0"), "61f0");
        assert_eq!(short_mac("😀ab"), "????");
        assert_eq!(short_mac(""), "????");
    }

    #[test]
    fn empty_name_with_valid_mac_gets_default_name() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(
            paths.lights_file(),
            br#"{"version":1,"lights":[{"mac":"a8bb50fa61f0","name":""}]}"#,
        )
        .unwrap();

        let store = Store::load_from(paths.clone()).unwrap();
        assert_eq!(store.lights.lights[0].name, "WiZ 61f0");
        cleanup(&paths);
    }

    #[test]
    fn schema_versions_are_migrated_and_forward_checked() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();

        // `version` viejo -> `schema_version`.
        fs::write(paths.lights_file(), br#"{"version":1,"lights":[]}"#).unwrap();
        let store = Store::load_from(paths.clone()).unwrap();
        assert_eq!(store.lights.schema_version, CURRENT_SCHEMA_VERSION);
        let disk = fs::read_to_string(paths.lights_file()).unwrap();
        assert!(disk.contains("\"schema_version\""), "{disk}");
        assert!(!disk.contains("\"version\":"), "{disk}");

        // Versión futura: error sin escribir.
        let future = br#"{"schema_version":2,"lights":[]}"#;
        fs::write(paths.lights_file(), future).unwrap();
        let error = Store::load_from(paths.clone()).unwrap_err();
        assert_eq!(crate::exit_code(&error), 1);
        assert!(error.to_string().contains("schema_version 2"));
        assert_eq!(fs::read(paths.lights_file()).unwrap(), future);

        // Config con versión futura: error sin escribir.
        let config = b"schema_version = 2\n\n[settings]\ntarget = \"all\"\n";
        fs::write(paths.config_file(), config).unwrap();
        fs::write(paths.lights_file(), br#"{"schema_version":1,"lights":[]}"#).unwrap();
        let error = Store::load_from(paths.clone()).unwrap_err();
        assert_eq!(crate::exit_code(&error), 1);
        assert!(error.to_string().contains("config.toml"));
        assert_eq!(fs::read(paths.config_file()).unwrap(), config);

        cleanup(&paths);
    }

    #[test]
    fn unknown_fields_survive_save() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(
            paths.lights_file(),
            br#"{
                "version": 1,
                "sync": {"enabled": true},
                "lights": [{
                    "id": "sala",
                    "name": "Sala",
                    "mac": "a8bb50fa61f0",
                    "favorite": true,
                    "custom": {"x": 1}
                }]
            }"#,
        )
        .unwrap();
        fs::write(
            paths.config_file(),
            "schema_version = 1\n\n[settings]\ntarget = \"all\"\n\n[network]\nssid = \"casa\"\n\n[ui]\ntheme = \"dark\"\n",
        )
        .unwrap();

        let store = Store::load_from(paths.clone()).unwrap();
        store.save_lights().unwrap();
        store.save_config().unwrap();

        let lights: Value =
            serde_json::from_slice(&fs::read(paths.lights_file()).unwrap()).unwrap();
        assert_eq!(lights["sync"]["enabled"], Value::Bool(true));
        assert_eq!(lights["lights"][0]["favorite"], Value::Bool(true));
        assert_eq!(lights["lights"][0]["custom"]["x"], Value::from(1));

        let config: toml::Value =
            toml::from_str(&fs::read_to_string(paths.config_file()).unwrap()).unwrap();
        assert_eq!(config["network"]["ssid"].as_str(), Some("casa"));
        assert_eq!(config["ui"]["theme"].as_str(), Some("dark"));
        assert_eq!(config["schema_version"].as_integer(), Some(1));
        cleanup(&paths);
    }

    #[test]
    fn missing_config_schema_is_persisted_on_next_save() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(paths.config_file(), "[settings]\ntarget = \"all\"\n").unwrap();

        let store = Store::load_from(paths.clone()).unwrap();
        assert_eq!(store.config.schema_version, CURRENT_SCHEMA_VERSION);
        store.save_config().unwrap();
        let config: toml::Value =
            toml::from_str(&fs::read_to_string(paths.config_file()).unwrap()).unwrap();
        assert_eq!(
            config["schema_version"].as_integer(),
            Some(i64::from(CURRENT_SCHEMA_VERSION))
        );
        cleanup(&paths);
    }

    #[test]
    fn invalid_alert_schedule_falls_back_to_defaults() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(
            paths.config_file(),
            "[settings.alert]\nnight_start = 24\nnight_end = 200\n",
        )
        .unwrap();

        let store = Store::load_from(paths.clone()).unwrap();
        let alert = &store.config.settings.alert;
        assert_eq!(alert.night_start, 21);
        assert_eq!(alert.night_end, 4);
        assert!(alert.day_keyboard);
        assert!(!alert.day_lights);
        assert!(alert.night_keyboard);
        assert!(alert.night_lights);
        cleanup(&paths);
    }

    #[test]
    fn missing_alert_schedule_uses_defaults() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(paths.config_file(), "[settings]\ntarget = \"all\"\n").unwrap();

        let store = Store::load_from(paths.clone()).unwrap();
        let alert = &store.config.settings.alert;
        assert_eq!(alert.night_start, 21);
        assert_eq!(alert.night_end, 4);
        assert!(alert.night_keyboard);
        assert!(alert.night_lights);
        cleanup(&paths);
    }

    #[test]
    fn full_migration_dedupes_names_macs_and_ids() {
        let paths = temp_paths();
        fs::create_dir_all(&paths.config_dir).unwrap();
        let original = br#"{"version":1,"lights":[
            {"id":"Bad_ID!","name":"Sala","mac":"a8bb50fa61f0","order":0,"added_at":0,"favorite":true},
            {"id":"Bad_ID!","name":"SALA","mac":"a8bb50fa61f0","order":0,"added_at":0},
            {"id":"nodo","name":"Sala","mac":"a8bb50fa61f1","order":0,"added_at":0},
            {"id":"OK-id","name":"Otra","mac":"a8bb50fa61f2","order":50,"added_at":5}
        ]}"#;
        fs::write(paths.lights_file(), original).unwrap();

        let store = Store::load_from(paths.clone()).unwrap();
        assert_eq!(store.lights.lights.len(), 3);
        assert_eq!(store.lights.lights[0].name, "Sala");
        assert_eq!(store.lights.lights[0].id, "bad-id");
        assert_eq!(store.lights.lights[0].order, 10);
        assert!(store.lights.lights[0].added_at > 0);
        assert_eq!(store.lights.lights[1].name, "Sala (2)");
        assert_eq!(store.lights.lights[1].id, "nodo");
        assert_eq!(store.lights.lights[1].order, 20);
        assert_eq!(store.lights.lights[2].name, "Otra");
        assert_eq!(store.lights.lights[2].id, "ok-id");
        assert_eq!(store.lights.lights[2].order, 50);
        assert_eq!(store.lights.lights[2].added_at, 5);
        assert_eq!(store.next_order(), 60);

        let disk: Value = serde_json::from_slice(&fs::read(paths.lights_file()).unwrap()).unwrap();
        assert_eq!(disk["schema_version"], Value::from(1));
        assert_eq!(disk["lights"].as_array().unwrap().len(), 3);
        assert_eq!(disk["lights"][0]["favorite"], Value::Bool(true));

        let timestamp_backups: Vec<_> = fs::read_dir(&paths.config_dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("lights.json.bak.")
            })
            .collect();
        assert_eq!(timestamp_backups.len(), 1);
        assert_eq!(fs::read(timestamp_backups[0].path()).unwrap(), original);
        cleanup(&paths);
    }
}
