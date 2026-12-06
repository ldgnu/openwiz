//! Estado puro de la TUI. No toca terminal ni red.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::{
    engine::{Desired, LightState},
    store::Light,
    tui::keys::UiMode,
};

pub const PRESET_COLORS: [(u8, u8, u8); 9] = [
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

#[derive(Debug, Clone)]
pub struct LightMeta {
    pub room: String,
    pub ip: Option<String>,
    pub group: Option<String>,
    pub hidden: bool,
    pub cct_range: Option<[u16; 2]>,
}

impl LightMeta {
    pub fn from_light(light: &Light) -> Self {
        Self {
            room: light.room.clone(),
            ip: light.last_ip.clone(),
            group: light.group.clone(),
            hidden: light.hidden,
            cct_range: light.capabilities.cct_range,
        }
    }
}

impl Default for LightMeta {
    fn default() -> Self {
        Self {
            room: String::new(),
            ip: None,
            group: None,
            hidden: false,
            cct_range: Some([2200, 6500]),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    List,
    Scope,
    Control,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetKind {
    ThisLight,
    Group(String),
    All,
}

pub struct App {
    pub lights: Vec<LightState>,
    pub selected: usize,
    pub focus: Focus,
    pub target: TargetKind,
    pub filter: String,
    pub help: bool,
    pub log: Vec<String>,
    pub logs_visible: bool,

    pub meta: HashMap<String, LightMeta>,
    pub filter_input: bool,
    pub temp_mode: bool,
    pub toast: Option<String>,
    filter_before: String,
    pending_brightness: Option<(Vec<(String, u8)>, Instant)>,
}

impl App {
    pub fn new(lights: Vec<LightState>, meta: HashMap<String, LightMeta>) -> Self {
        let mut app = Self {
            lights,
            selected: 0,
            focus: Focus::List,
            target: TargetKind::ThisLight,
            filter: String::new(),
            help: false,
            log: Vec::new(),
            logs_visible: false,
            meta,
            filter_input: false,
            temp_mode: false,
            toast: None,
            filter_before: String::new(),
            pending_brightness: None,
        };
        app.ensure_selected();
        app
    }

    pub fn ui_mode(&self) -> UiMode {
        if self.help {
            UiMode::Help
        } else if self.filter_input {
            UiMode::Filter
        } else if self.temp_mode {
            UiMode::Temp
        } else {
            UiMode::Normal
        }
    }

    pub fn visible_indices(&self) -> Vec<usize> {
        let needle = self.filter.trim().to_lowercase();
        self.lights
            .iter()
            .enumerate()
            .filter(|(_, light)| {
                let meta = self.meta_for(&light.mac);
                if meta.hidden {
                    return false;
                }
                if needle.is_empty() {
                    return true;
                }
                let mut haystack = format!("{} {} {}", light.name, light.mac, meta.room);
                if let Some(group) = &meta.group {
                    haystack.push(' ');
                    haystack.push_str(group);
                }
                haystack.to_lowercase().contains(&needle)
            })
            .map(|(index, _)| index)
            .collect()
    }

    pub fn selected_state(&self) -> Option<&LightState> {
        self.lights.get(self.selected)
    }

    pub fn selected_mac(&self) -> Option<String> {
        self.selected_state().map(|light| light.mac.clone())
    }

    pub fn meta_for(&self, mac: &str) -> LightMeta {
        self.meta.get(mac).cloned().unwrap_or_default()
    }

    pub fn ensure_selected(&mut self) {
        let visible = self.visible_indices();
        if visible.is_empty() {
            self.selected = 0;
        } else if !visible.contains(&self.selected) {
            self.selected = visible[0];
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let visible = self.visible_indices();
        let Some(position) = visible.iter().position(|index| *index == self.selected) else {
            if let Some(first) = visible.first() {
                self.selected = *first;
            }
            return;
        };
        let next =
            (position as isize + delta).clamp(0, visible.len().saturating_sub(1) as isize) as usize;
        self.selected = visible[next];
    }

    pub fn home(&mut self) {
        if let Some(first) = self.visible_indices().first() {
            self.selected = *first;
        }
    }

    pub fn end(&mut self) {
        if let Some(last) = self.visible_indices().last() {
            self.selected = *last;
        }
    }

    pub fn cycle_focus(&mut self, backwards: bool) {
        self.focus = match (self.focus, backwards) {
            (Focus::List, false) => Focus::Scope,
            (Focus::Scope, false) => Focus::Control,
            (Focus::Control, false) => Focus::List,
            (Focus::List, true) => Focus::Control,
            (Focus::Control, true) => Focus::Scope,
            (Focus::Scope, true) => Focus::List,
        };
    }

    pub fn cycle_target(&mut self) {
        self.target = match &self.target {
            TargetKind::ThisLight => {
                let group = self
                    .selected_state()
                    .and_then(|light| self.meta_for(&light.mac).group)
                    .filter(|group| !group.trim().is_empty());
                match group {
                    Some(group) => TargetKind::Group(group),
                    None => TargetKind::All,
                }
            }
            TargetKind::Group(_) => TargetKind::All,
            TargetKind::All => TargetKind::ThisLight,
        };
    }

    pub fn target_all(&mut self) {
        self.target = TargetKind::All;
    }

    pub fn target_macs(&self) -> Vec<String> {
        match &self.target {
            TargetKind::ThisLight => self.selected_mac().into_iter().collect(),
            TargetKind::Group(group) => self
                .lights
                .iter()
                .filter(|light| {
                    let meta = self.meta_for(&light.mac);
                    !meta.hidden
                        && meta
                            .group
                            .as_deref()
                            .is_some_and(|value| value.eq_ignore_ascii_case(group))
                })
                .map(|light| light.mac.clone())
                .collect(),
            TargetKind::All => self
                .lights
                .iter()
                .filter(|light| !self.meta_for(&light.mac).hidden)
                .map(|light| light.mac.clone())
                .collect(),
        }
    }

    pub fn target_count(&self) -> usize {
        self.target_macs().len()
    }

    pub fn target_label(&self) -> String {
        match &self.target {
            TargetKind::ThisLight => format!(
                "Esta luz ({})",
                self.selected_state()
                    .map(|light| light.name.as_str())
                    .unwrap_or("—")
            ),
            TargetKind::Group(group) => format!("Grupo: {group} ({})", self.target_count()),
            TargetKind::All => format!("Todas ({})", self.target_count()),
        }
    }

    pub fn begin_filter(&mut self) {
        self.filter_before = self.filter.clone();
        self.filter_input = true;
    }

    pub fn push_filter_char(&mut self, character: char) {
        self.filter.push(character);
        self.ensure_selected();
    }

    pub fn filter_backspace(&mut self) {
        self.filter.pop();
        self.ensure_selected();
    }

    pub fn apply_filter(&mut self) {
        self.filter_input = false;
        self.ensure_selected();
    }

    pub fn cancel_filter(&mut self) {
        self.filter = self.filter_before.clone();
        self.filter_input = false;
        self.ensure_selected();
    }

    pub fn toggle_help(&mut self) {
        self.help = !self.help;
    }

    pub fn enter_temp_mode(&mut self) {
        self.temp_mode = true;
    }

    pub fn exit_temp_mode(&mut self) {
        self.temp_mode = false;
    }

    pub fn toggle_logs(&mut self) {
        self.logs_visible = !self.logs_visible;
    }

    pub fn stub(&mut self, name: &str) {
        let message = format!("{name}: pendiente M2b2");
        self.toast = Some(message.clone());
        self.push_log(message);
    }

    pub fn toggle_power(&mut self) -> Vec<(String, bool)> {
        let macs = self.target_macs();
        let mut updates = Vec::with_capacity(macs.len());
        for mac in macs {
            let on = !self.is_on(&mac);
            self.set_desired(&mac, Desired::Power(on));
            updates.push((mac, on));
        }
        updates
    }

    pub fn is_on(&self, mac: &str) -> bool {
        self.lights
            .iter()
            .find(|light| light.mac == mac)
            .map(|light| match light.desired {
                Some(Desired::Power(on)) => on,
                _ => light.confirmed.as_ref().is_some_and(|pilot| pilot.state),
            })
            .unwrap_or(false)
    }

    pub fn current_dimming(&self, mac: &str) -> u8 {
        self.lights
            .iter()
            .find(|light| light.mac == mac)
            .map(|light| match light.desired {
                Some(Desired::Dimming(value)) => value,
                _ => light
                    .confirmed
                    .as_ref()
                    .and_then(|pilot| pilot.dimming)
                    .unwrap_or(50),
            })
            .unwrap_or(50)
    }

    pub fn current_temp(&self, mac: &str) -> u16 {
        self.lights
            .iter()
            .find(|light| light.mac == mac)
            .map(|light| match light.desired {
                Some(Desired::Temp(value)) => value,
                _ => light
                    .confirmed
                    .as_ref()
                    .and_then(|pilot| pilot.temp)
                    .unwrap_or(4000),
            })
            .unwrap_or(4000)
    }

    pub fn plan_brightness(&self, delta: i32) -> Vec<(String, u8)> {
        self.target_macs()
            .into_iter()
            .map(|mac| {
                let value = (i32::from(self.current_dimming(&mac)) + delta).clamp(1, 100) as u8;
                (mac, value)
            })
            .collect()
    }

    pub fn adjust_brightness(&mut self, delta: i32, now: Instant) {
        let values = self.plan_brightness(delta);
        for (mac, value) in &values {
            self.set_desired(mac, Desired::Dimming(*value));
        }
        if !values.is_empty() {
            self.pending_brightness = Some((values, now + Duration::from_millis(80)));
        }
    }

    pub fn take_due_brightness(&mut self, now: Instant) -> Option<Vec<(String, u8)>> {
        let pending = self.pending_brightness.as_ref()?;
        if now < pending.1 {
            return None;
        }
        self.pending_brightness.take().map(|(values, _)| values)
    }

    pub fn plan_temp(&self, delta: i32) -> Vec<(String, u16)> {
        self.target_macs()
            .into_iter()
            .map(|mac| {
                let (min, max) = self.temp_bounds(&mac);
                let value = (i32::from(self.current_temp(&mac)) + delta)
                    .clamp(i32::from(min), i32::from(max)) as u16;
                (mac, value)
            })
            .collect()
    }

    pub fn adjust_temp(&mut self, delta: i32) -> Vec<(String, u16)> {
        let values = self.plan_temp(delta);
        for (mac, value) in &values {
            self.set_desired(mac, Desired::Temp(*value));
        }
        values
    }

    pub fn apply_preset(&mut self, number: u8) -> Vec<(String, (u8, u8, u8))> {
        let Some(rgb) = preset_rgb(number) else {
            return Vec::new();
        };
        let macs = self.target_macs();
        for mac in &macs {
            self.set_desired(mac, Desired::Color(rgb.0, rgb.1, rgb.2));
        }
        macs.into_iter().map(|mac| (mac, rgb)).collect()
    }

    pub fn apply_light_state(&mut self, state: LightState) {
        if let Some(existing) = self.lights.iter_mut().find(|light| light.mac == state.mac) {
            *existing = state;
        }
        self.ensure_selected();
    }

    pub fn push_error(&mut self, mac: &str, message: &str) {
        self.push_log(format!("{mac}: {message}"));
    }

    pub fn push_log(&mut self, message: String) {
        if self.log.len() >= 200 {
            self.log.remove(0);
        }
        self.log.push(message);
    }

    fn set_desired(&mut self, mac: &str, desired: Desired) {
        if let Some(light) = self.lights.iter_mut().find(|light| light.mac == mac) {
            light.desired = Some(desired);
            light.pending = true;
        }
    }

    fn temp_bounds(&self, mac: &str) -> (u16, u16) {
        match self.meta_for(mac).cct_range {
            Some([min, max]) if min <= max => (min, max),
            _ => (2200, 6500),
        }
    }
}

pub fn preset_rgb(number: u8) -> Option<(u8, u8, u8)> {
    number
        .checked_sub(1)
        .and_then(|index| PRESET_COLORS.get(usize::from(index)).copied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Desired;

    fn state(mac: &str, name: &str) -> LightState {
        LightState {
            mac: mac.to_string(),
            name: name.to_string(),
            desired: None,
            confirmed: None,
            pending: false,
            online: true,
            last_error: None,
            rssi: None,
        }
    }

    fn meta(group: Option<&str>, room: &str) -> LightMeta {
        LightMeta {
            room: room.to_string(),
            ip: None,
            group: group.map(str::to_string),
            hidden: false,
            cct_range: Some([2200, 6500]),
        }
    }

    fn app() -> App {
        let lights = vec![
            state("a8bb50fa61f0", "Foco"),
            state("a8bb50fa61f1", "Cocina"),
            state("a8bb50fa61f2", "Sala"),
        ];
        let mut map = HashMap::new();
        map.insert("a8bb50fa61f0".to_string(), meta(Some("sala"), "sala"));
        map.insert("a8bb50fa61f1".to_string(), meta(Some("cocina"), "cocina"));
        map.insert("a8bb50fa61f2".to_string(), meta(Some("sala"), "sala"));
        App::new(lights, map)
    }

    #[test]
    fn selection_respects_filter() {
        let mut app = app();
        app.push_filter_char('c');
        app.push_filter_char('o');
        app.push_filter_char('c');
        app.push_filter_char('i');
        app.push_filter_char('n');
        app.push_filter_char('a');
        assert_eq!(app.selected_mac().as_deref(), Some("a8bb50fa61f1"));
        app.cancel_filter();
        assert!(app.visible_indices().len() >= 3);
    }

    #[test]
    fn target_cycles_this_group_all() {
        let mut app = app();
        assert_eq!(app.target, TargetKind::ThisLight);
        app.cycle_target();
        assert_eq!(app.target, TargetKind::Group("sala".to_string()));
        app.cycle_target();
        assert_eq!(app.target, TargetKind::All);
        app.cycle_target();
        assert_eq!(app.target, TargetKind::ThisLight);
        app.target_all();
        assert_eq!(app.target, TargetKind::All);
        assert_eq!(app.target_count(), 3);
    }

    #[test]
    fn brightness_is_clamped() {
        let mut app = app();
        app.lights[0].desired = Some(Desired::Dimming(98));
        assert_eq!(app.plan_brightness(5)[0].1, 100);
        app.lights[0].desired = Some(Desired::Dimming(2));
        assert_eq!(app.plan_brightness(-5)[0].1, 1);
    }

    #[test]
    fn preset_applies_to_group_target() {
        let mut app = app();
        app.target = TargetKind::Group("sala".to_string());
        let updates = app.apply_preset(1);
        assert_eq!(updates.len(), 2);
        assert!(updates.iter().all(|(_, rgb)| *rgb == (255, 0, 0)));
        assert!(
            app.lights
                .iter()
                .filter(|light| light.mac != "a8bb50fa61f1")
                .all(|light| light.desired == Some(Desired::Color(255, 0, 0)))
        );
    }

    #[test]
    fn temp_is_clamped() {
        let mut app = app();
        app.lights[0].desired = Some(Desired::Temp(6490));
        assert_eq!(app.plan_temp(100)[0].1, 6500);
        app.lights[0].desired = Some(Desired::Temp(2210));
        assert_eq!(app.plan_temp(-100)[0].1, 2200);
    }
}
