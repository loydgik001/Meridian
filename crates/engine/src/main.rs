mod entry;
mod listeners;
mod manifest;
mod plan;
mod session;
mod settings;
use session::{Phase, Session};

use manifest::{Manifest, valid_name};
use multiplayer_sdk::{AccountAction, Event, MAX_LINE, Request, Result, Role, emit, read_line};
use plan::{Plan, Selection};
use serde_json::json;
use settings::{Core, Profile, Settings};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    time::timeout,
};

#[cfg(windows)]
fn own_process_tree() -> Result<()> {
    use windows_sys::Win32::System::{JobObjects::*, Threading::GetCurrentProcess};
    // The job handle is local to this supervisor. Closing it on exit also reaps grandchildren.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err("runtime");
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::addr_of!(limits).cast(),
            size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(job, GetCurrentProcess()) == 0
        {
            return Err("runtime");
        }
    }
    Ok(())
}

fn catalog(settings: &Path, roots: impl Iterator<Item = PathBuf>) -> Result<()> {
    let mut settings = Settings::read(settings)?;
    let mut entries = Vec::new();
    let mut ids = HashSet::new();
    let mut invalid = Vec::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        let mut paths = std::fs::read_dir(root)
            .map_err(|_| "manifest")?
            .filter_map(|e| e.ok())
            .map(|e| e.path().join("plugin.toml"))
            .filter(|p| p.is_file())
            .collect::<Vec<_>>();
        paths.sort();
        for path in paths {
            match Manifest::load(&path) {
                Ok(m) if ids.insert(m.id.clone()) => {
                    if let Some(profile) = settings.plugins.get_mut(&m.id) {
                        m.restore(profile, &settings.core, false);
                    }
                    if let Some(list) = settings.presets.get_mut(&m.id) {
                        for profile in list.values_mut() {
                            m.restore(profile, &settings.core, true);
                        }
                    }
                    entries.push(serde_json::json!({"path":path,"manifest":m}))
                }
                _ => invalid.push(path),
            }
        }
    }
    println!(
        "{}",
        serde_json::json!({"plugins":entries,"invalid":invalid,"settings":settings, "adapterFields": *manifest::ADAPTER_FIELDS})
    );
    Ok(())
}

fn valid_rooms(items: &[multiplayer_sdk::Lobby], manifest: &Manifest) -> bool {
    items.len() <= 50
        && items.iter().all(|room| {
            room.name.len() <= 256
                && room.host.len() <= 256
                && room.code.len() <= 1024
                && !room.code.is_empty()
                && room.count <= room.limit
                && room
                    .mode
                    .as_deref()
                    .is_none_or(|mode| manifest.supports_network_mode(mode))
        })
}

async fn query_plugin(
    command: &mut tokio::process::Command,
    action: &std::ffi::OsStr,
    manifest: &Manifest,
) -> Result<()> {
    let seconds = match action.to_str() {
        Some("login") => 190,
        Some("relays") => 55,
        _ => 25,
    };
    timeout(
        Duration::from_secs(seconds),
        query_response(command, action, manifest),
    )
    .await
    .map_err(|_| "timeout")?
}

async fn query_response(
    command: &mut tokio::process::Command,
    action: &std::ffi::OsStr,
    manifest: &Manifest,
) -> Result<()> {
    let mut process = command
        .arg(action)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "launch")?;
    let mut output = BufReader::new(process.stdout.take().unwrap()).take(MAX_LINE + 1);
    let mut line = String::new();
    loop {
        line.clear();
        if output.read_line(&mut line).await.map_err(|_| "protocol")? == 0 {
            return Err("exited");
        }
        if line.len() > MAX_LINE as usize || !line.ends_with('\n') {
            return Err("protocol");
        }
        output.set_limit(MAX_LINE + 1);
        let event: Event = serde_json::from_str(&line).map_err(|_| "protocol")?;
        match &event {
            Event::Rooms { items } if action == "browse" && valid_rooms(items, manifest) => (),
            Event::Relays { items }
                if action == "relays"
                    && items.len() <= 512
                    && items
                        .iter()
                        .all(|r| valid_name(&r.id) && r.name.len() <= 128) => {}
            Event::Account { name, .. }
                if action != "browse" && action != "relays" && name.len() <= 512 => {}
            Event::Authorize { url } if action == "login" && url.len() <= 4096 => {
                emit(event);
                continue;
            }
            Event::Error { code } if valid_name(code) => (),
            _ => return Err("protocol"),
        }
        emit(event);
        let _ = timeout(Duration::from_secs(3), process.wait()).await;
        return Ok(());
    }
}

