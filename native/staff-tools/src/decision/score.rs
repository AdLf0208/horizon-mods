//! Anytime likelihood ratios for matched choices. The null assumption is a
//! bound on the conditional win probability, not independence of players.
use crate::aim::Ore;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const REVIEW_BITS: f64 = 20.;
const FAMILIES: usize = 11;
// A sensitivity margin for asymmetric terrain. The null permits 50% higher
// odds than the exchangeable 1-in-k model. This assumption needs field audits.
pub fn null(arms: u8) -> f64 {
    1.5 / (1.5 + f64::from(arms - 1))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Process {
    pub trials: u64,
    pub wins: u64,
    pub expected: f64,
    // Reserve plus pairs of constant and previous-win-only strategies.
    wealth: [f64; 17],
    last_win: bool,
}

impl Default for Process {
    fn default() -> Self {
        Self {
            trials: 0,
            wins: 0,
            expected: 0.,
            wealth: [1.; 17],
            last_win: false,
        }
    }
}

impl Process {
    pub fn value(&self) -> f64 {
        self.wealth.iter().sum::<f64>() / self.wealth.len() as f64
    }

    fn observe(&mut self, p: f64, win: bool) {
        // Redistribute a predictable share before each observation. This
        // funds late starts and switches without resetting after a loss.
        let average = self.value();
        let share = 1. / (self.trials as f64 + 1.);
        for capital in &mut self.wealth {
            *capital += share * (average - *capital);
        }
        let mut fraction = 1.;
        for [constant, clustered] in self.wealth[1..].as_chunks_mut::<2>().0 {
            // Alternative q = p + fraction * (1-p). The second strategy
            // bets on clustering, decided strictly from the previous trial.
            let factor = if win {
                1. + fraction * (1. / p - 1.)
            } else {
                1. - fraction
            };
            *constant = (*constant * factor).min(1e100);
            if self.last_win {
                *clustered = (*clustered * factor).min(1e100);
            }
            fraction *= 0.5;
        }
        self.last_win = win;
        self.trials += 1;
        self.wins += u64::from(win);
        self.expected += p;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Score {
    pub all: Process,
    pub ores: BTreeMap<Ore, Process>,
    pub peak_bits: f64,
}

impl Score {
    pub fn bits(&self) -> f64 {
        // Half the budget follows mixed mining, half is split across all
        // families up front. Unobserved families still have unit wealth.
        let unused = FAMILIES.saturating_sub(self.ores.len());
        let sum = self.ores.values().map(Process::value).sum::<f64>() + unused as f64;
        ((self.all.value() + sum / FAMILIES as f64) * 0.5).log2()
    }

    pub fn observe(&mut self, ore: Ore, arms: u8, chosen: bool) {
        let p = null(arms);
        self.all.observe(p, chosen);
        self.ores.entry(ore).or_default().observe(p, chosen);
        self.peak_bits = self.peak_bits.max(self.bits());
    }
}
