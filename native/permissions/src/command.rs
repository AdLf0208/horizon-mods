//! `/perm`: its usages and nodes, and what each subcommand does. Shaped as LuckPerms' `/lp`:
//! `user`, `role` (LuckPerms' group), `track`, `info`, `roles`, `tracks`, `tree`, `log`.

use mod_api::text::{TextClick, TextHover, TextStyle};
use mod_api::{
    Command, CommandArgumentError, CommandArgumentKind, CommandArgumentType, CommandArgumentValue,
    CommandInvocation, CommandSender, CommandSource, CommandSuggestion, NodeCommand, NodeDefault,
    PermissionError, PermissionLevel, PermissionNode, PermissionNodes, PermissionValue,
    PermissionValueType, PlayerRef, ServerHost, Text,
};

use crate::edit::{self, Edit, Said, said};
use crate::model::{Config, Grant, MetaValue, User, uuid_string};
use crate::resolve::{self, Actor, EDIT, PREFIX, SUFFIX, VIEW, WEIGHT};
use crate::store::{self, Subject};
use crate::{affix, menu, text};

/// The id server owners select: `permission-handler=permissions`.
pub const HANDLER: &str = "permissions";

fn bool_node(name: &str) -> PermissionNode {
    PermissionNode::new(name, PermissionValueType::Boolean)
}

/// Declares the mod's nodes with phase 0's defaults.
pub fn gather(nodes: &mut dyn PermissionNodes) {
    let level3 = NodeDefault::Level(PermissionLevel::from_level(3));
    let empty = || NodeDefault::Value(PermissionValue::Text(Text::literal("")));
    let declared = [
        (
            bool_node(resolve::META),
            NodeDefault::Level(PermissionLevel::from_level(resolve::META_LEVEL)),
        ),
        (bool_node(EDIT), level3.clone()),
        (bool_node(VIEW), level3),
        (
            PermissionNode::new(WEIGHT, PermissionValueType::Integer),
            NodeDefault::Value(PermissionValue::Integer(0)),
        ),
        (
            PermissionNode::new(PREFIX, PermissionValueType::Text),
            empty(),
        ),
        (
            PermissionNode::new(SUFFIX, PermissionValueType::Text),
            empty(),
        ),
    ];
    for (node, default) in declared {
        if let Err(e) = nodes.add(node.clone(), default) {
            eprintln!("[permissions] could not declare {}: {e}", node.name);
        }
    }
}

const VIEW_USAGES: &[&str] = &[
    "perm",
    "perm help",
    "perm info",
    "perm roles",
    "perm tracks",
    "perm tree [filter:permissions:filter]",
    "perm log [page:integer]",
    "perm user <player:player_name> info",
    "perm user <player:player_name> menu",
    "perm user <player:player_name> permission check <node:permissions:node>",
    "perm role <role:permissions:role> info",
    "perm role <role:permissions:role> menu",
    "perm track <track:permissions:track> info",
];

const EDIT_USAGES: &[&str] = &[
    "perm reload",
    "perm user <player:player_name> permission set <spec:permissions:set_spec>",
    "perm user <player:player_name> permission settemp <spec:permissions:settemp_spec>",
    "perm user <player:player_name> permission unset <node:permissions:node>",
    "perm user <player:player_name> parent add <role:permissions:role_ref>",
    "perm user <player:player_name> parent addtemp <role:permissions:role_ref> <duration:word>",
    "perm user <player:player_name> parent remove <role:permissions:role_ref>",
    "perm user <player:player_name> addtemp <role:permissions:role_ref> <duration:word>",
    "perm user <player:player_name> promote <track:permissions:track_ref>",
    "perm user <player:player_name> demote <track:permissions:track_ref>",
    "perm user <player:player_name> meta set <key:word> <value:text>",
    "perm user <player:player_name> meta unset <key:word>",
    "perm user <player:player_name> meta setprefix <value:text>",
    "perm user <player:player_name> meta setsuffix <value:text>",
    "perm user <player:player_name> meta removeprefix",
    "perm user <player:player_name> meta removesuffix",
    "perm user <player:player_name> clear",
    "perm role <role:permissions:role> create [weight:integer]",
    "perm role <role:permissions:role> delete",
    "perm role <role:permissions:role> setweight <weight:integer>",
    "perm role <role:permissions:role> permission set <spec:permissions:set_spec>",
    "perm role <role:permissions:role> permission settemp <spec:permissions:settemp_spec>",
    "perm role <role:permissions:role> permission unset <node:permissions:node>",
    "perm role <role:permissions:role> parent add <parent:permissions:role_ref>",
    "perm role <role:permissions:role> parent remove <parent:permissions:role_ref>",
    "perm role <role:permissions:role> meta set <key:word> <value:text>",
    "perm role <role:permissions:role> meta unset <key:word>",
    "perm role <role:permissions:role> meta setprefix <value:text>",
    "perm role <role:permissions:role> meta setsuffix <value:text>",
    "perm role <role:permissions:role> meta removeprefix",
    "perm role <role:permissions:role> meta removesuffix",
    "perm track <track:permissions:track> create",
    "perm track <track:permissions:track> delete",
    "perm track <track:permissions:track> append <role:permissions:role_ref>",
    "perm track <track:permissions:track> insert <role:permissions:role_ref> <position:integer>",
    "perm track <track:permissions:track> remove <role:permissions:role_ref>",
];

/// The SDK passes no host to completion. Only consult local grants when this
/// mod is the selected handler. A missing sender has no verifiable authority.
fn can_suggest(state: &mut store::State, sender: &CommandSender, node: &str) -> bool {
    if !state.dedicated || state.broken.is_some() {
        return false;
    }
    let operator = sender.permission().level() >= 3;
    if !state.asked {
        return operator;
    }
    if state.user_broken(sender.uuid()).is_some() {
        return false;
    }
    let (config, user) = state.view(sender.uuid());
    operator || resolve::resolve_bool(&config.roles, Some(user), node, resolve::now()) == Some(true)
}

pub enum NameArgument {
    Tree,
    Role,
    Track,
    RoleRef,
    TrackRef,
}

impl CommandArgumentType for NameArgument {
    fn kind(&self) -> CommandArgumentKind {
        match self {
            Self::Tree => CommandArgumentKind::Greedy,
            _ => CommandArgumentKind::Word,
        }
    }

    fn parse(&self, input: &str) -> Result<String, CommandArgumentError> {
        // Creation shares the leading role and track arguments with lookups.
        Ok(input.to_owned())
    }

    fn suggest(&self, sender: Option<&CommandSender>, prefix: &str) -> Vec<CommandSuggestion> {
        let Some(sender) = sender else {
            return Vec::new();
        };
        store::with(|state| {
            let allowed = match self {
                Self::Tree => can_suggest(state, sender, VIEW),
                Self::RoleRef | Self::TrackRef => can_suggest(state, sender, EDIT),
                Self::Role | Self::Track => {
                    can_suggest(state, sender, VIEW) || can_suggest(state, sender, EDIT)
                }
            };
            if !allowed {
                return Vec::new();
            }
            let prefix = prefix.to_ascii_lowercase();
            let names: Vec<&String> = match self {
                Self::Tree => {
                    let mut nodes: Vec<_> = state
                        .seen
                        .keys()
                        .map(|(name, _)| name)
                        .filter(|name| name.to_ascii_lowercase().contains(&prefix))
                        .collect();
                    nodes.dedup();
                    nodes
                }
                Self::Role | Self::RoleRef => state
                    .config
                    .roles
                    .keys()
                    .filter(|name| name.starts_with(&prefix))
                    .collect(),
                Self::Track | Self::TrackRef => state
                    .config
                    .tracks
                    .keys()
                    .filter(|name| name.starts_with(&prefix) && crate::model::valid_name(name))
                    .collect(),
            };
            names.into_iter().map(CommandSuggestion::new).collect()
        })
        .unwrap_or_default()
    }
}

