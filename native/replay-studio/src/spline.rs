//! Camera keyframes and the path through them: Catmull-Rom positions, slerped rotations and a
//! linear field of view.
//!
//! Adapted from Horizon's built-in Studio (`crates/horizon-client/src/studio/spline.rs`), merged
//! there before Horizon moved from MIT to the LGPL, so it is used here under the MIT licence:
//! Copyright (c) 2026 Ludovic Marie and the Horizon contributors.

use glam::{DQuat, DVec3, Quat, Vec3};
use serde::{Deserialize, Serialize};

/// One camera pose on the timeline. Its JSON is the built-in Studio's, so paths saved by either
/// read in the other.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraKeyframe {
    /// Milliseconds from the replay's start.
    pub time_ms: u32,
    /// Position in blocks.
    pub position: [f64; 3],
    /// Degrees, -180..180.
    pub yaw: f32,
    /// Degrees, -90..90.
    pub pitch: f32,
    /// Degrees.
    #[serde(default)]
    pub roll: f32,
    /// Degrees.
    pub fov: f32,
}

impl CameraKeyframe {
    /// The keyframe's rotation as vanilla's camera builds it (`Camera.setRotation`:
    /// `rotationYXZ(π - yaw, -pitch, roll)`), so it turns -Z to where the camera looks.
    pub fn rotation(&self) -> Quat {
        Quat::from_rotation_y(std::f32::consts::PI - self.yaw.to_radians())
            * Quat::from_rotation_x(-self.pitch.to_radians())
            * Quat::from_rotation_z(self.roll.to_radians())
    }
}

/// The camera at a time on the path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub position: DVec3,
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    pub fov: f32,
}

/// The keyframes, in time order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CameraTrack {
    pub keyframes: Vec<CameraKeyframe>,
}

impl CameraTrack {
    /// Adds `keyframe`, replacing one at the same time.
    pub fn insert(&mut self, keyframe: CameraKeyframe) {
        if let Some(existing) = self
            .keyframes
            .iter_mut()
            .find(|k| k.time_ms == keyframe.time_ms)
        {
            *existing = keyframe;
        } else {
            self.keyframes.push(keyframe);
            self.keyframes.sort_by_key(|k| k.time_ms);
        }
    }

    /// The camera at `time_ms`: the first or last keyframe outside them, the path between.
    pub fn evaluate(&self, time_ms: u32) -> Option<Pose> {
        let first = self.keyframes.first()?;
        let last = self.keyframes.last()?;
        if self.keyframes.len() == 1 || time_ms <= first.time_ms {
            return Some(pose_of(first));
        }
        if time_ms >= last.time_ms {
            return Some(pose_of(last));
        }
        let idx = self
            .keyframes
            .iter()
            .rposition(|k| k.time_ms <= time_ms)
            .unwrap_or(0);
        let k1 = &self.keyframes[idx];
        let k2 = &self.keyframes[idx + 1];
        let dt = f64::from(k2.time_ms - k1.time_ms);
        let t = if dt > 0.0 {
            (f64::from(time_ms - k1.time_ms) / dt).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let p1 = DVec3::from_array(k1.position);
        let p2 = DVec3::from_array(k2.position);
        // Past either end, the missing neighbour is mirrored.
        let p0 = idx.checked_sub(1).map_or(p1 - (p2 - p1), |i| {
            DVec3::from_array(self.keyframes[i].position)
        });
        let p3 = self
            .keyframes
            .get(idx + 2)
            .map_or(p2 + (p2 - p1), |k| DVec3::from_array(k.position));
        let position = catmull_rom(p0, p1, p2, p3, t);
        let rotation = k1.rotation().slerp(k2.rotation(), t as f32);
        let (yaw, pitch, roll) = euler(rotation, k1.yaw, k2.yaw);
        let fov = (f64::from(k1.fov) + f64::from(k2.fov - k1.fov) * t) as f32;
        Some(Pose {
            position,
            yaw,
            pitch,
            roll,
            fov,
        })
    }

    /// Points along the path every `step_ms` (at least 20), ending on the last keyframe.
    pub fn sample_path(&self, step_ms: u32) -> Vec<DVec3> {
        if self.keyframes.len() < 2 {
            return self
                .keyframes
                .iter()
                .map(|k| DVec3::from_array(k.position))
                .collect();
        }
        let start = self.keyframes[0].time_ms;
        let end = self.keyframes[self.keyframes.len() - 1].time_ms;
        let step = step_ms.max(20);
        let mut points: Vec<DVec3> = (start..=end)
            .step_by(step as usize)
            .filter_map(|t| self.evaluate(t).map(|p| p.position))
            .collect();
        if let Some(pose) = self.evaluate(end)
            && points.last() != Some(&pose.position)
        {
            points.push(pose.position);
        }
        points
    }
}

fn pose_of(k: &CameraKeyframe) -> Pose {
    Pose {
        position: DVec3::from_array(k.position),
        yaw: k.yaw,
        pitch: k.pitch,
        roll: k.roll,
        fov: k.fov,
    }
}

fn catmull_rom(p0: DVec3, p1: DVec3, p2: DVec3, p3: DVec3, t: f64) -> DVec3 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1)
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

