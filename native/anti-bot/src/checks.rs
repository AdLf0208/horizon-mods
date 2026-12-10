//! The checks, each a function of its inputs. Times are measured from when the mod started.
use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    net::{IpAddr, Ipv6Addr},
    time::Duration,
};

use ipnet::IpNet;
use regex::Regex;

/// A token bucket: `burst` connections at once, refilled `per_second`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bucket {
    tokens: f64,
    at: Duration,
}

impl Bucket {
    pub fn full(burst: u32, now: Duration) -> Self {
        Self {
            tokens: f64::from(burst),
            at: now,
        }
    }

    fn tokens_at(&self, burst: u32, per_second: f64, now: Duration) -> f64 {
        let refilled = now.saturating_sub(self.at).as_secs_f64() * per_second;
        (self.tokens + refilled).min(f64::from(burst))
    }

    /// Takes one token; false when none is left.
    pub fn take(&mut self, burst: u32, per_second: f64, now: Duration) -> bool {
        self.tokens = self.tokens_at(burst, per_second, now);
        self.at = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }

    pub fn is_full(&self, burst: u32, per_second: f64, now: Duration) -> bool {
        self.tokens_at(burst, per_second, now) >= f64::from(burst)
    }
}

/// Counts a join; true when more than `limit` addresses sent one within the last second. Each
/// address counts once, so one address cannot make a spike by itself (the throttle is what
/// answers it), and `window` never grows past `limit + 1`.
pub(crate) fn join_spike(
    window: &mut VecDeque<(Duration, IpAddr)>,
    limit: usize,
    address: IpAddr,
    now: Duration,
) -> bool {
    window.retain(|(at, other)| {
        now.saturating_sub(*at) < Duration::from_secs(1) && *other != address
    });
    window.push_back((now, address));
    while window.len() > limit + 1 {
        window.pop_front();
    }
    window.len() > limit
}

/// What a source address is counted under: an IPv6 host usually owns its whole /64.
pub(crate) fn throttle_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => {
            let mut parts = v6.segments();
            parts[4..].fill(0);
            IpAddr::V6(Ipv6Addr::from(parts))
        }
    }
}

pub(crate) fn in_ranges(ip: IpAddr, ranges: &[IpNet]) -> bool {
    ranges.iter().any(|range| range.contains(&ip))
}

/// Whether `ip` is this machine's or the local network's: loopback, private, link-local, unique
/// local, or an IPv4 one of those mapped into IPv6.
pub(crate) fn local_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| local_address(IpAddr::V4(v4)))
        }
    }
}

/// Whether a name passes the length limits and matches no refused pattern.
pub(crate) fn name_allowed(name: &str, pattern: Option<&Regex>, min: usize, max: usize) -> bool {
    (min..=max).contains(&name.chars().count()) && !pattern.is_some_and(|p| p.is_match(name))
}

/// A name's shape: lower case, each run of digits one `#`, so `Bot17` and `bot2041` are alike.
pub(crate) fn skeleton(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_digit() {
            if !out.ends_with('#') {
                out.push('#');
            }
        } else {
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

/// Levenshtein distance.
pub(crate) fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitute = diagonal + usize::from(ca != *cb);
            diagonal = row[j + 1];
            row[j + 1] = substitute.min(row[j] + 1).min(row[j + 1] + 1);
        }
    }
    row[b.len()]
}

/// How many of the `recent` names, other than this one, have a shape within `max` edits of it.
pub(crate) fn similar_names(name: &str, recent: &VecDeque<String>, max: usize) -> usize {
    let shape = skeleton(name);
    recent
        .iter()
        .filter(|other| !other.eq_ignore_ascii_case(name))
        .filter(|other| distance(&shape, &skeleton(other)) <= max)
        .count()
}

/// Whether one more event fits in `limit` per `window`; if so it is recorded.
pub(crate) fn within_rate(
    times: &mut VecDeque<Duration>,
    limit: usize,
    window: Duration,
    now: Duration,
) -> bool {
    while times
        .front()
        .is_some_and(|first| now.saturating_sub(*first) >= window)
    {
        times.pop_front();
    }
    if times.len() >= limit {
        return false;
    }
    times.push_back(now);
    true
}

/// Whether a command carries a message other players read, so the repeat limit applies to it.
pub(crate) fn is_message_command(command: &str) -> bool {
    let root = command.split_whitespace().next().unwrap_or_default();
    let root = root.strip_prefix("minecraft:").unwrap_or(root);
    ["me", "msg", "say", "teammsg", "tell", "tm", "w"].contains(&root)
}

/// The most messages the duplicate check remembers for one player.
const REMEMBERED: usize = 32;

/// Whether `text` was already sent fewer than `limit` times within `window` (case and outer
/// spaces ignored); if so this one is recorded.
pub(crate) fn not_repeated(
    sent: &mut VecDeque<(Duration, u64)>,
    text: &str,
    limit: usize,
    window: Duration,
    now: Duration,
) -> bool {
    let hash = text_hash(text.trim());
    sent.retain(|(at, _)| now.saturating_sub(*at) < window);
    if sent.iter().filter(|(_, other)| *other == hash).count() >= limit {
        return false;
    }
    if sent.len() == REMEMBERED {
        sent.pop_front();
    }
    sent.push_back((now, hash));
    true
}

