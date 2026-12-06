//! Descubrimiento de luces WiZ por UDP broadcast y unicast.

use std::{
    collections::{HashMap, HashSet},
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

use crate::{
    coded,
    proto::{self, ModelConfig, PORT, Pilot, SystemConfig, UdpClient},
    store::{Capabilities, normalize_mac},
};

pub const DEFAULT_DISCOVERY_TIMEOUT: Duration = Duration::from_millis(2500);
const CONFIG_TIMEOUT: Duration = Duration::from_millis(750);

/// Una luz encontrada en la red.
#[derive(Debug, Clone)]
pub struct DiscoveredLight {
    pub ip: Ipv4Addr,
    pub mac: String,
    pub pilot: Pilot,
    pub system: Option<SystemConfig>,
    pub model: Option<ModelConfig>,
}

impl DiscoveredLight {
    pub fn model_name(&self) -> &str {
        self.system
            .as_ref()
            .map(|system| system.module_name.as_str())
            .unwrap_or("")
    }

    pub fn fw_version(&self) -> Option<&str> {
        self.system
            .as_ref()
            .map(|system| system.fw_version.as_str())
            .filter(|version| !version.is_empty())
    }

    pub fn capabilities(&self) -> Capabilities {
        let rgb = self
            .system
            .as_ref()
            .is_some_and(|system| system.module_name.to_ascii_uppercase().contains("RGB"))
            || self.pilot.rgb().is_some();
        let cct_range = self
            .model
            .as_ref()
            .and_then(ModelConfig::cct_bounds)
            .and_then(|(min, max)| (min <= max).then_some([min, max]));
        Capabilities {
            rgb,
            cct_range,
            dimmable: true,
        }
    }
}

/// Opciones de descubrimiento.
#[derive(Debug, Clone)]
pub struct DiscoverOptions {
    /// CIDR adicional, por ejemplo `192.168.100.0/24`.
    pub subnet: Option<String>,
    /// Cuánto escuchar respuestas.
    pub timeout: Duration,
    /// IPs conocidas que se prueban por unicast además del broadcast.
    pub probe_ips: Vec<Ipv4Addr>,
    /// Si es true no se emiten avisos por stderr.
    pub quiet: bool,
}

impl Default for DiscoverOptions {
    fn default() -> Self {
        Self {
            subnet: None,
            timeout: DEFAULT_DISCOVERY_TIMEOUT,
            probe_ips: Vec::new(),
            quiet: false,
        }
    }
}

/// Descubre luces en la red local.
pub fn discover(options: &DiscoverOptions) -> Result<Vec<DiscoveredLight>> {
    let mut targets: HashSet<Ipv4Addr> = HashSet::new();
    targets.insert(Ipv4Addr::BROADCAST);
    if let Some(broadcast) = local_broadcast() {
        targets.insert(broadcast);
    }
    if let Some(subnet) = &options.subnet {
        let (ip, prefix) = parse_subnet(subnet)?;
        targets.insert(broadcast_for(ip, prefix));
        if prefix == 32 {
            targets.insert(ip);
        }
    }
    targets.extend(options.probe_ips.iter().copied());

    let socket = UdpSocket::bind(("0.0.0.0", 0)).context("no pude abrir el socket de discovery")?;
    socket
        .set_broadcast(true)
        .context("no pude habilitar el broadcast UDP")?;

    let payload = proto::build_request("getPilot", serde_json::json!({}));
    for target in &targets {
        let _ = socket.send_to(&payload, (IpAddr::V4(*target), PORT));
    }

    let started = Instant::now();
    let mut last_resend = started;
    let mut found: HashMap<String, DiscoveredLight> = HashMap::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut warned_transient = false;

    while started.elapsed() < options.timeout {
        if last_resend.elapsed() >= Duration::from_millis(600) {
            for target in &targets {
                let _ = socket.send_to(&payload, (IpAddr::V4(*target), PORT));
            }
            last_resend = Instant::now();
        }

        let remaining = options.timeout.saturating_sub(started.elapsed());
        let read_timeout = remaining
            .min(Duration::from_millis(200))
            .max(Duration::from_millis(1));
        socket.set_read_timeout(Some(read_timeout))?;

        match socket.recv_from(&mut buffer) {
            Ok((size, SocketAddr::V4(source))) => {
                if let Some(light) = parse_probe(&buffer[..size], *source.ip()) {
                    match found.get(&light.mac) {
                        Some(previous) if u32::from(previous.ip) <= u32::from(light.ip) => {}
                        _ => {
                            found.insert(light.mac.clone(), light);
                        }
                    }
                }
            }
            Ok((_, SocketAddr::V6(_))) => {}
            Err(error) if is_timeout(&error) => {}
            Err(error) if is_transient(&error) => {
                if !options.quiet && !warned_transient {
                    eprintln!("openwiz: discovery ignoró un error transitorio: {error}");
                    warned_transient = true;
                }
            }
            Err(error) => {
                return Err(error).context("error leyendo respuestas de discovery");
            }
        }
    }

    let mut lights: Vec<DiscoveredLight> = found.into_values().collect();
    for light in &mut lights {
        enrich(light);
    }
    Ok(dedupe_and_sort(lights))
}

/// Deduplica por MAC (queda la IP numéricamente menor) y ordena por IP.
pub fn dedupe_and_sort(lights: Vec<DiscoveredLight>) -> Vec<DiscoveredLight> {
    let mut by_mac: HashMap<String, DiscoveredLight> = HashMap::new();
    for light in lights {
        match by_mac.get(&light.mac) {
            Some(previous) if u32::from(previous.ip) <= u32::from(light.ip) => {}
            _ => {
                by_mac.insert(light.mac.clone(), light);
            }
        }
    }
    let mut result: Vec<_> = by_mac.into_values().collect();
    result.sort_by_key(|light| u32::from(light.ip));
    result
}

/// Prueba una IP por unicast.
pub fn probe_unicast(ip: Ipv4Addr, timeout: Duration) -> Option<DiscoveredLight> {
    probe_at(SocketAddr::new(IpAddr::V4(ip), PORT), timeout)
}

/// Prueba una dirección concreta (tests con puerto efímero).
pub fn probe_at(addr: SocketAddr, timeout: Duration) -> Option<DiscoveredLight> {
    let client = UdpClient::with_options(addr, timeout, 0);
    let pilot = client.get_pilot().ok()?;
    let mac = normalize_mac(&pilot.mac)?;
    let mut light = DiscoveredLight {
        ip: match addr.ip() {
            IpAddr::V4(ip) => ip,
            IpAddr::V6(_) => return None,
        },
        mac,
        pilot,
        system: None,
        model: None,
    };
    enrich(&mut light);
    Some(light)
}

fn enrich(light: &mut DiscoveredLight) {
    let addr = SocketAddr::new(IpAddr::V4(light.ip), PORT);
    let client = UdpClient::with_options(addr, CONFIG_TIMEOUT, 0);
    light.system = client.get_system_config().ok();
    light.model = client.get_model_config().ok();
}

/// Parsea una respuesta a `getPilot` recibida por discovery.
pub fn parse_probe(bytes: &[u8], ip: Ipv4Addr) -> Option<DiscoveredLight> {
    let addr = SocketAddr::new(IpAddr::V4(ip), PORT);
    let pilot: Pilot = proto::parse_response(bytes, "getPilot", addr).ok()?;
    let mac = normalize_mac(&pilot.mac)?;
    Some(DiscoveredLight {
        ip,
        mac,
        pilot,
        system: None,
        model: None,
    })
}

/// `192.168.100.0/24` -> `(192.168.100.0, 24)`.
pub fn parse_subnet(input: &str) -> Result<(Ipv4Addr, u8)> {
    let (address, prefix) = input
        .split_once('/')
        .ok_or_else(|| coded(1, format!("subred inválida «{input}»: falta /prefijo")))?;
    let address: Ipv4Addr = address
        .parse()
        .map_err(|_| coded(1, format!("subred inválida «{input}»: IP incorrecta")))?;
    let prefix: u8 = prefix
        .parse()
        .map_err(|_| coded(1, format!("subred inválida «{input}»: prefijo incorrecto")))?;
    if prefix > 32 {
        return Err(coded(
            1,
            format!("subred inválida «{input}»: el prefijo máximo es 32"),
        ));
    }
    Ok((address, prefix))
}

/// Dirección de broadcast para una IP y prefijo.
pub fn broadcast_for(ip: Ipv4Addr, prefix: u8) -> Ipv4Addr {
    if prefix >= 31 {
        return ip;
    }
    let mask = u32::MAX << (32 - prefix);
    Ipv4Addr::from(u32::from(ip) | !mask)
}

/// IP local que el kernel usaría para salir a internet. No envía paquetes.
pub fn local_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.connect(("1.1.1.1", 53)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    }
}

