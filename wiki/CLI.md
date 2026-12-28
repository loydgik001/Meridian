# Meridian 命令行联机

[English](CLI.en.md)

在 Windows 上解压完整的 Meridian 包，打开该目录的 PowerShell。`meridian.exe` 调用同目录的 `multiplayer_engine.exe`。游戏流量由插件和网络组件处理。联机期间请保持终端打开。

## 找到插件并登录

```powershell
.\meridian.exe --help
.\meridian.exe plugins
.\meridian.exe fields steam
.\meridian.exe account steam
```

`plugins` 第一列是插件 ID。下面的例子使用 `steam`。`fields` 会列出字段名称、当前值、可选项和生效条件。含空格的参数用引号包住，例如 `"roomName=Weekend Game"`。

Steam 插件使用桌面客户端的登录状态。若显示未登录，运行 `.\meridian.exe login steam`，按提示打开 Steam 完成登录，再用 `account steam` 检查。退出账号请在 Steam 客户端操作。由插件管理账号时可以使用 `logout ID`。

通过 `player ID KEY=VALUE ...` 单独保存该插件的玩家资料。`host` 和 `join` 默认使用已保存的资料，随命令传入的玩家字段只在本次联机时生效。

```powershell
.\meridian.exe player easytier player=Alex
.\meridian.exe account easytier
.\meridian.exe player steam anonymous=true guestName=Alex
.\meridian.exe player steam anonymous=false
```

## 选择房间协议

支持多种房间协议的插件会在 `fields ID` 中标出“房间协议”。房主用该字段的 `KEY=VALUE` 选择协议。加入方在隐藏输入提示中粘贴邀请码，Meridian 根据插件声明的邀请码前缀自动选择协议。使用邀请码加入加密房间时，请在命令中加上 `--password`。`--mode lan|ports` 选择网络模式。

## 分享游戏端口

房主先在游戏中创建对局，确认游戏实际使用的端口和协议。假设游戏监听 UDP 7777，房主运行以下命令，将终端显示的邀请码发给朋友。

```powershell
.\meridian.exe host steam --mode ports --port udp:7777 roomName=Coop
```

加入方运行以下命令，在提示出现时粘贴邀请码并回车。代码和密码在输入时隐藏。

```powershell
.\meridian.exe join steam --mode ports
```

收到端口提示后，在当前会话中输入 `bind udp:7777`。看到本地监听端口后，在游戏中连接 `127.0.0.1:7777`。若本机端口被占用，输入 `bind udp:7777 8888`，改连 `127.0.0.1:8888`。输入 `bind udp:7777 off` 可以拒绝或停止监听。

- 协议允许多个端口时，房主可重复使用 `--port`，例如 `--port tcp:7777 --port udp:7777`。
- `--port tcp:7777:8888` 将房主的 `127.0.0.1:7777` 分享为 TCP 8888。加入方输入 `bind tcp:8888`。
- 房间需要密码时，双方都加 `--password`，按提示输入。使用邀请码加入时先输入邀请码，再输入房间密码。
- 使用临时身份时，加上 `anonymous=true guestName=Alex`。匿名玩家通过邀请码联机，房主须允许匿名加入。

### EasyTier 的 Scaffolding 房间

安装 EasyTier 插件后，房主先开放游戏，再用游戏正在监听的 TCP 端口替换示例中的 `25565`。Scaffolding 建房时只选择一个主端口。第一条命令用于建房，第二条用于加入。

```powershell
.\meridian.exe host easytier room_protocol=scaffolding --port tcp:25565
.\meridian.exe join easytier
```

加入方粘贴以 `U/` 开头的完整邀请码即可连接。双方都可以在命令末尾加上 `"avatar=C:/path/icon.png"`，将示例路径换成自己的 PNG 文件路径。支持头像扩展的玩家可以看到头像。