fn known_node_suggestions(prefix: &str) -> Vec<CommandSuggestion> {
    let (negated, bare) = match prefix.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, prefix),
    };
    let mut nodes: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let _ = store::with(|s| {
        for role in s.config.roles.values() {
            for g in &role.permissions {
                nodes.insert(g.node.clone());
            }
        }
    });
    nodes
        .into_iter()
        .filter(|n| n.starts_with(bare))
        .map(|n| {
            if negated {
                CommandSuggestion::new(format!("-{n}"))
            } else {
                CommandSuggestion::new(n)
            }
        })
        .collect()
}

/// Completes permission nodes (including unquoted `*`, `smp.*`, `-smp.*`, `horizon:foo`).
pub struct NodeArgument;

impl CommandArgumentType for NodeArgument {
    fn kind(&self) -> CommandArgumentKind {
        CommandArgumentKind::Greedy
    }

    fn parse(&self, input: &str) -> Result<String, CommandArgumentError> {
        Ok(input.to_owned())
    }

    fn suggest(&self, _: Option<&CommandSender>, prefix: &str) -> Vec<CommandSuggestion> {
        if prefix.contains(' ') {
            return Vec::new();
        }
        known_node_suggestions(prefix)
    }
}

/// Completes `<node> [true|false]` while allowing unquoted wildcards (`*`, `smp.*`, `-smp.*`).
pub struct SetSpecArgument;

impl CommandArgumentType for SetSpecArgument {
    fn kind(&self) -> CommandArgumentKind {
        CommandArgumentKind::Greedy
    }

    fn parse(&self, input: &str) -> Result<String, CommandArgumentError> {
        Ok(input.to_owned())
    }

    fn suggest(&self, _: Option<&CommandSender>, prefix: &str) -> Vec<CommandSuggestion> {
        let Some(space) = prefix.find(' ') else {
            return known_node_suggestions(prefix);
        };
        let rest_start = space + 1;
        let rest = &prefix[rest_start..];
        if rest.contains(' ') {
            return Vec::new();
        }
        ["true", "false"]
            .into_iter()
            .filter(|v| v.starts_with(rest))
            .map(|v| CommandSuggestion::new(v).replacing_from(rest_start))
            .collect()
    }
}

/// Completes `<node> [true|false] <duration>` while allowing unquoted wildcards (`*`, `smp.*`, `-smp.*`).
pub struct SetTempSpecArgument;

impl CommandArgumentType for SetTempSpecArgument {
    fn kind(&self) -> CommandArgumentKind {
        CommandArgumentKind::Greedy
    }

    fn parse(&self, input: &str) -> Result<String, CommandArgumentError> {
        Ok(input.to_owned())
    }

    fn suggest(&self, _: Option<&CommandSender>, prefix: &str) -> Vec<CommandSuggestion> {
        const DURATIONS: [&str; 5] = ["10m", "1h", "1d", "7d", "30d"];
        let Some(first_space) = prefix.find(' ') else {
            return known_node_suggestions(prefix);
        };
        let second_start = first_space + 1;
        let after_first = &prefix[second_start..];
        let Some(second_space) = after_first.find(' ') else {
            return ["true", "false"]
                .into_iter()
                .chain(DURATIONS)
                .filter(|v| v.starts_with(after_first))
                .map(|v| CommandSuggestion::new(v).replacing_from(second_start))
                .collect();
        };
        let third_start = second_start + second_space + 1;
        let third = &prefix[third_start..];
        if third.contains(' ') {
            return Vec::new();
        }
        let second_tok = &after_first[..second_space];
        if second_tok.eq_ignore_ascii_case("true") || second_tok.eq_ignore_ascii_case("false") {
            DURATIONS
                .into_iter()
                .filter(|v| v.starts_with(third))
                .map(|v| CommandSuggestion::new(v).replacing_from(third_start))
                .collect()
        } else {
            ["true", "false"]
                .into_iter()
                .filter(|v| v.starts_with(third))
                .map(|v| CommandSuggestion::new(v).replacing_from(third_start))
                .collect()
        }
    }
}

/// The `/perm` usages, each behind its node and, for the built-in handler, the same level (3).
pub fn usages(commands: &mut Vec<NodeCommand>) {
    for (list, name) in [(VIEW_USAGES, VIEW), (EDIT_USAGES, EDIT)] {
        for usage in list {
            commands.push(Command::op(usage, 3).with_node(&bool_node(name)));
        }
    }
}

/// Whether the literals after `perm` only read.
fn reads(rest: &[&str]) -> bool {
    matches!(
        rest,
        [] | ["help" | "info" | "roles" | "tracks" | "tree" | "log"]
            | ["user", "info" | "menu"]
            | ["user", "permission", "check"]
            | ["role", "info" | "menu"]
            | ["track", "info"]
    )
}

/// Whether `source` holds the Boolean node `name`: a player as the selected handler answers it
/// (any failure, an undeclared node included, is no grant), any other source by its permission
/// level, as the engine gates a source with no player.
pub fn allowed(host: &mut dyn ServerHost, source: &CommandSource, name: &str) -> bool {
    match source {
        CommandSource::Player { player, .. } => {
            granted(player.permission_bool(host, &bool_node(name)))
        }
        other => other.permission().level() >= 3,
    }
}

fn granted(answer: Result<bool, PermissionError>) -> bool {
    answer == Ok(true)
}

pub fn message(key: &str, args: &[(&str, &str)]) -> String {
    store::with(|s| s.messages.get(key, args)).unwrap_or_else(|| key.to_owned())
}

fn say(s: &Said) -> String {
    let args: Vec<(&str, &str)> = s.args.iter().map(|(k, v)| (*k, v.as_str())).collect();
    message(s.key, &args)
}

/// Who a reply goes to outside a command (a menu click): that player, in chat.
static ANSWER_TO: std::sync::Mutex<Option<u128>> = std::sync::Mutex::new(None);

/// Runs `f` with its replies told to the player `to` instead of a command's feedback.
pub fn answer_player<R>(to: Option<u128>, f: impl FnOnce() -> R) -> R {
    *ANSWER_TO.lock().unwrap_or_else(|e| e.into_inner()) = to;
    let out = f();
    *ANSWER_TO.lock().unwrap_or_else(|e| e.into_inner()) = None;
    out
}

fn reply(host: &mut dyn ServerHost, line: &str) {
    let to = *ANSWER_TO.lock().unwrap_or_else(|e| e.into_inner());
    for l in line.lines() {
        match to.and_then(|uuid| host.player(uuid)) {
            Some(player) => {
                let _ = player.tell(host, text::line(l));
            }
            None => {
                let _ = host.commands().feedback(text::line(l));
            }
        }
    }
}

fn arg_string(inv: &CommandInvocation, name: &str) -> Option<String> {
    inv.arguments
        .iter()
        .find(|a| a.name == name)
        .and_then(|a| match &a.value {
            CommandArgumentValue::String(s) | CommandArgumentValue::Custom { value: s, .. } => {
                Some(s.clone())
            }
            _ => None,
        })
}

fn arg_int(inv: &CommandInvocation, name: &str) -> Option<i32> {
    inv.arguments
        .iter()
        .find(|a| a.name == name)
        .and_then(|a| match a.value {
            CommandArgumentValue::Integer(v) => Some(v),
            _ => None,
        })
}

/// Where a command comes from, as rank protection and giving on trust it.
pub enum Origin<'a> {
    /// A player, ranked by their weight.
    Player(&'a PlayerRef, PermissionLevel),
    /// The console, a command block or a command-block minecart: the server's own.
    Trusted,
    /// A source whose rank can't be known: it outranks nobody and gives nothing on.
    Untrusted,
}

