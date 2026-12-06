//! TUI de openwiz basada en el motor concurrente.

pub mod app;
pub mod keys;
pub mod ui;

use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;
use crossterm::{
    cursor,
    event::{self, Event as CrosstermEvent, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::CrosstermBackend};

use crate::{
    alerts::{self, AlertSpec, Level, Pattern, UdpAlertIo},
    discovery::{self, DiscoverOptions, DiscoveredLight},
    engine::{Engine, EngineLight, EngineSettings, Event, LightState},
    keyboard,
    proto::PORT,
    store::{Light, Store, suggested_name},
    target::{self, Target},
    tui::app::{App, DiscoveredEntry, LightMeta, Modal, TargetKind},
};

use crate::tui::keys::Action;

pub fn run(store: &mut Store) -> Result<()> {
    let mut lights = Vec::new();
    let mut meta = HashMap::new();
    let mut engine_lights = Vec::new();

    for light in &store.lights.lights {
        meta.insert(light.mac.clone(), LightMeta::from_light(light));
        lights.push(LightState {
            mac: light.mac.clone(),
            name: light.name.clone(),
            desired: None,
            confirmed: None,
            pending: false,
            online: false,
            last_error: None,
            rssi: None,
        });
        if light.hidden {
            continue;
        }
        if let Some(ip) = light
            .last_ip
            .as_deref()
            .and_then(|ip| ip.parse::<Ipv4Addr>().ok())
        {
            engine_lights.push(EngineLight {
                mac: light.mac.clone(),
                name: light.name.clone(),
                addr: SocketAddr::new(ip.into(), PORT),
            });
        }
    }

    let mut app = App::new(lights, meta);
    app.set_sync_enabled(store.config.settings.sync.enabled);
    app.set_keyboard_ok(keyboard_status_ok());
    apply_initial_target(store, &mut app);
    let settings = EngineSettings {
        request_timeout: Duration::from_millis(700),
        retries: 1,
        reconcile_every: Some(Duration::from_secs(30)),
        coalesce: Duration::from_millis(120),
    };
    let (engine, events) = Engine::start(engine_lights, settings);
    engine.refresh_all();

    let ui_result = run_terminal(&mut app, &engine, &events, store);
    let shutdown_result = shutdown_engine(engine);
    ui_result?;
    shutdown_result?;
    Ok(())
}

struct TerminalGuard {
    active: bool,
}

impl TerminalGuard {
    fn new() -> Self {
        Self { active: true }
    }

    fn restore(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        restore_terminal();
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen, cursor::Show);
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        previous(info);
    }));
}

fn run_terminal(
    app: &mut App,
    engine: &Engine,
    events: &Receiver<Event>,
    store: &mut Store,
) -> Result<()> {
    install_panic_hook();
    let mut guard = TerminalGuard::new();
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let _ = terminal.clear();

    let result = ui_loop(&mut terminal, app, engine, events, store);
    guard.restore();
    result
}

fn ui_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    engine: &Engine,
    events: &Receiver<Event>,
    store: &mut Store,
) -> Result<()> {
    let mut quit = false;
    let mut discovery_rx: Option<Receiver<Result<Vec<DiscoveredLight>, String>>> = None;
    let mut flash_rx: Option<Receiver<Result<(), String>>> = None;
    let mut last_keyboard_check = Instant::now();
    while !quit {
        if event::poll(Duration::from_millis(100))?
            && let CrosstermEvent::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            let action = keys::map_key(key, app.ui_mode());
            handle_action(
                action,
                app,
                engine,
                store,
                &mut quit,
                &mut discovery_rx,
                &mut flash_rx,
            )?;
        }

        while let Ok(event) = events.try_recv() {
            handle_engine_event(app, event);
        }

        if let Some(receiver) = &discovery_rx {
            match receiver.try_recv() {
                Ok(Ok(found)) => {
                    app.set_discovery_results(found);
                    discovery_rx = None;
                }
                Ok(Err(error)) => {
                    app.set_discovery_error(error);
                    discovery_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    app.set_discovery_error("discovery terminó sin respuesta".to_string());
                    discovery_rx = None;
                }
            }
        }

        if let Some(receiver) = &flash_rx {
            match receiver.try_recv() {
                Ok(result) => {
                    app.finish_flash(result);
                    flash_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    app.finish_flash(Err("el thread de flash terminó sin resultado".to_string()));
                    flash_rx = None;
                }
            }
        }

        if last_keyboard_check.elapsed() >= Duration::from_secs(10) {
            app.set_keyboard_ok(keyboard_status_ok());
            last_keyboard_check = Instant::now();
        }

        if let Some(values) = app.take_due_brightness(Instant::now()) {
            for (mac, value) in values {
                engine.set_dimming(&[mac], value);
            }
        }
        if app.take_due_target(Instant::now()).is_some() {
            persist_target(store, app)?;
        }

        terminal.draw(|frame| ui::render(frame, app))?;
    }
    if app.flush_target().is_some() {
        persist_target(store, app)?;
    }
    Ok(())
}

