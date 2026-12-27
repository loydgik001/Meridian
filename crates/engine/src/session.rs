use crate::{
    manifest::{Manifest, valid_name},
    plan::{Plan, Selection},
    settings::{Core, HistoryEntry, Profile, Settings},
};
use multiplayer_sdk::{
    Backend, BannedMember, Command, Endpoint, Event, Friend, MAX_LINE, Member, Request, Result,
    Role, capabilities::Purpose, emit, read_line, valid_version,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout},
    sync::mpsc,
    time::{Instant, interval, sleep_until, timeout},
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(155);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Game {
    id: u32,
    name: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Starting,
    Active,
    Stopping,
    Idle,
}

#[derive(PartialEq, Eq)]
enum MemberRole {
    Local,
    Host,
    Guest,
}

#[derive(Default)]
struct Invitations {
    available: bool,
    listing: Option<HashSet<String>>,
    friends: HashSet<String>,
    pending: HashSet<String>,
    sent: HashSet<String>,
}

impl Invitations {
    fn receive_friends(&mut self, items: &[Friend], more: bool) -> Result<()> {
        let mut listing = self.listing.take().ok_or("protocol")?;
        for friend in items {
            if !valid_name(&friend.id)
                || !valid_text(&friend.name, 512)
                || !listing.insert(friend.id.clone())
            {
                return Err("protocol");
            }
        }
        if more {
            self.listing = Some(listing);
        } else {
            self.friends = listing;
        }
        Ok(())
    }

    fn begin(&mut self, id: &str) -> bool {
        self.available
            && self.friends.contains(id)
            && !self.sent.contains(id)
            && self.pending.insert(id.to_owned())
    }
    fn finish(&mut self, id: &str, sent: bool) -> Result<()> {
        if !self.pending.remove(id) {
            return Err("protocol");
        }
        if sent {
            self.sent.insert(id.to_owned());
        }
        Ok(())
    }
}

pub struct Session {
    root: PathBuf,
    manifest: Manifest,
    core: Core,
    request: Request,
    selection: Option<Selection>,
    phase: Phase,
    entry: HistoryEntry,
    pending_profile: Option<Profile>,
    invitations: Invitations,
    offered: HashSet<Endpoint>,
    members: HashMap<String, MemberRole>,
    banned: HashSet<String>,
    ban_batch: Vec<BannedMember>,
    configuring: Option<HashMap<String, String>>,
    deadline: Instant,
}

impl Session {
    pub fn new(
        root: PathBuf,
        manifest: Manifest,
        core: Core,
        request: Request,
        selection: Option<Selection>,
        game: Option<Game>,
    ) -> Result<Self> {
        if game
            .as_ref()
            .is_some_and(|g| g.name.len() > 4096 || g.name.chars().any(char::is_control))
        {
            return Err("config");
        }
        let room = manifest
            .purpose(Purpose::RoomName)
            .and_then(|key| request.config.get(key))
            .filter(|name| !name.is_empty())
            .cloned()
            .or_else(|| game.as_ref().map(|g| g.name.clone()))
            .unwrap_or_default();
        let entry = HistoryEntry {
            time: 0,
            plugin: manifest.id.clone(),
            host: request.role == Role::Host,
            room,
            owner: String::new(),
            game: game.map(|g| g.id),
            mode: manifest.network_mode(&request).map(str::to_owned),
        };
        Ok(Self {
            root,
            manifest,
            core,
            request,
            selection,
            phase: Phase::Idle,
            entry,
            pending_profile: None,
            invitations: Invitations::default(),
            offered: HashSet::new(),
            members: HashMap::new(),
            banned: HashSet::new(),
            ban_batch: Vec::new(),
            configuring: None,
            deadline: Instant::now() + CONNECT_TIMEOUT,
        })
    }

    pub fn transition(&mut self, phase: Phase) {
        self.phase = phase;
        println!("{}", json!({"event":"phase","phase":phase}));
    }

    fn remember(&mut self, first: bool) {
        let profile = self.pending_profile.take();
        if !self.core.history && profile.is_none() {
            return;
        }
        match Settings::update(&self.root, |s| {
            let saved = profile.map(|values| s.save(&self.manifest, values));
            let history = self.core.history.then(|| {
                s.record(&self.entry, first);
                s.history.clone()
            });
            (saved, history)
        }) {
            Ok((saved, history)) => {
                if let Some(saved) = saved {
                    println!("{}", json!({"event":"profile","saved":saved}));
                }
                if let Some(items) = history {
                    println!("{}", json!({"event":"history","items":items}));
                }
            }
            Err(code) => notice(code),
        }
    }

