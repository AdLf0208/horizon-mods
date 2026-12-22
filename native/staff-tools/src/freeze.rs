//! Who is frozen (`frozen.json`), so a freeze lasts over a rejoin and a restart, and what a
//! frozen player may still do: look around, fall, and run the allowed commands.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Frozen {
    pub name: String,
    /// Who froze them, and when.
    pub by_name: String,
    pub at: i64,
}

pub struct Freeze {
    path: PathBuf,
    data: BTreeMap<String, Frozen>,
    /// False while a damaged `frozen.json` is kept aside: someone frozen may be missing here.
    pub complete: bool,
}

impl Freeze {
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join("frozen.json");
        // A damaged file keeps everyone in it frozen: the UUIDs that can still be read.
        let data = store::read_json_or_salvage(&path, |text| {
            store::uuids_in(text)
                .into_iter()
                .map(|u| {
                    let entry = Frozen {
                        name: "?".to_owned(),
                        by_name: "?".to_owned(),
                        at: store::now_ms(),
                    };
                    (store::uuid_string(u), entry)
                })
                .collect()
        })?;
        let complete = !store::kept_aside(&path);
        if !complete {
            eprintln!(
                "[staff-tools] a damaged copy of {} is still there: no mining records are dropped \
                 until it is checked and removed.",
                path.display()
            );
        }
        Ok(Self {
            path,
            data,
            complete,
        })
    }

    /// Everyone frozen: UUID and the entry.
    pub fn all(&self) -> Vec<(u128, &Frozen)> {
        self.data
            .iter()
            .filter_map(|(k, v)| Some((store::parse_uuid(k)?, v)))
            .collect()
    }

    /// Who a frozen player is by what an operator typed: their UUID, or the name they were
    /// frozen under (any case), so a player who has renamed since can still be let go.
    pub fn find(&self, word: &str) -> Option<(u128, String)> {
        let by_uuid = store::parse_uuid(word).filter(|u| self.is(*u));
        let found = by_uuid.or_else(|| {
            self.all()
                .into_iter()
                .find(|(_, f)| f.name.eq_ignore_ascii_case(word))
                .map(|(u, _)| u)
        })?;
        let name = self.data.get(&store::uuid_string(found))?.name.clone();
        Some((found, name))
    }

    pub fn is(&self, uuid: u128) -> bool {
        self.data.contains_key(&store::uuid_string(uuid))
    }

    /// Freezes: false when they are frozen already.
    pub fn freeze(&mut self, uuid: u128, entry: Frozen) -> Result<bool, String> {
        let key = store::uuid_string(uuid);
        if self.data.contains_key(&key) {
            return Ok(false);
        }
        self.data.insert(key.clone(), entry);
        if let Err(e) = store::write_json(&self.path, &self.data) {
            self.data.remove(&key);
            return Err(e);
        }
        Ok(true)
    }

    /// Unfreezes: false when they weren't frozen.
    pub fn unfreeze(&mut self, uuid: u128) -> Result<bool, String> {
        let key = store::uuid_string(uuid);
        let Some(entry) = self.data.remove(&key) else {
            return Ok(false);
        };
        if let Err(e) = store::write_json(&self.path, &self.data) {
            self.data.insert(key, entry);
            return Err(e);
        }
        Ok(true)
    }
}

/// Whether a frozen player's move is refused: anywhere but straight down, so one caught in
/// mid-air lands (and isn't kicked for floating). Looking around is no move.
pub fn blocks_move(from: [f64; 3], to: [f64; 3]) -> bool {
    to[0] != from[0] || to[2] != from[2] || to[1] > from[1]
}

/// Whether a frozen player may run `line` (no slash).
pub fn command_allowed(line: &str, allowed: &[String]) -> bool {
    let root = line.split_whitespace().next().unwrap_or_default();
    allowed.iter().any(|a| a == root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_file_keeps_its_players_frozen_and_is_kept_aside() {
        let dir = store::scratch("freeze-damaged");
        let path = dir.join("frozen.json");
        let damaged = r#"{"00000000-0000-0000-0000-000000000002": {"name": "Ste"#;
        std::fs::write(&path, damaged).unwrap();
        let freeze = Freeze::open(&dir).unwrap();
        assert!(freeze.is(2), "still frozen");
        assert_eq!(
            std::fs::read_to_string(dir.join("frozen.json.broken")).unwrap(),
            damaged
        );
        // A second damage doesn't replace the first copy.
        std::fs::write(&path, "{").unwrap();
        assert!(!Freeze::open(&dir).unwrap().is(2));
        assert_eq!(
            std::fs::read_to_string(dir.join("frozen.json.broken")).unwrap(),
            damaged
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("frozen.json.broken.2")).unwrap(),
            "{"
        );
    }

    #[test]
    fn a_player_is_found_by_uuid_or_the_name_they_were_frozen_under() {
        let dir = store::scratch("freeze-find");
        let mut freeze = Freeze::open(&dir).unwrap();
        let entry = Frozen {
            name: "OldName".into(),
            ..Frozen::default()
        };
        freeze.freeze(7, entry).unwrap();
        let found = Some((7, "OldName".to_owned()));
        assert_eq!(freeze.find("oldname"), found);
        assert_eq!(freeze.find(&store::uuid_string(7)), found);
        assert_eq!(freeze.find("NewName"), None);
    }

    #[test]
    fn only_falling_and_looking_are_left() {
        let from = [1.0, 80.0, 1.0];
        assert!(!blocks_move(from, from), "a turn");
        assert!(!blocks_move(from, [1.0, 79.5, 1.0]), "a fall");
        assert!(blocks_move(from, [1.0, 80.4, 1.0]), "a jump");
        assert!(
            blocks_move(from, [1.1, 79.5, 1.0]),
            "drifting while falling"
        );
    }
}
