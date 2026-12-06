//! Tests de integración con un servidor UDP falso en loopback.

use std::{
    net::{SocketAddr, ToSocketAddrs, UdpSocket},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use openwiz::proto::{ProtoError, SetPilotParams, UdpClient};
use serde_json::{Value, json};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);
static KEY_PORT_LOCK: Mutex<()> = Mutex::new(());

struct FakeServer {
    addr: SocketAddr,
    requests: Arc<AtomicUsize>,
    handle: thread::JoinHandle<()>,
}

impl FakeServer {
    fn spawn(
        expected: usize,
        responder: impl Fn(&Value, usize) -> Option<String> + Send + 'static,
    ) -> Self {
        Self::spawn_on(("127.0.0.1", 0), expected, responder)
    }

    fn spawn_on<A: ToSocketAddrs>(
        bind: A,
        expected: usize,
        responder: impl Fn(&Value, usize) -> Option<String> + Send + 'static,
    ) -> Self {
        let socket = UdpSocket::bind(bind).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let addr = socket.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&requests);
        let handle = thread::spawn(move || {
            let mut buffer = [0_u8; 8192];
            for index in 0..expected {
                let Ok((size, peer)) = socket.recv_from(&mut buffer) else {
                    break;
                };
                counter.fetch_add(1, Ordering::SeqCst);
                let request: Value = serde_json::from_slice(&buffer[..size]).unwrap_or(Value::Null);
                if let Some(response) = responder(&request, index) {
                    let _ = socket.send_to(response.as_bytes(), peer);
                }
            }
        });
        Self {
            addr,
            requests,
            handle,
        }
    }

    fn finish(self) -> usize {
        self.handle.join().unwrap();
        self.requests.load(Ordering::SeqCst)
    }
}

/// Servidor que responde hasta que el test lo detiene; útil para discovery,
/// que reenvía broadcasts periódicamente y no tiene un conteo fijo.
struct StopServer {
    requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: thread::JoinHandle<()>,
}

impl StopServer {
    fn spawn_on<A: ToSocketAddrs>(
        bind: A,
        responder: impl Fn(&Value) -> Option<String> + Send + 'static,
    ) -> Self {
        let socket = UdpSocket::bind(bind).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let counter = Arc::clone(&requests);
        let stop_flag = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let mut buffer = [0_u8; 8192];
            while !stop_flag.load(Ordering::SeqCst) {
                let Ok((size, peer)) = socket.recv_from(&mut buffer) else {
                    continue;
                };
                counter.fetch_add(1, Ordering::SeqCst);
                let request: Value = serde_json::from_slice(&buffer[..size]).unwrap_or(Value::Null);
                if let Some(response) = responder(&request) {
                    let _ = socket.send_to(response.as_bytes(), peer);
                }
            }
        });
        Self {
            requests,
            stop,
            handle,
        }
    }

    fn finish(self) -> usize {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().unwrap();
        self.requests.load(Ordering::SeqCst)
    }
}

fn client(addr: SocketAddr, timeout_ms: u64, retries: u32) -> UdpClient {
    UdpClient::with_options(addr, Duration::from_millis(timeout_ms), retries)
        .with_backoff(Duration::ZERO)
}

#[test]
fn retries_until_a_valid_response_arrives() {
    let server = FakeServer::spawn(3, |_request, index| {
        (index == 2).then(|| {
            r#"{"method":"getPilot","env":"pro","result":{"mac":"a8bb50fa61f0","state":true,"dimming":40}}"#
                .to_string()
        })
    });
    let pilot = client(server.addr, 120, 3).get_pilot().unwrap();
    assert_eq!(pilot.dimming, Some(40));
    assert_eq!(server.finish(), 3);
}

#[test]
fn times_out_after_all_retries() {
    let server = FakeServer::spawn(3, |_request, _index| None);
    let error = client(server.addr, 40, 2).get_pilot().unwrap_err();
    match error {
        ProtoError::Timeout { attempts, .. } => assert_eq!(attempts, 3),
        other => panic!("error inesperado: {other:?}"),
    }
    assert_eq!(server.finish(), 3);
}

#[test]
fn malformed_response_is_protocol_error() {
    let server = FakeServer::spawn(1, |_request, _index| Some("esto no es json".to_string()));
    let error = client(server.addr, 500, 0).get_pilot().unwrap_err();
    assert!(matches!(error, ProtoError::Protocol { .. }));
    assert_eq!(error.exit_code(), 1);
    assert_eq!(server.finish(), 1);
}

