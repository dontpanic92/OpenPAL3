use crosscom::ComRc;
use radiance::{
    comdef::{IEntity, IEntityExt},
    math::{Mat44, Vec3},
    scene::Camera,
};
use serde::{Deserialize, Serialize};

/// Anchor kind of a persisted [`AdventureCameraSnapshot`]. The live camera
/// keeps a `ComRc<IEntity>` for role-focus shots; the save format stores only
/// the kind and the sampled anchor position.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AdventureCameraAnchorSnapshot {
    Player,
    Role,
    Object(u16),
    Stored,
}

/// Serializable slice of the field camera state.
///
/// PAL3 saves did not rebuild the fixed-view camera on load (the scene entry
/// procedure takes the "already visited" branch and skips its `CameraSet` /
/// `CameraDefault` commands), so the view at load time differed from the view
/// at save time. Persisting the orbit pose + follow flag lets the load path
/// restore the exact framing; scripted camera commands that do run on load
/// still override it afterwards, matching normal play.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct AdventureCameraSnapshot {
    target: Vec3,
    yaw: f32,
    pitch: f32,
    distance: f32,
    fov: f32,
    horizontal_direction: Option<(f32, f32)>,
    following: bool,
    yaw_remaining: f32,
    world_rotation: Vec3,
    anchor_position: Vec3,
    anchor: AdventureCameraAnchorSnapshot,
}

#[derive(Clone, Copy)]
pub(crate) struct AdventureCameraPose {
    target: Vec3,
    yaw: f32,
    pitch: f32,
    distance: f32,
    fov: f32,
    horizontal_direction: Option<(f32, f32)>,
}

pub(super) struct AdventureCamera {
    pose: AdventureCameraPose,
    // The native camera opcodes all address the same mutable task at d8e4c0.
    tween: Option<CameraTween>,
    anchor: CameraAnchor,
    anchor_position: Vec3,
    yaw_remaining: f32,
    town: bool,
    following: bool,
    listener_at_target: bool,
    world_rotation: Vec3,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum CameraTweenTarget {
    Distance(f32),
    Orbit {
        yaw: f32,
        pitch: f32,
    },
    Eye(Vec3),
    Wag {
        yaw: f32,
        pitch: f32,
    },
    WagAndZoom {
        yaw: f32,
        pitch: f32,
        distance: f32,
    },
    Reframe {
        eye: Vec3,
        yaw: f32,
        pitch: f32,
        distance: f32,
    },
    Quake(f32),
}

struct CameraTween {
    target: CameraTweenTarget,
    from: AdventureCameraPose,
    duration: f32,
    elapsed: f32,
    eased: bool,
    phase: f32,
}

enum CameraAnchor {
    Player,
    Role(ComRc<IEntity>),
    Object(u16),
    Stored,
}

impl AdventureCamera {
    pub(super) fn new(position: Vec3, town: bool) -> Self {
        let anchor_position = Self::raise_anchor(position, town);
        Self {
            pose: AdventureCameraPose::preset(anchor_position, i32::from(town)).unwrap(),
            tween: None,
            anchor: CameraAnchor::Player,
            anchor_position,
            yaw_remaining: 0.,
            town,
            following: true,
            listener_at_target: false,
            world_rotation: Vec3::new_zeros(),
        }
    }

    pub(super) fn set_following(&mut self, following: bool) {
        self.following = following;
    }

    pub(super) fn set_listener_at_target(&mut self, enabled: bool) {
        self.listener_at_target = enabled;
    }

    pub(super) fn apply_scene_entry(
        &mut self,
        camera: &mut Camera,
        mirrored: bool,
        previous_direction: Option<(f32, f32)>,
    ) {
        camera.set_clip_planes(50., 6000.);
        if mirrored {
            self.pose = AdventureCameraPose::preset(self.anchor_position, 2).unwrap();
        }
        // PAL3A 423603..4236a5 publishes the preset with the old override still in
        // effect, then copies the computed forward XZ for M19 or clears the override.
        self.pose.horizontal_direction = previous_direction;
        self.apply(camera);
        self.pose.horizontal_direction = if mirrored {
            let forward = self.pose.offset(-1.);
            Some((forward.x, forward.z))
        } else {
            None
        };
    }

    pub(super) fn horizontal_direction(&self) -> Option<(f32, f32)> {
        self.pose.horizontal_direction
    }

    pub(super) fn distance(&self) -> f32 {
        self.pose.distance
    }

    pub(super) fn set_distance(&mut self, distance: f32) {
        self.pose.distance = distance;
    }

    pub(super) fn set_yaw(&mut self, yaw: f32) {
        self.pose.yaw = yaw;
        self.yaw_remaining = 0.;
    }

    pub(super) fn set_horizontal_direction(&mut self, x: f32, z: f32) {
        let direction = normalize_camera_direction(Vec3::new(x, 0., z));
        self.pose.horizontal_direction = Some((direction.x, direction.z));
    }

    pub(super) fn clear_horizontal_direction(&mut self) {
        self.pose.horizontal_direction = None;
    }

    pub(super) fn set_world_rotation(&mut self, rotation: Vec3) {
        self.world_rotation = Vec3::new(
            rotation.x.to_radians(),
            rotation.y.to_radians(),
            rotation.z.to_radians(),
        );
    }

    pub(super) fn world_rotation(&self) -> Vec3 {
        Vec3::new(
            self.world_rotation.x.to_degrees(),
            self.world_rotation.y.to_degrees(),
            self.world_rotation.z.to_degrees(),
        )
    }

