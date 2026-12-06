//! Motor de alertas: patrones, pulsos y restauración del estado.

use std::{collections::HashMap, net::SocketAddr, sync::Arc, thread, time::Duration};

use crate::{
    proto::{Pilot, SetPilotParams, UdpClient},
    store::AlertDefaults,
};

/// Canales que debe usar una alerta según el horario configurado.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Channels {
    pub keyboard: bool,
    pub lights: bool,
}

impl Channels {
    pub fn any(self) -> bool {
        self.keyboard || self.lights
    }
}

/// `true` si `hour` cae dentro de la ventana nocturna `[start, end)`.
///
/// Si `start > end` la ventana cruza la medianoche; si `start == end` no hay
/// ventana nocturna.
pub fn is_night(hour: u8, start: u8, end: u8) -> bool {
    if start == end {
        return false;
    }
    if start < end {
        hour >= start && hour < end
    } else {
        hour >= start || hour < end
    }
}

/// Canales de alerta para una hora concreta.
pub fn channels_for_hour(hour: u8, cfg: &AlertDefaults) -> Channels {
    if is_night(hour, cfg.night_start, cfg.night_end) {
        Channels {
            keyboard: cfg.night_keyboard,
            lights: cfg.night_lights,
        }
    } else {
        Channels {
            keyboard: cfg.day_keyboard,
            lights: cfg.day_lights,
        }
    }
}

/// Hora local actual (0..23), respetando `TZ`.
///
/// `OPENWIZ_FAKE_HOUR` permite forzar una hora en tests e instalaciones de
/// prueba; un valor inválido se ignora.
pub fn current_hour() -> u8 {
    if let Some(hour) = std::env::var("OPENWIZ_FAKE_HOUR")
        .ok()
        .and_then(|value| value.trim().parse::<u8>().ok())
        .filter(|hour| *hour <= 23)
    {
        return hour;
    }
    local_hour().unwrap_or(0)
}

fn local_hour() -> Option<u8> {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    if now == -1 {
        return None;
    }
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&now, &mut tm) }.is_null() {
        return None;
    }
    u8::try_from(tm.tm_hour).ok().filter(|hour| *hour <= 23)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Critical,
    Warning,
    Info,
}

