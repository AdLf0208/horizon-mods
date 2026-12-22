# Staff Tools

Staff Tools is a native mod for Horizon dedicated servers: what a staff team does day to day. It works on its own
with operator levels, and with a permission handler such as `permissions` when one is installed.

## Commands

| Command | Node | Without a handler | What it does |
|---|---|---|---|
| `/vanish`, `/vanish list` | `staff-tools.vanish` | op 3 | out of the Tab list and the world for everyone without `staff-tools.vanish.see` (op 3); lasts over a rejoin and a restart |
| `/invsee <player>` | `staff-tools.invsee` | op 3 | their inventory in a chest menu, online or off; click to take or put a stack |
| `/endersee <player>` | `staff-tools.endersee` | op 3 | the same for their ender chest |
| `/invrestore <player> list`, `/invrestore <player> history`, `/invrestore <player> [index] [force]` | `staff-tools.invrestore` | op 3 | list, restore, or review who restored a player's pre-death inventory, armor, offhand, and XP (last 10 deaths saved automatically) |
| `/report <player> <reason>` | `staff-tools.report` | everyone | tells the staff |
| `/reports [page]`, `/reports menu` | `staff-tools.reports` | op 3 | the reports, newest first; holders are told of new ones |
| `/staff lastpos <player>` | `staff-tools.lastpos` | op 3 | where they left; click to go there |
| `/freeze <player>`, `/freeze list`, `/unfreeze <player>` | `staff-tools.freeze` | op 3 | see below |
| `/sc <message>`, `/sc` | `staff-tools.chat` | op 3 | staff chat: one line, or everything you say until `/sc` again |
| `/socialspy` | `staff-tools.socialspy` | op 3 | shows you others' `/msg`, `/tell` and `/w`, and the SMP's `/pc` proximity chat, as typed (also what `/smp off chat` or a later mod stops) |
| `/staffmode` | `staff-tools.mode` | op 3 | see below |
| `/staff log [player] [page]` | `staff-tools.log` | op 3 | what staff did, to whom and when |
| `/staff purge <player>` | `staff-tools.purge` | op 4 | see below |
| `/hotchunks [filter]`, `/staff lag [chunks [filter]]` | `staff-tools.lag` | op 3 | TPS/MSPT and top loaded chunks by entities (`all`, `items`, `xp`, `mobs`, `passive`, `hostile`, `vehicles`) or block entities (`blocks`, `hoppers`), with nearest player and click-to-teleport |
| `/staff lag profile [seconds]`, `/staff lag report`, `/staff lag stop` | `staff-tools.lag` | op 3 | timed chunk/mob/mod profiler (1–60 s, default 5 s) with per-chunk block-entity ms/t and click-to-teleport |

Social spy shows what a player typed, even when another mod (a mute) then refuses it.

**Dedicated server console & RCON.** Non-interactive inspection and admin commands (`/reports [page]`, `/vanish list`, `/freeze`, `/unfreeze`, `/freeze list`, `/sc <message>`, `/staff lastpos <player>`, `/staff log [player] [page]`, `/staff purge <player>`) work directly from the console or RCON with command feedback; player-only toggles and menus answer `Only a player can do this.` cleanly.

**Rank protection.** You can freeze, unfreeze, invsee, endersee or purge only a player whose rank is strictly below
yours. With the `permissions` mod, the rank is `permissions.weight`: the highest weight of the player's roles, or,
with no role, their operator level x 10. Without it, the rank is the operator level. The console, level-3+ non-player
sources (such as elevated functions/command blocks) and level-4 operators pass.

## Freeze

A frozen player can look around and fall, and nothing else: no walking or jumping, no breaking, placing, using or
attacking, no clicking in their inventory or containers, no picking up, and no commands but the allowed ones
(`/msg`, `/tell`, `/w`, `/r`, `/reply`, `/teammsg`, `/tm`, `/report`). What they press the drop key on drops as
usual. The mod never changes their inventory. They take no damage while frozen (`/kill` and the void still apply). The freeze
holds over leaving, rejoining and restarts until `/unfreeze`, and an offline player can be frozen.

## Staff mode