    pub(super) fn movement_basis(&self) -> Mat44 {
        let mut camera = Camera::new();
        self.pose.apply(&mut camera);
        camera.transform().matrix().clone()
    }

    pub(super) fn is_following(&self) -> bool {
        self.following
    }

    pub(super) fn set_preset(&mut self, position: Vec3, preset: i32) {
        self.anchor = CameraAnchor::Player;
        self.anchor_position = Self::raise_anchor(position, self.town);
        if let Some(mut pose) = AdventureCameraPose::preset(self.anchor_position, preset) {
            pose.horizontal_direction = self.pose.horizontal_direction;
            self.pose = pose;
        } else {
            self.pose.target = self.anchor_position;
        }
        self.yaw_remaining = 0.;
        self.following = true;
    }

    pub(super) fn set_eye(&mut self, eye: Vec3, yaw: f32, pitch: f32, distance: f32) {
        self.pose.yaw = yaw;
        self.pose.pitch = pitch;
        self.pose.distance = distance;
        self.pose.place_eye(eye);
        self.yaw_remaining = 0.;
    }

    pub(super) fn start_tween(&mut self, target: CameraTweenTarget, duration: f32, easing: i32) {
        self.tween = Some(CameraTween {
            target,
            from: self.pose,
            duration,
            elapsed: 0.,
            eased: easing == 1,
            phase: 0.,
        });
    }

    pub(super) fn step_tween(&mut self, delta: f32, random: impl FnOnce() -> u32) -> bool {
        let Some(tween) = self.tween.as_mut() else {
            return false;
        };
        // 4322c0 polls before updating: the endpoint frame remains active.
        if tween.elapsed >= tween.duration || !tween.duration.is_finite() {
            return false;
        }
        tween.elapsed = (tween.elapsed + delta).min(tween.duration);
        let time = tween.elapsed / tween.duration;
        let t = if tween.eased {
            (1. - (time * std::f32::consts::PI).cos()) * 0.5
        } else {
            time
        };
        let blend = |from, to| (1. - t) * from + t * to;
        match tween.target {
            CameraTweenTarget::Distance(distance) => {
                self.pose.distance = blend(tween.from.distance, distance);
            }
            CameraTweenTarget::Eye(eye) => {
                self.pose.place_eye(Vec3::lerp(&tween.from.eye(), &eye, t));
            }
            CameraTweenTarget::Orbit { yaw, pitch } | CameraTweenTarget::Wag { yaw, pitch } => {
                let eye = self.pose.eye();
                self.pose.yaw = blend(tween.from.yaw, yaw);
                self.pose.pitch = blend(tween.from.pitch, pitch);
                if matches!(tween.target, CameraTweenTarget::Wag { .. }) {
                    self.pose.place_eye(eye);
                }
                self.yaw_remaining = 0.;
            }
            CameraTweenTarget::WagAndZoom {
                yaw,
                pitch,
                distance,
            } => {
                let eye = self.pose.eye();
                self.pose.yaw = blend(tween.from.yaw, yaw);
                self.pose.pitch = blend(tween.from.pitch, pitch);
                self.pose.distance = blend(tween.from.distance, distance);
                self.pose.place_eye(eye);
            }
            CameraTweenTarget::Reframe {
                eye,
                yaw,
                pitch,
                distance,
            } => {
                self.pose.yaw = blend(tween.from.yaw, yaw);
                self.pose.pitch = blend(tween.from.pitch, pitch);
                self.pose.distance = blend(tween.from.distance, distance);
                self.pose.place_eye(Vec3::lerp(&tween.from.eye(), &eye, t));
                self.yaw_remaining = 0.;
            }
            CameraTweenTarget::Quake(amplitude) => {
                let noise = (random() % 100) as f32 * 0.01;
                let mut eye = tween.from.eye();
                if time < 1. {
                    tween.phase += delta * 60.;
                    eye.y += (noise + tween.phase.sin()) * (1. - time) * 0.5 * amplitude;
                }
                self.pose.place_eye(eye);
            }
        }
        true
    }

    pub(super) fn pose(&self) -> AdventureCameraPose {
        self.pose
    }

    pub(super) fn restore_pose(&mut self, mut pose: AdventureCameraPose) {
        // 41d410 does not change the follow flag or pending yaw.
        pose.horizontal_direction = self.pose.horizontal_direction;
        self.pose = pose;
    }

    pub(crate) fn snapshot(&self) -> AdventureCameraSnapshot {
        let anchor = match &self.anchor {
            CameraAnchor::Player => AdventureCameraAnchorSnapshot::Player,
            CameraAnchor::Role(_) => AdventureCameraAnchorSnapshot::Role,
            CameraAnchor::Object(id) => AdventureCameraAnchorSnapshot::Object(*id),
            CameraAnchor::Stored => AdventureCameraAnchorSnapshot::Stored,
        };
        AdventureCameraSnapshot {
            target: self.pose.target,
            yaw: self.pose.yaw,
            pitch: self.pose.pitch,
            distance: self.pose.distance,
            fov: self.pose.fov,
            horizontal_direction: self.pose.horizontal_direction,
            following: self.following,
            yaw_remaining: self.yaw_remaining,
            world_rotation: self.world_rotation,
            anchor_position: self.anchor_position,
            anchor,
        }
    }

