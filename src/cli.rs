//! CLI de openwiz (M1, sin TUI).

use std::{
    collections::HashSet,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use anyhow::Result;
use clap::{Parser, Subcommand};
use serde_json::json;

use crate::{
    coded,
    discovery::{self, DiscoverOptions},
    lock::Lock,
    proto::{Pilot, SetPilotParams, UdpClient},
    store::{Light, Store, suggested_name, validate_name},
    target::{self, Target},
};

pub const TEMP_STEP: u32 = 500;
const STATE_TIMEOUT: Duration = Duration::from_millis(300);
const PARALLEL_LIMIT: usize = 8;

const PRESETS: [(u8, u8, u8); 9] = [
    (255, 0, 0),
    (255, 128, 0),
    (255, 215, 0),
    (0, 255, 0),
    (0, 255, 255),
    (0, 0, 255),
    (138, 43, 226),
    (255, 105, 180),
    (255, 255, 255),
];

/// Nombres de las escenas WiZ 1..32.
const SCENES: [&str; 32] = [
    "Ocean",
    "Romance",
    "Sunset",
    "Party",
    "Fireplace",
    "Cozy",
    "Forest",
    "Pastel",
    "Wake up",
    "Bedtime",
    "Warm white",
    "Daylight",
    "Cool white",
    "Night light",
    "Focus",
    "Relax",
    "True colors",
    "TV time",
    "Plant growth",
    "Spring",
    "Summer",
    "Fall",
    "Winter",
    "Christmas",
    "Halloween",
    "Deep dive",
    "Jungle",
    "Mojito",
    "Club",
    "Dusk",
    "Snooze",
    "White",
];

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

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Lista las luces configuradas y su estado actual.
    List {
        /// Salida JSON.
        #[arg(long)]
        json: bool,
        /// Incluye luces ocultas.
        #[arg(long)]
        all: bool,
    },
    /// Busca luces en la red local.
    Discover {
        /// Salida JSON.
        #[arg(long)]
        json: bool,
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
        /// N, +N o -N.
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
        /// K, +N o -N.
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
    parsed.map_err(|_| coded(1, format!("{what} inválido «{value}»")))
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
                .map_err(|_| coded(1, format!("color inválido «{value}»")))?;
        }
        return Ok((channels[0], channels[1], channels[2]));
    }

    let hex = value.strip_prefix('#').unwrap_or(value);
    if !hex.chars().all(|character| character.is_ascii_hexdigit()) {
        return Err(coded(1, format!("color inválido «{value}»")));
    }
    let expanded = match hex.len() {
        3 => hex
            .chars()
            .flat_map(|character| [character, character])
            .collect::<String>(),
        6 => hex.to_string(),
        _ => return Err(coded(1, format!("color inválido «{value}»"))),
    };
    let parse = |range: std::ops::Range<usize>| {
        u8::from_str_radix(&expanded[range], 16)
            .map_err(|_| coded(1, format!("color inválido «{value}»")))
    };
    Ok((parse(0..2)?, parse(2..4)?, parse(4..6)?))
}

/// Resuelve una escena. Para `next`/`prev` se usa `current` si está disponible.
pub fn parse_scene(value: &str, current: Option<u32>) -> Result<u32> {
    let value = value.trim();
    match value.to_ascii_lowercase().as_str() {
        "next" => return Ok(current.unwrap_or(0) % 32 + 1),
        "prev" => {
            let current = current.unwrap_or(1);
            return Ok(if current <= 1 { 32 } else { current - 1 });
        }
        _ => {}
    }
    if let Ok(number) = value.parse::<u32>() {
        return if (1..=32).contains(&number) {
            Ok(number)
        } else {
            Err(coded(2, format!("la escena {number} no existe (1..32)")))
        };
    }
    let key = scene_key(value);
    SCENES
        .iter()
        .position(|name| scene_key(name) == key)
        .map(|index| index as u32 + 1)
        .ok_or_else(|| coded(2, format!("no conozco la escena «{value}»")))
}

fn scene_key(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

pub fn scene_name(id: u32) -> &'static str {
    id.checked_sub(1)
        .and_then(|index| SCENES.get(index as usize).copied())
        .unwrap_or("desconocida")
}

