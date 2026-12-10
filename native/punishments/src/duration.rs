//! Durations as LiteBans writes them: `30s`, `10m`, `2h`, `7d`, `2w`, `1mo`, `1y`, or several
//! together (`1d12h`); `perm`/`permanent` means for good.

const SECOND: i64 = 1_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;
const MONTH: i64 = 30 * DAY;
const YEAR: i64 = 365 * DAY;

/// The longest duration accepted, so `now + duration` never overflows (about 146 million years).
pub const MAX: i64 = i64::MAX / 2;

/// What a duration word says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Duration {
    Millis(i64),
    Permanent,
}

impl Duration {
    pub fn millis(self) -> Option<i64> {
        match self {
            Duration::Millis(m) => Some(m),
            Duration::Permanent => None,
        }
    }
}

/// Reads a duration word; None when it isn't one.
pub fn parse(text: &str) -> Option<Duration> {
    let text = text.to_ascii_lowercase();
    if matches!(text.as_str(), "perm" | "permanent" | "forever") {
        return Some(Duration::Permanent);
    }
    let mut total: i64 = 0;
    let mut rest = text.as_str();
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits == 0 {
            return None;
        }
        let count: i64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let unit_len = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        let unit = match &rest[..unit_len] {
            "s" | "sec" | "second" | "seconds" => SECOND,
            "m" | "min" | "minute" | "minutes" => MINUTE,
            "h" | "hour" | "hours" => HOUR,
            "d" | "day" | "days" => DAY,
            "w" | "week" | "weeks" => WEEK,
            "mo" | "month" | "months" => MONTH,
            "y" | "year" | "years" => YEAR,
            _ => return None,
        };
        rest = &rest[unit_len..];
        total = total.checked_add(count.checked_mul(unit)?)?;
    }
    (total > 0 && total <= MAX).then_some(Duration::Millis(total))
}

/// A duration for people: the two largest units, rounded down (`1d 4h`, `10m`, `45s`).
pub fn format(millis: i64) -> String {
    let millis = millis.max(0);
    let units = [
        (YEAR, "y"),
        (DAY, "d"),
        (HOUR, "h"),
        (MINUTE, "m"),
        (SECOND, "s"),
    ];
    let mut parts = Vec::new();
    let mut left = millis;
    for (size, name) in units {
        if left >= size {
            parts.push(format!("{}{name}", left / size));
            left %= size;
        }
        if parts.len() == 2 {
            break;
        }
    }
    if parts.is_empty() {
        "0s".to_owned()
    } else {
        parts.join(" ")
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// A date in UTC, `2026-12-04 18:30 UTC`, for lists and the ban screen.
pub fn date(millis: i64) -> String {
    let secs = millis.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_as_litebans_writes_them() {
        assert_eq!(parse("10m"), Some(Duration::Millis(600_000)));
        assert_eq!(parse("1d12h"), Some(Duration::Millis(36 * HOUR)));
        assert_eq!(parse("1mo"), Some(Duration::Millis(30 * DAY)));
        assert_eq!(parse("PERM"), Some(Duration::Permanent));
        for bad in [
            "",
            "m",
            "10",
            "10x",
            "0m",
            "-5m",
            "griefing",
            "99999999999999999y",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(format(36 * HOUR + 5 * MINUTE), "1d 12h");
        assert_eq!(format(59 * SECOND), "59s");
        assert_eq!(date(0), "1970-01-01 00:00 UTC");
        assert_eq!(date(1_764_873_000_000), "2025-12-04 18:30 UTC");
    }
}
