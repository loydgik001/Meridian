# Plugin manifest and Rust SDK

[中文](Plugins.md) · [Wiki home](Home.en.md) · [Development](Development.en.md) · [Process protocol](Protocol.en.md)

The `plugin.toml` manifest declares a plugin's controls, configuration and commands. A plugin can implement its own networking or enable the [Rust SDK](../crates/sdk/Cargo.toml) room, forwarding and virtual LAN modules at build time. The [local echo example](Development.en.md) shows a complete minimal plugin.

## Package structure and translations

Place `plugin.toml`, the entry file and runtime dependencies at the package root. In `[entry]`, set `type` to `exe` or `dll` and `path` to a filename with the matching lowercase extension. Set `protocol = 1`. The optional `version` takes 1–64 UTF-8 bytes with no leading or trailing whitespace or control characters. Plugin IDs, entry and icon filename stems, field keys and choice values take 1–64 ASCII letters, digits, underscores or hyphens.

- The manifest and each language file are limited to 65,536 bytes each. Use flat key-value tables for `lang/zh.toml` and `lang/en.toml`. Values of `name`, `description`, `label`, `hint`, `group`, choice labels and `[errors]` reference translation keys. Each translation must include visible text and fit in 1,024 UTF-8 bytes.
- Optional `icon = "icon.png"` points to a PNG in the package root, up to 512 KiB with each dimension between 1 and 1024 pixels. Clients can use a generic icon when omitted.
- See the [Steam manifest](../plugins/steam/plugin.toml), [Chinese dictionary](../plugins/steam/lang/zh.toml), [English dictionary](../plugins/steam/lang/en.toml) and [manifest loader](../crates/engine/src/manifest.rs).

## Declare capabilities

With `implementation = "core"`, the plugin links and calls the corresponding SDK module and the engine supplies its parameters. The value `"plugin"` selects a custom implementation. Boolean capabilities default to false. See [capabilities.rs](../crates/sdk/src/capabilities.rs).

| Table | Use and constraints |
| --- | --- |
| `[capabilities]` | `friends` enables host invitations. `avatars` requires `room.members`. `lobby_browser` requires an invite code field. Declare `relay_selection` and a `relay` field together. |
| `[room]` | `members`, `chat` and `password` enable rosters, chat and passwords. `moderation` requires `members` and enables host actions to kick, ban and unban guests. SDK rooms with passwords require a `room_password` field. |
| `[forwarding]` | SDK forwarding needs `tcp` or `udp` or both. `approval` requires a port protocol. `remapping` requires `approval`. |
| `[lan]` | A LAN-only plugin can omit `when`. A plugin also offering forwarding uses `when` to select LAN mode. |
| `[account]` | Plugins with the same `provider` share the account directory in `FLSL_ACCOUNT_DIR`. The `name` references a translation key. Use `profile` for a nickname bound to a text `field`, `client` for a client identity or `managed` for independent authorization. The optional `anonymous` references an unconditional toggle shared by both roles. |

### Configuration fields

Declare up to 64 ordered `[[fields]]` with unique keys. Configuration values are strings up to 4,096 UTF-8 bytes each. Set `optional = true` to allow an empty value.

- The `kind` can be `text`, `secret`, `file` (absolute EXE path), `port`, `integer`, `choice`, `toggle` or `relay`. Bound integers with `min` and `max`. Use `choices` to map choice values to labels. Set valid defaults for choices and toggles, using `"true"` or `"false"` for toggles. Secrets default to an empty value and the engine passes them only during a session.
- Use `scope = "room"` for hosting or joining and `scope = "settings"` for plugin settings. Restrict `role` to `host` or `join` when needed. All `when` conditions must match earlier active fields. The host can update room fields marked `live = true` during the session.
- Each `purpose` identifies at most one room field. Use `invite_code` for a guest's `secret`, `room_name` for a host-visible `text` field and `room_password` for a `secret` with password support enabled. In a request, `purposes` maps purposes to field keys. The actual values live in `config`.

### Switch modes in one plugin

This manifest fragment uses `mode` to select the transport. The condition in `[lan].when` may reference one mandatory, unconditional, two-option settings field available to both roles. Clients can show the selector when hosting and joining.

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

In `ports` mode, the engine supplies `forwarding` and the port list. In SDK LAN mode, it sets `request.lan = true`, omits `forwarding`, pauses the port plan and sends an empty `ports` list. The engine adds the applicable [shared adapter fields](../crates/engine/src/manifest/adapter/fields.toml) to `config`. Reserve these keys for the engine. An empty MTU uses `default_mtu` (576–1500 bytes, default 1280).

## Integrate the Rust SDK

With the external plugin checked out alongside `Meridian`, select the required features in the plugin's `Cargo.toml`. Omit `features` for the basic process protocol.

```toml
[dependencies]
multiplayer_sdk = { path = "../Meridian/crates/sdk", features = ["room", "forwarding", "lan"] }
```

The `run(start)` function accepts an asynchronous `start(Request, Commands) -> Result<()>` callback. Report readiness with `ready` and send updates with `peers` or `emit`. The SDK cancels the callback when stdin closes. The plugin owns cleanup of its connections and child processes.

