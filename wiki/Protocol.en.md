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

Write a single request line to the `start` process. Set `role` to `host` or `join`. The `config` object maps field keys to strings.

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
| `preferences DATA`, `adapter DATA` | Send the complete core settings or shared adapter settings object and receive the saved values. |
| `history DATA` | Send `{"time":123}` to remove the entry with that timestamp or `{"all":true}` to clear history. Returns `items`. |
| `enable FILE DATA` | Send `{"enabled":true}` or `{"enabled":false}` and receive the `disabled` list. |
| `options FILE DATA` | Send the complete plugin settings object directly, such as `{"nickname":"Alex"}`. Omitted fields use their defaults. Room fields and unknown keys cause a `config` error. Returns `saved`. |
| `save FILE DATA`, `configure FILE DATA` | Send session configuration and receive `saved`. The `save` action accepts omitted secrets. The `configure` action validates the request as for startup. |
| `preset FILE DATA`, `forget FILE DATA` | For `preset`, include `name` in the configuration to save a named preset. For `forget`, send `{"name":"Coop"}` to remove it. |
| `ACTION FILE DATA` | `ACTION` can be `account`, `login`, `logout`, `browse` or `relays`. Relay queries use the saved account mode. Append `anonymous` or `client` to override it for this query. |

The `options` action handles settings for both roles and skips `secret` fields. The engine merges the settings into the existing profile, keeps its role and applies `rememberRoom` and `rememberPorts` to the room draft and port plan.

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

The game listens on `port` and the guest sees `exposed`. Use a loopback, private or link-local IPv4 address. Ports range from 1 to 65535. Each protocol and exposed port pair must be unique. A plan can share up to 128 ports.

Only a host in port-sharing mode can update the saved port plan. The core setting `trackGame` defaults to `true`. The optional `plan.gameTrack` field specifies the absolute path to a single game executable to track for this session only. The engine omits this field from saved profiles and presets. Together, `gameTrack` and `track` accept up to 32 absolute EXE paths. On Windows, the engine matches paths case-insensitively and treats `/` and `\` as equivalent.

Once ready, the host plugin reports an invite code and address. The `peers.count` value counts other players.

```jsonl
{"event":"ready","code":"EXAMPLE","address":"127.0.0.1"}
{"event":"peers","count":1}
```

During the session the host can replace the entire plan with `{"command":"plan","plan":{"manual":[],"track":[],"gameTrack":"C:/Games/Game.exe","exclude":""}}`. When endpoints change, the engine sends the entire list to the plugin. The command `{"command":"ports","ports":[]}` withdraws all ports. If a periodic process scan fails, the engine keeps the last port list and retries. It reports `{"event":"notice","code":"processes"}` once per series of consecutive failures.

When a shared TCP port points to a different address or port, the SDK closes existing connections and routes new ones to the new target. The host forwards up to 128 simultaneous TCP connections per guest per shared port. At that limit the SDK rejects new connections.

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
{"event":"room","name":"Coop","limit":8}
{"event":"members","items":[{"id":"1","name":"Alex","host":true,"isSelf":true,"version":"0.1.0"},{"id":"2","name":"Bo","host":false,"profileUrl":"https://example.org/players/2"},{"id":"3","name":"Guest","host":false,"anonymous":true}]}
```

- The `isSelf` flag identifies the local member, whose host flag must match the local role. Anonymous members set `anonymous` and omit `profileUrl`. Account members can supply an HTTPS profile link and plugin `version`. When avatars are enabled, `avatar` carries a current member's `id` and `rgba` with 8,192 hexadecimal characters representing 32×32 RGBA pixels.
- For host changes to `live` fields, the engine sends only the changed fields, such as `{"command":"configure","config":{"capacity":"6"}}`. Reply within 20 seconds with `{"event":"configured","error":null}` or set `error` to an error code. Process one configuration change at a time.
- The command `{"command":"chat","text":"hello"}` corresponds to `{"event":"chat","name":"Alex","text":"hello"}`. Text must contain visible characters and fit in 1,024 UTF-8 bytes, excluding control characters.

### Connection quality for one member

Plugins with `room.members` enabled can send an optional `link` event for a remote member in the current roster. The required `id` identifies a peer connected directly to this client. Steam hosts can observe each guest. Guests can observe their connection to the host.

```json
{"event":"link","id":"2","ping":25,"localQuality":99,"remoteQuality":100}
```

The `ping` value is the round-trip time in milliseconds, expressed as a nonnegative integer. The `localQuality` value measures packet delivery to the local device on the downlink. The `remoteQuality` value measures delivery to the peer on the uplink. Both are integer percentages from 0 to 100. All three measurements are optional. Each event replaces the complete snapshot for one member. Clear previous values for omitted measurements, which are currently unavailable. Keep measurements across roster updates for members who are still present and clear them on departure or session end.

The [Steam plugin](../plugins/steam/src/steam.rs) samples each connection through the local Steam SDK about every two seconds and sends changes only to the local engine. The engine ignores samples arriving after a member leaves. The room protocol rejects `link` events sent by remote peers.

### Kick, ban and unban

With `room.moderation` enabled, only the host in an active session can manage members. The command `{"command":"kick","id":"2"}` removes a current guest. A `ban` also adds that identity to the room's ban list. The SDK reports `kicked` or `banned` to the affected guest. An `unban` targets an ID from the most recent complete list.

```jsonl
{"command":"ban","id":"2"}
{"event":"members","items":[{"id":"1","name":"Alex","host":true,"isSelf":true,"version":"0.1.0"},{"id":"3","name":"Guest","host":false,"anonymous":true}]}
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
