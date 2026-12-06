//! Motor runtime concurrente de openwiz.
//!
//! Un coordinador recibe comandos y mantiene el estado consistente; cada luz
//! tiene un worker que es la única fuente de escritura UDP de su dispositivo.

use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    sync::mpsc::{self, Receiver, Sender, SyncSender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::proto::{Pilot, SetPilotParams, UdpClient};

/// Evento emitido por el motor hacia la UI.
#[derive(Debug, Clone)]
pub enum Event {
    LightUpdated(LightState),
    Error { mac: String, message: String },
    Log(String),
    Shutdown,
}

/// Estado público de una luz.
#[derive(Debug, Clone)]
pub struct LightState {
    pub mac: String,
    pub name: String,
    pub desired: Option<Desired>,
    pub confirmed: Option<Pilot>,
    pub pending: bool,
    pub online: bool,
    pub last_error: Option<String>,
    pub rssi: Option<i32>,
}

/// Última intención del usuario para una luz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desired {
    Power(bool),
    Dimming(u8),
    Color(u8, u8, u8),
    Temp(u16),
    Scene(u8),
}

impl Desired {
    fn params(self) -> SetPilotParams {
        match self {
            Self::Power(on) => SetPilotParams {
                state: Some(on),
                ..Default::default()
            },
            Self::Dimming(dimming) => SetPilotParams {
                dimming: Some(dimming),
                ..Default::default()
            },
            Self::Color(r, g, b) => SetPilotParams {
                state: Some(true),
                r: Some(r),
                g: Some(g),
                b: Some(b),
                ..Default::default()
            },
            Self::Temp(temp) => SetPilotParams {
                state: Some(true),
                temp: Some(temp),
                ..Default::default()
            },
            Self::Scene(scene) => SetPilotParams {
                state: Some(true),
                scene_id: Some(u32::from(scene)),
                ..Default::default()
            },
        }
    }
}

/// Luz que el motor va a controlar. `addr` ya viene resuelta.
#[derive(Debug, Clone)]
pub struct EngineLight {
    pub mac: String,
    pub name: String,
    pub addr: SocketAddr,
}

/// Ajustes del motor.
#[derive(Debug, Clone)]
pub struct EngineSettings {
    pub request_timeout: Duration,
    pub retries: u32,
    pub reconcile_every: Option<Duration>,
    pub coalesce: Duration,
}

/// Handle del motor. Los métodos de comando son no bloqueantes (encolan).
#[derive(Debug)]
pub struct Engine {
    commands: Sender<CoordinatorMessage>,
    coordinator: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(lights: Vec<EngineLight>, settings: EngineSettings) -> (Engine, Receiver<Event>) {
        let (commands, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker_tx = commands.clone();
        let handle =
            thread::spawn(move || coordinator(lights, settings, command_rx, event_tx, worker_tx));
        (
            Engine {
                commands,
                coordinator: Some(handle),
            },
            event_rx,
        )
    }

    pub fn set_power(&self, macs: &[String], on: bool) {
        self.send_desired(macs, Desired::Power(on));
    }

    pub fn set_dimming(&self, macs: &[String], value: u8) {
        self.send_desired(macs, Desired::Dimming(value));
    }

    pub fn set_color(&self, macs: &[String], rgb: (u8, u8, u8)) {
        self.send_desired(macs, Desired::Color(rgb.0, rgb.1, rgb.2));
    }

    pub fn set_temp(&self, macs: &[String], kelvin: u16) {
        self.send_desired(macs, Desired::Temp(kelvin));
    }

    pub fn set_scene(&self, macs: &[String], scene: u8) {
        self.send_desired(macs, Desired::Scene(scene));
    }

    /// Agrega una luz en caliente o actualiza name/addr si la MAC ya existe.
    pub fn add_light(&self, light: EngineLight) {
        let _ = self
            .commands
            .send(CoordinatorMessage::Command(Command::AddLight(light)));
    }

    /// Quita una luz y detiene su worker.
    pub fn remove_light(&self, mac: &str) {
        let _ = self
            .commands
            .send(CoordinatorMessage::Command(Command::RemoveLight(
                mac.to_string(),
            )));
    }

    /// Fuerza una lectura de estado de todas las luces (baja prioridad).
    pub fn refresh_all(&self) {
        let _ = self
            .commands
            .send(CoordinatorMessage::Command(Command::RefreshAll));
    }

    /// Snapshot consistente del estado actual.
    pub fn snapshot(&self) -> Vec<LightState> {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .commands
            .send(CoordinatorMessage::Command(Command::Snapshot(reply_tx)))
            .is_err()
        {
            return Vec::new();
        }
        reply_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap_or_default()
    }

    /// Cierra workers y coordinador. Espera como máximo 2 s a los workers.
    pub fn shutdown(mut self) -> io::Result<()> {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .commands
            .send(CoordinatorMessage::Command(Command::Shutdown(reply_tx)))
            .is_err()
        {
            if let Some(handle) = self.coordinator.take() {
                let _ = handle.join();
            }
            return Ok(());
        }

        match reply_rx.recv_timeout(Duration::from_millis(2500)) {
            Ok(result) => {
                if let Some(handle) = self.coordinator.take() {
                    let _ = handle.join();
                }
                result
            }
            Err(_) => {
                // No bloquear el cierre si el coordinador no respondió.
                self.coordinator.take();
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "shutdown: los workers no terminaron a tiempo",
                ))
            }
        }
    }

    fn send_desired(&self, macs: &[String], desired: Desired) {
        let _ = self
            .commands
            .send(CoordinatorMessage::Command(Command::User {
                macs: macs.to_vec(),
                desired,
            }));
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(handle) = self.coordinator.take() {
            let (reply_tx, _reply_rx) = mpsc::channel();
            let _ = self
                .commands
                .send(CoordinatorMessage::Command(Command::Shutdown(reply_tx)));
            let _ = handle.join();
        }
    }
}

