# Meridian process protocol v1

[中文](Protocol.md) · [Wiki home](Home.en.md) · [Development](Development.en.md) · [Plugins and SDK](Plugins.en.md)

Clients use `multiplayer_engine.exe` to select plugins, save settings and control sessions. The client sends a `command` to the engine, which processes it or forwards it to the plugin according to the manifest. Plugins and the engine report status to their callers through `event` messages. See the [SDK types](../crates/sdk/src/lib.rs) and [session manager](../crates/engine/src/session.rs) for state and permission checks.

## Call the engine from a client

Run these commands in the `demo` directory from the [echo example](Development.en.md). The engine takes absolute paths. The `catalog` action accepts the data directory followed by the ordered plugin search roots. The `start` action accepts a specific manifest followed by the data directory.

```powershell
$engine = '../Meridian/dist/Release/multiplayer_engine.exe'
$dataDir = [IO.Path]::GetFullPath((Join-Path $PWD 'test-state'))
$plugins = (Resolve-Path ./package).Path
$manifest = (Resolve-Path ./package/demo/plugin.toml).Path
& $engine catalog $dataDir $plugins
& $engine start $manifest $dataDir
```

Write a single request line to the `start` process. Set `role` to `host` or `join`. The `config` object maps field keys to strings. The client can include a `game` object such as `{"id":123,"name":"Example"}`. The engine records the game ID in session history and passes the name to the plugin in the `MERIDIAN_GAME_NAME` environment variable.

```json
{"protocol":1,"plugin":"demo","role":"host","config":{"nickname":"Alex"}}
```

Read engine output continuously. The `phase` event reports the session stage. The engine saves the startup configuration only after accepting the plugin's `ready` event. On success it returns the configuration in `profile.saved`, followed by `history` if session history is enabled. If saving fails, it emits `notice`. It then forwards `ready` with `phase`, `started` (Unix milliseconds) and `canInvite`.

After receiving `ready`, the client can send `{"command":"chat","text":"hello"}`. The engine reports active ports in `sharing`. Close the engine's stdin to end the session.

### Engine actions

Prefix these arguments with `multiplayer_engine.exe`. In the table, `DATA` is the data directory and `FILE` is the plugin manifest path. See the [engine entry point](../crates/engine/src/main.rs) and [client calls](../crates/cli/src/engine.rs) for arguments and response details.

| Arguments | Input and result |
| --- | --- |
| `catalog DATA ROOT...` | Returns `plugins`, `invalid`, `settings` and `adapterFields`. |
| `listeners` | Returns a snapshot of local processes and listening ports. |
| `resolve FILE DATA` | Send `role` and `config` to receive `options`, `room`, `forwarding` and `lan`. |
| `preview FILE DATA` | Send the host's `role`, `config` and optional `plan` to receive the valid port count in `count`. |
| `preferences DATA [ROOT...]` | Send the complete core settings object and receive the saved values. Pass the same plugin roots as for `catalog` so the engine can clear room fields declared by installed plugins when you disable `rememberRoom`. |
| `adapter DATA` | Send the complete shared adapter settings object and receive the saved values. |
| `history DATA` | Send `{"time":123}` to remove the entry with that timestamp or `{"all":true}` to clear history. Returns `items`. |
| `enable FILE DATA` | Send `{"enabled":true}` or `{"enabled":false}` and receive the `disabled` list. |
| `player FILE DATA` | Send one or more fields referenced by `[account]`, such as `{"player":"Alex"}`. Merges values for this plugin ID and returns `saved`. An empty string clears an optional avatar. |
| `options FILE DATA` | Send the complete plugin settings object directly, such as `{"mode":"ports"}`. Omitted fields use their defaults. A field with purpose `room_protocol` may accompany the settings to resolve visibility. Only plugin settings are saved. Other room fields and unknown keys cause a `config` error. Returns `saved`. |
| `save FILE DATA`, `configure FILE DATA` | Send session configuration and receive `saved`. The `save` action accepts omitted secrets. The `configure` action checks configuration fields against startup requirements. |
| `preset FILE DATA`, `forget FILE DATA` | For `preset`, include `name` in the configuration to save a named preset. For `forget`, send `{"name":"Coop"}` to remove it. |
| `ACTION FILE DATA` | `ACTION` can be `account`, `login`, `logout`, `browse` or `relays`. Relay queries use the saved account mode. Append `anonymous` or `client` to override it for this query. |