    /// Restore a saved view. Scene-derived traits (`town`, listener mode and
    /// the camera currently owning the anchor lookups) stay as created by the
    /// load path; only the view state captured at save time is applied.
    pub(crate) fn restore_snapshot(&mut self, snapshot: AdventureCameraSnapshot) {
        self.pose = AdventureCameraPose {
            target: snapshot.target,
            yaw: snapshot.yaw,
            pitch: snapshot.pitch,
            distance: snapshot.distance,
            fov: snapshot.fov,
            horizontal_direction: snapshot.horizontal_direction,
        };
        self.following = snapshot.following;
        self.yaw_remaining = snapshot.yaw_remaining;
        self.world_rotation = snapshot.world_rotation;
        self.anchor_position = snapshot.anchor_position;
        self.anchor = match snapshot.anchor {
            AdventureCameraAnchorSnapshot::Player => CameraAnchor::Player,
            // The focused role entity is not persisted; keep following the
            // player instead of freezing on a stale stored anchor.
            AdventureCameraAnchorSnapshot::Role => CameraAnchor::Player,
            AdventureCameraAnchorSnapshot::Object(id) => CameraAnchor::Object(id),
            AdventureCameraAnchorSnapshot::Stored => CameraAnchor::Stored,
        };
        self.tween = None;
    }

    pub(super) fn focus_point(&mut self, point: Vec3) {
        self.anchor = CameraAnchor::Stored;
        self.anchor_position = point;
    }

    pub(super) fn focus_role(&mut self, role: Option<ComRc<IEntity>>) -> bool {
        self.anchor = role.map_or(CameraAnchor::Stored, CameraAnchor::Role);
        if matches!(self.anchor, CameraAnchor::Stored) {
            self.anchor_position = Self::raise_anchor(self.anchor_position, self.town);
            self.pose.target = self.anchor_position;
            return true;
        }
        false
    }

    pub(super) fn focus_object(&mut self, id: u16) {
        self.anchor = CameraAnchor::Object(id);
    }

    fn raise_anchor(mut position: Vec3, town: bool) -> Vec3 {
        if town {
            position.y += 32.;
        }
        position
    }

    fn sample_anchor(&mut self, player: Vec3, object_position: impl FnOnce(u16) -> Option<Vec3>) {
        let position = match &self.anchor {
            CameraAnchor::Player => player,
            CameraAnchor::Role(role) => role.transform().borrow().position(),
            CameraAnchor::Object(id) => object_position(*id).unwrap_or(self.anchor_position),
            CameraAnchor::Stored => self.anchor_position,
        };
        // 41c280 adds to the cached coordinate in town even without an entity.
        self.anchor_position = Self::raise_anchor(position, self.town);
    }

    /// Rotate the camera horizontally while the right mouse button is dragged.
    /// Mirrors the wheel path: only while following in a field (non-town)
    /// scene without a scripted horizontal direction override.
    #[cfg(ohos)]
    pub(super) fn drag_turn(&mut self, dx: f32) {
        if self.following
            && !self.town
            && self.pose.horizontal_direction.is_none()
            && dx.is_finite()
        {
            const RADIANS_PER_PIXEL: f32 = 0.0045;
            // Dragging right turns the view left (inverted per user feedback).
            self.pose.yaw += dx * RADIANS_PER_PIXEL;
        }
    }

    pub(super) fn set_wheel_turn(&mut self, notches: f32) {
        if self.following
            && !self.town
            && self.pose.horizontal_direction.is_none()
            && notches.is_finite()
            && notches != 0.
        {
            // Both retail input paths replace the pending turn with the polled DirectInput delta.
            self.yaw_remaining = (notches * 8_f32.to_radians()).clamp(-1.57, 1.57);
        }
    }

    pub(super) fn advance(
        &mut self,
        position: Vec3,
        bounds: Option<(Vec3, Vec3)>,
        delta: f32,
        yaw_input: f32,
        object_position: impl FnOnce(u16) -> Option<Vec3>,
    ) -> bool {
        if !self.following {
            return false;
        }
        self.sample_anchor(position, object_position);
        let anchor = self.anchor_position;
        let offset = Vec3::sub(&self.pose.target, &anchor);
        let distance = offset.norm();
        // PAL3 41c280 / PAL3A 419a40 approach a radius of 20, not the actor position itself.
        if distance > 0.05 {
            let step = (20. - distance) * 4.6 * delta;
            let next = Vec3::add(
                &self.pose.target,
                &Vec3::scalar_mul(step / distance, &offset),
            );
            self.pose.target = if Vec3::dot(&offset, &Vec3::sub(&next, &anchor)) <= 0. {
                anchor
            } else {
                next
            };
        }

        if let Some((min, max)) = bounds.filter(|_| self.town) {
            self.pose.target.x = self.pose.target.x.min(max.x - 120.).max(min.x + 120.);
            self.pose.target.z = self.pose.target.z.min(max.z - 120.).max(min.z + 120.);
        }

        if self.pose.horizontal_direction.is_none() {
            if !self.town {
                self.pose.yaw += yaw_input * delta * 1.5;
            }
            let turn_step = self.yaw_remaining * delta * 32.;
            if turn_step.abs() >= self.yaw_remaining.abs() {
                self.pose.yaw += self.yaw_remaining;
                self.yaw_remaining = 0.;
            } else {
                self.pose.yaw += turn_step;
                self.yaw_remaining -= turn_step;
            }
        }
        true
    }