fn handle_action(
    action: Action,
    app: &mut App,
    engine: &Engine,
    store: &mut Store,
    quit: &mut bool,
    discovery_rx: &mut Option<Receiver<Result<Vec<DiscoveredLight>, String>>>,
    flash_rx: &mut Option<Receiver<Result<(), String>>>,
) -> Result<()> {
    match action {
        Action::Quit => *quit = true,
        Action::ToggleHelp => app.toggle_help(),
        Action::FocusNext => app.cycle_focus(false),
        Action::FocusPrev => app.cycle_focus(true),
        Action::Up => app.move_selection(-1),
        Action::Down => app.move_selection(1),
        Action::Home => app.home(),
        Action::End => app.end(),
        Action::TogglePower => {
            for (mac, on) in app.toggle_power() {
                engine.set_power(&[mac], on);
            }
        }
        Action::BrightnessDown => app.adjust_brightness(-5, Instant::now()),
        Action::BrightnessUp => app.adjust_brightness(5, Instant::now()),
        Action::Color => {
            if app.open_color_editor() {
                app.push_log("editor de color".to_string());
            } else if let Some(toast) = &app.toast {
                app.push_log(toast.clone());
            }
        }
        Action::TempMode => app.enter_temp_mode(),
        Action::Scene => {
            if app.open_scenes() {
                app.push_log("selector de escenas".to_string());
            }
        }
        Action::Preset(number) => {
            for (mac, rgb) in app.apply_preset(number) {
                engine.set_color(&[mac], rgb);
            }
            app.push_log(format!("preset {number}"));
        }
        Action::CycleTarget => {
            app.cycle_target();
            app.push_log(format!("alcance: {}", app.target_label()));
        }
        Action::TargetAll => {
            app.target_all();
            app.push_log("alcance: todas".to_string());
        }
        Action::Discover => {
            app.begin_discovery();
            *discovery_rx = Some(start_discovery(store));
        }
        Action::Rename => {
            app.open_rename();
        }
        Action::StartFilter => app.begin_filter(),
        Action::Hide => {
            if let Some((mac, hidden)) = app.toggle_hidden() {
                persist_hidden(store, &mac, hidden)?;
                app.push_log(if hidden {
                    format!("{mac}: oculta")
                } else {
                    format!("{mac}: visible")
                });
            }
        }
        Action::Flash => {
            if !app.flash_pending
                && let Some(receiver) = start_flash(store, app)
            {
                *flash_rx = Some(receiver);
            }
        }
        Action::Sync => {
            app.toggle_sync(store);
        }
        Action::SyncPerLight => {
            // TODO: sync por luz requiere un flag enabled por Light en el store.
            let message = "sync por luz: próximamente".to_string();
            app.toast = Some(message.clone());
            app.push_log(message);
        }
        Action::Log => {
            app.toggle_logs();
            app.push_log("log".to_string());
        }
        Action::TempDown(step) => {
            for (mac, temp) in app.adjust_temp(-i32::from(step)) {
                engine.set_temp(&[mac], temp);
            }
        }
        Action::TempUp(step) => {
            for (mac, temp) in app.adjust_temp(i32::from(step)) {
                engine.set_temp(&[mac], temp);
            }
        }
        Action::Text(character) => {
            if matches!(app.modal, Modal::Rename(_)) {
                app.rename_push(character);
            } else {
                app.push_filter_char(character);
            }
        }
        Action::Backspace => {
            if matches!(app.modal, Modal::Rename(_)) {
                app.rename_backspace();
            } else {
                app.filter_backspace();
            }
        }
        Action::FilterApply => app.apply_filter(),
        Action::FilterCancel => app.cancel_filter(),
        Action::ExitTemp => app.exit_temp_mode(),
        Action::ModalConfirm => match app.modal.clone() {
            Modal::Color(_) => {
                if let Some((macs, rgb)) = app.color_apply() {
                    for mac in macs {
                        engine.set_color(&[mac], rgb);
                    }
                    app.push_log(format!("color {}", crate::tui::app::rgb_hex(rgb)));
                }
            }
            Modal::Scenes(_) => {
                if let Some((macs, scene)) = app.scene_apply() {
                    for mac in macs {
                        engine.set_scene(&[mac], scene);
                    }
                    app.push_log(format!("escena {scene}"));
                }
            }
            Modal::Rename(_) => {
                if let Ok((mac, name)) = app.rename_candidate() {
                    persist_rename(store, &mac, &name)?;
                    app.apply_rename(&name);
                    app.push_log(format!("{name}: renombrada"));
                }
            }
            Modal::Discover(_) => {
                app.close_modal();
                engine.refresh_all();
            }
            Modal::None => {}
        },
        Action::ModalCancel => app.close_modal(),
        Action::ModalLeft => {
            if matches!(app.modal, Modal::Scenes(_)) {
                app.scene_move(-1, 0);
            }
        }
        Action::ModalRight => {
            if matches!(app.modal, Modal::Scenes(_)) {
                app.scene_move(1, 0);
            }
        }
        Action::ModalUp => match &app.modal {
            Modal::Scenes(_) => app.scene_move(0, -1),
            Modal::Discover(_) => app.discovery_move(-1),
            _ => {}
        },
        Action::ModalDown => match &app.modal {
            Modal::Scenes(_) => app.scene_move(0, 1),
            Modal::Discover(_) => app.discovery_move(1),
            _ => {}
        },
        Action::ModalAdjust(delta) => app.color_adjust(delta),
        Action::ModalChannelNext => app.color_next_channel(1),
        Action::ModalChannelPrev => app.color_next_channel(-1),
        Action::ModalReset => app.color_reset(),
        Action::ModalAdd => {
            if let Some(entry) = app.discovery_add_selected() {
                persist_discovered(store, app, &entry, engine)?;
                engine.refresh_all();
            }
        }
        Action::ModalAddAll => {
            for entry in app.discovery_add_all_new() {
                persist_discovered(store, app, &entry, engine)?;
            }
            engine.refresh_all();
        }
        Action::Noop => {}
    }
    Ok(())
}

