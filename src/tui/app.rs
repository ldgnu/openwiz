//! Estado puro de la TUI. No toca terminal ni red.

use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr},
    time::{Duration, Instant},
};

use crate::{
    discovery::DiscoveredLight,
    engine::{Desired, EngineLight, LightState},
    scenes::SCENES,
    store::{Capabilities, Light},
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
    pub id: String,
    pub room: String,
    pub ip: Option<String>,
    pub group: Option<String>,
    pub hidden: bool,
    pub rgb: bool,
    pub cct_range: Option<[u16; 2]>,
    pub model: Option<String>,
    pub fw_version: Option<String>,
    /// Último temp visto en esta luz; sirve de arranque al volver a modo temperatura.
    pub last_temp: Option<u16>,
}
impl LightMeta {
    pub fn from_light(light: &Light) -> Self {
        Self {
            id: light.id.clone(),
            room: light.room.clone(),
            ip: light.last_ip.clone(),
            group: light.group.clone(),
            hidden: light.hidden,
            rgb: light.capabilities.rgb,
            cct_range: light.capabilities.cct_range,
            model: light.model.clone(),
            fw_version: light.fw_version.clone(),
            last_temp: None,
        }
    }
}

impl Default for LightMeta {
    fn default() -> Self {
        Self {
            id: String::new(),
            room: String::new(),
            ip: None,
            group: None,
            hidden: false,
            rgb: true,
            cct_range: Some([2200, 6500]),
            model: None,
            fw_version: None,
            last_temp: None,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorChannel {
    H,
    S,
    V,
}

impl ColorChannel {
    pub fn label(self) -> &'static str {
        match self {
            Self::H => "H",
            Self::S => "S",
            Self::V => "V",
        }
    }

    fn next(self, delta: isize) -> Self {
        match (self, delta >= 0) {
            (Self::H, true) => Self::S,
            (Self::S, true) => Self::V,
            (Self::V, true) => Self::H,
            (Self::H, false) => Self::V,
            (Self::S, false) => Self::H,
            (Self::V, false) => Self::S,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ColorEditor {
    pub h: u16,
    pub s: u8,
    pub v: u8,
    pub channel: ColorChannel,
    pub warning: Option<String>,
}

impl ColorEditor {
    pub fn rgb(&self) -> (u8, u8, u8) {
        hsv_to_rgb(self.h, self.s, self.v)
    }

    pub fn hex(&self) -> String {
        rgb_hex(self.rgb())
    }
}

#[derive(Debug, Clone)]
pub struct SceneModal {
    pub index: usize,
}

#[derive(Debug, Clone)]
pub struct RenameState {
    pub mac: String,
    pub id: String,
    pub input: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DiscoveredEntry {
    pub mac: String,
    pub ip: String,
    pub model: Option<String>,
    pub fw_version: Option<String>,
    pub capabilities: Capabilities,
    pub known: bool,
    pub added: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DiscoverState {
    pub loading: bool,
    pub error: Option<String>,
    pub entries: Vec<DiscoveredEntry>,
    pub selected: usize,
}

#[derive(Debug, Clone)]
pub enum Modal {
    None,
    Color(ColorEditor),
    Scenes(SceneModal),
    Rename(RenameState),
    Discover(DiscoverState),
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
    pub modal: Modal,
    pub flash_pending: bool,
    pub keyboard_ok: bool,
    filter_before: String,
    pending_brightness: Option<(Vec<(String, u8)>, Instant)>,
    target_pending: Option<(TargetKind, Instant)>,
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
            modal: Modal::None,
            flash_pending: false,
            keyboard_ok: false,
            filter_before: String::new(),
            pending_brightness: None,
            target_pending: None,
        };
        app.remember_initial_temps();
        app.ensure_selected();
        app
    }

    pub fn ui_mode(&self) -> UiMode {
        match self.modal {
            Modal::Color(_) => return UiMode::Color,
            Modal::Scenes(_) => return UiMode::Scenes,
            Modal::Rename(_) => return UiMode::Rename,
            Modal::Discover(_) => return UiMode::Discover,
            Modal::None => {}
        }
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
        self.mark_target_pending();
    }

    pub fn target_all(&mut self) {
        self.target = TargetKind::All;
        self.mark_target_pending();
    }

    pub fn set_target(&mut self, target: TargetKind) {
        self.target = target;
        self.mark_target_pending();
    }

    pub fn set_target_without_pending(&mut self, target: TargetKind) {
        self.target = target;
    }

    fn mark_target_pending(&mut self) {
        self.target_pending = Some((
            self.target.clone(),
            Instant::now() + Duration::from_millis(300),
        ));
    }

    pub fn take_due_target(&mut self, now: Instant) -> Option<TargetKind> {
        let pending = self.target_pending.as_ref()?;
        if now < pending.1 {
            return None;
        }
        self.target_pending.take().map(|(target, _)| target)
    }

    pub fn flush_target(&mut self) -> Option<TargetKind> {
        self.target_pending.take().map(|(target, _)| target)
    }

    pub fn persist_target(&self, store: &mut crate::store::Store) -> anyhow::Result<()> {
        store.config.settings.target = self.target_setting();
        store.save_config()
    }

    pub fn target_setting(&self) -> String {
        match &self.target {
            TargetKind::All => "all".to_string(),
            TargetKind::Group(group) => format!("group:{group}"),
            TargetKind::ThisLight => self
                .selected_state()
                .map(|light| {
                    let id = self.meta_for(&light.mac).id;
                    if id.is_empty() { light.mac.clone() } else { id }
                })
                .unwrap_or_else(|| "all".to_string()),
        }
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

    pub fn set_keyboard_ok(&mut self, ok: bool) {
        self.keyboard_ok = ok;
    }

    pub fn begin_flash(&mut self) -> bool {
        if self.flash_pending {
            return false;
        }
        self.flash_pending = true;
        self.toast = Some("flash enviado…".to_string());
        self.push_log("flash enviado…".to_string());
        true
    }

    pub fn finish_flash(&mut self, result: Result<(), String>) {
        self.flash_pending = false;
        match result {
            Ok(()) => {
                self.toast = Some("flash enviado".to_string());
                self.push_log("flash enviado".to_string());
            }
            Err(error) => {
                let message = format!("flash: {error}");
                self.toast = Some(message.clone());
                self.push_log(message);
            }
        }
    }

    pub fn flash_once<F>(&mut self, runner: F)
    where
        F: FnOnce() -> Result<(), String>,
    {
        if self.begin_flash() {
            let result = runner();
            self.finish_flash(result);
        }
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

    /// Temp real para mostrar en la sección "Temp": `None` cuando la luz está
    /// en RGB/escena y el dispositivo no reporta temperatura.
    pub fn display_temp(&self, mac: &str) -> Option<u16> {
        self.lights
            .iter()
            .find(|light| light.mac == mac)
            .and_then(|light| match light.desired {
                Some(Desired::Temp(value)) => Some(value),
                _ => light.confirmed.as_ref().and_then(|pilot| pilot.temp),
            })
    }

    /// Temp con la que arranca el modo temperatura (`t`): la confirmada, la
    /// última recordada para la luz o un neutro de 4000 K.
    pub fn temp_start(&self, mac: &str) -> u16 {
        self.confirmed_temp(mac)
            .or_else(|| self.meta_for(mac).last_temp)
            .unwrap_or(4000)
    }

    fn confirmed_temp(&self, mac: &str) -> Option<u16> {
        self.lights
            .iter()
            .find(|light| light.mac == mac)
            .and_then(|light| light.confirmed.as_ref().and_then(|pilot| pilot.temp))
    }

    fn remember_temp(&mut self, mac: &str, temp: u16) {
        self.meta.entry(mac.to_string()).or_default().last_temp = Some(temp);
    }

    fn remember_initial_temps(&mut self) {
        let seen: Vec<(String, u16)> = self
            .lights
            .iter()
            .filter_map(|light| {
                let temp = match light.desired {
                    Some(Desired::Temp(value)) => Some(value),
                    _ => light.confirmed.as_ref().and_then(|pilot| pilot.temp),
                };
                temp.map(|temp| (light.mac.clone(), temp))
            })
            .collect();
        for (mac, temp) in seen {
            self.remember_temp(&mac, temp);
        }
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
                let base = self
                    .display_temp(&mac)
                    .unwrap_or_else(|| self.temp_start(&mac));
                let value = (i32::from(base) + delta).clamp(i32::from(min), i32::from(max)) as u16;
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

    pub fn close_modal(&mut self) {
        self.modal = Modal::None;
    }

    pub fn open_color_editor(&mut self) -> bool {
        let Some(light) = self.selected_state() else {
            self.toast = Some("sin luz seleccionada".to_string());
            return false;
        };
        let mac = light.mac.clone();
        let name = light.name.clone();
        if !self.meta_for(&mac).rgb {
            self.toast = Some(format!("{name}: sin soporte RGB"));
            return false;
        }
        let (h, s, v, warning) = match light.confirmed.as_ref().and_then(|pilot| pilot.rgb()) {
            Some(rgb) => {
                let (h, s, v) = rgb_to_hsv(rgb.0, rgb.1, rgb.2);
                (h, s, v, None)
            }
            None => (
                30,
                50,
                100,
                Some("sin RGB confirmado; HSV inicial 30/50/100".to_string()),
            ),
        };
        self.modal = Modal::Color(ColorEditor {
            h,
            s,
            v,
            channel: ColorChannel::H,
            warning,
        });
        true
    }

    pub fn color_editor(&self) -> Option<&ColorEditor> {
        match &self.modal {
            Modal::Color(editor) => Some(editor),
            _ => None,
        }
    }

    pub fn color_adjust(&mut self, delta: i32) {
        if let Modal::Color(editor) = &mut self.modal {
            match editor.channel {
                ColorChannel::H => {
                    editor.h = (i32::from(editor.h) + delta).rem_euclid(360) as u16;
                }
                ColorChannel::S => {
                    editor.s = (i32::from(editor.s) + delta).clamp(0, 100) as u8;
                }
                ColorChannel::V => {
                    editor.v = (i32::from(editor.v) + delta).clamp(0, 100) as u8;
                }
            }
        }
    }

    pub fn color_next_channel(&mut self, delta: isize) {
        if let Modal::Color(editor) = &mut self.modal {
            editor.channel = editor.channel.next(delta);
        }
    }

    pub fn color_reset(&mut self) {
        if let Modal::Color(editor) = &mut self.modal {
            editor.h = 0;
            editor.s = 100;
            editor.v = 100;
        }
    }

    pub fn color_apply(&mut self) -> Option<(Vec<String>, (u8, u8, u8))> {
        let Modal::Color(editor) = &self.modal else {
            return None;
        };
        let rgb = editor.rgb();
        let macs = self.target_macs();
        for mac in &macs {
            self.set_desired(mac, Desired::Color(rgb.0, rgb.1, rgb.2));
        }
        self.modal = Modal::None;
        Some((macs, rgb))
    }

    pub fn open_scenes(&mut self) -> bool {
        let Some(light) = self.selected_state() else {
            self.toast = Some("sin luz seleccionada".to_string());
            return false;
        };
        let current = light
            .confirmed
            .as_ref()
            .and_then(|pilot| pilot.scene_id)
            .unwrap_or(0);
        let index = SCENES
            .iter()
            .position(|(id, _)| u32::from(*id) == current)
            .unwrap_or(0);
        self.modal = Modal::Scenes(SceneModal { index });
        true
    }

    pub fn scene_modal(&self) -> Option<&SceneModal> {
        match &self.modal {
            Modal::Scenes(modal) => Some(modal),
            _ => None,
        }
    }

    pub fn scene_move(&mut self, dx: isize, dy: isize) {
        if let Modal::Scenes(modal) = &mut self.modal {
            let row = modal.index / 8;
            let column = modal.index % 8;
            let column = (column as isize + dx).rem_euclid(8) as usize;
            let row = (row as isize + dy).rem_euclid(4) as usize;
            modal.index = row * 8 + column;
        }
    }

    pub fn selected_scene(&self) -> Option<(u8, &'static str)> {
        let modal = self.scene_modal()?;
        SCENES.get(modal.index).copied()
    }

    pub fn scene_apply(&mut self) -> Option<(Vec<String>, u8)> {
        let (scene, _) = self.selected_scene()?;
        let macs = self.target_macs();
        for mac in &macs {
            self.set_desired(mac, Desired::Scene(scene));
        }
        self.modal = Modal::None;
        Some((macs, scene))
    }

    pub fn open_rename(&mut self) -> bool {
        let Some(light) = self.selected_state() else {
            self.toast = Some("sin luz seleccionada".to_string());
            return false;
        };
        let meta = self.meta_for(&light.mac);
        self.modal = Modal::Rename(RenameState {
            mac: light.mac.clone(),
            id: meta.id,
            input: light.name.clone(),
            error: None,
        });
        true
    }

    pub fn rename_state(&self) -> Option<&RenameState> {
        match &self.modal {
            Modal::Rename(state) => Some(state),
            _ => None,
        }
    }

    pub fn rename_push(&mut self, character: char) {
        if let Modal::Rename(state) = &mut self.modal {
            state.input.push(character);
            state.error = None;
        }
    }

    pub fn rename_backspace(&mut self) {
        if let Modal::Rename(state) = &mut self.modal {
            state.input.pop();
            state.error = None;
        }
    }

    pub fn rename_candidate(&mut self) -> Result<(String, String), String> {
        let Modal::Rename(state) = &self.modal else {
            return Err("no hay rename abierto".to_string());
        };
        let mac = state.mac.clone();
        let input = state.input.clone();
        match self.validate_rename_input(&input, &mac) {
            Ok(name) => {
                if let Modal::Rename(state) = &mut self.modal {
                    state.input = name.clone();
                    state.error = None;
                }
                Ok((mac, name))
            }
            Err(error) => {
                if let Modal::Rename(state) = &mut self.modal {
                    state.error = Some(error.clone());
                }
                Err(error)
            }
        }
    }

    pub fn validate_rename_input(&self, input: &str, mac: &str) -> Result<String, String> {
        if input.chars().any(char::is_control) {
            return Err("el nombre no puede contener caracteres de control".to_string());
        }
        let name = input.trim();
        if name.is_empty() {
            return Err("el nombre no puede estar vacío".to_string());
        }
        if name.chars().count() > 40 {
            return Err("el nombre no puede superar los 40 caracteres".to_string());
        }
        let lower = name.to_lowercase();
        if self
            .lights
            .iter()
            .any(|light| light.mac != mac && light.name.to_lowercase() == lower)
        {
            return Err(format!("ya existe una luz llamada «{name}»"));
        }
        Ok(name.to_string())
    }

    pub fn apply_rename(&mut self, name: &str) {
        if let Modal::Rename(state) = &self.modal
            && let Some(light) = self.lights.iter_mut().find(|light| light.mac == state.mac)
        {
            light.name = name.to_string();
        }
        self.modal = Modal::None;
    }

    pub fn toggle_hidden(&mut self) -> Option<(String, bool)> {
        let mac = self.selected_mac()?;
        let hidden = {
            let meta = self.meta.entry(mac.clone()).or_default();
            meta.hidden = !meta.hidden;
            meta.hidden
        };
        self.toast = Some(if hidden {
            "oculta · h para deshacer".to_string()
        } else {
            "visible".to_string()
        });
        self.ensure_selected();
        Some((mac, hidden))
    }

    pub fn begin_discovery(&mut self) {
        self.modal = Modal::Discover(DiscoverState {
            loading: true,
            ..Default::default()
        });
    }

    pub fn set_discovery_results(&mut self, found: Vec<DiscoveredLight>) {
        let mut entries: Vec<DiscoveredEntry> = found
            .into_iter()
            .map(|light| {
                let model = light.model_name().trim().to_string();
                DiscoveredEntry {
                    mac: light.mac.clone(),
                    ip: light.ip.to_string(),
                    model: (!model.is_empty()).then_some(model),
                    fw_version: light.fw_version().map(str::to_string),
                    capabilities: light.capabilities(),
                    known: self.lights.iter().any(|known| known.mac == light.mac),
                    added: false,
                }
            })
            .collect();
        entries.sort_by(|left, right| {
            left.known
                .cmp(&right.known)
                .then_with(|| left.ip.cmp(&right.ip))
        });
        if let Modal::Discover(state) = &mut self.modal {
            state.loading = false;
            state.error = None;
            state.entries = entries;
            state.selected = 0;
        }
    }

    pub fn set_discovery_error(&mut self, error: String) {
        if let Modal::Discover(state) = &mut self.modal {
            state.loading = false;
            state.error = Some(error);
        }
    }

    pub fn discovery_state(&self) -> Option<&DiscoverState> {
        match &self.modal {
            Modal::Discover(state) => Some(state),
            _ => None,
        }
    }

    pub fn discovery_move(&mut self, delta: isize) {
        if let Modal::Discover(state) = &mut self.modal
            && !state.entries.is_empty()
        {
            let next = (state.selected as isize + delta)
                .clamp(0, state.entries.len().saturating_sub(1) as isize)
                as usize;
            state.selected = next;
        }
    }

    pub fn discovery_add_selected(&mut self) -> Option<DiscoveredEntry> {
        let Modal::Discover(state) = &mut self.modal else {
            return None;
        };
        let entry = state.entries.get_mut(state.selected)?;
        if entry.added {
            return None;
        }
        entry.added = true;
        Some(entry.clone())
    }

    pub fn discovery_add_all_new(&mut self) -> Vec<DiscoveredEntry> {
        let Modal::Discover(state) = &mut self.modal else {
            return Vec::new();
        };
        let mut added = Vec::new();
        for entry in &mut state.entries {
            if !entry.known && !entry.added {
                entry.added = true;
                added.push(entry.clone());
            }
        }
        added
    }

    pub fn add_light_state(&mut self, light: LightState, meta: LightMeta) {
        self.meta.insert(light.mac.clone(), meta);
        self.lights.push(light);
    }

    pub fn update_meta(&mut self, mac: &str, meta: LightMeta) {
        self.meta.insert(mac.to_string(), meta);
    }

    pub fn apply_light_state(&mut self, state: LightState) {
        let temp_seen = match state.desired {
            Some(Desired::Temp(value)) => Some(value),
            _ => state.confirmed.as_ref().and_then(|pilot| pilot.temp),
        };
        let mac = state.mac.clone();
        if let Some(existing) = self.lights.iter_mut().find(|light| light.mac == mac) {
            *existing = state;
        }
        if let Some(temp) = temp_seen {
            self.remember_temp(&mac, temp);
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
        if let Desired::Temp(temp) = desired {
            self.remember_temp(mac, temp);
        }
    }

    fn temp_bounds(&self, mac: &str) -> (u16, u16) {
        match self.meta_for(mac).cct_range {
            Some([min, max]) if min <= max => (min, max),
            _ => (2200, 6500),
        }
    }
}

pub fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (u16, u8, u8) {
    let r = f32::from(r) / 255.0;
    let g = f32::from(g) / 255.0;
    let b = f32::from(b) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let mut h = if delta == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / delta) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    if h < 0.0 {
        h += 360.0;
    }
    let s = if max == 0.0 { 0.0 } else { delta / max };
    (
        (h.round() as i32).rem_euclid(360) as u16,
        (s * 100.0).round() as u8,
        (max * 100.0).round() as u8,
    )
}

pub fn hsv_to_rgb(h: u16, s: u8, v: u8) -> (u8, u8, u8) {
    let h = f32::from(h % 360);
    let s = f32::from(s.min(100)) / 100.0;
    let v = f32::from(v.min(100)) / 100.0;
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r + m) * 255.0).round() as u8,
        ((g + m) * 255.0).round() as u8,
        ((b + m) * 255.0).round() as u8,
    )
}

pub fn rgb_hex((r, g, b): (u8, u8, u8)) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

pub fn engine_light_for(mac: &str, name: &str, ip: &str, port: u16) -> Option<EngineLight> {
    let ip = ip.parse::<Ipv4Addr>().ok()?;
    Some(EngineLight {
        mac: mac.to_string(),
        name: name.to_string(),
        addr: SocketAddr::new(ip.into(), port),
    })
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
            id: "test".to_string(),
            room: room.to_string(),
            ip: None,
            group: group.map(str::to_string),
            hidden: false,
            rgb: true,
            cct_range: Some([2200, 6500]),
            model: None,
            fw_version: None,
            last_temp: None,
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

    #[test]
    fn display_temp_is_none_in_color_mode() {
        let mut app = app();
        app.lights[0].confirmed = Some(crate::proto::Pilot {
            r: Some(255),
            g: Some(0),
            b: Some(0),
            ..Default::default()
        });
        assert_eq!(app.display_temp("a8bb50fa61f0"), None);
        app.lights[0].desired = Some(Desired::Temp(3100));
        assert_eq!(app.display_temp("a8bb50fa61f0"), Some(3100));
        assert_eq!(app.display_temp("no-existe"), None);
    }

    #[test]
    fn temp_start_uses_last_remembered_temp_in_color_mode() {
        let mut app = app();
        assert_eq!(app.temp_start("a8bb50fa61f0"), 4000);
        app.meta.get_mut("a8bb50fa61f0").unwrap().last_temp = Some(3000);
        app.apply_light_state(LightState {
            confirmed: Some(crate::proto::Pilot {
                r: Some(255),
                g: Some(0),
                b: Some(0),
                ..Default::default()
            }),
            ..state("a8bb50fa61f0", "Foco")
        });
        assert_eq!(app.display_temp("a8bb50fa61f0"), None);
        assert_eq!(app.temp_start("a8bb50fa61f0"), 3000);
        assert_eq!(app.plan_temp(-100)[0].1, 2900);
    }

    #[test]
    fn temp_is_remembered_from_desired_events_and_startup() {
        let mut app = app();
        app.adjust_temp(100);
        assert!(matches!(app.lights[0].desired, Some(Desired::Temp(_))));
        assert_eq!(app.meta_for("a8bb50fa61f0").last_temp, Some(4100));

        app.apply_light_state(LightState {
            confirmed: Some(crate::proto::Pilot {
                temp: Some(2900),
                ..Default::default()
            }),
            desired: None,
            ..state("a8bb50fa61f0", "Foco")
        });
        assert_eq!(app.meta_for("a8bb50fa61f0").last_temp, Some(2900));
        assert_eq!(app.temp_start("a8bb50fa61f0"), 2900);

        let mut map = HashMap::new();
        map.insert("a8bb50fa61f0".to_string(), meta(None, "sala"));
        let restored = App::new(
            vec![LightState {
                confirmed: Some(crate::proto::Pilot {
                    temp: Some(2700),
                    ..Default::default()
                }),
                ..state("a8bb50fa61f0", "Foco")
            }],
            map,
        );
        assert_eq!(restored.meta_for("a8bb50fa61f0").last_temp, Some(2700));
    }

    #[test]
    fn hsv_clamps_resets_and_formats_hex() {
        let mut app = app();
        app.lights[0].confirmed = Some(crate::proto::Pilot {
            r: Some(255),
            g: Some(0),
            b: Some(0),
            ..Default::default()
        });
        assert!(app.open_color_editor());
        let editor = app.color_editor().unwrap();
        assert_eq!((editor.h, editor.s, editor.v), (0, 100, 100));
        assert_eq!(editor.hex(), "#FF0000");
        if let Modal::Color(editor) = &mut app.modal {
            editor.h = 359;
            editor.s = 100;
            editor.v = 0;
        }
        app.color_adjust(2);
        app.color_adjust(-50);
        assert_eq!(app.color_editor().unwrap().v, 0);
        app.color_next_channel(1);
        assert_eq!(app.color_editor().unwrap().channel, ColorChannel::S);
        app.color_reset();
        let editor = app.color_editor().unwrap();
        assert_eq!((editor.h, editor.s, editor.v), (0, 100, 100));
        assert_eq!(hsv_to_rgb(0, 100, 100), (255, 0, 0));
        assert_eq!(rgb_to_hsv(255, 0, 0), (0, 100, 100));
    }

    #[test]
    fn color_modal_respects_rgb_capability() {
        let mut app = app();
        app.meta.get_mut("a8bb50fa61f0").unwrap().rgb = false;
        assert!(!app.open_color_editor());
        assert!(app.toast.as_deref().unwrap_or("").contains("RGB"));
    }

    #[test]
    fn scene_grid_navigates_and_selects() {
        let mut app = app();
        app.lights[0].confirmed = Some(crate::proto::Pilot {
            scene_id: Some(11),
            ..Default::default()
        });
        assert!(app.open_scenes());
        assert_eq!(app.scene_modal().unwrap().index, 10);
        app.scene_move(1, 0);
        assert_eq!(app.scene_modal().unwrap().index, 11);
        assert_eq!(app.selected_scene().unwrap().0, 12);
        app.scene_move(-1, -1);
        assert_eq!(app.scene_modal().unwrap().index, 2);
        assert_eq!(app.selected_scene().unwrap().1, "Sunset");
    }

    #[test]
    fn rename_validates_unicode_and_length() {
        let mut app = app();
        assert!(app.open_rename());
        assert!(app.validate_rename_input("Nuevo", "a8bb50fa61f0").is_ok());
        assert!(app.validate_rename_input("", "a8bb50fa61f0").is_err());
        assert!(
            app.validate_rename_input(&"x".repeat(41), "a8bb50fa61f0")
                .is_err()
        );
        assert!(app.validate_rename_input("COCINA", "a8bb50fa61f0").is_err());
        assert!(
            app.validate_rename_input("control\n", "a8bb50fa61f0")
                .is_err()
        );
        app.lights[1].name = "Ñandú".to_string();
        app.lights[2].name = "ñandú".to_string();
        assert!(app.validate_rename_input("ÑANDÚ", "a8bb50fa61f0").is_err());
        if let Modal::Rename(state) = &mut app.modal {
            state.input = String::new();
        }
        assert!(app.rename_candidate().is_err());
        assert!(app.rename_state().unwrap().error.is_some());
        app.apply_rename("Ok");
        assert_eq!(app.lights[0].name, "Ok");
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn hidden_toggle_moves_selection() {
        let mut app = app();
        let mac = app.selected_mac().unwrap();
        let (toggled, hidden) = app.toggle_hidden().unwrap();
        assert_eq!(toggled, mac);
        assert!(hidden);
        assert!(app.meta_for(&mac).hidden);
        assert!(!app.visible_indices().contains(&0));
        assert_ne!(app.selected, 0);
    }

    #[test]
    fn target_is_persisted_in_temporary_store() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("openwiz-tui-target-{nonce}"));
        let paths = crate::store::Paths::new(root.join("config"), root.join("cache"));
        let mut store = crate::store::Store::load_from(paths.clone()).unwrap();
        let mut app = app();
        app.set_target_without_pending(TargetKind::Group("sala".to_string()));
        app.persist_target(&mut store).unwrap();
        let loaded = crate::store::Store::load_from(paths).unwrap();
        assert_eq!(loaded.config.settings.target, "group:sala");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn target_debounces_300ms() {
        let mut app = app();
        let now = Instant::now();
        app.cycle_target();
        assert_eq!(app.take_due_target(now), None);
        assert_eq!(
            app.take_due_target(now + Duration::from_millis(301)),
            Some(TargetKind::Group("sala".to_string()))
        );
    }

    #[test]
    fn discovery_merge_separates_new_and_known() {
        let mut app = app();
        let known = DiscoveredLight {
            ip: "192.0.2.1".parse().unwrap(),
            mac: "a8bb50fa61f0".to_string(),
            pilot: crate::proto::Pilot {
                mac: "a8bb50fa61f0".to_string(),
                ..Default::default()
            },
            system: None,
            model: None,
        };
        let new = DiscoveredLight {
            ip: "192.0.2.2".parse().unwrap(),
            mac: "a8bb50fa61f9".to_string(),
            pilot: crate::proto::Pilot {
                mac: "a8bb50fa61f9".to_string(),
                ..Default::default()
            },
            system: None,
            model: None,
        };
        app.begin_discovery();
        app.set_discovery_results(vec![known, new]);
        let state = app.discovery_state().unwrap();
        assert!(!state.loading);
        assert_eq!(state.entries.len(), 2);
        assert!(!state.entries[0].known, "las nuevas van primero");
        assert!(state.entries[1].known);
        let added = app.discovery_add_selected().unwrap();
        assert_eq!(added.mac, "a8bb50fa61f9");
        assert!(app.discovery_add_all_new().is_empty());
    }
    #[test]
    fn flash_action_calls_runner_once_and_clears_pending() {
        let mut app = app();
        let calls = std::cell::Cell::new(0);
        app.flash_once(|| {
            calls.set(calls.get() + 1);
            Ok(())
        });
        assert_eq!(calls.get(), 1);
        assert!(!app.flash_pending);
        assert!(app.log.iter().any(|line| line.contains("flash enviado")));

        app.flash_pending = true;
        app.flash_once(|| {
            calls.set(calls.get() + 1);
            Ok(())
        });
        assert_eq!(calls.get(), 1, "un flash en curso se ignora");
        app.flash_pending = false;

        app.flash_once(|| Err("sin red".to_string()));
        assert_eq!(calls.get(), 1);
        assert!(!app.flash_pending);
        assert!(app.log.iter().any(|line| line.contains("flash: sin red")));
    }

    #[test]
    fn discovery_added_lights_are_registered_in_engine() {
        use crate::engine::{Engine, EngineSettings};
        use std::time::Duration;

        let mut app = app();
        app.begin_discovery();
        app.set_discovery_results(vec![crate::discovery::DiscoveredLight {
            ip: "127.0.0.1".parse().unwrap(),
            mac: "a8bb50fa61f9".to_string(),
            pilot: crate::proto::Pilot {
                mac: "a8bb50fa61f9".to_string(),
                ..Default::default()
            },
            system: None,
            model: None,
        }]);
        let added = app.discovery_add_all_new();
        assert_eq!(added.len(), 1);
        let light = engine_light_for("a8bb50fa61f9", "Nueva", &added[0].ip, 38899)
            .expect("la entrada tiene IP");
        let (engine, _events) = Engine::start(
            Vec::new(),
            EngineSettings {
                request_timeout: Duration::from_millis(50),
                retries: 0,
                reconcile_every: None,
                coalesce: Duration::from_millis(0),
            },
        );
        engine.add_light(light);
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if engine
                .snapshot()
                .iter()
                .any(|state| state.mac == "a8bb50fa61f9")
            {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        engine.shutdown().unwrap();
    }
}
