//! Pre-death snapshots: the last [`MAX_SNAPSHOTS`] deaths of each player, kept newest-first in
//! `deaths/<uuid>.json`, written atomically per player so region threads never race.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::store;

/// Maximum number of death snapshots kept per player.
pub const MAX_SNAPSHOTS: usize = 10;

/// Unique suffix for temporary files so concurrent writes across threads never collide.
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// One pre-death snapshot of a player's inventory, XP and position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeathSnapshot {
    /// Stable monotonic per-player snapshot ID (`1`, `2`, ...), never shifted by later deaths.
    /// `0` only on legacy files written before IDs existed.
    #[serde(default)]
    pub id: u64,
    /// UTC epoch milliseconds when the player died.
    pub at: i64,
    /// Player UUID in canonical 8-4-4-4-12 lowercase hex.
    pub uuid: String,
    /// Player name at the time of death.
    pub name: String,
    /// Dimension key (e.g. `minecraft:overworld`, `minecraft:the_nether`).
    pub dimension: String,
    /// `[x, y, z]` coordinates at death.
    pub pos: [f64; 3],
    /// Death message translation key or cause when available (e.g. `death.attack.lava`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// Experience level before death.
    pub xp_level: i32,
    /// Progress toward the next level (`0.0..1.0`) before death.
    pub xp_progress: f32,
    /// Total experience points before death.
    #[serde(default)]
    pub xp_total: i32,
    /// Non-empty slots `(slot, network NBT hex)` for `0..36` main, `36..40` armour, `40` off hand.
    #[serde(default)]
    pub slots: Vec<(u32, String)>,
    /// Occupied slots at death whose stacks could not be encoded, so restore never mistakes them
    /// for empty slots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unencoded_slots: Vec<u32>,
    /// Staff member who last restored this snapshot (guards against accidental reuse without `force`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_by: Option<String>,
    /// UTC epoch milliseconds when this snapshot was last restored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_at: Option<i64>,
    /// Every restore of this snapshot, oldest first (capped at [`MAX_RESTORES`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restores: Vec<RestoreRecord>,
}

/// One restore of a death snapshot, kept so staff can see who already restored a player.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RestoreRecord {
    pub by: String,
    /// UTC epoch milliseconds.
    pub at: i64,
    pub force: bool,
}

/// Maximum restore records kept per snapshot.
pub const MAX_RESTORES: usize = 20;

impl DeathSnapshot {
    /// Restores of this snapshot, oldest first. Files written before the history existed only
    /// carry `restored_by`/`restored_at`, which stand in as a single entry.
    pub fn restore_history(&self) -> Vec<RestoreRecord> {
        if !self.restores.is_empty() {
            return self.restores.clone();
        }
        match (&self.restored_by, self.restored_at) {
            (Some(by), Some(at)) => vec![RestoreRecord {
                by: by.clone(),
                at,
                force: false,
            }],
            _ => Vec::new(),
        }
    }

    /// Number of non-empty item stacks saved in this snapshot.
    pub fn item_count(&self) -> usize {
        self.slots.len()
    }
}

#[derive(Default)]
struct DeathsInner {
    /// Monotonic purge generation per player so in-flight restores can honor a purge boundary.
    purge_gen: HashMap<u128, u64>,
    /// Highest snapshot ID issued per player during this run so IDs never collide after rollover.
    max_id: HashMap<u128, u64>,
}

/// Per-player death snapshot store under `<data_dir>/deaths/<uuid>.json`.
///
/// Cloning shares the internal mutex so all region threads serialize read-modify-write updates
/// without holding the global mod state lock during disk I/O.
#[derive(Clone)]
pub struct Deaths {
    dir: PathBuf,
    inner: Arc<Mutex<DeathsInner>>,
}