pub fn run(cli: Cli) -> Result<()> {
    let quiet = cli.quiet;
    match cli.command {
        Command::List { json, all } => command_list(json, all, quiet),
        Command::Discover { json, subnet, add } => command_discover(json, subnet, add, quiet),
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
        Command::Lights { command } => match command {
            LightsCommand::Rename { reference, name } => command_rename(&reference, &name, quiet),
            LightsCommand::Remove { reference } => command_remove(&reference, quiet),
            LightsCommand::Add { mac, name } => command_add(&mac, name.as_deref(), quiet),
        },
        Command::Target { value } => command_target(value.as_deref(), quiet),
        Command::Key { action } => command_key(&action),
    }
}

fn command_list(json: bool, all: bool, quiet: bool) -> Result<()> {
    let store = Store::load()?;
    if store.lights.lights.is_empty() {
        if json {
            println!("[]");
            if !quiet {
                eprintln!("openwiz: no hay luces configuradas; ejecutá `openwiz discover --add`");
            }
        } else if !quiet {
            println!("No hay luces configuradas. Ejecutá `openwiz discover --add`.");
        }
        return Ok(());
    }

    let visible_indices: Vec<usize> = store
        .lights
        .lights
        .iter()
        .enumerate()
        .filter(|(_, light)| all || !light.hidden)
        .map(|(index, _)| index)
        .collect();
    let pilots = parallel_map(&visible_indices, PARALLEL_LIMIT, |index| {
        pilot_for(&store.lights.lights[index])
    });

    if json {
        let mut result = Vec::new();
        for (index, pilot) in &pilots {
            let light = &store.lights.lights[*index];
            result.push(json!({
                "id": light.id,
                "name": light.name,
                "mac": light.mac,
                "room": light.room,
                "group": light.group,
                "hidden": light.hidden,
                "ip": light.last_ip,
                "online": pilot.is_some(),
                "pilot": pilot,
            }));
        }
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }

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

fn pilot_for(light: &Light) -> Option<Pilot> {
    let ip = ip_of(light).ok()?;
    let addr = SocketAddr::new(ip.into(), crate::proto::PORT);
    UdpClient::with_options(addr, STATE_TIMEOUT, 0)
        .get_pilot()
        .ok()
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
                let existing = &mut store.lights.lights[index];
                if existing.last_ip.as_deref() != Some(&light.ip.to_string()) {
                    existing.last_ip = Some(light.ip.to_string());
                    changed = true;
                }
                let capabilities = light.capabilities();
                if !existing.capabilities.rgb && capabilities.rgb {
                    existing.capabilities.rgb = true;
                    changed = true;
                }
                if existing.capabilities.cct_range.is_none() && capabilities.cct_range.is_some() {
                    existing.capabilities.cct_range = capabilities.cct_range;
                    changed = true;
                }
                if !existing.capabilities.dimmable && capabilities.dimmable {
                    existing.capabilities.dimmable = true;
                    changed = true;
                }
            } else {
                let name = suggested_name(light.model_name(), &light.mac, &store.lights.lights);
                let new_light = Light {
                    name,
                    mac: light.mac.clone(),
                    last_ip: Some(light.ip.to_string()),
                    capabilities: light.capabilities(),
                    ..Default::default()
                };
                store.add_light(new_light)?;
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
    } else {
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

    if add && !quiet && added > 0 {
        println!("Agregadas {added} luz/luces nuevas.");
    }
    Ok(())
}

fn command_power(
    reference: Option<&str>,
    state: Option<bool>,
    toggle: bool,
    quiet: bool,
) -> Result<()> {
    let store = Store::load()?;
    require_lights(&store)?;
    let indices = selected_indices(&store, reference)?;
    let results = parallel_map(&indices, PARALLEL_LIMIT, |index| {
        let light = &store.lights.lights[index];
        (|| -> Result<bool> {
            let ip = ip_of(light)?;
            let client = UdpClient::new(ip.into());
            let desired = if toggle {
                !client
                    .get_pilot()
                    .map_err(|error| device_error(&light.name, error))?
                    .state
            } else {
                state.unwrap_or(true)
            };
            client
                .set_pilot(&SetPilotParams {
                    state: Some(desired),
                    ..Default::default()
                })
                .map_err(|error| device_error(&light.name, error))?;
            Ok(desired)
        })()
    });

    let mut ok = 0;
    let mut failures = Vec::new();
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
            Err(error) => failures.push(error.to_string()),
        }
    }
    finish(ok, failures)
}

