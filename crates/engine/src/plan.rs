use crate::listeners::{self, Process};
use multiplayer_sdk::{Backend, Result, Transport, capabilities::Forwarding};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub manual: Vec<Backend>,
    pub track: Vec<String>,
    // The selected game's executable belongs to this session, not to the plugin profile.
    #[serde(default, skip_serializing, rename = "gameTrack")]
    pub game_track: Option<String>,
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
    pub fn new(
        mut plan: Plan,
        core: &crate::settings::Core,
        forwarding: Forwarding,
    ) -> Result<Self> {
        plan.track.extend(plan.game_track);
        if plan.manual.len() > forwarding.max_ports {
            return Err("portsLimit");
        }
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
            track: plan.track.into_iter().map(|s| path_key(&s)).collect(),
            exclude: exclusions(&plan.exclude)?,
            tcp: exclusions(&core.exclude_tcp)?,
            udp: exclusions(&core.exclude_udp)?,
        })
    }

    pub fn tracking(&self) -> bool {
        !self.track.is_empty()
    }

    pub fn resolve(&self, primary: &[Backend]) -> Result<Vec<Backend>> {
        if self.manual.iter().any(|port| overlaps(primary, port)) {
            return Err("primaryConflict");
        }
        let ports = if self.tracking() {
            self.merge(listeners::snapshot()?, primary)
        } else {
            self.manual.clone()
        };
        self.forwarding.check_count(ports.len())?;
        Ok(ports)
    }

    fn merge(&self, processes: Vec<Process>, primary: &[Backend]) -> Vec<Backend> {
        let mut result = self.manual.clone();
        for owner in processes {
            if !self.track.contains(&path_key(&owner.path)) {
                continue;
            }
            for port in owner.ports {
                let filters = match port.protocol {
                    Transport::Tcp => &self.tcp,
                    Transport::Udp => &self.udp,
                };
                if !self.forwarding.supports(port.protocol)
                    || self
                        .exclude
                        .iter()
                        .chain(filters)
                        .any(|r| r.contains(&port.port.get()))
                {
                    continue;
                }
                if overlaps(primary, &port) || overlaps(&result, &port) {
                    continue;
                }
                result.push(port);
                if result.len() > self.forwarding.max_ports {
                    return result;
                }
            }
        }
        result.sort_by_key(|p| (p.exposed, p.protocol == Transport::Udp));
        result
    }
}

fn overlaps(ports: &[Backend], port: &Backend) -> bool {
    ports.iter().any(|p| {
        p.protocol == port.protocol
            && (p.exposed == port.exposed || (p.port == port.port && p.address == port.address))
    })
}

fn path_key(path: &str) -> String {
    path.replace('/', std::path::MAIN_SEPARATOR_STR)
        .to_lowercase()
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
    fn automatic_tracking_is_never_saved_in_a_profile_or_preset() {
        let plan: Plan = serde_json::from_str(r#"{"manual":[],"track":["C:/server.exe"],"gameTrack":"C:/games/game.exe","exclude":""}"#).unwrap();
        assert_eq!(plan.game_track.as_deref(), Some("C:/games/game.exe"));
        let restored: Plan = toml::from_str(&toml::to_string(&plan).unwrap()).unwrap();
        assert!(restored.game_track.is_none());
        assert_eq!(restored.track, ["C:/server.exe"]);
        assert!(
            serde_json::to_value(plan)
                .unwrap()
                .get("gameTrack")
                .is_none()
        );
    }
    #[test]
    fn follows_path_reopens_with_new_ports_and_keeps_explicit_remap() {
        let mut manual = port(1234);
        manual.exposed = 8888.try_into().unwrap();
        let selection = Selection::new(
            Plan {
                manual: vec![manual.clone()],
                track: vec![],
                game_track: Some("C:/Games/Game.exe".into()),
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
            selection.merge(vec![game("D:/game.exe", 9999)], &[]),
            vec![manual.clone()]
        );
        for n in [2200, 3300] {
            assert_eq!(
                selection.merge(vec![game(r"c:\games\game.exe", n)], &[]),
                vec![port(n), manual.clone()]
            );
        }
        assert_eq!(selection.merge(vec![], &[]), vec![manual]);
    }

    #[test]
    fn extra_plan_skips_the_primary_target_and_its_mapping_but_keeps_udp() {
        let mut primary = port(1234);
        primary.exposed = 8888.try_into().unwrap();
        let rules = Forwarding {
            tcp: true,
            udp: true,
            ..Default::default()
        };
        let mut selection = Selection::new(
            Plan {
                track: vec!["C:/game.exe".into()],
                ..Default::default()
            },
            &Default::default(),
            rules,
        )
        .unwrap();
        let mut server = game("C:/game.exe", 8888);
        let udp = Backend {
            protocol: Transport::Udp,
            ..port(1234)
        };
        server.ports.push(udp.clone());
        assert_eq!(
            selection.merge(vec![server], std::slice::from_ref(&primary)),
            vec![udp, port(9001)]
        );
        for duplicate in [port(1234), port(8888)] {
            selection.manual = vec![duplicate];
            assert_eq!(
                selection.resolve(std::slice::from_ref(&primary)),
                Err("primaryConflict")
            );
        }
    }
}
