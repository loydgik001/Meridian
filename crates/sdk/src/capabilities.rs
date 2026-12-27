use crate::Transport;
use serde::{Deserialize, Serialize};

#[derive(Default, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Implementation {
    Core,
    #[default]
    Plugin,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Capabilities {
    pub friends: bool,
    pub avatars: bool,
    pub lobby_browser: bool,
    pub relay_selection: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LanCapabilities {
    pub implementation: Implementation,
    pub default_mtu: Option<u16>,
    #[serde(default)]
    pub when: std::collections::BTreeMap<String, String>,
}

/// Parse a single adapter firewall rule, with an optional TCP or UDP qualifier.
pub fn lan_port_range(
    item: &str,
) -> crate::Result<(Option<Transport>, std::ops::RangeInclusive<u16>)> {
    let number = |s: &str| {
        let s = s.trim();
        if !s.bytes().all(|c| c.is_ascii_digit()) {
            return Err("lanPorts");
        }
        s.parse::<std::num::NonZeroU16>()
            .map(|v| v.get())
            .map_err(|_| "lanPorts")
    };
    let (protocol, range) = match item.split_once(':') {
        Some((p, r)) if p.trim().eq_ignore_ascii_case("tcp") => (Some(Transport::Tcp), r),
        Some((p, r)) if p.trim().eq_ignore_ascii_case("udp") => (Some(Transport::Udp), r),
        Some(_) => return Err("lanPorts"),
        None => (None, item),
    };
    let (first, last) = range.split_once('-').unwrap_or((range, range));
    let (first, last) = (number(first)?, number(last)?);
    if first > last {
        return Err("lanPorts");
    }
    Ok((protocol, first..=last))
}

#[derive(Default, Clone, Copy, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoomCapabilities {
    pub implementation: Implementation,
    pub members: bool,
    pub moderation: bool,
    pub chat: bool,
    pub password: bool,
}

#[derive(Default, Clone, Copy, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Forwarding {
    pub implementation: Implementation,
    pub tcp: bool,
    pub udp: bool,
    pub approval: bool,
    pub remapping: bool,
}

impl Forwarding {
    pub fn enabled(&self) -> bool {
        self.tcp || self.udp
    }
    pub fn supports(&self, protocol: Transport) -> bool {
        match protocol {
            Transport::Tcp => self.tcp,
            Transport::Udp => self.udp,
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, Eq, PartialEq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    InviteCode,
    RoomName,
    RoomPassword,
}
