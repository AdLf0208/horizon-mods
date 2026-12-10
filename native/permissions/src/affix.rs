//! Prefixes and suffixes in chat and the Tab list. The format hooks are asked without a host and
//! by name alone, so each online player's prefix and suffix are worked out when they join and
//! after each change, and kept here.

use std::collections::HashMap;
use std::sync::RwLock;

use mod_api::Text;

use crate::{resolve, store, text};

#[derive(Clone, Debug, Default, PartialEq)]
struct Affix {
    prefix: Option<Text>,
    suffix: Option<Text>,
}

static BY_UUID: RwLock<Option<HashMap<u128, Affix>>> = RwLock::new(None);
static BY_NAME: RwLock<Option<HashMap<String, u128>>> = RwLock::new(None);

/// Works out the player's prefix and suffix again; true when they changed.
pub fn update(uuid: u128, name: &str) -> bool {
    let now = resolve::now();
    let affix = store::with(|s| {
        let (config, user) = s.view(uuid);
        let one = |suffix| {
            resolve::affix(&config.roles, Some(user), suffix, now)
                .filter(|a| !a.is_empty())
                .map(text::line)
        };
        Affix {
            prefix: one(false),
            suffix: one(true),
        }
    })
    .unwrap_or_default();
    BY_NAME
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(name.to_ascii_lowercase(), uuid);
    let mut by_uuid = BY_UUID.write().unwrap_or_else(|e| e.into_inner());
    let map = by_uuid.get_or_insert_with(HashMap::new);
    let old = map.get(&uuid).cloned().unwrap_or_default();
    map.insert(uuid, affix.clone());
    old != affix
}

/// Works out again the prefix and suffix of every player online (after a change that may touch
/// several). A player who left is forgotten (`forget`) and worked out again when they join.
pub fn update_known() {
    let known: Vec<(String, u128)> = BY_NAME
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|map| map.iter().map(|(n, u)| (n.clone(), *u)).collect())
        .unwrap_or_default();
    for (name, uuid) in known {
        update(uuid, &name);
    }
}

/// The player's prefix and suffix, worked out now if they never were.
pub fn ensure(uuid: u128, name: &str) {
    let known = BY_UUID
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|map| map.contains_key(&uuid));
    if !known {
        update(uuid, name);
    }
}

/// `name` with the player's prefix before it and suffix after, or None when they have neither.
pub fn dress(uuid: u128, name: &Text) -> Option<Text> {
    let guard = BY_UUID.read().unwrap_or_else(|e| e.into_inner());
    let affix = guard.as_ref()?.get(&uuid)?;
    if affix.prefix.is_none() && affix.suffix.is_none() {
        return None;
    }
    let mut out = Text::literal("");
    if let Some(prefix) = &affix.prefix {
        out = out.append(prefix.clone());
    }
    out = out.append(name.clone());
    if let Some(suffix) = &affix.suffix {
        out = out.append(suffix.clone());
    }
    Some(out)
}

/// The player with this name: one seen here, else one the handler has loaded (the server asks
/// about a joining player before their join line is written).
pub fn uuid_of(name: &str) -> Option<u128> {
    let known = BY_NAME
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|map| map.get(&name.to_ascii_lowercase()).copied());
    if known.is_some() {
        return known;
    }
    let loaded = store::with(|s| {
        s.cached_users()
            .find(|(_, u)| u.name.eq_ignore_ascii_case(name))
            .map(|(id, _)| *id)
    })
    .flatten()?;
    update(loaded, name);
    Some(loaded)
}

/// Forgets a player who left: the format hooks only ask about players online (the leave line is
/// written before the logout), so nothing kept grows with every account ever seen.
pub fn forget(uuid: u128) {
    if let Some(map) = BY_UUID.write().unwrap_or_else(|e| e.into_inner()).as_mut() {
        map.remove(&uuid);
    }
    if let Some(map) = BY_NAME.write().unwrap_or_else(|e| e.into_inner()).as_mut() {
        map.retain(|_, u| *u != uuid);
    }
}

/// Whether the player's prefix and suffix are kept.
#[cfg(test)]
pub fn known(uuid: u128) -> bool {
    BY_UUID
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|map| map.contains_key(&uuid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_who_left_is_forgotten() {
        let uuid = 0x5eed_0001_u128;
        update(uuid, "LeftAlready");
        forget(uuid);
        let by_uuid = BY_UUID.read().unwrap_or_else(|e| e.into_inner());
        assert!(!by_uuid.as_ref().is_some_and(|m| m.contains_key(&uuid)));
        let by_name = BY_NAME.read().unwrap_or_else(|e| e.into_inner());
        assert!(!by_name.as_ref().is_some_and(|m| m.values().any(|u| *u == uuid)));
    }
}
