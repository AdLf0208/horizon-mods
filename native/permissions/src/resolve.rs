//! How a player's answer is worked out from their roles and their own nodes: no host, no files,
//! so every rule here is tested on its own.
//!
//! Order, as LuckPerms resolves: the most specific matching node wins (the node itself, then the
//! longest `a.b.*`, then `*`); at the same specificity the player's own nodes beat their roles',
//! and a higher-weight role beats a lower one (then a nearer one beats one it inherits); a
//! negation beats a grant that ties with it. A Boolean answer is that result OR the node's
//! operator-level default: a role never takes away what an operator level grants.

use std::collections::{BTreeMap, HashSet};

use mod_api::{NodeDefault, PermissionError, PermissionNode, PermissionValue, PermissionValueType};

use crate::model::{DEFAULT_ROLE, Grant, MetaValue, Role, User};
use crate::text;

/// The mod's own nodes (phase 0's list).
pub const EDIT: &str = "permissions.edit";
pub const VIEW: &str = "permissions.view";
/// Setting a typed value (`meta set`/`unset`) or giving on a role that carries one: a value such
/// as `punishments.max-ban` is authority like a node, but has no Boolean to hold, so one node
/// stands for all of them. Level 4 by default: only the console, command blocks, level-4
/// operators and players it is granted to.
pub const META: &str = "permissions.meta";
pub const META_LEVEL: i32 = 4;
pub const WEIGHT: &str = "permissions.weight";
pub const PREFIX: &str = "permissions.prefix";
pub const SUFFIX: &str = "permissions.suffix";

/// How specific `pattern` is for `node`: None when it doesn't match, `u32::MAX` for the node
/// itself, the number of segments before `.*` for a wildcard, 0 for `*`.
pub fn specificity(pattern: &str, node: &str) -> Option<u32> {
    if pattern == node {
        return Some(u32::MAX);
    }
    if pattern == "*" {
        return Some(0);
    }
    let prefix = pattern.strip_suffix(".*")?;
    let rest = node.strip_prefix(prefix)?;
    rest.starts_with('.')
        .then(|| prefix.split('.').count() as u32)
}

/// Whether `pattern` may be stored: a node name, `*`, or a node name followed by `.*`.
pub fn valid_pattern(pattern: &str) -> bool {
    pattern == "*"
        || mod_api::check_node_name(pattern.strip_suffix(".*").unwrap_or(pattern)).is_ok()
}

/// One role a player holds, directly or through inheritance.
#[derive(Debug)]
pub struct Held<'a> {
    pub name: &'a str,
    pub role: &'a Role,
    /// 0 for a role held directly, 1 for its parents, and so on.
    pub depth: usize,
}

/// The roles `user` holds at `now`, each once, in the order they decide in: highest weight first,
/// then nearest, then by name. Roles that no longer exist are skipped; the `default` role, when
/// it exists, is everyone's.
pub fn held<'a>(roles: &'a BTreeMap<String, Role>, user: Option<&User>, now: u64) -> Vec<Held<'a>> {
    let mut queue: Vec<(&str, usize)> = user
        .into_iter()
        .flat_map(|u| u.roles.iter())
        .filter(|m| m.live(now))
        .map(|m| (m.role.as_str(), 0))
        .collect();
    if roles.contains_key(DEFAULT_ROLE) {
        queue.push((DEFAULT_ROLE, 0));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut i = 0;
    while i < queue.len() {
        let (name, depth) = queue[i];
        i += 1;
        let Some((name, role)) = roles.get_key_value(name) else {
            continue;
        };
        if !seen.insert(name.as_str()) {
            continue;
        }
        queue.extend(role.parents.iter().map(|p| (p.as_str(), depth + 1)));
        out.push(Held {
            name: name.as_str(),
            role,
            depth,
        });
    }
    out.sort_by(|a, b| {
        b.role
            .weight
            .cmp(&a.role.weight)
            .then(a.depth.cmp(&b.depth))
            .then(a.name.cmp(b.name))
    });
    out
}

