// src/net.rs
use std::{
    fs,
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetMode {
    Duel,
    Coop,
}

impl NetMode {
    pub fn as_str(self) -> &'static str {
        match self {
            NetMode::Duel => "duel",
            NetMode::Coop => "coop",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "duel" => Some(NetMode::Duel),
            "coop" => Some(NetMode::Coop),
            _ => None,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            NetMode::Duel => "Дуэль на скорость",
            NetMode::Coop => "Кооп на одном поле",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchConfig {
    pub seed: u64,
    pub mode: NetMode,
    pub infinite: bool,
    pub width: u16,
    pub height: u16,
    pub density: u8,
    pub hard_mode: bool,
    pub time_limit: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetMsg {
    Start(MatchConfig),
    Progress { opened: usize, total: usize },
    DuelWin,
    DuelLose { x: i32, y: i32 },
    ReqReveal { x: i32, y: i32 },
    ReqSetFlag { x: i32, y: i32 },
    ReqChord { x: i32, y: i32 },
    SafeZone { x: i32, y: i32 },
    Reveal { x: i32, y: i32 },
    SetFlag { x: i32, y: i32, flag: bool },
    Chord { x: i32, y: i32 },
    Explode { by_host: bool, x: i32, y: i32 },
    Timeout,
    Cursor { x: i32, y: i32 },
    Quit,
}

impl NetMsg {
    pub fn encode(&self) -> String {
        let line = match self {
            NetMsg::Start(c) => format!(
                "START {} {} {} {} {} {} {} {}",
                c.seed,
                c.mode.as_str(),
                u8::from(c.infinite),
                c.width,
                c.height,
                c.density,
                u8::from(c.hard_mode),
                c.time_limit
            ),
            NetMsg::Progress { opened, total } => format!("PROGRESS {opened} {total}"),
            NetMsg::DuelWin => "DUEL_WIN".to_string(),
            NetMsg::DuelLose { x, y } => format!("DUEL_LOSE {x} {y}"),
            NetMsg::ReqReveal { x, y } => format!("REQ_REVEAL {x} {y}"),
            NetMsg::ReqSetFlag { x, y } => format!("REQ_SET_FLAG {x} {y}"),
            NetMsg::ReqChord { x, y } => format!("REQ_CHORD {x} {y}"),
            NetMsg::SafeZone { x, y } => format!("SAFE_ZONE {x} {y}"),
            NetMsg::Reveal { x, y } => format!("REVEAL {x} {y}"),
            NetMsg::SetFlag { x, y, flag } => {
                format!("SET_FLAG {x} {y} {}", u8::from(*flag))
            }
            NetMsg::Chord { x, y } => format!("CHORD {x} {y}"),
            NetMsg::Explode { by_host, x, y } => {
                format!("EXPLODE {} {x} {y}", u8::from(*by_host))
            }
            NetMsg::Timeout => "TIMEOUT".to_string(),
            NetMsg::Cursor { x, y } => format!("CURSOR {x} {y}"),
            NetMsg::Quit => "QUIT".to_string(),
        };
        format!("{line}\n")
    }

    pub fn parse(line: &str) -> Option<Self> {
        let parts: Vec<&str> = line.split_whitespace().collect();
        match parts.as_slice() {
            ["START", seed, mode, infinite, width, height, density, hard, time_limit] => {
                Some(NetMsg::Start(MatchConfig {
                    seed: seed.parse().ok()?,
                    mode: NetMode::parse(mode)?,
                    infinite: parse_bool(infinite)?,
                    width: width.parse().ok()?,
                    height: height.parse().ok()?,
                    density: density.parse().ok()?,
                    hard_mode: parse_bool(hard)?,
                    time_limit: time_limit.parse().ok()?,
                }))
            }
            ["PROGRESS", opened, total] => Some(NetMsg::Progress {
                opened: opened.parse().ok()?,
                total: total.parse().ok()?,
            }),
            ["DUEL_WIN"] => Some(NetMsg::DuelWin),
            ["DUEL_LOSE", x, y] => Some(NetMsg::DuelLose {
                x: x.parse().ok()?,
                y: y.parse().ok()?,
            }),
            ["REQ_REVEAL", x, y] => Some(NetMsg::ReqReveal {
                x: x.parse().ok()?,
                y: y.parse().ok()?,
            }),
            ["REQ_SET_FLAG", x, y] => Some(NetMsg::ReqSetFlag {
                x: x.parse().ok()?,
                y: y.parse().ok()?,
            }),
            ["REQ_CHORD", x, y] => Some(NetMsg::ReqChord {
                x: x.parse().ok()?,
                y: y.parse().ok()?,
            }),
            ["SAFE_ZONE", x, y] => Some(NetMsg::SafeZone {
                x: x.parse().ok()?,
                y: y.parse().ok()?,
            }),
            ["REVEAL", x, y] => Some(NetMsg::Reveal {
                x: x.parse().ok()?,
                y: y.parse().ok()?,
            }),
            ["SET_FLAG", x, y, flag] => Some(NetMsg::SetFlag {
                x: x.parse().ok()?,
                y: y.parse().ok()?,
                flag: parse_bool(flag)?,
            }),
            ["CHORD", x, y] => Some(NetMsg::Chord {
                x: x.parse().ok()?,
                y: y.parse().ok()?,
            }),
            ["EXPLODE", by_host, x, y] => Some(NetMsg::Explode {
                by_host: parse_bool(by_host)?,
                x: x.parse().ok()?,
                y: y.parse().ok()?,
            }),
            ["TIMEOUT"] => Some(NetMsg::Timeout),
            ["CURSOR", x, y] => Some(NetMsg::Cursor {
                x: x.parse().ok()?,
                y: y.parse().ok()?,
            }),
            ["QUIT"] => Some(NetMsg::Quit),
            _ => None,
        }
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s {
        "0" | "false" => Some(false),
        "1" | "true" => Some(true),
        _ => None,
    }
}

pub struct NetConn {
    stream: TcpStream,
    read_buf: String,
    write_buf: Vec<u8>,
    disconnected: bool,
}

impl NetConn {
    pub fn new(stream: TcpStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        let _ = stream.set_nodelay(true);
        Ok(Self {
            stream,
            read_buf: String::new(),
            write_buf: Vec::new(),
            disconnected: false,
        })
    }

    pub fn send(&mut self, msg: &NetMsg) {
        if self.disconnected {
            return;
        }
        self.write_buf.extend_from_slice(msg.encode().as_bytes());
        self.flush();
    }

    pub fn flush(&mut self) {
        while !self.write_buf.is_empty() {
            match self.stream.write(&self.write_buf) {
                Ok(0) => {
                    self.disconnected = true;
                    break;
                }
                Ok(n) => {
                    self.write_buf.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.disconnected = true;
                    break;
                }
            }
        }
    }

    pub fn poll(&mut self) -> Vec<NetMsg> {
        let mut messages = Vec::new();
        if self.disconnected {
            return messages;
        }
        let mut buf = [0u8; 4096];
        loop {
            match self.stream.read(&mut buf) {
                Ok(0) => {
                    self.disconnected = true;
                    break;
                }
                Ok(n) => {
                    self.read_buf.push_str(&String::from_utf8_lossy(&buf[..n]));
                    while let Some(pos) = self.read_buf.find('\n') {
                        let line = self.read_buf[..pos].trim().to_string();
                        self.read_buf.drain(..=pos);
                        if let Some(msg) = NetMsg::parse(&line) {
                            messages.push(msg);
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.disconnected = true;
                    break;
                }
            }
        }
        self.flush();
        messages
    }

    pub fn is_disconnected(&self) -> bool {
        self.disconnected
    }

    pub fn close(&mut self) {
        if !self.disconnected {
            self.send(&NetMsg::Quit);
            self.flush();
        }
        self.disconnected = true;
    }
}

pub const DISCOVERY_PORT: u16 = 7778;
const DISCOVERY_REQUEST: &[u8] = b"MSWEEP_DISCOVER 1\n";
const HOST_TTL: Duration = Duration::from_secs(6);
const REQUEST_INTERVAL: Duration = Duration::from_secs(1);
const SWEEP_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanInfo {
    pub ip: Ipv4Addr,
    pub broadcast: Ipv4Addr,
    pub netmask: Ipv4Addr,
}

/// Адрес реальной LAN-сети: исключает loopback, link-local,
/// TUN-диапазон 198.18.0.0/15 (Clash/mihomo) и CGNAT/Tailscale 100.64.0.0/10.
pub fn is_usable_lan_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_link_local()
        && !ip.is_broadcast()
        && !ip.is_multicast()
        && !(octets[0] == 198 && (octets[1] == 18 || octets[1] == 19))
        && !(octets[0] == 100 && (64..=127).contains(&octets[1]))
}

fn is_virtual_iface_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let has_marker = [
        "mihomo",
        "clash",
        "tailscale",
        "vethernet",
        "wsl",
        "hyper-v",
        "virtualbox",
        "vmware",
        "docker",
        "zerotier",
        "loopback",
        "sing-box",
        "v2ray",
        "nekoray",
        "wireguard",
        "utun",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    has_marker || lower.starts_with("tun") || lower.starts_with("tap") || lower.starts_with("wg")
}

fn iface_score(ip: Ipv4Addr) -> u8 {
    let o = ip.octets();
    if o[0] == 192 && o[1] == 168 {
        3
    } else if o[0] == 10 {
        2
    } else if o[0] == 172 && (16..=31).contains(&o[1]) {
        1
    } else {
        0
    }
}

pub fn broadcast_for(ip: Ipv4Addr, netmask: Ipv4Addr) -> Option<Ipv4Addr> {
    let mask = u32::from(netmask);
    if mask == 0 || mask == u32::MAX {
        return None;
    }
    let bc = Ipv4Addr::from((u32::from(ip) & mask) | !mask);
    if bc == ip || bc == Ipv4Addr::BROADCAST {
        return None;
    }
    Some(bc)
}

/// Адреса для unicast-обхода своей подсети (не больше 254 хостов).
pub fn sweep_targets(info: &LanInfo) -> Vec<Ipv4Addr> {
    let ip = u32::from(info.ip);
    let mask = u32::from(info.netmask);
    let prefix = mask.count_ones();
    let (first, last) = if (24..=30).contains(&prefix) {
        let network = ip & mask;
        let broadcast = network | !mask;
        (network + 1, broadcast - 1)
    } else {
        let base = ip & 0xFFFF_FF00;
        (base + 1, base + 254)
    };
    let mut out = Vec::new();
    let mut cur = first;
    while cur <= last && out.len() < 254 {
        let addr = Ipv4Addr::from(cur);
        if addr != info.ip && is_usable_lan_ipv4(addr) {
            out.push(addr);
        }
        cur = cur.saturating_add(1);
    }
    out
}

fn detect_lan_by_probe() -> Option<Ipv4Addr> {
    for target in [
        "192.168.0.1:80",
        "192.168.1.1:80",
        "192.168.1.254:80",
        "192.168.0.254:80",
        "10.0.0.1:80",
        "10.0.1.1:80",
        "172.16.0.1:80",
        "8.8.8.8:80",
    ] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    if let IpAddr::V4(v4) = addr.ip() {
                        if is_usable_lan_ipv4(v4) {
                            return Some(v4);
                        }
                    }
                }
            }
        }
    }
    None
}

pub fn detect_lan() -> Option<LanInfo> {
    let mut best: Option<(u8, LanInfo)> = None;
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if is_virtual_iface_name(&iface.name) || !iface.is_oper_up() {
                continue;
            }
            let if_addrs::IfAddr::V4(v4) = iface.addr else {
                continue;
            };
            if !is_usable_lan_ipv4(v4.ip) {
                continue;
            }
            let Some(broadcast) = broadcast_for(v4.ip, v4.netmask) else {
                continue;
            };
            let score = iface_score(v4.ip);
            let info = LanInfo {
                ip: v4.ip,
                broadcast,
                netmask: v4.netmask,
            };
            if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                best = Some((score, info));
            }
        }
    }
    if let Some((_, info)) = best {
        return Some(info);
    }
    detect_lan_by_probe().map(|ip| {
        let netmask = Ipv4Addr::new(255, 255, 255, 0);
        LanInfo {
            ip,
            broadcast: broadcast_for(ip, netmask).unwrap_or(Ipv4Addr::BROADCAST),
            netmask,
        }
    })
}

