use std::{ffi::CStr, os::raw::c_char, rc::Rc};

use radiance::comdef::IEntityExt;
use radiance::math::Vec3;
use radiance::scene::CoreScene;
use rand::Rng;

use super::path_camera::PathCamera;
use super::{CameraLerp, CameraMode, Pal5ScriptContext, SavedCamera};

pub(super) enum LerpTiming {
    Duration(f32),
    Speed(f32),
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CameraShake {
    active: bool,
    remaining: f32,
    amplitude: f32,
    offset: [f32; 2],
}

impl CameraShake {
    pub(super) fn start(&mut self, duration: f32, amplitude: f32) {
        self.active = true;
        self.remaining = duration;
        self.amplitude = amplitude;
    }

    pub(super) fn clear(&mut self) -> bool {
        let was_active = self.active || self.offset != [0.0, 0.0];
        *self = Self::default();
        was_active
    }

    /// Mirrors retail `Camera::Update` (`Pal5 0x580cd4`, `Pal5Q 0x5819ba`):
    /// while `remaining > 0`, decrements `remaining -= dt` and samples two
    /// integers in `[-trunc(amplitude), +trunc(amplitude)]` scaled by `0.001`;
    /// once `remaining <= 0`, deactivates and resets the offset to `(0, 0)`.
    pub(super) fn step(
        &mut self,
        delta_sec: f32,
        mut sample_int: impl FnMut(i32, i32) -> i32,
    ) -> Option<[f32; 2]> {
        if !self.active {
            return None;
        }
        if self.remaining <= 0.0 {
            self.active = false;
            self.offset = [0.0, 0.0];
            return Some([0.0, 0.0]);
        }
        self.remaining -= delta_sec;
        let bound = (self.amplitude as i32).abs();
        let ox = sample_int(-bound, bound) as f32 * 0.001;
        let oy = sample_int(-bound, bound) as f32 * 0.001;
        self.offset = [ox, oy];
        Some(self.offset)
    }
}

impl Pal5ScriptContext {
    pub fn camera_lerp_remaining(&self) -> f32 {
        self.lerp
            .as_ref()
            .map(|l| (l.duration - l.elapsed).max(0.0))
            .unwrap_or(0.0)
    }

    /// Current scene name for the agent snapshot — empty until the
    /// bootstrap scene has been loaded.

