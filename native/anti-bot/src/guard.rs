//! What a connection and a login are judged on: the per-address table, attack mode and the
//! recent names. The caller handles the bypass list and the verified store.
use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    time::Duration,
};

use crate::{
    checks::{self, Bucket},
    config::{Config, seconds},
};

/// The names an address may have waiting for their second join.
const REJOINS: usize = 4;

/// Offences of one player (by lower-case name), kept apart from the address they share with
/// others.
#[derive(Clone, Copy, Debug)]
struct Offender {
    strikes: u32,
    strike_since: Duration,
    barred_until: Duration,
}

#[derive(Clone, Copy, Debug)]
struct Address {
    bucket: Bucket,
    strikes: u32,
    strike_since: Duration,
    blocked_until: Duration,
    pinged: Option<Duration>,
    /// Name hashes refused once, and when.
    rejoin: [Option<(u64, Duration)>; REJOINS],
}

impl Address {
    fn new(config: &Config, now: Duration) -> Self {
        Self {
            bucket: Bucket::full(config.throttle.per_ip_burst, now),
            strikes: 0,
            strike_since: now,
            blocked_until: Duration::ZERO,
            pinged: None,
            rejoin: [None; REJOINS],
        }
    }

    /// Nothing about this address is still being counted.
    fn idle(&self, config: &Config, now: Duration) -> bool {
        let older = |at: Duration, window: u64| now.saturating_sub(at) >= seconds(window);
        self.blocked_until <= now
            && (self.strikes == 0 || older(self.strike_since, config.block.window_seconds))
            && self
                .pinged
                .is_none_or(|at| older(at, config.ping.window_seconds))
            && self
                .rejoin
                .iter()
                .flatten()
                .all(|(_, at)| older(*at, config.reconnect.window_seconds))
            && self.bucket.is_full(
                config.throttle.per_ip_burst,
                config.throttle.per_ip_per_second,
                now,
            )
    }
}

/// Why a connection was closed on accept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Closed {
    Blocked,
    Throttled,
}

/// Why a login was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Lockdown,
    Name,
    Ping,
    Reconnect,
    /// The player was kicked for spam or a missing brand and may not come back yet.
    Barred,
}

impl Refusal {
    pub fn message(self, config: &Config) -> &str {
        match self {
            Self::Lockdown => &config.throttle.lockdown_message,
            Self::Name => &config.names.message,
            Self::Ping => &config.ping.message,
            Self::Reconnect => &config.reconnect.message,
            Self::Barred => &config.block.message,
        }
    }
}

#[derive(Default)]
pub(crate) struct Guard {
    /// At most `throttle.tracked_ips` entries, reserved up front.
    addresses: HashMap<IpAddr, Address>,
    /// Players with recent offences, at most `throttle.tracked_ips`.
    players: HashMap<String, Offender>,
    pruned: Duration,
    joins: VecDeque<(Duration, IpAddr)>,
    names: VecDeque<String>,
    attack_until: Duration,
    /// `/antibot attack on`.
    pub forced: bool,
    /// Addresses blocked since the caller last took them.
    pub new_blocks: Vec<IpAddr>,
}

impl Guard {
    pub fn new(config: &Config) -> Self {
        Self {
            addresses: HashMap::with_capacity(config.throttle.tracked_ips),
            joins: VecDeque::with_capacity(config.throttle.joins_per_second + 2),
            ..Self::default()
        }
    }

    pub fn attack(&self, now: Duration) -> bool {
        self.forced || now < self.attack_until
    }

    /// `/antibot attack off`: ends both the forced and the automatic attack mode.
    pub fn end_attack(&mut self) {
        self.forced = false;
        self.attack_until = Duration::ZERO;
        self.joins.clear();
    }

    pub fn tracked(&self) -> usize {
        self.addresses.len()
    }

    pub fn blocked(&self, now: Duration) -> usize {
        self.addresses
            .values()
            .filter(|a| a.blocked_until > now)
            .count()
    }

    /// The entry for an address. A table full of addresses still being counted gives up one that
    /// is not blocked, so new ones are never left uncounted; None only when all are blocked.
    fn address(&mut self, config: &Config, ip: IpAddr, now: Duration) -> Option<&mut Address> {
        let key = checks::throttle_key(ip);
        if !self.addresses.contains_key(&key) {
            if self.addresses.len() >= config.throttle.tracked_ips {
                // A full sweep at most once a second, so a flood of new addresses stays cheap.
                if now.saturating_sub(self.pruned) >= Duration::from_secs(1) {
                    self.pruned = now;
                    self.addresses.retain(|_, a| !a.idle(config, now));
                }
                if self.addresses.len() >= config.throttle.tracked_ips {
                    let evicted = self
                        .addresses
                        .iter()
                        .find(|(_, a)| a.blocked_until <= now)
                        .map(|(&key, _)| key)?;
                    self.addresses.remove(&evicted);
                }
            }
            self.addresses.insert(key, Address::new(config, now));
        }
        self.addresses.get_mut(&key)
    }