fn command_dim(value: &str, reference: Option<&str>, quiet: bool) -> Result<()> {
    let store = Store::load()?;
    require_lights(&store)?;
    let indices = selected_indices(&store, reference)?;
    let adjust = parse_adjust(value, "brillo")?;
    let _lock = Lock::acquire()?;

    let results = parallel_map(&indices, PARALLEL_LIMIT, |index| {
        let light = &store.lights.lights[index];
        (|| -> Result<u8> {
            let ip = ip_of(light)?;
            let client = UdpClient::new(ip.into());
            let dimming = match adjust {
                Adjust::Absolute(value) => clamp_dim(value),
                Adjust::Relative(delta) => {
                    let pilot = client
                        .get_pilot()
                        .map_err(|error| device_error(&light.name, error))?;
                    let current = pilot.dimming.ok_or_else(|| {
                        coded(1, format!("{}: no informó el brillo actual", light.name))
                    })?;
                    clamp_dim(i32::from(current) + delta)
                }
            };
            client
                .set_pilot(&SetPilotParams {
                    dimming: Some(dimming),
                    ..Default::default()
                })
                .map_err(|error| device_error(&light.name, error))?;
            Ok(dimming)
        })()
    });

    let mut ok = 0;
    let mut failures = Vec::new();
    for (index, result) in results {
        let light = &store.lights.lights[index];
        match result {
            Ok(dimming) => {
                ok += 1;
                if !quiet {
                    println!("{}: {dimming}%", light.name);
                }
            }
            Err(error) => failures.push(error.to_string()),
        }
    }
    finish(ok, failures)
}

fn command_color(value: &str, reference: Option<&str>, quiet: bool) -> Result<()> {
    let store = Store::load()?;
    require_lights(&store)?;
    let indices = selected_indices(&store, reference)?;
    let (r, g, b) = parse_color(value)?;

    let mut ok = 0;
    let mut failures = Vec::new();
    for index in indices {
        let light = &store.lights.lights[index];
        let result = (|| -> Result<()> {
            let ip = ip_of(light)?;
            UdpClient::new(ip.into())
                .set_pilot(&SetPilotParams {
                    state: Some(true),
                    r: Some(r),
                    g: Some(g),
                    b: Some(b),
                    ..Default::default()
                })
                .map_err(|error| device_error(&light.name, error))?;
            Ok(())
        })();

        match result {
            Ok(()) => {
                ok += 1;
                if !quiet {
                    println!("{}: #{r:02x}{g:02x}{b:02x}", light.name);
                }
            }
            Err(error) => failures.push(error.to_string()),
        }
    }
    finish(ok, failures)
}

fn command_temp(value: &str, reference: Option<&str>, quiet: bool) -> Result<()> {
    let store = Store::load()?;
    require_lights(&store)?;
    let indices = selected_indices(&store, reference)?;
    let adjust = parse_adjust(value, "temperatura")?;
    let _lock = Lock::acquire()?;

    let results = parallel_map(&indices, PARALLEL_LIMIT, |index| {
        let light = &store.lights.lights[index];
        (|| -> Result<u16> {
            let ip = ip_of(light)?;
            let client = UdpClient::new(ip.into());
            let (min, max) = temp_bounds(light);
            let temp = match adjust {
                Adjust::Absolute(value) => clamp_temp(value, min, max),
                Adjust::Relative(delta) => {
                    let pilot = client
                        .get_pilot()
                        .map_err(|error| device_error(&light.name, error))?;
                    let current = current_temp_or_default(&pilot, light);
                    clamp_temp(i32::from(current) + delta, min, max)
                }
            };
            client
                .set_pilot(&SetPilotParams {
                    state: Some(true),
                    temp: Some(temp),
                    ..Default::default()
                })
                .map_err(|error| device_error(&light.name, error))?;
            Ok(temp)
        })()
    });

    let mut ok = 0;
    let mut failures = Vec::new();
    for (index, result) in results {
        let light = &store.lights.lights[index];
        match result {
            Ok(temp) => {
                ok += 1;
                if !quiet {
                    println!("{}: {temp}K", light.name);
                }
            }
            Err(error) => failures.push(error.to_string()),
        }
    }
    finish(ok, failures)
}