To support queries, use `run_plugin(provider, start)` and implement `Provider`. The `account(AccountAction)` method returns an `Identity`. The `browse` and `relays` methods return rooms and relays. The `Invitations::handle` method delegates friend and invitation commands to the platform. DLLs can call `dispatch(action, provider, start)`. See the [entry and query interfaces](../crates/sdk/src/provider.rs).

### Connections and rooms

For each authenticated peer, `Link::channel(capacity)` returns `(link, incoming, outgoing)`. Write received messages into `incoming` and read `Packet::Reliable` or `Packet::Datagram` from `outgoing` for delivery to the peer. Pass `link` to the forwarding or LAN module.

1. For [SDK rooms](../crates/sdk/src/room/mod.rs), implement `Platform` for the player ID, nickname and platform services. Implement `Connection` for the transport. The plugin generates and parses invites. The transport authenticates each peer's `u64` identity. Use reliable ordered handshake messages and reserve the first byte `0xff` for room controls.
2. The [host](../crates/sdk/src/room/host.rs) calls `room::host(platform, code, connections, &request, commands).await?` and sends `(peer_id, connection)` pairs through `connections`. The [guest](../crates/sdk/src/room/guest.rs) calls `room::join(platform, host_id, code, connection, &request, commands).await?`.
3. Both return `(room, activate)`. The `Room::Host` variant provides an invite code, accepted connections and port updates. The `Room::Guest` variant provides a `Link` to the host. Once the local endpoint is ready and `ready` has been sent, call `activate.send(())` to start room events.

The room module reads the room name and password by purpose. It also reads `capacity`, `visibility`, `allowAnonymous`, `passwordAttempts` and `passwordWindow`. For member details, supply `profile_url` and `version` on `Platform`. See the [Steam platform implementation](../plugins/steam/src/session.rs).

For transports with connection metrics, check `input.member_id()` in `Connection::pump`. Once it returns `Some(id)`, the local roster has reported the member. Convert the authenticated ID to a string, populate `LinkInfo` and send the local measurements with `emit(Event::Link(info))`. See the [process protocol](Protocol.en.md) for fields and update rules.

### Port forwarding

For SDK rooms, the host passes both channels from `Room::Host` to [`forwarding::host_room(incoming, ports)`](../crates/sdk/src/forwarding/mod.rs). A custom room that only receives port updates can call `forwarding::share_ports(request.ports, incoming, commands)` directly. Both track the guest count, update shared ports and release each guest’s connections on disconnect. To manage guests individually, run `forwarding::host(link, ports.clone())` per connection.

[`forwarding::Guest`](../crates/sdk/src/forwarding/guest.rs) reads `bindAddress`, `autoApprove` and `rememberApprovals`. After receiving the first endpoint list, it emits `ready` and runs the callback. This guest example uses a custom room and a command stream dedicated to port binding.

```rust
use multiplayer_sdk::{Commands, Link, Request, Result, forwarding, peers};

async fn forward_guest(request: &Request, commands: Commands, link: Link) -> Result<()> {
    let guest = forwarding::Guest::new(request, commands)?;
    guest.run(link, || peers(1), None).await
}
```

With SDK rooms, send the activation signal in the callback and pass `Some(sender)` as the third argument to forward other commands to the receiver used by `room::join`. See the [Steam session entry point](../plugins/steam/src/main.rs).

### Virtual LAN

Create an instance with [`Lan::new(&request)?`](../crates/sdk/src/lan/mod.rs). Hosts call `lan.host(code, incoming, on_ready).await` and send authenticated `Link` instances through `incoming`. Guests call `lan.join(link, on_ready).await`. When the adapter is ready, the SDK emits `ready` and `lan` and calls `on_ready`. With SDK rooms, send the activation signal in this callback.

For discoverable rooms, call `lan.host_when_ready(open).await`. The `open` future creates the room, publishes the lobby and returns `Ok((code, incoming, on_ready))`. The SDK polls it after Windows approves and configures the adapter so players can join without timing out during elevation. See the [Steam hosting flow](../plugins/steam/src/main.rs).

Build the adapter helper from the Meridian root. On Windows the SDK looks for `lan_adapter.exe` beside the current process executable. For an EXE plugin, package `target/release/lan_adapter.exe`, `wintun.dll` and `LICENSE.txt` alongside the entry file. The DLL and license come from the [Wintun directory](../crates/sdk/wintun/).

```powershell
cargo build --locked --release -p multiplayer_sdk --features lan --bin lan_adapter
```

## External plugin examples

Check out each plugin alongside Meridian and run `pwsh -File ./build.ps1` in its repository.

- [Meridian-EasyTier](https://github.com/loydgik001/Meridian-EasyTier) uses the basic SDK and handles Scaffolding lobbies, invites and forwarding itself. Its script verifies the EasyTier archive and produces `dist/Meridian-EasyTier-windows-x64.zip`.
- [Meridian-Tailscale](https://github.com/loydgik001/Meridian-Tailscale) handles rooms and tsnet transport, selecting `forwarding` or `lan` according to `request.lan`. Its script also requires Go and includes the adapter components in `dist/Meridian-Tailscale-windows-x64.zip`.
