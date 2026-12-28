use crate::{
    Failure, Result,
    catalog::{Manifest, Plan, Plugin, Profile, Values, assignment},
    clean,
    engine::{Engine, engine_error},
    session, usage,
};
use multiplayer_sdk::{
    Backend, Endpoint, PROTOCOL, Role, Transport,
    capabilities::{Forwarding, PortSelection, Purpose, RoomCapabilities},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    io::{self, IsTerminal, Write},
    num::NonZeroU16,
};

const INVALID_MODE: &str = "网络模式与插件或所选房间不匹配，请检查 --mode lan|ports。";

#[derive(Deserialize)]
struct Resolved {
    room: RoomCapabilities,
    forwarding: Forwarding,
    lan: bool,
    options: Values,
}

pub fn port(value: &str) -> Result<NonZeroU16> {
    value.parse().map_err(|_| usage("端口范围为 1–65535。"))
}

pub fn endpoint(forwarding: &Forwarding, spec: &str) -> Result<Endpoint> {
    let (protocol, number) = spec
        .split_once(':')
        .ok_or_else(|| usage("请使用 tcp:7777 或 udp:7777 格式。"))?;
    let protocol = match protocol {
        "tcp" => Transport::Tcp,
        "udp" => Transport::Udp,
        _ => return Err(usage("端口协议为 tcp 或 udp。")),
    };
    if !forwarding.supports(protocol) {
        return Err(usage("当前模式不支持该端口协议。"));
    }
    Ok(Endpoint {
        protocol,
        port: port(number)?,
    })
}

fn plan<'a>(plugin: &Plugin, specs: impl IntoIterator<Item = &'a str>) -> Result<Plan> {
    let forwarding = &plugin.manifest.forwarding;
    let mut plan = Plan::default();
    for spec in specs {
        let (spec, exposed) = match spec.rsplit_once(':') {
            Some((spec, n)) if spec.contains(':') => (spec, Some(port(n)?)),
            _ => (spec, None),
        };
        let local = endpoint(forwarding, spec)?;
        plan.manual.push(Backend {
            protocol: local.protocol,
            address: "127.0.0.1".into(),
            port: local.port,
            exposed: exposed.unwrap_or(local.port),
        });
    }
    forwarding
        .check_count(plan.manual.len())
        .map_err(|code| usage(engine_error(Some(plugin), code)))?;
    Backend::validate(&plan.manual).map_err(|_| usage("请检查端口数量和重复映射。"))?;
    Ok(plan)
}

pub fn change_plan(plugin: &Plugin, specs: &str) -> Result<Plan> {
    if plugin.manifest.forwarding.port_selection == PortSelection::Fixed {
        return Err(usage(engine_error(Some(plugin), "portsFixed")));
    }
    let specs = if specs == "none" { "" } else { specs };
    plan(plugin, specs.split_whitespace())
}

#[cfg(windows)]
fn hide_input() -> io::Result<impl Drop> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::HANDLE,
        System::Console::{
            ENABLE_ECHO_INPUT, ENABLE_PROCESSED_INPUT, GetConsoleMode, SetConsoleMode,
        },
    };
    struct Echo(HANDLE, u32);
    impl Drop for Echo {
        fn drop(&mut self) {
            // The standard input handle stays open for the lifetime of the process.
            unsafe {
                SetConsoleMode(self.0, self.1);
            }
        }
    }
    let handle = io::stdin().as_raw_handle();
    let mut previous = 0;
    // Read Ctrl+C as input while echo is disabled so the guard can restore the console.
    unsafe {
        if GetConsoleMode(handle, &mut previous) == 0
            || SetConsoleMode(
                handle,
                previous & !(ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT),
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(Echo(handle, previous))
}

fn prompt(label: &str, secret: bool) -> Result<String> {
    let hide = secret && io::stdin().is_terminal();
    #[cfg(windows)]
    let _echo = hide.then(hide_input).transpose()?;
    #[cfg(not(windows))]
    if hide {
        return Err(usage("请通过标准输入管道提供秘密字段。"));
    }
    eprint!(
        "{}{} > ",
        clean(label),
        if secret { "（隐藏输入）" } else { "" }
    );
    io::stderr().flush()?;
    let mut line = String::new();
    let count = io::stdin().read_line(&mut line)?;
    if hide {
        eprintln!();
    }
    let value = line.trim_end_matches(['\r', '\n']);
    if count == 0 || value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(usage("缺少有效输入，已取消连接。"));
    }
    Ok(value.to_owned())
}