fn apply_initial_target(store: &Store, app: &mut App) {
    let target = target::active_target(&store.lights.lights, &store.config.settings.target);
    match target {
        Target::All => app.set_target_without_pending(TargetKind::All),
        Target::Group(group) => app.set_target_without_pending(TargetKind::Group(group)),
        Target::Light(index) => {
            if store.lights.lights[index].hidden {
                app.set_target_without_pending(TargetKind::All);
            } else {
                app.selected = index;
                app.set_target_without_pending(TargetKind::ThisLight);
            }
        }
    }
    app.ensure_selected();
}

fn persist_target(store: &mut Store, app: &App) -> Result<()> {
    app.persist_target(store)
}

fn persist_rename(store: &mut Store, mac: &str, name: &str) -> Result<()> {
    if let Some(light) = store
        .lights
        .lights
        .iter_mut()
        .find(|light| light.mac == mac)
    {
        light.name = name.to_string();
        store.save_lights()?;
    }
    Ok(())
}

fn persist_hidden(store: &mut Store, mac: &str, hidden: bool) -> Result<()> {
    if let Some(light) = store
        .lights
        .lights
        .iter_mut()
        .find(|light| light.mac == mac)
    {
        light.hidden = hidden;
        store.save_lights()?;
    }
    Ok(())
}

fn start_discovery(store: &Store) -> Receiver<Result<Vec<DiscoveredLight>, String>> {
    let probe_ips = store
        .lights
        .lights
        .iter()
        .filter_map(|light| light.last_ip.as_deref())
        .filter_map(|ip| ip.parse().ok())
        .collect();
    let options = DiscoverOptions {
        timeout: Duration::from_millis(800),
        probe_ips,
        subnet: None,
        quiet: true,
    };
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let result = discovery::discover(&options).map_err(|error| error.to_string());
        let _ = sender.send(result);
    });
    receiver
}

