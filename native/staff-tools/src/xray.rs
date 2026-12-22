//! Live Buried-Vein Wald CUSUM X-ray / OreSim detector.
//!
//! Pure, host-independent scoring and neighbor exposure inspection so region `block_changed_by`
//! hooks can update scores without holding a `ServerHost` borrow, and alerts drain silently to
//! online staff on `server_tick`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::store;

pub mod pattern;

const MAX_VEIN_BLOCKS: usize = 16;
const MAX_TRACKED_COORDS: usize = 10_000;
/// Player records kept. Records staff have a reason to look at are kept beyond it.
pub const MAX_PLAYERS: usize = 2_000;
/// Records over `MAX_PLAYERS` before a save trims again, so few saves pay for it.
pub const TRIM_SLACK: usize = 200;

const ORTHO_DIRS: [[i32; 3]; 6] = [
    [1, 0, 0],
    [-1, 0, 0],
    [0, 1, 0],
    [0, -1, 0],
    [0, 0, 1],
    [0, 0, -1],
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum Dimension {
    #[default]
    Overworld,
    Nether,
}

impl Dimension {
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "minecraft:overworld" => Some(Self::Overworld),
            "minecraft:the_nether" => Some(Self::Nether),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Overworld => "minecraft:overworld",
            Self::Nether => "minecraft:the_nether",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::Overworld => "OW",
            Self::Nether => "Nether",
        }
    }

    pub fn y_max(self) -> i32 {
        match self {
            Self::Overworld => 16,
            Self::Nether => 35,
        }
    }

    pub fn parameters(self) -> (f64, f64) {
        match self {
            Self::Overworld => (0.0025, 0.05),
            Self::Nether => (0.0018, 0.045),
        }
    }

    /// `(d_rock, d_vein)` log-likelihood steps for the Wald CUSUM statistic.
    pub fn scores(self) -> (f64, f64) {
        let (p0, p1) = self.parameters();
        (((1.0 - p1) / (1.0 - p0)).ln(), (p1 / p0).ln())
    }
}

/// Strip blockstate properties (`minecraft:stone[...]` -> `minecraft:stone`).
pub fn block_id(state: &str) -> &str {
    state.split('[').next().unwrap_or(state)
}

pub fn is_air(id: &str) -> bool {
    matches!(
        id,
        "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
    )
}

pub fn is_target_ore(dim: Dimension, id: &str) -> bool {
    match dim {
        Dimension::Overworld => {
            matches!(
                id,
                "minecraft:diamond_ore" | "minecraft:deepslate_diamond_ore"
            )
        }
        Dimension::Nether => id == "minecraft:ancient_debris",
    }
}

pub fn is_underground_rock(dim: Dimension, id: &str) -> bool {
    match dim {
        Dimension::Overworld => matches!(
            id,
            "minecraft:stone"
                | "minecraft:deepslate"
                | "minecraft:tuff"
                | "minecraft:granite"
                | "minecraft:diorite"
                | "minecraft:andesite"
                | "minecraft:gravel"
                | "minecraft:dirt"
                | "minecraft:cobbled_deepslate"
                | "minecraft:cobblestone"
                | "minecraft:calcite"
                | "minecraft:dripstone_block"
                | "minecraft:smooth_basalt"
                | "minecraft:sculk"
                | "minecraft:moss_block"
                | "minecraft:clay"
                | "minecraft:sand"
                | "minecraft:iron_ore"
                | "minecraft:deepslate_iron_ore"
                | "minecraft:coal_ore"
                | "minecraft:deepslate_coal_ore"
                | "minecraft:copper_ore"
                | "minecraft:deepslate_copper_ore"
                | "minecraft:gold_ore"
                | "minecraft:deepslate_gold_ore"
                | "minecraft:redstone_ore"
                | "minecraft:deepslate_redstone_ore"
                | "minecraft:lapis_ore"
                | "minecraft:deepslate_lapis_ore"
                | "minecraft:emerald_ore"
                | "minecraft:deepslate_emerald_ore"
        ),
        Dimension::Nether => matches!(
            id,
            "minecraft:netherrack"
                | "minecraft:blackstone"
                | "minecraft:basalt"
                | "minecraft:soul_sand"
                | "minecraft:soul_soil"
                | "minecraft:gravel"
                | "minecraft:magma_block"
                | "minecraft:nether_quartz_ore"
                | "minecraft:nether_gold_ore"
        ),
    }
}