impl Manifest {
    fn select_mode(
        &self,
        config: &mut Values,
        requested: Option<&str>,
        lobby: Option<&str>,
    ) -> Result<()> {
        if let Some((key, lan)) = self.lan.as_ref().and_then(|l| l.when.first_key_value()) {
            let field = self
                .fields
                .iter()
                .find(|f| &f.key == key)
                .ok_or(Failure::Protocol)?;
            if let Some(mode) = lobby {
                if !field.choices.contains_key(mode) {
                    return Err(usage(INVALID_MODE));
                }
                config.insert(key.clone(), mode.into());
            } else if let Some(mode) = requested {
                let choice = field
                    .choices
                    .keys()
                    .find(|v| (*v == lan) == (mode == "lan"))
                    .ok_or(Failure::Protocol)?;
                config.insert(key.clone(), choice.clone());
            }
        }
        Ok(())
    }

    fn apply_mode(
        &mut self,
        resolved: Resolved,
        config: &mut Values,
        requested: Option<&str>,
    ) -> Result<bool> {
        let ports = !resolved.lan && resolved.forwarding.enabled();
        match requested {
            None => (),
            Some("lan") if resolved.lan => (),
            Some("ports") if ports => (),
            _ => return Err(usage(INVALID_MODE)),
        }
        self.room.base = resolved.room;
        self.forwarding.base = resolved.forwarding;
        let mut fixed_options = Values::new();
        for field in &mut self.fields {
            if field.live {
                field.live = field.when.iter().all(|(key, expected)| {
                    fixed_options.get(key).is_none_or(|value| value == expected)
                });
            } else if let Some(value) = resolved.options.get(&field.key) {
                fixed_options.insert(field.key.clone(), value.clone());
            }
        }
        config.extend(resolved.options);
        Ok(ports)
    }

    fn fill(&self, config: &mut Values, role: Role, password: bool) -> Result<()> {
        let mut active = Values::new();
        let mut prompted = false;
        for field in &self.fields {
            if field.role.is_some_and(|r| r != role)
                || field.purpose == Some(Purpose::RoomPassword) && !self.room.password
                || !field.when.iter().all(|(k, v)| active.get(k) == Some(v))
            {
                continue;
            }
            let value = config.get_mut(&field.key).unwrap();
            let ask_password = password && field.purpose == Some(Purpose::RoomPassword);
            if ask_password || (!field.optional && value.is_empty()) {
                *value = prompt(&field.label.zh, field.kind == "secret")?;
                prompted |= ask_password;
            }
            active.insert(field.key.clone(), value.clone());
        }
        if password && !prompted {
            return Err(usage("当前插件或模式没有房间密码字段。"));
        }
        Ok(())
    }
}

