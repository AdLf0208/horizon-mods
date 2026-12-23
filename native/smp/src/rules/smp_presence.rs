// Who is on, and how: a welcome for a player's first join (a line to
// everyone, the welcome and the rules to the newcomer), a reward once a day
// for playing, AFK players (no new movement, interaction or SMP command for
// `afk_minutes`) left out of the sleep count, and a limit on how
// fast one player runs the SMP's commands. Looked at once a second, never
// per tick. No game types. Added to the game as `game::smp_presence`; also
// a module of this crate, for its tests.

use super::smp_economy::{Out, Player};
use super::smp_perm::May;
use super::smp_store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

/// `config.json`'s `presence` section.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The line everyone sees when a player joins for the first time
    /// (`{player}` filled in); empty: none.
    pub first_join: String,
    /// What the newcomer reads, before the rules.
    pub welcome: Vec<String>,
    /// Paid once a day (UTC) to each player who is on; 0: none.
    pub daily_reward: i64,
    /// Minutes of active play a day before the reward: an alt
    /// that only logs in gets nothing.
    pub reward_after_minutes: i64,
    /// Minutes without activity before a player is AFK;
    /// 0: never.
    pub afk_minutes: i64,
    /// Whether everyone hears that a player is AFK (else only them).
    pub afk_announce: bool,
    /// Minutes from the last activity, including the time before AFK status.
    /// Zero disables the warning or the entire disconnect policy, respectively.
    pub afk_warning_minutes: i64,
    pub afk_first_kick_minutes: i64,
    pub afk_kick_minutes: i64,
    /// Successive reconnect waits. Repeat the last step. Empty allows immediate rejoin.
    pub afk_cooldown_minutes: Vec<u32>,
    /// Hours since the last AFK disconnect before the first step applies again.
    pub afk_reset_hours: u32,
    /// At most this many SMP commands in `spam_seconds` a player (operators
    /// of level 3 aside); 0: no limit.
    pub spam_commands: usize,
    pub spam_seconds: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            first_join: "{player} joined for the first time: welcome!".into(),
            welcome: vec![
                "Welcome to the server, {player}!".into(),
                "Set a home with /sethome, claim your land with /claim, see the richest with /baltop.".into(),
            ],
            daily_reward: 50,
            reward_after_minutes: 10,
            afk_minutes: 5,
            afk_announce: false,
            afk_warning_minutes: 15,
            afk_first_kick_minutes: 30,
            afk_kick_minutes: 20,
            afk_cooldown_minutes: vec![5, 10, 20, 40, 60],
            afk_reset_hours: 24,
            spam_commands: 8,
            spam_seconds: 5,
        }
    }
}

/// `presence.json`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Data {
    /// The players who have joined, by UUID.
    known: BTreeSet<String>,
    /// The last day (UTC, `yyyy-mm-dd`) each player got the daily reward.
    rewarded: BTreeMap<String, String>,
    /// Only confirmed AFK disconnects survive a restart.
    afk_disconnects: BTreeMap<String, Disconnect>,
}

#[derive(Serialize, Deserialize)]
struct Disconnect {
    at_ms: i64,
    until_ms: i64,
    // None is the free first disconnect. Older numeric steps retain their meaning.
    step: Option<usize>,
}

fn wait_time(ms: i64) -> String {
    let seconds = ms.saturating_add(999) / 1000;
    match (seconds / 60, seconds % 60) {
        (0, s) => format!("{s}s"),
        (m, 0) => format!("{m}m"),
        (m, s) => format!("{m}m {s}s"),
    }
}

struct Idle {
    since: i64,
    warned: bool,
}

pub(crate) enum AfkAction {
    Warn(String),
    Kick,
}

/// A player on, as the presence sees them: where they are and look.
pub struct Seen {
    pub uuid: u128,
    pub name: String,
    /// x, y, z, yaw, pitch.
    pub pose: [f64; 5],
    /// Chat, a menu click or a world interaction since the last sample.
    pub interacted: bool,
    /// A block, item or entity used since the last sample. Holding the button
    /// repeats it, so it counts once until they move or look elsewhere.
    pub used: bool,
}

struct Activity {
    last_active: i64,
    /// Whether this session has had real input: until then it earns nothing.
    input: bool,
    /// Where they stood and looked at their last counted use.
    used_at: Option<[f64; 5]>,
    /// Representative poses and their last visit (ms), oldest visit first.
    trail: VecDeque<([f64; 5], i64)>,
}