fn command_scene(value: &str, reference: Option<&str>, quiet: bool) -> Result<()> {
    let store = Store::load()?;
    require_lights(&store)?;
    let indices = selected_indices(&store, reference)?;
    let needs_current = matches!(value.trim().to_ascii_lowercase().as_str(), "next" | "prev");
    // Valida números/nombres antes de tocar la red.
    if !needs_current {
        parse_scene(value, None)?;
    }

    let results = parallel_map(&indices, PARALLEL_LIMIT, |index| {
        let light = &store.lights.lights[index];
        (|| -> Result<u32> {
            let ip = ip_of(light)?;
            let client = UdpClient::new(ip.into());
            let current = if needs_current {
                Some(
                    client
                        .get_pilot()
                        .map_err(|error| device_error(&light.name, error))?
                        .scene_id
                        .unwrap_or(0),
                )
            } else {
                None
            };
            let scene = parse_scene(value, current)?;
            client
                .set_pilot(&SetPilotParams {
                    state: Some(true),
                    scene_id: Some(scene),
                    ..Default::default()
                })
                .map_err(|error| device_error(&light.name, error))?;
            Ok(scene)
        })()
    });

    let mut ok = 0;
    let mut failures = Vec::new();
    for (index, result) in results {
        let light = &store.lights.lights[index];
        match result {
            Ok(scene) => {
                ok += 1;
                if !quiet {
                    println!("{}: escena {scene} ({})", light.name, scene_name(scene));
                }
            }
            Err(error) => failures.push(error.to_string()),
        }
    }
    finish(ok, failures)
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
    store.save_lights()?;
    if config_changed {
        store.save_config()?;
    }
    if !quiet {
        println!("luz eliminada: {} ({})", removed.name, removed.id);
    }
    Ok(())
}

fn command_add(mac: &str, name: Option<&str>, quiet: bool) -> Result<()> {
    let mac = crate::store::normalize_mac(mac)
        .ok_or_else(|| coded(1, format!("MAC inválida «{mac}» (se esperan 12 hex)")))?;
    let mut store = Store::load()?;
    if store.find_by_mac(&mac).is_some() {
        return Err(coded(1, format!("ya existe una luz con la MAC {mac}")));
    }

    let options = DiscoverOptions {
        probe_ips: known_ips(&store),
        ..Default::default()
    };
    let found = discovery::discover(&options)?
        .into_iter()
        .find(|light| light.mac == mac)
        .ok_or_else(|| {
            coded(
                2,
                format!("no encontré la MAC {mac} en la red; probá `openwiz discover`"),
            )
        })?;

    let name = match name {
        Some(name) => name.to_string(),
        None => suggested_name(found.model_name(), &found.mac, &store.lights.lights),
    };
    let light = Light {
        name,
        mac: found.mac.clone(),
        last_ip: Some(found.ip.to_string()),
        capabilities: found.capabilities(),
        ..Default::default()
    };
    store.add_light(light)?;
    store.save_lights()?;
    if !quiet {
        let added = store.lights.lights.last().expect("recién agregada");
        println!("agregada: {} ({})", added.name, added.id);
    }
    Ok(())
}

