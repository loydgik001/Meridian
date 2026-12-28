use crate::{
    Failure, Result,
    catalog::{Plugin, assignment},
    clean,
    engine::{Process, engine_error, send},
    room::{change_plan, endpoint, port},
    usage,
};
use multiplayer_sdk::{
    Backend, Command, Event, LinkInfo, LinkRoute, Member, Role, capabilities::PortSelection,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::{self, IsTerminal},
    process::ChildStdin,
    sync::mpsc,
    thread,
};

enum Message {
    Event(Result<Value>),
    Line(io::Result<String>),
    Close,
    End,
}

pub fn run(mut process: Process, plugin: &mut Plugin, role: Role) -> Result<()> {
    let (send_event, receive) = mpsc::sync_channel(8);
    let send_line = send_event.clone();
    let (ready, connected) = mpsc::channel();
    let events = process.events();
    thread::spawn(move || {
        for event in events {
            if send_event.send(Message::Event(event)).is_err() {
                return;
            }
        }
        let _ = send_event.send(Message::End);
    });
    thread::spawn(move || {
        let mut waiting = true;
        for line in io::stdin().lines() {
            if line.as_ref().is_ok_and(|line| line.trim() == "quit") {
                break;
            }
            // The engine accepts commands only after ready. EOF can cancel a pending connection.
            if waiting && line.is_ok() {
                if io::stdin().is_terminal() {
                    if connected.try_recv().is_err() {
                        eprintln!("请等待连接完成，或输入 quit 取消。");
                        continue;
                    }
                } else if connected.recv().is_err() {
                    return;
                }
                waiting = false;
            }
            if send_line.send(Message::Line(line)).is_err() {
                return;
            }
        }
        let _ = send_line.send(Message::Close);
    });

    let mut session = Session::new(plugin, role);
    println!("正在连接，输入 quit 可取消。");
    let mut failure = None;
    for message in receive {
        match message {
            Message::End => break,
            Message::Close => process.close_input(),
            Message::Line(line) => {
                if let Some(input) = process.input() {
                    match session.command(input, line?.trim()) {
                        Err(Failure::Usage(hint)) => eprintln!("{hint}"),
                        result => result?,
                    }
                }
            }
            Message::Event(response) => {
                let value = response?;
                if value["event"] == "error" {
                    failure = Some(Failure::Runtime(session.error(&value)?));
                    process.close_input();
                } else if value["event"] == "ready" {
                    session.can_invite = value["canInvite"] == true;
                    let address = value["address"].as_str().ok_or(Failure::Protocol)?;
                    println!("已连接  {}", clean(address));
                    if session.host
                        && let Some(code) = value["code"].as_str()
                    {
                        println!("邀请码  {}", clean(code));
                    }
                    session.help();
                    let _ = ready.send(());
                } else {
                    session.event(value)?;
                }
            }
        }
    }
    let status = process.wait();
    if let Some(error) = failure {
        return Err(error);
    }
    status?;
    println!("已离开房间。");
    Ok(())
}

enum Probe {
    Pending,
    Measured(u32),
    Timeout,
}

impl Probe {
    fn label(&self) -> String {
        match self {
            Self::Pending => "端到端往返 测量中".into(),
            Self::Measured(ms) => format!("端到端往返 {ms} ms"),
            Self::Timeout => "端到端往返 超时".into(),
        }
    }
}

struct Session<'a> {
    plugin: &'a mut Plugin,
    host: bool,
    extra_ports: bool,
    ports_available: bool,
    can_invite: bool,
    pending: bool,
    members: Vec<Member>,
    links: HashMap<String, LinkInfo>,
    probes: HashMap<String, Probe>,
    banned: HashSet<String>,
}