/// What a player's own nodes and roles say of the Boolean node `node`: None when nothing matches.
pub fn resolve_bool(
    roles: &BTreeMap<String, Role>,
    user: Option<&User>,
    node: &str,
    now: u64,
) -> Option<bool> {
    // (specificity, holder rank: lower decides first, value). The weight is compared reversed,
    // never negated: `-i64::MIN` overflows.
    type Rank = (u8, std::cmp::Reverse<i64>, usize);
    let mut best: Option<(u32, Rank, bool)> = None;
    let mut consider = |grants: &[Grant], rank: Rank| {
        for grant in grants.iter().filter(|g| g.live(now)) {
            let Some(s) = specificity(&grant.node, node) else {
                continue;
            };
            let better = match best {
                None => true,
                Some((bs, br, bv)) => {
                    s > bs || (s == bs && (rank < br || (rank == br && bv && !grant.value)))
                }
            };
            if better {
                best = Some((s, rank, grant.value));
            }
        }
    };
    if let Some(user) = user {
        consider(&user.permissions, (0, std::cmp::Reverse(0), 0));
    }
    for h in held(roles, user, now) {
        consider(
            &h.role.permissions,
            (1, std::cmp::Reverse(h.role.weight), h.depth),
        );
    }
    best.map(|(_, _, value)| value)
}

/// The player's weight: the highest of the weights of the roles given to them (their temporary
/// ones while they last). A player given no role weighs their operator level x 10; neither the
/// `default` role, which is everyone's, nor a role only inherited counts as given.
pub fn weight(roles: &BTreeMap<String, Role>, user: Option<&User>, op_level: u8, now: u64) -> i64 {
    user.into_iter()
        .flat_map(|u| u.roles.iter())
        .filter(|m| m.live(now))
        .filter_map(|m| roles.get(&m.role))
        .map(|r| r.weight)
        .max()
        .unwrap_or_else(|| i64::from(op_level) * 10)
}

/// Whether the player holds `pattern` themselves, so may give it on: a node they hold, or a
/// wildcard they hold as that very wildcard (`*` covers `smp.*`; `smp.eco` doesn't). `by_level`
/// is the node's operator-level default met by the player's own level, for a node name (a
/// pattern with a `*` is never held by level).
pub fn holds(
    roles: &BTreeMap<String, Role>,
    user: Option<&User>,
    pattern: &str,
    by_level: bool,
    now: u64,
) -> bool {
    // As `answer` does for a node: roles never take away what the operator level gives.
    resolve_bool(roles, user, pattern, now) == Some(true) || (by_level && !pattern.ends_with('*'))
}

/// The first node that `role` and the roles it inherits grant (their live grants, not their
/// negations) which the player doesn't hold, as `holds` judges it: giving the role gives those on.
/// `by_level` says whether the player's operator level meets a node's default.
pub fn unheld_in_role(
    roles: &BTreeMap<String, Role>,
    user: Option<&User>,
    role: &str,
    by_level: impl Fn(&str) -> bool,
    now: u64,
) -> Option<String> {
    let mut queue = vec![role];
    let mut seen = HashSet::new();
    while let Some(name) = queue.pop() {
        let Some((name, r)) = roles.get_key_value(name) else {
            continue;
        };
        if !seen.insert(name.as_str()) {
            continue;
        }
        queue.extend(r.parents.iter().map(String::as_str));
        for grant in r.permissions.iter().filter(|g| g.value && g.live(now)) {
            if !holds(roles, user, &grant.node, by_level(&grant.node), now) {
                return Some(grant.node.clone());
            }
        }
    }
    None
}

/// Every node `role` and the roles it inherits grant, each once.
/// The keys of the typed values (`meta`) role `role` and the roles it inherits set: what giving
/// it on conveys besides nodes. Prefixes and suffixes are not among them.
pub fn meta_in_role(roles: &BTreeMap<String, Role>, role: &str) -> Vec<String> {
    let mut queue = vec![role];
    let mut seen = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    while let Some(name) = queue.pop() {
        let Some((name, r)) = roles.get_key_value(name) else {
            continue;
        };
        if !seen.insert(name.as_str()) {
            continue;
        }
        queue.extend(r.parents.iter().map(String::as_str));
        for key in r.meta.keys() {
            if !out.contains(key) {
                out.push(key.clone());
            }
        }
    }
    out
}

pub fn granted_in_role(roles: &BTreeMap<String, Role>, role: &str, now: u64) -> Vec<String> {
    let mut queue = vec![role];
    let mut seen = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    while let Some(name) = queue.pop() {
        let Some((name, r)) = roles.get_key_value(name) else {
            continue;
        };
        if !seen.insert(name.as_str()) {
            continue;
        }
        queue.extend(r.parents.iter().map(String::as_str));
        for grant in r.permissions.iter().filter(|g| g.value && g.live(now)) {
            if !out.contains(&grant.node) {
                out.push(grant.node.clone());
            }
        }
    }
    out
}

