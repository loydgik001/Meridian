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
| `[room]` | `members`、`chat`、`password` 控制成员、聊天和密码。`latency`（端到端测速）和 `moderation`（移出、封禁和解封）都依赖 `members`。SDK 房间启用密码时需要 `room_password` 字段。 |
| `[forwarding]` | SDK 转发至少启用 `tcp` 或 `udp` 之一。`approval` 需要端口协议，`remapping` 需要 `approval`。 |
| `[lan]` | 固定使用虚拟局域网时可以省略 `when`。同时支持端口转发时用 `when` 指定局域网模式。 |
| `[account]` | `provider` 相同的插件共享 `FLSL_ACCOUNT_DIR` 指向的账号目录。`name` 引用翻译键。`mode` 为 `profile`（`field` 绑定昵称文本字段）、`client`（客户端身份）或 `managed`（独立授权）。可选的 `anonymous` 指向双方共用、无条件显示的开关字段。 |

### 玩家资料

`[account]` 引用的配置字段由「玩家资料」统一编辑，创建和加入共用。字段须对两种角色可见，使用设置作用域。引擎按插件 ID 保存这些值，房间预设只保存房间与连接选项。

- `profile` 使用 `field` 引用本地昵称，`avatar` 可引用可选的 `image` 字段。这两个字段须无条件生效。昵称最多 256 个 UTF-8 字节。
- `client` 或 `managed` 可以用 `anonymous` 引用匿名开关。若为匿名玩家提供昵称，`field` 引用的 `text` 字段须只在该开关为 `"true"` 时生效。见 [Steam 清单](../plugins/steam/plugin.toml)。
- 登录后的头像由 `Provider::account` 返回。账号查询和 `player` 写入格式见[进程协议](Protocol.md)。

### 配置字段

最多声明 64 个 `[[fields]]`，按顺序解析，每个 `key` 唯一。配置值使用字符串，单个值最多 4,096 个 UTF-8 字节。`optional = true` 允许空值。

- `kind` 可选 `text`、`secret`、`file`、`image`、`port`、`integer`、`choice`、`toggle` 或 `relay`。`kind = "file"` 传递 EXE 的绝对路径，`kind = "image"` 传递 PNG 的绝对路径。引擎校验路径和扩展名，插件读取并校验文件内容。
- 整数用 `min` 和 `max` 限定范围。`choice` 用 `choices` 映射选项值和译文键。为选择和开关字段设置有效的 `default`，开关使用 `"true"` 或 `"false"`。`secret` 默认值为空，引擎只在会话中传递其值。
- `scope = "room"` 用于创建或加入，`scope = "settings"` 用于插件设置。`role` 可限定 `host` 或 `join`。`when` 的所有条件都要匹配前面已生效的字段。房主可在会话中修改标记了 `live = true` 的房间字段。
- `purpose` 标识房间字段的用途，每种用途最多一个。`invite_code` 对应加入者的 `secret`，`room_name` 对应房主可用的 `text`，`room_password` 对应启用密码后的 `secret`。请求中的 `purposes` 将用途映射到字段键，实际值在 `config` 中。

### 按房间协议选择能力

`purpose = "room_protocol"` 标记双方共用、必填、无条件显示的 `choice` 房间字段，协议在会话期间固定。声明 `invite_code` 后，可用 `[invite_prefixes]` 将邀请码前缀映射到一个或多个双方共用、非 `live` 的 `choice` 字段。前缀为 1–32 个可见 ASCII 字符。加入时，引擎在匹配时忽略邀请码首尾空白，按区分大小写的最长前缀覆盖传入的选项，再计算生效字段。插件负责校验完整邀请码。

`[[room.overrides]]` 和 `[[forwarding.overrides]]` 各最多 32 条。每个表按声明顺序选出首条 `when` 全部匹配的规则，用其中列出的字段覆盖本表基础值。其余字段继承基础值。没有匹配项时使用整张基础表。条件引用双方共用、必填、非 `live` 的 `choice` 或 `toggle` 字段。每条规则至少包含一个条件和一个覆盖字段。将具体条件写在通用条件之前，引擎会拒绝被前一条完全覆盖的规则。

以下片段使用 EasyTier 的协议名。选择 `scaffolding` 时，插件自行管理房间，继承成员列表、聊天和测速能力，关闭移出和封禁功能，建房时只接受一个 TCP 端口。