    /// A new connection from `ip`: why it is closed, or None to let it in. `known` says whether a
    /// verified player uses the address: a throttled connection from it is still closed but
    /// does not count towards blocking it, as the name is not known yet and the players behind
    /// one shared address would otherwise block each other.
    pub fn connection(
        &mut self,
        config: &Config,
        ip: IpAddr,
        now: Duration,
        known: impl FnOnce() -> bool,
    ) -> Option<Closed> {
        let address = self.address(config, ip, now)?;
        if address.blocked_until > now {
            return Some(Closed::Blocked);
        }
        let throttle = &config.throttle;
        if throttle.enabled
            && !address
                .bucket
                .take(throttle.per_ip_burst, throttle.per_ip_per_second, now)
        {
            if !known() {
                self.strike(config, ip, now);
            }
            return Some(Closed::Throttled);
        }
        None
    }

    /// One offence by `ip`; enough of them inside the window block it for a while.
    pub fn strike(&mut self, config: &Config, ip: IpAddr, now: Duration) {
        if !config.block.enabled {
            return;
        }
        let Some(address) = self.address(config, ip, now) else {
            return;
        };
        if address.blocked_until > now {
            return;
        }
        if now.saturating_sub(address.strike_since) >= seconds(config.block.window_seconds) {
            address.strikes = 0;
        }
        if address.strikes == 0 {
            address.strike_since = now;
        }
        address.strikes += 1;
        if address.strikes >= config.block.strikes {
            address.strikes = 0;
            address.blocked_until = now + seconds(config.block.seconds);
            if self.new_blocks.len() < 64 {
                self.new_blocks.push(ip);
            }
        }
    }

    /// One offence by the player `name`; true when it was the one that bars them for a while.
    pub fn strike_player(&mut self, config: &Config, name: &str, now: Duration) -> bool {
        if !config.block.enabled {
            return false;
        }
        let window = seconds(config.block.window_seconds);
        let key = name.to_ascii_lowercase();
        if !self.players.contains_key(&key) && self.players.len() >= config.throttle.tracked_ips {
            self.players.retain(|_, p| {
                p.barred_until > now
                    || (p.strikes > 0 && now.saturating_sub(p.strike_since) < window)
            });
            if self.players.len() >= config.throttle.tracked_ips {
                return false;
            }
        }
        let player = self.players.entry(key).or_insert(Offender {
            strikes: 0,
            strike_since: now,
            barred_until: Duration::ZERO,
        });
        if now.saturating_sub(player.strike_since) >= window {
            player.strikes = 0;
        }
        if player.strikes == 0 {
            player.strike_since = now;
        }
        player.strikes += 1;
        if player.strikes >= config.block.strikes {
            player.strikes = 0;
            player.barred_until = now + seconds(config.block.seconds);
            return true;
        }
        false
    }

    fn barred(&self, name: &str, now: Duration) -> bool {
        self.players
            .get(&name.to_ascii_lowercase())
            .is_some_and(|p| p.barred_until > now)
    }

    #[cfg(test)]
    fn is_blocked(&self, ip: IpAddr, now: Duration) -> bool {
        self.addresses
            .get(&checks::throttle_key(ip))
            .is_some_and(|a| a.blocked_until > now)
    }

    /// `ip` asked for the server's status.
    pub fn ping(&mut self, config: &Config, ip: IpAddr, now: Duration) {
        if let Some(address) = self.address(config, ip, now) {
            address.pinged = Some(now);
        }
    }

