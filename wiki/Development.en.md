# Developing with Meridian

[中文](Development.md) · [Wiki home](Home.en.md) · [Plugins and SDK](Plugins.en.md) · [Process protocol](Protocol.en.md)

Build Meridian and use a local echo plugin to check manifest loading, configuration and two-way communication. The example runs in a single terminal on one computer.

## Build and test

On Windows x64, install PowerShell 7, the stable Rust `x86_64-pc-windows-msvc` toolchain, Visual Studio C++ Build Tools and the Windows SDK. Run these commands from the Meridian root containing the [workspace manifest](../Cargo.toml).

```powershell
pwsh -File ./build.ps1
cargo test --locked --workspace --all-features
.\dist\Release\meridian.exe plugins
.\dist\Release\meridian.exe fields steam
```

The [build script](../build.ps1) produces a Release build by default. `dist/Release/meridian.exe` launches `multiplayer_engine.exe` from the same directory. The built-in plugin lives under `data/multiplayer/steam/` there. Look for `steam` in `plugins` and the `mode` options in `fields steam` to verify plugin discovery. For a two-device check, follow the host and guest steps in the [CLI guide](CLI.en.md).

For debugging the engine or Steam plugin, use `pwsh -File ./build.ps1 -Configuration Debug` to populate `dist/Debug/`. Debug symbols live in `target/debug/`. Desktop applications can use `-Embedded` to build the engine and Steam plugin, `-OutputDirectory` to set the application runtime directory and `-TargetDirectory` to set the Cargo build directory.

## Verify a plugin with local messages

### Create a standalone project

Open PowerShell in the parent directory of `Meridian` to create `demo` alongside it. Run subsequent commands from the `demo` root.

```powershell
cargo new --bin --edition 2024 demo
Set-Location ./demo
New-Item -ItemType Directory -Force ./package/demo/lang
```

Replace the dependencies section of `demo/Cargo.toml` with the following. The SDK inherits its version, edition and license from the Meridian workspace. Point the path at `crates/sdk` in a complete checkout.

```toml
[dependencies]
multiplayer_sdk = { path = "../Meridian/crates/sdk" }
```

Replace `src/main.rs` with this entry point. The SDK's `run` reads the initial request and supplies a command stream. The callback reports `ready` once the local endpoint is ready and echoes chat messages under the configured nickname.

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

### Prepare the plugin directory

Create `package/demo/plugin.toml` and use `[account]` to bind `nickname` to **Player profile**. Hosting and joining use the same saved nickname. The `path` value names the executable you will copy into this directory after building.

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

Supply both languages for each translation key referenced by the manifest.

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

### Start a session

```powershell
cargo build --release
Copy-Item ./target/release/demo.exe ./package/demo/ -Force
$cli = '../Meridian/dist/Release/meridian.exe'
& $cli --data-dir ./test-state --plugins ./package plugins
& $cli --data-dir ./test-state --plugins ./package player demo nickname=Alex
& $cli --data-dir ./test-state --plugins ./package host demo
```

The `--plugins` option points to the parent of the plugin directory. The `--data-dir` option writes settings and history for this exercise to `test-state`. The first CLI command should list `demo`. The second saves the nickname. Once the third reports a connection, enter `chat hello` and look for `<Alex> hello`. Enter `quit` to close the session. To distribute the example, archive the contents of `package/demo/` as `demo-windows-x64.zip` with `plugin.toml` at the archive root.

## Diagnose startup and communication problems

Run the example entry point directly in PowerShell to inspect the response to each input line.

```powershell
./package/demo/demo.exe
```

Send the first line, wait for `ready`, then send the second. Expect a `chat` event with `name = "Alex"`. In the Windows console, press Ctrl+Z followed by Enter to close standard input.

```jsonl
{"protocol":1,"plugin":"demo","role":"host","config":{"nickname":"Alex"},"ports":[]}
{"command":"chat","text":"hello"}
```

| Symptom | What to check |
| --- | --- |
| `plugins` omits the plugin or lists an invalid path | Check the search root, duplicate IDs, entry file and bilingual labels. The engine checks that files exist when it [loads the manifest](../crates/engine/src/manifest.rs). |
| The executable works directly but the engine reports `protocol` | The engine uses the plugin directory as the working directory. Check for logs on stdout, missing newlines, event order and declared capabilities. The engine discards plugin stderr. Run directly to see diagnostics sent to stderr. |
| The session exits or times out before `ready` | Set breakpoints in the start callback and at the first event. Keep stdin open after sending the request. EOF cancels the SDK callback, so a one-shot pipeline can stop the session immediately. |
| Steam reports `modeMismatch` or the adapter fails to start | Use `fields steam` to compare both modes and check the plugin directory for the adapter helper and runtime files. Approve the Windows prompt when creating the temporary adapter. |

Extend the example by selecting room, forwarding and LAN modules in [Plugins and SDK](Plugins.en.md). The [process protocol](Protocol.en.md) describes field types, timeouts and batched events.
