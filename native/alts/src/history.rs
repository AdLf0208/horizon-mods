//! Who logged in from where, one file per player in `horizon-mod-data/alts/players/`.
//!
//! A JSON file per UUID rather than one file or SQLite: a login rewrites only that player's few
//! hundred bytes, `/alts purge` deletes one file, and the mod needs no bundled C library. All of
//! it is read at start and indexed by address in memory, which stays small because addresses past
//! their retention are removed.

use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet};
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Milliseconds since the Unix epoch.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// One spelling per address: an IPv4 address mapped into IPv6 is the IPv4 one. None for none.
pub fn normalize(address: &str) -> Option<String> {
    let address = address.trim();
    if address.is_empty() {
        return None;
    }
    Some(
        address
            .parse::<IpAddr>()
            .map_or_else(|_| address.to_owned(), |ip| ip.to_canonical().to_string()),
    )
}

/// Addresses are personal data: the folder is the server user's alone (0700), whatever the umask.
fn private_dir(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
            eprintln!("[alts] couldn't make {} private: {e}", dir.display());
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// A new file only the server user reads (0600).
fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// An address a player logged in from, first and last (milliseconds).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub address: String,
    pub first: i64,
    pub last: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// The name at the last login.
    pub name: String,
    pub addresses: Vec<Address>,
}

/// Another account that used some of a player's addresses; `shared` carries its own times.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sharing {
    pub uuid: u128,
    pub name: String,
    pub shared: Vec<Address>,
}

