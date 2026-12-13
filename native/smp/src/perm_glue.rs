//! The SMP's permission nodes in the game (`smp_perm` names them): declared when the server starts, and
//! asked about by UUID through the selected handler. Without a handler the operator level decides.

use crate::smp_perm::{self, Grants, May};
use mod_api::{
    NodeDefault, PermissionError, PermissionLevel, PermissionNode, PermissionNodes,
    PermissionValue, PermissionValueType, ServerHost,
};

pub(crate) fn node(may: May) -> PermissionNode {
    PermissionNode::new(may.node(), PermissionValueType::Boolean)
}

pub(crate) fn declare(nodes: &mut dyn PermissionNodes) {
    for may in May::ALL {
        let default = NodeDefault::Level(PermissionLevel::from_level(smp_perm::LEVEL.into()));
        if let Err(e) = nodes.add(node(may), default) {
            log::error!("[smp] could not declare {}: {e}", may.node());
        }
    }
}

/// The handler's answer for the player `uuid`, online or not; None when it failed: never a grant, and
/// never a reason to take something away.
pub(crate) fn ask(host: &mut dyn ServerHost, uuid: u128, may: May) -> Option<bool> {
    match host.permission_query(&node(may), uuid, &[]) {
        Ok(PermissionValue::Boolean(answer)) => Some(answer),
        Err(PermissionError::NotInitialized | PermissionError::Unregistered) => {
            Some(host.operator_level(uuid).unwrap_or(0) >= smp_perm::LEVEL)
        }
        _ => None,
    }
}

/// Whether the player holds the node.
///
/// Overriding claims counts only while the player is in creative: an operator in survival
/// is held to the claims like anyone else.
pub(crate) fn has(host: &mut dyn ServerHost, uuid: u128, may: May) -> bool {
    if may == May::ClaimsOverride {
        let creative = host
            .player(uuid)
            .and_then(|p| p.is_creative(&*host))
            .unwrap_or(false);
        if !creative {
            return false;
        }
    }
    ask(host, uuid, may) == Some(true)
}

/// Every node the player holds.
pub(crate) fn grants(host: &mut dyn ServerHost, uuid: u128) -> Grants {
    Grants::of(|may| has(host, uuid, may))
}
