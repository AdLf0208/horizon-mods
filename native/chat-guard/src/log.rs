//! `logs/chat-guard.log`: one line per refused text, with its original wording, for operators.
//!
//! The line's escaping and time are ported from Horizon's `horizon-chat-filter`,
//! LGPL-3.0-or-later, Copyright (C) the Horizon contributors.
use std::io::Write;
use std::path::Path;

/// How much of a refused text a line keeps: a chat line (256) whole, with room for a sign or a title;
/// a book page is cut.
const TEXT_CHARS: usize = 1024;
/// A player name is 16 characters; the rest is cut.
const NAME_CHARS: usize = 64;

/// `text` on one line: every control and line-separator character becomes a space, so that a text
/// can't start a log line of its own, and what is past `max` characters is cut, with a marker.
pub fn one_line(text: &str, max: usize) -> String {
    let mut out: String = text
        .chars()
        .take(max)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    if text.chars().nth(max).is_some() {
        out.push_str("...[cut]");
    }
    out
}

pub struct Entry<'a> {
    pub now: i64,
    pub name: &'a str,
    pub player: u128,
    pub place: &'a str,
    pub rule: &'a str,
    /// The hit's number in its category, 0 for a refusal that is no hit.
    pub level: u32,
    pub action: &'a str,
    pub text: &'a str,
}

impl Entry<'_> {
    pub fn line(&self) -> String {
        format!(
            "{} {} {} {} {} hit {} {}: {}",
            utc(self.now),
            one_line(self.name, NAME_CHARS),
            uuid(self.player),
            self.place,
            self.rule,
            self.level,
            self.action,
            one_line(self.text, TEXT_CHARS)
        )
    }
}

/// The size at which the log is moved to `<name>.1` (replacing the older one) and a new one starts.
const ROTATE_BYTES: u64 = 8 * 1024 * 1024;

/// Appends a line to the log at `path`, making its folder. A log past `ROTATE_BYTES` becomes
/// `<path>.1` first, so the log and its one predecessor are all that is kept.
pub fn append(path: &Path, line: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() >= ROTATE_BYTES) {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        std::fs::rename(path, old)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{line}")
}

/// `YYYY-MM-DDTHH:MM:SSZ` for epoch milliseconds.
fn utc(millis: i64) -> String {
    let secs = millis.div_euclid(1000);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

pub fn uuid(uuid: u128) -> String {
    let h = format!("{uuid:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_or_name_cannot_forge_a_line() {
        let line = Entry {
            now: 1_793_469_939_000,
            name: "Ann\r\nBob",
            player: 1,
            place: "chat",
            rule: "slur",
            level: 2,
            action: "muted",
            text: "a\rb\u{85}c\u{2028}d\u{2029}e",
        }
        .line();
        assert_eq!(
            line,
            "2026-10-31T18:05:39Z Ann  Bob 00000000-0000-0000-0000-000000000001 chat slur hit 2 \
             muted: a b c d e"
        );
        assert!(one_line(&"x".repeat(5000), TEXT_CHARS).ends_with("...[cut]"));
    }
}