    fn can_invite(&self) -> bool {
        self.entry.host
            && self.manifest.capabilities.friends
            && !self.manifest.anonymous(|key| self.request.config.get(key))
    }

    fn can_moderate(&self) -> bool {
        self.phase == Phase::Active && self.entry.host && self.manifest.room.moderation
    }

    fn moderation_command(&self, value: serde_json::Value) -> Option<Command> {
        if !self.can_moderate() {
            return None;
        }
        let command = serde_json::from_value(value).ok()?;
        let allowed = match &command {
            Command::Kick { id } | Command::Ban { id } => {
                self.members.get(id) == Some(&MemberRole::Guest)
            }
            Command::Unban { id } => self.banned.contains(id),
            _ => false,
        };
        allowed.then_some(command)
    }

    fn receive_bans(&mut self, items: Vec<BannedMember>, more: bool) -> Result<()> {
        if !items
            .iter()
            .all(|m| valid_name(&m.id) && valid_text(&m.name, 256))
        {
            return Err("protocol");
        }
        self.ban_batch.extend(items);
        if !more {
            let items = std::mem::take(&mut self.ban_batch);
            let ids: HashSet<_> = items.iter().map(|m| m.id.clone()).collect();
            if ids.len() != items.len() {
                return Err("protocol");
            }
            self.banned = ids;
            emit(Event::Bans { items, more });
        }
        Ok(())
    }

