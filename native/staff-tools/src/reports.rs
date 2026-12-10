//! `/report <player> <reason>` and `/reports`: reports appended to `reports.log` (one JSON object
//! a line, as the SMP wrote it), a reason required, one report every `cooldown_seconds`.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{config, store};

/// Reports kept in memory for `/reports` (the file keeps them all).
const KEEP: usize = 100;
/// How much of the end of `reports.log` is read at start.
const TAIL_BYTES: u64 = 256 * 1024;
pub const PAGE: usize = 8;
const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;

/// One report, as `reports.log` keeps it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub time: i64,
    /// Who reported (UUID, name).
    pub by: String,
    pub by_name: String,
    /// Who was reported (UUID, name).
    pub player: String,
    pub player_name: String,
    pub reason: String,
    /// Where the reporter stood, and the reported player if on.
    pub by_at: String,
    pub player_at: String,
}

impl Entry {
    /// Where to look: the reported player's place, else the reporter's.
    pub fn at(&self) -> &str {
        if self.player_at.is_empty() {
            &self.by_at
        } else {
            &self.player_at
        }
    }
}

/// Why a report isn't taken: a message key, and the wait for `report-wait`.
#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    pub key: &'static str,
    pub wait: String,
}

fn refused(key: &'static str) -> Refused {
    Refused {
        key,
        wait: String::new(),
    }
}

pub struct Reports {
    path: PathBuf,
    recent: VecDeque<Entry>,
    /// The last report of each player (this run).
    last: HashMap<u128, i64>,
    /// When the reports of the last hour were taken (this run), whoever sent them.
    hour: VecDeque<i64>,
}

impl Reports {
    pub fn open(dir: &Path) -> Self {
        let path = dir.join("reports.log");
        // Only the end of the file: it can be long, and `/reports` shows the newest anyway.
        let mut recent: VecDeque<Entry> = store::read_recent(&path, TAIL_BYTES).into();
        let extra = recent.len().saturating_sub(KEEP);
        recent.drain(..extra);
        Self {
            path,
            recent,
            last: HashMap::new(),
            hour: VecDeque::new(),
        }
    }

    /// Takes a report: `entry` without its reason, which `words` are.
    pub fn add(
        &mut self,
        config: &config::Reports,
        reporter: u128,
        reported: u128,
        mut entry: Entry,
        words: &str,
    ) -> Result<Entry, Refused> {
        if !config.enabled {
            return Err(refused("report-off"));
        }
        entry.reason = words
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(config.max_reason.max(1))
            .collect();
        if entry.reason.is_empty() {
            return Err(refused("report-reason"));
        }
        if reporter == reported {
            return Err(refused("report-self"));
        }
        if let Some(&last) = self.last.get(&reporter) {
            let wait = last + config.cooldown_seconds * 1000 - entry.time;
            if wait > 0 {
                return Err(Refused {
                    key: "report-wait",
                    wait: wait_text(wait),
                });
            }
        }
        while self
            .hour
            .front()
            .is_some_and(|t| *t <= entry.time - HOUR_MS)
        {
            self.hour.pop_front();
        }
        if config.max_per_hour > 0 && self.hour.len() >= config.max_per_hour {
            let wait = self.hour.front().map_or(0, |t| t + HOUR_MS - entry.time);
            return Err(Refused {
                key: "report-busy",
                wait: wait_text(wait.max(1)),
            });
        }
        store::append_capped(&self.path, &entry, store::LOG_MAX_BYTES).map_err(|e| {
            eprintln!("[staff-tools] a report couldn't be written: {e}");
            refused("report-failed")
        })?;
        self.last.insert(reporter, entry.time);
        self.last
            .retain(|_, t| *t + config.cooldown_seconds * 1000 > entry.time);
        self.hour.push_back(entry.time);
        self.recent.push_back(entry.clone());
        if self.recent.len() > KEEP {
            self.recent.pop_front();
        }
        Ok(entry)
    }

    pub fn newest(&self) -> impl Iterator<Item = &Entry> {
        self.recent.iter().rev()
    }

    /// Page `page` (from 1) of `size` rows, newest first: the page, how many, its rows.
    pub fn page(&self, page: usize, size: usize) -> (usize, usize, Vec<Entry>) {
        let pages = self.recent.len().div_ceil(size);
        let page = page.clamp(1, pages.max(1));
        let rows = self
            .newest()
            .skip((page - 1) * size)
            .take(size)
            .cloned()
            .collect();
        (page, pages, rows)
    }

    pub fn last_day(&self, now: i64) -> usize {
        self.recent.iter().filter(|e| e.time > now - DAY_MS).count()
    }

    /// Removes every report by or about `uuid`.
    pub fn purge(&mut self, uuid: u128) -> Result<usize, String> {
        let uuid = store::uuid_string(uuid);
        let about = |e: &Entry| e.by == uuid || e.player == uuid;
        let dropped = store::purge_lines(&self.path, about)?
            + store::purge_lines(&store::rotated(&self.path), about)?;
        self.recent.retain(|e| !about(e));
        Ok(dropped)
    }
}

/// `1 min 40 s`, `40 s`.
fn wait_text(ms: i64) -> String {
    let s = (ms + 999) / 1000;
    match (s / 60, s % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_and_two_minutes_between_reports_are_needed() {
        let dir = store::scratch("reports");
        let config = config::Reports::default();
        let mut reports = Reports::open(&dir);
        let at = |time| Entry {
            time,
            by_name: "Alex".into(),
            ..Entry::default()
        };
        let key = |r: Result<Entry, Refused>| r.unwrap_err().key;
        assert_eq!(
            key(reports.add(&config, 1, 2, at(0), "  ")),
            "report-reason"
        );
        assert_eq!(
            key(reports.add(&config, 1, 1, at(0), "spam")),
            "report-self"
        );
        let taken = reports.add(&config, 1, 2, at(0), "griefing my  house");
        assert_eq!(taken.unwrap().reason, "griefing my house");
        assert_eq!(
            reports
                .add(&config, 1, 2, at(20_000), "x")
                .unwrap_err()
                .wait,
            "1 min 40 s"
        );
        assert!(reports.add(&config, 1, 2, at(120_000), "again").is_ok());
        let again = Reports::open(&dir);
        let (page, pages, rows) = again.page(1, PAGE);
        assert_eq!((page, pages, rows.len()), (1, 1, 2));
        assert_eq!(rows[0].reason, "again", "newest first");
    }

    #[test]
    fn all_accounts_together_get_a_fixed_number_of_reports_an_hour() {
        let dir = store::scratch("reports-cap");
        let config = config::Reports {
            max_per_hour: 3,
            ..config::Reports::default()
        };
        let mut reports = Reports::open(&dir);
        let at = |time| Entry {
            time,
            ..Entry::default()
        };
        // Different accounts, a minute apart: the fourth is refused.
        for (n, account) in (10..13u128).enumerate() {
            let time = n as i64 * 60_000;
            assert!(reports.add(&config, account, 99, at(time), "spam").is_ok());
        }
        let refused = reports
            .add(&config, 13, 99, at(180_000), "spam")
            .unwrap_err();
        assert_eq!(
            (refused.key, refused.wait.as_str()),
            ("report-busy", "57 min")
        );
        // The first is an hour old by now: room for one more.
        assert!(reports.add(&config, 13, 99, at(3_600_000), "spam").is_ok());
    }
}
