//! The changes `/perm` and the menus make, on the roles and a player's settings, with rank
//! protection: nobody changes a player, or changes or gives a role, at or above their own weight
//! (the console, command blocks and level-4 operators excepted).

use std::collections::BTreeMap;

use crate::model::{Config, Grant, MetaValue, Role, Track, User, valid_name};
use crate::resolve::{self, Actor};

/// A message key and its arguments: what a change answers, done or refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub key: &'static str,
    pub args: Vec<(&'static str, String)>,
}

pub fn said(key: &'static str, args: &[(&'static str, &str)]) -> Said {
    Said {
        key,
        args: args.iter().map(|(k, v)| (*k, (*v).to_owned())).collect(),
    }
}

pub type Edit = Result<Said, Said>;

fn own(actor: Actor) -> String {
    match actor {
        Actor::Bypass => "console".into(),
        Actor::Weight(w) => w.to_string(),
        Actor::Untrusted => "unknown".into(),
    }
}

/// Refuses a change to a player of `weight` the actor doesn't outrank.
pub fn guard_player(actor: Actor, player: &str, weight: i64) -> Result<(), Said> {
    if actor.outranks(weight) {
        Ok(())
    } else {
        Err(said(
            "rank-player",
            &[
                ("player", player),
                ("weight", &weight.to_string()),
                ("own", &own(actor)),
            ],
        ))
    }
}

/// The role `name`, when the actor outranks it.
pub fn guard_role<'a>(config: &'a Config, actor: Actor, name: &str) -> Result<&'a Role, Said> {
    let role = config
        .roles
        .get(name)
        .ok_or_else(|| said("unknown-role", &[("role", name)]))?;
    if actor.outranks(role.weight) {
        Ok(role)
    } else {
        Err(said(
            "rank-role",
            &[
                ("role", name),
                ("weight", &role.weight.to_string()),
                ("own", &own(actor)),
            ],
        ))
    }
}

/// The role `name`, when the actor outranks it and every role it inherits: giving or linking a
/// role gives what its whole line grants, so a light role inheriting a heavy one is the heavy
/// one's to give.
pub fn guard_closure<'a>(config: &'a Config, actor: Actor, name: &str) -> Result<&'a Role, Said> {
    let role = guard_role(config, actor, name)?;
    for ancestor in ancestors(config, name) {
        guard_role(config, actor, ancestor)?;
    }
    Ok(role)
}

/// The roles `name` inherits, through any number of parents, each once (not `name` itself).
pub fn ancestors<'a>(config: &'a Config, name: &str) -> Vec<&'a str> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut stack: Vec<&str> = config
        .roles
        .get(name)
        .map(|r| r.parents.iter().map(String::as_str).collect())
        .unwrap_or_default();
    while let Some(r) = stack.pop() {
        if r == name || !seen.insert(r) {
            continue;
        }
        if let Some((key, role)) = config.roles.get_key_value(r) {
            out.push(key.as_str());
            stack.extend(role.parents.iter().map(String::as_str));
        }
    }
    out
}

/// The expiry of a grant made now for `secs` seconds, with its length: refused when it is longer
/// than `resolve::MAX_TEMPORARY` or would overflow the clock.
pub fn expiry(now: u64, secs: u64) -> Result<(u64, u64), Said> {
    match now.checked_add(secs) {
        Some(at) if secs <= resolve::MAX_TEMPORARY && i64::try_from(at).is_ok() => Ok((at, secs)),
        _ => Err(said(
            "duration-too-long",
            &[("duration", &resolve::format_duration(secs))],
        )),
    }
}

/// Grants or negates `node` (replacing whatever the holder had for it).
pub fn set_node(
    grants: &mut Vec<Grant>,
    target: &str,
    node: &str,
    value: bool,
    expires: Option<(u64, u64)>,
) -> Said {
    grants.retain(|g| g.node != node);
    grants.push(Grant::new(node, value, expires.map(|(at, _)| at)));
    let until = expires.map_or(String::new(), |(_, secs)| {
        format!(" for {}", resolve::format_duration(secs))
    });
    said(
        "set",
        &[
            ("target", target),
            ("node", node),
            ("value", &value.to_string()),
            ("until", &until),
        ],
    )
}

