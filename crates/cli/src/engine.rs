use crate::{Failure, Result, catalog::Plugin, clean, usage};
use multiplayer_sdk::MAX_LINE;
use serde::Serialize;
use serde_json::Value;
use std::{
    env,
    io::{BufRead, BufReader, Write},
    path::{PathBuf, absolute},
    process::{Child, ChildStdin, Command, Stdio},
};

pub struct Engine {
    executable: PathBuf,
    data: PathBuf,
    plugins: Vec<PathBuf>,
}

impl Engine {
    pub fn new(data: Option<PathBuf>, mut plugins: Vec<PathBuf>) -> Result<Self> {
        let mut executable = env::current_exe()?;
        executable.set_file_name("multiplayer_engine.exe");
        if !executable.is_file() {
            return Err(Failure::Runtime(
                "请将 multiplayer_engine.exe 放在 meridian.exe 旁。".into(),
            ));
        }
        let data = match data {
            Some(dir) => absolute(dir)?,
            None => PathBuf::from(
                env::var_os("LOCALAPPDATA")
                    .ok_or_else(|| usage("请用 --data-dir 指定数据目录。"))?,
            )
            .join("Meridian"),
        };
        if plugins.is_empty() {
            plugins.push(executable.with_file_name("data").join("multiplayer"));
            plugins.push(data.join("plugins"));
        }
        Ok(Self {
            executable,
            data,
            plugins,
        })
    }

    pub fn launch(
        &self,
        action: &str,
        plugin: Option<&Plugin>,
        body: Option<&Value>,
    ) -> Result<Process> {
        let mut cmd = Command::new(&self.executable);
        cmd.arg(action);
        if let Some(plugin) = plugin {
            cmd.arg(&plugin.path);
        }
        cmd.arg(&self.data);
        if matches!(action, "catalog" | "preferences") {
            cmd.args(&self.plugins);
        }
        let mut process = Process(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?);
        if let Some(body) = body {
            send(process.0.stdin.as_mut().unwrap(), body)?;
        }
        if action != "start" {
            process.close_input();
        }
        Ok(process)
    }

    pub fn query(
        &self,
        action: &str,
        plugin: Option<&Plugin>,
        body: Option<&Value>,
    ) -> Result<Value> {
        let mut process = self.launch(action, plugin, body)?;
        let mut result = None;
        for response in process.events() {
            let value = response?;
            if value["event"] == "authorize" {
                let url = value["url"].as_str().ok_or(Failure::Protocol)?;
                println!("请打开以下地址完成登录\n{}", clean(url));
            } else {
                result = Some(value);
            }
        }
        let status = process.wait();
        if let Some(value) = result {
            if value["event"] == "error" {
                return Err(Failure::Runtime(engine_error(
                    plugin,
                    value["code"].as_str().ok_or(Failure::Protocol)?,
                )));
            }
            status?;
            return Ok(value);
        }
        status?;
        Err(Failure::Protocol)
    }
}

pub fn engine_error(plugin: Option<&Plugin>, code: &str) -> String {
    let reason = plugin
        .and_then(|p| p.manifest.errors.get(code))
        .map(|label| label.zh.as_str())
        .unwrap_or(match code {
            "config" => "请核对设置和必填字段。",
            "ports" | "lanPorts" | "duplicate" | "address" => "请核对端口、地址与重复的映射。",
            "portsRequired" => "当前模式要求至少共享一个端口。",
            "portsLimit" => "共享端口数量超过当前模式的上限。",
            "portsFixed" => "当前模式下只能在创建房间时选择共享端口。",
            "primaryConflict" => "此服务或映射端口已用作主端口。请选择其他端口。",
            "invite" => "请检查邀请码。",
            "timeout" => "等待连接超时。",
            "disconnected" => "连接已断开。",
            "save" => "无法保存设置，请检查数据目录。",
            "launch" | "exited" => "插件启动失败或已退出。",
            "kicked" => "房主已将你移出房间。",
            "banned" => "房主已禁止你加入房间。",
            _ => "联机操作失败。",
        });
    format!("{} ({})", clean(reason), clean(code))
}

pub struct Process(Child);

impl Process {
    pub fn events(&mut self) -> impl Iterator<Item = Result<Value>> + use<> {
        let output = self.0.stdout.take().unwrap();
        BufReader::new(output)
            .lines()
            .map(|line| Ok(serde_json::from_str(&line?)?))
    }

    pub fn input(&mut self) -> Option<&mut ChildStdin> {
        self.0.stdin.as_mut()
    }

    pub fn close_input(&mut self) {
        self.0.stdin.take();
    }

    pub fn wait(&mut self) -> Result<()> {
        let status = self.0.wait()?;
        if !status.success() {
            return Err(Failure::Runtime(format!("联机引擎退出 ({status})")));
        }
        Ok(())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub fn send(input: &mut ChildStdin, command: &impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec(command)?;
    bytes.push(b'\n');
    if bytes.len() > MAX_LINE as usize {
        return Err(usage("请求过长，请减少字段或缩短内容。"));
    }
    input.write_all(&bytes)?;
    Ok(())
}