    fn activate(&mut self, code: Option<String>, address: String) -> Result<()> {
        if self.phase != Phase::Starting
            || !valid_text(&address, 1024)
            || address.is_empty()
            || code.as_ref().is_some_and(|c| !valid_text(c, 1024))
        {
            return Err("protocol");
        }
        self.phase = Phase::Active;
        self.invitations.available = self.can_invite();
        self.entry.time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "runtime")?
            .as_millis() as u64;
        self.remember(true);
        println!(
            "{}",
            json!({"event":"ready","phase":self.phase,"started":self.entry.time,"canInvite":self.invitations.available,"code":code,"address":address})
        );
        Ok(())
    }

    fn approvals(&self) -> bool {
        !self.entry.host && self.manifest.forwarding.approval
    }

    fn configured(&mut self, error: &Option<String>) -> Result<()> {
        let patch = self.configuring.take().ok_or("protocol")?;
        if error.is_some() {
            return Ok(());
        }
        if let Some(name) = self
            .manifest
            .purpose(Purpose::RoomName)
            .and_then(|key| patch.get(key))
            && !name.trim().is_empty()
            && self.entry.room != name.trim()
        {
            self.entry.room = name.trim().to_owned();
            self.remember(false);
        }
        let manifest = &self.manifest;
        save_profile(&self.root, &manifest.id, |profile, core| {
            if core.remember_room {
                manifest.apply_live(profile, &patch);
            }
        });
        self.request.config.extend(patch);
        Ok(())
    }

    fn event(&mut self, event: Event) -> Result<bool> {
        let event = match event {
            Event::Error { ref code } if valid_name(code) => {
                emit(event);
                return Ok(false);
            }
            Event::Ready { code, address } => {
                self.activate(code, address)?;
                return Ok(true);
            }
            Event::Bans { items, more } if self.can_moderate() => {
                self.receive_bans(items, more)?;
                return Ok(true);
            }
            other if self.phase == Phase::Active => other,
            _ => return Err("protocol"),
        };
        let ports = self.manifest.forwarding;
        match &event {
            Event::Availability { friends } if self.entry.host => {
                let available = *friends && self.can_invite();
                if !available {
                    self.invitations.friends.clear();
                    self.invitations.listing = None;
                    self.invitations.pending.clear();
                }
                self.invitations.available = available;
                emit(Event::Availability { friends: available });
                return Ok(true);
            }
            Event::Room { name, limit } if valid_text(name, 256) && *limit > 0 => {
                if self.entry.room != *name {
                    self.entry.room.clone_from(name);
                    self.remember(false);
                }
            }
            Event::Members { items }
                if self.manifest.room.members
                    && items.len() <= 256
                    && items.iter().all(|m| valid_member(m, self.entry.host)) =>
            {
                self.members = items
                    .iter()
                    .map(|m| {
                        let role = if m.is_self || (m.host && self.entry.host) {
                            MemberRole::Local
                        } else if m.host {
                            MemberRole::Host
                        } else {
                            MemberRole::Guest
                        };
                        (m.id.clone(), role)
                    })
                    .collect();
                if self.members.len() != items.len()
                    || items.iter().filter(|m| m.host).count() > 1
                    || items.iter().filter(|m| m.is_self).count() > 1
                {
                    return Err("protocol");
                }
                if let Some(owner) = items.iter().find(|m| m.host)
                    && self.entry.owner != owner.name
                {
                    self.entry.owner.clone_from(&owner.name);
                    self.remember(false);
                }
                println!(
                    "{}",
                    json!({"event":"members","items":items,"count":items.len().saturating_sub(1)})
                );
                return Ok(true);
            }
            Event::Link(info)
                if self.manifest.room.members
                    && valid_name(&info.id)
                    && info.local_quality.is_none_or(|quality| quality <= 100)
                    && info.remote_quality.is_none_or(|quality| quality <= 100) =>
            {
                match self.members.get(&info.id) {
                    // A final sample can race the roster that removed this peer.
                    None => return Ok(true),
                    Some(MemberRole::Local) => return Err("protocol"),
                    Some(MemberRole::Host | MemberRole::Guest) => (),
                }
            }
            Event::Avatar { id, rgba }
                if self.manifest.capabilities.avatars
                    && self.members.contains_key(id)
                    && rgba.len() == 8192
                    && rgba.bytes().all(|b| b.is_ascii_hexdigit()) => {}
            Event::Configured { error } if error.as_deref().is_none_or(valid_name) => {
                self.configured(error)?
            }
            Event::Offers { items }
                if self.approvals()
                    && items.len() <= 128
                    && items.iter().all(|o| {
                        (!o.declined || o.local.is_none() && !o.failed)
                            && ports.supports(o.endpoint.protocol)
                            && (ports.remapping || o.local.is_none_or(|p| p == o.endpoint.port))
                    }) =>
            {
                self.offered = items.iter().map(|o| o.endpoint).collect();
                if self.offered.len() != items.len() {
                    return Err("protocol");
                }
            }
            Event::Chat { name, text }
                if self.manifest.room.chat && valid_text(name, 256) && valid_message(text) => {}
            Event::Lan { local, peers } if self.request.lan => {
                let [10, 214, subnet, id @ 1..=254] = local.octets() else {
                    return Err("protocol");
                };
                if self.entry.host != (id == 1) || peers.len() > 253
                    || peers.iter().collect::<HashSet<_>>().len() != peers.len()
                    || peers.iter().any(|ip| !matches!(ip.octets(), [10,214,net,other @ 1..=254] if net == subnet && other != id)) {
                    return Err("protocol");
                }
            }
            Event::Peers { .. } => (),
            Event::Bindings { ports: items }
                if !self.entry.host
                    && ports.enabled()
                    && items.len() <= 128
                    && items.iter().all(|p| ports.supports(p.protocol)) => {}
            Event::Friends { items, more } => self.invitations.receive_friends(items, *more)?,
            Event::Invited { id, sent } => self.invitations.finish(id, *sent)?,
            _ => return Err("protocol"),
        }
        emit(event);
        Ok(true)
    }

    async fn change_plan(&mut self, input: &mut ChildStdin, plan: Plan) -> Result<()> {
        let new = Selection::new(plan.clone(), &self.core, self.manifest.forwarding)?;
        update_ports(input, &mut self.request, &new).await?;
        self.selection = Some(new);
        save_profile(&self.root, &self.manifest.id, |profile, core| {
            profile.plan = core.remembered(plan)
        });
        Ok(())
    }

    async fn command(&mut self, input: &mut ChildStdin, line: String) -> Result<()> {
        let mut value: serde_json::Value = serde_json::from_str(&line).map_err(|_| "protocol")?;
        if matches!(value["command"].as_str(), Some("kick" | "ban" | "unban")) {
            if let Some(command) = self.moderation_command(value) {
                send(input, &command).await?;
            }
            return Ok(());
        }
        if self.phase != Phase::Active {
            return Err("protocol");
        }
        if value["command"] == "plan" && self.selection.is_some() {
            let plan = serde_json::from_value(value["plan"].take()).map_err(|_| "ports")?;
            let result = self.change_plan(input, plan).await;
            if matches!(result, Err("exited" | "timeout")) {
                return result;
            }
            emit(Event::Configured {
                error: result.err().map(String::from),
            });
            return Ok(());
        }
        let command: Command = serde_json::from_value(value).map_err(|_| "protocol")?;
        match &command {
            Command::Chat { text } if self.manifest.room.chat && valid_message(text) => (),
            Command::Configure { config } if self.configuring.is_none() => {
                if let Err(code) = self.manifest.validate_changes(&self.request, config) {
                    emit(Event::Configured {
                        error: Some(code.into()),
                    });
                    return Ok(());
                }
                self.configuring = Some(config.clone());
                self.deadline = Instant::now() + COMMAND_TIMEOUT;
            }
            Command::Bind { endpoint, local } if self.approvals() => {
                if !self.offered.contains(endpoint) {
                    return Ok(());
                }
                if !self.manifest.forwarding.remapping && local.is_some_and(|p| p != endpoint.port)
                {
                    return Err("protocol");
                }
            }
            Command::Friends if self.can_invite() => {
                if !self.invitations.available || self.invitations.listing.is_some() {
                    return Ok(());
                }
                self.invitations.listing = Some(HashSet::new());
            }
            Command::Invite { id } if self.can_invite() => {
                if !self.invitations.begin(id) {
                    return Ok(());
                }
            }
            _ => return Err("protocol"),
        }
        send(input, &command).await
    }

    pub async fn run(
        &mut self,
        input: &mut ChildStdin,
        output: ChildStdout,
        profile: Profile,
    ) -> Result<()> {
        self.pending_profile = Some(profile);
        self.transition(Phase::Starting);
        let mut reader = BufReader::new(output).take(MAX_LINE + 1);
        let (tx, mut commands) = mpsc::channel(8);
        std::thread::spawn(move || {
            while let Ok(Some(line)) = read_line() {
                if tx.blocking_send(line).is_err() {
                    break;
                }
            }
        });
        let mut refresh = interval(Duration::from_secs(self.core.track_seconds));
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        refresh.tick().await;
        if let Some(selection) = &self.selection {
            self.request.ports = selection.resolve()?;
            sharing(&self.request.ports);
        }
        send(input, &self.request).await?;
        let mut scan_failed = false;
        let mut line = Vec::new();
        loop {
            tokio::select! {
                _ = sleep_until(self.deadline), if self.phase == Phase::Starting || self.configuring.is_some() => {
                    return Err("timeout");
                }
                _ = refresh.tick(), if self.phase == Phase::Active && self.selection.as_ref().is_some_and(Selection::tracking) => {
                    match update_ports(input, &mut self.request, self.selection.as_ref().unwrap()).await {
                        Err("processes") => {
                            if !scan_failed { notice("processes"); }
                            scan_failed = true;
                        }
                        Err(code) => return Err(code),
                        Ok(()) => scan_failed = false,
                    }
                }
                command = commands.recv() => {
                    let Some(command) = command else { return Ok(()); };
                    self.command(input, command).await?;
                }
                result = reader.read_until(b'\n', &mut line) => {
                    if result.map_err(|_| "protocol")? == 0 {
                        return Err(if self.phase == Phase::Active { "disconnected" } else { "exited" });
                    }
                    if line.len() > MAX_LINE as usize || !line.ends_with(b"\n") {
                        return Err("protocol");
                    }
                    let event = serde_json::from_slice(&line).map_err(|_| "protocol")?;
                    if !self.event(event)? { return Ok(()); }
                    line.clear();
                    reader.set_limit(MAX_LINE + 1);
                }
            }
        }
    }
}