/// The player's prefix (or suffix): their own, else the highest-weight role's that sets one.
pub fn affix<'a>(
    roles: &'a BTreeMap<String, Role>,
    user: Option<&'a User>,
    suffix: bool,
    now: u64,
) -> Option<&'a str> {
    let pick = |prefix: &'a Option<String>, suffix_: &'a Option<String>| {
        if suffix {
            suffix_.as_deref()
        } else {
            prefix.as_deref()
        }
    };
    if let Some(own) = user.and_then(|u| pick(&u.prefix, &u.suffix)) {
        return Some(own);
    }
    held(roles, user, now)
        .into_iter()
        .find_map(|h| pick(&h.role.prefix, &h.role.suffix))
}

/// The value `key` has for the player: their own, else the highest-weight role's that sets it.
pub fn meta<'a>(
    roles: &'a BTreeMap<String, Role>,
    user: Option<&'a User>,
    key: &str,
    now: u64,
) -> Option<&'a MetaValue> {
    if let Some(own) = user.and_then(|u| u.meta.get(key)) {
        return Some(own);
    }
    held(roles, user, now)
        .into_iter()
        .find_map(|h| h.role.meta.get(key))
}

/// A stored value as the node's type; None when it can't be (a word for a number, a Boolean, or
/// a type this mod doesn't know).
fn typed(value: &MetaValue, ty: PermissionValueType) -> Option<PermissionValue> {
    Some(match (ty, value) {
        (PermissionValueType::Integer, MetaValue::Integer(v)) => PermissionValue::Integer(*v),
        (PermissionValueType::Integer, MetaValue::Text(t)) => {
            PermissionValue::Integer(t.trim().parse().ok()?)
        }
        (PermissionValueType::String, v) => PermissionValue::String(v.shown()),
        (PermissionValueType::Text, v) => PermissionValue::Text(text::line(&v.shown())),
        (PermissionValueType::Boolean, _) => return None,
        _ => return None,
    })
}

/// The handler's answer for `node`: what roles and the player's own nodes say, with the node's
/// default for the rest. `op_level` is the player's operator level, online or not.
pub fn answer(
    roles: &BTreeMap<String, Role>,
    user: Option<&User>,
    node: &PermissionNode,
    default: &NodeDefault,
    op_level: u8,
    now: u64,
) -> Result<PermissionValue, PermissionError> {
    // A value node's default is a value of its type; an operator level, nobody, a value of
    // another type or a default this mod doesn't know is refused.
    let fallback = || match default {
        NodeDefault::Value(v) if v.value_type() == node.value_type => Ok(v.clone()),
        NodeDefault::Level(_) | NodeDefault::Nobody | NodeDefault::Value(_) => {
            Err(PermissionError::WrongType)
        }
        _ => Err(PermissionError::WrongType),
    };
    match node.value_type {
        PermissionValueType::Boolean => {
            // The registry declares a Boolean node with an operator level or nobody; any other
            // default is refused before a role is asked, so it never turns into a grant.
            let by_level = match default {
                NodeDefault::Level(level) => op_level >= level.level(),
                NodeDefault::Nobody => false,
                NodeDefault::Value(_) => return Err(PermissionError::WrongType),
                _ => return Err(PermissionError::WrongType),
            };
            let by_role = resolve_bool(roles, user, &node.name, now) == Some(true);
            Ok(PermissionValue::Boolean(by_level || by_role))
        }
        PermissionValueType::Integer if node.name == WEIGHT => {
            let weight = weight(roles, user, op_level, now);
            Ok(PermissionValue::Integer(weight))
        }
        ty @ (PermissionValueType::Integer
        | PermissionValueType::String
        | PermissionValueType::Text)
            if node.name == PREFIX || node.name == SUFFIX =>
        {
            // A value that is set but can't be the node's type is refused: the default is for
            // a value that isn't set.
            match affix(roles, user, node.name == SUFFIX, now) {
                Some(written) => typed(&MetaValue::Text(written.to_owned()), ty)
                    .ok_or(PermissionError::WrongType),
                None => fallback(),
            }
        }
        ty @ (PermissionValueType::Integer
        | PermissionValueType::String
        | PermissionValueType::Text) => {
            match meta(roles, user, &node.name, now) {
                Some(value) => typed(value, ty).ok_or(PermissionError::WrongType),
                None => fallback(),
            }
        }
        _ => Err(PermissionError::WrongType),
    }
}

