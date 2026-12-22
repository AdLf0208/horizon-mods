# Voice chat server (Horizon native mod)

The server half of proximity voice chat on a Horizon dedicated server. Players who have a voice chat client mod
(azetech's Complex Voice Chat, any client that speaks Simple Voice Chat 2.6.x's protocol over its plugin channels) talk to the players near them, or to their group from anywhere. Players without one join and play as on
any server: the server sends them nothing.

- **The handshake** goes over plain `voicechat:` plugin channels (raw channels the mod declares: a vanilla client
  never uses them), the same messages and layouts as Simple Voice Chat 2.6.x
  (compatibility version 20). A client gets a fresh 16-byte secret when it asks; nothing is sent to anyone before.
- **Voices** go over UDP, through the server, never from player to player: no player learns another's address.
  Each player's packets are sealed with their own secret (AES-128-GCM). The server relays a voice to the players
  in the same dimension within `distance` blocks (`whisper_distance` for a whisper), and to the speaker's group
  wherever they are. Groups: normal (members aren't heard outside but hear who is near), open (heard and hearing
  nearby), isolated (members only).
- **Limits:** 75 voice packets a second a player (burst 30), Opus frames up to 1275 bytes, 128 groups, names and
  passwords up to 24 characters, group and state changes 2 a second a player (burst 10), one secret a second a
  player (more requests meanwhile get one answer), 24 messages a player a tick and at most 512 waiting.
- **Replays:** a packet that doesn't open with the player's key is dropped without an answer. A secret belongs to
  the first address that authenticates with it: a handshake copied and sent from elsewhere moves nothing. Exact
  copies are dropped too (the last 64 control packets' nonces, and voice packets' sequence numbers). A client the
  server stops hearing for 10 keep-alives (its NAT rebound, say) gets a fresh secret over the game connection and
  comes back from its new address with it; the old key then opens nothing.
- **No port is opened** until the first voice chat client asks. Then the relay binds `bind:port` (UDP).

## Regional servers and hidden players

The global tick starts the relay on the first compatible request and refreshes the positions of voice participants.
A hidden player leaves voice chat when the server observes the hide. This also revokes their group membership and
UDP key. Once visible again, they can request a new secret (reconnect if the client does not retry).

## Config

`config/voicechat_server.toml`, beside `server.properties`, written with its defaults the first time the server
starts. The SDK only lets a mod read config files named after its id, so to carry the settings of the legacy `.hnmod`
over, rename its `config/voicechat-server.json` to `config/voicechat_server.json` before the first start: it is read
once, if the new file isn't there yet. A file that doesn't read leaves the mod off, with an error in the log.

| Key | Default | |
|---|---|---|
| `enabled` | `true` | `false`: no port, no answer to clients |
| `port` | `24454` | the UDP port. A host that gives one port for the game usually forwards UDP on it too: use the game's port |
| `bind` | `"0.0.0.0"` | |
| `voice_host` | `""` | where clients send UDP if not the game server's address: a port, a host, or host:port |
| `distance` | `48.0` | blocks a voice carries |
| `whisper_distance` | `24.0` | |
| `groups` | `true` | players may make and join groups |
| `keep_alive_ms` | `1000` | a client silent 10 times this long shows as disconnected; a value outside 100 to 60000 is read as the nearest of the two (`50` and `0` as 100), and clients are told the value used |
| `mtu` | `1024` | |

## Commands (operator level 3)

`/voicechat status` shows whether the relay waits, runs (with its UDP address, the players whose client asked, those
whose voice connection answers, and the groups) or failed to open its port. `/voicechat reload` reads the
configuration again: a file that doesn't read keeps the previous one running, and a relay that already opened its
port keeps its settings until the server restarts.

## Files

| File | What it is |
|---|---|
| `src/lib.rs` | The hooks: the `voicechat:` channels, the players each tick, a player leaving, the world closing, `/voicechat` |
| `src/config.rs` | `config/voicechat_server.toml`: reading, writing its defaults, the legacy JSON |
| `src/relay/` | The relay: the wire format (`proto.rs`), the handshake, groups and UDP relay (`mod.rs`) and its tests over real UDP sockets (`tests.rs`) |

Not made with or endorsed by Simple Voice Chat or its author: it speaks the same protocol, written from its packet
layouts, with none of its code.

## Build

It needs a Horizon build with raw plugin channels (`PayloadRegistrar::play_raw`). The commit it targets is
`[native] horizon` in `horizon-mod.toml`. For plain Cargo, the SDK API sources under `.horizon/sdk/api/` can be a
worktree of a Horizon checkout:

```sh
git -C /path/to/horizon worktree add --detach "$PWD/.horizon/sdk/api" <the pinned commit>
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

The tests include the relay over real UDP sockets on localhost. The mod has not been run on a live server yet.