fn save_profile(root: &Path, id: &str, edit: impl FnOnce(&mut Profile, &Core)) {
    match Settings::update(root, |s| {
        let profile = s.plugins.get_mut(id)?;
        edit(profile, &s.core);
        Some(profile.clone())
    }) {
        Ok(Some(saved)) => println!("{}", json!({"event":"profile","saved":saved})),
        _ => notice("save"),
    }
}

fn notice(code: &str) {
    println!("{}", json!({"event":"notice","code":code}));
}
fn valid_text(value: &str, limit: usize) -> bool {
    value.len() <= limit && !value.chars().any(char::is_control)
}
fn valid_member(member: &Member, hosting: bool) -> bool {
    valid_name(&member.id)
        && valid_text(&member.name, 256)
        && (!member.is_self || member.host == hosting)
        && member.version.as_deref().is_none_or(valid_version)
        && member.profile_url.as_deref().is_none_or(|url| {
            !member.anonymous
                && valid_text(url, 2048)
                && !url.chars().any(char::is_whitespace)
                && url.strip_prefix("https://").is_some_and(|rest| {
                    let host = rest.split(['/', '?', '#']).next().unwrap();
                    !host.is_empty() && !host.contains(['@', '\\'])
                })
        })
}
fn valid_message(text: &str) -> bool {
    !text.trim().is_empty() && valid_text(text, 1024)
}

