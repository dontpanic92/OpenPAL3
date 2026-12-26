use std::{ffi::CStr, os::raw::c_char, rc::Rc};

use radiance::comdef::IEntityExt;
use radiance::input::{Key, MouseButton};
use radiance::math::{Transform, Vec3};
use radiance::scene::CoreScene;
use rand::Rng;
use shared::{GameType, openpal5::scene::DEFAULT_VERTICAL_HALF_TAN};

use super::path_camera::{PathCamera, TimedPathCamera};
use super::{CameraLerp, CameraMode, Pal5ScriptContext, SavedCamera};

pub(super) const DEFAULT_FOLLOW_YAW: f32 = std::f32::consts::PI;
pub(super) const DEFAULT_FOLLOW_PITCH: f32 = std::f32::consts::FRAC_PI_4;
pub(super) const DEFAULT_FOLLOW_DISTANCE: f32 = 200.0 * std::f32::consts::SQRT_2;

pub(super) enum LerpTiming {
    Milliseconds {
        ms: f32,
        from_eye: Vec3,
        from_look: Vec3,
    },
    Speed {
        speed: f32,
        from_eye: Vec3,
        from_look: Vec3,
    },
}

#[derive(Clone, Copy)]
pub(super) struct LiveCameraBlend {
    from_eye: Vec3,
    from_look: Vec3,
    duration: f32,
    elapsed: f32,
    blend_look: bool,
}

impl LiveCameraBlend {
    fn new(from_eye: Vec3, from_look: Vec3, millis: f32) -> Option<Self> {
        let duration = match millis.trunc() {
            millis if !millis.is_finite() || millis <= 0. => return None,
            millis if millis <= 10. => 1.,
            millis => millis / 1000.,
        };
        Some(Self {
            from_eye,
            from_look,
            duration,
            elapsed: 0.,
            blend_look: true,
        })
    }

