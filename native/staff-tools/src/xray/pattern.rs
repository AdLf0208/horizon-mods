//! Optional evidence for staff review. Never changes the live CUSUM or its alerts.
use super::{Dimension, ORTHO_DIRS};
use serde::{Deserialize, Serialize};

pub const REVIEW_BITS: f64 = 20.0;

/// Count adjacent blocks whose other five faces are still closed. Unknown
/// blocks count as solid, so missing terrain cannot make a find look rarer.
pub fn sealed_faces(wall: [i32; 3], mut solid: impl FnMut([i32; 3]) -> bool) -> u8 {
    let offset = |[x, y, z]: [i32; 3], [dx, dy, dz]: [i32; 3]| [x + dx, y + dy, z + dz];
    let mut count = 0;
    for dir in ORTHO_DIRS {
        let block = offset(wall, dir);
        if solid(block)
            && ORTHO_DIRS.iter().all(|&side| {
                let neighbor = offset(block, side);
                neighbor == wall || solid(neighbor)
            })
        {
            count += 1;
        }
    }
    count
}

// Estimated first discoveries per sealed face. Rounded up from blind
// tunnel simulations and earlier SMP histories. Use a floor in sparse bands.
fn face_rate(dim: Dimension, y: i32) -> f64 {
    match dim {
        Dimension::Overworld => match y {
            ..=-49 => 0.00085,
            -48..=-33 => 0.0008,
            -32..=-17 => 0.0007,
            _ => 0.0005,
        },
        Dimension::Nether if (12..=22).contains(&y) => 0.0004,
        Dimension::Nether => 0.00025,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pattern {
    pub rocks: u64,
    slow: f64,
    fast: f64,
    pub peak_bits: f64,
}

impl Pattern {
    pub fn empty(&self) -> bool {
        self.rocks == 0
    }

    pub fn crossed(&self) -> bool {
        self.peak_bits >= REVIEW_BITS
    }

    pub fn observe(&mut self, dim: Dimension, y: i32, faces: u8, hit: bool) {
        // Stop at the first crossing. The displayed value is the evidence
        // at referral, and the accumulators stay finite even on long runs.
        if self.crossed() {
            return;
        }
        self.rocks = self.rocks.saturating_add(1);
        let n = self.rocks as f64;
        let p = f64::from(faces) * face_rate(dim, y);
        // Allocate 1/(n(n+1)) to a run starting at n. These weights sum to
        // one. Omit unspent reserve from the reported evidence.
        let start = 1.0 / (n * (n + 1.0));
        let update = |previous: f64, odds: f64| {
            let gain = if hit && faces > 0 { odds } else { 1.0 };
            (previous + start) * gain / (1.0 + p * (odds - 1.0))
        };
        self.slow = update(self.slow, 4.0);
        self.fast = update(self.fast, 80.0);
        // Split the budget equally over two alternatives and two dimensions.
        self.peak_bits = self.peak_bits.max(((self.slow + self.fast) / 4.0).log2());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_a_side_face_removes_an_opportunity() {
        let wall = [0, -52, 0];
        let open = [[0, -52, -1], [2, -52, 0]];
        assert_eq!(sealed_faces(wall, |p| !open.contains(&p)), 4);
    }

    #[test]
    fn delayed_start_mixture_matches_explicit_likelihoods() {
        let mut pattern = Pattern::default();
        let outcomes = [false, false, true, false, true];
        for hit in outcomes {
            pattern.observe(Dimension::Overworld, -55, 4, hit);
        }
        let mut evidence = 0.0_f64;
        for odds in [4.0_f64, 80.0] {
            for n in 1..=5 {
                let mut value = 1.0 / (n * (n + 1)) as f64;
                for hit in &outcomes[n - 1..] {
                    let p = 0.0034;
                    let q = odds * p / (1.0 - p + odds * p);
                    value *= if *hit { q / p } else { (1.0 - q) / (1.0 - p) };
                }
                evidence += value / 4.0;
            }
        }
        assert!((pattern.peak_bits - evidence.log2()).abs() < 1e-10);
    }
}
