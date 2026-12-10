//! The mod's permission nodes (the staff suite's list) and who holds them.
use std::sync::atomic::{AtomicU8, Ordering};

use mod_api::{
    CommandSource, NodeDefault, PermissionError, PermissionLevel, PermissionNode, PermissionNodes,
    PermissionValue, PermissionValueType, ServerHost,
};

use crate::rules::settings::Settings;

pub const BYPASS: &str = "chat-guard.bypass";
pub const ALERTS: &str = "chat-guard.alerts";
pub const SLOWMODE: &str = "chat-guard.slowmode";
pub const CHATLOCK: &str = "chat-guard.chatlock";
pub const CLEARCHAT: &str = "chat-guard.clearchat";
pub const RELOAD: &str = "chat-guard.reload";

/// Where the config is, relative to the server's folder (`ConfigPath` resolves there too).
const CONFIG_FILE: &str = "config/chat_guard.toml";

/// `staff.bypass_level` of the configuration, the default level of `chat-guard.bypass`.
const DEFAULT_BYPASS_LEVEL: u8 = 2;

/// The level `chat-guard.bypass` was declared with. The server asks for the nodes before the mod
/// gets a host to read its configuration through, so `declare` reads the file itself.
static BYPASS_LEVEL: AtomicU8 = AtomicU8::new(DEFAULT_BYPASS_LEVEL);

/// The nodes with the operator level that holds them without a permission handler; the bypass
/// level is the configuration's.
fn levels() -> [(&'static str, u8); 6] {
    [
        (BYPASS, BYPASS_LEVEL.load(Ordering::Relaxed)),
        (ALERTS, 3),
        (SLOWMODE, 3),
        (CHATLOCK, 3),
        (CLEARCHAT, 3),
        (RELOAD, 3),
    ]
}

/// The operator level a node's default grants.
pub fn level(name: &str) -> u8 {
    levels().iter().find(|n| n.0 == name).map_or(4, |n| n.1)
}

/// `staff.bypass_level` as the configuration text says it; the default when it can't be read.
pub fn bypass_level_of(text: &str) -> u8 {
    Settings::parse(text).map_or(DEFAULT_BYPASS_LEVEL, |s| s.staff.bypass_level)
}

/// The level the bypass node was declared with.
pub fn declared_bypass_level() -> u8 {
    BYPASS_LEVEL.load(Ordering::Relaxed)
}

pub fn node(name: &str) -> PermissionNode {
    PermissionNode::new(name, PermissionValueType::Boolean)
}

fn default_of(level: u8) -> NodeDefault {
    // A level no operator has: only a role grants the node.
    if level > 4 {
        NodeDefault::Nobody
    } else {
        NodeDefault::Level(PermissionLevel::from_level(level.into()))
    }
}

/// Declares the nodes; the bypass node with `staff.bypass_level` of `config/chat_guard.toml`.
pub fn declare(nodes: &mut dyn PermissionNodes) {
    let configured = std::fs::read_to_string(CONFIG_FILE)
        .map_or(DEFAULT_BYPASS_LEVEL, |text| bypass_level_of(&text));
    BYPASS_LEVEL.store(configured, Ordering::Relaxed);
    declare_levels(nodes);
}

fn declare_levels(nodes: &mut dyn PermissionNodes) {
    for (name, level) in levels() {
        if let Err(e) = nodes.add(node(name), default_of(level)) {
            eprintln!("[chat_guard] could not declare {name}: {e}");
        }
    }
}

/// Whether the player `uuid` holds the node, as the selected handler answers it (the built-in
/// one from the node's default level). Any failure, an undeclared node or a server that hasn't
/// gathered its nodes included, is never a grant.
pub fn has(host: &mut dyn ServerHost, uuid: u128, name: &str) -> bool {
    granted(&host.permission_query(&node(name), uuid, &[]))
}

/// Whether a handler's answer grants a Boolean node; `by_level` whether the operator level would.
fn granted(answer: &Result<PermissionValue, PermissionError>) -> bool {
    matches!(answer, Ok(PermissionValue::Boolean(true)))
}

/// Whether a command's source holds the node: a player through `has`, anyone else by their
/// permission level.
pub fn allowed(host: &mut dyn ServerHost, source: &CommandSource, name: &str) -> bool {
    match source {
        CommandSource::Player { player, .. } => has(host, player.uuid(), name),
        other => other.permission().level() >= level(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a node collector was given.
    #[derive(Default)]
    struct Declared(Vec<(String, PermissionValueType, NodeDefault)>);

    impl PermissionNodes for Declared {
        fn add(
            &mut self,
            node: PermissionNode,
            default: NodeDefault,
        ) -> Result<(), PermissionError> {
            self.0.push((node.name, node.value_type, default));
            Ok(())
        }
    }

    fn level_default(level: i32) -> NodeDefault {
        NodeDefault::Level(PermissionLevel::from_level(level))
    }

    #[test]
    fn the_nodes_carry_the_lists_defaults_and_the_bypass_the_configured_level() {
        let mut declared = Declared::default();
        BYPASS_LEVEL.store(3, Ordering::Relaxed);
        declare_levels(&mut declared);
        BYPASS_LEVEL.store(DEFAULT_BYPASS_LEVEL, Ordering::Relaxed);
        let boolean = PermissionValueType::Boolean;
        let expected = [
            ("chat-guard.bypass", level_default(3)),
            ("chat-guard.alerts", level_default(3)),
            ("chat-guard.slowmode", level_default(3)),
            ("chat-guard.chatlock", level_default(3)),
            ("chat-guard.clearchat", level_default(3)),
            ("chat-guard.reload", level_default(3)),
        ];
        assert_eq!(declared.0.len(), expected.len());
        for (name, default) in expected {
            assert!(
                declared
                    .0
                    .iter()
                    .any(|d| d.0 == name && d.1 == boolean && d.2 == default),
                "{name}"
            );
        }
    }

    #[test]
    fn only_the_handlers_yes_grants_a_node() {
        assert!(granted(&Ok(PermissionValue::Boolean(true))));
        assert!(!granted(&Ok(PermissionValue::Boolean(false))));
        // An undeclared node or a server that hasn't gathered its nodes is no grant, whatever
        // the operator level.
        for failed in [
            PermissionError::NotInitialized,
            PermissionError::Unregistered,
            PermissionError::HandlerFailed,
        ] {
            assert!(!granted(&Err(failed)), "{failed:?}");
        }
    }

    #[test]
    fn the_bypass_level_follows_the_configuration() {
        assert_eq!(bypass_level_of(""), 2);
        assert_eq!(bypass_level_of("[staff]\nbypass_level = 1\n"), 1);
        assert_eq!(bypass_level_of("[staff]\nbypass_level = 0\n"), 0);
        // A file the mod refuses at start is read as the defaults there too.
        assert_eq!(bypass_level_of("[staff]\nbypass_level = \"x\"\n"), 2);
        assert!(matches!(default_of(5), NodeDefault::Nobody));
        assert_eq!(default_of(0), level_default(0));
    }
}