`/staffmode` saves your inventory to disk and gives you the kit: vanish toggle, freeze (right-click a player),
inventory (right-click a player; aimed by where you look, within 5 blocks, since the game doesn't tell mods of a click on a player) and random teleport. While in it you have night vision (full brightness, without particles or an icon), you can fly, and you can't build, use entities, attack,
pick up or move items, and you take no damage. Right-clicking a chest or other container shows what is in it
without opening it (no lid, no sound), as a menu you can't take from; doors, buttons and levers still work. A kit item you drop vanishes and comes back to its slot. It also vanishes you (`[staff_mode] vanish`).

`/staffmode` again gives your inventory back. So does leaving the server. After a crash it comes back at your next
join. If the server's own save of you turns out to be from before you entered, that save is kept as it is (it
matches the world, which rolled back too) and the mod's copy is set aside as
`staffmode/<uuid>.<time>.bak`. Items something else gave you while in staff mode stay yours.

Leaving the server doesn't end a vanish: only `/vanish` and `/staffmode` do. A vanished player's chat reaches the
players who can't see them as an unsigned line (a signed one fails validation for a player who doesn't know the
sender), and a container they right-click is shown the same silent way.

## Known limit

A vanish is applied to a player once they have joined, so after a **server restart** a vanished player's first join
is announced. Rejoins while the server runs stay quiet.

`/unfreeze` takes the player's name, their UUID, or the name they were frozen under, so a player who renamed while
frozen can still be let go. `/freeze list` shows who is frozen.

## Purge

`/staff purge <player>` removes this mod's `staff.log` lines, reports, last position, and any opt-in `whispers.log` lines about them (the purge
itself is then logged). It then runs each command in `[purge] commands` whose root has a `purge` usage on this
server, and shows what each answered. The defaults are `punishments purge {player}`, `co purge user:{player}` and
`alts purge {player}`. Block Log's `/co purge` deletes by age only today and refuses a player, so its line fails
and says so.

## Files

In `horizon-mod-data/staff_tools/`: `staff.log` and `reports.log` (a JSON object a line), `vanish.json`,
`frozen.json`, `last_positions.json`, `toggles.json` (social spy and staff chat), `staffmode/`, `deaths/`, and (only when `[socialspy] log_whispers = true`) `whispers.log` (structured JSONL of `/msg`, `/tell`, `/w` with timestamp, UTC time, sender, recipient and message — no player IPs — kept owner-only `0600` on Unix and rotated at 8 MiB to `whispers.log.1`).

**A damaged `frozen.json` or `vanish.json`** is never replaced by an empty file and nobody is freed or revealed by
it: the mod moves it to `frozen.json.broken` (`.broken.2`, ... if that exists; a damaged copy is never overwritten),
writes a new file with every UUID it could still read from the damaged one (named `?` until they act again), and
prints a `[staff-tools] !!` line to the server log. Check the two files and fix the new one by hand if the
salvage is wrong. A file that can't be read at all (permissions) turns the feature off and is left alone.

**Log size.** `staff.log` and `reports.log` move to `staff.log.1` and `reports.log.1` (replacing the older one) at
8 MiB, so each is at most about 16 MiB with its rotated file. `/staff log` reads the newest 2 MiB and `/reports`
the newest 100 reports, whatever the file size. `/staff purge` cleans both files.

## Coming from the SMP

At its first start the mod copies `vanish.json`, `reports.log` and `last_positions.json` from
`<world>/horizon-smp/`, and adds the SMP's `staff.log` (the `/invsee` and `/endersee` summaries) to its own `staff.log`
as `smp-staff` entries ahead of its own lines, with the SMP's time stamp. It leaves the SMP's files where they are. `/smpadmin lastpos` is `/staff lastpos` here.
SMP's `reports` settings in its `config.json` are not read: set them below.

SMP versions that still have `/vanish`, `/invsee`, `/endersee`, `/report` and `/reports` register the same names.
Run this mod with an SMP version that has dropped them.

## Settings

`config/staff_tools/staff_tools.toml`, every key optional:

```toml
[freeze]
allowed_commands = ["msg", "tell", "w", "r", "reply", "teammsg", "tm", "report"]
invulnerable = true

[staff_mode]
vanish = true

[reports]
enabled = true
cooldown_seconds = 120
max_reason = 200
max_per_hour = 60          # reports the whole server takes an hour, all players together; 0 is no limit

[purge]
commands = ["punishments purge {player}", "co purge user:{player}", "alts purge {player}"]

[socialspy]
log_whispers = false       # opt-in: append /msg, /tell, /w lines to whispers.log (0600, JSONL, no IPs)
```

`config/staff_tools/messages.toml` replaces any line, with `&` colour codes and `{name}` placeholders, for
example `vanish-on = "&bPoof."`. The keys are in [`src/messages.rs`](src/messages.rs).
