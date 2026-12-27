# Meridian 进程协议 v1

[English](Protocol.en.md) · [Wiki 首页](Home.md) · [开发指南](Development.md) · [插件与 SDK](Plugins.md)

客户端通过 `multiplayer_engine.exe` 选择插件、保存设置和控制会话。客户端将 `command` 发给引擎，引擎根据清单处理命令或转发给插件。插件和引擎通过 `event` 向调用方报告状态。数据类型见 [SDK 定义](../crates/sdk/src/lib.rs)，状态和权限检查见[会话管理器](../crates/engine/src/session.rs)。

## 从客户端调用引擎

在[回显示例](Development.md)的 `demo` 目录执行以下命令。引擎使用绝对路径。`catalog` 的第一个参数是数据目录，后面依次是插件搜索目录。`start` 的第一个参数是具体清单，第二个参数是数据目录。

```powershell
$engine = '../Meridian/dist/Release/multiplayer_engine.exe'
$dataDir = [IO.Path]::GetFullPath((Join-Path $PWD 'test-state'))
$plugins = (Resolve-Path ./package).Path
$manifest = (Resolve-Path ./package/demo/plugin.toml).Path
& $engine catalog $dataDir $plugins
& $engine start $manifest $dataDir
```

在 `start` 进程的标准输入中写入一行请求。`role` 取 `host` 或 `join`，`config` 是字段键到字符串的映射。

```json
{"protocol":1,"plugin":"demo","role":"host","config":{"nickname":"Alex"}}
```

持续读取引擎输出，`phase` 报告会话阶段。引擎收到有效的 `ready` 后才保存本次启动配置。保存成功时先用 `profile.saved` 返回配置，启用联机历史时再发送 `history`。保存失败时发送 `notice`。随后引擎转发 `ready`，并加入 `phase`、`started`（Unix 毫秒时间戳）和 `canInvite`。

客户端收到 `ready` 后可发送 `{"command":"chat","text":"hello"}`。引擎通过 `sharing` 报告共享中的端口。关闭引擎标准输入可结束会话。

### 引擎动作

以 `multiplayer_engine.exe` 为命令前缀。下表中 `DATA` 为数据目录，`FILE` 为插件清单路径。完整参数和返回值见[引擎入口](../crates/engine/src/main.rs)和[客户端调用](../crates/cli/src/engine.rs)。

| 参数 | 输入与结果 |
| --- | --- |
| `catalog DATA ROOT...` | 返回 `plugins`、`invalid`、`settings` 和 `adapterFields`。 |
| `listeners` | 返回本机进程与监听端口快照。 |
| `preferences DATA`、`adapter DATA` | 输入整份核心设置或共享网卡设置对象，返回保存值。 |
| `history DATA` | 输入 `{"time":123}` 删除相应时间戳的记录，或输入 `{"all":true}` 清空记录，返回 `items`。 |
| `enable FILE DATA` | 输入 `{"enabled":true}` 或 `{"enabled":false}`，返回 `disabled` 列表。 |
| `options FILE DATA` | 直接输入整份插件设置，如 `{"nickname":"Alex"}`。省略的字段使用默认值，房间字段或未知键会触发 `config` 错误。返回 `saved`。 |
| `save FILE DATA`、`configure FILE DATA` | 输入会话配置，返回 `saved`。`save` 可省略秘密字段，`configure` 按启动要求校验。 |
| `preset FILE DATA`、`forget FILE DATA` | `preset` 在配置中附带 `name` 保存命名预设。`forget` 输入 `{"name":"Coop"}` 删除预设。 |
| `ACTION FILE DATA` | `ACTION` 可为 `account`、`login`、`logout`、`browse` 或 `relays`。中转查询使用已保存的账号模式，也可追加 `anonymous` 或 `client` 指定本次身份。 |

`options` 同时处理房主和加入者的设置，跳过 `secret` 字段。引擎将设置合并到现有配置，沿用原角色，按 `rememberRoom` 和 `rememberPorts` 处理房间草稿和端口计划。

## 插件入口和消息格式

- EXE 会话启动时无参数。查询时只接收一个动作名。DLL 由[独立子进程](../crates/engine/src/entry.rs)加载，以 C ABI 导出 `int flsl_multiplayer_v1(const char *action)`，会话动作为 `start`，成功返回 0。
- 引擎和插件之间使用 UTF-8，每行一个 JSON 对象，含换行最多 65,536 字节。逐行刷新缓冲。标准输出仅写协议事件。字段名、类型和大小写须与 SDK 匹配。
- 会话启动后 155 秒内发送一次 `ready`，再发送其他会话事件。启动或运行失败时发送 `{"event":"error","code":"offline"}` 等错误并退出。可在清单的 `[errors]` 中提供错误码对应的翻译键。
- 插件在标准输入结束时释放资源并退出。引擎等待最多 3 秒，超时后结束该进程。

