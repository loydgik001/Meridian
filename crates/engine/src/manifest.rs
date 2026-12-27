use multiplayer_sdk::{
    AccountMode, MAX_LINE, PROTOCOL, Request, Result, Role,
    capabilities::{
        Capabilities, Forwarding, Implementation, LanCapabilities, Purpose, RoomCapabilities,
    },
    valid_version,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::Read,
    path::Path,
    sync::LazyLock,
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    protocol: u8,
    pub id: String,
    version: Option<String>,
    icon: Option<String>,
    pub entry: Entry,
    name: Label,
    description: Label,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub room: RoomCapabilities,
    #[serde(default)]
    pub forwarding: Forwarding,
    pub lan: Option<LanCapabilities>,
    pub account: Option<Account>,
    #[serde(default)]
    fields: Vec<Field>,
    #[serde(default)]
    errors: HashMap<String, Label>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    #[serde(rename = "type")]
    pub kind: EntryKind,
    pub path: String,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Exe,
    Dll,
}

#[derive(Deserialize, Serialize)]
#[serde(from = "String")]
struct Label {
    #[serde(skip_serializing)]
    key: String,
    zh: String,
    en: String,
}

impl From<String> for Label {
    fn from(key: String) -> Self {
        Self {
            key,
            zh: String::new(),
            en: String::new(),
        }
    }
}

pub fn read_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let mut text = String::new();
    File::open(path)
        .and_then(|f| f.take(MAX_LINE + 1).read_to_string(&mut text))
        .map_err(|_| "manifest")?;
    if text.len() > MAX_LINE as usize {
        return Err("manifest");
    }
    toml::from_str(&text).map_err(|_| "manifest")
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub provider: String,
    name: Label,
    pub mode: AccountMode,
    field: Option<String>,
    anonymous: Option<String>,
}

