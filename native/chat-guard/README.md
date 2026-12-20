# Chat Guard

A native mod for Horizon dedicated servers that moderates what players write. Vanilla 26.3 clients join without
installing anything. It takes over from Horizon's built-in chat filter, which
[horizon-rust/horizon#21257](https://github.com/horizon-rust/horizon/pull/21257) removes: the same word list,
matcher and escalation, and checks the old filter did not have.

Mutes and bans are the `punishments` mod's: when it is installed, an escalation runs its
`/tempmute` and `/tempban` as the console, so they are in its history, `/mutelist`, `/banlist` and ban screen, and
`/unmute` and `/unban` lift them. Without it the server's own temporary ban (`banned-players.json`) stands in for a
temporary ban, and a mute step does nothing (the server has no mutes of its own any more; the hit is still refused,
logged and alerted).

It is on as soon as it is installed. `config/chat_guard.toml` changes or turns off anything
([examples/chat_guard.toml.example](examples/chat_guard.toml.example) shows every setting at its default).

## What it checks

| Check | Where | What happens |
|---|---|---|
| Slurs (built-in list) and your `block` lists | chat, message commands, signs, books and their titles, anvil names, player names | refused; a hit (not for anvil names and player names) |
| Your `censor` lists | chat and signs | sent with `***`; refused where the text can't be changed |
| Your `alert` lists | everything but anvil names | sent; staff are told, with the text, and it is logged |
| Rate | chat and message commands | a token bucket (5 at once, refilled over 5 s); a hit |
| Repeats | chat and message commands | alike the player's own last lines (trigram similarity), or the same line from 4 players; a hit |
| Advertising | chat, message commands, signs, books | IPs and domains, also `(dot)`, `[.]`, spaced dots and full-width characters; `ads.allow` passes; a hit |
| Capitals, held-down characters | chat | sent in lower case, or cut short |
| Zalgo, direction overrides, private-use characters | chat and signs (stripped), message commands (refused) | |
| Newcomers | chat and message commands for 3 s; any address for 60 s | refused |

The message commands are `/msg`, `/tell`, `/w`, `/me`, `/say`, `/teammsg`, `/tm` and the SMP's proximity chat `/pc` (`commands.messages` changes the
list). Whoever holds `chat-guard.bypass` skips every check but the words (see Permissions).

## Hits

Each kind of hit has its own level, which falls back to nothing once `window_minutes` pass without a hit. A mute
is asked of the punishments mod but can't be confirmed (the mod API has no way yet for one mod to ask another), so
it is logged as `mute unconfirmed`, the player still reads the refusal line, and their hits keep counting as if they
weren't muted: if the mute didn't take, the next hits ask again and climb the ladder. The window still runs from the
end of the requested mute, so a hit soon after a mute that held still counts. A mute nothing could take (no
punishments mod, or a name that can't go into a command) is logged as `mute failed`, with the reason on the console,
and the window runs from the hit. Lifting a mute early (`/unmute`) doesn't reset the ladder: the hits still count
until the window passes without one. The punishments are announced to
staff only (`-s`: holders of `punishments.notify` read them), and the muted or banned player is told by the
punishments mod.

| `[punish.*]` | Window | Warning from | Mute | Temporary ban | Staff alert from |
|---|---|---|---|---|---|
| `words` | 10 min | 1st hit | 2nd hit, 10 min | 3rd hit, 24 h | 2nd hit |
| `spam` | 2 min | 2nd | 5th, 5 min | never | 5th |
| `ads` | 10 min | 1st | 3rd, 30 min | never | 1st |

`kick` is a further threshold, off by default. The `words` defaults are the old filter's.

## Commands

- `/slowmode <seconds>` (0: off), `/chatlock` (locks or opens chat), `/clearchat`, `/chatguard reload`: each behind
  its own node (below).
- Everyone: `/chatguard` or `/chatguard help` shows available commands. Use `/ignore <player>`, `/unignore <player>`, and `/ignore` or `/chatguard ignores` to list ignored players.

An ignored player's chat, `/say` and `/me` are not sent to who ignores them, and their `/msg` to them is refused.
Slow mode counts from a player's last message, also one sent before it was turned on. Slow mode and the lock are not
kept over a restart.

## Permissions

Each is a Boolean node. Without the `permissions` mod an operator holds it from the level in the table; with it (or
any permission handler) a role can grant it to anyone, whatever their operator level.

| Node | Default level | Gates |
|---|---|---|
| `chat-guard.bypass` | `staff.bypass_level` of the config (2) | every check but the words: rate, repeats, advertising, capitals, newcomers, slow mode, the chat lock; also `/ignore` doesn't hide a bypasser |
| `chat-guard.alerts` | 3 | the `[Chat Guard]` alerts |
| `chat-guard.slowmode` | 3 | `/slowmode` |
| `chat-guard.chatlock` | 3 | `/chatlock` |
| `chat-guard.clearchat` | 3 | `/clearchat` |
| `chat-guard.reload` | 3 | `/chatguard reload` |

Each command is registered at the operator level of its node's default, as the built-in handler needs. The server
asks for the nodes' defaults before the mod can read its config through the host, so `staff.bypass_level` is read
from `config/chat_guard.toml` as the server starts: change it and restart (a reload says so).
`staff.alert_level` is gone: `chat-guard.alerts` replaces it.

## Files

- `config/chat_guard.toml`: settings. Your own word lists are paths relative to the server folder, in the format
  the top of [src/rules/slurs.rs](src/rules/slurs.rs) explains.
- `logs/chat-guard.log`: one line per refused text (and per `alert` match), with its wording, for operators:
  `2026-12-02T18:05:39Z <name> <uuid> chat slur hit 2 mute attempted: <text>`. An anvil name typed over writes one line. At 8 MiB the log moves to `chat-guard.log.1` (replacing the older one) and a new one starts.
  A hit that leads to a ban, kick or mute logs what was attempted with the refusal, then a second line with what
  came of it: `ban verified` or `ban failed`, `kicked` or `kick failed`, `mute unconfirmed` or `mute failed`.
  Staff alerts say the same. The console names who was muted, kicked or banned, never the text.
- `horizon-mod-data/chat_guard/ignores.json`: the ignore lists. One that doesn't read (a UUID that isn't one
  included) is left as it is and logged; until it is fixed and the server restarted nobody's ignores apply and
  `/ignore` changes nothing, so it is never written over.
