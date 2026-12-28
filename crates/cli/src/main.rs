mod catalog;
mod engine;
mod room;
mod session;

use catalog::{Catalog, Values, assignment, show_fields};
use engine::Engine;
use multiplayer_sdk::Event;
use serde_json::json;
use std::{env, io, path::absolute, process::ExitCode};

const HELP: &str = r#"Meridian 联机工具
meridian [--data-dir DIR] [--plugins DIR]... 命令

  plugins                         列出插件 ID 和状态
  fields ID                       查看插件字段、条件和当前值
  enable ID | disable ID          启用或停用插件
  save ID KEY=VALUE ...           保存插件设置
  player ID KEY=VALUE ...         单独保存玩家资料
  settings [KEY=VALUE ...]        查看或修改通用设置
  adapter [KEY=VALUE ...]         查看或修改虚拟网卡设置
  account ID | login ID | logout ID
  browse ID | relays ID           浏览房间或查询中继
  history [remove TIME | clear]   查看、删除或清空联机记录
  host ID [选项] [KEY=VALUE ...]  创建房间
  join ID [选项] [KEY=VALUE ...]  加入房间，按提示输入邀请码

  --mode lan|ports                选择插件支持的网络模式
  --port tcp:7777[:8888]          房主分享 TCP 或 UDP 端口，协议和数量由当前模式决定
  --room ID                       加入大厅中的房间
  --password                      隐藏输入房间密码

  meridian host steam --mode ports roomName=Coop --port udp:7777
  meridian join steam --mode ports
  meridian host steam --mode lan

连接后输入 help 查看可用命令，quit 离开。"#;

type Result<T> = std::result::Result<T, Failure>;

#[derive(Debug)]
enum Failure {
    Usage(String),
    Runtime(String),
    Protocol,
}

impl From<io::Error> for Failure {
    fn from(err: io::Error) -> Self {
        Self::Runtime(err.to_string())
    }
}

impl From<serde_json::Error> for Failure {
    fn from(_: serde_json::Error) -> Self {
        Self::Protocol
    }
}

fn usage(message: impl Into<String>) -> Failure {
    Failure::Usage(message.into())
}

fn clean(text: &str) -> String {
    text.replace(char::is_control, " ")
}

fn run(args: &[String]) -> Result<()> {
    let mut args = args.iter();
    let mut data = None;
    let mut plugins = Vec::new();
    let action = loop {
        match args.next().map(String::as_str) {
            None | Some("--help" | "-h" | "help") => {
                println!("{HELP}");
                return Ok(());
            }
            Some("--version") => {
                println!("Meridian {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some(flag @ ("--data-dir" | "--plugins")) => {
                let path = args
                    .next()
                    .filter(|p| !p.is_empty() && !p.starts_with("--"))
                    .ok_or_else(|| usage(format!("请为 {flag} 指定目录。")))?;
                if flag == "--data-dir" {
                    data = Some(path.into());
                } else {
                    plugins.push(absolute(path)?);
                }
            }
            Some(command) => break command,
        }
    };
    let engine = Engine::new(data, plugins)?;
    let mut catalog: Catalog = serde_json::from_value(engine.query("catalog", None, None)?)?;
    let args = args.as_slice();
    match action {
        "plugins" if args.is_empty() => {
            if catalog.plugins.is_empty() {
                println!("未找到插件，请用 --plugins 指定包含插件子目录的目录。");
            }
            for plugin in &catalog.plugins {
                let manifest = &plugin.manifest;
                let status = if catalog.settings.disabled.contains(&manifest.id) {
                    "已停用"
                } else {
                    "已启用"
                };
                println!(
                    "{}  {}  {status}\n  {}",
                    manifest.id,
                    clean(&manifest.name.zh),
                    clean(&manifest.description.zh)
                );
            }
            for path in &catalog.invalid {
                eprintln!("无效或重复的插件  {}", path.display());
            }
            return Ok(());
        }
        "settings" => return catalog.preferences(&engine, args),
        "adapter" => return catalog.adapter(&engine, args),
        "history" => return catalog.history(&engine, args),
        "host" | "join" | "save" | "player" => (),
        "fields" | "enable" | "disable" | "account" | "login" | "logout" | "browse" | "relays"
            if args.len() == 1 => {}
        _ => return Err(usage("命令或参数有误，请运行 meridian --help。")),
    }
    let (id, args) = args
        .split_first()
        .ok_or_else(|| usage("请指定插件 ID，运行 plugins 查看列表。"))?;
    let plugin = catalog
        .plugins
        .iter_mut()
        .find(|p| &p.manifest.id == id)
        .ok_or_else(|| usage("找不到插件，请运行 plugins 查看列表。"))?;
    let profile = catalog.settings.plugins.remove(id).unwrap_or_default();
    match action {
        "fields" => show_fields(&plugin.manifest.fields, &profile.config),
        "enable" | "disable" => {
            let enabled = action == "enable";
            engine.query("enable", Some(plugin), Some(&json!({"enabled":enabled})))?;
            println!("{id}  {}", if enabled { "已启用" } else { "已停用" });
        }
        _ if action != "save" && catalog.settings.disabled.contains(id) => {
            return Err(usage(format!("请先运行 meridian enable {id}。")));
        }
        "account" | "login" | "logout" => plugin.account(&engine, action, &profile)?,
        "player" => {
            let mut values = Values::new();
            for pair in args {
                let (field, value) = assignment(&plugin.manifest.fields, pair)?;
                values.insert(field.key.clone(), value.to_owned());
            }
            engine.query("player", Some(plugin), Some(&json!(values)))?;
            println!("已保存 {id} 玩家资料。");
        }
        "browse" => {
            let rooms = plugin.browse(&engine)?;
            if rooms.is_empty() {
                println!("暂无可加入的房间。");
            }
            for room in rooms {
                let locked = if room.locked { "需密码" } else { "" };
                println!(
                    "{}  {}  {}/{}  {}  {}  {locked}",
                    clean(&room.id),
                    clean(&room.name),
                    room.count,
                    room.limit,
                    clean(&room.host),
                    clean(room.mode.as_deref().unwrap_or(""))
                );
            }
        }
        "relays" => {
            if !plugin.manifest.capabilities.relay_selection {
                return Err(usage("此插件不支持选择中继。"));
            }
            let result = engine.query(action, Some(plugin), None)?;
            let Event::Relays { items } = serde_json::from_value(result)? else {
                return Err(Failure::Protocol);
            };
            for relay in items {
                let ping = relay.ping.map(|ms| format!("{ms} ms")).unwrap_or_default();
                println!("{}  {}  {ping}", relay.id, clean(&relay.name));
            }
        }
        _ => room::run(&engine, plugin, profile, action, args)?,
    }
    Ok(())
}

fn main() -> ExitCode {
    let args = env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| usage("命令参数需要有效的 Unicode 文本。"))
        })
        .collect::<Result<Vec<_>>>();
    match args.and_then(|args| run(&args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(message)) => {
            eprintln!("{message}");
            2.into()
        }
        Err(Failure::Runtime(message)) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
        Err(Failure::Protocol) => {
            eprintln!("引擎响应无效，请检查 meridian.exe 和 multiplayer_engine.exe 的版本。");
            ExitCode::FAILURE
        }
    }
}