    /// A Login Start from an address that is not bypassed. `verified` players are counted as
    /// joins and skip the checks.
    pub fn login(
        &mut self,
        config: &Config,
        ip: IpAddr,
        name: &str,
        verified: bool,
        now: Duration,
    ) -> Option<Refusal> {
        let throttle = &config.throttle;
        if throttle.enabled
            && throttle.joins_per_second > 0
            && checks::join_spike(
                &mut self.joins,
                throttle.joins_per_second,
                checks::throttle_key(ip),
                now,
            )
        {
            self.attack_until = now + seconds(throttle.attack_seconds);
        }
        if self.barred(name, now) {
            return Some(Refusal::Barred);
        }
        if verified {
            return None;
        }
        let attack = self.attack(now);
        if throttle.lockdown && attack {
            return Some(Refusal::Lockdown);
        }
        let names = &config.names;
        if names.enabled {
            let mut refused = !checks::name_allowed(
                name,
                names.regex.as_ref(),
                names.min_length,
                names.max_length,
            );
            refused |= attack
                && names.similar_names > 0
                && checks::similar_names(name, &self.names, names.max_distance)
                    >= names.similar_names;
            if names.compare_last > 0 {
                // Each name once: a player trying again must not fill the list.
                self.names.retain(|other| !other.eq_ignore_ascii_case(name));
                while self.names.len() >= names.compare_last {
                    self.names.pop_front();
                }
                self.names.push_back(name.to_owned());
            }
            if refused {
                self.strike(config, ip, now);
                return Some(Refusal::Name);
            }
        }
        if config.ping.enabled && config.ping.mode.applies(attack) {
            let window = seconds(config.ping.window_seconds);
            let pinged = self
                .address(config, ip, now)
                .is_none_or(|a| a.pinged.is_some_and(|at| now.saturating_sub(at) < window));
            if !pinged {
                return Some(Refusal::Ping);
            }
        }
        if config.reconnect.enabled && config.reconnect.mode.applies(attack) {
            let window = seconds(config.reconnect.window_seconds);
            let hash = checks::text_hash(name);
            if let Some(address) = self.address(config, ip, now)
                && !second_join(&mut address.rejoin, hash, window, now)
            {
                return Some(Refusal::Reconnect);
            }
        }
        None
    }
}