enum Command {
    User { macs: Vec<String>, desired: Desired },
    AddLight(EngineLight),
    RemoveLight(String),
    RefreshAll,
    Snapshot(Sender<Vec<LightState>>),
    Shutdown(Sender<io::Result<()>>),
}

enum CoordinatorMessage {
    Command(Command),
    Report(WorkerReport),
}

enum WorkerReport {
    Apply {
        mac: String,
        result: Result<Pilot, String>,
    },
    Refresh {
        mac: String,
        result: Result<Pilot, String>,
    },
}

struct WorkerHandle {
    addr: SocketAddr,
    high: SyncSender<Desired>,
    low: SyncSender<()>,
    kick: Sender<()>,
    handle: JoinHandle<()>,
}

fn coordinator(
    lights: Vec<EngineLight>,
    settings: EngineSettings,
    messages: Receiver<CoordinatorMessage>,
    event_tx: Sender<Event>,
    worker_tx: Sender<CoordinatorMessage>,
) {
    let mut order: Vec<String> = lights.iter().map(|light| light.mac.clone()).collect();
    let mut states: HashMap<String, LightState> = HashMap::new();
    for light in &lights {
        states.insert(
            light.mac.clone(),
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
        );
    }

    let mut workers: HashMap<String, WorkerHandle> = HashMap::new();
    for light in lights {
        let mac = light.mac.clone();
        let worker = spawn_worker(light, &settings, worker_tx.clone());
        workers.insert(mac, worker);
    }

    let mut next_reconcile = settings.reconcile_every.map(|every| Instant::now() + every);

    loop {
        if let Some(deadline) = next_reconcile
            && Instant::now() >= deadline
        {
            refresh_workers(&workers);
            if let Some(every) = settings.reconcile_every {
                next_reconcile = Some(Instant::now() + every);
            }
        }

        let timeout = next_reconcile
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(3600));

        match messages.recv_timeout(timeout) {
            Ok(CoordinatorMessage::Command(Command::User { macs, desired })) => {
                for mac in macs {
                    if let Some(state) = states.get_mut(&mac) {
                        state.desired = Some(desired);
                        state.pending = true;
                    } else {
                        let message = format!("luz desconocida: {mac}");
                        let _ = event_tx.send(Event::Error {
                            mac: mac.clone(),
                            message,
                        });
                        continue;
                    }
                    if let Some(worker) = workers.get(&mac) {
                        let _ = worker.high.send(desired);
                        let _ = worker.kick.send(());
                    }
                }
            }
            Ok(CoordinatorMessage::Command(Command::AddLight(light))) => {
                let mac = light.mac.clone();
                if let Some(state) = states.get_mut(&mac) {
                    state.name = light.name.clone();
                } else {
                    states.insert(
                        mac.clone(),
                        LightState {
                            mac: mac.clone(),
                            name: light.name.clone(),
                            desired: None,
                            confirmed: None,
                            pending: false,
                            online: false,
                            last_error: None,
                            rssi: None,
                        },
                    );
                    order.push(mac.clone());
                }

                let needs_worker = workers
                    .get(&mac)
                    .map(|worker| worker.addr != light.addr)
                    .unwrap_or(true);
                if needs_worker {
                    if let Some(old) = workers.remove(&mac) {
                        let _ = stop_workers(HashMap::from([(mac.clone(), old)]));
                    }
                    let worker = spawn_worker(light, &settings, worker_tx.clone());
                    if let Some(state) = states.get(&mac)
                        && state.pending
                        && let Some(desired) = state.desired
                    {
                        let _ = worker.high.send(desired);
                        let _ = worker.kick.send(());
                    }
                    workers.insert(mac.clone(), worker);
                }
                if let Some(state) = states.get(&mac) {
                    let _ = event_tx.send(Event::LightUpdated(state.clone()));
                }
            }
            Ok(CoordinatorMessage::Command(Command::RemoveLight(mac))) => {
                if let Some(worker) = workers.remove(&mac) {
                    let _ = stop_workers(HashMap::from([(mac.clone(), worker)]));
                }
                states.remove(&mac);
                order.retain(|known| known != &mac);
                let _ = event_tx.send(Event::Log(format!("luz removida: {mac}")));
            }
            Ok(CoordinatorMessage::Command(Command::RefreshAll)) => {
                refresh_workers(&workers);
            }
            Ok(CoordinatorMessage::Command(Command::Snapshot(reply))) => {
                let snapshot = order
                    .iter()
                    .filter_map(|mac| states.get(mac).cloned())
                    .collect();
                let _ = reply.send(snapshot);
            }
            Ok(CoordinatorMessage::Command(Command::Shutdown(reply))) => {
                let result = stop_workers(std::mem::take(&mut workers));
                let _ = event_tx.send(Event::Shutdown);
                let _ = reply.send(result);
                return;
            }
            Ok(CoordinatorMessage::Report(report)) => {
                handle_report(&mut states, &event_tx, report);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(every) = settings.reconcile_every {
                    refresh_workers(&workers);
                    next_reconcile = Some(Instant::now() + every);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = stop_workers(std::mem::take(&mut workers));
                let _ = event_tx.send(Event::Shutdown);
                return;
            }
        }
    }
}