fn persist_discovered(
    store: &mut Store,
    app: &mut App,
    entry: &DiscoveredEntry,
    engine: &Engine,
) -> Result<()> {
    if let Some(index) = store.find_by_mac(&entry.mac) {
        let light = &mut store.lights.lights[index];
        light.last_ip = Some(entry.ip.clone());
        light.capabilities = entry.capabilities.clone();
        light.model = entry.model.clone();
        light.fw_version = entry.fw_version.clone();
        let mac = light.mac.clone();
        let name = light.name.clone();
        let ip = light.last_ip.clone();
        let meta = LightMeta::from_light(light);
        store.save_lights()?;
        app.update_meta(&mac, meta);
        if let Some(engine_light) = ip
            .as_deref()
            .and_then(|ip| crate::tui::app::engine_light_for(&mac, &name, ip, PORT))
        {
            engine.add_light(engine_light);
        }
        app.push_log(format!("{mac}: actualizada por discovery"));
    } else {
        let name = suggested_name(
            entry.model.as_deref().unwrap_or(""),
            &entry.mac,
            &store.lights.lights,
        );
        let light = Light {
            name,
            mac: entry.mac.clone(),
            last_ip: Some(entry.ip.clone()),
            capabilities: entry.capabilities.clone(),
            model: entry.model.clone(),
            fw_version: entry.fw_version.clone(),
            ..Default::default()
        };
        let index = store.add_light(light)?;
        let light = store.lights.lights[index].clone();
        store.save_lights()?;
        let meta = LightMeta::from_light(&light);
        app.add_light_state(
            LightState {
                mac: light.mac.clone(),
                name: light.name.clone(),
                desired: None,
                confirmed: None,
                pending: false,
                online: false,
                last_error: None,
                rssi: None,
            },
            meta,
        );
        let name = light.name.clone();
        if let Some(engine_light) =
            crate::tui::app::engine_light_for(&light.mac, &name, &entry.ip, PORT)
        {
            engine.add_light(engine_light);
        }
        app.push_log(format!("{}: agregada", light.mac));
    }
    Ok(())
}

fn keyboard_status_ok() -> bool {
    keyboard::keyboard_status()
        .map(|status| status.available && status.connected)
        .unwrap_or(false)
}

fn start_flash(store: &Store, app: &mut App) -> Option<Receiver<Result<(), String>>> {
    let target_macs = app.target_macs();
    let mut addrs = HashMap::new();
    let mut lights = Vec::new();
    for mac in &target_macs {
        let Some(light) = store.lights.lights.iter().find(|light| light.mac == *mac) else {
            continue;
        };
        let Some(ip) = light
            .last_ip
            .as_deref()
            .and_then(|ip| ip.parse::<Ipv4Addr>().ok())
        else {
            continue;
        };
        addrs.insert(mac.clone(), SocketAddr::new(ip.into(), PORT));
        lights.push((mac.clone(), light.name.clone()));
    }
    if !app.begin_flash() {
        return None;
    }
    if addrs.is_empty() {
        app.finish_flash(Err("sin luces con IP para flash".to_string()));
        return None;
    }
    let spec = AlertSpec {
        level: Level::Info,
        pattern: Some(Pattern::Pulse),
        color: None,
        duration: Some(Duration::from_millis(300)),
        keyboard: true,
    };
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let io = UdpAlertIo::new(addrs, Duration::from_millis(700), 0);
        let keyboard_handle = if keyboard::available() {
            Some(thread::spawn(|| {
                keyboard::flash((0x38, 0xBD, 0xF8), Duration::from_millis(300))
            }))
        } else {
            None
        };
        let outcome = alerts::run(&spec, &lights, &io);
        if let Some(handle) = keyboard_handle {
            let _ = handle.join();
        }
        let result = if outcome.pulsed.is_empty() {
            Err("ninguna luz respondió al flash".to_string())
        } else {
            Ok(())
        };
        let _ = sender.send(result);
    });
    Some(receiver)
}

fn handle_engine_event(app: &mut App, event: Event) {
    match event {
        Event::LightUpdated(state) => {
            let name = state.name.clone();
            let status = if state.pending {
                "pendiente"
            } else if state.online {
                "online"
            } else {
                "offline"
            };
            app.apply_light_state(state);
            app.push_log(format!("{name}: {status}"));
        }
        Event::Error { mac, message } => {
            app.push_error(&mac, &message);
        }
        Event::Log(message) => app.push_log(message),
        Event::Shutdown => app.push_log("motor detenido".to_string()),
    }
}

fn shutdown_engine(engine: Engine) -> io::Result<()> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(engine.shutdown());
    });
    receiver
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or(Ok(()))
}