/// A function is untrusted: the SDK names the function, not the player it may run for, and a
/// player the engine let run it by their node must not get the console's rank through it.
pub fn origin(source: &CommandSource) -> Origin<'_> {
    match source {
        CommandSource::Player { player, permission } => Origin::Player(player, *permission),
        CommandSource::Console { .. }
        | CommandSource::CommandBlock { .. }
        | CommandSource::CommandBlockMinecart { .. } => Origin::Trusted,
        CommandSource::Function { .. } => Origin::Untrusted,
        _ => Origin::Untrusted,
    }
}

/// Who acts, for rank protection: the console, command blocks and level-4 operators pass; a
/// player weighs as `resolve::weight` says; a function or any other source outranks nobody.
pub fn actor(host: &dyn ServerHost, source: &CommandSource) -> Actor {
    match origin(source) {
        Origin::Player(player, permission) => {
            let uuid = player.uuid();
            let level = host.operator_level(uuid).unwrap_or(0);
            if permission.level() >= 4 || level >= 4 {
                return Actor::Bypass;
            }
            let now = resolve::now();
            let w = store::with(|s| {
                let (config, user) = s.view(uuid);
                resolve::weight(&config.roles, Some(user), level, now)
            });
            Actor::Weight(w.unwrap_or(0))
        }
        Origin::Trusted => Actor::Bypass,
        Origin::Untrusted => Actor::Untrusted,
    }
}

/// Who acts, as the audit log names them.
pub fn actor_name(host: &dyn ServerHost, source: &CommandSource) -> String {
    match source {
        CommandSource::Player { player, .. } => player
            .name(host)
            .unwrap_or_else(|| uuid_string(player.uuid())),
        CommandSource::Console { .. } => "console".into(),
        CommandSource::CommandBlock { position, .. } => {
            format!(
                "command block {} {} {}",
                position[0], position[1], position[2]
            )
        }
        CommandSource::CommandBlockMinecart { .. } => "command block minecart".into(),
        CommandSource::Function { id, .. } => format!("function {id:?}"),
        other => format!("an unknown source ({other:?})"),
    }
}

/// A player by name: online, else the server's user cache, else a file of this mod's.
pub fn find_player(host: &dyn ServerHost, name: &str) -> Option<(u128, String)> {
    if let Some(p) = host.players().player_by_name(name) {
        let shown = p.name(host).unwrap_or_else(|| name.to_owned());
        return Some((p.uuid(), shown));
    }
    if let Some(profile) = host.profile_by_name(name) {
        return Some((profile.uuid, profile.name));
    }
    let uuid = store::with(|s| s.find_by_name(name)).flatten()?;
    let shown = store::with(|s| s.user(uuid).name.clone()).unwrap_or_else(|| name.to_owned());
    Some((uuid, shown))
}

/// After a change: the players it touches (one, or everyone online for a role or a track) get
/// their command tree again, and their prefix and suffix are worked out again.
pub fn refresh(host: &mut dyn ServerHost, who: Option<u128>) {
    let online: Vec<PlayerRef> = host
        .players()
        .server_players()
        .into_iter()
        .filter(|p| who.is_none_or(|u| p.uuid() == u))
        .collect();
    for player in online {
        let name = player.name(host).unwrap_or_default();
        if affix::update(player.uuid(), &name) {
            // Sends their Tab entry again, which the format hook dresses.
            let _ = player.set_list_name(host, None);
        }
        if let Err(e) = host.player_resend_command_tree(player) {
            eprintln!("[permissions] couldn't resend {name}'s command tree: {e:?}");
        }
    }
    // Players seen here who aren't online keep a current prefix for their next join and leave lines.
    affix::update_known();
}

/// Runs a `/perm` command; false when it isn't one.
pub fn run(host: &mut dyn ServerHost, source: &CommandSource, inv: &CommandInvocation) -> bool {
    let lits: Vec<&str> = inv.literals.iter().map(String::as_str).collect();
    if lits.first() != Some(&"perm") {
        return false;
    }
    let rest = &lits[1..];
    let needs = if reads(rest) { VIEW } else { EDIT };
    if !allowed(host, source, needs) {
        reply(host, &message("no-permission", &[]));
        return true;
    }
    if store::with(|s| s.dedicated) != Some(true) {
        reply(host, &message("not-running", &[]));
        return true;
    }
    match rest {
        [] | ["help"] => send_help(host),
        ["info"] => info(host),
        ["roles"] => roles(host),
        ["tracks"] => tracks(host),
        ["tree"] => tree(host, arg_string(inv, "filter").unwrap_or_default()),
        ["log"] => log(host, arg_int(inv, "page").unwrap_or(1)),
        ["reload"] => reload(host),
        ["user", tail @ ..] => user(host, source, inv, tail),
        ["role", tail @ ..] => role(host, source, inv, tail),
        ["track", tail @ ..] => track(host, source, inv, tail),
        _ => return false,
    }
    true
}

fn send_help(host: &mut dyn ServerHost) {
    let mut title_style = TextStyle::default();
    title_style.color = Some("gold".into());
    title_style.bold = Some(true);
    let _ = host
        .commands()
        .feedback(Text::literal("Permissions").with_style(title_style));
    let rows = [
        (
            "/perm user <player> info|menu",
            "/perm user ",
            false,
            "inspect or edit a player's roles and nodes",
        ),
        (
            "/perm user <player> parent add|remove <role>",
            "/perm user ",
            false,
            "assign or remove a player's role",
        ),
        (
            "/perm user <player> permission set <node> [true|false]",
            "/perm user ",
            false,
            "grant or negate a player permission node",
        ),
        (
            "/perm user <player> permission settemp <node> [true|false] <duration>",
            "/perm user ",
            false,
            "set a temporary permission node",
        ),
        (
            "/perm role <role> info|menu",
            "/perm role ",
            false,
            "inspect or edit a role's permissions",
        ),
        (
            "/perm track <track> info",
            "/perm track ",
            false,
            "view or edit a promotion track",
        ),
        ("/perm roles", "/perm roles", true, "list all roles"),
        ("/perm tracks", "/perm tracks", true, "list all tracks"),
        (
            "/perm tree [filter]",
            "/perm tree",
            true,
            "browse nodes or filter by part of a name",
        ),
        ("/perm log [page]", "/perm log", true, "view the audit log"),
        (
            "/perm info",
            "/perm info",
            true,
            "show permissions status summary",
        ),
        (
            "/perm reload",
            "/perm reload",
            false,
            "reload permissions configuration",
        ),
    ];
    for (syntax, cmd, run, desc) in rows {
        let mut cmd_style = TextStyle::default();
        cmd_style.color = Some("white".into());
        cmd_style.click = Some(if run {
            TextClick::RunCommand(cmd.into())
        } else {
            TextClick::SuggestCommand(cmd.into())
        });
        cmd_style.hover = Some(TextHover::Text(Box::new(Text::literal(if run {
            "Click to run"
        } else {
            "Click to pre-fill"
        }))));
        let mut sep_style = TextStyle::default();
        sep_style.color = Some("dark_gray".into());
        let mut desc_style = TextStyle::default();
        desc_style.color = Some("gray".into());
        let line = Text::literal("  ")
            .append(Text::literal(syntax).with_style(cmd_style))
            .append(Text::literal(" — ").with_style(sep_style))
            .append(Text::literal(desc).with_style(desc_style));
        let _ = host.commands().feedback(line);
    }
}

fn info(host: &mut dyn ServerHost) {
    let line = store::with(|s| {
        let selected = if s.asked {
            "info-selected"
        } else {
            "info-unselected"
        };
        s.messages.get(
            "info",
            &[
                ("handler", HANDLER),
                ("selected", &s.messages.get(selected, &[])),
                ("roles", &s.config.roles.len().to_string()),
                ("tracks", &s.config.tracks.len().to_string()),
                ("users", &s.user_files().len().to_string()),
            ],
        )
    });
    let broken = store::with(|s| s.broken.clone()).flatten();
    reply(host, &line.unwrap_or_default());
    if let Some(error) = broken {
        reply(host, &message("broken-config", &[("error", &error)]));
    }
}