impl Activity {
    fn moved(&mut self, pose: [f64; 5], now: i64) -> bool {
        const TRAIL_SECONDS: usize = 5 * 60;

        // Keep the latest anchor even across a long gap between samples.
        // A stationary player must not wake when their trail expires.
        while self.trail.len() > 1 && now - self.trail[0].1 > TRAIL_SECONDS as i64 * 1000 {
            self.trail.pop_front();
        }
        let [x, y, z, yaw, pitch] = pose;
        let visited = self
            .trail
            .iter()
            .rposition(|&([ax, ay, az, facing, tilt], _)| {
                let dx = x - ax;
                let dz = z - az;
                dx * dx + dz * dz < 1.0
                    && (y - ay).abs() < 1.75
                    && (pitch - tilt).abs() < 10.0
                    && ((yaw - facing + 180.0).rem_euclid(360.0) - 180.0).abs() < 10.0
            });
        if let Some(i) = visited {
            // Refresh the visit, keeping the anchor fixed so slow movement adds up.
            let (anchor, _) = self.trail.remove(i).unwrap();
            self.trail.push_back((anchor, now));
            return false;
        }
        // Five minutes at one sample per second, even if ticks run fast.
        if self.trail.len() == TRAIL_SECONDS {
            self.trail.pop_front();
        }
        self.trail.push_back((pose, now));
        true
    }
}

/// What the game does for the presence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// Pays the daily reward (logged as `daily_reward`).
    Reward(u128),
    /// Leaves the player out of the sleep count, or counts them again.
    Sleep(u128, bool),
}

pub struct Presence {
    pub config: Config,
    path: PathBuf,
    data: Data,
    dirty: bool,
    on: HashMap<u128, Activity>,
    afk: HashMap<u128, Idle>,
    /// Each player's last commands (ms), for the limit.
    recent: HashMap<u128, VecDeque<i64>>,
    /// Seconds each player was active today (UTC day), toward the reward;
    /// not kept over a restart.
    played_today: HashMap<u128, (String, i64)>,
    /// The vanished players (the glue sets it): their first join and AFK
    /// are told to them only, never announced.
    pub quiet: HashSet<u128>,
}

impl Presence {
    /// Opens `presence.json`. Without it, the players `known` already (the
    /// economy's accounts) aren't welcomed as newcomers.
    pub fn open(
        dir: &Path,
        config: Config,
        known: impl IntoIterator<Item = u128>,
    ) -> Result<Self, String> {
        let path = dir.join("presence.json");
        let fresh = !smp_store::exists(&path);
        let mut data: Data = smp_store::read_json(&path)?;
        if fresh {
            data.known = known.into_iter().map(smp_store::uuid_string).collect();
        }
        Ok(Self {
            config,
            path,
            data,
            dirty: fresh,
            on: HashMap::new(),
            afk: HashMap::new(),
            recent: HashMap::new(),
            played_today: HashMap::new(),
            quiet: HashSet::new(),
        })
    }

    pub fn save(&mut self) -> Result<(), String> {
        if self.dirty {
            smp_store::save_json(&self.path, &self.data)?;
            self.dirty = false;
        }
        Ok(())
    }

    /// Once a second: who joined, who left, who moved; `today` is the UTC
    /// date, `rules` `/rules`' lines.
    pub fn tick(
        &mut self,
        players: &[Seen],
        today: &str,
        now: i64,
        rules: &[String],
    ) -> (Vec<Out>, Vec<Act>) {
        let (mut out, mut acts) = (Vec::new(), Vec::new());
        let gone: Vec<u128> = self
            .on
            .keys()
            .filter(|u| !players.iter().any(|p| p.uuid == **u))
            .copied()
            .collect();
        for uuid in gone {
            acts.extend(self.left(uuid));
        }
        for p in players {
            let key = smp_store::uuid_string(p.uuid);
            let Some(activity) = self.on.get_mut(&p.uuid) else {
                // Joined.
                self.on.insert(
                    p.uuid,
                    Activity {
                        last_active: now,
                        input: false,
                        used_at: None,
                        trail: VecDeque::from([(p.pose, now)]),
                    },
                );
                if self.data.known.insert(key.clone()) {
                    self.dirty = true;
                    let fill = |l: &str| l.replace("{player}", &p.name);
                    if !self.config.first_join.is_empty() && !self.quiet.contains(&p.uuid) {
                        out.push(Out::All(fill(&self.config.first_join)));
                    }
                    out.extend(
                        self.config
                            .welcome
                            .iter()
                            .map(|l| Out::Tell(p.uuid, fill(l))),
                    );
                    if !rules.is_empty() {
                        out.push(Out::Tell(p.uuid, "The rules:".into()));
                        out.extend(
                            rules
                                .iter()
                                .enumerate()
                                .map(|(i, r)| Out::Tell(p.uuid, format!("{}. {r}", i + 1))),
                        );
                    }
                }
                continue;
            };
            let used = p.used && activity.used_at.replace(p.pose) != Some(p.pose);
            if activity.moved(p.pose, now) || p.interacted || used {
                activity.last_active = now;
                activity.input = true;
                if self.afk.remove(&p.uuid).is_some() {
                    out.extend(self.back(p.uuid, &p.name, &mut acts));
                }
            } else if self.config.afk_minutes > 0
                && now - activity.last_active >= self.config.afk_minutes.saturating_mul(60_000)
                && let std::collections::hash_map::Entry::Vacant(slot) = self.afk.entry(p.uuid)
            {
                slot.insert(Idle {
                    since: activity.last_active,
                    warned: false,
                });
                out.push(self.away(p.uuid, &p.name, &mut acts));
            }
        }
        // Each second with activity in the last minute counts toward today's reward.
        if self.config.daily_reward > 0 {
            let need = self.config.reward_after_minutes.max(0) * 60;
            for p in players {
                let key = smp_store::uuid_string(p.uuid);
                if self.data.rewarded.get(&key).map(String::as_str) == Some(today) {
                    continue;
                }
                let activity = &self.on[&p.uuid];
                let active = activity.input && now - activity.last_active < 60_000;
                let day = self
                    .played_today
                    .entry(p.uuid)
                    .or_insert_with(|| (today.to_owned(), 0));
                if day.0 != today {
                    *day = (today.to_owned(), 0);
                }
                if active {
                    day.1 += 1;
                }
                if day.1 >= need {
                    self.data.rewarded.insert(key, today.to_owned());
                    self.dirty = true;
                    acts.push(Act::Reward(p.uuid));
                }
            }
        }
        (out, acts)
    }

