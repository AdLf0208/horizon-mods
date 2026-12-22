// The SMP's screens: a scoreboard sidebar, the player's own block first (their
// name or nickname, balance, playtime, the players on), then the server's
// address, which a player hides with `/sidebar off` (kept in `board.json`);
// and the Tab list's header and footer (the server's name, its TPS and the
// players on). Nothing happens per tick: the balances are read once for
// everyone when one changed (at most once each `min_seconds`) or every
// `refresh_seconds`; the players' own lines are looked
// at on the same `refresh_seconds`, and a sidebar is sent only to the players
// whose lines changed and to newcomers. The Tab list goes out every
// `tab_refresh_seconds`, and to a player who just joined. No game types. Added to the game as `game::smp_board`;
// also a module of this crate, for its tests.

use super::smp_economy::{Out, Player};
use super::smp_store;
use super::smp_style;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// `config.json`'s `board` section.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The sidebar (each player may hide it).
    pub sidebar: bool,
    pub title: String,
    /// Its last line, the server's address ("": none).
    pub footer: String,
    /// The balances are read again, and the players' own lines looked at,
    /// at least this often.
    pub refresh_seconds: i64,
    /// After a balance changed, at most this often.
    pub min_seconds: i64,
    /// The Tab list's header and footer.
    pub tab: bool,
    /// `{server}`, `{tps}`, `{mspt}`, `{players}` are filled in.
    pub tab_header: String,
    pub tab_footer: String,
    pub server_name: String,
    pub tab_refresh_seconds: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            sidebar: true,
            title: "Horizon SMP".into(),
            footer: "play.playhorizon.dev".into(),
            refresh_seconds: 60,
            min_seconds: 5,
            tab: true,
            tab_header: "{server}".into(),
            tab_footer: "TPS {tps} · {players} online".into(),
            server_name: "Horizon SMP".into(),
            tab_refresh_seconds: 5,
        }
    }
}

/// SMP 0.13's sidebar title (`Richest players`), moved to today's when a
/// server never changed it. True when something changed.
pub fn migrate(config: &mut Config) -> bool {
    if config.title == "Richest players" {
        config.title = Config::default().title;
        return true;
    }
    false
}

/// `board.json`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Data {
    /// The players who hid the sidebar, by UUID.
    hidden: BTreeSet<String>,
}

/// A line of a player's sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// The player's name, or their nickname.
    Name(String),
    /// A value of theirs or the server's: `Balance`, `Playtime`, `Online`.
    Stat { label: &'static str, value: String },
    /// An empty line.
    Gap,
    /// The server's address.
    Footer(String),
}

/// What a player's own lines show, from the other modules.
pub struct Me {
    /// Their nickname, else their name.
    pub name: String,
    pub played_seconds: i64,
}

/// `2h 05m`, `12m`: the sidebar's playtime.
pub fn short_duration(seconds: i64) -> String {
    let (h, m) = (seconds / 3600, seconds % 3600 / 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m")
    }
}

pub struct Board {
    pub config: Config,
    path: PathBuf,
    data: Data,
    changed: bool,
    /// Every account's balance.
    balances: HashMap<u128, i64>,
    /// When the balances were read, and at which economy revision.
    built_at: Option<i64>,
    built_revision: u64,
    /// What each player on was last sent.
    sent: HashMap<u128, Vec<Line>>,
    /// Built since the last `updates`: every player's lines are looked at.
    stale: bool,
    /// When the players' own lines were last looked at.
    personal_at: Option<i64>,
    tab_at: Option<i64>,
    tab_sent: HashSet<u128>,
    /// The vanished players (the glue sets it): on, but not counted online.
    pub quiet: HashSet<u128>,
}

