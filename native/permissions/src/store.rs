//! The mod's state and its files, in `horizon-mod-data/permissions/` (the SDK's data files, which
//! are that folder of the game folder): `permissions.toml` (roles and tracks),
//! `users/<uuid>.json` (a player's own roles, nodes and values; loaded when first asked, so
//! offline players answer too) and `audit.log` (every change, appended).

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use mod_api::{
    ConfigFileError, ConfigFiles, ConfigPath, NodeDefault, PermissionError, PermissionNode,
    PermissionValue, PermissionValueType,
};

use crate::messages::Messages;
use crate::model::{Config, User, parse_uuid, uuid_string};

/// A chest menu a player has open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuView {
    pub window: i32,
    pub subject: Subject,
    pub page: usize,
    pub pages: usize,
    /// What each slot of the page shows.
    pub shown: Vec<Shown>,
}

/// Whose nodes a menu shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    User(u128, String),
    Role(String),
}

/// The files the mod keeps, by path inside its data folder (`users/<uuid>.json`).
pub trait Disk: Send {
    /// The file's bytes; None when there is none.
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, String>;
    /// Replaces the file at once (folders made as needed).
    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String>;
    /// Removes the file; one that isn't there is fine.
    fn delete(&self, path: &str) -> Result<(), String>;
    /// The names of the files in a folder; none when it doesn't exist.
    fn names(&self, folder: &str) -> Vec<String>;
}