    pub(crate) fn unstarted(&self, uuid: u128) -> bool {
        self.on.get(&uuid).is_some_and(|a| !a.input)
    }

    pub(crate) fn is_afk(&self, uuid: u128) -> bool {
        self.afk.contains_key(&uuid)
    }

    /// A fast reconnect can happen between two roster samples.
    pub(crate) fn left(&mut self, uuid: u128) -> Option<Act> {
        self.on.remove(&uuid);
        self.recent.remove(&uuid);
        self.afk.remove(&uuid).map(|_| Act::Sleep(uuid, false))
    }

    pub(crate) fn pause(&mut self) -> Vec<Act> {
        self.on.clear();
        self.afk
            .drain()
            .map(|(u, _)| Act::Sleep(u, false))
            .collect()
    }

    // The first disconnect starts a streak but allows immediate reconnection.
    fn kick_policy(&self, uuid: u128, now: i64) -> (i64, Option<usize>) {
        if self.config.afk_kick_minutes <= 0 {
            return (0, None);
        }
        let reset = i64::from(self.config.afk_reset_hours) * 3_600_000;
        let previous = self
            .data
            .afk_disconnects
            .get(&smp_store::uuid_string(uuid))
            .filter(|last| now.saturating_sub(last.at_ms) < reset);
        let Some(last) = previous else {
            return (
                self.config.afk_first_kick_minutes.saturating_mul(60_000),
                None,
            );
        };
        let next = last.step.map_or(0, |step| step.saturating_add(1));
        let maximum = self.config.afk_cooldown_minutes.len().saturating_sub(1);
        (
            self.config.afk_kick_minutes.saturating_mul(60_000),
            Some(next.min(maximum)),
        )
    }

    /// Check staff permissions only when a warning or disconnect is due.
    pub(crate) fn afk_action(
        &mut self,
        uuid: u128,
        now: i64,
        exempt: impl FnOnce() -> bool,
    ) -> Option<AfkAction> {
        let (kick, _) = self.kick_policy(uuid, now);
        let idle = self.afk.get_mut(&uuid)?;
        let warn = self.config.afk_warning_minutes.saturating_mul(60_000);
        let elapsed = now.saturating_sub(idle.since);
        // A kick set before the warning still gets one, a minute ahead.
        let warn = if kick > 0 {
            warn.min(kick.saturating_sub(60_000).max(1))
        } else {
            warn
        };
        let warning_due = !idle.warned && self.config.afk_warning_minutes > 0 && elapsed >= warn;
        if kick <= 0 || (elapsed < kick && !warning_due) {
            return None;
        }
        if self.quiet.contains(&uuid) || exempt() {
            // End an exemption with time to respond, even after a long observation.
            idle.since = now;
            idle.warned = false;
            return None;
        }
        if elapsed >= kick && !warning_due {
            return Some(AfkAction::Kick);
        }
        idle.warned = true;
        // Warned late (one long sample passed both): a minute to answer.
        let left = if elapsed < kick {
            kick - elapsed
        } else {
            idle.since = now - (kick - 60_000);
            60_000
        };
        let left = wait_time(left);
        Some(AfkAction::Warn(format!(
            "You're AFK. Move or interact within {left} to stay connected."
        )))
    }

