# Punishments

Punishments is a native mod for Horizon dedicated servers: LiteBans- and AdvancedBan-style bans, temporary bans,
address bans, mutes, warnings and kicks, each with a sequential ID, a history per player, templates with escalating
ladders (`/punish`), time caps and rank protection. It replaces the mutes and `/tempban` the engine used to have, and
imports their data at its first start.

Dedicated servers only. On a LAN or in single player the mod does nothing (vanilla's commands stay).

## Commands

Every command has its own permission node (see below); each defaults to operator level 3, `/punishments purge` to 4.
A standalone `-s` word anywhere in a line keeps the punishment among staff (it needs `punishments.silent`; `-S` is
an ordinary reason word). Reasons are shown as typed: `&` colour codes and `{...}` in them are not interpreted. A duration is written like
`30s`, `10m`, `2h`, `7d`, `2w`, `1mo`, `1y` or `1d12h`.

| Command | What it does |
|---|---|
| `/ban <player> [duration] [reason]` | Bans a player, online or not; a first reason word that reads as a duration makes it temporary, as on LiteBans |
| `/tempban <player> <duration> [reason]` | A temporary ban |
| `/ban-ip <address\|player> [duration] [reason]` | Bans an address, or the address a player last joined from; every player on it is kicked |
| `/unban <player> [reason]`, `/pardon <player>` | Lifts a ban |
| `/pardon-ip <address>` | Lifts an address ban |
| `/banlist [players\|ips]` | The bans in force, with their IDs and the time left |
| `/mute <player> [duration] [reason]`, `/tempmute <player> <duration> [reason]` | Mutes a player |
| `/unmute <player> [reason]` | Lifts a mute |
| `/mutelist` | The mutes in force |
| `/warn <player> [reason]` | A warning, kept in the history |
| `/kick <player> [reason]` | Kicks an online player |
| `/history <player> [page]` | Every punishment of a player, newest first, with IDs, who, when, how long and whether it still holds |
| `/punish <player> [template]` | A chest menu of the templates (or, with a template, applies it); the console gets the list |
| `/punishments purge <player>` | Removes a player's whole history (Owner) |

The mod takes over vanilla's `kick`, `ban`, `ban-ip`, `pardon`, `pardon-ip` and `banlist`, in game and at the
console, and keeps their argument order (`/ban <player> [reason]`). Entity selectors (`@a`) aren't accepted:
name the player. Bans are written to vanilla's `banned-players.json` and `banned-ips.json`, so the server's own login
check holds them, and taking the mod out leaves them in force.

## The ban screen

A banned player who tries to join sees the ban's ID, its reason, the time left and an appeal line, by default "Appeal
on Discord with `/appeal`, or at playhorizon.dev/hub/appeal" (`appeal` in `punishments.toml`). A ban is written to
vanilla's list before anything else, so a player banned while online is disconnected with the server's own ban line
(the engine's kick goes first) and sees this screen when they try to join again. A ban, mute, unmute or purge that
can't be saved in the mod's file isn't made; a ban already in vanilla's list whose history can't be saved is told.

## Mutes

A muted player's chat lines are not sent, and the commands in `muted-commands` (default `msg`, `tell`, `w`, `me`,
`teammsg`, `tm`, `say`, and the SMP's `pc`, team chat `tc` and `team chat`) are refused; they are told how long the mute has left. A mute ends on time by itself.

Limits: a mute stops chat and the commands listed, by the command's first word (or first words: `team chat`
stops `/team chat ...` but not `/team invite`). It does not reach a command run
through another (`/execute run say ...`, `/execute run msg ...`), commands that talk without being on the list
(`/tellraw`, aliases such as `/r` or `/reply`), or anything a datapack function or another mod sends in a player's
name. Add the commands you want stopped to `muted-commands`; wrappers such as `execute` are best kept for staff
only with permissions.

## Templates and ladders

`config/punishments/punishments.toml` (written with the defaults at the first start) holds templates such as `spam`:
a reason, an icon for the menu and a ladder of steps. A player's first punishment from a template takes the first step
(`spam`: a 10-minute mute), the next one the second (1 hour), and so on; past the end the last step repeats. Each
step still needs the node of what it does (`punishments.mute` for a mute step).

## Permission nodes

| Node | Default | Gates |
|---|---|---|
| `punishments.warn` | level 3 | `/warn` |
| `punishments.mute` | level 3 | `/mute`, `/tempmute` |
| `punishments.unmute` | level 3 | `/unmute` |
| `punishments.mutelist` | level 3 | `/mutelist` |
| `punishments.kick` | level 3 | `/kick` |
| `punishments.ban` | level 3 | `/ban`, `/tempban` |
| `punishments.ban.ip` | level 3 | `/ban-ip` |
| `punishments.unban` | level 3 | `/unban`, `/pardon` |
| `punishments.unban.ip` | level 3 | `/pardon-ip` |
| `punishments.banlist` | level 3 | `/banlist` |
| `punishments.history` | level 3 | `/history` |
| `punishments.punish` | level 3 | `/punish` |
| `punishments.notify` | level 3 | sees every punishment with its ID, silent ones too |
| `punishments.silent` | level 3 | `-s` |
| `punishments.max-ban` | -1 | the longest ban in seconds; -1 for no cap; a permanent ban needs -1 |
| `punishments.max-mute` | -1 | the longest mute in seconds; -1 for no cap |
| `punishments.purge` | level 4 | `/punishments purge` |

With the `permissions` mod, roles grant these (for example a Helper's `punishments.max-mute` of 3600). Without it,
operator levels decide. A cap the permission handler can't answer refuses the ban or mute: it never reads as no
cap.

## Rank protection

A player can punish only someone whose rank is strictly below their own. With the `permissions` mod the rank is
`permissions.weight`: the highest weight of the player's roles, or, with no role, their operator level x 10.
Without it, the rank is the operator level. Equal ranks are refused, two players of rank 0 included, and so is a rank
the permission handler can't answer. The console, command blocks and level-4 operators are never limited. A function
(`/function`, a data pack's function) has no rank and no cap: the engine tells a mod the function, not the player it
may run for, so it punishes and lifts nobody. Nobody punishes themselves.

Lifting a ban or mute (`/unban`, `/unmute`) has the same rule, against the rank of the player it was made on. An
address ban or its lifting (`/ban-ip`, `/pardon-ip`) is checked against every player the mod knows on that address:
those online from it, those who last logged in from it and those punished on it. If any of them ranks equal to or
above you, it is refused. While `punishments.json` doesn't load, the players known on an address are only those of the
last copy that did (or none), so address bans and their lifting are refused to everyone but the console, command
blocks and level-4 operators until it is fixed.

## Announcements

Without `-s`, every player hears "Bob was banned for 1d by Alice: griefing" (turn it off with `broadcast = false`).
Holders of `punishments.notify` hear it with the ID instead, and also hear silent ones, marked `[Silent]`.

## Files

- `horizon-mod-data/punishments/punishments.json`: every punishment, the next ID, and each player's last name and
  address (for `/ban-ip <player>` and offline lookups). A file fails to load when it isn't valid JSON or when a
  ban or mute in it that wasn't lifted names no readable player (or address, for an address ban). A file that fails to
  load is never written over: a copy is kept beside it as `punishments.json.broken-<n>` (one per distinct content,
  at most 16: past that no new copy is made, the file itself is still left as it is, and the log says so; remove
  copies you no longer need to make room), it is logged, and until it is fixed and the server restarted no
  mute or warning is made or lifted, and `/history`, `/punish` and purges are refused (the actor is told why, and
  holders of `punishments.notify` are warned when they join and when someone tries). Kicks, bans, address bans and
  their lifting still reach the engine, so staff can act; they aren't recorded in the history, and the actor is told
  so. The same holds for a kick or ban whose record can't be written. Meanwhile the mutes of
  `punishments.json.last-good`, the copy made at the last start the file loaded, are enforced; changes made since that
  start are missing from it. With no such copy, mutes aren't enforced. A missing `punishments.json` beside a
  `punishments.json.last-good` counts as a file that didn't load (it was there before); only a start with neither file
  is a first start. To recover, fix `punishments.json` by hand (or replace it with `punishments.json.last-good` or a
  `broken-<n>` copy you repaired) and restart. To start afresh, remove both.
- `config/punishments/punishments.toml`: the settings and templates.
- `config/punishments/messages.toml`: any line, by key, overrides the English default (see `src/messages.rs`).

## Moving from the engine's mutes and `/tempban`

At the first start the mod imports the temporary bans still running from `banned-players.json` (the old `/tempban`'s),
each with an ID, and at each start while `chat-filter-mutes.json` is there, the mutes in it still running. Once every
mute that may still run was read and the import saved, the file is moved to `chat-filter-mutes.json.imported` and the
engine's startup warning about it stops. A file that doesn't read, or a mute in it that doesn't, is told in the log and
leaves the file in place: fix it and restart, and it is imported then. Each old mute is imported once, however many
starts see it.

Only those get a record and an ID. Permanent player bans and every address ban (timed ones included) already in the
ban lists stay in force, show in the ban lists and can be lifted, but have no history record or ID; bans that had
already ended aren't imported. The log says so at the import. Vanilla's ban lists stay what is enforced.

## Licence

LGPL-3.0-or-later (`LICENSE`, with the GPL-3.0 it builds on in `COPYING`): it carries code ported from the Horizon
engine's former `tempban.rs` and mutes.