/// Blocks that keep an ore face concealed. Everything else (`air`, `cave_air`, `water`, `lava`,
/// `glow_lichen`, `rail`, `torch`, fences, etc.) exposes the vein.
pub fn is_solid_opaque_terrain(id: &str) -> bool {
    matches!(
        id,
        "minecraft:stone"
            | "minecraft:deepslate"
            | "minecraft:tuff"
            | "minecraft:granite"
            | "minecraft:diorite"
            | "minecraft:andesite"
            | "minecraft:dirt"
            | "minecraft:gravel"
            | "minecraft:sand"
            | "minecraft:clay"
            | "minecraft:calcite"
            | "minecraft:smooth_basalt"
            | "minecraft:amethyst_block"
            | "minecraft:budding_amethyst"
            | "minecraft:bedrock"
            | "minecraft:obsidian"
            | "minecraft:crying_obsidian"
            | "minecraft:coal_ore"
            | "minecraft:deepslate_coal_ore"
            | "minecraft:iron_ore"
            | "minecraft:deepslate_iron_ore"
            | "minecraft:copper_ore"
            | "minecraft:deepslate_copper_ore"
            | "minecraft:gold_ore"
            | "minecraft:deepslate_gold_ore"
            | "minecraft:redstone_ore"
            | "minecraft:deepslate_redstone_ore"
            | "minecraft:lapis_ore"
            | "minecraft:deepslate_lapis_ore"
            | "minecraft:diamond_ore"
            | "minecraft:deepslate_diamond_ore"
            | "minecraft:emerald_ore"
            | "minecraft:deepslate_emerald_ore"
            | "minecraft:raw_iron_block"
            | "minecraft:raw_copper_block"
            | "minecraft:infested_stone"
            | "minecraft:infested_deepslate"
            | "minecraft:moss_block"
            | "minecraft:sculk"
            | "minecraft:dripstone_block"
            | "minecraft:netherrack"
            | "minecraft:basalt"
            | "minecraft:blackstone"
            | "minecraft:soul_sand"
            | "minecraft:soul_soil"
            | "minecraft:magma_block"
            | "minecraft:nether_quartz_ore"
            | "minecraft:nether_gold_ore"
            | "minecraft:ancient_debris"
            | "minecraft:crimson_nylium"
            | "minecraft:warped_nylium"
            | "minecraft:nether_bricks"
            | "minecraft:polished_blackstone_bricks"
            | "minecraft:gilded_blackstone"
            | "minecraft:cobblestone"
            | "minecraft:mossy_cobblestone"
            | "minecraft:cobbled_deepslate"
            | "minecraft:deepslate_bricks"
            | "minecraft:deepslate_tiles"
            | "minecraft:polished_deepslate"
            | "minecraft:stone_bricks"
            | "minecraft:oak_planks"
            | "minecraft:dark_oak_planks"
            | "minecraft:terracotta"
            | "minecraft:mud"
            | "minecraft:packed_mud"
    )
}

pub type CoordKey = (Dimension, [i32; 3]);

/// Bounded FIFO coordinate set so tracked ore placements and veins never grow unbounded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoundedCoords {
    set: HashSet<CoordKey>,
    order: VecDeque<CoordKey>,
}

impl BoundedCoords {
    pub fn contains(&self, key: &CoordKey) -> bool {
        self.set.contains(key)
    }

