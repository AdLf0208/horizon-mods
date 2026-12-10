//! The mod's permission nodes (the staff suite's list) and who holds them.

use mod_api::{
    CommandSource, NodeDefault, PermissionError, PermissionLevel, PermissionNode, PermissionNodes,
    PermissionValue, PermissionValueType, ServerHost,
};

pub const LOOKUP: &str = "alts.lookup";
pub const IP: &str = "alts.ip";
pub const NOTIFY: &str = "alts.notify";
pub const PURGE: &str = "alts.purge";
/// The `permissions` mod's weight: rank protection compares it.
const WEIGHT: &str = "permissions.weight";

/// The nodes with the operator level that holds them without a permission handler.
const NODES: [(&str, u8); 4] = [(LOOKUP, 3), (IP, 3), (NOTIFY, 3), (PURGE, 4)];

/// The operator level a node's default grants.
pub fn level(name: &str) -> u8 {
    NODES.iter().find(|n| n.0 == name).map_or(4, |n| n.1)
}

pub fn node(name: &str) -> PermissionNode {
    PermissionNode::new(name, PermissionValueType::Boolean)
}

pub fn declare(nodes: &mut dyn PermissionNodes) {
    for (name, level) in NODES {
        let default = NodeDefault::Level(PermissionLevel::from_level(level.into()));
        if let Err(e) = nodes.add(node(name), default) {
            eprintln!("[alts] could not declare {name}: {e}");
        }
    }
}

/// Whether the player `uuid` holds the node. Without the permission service their operator level
/// decides, as the node's default; a handler's failure is never a grant.
pub fn has(host: &mut dyn ServerHost, uuid: u128, name: &str) -> bool {
    match host.permission_query(&node(name), uuid, &[]) {
        Ok(PermissionValue::Boolean(granted)) => granted,
        Err(PermissionError::NotInitialized | PermissionError::Unregistered) => {
            host.operator_level(uuid).unwrap_or(0) >= level(name)
        }
        _ => false,
    }
}

/// Whether a command's source holds the node: a player through `has`, anyone else by their
/// permission level.
pub fn allowed(host: &mut dyn ServerHost, source: &CommandSource, name: &str) -> bool {
    match source {
        CommandSource::Player { player, .. } => has(host, player.uuid(), name),
        other => other.permission().level() >= level(name),
    }
}

/// Whether a command's reply may carry addresses: a holder of `alts.ip`, or the console. Command
/// blocks and functions never get them, whatever their level: their output is kept in the world.
pub fn sees_addresses(host: &mut dyn ServerHost, source: &CommandSource) -> bool {
    match source {
        CommandSource::Player { player, .. } => has(host, player.uuid(), IP),
        CommandSource::Console { permission } => permission.level() >= level(IP),
        _ => false,
    }
}

/// A player's rank: `permissions.weight` when the `permissions` mod answers it (a roleless player
/// weighs their operator level x 10, a player with a role their highest role's weight), else their
/// operator level. None when the handler fails.
fn rank(host: &mut dyn ServerHost, uuid: u128) -> Option<i64> {
    let weight = PermissionNode::new(WEIGHT, PermissionValueType::Integer);
    match host.permission_query(&weight, uuid, &[]) {
        Ok(PermissionValue::Integer(w)) => Some(w),
        Err(PermissionError::Unregistered | PermissionError::NotInitialized) => {
            Some(i64::from(host.operator_level(uuid).unwrap_or(0)))
        }
        _ => None,
    }
}

/// Rank protection: acting on another player takes a rank strictly above theirs.
pub fn outranks(actor: i64, target: i64) -> bool {
    actor > target
}

/// Whether `source` may act on the player `target`. The console, command blocks, functions and
/// level-4 operators always may; a rank that can't be read refuses.
pub fn may_act_on(host: &mut dyn ServerHost, source: &CommandSource, target: u128) -> bool {
    let CommandSource::Player { player, permission } = source else {
        return true;
    };
    let actor = player.uuid();
    if permission.level() >= 4 || host.operator_level(actor).unwrap_or(0) >= 4 {
        return true;
    }
    match (rank(host, actor), rank(host, target)) {
        (Some(a), Some(t)) => outranks(a, t),
        _ => false,
    }
}