/// The SDK's data files of this mod: what the server runs with.
struct HostDisk(&'static dyn ConfigFiles);

// SAFETY: the service is the game's own static (`host.data_files()` is a `static_call`, meant to
// be kept for the run); it holds no state of this mod and is bound to the calling mod per call.
unsafe impl Send for HostDisk {}

fn config_path(path: &str) -> Result<ConfigPath, String> {
    ConfigPath::new(path).map_err(|e| e.to_string())
}

impl Disk for HostDisk {
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, String> {
        match self.0.read(&config_path(path)?) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(ConfigFileError::NotFound) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
        self.0
            .write(&config_path(path)?, bytes)
            .map_err(|e| e.to_string())
    }

    fn delete(&self, path: &str) -> Result<(), String> {
        match self.0.delete(&config_path(path)?) {
            Ok(()) | Err(ConfigFileError::NotFound) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn names(&self, folder: &str) -> Vec<String> {
        let Ok(folder) = config_path(folder) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut after: Option<String> = None;
        while let Ok(page) = self.0.list(&folder, after.as_deref(), 512) {
            let Some(last) = page.last() else { break };
            after = Some(last.name.clone());
            out.extend(page.into_iter().map(|e| e.name));
        }
        out
    }
}

/// A folder of the file system, for the tests.
#[cfg(test)]
pub struct FsDisk(pub std::path::PathBuf);

#[cfg(test)]
impl Disk for FsDisk {
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, String> {
        match std::fs::read(self.0.join(path)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
        let file = self.0.join(path);
        std::fs::create_dir_all(file.parent().expect("a folder")).map_err(|e| e.to_string())?;
        std::fs::write(file, bytes).map_err(|e| e.to_string())
    }

    fn delete(&self, path: &str) -> Result<(), String> {
        match std::fs::remove_file(self.0.join(path)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    fn names(&self, folder: &str) -> Vec<String> {
        std::fs::read_dir(self.0.join(folder))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect()
    }
}

/// What a menu slot shows: the thing a click acts on, by name, so a list that changed since the
/// menu was drawn never moves a click onto another entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    Role(String),
    Node(String),
}

pub struct State {
    pub disk: Box<dyn Disk>,
    /// Players whose file didn't parse, with why: it is left as it is, and nothing about them is
    /// changed until it is fixed (or removed) and `/perm reload` run.
    broken_users: HashMap<u128, String>,
    pub config: Config,
    /// Why `permissions.toml` didn't load: nothing is written until it does.
    pub broken: Option<String>,
    pub messages: Messages,
    users: HashMap<u128, User>,
    /// The nodes the server has asked about, with their defaults.
    pub seen: BTreeMap<(String, PermissionValueType), NodeDefault>,
    /// Whether the server asked this mod's handler anything: it is the selected one.
    pub asked: bool,
    pub dedicated: bool,
    pub menus: HashMap<u128, MenuView>,
    pub ticks: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// The tests share the one state.
#[cfg(test)]
pub static SERIAL: Mutex<()> = Mutex::new(());

thread_local! {
    /// Whether this thread is inside `with`.
    static INSIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` on the state, once it is loaded. Never call the host inside: a host call may ask this
/// mod's handler, which takes the state too. A call from inside another is refused (None, and a
/// log line) rather than hanging the server's tick.
pub fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    if INSIDE.with(|inside| inside.replace(true)) {
        eprintln!("[permissions] bug: the state was asked for while it was in use; refused");
        return None;
    }
    /// Clears the flag on the way out, a panic included.
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            INSIDE.with(|inside| inside.set(false));
        }
    }
    let _leave = Leave;
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_mut().map(f)
}

/// Loads the state from `disk` for a server that is starting: nothing of an earlier start is kept.
pub fn load(disk: Box<dyn Disk>, messages: Messages) {
    let (config, broken) = match read_config(disk.as_ref()) {
        Ok(Some(config)) => (config, None),
        Ok(None) => (Config::defaults(), None),
        Err(e) => {
            eprintln!(
                "[permissions] {CONFIG}: {e}; every permission query fails until it loads"
            );
            (Config::default(), Some(e))
        }
    };
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(State {
        disk,
        broken_users: HashMap::new(),
        config,
        broken,
        messages,
        users: HashMap::new(),
        seen: BTreeMap::new(),
        asked: false,
        dedicated: false,
        menus: HashMap::new(),
        ticks: 0,
    });
}

/// The handler's answer for the player `uuid` and `node`, from the loaded state. A policy that
/// can't be read (`permissions.toml` or the player's own file didn't load, or the state isn't
/// there) fails the query: what is left of it would answer without a negation or a role it
/// holds, and the operator levels alone would grant what the policy may take away.
pub fn answer(
    uuid: u128,
    node: &PermissionNode,
    default: &NodeDefault,
    op_level: u8,
    now: u64,
) -> Result<PermissionValue, PermissionError> {
    with(|s| {
        s.asked = true;
        s.seen
            .entry((node.name.clone(), node.value_type))
            .or_insert_with(|| default.clone());
        if s.broken.is_some() || s.user_broken(uuid).is_some() {
            return Err(PermissionError::HandlerFailed);
        }
        let (config, user) = s.view(uuid);
        crate::resolve::answer(&config.roles, Some(user), node, default, op_level, now)
    })
    .unwrap_or(Err(PermissionError::HandlerFailed))
}

/// The state over the calling mod's SDK data files.
pub fn load_from_host(files: &'static dyn ConfigFiles, messages: Messages) {
    load(Box::new(HostDisk(files)), messages);
}

const CONFIG: &str = "permissions.toml";
const AUDIT: &str = "audit.log";
/// The size past which `audit.log` is moved to `audit-old.log`.
const AUDIT_ROTATE: usize = 8 << 20;

fn read_config(disk: &dyn Disk) -> Result<Option<Config>, String> {
    match disk.read(CONFIG)? {
        Some(bytes) => {
            Config::parse(&String::from_utf8(bytes).map_err(|e| e.to_string())?).map(Some)
        }
        None => Ok(None),
    }
}

impl State {
    fn user_path(uuid: u128) -> String {
        format!("users/{}.json", uuid_string(uuid))
    }

    /// Why the player's file didn't load, when it didn't: nothing of theirs is changed meanwhile.
    pub fn user_broken(&mut self, uuid: u128) -> Option<String> {
        self.user(uuid);
        self.broken_users.get(&uuid).cloned()
    }

    /// The player's own settings, read from their file the first time (expired entries dropped).
    pub fn user(&mut self, uuid: u128) -> &mut User {
        if !self.users.contains_key(&uuid) {
            let path = Self::user_path(uuid);
            let read = self.disk.read(&path).and_then(|bytes| {
                bytes.map_or(Ok(None), |b| {
                    serde_json::from_slice::<User>(&b)
                        .map(Some)
                        .map_err(|e| e.to_string())
                })
            });
            let mut user = match read {
                Ok(user) => user.unwrap_or_default(),
                Err(e) => {
                    eprintln!(
                        "[permissions] {path}: {e}; the player's permission queries fail, and nothing of theirs is changed, until the file is fixed and /perm reload run"
                    );
                    self.broken_users.insert(uuid, e);
                    User::default()
                }
            };
            user.prune(crate::resolve::now());
            self.users.insert(uuid, user);
        }
        self.users.get_mut(&uuid).expect("inserted above")
    }

    /// The roles and the player's settings together, for an answer.
    pub fn view(&mut self, uuid: u128) -> (&Config, &User) {
        self.user(uuid);
        (&self.config, &self.users[&uuid])
    }

    /// Reads `permissions.toml` and `messages.toml` again. A file that doesn't load changes
    /// nothing.
    pub fn reload(&mut self, messages: Messages) -> Result<(), String> {
        let config = read_config(self.disk.as_ref())?.unwrap_or_else(Config::defaults);
        self.config = config;
        self.broken = None;
        self.broken_users.clear();
        self.messages = messages;
        self.users.clear();
        Ok(())
    }

    /// Writes the player's file, or removes it once it says nothing.
    pub fn save_user(&mut self, uuid: u128) -> Result<(), String> {
        self.writable()?;
        if let Some(e) = self.user_broken(uuid) {
            return Err(format!("the player's file didn't load: {e}"));
        }
        let user = self.user(uuid).clone();
        self.write_user(uuid, &user)
    }

    /// Writes `user` as the player's file, or removes it when it says nothing.
    fn write_user(&mut self, uuid: u128, user: &User) -> Result<(), String> {
        self.writable()?;
        if let Some(e) = self.user_broken(uuid) {
            return Err(format!("the player's file didn't load: {e}"));
        }
        let path = Self::user_path(uuid);
        if user.is_empty() {
            return self.disk.delete(&path);
        }
        let json = serde_json::to_vec_pretty(user).map_err(|e| e.to_string())?;
        self.disk.write(&path, &json)
    }

    /// Makes `user` the player's settings: written first, and kept only once written, so what
    /// holds is what a restart reads back.
    pub fn commit_user(&mut self, uuid: u128, user: User) -> Result<(), String> {
        self.write_user(uuid, &user)?;
        *self.user(uuid) = user;
        Ok(())
    }

    /// Makes `config` the roles and tracks: written first, and kept only once written.
    pub fn commit_config(&mut self, config: Config) -> Result<(), String> {
        self.writable()?;
        self.disk.write(CONFIG, config.write()?.as_bytes())?;
        self.config = config;
        Ok(())
    }

    pub fn save_config(&self) -> Result<(), String> {
        self.writable()?;
        let written = self.config.write()?;
        self.disk.write(CONFIG, written.as_bytes())
    }

    /// Writes the default roles the first time a dedicated server starts.
    pub fn write_defaults_if_missing(&self) {
        if self.broken.is_none() && !self.disk.read(CONFIG).is_ok_and(|f| f.is_some()) {
            match self.save_config() {
                Ok(()) => eprintln!("[permissions] wrote the default roles to {CONFIG}"),
                Err(e) => eprintln!("[permissions] couldn't write {CONFIG}: {e}"),
            }
        }
    }

    pub fn writable(&self) -> Result<(), String> {
        match &self.broken {
            Some(e) => Err(format!("{CONFIG} didn't load: {e}")),
            None => Ok(()),
        }
    }

    /// Appends one change to `audit.log` (the files have no append: the log is read and written
    /// again, and one past `AUDIT_ROTATE` bytes is kept as `audit-old.log` first).
    pub fn audit(&self, actor: &str, change: &str) {
        let line = format!("{} {actor}: {change}\n", timestamp(crate::resolve::now()));
        let written = self.disk.read(AUDIT).and_then(|old| {
            let mut log = old.unwrap_or_default();
            if log.len() > AUDIT_ROTATE {
                self.disk.write("audit-old.log", &log)?;
                log.clear();
            }
            log.extend_from_slice(line.as_bytes());
            self.disk.write(AUDIT, &log)
        });
        if let Err(e) = written {
            eprintln!("[permissions] {AUDIT}: {e}");
        }
        eprint!("[permissions] {line}");
    }

    /// `audit.log`'s lines, newest first.
    pub fn audit_lines(&self) -> Vec<String> {
        let bytes = self.disk.read(AUDIT).ok().flatten().unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        text.lines().rev().map(str::to_owned).collect()
    }

    /// The players with a file of their own, by UUID.
    pub fn user_files(&self) -> Vec<u128> {
        self.disk
            .names("users")
            .into_iter()
            .filter_map(|name| parse_uuid(name.strip_suffix(".json")?))
            .collect()
    }

    /// A player with a file of their own, by the name last seen (any case).
    pub fn find_by_name(&mut self, name: &str) -> Option<u128> {
        let cached = self
            .users
            .iter()
            .find(|(_, u)| u.name.eq_ignore_ascii_case(name))
            .map(|(id, _)| *id);
        cached.or_else(|| {
            self.user_files()
                .into_iter()
                .find(|id| self.user(*id).name.eq_ignore_ascii_case(name))
        })
    }

    /// Drops a player who left from memory; their file is read again when they are next asked
    /// about. Nothing is lost: a change is written before it is kept (`commit_user`).
    pub fn forget_user(&mut self, uuid: u128) {
        self.users.remove(&uuid);
        self.broken_users.remove(&uuid);
    }

    /// The players held in memory (online ones, and those asked about).
    pub fn cached_users(&self) -> impl Iterator<Item = (&u128, &User)> {
        self.users.iter()
    }

    /// Drops whatever expired by `now`, writing the files: the players and whether a role changed.
    pub fn expire(&mut self, now: u64) -> (Vec<u128>, bool) {
        let due: Vec<u128> = self
            .users
            .iter()
            .filter(|(_, u)| u.next_expiry().is_some_and(|t| t <= now))
            .map(|(id, _)| *id)
            .collect();
        for uuid in &due {
            let user = self.user(*uuid);
            let name = user.name.clone();
            user.prune(now);
            if let Err(e) = self.save_user(*uuid) {
                eprintln!("[permissions] couldn't save {name}: {e}");
            }
            self.audit(
                "expiry",
                &format!(
                    "{name} ({}): temporary roles or nodes expired",
                    uuid_string(*uuid)
                ),
            );
        }
        let mut roles_changed = false;
        for (name, role) in &mut self.config.roles {
            let before = role.permissions.len();
            role.permissions.retain(|g| g.live(now));
            if role.permissions.len() != before {
                roles_changed = true;
                eprintln!("[permissions] role {name}: temporary nodes expired");
            }
        }
        if roles_changed {
            if let Err(e) = self.save_config() {
                eprintln!("[permissions] couldn't save {CONFIG}: {e}");
            }
            self.audit("expiry", "temporary role nodes expired");
        }
        (due, roles_changed)
    }
}

/// Unix seconds as `2026-12-04T10:00:00Z`.
pub fn timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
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
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Grant, Membership};
    use std::path::{Path, PathBuf};



    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-scratch")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_player_file_round_trips_and_an_empty_one_is_removed() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("users");
        load(Box::new(FsDisk(dir.clone())), Messages::default());
        let uuid = 0xabcd_u128;
        with(|s| {
            let user = s.user(uuid);
            user.name = "Alex".into();
            user.roles.push(Membership {
                role: "mod".into(),
                expires: None,
            });
            user.permissions
                .push(Grant::new("smp.eco", false, Some(u64::MAX)));
            s.save_user(uuid).unwrap();
            s.save_config().unwrap();
        });
        // A fresh load reads it back from disk.
        load(Box::new(FsDisk(dir.clone())), Messages::default());
        with(|s| {
            assert_eq!(s.find_by_name("alex"), Some(uuid));
            let user = s.user(uuid).clone();
            assert_eq!(user.roles[0].role, "mod");
            assert_eq!(
                user.permissions,
                [Grant::new("smp.eco", false, Some(u64::MAX))]
            );
            assert_eq!(s.config, Config::defaults());
            *s.user(uuid) = User::default();
            s.save_user(uuid).unwrap();
            assert!(s.user_files().is_empty());
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_config_is_never_overwritten() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("broken");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(CONFIG), "[roles.x]\nweight = \"heavy\"").unwrap();
        load(Box::new(FsDisk(dir.clone())), Messages::default());
        with(|s| {
            assert!(s.broken.is_some());
            assert!(s.config.roles.is_empty());
            assert!(s.save_config().is_err());
        });
        assert!(
            std::fs::read_to_string(dir.join(CONFIG))
                .unwrap()
                .contains("heavy")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_player_who_left_is_read_again_when_asked() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("forget");
        load(Box::new(FsDisk(dir.clone())), Messages::default());
        let uuid = 0x1ef7_u128;
        with(|s| {
            s.user(uuid).name = "Alex".into();
            s.user(uuid).prefix = Some("x".into());
            s.save_user(uuid).unwrap();
            s.forget_user(uuid);
            assert_eq!(s.cached_users().count(), 0);
            assert_eq!(s.user(uuid).prefix.as_deref(), Some("x"), "read back from its file");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_player_file_that_does_not_parse_is_never_overwritten() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("broken-user");
        let uuid = 0x77_u128;
        let path = dir.join(format!("users/{}.json", uuid_string(uuid)));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{\"roles\": [").unwrap();
        load(Box::new(FsDisk(dir.clone())), Messages::default());
        with(|s| {
            assert!(s.user_broken(uuid).is_some());
            s.user(uuid).prefix = Some("x".into());
            assert!(s.save_user(uuid).is_err());
            // /perm reload reads the file again; the fixed one loads.
            std::fs::write(&path, "{\"roles\": []}").unwrap();
            s.reload(Messages::default()).unwrap();
            assert!(s.user_broken(uuid).is_none());
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"roles\": []}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_policy_that_did_not_load_fails_the_query_instead_of_answering() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let node = PermissionNode::new("smp.eco", PermissionValueType::Boolean);
        let everyone = NodeDefault::Level(mod_api::PermissionLevel::from_level(0));
        // A broken permissions.toml: the defaults and operator levels don't answer for it.
        let dir = scratch("broken-answer");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(CONFIG), "[roles.x]\nweight = \"heavy\"").unwrap();
        load(Box::new(FsDisk(dir.clone())), Messages::default());
        assert_eq!(
            answer(1, &node, &everyone, 4, 0),
            Err(PermissionError::HandlerFailed)
        );
        let _ = std::fs::remove_dir_all(&dir);
        // A player's broken file, which may hold the negation that takes `smp.eco` away.
        let dir = scratch("broken-user-answer");
        let uuid = 0x99_u128;
        let path = dir.join(format!("users/{}.json", uuid_string(uuid)));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{\"permissions\": [\"-smp.eco\"").unwrap();
        load(Box::new(FsDisk(dir.clone())), Messages::default());
        assert_eq!(
            answer(uuid, &node, &everyone, 0, 0),
            Err(PermissionError::HandlerFailed)
        );
        // Another player still answers.
        assert_eq!(
            answer(2, &node, &everyone, 0, 0),
            Ok(PermissionValue::Boolean(true))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_change_that_cannot_be_written_is_not_kept() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("unwritable");
        load(Box::new(FsDisk(dir.clone())), Messages::default());
        // The folder's place is taken by a file: nothing can be written in it.
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        std::fs::write(&dir, "").unwrap();
        with(|s| {
            let uuid = 0x55_u128;
            let mut user = s.user(uuid).clone();
            user.permissions.push(Grant::new("smp.eco", false, None));
            assert!(s.commit_user(uuid, user).is_err());
            assert!(s.user(uuid).permissions.is_empty(), "a restart would read nothing");
            let mut config = s.config.clone();
            config.roles.remove("owner");
            assert!(s.commit_config(config).is_err());
            assert!(s.config.roles.contains_key("owner"));
        });
        let _ = std::fs::remove_file(&dir);
    }

    #[test]
    fn timestamps_are_utc() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(timestamp(1_796_386_200), "2026-12-04T12:10:00Z");
    }
}