- Mutes and bans are the punishments mod's (its ID, history and `/mutelist`), reasoned "... (Chat Guard)". Without it
  a ban is in `banned-players.json` with `chat_guard` as who. A ban is verified when the server's live ban list holds
  it, asked of the server right after the command (not read from disk), whatever the command answered; else the
  server's own temporary ban is made and checked the same way. A mute is never verified (see Hits).

A file the mod refuses at start is logged and the defaults apply, so a typo does not leave the server unfiltered;
a refused `/chatguard reload` keeps the running settings. A list it can't read turns the built-in one on.

## Moving from `[chat_filter]`

Keep the old section of `server.toml`: the engine still reads its word list for mods that ask `text_allowed`, and
Chat Guard carries its settings at each start and reload, so an upgraded server keeps its policy. Each setting there
that `config/chat_guard.toml` doesn't set itself applies, and the console says which: `enabled` is `enabled` (so an
old `enabled = false`, even one set only to silence the engine's warning about the section, turns Chat Guard off: set
`enabled = true` in `chat_guard.toml` to keep it on);
`mute_after`, `tempban_after`, `window_minutes`, `mute_minutes` and `tempban_hours` are `[punish.words]`' `mute`,
`ban`, `window_minutes`, `mute_minutes` and `ban_hours` (a `[punish.words]` in `chat_guard.toml` is a whole ladder and
wins); a `words_file` is a `block` list with `words.default_list = false` (unless `chat_guard.toml` sets `[words]`'
`lists` or `default_list`); `log` is `log` (empty: no log). To change one, set it in `chat_guard.toml`. A section that
can't be carried is logged and `chat_guard.toml` alone applies. The punishments mod imports the old filter's running
mutes and temporary bans; without it a mute can't be made.

Differences from the old filter: book pages are checked too, not only titles; player names are checked; there is no
`chat_filtered` event in horizon-server's event stream.

## Limits

- Dedicated servers only. LAN worlds and single player are not moderated, as before.
- Anvil names are checked as they are typed: the server gives no result for a refused one. A vanilla client may
  still show its own predicted result in the slot; it can't be taken.
- `/teammsg` is checked, but `/ignore` does not hide it: the server asks mods about each receiver for public chat
  only. A `/msg` to a selector, a UUID or a nickname is refused while anyone online ignores the sender, since it
  could reach them.
- Only the message of the commands in `commands.messages` is checked. An operator's `/execute ... run say`, and
  `/kick` or `/ban` reasons, are not (a mute still refuses them).
- Censor lists don't apply to player names, which can't be rewritten: use a `block` list for names.
- A word or address split across book pages is not seen. On a sign it is, when the lines read as separate words.
- The address check looks for the endings in `ads.tlds`; endings that are also English words are left out. It will
  sometimes read an innocent `word . net` as an address.
- Hit levels are kept in memory: a restart forgets them (mutes and bans stay).
- A player's name must be letters, digits, `_` or `.` to be sent to the punishments mod's commands; any other name
  gets the server's own ban and no mute.