### 一次性查询

查询进程从命令参数读取动作，在标准输出写出结果后退出。声明账号的插件可从 `FLSL_ACCOUNT_DIR` 读取账号目录。`profile` 账号使用本地字段，`client` 账号支持 `account` 和 `login`，`managed` 账号还支持 `logout`。

| 动作 | 插件返回 | 超时 |
| --- | --- | --- |
| `account`、`logout` | `{"event":"account","online":false,"name":""}` | 25 秒 |
| `login` | 可先发 `{"event":"authorize","url":"https://example.org/login"}`，完成后发 `{"event":"account","online":true,"name":"Alex"}` | 190 秒 |
| `browse` | `rooms.items` 最多 50 项。每项含 `id`、`name`、`host`、`code`、`count`、`limit`、`locked`、`friend`。可选 `mode` 必须是清单中的模式值。 | 25 秒 |
| `relays` | `relays.items` 最多 512 项。每项含 `id`、`name` 和毫秒延迟 `ping`，未测得时为 `null`。匿名查询设置 `FLSL_ANONYMOUS=1`。 | 55 秒 |

Steam 插件在 `browse` 时优先列出刷新成功的好友房间，再合并公开列表并按房间 ID 去重。刷新超时的房间仅在公开列表中也出现时才会列出。Steam 明确报告刷新失败的房间会被排除。

## 端口共享与局域网

假设 `bridge` 使用[双模式清单片段](Plugins.md)，自行实现房间。客户端用 `plan` 指定房主手动规则、跟踪程序的绝对路径和排除范围。下面将游戏的 UDP 27015 共享为 UDP 27016。

```json
{"protocol":1,"plugin":"bridge","role":"host","config":{"mode":"ports"},"plan":{"manual":[{"protocol":"udp","address":"127.0.0.1","port":27015,"exposed":27016}],"track":[],"exclude":""}}
```

引擎解析端口计划、筛选当前角色可见的字段，并根据清单填充 `purposes` 和启用的 SDK 参数。下列首行请求将 `invite_code` 用途映射到 `invite` 字段，而该字段的值仅在加入时传递。

```json
{"protocol":1,"plugin":"bridge","role":"host","config":{"mode":"ports"},"ports":[{"protocol":"udp","address":"127.0.0.1","port":27015,"exposed":27016}],"purposes":{"invite_code":"invite"},"forwarding":{"implementation":"core","tcp":true,"udp":true,"approval":true,"remapping":true}}
```

`port` 是游戏服务端口，`exposed` 是加入者看到的端口。地址使用回环、私有或链路本地 IPv4。端口范围为 1–65535，协议和共享端口的组合须唯一，最多共享 128 个端口。