impl<'a> Session<'a> {
    fn new(plugin: &'a mut Plugin, role: Role) -> Self {
        let extra_ports = plugin.manifest.forwarding.extra_ports;

        plugin.manifest.forwarding.base = plugin.manifest.forwarding.editable();
        Self {
            plugin,
            host: role == Role::Host,
            extra_ports,
            ports_available: !extra_ports,
            can_invite: false,
            pending: false,
            members: Vec::new(),
            links: HashMap::new(),
            probes: HashMap::new(),
            banned: HashSet::new(),
        }
    }

    fn can_bind(&self) -> bool {
        !self.host && self.ports_available && self.plugin.manifest.forwarding.approval
    }

    fn can_chat(&self) -> bool {
        self.plugin.manifest.room.chat
            && !self
                .members
                .iter()
                .any(|member| member.is_self && member.can_chat == Some(false))
    }

    fn host_ports_example(&self) -> Option<&'static str> {
        let forwarding = &self.plugin.manifest.forwarding;
        if !self.host
            || !self.ports_available
            || !forwarding.enabled()
            || forwarding.port_selection == PortSelection::Fixed
        {
            return None;
        }
        Some(match (forwarding.tcp, forwarding.udp) {
            (true, true) if forwarding.max_ports >= 2 => "ports tcp:7777 udp:7777",
            (true, _) => "ports tcp:7777",
            _ => "ports udp:7777",
        })
    }

    fn help(&self) {
        let manifest = &self.plugin.manifest;
        let mut commands = vec!["help", "quit"];
        if manifest.room.members {
            commands.push("members");
        }
        if manifest.room.latency {
            commands.push("ping [ID]");
        }
        if self.can_chat() {
            commands.push("chat 消息");
        }
        if self.can_invite {
            commands.extend(["friends", "invite ID"]);
        }
        if self.host && manifest.room.moderation {
            commands.extend(["kick ID", "ban ID", "unban ID"]);
        }
        if self.host
            && manifest
                .fields
                .iter()
                .any(|field| field.live && field.kind != "secret")
        {
            commands.push("set KEY=VALUE");
        }
        let forwarding = &manifest.forwarding;
        if let Some(example) = self.host_ports_example() {
            commands.push(example);
            if forwarding.port_selection == PortSelection::Deferred {
                commands.push("ports none");
            }
        } else if self.can_bind() {
            commands.push(match (forwarding.tcp, forwarding.remapping) {
                (true, true) => "bind tcp:7777 [本地端口|off]",
                (true, false) => "bind tcp:7777 [off]",
                (false, true) => "bind udp:7777 [本地端口|off]",
                (false, false) => "bind udp:7777 [off]",
            });
        }
        println!("{}", commands.join("  |  "));
    }

    fn show_members(&self) {
        for member in &self.members {
            let title = if member.host { "房主" } else { "成员" };
            let myself = if member.is_self { "（我）" } else { "" };
            let mut fields = vec![
                format!("{title}{myself}"),
                member.id.clone(),
                clean(&member.name),
            ];
            if let Some(version) = &member.version {
                fields.push(clean(version));
            }
            if let Some(can_chat) = member.can_chat {
                fields.push(
                    if can_chat && self.plugin.manifest.room.chat {
                        "可聊天"
                    } else {
                        "聊天不可用"
                    }
                    .into(),
                );
            }
            if let Some(link) = self.links.get(&member.id) {
                if let Some(route) = &link.route {
                    let path = match route {
                        LinkRoute::Direct => "直连",
                        LinkRoute::Relay => "中继",
                        LinkRoute::ViaHost => "经房主转发",
                    };
                    fields.push(path.into());
                }
                if let Some(ping) = link.ping {
                    fields.push(format!("传输层延迟 {ping} ms"));
                }
                if let Some(up) = link.remote_quality {
                    fields.push(format!("上行质量 {up}%"));
                }
                if let Some(down) = link.local_quality {
                    fields.push(format!("下行质量 {down}%"));
                }
            }
            if let Some(probe) = self.probes.get(&member.id) {
                fields.push(probe.label());
            } else if self.plugin.manifest.room.latency && member.can_probe {
                fields.push("端到端往返 未测".into());
            }
            println!("{}", fields.join("  "));
        }
    }

    fn command(&mut self, input: &mut ChildStdin, line: &str) -> Result<()> {
        let (cmd, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        let manifest = &self.plugin.manifest;
        let command = match cmd {
            "" => return Ok(()),
            "help" => {
                self.help();
                return Ok(());
            }
            "members" if manifest.room.members && rest.is_empty() => {
                self.show_members();
                return Ok(());
            }
            "ping" if manifest.room.latency => {
                if rest.is_empty() {
                    return send(input, &json!({"command":"probe"}));
                }
                if !self.members.iter().any(|m| m.can_probe && m.id == rest) {
                    return Err(usage("请用 members 查看支持端到端测量的其他成员 ID。"));
                }
                return send(input, &json!({"command":"probe", "id":rest}));
            }
            "chat"
                if self.can_chat()
                    && !rest.is_empty()
                    && rest.len() <= 1024
                    && !rest.chars().any(char::is_control) =>
            {
                Command::Chat { text: rest.into() }
            }
            "friends" if self.can_invite => Command::Friends,
            "invite" if self.can_invite && !rest.is_empty() => Command::Invite { id: rest.into() },
            "kick" | "ban" if self.host && manifest.room.moderation => {
                if !self
                    .members
                    .iter()
                    .any(|m| !m.host && !m.is_self && m.id == rest)
                {
                    return Err(usage("请指定房间中的其他成员 ID。"));
                }
                let id = rest.into();
                if cmd == "kick" {
                    Command::Kick { id }
                } else {
                    Command::Ban { id }
                }
            }
            "unban" if self.host && manifest.room.moderation && self.banned.contains(rest) => {
                Command::Unban { id: rest.into() }
            }
            "ports" | "set" if self.pending => return Err(usage("正在应用上一次修改，请稍候。")),
            "ports"
                if self.host
                    && self.ports_available
                    && manifest.forwarding.enabled()
                    && !rest.is_empty() =>
            {
                let plan = change_plan(self.plugin, rest)?;
                send(input, &json!({"command":"plan", "plan": plan}))?;
                self.pending = true;
                return Ok(());
            }
            "set" if self.host => {
                let (field, value) = assignment(&manifest.fields, rest)?;
                if !field.live {
                    return Err(usage("此字段需在下次连接时修改。"));
                }
                Command::Configure {
                    config: [(field.key.clone(), value.into())].into(),
                }
            }
            "bind" if self.can_bind() => {
                let (spec, local) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                let endpoint = endpoint(&manifest.forwarding, spec)?;
                let local = match local.trim() {
                    "off" => None,
                    "" => Some(endpoint.port),
                    n => Some(port(n)?),
                };
                if !manifest.forwarding.remapping && local.is_some_and(|p| p != endpoint.port) {
                    return Err(usage("此插件要求本地端口与共享端口一致。"));
                }
                Command::Bind { endpoint, local }
            }
            _ => return Err(usage("命令不可用或参数有误，输入 help 查看用法。")),
        };
        send(input, &command)?;
        if matches!(command, Command::Configure { .. }) {
            self.pending = true;
        }
        Ok(())
    }

    fn error(&self, value: &Value) -> Result<String> {
        Ok(engine_error(
            Some(self.plugin),
            value["code"].as_str().ok_or(Failure::Protocol)?,
        ))
    }

    fn event(&mut self, mut value: Value) -> Result<()> {
        match value["event"].as_str() {
            Some("history" | "profile" | "phase" | "avatar") => return Ok(()),
            Some("notice") => {
                eprintln!("{}", self.error(&value)?);
                return Ok(());
            }
            Some(event @ ("sharing" | "primary")) => {
                let primary = event == "primary";
                let ports: Vec<Backend> = serde_json::from_value(value["ports"].take())?;
                let label = if primary {
                    "固定主端口"
                } else if self.extra_ports {
                    "额外端口"
                } else {
                    "共享端口"
                };
                if ports.is_empty() {
                    if let Some(example) = self.host_ports_example() {
                        println!("当前没有{label}。输入 {example} 添加端口。");
                    } else {
                        println!("当前没有{label}。");
                    }
                }
                for port in ports {
                    println!(
                        "{label}  {}  →  {}:{}",
                        port.endpoint(),
                        port.address,
                        port.port
                    );
                }
                if primary {
                    println!("连接后可用 ports 管理额外端口。");
                }
                return Ok(());
            }
            Some("members") => {
                self.members = serde_json::from_value(value["items"].take())?;
                self.links
                    .retain(|id, _| self.members.iter().any(|m| !m.is_self && m.id == *id));
                self.probes
                    .retain(|id, _| self.members.iter().any(|m| m.can_probe && m.id == *id));
                self.show_members();
                return Ok(());
            }
            Some("probing") => {
                let ids: Vec<String> = serde_json::from_value(value["ids"].take())?;
                if ids.is_empty() {
                    println!("暂无可开始测量的成员，请稍后重试。");
                } else {
                    println!("正在测量与 {} 名成员的端到端往返时间。", ids.len());
                    self.probes
                        .extend(ids.into_iter().map(|id| (id, Probe::Pending)));
                }
                return Ok(());
            }
            Some("latency") => {
                let id = value["id"].as_str().ok_or(Failure::Protocol)?;
                let result = match value.get("ms").ok_or(Failure::Protocol)? {
                    Value::Null => Probe::Timeout,
                    ms => Probe::Measured(u32::deserialize(ms)?),
                };
                if let Some(probe @ Probe::Pending) = self.probes.get_mut(id) {
                    *probe = result;
                    println!("{id}  {}", probe.label());
                }
                return Ok(());
            }
            _ => (),
        }
        match serde_json::from_value::<Event>(value)? {
            Event::Features {
                chat,
                latency,
                moderation,
                extra_ports,
            } => {
                let ports_changed = self.extra_ports && self.ports_available != extra_ports;
                if ports_changed {
                    self.ports_available = extra_ports;
                }
                let room = &mut self.plugin.manifest.room.base;
                if ports_changed
                    || (room.chat, room.latency, room.moderation) != (chat, latency, moderation)
                {
                    (room.chat, room.latency, room.moderation) = (chat, latency, moderation);
                    if !latency {
                        self.probes.clear();
                    }
                    if !moderation {
                        self.banned.clear();
                    }
                    self.help();
                }
            }
            Event::Details { description, game } => {
                if let Some(game) = game {
                    println!("游戏  {}", clean(&game));
                }
                if !description.is_empty() {
                    println!("房间描述  {}", clean(&description));
                }
            }
            Event::Link(info) => {
                self.links.insert(info.id.clone(), info);
            }
            Event::Availability { friends } => self.can_invite = friends,
            Event::Room { name, limit } => println!("房间  {}  上限 {limit} 人", clean(&name)),
            Event::Chat { name, text } => println!("<{}> {}", clean(&name), clean(&text)),
            Event::Peers { count } => println!("已连接 {count} 人"),
            Event::Lan { local, peers } => println!("本机虚拟地址  {local}  其他玩家  {peers:?}"),
            Event::Friends { items, .. } => {
                if items.is_empty() {
                    println!("暂无可邀请的好友。");
                }
                for friend in items {
                    println!("好友  {}  {}", friend.id, clean(&friend.name));
                }
            }
            Event::Bans { items, .. } => {
                if items.is_empty() && !self.banned.is_empty() {
                    println!("已解除全部封禁。");
                }
                self.banned.clear();
                for member in items {
                    println!("已封禁  {}  {}", member.id, clean(&member.name));
                    self.banned.insert(member.id);
                }
            }
            Event::Invited { id, sent } => {
                println!("{id}  {}", if sent { "已邀请" } else { "邀请失败" })
            }
            Event::Offers { .. } if !self.can_bind() => return Ok(()),
            Event::Offers { items } => {
                for offer in items {
                    let endpoint = offer.endpoint;
                    let spec = endpoint.to_string().replace('/', ":");
                    if offer.failed {
                        if self.plugin.manifest.forwarding.remapping {
                            println!("{endpoint}  绑定失败，请用 bind {spec} 本地端口 重试。");
                        } else {
                            println!("{endpoint}  绑定失败，请释放本地端口后用 bind {spec} 重试。");
                        }
                    } else if offer.local.is_none() && !offer.declined {
                        println!("{endpoint}  输入 bind {spec} 接受或 bind {spec} off 拒绝。");
                    }
                }
            }
            Event::Bindings { ports } => {
                let list = ports
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let label = if self.extra_ports {
                    "额外监听端口"
                } else {
                    "本地监听端口"
                };
                println!("{label}  {list}");
            }
            Event::Configured { error } => {
                self.pending = false;
                if let Some(code) = error {
                    eprintln!("{}", engine_error(Some(self.plugin), &code));
                } else {
                    println!("修改已生效。");
                }
            }
            _ => return Err(Failure::Protocol),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin() -> Plugin {
        serde_json::from_value(json!({
            "path": "plugin.toml", "manifest": {
                "id":"example", "name":{"zh":"插件"}, "description":{"zh":"示例"},
                "capabilities":{}, "errors":{}, "fields":[],
                "room":{"members":true,"chat":true,"latency":true,"moderation":true},
                "forwarding":{"implementation":"core","tcp":true,"max_ports":1,
                              "port_selection":"fixed","extra_ports":true}
            }
        }))
        .unwrap()
    }

    #[test]
    fn guests_can_bind_extra_ports_only_while_negotiated() {
        let mut plugin = plugin();
        let mut session = Session::new(&mut plugin, Role::Join);
        assert!(!session.can_bind());
        session
            .event(json!({
                "event":"features", "chat":true, "latency":true,
                "moderation":true, "extraPorts":true
            }))
            .unwrap();
        assert!(session.can_bind());
        session
            .event(json!({"event":"features","chat":true,"latency":true,"moderation":true}))
            .unwrap();
        assert!(!session.can_bind());
    }

    #[test]
    fn fixed_primary_has_independent_live_ports_and_negotiated_room_controls() {
        let mut plugin = plugin();
        let mut session = Session::new(&mut plugin, Role::Host);
        session
            .event(json!({"event":"primary","ports":[{
                "protocol":"tcp","port":25565,"exposed":25565,"address":"127.0.0.1"
            }]}))
            .unwrap();
        assert!(session.host_ports_example().is_none());
        session.event(json!({"event":"features","chat":true,"latency":true,"moderation":false,"extraPorts":true})).unwrap();
        assert!(session.host_ports_example().is_some());
        assert!(change_plan(session.plugin, "tcp:7777 udp:7777").is_ok());
        assert!(
            change_plan(session.plugin, "none")
                .unwrap()
                .manual
                .is_empty()
        );

        session
            .event(json!({"event":"features","chat":false,"latency":false,"moderation":false}))
            .unwrap();
        assert!(!session.can_chat());
        assert!(session.host_ports_example().is_none());
        assert!(!session.plugin.manifest.room.latency);
        assert!(!session.plugin.manifest.room.moderation);
        session
            .event(json!({"event":"features","chat":true,"latency":true,"moderation":false}))
            .unwrap();
        assert!(session.can_chat());
        session
            .event(json!({"event":"members","items":[{
                "id":"host","name":"Host","host":true,"isSelf":true,"canChat":false
            }]}))
            .unwrap();
        assert!(!session.can_chat());
    }
}
