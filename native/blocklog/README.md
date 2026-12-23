# Block Log

Block Log is a native mod for Horizon dedicated servers: a CoreProtect-style log of who placed, broke, took and said
what, with the commands staff know from CoreProtect (`/co inspect`, `/co lookup`, `/co rollback`, `/co restore`). It
keeps everything in one SQLite file and writes from a thread of its own, so the server's tick only queues records.

## What it logs

| Action (`a:`) | What | Hook |
|---|---|---|
| `-block` / `+block` | Every block change, with who or what made it: a break (to air) with the block entity it took (a chest's items, a sign's text), or a placement with the block it replaced. Players by name; anything else by CoreProtect's `#` names: `#creeper`, `#tnt`, `#explosion` (beds, anchors), `#fire`, `#water`, `#lava`, `#piston`, `#enderman` and the other mobs, `#decay`, `#tree`, `#mushroom`, `#vine`, `#natural`, `#command` (`/setblock`, `/fill`, functions, command blocks), `#<mod id>` (another mod's writes), `#unknown`. A change within one block (a door opening, a crop growing) isn't a change of block | `block_changed_by` |
| `click` | A door, trapdoor, gate, button, lever, repeater, comparator, note block, daylight detector, jukebox, bell, cake or respawn anchor used; an item frame turned | `right_click_block`, `player_item_frame_change` |
| `+container` / `-container` | Items put into or taken out of a container (by kind and count, compared between the menu's opening and its closing; a double chest is one container), an item frame or an armor stand | `player_container_open`/`close`, `player_item_frame_change`, `armor_stand_manipulated` |
| `-block` | An item frame or a painting a player broke | `hanging_break` |
| `kill` | A mob or a player killed by a player, with the mob's data so a rollback can bring it back | `living_death`, confirmed by `living_death_post` |
| `chat` | Chat, in full | `server_chat` |
| `command` | Commands, in full (`/msg` included), except the roots in `skip-commands`, logged without their arguments | `player_command` |
| `session` (`+session`, `-session`) | Logins and logouts, with where | `player_logged_in`, `player_leaving` |
| `sign` | The text a player wrote on a sign, as the other mods left it | `sign_changed` |
| `drop` / `pickup` | Items a player dropped, and picked up (by kind and count) | `item_toss`, `item_picked_up_post`, `item_picked_up_partial` |
| `ignite` | Fire a player placed (flint and steel, a fire charge) and TNT a player lit; the blast's own changes stay `#tnt` | `block_ignite`, `tnt_primed` |
| `click` / `+container` / `-container` | An ender chest opened, a book put on a lectern or taken off it, a plant put in a flower pot (these have no storage to read, so a rollback leaves them out, as it does item frames) | `ender_chest_opened`, `player_insert_lectern_book`, `player_take_lectern_book`, `player_flower_pot_manipulate` |
| `trade` | What each player handed over in a `/trade` (items and coins), told by the smp mod | `/co record trade` |
| `death` | A player died, with the cause when the game names one | `player_died` |
| `teleport` | A teleport, a pearl, a chorus fruit, a portal or a gateway, with where from and to | `player_teleport_cause` |
| `respawn` | A player respawned | `player_respawned` |

The listeners of moments another mod can cancel (chat, commands, signs, deaths, hanging entities) run last
(`#[listener(priority = i32::MIN)]`), so the log keeps only what every other mod let through. A rollback's own writes
aren't logged: the rows it undid are marked instead, and show `(rolled back)` in lookups.

## Commands

| Command | Permission node (default) | What it does |
|---|---|---|
| `/co inspect` (`/co i`) | `blocklog.inspect` (operator level 3) | Turn the inspector on or off. While it's on, a left click shows a block's history, a right click shows a container's, or the history of the block in front of the face clicked; nothing is broken, used or placed |
| `/co lookup <parameters>` (`/co l`) | `blocklog.lookup` (3) | Search the log; see below. `/co lookup <page>` turns the last search's pages |
| `/co menu [page]` | `blocklog.lookup` (3) | The last search as a chest menu, 45 results a page, with page buttons |
| `/co rollback <parameters>` (`/co rb`) | `blocklog.rollback` (3) | Undo the changes a lookup with these parameters finds: blocks, containers' items, killed mobs. `t:` is required; see below |
| `/co restore <parameters>` (`/co rs`) | `blocklog.restore` (3) | Make the rolled back changes those parameters find again |
| `... #preview` | the command's node | With a rollback or restore: show its blocks to you only, changing nothing |
| `... #confirm` | the command's node | With a rollback or restore of more than `max-rollback-rows` rows: do it anyway |
| `... #items` | `blocklog.rollback.items` (nobody) | With a rollback or restore: move items too (see below: this can duplicate items) |
| `/co apply` / `/co cancel` | the node of the preview's kind (`blocklog.rollback` or `blocklog.restore`) | Apply your preview (worked out again from its rows, so rows another operation has handled since aren't written twice), or cancel it (the real blocks show again) |
| `/co undo` | the node of the operation it reverts | Revert your last rollback (a restore of the same rows) or restore (a rollback); items go back as far as they really moved |
| `/co record trade ...` | `blocklog.record` (nobody; the console has it) | Write a line another mod settled: `trade <uuid> <giver> <receiver> <what...>`. The smp mod runs it after a `/trade`; nobody types it. Without the smp mod nothing calls it |
| `/co purge t:<time> u:<player>` | `blocklog.purge` (4) | Delete everything older than `<time>` (at least a day), or every row of these players (any age, or older than `t:` when it's given too) |
| `/co help` | `blocklog.inspect` (3) | The commands |

Looking up chat, commands or sessions also needs `blocklog.lookup.chat` (3). With the `permissions` mod, roles grant
these nodes; without it, the operator level in brackets does.

The console can run every command but `/co inspect` and `/co menu`; a radius needs a player, so from the console use
`r:#<world>` or `r:#global`.

### Lookup parameters

CoreProtect's syntax, any order:

| Parameter | Example | Meaning |
|---|---|---|
| `u:` | `u:Notch,Steve` | These players |
| `t:` | `t:2w5d7h2m10s`, `t:1.5h`, `t:3d-1d` | Within this long ago (`w d h m s`), or between two ages |
| `r:` | `r:10`, `r:#nether`, `r:#global` | Within 10 blocks of you (in x and z, all heights), one world, or everywhere (the default) |
| `u:` with a cause | `u:#creeper,#tnt` | Changes nobody made by hand, by their `#` name |
| `a:` | `a:-block`, `a:container,click` | `block`, `+block`, `-block`, `container`, `+container`, `-container`, `click`, `kill`, `drop`, `pickup`, `ignite`, `chat`, `command`, `session`, `+session`, `-session`, `sign`, `trade`, `death`, `teleport` (or `move`), `respawn`. Without `a:`, a lookup shows everything (chat, commands and sessions only to those who hold `blocklog.lookup.chat`); a rollback or restore takes blocks and containers only (kills with an explicit `a:kill`) |
| `b:` (or `i:`) | `b:diamond_ore,chest` | Only these blocks, items or entities |
| `e:` | `e:stone,Notch` | Leave these out: a player's name leaves the player out, anything else a block, item or entity |
| a number | `2` | The page |
| `#preview` | | Rollback and restore only: a preview |
| `#confirm` | | Rollback and restore only: go ahead above `max-rollback-rows` |
| `#items` | | Rollback and restore only: move items too |

### Rollback and restore

They take the lookup's parameters, as CoreProtect's do. A time is required (`t:`). A player who names no `r:` and no
`u:` works within `default-radius` (10) blocks; with `u:` and no `r:`, everywhere. `r:<blocks>` can be at most
`max-radius` (100); `r:#global` and `r:#<world>` count as larger than any radius, so only the console takes them while
`max-radius` is set. A rollback or restore of more than `max-rollback-rows` (100000) log rows is refused with its count
until it is repeated with `#confirm`, since the server thread writes every row; a preview's blocks are sent to its player
a couple of thousand a tick. Clicks, chat and the rest of the text aren't undone. Without `a:` only blocks and
containers are taken: `/co rb u:Steve t:1d` doesn't summon the mobs Steve killed (`a:kill` does).

- **Items stay out unless `#items` is given.** Items a rollback would put back are usually still in someone's
  inventory: a broken chest's contents dropped and were picked up, a mob's equipment dropped when it died, items taken
  from a chest are in the taker's inventory. Writing them back would duplicate them, and the server's item ledger sees
  such items as new, not as copies. So by default a rollback or restore writes blocks and block entities without
  the items in them (a chest comes back empty, with its name and lock; a sign with its text), leaves container rows
  alone (not marked, so a later `#items` run can still take them), summons killed mobs without their equipment, and
  never writes over a block that holds items now (an edit would delete them). It says how many it left out.
  `#items` (node `blocklog.rollback.items`, which no operator level holds: a role of the `permissions` mod grants it,
  or the console runs it) writes them all, and the server log names who ran it: take the items off the griefer first,
  or the server gets copies. The anti-dupe ledger can't tell those items from copies, which is why nobody has the node
  by default.
- **Blocks:** each place goes back to what was there before the oldest change found (a rollback) or to what the newest
  one left (a restore), with its block entity: with `#items`, a broken chest comes back with the items it held.
  The blocks are written in batches of 8 chunks through `edit_blocks`, after their level's tick, as many batches a tick
  as `tick-budget-us` allows; no neighbour is told (as CoreProtect writes them), and the chunks go to the players whole,
  through the anti-xray's obfuscation when it's installed. Chunks that aren't loaded are loaded for their batch under a
  ticket of Block Log's own that is never saved, then let go; one that doesn't load within 10 seconds is left out and
  counted, as is a block in a chunk that is unloaded when its batch is written.
- **Containers:** items put in are taken out again, items taken are put back, through the container's storage. A
  container that holds fewer than the log says (items taken since) or has no room moves what it can: that stack is
  counted as left out, and `/co undo` puts back exactly what moved. Item frames and armor stands are logged as
  container rows, but they have no storage to write into: a rollback always leaves them out and counts them (a known
  limit).
- **Kills:** a killed mob is summoned again from the data it died with (health full); a restore takes it away again.
  Kills logged before this version have no data and stay dead.
- One operation runs at a time. When it ends, its rows are marked rolled back (or not any more), and the caller is told
  how many blocks, items and entities it wrote and how many it left out.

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
log-signs = true
log-items = true            # items players drop and pick up: a lot of rows on a busy server
log-ignitions = true        # fire and TNT players light
log-trades = true           # /trade, when the smp mod is installed
log-deaths = true
log-movement = true         # teleports, portals, respawns
log-explosions = true       # the changes nobody made by hand, by cause
log-fire = true
log-fluids = true
log-pistons = true
log-mob-changes = true      # endermen, ravagers, withers, sheep, villagers farming
log-natural = true          # decay, growth, melting, spreading
log-falling-blocks = true   # sand, gravel and concrete powder landing (#falling_block); off with log-mob-changes too
log-unknown = true          # changes the engine names no cause for (#unknown): on new terrain most of the log
                            # (bubble columns, plants as chunks generate); off, those can't be looked up or rolled back
log-command-changes = true  # /setblock, /fill, /clone, functions, command blocks
log-mod-changes = true      # other mods' writes
default-radius = 10         # a rollback's radius without r: or u:
max-radius = 100            # the largest r:<blocks> a rollback takes (r:#global is for the console); 0 for no limit
max-rollback-rows = 100000  # the most log rows a rollback takes without #confirm; 0 for no limit
tick-budget-us = 5000       # the time a rollback may write each tick (at least one batch); the rest waits a tick
```

`config/blocklog/messages.toml` replaces any line players and staff read, by key, with `&` colour codes and
`{placeholders}`. The keys and their English defaults are in [`src/config.rs`](src/config.rs) (`DEFAULT_MESSAGES`).
An unknown key is refused, and the server says so in its log.

The database is `horizon-mod-data/blocklog/blocklog.db` in the server's folder, in SQLite's WAL mode: copy it with the
server stopped, or with `sqlite3 blocklog.db ".backup copy.db"`.

## Building

`rusqlite` with `bundled` compiles SQLite from its C source, so building needs a C compiler (the same one the launcher
already needs for `ring`). It is the version and feature set `horizon-mod-deps` allows native mods.

This version pins Horizon main commit `f3464f7cd116a414e6f7905c5c05b7dd86594de9` (the permission nodes,
`block_changed_by`, `armor_stand_manipulated` and chunk tickets for rollbacks). Its `sdk-<commit>` release
comes with a Nightly of that commit or a later one, with the pin moved to it.

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
horizon-launcher native-build . --server-output OUT --trust-native-code   # a standalone server engine with the mod
```

## Behaviour notes

- A block change is logged once it is in the world, so a placement another mod cancels isn't logged.
- Container changes are counted between the menu's opening and its closing: two players in one chest at once may be
  credited with each other's changes.
- Item frames, paintings and armor stands' items are logged but not rolled back.
- Block Log runs on dedicated servers only; in single player and on LAN it declares its commands and does nothing.