    pub fn insert(&mut self, key: CoordKey) -> bool {
        if !self.set.insert(key) {
            return false;
        }
        self.order.push_back(key);
        while self.order.len() > MAX_TRACKED_COORDS {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }
}

impl Serialize for BoundedCoords {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let items: Vec<&CoordKey> = self.order.iter().collect();
        items.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for BoundedCoords {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let items = Vec::<CoordKey>::deserialize(deserializer)?;
        let mut out = Self::default();
        for item in items {
            out.insert(item);
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastVein {
    pub dimension: Dimension,
    pub position: [i32; 3],
    pub at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DimScore {
    pub cusum: f64,
    pub max_cusum: f64,
    pub rock_broken: u64,
    pub buried_veins: u64,
    pub exposed_veins: u64,
    pub last_vein: Option<LastVein>,
    #[serde(skip_serializing_if = "pattern::Pattern::empty")]
    pub pattern: pattern::Pattern,
    pub alert_watermark: f64,
    pub last_alert_ms: i64,
}

impl DimScore {
    pub fn blocks_per_buried_vein(&self) -> Option<f64> {
        (self.buried_veins > 0).then(|| self.rock_broken as f64 / self.buried_veins as f64)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayerRecord {
    pub name: String,
    /// When mining was last recorded, in Unix milliseconds. The oldest records go first.
    pub seen: i64,
    pub overworld: DimScore,
    pub nether: DimScore,
    #[serde(skip_serializing_if = "crate::aim::Report::empty")]
    pub aim: crate::aim::Report,
    #[serde(skip_serializing_if = "crate::decision::Report::empty")]
    pub decisions: crate::decision::Report,
}

impl PlayerRecord {
    pub fn dim_mut(&mut self, dim: Dimension) -> &mut DimScore {
        match dim {
            Dimension::Overworld => &mut self.overworld,
            Dimension::Nether => &mut self.nether,
        }
    }

    pub fn peak_cusum(&self) -> f64 {
        self.overworld.max_cusum.max(self.nether.max_cusum)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct XrayState {
    /// Shared with the snapshot being written, so that taking one copies no record.
    pub players: HashMap<String, Arc<PlayerRecord>>,
    pub placed_targets: BoundedCoords,
    pub counted_targets: BoundedCoords,
    pub aim_placed: BoundedCoords,
    pub compared: BoundedCoords,
    pub compared_side: BoundedCoords,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    pub player: u128,
    pub dimension: Dimension,
    pub cusum: f64,
    pub max_cusum: f64,
    pub buried_veins: u64,
    pub rock_broken: u64,
    pub position: [i32; 3],
}

#[derive(Clone, Copy, Debug)]
pub struct Thresholds {
    pub alert_threshold: f64,
    pub repeat_step: f64,
    pub cooldown_ms: i64,
}

/// Flood-fill a connected target-ore vein starting at `seed` (26-connected, capped at
/// `MAX_VEIN_BLOCKS`).
pub fn flood_vein<F>(dim: Dimension, seed: [i32; 3], mut read_block: F) -> Vec<[i32; 3]>
where
    F: FnMut([i32; 3]) -> Option<String>,
{
    let mut vein = Vec::with_capacity(8);
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(seed);
    queue.push_back(seed);
    while let Some(cur) = queue.pop_front() {
        vein.push(cur);
        if vein.len() >= MAX_VEIN_BLOCKS {
            break;
        }
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    let nb = [cur[0] + dx, cur[1] + dy, cur[2] + dz];
                    if !visited.insert(nb) {
                        continue;
                    }
                    if let Some(id) = read_block(nb)
                        && is_target_ore(dim, &id)
                    {
                        queue.push_back(nb);
                    }
                }
            }
        }
    }
    vein
}

/// Inspect the 6 orthogonal neighbors of a broken underground rock block `broken_pos`.
/// Returns every adjacent target-ore vein as `(vein_coords, exposed)`, where `exposed` is `true`
/// if any block of the vein touches a non-solid/unloaded block other than `broken_pos`.
pub fn discover_adjacent_veins<F>(
    dim: Dimension,
    broken_pos: [i32; 3],
    mut read_block: F,
) -> Vec<(Vec<[i32; 3]>, bool)>
where
    F: FnMut([i32; 3]) -> Option<String>,
{
    let mut seeds = Vec::new();
    for [dx, dy, dz] in ORTHO_DIRS {
        let nb = [broken_pos[0] + dx, broken_pos[1] + dy, broken_pos[2] + dz];
        if let Some(id) = read_block(nb)
            && is_target_ore(dim, &id)
        {
            seeds.push(nb);
        }
    }
    if seeds.is_empty() {
        return Vec::new();
    }

    let mut claimed = HashSet::new();
    let mut found = Vec::new();
    for seed in seeds {
        if claimed.contains(&seed) {
            continue;
        }
        let vein = flood_vein(dim, seed, &mut read_block);
        let vein_set: HashSet<[i32; 3]> = vein.iter().copied().collect();
        claimed.extend(vein.iter().copied());

        let mut exposed = false;
        'outer: for &pos in &vein {
            for [dx, dy, dz] in ORTHO_DIRS {
                let nb = [pos[0] + dx, pos[1] + dy, pos[2] + dz];
                if nb == broken_pos || vein_set.contains(&nb) {
                    continue;
                }
                match read_block(nb) {
                    Some(id) if is_solid_opaque_terrain(&id) => {}
                    _ => {
                        exposed = true;
                        break 'outer;
                    }
                }
            }
        }
        found.push((vein, exposed));
    }
    found
}

pub struct RockBreak<'a> {
    pub position: [i32; 3],
    pub at: i64,
    pub veins: &'a [(Vec<[i32; 3]>, bool)],
    pub sealed_faces: Option<u8>,
}

impl XrayState {
    pub fn record(&self, uuid: u128) -> Option<&PlayerRecord> {
        self.players.get(&store::uuid_string(uuid)).map(|r| &**r)
    }

    /// The record under `key`, made if missing.
    pub fn player_mut(&mut self, key: String) -> &mut PlayerRecord {
        Arc::make_mut(self.players.entry(key).or_default())
    }

    pub fn get_player_mut(&mut self, key: &str) -> Option<&mut PlayerRecord> {
        self.players.get_mut(key).map(Arc::make_mut)
    }

    pub fn set_name(&mut self, uuid: u128, name: &str) {
        if let Some(rec) = self.get_player_mut(&store::uuid_string(uuid)) {
            rec.name = name.to_owned();
        }
    }

    pub fn reset(&mut self, uuid: u128) -> bool {
        self.players.remove(&store::uuid_string(uuid)).is_some()
    }

    /// Drops the least recently seen records over `max`, except those `keep` holds on to.
    pub fn trim(&mut self, max: usize, keep: impl Fn(&str, &PlayerRecord) -> bool) {
        let Some(excess) = self.players.len().checked_sub(max).filter(|&n| n > 0) else {
            return;
        };
        let mut oldest: Vec<_> = self.players.iter().collect();
        oldest.sort_unstable_by_key(|(id, record)| (record.seen, *id));
        // `keep` looks through a record, so only the oldest are asked about.
        let dropped: Vec<String> = oldest
            .into_iter()
            .filter(|(id, record)| !keep(id, record))
            .take(excess)
            .map(|(id, _)| id.clone())
            .collect();
        for id in dropped {
            self.players.remove(&id);
        }
    }

    pub fn mark_target_placed(&mut self, dim: Dimension, position: [i32; 3]) {
        self.placed_targets.insert((dim, position));
    }

    /// Record a direct target-ore break (exposed cave ore or already-discovered vein): marks the
    /// vein counted so later rock breaks nearby cannot double-count it, without adding CUSUM.
    pub fn direct_target_break(&mut self, dim: Dimension, vein: &[[i32; 3]]) {
        for &pos in vein.iter().take(MAX_VEIN_BLOCKS) {
            if !self.placed_targets.contains(&(dim, pos)) {
                self.counted_targets.insert((dim, pos));
            }
        }
    }

    /// Apply one underground solid-block break and any adjacent target-ore veins uncovered by it.
    /// Returns a silent staff alert if the player crossed a new alert watermark and passed cooldown.
    pub fn rock_break(
        &mut self,
        player: u128,
        dim: Dimension,
        rock: RockBreak<'_>,
        thresholds: Thresholds,
    ) -> Option<Alert> {
        let RockBreak {
            position: broken_pos,
            at: now_ms,
            veins,
            sealed_faces,
        } = rock;
        let (d_rock, d_vein) = dim.scores();
        let key = store::uuid_string(player);
        let rec = Arc::make_mut(self.players.entry(key).or_default());
        rec.seen = now_ms;
        let score = rec.dim_mut(dim);
        score.cusum = (score.cusum + d_rock).max(0.0);
        score.rock_broken = score.rock_broken.saturating_add(1);

        let previous = score.last_vein.as_ref().map(|vein| vein.position);
        let mut newly_buried = false;
        let mut separate = false;
        let mut alert_pos = broken_pos;
        for (vein, exposed) in veins {
            let mut any_fresh = false;
            let mut any_placed = false;
            let mut already_counted = false;
            for &pos in vein.iter().take(MAX_VEIN_BLOCKS) {
                let ck = (dim, pos);
                if self.placed_targets.contains(&ck) {
                    any_placed = true;
                } else if self.counted_targets.contains(&ck) {
                    already_counted = true;
                } else {
                    any_fresh = true;
                }
            }
            if !any_fresh || any_placed || already_counted {
                for &pos in vein.iter().take(MAX_VEIN_BLOCKS) {
                    if !self.placed_targets.contains(&(dim, pos)) {
                        self.counted_targets.insert((dim, pos));
                    }
                }
                continue;
            }
            for &pos in vein.iter().take(MAX_VEIN_BLOCKS) {
                self.counted_targets.insert((dim, pos));
            }
            if *exposed {
                score.exposed_veins = score.exposed_veins.saturating_add(1);
            } else {
                newly_buried = true;
                alert_pos = vein[0];
                separate |= previous.is_none_or(|last| {
                    last.into_iter()
                        .zip(alert_pos)
                        .map(|(a, b)| (f64::from(a) - f64::from(b)).powi(2))
                        .sum::<f64>()
                        > 4.0_f64.powi(2)
                });
                score.buried_veins = score.buried_veins.saturating_add(1);
                score.cusum = (score.cusum + d_vein).max(0.0);
                score.max_cusum = score.max_cusum.max(score.cusum);
                score.last_vein = Some(LastVein {
                    dimension: dim,
                    position: vein[0],
                    at: now_ms,
                });
            }
        }

        if let Some(faces) = sealed_faces {
            // One success per break. Adjacent pockets can belong to a single
            // deposit even when their ore blocks are disconnected.
            score.pattern.observe(dim, broken_pos[1], faces, separate);
        }
        if !newly_buried {
            return None;
        }
        let step = thresholds.repeat_step.max(1.0);
        let next_mark = thresholds.alert_threshold + score.alert_watermark * step;
        let cooled = score.last_alert_ms == 0
            || now_ms.saturating_sub(score.last_alert_ms) >= thresholds.cooldown_ms;
        if score.cusum >= thresholds.alert_threshold && score.cusum >= next_mark && cooled {
            score.alert_watermark =
                ((score.cusum - thresholds.alert_threshold) / step).floor() + 1.0;
            score.last_alert_ms = now_ms;
            return Some(Alert {
                player,
                dimension: dim,
                cusum: score.cusum,
                max_cusum: score.max_cusum,
                buried_veins: score.buried_veins,
                rock_broken: score.rock_broken,
                position: alert_pos,
            });
        }
        None
    }

    /// Ranked rows for `/staff xray`: `(uuid_str, record)` sorted by highest peak CUSUM first.
    pub fn ranked(&self) -> Vec<(&str, &PlayerRecord)> {
        let mut rows: Vec<(&str, &PlayerRecord)> = self
            .players
            .iter()
            .filter(|(_, rec)| rec.peak_cusum() > 0.0)
            .map(|(u, r)| (u.as_str(), &**r))
            .collect();
        rows.sort_by(|a, b| {
            b.1.peak_cusum()
                .total_cmp(&a.1.peak_cusum())
                .then_with(|| a.1.name.cmp(&b.1.name))
        });
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT_THRESHOLDS: Thresholds = Thresholds {
        alert_threshold: 15.0,
        repeat_step: 15.0,
        cooldown_ms: 0,
    };

    fn vein(base_x: i32) -> Vec<[i32; 3]> {
        vec![
            [base_x, -50, 0],
            [base_x, -50, 1],
            [base_x, -49, 0],
            [base_x, -49, 1],
        ]
    }

    #[test]
    fn records_over_the_bound_drop_oldest_first_and_spare_the_kept() {
        let mut s = XrayState::default();
        for seen in 1..=5 {
            let record = s.player_mut(seen.to_string());
            record.seen = seen;
        }
        s.trim(3, |id, _| id == "1");
        let mut left: Vec<&str> = s.players.keys().map(String::as_str).collect();
        left.sort_unstable();
        assert_eq!(left, ["1", "4", "5"]);
    }

    #[test]
    fn exposed_cave_veins_score_zero() {
        let mut s = XrayState::default();
        for i in 0..10 {
            let alert = s.rock_break(
                1,
                Dimension::Overworld,
                RockBreak {
                    position: [i * 10, -50, -1],
                    at: i64::from(i) * 1000,
                    veins: &[(vein(i * 10), true)],
                    sealed_faces: Some(4),
                },
                DEFAULT_THRESHOLDS,
            );
            assert!(alert.is_none());
        }
        let ow = &s.record(1).unwrap().overworld;
        assert_eq!(ow.cusum, 0.0);
        assert_eq!(ow.max_cusum, 0.0);
        assert_eq!(ow.buried_veins, 0);
        assert_eq!(ow.exposed_veins, 10);
    }

    #[test]
    fn buried_vein_counted_once_and_triggers_alert_at_threshold() {
        let mut s = XrayState::default();
        let mut alerts = Vec::new();
        for i in 0..50 {
            let veins = if i % 8 == 0 && i / 8 < 6 {
                vec![(vein(i * 10), false)]
            } else {
                Vec::new()
            };
            if let Some(a) = s.rock_break(
                1,
                Dimension::Overworld,
                RockBreak {
                    position: [i * 10, -50, -1],
                    at: i64::from(i) * 1000,
                    veins: &veins,
                    sealed_faces: Some(4),
                },
                DEFAULT_THRESHOLDS,
            ) {
                alerts.push(a);
            }
        }
        // Re-breaking adjacent rock next to the same 4-block vein must not double-count.
        let dup = s.rock_break(
            1,
            Dimension::Overworld,
            RockBreak {
                position: [0, -50, 2],
                at: 99_000,
                veins: &[(vein(0), false)],
                sealed_faces: Some(4),
            },
            DEFAULT_THRESHOLDS,
        );
        assert!(dup.is_none());

        let ow = &s.record(1).unwrap().overworld;
        assert_eq!(ow.buried_veins, 6);
        assert!(ow.cusum >= 15.0);
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].cusum >= 15.0);

        // Next 5 buried veins cross 30.0 and emit exactly one repeat alert.
        for j in 6..11 {
            if let Some(a) = s.rock_break(
                1,
                Dimension::Overworld,
                RockBreak {
                    position: [j * 100, -50, -1],
                    at: 100_000 + i64::from(j) * 1000,
                    veins: &[(vein(j * 100), false)],
                    sealed_faces: Some(4),
                },
                DEFAULT_THRESHOLDS,
            ) {
                alerts.push(a);
            }
        }
        assert_eq!(alerts.len(), 2);
        assert!(alerts[1].cusum >= 30.0);
    }

    #[test]
    fn silk_touch_placed_ore_is_ignored() {
        let mut s = XrayState::default();
        let v = vein(10);
        s.mark_target_placed(Dimension::Overworld, v[0]);
        let alert = s.rock_break(
            1,
            Dimension::Overworld,
            RockBreak {
                position: [10, -50, -1],
                at: 1000,
                veins: &[(v, false)],
                sealed_faces: Some(4),
            },
            DEFAULT_THRESHOLDS,
        );
        assert!(alert.is_none());
        let ow = &s.record(1).unwrap().overworld;
        assert_eq!(ow.buried_veins, 0);
        assert_eq!(ow.cusum, 0.0);
    }

    #[test]
    fn legit_strip_mining_stays_far_below_threshold() {
        let mut s = XrayState::default();
        let mut alerts = 0;
        for i in 0..5000 {
            let veins = if i > 0 && i % 333 == 0 {
                vec![(vein(i * 10), false)]
            } else {
                Vec::new()
            };
            if s.rock_break(
                2,
                Dimension::Overworld,
                RockBreak {
                    position: [i, -58, 0],
                    at: i64::from(i) * 500,
                    veins: &veins,
                    sealed_faces: Some(4),
                },
                DEFAULT_THRESHOLDS,
            )
            .is_some()
            {
                alerts += 1;
            }
        }
        let ow = &s.record(2).unwrap().overworld;
        assert_eq!(ow.buried_veins, 15);
        assert!(ow.max_cusum < 10.0, "max_cusum was {}", ow.max_cusum);
        assert_eq!(alerts, 0);
    }

    #[test]
    fn nether_ancient_debris_tracks_independently() {
        let mut s = XrayState::default();
        s.rock_break(
            3,
            Dimension::Nether,
            RockBreak {
                position: [0, 15, -1],
                at: 1000,
                veins: &[(vec![[0, 15, 0], [0, 15, 1]], false)],
                sealed_faces: Some(4),
            },
            DEFAULT_THRESHOLDS,
        );
        let rec = s.record(3).unwrap();
        assert_eq!(rec.overworld.buried_veins, 0);
        assert_eq!(rec.overworld.cusum, 0.0);
        assert_eq!(rec.nether.buried_veins, 1);
        assert!(rec.nether.cusum > 3.1 && rec.nether.cusum < 3.3);
    }

    #[test]
    fn one_separate_vein_suffices_even_when_a_nearby_vein_is_last() {
        let mut state = XrayState::default();
        for (x, veins) in [
            (-1, vec![(vein(0), false)]),
            (4, vec![(vein(5), false), (vein(3), false)]),
        ] {
            state.rock_break(
                1,
                Dimension::Overworld,
                RockBreak {
                    position: [x, -50, 0],
                    at: 1,
                    veins: &veins,
                    sealed_faces: (x == 4).then_some(4),
                },
                DEFAULT_THRESHOLDS,
            );
        }
        let score = &state.record(1).unwrap().overworld;
        assert_eq!(score.pattern.rocks, 1);
        assert!(score.pattern.peak_bits > 0.);
        assert_eq!(score.last_vein.as_ref().unwrap().position, [3, -50, 0]);
    }

    #[test]
    fn clustered_discoveries_and_control_misses_do_not_raise_review() {
        let mut state = XrayState::default();
        for i in 0..4000 {
            let veins = if i < 10 || i % 333 == 0 {
                vec![(vein(i * 3), false)]
            } else {
                Vec::new()
            };
            state.rock_break(
                1,
                Dimension::Overworld,
                RockBreak {
                    position: [i * 3, -50, -1],
                    at: i64::from(i),
                    veins: &veins,
                    sealed_faces: Some(4),
                },
                DEFAULT_THRESHOLDS,
            );
        }
        let score = &state.record(1).unwrap().overworld;
        assert!(score.max_cusum >= 15.0);
        assert!(!score.pattern.crossed());
    }

    #[test]
    fn spaced_finds_can_reach_review_without_a_cusum_alert() {
        let mut state: XrayState =
            serde_json::from_str(r#"{"players":{"00000000-0000-0000-0000-000000000001":{"overworld":{"rock_broken":100}}}}"#).unwrap();
        let prior = &state.record(1).unwrap().overworld;
        assert_eq!(prior.rock_broken, 100);
        assert!(prior.pattern.empty());
        for i in 0..3000 {
            let veins = if i % 80 == 0 {
                vec![(vein(i), false)]
            } else {
                Vec::new()
            };
            let alert = state.rock_break(
                1,
                Dimension::Overworld,
                RockBreak {
                    position: [i, -50, -1],
                    at: i64::from(i),
                    veins: &veins,
                    sealed_faces: Some(4),
                },
                DEFAULT_THRESHOLDS,
            );
            assert!(alert.is_none());
        }
        assert!(state.record(1).unwrap().overworld.pattern.crossed());
        assert!(state.reset(1));
        assert!(state.record(1).is_none());
    }

    #[test]
    fn persistence_round_trip() {
        let mut s = XrayState::default();
        s.mark_target_placed(Dimension::Overworld, [5, -50, 5]);
        s.rock_break(
            7,
            Dimension::Overworld,
            RockBreak {
                position: [42, -50, -1],
                at: 12345,
                veins: &[(vein(42), false)],
                sealed_faces: Some(4),
            },
            DEFAULT_THRESHOLDS,
        );
        s.set_name(7, "Persisted");
        let bytes = serde_json::to_vec(&s).unwrap();
        let restored: XrayState = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(s, restored);
    }

    #[test]
    fn neighbor_exposure_distinguishes_buried_from_cave_air_water_lava() {
        let mut world: HashMap<[i32; 3], &str> = HashMap::new();
        for x in -3..=3 {
            for y in -53..=-47 {
                for z in -3..=3 {
                    world.insert([x, y, z], "minecraft:deepslate");
                }
            }
        }
        world.insert([0, -50, 0], "minecraft:deepslate_diamond_ore");
        world.insert([1, -50, 0], "minecraft:deepslate_diamond_ore");
        // Player breaks [0, -50, -1] (already air in post-break world).
        world.insert([0, -50, -1], "minecraft:air");

        let buried = discover_adjacent_veins(Dimension::Overworld, [0, -50, -1], |p| {
            world.get(&p).map(|s| (*s).to_owned())
        });
        assert_eq!(buried.len(), 1);
        assert_eq!(buried[0].0.len(), 2);
        assert!(!buried[0].1, "solid wall around vein must be buried");

        for exposer in [
            "minecraft:cave_air",
            "minecraft:water",
            "minecraft:lava",
            "minecraft:glow_lichen",
        ] {
            world.insert([1, -50, 1], exposer);
            let exposed = discover_adjacent_veins(Dimension::Overworld, [0, -50, -1], |p| {
                world.get(&p).map(|s| (*s).to_owned())
            });
            assert_eq!(exposed.len(), 1);
            assert!(exposed[0].1, "{exposer} must classify vein as exposed");
        }
    }
}