pub fn uuid_dashed(uuid: u128) -> String {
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

pub fn parse_uuid(text: &str) -> Option<u128> {
    let hex: String = text.chars().filter(|&c| c != '-').collect();
    (hex.len() == 32)
        .then(|| u128::from_str_radix(&hex, 16).ok())
        .flatten()
}

#[derive(Debug, Default)]
pub struct History {
    dir: PathBuf,
    accounts: HashMap<u128, Account>,
    by_address: HashMap<String, BTreeSet<u128>>,
    /// Players whose file didn't read: nothing is written over it.
    broken: HashSet<u128>,
    /// Most player files kept, 0 for no limit.
    max_accounts: usize,
}

impl History {
    /// Reads every player file in `dir`; a missing folder is an empty history.
    pub fn open(dir: &Path) -> Self {
        let mut history = Self {
            dir: dir.to_owned(),
            ..Self::default()
        };
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[alts] {}: {e}", dir.display());
                }
                return history;
            }
        };
        // Files written before the folder was made private become unreadable to others too.
        private_dir(dir);
        for path in entries.flatten().map(|e| e.path()) {
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let Some(uuid) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(parse_uuid)
            else {
                continue;
            };
            let read = std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|text| serde_json::from_str::<Account>(&text).map_err(|e| e.to_string()));
            match read {
                Ok(account) => {
                    for a in &account.addresses {
                        history
                            .by_address
                            .entry(a.address.clone())
                            .or_default()
                            .insert(uuid);
                    }
                    history.accounts.insert(uuid, account);
                }
                Err(e) => {
                    eprintln!("[alts] {}: {e}; it is left as it is", path.display());
                    history.broken.insert(uuid);
                }
            }
        }
        history
    }

    fn file(&self, uuid: u128) -> PathBuf {
        self.dir.join(format!("{}.json", uuid_dashed(uuid)))
    }

    /// Writes a player's file through a temporary one, or removes it once nothing is left.
    fn save(&self, uuid: u128) -> Result<(), String> {
        let path = self.file(uuid);
        let Some(account) = self.accounts.get(&uuid) else {
            return match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        };
        let text = serde_json::to_string(account).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        private_dir(&self.dir);
        let tmp = path.with_extension("json.tmp");
        // Flushed before the rename, so a crash leaves the old file or the whole new one.
        let mut file = private_file(&tmp).map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())?;
        drop(file);
        std::fs::rename(tmp, path).map_err(|e| e.to_string())
    }

    /// Sets the most player files kept, 0 for no limit.
    pub fn limit_accounts(&mut self, max: usize) {
        self.max_accounts = max;
    }

    /// The last time an account used any address.
    fn last_seen(account: &Account) -> i64 {
        account
            .addresses
            .iter()
            .map(|a| a.last)
            .max()
            .unwrap_or(i64::MIN)
    }

    /// Makes room for one more player file when the limit is reached: removes the least recently
    /// seen accounts (a hundredth of the limit at once, so a flood of new names doesn't scan every
    /// account on each login), and says so in the log.
    fn make_room(&mut self) {
        if self.max_accounts == 0 || self.accounts.len() < self.max_accounts {
            return;
        }
        let evict = (self.max_accounts / 100).max(1).min(self.accounts.len());
        let mut seen: Vec<(i64, u128)> = self
            .accounts
            .iter()
            .map(|(&uuid, a)| (Self::last_seen(a), uuid))
            .collect();
        seen.select_nth_unstable(evict - 1);
        let mut failed = 0;
        for &(_, uuid) in &seen[..evict] {
            if self.purge(uuid).is_err() {
                failed += 1;
            }
        }
        eprintln!(
            "[alts] {} player files reached max-accounts ({}): removed the {evict} least recently seen ({failed} failed)",
            seen.len(),
            self.max_accounts
        );
    }

    /// A login of `uuid` from `address`.
    pub fn record(
        &mut self,
        uuid: u128,
        name: &str,
        address: &str,
        now: i64,
    ) -> Result<(), String> {
        if self.broken.contains(&uuid) {
            return Err("their file didn't read".into());
        }
        if !self.accounts.contains_key(&uuid) {
            self.make_room();
        }
        let account = self.accounts.entry(uuid).or_default();
        account.name = name.to_owned();
        match account.addresses.iter_mut().find(|a| a.address == address) {
            Some(known) => known.last = now,
            None => account.addresses.push(Address {
                address: address.to_owned(),
                first: now,
                last: now,
            }),
        }
        self.by_address
            .entry(address.to_owned())
            .or_default()
            .insert(uuid);
        self.save(uuid)
    }

    fn forget_index(&mut self, uuid: u128, address: &str) {
        if let Some(users) = self.by_address.get_mut(address) {
            users.remove(&uuid);
            if users.is_empty() {
                self.by_address.remove(address);
            }
        }
    }

    /// Removes the addresses last used before `since`; how many.
    pub fn expire(&mut self, since: i64) -> Result<usize, String> {
        let mut gone = Vec::new();
        for (&uuid, account) in &mut self.accounts {
            account.addresses.retain(|a| {
                let keep = a.last >= since;
                if !keep {
                    gone.push((uuid, a.address.clone()));
                }
                keep
            });
        }
        let mut changed = BTreeSet::new();
        for (uuid, address) in &gone {
            self.forget_index(*uuid, address);
            changed.insert(*uuid);
        }
        let mut failed = None;
        for uuid in changed {
            if self.accounts[&uuid].addresses.is_empty() {
                self.accounts.remove(&uuid);
            }
            if let Err(e) = self.save(uuid) {
                failed = Some(e);
            }
        }
        failed.map_or(Ok(gone.len()), Err)
    }

    /// Removes everything about a player, an unreadable file too; how many addresses it held.
    pub fn purge(&mut self, uuid: u128) -> Result<usize, String> {
        let account = self.accounts.remove(&uuid).unwrap_or_default();
        for a in &account.addresses {
            self.forget_index(uuid, &a.address);
        }
        self.broken.remove(&uuid);
        self.save(uuid)?;
        Ok(account.addresses.len())
    }

    /// A player's name and the addresses used since `since`, newest first.
    pub fn account(&self, uuid: u128, since: i64) -> Option<Account> {
        let mut account = self.accounts.get(&uuid)?.clone();
        account.addresses.retain(|a| a.last >= since);
        account
            .addresses
            .sort_by(|a, b| b.last.cmp(&a.last).then(a.address.cmp(&b.address)));
        (!account.addresses.is_empty()).then_some(account)
    }

    /// The other accounts that used an address this player used, both since `since`, at most
    /// `limit` of them, the most recently seen first (0 for no limit). Direct sharing only: an
    /// alt's other addresses don't tie more accounts in. An address with thousands of accounts
    /// (a carrier or VPN) is scanned without copying them, and only the kept ones are built.
    pub fn sharing(&self, uuid: u128, since: i64, limit: usize) -> Vec<Sharing> {
        let Some(own) = self.account(uuid, since) else {
            return Vec::new();
        };
        let mine = |address: &str| own.addresses.iter().any(|o| o.address == address);
        let mut seen = HashSet::new();
        // Min-heap of the `limit` latest (last use of a shared address, account).
        let mut best: BinaryHeap<Reverse<(i64, Reverse<u128>)>> = BinaryHeap::new();
        let mut all = Vec::new();
        for address in &own.addresses {
            for &other in self.by_address.get(&address.address).into_iter().flatten() {
                if other == uuid || !seen.insert(other) {
                    continue;
                }
                let Some(account) = self.accounts.get(&other) else {
                    continue;
                };
                let Some(last) = account
                    .addresses
                    .iter()
                    .filter(|a| a.last >= since && mine(&a.address))
                    .map(|a| a.last)
                    .max()
                else {
                    continue;
                };
                if limit == 0 {
                    all.push((last, Reverse(other)));
                } else {
                    best.push(Reverse((last, Reverse(other))));
                    if best.len() > limit {
                        best.pop();
                    }
                }
            }
        }
        let mut picked: Vec<(i64, Reverse<u128>)> = if limit == 0 {
            all
        } else {
            best.into_iter().map(|Reverse(x)| x).collect()
        };
        picked.sort_unstable_by(|a, b| b.cmp(a));
        picked
            .into_iter()
            .filter_map(|(_, Reverse(other))| {
                let account = self.accounts.get(&other)?;
                let mut shared: Vec<Address> = account
                    .addresses
                    .iter()
                    .filter(|a| a.last >= since && mine(&a.address))
                    .cloned()
                    .collect();
                shared.sort_by(|a, b| b.last.cmp(&a.last).then(a.address.cmp(&b.address)));
                Some(Sharing {
                    uuid: other,
                    name: account.name.clone(),
                    shared,
                })
            })
            .collect()
    }

    /// Every player seen under `name`, in any case, the most recently seen first.
    pub fn find_names(&self, name: &str) -> Vec<(u128, String, i64)> {
        let mut found: Vec<_> = self
            .accounts
            .iter()
            .filter(|(_, a)| a.name.eq_ignore_ascii_case(name))
            .map(|(&uuid, a)| (uuid, a.name.clone(), Self::last_seen(a)))
            .collect();
        found.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
        found
    }

    /// The name a player was last seen under.
    pub fn name_of(&self, uuid: u128) -> Option<String> {
        self.accounts.get(&uuid).map(|a| a.name.clone())
    }

    /// The player last seen under `name`, in any case.
    pub fn find_name(&self, name: &str) -> Option<(u128, String)> {
        self.accounts
            .iter()
            .filter(|(_, a)| a.name.eq_ignore_ascii_case(name))
            .max_by_key(|(_, a)| a.addresses.iter().map(|a| a.last).max())
            .map(|(&uuid, a)| (uuid, a.name.clone()))
    }
}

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

    fn names(sharing: &[Sharing]) -> Vec<&str> {
        sharing.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn accounts_group_by_the_addresses_they_share_directly() {
        let dir = scratch("grouping");
        let mut history = History::open(&dir);
        // Anne and Ben share one address, Ben and Cleo another; Dan is alone.
        for (uuid, name, address) in [
            (1, "Anne", "198.51.100.1"),
            (2, "Ben", "198.51.100.1"),
            (2, "Ben", "198.51.100.2"),
            (3, "Cleo", "198.51.100.2"),
            (4, "Dan", "198.51.100.3"),
        ] {
            history.record(uuid, name, address, 1000).unwrap();
        }
        for history in [&history, &History::open(&dir)] {
            assert_eq!(names(&history.sharing(1, 0, 0)), ["Ben"]);
            assert_eq!(names(&history.sharing(2, 0, 0)), ["Anne", "Cleo"]);
            assert_eq!(names(&history.sharing(4, 0, 0)), [""; 0]);
        }
        let mapped = normalize("::ffff:198.51.100.1");
        assert_eq!(mapped.as_deref(), Some("198.51.100.1"));
    }

    #[test]
    fn addresses_past_their_retention_are_removed_from_disk() {
        let dir = scratch("retention");
        let mut history = History::open(&dir);
        history.record(1, "Anne", "198.51.100.1", 100).unwrap();
        history.record(1, "Anne", "198.51.100.2", 100).unwrap();
        history.record(1, "Anne", "198.51.100.2", 900).unwrap();
        history.record(2, "Ben", "198.51.100.1", 100).unwrap();
        // A lookup leaves them out before they are removed.
        assert_eq!(history.sharing(1, 500, 0), []);
        assert_eq!(history.expire(500), Ok(2));
        let history = History::open(&dir);
        let anne = history.account(1, i64::MIN).unwrap();
        assert_eq!(
            anne.addresses,
            [Address {
                address: "198.51.100.2".into(),
                first: 100,
                last: 900
            }]
        );
        assert_eq!(history.account(2, i64::MIN), None);
        assert!(!dir.join(format!("{}.json", uuid_dashed(2))).exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_and_files_are_the_server_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("private");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut history = History::open(&dir);
        history.record(1, "Anne", "198.51.100.1", 1000).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(format!("{}.json", uuid_dashed(1)))), 0o600);
    }

    #[test]
    fn a_crowded_address_lists_only_the_most_recent_accounts() {
        let dir = scratch("crowded");
        let mut history = History::open(&dir);
        for uuid in 1..=30u128 {
            history
                .record(uuid, &format!("P{uuid}"), "100.64.0.1", uuid as i64 * 10)
                .unwrap();
        }
        let found = history.sharing(1, 0, 3);
        assert_eq!(names(&found), ["P30", "P29", "P28"]);
        assert_eq!(history.sharing(1, 0, 0).len(), 29);
    }

    #[test]
    fn past_the_account_cap_the_least_recently_seen_files_go() {
        let dir = scratch("cap");
        let mut history = History::open(&dir);
        history.limit_accounts(200);
        for uuid in 1..=200u128 {
            history
                .record(uuid, "Bot", &format!("10.0.{uuid}.1"), uuid as i64)
                .unwrap();
        }
        history.record(500, "New", "10.1.0.1", 1000).unwrap();
        let after = History::open(&dir);
        // A hundredth of 200 is two: the two oldest made room.
        assert_eq!(after.account(1, i64::MIN), None);
        assert_eq!(after.account(2, i64::MIN), None);
        assert!(after.account(3, i64::MIN).is_some());
        assert!(after.account(500, i64::MIN).is_some());
        assert_eq!(after.find_names("bot").len(), 198);
    }
}
