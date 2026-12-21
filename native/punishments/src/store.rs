//! The mod's state and its file, `horizon-mod-data/punishments/punishments.json`.
//!
//! JSON rather than SQLite: a server's punishments are thousands of small records at most, read
//! whole at start and kept in memory; a JSON file is readable and fixable by hand, and keeps the
//! mod free of a bundled C library. Each change rewrites the file through a temporary file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::config::Config;
use crate::messages::Messages;
use crate::model::Data;

pub const FILE: &str = "punishments.json";
/// A copy of the data file made at each start it loads: what is enforced while it doesn't.
pub const LAST_GOOD: &str = "punishments.json.last-good";

/// An open `/punish` menu: its window and whom it punishes.
#[derive(Clone, Debug)]
pub struct MenuView {
    pub window: i32,
    pub target: u128,
    pub name: String,
    pub page: usize,
    pub count: usize,
    /// The template keys displayed in this window, in slot order.
    pub shown: Vec<String>,
}

pub struct State {
    pub dir: PathBuf,
    pub data: Data,
    pub config: Config,
    pub messages: Messages,
    pub dedicated: bool,
    /// A file that didn't load: nothing is written over it.
    pub broken: Option<String>,
    /// Whether `data` is the last file that loaded (`LAST_GOOD`), enforced while `broken`.
    pub last_good: bool,
    /// A login's change (`Data::saw`) not written yet: the next login tries again.
    pub unsaved_login: bool,
    pub menus: HashMap<u128, MenuView>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Runs `f` on the state, once it is loaded. Never call the host inside: a host call may run
/// another of this mod's hooks, which takes the state too.
pub fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_mut().map(f)
}

pub fn set(state: Option<State>) {
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = state;
}

/// Whether nothing at all is at `path`: only a confirmed `NotFound`. A link counts as there,
/// even one whose target is gone; an error looking it up is no answer.
fn absent(path: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}

impl State {
    /// Reads the data file in `dir`; a missing one is an empty history only on a first start.
    pub fn open(dir: &Path, config: Config, messages: Messages) -> Self {
        let mut text = None;
        let (mut data, broken) = match std::fs::read_to_string(dir.join(FILE)) {
            Ok(read) => match load(&read) {
                Ok(data) => {
                    if let Err(e) = write_atomic(&dir.join(LAST_GOOD), read.as_bytes()) {
                        log::warn!("[punishments] couldn't copy {FILE} to {LAST_GOOD}: {e}");
                    }
                    (data, None)
                }
                Err(e) => {
                    text = Some(read);
                    (Data::default(), Some(e))
                }
            },
            // A first start has neither file, both confirmed absent. A missing file beside a
            // last-good copy was there before, and one whose entries can't be looked up may have
            // been: what it knew (mutes, and the players on each address) is missing.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match (absent(&dir.join(FILE)), absent(&dir.join(LAST_GOOD))) {
                    (Ok(true), Ok(true)) => (Data::default(), None),
                    (Ok(true), Ok(false)) => (
                        Data::default(),
                        Some(format!("{FILE} is missing, but {LAST_GOOD} shows there was one")),
                    ),
                    (Ok(false), _) => (
                        Data::default(),
                        Some(format!("{FILE} is there but can't be read (a broken link?)")),
                    ),
                    (_, Err(e)) | (Err(e), _) => (
                        Data::default(),
                        Some(format!("{FILE} is missing, and whether there was one can't be told: {e}")),
                    ),
                }
            }
            Err(e) => (Data::default(), Some(e.to_string())),
        };
        let mut last_good = false;
        if let Some(e) = &broken {
            let kept = text.and_then(|t| keep_aside(dir, &t));
            let fallback = std::fs::read_to_string(dir.join(LAST_GOOD))
                .map_err(|e| e.to_string())
                .and_then(|t| load(&t));
            let enforced = match fallback {
                Ok(good) => {
                    data = good;
                    last_good = true;
                    format!(
                        "the mutes of {LAST_GOOD}, the last file that loaded, are enforced \
                         (changes made since it was copied are missing)"
                    )
                }
                Err(_) => "mutes aren't enforced".to_owned(),
            };
            log::error!(
                "[punishments] {}: {e}. It is left as it is{}; {enforced}, and no mute or \
                 warning is made or lifted until it loads again (kicks and bans go ahead, \
                 unrecorded)",
                dir.join(FILE).display(),
                kept.map_or_else(String::new, |k| format!(" and copied to {}", k.display())),
            );
        }
        Self {
            dir: dir.to_owned(),
            data,
            config,
            messages,
            dedicated: false,
            broken,
            last_good,
            unsaved_login: false,
            menus: HashMap::new(),
        }
    }

    /// Writes the data file.
    #[cfg(test)]
    pub fn save(&self) -> Result<(), String> {
        self.write(&self.data)
    }

    /// Writes `data` as the data file, for a change staged on a copy: it is kept only once it is
    /// on disk.
    pub fn write(&self, data: &Data) -> Result<(), String> {
        if let Some(e) = &self.broken {
            return Err(format!("{FILE} didn't load ({e})"));
        }
        let text = serde_json::to_string_pretty(data).map_err(|e| e.to_string())?;
        write_atomic(&self.dir.join(FILE), text.as_bytes())
    }

    /// Stages `change` on a copy of the data, writes it, and keeps it only when it was written:
    /// what a restart would read back is what holds.
    pub fn commit<R>(&mut self, change: impl FnOnce(&mut Data) -> R) -> Result<R, String> {
        self.try_commit(|data| Ok(change(data)))
    }

    /// `commit` for a change that can be refused: a refused change writes and keeps nothing.
    pub fn try_commit<R>(
        &mut self,
        change: impl FnOnce(&mut Data) -> Result<R, String>,
    ) -> Result<R, String> {
        let mut staged = self.data.clone();
        let out = change(&mut staged)?;
        self.write(&staged)?;
        self.data = staged;
        // What a login changed was written with it.
        self.unsaved_login = false;
        Ok(out)
    }

    /// Keeps a login (`Data::saw`) and writes the file when it changed what the file decides, or
    /// when an earlier login's change is still unwritten.
    pub fn saw(&mut self, uuid: u128, seen: crate::model::Seen) -> Result<(), String> {
        if self.data.saw(uuid, seen) {
            self.unsaved_login = true;
        }
        if !self.unsaved_login {
            return Ok(());
        }
        self.write(&self.data)?;
        self.unsaved_login = false;
        Ok(())
    }

    pub fn say(&self, key: &str, args: &[(&str, &str)]) -> String {
        self.messages.get(key, args)
    }

    /// The key of the line warning staff that the file didn't load.
    pub fn broken_notice(&self) -> &'static str {
        if self.last_good {
            "broken-notice-last-good"
        } else {
            "broken-notice"
        }
    }
}

