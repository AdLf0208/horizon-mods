//! `staff.log`: every staff action, one JSON object a line (who, what, whom, when), read back by
//! `/staff log [player] [page]`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::store;

const PAGE: usize = 10;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    /// When (ms since 1970).
    pub time: i64,
    /// Who acted: UUID (empty for the console) and name.
    pub by: String,
    pub by_name: String,
    pub action: String,
    /// Who it was done to: UUID and name, empty when nobody.
    pub target: String,
    pub target_name: String,
    pub detail: String,
}

impl Entry {
    fn about(&self, uuid: &str) -> bool {
        self.by == uuid || self.target == uuid
    }
}

pub struct StaffLog {
    path: PathBuf,
}

/// One page of the log, newest first.
pub struct Page {
    pub page: usize,
    pub pages: usize,
    pub rows: Vec<Entry>,
}

impl StaffLog {
    pub fn new(dir: &std::path::Path) -> Self {
        Self {
            path: dir.join("staff.log"),
        }
    }

    pub fn append(&self, entry: &Entry) -> Result<(), String> {
        store::append_capped(&self.path, entry, store::LOG_MAX_BYTES)
    }

    /// Page `page` (from 1) of everything, or of what `player` did or had done to them.
    pub fn page(&self, player: Option<u128>, page: usize) -> Page {
        let uuid = player.map(store::uuid_string);
        // The newest part of the log: memory stays bounded however long it has run.
        let mut all: Vec<Entry> = store::read_recent(&self.path, store::READ_TAIL_BYTES);
        if let Some(uuid) = &uuid {
            all.retain(|e| e.about(uuid));
        }
        let pages = all.len().div_ceil(PAGE);
        let page = page.clamp(1, pages.max(1));
        let rows = all
            .into_iter()
            .rev()
            .skip((page - 1) * PAGE)
            .take(PAGE)
            .collect();
        Page { page, pages, rows }
    }

    /// Removes every line naming `uuid`, as staff or as target.
    /// Removes the lines about the player. `own_actions`: also those of what they did as staff;
    /// false when a staff member purges themselves, so nobody can wipe their own trail.
    pub fn purge(&self, uuid: u128, own_actions: bool) -> Result<usize, String> {
        let uuid = store::uuid_string(uuid);
        let about = |e: &Entry| e.target == uuid || (own_actions && e.by == uuid);
        Ok(store::purge_lines(&self.path, about)?
            + store::purge_lines(&store::rotated(&self.path), about)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_filter_by_player_and_purge_removes_both_sides() {
        let dir = store::scratch("log");
        let log = StaffLog::new(&dir);
        for i in 0..12 {
            let target = if i % 2 == 0 { 2 } else { 3 };
            log.append(&Entry {
                time: i,
                by: store::uuid_string(1),
                action: "freeze".into(),
                target: store::uuid_string(target),
                ..Entry::default()
            })
            .unwrap();
        }
        let page = log.page(None, 2);
        assert_eq!((page.page, page.pages, page.rows.len()), (2, 2, 2));
        assert_eq!(page.rows[0].time, 1, "newest first, ten a page");
        assert_eq!(log.page(Some(3), 1).rows.len(), 6);
        assert_eq!(log.purge(3, true), Ok(6));
        assert_eq!(log.page(Some(1), 1).rows.len(), 6);
        // The staff member purging themselves keeps the trail of what they did.
        assert_eq!(log.purge(1, false), Ok(0));
        assert_eq!(log.page(Some(1), 1).rows.len(), 6);
        assert_eq!(log.purge(1, true), Ok(6));
        assert!(log.page(None, 1).rows.is_empty());
    }
}