impl Deaths {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.join("deaths"),
            inner: Arc::new(Mutex::new(DeathsInner::default())),
        }
    }

    fn path(&self, uuid: u128) -> PathBuf {
        self.dir.join(format!("{}.json", store::uuid_string(uuid)))
    }

    /// Current purge generation for `uuid`. Incremented every time [`purge`](Self::purge) runs.
    pub fn purge_gen(&self, uuid: u128) -> u64 {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.purge_gen.get(&uuid).copied().unwrap_or(0)
    }

    /// Reads the player's saved snapshots (newest first). Empty when none are stored.
    pub fn list(&self, uuid: u128) -> Result<Vec<DeathSnapshot>, String> {
        let _guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        store::read_json(&self.path(uuid))
    }

    /// Resolves a snapshot by stable `id` (or the newest snapshot when `id` is `None`), together
    /// with the current purge generation observed under the same lock.
    ///
    /// For backwards compatibility with legacy files where all snapshots have `id == 0`, falls
    /// back to 1-based positional lookup.
    pub fn resolve(
        &self,
        uuid: u128,
        id: Option<u64>,
    ) -> Result<(Option<DeathSnapshot>, u64), String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let epoch = guard.purge_gen.get(&uuid).copied().unwrap_or(0);
        let snapshots: Vec<DeathSnapshot> = store::read_json(&self.path(uuid))?;
        let found = match id {
            None => snapshots.into_iter().next(),
            Some(0) => None,
            Some(target_id) => {
                if snapshots.iter().all(|s| s.id == 0) {
                    usize::try_from(target_id - 1)
                        .ok()
                        .and_then(|pos| snapshots.into_iter().nth(pos))
                } else {
                    snapshots.into_iter().find(|s| s.id == target_id)
                }
            }
        };
        Ok((found, epoch))
    }

    /// Returns the snapshot with stable `id`, or `None` when not found.
    #[cfg(test)]
    pub fn get(&self, uuid: u128, id: u64) -> Result<Option<DeathSnapshot>, String> {
        self.resolve(uuid, Some(id)).map(|(snap, _)| snap)
    }

    /// Assigns a stable monotonic ID, prepends `snapshot` as newest, prunes beyond
    /// [`MAX_SNAPSHOTS`], and writes atomically to `deaths/<uuid>.json`. Returns the assigned ID.
    pub fn record(&self, uuid: u128, mut snapshot: DeathSnapshot) -> Result<u64, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.path(uuid);
        let mut snapshots: Vec<DeathSnapshot> = store::read_json_or_salvage(&path, |_| Vec::new())?;
        let file_max = snapshots
            .iter()
            .map(|s| s.id)
            .max()
            .unwrap_or(0)
            .max(snapshots.len() as u64);
        let mem_max = guard.max_id.get(&uuid).copied().unwrap_or(0);
        let next_id = file_max.max(mem_max).saturating_add(1);
        snapshot.id = next_id;
        snapshots.insert(0, snapshot);
        snapshots.truncate(MAX_SNAPSHOTS);
        write_json_unique(&path, &snapshots)?;
        guard.max_id.insert(uuid, next_id);
        Ok(next_id)
    }

    /// Marks snapshot `id` as restored by `staff` at `at` (UTC ms) so future restores without
    /// `force` are refused.
    pub fn mark_restored(
        &self,
        uuid: u128,
        id: u64,
        staff: &str,
        at: i64,
        force: bool,
    ) -> Result<bool, String> {
        let _guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.path(uuid);
        let mut snapshots: Vec<DeathSnapshot> = store::read_json(&path)?;
        let Some(entry) = snapshots.iter_mut().find(|s| s.id == id) else {
            return Ok(false);
        };
        let mut history = entry.restore_history();
        history.push(RestoreRecord {
            by: staff.to_owned(),
            at,
            force,
        });
        if history.len() > MAX_RESTORES {
            history.remove(0);
        }
        entry.restores = history;
        entry.restored_by = Some(staff.to_owned());
        entry.restored_at = Some(at);
        write_json_unique(&path, &snapshots)?;
        Ok(true)
    }

    /// Removes all saved death snapshots, salvaged `.broken*` copies, and orphaned `.tmp` files
    /// for `uuid` (for `/staff purge`), advancing the purge generation so queued restores abort.
    pub fn purge(&self, uuid: u128) -> Result<usize, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let epoch = guard.purge_gen.entry(uuid).or_insert(0);
        *epoch = epoch.saturating_add(1);

        let uuid_str = store::uuid_string(uuid);
        let active_name = format!("{uuid_str}.json");
        let broken_prefix = format!("{uuid_str}.json.broken");
        let tmp_prefix = format!(".{uuid_str}.json.");
        let path = self.dir.join(&active_name);

        let mut count = 0usize;
        if path.exists() {
            count = store::read_json::<Vec<DeathSnapshot>>(&path)
                .map(|v| v.len())
                .unwrap_or(1);
            fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                let is_broken = name == broken_prefix
                    || name
                        .strip_prefix(&broken_prefix)
                        .is_some_and(|rest| rest.starts_with('.'));
                let is_tmp = name.starts_with(&tmp_prefix) && name.ends_with(".tmp");
                if is_broken || is_tmp {
                    let p = entry.path();
                    fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                    if is_broken {
                        count += 1;
                    }
                }
            }
        }
        Ok(count)
    }
}

/// Converts normalized `xp_progress` (`0.0..1.0`) and `xp_needed_for_next_level` into integer
/// points for `PlayerRef::set_experience_points`, kept strictly below a full bar.
pub fn progress_points(progress: f32, needed: i32) -> i32 {
    if needed <= 0 || !progress.is_finite() {
        return 0;
    }
    let clamped = progress.clamp(0.0, 1.0);
    let raw = (clamped * needed as f32).floor() as i32;
    raw.clamp(0, needed.saturating_sub(1))
}