#[test]
fn envelope_error_is_api_error() {
    let server = FakeServer::spawn(1, |_request, _index| {
        Some(r#"{"method":"getPilot","error":{"code":-32601}}"#.to_string())
    });
    let error = client(server.addr, 500, 0).get_pilot().unwrap_err();
    assert!(matches!(error, ProtoError::Api { code: -32601, .. }));
    assert_eq!(server.finish(), 1);
}

#[test]
fn set_pilot_success_false_is_rejected() {
    let server = FakeServer::spawn(1, |_request, _index| {
        Some(r#"{"method":"setPilot","env":"pro","result":{"success":false}}"#.to_string())
    });
    let error = client(server.addr, 500, 0)
        .set_pilot(&SetPilotParams {
            state: Some(true),
            ..Default::default()
        })
        .unwrap_err();
    assert!(matches!(error, ProtoError::Rejected { .. }));
    assert_eq!(server.finish(), 1);
}

#[test]
fn set_pilot_success_true_works() {
    let server = FakeServer::spawn(1, |_request, _index| {
        Some(r#"{"method":"setPilot","env":"pro","result":{"success":true}}"#.to_string())
    });
    client(server.addr, 500, 0)
        .set_pilot(&SetPilotParams {
            dimming: Some(40),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(server.finish(), 1);
}

fn temp_root() -> std::path::PathBuf {
    let nonce = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("openwiz-cli-{}-{nonce}", std::process::id()))
}

#[test]
fn first_run_without_config_guides_to_discover() {
    let root = temp_root();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["list"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("discover"),
        "stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );

    let json_output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["list", "--json"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();
    assert!(json_output.status.success());
    let value: Value =
        serde_json::from_slice(&json_output.stdout).expect("list --json debe ser JSON");
    assert_eq!(value["schema_version"], Value::from(1));
    assert_eq!(value["target"]["mode"], Value::from("all"));
    assert_eq!(value["lights"].as_array().unwrap().len(), 0);
    assert_eq!(value["errors"].as_array().unwrap().len(), 0);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn unknown_key_action_exits_2_without_config() {
    let root = temp_root();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["key", "volume+"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no válida"));
    let _ = std::fs::remove_dir_all(root);
}

fn key_fixture() -> std::path::PathBuf {
    let root = temp_root();
    let config_dir = root.join("openwiz");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("lights.json"),
        br#"{"schema_version":1,"lights":[{"id":"prueba","name":"Prueba","mac":"a8bb50fa61f0","last_ip":"127.0.0.1","capabilities":{"rgb":true,"cct_range":[2200,6500],"dimmable":true},"order":1}]}"#,
    )
    .unwrap();
    root
}

/// Levanta el servidor en el puerto real del protocolo, con una luz en RGB
/// (sin `temp`), ejecuta `key temp+` y devuelve la salida, el setPilot y el
/// tiempo total del proceso.
fn run_key_temp_plus_from_rgb() -> (std::process::Output, Vec<Value>, Duration) {
    let root = key_fixture();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_clone = Arc::clone(&captured);
    let server = FakeServer::spawn_on(
        ("127.0.0.1", 38899),
        2,
        move |request, _index| match request.get("method").and_then(Value::as_str) {
            Some("getPilot") => Some(
                json!({
                    "method": "getPilot",
                    "env": "pro",
                    "result": {
                        "mac": "a8bb50fa61f0",
                        "rssi": -50,
                        "state": true,
                        "dimming": 40,
                        "sceneId": 0,
                        "r": 255,
                        "g": 0,
                        "b": 0
                    }
                })
                .to_string(),
            ),
            Some("setPilot") => {
                captured_clone
                    .lock()
                    .unwrap()
                    .push(request.get("params").cloned().unwrap_or(Value::Null));
                Some(
                    json!({
                        "method": "setPilot",
                        "env": "pro",
                        "result": {"success": true}
                    })
                    .to_string(),
                )
            }
            _ => None,
        },
    );

    let started = Instant::now();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["key", "temp+"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();
    let elapsed = started.elapsed();

    assert_eq!(server.finish(), 2);
    let params = captured.lock().unwrap().clone();
    let _ = std::fs::remove_dir_all(root);
    (output, params, elapsed)
}

#[test]
fn key_temp_plus_from_rgb_sends_4500() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (output, params, elapsed) = run_key_temp_plus_from_rgb();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "key debe ser silencioso: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].get("temp").and_then(Value::as_u64), Some(4500));
    assert_eq!(params[0].get("state").and_then(Value::as_bool), Some(true));
    assert!(
        elapsed < Duration::from_secs(1),
        "key temp+ tardó {elapsed:?}"
    );
}

#[test]
fn key_temp_plus_without_temp_does_not_wait_for_discovery() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (output, _params, elapsed) = run_key_temp_plus_from_rgb();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "no debería haber discovery/reintento; tardó {elapsed:?}"
    );
}

#[test]
fn key_on_and_off_send_state_without_reading() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_clone = Arc::clone(&captured);
    let server = FakeServer::spawn_on(("127.0.0.1", 38899), 2, move |request, _index| {
        if request.get("method").and_then(Value::as_str) == Some("setPilot") {
            captured_clone
                .lock()
                .unwrap()
                .push(request.get("params").cloned().unwrap_or(Value::Null));
            Some(
                json!({
                    "method": "setPilot",
                    "env": "pro",
                    "result": {"success": true}
                })
                .to_string(),
            )
        } else {
            // Un getPilot acá haría fallar el comando por timeout.
            None
        }
    });

    let run = |action: &str| {
        Command::new(env!("CARGO_BIN_EXE_openwiz"))
            .args(["key", action])
            .env("XDG_CONFIG_HOME", &root)
            .env("XDG_CACHE_HOME", &root)
            .output()
            .unwrap()
    };
    let on = run("on");
    let off = run("off");

    assert!(
        on.status.success(),
        "on stderr: {}",
        String::from_utf8_lossy(&on.stderr)
    );
    assert!(
        off.status.success(),
        "off stderr: {}",
        String::from_utf8_lossy(&off.stderr)
    );
    assert_eq!(server.finish(), 2);
    let params = captured.lock().unwrap().clone();
    assert_eq!(params.len(), 2);
    assert_eq!(params[0].get("state").and_then(Value::as_bool), Some(true));
    assert_eq!(params[1].get("state").and_then(Value::as_bool), Some(false));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn key_toggle_timeout_sends_exactly_one_set_pilot() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let set_params = Arc::new(Mutex::new(Vec::new()));
    let set_params_server = Arc::clone(&set_params);
    let server = FakeServer::spawn_on(("127.0.0.1", 38899), 3, move |request, index| {
        if index == 1 {
            set_params_server
                .lock()
                .unwrap()
                .push(request.get("params").cloned().unwrap_or(Value::Null));
            return None;
        }
        Some(
            json!({
                "method": "getPilot",
                "env": "pro",
                "result": {
                    "mac": "a8bb50fa61f0",
                    "rssi": -50,
                    "state": true,
                    "dimming": 40,
                    "sceneId": 0
                }
            })
            .to_string(),
        )
    });

    let started = Instant::now();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["key", "toggle"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();
    let elapsed = started.elapsed();

    assert_eq!(server.finish(), 3);
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(set_params.lock().unwrap().len(), 1);
    assert_eq!(
        set_params.lock().unwrap()[0]
            .get("state")
            .and_then(Value::as_bool),
        Some(false)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Estado observado"),
        "stderr inesperado: {stderr}"
    );
    assert!(
        elapsed < Duration::from_millis(2500),
        "toggle tardó {elapsed:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn key_dim_plus_on_off_light_uses_default_dimming() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let set_params = Arc::new(Mutex::new(Vec::new()));
    let set_params_server = Arc::clone(&set_params);
    let server = FakeServer::spawn_on(("127.0.0.1", 38899), 2, move |request, index| {
        if index == 1 {
            set_params_server
                .lock()
                .unwrap()
                .push(request.get("params").cloned().unwrap_or(Value::Null));
            return Some(
                json!({
                    "method": "setPilot",
                    "env": "pro",
                    "result": {"success": true}
                })
                .to_string(),
            );
        }
        Some(
            json!({
                "method": "getPilot",
                "env": "pro",
                "result": {
                    "mac": "a8bb50fa61f0",
                    "rssi": -50,
                    "state": false,
                    "dimming": 40,
                    "sceneId": 0
                }
            })
            .to_string(),
        )
    });

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["key", "dim+"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert_eq!(server.finish(), 2);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let params = set_params.lock().unwrap().clone();
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].get("state").and_then(Value::as_bool), Some(true));
    assert_eq!(params[0].get("dimming").and_then(Value::as_u64), Some(70));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn key_dim_minus_on_off_light_is_noop() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let set_params = Arc::new(Mutex::new(Vec::new()));
    let set_params_server = Arc::clone(&set_params);
    let server = FakeServer::spawn_on(("127.0.0.1", 38899), 1, move |request, _index| {
        if request.get("method").and_then(Value::as_str) == Some("setPilot") {
            set_params_server
                .lock()
                .unwrap()
                .push(request.get("params").cloned().unwrap_or(Value::Null));
        }
        Some(
            json!({
                "method": "getPilot",
                "env": "pro",
                "result": {
                    "mac": "a8bb50fa61f0",
                    "rssi": -50,
                    "state": false,
                    "dimming": 40,
                    "sceneId": 0
                }
            })
            .to_string(),
        )
    });

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["key", "dim-"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert_eq!(server.finish(), 1);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(set_params.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn quiet_list_has_empty_stdout() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["--quiet", "list"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "stdout inesperado: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn quiet_json_list_is_valid_json() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["--quiet", "list", "--json"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("stdout debe ser JSON");
    assert_eq!(value["schema_version"], Value::from(1));
    assert_eq!(value["target"]["mode"], Value::from("all"));
    assert_eq!(value["lights"].as_array().unwrap().len(), 1);
    assert_eq!(value["errors"].as_array().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn list_json_has_schema_contract() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let server = FakeServer::spawn_on(("127.0.0.1", 38899), 1, |_request, _index| {
        Some(
            json!({
                "method": "getPilot",
                "env": "pro",
                "result": {
                    "mac": "a8bb50fa61f0",
                    "rssi": -57,
                    "state": true,
                    "dimming": 70,
                    "sceneId": 0,
                    "r": 255,
                    "g": 0,
                    "b": 0
                }
            })
            .to_string(),
        )
    });

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["list", "--json"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert_eq!(server.finish(), 1);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("stdout debe ser JSON");
    assert_eq!(value["schema_version"], Value::from(1));
    assert_eq!(value["target"]["mode"], Value::from("all"));
    assert!(value["target"]["light"].is_null());
    assert!(value["target"]["group"].is_null());
    let lights = value["lights"].as_array().unwrap();
    assert_eq!(lights.len(), 1);
    let light = &lights[0];
    assert_eq!(light["mac"], Value::from("a8bb50fa61f0"));
    assert_eq!(light["id"], Value::from("prueba"));
    assert_eq!(light["online"], Value::Bool(true));
    assert_eq!(light["rssi"], Value::from(-57));
    assert_eq!(light["pending"], Value::Bool(false));
    assert!(light["error"].is_null());
    assert_eq!(light["capabilities"]["rgb"], Value::Bool(true));
    assert_eq!(light["capabilities"]["cct_range"], json!([2200, 6500]));
    assert_eq!(light["capabilities"]["dimmable"], Value::Bool(true));
    assert_eq!(light["state"]["on"], Value::Bool(true));
    assert_eq!(light["state"]["dimming"], Value::from(70));
    assert_eq!(light["state"]["color"]["mode"], Value::from("rgb"));
    assert_eq!(light["state"]["color"]["rgb"], Value::from("ff0000"));
    assert_eq!(value["errors"].as_array().unwrap().len(), 0);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn list_json_offline_light_reports_error() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["list", "--json"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("stdout debe ser JSON");
    let light = &value["lights"][0];
    assert_eq!(light["online"], Value::Bool(false));
    assert!(light["rssi"].is_null());
    assert!(light["state"].is_null());
    assert!(
        light["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );
    let errors = value["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["light"], Value::from("prueba"));
    assert_eq!(errors[0]["mac"], Value::from("a8bb50fa61f0"));
    assert!(
        errors[0]["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn list_json_scene_state() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let server = FakeServer::spawn_on(("127.0.0.1", 38899), 1, |_request, _index| {
        Some(
            json!({
                "method": "getPilot",
                "env": "pro",
                "result": {
                    "mac": "a8bb50fa61f0",
                    "rssi": -60,
                    "state": true,
                    "dimming": 100,
                    "sceneId": 11,
                    "temp": 2700
                }
            })
            .to_string(),
        )
    });

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["list", "--json"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert_eq!(server.finish(), 1);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("stdout debe ser JSON");
    let color = &value["lights"][0]["state"]["color"];
    assert_eq!(color["mode"], Value::from("scene"));
    assert_eq!(color["scene"], Value::from(11));
    assert_eq!(color["name"], Value::from("Warm white"));
    assert!(color["speed"].is_null());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn discover_add_persists_model_and_firmware() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = temp_root();
    std::fs::create_dir_all(&root).unwrap();
    let server = StopServer::spawn_on(("127.0.0.1", 38899), |request| {
        match request.get("method").and_then(Value::as_str) {
            Some("getPilot") => Some(
                json!({
                    "method": "getPilot",
                    "env": "pro",
                    "result": {
                        "mac": "a8bb50fa61f0",
                        "rssi": -50,
                        "state": true,
                        "dimming": 40,
                        "sceneId": 0
                    }
                })
                .to_string(),
            ),
            Some("getSystemConfig") => Some(
                json!({
                    "method": "getSystemConfig",
                    "env": "pro",
                    "result": {
                        "mac": "a8bb50fa61f0",
                        "moduleName": "ESP01_SHRGB1C_31",
                        "fwVersion": "1.35.0",
                        "homeId": 1,
                        "roomId": 2,
                        "rgn": "eu"
                    }
                })
                .to_string(),
            ),
            Some("getModelConfig") => Some(
                json!({
                    "method": "getModelConfig",
                    "env": "pro",
                    "result": {"cctRange": [2200, 2700, 6500, 6500], "pwmFreq": 1000}
                })
                .to_string(),
            ),
            _ => None,
        }
    });

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["discover", "--json", "--add", "--subnet", "127.0.0.1/32"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert!(
        server.finish() >= 6,
        "discovery hizo menos requests de los esperados"
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _: Value = serde_json::from_slice(&output.stdout).expect("discover --json debe ser JSON");

    let lights: Value =
        serde_json::from_slice(&std::fs::read(root.join("openwiz/lights.json")).unwrap()).unwrap();
    assert_eq!(lights["schema_version"], Value::from(1));
    assert_eq!(
        lights["lights"][0]["model"].as_str(),
        Some("ESP01_SHRGB1C_31")
    );
    assert_eq!(lights["lights"][0]["fw_version"].as_str(), Some("1.35.0"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn missing_home_and_xdg_is_a_controlled_error() {
    let root = temp_root();
    std::fs::create_dir_all(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["list"])
        .current_dir(&root)
        .env_clear()
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("HOME") || stderr.contains("XDG"),
        "stderr: {stderr}"
    );
    assert!(!root.join(".config").exists(), "no debe crear ./.config");
    assert!(!root.join("openwiz").exists(), "no debe crear ./openwiz");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn invalid_target_falls_back_to_all() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    std::fs::write(
        root.join("openwiz/config.toml"),
        "schema_version = 1\n\n[settings]\ntarget = \"fantasma\"\n",
    )
    .unwrap();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_clone = Arc::clone(&captured);
    let server = FakeServer::spawn_on(
        ("127.0.0.1", 38899),
        2,
        move |request, _index| match request.get("method").and_then(Value::as_str) {
            Some("setPilot") => {
                captured_clone
                    .lock()
                    .unwrap()
                    .push(request.get("params").cloned().unwrap_or(Value::Null));
                Some(
                    json!({
                        "method": "setPilot",
                        "env": "pro",
                        "result": {"success": true}
                    })
                    .to_string(),
                )
            }
            Some("getPilot") => Some(
                json!({
                    "method": "getPilot",
                    "env": "pro",
                    "result": {
                        "mac": "a8bb50fa61f0",
                        "rssi": -50,
                        "state": true,
                        "dimming": 40,
                        "sceneId": 0
                    }
                })
                .to_string(),
            ),
            _ => None,
        },
    );

    let on = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["on"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();
    assert!(
        on.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&on.stderr)
    );
    assert!(
        String::from_utf8_lossy(&on.stderr).contains("target «fantasma» no existe; usando all")
    );
    assert_eq!(captured.lock().unwrap().len(), 1);
    assert_eq!(
        captured.lock().unwrap()[0]
            .get("state")
            .and_then(Value::as_bool),
        Some(true)
    );

    let list = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["list", "--json"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();
    assert!(list.status.success());
    let value: Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(value["target"]["mode"], Value::from("all"));
    assert_eq!(server.finish(), 2);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn removing_last_light_of_target_group_resets_target() {
    let root = temp_root();
    let config_dir = root.join("openwiz");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("lights.json"),
        br#"{"schema_version":1,"lights":[
            {"id":"uno","name":"Uno","mac":"a8bb50fa61f0","group":"sala","order":10},
            {"id":"dos","name":"Dos","mac":"a8bb50fa61f1","group":"sala","order":20}
        ]}"#,
    )
    .unwrap();
    std::fs::write(
        config_dir.join("config.toml"),
        "schema_version = 1\n\n[settings]\ntarget = \"group:sala\"\n",
    )
    .unwrap();

    let run = |reference: &str| {
        Command::new(env!("CARGO_BIN_EXE_openwiz"))
            .args(["lights", "remove", reference])
            .env("XDG_CONFIG_HOME", &root)
            .env("XDG_CACHE_HOME", &root)
            .output()
            .unwrap()
    };

    let first = run("uno");
    assert!(
        first.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let config: toml::Value =
        toml::from_str(&std::fs::read_to_string(config_dir.join("config.toml")).unwrap()).unwrap();
    assert_eq!(config["settings"]["target"].as_str(), Some("group:sala"));

    let second = run("dos");
    assert!(
        second.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let config: toml::Value =
        toml::from_str(&std::fs::read_to_string(config_dir.join("config.toml")).unwrap()).unwrap();
    assert_eq!(config["settings"]["target"].as_str(), Some("all"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn duplicate_ip_light_does_not_hit_the_other_light() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = temp_root();
    let config_dir = root.join("openwiz");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("lights.json"),
        br#"{"schema_version":1,"lights":[
            {"id":"uno","name":"Uno","mac":"a8bb50fa61f0","last_ip":"127.0.0.1","order":10},
            {"id":"dos","name":"Dos","mac":"a8bb50fa61f1","last_ip":"127.0.0.1","order":20}
        ]}"#,
    )
    .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_server = Arc::clone(&seen);
    let server = StopServer::spawn_on(("127.0.0.1", 38899), move |request| {
        seen_server.lock().unwrap().push(request.clone());
        None
    });

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["on", "--light", "dos"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert!(!output.status.success());
    server.finish();
    let requests = seen.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .all(|request| request["method"].as_str() != Some("setPilot")),
        "la segunda luz no debe mandar setPilot a la IP de la primera: {requests:?}"
    );
    let lights: Value =
        serde_json::from_slice(&std::fs::read(config_dir.join("lights.json")).unwrap()).unwrap();
    assert_eq!(lights["lights"][0]["last_ip"], Value::from("127.0.0.1"));
    assert!(lights["lights"][1]["last_ip"].is_null());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn lights_add_offline_without_ip_creates_entry() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = temp_root();
    std::fs::create_dir_all(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["lights", "add", "b0b1b2b3b4b5"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("sin IP conocida"));
    let lights: Value =
        serde_json::from_slice(&std::fs::read(root.join("openwiz/lights.json")).unwrap()).unwrap();
    assert_eq!(lights["lights"][0]["mac"], Value::from("b0b1b2b3b4b5"));
    assert!(lights["lights"][0]["last_ip"].is_null());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn lights_add_offline_with_ip_uses_it() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = temp_root();
    std::fs::create_dir_all(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["lights", "add", "c0c1c2c3c4c5", "--ip", "192.0.2.77"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lights: Value =
        serde_json::from_slice(&std::fs::read(root.join("openwiz/lights.json")).unwrap()).unwrap();
    assert_eq!(lights["lights"][0]["last_ip"], Value::from("192.0.2.77"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn lights_add_invalid_mac_exits_2() {
    let root = temp_root();
    std::fs::create_dir_all(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["lights", "add", "no-es-mac"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("MAC inválida"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn lights_add_existing_mac_updates_name_and_ip() {
    let root = key_fixture();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args([
            "lights",
            "add",
            "a8bb50fa61f0",
            "--name",
            "Actualizada",
            "--ip",
            "192.0.2.88",
        ])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lights: Value =
        serde_json::from_slice(&std::fs::read(root.join("openwiz/lights.json")).unwrap()).unwrap();
    assert_eq!(lights["lights"].as_array().unwrap().len(), 1);
    assert_eq!(lights["lights"][0]["id"], Value::from("prueba"));
    assert_eq!(lights["lights"][0]["name"], Value::from("Actualizada"));
    assert_eq!(lights["lights"][0]["last_ip"], Value::from("192.0.2.88"));
    let _ = std::fs::remove_dir_all(root);
}

fn wait_lock_held(lock: &std::path::Path) {
    for _ in 0..100 {
        let status = Command::new("flock")
            .arg("-n")
            .arg(lock)
            .arg("true")
            .status()
            .unwrap();
        if !status.success() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("flock no quedó tomado");
}

fn lock_fixture() -> (std::path::PathBuf, std::path::PathBuf) {
    let root = key_fixture();
    let runtime = root.join("runtime");
    std::fs::create_dir_all(runtime.join("openwiz")).unwrap();
    (root, runtime)
}

#[test]
fn lock_busy_key_exits_0() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (root, runtime) = lock_fixture();
    let lock = runtime.join("openwiz/lock");
    let mut child = Command::new("flock")
        .arg(&lock)
        .arg("sleep")
        .arg("5")
        .spawn()
        .unwrap();
    wait_lock_held(&lock);

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["key", "dim+"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("XDG_RUNTIME_DIR", &runtime)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(0));
    assert!(output.stdout.is_empty());
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn lock_busy_dim_exits_3() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (root, runtime) = lock_fixture();
    let lock = runtime.join("openwiz/lock");
    let mut child = Command::new("flock")
        .arg(&lock)
        .arg("sleep")
        .arg("5")
        .spawn()
        .unwrap();
    wait_lock_held(&lock);

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["dim", "+10"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("XDG_RUNTIME_DIR", &runtime)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(3));
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn partial_failure_exits_5() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = temp_root();
    let config_dir = root.join("openwiz");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("lights.json"),
        br#"{"schema_version":1,"lights":[
            {"id":"uno","name":"Uno","mac":"a8bb50fa61f0","last_ip":"127.0.0.1","order":10},
            {"id":"dos","name":"Dos","mac":"a8bb50fa61f1","last_ip":"127.0.0.2","order":20}
        ]}"#,
    )
    .unwrap();
    let server = StopServer::spawn_on(("127.0.0.1", 38899), |request| {
        match request["method"].as_str() {
            Some("setPilot") => Some(
                json!({"method":"setPilot","env":"pro","result":{"success":true}}).to_string(),
            ),
            Some("getPilot") => Some(
                json!({"method":"getPilot","env":"pro","result":{"mac":"a8bb50fa61f0","state":true,"dimming":40,"rssi":-50}})
                    .to_string(),
            ),
            _ => None,
        }
    });

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["on"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(5));
    server.finish();
    let _ = std::fs::remove_dir_all(root);
}

fn run_relative_timeout(args: &[&str], pilot: Value) -> (std::process::Output, Vec<Value>) {
    let root = key_fixture();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_server = Arc::clone(&seen);
    let server = StopServer::spawn_on(("127.0.0.1", 38899), move |request| {
        seen_server.lock().unwrap().push(request.clone());
        match request["method"].as_str() {
            Some("getPilot") => {
                Some(json!({"method":"getPilot","env":"pro","result": pilot}).to_string())
            }
            Some("setPilot") => None,
            _ => None,
        }
    });

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(args)
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();
    server.finish();
    let requests = seen.lock().unwrap().clone();
    let _ = std::fs::remove_dir_all(root);
    (output, requests)
}

#[test]
fn dim_timeout_sends_exactly_one_set_pilot() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (output, requests) = run_relative_timeout(
        &["dim", "+10"],
        json!({"mac":"a8bb50fa61f0","state":true,"dimming":40,"rssi":-50}),
    );
    assert_eq!(output.status.code(), Some(4));
    let set_pilots = requests
        .iter()
        .filter(|request| request["method"].as_str() == Some("setPilot"))
        .count();
    assert_eq!(set_pilots, 1, "requests: {requests:?}");
}

#[test]
fn temp_timeout_sends_exactly_one_set_pilot() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (output, requests) = run_relative_timeout(
        &["temp", "+100"],
        json!({"mac":"a8bb50fa61f0","state":true,"temp":2700,"rssi":-50}),
    );
    assert_eq!(output.status.code(), Some(4));
    let set_pilots = requests
        .iter()
        .filter(|request| request["method"].as_str() == Some("setPilot"))
        .count();
    assert_eq!(set_pilots, 1, "requests: {requests:?}");
}

fn spawn_alert_server() -> (StopServer, Arc<Mutex<Vec<Value>>>) {
    spawn_alert_server_with(json!({
        "mac":"a8bb50fa61f0","state":true,"dimming":40,"r":1,"g":2,"b":3,"rssi":-50
    }))
}

fn spawn_alert_server_with(pilot: Value) -> (StopServer, Arc<Mutex<Vec<Value>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_server = Arc::clone(&seen);
    let server = StopServer::spawn_on(("127.0.0.1", 38899), move |request| {
        seen_server.lock().unwrap().push(request.clone());
        match request["method"].as_str() {
            Some("getPilot") => {
                Some(json!({"method":"getPilot","env":"pro","result": pilot}).to_string())
            }
            Some("setPilot") => {
                Some(json!({"method":"setPilot","env":"pro","result":{"success":true}}).to_string())
            }
            _ => None,
        }
    });
    (server, seen)
}

#[test]
fn cli_alert_restores_and_quiet_has_no_stdout() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let (server, seen) = spawn_alert_server();

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args([
            "alert",
            "--level",
            "critical",
            "--duration-ms",
            "200",
            "--no-keyboard",
            "--quiet",
        ])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("OPENWIZ_FAKE_HOUR", "22")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    server.finish();
    let requests = seen.lock().unwrap().clone();
    let sets: Vec<_> = requests
        .iter()
        .filter(|request| request["method"].as_str() == Some("setPilot"))
        .map(|request| request["params"].clone())
        .collect();
    assert!(sets.len() >= 2, "sets: {sets:?}");
    let restore = sets.last().unwrap();
    assert_eq!(restore["state"].as_bool(), Some(true));
    assert_eq!(restore["dimming"].as_u64(), Some(40));
    assert_eq!(restore["r"].as_u64(), Some(1));
    assert_eq!(restore["g"].as_u64(), Some(2));
    assert_eq!(restore["b"].as_u64(), Some(3));
    let _ = std::fs::remove_dir_all(root);
}

fn fake_openaula(root: &std::path::Path) -> std::path::PathBuf {
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = bin.join("openaula");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho invoked > '{}'\n",
            root.join("openaula-called").display()
        ),
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&script).unwrap().permissions();
    use std::os::unix::fs::PermissionsExt;
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).unwrap();
    bin
}

#[test]
fn alert_day_flashes_keyboard_only() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let bin = fake_openaula(&root);
    let (server, seen) = spawn_alert_server();
    let path = format!("{}:/usr/bin:/bin", bin.display());

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args([
            "alert",
            "--level",
            "critical",
            "--duration-ms",
            "100",
            "--quiet",
        ])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("PATH", &path)
        .env("OPENWIZ_FAKE_HOUR", "12")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    server.finish();
    let requests = seen.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .all(|request| request["method"].as_str() != Some("setPilot")),
        "de día no debe tocar la luz: {requests:?}"
    );
    assert!(
        root.join("openaula-called").exists(),
        "de día debe invocar openaula"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn alert_night_pulses_light() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let (server, seen) = spawn_alert_server();

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args([
            "alert",
            "--level",
            "critical",
            "--duration-ms",
            "200",
            "--no-keyboard",
            "--quiet",
        ])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("OPENWIZ_FAKE_HOUR", "22")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    server.finish();
    let requests = seen.lock().unwrap().clone();
    let sets: Vec<_> = requests
        .iter()
        .filter(|request| request["method"].as_str() == Some("setPilot"))
        .map(|request| request["params"].clone())
        .collect();
    assert!(sets.len() >= 2, "pulsos + restore: {sets:?}");
    let restore = sets.last().unwrap();
    assert_eq!(restore["state"].as_bool(), Some(true));
    assert_eq!(restore["r"].as_u64(), Some(1));
    assert_eq!(restore["g"].as_u64(), Some(2));
    assert_eq!(restore["b"].as_u64(), Some(3));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn alert_night_keeps_off_light_off() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let (server, seen) = spawn_alert_server_with(json!({
        "mac":"a8bb50fa61f0","state":false,"dimming":100,"sceneId":11,"rssi":-50
    }));

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args([
            "alert",
            "--level",
            "info",
            "--duration-ms",
            "100",
            "--no-keyboard",
            "--quiet",
        ])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("OPENWIZ_FAKE_HOUR", "22")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    server.finish();
    let requests = seen.lock().unwrap().clone();
    let sets: Vec<_> = requests
        .iter()
        .filter(|request| request["method"].as_str() == Some("setPilot"))
        .map(|request| request["params"].clone())
        .collect();
    assert!(sets.len() >= 2, "pulsos + restore: {sets:?}");
    let restore = sets.last().unwrap();
    assert_eq!(restore["state"].as_bool(), Some(false));
    assert!(restore.get("sceneId").is_none(), "{restore:?}");
    assert!(restore.get("temp").is_none(), "{restore:?}");
    assert!(restore.get("r").is_none(), "{restore:?}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn alert_day_without_openaula_exits_6() {
    let root = key_fixture();
    let empty = root.join("empty-bin");
    std::fs::create_dir_all(&empty).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["alert", "--level", "critical", "--duration-ms", "100"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("PATH", &empty)
        .env("OPENWIZ_FAKE_HOUR", "12")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(6));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("openaula"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn cli_key_flash_single_pulse_and_restore() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let (server, seen) = spawn_alert_server();

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["key", "flash"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("OPENWIZ_FAKE_HOUR", "22")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    server.finish();
    let requests = seen.lock().unwrap().clone();
    let sets: Vec<_> = requests
        .iter()
        .filter(|request| request["method"].as_str() == Some("setPilot"))
        .map(|request| request["params"].clone())
        .collect();
    assert_eq!(sets.len(), 2, "un pulso y un restore: {sets:?}");
    let restore = &sets[1];
    assert_eq!(restore["state"].as_bool(), Some(true));
    assert_eq!(restore["dimming"].as_u64(), Some(40));
    assert_eq!(restore["r"].as_u64(), Some(1));
    let _ = std::fs::remove_dir_all(root);
}

const NOTIFY_CAPTURE: &str = r#"method call time=1.0 sender=:1.2 -> destination=org.freedesktop.Notifications serial=3 path=/org/freedesktop/Notifications; interface=org.freedesktop.Notifications; member=Notify
   string "openwiz-test"
   uint32 0
   string ""
   string "openwiz test"
   string "critical hint"
   array [
   ]
   array [
      dict entry(
         string "urgency"
         variant             byte 2
      )
   ]
   int32 1000"#;

fn watch_fixture() -> (std::path::PathBuf, std::path::PathBuf) {
    let root = key_fixture();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = bin.join("dbus-monitor");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n[ \"$1\" = \"--session\" ] || exit 1\ncase \"$2\" in *Notify*) ;; *) exit 1;; esac\ncat <<'EOF'\n{NOTIFY_CAPTURE}\nEOF\nexec sleep 5\n"
        ),
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&script).unwrap().permissions();
    use std::os::unix::fs::PermissionsExt;
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).unwrap();
    let openaula = bin.join("openaula");
    std::fs::write(
        &openaula,
        format!(
            "#!/bin/sh\necho invoked > '{}'\n",
            root.join("openaula-called").display()
        ),
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&openaula).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&openaula, permissions).unwrap();
    (root, bin)
}

#[test]
fn watch_uses_fake_dbus_monitor() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (root, bin) = watch_fixture();
    let (server, seen) = spawn_alert_server();
    let path = format!("{}:/usr/bin:/bin", bin.display());

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["watch", "--once", "--no-keyboard", "--quiet"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("PATH", &path)
        .env("OPENWIZ_FAKE_HOUR", "22")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    server.finish();
    let requests = seen.lock().unwrap().clone();
    let sets: Vec<_> = requests
        .iter()
        .filter(|request| request["method"].as_str() == Some("setPilot"))
        .map(|request| request["params"].clone())
        .collect();
    assert!(sets.len() >= 2, "pulsos + restore: {sets:?}");
    let restore = sets.last().unwrap();
    assert_eq!(restore["r"].as_u64(), Some(1));
    assert_eq!(restore["g"].as_u64(), Some(2));
    assert_eq!(restore["b"].as_u64(), Some(3));
    assert!(!root.join("openaula-called").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn watch_without_dbus_monitor_exits_6() {
    let root = key_fixture();
    let empty = root.join("empty-bin");
    std::fs::create_dir_all(&empty).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["watch", "--once", "--no-keyboard"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("PATH", &empty)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(6));
    assert!(String::from_utf8_lossy(&output.stderr).contains("dbus-monitor"));
    let _ = std::fs::remove_dir_all(root);
}

fn write_sync_config(root: &std::path::Path, enabled: bool, reverse: bool) {
    std::fs::write(
        root.join("openwiz/config.toml"),
        format!(
            "schema_version = 1\n\n[settings]\ntarget = \"all\"\n\n[settings.sync]\nenabled = {enabled}\nreverse = {reverse}\ncolorful = \"dim_only\"\n"
        ),
    )
    .unwrap();
}

fn write_sync_state(root: &std::path::Path, brightness: u8) -> std::path::PathBuf {
    let path = root.join("state.json");
    std::fs::write(
        &path,
        json!({
            "lighting": {
                "mode": 1, "r": 160, "g": 0, "b": 255,
                "brightness": brightness, "speed": 2, "direction": 0, "colorful": false
            },
            "updated": "2026-11-28T18:47:09-03:00"
        })
        .to_string(),
    )
    .unwrap();
    path
}

#[test]
fn sync_once_applies_mapped_state() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    write_sync_config(&root, true, false);
    let state = write_sync_state(&root, 3);
    let (server, seen) = spawn_alert_server();

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["sync", "--once", "--quiet"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("OPENWIZ_OPENAULA_STATE", &state)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    server.finish();
    let requests = seen.lock().unwrap().clone();
    let sets: Vec<_> = requests
        .iter()
        .filter(|request| request["method"].as_str() == Some("setPilot"))
        .map(|request| request["params"].clone())
        .collect();
    assert_eq!(sets.len(), 1, "{sets:?}");
    assert_eq!(sets[0]["dimming"].as_u64(), Some(60));
    assert_eq!(sets[0]["r"].as_u64(), Some(160));
    assert_eq!(sets[0]["b"].as_u64(), Some(255));
    assert_eq!(sets[0]["state"].as_bool(), Some(true));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sync_once_disabled_does_not_apply_without_force() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    write_sync_config(&root, false, false);
    let state = write_sync_state(&root, 5);
    let (server, seen) = spawn_alert_server();

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["sync", "--once", "--quiet"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("OPENWIZ_OPENAULA_STATE", &state)
        .output()
        .unwrap();
    assert!(output.status.success());
    server.finish();
    let requests = seen.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .all(|request| request["method"].as_str() != Some("setPilot"))
    );

    let (server, seen) = spawn_alert_server();
    let forced = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["sync", "--once", "--force", "--quiet"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("OPENWIZ_OPENAULA_STATE", &state)
        .output()
        .unwrap();
    assert!(forced.status.success());
    server.finish();
    let requests = seen.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .any(|request| request["method"].as_str() == Some("setPilot"))
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sync_once_missing_state_exits_6() {
    let root = key_fixture();
    write_sync_config(&root, true, false);
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["sync", "--once", "--quiet"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("OPENWIZ_OPENAULA_STATE", root.join("missing-state.json"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(6));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn key_sync_toggle_persists() {
    let root = key_fixture();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_openwiz"))
            .args(["key", "sync-toggle"])
            .env("XDG_CONFIG_HOME", &root)
            .env("XDG_CACHE_HOME", &root)
            .output()
            .unwrap()
    };
    assert!(run().status.success());
    let config: toml::Value =
        toml::from_str(&std::fs::read_to_string(root.join("openwiz/config.toml")).unwrap())
            .unwrap();
    assert_eq!(config["settings"]["sync"]["enabled"].as_bool(), Some(true));
    assert!(run().status.success());
    let config: toml::Value =
        toml::from_str(&std::fs::read_to_string(root.join("openwiz/config.toml")).unwrap())
            .unwrap();
    assert_eq!(config["settings"]["sync"]["enabled"].as_bool(), Some(false));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn push_once_invokes_fake_openaula() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    write_sync_config(&root, true, true);
    let state = write_sync_state(&root, 3);
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let out = root.join("openaula-args.txt");
    let script = bin.join("openaula");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", out.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(&script).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).unwrap();
    let (server, _seen) = spawn_alert_server();

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["sync", "--once", "--reverse", "--quiet"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .env("OPENWIZ_OPENAULA_STATE", &state)
        .env("PATH", &bin)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    server.finish();
    let args = std::fs::read_to_string(&out).unwrap();
    assert!(args.contains("light"), "{args}");
    assert!(args.contains("--mode"), "{args}");
    assert!(args.contains("--color"), "{args}");
    assert!(args.contains("1,2,3"), "{args}");
    assert!(args.contains("--brightness"), "{args}");
    assert!(args.contains("2"), "{args}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn negative_dim_and_temp_reach_target_resolution() {
    let root = key_fixture();
    for args in [
        vec!["dim", "-10", "--light", "no-existe"],
        vec!["temp", "-500", "--light", "no-existe"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
            .args(&args)
            .env("XDG_CONFIG_HOME", &root)
            .env("XDG_CACHE_HOME", &root)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "args: {args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("unexpected argument"), "{stderr}");
        assert!(stderr.contains("no encontré"), "{stderr}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn dim_negative_lowers_brightness_with_fake_udp() {
    let _port = KEY_PORT_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let root = key_fixture();
    let set_params = Arc::new(Mutex::new(Vec::new()));
    let set_params_server = Arc::clone(&set_params);
    let server = FakeServer::spawn_on(
        ("127.0.0.1", 38899),
        2,
        move |request, _index| match request["method"].as_str() {
            Some("getPilot") => Some(
                json!({
                    "method":"getPilot","env":"pro",
                    "result":{"mac":"a8bb50fa61f0","state":true,"dimming":40,"rssi":-50}
                })
                .to_string(),
            ),
            Some("setPilot") => {
                set_params_server
                    .lock()
                    .unwrap()
                    .push(request["params"].clone());
                Some(json!({"method":"setPilot","env":"pro","result":{"success":true}}).to_string())
            }
            _ => None,
        },
    );

    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["--quiet", "dim", "-2"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();

    assert_eq!(server.finish(), 2);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let params = set_params.lock().unwrap().clone();
    assert_eq!(params.len(), 1);
    assert_eq!(params[0]["dimming"].as_u64(), Some(38));
    let _ = std::fs::remove_dir_all(root);
}
