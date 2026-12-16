//! Violation levels. A hit raises a player's level in its category; the level falls back to nothing
//! once `window_minutes` pass without a hit, time spent muted not counted. The level decides what
//! follows. The defaults for listed words are Horizon's old chat filter's: the 2nd hit within 10
//! minutes mutes for 10 minutes, the 3rd bans for 24 hours.
use std::collections::HashMap;

use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Words,
    Spam,
    Ads,
}

/// What each level leads to; a threshold of 0 never happens.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Ladder {
    pub window_minutes: u32,
    pub warn: u32,
    pub mute: u32,
    pub mute_minutes: u32,
    pub kick: u32,
    pub ban: u32,
    pub ban_hours: u32,
    pub alert: u32,
}

impl Ladder {
    pub const WORDS: Self = Self {
        window_minutes: 10,
        warn: 1,
        mute: 2,
        mute_minutes: 10,
        kick: 0,
        ban: 3,
        ban_hours: 24,
        alert: 2,
    };
    pub const SPAM: Self = Self {
        window_minutes: 2,
        warn: 2,
        mute: 5,
        mute_minutes: 5,
        kick: 0,
        ban: 0,
        ban_hours: 1,
        alert: 5,
    };
    pub const ADS: Self = Self {
        window_minutes: 10,
        warn: 1,
        mute: 3,
        mute_minutes: 30,
        kick: 0,
        ban: 0,
        ban_hours: 24,
        alert: 1,
    };

    pub fn check(&self) -> Result<(), &'static str> {
        if self.window_minutes == 0 {
            return Err("window_minutes must be 1 or more");
        }
        // A punishment that lasts no time would lift itself as it is given.
        if self.mute > 0 && self.mute_minutes == 0 {
            return Err("mute_minutes must be 1 or more when mute is set");
        }
        if self.ban > 0 && self.ban_hours == 0 {
            return Err("ban_hours must be 1 or more when ban is set");
        }
        Ok(())
    }
}

/// What follows one hit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Penalty {
    /// The hit's number in the window.
    pub level: u32,
    pub warn: bool,
    /// Epoch milliseconds.
    pub mute_until: Option<i64>,
    pub kick: bool,
    /// Epoch milliseconds.
    pub ban_until: Option<i64>,
    pub alert: bool,
}

impl Penalty {
    /// The strongest thing that follows, marked clearly as pre-outcome before it is carried out
    /// (what came of it is logged after, as an `escalate::Outcome`).
    pub fn name(&self) -> &'static str {
        if self.ban_until.is_some() {
            "ban pending"
        } else if self.kick {
            "kick pending"
        } else if self.mute_until.is_some() {
            "mute pending"
        } else if self.warn {
            "warned"
        } else {
            "refused"
        }
    }
}

/// How a mute request ended, for updating the player's ladder state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuteDisposition {
    /// Punishments confirmed applying the mute or reported it already active: keep `muted_until`
    /// so we don't re-ask while it holds.
    Held,
    /// The command ran with no captured feedback: keep the extended window, but clear
    /// `muted_until` so a silent failure doesn't reset the ladder on the next message.
    Unconfirmed,
    /// The command failed or was explicitly refused: clear `muted_until` and run the window from
    /// `now` so the next hit retries and keeps escalating.
    Failed,
}

#[derive(Clone, Copy, Debug)]
struct Level {
    count: u32,
    counts_until: i64,
    muted_until: i64,
}

const MINUTE: i64 = 60_000;

#[derive(Debug, Default)]
pub struct Levels(HashMap<(u128, Category), Level>);

impl Levels {
    pub fn strike(
        &mut self,
        player: u128,
        category: Category,
        ladder: &Ladder,
        now: i64,
    ) -> Penalty {
        let window = i64::from(ladder.window_minutes) * MINUTE;
        let level = self.0.entry((player, category)).or_insert(Level {
            count: 0,
            counts_until: 0,
            muted_until: 0,
        });
        if now > level.counts_until {
            level.count = 0;
        }
        level.count = level.count.saturating_add(1);
        level.counts_until = level.counts_until.max(now.saturating_add(window));
        let count = level.count;
        let reached = |threshold: u32| threshold > 0 && count >= threshold;
        let mut penalty = Penalty {
            level: count,
            warn: reached(ladder.warn),
            alert: reached(ladder.alert),
            ..Penalty::default()
        };
        if reached(ladder.ban) {
            penalty.ban_until = Some(now + i64::from(ladder.ban_hours) * 60 * MINUTE);
            self.0.remove(&(player, category));
            return penalty;
        }
        if reached(ladder.mute) && level.muted_until <= now {
            let until = now + i64::from(ladder.mute_minutes) * MINUTE;
            // The window starts again when the mute ends.
            level.counts_until = until.saturating_add(window);
            level.muted_until = until;
            penalty.mute_until = Some(until);
        }
        penalty.kick = reached(ladder.kick);
        penalty
    }

    /// Whether a mute from these levels should still be running.
    pub fn muted(&self, player: u128, now: i64) -> bool {
        self.0
            .iter()
            .any(|((who, _), level)| *who == player && level.muted_until > now)
    }

    /// A mute `strike` gave that was never carried out (nothing to mute with, or the command
    /// failed): the player isn't muted, and the window runs from `now`.
    pub fn not_muted(&mut self, player: u128, category: Category, window_minutes: u32, now: i64) {
        if let Some(level) = self.0.get_mut(&(player, category)) {
            level.muted_until = 0;
            level.counts_until = now.saturating_add(i64::from(window_minutes) * MINUTE);
        }
    }

