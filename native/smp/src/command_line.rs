//! The command usages shown in the player's tree, and who may run each: a level, or a permission node.

use std::sync::OnceLock;

use crate::perm_glue;
use crate::smp_perm::{self, May};
use mod_api::{Command, NodeCommand};

/// A usage, and the node that decides who may run it (None: its level, 0).
pub struct Usage {
    pub command: Command,
    pub may: Option<May>,
}

impl Usage {
    /// A usage every player may run.
    pub fn new(usage: &str) -> Self {
        Self {
            command: Command::new(usage),
            may: None,
        }
    }
    /// A usage behind `may`; without a permission handler, operators of its level.
    pub fn node(usage: &str, may: May) -> Self {
        Self {
            command: Command::op(usage, smp_perm::LEVEL),
            may: Some(may),
        }
    }
}

fn usages() -> &'static [Usage] {
    static USAGES: OnceLock<Vec<Usage>> = OnceLock::new();
    USAGES.get_or_init(|| {
        let mut usages = Vec::new();
        crate::glue::commands(&mut usages);
        crate::ping_glue::commands(&mut usages);
        usages
    })
}

/// Whether the usage's command word is one of `words`.
pub fn is_one_of(usage: &str, words: &[&str]) -> bool {
    usage
        .split(' ')
        .next()
        .is_some_and(|word| words.contains(&word))
}

/// The usages every player may run (`register_commands`).
pub fn registered(commands: &mut Vec<Command>) {
    let open = usages().iter().filter(|u| u.may.is_none());
    commands.extend(open.map(|u| u.command.clone()));
}

/// The usages a node decides (`register_node_commands`).
pub fn registered_nodes(commands: &mut Vec<NodeCommand>) {
    commands.extend(usages().iter().filter_map(|u| {
        let node = perm_glue::node(u.may?);
        Some(u.command.clone().with_node(&node))
    }));
}

/// The matching usage with the most leading literals controls permission.
/// When the input fits no usage, an accessible root still lets SMP report
/// its own usage error. `holds` is asked about a node only where it decides:
/// the engine asks its own gate after this hook, so a node is checked here.
pub fn player_can_dispatch(line: &str, permission: u8, holds: &mut dyn FnMut(May) -> bool) -> bool {
    let words: Vec<_> = line.split(' ').collect();
    let Some(root) = words.first() else {
        return false;
    };
    let of_root = usages()
        .iter()
        .filter(|u| u.command.usage.split_whitespace().next() == Some(root));
    let mut best: Option<(usize, &Usage)> = None;
    for u in of_root.clone() {
        let usage: Vec<_> = u.command.usage.split_whitespace().collect();
        let literals = usage
            .iter()
            .take_while(|w| !w.starts_with(['<', '[']))
            .count();
        let required = usage.iter().filter(|w| !w.starts_with('[')).count();
        let greedy = usage
            .last()
            .is_some_and(|w| w.ends_with(":text>") || w.ends_with(":text]"));
        if words.len() >= required
            && (words.len() <= usage.len() || greedy)
            && usage.get(..literals) == words.get(..literals)
            && best.is_none_or(|(count, _)| literals > count)
        {
            best = Some((literals, u));
        }
    }
    let mut allows = |u: &Usage| match u.may {
        Some(may) => holds(may),
        None => u.command.level <= permission,
    };
    match best {
        Some((_, u)) => allows(u),
        None => of_root.into_iter().any(allows),
    }
}

#[cfg(test)]
mod tests {
    use super::player_can_dispatch;
    use crate::smp_perm::{Grants, May};

    fn with(line: &str, grants: Grants) -> bool {
        player_can_dispatch(line, 0, &mut |may| grants.has(may))
    }

    #[test]
    fn player_commands_keep_smp_parsing_and_each_subcommand_asks_its_node() {
        assert!(with("pay Alex 2147483648", Grants::NONE));
        assert!(with("pay Alex", Grants::NONE));
        assert!(with("eco stats", Grants::NONE));
        assert!(!with("say hello", Grants::at_level(4)));
        // A level alone opens no gated usage: the node's answer does.
        let give = "eco give Alex 2147483648 event prize";
        assert!(!player_can_dispatch(give, 4, &mut |_| false));
        assert!(with(give, Grants::NONE.with(May::Eco)));

        let warps = Grants::NONE.with(May::WarpManage);
        assert!(with("setwarp base", warps) && with("delwarp base", warps));
        assert!(!with("setspawn", warps));
        assert!(with("setspawn", Grants::NONE.with(May::SetSpawn)));
        // `/nick <name>` is everyone's, `/nick <player> <nick>` a node's.
        assert!(with("nick", Grants::NONE));
        assert!(with("nick off", Grants::NONE));
        assert!(with("nick Sunny", Grants::NONE));
        assert!(!with("nick Steve Sunny", Grants::NONE));
        assert!(with("nick Steve Sunny", Grants::NONE.with(May::NickOthers)));
        let homes = Grants::NONE.with(May::AdminHomes);
        assert!(with("smpadmin homes Steve", homes));
        assert!(with("smpadmin teamhomes Reds", homes));
        assert!(!with(
            "smpadmin teamhomes Reds",
            Grants::NONE.with(May::AdminClaims)
        ));
        assert!(!with("smpadmin claims Steve", homes));
        assert!(!with("ledger", homes) && !with("smp off", homes));
        assert!(with("smp off", Grants::NONE.with(May::Switch)));
    }

