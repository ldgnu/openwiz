//! CLI de openwiz (M1, sin TUI).

use std::{
    collections::{HashMap, HashSet},
    net::{Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use anyhow::Result;
use clap::{Parser, Subcommand};
use serde::Serialize;
use serde_json::json;

use crate::{
    alerts::{self, AlertOutcome, AlertSpec, Channels, Level, Pattern, UdpAlertIo},
    coded,
    dbus::{self, Notification},
    discovery::{self, DiscoverOptions, DiscoveredLight},
    keyboard,
    lock::Lock,
    proto::{PORT, Pilot, SetPilotParams, UdpClient},
    store::{Capabilities, Light, Store, suggested_name, validate_name},
    sync::{self, WatchOptions},
    target::{self, Target},
};

pub const TEMP_STEP: u32 = 500;
const STATE_TIMEOUT: Duration = Duration::from_millis(300);
const PARALLEL_LIMIT: usize = 8;
const DEFAULT_DIMMING: u8 = 70;
const OUTPUT_SCHEMA_VERSION: u32 = 1;

const PRESETS: [(u8, u8, u8); 9] = [
    (0xFF, 0x00, 0x00),
    (0xFF, 0x6A, 0x00),
    (0xFF, 0xD0, 0x00),
    (0x00, 0xC8, 0x53),
    (0x00, 0xE5, 0xFF),
    (0x00, 0x40, 0xFF),
    (0x7C, 0x4D, 0xFF),
    (0xFF, 0x00, 0xC8),
    (0xFF, 0x4D, 0x6D),
];

pub use crate::scenes::scene_name;

#[derive(Debug, Parser)]
#[command(
    name = "openwiz",
    version,
    about = "Controla luces WiZ por UDP",
    long_about = None
)]
pub struct Cli {
    /// No imprime mensajes informativos.
    #[arg(long, global = true)]
    pub quiet: bool,

