use crate::{
    Failure, Result,
    catalog::{Plugin, assignment},
    clean,
    engine::{Process, engine_error, send},
    room::{endpoint, plan, port},
    usage,
};
use multiplayer_sdk::{Backend, Command, Event, LinkInfo, Member, Role};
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

pub fn run(mut process: Process, plugin: &Plugin, role: Role, ports: bool) -> Result<()> {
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

    let mut session = Session {
        plugin,
        host: role == Role::Host,
        ports,
        can_invite: false,
        pending: false,
        members: Vec::new(),
        links: HashMap::new(),
        banned: HashSet::new(),
    };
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

struct Session<'a> {
    plugin: &'a Plugin,
    host: bool,
    ports: bool,
    can_invite: bool,
    pending: bool,
    members: Vec<Member>,
    links: HashMap<String, LinkInfo>,
    banned: HashSet<String>,
}

impl Session<'_> {
    fn help(&self) {
        let manifest = &self.plugin.manifest;
        let mut commands = vec!["help", "quit"];
        if manifest.room.members {
            commands.push("members");
        }
        if manifest.room.chat {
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
        if self.ports {
            if self.host {
                commands.extend(["ports tcp:7777 udp:7777", "ports none"]);
            } else if manifest.forwarding.approval {
                commands.push("bind tcp:7777 [本地端口|off]");
            }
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
            if let Some(link) = self.links.get(&member.id) {
                if let Some(ping) = link.ping {
                    fields.push(format!("延迟 {ping} ms"));
                }
                if let Some(up) = link.remote_quality {
                    fields.push(format!("上行质量 {up}%"));
                }
                if let Some(down) = link.local_quality {
                    fields.push(format!("下行质量 {down}%"));
                }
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
            "chat"
                if manifest.room.chat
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
            "ports" if self.host && self.ports && !rest.is_empty() => {
                let specs = if rest == "none" { "" } else { rest };
                let plan = plan(manifest, specs.split_whitespace())?;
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
            "bind" if !self.host && self.ports && manifest.forwarding.approval => {
                let (spec, local) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                let endpoint = endpoint(spec)?;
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
            Some("sharing") => {
                let ports: Vec<Backend> = serde_json::from_value(value["ports"].take())?;
                if ports.is_empty() {
                    println!("当前没有共享端口。输入 ports tcp:7777 添加端口。");
                }
                for port in ports {
                    println!(
                        "共享  {}  →  {}:{}",
                        port.endpoint(),
                        port.address,
                        port.port
                    );
                }
                return Ok(());
            }
            Some("members") => {
                self.members = serde_json::from_value(value["items"].take())?;
                self.links
                    .retain(|id, _| self.members.iter().any(|m| !m.is_self && m.id == *id));
                self.show_members();
                return Ok(());
            }
            _ => (),
        }
        match serde_json::from_value::<Event>(value)? {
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
            Event::Offers { items } => {
                for offer in items {
                    let endpoint = offer.endpoint;
                    let spec = endpoint.to_string().replace('/', ":");
                    if offer.failed {
                        println!("{endpoint}  绑定失败，请用 bind {spec} 本地端口 重试。");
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
                println!("本地监听端口  {list}");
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