/// Writes JSON atomically using a per-call unique temporary file so concurrent writers never
/// collide on `.tmp`.
fn write_json_unique<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    write_atomic_unique(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn write_atomic_unique(path: &Path, bytes: &[u8]) -> io::Result<()> {
    struct TempGuard(Option<PathBuf>);
    impl Drop for TempGuard {
        fn drop(&mut self) {
            if let Some(temp) = self.0.take() {
                let _ = fs::remove_file(temp);
            }
        }
    }

    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let mut file = File::create(&temp)?;
    let mut guard = TempGuard(Some(temp.clone()));
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temp, path)?;
    guard.0 = None;
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at: i64, level: i32, cause: Option<&str>) -> DeathSnapshot {
        DeathSnapshot {
            id: 0,
            at,
            uuid: store::uuid_string(42),
            name: "Alex".into(),
            dimension: "minecraft:the_nether".into(),
            pos: [12.5, 64.0, -30.25],
            cause: cause.map(str::to_owned),
            xp_level: level,
            xp_progress: 0.45,
            xp_total: 1200,
            slots: vec![
                (0, "0a0000".into()),
                (39, "0a0100".into()),
                (40, "0a0200".into()),
            ],
            unencoded_slots: Vec::new(),
            restored_by: None,
            restored_at: None,
            restores: Vec::new(),
        }
    }

    #[test]
    fn ring_buffer_caps_at_ten_and_preserves_stable_ids() {
        let dir = store::scratch("deaths-ring");
        let deaths = Deaths::new(&dir);

        for i in 1..=13i64 {
            let assigned = deaths
                .record(42, sample(i * 1000, i as i32, Some("death.attack.lava")))
                .unwrap();
            assert_eq!(assigned, i as u64);
        }

        let list = deaths.list(42).unwrap();
        assert_eq!(list.len(), MAX_SNAPSHOTS);
        // Newest is #13, oldest kept is #4; #1..=#3 were pruned.
        assert_eq!(list[0].id, 13);
        assert_eq!(list[0].at, 13_000);
        assert_eq!(list[0].xp_level, 13);
        assert_eq!(list[9].id, 4);
        assert_eq!(list[9].at, 4_000);
        assert_eq!(list[9].xp_level, 4);

        // Lookup by stable ID never shifts even after newer deaths are recorded.
        assert_eq!(deaths.get(42, 0).unwrap(), None);
        assert_eq!(deaths.get(42, 3).unwrap(), None);
        assert_eq!(deaths.get(42, 4).unwrap().unwrap().at, 4_000);
        assert_eq!(deaths.get(42, 13).unwrap().unwrap().at, 13_000);
        assert_eq!(deaths.get(42, 14).unwrap(), None);

        // Recording another death (#14) leaves #13 resolving to the exact same death.
        let id14 = deaths
            .record(42, sample(14_000, 14, Some("death.attack.fall")))
            .unwrap();
        assert_eq!(id14, 14);
        assert_eq!(deaths.get(42, 13).unwrap().unwrap().at, 13_000);
        assert_eq!(deaths.get(42, 14).unwrap().unwrap().at, 14_000);
        // Latest (None) resolves to #14.
        assert_eq!(deaths.resolve(42, None).unwrap().0.unwrap().id, 14);

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn snapshot_serialization_round_trips_all_fields() {
        let dir = store::scratch("deaths-roundtrip");
        let deaths = Deaths::new(&dir);
        let mut original = DeathSnapshot {
            id: 0,
            at: 1_765_850_000_123,
            uuid: store::uuid_string(99),
            name: "Steve".into(),
            dimension: "minecraft:the_end".into(),
            pos: [-123.75, -64.5, 456.125],
            cause: Some("death.attack.outOfWorld".into()),
            xp_level: 37,
            xp_progress: 0.75,
            xp_total: 2450,
            slots: vec![
                (
                    0,
                    "0a080002696400186d696e6563726166743a6469616d6f6e645f73776f726400".into(),
                ),
                (36, "0a00".into()),
                (37, "0a00".into()),
                (38, "0a00".into()),
                (39, "0a00".into()),
                (40, "0a00".into()),
            ],
            unencoded_slots: vec![5],
            restored_by: None,
            restored_at: None,
            restores: Vec::new(),
        };
        let assigned = deaths.record(99, original.clone()).unwrap();
        original.id = assigned;

        // Reload via a fresh Deaths handle to verify disk persistence.
        let reloaded = Deaths::new(&dir).get(99, assigned).unwrap().unwrap();
        assert_eq!(reloaded, original);
        assert_eq!(reloaded.item_count(), 6);

        assert!(
            deaths
                .mark_restored(99, assigned, "Admin", 1_765_850_010_000, false)
                .unwrap()
        );
        assert!(
            deaths
                .mark_restored(99, assigned, "Mod", 1_765_850_020_000, true)
                .unwrap()
        );
        let marked = Deaths::new(&dir).get(99, assigned).unwrap().unwrap();
        assert_eq!(marked.restored_by.as_deref(), Some("Mod"));
        assert_eq!(
            marked.restore_history(),
            vec![
                RestoreRecord {
                    by: "Admin".into(),
                    at: 1_765_850_010_000,
                    force: false
                },
                RestoreRecord {
                    by: "Mod".into(),
                    at: 1_765_850_020_000,
                    force: true
                },
            ]
        );

        let removed = deaths.purge(99).unwrap();
        assert_eq!(removed, 1);
        assert!(deaths.list(99).unwrap().is_empty());
        assert_eq!(deaths.purge(99).unwrap(), 0);

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_atomic_write_cleans_up_temp_file() {
        let dir = store::scratch("deaths-tmp-cleanup");
        // Make the destination a directory so `fs::rename(&temp, &dest)` fails.
        let dest = dir.join("blocked.json");
        fs::create_dir_all(&dest).unwrap();

        let err = write_atomic_unique(&dest, b"[]\n");
        assert!(err.is_err());

        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_str().is_some_and(|n| n.ends_with(".tmp")))
            .collect();
        assert!(
            leftovers.is_empty(),
            "expected no orphan .tmp files, found: {leftovers:?}"
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn purge_removes_salvaged_broken_copies_and_advances_generation() {
        let dir = store::scratch("deaths-purge-broken");
        let deaths = Deaths::new(&dir);
        let uuid = 77u128;
        let uuid_str = store::uuid_string(uuid);
        let deaths_dir = dir.join("deaths");
        fs::create_dir_all(&deaths_dir).unwrap();

        // Corrupt the active file so `record` salvages it into `.broken`.
        fs::write(deaths_dir.join(format!("{uuid_str}.json")), b"{corrupt").unwrap();
        let before_gen = deaths.purge_gen(uuid);
        deaths.record(uuid, sample(1000, 5, None)).unwrap();
        assert!(deaths_dir.join(format!("{uuid_str}.json.broken")).exists());

        // Also drop a numbered `.broken.2` and an orphan `.tmp` for this UUID, plus another player's file.
        fs::write(deaths_dir.join(format!("{uuid_str}.json.broken.2")), b"old").unwrap();
        fs::write(
            deaths_dir.join(format!(".{uuid_str}.json.123.0.tmp")),
            b"tmp",
        )
        .unwrap();
        deaths.record(88, sample(2000, 9, None)).unwrap();

        let removed = deaths.purge(uuid).unwrap();
        assert_eq!(removed, 3); // 1 active snapshot + 2 broken copies
        assert_eq!(deaths.purge_gen(uuid), before_gen + 1);
        assert!(!deaths_dir.join(format!("{uuid_str}.json")).exists());
        assert!(!deaths_dir.join(format!("{uuid_str}.json.broken")).exists());
        assert!(
            !deaths_dir
                .join(format!("{uuid_str}.json.broken.2"))
                .exists()
        );
        assert!(
            !deaths_dir
                .join(format!(".{uuid_str}.json.123.0.tmp"))
                .exists()
        );
        // Other player's history is untouched.
        assert_eq!(deaths.list(88).unwrap().len(), 1);

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn concurrent_region_writes_do_not_corrupt_or_lose_files() {
        let dir = store::scratch("deaths-concurrent");
        let deaths = Deaths::new(&dir);
        let mut handles = Vec::new();
        for t in 0..4u128 {
            let store = deaths.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..6i64 {
                    // Half write to a shared player UUID, half to per-thread UUIDs.
                    store
                        .record(1, sample(t as i64 * 100 + i, i as i32, None))
                        .unwrap();
                    store
                        .record(100 + t, sample(i, i as i32, Some("death.attack.fall")))
                        .unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(deaths.list(1).unwrap().len(), MAX_SNAPSHOTS);
        for t in 0..4u128 {
            assert_eq!(deaths.list(100 + t).unwrap().len(), 6);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn progress_points_clamps_to_valid_range() {
        assert_eq!(progress_points(0.0, 17), 0);
        assert_eq!(progress_points(0.5, 10), 5);
        assert_eq!(progress_points(0.999, 10), 9);
        assert_eq!(progress_points(1.0, 10), 9);
        assert_eq!(progress_points(-0.5, 10), 0);
        assert_eq!(progress_points(f32::NAN, 10), 0);
        assert_eq!(progress_points(0.5, 0), 0);
        assert_eq!(progress_points(0.5, 1), 0);
    }
}