/// `1,250`, `125.4k`, `3.2M`: short enough for the sidebar's right side.
pub fn compact(n: i64) -> String {
    let a = n.unsigned_abs();
    let sign = if n < 0 { "-" } else { "" };
    if a < 100_000 {
        let digits = a.to_string();
        let mut out = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(c);
        }
        return format!("{sign}{out}");
    }
    // Each unit ends where its one decimal would read 1000.0 (999,950 and up).
    let (value, unit) = match a {
        100_000..999_950 => (a as f64 / 1e3, "k"),
        999_950..999_950_000 => (a as f64 / 1e6, "M"),
        999_950_000..999_950_000_000 => (a as f64 / 1e9, "B"),
        999_950_000_000..999_950_000_000_000 => (a as f64 / 1e12, "T"),
        999_950_000_000_000..999_950_000_000_000_000 => (a as f64 / 1e15, "Qa"),
        _ => (a as f64 / 1e18, "Qi"),
    };
    format!("{sign}{value:.1}{unit}")
}

impl Board {
    /// `board.json` in `dir`; an error when it exists but can't be read.
    pub fn open(dir: &Path, config: Config) -> Result<Self, String> {
        let path = dir.join("board.json");
        let data = smp_store::read_json(&path)?;
        Ok(Self {
            config,
            path,
            data,
            changed: false,
            balances: HashMap::new(),
            built_at: None,
            built_revision: 0,
            sent: HashMap::new(),
            stale: false,
            personal_at: None,
            tab_at: None,
            tab_sent: HashSet::new(),
            quiet: HashSet::new(),
        })
    }

    pub fn save(&mut self) -> Result<(), String> {
        if self.changed {
            smp_store::save_json(&self.path, &self.data)?;
            self.changed = false;
        }
        Ok(())
    }

    /// Forgets what each player was sent: everyone gets theirs again at the
    /// next update (the sidebars were taken away).
    pub fn forget(&mut self) {
        self.sent.clear();
        self.tab_sent.clear();
        self.stale = true;
    }

    pub fn hidden(&self, uuid: u128) -> bool {
        self.data.hidden.contains(&smp_store::uuid_string(uuid))
    }

    /// Whether the balances should be read again: the economy changed
    /// (`revision`) and `min_seconds` passed, or `refresh_seconds` passed.
    pub fn due(&self, now: i64, revision: u64) -> bool {
        if !self.config.sidebar {
            return false;
        }
        let Some(at) = self.built_at else {
            return true;
        };
        let since = now - at;
        (revision != self.built_revision && since >= self.config.min_seconds * 1000)
            || since >= self.config.refresh_seconds * 1000
    }

    /// The balances from the accounts (UUID, name, balance).
    pub fn rebuild(&mut self, accounts: Vec<(u128, String, i64)>, now: i64, revision: u64) {
        self.balances = accounts.into_iter().map(|(u, _, b)| (u, b)).collect();
        self.built_at = Some(now);
        self.built_revision = revision;
        self.stale = true;
    }

    /// `uuid`'s sidebar: their own block, then the address.
    pub fn lines(&self, uuid: u128, me: &Me, online: usize) -> Vec<Line> {
        let balance = self.balances.get(&uuid).copied().unwrap_or(0);
        let mut lines = vec![
            Line::Name(me.name.clone()),
            Line::Stat {
                label: "Balance",
                value: compact(balance),
            },
            Line::Stat {
                label: "Playtime",
                value: short_duration(me.played_seconds),
            },
            Line::Stat {
                label: "Online",
                value: online.to_string(),
            },
        ];
        if !self.config.footer.is_empty() {
            lines.push(Line::Gap);
            lines.push(Line::Footer(self.config.footer.clone()));
        }
        lines
    }