/// Yaw, pitch and roll of `q`, the yaw kept within half a turn of the two keyframes' mean.
fn euler(q: Quat, yaw1: f32, yaw2: f32) -> (f32, f32, f32) {
    let forward = q * Vec3::new(0.0, 0.0, -1.0);
    let pitch = -forward.y.asin().to_degrees();
    let mean = (yaw1 + yaw2) * 0.5;
    // Yaw 0 looks along +Z and 90 along -X, as the game's.
    let yaw = (-forward.x).atan2(forward.z).to_degrees();
    // One modular step, not a loop: a huge or non-finite mean would never get within half a turn.
    let yaw = mean + ((yaw - mean + 180.0).rem_euclid(360.0) - 180.0);
    let up = q * Vec3::new(0.0, 1.0, 0.0);
    let right = forward.cross(up).normalize_or_zero();
    let roll = right.y.atan2(up.y).to_degrees();
    (yaw, pitch.clamp(-90.0, 90.0), roll)
}

/// The wireframe a keyframe draws: a pyramid from the camera to a 16:9 frame one block ahead,
/// and a notch on top. Pairs of points, one line each.
pub fn frustum_lines(k: &CameraKeyframe) -> Vec<(DVec3, DVec3, bool)> {
    let apex = DVec3::from_array(k.position);
    let rotation: DQuat = k.rotation().as_dquat();
    let hh = f64::from((k.fov * 0.5).to_radians().tan()).clamp(0.2, 1.2);
    let hw = hh * 16.0 / 9.0;
    let corner = |x: f64, y: f64| apex + rotation * DVec3::new(x, y, -1.0);
    let c = [
        corner(-hw, hh),
        corner(hw, hh),
        corner(hw, -hh),
        corner(-hw, -hh),
        corner(0.0, hh + 0.15 * hh.max(0.3)),
    ];
    let mut lines: Vec<(DVec3, DVec3, bool)> = (0..4).map(|i| (apex, c[i], false)).collect();
    lines.extend((0..4).map(|i| (c[i], c[(i + 1) % 4], false)));
    lines.push((c[0], c[4], true));
    lines.push((c[4], c[1], true));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(time_ms: u32, position: [f64; 3], yaw: f32, pitch: f32, fov: f32) -> CameraKeyframe {
        CameraKeyframe {
            time_ms,
            position,
            yaw,
            pitch,
            roll: 0.0,
            fov,
        }
    }

    #[test]
    fn the_path_passes_through_its_keyframes() {
        let mut track = CameraTrack::default();
        assert_eq!(track.evaluate(0), None);
        track.insert(key(0, [0.0, 64.0, 0.0], 0.0, 0.0, 70.0));
        track.insert(key(2000, [20.0, 64.0, 0.0], 180.0, 0.0, 70.0));
        track.insert(key(1000, [10.0, 70.0, 20.0], 90.0, 10.0, 80.0));
        let times: Vec<u32> = track.keyframes.iter().map(|k| k.time_ms).collect();
        assert_eq!(times, [0, 1000, 2000]);

        let at = track.evaluate(1000).unwrap();
        assert!((at.position - DVec3::new(10.0, 70.0, 20.0)).length() < 1e-4);
        assert!((at.yaw - 90.0).abs() < 1e-3 && (at.pitch - 10.0).abs() < 1e-3);
        assert_eq!(at.fov, 80.0);
        // Halfway between two keyframes, the field of view is halfway too.
        let mid = track.evaluate(500).unwrap();
        assert!(mid.position.x > 0.0 && mid.position.x < 10.0);
        assert!((mid.fov - 75.0).abs() < 1e-3);
        // Outside the keyframes the camera holds the nearest one.
        assert_eq!(track.evaluate(9000).unwrap().position.x, 20.0);
    }

    #[test]
    fn views_look_where_the_game_looks() {
        // Vanilla: yaw 0 looks along +Z, yaw 90 along -X, pitch 90 straight down.
        let ahead = |yaw: f32, pitch: f32| {
            let k = key(0, [0.0; 3], yaw, pitch, 70.0);
            let corners: Vec<DVec3> = frustum_lines(&k).iter().take(4).map(|l| l.1).collect();
            corners.iter().sum::<DVec3>() / 4.0
        };
        assert!(ahead(0.0, 0.0).z > 0.99);
        assert!(ahead(90.0, 0.0).x < -0.99);
        assert!(ahead(0.0, 90.0).y < -0.99);
        // Between a view along +Z and one along -X, the path turns through yaw 45.
        let mut track = CameraTrack::default();
        track.insert(key(0, [0.0; 3], 0.0, 0.0, 70.0));
        track.insert(key(1000, [0.0; 3], 90.0, 0.0, 70.0));
        let mid = track.evaluate(500).unwrap();
        assert!((mid.yaw - 45.0).abs() < 1e-2 && mid.pitch.abs() < 1e-2);
    }

    #[test]
    fn a_keyframe_at_the_same_time_is_replaced() {
        let mut track = CameraTrack::default();
        track.insert(key(500, [0.0; 3], 0.0, 0.0, 70.0));
        track.insert(key(500, [1.0; 3], 0.0, 0.0, 70.0));
        assert_eq!(track.keyframes.len(), 1);
        assert_eq!(track.keyframes[0].position, [1.0; 3]);
    }

    #[test]
    fn samples_end_on_the_last_keyframe() {
        let mut track = CameraTrack::default();
        track.insert(key(0, [0.0; 3], 0.0, 0.0, 70.0));
        track.insert(key(1050, [5.0, 0.0, 0.0], 0.0, 0.0, 70.0));
        let points = track.sample_path(100);
        assert_eq!(points.len(), 12);
        assert!((points[11] - DVec3::new(5.0, 0.0, 0.0)).length() < 1e-9);
    }

    #[test]
    fn a_huge_yaw_still_evaluates() {
        // Far past f32's exact integers, a 360-degree step no longer changes the value.
        let mut track = CameraTrack::default();
        track.insert(key(0, [0.0; 3], 1e10, 0.0, 70.0));
        track.insert(key(1000, [0.0; 3], 1e10 + 360.0, 0.0, 70.0));
        assert!(track.evaluate(500).is_some());
    }

    #[test]
    fn the_built_in_studio_json_reads() {
        let json = br#"{"keyframes":[{"time_ms":250,"position":[1.0,2.0,3.0],"yaw":10.0,"pitch":-5.0,"roll":0.0,"fov":70.0}]}"#;
        let track: CameraTrack = serde_json::from_slice(json).unwrap();
        assert_eq!(track.keyframes[0].time_ms, 250);
        assert_eq!(track.keyframes[0].position, [1.0, 2.0, 3.0]);
    }
}
