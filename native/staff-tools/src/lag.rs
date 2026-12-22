//! Fast staff lag diagnostics: `/hotchunks [filter]` and `/staff lag ...`.
//!
//! Combines instant entity & block-entity chunk bucketing with Horizon's timed chunk/mob/mod
//! profiler (`ProfileLevel::Chunks`), strictly bounded per tick and double-gated behind
//! `staff-tools.lag` (op level 3 by default).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use mod_api::text::TextClick;
use mod_api::{
    CommandSource, EntityRef, LevelRef, MobCategory, PermissionError, PermissionValue,
    ProfileHandle, ProfileLevel, ProfileRefusal, ProfileReport, ProfileScope, ServerHost, Text,
};

use crate::lastpos;
use crate::perm;
use crate::state::{self, Actor, message, plain, record, tell};

/// Hard per-dimension cap on entities visited in one scan so a catastrophic lag bomb stays bounded.
pub const MAX_ENTITIES_PER_DIM: usize = 50_000;
/// Hard cap on 8x8 chunk super-tiles queried for block entities in one scan (256 * 64 = 16,384 chunks).
pub const MAX_BE_TILES: usize = 256;
/// Number of ranked hot chunks shown by `/hotchunks`.
pub const TOP_CHUNKS: usize = 8;
/// Number of hot profiled chunks shown by `/staff lag report`.
pub const TOP_PROFILE_CHUNKS: usize = 5;
/// Default duration for `/staff lag profile` when seconds are omitted.
pub const DEFAULT_PROFILE_SECONDS: u32 = 5;
/// Maximum duration allowed for `/staff lag profile`.
pub const MAX_PROFILE_SECONDS: u32 = 60;
const TICKS_PER_SECOND: u32 = 20;

/// Zero-overhead fast paths for `level_tick_post` and `server_tick` when idle.
static SCAN_PENDING: AtomicBool = AtomicBool::new(false);
static PROFILE_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Set once we observe more `level_tick_post` passes per global tick than dimensions exist
/// (i.e. `[regions] enabled = true`), so `/hotchunks` collects and merges every region's chunks.
static MULTI_REGION: AtomicBool = AtomicBool::new(false);
static LEVEL_TICKS_THIS_TICK: AtomicU32 = AtomicU32::new(0);

pub fn reset_atomics() {
    SCAN_PENDING.store(false, Ordering::Relaxed);
    PROFILE_ACTIVE.store(false, Ordering::Relaxed);
    MULTI_REGION.store(false, Ordering::Relaxed);
    LEVEL_TICKS_THIS_TICK.store(0, Ordering::Relaxed);
}

/// What `/hotchunks` ranks chunks by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkFilter {
    All,
    Items,
    Xp,
    Mobs,
    Passive,
    Hostile,
    Vehicles,
    Blocks,
    Hoppers,
}

impl ChunkFilter {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" | "entities" | "ent" => Some(Self::All),
            "items" | "item" | "drops" => Some(Self::Items),
            "xp" | "orbs" | "exp" => Some(Self::Xp),
            "mobs" | "mob" => Some(Self::Mobs),
            "passive" | "animals" | "animal" => Some(Self::Passive),
            "hostile" | "hostiles" | "monsters" | "monster" => Some(Self::Hostile),
            "vehicles" | "vehicle" | "carts" | "minecarts" | "boats" => Some(Self::Vehicles),
            "blocks" | "blockentities" | "be" | "tiles" | "tileentities" => Some(Self::Blocks),
            "hoppers" | "hopper" => Some(Self::Hoppers),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "all entities",
            Self::Items => "items",
            Self::Xp => "xp orbs",
            Self::Mobs => "mobs",
            Self::Passive => "passive mobs",
            Self::Hostile => "hostile mobs",
            Self::Vehicles => "vehicles",
            Self::Blocks => "block entities",
            Self::Hoppers => "hoppers",
        }
    }

    pub fn is_block_entities(self) -> bool {
        matches!(self, Self::Blocks | Self::Hoppers)
    }
}

/// Broad lag category for an entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityBucket {
    Player,
    Item,
    XpOrb,
    Passive,
    Hostile,
    Vehicle,
    Other,
}

impl EntityBucket {
    fn sample_slot(self) -> Option<usize> {
        match self {
            Self::Player => None,
            Self::Item => Some(0),
            Self::XpOrb => Some(1),
            Self::Passive => Some(2),
            Self::Hostile => Some(3),
            Self::Vehicle => Some(4),
            Self::Other => Some(5),
        }
    }
}

/// Classifies an entity id + engine metadata into a lag bucket.
pub fn classify_entity(
    kind: &str,
    category: Option<MobCategory>,
    is_enemy: bool,
    is_animal: bool,
) -> EntityBucket {
    let bare = short_id(kind);
    if bare == "player" {
        return EntityBucket::Player;
    }
    if bare == "item" {
        return EntityBucket::Item;
    }
    if bare == "experience_orb" {
        return EntityBucket::XpOrb;
    }
    if is_vehicle_kind(bare) {
        return EntityBucket::Vehicle;
    }
    // Check hostile before animal so hoglins count as hostile.
    if is_enemy || matches!(category, Some(MobCategory::Monster)) {
        return EntityBucket::Hostile;
    }
    if is_animal
        || matches!(
            category,
            Some(
                MobCategory::Creature
                    | MobCategory::Ambient
                    | MobCategory::Axolotls
                    | MobCategory::UndergroundWaterCreature
                    | MobCategory::WaterCreature
                    | MobCategory::WaterAmbient
            )
        )
        || matches!(
            bare,
            "villager" | "wandering_trader" | "iron_golem" | "snow_golem" | "allay"
        )
    {
        return EntityBucket::Passive;
    }
    EntityBucket::Other
}

fn is_vehicle_kind(bare: &str) -> bool {
    bare == "minecart"
        || bare.ends_with("_minecart")
        || bare == "boat"
        || bare == "chest_boat"
        || bare.ends_with("_boat")
        || bare.ends_with("_raft")
}

