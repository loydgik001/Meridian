# 插件清单与 Rust SDK

[English](Plugins.en.md) · [Wiki 首页](Home.md) · [开发指南](Development.md) · [进程协议](Protocol.md)

`plugin.toml` 声明插件支持的界面、配置和命令。插件可以自行实现网络逻辑，也可以在编译时启用 [Rust SDK](../crates/sdk/Cargo.toml) 的房间、转发和虚拟局域网模块。完整的最小插件见[本地回显示例](Development.md)。

## 包结构和语言文件

包根目录放置 `plugin.toml`、入口文件和运行库。`[entry]` 的 `type` 为 `exe` 或 `dll`，`path` 是带相应小写扩展名的文件名。协议版本为 `protocol = 1`。可选的 `version` 长度为 1–64 个 UTF-8 字节，去掉首尾空白和控制字符后填写。插件 ID、入口文件主名、图标主名、字段键和选项值由 1–64 个 ASCII 字母、数字、下划线或连字符组成。

- 清单和每个语言文件各限 65,536 字节。`lang/zh.toml` 和 `lang/en.toml` 使用平面键值表。`name`、`description`、`label`、`hint`、`group`、选项名称和 `[errors]` 中的值均引用翻译键。每个译文应包含可见文字，至多 1,024 个 UTF-8 字节。
- 可用 `icon = "icon.png"` 指定根目录中的 PNG，最大 512 KiB，宽高各 1–1024 像素。省略时客户端可使用通用图标。
- 参考 [Steam 清单](../plugins/steam/plugin.toml)、[中文词典](../plugins/steam/lang/zh.toml)和[英文词典](../plugins/steam/lang/en.toml)。文件和字段校验见[清单加载器](../crates/engine/src/manifest.rs)。

## 声明能力

`implementation = "core"` 表示插件链接并调用相应 SDK 模块，引擎据此准备模块参数。`"plugin"` 表示插件自行实现。各项布尔能力默认关闭，字段定义见 [capabilities.rs](../crates/sdk/src/capabilities.rs)。

| 表 | 约束与用途 |
| --- | --- |
| `[capabilities]` | `friends` 启用房主邀请。`avatars` 依赖 `room.members`。`lobby_browser` 需要邀请码字段。`relay_selection` 和 `relay` 类型字段须同时声明。 |
| `[room]` | `members`、`chat`、`password` 控制成员、聊天和密码。`moderation` 依赖 `members`，启用房主移出、封禁和解封。SDK 房间启用密码时需要 `room_password` 字段。 |
| `[forwarding]` | SDK 转发至少启用 `tcp` 或 `udp` 之一。`approval` 需要端口协议，`remapping` 需要 `approval`。 |
| `[lan]` | 固定使用虚拟局域网时可以省略 `when`。同时支持端口转发时用 `when` 指定局域网模式。 |
| `[account]` | `provider` 相同的插件共享 `FLSL_ACCOUNT_DIR` 指向的账号目录。`name` 引用翻译键。`mode` 为 `profile`（`field` 绑定昵称文本字段）、`client`（客户端身份）或 `managed`（独立授权）。可选的 `anonymous` 指向双方共用、无条件显示的开关字段。 |

### 配置字段

最多声明 64 个 `[[fields]]`，按顺序解析，每个 `key` 唯一。配置值使用字符串，单个值最多 4,096 个 UTF-8 字节。`optional = true` 允许空值。

- `kind` 可选 `text`、`secret`、`file`（EXE 绝对路径）、`port`、`integer`、`choice`、`toggle` 或 `relay`。整数用 `min` 和 `max` 限定范围。`choice` 用 `choices` 映射选项值和译文键。为选择和开关字段设置有效的 `default`，开关使用 `"true"` 或 `"false"`。`secret` 默认值为空，引擎只在会话中传递其值。
- `scope = "room"` 用于创建或加入，`scope = "settings"` 用于插件设置。`role` 可限定 `host` 或 `join`。`when` 的所有条件都要匹配前面已生效的字段。房主可在会话中修改标记了 `live = true` 的房间字段。
- `purpose` 标识房间字段的用途，每种用途最多一个。`invite_code` 对应加入者的 `secret`，`room_name` 对应房主可用的 `text`，`room_password` 对应启用密码后的 `secret`。请求中的 `purposes` 将用途映射到字段键，实际值在 `config` 中。