/// Whether `name` was refused here within `window`; if not, it is remembered in place of the
/// oldest.
fn second_join(
    rejoin: &mut [Option<(u64, Duration)>; REJOINS],
    name: u64,
    window: Duration,
    now: Duration,
) -> bool {
    let fresh = |at: Duration| now.saturating_sub(at) < window;
    if rejoin
        .iter()
        .flatten()
        .any(|(other, at)| *other == name && fresh(*at))
    {
        return true;
    }
    let slot = rejoin
        .iter_mut()
        .min_by_key(|slot| slot.map_or(Duration::ZERO, |(_, at)| at + Duration::from_nanos(1)))
        .expect("there are slots");
    *slot = Some((name, now));
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn guard(source: &str) -> (Config, Guard) {
        let config = Config::parse(source).unwrap();
        let guard = Guard::new(&config);
        (config, guard)
    }

    #[test]
    fn an_address_past_its_burst_is_closed_then_blocked_and_others_are_not() {
        let (config, mut guard) = guard(
            "[throttle]\nper_ip_burst = 2\nper_ip_per_second = 0.001\n\
             [block]\nstrikes = 3\nseconds = 100",
        );
        let bot = ip("203.0.113.1");
        let seen: Vec<_> = (0..6)
            .map(|_| guard.connection(&config, bot, at(1), || false))
            .collect();
        use Closed::{Blocked, Throttled};
        assert_eq!(
            seen,
            [
                None,
                None,
                Some(Throttled),
                Some(Throttled),
                Some(Throttled),
                Some(Blocked)
            ]
        );
        assert_eq!(guard.new_blocks, [bot]);
        assert_eq!(
            guard.connection(&config, ip("203.0.113.2"), at(1), || false),
            None
        );
        assert!(guard.is_blocked(bot, at(100)));
        assert!(!guard.is_blocked(bot, at(101)));
    }

    #[test]
    fn throttled_connections_from_a_verified_address_never_block_it() {
        let (config, mut guard) =
            guard("[throttle]\nper_ip_burst = 1\nper_ip_per_second = 0.001\n[block]\nstrikes = 3");
        let shared = ip("203.0.113.1");
        for _ in 0..20 {
            guard.connection(&config, shared, at(1), || true);
        }
        assert!(!guard.is_blocked(shared, at(1)));
        // The same flood from an address nobody verified blocks it.
        let bot = ip("203.0.113.2");
        for _ in 0..6 {
            guard.connection(&config, bot, at(1), || false);
        }
        assert!(guard.is_blocked(bot, at(1)));
    }

    #[test]
    fn one_players_strikes_bar_that_name_only() {
        let (config, mut guard) = guard("[block]\nstrikes = 2\nseconds = 100");
        let shared = ip("203.0.113.1");
        assert!(!guard.strike_player(&config, "Spammer", at(0)));
        assert!(guard.strike_player(&config, "spammer", at(1)));
        assert_eq!(
            guard.login(&config, shared, "SPAMMER", false, at(2)),
            Some(Refusal::Barred)
        );
        assert_eq!(guard.login(&config, shared, "Friend", false, at(2)), None);
        assert!(!guard.is_blocked(shared, at(2)));
        assert_eq!(
            guard.login(&config, shared, "Spammer", false, at(101)),
            None
        );
    }

    #[test]
    fn the_table_holds_no_more_addresses_than_configured() {
        let (config, mut guard) = guard("[throttle]\ntracked_ips = 2");
        for last in 1..=20 {
            let address = IpAddr::from([10, 0, 0, last]);
            assert_eq!(guard.connection(&config, address, at(0), || false), None);
        }
        assert_eq!(guard.tracked(), 2);
        // Once they have refilled they make room.
        guard.connection(&config, ip("10.0.1.1"), at(30), || false);
        assert_eq!(guard.tracked(), 1);
    }

    #[test]
    fn a_new_address_is_throttled_even_when_the_table_is_full() {
        let (config, mut guard) =
            guard("[throttle]\ntracked_ips = 1\nper_ip_burst = 1\nper_ip_per_second = 0.001");
        assert_eq!(
            guard.connection(&config, ip("10.0.0.1"), at(0), || false),
            None
        );
        assert_eq!(
            guard.connection(&config, ip("10.0.0.2"), at(0), || false),
            None
        );
        assert_eq!(
            guard.connection(&config, ip("10.0.0.2"), at(0), || false),
            Some(Closed::Throttled)
        );
        assert_eq!(guard.tracked(), 1);
    }

    #[test]
    fn a_join_spike_starts_attack_mode_which_ends_after_the_cool_down() {
        let (config, mut guard) = guard("[throttle]\njoins_per_second = 2\nattack_seconds = 30");
        for (address, name) in [("10.0.0.1", "Anna"), ("10.0.0.3", "Boris")] {
            assert_eq!(guard.login(&config, ip(address), name, false, at(5)), None);
        }
        assert!(!guard.attack(at(5)));
        // The third join in the second turns on the checks that wait for an attack.
        assert_eq!(
            guard.login(&config, ip("10.0.0.2"), "Chloe", false, at(5)),
            Some(Refusal::Ping)
        );
        assert!(guard.attack(at(34)));
        assert!(!guard.attack(at(35)));
    }

    #[test]
    fn in_attack_mode_a_player_pings_then_joins_twice() {
        let (config, mut guard) = guard("");
        guard.forced = true;
        let player = ip("203.0.113.9");
        let login = |guard: &mut Guard, t| guard.login(&config, player, "Alex", false, at(t));
        assert_eq!(login(&mut guard, 0), Some(Refusal::Ping));
        guard.ping(&config, player, at(1));
        assert_eq!(login(&mut guard, 2), Some(Refusal::Reconnect));
        assert_eq!(login(&mut guard, 3), None);
        // Both are forgotten after their windows (120 s and 60 s).
        assert_eq!(login(&mut guard, 63), Some(Refusal::Reconnect));
        assert_eq!(login(&mut guard, 200), Some(Refusal::Ping));
    }

    #[test]
    fn outside_an_attack_the_ping_and_reconnect_checks_wait() {
        let (config, mut guard) = guard("");
        assert_eq!(
            guard.login(&config, ip("10.0.0.1"), "Alex", false, at(0)),
            None
        );
        let (config, mut guard) = guard_always();
        assert_eq!(
            guard.login(&config, ip("10.0.0.1"), "Alex", false, at(0)),
            Some(Refusal::Reconnect)
        );
    }

    fn guard_always() -> (Config, Guard) {
        guard("[ping]\nenabled = false\n[reconnect]\nmode = \"always\"")
    }

    #[test]
    fn lockdown_lets_only_verified_players_in_during_an_attack() {
        let (config, mut guard) = guard("[throttle]\nlockdown = true");
        let player = ip("10.0.0.1");
        assert_eq!(guard.login(&config, player, "Alex", false, at(0)), None);
        guard.forced = true;
        assert_eq!(
            guard.login(&config, player, "Alex", false, at(1)),
            Some(Refusal::Lockdown)
        );
        assert_eq!(guard.login(&config, player, "Alex", true, at(2)), None);
        guard.end_attack();
        assert_eq!(guard.login(&config, player, "Alex", false, at(3)), None);
    }

    #[test]
    fn similar_names_are_refused_only_during_an_attack() {
        let (config, mut guard) = guard("[ping]\nenabled = false\n[reconnect]\nenabled = false");
        let join = |guard: &mut Guard, name: &str| {
            guard.login(&config, ip("10.0.0.1"), name, false, at(0))
        };
        for name in ["Raid1", "Raid2", "Raid3", "Raid4"] {
            assert_eq!(join(&mut guard, name), None);
        }
        guard.forced = true;
        // One player trying again and again does not look like several alike.
        for _ in 0..3 {
            assert_eq!(join(&mut guard, "Sam1"), None);
        }
        assert_eq!(join(&mut guard, "Sam2"), None);
        assert_eq!(join(&mut guard, "Raid5"), Some(Refusal::Name));
        assert_eq!(join(&mut guard, "Steve"), None);
    }
}