/// Broadcast calculado asumiendo /24 sobre la IP local.
pub fn local_broadcast() -> Option<Ipv4Addr> {
    local_ipv4().map(|ip| broadcast_for(ip, 24))
}

fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

fn is_transient(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::NetworkUnreachable
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(mac: &str, ip: &str) -> DiscoveredLight {
        DiscoveredLight {
            ip: ip.parse().unwrap(),
            mac: mac.to_string(),
            pilot: Pilot::default(),
            system: None,
            model: None,
        }
    }

    #[test]
    fn parses_subnets() {
        assert_eq!(
            parse_subnet("192.168.100.0/24").unwrap(),
            ("192.168.100.0".parse().unwrap(), 24)
        );
        assert!(parse_subnet("192.168.100.0").is_err());
        assert!(parse_subnet("192.168.100.0/33").is_err());
        assert!(parse_subnet("nope/24").is_err());
    }

    #[test]
    fn broadcast_for_prefixes() {
        assert_eq!(
            broadcast_for("192.168.100.18".parse().unwrap(), 24),
            "192.168.100.255".parse::<Ipv4Addr>().unwrap()
        );
        assert_eq!(
            broadcast_for("10.1.2.3".parse().unwrap(), 16),
            "10.1.255.255".parse::<Ipv4Addr>().unwrap()
        );
        assert_eq!(
            broadcast_for("192.168.1.1".parse().unwrap(), 32),
            "192.168.1.1".parse::<Ipv4Addr>().unwrap()
        );
    }

    #[test]
    fn probe_parses_and_normalizes_mac() {
        let light = parse_probe(
            br#"{"method":"getPilot","env":"pro","result":{"mac":"A8:BB:50:FA:61:F0","state":true,"dimming":40,"rssi":-58}}"#,
            "192.168.100.12".parse().unwrap(),
        )
        .unwrap();
        assert_eq!(light.mac, "a8bb50fa61f0");
        assert_eq!(light.pilot.dimming, Some(40));
        assert_eq!(light.ip, "192.168.100.12".parse::<Ipv4Addr>().unwrap());
    }

    #[test]
    fn probe_ignores_malformed_or_macless() {
        let ip = "192.168.100.12".parse().unwrap();
        assert!(parse_probe(b"not json", ip).is_none());
        assert!(parse_probe(br#"{"method":"getPilot","result":{}}"#, ip).is_none());
        assert!(
            parse_probe(
                br#"{"method":"setPilot","result":{"mac":"a8bb50fa61f0"}}"#,
                ip
            )
            .is_none()
        );
    }

    #[test]
    fn discovery_two_responders_dedupes_by_mac() {
        // Alcance: se prueba la lógica de dedupe/orden con dos respuestas
        // parseadas como si vinieran de dos sockets loopback distintos. El
        // broadcast real no se usa para evitar tests no deterministas.
        let first = parse_probe(
            br#"{"method":"getPilot","env":"pro","result":{"mac":"a8bb50fa61f0","state":true}}"#,
            "127.0.0.2".parse().unwrap(),
        )
        .unwrap();
        let second = parse_probe(
            br#"{"method":"getPilot","env":"pro","result":{"mac":"a8bb50fa61f0","state":true}}"#,
            "127.0.0.1".parse().unwrap(),
        )
        .unwrap();
        let other = parse_probe(
            br#"{"method":"getPilot","env":"pro","result":{"mac":"a8bb50fa61f1","state":false}}"#,
            "127.0.0.3".parse().unwrap(),
        )
        .unwrap();
        let result = dedupe_and_sort(vec![first, other, second]);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].mac, "a8bb50fa61f0");
        assert_eq!(result[0].ip, "127.0.0.1".parse::<Ipv4Addr>().unwrap());
        assert_eq!(result[1].mac, "a8bb50fa61f1");
    }

    #[test]
    fn dedupe_keeps_lowest_ip_and_sorts_numerically() {
        let lights = vec![
            found("aa0000000002", "192.168.100.30"),
            found("aa0000000001", "192.168.100.9"),
            found("aa0000000002", "192.168.100.12"),
            found("aa0000000001", "192.168.100.100"),
        ];
        let result = dedupe_and_sort(lights);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].mac, "aa0000000001");
        assert_eq!(result[0].ip, "192.168.100.9".parse::<Ipv4Addr>().unwrap());
        assert_eq!(result[1].mac, "aa0000000002");
        assert_eq!(result[1].ip, "192.168.100.12".parse::<Ipv4Addr>().unwrap());
    }

    #[test]
    fn capabilities_come_from_module_and_model() {
        let mut light = found("a8bb50fa61f0", "192.168.100.12");
        light.system = Some(SystemConfig {
            module_name: "ESP01_SHRGB1C_31".to_string(),
            ..Default::default()
        });
        light.model = Some(ModelConfig {
            cct_range: Some(vec![2200, 2700, 6500, 6500]),
            ..Default::default()
        });
        let capabilities = light.capabilities();
        assert!(capabilities.rgb);
        assert_eq!(capabilities.cct_range, Some([2200, 6500]));
        assert!(capabilities.dimmable);
    }

    #[test]
    fn closed_probe_does_not_abort_discovery() {
        let options = DiscoverOptions {
            timeout: Duration::from_millis(50),
            probe_ips: vec!["127.0.0.1".parse().unwrap()],
            quiet: true,
            ..Default::default()
        };
        assert!(discover(&options).is_ok());
    }
}