    /// The owning region calls this after rechecking the session. A declined
    /// disconnect (including an already closing connection) earns no cooldown.
    pub(crate) fn disconnect_afk(
        &mut self,
        uuid: u128,
        now: i64,
        disconnect: impl FnOnce(String) -> bool,
    ) {
        let (kick, step) = self.kick_policy(uuid, now);
        let Some(idle) = self.afk.get_mut(&uuid) else {
            return;
        };
        if kick <= 0 || now.saturating_sub(idle.since) < kick {
            return;
        }
        let key = smp_store::uuid_string(uuid);
        let reset = i64::from(self.config.afk_reset_hours) * 3_600_000;
        let steps = &self.config.afk_cooldown_minutes;
        let minutes = step.and_then(|i| steps.get(i)).copied().unwrap_or(0);
        let delay = i64::from(minutes) * 60_000;
        let mut reason = format!("Disconnected after {} AFK.", wait_time(kick));
        if delay > 0 {
            reason.push_str(&format!(" Reconnect in {}.", wait_time(delay)));
        } else {
            reason.push_str(" You can reconnect now.");
        }
        if !disconnect(reason) {
            return;
        }
        // The roster can still contain the kicked session until the next poll.
        idle.since = now;
        self.data
            .afk_disconnects
            .retain(|_, entry| entry.until_ms > now || now.saturating_sub(entry.at_ms) < reset);
        self.data.afk_disconnects.insert(
            key,
            Disconnect {
                at_ms: now,
                until_ms: now.saturating_add(delay),
                step,
            },
        );
        self.dirty = true;
    }

    pub(crate) fn login_denial(&self, uuid: u128, now: i64) -> Option<String> {
        if self.config.afk_minutes <= 0
            || self.config.afk_kick_minutes <= 0
            || self.config.afk_cooldown_minutes.is_empty()
        {
            return None;
        }
        let last = self
            .data
            .afk_disconnects
            .get(&smp_store::uuid_string(uuid))?;
        let left = last.until_ms.saturating_sub(now);
        (left > 0).then(|| format!("AFK cooldown. Reconnect in {}.", wait_time(left)))
    }

    fn away(&mut self, uuid: u128, name: &str, acts: &mut Vec<Act>) -> Out {
        acts.push(Act::Sleep(uuid, true));
        if self.config.afk_announce && !self.quiet.contains(&uuid) {
            Out::All(format!("{name} is AFK."))
        } else {
            Out::Tell(
                uuid,
                "You are AFK: you don't count for sleeping until you move.".into(),
            )
        }
    }

    fn back(&mut self, uuid: u128, name: &str, acts: &mut Vec<Act>) -> Vec<Out> {
        acts.push(Act::Sleep(uuid, false));
        vec![if self.config.afk_announce && !self.quiet.contains(&uuid) {
            Out::All(format!("{name} is back."))
        } else {
            Out::Tell(uuid, "You are back.".into())
        }]
    }

    /// Before each of a player's SMP commands: counts it as activity, and
    /// refuses it past the limit.
    pub fn allow(&mut self, me: &Player, now: i64) -> Result<(Vec<Out>, Vec<Act>), Out> {
        let (limit, window) = (self.config.spam_commands, self.config.spam_seconds * 1000);
        if limit > 0 && !me.may.has(May::SpamBypass) {
            let recent = self.recent.entry(me.uuid).or_default();
            while recent.front().is_some_and(|t| now - t >= window) {
                recent.pop_front();
            }
            if recent.len() >= limit {
                return Err(Out::Error(format!(
                    "Slow down: at most {limit} commands every {} s.",
                    self.config.spam_seconds
                )));
            }
            recent.push_back(now);
        }
        if let Some(activity) = self.on.get_mut(&me.uuid) {
            activity.last_active = now;
        }
        let mut acts = Vec::new();
        let out = if self.afk.remove(&me.uuid).is_some() {
            self.back(me.uuid, &me.name, &mut acts)
        } else {
            Vec::new()
        };
        Ok((out, acts))
    }
}

#[cfg(test)]
mod tests {
    use super::super::smp_perm::Grants;
    use super::*;

    const A: u128 = 1;
    const B: u128 = 2;

    fn seen(uuid: u128, x: f64) -> Seen {
        Seen {
            uuid,
            name: if uuid == A { "Alex" } else { "Steve" }.into(),
            pose: [x, 64.0, 0.0, 0.0, 0.0],
            interacted: false,
            used: false,
        }
    }