fn roles(host: &mut dyn ServerHost) {
    let lines = store::with(|s| {
        let mut roles: Vec<_> = s.config.roles.iter().collect();
        roles.sort_by(|a, b| b.1.weight.cmp(&a.1.weight).then(a.0.cmp(b.0)));
        let mut out = vec![s.messages.get("roles-header", &[])];
        for (name, role) in roles {
            let parents = if role.parents.is_empty() {
                String::new()
            } else {
                format!(", inherits {}", role.parents.join(", "))
            };
            out.push(s.messages.get(
                "roles-line",
                &[
                    ("role", name),
                    ("weight", &role.weight.to_string()),
                    ("parents", &parents),
                ],
            ));
        }
        out
    });
    for line in lines.unwrap_or_default() {
        reply(host, &line);
    }
}

fn tracks(host: &mut dyn ServerHost) {
    let lines = store::with(|s| {
        let mut out = vec![s.messages.get("tracks-header", &[])];
        for (name, track) in &s.config.tracks {
            out.push(s.messages.get(
                "tracks-line",
                &[("track", name), ("roles", &track.roles.join(" -> "))],
            ));
        }
        out
    });
    for line in lines.unwrap_or_default() {
        reply(host, &line);
    }
}

const TYPES: [PermissionValueType; 4] = [
    PermissionValueType::Boolean,
    PermissionValueType::Integer,
    PermissionValueType::String,
    PermissionValueType::Text,
];

/// The type the node `name` is declared with, asking the server for each type until one is
/// declared. Asking goes through the selected handler, which notes the node and its default.
pub fn declared_type(host: &mut dyn ServerHost, name: &str) -> Option<PermissionValueType> {
    let known = store::with(|s| s.seen.keys().find(|(n, _)| n == name).map(|(_, t)| *t)).flatten();
    if known.is_some() {
        return known;
    }
    TYPES.into_iter().find(|ty| {
        !matches!(
            host.permission_query(&PermissionNode::new(name, *ty), 0, &[]),
            Err(PermissionError::Unregistered | PermissionError::InvalidInput)
        )
    })
}

fn default_shown(default: &NodeDefault) -> String {
    match default {
        NodeDefault::Level(l) => format!("operator level {}", l.level()),
        NodeDefault::Nobody => "nobody".into(),
        NodeDefault::Value(PermissionValue::Integer(v)) => v.to_string(),
        NodeDefault::Value(PermissionValue::Boolean(v)) => v.to_string(),
        NodeDefault::Value(PermissionValue::String(v)) => format!("\"{v}\""),
        NodeDefault::Value(PermissionValue::Text(_)) => "text".into(),
        NodeDefault::Value(_) => "a value of an unknown type".into(),
        _ => "an unknown default".into(),
    }
}

fn tree(host: &mut dyn ServerHost, filter: String) {
    // The nodes roles and players name are asked about first, so they are listed too.
    let named: Vec<String> = store::with(|s| {
        let roles = s
            .config
            .roles
            .values()
            .flat_map(|r| r.permissions.iter().map(|g| g.node.clone()));
        let users = s
            .cached_users()
            .flat_map(|(_, u)| u.permissions.iter().map(|g| g.node.clone()))
            .collect::<Vec<_>>();
        let metas = s
            .config
            .roles
            .values()
            .flat_map(|r| r.meta.keys().cloned())
            .collect::<Vec<_>>();
        roles
            .chain(users)
            .chain(metas)
            .filter(|n| !n.ends_with('*'))
            .collect()
    })
    .unwrap_or_default();
    for name in named {
        declared_type(host, &name);
    }
    let lines = store::with(|s| {
        let shown_filter = if filter.is_empty() {
            String::new()
        } else {
            format!(" ({filter})")
        };
        let mut out = vec![s.messages.get("tree-header", &[("filter", &shown_filter)])];
        let search = filter.to_ascii_lowercase();
        for ((name, ty), default) in &s.seen {
            if name.to_ascii_lowercase().contains(&search) {
                out.push(s.messages.get(
                    "tree-line",
                    &[
                        ("node", name),
                        ("type", &format!("{ty:?}").to_lowercase()),
                        ("default", &default_shown(default)),
                    ],
                ));
            }
        }
        out.push(s.messages.get("tree-footer", &[]));
        out
    });
    for line in lines.unwrap_or_default() {
        reply(host, &line);
    }
}

fn log(host: &mut dyn ServerHost, page: i32) {
    const PER_PAGE: usize = 10;
    let lines = store::with(|s| s.audit_lines()).unwrap_or_default();
    if lines.is_empty() {
        reply(host, &message("log-empty", &[]));
        return;
    }
    let pages = lines.len().div_ceil(PER_PAGE);
    let page = (page.max(1) as usize).min(pages);
    reply(
        host,
        &message(
            "log-header",
            &[("page", &page.to_string()), ("pages", &pages.to_string())],
        ),
    );
    for line in lines.iter().skip((page - 1) * PER_PAGE).take(PER_PAGE) {
        let _ = host.commands().feedback(Text::literal(line.clone()));
    }
}

/// `config/permissions/messages.toml`, or the default lines.
pub fn read_messages(host: &dyn ServerHost) -> crate::messages::Messages {
    use crate::messages::Messages;
    let Ok(path) = mod_api::ConfigPath::new("permissions/messages.toml") else {
        return Messages::default();
    };
    match host.config_files().read(&path) {
        Ok(bytes) => match String::from_utf8(bytes)
            .map_err(|e| e.to_string())
            .and_then(|s| Messages::parse(&s))
        {
            Ok(m) => m,
            Err(e) => {
                eprintln!(
                    "[permissions] config/permissions/messages.toml: {e}; using the default lines"
                );
                Messages::default()
            }
        },
        Err(_) => Messages::default(),
    }
}

fn reload(host: &mut dyn ServerHost) {
    let messages = read_messages(host);
    match store::with(|s| s.reload(messages)) {
        Some(Ok(())) => {
            reply(host, &message("reloaded", &[]));
            refresh(host, None);
        }
        Some(Err(error)) => reply(host, &message("reload-failed", &[("error", &error)])),
        None => {}
    }
}

/// A node as typed: `node`, `-node`, `node true|false`, and for `settemp` LuckPerms'
/// `<node> [true|false] <duration>` (also accepting `<node> <duration> [true|false]`).
fn parse_spec(spec: &str, temporary: bool) -> Result<(String, bool, Option<u64>), Said> {
    let words: Vec<&str> = spec.split_whitespace().collect();
    let (written, value, duration) = if temporary {
        match words.as_slice() {
            [node, dur] => {
                let d = resolve::parse_duration(dur)
                    .ok_or_else(|| said("bad-duration", &[("duration", dur)]))?;
                (*node, true, Some(d))
            }
            [node, second, third] => {
                if let Some(v) = parse_bool_word(second) {
                    let d = resolve::parse_duration(third)
                        .ok_or_else(|| said("bad-duration", &[("duration", third)]))?;
                    (*node, v, Some(d))
                } else if let Some(v) = parse_bool_word(third) {
                    let d = resolve::parse_duration(second)
                        .ok_or_else(|| said("bad-duration", &[("duration", second)]))?;
                    (*node, v, Some(d))
                } else {
                    return Err(said("bad-value", &[("value", second)]));
                }
            }
            _ => {
                return Err(said(
                    "bad-usage",
                    &[("usage", "settemp <node> [true|false] <duration>")],
                ));
            }
        }
    } else {
        match words.as_slice() {
            [node] => (*node, true, None),
            [node, v] => {
                let val = parse_bool_word(v).ok_or_else(|| said("bad-value", &[("value", v)]))?;
                (*node, val, None)
            }
            _ => return Err(said("bad-usage", &[("usage", "set <node> [true|false]")])),
        }
    };
    let (node, value) = match written.strip_prefix('-') {
        Some(n) => (n, !value),
        None => (written, value),
    };
    if !resolve::valid_pattern(node) {
        return Err(said("bad-node", &[("node", node)]));
    }
    Ok((node.to_owned(), value, duration))
}