/// Who is making a change, for rank protection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Actor {
    /// The console, a command block or a level-4 operator.
    Bypass,
    /// A player of this weight.
    Weight(i64),
    /// A source whose rank can't be known (a function, which may run for a player): it outranks
    /// nobody, not even a negative weight.
    Untrusted,
}

impl Actor {
    /// Whether the actor may act on someone, or grant or edit a role, of `weight`: only below
    /// their own.
    pub fn outranks(self, weight: i64) -> bool {
        match self {
            Self::Bypass => true,
            Self::Weight(own) => weight < own,
            Self::Untrusted => false,
        }
    }
}

/// The longest a temporary role or node may last: 100 years.
pub const MAX_TEMPORARY: u64 = 100 * 365 * 86_400;

/// A duration as plugins write it, `1w2d3h4m5s` (any of them, in any order), in seconds.
pub fn parse_duration(written: &str) -> Option<u64> {
    let mut total: u64 = 0;
    let mut number = String::new();
    for c in written.trim().chars() {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        let unit = match c.to_ascii_lowercase() {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            'w' => 604_800,
            _ => return None,
        };
        let n: u64 = std::mem::take(&mut number).parse().ok()?;
        total = total.checked_add(n.checked_mul(unit)?)?;
    }
    (number.is_empty() && total > 0).then_some(total)
}