/// A case-insensitive hash that allocates nothing.
pub(crate) fn text_hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    for c in text.chars() {
        c.to_ascii_lowercase().hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: f64) -> Duration {
        Duration::from_secs_f64(seconds)
    }

    #[test]
    fn a_bucket_allows_its_burst_then_its_refill_rate() {
        let mut bucket = Bucket::full(3, at(0.0));
        let first: Vec<bool> = (0..4).map(|_| bucket.take(3, 0.5, at(0.0))).collect();
        assert_eq!(first, [true, true, true, false]);
        assert!(!bucket.take(3, 0.5, at(1.0)), "half a token after 1 s");
        assert!(bucket.take(3, 0.5, at(2.0)));
        assert!(!bucket.take(3, 0.5, at(2.0)));
        assert!(bucket.is_full(3, 0.5, at(100.0)));
    }

    #[test]
    fn more_addresses_than_the_limit_in_a_second_are_a_spike() {
        let ip = |last: u8| IpAddr::from([10, 0, 0, last]);
        let mut window = VecDeque::new();
        let spikes: Vec<bool> = (1..=4)
            .map(|n| join_spike(&mut window, 3, ip(n), at(f64::from(n) * 0.1)))
            .collect();
        assert_eq!(spikes, [false, false, false, true]);
        // One address however often, or many spread out, is not one.
        let mut window = VecDeque::new();
        for _ in 0..10 {
            assert!(!join_spike(&mut window, 3, ip(1), at(0.0)));
        }
        for n in 0..10 {
            assert!(!join_spike(&mut window, 3, ip(n), at(f64::from(n) * 0.5)));
        }
    }

    #[test]
    fn only_commands_that_carry_a_message_count_as_one() {
        assert!(is_message_command("msg Alex join my server"));
        assert!(is_message_command("minecraft:me waves"));
        assert!(!is_message_command("tp Alex 0 64 0"));
        assert!(!is_message_command("menu"));
    }

    #[test]
    fn ipv6_is_counted_by_its_64_and_ipv4_by_itself() {
        let key = |ip: &str| throttle_key(ip.parse().unwrap()).to_string();
        assert_eq!(key("2001:db8:1:2:aaaa:bbbb:cccc:dddd"), "2001:db8:1:2::");
        assert_eq!(key("203.0.113.7"), "203.0.113.7");
    }

    #[test]
    fn names_are_refused_by_length_pattern_and_shape() {
        let pattern = Regex::new("(?i)^bot").unwrap();
        assert!(name_allowed("Alex", Some(&pattern), 3, 16));
        assert!(!name_allowed("BotAlex", Some(&pattern), 3, 16));
        assert!(!name_allowed("Al", None, 3, 16));
        assert!(!name_allowed("Alexandra", None, 3, 8));
        let recent: VecDeque<String> = ["Raid101", "raid2", "Raid9x", "Steve", "Raid77"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(similar_names("Raid555", &recent, 0), 3);
        assert_eq!(similar_names("Raid555", &recent, 1), 4);
        assert_eq!(similar_names("Notch", &recent, 1), 0);
        // A player retrying is not similar to themselves.
        assert_eq!(similar_names("Steve", &recent, 1), 0);
    }

    #[test]
    fn edit_distance_counts_insertions_deletions_and_substitutions() {
        assert_eq!(distance("kitten", "sitting"), 3);
        assert_eq!(distance("", "abc"), 3);
        assert_eq!(distance("abc", "abc"), 0);
    }

    #[test]
    fn a_rate_limit_frees_up_as_events_age() {
        let mut times = VecDeque::new();
        let window = at(5.0);
        assert!(within_rate(&mut times, 2, window, at(0.0)));
        assert!(within_rate(&mut times, 2, window, at(1.0)));
        assert!(!within_rate(&mut times, 2, window, at(4.9)));
        assert!(within_rate(&mut times, 2, window, at(5.0)));
        assert!(!within_rate(&mut times, 2, window, at(5.5)));
    }

    #[test]
    fn a_message_repeated_too_often_is_refused_until_it_ages_out() {
        let mut sent = VecDeque::new();
        let window = at(30.0);
        assert!(not_repeated(
            &mut sent,
            "join my server",
            2,
            window,
            at(0.0)
        ));
        assert!(not_repeated(
            &mut sent,
            "Join My Server ",
            2,
            window,
            at(1.0)
        ));
        assert!(!not_repeated(
            &mut sent,
            "join my server",
            2,
            window,
            at(2.0)
        ));
        assert!(not_repeated(&mut sent, "hello", 2, window, at(2.0)));
        assert!(not_repeated(
            &mut sent,
            "join my server",
            2,
            window,
            at(31.0)
        ));
    }

    #[test]
    fn bypass_ranges_cover_their_addresses_only() {
        let ranges = vec!["10.0.0.0/8".parse().unwrap()];
        assert!(in_ranges("10.9.8.7".parse().unwrap(), &ranges));
        assert!(!in_ranges("11.0.0.1".parse().unwrap(), &ranges));
    }
}
