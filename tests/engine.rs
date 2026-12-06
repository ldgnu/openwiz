//! Tests del motor concurrente con un servidor UDP falso en loopback.

use std::{
    net::{SocketAddr, UdpSocket},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use openwiz::engine::{Desired, Engine, EngineLight, EngineSettings, Event, LightState};
use serde_json::{Value, json};

const MAC: &str = "a8bb50fa61f0";

struct FakeServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Vec<Value>>>,
    handle: thread::JoinHandle<()>,
}

impl FakeServer {
    fn spawn<F>(handler: F) -> Self
    where
        F: Fn(&Value) -> Option<String> + Send + 'static,
    {
        let socket = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let addr = socket.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop_thread = Arc::clone(&stop);
        let seen_thread = Arc::clone(&seen);
        let handle = thread::spawn(move || {
            let mut buffer = [0_u8; 8192];
            while !stop_thread.load(Ordering::SeqCst) {
                let Ok((size, peer)) = socket.recv_from(&mut buffer) else {
                    continue;
                };
                let request: Value = serde_json::from_slice(&buffer[..size]).unwrap_or(Value::Null);
                seen_thread.lock().unwrap().push(request.clone());
                if let Some(response) = handler(&request) {
                    let _ = socket.send_to(response.as_bytes(), peer);
                }
            }
        });
        Self {
            addr,
            stop,
            seen,
            handle,
        }
    }

    fn requests(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }

    fn finish(self) -> Vec<Value> {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().unwrap();
        self.seen.lock().unwrap().clone()
    }
}

fn response(method: &str, result: Value) -> String {
    json!({"method": method, "env": "pro", "result": result}).to_string()
}

fn light(server: &FakeServer) -> EngineLight {
    EngineLight {
        mac: MAC.to_string(),
        name: "Fake".to_string(),
        addr: server.addr,
    }
}

fn settings(timeout_ms: u64, coalesce_ms: u64) -> EngineSettings {
    EngineSettings {
        request_timeout: Duration::from_millis(timeout_ms),
        retries: 0,
        reconcile_every: None,
        coalesce: Duration::from_millis(coalesce_ms),
    }
}

fn wait_until<F>(engine: &Engine, timeout: Duration, predicate: F) -> LightState
where
    F: Fn(&LightState) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(state) = engine.snapshot().into_iter().find(|state| predicate(state)) {
            return state;
        }
        assert!(Instant::now() < deadline, "timeout esperando estado");
        thread::sleep(Duration::from_millis(5));
    }
}

fn wait_event<F>(
    events: &std::sync::mpsc::Receiver<Event>,
    timeout: Duration,
    predicate: F,
) -> Event
where
    F: Fn(&Event) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timeout esperando evento");
        match events.recv_timeout(remaining) {
            Ok(event) if predicate(&event) => return event,
            Ok(_) => {}
            Err(_) => panic!("timeout esperando evento"),
        }
    }
}

#[test]
fn power_command_optimistic_then_confirmed() {
    let fake = FakeServer::spawn(|request| match request["method"].as_str() {
        Some("setPilot") => {
            thread::sleep(Duration::from_millis(80));
            Some(response("setPilot", json!({"success": true})))
        }
        Some("getPilot") => Some(response(
            "getPilot",
            json!({"mac": MAC, "state": true, "dimming": 70, "rssi": -50}),
        )),
        _ => None,
    });
    let (engine, events) = Engine::start(vec![light(&fake)], settings(200, 50));

    engine.set_power(&[MAC.to_string()], true);
    let snapshot = engine.snapshot();
    assert_eq!(snapshot[0].desired, Some(Desired::Power(true)));
    assert!(snapshot[0].pending);

    let event = wait_event(
        &events,
        Duration::from_secs(2),
        |event| matches!(event, Event::LightUpdated(state) if !state.pending),
    );
    let Event::LightUpdated(state) = event else {
        unreachable!()
    };
    assert!(state.online);
    assert!(state.confirmed.as_ref().unwrap().state);
    assert_eq!(state.rssi, Some(-50));

    engine.shutdown().unwrap();
    fake.finish();
}