/// The data in a file's text, checked (`Data::check`).
fn load(text: &str) -> Result<Data, String> {
    let mut data: Data = serde_json::from_str(text).map_err(|e| e.to_string())?;
    data.check()?;
    Ok(data)
}

/// How many `punishments.json.broken-<n>` copies are kept at most.
const MAX_BROKEN_COPIES: usize = 16;

/// Copies a file that didn't load to `punishments.json.broken-<n>` (once per distinct content),
/// so a hand repair or a later write can't lose it; where the copy is.
fn keep_aside(dir: &Path, text: &str) -> Option<PathBuf> {
    let prefix = format!("{FILE}.broken-");
    let mut n = 0;
    let mut copies = 0;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(i) = name
            .strip_prefix(&prefix)
            .and_then(|i| i.parse::<u32>().ok())
        {
            if std::fs::read_to_string(entry.path()).is_ok_and(|old| old == text) {
                return Some(entry.path());
            }
            n = n.max(i);
            copies += 1;
        }
    }
    // The file itself is never written over, so a copy past the cap loses nothing yet.
    if copies >= MAX_BROKEN_COPIES {
        log::error!(
            "[punishments] {copies} broken copies are kept already; no new copy is made until some \
             are removed"
        );
        return None;
    }
    let copy = dir.join(format!("{prefix}{}", n.checked_add(1)?));
    match std::fs::write(&copy, text) {
        Ok(()) => Some(copy),
        Err(e) => {
            log::error!(
                "[punishments] couldn't copy the broken file to {}: {e}",
                copy.display()
            );
            None
        }
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// The tests share the one state.
#[cfg(test)]
pub static SERIAL: Mutex<()> = Mutex::new(());

/// A fresh folder for a test.
#[cfg(test)]
pub fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/test-scratch")
        .join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_does_not_parse_is_kept_aside_and_never_written_over() {
        let dir = scratch("broken");
        std::fs::write(dir.join(FILE), "{ not json").unwrap();
        for _ in 0..2 {
            let state = State::open(&dir, Config::default(), Messages::default());
            assert!(state.broken.is_some());
            assert!(state.save().is_err());
        }
        assert_eq!(
            std::fs::read_to_string(dir.join(FILE)).unwrap(),
            "{ not json"
        );
        // One copy for the one content, however many starts saw it.
        let copies = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".broken-"))
            .count();
        assert_eq!(copies, 1);
    }

    #[test]
    fn broken_copies_stop_at_the_cap() {
        let dir = scratch("broken-cap");
        for i in 0..MAX_BROKEN_COPIES + 4 {
            std::fs::write(dir.join(FILE), format!("{{ not json {i}")).unwrap();
            State::open(&dir, Config::default(), Messages::default());
        }
        let copies = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".broken-"))
            .count();
        assert_eq!(copies, MAX_BROKEN_COPIES);
    }

    fn mute_of(uuid: &str) -> String {
        format!(
            r#"{{"next_id":2,"records":[{{"id":1,"kind":"mute","uuid":{uuid},"name":"Ann","by":"Op","created":0}}]}}"#
        )
    }

    #[test]
    fn a_mute_that_names_no_readable_player_refuses_the_file() {
        for uuid in [r#""not-a-uuid""#, "null"] {
            let dir = scratch("bad-uuid");
            std::fs::write(dir.join(FILE), mute_of(uuid)).unwrap();
            let state = State::open(&dir, Config::default(), Messages::default());
            assert!(state.broken.is_some(), "{uuid} loaded as a mute of nobody");
        }
        let dir = scratch("good-uuid");
        std::fs::write(dir.join(FILE), mute_of(r#""00000000-0000-0000-0000-000000000007""#)).unwrap();
        let state = State::open(&dir, Config::default(), Messages::default());
        assert!(state.broken.is_none());
        assert!(state.data.mute(7, 1).is_some());
    }

    #[test]
    fn a_file_that_does_not_load_enforces_the_last_one_that_did() {
        let dir = scratch("last-good");
        let good = mute_of(r#""00000000-0000-0000-0000-000000000007""#);
        std::fs::write(dir.join(FILE), good).unwrap();
        assert!(State::open(&dir, Config::default(), Messages::default()).broken.is_none());
        std::fs::write(dir.join(FILE), "{ not json").unwrap();
        for _ in 0..2 {
            let state = State::open(&dir, Config::default(), Messages::default());
            assert!(state.broken.is_some(), "still refused: nothing is made or lifted");
            assert!(state.save().is_err());
            assert!(state.data.mute(7, 1).is_some(), "the last good file's mute holds");
        }
    }

    #[test]
    fn a_missing_file_with_a_last_good_copy_is_no_first_start() {
        let dir = scratch("missing");
        assert!(
            State::open(&dir, Config::default(), Messages::default()).broken.is_none(),
            "a first start: neither file"
        );
        std::fs::write(dir.join(LAST_GOOD), mute_of(r#""00000000-0000-0000-0000-000000000007""#))
            .unwrap();
        let state = State::open(&dir, Config::default(), Messages::default());
        assert!(state.broken.is_some(), "the file was there before");
        assert!(state.last_good);
        assert!(state.data.mute(7, 1).is_some(), "the last good file's mute holds");
        assert!(state.save().is_err(), "nothing is written in its place");
    }

    #[cfg(unix)]
    #[test]
    fn a_last_good_copy_that_cannot_be_looked_up_is_no_first_start() {
        // A link to nowhere: the path is there, its target isn't.
        let dir = scratch("unresolved");
        std::os::unix::fs::symlink(dir.join("gone"), dir.join(LAST_GOOD)).unwrap();
        let state = State::open(&dir, Config::default(), Messages::default());
        assert!(state.broken.is_some(), "a backup that can't be read may hold what was lost");
        assert!(state.save().is_err());
        // The same for the file itself.
        let dir = scratch("unresolved-file");
        std::os::unix::fs::symlink(dir.join("gone"), dir.join(FILE)).unwrap();
        assert!(State::open(&dir, Config::default(), Messages::default()).broken.is_some());
        // A folder where the copy should be is no copy either.
        let dir = scratch("folder");
        std::fs::create_dir_all(dir.join(LAST_GOOD)).unwrap();
        assert!(State::open(&dir, Config::default(), Messages::default()).broken.is_some());
    }

    #[test]
    fn a_login_change_that_could_not_be_written_is_written_at_the_next_login() {
        let dir = scratch("login-retry");
        let mut state = State::open(&dir, Config::default(), Messages::default());
        let seen = |name: &str, at| crate::model::Seen {
            name: name.into(),
            address: Some("10.0.0.1".into()),
            last_login: at,
        };
        state.saw(1, seen("Ann", 1)).unwrap();
        // The folder can't be written for a while: the new name isn't saved.
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::write(&dir, "").unwrap();
        assert!(state.saw(1, seen("Anna", 2)).is_err());
        std::fs::remove_file(&dir).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        // The next login is unchanged, and still writes what the last one couldn't.
        state.saw(1, seen("Anna", 3)).unwrap();
        let back = State::open(&dir, Config::default(), Messages::default());
        assert_eq!(back.data.seen(1).map(|s| s.name.as_str()), Some("Anna"));
    }

    #[test]
    fn the_next_id_is_raised_above_every_record() {
        let dir = scratch("low-next-id");
        let text = mute_of(r#""00000000-0000-0000-0000-000000000007""#).replace(r#""id":1"#, r#""id":9"#);
        std::fs::write(dir.join(FILE), text).unwrap();
        let state = State::open(&dir, Config::default(), Messages::default());
        assert!(state.broken.is_none());
        assert_eq!(state.data.next_id, 10, "#9 would be given again");
    }
}
