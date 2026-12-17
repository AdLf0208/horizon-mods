//! The mod's permission nodes, who holds them, and rank protection.

use mod_api::{
    NodeDefault, PermissionError, PermissionLevel, PermissionNode, PermissionNodes,
    PermissionValue, PermissionValueType, ServerHost,
};

pub const VANISH: &str = "staff-tools.vanish";
pub const VANISH_SEE: &str = "staff-tools.vanish.see";
pub const INVSEE: &str = "staff-tools.invsee";
pub const INVRESTORE: &str = "staff-tools.invrestore";
pub const ENDERSEE: &str = "staff-tools.endersee";
pub const REPORT: &str = "staff-tools.report";
pub const REPORTS: &str = "staff-tools.reports";
pub const LASTPOS: &str = "staff-tools.lastpos";
pub const FREEZE: &str = "staff-tools.freeze";
pub const CHAT: &str = "staff-tools.chat";
pub const MODE: &str = "staff-tools.mode";
pub const SOCIALSPY: &str = "staff-tools.socialspy";
pub const LOG: &str = "staff-tools.log";
pub const PURGE: &str = "staff-tools.purge";
pub const LAG: &str = "staff-tools.lag";
pub const XRAY: &str = "staff-tools.xray";

/// Every node with the operator level that holds it without a permission handler.
pub const NODES: [(&str, u8); 16] = [
    (VANISH, 3),
    (VANISH_SEE, 3),
    (INVSEE, 3),
    (INVRESTORE, 3),
    (ENDERSEE, 3),
    (REPORT, 0),
    (REPORTS, 3),
    (LASTPOS, 3),
    (FREEZE, 3),
    (CHAT, 3),
    (MODE, 3),
    (SOCIALSPY, 3),
    (LOG, 3),
    (PURGE, 4),
    (LAG, 3),
    (XRAY, 3),
];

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
            eprintln!("[staff-tools] could not declare {name}: {e}");
        }
    }
}

/// Whether the player `uuid` holds the node. A handler's failure is never a grant.
pub fn has(host: &mut dyn ServerHost, uuid: u128, name: &str) -> bool {
    match host.permission_query(&node(name), uuid, &[]) {
        Ok(PermissionValue::Boolean(granted)) => granted,
        Err(PermissionError::NotInitialized | PermissionError::Unregistered) => {
            host.operator_level(uuid).unwrap_or(0) >= level(name)
        }
        _ => false,
    }
}

/// Whether the player definitely lacks the node: the handler said no (or, without a handler,
/// their operator level is below the node's). A handler error is no answer, so a glitch never
/// takes a staff member's vanish away.
pub fn denied(host: &mut dyn ServerHost, uuid: u128, name: &str) -> bool {
    match host.permission_query(&node(name), uuid, &[]) {
        Ok(PermissionValue::Boolean(granted)) => !granted,
        Err(PermissionError::NotInitialized | PermissionError::Unregistered) => {
            host.operator_level(uuid).unwrap_or(0) < level(name)
        }
        _ => false,
    }
}

/// The online players who hold the node.
pub fn holders(host: &mut dyn ServerHost, name: &str) -> Vec<u128> {
    let online: Vec<u128> = host
        .players()
        .server_players()
        .iter()
        .map(|p| p.uuid())
        .collect();
    online.into_iter().filter(|&u| has(host, u, name)).collect()
}

/// What rank protection compares: a weight with a permission handler that has one, else the
/// operator level.
fn rank(host: &mut dyn ServerHost, uuid: u128) -> Option<i64> {
    let weight = PermissionNode::new("permissions.weight", PermissionValueType::Integer);
    match host.permission_query(&weight, uuid, &[]) {
        Ok(PermissionValue::Integer(w)) => Some(w),
        Err(PermissionError::Unregistered | PermissionError::NotInitialized) => {
            Some(i64::from(host.operator_level(uuid).unwrap_or(0)))
        }
        _ => None,
    }
}

/// Whether the player `actor` may act on `target`: their rank is above it. Level-4 operators
/// pass; a rank that can't be read refuses.
pub fn outranks(host: &mut dyn ServerHost, actor: u128, target: u128) -> bool {
    let level = host.operator_level(actor).unwrap_or(0);
    if level >= 4 {
        return true;
    }
    let ranks = (rank(host, actor), rank(host, target));
    allowed(level, ranks.0, ranks.1)
}

/// The rule: a level-4 operator passes, otherwise the actor's rank must be known, the target's
/// too, and the actor's strictly above.
fn allowed(level: u8, actor: Option<i64>, target: Option<i64>) -> bool {
    level >= 4 || matches!((actor, target), (Some(a), Some(t)) if a > t)
}

#[cfg(test)]
mod tests {
    use super::allowed;

    #[test]
    fn rank_protection_needs_a_rank_strictly_above_the_targets() {
        // Weights from `permissions`: a roleless level-3 operator (30) on a plain player (0).
        assert!(allowed(3, Some(30), Some(0)));
        // A Mod (20) on a roleless level-4 operator (40).
        assert!(!allowed(3, Some(20), Some(40)));
        // Equal weights, two plain players included.
        assert!(!allowed(3, Some(20), Some(20)) && !allowed(0, Some(0), Some(0)));
        // A rank that can't be read refuses, on either side.
        assert!(!allowed(3, None, Some(0)) && !allowed(3, Some(30), None));
        // A level-4 operator passes whatever the ranks say.
        assert!(allowed(4, Some(0), Some(100)) && allowed(4, None, None));
    }
}