    fn step(&mut self, eye: Vec3, look: Vec3, dt: f32) -> Option<(Vec3, Vec3)> {
        if self.elapsed >= self.duration {
            return None;
        }
        let t = self.elapsed / self.duration;
        self.elapsed += dt;
        self.blend_look &= Vec3::sub(&look, &self.from_look).norm() > 2.;
        let eye = lerp_vec3(&self.from_eye, &eye, t);
        let look = if self.blend_look {
            lerp_vec3(&self.from_look, &look, t)
        } else {
            look
        };
        Some((eye, look))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CameraWorld {
    Field,
    Cutscene,
    Other,
    Paused,
}

impl CameraWorld {
    fn blend_delta(self, dt: f32) -> f32 {
        match self {
            Self::Field | Self::Cutscene => dt,
            Self::Other | Self::Paused => 0.,
        }
    }

    fn corrected_eye(
        self,
        eye: Vec3,
        look: Vec3,
        zoom: f32,
        leader_visible: bool,
        camera_saved: bool,
    ) -> Vec3 {
        if self == Self::Field || self == Self::Cutscene && leader_visible && !camera_saved {
            lerp_vec3(&eye, &look, zoom)
        } else {
            eye
        }
    }
}

impl CameraLerp {
    fn at_speed(
        from_eye: Vec3,
        from_look: Vec3,
        to_eye: Vec3,
        to_look: Vec3,
        speed: f32,
    ) -> Option<Self> {
        let travel = Vec3::sub(&to_eye, &from_eye)
            .norm()
            .max(Vec3::sub(&to_look, &from_look).norm());
        if travel == 0.0 || speed < 0.0 {
            return None;
        }
        Some(Self {
            from_eye,
            from_look,
            to_eye,
            to_look,
            duration: travel / speed,
            elapsed: 0.0,
            retail_speed: true,
        })
    }

    fn step(&mut self, world: CameraWorld, dt: f32) -> (Vec3, Vec3, bool) {
        if !self.retail_speed {
            self.elapsed += dt;
        }
        let done = self.elapsed >= self.duration;
        let t = if done {
            1.0
        } else {
            (self.elapsed / self.duration).clamp(0.0, 1.0)
        };
        let eye = lerp_vec3(&self.from_eye, &self.to_eye, t);
        let look = if self.retail_speed && Vec3::sub(&self.to_look, &self.from_look).norm() <= 2.0 {
            self.to_look
        } else {
            lerp_vec3(&self.from_look, &self.to_look, t)
        };
        if self.retail_speed {
            self.elapsed += world.blend_delta(dt);
        }
        (eye, look, done)
    }
}

fn field_wheel_pull(pull: f32, wheel_detents: f32) -> f32 {
    let scaled = wheel_detents * 6.0;
    if !scaled.is_finite() || scaled.abs() < 1.0 {
        return pull;
    }
    (pull + scaled.signum() * 0.05).clamp(0.0, 0.8)
}

fn free_camera_wheel_distance(distance: f32, wheel_detents: f32) -> f32 {
    let delta = (12.0 * wheel_detents).trunc();
    if delta == 0.0 {
        return distance;
    }
    (distance - delta).clamp(5.0, 600.0)
}

fn free_camera_wheel_lens(scale: f32, wheel_detents: f32) -> f32 {
    (scale - 0.05 * wheel_detents.trunc()).clamp(0.3, 1.3)
}

fn rotate_debug_view(transform: &mut Transform, dx: f32, dy: f32) {
    let eye = transform.position();
    let radians_per_pixel = 0.4_f32.to_radians();
    if dy != 0.0 {
        transform.rotate_axis_angle_local(&Vec3::new(1.0, 0.0, 0.0), -dy * radians_per_pixel);
    }
    if dx != 0.0 {
        transform.rotate_axis_angle(&Vec3::UP, -dx * radians_per_pixel);
    }
    transform.set_position(&eye);
}

fn debug_view_translation(transform: &Transform, forward: f32, right: f32, dt: f32) -> Vec3 {
    let view = transform.matrix();
    let forward = -320.0 * forward * dt;
    let right = 240.0 * right * dt;
    Vec3::new(
        view[0][2] * forward + view[0][0] * right,
        view[1][2] * forward + view[1][0] * right,
        view[2][2] * forward + view[2][0] * right,
    )
}

fn follow_eye(look: Vec3, yaw: f32, pitch: f32, distance: f32) -> Vec3 {
    let horizontal = distance * pitch.cos();
    Vec3::new(
        look.x - yaw.sin() * horizontal,
        look.y + distance * pitch.sin(),
        look.z - yaw.cos() * horizontal,
    )
}

fn optional_follow_offset(game: GameType, indoor: i32) -> Option<(f32, f32)> {
    match (game, indoor) {
        (GameType::PAL5, 1) => None,
        (GameType::PAL5Q, flag) if flag != 0 => Some((101.0, 30.0)),
        _ => Some((201.0, 100.0)),
    }
}

#[derive(Clone)]
pub(super) struct DebugView {
    frame: Transform,
    forward: f32,
    right: f32,
}

fn update_debug_axis(axis: &mut f32, positive: bool, negative: bool, released: bool) {
    if negative {
        *axis = -1.0;
    } else if positive {
        *axis = 1.0;
    } else if released {
        *axis = 0.0;
    }
}

#[derive(Clone, Copy, Default)]
pub(super) enum CameraPullDirection {
    #[default]
    None,
    Grow,
    Release,
}

#[derive(Default)]
pub(super) struct AutoCameraPull {
    pub(super) direction: CameraPullDirection,
    envelope: f32,
}

impl AutoCameraPull {
    fn advance(&mut self, zoom: f32, world: CameraWorld, dt: f32) -> f32 {
        if world != CameraWorld::Field {
            return zoom;
        }
        let zoom = match self.direction {
            CameraPullDirection::Grow if self.envelope < 0.25 => {
                let delta = dt as f64 / 2.4 * 0.25;
                self.envelope = (self.envelope as f64 + delta) as f32;
                let zoom = (zoom as f64 + delta) as f32;
                let overshoot = (self.envelope - 0.25).max(0.0);
                self.envelope = self.envelope.min(0.25);
                zoom - overshoot
            }
            CameraPullDirection::Release if self.envelope > 0.0 => {
                let delta = dt * 0.25;
                self.envelope -= delta;
                let zoom = zoom - delta + self.envelope.min(0.0);
                self.envelope = self.envelope.max(0.0);
                zoom
            }
            _ => zoom,
        };
        zoom.clamp(0.0, 0.8)
    }
}

#[derive(Clone, Copy)]
pub(super) struct FreeCameraRecovery {
    previous: Option<(Vec3, f32)>,
    speed: f32,
}

impl Default for FreeCameraRecovery {
    fn default() -> Self {
        Self {
            previous: None,
            speed: Self::BASE_SPEED,
        }
    }
}

impl FreeCameraRecovery {
    const BASE_SPEED: f32 = 200.;

    fn constrain(&mut self, look: Vec3, direction: Vec3, available: f32, dt: f32) -> f32 {
        let Some((old_look, old_distance)) = self.previous else {
            return available;
        };
        let projected = Vec3::dot(&Vec3::sub(&look, &old_look), &direction);
        let slack = available - old_distance;
        if projected > 0.01 {
            self.speed = Self::BASE_SPEED;
            available.min(old_distance)
        } else if projected < -0.01 {
            self.speed = Self::BASE_SPEED;
            if slack > 0.0001 {
                old_distance + slack.min(-projected)
            } else {
                old_distance.min(available)
            }
        } else if slack > 0.001 {
            let dt = dt.max(0.);
            self.speed = (self.speed + 1000. * dt).min(1000.);
            old_distance + slack.min(self.speed * dt)
        } else {
            self.speed = Self::BASE_SPEED;
            if slack < -0.001 {
                available
            } else {
                old_distance.min(available)
            }
        }
    }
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
        if self.uses_live_camera_blend()
            && let Some(blend) = self.live_camera_blend
        {
            return (blend.duration - blend.elapsed).max(0.);
        }
        self.lerp
            .as_ref()
            .map(|l| (l.duration - l.elapsed).max(0.0))
            .unwrap_or(0.0)
    }

    /// Current scene name for the agent snapshot — empty until the
    /// bootstrap scene has been loaded.

    pub(super) fn update_camera_lerp(&mut self, delta_sec: f32) {
        let world = self.camera_world();
        if matches!(self.cam_mode, CameraMode::Static)
            && let Some(LerpTiming::Speed { .. }) = self.pending_lerp
            && let Some(LerpTiming::Speed {
                speed,
                from_eye,
                from_look,
            }) = self.pending_lerp.take()
        {
            let (eye, look) = self
                .lerp
                .as_ref()
                .map_or((self.cam_eye, self.cam_look), |lerp| {
                    (lerp.to_eye, lerp.to_look)
                });
            self.lerp = CameraLerp::at_speed(from_eye, from_look, eye, look, speed);
            if self.lerp.is_none() {
                self.apply_camera(eye, look);
            }
        }
        let Some(lerp) = self.lerp.as_mut() else {
            return;
        };
        let (eye, look, done) = lerp.step(world, delta_sec);
        self.apply_camera(eye, look);
        if done {
            self.lerp = None;
        }
    }

    fn camera_world(&self) -> CameraWorld {
        if self.pause_menu_open {
            CameraWorld::Paused
        } else if self.active_battle.is_some() {
            CameraWorld::Other
        } else if self.cinematic_lighting {
            CameraWorld::Cutscene
        } else {
            CameraWorld::Field
        }
    }

    pub(super) fn update_camera_zoom(&mut self) {
        if self.camera_wheel_locked {
            return;
        }
        if self.camera_world() == CameraWorld::Field && !self.is_movie_playing() {
            let wheel = self.input_engine.borrow().get_mouse_wheel();
            if !wheel.is_finite() || wheel == 0.0 || self.scene.is_none() {
                return;
            }
            let pal5_indoor = self.game == GameType::PAL5 && self.camera_map_indoor_flag() == 1;
            if !self.free_camera_wheel || pal5_indoor {
                self.live_camera_zoom = field_wheel_pull(self.live_camera_zoom, wheel);
            } else if self.game == GameType::PAL5Q {
                let scale = free_camera_wheel_lens(self.free_camera_lens_scale, wheel);
                if scale != self.free_camera_lens_scale {
                    self.free_camera_lens_scale = scale;
                    self.apply_free_camera_lens();
                }
            } else if !matches!(self.cam_mode, CameraMode::DebugFree(..)) {
                let distance = self
                    .free_camera_recovery
                    .previous
                    .map_or(self.follow_distance, |(_, distance)| distance);
                let next = free_camera_wheel_distance(distance, wheel);
                if next != distance {
                    self.follow_distance = next;
                    self.free_camera_recovery.previous = None;
                }
            }
        }
    }

    pub fn camera_lock_wheel(&mut self, lock: f64) {
        if !lock.is_finite() {
            log::warn!("PAL5Q: invalid LockWheel value {lock}");
            return;
        }
        self.camera_wheel_locked = lock.trunc() != 0.0;
    }

    pub fn camera_set_target_y_offset(&mut self, y: f64) {
        let y = y.trunc();
        if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&y) {
            log::warn!("PAL5: invalid SetTargetYOffset value {y}");
            return;
        }
        self.camera_target_y_offset = y as f32;
    }

