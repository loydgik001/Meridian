use crate::listeners::{self, Process};
use multiplayer_sdk::{Backend, Result, Transport, capabilities::Forwarding};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub manual: Vec<Backend>,
    pub track: Vec<String>,
    pub exclude: String,
}

fn range(value: &str) -> Result<std::ops::RangeInclusive<u16>> {
    let (a, b) = value.split_once('-').unwrap_or((value, value));
    let start = a.trim().parse::<u16>().map_err(|_| "ports")?;
    let end = b.trim().parse::<u16>().map_err(|_| "ports")?;
    if start == 0 || end < start {
        return Err("ports");
    }
    Ok(start..=end)
}

pub fn exclusions(value: &str) -> Result<Vec<std::ops::RangeInclusive<u16>>> {
    if value.len() > 4096 {
        return Err("ports");
    }
    value
        .split(',')
        .filter(|v| !v.trim().is_empty())
        .map(range)
        .collect()
}

pub struct Selection {
    forwarding: Forwarding,
    manual: Vec<Backend>,
    track: HashSet<String>,
    exclude: Vec<std::ops::RangeInclusive<u16>>,
    tcp: Vec<std::ops::RangeInclusive<u16>>,
    udp: Vec<std::ops::RangeInclusive<u16>>,
}

impl Selection {
    pub fn new(plan: Plan, core: &crate::settings::Core, forwarding: Forwarding) -> Result<Self> {
        Backend::validate(&plan.manual)?;
        if plan
            .manual
            .iter()
            .any(|rule| !forwarding.supports(rule.protocol))
            || plan.track.len() > 32
            || plan
                .track
                .iter()
                .any(|s| !Path::new(s).is_absolute() || !s.to_ascii_lowercase().ends_with(".exe"))
        {
            return Err("ports");
        }
        Ok(Self {
            forwarding,
            manual: plan.manual,
            track: plan.track.into_iter().map(|s| s.to_lowercase()).collect(),
            exclude: exclusions(&plan.exclude)?,
            tcp: exclusions(&core.exclude_tcp)?,
            udp: exclusions(&core.exclude_udp)?,
        })
    }

    pub fn tracking(&self) -> bool {
        !self.track.is_empty()
    }

    pub fn resolve(&self) -> Result<Vec<Backend>> {
        if self.tracking() {
            Ok(self.merge(listeners::snapshot()?))
        } else {
            Ok(self.manual.clone())
        }
    }

    fn merge(&self, processes: Vec<Process>) -> Vec<Backend> {
        let mut result = self.manual.clone();
        for owner in processes {
            if !self.track.contains(&owner.path.to_lowercase()) {
                continue;
            }
            for port in owner.ports {
                let filters = match port.protocol {
                    Transport::Tcp => &self.tcp,
                    Transport::Udp => &self.udp,
                };
                if !self.forwarding.supports(port.protocol)
                    || result.len() >= 128
                    || self
                        .exclude
                        .iter()
                        .chain(filters)
                        .any(|r| r.contains(&port.port.get()))
                {
                    continue;
                }
                if result.iter().any(|p| {
                    p.endpoint() == port.endpoint()
                        || (p.protocol, p.port, &p.address)
                            == (port.protocol, port.port, &port.address)
                }) {
                    continue;
                }
                result.push(port);
            }
        }
        result.sort_by_key(|p| (p.exposed, p.protocol == Transport::Udp));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn port(n: u16) -> Backend {
        Backend {
            address: "127.0.0.1".into(),
            protocol: Transport::Tcp,
            port: n.try_into().unwrap(),
            exposed: n.try_into().unwrap(),
        }
    }
    fn game(path: &str, n: u16) -> Process {
        Process {
            pid: 7,
            name: "game.exe".into(),
            path: path.into(),
            memory: 0,
            background: false,
            ports: vec![port(1234), port(n), port(9001)],
        }
    }
    #[test]
    fn follows_path_reopens_with_new_ports_and_keeps_explicit_remap() {
        let mut manual = port(1234);
        manual.exposed = 8888.try_into().unwrap();
        let selection = Selection::new(
            Plan {
                manual: vec![manual.clone()],
                track: vec!["C:/Games/Game.exe".into()],
                exclude: "9000-9010,7000".into(),
            },
            &Default::default(),
            Forwarding {
                tcp: true,
                remapping: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            selection.merge(vec![game("D:/game.exe", 9999)]),
            vec![manual.clone()]
        );
        for n in [2200, 3300] {
            assert_eq!(
                selection.merge(vec![game("c:/games/game.exe", n)]),
                vec![port(n), manual.clone()]
            );
        }
        assert_eq!(selection.merge(vec![]), vec![manual]);
    }
}