    fn me(uuid: u128) -> Player {
        Player {
            uuid,
            name: "Alex".into(),
            may: Grants::NONE,
        }
    }

    fn open(known: Vec<u128>) -> (Presence, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "smp-presence-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (Presence::open(&dir, Config::default(), known).unwrap(), dir)
    }

    #[test]
    fn a_held_use_counts_once_and_a_session_starts_counting_at_its_first_input() {
        let (mut p, _dir) = open(vec![A]);
        p.config.afk_minutes = 1;
        let using = |x| Seen {
            used: true,
            ..seen(A, x)
        };
        p.tick(&[seen(A, 0.0)], "2026-10-31", 0, &[]);
        assert!(p.unstarted(A));
        p.tick(&[using(0.0)], "2026-10-31", 1_000, &[]);
        assert!(!p.unstarted(A));
        // The same use, held for a minute without moving or looking.
        for second in 2..=61 {
            p.tick(&[using(0.0)], "2026-10-31", second * 1_000, &[]);
        }
        assert!(p.is_afk(A));
        p.tick(&[using(9.0)], "2026-10-31", 62_000, &[]);
        assert!(!p.is_afk(A));
    }

    #[test]
    fn a_kick_set_before_the_warning_still_warns_first() {
        for late in [false, true] {
            let (mut p, _dir) = open(vec![A]);
            p.config.afk_minutes = 1;
            p.config.afk_first_kick_minutes = 10;
            p.config.afk_warning_minutes = 15;
            p.tick(&[seen(A, 0.0)], "2026-10-31", 0, &[]);
            p.tick(&[seen(A, 0.0)], "2026-10-31", 60_000, &[]);
            let at = if late { 20 * 60_000 } else { 9 * 60_000 };
            assert!(matches!(
                p.afk_action(A, at, || false),
                Some(AfkAction::Warn(_))
            ));
            assert!(p.afk_action(A, at + 59_000, || false).is_none());
            assert!(matches!(
                p.afk_action(A, at + 60_000, || false),
                Some(AfkAction::Kick)
            ));
        }
    }

    #[test]
    fn a_vanished_player_is_never_announced() {
        let (mut p, _dir) = open(vec![]);
        p.config.afk_announce = true;
        p.quiet.insert(A);
        let (out, _) = p.tick(&[seen(A, 0.0)], "2026-10-31", 0, &[]);
        assert!(
            !out.iter().any(|o| matches!(o, Out::All(_))),
            "no first join: {out:?}"
        );
        let afk = p.config.afk_minutes * 60_000;
        let (out, acts) = p.tick(&[seen(A, 0.0)], "2026-10-31", afk, &[]);
        assert!(
            matches!(&out[..], [Out::Tell(A, _)]),
            "AFK told to them only: {out:?}"
        );
        assert!(acts.contains(&Act::Sleep(A, true)));
        let (out, _) = p.tick(&[seen(A, 5.0)], "2026-10-31", afk + 1_000, &[]);
        assert!(
            matches!(&out[..], [Out::Tell(A, _)]),
            "back told to them only: {out:?}"
        );
    }

