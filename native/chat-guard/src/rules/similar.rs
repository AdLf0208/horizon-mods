//! Repeated lines: a player's line against their own last ones by trigram similarity, and the same
//! line from several players.
use std::collections::{HashSet, VecDeque};

/// A line as it is compared: its letters and digits, lower case.
pub fn comparable(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn trigrams(text: &str) -> HashSet<[char; 3]> {
    let chars: Vec<char> = text.chars().collect();
    chars.windows(3).map(|w| [w[0], w[1], w[2]]).collect()
}

/// The Jaccard similarity of two comparable lines' trigrams, 0 to 1.
pub fn similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let (a, b) = (trigrams(a), trigrams(b));
    let shared = a.intersection(&b).count();
    let all = a.len() + b.len() - shared;
    if all == 0 {
        0.0
    } else {
        shared as f64 / all as f64
    }
}

/// A player's last lines.
#[derive(Debug, Default)]
pub struct Own(VecDeque<(i64, String)>);

impl Own {
    /// How many of the last `lines` lines within `window` are at least `threshold` alike, then
    /// keeps this one, refused or not.
    pub fn repeats(
        &mut self,
        line: &str,
        lines: usize,
        window: i64,
        threshold: f64,
        now: i64,
    ) -> usize {
        self.0.retain(|(at, _)| now.saturating_sub(*at) < window);
        let alike = self
            .0
            .iter()
            .filter(|(_, other)| similarity(line, other) >= threshold)
            .count();
        self.0.push_back((now, line.to_owned()));
        while self.0.len() > lines {
            self.0.pop_front();
        }
        alike
    }
}

/// Everyone's last lines.
#[derive(Debug, Default)]
pub struct Crowd(VecDeque<(i64, u128, String)>);

/// The lines the crowd keeps, whatever the window holds.
const CROWD_LINES: usize = 256;

impl Crowd {
    /// How many other players said this line within `window`, then keeps it.
    pub fn others(&mut self, player: u128, line: &str, window: i64, now: i64) -> usize {
        self.0.retain(|(at, ..)| now.saturating_sub(*at) < window);
        let others: HashSet<u128> = self
            .0
            .iter()
            .filter(|(_, other, said)| *other != player && said == line)
            .map(|(_, other, _)| *other)
            .collect();
        self.0.push_back((now, player, line.to_owned()));
        while self.0.len() > CROWD_LINES {
            self.0.pop_front();
        }
        others.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_with_a_changed_tail_is_still_alike() {
        let a = comparable("Buy cheap diamonds at my shop today! 1");
        let b = comparable("buy cheap diamonds at my shop today 2");
        assert!(similarity(&a, &b) > 0.85, "{}", similarity(&a, &b));
        let c = comparable("does anyone have spare diamonds?");
        assert!(similarity(&a, &c) < 0.4, "{}", similarity(&a, &c));
    }
}