impl Label {
    fn resolve(
        &mut self,
        zh: &HashMap<String, String>,
        en: &HashMap<String, String>,
    ) -> Result<()> {
        for (dictionary, slot) in [(zh, &mut self.zh), (en, &mut self.en)] {
            let value = dictionary
                .get(&self.key)
                .filter(|v| !v.trim().is_empty() && v.len() <= 1024)
                .ok_or("manifest")?;
            slot.clone_from(value);
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    scope: Option<Scope>,
    purpose: Option<Purpose>,
    key: String,
    label: Label,
    kind: Kind,
    role: Option<Role>,
    hint: Option<Label>,
    group: Option<Label>,
    min: Option<i32>,
    max: Option<i32>,
    #[serde(default)]
    live: bool,
    #[serde(default)]
    optional: bool,
    #[serde(default)]
    default: String,
    #[serde(default)]
    choices: BTreeMap<String, Label>,
    #[serde(default)]
    when: HashMap<String, String>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Scope {
    Room,
    Settings,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Text,
    Integer,
    Relay,
    Secret,
    File,
    Port,
    Choice,
    Toggle,
}

pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

impl Field {
    fn resolve_labels(
        &mut self,
        zh: &HashMap<String, String>,
        en: &HashMap<String, String>,
    ) -> Result<()> {
        self.label.resolve(zh, en)?;
        for label in self
            .choices
            .values_mut()
            .chain(self.hint.iter_mut())
            .chain(self.group.iter_mut())
        {
            label.resolve(zh, en)?;
        }
        Ok(())
    }

    fn active(&self, role: Option<Role>, config: &HashMap<String, String>) -> bool {
        (role.is_none() || self.role.is_none() || self.role == role)
            && self.when.iter().all(|(k, v)| config.get(k) == Some(v))
    }

    fn accepts(&self, value: &str) -> bool {
        if value.is_empty() {
            return self.optional;
        }
        if value.len() > 4096 || value.chars().any(char::is_control) {
            return false;
        }
        match self.kind {
            Kind::Port => value.parse::<std::num::NonZeroU16>().is_ok(),
            Kind::Integer => value.parse::<i32>().is_ok_and(|n| {
                self.min.is_none_or(|min| n >= min) && self.max.is_none_or(|max| n <= max)
            }),
            Kind::Relay => valid_name(value),
            Kind::Toggle => matches!(value, "true" | "false"),
            Kind::Choice => self.choices.contains_key(value),
            Kind::File => {
                Path::new(value).is_absolute() && value.to_ascii_lowercase().ends_with(".exe")
            }
            Kind::Text | Kind::Secret => !value.trim().is_empty(),
        }
    }
}

fn valid_icon(root: &Path, file: &str) -> bool {
    if !file.strip_suffix(".png").is_some_and(valid_name) {
        return false;
    }
    let path = root.join(file);
    if !path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= 512 * 1024)
    {
        return false;
    }
    let mut header = [0u8; 24];
    File::open(path)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_ok()
        && header.starts_with(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR")
        && header[16..]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|dim| (1..=1024).contains(&u32::from_be_bytes(*dim)))
}

pub static ADAPTER_FIELDS: LazyLock<Vec<Field>> = LazyLock::new(|| {
    #[derive(Deserialize)]
    struct Schema {
        fields: Vec<Field>,
    }
    let mut schema: Schema = toml::from_str(include_str!("manifest/adapter/fields.toml")).unwrap();
    let zh = toml::from_str(include_str!("manifest/adapter/zh.toml")).unwrap();
    let en = toml::from_str(include_str!("manifest/adapter/en.toml")).unwrap();
    for field in &mut schema.fields {
        field.resolve_labels(&zh, &en).unwrap();
    }
    schema.fields
});

pub fn validate_adapter(settings: &BTreeMap<String, String>) -> Result<()> {
    for (key, value) in settings {
        let field = ADAPTER_FIELDS
            .iter()
            .find(|field| field.key == *key)
            .ok_or("config")?;
        if !field.accepts(value) {
            return Err("config");
        }
        if matches!(key.as_str(), "blockPorts" | "allowPorts") && !value.is_empty() {
            for rule in value.split(',') {
                multiplayer_sdk::capabilities::lan_port_range(rule)?;
            }
        }
    }
    Ok(())
}

fn apply_adapter(request: &mut Request, settings: &BTreeMap<String, String>, default_mtu: u16) {
    for field in ADAPTER_FIELDS.iter() {
        if field.active(Some(request.role), &request.config) {
            let value = settings.get(&field.key).unwrap_or(&field.default);
            let value = if field.key == "mtu" && value.is_empty() {
                default_mtu.to_string()
            } else {
                value.clone()
            };
            request.config.insert(field.key.clone(), value);
        }
    }
}

impl Manifest {
    pub fn purpose(&self, purpose: Purpose) -> Option<&str> {
        self.fields
            .iter()
            .find(|field| field.purpose == Some(purpose))
            .map(|field| field.key.as_str())
    }

    fn validate_capabilities(&self) -> Result<()> {
        let ports = &self.forwarding;
        if let Some(lan) = &self.lan {
            if lan.default_mtu.is_some_and(|mtu| {
                lan.implementation != Implementation::Core || !(576..=1500).contains(&mtu)
            }) || lan.implementation == Implementation::Core
                && self
                    .fields
                    .iter()
                    .any(|f| ADAPTER_FIELDS.iter().any(|a| f.key == a.key))
            {
                return Err("manifest");
            }
            if lan.when.len() > 1 || lan.when.is_empty() && ports.enabled() {
                return Err("manifest");
            }
            if let Some((key, value)) = lan.when.first_key_value() {
                let mode = self
                    .fields
                    .iter()
                    .find(|field| field.key == *key)
                    .ok_or("manifest")?;
                if mode.kind != Kind::Choice
                    || mode.role.is_some()
                    || mode.live
                    || mode.optional
                    || !mode.when.is_empty()
                    || mode.scope == Some(Scope::Room)
                    || mode.purpose.is_some()
                    || mode.choices.len() != 2
                    || !mode.choices.contains_key(value)
                {
                    return Err("manifest");
                }
            }
        }
        if ports.remapping && !ports.approval
            || ports.approval && !ports.enabled()
            || ports.implementation == Implementation::Core && !ports.enabled()
            || (self.capabilities.avatars || self.room.moderation) && !self.room.members
            || self.capabilities.lobby_browser && self.purpose(Purpose::InviteCode).is_none()
            || self.capabilities.relay_selection
                != self.fields.iter().any(|f| f.kind == Kind::Relay)
            || self.room.implementation == Implementation::Core
                && self.room.password
                && self.purpose(Purpose::RoomPassword).is_none()
        {
            return Err("manifest");
        }
        Ok(())
    }

    pub fn network_mode<'a>(&self, request: &'a Request) -> Option<&'a str> {
        let (key, _) = self.lan.as_ref()?.when.first_key_value()?;
        request.config.get(key).map(String::as_str)
    }

