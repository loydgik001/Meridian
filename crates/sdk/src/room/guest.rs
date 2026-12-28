use super::{
    AVATAR, CONTROL, Connection, HANDSHAKE, Hello, PROBE, Platform, Rejection, Roster, challenge,
    channel, valid_chat, valid_limit, valid_name,
};
use crate::{
    Command, Commands, Event, LinkInfo, LinkRoute, Packet, Request, Result, Room,
    capabilities::{Purpose, RoomCapabilities},
    emit,
    latency::Probe,
    valid_rgba, valid_version,
};
use ring::hmac;
use std::{collections::HashSet, rc::Rc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    task::spawn_local,
    time::{interval, timeout},
};

enum Update {
    Room(Event),
    Probe(Probe),
}

fn guest_event(
    bytes: &[u8],
    limit: u16,
    host: u64,
    platform: &impl Platform,
    features: RoomCapabilities,
) -> Result<Event> {
    let mut event = serde_json::from_slice(bytes).map_err(|_| "protocol")?;
    match &mut event {
        Event::Chat { name, text } if features.chat && valid_name(name) && valid_chat(text) => (),
        Event::Room { name, limit } if valid_name(name) && valid_limit(*limit) => (),
        Event::Avatar { rgba, .. }
            if features.members && platform.shares_avatars() && valid_rgba(rgba) => {}
        Event::Members { items } if features.members && items.len() <= usize::from(limit) => {
            let mut ids = HashSet::new();
            let can_route = features.latency
                && items.iter().any(|member| {
                    member.host && platform.supports_probe(member.version.as_deref())
                });
            for member in items {
                let id = member.id.parse::<u64>().map_err(|_| "protocol")?;
                let kind = platform.peer_kind(id).ok_or("protocol")?;
                if member.id != id.to_string()
                    || !ids.insert(id)
                    || member.host != (id == host)
                    || !valid_name(&member.name)
                    || member.version.as_deref().is_some_and(|v| !valid_version(v))
                {
                    return Err("protocol");
                }
                member.identify(platform, id, kind);
                member.can_chat = (!features.chat).then_some(false);
                member.can_probe = can_route
                    && !member.is_self
                    && platform.supports_probe(member.version.as_deref());
            }
            if !ids.contains(&host) || !ids.contains(&platform.id()) {
                return Err("protocol");
            }
        }
        _ => return Err("protocol"),
    }
    Ok(event)
}

