//! The mod's files: JSON documents written whole and atomically (a temporary file, flushed,
//! renamed over the old one), append-only line logs, UUID strings and UTC times.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Writes `bytes` to `path` so that a crash leaves either the old file or the new one.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_mode(path, bytes, false)
}

/// Like [`write_atomic`], setting owner-only `0600` permissions on Unix.
pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_mode(path, bytes, true)
}

fn write_atomic_mode(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp = dir.join(format!(".{name}.tmp"));
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&temp)?;
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        let _ = private;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&temp, path)?;
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// A JSON document: its default when the file doesn't exist, an error when it exists but can't
/// be read, so a damaged file is never replaced by an empty one.
pub fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    write_atomic(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Appends one JSON line and flushes it to disk.
pub fn append_line<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), String> {
    append_line_mode(path, value, false)
}

/// Like [`append_line`], creating/enforcing owner-only `0600` permissions on Unix.
pub fn append_line_private<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), String> {
    append_line_mode(path, value, true)
}

fn append_line_mode<T: serde::Serialize>(
    path: &Path,
    value: &T,
    private: bool,
) -> Result<(), String> {
    let error = |e: io::Error| format!("{}: {e}", path.display());
    let mut line = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    line.push(b'\n');
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(error)?;
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true).read(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path).map_err(error)?;
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(error)?;
    }
    let _ = private;
    // A line cut short by a crash is ended first, so it doesn't swallow this one.
    if ends_unterminated(&mut file).map_err(error)? {
        line.insert(0, b'\n');
    }
    file.write_all(&line).map_err(error)?;
    file.sync_data().map_err(error)
}

/// Whether the file's last byte is something other than a newline.
fn ends_unterminated(file: &mut fs::File) -> io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    if file.metadata()?.len() == 0 {
        return Ok(false);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0u8];
    file.read_exact(&mut last)?;
    Ok(last[0] != b'\n')
}

/// A line log grows to this size, then moves to `<name>.1` (replacing the older one) and starts
/// again: the two files hold the newest lines, and nothing grows without end.
pub const LOG_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// How much of the end of a log is read to show it: memory stays bounded however large it is.
pub const READ_TAIL_BYTES: u64 = 2 * 1024 * 1024;

/// `<name>.1`, where a full log goes.
pub fn rotated(path: &Path) -> std::path::PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".1");
    path.with_file_name(name)
}

/// The entries in the last `max_bytes` of a line log, oldest first; lines that don't read are
/// left out, and so is a line the cut went through.
pub fn read_tail<T: serde::de::DeserializeOwned>(path: &Path, max_bytes: u64) -> Vec<T> {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> io::Result<Vec<u8>> {
        let mut file = File::open(path)?;
        let from = file.metadata()?.len().saturating_sub(max_bytes);
        file.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        file.take(max_bytes).read_to_end(&mut bytes)?;
        if from > 0 {
            let cut = bytes
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |i| i + 1);
            bytes.drain(..cut);
        }
        Ok(bytes)
    };
    let bytes = read().unwrap_or_default();
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// The newest entries of a line log, oldest first: the end of the live file and, if that is
/// short, of the rotated one, at most about `max_bytes` in all.
pub fn read_recent<T: serde::de::DeserializeOwned>(path: &Path, max_bytes: u64) -> Vec<T> {
    let live = fs::metadata(path).map_or(0, |m| m.len());
    let mut all: Vec<T> = if live < max_bytes {
        read_tail(&rotated(path), max_bytes - live)
    } else {
        Vec::new()
    };
    all.extend(read_tail::<T>(path, max_bytes));
    all
}

