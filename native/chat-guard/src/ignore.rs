//! `/ignore`: whose public lines a player is not sent. Kept in
//! `horizon-mod-data/chat_guard/ignores.json`.
use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

/// The most players one player can ignore.
pub const LIMIT: usize = 200;

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    /// Player UUID to the ignored UUIDs and the names they had then.
    players: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Clone, Debug, Default)]
pub struct Ignores(HashMap<u128, BTreeMap<u128, String>>);

impl Ignores {
    /// The saved lists. A UUID that doesn't read refuses the whole file, which is then kept as
    /// it is (never written over with what could be read).
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let saved: Saved = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        let id = |text: &str| {
            let hex = text.replace('-', "");
            (hex.len() == 32)
                .then(|| u128::from_str_radix(&hex, 16).ok())
                .flatten()
                .ok_or_else(|| format!("\"{text}\" is not a UUID"))
        };
        let mut players = HashMap::new();
        for (player, ignored) in &saved.players {
            let mut list = BTreeMap::new();
            for (other, name) in ignored {
                list.insert(id(other)?, name.clone());
            }
            players.insert(id(player)?, list);
        }
        Ok(Self(players))
    }

    pub fn to_json(&self) -> Vec<u8> {
        let saved = Saved {
            players: self
                .0
                .iter()
                .map(|(player, ignored)| {
                    let ignored = ignored
                        .iter()
                        .map(|(other, name)| (crate::log::uuid(*other), name.clone()))
                        .collect();
                    (crate::log::uuid(*player), ignored)
                })
                .collect(),
        };
        serde_json::to_vec_pretty(&saved).unwrap_or_default()
    }

    pub fn ignores(&self, player: u128, other: u128) -> bool {
        self.0.get(&player).is_some_and(|i| i.contains_key(&other))
    }

    /// False when the list is full.
    pub fn add(&mut self, player: u128, other: u128, name: &str) -> bool {
        let list = self.0.entry(player).or_default();
        if list.len() >= LIMIT && !list.contains_key(&other) {
            return false;
        }
        list.insert(other, name.to_owned());
        true
    }

    /// Removes by name, whatever its case; the name as kept, if it was there.
    pub fn remove(&mut self, player: u128, name: &str) -> Option<String> {
        let list = self.0.get_mut(&player)?;
        let other = *list
            .iter()
            .find(|(_, kept)| kept.eq_ignore_ascii_case(name))?
            .0;
        let removed = list.remove(&other);
        if list.is_empty() {
            self.0.remove(&player);
        }
        removed
    }

    pub fn names(&self, player: u128) -> Vec<&str> {
        self.0
            .get(&player)
            .map(|list| list.values().map(String::as_str).collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_with_a_bad_uuid_is_refused_whole() {
        let bad = br#"{"players":{"00000000-0000-0000-0000-000000000001":{"nope":"Bob"}}}"#;
        assert!(Ignores::from_json(bad).is_err());
        let bad = br#"{"players":{"x":{}}}"#;
        assert!(Ignores::from_json(bad).is_err());
    }

    #[test]
    fn the_list_survives_a_save_and_is_removed_by_name() {
        let mut ignores = Ignores::default();
        assert!(ignores.add(1, 2, "Bob"));
        let mut ignores = Ignores::from_json(&ignores.to_json()).unwrap();
        assert!(ignores.ignores(1, 2));
        assert!(!ignores.ignores(2, 1));
        assert_eq!(ignores.remove(1, "bob").as_deref(), Some("Bob"));
        assert!(!ignores.ignores(1, 2));
    }
}