### 在一个插件中切换模式

下面的清单片段通过 `mode` 选择传输。`[lan].when` 只能引用一个双方共用、无条件显示、必填且具有两个选项的设置字段。客户端可以在创建和加入房间时显示该字段。

```toml
[forwarding]
implementation = "core"
tcp = true
udp = true
approval = true
remapping = true

[lan]
implementation = "core"
default_mtu = 1280
when = { mode = "lan" }

[[fields]]
key = "mode"
kind = "choice"
scope = "settings"
label = "network_mode"
default = "ports"
choices = { ports = "mode_ports", lan = "mode_lan" }

[[fields]]
key = "bindAddress"
kind = "text"
label = "field_bind"
scope = "settings"
role = "join"
when = { mode = "ports" }
default = "127.0.0.1"

[[fields]]
key = "invite"
kind = "secret"
purpose = "invite_code"
label = "field_invite"
scope = "room"
role = "join"
```

选择 `ports` 时，引擎传入 `forwarding` 和端口列表。选择 SDK 的 `lan` 时，引擎设置 `request.lan = true`，省略 `forwarding`，暂停端口计划，传入空的 `ports`。引擎将当前角色适用的[共享网卡字段](../crates/engine/src/manifest/adapter/fields.toml)加入 `config`，插件应将这些键留给引擎。用户留空 MTU 时使用 `default_mtu`（576–1500 字节，默认 1280）。

## 接入 Rust SDK

外置插件与 `Meridian` 并列检出时，在插件的 `Cargo.toml` 选择需要的功能。只使用进程协议时可省略 `features`。

```toml
[dependencies]
multiplayer_sdk = { path = "../Meridian/crates/sdk", features = ["room", "forwarding", "lan"] }
```

`run(start)` 接收异步回调 `start(Request, Commands) -> Result<()>`。用 `ready` 报告就绪，用 `peers` 或 `emit` 发送事件。标准输入关闭时 SDK 取消回调，插件按资源生命周期释放连接和自建子进程。

要支持查询，用 `run_plugin(provider, start)` 并实现 `Provider`。`account(AccountAction)` 返回 `Identity`，`browse` 和 `relays` 分别返回房间与中转列表。`Invitations::handle` 将好友和邀请命令交给平台实现。DLL 可以调用 `dispatch(action, provider, start)`。见[入口与查询接口](../crates/sdk/src/provider.rs)。

### 连接和房间

对每个已认证的对端，`Link::channel(capacity)` 返回 `(link, incoming, outgoing)`。传输层将收到的消息写入 `incoming`，从 `outgoing` 读取 `Packet::Reliable` 或 `Packet::Datagram` 发给对端。应用把 `link` 交给转发或局域网模块。

1. 使用 [`room` 模块](../crates/sdk/src/room/mod.rs)时，用 `Platform` 提供玩家 ID、昵称和平台服务，用 `Connection` 接入底层传输。插件生成并解析邀请码，传输层认证对端的 `u64` 身份。握手使用可靠有序的消息，游戏数据包的首字节为房间控制消息预留 `0xff`。
2. [房主](../crates/sdk/src/room/host.rs)调用 `room::host(platform, code, connections, &request, commands).await?`，通过 `connections` 提交 `(peer_id, connection)`。[加入者](../crates/sdk/src/room/guest.rs)调用 `room::join(platform, host_id, code, connection, &request, commands).await?`。
3. 两者都返回 `(room, activate)`。`Room::Host` 提供邀请码、已接纳的连接和端口更新，`Room::Guest` 提供连接房主的 `Link`。本地端点就绪并发送 `ready` 后，调用 `activate.send(())` 启动房间事件。