pub fn unset_node(grants: &mut Vec<Grant>, target: &str, node: &str) -> Edit {
    let before = grants.len();
    grants.retain(|g| g.node != node);
    if grants.len() == before {
        Err(said("not-set", &[("target", target), ("node", node)]))
    } else {
        Ok(said("unset", &[("target", target), ("node", node)]))
    }
}

pub fn set_meta(
    meta: &mut BTreeMap<String, MetaValue>,
    target: &str,
    key: &str,
    value: &str,
) -> Said {
    meta.insert(key.to_owned(), MetaValue::parse(value));
    said(
        "meta-set",
        &[("target", target), ("key", key), ("value", value)],
    )
}

/// Gives `user` the role `role`, until `expires` (with its length) if temporary.
pub fn add_role(
    config: &Config,
    user: &mut User,
    actor: Actor,
    role: &str,
    expires: Option<(u64, u64)>,
    now: u64,
) -> Edit {
    guard_closure(config, actor, role)?;
    let target = user.name.clone();
    if let Some(m) = user
        .roles
        .iter_mut()
        .find(|m| m.role == role && m.live(now))
    {
        // A permanent role stays permanent; a temporary one may be made permanent or longer.
        let longer = match (m.expires, expires) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(old), Some((new, _))) => new > old,
        };
        if !longer {
            return Err(said(
                "parent-already",
                &[("target", &target), ("role", role)],
            ));
        }
        m.expires = expires.map(|(at, _)| at);
    } else {
        user.roles.retain(|m| m.role != role);
        user.roles.push(crate::model::Membership {
            role: role.to_owned(),
            expires: expires.map(|(at, _)| at),
        });
    }
    let until = expires.map_or(String::new(), |(_, secs)| {
        format!(" for {}", resolve::format_duration(secs))
    });
    Ok(said(
        "parent-added",
        &[("target", &target), ("role", role), ("until", &until)],
    ))
}

pub fn remove_role(config: &Config, user: &mut User, actor: Actor, role: &str) -> Edit {
    if config.roles.contains_key(role) {
        guard_role(config, actor, role)?;
    }
    let before = user.roles.len();
    user.roles.retain(|m| m.role != role);
    if user.roles.len() == before {
        return Err(said(
            "parent-missing",
            &[("target", &user.name), ("role", role)],
        ));
    }
    Ok(said(
        "parent-removed",
        &[("target", &user.name), ("role", role)],
    ))
}

/// Moves `user` one role up (`up`) or down `track`: the role of the track they hold is swapped for
/// the next one; someone on none of it gets its first role, and demoting from the first role takes
/// it away.
pub fn move_on_track(
    config: &Config,
    user: &mut User,
    actor: Actor,
    track: &str,
    up: bool,
    now: u64,
) -> Edit {
    let ladder = &config
        .tracks
        .get(track)
        .ok_or_else(|| said("unknown-track", &[("track", track)]))?
        .roles;
    let on: Vec<usize> = ladder
        .iter()
        .enumerate()
        .filter(|(_, r)| user.roles.iter().any(|m| &m.role == *r && m.live(now)))
        .map(|(i, _)| i)
        .collect();
    let name = user.name.clone();
    if on.len() > 1 {
        let roles: Vec<&str> = on.iter().map(|i| ladder[*i].as_str()).collect();
        return Err(said(
            "track-ambiguous",
            &[
                ("player", &name),
                ("track", track),
                ("roles", &roles.join(", ")),
            ],
        ));
    }
    let from = on.first().copied();
    let to = match (from, up) {
        (None, true) => Some(0),
        (None, false) => return Err(said("track-bottom", &[("player", &name), ("track", track)])),
        (Some(i), true) if i + 1 >= ladder.len() => {
            return Err(said("track-top", &[("player", &name), ("track", track)]));
        }
        (Some(i), true) => Some(i + 1),
        (Some(0), false) => None,
        (Some(i), false) => Some(i - 1),
    };
    if let Some(i) = from {
        guard_role(config, actor, &ladder[i])?;
    }
    if let Some(i) = to {
        guard_closure(config, actor, &ladder[i])?;
    }
    if let Some(i) = from {
        user.roles.retain(|m| m.role != ladder[i]);
    }
    if let Some(i) = to {
        user.roles.push(crate::model::Membership {
            role: ladder[i].clone(),
            expires: None,
        });
    }
    let none = "-".to_owned();
    let from = from.map_or(&none, |i| &ladder[i]);
    let to = to.map_or(&none, |i| &ladder[i]);
    Ok(said(
        if up { "promoted" } else { "demoted" },
        &[
            ("player", &name),
            ("track", track),
            ("from", from),
            ("to", to),
        ],
    ))
}