fn command_key(action: &str) -> Result<()> {
    let mut store = Store::load()?;
    let action = parse_key_action(action, store.config.settings.hotkey_brightness_step)?;
    require_lights(&store)?;
    let target = target::active_target(&store.lights.lights, &store.config.settings.target)?;
    let indices = target::indices_for(&store.lights.lights, &target);
    if indices.is_empty() {
        return Err(coded(2, "el target activo no tiene luces"));
    }

    let _lock = if action.needs_lock() {
        Some(Lock::acquire()?)
    } else {
        None
    };

    let results = parallel_map(&indices, PARALLEL_LIMIT, |index| {
        apply_key(&store, index, &action)
    });
    let mut ok = 0_usize;
    let mut failures = Vec::new();
    for (index, result) in results {
        match result {
            Ok(()) => ok += 1,
            Err(error) => failures.push((index, error)),
        }
    }

    let mut changed = false;
    if !failures.is_empty() {
        // Los errores 1/2/4 son deterministas: reintentar no aporta nada y
        // demora el atajo. Solo descubrimos si falló la conectividad (3).
        let mut connectivity_failures = Vec::new();
        for (index, error) in failures {
            if crate::exit_code(&error) == 3 {
                connectivity_failures.push((index, error));
            } else {
                return Err(error);
            }
        }

        // El camino rápido falló por conectividad: descubrimos y reintentamos.
        let options = DiscoverOptions {
            timeout: Duration::from_millis(1500),
            probe_ips: known_ips(&store),
            subnet: None,
        };
        if let Ok(found) = discovery::discover(&options) {
            for light in found {
                if let Some(index) = store.find_by_mac(&light.mac)
                    && store.lights.lights[index].last_ip.as_deref() != Some(&light.ip.to_string())
                {
                    store.lights.lights[index].last_ip = Some(light.ip.to_string());
                    changed = true;
                }
            }
        }

        let failed_indices: Vec<usize> = connectivity_failures
            .iter()
            .map(|(index, _)| *index)
            .collect();
        let retries = parallel_map(&failed_indices, PARALLEL_LIMIT, |index| {
            apply_key(&store, index, &action)
        });
        let mut retry_failures = Vec::new();
        for (index, result) in retries {
            match result {
                Ok(()) => ok += 1,
                Err(error) => retry_failures.push((index, error)),
            }
        }
        failures = retry_failures;
    }

    // Una sola escritura, después de que terminaron todos los hilos.
    if changed {
        store.save_lights()?;
    }

    if ok == 0 {
        if let Some((_, error)) = failures.into_iter().next() {
            return Err(error);
        }
        return Err(coded(3, "ninguna luz respondió"));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyAction {
    On,
    Off,
    Toggle,
    Dim(i32),
    Temp(i32),
    Preset(u8),
}

impl KeyAction {
    fn needs_lock(self) -> bool {
        matches!(self, Self::Toggle | Self::Dim(_) | Self::Temp(_))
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
        4,
        format!(
            "acción «{action}» no implementada; usá on, off, toggle, dim+/-, temp+/- o preset:1..9"
        ),
    )
}

fn apply_key(store: &Store, index: usize, action: &KeyAction) -> Result<()> {
    let light = &store.lights.lights[index];
    let ip = ip_of(light)?;
    let client = UdpClient::new(ip.into());
    match *action {
        KeyAction::On => client
            .set_pilot(&SetPilotParams {
                state: Some(true),
                ..Default::default()
            })
            .map_err(|error| device_error(&light.name, error)),
        KeyAction::Off => client
            .set_pilot(&SetPilotParams {
                state: Some(false),
                ..Default::default()
            })
            .map_err(|error| device_error(&light.name, error)),
        KeyAction::Toggle => {
            let state = !client
                .get_pilot()
                .map_err(|error| device_error(&light.name, error))?
                .state;
            client
                .set_pilot(&SetPilotParams {
                    state: Some(state),
                    ..Default::default()
                })
                .map_err(|error| device_error(&light.name, error))
        }
        KeyAction::Dim(delta) => {
            let pilot = client
                .get_pilot()
                .map_err(|error| device_error(&light.name, error))?;
            let current = pilot
                .dimming
                .ok_or_else(|| coded(1, format!("{}: no informó el brillo", light.name)))?;
            client
                .set_pilot(&SetPilotParams {
                    dimming: Some(clamp_dim(i32::from(current) + delta)),
                    ..Default::default()
                })
                .map_err(|error| device_error(&light.name, error))
        }
        KeyAction::Temp(delta) => {
            let pilot = client
                .get_pilot()
                .map_err(|error| device_error(&light.name, error))?;
            let current = current_temp_or_default(&pilot, light);
            let (min, max) = temp_bounds(light);
            client
                .set_pilot(&SetPilotParams {
                    state: Some(true),
                    temp: Some(clamp_temp(i32::from(current) + delta, min, max)),
                    ..Default::default()
                })
                .map_err(|error| device_error(&light.name, error))
        }
        KeyAction::Preset(preset) => {
            let (r, g, b) = preset_color(preset)
                .ok_or_else(|| coded(4, format!("preset:{preset} no implementado")))?;
            client
                .set_pilot(&SetPilotParams {
                    state: Some(true),
                    r: Some(r),
                    g: Some(g),
                    b: Some(b),
                    ..Default::default()
                })
                .map_err(|error| device_error(&light.name, error))
        }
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

fn selected_indices(store: &Store, reference: Option<&str>) -> Result<Vec<usize>> {
    let target = match reference {
        Some(reference) => Target::Light(target::resolve_light(&store.lights.lights, reference)?),
        None => target::active_target(&store.lights.lights, &store.config.settings.target)?,
    };
    let indices = target::indices_for(&store.lights.lights, &target);
    if indices.is_empty() {
        return Err(coded(2, "el target seleccionado no tiene luces"));
    }
    Ok(indices)
}

fn require_lights(store: &Store) -> Result<()> {
    if store.lights.lights.is_empty() {
        return Err(coded(
            2,
            "no hay luces configuradas; ejecutá `openwiz discover --add`",
        ));
    }
    Ok(())
}

fn ip_of(light: &Light) -> Result<Ipv4Addr> {
    let ip = light.last_ip.as_deref().ok_or_else(|| {
        coded(
            3,
            format!(
                "«{}» no tiene IP conocida; ejecutá `openwiz discover --add`",
                light.name
            ),
        )
    })?;
    ip.parse().map_err(|_| {
        coded(
            3,
            format!("la IP guardada de «{}» no es válida", light.name),
        )
    })
}

fn device_error(name: &str, error: crate::proto::ProtoError) -> anyhow::Error {
    coded(error.exit_code(), format!("{name}: {error}"))
}

fn finish(ok: usize, failures: Vec<String>) -> Result<()> {
    for failure in &failures {
        eprintln!("openwiz: {failure}");
    }
    if ok == 0 {
        Err(coded(3, "no pude comunicarme con ninguna luz"))
    } else {
        Ok(())
    }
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
        assert_eq!(parse_scene("prev", Some(1)).unwrap(), 32);
        assert_eq!(parse_scene("prev", Some(11)).unwrap(), 10);
        assert_eq!(scene_name(11), "Warm white");
        assert!(parse_scene("33", None).is_err());
        assert!(parse_scene("nope", None).is_err());
    }

    #[test]
    fn parses_key_actions() {
        assert_eq!(parse_key_action("on", 10).unwrap(), KeyAction::On);
        assert_eq!(parse_key_action("off", 10).unwrap(), KeyAction::Off);
        assert_eq!(parse_key_action("toggle", 10).unwrap(), KeyAction::Toggle);
        assert_eq!(parse_key_action("dim+", 10).unwrap(), KeyAction::Dim(10));
        assert_eq!(parse_key_action("dim-", 10).unwrap(), KeyAction::Dim(-10));
        assert_eq!(parse_key_action("temp+", 10).unwrap(), KeyAction::Temp(500));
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
            4
        );
        assert_eq!(
            crate::exit_code(&parse_key_action("volume+", 10).unwrap_err()),
            4
        );
        assert_eq!(preset_color(1), Some((255, 0, 0)));
        assert_eq!(preset_color(0), None);
        assert!(!KeyAction::On.needs_lock());
        assert!(!KeyAction::Off.needs_lock());
        assert!(!KeyAction::Preset(1).needs_lock());
        assert!(KeyAction::Toggle.needs_lock());
        assert!(KeyAction::Dim(10).needs_lock());
        assert!(KeyAction::Temp(500).needs_lock());
    }

    #[test]
    fn parses_mac_like_reference_separately() {
        // La resolución de MAC vive en target/store; acá solo se valida que un
        // color con separadores no se confunda con una MAC.
        assert_eq!(crate::store::normalize_mac("255,0,0"), None);
    }
}
