use super::valid_chat;
use crate::{
    Event, Member, emit,
    latency::{Probe, Probes},
};
use std::collections::HashMap;

/// A transport supplies identities and negotiated permissions. The roster owns
/// probe lifetimes and the display name used for each authenticated sender.
#[derive(Default)]
pub struct Roster {
    members: HashMap<String, Participant>,
    probes: Probes,
}

struct Participant {
    name: String,
    probe: bool,
    chat: bool,
}

impl Roster {
    // Chat can be enabled even when the transport does not expose a member list.
    pub(super) fn replace(&mut self, items: &[Member]) {
        self.probes.retain(items);
        self.members = items
            .iter()
            .map(|member| {
                (
                    member.id.clone(),
                    Participant {
                        name: member.name.clone(),
                        probe: member.can_probe && !member.is_self,
                        chat: member.can_chat.unwrap_or(true),
                    },
                )
            })
            .collect();
    }

    pub fn publish(&mut self, items: Vec<Member>) {
        self.replace(&items);
        emit(Event::Members { items });
    }

    pub fn chat(&self, id: &str, text: &str) -> Option<Event> {
        let sender = self.members.get(id)?;
        (sender.chat && valid_chat(text)).then(|| Event::Chat {
            name: sender.name.clone(),
            text: text.into(),
        })
    }

    pub fn can_probe(&self, id: &str) -> bool {
        self.members.get(id).is_some_and(|member| member.probe)
    }

    pub fn start_probe(&mut self, id: String, token: u64) -> Option<Probe> {
        self.can_probe(&id).then(|| self.probes.start(id, token))
    }

    pub fn receive_probe(&mut self, probe: Probe) -> Option<Probe> {
        if !self.can_probe(&probe.peer) {
            return None;
        }
        self.probes.receive(probe)
    }

    /// Route a guest probe using its connection identity. Only the destination
    /// comes from the packet, and both guests must still support probes.
    pub fn route_probe(
        &mut self,
        host: &str,
        sender: &str,
        mut probe: Probe,
    ) -> Option<(String, Probe)> {
        if !self.can_probe(sender) {
            return None;
        }
        let target = probe.route_from(sender);
        if target == host {
            let mut reply = self.probes.receive(probe)?;
            reply.peer = target;
            Some((sender.into(), reply))
        } else {
            (target != sender && self.can_probe(&target)).then_some((target, probe))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_use_the_connection_sender_and_current_permissions() {
        let mut host = Roster::default();
        let member = |id: &str, can_probe| Member {
            id: id.into(),
            can_probe,
            ..Default::default()
        };
        host.replace(&[member("a", true), member("b", true), member("c", false)]);
        let mut client = Probes::default();
        let request = client.start("b".into(), 1);
        let (destination, forwarded) = host.route_probe("owner", "a", request).unwrap();
        assert_eq!(destination, "b");
        assert_eq!(forwarded.peer, "a");

        let request = client.start("owner".into(), 2);
        let (destination, echo) = host.route_probe("owner", "a", request).unwrap();
        assert_eq!(destination, "a");
        assert_eq!(echo.peer, "owner");
        assert!(client.receive(echo).is_none());

        for (sender, target) in [("a", "a"), ("c", "a"), ("a", "c"), ("a", "departed")] {
            let request = client.start(target.into(), 3);
            assert!(host.route_probe("owner", sender, request).is_none());
        }
    }

    #[test]
    fn member_permissions_change_with_the_roster() {
        let mut roster = Roster::default();
        let member = |enabled| Member {
            id: "peer".into(),
            name: "Player".into(),
            can_chat: Some(enabled),
            can_probe: enabled,
            ..Default::default()
        };
        roster.publish(vec![member(true)]);
        assert!(roster.chat("peer", "message").is_some());
        let pending = roster.start_probe("peer".into(), 1).unwrap();
        roster.publish(vec![member(false)]);
        assert!(roster.receive_probe(pending).is_none());
        assert!(roster.chat("peer", "message").is_none());
        roster.publish(vec![]);
        assert!(roster.start_probe("peer".into(), 2).is_none());
    }
}
