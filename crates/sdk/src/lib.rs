//! Common wire types and lifecycle for native multiplayer plugins.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::{self, BufRead, Read},
};
use tokio::sync::{mpsc, oneshot};

mod provider;
pub use provider::*;
pub mod capabilities;
#[cfg(feature = "forwarding")]
pub mod forwarding;
#[cfg(feature = "lan")]
pub mod lan;
pub mod latency;
#[cfg(feature = "room")]
pub mod room;

pub enum Packet {
    Reliable(Vec<u8>),
    Datagram(Vec<u8>),
}

/// One authenticated peer. Only the adapter knows how the packets travel.
pub struct Link {
    pub tx: mpsc::Sender<Packet>,
    pub rx: mpsc::Receiver<Vec<u8>>,
}

impl Link {
    pub fn channel(capacity: usize) -> (Self, mpsc::Sender<Vec<u8>>, mpsc::Receiver<Packet>) {
        let (tx, outgoing) = mpsc::channel(capacity);
        let (incoming, rx) = mpsc::channel(capacity);
        (Self { tx, rx }, incoming, outgoing)
    }
}

pub enum Room {
    Host {
        code: String,
        incoming: mpsc::Receiver<Link>,
        ports: tokio::sync::watch::Receiver<Vec<Backend>>,
    },
    Guest(Link),
}

pub type Result<T> = std::result::Result<T, &'static str>;
pub const PROTOCOL: u8 = 1;
pub const MAX_LINE: u64 = 65536;
/// The IPC roster limit also applies to rooms using their own wire protocol.
pub const MAX_MEMBERS: usize = 256;

pub fn valid_rgba(rgba: &str) -> bool {
    rgba.len() == 8192 && rgba.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Host,
    Join,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub protocol: u8,
    pub plugin: String,
    pub role: Role,
    #[serde(default)]
    pub ports: Vec<Backend>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lan: bool,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub purposes: HashMap<capabilities::Purpose, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<capabilities::RoomCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarding: Option<capabilities::Forwarding>,
    pub config: HashMap<String, String>,
}

impl Request {
    pub fn purpose(&self, purpose: capabilities::Purpose) -> Option<&str> {
        self.purposes.get(&purpose).map(String::as_str)
    }

    pub fn value(&self, key: &str) -> Result<&str> {
        self.config
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
            .ok_or("config")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "lowercase", deny_unknown_fields)]
