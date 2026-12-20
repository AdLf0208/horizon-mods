# Permissions

Permissions is a native mod for Horizon dedicated servers: a LuckPerms-style permission handler for the permission
nodes the engine and other mods declare. It gives roles (LuckPerms' groups) with weights and inheritance, tracks to
promote and demote along, wildcards, negated nodes, temporary roles and nodes, prefixes, suffixes and values such as
`punishments.max-ban`, with `/perm` commands shaped like LuckPerms' `/lp` and chest menus.

## Turning it on

Install the mod, then select it in `server.properties` (or under `[properties]` in Horizon's `server.toml`):

```properties
permission-handler=permissions
```

Without that line the mod keeps its roles but the server's built-in handler answers, from operator levels only;
`/perm info` and the server log say so. The first start writes the default roles to
`horizon-mod-data/permissions/permissions.toml`.

## How a player's answer is worked out

- **A Boolean node is granted when a role or the player's own nodes grant it, or when the player's operator level
  meets the node's default level.** Operator levels stay exactly vanilla's; a role never takes away what an operator
  level grants, so a negated node only removes what roles gave. A node whose default is "nobody" (such as
  `anti-xray.bypass` by default) is granted by roles alone. Offline players answer too: their file is read by UUID,
  and their operator level comes from `ops.json`.
- Among the nodes that match, the most specific wins: the node itself, then the longest `a.b.*`, then `*`.
  Wildcards match whole segments (`smp.*` matches `smp.eco` and `smp.admin.claims`, not `smp` or `smpx.eco`).
- At the same specificity the player's own nodes beat their roles', a higher-weight role beats a lower one (at equal
  weight, a role beats the roles it inherits); a negation (`-node`) beats a grant that ties with it.
- A value (an integer, a string or a text) is the player's own, else the one of the highest-weight role that sets
  it, else the node's default. `permissions.weight` is the player's weight ([Rank protection](#rank-protection));
  `permissions.prefix` and `permissions.suffix` are the prefix and suffix below.
- A temporary role or node stops counting the second it expires, online or not; online players get their command
  tree and Tab name again at that moment.
- A role named `default`, when you make one, is everyone's without being given (as LuckPerms' `default` group).
- No contexts (per world or per server): every node applies everywhere.
- A policy that doesn't load answers no query: while `permissions.toml` doesn't parse, every permission query fails
  (the engine refuses what it gates, never grants), and while a player's own file doesn't parse, that player's
  queries fail. A value that is set but isn't of the node's type fails its query too; a node's default applies only
  when nothing sets it. Fix the file and run `/perm reload` from the console.

## Rank protection

A player given a role (a temporary one while it lasts) weighs the highest of their roles' weights. A player given
none weighs their operator level x 10: a plain player 0, op 1 10, up to op 4 40. The `default` role, which is
everyone's, doesn't count as a role given to them.

You may change a player only when your weight is strictly above theirs, online or offline, and change, give or
inherit a role only when its weight is strictly below yours (to give or inherit a role, or put it on a track, the
weight of every role it inherits must be below yours too); nobody sets a weight at or above their own. A player
can't change their own roles either. The console, command blocks and level-4 operators are not limited. A function
(`/function`, a data pack's tick or load function) outranks nobody, whoever runs it: the engine tells a mod the
function, not the player it may run for, so it changes no player or role and gives nothing on. Other mods compare
`permissions.weight` the same way (they read it through the engine's permission query).

You may give a node (to a player or a role, by command or in a menu) only when you hold it yourself, and a wildcard
only when you hold that very wildcard (`*` covers `smp.*`, but `smp.eco` doesn't give `smp.*`). A level-0 or level-3
operator holds the nodes whose default level they meet, never a wildcard. The console, command blocks and level-4
operators may give anything, a function nothing. Giving a role (to a player, as a parent, or by promoting onto it)
gives on every node it and the roles it inherits grant, so you must be able to grant each of them. Negating a node, and removing one, need only the rank. A temporary role or node lasts
100 years at most.

Typed values (`meta`, such as `punishments.max-ban`) are authority too, with no Boolean to hold, so one node,
`permissions.meta` (level 4 by default), stands for all of them. You need it to `meta set` or `meta unset` a value on a
player or a role, and to give a role on (to a player, as a parent, or by promoting or demoting onto it) when it or a
role it inherits sets any value, whether or not that value would change what the player ends up with. The console,
command blocks and level-4 operators have it; a function never does; grant it to a role to let its players do this.
Prefixes and suffixes are not typed values here: they need only the rank. Taking a role away (`parent remove`, a
demotion off a role) needs only the rank too, even when it loosens a value such as a cap. `meta unset` needs the node,
and so does `clear` when the player has a typed value of their own, which it removes with everything else. Every
shipped staff role carries or inherits a typed value (a `punishments` cap), so letting a player give roles takes both
`permissions.edit` and `permissions.meta`; the shipped `admin` role has neither, on purpose.

## Commands

Every `/perm` command that changes something needs `permissions.edit`; the others need `permissions.view`. Both
default to operator level 3, the level vanilla needs for `/op`, so operators can always fix the roles.

| Command | What it does |
|---|---|
| `/perm user <player> info` | Their roles (with time left), own nodes, values, weight, prefix and operator level |
| `/perm user <player> menu` | Their roles and own nodes in a chest menu: click a node to grant or negate it, shift-click to remove it or a role |
| `/perm user <player> permission set <node> [true\|false]` | Give or negate a node of their own (`-node` negates too) |
| `/perm user <player> permission settemp <node> [true\|false] <duration>` | The same for a while: `30m`, `12h`, `7d`, `1d12h` |
| `/perm user <player> permission unset <node>` | Remove a node of their own |
| `/perm user <player> permission check <node>` | What the server answers for them, and why |
| `/perm user <player> parent add\|remove <role>` | Give or take a role |
| `/perm user <player> parent addtemp <role> <duration>` (or `addtemp`) | Give a role for a while |
| `/perm user <player> promote\|demote <track>` | Move them one role up or down a track |
| `/perm user <player> meta set <key> <value>`, `meta unset <key>` | A value of their own (`punishments.max-ban`...) |
| `/perm user <player> meta setprefix\|setsuffix <text>`, `removeprefix\|removesuffix` | Their own prefix or suffix (`&` colour codes; quotes keep spaces) |
| `/perm user <player> clear` | Remove everything of their own |
| `/perm role <role> create [weight]`, `delete`, `setweight <weight>`, `info`, `menu` | Roles |
| `/perm role <role> permission set\|settemp\|unset ...`, `parent add\|remove <role>`, `meta ...` | A role's nodes, parents and values, as for players |
| `/perm track <track> create`, `delete`, `info`, `append <role>`, `insert <role> <position>`, `remove <role>` | Tracks, lowest role first |
| `/perm roles`, `/perm tracks` | The lists |
| `/perm tree [filter]` | The declared nodes the server has asked about, with their types and defaults. Search any part of a name, ignoring case |
| `/perm log [page]` | The audit log, newest first |
| `/perm info` | Whether the mod is the selected handler, and counts |
| `/perm reload` | Read `permissions.toml` and `messages.toml` again |

Players can be named while offline: the server's user cache knows everyone who has joined.

## Nodes

| Node | Type | Default | What |
|---|---|---|---|
| `permissions.edit` | Boolean | operator level 3 | Every `/perm` command that writes, and menu clicks |
| `permissions.view` | Boolean | operator level 3 | `/perm` commands that read, the menus, the audit log |
| `permissions.weight` | Integer | 0 | A player's weight: the highest of their roles' weights, else operator level x 10 |
| `permissions.prefix` | Text | empty | Chat and Tab prefix |
| `permissions.suffix` | Text | empty | Chat and Tab suffix |

## Default roles

Written on the first start, from the staff suite's node list (horizon-rust/horizon#21258); edit them freely.

| Role | Weight | Inherits | Gives |
|---|---|---|---|
| `helper` | 10 | | `staff-tools.{chat,reports,vanish.see}`, `punishments.{warn,mute,unmute,mutelist,kick,history,notify}`, `blocklog.{inspect,lookup}`, `chat-guard.{bypass,alerts}`; `punishments.max-mute` = 3600 |
| `mod` | 20 | `helper` | `punishments.{ban,unban,banlist,punish,silent}`, `staff-tools.{vanish,freeze,invsee,endersee,mode,socialspy,lastpos,log}`, `alts.{lookup,notify}`, `blocklog.lookup.chat`, `chat-guard.{slowmode,chatlock,clearchat}`; `punishments.max-ban` = 604800, `punishments.max-mute` = -1 |
| `admin` | 30 | `mod` | `punishments.{ban.ip,unban.ip}`, `alts.ip`, `blocklog.{rollback,restore}`, `permissions.view`, `smp.*`, `chat-guard.reload`, `anti-xray.bypass`; `punishments.max-ban` = -1 |
| `owner` | 40 | `admin` | `*` |

The `staff` track runs `helper -> mod -> admin -> owner`.

## Files

All in `horizon-mod-data/permissions/` beside the server:

- `permissions.toml`: roles and tracks. `/perm` rewrites it; edit it by hand while the server is stopped, or run
  `/perm reload` after. A file that doesn't read is never overwritten: no role applies and nothing is saved until it
  is fixed and reloaded.
- `users/<uuid>.json`: one player's own roles, nodes, values, prefix and suffix, and their last name.
- `audit.log`: every change, appended: when, who, what. Expiries of players online are logged too; one that ends
  while its player is offline is dropped, unlogged, when their file is next read (a player is kept in memory only
  while online or asked about).

### Name format

The `name-format` line of `messages.toml` sets how a player's name is written in chat, the Tab list, join and leave
lines and over their head. `{prefix}`, `{name}` and `{suffix}` are filled in and `&` colour codes work; the default
is `{prefix}{name}{suffix}`. For example `name-format = "{prefix}&f{name}&8 »&r "` makes chat read
`[Admin] Steve » hello` (the line is still wrapped as `<name> message`).
`/perm reload` applies a change.

The format dresses the name only, so the message keeps its signature. The `<` `>` around the name come from the
`minecraft:chat` chat type, which a mod can't change; a data pack that overrides it does.

Lines players read are in `config/permissions/messages.toml`: any key of the defaults
([src/messages.rs](src/messages.rs)) replaces that line; an unknown key is refused so a typo shows.

## Known limits

- The engine gives a handler no list of the declared nodes, so `/perm tree` lists those the server has asked about
  since it started (each player's command tree asks for the command nodes when they join) and those roles name.
  A node set on a role or a player that no mod declares yet is kept, with a note.
- A prefix change refreshes the player's Tab entry by clearing a list name set through `player_set_list_name`;
  another mod's list name for that player is lost until it sets it again.
- Dedicated servers only.