fn parse_bool_word(word: &str) -> Option<bool> {
    match word.to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// A value typed for a prefix or a meta value: quotes keep the spaces at its ends.
fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
}

/// The part of a player's or a role's settings a node, value or prefix change edits.
pub struct Holder<'a> {
    pub grants: &'a mut Vec<Grant>,
    pub meta: &'a mut std::collections::BTreeMap<String, MetaValue>,
    pub prefix: &'a mut Option<String>,
    pub suffix: &'a mut Option<String>,
}

/// One change to a holder's nodes, values or prefix, from a command's literals.
fn holder_change(
    inv: &CommandInvocation,
    tail: &[&str],
    target: &str,
    h: Holder<'_>,
    now: u64,
) -> Edit {
    let value = || unquote(&arg_string(inv, "value").unwrap_or_default()).to_owned();
    let key = || arg_string(inv, "key").unwrap_or_default();
    match tail {
        ["permission", which @ ("set" | "settemp")] => {
            let (node, v, secs) = parse_spec(
                &arg_string(inv, "spec").unwrap_or_default(),
                *which == "settemp",
            )?;
            let expires = secs.map(|d| edit::expiry(now, d)).transpose()?;
            Ok(edit::set_node(h.grants, target, &node, v, expires))
        }
        ["permission", "unset"] => {
            let node = arg_string(inv, "node").unwrap_or_default();
            let node = node.trim();
            edit::unset_node(h.grants, target, node.strip_prefix('-').unwrap_or(node))
        }
        ["meta", "set"] => Ok(edit::set_meta(h.meta, target, &key(), &value())),
        ["meta", "unset"] => match h.meta.remove(&key()) {
            Some(_) => Ok(said("meta-unset", &[("target", target), ("key", &key())])),
            None => Err(said("not-set", &[("target", target), ("node", &key())])),
        },
        ["meta", which @ ("setprefix" | "setsuffix")] => {
            let (slot, key) = if *which == "setprefix" {
                (h.prefix, "prefix")
            } else {
                (h.suffix, "suffix")
            };
            *slot = Some(value());
            Ok(said(
                "meta-set",
                &[("target", target), ("key", key), ("value", &value())],
            ))
        }
        ["meta", which @ ("removeprefix" | "removesuffix")] => {
            let (slot, key) = if *which == "removeprefix" {
                (h.prefix, "prefix")
            } else {
                (h.suffix, "suffix")
            };
            match slot.take() {
                Some(_) => Ok(said("meta-unset", &[("target", target), ("key", key)])),
                None => Err(said("not-set", &[("target", target), ("node", key)])),
            }
        }
        _ => Err(said("help", &[])),
    }
}

/// A node just set that no mod declares gets a note (it may come with a mod added later).
fn note_undeclared(host: &mut dyn ServerHost, inv: &CommandInvocation, tail: &[&str]) {
    if !matches!(tail, ["permission", "set" | "settemp"]) {
        return;
    }
    let spec = arg_string(inv, "spec").unwrap_or_default();
    let Some(node) = spec
        .split_whitespace()
        .next()
        .map(|n| n.trim_start_matches('-'))
    else {
        return;
    };
    if !node.ends_with('*') && declared_type(host, node).is_none() {
        reply(host, &message("undeclared", &[("node", node)]));
    }
}

/// Whether the player who runs a change may give `node` (a name, or a `*` pattern) on to someone
/// else: only what they hold themselves, a wildcard only as that wildcard. The console, command
/// blocks and level-4 operators may give anything, a function nothing. Tells the player when not.
/// Only granting is checked: negating takes nothing from anyone but the target.
pub fn grant_allowed(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    node: &str,
    value: bool,
) -> bool {
    let player = match origin(source) {
        Origin::Player(player, _) => player,
        Origin::Trusted => return true,
        Origin::Untrusted => {
            if value {
                reply(host, &message("grant-not-held", &[("node", node)]));
            }
            return !value;
        }
    };
    if !value || actor(host, source) == Actor::Bypass {
        return true;
    }
    let uuid = player.uuid();
    let level = host.operator_level(uuid).unwrap_or(0);
    // A node's own default level counts as holding it, as it does for a command's gate.
    if !node.ends_with('*') {
        declared_type(host, node);
    }
    let now = resolve::now();
    let holds = store::with(|s| {
        let by_level = matches!(
            s.seen.get(&(node.to_owned(), PermissionValueType::Boolean)),
            Some(NodeDefault::Level(l)) if level >= l.level()
        );
        let (config, user) = s.view(uuid);
        resolve::holds(&config.roles, Some(user), node, by_level, now)
    })
    .unwrap_or(false);
    if !holds {
        reply(host, &message("grant-not-held", &[("node", node)]));
    }
    holds
}

/// Whether the source may set a typed value or give on a role that carries one: the console,
/// command blocks and level-4 operators may, a function never, a player who holds
/// `permissions.meta`. Tells the player when not.
pub fn meta_allowed(host: &mut dyn ServerHost, source: &CommandSource, what: &str) -> bool {
    let allowed = match origin(source) {
        Origin::Trusted => true,
        Origin::Untrusted => false,
        Origin::Player(..) => {
            actor(host, source) == Actor::Bypass || allowed(host, source, resolve::META)
        }
    };
    if !allowed {
        reply(
            host,
            &message("meta-not-held", &[("what", what), ("node", resolve::META)]),
        );
    }
    allowed
}

/// The typed values `clear` would remove from a player: their own, not their roles'. A prefix or
/// suffix isn't one.
fn typed_cleared(user: &User) -> Vec<String> {
    user.meta.keys().cloned().collect()
}

/// Whether a holder change sets or removes a typed value (`meta set`, `meta unset`): a value
/// removed falls back to the node's default, which can be looser (no cap at all).
fn sets_meta(tail: &[&str]) -> bool {
    matches!(tail, ["meta", "set" | "unset"])
}

/// Whether the player who runs a change may give the role `role` on (to a player, as a parent, or
/// by promoting onto it): every node it and the roles it inherits grant must be one they could
/// grant themselves (`grant_allowed`'s rule). The console, command blocks and level-4 operators
/// may give any role, a function none. Tells the player when not.
pub fn role_allowed(host: &mut dyn ServerHost, source: &CommandSource, role: &str) -> bool {
    let player = match origin(source) {
        Origin::Player(player, _) => player,
        Origin::Trusted => return true,
        Origin::Untrusted => {
            reply(
                host,
                &message("grant-role-not-held", &[("role", role), ("node", "*")]),
            );
            return false;
        }
    };
    if actor(host, source) == Actor::Bypass {
        return true;
    }
    // The values it and its parents set are conveyed with it, under the one rule `meta set`
    // follows.
    let meta = store::with(|s| resolve::meta_in_role(&s.config.roles, role)).unwrap_or_default();
    if !meta.is_empty() && !meta_allowed(host, source, &format!("{role} ({})", meta.join(", "))) {
        return false;
    }
    let uuid = player.uuid();
    let level = host.operator_level(uuid).unwrap_or(0);
    let now = resolve::now();
    let nodes = store::with(|s| resolve::granted_in_role(&s.config.roles, role, now));
    let Some(nodes) = nodes else {
        return false;
    };
    // A node's own default level counts as holding it, as it does for a command's gate.
    for node in nodes.iter().filter(|n| !n.ends_with('*')) {
        declared_type(host, node);
    }
    let missing = store::with(|s| {
        let by_level: std::collections::HashSet<String> = nodes
            .iter()
            .filter(|n| {
                matches!(
                    s.seen.get(&((*n).clone(), PermissionValueType::Boolean)),
                    Some(NodeDefault::Level(l)) if level >= l.level()
                )
            })
            .cloned()
            .collect();
        let (config, user) = s.view(uuid);
        resolve::unheld_in_role(
            &config.roles,
            Some(user),
            role,
            |n| by_level.contains(n),
            now,
        )
    });
    match missing {
        Some(None) => true,
        Some(Some(node)) => {
            reply(
                host,
                &message("grant-role-not-held", &[("role", role), ("node", &node)]),
            );
            false
        }
        None => false,
    }
}

