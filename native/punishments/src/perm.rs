//! The mod's permission nodes (phase 0's list), who holds them, time caps and rank protection.

use mod_api::{
    CommandSource, NodeDefault, PermissionError, PermissionLevel, PermissionNode, PermissionNodes,
    PermissionValue, PermissionValueType, ServerHost,
};

pub const WARN: &str = "punishments.warn";
pub const MUTE: &str = "punishments.mute";
pub const UNMUTE: &str = "punishments.unmute";
pub const MUTELIST: &str = "punishments.mutelist";
pub const KICK: &str = "punishments.kick";
pub const BAN: &str = "punishments.ban";
pub const BAN_IP: &str = "punishments.ban.ip";
pub const UNBAN: &str = "punishments.unban";
pub const UNBAN_IP: &str = "punishments.unban.ip";
pub const BANLIST: &str = "punishments.banlist";
pub const HISTORY: &str = "punishments.history";
pub const PUNISH: &str = "punishments.punish";
pub const NOTIFY: &str = "punishments.notify";
pub const SILENT: &str = "punishments.silent";
pub const PURGE: &str = "punishments.purge";
pub const MAX_BAN: &str = "punishments.max-ban";
pub const MAX_MUTE: &str = "punishments.max-mute";
/// The `permissions` mod's weight: rank protection compares it.
const WEIGHT: &str = "permissions.weight";

/// The Boolean nodes with the operator level that holds them without a permission handler.
pub const NODES: [(&str, u8); 15] = [
    (WARN, 3),
    (MUTE, 3),
    (UNMUTE, 3),
    (MUTELIST, 3),
    (KICK, 3),
    (BAN, 3),
    (BAN_IP, 3),
    (UNBAN, 3),
    (UNBAN_IP, 3),
    (BANLIST, 3),
    (HISTORY, 3),
    (PUNISH, 3),
    (NOTIFY, 3),
    (SILENT, 3),
    (PURGE, 4),
];

/// The operator level a node's default grants.
pub fn level(name: &str) -> u8 {
    NODES.iter().find(|n| n.0 == name).map_or(4, |n| n.1)
}

pub fn node(name: &str) -> PermissionNode {
    PermissionNode::new(name, PermissionValueType::Boolean)
}

fn integer(name: &str) -> PermissionNode {
    PermissionNode::new(name, PermissionValueType::Integer)
}

pub fn declare(nodes: &mut dyn PermissionNodes) {
    for (name, level) in NODES {
        let default = NodeDefault::Level(PermissionLevel::from_level(level.into()));
        if let Err(e) = nodes.add(node(name), default) {
            log::warn!("[punishments] could not declare {name}: {e}");
        }
    }
    for name in [MAX_BAN, MAX_MUTE] {
        let default = NodeDefault::Value(PermissionValue::Integer(-1));
        if let Err(e) = nodes.add(integer(name), default) {
            log::warn!("[punishments] could not declare {name}: {e}");
        }
    }
}

/// Where a command comes from, as rank protection and time caps trust it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A player: their node, rank and caps are asked.
    Player { uuid: u128, level: u8 },
    /// The console, a command block or a command-block minecart: the server's own.
    Trusted { level: u8 },
    /// A source whose rank and caps can't be known.
    Untrusted { level: u8 },
}

pub fn origin(source: &CommandSource) -> Origin {
    let level = source.permission().level();
    match source {
        CommandSource::Player { player, .. } => Origin::Player {
            uuid: player.uuid(),
            level,
        },
        CommandSource::Console { .. }
        | CommandSource::CommandBlock { .. }
        | CommandSource::CommandBlockMinecart { .. } => Origin::Trusted { level },
        // The SDK names the function, not the player it may run for: a player the engine let
        // run it by their node must not get the console's rank or caps through it.
        CommandSource::Function { .. } => Origin::Untrusted { level },
        _ => Origin::Untrusted { level },
    }
}

/// A time cap as the handler answered it, in seconds (-1: none); None when it can't be read,
/// which refuses: a handler that allows the action's node may still fail its cap. The node's
/// default, -1, is how a cap is left unset.
pub fn cap_from(answer: Result<PermissionValue, PermissionError>) -> Option<i64> {
    match answer {
        Ok(PermissionValue::Integer(v)) => Some(v),
        _ => None,
    }
}

/// Whether the player `uuid` holds the node, as the selected handler answers it (the built-in
/// one from the node's default level). Any failure, an undeclared node or a server that hasn't
/// gathered its nodes included, is never a grant.
pub fn has(host: &mut dyn ServerHost, uuid: u128, name: &str) -> bool {
    matches!(
        host.permission_query(&node(name), uuid, &[]),
        Ok(PermissionValue::Boolean(true))
    )
}

