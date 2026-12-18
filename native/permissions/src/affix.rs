//! Prefixes and suffixes in chat and the Tab list. The format hooks are asked without a host and
//! by name alone, so each online player's prefix and suffix are worked out when they join and
//! after each change, and kept here.

use std::collections::HashMap;
use std::sync::RwLock;

use mod_api::Text;

use crate::{resolve, store, text};

/// The `name-format` message's default: the player's name between their prefix and suffix.
pub const DEFAULT_FORMAT: &str = "{prefix}{name}{suffix}";

#[derive(Clone, Debug, Default, PartialEq)]
struct Affix {
    prefix: Option<Text>,
    suffix: Option<Text>,
    /// The `name-format` message; empty before the first `update`.
    format: String,
}

/// One piece of a `name-format`: a placeholder, or text with `&` colour codes.
#[derive(Debug, PartialEq)]
enum Piece<'a> {
    Prefix,
    Name,
    Suffix,
    Literal(&'a str),
}

/// Splits `format` at its `{prefix}`, `{name}` and `{suffix}`; any other `{...}` stays text.
fn pieces(format: &str) -> Vec<Piece<'_>> {
    const HOLES: [(&str, Piece<'static>); 3] = [
        ("{prefix}", Piece::Prefix),
        ("{name}", Piece::Name),
        ("{suffix}", Piece::Suffix),
    ];
    let mut out = Vec::new();
    let mut rest = format;
    while !rest.is_empty() {
        let next = HOLES
            .iter()
            .filter_map(|(hole, piece)| rest.find(hole).map(|at| (at, hole.len(), piece)))
            .min_by_key(|(at, ..)| *at);
        let Some((at, len, piece)) = next else {
            out.push(Piece::Literal(rest));
            break;
        };
        if at > 0 {
            out.push(Piece::Literal(&rest[..at]));
        }
        out.push(match piece {
            Piece::Prefix => Piece::Prefix,
            Piece::Name => Piece::Name,
            _ => Piece::Suffix,
        });
        rest = &rest[at + len..];
    }
    out
}

static BY_UUID: RwLock<Option<HashMap<u128, Affix>>> = RwLock::new(None);
static BY_NAME: RwLock<Option<HashMap<String, u128>>> = RwLock::new(None);

/// Works out the player's prefix and suffix again; true when they changed.
pub fn update(uuid: u128, name: &str) -> bool {
    let now = resolve::now();
    let affix = store::with(|s| {
        let format = s.messages.get("name-format", &[]);
        let (config, user) = s.view(uuid);
        let one = |suffix| {
            resolve::affix(&config.roles, Some(user), suffix, now)
                .filter(|a| !a.is_empty())
                .map(text::line)
        };
        Affix {
            prefix: one(false),
            suffix: one(true),
            format,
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

/// `name` set in the player's `name-format` (their prefix and suffix around it by default), or
/// None when that leaves it as it is.
pub fn dress(uuid: u128, name: &Text) -> Option<Text> {
    let guard = BY_UUID.read().unwrap_or_else(|e| e.into_inner());
    let affix = guard.as_ref()?.get(&uuid)?;
    if affix.format == DEFAULT_FORMAT && affix.prefix.is_none() && affix.suffix.is_none() {
        return None;
    }
    let mut out = Text::literal("");
    let mut colour = None;
    for piece in pieces(&affix.format) {
        let part = match piece {
            Piece::Prefix => affix.prefix.clone(),
            Piece::Suffix => affix.suffix.clone(),
            Piece::Name => Some(name.clone()),
            Piece::Literal(text) => {
                out = out.append(text::fragment(text, &mut colour));
                continue;
            }
        };
        if let Some(mut part) = part {
            if part.style.color.is_none() {
                part.style.color = colour.map(str::to_owned);
            }
            out = out.append(part);
        }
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
    fn a_format_splits_at_its_placeholders() {
        assert_eq!(
            pieces("{prefix}{name}&8 » &r{message}{suffix}"),
            [
                Piece::Prefix,
                Piece::Name,
                Piece::Literal("&8 » &r{message}"),
                Piece::Suffix
            ]
        );
        assert_eq!(pieces(""), []);
    }

    #[test]
    fn a_name_format_dresses_the_name_and_the_default_leaves_it() {
        let _serial = store::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("permissions-affix-{}", std::process::id()));
        let uuid = 0x5eed_0003_u128;
        let name = Text::literal("Steve");
        let flat = |t: &Text| format!("{t:?}");
        store::load(Box::new(store::FsDisk(dir.clone())), Default::default());
        update(uuid, "Steve");
        assert_eq!(
            dress(uuid, &name),
            None,
            "no prefix or suffix, default format"
        );
        let custom = crate::messages::Messages::parse("name-format = \"[{name}] &8» &r\"").unwrap();
        store::load(Box::new(store::FsDisk(dir.clone())), custom);
        update(uuid, "Steve");
        let dressed = dress(uuid, &name).expect("a custom format always dresses");
        let shown = flat(&dressed);
        assert!(shown.contains("Steve") && shown.contains("» "), "{shown}");
        let red = crate::messages::Messages::parse(r#"name-format = "&c{name}" "#).unwrap();
        store::load(Box::new(store::FsDisk(dir.clone())), red);
        update(uuid, "Steve");
        let red_name = dress(uuid, &name).unwrap();
        let displayed = red_name
            .children
            .iter()
            .find(|c| c.content == name.content)
            .unwrap();
        assert_eq!(displayed.style.color.as_deref(), Some("red"));
        let mut explicit = name.clone();
        explicit.style.color = Some("gold".into());
        assert!(dress(uuid, &explicit).unwrap().children.contains(&explicit));
        forget(uuid);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_player_who_left_is_forgotten() {
        let uuid = 0x5eed_0001_u128;
        update(uuid, "LeftAlready");
        forget(uuid);
        let by_uuid = BY_UUID.read().unwrap_or_else(|e| e.into_inner());
        assert!(!by_uuid.as_ref().is_some_and(|m| m.contains_key(&uuid)));
        let by_name = BY_NAME.read().unwrap_or_else(|e| e.into_inner());
        assert!(
            !by_name
                .as_ref()
                .is_some_and(|m| m.values().any(|u| *u == uuid))
        );
    }
}