    pub fn supports_network_mode(&self, mode: &str) -> bool {
        self.lan
            .as_ref()
            .and_then(|lan| lan.when.first_key_value())
            .is_some_and(|(key, _)| {
                self.fields
                    .iter()
                    .any(|field| field.key == *key && field.choices.contains_key(mode))
            })
    }

    // Resolve once before creating a session, so its commands and events share one set of capabilities.
    pub fn select_transport(&mut self, request: &mut Request, adapter: &BTreeMap<String, String>) {
        if let Some(lan) = &self.lan
            && lan
                .when
                .iter()
                .all(|(key, value)| request.config.get(key) == Some(value))
        {
            request.lan = lan.implementation == Implementation::Core;
            if request.lan {
                apply_adapter(request, adapter, lan.default_mtu.unwrap_or(1280));
            }
            self.forwarding = Forwarding::default();
        }
        request.forwarding =
            (self.forwarding.implementation == Implementation::Core).then_some(self.forwarding);
        request.room = (self.room.implementation == Implementation::Core).then_some(self.room);
        if request.room.is_some() || request.forwarding.is_some() || request.lan {
            request.purposes = self
                .fields
                .iter()
                .filter_map(|field| field.purpose.map(|p| (p, field.key.clone())))
                .collect();
        }
    }

