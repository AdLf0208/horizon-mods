# Alts

Alts is a native mod for Horizon dedicated servers: it keeps the addresses each player logs in from, lists the accounts
that share them, and tells staff when an alt of a banned player joins.

Dedicated servers only. On a LAN or in single player the mod records nothing.

## Commands

| Command | What it does |
|---|---|
| `/alts <player> [page]` | The accounts that used an address this player used, banned ones marked and listed first |
| `/iphistory <player> [page]` | The player's addresses, when each was first and last used, and who else used it |
| `/alts purge <player>` | Removes a player's address history (Owner; rank protection applies below level 4). staff-tools' `/staff purge` runs it |

Players are named, online or not. Entity selectors (`@a`) aren't accepted.

Only holders of `alts.ip` see addresses. Everyone else reads who "shares an address with" whom, never the address
itself. The console sees addresses; command blocks and functions never do.

Two accounts are listed together only when they used the same address. An address an alt used elsewhere does not tie
further accounts in.

## The join alert

Holders of `alts.notify` hear when a player joins who

- shares an address with an account on `banned-players.json`, or
- has used an address on `banned-ips.json`.

The server log gets the same line, without addresses.

## Permission nodes

| Node | Default | Gates |
|---|---|---|
| `alts.lookup` | level 3 | `/alts`, `/iphistory` |
| `alts.ip` | level 3 | seeing addresses |
| `alts.notify` | level 3 | the join alert |
| `alts.purge` | level 4 | `/alts purge` |

With the `permissions` mod, roles grant these. Without it, operator levels decide.

## What is kept, and for how long

An address is removed once the player hasn't used it for `retention-days` (default 90), at the server's start and then
hourly. Lookups leave an address out from the moment it is that old.

- `config/alts/alts.toml`: `retention-days`; 0 keeps addresses for good. While the file doesn't read, nothing is removed.
  `max-alts-per-address` (default 50) bounds the accounts examined per lookup or login, the most recently seen first, so a
  carrier or VPN address with thousands of accounts stays cheap. `max-accounts` (default 100000) bounds the player files:
  past it the least recently seen are removed, with a log line. 0 turns either limit off.
- `config/alts/messages.toml`: any line, by key, overrides the English default (see `src/messages.rs`).
- `horizon-mod-data/alts/players/<uuid>.json`: one file per player, with their last name and their addresses, in plain
  text. On Linux and macOS the folder is the server user's alone (0700) and each file 0600. Back-ups of the server
  folder carry these files too: keep them as private as the server.

A file per player means a login rewrites only that player's few hundred bytes and a purge deletes one file, and the mod
needs no bundled database. Everything is read at start and indexed by address in memory.

## Limits

- Only logins since the mod was installed are known, so an account banned before then has no addresses to match until
  it joins again.
- A login the server refuses is not recorded.
- Behind a proxy, set up Velocity forwarding: otherwise every player has the proxy's address and counts as an alt of
  every other.
- Players behind one household, school or carrier address share it. A match is a lead, not a proof.

## Licence

MIT (`LICENSE`).