pub fn detect_lan_ip() -> Option<IpAddr> {
    detect_lan().map(|info| IpAddr::V4(info.ip))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostBeacon {
    pub port: u16,
    pub name: String,
}

pub fn local_hostname() -> String {
    let non_empty = |value: String| {
        let trimmed = value.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    };
    let raw = std::env::var("COMPUTERNAME")
        .ok()
        .and_then(non_empty)
        .or_else(|| std::env::var("HOSTNAME").ok().and_then(non_empty))
        .or_else(|| {
            fs::read_to_string("/proc/sys/kernel/hostname")
                .ok()
                .and_then(non_empty)
        })
        .or_else(|| fs::read_to_string("/etc/hostname").ok().and_then(non_empty))
        .unwrap_or_default();
    sanitize_host_name(&raw)
}

fn sanitize_host_name(raw: &str) -> String {
    let first_line = raw.lines().next().unwrap_or_default();
    let clean: String = first_line
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(40)
        .collect();
    if clean.is_empty() {
        "host".to_string()
    } else {
        clean
    }
}

pub fn encode_discover_request() -> &'static [u8] {
    DISCOVERY_REQUEST
}

pub fn is_discover_request(data: &[u8]) -> bool {
    std::str::from_utf8(data)
        .map(|s| s.trim() == "MSWEEP_DISCOVER 1")
        .unwrap_or(false)
}

