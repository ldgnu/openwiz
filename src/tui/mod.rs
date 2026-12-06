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
    event::{self, Event as CrosstermEvent, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::CrosstermBackend};

use crate::{
    engine::{Engine, EngineLight, EngineSettings, Event, LightState},
    proto::PORT,
    store::Store,
    tui::app::{App, LightMeta},
};

use crate::tui::keys::Action;

pub fn run(store: &Store) -> Result<()> {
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
    let settings = EngineSettings {
        request_timeout: Duration::from_millis(700),
        retries: 1,
        reconcile_every: Some(Duration::from_secs(30)),
        coalesce: Duration::from_millis(120),
    };
    let (engine, events) = Engine::start(engine_lights, settings);
    engine.refresh_all();

    let ui_result = run_terminal(&mut app, &engine, &events);
    let shutdown_result = shutdown_engine(engine);
    ui_result?;
    shutdown_result?;
    Ok(())
}

fn run_terminal(app: &mut App, engine: &Engine, events: &Receiver<Event>) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    if let Err(error) = execute!(stdout, EnterAlternateScreen) {
        let _ = disable_raw_mode();
        return Err(error.into());
    }
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = match Terminal::new(backend) {
        Ok(terminal) => terminal,
        Err(error) => {
            let _ = disable_raw_mode();
            return Err(error.into());
        }
    };
    let _ = terminal.clear();

    let result = ui_loop(&mut terminal, app, engine, events);

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();
    result
}

fn ui_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    engine: &Engine,
    events: &Receiver<Event>,
) -> Result<()> {
    let mut quit = false;
    while !quit {
        if event::poll(Duration::from_millis(100))?
            && let CrosstermEvent::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            let action = keys::map_key(key, app.ui_mode());
            handle_action(action, app, engine, &mut quit);
        }

        while let Ok(event) = events.try_recv() {
            handle_engine_event(app, event);
        }

        if let Some(values) = app.take_due_brightness(Instant::now()) {
            for (mac, value) in values {
                engine.set_dimming(&[mac], value);
            }
        }

        terminal.draw(|frame| ui::render(frame, app))?;
    }
    Ok(())
}

fn handle_action(action: Action, app: &mut App, engine: &Engine, quit: &mut bool) {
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
        Action::Color => app.stub("color"),
        Action::TempMode => app.enter_temp_mode(),
        Action::Scene => app.stub("escenas"),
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
        Action::Discover => app.stub("descubrir"),
        Action::Rename => app.stub("renombrar"),
        Action::StartFilter => app.begin_filter(),
        Action::Hide => app.stub("ocultar"),
        Action::Flash => app.stub("flash"),
        Action::Sync => app.stub("sync"),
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
        Action::Text(character) => app.push_filter_char(character),
        Action::Backspace => app.filter_backspace(),
        Action::FilterApply => app.apply_filter(),
        Action::FilterCancel => app.cancel_filter(),
        Action::ExitTemp => app.exit_temp_mode(),
        Action::Noop => {}
    }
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
