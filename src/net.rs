// src/net.rs
use std::{
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream, UdpSocket},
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

pub fn detect_lan_ip() -> Option<IpAddr> {
    for target in ["8.8.8.8:80", "10.0.0.1:80", "192.168.1.1:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    let ip = addr.ip();
                    if !ip.is_unspecified() && !ip.is_loopback() {
                        return Some(ip);
                    }
                }
            }
        }
    }
    None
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
}