fn refresh_workers(workers: &HashMap<String, WorkerHandle>) {
    for worker in workers.values() {
        let _ = worker.low.try_send(());
        let _ = worker.kick.send(());
    }
}

fn handle_report(
    states: &mut HashMap<String, LightState>,
    event_tx: &Sender<Event>,
    report: WorkerReport,
) {
    match report {
        WorkerReport::Apply { mac, result } => {
            let Some(state) = states.get_mut(&mac) else {
                return;
            };
            state.pending = false;
            match result {
                Ok(pilot) => {
                    state.confirmed = Some(pilot.clone());
                    state.rssi = Some(pilot.rssi);
                    state.online = true;
                    state.last_error = None;
                }
                Err(message) => {
                    state.online = false;
                    state.last_error = Some(message.clone());
                    let _ = event_tx.send(Event::Error {
                        mac: mac.clone(),
                        message,
                    });
                }
            }
            let _ = event_tx.send(Event::LightUpdated(state.clone()));
        }
        WorkerReport::Refresh { mac, result } => {
            let Some(state) = states.get_mut(&mac) else {
                return;
            };
            match result {
                Ok(pilot) => {
                    state.confirmed = Some(pilot.clone());
                    state.rssi = Some(pilot.rssi);
                    state.online = true;
                    state.last_error = None;
                }
                Err(message) => {
                    state.online = false;
                    state.last_error = Some(message.clone());
                    let _ = event_tx.send(Event::Error {
                        mac: mac.clone(),
                        message,
                    });
                }
            }
            let _ = event_tx.send(Event::LightUpdated(state.clone()));
        }
    }
}

