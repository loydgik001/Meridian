use super::{
    CONTROL, Connection, HANDSHAKE, Hello, Listing, MAX_PEERS, PeerKind, Platform, Rejection,
    RoomSettings, Visibility, challenge, channel, valid_chat, valid_name,
};
use crate::{
    Backend, BannedMember, Command, Commands, Event, Invitations, Link, Member, Packet, Request,
    Result, Room,
    capabilities::{Purpose, RoomCapabilities},
    emit,
    provider::emit_batches,
    valid_version,
};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    rc::Rc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::{JoinSet, spawn_local},
    time::{interval, timeout},
};

/// Accept transport-authenticated peers. Send the returned activation signal
/// after ready(), and close the peer stream to shut down the room.
pub async fn host(
    platform: impl Platform,
    code: String,
    mut connections: mpsc::Receiver<(u64, impl Connection)>,
    request: &Request,
    mut commands: Commands,
) -> Result<(Room, oneshot::Sender<()>)> {
    let features = request.room.ok_or("config")?;
    let password = if features.password {
        Some(request.purpose(Purpose::RoomPassword).ok_or("config")?)
    } else {
        None
    };
    let settings = RoomSettings::private(
        platform.name(),
        request.purpose(Purpose::RoomName),
        password,
    );
    let host = Rc::new(Host {
        platform,
        code: code.clone(),
        features,
        friends_available: Cell::new(None),
        settings: RefCell::new(settings),
        listing: RefCell::default(),
        failures: RefCell::default(),
        players: RefCell::default(),
        bans: RefCell::default(),
        events: broadcast::Sender::new(64),
    });
    host.apply(&request.config).await?;
    let (activate, ready) = oneshot::channel();
    let (accepted, incoming) = mpsc::channel(MAX_PEERS);
    let (updates, ports) = watch::channel(request.ports.clone());
    spawn_local(async move {
        if ready.await.is_err() {
            return;
        }
        emit(host.room());
        host.refresh_invitations();
        host.members();
        if features.moderation {
            host.report_bans();
        }
        let mut profiles = interval(Duration::from_secs(3));
        let mut tasks = JoinSet::new();
        loop {
            tokio::select! {
                _ = accepted.closed() => return,
                _ = profiles.tick() => {
                    host.refresh_invitations();
                    if features.members || features.chat {
                        host.refresh_profiles();
                    }
                }
                _ = tasks.join_next(), if !tasks.is_empty() => (),
                Some(command) = commands.recv() => {
                    if let Err(code) = host.handle(command, &updates).await {
                        emit(Event::Error { code: code.into() });
                        return;
                    }
                }
                peer = connections.recv() => {
                    let Some((id, connection)) = peer else { return; };
                    if tasks.len() <= MAX_PEERS {
                        tasks.spawn_local(host.clone().accept(id, connection, accepted.clone()));
                    } else {
                        connection.reject(Rejection::Full);
                    }
                }
            }
        }
    });
    Ok((
        Room::Host {
            code,
            incoming,
            ports,
        },
        activate,
    ))
}

// Anonymous logins can get a new ID on every connection. They share a single
// sliding window so reconnecting cannot reset the room's limit.
#[derive(Default)]
struct Failures(HashMap<Option<u64>, Vec<Instant>>);

impl Failures {
    fn key(id: u64, kind: PeerKind) -> Option<u64> {
        (kind == PeerKind::Account).then_some(id)
    }

    fn blocked(&mut self, id: u64, kind: PeerKind, settings: &RoomSettings, now: Instant) -> bool {
        self.0.retain(|_, times| {
            times.retain(|&time| now.duration_since(time) < settings.window);
            !times.is_empty()
        });
        self.0
            .get(&Self::key(id, kind))
            .is_some_and(|times| times.len() >= settings.attempts)
    }

    fn record(&mut self, id: u64, kind: PeerKind, now: Instant) {
        self.0.entry(Self::key(id, kind)).or_default().push(now);
    }
}

