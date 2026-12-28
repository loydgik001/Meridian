use crate::Transport;
use serde::{
    Deserialize, Serialize,
    de::{DeserializeOwned, Error},
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Manifest-only declarations. The session and the plugin receive a concrete
/// capability set, never the rules that were used to select it.
#[derive(Default, Serialize)]
pub struct Conditional<T> {
    #[serde(flatten)]
    pub base: T,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<Override<T>>,
}

#[derive(Serialize)]
pub struct Override<T> {
    pub when: BTreeMap<String, String>,
    #[serde(flatten)]
    fields: Map<String, Value>,
    #[serde(skip)]
    pub value: T,
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Conditional<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Rule {
            when: BTreeMap<String, String>,
            #[serde(flatten)]
            fields: Map<String, Value>,
        }
        #[derive(Deserialize)]
        struct Declaration {
            #[serde(default)]
            overrides: Vec<Rule>,
            #[serde(flatten)]
            fields: Map<String, Value>,
        }
        let raw = Declaration::deserialize(deserializer)?;
        let mut overrides = Vec::new();
        for Rule { when, fields } in raw.overrides {
            if when.is_empty() || fields.is_empty() {
                return Err(D::Error::custom("empty capability override"));
            }
            let mut merged = raw.fields.clone();
            merged.extend(fields.clone());
            let value = serde_json::from_value(Value::Object(merged)).map_err(D::Error::custom)?;
            overrides.push(Override {
                when,
                fields,
                value,
            });
        }
        let base = serde_json::from_value(Value::Object(raw.fields)).map_err(D::Error::custom)?;
        Ok(Self { base, overrides })
    }
}

impl<T> Conditional<T> {
    pub fn variants(&self) -> impl Iterator<Item = &T> {
        std::iter::once(&self.base).chain(self.overrides.iter().map(|rule| &rule.value))
    }

    pub fn resolve<'a>(&self, get: impl Fn(&str) -> Option<&'a str>) -> T
    where
        T: Copy,
    {
        self.overrides
            .iter()
            .find(|rule| {
                rule.when
                    .iter()
                    .all(|(key, expected)| get(key) == Some(expected.as_str()))
            })
            .map_or(self.base, |rule| rule.value)
    }
}

impl<T> std::ops::Deref for Conditional<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.base
    }
}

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
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub latency: bool,
    pub moderation: bool,
    pub chat: bool,
    pub password: bool,
}

pub const MAX_PORTS: usize = 128;

#[derive(Default, Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PortSelection {
    #[default]
    Deferred,
    Required,
    Fixed,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Forwarding {
    pub implementation: Implementation,
    pub tcp: bool,
    pub udp: bool,
    pub approval: bool,
    pub remapping: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub extra_ports: bool,
    #[serde(skip_serializing_if = "PortSelection::deferred")]
    pub port_selection: PortSelection,
    #[serde(skip_serializing_if = "default_limit")]
    pub max_ports: usize,
}

fn default_limit(limit: &usize) -> bool {
    *limit == MAX_PORTS
}

impl PortSelection {
    fn deferred(&self) -> bool {
        *self == Self::Deferred
    }
}

impl Default for Forwarding {
    fn default() -> Self {
        Self {
            implementation: Implementation::Plugin,
            tcp: false,
            udp: false,
            approval: false,
            remapping: false,
            extra_ports: false,
            port_selection: PortSelection::Deferred,
            max_ports: MAX_PORTS,
        }
    }
}

impl Forwarding {
    /// A fixed primary service may offer a separate negotiated SDK channel.
    pub fn editable(self) -> Self {
        if self.extra_ports {
            Self {
                implementation: Implementation::Core,
                tcp: true,
                udp: true,
                approval: true,
                remapping: true,
                ..Self::default()
            }
        } else {
            self
        }
    }

    pub fn check_count(&self, count: usize) -> crate::Result<()> {
        if count > self.max_ports {
            return Err("portsLimit");
        }
        if count == 0 && self.port_selection != PortSelection::Deferred {
            return Err("portsRequired");
        }
        Ok(())
    }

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
    RoomProtocol,
    RoomName,
    RoomPassword,
}