async fn send(input: &mut ChildStdin, data: &impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec(data).map_err(|_| "protocol")?;
    bytes.push(b'\n');
    if bytes.len() > MAX_LINE as usize {
        return Err("protocol");
    }
    timeout(COMMAND_TIMEOUT, input.write_all(&bytes))
        .await
        .map_err(|_| "timeout")?
        .map_err(|_| "exited")
}

fn sharing(ports: &[Backend]) {
    println!("{}", json!({"event":"sharing","ports":ports}));
}
async fn update_ports(
    input: &mut ChildStdin,
    request: &mut Request,
    selection: &Selection,
) -> Result<()> {
    let ports = selection.resolve()?;
    if ports != request.ports {
        send(
            input,
            &Command::Ports {
                ports: ports.clone(),
            },
        )
        .await?;
        sharing(&ports);
        request.ports = ports;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_reports_and_moderation_follow_the_current_roster() {
        let manifest: Manifest = toml::from_str(
            r#"
            protocol = 1
            id = "custom"
            name = "name"
            description = "description"
            entry = {type="exe",path="test.exe"}
            room = {implementation="core", members=true, moderation=true}
        "#,
        )
        .unwrap();
        let request = serde_json::from_value(json!({
            "protocol":1,"plugin":"custom","role":"host","config":{}
        }))
        .unwrap();
        let core = Core {
            history: false,
            ..Default::default()
        };
        let mut session =
            Session::new(PathBuf::new(), manifest, core, request, None, None).unwrap();
        session.transition(Phase::Starting);
        session
            .event(Event::Ready {
                address: "local".into(),
                code: None,
            })
            .unwrap();
        let roster = json!({"event":"members","items":[
            {"id":"owner", "name":"Owner", "host":true, "isSelf":true},
            {"id":"user", "name":"Guest", "host":false, "profileUrl":"https://example.test/user"}
        ]});
        let kick = || json!({"command":"kick", "id":"user"});
        let unban = || json!({"command":"unban", "id":"user"});
        assert!(session.moderation_command(kick()).is_none());
        session
            .event(serde_json::from_value(roster).unwrap())
            .unwrap();
        let link = |id: &str, quality: u8| {
            serde_json::from_value(json!({
                "event":"link", "id":id, "ping":25, "localQuality":quality, "remoteQuality":0
            }))
            .unwrap()
        };
        assert!(session.event(link("user", 100)).unwrap());
        assert!(session.event(link("user", 101)).is_err());
        assert!(session.event(link("owner", 100)).is_err());
        assert!(matches!(
            session.moderation_command(kick()),
            Some(Command::Kick { .. })
        ));
        assert!(
            session
                .moderation_command(json!({"command":"ban", "id":"owner"}))
                .is_none()
        );
        assert!(
            session
                .moderation_command(json!({"command":"ban", "id":1}))
                .is_none()
        );
        session.manifest.room.moderation = false;
        assert!(session.moderation_command(kick()).is_none());
        session.manifest.room.moderation = true;
        session.event(Event::Members { items: vec![] }).unwrap();
        assert!(session.event(link("user", 100)).unwrap());
        assert!(session.moderation_command(kick()).is_none());
        session
            .event(Event::Bans {
                items: vec![BannedMember {
                    id: "user".into(),
                    name: "Guest".into(),
                }],
                more: true,
            })
            .unwrap();
        assert!(session.moderation_command(unban()).is_none());
        let end = || Event::Bans {
            items: vec![],
            more: false,
        };
        session.event(end()).unwrap();
        assert!(matches!(
            session.moderation_command(unban()),
            Some(Command::Unban { .. })
        ));
        session.entry.host = false;
        assert!(session.moderation_command(unban()).is_none());
        assert!(session.event(end()).is_err());
    }

    #[test]
    fn ready_records_once_without_members_and_enriches_history_without_secrets() {
        let root = std::env::temp_dir().join(format!("session-{}", std::process::id()));
        let manifest: Manifest = toml::from_str(
            r#"
            protocol = 1
            id = "custom"
            name = "name"
            description = "description"
            entry = {type="exe",path="test.exe"}
            room = { implementation="plugin", chat=true, members=true }
            fields = [
                {key="title", purpose="room_name", kind="text", label="name"},
                {key="pin", kind="secret", label="pin"}
            ]
        "#,
        )
        .unwrap();
        let mut request:Request=serde_json::from_value(json!({
            "protocol":1,"plugin":"custom","role":"host","config":{"title":"Room","pin":"dont-store"}
        })).unwrap();
        let saved = manifest.configure(&mut request, false).unwrap();
        let mut session =
            Session::new(root.clone(), manifest, Core::default(), request, None, None).unwrap();
        session.pending_profile = Some(Profile {
            role: Role::Host,
            config: saved.into_iter().collect(),
            plan: Plan::default(),
        });
        session.transition(Phase::Starting);
        assert!(session.event(Event::Peers { count: 1 }).is_err());
        assert!(Settings::read(&root).unwrap().history.is_empty());
        assert!(Settings::read(&root).unwrap().plugins.is_empty());
        session
            .event(Event::Ready {
                address: "localhost".into(),
                code: Some("only-on-wire".into()),
            })
            .unwrap();
        let state = Settings::read(&root).unwrap();
        assert_eq!(state.plugins["custom"].config["title"], "Room");
        let history = state.history;
        assert_eq!(history[0].room, "Room");
        assert!(
            session
                .event(Event::Ready {
                    address: "localhost".into(),
                    code: None
                })
                .is_err()
        );
        session
            .event(Event::Room {
                name: "Updated".into(),
                limit: 5,
            })
            .unwrap();
        session
            .event(Event::Members {
                items: vec![Member {
                    id: "1".into(),
                    name: "Owner".into(),
                    host: true,
                    ..Default::default()
                }],
            })
            .unwrap();
        let saved = Settings::read(&root).unwrap().history;
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].time, history[0].time);
        assert_eq!(saved[0].room, "Updated");
        assert_eq!(saved[0].owner, "Owner");
        let raw = std::fs::read_to_string(root.join("multiplayer.toml")).unwrap();
        assert!(!raw.contains("dont-store") && !raw.contains("only-on-wire"));
        Settings::update(&root, |s| s.history.clear()).unwrap();
        session
            .event(Event::Room {
                name: "Again".into(),
                limit: 5,
            })
            .unwrap();
        assert!(Settings::read(&root).unwrap().history.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invitations_replace_the_full_list_only_after_the_last_batch() {
        let mut state = Invitations {
            available: true,
            friends: HashSet::from(["old".into()]),
            listing: Some(HashSet::new()),
            ..Default::default()
        };
        let first = [Friend {
            id: "one".into(),
            name: "One".into(),
            online: Some(true),
        }];
        let last = [Friend {
            id: "two".into(),
            name: "Two".into(),
            online: Some(false),
        }];
        state.receive_friends(&first, true).unwrap();
        assert!(!state.begin("one"));
        assert!(state.begin("old"));
        state.receive_friends(&last, false).unwrap();
        state.finish("old", false).unwrap();
        assert!(!state.begin("old"));
        assert!(state.begin("one"));
        assert!(state.begin("two"));
        assert!(state.receive_friends(&[], false).is_err());

        state.listing = Some(HashSet::new());
        state.receive_friends(&first, true).unwrap();
        assert!(state.receive_friends(&first, false).is_err());
    }

    #[test]
    fn invitations_require_listed_friends_and_retry_only_after_failure() {
        let mut state = Invitations {
            available: true,
            ..Default::default()
        };
        assert!(!state.begin("user"));
        state.friends.insert("user".into());
        assert!(state.begin("user"));
        assert!(!state.begin("user"));
        assert!(state.finish("stranger", true).is_err());
        state.finish("user", false).unwrap();
        assert!(state.begin("user"));
        state.finish("user", true).unwrap();
        assert!(!state.begin("user"));
    }
}
