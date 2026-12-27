use super::network::{MAX_MTU, parse_mtu};
use crate::{Request, Result, Transport};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const TCP_SYN: u8 = 0x02;
const TCP_RESET: u8 = 0x04;
const TCP_ACK: u8 = 0x10;
const MAX_REPLIES: usize = 4096;

#[derive(Clone, Copy)]
enum Destination {
    Member(u8),
    Broadcast,
    Multicast,
}

struct Segment {
    protocol: Transport,
    source: u16,
    destination: u16,
    tcp_flags: u8,
}

impl Segment {
    fn starts_connection(&self) -> bool {
        self.tcp_flags & (TCP_SYN | TCP_ACK) == TCP_SYN
    }
}

pub struct Frame {
    source: u8,
    destination: Destination,
    segment: Option<Segment>,
}

impl Frame {
    pub fn parse(data: &[u8], subnet: u8, assigned: Option<u8>) -> Option<Self> {
        if !(28..=usize::from(MAX_MTU)).contains(&data.len())
            || data[0] != 0x45
            || usize::from(u16::from_be_bytes([data[2], data[3]])) != data.len()
            || data[6] & 0x3f != 0
            || data[7] != 0
        {
            return None;
        }
        let source = data[15];
        if data[12..15] != [10, 214, subnet]
            || !(1..=254).contains(&source)
            || assigned.is_some_and(|id| id != source)
        {
            return None;
        }
        let destination = match data[16..20] {
            [10, 214, net, id @ 1..=254] if net == subnet => Destination::Member(id),
            [10, 214, net, 255] if net == subnet => Destination::Broadcast,
            [255, 255, 255, 255] => Destination::Broadcast,
            [224..=239, ..] => Destination::Multicast,
            _ => return None,
        };
        let segment = match data[9] {
            1 => None,
            6 | 17 => {
                let destination = u16::from_be_bytes([data[22], data[23]]);
                // Every hop enforces the system port exclusions before any local exceptions.
                if matches!(destination, 0..=1023 | 3389 | 5985 | 5986) {
                    return None;
                }
                let (protocol, tcp_flags) = if data[9] == 6 {
                    if data.len() < 40
                        || !(20..=data.len() - 20).contains(&(usize::from(data[32] >> 4) * 4))
                    {
                        return None;
                    }
                    (Transport::Tcp, data[33])
                } else {
                    if usize::from(u16::from_be_bytes([data[24], data[25]])) != data.len() - 20 {
                        return None;
                    }
                    (Transport::Udp, 0)
                };
                Some(Segment {
                    protocol,
                    source: u16::from_be_bytes([data[20], data[21]]),
                    destination,
                    tcp_flags,
                })
            }
            _ => return None,
        };
        Some(Self {
            source,
            destination,
            segment,
        })
    }

    pub fn targets(&self, member: u8) -> bool {
        self.source != member
            && match self.destination {
                Destination::Member(id) => id == member,
                Destination::Broadcast | Destination::Multicast => true,
            }
    }
}

fn toggle(request: &Request, key: &str) -> Result<bool> {
    request.value(key)?.parse().map_err(|_| "config")
}

// Expand the configured ranges once so checking a packet never scans a rules list.
struct Ports {
    tcp: Vec<bool>,
    udp: Vec<bool>,
}

impl Ports {
    fn read(request: &Request) -> Result<Self> {
        let enabled = toggle(request, "firewall")?;
        let allow_only = enabled && toggle(request, "allowOnly")?;
        let mut ports = Self {
            tcp: vec![!allow_only; 65536],
            udp: vec![!allow_only; 65536],
        };
        if !enabled {
            return Ok(ports);
        }
        if !allow_only {
            if toggle(request, "blockSharing")? {
                ports.tcp[2049] = false;
                ports.udp[2049] = false;
                ports.tcp[9100] = false;
            }
            if toggle(request, "blockRemote")? {
                ports.tcp[3283] = false;
                ports.tcp[5900..=5910].fill(false);
                ports.tcp[47001] = false;
            }
            if toggle(request, "blockNames")? {
                ports.tcp[5355] = false;
                ports.udp[5355] = false;
            }
            if toggle(request, "blockServices")? {
                for port in [
                    1433, 2375, 2376, 2869, 3306, 5357, 5358, 5432, 5984, 6379, 9042, 11211,
                ] {
                    ports.tcp[port] = false;
                }
                ports.tcp[9200..=9300].fill(false);
                ports.udp[1434] = false;
                ports.udp[11211] = false;
            }
            if let Ok(rules) = request.value("blockPorts") {
                ports.apply(rules, false)?;
            }
        }
        if let Ok(rules) = request.value("allowPorts") {
            ports.apply(rules, true)?;
        }
        Ok(ports)
    }