impl Level {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "critical" => Some(Self::Critical),
            "warning" => Some(Self::Warning),
            "info" => Some(Self::Info),
            _ => None,
        }
    }

    pub fn color(self) -> (u8, u8, u8) {
        match self {
            Self::Critical => (0xFF, 0x00, 0x00),
            Self::Warning => (0xFF, 0xB0, 0x00),
            Self::Info => (0x38, 0xBD, 0xF8),
        }
    }

    pub fn pattern(self) -> Pattern {
        match self {
            Self::Critical => Pattern::Triple,
            Self::Warning => Pattern::Double,
            Self::Info => Pattern::Pulse,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    Pulse,
    Double,
    Triple,
    Breath,
}

impl Pattern {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "pulse" => Some(Self::Pulse),
            "double" => Some(Self::Double),
            "triple" => Some(Self::Triple),
            "breath" => Some(Self::Breath),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AlertSpec {
    pub level: Level,
    pub pattern: Option<Pattern>,
    pub color: Option<(u8, u8, u8)>,
    pub duration: Option<Duration>,
    pub keyboard: bool,
}

impl AlertSpec {
    pub fn new(level: Level) -> Self {
        Self {
            level,
            pattern: None,
            color: None,
            duration: None,
            keyboard: false,
        }
    }

    pub fn color(&self) -> (u8, u8, u8) {
        self.color.unwrap_or_else(|| self.level.color())
    }

    pub fn pattern(&self) -> Pattern {
        self.pattern.unwrap_or_else(|| self.level.pattern())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlertOutcome {
    pub pulsed: Vec<String>,
    pub skipped: Vec<(String, String)>,
    pub keyboard: bool,
}

pub trait AlertIo: Sync {
    fn snapshot(&self, mac: &str) -> Option<Pilot>;
    fn apply(&self, mac: &str, params: &SetPilotParams) -> Result<(), String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub on: bool,
    pub dimming: u8,
    pub duration: Duration,
}

pub fn pattern_steps(spec: &AlertSpec) -> Vec<Step> {
    let pattern = spec.pattern();
    if pattern == Pattern::Breath {
        let cycles = spec
            .duration
            .map(|duration| {
                let capped = duration.min(Duration::from_secs(60));
                (capped.as_millis().div_ceil(3000)).clamp(1, 20) as usize
            })
            .unwrap_or(1);
        let mut steps = Vec::with_capacity(cycles * 12);
        for _ in 0..cycles {
            for index in 0..12u32 {
                let dimming = if index <= 5 {
                    10 + index * 18
                } else {
                    10 + (11 - index) * 18
                } as u8;
                steps.push(Step {
                    on: true,
                    dimming,
                    duration: Duration::from_millis(250),
                });
            }
        }
        return steps;
    }

    let (on, off): (u64, u64) = match pattern {
        Pattern::Pulse => (400, 0),
        Pattern::Double => (220, 160),
        Pattern::Triple => (180, 120),
        Pattern::Breath => unreachable!(),
    };
    let cycle = on + off;
    let cycles = spec
        .duration
        .map(|duration| {
            let capped = duration.min(Duration::from_secs(60));
            (capped.as_millis().div_ceil(u128::from(cycle))).clamp(1, 20) as usize
        })
        .unwrap_or(match pattern {
            Pattern::Pulse => 1,
            Pattern::Double => 2,
            Pattern::Triple => 3,
            Pattern::Breath => 1,
        });
    let on = spec.duration.map_or(on, |duration| {
        if cycles == 1 && duration.as_millis() < u128::from(on) {
            duration.as_millis().max(1) as u64
        } else {
            on
        }
    });

    let mut steps = Vec::with_capacity(cycles * if off == 0 { 1 } else { 2 });
    for _ in 0..cycles {
        steps.push(Step {
            on: true,
            dimming: 100,
            duration: Duration::from_millis(on),
        });
        if off > 0 {
            steps.push(Step {
                on: false,
                dimming: 0,
                duration: Duration::from_millis(off),
            });
        }
    }
    steps
}

pub fn run(spec: &AlertSpec, lights: &[(String, String)], io: &dyn AlertIo) -> AlertOutcome {
    let mut outcome = AlertOutcome::default();
    let mut snapshots = Vec::new();

    for (mac, name) in lights {
        match io.snapshot(mac) {
            Some(pilot) => snapshots.push((mac.clone(), name.clone(), pilot)),
            None => outcome
                .skipped
                .push((mac.clone(), format!("{name}: no se pudo tomar snapshot"))),
        }
    }
    if snapshots.is_empty() {
        return outcome;
    }

    let spec = Arc::new(spec.clone());
    let mut results = Vec::new();
    thread::scope(|scope| {
        let mut handles = Vec::new();
        for (mac, name, snapshot) in snapshots {
            let spec = Arc::clone(&spec);
            handles.push(scope.spawn(move || {
                let result = pulse_light(&spec, &mac, &snapshot, io);
                (mac, name, result)
            }));
        }
        for handle in handles {
            if let Ok(result) = handle.join() {
                results.push(result);
            }
        }
    });

    for (mac, name, result) in results {
        match result {
            Ok(()) => outcome.pulsed.push(mac),
            Err(error) => outcome.skipped.push((mac, format!("{name}: {error}"))),
        }
    }
    outcome
}

fn pulse_light(
    spec: &AlertSpec,
    mac: &str,
    snapshot: &Pilot,
    io: &dyn AlertIo,
) -> Result<(), String> {
    let color = spec.color();
    let mut pulse_error = None;
    for step in pattern_steps(spec) {
        let params = if step.on {
            SetPilotParams {
                state: Some(true),
                dimming: Some(step.dimming),
                r: Some(color.0),
                g: Some(color.1),
                b: Some(color.2),
                ..Default::default()
            }
        } else {
            SetPilotParams {
                state: Some(false),
                ..Default::default()
            }
        };
        if let Err(error) = io.apply(mac, &params) {
            pulse_error = Some(error);
            break;
        }
        thread::sleep(step.duration);
    }

    let restore = restore_params(snapshot);
    let mut restore_error = None;
    for attempt in 0..3 {
        match io.apply(mac, &restore) {
            Ok(()) => {
                restore_error = None;
                break;
            }
            Err(error) => {
                restore_error = Some(error);
                if attempt < 2 {
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }

    if let Some(error) = restore_error {
        return Err(format!("no se pudo restaurar el estado: {error}"));
    }
    if let Some(error) = pulse_error {
        return Err(format!("pulso interrumpido: {error}"));
    }
    Ok(())
}

pub fn restore_params(pilot: &Pilot) -> SetPilotParams {
    let mut params = SetPilotParams {
        state: Some(pilot.state),
        dimming: pilot.dimming,
        ..Default::default()
    };
    if !pilot.state {
        return params;
    }
    if let (Some(r), Some(g), Some(b)) = (pilot.r, pilot.g, pilot.b) {
        params.r = Some(r);
        params.g = Some(g);
        params.b = Some(b);
    } else if let Some(temp) = pilot.temp {
        params.temp = Some(temp);
    } else if let Some(scene) = pilot.scene_id.filter(|scene| *scene > 0) {
        params.scene_id = Some(scene);
    }
    params
}

/// Implementación real de IO para UDP.
pub struct UdpAlertIo {
    addrs: HashMap<String, SocketAddr>,
    timeout: Duration,
    retries: u32,
}

impl UdpAlertIo {
    pub fn new(addrs: HashMap<String, SocketAddr>, timeout: Duration, retries: u32) -> Self {
        Self {
            addrs,
            timeout,
            retries,
        }
    }
}

impl AlertIo for UdpAlertIo {
    fn snapshot(&self, mac: &str) -> Option<Pilot> {
        let addr = *self.addrs.get(mac)?;
        UdpClient::with_options(addr, self.timeout, self.retries)
            .get_pilot()
            .ok()
    }

    fn apply(&self, mac: &str, params: &SetPilotParams) -> Result<(), String> {
        let addr = *self
            .addrs
            .get(mac)
            .ok_or_else(|| "luz sin IP conocida".to_string())?;
        UdpClient::with_options(addr, self.timeout, self.retries)
            .set_pilot(params)
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn durations(spec: &AlertSpec) -> Vec<u64> {
        pattern_steps(spec)
            .into_iter()
            .map(|step| step.duration.as_millis() as u64)
            .collect()
    }

    fn default_channels(hour: u8) -> Channels {
        channels_for_hour(hour, &AlertDefaults::default())
    }

    #[test]
    fn night_hours_use_night_channels() {
        for hour in [21, 23, 0, 3] {
            let channels = default_channels(hour);
            assert!(channels.keyboard, "hora {hour}: teclado de noche");
            assert!(channels.lights, "hora {hour}: foco de noche");
            assert!(channels.any());
        }
    }

    #[test]
    fn day_hours_use_keyboard_only_by_default() {
        for hour in [4, 12, 20] {
            let channels = default_channels(hour);
            assert!(channels.keyboard, "hora {hour}: teclado de día");
            assert!(!channels.lights, "hora {hour}: sin foco de día");
        }
    }

    #[test]
    fn night_window_crosses_midnight() {
        let cfg = AlertDefaults {
            night_start: 22,
            night_end: 6,
            ..AlertDefaults::default()
        };
        for hour in [22, 23, 0, 5] {
            let channels = channels_for_hour(hour, &cfg);
            assert!(channels.lights, "hora {hour} debe ser noche");
        }
        for hour in [6, 21] {
            let channels = channels_for_hour(hour, &cfg);
            assert!(!channels.lights, "hora {hour} debe ser día");
        }
    }

    #[test]
    fn night_window_within_a_day() {
        let cfg = AlertDefaults {
            night_start: 1,
            night_end: 5,
            ..AlertDefaults::default()
        };
        assert!(channels_for_hour(1, &cfg).lights);
        assert!(channels_for_hour(4, &cfg).lights);
        assert!(!channels_for_hour(5, &cfg).lights);
        assert!(!channels_for_hour(0, &cfg).lights);
    }

    #[test]
    fn equal_start_and_end_means_no_night() {
        let cfg = AlertDefaults {
            night_start: 0,
            night_end: 0,
            ..AlertDefaults::default()
        };
        for hour in [0, 5, 12, 23] {
            let channels = channels_for_hour(hour, &cfg);
            assert!(!channels.lights, "hora {hour}: no hay noche con start==end");
            assert!(channels.keyboard);
        }
    }

    #[test]
    fn fake_hour_override_is_parsed_and_invalid_is_ignored() {
        let previous = std::env::var_os("OPENWIZ_FAKE_HOUR");
        unsafe {
            std::env::set_var("OPENWIZ_FAKE_HOUR", "7");
        }
        assert_eq!(current_hour(), 7);
        unsafe {
            std::env::set_var("OPENWIZ_FAKE_HOUR", "99");
        }
        assert!(current_hour() <= 23);
        unsafe {
            std::env::set_var("OPENWIZ_FAKE_HOUR", "noche");
        }
        assert!(current_hour() <= 23);
        match previous {
            Some(value) => unsafe { std::env::set_var("OPENWIZ_FAKE_HOUR", value) },
            None => unsafe { std::env::remove_var("OPENWIZ_FAKE_HOUR") },
        }
    }

    #[test]
    fn patterns_generate_expected_timings() {
        let triple = AlertSpec::new(Level::Critical);
        assert_eq!(durations(&triple), vec![180, 120, 180, 120, 180, 120]);
        let double = AlertSpec::new(Level::Warning);
        assert_eq!(durations(&double), vec![220, 160, 220, 160]);
        let pulse = AlertSpec::new(Level::Info);
        assert_eq!(durations(&pulse), vec![400]);

        let mut breath = AlertSpec::new(Level::Info);
        breath.pattern = Some(Pattern::Breath);
        let steps = pattern_steps(&breath);
        assert_eq!(steps.len(), 12);
        assert_eq!(
            steps
                .iter()
                .map(|s| s.duration.as_millis() as u64)
                .sum::<u64>(),
            3000
        );
        assert_eq!(steps.first().unwrap().dimming, 10);
        assert_eq!(steps.last().unwrap().dimming, 10);
        assert_eq!(steps.iter().map(|s| s.dimming).max(), Some(100));

        let mut windowed = AlertSpec::new(Level::Critical);
        windowed.duration = Some(Duration::from_millis(700));
        assert_eq!(pattern_steps(&windowed).len(), 6);
        windowed.duration = Some(Duration::from_secs(120));
        assert_eq!(pattern_steps(&windowed).len(), 40);
    }

    #[test]
    fn restore_uses_rgb_temp_or_scene() {
        let rgb = Pilot {
            state: true,
            dimming: Some(42),
            r: Some(1),
            g: Some(2),
            b: Some(3),
            ..Default::default()
        };
        let params = restore_params(&rgb);
        assert_eq!((params.r, params.g, params.b), (Some(1), Some(2), Some(3)));
        assert_eq!(params.dimming, Some(42));

        let temp = Pilot {
            state: true,
            dimming: Some(80),
            temp: Some(2700),
            ..Default::default()
        };
        let params = restore_params(&temp);
        assert_eq!(params.temp, Some(2700));
        assert_eq!(params.r, None);

        let scene = Pilot {
            state: true,
            dimming: Some(10),
            scene_id: Some(11),
            ..Default::default()
        };
        let params = restore_params(&scene);
        assert_eq!(params.scene_id, Some(11));
        assert_eq!(params.state, Some(true));
    }

    #[test]
    fn restore_off_light_has_no_scene_or_color() {
        let pilot = Pilot {
            state: false,
            dimming: Some(100),
            scene_id: Some(11),
            temp: Some(2700),
            r: Some(1),
            g: Some(2),
            b: Some(3),
            ..Default::default()
        };
        let params = restore_params(&pilot);
        assert_eq!(params.state, Some(false));
        assert_eq!(params.dimming, Some(100));
        assert_eq!(params.scene_id, None);
        assert_eq!(params.temp, None);
        assert_eq!((params.r, params.g, params.b), (None, None, None));
    }
}
