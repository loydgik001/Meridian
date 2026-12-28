use multiplayer_sdk::{
    AccountMode, MAX_LINE, PROTOCOL, Request, Result, Role,
    capabilities::{
        Capabilities, Conditional, Forwarding, Implementation, LanCapabilities, MAX_PORTS,
        PortSelection, Purpose, RoomCapabilities,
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
    pub room: Conditional<RoomCapabilities>,
    #[serde(default)]
    pub forwarding: Conditional<Forwarding>,
    pub lan: Option<LanCapabilities>,
    #[serde(default)]
    pub invite_prefixes: BTreeMap<String, BTreeMap<String, String>>,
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
    avatar: Option<String>,
    anonymous: Option<String>,
}

impl Account {
    fn keys(&self) -> impl Iterator<Item = &String> {
        self.field.iter().chain(&self.avatar).chain(&self.anonymous)
    }

    fn validate(&self, fields: &[Field]) -> Result<()> {
        if !valid_name(&self.provider) || self.mode == AccountMode::Profile && self.field.is_none()
        {
            return Err("manifest");
        }
        for (key, kind) in [
            (self.anonymous.as_ref(), Kind::Toggle),
            (self.field.as_ref(), Kind::Text),
            (self.avatar.as_ref(), Kind::Image),
        ] {
            let Some(key) = key else { continue };
            let field = fields.iter().find(|f| &f.key == key).ok_or("manifest")?;
            if field.kind != kind
                || field.role.is_some()
                || field.scope == Some(Scope::Room)
                || kind == Kind::Text && field.default.len() > 256
            {
                return Err("manifest");
            }
            if kind == Kind::Text && self.mode != AccountMode::Profile {
                let toggle = self.anonymous.as_ref().ok_or("manifest")?;
                if field.when.len() != 1
                    || field.when.get(toggle).map(String::as_str) != Some("true")
                {
                    return Err("manifest");
                }
            } else if !field.when.is_empty()
                || kind == Kind::Image && self.mode != AccountMode::Profile
            {
                return Err("manifest");
            }
        }
        Ok(())
    }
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
    Image,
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
            Kind::Image => {
                Path::new(value).is_absolute() && value.to_ascii_lowercase().ends_with(".png")
            }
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

#[derive(Serialize)]
pub struct Resolved {
    pub room: RoomCapabilities,
    pub forwarding: Forwarding,
    pub lan: bool,
    pub options: HashMap<String, String>,
}

impl Manifest {
    pub fn purpose(&self, purpose: Purpose) -> Option<&str> {
        self.fields
            .iter()
            .find(|field| field.purpose == Some(purpose))
            .map(|field| field.key.as_str())
    }

    fn validate_capabilities(&self) -> Result<()> {
        for variants in [
            self.room
                .overrides
                .iter()
                .map(|r| &r.when)
                .collect::<Vec<_>>(),
            self.forwarding.overrides.iter().map(|r| &r.when).collect(),
        ] {
            if variants.len() > 32 {
                return Err("manifest");
            }
            for (index, when) in variants.iter().enumerate() {
                if variants[..index].iter().any(|earlier| {
                    earlier
                        .iter()
                        .all(|(key, value)| when.get(key) == Some(value))
                }) || when.iter().any(|(key, value)| {
                    !self.fields.iter().any(|field| {
                        field.key == *key
                            && field.role.is_none()
                            && !field.optional
                            && !field.live
                            && matches!(field.kind, Kind::Choice | Kind::Toggle)
                            && field.accepts(value)
                    })
                }) {
                    return Err("manifest");
                }
            }
        }
        for (prefix, values) in &self.invite_prefixes {
            if self.purpose(Purpose::InviteCode).is_none()
                || prefix.is_empty()
                || prefix.len() > 32
                || !prefix.bytes().all(|b| b.is_ascii_graphic())
                || values.is_empty()
                || values.iter().any(|(key, value)| {
                    !self.fields.iter().any(|f| {
                        f.key == *key
                            && f.kind == Kind::Choice
                            && f.role.is_none()
                            && !f.live
                            && f.accepts(value)
                    })
                })
            {
                return Err("manifest");
            }
        }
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
            if lan.when.len() > 1
                || lan.when.is_empty() && self.forwarding.variants().any(Forwarding::enabled)
            {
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
                    || mode.scope == Some(Scope::Room)
                    || mode.purpose.is_some()
                    || mode.choices.len() != 2
                    || !mode.choices.contains_key(value)
                {
                    return Err("manifest");
                }
            }
        }
        if self.forwarding.variants().any(|ports| {
            ports.remapping && !ports.approval
                || ports.approval && !ports.enabled()
                || ports.implementation == Implementation::Core && !ports.enabled()
                || !(1..=MAX_PORTS).contains(&ports.max_ports)
                || ports.port_selection != PortSelection::Deferred && !ports.enabled()
                || ports.extra_ports
                    && (ports.port_selection != PortSelection::Fixed
                        || ports.implementation != Implementation::Core)
        }) || self.room.variants().any(|room| {
            (self.capabilities.avatars || room.moderation || room.latency) && !room.members
                || room.implementation == Implementation::Core
                    && room.password
                    && self.purpose(Purpose::RoomPassword).is_none()
        }) || self.capabilities.lobby_browser && self.purpose(Purpose::InviteCode).is_none()
            || self.capabilities.relay_selection
                != self.fields.iter().any(|f| f.kind == Kind::Relay)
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

    fn identify_invite(&self, role: Role, values: &mut HashMap<String, String>) {
        if role == Role::Join
            && let Some(code) = self
                .purpose(Purpose::InviteCode)
                .and_then(|key| values.get(key))
            && let Some((_, patch)) = self
                .invite_prefixes
                .iter()
                .filter(|(prefix, _)| code.trim().starts_with(prefix.as_str()))
                .max_by_key(|(prefix, _)| prefix.len())
        {
            values.extend(patch.clone());
        }
    }

    pub fn resolve(&self, role: Role, mut values: HashMap<String, String>) -> Result<Resolved> {
        self.identify_invite(role, &mut values);
        let mut options = HashMap::new();
        for f in &self.fields {
            if matches!(f.kind, Kind::Choice | Kind::Toggle) && f.active(Some(role), &options) {
                let value = values.remove(&f.key).unwrap_or_else(|| f.default.clone());
                if !f.accepts(&value) {
                    return Err("config");
                }
                options.insert(f.key.clone(), value);
            }
        }
        Ok(Resolved {
            options: options.clone(),
            ..self.capabilities_for(&options)
        })
    }

    fn capabilities_for(&self, values: &HashMap<String, String>) -> Resolved {
        let lan = self
            .lan
            .as_ref()
            .is_some_and(|lan| lan.when.iter().all(|(k, v)| values.get(k) == Some(v)));
        let get = |k: &str| values.get(k).map(String::as_str);
        Resolved {
            options: HashMap::new(),
            room: self.room.resolve(get),
            forwarding: if lan {
                Forwarding::default()
            } else {
                self.forwarding.resolve(get)
            },
            lan,
        }
    }

    // Resolve once before creating a session, so its commands and events share one set of capabilities.
    pub fn select_transport(&mut self, request: &mut Request, adapter: &BTreeMap<String, String>) {
        let resolved = self.capabilities_for(&request.config);
        self.room.base = resolved.room;
        self.forwarding.base = resolved.forwarding;
        if resolved.lan
            && let Some(lan) = &self.lan
            && lan.implementation == Implementation::Core
        {
            request.lan = true;
            apply_adapter(request, adapter, lan.default_mtu.unwrap_or(1280));
        }
        request.forwarding = (self.forwarding.implementation == Implementation::Core)
            .then_some(self.forwarding.base);
        request.room = (self.room.implementation == Implementation::Core).then_some(self.room.base);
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
                || field.purpose == Some(Purpose::RoomPassword) && !self.room.password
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

    fn is_player_field(&self, key: &str) -> bool {
        self.account
            .as_ref()
            .is_some_and(|account| account.keys().any(|k| k == key))
    }

    fn accepts_value(&self, field: &Field, value: &str) -> bool {
        field.accepts(value)
            && (field.kind != Kind::Text || value.len() <= 256 || !self.is_player_field(&field.key))
    }

    pub fn validate_player(&self, values: &HashMap<String, String>) -> Result<()> {
        if values.is_empty() {
            return Err("config");
        }
        for (key, value) in values {
            let field = self
                .fields
                .iter()
                .find(|field| field.key == *key)
                .ok_or("config")?;
            if !self.is_player_field(key) || !self.accepts_value(field, value) {
                return Err("config");
            }
        }
        Ok(())
    }

    pub fn load_player(
        &self,
        profile: Option<&crate::settings::Profile>,
        config: &mut HashMap<String, String>,
    ) {
        if let (Some(account), Some(profile)) = (&self.account, profile) {
            for key in account.keys() {
                if let Some(value) = profile.config.get(key) {
                    config.entry(key.clone()).or_insert_with(|| value.clone());
                }
            }
        }
    }

    // Room activation may complete after a separate player edit or use a one-off CLI name.
    pub fn retain_player(
        &self,
        current: Option<&crate::settings::Profile>,
        room: &mut crate::settings::Profile,
    ) {
        let Some(account) = &self.account else { return };
        for key in account.keys() {
            if let Some(value) = current.and_then(|profile| profile.config.get(key)) {
                room.config.insert(key.clone(), value.clone());
            } else {
                room.config.remove(key);
            }
        }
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
                    && self.accepts_value(field, value)
                    && (!preset || !self.is_player_field(key))
                    && (preset || core.remember_room || field.scope != Some(Scope::Room))
            })
        });
        if !preset {
            profile.plan = core.remembered(std::mem::take(&mut profile.plan));
        }
        profile
            .plan
            .manual
            .retain(|p| self.forwarding.variants().any(|f| f.supports(p.protocol)));
    }

    pub fn forget_room(&self, profile: &mut crate::settings::Profile) {
        for field in &self.fields {
            if field.scope == Some(Scope::Room) {
                profile.config.remove(&field.key);
            }
        }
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
            self.is_player_field(key)
                || self
                    .fields
                    .iter()
                    .any(|f| f.scope == Some(Scope::Room) && f.key == *key)
        });
        profile.config.extend(
            options
                .into_iter()
                .filter(|(key, _)| !self.is_player_field(key)),
        );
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
                    Purpose::RoomProtocol
                        if f.kind == Kind::Choice
                            && !f.live
                            && !f.optional
                            && f.role.is_none()
                            && f.when.is_empty() => {}
                    Purpose::RoomName if f.kind == Kind::Text && f.role != Some(Role::Join) => (),
                    Purpose::RoomPassword
                        if f.kind == Kind::Secret
                            && m.room.variants().any(|room| room.password) => {}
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
        if let Some(account) = &m.account {
            account.validate(&m.fields)?;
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
        self.identify_invite(request.role, &mut request.config);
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
        let password = match role {
            Some(role) => self.resolve(role, values.clone())?.room.password,
            None => false,
        };
        let mut saved = HashMap::new();
        let mut active = HashMap::new();
        for field in &self.fields {
            if role.is_none() && field.scope == Some(Scope::Room) {
                // Plugin settings can depend on the selected protocol via another choice.
                if field.purpose == Some(Purpose::RoomProtocol) {
                    let protocol = values
                        .remove(&field.key)
                        .unwrap_or_else(|| field.default.clone());
                    if !field.accepts(&protocol) {
                        return Err("config");
                    }
                    active.insert(field.key.clone(), protocol);
                }
                continue;
            }
            let value = values
                .remove(&field.key)
                .unwrap_or_else(|| field.default.clone());
            if field.purpose == Some(Purpose::RoomPassword) && !password {
                continue;
            }
            if saving
                && (field.kind == Kind::Secret
                    || value.is_empty() && !field.optional && self.is_player_field(&field.key)
                    || role.is_some() && value.is_empty() && field.role == Some(Role::Join))
            {
                continue;
            }
            let visible = field.active(role, &active);
            let valid = self.accepts_value(field, &value);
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
    use crate::{
        plan::Plan,
        settings::{Core, Profile, Settings},
    };

    fn room_plugin() -> Manifest {
        toml::from_str(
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
        .unwrap()
    }

    #[test]
    fn latency_requires_members_and_is_only_sent_to_opted_in_core_rooms() {
        let mut plugin = room_plugin();
        plugin.room.base.latency = true;
        assert_eq!(plugin.validate_capabilities(), Err("manifest"));
        plugin.room.base.members = true;
        plugin.validate_capabilities().unwrap();
        let mut request = serde_json::from_value(serde_json::json!({
            "protocol": 1, "plugin": "custom", "role": "join", "config": {}
        }))
        .unwrap();
        plugin.select_transport(&mut request, &BTreeMap::new());
        assert!(request.room.is_none());

        plugin.room.base.implementation = Implementation::Core;
        for enabled in [true, false] {
            plugin.room.base.latency = enabled;
            plugin.select_transport(&mut request, &BTreeMap::new());
            let wire = serde_json::to_value(&request).unwrap();
            assert_eq!(
                wire["room"].get("latency"),
                enabled.then_some(&serde_json::Value::Bool(true))
            );
        }
    }

    #[test]
    fn player_is_independent_of_room_memory_presets_and_pending_rooms() {
        let mut manifest = room_plugin();
        let account: Account = toml::from_str(
            r#"provider="local"
            name="name"
            mode="profile"
            field="player""#,
        )
        .unwrap();
        account.validate(&manifest.fields).unwrap();
        manifest.account = Some(account);
        assert!(manifest.options(HashMap::new()).unwrap().is_empty());
        let too_long = HashMap::from([("player".into(), "名".repeat(86))]);
        assert_eq!(manifest.validate_player(&too_long), Err("config"));
        let player = HashMap::from([("player".into(), "Alex".into())]);
        manifest.validate_player(&player).unwrap();
        assert_eq!(
            manifest.validate_player(&HashMap::from([("title".into(), "oops".into())])),
            Err("config")
        );
        let mut saved = Profile {
            role: Role::Host,
            config: BTreeMap::from([
                ("player".into(), "Alex".into()),
                ("title".into(), "Game".into()),
            ]),
            plan: Plan::default(),
        };
        let mut preset = saved.clone();
        let core = Core {
            remember_room: false,
            ..Core::default()
        };
        manifest.restore(&mut preset, &core, true);
        assert_eq!(
            preset.config,
            BTreeMap::from([("title".into(), "Game".into())])
        );
        manifest.restore(&mut saved, &core, false);
        manifest.merge_options(&mut saved, HashMap::new());
        let mut values = HashMap::new();
        manifest.load_player(Some(&saved), &mut values);
        assert_eq!(values, player);
        saved.config.insert("player".into(), "New name".into());
        preset.config.insert("player".into(), "Old name".into());
        manifest.retain_player(Some(&saved), &mut preset);
        assert_eq!(preset.config["player"], "New name");
    }

    #[test]
    fn options_and_joining_do_not_replace_host_ports_or_room_drafts() {
        let plugin = room_plugin();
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
    fn disabling_room_memory_forgets_all_plugin_plans_but_keeps_presets_and_options() {
        let plugin = room_plugin();
        let profile: Profile = serde_json::from_value(serde_json::json!({
            "role": "host", "config": {"player": "Alex", "title": "Match"},
            "plan": {
                "manual": [{"protocol":"tcp", "address":"127.0.0.1", "port":7777, "exposed":7777}],
                "track": ["C:/Raft.exe"], "exclude": "9000-9010"
            }
        }))
        .unwrap();
        let assert_empty = |plan: &Plan| {
            assert!(plan.manual.is_empty());
            assert!(plan.track.is_empty());
            assert!(plan.exclude.is_empty());
        };
        let mut settings = Settings::default();
        settings.save(&plugin, profile.clone());
        settings.plugins.insert("other".into(), profile.clone());
        let preset = settings.presets.entry(plugin.id.clone()).or_default();
        preset.insert("preset".into(), profile.clone());
        settings.set_preferences(
            Core {
                remember_room: false,
                ..Default::default()
            },
            [&plugin],
        );
        assert!(!settings.plugins[&plugin.id].config.contains_key("title"));
        for saved in settings.plugins.values() {
            assert_empty(&saved.plan);
            assert_eq!(saved.config["player"], "Alex");
        }
        let mut preset = settings.presets[&plugin.id]["preset"].clone();
        plugin.restore(&mut preset, &settings.core, true);
        assert_eq!(preset.config["title"], "Match");
        assert_eq!(preset.plan.track, ["C:/Raft.exe"]);
        assert_eq!(preset.plan.manual, profile.plan.manual);
        assert_eq!(preset.plan.exclude, profile.plan.exclude);

        // Simulate a profile saved by an engine that still used rememberPorts=all.
        settings.plugins.insert(plugin.id.clone(), profile.clone());
        let mut draft = profile.clone();
        plugin.restore(&mut draft, &settings.core, false);
        assert_eq!(draft.config["player"], "Alex");
        assert!(!draft.config.contains_key("title"));
        assert_empty(&draft.plan);
        draft.role = Role::Join;
        assert_empty(&settings.save(&plugin, draft).plan);
        assert_empty(&settings.save(&plugin, profile.clone()).plan);
        settings.plugins.insert("other".into(), profile);
        settings.set_preferences(Core::default(), [&plugin]);
        assert!(!settings.plugins[&plugin.id].config.contains_key("title"));
        assert_empty(&settings.plugins["other"].plan);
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
    fn invite_selects_a_fixed_primary_without_inheriting_the_saved_lan_mode() {
        let plugin: Manifest = toml::from_str(r#"
            protocol = 1
            id = "overlay"
            name = "name"
            description = "description"
            entry = { type = "exe", path = "peer.exe" }
            invite_prefixes = { "X/" = { format = "compat" } }
            lan = { implementation = "core", when = { network = "lan" } }
            fields = [
                {key="format", kind="choice", label="protocol", purpose="room_protocol", scope="room", default="native", choices={native="native", compat="compat"}},
                {key="network", kind="choice", label="mode", default="ports", choices={lan="lan", ports="ports"}, when={format="native"}},
                {key="bind", kind="text", label="bind", when={network="ports"}, default="127.0.0.1"},
                {key="access", kind="secret", label="code", purpose="invite_code", scope="room", role="join"}
            ]
            [room]
            members = true
            moderation = true
            [[room.overrides]]
            when = {format="compat"}
            moderation = false
            [forwarding]
            implementation = "core"
            tcp = true
            udp = true
            [[forwarding.overrides]]
            when = {format="compat"}
            udp = false
            port_selection = "fixed"
            max_ports = 1
            extra_ports = true
        "#).unwrap();
        plugin.validate_capabilities().unwrap();
        assert_eq!(
            plugin
                .options(HashMap::from([("bind".into(), String::new())]))
                .unwrap_err(),
            "config"
        );
        let saved = plugin
            .options(HashMap::from([("format".into(), "compat".into())]))
            .unwrap();
        assert!(!saved.contains_key("format"));
        let mut request: Request = serde_json::from_value(serde_json::json!({
            "protocol":1,"plugin":"overlay","role":"join",
            "config":{"network":"lan","access":"X/1234"}
        }))
        .unwrap();
        let resolved = plugin
            .resolve(request.role, request.config.clone())
            .unwrap();
        assert!(!resolved.lan && !resolved.room.moderation && resolved.room.members);
        assert_eq!(resolved.forwarding.check_count(0), Err("portsRequired"));
        assert_eq!(resolved.forwarding.check_count(2), Err("portsLimit"));
        assert!(resolved.forwarding.tcp && !resolved.forwarding.udp);
        assert!(resolved.forwarding.editable().udp);
        plugin.configure(&mut request, false).unwrap();
        assert_eq!(request.config["format"], "compat");
        assert!(!request.config.contains_key("network"));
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
