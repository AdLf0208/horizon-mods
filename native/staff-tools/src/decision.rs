//! Review-only evidence from blind mining decisions. No punishment or CUSUM hooks.
mod probe;
mod score;
#[cfg(test)]
mod tests;

use crate::aim::{Ore, geometry::Block};
use crate::xray::{Dimension, XrayState};
use crate::{state, store};
use mod_api::LevelHost;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub use probe::rock;
pub use score::REVIEW_BITS;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    pub score: score::Score,
    pub side: score::Score,
    pub recent: VecDeque<Example>,
    pub approaches: VecDeque<Approach>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Example {
    pub time: i64,
    pub dim: Dimension,
    pub wall: Block,
    pub ore: Ore,
    pub arms: u8,
    pub side: bool,
    pub chosen: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Approach {
    pub time: i64,
    pub dim: Dimension,
    pub ore: Ore,
    pub start: Block,
    pub end: Block,
    pub rocks: u32,
    pub angle: u16,
}

impl Report {
    pub fn empty(&self) -> bool {
        self.score.all.trials == 0 && self.side.all.trials == 0 && self.approaches.is_empty()
    }

    // Two overlapping tests. Charge one bit for looking at either peak
    // (union bound), so shared observations never multiply the evidence.
    pub fn peak_bits(&self) -> f64 {
        (self.score.peak_bits.max(self.side.peak_bits) - 1.).max(0.)
    }

    pub fn review(&self) -> bool {
        self.peak_bits() >= REVIEW_BITS
    }

    pub fn approach(&mut self, route: Approach) {
        self.approaches.push_front(route);
        self.approaches.truncate(3);
    }
}

fn record(data: &mut XrayState, uuid: u128, name: &str, example: Example, vein: &[Block]) -> bool {
    let dim = example.dim;
    if vein.iter().any(|&p| {
        let key = (dim, p);
        data.aim_placed.contains(&key)
            || data.placed_targets.contains(&key)
            || data.counted_targets.contains(&key)
    }) {
        return false;
    }
    // A deposit passed during straight mining can later be the reason to
    // turn. Count it at most once in each test, win or miss.
    let fresh = !vein.iter().any(|&p| data.compared.contains(&(dim, p)));
    let side = example.side && !vein.iter().any(|&p| data.compared_side.contains(&(dim, p)));
    if !fresh && !side {
        return false;
    }
    for &p in vein {
        if fresh {
            data.compared.insert((dim, p));
        }
        if side {
            data.compared_side.insert((dim, p));
        }
    }
    let player = data.player_mut(store::uuid_string(uuid));
    if player.name != name {
        name.clone_into(&mut player.name);
    }
    player.seen = example.time;
    let report = &mut player.decisions;
    let previous_peak = report.peak_bits();
    if fresh {
        report
            .score
            .observe(example.ore, example.arms, example.chosen);
    }
    if side {
        report
            .side
            .observe(example.ore, example.arms, example.chosen);
    }
    // Keep the decisions that set new peaks, even after long periods of normal play.
    if report.peak_bits() > previous_peak {
        report.recent.push_front(example);
        report.recent.truncate(3);
    }
    true
}

pub fn inspect(level: &dyn LevelHost, uuid: u128, dim: Dimension, wall: Block, old: &str) {
    // All reads are region-local and outside the shared state lock.
    let Some(choice) = probe::inspect(dim, wall, old, |pos| {
        level.state_block(level.block_state(pos)?)
    }) else {
        return;
    };
    let example = Example {
        time: store::now_ms(),
        dim,
        wall,
        ore: choice.ore,
        arms: choice.arms,
        side: choice.side,
        chosen: choice.chosen,
    };
    state::with(|s| {
        if let Some(name) = s.online_names.get(&uuid)
            && s.aim.in_reach(uuid, s.ticks, dim, wall)
        {
            s.xray_dirty |= record(&mut s.xray, uuid, name, example, &choice.vein);
        }
    });
}
