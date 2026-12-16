//! `whispers.log`: opt-in passive log of private messages (`/msg`, `/tell`, `/w`), one JSON
//! object a line (timestamp, sender, recipient, message — never player IPs), kept owner-only
//! (`0600` on Unix) inside the mod's data folder when `[socialspy] log_whispers = true`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store;

/// One private message, as `whispers.log` records it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    /// When (ms since 1970 UTC).
    pub time: i64,
    /// UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`) for quick log inspection.
    pub utc: String,
    /// Sender UUID and name.
    pub from: String,
    pub from_name: String,
    /// Recipient name as typed.
    pub to: String,
    /// Recipient UUID when the recipient was online at log time (for rename-safe purge).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_uuid: Option<String>,
    /// Message text (never player IPs).
    pub message: String,
}

impl Entry {
    fn about(&self, uuid: &str, name: &str) -> bool {
        self.from == uuid
            || self.to_uuid.as_deref() == Some(uuid)
            || self.from_name.eq_ignore_ascii_case(name)
            || self.to.eq_ignore_ascii_case(name)
    }
}

pub struct WhisperLog {
    path: PathBuf,
}

impl WhisperLog {
    pub fn new(dir: &Path) -> Self {
        Self {
            path: dir.join("whispers.log"),
        }
    }

    pub fn append(&self, entry: &Entry) -> Result<(), String> {
        store::append_capped_private(&self.path, entry, store::LOG_MAX_BYTES)
    }

    /// Removes every whisper line naming `uuid` or `name` from the live and rotated logs.
    pub fn purge(&self, uuid: u128, name: &str) -> Result<usize, String> {
        let uuid = store::uuid_string(uuid);
        let about = |e: &Entry| e.about(&uuid, name);
        Ok(store::purge_lines_private(&self.path, about)?
            + store::purge_lines_private(&store::rotated(&self.path), about)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whisper_log_appends_structured_private_entries_and_purges() {
        let dir = store::scratch("whispers");
        let log = WhisperLog::new(&dir);
        let path = dir.join("whispers.log");
        assert!(!path.exists(), "opening WhisperLog touches nothing on disk");

        let e1 = Entry {
            time: 1_762_092_309_000,
            utc: store::utc_iso(1_762_092_309_000),
            from: store::uuid_string(1),
            from_name: "Alice".into(),
            to: "Bob".into(),
            to_uuid: Some(store::uuid_string(2)),
            message: "meet at spawn".into(),
        };
        let e2 = Entry {
            time: 1_762_092_310_000,
            utc: store::utc_iso(1_762_092_310_000),
            from: store::uuid_string(3),
            from_name: "Cara".into(),
            to: "Dan".into(),
            to_uuid: None,
            message: "hello".into(),
        };
        log.append(&e1).unwrap();
        log.append(&e2).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "whispers.log must be owner-only (0600)");
        }

        let entries: Vec<Entry> = store::read_recent(&path, store::READ_TAIL_BYTES);
        assert_eq!(entries, vec![e1, e2.clone()]);
        assert_eq!(entries[0].utc, "2025-11-02T14:05:09Z");

        // None `to_uuid` is omitted on disk; legacy lines without `to_uuid` still deserialize.
        let raw = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert!(lines[0].contains("\"to_uuid\""));
        assert!(!lines[1].contains("\"to_uuid\""));
        let legacy: Entry = serde_json::from_str(
            r#"{"time":1,"utc":"1970-01-01T00:00:00Z","from":"00000000-0000-0000-0000-000000000001","from_name":"Alice","to":"Bob","message":"old"}"#,
        )
        .unwrap();
        assert_eq!(legacy.to_uuid, None);

        assert_eq!(log.purge(1, "Alice"), Ok(1));
        let remaining: Vec<Entry> = store::read_recent(&path, store::READ_TAIL_BYTES);
        assert_eq!(remaining, vec![e2]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "whispers.log keeps 0600 after purge");
        }
    }

    #[test]
    fn whisper_purge_removes_received_lines_by_uuid_after_recipient_renames() {
        let dir = store::scratch("whispers-rename-purge");
        let log = WhisperLog::new(&dir);
        let received_under_old_name = Entry {
            time: 1_762_092_309_000,
            utc: store::utc_iso(1_762_092_309_000),
            from: store::uuid_string(1),
            from_name: "Alice".into(),
            to: "OldBob".into(),
            to_uuid: Some(store::uuid_string(2)),
            message: "secret before rename".into(),
        };
        let unrelated = Entry {
            time: 1_762_092_310_000,
            utc: store::utc_iso(1_762_092_310_000),
            from: store::uuid_string(3),
            from_name: "Cara".into(),
            to: "Dan".into(),
            to_uuid: Some(store::uuid_string(4)),
            message: "keep me".into(),
        };
        log.append(&received_under_old_name).unwrap();
        log.append(&unrelated).unwrap();

        // Bob renamed to "NewBob"; purging by UUID 2 and new name still removes the old whisper.
        assert_eq!(log.purge(2, "NewBob"), Ok(1));
        let path = dir.join("whispers.log");
        let remaining: Vec<Entry> = store::read_recent(&path, store::READ_TAIL_BYTES);
        assert_eq!(remaining, vec![unrelated]);
    }
}