/// Seconds as `2d 3h`, the two largest units.
pub fn format_duration(seconds: u64) -> String {
    let units = [("d", 86_400), ("h", 3600), ("m", 60), ("s", 1)];
    let mut left = seconds;
    let parts: Vec<String> = units
        .iter()
        .filter_map(|(name, size)| {
            let n = left / size;
            left %= size;
            (n > 0).then(|| format!("{n}{name}"))
        })
        .take(2)
        .collect();
    if parts.is_empty() {
        "0s".into()
    } else {
        parts.join(" ")
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Config, Membership};
    use mod_api::PermissionLevel;

    const NOW: u64 = 1_000_000;

    fn user(roles: &[&str], nodes: &[&str]) -> User {
        User {
            roles: roles
                .iter()
                .map(|r| Membership {
                    role: (*r).into(),
                    expires: None,
                })
                .collect(),
            permissions: nodes.iter().map(|n| Grant::from_written(n)).collect(),
            ..User::default()
        }
    }

    fn role(weight: i64, parents: &[&str], nodes: &[&str]) -> Role {
        Role {
            weight,
            parents: parents.iter().map(|p| (*p).into()).collect(),
            permissions: nodes.iter().map(|n| Grant::from_written(n)).collect(),
            ..Role::default()
        }
    }

    fn bool_node(name: &str) -> PermissionNode {
        PermissionNode::new(name, PermissionValueType::Boolean)
    }

    fn level(l: i32) -> NodeDefault {
        NodeDefault::Level(PermissionLevel::from_level(l))
    }

    fn granted(
        roles: &BTreeMap<String, Role>,
        user: &User,
        node: &str,
        op: u8,
        default: NodeDefault,
    ) -> bool {
        answer(roles, Some(user), &bool_node(node), &default, op, NOW)
            == Ok(PermissionValue::Boolean(true))
    }

    #[test]
    fn a_role_conveys_the_values_it_inherits() {
        let mut roles = BTreeMap::new();
        let mut helper = Role::default();
        helper
            .meta
            .insert("punishments.max-ban".into(), crate::model::MetaValue::Integer(3600));
        roles.insert("helper".to_owned(), helper);
        let mut trainee = Role::default();
        trainee.parents.push("helper".into());
        roles.insert("trainee".to_owned(), trainee);
        roles.insert("plain".to_owned(), Role::default());
        assert_eq!(meta_in_role(&roles, "trainee"), ["punishments.max-ban"]);
        assert!(meta_in_role(&roles, "plain").is_empty());
    }

    #[test]
    fn inheritance_gives_a_role_its_parents_nodes() {
        let roles = Config::defaults().roles;
        let admin = user(&["admin"], &[]);
        // admin -> mod -> helper.
        assert_eq!(
            resolve_bool(&roles, Some(&admin), "punishments.warn", NOW),
            Some(true)
        );
        assert_eq!(
            resolve_bool(&roles, Some(&admin), "smp.eco", NOW),
            Some(true)
        );
        let helper = user(&["helper"], &[]);
        assert_eq!(
            resolve_bool(&roles, Some(&helper), "punishments.ban", NOW),
            None
        );
        let owner = user(&["owner"], &[]);
        assert_eq!(
            resolve_bool(&roles, Some(&owner), "anything.at.all", NOW),
            Some(true)
        );
    }

    #[test]
    fn wildcards_match_whole_segments_and_the_most_specific_node_wins() {
        assert_eq!(specificity("smp.*", "smp.eco"), Some(1));
        assert_eq!(specificity("smp.*", "smp.admin.claims"), Some(1));
        assert_eq!(specificity("smp.admin.*", "smp.admin.claims"), Some(2));
        assert_eq!(specificity("smp.*", "smpx.eco"), None);
        assert_eq!(specificity("smp.*", "smp"), None);
        assert_eq!(specificity("*", "smp"), Some(0));

        let roles: BTreeMap<String, Role> = [
            ("a".to_owned(), role(30, &[], &["smp.*", "-smp.admin.*"])),
            ("b".to_owned(), role(10, &[], &["smp.admin.homes"])),
        ]
        .into();
        let u = user(&["a", "b"], &[]);
        assert_eq!(resolve_bool(&roles, Some(&u), "smp.eco", NOW), Some(true));
        assert_eq!(
            resolve_bool(&roles, Some(&u), "smp.admin.claims", NOW),
            Some(false)
        );
        // The exact node of a lower role beats the higher role's wildcard.
        assert_eq!(
            resolve_bool(&roles, Some(&u), "smp.admin.homes", NOW),
            Some(true)
        );
    }

    #[test]
    fn negation_wins_a_tie_and_own_nodes_beat_roles() {
        let roles: BTreeMap<String, Role> = [
            ("x".to_owned(), role(10, &[], &["smp.eco"])),
            ("y".to_owned(), role(10, &[], &["-smp.eco"])),
            ("z".to_owned(), role(20, &[], &["smp.ledger"])),
        ]
        .into();
        let tie = user(&["x", "y"], &[]);
        assert_eq!(
            resolve_bool(&roles, Some(&tie), "smp.eco", NOW),
            Some(false)
        );
        let same_holder = user(&[], &["smp.eco", "-smp.eco"]);
        assert_eq!(
            resolve_bool(&roles, Some(&same_holder), "smp.eco", NOW),
            Some(false)
        );
        let own = user(&["z"], &["-smp.ledger"]);
        assert_eq!(
            resolve_bool(&roles, Some(&own), "smp.ledger", NOW),
            Some(false)
        );
        let own_grant = user(&["y"], &["smp.eco"]);
        assert_eq!(
            resolve_bool(&roles, Some(&own_grant), "smp.eco", NOW),
            Some(true)
        );
        // A higher-weight role decides over a lower one.
        let roles: BTreeMap<String, Role> = [
            ("low".to_owned(), role(10, &[], &["smp.eco"])),
            ("high".to_owned(), role(20, &[], &["-smp.eco"])),
        ]
        .into();
        assert_eq!(
            resolve_bool(&roles, Some(&user(&["low", "high"], &[])), "smp.eco", NOW),
            Some(false)
        );
    }

    #[test]
    fn the_extreme_weights_order_without_overflow() {
        let roles: BTreeMap<String, Role> = [
            ("floor".to_owned(), role(i64::MIN, &[], &["smp.eco"])),
            ("ceiling".to_owned(), role(i64::MAX, &[], &["-smp.eco"])),
        ]
        .into();
        // The heavier role decides, at either end of the range.
        assert_eq!(
            resolve_bool(&roles, Some(&user(&["floor", "ceiling"], &[])), "smp.eco", NOW),
            Some(false)
        );
        let roles: BTreeMap<String, Role> = [
            ("floor".to_owned(), role(i64::MIN, &[], &["-smp.eco"])),
            ("zero".to_owned(), role(0, &[], &["smp.eco"])),
        ]
        .into();
        assert_eq!(
            resolve_bool(&roles, Some(&user(&["floor", "zero"], &[])), "smp.eco", NOW),
            Some(true)
        );
    }

    #[test]
    fn temporary_roles_and_nodes_stop_counting_when_they_expire() {
        let roles = Config::defaults().roles;
        let mut u = user(&[], &[]);
        u.roles.push(Membership {
            role: "helper".into(),
            expires: Some(NOW + 60),
        });
        u.permissions
            .push(Grant::new("smp.eco", true, Some(NOW + 10)));
        assert_eq!(
            resolve_bool(&roles, Some(&u), "punishments.warn", NOW),
            Some(true)
        );
        assert_eq!(resolve_bool(&roles, Some(&u), "smp.eco", NOW), Some(true));
        assert_eq!(resolve_bool(&roles, Some(&u), "smp.eco", NOW + 10), None);
        assert_eq!(
            resolve_bool(&roles, Some(&u), "punishments.warn", NOW + 60),
            None
        );
        assert_eq!(weight(&roles, Some(&u), 0, NOW + 60), 0);
        assert_eq!(u.next_expiry(), Some(NOW + 10));
        assert!(u.prune(NOW + 10));
        assert_eq!(u.permissions.len(), 0);
        assert_eq!(u.roles.len(), 1);
    }

    #[test]
    fn a_weight_is_the_highest_role_given_not_one_inherited_or_everyones() {
        let mut roles = Config::defaults().roles;
        // A role everyone has, heavier than what a player was given.
        roles.insert(DEFAULT_ROLE.into(), role(50, &[], &[]));
        // Given `mod`(20), who inherits `helper`(10); an op level of 3 doesn't count with a role.
        assert_eq!(weight(&roles, Some(&user(&["mod"], &[])), 3, NOW), 20);
        // Given only a light role that inherits a heavy one: the weight is the given role's.
        roles.insert("trainee".into(), role(5, &["admin"], &[]));
        assert_eq!(weight(&roles, Some(&user(&["trainee"], &[])), 0, NOW), 5);
        // No role given: the level x 10, whatever `default` weighs.
        assert_eq!(weight(&roles, Some(&user(&[], &[])), 3, NOW), 30);
        assert_eq!(weight(&roles, None, 0, NOW), 0);
        // A role that no longer exists isn't given.
        assert_eq!(weight(&roles, Some(&user(&["gone"], &[])), 2, NOW), 20);
    }

    #[test]
    fn a_player_can_only_give_on_what_they_hold() {
        let roles = Config::defaults().roles;
        let moderator = user(&["mod"], &[]);
        // A Mod inherits Helper's nodes and holds their own, but not `*` or the purge nodes.
        assert!(holds(
            &roles,
            Some(&moderator),
            "punishments.warn",
            false,
            NOW
        ));
        assert!(holds(
            &roles,
            Some(&moderator),
            "punishments.ban",
            false,
            NOW
        ));
        assert!(!holds(&roles, Some(&moderator), "*", false, NOW));
        assert!(!holds(&roles, Some(&moderator), "smp.*", false, NOW));
        assert!(!holds(
            &roles,
            Some(&moderator),
            "blocklog.purge",
            false,
            NOW
        ));
        // `smp.*` covers `smp.eco`, but holding `smp.eco` doesn't give `smp.*`.
        let admin = user(&["admin"], &[]);
        assert!(holds(&roles, Some(&admin), "smp.*", false, NOW));
        assert!(holds(&roles, Some(&admin), "smp.eco", false, NOW));
        assert!(!holds(&roles, Some(&admin), "*", false, NOW));
        let one = user(&[], &["smp.eco"]);
        assert!(holds(&roles, Some(&one), "smp.eco", false, NOW));
        assert!(!holds(&roles, Some(&one), "smp.*", false, NOW));
        // The owner holds `*`.
        assert!(holds(&roles, Some(&user(&["owner"], &[])), "*", false, NOW));
        // A roleless operator holds a node of their level, never a wildcard.
        let op = user(&[], &[]);
        assert!(holds(&roles, Some(&op), "punishments.kick", true, NOW));
        assert!(!holds(&roles, Some(&op), "*", true, NOW));
        assert!(!holds(&roles, Some(&op), "smp.*", true, NOW));
        assert!(!holds(&roles, Some(&op), "punishments.kick", false, NOW));
    }

    #[test]
    fn giving_a_role_gives_on_every_node_it_and_its_parents_grant() {
        let mut roles = Config::defaults().roles;
        // `helper` (10) made to inherit a role that grants `*`.
        roles.insert("wild".into(), role(1, &[], &["*", "-smp.ban"]));
        roles.get_mut("helper").unwrap().parents.push("wild".into());
        // A player holding each of Helper's own nodes, and nothing else.
        let own: Vec<String> = roles["helper"]
            .permissions
            .iter()
            .map(|g| g.node.clone())
            .collect();
        let own: Vec<&str> = own.iter().map(String::as_str).collect();
        let giver = user(&[], &own);
        assert_eq!(
            unheld_in_role(&roles, Some(&giver), "helper", |_| false, NOW).as_deref(),
            Some("*")
        );
        // Without it, they hold everything Helper gives; negations give nothing.
        roles.get_mut("helper").unwrap().parents.clear();
        assert_eq!(
            unheld_in_role(&roles, Some(&giver), "helper", |_| false, NOW),
            None
        );
        // A node held by operator level counts as held.
        let plain = user(&[], &[]);
        assert_eq!(
            unheld_in_role(&roles, Some(&plain), "wild", |_| true, NOW).as_deref(),
            Some("*"),
            "a wildcard is never held by level"
        );
    }

    #[test]
    fn an_operator_level_grants_whatever_roles_say() {
        let roles: BTreeMap<String, Role> = [(
            "muted".to_owned(),
            role(5, &[], &["-punishments.kick", "-staff-tools.report"]),
        )]
        .into();
        let u = user(&["muted"], &[]);
        // A level-3 operator keeps a level-3 node a role negates.
        assert!(granted(&roles, &u, "punishments.kick", 3, level(3)));
        assert!(!granted(&roles, &u, "punishments.kick", 2, level(3)));
        // A level-0 node is everyone's.
        assert!(granted(&roles, &u, "staff-tools.report", 0, level(0)));
        // Nobody: only a role grants it.
        let plain = user(&[], &[]);
        assert!(!granted(
            &roles,
            &plain,
            "anti-xray.bypass",
            4,
            NodeDefault::Nobody
        ));
        let defaults = Config::defaults().roles;
        assert!(granted(
            &defaults,
            &user(&["admin"], &[]),
            "anti-xray.bypass",
            0,
            NodeDefault::Nobody
        ));
    }

    #[test]
    fn a_boolean_node_with_a_value_default_is_refused_not_granted() {
        let roles = Config::defaults().roles;
        let owner = user(&["owner"], &[]);
        // Even a role that grants `*` doesn't turn a default the registry refuses into a grant.
        for default in [
            NodeDefault::Value(PermissionValue::Boolean(true)),
            NodeDefault::Value(PermissionValue::Integer(1)),
        ] {
            assert_eq!(
                answer(&roles, Some(&owner), &bool_node("smp.eco"), &default, 4, NOW),
                Err(PermissionError::WrongType)
            );
        }
        // A value node with an operator-level default has no value to fall back on.
        let int = PermissionNode::new("smp.homes", PermissionValueType::Integer);
        assert_eq!(
            answer(&roles, Some(&owner), &int, &level(0), 4, NOW),
            Err(PermissionError::WrongType)
        );
    }

    #[test]
    fn a_configured_value_that_does_not_convert_is_refused_not_defaulted() {
        let mut roles = Config::defaults().roles;
        roles
            .get_mut("helper")
            .unwrap()
            .meta
            .insert("punishments.max-mute".into(), MetaValue::Text("an hour".into()));
        let int = PermissionNode::new("punishments.max-mute", PermissionValueType::Integer);
        let unset = NodeDefault::Value(PermissionValue::Integer(-1));
        // A damaged cap would otherwise read as the default: no cap at all.
        assert_eq!(
            answer(&roles, Some(&user(&["helper"], &[])), &int, &unset, 0, NOW),
            Err(PermissionError::WrongType)
        );
        // Nothing set: the default.
        assert_eq!(
            answer(&roles, Some(&user(&[], &[])), &int, &unset, 0, NOW),
            Ok(PermissionValue::Integer(-1))
        );
        // A prefix asked as an integer.
        let prefix = PermissionNode::new(PREFIX, PermissionValueType::Integer);
        let zero = NodeDefault::Value(PermissionValue::Integer(0));
        assert_eq!(
            answer(&roles, Some(&user(&["helper"], &[])), &prefix, &zero, 0, NOW),
            Err(PermissionError::WrongType)
        );
    }

    #[test]
    fn values_come_from_the_highest_weight_role_that_sets_them() {
        let roles = Config::defaults().roles;
        let int = |name: &str| PermissionNode::new(name, PermissionValueType::Integer);
        let unset = NodeDefault::Value(PermissionValue::Integer(-1));
        let ask = |u: &User, name: &str| answer(&roles, Some(u), &int(name), &unset, 0, NOW);
        let helper = user(&["helper"], &[]);
        let moderator = user(&["mod"], &[]);
        let admin = user(&["admin"], &[]);
        assert_eq!(
            ask(&helper, "punishments.max-mute"),
            Ok(PermissionValue::Integer(3600))
        );
        assert_eq!(
            ask(&moderator, "punishments.max-mute"),
            Ok(PermissionValue::Integer(-1))
        );
        assert_eq!(
            ask(&moderator, "punishments.max-ban"),
            Ok(PermissionValue::Integer(604_800))
        );
        assert_eq!(
            ask(&admin, "punishments.max-ban"),
            Ok(PermissionValue::Integer(-1))
        );
        assert_eq!(
            ask(&user(&[], &[]), "punishments.max-ban"),
            Ok(PermissionValue::Integer(-1))
        );
        let mut own = user(&["helper"], &[]);
        own.meta
            .insert("punishments.max-mute".into(), MetaValue::Integer(60));
        assert_eq!(
            ask(&own, "punishments.max-mute"),
            Ok(PermissionValue::Integer(60))
        );

        let zero = NodeDefault::Value(PermissionValue::Integer(0));
        assert_eq!(
            answer(
                &roles,
                Some(&user(&["helper", "admin"], &[])),
                &int(WEIGHT),
                &zero,
                0,
                NOW
            ),
            Ok(PermissionValue::Integer(30))
        );
        let prefix = PermissionNode::new(PREFIX, PermissionValueType::Text);
        let empty = NodeDefault::Value(PermissionValue::Text(mod_api::Text::literal("")));
        assert_eq!(
            answer(&roles, Some(&admin), &prefix, &empty, 0, NOW),
            Ok(PermissionValue::Text(text::line("&c[Admin] ")))
        );
        assert_eq!(affix(&roles, Some(&admin), true, NOW), None);
    }

    #[test]
    fn rank_needs_a_weight_strictly_above_with_operator_levels_for_the_roleless() {
        let roles = Config::defaults().roles;
        let node = PermissionNode::new(WEIGHT, PermissionValueType::Integer);
        let zero = NodeDefault::Value(PermissionValue::Integer(0));
        let weighs = |held: &[&str], op_level: u8| {
            let u = user(held, &[]);
            match answer(&roles, Some(&u), &node, &zero, op_level, NOW) {
                Ok(PermissionValue::Integer(w)) => w,
                other => panic!("{other:?}"),
            }
        };
        let (op3, plain) = (weighs(&[], 3), weighs(&[], 0));
        assert_eq!((op3, plain, weighs(&[], 4)), (30, 0, 40));
        assert!(Actor::Weight(op3).outranks(plain));
        // A Mod (20) may not act on an operator of level 4 who has no role.
        assert_eq!(weighs(&["mod"], 0), 20);
        assert!(!Actor::Weight(weighs(&["mod"], 0)).outranks(weighs(&[], 4)));
        // Equal weights: refused.
        assert!(!Actor::Weight(op3).outranks(weighs(&["admin"], 0)));
        assert!(!Actor::Weight(plain).outranks(plain));
        // A role's weight counts, whatever the operator level.
        assert_eq!(weighs(&["helper"], 4), 10);
    }

    #[test]
    fn durations_read_as_plugins_write_them() {
        assert_eq!(parse_duration("1d12h"), Some(129_600));
        assert_eq!(parse_duration("30m"), Some(1800));
        assert_eq!(parse_duration("2w"), Some(1_209_600));
        assert_eq!(parse_duration("10"), None);
        assert_eq!(parse_duration("5x"), None);
        assert_eq!(format_duration(129_600 + 61), "1d 12h");
    }
}