struct Player {
    name: String,
    version: Option<String>,
    disconnect: Option<oneshot::Sender<Rejection>>,
}

struct Host<P> {
    platform: P,
    code: String,
    features: RoomCapabilities,
    friends_available: Cell<Option<bool>>,
    settings: RefCell<RoomSettings>,
    listing: RefCell<Option<Box<dyn Listing>>>,
    failures: RefCell<Failures>,
    players: RefCell<BTreeMap<u64, Player>>,
    bans: RefCell<BTreeMap<u64, String>>,
    events: broadcast::Sender<Vec<u8>>,
}

impl<P: Platform> Host<P> {
    fn refresh_invitations(&self) -> Option<&dyn Invitations> {
        let invitations = self.platform.invitations();
        let friends = invitations.is_some();
        if self.friends_available.replace(Some(friends)) != Some(friends) {
            emit(Event::Availability { friends });
        }
        invitations
    }

    async fn handle(&self, command: Command, ports: &watch::Sender<Vec<Backend>>) -> Result<()> {
        match command {
            Command::Ports { ports: next } => {
                ports.send_replace(next);
            }
            Command::Chat { text } if self.features.chat => {
                self.broadcast(Event::Chat {
                    name: self.platform.name().into(),
                    text,
                });
            }
            Command::Configure { config } => {
                let result = self.apply(&config).await;
                if result.is_ok() {
                    self.broadcast(self.room());
                }
                emit(Event::Configured {
                    error: result.err().map(String::from),
                });
            }
            Command::Friends | Command::Invite { .. } => {
                if let Some(invitations) = self.refresh_invitations() {
                    invitations.handle(command)?;
                }
            }
            Command::Kick { id } => self.remove(&id, Rejection::Kicked),
            Command::Ban { id } => self.remove(&id, Rejection::Banned),
            Command::Unban { id } => {
                if let Some(id) = self.moderation_target(&id) {
                    let removed = self.bans.borrow_mut().remove(&id);
                    if removed.is_some() {
                        self.report_bans();
                    }
                }
            }
            _ => return Err("protocol"),
        }
        Ok(())
    }

    fn moderation_target(&self, value: &str) -> Option<u64> {
        let id = value.parse::<u64>().ok()?;
        (self.features.moderation && value == id.to_string()).then_some(id)
    }

    fn remove(&self, value: &str, reason: Rejection) {
        if let Some(id) = self.moderation_target(value)
            && let Some(player) = self.players.borrow_mut().get_mut(&id)
            && let Some(disconnect) = player.disconnect.take()
        {
            let _ = disconnect.send(reason);
        }
    }

    fn report_bans(&self) {
        let bans = self.bans.borrow();
        let items = bans.iter().map(|(id, name)| BannedMember {
            id: id.to_string(),
            name: name.clone(),
        });
        emit_batches(items, |items, more| Event::Bans { items, more }, emit)
            .expect("a numeric ID and a room name fit in a protocol line");
    }

    async fn apply(&self, config: &HashMap<String, String>) -> Result<()> {
        let anonymous = self.platform.peer_kind(self.platform.id()) == Some(PeerKind::Anonymous);
        let next = self
            .settings
            .borrow()
            .updated(config, self.platform.name(), anonymous)?;
        let discoverable = next.visibility != Visibility::Private;
        let created = if discoverable && self.listing.borrow().is_none() {
            Some(self.platform.create_listing(next.limit).await?)
        } else {
            None
        };
        // An existing peer can finish joining while the platform creates the lobby.
        let count = self.players.borrow().len() + 1;
        if count > usize::from(next.limit) {
            return Err("full");
        }
        let mut listing = self.listing.borrow_mut();
        let publish = |entry: &dyn Listing, settings: &RoomSettings| {
            entry.publish(settings, self.platform.name(), &self.code, count)
        };
        if !discoverable {
            listing.take();
        } else if let Some(entry) = created {
            publish(entry.as_ref(), &next)?;
            *listing = Some(entry);
        } else if let Some(entry) = listing.as_deref()
            && let Err(code) = publish(entry, &next)
        {
            if publish(entry, &self.settings.borrow()).is_err() {
                listing.take();
            }
            return Err(code);
        }
        self.settings.replace(next);
        Ok(())
    }

