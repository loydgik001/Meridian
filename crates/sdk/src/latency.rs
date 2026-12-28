//! Measure a complete request and echo on the plugin's room connection.
//! Only the initiator owns a clock. The engine owns expiry and UI notifications.
use crate::{Event, Member, emit};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, time::Instant};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    /// Destination on the way to the host, authenticated sender on the way out.
    pub peer: String,
    token: u64,
    reply: bool,
}

impl Probe {
    /// Replace the destination with the sender known to this transport.
    /// The room must only route the returned destination to an admitted member.
    pub fn route_from(&mut self, sender: &str) -> String {
        std::mem::replace(&mut self.peer, sender.into())
    }
}

#[derive(Default)]
pub struct Probes {
    pending: HashMap<String, (u64, Instant)>,
}

impl Probes {
    pub fn start(&mut self, id: String, token: u64) -> Probe {
        self.pending.insert(id.clone(), (token, Instant::now()));
        Probe {
            peer: id,
            token,
            reply: false,
        }
    }

    pub fn retain(&mut self, members: &[Member]) {
        self.pending
            .retain(|id, _| members.iter().any(|m| m.can_probe && m.id == *id));
    }

    /// Echo requests once. A stale or misdirected reply cannot finish a later test.
    pub fn receive(&mut self, mut probe: Probe) -> Option<Probe> {
        if !probe.reply {
            probe.reply = true;
            return Some(probe);
        }
        let &(token, start) = self.pending.get(&probe.peer)?;
        if token == probe.token {
            self.pending.remove(&probe.peer);
            let ms = start.elapsed().as_millis().min(u32::MAX.into()) as u32;
            emit(Event::Latency {
                id: probe.peer,
                token,
                ms,
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaved_and_replayed_echoes_cannot_finish_another_test() {
        let mut a = Probes::default();
        let mut b = Probes::default();
        let mut old = a.start("b".into(), 1);
        assert_eq!(old.route_from("a"), "b");
        let mut stale = b.receive(old).unwrap();
        assert_eq!(stale.route_from("b"), "a");
        let mut next = a.start("b".into(), 2);
        assert!(a.receive(stale).is_none());
        assert_eq!(a.pending["b"].0, 2);
        assert_eq!(next.route_from("a"), "b");
        let mut reply = b.receive(next).unwrap();
        assert_eq!(reply.route_from("b"), "a");
        assert!(a.receive(reply).is_none());
        assert!(a.pending.is_empty());
        a.start("b".into(), 3);
        a.retain(&[]);
        assert!(a.pending.is_empty());
    }
}