    #[test]
    fn team_commands_are_everyones_but_the_spy_and_admin_ones_ask_their_nodes() {
        for line in [
            "team create Reds",
            "team home base",
            "team promote Steve",
            "team prefix off",
            "tc hello",
            "claim trust-team true",
        ] {
            assert!(with(line, Grants::NONE), "{line}");
        }
        assert!(!with("teamspy", Grants::NONE));
        assert!(with("teamspy", Grants::NONE.with(May::TeamSpy)));
        let admin = Grants::NONE.with(May::AdminTeams);
        assert!(with("smpadmin team Reds disband", admin));
        assert!(with("smpadmin team Reds transfer Steve", admin));
        assert!(!with(
            "smpadmin team Reds disband",
            Grants::NONE.with(May::AdminClaims)
        ));
        assert!(!with("smpadmin claims Steve", admin));
    }

    #[test]
    fn what_staff_tools_took_is_not_the_smps() {
        for line in [
            "vanish",
            "vanish list",
            "invsee Alex",
            "endersee Alex",
            "report Alex grief",
            "reports",
        ] {
            assert!(!with(line, Grants::at_level(4)), "{line}");
        }
        let mut roots = Vec::new();
        super::registered(&mut roots);
        let mut nodes = Vec::new();
        super::registered_nodes(&mut nodes);
        let usages: Vec<&str> = roots
            .iter()
            .chain(nodes.iter().map(|n| &n.command))
            .map(|c| c.usage.as_str())
            .collect();
        for gone in [
            "vanish",
            "invsee",
            "endersee",
            "report ",
            "reports",
            "smpadmin lastpos",
        ] {
            assert!(!usages.iter().any(|u| u.starts_with(gone)), "{gone}");
        }
    }

    #[test]
    fn registered_usages_have_no_conflicting_argument_kinds() {
        use std::collections::BTreeMap;

        let mut roots = Vec::new();
        super::registered(&mut roots);
        let mut nodes = Vec::new();
        super::registered_nodes(&mut nodes);
        let usages: Vec<&str> = roots
            .iter()
            .chain(nodes.iter().map(|n| &n.command))
            .map(|c| c.usage.as_str())
            .collect();

        // Mirrors Horizon's command_tree_accepting rule: two usages sharing a prefix
        // must not bind the same child name to different node kinds/types.
        let mut seen: BTreeMap<Vec<String>, (String, &str)> = BTreeMap::new();
        for usage in &usages {
            let mut path = Vec::new();
            for word in usage.split_whitespace() {
                let (name, kind) = if let Some(inner) = word
                    .strip_prefix('<')
                    .and_then(|w| w.strip_suffix('>'))
                    .or_else(|| word.strip_prefix('[').and_then(|w| w.strip_suffix(']')))
                {
                    let (n, k) = inner
                        .split_once(':')
                        .unwrap_or_else(|| panic!("malformed arg in `{usage}`: `{word}`"));
                    (n.to_owned(), format!("arg:{k}"))
                } else {
                    (word.to_owned(), "literal".to_owned())
                };
                path.push(name);
                if let Some((prev_kind, prev_usage)) = seen.get(&path) {
                    assert_eq!(
                        prev_kind, &kind,
                        "usage `{usage}` conflicts with `{prev_usage}` at path {path:?}: `{kind}` vs `{prev_kind}`"
                    );
                } else {
                    seen.insert(path.clone(), (kind, *usage));
                }
            }
        }

        assert!(usages.iter().all(|u| !u.contains("item:word")));
        assert!(usages.iter().all(|u| !u.contains("player:word")));
        assert!(usages.iter().all(|u| !u.contains("part:word")));
        for root in ["market", "shop", "orders", "order", "ah"] {
            for suffix in ["search", "search <words:text>"] {
                let usage = format!("{root} {suffix}");
                assert!(usages.contains(&usage.as_str()), "{usage}");
            }
        }
        for root in ["market", "shop"] {
            assert!(usages.contains(&format!("{root} <item:item>").as_str()));
        }
        for root in ["market", "shop", "orders", "order"] {
            for action in ["mine", "mail"] {
                assert!(usages.contains(&format!("{root} {action}").as_str()));
            }
        }
        for side in ["buy", "sell"] {
            for item in ["<item:item>", "hand"] {
                let usage = format!("order {side} {item} <count:integer> <price:integer>");
                assert!(usages.contains(&usage.as_str()), "{usage}");
            }
        }
        for part in std::iter::once("all").chain(crate::smp_switch::Part::ALL.map(|p| p.name())) {
            let on = format!("smp on {part}");
            let off = format!("smp off {part} [reason:text]");
            assert!(usages.contains(&on.as_str()), "{on}");
            assert!(usages.contains(&off.as_str()), "{off}");
        }
        for help in [
            "balance help",
            "bal help",
            "pay help",
            "baltop help",
            "worth help",
            "sell help",
            "buy help",
            "shop help",
            "market help",
            "orders help",
            "order help",
            "trade help",
            "coinflip help",
            "lottery help",
            "casino help",
            "home help",
            "sethome help",
            "delhome help",
            "warp help",
            "setwarp help",
            "delwarp help",
            "tpa help",
            "tpahere help",
            "claim help",
            "trust help",
            "untrust help",
            "sidebar help",
            "nick help",
            "realname help",
            "ah help",
            "eco help",
            "money help",
            "ledger help",
            "smp help",
            "smpadmin help",
            "pingsound help",
        ] {
            assert!(usages.contains(&help), "missing `{help}`");
        }
        assert!(usages.contains(&"nick <name:word>"));
        assert!(usages.contains(&"nick <player:player_name> <nick:word>"));
    }
}
