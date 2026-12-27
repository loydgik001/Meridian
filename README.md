# Meridian（子午线）

[English](README.en.md)

Meridian 是面向 Windows x64 的 Rust 游戏联机工具。可以直接在终端创建和加入房间，也可以让桌面应用调用联机引擎。内置的 Steam 插件支持共享指定的 TCP、UDP 端口，或创建用于游戏发现和直连的虚拟局域网。

## 下载与使用

从 [Releases](https://github.com/loydgik001/Meridian/releases/latest) 下载并解压 `Meridian-windows-x64.zip`。在解压目录打开 PowerShell，运行 `.\meridian.exe plugins` 查看可用插件，运行 `.\meridian.exe --help` 查看命令。

要使用 [EasyTier](https://github.com/loydgik001/Meridian-EasyTier) 或 [Tailscale](https://github.com/loydgik001/Meridian-Tailscale)，将对应的插件 ZIP 解压到 `%LOCALAPPDATA%\Meridian\plugins`，每个插件各占一个子目录。

## 从源码运行

准备 PowerShell 7、Rust stable 的 MSVC 工具链、Visual Studio C++ 构建工具和 Windows SDK。在仓库根目录运行以下命令。

```powershell
pwsh -File ./build.ps1
.\dist\Release\meridian.exe plugins
```

列表中应出现 `steam`。命令行提示使用中文。分发时复制完整的 `dist/Release/` 目录。使用 Steam 账号联机时，登录客户端并确认可以启动 App 480。建房、加入和批准端口的步骤见[命令行指南](wiki/CLI.md)。

## 开发与扩展

- [Wiki 首页与架构](wiki/Home.md)说明客户端、引擎、插件和游戏流量的关系。
- [开发指南](wiki/Development.md)介绍构建、测试和调试，并提供一个可在本机运行的示例插件。
- [插件清单与 Rust SDK](wiki/Plugins.md)介绍如何接入平台账号、房间及网络传输。其他语言可直接实现[进程协议 v1](wiki/Protocol.md)。

Meridian 采用 [GPL-3.0-only](LICENSE)。随包组件的许可见 [Rust 第三方声明](THIRD-PARTY.txt)、[Wintun 许可证](crates/sdk/wintun/LICENSE.txt)和 [Steam 插件第三方许可](plugins/steam/licenses/)。
