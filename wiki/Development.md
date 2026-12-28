# Meridian 开发指南

[English](Development.en.md) · [Wiki 首页](Home.md) · [插件与 SDK](Plugins.md) · [进程协议](Protocol.md)

先构建 Meridian，再用一个本地聊天回显插件检查清单、配置传递和双向通信。这个示例在单机运行，调试时只需要一个终端。

## 构建与测试

在 Windows x64 上安装 PowerShell 7、Rust stable 的 `x86_64-pc-windows-msvc` 工具链、Visual Studio C++ 构建工具和 Windows SDK。进入包含[工作区清单](../Cargo.toml)的 Meridian 根目录运行以下命令。

```powershell
pwsh -File ./build.ps1
cargo test --locked --workspace --all-features
.\dist\Release\meridian.exe plugins
.\dist\Release\meridian.exe fields steam
```

[构建脚本](../build.ps1)默认生成 Release 目录。`dist/Release/meridian.exe` 从同目录启动 `multiplayer_engine.exe`，内置插件位于 `data/multiplayer/steam/`。检查 `plugins` 中的 `steam` 和 `fields steam` 中的 `mode` 选项，即可确认引擎发现了构建出的插件。连接两台设备时按[命令行指南](CLI.md)分别执行房主和加入方步骤。

调试引擎或 Steam 插件时，用 `pwsh -File ./build.ps1 -Configuration Debug` 生成 `dist/Debug/`，调试符号位于 `target/debug/`。桌面应用可用 `-Embedded` 构建引擎和 Steam 插件，通过 `-OutputDirectory` 指定应用运行目录，`-TargetDirectory` 指定 Cargo 构建目录。

## 用本机消息验证插件

### 创建独立项目

在 `Meridian` 的上一级目录打开 PowerShell，让 `demo` 和 `Meridian` 并列。后续命令从 `demo` 根目录运行。

```powershell
cargo new --bin --edition 2024 demo
Set-Location ./demo
New-Item -ItemType Directory -Force ./package/demo/lang
```

将 `demo/Cargo.toml` 的依赖区改为下列内容。SDK 的包版本、Rust 版次和许可证继承自 Meridian 工作区，路径应指向完整检出中的 `crates/sdk`。

```toml
[dependencies]
multiplayer_sdk = { path = "../Meridian/crates/sdk" }
```

将 `src/main.rs` 替换为以下入口。`run` 读取首行请求并持续接收命令，回调在本地端点就绪后报告一次 `ready`。每收到一条聊天命令，就用配置中的昵称回显消息。

```rust
use multiplayer_sdk::{Command, Event, emit, ready, run};

fn main() {
    run(|request, mut commands| async move {
        let name = request.value("nickname")?.to_owned();
        ready(None, "127.0.0.1");
        while let Some(command) = commands.recv().await {
            if let Command::Chat { text } = command {
                emit(Event::Chat { name: name.clone(), text });
            }
        }
        Ok(())
    });
}
```

### 准备插件目录

创建 `package/demo/plugin.toml`，通过 `[account]` 将 `nickname` 绑定到「玩家资料」。创建和加入房间共用保存的昵称。`path` 对应构建后复制到同一目录的文件名。

```toml
protocol = 1
id = "demo"
version = "0.1.0"
name = "plugin_name"
description = "description"

[entry]
type = "exe"
path = "demo.exe"

[account]
provider = "demo"
mode = "profile"
name = "plugin_name"
field = "nickname"

[room]
implementation = "plugin"
chat = true

[[fields]]
key = "nickname"
kind = "text"
label = "nickname"
default = "Player"
```

为清单引用的每个文案键提供两种语言的文本。

`package/demo/lang/zh.toml`

```toml
plugin_name = "本地回显"
description = "用聊天消息检查进程通信。"
nickname = "昵称"
```

`package/demo/lang/en.toml`

```toml
plugin_name = "Local echo"
description = "Check process communication with a chat message."
nickname = "Nickname"
```

### 启动会话

```powershell
cargo build --release
Copy-Item ./target/release/demo.exe ./package/demo/ -Force
$cli = '../Meridian/dist/Release/meridian.exe'
& $cli --data-dir ./test-state --plugins ./package plugins
& $cli --data-dir ./test-state --plugins ./package player demo nickname=Alex
& $cli --data-dir ./test-state --plugins ./package host demo
```

`--plugins` 指向包含插件子目录的目录。`--data-dir` 将本次调试的设置和历史写入 `test-state`。第一条 CLI 命令应列出 `demo`。第二条保存昵称。第三条显示已连接后输入 `chat hello`，应看到 `<Alex> hello`。输入 `quit` 关闭会话。要分发示例，可将 `package/demo/` 的内容压缩为 `demo-windows-x64.zip`，让 `plugin.toml` 位于压缩包根目录。

## 定位启动和通信问题

可直接在 PowerShell 中运行示例入口，逐行输入请求，观察每行响应。

```powershell
./package/demo/demo.exe
```

发送第一行，等到 `ready` 后再发送第二行。预期收到带 `name = "Alex"` 的 `chat` 事件。在 Windows 控制台按 Ctrl+Z 后回车，结束标准输入。

```jsonl
{"protocol":1,"plugin":"demo","role":"host","config":{"nickname":"Alex"},"ports":[]}
{"command":"chat","text":"hello"}
```

| 现象 | 检查方法 |
| --- | --- |
| `plugins` 找不到插件或列出无效路径 | 核对搜索目录层级、重复 ID、入口文件和双语键。引擎在[加载清单](../crates/engine/src/manifest.rs)时就检查文件是否存在。 |
| 直接运行成功，经过引擎返回 `protocol` | 引擎以插件目录为工作目录。检查标准输出中的日志、换行、事件顺序和声明的能力。引擎会丢弃插件标准错误，直接运行时可在标准错误查看诊断。 |
| 会话在 `ready` 前退出或超时 | 在 `start` 回调和首个事件处设置断点。启动后保持标准输入打开，SDK 收到 EOF 会取消回调。一次性管道会在写完请求后立即关闭输入。 |
| Steam 提示 `modeMismatch`，或虚拟网卡启动失败 | 用 `fields steam` 检查双方模式，再核对插件目录的网卡助手和运行库。创建临时网卡时在 Windows 确认授权。 |

扩展示例时，可在[插件与 SDK](Plugins.md)中选择需要的房间、转发和局域网模块。字段类型、超时和分批事件详见[进程协议](Protocol.md)。