    /// The sidebars to send now, to the players `on`: those who joined, and
    /// after a rebuild or each `refresh_seconds` those whose lines changed.
    /// `me` is asked only for the players looked at. Players who hid it get
    /// nothing; players gone are forgotten (they get it again on return).
    pub fn updates(
        &mut self,
        now: i64,
        on: &[u128],
        me: impl Fn(u128) -> Me,
    ) -> Vec<(u128, Vec<Line>)> {
        self.sent.retain(|u, _| on.contains(u));
        self.tab_sent.retain(|u| on.contains(u));
        if !self.config.sidebar || self.built_at.is_none() {
            return Vec::new();
        }
        let personal = self
            .personal_at
            .is_none_or(|t| now - t >= self.config.refresh_seconds * 1000);
        if personal {
            self.personal_at = Some(now);
        }
        let all = std::mem::take(&mut self.stale) || personal;
        let mut out = Vec::new();
        let online = on.iter().filter(|u| !self.quiet.contains(u)).count();
        for &uuid in on {
            if self.hidden(uuid) || (!all && self.sent.contains_key(&uuid)) {
                continue;
            }
            let lines = self.lines(uuid, &me(uuid), online);
            if self.sent.get(&uuid) != Some(&lines) {
                self.sent.insert(uuid, lines.clone());
                out.push((uuid, lines));
            }
        }
        out
    }

    /// Whom the Tab list goes to now: everyone each `tab_refresh_seconds`,
    /// and players who just joined.
    pub fn tab_due(&mut self, now: i64, on: &[u128]) -> Vec<u128> {
        if !self.config.tab {
            return Vec::new();
        }
        let all = self
            .tab_at
            .is_none_or(|t| now - t >= self.config.tab_refresh_seconds * 1000);
        if all {
            self.tab_at = Some(now);
        }
        let to: Vec<u128> = on
            .iter()
            .copied()
            .filter(|u| all || !self.tab_sent.contains(u))
            .collect();
        self.tab_sent.extend(to.iter().copied());
        to
    }

    /// The Tab list's header and footer.
    pub fn tab_lines(&self, tps: f64, mspt: f64, players: usize) -> (String, String) {
        let fill = |s: &str| {
            s.replace("{server}", &self.config.server_name)
                .replace("{tps}", &format!("{tps:.1}"))
                .replace("{mspt}", &format!("{mspt:.1}"))
                .replace("{players}", &players.to_string())
        };
        (fill(&self.config.tab_header), fill(&self.config.tab_footer))
    }

    /// `/sidebar [on|off]`: the answer, and the sidebar to show (true) or
    /// take away (false). None for another command.
    pub fn command(&mut self, me: &Player, line: &str) -> Option<(Vec<Out>, Option<bool>)> {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.first() != Some(&"sidebar") {
            return None;
        }
        if !self.config.sidebar {
            return Some((
                vec![Out::Error("The sidebar is off on this server.".into())],
                None,
            ));
        }
        let key = smp_store::uuid_string(me.uuid);
        let help = || {
            smp_style::help(
                "Sidebar",
                &[
                    ("/sidebar", "Toggle the sidebar."),
                    ("/sidebar on", "Show the sidebar."),
                    ("/sidebar off", "Hide the sidebar."),
                ],
                None,
            )
        };
        let show = match words[1..] {
            [] => self.hidden(me.uuid),
            ["help"] => return Some((help(), None)),
            ["on"] => true,
            ["off"] => false,
            _ => return Some((help(), None)),
        };
        if show {
            self.changed |= self.data.hidden.remove(&key);
            self.sent.remove(&me.uuid);
        } else {
            self.changed |= self.data.hidden.insert(key);
        }
        let reply = if show {
            smp_style::ok("The sidebar is on. /sidebar off hides it.")
        } else {
            smp_style::warn("The sidebar is off. /sidebar on shows it again.")
        };
        Some((vec![reply], Some(show)))
    }
}

pub const COMMANDS: [&str; 1] = ["sidebar"];