- Chat Guard hears a chat line after the punishments mod (it listens at a low priority), so a muted player's
  lines are never counted as hits; a sign or a book from a muted player still is.

## Licence

LGPL-3.0-or-later ([LICENSE](LICENSE), with the [GPL-3.0](COPYING.GPL-3.0) it builds on). `src/rules/words.rs`,
`src/rules/normalize.rs`, their tests, the line format in `src/log.rs` and the list in `src/rules/slurs.rs` are ported from Horizon's
`horizon-chat-filter`, Copyright (C) the Horizon contributors, LGPL-3.0-or-later.

The list holds slurs. They are written there only so that they can be recognised.

## Build

The mod needs a Horizon build with the `player_edit_book_text` hook, `PlayerRef::ban_until`, the permission nodes
(horizon-rust/horizon#17831 and its follow-ups) and no engine mutes. The commit it targets is `[native] horizon` in
`horizon-mod.toml`: the staff suite's local merge of those branches, which has no signed SDK yet.

For plain Cargo, the SDK API sources under `.horizon/sdk/api/` can be a worktree of a Horizon checkout:

```sh
git -C /path/to/horizon worktree add --detach "$PWD/.horizon/sdk/api" <the pinned commit>
cargo test
cargo clippy --all-targets -- -D warnings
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
HORIZON_LAUNCHER_DEVELOPER_SDK=SDK horizon-launcher native-build /path/to/chat-guard \
    --server-output OUT --version developer-... --trust-native-code
```

`native-build` works from a copy of this folder with the game's own `Cargo.lock`, extended by
`cargo metadata --offline`, when the checked-in lock doesn't match the engine's dependencies.

Then point the server at `OUT/horizon-engine` (`horizon-server config set engine.path=...`) and start it.

## Verify

`tests/dedicated.py` starts the exported engine as a dedicated server in a fresh folder (offline mode, a flat world,
`permission-handler=permissions`) and drives it with bare protocol clients. The export holds chat-guard, `permissions`
and `punishments`; a second export (or the same one with an environment variable that leaves the mod out) is the
server without `punishments`:

```sh
python3 tests/dedicated.py --engine /path/to/horizon --binary OUT/horizon-engine \
    --resources /path/to/horizon-client/26.3 --out "$(mktemp -d)" \
    --binary-without-punishments OUT2/horizon-engine
```

## Tried on a server

Engine `0fe0c29d9d` (the staff suite's local merge of the permission nodes, the E2 hooks and the removal of the
engine's mutes), one Linux machine over loopback, an offline-mode flat world, `permissions` and `punishments`
installed, no config file until the reload step. `tests/dedicated.py` passed:

| What | Result |
|---|---|
| A name holding a slur | refused at login |
| A slur in chat, then in `/msg` | neither reaches anyone; a warning, then a 10 minute mute that is `punishments`' (#1, `/mutelist`, by Server, "Slurs aren't allowed here (Chat Guard)"), with its one notice; holders of `chat-guard.alerts` (a role, level 4) read the alert, a level 2 operator does not |
| A muted player's chat and `/msg` | dropped by `punishments` before Chat Guard hears them: no further hit in the log |
| 12 chat lines at once | 5 sent, the rest refused; muted 5 minutes for spamming from inside `server_chat` (#2) |
| A slur on a sign, in a book, on a sign again | sign and book unchanged; warned, muted, then banned for a day through `/tempban` (#4 in `/history`, the ban screen, `banned-players.json`) |
| A slur typed into an anvil | no result, nothing to take, one log line, no hit |
| An address, a `censor` list after `/chatguard reload`, `/ignore`, `/chatlock`, `/slowmode`, `/clearchat` | as above |
| 12 lines paced under the rate limit: a role with `chat-guard.bypass`, a level 2 operator, a player with neither | all 12 for the first two, 8 for the third |
| A role without `chat-guard.slowmode`/`chatlock`/`clearchat`/`reload` | the commands do nothing; after `perm user ... permission set chat-guard.slowmode` `/slowmode` works, and the role's bypass holds under it |
| `staff.bypass_level = 1` set, then `/chatguard reload` | says it takes effect at the next start; after the restart a level 1 operator bypasses |
| A restart | both mutes still listed and enforced (`punishments`' store); `/unmute` lifts |
| The same server without `punishments` | a slur: warning, the 2nd hit is refused and mutes nobody (there is no mute), the 3rd is the server's own temporary ban (`banned-players.json`, source `chat_guard`) |

Not tried: a Mojang (Java) client, online mode (signed chat), a server behind a proxy, many players, Windows or
macOS.