```toml
[invite_prefixes]
"U/" = { room_protocol = "scaffolding" }
"ET2-" = { room_protocol = "meridian" }

[room]
implementation = "core"
members = true
chat = true
latency = true
moderation = true

[[room.overrides]]
when = { room_protocol = "scaffolding" }
implementation = "plugin"
moderation = false

[forwarding]
implementation = "core"
tcp = true
udp = true

[[forwarding.overrides]]
when = { room_protocol = "scaffolding" }
udp = false
port_selection = "fixed"
max_ports = 1
extra_ports = true

[[fields]]
key = "room_protocol"
purpose = "room_protocol"
kind = "choice"
label = "protocol"
default = "meridian"
choices = { meridian = "meridian", scaffolding = "scaffolding" }

[[fields]]
key = "invite"
purpose = "invite_code"
kind = "secret"
label = "invite"
role = "join"
```

### 端口选择策略

`[forwarding].port_selection` 决定房主何时选择端口。`max_ports` 可设为 1–128，默认 128。引擎合并手动规则和进程监听端口后按协议和映射端口计数，TCP 7777 和 UDP 7777 占两个名额。

| 策略 | 建房时 | 房间内 |
| --- | --- | --- |
| `deferred`（默认） | 允许空列表 | 可更新、跟踪或清空 |
| `required` | 至少一个有效端口 | 可更新或跟踪，列表须保持非空 |
| `fixed` | 至少一个有效端口 | 锁定初始列表，停止跟踪该列表的进程 |

`extra_ports = true` 仅适用于 `implementation = "core"` 且策略为 `fixed` 的转发。主端口遵守建房限制。支持扩展的连接可另行共享一组 TCP/UDP 端口，使用 `Forwarding::editable()` 返回的 `deferred` 策略，独立上限为 128，支持批准和本地端口重映射。参见[进程协议](Protocol.md)中的 `primary` 和 `sharing` 事件。

### 在一个插件中切换模式

下面的清单片段通过 `mode` 选择传输。`[lan].when` 只能引用一个双方共用、必填、非 `live` 且有两个选项的 `choice` 设置字段。这个字段可以用 `when = { room_protocol = "meridian" }` 限定适用的房间协议。客户端可在创建和加入房间时显示生效的选项。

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

外置插件与 `Meridian` 并列检出时，在插件的 `Cargo.toml` 选择所需功能。以下示例使用 SDK v0.2.0 和本机 TCP/UDP 桥接。`overlay` 会启用 `room` 和 `forwarding`。自行实现 `Connection` 时可以直接选择这两项，只使用进程协议时可省略 `features`。

```toml
[dependencies]
multiplayer_sdk = { path = "../Meridian/crates/sdk", version = "0.2.0", features = ["overlay", "lan"] }
tokio = { version = "1", features = ["macros", "net", "sync"] }
```

`run(start)` 接收异步回调 `start(Request, Commands) -> Result<()>`。用 `ready` 报告就绪，用 `peers` 或 `emit` 发送事件。标准输入关闭时 SDK 取消回调。回调结束或取消后，SDK 会等待 `Provider::shutdown()`，插件可在这里完成传输层关闭握手并回收子进程。宿主在关闭标准输入后最多等待 3 秒。

要支持查询，用 `run_plugin(provider, start)` 并实现 `Provider`。`account(AccountAction)` 返回 `Identity`，`browse` 和 `relays` 分别返回房间与中转列表。`Invitations::handle` 将好友和邀请命令交给平台实现。DLL 可以调用 `dispatch(action, provider, start)`。见[入口与查询接口](../crates/sdk/src/provider.rs)。

### 房间和成员测速

在清单中加入以下声明，引擎会将房间能力写入 `request.room`。其中 `latency` 仅在启用时传入。

```toml
[room]
implementation = "core"
members = true
latency = true
```

[房间模块](../crates/sdk/src/room/mod.rs)通过 `Platform` 获取玩家 ID、昵称和平台服务。插件生成并解析邀请码，传输层认证对端的 `u64` 身份。房间模块按用途读取名称和密码，还会读取 `capacity`、`visibility`、`allowAnonymous`、`passwordAttempts` 和 `passwordWindow`。

选择由玩家提供头像时，开启 `capabilities.avatars`，让所有客户端的 `Platform::shares_avatars()` 返回 `true`。`local_avatar()` 返回可选的 32×32 RGBA 十六进制字符串。SDK 在成员加入后按连接身份分发头像，并向新成员补发已有头像。由平台查询头像的插件可实现 `track_avatars` 和 `refresh_avatars`。