pub enum Command {
    Probe {
        id: String,
        token: u64,
    },
    Chat {
        text: String,
    },
    Friends,
    Invite {
        id: String,
    },
    Kick {
        id: String,
    },
    Ban {
        id: String,
    },
    Unban {
        id: String,
    },
    Ports {
        ports: Vec<Backend>,
    },
    Configure {
        config: HashMap<String, String>,
    },
    Bind {
        endpoint: Endpoint,
        local: Option<std::num::NonZeroU16>,
    },
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub endpoint: Endpoint,
    pub local: Option<std::num::NonZeroU16>,
    pub failed: bool,
    #[serde(default)]
    pub declined: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relay {
    pub id: String,
    pub name: String,
    pub ping: Option<u32>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Friend {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online: Option<bool>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Member {
    pub id: String,
    pub name: String,
    pub host: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_self: bool,
    /// The local endpoint can measure a round trip to this member.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_probe: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_chat: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub anonymous: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LinkRoute {
    Direct,
    Relay,
    ViaHost,
}

/// A snapshot from the local transport. Missing measurements clear earlier values.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LinkInfo {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<LinkRoute>,
    /// Round-trip time in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ping: Option<u32>,
    /// Percentage of packets delivered to this machine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_quality: Option<u8>,
    /// Percentage of packets delivered to the peer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_quality: Option<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BannedMember {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lobby {
    pub id: String,
    pub name: String,
    pub host: String,
    pub code: String,
    pub count: u16,
    pub limit: u16,
    pub locked: bool,
    pub friend: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase", deny_unknown_fields)]
pub enum Event {
    Features {
        chat: bool,
        latency: bool,
        moderation: bool,
        #[serde(default, rename = "extraPorts")]
        extra_ports: bool,
    },
    Details {
        description: String,
        game: Option<String>,
    },
    Availability {
        friends: bool,
    },
    Relays {
        items: Vec<Relay>,
    },
    Configured {
        error: Option<String>,
    },
    Avatar {
        id: String,
        rgba: String,
    },
    Offers {
        items: Vec<Offer>,
    },
    Rooms {
        items: Vec<Lobby>,
    },
    Room {
        name: String,
        limit: u16,
    },
    Members {
        items: Vec<Member>,
    },
    Link(LinkInfo),
    Latency {
        id: String,
        token: u64,
        ms: u32,
    },
    Bans {
        items: Vec<BannedMember>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        more: bool,
    },
    Chat {
        name: String,
        text: String,
    },
    Account(Identity),
    Authorize {
        url: String,
    },
    Ready {
        code: Option<String>,
        address: String,
    },
    Lan {
        local: std::net::Ipv4Addr,
        peers: Vec<std::net::Ipv4Addr>,
    },
    Peers {
        count: u16,
    },
    Bindings {
        ports: Vec<Endpoint>,
    },
    Friends {
        items: Vec<Friend>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        more: bool,
    },
    Invited {
        id: String,
        sent: bool,
    },
    Error {
        code: String,
    },
}

pub fn emit(event: Event) {
    println!("{}", serde_json::to_string(&event).unwrap());
}

pub fn ready(code: Option<&str>, address: &str) {
    emit(Event::Ready {
        code: code.map(str::to_owned),
        address: address.into(),
    });
}

pub fn peers(count: usize) {
    emit(Event::Peers {
        count: count as u16,
    });
}

pub fn read_line() -> Result<Option<String>> {
    let mut line = String::new();
    let n = io::stdin()
        .lock()
        .take(MAX_LINE + 1)
        .read_line(&mut line)
        .map_err(|_| "protocol")?;
    if n == 0 {
        return Ok(None);
    }
    if n > MAX_LINE as usize || !line.ends_with('\n') {
        return Err("protocol");
    }
    Ok(Some(line))
}

pub type Commands = mpsc::Receiver<Command>;

fn read_commands(commands: mpsc::Sender<Command>) -> Result<()> {
    while let Some(line) = read_line()? {
        let command = serde_json::from_str(&line).map_err(|_| "protocol")?;
        if let Command::Ports { ports } = &command {
            Backend::validate(ports)?;
        }
        if commands.blocking_send(command).is_err() {
            break;
        }
    }
    Ok(())
}

async fn session<F: Future<Output = Result<()>>>(
    start: impl FnOnce(Request, Commands) -> F,
) -> Result<()> {
    let line = read_line()?.ok_or("protocol")?;
    let request: Request = serde_json::from_str(&line).map_err(|_| "protocol")?;
    if request.protocol != PROTOCOL {
        return Err("protocol");
    }
    Backend::validate(&request.ports)?;
    let (commands, rx) = mpsc::channel(8);
    let (stop, stopped) = oneshot::channel();
    // The OS closes stdin when the supervisor exits, even during a pending connection.
    std::thread::spawn(move || {
        let _ = stop.send(read_commands(commands));
    });
    tokio::select! {
        biased;
        result=stopped=>result.unwrap_or(Err("runtime")),
        result=start(request,rx)=>result,
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Tcp,
    Udp,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub protocol: Transport,
    pub port: std::num::NonZeroU16,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct Backend {
    pub protocol: Transport,
    pub address: String,
    pub port: std::num::NonZeroU16,
    pub exposed: std::num::NonZeroU16,
}

impl Backend {
    pub fn validate(ports: &[Self]) -> Result<()> {
        if ports.len() > capabilities::MAX_PORTS {
            return Err("ports");
        }
        let mut endpoints = std::collections::HashSet::new();
        for rule in ports {
            let ip = rule
                .address
                .parse::<std::net::Ipv4Addr>()
                .map_err(|_| "address")?;
            if !(ip.is_loopback() || ip.is_private() || ip.is_link_local()) {
                return Err("address");
            }
            if !endpoints.insert(rule.endpoint()) {
                return Err("duplicate");
            }
        }
        Ok(())
    }

    pub fn endpoint(&self) -> Endpoint {
        Endpoint {
            protocol: self.protocol,
            port: self.exposed,
        }
    }
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let protocol = match self.protocol {
            Transport::Tcp => "tcp",
            Transport::Udp => "udp",
        };
        write!(f, "{protocol}/{}", self.port)
    }
}