    fn apply(&mut self, rules: &str, allow: bool) -> Result<()> {
        for item in rules.split(',') {
            let (protocol, range) = crate::capabilities::lan_port_range(item)?;
            let first = usize::from(*range.start());
            let last = usize::from(*range.end());
            if protocol != Some(Transport::Udp) {
                self.tcp[first..=last].fill(allow);
            }
            if protocol != Some(Transport::Tcp) {
                self.udp[first..=last].fill(allow);
            }
        }
        Ok(())
    }

    fn allows(&self, protocol: Transport, port: u16) -> bool {
        match protocol {
            Transport::Tcp => self.tcp[usize::from(port)],
            Transport::Udp => self.udp[usize::from(port)],
        }
    }
}

#[derive(Clone, Copy, Hash, Eq, PartialEq)]
struct Reply {
    peer: u8,
    protocol: Transport,
    local: u16,
    remote: u16,
}

pub struct Policy {
    pub mtu: u16,
    pub subnet: Option<u8>,
    pub discovery: bool,
    broadcast: bool,
    multicast: bool,
    icmp: bool,
    ports: Ports,
    replies: HashMap<Reply, Instant>,
}

impl Policy {
    pub fn read(request: &Request) -> Result<Self> {
        let subnet = request
            .value("subnet")
            .ok()
            .map(str::parse)
            .transpose()
            .map_err(|_| "config")?;
        let broadcast = toggle(request, "broadcast")?;
        let multicast = toggle(request, "multicast")?;
        Ok(Self {
            mtu: parse_mtu(request.value("mtu")?)?,
            subnet,
            discovery: toggle(request, "discovery")? && (broadcast || multicast),
            broadcast,
            multicast,
            icmp: toggle(request, "icmp")?,
            ports: Ports::read(request)?,
            replies: HashMap::new(),
        })
    }

    pub fn allows(&self, frame: &Frame) -> bool {
        (self.icmp || frame.segment.is_some())
            && match frame.destination {
                Destination::Member(_) => true,
                Destination::Broadcast => self.broadcast,
                Destination::Multicast => self.multicast,
            }
    }

    pub fn sent(&mut self, frame: &Frame) {
        let Some(segment) = &frame.segment else {
            return;
        };
        if self.ports.allows(segment.protocol, segment.source) {
            return;
        }
        let peer = match frame.destination {
            Destination::Member(peer) => peer,
            _ if segment.protocol == Transport::Udp => 255,
            _ => return,
        };
        let reply = Reply {
            peer,
            protocol: segment.protocol,
            local: segment.source,
            remote: segment.destination,
        };
        let ttl = match segment.protocol {
            Transport::Tcp => {
                if segment.tcp_flags & TCP_RESET != 0 {
                    self.replies.remove(&reply);
                    return;
                }
                if !segment.starts_connection() && !self.replies.contains_key(&reply) {
                    return;
                }
                Duration::from_secs(300)
            }
            Transport::Udp => Duration::from_secs(60),
        };
        let now = Instant::now();
        if self.replies.len() >= MAX_REPLIES && !self.replies.contains_key(&reply) {
            self.replies.retain(|_, expires| *expires > now);
            if self.replies.len() >= MAX_REPLIES {
                return;
            }
        }
        self.replies.insert(reply, now + ttl);
    }

    pub fn receives(&self, frame: &Frame) -> bool {
        if !self.allows(frame) {
            return false;
        }
        let Some(segment) = &frame.segment else {
            return true;
        };
        if self.ports.allows(segment.protocol, segment.destination) {
            return true;
        }
        // A fresh TCP SYN or a group announcement is never a reply to a local request.
        if segment.starts_connection() || !matches!(frame.destination, Destination::Member(_)) {
            return false;
        }
        let now = Instant::now();
        let expected = |peer| {
            let reply = Reply {
                peer,
                protocol: segment.protocol,
                local: segment.destination,
                remote: segment.source,
            };
            self.replies
                .get(&reply)
                .is_some_and(|expires| *expires > now)
        };
        expected(frame.source) || (segment.protocol == Transport::Udp && expected(255))
    }