在 `Platform` 中提供 `profile_url` 和 `version`，用 `supports_probe(version)` 标识可处理测速消息的版本。SDK 据此设置成员的 `canProbe`，加入方还会检查房主是否支持转发。[Steam](../plugins/steam/src/session.rs) 会跳过版本未知和 `0.1.x` 的对端。SDK 通过可靠房间消息自动处理测速和回声，自定义房间也可使用 [`latency::Probes`](../crates/sdk/src/latency.rs) 计时。命令和结果见[进程协议](Protocol.md)。

### 自定义房间协议

启用 `room` 后，自定义协议可用 [`room::Roster`](../crates/sdk/src/room/roster.rs) 管理成员、聊天和测速。插件负责协议编解码、识别连接上的发送者并协商功能。

1. 会话就绪后用 `Event::Features` 上报当前房间的 `chat`、`latency`、`moderation` 和 `extra_ports`。进程协议将 `extra_ports` 写作 `extraPorts`。房主可在 `ready` 后立即将该字段设为 `true`，允许提前配置额外端口。加入者与房主协商成功后才设为 `true`。用 `Event::Details` 补充房间简介和游戏名。协商结果改变时重新上报。
2. 用 `Roster::default()` 初始化名单，调用 `roster.publish(items)` 发布完整名单。`Member.can_chat` 对应可选的 `canChat`，`can_probe` 对应 `canProbe`。刷新名单会清理离场或失去测速能力的成员的待处理请求。
3. 将连接确认的成员 ID 和消息正文交给 `roster.chat(id, text)`。若返回 `Some(event)`，调用 `emit(event)`。SDK 按名单查找昵称并检查聊天权限和正文。
4. `roster.start_probe(id, token)` 为可测成员生成请求。转发时用 `Probe::route_from(sender)` 取出目标并写入发送者 ID，仅发往已接纳的目标。将收到的探测包交给 `roster.receive_probe(probe)`，发回它返回的回声。发起端收到匹配的回声后，SDK 自动上报延迟。

### 选择连接方式

- **自定义传输**。实现 `room::Connection`，握手期间仅接收不超过 1,024 字节的可靠有序消息。进入 `pump` 后将消息送入 `Input`，游戏包首字节为房间控制消息预留 `0xff`。等 `input.member_id()` 返回 `Some(id)` 后，才能用 `emit(Event::Link(info))` 上报本机测得的 `LinkInfo`。参见 [Steam 连接](../plugins/steam/src/steam.rs)。
- **已有消息通道**。`Link::channel(capacity)` 返回 `(link, incoming, outgoing)`。将收到的消息写入 `incoming`，从 `outgoing` 读取 `Packet::Reliable` 或 `Packet::Datagram` 发给对端。启用 `overlay` 后，用 [`room::LinkConnection::new(link, routes)`](../crates/sdk/src/room/link.rs) 接入房间，另行预留首字节 `0xfe` 表示拒绝原因。用 `.on_admitted(sender)` 在握手通过后放行游戏数据报。
- **本机 TCP/UDP 桥接**。启用 [`room::overlay`](../crates/sdk/src/room/overlay.rs) 后由 SDK 创建 `LinkConnection`。双方使用相同的 16 字节会话密钥和网络模式。TCP 承载握手、控制消息及超出 UDP 载荷限制的数据包。SDK 用每条连接单独生成的 16 字节令牌匹配 UDP 回程地址。LAN 模式会在房间握手前注册 UDP 路径，房间接纳后才交付游戏数据报。

### 组合房间、端口转发和虚拟局域网

同时启用 `room`、`forwarding` 和 `lan` 后，[`room::run`](../crates/sdk/src/room/run.rs) 按 `request.role` 和 `request.lan` 选择流程。把回调收到的 `controls` 交给 [`room::host`](../crates/sdk/src/room/host.rs) 或 [`room::join`](../crates/sdk/src/room/guest.rs)。端口模式下加入者的 `bind` 由转发器处理，其余命令进入房间。第三个参数只用于端口模式下的房主地址。

在 SDK 入口提供的 `LocalSet` 中运行以下片段，让桥接进程持续运行到会话结束。`request` 是 `&Request`，`code` 是邀请码，`key` 是会话密钥。异步回调 `identify(&mut TcpStream)` 返回 `Result<(u64, watch::Receiver<Option<LinkRoute>>)>`，包含已认证的对端 ID 和本地路径订阅。路径未知时使用 `None`。SDK 在上报名单后发送路径变化。