房间就绪后，房主就可以输入 `ports udp:7777 tcp:8888` 预先配置额外端口。加入方与房主协商启用额外端口后，可用 `bind udp:7777` 等命令接受对应端口。房主用 `ports none` 清空本次会话的额外端口。要更换主端口，请重新建房。

其他协议可能要求始终共享至少一个端口，或只允许在建房时选择端口。输入 `help` 可查看本次会话允许的操作。

## 虚拟局域网

房主和加入方分别执行对应命令。Windows 请求授权时，允许网卡助手创建虚拟网卡。

```powershell
.\meridian.exe host steam --mode lan
```

```powershell
.\meridian.exe join steam --mode lan
```

进入游戏后使用局域网搜索，或直接连接房主显示的虚拟地址。`adapter` 可查看虚拟网卡、游戏发现和防火墙选项。

## 从大厅加入

```powershell
.\meridian.exe browse steam
.\meridian.exe join steam --room 123456789
```

将示例数字换成大厅首列的房间 ID。命令会重新查询大厅，使用该房间的模式和邀请码。加锁房间会提示输入密码。房主可用 `visibility=public` 创建公开房间。

## 会话中的操作

连接后直接在当前窗口输入命令。插件提供游戏名称和房间描述时，终端会显示这些信息。`help` 根据当前身份和房间协商结果显示可用命令，聊天、测速和管理权限会随会话更新。

| 操作 | 输入 |
| --- | --- |
| 发送聊天消息 | `chat 大家准备好了吗` |
| 查看成员 ID、聊天权限、插件版本、链路和测速结果 | `members` |
| 测量与所有支持测速的成员或指定成员的往返时间 | `ping` 或 `ping ID` |
| 房主列出好友，再按好友 ID 邀请 | `friends`，再输入 `invite ID` |
| 房主修改房间名称 | `set roomName=第二局` |
| 房主替换整组可编辑的共享端口 | `ports tcp:7777 udp:7777` |
| 协议允许时，房主清空可编辑的共享端口 | `ports none` |
| 房主移出成员或封禁成员 | `kick ID` 或 `ban ID`，使用成员列表中的 ID |
| 房主解除封禁 | `unban ID`，使用封禁列表中的 ID |
| 离开房间或取消连接 | `quit` |

用 `members` 找到标有“端到端往返”的成员，输入 `ping 2` 即可测量与 ID 为 `2` 的成员之间的延迟。结果以毫秒显示，5 秒内未收到回复显示“超时”。再次输入 `members` 可查看最近一次结果。

“传输层延迟”来自本机与对端的连接采样，链路可能为直连或中继。“端到端往返”计时从房间发出请求到收到对方回声。两个加入者之间的请求和回声都经房主转发。

## 设置、历史和目录

```powershell
.\meridian.exe settings
.\meridian.exe settings rememberPorts=manual history=true
.\meridian.exe adapter mtu=1280 broadcast=true
.\meridian.exe save steam capacity=6 visibility=private
.\meridian.exe relays steam
.\meridian.exe history
```

`settings` 和 `adapter` 省略参数时显示当前设置。`save` 保存插件字段。建房和加入也会按记忆设置保存非秘密字段及端口方案。`fields steam` 可核对字段，`relays steam` 列出可选中继。使用 `history remove TIME` 删除指定记录，`TIME` 是首列的毫秒时间戳。`history clear` 清空记录。`disable ID` 停用插件，`enable ID` 重新启用。

默认数据目录是 `%LOCALAPPDATA%\Meridian`，设置文件为 `multiplayer.toml`。程序依次查找可执行文件旁的 `data\multiplayer` 和数据目录下的 `plugins`。每个插件独占一个子目录，内含 `plugin.toml`。

```powershell
.\meridian.exe --data-dir .\MyData --plugins .\data\multiplayer --plugins .\Extras plugins
```

全局选项写在命令前。`--plugins` 会替换默认搜索目录，可重复指定。命令成功时退出码为 `0`，引擎或运行错误为 `1`，参数或必填输入有误为 `2`。标准输入结束会关闭会话。
