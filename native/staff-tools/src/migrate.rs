//! The SMP's staff files, copied at the mod's first start: `vanish.json`, `reports.log` and
//! `last_positions.json` from `<world>/horizon-smp/`, whose formats are the same, and the SMP's
//! `staff.log`, whose lines (`<time stamp> <text>`) are written into this mod's `staff.log` ahead
//! of what it holds, so the `/invsee` and `/endersee` history stays. The SMP's files stay where
//! they are.

use std::path::Path;

use crate::log::Entry;
use crate::store;

/// The folder of the SMP's files in the world's folder.
pub const SMP_DIR: &str = "horizon-smp";
const FILES: [&str; 3] = ["vanish.json", "reports.log", "last_positions.json"];
/// Written once the import has run, so it never runs again.
const MARKER: &str = "smp-imported";

const STAFF_LOG: &str = "staff.log";

/// The SMP's `staff.log` lines as this mod's entries, written in front of this mod's own log.
/// How many lines, or None when the SMP has none.
fn smp_staff_log(smp: &Path, dir: &Path) -> Result<Option<usize>, String> {
    let text = match std::fs::read(smp.join(STAFF_LOG)) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", smp.join(STAFF_LOG).display())),
    };
    let mut out = String::new();
    let mut count = 0;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let (stamp, rest) = line.split_once(' ').unwrap_or((line, ""));
        let (time, detail) = match store::parse_iso_ms(stamp) {
            Some(time) => (time, rest),
            None => (0, line),
        };
        let entry = Entry {
            time,
            by_name: "SMP".to_owned(),
            action: "smp-staff".to_owned(),
            detail: detail.to_owned(),
            ..Entry::default()
        };
        out.push_str(&serde_json::to_string(&entry).map_err(|e| e.to_string())?);
        out.push('\n');
        count += 1;
    }
    let to = dir.join(STAFF_LOG);
    match std::fs::read(&to) {
        // Merged already, by a start that died before its marker was written: not twice.
        Ok(own)
            if String::from_utf8_lossy(&own)
                .lines()
                .next()
                .and_then(|l| serde_json::from_str::<Entry>(l).ok())
                .is_some_and(|e| e.action == "smp-staff") =>
        {
            return Ok(Some(0));
        }
        Ok(own) => out.push_str(&String::from_utf8_lossy(&own)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", to.display())),
    }
    store::write_atomic(&to, out.as_bytes()).map_err(|e| format!("{}: {e}", to.display()))?;
    Ok(Some(count))
}

/// Copies what the SMP has into `dir`, once. Never replaces a file of this mod's. Returns what
/// it copied; on a failure the marker isn't written, so the next start tries again.
pub fn from_smp(smp: &Path, dir: &Path) -> Result<Vec<&'static str>, String> {
    if dir.join(MARKER).exists() {
        return Ok(Vec::new());
    }
    let mut copied = Vec::new();
    for name in FILES {
        let to = dir.join(name);
        let from = smp.join(name);
        if to.exists() {
            continue;
        }
        match std::fs::read(&from) {
            Ok(bytes) => {
                store::write_atomic(&to, &bytes).map_err(|e| format!("{}: {e}", to.display()))?;
                copied.push(name);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", from.display())),
        }
    }
    if smp_staff_log(smp, dir)?.is_some() {
        copied.push(STAFF_LOG);
    }
    store::write_atomic(&dir.join(MARKER), b"").map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lastpos::LastPositions, reports::Reports, vanish::Vanish};

    // The bytes SMP 0.36 writes, so a change here to what is read shows.
    const VANISH: &str = r#"{
  "vanished": {
    "00000000-0000-0000-0000-000000000001": "Alex"
  }
}
"#;
    const REPORT: &str = r#"{"time":1000,"by":"00000000-0000-0000-0000-000000000001","by_name":"Alex","player":"00000000-0000-0000-0000-000000000002","player_name":"Steve","reason":"griefing","by_at":"","player_at":"minecraft:overworld 1 2 3"}
"#;
    const LAST: &str = r#"{
  "00000000-0000-0000-0000-000000000002": {
    "name": "Steve",
    "dimension": "minecraft:the_nether",
    "x": 1.5,
    "y": 70.0,
    "z": -2.5,
    "at": 5000
  }
}
"#;

    const STAFF: &str = "2026-12-01T10:30:15Z Alex edited Steve's inventory: took 5 torch\n";

    #[test]
    fn smp_files_are_read_after_the_first_start_and_left_in_place() {
        let world = store::scratch("migrate");
        let smp = world.join(SMP_DIR);
        let dir = world.join("staff-tools");
        for (name, text) in [
            ("vanish.json", VANISH),
            ("reports.log", REPORT),
            ("last_positions.json", LAST),
            ("staff.log", STAFF),
        ] {
            store::write_atomic(&smp.join(name), text.as_bytes()).unwrap();
        }
        // This mod's own log already has a line: the SMP's go in front of it.
        crate::log::StaffLog::new(&dir)
            .append(&Entry {
                time: 1_800_000_000_000,
                action: "freeze".into(),
                ..Entry::default()
            })
            .unwrap();
        assert_eq!(
            from_smp(&smp, &dir).unwrap(),
            [
                "vanish.json",
                "reports.log",
                "last_positions.json",
                "staff.log"
            ]
        );
        let log = crate::log::StaffLog::new(&dir).page(None, 1);
        let actions: Vec<_> = log.rows.iter().map(|e| e.action.as_str()).collect();
        assert_eq!(actions, ["freeze", "smp-staff"], "newest first");
        // 2026-12-01 10:30:15 UTC, and the text after the stamp.
        assert_eq!(log.rows[1].time, 1_796_121_015_000);
        assert_eq!(
            log.rows[1].detail,
            "Alex edited Steve's inventory: took 5 torch"
        );
        assert!(Vanish::open(&dir).unwrap().is(1));
        let reports = Reports::open(&dir);
        let newest = reports.newest().next().expect("the SMP's report");
        assert_eq!(
            (newest.by_name.as_str(), newest.reason.as_str()),
            ("Alex", "griefing")
        );
        let last = LastPositions::open(&dir).unwrap();
        let steve = last.get(2).expect("Steve's logoff");
        assert_eq!(
            (steve.dimension.as_str(), steve.x, steve.at),
            ("minecraft:the_nether", 1.5, 5000)
        );
        assert_eq!(
            std::fs::read_to_string(smp.join("vanish.json")).unwrap(),
            VANISH,
            "the SMP's file stays"
        );
        // Later starts import nothing, even what the SMP writes since.
        std::fs::remove_file(dir.join("vanish.json")).unwrap();
        assert!(from_smp(&smp, &dir).unwrap().is_empty());
        assert!(!dir.join("vanish.json").exists());
        // A start that died before its marker was written doesn't merge the SMP's log again.
        std::fs::remove_file(dir.join(MARKER)).unwrap();
        from_smp(&smp, &dir).unwrap();
        let log = crate::log::StaffLog::new(&dir).page(None, 1);
        assert_eq!(log.rows.len(), 2);
    }
}