/// Appends one JSON line like [`append_line`], first moving a log that reached `max_bytes` to
/// `<name>.1`.
pub fn append_capped<T: serde::Serialize>(
    path: &Path,
    value: &T,
    max_bytes: u64,
) -> Result<(), String> {
    if fs::metadata(path).is_ok_and(|m| m.len() >= max_bytes) {
        fs::rename(path, rotated(path)).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    append_line(path, value)
}

/// Like [`append_capped`], keeping `0600` owner-only permissions on Unix.
pub fn append_capped_private<T: serde::Serialize>(
    path: &Path,
    value: &T,
    max_bytes: u64,
) -> Result<(), String> {
    if fs::metadata(path).is_ok_and(|m| m.len() >= max_bytes) {
        fs::rename(path, rotated(path)).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    append_line_private(path, value)
}

/// A JSON document that may be damaged. Read as [`read_json`] does, except that a file that
/// doesn't parse is moved to `<name>.broken` (`.broken.2`... when that exists: a damaged copy
/// is never overwritten), what `salvage` makes of its text is written in its place, and the
/// server log says so. An error only when the damaged file can't be moved.
pub fn read_json_or_salvage<T: serde::de::DeserializeOwned + serde::Serialize + Default>(
    path: &Path,
    salvage: impl Fn(&str) -> T,
) -> Result<T, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let parse_error = match serde_json::from_slice::<T>(&bytes) {
        Ok(value) => return Ok(value),
        Err(e) => e,
    };
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let aside = (1u32..)
        .map(|n| match n {
            1 => path.with_file_name(format!("{name}.broken")),
            n => path.with_file_name(format!("{name}.broken.{n}")),
        })
        .find(|p| !p.exists())
        .expect("an unused name");
    // Copied aside, not moved: if the salvaged file can't be written below, the damaged one stays
    // in place and the next start salvages it again instead of finding nothing.
    fs::copy(path, &aside).map_err(|e| {
        format!(
            "{} can't be read ({parse_error}) and can't be copied aside: {e}",
            path.display()
        )
    })?;
    let salvaged = salvage(&String::from_utf8_lossy(&bytes));
    eprintln!(
        "[staff-tools] !! {} is damaged ({parse_error}). The damaged copy is kept as {}; what \
         could be read from it was written to {}. Check it.",
        path.display(),
        aside.display(),
        path.display()
    );
    // What was salvaged holds even when it can't be written back now: the next change writes it,
    // and a failed write must not turn the feature off (a freeze would let everyone go).
    if let Err(e) = write_json(path, &salvaged) {
        eprintln!("[staff-tools] !! {e}");
    }
    Ok(salvaged)
}

/// Whether a damaged copy of `path` is kept beside it, or that can't be told.
pub fn kept_aside(path: &Path) -> bool {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return true;
    };
    let broken = format!("{name}.broken");
    match fs::read_dir(dir) {
        Ok(mut files) => files.any(|f| {
            f.map_or(true, |f| {
                f.file_name().to_string_lossy().starts_with(&broken)
            })
        }),
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    }
}

/// Every UUID written in `text`, for a damaged file whose keys are UUIDs.
pub fn uuids_in(text: &str) -> Vec<u128> {
    let mut found: Vec<u128> = (0..text.len().saturating_sub(35))
        .filter_map(|i| text.get(i..i + 36))
        .filter(|w| w.matches('-').count() == 4)
        .filter_map(parse_uuid)
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// Rewrites a line log without the lines `drop` picks; a line that doesn't read stays.
pub fn purge_lines<T: serde::de::DeserializeOwned>(
    path: &Path,
    drop: impl Fn(&T) -> bool,
) -> Result<usize, String> {
    purge_lines_mode(path, drop, false)
}

/// Like [`purge_lines`], keeping `0600` owner-only permissions on Unix.
pub fn purge_lines_private<T: serde::de::DeserializeOwned>(
    path: &Path,
    drop: impl Fn(&T) -> bool,
) -> Result<usize, String> {
    purge_lines_mode(path, drop, true)
}

fn purge_lines_mode<T: serde::de::DeserializeOwned>(
    path: &Path,
    drop: impl Fn(&T) -> bool,
    private: bool,
) -> Result<usize, String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut kept = String::new();
    let mut dropped = 0;
    for line in text.lines() {
        if serde_json::from_str::<T>(line).is_ok_and(|entry| drop(&entry)) {
            dropped += 1;
        } else {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    if dropped > 0 {
        let write = if private {
            write_atomic_private
        } else {
            write_atomic
        };
        write(path, kept.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(dropped)
}

/// `UUID.toString()`: 8-4-4-4-12 lowercase hex digits.
pub fn uuid_string(u: u128) -> String {
    let h = format!("{u:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

pub fn parse_uuid(s: &str) -> Option<u128> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    (hex.len() == 32)
        .then(|| u128::from_str_radix(&hex, 16).ok())
        .flatten()
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Ms since the epoch from `2026-11-02T14:05:09Z`, the SMP's time stamp.
pub fn parse_iso_ms(stamp: &str) -> Option<i64> {
    let num = |range: std::ops::Range<usize>| stamp.get(range)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, min, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let sep = |i: usize, c: u8| stamp.as_bytes().get(i) == Some(&c);
    if !(sep(4, b'-') && sep(7, b'-') && sep(10, b'T') && sep(13, b':') && sep(16, b':')) {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + min) * 60_000 + sec * 1000)
}

/// `2026-11-02 14:05` from ms since the epoch (UTC).
pub fn utc_minute(ms: i64) -> String {
    let (y, m, d, rem) = utc_parts(ms);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60
    )
}

/// `2026-11-02T14:05:09Z` from ms since the epoch (UTC).
pub fn utc_iso(ms: i64) -> String {
    let (y, m, d, rem) = utc_parts(ms);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn utc_parts(ms: i64) -> (i64, i64, i64, i64) {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, rem)
}

/// A scratch folder for one test, under the mod's `target/`.
#[cfg(test)]
pub fn scratch(name: &str) -> std::path::PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/test-scratch")
        .join(format!("{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("a scratch folder");
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_cut_short_by_a_crash_does_not_swallow_the_next() {
        let dir = scratch("append-cut");
        let path = dir.join("log");
        append_line(&path, &1u32).unwrap();
        // A crash in the middle of the second write.
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"{\"cut").unwrap();
        drop(file);
        append_line(&path, &3u32).unwrap();
        assert_eq!(read_tail::<u32>(&path, 1 << 20), [1, 3]);
        let _ = fs::remove_dir_all(dir);
    }
}