/// Perform the room handshake, then activate room events once the game endpoint is ready.
pub async fn join(
    platform: impl Platform,
    host: u64,
    code: String,
    mut connection: impl Connection,
    request: &Request,
    mut commands: Commands,
) -> Result<(Room, oneshot::Sender<()>)> {
    let features = request.room.ok_or("config")?;
    let (activate, ready) = oneshot::channel();
    let platform = Rc::new(platform);
    let hello = Hello {
        code,
        name: platform.name().into(),
        version: platform.version().map(str::to_owned),
    };
    connection.send(&serde_json::to_vec(&hello).unwrap())?;
    let me = platform.id();
    let room = timeout(HANDSHAKE, async {
        let mut response = connection.receive().await?;
        if response.len() == 16 {
            if !features.password {
                return Err("locked");
            }
            let field = request.purpose(Purpose::RoomPassword).ok_or("locked")?;
            let password = request.value(field).map_err(|_| "locked")?;
            let key = hmac::Key::new(hmac::HMAC_SHA256, password.as_bytes());
            let proof = hmac::sign(&key, &challenge(host, me, &hello.code, &response));
            connection.send(proof.as_ref())?;
            response = connection.receive().await?;
        }
        serde_json::from_slice::<Event>(&response).map_err(|_| "protocol")
    })
    .await
    .map_err(|_| "timeout")??;
    let Event::Room {
        ref name,
        mut limit,
    } = room
    else {
        return Err("protocol");
    };
    if !valid_name(name) || !valid_limit(limit) {
        return Err("protocol");
    }
    let (events, mut inbox) = mpsc::channel(64);
    let profiles = platform.clone();
    let (link, input, output) = channel(move |bytes| {
        if let Some(payload) = bytes.strip_prefix(&[PROBE])
            && features.latency
        {
            return events
                .try_send(Update::Probe(Probe::parse(payload)?))
                .map_err(|_| "disconnected");
        }
        let event = guest_event(bytes, limit, host, profiles.as_ref(), features)?;
        if let Event::Room { limit: next, .. } = &event {
            limit = *next;
        }
        events
            .try_send(Update::Room(event))
            .map_err(|_| "disconnected")
    });
    let tx = link.tx.clone();
    let listed_peer = input.listed_peer.clone();
    spawn_local(async move {
        let controls = async {
            if ready.await.is_err() {
                return;
            }
            emit(room);
            if features.members
                && platform.shares_avatars()
                && let Some(rgba) = platform.local_avatar()
            {
                let mut data = vec![CONTROL, AVATAR];
                data.extend(rgba.bytes());
                if tx.send(Packet::Reliable(data)).await.is_err() {
                    return;
                }
            }
            let mut roster = Roster::default();
            let mut avatars = interval(Duration::from_secs(3));
            loop {
                tokio::select! {
                    _ = avatars.tick(), if features.members => platform.refresh_avatars(),
                    Some(event) = inbox.recv() => match event {
                        Update::Room(Event::Members { items }) => {
                            let paths: Vec<_> = items.iter()
                                .filter(|member| !member.is_self && !member.host)
                                .map(|member| member.id.clone())
                                .collect();
                            platform.track_avatars(&items);
                            roster.publish(items);
                            for id in paths {
                                emit(Event::Link(LinkInfo {
                                    id,
                                    route: Some(LinkRoute::ViaHost),
                                    ..Default::default()
                                }));
                            }
                            listed_peer.send_replace(Some(host));
                            platform.refresh_avatars();
                        }
                        Update::Room(event) => emit(event),
                        Update::Probe(probe) => {
                            if let Some(reply) = roster.receive_probe(probe) {
                                let _ = tx.try_send(reply.packet());
                            }
                        }
                    },
                    Some(command) = commands.recv() => match command {
                        Command::Probe { id, token } => {
                            if let Some(probe) = roster.start_probe(id, token) {
                                let _ = tx.try_send(probe.packet());
                            }
                        }
                        Command::Chat { text } if features.chat => {
                            let mut data = vec![CONTROL];
                            data.extend(text.bytes());
                            if tx.send(Packet::Reliable(data)).await.is_err() { return; }
                        }
                        Command::Configure { .. } => emit(Event::Configured { error: Some("config".into()) }),
                        _ => (),
                    }
                }
            }
        };
        tokio::select! {
            reason = connection.pump(input, output) => {
                if let Some(reason @ (Rejection::Kicked | Rejection::Banned)) = reason {
                    emit(Event::Error { code: reason.error().into() });
                }
            }
            _ = controls => ()
        }
    });
    Ok((Room::Guest(link), activate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Member, room::PeerKind};

    const HOST: u64 = 10;
    const ME: u64 = HOST + 1;

    struct Guest(u64);
    impl Platform for Guest {
        fn id(&self) -> u64 {
            self.0
        }
        fn name(&self) -> &str {
            "Guest"
        }
        fn profile_url(&self, id: u64) -> Option<String> {
            Some(format!("https://accounts.example/{id}"))
        }
        fn version(&self) -> Option<&str> {
            Some("2.1.0")
        }
        fn peer_kind(&self, id: u64) -> Option<PeerKind> {
            match id {
                0 => None,
                100.. => Some(PeerKind::Anonymous),
                _ => Some(PeerKind::Account),
            }
        }
    }

    #[test]
    fn member_identity_and_profile_links_come_from_the_local_platform() {
        let features = RoomCapabilities {
            members: true,
            moderation: true,
            ..Default::default()
        };
        let mut roster = serde_json::json!({"event":"members","items":[
            {"id":"10", "host":true, "name":"Owner", "version":"1.3.0",
             "isSelf":true, "anonymous":true, "canChat":true, "profileUrl":"https://other.example"},
            {"id":"100", "host":false, "name":"Guest", "version":"spoofed",
             "profileUrl":"https://other.example"}
        ]});
        let read = |value: &serde_json::Value| {
            guest_event(
                &serde_json::to_vec(value).unwrap(),
                2,
                HOST,
                &Guest(100),
                features,
            )
        };
        let Event::Members { items } = read(&roster).unwrap() else {
            panic!()
        };
        assert_eq!(
            items[0].profile_url.as_deref(),
            Some("https://accounts.example/10")
        );
        assert!(!items[0].is_self && !items[0].anonymous);
        assert_eq!(items[0].can_chat, Some(false));
        assert_eq!(items[0].version.as_deref(), Some("1.3.0"));
        assert!(items[1].is_self && items[1].anonymous);
        assert!(items[1].profile_url.is_none());
        assert_eq!(items[1].version.as_deref(), Some("2.1.0"));
        roster["items"][0]["version"] = "x".repeat(65).into();
        assert!(read(&roster).is_err());
        assert!(read(&serde_json::json!({"event":"bans","items":[]})).is_err());
    }

    #[test]
    fn only_room_metadata_members_and_chat_reach_guest_ui() {
        let features = RoomCapabilities {
            chat: true,
            members: true,
            ..Default::default()
        };
        let users = Event::Members {
            items: vec![
                Member {
                    id: HOST.to_string(),
                    name: "Host".into(),
                    host: true,
                    ..Default::default()
                },
                Member {
                    id: ME.to_string(),
                    name: "Guest".into(),
                    host: false,
                    ..Default::default()
                },
            ],
        };
        let members = serde_json::to_vec(&users).unwrap();
        let forged_link = br#"{"event":"link","id":"10","ping":1,"localQuality":100}"#;
        assert!(guest_event(forged_link, 2, HOST, &Guest(ME), features).is_err());
        assert!(guest_event(&members, 2, HOST, &Guest(ME), features).is_ok());
        assert!(guest_event(&members, 2, ME, &Guest(HOST), features).is_err());
        assert!(guest_event(&members, 2, HOST, &Guest(ME + 1), features).is_err());
        let anonymous = 100;
        let mixed = String::from_utf8(members)
            .unwrap()
            .replace(&ME.to_string(), &anonymous.to_string());
        assert!(guest_event(mixed.as_bytes(), 2, HOST, &Guest(anonymous), features).is_ok());
        assert!(
            guest_event(
                mixed.as_bytes(),
                2,
                HOST,
                &Guest(anonymous),
                RoomCapabilities::default()
            )
            .is_err()
        );
        for (limit, allowed) in [(2, true), (17, true), (18, false)] {
            let room = serde_json::to_vec(&Event::Room {
                name: "Updated".into(),
                limit,
            })
            .unwrap();
            assert_eq!(
                guest_event(&room, 2, HOST, &Guest(ME), features).is_ok(),
                allowed
            );
        }
        let ready = serde_json::to_vec(&Event::Ready {
            code: None,
            address: "addr".into(),
        })
        .unwrap();
        assert!(guest_event(&ready, 2, HOST, &Guest(ME), features).is_err());
        for (text, valid) in [
            ("好".repeat(341), true),
            ("好".repeat(342), false),
            ("  ".into(), false),
        ] {
            let event = serde_json::to_vec(&Event::Chat {
                name: "Guest".into(),
                text,
            })
            .unwrap();
            assert_eq!(
                guest_event(&event, 2, HOST, &Guest(ME), features).is_ok(),
                valid
            );
            assert!(guest_event(&event, 2, HOST, &Guest(ME), RoomCapabilities::default()).is_err());
        }
    }
}
