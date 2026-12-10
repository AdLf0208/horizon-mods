//! Who is vanished (`vanish.json`, as the SMP wrote it), so it lasts over a restart and a rejoin.
//! The game hides them from everyone without `staff-tools.vanish.see`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store;

/// `vanish.json`: the vanished players by UUID, with the name last seen.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Data {
    vanished: BTreeMap<String, String>,
}

pub struct Vanish {
    path: PathBuf,
    data: Data,
}

impl Vanish {
    /// `vanish.json` in `dir`; an error when it exists but can't be read.
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join("vanish.json");
        // A damaged file keeps everyone in it vanished: the UUIDs that can still be read.
        let data = store::read_json_or_salvage(&path, |text| Data {
            vanished: store::uuids_in(text)
                .into_iter()
                .map(|u| (store::uuid_string(u), "?".to_owned()))
                .collect(),
        })?;
        Ok(Self { path, data })
    }

    pub fn is(&self, uuid: u128) -> bool {
        self.data.vanished.contains_key(&store::uuid_string(uuid))
    }

    pub fn is_empty(&self) -> bool {
        self.data.vanished.is_empty()
    }

    pub fn names(&self) -> Vec<&str> {
        self.data.vanished.values().map(String::as_str).collect()
    }

    /// Vanishes the player or shows them, and saves. Nothing changes when the save fails.
    pub fn set(&mut self, uuid: u128, name: &str, vanished: bool) -> Result<(), String> {
        let key = store::uuid_string(uuid);
        let before = if vanished {
            self.data.vanished.insert(key.clone(), name.to_owned())
        } else {
            self.data.vanished.remove(&key)
        };
        let saved = store::write_json(&self.path, &self.data);
        if saved.is_err() {
            match (vanished, before) {
                (_, Some(name)) => self.data.vanished.insert(key, name),
                (true, None) => self.data.vanished.remove(&key),
                (false, None) => None,
            };
        }
        saved
    }
}
