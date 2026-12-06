//! Tests de alertas con servidores UDP falsos en loopback.

use std::{
    collections::HashMap,
    net::{SocketAddr, UdpSocket},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use openwiz::alerts::{AlertSpec, Level, Pattern, UdpAlertIo, run};
use serde_json::{Value, json};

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
            .set_read_timeout(Some(Duration::from_millis(10)))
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

    fn finish(self) -> Vec<Value> {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().unwrap();
        self.seen.lock().unwrap().clone()
    }
}

fn response(method: &str, result: Value) -> String {
    json!({"method": method, "env": "pro", "result": result}).to_string()
}

fn fake_light(initial: Value, ignore_snapshot: bool) -> (FakeServer, Arc<Mutex<Value>>) {
    let state = Arc::new(Mutex::new(initial));
    let state_server = Arc::clone(&state);
    let server = FakeServer::spawn(move |request| match request["method"].as_str() {
        Some("getPilot") if ignore_snapshot => None,
        Some("getPilot") => Some(response("getPilot", state_server.lock().unwrap().clone())),
        Some("setPilot") => {
            let params = &request["params"];
            let mut state = state_server.lock().unwrap();
            for key in ["state", "dimming", "r", "g", "b", "temp", "sceneId"] {
                if let Some(value) = params.get(key) {
                    state[key] = value.clone();
                }
            }
            Some(response("setPilot", json!({"success": true})))
        }
        _ => None,
    });
    (server, state)
}

fn io_for(lights: &[(&str, SocketAddr)]) -> UdpAlertIo {
    let mut addrs = HashMap::new();
    for (mac, addr) in lights {
        addrs.insert((*mac).to_string(), *addr);
    }
    UdpAlertIo::new(addrs, Duration::from_millis(100), 0)
}

fn set_pilots(requests: &[Value]) -> Vec<&Value> {
    requests
        .iter()
        .filter(|request| request["method"].as_str() == Some("setPilot"))
        .map(|request| &request["params"])
        .collect()
}

#[test]
fn alert_snapshots_and_restores_rgb() {
    let mac = "a8bb50fa61f0";
    let (server, _state) = fake_light(
        json!({
            "mac": mac, "state": true, "dimming": 42,
            "r": 1, "g": 2, "b": 3, "rssi": -50
        }),
        false,
    );
    let io = io_for(&[(mac, server.addr)]);
    let spec = AlertSpec {
        level: Level::Critical,
        pattern: Some(Pattern::Pulse),
        color: Some((0, 0, 255)),
        duration: Some(Duration::from_millis(50)),
        keyboard: false,
    };
    let outcome = run(&spec, &[(mac.to_string(), "Luz".to_string())], &io);
    assert_eq!(outcome.pulsed, vec![mac.to_string()]);
    assert!(outcome.skipped.is_empty());

    let requests = server.finish();
    let sets = set_pilots(&requests);
    assert!(sets.len() >= 2);
    assert_eq!(sets[0]["r"].as_u64(), Some(0));
    assert_eq!(sets[0]["g"].as_u64(), Some(0));
    assert_eq!(sets[0]["b"].as_u64(), Some(255));
    let restore = sets.last().unwrap();
    assert_eq!(restore["state"].as_bool(), Some(true));
    assert_eq!(restore["dimming"].as_u64(), Some(42));
    assert_eq!(restore["r"].as_u64(), Some(1));
    assert_eq!(restore["g"].as_u64(), Some(2));
    assert_eq!(restore["b"].as_u64(), Some(3));
}