pub fn encode_host_beacon(port: u16, name: &str) -> String {
    format!("MSWEEP_HOST 1 {port} {}\n", sanitize_host_name(name))
}

pub fn parse_host_beacon(data: &[u8]) -> Option<HostBeacon> {
    let line = std::str::from_utf8(data).ok()?.trim();
    let rest = line.strip_prefix("MSWEEP_HOST 1 ")?;
    let (port_text, name_text) = rest.split_once(' ')?;
    let port: u16 = port_text.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(HostBeacon {
        port,
        name: sanitize_host_name(name_text),
    })
}

/// UDP-слушатель лобби: отвечает unicast-ом на запросы поиска.
pub struct HostDiscovery {
    socket: UdpSocket,
    tcp_port: u16,
    name: String,
}

impl HostDiscovery {
    pub fn new(tcp_port: u16) -> io::Result<Self> {
        let socket = UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT))?;
        Self::from_socket(socket, tcp_port, local_hostname())
    }

    pub fn from_socket(socket: UdpSocket, tcp_port: u16, name: String) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            tcp_port,
            name: sanitize_host_name(&name),
        })
    }

    pub fn poll(&self) -> usize {
        let mut answered = 0;
        let mut buf = [0u8; 512];
        loop {
            match self.socket.recv_from(&mut buf) {
                Ok((n, src)) => {
                    if is_discover_request(&buf[..n]) {
                        let reply = encode_host_beacon(self.tcp_port, &self.name);
                        if self.socket.send_to(reply.as_bytes(), src).is_ok() {
                            answered += 1;
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        answered
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredHost {
    pub addr: SocketAddr,
    pub name: String,
    pub last_seen: Instant,
}

pub struct DiscoveryClient {
    socket: UdpSocket,
    broadcast_targets: Vec<SocketAddr>,
    sweep_targets: Vec<SocketAddr>,
    hosts: Vec<DiscoveredHost>,
    last_request: Option<Instant>,
    last_sweep: Option<Instant>,
}

impl DiscoveryClient {
    pub fn new() -> io::Result<Self> {
        let socket = UdpSocket::bind(("0.0.0.0", 0))?;
        let mut broadcast_targets = Vec::new();
        let mut sweep_addrs = Vec::new();
        if let Some(lan) = detect_lan() {
            broadcast_targets.push(SocketAddrV4::new(lan.broadcast, DISCOVERY_PORT).into());
            for ip in sweep_targets(&lan) {
                sweep_addrs.push(SocketAddrV4::new(ip, DISCOVERY_PORT).into());
            }
        }
        broadcast_targets.push(SocketAddr::from(([255, 255, 255, 255], DISCOVERY_PORT)));
        broadcast_targets.push(SocketAddr::from(([127, 0, 0, 1], DISCOVERY_PORT)));
        Self::build(socket, broadcast_targets, sweep_addrs)
    }

    #[cfg(test)]
    pub fn from_socket(socket: UdpSocket, targets: Vec<SocketAddr>) -> io::Result<Self> {
        Self::build(socket, targets, Vec::new())
    }

    fn build(
        socket: UdpSocket,
        broadcast_targets: Vec<SocketAddr>,
        sweep_targets: Vec<SocketAddr>,
    ) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        let _ = socket.set_broadcast(true);
        Ok(Self {
            socket,
            broadcast_targets,
            sweep_targets,
            hosts: Vec::new(),
            last_request: None,
            last_sweep: None,
        })
    }

    pub fn hosts(&self) -> &[DiscoveredHost] {
        &self.hosts
    }

    /// Обрабатывает ответы и по таймеру шлёт запросы.
    /// Возвращает true, если список хостов изменился.
    pub fn tick(&mut self, now: Instant) -> bool {
        let mut changed = self.receive(now);
        if self.prune(now) {
            changed = true;
        }
        let request_due = self
            .last_request
            .map(|t| now.saturating_duration_since(t) >= REQUEST_INTERVAL)
            .unwrap_or(true);
        if request_due {
            self.last_request = Some(now);
            for target in &self.broadcast_targets {
                let _ = self.socket.send_to(encode_discover_request(), target);
            }
        }
        let sweep_due = self
            .last_sweep
            .map(|t| now.saturating_duration_since(t) >= SWEEP_INTERVAL)
            .unwrap_or(true);
        if sweep_due && !self.sweep_targets.is_empty() {
            self.last_sweep = Some(now);
            for target in &self.sweep_targets {
                let _ = self.socket.send_to(encode_discover_request(), target);
            }
        }
        changed
    }

    fn receive(&mut self, now: Instant) -> bool {
        let mut changed = false;
        let mut buf = [0u8; 512];
        loop {
            match self.socket.recv_from(&mut buf) {
                Ok((n, src)) => {
                    let Some(beacon) = parse_host_beacon(&buf[..n]) else {
                        continue;
                    };
                    let addr = SocketAddr::new(src.ip(), beacon.port);
                    if let Some(host) = self.hosts.iter_mut().find(|h| h.addr == addr) {
                        host.last_seen = now;
                        if host.name != beacon.name {
                            host.name = beacon.name;
                            changed = true;
                        }
                    } else {
                        self.hosts.push(DiscoveredHost {
                            addr,
                            name: beacon.name,
                            last_seen: now,
                        });
                        self.hosts.sort_by_key(|h| h.addr);
                        changed = true;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        changed
    }

    fn prune(&mut self, now: Instant) -> bool {
        let before = self.hosts.len();
        self.hosts
            .retain(|h| now.saturating_duration_since(h.last_seen) <= HOST_TTL);
        self.hosts.len() != before
    }
}

pub fn parse_join_addr(input: &str) -> Result<SocketAddr, String> {
    let trimmed = input.trim();
    let text = if trimmed.is_empty() {
        "127.0.0.1:7777".to_string()
    } else if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("{trimmed}:7777")
    };
    text.parse::<SocketAddr>()
        .or_else(|_| {
            use std::net::ToSocketAddrs;
            text.to_socket_addrs()
                .ok()
                .and_then(|mut it| it.next())
                .ok_or(())
        })
        .map_err(|_| format!("неверный адрес: {text}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_roundtrip_all_messages() {
        let messages = vec![
            NetMsg::Start(MatchConfig {
                seed: 123456789,
                mode: NetMode::Coop,
                infinite: false,
                width: 24,
                height: 16,
                density: 20,
                hard_mode: true,
                time_limit: 60,
            }),
            NetMsg::Progress {
                opened: 138,
                total: 216,
            },
            NetMsg::DuelWin,
            NetMsg::DuelLose { x: -3, y: 7 },
            NetMsg::ReqReveal { x: 1, y: 2 },
            NetMsg::ReqSetFlag { x: 3, y: 4 },
            NetMsg::ReqChord { x: 5, y: 6 },
            NetMsg::SafeZone { x: -1, y: 0 },
            NetMsg::Reveal { x: 8, y: 9 },
            NetMsg::SetFlag {
                x: 2,
                y: 3,
                flag: true,
            },
            NetMsg::SetFlag {
                x: 2,
                y: 3,
                flag: false,
            },
            NetMsg::Chord { x: 10, y: 11 },
            NetMsg::Explode {
                by_host: false,
                x: -7,
                y: 14,
            },
            NetMsg::Timeout,
            NetMsg::Cursor { x: 12, y: 13 },
            NetMsg::Quit,
        ];
        for msg in messages {
            let encoded = msg.encode();
            assert!(encoded.ends_with('\n'));
            assert_eq!(NetMsg::parse(encoded.trim()), Some(msg));
        }
    }

    #[test]
    fn parse_join_address_defaults_and_port() {
        assert_eq!(
            parse_join_addr("").unwrap(),
            "127.0.0.1:7777".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            parse_join_addr("127.0.0.1").unwrap(),
            "127.0.0.1:7777".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            parse_join_addr("192.168.1.5:9000").unwrap(),
            "192.168.1.5:9000".parse::<SocketAddr>().unwrap()
        );
        assert!(parse_join_addr("not an addr").is_err());
    }

    #[test]
    fn invalid_protocol_lines_are_rejected() {
        assert_eq!(NetMsg::parse(""), None);
        assert_eq!(NetMsg::parse("NOPE 1 2"), None);
        assert_eq!(NetMsg::parse("REVEAL x 2"), None);
        assert_eq!(NetMsg::parse("SET_FLAG 1 2 maybe"), None);
    }

    #[test]
    fn lan_helpers_filter_virtual_and_tun_addresses() {
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(127, 0, 0, 1)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(169, 254, 1, 10)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(198, 18, 0, 1)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(198, 19, 5, 5)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(100, 64, 10, 1)));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(100, 95, 95, 99)));
        assert!(is_usable_lan_ipv4(Ipv4Addr::new(192, 168, 0, 192)));
        assert!(is_usable_lan_ipv4(Ipv4Addr::new(10, 1, 2, 3)));
        assert!(is_virtual_iface_name("mihomo"));
        assert!(is_virtual_iface_name("vEthernet (WSL (Hyper-V firewall))"));
        assert!(is_virtual_iface_name("Tailscale"));
        assert!(is_virtual_iface_name("tun0"));
        assert!(!is_virtual_iface_name("Ethernet"));
        assert!(!is_virtual_iface_name("wlp2s0"));
        assert!(!is_virtual_iface_name("Wi-Fi"));
    }

    #[test]
    fn broadcast_and_sweep_use_real_netmask() {
        assert_eq!(
            broadcast_for(
                Ipv4Addr::new(192, 168, 0, 192),
                Ipv4Addr::new(255, 255, 255, 0)
            ),
            Some(Ipv4Addr::new(192, 168, 0, 255))
        );
        assert_eq!(
            broadcast_for(Ipv4Addr::new(10, 0, 5, 7), Ipv4Addr::new(255, 255, 0, 0)),
            Some(Ipv4Addr::new(10, 0, 255, 255))
        );
        assert_eq!(
            broadcast_for(
                Ipv4Addr::new(192, 168, 0, 192),
                Ipv4Addr::new(255, 255, 255, 255)
            ),
            None
        );

        let lan = LanInfo {
            ip: Ipv4Addr::new(192, 168, 0, 192),
            broadcast: Ipv4Addr::new(192, 168, 0, 255),
            netmask: Ipv4Addr::new(255, 255, 255, 0),
        };
        let targets = sweep_targets(&lan);
        assert_eq!(targets.len(), 253);
        assert!(!targets.contains(&lan.ip));
        assert!(targets.contains(&Ipv4Addr::new(192, 168, 0, 158)));
        assert!(!targets.contains(&lan.broadcast));

        // Для большой подсети обход ограничен своей /24.
        let wide = LanInfo {
            ip: Ipv4Addr::new(10, 20, 30, 40),
            broadcast: Ipv4Addr::new(10, 20, 255, 255),
            netmask: Ipv4Addr::new(255, 255, 0, 0),
        };
        let wide_targets = sweep_targets(&wide);
        assert_eq!(wide_targets.len(), 253);
        assert!(wide_targets
            .iter()
            .all(|ip| ip.octets()[..3] == [10, 20, 30]));
    }

    #[test]
    fn discovery_packets_roundtrip_and_reject_garbage() {
        assert!(is_discover_request(encode_discover_request()));
        assert!(!is_discover_request(b"NOPE\n"));
        assert!(!is_discover_request(&[0xff, 0xfe]));

        let encoded = encode_host_beacon(7777, "home-pc");
        assert_eq!(encoded, "MSWEEP_HOST 1 7777 home-pc\n");
        assert_eq!(
            parse_host_beacon(encoded.as_bytes()),
            Some(HostBeacon {
                port: 7777,
                name: "home-pc".to_string(),
            })
        );
        assert_eq!(parse_host_beacon(b"MSWEEP_HOST 1 0 zero\n"), None);
        assert_eq!(parse_host_beacon(b"MSWEEP_HOST 1 nope bad\n"), None);
        assert_eq!(parse_host_beacon(b"junk"), None);
        assert_eq!(
            parse_host_beacon(&encode_host_beacon(9000, "  ").into_bytes()),
            Some(HostBeacon {
                port: 9000,
                name: "host".to_string(),
            })
        );
    }

    #[test]
    fn host_and_client_discover_each_other_over_loopback() {
        let host_socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let host_addr = host_socket.local_addr().unwrap();
        let host = HostDiscovery::from_socket(host_socket, 7777, "test-box".to_string()).unwrap();
        let client_socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut client = DiscoveryClient::from_socket(client_socket, vec![host_addr]).unwrap();

        let start = Instant::now();
        let mut found = Vec::new();
        for _ in 0..100 {
            client.tick(start);
            host.poll();
            std::thread::sleep(Duration::from_millis(5));
            client.tick(Instant::now());
            found = client.hosts().to_vec();
            if !found.is_empty() {
                break;
            }
        }
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "test-box");
        assert_eq!(found[0].addr.port(), 7777);
        assert_eq!(found[0].addr.ip(), IpAddr::from([127, 0, 0, 1]));

        // Если хост перестал отвечать, запись протухает и список очищается.
        let later = Instant::now() + Duration::from_secs(7);
        assert!(client.tick(later));
        assert!(client.hosts().is_empty());
    }
}