    fn room(&self) -> Event {
        let settings = self.settings.borrow();
        Event::Room {
            name: settings.name.clone(),
            limit: settings.limit,
        }
    }

    fn broadcast(&self, mut event: Event) {
        let mut data = vec![CONTROL];
        serde_json::to_writer(&mut data, &event).unwrap();
        let _ = self.events.send(data);
        if let Event::Members { items } = &mut event {
            for member in items.iter_mut() {
                let id = member.id.parse().unwrap();
                member.identify(&self.platform, id, self.platform.peer_kind(id).unwrap());
            }
            self.platform.track_avatars(items);
        }
        emit(event);
    }

    fn members(&self) {
        if let Some(listing) = self.listing.borrow().as_ref() {
            listing.update_count(self.players.borrow().len() + 1);
        }
        if !self.features.members {
            return;
        }
        let mut items = vec![Member {
            id: self.platform.id().to_string(),
            name: self.platform.name().into(),
            host: true,
            version: self.platform.version().map(str::to_owned),
            ..Default::default()
        }];
        items.extend(self.players.borrow().iter().map(|(id, player)| Member {
            id: id.to_string(),
            name: player.name.clone(),
            version: player.version.clone(),
            ..Default::default()
        }));
        self.broadcast(Event::Members { items });
        self.platform.refresh_avatars();
    }

    fn refresh_profiles(&self) {
        if self.features.members {
            self.platform.refresh_avatars();
        }
        let mut changed = false;
        for (&id, player) in self.players.borrow_mut().iter_mut() {
            if let Some(name) = self.platform.display_name(id)
                && name != player.name
            {
                player.name = name;
                changed = true;
            }
        }
        if changed && self.features.members {
            self.members();
        }
    }

    fn check_access(&self, id: u64, kind: PeerKind) -> std::result::Result<(), Rejection> {
        if self.bans.borrow().contains_key(&id) {
            return Err(Rejection::Banned);
        }
        let settings = self.settings.borrow();
        if kind == PeerKind::Anonymous && !settings.allow_anonymous {
            return Err(Rejection::AnonymousDenied);
        }
        if settings.visibility == Visibility::FriendsOnly
            && (kind != PeerKind::Account || !self.platform.is_friend(id))
        {
            return Err(Rejection::FriendsOnly);
        }
        if self.features.password
            && self
                .failures
                .borrow_mut()
                .blocked(id, kind, &settings, Instant::now())
        {
            return Err(Rejection::Retry);
        }
        let players = self.players.borrow();
        if players.len() + 1 >= usize::from(settings.limit) || players.contains_key(&id) {
            return Err(Rejection::Full);
        }
        Ok(())
    }

    async fn authenticate(
        &self,
        connection: &mut impl Connection,
        id: u64,
    ) -> std::result::Result<Hello, Rejection> {
        if id == self.platform.id() {
            return Err(Rejection::Invite);
        }
        let kind = self.platform.peer_kind(id).ok_or(Rejection::Invite)?;
        let bytes = connection.receive().await.map_err(|_| Rejection::Invite)?;
        self.check_access(id, kind)?;
        let mut hello: Hello = serde_json::from_slice(&bytes).map_err(|_| Rejection::Invite)?;
        if hello.code != self.code
            || !valid_name(&hello.name)
            || hello.version.as_deref().is_some_and(|v| !valid_version(v))
        {
            if self.features.password {
                self.failures.borrow_mut().record(id, kind, Instant::now());
            }
            return Err(Rejection::Invite);
        }
        if self.settings.borrow().locked() {
            let mut nonce = [0; 16];
            SystemRandom::new()
                .fill(&mut nonce)
                .map_err(|_| Rejection::Locked)?;
            connection.send(&nonce).map_err(|_| Rejection::Locked)?;
            let proof = connection.receive().await.map_err(|_| Rejection::Locked)?;
            // Capacity, policy, retry window and password can change during the challenge.
            self.check_access(id, kind)?;
            if let Some(key) = &self.settings.borrow().password
                && hmac::verify(
                    key,
                    &challenge(self.platform.id(), id, &self.code, &nonce),
                    &proof,
                )
                .is_err()
            {
                self.failures.borrow_mut().record(id, kind, Instant::now());
                return Err(Rejection::Locked);
            }
        }
        if let Some(name) = self.platform.display_name(id) {
            hello.name = name;
        }
        Ok(hello)
    }