#[test]
fn alert_restores_temp_and_scene() {
    for initial in [
        json!({"mac":"a8bb50fa61f0","state":true,"dimming":80,"temp":2700,"rssi":-50}),
        json!({"mac":"a8bb50fa61f1","state":true,"dimming":10,"sceneId":11,"rssi":-50}),
    ] {
        let mac = initial["mac"].as_str().unwrap().to_string();
        let (server, state) = fake_light(initial, false);
        let io = io_for(&[(&mac, server.addr)]);
        let spec = AlertSpec {
            level: Level::Info,
            pattern: Some(Pattern::Pulse),
            color: Some((10, 20, 30)),
            duration: Some(Duration::from_millis(40)),
            keyboard: false,
        };
        let outcome = run(&spec, &[(mac.clone(), "Luz".to_string())], &io);
        assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
        let requests = server.finish();
        let sets = set_pilots(&requests);
        let restore = sets.last().unwrap();
        let snapshot = state.lock().unwrap().clone();
        if snapshot.get("temp").is_some() {
            assert_eq!(restore["temp"], snapshot["temp"]);
            assert!(restore.get("r").is_none());
        } else {
            assert_eq!(restore["sceneId"], snapshot["sceneId"]);
            assert!(restore.get("r").is_none());
        }
    }
}

#[test]
fn alert_skips_light_when_snapshot_fails() {
    let mac = "a8bb50fa61f0";
    let (server, _state) = fake_light(
        json!({"mac":mac,"state":true,"dimming":40,"r":1,"g":2,"b":3}),
        true,
    );
    let io = io_for(&[(mac, server.addr)]);
    let spec = AlertSpec::new(Level::Warning);
    let outcome = run(&spec, &[(mac.to_string(), "Luz".to_string())], &io);
    assert!(outcome.pulsed.is_empty());
    assert_eq!(outcome.skipped.len(), 1);
    let requests = server.finish();
    assert!(set_pilots(&requests).is_empty());
}

#[test]
fn alert_parallel_lights() {
    let mac_a = "a8bb50fa61f0";
    let mac_b = "a8bb50fa61f1";
    let (server_a, _) = fake_light(
        json!({"mac":mac_a,"state":true,"dimming":40,"r":1,"g":2,"b":3}),
        false,
    );
    let (server_b, _) = fake_light(
        json!({"mac":mac_b,"state":false,"dimming":20,"sceneId":11}),
        false,
    );
    let addrs = [(mac_a, server_a.addr), (mac_b, server_b.addr)];
    let io = io_for(&addrs);
    let spec = AlertSpec {
        level: Level::Critical,
        pattern: Some(Pattern::Double),
        color: None,
        duration: Some(Duration::from_millis(80)),
        keyboard: false,
    };
    let outcome = run(
        &spec,
        &[
            (mac_a.to_string(), "A".to_string()),
            (mac_b.to_string(), "B".to_string()),
        ],
        &io,
    );
    assert_eq!(outcome.pulsed.len(), 2);
    assert!(outcome.skipped.is_empty());
    let requests_a = server_a.finish();
    let requests_b = server_b.finish();
    assert!(set_pilots(&requests_a).len() >= 2);
    assert!(set_pilots(&requests_b).len() >= 2);
}

#[test]
fn alert_off_light_restore_does_not_reenable_scene_or_color() {
    let mac = "a8bb50fa61f0";
    let (server, _state) = fake_light(
        json!({"mac":mac,"state":false,"dimming":100,"sceneId":11,"rssi":-50}),
        false,
    );
    let io = io_for(&[(mac, server.addr)]);
    let spec = AlertSpec {
        level: Level::Info,
        pattern: Some(Pattern::Pulse),
        color: Some((1, 2, 3)),
        duration: Some(Duration::from_millis(40)),
        keyboard: false,
    };
    let outcome = run(&spec, &[(mac.to_string(), "Luz".to_string())], &io);
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    let requests = server.finish();
    let sets = set_pilots(&requests);
    let restore = sets.last().unwrap();
    assert_eq!(restore["state"].as_bool(), Some(false));
    assert_eq!(restore["dimming"].as_u64(), Some(100));
    assert!(restore.get("sceneId").is_none(), "{restore:?}");
    assert!(restore.get("r").is_none(), "{restore:?}");
    assert!(restore.get("g").is_none(), "{restore:?}");
    assert!(restore.get("b").is_none(), "{restore:?}");
}