The `options` action handles settings for both roles and skips `secret` fields. The engine merges the settings into the existing profile, keeps its role and applies `rememberRoom` and `rememberPorts` to the room draft and port plan.

The `resolve`, `preview` and `start` actions fill in omitted player fields from the saved profile. Explicit player fields in `start` apply to that session only. The `options` action preserves player data. The engine filters player fields from room presets on both save and load.

Disabling `rememberRoom` clears the last port plan for every plugin, including manual ports, tracked paths and exclusions. With room memory enabled, `rememberPorts` determines which selections to keep. Users save and load named presets separately.

### Resolve capabilities and preview ports

The `catalog` response includes base capabilities and conditional rules from the [manifest](Plugins.en.md). Call `resolve` when an option or invite changes, for example with `{"role":"join","config":{"invite":"U/XXXX-XXXX-XXXX-XXXX"}}`. The engine applies the longest match from `invite_prefixes` and resolves active `choice` and `toggle` fields in order, applying manifest defaults for missing values. The `options` object contains only these active options. Each of `room` and `forwarding` reflects its first matching override applied to its base values. When `lan` is `true`, forwarding is disabled. At startup the engine resolves the configuration again and passes the selected SDK parameters to the plugin.

A host with forwarding enabled can call `preview` before opening the room. With the [room protocol example](Plugins.en.md), this request returns `{"count":1}` on success.

```json
{"role":"host","config":{"room_protocol":"scaffolding"},"plan":{"manual":[{"protocol":"tcp","address":"127.0.0.1","port":25565,"exposed":25565}],"track":[],"exclude":""}}
```

Both `preview` and `start` merge manual rules with current listeners and check the count against `port_selection` and `max_ports`. The `portsRequired` error means the plan needs a valid port. The `portsLimit` error means it exceeds the limit. Listeners can change between calls. Both `resolve` and `preview` are read-only queries.

## Plugin entry and framing

- The engine launches an EXE without arguments for sessions. Queries pass one action name. A [dedicated child process](../crates/engine/src/entry.rs) loads a DLL exporting `int flsl_multiplayer_v1(const char *action)` with the C ABI. The session action is `start`. Return 0 on success.
- The engine and plugin exchange UTF-8 JSON objects, one per line, up to 65,536 bytes including the newline. Flush after each line. Reserve stdout for protocol events and match SDK field names, types and casing.
- Emit `ready` once within 155 seconds of startup before sending other session events. On startup or runtime failure, emit an error such as `{"event":"error","code":"offline"}` and exit. Use `[errors]` in the manifest to map error codes to translation keys.
- Release resources and exit when stdin closes. The engine waits up to three seconds before terminating the process.

### One-shot queries

The query process reads the action from its arguments, writes the result to stdout and exits. Plugins declaring an account receive the account directory in `FLSL_ACCOUNT_DIR`. Profile accounts use a local field, `client` accounts support `account` and `login`, and `managed` accounts also support `logout`.

| Action | Plugin result | Timeout |
| --- | --- | --- |
| `account`, `logout` | `{"event":"account","online":false,"name":""}` | 25 s |
| `login` | Optionally send `{"event":"authorize","url":"https://example.org/login"}` before returning `{"event":"account","online":true,"name":"Alex"}` | 190 s |
| `browse` | Up to 50 entries in `rooms.items`. Each contains `id`, `name`, `host`, `code`, `count`, `limit`, `locked` and `friend`. Optional `mode` must match a mode value from the manifest. | 25 s |
| `relays` | Up to 512 entries in `relays.items`. Each contains `id`, `name` and `ping` in milliseconds or `null` if unknown. Anonymous queries set `FLSL_ANONYMOUS=1`. | 55 s |

A signed-in `account` event can include an `avatar`. Plugins such as Steam can supply `{"rgba":"…"}` with 8,192 hex characters representing a 32×32 RGBA image. Plugins with an HTTPS image URL can supply `{"url":"https://example.org/avatar.png"}`. The UI uses the first character of the name when the avatar is missing.

