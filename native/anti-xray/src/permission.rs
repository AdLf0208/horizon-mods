//! The permission node `anti-xray.bypass`: who receives real terrain in a protected dimension.

use mod_api::{
    NodeDefault, PermissionError, PermissionLevel, PermissionNode, PermissionNodes,
    PermissionValue, PermissionValueType, ServerHost,
};

use crate::config::Config;

pub(crate) const BYPASS: &str = "anti-xray.bypass";

/// The operator level that holds the node by default when the configuration allows a bypass: what
/// `permission_bypass` always meant.
const OPERATOR_LEVEL: u8 = 2;

pub(crate) fn node() -> PermissionNode {
    PermissionNode::new(BYPASS, PermissionValueType::Boolean)
}

/// Operators of level 2 and up when `permission_bypass` is on, else nobody until a role grants it.
fn default_of(operators: bool) -> NodeDefault {
    if operators {
        NodeDefault::Level(PermissionLevel::from_level(OPERATOR_LEVEL.into()))
    } else {
        NodeDefault::Nobody
    }
}

/// Declares the node with the default `config/anti_xray.toml` gives it. The server asks for the nodes
/// before the mod gets a host to read its configuration through, so the file is read here directly.
/// A file that is missing or that the mod refuses at start leaves the default at nobody.
pub(crate) fn declare(nodes: &mut dyn PermissionNodes) {
    let config = std::fs::read_to_string("config/anti_xray.toml").ok();
    declare_from(nodes, config.as_deref());
}

fn declare_from(nodes: &mut dyn PermissionNodes, config: Option<&str>) {
    let operators = config
        .and_then(|text| Config::parse(text).ok())
        .is_some_and(|config| config.bypass_by_default());
    if let Err(error) = nodes.add(node(), default_of(operators)) {
        eprintln!("Anti-Xray: could not declare {BYPASS}: {error}");
    }
}

/// Whether the player `uuid` holds the node. Without a permission service the default decides, as
/// the node's own level would. None when the handler failed: neither a grant nor a revocation.
pub(crate) fn holds(host: &mut dyn ServerHost, uuid: u128, operators: bool) -> Option<bool> {
    match host.permission_query(&node(), uuid, &[]) {
        Ok(PermissionValue::Boolean(granted)) => Some(granted),
        Err(PermissionError::NotInitialized | PermissionError::Unregistered) => {
            Some(operators && host.operator_level(uuid).unwrap_or(0) >= OPERATOR_LEVEL)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Declared(Vec<(PermissionNode, NodeDefault)>);

    impl PermissionNodes for Declared {
        fn add(
            &mut self,
            node: PermissionNode,
            default: NodeDefault,
        ) -> Result<(), PermissionError> {
            self.0.push((node, default));
            Ok(())
        }
    }

    fn declared(config: Option<&str>) -> NodeDefault {
        let mut nodes = Declared::default();
        declare_from(&mut nodes, config);
        let [(node, default)] = <[_; 1]>::try_from(nodes.0).expect("one node");
        assert_eq!(
            (node.name.as_str(), node.value_type),
            ("anti-xray.bypass", PermissionValueType::Boolean)
        );
        default
    }

    #[test]
    fn the_node_defaults_to_operators_only_when_the_config_allows_a_bypass() {
        let operators = NodeDefault::Level(PermissionLevel::from_level(2));
        let on = "[defaults]\nenabled = true\npermission_bypass = true\n";
        let off = "[defaults]\nenabled = true\npermission_bypass = false\n";
        let one_dimension = "[defaults]\nenabled = true\n[dimensions.\"minecraft:the_end\"]\npermission_bypass = true\n";
        let unprotected = "[defaults]\npermission_bypass = true\n";
        assert_eq!(declared(Some(on)), operators);
        assert_eq!(declared(Some(one_dimension)), operators);
        assert_eq!(declared(Some(off)), NodeDefault::Nobody);
        assert_eq!(declared(Some("")), NodeDefault::Nobody);
        assert_eq!(declared(None), NodeDefault::Nobody);
        assert_eq!(declared(Some(unprotected)), NodeDefault::Nobody);
        assert_eq!(
            declared(Some("permission_bypass = true")),
            NodeDefault::Nobody
        );
    }
}