    /// Updates the player's level after a mute request ran.
    pub fn after_mute(
        &mut self,
        player: u128,
        category: Category,
        disposition: MuteDisposition,
        window_minutes: u32,
        now: i64,
    ) {
        match disposition {
            MuteDisposition::Held => {}
            MuteDisposition::Unconfirmed => {
                if let Some(level) = self.0.get_mut(&(player, category)) {
                    level.muted_until = 0;
                }
            }
            MuteDisposition::Failed => {
                self.not_muted(player, category, window_minutes, now);
            }
        }
    }

    /// Forgets a player's levels, as when an operator lifts their mute.
    pub fn forget(&mut self, player: u128) {
        self.0.retain(|(who, _), _| *who != player);
    }

    pub fn prune(&mut self, now: i64) {
        self.0.retain(|_, level| level.counts_until >= now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_793_469_939_000;

    fn words(levels: &mut Levels, player: u128, at: i64) -> Penalty {
        levels.strike(player, Category::Words, &Ladder::WORDS, at)
    }

    #[test]
    fn the_second_hit_mutes_and_the_third_bans() {
        let mut levels = Levels::default();
        assert_eq!(words(&mut levels, 7, NOW).name(), "warned");
        let second = NOW + 3 * MINUTE;
        let until = second + 10 * MINUTE;
        assert_eq!(words(&mut levels, 7, second).mute_until, Some(until));
        // The time spent muted doesn't count: 8 minutes after the mute ended is within the window.
        let third = until + 8 * MINUTE;
        assert_eq!(
            words(&mut levels, 7, third).ban_until,
            Some(third + 24 * 60 * MINUTE)
        );
        // Then it starts again.
        assert_eq!(words(&mut levels, 7, third + MINUTE).level, 1);
    }

    #[test]
    fn levels_decay_and_players_are_counted_apart() {
        let mut levels = Levels::default();
        assert_eq!(words(&mut levels, 1, NOW).level, 1);
        assert_eq!(words(&mut levels, 1, NOW + 11 * MINUTE).level, 1);
        assert_eq!(words(&mut levels, 2, NOW + 12 * MINUTE).level, 1);
        // A mute an operator lifted starts the player afresh.
        words(&mut levels, 2, NOW + 13 * MINUTE);
        assert!(levels.muted(2, NOW + 14 * MINUTE));
        levels.forget(2);
        assert_eq!(words(&mut levels, 2, NOW + 14 * MINUTE).level, 1);
    }

    #[test]
    fn a_mute_never_carried_out_leaves_the_player_unmuted_and_counting() {
        let mut levels = Levels::default();
        words(&mut levels, 3, NOW);
        let second = NOW + MINUTE;
        assert!(words(&mut levels, 3, second).mute_until.is_some());
        assert!(levels.muted(3, second + MINUTE));
        levels.not_muted(3, Category::Words, 10, second);
        assert!(!levels.muted(3, second + MINUTE));
        // The next hit, 8 minutes on (the mute would still run), is within the window: the ban.
        assert!(
            words(&mut levels, 3, second + 8 * MINUTE)
                .ban_until
                .is_some()
        );
    }

    #[test]
    fn held_mute_skips_reasking_while_unconfirmed_and_failed_retry() {
        let mut levels = Levels::default();
        let no_ban = Ladder {
            ban: 0,
            ..Ladder::WORDS
        };
        let second = NOW + MINUTE;

        // Confirmed/held mute keeps muted_until and skips re-asking while in force.
        levels.strike(4, Category::Words, &no_ban, NOW);
        let until = levels
            .strike(4, Category::Words, &no_ban, second)
            .mute_until
            .expect("the mute");
        levels.after_mute(4, Category::Words, MuteDisposition::Held, 10, second);
        assert!(levels.muted(4, second + MINUTE));
        assert!(
            levels
                .strike(4, Category::Words, &no_ban, second + MINUTE)
                .mute_until
                .is_none(),
            "do not re-ask while an active mute is still in force"
        );
        // Once the mute expires, a hit within the post-mute window asks again.
        assert!(
            levels
                .strike(4, Category::Words, &no_ban, until + MINUTE)
                .mute_until
                .is_some()
        );

        // Unconfirmed mute clears muted_until (so silent failure never triggers forget())
        // while keeping the extended window.
        levels.strike(5, Category::Words, &Ladder::WORDS, NOW);
        let until = levels
            .strike(5, Category::Words, &Ladder::WORDS, second)
            .mute_until
            .expect("the mute");
        levels.after_mute(5, Category::Words, MuteDisposition::Unconfirmed, 10, second);
        assert!(!levels.muted(5, second + MINUTE));
        assert!(
            levels
                .strike(5, Category::Words, &Ladder::WORDS, until + 8 * MINUTE)
                .ban_until
                .is_some()
        );

        // Refused/failed mute clears muted_until and retries on the next hit.
        levels.strike(6, Category::Words, &no_ban, NOW);
        assert!(
            levels
                .strike(6, Category::Words, &no_ban, second)
                .mute_until
                .is_some()
        );
        levels.after_mute(6, Category::Words, MuteDisposition::Failed, 10, second);
        assert!(!levels.muted(6, second + MINUTE));
        assert!(
            levels
                .strike(6, Category::Words, &no_ban, second + MINUTE)
                .mute_until
                .is_some()
        );
    }

    #[test]
    fn a_threshold_of_zero_never_happens() {
        let ladder = Ladder {
            warn: 0,
            mute: 0,
            ban: 0,
            alert: 0,
            kick: 2,
            ..Ladder::WORDS
        };
        let mut levels = Levels::default();
        assert_eq!(
            levels.strike(1, Category::Words, &ladder, NOW).name(),
            "refused"
        );
        assert_eq!(
            levels.strike(1, Category::Words, &ladder, NOW + 1).name(),
            "kick pending"
        );
    }
}
