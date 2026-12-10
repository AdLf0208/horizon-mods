//! The players who passed: address, name and UUID, kept in the mod's data folder. A login is
//! matched on address and name, since the UUID is not proven yet at Login Start.
use std::{collections::HashMap, net::IpAddr};

use serde::{Deserialize, Serialize};

use crate::checks;

#[derive(Debug, Serialize, Deserialize)]
struct Row {
    address: IpAddr,
    name: String,
    uuid: String,
    /// Unix seconds.
    until: u64,
}

/// Entries are keyed like the throttle: an IPv6 address by its /64, since one customer holds a
/// whole /64 and picks any address in it.
#[derive(Default)]
pub(crate) struct Verified {
    /// By address key, then lower-case name: the UUID and when the entry runs out.
    players: HashMap<IpAddr, HashMap<String, (u128, u64)>>,
    pub changed: bool,
}

impl Verified {
    pub fn len(&self) -> usize {
        self.players.values().map(HashMap::len).sum()
    }

    pub fn contains(&self, address: IpAddr, name: &str, now: u64) -> bool {
        self.players
            .get(&checks::throttle_key(address))
            .and_then(|names| names.get(&name.to_ascii_lowercase()))
            .is_some_and(|(_, until)| *until > now)
    }

    pub fn remove(&mut self, address: IpAddr, name: &str) {
        let key = checks::throttle_key(address);
        if let Some(names) = self.players.get_mut(&key) {
            self.changed |= names.remove(&name.to_ascii_lowercase()).is_some();
            if names.is_empty() {
                self.players.remove(&key);
            }
        }
    }

    pub fn has_address(&self, address: IpAddr, now: u64) -> bool {
        self.players
            .get(&checks::throttle_key(address))
            .is_some_and(|names| names.values().any(|(_, until)| *until > now))
    }

    /// Remembers a player until `until`. At `max` entries the one running out first goes.
    pub fn insert(&mut self, address: IpAddr, name: &str, uuid: u128, until: u64, max: usize) {
        let key = checks::throttle_key(address);
        let name = name.to_ascii_lowercase();
        let present = self
            .players
            .get(&key)
            .is_some_and(|names| names.contains_key(&name));
        if !present && self.len() >= max {
            let first = self
                .players
                .iter()
                .flat_map(|(address, names)| {
                    names
                        .iter()
                        .map(move |(name, (_, until))| (*until, *address, name.clone()))
                })
                .min_by_key(|(until, ..)| *until);
            if let Some((_, address, name)) = first {
                self.remove(address, &name);
            }
        }
        if max > 0 {
            self.players
                .entry(key)
                .or_default()
                .insert(name, (uuid, until));
            self.changed = true;
        }
    }

    pub fn to_json(&self, now: u64) -> Vec<u8> {
        let rows: Vec<Row> =
            self.players
                .iter()
                .flat_map(|(address, names)| {
                    names.iter().filter(|(_, (_, until))| *until > now).map(
                        |(name, (uuid, until))| Row {
                            address: *address,
                            name: name.clone(),
                            uuid: format!("{uuid:032x}"),
                            until: *until,
                        },
                    )
                })
                .collect();
        serde_json::to_vec(&rows).expect("rows of strings and numbers")
    }

    /// Rows written by an earlier version hold the full address; they are keyed like new ones.
    pub fn from_json(bytes: &[u8], now: u64) -> Result<Self, String> {
        let rows: Vec<Row> = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        let mut players: HashMap<IpAddr, HashMap<String, (u128, u64)>> = HashMap::new();
        for row in rows.into_iter().filter(|row| row.until > now) {
            let uuid = u128::from_str_radix(&row.uuid, 16).map_err(|e| e.to_string())?;
            players
                .entry(checks::throttle_key(row.address))
                .or_default()
                .insert(row.name.to_ascii_lowercase(), (uuid, row.until));
        }
        Ok(Self {
            players,
            changed: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_survive_a_save_until_they_run_out() {
        let home: IpAddr = "203.0.113.4".parse().unwrap();
        let mut store = Verified::default();
        store.insert(home, "Alex", 7, 1000, 10);
        store.insert(home, "Bea", 8, 500, 10);
        let loaded = Verified::from_json(&store.to_json(0), 600).unwrap();
        assert!(loaded.contains(home, "aLEX", 999));
        assert!(!loaded.contains(home, "Alex", 1000));
        assert!(!loaded.contains("203.0.113.5".parse().unwrap(), "Alex", 0));
        assert_eq!(loaded.len(), 1, "Bea ran out before the load");
    }

    #[test]
    fn a_full_store_drops_the_entry_that_runs_out_first() {
        let home: IpAddr = "::1".parse().unwrap();
        let mut store = Verified::default();
        store.insert(home, "old", 1, 100, 2);
        store.insert(home, "new", 2, 300, 2);
        store.insert(home, "newer", 3, 200, 2);
        assert!(!store.contains(home, "old", 0));
        assert!(store.contains(home, "new", 0) && store.contains(home, "newer", 0));
    }

    #[test]
    fn an_ipv6_player_is_known_from_any_address_in_the_same_64() {
        let mut store = Verified::default();
        store.insert("2001:db8:1:2:aaaa::1".parse().unwrap(), "Alex", 7, 1000, 10);
        let other: IpAddr = "2001:db8:1:2:bbbb::9".parse().unwrap();
        assert!(store.contains(other, "alex", 0));
        assert!(store.has_address(other, 0));
        assert!(!store.has_address("2001:db8:1:3::1".parse().unwrap(), 0));
    }
}