    pub fn disconnected(&mut self, id: u8) {
        self.replies.retain(|reply, _| reply.peer != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::tests::{request, udp};

    fn tcp(source: u8, target: u8, from: u16, to: u16, flags: u8) -> Frame {
        let mut bytes = [0u8; 40];
        bytes[..24].copy_from_slice(&udp(source, target, from, to)[..24]);
        bytes[3] = 40;
        bytes[9] = 6;
        bytes[32] = 0x50;
        bytes[33] = flags;
        Frame::parse(&bytes, 8, Some(source)).unwrap()
    }

    #[test]
    fn routes_only_assigned_sources_and_game_destinations() {
        let mut ip = udp(2, 3, 50000, 27015);
        let frame = Frame::parse(&ip, 8, Some(2)).unwrap();
        assert!(frame.targets(3));
        assert!(!frame.targets(4));
        assert!(Frame::parse(&ip, 8, Some(4)).is_none());
        assert!(Frame::parse(&ip, 9, None).is_none());
        ip[6] = 0x20;
        assert!(Frame::parse(&ip, 8, None).is_none());
        ip[6] = 0;
        ip[16..20].fill(255);
        let broadcast = Frame::parse(&ip, 8, Some(2)).unwrap();
        assert!(broadcast.targets(3) && broadcast.targets(4) && !broadcast.targets(2));
        for port in [445u16, 3389, 5985, 5986] {
            ip[22..24].copy_from_slice(&port.to_be_bytes());
            assert!(Frame::parse(&ip, 8, None).is_none());
        }
    }

    #[test]
    fn broadcast_multicast_and_ping_are_independent() {
        let policy = Policy::read(&request(&[("broadcast", "false"), ("icmp", "false")])).unwrap();
        let mut packet = udp(2, 255, 50000, 27015);
        assert!(!policy.allows(&Frame::parse(&packet, 8, Some(2)).unwrap()));
        packet[16..20].copy_from_slice(&[239, 1, 2, 3]);
        assert!(policy.allows(&Frame::parse(&packet, 8, Some(2)).unwrap()));
        packet[9] = 1;
        assert!(!policy.receives(&Frame::parse(&packet, 8, None).unwrap()));
    }

    #[test]
    fn inbound_rules_apply_to_the_selected_protocol_and_allow_exceptions_win() {
        let policy = Policy::read(&request(&[
            ("blockPorts", "7777,27010-27022"),
            ("allowPorts", "udp:27012-27015, tcp:7777"),
        ]))
        .unwrap();
        for (port, accept_tcp, accept_udp) in [
            (7777, true, false),
            (27012, false, true),
            (27015, false, true),
            (27016, false, false),
            (27023, true, true),
            (5355, false, false),
            (5901, false, true),
        ] {
            let datagram = Frame::parse(&udp(2, 1, 50000, port), 8, Some(2)).unwrap();
            assert_eq!(
                policy.receives(&tcp(2, 1, 50000, port, TCP_SYN)),
                accept_tcp
            );
            assert_eq!(policy.receives(&datagram), accept_udp);
        }
        for rules in ["0", "udp:65536", "tcp:2-1", "tcp:33,abc", "ip:22"] {
            assert!(matches!(
                Policy::read(&request(&[("allowPorts", rules)])),
                Err("lanPorts")
            ));
        }
        for (key, value) in [("mtu", "575"), ("mtu", "1501"), ("subnet", "256")] {
            assert!(Policy::read(&request(&[(key, value)])).is_err());
        }
    }

    #[test]
    fn strict_mode_accepts_only_matching_replies_until_a_peer_leaves() {
        let mut policy = Policy::read(&request(&[("allowOnly", "true")])).unwrap();
        let reply = |from, port| Frame::parse(&udp(from, 1, port, 50000), 8, None).unwrap();
        assert!(!policy.receives(&reply(2, 27015)));
        policy.sent(&Frame::parse(&udp(1, 2, 50000, 27015), 8, Some(1)).unwrap());
        assert!(policy.receives(&reply(2, 27015)));
        assert!(!policy.receives(&reply(2, 27016)));
        assert!(!policy.receives(&reply(3, 27015)));
        policy.disconnected(2);
        assert!(!policy.receives(&reply(2, 27015)));

        let syn_ack = tcp(2, 1, 27015, 50000, TCP_SYN | TCP_ACK);
        assert!(!policy.receives(&syn_ack));
        policy.sent(&tcp(1, 2, 50000, 27015, TCP_SYN));
        assert!(policy.receives(&syn_ack));
        assert!(!policy.receives(&tcp(2, 1, 27015, 50000, TCP_SYN)));
        policy.sent(&tcp(1, 2, 50000, 27015, TCP_RESET));
        assert!(!policy.receives(&syn_ack));
    }
}