/// Whether a command's source holds the node: a player through `has`, the console, command blocks
/// and functions by their permission level (as the engine gates a source with no player), and a
/// source this mod doesn't know not at all.
pub fn allowed(host: &mut dyn ServerHost, source: &CommandSource, name: &str) -> bool {
    match (source, origin(source)) {
        (CommandSource::Player { player, .. }, _) => has(host, player.uuid(), name),
        (CommandSource::Function { .. }, Origin::Untrusted { level: l })
        | (_, Origin::Trusted { level: l }) => l >= level(name),
        _ => false,
    }
}

/// The online players holding the node.
pub fn holders(host: &mut dyn ServerHost, name: &str) -> Vec<u128> {
    let online: Vec<u128> = host
        .players()
        .server_players()
        .iter()
        .map(|p| p.uuid())
        .collect();
    online.into_iter().filter(|&u| has(host, u, name)).collect()
}

/// A source's time cap in seconds (`max-ban` / `max-mute`); -1 for none. The console and command
/// blocks have none; None, which refuses, for a player whose cap can't be read and for a
/// function or unknown source, whose cap can't be known.
pub fn cap(host: &mut dyn ServerHost, source: &CommandSource, name: &str) -> Option<i64> {
    match origin(source) {
        Origin::Player { uuid, .. } => cap_from(host.permission_query(&integer(name), uuid, &[])),
        Origin::Trusted { .. } => Some(-1),
        Origin::Untrusted { .. } => None,
    }
}

/// A player's rank: `permissions.weight` when the `permissions` mod declares it, else (the node
/// undeclared: that mod isn't installed) their operator level. None when it can't be read.
fn rank(host: &mut dyn ServerHost, uuid: u128) -> Option<i64> {
    match host.permission_query(&integer(WEIGHT), uuid, &[]) {
        Ok(PermissionValue::Integer(w)) => Some(w),
        Err(PermissionError::Unregistered) => {
            Some(i64::from(host.operator_level(uuid).unwrap_or(0)))
        }
        _ => None,
    }
}

/// Whether `source` is never limited by rank: the console, command blocks and level-4 operators.
pub fn bypasses_rank(host: &mut dyn ServerHost, source: &CommandSource) -> bool {
    match source {
        CommandSource::Player { player, permission } => {
            permission.level() >= 4 || host.operator_level(player.uuid()).unwrap_or(0) >= 4
        }
        _ => matches!(origin(source), Origin::Trusted { .. }),
    }
}

/// Rank protection: whether `source` may punish the player `target`. The console, command blocks
/// and level-4 operators always may; a player by `model::may_punish`; a function or unknown source
/// never (its rank can't be known). A rank that can't be read refuses.
pub fn may_punish(host: &mut dyn ServerHost, source: &CommandSource, target: u128) -> bool {
    let CommandSource::Player { player, permission } = source else {
        return matches!(origin(source), Origin::Trusted { .. });
    };
    let actor = player.uuid();
    if permission.level() >= 4 || host.operator_level(actor).unwrap_or(0) >= 4 {
        return true;
    }
    match (rank(host, actor), rank(host, target)) {
        (Some(a), Some(t)) => crate::model::may_punish(a, t),
        _ => false,
    }
}

/// Rank protection over several players at once (everyone on an address): why the actor may not
/// act, None when they may punish them all. Bypassing actors (the console, command blocks, level-4
/// operators) always may, a function or unknown source never; a target's rank that can't be read
/// counts as protected, and the actor's own refuses whoever is on the address.
pub fn protected_among(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    targets: &[(u128, String)],
) -> Option<crate::model::Protected> {
    let CommandSource::Player { player, permission } = source else {
        return match origin(source) {
            Origin::Trusted { .. } => None,
            _ => Some(crate::model::Protected::OwnRank),
        };
    };
    let actor = player.uuid();
    if permission.level() >= 4 || host.operator_level(actor).unwrap_or(0) >= 4 {
        return None;
    }
    let mine = rank(host, actor);
    let ranked: Vec<(String, Option<i64>)> = targets
        .iter()
        .map(|(uuid, name)| (name.clone(), rank(host, *uuid)))
        .collect();
    crate::model::address_refusal(mine, &ranked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::Identifier;

    #[test]
    fn a_cap_that_cannot_be_read_refuses_instead_of_lifting_the_limit() {
        assert_eq!(cap_from(Ok(PermissionValue::Integer(3600))), Some(3600));
        assert_eq!(cap_from(Ok(PermissionValue::Integer(-1))), Some(-1));
        for failed in [
            Err(PermissionError::HandlerFailed),
            Err(PermissionError::WrongType),
            Err(PermissionError::NotInitialized),
            Ok(PermissionValue::Boolean(true)),
        ] {
            assert_eq!(cap_from(failed.clone()), None, "{failed:?}");
        }
    }

    #[test]
    fn a_function_is_trusted_with_no_rank_or_cap() {
        let function = CommandSource::Function {
            id: Identifier::parse("smp:discipline").unwrap(),
            permission: PermissionLevel::Owners,
        };
        assert_eq!(origin(&function), Origin::Untrusted { level: 4 });
        let console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        assert_eq!(origin(&console), Origin::Trusted { level: 4 });
    }
}