pub fn create_role(config: &mut Config, actor: Actor, name: &str, weight: i64) -> Edit {
    if !valid_name(name) {
        return Err(said("bad-name", &[]));
    }
    if config.roles.contains_key(name) {
        return Err(said("role-exists", &[("role", name)]));
    }
    if !actor.outranks(weight) {
        return Err(said(
            "rank-weight",
            &[("weight", &weight.to_string()), ("own", &own(actor))],
        ));
    }
    config.roles.insert(
        name.to_owned(),
        Role {
            weight,
            ..Role::default()
        },
    );
    Ok(said(
        "role-created",
        &[("role", name), ("weight", &weight.to_string())],
    ))
}

/// Deletes a role, and takes it out of the roles that inherit it and the tracks. Players' files
/// keep its name, which no longer counts.
pub fn delete_role(config: &mut Config, actor: Actor, name: &str) -> Edit {
    guard_role(config, actor, name)?;
    config.roles.remove(name);
    for role in config.roles.values_mut() {
        role.parents.retain(|p| p != name);
    }
    for track in config.tracks.values_mut() {
        track.roles.retain(|r| r != name);
    }
    Ok(said("role-deleted", &[("role", name)]))
}

pub fn set_weight(config: &mut Config, actor: Actor, name: &str, weight: i64) -> Edit {
    guard_role(config, actor, name)?;
    if !actor.outranks(weight) {
        return Err(said(
            "rank-weight",
            &[("weight", &weight.to_string()), ("own", &own(actor))],
        ));
    }
    config.roles.get_mut(name).expect("guarded").weight = weight;
    Ok(said(
        "role-weight",
        &[("role", name), ("weight", &weight.to_string())],
    ))
}

/// Whether `role` inherits `ancestor`, through any number of parents.
fn inherits(config: &Config, role: &str, ancestor: &str) -> bool {
    let mut stack = vec![role];
    let mut seen = std::collections::HashSet::new();
    while let Some(r) = stack.pop() {
        if r == ancestor {
            return true;
        }
        if seen.insert(r)
            && let Some(role) = config.roles.get(r)
        {
            stack.extend(role.parents.iter().map(String::as_str));
        }
    }
    false
}

/// Makes `role` inherit `parent`: giving a role's nodes, so the actor must outrank both.
pub fn add_parent(config: &mut Config, actor: Actor, role: &str, parent: &str) -> Edit {
    guard_role(config, actor, role)?;
    guard_closure(config, actor, parent)?;
    if inherits(config, parent, role) {
        return Err(said("parent-cycle", &[("role", parent), ("target", role)]));
    }
    let parents = &mut config.roles.get_mut(role).expect("guarded").parents;
    if parents.iter().any(|p| p == parent) {
        return Err(said(
            "parent-already",
            &[("target", role), ("role", parent)],
        ));
    }
    parents.push(parent.to_owned());
    Ok(said(
        "parent-added",
        &[("target", role), ("role", parent), ("until", "")],
    ))
}

pub fn remove_parent(config: &mut Config, actor: Actor, role: &str, parent: &str) -> Edit {
    guard_role(config, actor, role)?;
    let parents = &mut config.roles.get_mut(role).expect("guarded").parents;
    let before = parents.len();
    parents.retain(|p| p != parent);
    if parents.len() == before {
        return Err(said(
            "parent-missing",
            &[("target", role), ("role", parent)],
        ));
    }
    Ok(said(
        "parent-removed",
        &[("target", role), ("role", parent)],
    ))
}

