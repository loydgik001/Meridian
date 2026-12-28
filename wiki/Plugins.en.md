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
| `[room]` | `members`, `chat` and `password` enable rosters, chat and passwords. Both `latency` (end-to-end probes) and `moderation` (kick, ban and unban) require `members`. SDK rooms with passwords require a `room_password` field. |
| `[forwarding]` | SDK forwarding needs `tcp` or `udp` or both. `approval` requires a port protocol. `remapping` requires `approval`. |
| `[lan]` | A LAN-only plugin can omit `when`. A plugin also offering forwarding uses `when` to select LAN mode. |
| `[account]` | Plugins with the same `provider` share the account directory in `FLSL_ACCOUNT_DIR`. The `name` references a translation key. Use `profile` for a nickname bound to a text `field`, `client` for a client identity or `managed` for independent authorization. The optional `anonymous` references an unconditional toggle shared by both roles. |

### Player profiles

Fields referenced by `[account]` appear under **Player profile** for both hosts and guests. Use settings scope and omit `role`. The engine saves these values by plugin ID. Room presets contain room and connection options only.

- In `profile` mode, `field` references a local nickname and `avatar` can reference an optional `image` field. Both fields must be unconditional. Nicknames accept up to 256 UTF-8 bytes.
- In `client` or `managed` mode, `anonymous` can reference a toggle. To provide a guest nickname, point `field` to a `text` field whose only condition is that the toggle equals `"true"`. See the [Steam manifest](../plugins/steam/plugin.toml).
- `Provider::account` can return the signed-in avatar. See the [process protocol](Protocol.en.md) for account responses and `player` updates.

### Configuration fields

Declare up to 64 ordered `[[fields]]` with unique keys. Configuration values are strings up to 4,096 UTF-8 bytes each. Set `optional = true` to allow an empty value.

- The `kind` can be `text`, `secret`, `file`, `image`, `port`, `integer`, `choice`, `toggle` or `relay`. Use `kind = "file"` for an absolute EXE path and `kind = "image"` for an absolute PNG path. The engine checks the path and extension. The plugin reads and validates the file contents.
- Bound integers with `min` and `max`. Use `choices` to map choice values to labels. Set valid defaults for choices and toggles, using `"true"` or `"false"` for toggles. Secrets default to an empty value and the engine passes them only during a session.
- Use `scope = "room"` for hosting or joining and `scope = "settings"` for plugin settings. Restrict `role` to `host` or `join` when needed. All `when` conditions must match earlier active fields. The host can update room fields marked `live = true` during the session.
- Each `purpose` identifies at most one room field. Use `invite_code` for a guest's `secret`, `room_name` for a host-visible `text` field and `room_password` for a `secret` with password support enabled. In a request, `purposes` maps purposes to field keys. The actual values live in `config`.

### Select capabilities by room protocol

Set `purpose = "room_protocol"` on an unconditional, required `choice` room field shared by both roles. The protocol stays fixed for the session. With an `invite_code` field, `[invite_prefixes]` can map each prefix to one or more non-live `choice` fields shared by both roles. Prefixes take 1–32 visible ASCII characters. When joining, the engine trims surrounding whitespace for a case-sensitive longest-prefix match, overrides the supplied options with the matching values, then evaluates field visibility. The plugin validates the full code.

Each of `[[room.overrides]]` and `[[forwarding.overrides]]` accepts up to 32 rules. In each table, the first rule whose `when` conditions all match replaces the listed fields in the base table. Other fields inherit their base values. If no rule matches, the entire base table applies. Conditions reference required, non-live `choice` or `toggle` fields shared by both roles. Each rule needs at least one condition and one replacement field. Place specific rules before general rules. The engine rejects rules fully covered by an earlier rule.

This example uses the EasyTier protocol names. With `scaffolding` selected, the plugin manages the room, inherits members, chat and latency probes, disables moderation and requires exactly one TCP port at startup.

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

### Port selection policies

The `[forwarding].port_selection` setting controls when hosts choose ports. Set `max_ports` to 1–128, with a default of 128. After merging manual rules and tracked listeners, the engine counts protocol and exposed port pairs. TCP 7777 and UDP 7777 take two slots.

| Policy | At startup | During the session |
| --- | --- | --- |
| `deferred` (default) | May start empty | Edit, track or clear all ports |
| `required` | At least one valid port | Edit or track while keeping at least one port |
| `fixed` | At least one valid port | Lock the initial list and stop tracking its processes |

Use `extra_ports = true` only with `implementation = "core"` and `fixed` forwarding. The startup limits apply to the primary ports. Connections that negotiate the extension can share a separate set of TCP and UDP ports. `Forwarding::editable()` returns a `deferred` policy for that set with its own limit of 128, guest approval and local remapping. See the `primary` and `sharing` events in the [process protocol](Protocol.en.md).

### Switch modes in one plugin

This manifest fragment uses `mode` to select the transport. The condition in `[lan].when` can reference one required, non-live `choice` settings field with two options shared by both roles. The field itself can use `when = { room_protocol = "meridian" }` to limit it to a particular room protocol. Clients can show the active selector when hosting and joining.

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

