# Playing with the Meridian command line

[简体中文](CLI.md)

Extract the complete Meridian package on Windows and open PowerShell in that folder. `meridian.exe` starts `multiplayer_engine.exe` from the same directory. The plugin and networking components carry game traffic. Keep the terminal open while playing.

## Find a plugin and sign in

```powershell
.\meridian.exe --help
.\meridian.exe plugins
.\meridian.exe fields steam
.\meridian.exe account steam
```

The first column of `plugins` contains the plugin ID. These examples use `steam`. Run `fields` to see the field names, current values, choices and conditions. Quote an entire argument if it includes spaces, for example `"roomName=Weekend Game"`. The terminal prompts are in Chinese.

The Steam plugin uses your desktop client's sign-in status. If you are signed out, run `.\meridian.exe login steam`, open Steam as prompted, sign in and run `account steam` again. Sign out in the Steam client. Plugins that manage their own accounts support `logout ID`.

## Share game ports

First, the host creates a game and checks which protocol and port it listens on. For a game listening on UDP 7777, run the command below and send the displayed invitation code to your friends.

```powershell
.\meridian.exe host steam --mode ports --port udp:7777 roomName=Coop
```

On the other computer, run the following command. Paste the code at the prompt and press Enter. The console hides invitation codes and passwords as you type.

```powershell
.\meridian.exe join steam --mode ports
```

When the host offers a port, enter `bind udp:7777` in the session. Once the local listener appears, connect to `127.0.0.1:7777` in your game. If the port is busy, enter `bind udp:7777 8888` and connect to `127.0.0.1:8888` instead. Use `bind udp:7777 off` to decline the offer or stop listening.

- Repeat `--port` to share more than one port, for example `--port tcp:7777 --port udp:7777`.
- `--port tcp:7777:8888` shares the host's `127.0.0.1:7777` as TCP 8888. Guests enter `bind tcp:8888`.
- For a password-protected room, both players add `--password` and enter the password when prompted. Guests joining by code enter the code first, then the room password.
- To use a temporary identity, add `anonymous=true guestName=Alex`. Anonymous players use invitation codes and need a host who allows anonymous guests.

## Use a virtual LAN

The host runs the first command. Guests run the second. When Windows prompts, allow the adapter helper to create the virtual network adapter.

```powershell
.\meridian.exe host steam --mode lan
```

```powershell
.\meridian.exe join steam --mode lan
```

Use the game's LAN browser or connect to the host's displayed virtual address. Run `adapter` to see the network adapter, game discovery and firewall options.

## Join from the lobby

```powershell
.\meridian.exe browse steam
.\meridian.exe join steam --room 123456789
```

Replace the example number with a room ID from the first column. The command checks the lobby again and uses the room's network mode and invitation code. Locked rooms prompt for a password. Hosts can add `visibility=public` to list their rooms publicly.

## In-session commands

Enter commands directly in the connected terminal. `help` lists actions supported by the current plugin and role.

| Action | Input |
| --- | --- |
| Send a chat message | `chat Ready to play?` |
| Show members, plugin versions and available connection quality data | `members` |
| List friends and invite one as host | `friends` followed by `invite ID` |
| Rename the room as host | `set roomName=Round 2` |
| Replace the host's entire list of shared ports | `ports tcp:7777 udp:7777` |
| Stop sharing all host ports | `ports none` |
| Remove or ban a player as host | `kick ID` or `ban ID` with a member ID |
| Lift a ban as host | `unban ID` with an ID from the ban list |
| Leave the room or cancel a connection attempt | `quit` |

## Settings, history and directories

```powershell
.\meridian.exe settings
.\meridian.exe settings rememberPorts=manual history=true
.\meridian.exe adapter mtu=1280 broadcast=true
.\meridian.exe save steam capacity=6 visibility=private
.\meridian.exe relays steam
.\meridian.exe history
```

Run `settings` or `adapter` without arguments to see current values. Use `save` to store plugin settings. Hosting or joining a room also saves non-secret fields and port selections according to your preferences. Check the values with `fields steam`. Use `relays steam` to list relay options. Delete an entry with `history remove TIME`, where `TIME` is the first column's timestamp in milliseconds. `history clear` clears all entries. Use `disable ID` and `enable ID` to switch a plugin off or on.

The default data folder is `%LOCALAPPDATA%\Meridian`. Settings live in `multiplayer.toml`. Meridian searches `data\multiplayer` beside the executable, then `plugins` under the data folder. Each plugin has a subdirectory containing `plugin.toml`.

```powershell
.\meridian.exe --data-dir .\MyData --plugins .\data\multiplayer --plugins .\Extras plugins
```

Place global options before the command. `--plugins` replaces the default search paths and can be repeated. Exit code `0` indicates success, `1` an engine or runtime error, and `2` invalid arguments or missing required input. Closing standard input ends the session.