pub fn create_track(config: &mut Config, name: &str) -> Edit {
    if !valid_name(name) {
        return Err(said("bad-name", &[]));
    }
    if config.tracks.contains_key(name) {
        return Err(said("track-exists", &[("track", name)]));
    }
    config.tracks.insert(name.to_owned(), Track::default());
    Ok(said("track-created", &[("track", name)]))
}

/// A track may only be changed by someone who outranks every role on it and the role added.
fn guard_track<'a>(
    config: &'a mut Config,
    actor: Actor,
    name: &str,
) -> Result<&'a mut Track, Said> {
    let track = config
        .tracks
        .get(name)
        .ok_or_else(|| said("unknown-track", &[("track", name)]))?;
    for role in &track.roles {
        guard_role(config, actor, role)?;
    }
    Ok(config.tracks.get_mut(name).expect("checked"))
}

pub fn delete_track(config: &mut Config, actor: Actor, name: &str) -> Edit {
    guard_track(config, actor, name)?;
    config.tracks.remove(name);
    Ok(said("track-deleted", &[("track", name)]))
}

/// Puts `role` on the track at `position` (1 = the bottom), or at the top for None.
pub fn insert_on_track(
    config: &mut Config,
    actor: Actor,
    name: &str,
    role: &str,
    position: Option<usize>,
) -> Edit {
    guard_closure(config, actor, role)?;
    let track = guard_track(config, actor, name)?;
    if track.roles.iter().any(|r| r == role) {
        return Err(said("track-has", &[("track", name), ("role", role)]));
    }
    let at = position.map_or(track.roles.len(), |p| {
        p.saturating_sub(1).min(track.roles.len())
    });
    track.roles.insert(at, role.to_owned());
    Ok(said(
        "track-changed",
        &[("track", name), ("roles", &track.roles.join(" -> "))],
    ))
}