With the external plugin checked out alongside `Meridian`, select the required features in the plugin's `Cargo.toml`. This example uses SDK v0.2.0 and a loopback TCP/UDP bridge. The `overlay` feature enables `room` and `forwarding`. Plugins that implement `Connection` can select those two features directly. Omit `features` for the basic process protocol.

```toml
[dependencies]
multiplayer_sdk = { path = "../Meridian/crates/sdk", version = "0.2.0", features = ["overlay", "lan"] }
tokio = { version = "1", features = ["macros", "net", "sync"] }
```

The `run(start)` function accepts an asynchronous `start(Request, Commands) -> Result<()>` callback. Report readiness with `ready` and send updates with `peers` or `emit`. The SDK cancels the callback when stdin closes. When the callback finishes or is cancelled, the SDK awaits `Provider::shutdown()`. Use it to finish transport handshakes and reap child processes. The engine allows up to three seconds after closing stdin.

To support queries, use `run_plugin(provider, start)` and implement `Provider`. The `account(AccountAction)` method returns an `Identity`. The `browse` and `relays` methods return rooms and relays. The `Invitations::handle` method delegates friend and invitation commands to the platform. DLLs can call `dispatch(action, provider, start)`. See the [entry and query interfaces](../crates/sdk/src/provider.rs).

### Rooms and member probes

Add this section to the manifest so the engine supplies room capabilities in `request.room`. The engine includes `latency` only when enabled.

```toml
[room]
implementation = "core"
members = true
latency = true
```

The [room module](../crates/sdk/src/room/mod.rs) uses `Platform` for the player ID, nickname and platform services. The plugin generates and parses invites. The transport authenticates each peer's `u64` identity. The module reads the room name and password by purpose. It also reads `capacity`, `visibility`, `allowAnonymous`, `passwordAttempts` and `passwordWindow`.

For player-supplied avatars, enable `capabilities.avatars` and return `true` from `Platform::shares_avatars()` on all clients. Return an optional hex-encoded 32×32 RGBA image from `local_avatar()`. The SDK associates each portrait with the authenticated connection and sends existing portraits to new members after the roster. Plugins that look up avatars on their own platform can implement `track_avatars` and `refresh_avatars`.

Supply `profile_url` and `version` on `Platform` and use `supports_probe(version)` to identify peers that understand probes. The SDK sets `canProbe` accordingly. Guests also check the host's support for forwarding probes. [Steam](../plugins/steam/src/session.rs) skips unknown versions and `0.1.x` peers. SDK rooms send probes and echoes over reliable room messages. Custom rooms can use [`latency::Probes`](../crates/sdk/src/latency.rs) for timing. See the [process protocol](Protocol.en.md) for commands and results.

### Custom room protocols

With `room` enabled, a custom protocol can use [`room::Roster`](../crates/sdk/src/room/roster.rs) for membership, chat and probes. The plugin encodes and decodes its own messages, identifies the sender on each connection and negotiates features.

1. After `ready`, report the room's current `chat`, `latency`, `moderation` and `extra_ports` flags in `Event::Features`. The `extra_ports` field maps to `extraPorts` in the process protocol. Hosts can set it to `true` immediately after `ready` to configure extra ports before anyone joins. Guests set it to `true` only after negotiating support with the host. Use `Event::Details` for the description and game name. Report changes as negotiation progresses.
2. Create the roster with `Roster::default()` and call `roster.publish(items)` with the complete list. The `Member.can_chat` field maps to optional `canChat` and `can_probe` maps to `canProbe`. Publishing the roster drops pending probes for players who left or lost probe support.
3. Pass the sender ID established by the connection and the message body to `roster.chat(id, text)`. If it returns `Some(event)`, call `emit(event)`. The SDK looks up the sender's name in the roster and checks chat permission and message content.
4. Use `roster.start_probe(id, token)` to create a probe for an eligible peer. When forwarding, call `Probe::route_from(sender)` to retrieve the destination and replace it with the sender ID. Forward only to admitted members. Pass received probes to `roster.receive_probe(probe)` and send back any echo it returns. The SDK reports latency when the initiator receives a matching echo.

### Choose a connection

- **Custom transport**. Implement `room::Connection`. During the handshake, accept only reliable, ordered messages of up to 1,024 bytes. In `pump`, feed messages into `Input` and reserve the first byte `0xff` for room controls. Once `input.member_id()` returns `Some(id)`, send locally measured `LinkInfo` with `emit(Event::Link(info))`. See the [Steam connection](../plugins/steam/src/steam.rs).
- **Existing message channel**. `Link::channel(capacity)` returns `(link, incoming, outgoing)`. Write received messages into `incoming` and read `Packet::Reliable` or `Packet::Datagram` from `outgoing` for delivery. With `overlay` enabled, wrap the link in [`room::LinkConnection::new(link, routes)`](../crates/sdk/src/room/link.rs). Also reserve the first byte `0xfe` for rejections. Use `.on_admitted(sender)` to enable game datagrams once the handshake succeeds.
- **Loopback TCP/UDP bridge**. The [`room::overlay` module](../crates/sdk/src/room/overlay.rs) creates each `LinkConnection`. Both sides use the same 16-byte session key and network mode. TCP carries the handshake, control messages and packets exceeding the UDP payload limit. The SDK generates a separate 16-byte token per connection to associate the UDP return address with the stream. LAN mode registers the UDP path before the room handshake and delivers game datagrams after admission.