fn spawn_worker(
    light: EngineLight,
    settings: &EngineSettings,
    result_tx: Sender<CoordinatorMessage>,
) -> WorkerHandle {
    let (high_tx, high_rx) = mpsc::sync_channel(8);
    let (low_tx, low_rx) = mpsc::sync_channel(1);
    let (kick_tx, kick_rx) = mpsc::channel();
    let timeout = settings.request_timeout;
    let retries = settings.retries;
    let coalesce = settings.coalesce;
    let addr = light.addr;
    let handle = thread::spawn(move || {
        worker_loop(
            light, timeout, retries, coalesce, high_rx, low_rx, kick_rx, result_tx,
        )
    });
    WorkerHandle {
        addr,
        high: high_tx,
        low: low_tx,
        kick: kick_tx,
        handle,
    }
}

#[allow(clippy::too_many_arguments)]
fn worker_loop(
    light: EngineLight,
    request_timeout: Duration,
    retries: u32,
    coalesce: Duration,
    high: Receiver<Desired>,
    low: Receiver<()>,
    kick: Receiver<()>,
    result_tx: Sender<CoordinatorMessage>,
) {
    let client = UdpClient::with_options(light.addr, request_timeout, retries);
    let mut last_pilot: Option<Pilot> = None;

    loop {
        if kick.recv().is_err() {
            break;
        }

        let mut chosen = None;
        while let Ok(desired) = high.try_recv() {
            chosen = Some(desired);
        }

        let mut refresh = false;
        if chosen.is_none() {
            while low.try_recv().is_ok() {
                refresh = true;
            }
            if refresh && !coalesce.is_zero() {
                thread::sleep(coalesce);
                while let Ok(desired) = high.try_recv() {
                    chosen = Some(desired);
                }
            }
            if chosen.is_none() {
                if refresh {
                    let result = client.get_pilot().map_err(|error| error.to_string());
                    if let Ok(pilot) = &result {
                        last_pilot = Some(pilot.clone());
                    }
                    let _ = result_tx.send(CoordinatorMessage::Report(WorkerReport::Refresh {
                        mac: light.mac.clone(),
                        result,
                    }));
                }
                continue;
            }
        }

        if !coalesce.is_zero() {
            thread::sleep(coalesce);
            while let Ok(desired) = high.try_recv() {
                chosen = Some(desired);
            }
        }
        let Some(desired) = chosen else {
            continue;
        };

        let result = match client.set_pilot(&desired.params()) {
            Ok(()) => {
                let pilot = client
                    .get_pilot()
                    .ok()
                    .unwrap_or_else(|| synthesize_pilot(&light.mac, desired, last_pilot.as_ref()));
                last_pilot = Some(pilot.clone());
                Ok(pilot)
            }
            Err(error) => Err(error.to_string()),
        };
        let _ = result_tx.send(CoordinatorMessage::Report(WorkerReport::Apply {
            mac: light.mac.clone(),
            result,
        }));
    }
}

fn synthesize_pilot(mac: &str, desired: Desired, previous: Option<&Pilot>) -> Pilot {
    let mut pilot = previous.cloned().unwrap_or_default();
    pilot.mac = mac.to_string();
    match desired {
        Desired::Power(on) => pilot.state = on,
        Desired::Dimming(dimming) => {
            pilot.dimming = Some(dimming);
            if previous.is_none() {
                pilot.state = true;
            }
        }
        Desired::Color(r, g, b) => {
            pilot.state = true;
            pilot.r = Some(r);
            pilot.g = Some(g);
            pilot.b = Some(b);
            pilot.temp = None;
            pilot.scene_id = Some(0);
        }
        Desired::Temp(temp) => {
            pilot.state = true;
            pilot.temp = Some(temp);
            pilot.r = None;
            pilot.g = None;
            pilot.b = None;
        }
        Desired::Scene(scene) => {
            pilot.state = true;
            pilot.scene_id = Some(u32::from(scene));
        }
    }
    pilot
}

fn stop_workers(workers: HashMap<String, WorkerHandle>) -> io::Result<()> {
    let handles: Vec<JoinHandle<()>> = workers
        .into_values()
        .map(|worker| {
            // Dropear explícitamente los canales cierra el loop del worker.
            drop(worker.high);
            drop(worker.low);
            drop(worker.kick);
            worker.handle
        })
        .collect();

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if handles.iter().all(JoinHandle::is_finished) {
            for handle in handles {
                let _ = handle.join();
            }
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "shutdown: timeout esperando a los workers",
            ));
        }
        thread::sleep(Duration::from_millis(5));
    }
}
