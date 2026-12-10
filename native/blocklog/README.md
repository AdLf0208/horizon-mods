# Block Log

Block Log is a native mod for Horizon dedicated servers: a CoreProtect-style log of who placed, broke, took and said
what, with the commands staff know from CoreProtect (`/co inspect`, `/co lookup`). It keeps everything in one SQLite
file and writes from a thread of its own, so the server's tick only queues records.

This version logs and looks up. Rollback and restore (`/co rollback`, `/co restore`, `#preview`) come in the next one.

## What it logs

| Action (`a:`) | What | Hook |
|---|---|---|
| `-block` | A block a player broke, with its block entity's data (a chest's items, a sign's text) | `player_destroyed_block` |
| `+block` | A block a player placed, and the block it replaced | `entity_place`, confirmed at the tick's end |
| `+block` / `-block` | A bucket emptied (the fluid placed) or filled (the fluid taken) | `bucket_empty`, `fill_bucket` |
| `click` | A door, trapdoor, gate, button, lever, repeater, comparator, note block, daylight detector, jukebox, bell, cake or respawn anchor used; an item frame turned | `right_click_block`, `player_item_frame_change` |
| `+container` / `-container` | Items put into or taken out of a container (by kind and count, compared between the menu's opening and its closing; a double chest is one container), an item frame or an armor stand | `player_container_open`/`close`, `player_item_frame_change`, `armor_stand_manipulate` |
| `-block` | An item frame or a painting a player broke | `hanging_break` |
| `kill` | A mob or a player killed by a player | `living_death`, confirmed by `living_death_post` |
| `chat` | Chat, in full | `server_chat` |
| `command` | Commands, in full (`/msg` included), except the roots in `skip-commands`, logged without their arguments | `player_command` |
| `session` (`+session`, `-session`) | Logins and logouts, with where | `player_logged_in`, `player_logged_out` |

Changes nobody made by hand (explosions, fire, fluids flowing, pistons, endermen, growth, decay) aren't logged yet: they
wait for the engine to name a change's cause (`block_changed_by`, horizon-rust/horizon#21258's E2). They will be logged
under CoreProtect's `#` names (`#creeper`, `#fire`, `#water`...), which the database already has room for.

## Commands

| Command | Permission node (default) | What it does |
|---|---|---|
| `/co inspect` (`/co i`) | `blocklog.inspect` (operator level 3) | Turn the inspector on or off. While it's on, a left click shows a block's history, a right click shows a container's, or the history of the block in front of the face clicked; nothing is broken, used or placed |
| `/co lookup <parameters>` (`/co l`) | `blocklog.lookup` (3) | Search the log; see below. `/co lookup <page>` turns the last search's pages |
| `/co menu [page]` | `blocklog.lookup` (3) | The last search as a chest menu, 45 results a page, with page buttons |
| `/co purge t:<time>` | `blocklog.purge` (4) | Delete everything older than `<time>` (at least a day) |
| `/co help` | `blocklog.inspect` (3) | The commands |

Looking up chat, commands or sessions also needs `blocklog.lookup.chat` (3). `blocklog.rollback` and
`blocklog.restore` (3) are declared already for the next version. With the `permissions` mod, roles grant these nodes;
without it, the operator level in brackets does.

The console can run every command but `/co inspect` and `/co menu`; a radius needs a player, so from the console use
`r:#<world>` or `r:#global`.

### Lookup parameters

CoreProtect's syntax, any order:

| Parameter | Example | Meaning |
|---|---|---|
| `u:` | `u:Notch,Steve` | These players |
| `t:` | `t:2w5d7h2m10s`, `t:1.5h`, `t:3d-1d` | Within this long ago (`w d h m s`), or between two ages |
| `r:` | `r:10`, `r:#nether`, `r:#global` | Within 10 blocks of you (in x and z, all heights), one world, or everywhere (the default) |
| `a:` | `a:-block`, `a:container,click` | `block`, `+block`, `-block`, `container`, `+container`, `-container`, `click`, `kill`, `chat`, `command`, `session`, `+session`, `-session`. Without `a:`, all but chat, commands and sessions |
| `b:` (or `i:`) | `b:diamond_ore,chest` | Only these blocks, items or entities |
| `e:` | `e:stone,Notch` | Leave these out: a player's name leaves the player out, anything else a block, item or entity |
| a number | `2` | The page |

## Configuration

`config/blocklog/config.toml` beside `server.properties` (every key optional):

```toml
retention-days = 30         # days a row is kept; 0 keeps everything (CoreProtect's default). A row takes
                            # about 130 bytes: 5 million changes a day are about 650 MB a day
skip-commands = ["login", "register", "l", "reg", "changepassword"]   # logged without their arguments
log-blocks = true
log-containers = true
log-clicks = true
log-kills = true
log-entities = true         # item frames, armor stands, paintings
log-chat = true
log-commands = true
log-sessions = true
lines-per-page = 7
batch-size = 1000           # the most records one write holds
flush-ms = 500              # how long the writer gathers records before it writes them
tick-budget-us = 1000       # the time each tick may spend confirming placements; the rest waits a tick
```

`config/blocklog/messages.toml` replaces any line players and staff read, by key, with `&` colour codes and
`{placeholders}`. The keys and their English defaults are in [`src/config.rs`](src/config.rs) (`DEFAULT_MESSAGES`).
An unknown key is refused, and the server says so in its log.

The database is `horizon-mod-data/blocklog/blocklog.db` in the server's folder, in SQLite's WAL mode: copy it with the
server stopped, or with `sqlite3 blocklog.db ".backup copy.db"`.

## Building

`rusqlite` with `bundled` compiles SQLite from its C source, so building needs a C compiler (the same one the launcher
already needs for `ring`). It is the version and feature set `horizon-mod-deps` allows native mods.

This version pins Horizon main commit `f3464f7cd116a414e6f7905c5c05b7dd86594de9` (the permission nodes
`PermissionNode`, `permission_gather_nodes`, `Command::with_node`, `permission_bool`, and the change causes). Its `sdk-<commit>` release
comes with a Nightly of that commit or a later one, with the pin moved to it.

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
horizon-launcher native-build . --server-output OUT --trust-native-code   # a standalone server engine with the mod
```

## Behaviour notes

- A placement is logged at the end of the tick it happened in, once the block is there, so a placement another mod
  cancels isn't logged.
- Container changes are counted between the menu's opening and its closing: two players in one chest at once may be
  credited with each other's changes.
- A chat line another mod blocks after Block Log heard it is still logged.
- Block Log runs on dedicated servers only; in single player and on LAN it declares its commands and does nothing.
