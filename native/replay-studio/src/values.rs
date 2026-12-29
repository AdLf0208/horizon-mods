//! Keyframed numbers beside the camera path: playback speed and time of day.

use serde::{Deserialize, Serialize};

pub const MIN_SPEED: f64 = 0.01;
pub const MAX_SPEED: f64 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub time_ms: u32,
    pub value: f64,
}

/// Which row of the timeline a point is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// How fast the replay plays: 1 is real time.
    Speed,
    /// The time of day the sky shows, in ticks; past 24000 is the next day.
    Time,
}

impl Row {
    pub fn clamp(self, value: f64) -> f64 {
        match self {
            Row::Speed => value.clamp(MIN_SPEED, MAX_SPEED),
            Row::Time => value.clamp(0.0, 2_400_000.0),
        }
    }

    /// The value one wheel step on: a tenth faster or slower, or a quarter of an hour.
    pub fn step(self, value: f64, steps: f64) -> f64 {
        let value = match self {
            Row::Speed => {
                let v = value * 1.1f64.powf(steps);
                // Real time is easy to come back to.
                if (v - 1.0).abs() < 0.045 { 1.0 } else { v }
            }
            Row::Time => value + 250.0 * steps,
        };
        self.clamp(value)
    }

    pub fn label(self, value: f64) -> String {
        match self {
            Row::Speed => format!("{value:.2}x"),
            Row::Time => {
                let minutes = ((value / 1000.0 + 6.0) * 60.0).round() as i64;
                format!("{:02}:{:02}", minutes / 60 % 24, minutes % 60)
            }
        }
    }
}

/// Puts `point` in time order, over one already at its time. Returns its index.
pub fn insert(points: &mut Vec<Point>, point: Point) -> usize {
    let i = points.partition_point(|p| p.time_ms < point.time_ms);
    if points.get(i).is_some_and(|p| p.time_ms == point.time_ms) {
        points[i] = point;
    } else {
        points.insert(i, point);
    }
    i
}

/// Points as a saved project may hold them, made safe to evaluate.
pub fn tidy(points: &mut Vec<Point>, row: Row) {
    points.retain(|p| p.value.is_finite());
    points.sort_by_key(|p| p.time_ms);
    points.dedup_by_key(|p| p.time_ms);
    for p in points {
        p.value = row.clamp(p.value);
    }
}

/// The value at `t` milliseconds: held outside the points, eased between two of them, never
/// past either (a speed must not dip to nothing between two slow points).
pub fn evaluate(points: &[Point], t: f64) -> Option<f64> {
    let (first, last) = (points.first()?, points.last()?);
    if t <= f64::from(first.time_ms) {
        return Some(first.value);
    }
    if t >= f64::from(last.time_ms) {
        return Some(last.value);
    }
    let i = points.partition_point(|p| f64::from(p.time_ms) <= t) - 1;
    let (a, b) = (points[i], points[i + 1]);
    let u = (t - f64::from(a.time_ms)) / f64::from(b.time_ms - a.time_ms);
    let eased = u * u * (3.0 - 2.0 * u);
    Some(a.value + (b.value - a.value) * eased)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(time_ms: u32, value: f64) -> Point {
        Point { time_ms, value }
    }

    #[test]
    fn values_ease_between_points_and_hold_outside() {
        let mut v = Vec::new();
        assert_eq!(evaluate(&v, 5.0), None);
        insert(&mut v, p(2000, 3.0));
        insert(&mut v, p(1000, 1.0));
        assert_eq!(evaluate(&v, 0.0), Some(1.0));
        assert_eq!(evaluate(&v, 1500.0), Some(2.0));
        assert_eq!(evaluate(&v, 9000.0), Some(3.0));
        assert_eq!(insert(&mut v, p(2000, 5.0)), 1);
        assert_eq!(v.len(), 2);
    }

    #[test]
    fn labels_read_as_the_game_clock() {
        assert_eq!(Row::Time.label(0.0), "06:00");
        assert_eq!(Row::Time.label(18_000.0), "00:00");
        assert_eq!(Row::Speed.label(0.5), "0.50x");
        assert_eq!(Row::Speed.step(1.1, -1.0), 1.0);
    }
}