    pub(super) fn apply_free_camera_lens(&self) {
        if self.free_camera_wheel && self.game == GameType::PAL5Q {
            self.set_camera_lens_scale(self.free_camera_lens_scale);
        }
    }

    pub fn camera_set_fov(&self, horizontal: f64, vertical: f64) {
        let Some([x, y]) = script_view_window(horizontal, vertical) else {
            log::warn!("PAL5: invalid SetFOV view window ({horizontal}, {vertical})");
            return;
        };
        if let Some(scene) = &self.scene {
            scene
                .scene
                .inner::<CoreScene>()
                .camera_mut()
                .set_perspective_half_tans(x, y);
        }
    }

    pub fn camera_set_fov_rate(&self, percent: f64) {
        let percent = percent.trunc();
        if !(1.0..=f64::from(i32::MAX)).contains(&percent) {
            log::warn!("PAL5Q: invalid SetFOVRate value {percent}");
            return;
        }
        self.set_camera_lens_scale(percent as f32 / 100.0);
    }

    fn set_camera_lens_scale(&self, scale: f32) {
        if let Some(scene) = &self.scene {
            scene
                .scene
                .inner::<CoreScene>()
                .camera_mut()
                .set_perspective_vertical_half_tan(DEFAULT_VERTICAL_HALF_TAN * scale);
        }
    }

    pub(super) fn advance_camera_pull(&mut self, delta_sec: f32) {
        let world = self.camera_world();
        self.live_camera_zoom =
            self.auto_camera_pull
                .advance(self.live_camera_zoom, world, delta_sec);
    }

    pub(super) fn update_free_camera_drag(&mut self) {
        if self.camera_world() != CameraWorld::Field {
            return;
        }
        let delta = {
            let input = self.input_engine.borrow();
            if !input.get_mouse_button_state(MouseButton::Right).is_down() {
                return;
            }
            input.get_mouse_delta()
        };
        match &mut self.cam_mode {
            CameraMode::FollowPlayer => {
                (self.follow_yaw, self.follow_pitch) =
                    free_camera_drag(self.follow_yaw, self.follow_pitch, delta);
            }
            CameraMode::DebugFree(_, view) => {
                let (dx, dy) = delta;
                if dx.is_finite() && dy.is_finite() && (dx != 0.0 || dy != 0.0) {
                    rotate_debug_view(&mut view.frame, dx, dy);
                }
            }
            _ => {}
        }
    }

    pub(super) fn publish_debug_camera(&mut self) {
        let CameraMode::DebugFree(_, debug) = &self.cam_mode else {
            return;
        };
        if let Some(scene) = &self.scene {
            let mut camera = scene.scene.inner::<CoreScene>().camera_mut();
            let transform = &debug.frame;
            camera.transform_mut().set_matrix(*transform.matrix());
            self.cam_eye = transform.position();
            let view = transform.matrix();
            self.cam_look = Vec3::new(
                self.cam_eye.x - view[0][2] * 100.0,
                self.cam_eye.y - view[1][2] * 100.0,
                self.cam_eye.z - view[2][2] * 100.0,
            );
        }
    }

    pub(super) fn translate_debug_camera(&mut self, active: bool, delta_sec: f32) {
        let CameraMode::DebugFree(_, debug) = &mut self.cam_mode else {
            return;
        };
        let input = self.input_engine.borrow();
        let read_axis = |axis, positive, negative| {
            let positive = input.get_key_state(positive);
            let negative = input.get_key_state(negative);
            update_debug_axis(
                axis,
                active && positive.pressed(),
                active && negative.pressed(),
                positive.released() || negative.released(),
            );
        };
        read_axis(&mut debug.forward, Key::W, Key::S);
        read_axis(&mut debug.right, Key::D, Key::A);
        if active && (debug.forward != 0.0 || debug.right != 0.0) {
            let offset =
                debug_view_translation(&debug.frame, debug.forward, debug.right, delta_sec);
            debug.frame.translate(&offset);
        }
    }