房间模块按用途读取房间名称和密码，还会读取 `capacity`、`visibility`、`allowAnonymous`、`passwordAttempts` 和 `passwordWindow`。支持成员资料时，可在 `Platform` 中提供 `profile_url` 和 `version`。参见 [Steam 平台实现](../plugins/steam/src/session.rs)。

如果传输层能测量连接质量，在 `Connection::pump` 中等待 `input.member_id()` 返回 `Some(id)`。此时本机已上报该成员，可将认证后的 ID 转为字符串，填入 `LinkInfo`，用 `emit(Event::Link(info))` 发送本地测量结果。字段和更新规则见[进程协议](Protocol.md)。

### 端口转发

启用 SDK 房间时，房主把 `Room::Host` 中的两个通道交给 [`forwarding::host_room(incoming, ports)`](../crates/sdk/src/forwarding/mod.rs)。自定义房间协议若只接收端口更新命令，可直接调用 `forwarding::share_ports(request.ports, incoming, commands)`。两者都会跟踪访客人数、更新共享端口，并在访客断开时释放对应连接。需要逐个管理访客时，可对单条连接使用 `forwarding::host(link, ports.clone())`。

[`forwarding::Guest`](../crates/sdk/src/forwarding/guest.rs) 读取 `bindAddress`、`autoApprove` 和 `rememberApprovals`，接收首份端点列表后发送 `ready` 并执行回调。下面的示例适用于自行实现房间、命令流只接收端口绑定请求的加入者。

```rust
use multiplayer_sdk::{Commands, Link, Request, Result, forwarding, peers};

async fn forward_guest(request: &Request, commands: Commands, link: Link) -> Result<()> {
    let guest = forwarding::Guest::new(request, commands)?;
    guest.run(link, || peers(1), None).await
}
```

同时使用 SDK 房间时，在回调中发送激活信号，第三个参数传入 `Some(sender)`，将其他命令转给 `room::join` 的接收通道。参见 [Steam 会话入口](../plugins/steam/src/main.rs)。

### 虚拟局域网

用 [`Lan::new(&request)?`](../crates/sdk/src/lan/mod.rs) 创建实例。房主调用 `lan.host(code, incoming, on_ready).await`，通过 `incoming` 提交已认证的 `Link`。加入者调用 `lan.join(link, on_ready).await`。网卡就绪后 SDK 发送 `ready` 和 `lan`，再调用 `on_ready`。使用 SDK 房间时在回调中发送激活信号。

支持大厅发现的房主应调用 `lan.host_when_ready(open).await`。将建房和发布大厅的操作放进 `open` 这个异步任务，返回 `Ok((code, incoming, on_ready))`。SDK 在网卡授权和配置完成后才执行该任务，避免玩家在房主等待授权时加入并超时。可参考 [Steam 建房流程](../plugins/steam/src/main.rs)。

在 Meridian 根目录构建网卡助手。Windows 下，SDK 会在当前进程的可执行文件旁查找 `lan_adapter.exe`。打包 EXE 插件时将 `target/release/lan_adapter.exe` 和 [Wintun 目录](../crates/sdk/wintun/)中的 `wintun.dll`、`LICENSE.txt` 放到插件入口旁。

```powershell
cargo build --locked --release -p multiplayer_sdk --features lan --bin lan_adapter
```

## 外置插件参考

将外置插件仓库与 Meridian 放在同一父目录，在各自仓库运行 `pwsh -File ./build.ps1`。

- [Meridian-EasyTier](https://github.com/loydgik001/Meridian-EasyTier) 使用基础 SDK，自行实现 Scaffolding 大厅、邀请码和转发。脚本校验 EasyTier 压缩包并生成 `dist/Meridian-EasyTier-windows-x64.zip`。
- [Meridian-Tailscale](https://github.com/loydgik001/Meridian-Tailscale) 自行实现房间和 tsnet 传输，按 `request.lan` 选择 `forwarding` 或 `lan`。脚本还需 Go，生成含网卡组件的 `dist/Meridian-Tailscale-windows-x64.zip`。