    pub fn anonymous<'a>(&self, value: impl FnOnce(&str) -> Option<&'a String>) -> bool {
        let Some(key) = self.account.as_ref().and_then(|a| a.anonymous.as_ref()) else {
            return false;
        };
        match value(key) {
            Some(setting) => setting == "true",
            None => self
                .fields
                .iter()
                .any(|f| f.key == *key && f.default == "true"),
        }
    }

    pub fn validate_changes(
        &self,
        request: &Request,
        config: &HashMap<String, String>,
    ) -> Result<()> {
        if request.role != Role::Host || config.is_empty() {
            return Err("config");
        }
        for (key, value) in config {
            let field = self
                .fields
                .iter()
                .find(|field| field.key == *key)
                .ok_or("config")?;
            if !field.live
                || !field.accepts(value)
                || field
                    .when
                    .iter()
                    .any(|(k, v)| config.get(k).or_else(|| request.config.get(k)) != Some(v))
            {
                return Err("config");
            }
        }
        Ok(())
    }

    pub fn restore(
        &self,
        profile: &mut crate::settings::Profile,
        core: &crate::settings::Core,
        preset: bool,
    ) {
        profile.config.retain(|key, value| {
            self.fields.iter().any(|field| {
                field.key == *key
                    && field.kind != Kind::Secret
                    && field.accepts(value)
                    && (preset || core.remember_room || field.scope != Some(Scope::Room))
            })
        });
        if !preset {
            profile.plan = core.remembered(std::mem::take(&mut profile.plan));
        }
        profile
            .plan
            .manual
            .retain(|p| self.forwarding.supports(p.protocol));
    }

    pub fn apply_live(
        &self,
        profile: &mut crate::settings::Profile,
        patch: &HashMap<String, String>,
    ) {
        for field in &self.fields {
            if field.live
                && field.kind != Kind::Secret
                && let Some(value) = patch.get(&field.key)
            {
                profile.config.insert(field.key.clone(), value.clone());
            }
        }
    }

    pub fn merge_options(
        &self,
        profile: &mut crate::settings::Profile,
        options: HashMap<String, String>,
    ) {
        profile.config.retain(|key, _| {
            self.fields
                .iter()
                .any(|f| f.scope == Some(Scope::Room) && f.key == *key)
        });
        profile.config.extend(options);
    }

    pub fn load(path: &Path) -> Result<Self> {
        let root = path.parent().ok_or("manifest")?;
        let mut m: Self = read_toml(path)?;
        let extension = match m.entry.kind {
            EntryKind::Exe => ".exe",
            EntryKind::Dll => ".dll",
        };
        if m.protocol != PROTOCOL
            || !valid_name(&m.id)
            || m.version.as_deref().is_some_and(|v| !valid_version(v))
            || !m.entry.path.strip_suffix(extension).is_some_and(valid_name)
            || m.fields.len() > 64
            || m.icon.as_ref().is_some_and(|file| !valid_icon(root, file))
            || !root.join(&m.entry.path).is_file()
        {
            return Err("manifest");
        }
        m.validate_capabilities()?;
        let zh = read_toml(&root.join("lang/zh.toml"))?;
        let en = read_toml(&root.join("lang/en.toml"))?;
        m.name.resolve(&zh, &en)?;
        m.description.resolve(&zh, &en)?;
        for label in m.errors.values_mut() {
            label.resolve(&zh, &en)?;
        }
        if let Some(a) = &mut m.account {
            a.name.resolve(&zh, &en)?;
        }
        let mut keys = HashSet::new();
        let mut purposes = HashSet::new();
        for f in &mut m.fields {
            if f.scope.is_none() && (f.role.is_some() || f.kind == Kind::Port) {
                f.scope = Some(Scope::Room);
            }
            if let Some(purpose) = f.purpose {
                if !purposes.insert(purpose) || f.scope == Some(Scope::Settings) {
                    return Err("manifest");
                }
                f.scope = Some(Scope::Room);
                match purpose {
                    Purpose::InviteCode if f.kind == Kind::Secret && f.role == Some(Role::Join) => {
                    }
                    Purpose::RoomName if f.kind == Kind::Text && f.role != Some(Role::Join) => (),
                    Purpose::RoomPassword if f.kind == Kind::Secret && m.room.password => (),
                    _ => return Err("manifest"),
                }
            }
            f.resolve_labels(&zh, &en)?;
            if !valid_name(&f.key)
                || f.live && (f.scope != Some(Scope::Room) || f.role == Some(Role::Join))
                || f.min.zip(f.max).is_some_and(|(min, max)| min > max)
                || (f.min.is_some() || f.max.is_some()) && f.kind != Kind::Integer
                || f.when.keys().any(|k| !keys.contains(k))
                || !keys.insert(f.key.clone())
                || (f.kind == Kind::Choice) == f.choices.is_empty()
                || f.choices.keys().any(|k| !valid_name(k))
                || (f.kind == Kind::Secret && !f.default.is_empty())
                || ((!f.default.is_empty() || matches!(f.kind, Kind::Choice | Kind::Toggle))
                    && !f.accepts(&f.default))
            {
                return Err("manifest");
            }
        }
        if let Some(a) = &m.account
            && (!valid_name(&a.provider)
                || a.anonymous.as_ref().is_some_and(|key| {
                    !m.fields.iter().any(|f| {
                        f.key == *key
                            && f.kind == Kind::Toggle
                            && f.role.is_none()
                            && f.when.is_empty()
                    })
                })
                || a.mode == AccountMode::Profile
                    && !m
                        .fields
                        .iter()
                        .any(|f| Some(&f.key) == a.field.as_ref() && f.kind == Kind::Text))
        {
            return Err("manifest");
        }
        Ok(m)
    }

    pub fn configure(
        &self,
        request: &mut Request,
        saving: bool,
    ) -> Result<HashMap<String, String>> {
        if request.protocol != PROTOCOL
            || request.plugin != self.id
            || !request.purposes.is_empty()
            || request.lan
            || request.room.is_some()
            || request.forwarding.is_some()
        {
            return Err("protocol");
        }
        self.values(&mut request.config, Some(request.role), saving)
    }

    pub fn options(&self, mut values: HashMap<String, String>) -> Result<HashMap<String, String>> {
        self.values(&mut values, None, true)
    }

    fn values(
        &self,
        values: &mut HashMap<String, String>,
        role: Option<Role>,
        saving: bool,
    ) -> Result<HashMap<String, String>> {
        let mut saved = HashMap::new();
        let mut active = HashMap::new();
        for field in &self.fields {
            if role.is_none() && field.scope == Some(Scope::Room) {
                continue;
            }
            let value = values
                .remove(&field.key)
                .unwrap_or_else(|| field.default.clone());
            if saving
                && (field.kind == Kind::Secret
                    || role.is_some() && value.is_empty() && field.role == Some(Role::Join))
            {
                continue;
            }
            let visible = field.active(role, &active);
            let valid = field.accepts(&value);
            if visible && !valid {
                return Err(if matches!(field.kind, Kind::Port) {
                    "ports"
                } else {
                    "config"
                });
            }
            if field.kind != Kind::Secret && valid {
                saved.insert(field.key.clone(), value.clone());
            }
            if visible {
                active.insert(field.key.clone(), value);
            }
        }
        if role.is_none() && !values.is_empty() {
            return Err("config");
        }
        *values = active;
        Ok(saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn options_and_joining_do_not_replace_host_ports_or_room_drafts() {
        use crate::{
            plan::Plan,
            settings::{Profile, Settings},
        };
        let plugin: Manifest = toml::from_str(
            r#"
            protocol = 1
            id = "custom"
            name = "name"
            description = "description"
            entry = {type="exe", path="test.exe"}
            forwarding = {tcp=true}
            fields = [
                { key="player", kind="text", label="name" },
                { key="token", kind="secret", label="token" },
                { key="title", kind="text", label="title", role="host", scope="room" }
            ]
        "#,
        )
        .unwrap();
        let mut settings = Settings::default();
        let mut profile = Profile {
            role: Role::Host,
            config: BTreeMap::from([("title".into(), "Match".into())]),
            plan: Plan {
                track: vec!["C:/game.exe".into()],
                ..Default::default()
            },
        };
        let mut options = HashMap::from([
            ("player".into(), "Alex".into()),
            ("token".into(), "secret".into()),
        ]);
        plugin.merge_options(&mut profile, plugin.options(options.clone()).unwrap());
        assert_eq!(profile.config["title"], "Match");
        assert_eq!(profile.config["player"], "Alex");
        assert!(!profile.config.contains_key("token"));
        options.insert("title".into(), "Draft".into());
        assert_eq!(plugin.options(options).unwrap_err(), "config");
        let mut join = settings.save(&plugin, profile);
        join.role = Role::Join;
        join.plan = Plan::default();
        assert_eq!(settings.save(&plugin, join).plan.track, ["C:/game.exe"]);
    }

    #[test]
    fn config_is_scoped_by_role_and_choice_and_excludes_secrets() {
        let m: Manifest = toml::from_str(
            r#"
            protocol = 1
            id = "x"
            name = "name"
            description = "description"
            entry = { type = "exe", path = "x.exe" }
            fields = [
                { key = "server", label = "server", kind = "text" },
                { key = "password", label = "password", kind = "secret" },
                { key = "extra", label = "extra", kind = "port", when = { server = "custom" } },
                { key = "port", label = "port", kind = "port", role = "host" }
            ]
        "#,
        )
        .unwrap();
        let mut r = Request {
            protocol: 1,
            plugin: "x".into(),
            role: Role::Join,
            ports: vec![],
            lan: false,
            purposes: HashMap::new(),
            room: None,
            forwarding: None,
            config: HashMap::from([
                ("server".into(), "default".into()),
                ("password".into(), "test".into()),
                ("extra".into(), "11".into()),
            ]),
        };
        let saved = m.configure(&mut r, false).unwrap();
        assert!(!saved.contains_key("password"));
        assert!(!r.config.contains_key("extra"));
        r.role = Role::Host;
        assert_eq!(m.configure(&mut r, false).unwrap_err(), "ports");
    }

    #[test]
    fn lan_choice_scopes_the_forwarder_and_its_settings_to_the_session() {
        let manifest = r#"
            protocol = 1
            id = "overlay"
            name = "name"
            description = "description"
            entry = { type = "exe", path = "peer.exe" }
            forwarding = { implementation = "core", tcp = true, approval = true }
            lan = { implementation = "core", default_mtu = 1200, when = { network = "adapter" } }
            fields = [
                { key = "network", label = "network", kind = "choice", choices = { adapter = "lan", direct = "ports" }, default = "direct" },
                { key = "access", label = "access", kind = "secret", purpose = "invite_code", role = "join" },
                { key = "bind", label = "bind", kind = "text", when = { network = "direct" } }
            ]
        "#;
        for lan in [true, false] {
            let mut plugin: Manifest = toml::from_str(manifest).unwrap();
            plugin.validate_capabilities().unwrap();
            assert!(plugin.supports_network_mode("adapter"));
            assert!(plugin.supports_network_mode("direct"));
            assert!(!plugin.supports_network_mode("lan"));
            let mut request: Request = serde_json::from_value(serde_json::json!({
                "protocol": 1, "plugin": "overlay", "role": "join",
                "config": {"access": "example", "bind": "127.0.0.1", "mtu": "1499"}
            }))
            .unwrap();
            if lan {
                request.config.insert("network".into(), "adapter".into());
            }
            let saved = plugin.configure(&mut request, false).unwrap();
            plugin.select_transport(&mut request, &BTreeMap::new());
            assert!(!saved.contains_key("access"));
            assert!(!saved.contains_key("mtu"));
            assert_eq!(request.lan, lan);
            assert_eq!(request.purpose(Purpose::InviteCode), Some("access"));
            assert_eq!(request.forwarding.is_some(), !lan);
            assert_eq!(plugin.forwarding.approval, !lan);
            assert_eq!(request.config.contains_key("bind"), !lan);
            assert_eq!(request.value("mtu").ok(), lan.then_some("1200"));
            if lan {
                let mut settings = BTreeMap::from([
                    ("mtu".into(), "1430".into()),
                    ("subnet".into(), "70".into()),
                    ("firewall".into(), "false".into()),
                    ("blockPorts".into(), "tcp:7777".into()),
                ]);
                validate_adapter(&settings).unwrap();
                let mut guest = serde_json::from_value(serde_json::json!({
                    "protocol":1,"plugin":"overlay","role":"join","config":{}
                }))
                .unwrap();
                apply_adapter(&mut guest, &settings, 1280);
                assert_eq!(guest.value("mtu"), Ok("1430"));
                for key in ["subnet", "allowOnly", "blockPorts", "blockNames"] {
                    assert!(!guest.config.contains_key(key));
                }
                settings.insert("blockPorts".into(), "udp:100-1".into());
                assert_eq!(validate_adapter(&settings), Err("lanPorts"));
            }
        }
    }
}