    #[test]
    fn a_first_join_is_welcomed_once_and_known_players_are_not() {
        let (mut p, dir) = open(vec![B]);
        let rules = vec!["Be kind.".to_owned()];
        let (out, _) = p.tick(&[seen(A, 0.0), seen(B, 0.0)], "2026-10-31", 0, &rules);
        let all: Vec<_> = out.iter().filter(|o| matches!(o, Out::All(_))).collect();
        assert_eq!(all.len(), 1, "{out:?}");
        assert!(matches!(all[0], Out::All(l) if l.starts_with("Alex joined for the first time")));
        assert!(
            out.iter()
                .any(|o| matches!(o, Out::Tell(A, l) if l == "1. Be kind."))
        );
        assert!(!out.iter().any(|o| matches!(o, Out::Tell(B, _))));
        p.save().unwrap();
        // Back after leaving, or after a restart: no welcome.
        p.tick(&[], "2026-10-31", 1_000, &rules);
        let (out, _) = p.tick(&[seen(A, 0.0)], "2026-10-31", 2_000, &rules);
        assert!(out.is_empty(), "{out:?}");
        let mut again = Presence::open(&dir, Config::default(), []).unwrap();
        let (out, _) = again.tick(&[seen(A, 0.0)], "2026-10-31", 0, &rules);
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn the_daily_reward_comes_once_a_day() {
        let (mut p, _) = open(vec![]);
        p.config.reward_after_minutes = 0;
        let (_, acts) = p.tick(&[seen(A, 0.0)], "2026-10-31", 0, &[]);
        assert_eq!(acts, vec![Act::Reward(A)]);
        p.tick(&[], "2026-10-31", 1_000, &[]);
        let (_, acts) = p.tick(&[seen(A, 0.0)], "2026-10-31", 2_000, &[]);
        assert!(acts.is_empty(), "{acts:?}");
        // Midnight with the player on.
        let (_, acts) = p.tick(&[seen(A, 0.0)], "2026-11-01", 3_000, &[]);
        assert_eq!(acts, vec![Act::Reward(A)]);
    }

    #[test]
    fn the_daily_reward_needs_ten_minutes_of_play_so_logging_in_alts_get_nothing() {
        let (mut p, _) = open(vec![A, B]);
        let mut x = 0.0;
        let mut rewarded = Vec::new();
        for s in 0..700 {
            x += 1.0;
            // Alex walks; Steve (an alt) stands still after logging in.
            let (_, acts) = p.tick(&[seen(A, x), seen(B, 0.0)], "2026-10-31", s * 1000, &[]);
            rewarded.extend(acts.into_iter().filter_map(|a| match a {
                Act::Reward(u) => Some((u, s)),
                _ => None,
            }));
        }
        // Alex: rewarded after 600 seconds from the first step. Steve, without
        // any input, earns nothing.
        assert_eq!(rewarded, vec![(A, 600)]);
        // Leaving and coming back the same day: the count goes on.
        let (mut q, _) = open(vec![A]);
        for s in 0..300 {
            q.tick(&[seen(A, s as f64)], "2026-10-31", s * 1000, &[]);
        }
        q.tick(&[], "2026-10-31", 400_000, &[]);
        let mut got = false;
        for s in 0..302 {
            let (_, acts) = q.tick(&[seen(A, s as f64)], "2026-10-31", 500_000 + s * 1000, &[]);
            got |= acts.contains(&Act::Reward(A));
        }
        assert!(got);
    }

    #[test]
    fn water_bobbing_and_circuits_go_idle_while_swimming_away_stays_active() {
        let swimmer = 3;
        let (mut p, _) = open(vec![A, B, swimmer]);
        let mut actions = Vec::new();
        for s in 0..700 {
            let mut bobbing = seen(A, 0.0);
            bobbing.pose[1] += (s % 2) as f64 * 0.6;
            bobbing.pose[3] = if s % 2 == 0 { 179.9 } else { -179.9 };
            let angle = s as f64 * std::f64::consts::TAU / 13.7;
            let mut circle = seen(B, 3.0 * angle.cos());
            circle.pose[2] = 3.0 * angle.sin();
            circle.pose[3] = angle.to_degrees();
            let swimming = seen(swimmer, s as f64 * 0.3);
            let (_, acts) = p.tick(&[bobbing, circle, swimming], "d", s * 1000, &[]);
            actions.extend(acts);
        }
        assert_eq!(
            actions,
            [
                Act::Sleep(A, true),
                Act::Sleep(B, true),
                Act::Reward(swimmer)
            ]
        );
    }

    #[test]
    fn a_slow_turn_across_the_yaw_boundary_wakes_only_after_ten_degrees() {
        let (mut p, _) = open(vec![A]);
        let looking = |yaw| {
            let mut player = seen(A, 0.0);
            player.pose[3] = yaw;
            player
        };
        p.tick(&[looking(179.0)], "d", 0, &[]);
        let (_, acts) = p.tick(&[looking(-179.0)], "d", 300_000, &[]);
        assert_eq!(acts, [Act::Sleep(A, true)]);
        let (_, acts) = p.tick(&[looking(-171.0)], "d", 301_000, &[]);
        assert_eq!(acts, [Act::Sleep(A, false)]);
    }

    #[test]
    fn stationary_interactions_wake_a_player_and_count_toward_the_reward() {
        let (mut p, _) = open(vec![A]);
        p.tick(&[seen(A, 0.0)], "d", 0, &[]);
        let (_, acts) = p.tick(&[seen(A, 0.0)], "d", 300_000, &[]);
        assert_eq!(acts, [Act::Sleep(A, true)]);

        let mut actions = Vec::new();
        for s in 0..600 {
            let mut player = seen(A, 0.0);
            player.interacted = s % 45 == 0;
            let (_, acts) = p.tick(&[player], "d", 301_000 + s * 1000, &[]);
            actions.extend(acts);
        }
        assert_eq!(actions, [Act::Sleep(A, false), Act::Reward(A)]);
    }

    #[test]
    fn returning_to_an_old_position_after_standing_still_wakes_the_player() {
        let (mut p, _) = open(vec![A]);
        p.tick(&[seen(A, 0.0)], "d", 0, &[]);
        p.tick(&[seen(A, 1.0)], "d", 1_000, &[]);
        let (_, acts) = p.tick(&[seen(A, 1.0)], "d", 301_000, &[]);
        assert_eq!(acts, [Act::Sleep(A, true)]);
        let (_, acts) = p.tick(&[seen(A, 0.0)], "d", 302_000, &[]);
        assert_eq!(acts, [Act::Sleep(A, false)]);
    }

    #[test]
    fn a_still_player_goes_afk_and_comes_back_by_moving_or_a_command() {
        let (mut p, _) = open(vec![A]);
        p.config.daily_reward = 0;
        p.tick(&[seen(A, 0.0)], "d", 0, &[]);
        let (_, acts) = p.tick(&[seen(A, 0.0)], "d", 299_000, &[]);
        assert!(acts.is_empty());
        let (out, acts) = p.tick(&[seen(A, 0.0)], "d", 300_000, &[]);
        assert_eq!(acts, vec![Act::Sleep(A, true)]);
        assert!(matches!(&out[..], [Out::Tell(A, _)]));
        let (_, acts) = p.tick(&[seen(A, 0.0)], "d", 301_000, &[]);
        assert!(acts.is_empty(), "once");
        let (_, acts) = p.tick(&[seen(A, 1.0)], "d", 302_000, &[]);
        assert_eq!(acts, vec![Act::Sleep(A, false)]);
        // A command, after AFK again.
        let (_, acts) = p.tick(&[seen(A, 1.0)], "d", 603_000, &[]);
        assert_eq!(acts, vec![Act::Sleep(A, true)]);
        let (_, acts) = p.allow(&me(A), 604_000).unwrap();
        assert_eq!(acts, vec![Act::Sleep(A, false)]);
        // Leaving while AFK counts them again.
        let (_, acts) = p.tick(&[seen(A, 1.0)], "d", 905_000, &[]);
        assert_eq!(acts, vec![Act::Sleep(A, true)]);
        let (_, acts) = p.tick(&[], "d", 906_000, &[]);
        assert_eq!(acts, vec![Act::Sleep(A, false)]);
    }

    #[test]
    fn a_repeated_circuit_gets_one_warning_then_a_disconnect() {
        let (mut p, _) = open(vec![A]);
        p.config.afk_announce = true;
        // The second position is new at 1s. Revisiting either anchor is idle.
        let mut warnings = Vec::new();
        let mut kicks = Vec::new();
        for s in 0..=1801 {
            let now = s * 1000;
            p.tick(&[seen(A, (s % 2) as f64 * 2.0)], "d", now, &[]);
            match p.afk_action(A, now, || false) {
                Some(AfkAction::Warn(line)) => {
                    assert!(line.contains("15m"), "{line}");
                    warnings.push(s);
                }
                Some(AfkAction::Kick) => kicks.push(s),
                None => {}
            }
        }
        assert_eq!(warnings, [901]);
        assert_eq!(kicks, [1801]);
    }

    #[test]
    fn activity_and_exemptions_cancel_escalation() {
        let (mut p, _) = open(vec![A, B]);
        p.quiet.insert(B);
        for now in [0, 900_000, 1_200_000] {
            p.tick(&[seen(A, 0.0), seen(B, 0.0)], "d", now, &[]);
            assert!(p.afk_action(A, now, || true).is_none());
            assert!(p.afk_action(B, now, || false).is_none());
        }
        assert!(p.afk_action(A, 1_201_000, || false).is_none());
        p.tick(&[seen(A, 0.0)], "d", 1_800_000, &[]);
        assert!(matches!(
            p.afk_action(A, 1_800_000, || false),
            Some(AfkAction::Warn(_))
        ));
        let mut click = seen(A, 0.0);
        click.interacted = true;
        p.tick(&[click], "d", 2_100_000, &[]);
        assert!(p.afk_action(A, 2_100_000, || false).is_none());
        p.tick(&[seen(A, 0.0)], "d", 3_000_000, &[]);
        assert!(matches!(
            p.afk_action(A, 3_000_000, || false),
            Some(AfkAction::Warn(_))
        ));
        p.allow(&me(A), 3_100_000).unwrap();
        assert!(p.afk_action(A, 3_300_000, || false).is_none());
    }

    #[test]
    fn only_successful_afk_disconnects_count_across_restarts() {
        let (mut p, dir) = open(vec![A, B]);
        p.tick(&[seen(A, 0.0)], "d", 0, &[]);
        p.tick(&[seen(A, 0.0)], "d", 1_200_000, &[]);
        assert!(matches!(
            p.afk_action(A, 1_200_000, || false),
            Some(AfkAction::Warn(_))
        ));
        p.disconnect_afk(A, 1_200_000, |_| panic!("early kick"));
        p.disconnect_afk(A, 1_800_000, |_| false);
        assert!(p.login_denial(A, 1_800_001).is_none());
        assert!(matches!(
            p.afk_action(A, 1_800_000, || false),
            Some(AfkAction::Kick)
        ));
        p.disconnect_afk(A, 1_800_000, |reason| {
            assert!(reason.contains("30m") && reason.contains("reconnect now"));
            true
        });
        p.save().unwrap();
        let mut p = Presence::open(&dir, Config::default(), []).unwrap();
        let mut now = 1_800_000;
        assert!(p.login_denial(A, now).is_none());
        for minutes in [5, 10, 20, 40, 60, 60] {
            p.tick(&[seen(A, 0.0)], "d", now, &[]);
            now += 1_200_000;
            p.tick(&[seen(A, 0.0)], "d", now - 1, &[]);
            assert!(!matches!(
                p.afk_action(A, now - 1, || false),
                Some(AfkAction::Kick)
            ));
            assert!(matches!(
                p.afk_action(A, now, || false),
                Some(AfkAction::Kick)
            ));
            p.tick(&[seen(A, 0.0)], "d", now, &[]);
            p.disconnect_afk(A, now, |screen| {
                assert!(screen.contains(&format!("in {minutes}m.")));
                true
            });
            p.save().unwrap();
            p = Presence::open(&dir, Config::default(), []).unwrap();
            assert!(p.login_denial(B, now).is_none());
            let expiry = now + minutes * 60_000;
            assert!(
                p.login_denial(A, expiry - 61_000)
                    .unwrap()
                    .contains("1m 1s")
            );
            assert!(p.login_denial(A, expiry - 1).unwrap().contains("in 1s."));
            assert!(p.login_denial(A, expiry).is_none());
            now = expiry;
        }
        // Exactly 24 hours after the last kick, independent of login attempts.
        let reset = now - 3_600_000 + 86_400_000;
        p.tick(&[seen(A, 0.0)], "d", reset - 1_200_000, &[]);
        p.tick(&[seen(A, 0.0)], "d", reset, &[]);
        p.disconnect_afk(A, reset, |_| panic!("reset restores 30 minutes"));
        assert!(matches!(
            p.afk_action(A, reset + 599_999, || false),
            Some(AfkAction::Warn(_))
        ));
        assert!(matches!(
            p.afk_action(A, reset + 600_000, || false),
            Some(AfkAction::Kick)
        ));
        p.disconnect_afk(A, reset + 600_000, |_| true);
        assert!(p.login_denial(A, reset + 600_000).is_none());
    }

    #[test]
    fn custom_idle_thresholds_and_waits_can_be_disabled() {
        let (mut p, _) = open(vec![A]);
        p.config = serde_json::from_str(
            r#"{
            "afk_minutes":1, "afk_warning_minutes":0, "afk_first_kick_minutes":2, "afk_kick_minutes":2,
            "afk_cooldown_minutes":[3], "afk_reset_hours":1
        }"#,
        )
        .unwrap();
        p.tick(&[seen(A, 0.0)], "d", 0, &[]);
        p.tick(&[seen(A, 0.0)], "d", 60_000, &[]);
        assert!(p.afk_action(A, 60_000, || false).is_none());
        assert!(matches!(
            p.afk_action(A, 120_000, || false),
            Some(AfkAction::Kick)
        ));
        p.disconnect_afk(A, 120_000, |_| true);
        assert!(p.login_denial(A, 120_000).is_none());
        p.left(A);
        p.tick(&[seen(A, 0.0)], "d", 120_000, &[]);
        p.tick(&[seen(A, 0.0)], "d", 240_000, &[]);
        p.disconnect_afk(A, 240_000, |_| true);
        assert!(p.login_denial(A, 240_000).unwrap().contains("in 3m."));
        p.config.afk_cooldown_minutes.clear();
        assert!(p.login_denial(A, 240_000).is_none());
        p.config.afk_kick_minutes = 0;
        assert!(p.afk_action(A, 999_000, || false).is_none());
    }

    #[test]
    fn commands_past_the_limit_wait() {
        let (mut p, _) = open(vec![A]);
        for i in 0..8 {
            assert!(p.allow(&me(A), i * 100).is_ok());
        }
        assert!(p.allow(&me(A), 900).is_err());
        assert!(p.allow(&me(A), 5_000).is_ok(), "the first left the window");
        let op = Player {
            may: Grants::at_level(3),
            ..me(A)
        };
        assert!(p.allow(&op, 5_001).is_ok());
    }
}