#[test]
fn burst_of_dimming_coalesces() {
    #[derive(Default)]
    struct FakeLight {
        dimming: u8,
        rssi: i32,
    }

    let state = Arc::new(Mutex::new(FakeLight::default()));
    let state_for_server = Arc::clone(&state);
    let fake = FakeServer::spawn(move |request| {
        let mut state = state_for_server.lock().unwrap();
        match request["method"].as_str() {
            Some("setPilot") => {
                if let Some(dimming) = request["params"]["dimming"].as_u64() {
                    state.dimming = dimming as u8;
                }
                Some(response("setPilot", json!({"success": true})))
            }
            Some("getPilot") => Some(response(
                "getPilot",
                json!({"mac": MAC, "state": true, "dimming": state.dimming, "rssi": state.rssi}),
            )),
            _ => None,
        }
    });
    let (engine, _events) = Engine::start(vec![light(&fake)], settings(150, 120));

    for value in 1..=20 {
        engine.set_dimming(&[MAC.to_string()], value);
    }

    let confirmed = wait_until(&engine, Duration::from_secs(3), |state| {
        state.confirmed.as_ref().and_then(|pilot| pilot.dimming) == Some(20)
    });
    assert!(!confirmed.pending);

    let requests = fake.requests();
    let set_pilots = requests
        .iter()
        .filter(|request| request["method"].as_str() == Some("setPilot"))
        .count();
    assert!(set_pilots >= 1);
    assert!(set_pilots <= 3, "se enviaron {set_pilots} setPilot");

    engine.shutdown().unwrap();
    fake.finish();
}

#[test]
fn timeout_marks_offline_but_keeps_desired() {
    let fake = FakeServer::spawn(|request| match request["method"].as_str() {
        Some("setPilot") => None,
        Some("getPilot") => Some(response(
            "getPilot",
            json!({"mac": MAC, "state": false, "dimming": 40, "rssi": -60}),
        )),
        _ => None,
    });
    let (engine, events) = Engine::start(vec![light(&fake)], settings(60, 10));

    engine.set_power(&[MAC.to_string()], true);
    let event = wait_event(&events, Duration::from_secs(2), |event| {
        matches!(event, Event::Error { .. })
    });
    assert!(matches!(event, Event::Error { .. }));

    let state = wait_until(&engine, Duration::from_secs(2), |state| {
        !state.pending && !state.online
    });
    assert_eq!(state.desired, Some(Desired::Power(true)));
    assert!(state.last_error.is_some());
    assert!(state.confirmed.is_none());

    engine.shutdown().unwrap();
    fake.finish();
}

#[test]
fn recovers_after_timeout() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let state = Arc::new(Mutex::new(false));
    let attempts_server = Arc::clone(&attempts);
    let state_server = Arc::clone(&state);
    let fake = FakeServer::spawn(move |request| match request["method"].as_str() {
        Some("setPilot") => {
            let attempt = attempts_server.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                return None;
            }
            let on = request["params"]["state"].as_bool().unwrap_or(false);
            *state_server.lock().unwrap() = on;
            Some(response("setPilot", json!({"success": true})))
        }
        Some("getPilot") => {
            let on = *state_server.lock().unwrap();
            Some(response(
                "getPilot",
                json!({"mac": MAC, "state": on, "dimming": 40, "rssi": -61}),
            ))
        }
        _ => None,
    });
    let (engine, _events) = Engine::start(vec![light(&fake)], settings(60, 10));

    engine.set_power(&[MAC.to_string()], true);
    wait_until(&engine, Duration::from_secs(2), |state| {
        !state.pending && !state.online
    });

    engine.set_power(&[MAC.to_string()], false);
    let state = wait_until(&engine, Duration::from_secs(2), |state| {
        !state.pending && state.online && state.last_error.is_none()
    });
    assert_eq!(
        state.confirmed.as_ref().map(|pilot| pilot.state),
        Some(false)
    );

    engine.shutdown().unwrap();
    fake.finish();
}

#[test]
fn refresh_updates_confirmed_and_rssi() {
    let fake = FakeServer::spawn(|request| match request["method"].as_str() {
        Some("getPilot") => Some(response(
            "getPilot",
            json!({"mac": MAC, "state": true, "dimming": 30, "rssi": -55}),
        )),
        _ => None,
    });
    let (engine, _events) = Engine::start(vec![light(&fake)], settings(100, 10));

    engine.refresh_all();
    let state = wait_until(&engine, Duration::from_secs(2), |state| {
        state.confirmed.as_ref().and_then(|pilot| pilot.dimming) == Some(30)
    });
    assert_eq!(state.rssi, Some(-55));
    assert!(state.online);
    let set_pilots = fake
        .requests()
        .iter()
        .filter(|request| request["method"].as_str() == Some("setPilot"))
        .count();
    assert_eq!(set_pilots, 0);

    engine.shutdown().unwrap();
    fake.finish();
}