For `browse`, the Steam plugin lists successfully refreshed friend rooms first, then merges public results by room ID. A room whose refresh times out appears only if the public list also includes it. The plugin excludes rooms for which Steam explicitly reports a failed refresh.

## Port sharing and LAN

Assume `bridge` uses the [dual-mode manifest fragment](Plugins.en.md) and implements its own rooms. The client supplies manual host rules, absolute paths to tracked programs and exclusions in `plan`. This example exposes game port UDP 27015 as UDP 27016.

```json
{"protocol":1,"plugin":"bridge","role":"host","config":{"mode":"ports"},"plan":{"manual":[{"protocol":"udp","address":"127.0.0.1","port":27015,"exposed":27016}],"track":[],"exclude":""}}
```

The engine resolves the port plan, selects fields visible to the current role and adds `purposes` and enabled SDK parameters from the manifest. This first line sent to the plugin maps `invite_code` to the `invite` field. Only a guest request includes its value.

```json
{"protocol":1,"plugin":"bridge","role":"host","config":{"mode":"ports"},"ports":[{"protocol":"udp","address":"127.0.0.1","port":27015,"exposed":27016}],"purposes":{"invite_code":"invite"},"forwarding":{"implementation":"core","tcp":true,"udp":true,"approval":true,"remapping":true}}
```

The game listens on `port` and the guest sees `exposed`. Use a loopback, private or link-local IPv4 address. Ports range from 1 to 65535. Each protocol and exposed port pair must be unique. The default values are 128 for `max_ports`, `deferred` for `port_selection` and `false` for `extra_ports`. These fields can be omitted at their defaults.