只有端口共享模式下的房主可更新已保存的端口计划。核心设置 `trackGame` 默认开启。可选字段 `plan.gameTrack` 指定仅本次会话跟踪的游戏 EXE 绝对路径。引擎保存配置和预设时会省略该字段。`gameTrack` 与 `track` 合计最多 32 条 EXE 绝对路径。Windows 下匹配时忽略大小写，`/` 和 `\` 等效。

房主插件就绪后报告邀请码和地址，`peers.count` 为其他玩家数。

```jsonl
{"event":"ready","code":"EXAMPLE","address":"127.0.0.1"}
{"event":"peers","count":1}
```

会话中房主可用 `{"command":"plan","plan":{"manual":[],"track":[],"gameTrack":"C:/Games/Game.exe","exclude":""}}` 替换整份计划。端口有变化时，引擎将完整列表发给插件，`{"command":"ports","ports":[]}` 撤回全部端口。定期扫描进程失败时，引擎沿用上次的端口列表并继续重试。每轮连续失败仅报告一次 `{"event":"notice","code":"processes"}`。

使用 SDK 转发时，如果同一共享 TCP 端口改指其他地址或端口，SDK 会关闭旧连接，新连接转到新目标。房主端与单个加入者在每个共享 TCP 端口上最多同时转发 128 条连接，超限时 SDK 会拒绝新连接。

### 加入方绑定

`approval = false` 时，SDK 自动监听并上报 `bindings`。需要批准时，`offers` 提供可选端点。下面的加入者将共享的 UDP 27016 绑定到本机 UDP 27017。

```jsonl
{"event":"offers","items":[{"endpoint":{"protocol":"udp","port":27016},"local":null,"failed":false}]}
{"command":"bind","endpoint":{"protocol":"udp","port":27016},"local":27017}
{"event":"offers","items":[{"endpoint":{"protocol":"udp","port":27016},"local":27017,"failed":false}]}
{"event":"bindings","ports":[{"protocol":"udp","port":27017}]}
```

`bind.local` 等于共享端口时按原端口批准，设为 `null` 表示拒绝或撤销。改用其他端口需要 `remapping`。已拒绝项可设置 `declined = true`，同时 `local = null`、`failed = false`。绑定失败时设置 `failed = true`，`local` 表示当前实际监听的端口。

### 虚拟网卡

当 `request.lan = true` 时，加入者用 `ready.address` 报告房主地址，`lan.local` 报告自己的地址，`lan.peers` 列出直连设备。房主的地址是 `10.214.x.1`，其直连列表包括所有加入者。

```jsonl
{"event":"ready","code":null,"address":"10.214.7.1"}
{"event":"lan","local":"10.214.7.2","peers":["10.214.7.1"]}
```

## 房间、资料与管理

`room` 报告房间名和人数上限。`members` 每次发送整份成员列表，最多 256 项。ID 在列表中唯一，`host` 和 `isSelf` 各最多有一项为 `true`。成员 ID 为字符串。以下是房主侧的事件。

```jsonl
{"event":"room","name":"Coop","limit":8}
{"event":"members","items":[{"id":"1","name":"Alex","host":true,"isSelf":true,"version":"0.1.0"},{"id":"2","name":"Bo","host":false,"profileUrl":"https://example.org/players/2"},{"id":"3","name":"Guest","host":false,"anonymous":true}]}
```

- `isSelf` 表示本机成员，其房主标记须与本机角色一致。`anonymous` 表示匿名身份，这类成员省略 `profileUrl`。普通成员可提供 HTTPS 个人资料链接和插件版本 `version`。启用头像时，`avatar` 使用当前成员的 `id` 和 `rgba`，后者为 32×32 RGBA 的 8,192 个十六进制字符。
- 房主修改 `live` 字段时，引擎只发送变更项，例如 `{"command":"configure","config":{"capacity":"6"}}`。插件在 20 秒内返回 `{"event":"configured","error":null}` 或在 `error` 中填写错误码。一次处理一个修改请求。
- 聊天命令 `{"command":"chat","text":"hello"}` 对应事件 `{"event":"chat","name":"Alex","text":"hello"}`。消息须有可见内容，最多 1,024 个 UTF-8 字节，排除控制字符。

### 单个成员的连接质量

启用 `room.members` 的插件可为当前列表中的远端成员发送 `link` 事件。`id` 必填，标识本机直接连接的成员。Steam 房主可查看每位加入者的连接，加入者可查看与房主的连接。

```json
{"event":"link","id":"2","ping":25,"localQuality":99,"remoteQuality":100}
```

`ping` 是往返延迟，单位为毫秒，取值为非负整数。`localQuality` 表示本机接收的下行数据包送达率，`remoteQuality` 表示对端接收的上行数据包送达率。两者都是 0–100 的整数百分比。三项测量值均可省略。每条事件完整替换该成员的测量结果，省略的值表示当前无法获得，应清除旧值。刷新成员列表时保留仍在房间内的成员数据，成员离开或会话结束时清除相应数据。

[Steam 插件](../plugins/steam/src/steam.rs)约每 2 秒通过本机 Steam SDK 采样，数值变化时仅上报给本机引擎。引擎忽略成员离开后才到达的样本。房间协议会拒绝远端发来的 `link` 事件。

### 移出、封禁和解封

`room.moderation` 启用后，只有处于活动会话中的房主可管理成员。`{"command":"kick","id":"2"}` 移出当前加入者。`ban` 还会将该身份加入房间封禁名单。SDK 分别向被移出和被封禁的一方报告 `kicked` 和 `banned`。`unban` 使用最近一份完整名单中的 ID。

```jsonl
{"command":"ban","id":"2"}
{"event":"members","items":[{"id":"1","name":"Alex","host":true,"isSelf":true,"version":"0.1.0"},{"id":"3","name":"Guest","host":false,"anonymous":true}]}
{"event":"bans","items":[{"id":"2","name":"Bo"}]}
{"command":"unban","id":"2"}
{"event":"bans","items":[]}
```

`bans` 仅发送给房主。名单可分批上报，中间批次设置 `"more":true`，末批省略 `more` 或设为 `false`。引擎收齐后校验 ID 唯一性并替换整份名单。空列表表示已全部解封。

### 好友和邀请

非匿名房主启用 `friends` 后可请求好友列表。`online` 是可选布尔值。与 `bans` 相同，`friends` 允许分批上报，所有批次中的好友 ID 须唯一。列表完整后可按 ID 邀请。邀请失败可重试，成功后本次会话内同一 ID 只发一次。

```jsonl
{"command":"friends"}
{"event":"friends","items":[{"id":"4","name":"Chen","online":true}],"more":true}
{"event":"friends","items":[{"id":"5","name":"Dee","online":false}]}
{"command":"invite","id":"5"}
{"event":"invited","id":"5","sent":true}
```

邀请服务暂时不可用时，插件发送 `{"event":"availability","friends":false}`，恢复后上报 `true`。