async fn supervise() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let action = args.next().ok_or("protocol")?;
    if action == "listeners" {
        println!("{}", json!(listeners::snapshot()?));
        return Ok(());
    }
    if action == "catalog" {
        let settings = args.next().map(PathBuf::from).ok_or("protocol")?;
        return catalog(&settings, args.map(PathBuf::from));
    }
    if action == "history" {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Removal {
            time: Option<u64>,
            #[serde(default)]
            all: bool,
        }
        let root = args
            .next()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or("protocol")?;
        let removal: Removal =
            serde_json::from_str(&read_line()?.ok_or("protocol")?).map_err(|_| "config")?;
        if removal.time.is_some() == removal.all {
            return Err("config");
        }
        let items = Settings::update(&root, |state| {
            state
                .history
                .retain(|item| !removal.all && removal.time != Some(item.time));
            state.history.clone()
        })?;
        println!("{}", json!({"items":items}));
        return Ok(());
    }
    if action == "preferences" || action == "adapter" {
        let root = args
            .next()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or("protocol")?;
        let line = read_line()?.ok_or("protocol")?;
        if action == "adapter" {
            let adapter = serde_json::from_str(&line).map_err(|_| "config")?;
            manifest::validate_adapter(&adapter)?;
            Settings::update(&root, |s| s.adapter = adapter.clone())?;
            println!("{}", json!(adapter));
        } else {
            let core: Core = serde_json::from_str(&line).map_err(|_| "config")?;
            core.validate()?;
            Settings::update(&root, |s| s.core = core.clone())?;
            println!("{}", json!(core));
        }
        return Ok(());
    }
    let path = args.next().ok_or("protocol")?;
    let path = Path::new(&path);
    if action == "dll" {
        return entry::run_library(path, args.next().as_deref().and_then(|s| s.to_str()));
    }
    let dir = path
        .parent()
        .filter(|d| d.is_absolute())
        .ok_or("protocol")?;
    let mut manifest = Manifest::load(path)?;
    let mut command = entry::command(dir, &manifest.entry)?;
    let root = args
        .next()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("protocol")?;
    if action == "enable" {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Toggle {
            enabled: bool,
        }
        let Toggle { enabled } =
            serde_json::from_str(&read_line()?.ok_or("protocol")?).map_err(|_| "config")?;
        let disabled = Settings::update(&root, |settings| {
            if enabled {
                settings.disabled.remove(&manifest.id);
            } else {
                settings.disabled.insert(manifest.id);
            }
            settings.disabled.clone()
        })?;
        println!("{}", json!({"disabled":disabled}));
        return Ok(());
    }
    if action == "options" {
        let values =
            serde_json::from_str(&read_line()?.ok_or("protocol")?).map_err(|_| "config")?;
        let options = manifest.options(values)?;
        let saved = Settings::update(&root, |s| {
            let profile = s
                .plugins
                .entry(manifest.id.clone())
                .or_insert_with(|| Profile {
                    role: Role::Host,
                    config: Default::default(),
                    plan: Plan::default(),
                });
            manifest.merge_options(profile, options);
            manifest.restore(profile, &s.core, false);
            profile.clone()
        })?;
        println!("{}", json!({"saved":saved}));
        return Ok(());
    }
    let settings = Settings::read(&root)?;
    if settings.disabled.contains(&manifest.id) && action != "save" {
        return Err("config");
    }
    if let Some(provider) = &manifest.account {
        command.env(
            "FLSL_ACCOUNT_DIR",
            root.join("accounts").join(&provider.provider),
        );
        if let Ok(account_action) = AccountAction::try_from(action.to_str().ok_or("protocol")?) {
            if !provider.mode.supports(account_action) {
                return Err("protocol");
            }
            own_process_tree()?;
            return query_plugin(&mut command, &action, &manifest).await;
        }
    }
    if action == "browse" && manifest.capabilities.lobby_browser
        || action == "relays" && manifest.capabilities.relay_selection
    {
        if action == "relays" {
            let anonymous = match args.next() {
                Some(mode) if mode == "anonymous" => true,
                Some(mode) if mode == "client" => false,
                Some(_) => return Err("protocol"),
                None => {
                    manifest.anonymous(|key| settings.plugins.get(&manifest.id)?.config.get(key))
                }
            };
            if anonymous {
                command.env("FLSL_ANONYMOUS", "1");
            } else {
                command.env_remove("FLSL_ANONYMOUS");
            }
        }
        own_process_tree()?;
        return query_plugin(&mut command, &action, &manifest).await;
    }
    let mut data: serde_json::Value =
        serde_json::from_str(&read_line()?.ok_or("protocol")?).map_err(|_| "protocol")?;
    let preset = if action == "preset" || action == "forget" {
        let name = data
            .as_object_mut()
            .and_then(|obj| obj.remove("name"))
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or("config")?;
        if name.trim().is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err("config");
        }
        if action == "forget" {
            Settings::update(&root, |s| {
                if let Some(list) = s.presets.get_mut(&manifest.id) {
                    list.remove(&name);
                }
            })?;
            println!("{}", json!({"removed":true}));
            return Ok(());
        }
        Some(name)
    } else {
        None
    };
    let obj = data.as_object_mut().ok_or("protocol")?;
    let game = obj
        .remove("game")
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| "config")?;
    let plan = obj.remove("plan");
    let mut request: Request = serde_json::from_value(data).map_err(|_| "protocol")?;
    if !request.ports.is_empty() {
        return Err("protocol");
    }
    if action != "configure" && action != "save" && action != "start" && preset.is_none() {
        return Err("protocol");
    }
    let saved = manifest.configure(&mut request, action == "save" || preset.is_some())?;
    manifest.select_transport(&mut request, &settings.adapter);
    let core = settings.core;
    let hosting_ports = manifest.forwarding.enabled() && request.role == Role::Host;
    let plan = if hosting_ports {
        plan.map(serde_json::from_value)
            .transpose()
            .map_err(|_| "ports")?
            .unwrap_or_default()
    } else {
        Plan::default()
    };
    let selection = hosting_ports
        .then(|| Selection::new(plan.clone(), &core, manifest.forwarding))
        .transpose()?;
    let profile = Profile {
        role: request.role,
        config: saved.into_iter().collect(),
        plan,
    };
    if let Some(name) = preset {
        Settings::update(&root, |s| {
            s.presets
                .entry(manifest.id.clone())
                .or_default()
                .insert(name, profile.clone());
        })?;
        println!("{}", json!({"saved":profile}));
        return Ok(());
    }
    if action != "start" {
        let saved = Settings::update(&root, |s| s.save(&manifest, profile))?;
        println!("{}", json!({"saved":saved}));
        return Ok(());
    }
    let mut session = Session::new(root, manifest, core, request, selection, game)?;
    own_process_tree()?;
    let mut plugin = command
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "launch")?;
    let mut input = plugin.stdin.take().unwrap();
    let result = session
        .run(&mut input, plugin.stdout.take().unwrap(), profile)
        .await;
    session.transition(Phase::Stopping);
    drop(input);
    if timeout(Duration::from_secs(3), plugin.wait())
        .await
        .is_err()
    {
        let _ = plugin.kill().await;
    }
    session.transition(Phase::Idle);
    result
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(code) = supervise().await {
        emit(Event::Error { code: code.into() });
        std::process::exit(1);
    }
}