    fn camera_map_indoor_flag(&self) -> i32 {
        self.current_map_id
            .map_or(0, |id| self.asset_loader.map_indoor_flag(id))
    }

    pub(super) fn initialize_leader_camera(&mut self, position: Vec3) {
        if !matches!(self.cam_mode, CameraMode::FollowPlayer) {
            return;
        }
        self.follow_yaw = DEFAULT_FOLLOW_YAW;
        self.follow_pitch = DEFAULT_FOLLOW_PITCH;
        self.follow_distance = DEFAULT_FOLLOW_DISTANCE;
        self.free_camera_recovery = FreeCameraRecovery::default();
        let eye = Vec3::add(&position, &Vec3::new(0.0, 200.0, 200.0));
        log::debug!(
            "PAL5: initialized leader camera eye [{}, {}, {}], look [{}, {}, {}]",
            eye.x,
            eye.y,
            eye.z,
            position.x,
            position.y,
            position.z
        );
        self.apply_camera(eye, position);
    }

    pub(super) fn recenter_optional_follow_camera(&mut self, facing: Vec3) {
        if !self.free_camera_wheel || !matches!(self.cam_mode, CameraMode::FollowPlayer) {
            return;
        }
        let Some((horizontal, rise)) =
            optional_follow_offset(self.game, self.camera_map_indoor_flag())
        else {
            return;
        };
        self.follow_yaw = facing.x.atan2(facing.z);
        self.follow_pitch = rise.atan2(horizontal);
        self.follow_distance = rise.hypot(horizontal);
        self.free_camera_recovery = FreeCameraRecovery::default();
    }

    pub(super) fn update_follow_camera(&mut self, delta_sec: f32) {
        if self.camera_world() == CameraWorld::Paused {
            return;
        }
        let Some(look) = self.leader_position().map(Vec3::from) else {
            return;
        };
        let mut eye = follow_eye(
            look,
            self.follow_yaw,
            self.follow_pitch,
            self.follow_distance,
        );
        let (ex, ey, ez) = (eye.x, eye.y, eye.z);
        if let Some(scene) = self.scene.as_ref() {
            if let Some(geometry) = scene.ground_collision() {
                let near_clip = scene.scene.inner::<CoreScene>().camera().near_clip();
                let direction = Vec3::normalized(&Vec3::sub(&eye, &look));
                let recovery = &mut self.free_camera_recovery;
                let ([x, y, z], sphere_contact) = geometry.clear_camera_eye(
                    [look.x, look.y, look.z],
                    [ex, ey, ez],
                    near_clip,
                    |available| recovery.constrain(look, direction, available, delta_sec),
                );
                eye = Vec3::new(x, y, z);
                let distance = Vec3::sub(&eye, &look).norm();
                if sphere_contact {
                    recovery.speed = FreeCameraRecovery::BASE_SPEED;
                }
                recovery.previous = Some((look, distance));
            } else if let Some(ground) = scene.height_at(ex, ez) {
                eye.y = ey.max(ground + 25.);
            }
        }
        self.apply_camera(eye, look);
    }

    fn uses_live_camera_blend(&self) -> bool {
        matches!(self.cam_mode, CameraMode::FixedDegree | CameraMode::Path(_))
    }

    pub(super) fn update_live_camera(&mut self, delta_sec: f32) {
        let world = self.camera_world();
        if world == CameraWorld::Paused {
            return;
        }
        let Some(actor) = self.leader_position() else {
            return;
        };
        let (eye, look) = match &self.cam_mode {
            CameraMode::Path(track) => {
                let (eye, mut look) = track.pose(actor);
                look.y += self.camera_target_y_offset;
                (eye, look)
            }
            CameraMode::FixedDegree => {
                fixed_camera_pose(actor, self.fixed_camera_offset, self.camera_target_y_offset)
            }
            _ => return,
        };
        let leader_visible = self
            .players
            .get(&self.leader_role_id())
            .is_some_and(|e| e.visible());
        let eye = world.corrected_eye(
            eye,
            look,
            self.live_camera_zoom,
            leader_visible,
            self.saved_camera.is_some(),
        );
        let (eye, look) = if let Some(pose) = self
            .live_camera_blend
            .as_mut()
            .and_then(|blend| blend.step(eye, look, world.blend_delta(delta_sec)))
        {
            pose
        } else {
            self.live_camera_blend = None;
            (eye, look)
        };
        self.apply_camera(eye, look);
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
        self.lerp.is_none() && !(self.uses_live_camera_blend() && self.live_camera_blend.is_some())
    }