    async fn accept(
        self: Rc<Self>,
        id: u64,
        mut connection: impl Connection,
        accepted: mpsc::Sender<Link>,
    ) {
        let hello = match timeout(HANDSHAKE, self.authenticate(&mut connection, id)).await {
            Ok(Ok(hello)) => hello,
            Ok(Err(reason)) => {
                connection.reject(reason);
                return;
            }
            Err(_) => return,
        };
        if connection
            .send(&serde_json::to_vec(&self.room()).unwrap())
            .is_err()
        {
            return;
        }
        let host = self.clone();
        let (link, input, output) = channel(move |bytes| {
            let text = std::str::from_utf8(bytes).map_err(|_| "protocol")?;
            if !host.features.chat || !valid_chat(text) {
                return Err("protocol");
            }
            let name = host.players.borrow()[&id].name.clone();
            host.broadcast(Event::Chat {
                name,
                text: text.into(),
            });
            Ok(())
        });
        let tx = link.tx.clone();
        if accepted.try_send(link).is_err() {
            return;
        }
        let mut events = self.events.subscribe();
        let (disconnect, removed) = oneshot::channel();
        self.players.borrow_mut().insert(
            id,
            Player {
                name: hello.name,
                version: hello.version,
                disconnect: Some(disconnect),
            },
        );
        self.members();
        if self.features.members {
            input.listed_peer.set(Some(id));
        }
        let forward = async {
            while let Ok(data) = events.recv().await {
                if tx.send(Packet::Reliable(data)).await.is_err() {
                    break;
                }
            }
        };
        let reason = tokio::select! {
            biased;
            reason = removed => reason.ok(),
            _ = connection.pump(input, output) => None,
            _ = forward => None,
        };
        let player = self.players.borrow_mut().remove(&id).unwrap();
        if let Some(reason) = reason {
            connection.reject(reason);
        }
        self.members();
        if reason == Some(Rejection::Banned) {
            self.bans.borrow_mut().insert(id, player.name);
            self.report_bans();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymous_restarts_share_a_sliding_window_separate_from_accounts() {
        let mut failures = Failures::default();
        let mut settings = RoomSettings::private("Host", None, Some("key"));
        settings.attempts = 2;
        let now = Instant::now();
        failures.record(1, PeerKind::Anonymous, now);
        assert!(!failures.blocked(1, PeerKind::Anonymous, &settings, now));
        failures.record(2, PeerKind::Anonymous, now + Duration::from_secs(1));
        let later = now + Duration::from_secs(2);
        assert!(failures.blocked(3, PeerKind::Anonymous, &settings, later));
        assert!(!failures.blocked(4, PeerKind::Account, &settings, later));
        assert!(!failures.blocked(1, PeerKind::Anonymous, &settings, now + settings.window));
    }

    #[test]
    fn password_proof_is_bound_to_both_users_the_room_and_this_challenge() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, b"test");
        let nonce = [1; 16];
        let original = challenge(1, 2, "a", &nonce);
        let proof = hmac::sign(&key, &original);
        for input in [
            challenge(1, 2, "a", &[2; 16]),
            challenge(1, 3, "a", &nonce),
            challenge(1, 2, "b", &nonce),
            challenge(3, 2, "a", &nonce),
        ] {
            assert!(hmac::verify(&key, &input, proof.as_ref()).is_err());
        }
    }
}
