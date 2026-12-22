//! The free camera: flies apart from the recorded player, by the movement keys and the mouse.
//!
//! Adapted from Horizon's built-in Studio (`crates/horizon-client/src/studio/camera.rs`), merged
//! there before Horizon moved from MIT to the LGPL, so it is used here under the MIT licence:
//! Copyright (c) 2026 Ludovic Marie and the Horizon contributors.

use crate::spline::{CameraKeyframe, Pose};
use glam::DVec3;

/// Degrees the view turns per unit of mouse motion, as vanilla's default sensitivity turns it.
pub const DEGREES_PER_MOTION: f64 = 0.15;

#[derive(Clone, Debug, PartialEq)]
pub struct Freecam {
    pub active: bool,
    pub position: DVec3,
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    pub fov: f32,
    /// Blocks a second.
    pub speed: f64,
    velocity: DVec3,
    /// The camera follows the keyframes' path instead of the keys.
    pub locked_to_path: bool,
}

impl Default for Freecam {
    fn default() -> Self {
        Self {
            active: false,
            position: DVec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
            fov: 70.0,
            speed: 15.0,
            velocity: DVec3::ZERO,
            locked_to_path: false,
        }
    }
}

impl Freecam {
    /// Starts flying from `position`, looking along `yaw` and `pitch`.
    pub fn activate(&mut self, position: DVec3, yaw: f32, pitch: f32, fov: f32) {
        self.active = true;
        self.position = position;
        self.yaw = yaw;
        self.pitch = pitch;
        self.roll = 0.0;
        self.fov = fov;
        self.velocity = DVec3::ZERO;
        self.locked_to_path = false;
    }

    pub fn deactivate(&mut self) {
        self.active = false;
        self.locked_to_path = false;
        self.velocity = DVec3::ZERO;
    }

    /// Turns the view by degrees; pitch stops at straight up and down.
    pub fn turn(&mut self, dyaw: f32, dpitch: f32) {
        if !self.active || self.locked_to_path {
            return;
        }
        self.yaw = (self.yaw + dyaw).rem_euclid(360.0);
        if self.yaw > 180.0 {
            self.yaw -= 360.0;
        }
        self.pitch = (self.pitch + dpitch).clamp(-90.0, 90.0);
    }

    /// One wheel step up or down: a quarter faster or slower, 1 to 200 blocks a second.
    pub fn adjust_speed(&mut self, steps: i32) {
        if steps > 0 {
            self.speed = (self.speed * 1.25).min(200.0);
        } else if steps < 0 {
            self.speed = (self.speed / 1.25).max(1.0);
        }
    }

    /// Flies for `seconds` with the keys held: `forward` and `strafe` along the view, `vertical`
    /// straight up, two and a half times as fast with `boost`. Speeds change smoothly.
    pub fn fly(&mut self, forward: f64, strafe: f64, vertical: f64, boost: bool, seconds: f64) {
        if !self.active || self.locked_to_path {
            return;
        }
        let target_speed = self.speed * if boost { 2.5 } else { 1.0 };
        let (yaw, pitch) = (
            f64::from(self.yaw).to_radians(),
            f64::from(self.pitch).to_radians(),
        );
        let ahead = DVec3::new(
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        );
        let right = DVec3::new(-yaw.cos(), 0.0, -yaw.sin());
        let wish = (ahead * forward + right * strafe + DVec3::Y * vertical).normalize_or_zero();
        let blend = (1.0 - (-15.0 * seconds).exp()).clamp(0.0, 1.0);
        self.velocity = self.velocity.lerp(wish * target_speed, blend);
        self.position += self.velocity * seconds;
    }

    /// Takes the pose the path has now.
    pub fn follow(&mut self, pose: Pose) {
        self.position = pose.position;
        self.yaw = pose.yaw;
        self.pitch = pose.pitch;
        self.roll = pose.roll;
        self.fov = pose.fov;
    }

    /// A keyframe of the camera as it is, at `time_ms`.
    pub fn keyframe(&self, time_ms: u32) -> CameraKeyframe {
        CameraKeyframe {
            time_ms,
            position: self.position.to_array(),
            yaw: self.yaw,
            pitch: self.pitch,
            roll: self.roll,
            fov: self.fov,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flying_forward_at_yaw_zero_goes_south() {
        let mut cam = Freecam::default();
        cam.activate(DVec3::ZERO, 0.0, 0.0, 70.0);
        cam.fly(1.0, 0.0, 0.0, false, 0.1);
        assert!(cam.position.z > 0.0 && cam.position.x.abs() < 1e-9);
    }

    #[test]
    fn a_camera_on_its_path_ignores_keys_and_mouse() {
        let mut cam = Freecam::default();
        cam.activate(DVec3::ZERO, 0.0, 0.0, 70.0);
        cam.locked_to_path = true;
        cam.fly(1.0, 0.0, 0.0, false, 0.1);
        cam.turn(45.0, 10.0);
        assert_eq!((cam.position, cam.yaw, cam.pitch), (DVec3::ZERO, 0.0, 0.0));
    }

    #[test]
    fn turning_wraps_yaw_and_stops_pitch() {
        let mut cam = Freecam::default();
        cam.activate(DVec3::ZERO, 170.0, 80.0, 70.0);
        cam.turn(20.0, 20.0);
        assert_eq!((cam.yaw, cam.pitch), (-170.0, 90.0));
    }

    #[test]
    fn speed_steps_stay_in_range() {
        let mut cam = Freecam::default();
        for _ in 0..40 {
            cam.adjust_speed(1);
        }
        assert_eq!(cam.speed, 200.0);
        for _ in 0..40 {
            cam.adjust_speed(-1);
        }
        assert_eq!(cam.speed, 1.0);
    }
}
