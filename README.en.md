# Meridian

[中文](README.md)

Meridian is a Rust multiplayer toolkit for Windows x64. Host or join a room from the terminal, or call the engine from a desktop application. The built-in Steam plugin can share selected TCP and UDP ports or create a virtual LAN for game discovery and direct connections.

## Download and run

Download and extract `Meridian-windows-x64.zip` from [Releases](https://github.com/loydgik001/Meridian/releases/latest). In PowerShell, open the extracted directory and run `.\meridian.exe plugins` to list the available plugins or `.\meridian.exe --help` for the command reference.

To use [EasyTier](https://github.com/loydgik001/Meridian-EasyTier) or [Tailscale](https://github.com/loydgik001/Meridian-Tailscale), extract the plugin ZIP under `%LOCALAPPDATA%\Meridian\plugins` with each plugin in its own subdirectory.

## Run from source

Install PowerShell 7, the stable Rust MSVC toolchain, Visual Studio C++ Build Tools and the Windows SDK. Run these commands from the repository root.

```powershell
pwsh -File ./build.ps1
.\dist\Release\meridian.exe plugins
```

Look for `steam` in the list. The CLI displays prompts in Chinese. To distribute the build, copy the full `dist/Release/` directory. To use a Steam account, sign in to the client and make sure you can run App 480. The [CLI guide](wiki/CLI.en.md) covers hosting, joining and approving ports.

## Development and extensions

- The [wiki home and architecture](wiki/Home.en.md) explain how clients, the engine, plugins and game traffic interact.
- The [development guide](wiki/Development.en.md) covers building, testing and debugging with a working local plugin example.
- The [plugin manifest and Rust SDK guide](wiki/Plugins.en.md) covers platform accounts, rooms and network transports. Plugins written in other languages can implement [process protocol v1](wiki/Protocol.en.md) directly.

Meridian uses [GPL-3.0-only](LICENSE). For bundled components, see the [Rust third-party notices](THIRD-PARTY.txt), [Wintun license](crates/sdk/wintun/LICENSE.txt) and [Steam plugin third-party notices](plugins/steam/licenses/).
