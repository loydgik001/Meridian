# Meridian Wiki

[中文](Home.md) · [Project home](../README.en.md)

Meridian delegates platform sign-in, rooms and game connections to plugins. The CLI and desktop clients use the same engine to discover plugin capabilities, submit configuration and receive session updates.

| Goal | Start here |
| --- | --- |
| Host or join a Steam room, share ports or configure an adapter | [CLI guide](CLI.en.md) |
| Build the workspace and debug a first plugin | [Development guide](Development.en.md) |
| Add accounts, rooms, forwarding or virtual LAN support for a platform | [Plugin manifest and Rust SDK](Plugins.en.md) |
| Call the engine from an application or implement a plugin in another language | [Process protocol v1](Protocol.en.md) |

## Processes and data flow

```mermaid
flowchart LR
    Client[CLI or desktop app] <-->|Configuration and status| Engine[multiplayer_engine.exe]
    Engine <-->|Commands and events| Plugin[Plugin process]
    Game[Local game] <-->|Listener or virtual adapter| Plugin
    Plugin <-->|Platform transport| Peer[Remote plugin]
```

1. The [client](../crates/cli/src/engine.rs) passes the data directory and plugin search roots to `catalog`. The engine scans each root in order for subdirectories containing `plugin.toml`. It returns the first valid plugin per ID, invalid or duplicate paths, saved settings and shared adapter fields.
2. The [engine](../crates/engine/src/main.rs) launches a plugin for each action. Account, lobby and relay queries each use a short-lived process. The `start` action keeps a process running for the session with the plugin directory as its working directory. A separate child process loads DLLs.
3. The [session manager](../crates/engine/src/session.rs) starts in `starting` and enters `active` when the plugin emits `ready`. It validates events, reports status to the client and records history according to user preferences. Closing the client's input to the engine triggers `stopping`. The engine enters `idle` after reaping the plugin process.
4. The [plugin](../plugins/steam/src/main.rs) owns the platform connections. The [SDK](../crates/sdk/src/lib.rs) represents each authenticated peer with a `Link`. Game data travels between plugins. Standard input and output carry configuration, commands and status.

## How Steam selects a transport

The [Steam manifest](../plugins/steam/plugin.toml) declares both `ports` and `lan` under the ID `steam`. The two modes share platform accounts, [invite codes](../plugins/steam/src/invite.rs), [lobbies](../plugins/steam/src/lobby.rs) and the [room protocol](../crates/sdk/src/room/mod.rs). Invite codes encode the mode and lobby listings report it in `mode`.

- **Port sharing** combines manual entries and listeners tracked by EXE path into a [port list](../crates/engine/src/plan.rs). The host plugin announces endpoints to guests. The [guest forwarder](../crates/sdk/src/forwarding/guest.rs) opens local listeners according to the guest's approvals.
- **Virtual LAN** supplies the plugin with [shared adapter settings](../crates/engine/src/manifest/adapter/fields.toml) for the current role and pauses port tracking. The [LAN module](../crates/sdk/src/lan/mod.rs) assigns virtual addresses, connects the adapter and routes IPv4 packets. The [adapter helper](../crates/sdk/src/bin/lan_adapter.rs) performs Wintun operations requiring administrator approval.
