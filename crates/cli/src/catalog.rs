use crate::{Failure, Result, clean, engine::Engine, usage};
use multiplayer_sdk::{
    AccountAction, AccountMode, Backend, Event, Lobby, Role,
    capabilities::{
        Capabilities, Conditional, Forwarding, LanCapabilities, Purpose, RoomCapabilities,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

pub type Values = BTreeMap<String, String>;

#[derive(Deserialize)]
pub struct Catalog {
    pub plugins: Vec<Plugin>,
    pub invalid: Vec<PathBuf>,
    pub settings: Settings,
    #[serde(rename = "adapterFields")]
    pub adapter_fields: Vec<Field>,
}

#[derive(Deserialize)]
pub struct Settings {
    pub disabled: Vec<String>,
    pub core: BTreeMap<String, Value>,
    pub adapter: Values,
    pub plugins: BTreeMap<String, Profile>,
    pub history: Vec<History>,
}

#[derive(Deserialize)]
pub struct History {
    pub time: u64,
    pub plugin: String,
    pub host: bool,
    pub room: String,
    pub owner: String,
}

#[derive(Default, Deserialize)]
pub struct Profile {
    pub config: Values,
    pub role: Option<Role>,
    pub plan: Plan,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Plan {
    pub manual: Vec<Backend>,
    pub track: Vec<String>,
    pub exclude: String,
}

#[derive(Deserialize)]
pub struct Plugin {
    pub path: PathBuf,
    pub manifest: Manifest,
}

#[derive(Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: Label,
    pub description: Label,
    pub account: Option<Account>,
    pub fields: Vec<Field>,
    pub capabilities: Capabilities,
    pub room: Conditional<RoomCapabilities>,
    pub forwarding: Conditional<Forwarding>,
    pub lan: Option<LanCapabilities>,
    pub errors: BTreeMap<String, Label>,
}

#[derive(Deserialize)]
pub struct Account {
    mode: AccountMode,
    field: Option<String>,
}

#[derive(Deserialize)]
pub struct Label {
    pub zh: String,
}

#[derive(Deserialize)]
pub struct Field {
    pub key: String,
    pub kind: String,
    pub label: Label,
    pub purpose: Option<Purpose>,
    pub role: Option<Role>,
    pub optional: bool,
    pub default: String,
    pub live: bool,
    pub choices: BTreeMap<String, Label>,
    pub when: Values,
    min: Option<i32>,
    max: Option<i32>,
    hint: Option<Label>,
}

pub fn show_fields(fields: &[Field], values: &Values) {
    for field in fields {
        let value = if field.kind == "secret" {
            "<隐藏输入>".to_owned()
        } else {
            clean(values.get(&field.key).unwrap_or(&field.default))
        };
        let mut notes = vec![field.kind.clone()];
        if field.purpose == Some(Purpose::RoomProtocol) {
            notes.push("房间协议".into());
        }
        if field.kind == "image" {
            notes.push("PNG 文件绝对路径".into());
        }
        if let Some(role) = field.role {
            notes.push(if role == Role::Host { "host" } else { "join" }.into());
        }
        if field.optional {
            notes.push("可选".into());
        }
        if field.live {
            notes.push("可在线修改".into());
        }
        if let (Some(min), Some(max)) = (field.min, field.max) {
            notes.push(format!("{min}..{max}"));
        }
        if !field.choices.is_empty() {
            notes.push(field.choices.keys().cloned().collect::<Vec<_>>().join("|"));
        }
        for (key, value) in &field.when {
            notes.push(format!("当 {key}={}", clean(value)));
        }
        println!(
            "{}={}  {}  [{}]",
            field.key,
            value,
            clean(&field.label.zh),
            notes.join(", ")
        );
        if let Some(hint) = &field.hint {
            println!("  {}", clean(&hint.zh));
        }
    }
}

pub fn assignment<'a, 'b>(fields: &'a [Field], pair: &'b str) -> Result<(&'a Field, &'b str)> {
    let (key, value) = pair
        .split_once('=')
        .ok_or_else(|| usage("请使用 KEY=VALUE 设置字段。"))?;
    let field = fields
        .iter()
        .find(|f| f.key == key)
        .ok_or_else(|| usage("未知字段，请检查字段名称。"))?;
    if field.kind == "secret" {
        return Err(usage(
            "请通过隐藏输入填写秘密字段，房间密码使用 --password。",
        ));
    }
    Ok((field, value))
}

impl Plugin {
    pub fn browse(&self, engine: &Engine) -> Result<Vec<Lobby>> {
        if !self.manifest.capabilities.lobby_browser {
            return Err(usage("此插件没有房间大厅。"));
        }
        let result = engine.query("browse", Some(self), None)?;
        let Event::Rooms { items } = serde_json::from_value(result)? else {
            return Err(Failure::Protocol);
        };
        Ok(items)
    }

    pub fn account(&self, engine: &Engine, command: &str, profile: &Profile) -> Result<()> {
        let provider = self
            .manifest
            .account
            .as_ref()
            .ok_or_else(|| usage("此插件没有账号功能。"))?;
        let action = AccountAction::try_from(command).map_err(|_| Failure::Protocol)?;
        if provider.mode == AccountMode::Profile
            && let Some(key) = &provider.field
        {
            if action != AccountAction::Account {
                return Err(usage(format!(
                    "请用 player {} {key}=昵称 设置名称。",
                    self.manifest.id
                )));
            }
            let name = profile
                .config
                .get(key)
                .or_else(|| {
                    self.manifest
                        .fields
                        .iter()
                        .find(|f| f.key == *key)
                        .map(|f| &f.default)
                })
                .ok_or(Failure::Protocol)?;
            println!("{key}={}", clean(name));
            return Ok(());
        }
        if !provider.mode.supports(action) {
            return Err(usage("请在平台客户端中退出账号。"));
        }
        let result = engine.query(command, Some(self), None)?;
        let Event::Account(identity) = serde_json::from_value(result)? else {
            return Err(Failure::Protocol);
        };
        println!(
            "{}  {}",
            if identity.online {
                "已登录"
            } else {
                "未登录"
            },
            clean(&identity.name)
        );
        Ok(())
    }
}

impl Catalog {
    pub fn preferences(&mut self, engine: &Engine, args: &[String]) -> Result<()> {
        for pair in args {
            let (key, value) = pair
                .split_once('=')
                .ok_or_else(|| usage("请使用 KEY=VALUE 修改设置。"))?;
            let slot = self
                .settings
                .core
                .get_mut(key)
                .ok_or_else(|| usage("未知设置，请运行 settings 查看。"))?;
            *slot = match slot {
                Value::Bool(_) => json!(
                    value
                        .parse::<bool>()
                        .map_err(|_| usage("请输入 true 或 false。"))?
                ),
                Value::Number(_) => json!(
                    value
                        .parse::<u64>()
                        .map_err(|_| usage("请输入非负整数。"))?
                ),
                _ => json!(value),
            };
        }
        if !args.is_empty() {
            engine.query("preferences", None, Some(&json!(self.settings.core)))?;
        }
        for (key, value) in &self.settings.core {
            println!(
                "{key}={}",
                value
                    .as_str()
                    .map(clean)
                    .unwrap_or_else(|| value.to_string())
            );
        }
        Ok(())
    }

    pub fn adapter(&mut self, engine: &Engine, args: &[String]) -> Result<()> {
        for pair in args {
            let (field, value) = assignment(&self.adapter_fields, pair)?;
            self.settings
                .adapter
                .insert(field.key.clone(), value.into());
        }
        if !args.is_empty() {
            engine.query("adapter", None, Some(&json!(self.settings.adapter)))?;
        }
        show_fields(&self.adapter_fields, &self.settings.adapter);
        Ok(())
    }

    pub fn history(&self, engine: &Engine, args: &[String]) -> Result<()> {
        let body = match args {
            [] => {
                if self.settings.history.is_empty() {
                    println!("暂无联机记录。");
                }
                for item in &self.settings.history {
                    let role = if item.host { "host" } else { "join" };
                    println!(
                        "{}  {}  {role}  {}  {}",
                        item.time,
                        item.plugin,
                        clean(&item.room),
                        clean(&item.owner)
                    );
                }
                return Ok(());
            }
            [action] if action == "clear" => json!({"all": true}),
            [action, time] if action == "remove" => {
                json!({"time": time.parse::<u64>().map_err(|_| usage("请输入记录首列的时间戳。"))?})
            }
            _ => return Err(usage("history [clear | remove TIME]")),
        };
        engine.query("history", None, Some(&body))?;
        println!("联机记录已更新。");
        Ok(())
    }
}