    pub fn camera_change_static(&mut self, ex: f64, ey: f64, ez: f64, lx: f64, ly: f64, lz: f64) {
        self.cam_mode = CameraMode::Static;
        self.live_camera_blend = None;
        let eye = Vec3::new(ex as f32, ey as f32, ez as f32);
        let look = Vec3::new(lx as f32, ly as f32, lz as f32);
        self.lerp = match self.pending_lerp.take() {
            Some(LerpTiming::Milliseconds { ms, .. }) if ms.is_finite() && ms > 0.0 => {
                Some(CameraLerp {
                    from_eye: self.cam_eye,
                    from_look: self.cam_look,
                    to_eye: eye,
                    to_look: look,
                    duration: ms / 1000.0,
                    elapsed: 0.0,
                    retail_speed: false,
                })
            }
            Some(LerpTiming::Speed {
                speed,
                from_eye,
                from_look,
            }) => CameraLerp::at_speed(from_eye, from_look, eye, look, speed),
            _ => None,
        };
        if self.lerp.is_none() {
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
        self.enter_live_camera(CameraMode::Path(Rc::new(camera)));
    }

    pub fn camera_change_auto_path(
        &mut self,
        look: *const c_char,
        eye: *const c_char,
        seconds: f64,
    ) {
        if look.is_null() || eye.is_null() {
            log::warn!("PAL5: ChangeCameraAutoPath requires both track names");
            return;
        }
        let (look, eye) = unsafe { (CStr::from_ptr(look), CStr::from_ptr(eye)) };
        let Some((eye_track, look_track)) = self.scene.as_ref().and_then(|scene| {
            Some((
                scene.camera_track(eye.to_bytes())?,
                scene.camera_track(look.to_bytes())?,
            ))
        }) else {
            log::warn!("PAL5: missing timed camera tracks {look:?} and/or {eye:?}");
            return;
        };
        let Some(camera) = TimedPathCamera::new(eye_track, look_track, seconds) else {
            log::warn!(
                "PAL5: unusable timed camera tracks {look:?}, {eye:?} or duration {seconds}"
            );
            return;
        };
        self.lerp = None;
        self.cam_mode = CameraMode::TimedPath(Rc::new(camera), std::time::Instant::now());
    }

    pub(super) fn update_timed_camera(&mut self) {
        if self.camera_world() == CameraWorld::Paused {
            return;
        }
        if let CameraMode::TimedPath(camera, started) = &self.cam_mode {
            let (eye, look) = camera.pose(started.elapsed().as_secs_f32());
            self.apply_camera(eye, look);
        }
    }

    fn enter_live_camera(&mut self, mode: CameraMode) {
        if let Some(LerpTiming::Milliseconds {
            ms,
            from_eye,
            from_look,
        }) = self.pending_lerp
        {
            self.pending_lerp = None;
            self.live_camera_blend = LiveCameraBlend::new(from_eye, from_look, ms);
        }
        self.lerp = None;
        self.cam_mode = mode;
        self.update_live_camera(0.);
    }

    pub fn camera_change_fix_degree(&mut self, x: f64, y: f64, z: f64) {
        let [x, y, z] = [x as f32, y as f32, z as f32];
        if ![x, y, z].into_iter().all(f32::is_finite) {
            log::warn!("PAL5: invalid ChangeCameraFixDegree offset ({x}, {y}, {z})");
            return;
        }
        update_fixed_offset(&mut self.fixed_camera_offset, Vec3::new(x, y, z));
        self.camera_target_y_offset = 0.0;
        self.enter_live_camera(CameraMode::FixedDegree);
    }

    fn camera_snapshot(&self) -> SavedCamera {
        SavedCamera {
            eye: self.cam_eye,
            look: self.cam_look,
            mode: self.cam_mode.clone(),
            live_blend: self.live_camera_blend,
            fixed_offset: self.fixed_camera_offset,
            free_recovery: self.free_camera_recovery,
        }
    }

    fn restore_camera_snapshot(&mut self, saved: SavedCamera) {
        self.lerp = None;
        self.live_camera_blend = saved.live_blend;
        self.free_camera_recovery = saved.free_recovery;
        if matches!(saved.mode, CameraMode::FixedDegree) {
            self.fixed_camera_offset = saved.fixed_offset;
        }
        self.cam_mode = saved.mode;
        self.apply_camera(saved.eye, saved.look);
    }

    pub(super) fn update_debug_camera_toggle(&mut self) {
        if !self.debug_camera_enabled
            || self.camera_world() != CameraWorld::Field
            || !self.input_engine.borrow().get_key_state(Key::F9).pressed()
        {
            return;
        }
        if matches!(self.cam_mode, CameraMode::DebugFree(..)) {
            self.exit_debug_camera();
            return;
        }
        let Some(scene) = &self.scene else {
            return;
        };
        let transform = scene
            .scene
            .inner::<CoreScene>()
            .camera()
            .transform()
            .clone();
        let saved = self.camera_snapshot();
        self.cam_mode = CameraMode::DebugFree(
            Box::new(saved),
            DebugView {
                frame: transform,
                forward: 0.0,
                right: 0.0,
            },
        );
        self.lerp = None;
        self.live_camera_blend = None;
    }

    pub(super) fn exit_debug_camera(&mut self) {
        if matches!(self.cam_mode, CameraMode::DebugFree(..)) {
            let CameraMode::DebugFree(saved, _) =
                std::mem::replace(&mut self.cam_mode, CameraMode::Static)
            else {
                unreachable!()
            };
            self.restore_camera_snapshot(*saved);
        }
    }

    pub fn camera_save(&mut self) {
        self.saved_camera = Some(self.camera_snapshot());
    }

    pub fn camera_resume(&mut self) {
        if let Some(saved) = self.saved_camera.take() {
            self.restore_camera_snapshot(saved);
        } else {
            self.cam_mode = CameraMode::FollowPlayer;
        }
    }

    pub fn camera_change_bind_npc(&mut self, handle: f64, ox: f64, oy: f64, oz: f64) {
        self.lerp = None;
        self.live_camera_blend = None;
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
        let ms = ms as f32;
        if self.uses_live_camera_blend() {
            self.live_camera_blend = LiveCameraBlend::new(self.cam_eye, self.cam_look, ms);
            self.pending_lerp = None;
        } else {
            self.live_camera_blend = None;
            self.pending_lerp = Some(LerpTiming::Milliseconds {
                ms,
                from_eye: self.cam_eye,
                from_look: self.cam_look,
            });
        }
    }

    pub fn camera_reset_lerp_speed(&mut self, speed: f64) {
        if !speed.is_finite()
            || !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&speed.trunc())
        {
            log::warn!("PAL5Q: invalid ResetLerpS speed {speed}");
            return;
        }
        self.pending_lerp = Some(LerpTiming::Speed {
            speed: (speed as i32) as f32,
            from_eye: self.cam_eye,
            from_look: self.cam_look,
        });
    }