/// The role promoting or demoting the player `uuid` along `track` would give them, if any.
fn track_target(uuid: u128, track: &str, up: bool) -> Option<String> {
    let now = resolve::now();
    store::with(|s| {
        let (config, user) = s.view(uuid);
        let mut moved = user.clone();
        edit::move_on_track(config, &mut moved, Actor::Bypass, track, up, now).ok()?;
        moved
            .roles
            .iter()
            .find(|m| !user.roles.iter().any(|o| o.role == m.role && o.live(now)))
            .map(|m| m.role.clone())
    })
    .flatten()
}

/// `grant_allowed` for a `permission set` or `settemp` command's node.
fn grant_of_command_allowed(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    inv: &CommandInvocation,
    tail: &[&str],
) -> bool {
    let ["permission", which @ ("set" | "settemp")] = tail else {
        return true;
    };
    let spec = arg_string(inv, "spec").unwrap_or_default();
    match parse_spec(&spec, *which == "settemp") {
        Ok((node, value, _)) => grant_allowed(host, source, &node, value),
        // The change itself says what is wrong with it.
        Err(_) => true,
    }
}

/// Applies `change` to the player `uuid` behind rank protection, saves, logs and answers.
pub fn change_user(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    uuid: u128,
    name: &str,
    change: impl FnOnce(&Config, &mut User, Actor, u64) -> Edit,
) -> bool {
    let actor = actor(host, source);
    let who = actor_name(host, source);
    let level = host.operator_level(uuid).unwrap_or(0);
    let now = resolve::now();
    let result = store::with(|s| -> Edit {
        s.writable()
            .map_err(|e| said("broken-config", &[("error", &e)]))?;
        if let Some(error) = s.user_broken(uuid) {
            return Err(said("broken-user", &[("player", name), ("error", &error)]));
        }
        let mut user = s.user(uuid).clone();
        user.name = name.to_owned();
        let weight = resolve::weight(&s.config.roles, Some(&user), level, now);
        edit::guard_player(actor, name, weight)?;
        let done = change(&s.config, &mut user, actor, now)?;
        if let Err(e) = s.commit_user(uuid, user) {
            return Err(said("save-failed", &[("error", &e)]));
        }
        let line = s.messages.get(
            done.key,
            &done
                .args
                .iter()
                .map(|(k, v)| (*k, v.as_str()))
                .collect::<Vec<_>>(),
        );
        s.audit(
            &who,
            &format!(
                "user {name} ({}): {}",
                uuid_string(uuid),
                text::plain(&line)
            ),
        );
        Ok(done)
    });
    finish(host, result, Some(uuid))
}

/// Applies `change` to the roles and tracks, saves, logs and answers.
pub fn change_config(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    change: impl FnOnce(&mut Config, Actor, u64) -> Edit,
) -> bool {
    let actor = actor(host, source);
    let who = actor_name(host, source);
    let now = resolve::now();
    let result = store::with(|s| -> Edit {
        s.writable()
            .map_err(|e| said("broken-config", &[("error", &e)]))?;
        let mut config = s.config.clone();
        let done = change(&mut config, actor, now)?;
        if let Err(e) = s.commit_config(config) {
            return Err(said("save-failed", &[("error", &e)]));
        }
        let line = s.messages.get(
            done.key,
            &done
                .args
                .iter()
                .map(|(k, v)| (*k, v.as_str()))
                .collect::<Vec<_>>(),
        );
        s.audit(&who, &text::plain(&line));
        Ok(done)
    });
    finish(host, result, None)
}

fn finish(host: &mut dyn ServerHost, result: Option<Edit>, who: Option<u128>) -> bool {
    match result {
        Some(Ok(done)) => {
            reply(host, &say(&done));
            refresh(host, who);
            true
        }
        Some(Err(refused)) => {
            reply(host, &say(&refused));
            false
        }
        None => false,
    }
}

fn user(host: &mut dyn ServerHost, source: &CommandSource, inv: &CommandInvocation, tail: &[&str]) {
    let typed = arg_string(inv, "player").unwrap_or_default();
    let Some((uuid, name)) = find_player(host, &typed) else {
        reply(host, &message("unknown-player", &[("player", &typed)]));
        return;
    };
    let role = arg_string(inv, "role")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let track = arg_string(inv, "track")
        .unwrap_or_default()
        .to_ascii_lowercase();
    match tail {
        ["info"] => user_info(host, uuid, &name),
        ["menu"] => menu::open(host, source, Subject::User(uuid, name), 0),
        ["permission", "check"] => check(
            host,
            uuid,
            &name,
            &arg_string(inv, "node").unwrap_or_default(),
        ),
        ["parent", "add"] => {
            if !role_allowed(host, source, &role) {
                return;
            }
            change_user(host, source, uuid, &name, |c, u, a, now| {
                edit::add_role(c, u, a, &role, None, now)
            });
        }
        ["parent", "addtemp"] | ["addtemp"] => {
            let written = arg_string(inv, "duration").unwrap_or_default();
            let Some(secs) = resolve::parse_duration(&written) else {
                reply(host, &message("bad-duration", &[("duration", &written)]));
                return;
            };
            if !role_allowed(host, source, &role) {
                return;
            }
            change_user(host, source, uuid, &name, |c, u, a, now| {
                edit::add_role(c, u, a, &role, Some(edit::expiry(now, secs)?), now)
            });
        }
        ["parent", "remove"] => {
            change_user(host, source, uuid, &name, |c, u, a, _| {
                edit::remove_role(c, u, a, &role)
            });
        }
        [way @ ("promote" | "demote")] => {
            let up = *way == "promote";
            if let Some(to) = track_target(uuid, &track, up)
                && !role_allowed(host, source, &to)
            {
                return;
            }
            change_user(host, source, uuid, &name, |c, u, a, now| {
                edit::move_on_track(c, u, a, &track, up, now)
            });
        }
        ["clear"] => {
            let typed = store::with(|s| typed_cleared(s.view(uuid).1)).unwrap_or_default();
            if !typed.is_empty() && !meta_allowed(host, source, &typed.join(", ")) {
                return;
            }
            change_user(host, source, uuid, &name, |_, u, _, _| {
                *u = User {
                    name: u.name.clone(),
                    ..User::default()
                };
                Ok(said("cleared", &[("target", &u.name)]))
            });
        }
        _ => {
            if !grant_of_command_allowed(host, source, inv, tail) {
                return;
            }
            if sets_meta(tail)
                && !meta_allowed(host, source, &arg_string(inv, "key").unwrap_or_default())
            {
                return;
            }
            let done = change_user(host, source, uuid, &name, |_, u, _, now| {
                let target = u.name.clone();
                let h = Holder {
                    grants: &mut u.permissions,
                    meta: &mut u.meta,
                    prefix: &mut u.prefix,
                    suffix: &mut u.suffix,
                };
                holder_change(inv, tail, &target, h, now)
            });
            if done {
                note_undeclared(host, inv, tail);
            }
        }
    }
}

fn grants_shown(grants: &[Grant], now: u64) -> String {
    let shown: Vec<String> = grants
        .iter()
        .filter(|g| g.live(now))
        .map(|g| match g.expires {
            Some(t) => format!(
                "{} ({})",
                g.written(),
                resolve::format_duration(t.saturating_sub(now))
            ),
            None => g.written(),
        })
        .collect();
    shown.join(", ")
}