/// Trims the default `minecraft:` namespace for compact display.
pub fn short_id(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// Converts world `(x, z)` coordinates to chunk coordinates using Euclidean division.
pub fn block_to_chunk(x: f64, z: f64) -> Option<(i32, i32)> {
    if !x.is_finite() || !z.is_finite() {
        return None;
    }
    let bx = x.floor() as i64;
    let bz = z.floor() as i64;
    let cx = i32::try_from(bx.div_euclid(16)).ok()?;
    let cz = i32::try_from(bz.div_euclid(16)).ok()?;
    Some((cx, cz))
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChunkKey {
    pub dimension: String,
    pub cx: i32,
    pub cz: i32,
}

impl ChunkKey {
    pub fn new(dimension: impl Into<String>, cx: i32, cz: i32) -> Self {
        Self {
            dimension: dimension.into(),
            cx,
            cz,
        }
    }
}

/// Entity counts and teleport sample coordinates for a single chunk.
#[derive(Clone, Debug, Default)]
pub struct EntityChunkStats {
    pub total: u32,
    pub items: u32,
    pub xp: u32,
    pub passive: u32,
    pub hostile: u32,
    pub vehicles: u32,
    pub other: u32,
    pub by_type: HashMap<String, u32>,
    pub sample_pos: Option<[f64; 3]>,
    sample_by_bucket: [Option<[f64; 3]>; 6],
}

impl EntityChunkStats {
    pub fn record(&mut self, kind: &str, bucket: EntityBucket, pos: [f64; 3]) {
        if bucket == EntityBucket::Player {
            return;
        }
        self.total = self.total.saturating_add(1);
        match bucket {
            EntityBucket::Player => {}
            EntityBucket::Item => self.items = self.items.saturating_add(1),
            EntityBucket::XpOrb => self.xp = self.xp.saturating_add(1),
            EntityBucket::Passive => self.passive = self.passive.saturating_add(1),
            EntityBucket::Hostile => self.hostile = self.hostile.saturating_add(1),
            EntityBucket::Vehicle => self.vehicles = self.vehicles.saturating_add(1),
            EntityBucket::Other => self.other = self.other.saturating_add(1),
        }
        let name = short_id(kind);
        if let Some(count) = self.by_type.get_mut(name) {
            *count = count.saturating_add(1);
        } else {
            self.by_type.insert(name.to_owned(), 1);
        }
        if self.sample_pos.is_none() {
            self.sample_pos = Some(pos);
        }
        if let Some(slot) = bucket.sample_slot()
            && self.sample_by_bucket[slot].is_none()
        {
            self.sample_by_bucket[slot] = Some(pos);
        }
    }

    pub fn mobs(&self) -> u32 {
        self.passive.saturating_add(self.hostile)
    }

    pub fn score(&self, filter: ChunkFilter) -> u32 {
        match filter {
            ChunkFilter::All => self.total,
            ChunkFilter::Items => self.items,
            ChunkFilter::Xp => self.xp,
            ChunkFilter::Mobs => self.mobs(),
            ChunkFilter::Passive => self.passive,
            ChunkFilter::Hostile => self.hostile,
            ChunkFilter::Vehicles => self.vehicles,
            ChunkFilter::Blocks | ChunkFilter::Hoppers => 0,
        }
    }

    pub fn teleport_pos(&self, key: &ChunkKey, filter: ChunkFilter) -> [f64; 3] {
        let preferred = match filter {
            ChunkFilter::Items => self.sample_by_bucket[0],
            ChunkFilter::Xp => self.sample_by_bucket[1],
            ChunkFilter::Passive => self.sample_by_bucket[2],
            ChunkFilter::Hostile => self.sample_by_bucket[3],
            ChunkFilter::Mobs => self.sample_by_bucket[2].or(self.sample_by_bucket[3]),
            ChunkFilter::Vehicles => self.sample_by_bucket[4],
            ChunkFilter::All | ChunkFilter::Blocks | ChunkFilter::Hoppers => self.sample_pos,
        };
        preferred.or(self.sample_pos).unwrap_or([
            f64::from(key.cx * 16 + 8),
            64.0,
            f64::from(key.cz * 16 + 8),
        ])
    }

    pub fn metric_text(&self, filter: ChunkFilter) -> String {
        let count = self.score(filter);
        match filter {
            ChunkFilter::All => format!("{count} ent"),
            ChunkFilter::Items => format!("{count} items"),
            ChunkFilter::Xp => format!("{count} xp"),
            ChunkFilter::Mobs => format!("{count} mobs"),
            ChunkFilter::Passive => format!("{count} passive"),
            ChunkFilter::Hostile => format!("{count} hostile"),
            ChunkFilter::Vehicles => format!("{count} veh"),
            ChunkFilter::Blocks | ChunkFilter::Hoppers => format!("{count}"),
        }
    }

    pub fn top_types(&self, limit: usize) -> Vec<(String, u32)> {
        top_counts(&self.by_type, limit)
    }

    pub fn detail_text(&self, filter: ChunkFilter) -> String {
        let mut parts = Vec::new();
        if filter == ChunkFilter::All {
            if self.items > 0 {
                parts.push(format!("{} items", self.items));
            }
            if self.xp > 0 {
                parts.push(format!("{} xp", self.xp));
            }
            if self.passive > 0 {
                parts.push(format!("{} passive", self.passive));
            }
            if self.hostile > 0 {
                parts.push(format!("{} hostile", self.hostile));
            }
            if self.vehicles > 0 {
                parts.push(format!("{} veh", self.vehicles));
            }
            if self.other > 0 {
                parts.push(format!("{} other", self.other));
            }
        } else {
            parts.push(format!("{} total", self.total));
        }
        let top = self.top_types(2);
        if !top.is_empty() {
            let formatted: Vec<String> =
                top.into_iter().map(|(k, c)| format!("{c}x {k}")).collect();
            parts.push(format!("top: {}", formatted.join(", ")));
        }
        parts.join("; ")
    }
}

/// Block entity counts and teleport sample coordinates for a single chunk.
#[derive(Clone, Debug, Default)]
pub struct BlockChunkStats {
    pub total: u32,
    pub hoppers: u32,
    pub ticking: u32,
    pub by_type: HashMap<String, u32>,
    pub sample_pos: Option<[i32; 3]>,
    pub hopper_pos: Option<[i32; 3]>,
}

impl BlockChunkStats {
    pub fn record(&mut self, id: &str, pos: [i32; 3]) {
        self.total = self.total.saturating_add(1);
        let name = short_id(id);
        if name == "hopper" {
            self.hoppers = self.hoppers.saturating_add(1);
            if self.hopper_pos.is_none() {
                self.hopper_pos = Some(pos);
            }
        }
        if is_ticking_block_entity(name) {
            self.ticking = self.ticking.saturating_add(1);
        }
        if let Some(count) = self.by_type.get_mut(name) {
            *count = count.saturating_add(1);
        } else {
            self.by_type.insert(name.to_owned(), 1);
        }
        if self.sample_pos.is_none() {
            self.sample_pos = Some(pos);
        }
    }

    pub fn score(&self, filter: ChunkFilter) -> u32 {
        match filter {
            ChunkFilter::Hoppers => self.hoppers,
            ChunkFilter::Blocks => self.total,
            _ => 0,
        }
    }

    pub fn teleport_pos(&self, key: &ChunkKey, filter: ChunkFilter) -> [f64; 3] {
        let chosen = match filter {
            ChunkFilter::Hoppers => self.hopper_pos.or(self.sample_pos),
            _ => self.sample_pos,
        };
        match chosen {
            Some([x, y, z]) => [f64::from(x) + 0.5, f64::from(y) + 1.0, f64::from(z) + 0.5],
            None => [f64::from(key.cx * 16 + 8), 64.0, f64::from(key.cz * 16 + 8)],
        }
    }

    pub fn metric_text(&self, filter: ChunkFilter) -> String {
        match filter {
            ChunkFilter::Hoppers => format!("{} hoppers", self.hoppers),
            _ => format!("{} BE", self.total),
        }
    }

    pub fn detail_text(&self, filter: ChunkFilter) -> String {
        let mut parts = Vec::new();
        if filter == ChunkFilter::Hoppers {
            parts.push(format!("{} total BE", self.total));
        } else if self.hoppers > 0 {
            parts.push(format!("{} hoppers", self.hoppers));
        }
        if self.ticking > 0 && filter != ChunkFilter::Hoppers {
            parts.push(format!("{} ticking", self.ticking));
        }
        let top = top_counts(&self.by_type, 2);
        if !top.is_empty() {
            let formatted: Vec<String> =
                top.into_iter().map(|(k, c)| format!("{c}x {k}")).collect();
            parts.push(format!("top: {}", formatted.join(", ")));
        }
        parts.join("; ")
    }
}

fn is_ticking_block_entity(bare: &str) -> bool {
    matches!(
        bare,
        "hopper"
            | "furnace"
            | "blast_furnace"
            | "smoker"
            | "brewing_stand"
            | "mob_spawner"
            | "trial_spawner"
            | "beacon"
            | "conduit"
            | "crafter"
            | "piston"
            | "sculk_catalyst"
            | "sculk_sensor"
            | "calibrated_sculk_sensor"
            | "sculk_shrieker"
            | "campfire"
            | "soul_campfire"
            | "beehive"
            | "bee_nest"
            | "chiseled_bookshelf"
            | "vault"
            | "end_gateway"
    )
}

fn top_counts(counts: &HashMap<String, u32>, limit: usize) -> Vec<(String, u32)> {
    let mut pairs: Vec<(String, u32)> = counts.iter().map(|(k, &v)| (k.clone(), v)).collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    pairs.truncate(limit);
    pairs
}

/// Online player location snapshot for nearest-player attribution.
#[derive(Clone, Debug)]
pub struct PlayerLoc {
    pub name: String,
    pub dimension: String,
    pub pos: [f64; 3],
}

/// Closest player in the same dimension and rounded distance in blocks.
pub fn nearest_player(
    players: &[PlayerLoc],
    dimension: &str,
    pos: [f64; 3],
) -> Option<(String, u32)> {
    let mut best: Option<(&str, f64)> = None;
    for p in players {
        if p.dimension != dimension {
            continue;
        }
        let dx = p.pos[0] - pos[0];
        let dy = p.pos[1] - pos[1];
        let dz = p.pos[2] - pos[2];
        let dist_sq = dx * dx + dy * dy + dz * dz;
        if !dist_sq.is_finite() {
            continue;
        }
        if best.is_none_or(|(name, best_sq)| {
            dist_sq < best_sq || (dist_sq == best_sq && p.name.as_str() < name)
        }) {
            best = Some((p.name.as_str(), dist_sq));
        }
    }
    best.map(|(name, dist_sq)| (name.to_owned(), dist_sq.sqrt().round() as u32))
}

pub fn format_near(near: Option<(String, u32)>) -> String {
    match near {
        Some((name, dist)) => format!("near {name} ({dist}m)"),
        None => "no player in dim".to_owned(),
    }
}

/// TPS and tick-time percentiles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TickSummary {
    pub tps: f64,
    pub avg_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

impl TickSummary {
    pub fn from_host(rate: f32, mspt: f64, tick_times_ns: &[u64]) -> Self {
        let mut samples: Vec<u64> = tick_times_ns.iter().copied().filter(|&ns| ns > 0).collect();
        samples.sort_unstable();
        let (p95_ms, max_ms, sample_avg) = if samples.is_empty() {
            (mspt.max(0.0), mspt.max(0.0), mspt.max(0.0))
        } else {
            let p95_idx = ((samples.len() - 1) * 95) / 100;
            let p95 = samples[p95_idx] as f64 / 1_000_000.0;
            let max = *samples.last().unwrap_or(&0) as f64 / 1_000_000.0;
            let sum: u128 = samples.iter().map(|&v| u128::from(v)).sum();
            let avg = (sum as f64 / samples.len() as f64) / 1_000_000.0;
            (p95, max, avg)
        };
        let avg_ms = if mspt > 0.0 && mspt.is_finite() {
            mspt
        } else {
            sample_avg
        };
        let rate_f = if rate.is_finite() && rate > 0.0 {
            f64::from(rate)
        } else {
            20.0
        };
        let tps = if avg_ms <= 0.0 {
            rate_f
        } else {
            rate_f.min(1000.0 / avg_ms.max(0.001))
        };
        Self {
            tps,
            avg_ms,
            p95_ms,
            max_ms,
        }
    }
}

/// Ranks entity chunks descending by filter score, breaking ties by total entities then chunk key.
pub fn rank_entity_chunks(
    chunks: &HashMap<ChunkKey, EntityChunkStats>,
    filter: ChunkFilter,
    limit: usize,
) -> Vec<(ChunkKey, EntityChunkStats)> {
    let mut ranked: Vec<(ChunkKey, EntityChunkStats)> = chunks
        .iter()
        .filter(|(_, stats)| stats.score(filter) > 0)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    ranked.sort_by(|(ka, sa), (kb, sb)| {
        sb.score(filter)
            .cmp(&sa.score(filter))
            .then_with(|| sb.total.cmp(&sa.total))
            .then_with(|| ka.cmp(kb))
    });
    ranked.truncate(limit);
    ranked
}

/// Ranks block-entity chunks descending by filter score, breaking ties by hoppers, total, then key.
pub fn rank_block_chunks(
    chunks: &HashMap<ChunkKey, BlockChunkStats>,
    filter: ChunkFilter,
    limit: usize,
) -> Vec<(ChunkKey, BlockChunkStats)> {
    let mut ranked: Vec<(ChunkKey, BlockChunkStats)> = chunks
        .iter()
        .filter(|(_, stats)| stats.score(filter) > 0)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    ranked.sort_by(|(ka, sa), (kb, sb)| {
        sb.score(filter)
            .cmp(&sa.score(filter))
            .then_with(|| sb.hoppers.cmp(&sa.hoppers))
            .then_with(|| sb.total.cmp(&sa.total))
            .then_with(|| ka.cmp(kb))
    });
    ranked.truncate(limit);
    ranked
}

/// Groups loaded chunks into unique 8x8 chunk super-tiles, bounded to `max_tiles` and prioritized
/// by proximity to players in that dimension. Returns `(tiles, truncated)`.
pub fn plan_be_tiles(
    loaded_chunks: &[[i32; 2]],
    players_in_dim: &[[f64; 3]],
    max_tiles: usize,
) -> (Vec<(i32, i32)>, bool) {
    let mut unique = HashSet::new();
    for &[cx, cz] in loaded_chunks {
        unique.insert((cx.div_euclid(8), cz.div_euclid(8)));
    }
    let mut tiles: Vec<(i32, i32)> = unique.into_iter().collect();
    if tiles.len() <= max_tiles {
        tiles.sort_unstable();
        return (tiles, false);
    }
    tiles.sort_by(|&(ax, az), &(bx, bz)| {
        let da = tile_dist_sq(ax, az, players_in_dim);
        let db = tile_dist_sq(bx, bz, players_in_dim);
        da.total_cmp(&db).then_with(|| (ax, az).cmp(&(bx, bz)))
    });
    tiles.truncate(max_tiles);
    (tiles, true)
}

fn tile_dist_sq(tx: i32, tz: i32, players: &[[f64; 3]]) -> f64 {
    if players.is_empty() {
        return f64::from(tx) * f64::from(tx) + f64::from(tz) * f64::from(tz);
    }
    let cx = f64::from(tx) * 128.0 + 64.0;
    let cz = f64::from(tz) * 128.0 + 64.0;
    players
        .iter()
        .map(|p| {
            let dx = p[0] - cx;
            let dz = p[2] - cz;
            dx * dx + dz * dz
        })
        .fold(f64::INFINITY, f64::min)
}

/// A rendered line ready for either in-game chat (clickable `Text`) or console output (`plain`).
#[derive(Clone, Debug)]
pub struct LagLine {
    pub text: Text,
    pub plain: String,
}

impl LagLine {
    fn from_key(key: &str, args: &[(&str, &str)]) -> Self {
        Self {
            text: message(key, args),
            plain: plain(key, args),
        }
    }

    fn clickable(key: &str, args: &[(&str, &str)], tp_cmd: String) -> Self {
        let mut t = message(key, args);
        t.style.click = Some(TextClick::RunCommand(tp_cmd));
        Self {
            text: t,
            plain: plain(key, args),
        }
    }
}

/// Validates `/staff lag profile [seconds]` duration and converts it to ticks.
pub fn validate_profile_seconds(seconds: Option<i32>) -> Result<(u32, u32), ()> {
    let secs = match seconds {
        None => DEFAULT_PROFILE_SECONDS,
        Some(s) if s >= 1 && (s as u32) <= MAX_PROFILE_SECONDS => s as u32,
        Some(_) => return Err(()),
    };
    Ok((secs, secs * TICKS_PER_SECOND))
}

/// Defense-in-depth authorization check enforced in every lag command handler body.
pub fn authorized(host: &mut dyn ServerHost, source: &CommandSource) -> bool {
    let required = perm::level(perm::LAG);
    match source {
        CommandSource::Player { player, permission } => {
            match host.permission_query(&perm::node(perm::LAG), player.uuid(), &[]) {
                Ok(PermissionValue::Boolean(granted)) => granted,
                Err(PermissionError::NotInitialized | PermissionError::Unregistered) => {
                    host.operator_level(player.uuid()).unwrap_or(0) >= required
                        && permission.level() >= required
                }
                _ => false,
            }
        }
        _ => source.permission().level() >= required,
    }
}

/// State held on `State` for deferred multi-dimension scans and active/recent profiler sessions.
#[derive(Default)]
pub struct LagState {
    pending_scan: Option<PendingScan>,
    profiler: Option<TrackedProfile>,
}

enum ScanData {
    Entities {
        buckets: HashMap<ChunkKey, EntityChunkStats>,
        totals: EntityTotals,
        seen_entity_chunks: HashSet<ChunkKey>,
    },
    BlockEntities {
        buckets: HashMap<ChunkKey, BlockChunkStats>,
        total_be: u64,
        total_hoppers: u64,
        tile_budget: usize,
        seen_be_chunks: HashSet<ChunkKey>,
    },
}

struct PendingScan {
    requester_uuid: Option<u128>,
    filter: ChunkFilter,
    health: TickSummary,
    seen_loaded_chunks: HashSet<ChunkKey>,
    data: ScanData,
    truncated: bool,
    pending_dims: BTreeMap<String, bool>,
    multi_region: bool,
    ticks_waited: u8,
}

#[derive(Clone, Copy, Default)]
struct EntityTotals {
    total: u64,
    items: u64,
    mobs: u64,
    vehicles: u64,
}

impl EntityTotals {
    fn add(&mut self, bucket: EntityBucket) {
        if bucket == EntityBucket::Player {
            return;
        }
        self.total += 1;
        match bucket {
            EntityBucket::Item => self.items += 1,
            EntityBucket::Passive | EntityBucket::Hostile => self.mobs += 1,
            EntityBucket::Vehicle => self.vehicles += 1,
            EntityBucket::Player | EntityBucket::XpOrb | EntityBucket::Other => {}
        }
    }

    fn summary(self, truncated: bool, skipped_dims: usize) -> String {
        let mut s = format!(
            "{} ent ({} items, {} mobs, {} veh)",
            self.total, self.items, self.mobs, self.vehicles
        );
        if truncated {
            s.push_str(" [capped]");
        }
        if skipped_dims > 0 {
            s.push_str(&format!(" [{skipped_dims} idle dim]"));
        }
        s
    }
}

struct TrackedProfile {
    handle: ProfileHandle,
    requested_ticks: u32,
    requester_uuid: Option<u128>,
    announce_on_finish: bool,
}

/// Snapshot online players, hiding vanished staff from viewers without `staff-tools.vanish.see`.
fn snapshot_players(host: &mut dyn ServerHost, viewer: Option<u128>) -> Vec<PlayerLoc> {
    let can_see_vanished = viewer.is_none_or(|u| perm::has(host, u, perm::VANISH_SEE));
    let online: Vec<_> = host.players().server_players();
    let hidden: HashSet<u128> = if can_see_vanished {
        HashSet::new()
    } else {
        let uuids: Vec<u128> = online.iter().map(|p| p.uuid()).collect();
        state::with(|s| {
            uuids
                .into_iter()
                .filter(|&u| viewer != Some(u) && s.vanished(u))
                .collect()
        })
        .unwrap_or_default()
    };
    let mut out = Vec::with_capacity(online.len());
    for p in online {
        let uuid = p.uuid();
        if hidden.contains(&uuid) {
            continue;
        }
        let (Some(pos), Some(dim)) = (p.entity().position(host), p.dimension(host)) else {
            continue;
        };
        let name = p
            .name(host)
            .unwrap_or_else(|| crate::store::uuid_string(uuid));
        out.push(PlayerLoc {
            name,
            dimension: dim.to_string(),
            pos,
        });
    }
    out
}

fn level_dim_id(host: &dyn ServerHost, level: LevelRef) -> String {
    level
        .dimension()
        .id(host)
        .unwrap_or_else(|| "minecraft:overworld".to_owned())
}

fn tick_summary(host: &dyn ServerHost) -> TickSummary {
    let (rate, mspt) = host.tick_stats();
    let times = host.tick_times();
    TickSummary::from_host(rate, mspt, &times)
}

fn scan_level_entities(
    host: &dyn ServerHost,
    dim: &str,
    entities: &[EntityRef],
    buckets: &mut HashMap<ChunkKey, EntityChunkStats>,
    totals: &mut EntityTotals,
) -> bool {
    let truncated = entities.len() > MAX_ENTITIES_PER_DIM;
    for &entity in entities.iter().take(MAX_ENTITIES_PER_DIM) {
        let Some(pos) = entity.position(host) else {
            continue;
        };
        let Some((cx, cz)) = block_to_chunk(pos[0], pos[2]) else {
            continue;
        };
        let kind = entity
            .kind(host)
            .map(|k| k.id(host))
            .unwrap_or_else(|| "minecraft:unknown".to_owned());
        let category = entity.classification(host);
        let is_enemy = host.entity_type_is_enemy(&kind);
        let is_animal = host.entity_type_is_animal(&kind);
        let bucket = classify_entity(&kind, category, is_enemy, is_animal);
        if bucket == EntityBucket::Player {
            continue;
        }
        totals.add(bucket);
        buckets
            .entry(ChunkKey::new(dim, cx, cz))
            .or_default()
            .record(&kind, bucket, pos);
    }
    truncated
}

struct ScanMeta {
    health: TickSummary,
    total_chunks: usize,
    truncated: bool,
    skipped_dims: usize,
}

fn format_entity_report(
    meta: ScanMeta,
    totals: EntityTotals,
    buckets: &HashMap<ChunkKey, EntityChunkStats>,
    players: &[PlayerLoc],
    filter: ChunkFilter,
) -> Vec<LagLine> {
    let mut lines = Vec::new();
    let tps = format!("{:.1}", meta.health.tps);
    let mspt = format!("{:.1}", meta.health.avg_ms);
    let p95 = format!("{:.1}", meta.health.p95_ms);
    let max = format!("{:.1}", meta.health.max_ms);
    let chunks_s = meta.total_chunks.to_string();
    let summary = totals.summary(meta.truncated, meta.skipped_dims);
    lines.push(LagLine::from_key(
        "lag-header",
        &[
            ("tps", &tps),
            ("mspt", &mspt),
            ("p95", &p95),
            ("max", &max),
            ("chunks", &chunks_s),
            ("summary", &summary),
        ],
    ));
    let ranked = rank_entity_chunks(buckets, filter, TOP_CHUNKS);
    if ranked.is_empty() {
        lines.push(LagLine::from_key(
            "lag-empty",
            &[("filter", filter.label())],
        ));
    } else {
        for (idx, (key, stats)) in ranked.iter().enumerate() {
            let tp_pos = stats.teleport_pos(key, filter);
            let where_s = lastpos::where_text(&key.dimension, tp_pos[0], tp_pos[1], tp_pos[2]);
            let chunk_s = format!("{},{}", key.cx, key.cz);
            let metric = stats.metric_text(filter);
            let detail = stats.detail_text(filter);
            let near = format_near(nearest_player(players, &key.dimension, tp_pos));
            let rank = (idx + 1).to_string();
            let tp_cmd = lastpos::teleport_command(&key.dimension, tp_pos[0], tp_pos[1], tp_pos[2]);
            lines.push(LagLine::clickable(
                "lag-row",
                &[
                    ("rank", &rank),
                    ("where", &where_s),
                    ("chunk", &chunk_s),
                    ("metric", &metric),
                    ("detail", &detail),
                    ("near", &near),
                ],
                tp_cmd,
            ));
        }
    }
    lines.push(LagLine::from_key("lag-footer", &[]));
    lines
}

fn format_block_report(
    meta: ScanMeta,
    total_be: u64,
    total_hoppers: u64,
    buckets: &HashMap<ChunkKey, BlockChunkStats>,
    players: &[PlayerLoc],
    filter: ChunkFilter,
) -> Vec<LagLine> {
    let mut lines = Vec::new();
    let tps = format!("{:.1}", meta.health.tps);
    let mspt = format!("{:.1}", meta.health.avg_ms);
    let p95 = format!("{:.1}", meta.health.p95_ms);
    let max = format!("{:.1}", meta.health.max_ms);
    let chunks_s = meta.total_chunks.to_string();
    let mut summary = format!("{total_be} BE ({total_hoppers} hoppers)");
    if meta.truncated {
        summary.push_str(" [capped]");
    }
    lines.push(LagLine::from_key(
        "lag-header",
        &[
            ("tps", &tps),
            ("mspt", &mspt),
            ("p95", &p95),
            ("max", &max),
            ("chunks", &chunks_s),
            ("summary", &summary),
        ],
    ));
    let ranked = rank_block_chunks(buckets, filter, TOP_CHUNKS);
    if ranked.is_empty() {
        lines.push(LagLine::from_key(
            "lag-empty",
            &[("filter", filter.label())],
        ));
    } else {
        for (idx, (key, stats)) in ranked.iter().enumerate() {
            let tp_pos = stats.teleport_pos(key, filter);
            let where_s = lastpos::where_text(&key.dimension, tp_pos[0], tp_pos[1], tp_pos[2]);
            let chunk_s = format!("{},{}", key.cx, key.cz);
            let metric = stats.metric_text(filter);
            let detail = stats.detail_text(filter);
            let near = format_near(nearest_player(players, &key.dimension, tp_pos));
            let rank = (idx + 1).to_string();
            let tp_cmd = lastpos::teleport_command(&key.dimension, tp_pos[0], tp_pos[1], tp_pos[2]);
            lines.push(LagLine::clickable(
                "lag-row",
                &[
                    ("rank", &rank),
                    ("where", &where_s),
                    ("chunk", &chunk_s),
                    ("metric", &metric),
                    ("detail", &detail),
                    ("near", &near),
                ],
                tp_cmd,
            ));
        }
    }
    lines.push(LagLine::from_key("lag-footer", &[]));
    lines
}

fn deliver_sync(host: &mut dyn ServerHost, actor: &Actor, lines: &[LagLine]) {
    for line in lines {
        actor.say(host, line.text.clone());
    }
}

fn deliver_async(host: &mut dyn ServerHost, requester_uuid: Option<u128>, lines: &[LagLine]) {
    match requester_uuid {
        Some(uuid) => {
            if perm::has(host, uuid, perm::LAG) {
                for line in lines {
                    tell(host, uuid, line.text.clone());
                }
            }
        }
        None => {
            for line in lines {
                println!("[staff-tools] {}", line.plain);
            }
        }
    }
}

fn is_multi_region_active(host: &dyn ServerHost) -> bool {
    if MULTI_REGION.load(Ordering::Relaxed) {
        return true;
    }
    let mut saw_local = false;
    let mut saw_far = false;
    for p in host.players().server_players() {
        if state::is_local_player(host, p) {
            saw_local = true;
        } else {
            saw_far = true;
        }
        if saw_local && saw_far {
            MULTI_REGION.store(true, Ordering::Relaxed);
            return true;
        }
    }
    false
}

fn record_loaded_chunks(
    host: &dyn ServerHost,
    level: LevelRef,
    dim: &str,
    seen_loaded: &mut HashSet<ChunkKey>,
) -> Option<Vec<[i32; 2]>> {
    let loaded = level.loaded_chunks(host)?;
    let coords: Vec<[i32; 2]> = loaded.iter().map(|c| c.pos()).collect();
    for &[cx, cz] in &coords {
        seen_loaded.insert(ChunkKey::new(dim, cx, cz));
    }
    Some(coords)
}

struct BlockScanAcc<'a> {
    tile_budget: &'a mut usize,
    buckets: &'a mut HashMap<ChunkKey, BlockChunkStats>,
    total_be: &'a mut u64,
    total_hoppers: &'a mut u64,
    seen_be_chunks: &'a mut HashSet<ChunkKey>,
}

fn scan_level_block_entities(
    host: &dyn ServerHost,
    level: LevelRef,
    dim: &str,
    chunk_coords: &[[i32; 2]],
    players: &[PlayerLoc],
    acc: &mut BlockScanAcc<'_>,
) -> bool {
    let new_coords: Vec<[i32; 2]> = chunk_coords
        .iter()
        .copied()
        .filter(|&[cx, cz]| !acc.seen_be_chunks.contains(&ChunkKey::new(dim, cx, cz)))
        .collect();
    if new_coords.is_empty() {
        return false;
    }
    if *acc.tile_budget == 0 {
        return true;
    }
    let (min_y, height) = level.height(host).unwrap_or((-64, 384));
    let max_y = min_y.saturating_add(height);
    let dim_players: Vec<[f64; 3]> = players
        .iter()
        .filter(|p| p.dimension == dim)
        .map(|p| p.pos)
        .collect();
    let (tiles, dim_truncated) = plan_be_tiles(&new_coords, &dim_players, *acc.tile_budget);
    *acc.tile_budget = acc.tile_budget.saturating_sub(tiles.len());
    let mut newly_scanned_chunks = HashSet::new();
    for &[cx, cz] in &new_coords {
        let tile = (cx.div_euclid(8), cz.div_euclid(8));
        if tiles.contains(&tile) {
            newly_scanned_chunks.insert(ChunkKey::new(dim, cx, cz));
        }
    }
    for (tx, tz) in tiles {
        let min = [tx * 128, min_y, tz * 128];
        let max = [tx * 128 + 128, max_y, tz * 128 + 128];
        let Some(found) = level.block_entities(host, min, max) else {
            continue;
        };
        for be in found {
            let key = ChunkKey::new(dim, be.pos[0].div_euclid(16), be.pos[2].div_euclid(16));
            if acc.seen_be_chunks.contains(&key) {
                continue;
            }
            *acc.total_be += 1;
            if short_id(&be.id) == "hopper" {
                *acc.total_hoppers += 1;
            }
            acc.buckets.entry(key).or_default().record(&be.id, be.pos);
        }
    }
    acc.seen_be_chunks.extend(newly_scanned_chunks);
    dim_truncated
}

/// `/hotchunks [filter]` and `/staff lag [chunks [filter]]`.
pub fn hotchunks(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    actor: &Actor,
    filter_word: Option<&str>,
) {
    if !authorized(host, source) {
        return actor.answer(host, "no-permission", &[]);
    }
    let filter = match filter_word {
        None => ChunkFilter::All,
        Some(word) => match ChunkFilter::parse(word) {
            Some(f) => f,
            None => return actor.answer(host, "lag-bad-filter", &[("filter", word)]),
        },
    };
    let health = tick_summary(host);
    let levels = host.levels().list_levels();
    let multi_region = is_multi_region_active(host);

    if filter.is_block_entities() {
        let players = snapshot_players(host, actor.uuid);
        run_block_entity_scan(host, actor, health, &players, &levels, filter, multi_region);
        return;
    }

    let mut seen_loaded_chunks = HashSet::new();
    let mut buckets = HashMap::new();
    let mut totals = EntityTotals::default();
    let mut seen_entity_chunks = HashSet::new();
    let mut truncated = false;
    let mut pending_dims = BTreeMap::new();

    for level in levels {
        let dim = level_dim_id(host, level);
        let _ = record_loaded_chunks(host, level, &dim, &mut seen_loaded_chunks);
        if let Some(entities) = level.all_entities(host) {
            let mut local_buckets = HashMap::new();
            let mut local_totals = EntityTotals::default();
            truncated |=
                scan_level_entities(host, &dim, &entities, &mut local_buckets, &mut local_totals);
            merge_entity_buckets(
                local_buckets,
                &mut buckets,
                &mut totals,
                &mut seen_entity_chunks,
            );
            if multi_region {
                pending_dims.insert(dim, true);
            }
        } else {
            pending_dims.insert(dim, false);
        }
    }

    if !multi_region && pending_dims.is_empty() {
        let players = snapshot_players(host, actor.uuid);
        let lines = format_entity_report(
            ScanMeta {
                health,
                total_chunks: seen_loaded_chunks.len(),
                truncated,
                skipped_dims: 0,
            },
            totals,
            &buckets,
            &players,
            filter,
        );
        deliver_sync(host, actor, &lines);
        return;
    }

    // One or more dimensions are parked, or regions are active: collect all remaining regions
    // across `level_tick_post` and deliver the merged report at tick end.
    // Never overwrite an already-accepted deferred scan.
    let pending_count = pending_dims.len().max(1);
    let accepted = state::with(|s| {
        if s.lag.pending_scan.is_some() {
            return false;
        }
        s.lag.pending_scan = Some(PendingScan {
            requester_uuid: actor.uuid,
            filter,
            health,
            seen_loaded_chunks,
            data: ScanData::Entities {
                buckets,
                totals,
                seen_entity_chunks,
            },
            truncated,
            pending_dims,
            multi_region,
            ticks_waited: 0,
        });
        true
    })
    .unwrap_or(false);
    if !accepted {
        return actor.answer(host, "lag-scan-busy", &[]);
    }
    SCAN_PENDING.store(true, Ordering::Release);
    if actor.uuid.is_none() {
        actor.answer(
            host,
            "lag-scanning",
            &[("dims", &pending_count.to_string())],
        );
    }
}

fn merge_entity_buckets(
    local_buckets: HashMap<ChunkKey, EntityChunkStats>,
    into: &mut HashMap<ChunkKey, EntityChunkStats>,
    totals: &mut EntityTotals,
    seen_entity_chunks: &mut HashSet<ChunkKey>,
) {
    for (key, stats) in local_buckets {
        if !seen_entity_chunks.insert(key.clone()) {
            continue;
        }
        totals.total += u64::from(stats.total);
        totals.items += u64::from(stats.items);
        totals.mobs += u64::from(stats.mobs());
        totals.vehicles += u64::from(stats.vehicles);
        into.insert(key, stats);
    }
}

fn run_block_entity_scan(
    host: &mut dyn ServerHost,
    actor: &Actor,
    health: TickSummary,
    players: &[PlayerLoc],
    levels: &[LevelRef],
    filter: ChunkFilter,
    multi_region: bool,
) {
    let mut seen_loaded_chunks = HashSet::new();
    let mut total_be = 0u64;
    let mut total_hoppers = 0u64;
    let mut truncated = false;
    let mut buckets: HashMap<ChunkKey, BlockChunkStats> = HashMap::new();
    let mut seen_be_chunks = HashSet::new();
    let mut tile_budget = MAX_BE_TILES;
    let mut pending_dims = BTreeMap::new();

    for &level in levels {
        let dim = level_dim_id(host, level);
        let Some(chunk_coords) = record_loaded_chunks(host, level, &dim, &mut seen_loaded_chunks)
        else {
            pending_dims.insert(dim, false);
            continue;
        };
        let mut acc = BlockScanAcc {
            tile_budget: &mut tile_budget,
            buckets: &mut buckets,
            total_be: &mut total_be,
            total_hoppers: &mut total_hoppers,
            seen_be_chunks: &mut seen_be_chunks,
        };
        truncated |= scan_level_block_entities(host, level, &dim, &chunk_coords, players, &mut acc);
        if multi_region {
            pending_dims.insert(dim, true);
        }
    }

    if !multi_region && pending_dims.is_empty() {
        let lines = format_block_report(
            ScanMeta {
                health,
                total_chunks: seen_loaded_chunks.len(),
                truncated,
                skipped_dims: 0,
            },
            total_be,
            total_hoppers,
            &buckets,
            players,
            filter,
        );
        deliver_sync(host, actor, &lines);
        return;
    }

    let pending_count = pending_dims.len().max(1);
    let accepted = state::with(|s| {
        if s.lag.pending_scan.is_some() {
            return false;
        }
        s.lag.pending_scan = Some(PendingScan {
            requester_uuid: actor.uuid,
            filter,
            health,
            seen_loaded_chunks,
            data: ScanData::BlockEntities {
                buckets,
                total_be,
                total_hoppers,
                tile_budget,
                seen_be_chunks,
            },
            truncated,
            pending_dims,
            multi_region,
            ticks_waited: 0,
        });
        true
    })
    .unwrap_or(false);
    if !accepted {
        return actor.answer(host, "lag-scan-busy", &[]);
    }
    SCAN_PENDING.store(true, Ordering::Release);
    if actor.uuid.is_none() {
        actor.answer(
            host,
            "lag-scanning",
            &[("dims", &pending_count.to_string())],
        );
    }
}

/// Captures chunks/entities/block-entities of every ticking region and dimension during
/// `level_tick_post`, merging disjoint chunks across regions without overwriting or double-counting.
pub fn on_level_tick_post(host: &mut dyn ServerHost, level: LevelRef) {
    if !MULTI_REGION.load(Ordering::Relaxed) {
        LEVEL_TICKS_THIS_TICK.fetch_add(1, Ordering::Relaxed);
    }
    if !SCAN_PENDING.load(Ordering::Acquire) {
        return;
    }
    let dim = level_dim_id(host, level);
    let scan_info = state::with(|s| {
        let scan = s.lag.pending_scan.as_ref()?;
        let is_be = matches!(scan.data, ScanData::BlockEntities { .. });
        let requester_uuid = scan.requester_uuid;
        let (tile_budget, seen_be) = match &scan.data {
            ScanData::BlockEntities {
                tile_budget,
                seen_be_chunks,
                ..
            } => (*tile_budget, seen_be_chunks.clone()),
            ScanData::Entities { .. } => (0, HashSet::new()),
        };
        Some((is_be, requester_uuid, tile_budget, seen_be))
    })
    .flatten();
    let Some((is_be, requester_uuid, mut tile_budget, mut seen_be_snapshot)) = scan_info else {
        return;
    };

    let mut local_loaded = HashSet::new();
    let chunk_coords = record_loaded_chunks(host, level, &dim, &mut local_loaded);

    if is_be {
        let Some(chunk_coords) = chunk_coords else {
            return;
        };
        let players = snapshot_players(host, requester_uuid);
        let mut local_buckets = HashMap::new();
        let mut local_be = 0u64;
        let mut local_hoppers = 0u64;
        let before_budget = tile_budget;
        let mut acc = BlockScanAcc {
            tile_budget: &mut tile_budget,
            buckets: &mut local_buckets,
            total_be: &mut local_be,
            total_hoppers: &mut local_hoppers,
            seen_be_chunks: &mut seen_be_snapshot,
        };
        let local_truncated =
            scan_level_block_entities(host, level, &dim, &chunk_coords, &players, &mut acc);
        let tiles_used = before_budget.saturating_sub(tile_budget);
        state::with(|s| {
            if let Some(scan) = s.lag.pending_scan.as_mut() {
                scan.pending_dims.insert(dim, true);
                scan.seen_loaded_chunks.extend(local_loaded);
                scan.truncated |= local_truncated;
                if let ScanData::BlockEntities {
                    buckets,
                    total_be,
                    total_hoppers,
                    tile_budget: shared_budget,
                    seen_be_chunks,
                } = &mut scan.data
                {
                    *shared_budget = shared_budget.saturating_sub(tiles_used);
                    for (key, stats) in local_buckets {
                        if !seen_be_chunks.insert(key.clone()) {
                            continue;
                        }
                        *total_be += u64::from(stats.total);
                        *total_hoppers += u64::from(stats.hoppers);
                        buckets.insert(key, stats);
                    }
                    seen_be_chunks.extend(seen_be_snapshot);
                }
            }
        });
        return;
    }

    let Some(entities) = level.all_entities(host) else {
        return;
    };
    let mut local_buckets = HashMap::new();
    let mut local_totals = EntityTotals::default();
    let local_truncated =
        scan_level_entities(host, &dim, &entities, &mut local_buckets, &mut local_totals);

    state::with(|s| {
        if let Some(scan) = s.lag.pending_scan.as_mut() {
            scan.pending_dims.insert(dim, true);
            scan.seen_loaded_chunks.extend(local_loaded);
            scan.truncated |= local_truncated;
            if let ScanData::Entities {
                buckets,
                totals,
                seen_entity_chunks,
            } = &mut scan.data
            {
                merge_entity_buckets(local_buckets, buckets, totals, seen_entity_chunks);
            }
        }
    });
}

/// `/staff lag profile [seconds]`.
pub fn profile_start(
    host: &mut dyn ServerHost,
    source: &CommandSource,
    actor: &Actor,
    seconds: Option<i32>,
) {
    if !authorized(host, source) {
        return actor.answer(host, "no-permission", &[]);
    }
    let Ok((secs, ticks)) = validate_profile_seconds(seconds) else {
        return actor.answer(host, "lag-bad-seconds", &[]);
    };
    // Deliver any naturally completed unannounced report before starting a new profile,
    // since `profiler_start` invalidates the previous handle when the old session already ended.
    if PROFILE_ACTIVE.load(Ordering::Acquire) {
        deliver_finished_profile_if_ready(host);
    }
    let scope = ProfileScope::new(ProfileLevel::Chunks, ticks, None);
    match host.profiler_start(scope) {
        Ok(handle) => {
            state::with(|s| {
                s.lag.profiler = Some(TrackedProfile {
                    handle,
                    requested_ticks: ticks,
                    requester_uuid: actor.uuid,
                    announce_on_finish: true,
                });
            });
            PROFILE_ACTIVE.store(true, Ordering::Release);
            actor.answer(
                host,
                "lag-profile-started",
                &[("seconds", &secs.to_string())],
            );
            let _ = record(actor, "lag-profile", None, &format!("{secs}s"));
        }
        Err(ProfileRefusal::Running) => {
            let progress = tracked_progress(host);
            actor.answer(host, "lag-profile-running", &[("progress", &progress)]);
        }
        Err(ProfileRefusal::ModProfilerBusy) => actor.answer(host, "lag-profile-busy", &[]),
        Err(ProfileRefusal::BadDuration) => actor.answer(host, "lag-bad-seconds", &[]),
        Err(_) => actor.answer(host, "lag-profile-unavailable", &[]),
    }
}

fn tracked_progress(host: &dyn ServerHost) -> String {
    let tracked = state::with(|s| {
        s.lag
            .profiler
            .as_ref()
            .map(|p| (p.handle, p.requested_ticks))
    })
    .flatten();
    if let Some((handle, total)) = tracked
        && let Some(report) = host.profiler_report(handle)
    {
        return format!("{}/{total}t", report.ticks);
    }
    "active".to_owned()
}

/// `/staff lag report`.
pub fn profile_report(host: &mut dyn ServerHost, source: &CommandSource, actor: &Actor) {
    if !authorized(host, source) {
        return actor.answer(host, "no-permission", &[]);
    }
    let handle = state::with(|s| s.lag.profiler.as_ref().map(|p| p.handle)).flatten();
    let Some(handle) = handle else {
        return actor.answer(host, "lag-profile-none", &[]);
    };
    let Some(report) = host.profiler_report(handle) else {
        return actor.answer(host, "lag-profile-none", &[]);
    };
    let lines = build_profile_lines(host, &report, actor.uuid);
    deliver_sync(host, actor, &lines);
}

/// `/staff lag stop`.
pub fn profile_stop(host: &mut dyn ServerHost, source: &CommandSource, actor: &Actor) {
    if !authorized(host, source) {
        return actor.answer(host, "no-permission", &[]);
    }
    let handle = state::with(|s| s.lag.profiler.as_ref().map(|p| p.handle)).flatten();
    let Some(handle) = handle else {
        return actor.answer(host, "lag-profile-not-running", &[]);
    };
    if !host.profiler_stop(handle) {
        // Leave announcement controls armed so the next poll can still deliver a report
        // that finished naturally just before `/staff lag stop` ran.
        return actor.answer(host, "lag-profile-not-running", &[]);
    }
    PROFILE_ACTIVE.store(false, Ordering::Release);
    state::with(|s| {
        if let Some(p) = s.lag.profiler.as_mut() {
            p.announce_on_finish = false;
        }
    });
    actor.answer(host, "lag-profile-stopped", &[]);
    if let Some(report) = host.profiler_report(handle) {
        let lines = build_profile_lines(host, &report, actor.uuid);
        deliver_sync(host, actor, &lines);
    }
}

/// Delivers an unannounced completed profiler report if the tracked session has finished.
fn deliver_finished_profile_if_ready(host: &mut dyn ServerHost) {
    let active = state::with(|s| {
        s.lag
            .profiler
            .as_ref()
            .filter(|p| p.announce_on_finish)
            .map(|p| (p.handle, p.requester_uuid))
    })
    .flatten();
    let Some((handle, requester_uuid)) = active else {
        PROFILE_ACTIVE.store(false, Ordering::Release);
        return;
    };
    match host.profiler_report(handle) {
        Some(report) if !report.running => {
            PROFILE_ACTIVE.store(false, Ordering::Release);
            state::with(|s| {
                if let Some(p) = s.lag.profiler.as_mut()
                    && p.handle == handle
                {
                    p.announce_on_finish = false;
                }
            });
            let lines = build_profile_lines(host, &report, requester_uuid);
            deliver_async(host, requester_uuid, &lines);
        }
        None => {
            PROFILE_ACTIVE.store(false, Ordering::Release);
            state::with(|s| {
                if let Some(p) = s.lag.profiler.as_mut()
                    && p.handle == handle
                {
                    p.announce_on_finish = false;
                }
            });
        }
        Some(_) => {}
    }
}

/// Completes deferred multi-dimension/multi-region scans and auto-delivers finished profiler sessions.
pub fn tick(host: &mut dyn ServerHost, ticks: u64) {
    if !MULTI_REGION.load(Ordering::Relaxed) {
        let level_passes = LEVEL_TICKS_THIS_TICK.swap(0, Ordering::Relaxed);
        let dims = host.levels().list_levels().len() as u32;
        if dims > 0 && level_passes > dims {
            MULTI_REGION.store(true, Ordering::Relaxed);
        }
    }
    if SCAN_PENDING.load(Ordering::Acquire) {
        let ready = state::with(|s| {
            let scan = s.lag.pending_scan.as_mut()?;
            scan.ticks_waited = scan.ticks_waited.saturating_add(1);
            let all_done = scan.pending_dims.values().all(|&done| done);
            // In single-region mode, complete immediately when all parked dimensions have
            // responded; otherwise wait through the end of the next server tick (ticks_waited == 2)
            // so parked dimensions or sibling regions get their next `level_tick_post` pass.
            if (!scan.multi_region && all_done) || scan.ticks_waited >= 2 {
                s.lag.pending_scan.take()
            } else {
                None
            }
        })
        .flatten();
        if let Some(scan) = ready {
            SCAN_PENDING.store(false, Ordering::Release);
            let skipped = scan.pending_dims.values().filter(|&&done| !done).count();
            // Re-snapshot visible players at delivery time so staff who vanished between
            // request and delivery are not leaked to viewers without `staff-tools.vanish.see`.
            let players = snapshot_players(host, scan.requester_uuid);
            let meta = ScanMeta {
                health: scan.health,
                total_chunks: scan.seen_loaded_chunks.len(),
                truncated: scan.truncated,
                skipped_dims: skipped,
            };
            let lines = match scan.data {
                ScanData::Entities {
                    buckets, totals, ..
                } => format_entity_report(meta, totals, &buckets, &players, scan.filter),
                ScanData::BlockEntities {
                    buckets,
                    total_be,
                    total_hoppers,
                    ..
                } => format_block_report(
                    meta,
                    total_be,
                    total_hoppers,
                    &buckets,
                    &players,
                    scan.filter,
                ),
            };
            deliver_async(host, scan.requester_uuid, &lines);
        }
    }

    if PROFILE_ACTIVE.load(Ordering::Acquire) && ticks.is_multiple_of(10) {
        deliver_finished_profile_if_ready(host);
    }
}

fn build_profile_lines(
    host: &mut dyn ServerHost,
    report: &ProfileReport,
    viewer: Option<u128>,
) -> Vec<LagLine> {
    let health = tick_summary(host);
    let players = snapshot_players(host, viewer);
    let mut hints = HashMap::new();
    for chunk in report.chunks.iter().take(TOP_PROFILE_CHUNKS) {
        if let Some(hint) = lookup_chunk_be_hint(host, &chunk.dimension, chunk.chunk) {
            hints.insert(
                ChunkKey::new(&chunk.dimension, chunk.chunk[0], chunk.chunk[1]),
                hint,
            );
        }
    }
    format_profile_report(report, health, &hints, &players)
}

/// Enriches a hot profiled chunk with an actual block-entity Y coordinate and dominant BE type.
fn lookup_chunk_be_hint(
    host: &dyn ServerHost,
    dimension: &str,
    chunk: [i32; 2],
) -> Option<([f64; 3], String)> {
    let level = host.level(dimension)?;
    let (min_y, height) = level.height(host).unwrap_or((-64, 384));
    let min = [chunk[0] * 16, min_y, chunk[1] * 16];
    let max = [
        chunk[0] * 16 + 16,
        min_y.saturating_add(height),
        chunk[1] * 16 + 16,
    ];
    let found = level.block_entities(host, min, max)?;
    if found.is_empty() {
        return None;
    }
    let mut stats = BlockChunkStats::default();
    for be in &found {
        stats.record(&be.id, be.pos);
    }
    let key = ChunkKey::new(dimension, chunk[0], chunk[1]);
    let pos = stats.teleport_pos(&key, ChunkFilter::Hoppers);
    let top = top_counts(&stats.by_type, 2);
    let summary = top
        .into_iter()
        .map(|(k, c)| format!("{c}x {k}"))
        .collect::<Vec<_>>()
        .join(", ");
    Some((pos, summary))
}

/// Formats a `ProfileReport` into concise, clickable chat/console lines.
pub fn format_profile_report(
    report: &ProfileReport,
    health: TickSummary,
    chunk_hints: &HashMap<ChunkKey, ([f64; 3], String)>,
    players: &[PlayerLoc],
) -> Vec<LagLine> {
    let mut lines = Vec::new();
    let status = if report.running { "running" } else { "done" };
    let ticks_f = f64::from(report.ticks.max(1));
    let tps = format!("{:.1}", health.tps);
    let mspt = format!("{:.1}", health.avg_ms);
    let ticks_s = report.ticks.to_string();
    let note = if report.mod_calls_dropped > 0 {
        format!(" ({} mod calls dropped)", report.mod_calls_dropped)
    } else {
        String::new()
    };
    lines.push(LagLine::from_key(
        "lag-profile-header",
        &[
            ("status", status),
            ("ticks", &ticks_s),
            ("tps", &tps),
            ("mspt", &mspt),
            ("note", &note),
        ],
    ));

    let mut any_section = false;

    if !report.systems.is_empty() {
        any_section = true;
        let items: Vec<String> = report
            .systems
            .iter()
            .take(3)
            .map(|c| format!("{} {:.2}ms/t", c.name, nanos_per_tick_ms(c.nanos, ticks_f)))
            .collect();
        lines.push(LagLine::from_key(
            "lag-profile-section",
            &[("label", "Tick steps"), ("items", &items.join(", "))],
        ));
    }

    if !report.mods.is_empty() {
        any_section = true;
        let items: Vec<String> = report
            .mods
            .iter()
            .take(3)
            .map(|m| {
                format!(
                    "{}.{} {:.2}ms/t ({:.0}/t)",
                    m.mod_id,
                    m.hook,
                    nanos_per_tick_ms(m.nanos, ticks_f),
                    m.calls as f64 / ticks_f
                )
            })
            .collect();
        lines.push(LagLine::from_key(
            "lag-profile-section",
            &[("label", "Mods"), ("items", &items.join(", "))],
        ));
    }

    if !report.entity_types.is_empty() {
        any_section = true;
        let items: Vec<String> = report
            .entity_types
            .iter()
            .take(4)
            .map(|c| {
                format!(
                    "{} {:.2}ms/t ({:.0}/t)",
                    short_id(&c.name),
                    nanos_per_tick_ms(c.nanos, ticks_f),
                    c.calls as f64 / ticks_f
                )
            })
            .collect();
        lines.push(LagLine::from_key(
            "lag-profile-section",
            &[("label", "Mobs"), ("items", &items.join(", "))],
        ));
    }

    if !report.block_entity_types.is_empty() {
        any_section = true;
        let items: Vec<String> = report
            .block_entity_types
            .iter()
            .take(4)
            .map(|c| {
                format!(
                    "{} {:.2}ms/t ({:.0}/t)",
                    short_id(&c.name),
                    nanos_per_tick_ms(c.nanos, ticks_f),
                    c.calls as f64 / ticks_f
                )
            })
            .collect();
        lines.push(LagLine::from_key(
            "lag-profile-section",
            &[("label", "Block entities"), ("items", &items.join(", "))],
        ));
    }

    if !report.chunks.is_empty() {
        any_section = true;
        for (idx, c) in report.chunks.iter().take(TOP_PROFILE_CHUNKS).enumerate() {
            let key = ChunkKey::new(&c.dimension, c.chunk[0], c.chunk[1]);
            let (tp_pos, hint_text) = match chunk_hints.get(&key) {
                Some((pos, summary)) => (*pos, Some(summary.as_str())),
                None => (
                    [
                        f64::from(c.chunk[0] * 16 + 8),
                        64.0,
                        f64::from(c.chunk[1] * 16 + 8),
                    ],
                    None,
                ),
            };
            let where_s = lastpos::where_text(&c.dimension, tp_pos[0], tp_pos[1], tp_pos[2]);
            let chunk_s = format!("{},{}", c.chunk[0], c.chunk[1]);
            let metric = format!("{:.2}ms/t", nanos_per_tick_ms(c.nanos, ticks_f));
            let calls_per_t = c.calls as f64 / ticks_f;
            let detail = match hint_text {
                Some(h) if !h.is_empty() => format!("{calls_per_t:.0} BE/t, {h}"),
                _ => format!("{calls_per_t:.0} BE/t"),
            };
            let near = format_near(nearest_player(players, &c.dimension, tp_pos));
            let rank = (idx + 1).to_string();
            let tp_cmd = lastpos::teleport_command(&c.dimension, tp_pos[0], tp_pos[1], tp_pos[2]);
            lines.push(LagLine::clickable(
                "lag-row",
                &[
                    ("rank", &rank),
                    ("where", &where_s),
                    ("chunk", &chunk_s),
                    ("metric", &metric),
                    ("detail", &detail),
                    ("near", &near),
                ],
                tp_cmd,
            ));
        }
    }

    if !any_section {
        lines.push(LagLine::from_key("lag-profile-empty", &[]));
    }

    lines
}

fn nanos_per_tick_ms(nanos: u64, ticks: f64) -> f64 {
    (nanos as f64 / ticks) / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command;
    use crate::state::State;
    use crate::store;
    use mod_api::__private::game::{BackendMutRefOf, BackendRefOf};
    use mod_api::prelude::*;
    use mod_api::testing::FakeHost;
    use mod_api::text::TextContent;
    use mod_api::{
        Backend, BackendMut, BackendMutRef, BackendRef, BlockEntityAt, ChunkCost, ChunkRef,
        CommandArgument, CommandArgumentValue, CommandInvocation, Commands, EntityTypeKey, Host,
        Levels, ModHookCost, PermissionContext, PermissionLevel, PlayerRef, Players, ProfileCost,
        WorldEpoch,
    };

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        state::test_serial()
    }

    fn init_state(tag: &str) {
        let dir = store::scratch(tag);
        state::set(Some(State::open(
            &dir,
            None,
            Default::default(),
            Default::default(),
        )));
    }

    #[test]
    fn chunk_coordinates_handle_negative_positions() {
        assert_eq!(block_to_chunk(0.0, 0.0), Some((0, 0)));
        assert_eq!(block_to_chunk(15.9, 16.0), Some((0, 1)));
        assert_eq!(block_to_chunk(-0.01, -0.01), Some((-1, -1)));
        assert_eq!(block_to_chunk(-16.0, -16.0), Some((-1, -1)));
        assert_eq!(block_to_chunk(-16.01, -32.0), Some((-2, -2)));
        assert_eq!(block_to_chunk(f64::NAN, 0.0), None);
        assert_eq!(block_to_chunk(0.0, f64::INFINITY), None);
    }

    #[test]
    fn entity_classification_covers_items_xp_vehicles_mobs_and_players() {
        assert_eq!(
            classify_entity("minecraft:player", None, false, false),
            EntityBucket::Player
        );
        assert_eq!(
            classify_entity("minecraft:item", Some(MobCategory::Misc), false, false),
            EntityBucket::Item
        );
        assert_eq!(
            classify_entity("minecraft:experience_orb", None, false, false),
            EntityBucket::XpOrb
        );
        assert_eq!(
            classify_entity("minecraft:hopper_minecart", None, false, false),
            EntityBucket::Vehicle
        );
        assert_eq!(
            classify_entity("minecraft:oak_chest_boat", None, false, false),
            EntityBucket::Vehicle
        );
        assert_eq!(
            classify_entity("minecraft:bamboo_raft", None, false, false),
            EntityBucket::Vehicle
        );
        // Hoglin is both Enemy and Animal in vanilla: must bucket as Hostile.
        assert_eq!(
            classify_entity("minecraft:hoglin", Some(MobCategory::Monster), true, true),
            EntityBucket::Hostile
        );
        assert_eq!(
            classify_entity("minecraft:cow", Some(MobCategory::Creature), false, true),
            EntityBucket::Passive
        );
        assert_eq!(
            classify_entity("minecraft:villager", Some(MobCategory::Misc), false, false),
            EntityBucket::Passive
        );
        assert_eq!(
            classify_entity(
                "minecraft:armor_stand",
                Some(MobCategory::Misc),
                false,
                false
            ),
            EntityBucket::Other
        );
    }

    #[test]
    fn bucketing_and_ranking_orders_hot_chunks_by_selected_filter() {
        let mut chunks: HashMap<ChunkKey, EntityChunkStats> = HashMap::new();

        // Chunk A: huge dropped item pile (150 items) + 10 cows.
        let key_a = ChunkKey::new("minecraft:overworld", 4, -2);
        let a = chunks.entry(key_a.clone()).or_default();
        for i in 0..150 {
            a.record(
                "minecraft:item",
                EntityBucket::Item,
                [70.0, 65.0 + (i == 0) as i32 as f64, -24.0],
            );
        }
        for _ in 0..10 {
            a.record("minecraft:cow", EntityBucket::Passive, [72.0, 70.0, -22.0]);
        }
        // Players must never inflate entity counts.
        a.record(
            "minecraft:player",
            EntityBucket::Player,
            [70.0, 65.0, -24.0],
        );

        // Chunk B: mega animal farm (120 cows + 20 chickens).
        let key_b = ChunkKey::new("minecraft:overworld", -3, 5);
        let b = chunks.entry(key_b.clone()).or_default();
        for _ in 0..120 {
            b.record("minecraft:cow", EntityBucket::Passive, [-40.0, 80.0, 84.0]);
        }
        for _ in 0..20 {
            b.record(
                "minecraft:chicken",
                EntityBucket::Passive,
                [-41.0, 80.0, 85.0],
            );
        }

        // Chunk C (Nether): minecart lag machine (45 hopper minecarts) + 30 zombie piglins.
        let key_c = ChunkKey::new("minecraft:the_nether", 1, 1);
        let c = chunks.entry(key_c.clone()).or_default();
        for _ in 0..45 {
            c.record(
                "minecraft:hopper_minecart",
                EntityBucket::Vehicle,
                [20.0, 128.0, 20.0],
            );
        }
        for _ in 0..30 {
            c.record(
                "minecraft:zombified_piglin",
                EntityBucket::Hostile,
                [21.0, 128.0, 21.0],
            );
        }

        // All: A (160) > B (140) > C (75).
        let all = rank_entity_chunks(&chunks, ChunkFilter::All, 5);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].0, key_a);
        assert_eq!(all[0].1.total, 160);
        assert_eq!(all[1].0, key_b);
        assert_eq!(all[2].0, key_c);

        // Passive: B (140) > A (10); C excluded (0 passive).
        let passive = rank_entity_chunks(&chunks, ChunkFilter::Passive, 5);
        assert_eq!(passive.len(), 2);
        assert_eq!(passive[0].0, key_b);
        assert_eq!(passive[1].0, key_a);
        // Teleporting to chunk A under Passive filter lands at the cow height (Y=70), not item Y=66!
        assert_eq!(
            passive[1].1.teleport_pos(&key_a, ChunkFilter::Passive)[1],
            70.0
        );

        // Vehicles: only C (45).
        let vehicles = rank_entity_chunks(&chunks, ChunkFilter::Vehicles, 5);
        assert_eq!(vehicles.len(), 1);
        assert_eq!(vehicles[0].0, key_c);
        assert_eq!(vehicles[0].1.metric_text(ChunkFilter::Vehicles), "45 veh");

        // Hostile: only C (30).
        let hostile = rank_entity_chunks(&chunks, ChunkFilter::Hostile, 5);
        assert_eq!(hostile.len(), 1);
        assert_eq!(hostile[0].0, key_c);

        // Detail includes top entity types.
        assert!(all[0].1.detail_text(ChunkFilter::All).contains("150x item"));
    }

    #[test]
    fn block_entity_bucketing_and_tile_planning_respects_bounds_and_prioritizes_players() {
        let mut chunks: HashMap<ChunkKey, BlockChunkStats> = HashMap::new();
        let k1 = ChunkKey::new("minecraft:overworld", 0, 0);
        let s1 = chunks.entry(k1.clone()).or_default();
        for i in 0..80 {
            s1.record("minecraft:chest", [i % 16, 64, i / 16]);
        }
        let k2 = ChunkKey::new("minecraft:overworld", 2, 0);
        let s2 = chunks.entry(k2.clone()).or_default();
        for i in 0..40 {
            s2.record("minecraft:hopper", [32 + (i % 16), 50, i / 16]);
        }

        // Blocks filter: k1 (80) > k2 (40).
        let by_be = rank_block_chunks(&chunks, ChunkFilter::Blocks, 5);
        assert_eq!(by_be[0].0, k1);
        assert_eq!(by_be[1].0, k2);

        // Hoppers filter: only k2 (40 hoppers), teleport Y is hopper_y + 1 = 51.0.
        let by_hopper = rank_block_chunks(&chunks, ChunkFilter::Hoppers, 5);
        assert_eq!(by_hopper.len(), 1);
        assert_eq!(by_hopper[0].0, k2);
        assert_eq!(
            by_hopper[0].1.teleport_pos(&k2, ChunkFilter::Hoppers)[1],
            51.0
        );

        // Tile planning deduplicates chunks into 8x8 tiles and prioritizes closest to player.
        let loaded = [
            [0, 0],
            [1, 1],     // same tile (0, 0)
            [80, 0],    // tile (10, 0) - near player at x=1300
            [-80, -80], // tile (-10, -10) - far
        ];
        let (tiles, truncated) = plan_be_tiles(&loaded, &[[1300.0, 64.0, 20.0]], 2);
        assert!(truncated);
        assert_eq!(tiles.len(), 2);
        assert_eq!(tiles[0], (10, 0), "tile closest to player comes first");
        assert_eq!(tiles[1], (0, 0), "second closest tile comes second");
    }

    #[test]
    fn tick_summary_computes_tps_p95_and_max_from_tick_times() {
        // 20 ticks: 19 at 10ms, 1 spike at 80ms; avg reported by host 13.5ms.
        let mut times = vec![10_000_000u64; 19];
        times.push(80_000_000);
        times.push(0); // unrecorded slot ignored
        let s = TickSummary::from_host(20.0, 13.5, &times);
        assert!((s.tps - 20.0).abs() < 1e-6);
        assert!((s.avg_ms - 13.5).abs() < 1e-6);
        assert!((s.p95_ms - 10.0).abs() < 1e-6);
        assert!((s.max_ms - 80.0).abs() < 1e-6);

        // Lagging server: 100ms average -> 10.0 TPS.
        let laggy = TickSummary::from_host(20.0, 100.0, &[100_000_000]);
        assert!((laggy.tps - 10.0).abs() < 1e-6);
    }

    #[test]
    fn nearest_player_picks_closest_in_same_dimension_only() {
        let players = vec![
            PlayerLoc {
                name: "NetherGuy".into(),
                dimension: "minecraft:the_nether".into(),
                pos: [0.0, 64.0, 0.0],
            },
            PlayerLoc {
                name: "FarSteve".into(),
                dimension: "minecraft:overworld".into(),
                pos: [100.0, 64.0, 0.0],
            },
            PlayerLoc {
                name: "CloseAlex".into(),
                dimension: "minecraft:overworld".into(),
                pos: [13.0, 64.0, 4.0],
            },
        ];
        assert_eq!(
            nearest_player(&players, "minecraft:overworld", [10.0, 64.0, 0.0]),
            Some(("CloseAlex".into(), 5))
        );
        assert_eq!(
            nearest_player(&players, "minecraft:the_end", [0.0, 64.0, 0.0]),
            None
        );
    }

    #[test]
    fn profile_report_formatting_includes_steps_mods_mobs_blocks_and_clickable_chunks() {
        let _serial = serial();
        init_state("lag-profile-fmt");
        let mut report = ProfileReport::new(false, 100, 12);
        report
            .systems
            .push(ProfileCost::new("tick_mobs".into(), 100, 1_450_000_000));
        report.mods.push(ModHookCost::new(
            "smp".into(),
            "server_tick".into(),
            100,
            320_000_000,
        ));
        report.entity_types.push(ProfileCost::new(
            "minecraft:villager".into(),
            18_000,
            640_000_000,
        ));
        report.block_entity_types.push(ProfileCost::new(
            "minecraft:hopper".into(),
            62_000,
            480_000_000,
        ));
        report.chunks.push(ChunkCost::new(
            "minecraft:overworld".into(),
            [12, -5],
            12_800,
            342_000_000,
        ));

        let mut hints = HashMap::new();
        hints.insert(
            ChunkKey::new("minecraft:overworld", 12, -5),
            ([198.5, 66.0, -73.5], "42x hopper".into()),
        );
        let players = vec![PlayerLoc {
            name: "Alex".into(),
            dimension: "minecraft:overworld".into(),
            pos: [210.5, 66.0, -73.5],
        }];
        let health = TickSummary::from_host(20.0, 42.0, &[42_000_000]);
        let lines = format_profile_report(&report, health, &hints, &players);
        let joined: Vec<&str> = lines.iter().map(|l| l.plain.as_str()).collect();
        assert!(joined[0].contains("done (100t)"), "{joined:?}");
        assert!(joined[0].contains("12 mod calls dropped"), "{joined:?}");
        assert!(
            joined.iter().any(|l| l.contains("tick_mobs 14.50ms/t")),
            "{joined:?}"
        );
        assert!(
            joined
                .iter()
                .any(|l| l.contains("smp.server_tick 3.20ms/t")),
            "{joined:?}"
        );
        assert!(
            joined.iter().any(|l| l.contains("villager 6.40ms/t")),
            "{joined:?}"
        );
        assert!(
            joined.iter().any(|l| l.contains("hopper 4.80ms/t")),
            "{joined:?}"
        );

        let chunk_line = lines
            .iter()
            .find(|l| l.plain.contains("[12,-5]"))
            .expect("chunk row");
        assert!(
            chunk_line.plain.contains("3.42ms/t"),
            "{}",
            chunk_line.plain
        );
        assert!(
            chunk_line.plain.contains("42x hopper"),
            "{}",
            chunk_line.plain
        );
        assert!(
            chunk_line.plain.contains("near Alex (12m)"),
            "{}",
            chunk_line.plain
        );
        assert_eq!(
            chunk_line.text.style.click,
            Some(TextClick::RunCommand(
                "/execute in minecraft:overworld run tp @s 198.500 66.000 -73.500".into()
            ))
        );
        state::set(None);
    }

    // ---- Mock ServerHost for end-to-end permission, profiler, and multi-dimension tests ----

    struct MockEntity {
        id: u32,
        kind: String,
        pos: [f64; 3],
        category: MobCategory,
        is_enemy: bool,
        is_animal: bool,
    }

    struct MockPlayer {
        entity_id: u32,
        name: String,
        dim: &'static str,
        pos: [f64; 3],
        op_level: u8,
        told: Vec<Text>,
    }

    #[derive(Clone)]
    struct MockCommands {
        feedback: Vec<Text>,
    }

    impl Commands for MockCommands {
        fn feedback(&mut self, line: Text) -> Result<(), mod_api::TextFormError> {
            self.feedback.push(line);
            Ok(())
        }
    }

    struct MockPlayers {
        refs: Vec<PlayerRef>,
    }

    impl Players for MockPlayers {
        fn server_players(&self) -> Vec<PlayerRef> {
            self.refs.clone()
        }
    }

    struct MockLevels {
        refs: Vec<LevelRef>,
    }

    impl Levels for MockLevels {
        fn list_levels(&self) -> Vec<LevelRef> {
            self.refs.clone()
        }
    }

    #[derive(Default)]
    struct MockDim {
        in_place: bool,
        chunks: Vec<[i32; 2]>,
        entities: Vec<MockEntity>,
        block_entities: Vec<BlockEntityAt>,
    }

    struct MockLagHost {
        commands: MockCommands,
        players_svc: MockPlayers,
        levels_svc: MockLevels,
        players: HashMap<u128, MockPlayer>,
        /// Optional permission handler response per player UUID.
        perm_handler: Option<HashMap<u128, Result<bool, PermissionError>>>,
        /// Optional per-(player UUID, permission node) overrides checked before `perm_handler`.
        node_perms: HashMap<(u128, String), Result<bool, PermissionError>>,
        dims: HashMap<&'static str, MockDim>,
        fake: FakeHost,
        profiler_start_result: Option<Result<ProfileHandle, ProfileRefusal>>,
        profiler_reports: HashMap<u32, ProfileReport>,
        profiler_starts: Vec<ProfileScope>,
        profiler_stops: Vec<u32>,
    }

    impl MockLagHost {
        fn new() -> Self {
            let ow = Self::level_ref("minecraft:overworld");
            let mut dims = HashMap::new();
            dims.insert(
                "minecraft:overworld",
                MockDim {
                    in_place: true,
                    chunks: vec![[0, 0]],
                    ..MockDim::default()
                },
            );
            let mut fake = FakeHost::new();
            // Pre-declare the entity types used in MockLagHost tests so resolve_entity_types
            // succeeds once across all tests in the process.
            for (i, kind) in [
                "minecraft:cow",
                "minecraft:item",
                "minecraft:hopper_minecart",
                "minecraft:zombie",
            ]
            .into_iter()
            .enumerate()
            {
                fake.level.entity(10_000 + i as u32, kind);
            }
            fake.resolve_entity_types().expect("resolve entity types");
            Self {
                commands: MockCommands {
                    feedback: Vec::new(),
                },
                players_svc: MockPlayers { refs: Vec::new() },
                levels_svc: MockLevels { refs: vec![ow] },
                players: HashMap::new(),
                perm_handler: None,
                node_perms: HashMap::new(),
                dims,
                fake,
                profiler_start_result: None,
                profiler_reports: HashMap::new(),
                profiler_starts: Vec::new(),
                profiler_stops: Vec::new(),
            }
        }

        fn level_ref(dim: &'static str) -> LevelRef {
            LevelRef::new(
                WorldEpoch::new(1),
                match dim {
                    "minecraft:overworld" => mod_api::DimensionKey::OVERWORLD,
                    "minecraft:the_nether" => mod_api::DimensionKey::NETHER,
                    "minecraft:the_end" => mod_api::DimensionKey::END,
                    _ => mod_api::DimensionKey::OVERWORLD,
                },
            )
        }

        fn add_player(
            &mut self,
            uuid: u128,
            entity_id: u32,
            name: &str,
            dim: &'static str,
            pos: [f64; 3],
            op_level: u8,
        ) -> PlayerRef {
            let level = Self::level_ref(dim);
            self.fake.players.join(uuid, entity_id, level);
            let pref = self.fake.player(uuid).expect("joined player");
            self.players_svc.refs.push(pref);
            self.players.insert(
                uuid,
                MockPlayer {
                    entity_id,
                    name: name.to_owned(),
                    dim,
                    pos,
                    op_level,
                    told: Vec::new(),
                },
            );
            pref
        }

        fn add_entity(&mut self, dim: &'static str, entity: MockEntity) {
            self.fake.level.entity(entity.id, &entity.kind);
            self.dims.entry(dim).or_default().entities.push(entity);
        }

        fn dim_of(level: LevelRef) -> &'static str {
            match level.dimension() {
                mod_api::DimensionKey::OVERWORLD => "minecraft:overworld",
                mod_api::DimensionKey::NETHER => "minecraft:the_nether",
                mod_api::DimensionKey::END => "minecraft:the_end",
                _ => "minecraft:overworld",
            }
        }

        fn find_entity(&self, id: u32) -> Option<&MockEntity> {
            self.dims
                .values()
                .flat_map(|d| d.entities.iter())
                .find(|e| e.id == id)
        }
    }

    impl Host for MockLagHost {
        fn backend(&self) -> Option<BackendRef<'_>> {
            Some(BackendRef::of(self))
        }
    }
    impl PlayersHost for MockLagHost {
        fn player(&self, uuid: u128) -> Option<PlayerRef> {
            self.fake.player(uuid)
        }
    }
    impl EntitiesHost for MockLagHost {
        fn level(&self, dimension: &str) -> Option<LevelRef> {
            self.dims
                .keys()
                .find(|&&d| d == dimension)
                .map(|&d| Self::level_ref(d))
        }
        fn entity_type_is_enemy(&self, id: &str) -> bool {
            self.dims
                .values()
                .flat_map(|d| d.entities.iter())
                .any(|e| e.kind == id && e.is_enemy)
        }
        fn entity_type_is_animal(&self, id: &str) -> bool {
            self.dims
                .values()
                .flat_map(|d| d.entities.iter())
                .any(|e| e.kind == id && e.is_animal)
        }
    }
    mod_api::impl_host_areas!(MockLagHost, except(entities, players));

    impl ServerHost for MockLagHost {
        fn backend_mut(&mut self) -> Option<BackendMutRef<'_>> {
            Some(BackendMutRef::of(self))
        }
    }
    impl ServicesServerHost for MockLagHost {
        fn commands(&mut self) -> &mut dyn Commands {
            &mut self.commands
        }
        fn players(&self) -> &dyn Players {
            &self.players_svc
        }
        fn levels(&self) -> &dyn Levels {
            &self.levels_svc
        }
    }
    impl PlayersServerHost for MockLagHost {
        fn operator_level(&self, uuid: u128) -> Option<u8> {
            self.players.get(&uuid).map(|p| p.op_level)
        }
        fn permission_query(
            &mut self,
            node: &mod_api::PermissionNode,
            uuid: u128,
            _contexts: &[PermissionContext],
        ) -> Result<PermissionValue, PermissionError> {
            if let Some(res) = self.node_perms.get(&(uuid, node.name.clone())) {
                return match res {
                    Ok(v) => Ok(PermissionValue::Boolean(*v)),
                    Err(e) => Err(*e),
                };
            }
            let Some(map) = &self.perm_handler else {
                return Err(PermissionError::NotInitialized);
            };
            match map.get(&uuid) {
                Some(Ok(v)) => Ok(PermissionValue::Boolean(*v)),
                Some(Err(e)) => Err(*e),
                None => Ok(PermissionValue::Boolean(false)),
            }
        }
    }
    impl ConfigServerHost for MockLagHost {
        fn tick_stats(&self) -> (f32, f64) {
            (20.0, 15.0)
        }
        fn tick_times(&self) -> Vec<u64> {
            vec![15_000_000; 20]
        }
    }
    impl DiagnosticsServerHost for MockLagHost {
        fn profiler_start(&mut self, scope: ProfileScope) -> Result<ProfileHandle, ProfileRefusal> {
            self.profiler_starts.push(scope);
            self.profiler_start_result
                .take()
                .unwrap_or_else(|| Ok(ProfileHandle::new(1)))
        }
        fn profiler_report(&self, handle: ProfileHandle) -> Option<ProfileReport> {
            self.profiler_reports.get(&handle.id).cloned()
        }
        fn profiler_stop(&mut self, handle: ProfileHandle) -> bool {
            self.profiler_stops.push(handle.id);
            if let Some(r) = self.profiler_reports.get_mut(&handle.id)
                && r.running
            {
                r.running = false;
                return true;
            }
            false
        }
    }
    mod_api::impl_server_host_areas!(MockLagHost, except(config, diagnostics, players, services));

    impl Backend for MockLagHost {}
    impl LevelsBackend for MockLagHost {
        fn dimension_key_id(&self, key: mod_api::DimensionKey) -> Option<String> {
            Some(
                match key {
                    mod_api::DimensionKey::OVERWORLD => "minecraft:overworld",
                    mod_api::DimensionKey::NETHER => "minecraft:the_nether",
                    mod_api::DimensionKey::END => "minecraft:the_end",
                    _ => "minecraft:overworld",
                }
                .to_owned(),
            )
        }
        fn level_loaded_chunks(&self, level: LevelRef) -> Option<Vec<ChunkRef>> {
            let dim = Self::dim_of(level);
            let d = self.dims.get(dim)?;
            Some(
                d.chunks
                    .iter()
                    .map(|&pos| ChunkRef::new(level, pos))
                    .collect(),
            )
        }
        fn level_all_entities(&self, level: LevelRef) -> Option<Vec<EntityRef>> {
            let dim = Self::dim_of(level);
            let d = self.dims.get(dim)?;
            if !d.in_place {
                return None;
            }
            Some(
                d.entities
                    .iter()
                    .map(|e| EntityRef::new(WorldEpoch::new(1), e.id))
                    .collect(),
            )
        }
        fn level_height(&self, _level: LevelRef) -> Option<(i32, i32)> {
            Some((-64, 384))
        }
        fn level_block_entities(
            &self,
            level: LevelRef,
            min: [i32; 3],
            max: [i32; 3],
        ) -> Option<Vec<BlockEntityAt>> {
            let dim = Self::dim_of(level);
            let d = self.dims.get(dim)?;
            Some(
                d.block_entities
                    .iter()
                    .filter(|b| {
                        (min[0]..max[0]).contains(&b.pos[0])
                            && (min[1]..max[1]).contains(&b.pos[1])
                            && (min[2]..max[2]).contains(&b.pos[2])
                    })
                    .cloned()
                    .collect(),
            )
        }
    }
    impl EntitiesBackend for MockLagHost {
        fn entity_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
            if let Some(p) = self.players.values().find(|p| p.entity_id == entity.id()) {
                return Some(p.pos);
            }
            self.find_entity(entity.id()).map(|e| e.pos)
        }
        fn entity_kind(&self, entity: EntityRef) -> Option<EntityTypeKey> {
            self.fake.entity_kind(entity)
        }
        fn entity_classification(&self, entity: EntityRef) -> Option<MobCategory> {
            self.find_entity(entity.id()).map(|e| e.category)
        }
    }
    impl KeysBackend for MockLagHost {
        fn entity_type_key_id(&self, key: EntityTypeKey) -> String {
            self.fake.entity_type_key_id(key)
        }
    }
    impl PlayersBackend for MockLagHost {
        fn player_name(&self, player: PlayerRef) -> Option<String> {
            self.players.get(&player.uuid()).map(|p| p.name.clone())
        }
        fn player_dimension(&self, player: PlayerRef) -> Option<mod_api::Identifier> {
            let p = self.players.get(&player.uuid())?;
            mod_api::Identifier::parse(p.dim).ok()
        }
        fn player_inventory_slots(
            &self,
            _player: PlayerRef,
        ) -> Option<Vec<(u32, mod_api::ItemStack)>> {
            None
        }
        fn player_abilities(&self, _player: PlayerRef) -> Option<mod_api::PlayerAbilities> {
            None
        }
    }
    impl PlayersClientBackend for MockLagHost {}
    mod_api::impl_backend_areas!(MockLagHost, except(entities, keys, levels, players));

    impl BackendMut for MockLagHost {}
    impl PlayersBackendMut for MockLagHost {
        fn player_tell(
            &mut self,
            player: PlayerRef,
            message: Text,
        ) -> Result<bool, mod_api::TextFormError> {
            if let Some(p) = self.players.get_mut(&player.uuid()) {
                p.told.push(message);
            }
            Ok(true)
        }
    }
    mod_api::impl_backend_mut_areas!(MockLagHost, except(players));

    fn invocation(literals: &[&str], args: Vec<(&str, CommandArgumentValue)>) -> CommandInvocation {
        CommandInvocation::new(
            literals.iter().map(|s| (*s).to_owned()).collect(),
            args.into_iter()
                .map(|(k, v)| CommandArgument::new(k.to_owned(), v))
                .collect(),
            mod_api::DimensionKey::OVERWORLD,
            [0.0, 64.0, 0.0],
        )
    }

    fn text_plain(t: &Text) -> String {
        let mut out = String::new();
        if let TextContent::Literal(lit) = &t.content {
            out.push_str(lit);
        }
        for child in &t.children {
            out.push_str(&text_plain(child));
        }
        out
    }

    #[test]
    fn handler_enforces_permissions_and_op_levels_for_players_and_non_players() {
        let _serial = serial();
        init_state("lag-perms");
        let mut host = MockLagHost::new();
        let pleb = host.add_player(1, 10, "Pleb", "minecraft:overworld", [0.0, 64.0, 0.0], 0);
        let gm = host.add_player(2, 11, "GM", "minecraft:overworld", [0.0, 64.0, 0.0], 2);
        let admin = host.add_player(3, 12, "Admin", "minecraft:overworld", [0.0, 64.0, 0.0], 3);

        // Without permission handler: op 0 and op 2 denied, op 3 allowed.
        let src_pleb = CommandSource::Player {
            player: pleb,
            permission: PermissionLevel::All,
        };
        let src_gm = CommandSource::Player {
            player: gm,
            permission: PermissionLevel::Gamemasters,
        };
        let src_admin = CommandSource::Player {
            player: admin,
            permission: PermissionLevel::Admins,
        };
        let src_admin_downgraded = CommandSource::Player {
            player: admin,
            permission: PermissionLevel::Gamemasters,
        };
        assert!(!authorized(&mut host, &src_pleb));
        assert!(!authorized(&mut host, &src_gm));
        assert!(authorized(&mut host, &src_admin));
        assert!(
            !authorized(&mut host, &src_admin_downgraded),
            "reduced command execution permission must not pass"
        );

        // Non-player sources: command block (level 2) denied, console (level 4) allowed.
        let src_cb = CommandSource::CommandBlock {
            position: [0, 64, 0],
            level: mod_api::DimensionKey::OVERWORLD,
            permission: PermissionLevel::Gamemasters,
        };
        let src_console = CommandSource::Console {
            permission: PermissionLevel::Owners,
        };
        assert!(!authorized(&mut host, &src_cb));
        assert!(authorized(&mut host, &src_console));

        // Direct call to command::run by op 0 player must refuse and NEVER start profiler.
        let inv = invocation(&["staff", "lag", "profile"], vec![]);
        assert!(command::run(&mut host, &src_pleb, &inv));
        assert!(host.profiler_starts.is_empty());
        assert!(
            host.players[&1]
                .told
                .iter()
                .any(|t| text_plain(t).contains("permission"))
        );

        // With permission handler installed: explicit grant allows op 0; explicit deny blocks op 3;
        // handler error fails closed.
        let mut perms = HashMap::new();
        perms.insert(1, Ok(true));
        perms.insert(3, Ok(false));
        perms.insert(2, Err(PermissionError::HandlerFailed));
        host.perm_handler = Some(perms);
        assert!(authorized(&mut host, &src_pleb));
        assert!(!authorized(&mut host, &src_admin));
        assert!(!authorized(&mut host, &src_gm));
        state::set(None);
    }

    #[test]
    fn profiler_lifecycle_handles_start_busy_report_stop_and_auto_finish() {
        let _serial = serial();
        init_state("lag-profiler-lifecycle");
        let mut host = MockLagHost::new();
        let admin = host.add_player(3, 12, "Admin", "minecraft:overworld", [0.0, 64.0, 0.0], 3);
        let src = CommandSource::Player {
            player: admin,
            permission: PermissionLevel::Admins,
        };

        // Invalid durations rejected without touching host.
        for bad in [0, -5, 61] {
            let inv = invocation(
                &["staff", "lag", "profile"],
                vec![("seconds", CommandArgumentValue::Integer(bad))],
            );
            assert!(command::run(&mut host, &src, &inv));
            assert!(host.profiler_starts.is_empty());
        }

        // Start 10s profile -> 200 ticks at ProfileLevel::Chunks.
        host.profiler_start_result = Some(Ok(ProfileHandle::new(7)));
        let mut running_report = ProfileReport::new(true, 40, 0);
        running_report
            .systems
            .push(ProfileCost::new("tick_mobs".into(), 40, 200_000_000));
        host.profiler_reports.insert(7, running_report);

        let inv = invocation(
            &["staff", "lag", "profile"],
            vec![("seconds", CommandArgumentValue::Integer(10))],
        );
        assert!(command::run(&mut host, &src, &inv));
        assert_eq!(host.profiler_starts.len(), 1);
        assert_eq!(host.profiler_starts[0].duration_ticks, 200);
        assert_eq!(host.profiler_starts[0].level, ProfileLevel::Chunks);
        assert!(PROFILE_ACTIVE.load(Ordering::Relaxed));

        // Second start while running -> reports progress cleanly.
        host.profiler_start_result = Some(Err(ProfileRefusal::Running));
        assert!(command::run(&mut host, &src, &inv));
        let last = text_plain(host.players[&3].told.last().unwrap());
        assert!(last.contains("40/200t"), "{last}");

        // `/staff lag report` works while running.
        let inv_report = invocation(&["staff", "lag", "report"], vec![]);
        assert!(command::run(&mut host, &src, &inv_report));
        assert!(
            host.players[&3]
                .told
                .iter()
                .any(|t| text_plain(t).contains("running (40t)"))
        );

        // Auto-completion on tick when report.running becomes false.
        let before = host.players[&3].told.len();
        host.profiler_reports.get_mut(&7).unwrap().running = false;
        host.profiler_reports.get_mut(&7).unwrap().ticks = 200;
        tick(&mut host, 10);
        assert!(!PROFILE_ACTIVE.load(Ordering::Relaxed));
        assert!(host.players[&3].told.len() > before);
        assert!(
            host.players[&3].told[before..]
                .iter()
                .any(|t| text_plain(t).contains("done (200t)"))
        );

        // Start a second session and stop it early with `/staff lag stop`.
        host.profiler_start_result = Some(Ok(ProfileHandle::new(8)));
        host.profiler_reports
            .insert(8, ProfileReport::new(true, 15, 0));
        assert!(command::run(
            &mut host,
            &src,
            &invocation(&["staff", "lag", "profile"], vec![])
        ));
        assert!(command::run(
            &mut host,
            &src,
            &invocation(&["staff", "lag", "stop"], vec![])
        ));
        assert_eq!(host.profiler_stops, vec![8]);
        assert!(!PROFILE_ACTIVE.load(Ordering::Relaxed));
        state::set(None);
    }

    #[test]
    fn multi_dimension_deferred_scan_collects_parked_dimensions_on_level_tick_post() {
        let _serial = serial();
        init_state("lag-multidim");
        let mut host = MockLagHost::new();
        let ow = MockLagHost::level_ref("minecraft:overworld");
        let nether = MockLagHost::level_ref("minecraft:the_nether");
        host.levels_svc.refs = vec![ow, nether];
        host.dims.insert(
            "minecraft:the_nether",
            MockDim {
                in_place: false,
                chunks: vec![[3, -2]],
                ..MockDim::default()
            },
        );

        let admin = host.add_player(3, 12, "Admin", "minecraft:overworld", [8.0, 64.0, 8.0], 3);
        let _other = host.add_player(
            4,
            13,
            "NetherFarmer",
            "minecraft:the_nether",
            [50.0, 128.0, -24.0],
            0,
        );
        // 5 cows in Overworld, 25 items in parked Nether.
        for i in 0..5 {
            host.add_entity(
                "minecraft:overworld",
                MockEntity {
                    id: 100 + i,
                    kind: "minecraft:cow".into(),
                    pos: [4.0, 64.0, 4.0],
                    category: MobCategory::Creature,
                    is_enemy: false,
                    is_animal: true,
                },
            );
        }
        for i in 0..25 {
            host.add_entity(
                "minecraft:the_nether",
                MockEntity {
                    id: 200 + i,
                    kind: "minecraft:item".into(),
                    pos: [52.0, 128.0, -24.0],
                    category: MobCategory::Misc,
                    is_enemy: false,
                    is_animal: false,
                },
            );
        }

        let src = CommandSource::Player {
            player: admin,
            permission: PermissionLevel::Admins,
        };
        assert!(command::run(
            &mut host,
            &src,
            &invocation(&["hotchunks"], vec![])
        ));
        assert!(
            SCAN_PENDING.load(Ordering::Relaxed),
            "Nether was parked so scan waits 1 tick"
        );
        assert!(host.players[&3].told.is_empty());

        // Next tick: Nether enters place and fires level_tick_post.
        host.dims.get_mut("minecraft:the_nether").unwrap().in_place = true;
        on_level_tick_post(&mut host, nether);

        // End of server tick delivers merged report with Nether #1 (25 items) and Overworld #2 (5 cows).
        tick(&mut host, 1);
        assert!(!SCAN_PENDING.load(Ordering::Relaxed));
        let lines: Vec<String> = host.players[&3].told.iter().map(text_plain).collect();
        assert!(
            lines.iter().any(|l| l.contains("#1")
                && l.contains("the_nether")
                && l.contains("25 ent")
                && l.contains("NetherFarmer")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("#2") && l.contains("overworld") && l.contains("5 ent")),
            "{lines:?}"
        );
        state::set(None);
    }

    #[test]
    fn second_deferred_scan_returns_busy_without_overwriting_first() {
        let _serial = serial();
        init_state("lag-scan-busy");
        let mut host = MockLagHost::new();
        let ow = MockLagHost::level_ref("minecraft:overworld");
        let nether = MockLagHost::level_ref("minecraft:the_nether");
        host.levels_svc.refs = vec![ow, nether];
        host.dims.insert(
            "minecraft:the_nether",
            MockDim {
                in_place: false,
                chunks: vec![[1, 1]],
                ..MockDim::default()
            },
        );
        let a1 = host.add_player(
            1,
            10,
            "AdminOne",
            "minecraft:overworld",
            [0.0, 64.0, 0.0],
            3,
        );
        let a2 = host.add_player(
            2,
            11,
            "AdminTwo",
            "minecraft:overworld",
            [0.0, 64.0, 0.0],
            3,
        );
        let src1 = CommandSource::Player {
            player: a1,
            permission: PermissionLevel::Admins,
        };
        let src2 = CommandSource::Player {
            player: a2,
            permission: PermissionLevel::Admins,
        };

        // First requester starts a deferred `items` scan.
        assert!(command::run(
            &mut host,
            &src1,
            &invocation(
                &["hotchunks"],
                vec![("filter", CommandArgumentValue::String("items".into()))],
            ),
        ));
        assert!(SCAN_PENDING.load(Ordering::Relaxed));

        // Second requester asks for a deferred `mobs` scan -> gets busy, does not overwrite first.
        assert!(command::run(
            &mut host,
            &src2,
            &invocation(
                &["hotchunks"],
                vec![("filter", CommandArgumentValue::String("mobs".into()))],
            ),
        ));
        assert!(
            host.players[&2]
                .told
                .iter()
                .any(|t| text_plain(t).contains("already in progress")),
            "{:?}",
            host.players[&2]
                .told
                .iter()
                .map(text_plain)
                .collect::<Vec<_>>()
        );

        // Immediate block-entity scan still completes without touching the pending slot.
        let before_a2 = host.players[&2].told.len();
        assert!(command::run(
            &mut host,
            &src2,
            &invocation(
                &["hotchunks"],
                vec![("filter", CommandArgumentValue::String("blocks".into()))],
            ),
        ));
        assert!(host.players[&2].told.len() > before_a2);
        assert!(SCAN_PENDING.load(Ordering::Relaxed));

        // When Nether ticks, the original requester receives the `items` report.
        host.dims.get_mut("minecraft:the_nether").unwrap().in_place = true;
        on_level_tick_post(&mut host, nether);
        tick(&mut host, 1);
        assert!(!SCAN_PENDING.load(Ordering::Relaxed));
        assert!(
            host.players[&1]
                .told
                .iter()
                .any(|t| text_plain(t).contains("items")),
            "{:?}",
            host.players[&1]
                .told
                .iter()
                .map(text_plain)
                .collect::<Vec<_>>()
        );
        state::set(None);
    }

    #[test]
    fn deferred_scan_waits_through_next_tick_for_parked_dimension_and_counts_idle() {
        let _serial = serial();
        init_state("lag-next-tick-window");
        let mut host = MockLagHost::new();
        let ow = MockLagHost::level_ref("minecraft:overworld");
        let nether = MockLagHost::level_ref("minecraft:the_nether");
        host.levels_svc.refs = vec![ow, nether];
        // Simulate running `/hotchunks` during the Nether pass after Overworld is already parked.
        host.dims.get_mut("minecraft:overworld").unwrap().in_place = false;
        host.dims.insert(
            "minecraft:the_nether",
            MockDim {
                in_place: true,
                chunks: vec![[0, 0]],
                ..MockDim::default()
            },
        );
        host.add_entity(
            "minecraft:overworld",
            MockEntity {
                id: 301,
                kind: "minecraft:cow".into(),
                pos: [4.0, 64.0, 4.0],
                category: MobCategory::Creature,
                is_enemy: false,
                is_animal: true,
            },
        );
        let admin = host.add_player(3, 12, "Admin", "minecraft:the_nether", [0.0, 64.0, 0.0], 3);
        let src = CommandSource::Player {
            player: admin,
            permission: PermissionLevel::Admins,
        };

        assert!(command::run(
            &mut host,
            &src,
            &invocation(&["hotchunks"], vec![]),
        ));
        // End of command's tick: Overworld hasn't had its next pass yet, so scan stays pending.
        tick(&mut host, 1);
        assert!(SCAN_PENDING.load(Ordering::Relaxed));
        assert!(host.players[&3].told.is_empty());

        // Next tick: Overworld runs `level_tick_post` and end-of-tick delivers the merged report.
        host.dims.get_mut("minecraft:overworld").unwrap().in_place = true;
        on_level_tick_post(&mut host, ow);
        tick(&mut host, 2);
        assert!(!SCAN_PENDING.load(Ordering::Relaxed));
        let lines: Vec<String> = host.players[&3].told.iter().map(text_plain).collect();
        assert!(
            lines
                .iter()
                .any(|l| l.contains("overworld") && l.contains("1 ent")),
            "{lines:?}"
        );
        assert!(!lines.iter().any(|l| l.contains("idle dim")), "{lines:?}");

        // If a parked dimension never ticks even on the next tick, deadline fires with `[1 idle dim]`.
        host.players.get_mut(&3).unwrap().told.clear();
        host.dims.get_mut("minecraft:overworld").unwrap().in_place = false;
        assert!(command::run(
            &mut host,
            &src,
            &invocation(&["hotchunks"], vec![]),
        ));
        tick(&mut host, 3);
        assert!(SCAN_PENDING.load(Ordering::Relaxed));
        tick(&mut host, 4);
        assert!(!SCAN_PENDING.load(Ordering::Relaxed));
        let lines: Vec<String> = host.players[&3].told.iter().map(text_plain).collect();
        assert!(
            lines.iter().any(|l| l.contains("[1 idle dim]")),
            "{lines:?}"
        );
        state::set(None);
    }

    #[test]
    fn multi_region_hotchunks_merges_same_dimension_without_overwrite_or_double_count() {
        let _serial = serial();
        init_state("lag-multiregion");
        let ow = MockLagHost::level_ref("minecraft:overworld");

        // Region A holds chunk (0, 0) with 6 cows.
        let mut region_a = MockLagHost::new();
        region_a.levels_svc.refs = vec![ow];
        region_a.dims.insert(
            "minecraft:overworld",
            MockDim {
                in_place: true,
                chunks: vec![[0, 0]],
                ..MockDim::default()
            },
        );
        let admin = region_a.add_player(3, 12, "Admin", "minecraft:overworld", [4.0, 64.0, 4.0], 3);
        let _far = region_a.add_player(
            4,
            13,
            "Farmer",
            "minecraft:overworld",
            [1604.0, 64.0, 4.0],
            0,
        );
        for i in 0..6 {
            region_a.add_entity(
                "minecraft:overworld",
                MockEntity {
                    id: 100 + i,
                    kind: "minecraft:cow".into(),
                    pos: [4.0, 64.0, 4.0],
                    category: MobCategory::Creature,
                    is_enemy: false,
                    is_animal: true,
                },
            );
        }

        // Region B holds chunk (100, 0) in the SAME overworld dimension with 20 items.
        let mut region_b = MockLagHost::new();
        region_b.levels_svc.refs = vec![ow];
        region_b.dims.insert(
            "minecraft:overworld",
            MockDim {
                in_place: true,
                chunks: vec![[100, 0]],
                ..MockDim::default()
            },
        );
        region_b.add_player(3, 12, "Admin", "minecraft:overworld", [4.0, 64.0, 4.0], 3);
        region_b.add_player(
            4,
            13,
            "Farmer",
            "minecraft:overworld",
            [1604.0, 64.0, 4.0],
            0,
        );
        for i in 0..20 {
            region_b.add_entity(
                "minecraft:overworld",
                MockEntity {
                    id: 200 + i,
                    kind: "minecraft:item".into(),
                    pos: [1604.0, 64.0, 4.0],
                    category: MobCategory::Misc,
                    is_enemy: false,
                    is_animal: false,
                },
            );
        }

        // Two regions ticking the single overworld dimension auto-detects multi-region mode.
        on_level_tick_post(&mut region_a, ow);
        on_level_tick_post(&mut region_b, ow);
        tick(&mut region_a, 1);
        assert!(MULTI_REGION.load(Ordering::Relaxed));

        // Admin runs `/hotchunks` inside Region A.
        let src = CommandSource::Player {
            player: admin,
            permission: PermissionLevel::Admins,
        };
        assert!(command::run(
            &mut region_a,
            &src,
            &invocation(&["hotchunks"], vec![])
        ));
        assert!(SCAN_PENDING.load(Ordering::Relaxed));

        // Both regions tick; Region A even ticks twice during the 2-tick window!
        on_level_tick_post(&mut region_a, ow);
        on_level_tick_post(&mut region_b, ow);
        tick(&mut region_a, 2);
        assert!(
            SCAN_PENDING.load(Ordering::Relaxed),
            "multi-region waits 2 ticks"
        );
        on_level_tick_post(&mut region_a, ow);
        tick(&mut region_a, 3);
        assert!(!SCAN_PENDING.load(Ordering::Relaxed));

        let lines: Vec<String> = region_a.players[&3].told.iter().map(text_plain).collect();
        // Header must show exact merged totals: 2 chunks, 26 ent (20 items, 6 mobs) — no double count!
        assert!(
            lines.iter().any(|l| l.contains("2 chunks")
                && l.contains("26 ent")
                && l.contains("20 items")
                && l.contains("6 mobs")),
            "expected merged 2 chunks / 26 ent (20 items, 6 mobs), got {lines:?}"
        );
        // #1 is Region B's chunk (100,0) with 20 items; #2 is Region A's chunk (0,0) with 6 cows.
        assert!(
            lines
                .iter()
                .any(|l| l.contains("#1") && l.contains("100,0") && l.contains("20 ent")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("#2") && l.contains("0,0") && l.contains("6 ent")),
            "{lines:?}"
        );
        state::set(None);
    }

    #[test]
    fn deferred_scan_rechecks_vanish_visibility_at_delivery() {
        let _serial = serial();
        init_state("lag-deferred-vanish");
        let mut host = MockLagHost::new();
        let ow = MockLagHost::level_ref("minecraft:overworld");
        let nether = MockLagHost::level_ref("minecraft:the_nether");
        host.levels_svc.refs = vec![ow, nether];
        host.dims.insert(
            "minecraft:the_nether",
            MockDim {
                in_place: false,
                chunks: vec![[3, -2]],
                ..MockDim::default()
            },
        );
        // Viewer has `staff-tools.lag` but NOT `staff-tools.vanish.see`.
        let viewer = host.add_player(5, 14, "Mod", "minecraft:overworld", [0.0, 64.0, 0.0], 0);
        host.node_perms
            .insert((5, perm::node(perm::LAG).name), Ok(true));
        host.node_perms
            .insert((5, perm::node(perm::VANISH_SEE).name), Ok(false));
        let _staff = host.add_player(
            6,
            15,
            "SecretAdmin",
            "minecraft:the_nether",
            [50.0, 128.0, -24.0],
            3,
        );
        host.add_entity(
            "minecraft:the_nether",
            MockEntity {
                id: 401,
                kind: "minecraft:item".into(),
                pos: [52.0, 128.0, -24.0],
                category: MobCategory::Misc,
                is_enemy: false,
                is_animal: false,
            },
        );
        let src = CommandSource::Player {
            player: viewer,
            permission: PermissionLevel::All,
        };

        // At command time, SecretAdmin is NOT vanished yet.
        assert!(command::run(
            &mut host,
            &src,
            &invocation(&["hotchunks"], vec![]),
        ));
        assert!(SCAN_PENDING.load(Ordering::Relaxed));

        // SecretAdmin vanishes before the deferred scan delivers.
        state::with(|s| {
            s.vanish
                .as_mut()
                .unwrap()
                .set(
                    6,
                    "SecretAdmin",
                    Some(crate::observer::Original::survival()),
                )
                .unwrap();
        });
        host.dims.get_mut("minecraft:the_nether").unwrap().in_place = true;
        on_level_tick_post(&mut host, nether);
        tick(&mut host, 1);

        let lines: Vec<String> = host.players[&5].told.iter().map(text_plain).collect();
        assert!(
            lines.iter().any(|l| l.contains("the_nether")),
            "expected report to be delivered: {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("SecretAdmin")),
            "vanished staff must not leak in deferred report: {lines:?}"
        );
        state::set(None);
    }

    #[test]
    fn profile_start_delivers_unannounced_completed_report_before_starting_next() {
        let _serial = serial();
        init_state("lag-profile-preserve");
        let mut host = MockLagHost::new();
        let a1 = host.add_player(
            1,
            10,
            "AdminOne",
            "minecraft:overworld",
            [0.0, 64.0, 0.0],
            3,
        );
        let a2 = host.add_player(
            2,
            11,
            "AdminTwo",
            "minecraft:overworld",
            [0.0, 64.0, 0.0],
            3,
        );
        let src1 = CommandSource::Player {
            player: a1,
            permission: PermissionLevel::Admins,
        };
        let src2 = CommandSource::Player {
            player: a2,
            permission: PermissionLevel::Admins,
        };

        host.profiler_start_result = Some(Ok(ProfileHandle::new(20)));
        host.profiler_reports
            .insert(20, ProfileReport::new(true, 100, 0));
        assert!(command::run(
            &mut host,
            &src1,
            &invocation(&["staff", "lag", "profile"], vec![]),
        ));

        // Profile #20 finishes naturally before the next tick-10 poll.
        host.profiler_reports.get_mut(&20).unwrap().running = false;
        let before_a1 = host.players[&1].told.len();

        // AdminTwo starts a new profile #21 before tick 10 polls.
        host.profiler_start_result = Some(Ok(ProfileHandle::new(21)));
        host.profiler_reports
            .insert(21, ProfileReport::new(true, 1, 0));
        assert!(command::run(
            &mut host,
            &src2,
            &invocation(&["staff", "lag", "profile"], vec![]),
        ));

        // AdminOne received the completed report from #20 before #21 replaced it.
        assert!(
            host.players[&1].told[before_a1..]
                .iter()
                .any(|t| text_plain(t).contains("done (100t)")),
            "{:?}",
            host.players[&1].told[before_a1..]
                .iter()
                .map(text_plain)
                .collect::<Vec<_>>()
        );
        assert!(PROFILE_ACTIVE.load(Ordering::Relaxed));
        state::set(None);
    }

    #[test]
    fn profile_stop_refusal_keeps_completion_announcement_armed() {
        let _serial = serial();
        init_state("lag-profile-stop-refusal");
        let mut host = MockLagHost::new();
        let a1 = host.add_player(
            1,
            10,
            "AdminOne",
            "minecraft:overworld",
            [0.0, 64.0, 0.0],
            3,
        );
        let a2 = host.add_player(
            2,
            11,
            "AdminTwo",
            "minecraft:overworld",
            [0.0, 64.0, 0.0],
            3,
        );
        let src1 = CommandSource::Player {
            player: a1,
            permission: PermissionLevel::Admins,
        };
        let src2 = CommandSource::Player {
            player: a2,
            permission: PermissionLevel::Admins,
        };

        host.profiler_start_result = Some(Ok(ProfileHandle::new(30)));
        host.profiler_reports
            .insert(30, ProfileReport::new(true, 100, 0));
        assert!(command::run(
            &mut host,
            &src1,
            &invocation(&["staff", "lag", "profile"], vec![]),
        ));

        // Profile #30 finishes naturally before AdminTwo runs `/staff lag stop`.
        host.profiler_reports.get_mut(&30).unwrap().running = false;
        let before_a1 = host.players[&1].told.len();
        assert!(command::run(
            &mut host,
            &src2,
            &invocation(&["staff", "lag", "stop"], vec![]),
        ));
        assert!(
            host.players[&2]
                .told
                .iter()
                .any(|t| text_plain(t).contains("No profiler session is running")),
            "{:?}",
            host.players[&2]
                .told
                .iter()
                .map(text_plain)
                .collect::<Vec<_>>()
        );
        // Announcement remains armed so the next poll delivers the completed report to AdminOne.
        assert!(PROFILE_ACTIVE.load(Ordering::Relaxed));
        tick(&mut host, 10);
        assert!(!PROFILE_ACTIVE.load(Ordering::Relaxed));
        assert!(
            host.players[&1].told[before_a1..]
                .iter()
                .any(|t| text_plain(t).contains("done (100t)")),
            "{:?}",
            host.players[&1].told[before_a1..]
                .iter()
                .map(text_plain)
                .collect::<Vec<_>>()
        );
        state::set(None);
    }
}
