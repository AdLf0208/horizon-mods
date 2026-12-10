//! Where each player last left the game (`last_positions.json`, as the SMP wrote it), for
//! `/staff lastpos <player>`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LastPosition {
    /// Their name then.
    pub name: String,
    pub dimension: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// When (ms since 1970).
    pub at: i64,
}

pub struct LastPositions {
    path: PathBuf,
    data: BTreeMap<String, LastPosition>,
}

impl LastPositions {
    /// An error when the file exists but can't be read (it is never replaced by an empty one).
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join("last_positions.json");
        let data = store::read_json(&path)?;
        Ok(Self { path, data })
    }

    pub fn left(&mut self, uuid: u128, position: LastPosition) -> Result<(), String> {
        self.data.insert(store::uuid_string(uuid), position);
        store::write_json(&self.path, &self.data)
    }

    pub fn get(&self, uuid: u128) -> Option<&LastPosition> {
        self.data.get(&store::uuid_string(uuid))
    }

    /// A player by the name they had when they last left; the one who left last when two had it.
    pub fn find(&self, name: &str) -> Option<(u128, String)> {
        self.data
            .iter()
            .filter(|(_, p)| p.name.eq_ignore_ascii_case(name))
            .max_by_key(|(_, p)| p.at)
            .and_then(|(k, p)| Some((store::parse_uuid(k)?, p.name.clone())))
    }

    pub fn purge(&mut self, uuid: u128) -> Result<usize, String> {
        if self.data.remove(&store::uuid_string(uuid)).is_none() {
            return Ok(0);
        }
        store::write_json(&self.path, &self.data).map(|()| 1)
    }
}

/// `overworld 10 64 -5`.
pub fn where_text(dimension: &str, x: f64, y: f64, z: f64) -> String {
    format!(
        "{} {} {} {}",
        dimension.trim_start_matches("minecraft:"),
        x.floor() as i64,
        y.floor() as i64,
        z.floor() as i64
    )
}

/// The command a click on a place runs.
pub fn teleport_command(dimension: &str, x: f64, y: f64, z: f64) -> String {
    format!("/execute in {dimension} run tp @s {x:.3} {y:.3} {z:.3}")
}

/// `2 d 4 h`, `3 h 05 min`, `12 min`, `40 s`.
pub fn ago(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    let (d, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    if d > 0 {
        format!("{d} d {h} h")
    } else if h > 0 {
        format!("{h} h {m:02} min")
    } else if m > 0 {
        format!("{m} min")
    } else {
        format!("{s} s")
    }
}
