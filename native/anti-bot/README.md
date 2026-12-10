# Anti-Bot

A native mod for Horizon dedicated servers that turns bot floods away. Vanilla 26.3 clients join without installing
anything. It does nothing until the server's `config/anti_bot.toml` says `enabled = true`.

## What it checks

| Check | When | What happens |
|---|---|---|
| Throttle | a socket is accepted, before anything is read | a token bucket per address (IPv6: per /64) closes the socket with no reply; logins from more than `joins_per_second` addresses in a second start **attack mode** |
| Lockdown (off by default) | Login Start, in attack mode | only verified players join |
| Names | Login Start | length and an optional regex always; in attack mode also names shaped like several of the last ones (`Raid17`, `raid204`) |
| Ping before join | Login Start, in attack mode | the address must have pinged the server list shortly before |
| Reconnect | Login Start, in attack mode | the first join is refused; the same address and name get in on the next |
| Chat and commands | each message or command | rate limits; repeat limits on chat and on `/msg`, `/me`, `/say` and the like |
| Client brand | `ticks` after the client loads the world (30 s longer if it never does) | a client that never named itself is kicked |
| Block | repeated offences | the address is closed on accept for a while; `ban_ip = true` also runs `/ban-ip` |

Join checks happen before encryption and the Mojang session lookup. A player who passes and stays for a minute is
**verified** (address and name, kept in `horizon-mod-data/anti_bot/verified.json` for 30 days) and skips the join
checks; being on an address when it is blocked takes that away. Operators, whitelisted names and the addresses in
`bypass.addresses` skip the checks and are not kicked by a block; `ban_ip` leaves alone an address a known player
uses.

Every check has its own switch, thresholds and refusal message:
[examples/anti_bot.toml.example](examples/anti_bot.toml.example).

## Commands (operator level 3)

`/antibot status`, `/antibot attack on`, `/antibot attack off`, `/antibot reload`. A reload reads the configuration
again and starts counting afresh, which also lifts the temporary blocks. A file it refuses leaves the previous
configuration running; a refused file at server start leaves the mod off, with an error in the log.

## Limits

- **Behind a proxy** (Velocity, BungeeCord, a TCP proxy) every connection comes from the proxy's address, so the
  per-address checks would treat all players as one. Loopback, private and link-local addresses are left alone by
  default (`bypass.local`), as the engine's own per-address caps do; a proxy on a public address goes in
  `bypass.addresses`. Run protection on the proxy instead.
- **`enable-status=false`** means nobody can ping: turn the `[ping]` check off.
- A status ping the game does not get to (more than 64 waiting at once) is not recorded; that player is asked to ping
  again.
- Name bypass and verified entries go by the **claimed** name at Login Start. In online mode a false claim still fails
  the Mojang check afterwards; in offline mode anyone can claim any name, as they already can on the server itself.
- A block is by address, decided before any name is known: while it lasts, no new connection from it gets in, an
  operator's or a verified player's neither (CGNAT, a school). A bypassed address is never blocked, and connections
  refused by the throttle from an address a verified player uses do not count towards blocking it.
- Chat or command spam and a missing client brand count against the **player**, not the address: enough of them kick
  that player and keep that name out for `block.seconds`, while others on the address are left alone.
- Verified entries are kept by address like the throttle: an IPv6 address by its /64.
- A `verified.json` that cannot be read is kept as `verified.corrupt.json` and the mod starts with no verified players.
- A flood from very many addresses at once can push a real player's ping out of the table (`tracked_ips`); they are
  asked to ping again.
- While an empty server is paused it does not tick, so blocks are logged (and `ban-ip` run) when it resumes.
- Bots that ping, reconnect and send a brand like a real client pass. A verification world (limbo) that asks for
  something only a person does would be the next step; it is not part of this mod.

## Build

The mod needs a Horizon build with the `connection_accepted` and `player_login_start` hooks, the `server_list_ping`
address and an empty brand for a client that sends none
([horizon-rust/horizon#21256](https://github.com/horizon-rust/horizon/pull/21256), merged). The commit it targets is
`[native] horizon` in `horizon-mod.toml`: a commit of Horizon main, to become an `sdk-<commit>`
release.

For plain Cargo, the SDK API sources under `.horizon/sdk/api/` can be a worktree of a Horizon checkout:

```sh
git -C /path/to/horizon worktree add --detach "$PWD/.horizon/sdk/api" <the pinned commit>
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

To build the server engine against the unmerged commit, from a checkout of it with the game files prepared
(Linux; `SDK` and `OUT` are new folders, and the launcher homes are scratch ones):

```sh
python3 tools/prebuilt_game.py build SDK --server
for p in horizon-game horizon-prepare horizon-server; do cargo build --profile fast -p $p; done
cargo build --profile fast -p horizon-client-lib --bin horizon-ctl
cargo run --profile fast -p cargo-horizon-mod -- wasm-std target/fast/horizon-wasm-std.wasm
target/fast/horizon-prepare compile-exporters --root .   # then copy .local/exporters/<hash>/* to exporters/
horizon-launcher developer-install . --program target/fast/horizon-client --trust-unsigned
horizon-launcher prepare --version developer-...
HORIZON_LAUNCHER_DEVELOPER_SDK=SDK horizon-launcher native-build /path/to/anti-bot \
    --server-output OUT --version developer-... --trust-native-code
```

Then copy the example to `config/anti_bot.toml` in the server folder, set `engine.path` to `OUT/horizon-engine`
(`horizon-server config set engine.path=...`) and start the server.

## Tried on a server

On the previous version of the code (engine `9b9c2be2a2`), on one Linux machine over loopback, an offline-mode flat world, `max_players = 250`, and the
config `enabled = true` (everything else default).

| What | Result |
|---|---|
| A Horizon client joins | joins and loads the world, 0 refusals, remembered as verified after a minute |
| 200 `horizon-bots` bots, one every 0.05 s | 190 closed on accept (10 throttled, 180 from the then blocked address), 10 joined and were kicked about a second later when the address was blocked; `blocked 127.0.0.1 for 600 s` and the counts in the log |
| The server during the flood | TPS 20.0 in every sample, MSPT about 0.4 ms average and at most 0.6 ms P95, no "Can't keep up" |
| Attack mode, 5 bots that never ping | all refused at Login Start: 3 for no ping, then 2 for similar names |
| Attack mode, one name after a status ping | "Join once more to get in", then in |
| Chat, 7 quick messages | 5 shown, 2 refused with "Slow down." |
| `ban_ip = true` | no ban while a verified player used the address; with none, `ban-ip` ran and `banlist ips` showed it |
| `/op` while running | picked up (`antibot status` counts the name) |

An earlier run on the same machine while other builds saturated its disk showed ticks of several seconds for any
join or leave, the one real player's included. In it the 10 bots that got in were kicked by the brand check ("Your
client did not identify itself"), which they never send.

Not tried: a Mojang (Java) client, online mode, a server behind a proxy, a flood from many addresses (so the join
spike that starts attack mode ran only in unit tests; attack mode above was turned on by command), Windows or macOS.