    pub fn camera_change_free(&mut self) {
        self.lerp = None;
        self.cam_mode = CameraMode::FollowPlayer;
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
        self.live_camera_blend = None;
        self.shake.clear();
        self.apply_camera(eye, look);
    }

    /// Current camera pose `(eye, look)` for the agent state snapshot.
    pub fn camera_pose(&self) -> (Vec3, Vec3) {
        (self.cam_eye, self.cam_look)
    }

    // ---- command handlers: effect --------------------------------
}

fn update_fixed_offset(current: &mut Vec3, requested: Vec3) {
    if Vec3::sub(&requested, current).norm() > 1. {
        *current = requested;
    }
}

fn fixed_camera_pose(actor: [f32; 3], offset: Vec3, target_y_offset: f32) -> (Vec3, Vec3) {
    let mut look = Vec3::new(
        actor[0],
        actor[1] + super::path_camera::LOOK_HEIGHT,
        actor[2],
    );
    let mut eye = Vec3::add(&look, &offset);
    eye.y += target_y_offset;
    look.y += target_y_offset;
    (eye, look)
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

fn free_camera_drag(yaw: f32, pitch: f32, (dx, dy): (f32, f32)) -> (f32, f32) {
    const RADIANS_PER_PIXEL: f32 = 0.15_f32.to_radians();
    if !dx.is_finite() || !dy.is_finite() || (dx == 0. && dy == 0.) {
        return (yaw, pitch);
    }

    let (vertical, horizontal) = (pitch + dy * RADIANS_PER_PIXEL).sin_cos();
    let mut yaw = yaw - dx * RADIANS_PER_PIXEL;
    let pitch = if vertical.abs() <= 0.9 {
        if horizontal < 0. {
            yaw += std::f32::consts::PI;
        }
        vertical.atan2(horizontal.abs())
    } else {
        pitch
    };
    (yaw.rem_euclid(std::f32::consts::TAU), pitch)
}

fn lerp_vec3(a: &Vec3, b: &Vec3, t: f32) -> Vec3 {
    Vec3::new(
        a.x + (b.x - a.x) * t,
        a.y + (b.y - a.y) * t,
        a.z + (b.z - a.z) * t,
    )
}

fn script_view_window(horizontal: f64, vertical: f64) -> Option<[f32; 2]> {
    let axes = [horizontal.trunc(), vertical.trunc()];
    axes.iter()
        .all(|axis| (1.0..=f64::from(i32::MAX)).contains(axis))
        .then(|| axes.map(|axis| axis as f32 / 1000.0))
}

#[cfg(test)]
mod tests {
    #[test]
    fn script_view_window_truncates_each_axis_before_scaling() {
        assert_eq!(super::script_view_window(625.9, 250.9), Some([0.625, 0.25]));
        assert_eq!(super::script_view_window(625.9, 0.9), None);
        assert_eq!(super::script_view_window(f64::NAN, 250.9), None);
    }

    use super::*;

    #[test]
    fn field_wheel_pull_has_a_partial_detent_threshold_and_uses_only_the_sign() {
        let pull = 0.25;
        assert_eq!(field_wheel_pull(pull, 19.0 / 120.0), pull);
        assert_eq!(field_wheel_pull(pull, -19.0 / 120.0), pull);
        assert_eq!(field_wheel_pull(pull, 20.0 / 120.0), 0.30);
        assert_eq!(field_wheel_pull(pull, -20.0 / 120.0), 0.20);
        assert_eq!(field_wheel_pull(pull, 3.0), 0.30);
        assert_eq!(field_wheel_pull(0.78, 1.0), 0.80);
    }

    #[test]
    fn pal5_free_camera_wheel_dollies_with_a_fractional_detent_and_distance_limits() {
        assert_eq!(free_camera_wheel_distance(260.0, 0.25), 257.0);
        assert_eq!(free_camera_wheel_distance(260.0, -0.5), 266.0);
        assert_eq!(free_camera_wheel_distance(260.0, 0.05), 260.0);
        assert_eq!(free_camera_wheel_distance(10.0, 1.0), 5.0);
        assert_eq!(free_camera_wheel_distance(595.0, -1.0), 600.0);
    }

    #[test]
    fn prequel_free_camera_wheel_scales_the_lens_in_whole_detents() {
        assert_eq!(free_camera_wheel_lens(1.0, 0.99), 1.0);
        assert_eq!(free_camera_wheel_lens(1.0, 2.75), 0.90);
        assert_eq!(free_camera_wheel_lens(1.0, -2.75), 1.10);
        assert_eq!(free_camera_wheel_lens(0.31, 1.0), 0.30);
        assert_eq!(free_camera_wheel_lens(1.29, -1.0), 1.30);
    }

    #[test]
    fn automatic_camera_pull_shares_wheel_zoom_and_preserves_release_overshoot() {
        let mut pull = AutoCameraPull {
            direction: CameraPullDirection::Grow,
            ..Default::default()
        };
        let zoom = pull.advance(0.4, CameraWorld::Field, 3.0);
        assert!((zoom - 0.65).abs() < 1e-6);

        pull.direction = CameraPullDirection::Release;
        let zoom = pull.advance(zoom, CameraWorld::Cutscene, 2.0);
        let zoom = pull.advance(zoom, CameraWorld::Field, 0.5);
        assert!((zoom - 0.525).abs() < 1e-6);
        let zoom = pull.advance(zoom, CameraWorld::Field, 0.75);
        assert!((zoom - 0.275).abs() < 1e-6);
        assert_eq!(pull.advance(zoom, CameraWorld::Field, 1.0), zoom);
    }

    #[test]
    fn free_camera_drag_uses_signed_pixel_angles_and_wraps_yaw() {
        let (yaw, pitch) = free_camera_drag(0., 0., (100., 200.));
        assert!((yaw.to_degrees() - 345.).abs() < 0.0001);
        assert!((pitch.to_degrees() - 30.).abs() < 0.0001);
    }

    #[test]
    fn debug_drag_pitches_then_yaws_at_four_tenths_of_a_degree_without_moving_the_eye() {
        let eye = Vec3::new(80.0, 100.0, -20.0);
        let mut transform = Transform::new();
        transform.set_position(&eye);
        rotate_debug_view(&mut transform, 100.0, 75.0);
        let (sin_yaw, cos_yaw) = 40_f32.to_radians().sin_cos();
        let (sin_pitch, cos_pitch) = 30_f32.to_radians().sin_cos();
        let view = transform.matrix();
        let position = transform.position();
        assert_eq!([position.x, position.y, position.z], [eye.x, eye.y, eye.z]);
        assert!((view[0][2] + sin_yaw * cos_pitch).abs() < 1e-6);
        assert!((view[1][2] - sin_pitch).abs() < 1e-6);
        assert!((view[2][2] - cos_yaw * cos_pitch).abs() < 1e-6);
    }

    #[test]
    fn debug_translation_uses_the_pitched_forward_basis_and_independent_strafe_speed() {
        let mut transform = Transform::new();
        rotate_debug_view(&mut transform, 0.0, 75.0);
        let offset = debug_view_translation(&transform, 1.0, 1.0, 0.5);
        assert!((offset.x - 120.0).abs() < 1e-4);
        assert!((offset.y + 80.0).abs() < 1e-4);
        assert!((offset.z + 160.0 * 30_f32.to_radians().cos()).abs() < 1e-4);
    }

    #[test]
    fn ordinary_spawn_camera_offsets_the_eye_from_the_grounded_leader() {
        let actor = Vec3::new(700.0, 40.0, 300.0);
        let eye = follow_eye(
            actor,
            DEFAULT_FOLLOW_YAW,
            DEFAULT_FOLLOW_PITCH,
            DEFAULT_FOLLOW_DISTANCE,
        );
        assert!(Vec3::sub(&eye, &Vec3::new(700.0, 240.0, 500.0)).norm() < 1e-4);
    }

    #[test]
    fn optional_follow_recenter_uses_the_title_specific_indoor_rule() {
        assert_eq!(optional_follow_offset(GameType::PAL5, 1), None);
        assert_eq!(
            optional_follow_offset(GameType::PAL5, 2),
            Some((201.0, 100.0))
        );
        assert_eq!(
            optional_follow_offset(GameType::PAL5Q, 2),
            Some((101.0, 30.0))
        );
        assert_eq!(
            optional_follow_offset(GameType::PAL5Q, 0),
            Some((201.0, 100.0))
        );
    }

    #[test]
    fn debug_axis_last_press_wins_and_releasing_either_key_clears_the_axis() {
        let mut axis = 0.0;
        update_debug_axis(&mut axis, true, false, false);
        assert_eq!(axis, 1.0);
        update_debug_axis(&mut axis, false, true, false);
        assert_eq!(axis, -1.0);
        update_debug_axis(&mut axis, false, false, true);
        update_debug_axis(&mut axis, false, false, false);
        assert_eq!(axis, 0.0);
    }

    #[test]
    fn static_speed_transition_uses_longer_travel_and_samples_before_advancing() {
        let from = Vec3::new(0.0, 0.0, 0.0);
        let eye = Vec3::new(10.0, 0.0, 0.0);
        let look = Vec3::new(30.0, 0.0, 0.0);
        let mut lerp = CameraLerp::at_speed(from, from, eye, look, 15.0).unwrap();
        let first = lerp.step(CameraWorld::Field, 1.0);
        assert_eq!((first.0.x, first.1.x, first.2), (0.0, 0.0, false));
        let paused = lerp.step(CameraWorld::Paused, 5.0);
        assert_eq!((paused.0.x, paused.1.x, paused.2), (5.0, 15.0, false));
        let resumed = lerp.step(CameraWorld::Cutscene, 1.0);
        assert_eq!((resumed.0.x, resumed.1.x, resumed.2), (5.0, 15.0, false));
        let end = lerp.step(CameraWorld::Field, 0.0);
        assert_eq!((end.0.x, end.1.x, end.2), (10.0, 30.0, true));
    }

    #[test]
    fn static_speed_transition_skips_a_short_look_blend_and_handles_nonpositive_speed() {
        let from = Vec3::new(0.0, 0.0, 0.0);
        let eye = Vec3::new(10.0, 0.0, 0.0);
        let look = Vec3::new(2.0, 0.0, 0.0);
        let mut held = CameraLerp::at_speed(from, from, eye, look, 0.0).unwrap();
        held.step(CameraWorld::Field, 3.0);
        let (eye_sample, look_sample, done) = held.step(CameraWorld::Field, 0.0);
        assert_eq!((eye_sample.x, look_sample.x, done), (0.0, 2.0, false));
        assert!(CameraLerp::at_speed(from, from, eye, look, -1.0).is_none());
        assert!(CameraLerp::at_speed(from, from, from, from, 0.0).is_none());
    }

    #[test]
    fn free_camera_drag_rejects_vertical_limit_without_discarding_yaw() {
        for sign in [-1., 1.] {
            let pitch = sign * 63_f32.to_radians();
            let (yaw, new_pitch) = free_camera_drag(0., pitch, (-20., sign * 10.));
            assert!((yaw.to_degrees() - 3.).abs() < 0.0001);
            assert_eq!(new_pitch, pitch);

            let (_, new_pitch) = free_camera_drag(yaw, pitch, (0., -sign * 20.));
            assert!((new_pitch.to_degrees() - sign * 60.).abs() < 0.0001);
        }
    }

    #[test]
    fn free_camera_recovers_at_a_ramped_speed_but_contracts_immediately() {
        let look = Vec3::new(0., 0., 0.);
        let dir = Vec3::new(1., 0., 0.);
        let mut recovery = FreeCameraRecovery {
            previous: Some((look, 30.)),
            ..Default::default()
        };
        assert_eq!(recovery.constrain(look, dir, 260., 0.), 30.);
        assert_eq!(recovery.constrain(look, dir, 260., 0.1), 60.);
        recovery.previous = Some((look, 60.));
        assert_eq!(recovery.constrain(look, dir, 260., 0.1), 100.);
        recovery.previous = Some((look, 100.));
        assert_eq!(recovery.constrain(look, dir, 260., 1.), 260.);
        assert_eq!(recovery.constrain(look, dir, 40., 0.), 40.);
        assert_eq!(recovery.speed, FreeCameraRecovery::BASE_SPEED);
    }

    #[test]
    fn free_camera_recovery_uses_look_motion_projected_onto_the_eye_direction() {
        let look = Vec3::new(0., 0., 0.);
        let dir = Vec3::new(1., 0., 0.);
        let mut recovery = FreeCameraRecovery {
            previous: Some((look, 30.)),
            ..Default::default()
        };
        assert_eq!(
            recovery.constrain(Vec3::new(20., 0., 0.), dir, 50., 0.1),
            30.
        );
        assert_eq!(
            recovery.constrain(Vec3::new(-8., 0., 0.), dir, 50., 0.1),
            38.
        );
        assert_eq!(
            recovery.constrain(Vec3::new(0., 0., 20.), dir, 50., 0.1),
            50.
        );
    }

    #[test]
    fn cutscene_eye_correction_requires_a_visible_leader_and_no_saved_camera() {
        let eye = Vec3::new(-100., 80., 30.);
        let look = Vec3::new(20., 0., 10.);
        let check = |world: CameraWorld, visible, saved| {
            let eye = world.corrected_eye(eye, look, 0.25, visible, saved);
            [eye.x, eye.y, eye.z]
        };
        assert_eq!(check(CameraWorld::Field, false, true), [-70., 60., 25.]);
        assert_eq!(check(CameraWorld::Cutscene, true, false), [-70., 60., 25.]);
        assert_eq!(
            check(CameraWorld::Cutscene, false, false),
            [-100., 80., 30.]
        );
        assert_eq!(check(CameraWorld::Cutscene, true, true), [-100., 80., 30.]);
        assert_eq!(check(CameraWorld::Other, true, false), [-100., 80., 30.]);
    }

    #[test]
    fn battle_and_pause_do_not_spend_time_on_a_live_camera_blend() {
        let origin = Vec3::new(0., 0., 0.);
        let target = Vec3::new(20., 0., 0.);
        let mut blend = LiveCameraBlend::new(origin, origin, 1000.).unwrap();
        for world in [CameraWorld::Other, CameraWorld::Paused] {
            assert_eq!(
                blend
                    .step(target, target, world.blend_delta(0.5))
                    .unwrap()
                    .0
                    .x,
                0.
            );
        }
        assert_eq!(
            blend
                .step(target, target, CameraWorld::Cutscene.blend_delta(0.5))
                .unwrap()
                .0
                .x,
            0.
        );
        assert_eq!(
            blend
                .step(target, target, CameraWorld::Field.blend_delta(0.5))
                .unwrap()
                .0
                .x,
            10.
        );
    }

    #[test]
    fn path_blend_uses_the_current_target_and_samples_before_advancing() {
        let from = Vec3::new(0., 0., 0.);
        let mut blend = LiveCameraBlend::new(from, from, 1000.).unwrap();
        let first = Vec3::new(10., 0., 0.);
        let moved = Vec3::new(20., 0., 0.);
        let (eye, look) = blend.step(first, first, 0.5).unwrap();
        assert_eq!((eye.x, look.x), (0., 0.));
        let (eye, look) = blend.step(moved, moved, 0.5).unwrap();
        assert_eq!((eye.x, look.x), (10., 10.));
        assert!(blend.step(moved, moved, 0.5).is_none());
    }

    #[test]
    fn path_blend_stops_blending_look_once_it_is_two_units_from_the_anchor() {
        let from = Vec3::new(0., 0., 0.);
        let near = Vec3::new(2., 0., 0.);
        let far = Vec3::new(10., 0., 0.);
        let mut blend = LiveCameraBlend::new(from, from, 10.).unwrap();
        assert_eq!(blend.step(far, near, 0.5).unwrap().1.x, 2.);
        let (eye, look) = blend.step(far, far, 0.5).unwrap();
        assert_eq!((eye.x, look.x), (5., 10.));
        assert!(LiveCameraBlend::new(from, from, 0.9).is_none());
        assert_eq!(
            LiveCameraBlend::new(from, from, 11.).unwrap().duration,
            0.011
        );
    }

    #[test]
    fn fixed_camera_uses_xyz_offsets_from_the_live_look_point() {
        let (eye, look) = fixed_camera_pose([15., 80., -40.], Vec3::new(-200., 5., 95.), -20.);
        assert_eq!([eye.x, eye.y, eye.z], [-185., 95., 55.]);
        assert_eq!([look.x, look.y, look.z], [15., 90., -40.]);
    }

    #[test]
    fn fixed_camera_updates_only_when_the_offset_moves_more_than_one_unit() {
        let mut offset = Vec3::new(-200., 5., 95.);
        update_fixed_offset(&mut offset, Vec3::new(-199., 5., 95.));
        assert_eq!([offset.x, offset.y, offset.z], [-200., 5., 95.]);
        update_fixed_offset(&mut offset, Vec3::new(-199.25, 5.75, 95.));
        assert_eq!([offset.x, offset.y, offset.z], [-199.25, 5.75, 95.]);
    }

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