pub fn run(
    engine: &Engine,
    plugin: &mut Plugin,
    mut profile: Profile,
    action: &str,
    args: &[String],
) -> Result<()> {
    let manifest = &plugin.manifest;
    let role = match action {
        "host" => Role::Host,
        "join" => Role::Join,
        _ => profile.role.unwrap_or(Role::Host),
    };
    let mut config = profile.config;
    for field in &manifest.fields {
        config
            .entry(field.key.clone())
            .or_insert_with(|| field.default.clone());
    }
    let mut password = false;
    let mut lobby_id = None;
    let mut mode = None;
    let mut specs = Vec::new();
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "--password" if action != "save" => password = true,
            "--room" if action == "join" => {
                lobby_id = Some(args.next().ok_or_else(|| usage("--room ID"))?)
            }
            "--port" if action == "host" => {
                specs.push(args.next().ok_or_else(|| usage("--port tcp:7777"))?)
            }
            "--mode" => mode = Some(args.next().ok_or_else(|| usage("--mode lan|ports"))?),
            _ => {
                let (field, value) = assignment(&manifest.fields, arg)?;
                config.insert(field.key.clone(), value.into());
            }
        }
    }
    let invite = manifest
        .fields
        .iter()
        .find(|f| f.purpose == Some(Purpose::InviteCode));
    let mut lobby_mode = None;
    if let Some(id) = lobby_id {
        let room = plugin
            .browse(engine)?
            .into_iter()
            .find(|room| room.id == id)
            .ok_or_else(|| usage("找不到这个房间，请再次运行 browse。"))?;
        let invite = invite.ok_or(Failure::Protocol)?;
        config.insert(invite.key.clone(), room.code);
        password |= room.locked;
        lobby_mode = room.mode;
    }
    if !specs.is_empty() {
        if mode == Some("lan") {
            return Err(usage("--port 仅适用于端口模式。"));
        }
        mode.get_or_insert("ports");
    }
    manifest.select_mode(&mut config, mode, lobby_mode.as_deref())?;
    if action == "join"
        && let Some(invite) = invite
        && !invite.optional
        && config[&invite.key].is_empty()
        && invite
            .when
            .iter()
            .all(|(key, value)| config.get(key) == Some(value))
    {
        config.insert(invite.key.clone(), prompt(&invite.label.zh, true)?);
    }
    let resolved = engine.query(
        "resolve",
        Some(plugin),
        Some(&json!({"config": config, "role": role})),
    )?;
    let ports = plugin
        .manifest
        .apply_mode(serde_json::from_value(resolved)?, &mut config, mode)?;
    if !specs.is_empty() {
        profile.plan = plan(plugin, specs)?;
    }
    let manifest = &plugin.manifest;
    if action != "save" {
        if let Some(field) = manifest
            .fields
            .iter()
            .find(|f| f.purpose == Some(Purpose::RoomProtocol))
            && let Some(protocol) = field.choices.get(&config[&field.key])
        {
            println!("房间协议  {}", clean(&protocol.zh));
        }
        manifest.fill(&mut config, role, password)?;
    }
    let mut body =
        json!({ "protocol": PROTOCOL, "plugin": manifest.id, "role": role, "config": config });
    if ports && role == Role::Host {
        body["plan"] = json!(profile.plan);
    }
    if action == "save" {
        engine.query("save", Some(plugin), Some(&body))?;
        println!("已保存 {} 设置。", manifest.id);
        return Ok(());
    }
    let process = engine.launch("start", Some(plugin), Some(&body))?;
    session::run(process, plugin, role)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin() -> Plugin {
        let manifest = serde_json::from_value(json!({
            "id":"example", "name":{"zh":"插件"}, "description":{"zh":"示例"},
            "capabilities":{}, "room":{}, "errors":{},
            "forwarding":{"tcp":true, "overrides":[{"when":{"network":"direct"}, "tcp":false, "udp":true}]},
            "lan":{"implementation":"core", "when":{"network":"adapter"}},
            "fields":[
                {"key":"network", "kind":"choice", "label":{"zh":"模式"}, "default":"direct",
                 "choices":{"adapter":{"zh":"网卡"},"direct":{"zh":"端口"}}, "when":{}, "live":false, "optional":false},
                {"key":"name", "kind":"text", "label":{"zh":"房间名"}, "default":"",
                 "choices":{}, "when":{"network":"adapter"}, "live":true, "optional":true},
                {"key":"ticket", "kind":"secret", "label":{"zh":"邀请码"}, "default":"", "purpose":"invite_code",
                 "role":"join", "choices":{}, "when":{}, "live":false, "optional":false}
            ]
        })).unwrap();
        Plugin {
            path: "plugin.toml".into(),
            manifest,
        }
    }

    #[test]
    fn custom_mode_values_follow_the_lobby_and_secrets_stay_out_of_arguments() {
        let mut m = plugin().manifest;
        let mut config = Values::new();
        m.select_mode(&mut config, Some("ports"), None).unwrap();
        assert_eq!(config["network"], "direct");
        m.select_mode(&mut config, None, Some("adapter")).unwrap();
        assert_eq!(config["network"], "adapter");
        let resolved = Resolved {
            lan: true,
            room: RoomCapabilities::default(),
            forwarding: Forwarding::default(),
            options: Values::new(),
        };
        assert!(m.apply_mode(resolved, &mut config, Some("ports")).is_err());
        assert!(assignment(&m.fields, "ticket=secret").is_err());
    }

    #[test]
    fn host_maps_local_to_shared_ports_and_rejects_conflicts() {
        let plugin = plugin();
        let result = plan(&plugin, ["tcp:7777:8888"]).unwrap();
        assert_eq!(result.manual[0].port.get(), 7777);
        assert_eq!(result.manual[0].exposed.get(), 8888);
        assert!(plan(&plugin, ["tcp:7777:8888", "tcp:8888"]).is_err());
        assert!(plan(&plugin, ["udp:7777"]).is_err());
    }

    #[test]
    fn resolved_protocol_and_port_policy_apply_to_host_and_live_changes() {
        let mut plugin = plugin();
        let mut config = Values::from([("network".into(), "adapter".into())]);
        let resolved = serde_json::from_value(json!({
            "lan": false, "room": {"members": true, "latency": true},
            "forwarding": {"udp": true, "max_ports": 1, "port_selection": "fixed"},
            "options": {"network":"direct"}
        }))
        .unwrap();
        assert!(
            plugin
                .manifest
                .apply_mode(resolved, &mut config, Some("ports"))
                .unwrap()
        );
        assert_eq!(config["network"], "direct");
        let (name, _) = assignment(&plugin.manifest.fields, "name=Coop").unwrap();
        assert!(!name.live);
        assert!(plugin.manifest.room.latency);
        assert!(plan(&plugin, ["udp:7777"]).is_ok());
        assert!(plan(&plugin, ["tcp:7777"]).is_err());
        assert!(plan(&plugin, ["udp:7777", "udp:8888"]).is_err());
        assert!(change_plan(&plugin, "udp:8888").is_err());
        assert!(change_plan(&plugin, "none").is_err());

        plugin.manifest.forwarding.base.port_selection = PortSelection::Required;
        assert!(change_plan(&plugin, "udp:8888").is_ok());
        assert!(change_plan(&plugin, "none").is_err());
        plugin.manifest.forwarding.base.port_selection = PortSelection::Deferred;
        assert!(change_plan(&plugin, "none").unwrap().manual.is_empty());
    }
}