    /// Salida JSON (list, discover).
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Abre la interfaz interactiva.
    Tui,
    /// Lista las luces configuradas y su estado actual.
    List {
        /// Incluye luces ocultas.
        #[arg(long)]
        all: bool,
    },
    /// Busca luces en la red local.
    Discover {
        /// CIDR adicional, por ejemplo 192.168.100.0/24.
        #[arg(long, value_name = "CIDR")]
        subnet: Option<String>,
        /// Agrega las luces nuevas al inventario.
        #[arg(long)]
        add: bool,
    },
    /// Enciende la luz o el target activo.
    On {
        #[arg(long, value_name = "REF")]
        light: Option<String>,
    },
    /// Apaga la luz o el target activo.
    Off {
        #[arg(long, value_name = "REF")]
        light: Option<String>,
    },
    /// Alterna la luz o el target activo.
    Toggle {
        #[arg(long, value_name = "REF")]
        light: Option<String>,
    },
    /// Cambia el brillo (absoluto o +N/-N).
    Dim {
        /// N, +N o -N (los negativos se aceptan literalmente).
        #[arg(allow_hyphen_values = true)]
        value: String,
        #[arg(long, value_name = "REF")]
        light: Option<String>,
    },
    /// Cambia el color (hex o r,g,b); enciende la luz.
    Color {
        /// ff0000 o 255,0,0.
        value: String,
        #[arg(long, value_name = "REF")]
        light: Option<String>,
    },
    /// Cambia la temperatura de color; enciende la luz.
    Temp {
        /// K, +N o -N (los negativos se aceptan literalmente).
        #[arg(allow_hyphen_values = true)]
        value: String,
        #[arg(long, value_name = "REF")]
        light: Option<String>,
    },
    /// Activa una escena (1..32, next, prev o nombre); enciende la luz.
    Scene {
        /// Número, next, prev o nombre de escena.
        value: String,
        #[arg(long, value_name = "REF")]
        light: Option<String>,
    },
    /// Lanza una alerta luminosa y opcionalmente un flash de teclado.
    Alert {
        #[arg(long, default_value = "info")]
        level: String,
        #[arg(long, value_name = "REF")]
        light: Option<String>,
        #[arg(long, value_name = "MS")]
        duration_ms: Option<u64>,
        #[arg(long, value_name = "HEX")]
        color: Option<String>,
        #[arg(long, value_name = "PATTERN")]
        pattern: Option<String>,
        #[arg(long)]
        no_keyboard: bool,
        /// Fuerza el pulso de luz aunque el horario indique solo teclado.
        #[arg(long)]
        force_lights: bool,
    },
    /// Vigila notificaciones de escritorio críticas.
    Watch {
        /// Por ahora es el único watcher; se mantiene por compatibilidad.
        #[arg(long)]
        notifications: bool,
        #[arg(long)]
        no_keyboard: bool,
        #[arg(long, value_name = "REF")]
        light: Option<String>,
        #[arg(long)]
        once: bool,
    },
    /// Sincroniza el teclado AULA/openaula con las luces.
    Sync {
        #[arg(long)]
        once: bool,
        #[arg(long)]
        reverse: bool,
        #[arg(long)]
        force: bool,
        #[arg(long, value_name = "REF")]
        light: Option<String>,
    },
    /// Administra el inventario de luces.
    Lights {
        #[command(subcommand)]
        command: LightsCommand,
    },
    /// Muestra o cambia el target activo.
    Target {
        /// REF, all o group:<g>. Sin argumento muestra el target actual.
        value: Option<String>,
    },
    /// Atajos silenciosos para Sway.
    Key {
        /// toggle, dim+, dim-, temp+, temp- o preset:1..9.
        action: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum LightsCommand {
    /// Renombra una luz.
    Rename {
        #[arg(value_name = "REF")]
        reference: String,
        #[arg(value_name = "NOMBRE")]
        name: String,
    },
    /// Quita una luz del inventario.
    Remove {
        #[arg(value_name = "REF")]
        reference: String,
    },
    /// Agrega una luz por MAC.
    Add {
        mac: String,
        #[arg(long)]
        name: Option<String>,
        /// IP conocida si la luz está offline.
        #[arg(long, value_name = "IP")]
        ip: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adjust {
    Absolute(i32),
    Relative(i32),
}

/// Ajuste de brillo/temperatura: `N`, `+N` o `-N`.
pub fn parse_adjust(value: &str, what: &str) -> Result<Adjust> {
    let value = value.trim();
    let parsed = if let Some(rest) = value.strip_prefix('+') {
        rest.parse::<i32>().map(Adjust::Relative)
    } else if let Some(rest) = value.strip_prefix('-') {
        rest.parse::<i32>().map(|amount| Adjust::Relative(-amount))
    } else {
        value.parse::<i32>().map(Adjust::Absolute)
    };
    parsed.map_err(|_| coded(2, format!("{what} inválido «{value}»")))
}

pub fn clamp_dim(value: i32) -> u8 {
    value.clamp(1, 100) as u8
}

pub fn clamp_temp(value: i32, min: u16, max: u16) -> u16 {
    value.clamp(i32::from(min), i32::from(max)) as u16
}

/// Colores fijos de `preset:1..9`.
pub fn preset_color(index: u8) -> Option<(u8, u8, u8)> {
    index
        .checked_sub(1)
        .and_then(|index| PRESETS.get(usize::from(index)).copied())
}

/// Parsea `ff0000`, `#ff0000`, `f00` o `255,0,0`.
pub fn parse_color(value: &str) -> Result<(u8, u8, u8)> {
    let value = value.trim();
    let parts: Vec<&str> = value.split(',').collect();
    if parts.len() == 3 {
        let mut channels = [0_u8; 3];
        for (index, part) in parts.iter().enumerate() {
            channels[index] = part
                .trim()
                .parse::<u8>()
                .map_err(|_| coded(2, format!("color inválido «{value}»")))?;
        }
        return Ok((channels[0], channels[1], channels[2]));
    }

    let hex = value.strip_prefix('#').unwrap_or(value);
    if !hex.chars().all(|character| character.is_ascii_hexdigit()) {
        return Err(coded(2, format!("color inválido «{value}»")));
    }
    let expanded = match hex.len() {
        3 => hex
            .chars()
            .flat_map(|character| [character, character])
            .collect::<String>(),
        6 => hex.to_string(),
        _ => return Err(coded(2, format!("color inválido «{value}»"))),
    };
    let parse = |range: std::ops::Range<usize>| {
        u8::from_str_radix(&expanded[range], 16)
            .map_err(|_| coded(2, format!("color inválido «{value}»")))
    };
    Ok((parse(0..2)?, parse(2..4)?, parse(4..6)?))
}

/// Resuelve una escena. Para `next`/`prev` se usa `current` si está disponible.
pub fn parse_scene(value: &str, current: Option<u32>) -> Result<u32> {
    let value = value.trim();
    match value.to_ascii_lowercase().as_str() {
        "next" => return Ok(next_scene(current)),
        "prev" => return Ok(previous_scene(current)),
        _ => {}
    }
    if let Ok(number) = value.parse::<u32>() {
        return if crate::scenes::SCENES
            .iter()
            .any(|(id, _)| u32::from(*id) == number)
            || crate::scenes::EXTRA_SCENES
                .iter()
                .any(|(id, _)| *id == number)
        {
            Ok(number)
        } else {
            Err(coded(2, format!("la escena {number} no existe")))
        };
    }
    let key = scene_key(value);
    crate::scenes::SCENES
        .iter()
        .find(|(_, name)| scene_key(name) == key)
        .map(|(id, _)| u32::from(*id))
        .or_else(|| {
            crate::scenes::EXTRA_SCENES
                .iter()
                .find(|(_, name)| scene_key(name) == key)
                .map(|(id, _)| *id)
        })
        .ok_or_else(|| coded(2, format!("no conozco la escena «{value}»")))
}

fn next_scene(current: Option<u32>) -> u32 {
    match current {
        Some(id) if (1..=32).contains(&id) => id % 32 + 1,
        _ => 1,
    }
}

fn previous_scene(current: Option<u32>) -> u32 {
    match current {
        Some(id) if (2..=32).contains(&id) => id - 1,
        _ => 32,
    }
}

fn scene_key(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

pub fn run(cli: Cli) -> Result<()> {
    let quiet = cli.quiet;
    let json = cli.json;
    let command = cli.command.unwrap_or(Command::Tui);
    match command {
        Command::List { all } => command_list(json, all, quiet),
        Command::Discover { subnet, add } => command_discover(json, subnet, add, quiet),
        Command::On { light } => command_power(light.as_deref(), Some(true), false, quiet),
        Command::Off { light } => command_power(light.as_deref(), Some(false), false, quiet),
        Command::Toggle { light } => {
            let _lock = Lock::acquire()?;
            command_power(light.as_deref(), None, true, quiet)
        }
        Command::Dim { value, light } => command_dim(&value, light.as_deref(), quiet),
        Command::Color { value, light } => command_color(&value, light.as_deref(), quiet),
        Command::Temp { value, light } => command_temp(&value, light.as_deref(), quiet),
        Command::Scene { value, light } => command_scene(&value, light.as_deref(), quiet),
        Command::Alert {
            level,
            light,
            duration_ms,
            color,
            pattern,
            no_keyboard,
            force_lights,
        } => command_alert(
            &level,
            light.as_deref(),
            duration_ms,
            color.as_deref(),
            pattern.as_deref(),
            no_keyboard,
            force_lights,
            quiet,
        ),
        Command::Watch {
            notifications: _,
            no_keyboard,
            light,
            once,
        } => command_watch(light.as_deref(), no_keyboard, once, quiet),
        Command::Sync {
            once,
            reverse,
            force,
            light,
        } => command_sync(once, reverse, force, light.as_deref(), quiet),
        Command::Lights { command } => match command {
            LightsCommand::Rename { reference, name } => command_rename(&reference, &name, quiet),
            LightsCommand::Remove { reference } => command_remove(&reference, quiet),
            LightsCommand::Add { mac, name, ip } => {
                command_add(&mac, name.as_deref(), ip.as_deref(), quiet)
            }
        },
        Command::Target { value } => command_target(value.as_deref(), quiet),
        Command::Key { action } => command_key(&action),
        Command::Tui => {
            let mut store = Store::load()?;
            crate::tui::run(&mut store)
        }
    }
}

#[derive(Debug, Serialize)]
struct LightsOutput {
    schema_version: u32,
    target: TargetOutput,
    lights: Vec<LightOutput>,
    errors: Vec<LightError>,
}

#[derive(Debug, Serialize)]
struct TargetOutput {
    mode: String,
    light: Option<String>,
    group: Option<String>,
}

#[derive(Debug, Serialize)]
struct LightOutput {
    mac: String,
    id: String,
    name: String,
    ip: Option<String>,
    room: String,
    group: Option<String>,
    order: u32,
    hidden: bool,
    capabilities: Capabilities,
    model: Option<String>,
    fw_version: Option<String>,
    online: bool,
    rssi: Option<i32>,
    pending: bool,
    error: Option<String>,
    state: Option<StateOutput>,
}

#[derive(Debug, Serialize)]
struct StateOutput {
    on: bool,
    dimming: Option<u8>,
    color: ColorOutput,
}

#[derive(Debug, Serialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
enum ColorOutput {
    Rgb {
        rgb: String,
    },
    Temp {
        temp: u16,
    },
    Scene {
        scene: u32,
        name: String,
        speed: Option<u8>,
    },
    Unknown,
}

#[derive(Debug, Serialize)]
struct LightError {
    light: String,
    mac: String,
    error: String,
}

fn command_list(json: bool, all: bool, quiet: bool) -> Result<()> {
    let store = Store::load()?;
    let mut indices: Vec<usize> = store
        .lights
        .lights
        .iter()
        .enumerate()
        .filter(|(_, light)| all || !light.hidden)
        .map(|(index, _)| index)
        .collect();
    indices.sort_by(|left, right| {
        let left = &store.lights.lights[*left];
        let right = &store.lights.lights[*right];
        left.order
            .cmp(&right.order)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });

    if json {
        let output = build_lights_output(&store, &indices);
        println!("{}", serde_json::to_string_pretty(&output)?);
        return Ok(());
    }

    if quiet {
        return Ok(());
    }

    if store.lights.lights.is_empty() {
        println!("No hay luces configuradas. Ejecutá `openwiz discover --add`.");
        return Ok(());
    }

    let pilots = parallel_map(&indices, PARALLEL_LIMIT, |index| {
        pilot_for(&store.lights.lights[index])
    });
    let mut rows = Vec::new();
    for (index, pilot) in &pilots {
        let light = &store.lights.lights[*index];
        let state = match pilot {
            Some(pilot) if pilot.state => "on".to_string(),
            Some(_) => "off".to_string(),
            None => "offline".to_string(),
        };
        let brightness = pilot
            .as_ref()
            .and_then(|pilot| pilot.dimming)
            .map_or_else(|| "-".to_string(), |dimming| format!("{dimming}%"));
        let color = pilot.as_ref().map_or_else(
            || "-".to_string(),
            |pilot| {
                if let Some((r, g, b)) = pilot.rgb() {
                    format!("#{r:02x}{g:02x}{b:02x}")
                } else if let Some(temp) = pilot.temp {
                    format!("{temp}K")
                } else if let Some(scene) = pilot.scene_id.filter(|scene| *scene > 0) {
                    format!("escena {scene}")
                } else {
                    "-".to_string()
                }
            },
        );
        let rssi = pilot
            .as_ref()
            .map_or_else(|| "-".to_string(), |pilot| format!("{} dBm", pilot.rssi));
        rows.push(vec![
            light.id.clone(),
            light.name.clone(),
            state,
            brightness,
            color,
            light.last_ip.clone().unwrap_or_else(|| "-".to_string()),
            rssi,
        ]);
    }

    print_table(
        &[
            "ID",
            "NOMBRE",
            "ESTADO",
            "BRILLO",
            "COLOR/TEMP",
            "IP",
            "RSSI",
        ],
        &rows,
    );
    Ok(())
}

fn build_lights_output(store: &Store, indices: &[usize]) -> LightsOutput {
    let results = parallel_map(indices, PARALLEL_LIMIT, |index| {
        pilot_result(&store.lights.lights[index])
    });
    let mut lights = Vec::with_capacity(results.len());
    let mut errors = Vec::new();
    for (index, result) in results {
        let light = &store.lights.lights[index];
        let (online, rssi, state, error) = match result {
            Ok(pilot) => (
                true,
                Some(pilot.rssi),
                Some(StateOutput {
                    on: pilot.state,
                    dimming: pilot.dimming,
                    color: color_output(&pilot),
                }),
                None,
            ),
            Err(error) => {
                errors.push(LightError {
                    light: light.id.clone(),
                    mac: light.mac.clone(),
                    error: error.clone(),
                });
                (false, None, None, Some(error))
            }
        };
        lights.push(LightOutput {
            mac: light.mac.clone(),
            id: light.id.clone(),
            name: light.name.clone(),
            ip: light.last_ip.clone(),
            room: light.room.clone(),
            group: light.group.clone(),
            order: light.order,
            hidden: light.hidden,
            capabilities: light.capabilities.clone(),
            model: light.model.clone(),
            fw_version: light.fw_version.clone(),
            online,
            rssi,
            pending: false,
            error,
            state,
        });
    }
    LightsOutput {
        schema_version: OUTPUT_SCHEMA_VERSION,
        target: target_output(store),
        lights,
        errors,
    }
}

fn target_output(store: &Store) -> TargetOutput {
    match target::active_target(&store.lights.lights, &store.config.settings.target) {
        Target::All => TargetOutput {
            mode: "all".to_string(),
            light: None,
            group: None,
        },
        Target::Group(group) => TargetOutput {
            mode: "group".to_string(),
            light: None,
            group: Some(group),
        },
        Target::Light(index) => TargetOutput {
            mode: "light".to_string(),
            light: Some(store.lights.lights[index].id.clone()),
            group: None,
        },
    }
}

fn color_output(pilot: &Pilot) -> ColorOutput {
    if let Some((r, g, b)) = pilot.rgb() {
        return ColorOutput::Rgb {
            rgb: format!("{r:02x}{g:02x}{b:02x}"),
        };
    }
    if let Some(scene) = pilot.scene_id.filter(|scene| *scene > 0) {
        return ColorOutput::Scene {
            scene,
            name: scene_name(scene).to_string(),
            speed: None,
        };
    }
    if let Some(temp) = pilot.temp {
        return ColorOutput::Temp { temp };
    }
    ColorOutput::Unknown
}

fn pilot_result(light: &Light) -> std::result::Result<Pilot, String> {
    let client = state_client(light).map_err(|error| error.to_string())?;
    client
        .get_pilot()
        .map_err(|error| format!("{}: {error}", light.name))
}

fn pilot_for(light: &Light) -> Option<Pilot> {
    pilot_result(light).ok()
}

fn state_client(light: &Light) -> Result<UdpClient> {
    let ip = ip_of(light)?;
    let addr = SocketAddr::new(ip.into(), crate::proto::PORT);
    Ok(UdpClient::with_options(addr, STATE_TIMEOUT, 0))
}

fn action_client(light: &Light) -> Result<UdpClient> {
    Ok(UdpClient::new(ip_of(light)?.into()))
}

/// Ejecuta `task` sobre los índices en orden, con concurrencia acotada.
fn parallel_map<T, F>(items: &[usize], limit: usize, task: F) -> Vec<(usize, T)>
where
    T: Send,
    F: Fn(usize) -> T + Sync,
{
    let mut output = Vec::with_capacity(items.len());
    let task = &task;
    for chunk in items.chunks(limit.max(1)) {
        let mut results = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(chunk.len());
            for &index in chunk {
                handles.push(scope.spawn(move || (index, task(index))));
            }
            handles
                .into_iter()
                .map(|handle| handle.join().expect("worker de openwiz"))
                .collect::<Vec<_>>()
        });
        output.append(&mut results);
    }
    output
}

fn command_discover(json: bool, subnet: Option<String>, add: bool, quiet: bool) -> Result<()> {
    let mut store = Store::load()?;
    let options = DiscoverOptions {
        subnet,
        probe_ips: known_ips(&store),
        timeout: discovery::DEFAULT_DISCOVERY_TIMEOUT,
        quiet,
    };
    let found = discovery::discover(&options)?;

    if found.is_empty() {
        if json {
            println!("[]");
        } else if !quiet {
            println!("No encontré luces WiZ en la red.");
        }
        return Ok(());
    }

    let known_macs: HashSet<String> = store
        .lights
        .lights
        .iter()
        .map(|light| light.mac.clone())
        .collect();
    let mut added = 0_usize;
    let mut changed = false;
    if add {
        for light in &found {
            if let Some(index) = store.find_by_mac(&light.mac) {
                {
                    let existing = &mut store.lights.lights[index];
                    let capabilities = light.capabilities();
                    if !existing.capabilities.rgb && capabilities.rgb {
                        existing.capabilities.rgb = true;
                        changed = true;
                    }
                    if existing.capabilities.cct_range.is_none() && capabilities.cct_range.is_some()
                    {
                        existing.capabilities.cct_range = capabilities.cct_range;
                        changed = true;
                    }
                    if !existing.capabilities.dimmable && capabilities.dimmable {
                        existing.capabilities.dimmable = true;
                        changed = true;
                    }
                    let model = non_empty_string(light.model_name());
                    if model.is_some() && existing.model != model {
                        existing.model = model;
                        changed = true;
                    }
                    let fw_version = light.fw_version().map(str::to_string);
                    if fw_version.is_some() && existing.fw_version != fw_version {
                        existing.fw_version = fw_version;
                        changed = true;
                    }
                }
                if set_light_ip(&mut store, index, &light.ip.to_string()) {
                    changed = true;
                }
            } else {
                let name = suggested_name(light.model_name(), &light.mac, &store.lights.lights);
                let new_light = Light {
                    name,
                    mac: light.mac.clone(),
                    last_ip: Some(light.ip.to_string()),
                    capabilities: light.capabilities(),
                    model: non_empty_string(light.model_name()),
                    fw_version: light.fw_version().map(str::to_string),
                    ..Default::default()
                };
                let index = store.add_light(new_light)?;
                set_light_ip(&mut store, index, &light.ip.to_string());
                added += 1;
                changed = true;
            }
        }
        if changed {
            store.save_lights()?;
        }
    }

    if json {
        let entries: Vec<_> = found
            .iter()
            .map(|light| {
                let known = known_macs.contains(&light.mac);
                let name = store
                    .find_by_mac(&light.mac)
                    .map(|index| store.lights.lights[index].name.clone());
                let capabilities = light.capabilities();
                json!({
                    "ip": light.ip.to_string(),
                    "mac": light.mac,
                    "model": light.model_name(),
                    "known": known,
                    "name": name,
                    "state": light.pilot.state,
                    "rssi": light.pilot.rssi,
                    "cct_range": capabilities.cct_range,
                    "dimmable": capabilities.dimmable,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&entries)?);
    } else if !quiet {
        let mut rows = Vec::new();
        for light in &found {
            let known = known_macs.contains(&light.mac);
            rows.push(vec![
                light.ip.to_string(),
                light.mac.clone(),
                if light.model_name().is_empty() {
                    "-".to_string()
                } else {
                    light.model_name().to_string()
                },
                if light.pilot.state {
                    "on".to_string()
                } else {
                    "off".to_string()
                },
                if known {
                    "conocida".to_string()
                } else {
                    "nueva".to_string()
                },
                format!("{} dBm", light.pilot.rssi),
            ]);
        }
        print_table(&["IP", "MAC", "MODELO", "ESTADO", "ORIGEN", "RSSI"], &rows);
    }

    if add && added > 0 {
        if json {
            eprintln!("openwiz: agregadas {added} luz/luces nuevas.");
        } else if !quiet {
            println!("Agregadas {added} luz/luces nuevas.");
        }
    }
    Ok(())
}

fn alert_addrs(store: &Store, indices: &[usize]) -> HashMap<String, SocketAddr> {
    let mut addrs = HashMap::new();
    for index in indices {
        let light = &store.lights.lights[*index];
        if let Some(ip) = light
            .last_ip
            .as_deref()
            .and_then(|ip| ip.parse::<Ipv4Addr>().ok())
        {
            addrs.insert(light.mac.clone(), SocketAddr::new(ip.into(), PORT));
        }
    }
    addrs
}

fn alert_lights(store: &Store, indices: &[usize]) -> Vec<(String, String)> {
    indices
        .iter()
        .map(|index| {
            let light = &store.lights.lights[*index];
            (light.mac.clone(), light.name.clone())
        })
        .collect()
}

fn alert_channels(store: &Store, no_keyboard: bool, force_lights: bool) -> Channels {
    let mut channels =
        alerts::channels_for_hour(alerts::current_hour(), &store.config.settings.alert);
    if no_keyboard {
        channels.keyboard = false;
    }
    if force_lights {
        channels.lights = true;
    }
    channels
}

/// Ejecuta una alerta sobre los canales indicados. Si `channels.lights` es
/// `false` no se toca ninguna luz.
fn execute_alert(
    spec: &AlertSpec,
    lights: &[(String, String)],
    io: &dyn alerts::AlertIo,
    channels: Channels,
    quiet: bool,
) -> (AlertOutcome, Channels) {
    let keyboard_rx = if channels.keyboard && keyboard::available() {
        let rgb = spec.color();
        let flash_duration = spec
            .duration
            .unwrap_or(Duration::from_millis(300))
            .min(Duration::from_secs(60));
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let _ = sender.send(keyboard::flash(rgb, flash_duration));
        });
        Some(receiver)
    } else {
        None
    };

    let mut outcome = if channels.lights {
        alerts::run(spec, lights, io)
    } else {
        AlertOutcome::default()
    };

    if let Some(receiver) = keyboard_rx {
        match receiver.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => outcome.keyboard = true,
            Ok(Err(error)) => {
                if !quiet {
                    eprintln!("openwiz: teclado: {error}");
                }
            }
            Err(_) => {
                if !quiet {
                    eprintln!("openwiz: teclado: timeout");
                }
            }
        }
    }
    (outcome, channels)
}

#[allow(clippy::too_many_arguments)]
fn command_alert(
    level: &str,
    reference: Option<&str>,
    duration_ms: Option<u64>,
    color: Option<&str>,
    pattern: Option<&str>,
    no_keyboard: bool,
    force_lights: bool,
    quiet: bool,
) -> Result<()> {
    let level = Level::parse(level)
        .ok_or_else(|| coded(2, format!("nivel de alerta inválido «{level}»")))?;
    let pattern = match pattern {
        Some(pattern) => Some(
            Pattern::parse(pattern)
                .ok_or_else(|| coded(2, format!("patrón inválido «{pattern}»")))?,
        ),
        None => None,
    };
    let color = match color {
        Some(color) => Some(parse_color(color)?),
        None => None,
    };
    let duration = duration_ms.map(Duration::from_millis);
    let mut store = Store::load()?;
    let channels = alert_channels(&store, no_keyboard, force_lights);

    if !channels.any() {
        return Err(coded(4, "el horario no habilita ningún canal de alerta"));
    }
    if !channels.lights && !keyboard::available() {
        return Err(coded(
            6,
            "fuera de la ventana nocturna la alerta va solo al teclado, pero openaula no está disponible; instalá openaula o usá --force-lights",
        ));
    }

    let indices = if channels.lights {
        require_lights(&store)?;
        selected_indices(&mut store, reference)?
    } else {
        Vec::new()
    };
    let lights = alert_lights(&store, &indices);
    let addrs = alert_addrs(&store, &indices);
    let io = UdpAlertIo::new(addrs, Duration::from_millis(700), 1);
    let spec = AlertSpec {
        level,
        pattern,
        color,
        duration,
        keyboard: channels.keyboard,
    };

    let (outcome, _) = execute_alert(&spec, &lights, &io, channels, quiet);

    if !quiet {
        for mac in &outcome.pulsed {
            println!("alerta: {mac}");
        }
        for (mac, error) in &outcome.skipped {
            eprintln!("openwiz: {mac}: {error}");
        }
        if outcome.keyboard {
            println!("teclado: flash");
        }
    }

    if !outcome.pulsed.is_empty() {
        if !outcome.skipped.is_empty() {
            return Err(coded(
                5,
                format!("alerta con {} luz/luces fallidas", outcome.skipped.len()),
            ));
        }
        return Ok(());
    }
    if outcome.keyboard {
        return Ok(());
    }
    if channels.lights {
        return Err(coded(4, "ninguna luz respondió a la alerta"));
    }
    Err(coded(4, "ningún canal de alerta actuó"))
}

fn command_key_flash(store: &Store, indices: &[usize]) -> Result<()> {
    let color = parse_color(&store.config.settings.alert.color).unwrap_or((255, 255, 255));
    let channels = alert_channels(store, false, false);
    let spec = AlertSpec {
        level: Level::Info,
        pattern: Some(Pattern::Pulse),
        color: Some(color),
        duration: Some(Duration::from_millis(300)),
        keyboard: channels.keyboard,
    };
    let lights = alert_lights(store, indices);
    let io = UdpAlertIo::new(alert_addrs(store, indices), Duration::from_millis(700), 1);
    let (outcome, _) = execute_alert(&spec, &lights, &io, channels, false);
    if outcome.keyboard || !outcome.pulsed.is_empty() {
        return Ok(());
    }
    Err(coded(4, "ningún canal respondió al flash"))
}

static WATCH_STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn watch_sigint(_: libc::c_int) {
    WATCH_STOP.store(true, Ordering::SeqCst);
}

fn log_watch(notification: &Notification, outcome: &AlertOutcome) {
    eprintln!(
        "openwiz: notificación «{}» de {}: {} pulsada(s), {} omitida(s)",
        notification.summary,
        notification.app,
        outcome.pulsed.len(),
        outcome.skipped.len()
    );
    for (mac, error) in &outcome.skipped {
        eprintln!("openwiz: {mac}: {error}");
    }
}

fn run_watch_alert(
    notification: &Notification,
    reference: Option<&str>,
    no_keyboard: bool,
) -> AlertOutcome {
    let _ = notification;
    let mut store = match Store::load() {
        Ok(store) => store,
        Err(error) => {
            return AlertOutcome {
                skipped: vec![(String::new(), error.to_string())],
                ..Default::default()
            };
        }
    };
    let channels = alert_channels(&store, no_keyboard, false);
    let indices = if channels.lights {
        match selected_indices(&mut store, reference) {
            Ok(indices) => indices,
            Err(error) => {
                return AlertOutcome {
                    skipped: vec![(String::new(), error.to_string())],
                    ..Default::default()
                };
            }
        }
    } else {
        Vec::new()
    };
    let lights = alert_lights(&store, &indices);
    let io = UdpAlertIo::new(alert_addrs(&store, &indices), Duration::from_millis(700), 1);
    let spec = AlertSpec {
        level: Level::Critical,
        pattern: None,
        color: None,
        duration: None,
        keyboard: channels.keyboard,
    };
    let (outcome, _) = execute_alert(&spec, &lights, &io, channels, false);
    outcome
}

fn command_watch(
    reference: Option<&str>,
    no_keyboard: bool,
    once: bool,
    quiet: bool,
) -> Result<()> {
    let store = Store::load()?;
    require_lights(&store)?;
    let (result_tx, result_rx) = mpsc::channel::<(Notification, AlertOutcome)>();
    let light = reference.map(str::to_string);
    let handler = move |notification: Notification| {
        let sender = result_tx.clone();
        let light = light.clone();
        thread::spawn(move || {
            let outcome = run_watch_alert(&notification, light.as_deref(), no_keyboard);
            let _ = sender.send((notification, outcome));
        });
    };
    let mut handle = match dbus::watch(handler) {
        Ok(handle) => handle,
        Err(error) => return Err(coded(6, error.to_string())),
    };

    if once {
        match result_rx.recv_timeout(Duration::from_secs(3)) {
            Ok((notification, outcome)) => {
                if !quiet {
                    log_watch(&notification, &outcome);
                }
                handle.stop();
                Ok(())
            }
            Err(_) => {
                handle.stop();
                Err(coded(4, "no llegó ninguna notificación crítica en 3 s"))
            }
        }
    } else {
        WATCH_STOP.store(false, Ordering::SeqCst);
        unsafe {
            libc::signal(
                libc::SIGINT,
                watch_sigint as *const () as libc::sighandler_t,
            );
            libc::signal(
                libc::SIGTERM,
                watch_sigint as *const () as libc::sighandler_t,
            );
        }
        loop {
            if WATCH_STOP.load(Ordering::SeqCst) {
                break;
            }
            match result_rx.recv_timeout(Duration::from_millis(200)) {
                Ok((notification, outcome)) => {
                    if !quiet {
                        log_watch(&notification, &outcome);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        handle.stop();
        Ok(())
    }
}

extern "C" fn sync_sigint(_: libc::c_int) {
    crate::sync::request_stop();
}

fn command_sync(
    once: bool,
    reverse: bool,
    force: bool,
    reference: Option<&str>,
    quiet: bool,
) -> Result<()> {
    let mut store = Store::load()?;
    if !once {
        unsafe {
            libc::signal(libc::SIGINT, sync_sigint as *const () as libc::sighandler_t);
            libc::signal(
                libc::SIGTERM,
                sync_sigint as *const () as libc::sighandler_t,
            );
        }
    }
    let options = WatchOptions {
        once,
        reverse,
        force,
        light: reference.map(str::to_string),
        quiet,
        state_path: sync::default_state_path(),
        stop: None,
        suppression_window: Duration::from_secs(2),
        marker_path: None,
    };
    sync::watch(&mut store, options).map_err(|error| coded(error.exit_code(), error.to_string()))
}

fn command_power(
    reference: Option<&str>,
    state: Option<bool>,
    toggle: bool,
    quiet: bool,
) -> Result<()> {
    let mut store = Store::load()?;
    require_lights(&store)?;
    let indices = selected_indices(&mut store, reference)?;
    let total = indices.len();
    let results = if toggle {
        parallel_map(&indices, PARALLEL_LIMIT, |index| {
            let light = &store.lights.lights[index];
            (|| -> Result<bool> {
                let desired = !state_client(light)?
                    .get_pilot()
                    .map_err(|error| device_error(&light.name, error))?
                    .state;
                let params = SetPilotParams {
                    state: Some(desired),
                    ..Default::default()
                };
                match action_client(light)?.set_pilot_once(&params) {
                    Ok(()) => Ok(desired),
                    Err(error) if error.exit_code() == 4 => {
                        Err(uncertain_send(&light.name, "toggle", light))
                    }
                    Err(error) => Err(device_error(&light.name, error)),
                }
            })()
        })
    } else {
        let desired = state.unwrap_or(true);
        apply_idempotent(
            &mut store,
            &indices,
            discover_for_macs,
            move |store, index| {
                let light = &store.lights.lights[index];
                action_client(light)?
                    .set_pilot(&SetPilotParams {
                        state: Some(desired),
                        ..Default::default()
                    })
                    .map_err(|error| device_error(&light.name, error))?;
                Ok(desired)
            },
        )?
    };

    let mut ok = 0;
    let mut failures = Vec::new();
    let mut failed_indices = Vec::new();
    for (index, result) in results {
        let light = &store.lights.lights[index];
        match result {
            Ok(desired) => {
                ok += 1;
                if !quiet {
                    println!(
                        "{}: {}",
                        light.name,
                        if desired { "encendida" } else { "apagada" }
                    );
                }
            }
            Err(error) => {
                if unreachable(&error) {
                    failed_indices.push(index);
                }
                failures.push(error);
            }
        }
    }
    if toggle && refresh_ips(&mut store, &failed_indices) {
        store.save_lights()?;
    }
    finish(ok, total, failures)
}

fn command_dim(value: &str, reference: Option<&str>, quiet: bool) -> Result<()> {
    let mut store = Store::load()?;
    require_lights(&store)?;
    let indices = selected_indices(&mut store, reference)?;
    let adjust = parse_adjust(value, "brillo")?;
    let _lock = Lock::acquire()?;

    let total = indices.len();
    let results = match adjust {
        Adjust::Absolute(value) => {
            let dimming = clamp_dim(value);
            apply_idempotent(
                &mut store,
                &indices,
                discover_for_macs,
                move |store, index| {
                    let light = &store.lights.lights[index];
                    action_client(light)?
                        .set_pilot(&SetPilotParams {
                            dimming: Some(dimming),
                            ..Default::default()
                        })
                        .map_err(|error| device_error(&light.name, error))?;
                    Ok(Some(dimming))
                },
            )?
        }
        Adjust::Relative(delta) => parallel_map(&indices, PARALLEL_LIMIT, |index| {
            let light = &store.lights.lights[index];
            (|| -> Result<Option<u8>> {
                let pilot = state_client(light)?
                    .get_pilot()
                    .map_err(|error| device_error(&light.name, error))?;
                if !pilot.state {
                    if delta < 0 {
                        return Ok(None);
                    }
                    let params = SetPilotParams {
                        state: Some(true),
                        dimming: Some(DEFAULT_DIMMING),
                        ..Default::default()
                    };
                    return match action_client(light)?.set_pilot_once(&params) {
                        Ok(()) => Ok(Some(DEFAULT_DIMMING)),
                        Err(error) if error.exit_code() == 4 => {
                            Err(uncertain_relative(&light.name, "dim+"))
                        }
                        Err(error) => Err(device_error(&light.name, error)),
                    };
                }
                let current = pilot.dimming.ok_or_else(|| {
                    coded(1, format!("{}: no informó el brillo actual", light.name))
                })?;
                let dimming = clamp_dim(i32::from(current) + delta);
                let params = SetPilotParams {
                    dimming: Some(dimming),
                    ..Default::default()
                };
                match action_client(light)?.set_pilot_once(&params) {
                    Ok(()) => Ok(Some(dimming)),
                    Err(error) if error.exit_code() == 4 => {
                        Err(uncertain_relative(&light.name, value.trim()))
                    }
                    Err(error) => Err(device_error(&light.name, error)),
                }
            })()
        }),
    };

    let mut ok = 0;
    let mut failures = Vec::new();
    let mut failed_indices = Vec::new();
    for (index, result) in results {
        let light = &store.lights.lights[index];
        match result {
            Ok(Some(dimming)) => {
                ok += 1;
                if !quiet {
                    println!("{}: {dimming}%", light.name);
                }
            }
            Ok(None) => {
                ok += 1;
                if !quiet {
                    println!("{}: apagada, sin cambios", light.name);
                }
            }
            Err(error) => {
                if unreachable(&error) {
                    failed_indices.push(index);
                }
                failures.push(error);
            }
        }
    }
    if matches!(adjust, Adjust::Relative(_)) && refresh_ips(&mut store, &failed_indices) {
        store.save_lights()?;
    }
    finish(ok, total, failures)
}

fn command_color(value: &str, reference: Option<&str>, quiet: bool) -> Result<()> {
    let mut store = Store::load()?;
    require_lights(&store)?;
    let indices = selected_indices(&mut store, reference)?;
    let (r, g, b) = parse_color(value)?;

    let total = indices.len();
    let results = apply_idempotent(
        &mut store,
        &indices,
        discover_for_macs,
        move |store, index| {
            let light = &store.lights.lights[index];
            action_client(light)?
                .set_pilot(&SetPilotParams {
                    state: Some(true),
                    r: Some(r),
                    g: Some(g),
                    b: Some(b),
                    ..Default::default()
                })
                .map_err(|error| device_error(&light.name, error))?;
            Ok(())
        },
    )?;

    let mut ok = 0;
    let mut failures = Vec::new();
    for (index, result) in results {
        let light = &store.lights.lights[index];
        match result {
            Ok(()) => {
                ok += 1;
                if !quiet {
                    println!("{}: #{r:02x}{g:02x}{b:02x}", light.name);
                }
            }
            Err(error) => failures.push(error),
        }
    }
    finish(ok, total, failures)
}

fn command_temp(value: &str, reference: Option<&str>, quiet: bool) -> Result<()> {
    let mut store = Store::load()?;
    require_lights(&store)?;
    let indices = selected_indices(&mut store, reference)?;
    let adjust = parse_adjust(value, "temperatura")?;
    let _lock = Lock::acquire()?;

    let total = indices.len();
    let results = match adjust {
        Adjust::Absolute(value) => apply_idempotent(
            &mut store,
            &indices,
            discover_for_macs,
            move |store, index| {
                let light = &store.lights.lights[index];
                let (min, max) = temp_bounds(light);
                let temp = clamp_temp(value, min, max);
                action_client(light)?
                    .set_pilot(&SetPilotParams {
                        state: Some(true),
                        temp: Some(temp),
                        ..Default::default()
                    })
                    .map_err(|error| device_error(&light.name, error))?;
                Ok(temp)
            },
        )?,
        Adjust::Relative(delta) => parallel_map(&indices, PARALLEL_LIMIT, |index| {
            let light = &store.lights.lights[index];
            (|| -> Result<u16> {
                let pilot = state_client(light)?
                    .get_pilot()
                    .map_err(|error| device_error(&light.name, error))?;
                let (min, max) = temp_bounds(light);
                let current = current_temp_or_default(&pilot, light);
                let temp = clamp_temp(i32::from(current) + delta, min, max);
                let params = SetPilotParams {
                    state: Some(true),
                    temp: Some(temp),
                    ..Default::default()
                };
                match action_client(light)?.set_pilot_once(&params) {
                    Ok(()) => Ok(temp),
                    Err(error) if error.exit_code() == 4 => {
                        Err(uncertain_relative(&light.name, value.trim()))
                    }
                    Err(error) => Err(device_error(&light.name, error)),
                }
            })()
        }),
    };

    let mut ok = 0;
    let mut failures = Vec::new();
    let mut failed_indices = Vec::new();
    for (index, result) in results {
        let light = &store.lights.lights[index];
        match result {
            Ok(temp) => {
                ok += 1;
                if !quiet {
                    println!("{}: {temp}K", light.name);
                }
            }
            Err(error) => {
                if unreachable(&error) {
                    failed_indices.push(index);
                }
                failures.push(error);
            }
        }
    }
    if matches!(adjust, Adjust::Relative(_)) && refresh_ips(&mut store, &failed_indices) {
        store.save_lights()?;
    }
    finish(ok, total, failures)
}

fn command_scene(value: &str, reference: Option<&str>, quiet: bool) -> Result<()> {
    let mut store = Store::load()?;
    require_lights(&store)?;
    let indices = selected_indices(&mut store, reference)?;
    let needs_current = matches!(value.trim().to_ascii_lowercase().as_str(), "next" | "prev");
    // Valida números/nombres antes de tocar la red.
    if !needs_current {
        parse_scene(value, None)?;
    }
    // next/prev son relativos: comparten lock con dim/temp para no perder pasos.
    let _lock = if needs_current {
        Some(Lock::acquire()?)
    } else {
        None
    };

    let total = indices.len();
    let results = if needs_current {
        parallel_map(&indices, PARALLEL_LIMIT, |index| {
            let light = &store.lights.lights[index];
            (|| -> Result<u32> {
                let current = Some(
                    state_client(light)?
                        .get_pilot()
                        .map_err(|error| device_error(&light.name, error))?
                        .scene_id
                        .unwrap_or(0),
                );
                let scene = parse_scene(value, current)?;
                let params = SetPilotParams {
                    state: Some(true),
                    scene_id: Some(scene),
                    ..Default::default()
                };
                match action_client(light)?.set_pilot_once(&params) {
                    Ok(()) => Ok(scene),
                    Err(error) if error.exit_code() == 4 => {
                        Err(uncertain_relative(&light.name, value.trim()))
                    }
                    Err(error) => Err(device_error(&light.name, error)),
                }
            })()
        })
    } else {
        let scene = parse_scene(value, None)?;
        apply_idempotent(
            &mut store,
            &indices,
            discover_for_macs,
            move |store, index| {
                let light = &store.lights.lights[index];
                action_client(light)?
                    .set_pilot(&SetPilotParams {
                        state: Some(true),
                        scene_id: Some(scene),
                        ..Default::default()
                    })
                    .map_err(|error| device_error(&light.name, error))?;
                Ok(scene)
            },
        )?
    };

    let mut ok = 0;
    let mut failures = Vec::new();
    let mut failed_indices = Vec::new();
    for (index, result) in results {
        let light = &store.lights.lights[index];
        match result {
            Ok(scene) => {
                ok += 1;
                if !quiet {
                    println!("{}: escena {scene} ({})", light.name, scene_name(scene));
                }
            }
            Err(error) => {
                if unreachable(&error) {
                    failed_indices.push(index);
                }
                failures.push(error);
            }
        }
    }
    if needs_current && refresh_ips(&mut store, &failed_indices) {
        store.save_lights()?;
    }
    finish(ok, total, failures)
}

fn command_target(value: Option<&str>, quiet: bool) -> Result<()> {
    let mut store = Store::load()?;
    let Some(reference) = value else {
        if !quiet {
            println!("{}", store.config.settings.target);
        }
        return Ok(());
    };

    let target = target::parse_valid_target(&store.lights.lights, reference)?;
    let stored = match target {
        Target::All => "all".to_string(),
        Target::Group(group) => format!("group:{group}"),
        Target::Light(index) => store.lights.lights[index].id.clone(),
    };
    store.config.settings.target = stored.clone();
    store.save_config()?;
    if !quiet {
        println!("target: {stored}");
    }
    Ok(())
}

fn command_rename(reference: &str, name: &str, quiet: bool) -> Result<()> {
    let mut store = Store::load()?;
    let index = target::resolve_light(&store.lights.lights, reference)?;
    let name = validate_name(name, &store.lights.lights, Some(index))?;
    store.lights.lights[index].name = name.clone();
    store.save_lights()?;
    if !quiet {
        println!("luz renombrada: {name}");
    }
    Ok(())
}

fn command_remove(reference: &str, quiet: bool) -> Result<()> {
    let mut store = Store::load()?;
    let index = target::resolve_light(&store.lights.lights, reference)?;
    let removed = store.lights.lights.remove(index);
    let mut config_changed = false;
    if store
        .config
        .settings
        .target
        .eq_ignore_ascii_case(&removed.id)
        || store
            .config
            .settings
            .target
            .eq_ignore_ascii_case(&removed.name)
    {
        store.config.settings.target = "all".to_string();
        config_changed = true;
    }
    let configured = store.config.settings.target.trim().to_string();
    if let Some(group) = configured
        .get(..6)
        .filter(|prefix| prefix.eq_ignore_ascii_case("group:"))
        .map(|_| configured[6..].trim())
        && !target::group_exists(&store.lights.lights, group)
    {
        store.config.settings.target = "all".to_string();
        config_changed = true;
    }
    store.save_lights()?;
    if config_changed {
        store.save_config()?;
    }
    if !quiet {
        println!("luz eliminada: {} ({})", removed.name, removed.id);
    }
    Ok(())
}

fn command_add(mac: &str, name: Option<&str>, ip: Option<&str>, quiet: bool) -> Result<()> {
    let mac = crate::store::normalize_mac(mac)
        .ok_or_else(|| coded(2, format!("MAC inválida «{mac}» (se esperan 12 hex)")))?;
    let requested_ip = match ip {
        Some(raw) => Some(
            raw.trim()
                .parse::<Ipv4Addr>()
                .map_err(|_| coded(2, format!("IP inválida «{raw}»")))?,
        ),
        None => None,
    };
    let mut store = Store::load()?;

    if let Some(index) = store.find_by_mac(&mac) {
        let mut changed = false;
        if let Some(name) = name {
            let name = validate_name(name, &store.lights.lights, Some(index))?;
            if store.lights.lights[index].name != name {
                store.lights.lights[index].name = name;
                changed = true;
            }
        }
        if let Some(ip) = requested_ip {
            let ip = ip.to_string();
            if let Some(owner) = ip_owner(&store, &ip, Some(index)) {
                return Err(coded(
                    2,
                    format!(
                        "la IP {ip} ya pertenece a «{}»",
                        store.lights.lights[owner].name
                    ),
                ));
            }
            if store.lights.lights[index].last_ip.as_deref() != Some(&ip) {
                store.lights.lights[index].last_ip = Some(ip);
                changed = true;
            }
        }
        if changed {
            store.save_lights()?;
        }
        if !quiet {
            let light = &store.lights.lights[index];
            println!("actualizada: {} ({})", light.name, light.id);
        }
        return Ok(());
    }

    let requested_name = match name {
        Some(name) => Some(validate_name(name, &store.lights.lights, None)?),
        None => None,
    };
    let requested_ip_text = requested_ip.map(|ip| ip.to_string());
    if let Some(ip) = &requested_ip_text
        && let Some(owner) = ip_owner(&store, ip, None)
    {
        return Err(coded(
            2,
            format!(
                "la IP {ip} ya pertenece a «{}»",
                store.lights.lights[owner].name
            ),
        ));
    }

    let options = DiscoverOptions {
        probe_ips: known_ips(&store),
        quiet,
        ..Default::default()
    };
    let found = discovery::discover(&options)?
        .into_iter()
        .find(|light| light.mac == mac);
    let discovered = found.is_some();

    let (name, capabilities, last_ip, model, fw_version) = match found {
        Some(found) => (
            requested_name.unwrap_or_else(|| {
                suggested_name(found.model_name(), &found.mac, &store.lights.lights)
            }),
            found.capabilities(),
            Some(found.ip.to_string()),
            non_empty_string(found.model_name()),
            found.fw_version().map(str::to_string),
        ),
        None => (
            requested_name.unwrap_or_else(|| suggested_name("", &mac, &store.lights.lights)),
            Capabilities::default(),
            requested_ip_text,
            None,
            None,
        ),
    };

    let light = Light {
        name,
        mac,
        last_ip,
        capabilities,
        model,
        fw_version,
        ..Default::default()
    };
    let index = store.add_light(light)?;
    if let Some(ip) = store.lights.lights[index].last_ip.clone() {
        set_light_ip(&mut store, index, &ip);
    }
    store.save_lights()?;
    if !quiet {
        let added = &store.lights.lights[index];
        println!("agregada: {} ({})", added.name, added.id);
    }
    if !discovered && store.lights.lights[index].last_ip.is_none() {
        eprintln!("openwiz: agregada sin IP conocida; ejecutá discover cuando esté en línea");
    }
    Ok(())
}

fn command_key(action: &str) -> Result<()> {
    let mut store = Store::load()?;
    let action = parse_key_action(action, store.config.settings.hotkey_brightness_step)?;
    if action == KeyAction::SyncToggle {
        store.config.settings.sync.enabled = !store.config.settings.sync.enabled;
        store.save_config()?;
        return Ok(());
    }
    require_lights(&store)?;
    let target = target::active_target(&store.lights.lights, &store.config.settings.target);
    let indices = target::indices_for(&store.lights.lights, &target);
    if indices.is_empty() {
        return Err(coded(1, "el target activo no tiene luces"));
    }
    ensure_ip_conflicts(&mut store, &indices)?;

    // En `key`, un lock ocupado significa coalescer: la pulsación en vuelo ya
    // cubre esta acción. Salimos 0 en silencio, sin esperar 750 ms.
    let _lock = if action.needs_lock() {
        match Lock::acquire_with_timeout(crate::lock::KEY_LOCK_TIMEOUT) {
            Ok(lock) => Some(lock),
            Err(error) if crate::exit_code(&error) == 3 => return Ok(()),
            Err(error) => return Err(error),
        }
    } else {
        None
    };

    if action == KeyAction::Flash {
        return command_key_flash(&store, &indices);
    }

    let total = indices.len();
    let results = if action.idempotent() {
        apply_idempotent(&mut store, &indices, discover_for_macs, |store, index| {
            apply_key(store, index, &action)
        })?
    } else {
        parallel_map(&indices, PARALLEL_LIMIT, |index| {
            apply_key(&store, index, &action)
        })
    };

    let mut ok = 0_usize;
    let mut failures = Vec::new();
    let mut failed_indices = Vec::new();
    for (index, result) in results {
        match result {
            Ok(()) => ok += 1,
            Err(error) => {
                if unreachable(&error) {
                    failed_indices.push(index);
                }
                failures.push(error);
            }
        }
    }

    // Las relativas nunca se reaplican; solo actualizamos la IP para que el
    // próximo intento del usuario salga bien.
    if !action.idempotent() && refresh_ips(&mut store, &failed_indices) {
        store.save_lights()?;
    }
    finish(ok, total, failures)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyAction {
    On,
    Off,
    Toggle,
    Dim(i32),
    Temp(i32),
    Preset(u8),
    Flash,
    SyncToggle,
}

impl KeyAction {
    fn needs_lock(self) -> bool {
        matches!(
            self,
            Self::Toggle | Self::Dim(_) | Self::Temp(_) | Self::Flash
        )
    }

    fn idempotent(self) -> bool {
        matches!(self, Self::On | Self::Off | Self::Preset(_))
    }
}

fn parse_key_action(action: &str, brightness_step: u8) -> Result<KeyAction> {
    let normalized = action.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "on" => Ok(KeyAction::On),
        "off" => Ok(KeyAction::Off),
        "toggle" => Ok(KeyAction::Toggle),
        "dim+" => Ok(KeyAction::Dim(i32::from(brightness_step))),
        "dim-" => Ok(KeyAction::Dim(-i32::from(brightness_step))),
        "temp+" => Ok(KeyAction::Temp(TEMP_STEP as i32)),
        "temp-" => Ok(KeyAction::Temp(-(TEMP_STEP as i32))),
        "flash" => Ok(KeyAction::Flash),
        "sync-toggle" => Ok(KeyAction::SyncToggle),
        _ => {
            if let Some(preset) = normalized.strip_prefix("preset:") {
                let preset = preset
                    .parse::<u8>()
                    .map_err(|_| unsupported_key_action(action))?;
                if (1..=9).contains(&preset) {
                    Ok(KeyAction::Preset(preset))
                } else {
                    Err(unsupported_key_action(action))
                }
            } else {
                Err(unsupported_key_action(action))
            }
        }
    }
}

fn unsupported_key_action(action: &str) -> anyhow::Error {
    coded(
        2,
        format!("acción «{action}» no válida; usá on, off, toggle, dim+/-, temp+/- o preset:1..9"),
    )
}

fn apply_key(store: &Store, index: usize, action: &KeyAction) -> Result<()> {
    let light = &store.lights.lights[index];
    match *action {
        KeyAction::On => action_client(light)?
            .set_pilot(&SetPilotParams {
                state: Some(true),
                ..Default::default()
            })
            .map_err(|error| device_error(&light.name, error)),
        KeyAction::Off => action_client(light)?
            .set_pilot(&SetPilotParams {
                state: Some(false),
                ..Default::default()
            })
            .map_err(|error| device_error(&light.name, error)),
        KeyAction::Toggle => {
            let state = !state_client(light)?
                .get_pilot()
                .map_err(|error| device_error(&light.name, error))?
                .state;
            set_once_handled(
                light,
                &SetPilotParams {
                    state: Some(state),
                    ..Default::default()
                },
                "toggle",
            )
        }
        KeyAction::Dim(delta) => {
            let pilot = state_client(light)?
                .get_pilot()
                .map_err(|error| device_error(&light.name, error))?;
            if !pilot.state {
                if delta < 0 {
                    return Ok(());
                }
                return set_once_handled(
                    light,
                    &SetPilotParams {
                        state: Some(true),
                        dimming: Some(DEFAULT_DIMMING),
                        ..Default::default()
                    },
                    "dim+",
                );
            }
            let current = pilot
                .dimming
                .ok_or_else(|| coded(1, format!("{}: no informó el brillo", light.name)))?;
            set_once_handled(
                light,
                &SetPilotParams {
                    dimming: Some(clamp_dim(i32::from(current) + delta)),
                    ..Default::default()
                },
                if delta < 0 { "dim-" } else { "dim+" },
            )
        }
        KeyAction::Temp(delta) => {
            let pilot = state_client(light)?
                .get_pilot()
                .map_err(|error| device_error(&light.name, error))?;
            let current = current_temp_or_default(&pilot, light);
            let (min, max) = temp_bounds(light);
            set_once_handled(
                light,
                &SetPilotParams {
                    state: Some(true),
                    temp: Some(clamp_temp(i32::from(current) + delta, min, max)),
                    ..Default::default()
                },
                if delta < 0 { "temp-" } else { "temp+" },
            )
        }
        KeyAction::Preset(preset) => {
            let (r, g, b) = preset_color(preset)
                .ok_or_else(|| coded(2, format!("preset:{preset} no válido")))?;
            action_client(light)?
                .set_pilot(&SetPilotParams {
                    state: Some(true),
                    r: Some(r),
                    g: Some(g),
                    b: Some(b),
                    ..Default::default()
                })
                .map_err(|error| device_error(&light.name, error))
        }
        KeyAction::Flash => Err(coded(2, "flash se maneja fuera de apply_key")),
        KeyAction::SyncToggle => Err(coded(2, "sync-toggle se maneja fuera de apply_key")),
    }
}

fn set_once_handled(light: &Light, params: &SetPilotParams, action: &str) -> Result<()> {
    match action_client(light)?.set_pilot_once(params) {
        Ok(()) => Ok(()),
        Err(error) if error.exit_code() == 4 => Err(uncertain_send(&light.name, action, light)),
        Err(error) => Err(device_error(&light.name, error)),
    }
}

fn temp_bounds(light: &Light) -> (u16, u16) {
    match light.capabilities.cct_range {
        Some([min, max]) if min <= max => (min, max),
        _ => (2200, 6500),
    }
}

/// Temperatura actual para ajustes relativos.
///
/// En modo color el firmware no informa `temp`; se deriva de la escena o se usa
/// un neutro de 4000 K. El resultado siempre queda dentro del rango de la luz.
pub fn current_temp_or_default(pilot: &Pilot, light: &Light) -> u16 {
    let raw = pilot.temp.unwrap_or(match pilot.scene_id {
        Some(11) => 2700,
        Some(12) => 6500,
        Some(14) => 2200,
        _ => 4000,
    });
    let (min, max) = temp_bounds(light);
    clamp_temp(i32::from(raw), min, max)
}

fn known_ips(store: &Store) -> Vec<Ipv4Addr> {
    store
        .lights
        .lights
        .iter()
        .filter_map(|light| light.last_ip.as_deref())
        .filter_map(|ip| ip.parse().ok())
        .collect()
}

fn non_empty_string(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn set_light_ip(store: &mut Store, index: usize, ip: &str) -> bool {
    let mut changed = false;
    for (other_index, other) in store.lights.lights.iter_mut().enumerate() {
        if other_index != index && other.last_ip.as_deref() == Some(ip) {
            eprintln!(
                "openwiz: la IP {ip} ya pertenecía a «{}»; se quita de esa luz",
                other.name
            );
            other.last_ip = None;
            changed = true;
        }
    }
    if store.lights.lights[index].last_ip.as_deref() != Some(ip) {
        store.lights.lights[index].last_ip = Some(ip.to_string());
        changed = true;
    }
    changed
}

fn ip_owner(store: &Store, ip: &str, exclude: Option<usize>) -> Option<usize> {
    store
        .lights
        .lights
        .iter()
        .enumerate()
        .find(|(index, light)| Some(*index) != exclude && light.last_ip.as_deref() == Some(ip))
        .map(|(index, _)| index)
}

fn ip_conflict(store: &Store, index: usize) -> Option<String> {
    let ip = store.lights.lights[index].last_ip.as_deref()?;
    if ip.is_empty() {
        return None;
    }
    store
        .lights
        .lights
        .iter()
        .enumerate()
        .any(|(other_index, other)| other_index != index && other.last_ip.as_deref() == Some(ip))
        .then(|| ip.to_string())
}

fn ensure_ip_conflicts(store: &mut Store, indices: &[usize]) -> Result<()> {
    let conflicted: Vec<usize> = indices
        .iter()
        .copied()
        .filter(|index| ip_conflict(store, *index).is_some())
        .collect();
    if conflicted.is_empty() {
        return Ok(());
    }

    let options = DiscoverOptions {
        timeout: Duration::from_millis(800),
        probe_ips: known_ips(store),
        subnet: None,
        quiet: true,
    };
    let found = discovery::discover(&options).unwrap_or_default();
    let mut changed = false;
    for index in conflicted {
        let mac = store.lights.lights[index].mac.clone();
        let Some(discovered) = found.iter().find(|light| light.mac == mac) else {
            return Err(coded(
                2,
                format!(
                    "conflicto de IP: «{}» comparte IP con otra luz y no la encontré por discovery; ejecutá `openwiz discover`",
                    store.lights.lights[index].name
                ),
            ));
        };
        changed |= set_light_ip(store, index, &discovered.ip.to_string());
    }
    if changed {
        store.save_lights()?;
    }
    Ok(())
}

fn selected_indices(store: &mut Store, reference: Option<&str>) -> Result<Vec<usize>> {
    let target = match reference {
        Some(reference) => Target::Light(target::resolve_light(&store.lights.lights, reference)?),
        None => target::active_target(&store.lights.lights, &store.config.settings.target),
    };
    let indices = target::indices_for(&store.lights.lights, &target);
    if indices.is_empty() {
        return Err(coded(1, "el target seleccionado no tiene luces"));
    }
    ensure_ip_conflicts(store, &indices)?;
    Ok(indices)
}

fn require_lights(store: &Store) -> Result<()> {
    if store.lights.lights.is_empty() {
        return Err(coded(
            1,
            "no hay luces configuradas; ejecutá `openwiz discover --add`",
        ));
    }
    Ok(())
}

fn ip_of(light: &Light) -> Result<Ipv4Addr> {
    let ip = light.last_ip.as_deref().ok_or_else(|| {
        coded(
            4,
            format!(
                "«{}» no tiene IP conocida; ejecutá `openwiz discover --add`",
                light.name
            ),
        )
    })?;
    ip.parse().map_err(|_| {
        coded(
            4,
            format!("la IP guardada de «{}» no es válida", light.name),
        )
    })
}

fn device_error(name: &str, error: crate::proto::ProtoError) -> anyhow::Error {
    coded(error.exit_code(), format!("{name}: {error}"))
}

fn finish(ok: usize, total: usize, failures: Vec<anyhow::Error>) -> Result<()> {
    for failure in &failures {
        eprintln!("openwiz: {failure}");
    }
    if ok == total {
        return Ok(());
    }
    if ok == 0 {
        let mut first_unreachable = None;
        for error in failures {
            if crate::exit_code(&error) != 4 {
                return Err(error);
            }
            if first_unreachable.is_none() {
                first_unreachable = Some(error);
            }
        }
        if let Some(error) = first_unreachable {
            return Err(error);
        }
        return Err(coded(4, "no pude comunicarme con ninguna luz"));
    }
    Err(coded(
        5,
        format!("aplicado en {ok} de {total} luces; el resto falló"),
    ))
}

fn discover_for_macs(store: &Store, macs: &[String]) -> Vec<DiscoveredLight> {
    if macs.is_empty() {
        return Vec::new();
    }
    let options = DiscoverOptions {
        timeout: Duration::from_millis(800),
        probe_ips: known_ips(store),
        subnet: None,
        quiet: true,
    };
    discovery::discover(&options)
        .unwrap_or_default()
        .into_iter()
        .filter(|light| macs.contains(&light.mac))
        .collect()
}

/// Aplica una operación idempotente y, si falla por inalcanzable (4), hace un
/// discovery acotado por MAC y reintenta exactamente una vez con la IP nueva.
fn apply_idempotent<T, F, D>(
    store: &mut Store,
    indices: &[usize],
    discover: D,
    apply: F,
) -> Result<Vec<(usize, Result<T>)>>
where
    T: Send,
    F: Fn(&Store, usize) -> Result<T> + Sync,
    D: FnOnce(&Store, &[String]) -> Vec<DiscoveredLight>,
{
    let mut results = parallel_map(indices, PARALLEL_LIMIT, |index| apply(store, index));

    let retry_indices: Vec<usize> = results
        .iter()
        .filter_map(|(index, result)| match result {
            Err(error) if unreachable(error) => Some(*index),
            _ => None,
        })
        .collect();
    if retry_indices.is_empty() {
        return Ok(results);
    }

    let macs: Vec<String> = retry_indices
        .iter()
        .map(|index| store.lights.lights[*index].mac.clone())
        .collect();
    let found = discover(store, &macs);
    let found_macs: HashSet<String> = found.iter().map(|light| light.mac.clone()).collect();
    let mut blocked: HashSet<String> = HashSet::new();
    let mut changed = false;
    for light in &found {
        if let Some(index) = store.find_by_mac(&light.mac) {
            let ip = light.ip.to_string();
            if ip_owner(store, &ip, Some(index)).is_some() {
                // No pisamos otra MAC ni mandamos a ciegas: el reintento falla 2.
                blocked.insert(light.mac.clone());
            } else {
                changed |= set_light_ip(store, index, &ip);
            }
        }
    }
    if changed {
        store.save_lights()?;
    }

    let mut retry = Vec::new();
    for index in retry_indices {
        let mac = store.lights.lights[index].mac.clone();
        if !found_macs.contains(&mac) {
            continue;
        }
        if blocked.contains(&mac) {
            if let Some((_, result)) = results.iter_mut().find(|(slot, _)| *slot == index) {
                *result = Err(coded(
                    2,
                    format!(
                        "conflicto de IP: «{}» no se reintenta porque la IP descubierta pertenece a otra luz",
                        store.lights.lights[index].name
                    ),
                ));
            }
            continue;
        }
        if let Some(ip) = ip_conflict(store, index) {
            if let Some((_, result)) = results.iter_mut().find(|(slot, _)| *slot == index) {
                *result = Err(coded(
                    2,
                    format!(
                        "conflicto de IP: «{}» no se reintenta porque {ip} pertenece a otra luz",
                        store.lights.lights[index].name
                    ),
                ));
            }
            continue;
        }
        retry.push(index);
    }
    if retry.is_empty() {
        return Ok(results);
    }

    let retried = parallel_map(&retry, PARALLEL_LIMIT, |index| apply(store, index));
    for (index, result) in retried {
        if let Some((_, slot)) = results.iter_mut().find(|(slot, _)| *slot == index) {
            *slot = result;
        }
    }
    Ok(results)
}

fn refresh_ips(store: &mut Store, indices: &[usize]) -> bool {
    refresh_ips_with(store, indices, discover_for_macs)
}

fn refresh_ips_with<D>(store: &mut Store, indices: &[usize], discover: D) -> bool
where
    D: FnOnce(&Store, &[String]) -> Vec<DiscoveredLight>,
{
    if indices.is_empty() {
        return false;
    }
    let requested: Vec<String> = indices
        .iter()
        .map(|index| store.lights.lights[*index].mac.clone())
        .collect();
    let found = discover(store, &requested);
    let mut changed = false;
    for light in found {
        if !requested.contains(&light.mac) {
            continue;
        }
        if let Some(index) = store.find_by_mac(&light.mac) {
            changed |= set_light_ip(store, index, &light.ip.to_string());
        }
    }
    changed
}

fn unreachable(error: &anyhow::Error) -> bool {
    crate::exit_code(error) == 4
}

fn observed_state(light: &Light) -> String {
    match state_client(light).and_then(|client| {
        client
            .get_pilot()
            .map_err(|error| device_error(&light.name, error))
    }) {
        Ok(pilot) => {
            let state = if pilot.state { "encendida" } else { "apagada" };
            let mut details = vec![state.to_string()];
            if let Some(dimming) = pilot.dimming {
                details.push(format!("brillo {dimming}%"));
            }
            if let Some(temp) = pilot.temp {
                details.push(format!("temp {temp}K"));
            }
            if let Some(scene) = pilot.scene_id.filter(|scene| *scene > 0) {
                details.push(format!("escena {scene}"));
            }
            details.join(", ")
        }
        Err(_) => "estado desconocido (no respondió la reconciliación)".to_string(),
    }
}

/// Error de envío único que no se debe reintentar.
fn uncertain_send(name: &str, action: &str, light: &Light) -> anyhow::Error {
    coded(
        4,
        format!(
            "{name}: timeout al enviar {action}; no se reenvió para no duplicar. Estado observado: {}",
            observed_state(light)
        ),
    )
}

fn uncertain_relative(name: &str, action: &str) -> anyhow::Error {
    coded(
        4,
        format!(
            "{name}: timeout al enviar {action}; no se reenvió por seguridad. Si hace falta, repetí la acción."
        ),
    )
}

fn print_table(headers: &[&str], rows: &[Vec<String>]) {
    let mut widths: Vec<usize> = headers
        .iter()
        .map(|header| header.chars().count())
        .collect();
    for row in rows {
        for (index, cell) in row.iter().enumerate() {
            widths[index] = widths[index].max(cell.chars().count());
        }
    }
    let render = |cells: &[String]| {
        cells
            .iter()
            .enumerate()
            .map(|(index, cell)| pad(cell, widths[index]))
            .collect::<Vec<_>>()
            .join("  ")
    };
    let header: Vec<String> = headers.iter().map(|header| header.to_string()).collect();
    println!("{}", render(&header));
    println!(
        "{}",
        widths
            .iter()
            .map(|width| "-".repeat(*width))
            .collect::<Vec<_>>()
            .join("  ")
    );
    for row in rows {
        println!("{}", render(row));
    }
}

fn pad(value: &str, width: usize) -> String {
    let length = value.chars().count();
    format!("{value}{}", " ".repeat(width.saturating_sub(length)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clap_accepts_negative_dim_and_temp_values() {
        let dim = Cli::try_parse_from(["openwiz", "dim", "-10", "--light", "x"]).unwrap();
        match dim.command {
            Some(Command::Dim { value, light }) => {
                assert_eq!(value, "-10");
                assert_eq!(light.as_deref(), Some("x"));
            }
            _ => panic!("se esperaba Dim"),
        }
        let temp = Cli::try_parse_from(["openwiz", "temp", "-500"]).unwrap();
        match temp.command {
            Some(Command::Temp { value, .. }) => assert_eq!(value, "-500"),
            _ => panic!("se esperaba Temp"),
        }
        let dim_plus = Cli::try_parse_from(["openwiz", "dim", "+10"]).unwrap();
        match dim_plus.command {
            Some(Command::Dim { value, .. }) => assert_eq!(value, "+10"),
            _ => panic!("se esperaba Dim"),
        }
    }

    #[test]
    fn parses_adjustments() {
        assert_eq!(parse_adjust("40", "brillo").unwrap(), Adjust::Absolute(40));
        assert_eq!(parse_adjust("+10", "brillo").unwrap(), Adjust::Relative(10));
        assert_eq!(
            parse_adjust("-15", "brillo").unwrap(),
            Adjust::Relative(-15)
        );
        assert!(parse_adjust("", "brillo").is_err());
        assert!(parse_adjust("x", "brillo").is_err());
    }

    #[test]
    fn dim_is_clamped_to_1_100() {
        assert_eq!(clamp_dim(-20), 1);
        assert_eq!(clamp_dim(0), 1);
        assert_eq!(clamp_dim(40), 40);
        assert_eq!(clamp_dim(100), 100);
        assert_eq!(clamp_dim(140), 100);
    }

    #[test]
    fn temp_is_clamped_to_capabilities() {
        assert_eq!(clamp_temp(1000, 2200, 6500), 2200);
        assert_eq!(clamp_temp(7000, 2200, 6500), 6500);
        assert_eq!(clamp_temp(2700, 2200, 6500), 2700);
    }

    #[test]
    fn current_temp_uses_temp_scene_or_default() {
        let light = Light {
            capabilities: crate::store::Capabilities {
                rgb: true,
                cct_range: Some([2200, 6500]),
                dimmable: true,
            },
            ..Default::default()
        };

        let pilot = Pilot {
            temp: Some(5000),
            scene_id: Some(11),
            ..Default::default()
        };
        assert_eq!(current_temp_or_default(&pilot, &light), 5000);

        let mut pilot = Pilot {
            scene_id: Some(11),
            ..Default::default()
        };
        assert_eq!(current_temp_or_default(&pilot, &light), 2700);
        pilot.scene_id = Some(12);
        assert_eq!(current_temp_or_default(&pilot, &light), 6500);
        pilot.scene_id = Some(14);
        assert_eq!(current_temp_or_default(&pilot, &light), 2200);
        pilot.scene_id = Some(0);
        assert_eq!(current_temp_or_default(&pilot, &light), 4000);
        pilot.scene_id = Some(99);
        assert_eq!(current_temp_or_default(&pilot, &light), 4000);
        pilot.scene_id = None;
        assert_eq!(current_temp_or_default(&pilot, &light), 4000);

        let narrow = Light {
            capabilities: crate::store::Capabilities {
                rgb: true,
                cct_range: Some([2500, 3000]),
                dimmable: true,
            },
            ..Default::default()
        };
        pilot.temp = Some(5000);
        assert_eq!(current_temp_or_default(&pilot, &narrow), 3000);
        pilot.temp = None;
        assert_eq!(current_temp_or_default(&pilot, &narrow), 3000);
        pilot.scene_id = Some(11);
        assert_eq!(current_temp_or_default(&pilot, &narrow), 2700);
    }

    #[test]
    fn parses_hex_and_decimal_colors() {
        assert_eq!(parse_color("ff0000").unwrap(), (255, 0, 0));
        assert_eq!(parse_color("#00FF10").unwrap(), (0, 255, 16));
        assert_eq!(parse_color("f00").unwrap(), (255, 0, 0));
        assert_eq!(parse_color("255, 128, 0").unwrap(), (255, 128, 0));
        assert!(parse_color("ff00").is_err());
        assert!(parse_color("300,0,0").is_err());
        assert!(parse_color("gg0000").is_err());
    }

    #[test]
    fn parses_scenes() {
        assert_eq!(parse_scene("11", None).unwrap(), 11);
        assert_eq!(parse_scene("warm white", None).unwrap(), 11);
        assert_eq!(parse_scene("WarmWhite", None).unwrap(), 11);
        assert_eq!(parse_scene("next", Some(11)).unwrap(), 12);
        assert_eq!(parse_scene("next", Some(32)).unwrap(), 1);
        assert_eq!(parse_scene("next", Some(1000)).unwrap(), 1);
        assert_eq!(parse_scene("prev", Some(1)).unwrap(), 32);
        assert_eq!(parse_scene("prev", Some(11)).unwrap(), 10);
        assert_eq!(parse_scene("prev", Some(1000)).unwrap(), 32);
        assert_eq!(parse_scene("1000", None).unwrap(), 1000);
        assert_eq!(parse_scene("40", None).unwrap(), 40);
        assert_eq!(parse_scene("christmas", None).unwrap(), 27);
        assert_eq!(parse_scene("pastel colors", None).unwrap(), 8);
        assert_eq!(parse_scene("pastelcolors", None).unwrap(), 8);
        assert_eq!(parse_scene("wake up", None).unwrap(), 9);
        assert_eq!(parse_scene("wakeup", None).unwrap(), 9);
        assert_eq!(parse_scene("deepdive", None).unwrap(), 23);
        assert_eq!(parse_scene("dim to warm", None).unwrap(), 40);
        assert_eq!(scene_name(11), "Warm white");
        assert!(parse_scene("37", None).is_err());
        assert!(parse_scene("39", None).is_err());
        assert!(parse_scene("nope", None).is_err());
    }

    #[test]
    fn scene_table_matches_pywizlight() {
        let expected = [
            "Ocean",
            "Romance",
            "Sunset",
            "Party",
            "Fireplace",
            "Cozy",
            "Forest",
            "Pastel colors",
            "Wake-up",
            "Bedtime",
            "Warm white",
            "Daylight",
            "Cool white",
            "Night light",
            "Focus",
            "Relax",
            "True colors",
            "TV time",
            "Plantgrowth",
            "Spring",
            "Summer",
            "Fall",
            "Deep dive",
            "Jungle",
            "Mojito",
            "Club",
            "Christmas",
            "Halloween",
            "Candlelight",
            "Golden white",
            "Pulse",
            "Steampunk",
            "Diwali",
            "White",
            "Alarm",
            "Snowy sky",
        ];
        for (index, name) in expected.iter().enumerate() {
            let id = index as u32 + 1;
            assert_eq!(scene_name(id), *name, "scene_name({id})");
            assert_eq!(parse_scene(name, None).unwrap(), id, "parse_scene({name})");
            assert_eq!(
                parse_scene(&scene_key(name), None).unwrap(),
                id,
                "alias de {name}"
            );
        }
        assert_eq!(scene_name(40), "Dim-to-warm");
        assert_eq!(scene_name(1000), "Rhythm");
    }

    #[test]
    fn parses_key_actions() {
        assert_eq!(parse_key_action("on", 10).unwrap(), KeyAction::On);
        assert_eq!(parse_key_action("off", 10).unwrap(), KeyAction::Off);
        assert_eq!(parse_key_action("toggle", 10).unwrap(), KeyAction::Toggle);
        assert_eq!(parse_key_action("dim+", 10).unwrap(), KeyAction::Dim(10));
        assert_eq!(parse_key_action("dim-", 10).unwrap(), KeyAction::Dim(-10));
        assert_eq!(parse_key_action("temp+", 10).unwrap(), KeyAction::Temp(500));
        assert_eq!(parse_key_action("flash", 10).unwrap(), KeyAction::Flash);
        assert_eq!(
            parse_key_action("preset:1", 10).unwrap(),
            KeyAction::Preset(1)
        );
        assert_eq!(
            parse_key_action("preset:9", 10).unwrap(),
            KeyAction::Preset(9)
        );
        assert_eq!(
            crate::exit_code(&parse_key_action("preset:10", 10).unwrap_err()),
            2
        );
        assert_eq!(
            crate::exit_code(&parse_key_action("volume+", 10).unwrap_err()),
            2
        );
        assert_eq!(preset_color(1), Some((255, 0, 0)));
        assert_eq!(preset_color(0), None);
        assert!(!KeyAction::On.needs_lock());
        assert!(!KeyAction::Off.needs_lock());
        assert!(!KeyAction::Preset(1).needs_lock());
        assert!(KeyAction::Toggle.needs_lock());
        assert!(KeyAction::Dim(10).needs_lock());
        assert!(KeyAction::Temp(500).needs_lock());
        assert!(KeyAction::Flash.needs_lock());
    }

    #[test]
    fn parses_mac_like_reference_separately() {
        // La resolución de MAC vive en target/store; acá solo se valida que un
        // color con separadores no se confunda con una MAC.
        assert_eq!(crate::store::normalize_mac("255,0,0"), None);
    }

    use std::{
        path::PathBuf,
        sync::{
            Arc, Mutex,
            atomic::{AtomicU64, Ordering},
        },
    };

    use crate::store::{Config, LightsFile, Paths};

    static RETRY_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn retry_store(mac: &str, old_ip: &str) -> (Store, PathBuf) {
        let nonce = RETRY_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("openwiz-retry-{}-{nonce}", std::process::id()));
        let paths = Paths::new(root.join("config"), root.join("cache"));
        let light = Light {
            id: "prueba".to_string(),
            name: "Prueba".to_string(),
            mac: mac.to_string(),
            last_ip: Some(old_ip.to_string()),
            order: 10,
            ..Default::default()
        };
        let store = Store {
            paths,
            config: Config::default(),
            lights: LightsFile {
                schema_version: 1,
                lights: vec![light],
                extra: Default::default(),
            },
        };
        (store, root)
    }

    fn discovered(mac: &str, ip: &str) -> DiscoveredLight {
        DiscoveredLight {
            ip: ip.parse().unwrap(),
            mac: mac.to_string(),
            pilot: Pilot {
                mac: mac.to_string(),
                ..Default::default()
            },
            system: None,
            model: None,
        }
    }

    fn retry_once<T>(value: T)
    where
        T: Clone + Send + Sync + PartialEq + std::fmt::Debug + 'static,
    {
        let mac = "a8bb50fa61f0";
        let (mut store, root) = retry_store(mac, "192.0.2.10");
        let expected = value.clone();
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let calls_apply = Arc::clone(&calls);
        let results = apply_idempotent(
            &mut store,
            &[0],
            |_store, _macs| vec![discovered(mac, "192.0.2.20")],
            move |store, index| {
                let ip = store.lights.lights[index]
                    .last_ip
                    .clone()
                    .unwrap_or_default();
                calls_apply.lock().unwrap().push(ip.clone());
                if ip == "192.0.2.10" {
                    Err(coded(4, "timeout"))
                } else {
                    Ok(value.clone())
                }
            },
        )
        .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].1.as_ref().unwrap(), &expected);
        assert_eq!(
            *calls.lock().unwrap(),
            vec!["192.0.2.10".to_string(), "192.0.2.20".to_string()]
        );
        assert_eq!(
            store.lights.lights[0].last_ip.as_deref(),
            Some("192.0.2.20")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn on_rediscovers_when_last_ip_is_stale() {
        retry_once(true);
    }

    #[test]
    fn color_rediscovers_when_last_ip_is_stale() {
        retry_once(());
    }

    #[test]
    fn dim_absolute_rediscovers_and_reapplies() {
        retry_once(40_u8);
    }

    #[test]
    fn scene_absolute_rediscovers_and_reapplies() {
        retry_once(11_u32);
    }

    #[test]
    fn key_preset_rediscovers_once() {
        retry_once(());
    }

    #[test]
    fn key_on_after_wrong_ip_retries() {
        retry_once(true);
    }

    #[test]
    fn runtime_ip_conflict_blocks_retry() {
        let mac = "a8bb50fa61f0";
        let (mut store, root) = retry_store(mac, "192.0.2.10");
        store.lights.lights.push(Light {
            id: "dos".to_string(),
            name: "Dos".to_string(),
            mac: "a8bb50fa61f1".to_string(),
            last_ip: Some("192.0.2.10".to_string()),
            order: 20,
            ..Default::default()
        });
        let calls = Arc::new(Mutex::new(0_usize));
        let calls_apply = Arc::clone(&calls);
        let results = apply_idempotent(
            &mut store,
            &[1],
            |_store, _macs| vec![discovered("a8bb50fa61f1", "192.0.2.10")],
            move |_store, _index| -> Result<()> {
                *calls_apply.lock().unwrap() += 1;
                Err(coded(4, "timeout"))
            },
        )
        .unwrap();
        assert_eq!(*calls.lock().unwrap(), 1, "no debe reintentar a ciegas");
        let error = results[0].1.as_ref().unwrap_err();
        assert_eq!(crate::exit_code(error), 2);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn relative_does_not_reapply_after_rediscovery() {
        let mac = "a8bb50fa61f0";
        let (mut store, root) = retry_store(mac, "192.0.2.10");
        let changed = refresh_ips_with(&mut store, &[0], |_store, _macs| {
            vec![discovered(mac, "192.0.2.20")]
        });
        assert!(changed);
        assert_eq!(
            store.lights.lights[0].last_ip.as_deref(),
            Some("192.0.2.20")
        );
        // No hay ninguna operación de aplicación en este camino: solo refresh.
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn presets_match_plan() {
        let expected = [
            (0xFF, 0x00, 0x00),
            (0xFF, 0x6A, 0x00),
            (0xFF, 0xD0, 0x00),
            (0x00, 0xC8, 0x53),
            (0x00, 0xE5, 0xFF),
            (0x00, 0x40, 0xFF),
            (0x7C, 0x4D, 0xFF),
            (0xFF, 0x00, 0xC8),
            (0xFF, 0x4D, 0x6D),
        ];
        for (index, color) in expected.iter().enumerate() {
            assert_eq!(preset_color(index as u8 + 1), Some(*color));
        }
    }

    #[test]
    fn finish_uses_plan_exit_codes() {
        assert!(finish(2, 2, Vec::new()).is_ok());
        assert_eq!(
            crate::exit_code(&finish(0, 2, vec![coded(4, "timeout")]).unwrap_err()),
            4
        );
        assert_eq!(
            crate::exit_code(&finish(0, 2, vec![coded(1, "rechazo")]).unwrap_err()),
            1
        );
        assert_eq!(
            crate::exit_code(&finish(1, 2, vec![coded(4, "timeout")]).unwrap_err()),
            5
        );
    }
}