pub fn remove_from_track(config: &mut Config, actor: Actor, name: &str, role: &str) -> Edit {
    let track = guard_track(config, actor, name)?;
    let before = track.roles.len();
    track.roles.retain(|r| r != role);
    if track.roles.len() == before {
        return Err(said("track-lacks", &[("track", name), ("role", role)]));
    }
    Ok(said(
        "track-changed",
        &[("track", name), ("roles", &track.roles.join(" -> "))],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Membership;

    const NOW: u64 = 1000;

    fn holding(roles: &[&str]) -> User {
        User {
            name: "Alex".into(),
            roles: roles
                .iter()
                .map(|r| Membership {
                    role: (*r).into(),
                    expires: None,
                })
                .collect(),
            ..User::default()
        }
    }

    #[test]
    fn rank_protection_refuses_roles_and_players_at_or_above_you() {
        let mut config = Config::defaults();
        let moderator = Actor::Weight(20);
        let mut u = holding(&[]);
        assert!(add_role(&config, &mut u, moderator, "helper", None, NOW).is_ok());
        assert_eq!(
            add_role(&config, &mut u, moderator, "mod", None, NOW)
                .unwrap_err()
                .key,
            "rank-role"
        );
        assert_eq!(
            add_role(&config, &mut u, moderator, "owner", None, NOW)
                .unwrap_err()
                .key,
            "rank-role"
        );
        assert!(add_role(&config, &mut u, Actor::Bypass, "owner", None, NOW).is_ok());
        assert_eq!(
            guard_player(moderator, "Alex", 20).unwrap_err().key,
            "rank-player"
        );
        assert!(guard_player(moderator, "Alex", 10).is_ok());
        // A player of weight 0 can't touch a role.
        assert_eq!(
            delete_role(&mut config, Actor::Weight(0), "helper")
                .unwrap_err()
                .key,
            "rank-role"
        );
        assert_eq!(
            set_weight(&mut config, moderator, "helper", 25)
                .unwrap_err()
                .key,
            "rank-weight"
        );
        assert_eq!(
            create_role(&mut config, moderator, "vip", 20)
                .unwrap_err()
                .key,
            "rank-weight"
        );
        assert!(create_role(&mut config, moderator, "vip", 5).is_ok());
        // Inheriting a role is giving it.
        assert_eq!(
            add_parent(&mut config, moderator, "vip", "admin")
                .unwrap_err()
                .key,
            "rank-role"
        );
    }

    #[test]
    fn giving_a_role_needs_rank_over_every_role_it_inherits() {
        let mut config = Config::defaults();
        // A light role that inherits a heavy one gives the heavy one's nodes and values.
        config.roles.insert(
            "trainee".into(),
            Role {
                weight: 5,
                parents: vec!["admin".into()],
                ..Role::default()
            },
        );
        let moderator = Actor::Weight(20);
        let mut u = holding(&[]);
        assert_eq!(
            add_role(&config, &mut u, moderator, "trainee", None, NOW)
                .unwrap_err()
                .key,
            "rank-role"
        );
        assert!(u.roles.is_empty());
        // Inheriting it, putting it on a track, and promoting onto it are giving it too.
        create_role(&mut config, moderator, "vip", 1).unwrap();
        assert_eq!(
            add_parent(&mut config, moderator, "vip", "trainee")
                .unwrap_err()
                .key,
            "rank-role"
        );
        create_track(&mut config, "ladder").unwrap();
        assert_eq!(
            insert_on_track(&mut config, moderator, "ladder", "trainee", None)
                .unwrap_err()
                .key,
            "rank-role"
        );
        insert_on_track(&mut config, Actor::Bypass, "ladder", "trainee", None).unwrap();
        assert_eq!(
            move_on_track(&config, &mut u, moderator, "ladder", true, NOW)
                .unwrap_err()
                .key,
            "rank-role"
        );
        // A role whose whole line is below the actor is still theirs to give.
        assert!(add_role(&config, &mut u, moderator, "helper", None, NOW).is_ok());
    }

    #[test]
    fn tracks_promote_and_demote_one_step() {
        let config = Config::defaults();
        let mut u = holding(&[]);
        let up = |u: &mut User| move_on_track(&config, u, Actor::Bypass, "staff", true, NOW);
        assert_eq!(up(&mut u).unwrap().key, "promoted");
        assert_eq!(u.roles[0].role, "helper");
        up(&mut u).unwrap();
        up(&mut u).unwrap();
        up(&mut u).unwrap();
        assert_eq!(
            u.roles.iter().map(|m| m.role.as_str()).collect::<Vec<_>>(),
            ["owner"]
        );
        assert_eq!(up(&mut u).unwrap_err().key, "track-top");
        let mut h = holding(&["helper"]);
        assert_eq!(
            move_on_track(&config, &mut h, Actor::Bypass, "staff", false, NOW)
                .unwrap()
                .key,
            "demoted"
        );
        assert!(h.roles.is_empty());
        // A moderator can't promote anyone to their own role.
        let mut h = holding(&["helper"]);
        assert_eq!(
            move_on_track(&config, &mut h, Actor::Weight(20), "staff", true, NOW)
                .unwrap_err()
                .key,
            "rank-role"
        );
    }

    #[test]
    fn inheritance_loops_are_refused_and_deleting_a_role_unlinks_it() {
        let mut config = Config::defaults();
        assert_eq!(
            add_parent(&mut config, Actor::Bypass, "helper", "owner")
                .unwrap_err()
                .key,
            "parent-cycle"
        );
        delete_role(&mut config, Actor::Bypass, "mod").unwrap();
        assert!(config.roles["admin"].parents.is_empty());
        assert_eq!(config.tracks["staff"].roles, ["helper", "admin", "owner"]);
    }

    #[test]
    fn a_temporary_role_may_be_lengthened_but_not_shortened() {
        let config = Config::defaults();
        let mut u = holding(&[]);
        add_role(
            &config,
            &mut u,
            Actor::Bypass,
            "helper",
            Some((NOW + 100, 100)),
            NOW,
        )
        .unwrap();
        assert!(
            add_role(
                &config,
                &mut u,
                Actor::Bypass,
                "helper",
                Some((NOW + 50, 50)),
                NOW
            )
            .is_err()
        );
        add_role(&config, &mut u, Actor::Bypass, "helper", None, NOW).unwrap();
        assert_eq!(
            u.roles,
            [Membership {
                role: "helper".into(),
                expires: None
            }]
        );
    }
}