    pub(super) fn update_camera_lerp(&mut self, delta_sec: f32) {
        let Some(lerp) = self.lerp.as_mut() else {
            return;
        };
        lerp.elapsed += delta_sec;
        let t = if lerp.duration > 0.0 {
            (lerp.elapsed / lerp.duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let eye = lerp_vec3(&lerp.from_eye, &lerp.to_eye, t);
        let look = lerp_vec3(&lerp.from_look, &lerp.to_look, t);
        let done = t >= 1.0;
        self.apply_camera(eye, look);
        if done {
            self.lerp = None;
        }
    }

    pub(super) fn update_follow_camera(&mut self, _delta_sec: f32) {
        let look = Vec3::new(
            self.player_pos.x,
            self.player_pos.y + 65.0,
            self.player_pos.z,
        );
        let horiz = self.follow_distance * self.follow_pitch.cos();
        let ex = look.x - self.follow_yaw.sin() * horiz;
        let ez = look.z - self.follow_yaw.cos() * horiz;
        let mut ey = look.y + self.follow_distance * self.follow_pitch.sin();
        if let Some(ground) = self.scene.as_ref().and_then(|s| s.height_at(ex, ez)) {
            ey = ey.max(ground + 25.0);
        }
        self.apply_camera(Vec3::new(ex, ey, ez), look);
    }

    pub(super) fn update_bind_npc_camera(
        &mut self,
        handle: i32,
        offset: [f32; 3],
        look_offset: [f32; 3],
    ) {
        let Some(npc) = self.npcs.get(&handle) else {
            return;
        };
        let p = npc.entity.transform().borrow().position();
        let look = Vec3::new(
            p.x + look_offset[0],
            p.y + 60.0 + look_offset[1],
            p.z + look_offset[2],
        );
        let eye = Vec3::new(look.x + offset[0], look.y + offset[1], look.z + offset[2]);
        self.apply_camera(eye, look);
    }

    pub(super) fn apply_camera(&mut self, eye: Vec3, look: Vec3) {
        if let Some(cam) = self.scene_manager.camera() {
            cam.set_position(eye.x, eye.y, eye.z);
            cam.look_at(look.x, look.y, look.z);
        }
        self.cam_eye = eye;
        self.cam_look = look;
    }

    pub fn camera_lerp_done(&self) -> bool {
        self.lerp.is_none()
    }

    pub fn camera_change_static(&mut self, ex: f64, ey: f64, ez: f64, lx: f64, ly: f64, lz: f64) {
        self.cam_mode = CameraMode::Static;
        let eye = Vec3::new(ex as f32, ey as f32, ez as f32);
        let look = Vec3::new(lx as f32, ly as f32, lz as f32);
        let duration = match self.pending_lerp.take() {
            Some(LerpTiming::Duration(seconds)) => seconds,
            Some(LerpTiming::Speed(speed)) if speed > 0.0 => {
                Vec3::sub(&eye, &self.cam_eye)
                    .norm()
                    .max(Vec3::sub(&look, &self.cam_look).norm())
                    / speed
            }
            _ => 0.0,
        };
        if duration.is_finite() && duration > 0.0 {
            self.lerp = Some(CameraLerp {
                from_eye: self.cam_eye,
                from_look: self.cam_look,
                to_eye: eye,
                to_look: look,
                duration,
                elapsed: 0.0,
            });
        } else {
            self.lerp = None;
            self.apply_camera(eye, look);
        }
    }

    pub fn camera_change_path(&mut self, cam: *const c_char, path: *const c_char) {
        if cam.is_null() || path.is_null() {
            log::warn!("PAL5: ChangeCameraPath requires both track names");
            return;
        }
        let (cam, path) = unsafe { (CStr::from_ptr(cam), CStr::from_ptr(path)) };
        let Some((eye, guide)) = self.scene.as_ref().and_then(|scene| {
            Some((
                scene.camera_track(cam.to_bytes())?,
                scene.camera_track(path.to_bytes())?,
            ))
        }) else {
            log::warn!("PAL5: missing camera tracks {cam:?} and/or {path:?}");
            return;
        };
        let Some(camera) = PathCamera::new(eye, guide) else {
            log::warn!("PAL5: unusable camera track pair {cam:?}, {path:?}");
            return;
        };
        self.lerp = None;
        self.cam_mode = CameraMode::Path(Rc::new(camera));
    }

    pub fn camera_change_fix_degree(&mut self, dist: f64, pitch_deg: f64, yaw_deg: f64) {
        self.lerp = None;
        if dist > 20.0 {
            self.follow_distance = dist as f32;
        }
        self.follow_pitch = (pitch_deg as f32).to_radians().clamp(0.1, 1.2);
        self.follow_yaw = (yaw_deg as f32).to_radians();
        self.cam_mode = CameraMode::FollowPlayer;
    }

    pub fn camera_save(&mut self) {
        self.saved_camera = Some(SavedCamera {
            eye: self.cam_eye,
            look: self.cam_look,
            mode: self.cam_mode.clone(),
        });
    }

    pub fn camera_resume(&mut self) {
        if let Some(saved) = self.saved_camera.take() {
            self.lerp = None;
            self.cam_mode = saved.mode;
            self.apply_camera(saved.eye, saved.look);
        } else {
            self.cam_mode = CameraMode::FollowPlayer;
        }
    }

    pub fn camera_change_bind_npc(&mut self, handle: f64, ox: f64, oy: f64, oz: f64) {
        self.lerp = None;
        self.cam_mode = CameraMode::BindNpc {
            handle: handle as i32,
            offset: [ox as f32, oy as f32, oz as f32],
            look_offset: [0.0, 0.0, 0.0],
        };
    }

    pub fn camera_set_bind_npc_offset(&mut self, ox: f64, oy: f64, oz: f64) {
        if let CameraMode::BindNpc { look_offset, .. } = &mut self.cam_mode {
            *look_offset = [ox as f32, oy as f32, oz as f32];
        }
    }

    pub fn camera_change_static_eye(
        &mut self,
        ex: f64,
        ey: f64,
        ez: f64,
        lx: f64,
        ly: f64,
        lz: f64,
    ) {
        self.camera_change_static(ex, ey, ez, lx, ly, lz);
    }

    pub fn camera_change_static_to_npc(&mut self, ex: f64, ey: f64, ez: f64, handle: f64) {
        let target = self
            .npcs
            .get(&(handle as i32))
            .map(|npc| npc.entity.transform().borrow().position())
            .unwrap_or(self.player_pos);
        self.camera_change_static(
            ex,
            ey,
            ez,
            target.x as f64,
            target.y as f64 + 60.0,
            target.z as f64,
        );
    }

    pub fn camera_reset_lerp(&mut self, ms: f64) {
        self.pending_lerp = Some(LerpTiming::Duration(ms as f32 / 1000.0));
    }

    pub fn camera_reset_lerp_speed(&mut self, speed: f64) {
        self.pending_lerp = Some(LerpTiming::Speed(speed.trunc() as f32));
    }

    pub fn camera_change_free(&mut self) {
        self.lerp = None;
        self.pending_lerp = None;
        self.cam_mode = CameraMode::FollowPlayer;
        self.update_follow_camera(0.0);
    }

    pub fn camera_shake(&mut self, duration: f64, amplitude: f64) {
        let duration = duration as f32;
        let amplitude = amplitude as f32;
        if !duration.is_finite() || !amplitude.is_finite() {
            return;
        }
        self.shake.start(duration, amplitude);
    }

    pub(super) fn update_camera_shake(&mut self, delta_sec: f32) {
        let mut rng = rand::thread_rng();
        let Some([ox, oy]) = self.shake.step(delta_sec, |lo, hi| rng.gen_range(lo..=hi)) else {
            return;
        };
        if let Some(cam) = self.scene_manager.camera() {
            let look = apply_view_offset(self.cam_eye, self.cam_look, ox, oy);
            cam.set_position(self.cam_eye.x, self.cam_eye.y, self.cam_eye.z);
            cam.look_at(look.x, look.y, look.z);
        }
    }

    pub fn map_set_view_range(&mut self, range: f64) {
        if let Some(scene) = &self.scene {
            let mut camera = scene.scene.inner::<CoreScene>().camera_mut();
            let near = camera.near_clip();
            let far = range as f32;
            if far.is_finite() && far > near {
                camera.set_clip_planes(near, far);
            } else {
                log::warn!("PAL5: invalid map.SetViewRange({range})");
            }
        }
    }

    /// Place the camera at an absolute pose (used by the agent server's
    /// `/v1/camera/pose`). Cancels any in-flight lerp and pending-lerp
    /// request so the pose is not immediately animated away. Stable only
    /// while the debug camera is enabled (plot frozen); otherwise the
    /// next scripted camera command will overwrite it.
    pub fn set_camera_pose(&mut self, eye: Vec3, look: Vec3) {
        self.lerp = None;
        self.pending_lerp = None;
        self.shake.clear();
        self.apply_camera(eye, look);
    }

    /// Current camera pose `(eye, look)` for the agent state snapshot.
    pub fn camera_pose(&self) -> (Vec3, Vec3) {
        (self.cam_eye, self.cam_look)
    }

    // ---- command handlers: effect --------------------------------
}

fn apply_view_offset(eye: Vec3, look: Vec3, ox: f32, oy: f32) -> Vec3 {
    if ox == 0.0 && oy == 0.0 {
        return look;
    }
    let forward = Vec3::sub(&look, &eye);
    let dist = forward.norm();
    if dist < 1e-4 {
        return look;
    }
    let fwd = Vec3::new(forward.x / dist, forward.y / dist, forward.z / dist);
    let world_up = Vec3::new(0.0, 1.0, 0.0);
    let mut right = Vec3::cross(&world_up, &fwd);
    let rlen = right.norm();
    if rlen < 1e-4 {
        right = Vec3::new(1.0, 0.0, 0.0);
    } else {
        right = Vec3::new(right.x / rlen, right.y / rlen, right.z / rlen);
    }
    let up = Vec3::cross(&fwd, &right);
    Vec3::new(
        look.x + (right.x * ox + up.x * oy) * dist,
        look.y + (right.y * ox + up.y * oy) * dist,
        look.z + (right.z * ox + up.z * oy) * dist,
    )
}

fn lerp_vec3(a: &Vec3, b: &Vec3, t: f32) -> Vec3 {
    Vec3::new(
        a.x + (b.x - a.x) * t,
        a.y + (b.y - a.y) * t,
        a.z + (b.z - a.z) * t,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_shake_samples_milliradian_offsets_and_resets_to_zero_when_expired() {
        let mut shake = CameraShake::default();
        assert_eq!(shake.step(0.1, |_, _| 0), None);

        shake.start(0.5, 8.9);
        let mut bounds_seen = Vec::new();
        let first = shake.step(0.3, |lo, hi| {
            bounds_seen.push((lo, hi));
            hi
        });
        assert_eq!(bounds_seen, vec![(-8, 8), (-8, 8)]);
        assert_eq!(first, Some([0.008, 0.008]));

        let second = shake.step(0.3, |lo, _| lo);
        assert_eq!(second, Some([-0.008, -0.008]));

        // Remaining is now -0.1 <= 0.0: retail resets view offset to (0, 0) and deactivates.
        assert_eq!(shake.step(0.016, |_, _| 5), Some([0.0, 0.0]));
        assert_eq!(shake.step(0.016, |_, _| 5), None);
    }

    #[test]
    fn apply_view_offset_shifts_look_along_camera_right_and_up_without_drifting_zero() {
        let eye = Vec3::new(0.0, 0.0, 0.0);
        let look = Vec3::new(0.0, 0.0, 100.0);
        let zero = apply_view_offset(eye, look, 0.0, 0.0);
        assert_eq!([zero.x, zero.y, zero.z], [look.x, look.y, look.z]);

        let shifted = apply_view_offset(eye, look, 0.008, -0.005);
        assert!((shifted.x - 0.8).abs() < 1e-4);
        assert!((shifted.y - (-0.5)).abs() < 1e-4);
        assert!((shifted.z - 100.0).abs() < 1e-4);
    }
}
