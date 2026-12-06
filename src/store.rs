//! Persistencia en `$XDG_CONFIG_HOME/openwiz`.
//!
//! La configuración principal vive en `config.toml` y el inventario de luces en
//! `lights.json`. Las escrituras son atómicas y dejan un backup `.bak`.

use std::{
    collections::HashSet,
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

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Rutas que usa la aplicación. Se pueden inyectar en tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl Paths {
    /// Respeta `XDG_CONFIG_HOME` y `XDG_CACHE_HOME`; si no están definidos usa
    /// los directorios estándar de `dirs`.
    pub fn from_env() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let config_root = xdg_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let cache_root = xdg_dir("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
        Self {
            config_dir: config_root.join("openwiz"),
            cache_dir: cache_root.join("openwiz"),
        }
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
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            target: DEFAULT_TARGET.to_string(),
            hotkey_brightness_step: DEFAULT_BRIGHTNESS_STEP,
            alert: AlertDefaults::default(),
        }
    }
}

/// Valores por defecto para futuras alertas/notificaciones.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AlertDefaults {
    pub color: String,
    pub temp: u16,
    pub dimming: u8,
}

impl Default for AlertDefaults {
    fn default() -> Self {
        Self {
            color: "#ff0000".to_string(),
            temp: 3000,
            dimming: 100,
        }
    }
}

/// Contenido de `config.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    pub settings: Settings,
}

/// Contenido de `lights.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LightsFile {
    pub version: u32,
    pub lights: Vec<Light>,
}

impl Default for LightsFile {
    fn default() -> Self {
        Self {
            version: 1,
            lights: Vec::new(),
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
        Self::load_from(Paths::from_env())
    }

    pub fn load_from(paths: Paths) -> Result<Self> {
        let config = match read_optional(&paths.config_file())? {
            Some(bytes) => {
                let text = String::from_utf8(bytes).context("config.toml no es UTF-8 válido")?;
                toml::from_str(&text).context("no pude interpretar config.toml")?
            }
            None => Config::default(),
        };

        let mut needs_save = false;
        let lights = match read_optional(&paths.lights_file())? {
            Some(bytes) => {
                let raw: Value =
                    serde_json::from_slice(&bytes).context("no pude interpretar lights.json")?;
                let legacy_cct = contains_key(&raw, "cct_min") || contains_key(&raw, "cct_max");
                let file = match serde_json::from_value::<LightsRepr>(raw) {
                    Ok(LightsRepr::Wrapped(file)) => file,
                    Ok(LightsRepr::Bare(lights)) => {
                        needs_save = true;
                        LightsFile { version: 1, lights }
                    }
                    Err(error) => {
                        return Err(error).context("no pude interpretar lights.json");
                    }
                };
                needs_save |= legacy_cct;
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
        store.migrate();
        if before != store.lights {
            needs_save = true;
        }
        if needs_save && store.paths.lights_file().exists() {
            // Migración en disco: deja backup y escribe con rename atómico.
            store.save_lights()?;
        }
        Ok(store)
    }

    /// Completa campos faltantes de configuraciones viejas.
    pub fn migrate(&mut self) {
        self.config.settings.target = self.config.settings.target.trim().to_string();
        if self.config.settings.target.is_empty() {
            self.config.settings.target = DEFAULT_TARGET.to_string();
        }
        if self.config.settings.hotkey_brightness_step == 0 {
            self.config.settings.hotkey_brightness_step = DEFAULT_BRIGHTNESS_STEP;
        }

        let mut used_ids = HashSet::new();
        for (index, light) in self.lights.lights.iter_mut().enumerate() {
            if let Some(mac) = normalize_mac(&light.mac) {
                light.mac = mac;
            }
            light.name = light.name.trim().to_string();
            light.room = light.room.trim().to_string();
            light.group = light
                .group
                .as_deref()
                .map(str::trim)
                .filter(|group| !group.is_empty())
                .map(str::to_string);

            if light.name.is_empty() {
                light.name = format!("WiZ {}", short_mac(&light.mac));
            }

            if light.id.trim().is_empty() {
                let base = slugify(&light.name);
                let base = if base.is_empty() {
                    format!("luz-{}", index + 1)
                } else {
                    base
                };
                light.id = unique_id(&base, &used_ids);
            } else if used_ids.contains(&light.id) || slugify(&light.id).is_empty() {
                light.id = unique_id(&slugify(&light.id), &used_ids);
            }
            used_ids.insert(light.id.clone());

            if light.order == 0 {
                light.order = (index + 1) as u32;
            }
        }
    }

    pub fn save_config(&self) -> Result<()> {
        let text =
            toml::to_string_pretty(&self.config).context("no pude serializar config.toml")?;
        atomic_write(&self.paths.config_file(), text.as_bytes())
            .context("no pude guardar config.toml")
    }

    pub fn save_lights(&self) -> Result<()> {
        let mut bytes =
            serde_json::to_vec_pretty(&self.lights).context("no pude serializar lights.json")?;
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
            + 1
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

/// MAC canónica: 12 caracteres hex en minúsculas.
pub fn normalize_mac(input: &str) -> Option<String> {
    let mac: String = input
        .chars()
        .filter(|character| character.is_ascii_hexdigit())
        .map(|character| character.to_ascii_lowercase())
        .collect();
    (mac.len() == 12).then_some(mac)
}

fn short_mac(mac: &str) -> &str {
    if mac.len() >= 4 {
        &mac[mac.len() - 4..]
    } else {
        "????"
    }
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
        assert_eq!(light.order, 1);
        assert!(!light.hidden);
        assert!(!light.capabilities.rgb);
        assert!(light.capabilities.dimmable);
        let disk = fs::read_to_string(paths.lights_file()).unwrap();
        assert!(
            disk.contains("\"version\""),
            "el array se migra a objeto: {disk}"
        );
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
}