#[cfg(test)]
mod tests {
    use super::super::smp_perm::Grants;
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn dir() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("smp-board-{}-{n}", std::process::id()))
    }
    fn me(uuid: u128) -> Player {
        Player {
            uuid,
            name: format!("P{uuid}"),
            may: Grants::NONE,
        }
    }
    fn accounts(n: u128) -> Vec<(u128, String, i64)> {
        (1..=n)
            .map(|u| (u, format!("P{u}"), u as i64 * 100))
            .collect()
    }

    #[test]
    fn amounts_are_short() {
        assert_eq!(compact(0), "0");
        assert_eq!(compact(999_950_000_000), "1.0T");
        assert_eq!(compact(2_500_000_000_000_000), "2.5Qa");
        assert_eq!(compact(i64::MAX), "9.2Qi");
        assert_eq!(compact(1_250), "1,250");
        assert_eq!(compact(99_999), "99,999");
        assert_eq!(compact(125_400), "125.4k");
        assert_eq!(compact(3_210_000), "3.2M");
        assert_eq!(compact(7_000_000_000), "7.0B");
        // A value that rounds up to 1000 moves to the next unit.
        assert_eq!(compact(999_949), "999.9k");
        assert_eq!(compact(999_950), "1.0M");
        assert_eq!(compact(999_949_999), "999.9M");
        assert_eq!(compact(999_950_000), "1.0B");
        assert_eq!(compact(-999_950), "-1.0M");
        assert_eq!(compact(100_000), "100.0k");
    }

    fn me_of(uuid: u128) -> Me {
        Me {
            name: format!("P{uuid}"),
            played_seconds: 7_500,
        }
    }

    #[test]
    fn durations_are_short() {
        assert_eq!(short_duration(0), "0m");
        assert_eq!(short_duration(12 * 60 + 59), "12m");
        assert_eq!(short_duration(7_500), "2h 05m");
    }

    #[test]
    fn the_sidebar_shows_the_player_then_the_address_and_no_ranking() {
        let d = dir();
        let mut b = Board::open(&d, Config::default()).unwrap();
        assert!(b.due(0, 0));
        b.rebuild(accounts(12), 0, 1);
        let rocky = Me {
            name: "Rocky".into(),
            played_seconds: 7_500,
        };
        let stat = |label, value: &str| Line::Stat {
            label,
            value: value.into(),
        };
        assert_eq!(
            b.lines(11, &rocky, 42),
            vec![
                Line::Name("Rocky".into()),
                stat("Balance", "1,100"),
                stat("Playtime", "2h 05m"),
                stat("Online", "42"),
                Line::Gap,
                Line::Footer("play.playhorizon.dev".into()),
            ]
        );
        // A player with no account yet; a server with no address.
        assert_eq!(b.lines(99, &rocky, 1)[1], stat("Balance", "0"));
        b.config.footer.clear();
        assert_eq!(b.lines(99, &rocky, 1).len(), 4);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_old_title_moves_to_the_new_one_and_a_set_one_stays() {
        let mut old = Config {
            title: "Richest players".into(),
            ..Config::default()
        };
        assert!(migrate(&mut old));
        assert_eq!(old, Config::default());
        assert!(!migrate(&mut old));
        let mut own = Config {
            title: "My server".into(),
            ..Config::default()
        };
        assert!(!migrate(&mut own));
        assert_eq!(own.title, "My server");
    }

    #[test]
    fn an_old_config_with_a_top_still_reads() {
        let old = serde_json::json!({ "title": "Horizon SMP", "top": 3 });
        let c: Config = serde_json::from_value(old).unwrap();
        assert_eq!(c, Config::default());
    }

    #[test]
    fn sidebars_go_out_on_join_on_a_balance_change_and_on_the_refresh() {
        let d = dir();
        let mut b = Board::open(&d, Config::default()).unwrap();
        b.rebuild(accounts(3), 0, 1);
        let asked = std::cell::Cell::new(0);
        let me = |u| {
            asked.set(asked.get() + 1);
            me_of(u)
        };
        assert_eq!(b.updates(0, &[1, 2], me).len(), 2);
        // Nothing new within the refresh: nobody is even looked at.
        asked.set(0);
        assert!(b.updates(1_000, &[1, 2], me).is_empty());
        assert_eq!(asked.get(), 0);
        assert!(!b.due(1_000, 1), "no change, not a minute yet");
        assert!(!b.due(1_000, 2), "changed, but within min_seconds");
        assert!(b.due(5_000, 2));
        b.rebuild(accounts(3), 5_000, 2);
        assert!(b.updates(5_000, &[1, 2], me).is_empty(), "same lines");
        // Player 1 gets richer: only their own sidebar changes.
        let mut a = accounts(3);
        a[0].2 = 1_000;
        b.rebuild(a, 10_000, 3);
        let sent = b.updates(10_000, &[1, 2], me);
        assert_eq!(sent.iter().map(|s| s.0).collect::<Vec<_>>(), vec![1]);
        // A newcomer gets theirs at once, and only they are looked at.
        asked.set(0);
        assert_eq!(b.updates(11_000, &[1, 2, 3], me).len(), 1);
        assert_eq!(asked.get(), 1);
        // One who left gets it on return.
        b.updates(12_000, &[2, 3], me);
        assert_eq!(b.updates(13_000, &[1, 2, 3], me).len(), 1);
        // Within the minute player 2 still shows 2 online; the minute's
        // refresh mends it, and sends nothing to the others.
        assert_eq!(b.updates(30_000, &[1, 2, 3], me).len(), 0);
        let sent = b.updates(60_000, &[1, 2, 3], me);
        assert_eq!(sent.iter().map(|s| s.0).collect::<Vec<_>>(), vec![2]);
        assert!(b.due(70_000, 3), "a minute passed");
        // A vanished player isn't counted, at the next refresh.
        b.quiet.insert(3);
        let sent = b.updates(120_000, &[1, 2, 3], me);
        assert_eq!(sent.len(), 3, "everyone's count changed");
        let online = Line::Stat {
            label: "Online",
            value: "2".into(),
        };
        assert!(sent[0].1.contains(&online), "{:?}", sent[0].1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_hidden_sidebar_stays_hidden_after_a_restart() {
        let d = dir();
        let mut b = Board::open(&d, Config::default()).unwrap();
        b.rebuild(accounts(3), 0, 1);
        let (out, show) = b.command(&me(1), "sidebar off").unwrap();
        assert_eq!(show, Some(false));
        assert!(out[0].plain().contains("off"), "{out:?}");
        assert_eq!(b.updates(0, &[1, 2], me_of).len(), 1, "only player 2");
        b.save().unwrap();
        let mut b = Board::open(&d, Config::default()).unwrap();
        assert!(b.hidden(1));
        b.rebuild(accounts(3), 0, 1);
        assert_eq!(b.updates(0, &[1], me_of).len(), 0);
        // `/sidebar` toggles it back on, and it is sent at the next update.
        let (_, show) = b.command(&me(1), "sidebar").unwrap();
        assert_eq!(show, Some(true));
        assert_eq!(b.updates(1_000, &[1], me_of).len(), 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_tab_list_fills_its_placeholders_and_goes_to_newcomers_at_once() {
        let d = dir();
        let mut b = Board::open(&d, Config::default()).unwrap();
        let (h, f) = b.tab_lines(19.96, 6.3, 42);
        assert_eq!(
            (h.as_str(), f.as_str()),
            ("Horizon SMP", "TPS 20.0 · 42 online")
        );
        assert_eq!(b.tab_due(0, &[1, 2]), vec![1, 2]);
        assert!(b.tab_due(1_000, &[1, 2]).is_empty());
        assert_eq!(b.tab_due(2_000, &[1, 2, 3]), vec![3]);
        assert_eq!(b.tab_due(5_000, &[1, 2, 3]), vec![1, 2, 3]);
        let _ = std::fs::remove_dir_all(d);
    }
}
