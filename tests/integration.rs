//! Tests de integración con un servidor UDP falso en loopback.

use std::{
    net::{SocketAddr, ToSocketAddrs, UdpSocket},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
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
    assert_eq!(String::from_utf8_lossy(&json_output.stdout).trim(), "[]");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn unknown_key_action_exits_4_without_config() {
    let root = temp_root();
    let output = Command::new(env!("CARGO_BIN_EXE_openwiz"))
        .args(["key", "volume+"])
        .env("XDG_CONFIG_HOME", &root)
        .env("XDG_CACHE_HOME", &root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no implementada"));
    let _ = std::fs::remove_dir_all(root);
}

fn key_fixture() -> std::path::PathBuf {
    let root = temp_root();
    let config_dir = root.join("openwiz");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("lights.json"),
        br#"{"version":1,"lights":[{"id":"prueba","name":"Prueba","mac":"a8bb50fa61f0","last_ip":"127.0.0.1","capabilities":{"rgb":true,"cct_range":[2200,6500],"dimmable":true},"order":1}]}"#,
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