#[test]
fn shutdown_joins_within_deadline() {
    let fake = FakeServer::spawn(|request| match request["method"].as_str() {
        Some("getPilot") => Some(response(
            "getPilot",
            json!({"mac": MAC, "state": false, "dimming": 0, "rssi": -70}),
        )),
        _ => None,
    });
    let (engine, _events) = Engine::start(vec![light(&fake)], settings(100, 10));

    let started = Instant::now();
    engine.shutdown().unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    fake.finish();
}

#[test]
fn priority_high_over_refresh() {
    let fake = FakeServer::spawn(|request| match request["method"].as_str() {
        Some("setPilot") => Some(response("setPilot", json!({"success": true}))),
        Some("getPilot") => Some(response(
            "getPilot",
            json!({"mac": MAC, "state": true, "dimming": 50, "rssi": -50}),
        )),
        _ => None,
    });
    let (engine, _events) = Engine::start(vec![light(&fake)], settings(100, 120));

    engine.refresh_all();
    engine.set_power(&[MAC.to_string()], true);
    wait_until(&engine, Duration::from_secs(2), |state| {
        !state.pending && state.confirmed.as_ref().is_some_and(|pilot| pilot.state)
    });

    let methods: Vec<String> = fake
        .requests()
        .iter()
        .filter_map(|request| request["method"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        methods.first().map(String::as_str),
        Some("setPilot"),
        "métodos observados: {methods:?}"
    );

    engine.shutdown().unwrap();
    fake.finish();
}

#[test]
fn add_light_after_start_becomes_controllable() {
    let fake = FakeServer::spawn(|request| match request["method"].as_str() {
        Some("setPilot") => Some(response("setPilot", json!({"success": true}))),
        Some("getPilot") => Some(response(
            "getPilot",
            json!({"mac": MAC, "state": true, "dimming": 70, "rssi": -50}),
        )),
        _ => None,
    });
    let (engine, _events) = Engine::start(Vec::new(), settings(100, 10));
    assert!(engine.snapshot().is_empty());

    engine.add_light(light(&fake));
    wait_until(&engine, Duration::from_secs(2), |state| state.mac == MAC);

    engine.set_power(&[MAC.to_string()], true);
    let state = wait_until(&engine, Duration::from_secs(2), |state| {
        !state.pending && state.confirmed.as_ref().is_some_and(|pilot| pilot.state)
    });
    assert!(state.online);

    engine.shutdown().unwrap();
    fake.finish();
}

#[test]
fn add_duplicate_updates_instead_of_duplicating() {
    let first = FakeServer::spawn(|_request| None);
    let second = FakeServer::spawn(|request| match request["method"].as_str() {
        Some("setPilot") => Some(response("setPilot", json!({"success": true}))),
        Some("getPilot") => Some(response(
            "getPilot",
            json!({"mac": MAC, "state": true, "dimming": 70, "rssi": -50}),
        )),
        _ => None,
    });
    let (engine, _events) = Engine::start(vec![light(&first)], settings(100, 10));

    engine.add_light(EngineLight {
        mac: MAC.to_string(),
        name: "Renombrada".to_string(),
        addr: second.addr,
    });
    let state = wait_until(&engine, Duration::from_secs(2), |state| {
        state.mac == MAC && state.name == "Renombrada"
    });
    assert_eq!(state.name, "Renombrada");
    assert_eq!(engine.snapshot().len(), 1);

    engine.set_power(&[MAC.to_string()], true);
    wait_until(&engine, Duration::from_secs(2), |state| {
        !state.pending && state.confirmed.as_ref().is_some_and(|pilot| pilot.state)
    });
    assert!(
        second
            .requests()
            .iter()
            .any(|request| request["method"].as_str() == Some("setPilot")),
        "el worker debe usar la addr nueva sin recrearse"
    );

    engine.shutdown().unwrap();
    first.finish();
    second.finish();
}

#[test]
fn remove_light_stops_worker_and_drops_state() {
    let fake = FakeServer::spawn(|request| match request["method"].as_str() {
        Some("getPilot") => Some(response(
            "getPilot",
            json!({"mac": MAC, "state": false, "dimming": 10, "rssi": -60}),
        )),
        _ => None,
    });
    let (engine, _events) = Engine::start(vec![light(&fake)], settings(100, 10));
    wait_until(&engine, Duration::from_secs(2), |state| state.mac == MAC);

    engine.remove_light(MAC);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if engine.snapshot().is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "la luz no desapareció del snapshot"
        );
        thread::sleep(Duration::from_millis(5));
    }
    engine.remove_light("no-existe");

    engine.shutdown().unwrap();
    fake.finish();
}