Only a host in port-sharing mode can update the saved port plan. The core setting `trackGame` defaults to `true`. The optional `plan.gameTrack` field specifies the absolute path to a single game executable to track for this session only. The engine omits this field from saved profiles and presets. Together, `gameTrack` and `track` accept up to 32 absolute EXE paths. On Windows, the engine matches paths case-insensitively and treats `/` and `\` as equivalent.

Once ready, the host plugin reports an invite code and address. The `peers.count` value counts other players.

```jsonl
{"event":"ready","code":"EXAMPLE","address":"127.0.0.1"}
{"event":"peers","count":1}
```

During the session the host can replace the editable plan with `{"command":"plan","plan":{"manual":[],"track":[],"gameTrack":"C:/Games/Game.exe","exclude":""}}`. The engine returns `null` in `configured.error` on success or an error code on failure. When ports change, the engine sends a `ports` command to the plugin and a `sharing` event to the client with the complete list. Under `deferred`, `{"command":"ports","ports":[]}` withdraws all ports. A `required` list needs at least one port. The `fixed` policy locks the initial list and returns `portsFixed` for attempts to edit it.

When a periodic scan fails, the engine keeps the last port list and retries. It sends one `notice` per series of identical failures with code `processes`, `portsRequired` or `portsLimit`.

When a shared TCP port points to a different address or port, the SDK closes existing connections and routes new ones to the new target. The host forwards up to 128 simultaneous TCP connections per guest per shared port. At that limit the SDK rejects new connections.

### Fixed primary ports and extra ports

With `extra_ports` enabled, the engine sends the fixed list to the host client in `primary` during startup and to the plugin in the startup request's `ports` field. Extra ports start empty. The host can update them with `plan` once `features.extraPorts` is `true`. Earlier attempts return `portsFixed`. This host selected TCP 25565 before opening the room and later shared UDP 24454.

```jsonl
{"event":"primary","ports":[{"protocol":"tcp","address":"127.0.0.1","port":25565,"exposed":25565}]}
{"event":"sharing","ports":[{"protocol":"udp","address":"127.0.0.1","port":24454,"exposed":24454}]}
```

In-session `plan`, `ports` and `sharing` messages and guest `offers`, `bind` and `bindings` messages apply only to extra ports. For each protocol, process tracking skips any rule that matches a primary service address and port or its exposed port. A conflicting manual rule returns `primaryConflict` and leaves the existing plan in effect. The extra plan lasts for this session. The room preferences control how the engine saves primary ports. The plugin connects the extra channel for peers that negotiated it and supplies the game endpoint to guests in `ready.address`.

### Guest bindings

With `approval = false`, the SDK binds automatically and reports `bindings`. When approval is required, `offers` lists available endpoints. This guest binds UDP 27016 to local UDP 27017.

```jsonl
{"event":"offers","items":[{"endpoint":{"protocol":"udp","port":27016},"local":null,"failed":false}]}
{"command":"bind","endpoint":{"protocol":"udp","port":27016},"local":27017}
{"event":"offers","items":[{"endpoint":{"protocol":"udp","port":27016},"local":27017,"failed":false}]}
{"event":"bindings","ports":[{"protocol":"udp","port":27017}]}
```

Set `bind.local` to the exposed port to approve it unchanged or to `null` to decline or revoke it. Choosing another port requires `remapping`. Declined items can set `declined = true` with `local = null` and `failed = false`. On a bind failure, set `failed = true` and report the actual listening port in `local`.

### Virtual adapter

With `request.lan = true`, a guest reports the host address in `ready.address`, its own address in `lan.local` and directly connected devices in `lan.peers`. The host uses `10.214.x.1` and its list includes all guests.

```jsonl
{"event":"ready","code":null,"address":"10.214.7.1"}
{"event":"lan","local":"10.214.7.2","peers":["10.214.7.1"]}
```

## Rooms, profiles and moderation

The `room` event reports the room name and player limit. Each `members` event replaces the complete roster with up to 256 members. IDs are unique strings. At most one entry can set `host` and at most one can set `isSelf`. These events show the host's view.

```jsonl
{"event":"features","chat":true,"latency":true,"moderation":false,"extraPorts":true}
{"event":"room","name":"Coop","limit":8}
{"event":"details","description":"Survival","game":"Minecraft"}
{"event":"members","items":[{"id":"1","name":"Alex","host":true,"isSelf":true,"version":"0.2.0","canChat":true},{"id":"2","name":"Bo","host":false,"canProbe":true,"canChat":true,"profileUrl":"https://example.org/players/2"},{"id":"3","name":"Guest","host":false,"anonymous":true,"canChat":false}]}
```

- After `ready`, plugins can send `features` as negotiation progresses. Each update supplies all three booleans, `chat`, `latency` and `moderation`. The engine intersects each flag with the room capabilities resolved at startup and sends the result to the client. Startup room capabilities apply until the first update. Disabling probes cancels pending requests. Disabling moderation clears the engine's cached ban list.
- The `extraPorts` flag indicates whether the current role can use extra ports. It defaults to `false` at startup and when omitted. Enabling it requires `forwarding.extra_ports` to be `true` at startup. Hosts can enable it immediately after `ready` to configure ports before anyone joins. Guests enable it once their connection negotiates support, then they can approve or remap extra ports.
- The `details` event updates `description` (up to 1,024 UTF-8 bytes) and the optional `game` name (up to 256 UTF-8 bytes). Both exclude control characters. Send `{"event":"details","description":"","game":null}` to clear these values.
- The `canChat` flag indicates whether a member can participate in room chat. If omitted, the room setting applies. The engine ignores outgoing chat commands when the local member's `canChat` is `false`. The `canProbe` flag indicates whether this client can measure that member. Clients use the latest `features` and `members` events to determine available actions. Plugins republish the roster when permissions change.
- The `isSelf` flag identifies the local member, whose host flag must match the local role. Anonymous members set `anonymous` and omit `profileUrl`. Account members can supply an HTTPS profile link and plugin `version`. When avatars are enabled, `avatar` carries a current member's `id` and `rgba` with 8,192 hexadecimal characters representing 32×32 RGBA pixels.
- For host changes to `live` fields, the engine sends only the changed fields, such as `{"command":"configure","config":{"capacity":"6"}}`. Reply within 20 seconds with `{"event":"configured","error":null}` or set `error` to an error code. Process one configuration change at a time.
- The command `{"command":"chat","text":"hello"}` corresponds to `{"event":"chat","name":"Alex","text":"hello"}`. Text must contain visible characters and fit in 1,024 UTF-8 bytes, excluding control characters.

### Routes and transport quality

With `room.members` enabled, a plugin can send a `link` snapshot for a remote member on the current roster. The `id` field is required. The `route` field takes `direct`, `relay` (a transport relay) or `viaHost` (forwarded by the room host). In an SDK room, each guest sees `viaHost` for the other guests.

```jsonl
{"event":"link","id":"2","route":"relay","ping":25,"localQuality":99,"remoteQuality":100}
{"event":"link","id":"2","route":"direct"}
```

The `ping` field reports the transport round-trip time in nonnegative integer milliseconds. The `localQuality` and `remoteQuality` fields measure delivery to the local device and the peer respectively, as integer percentages from 0 to 100. The route and all measurements are optional. Each event replaces the entire link snapshot for one member. The second example shows a direct route and clears the previous latency and delivery rates. Keep snapshots by ID across roster updates and clear them on departure or session end.

The [Steam plugin](../plugins/steam/src/steam.rs) samples each connection through the local Steam SDK about every two seconds and sends changes only to the local engine. The engine ignores samples arriving after a member leaves. The room protocol rejects `link` events sent by remote peers.

### Measure end-to-end round trips on demand

Enable `room.members` and `room.latency` in the manifest. In `members`, the plugin sets `canProbe` to `true` for remote members this client can measure. It defaults to `false`. During the `active` phase, the engine accepts `probe` with an optional `id`. Omit `id` to measure all eligible members. The client and engine exchange the following messages.

```jsonl
{"command":"probe","id":"2"}
{"event":"probing","ids":["2"]}
{"event":"latency","id":"2","ms":42}
```

The `probing.ids` list includes only newly started measurements. It skips the local member, ineligible peers and pending requests, so it may be empty. The engine assigns a `u64` `token` to each target and sends one command per target to the plugin. The plugin returns the same `id` and `token` with the round-trip time measured at the initiator in milliseconds (`u32`).

```jsonl
{"command":"probe","id":"2","token":7}
{"event":"latency","id":"2","token":7,"ms":42}
```

The engine matches the reply and strips the `token` before notifying the client. After five seconds without a valid reply, it sends `{"event":"latency","id":"2","ms":null}`. It cancels pending requests when a member leaves or loses eligibility and ignores stale or duplicate replies. Clients track probe status and results per member independently of `link` snapshots. Between guests, the measurement includes both the request and the echo passing through the host.

### Kick, ban and unban

With `room.moderation` enabled, only the host in an active session can manage members. The command `{"command":"kick","id":"2"}` removes a current guest. A `ban` also adds that identity to the room's ban list. The SDK reports `kicked` or `banned` to the affected guest. An `unban` targets an ID from the most recent complete list.

```jsonl
{"command":"ban","id":"2"}
{"event":"members","items":[{"id":"1","name":"Alex","host":true,"isSelf":true,"version":"0.2.0"},{"id":"3","name":"Guest","host":false,"anonymous":true}]}
{"event":"bans","items":[{"id":"2","name":"Bo"}]}
{"command":"unban","id":"2"}
{"event":"bans","items":[]}
```

Send `bans` only to the host. For multiple batches, set `"more":true` on intermediate batches and omit `more` or set it to `false` on the last one. The engine checks for unique IDs after receiving every batch and replaces the full list. An empty list clears all bans.

### Friends and invitations

A signed-in host with `friends` enabled can request a friend list. The `online` flag is an optional boolean. Like `bans`, `friends` supports batches with unique IDs across the full list. Once the list is complete, the host can invite friends by ID. A failed invitation can be retried. A successful invitation is sent once per ID per session.

```jsonl
{"command":"friends"}
{"event":"friends","items":[{"id":"4","name":"Chen","online":true}],"more":true}
{"event":"friends","items":[{"id":"5","name":"Dee","online":false}]}
{"command":"invite","id":"5"}
{"event":"invited","id":"5","sent":true}
```

When invitations become unavailable, send `{"event":"availability","friends":false}` and report `true` when service resumes.