fn meta_shown(meta: &std::collections::BTreeMap<String, MetaValue>) -> String {
    meta.iter()
        .map(|(k, v)| format!("{k}={}", v.shown()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `s`, or the messages' "none" when it is empty.
fn or_none(m: &crate::messages::Messages, s: String) -> String {
    if s.is_empty() { m.get("none", &[]) } else { s }
}

fn user_info(host: &mut dyn ServerHost, uuid: u128, name: &str) {
    let now = resolve::now();
    let level = host.operator_level(uuid).unwrap_or(0);
    let lines = store::with(|s| {
        let (config, user) = s.view(uuid);
        let roles: Vec<String> = user
            .roles
            .iter()
            .filter(|m| m.live(now))
            .map(|m| match m.expires {
                Some(t) => format!(
                    "{} ({})",
                    m.role,
                    resolve::format_duration(t.saturating_sub(now))
                ),
                None => m.role.clone(),
            })
            .collect();
        let weight = resolve::weight(&config.roles, Some(user), level, now).to_string();
        let prefix = resolve::affix(&config.roles, Some(user), false, now)
            .unwrap_or("")
            .to_owned();
        let suffix = resolve::affix(&config.roles, Some(user), true, now)
            .unwrap_or("")
            .to_owned();
        let nodes = grants_shown(&user.permissions, now);
        let meta = meta_shown(&user.meta);
        let m = &s.messages;
        vec![
            m.get(
                "user-header",
                &[("player", name), ("uuid", &uuid_string(uuid))],
            ),
            m.get("user-roles", &[("roles", &or_none(m, roles.join(", ")))]),
            m.get("user-nodes", &[("nodes", &or_none(m, nodes))]),
            m.get("user-meta", &[("meta", &or_none(m, meta))]),
            m.get(
                "user-weight",
                &[
                    ("weight", &weight),
                    ("prefix", &format!("\"{prefix}&r\"")),
                    ("suffix", &format!("\"{suffix}&r\"")),
                ],
            ),
            m.get("user-oplevel", &[("level", &level.to_string())]),
        ]
    });
    for line in lines.unwrap_or_default() {
        reply(host, &line);
    }
}

fn value_shown(value: &PermissionValue) -> String {
    match value {
        PermissionValue::Boolean(v) => v.to_string(),
        PermissionValue::Integer(v) => v.to_string(),
        PermissionValue::String(v) => format!("\"{v}\""),
        PermissionValue::Text(t) => format!("{t:?}"),
        other => format!("{other:?}"),
    }
}

/// What the server answers for `node` and the player, through the selected handler.
fn check(host: &mut dyn ServerHost, uuid: u128, name: &str, node: &str) {
    let node = node.trim();
    let Some(ty) = declared_type(host, node) else {
        reply(host, &message("check-unknown", &[("node", node)]));
        return;
    };
    let asked = PermissionNode::new(node, ty);
    let answer = match host.permission_query(&asked, uuid, &[]) {
        Ok(v) => value_shown(&v),
        Err(e) => e.to_string(),
    };
    if ty != PermissionValueType::Boolean {
        reply(
            host,
            &message(
                "check-value",
                &[("player", name), ("node", node), ("value", &answer)],
            ),
        );
        return;
    }
    let now = resolve::now();
    let roles = store::with(|s| {
        let (config, user) = s.view(uuid);
        resolve::resolve_bool(&config.roles, Some(user), node, now)
    })
    .flatten()
    .map_or_else(|| "nothing".to_owned(), |v| v.to_string());
    let level = host.operator_level(uuid).unwrap_or(0).to_string();
    reply(
        host,
        &message(
            "check",
            &[
                ("player", name),
                ("node", node),
                ("value", &answer),
                ("roles", &roles),
                ("level", &level),
            ],
        ),
    );
}

fn role(host: &mut dyn ServerHost, source: &CommandSource, inv: &CommandInvocation, tail: &[&str]) {
    let name = arg_string(inv, "role")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let parent = arg_string(inv, "parent")
        .unwrap_or_default()
        .to_ascii_lowercase();
    match tail {
        ["info"] => role_info(host, &name),
        ["menu"] => {
            if store::with(|s| s.config.roles.contains_key(&name)) == Some(true) {
                menu::open(host, source, Subject::Role(name), 0);
            } else {
                reply(host, &message("unknown-role", &[("role", &name)]));
            }
        }
        ["create"] => {
            let weight = i64::from(arg_int(inv, "weight").unwrap_or(0));
            change_config(host, source, |c, a, _| {
                edit::create_role(c, a, &name, weight)
            });
        }
        ["delete"] => {
            change_config(host, source, |c, a, _| edit::delete_role(c, a, &name));
        }
        ["setweight"] => {
            let weight = i64::from(arg_int(inv, "weight").unwrap_or(0));
            change_config(host, source, |c, a, _| {
                edit::set_weight(c, a, &name, weight)
            });
        }
        ["parent", "add"] => {
            if !role_allowed(host, source, &parent) {
                return;
            }
            change_config(host, source, |c, a, _| {
                edit::add_parent(c, a, &name, &parent)
            });
        }
        ["parent", "remove"] => {
            change_config(host, source, |c, a, _| {
                edit::remove_parent(c, a, &name, &parent)
            });
        }
        _ => {
            if !grant_of_command_allowed(host, source, inv, tail) {
                return;
            }
            if sets_meta(tail)
                && !meta_allowed(host, source, &arg_string(inv, "key").unwrap_or_default())
            {
                return;
            }
            let done = change_config(host, source, |c, a, now| {
                edit::guard_role(c, a, &name)?;
                let r = c.roles.get_mut(&name).expect("guarded");
                let h = Holder {
                    grants: &mut r.permissions,
                    meta: &mut r.meta,
                    prefix: &mut r.prefix,
                    suffix: &mut r.suffix,
                };
                holder_change(inv, tail, &name, h, now)
            });
            if done {
                note_undeclared(host, inv, tail);
            }
        }
    }
}

fn role_info(host: &mut dyn ServerHost, name: &str) {
    let now = resolve::now();
    let lines = store::with(|s| {
        let m = &s.messages;
        let Some(role) = s.config.roles.get(name) else {
            return vec![m.get("unknown-role", &[("role", name)])];
        };
        vec![
            m.get(
                "role-header",
                &[("role", name), ("weight", &role.weight.to_string())],
            ),
            m.get(
                "role-parents",
                &[("parents", &or_none(m, role.parents.join(", ")))],
            ),
            m.get(
                "role-nodes",
                &[("nodes", &or_none(m, grants_shown(&role.permissions, now)))],
            ),
            m.get(
                "role-meta",
                &[
                    ("meta", &or_none(m, meta_shown(&role.meta))),
                    (
                        "prefix",
                        &format!("\"{}&r\"", role.prefix.as_deref().unwrap_or("")),
                    ),
                    (
                        "suffix",
                        &format!("\"{}&r\"", role.suffix.as_deref().unwrap_or("")),
                    ),
                ],
            ),
        ]
    });
    for line in lines.unwrap_or_default() {
        reply(host, &line);
    }
}

fn track(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    inv: &CommandInvocation,
    tail: &[&str],
) {
    let name = arg_string(inv, "track")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let role = arg_string(inv, "role")
        .unwrap_or_default()
        .to_ascii_lowercase();
    match tail {
        ["info"] => {
            let line = store::with(|s| match s.config.tracks.get(&name) {
                Some(t) => s.messages.get(
                    "tracks-line",
                    &[("track", &name), ("roles", &t.roles.join(" -> "))],
                ),
                None => s.messages.get("unknown-track", &[("track", &name)]),
            });
            reply(host, &line.unwrap_or_default());
        }
        ["create"] => {
            change_config(host, source, |c, _, _| edit::create_track(c, &name));
        }
        ["delete"] => {
            change_config(host, source, |c, a, _| edit::delete_track(c, a, &name));
        }
        ["append"] => {
            change_config(host, source, |c, a, _| {
                edit::insert_on_track(c, a, &name, &role, None)
            });
        }
        ["insert"] => {
            let at = arg_int(inv, "position").unwrap_or(1).max(1) as usize;
            change_config(host, source, |c, a, _| {
                edit::insert_on_track(c, a, &name, &role, Some(at))
            });
        }
        ["remove"] => {
            change_config(host, source, |c, a, _| {
                edit::remove_from_track(c, a, &name, &role)
            });
        }
        _ => reply(host, &message("help", &[])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_respects_view_and_edit_and_searches_seen_nodes() {
        let _serial = store::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir =
            std::env::temp_dir().join(format!("permissions-completion-{}", std::process::id()));
        store::load(Box::new(store::FsDisk(dir)), Default::default());
        let sender = CommandSender::default();
        let complete = |arg: NameArgument, prefix: &str| {
            arg.suggest(Some(&sender), prefix)
                .into_iter()
                .map(|s| s.text)
                .collect::<Vec<_>>()
        };
        use NameArgument::*;
        store::with(|state| {
            state.dedicated = true;
            state.seen.insert(
                ("blocklog.lookup".into(), PermissionValueType::Boolean),
                NodeDefault::Nobody,
            );
            state
                .user(sender.uuid())
                .permissions
                .push(Grant::new(VIEW, true, None));
        });
        assert!(complete(Role, "").is_empty());
        store::with(|state| state.asked = true);
        assert!(Tree.suggest(None, "").is_empty());
        assert_eq!(complete(Tree, "LOOK"), ["blocklog.lookup"]);
        assert_eq!(complete(Role, "AD"), ["admin"]);
        assert_eq!(complete(Track, "st"), ["staff"]);
        assert!(complete(RoleRef, "").is_empty());
        assert!(complete(TrackRef, "").is_empty());
        store::with(|state| {
            state.user(sender.uuid()).permissions = vec![Grant::new(EDIT, true, None)]
        });
        assert!(complete(Tree, "").is_empty());
        assert_eq!(complete(Role, "he"), ["helper"]);
        assert_eq!(complete(Track, "st"), ["staff"]);
        assert_eq!(complete(RoleRef, "he"), ["helper"]);
        assert_eq!(complete(TrackRef, "st"), ["staff"]);
        assert_eq!(Role.parse("newrole").unwrap(), "newrole");
        assert_eq!(Track.parse("newtrack").unwrap(), "newtrack");
    }

    #[test]
    fn node_specs_parse_unquoted_wildcards_and_luckperms_settemp_order() {
        assert_eq!(
            parse_spec("smp.eco", false).unwrap(),
            ("smp.eco".into(), true, None)
        );
        assert_eq!(
            parse_spec("smp.eco false", false).unwrap(),
            ("smp.eco".into(), false, None)
        );
        assert_eq!(parse_spec("*", false).unwrap(), ("*".into(), true, None));
        assert_eq!(
            parse_spec("smp.*", false).unwrap(),
            ("smp.*".into(), true, None)
        );
        assert_eq!(
            parse_spec("-smp.*", false).unwrap(),
            ("smp.*".into(), false, None)
        );
        assert_eq!(
            parse_spec("* true 1h", true).unwrap(),
            ("*".into(), true, Some(3600))
        );
        assert_eq!(
            parse_spec("smp.* 7d", true).unwrap(),
            ("smp.*".into(), true, Some(7 * 86_400))
        );
        assert_eq!(
            parse_spec("smp.* false 1h", true).unwrap(),
            ("smp.*".into(), false, Some(3600))
        );
        assert_eq!(
            parse_spec("smp.* 1h false", true).unwrap(),
            ("smp.*".into(), false, Some(3600))
        );
        assert_eq!(parse_spec("smp..eco", false).unwrap_err().key, "bad-node");
        assert_eq!(
            parse_spec("smp.eco maybe", false).unwrap_err().key,
            "bad-value"
        );
        assert_eq!(
            parse_spec("smp.eco soon", true).unwrap_err().key,
            "bad-duration"
        );
        // Custom argument parsers accept unquoted wildcards without quotes.
        for raw in ["*", "smp.*", "-smp.*", "horizon:foo"] {
            assert_eq!(NodeArgument.parse(raw).unwrap(), raw);
            assert_eq!(SetSpecArgument.parse(raw).unwrap(), raw);
            assert_eq!(SetTempSpecArgument.parse(raw).unwrap(), raw);
        }
        // Tab completion for set_spec and settemp_spec offers booleans and durations with replace_start.
        let set_sugg = SetSpecArgument.suggest(None, "smp.* f");
        assert_eq!(set_sugg.len(), 1);
        assert_eq!(set_sugg[0].text, "false");
        assert_eq!(set_sugg[0].replace_start, Some(6));

        let temp_sugg = SetTempSpecArgument.suggest(None, "smp.* true 1");
        assert_eq!(
            temp_sugg
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>(),
            vec!["10m", "1h", "1d"]
        );
        assert!(temp_sugg.iter().all(|s| s.replace_start == Some(11)));
    }

    #[test]
    fn only_the_handlers_yes_grants_a_node() {
        assert!(granted(Ok(true)));
        for failed in [
            Ok(false),
            Err(PermissionError::NotInitialized),
            Err(PermissionError::Unregistered),
            Err(PermissionError::HandlerFailed),
        ] {
            assert!(!granted(failed), "{failed:?}");
        }
    }

    #[test]
    fn typed_values_need_their_own_node() {
        assert!(sets_meta(&["meta", "set"]));
        assert!(sets_meta(&["meta", "unset"]));
        assert!(!sets_meta(&["meta", "setprefix"]));
        assert!(!sets_meta(&["permission", "set"]));
        let mut host = mod_api::testing::FakeHost::new();
        let function = CommandSource::Function {
            id: mod_api::Identifier::parse("smp:caps").unwrap(),
            permission: PermissionLevel::Owners,
        };
        assert!(!meta_allowed(&mut host, &function, "punishments.max-ban"));
        let console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        assert!(meta_allowed(&mut host, &console, "punishments.max-ban"));
    }

    #[test]
    fn clearing_a_player_removes_their_typed_values_under_the_meta_node() {
        let mut user = User {
            prefix: Some("[VIP] ".into()),
            ..User::default()
        };
        assert!(
            typed_cleared(&user).is_empty(),
            "a prefix needs only the rank"
        );
        user.meta.insert(
            "punishments.max-ban".into(),
            crate::model::MetaValue::Integer(3600),
        );
        assert_eq!(typed_cleared(&user), ["punishments.max-ban"]);
    }

    #[test]
    fn a_function_is_given_no_rank_and_gives_nothing_on() {
        let mut host = mod_api::testing::FakeHost::new();
        // The SDK doesn't say which player a function runs for: it may be one the node gate let
        // through, who must not be trusted with the console's rank.
        let function = CommandSource::Function {
            id: mod_api::Identifier::parse("smp:ranks").unwrap(),
            permission: PermissionLevel::Owners,
        };
        assert_eq!(actor(&host, &function), Actor::Untrusted);
        assert!(!grant_allowed(&mut host, &function, "smp.eco", true));
        // Negating takes nothing from anyone but the target: rank alone decides it.
        assert!(grant_allowed(&mut host, &function, "smp.eco", false));
        let console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        assert_eq!(actor(&host, &console), Actor::Bypass);
        assert!(grant_allowed(&mut host, &console, "smp.eco", true));
    }

    #[test]
    fn only_reading_subcommands_need_just_the_view_node() {
        assert!(reads(&["user", "info"]));
        assert!(reads(&["user", "permission", "check"]));
        assert!(!reads(&["user", "permission", "set"]));
        assert!(!reads(&["role", "create"]));
        assert!(!reads(&["reload"]));
    }
}
