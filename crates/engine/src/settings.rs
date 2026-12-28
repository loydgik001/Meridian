use crate::plan::Plan;
use multiplayer_sdk::{Result, Role};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::Path,
};

#[derive(Serialize, Deserialize, Default)]
pub struct Settings {
    pub selected: String,
    #[serde(default)]
    pub history: Vec<HistoryEntry>,
    #[serde(default)]
    pub disabled: BTreeSet<String>,
    #[serde(default)]
    pub core: Core,
    #[serde(default)]
    pub adapter: BTreeMap<String, String>,
    #[serde(default)]
    pub presets: BTreeMap<String, BTreeMap<String, Profile>>,
    pub plugins: BTreeMap<String, Profile>,
}

const HISTORY_LIMIT: usize = 50;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryEntry {
    pub time: u64,
    pub plugin: String,
    pub host: bool,
    pub room: String,
    pub owner: String,
    pub game: Option<u32>,
    pub mode: Option<String>,
    pub protocol: Option<String>,
}

impl HistoryEntry {
    fn valid(&self) -> bool {
        self.time <= 8640000000000000
            && crate::manifest::valid_name(&self.plugin)
            && self.mode.as_deref().is_none_or(crate::manifest::valid_name)
            && self
                .protocol
                .as_deref()
                .is_none_or(crate::manifest::valid_name)
            && self.room.len() <= 4096
            && self.owner.len() <= 256
            && !self
                .room
                .chars()
                .chain(self.owner.chars())
                .any(char::is_control)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Core {
    pub history: bool,
    pub show_status: bool,
    pub avatars: bool,
    pub remember_room: bool,
    pub remember_ports: RememberPorts,
    pub track_game: bool,
    pub hide_temporary: bool,
    pub track_seconds: u64,
    pub exclude_tcp: String,
    pub exclude_udp: String,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RememberPorts {
    All,
    Manual,
    Tracked,
    None,
}

impl Default for Core {
    fn default() -> Self {
        Self {
            history: true,
            show_status: true,
            avatars: true,
            remember_room: true,
            remember_ports: RememberPorts::All,
            track_game: true,
            hide_temporary: false,
            track_seconds: 2,
            exclude_tcp: String::new(),
            exclude_udp: String::new(),
        }
    }
}

impl Core {
    pub fn validate(&self) -> Result<()> {
        if !(1..=30).contains(&self.track_seconds) {
            return Err("config");
        }
        crate::plan::exclusions(&self.exclude_tcp)?;
        crate::plan::exclusions(&self.exclude_udp)?;
        Ok(())
    }

    pub fn remembered(&self, mut plan: Plan) -> Plan {
        if !self.remember_room {
            return Plan::default();
        }
        match self.remember_ports {
            RememberPorts::All => (),
            RememberPorts::Tracked => plan.manual.clear(),
            RememberPorts::Manual => plan.track.clear(),
            RememberPorts::None => return Plan::default(),
        }
        plan
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
    pub role: Role,
    pub config: BTreeMap<String, String>,
    pub plan: Plan,
}

impl Settings {
    pub fn set_preferences<'a>(
        &mut self,
        core: Core,
        manifests: impl IntoIterator<Item = &'a crate::manifest::Manifest>,
    ) {
        // Apply both policies so relaxing a preference cannot revive an older selection.
        for profile in self.plugins.values_mut() {
            let previous = self.core.remembered(std::mem::take(&mut profile.plan));
            profile.plan = core.remembered(previous);
        }
        if !self.core.remember_room || !core.remember_room {
            for manifest in manifests {
                if let Some(profile) = self.plugins.get_mut(&manifest.id) {
                    manifest.forget_room(profile);
                }
            }
        }
        self.core = core;
    }

    pub fn save(&mut self, manifest: &crate::manifest::Manifest, mut profile: Profile) -> Profile {
        manifest.restore(&mut profile, &self.core, false);
        // Only a host in port-sharing mode owns the stored port selection.
        if (profile.role == Role::Join || !manifest.forwarding.enabled())
            && let Some(previous) = self.plugins.get(&manifest.id)
        {
            profile.plan = self.core.remembered(previous.plan.clone());
        }
        self.selected.clone_from(&manifest.id);
        self.plugins.insert(manifest.id.clone(), profile.clone());
        profile
    }

    pub fn record(&mut self, entry: &HistoryEntry, first: bool) {
        if !self.core.history
            || (!first && !self.history.iter().any(|item| item.time == entry.time))
        {
            return;
        }
        self.history.retain(|old| {
            old.time != entry.time
                && (entry.owner.is_empty()
                    || old.plugin != entry.plugin
                    || old.host != entry.host
                    || old.room != entry.room
                    || old.owner != entry.owner
                    || old.mode != entry.mode
                    || old.protocol != entry.protocol
                    || old.game != entry.game)
        });
        self.history.insert(0, entry.clone());
        self.history.truncate(HISTORY_LIMIT);
    }

    pub fn read(dir: &Path) -> Result<Self> {
        match fs::read_to_string(dir.join("multiplayer.toml")) {
            Ok(contents) => {
                let settings: Self = toml::from_str(&contents).map_err(|_| "config")?;
                settings.core.validate()?;
                crate::manifest::validate_adapter(&settings.adapter)?;
                if settings
                    .disabled
                    .iter()
                    .any(|id| !crate::manifest::valid_name(id))
                    || settings.history.len() > HISTORY_LIMIT
                    || !settings.history.iter().all(HistoryEntry::valid)
                {
                    return Err("config");
                }
                Ok(settings)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(_) => Err("config"),
        }
    }

    pub fn update<T>(dir: &Path, edit: impl FnOnce(&mut Settings) -> T) -> Result<T> {
        fs::create_dir_all(dir).map_err(|_| "save")?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("multiplayer.lock"))
            .map_err(|_| "save")?;
        lock.lock().map_err(|_| "save")?;
        let mut state = Self::read(dir)?;
        let result = edit(&mut state);
        let content = toml::to_string_pretty(&state).map_err(|_| "save")?;
        let temp = dir.join("multiplayer.toml.tmp");
        let mut file = fs::File::create(&temp).map_err(|_| "save")?;
        file.write_all(content.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|_| "save")?;
        drop(file);
        fs::rename(temp, dir.join("multiplayer.toml")).map_err(|_| "save")?;
        Ok(result)
    }
}