    pub(super) fn apply(&self, camera: &mut Camera) {
        self.pose.apply(camera);
        camera.set_audio_listener_position(self.listener_at_target.then_some(self.pose.target));
        // The native scene-graph stack left-multiplies X, Y, Z rotations
        // around the world origin. Moving the camera by their inverse keeps
        // gameplay positions and the authored camera pose unmodified.
        let rotation = self.world_rotation;
        camera
            .transform_mut()
            .rotate_axis_angle(&Vec3::BACK, -rotation.z)
            .rotate_axis_angle(&Vec3::UP, -rotation.y)
            .rotate_axis_angle(&Vec3::EAST, -rotation.x);
    }
}

impl AdventureCameraPose {
    fn preset(target: Vec3, preset: i32) -> Option<Self> {
        let (yaw, pitch, distance, fov) = match preset {
            0 => (f32::from_bits(0xbf6b3e12), -0.53, 1144., 26.),
            1 => (f32::from_bits(0x3f14848b), -0.34, 688., 24.05),
            2 => (f32::from_bits(0xbf14848b), -0.34, 688., 24.05),
            3 => (0., -0.34, 688., 24.05),
            _ => return None,
        };
        Some(Self {
            target,
            yaw,
            pitch,
            distance,
            fov,
            horizontal_direction: None,
        })
    }

    fn offset(&self, distance: f32) -> Vec3 {
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        if let Some((x, z)) = self.horizontal_direction {
            // PAL3A replaces X/Z after computing the pitched forward vector, then normalizes again.
            let forward = normalize_camera_direction(Vec3::new(x, sin_pitch, z));
            return Vec3::scalar_mul(-distance, &forward);
        }
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        Vec3::new(
            -sin_yaw * cos_pitch * distance,
            -sin_pitch * distance,
            cos_yaw * cos_pitch * distance,
        )
    }

    fn eye(&self) -> Vec3 {
        Vec3::add(&self.target, &self.offset(self.distance))
    }

    fn place_eye(&mut self, eye: Vec3) {
        self.target = Vec3::sub(&eye, &self.offset(self.distance));
    }

