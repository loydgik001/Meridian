# Meridian Wiki

[English](Home.en.md) · [项目首页](../README.md)

Meridian（子午线）把平台登录、房间和游戏连接交给插件。命令行和桌面客户端都通过同一个引擎读取插件能力、提交配置并接收会话状态。

| 目标 | 从这里开始 |
| --- | --- |
| 创建或加入 Steam 房间、分享端口、调整网卡 | [命令行指南](CLI.md) |
| 构建工作区、调试第一个插件 | [开发指南](Development.md) |
| 为新平台提供账号、房间、端口转发或虚拟局域网 | [插件清单与 Rust SDK](Plugins.md) |
| 从应用调用引擎，或用其他语言实现插件 | [进程协议 v1](Protocol.md) |

## 进程和数据流

```mermaid
flowchart LR
    Client[CLI 或桌面应用] <-->|配置和状态| Engine[multiplayer_engine.exe]
    Engine <-->|命令和事件| Plugin[插件进程]
    Game[本机游戏] <-->|监听端口或虚拟网卡| Plugin
    Plugin <-->|平台传输| Peer[远端插件]
```

1. [客户端](../crates/cli/src/engine.rs)将数据目录和插件搜索目录传给 `catalog`。引擎按搜索顺序读取各子目录的 `plugin.toml`，返回每个 ID 的首个有效插件、无效或重复的路径、已保存的设置和共享网卡字段。
2. [引擎](../crates/engine/src/main.rs)按动作启动插件。账号、大厅和中转查询各用一个短时进程。`start` 启动持续到会话结束的进程，工作目录为插件目录。DLL 由独立子进程加载。
3. [会话管理器](../crates/engine/src/session.rs)从 `starting` 开始，收到插件的 `ready` 后进入 `active`。它校验插件事件，向客户端报告状态并按偏好记录历史。客户端关闭标准输入会触发 `stopping`，引擎回收子进程后进入 `idle`。
4. [插件](../plugins/steam/src/main.rs)持有平台连接。使用 [SDK](../crates/sdk/src/lib.rs) 时，每个已认证的对端对应一个 `Link`。游戏数据在插件和对端之间传输，标准输入输出用于配置、命令和状态。

## Steam 插件如何选择传输

[Steam 清单](../plugins/steam/plugin.toml)以同一 ID `steam` 声明 `ports` 和 `lan`。两种模式共用平台账号、[邀请码](../plugins/steam/src/invite.rs)、[大厅](../plugins/steam/src/lobby.rs)和[房间协议](../crates/sdk/src/room/mod.rs)。邀请码包含模式信息，大厅条目使用 `mode` 提供对应选项。

- **端口共享**。引擎将手动端口和按 EXE 路径跟踪到的监听端口合并为[端口列表](../crates/engine/src/plan.rs)。房主插件把可用端点通知加入者，加入方的[转发器](../crates/sdk/src/forwarding/guest.rs)根据批准结果建立本地监听。
- **虚拟局域网**。引擎将当前角色适用的[共享网卡设置](../crates/engine/src/manifest/adapter/fields.toml)传给插件，并暂停端口跟踪。[LAN 模块](../crates/sdk/src/lan/mod.rs)分配虚拟地址、连接网卡并路由 IPv4 数据包。[网卡助手](../crates/sdk/src/bin/lan_adapter.rs)负责需要管理员授权的 Wintun 操作。