房主调用 `let (tcp, udp, address) = overlay::sockets().await?;`，将桥接流量转到该回环地址的同一 TCP 和 UDP 端口。并发运行桥接传输和房间，通道中传递 `(peer_id, LinkConnection)`。

```rust
use multiplayer_sdk::room::{self, overlay};
use tokio::sync::mpsc;

let (connections, incoming) = mpsc::channel(room::MAX_PEERS);
let host = room::run(request, commands, "127.0.0.1", async move |controls| {
    room::host(platform, code, incoming, request, controls).await
});
tokio::select! {
    result = overlay::host(tcp, udp, key, request.lan, connections, identify) => result,
    result = host => result,
}
```

加入者将本机桥接入口 `local` 传给 `overlay::join`，在其回调中运行完整会话。

```rust
overlay::join(local, key, request.lan, identify, async move |host, connection| {
    room::run(request, commands, "", async move |controls| {
        room::join(platform, host, code, connection, request, controls).await
    }).await
}).await
```

LAN 房主完成网卡配置后才调用建房回调，加入者收到分配的地址并配置好网卡后就绪。端口模式下房主建房后就绪，加入者等到首份端点列表才就绪。`room::run` 在发送 `ready` 后激活房间事件。手动组合时，建房和加入都返回 `(room, activate)`，由插件在 `ready` 后调用 `activate.send(())`。`Room::Host` 提供邀请码、已接纳的连接和端口更新，`Room::Guest` 提供连接房主的 `Link`。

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

手动接入 SDK 房间时，在回调中发送激活信号，第三个参数传入 `Some(sender)`，将其他命令转给 `room::join` 的接收通道。

为已就绪的自定义房间接入额外端口时，插件按连接协商独立的 `Link`。房主为整个房间维护一份初始为空的额外端口列表，按 `Command::Ports` 更新。每条协商成功的连接运行 `forwarding::host`，订阅当前列表和后续更新。加入者用 `Forwarding::editable()` 设置额外通道的转发参数，将 `Command::Bind` 送入专用通道，并调用 `Guest::attach(link)` 接入现有会话。房间负责发送唯一一次 `ready`。

### 虚拟局域网

用 [`Lan::new(&request)?`](../crates/sdk/src/lan/mod.rs) 创建实例。房主调用 `lan.host(code, incoming, on_ready).await`，通过 `incoming` 提交已认证的 `Link`。加入者调用 `lan.join(link, on_ready).await`。网卡就绪后 SDK 发送 `ready` 和 `lan`，再调用 `on_ready`。使用 SDK 房间时在回调中发送激活信号。

手动接入大厅发现时，房主调用 `lan.host_when_ready(open).await`。将建房和发布大厅的操作放进 `open` 这个异步任务，返回 `Ok((code, incoming, on_ready))`。SDK 在网卡授权和配置完成后才执行该任务，避免玩家在房主等待授权时加入并超时。

在 Meridian 根目录构建网卡助手。Windows 下，SDK 会在当前进程的可执行文件旁查找 `lan_adapter.exe`。打包 EXE 插件时将 `target/release/lan_adapter.exe` 和 [Wintun 目录](../crates/sdk/wintun/)中的 `wintun.dll`、`LICENSE.txt` 放到插件入口旁。

```powershell
cargo build --locked --release -p multiplayer_sdk --features lan --bin lan_adapter
```

## 插件参考

[Steam](../plugins/steam/src/main.rs)、EasyTier 和 Tailscale 的原生房间都使用 `room::run`。Steam 自行实现 `Connection`，两个外置插件共用 `overlay`。将外置插件仓库与 Meridian 放在同一父目录，在各自仓库运行 `pwsh -File ./build.ps1`。

- [Meridian-EasyTier](https://github.com/loydgik001/Meridian-EasyTier) 负责 EasyTier 节点发现和原生房间身份认证。Scaffolding 兼容房间由插件实现标准协议和 `meridian:` 扩展，复用 `Roster` 和端口转发模块。脚本校验 EasyTier 压缩包并生成 `dist/Meridian-EasyTier-windows-x64.zip`。
- [Meridian-Tailscale](https://github.com/loydgik001/Meridian-Tailscale) 通过 tsnet 桥接提供节点身份和路径。脚本还需 Go，生成含网卡组件的 `dist/Meridian-Tailscale-windows-x64.zip`。