    fn apply(&self, camera: &mut Camera) {
        crate::openpal3::set_gameplay_camera_fov(camera, self.fov);
        let eye = self.eye();
        let look_at = if self.distance > 0. {
            self.target
        } else {
            Vec3::sub(&eye, &self.offset(128.))
        };
        camera.transform_mut().set_position(&eye).look_at(&look_at);
    }
}

fn normalize_camera_direction(direction: Vec3) -> Vec3 {
    let length = direction.norm();
    if length < 0.005 {
        Vec3::UP
    } else {
        Vec3::scalar_mul(1. / (length + f32::EPSILON), &direction)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pal3a_opcode_181_overrides_the_horizontal_view_without_turning_yaw() {
        let target = Vec3::new(500., 200., -100.);
        let mut camera = AdventureCamera::new(target, false);
        camera.set_preset(target, 1);
        let before = camera.pose();
        camera.yaw_remaining = 0.08;
        // M01/1404 and M14/1006: retail refresh with pitch -0.34 and distance 688.
        for (x, z, expected) in [
            (
                -588.62_f32 - -586.85,
                702.7_f32 - 806.15,
                Vec3::new(-11.16538, -217.655, -652.5684),
            ),
            (
                96.32_f32 - -96.75,
                27.63_f32 - 27.41,
                Vec3::new(652.6635, -217.655, 0.743697),
            ),
        ] {
            camera.set_horizontal_direction(x, z);
            camera.restore_pose(before);
            let pose = camera.pose();
            let observed = Vec3::sub(&pose.target, &pose.eye());
            assert!(Vec3::sub(&observed, &expected).norm() < 0.001);
            assert!(camera.advance(target, None, 0.05, 1., |_| None));
            assert_eq!(camera.pose().yaw, before.yaw);
            assert_eq!(camera.yaw_remaining, 0.08);
        }
        camera.set_horizontal_direction(0., 0.);
        let pose = camera.pose();
        let eye = pose.eye();
        assert_eq!((eye.x, eye.z), (pose.target.x, pose.target.z));
        assert!((eye.y - pose.target.y - pose.distance).abs() < 0.001);
    }

    #[test]
    fn pal3a_opcode_198_restores_normal_orbit_and_releases_pending_yaw() {
        let player = Vec3::new(500., 200., -100.);
        let mut camera = AdventureCamera::new(player, false);
        camera.set_preset(player, 1);
        let normal = camera.pose();
        camera.yaw_remaining = 0.08;
        camera.set_horizontal_direction(193.07, 0.22);
        let overridden_eye = camera.pose().eye();

        camera.clear_horizontal_direction();
        camera.clear_horizontal_direction();
        let restored = camera.pose();
        assert!(Vec3::sub(&overridden_eye, &restored.eye()).norm() > 100.);
        assert!(Vec3::sub(&restored.eye(), &normal.eye()).norm() < 0.001);
        assert!(Vec3::sub(&restored.target, &normal.target).norm() < 0.001);
        assert!(camera.advance(player, None, 0.05, 0., |_| None));
        assert_eq!(camera.pose().yaw, normal.yaw + 0.08);
    }

    #[test]
    fn field_scene_entry_uses_retail_depth_range_across_viewport_changes() {
        let mut camera = Camera::new();
        AdventureCamera::new(Vec3::new_zeros(), false).apply_scene_entry(&mut camera, false, None);
        for aspect in [4. / 3., 16. / 9.] {
            camera.set_aspect(aspect);
            let projection = camera.projection_matrix();
            let ndc_z = |z: f32| (projection[2][2] * z + projection[2][3]) / -z;
            assert!((ndc_z(-50.) + 1.).abs() < 1e-6);
            assert!((ndc_z(-6000.) - 1.).abs() < 1e-6);
            assert!(ndc_z(-49.) < -1.);
            assert!(ndc_z(-6001.) > 1.);
        }
    }

    #[test]
    fn field_projection_preserves_each_preset_and_keeps_the_43_vertical_edges() {
        for (id, horizontal, vertical) in [
            (0, 26., 19.647),
            (1, 24.05, 18.154),
            (2, 24.05, 18.154),
            (3, 24.05, 18.154),
        ] {
            let preset = AdventureCameraPose::preset(Vec3::new_zeros(), id).unwrap();
            let mut camera = Camera::new();
            preset.apply(&mut camera);
            let baseline = *camera.projection_matrix();
            let fov = |scale: f32| (2. * scale.recip().atan()).to_degrees();
            assert!((fov(baseline[0][0]) - horizontal).abs() < 0.002);
            assert!((fov(baseline[1][1]) - vertical).abs() < 0.002);
            for (aspect, ratio) in [(16. / 9., 0.75), (2560. / 1080., 0.5625), (4. / 3., 1.)] {
                camera.set_aspect(aspect);
                let projection = camera.projection_matrix();
                assert!((projection[0][0] / baseline[0][0] - ratio).abs() < 1e-6);
                assert_eq!(projection[1][1], baseline[1][1]);
            }
        }
    }

    #[test]
    fn team_camera_distance_changes_without_replacing_the_pose() {
        let mut camera = AdventureCamera::new(Vec3::new(10., 20., 30.), false);
        let initial = camera.pose();
        camera.set_distance(600.);
        assert_eq!(camera.distance(), 600.);
        assert_eq!(camera.pose().target.x, initial.target.x);
        assert_eq!(camera.pose().target.y, initial.target.y);
        assert_eq!(camera.pose().target.z, initial.target.z);
        assert_eq!(camera.pose().yaw, initial.yaw);
        assert_eq!(camera.pose().pitch, initial.pitch);
        camera.set_distance(initial.distance);
        assert_eq!(camera.distance(), initial.distance);
    }

    #[test]
    fn scripted_camera_yaw_sets_radians_without_replacing_other_pose_fields() {
        let mut camera = AdventureCamera::new(Vec3::new(10., 20., 30.), false);
        let initial = camera.pose();
        camera.yaw_remaining = 0.5;
        camera.set_yaw(-4.37);
        assert_eq!(camera.pose().yaw, -4.37);
        assert_eq!(camera.yaw_remaining, 0.);
        assert_eq!(camera.pose().pitch, initial.pitch);
        assert_eq!(camera.pose().distance, initial.distance);
        assert_eq!(camera.pose().target.x, initial.target.x);
        assert_eq!(camera.pose().target.y, initial.target.y);
        assert_eq!(camera.pose().target.z, initial.target.z);
    }

    #[test]
    fn world_rotation_moves_the_camera_around_the_origin_without_changing_the_pose() {
        let mut camera = AdventureCamera::new(Vec3::new(10., 20., 30.), false);
        let mut rendered = Camera::new();
        camera.apply(&mut rendered);
        let base = rendered.transform().clone();
        let movement = camera.movement_basis();
        let pose = camera.pose();
        camera.set_world_rotation(Vec3::new(1., -2., 3.));
        camera.apply(&mut rendered);
        for row in 0..4 {
            for column in 0..4 {
                assert_eq!(camera.movement_basis()[row][column], movement[row][column]);
            }
        }
        let mut expected = base.clone();
        expected
            .rotate_axis_angle(&Vec3::BACK, -3_f32.to_radians())
            .rotate_axis_angle(&Vec3::UP, 2_f32.to_radians())
            .rotate_axis_angle(&Vec3::EAST, -1_f32.to_radians());
        for row in 0..4 {
            for column in 0..4 {
                assert!(
                    (rendered.transform().matrix()[row][column] - expected.matrix()[row][column])
                        .abs()
                        < 1e-5
                );
            }
        }
        assert!((base.position().z - rendered.transform().position().z).abs() > 1.);
        assert_eq!(Vec3::sub(&camera.pose().target, &pose.target).norm(), 0.);
        assert_eq!(camera.pose().yaw, pose.yaw);
        assert_eq!(camera.pose().pitch, pose.pitch);
        assert_eq!(camera.pose().distance, pose.distance);
        camera.set_world_rotation(Vec3::new_zeros());
        camera.apply(&mut rendered);
        assert_eq!(
            Vec3::sub(&rendered.transform().position(), &base.position()).norm(),
            0.
        );
    }
    use radiance::scene::CoreEntity;

    fn focus_entity(position: Vec3) -> ComRc<IEntity> {
        let entity = CoreEntity::create("focus".into(), true);
        entity.transform().borrow_mut().set_position(&position);
        entity
    }

    #[test]
    fn focus_samples_the_same_live_entity_until_default_reselects_player() {
        let player = Vec3::new_zeros();
        let initial = Vec3::new(100., 0., 0.);
        let entity = focus_entity(initial);
        let mut camera = AdventureCamera::new(player, false);
        let pose = camera.pose();
        assert!(!camera.focus_role(Some(entity.clone())));
        assert_eq!(camera.pose().target.x, player.x);

        camera.advance(player, None, 1., 0., |_| None);
        assert_eq!(camera.pose().target.x, initial.x);
        let moved = Vec3::new(140., 0., 0.);
        entity.transform().borrow_mut().set_position(&moved);
        camera.restore_pose(pose);
        camera.advance(player, None, 1., 0., |_| None);
        assert_eq!(camera.pose().target.x, moved.x);

        camera.set_preset(player, 0);
        camera.advance(player, None, 1., 0., |_| None);
        assert_eq!(camera.pose().target.x, player.x);
    }

    #[test]
    fn camera_tween_reaches_endpoint_before_retiring_and_zero_duration_does_not_move() {
        let origin = Vec3::new_zeros();
        let mut camera = AdventureCamera::new(origin, false);
        let begin = camera.pose();
        camera.start_tween(CameraTweenTarget::Distance(400.), 1., 1);
        assert_eq!(camera.pose().distance, begin.distance);
        assert!(camera.step_tween(0.25, || 0));
        assert!((camera.pose().distance - 1035.044).abs() < 0.001);
        assert!(camera.step_tween(1., || 0));
        assert_eq!(camera.pose().distance, 400.);
        assert!(!camera.step_tween(0.25, || 0));

        camera.start_tween(CameraTweenTarget::Eye(Vec3::new(1., 2., 3.)), 0., 0);
        let eye = camera.pose().eye();
        assert!(!camera.step_tween(0.25, || 0));
        assert!(Vec3::sub(&camera.pose().eye(), &eye).norm() < 0.001);
    }

    #[test]
    fn pal3a_opcode_174_blends_angles_and_radius_without_moving_the_eye() {
        for (easing, progress) in [(0, 0.25), (1, 0.14644661)] {
            let mut camera = AdventureCamera::new(Vec3::new(100., -20., 200.), false);
            camera.yaw_remaining = 0.08;
            let initial = camera.pose();
            camera.start_tween(
                CameraTweenTarget::WagAndZoom {
                    yaw: 0.8,
                    pitch: -0.5,
                    distance: 780.,
                },
                8.,
                easing,
            );
            assert!(camera.step_tween(2., || 0));
            let pose = camera.pose();
            assert!((pose.yaw - (initial.yaw + (0.8 - initial.yaw) * progress)).abs() < 1e-5);
            assert!(
                (pose.pitch - (initial.pitch + (-0.5 - initial.pitch) * progress)).abs() < 1e-5
            );
            assert!(
                (pose.distance - (initial.distance + (780. - initial.distance) * progress)).abs()
                    < 0.001
            );
            assert!(Vec3::sub(&pose.eye(), &initial.eye()).norm() < 0.001);
            assert!(camera.step_tween(8., || 0));
            let end = camera.pose();
            assert_eq!((end.yaw, end.pitch, end.distance), (0.8, -0.5, 780.));
            assert!(Vec3::sub(&end.eye(), &initial.eye()).norm() < 0.001);
            assert_eq!(camera.yaw_remaining, 0.08);
            assert!(!camera.step_tween(0., || 0));
        }
    }

    #[test]
    fn quake_ends_at_its_captured_eye_even_on_fast_forward() {
        let mut camera = AdventureCamera::new(Vec3::new_zeros(), false);
        let eye = camera.pose().eye();
        camera.start_tween(CameraTweenTarget::Quake(40.), 1., 0);
        assert!(camera.step_tween(0.125, || 47));
        let displaced = camera.pose().eye();
        assert_eq!((displaced.x, displaced.z), (eye.x, eye.z));
        assert!(displaced.y > eye.y + 20.);
        assert!(camera.step_tween(f32::INFINITY, || 81));
        assert!(Vec3::sub(&camera.pose().eye(), &eye).norm() < 0.001);
        assert!(!camera.step_tween(0.125, || 0));
    }

    #[test]
    #[ignore = "requires PAL3_CAMERA_TWEEN_ORACLE from the original scripted tween handlers"]
    fn camera_tweens_match_original_callback_timelines() {
        #[derive(serde::Deserialize)]
        struct Case {
            opcode: u16,
            target: Vec<f32>,
            duration: f32,
            easing: i32,
            initial: Pose,
            steps: Vec<Step>,
        }
        #[derive(serde::Deserialize)]
        struct Step {
            delta: f32,
            random: u32,
            active: bool,
            #[serde(flatten)]
            pose: Pose,
        }
        #[derive(serde::Deserialize)]
        struct Pose {
            target: [f32; 3],
            eye: [f32; 3],
            yaw: f32,
            pitch: f32,
            radius: f32,
            remaining: f32,
        }
        let cases: Vec<Case> = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CAMERA_TWEEN_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in cases {
            let mut camera = AdventureCamera::new(Vec3::new(100., -20., 200.), false);
            camera.yaw_remaining = 0.08;
            let target = match (case.opcode, case.target.as_slice()) {
                (32, &[distance]) => CameraTweenTarget::Distance(distance),
                (33, &[yaw, pitch]) => CameraTweenTarget::Orbit {
                    yaw: yaw.to_radians(),
                    pitch: pitch.to_radians(),
                },
                (34, &[x, y, z]) => CameraTweenTarget::Eye(Vec3::new(x, y, z)),
                (35, &[yaw, pitch]) => CameraTweenTarget::Wag {
                    yaw: yaw.to_radians(),
                    pitch: pitch.to_radians(),
                },
                (118, &[amplitude]) => CameraTweenTarget::Quake(amplitude),
                (360, &[yaw, pitch, distance, x, y, z]) => CameraTweenTarget::Reframe {
                    eye: Vec3::new(x, y, z),
                    yaw: yaw.to_radians(),
                    pitch: pitch.to_radians(),
                    distance,
                },
                _ => panic!("unexpected oracle command"),
            };
            let check = |camera: &AdventureCamera, expected: &Pose| {
                let pose = camera.pose();
                for (actual, [x, y, z]) in
                    [(pose.target, expected.target), (pose.eye(), expected.eye)]
                {
                    let expected = Vec3::new(x, y, z);
                    assert!(
                        Vec3::sub(&actual, &expected).norm() < 0.002,
                        "opcode {}: {actual:?} != {expected:?}",
                        case.opcode
                    );
                }
                assert!((pose.yaw - expected.yaw).abs() < 1e-5);
                assert!((pose.pitch - expected.pitch).abs() < 1e-5);
                assert!((pose.distance - expected.radius).abs() < 0.001);
                assert!((camera.yaw_remaining - expected.remaining).abs() < 1e-5);
            };
            camera.start_tween(target, case.duration, case.easing);
            check(&camera, &case.initial);
            for step in &case.steps {
                assert_eq!(camera.step_tween(step.delta, || step.random), step.active);
                check(&camera, &step.pose);
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_CAMERA_FOCUS_ORACLE from the original camera anchor handlers"]
    fn scripted_camera_focus_matches_original_anchor_transitions() {
        #[derive(serde::Deserialize)]
        struct Case {
            town: bool,
            dt: f32,
            bounds: ([f32; 3], [f32; 3]),
            samples: Vec<[[f32; 3]; 3]>,
        }
        let cases: Vec<Case> = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CAMERA_FOCUS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vec = |[x, y, z]: [f32; 3]| Vec3::new(x, y, z);
        for case in cases {
            let player = Vec3::new(100., -20., 200.);
            let bounds = Some((vec(case.bounds.0), vec(case.bounds.1)));
            let mut camera = AdventureCamera::new(player, case.town);
            let mut samples = case.samples.into_iter().enumerate();
            let mut check = |camera: &AdventureCamera| {
                let (stage, expected) = samples.next().unwrap();
                for (actual, expected) in [
                    camera.anchor_position,
                    camera.pose.target,
                    camera.pose.eye(),
                ]
                .into_iter()
                .zip(expected.map(vec))
                {
                    assert!(
                        Vec3::sub(&actual, &expected).norm() < 0.001,
                        "town={}, dt={}, stage={stage}: {actual:?} != {expected:?}",
                        case.town,
                        case.dt,
                    );
                }
            };
            let step = |camera: &mut AdventureCamera, object_position| {
                camera.advance(player, bounds, case.dt, 0., |_| object_position);
            };
            camera.focus_point(Vec3::new(-120., 45., 80.));
            check(&camera);
            step(&mut camera, None);
            check(&camera);
            step(&mut camera, None);
            check(&camera);
            camera.set_following(false);
            step(&mut camera, None);
            check(&camera);
            camera.set_following(true);
            camera.focus_object(60);
            check(&camera);
            step(&mut camera, Some(Vec3::new(200., 61., -70.)));
            check(&camera);
            step(&mut camera, Some(Vec3::new(-200., 75., 135.)));
            check(&camera);
            camera.focus_object(61);
            check(&camera);
            step(&mut camera, None);
            check(&camera);
            let actor = focus_entity(player);
            assert!(!camera.focus_role(Some(actor.clone())));
            check(&camera);
            actor
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(130., 23., 140.));
            step(&mut camera, None);
            check(&camera);
            assert!(camera.focus_role(None));
            check(&camera);
            camera.set_preset(player, i32::from(case.town));
            check(&camera);
            assert!(samples.next().is_none());
        }
    }

    #[test]
    fn follow_moves_towards_twenty_units_and_snaps_on_large_overshoot() {
        let origin = Vec3::new_zeros();
        let arrival = Vec3::new(100., 0., 0.);
        let mut follow = AdventureCamera::new(origin, false);
        follow.yaw_remaining = 0.08;
        follow.advance(arrival, None, 1. / 60., 0., |_| None);
        assert!((follow.pose.target.x - 6.133333).abs() < 1e-5);
        assert!((follow.yaw_remaining - 0.03733333).abs() < 1e-6);
        follow.advance(arrival, None, 1., 0., |_| None);
        assert_eq!(follow.pose.target.x, arrival.x);
        assert_eq!(follow.yaw_remaining, 0.);
    }

    #[test]
    fn wheel_replaces_pending_turn_and_uses_retail_detent_scale_and_clamp() {
        let position = Vec3::new_zeros();
        let mut follow = AdventureCamera::new(position, false);
        let yaw = follow.pose.yaw;
        follow.set_wheel_turn(1.);
        follow.advance(position, None, 1. / 64., 0., |_| None);
        assert!((follow.pose.yaw - yaw - 4_f32.to_radians()).abs() < 1e-6);

        follow.set_wheel_turn(-2.);
        follow.advance(position, None, 1. / 32., 0., |_| None);
        assert!((follow.pose.yaw - yaw + 12_f32.to_radians()).abs() < 1e-6);
        assert_eq!(follow.yaw_remaining, 0.);
        follow.set_wheel_turn(30.);
        assert_eq!(follow.yaw_remaining, 1.57);

        let mut town = AdventureCamera::new(position, true);
        town.set_wheel_turn(1.);
        assert_eq!(town.yaw_remaining, 0.);
    }

    #[test]
    fn town_raises_and_clips_the_target_without_manual_turning() {
        let position = Vec3::new(-245., 100., 435.);
        let bounds = (Vec3::new(-300., 0., -400.), Vec3::new(300., 0., 500.));
        let mut follow = AdventureCamera::new(position, true);
        let yaw = follow.pose.yaw;
        follow.advance(position, Some(bounds), 1. / 60., 1., |_| None);
        assert_eq!(
            (
                follow.pose.target.x,
                follow.pose.target.y,
                follow.pose.target.z
            ),
            (-180., 132., 380.)
        );
        assert_eq!(follow.pose.yaw, yaw);
    }

    #[test]
    fn authored_camera_stays_fixed_until_enabled_and_pop_only_restores_pose() {
        let origin = Vec3::new_zeros();
        let scripted_eye = Vec3::new(-79.03, 1116.26, 1523.81);
        let mut camera = AdventureCamera::new(origin, false);
        let saved_pose = camera.pose();

        camera.set_following(false);
        camera.set_eye(
            scripted_eye,
            28.2_f32.to_radians(),
            -34.72_f32.to_radians(),
            1960.,
        );
        assert!(!camera.advance(Vec3::new(900., 0., 0.), None, 1., -1., |_| None));
        assert!(Vec3::sub(&camera.pose().eye(), &scripted_eye).norm() < 0.001);
        assert_eq!(camera.pose().distance, 1960.);

        camera.set_preset(origin, 2);
        camera.yaw_remaining = -0.08;
        assert!(camera.advance(origin, None, 1. / 60., 0., |_| None));
        let pending_turn = camera.yaw_remaining;
        camera.restore_pose(saved_pose);
        assert_eq!(camera.yaw_remaining, pending_turn);
        assert!(Vec3::sub(&camera.pose().eye(), &saved_pose.eye()).norm() < 0.001);

        camera.set_following(false);
        camera.restore_pose(saved_pose);
        assert!(!camera.advance(origin, None, 1., 0., |_| None));
    }

    #[test]
    #[ignore = "requires PAL3_CAMERA_STACK_ORACLE from the original camera state handlers"]
    fn scripted_camera_pose_matches_original_nested_snapshots() {
        let cases: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CAMERA_STACK_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let check_pose = |actual: AdventureCameraPose, expected: &serde_json::Value| {
            for (name, value) in [
                ("yaw", actual.yaw),
                ("pitch", actual.pitch),
                ("distance", actual.distance),
                ("fov", actual.fov),
            ] {
                assert!((value - expected[name].as_f64().unwrap() as f32).abs() < 1e-5);
            }
            for (name, value) in [("eye", actual.eye()), ("target", actual.target)] {
                let [x, y, z]: [f32; 3] = serde_json::from_value(expected[name].clone()).unwrap();
                assert!(Vec3::sub(&value, &Vec3::new(x, y, z)).norm() < 0.001);
            }
        };
        for case in cases.as_array().unwrap() {
            let player = Vec3::new(100., -20., 200.);
            let preset = case["preset"].as_i64().unwrap() as i32;
            let mut camera = AdventureCamera::new(player, case["scene_kind"] == 1);
            camera.set_preset(player, preset);
            let original = camera.pose();
            check_pose(original, &case["original"]);
            camera.set_following(false);
            camera.set_eye(
                Vec3::new(-79.03, 1116.26, 1523.81),
                28.2_f32.to_radians(),
                -34.72_f32.to_radians(),
                1960.,
            );
            let authored = camera.pose();
            check_pose(authored, &case["authored"]);
            camera.set_preset(player, (preset + 1) % 4);
            camera.restore_pose(authored);
            check_pose(camera.pose(), &case["authored"]);
            camera.restore_pose(original);
            check_pose(camera.pose(), &case["restored"]);
        }
    }

    #[test]
    #[ignore = "requires PAL3_CAMERA_ORACLE from the original camera routines"]
    fn follow_matches_original_presets_and_frame_motion() {
        let cases: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_CAMERA_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in cases.as_array().unwrap() {
            let vector = |key| {
                let [x, y, z]: [f32; 3] = serde_json::from_value(case[key].clone()).unwrap();
                Vec3::new(x, y, z)
            };
            let float = |key| case[key].as_f64().unwrap() as f32;
            let town = case["kind"] == 1;
            let anchor = vector("anchor");
            let mut follow = AdventureCamera::new(anchor, town);
            assert!((follow.pose.fov - float("fov")).abs() < 1e-5);
            assert!(
                Vec3::sub(&follow.pose.eye(), &vector("initial_eye")).norm() < 0.001,
                "{case}"
            );
            follow.pose.target = vector("current");
            follow.yaw_remaining = float("turn");
            follow.advance(
                anchor,
                Some((vector("minimum"), vector("maximum"))),
                float("dt"),
                0.,
                |_| None,
            );
            assert!(
                Vec3::sub(&follow.pose.target, &vector("target")).norm() < 0.001,
                "{case}"
            );
            assert!(
                Vec3::sub(&follow.pose.eye(), &vector("eye")).norm() < 0.001,
                "{case}"
            );
            assert!((follow.pose.yaw - float("yaw")).abs() < 1e-6, "{case}");
            assert!(
                (follow.yaw_remaining - float("yaw_remaining")).abs() < 1e-6,
                "{case}"
            );
        }
    }
}