### Combine rooms, forwarding and virtual LAN

With `room`, `forwarding` and `lan` enabled, [`room::run`](../crates/sdk/src/room/run.rs) selects the flow using `request.role` and `request.lan`. Pass the callback's `controls` to [`room::host`](../crates/sdk/src/room/host.rs) or [`room::join`](../crates/sdk/src/room/guest.rs). In port mode the guest forwarder handles `bind` and passes other commands to the room. The third argument supplies the host address in port mode only.

Run these snippets in the SDK entry point's `LocalSet` and keep the bridge running for the entire session. Here `request` is a `&Request`, `code` is the invite code and `key` is the session key. The async callback `identify(&mut TcpStream)` returns `Result<(u64, watch::Receiver<Option<LinkRoute>>)>` with the authenticated peer ID and a local route subscription. Use `None` for an unknown route. The SDK reports route changes after publishing the roster.

On the host, call `let (tcp, udp, address) = overlay::sockets().await?;` and point the bridge at the shared TCP and UDP port on that loopback address. Run the transport and room concurrently. The channel carries `(peer_id, LinkConnection)` pairs.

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

On the guest, pass the local bridge endpoint `local` to `overlay::join` and run the full session inside its callback.

```rust
overlay::join(local, key, request.lan, identify, async move |host, connection| {
    room::run(request, commands, "", async move |controls| {
        room::join(platform, host, code, connection, request, controls).await
    }).await
}).await
```

The LAN host configures its adapter before invoking the room callback. A LAN guest becomes ready after receiving an address and configuring its adapter. In port mode the host becomes ready when the room opens and the guest waits for the first endpoint list. The `room::run` function activates room events after sending `ready`. For manual integration, both room functions return `(room, activate)`. Call `activate.send(())` after `ready`. The `Room::Host` variant provides an invite code, accepted connections and port updates. The `Room::Guest` variant provides a `Link` to the host.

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

When integrating SDK rooms manually, send the activation signal in the callback and pass `Some(sender)` as the third argument to forward other commands to the receiver used by `room::join`.

To add extra ports to a running custom room, negotiate a separate `Link` per participating connection. The host maintains one list of extra ports for the room, starting empty and applying `Command::Ports` updates. Run `forwarding::host` on each negotiated link with a subscription to the current list and subsequent updates. On the guest, use `Forwarding::editable()` for the extra channel, route `Command::Bind` to its own queue and call `Guest::attach(link)` to join the existing session. The room sends the single `ready` event.

### Virtual LAN

Create an instance with [`Lan::new(&request)?`](../crates/sdk/src/lan/mod.rs). Hosts call `lan.host(code, incoming, on_ready).await` and send authenticated `Link` instances through `incoming`. Guests call `lan.join(link, on_ready).await`. When the adapter is ready, the SDK emits `ready` and `lan` and calls `on_ready`. With SDK rooms, send the activation signal in this callback.

When integrating lobby discovery manually, call `lan.host_when_ready(open).await`. The `open` future creates the room, publishes the lobby and returns `Ok((code, incoming, on_ready))`. The SDK polls it after Windows approves and configures the adapter so players can join without timing out during elevation.

Build the adapter helper from the Meridian root. On Windows the SDK looks for `lan_adapter.exe` beside the current process executable. For an EXE plugin, package `target/release/lan_adapter.exe`, `wintun.dll` and `LICENSE.txt` alongside the entry file. The DLL and license come from the [Wintun directory](../crates/sdk/wintun/).

```powershell
cargo build --locked --release -p multiplayer_sdk --features lan --bin lan_adapter
```

## Plugin examples

Native rooms in [Steam](../plugins/steam/src/main.rs), EasyTier and Tailscale all use `room::run`. Steam implements `Connection` directly. The two external plugins share `overlay`. Check out each external plugin alongside Meridian and run `pwsh -File ./build.ps1` in its repository.

- [Meridian-EasyTier](https://github.com/loydgik001/Meridian-EasyTier) handles EasyTier node discovery and player authentication in native rooms. For compatible rooms it implements Scaffolding and the `meridian:` extensions using `Roster` and the forwarding module. Its script verifies the EasyTier archive and produces `dist/Meridian-EasyTier-windows-x64.zip`.
- [Meridian-Tailscale](https://github.com/loydgik001/Meridian-Tailscale) uses a tsnet bridge for node identity and route information. Its script also requires Go and includes the adapter components in `dist/Meridian-Tailscale-windows-x64.zip`.
