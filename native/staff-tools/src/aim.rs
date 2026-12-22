//! Review-only evidence for sustained aim at ore before mining it.
pub mod geometry;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, VecDeque};

use mod_api::{GameMode, LevelHost, PlayerRef, ServerHost};
use serde::{Deserialize, Serialize};

use self::geometry::{Block, Cell, HISTORY, INTERVAL, Pose, center, distance_sq};
use crate::{
    decision, state, store,
    xray::{self, Dimension},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ore {
    Coal,
    Iron,
    Copper,
    Gold,
    Redstone,
    Lapis,
    Diamond,
    Emerald,
    Quartz,
    NetherGold,
    Debris,
}

impl Ore {
    pub(crate) fn parse(dim: Dimension, id: &str) -> Option<Self> {
        let name = id.strip_prefix("minecraft:")?;
        match dim {
            Dimension::Nether => match name {
                "ancient_debris" => Some(Self::Debris),
                "nether_quartz_ore" => Some(Self::Quartz),
                "nether_gold_ore" => Some(Self::NetherGold),
                _ => None,
            },
            Dimension::Overworld => match name.strip_prefix("deepslate_").unwrap_or(name) {
                "coal_ore" => Some(Self::Coal),
                "iron_ore" => Some(Self::Iron),
                "copper_ore" => Some(Self::Copper),
                "gold_ore" => Some(Self::Gold),
                "redstone_ore" => Some(Self::Redstone),
                "lapis_ore" => Some(Self::Lapis),
                "diamond_ore" => Some(Self::Diamond),
                "emerald_ore" => Some(Self::Emerald),
                _ => None,
            },
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NetherGold => "Nether gold",
            Self::Debris => "Debris",
            Self::Quartz => "Quartz",
            Self::Coal => "Coal",
            Self::Iron => "Iron",
            Self::Copper => "Copper",
            Self::Gold => "Gold",
            Self::Redstone => "Redstone",
            Self::Lapis => "Lapis",
            Self::Diamond => "Diamond",
            Self::Emerald => "Emerald",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub time: i64,
    pub ore: Ore,
    pub pos: Block,
    pub turn: u16,
    pub error_tenths: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub finds: BTreeMap<Ore, u32>,
    pub recent: VecDeque<Hit>,
}

impl Report {
    pub fn empty(&self) -> bool {
        self.finds.is_empty()
    }

    pub fn repeated(&self, now: i64) -> bool {
        self.recent.len() == 3 && (0..=3_600_000).contains(&now.saturating_sub(self.recent[0].time))
    }

    fn record(&mut self, ore: Ore) {
        let count = self.finds.entry(ore).or_default();
        *count = count.saturating_add(1);
    }

    fn add_hit(&mut self, hit: Hit) {
        if self.recent.len() == 3 {
            self.recent.pop_front();
        }
        self.recent.push_back(hit);
    }
}

#[derive(Default)]
struct Track {
    dim: Dimension,
    poses: VecDeque<Pose>,
    finds: VecDeque<(u64, Ore, Block)>,
    used_through: Option<u64>,
    dig: Option<Dig>,
}

#[derive(Clone, Copy)]
struct Dig {
    start: Block,
    last: Block,
    pose: Pose,
    rocks: u32,
}

impl Track {
    fn push(&mut self, dim: Dimension, pose: Pose) {
        if let Some(last) = self.poses.back() {
            if dim != self.dim
                || pose.tick > last.tick + INTERVAL
                || distance_sq(last.eye, pose.eye) > 16.
            {
                *self = Self::default();
            } else if pose.tick <= last.tick {
                return;
            }
        }
        self.dim = dim;
        let capacity = (HISTORY / INTERVAL) as usize;
        if self.poses.is_empty() {
            self.poses.reserve_exact(capacity);
        }
        if self.poses.len() == capacity {
            self.poses.pop_front();
        }
        self.poses.push_back(pose);
    }

    fn in_reach(&self, tick: u64, dim: Dimension, p: Block) -> bool {
        dim == self.dim
            && self.poses.back().is_some_and(|last| {
                tick <= last.tick + INTERVAL && distance_sq(last.eye, center(p)) <= 36.
            })
    }

    fn dig(&mut self, p: Block) {
        let Some(&pose) = self.poses.back() else {
            return;
        };
        if let Some(dig) = &mut self.dig
            && distance_sq(center(dig.last), center(p)) <= 36.
            && dig.pose.tick + HISTORY > pose.tick
        {
            dig.last = p;
            dig.rocks += 1;
        } else {
            self.dig = Some(Dig {
                start: p,
                last: p,
                pose,
                rocks: 1,
            });
        }
    }

    // Group nearby consecutive breaks. Advancing the footprint with each
    // block also deduplicates long coal seams.
    fn first_break(&mut self, tick: u64, dim: Dimension, ore: Ore, p: Block) -> bool {
        if !self.in_reach(tick, dim, p) {
            return false;
        }
        let nearby = self.finds.iter().rev().any(|&(at, kind, other)| {
            kind == ore && tick <= at + 1200 && distance_sq(center(other), center(p)) <= 25.
        });
        if self.finds.len() == 32 {
            self.finds.pop_front();
        }
        self.finds.push_back((tick, ore, p));
        !nearby
    }
}

#[derive(Default)]
pub struct Monitor {
    tracks: HashMap<u128, Track>,
    edits: VecDeque<Edit>,
    lost_through: Option<u64>,
}

struct Edit {
    tick: u64,
    dim: Dimension,
    pos: Block,
    removed_solid: bool,
    ore: Option<Ore>,
}

impl Monitor {
    pub fn in_reach(&self, uuid: u128, tick: u64, dim: Dimension, p: Block) -> bool {
        self.tracks
            .get(&uuid)
            .is_some_and(|t| t.in_reach(tick, dim, p))
    }

    pub fn forget(&mut self, uuid: u128) {
        self.tracks.remove(&uuid);
    }

    fn edit(&mut self, edit: Edit) {
        while self
            .edits
            .front()
            .is_some_and(|e| e.tick + HISTORY < edit.tick)
        {
            self.edits.pop_front();
        }
        if self.edits.len() == 2048 {
            self.lost_through = self.edits.pop_front().map(|old| old.tick);
        }
        self.edits.push_back(edit);
    }

    fn candidate(&self, uuid: u128, pos: Block, ore: Ore) -> Option<Candidate> {
        let track = self.tracks.get(&uuid)?;
        let poses = &track.poses;
        let window = geometry::tracking(poses, pos, track.used_through)?;
        let changes = self.reconstruct(track, pos, ore, poses[window.end].tick)?;
        Some(Candidate {
            poses: poses.clone(),
            window,
            changes,
        })
    }

    fn reconstruct(
        &self,
        track: &Track,
        pos: Block,
        ore: Ore,
        end: u64,
    ) -> Option<HashMap<Block, Cell>> {
        let start = track.poses.front()?.tick;
        if self.lost_through.is_some_and(|t| t >= start) {
            return None;
        }
        // Only count opaque blocks present throughout the lookback. Restore
        // later excavation, but never trust a player-built wall as evidence.
        let mut changes = HashMap::new();
        for edit in self.edits.iter().rev().take_while(|e| e.tick >= start) {
            if edit.dim == track.dim && distance_sq(center(pos), center(edit.pos)) <= 32. * 32. {
                if !edit.removed_solid || edit.tick <= end {
                    changes.insert(edit.pos, Cell::Open);
                } else {
                    changes.entry(edit.pos).or_insert(if edit.ore == Some(ore) {
                        Cell::Vein
                    } else {
                        Cell::Solid
                    });
                }
            }
        }
        Some(changes)
    }

    fn route(&self, uuid: u128, pos: Block, ore: Ore, dig: Dig) -> Option<Route> {
        let track = self.tracks.get(&uuid)?;
        if distance_sq(center(dig.last), center(pos)) > 36. {
            return None;
        }
        let end = track.poses.iter().position(|p| p.tick == dig.pose.tick)?;
        let changes = self.reconstruct(track, pos, ore, dig.pose.tick)?;
        Some(Route {
            dig,
            poses: track.poses.range(..=end).copied().collect(),
            changes,
        })
    }
}

struct Route {
    dig: Dig,
    poses: VecDeque<Pose>,
    changes: HashMap<Block, Cell>,
}

struct Candidate {
    poses: VecDeque<Pose>,
    window: geometry::Window,
    changes: HashMap<Block, Cell>,
}

pub fn sample(host: &dyn ServerHost, player: PlayerRef, tick: u64) {
    let uuid = player.uuid();
    let entity = player.entity();
    let pose = player
        .dimension(host)
        .and_then(|d| Dimension::from_id(&d.to_string()))
        .zip(entity.eye_position(host))
        .zip(entity.view_vector(host));
    let survival = player.game_mode(host) == Some(GameMode::Survival);
    state::with(|s| {
        let Some(((dim, eye), look)) = pose.filter(|_| {
            survival && !s.vanished(uuid) && !s.in_mode.contains(&uuid) && !s.frozen(uuid)
        }) else {
            s.aim.forget(uuid);
            return;
        };
        if eye.into_iter().chain(look).all(f64::is_finite) {
            s.aim
                .tracks
                .entry(uuid)
                .or_default()
                .push(dim, Pose { tick, eye, look });
        } else {
            s.aim.forget(uuid);
        }
    });
}

fn observe_find(
    s: &mut state::State,
    uuid: u128,
    dim: Dimension,
    pos: Block,
    ore: Ore,
    cfg: &crate::config::Xray,
) -> Option<(Option<Candidate>, Option<Route>)> {
    let tick = s.ticks;
    let dig = s.aim.tracks.get_mut(&uuid)?.dig.take();
    if s.xray.aim_placed.contains(&(dim, pos))
        || s.xray.placed_targets.contains(&(dim, pos))
        || !s
            .aim
            .tracks
            .get_mut(&uuid)?
            .first_break(tick, dim, ore, pos)
    {
        return None;
    }
    let name = s.online_names.get(&uuid)?;
    let record = s.xray.player_mut(store::uuid_string(uuid));
    if record.name != *name {
        record.name.clone_from(name);
    }
    record.seen = crate::store::now_ms();
    s.xray_dirty = true;
    let aim = if cfg.aim_enabled {
        record.aim.record(ore);
        s.aim.candidate(uuid, pos, ore)
    } else {
        None
    };
    let route = dig.and_then(|dig| s.aim.route(uuid, pos, ore, dig));
    Some((aim, route))
}

pub fn changed(
    level: &dyn LevelHost,
    uuid: u128,
    dim: Dimension,
    pos: Block,
    old: &str,
    new: &str,
    cfg: &crate::config::Xray,
) {
    let broken = xray::is_air(new);
    let placed = Ore::parse(dim, new);
    let ore = Ore::parse(dim, old);
    let removed_solid = broken && xray::is_solid_opaque_terrain(old);
    if !removed_solid && !xray::is_solid_opaque_terrain(new) {
        return;
    }
    let mut compare = false;
    let observation = state::with(|s| {
        let tick = s.ticks;
        s.aim.edit(Edit {
            tick,
            dim,
            pos,
            removed_solid,
            ore,
        });
        if placed.is_some() {
            s.xray_dirty |= s.xray.aim_placed.insert((dim, pos));
        }
        if cfg.decisions_enabled
            && broken
            && decision::rock(old)
            && let Some(track) = s.aim.tracks.get_mut(&uuid)
            && track.in_reach(tick, dim, pos)
        {
            track.dig(pos);
            compare = true;
        }
        let ore = ore.filter(|_| broken)?;
        let (aim, route) = observe_find(s, uuid, dim, pos, ore, cfg)?;
        Some((ore, aim, route))
    })
    .flatten();
    if compare {
        decision::inspect(level, uuid, dim, pos, old);
    }
    let Some((ore, candidate, route)) = observation else {
        return;
    };
    let lookup = |changes: &HashMap<Block, Cell>, p| {
        if let Some(&cell) = changes.get(&p) {
            return Some(cell);
        }
        let id = level.state_block(level.block_state(p)?)?;
        Some(if Ore::parse(dim, id) == Some(ore) {
            Cell::Vein
        } else if xray::is_solid_opaque_terrain(id) {
            Cell::Solid
        } else {
            Cell::Open
        })
    };
    if let Some(route) = route
        && geometry::occluded(&route.poses, pos, |p| lookup(&route.changes, p)) == Some(true)
    {
        let approach = decision::Approach {
            time: store::now_ms(),
            dim,
            ore,
            start: route.dig.start,
            end: pos,
            rocks: route.dig.rocks,
            angle: geometry::bearing_error(route.dig.pose, pos),
        };
        state::with(|s| {
            if let Some(record) = s.xray.get_player_mut(&store::uuid_string(uuid)) {
                record.decisions.approach(approach);
                s.xray_dirty = true;
            }
        });
    }
    let Some(candidate) = candidate else { return };
    let hidden = geometry::concealed(&candidate.poses, &candidate.window, pos, |p| {
        lookup(&candidate.changes, p)
    });
    if hidden != Some(true) {
        return;
    }
    let hit = Hit {
        time: store::now_ms(),
        ore,
        pos,
        turn: candidate.window.turn.round() as u16,
        error_tenths: (candidate.window.error * 10.).round() as u16,
    };
    state::with(|s| {
        let Some(track) = s.aim.tracks.get_mut(&uuid) else {
            return;
        };
        track.used_through = Some(s.ticks);
        if let Some(record) = s.xray.get_player_mut(&store::uuid_string(uuid)) {
            record.aim.add_hit(hit);
            s.xray_dirty = true;
        }
    });
}
