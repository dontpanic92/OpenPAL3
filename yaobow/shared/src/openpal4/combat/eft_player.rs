//! Runtime player for decoded PAL4 `.eft` effect scripts in combat.
//!
//! Drives authored `ClumpObject` 3D meshes, `RtkPrtStdAtomicObject` /
//! `BillBordObject` particle emitters, `Sound3DObject` SFX cues, and
//! `CameraObject` cinematic camera tracks along the `.eft` `TaskList` timeline.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::Path,
    rc::Rc,
};

use crate::compat::rw::deferred::{
    RwDeferredEntityExt, RwDeferredSceneExt, detach_deferred_frame_group,
};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::{
    pal4::eft::{
        EftBillboard, EftCylinder, EftDynamicStrip, EftEffect, EftFile, EftObject, EftObjectKind,
        EftParticle, EftSequenceAnim, EftStrip, EftTarget, EftTaskKind, EftThunder,
        ScheduledEftTask,
    },
    utils::Pal4NodeProperty,
};
use radiance::{
    audio::{AudioEngine, AudioMemorySource, AudioSourceState, Codec},
    comdef::{
        IArmatureComponent, IEntity, IEntityExt, IScene, ISceneExt, ISkinnedMeshComponent,
        IStaticMeshComponent,
    },
    components::mesh::{
        StaticMeshComponent,
        armature::ArmatureComponent,
        skinned_mesh::{AnimKeyFrame, SkinnedMeshComponent},
    },
    math::{Mat44, Quaternion, Transform, Vec2, Vec3},
    rendering::{
        BlendMode, CullMode, DepthMode, MaterialDef, MaterialParams, RenderingComponent,
        TextureStore, VertexBuffer, VertexComponents,
    },
    scene::{CoreEntity, CoreScene},
};

use crate::compat::rw::animation::renderware_type_one_matrix;

use crate::openpal4::hef_geometry::HefVertexSource;
use crate::openpal4::{
    asset_loader::AssetLoader,
    effect_cache::{ReleasedEffectObject, ReleasedEffectRoot},
    effect_particles::{
        GRAVITATE_EPS, ParticleEmissionControl, apply_particle_gravitate, eft_color_bytes,
        eft_length_from_squared, native_ftol_i32, next_effect_rand,
        normalize_eft_direction_rounded, particle_emitter_matrix, particle_ramp_color,
        particle_ramp_size, sample_particle_burst, sample_particle_position, sample_particle_ramp,
        sample_particle_rotation, sample_particle_scalar,
        transform_point as transform_particle_point, transform_vector as transform_particle_vector,
        transform_windows_eft_point,
    },
    object_blend::Model as ClumpColorModel,
    world_effect::{FieldEffectPass, GOB_EFFECT_LOCAL_OFFSET, gob_effect_frame},
};

// Native base-object tail duration at pal4_dump.exe 0x84362c (getter 0x605df0).
const EFT_OBJECT_FADE_DURATION: f32 = 0.8;

/// Active screen-projected particle or billboard sprite emitted by an `.eft` script.
#[derive(Debug, Clone)]
pub struct EftParticleSprite {
    pub world_pos: Vec3,
    pub size: [f32; 2],
    pub rgba: [f32; 4],
    pub additive: bool,
}

/// Authored `.eft` camera pose evaluated at the current playback time.
#[derive(Debug, Clone, Copy)]
pub struct EftCameraPose {
    pub eye: Vec3,
    pub look_at: Vec3,
    pub up: Option<Vec3>,
}

impl EftCameraPose {
    pub(in crate::openpal4) fn from_view(view: &Transform) -> Self {
        let frame = view.matrix();
        let eye = view.position();
        Self {
            eye,
            look_at: Vec3::sub(&eye, &Vec3::new(frame[0][2], frame[1][2], frame[2][2])),
            up: Some(Vec3::new(frame[0][1], frame[1][1], frame[2][1])),
        }
    }

    pub(in crate::openpal4) fn apply_to_view(self, view: &mut Transform) {
        let Some(up) = self.up else {
            view.set_position(&self.eye).look_at(&self.look_at);
            return;
        };
        let back = Vec3::normalized(&Vec3::sub(&self.eye, &self.look_at));
        let right = Vec3::normalized(&Vec3::cross(&up, &back));
        let up = Vec3::cross(&back, &right);
        let mut frame = *view.matrix();
        for (column, axis) in [right, up, back, self.eye].into_iter().enumerate() {
            frame[0][column] = axis.x;
            frame[1][column] = axis.y;
            frame[2][column] = axis.z;
        }
        view.set_matrix(frame);
    }
}

struct LiveParticle {
    slot: usize,
    pos: Vec3,
    vel: Vec3,
    age: f32,
    life: f32,
    start_size: [f32; 2],
    size_rate: [f32; 2],
    start_rgba: [f32; 4],
    end_rgba: [f32; 4],
    color_rate: [f32; 4],
    rot2d: f32,
    rot2d_rate: f32,
    /// Native color before render-time alpha; None keeps legacy afterimage fading.
    cur_rgba: Option<[f32; 4]>,
    additive: bool,
}

#[derive(Default)]
struct EftParticleColorControl {
    total: bool,
    ramp_disabled: bool,
}

#[derive(Default)]
struct EftCameraRuntime {
    locked: Option<bool>,
    saved_rotation: Option<Vec3>,
    saved_view: Option<EftCameraPose>,
    registration_order: u64,
}

struct EftClumpAnimation {
    armature: ComRc<IArmatureComponent>,
    tracks: Vec<Vec<AnimKeyFrame>>,
    keyframe_type: u32,
    duration: f32,
    elapsed: f32,
}

impl EftClumpAnimation {
    fn load(
        loader: &AssetLoader,
        name: &str,
        entity: &ComRc<IEntity>,
    ) -> anyhow::Result<Option<Self>> {
        let Some((keyframe_type, duration, tracks)) = loader.load_effect_clump_animation(name)?
        else {
            return Ok(None);
        };
        let armature = Self::armature(entity)
            .ok_or_else(|| anyhow::anyhow!("animation companion without a model armature"))?;
        let bone_count = armature.inner::<ArmatureComponent>().bones().len();
        anyhow::ensure!(
            tracks.len() == bone_count,
            "animation track count ({}) does not match model bones ({})",
            tracks.len(),
            bone_count
        );
        let mut animation = Self {
            armature,
            tracks,
            keyframe_type,
            duration,
            elapsed: 0.0,
        };
        animation.rewind();
        entity.inner::<CoreEntity>().mark_deferred_frame();
        Ok(Some(animation))
    }

    fn armature(entity: &ComRc<IEntity>) -> Option<ComRc<IArmatureComponent>> {
        entity
            .get_component(IArmatureComponent::uuid())?
            .query_interface()
    }

    fn rewind(&mut self) {
        self.elapsed = 0.0;
        self.publish();
    }

    fn advance(&mut self, dt: f32) {
        let next = self.elapsed + dt;
        // The native Clump tick resets to zero at the end and drops overshoot.
        self.elapsed = if next >= self.duration { 0.0 } else { next };
        self.publish();
    }

    fn publish(&self) {
        self.publish_at(&self.armature, self.elapsed);
    }

    fn publish_at(&self, armature: &ComRc<IArmatureComponent>, time: f32) {
        armature.inner::<ArmatureComponent>().publish_sampled_pose(
            &self.tracks,
            time,
            |from, to, weight| {
                if self.keyframe_type == 1 {
                    return renderware_type_one_matrix(from, to, weight);
                }
                let mut matrix =
                    Quaternion::slerp(&from.rotation, &to.rotation, weight).to_rotate_matrix();
                let position = Vec3::lerp(&from.position, &to.position, weight);
                matrix[0][3] = position.x;
                matrix[1][3] = position.y;
                matrix[2][3] = position.z;
                matrix
            },
        );
    }
}

struct EftObjectRuntime {
    sound: Option<EftSound>,
    visible: bool,
    entity: Option<ComRc<IEntity>>,
    clump_slot: Option<(String, usize)>,
    clump_color: Option<ClumpColorModel>,
    clump_animation: Option<EftClumpAnimation>,
    clump_retained_scale: Option<Vec3>,
    /// A task requested a native frame rebuild, even if its matrix did not change.
    clump_frame_written: bool,
    /// Dynamic 3D billboard quad entity for Particle / Billboard emitters (depth-tested).
    quad_entity: Option<ComRc<IEntity>>,
    quad_capacity: usize,
    quad_texture_dims: (u32, u32),
    base_pos: Vec3,
    base_rot: Vec3,
    base_scale: Vec3,
    cur_pos: Vec3,
    cur_rot: Vec3,
    cur_scale: Vec3,
    base_color: [f32; 4],
    cur_color: [f32; 4],
    particle_color: EftParticleColorControl,
    particle_emission: ParticleEmissionControl,
    particle_order: u64,
    particle_render_frame: Option<ParticleRenderFrame>,
    emit_accum: f32,
    rump: EftRumpTrail,
    particles: Vec<LiveParticle>,
    trail: EftDynamicStripTrail,
    sequence: EftSequencePlayback,
    /// Cached lightning bolt points and refresh timer for `ThunderObject`.
    // Native Thunder reset preserves both the cached ribbon and its clock.
    thunder_points: Vec<[Vec3; 2]>,
    thunder_timer: f32,
    camera_active: bool,
    camera: EftCameraRuntime,
    cam_base_pos: Vec3,
    cam_base_look_at: Vec3,
    cam_cur_pos: Vec3,
    cam_cur_look_at: Vec3,
    /// Nested child effect instance for `EftObjectKind::SubEffect` (`EffectObject`).
    sub_instance: Option<Box<ActiveEftInstance>>,
    sub_playing: bool,
    sub_looping: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EftActionId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AmfEftSlot {
    pub action: EftActionId,
    pub index: u8,
}

impl AmfEftSlot {
    pub fn tag(self) -> String {
        format!("amf_ef{}_{}", self.index, self.action.0)
    }

    pub fn any_registered(action: EftActionId, effects: &EftCombatPlayer) -> bool {
        (0..5).any(|index| effects.has_tag(&Self { action, index }.tag()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EftActionOwner {
    Cast(EftActionId, Option<super::state::CombatantId>),
    Attachment(EftActionId),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum EftNotification {
    Message(String, Option<EftActionOwner>),
    PlayEnd(EftActionId),
}

fn notify_play_end(notifications: &mut Vec<EftNotification>, owner: Option<EftActionOwner>) {
    if let Some(EftActionOwner::Cast(action, _)) = owner {
        notifications.push(EftNotification::PlayEnd(action));
    }
}

struct ActiveEftInstance {
    // Stable during the manager scan even if a callback shifts the active vector.
    poll_order: u64,
    tag: Option<String>,
    amf_slot: Option<AmfEftSlot>,
    action: Option<EftActionOwner>,
    cached_root: Option<(
        Rc<RefCell<super::super::effect_cache::ReleasedEffectRoots>>,
        String,
    )>,
    non_blocking: bool,
    looping: bool,
    script_repeats: Option<i32>,
    effect: Rc<EftEffect>,
    anchor_pos: Vec3,
    target_pos: Vec3,
    attachment_socket: Option<(Option<ComRc<IEntity>>, Vec3)>,
    bound_t1: Option<ComRc<IEntity>>,
    camera_allowed: bool,
    prepared: bool,
    particle_preroll_pending: bool,
    yaw_rad: f32,
    root_orientation: Option<EftRootOrientation>,
    parent_scale: Vec3,
    age: f32,
    duration: f32,
    objects: Vec<EftObjectRuntime>,
    task_clocks: Vec<EftTaskClock>,
    drain: Option<EftDrain>,
    parent_drain_latched: bool,
    nested_objects_pending: bool,
}

fn nonnegative_scale(value: Vec3) -> Vec3 {
    let clamp = |axis| if axis < 0.0 { 0.0 } else { axis };
    Vec3::new(clamp(value.x), clamp(value.y), clamp(value.z))
}

fn write_clump_task_scale(current: &mut Vec3, retained: &mut Option<Vec3>, value: Vec3) -> bool {
    let value = nonnegative_scale(value);
    let rebuild = value.x != 0.0 || value.y != 0.0 || value.z != 0.0;
    if !rebuild {
        // The model setter stores zero but leaves the last published local frame in place.
        retained.get_or_insert(*current);
    } else {
        *retained = None;
    }
    *current = value;
    rebuild
}

fn wrap_clump_rotation(rotation: Vec3) -> Vec3 {
    fn wrap(mut angle: f32) -> f32 {
        let whole_turns = |angle: f32| {
            let turns = f64::from(angle) * f64::from(1.0_f32 / 360.0);
            let limit = -(i64::MIN as f64);
            let native_integer = if (-limit..limit).contains(&turns) {
                turns as i64 as i32
            } else {
                0
            };
            f64::from(native_integer) * 360.0
        };
        // The two native branches are independent, and an exact 360 is left intact.
        if angle > 360.0 {
            angle = (f64::from(angle) - whole_turns(angle)) as f32;
        }
        if angle < 0.0 {
            angle = (f64::from(angle) - whole_turns(angle) + 360.0) as f32;
        }
        angle
    }
    Vec3::new(wrap(rotation.x), wrap(rotation.y), wrap(rotation.z))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EftLifetime {
    Once,
    Loop,
    Owned,
    Script(i32),
}

pub(crate) enum EftCameraPlayback {
    Blocking,
    NonBlocking,
    OwnerManaged,
}

pub(super) enum EftRootPlacement {
    Facing,
    FacingUnclipped,
    Yaw(f32),
    CameraRelative,
    Orientation {
        basis: Mat44,
        scale: f32,
    },
    Scaled(f32),
    Socket {
        entity: Option<ComRc<IEntity>>,
        scale: f32,
    },
    GobFrame {
        entity: ComRc<IEntity>,
        distance_clip: bool,
    },
    BoundPosition {
        entity: ComRc<IEntity>,
        distance_clip: bool,
    },
    ActorHook {
        hook: ComRc<IEntity>,
        bottom: bool,
    },
}

pub(in crate::openpal4) fn effect_rotation_snapshot(matrix: &Mat44) -> Mat44 {
    // The native bind copies the model's rotation, not its scale.
    let mut rotation = Mat44::new_identity();
    for column in 0..3 {
        let axis = Vec3::new(matrix[0][column], matrix[1][column], matrix[2][column]);
        if axis.norm() <= f32::EPSILON {
            return Mat44::new_identity();
        }
        let axis = Vec3::normalized(&axis);
        rotation[0][column] = axis.x;
        rotation[1][column] = axis.y;
        rotation[2][column] = axis.z;
    }
    rotation
}

enum EftRootOrientation {
    Fixed(Mat44),
    Camera(Rc<Cell<Mat44>>),
    GobFrame(ComRc<IEntity>),
    BoundPosition(ComRc<IEntity>),
    ActorHook { hook: ComRc<IEntity>, bottom: bool },
}

#[derive(Clone, Default)]
struct EftTaskClock {
    position_target: Option<[f32; 3]>,
    position_fixed_rotation: Option<[f32; 3]>,
    elapsed: Option<f32>,
    finished_at: Option<f32>,
    stop_delay: Option<f32>,
    vector: Option<EftVectorTaskState>,
    color: Option<EftColorTaskState>,
    camera_motion: Option<(Vec3, Option<Vec3>)>,
    orbit: Option<EftOrbit>,
    linear_track: Option<EftLinearTrack>,
    modeled_track_points: Option<Box<[[f32; 3]]>>,
}

impl EftTaskClock {
    fn reset_progress(&mut self) {
        *self = Self {
            position_target: self.position_target,
            position_fixed_rotation: self.position_fixed_rotation,
            ..Self::default()
        };
    }
}

#[derive(Clone, Copy)]
struct EftOrbit {
    origin: Vec3,
    velocity: Vec3,
    acceleration: Vec3,
}

#[derive(Clone, Copy)]
struct EftVectorTaskParams {
    position: bool,
    target: [f32; 3],
    stop_target: [f32; 3],
    end_velocity: Option<[f32; 3]>,
    absolute: bool,
    rollback: bool,
    expect_time: f32,
    time_bias: f32,
    intervals: [f32; 2],
}

impl EftVectorTaskParams {
    fn from_task(task: &fileformats::pal4::eft::EftTask) -> Self {
        let (target, stop_target, end_velocity, absolute, rollback, time_bias, intervals) =
            match task.kind {
                EftTaskKind::Position {
                    target,
                    end_velocity,
                    rollback,
                    time_bias,
                    interval,
                    interval2,
                    is_absolute_target,
                    ..
                } => (
                    target,
                    target,
                    end_velocity,
                    is_absolute_target,
                    rollback,
                    time_bias,
                    [interval, interval2],
                ),
                EftTaskKind::Scale {
                    scale,
                    rollback,
                    time_bias,
                    interval,
                    interval2,
                    is_absolute_target,
                } => (
                    scale,
                    scale,
                    None,
                    is_absolute_target,
                    rollback,
                    time_bias,
                    [interval, interval2],
                ),
                EftTaskKind::Rotate {
                    angle,
                    add_velocity,
                    end_velocity,
                    rollback,
                    time_bias,
                    interval,
                    interval2,
                    is_absolute_target,
                    ..
                } => (
                    angle,
                    end_velocity,
                    add_velocity.then_some(end_velocity),
                    is_absolute_target,
                    rollback,
                    time_bias,
                    [interval, interval2],
                ),
                _ => unreachable!(),
            };
        Self {
            position: matches!(task.kind, EftTaskKind::Position { .. }),
            target,
            stop_target,
            end_velocity,
            absolute,
            rollback,
            expect_time: task.expect_time,
            time_bias,
            intervals,
        }
    }

    fn rollback_duration(&self, seed: &mut u32, after_return: bool) -> f32 {
        if self.position {
            let random = next_effect_rand(seed) as f32;
            let bias = self.time_bias;
            let offset = random * (bias + bias) * (1.0 / 32767.0);
            // Native adds the authored duration and negative bias in opposite orders.
            if after_return {
                (offset - bias) + self.expect_time
            } else {
                (offset + self.expect_time) - bias
            }
        } else {
            task_leg_duration(self.expect_time, self.time_bias, seed)
        }
    }
}

fn position_motion_rate(start: f32, end: f32, duration: f32) -> f32 {
    (end - start) * (1.0 / duration)
}

#[derive(Clone, Copy)]
struct EftVectorTaskState {
    start: [f32; 3],
    velocity: [f32; 3],
    acceleration: [f32; 3],
    duration: f32,
    elapsed: f32,
    returning: bool,
    interval_elapsed: Option<f32>,
}

impl EftVectorTaskState {
    fn new(params: &EftVectorTaskParams, current: &Vec3, seed: &mut u32) -> Self {
        let duration = if params.rollback {
            params.rollback_duration(seed, false)
        } else {
            params.expect_time
        };
        let mut state = Self {
            start: [current.x, current.y, current.z],
            velocity: [0.0; 3],
            acceleration: [0.0; 3],
            duration,
            elapsed: 0.0,
            returning: false,
            interval_elapsed: None,
        };
        state.set_velocity(params);
        state
    }

    fn set_velocity(&mut self, params: &EftVectorTaskParams) {
        for i in 0..3 {
            self.velocity[i] = if params.absolute {
                if self.duration == 0.0 {
                    0.0
                } else if params.position {
                    position_motion_rate(self.start[i], params.target[i], self.duration)
                } else {
                    (params.target[i] - self.start[i]) / self.duration
                }
            } else {
                params.target[i]
            };
            self.acceleration[i] = if !params.absolute && params.position {
                let duration = if self.duration > 0.0 {
                    self.duration
                } else {
                    1.0
                };
                params.end_velocity.map_or(0.0, |end| {
                    position_motion_rate(params.target[i], end[i], duration)
                })
            } else if !params.absolute && self.duration != 0.0 {
                params
                    .end_velocity
                    .map_or(0.0, |end| (end[i] - params.target[i]) / self.duration)
            } else {
                0.0
            };
        }
    }

    fn update(
        &mut self,
        params: &EftVectorTaskParams,
        current: &mut Vec3,
        dt: f32,
        seed: &mut u32,
    ) -> bool {
        self.update_with_write_mode(params, current, dt, seed, false)
    }

    fn update_with_write_mode(
        &mut self,
        params: &EftVectorTaskParams,
        current: &mut Vec3,
        dt: f32,
        seed: &mut u32,
        replace_displacement: bool,
    ) -> bool {
        self.update_with_writer(params, current, dt, seed, |current, delta, relative| {
            *current = if relative && !replace_displacement {
                Vec3::add(current, &delta)
            } else {
                delta
            };
        })
    }

    fn update_with_writer(
        &mut self,
        params: &EftVectorTaskParams,
        current: &mut Vec3,
        dt: f32,
        seed: &mut u32,
        mut write: impl FnMut(&mut Vec3, Vec3, bool),
    ) -> bool {
        if let Some(elapsed) = self.interval_elapsed.as_mut() {
            let interval = if self.returning {
                params.intervals[0]
            } else {
                params.intervals[1]
            };
            // Native tests the hold clock before adding this frame's delta.
            if *elapsed < interval {
                *elapsed += dt;
                return false;
            }
            self.interval_elapsed = None;
        }
        let step = if params.rollback || params.absolute {
            let next = self.elapsed + dt;
            if next >= self.duration {
                let remaining = self.duration - self.elapsed;
                self.elapsed = self.duration;
                remaining
            } else {
                self.elapsed = next;
                dt
            }
        } else {
            dt
        };
        // Add_Vel updates velocity before applying the frame's displacement.
        for i in 0..3 {
            if !params.position || (!params.absolute && params.end_velocity.is_some()) {
                self.velocity[i] += self.acceleration[i] * step;
            }
        }
        let displacement = |v: f32| v * step;
        let delta = Vec3::new(
            displacement(self.velocity[0]),
            displacement(self.velocity[1]),
            displacement(self.velocity[2]),
        );
        write(current, delta, true);
        if params.rollback && self.elapsed >= self.duration {
            // Overshoot is discarded; at most one leg ends per running tick.
            self.elapsed = 0.0;
            self.returning = !self.returning;
            if self.returning {
                for v in &mut self.velocity {
                    *v = -*v;
                }
                if params.absolute && !params.position {
                    write(current, vec3_from(params.target), false);
                }
            } else {
                write(current, vec3_from(self.start), false);
                self.duration = params.rollback_duration(seed, true);
                self.set_velocity(params);
            }
            self.interval_elapsed = Some(0.0);
        }
        true
    }
}

fn task_leg_duration(expect_time: f32, bias: f32, seed: &mut u32) -> f32 {
    // PAL4's CRT rand (0x6751e8); the return leg reuses the outbound draw.
    let random = next_effect_rand(seed);
    random as f32 * (bias - -bias) * (1.0 / 32767.0) - bias + expect_time
}

#[derive(Clone, Copy)]
struct EftColorTaskState {
    start: [f32; 4],
    target: [f32; 4],
    value: [f32; 4],
    velocity: [f32; 4],
    duration: f32,
    elapsed: f32,
    returning: bool,
    interval_elapsed: Option<f32>,
}

impl EftColorTaskState {
    fn new(task: &fileformats::pal4::eft::EftTask, current: [f32; 4], seed: &mut u32) -> Self {
        let EftTaskKind::ChangeColor {
            end_rgba,
            alpha_only,
            rollback,
            time_bias,
            ..
        } = task.kind
        else {
            unreachable!()
        };
        let start = quantize_eft_color(current);
        let mut target = end_rgba.map(|c| c as f32 * (1.0 / 255.0));
        if alpha_only {
            target[..3].copy_from_slice(&start[..3]);
        }
        let mut state = Self {
            start,
            target,
            value: start,
            velocity: [0.0; 4],
            duration: if rollback {
                task_leg_duration(task.expect_time, time_bias, seed)
            } else {
                task.expect_time
            },
            elapsed: 0.0,
            returning: false,
            interval_elapsed: None,
        };
        state.set_velocity();
        state
    }

    fn set_velocity(&mut self) {
        let inverse_duration = if self.duration != 0.0 {
            self.duration.recip()
        } else {
            0.0
        };
        for i in 0..4 {
            self.velocity[i] = (self.target[i] - self.start[i]) * inverse_duration;
        }
    }

    fn update(
        &mut self,
        task: &fileformats::pal4::eft::EftTask,
        current: &mut [f32; 4],
        dt: f32,
        seed: &mut u32,
    ) -> bool {
        let EftTaskKind::ChangeColor {
            rollback,
            time_bias,
            interval,
            interval2,
            ..
        } = task.kind
        else {
            unreachable!()
        };
        if let Some(elapsed) = self.interval_elapsed.as_mut() {
            if *elapsed < if self.returning { interval } else { interval2 } {
                *elapsed += dt;
                return false;
            }
            self.interval_elapsed = None;
        }
        let step = if rollback {
            let next = self.elapsed + dt;
            if next >= self.duration {
                let remaining = self.duration - self.elapsed;
                self.elapsed = self.duration;
                remaining
            } else {
                self.elapsed = next;
                dt
            }
        } else {
            dt
        };
        for i in 0..4 {
            self.value[i] += self.velocity[i] * step;
        }
        *current = quantize_eft_color(self.value);
        if rollback && self.elapsed >= self.duration {
            self.elapsed = 0.0;
            self.returning = !self.returning;
            if self.returning {
                self.value = self.target;
                for v in &mut self.velocity {
                    *v = -*v;
                }
            } else {
                self.value = self.start;
                self.duration = task_leg_duration(task.expect_time, time_bias, seed);
                self.set_velocity();
            }
            *current = quantize_eft_color(self.value);
            self.interval_elapsed = Some(0.0);
        }
        true
    }
}

fn quantize_eft_color(color: [f32; 4]) -> [f32; 4] {
    eft_color_bytes(color).map(|byte| byte as f32 * (1.0 / 255.0))
}

fn caps_eft_alpha(kind: &EftObjectKind) -> bool {
    matches!(
        kind,
        EftObjectKind::Clump(_)
            | EftObjectKind::Cylinder(_)
            | EftObjectKind::Billboard(_)
            | EftObjectKind::SequenceAnim(_)
            | EftObjectKind::Strip(_)
    )
}

fn eft_initial_color(kind: &EftObjectKind) -> [f32; 4] {
    let mut color = match kind {
        EftObjectKind::Clump(c) => c.color_rgba,
        EftObjectKind::Cylinder(c) => c.color_rgba,
        EftObjectKind::Particle(p) => p.color_rgba,
        EftObjectKind::Billboard(b) => b.color_rgba,
        EftObjectKind::Strip(s) => s.color_rgba,
        EftObjectKind::DynamicStrip(ds) => ds.color_rgba,
        EftObjectKind::SequenceAnim(sa) => sa.color_rgba,
        EftObjectKind::Thunder(th) => th.color_rgba,
        _ => [255; 4],
    };
    if caps_eft_alpha(kind) {
        color[3] = color[3].min(254);
    }
    rgba_u8_to_f32(color)
}

struct EftDrain {
    elapsed: f32,
    duration: f32,
    alpha_rates: Vec<f32>,
    detached_frame: Option<Mat44>,
}

enum EftCameraWrite {
    Pose(EftCameraPose),
    Translate(Vec3),
}

enum RootTaskPoll {
    Skip,
    Objects { check_estimated_end: bool },
    Retire(Option<EftActionOwner>),
    Message(usize, EftNotification),
}

type EftNotifier<'a> = dyn FnMut(&mut EftCombatPlayer, EftNotification) + 'a;

struct EftUpdateOutputs<'a> {
    active_camera: &'a mut Option<EftCameraPose>,
    previous_camera: Option<EftCameraPose>,
    next_camera_order: &'a mut u64,
    next_draw_order: &'a Cell<u64>,
    deferred_queue_owner: &'a Rc<()>,
    clip_distance: &'a Rc<Cell<f32>>,
    next_particle_order: &'a Cell<u64>,
    wobble_ticks: fn() -> u32,
    battle_time_scale: Option<&'a mut f32>,
    #[cfg(test)]
    pending_sounds: &'a mut Vec<String>,
    load_sound: Option<&'a EftSoundLoader>,
    pending_notifications: &'a mut Vec<EftNotification>,
    task_random_seed: &'a mut u32,
    bias_random: Option<&'a crate::openpal4::random::EftBiasRandom>,
}

type EftSoundLoader = dyn Fn(&str) -> Option<Box<dyn AudioMemorySource>>;

struct EftSound(Box<dyn AudioMemorySource>);

impl Drop for EftSound {
    fn drop(&mut self) {
        if self.0.state() != AudioSourceState::Stopped {
            self.0.stop();
        }
    }
}

struct ThunderDraw<'a> {
    object: &'a mut EftObjectRuntime,
    spec: &'a EftThunder,
    order: (u8, u64),
    source: Vec3,
    target: Vec3,
    clip: bool,
}

/// Decoded PAL4 `.hef` weapon blade-trail (`Attr_StripSystem`, e.g. `DG-01.hef..DG-27.hef`,
/// referenced by `Equip.EA_EF1` / `EA_EF2` at `pal4_dump.exe` `0x529cc2..0x529d2c`).
#[derive(Debug, Clone, PartialEq)]
pub struct HefStripConfig {
    pub alpha_blend: i32,
    pub color: [u8; 4], // RGBA
    pub life: f32,
    pub texture: String,
    pub hook_tag: i32,
}

/// Weapon-trail HEFs use the same node encoding as EFTs, with an unnamed root.
pub fn parse_hef_strip_system(bytes: &[u8]) -> Option<HefStripConfig> {
    let file = EftFile::read(bytes).ok()?;
    let mut cfg = HefStripConfig {
        alpha_blend: 0,
        color: [255; 4],
        life: 0.0,
        texture: String::new(),
        hook_tag: 0,
    };
    for property in &file.root.properties {
        let name = property.name().data();
        let value = match property {
            Pal4NodeProperty::Int(p) => f64::from(p.value),
            Pal4NodeProperty::Float(p) => f64::from(p.value),
            Pal4NodeProperty::String(p) => {
                if name == b"Attr_StripSystem_Texture" {
                    cfg.texture = String::from_utf8_lossy(p.value.data()).into_owned();
                }
                continue;
            }
        };
        let integer = || native_ftol_i32(value);
        match name {
            b"Attr_StripSystem_AlphaBlend" => cfg.alpha_blend = integer(),
            b"Attr_StripSystem_Color_Red" => cfg.color[0] = integer() as u8,
            b"Attr_StripSystem_Color_Green" => cfg.color[1] = integer() as u8,
            b"Attr_StripSystem_Color_Blue" => cfg.color[2] = integer() as u8,
            b"Attr_StripSystem_Color_Alpha" => cfg.color[3] = integer() as u8,
            b"Attr_StripSystem_Life" => cfg.life = value as f32,
            b"Hook_Tag" => cfg.hook_tag = integer(),
            _ => {}
        }
    }
    (cfg.hook_tag == 1 && cfg.life.is_finite() && cfg.life > 0.0 && !cfg.texture.is_empty())
        .then_some(cfg)
}

struct ActiveWeaponTrail {
    entity: ComRc<IEntity>,
    scene: ComRc<IScene>,
    owner: ComRc<IEntity>,
    blade: WeaponBladeSockets,
    visibility_revision: Option<(Rc<Cell<u64>>, u64)>,
    pair_index: usize,
    history: EftDynamicStripTrail,
    capacity: usize,
    color: [u8; 4],
    life: f32,
    field: Option<FieldHefRibbon>,
}

struct FieldHefRibbon {
    retire_remaining: Option<f32>,
}

pub(super) const HEF_ACTIVE_PASS: u8 = 0;
pub(super) const HEF_RETIRED_PASS: u8 = 1;

fn weapon_trail_draw_key(sequence: u64, pair_index: usize) -> (u8, u64) {
    // One native handle owns A/B followed by the optional C/D ribbon.
    debug_assert!(pair_index < 2);
    (HEF_ACTIVE_PASS, sequence * 2 + pair_index as u64)
}

fn retire_hef_draw(entity: &ComRc<IEntity>) {
    if let Some(rendering) = entity.get_rendering_component()
        && let Some((_, order)) = rendering.transparent_order(0)
    {
        rendering.set_transparent_order(0, (HEF_RETIRED_PASS, order));
    }
}

#[derive(Clone)]
pub(in crate::openpal4) struct WeaponBladeSockets {
    pub weapon: ComRc<IEntity>,
    pub endpoints: [ComRc<IEntity>; 2],
}

const DYNAMIC_STRIP_INITIAL_SEGMENTS: usize = 24;

fn sample_weapon_trail(
    history: &mut EftDynamicStripTrail,
    endpoints: [Vec3; 2],
    life: f32,
    dt: f32,
) {
    if history.last_endpoints.is_none() {
        history.last_endpoints = Some(endpoints);
        history.samples.push((endpoints, life));
    }
    history.age_samples(dt);
    history.append_if_moved(endpoints, life);
}

struct HefParticle {
    tag: Option<String>,
    attachment: Option<(ComRc<IEntity>, HefVertexSource)>,
    bias: [f32; 3],
    frame: Mat44,
    pool: Vec<Vec3>,
    remaining: f32,
    spec: EftParticle,
    runtime: EftObjectRuntime,
    scene: ComRc<IScene>,
}

struct WeaponHefParticle {
    owner: ComRc<IEntity>,
    weapon: ComRc<IEntity>,
    hook: ComRc<IEntity>,
    tag: String,
    spec: EftParticle,
    bias: [f32; 3],
    revision: Option<Rc<Cell<u64>>>,
    started_revision: Option<u64>,
}

impl HefParticle {
    fn refresh_frame(&mut self) {
        let Some((hook, _)) = &self.attachment else {
            return;
        };
        self.frame = *hook.world_transform().matrix();
    }

    fn refresh_pool(&mut self) {
        self.refresh_frame();
        if let Some((_, source)) = &mut self.attachment {
            let static_frame = (!self.spec.inherit_frame
                && !(self.spec.is_point && self.spec.is_strip))
                .then_some(&self.frame);
            source.refresh(static_frame, &mut self.pool);
        }
    }

    fn step(&mut self, dt: f64, seed: &mut u32) {
        step_emitter_with_pool(
            &mut self.runtime,
            &self.spec,
            &self.frame,
            dt,
            self.attachment.is_none(),
            seed,
            Some((&self.pool, self.bias)),
        );
    }

    fn remove(&self) {
        if let Some(entity) = &self.runtime.quad_entity {
            entity.set_visible(false);
            self.scene.remove_entity(entity);
        }
    }
}

/// Manages decoded effect caches and active playback instances.
pub struct EftCombatPlayer {
    hef_cache: HashMap<String, Option<HefStripConfig>>,
    clump_pool: HashMap<String, Vec<(ComRc<IEntity>, bool)>>,
    rump_clump_pool: HashMap<String, Vec<(ComRc<IEntity>, bool)>>,
    next_draw_order: Rc<Cell<u64>>,
    transient_quads: Option<(ComRc<IScene>, u64)>,
    deferred_queue_owner: Rc<()>,
    next_particle_order: Rc<Cell<u64>>,
    shared_field_order: bool,
    clip_distance: Rc<Cell<f32>>,
    active: Vec<ActiveEftInstance>,
    next_poll_order: u64,
    // Refreshed after AMF pose publication; only bypasses the estimated cutoff.
    pub(super) live_amf_stop_tags: HashSet<String>,
    active_trails: Vec<ActiveWeaponTrail>,
    hef_particles: Vec<HefParticle>,
    weapon_hef_particles: Vec<WeaponHefParticle>,
    task_random_seed: u32,
    shared_random: Option<Rc<crate::openpal4::random::Pal4CrtRandom>>,
    bias_random: Option<Rc<crate::openpal4::random::EftBiasRandom>>,
    pub active_camera: Option<EftCameraPose>,
    camera_parent: Rc<Cell<Mat44>>,
    pending_camera_restore: Option<EftCameraPose>,
    next_camera_order: u64,
    pub(super) time_scale: f32,
    #[cfg(test)]
    pub pending_sounds: Vec<String>,
    load_sound: Option<Box<EftSoundLoader>>,
    /// Authored `MessageTask` cues (`"ATK"`, `"ENDACT"`) emitted on their scheduled timestamp,
    /// paired with the cast owning the root effect, if any.
    pub(super) pending_notifications: Vec<EftNotification>,
}

impl Default for EftCombatPlayer {
    fn default() -> Self {
        Self {
            hef_cache: HashMap::new(),
            clump_pool: HashMap::new(),
            rump_clump_pool: HashMap::new(),
            next_draw_order: Rc::new(Cell::new(0)),
            transient_quads: None,
            deferred_queue_owner: Rc::new(()),
            next_particle_order: Rc::new(Cell::new(0)),
            shared_field_order: false,
            clip_distance: Rc::new(Cell::new(1200.0)),
            active: Vec::new(),
            next_poll_order: 0,
            live_amf_stop_tags: HashSet::new(),
            active_trails: Vec::new(),
            hef_particles: Vec::new(),
            weapon_hef_particles: Vec::new(),
            task_random_seed: 1,
            shared_random: None,
            bias_random: None,
            active_camera: None,
            camera_parent: Rc::new(Cell::new(Mat44::new_identity())),
            pending_camera_restore: None,
            next_camera_order: 0,
            time_scale: 1.0,
            #[cfg(test)]
            pending_sounds: Vec::new(),
            load_sound: None,
            pending_notifications: Vec::new(),
        }
    }
}

impl EftCombatPlayer {
    pub fn new() -> Self {
        Self::default()
    }

    pub(in crate::openpal4) fn new_field(scene: ComRc<IScene>) -> Self {
        Self {
            transient_quads: Some((scene, 0)),
            ..Self::default()
        }
    }

    /// Loads (or retrieves from cache) an `.eft` script by name and starts
    /// playback anchored at `anchor_pos` facing `target_pos`.
    /// Returns `true` if a real `.eft` script was found and started.
    pub fn play(
        &mut self,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_placed(
            effect_name,
            anchor_pos,
            target_pos,
            EftRootPlacement::Facing,
            scene,
            loader,
        )
    }

    fn play_placed(
        &mut self,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        placement: EftRootPlacement,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_internal(
            None,
            effect_name,
            anchor_pos,
            target_pos,
            false,
            EftLifetime::Once,
            placement,
            scene,
            loader,
        )
    }

    pub(super) fn play_for_action(
        &mut self,
        owner: EftActionOwner,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        placement: EftRootPlacement,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_bound(
            Some(owner),
            effect_name,
            anchor_pos,
            target_pos,
            placement,
            None,
            scene,
            loader,
        )
    }

    pub(super) fn play_bound(
        &mut self,
        owner: Option<EftActionOwner>,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        placement: EftRootPlacement,
        bound_t1: Option<ComRc<IEntity>>,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        if !self.play_placed(
            effect_name,
            anchor_pos,
            target_pos,
            placement,
            scene,
            loader,
        ) {
            return false;
        }
        let instance = self.active.last_mut().unwrap();
        instance.action = owner;
        instance.bound_t1 = bound_t1;
        true
    }

    /// Plays a one-shot `.eft` script that never stalls ATB (`non_blocking = true`).
    pub fn play_non_blocking(
        &mut self,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_non_blocking_placed(
            effect_name,
            anchor_pos,
            target_pos,
            EftRootPlacement::Facing,
            scene,
            loader,
        )
    }

    pub(super) fn play_non_blocking_placed(
        &mut self,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        placement: EftRootPlacement,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_internal(
            None,
            effect_name,
            anchor_pos,
            target_pos,
            true,
            EftLifetime::Once,
            placement,
            scene,
            loader,
        )
    }

    pub(in crate::openpal4) fn play_field_foot_effect(
        &mut self,
        effect_name: &str,
        origin: Vec3,
        rotation: Mat44,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_non_blocking_placed(
            effect_name,
            origin,
            origin,
            EftRootPlacement::Orientation {
                basis: rotation,
                scale: 1.0,
            },
            scene,
            loader,
        )
    }

    pub(in crate::openpal4) fn play_field_obstacle_effect(
        &mut self,
        tag: &str,
        effect_name: &str,
        frame: &Transform,
        looping: bool,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        let origin = frame.position();
        self.play_internal(
            Some(tag),
            effect_name,
            origin,
            origin,
            true,
            if looping {
                EftLifetime::Loop
            } else {
                EftLifetime::Once
            },
            EftRootPlacement::Orientation {
                basis: *frame.matrix(),
                scale: 1.0,
            },
            scene,
            loader,
        )
    }

    pub(super) fn play_group_managed_placed(
        &mut self,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        placement: EftRootPlacement,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_internal(
            None,
            effect_name,
            anchor_pos,
            target_pos,
            true,
            EftLifetime::Owned,
            placement,
            scene,
            loader,
        )
    }

    pub(in crate::openpal4) fn update_field_obstacle_effect(
        &mut self,
        tag: &str,
        frame: &Transform,
    ) -> bool {
        let Some(instance) = self
            .active
            .iter_mut()
            .find(|inst| inst.tag.as_deref() == Some(tag))
        else {
            return false;
        };
        instance.anchor_pos = frame.position();
        instance.root_orientation = Some(EftRootOrientation::Fixed(*frame.matrix()));
        true
    }

    #[cfg(test)]
    pub(in crate::openpal4) fn test_root_frames(
        &self,
    ) -> impl Iterator<Item = (Option<&str>, Mat44)> {
        self.active
            .iter()
            .map(|instance| (instance.tag.as_deref(), root_effect_frame(instance)))
    }

    #[cfg(test)]
    pub(in crate::openpal4) fn test_deferred_atomic_sources(
        &self,
    ) -> HashMap<*const std::ffi::c_void, (String, String)> {
        fn collect(
            entity: &ComRc<IEntity>,
            tag: &str,
            object: &str,
            sources: &mut HashMap<*const std::ffi::c_void, (String, String)>,
        ) {
            if entity.inner::<CoreEntity>().deferred_atomic().is_some() {
                assert!(
                    sources
                        .insert(entity.ptr_value(), (tag.into(), object.into()))
                        .is_none()
                );
            }
            for child in entity.children() {
                collect(&child, tag, object, sources);
            }
        }

        fn visit(
            instance: &ActiveEftInstance,
            tag: &str,
            sources: &mut HashMap<*const std::ffi::c_void, (String, String)>,
        ) {
            for (state, definition) in instance.objects.iter().zip(&instance.effect.objects) {
                if let Some(entity) = &state.entity {
                    collect(entity, tag, &definition.label, sources);
                }
                if let Some(child) = &state.sub_instance {
                    visit(child, tag, sources);
                }
            }
        }

        let mut sources = HashMap::new();
        for instance in &self.active {
            if let Some(EftRootOrientation::GobFrame(owner)) = &instance.root_orientation {
                visit(instance, &owner.name(), &mut sources);
            }
        }
        sources
    }

    #[cfg(all(test, target_os = "windows"))]
    pub(in crate::openpal4) fn test_root_registrations(
        &self,
    ) -> impl Iterator<Item = (u64, Option<&str>)> {
        self.active
            .iter()
            .map(|instance| (instance.poll_order, instance.tag.as_deref()))
    }

    /// Replaces the tagged camera; owner-managed shots hold until explicitly stopped.
    pub(crate) fn play_camera(
        &mut self,
        tag: &str,
        effect_name: &str,
        actor: Option<ComRc<IEntity>>,
        playback: EftCameraPlayback,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.stop_tag(tag);
        let (anchor_pos, yaw) = actor
            .as_ref()
            .map_or((Vec3::new(0.0, 0.0, 0.0), 0.0), |entity| {
                let transform = entity.transform();
                let transform = transform.borrow();
                let frame = transform.matrix();
                // Command and protect cameras add 180 degrees to the actor's root yaw.
                (
                    transform.position(),
                    frame[0][2].atan2(frame[2][2]) + std::f32::consts::PI,
                )
            });
        let (non_blocking, lifetime) = match playback {
            EftCameraPlayback::Blocking => (false, EftLifetime::Once),
            EftCameraPlayback::NonBlocking => (true, EftLifetime::Once),
            EftCameraPlayback::OwnerManaged => (true, EftLifetime::Owned),
        };
        if !self.play_internal(
            Some(tag),
            effect_name,
            anchor_pos,
            anchor_pos,
            non_blocking,
            lifetime,
            EftRootPlacement::Yaw(yaw),
            scene,
            loader,
        ) {
            return false;
        }
        let instance = self.active.last_mut().unwrap();
        instance.bound_t1 = actor;
        true
    }

    pub(crate) fn play_final_hit(
        &mut self,
        tag: &str,
        effect_name: &str,
        actor: &ComRc<IEntity>,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        // cbFinalHitTask sets root translation and binds T1 without rotating the root.
        let anchor = actor.transform().borrow().position();
        if !self.play_internal(
            Some(tag),
            effect_name,
            anchor,
            anchor,
            false,
            EftLifetime::Once,
            EftRootPlacement::Facing,
            scene,
            loader,
        ) {
            return false;
        }
        self.active.last_mut().unwrap().bound_t1 = Some(actor.clone());
        true
    }

    /// Plays a non-blocking, looping tagged `.eft` script (replacing any existing
    /// instance with the same `tag`).
    pub fn play_looping_tagged(
        &mut self,
        tag: &str,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.stop_tag(tag);
        self.play_internal(
            Some(tag),
            effect_name,
            anchor_pos,
            target_pos,
            true,
            EftLifetime::Loop,
            EftRootPlacement::Facing,
            scene,
            loader,
        )
    }

    /// Play once without a fallback timeout for indefinite tasks owned by the caller.
    pub(crate) fn play_owner_managed_tagged(
        &mut self,
        tag: &str,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_owner_managed_placed(
            tag,
            effect_name,
            anchor_pos,
            target_pos,
            EftRootPlacement::Facing,
            scene,
            loader,
        )
    }

    pub(super) fn play_owner_managed_placed(
        &mut self,
        tag: &str,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        placement: EftRootPlacement,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.stop_tag(tag);
        self.play_internal(
            Some(tag),
            effect_name,
            anchor_pos,
            target_pos,
            true,
            EftLifetime::Owned,
            placement,
            scene,
            loader,
        )
    }

    /// Updates the anchor position of all active instances matching `tag`.
    pub fn update_tag_anchor(&mut self, tag: &str, anchor_pos: Vec3) {
        for inst in &mut self.active {
            if inst.tag.as_deref() == Some(tag) {
                write_root_anchor(inst, anchor_pos);
            }
        }
    }

    pub(super) fn attach_weapon_trails(
        &mut self,
        hef_name: &str,
        owner: &ComRc<IEntity>,
        pairs: &[WeaponBladeSockets],
        visibility_revision: Option<Rc<Cell<u64>>>,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        let stem = hef_name
            .trim()
            .trim_end_matches(".hef")
            .trim_end_matches(".HEF");
        if stem.is_empty() || pairs.is_empty() {
            return false;
        }
        let key = stem.to_ascii_lowercase();
        let cfg = self
            .hef_cache
            .entry(key)
            .or_insert_with(|| {
                for dir in ["/gamedata/effect/script", "/gamedata/effect/Effect/script"] {
                    for name in [stem.to_owned(), stem.to_ascii_uppercase()] {
                        if let Ok(bytes) = loader.vfs().read_to_end(format!("{dir}/{name}.hef"))
                            && let Some(parsed) = parse_hef_strip_system(&bytes)
                        {
                            return Some(parsed);
                        }
                    }
                }
                None
            })
            .clone();
        let Some(cfg) = cfg else {
            return false;
        };
        self.attach_hef_ribbons(
            &cfg,
            owner,
            pairs,
            visibility_revision,
            scene,
            loader,
            false,
        )
    }

    pub(in crate::openpal4) fn attach_field_hef_strip(
        &mut self,
        cfg: &HefStripConfig,
        owner: &ComRc<IEntity>,
        pairs: &[WeaponBladeSockets],
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.attach_hef_ribbons(cfg, owner, pairs, None, scene, loader, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn attach_hef_ribbons(
        &mut self,
        cfg: &HefStripConfig,
        owner: &ComRc<IEntity>,
        pairs: &[WeaponBladeSockets],
        visibility_revision: Option<Rc<Cell<u64>>>,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
        field: bool,
    ) -> bool {
        #[cfg(not(vita))]
        {
            let Some((texture, dims)) =
                try_load_eft_texture(loader, "/gamedata/effect/tex", &cfg.texture).or_else(|| {
                    try_load_eft_texture(loader, "/gamedata/effect/Effect/tex", &cfg.texture)
                })
            else {
                return false;
            };
            let material = eft_immediate_raster_material(texture, cfg.alpha_blend > 0);
            let factory = loader.component_factory();
            let sequence = crate::openpal4::actor::next_weapon_trail_sequence();
            for (pair_index, blade) in pairs.iter().enumerate() {
                let factory = factory.clone();
                let material = material.clone();
                let allocate = move |cap| eft_quad_rendering(factory.as_ref(), &material, cap);
                let capacity = DYNAMIC_STRIP_INITIAL_SEGMENTS;
                let Ok(rendering) = allocate(capacity)
                    .map_err(|error| log::warn!("PAL4: create weapon trail: {error}"))
                else {
                    continue;
                };
                rendering.set_transparent_order(0, weapon_trail_draw_key(sequence, pair_index));
                let entity =
                    create_eft_quad_entity(&format!("weapon-{sequence}-{pair_index}"), rendering);
                scene.add_entity(entity.clone());
                let mut history = EftDynamicStripTrail::new(dims);
                history.allocate_mesh = Some(Box::new(allocate));
                self.active_trails.push(ActiveWeaponTrail {
                    entity,
                    scene: scene.clone(),
                    owner: owner.clone(),
                    blade: blade.clone(),
                    visibility_revision: visibility_revision
                        .as_ref()
                        .map(|revision| (revision.clone(), revision.get())),
                    pair_index,
                    history,
                    capacity,
                    color: cfg.color,
                    life: cfg.life,
                    field: field.then_some(FieldHefRibbon {
                        retire_remaining: None,
                    }),
                });
            }

            true
        }
        #[cfg(vita)]
        {
            let _ = (owner, pairs, visibility_revision, scene, cfg, loader, field);
            false
        }
    }

    pub(super) fn bind_weapon_hef_particle(
        &mut self,
        owner: &ComRc<IEntity>,
        weapon: &ComRc<IEntity>,
        hook: ComRc<IEntity>,
        spec: EftParticle,
        bias: [f32; 3],
        revision: Option<Rc<Cell<u64>>>,
    ) {
        self.weapon_hef_particles.push(WeaponHefParticle {
            owner: owner.clone(),
            weapon: weapon.clone(),
            hook,
            tag: format!("weapon-hef:{:p}", weapon.ptr_value()),
            spec,
            bias,
            revision,
            started_revision: None,
        });
    }

    pub(super) fn sync_weapon_hef_particles(
        &mut self,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) {
        let mut weapons = std::mem::take(&mut self.weapon_hef_particles);
        for binding in &mut weapons {
            let revision = (binding.owner.visible() && binding.weapon.visible()).then(|| {
                binding
                    .revision
                    .as_ref()
                    .map_or(0, |revision| revision.get())
            });
            if revision == binding.started_revision {
                continue;
            }
            if binding.started_revision.is_some() {
                self.remove_weapon_hef_particle(&binding.tag);
            }
            binding.started_revision = revision;
            if revision.is_some()
                && !self.attach_hef_particle(
                    binding.tag.clone(),
                    &binding.weapon,
                    binding.hook.clone(),
                    binding.spec.clone(),
                    binding.bias,
                    scene,
                    loader,
                )
            {
                log::warn!(
                    "Could not register PAL4 infusion HEF on {:?}",
                    binding.weapon.name()
                );
            }
        }
        self.weapon_hef_particles = weapons;
    }

    pub(in crate::openpal4) fn attach_hef_particle(
        &mut self,
        tag: String,
        model: &ComRc<IEntity>,
        hook: ComRc<IEntity>,
        spec: EftParticle,
        bias: [f32; 3],
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        let Some(source) = HefVertexSource::bind(model, &hook) else {
            return false;
        };
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let Some(mut emitter) = self.build_instance(
            None,
            Rc::new(EftEffect {
                camera_start: 1.0,
                objects: vec![EftObject {
                    label: "hook_effect".into(),
                    kind: EftObjectKind::Particle(spec.clone()),
                }],
                ..EftEffect::default()
            }),
            origin,
            origin,
            0.0,
            Vec3::new(1.0, 1.0, 1.0),
            true,
            false,
            scene,
            loader,
            0,
            false,
        ) else {
            return false;
        };
        let mut runtime = emitter.objects.remove(0);
        runtime.emit_accum = 0.0;
        let Some(entity) = &runtime.quad_entity else {
            return false;
        };
        if let Some(rendering) = entity.get_rendering_component() {
            let sequence = crate::openpal4::actor::next_weapon_trail_sequence();
            rendering.set_transparent_order(0, weapon_trail_draw_key(sequence, 0));
        }
        scene.add_entity(entity.clone());
        let mut particle = HefParticle {
            tag: Some(tag),
            attachment: Some((hook, source)),
            bias,
            frame: Mat44::new_identity(),
            pool: Vec::new(),
            remaining: spec.prt_life + spec.prt_life_bias,
            spec,
            runtime,
            scene: scene.clone(),
        };
        particle.refresh_pool();
        let random = loader.crt_random();
        if particle.spec.pre_render_time > 0.0 {
            let dt = f64::from(particle.spec.pre_render_time * 0.002_f32);
            let mut seed = random.state();
            for _ in 0..500 {
                particle.step(dt, &mut seed);
            }
        }
        self.shared_random = Some(random);
        self.hef_particles.push(particle);
        true
    }

    pub(in crate::openpal4) fn retire_field_hef(&mut self, tag: &str, owner: &ComRc<IEntity>) {
        self.retire_hef_particles(tag);
        for trail in &mut self.active_trails {
            if std::ptr::eq(&*trail.owner, &**owner)
                && let Some(field) = &mut trail.field
                && field.retire_remaining.is_none()
            {
                field.retire_remaining = Some(trail.life);
                retire_hef_draw(&trail.entity);
            }
        }
    }

    fn retire_hef_particles(&mut self, tag: &str) {
        for particle in &mut self.hef_particles {
            if particle.tag.as_deref() == Some(tag) {
                particle.refresh_frame();
                particle.tag = None;
                particle.attachment = None;
                particle.pool.clear();
                if let Some(entity) = &particle.runtime.quad_entity {
                    retire_hef_draw(entity);
                }
            }
        }
    }

    // Battle hand handles use the immediate destroy path (0x63a160), not
    // field HEF retirement (0x63a210).
    fn remove_weapon_hef_particle(&mut self, tag: &str) {
        self.hef_particles.retain(|particle| {
            if particle.tag.as_deref() != Some(tag) {
                return true;
            }
            particle.remove();
            false
        });
    }

    pub(super) fn detach_weapon_hefs(&mut self, owner: &ComRc<IEntity>) {
        let mut weapons = std::mem::take(&mut self.weapon_hef_particles);
        weapons.retain(|binding| {
            if binding.owner.ptr_value() != owner.ptr_value() {
                return true;
            }
            self.remove_weapon_hef_particle(&binding.tag);
            false
        });
        self.weapon_hef_particles = weapons;
        self.active_trails.retain(|trail| {
            if trail.field.is_some() || trail.owner.ptr_value() != owner.ptr_value() {
                return true;
            }
            trail.entity.set_visible(false);
            trail.scene.remove_entity(&trail.entity);
            false
        });
    }

    /// Returns `true` if at least one active instance has `tag`.
    pub fn has_tag(&self, tag: &str) -> bool {
        self.active
            .iter()
            .any(|inst| inst.tag.as_deref() == Some(tag))
    }

    pub(super) fn has_cast_registration(&self, id: EftActionId) -> bool {
        self.active.iter().any(
            |inst| matches!(inst.action, Some(EftActionOwner::Cast(action, _)) if action == id),
        )
    }

    #[cfg(test)]
    pub(super) fn tag_age(&self, tag: &str) -> Option<f32> {
        self.active
            .iter()
            .find(|inst| inst.tag.as_deref() == Some(tag))
            .map(|inst| inst.age)
    }

    #[cfg(test)]
    pub(in crate::openpal4) fn test_tag_distance_clip(&self, tag: &str) -> Option<f32> {
        self.active
            .iter()
            .find(|instance| instance.tag.as_deref() == Some(tag))
            .map(|instance| instance.effect.distance_clip)
    }

    #[cfg(test)]
    pub(in crate::openpal4) fn tag_root_frame(&self, tag: &str) -> Option<Mat44> {
        self.active
            .iter()
            .find(|inst| inst.tag.as_deref() == Some(tag))
            .map(root_effect_frame)
    }

    #[cfg(test)]
    pub(in crate::openpal4) fn tag_root_frames(&self, tag: &str) -> Vec<Mat44> {
        self.active
            .iter()
            .filter(|inst| inst.tag.as_deref() == Some(tag))
            .map(root_effect_frame)
            .collect()
    }

    #[cfg(test)]
    pub(in crate::openpal4) fn effect_root_frame(&self, key: &str) -> Option<Mat44> {
        self.active
            .iter()
            .find(|inst| {
                inst.cached_root
                    .as_ref()
                    .is_some_and(|(_, name)| name == key)
            })
            .map(root_effect_frame)
    }

    #[cfg(test)]
    pub(super) fn tag_registration_index(&self, tag: &str) -> Option<usize> {
        self.active
            .iter()
            .position(|inst| inst.tag.as_deref() == Some(tag))
    }

    #[cfg(test)]
    pub(super) fn cast_root_frames(&self, id: EftActionId) -> Vec<Mat44> {
        self.active
            .iter()
            .filter(
                |inst| matches!(inst.action, Some(EftActionOwner::Cast(action, _)) if action == id),
            )
            .map(root_effect_frame)
            .collect()
    }

    #[cfg(test)]
    pub(super) fn cast_t1_position(&self, owner: EftActionOwner) -> Option<Vec3> {
        self.active
            .iter()
            .find(|instance| instance.action == Some(owner))?
            .bound_t1
            .as_ref()
            .map(|entity| entity.transform().borrow().position())
    }

    /// Returns `true` if at least one active instance with `tag` actually owns renderable
    /// 3D geometry (clump/strip/thunder entity, particle quad mesh, or nested `SubEffect`).
    pub fn has_visible_tag_geometry(&self, tag: &str) -> bool {
        self.active
            .iter()
            .any(|inst| inst.tag.as_deref() == Some(tag) && instance_has_visible_geometry(inst))
    }

    /// Stops and releases all active `.eft` instances matching `tag`
    /// (e.g. `re_close_ui_control` `0x53d050` stopping `CA15..CA18`).
    pub fn stop_tag(&mut self, tag: &str) {
        let mut i = 0;
        while i < self.active.len() {
            if self.active[i].tag.as_deref() == Some(tag) {
                let inst = self.active.remove(i);
                self.release_instance(inst);
            } else {
                i += 1;
            }
        }
    }

    pub(in crate::openpal4) fn release_group(&mut self) {
        self.weapon_hef_particles.clear();
        for particle in self.hef_particles.drain(..) {
            particle.remove();
        }
        for trail in self.active_trails.drain(..) {
            trail.entity.set_visible(false);
            trail.scene.remove_entity(&trail.entity);
        }
        let mut roots = std::mem::take(&mut self.active);
        // Shutdown destroys action pipelines before clearing the group. Each
        // action stops its slots in numeric order, even after its clip is gone.
        roots.sort_by_key(|root| match root.amf_slot {
            Some(slot) => (0, slot.action.0, slot.index),
            None => (1 + u8::from(root.drain.is_some()), 0, 0),
        });
        for root in roots {
            self.release_instance(root);
        }
    }

    /// Detach the owner and let the existing objects drain at their last anchor.
    pub(crate) fn drain_tag(&mut self, tag: &str) {
        self.drain_tag_at(tag, None);
    }

    pub(in crate::openpal4) fn drain_tag_at(&mut self, tag: &str, frame: Option<Mat44>) {
        for inst in &mut self.active {
            if inst.tag.as_deref() == Some(tag) {
                inst.tag = None;
                inst.amf_slot = None;
                inst.action = None;
                inst.non_blocking = true;
                stop_instance_cameras(inst, &mut self.pending_camera_restore);
                begin_instance_drain(inst);
                // Smooth Stop unregisters even a completed group with no tail.
                if inst.drain.is_none() {
                    inst.drain = Some(EftDrain {
                        elapsed: 0.0,
                        duration: 0.0,
                        alpha_rates: Vec::new(),
                        detached_frame: None,
                    });
                }
                if let Some(frame) = frame
                    && let Some(drain) = &mut inst.drain
                {
                    drain.detached_frame = Some(frame);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn play_amf_attachment(
        &mut self,
        slot: AmfEftSlot,
        action: Option<EftActionId>,
        owner_stops: bool,
        effect_name: &str,
        anchor: Vec3,
        facing: Vec3,
        placement: EftRootPlacement,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        if !self.play_internal(
            None,
            effect_name,
            anchor,
            facing,
            false,
            if owner_stops {
                EftLifetime::Owned
            } else {
                EftLifetime::Once
            },
            placement,
            scene,
            loader,
        ) {
            return false;
        }
        let tag = slot.tag();
        self.drain_tag(&tag);
        let inst = self.active.last_mut().unwrap();
        inst.tag = Some(tag);
        inst.amf_slot = Some(slot);
        inst.action = action.map(EftActionOwner::Attachment);
        true
    }

    pub(in crate::openpal4) fn play_script_effect(
        &mut self,
        name: &str,
        repeats: i32,
        position: Vec3,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_internal(
            None,
            name,
            position,
            position,
            true,
            EftLifetime::Script(repeats),
            EftRootPlacement::FacingUnclipped,
            scene,
            loader,
        )
    }

    pub(in crate::openpal4) fn play_tagged_script_effect(
        &mut self,
        tag: &str,
        name: &str,
        repeats: i32,
        position: Vec3,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_internal(
            Some(tag),
            name,
            position,
            position,
            true,
            EftLifetime::Script(repeats),
            EftRootPlacement::FacingUnclipped,
            scene,
            loader,
        )
    }

    pub(in crate::openpal4) fn play_fast_mode_effect(
        &mut self,
        tag: &str,
        owner: &ComRc<IEntity>,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.stop_tag(tag);
        if !self.play_internal(
            Some(tag),
            "flash",
            GOB_EFFECT_LOCAL_OFFSET,
            GOB_EFFECT_LOCAL_OFFSET,
            true,
            EftLifetime::Script(1),
            EftRootPlacement::Facing,
            scene,
            loader,
        ) {
            return false;
        }
        // The controller parents the already-started root, not its pre-roll.
        self.active.last_mut().unwrap().root_orientation = Some(EftRootOrientation::ActorHook {
            hook: owner.clone(),
            bottom: false,
        });
        true
    }

    pub(in crate::openpal4) fn play_field_skill_effect(
        &mut self,
        tag: &str,
        name: &str,
        position: Vec3,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_internal(
            Some(tag),
            name,
            position,
            position,
            true,
            EftLifetime::Script(-1),
            EftRootPlacement::FacingUnclipped,
            scene,
            loader,
        )
    }

    pub(in crate::openpal4) fn play_script_weather(
        &mut self,
        tag: &str,
        name: &str,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_internal(
            Some(tag),
            name,
            GOB_EFFECT_LOCAL_OFFSET,
            GOB_EFFECT_LOCAL_OFFSET,
            true,
            EftLifetime::Script(1),
            EftRootPlacement::FacingUnclipped,
            scene,
            loader,
        )
    }

    pub(in crate::openpal4) fn play_gob_effect(
        &mut self,
        tag: &str,
        name: &str,
        repeats: i32,
        distance_clip: bool,
        owner: &ComRc<IEntity>,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_internal(
            Some(tag),
            name,
            GOB_EFFECT_LOCAL_OFFSET,
            GOB_EFFECT_LOCAL_OFFSET,
            true,
            EftLifetime::Script(repeats),
            EftRootPlacement::GobFrame {
                entity: owner.clone(),
                distance_clip,
            },
            scene,
            loader,
        )
    }

    pub(in crate::openpal4) fn play_actor_hook_effect(
        &mut self,
        tag: &str,
        name: &str,
        hook: ComRc<IEntity>,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.play_internal(
            Some(tag),
            name,
            GOB_EFFECT_LOCAL_OFFSET,
            GOB_EFFECT_LOCAL_OFFSET,
            true,
            EftLifetime::Script(1),
            EftRootPlacement::ActorHook {
                hook,
                bottom: false,
            },
            scene,
            loader,
        )
    }

    pub(in crate::openpal4) fn play_actor_bottom_effect(
        &mut self,
        tag: &str,
        name: &str,
        hook: ComRc<IEntity>,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.drain_tag(tag);
        self.play_internal(
            Some(tag),
            name,
            GOB_EFFECT_LOCAL_OFFSET,
            GOB_EFFECT_LOCAL_OFFSET,
            true,
            EftLifetime::Script(-1),
            EftRootPlacement::ActorHook { hook, bottom: true },
            scene,
            loader,
        )
    }

    pub(in crate::openpal4) fn play_position_bound_effect(
        &mut self,
        tag: &str,
        name: &str,
        repeats: i32,
        distance_clip: bool,
        owner: &ComRc<IEntity>,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        let position = owner.world_transform().position();
        self.play_internal(
            Some(tag),
            name,
            position,
            position,
            true,
            EftLifetime::Script(repeats),
            EftRootPlacement::BoundPosition {
                entity: owner.clone(),
                distance_clip,
            },
            scene,
            loader,
        )
    }

    fn play_internal(
        &mut self,
        tag: Option<&str>,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        non_blocking: bool,
        lifetime: EftLifetime,
        placement: EftRootPlacement,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.shared_random = Some(loader.crt_random());
        self.bias_random = Some(loader.eft_bias_random.clone());
        let Some((key, mut effect)) = loader.acquire_effect_script(effect_name) else {
            return false;
        };
        let clip_override = match &placement {
            EftRootPlacement::FacingUnclipped => Some(false),
            EftRootPlacement::GobFrame { distance_clip, .. }
            | EftRootPlacement::BoundPosition { distance_clip, .. } => Some(*distance_clip),
            EftRootPlacement::ActorHook { bottom, .. } => Some(*bottom),
            _ => None,
        };
        if let Some(distance_clip) = clip_override {
            let clip = if distance_clip { 1.0 } else { 0.0 };
            if effect.distance_clip != clip {
                Rc::make_mut(&mut effect).distance_clip = clip;
            }
        }

        let dx = target_pos.x - anchor_pos.x;
        let dz = target_pos.z - anchor_pos.z;
        let yaw_rad = match placement {
            EftRootPlacement::Yaw(yaw) => yaw,
            EftRootPlacement::CameraRelative => 0.0,
            _ if dx * dx + dz * dz > 1e-4 => dx.atan2(dz),
            _ => 0.0,
        };
        let scale = match placement {
            EftRootPlacement::Scaled(scale)
            | EftRootPlacement::Orientation { scale, .. }
            | EftRootPlacement::Socket { scale, .. } => scale,
            _ => 1.0,
        };

        let cache = &loader.released_effect_roots;
        let released = cache.borrow_mut().take_root(&key);
        let Some(mut instance) = self.build_instance(
            tag.map(str::to_string),
            effect,
            anchor_pos,
            target_pos,
            yaw_rad,
            Vec3::new(scale, scale, scale),
            non_blocking,
            lifetime == EftLifetime::Loop,
            scene,
            loader,
            0,
            released.is_some(),
        ) else {
            return false;
        };
        publish_instance_quads(&instance, scene);
        if let Some(released) = released {
            restore_released_objects(&mut instance, released, &key);
        }
        instance.cached_root = Some((cache.clone(), key));
        if let EftLifetime::Script(repeats) = lifetime {
            instance.script_repeats = Some(repeats);
        }
        if lifetime == EftLifetime::Owned {
            instance.duration = f32::INFINITY;
        }
        let camera_relative = matches!(placement, EftRootPlacement::CameraRelative);
        match placement {
            EftRootPlacement::Socket { entity, .. } => {
                instance.attachment_socket = Some((entity, Vec3::new(0.0, 1.0, 1.0)));
            }
            EftRootPlacement::Orientation { basis, .. } => {
                instance.root_orientation = Some(EftRootOrientation::Fixed(basis));
            }
            EftRootPlacement::GobFrame { entity, .. } => {
                bind_gob_frame(&mut instance, &entity, scene);
            }
            EftRootPlacement::BoundPosition { entity, .. } => {
                instance.root_orientation = Some(EftRootOrientation::BoundPosition(entity));
            }
            EftRootPlacement::ActorHook { hook, bottom } => {
                instance.root_orientation = Some(EftRootOrientation::ActorHook { hook, bottom });
            }
            _ => {}
        }
        let frame = root_effect_frame(&instance);
        preroll_particles(&mut instance, &frame, &mut loader.crt_random().state());
        // The immediate JDG caller parents the initialized root only after Start.
        if camera_relative {
            instance.root_orientation =
                Some(EftRootOrientation::Camera(self.camera_parent.clone()));
        }
        if self.shared_field_order || matches!(lifetime, EftLifetime::Script(_)) {
            // Root and particle visitors use separate scans of the same registration sequence.
            instance.poll_order = self.next_particle_order.get();
            self.next_particle_order.set(instance.poll_order + 1);
        } else {
            instance.poll_order = self.next_poll_order;
            self.next_poll_order += 1;
        }
        self.active.push(instance);
        true
    }

    pub(in crate::openpal4) fn use_asset_sounds(
        &mut self,
        loader: Rc<AssetLoader>,
        audio: Rc<dyn AudioEngine>,
    ) {
        self.set_sound_loader(move |name| match loader.load_eft_sound(name) {
            Ok(data) => {
                let mut source = audio.create_source();
                source.set_data(data, Codec::Wav);
                Some(source)
            }
            Err(error) => {
                log::warn!("Failed to load PAL4 EFT sound {name:?}: {error}");
                None
            }
        });
    }

    fn set_sound_loader(
        &mut self,
        load: impl Fn(&str) -> Option<Box<dyn AudioMemorySource>> + 'static,
    ) {
        self.load_sound = Some(Box::new(load));
    }

    fn build_instance(
        &mut self,
        tag: Option<String>,
        mut effect: Rc<EftEffect>,
        anchor_pos: Vec3,
        target_pos: Vec3,
        yaw_rad: f32,
        parent_scale: Vec3,
        non_blocking: bool,
        looping: bool,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
        depth: usize,
        reuse_emitters: bool,
    ) -> Option<ActiveEftInstance> {
        const MAX_SUBEFFECT_DEPTH: usize = 8;
        // Gameplay omits dummy-bound tasks before linking each task to its predecessor.
        if effect
            .objects
            .iter()
            .any(|object| matches!(&object.kind, EftObjectKind::Clump(clump) if clump.dummy))
        {
            let EftEffect { objects, tasks, .. } = Rc::make_mut(&mut effect);
            tasks.retain(|task| !task.is_dummy_bound(objects));
        }
        // Native effect preparation samples before building the runtime objects.
        let camera_allowed =
            sample_camera_permission(effect.camera_start, &mut loader.crt_random().state());
        if let Some(list) = effect.missing_authored_list {
            log::warn!("PAL4 EFT cannot prepare without authored {list} entries");
            return None;
        }
        let mut runtimes = Vec::with_capacity(effect.objects.len());
        for (idx, obj) in effect.objects.iter().enumerate() {
            if !reuse_emitters && matches!(obj.kind, EftObjectKind::Particle(_)) {
                loader.crt_random().construct_emitter();
            }
            let (clump_entity, acquired_clump_slot) = match &obj.kind {
                EftObjectKind::Clump(c) if !c.dummy => {
                    match self.acquire_clump(&c.file_name, scene, loader, false) {
                        Some((e, k, i)) => (Some(e), Some((k, i))),
                        None => {
                            log::warn!("PAL4 EFT could not load required clump {}", c.file_name);
                            self.release_objects(runtimes);
                            return None;
                        }
                    }
                }
                _ => (None, None),
            };
            let (base_pos, base_rot, base_scale, entity, clump_slot, cam_pos, cam_look) =
                match &obj.kind {
                    EftObjectKind::Clump(c) => (
                        vec3_from(c.position),
                        wrap_clump_rotation(vec3_from(c.rotate)),
                        vec3_from(c.scale),
                        clump_entity,
                        acquired_clump_slot,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::Particle(p) => (
                        vec3_from(p.position),
                        vec3_from(p.rotate),
                        vec3_from(p.scale),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::Billboard(b) => (
                        vec3_from(b.position),
                        Vec3::new(b.rotate[0], 0.0, 0.0),
                        Vec3::new(b.scale_width, b.scale_height, 0.0),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::Cylinder(c) => (
                        vec3_from(c.position),
                        vec3_from(c.rotate),
                        vec3_from(c.scale),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::Strip(s) => (
                        vec3_from(s.position),
                        vec3_from(s.rotate),
                        vec3_from(s.scale),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::DynamicStrip(ds) => (
                        vec3_from(ds.position),
                        vec3_from(ds.rotate),
                        nonnegative_scale(vec3_from(ds.scale)),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::SequenceAnim(sa) => (
                        vec3_from(sa.position),
                        vec3_from(sa.rotate),
                        Vec3::new(sa.scale_width, sa.scale_height, 0.0),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::Thunder(th) => (
                        vec3_from(th.position),
                        vec3_from(th.rotate),
                        nonnegative_scale(vec3_from(th.scale)),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::Camera(cam) => (
                        vec3_from(cam.position),
                        if cam.lock_look_at || cam.inherit_current {
                            Vec3::new(0.0, 0.0, 0.0)
                        } else {
                            Vec3::new(cam.pitch, cam.yaw, cam.roll)
                        },
                        Vec3::new(1.0, 1.0, 1.0),
                        None,
                        None,
                        vec3_from(cam.position),
                        vec3_from(cam.look_at),
                    ),
                    EftObjectKind::Sound3D(s) => (
                        vec3_from(s.position),
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(1.0, 1.0, 1.0),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::SubEffect(sub) => (
                        vec3_from(sub.position),
                        vec3_from(sub.rotate),
                        vec3_from(sub.scale),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::MissingBinding => {
                        log::warn!("PAL4 EFT has no object definition for {:?}", obj.label);
                        self.release_objects(runtimes);
                        return None;
                    }
                    EftObjectKind::MissingClass => {
                        log::warn!("PAL4 EFT object {:?} has no authored class", obj.label);
                        self.release_objects(runtimes);
                        return None;
                    }
                    EftObjectKind::Other { class_name, .. } => {
                        log::warn!("Unsupported PAL4 EFT object class {class_name:?}");
                        self.release_objects(runtimes);
                        return None;
                    }
                };

            if let Some(ref e) = entity {
                e.set_visible(false);
            }

            const THUNDER_SEGMENTS: usize = 12;
            let mut sequence = EftSequencePlayback::default();
            let mut trail = EftDynamicStripTrail::default();
            let mut quad_texture_dims = (0, 0);
            let rump_capacity = || {
                effect
                    .tasks
                    .iter()
                    .filter(|task| task.object_index == idx)
                    .filter_map(|task| match &task.kind {
                        EftTaskKind::RumpShadow { max_count, .. } => Some(*max_count),
                        _ => None,
                    })
                    .max()
                    .unwrap_or(0)
                    .min(MAX_QUAD_RUMP_COPIES)
            };
            let (quad_entity, quad_capacity) = match &obj.kind {
                EftObjectKind::Particle(p) => {
                    let cap = p.max_prt.max(0) as usize;
                    let one_sided = PointParticleFacing::is_one_sided(p);
                    let ent = build_texturable_eft_quad_entity(
                        loader,
                        &p.texture,
                        p.additive,
                        cap,
                        one_sided,
                        if one_sided {
                            CullMode::Back
                        } else {
                            CullMode::None
                        },
                        false,
                    );
                    (ent, cap)
                }
                EftObjectKind::Billboard(b) => {
                    let cap = 1 + rump_capacity();
                    let ent = build_texturable_eft_quad_entity(
                        loader,
                        &b.texture,
                        b.alpha_blend,
                        cap,
                        true,
                        CullMode::Back,
                        true,
                    );
                    (ent, cap)
                }
                EftObjectKind::Cylinder(c) => {
                    let segments = cylinder_quad_count(c);
                    let rings = 1 + rump_capacity();
                    let cap = segments * rings;
                    if cap == 0 {
                        (None, 0)
                    } else {
                        #[cfg(not(vita))]
                        let entity = {
                            let (texture, dims) = resolve_eft_texture(loader, &c.texture)
                                .unwrap_or_else(|| (untextured_eft_material_sample(), (0, 0)));
                            quad_texture_dims = dims;
                            let material = eft_quad_material(texture, c.additive);
                            let factory = loader.component_factory();
                            (0..rings)
                                .map(|_| {
                                    let (vertices, indices) = eft_quad_geometry(segments, false);
                                    factory.try_create_render_object(
                                        vertices, indices, &material, true,
                                    )
                                })
                                .collect::<Result<Vec<_>, _>>()
                                .map(|objects| {
                                    create_eft_quad_entity(
                                        &c.texture,
                                        factory.create_rendering_component(objects),
                                    )
                                })
                                .map_err(|error| log_eft_mesh_error(&c.texture, error))
                                .ok()
                        };
                        #[cfg(vita)]
                        let entity = None;
                        (entity, cap)
                    }
                }
                EftObjectKind::Strip(s) => {
                    let cap = strip_quad_count(s)
                        + if strip_supports_rump(s) {
                            rump_capacity()
                        } else {
                            0
                        };
                    #[cfg(not(vita))]
                    let result = if cap != 0
                        && let Some((texture, dims)) = resolve_eft_texture(loader, &s.texture)
                    {
                        let straight = !s.cylinder_creator;
                        let entity = build_eft_quad_entity(
                            loader,
                            &s.texture,
                            texture,
                            s.alpha_blend,
                            cap,
                            straight,
                            if straight {
                                strip_cull_mode(s)
                            } else {
                                CullMode::None
                            },
                            straight,
                        );
                        if straight && let Some(atlas) = &s.straight_atlas {
                            sequence = EftSequencePlayback::from_atlas(dims, atlas.cell_size);
                        }
                        (entity, cap)
                    } else {
                        (None, 0)
                    };
                    #[cfg(vita)]
                    let result = (None, cap);
                    result
                }
                EftObjectKind::DynamicStrip(ds) if dynamic_strip_has_dimensions(ds) => {
                    let texture = resolve_eft_texture(loader, &ds.texture);
                    let cap = if ds.sample_ends_only {
                        1
                    } else {
                        DYNAMIC_STRIP_INITIAL_SEGMENTS
                    };
                    if let Some((texture, dims)) = texture {
                        trail = EftDynamicStripTrail::new(dims);
                        #[cfg(not(vita))]
                        let entity = {
                            let material = eft_immediate_raster_material(texture, ds.alpha_blend);
                            let factory = loader.component_factory();
                            let allocate =
                                move |cap| eft_quad_rendering(factory.as_ref(), &material, cap);
                            allocate(cap)
                                .map(|rendering| {
                                    trail.allocate_mesh = Some(Box::new(allocate));
                                    create_eft_quad_entity(&ds.texture, rendering)
                                })
                                .map_err(|error| log_eft_mesh_error(&ds.texture, error))
                                .ok()
                        };
                        #[cfg(vita)]
                        let entity = {
                            let _ = texture;
                            None
                        };
                        (entity, cap)
                    } else {
                        trail.texture_missing = true;
                        (None, 0)
                    }
                }
                EftObjectKind::SequenceAnim(sa) => {
                    let atlas = resolve_eft_texture(loader, &sa.texture);
                    if let Some((texture, dims)) = atlas {
                        sequence = EftSequencePlayback::from_atlas(
                            dims,
                            [sa.sub_tex_width, sa.sub_tex_height],
                        );
                        #[cfg(not(vita))]
                        let entity = {
                            let material = eft_quad_material(texture, sa.alpha_blend)
                                .with_cull(CullMode::Back);
                            let factory = loader.component_factory();
                            eft_quad_rendering_with_winding(factory.as_ref(), &material, 1, true)
                                .map(|rendering| create_eft_quad_entity(&sa.texture, rendering))
                                .map_err(|error| log_eft_mesh_error(&sa.texture, error))
                                .ok()
                        };
                        #[cfg(vita)]
                        let entity = {
                            let _ = texture;
                            None
                        };
                        (entity, 1)
                    } else {
                        sequence.atlas_missing = true;
                        (None, 0)
                    }
                }
                EftObjectKind::Thunder(th) => {
                    if let Some((texture, _)) = resolve_eft_texture(loader, &th.texture) {
                        #[cfg(not(vita))]
                        let entity = {
                            let material = eft_immediate_raster_material(texture, th.alpha_blend);
                            let factory = loader.component_factory();
                            eft_quad_rendering(factory.as_ref(), &material, THUNDER_SEGMENTS)
                                .map(|rendering| create_eft_quad_entity(&th.texture, rendering))
                                .map_err(|error| log_eft_mesh_error(&th.texture, error))
                                .ok()
                        };
                        #[cfg(vita)]
                        let entity = {
                            let _ = texture;
                            None
                        };
                        (entity, THUNDER_SEGMENTS)
                    } else {
                        (None, 0)
                    }
                }
                _ => (None, 0),
            };
            if let (Some(quad), Some((_, serial))) = (&quad_entity, &mut self.transient_quads) {
                quad.set_name(&format!("pal4-field-eft-quad-{serial}"));
                *serial += 1;
            }
            let particle_order = register_source(
                &obj.kind,
                quad_entity.as_ref(),
                &self.next_draw_order,
                &self.next_particle_order,
            );
            let base_color = eft_initial_color(&obj.kind);
            let clump_color = entity.as_ref().and_then(|entity| {
                let model = ClumpColorModel::new_clump(entity).filter(|model| {
                    model.set_color(Some(base_color.map(|c| (c * 255.0).round() as u8)))
                });
                if model.is_none() {
                    log::warn!("EFT clump '{}' does not support material color", obj.label);
                }
                model
            });
            let mut rump = EftRumpTrail::default();
            let clump_animation = if let EftObjectKind::Clump(c) = &obj.kind
                && let Some(entity) = entity.as_ref()
            {
                match EftClumpAnimation::load(loader, &c.file_name, entity) {
                    Ok(animation) => animation,
                    Err(err) => {
                        log::warn!("PAL4 EFT clump '{}' animation: {err:#}", c.file_name);
                        None
                    }
                }
            } else {
                None
            };
            if let EftObjectKind::Clump(c) = &obj.kind
                && clump_color.is_some()
            {
                for _ in 0..rump_capacity() {
                    let Some((entity, key, slot)) =
                        self.acquire_clump(&c.file_name, scene, loader, true)
                    else {
                        break;
                    };
                    let Some(color) = ClumpColorModel::new_clump(&entity) else {
                        self.rump_clump_pool.get_mut(&key).unwrap()[slot].1 = false;
                        break;
                    };
                    if let Some(animation) = &clump_animation
                        && let Some(armature) = EftClumpAnimation::armature(&entity)
                    {
                        animation.publish_at(&armature, 0.0);
                    }
                    rump.clumps.push(EftRumpClump {
                        entity,
                        color,
                        key,
                        slot,
                    });
                }
            }

            let sub_instance = if depth < MAX_SUBEFFECT_DEPTH
                && let EftObjectKind::SubEffect(sub) = &obj.kind
            {
                let Some(child) = sub.effect.as_deref() else {
                    log::warn!("PAL4 EFT wrapper '{}' has no child Effect", obj.label);
                    self.release_objects(runtimes);
                    return None;
                };
                let sub_scale = Vec3::new(
                    parent_scale.x * base_scale.x,
                    parent_scale.y * base_scale.y,
                    parent_scale.z * base_scale.z,
                );
                let mut child = child.clone();
                child.distance_clip = effect.distance_clip;
                let Some(child) = self.build_instance(
                    None,
                    Rc::new(child),
                    anchor_pos,
                    target_pos,
                    yaw_rad + base_rot.y.to_radians(),
                    sub_scale,
                    true,
                    false,
                    scene,
                    loader,
                    depth + 1,
                    reuse_emitters,
                ) else {
                    self.release_objects(runtimes);
                    return None;
                };
                Some(Box::new(child))
            } else {
                None
            };

            runtimes.push(EftObjectRuntime {
                visible: false,
                entity,
                clump_slot,
                clump_color,
                clump_animation,
                clump_retained_scale: None,
                clump_frame_written: false,
                quad_entity,
                quad_capacity,
                quad_texture_dims,
                base_pos,
                base_rot,
                base_scale,
                cur_pos: base_pos,
                cur_rot: base_rot,
                cur_scale: base_scale,
                base_color,
                cur_color: base_color,
                particle_color: EftParticleColorControl::default(),
                particle_emission: ParticleEmissionControl::default(),
                particle_order,
                particle_render_frame: None,
                // Native starts immediately due, even on a zero-delta visible update.
                emit_accum: match &obj.kind {
                    EftObjectKind::Particle(spec) => spec.emit_gap.max(0.0),
                    _ => 0.0,
                },
                rump,
                particles: Vec::new(),
                trail,
                sequence,
                thunder_points: Vec::new(),
                thunder_timer: 0.0,
                camera_active: false,
                camera: EftCameraRuntime::default(),
                cam_base_pos: cam_pos,
                cam_base_look_at: cam_look,
                cam_cur_pos: cam_pos,
                cam_cur_look_at: cam_look,
                sub_instance,
                sub_playing: false,
                sound: None,
                sub_looping: false,
            });
        }

        if effect.missing_task_parameters != 0 {
            log::warn!(
                "PAL4 EFT is missing {} authored task parameter records",
                effect.missing_task_parameters
            );
            self.release_objects(runtimes);
            return None;
        }
        for task in &effect.tasks {
            match &task.kind {
                EftTaskKind::MissingClass => log::warn!(
                    "PAL4 EFT task for object {} has no authored class",
                    task.object_index
                ),
                EftTaskKind::Other(class_name) => {
                    log::warn!("Unsupported PAL4 EFT task class {class_name:?}");
                }
                _ => continue,
            }
            self.release_objects(runtimes);
            return None;
        }
        let duration = effect.total_duration();
        let mut task_clocks = vec![EftTaskClock::default(); effect.tasks.len()];
        sample_position_targets(&effect, &mut task_clocks, &loader.eft_bias_random);
        if depth == 0 {
            let mut models = Vec::new();
            collect_deferred_clump_frames(&runtimes, &mut models);
            scene
                .inner::<CoreScene>()
                .track_deferred_frame_group(models.into_iter());
            // The outer group queues its frame before binding any detached copies.
            prepare_bound_rump_clumps(&effect, &runtimes);
        }
        Some(ActiveEftInstance {
            tag,
            action: None,
            cached_root: None,
            non_blocking,
            looping,
            script_repeats: None,
            effect,
            anchor_pos,
            target_pos,
            bound_t1: None,
            attachment_socket: None,
            camera_allowed,
            prepared: true,
            particle_preroll_pending: true,
            yaw_rad,
            root_orientation: None,
            parent_scale,
            age: 0.0,
            duration,
            objects: runtimes,
            task_clocks,
            drain: None,
            parent_drain_latched: false,
            nested_objects_pending: false,
            poll_order: 0,
            amf_slot: None,
        })
    }

    pub(in crate::openpal4) fn set_clip_distance(&mut self, distance: f32) {
        self.clip_distance.set(distance);
    }

    pub fn update(&mut self, dt: f32) {
        self.update_with_camera(dt, Vec3::EAST, Vec3::UP, self.active_camera);
    }

    pub fn update_with_camera(
        &mut self,
        dt: f32,
        cam_right: Vec3,
        cam_up: Vec3,
        previous_camera: Option<EftCameraPose>,
    ) {
        self.update_with_camera_ticks(dt, cam_right, cam_up, previous_camera, wobble_ticks);
    }

    fn update_with_camera_ticks(
        &mut self,
        dt: f32,
        cam_right: Vec3,
        cam_up: Vec3,
        previous_camera: Option<EftCameraPose>,
        wobble_ticks: fn() -> u32,
    ) {
        self.update_frame(
            dt,
            (cam_right, cam_up),
            previous_camera,
            wobble_ticks,
            None,
            None,
        );
    }

    pub(in crate::openpal4) fn update_field_frame(
        &mut self,
        dt: f32,
        axes: (Vec3, Vec3),
        previous_camera: EftCameraPose,
        bounded_pass: &mut dyn FnMut(FieldEffectPass),
    ) {
        self.update_frame(
            dt,
            axes,
            Some(previous_camera),
            wobble_ticks,
            None,
            Some(bounded_pass),
        );
    }

    pub(in crate::openpal4) fn use_field_registration_sequence(&mut self, sequence: Rc<Cell<u64>>) {
        self.next_draw_order = sequence.clone();
        self.next_particle_order = sequence;
        self.shared_field_order = true;
    }

    pub(super) fn update_with_camera_notifier(
        &mut self,
        dt: f32,
        cam_right: Vec3,
        cam_up: Vec3,
        previous_camera: Option<EftCameraPose>,
        notify: &mut EftNotifier<'_>,
    ) {
        self.update_frame(
            dt,
            (cam_right, cam_up),
            previous_camera,
            wobble_ticks,
            Some(notify),
            None,
        );
    }

    fn frame_outputs<'a>(
        &'a mut self,
        previous_camera: Option<EftCameraPose>,
        wobble_ticks: fn() -> u32,
        shared_seed: Option<&'a mut u32>,
        battle_clock: bool,
    ) -> (
        &'a mut Vec<ActiveEftInstance>,
        &'a HashSet<String>,
        EftUpdateOutputs<'a>,
    ) {
        let out = EftUpdateOutputs {
            active_camera: &mut self.active_camera,
            previous_camera,
            next_camera_order: &mut self.next_camera_order,
            next_draw_order: &self.next_draw_order,
            deferred_queue_owner: &self.deferred_queue_owner,
            clip_distance: &self.clip_distance,
            next_particle_order: &self.next_particle_order,
            wobble_ticks,
            battle_time_scale: battle_clock.then_some(&mut self.time_scale),
            #[cfg(test)]
            pending_sounds: &mut self.pending_sounds,
            load_sound: self.load_sound.as_deref(),
            pending_notifications: &mut self.pending_notifications,
            task_random_seed: shared_seed.unwrap_or(&mut self.task_random_seed),
            bias_random: self.bias_random.as_deref(),
        };
        (&mut self.active, &self.live_amf_stop_tags, out)
    }

    fn update_frame(
        &mut self,
        dt: f32,
        (cam_right, cam_up): (Vec3, Vec3),
        previous_camera: Option<EftCameraPose>,
        wobble_ticks: fn() -> u32,
        mut notify: Option<&mut EftNotifier<'_>>,
        mut bounded_pass: Option<&mut dyn FnMut(FieldEffectPass)>,
    ) {
        // The battle frame samples the scale before either EFT group starts its tasks.
        let battle_clock = bounded_pass.is_none();
        let dt = if battle_clock {
            dt * self.time_scale
        } else {
            dt
        };
        let shared_random = self.shared_random.clone();
        self.active_camera = self.pending_camera_restore.take();
        if bounded_pass.is_none() {
            for (order, root) in self.active.iter_mut().enumerate() {
                root.poll_order = order as u64;
            }
            self.next_poll_order = self.active.len() as u64;
        }
        let mut attached_ticks = Vec::new();
        let mut index = 0;
        let mut first_task = 0;
        while let Some(root) = self.active.get(index) {
            let order = root.poll_order;
            if let Some(run) = bounded_pass.as_deref_mut() {
                run(FieldEffectPass::RootTasksBefore(order));
            }
            let poll = {
                let mut shared_state = shared_random.as_ref().map(|rng| rng.state());
                let (active, _, mut out) = self.frame_outputs(
                    previous_camera,
                    wobble_ticks,
                    shared_state.as_deref_mut(),
                    battle_clock,
                );
                poll_attached_root(
                    &mut active[index],
                    dt,
                    &mut out,
                    first_task,
                    notify.is_some(),
                )
            };
            first_task = 0;
            match poll {
                RootTaskPoll::Skip => {
                    index += 1;
                    continue;
                }
                RootTaskPoll::Objects {
                    check_estimated_end,
                } => {
                    attached_ticks.push((order, check_estimated_end));
                    index += 1;
                    continue;
                }
                RootTaskPoll::Retire(owner) => {
                    if let Some(EftActionOwner::Cast(action, _)) = owner {
                        if let Some(notify) = notify.as_deref_mut() {
                            self.notify_during_frame(notify, EftNotification::PlayEnd(action));
                        } else {
                            self.pending_notifications
                                .push(EftNotification::PlayEnd(action));
                        }
                    }
                    if let Ok(index) = self
                        .active
                        .binary_search_by_key(&order, |inst| inst.poll_order)
                    {
                        let inst = self.active.remove(index);
                        self.release_instance(inst);
                    }
                }
                RootTaskPoll::Message(next_task, cue) => {
                    self.notify_during_frame(
                        notify
                            .as_deref_mut()
                            .expect("message yield needs a notifier"),
                        cue,
                    );
                    if let Ok(current) = self
                        .active
                        .binary_search_by_key(&order, |inst| inst.poll_order)
                    {
                        index = current;
                        first_task = next_task;
                        continue;
                    }
                }
            }
            // The callback can remove roots or append a new successor to the live scan.
            index = self.active.partition_point(|inst| inst.poll_order <= order);
        }
        if let Some(run) = bounded_pass.as_deref_mut() {
            run(FieldEffectPass::RootTasksBefore(u64::MAX));
        }

        // Expired detached roots return to the cache before wrapper tasks run.
        // A positive countdown still gets this frame's object update.
        for index in (0..self.active.len()).rev() {
            if self.active[index]
                .drain
                .as_ref()
                .is_some_and(|drain| drain.duration <= 0.0)
            {
                let inst = self.active.remove(index);
                self.release_instance(inst);
            }
        }
        if let Some(run) = bounded_pass.as_deref_mut() {
            run(FieldEffectPass::PollDetached);
        }

        let mut finished_indices = Vec::new();
        let mut object_ticks = Vec::new();
        let mut attached_ticks = attached_ticks.into_iter().peekable();
        let mut shared_state = shared_random.as_ref().map(|rng| rng.state());
        let camera_parent = self.camera_parent.clone();
        let (active, live_amf_stop_tags, mut out) = self.frame_outputs(
            previous_camera,
            wobble_ticks,
            shared_state.as_deref_mut(),
            battle_clock,
        );
        for (inst_idx, inst) in active.iter().enumerate() {
            if inst.drain.is_some() {
                object_ticks.push((inst_idx, false));
            } else {
                while attached_ticks
                    .peek()
                    .is_some_and(|(order, _)| *order < inst.poll_order)
                {
                    attached_ticks.next();
                }
                if let Some((_, check)) =
                    attached_ticks.next_if(|(order, _)| *order == inst.poll_order)
                {
                    object_ticks.push((inst_idx, check));
                }
            }
        }

        // The native wrapper pass advances child task groups before object updates.
        for &(inst_idx, _) in &object_ticks {
            let inst = &mut active[inst_idx];
            if let Some(drain) = inst.drain.as_mut() {
                drain.duration -= dt;
                update_instance_tasks(inst, dt, &mut out, None, None, None);
            }
            let frame = root_effect_frame(inst);
            if inst.objects.iter().any(|obj| obj.sub_instance.is_some()) {
                let group_model = first_deferred_clump_frame(&inst.objects).cloned();
                update_nested_groups(inst, dt, &mut out, &frame, group_model.as_ref());
            }
        }

        let mut camera_writes = Vec::new();
        for &(inst_idx, check_estimated_end) in &object_ticks {
            let inst = &mut active[inst_idx];
            if check_estimated_end
                && !inst.looping
                && inst.age >= inst.duration
                && !inst
                    .tag
                    .as_ref()
                    .is_some_and(|tag| live_amf_stop_tags.contains(tag))
                && !(inst.non_blocking
                    && (inst.duration <= 0.0
                        || inst.effect.tasks.iter().any(|task| {
                            matches!(task.kind, EftTaskKind::Track { looping: true, .. })
                        })))
                && tasks_allow_retirement(inst)
                && !has_draining_children(inst)
            {
                stop_instance_cameras(inst, out.active_camera);
                finished_indices.push(inst_idx);
                notify_play_end(out.pending_notifications, inst.action);
            } else {
                collect_instance_camera_writes(inst, None, &mut camera_writes);
            }
        }

        // The native camera list publishes before the camera-facing object updates.
        camera_writes.sort_unstable_by_key(|(order, _)| *order);
        for (_, write) in camera_writes {
            match write {
                EftCameraWrite::Pose(pose) => *out.active_camera = Some(pose),
                EftCameraWrite::Translate(offset) => {
                    if let Some(mut pose) = (*out.active_camera).or(out.previous_camera) {
                        pose.eye = Vec3::add(&pose.eye, &offset);
                        pose.look_at = Vec3::add(&pose.look_at, &offset);
                        *out.active_camera = Some(pose);
                    }
                }
            }
        }

        let frame_camera = (*out.active_camera)
            .map(|mut pose| {
                if pose.up.is_none() {
                    let mut frame = Transform::new();
                    frame.set_position(&pose.eye).look_at(&pose.look_at);
                    pose.up = Some(transform_particle_vector(frame.matrix(), Vec3::UP));
                }
                pose
            })
            .or(out.previous_camera);
        if let Some(pose) = frame_camera {
            camera_parent.set(effect_camera_parent_frame(pose));
        }
        let (cam_right, cam_up) = if out.active_camera.is_some()
            && let Some(pose) = frame_camera
        {
            let mut view = Transform::new();
            pose.apply_to_view(&mut view);
            (
                transform_particle_vector(view.matrix(), Vec3::EAST),
                transform_particle_vector(view.matrix(), Vec3::UP),
            )
        } else {
            (cam_right, cam_up)
        };

        drop(shared_state);
        let active = &mut self.active;

        // Native object updates visit the before-clump list before the normal
        // particle list, preserving registration order within each list.
        let mut particles = Vec::new();
        let mut ticks = object_ticks.iter().peekable();
        for (idx, inst) in active.iter_mut().enumerate() {
            if ticks.next_if(|(tick_idx, _)| *tick_idx == idx).is_some() {
                let frame = root_effect_frame(inst);
                collect_particle_updates(inst, &frame, &mut particles);
            }
        }
        particles
            .sort_by_key(|(object, spec, ..)| (!spec.render_before_clump, object.particle_order));
        if let Some(run) = bounded_pass {
            for (object, spec, frame, draining) in particles {
                // Bounded hosts only admit normal-list particles.
                if !spec.render_before_clump {
                    run(FieldEffectPass::ObjectsBefore(object.particle_order));
                }
                // Bounded emitters borrow the same CRT stream independently.
                let mut seed = shared_random.as_ref().map(|rng| rng.state());
                let seed = seed.as_deref_mut().unwrap_or(&mut self.task_random_seed);
                update_emitter(object, spec, &frame, dt, draining, seed);
            }
            run(FieldEffectPass::ObjectsBefore(u64::MAX));
        } else {
            let mut seed = shared_random.as_ref().map(|rng| rng.state());
            let seed = seed.as_deref_mut().unwrap_or(&mut self.task_random_seed);
            for (object, spec, frame, draining) in particles {
                update_emitter(object, spec, &frame, dt, draining, seed);
            }
        }

        for (inst_idx, _) in object_ticks {
            update_instance_objects(
                &mut active[inst_idx],
                dt,
                cam_right,
                cam_up,
                frame_camera,
                None,
            );
        }

        finished_indices.sort_unstable();
        let finished: Vec<_> = finished_indices
            .into_iter()
            .rev()
            .map(|idx| self.active.remove(idx))
            .collect();
        for inst in finished.into_iter().rev() {
            self.release_instance(inst);
        }

        {
            let mut seed = shared_random.as_ref().map(|rng| rng.state());
            let seed = seed.as_deref_mut().unwrap_or(&mut self.task_random_seed);
            for particle in &mut self.hef_particles {
                if particle.attachment.is_some() {
                    particle.refresh_pool();
                    particle.step(f64::from(dt), seed);
                }
            }
        }
        self.hef_particles.retain_mut(|particle| {
            if particle.attachment.is_none() {
                // Retirement never emits and therefore does not touch the CRT stream.
                particle.step(f64::from(dt), &mut self.task_random_seed);
                particle.remaining -= dt;
                if particle.remaining <= 0.0 {
                    particle.remove();
                    return false;
                }
            }
            let rt = &particle.runtime;
            if let Some(entity) = &rt.quad_entity {
                update_particle_quad_mesh(
                    entity,
                    &rt.particles,
                    rt.quad_capacity,
                    cam_right,
                    cam_up,
                    PointParticleFacing::from_emitter(
                        &particle.spec,
                        Transform::from_matrix(particle.frame).position(),
                        frame_camera,
                    ),
                    particle.spec.alpha_auto_gradual,
                    rt.particle_render_frame.as_ref(),
                );
            }
            true
        });

        self.active_trails.retain_mut(|trail| {
            if let Some(field) = &mut trail.field
                && let Some(remaining) = &mut field.retire_remaining
            {
                trail.history.age_samples(dt);
                *remaining -= dt;
                if *remaining <= 0. {
                    trail.scene.remove_entity(&trail.entity);
                    return false;
                }
            } else {
                let visibility_change =
                    trail
                        .visibility_revision
                        .as_mut()
                        .and_then(|(revision, last)| {
                            let revision = revision.get();
                            (std::mem::replace(last, revision) != revision).then_some(revision)
                        });
                // Field HEFs have their own manager registration, independent of model draw.
                let visible = trail.field.is_some()
                    || (trail.owner.visible() && trail.blade.weapon.visible());
                if visibility_change.is_some() || !visible {
                    trail.history.samples.clear();
                    trail.history.last_endpoints = None;
                }
                if let Some(sequence) = visibility_change
                    && let Some(rendering) = trail.entity.get_rendering_component()
                {
                    rendering.set_transparent_order(
                        0,
                        weapon_trail_draw_key(sequence, trail.pair_index),
                    );
                }
                if !visible {
                    trail.entity.set_visible(false);
                    return true;
                }
                let endpoints = trail
                    .blade
                    .endpoints
                    .each_ref()
                    .map(|socket| socket.world_transform().position());
                sample_weapon_trail(&mut trail.history, endpoints, trail.life, dt);
            }
            trail
                .history
                .grow_mesh(&trail.entity, &mut trail.capacity, false);
            let [r, g, b, a] = trail.color;
            update_strip_history_mesh(
                &trail.entity,
                &trail.history,
                trail.capacity,
                false,
                trail.life,
                u32::from_be_bytes([a, r, g, b]),
            );
            true
        });
    }

    pub(in crate::openpal4) fn prepare_effect_draws(&mut self, eye: Vec3) {
        let clip_distance = self.clip_distance.get();
        let mut draws = Vec::new();
        for instance in &mut self.active {
            let frame = root_effect_frame(instance);
            prepare_instance_draws(instance, &frame, eye, clip_distance, &mut draws);
        }
        if draws.is_empty() {
            return;
        }
        draws.sort_unstable_by_key(|draw| draw.order);
        let mut shared_seed = self.shared_random.as_ref().map(|random| random.state());
        let seed = shared_seed
            .as_deref_mut()
            .unwrap_or(&mut self.task_random_seed);
        for draw in draws {
            let object = draw.object;
            let visible =
                object.visible && effect_within_clip(draw.clip, draw.source, eye, clip_distance);
            if visible && thunder_refresh_due(object.thunder_timer) {
                rebuild_thunder_bolt_points(
                    &mut object.thunder_points,
                    seed,
                    draw.source,
                    draw.target,
                    eye,
                    draw.spec,
                    object.quad_capacity,
                );
            }
            update_thunder_quad_mesh(
                object.quad_entity.as_ref().unwrap(),
                visible,
                &object.thunder_points,
                object.quad_capacity,
                object.cur_color,
            );
        }
    }

    /// Collects all live particles and visible billboards, without camera clipping.
    fn notify_during_frame(&mut self, notify: &mut EftNotifier<'_>, cue: EftNotification) {
        notify(self, cue);
        if let Some(restore) = self.pending_camera_restore.take() {
            self.active_camera = Some(restore);
        }
    }

    pub fn collect_sprites(&self) -> Vec<EftParticleSprite> {
        self.collect_sprites_with_view(None)
    }

    pub(super) fn collect_overlay_sprites(&self, eye: Vec3) -> Vec<EftParticleSprite> {
        self.collect_sprites_with_view(Some((eye, self.clip_distance.get())))
    }

    fn collect_sprites_with_view(&self, view: Option<(Vec3, f32)>) -> Vec<EftParticleSprite> {
        let mut out = Vec::new();
        for inst in &self.active {
            collect_instance_sprites(inst, &root_effect_frame(inst), view, &mut out);
        }
        out
    }

    /// Returns true if `.eft` particles/billboards are rendered as 3D depth-tested quads.
    pub fn renders_3d_quads(&self) -> bool {
        self.active.iter().any(instance_renders_3d_quads)
    }

    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    /// Cast roots use action-level completion instead of blocking independently.
    pub fn has_blocking_effect(&self) -> bool {
        self.active.iter().any(|inst| {
            !inst.non_blocking && !matches!(inst.action, Some(EftActionOwner::Cast(..)))
        })
    }

    fn acquire_clump(
        &mut self,
        file_name: &str,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
        afterimage: bool,
    ) -> Option<(ComRc<IEntity>, String, usize)> {
        let key = file_name.trim().to_ascii_uppercase();
        if key.is_empty() {
            return None;
        }
        let pools = if afterimage {
            &mut self.rump_clump_pool
        } else {
            &mut self.clump_pool
        };
        let pool = pools.entry(key.clone()).or_default();
        if let Some((idx, (entity, in_use))) =
            pool.iter_mut().enumerate().find(|(_, (_, used))| !*used)
        {
            *in_use = true;
            if afterimage {
                scene.inner::<CoreScene>().track_deferred_frame(entity);
            }
            return Some((entity.clone(), key, idx));
        }
        let entity = loader.load_effect_clump_rel(file_name)?;
        if afterimage {
            scene.inner::<CoreScene>().track_deferred_frame(&entity);
        }
        entity.set_visible(false);
        // Register model draws even if the scene defers adding the entity.
        entity.load();
        scene.add_entity(entity.clone());
        let idx = pool.len();
        pool.push((entity.clone(), true));
        Some((entity, key, idx))
    }

    fn release_instance(&mut self, mut inst: ActiveEftInstance) {
        stop_instance_cameras(&mut inst, &mut self.pending_camera_restore);
        // The native name cache retains the whole object tree, including nested emitters.
        if let Some((cache, key)) = inst.cached_root.take() {
            let mut root = ReleasedEffectRoot::default();
            visit_reusable_objects(&mut inst, &mut |obj, kind| {
                let saved = match kind {
                    ReusableObject::Clump => ReleasedEffectObject::ClumpColor(
                        obj.cur_color.map(|channel| (channel * 255.0).round() as u8),
                    ),
                    ReusableObject::Particle => {
                        let mut emission = std::mem::take(&mut obj.particle_emission);
                        emission.reset();
                        ReleasedEffectObject::Particle(emission)
                    }
                    ReusableObject::StraightAtlas => {
                        ReleasedEffectObject::StraightAtlasElapsed(obj.sequence.elapsed)
                    }
                    ReusableObject::Thunder => ReleasedEffectObject::Thunder {
                        elapsed: obj.thunder_timer,
                        rows: std::mem::take(&mut obj.thunder_points),
                    },
                };
                root.objects.push(saved);
            });
            cache.borrow_mut().release_root(key, root);
        }
        self.release_objects(inst.objects);
    }

    fn release_objects(&mut self, objects: Vec<EftObjectRuntime>) {
        for obj in objects {
            for copy in obj.rump.clumps {
                copy.entity.set_visible(false);
                update_clump_draw_order(&copy.entity, None);
                copy.color.set_color(None);
                if let Some(slot) = self
                    .rump_clump_pool
                    .get_mut(&copy.key)
                    .and_then(|p| p.get_mut(copy.slot))
                {
                    slot.1 = false;
                }
            }
            if let Some(model) = obj.clump_color {
                model.set_color(None);
            }
            if let Some(sub) = obj.sub_instance {
                self.release_instance(*sub);
            }
            if let Some(ent) = obj.entity {
                ent.set_visible(false);
                update_clump_draw_order(&ent, None);
            }
            if let Some(qent) = obj.quad_entity {
                if let Some((scene, _)) = &self.transient_quads {
                    scene.remove_entities_by_name(&qent.name());
                } else {
                    qent.set_visible(false);
                }
            }
            if let Some((key, idx)) = obj.clump_slot {
                if let Some(slot) = self.clump_pool.get_mut(&key).and_then(|p| p.get_mut(idx)) {
                    slot.1 = false;
                }
            }
        }
    }
}

enum ReusableObject {
    Clump,
    Particle,
    StraightAtlas,
    Thunder,
}

fn visit_reusable_objects(
    inst: &mut ActiveEftInstance,
    visit: &mut impl FnMut(&mut EftObjectRuntime, ReusableObject),
) {
    for (def, obj) in inst.effect.objects.iter().zip(&mut inst.objects) {
        match &def.kind {
            EftObjectKind::Clump(clump) if !clump.dummy => visit(obj, ReusableObject::Clump),
            EftObjectKind::Particle(_) => visit(obj, ReusableObject::Particle),
            EftObjectKind::Strip(strip) if strip.straight_atlas.is_some() => {
                visit(obj, ReusableObject::StraightAtlas);
            }
            EftObjectKind::Thunder(_) => visit(obj, ReusableObject::Thunder),
            _ => {}
        }
        if let Some(sub) = obj.sub_instance.as_deref_mut() {
            visit_reusable_objects(sub, visit);
        }
    }
}

fn restore_released_objects(inst: &mut ActiveEftInstance, root: ReleasedEffectRoot, key: &str) {
    if root.objects.is_empty() {
        return;
    }
    let mut objects = root.objects.iter();
    let mut compatible = true;
    visit_reusable_objects(inst, &mut |_, kind| {
        compatible &= matches!(
            (kind, objects.next()),
            (
                ReusableObject::Clump,
                Some(ReleasedEffectObject::ClumpColor(_))
            ) | (
                ReusableObject::Particle,
                Some(ReleasedEffectObject::Particle(_))
            ) | (
                ReusableObject::StraightAtlas,
                Some(ReleasedEffectObject::StraightAtlasElapsed(_))
            ) | (
                ReusableObject::Thunder,
                Some(ReleasedEffectObject::Thunder { .. })
            )
        );
    });
    if !compatible || objects.next().is_some() {
        log::warn!("EFT {key}: cached objects do not match the loaded effect");
        return;
    }

    let mut objects = root.objects.into_iter();
    visit_reusable_objects(inst, &mut |obj, _| match objects
        .next()
        .expect("cached object shape was checked")
    {
        ReleasedEffectObject::ClumpColor(color) => obj.cur_color = rgba_u8_to_f32(color),
        ReleasedEffectObject::Particle(emission) => {
            obj.emit_accum = emission.next_gap();
            obj.particle_emission = emission;
        }
        ReleasedEffectObject::StraightAtlasElapsed(elapsed) => obj.sequence.elapsed = elapsed,
        ReleasedEffectObject::Thunder { elapsed, rows } => {
            obj.thunder_timer = elapsed;
            obj.thunder_points = rows;
        }
    });
}

fn stop_camera(obj: &mut EftObjectRuntime, view: &mut Option<EftCameraPose>) {
    obj.camera_active = false;
    if let Some(saved) = obj.camera.saved_view.take() {
        *view = Some(saved);
    }
}

fn stop_instance_cameras(inst: &mut ActiveEftInstance, view: &mut Option<EftCameraPose>) {
    for obj in &mut inst.objects {
        if let Some(sub) = obj.sub_instance.as_deref_mut() {
            stop_instance_cameras(sub, view);
        }
        stop_camera(obj, view);
    }
}

fn hide_instance(inst: &mut ActiveEftInstance) {
    for (def, obj) in inst.effect.objects.iter().zip(&mut inst.objects) {
        obj.visible = false;
        obj.camera_active = false;
        obj.camera = EftCameraRuntime::default();
        obj.sub_playing = false;
        obj.sound = None;
        obj.particles.clear();
        stop_rump_trail(&def.kind, obj);
        obj.trail.samples.clear();
        obj.trail.last_endpoints = None;
        obj.trail.cadence_elapsed = 0.0;
        if let Some(ref ent) = obj.entity {
            ent.set_visible(false);
            update_clump_draw_order(ent, None);
        }
        if let Some(ref qent) = obj.quad_entity {
            qent.set_visible(false);
        }
        if let Some(ref mut sub) = obj.sub_instance {
            hide_instance(sub);
        }
    }
}

fn publish_clump_color(obj: &mut EftObjectRuntime, label: &str, color: [f32; 4]) {
    if obj
        .clump_color
        .as_ref()
        .is_some_and(|model| !model.set_color(Some(color.map(|c| (c * 255.0).round() as u8))))
    {
        log::warn!("EFT clump '{label}' lost material color support");
        if let Some(model) = obj.clump_color.take() {
            model.set_color(None);
        }
    }
}

fn bind_gob_frame(inst: &mut ActiveEftInstance, owner: &ComRc<IEntity>, scene: &ComRc<IScene>) {
    inst.root_orientation = Some(EftRootOrientation::GobFrame(owner.clone()));
    let mut models = Vec::new();
    collect_deferred_clump_frames(&inst.objects, &mut models);
    scene
        .inner::<CoreScene>()
        .track_deferred_frame_under(owner, models.into_iter());
}

fn has_nested_clump(objects: &[EftObjectRuntime]) -> bool {
    objects.iter().any(|obj| {
        obj.sub_instance.as_deref().is_some_and(|sub| {
            sub.objects.iter().any(|child| child.entity.is_some()) || has_nested_clump(&sub.objects)
        })
    })
}

fn collect_deferred_clump_frames<'a>(
    objects: &'a [EftObjectRuntime],
    models: &mut Vec<&'a ComRc<IEntity>>,
) {
    for object in objects {
        models.extend(object.entity.as_ref());
        if let Some(sub) = object.sub_instance.as_deref() {
            collect_deferred_clump_frames(&sub.objects, models);
        }
    }
}

fn first_deferred_clump_frame(objects: &[EftObjectRuntime]) -> Option<&ComRc<IEntity>> {
    objects.iter().find_map(|object| {
        object.entity.as_ref().or_else(|| {
            object
                .sub_instance
                .as_deref()
                .and_then(|sub| first_deferred_clump_frame(&sub.objects))
        })
    })
}

fn write_root_anchor(inst: &mut ActiveEftInstance, position: Vec3) {
    inst.anchor_pos = position;
    mark_clump_frame(first_deferred_clump_frame(&inst.objects));
}

fn restart_embedded_instance(child: &mut ActiveEftInstance, parent_distance_clip: f32) {
    if child.effect.distance_clip != parent_distance_clip {
        Rc::make_mut(&mut child.effect).distance_clip = parent_distance_clip;
    }
    restart_instance(child);
}

fn restart_instance(inst: &mut ActiveEftInstance) {
    hide_instance(inst);
    inst.age = 0.0;
    inst.particle_preroll_pending = true;
    inst.drain = None;
    inst.nested_objects_pending = false;
    for clock in &mut inst.task_clocks {
        clock.reset_progress();
    }
    for (def, obj) in inst.effect.objects.iter().zip(&mut inst.objects) {
        obj.cur_pos = obj.base_pos;
        obj.cur_rot = obj.base_rot;
        obj.cur_scale = obj.base_scale;
        obj.clump_retained_scale = None;
        obj.clump_frame_written = false;
        if matches!(&def.kind, EftObjectKind::Clump(_)) {
            if let Some(animation) = &mut obj.clump_animation {
                animation.rewind();
            }
            mark_clump_frame(obj.entity.as_ref());
            // Reset writes the backing material, not the clump color getter's cache.
            publish_clump_color(obj, &def.label, obj.base_color);
        } else {
            obj.cur_color = obj.base_color;
        }
        obj.particle_color = EftParticleColorControl::default();
        obj.particle_emission.reset();
        obj.cam_cur_pos = obj.cam_base_pos;
        obj.cam_cur_look_at = obj.cam_base_look_at;
        obj.emit_accum = match &def.kind {
            EftObjectKind::Particle(_) => obj.particle_emission.next_gap(),
            _ => 0.0,
        };
        obj.sequence.cell = None;
        // The straight-strip reset rewinds the atlas, not its partial frame time.
        if !matches!(&def.kind, EftObjectKind::Strip(s) if s.straight_atlas.is_some()) {
            obj.sequence.elapsed = 0.0;
        }
        if let Some(sub) = obj.sub_instance.as_deref_mut() {
            sub.parent_drain_latched = false;
            restart_embedded_instance(sub, inst.effect.distance_clip);
        }
    }
}

fn prepare_playback(
    inst: &mut ActiveEftInstance,
    seed: &mut u32,
    bias_random: Option<&crate::openpal4::random::EftBiasRandom>,
) {
    inst.prepared = true;
    inst.camera_allowed = sample_camera_permission(inst.effect.camera_start, seed);
    for sub in inst
        .objects
        .iter_mut()
        .filter_map(|obj| obj.sub_instance.as_deref_mut())
    {
        prepare_playback(sub, seed, bias_random);
    }
    if let Some(random) = bias_random {
        sample_position_targets(&inst.effect, &mut inst.task_clocks, random);
    }
    prepare_rump_clumps(&inst.effect, &inst.objects);
}

fn prepare_bound_rump_clumps(effect: &EftEffect, objects: &[EftObjectRuntime]) {
    for sub in objects.iter().filter_map(|obj| obj.sub_instance.as_deref()) {
        prepare_bound_rump_clumps(&sub.effect, &sub.objects);
    }
    prepare_rump_clumps(effect, objects);
}

fn prepare_rump_clumps(effect: &EftEffect, objects: &[EftObjectRuntime]) {
    // The Rump task constructs its detached copies while binding, not at Show.
    for task in &effect.tasks {
        let EftTaskKind::RumpShadow { max_count, .. } = task.kind else {
            continue;
        };
        let Some(object) = objects.get(task.object_index) else {
            continue;
        };
        if object.rump.clumps.is_empty() {
            continue;
        }
        let frame = clump_model_matrix(object.base_pos, object.base_rot, object.base_scale);
        for copy in object.rump.clumps.iter().take(max_count) {
            copy.entity.inner::<CoreEntity>().renew_deferred_frame();
            copy.prepare(frame, object.base_color);
        }
    }
}

fn sample_position_targets(
    effect: &EftEffect,
    clocks: &mut [EftTaskClock],
    random: &crate::openpal4::random::EftBiasRandom,
) {
    for (task, clock) in effect.tasks.iter().zip(clocks) {
        if let EftTaskKind::Position {
            target,
            modifiers,
            is_absolute_target,
            ..
        } = &task.kind
        {
            clock.position_target = is_absolute_target.then(|| {
                std::array::from_fn(|i| random.offset(target[i], modifiers.position_bias[i]))
            });
            // The native reader always draws for fixed rotation, even with facing disabled.
            let rotation = std::array::from_fn(|i| {
                random.offset(modifiers.fixed_rotation[i], modifiers.rotation_bias[i])
            });
            clock.position_fixed_rotation = modifiers.face_target.then_some(rotation);
        }
    }
}

pub(crate) fn fade_eft_alpha_byte(alpha: u8, rate: f32, delta: f32) -> u8 {
    (f32::from(alpha) - rate * delta) as u8
}

fn uses_byte_fade(kind: &EftObjectKind) -> bool {
    matches!(
        kind,
        EftObjectKind::Billboard(_)
            | EftObjectKind::Clump(_)
            | EftObjectKind::Cylinder(_)
            | EftObjectKind::SequenceAnim(_)
            | EftObjectKind::Strip(_)
            | EftObjectKind::Thunder(_)
    )
}

fn begin_instance_drain(inst: &mut ActiveEftInstance) -> f32 {
    // Native 0x629b60 destroys task playback, then drains every loaded object.
    if !inst.prepared || inst.drain.is_some() {
        return 0.0;
    }
    let detached_frame = (inst.attachment_socket.is_some()
        || matches!(
            inst.root_orientation,
            Some(
                EftRootOrientation::Camera(_)
                    | EftRootOrientation::GobFrame(_)
                    | EftRootOrientation::ActorHook { .. }
            )
        ))
    .then(|| root_effect_frame(inst));
    inst.attachment_socket = None;
    let detaching_gob = matches!(inst.root_orientation, Some(EftRootOrientation::GobFrame(_)));
    if matches!(
        inst.root_orientation,
        Some(
            EftRootOrientation::GobFrame(_)
                | EftRootOrientation::BoundPosition(_)
                | EftRootOrientation::ActorHook { .. }
        )
    ) {
        inst.root_orientation = None;
    }
    if detaching_gob {
        let mut models = Vec::new();
        collect_deferred_clump_frames(&inst.objects, &mut models);
        detach_deferred_frame_group(models.into_iter());
    }
    let mut duration = 0.0_f32;
    let mut alpha_rates = Vec::with_capacity(inst.objects.len());
    for (def, obj) in inst.effect.objects.iter().zip(&mut inst.objects) {
        obj.sound = None;
        let tail = match &def.kind {
            EftObjectKind::SubEffect(_) => obj.sub_instance.as_deref_mut().map_or(0.0, |sub| {
                sub.parent_drain_latched = true;
                begin_instance_drain(sub)
            }),
            EftObjectKind::Particle(p) => (p.prt_life + p.prt_life_bias).max(0.0),
            EftObjectKind::DynamicStrip(s) => s.life,
            _ => EFT_OBJECT_FADE_DURATION,
        };
        duration = duration.max(tail);
        stop_rump_trail(&def.kind, obj);
        if matches!(def.kind, EftObjectKind::Strip(_)) {
            obj.particles.clear();
        }
        let alpha = if uses_byte_fade(&def.kind) {
            (obj.cur_color[3] * 255.0).round()
        } else {
            obj.cur_color[3]
        };
        alpha_rates.push(alpha / EFT_OBJECT_FADE_DURATION);
        obj.camera_active = false;
    }
    inst.drain = Some(EftDrain {
        elapsed: 0.0,
        duration,
        alpha_rates,
        detached_frame,
    });
    duration
}

fn task_runs_until_stopped(task: &fileformats::pal4::eft::EftTask) -> bool {
    task.expect_time < 0.0 && !matches!(task.kind, EftTaskKind::StopEffect { smooth: true })
        || matches!(
            task.kind,
            EftTaskKind::Position { rollback: true, .. }
                | EftTaskKind::Rotate { rollback: true, .. }
                | EftTaskKind::Scale { rollback: true, .. }
                | EftTaskKind::ChangeColor { rollback: true, .. }
        )
}

fn tasks_allow_retirement(inst: &ActiveEftInstance) -> bool {
    // Keep the host's lifetime fallback for indefinite effects whose native
    // combat owner has not been implemented.
    inst.task_clocks
        .iter()
        .all(|clock| clock.finished_at.is_some())
        || inst.effect.tasks.iter().any(task_runs_until_stopped)
}

fn has_finite_task_group(inst: &ActiveEftInstance) -> bool {
    !inst.task_clocks.is_empty() && !inst.effect.tasks.iter().any(task_runs_until_stopped)
}

fn task_group_finished(inst: &ActiveEftInstance) -> bool {
    // Native TaskGroup::Update leaves the completion flag clear on an empty list.
    !inst.task_clocks.is_empty()
        && inst
            .task_clocks
            .iter()
            .all(|clock| clock.finished_at.is_some())
}

fn complete_task_group(inst: &mut ActiveEftInstance, camera: &mut Option<EftCameraPose>) {
    stop_instance_cameras(inst, camera);
    hide_instance(inst);
    inst.prepared = false;
}

fn has_draining_children(inst: &ActiveEftInstance) -> bool {
    inst.objects.iter().any(|obj| {
        obj.sub_playing
            && obj
                .sub_instance
                .as_deref()
                .is_some_and(|sub| sub.drain.is_some() || has_draining_children(sub))
    })
}

fn instance_has_visible_geometry(inst: &ActiveEftInstance) -> bool {
    inst.objects.iter().any(|o| {
        ((o.visible || o.rump.samples.iter().any(|sample| sample.argb >> 24 != 0))
            && (o.entity.is_some() || o.quad_entity.is_some()))
            || (o.sub_playing
                && o.sub_instance
                    .as_deref()
                    .is_some_and(instance_has_visible_geometry))
    })
}

fn instance_renders_3d_quads(inst: &ActiveEftInstance) -> bool {
    inst.objects.iter().any(|o| {
        o.quad_entity.is_some()
            || o.sub_instance
                .as_deref()
                .is_some_and(instance_renders_3d_quads)
    })
}

fn collect_instance_sprites(
    inst: &ActiveEftInstance,
    parent: &Mat44,
    view: Option<(Vec3, f32)>,
    out: &mut Vec<EftParticleSprite>,
) {
    for (obj_rt, def) in inst.objects.iter().zip(&inst.effect.objects) {
        let world_pos = transform_particle_point(parent, obj_rt.cur_pos);
        let in_view = || {
            view.is_none_or(|(eye, distance)| {
                effect_within_clip(inst.effect.distance_clip > 0.0, world_pos, eye, distance)
            })
        };
        let particles_visible =
            !matches!(&def.kind, EftObjectKind::Particle(_)) || (obj_rt.visible && in_view());
        for p in obj_rt.particles.iter().filter(|_| particles_visible) {
            out.push(EftParticleSprite {
                world_pos: particle_world_position(p, obj_rt.particle_render_frame.as_ref()),
                size: particle_size(p),
                rgba: particle_rgba(
                    p,
                    matches!(&def.kind, EftObjectKind::Particle(spec) if spec.alpha_auto_gradual),
                ),
                additive: p.additive,
            });
        }
        if let EftObjectKind::Billboard(b) = &def.kind {
            if obj_rt.visible && in_view() {
                let eff_sx =
                    obj_rt.cur_scale.x.abs() * transform_particle_vector(parent, Vec3::EAST).norm();
                let eff_sy =
                    obj_rt.cur_scale.y.abs() * transform_particle_vector(parent, Vec3::UP).norm();
                let sz = (b.width * eff_sx).max(b.height * eff_sy).clamp(6.0, 120.0);
                out.push(EftParticleSprite {
                    world_pos,
                    size: [sz; 2],
                    rgba: obj_rt.cur_color,
                    additive: b.alpha_blend,
                });
            }
        }
        if obj_rt.sub_playing {
            if let Some(ref sub) = obj_rt.sub_instance {
                let local =
                    particle_emitter_matrix(obj_rt.cur_pos, obj_rt.cur_rot, obj_rt.cur_scale);
                collect_instance_sprites(sub, &Mat44::multiplied(parent, &local), view, out);
            }
        }
    }
}

fn has_persistent_position(kind: &EftObjectKind) -> bool {
    matches!(
        kind,
        EftObjectKind::SubEffect(_)
            | EftObjectKind::Billboard(_)
            | EftObjectKind::Particle(_)
            | EftObjectKind::Clump(_)
            | EftObjectKind::Cylinder(_)
            | EftObjectKind::SequenceAnim(_)
            | EftObjectKind::Strip(_)
            | EftObjectKind::DynamicStrip(_)
            | EftObjectKind::Thunder(_)
            | EftObjectKind::Sound3D(_)
    )
}

fn rebuilds_procedural_eft_frame(kind: &EftObjectKind) -> bool {
    match kind {
        EftObjectKind::SubEffect(_) | EftObjectKind::Cylinder(_) | EftObjectKind::Particle(_) => {
            true
        }
        EftObjectKind::DynamicStrip(spec) => dynamic_strip_has_dimensions(spec),
        EftObjectKind::Strip(spec) => spec.straight_creator && !spec.cylinder_creator,
        _ => false,
    }
}

fn root_effect_frame(inst: &ActiveEftInstance) -> Mat44 {
    if let Some(frame) = inst.drain.as_ref().and_then(|drain| drain.detached_frame) {
        return frame;
    }
    if let Some((socket, offset)) = &inst.attachment_socket {
        let frame = socket
            .as_ref()
            .map_or_else(Transform::new, |socket| socket.world_transform());
        return place_socket_effect_frame(frame, offset, &inst.parent_scale);
    }
    let mut frame = match &inst.root_orientation {
        Some(EftRootOrientation::Fixed(basis)) => Transform::from_matrix(*basis),
        Some(EftRootOrientation::Camera(parent)) => {
            return *Transform::from_matrix(parent.get())
                .translate_local(&inst.anchor_pos)
                .scale_local(&inst.parent_scale)
                .matrix();
        }
        Some(EftRootOrientation::GobFrame(owner)) => return gob_effect_frame(owner),
        Some(EftRootOrientation::ActorHook { hook, bottom }) => {
            if *bottom {
                return place_socket_effect_frame(
                    hook.world_transform(),
                    &GOB_EFFECT_LOCAL_OFFSET,
                    &inst.parent_scale,
                );
            }
            return *hook
                .world_transform()
                .translate_local(&GOB_EFFECT_LOCAL_OFFSET)
                .matrix();
        }
        Some(EftRootOrientation::BoundPosition(_)) | None => {
            let mut frame = Transform::new();
            frame.rotate_axis_angle_local(&Vec3::UP, inst.yaw_rad);
            frame
        }
    };
    frame
        .set_position(&inst.anchor_pos)
        .scale_local(&inst.parent_scale);
    *frame.matrix()
}

fn effect_camera_parent_frame(pose: EftCameraPose) -> Mat44 {
    let forward = Vec3::normalized(&Vec3::sub(&pose.look_at, &pose.eye));
    let right = Vec3::normalized(&Vec3::cross(&pose.up.unwrap_or(Vec3::UP), &forward));
    let up = Vec3::cross(&forward, &right);
    let mut frame = Mat44::new_identity();
    for (column, axis) in [right, up, forward, pose.eye].into_iter().enumerate() {
        frame[0][column] = axis.x;
        frame[1][column] = axis.y;
        frame[2][column] = axis.z;
    }
    frame
}

fn place_socket_effect_frame(mut frame: Transform, offset: &Vec3, scale: &Vec3) -> Mat44 {
    frame
        .translate_local(offset)
        .rotate_axis_angle_local(&Vec3::EAST, std::f32::consts::FRAC_PI_2)
        .scale_local(scale);
    *frame.matrix()
}

fn preroll_particles(inst: &mut ActiveEftInstance, world_frame: &Mat44, random_seed: &mut u32) {
    if !std::mem::take(&mut inst.particle_preroll_pending) || inst.drain.is_some() {
        return;
    }
    for (def, rt) in inst.effect.objects.iter().zip(&mut inst.objects) {
        if let EftObjectKind::Particle(spec) = &def.kind
            && spec.pre_render_time > 0.0
        {
            let local = particle_emitter_matrix(rt.cur_pos, rt.cur_rot, rt.cur_scale);
            let frame = Mat44::multiplied(world_frame, &local);
            let step = f64::from(spec.pre_render_time * 0.002_f32);
            rt.emit_accum = rt.particle_emission.next_gap();
            for _ in 0..500 {
                step_emitter(rt, spec, &frame, step, false, random_seed);
            }
        }
    }
}

fn poll_attached_root(
    inst: &mut ActiveEftInstance,
    dt: f32,
    out: &mut EftUpdateOutputs<'_>,
    first_task: usize,
    yield_messages: bool,
) -> RootTaskPoll {
    if inst.drain.is_some() {
        return RootTaskPoll::Skip;
    }
    // The immediate group poll releases zero and skips task updates below -1.
    if let Some(repeats) = inst.script_repeats {
        if repeats == 0 {
            return RootTaskPoll::Retire(inst.action);
        }
        if repeats < -1 {
            return RootTaskPoll::Objects {
                check_estimated_end: false,
            };
        }
    }
    // An empty prepared group never reports completion. Only authored
    // indefinite tasks are candidates for the estimated combat fallback.
    let use_task_completion =
        inst.script_repeats.is_some() || inst.task_clocks.is_empty() || has_finite_task_group(inst);
    if use_task_completion && first_task == 0 {
        if !inst.prepared {
            let replay = match inst.script_repeats.as_mut() {
                Some(repeats @ 1..) => {
                    *repeats -= 1;
                    *repeats > 0
                }
                Some(repeats) => *repeats == -1,
                None => inst.looping,
            };
            if !replay {
                return RootTaskPoll::Retire(inst.action);
            }
            restart_instance(inst);
            register_instance_sources(inst, out.next_draw_order, out.next_particle_order);
            prepare_playback(inst, out.task_random_seed, out.bias_random);
            let frame = root_effect_frame(inst);
            preroll_particles(inst, &frame, out.task_random_seed);
            return RootTaskPoll::Skip;
        }
        if task_group_finished(inst) {
            complete_task_group(inst, out.active_camera);
            return RootTaskPoll::Skip;
        }
    }
    match update_instance_tasks(
        inst,
        dt,
        out,
        None,
        None,
        yield_messages.then_some(first_task),
    ) {
        Some((next_task, cue)) => RootTaskPoll::Message(next_task, cue),
        None => {
            // The position-only binding publishes after the root's task pass.
            if let Some(EftRootOrientation::BoundPosition(owner)) = &inst.root_orientation {
                let position = owner.world_transform().position();
                write_root_anchor(inst, position);
            }
            RootTaskPoll::Objects {
                check_estimated_end: !use_task_completion,
            }
        }
    }
}

fn update_nested_groups(
    inst: &mut ActiveEftInstance,
    dt: f32,
    out: &mut EftUpdateOutputs<'_>,
    parent_frame: &Mat44,
    group_model: Option<&ComRc<IEntity>>,
) {
    for (def, obj) in inst.effect.objects.iter().zip(&mut inst.objects) {
        if !matches!(&def.kind, EftObjectKind::SubEffect(_)) {
            continue;
        }
        let Some(child) = obj.sub_instance.as_deref_mut() else {
            continue;
        };
        child.nested_objects_pending = false;
        if !obj.sub_playing {
            stop_instance_cameras(child, out.active_camera);
            hide_instance(child);
            continue;
        }
        let local = particle_emitter_matrix(
            obj.cur_pos,
            obj.cur_rot,
            obj.clump_retained_scale.unwrap_or(obj.cur_scale),
        );
        let world = Mat44::multiplied(parent_frame, &local);
        child.anchor_pos = transform_particle_point(&world, Vec3::new_zeros());
        child.target_pos = inst.target_pos;
        child.looping = obj.sub_looping;
        if child.parent_drain_latched && child.drain.is_none() {
            continue;
        }
        if !child.prepared {
            if child.looping {
                restart_embedded_instance(child, inst.effect.distance_clip);
                register_instance_sources(child, out.next_draw_order, out.next_particle_order);
                prepare_playback(child, out.task_random_seed, out.bias_random);
                mark_clump_frame(group_model);
                child.camera_allowed = inst.camera_allowed;
                preroll_particles(child, &world, out.task_random_seed);
            } else {
                obj.sub_playing = false;
            }
            continue;
        }
        if has_finite_task_group(child) && child.drain.is_none() && task_group_finished(child) {
            complete_task_group(child, out.active_camera);
            continue;
        }
        update_instance_tasks(child, dt, out, Some((&local, &world)), group_model, None);
        child.nested_objects_pending = true;
        update_nested_groups(child, dt, out, &world, group_model);
    }
}

fn begin_instance_task_tick(
    inst: &mut ActiveEftInstance,
    dt: f32,
    out: &mut EftUpdateOutputs<'_>,
    modeling_frame: Option<&Mat44>,
    world_frame: &Mat44,
) {
    inst.age += dt;
    if let Some(drain) = inst.drain.as_mut() {
        drain.elapsed += dt;
    }

    // Native setup prerolls initialized emitters before the first task-group tick.
    preroll_particles(inst, world_frame, out.task_random_seed);

    // Reset legacy interpolated channels before applying active tasks, and age
    // any existing `RumpShahdowTask` afterimages on non-Particle objects before
    // this frame spawns new ones.
    for (obj_idx, obj) in inst.objects.iter_mut().enumerate() {
        if let Some(drain) = inst.drain.as_ref() {
            let kind = &inst.effect.objects[obj_idx].kind;
            if uses_byte_fade(kind) {
                if obj.visible
                    && !matches!(kind, EftObjectKind::SequenceAnim(spec) if obj.sequence.sequence_anim_period(spec.fps).is_none())
                    && !matches!(kind, EftObjectKind::Thunder(_) if obj.quad_capacity == 0)
                {
                    let alpha = (obj.cur_color[3] * 255.0).round() as u8;
                    obj.cur_color[3] =
                        f32::from(fade_eft_alpha_byte(alpha, drain.alpha_rates[obj_idx], dt))
                            / 255.0;
                    publish_clump_color(obj, &inst.effect.objects[obj_idx].label, obj.cur_color);
                }
            } else if !matches!(
                kind,
                EftObjectKind::Particle(_)
                    | EftObjectKind::DynamicStrip(_)
                    | EftObjectKind::SubEffect(_)
            ) {
                obj.cur_color[3] = ((obj.cur_color[3] - drain.alpha_rates[obj_idx] * dt) * 255.0)
                    .max(0.0)
                    .trunc()
                    / 255.0;
            }
        } else {
            if !has_persistent_position(&inst.effect.objects[obj_idx].kind) {
                obj.cur_pos = obj.base_pos;
            }
            obj.cam_cur_look_at = obj.cam_base_look_at;
            if let EftObjectKind::Camera(camera) = &inst.effect.objects[obj_idx].kind {
                if camera.inherit_current {
                    obj.cam_cur_pos = Vec3::new(0.0, 1.0, 1.0);
                } else if camera.target_mode > 0 {
                    let reference = inst
                        .effect
                        .targets
                        .iter()
                        .find(|t| t.name == camera.target_name);
                    let reference =
                        reference.map_or(Vec3::new(0.0, 0.0, 0.0), |t| vec3_from(t.position));
                    let live = if camera.target_name == b"T1" {
                        inst.bound_t1
                            .as_ref()
                            .map_or(reference, |entity| entity.transform().borrow().position())
                    } else {
                        reference
                    };
                    obj.cam_cur_look_at = camera_target_in_parent(
                        obj.cam_base_look_at,
                        reference,
                        live,
                        world_frame,
                        modeling_frame,
                    );
                }
            }
        }
        if !matches!(
            inst.effect.objects[obj_idx].kind,
            EftObjectKind::Particle(_)
        ) && !obj.particles.is_empty()
        {
            for p in &mut obj.particles {
                p.age += dt;
            }
            obj.particles.retain(|p| p.age < p.life);
        }
    }
}

fn update_instance_tasks(
    inst: &mut ActiveEftInstance,
    dt: f32,
    out: &mut EftUpdateOutputs<'_>,
    parent_frame: Option<(&Mat44, &Mat44)>,
    ancestor_model: Option<&ComRc<IEntity>>,
    message_cursor: Option<usize>,
) -> Option<(usize, EftNotification)> {
    let first_task = message_cursor.unwrap_or(0);
    let world_frame = parent_frame.map_or_else(|| root_effect_frame(inst), |(_, world)| *world);
    let root_model = if parent_frame.is_none()
        && inst
            .effect
            .objects
            .iter()
            .any(|obj| rebuilds_procedural_eft_frame(&obj.kind))
    {
        first_deferred_clump_frame(&inst.objects).cloned()
    } else {
        None
    };
    let group_model = root_model.as_ref().or(ancestor_model);
    // Not all writes to nested Clumps or external Camera/ActorHook/socket ancestors are tracked yet.
    let deferred_owner = (parent_frame.is_none()
        && !has_nested_clump(&inst.objects)
        && !matches!(inst.attachment_socket, Some((Some(_), _)))
        && !matches!(
            inst.root_orientation,
            Some(EftRootOrientation::Camera(_) | EftRootOrientation::ActorHook { .. })
        ))
    .then_some(out.deferred_queue_owner);
    // GOB Clumps use the field distance wrapper even when procedural clipping is disabled.
    let clump_clip_distance = matches!(
        inst.root_orientation,
        Some(EftRootOrientation::GobFrame(_) | EftRootOrientation::BoundPosition(_))
    )
    .then_some(out.clip_distance);
    let socket_modeling = match &inst.attachment_socket {
        Some((Some(_), offset)) if parent_frame.is_none() => Some(place_socket_effect_frame(
            Transform::new(),
            offset,
            &inst.parent_scale,
        )),
        _ if parent_frame.is_none()
            && matches!(
                inst.root_orientation,
                Some(EftRootOrientation::GobFrame(_) | EftRootOrientation::ActorHook { .. })
            ) =>
        {
            Some(*Transform::new().set_position(&inst.anchor_pos).matrix())
        }
        _ => None,
    };
    if first_task == 0 {
        begin_instance_task_tick(
            inst,
            dt,
            out,
            parent_frame
                .map(|(local, _)| local)
                .or(socket_modeling.as_ref()),
            &world_frame,
        );
    }
    if inst.drain.is_some() {
        return None;
    }
    let t = inst.age;
    // An embedded Effect has its own identity modeling frame below the wrapper.
    let track_modeling = parent_frame
        .is_none()
        .then(|| socket_modeling.as_ref().unwrap_or(&world_frame));

    for (task_idx, task) in inst.effect.tasks.iter().enumerate().skip(first_task) {
        let Some(obj_rt) = inst.objects.get_mut(task.object_index) else {
            continue;
        };
        let procedural_model =
            if rebuilds_procedural_eft_frame(&inst.effect.objects[task.object_index].kind) {
                group_model
            } else {
                None
            };
        let previous_end = task_idx
            .checked_sub(1)
            .and_then(|i| inst.task_clocks[i].finished_at);
        let clock = &mut inst.task_clocks[task_idx];
        let just_started = clock.elapsed.is_none();
        let previous_elapsed = clock.elapsed.unwrap_or_default();
        let mut just_completed = false;
        if just_started {
            let ready = match task.wait_mode {
                1 if task_idx > 0 => {
                    previous_end.is_some_and(|end| t as f64 - end as f64 > task.wait_time as f64)
                }
                1 | 2 => t >= task.wait_time,
                3 => true,
                _ => false,
            };
            if !ready {
                continue;
            }
            clock.elapsed = Some(0.0);
        } else if clock.finished_at.is_none() {
            let elapsed = clock.elapsed.as_mut().unwrap();
            *elapsed += dt;
            let duration = clock.stop_delay.unwrap_or(task.expect_time);
            if !task_runs_until_stopped(task) && duration >= 0.0 && *elapsed >= duration {
                clock.finished_at = Some(t);
                just_completed = true;
            }
        }
        let elapsed = clock.elapsed.unwrap();
        let active_window = clock.finished_at.is_none() || just_completed;
        let st = ScheduledEftTask {
            start_time: t - elapsed,
            end_time: t - elapsed + task.expect_time.max(0.0),
            task,
        };
        let progress = if task.expect_time > 0.0 {
            (elapsed / task.expect_time).clamp(0.0, 1.0)
        } else {
            1.0
        };

        match &st.task.kind {
            EftTaskKind::ShowObj => {
                if just_started {
                    if let Some(entity) = &obj_rt.entity {
                        if !obj_rt.visible {
                            set_clump_draw_order(
                                entity,
                                take_eft_draw_order(out.next_draw_order),
                                deferred_owner,
                                clump_clip_distance,
                            );
                        }
                        obj_rt.clump_frame_written = true;
                        mark_clump_frame(Some(entity));
                    }
                    obj_rt.visible = true;
                }
            }
            EftTaskKind::PlayEffect { looping } => {
                if just_started
                    && !obj_rt.sub_playing
                    && let Some(sub) = obj_rt.sub_instance.as_deref_mut()
                {
                    obj_rt.visible = true;
                    obj_rt.sub_playing = true;
                    obj_rt.sub_looping = *looping;
                    stop_instance_cameras(sub, out.active_camera);
                    // Play reattaches the child group, even when its local frame is unchanged.
                    restart_embedded_instance(sub, inst.effect.distance_clip);
                    if !sub.prepared {
                        register_instance_sources(
                            sub,
                            out.next_draw_order,
                            out.next_particle_order,
                        );
                        prepare_playback(sub, out.task_random_seed, out.bias_random);
                    }
                    mark_clump_frame(procedural_model);
                    sub.camera_allowed = inst.camera_allowed;
                    let local =
                        particle_emitter_matrix(obj_rt.cur_pos, obj_rt.cur_rot, obj_rt.cur_scale);
                    let frame = Mat44::multiplied(&world_frame, &local);
                    preroll_particles(sub, &frame, out.task_random_seed);
                }
            }
            EftTaskKind::HideObj => {
                if just_started {
                    if obj_rt.visible && obj_rt.camera_active {
                        stop_camera(obj_rt, out.active_camera);
                    }
                    if let Some(entity) = &obj_rt.entity {
                        update_clump_draw_order(entity, None);
                    }
                    obj_rt.visible = false;
                }
            }
            EftTaskKind::StopEffect { smooth } => {
                if *smooth && just_started {
                    clock.stop_delay = Some(if obj_rt.sub_playing {
                        obj_rt.sub_instance.as_deref_mut().map_or(0.0, |sub| {
                            sub.parent_drain_latched = true;
                            stop_instance_cameras(sub, out.active_camera);
                            begin_instance_drain(sub)
                        })
                    } else {
                        0.0
                    });
                }
                if just_completed || (!*smooth && just_started) {
                    obj_rt.visible = false;
                    obj_rt.sub_playing = false;
                    if let Some(ref mut sub) = obj_rt.sub_instance {
                        stop_instance_cameras(sub, out.active_camera);
                        hide_instance(sub);
                        sub.prepared = false;
                    }
                }
            }
            EftTaskKind::PauseEffect => {
                // Native EffectObject::Pause (0x60fd60) skips a loaded child;
                // its fallback also cannot pause an unloaded child (0x6298f0).
            }
            EftTaskKind::RewindEffect => {
                // Native 0x60fd80 / 0x629c40 only clears the pause flag. The
                // embedded Pause path cannot set it; do not restart playback.
            }
            EftTaskKind::StartCamera => {
                if just_started
                    && inst.camera_allowed
                    && !obj_rt.camera_active
                    && matches!(
                        inst.effect.objects[task.object_index].kind,
                        EftObjectKind::Camera(_)
                    )
                {
                    obj_rt.camera_active = true;
                    obj_rt.camera.saved_view = (*out.active_camera).or(out.previous_camera);
                    obj_rt.camera.registration_order = *out.next_camera_order;
                    *out.next_camera_order += 1;
                }
            }
            EftTaskKind::StopCamera => {
                if just_started {
                    stop_camera(obj_rt, out.active_camera);
                }
            }
            EftTaskKind::PlaySound3D { looping } => {
                if just_started
                    && obj_rt.sound.is_none()
                    && let EftObjectKind::Sound3D(snd) =
                        &inst.effect.objects[task.object_index].kind
                    && !snd.sound_file.is_empty()
                {
                    #[cfg(test)]
                    if !looping {
                        out.pending_sounds.push(snd.sound_file.clone());
                    }
                    if let Some(mut source) = out.load_sound.and_then(|load| load(&snd.sound_file))
                    {
                        source.set_relative(!snd.positional);
                        if snd.positional {
                            // The spatial branch samples the frame at Play, not during audio updates.
                            let pos = transform_particle_point(&world_frame, obj_rt.cur_pos);
                            source.set_position([pos.x, pos.y, pos.z]);
                            source.set_reference_distance(300.0);
                            source.set_max_distance(600.0);
                        }
                        source.play(*looping);
                        obj_rt.sound = Some(EftSound(source));
                    }
                }
            }
            EftTaskKind::Position {
                target,
                end_velocity,
                modifiers,
                rollback,
                is_absolute_target,
                ..
            } => {
                let target = clock.position_target.unwrap_or(*target);
                let kind = &inst.effect.objects[task.object_index].kind;
                if has_persistent_position(kind) {
                    let is_clump = matches!(kind, EftObjectKind::Clump(_));
                    let mut params = EftVectorTaskParams::from_task(task);
                    params.target = target;
                    params.stop_target = target;
                    let can_face = modifiers.face_target
                        && match kind {
                            EftObjectKind::SubEffect(_) => obj_rt.sub_instance.is_some(),
                            EftObjectKind::Clump(_) => obj_rt.entity.is_some(),
                            _ => false,
                        };
                    let mut facing_target = None;
                    if just_started {
                        let state =
                            EftVectorTaskState::new(&params, &obj_rt.cur_pos, out.task_random_seed);
                        if can_face {
                            facing_target = Some(if params.absolute {
                                target
                            } else {
                                state.velocity.map(|axis| axis * 100.0)
                            });
                        }
                        clock.vector = Some(state);
                    } else if active_window {
                        if let Some(state) = clock.vector.as_mut() {
                            if state.update(&params, &mut obj_rt.cur_pos, dt, out.task_random_seed)
                            {
                                obj_rt.clump_frame_written |= is_clump;
                                mark_clump_frame(procedural_model.or(obj_rt.entity.as_ref()));
                                obj_rt.clump_retained_scale = None;
                                if can_face && !params.absolute {
                                    facing_target = Some(state.velocity.map(|axis| axis * 100.0));
                                }
                            }
                        }
                        if just_completed && params.absolute {
                            obj_rt.cur_pos = vec3_from(params.stop_target);
                            obj_rt.clump_frame_written |= is_clump;
                            mark_clump_frame(procedural_model.or(obj_rt.entity.as_ref()));
                            obj_rt.clump_retained_scale = None;
                        }
                    }
                    if let Some(facing_target) = facing_target {
                        let fixed = clock
                            .position_fixed_rotation
                            .unwrap_or(modifiers.fixed_rotation);
                        obj_rt.cur_rot = position_facing_rotation(
                            obj_rt.cur_pos,
                            vec3_from(facing_target),
                            obj_rt.cur_scale,
                            vec3_from(fixed),
                        );
                        if is_clump {
                            obj_rt.cur_rot = wrap_clump_rotation(obj_rt.cur_rot);
                            obj_rt.clump_frame_written = true;
                        }
                        mark_clump_frame(procedural_model.or(obj_rt.entity.as_ref()));
                        obj_rt.clump_retained_scale = None;
                    }
                    continue;
                }
                if let EftObjectKind::Camera(camera) = kind {
                    if *rollback {
                        let mut params = EftVectorTaskParams::from_task(task);
                        params.target = target;
                        params.stop_target = target;
                        if just_started {
                            let start = if obj_rt.camera_active && !camera.inherit_current {
                                obj_rt.cam_cur_pos
                            } else {
                                Vec3::new(0.0, 0.0, 0.0)
                            };
                            clock.vector = Some(EftVectorTaskState::new(
                                &params,
                                &start,
                                out.task_random_seed,
                            ));
                        } else if active_window {
                            // Even when the adapter rejects writes, the task clock still runs.
                            let mut eye = obj_rt.cam_cur_pos;
                            clock.vector.as_mut().unwrap().update_with_write_mode(
                                &params,
                                &mut eye,
                                dt,
                                out.task_random_seed,
                                camera.inherit_current,
                            );
                            if obj_rt.camera_active {
                                obj_rt.cam_cur_pos = eye;
                            }
                        }
                        continue;
                    }
                    if just_started {
                        let start = if camera.inherit_current || !obj_rt.camera_active {
                            Vec3::new(0.0, 0.0, 0.0)
                        } else {
                            obj_rt.cam_cur_pos
                        };
                        let target = vec3_from(target);
                        let velocity = if *is_absolute_target && task.expect_time > 0.0 {
                            Vec3::new(
                                position_motion_rate(start.x, target.x, task.expect_time),
                                position_motion_rate(start.y, target.y, task.expect_time),
                                position_motion_rate(start.z, target.z, task.expect_time),
                            )
                        } else {
                            target
                        };
                        let acceleration = if *is_absolute_target {
                            None
                        } else {
                            end_velocity.map(|end| {
                                let duration = if task.expect_time > 0.0 {
                                    task.expect_time
                                } else {
                                    1.0
                                };
                                Vec3::new(
                                    position_motion_rate(velocity.x, end[0], duration),
                                    position_motion_rate(velocity.y, end[1], duration),
                                    position_motion_rate(velocity.z, end[2], duration),
                                )
                            })
                        };
                        clock.camera_motion = Some((velocity, acceleration));
                    } else if active_window {
                        let duration = task.expect_time;
                        let step = if *is_absolute_target
                            && duration >= 0.0
                            && previous_elapsed + dt >= duration
                        {
                            (duration - previous_elapsed).max(0.0)
                        } else {
                            dt
                        };
                        let (velocity, acceleration) = clock.camera_motion.as_mut().unwrap();
                        if let Some(acceleration) = acceleration {
                            // Native integrates velocity before writing this tick's displacement.
                            let advance = |v: f32, a: f32| v + a * step;
                            *velocity = Vec3::new(
                                advance(velocity.x, acceleration.x),
                                advance(velocity.y, acceleration.y),
                                advance(velocity.z, acceleration.z),
                            );
                        }
                        if obj_rt.camera_active {
                            obj_rt.cam_cur_pos = if just_completed && *is_absolute_target {
                                // Native Stop overwrites the additive update in the same poll.
                                vec3_from(target)
                            } else {
                                let displacement = |v: f32| v * step;
                                let delta = Vec3::new(
                                    displacement(velocity.x),
                                    displacement(velocity.y),
                                    displacement(velocity.z),
                                );
                                if camera.inherit_current {
                                    delta
                                } else {
                                    Vec3::add(&obj_rt.cam_cur_pos, &delta)
                                }
                            };
                        }
                    }
                    continue;
                }
                let k = if *rollback {
                    1.0 - (2.0 * progress - 1.0).abs()
                } else {
                    progress
                };
                if *is_absolute_target {
                    // `Attr_Task_Position_Result == 1` (`pal4_dump.exe` `0x625e79..0x625ed6`):
                    // move linearly from start position to absolute destination `target`.
                    let obj_delta = Vec3::new(
                        (target[0] - obj_rt.base_pos.x) * k,
                        (target[1] - obj_rt.base_pos.y) * k,
                        (target[2] - obj_rt.base_pos.z) * k,
                    );
                    obj_rt.cur_pos = Vec3::new(
                        obj_rt.cur_pos.x + obj_delta.x,
                        obj_rt.cur_pos.y + obj_delta.y,
                        obj_rt.cur_pos.z + obj_delta.z,
                    );
                } else {
                    // `Attr_Task_Position_Result == 0` (`pal4_dump.exe` `0x625edb..0x625ef0`):
                    // `target` is velocity in units/sec (`pos = start + velocity * elapsed`).
                    let span = (st.end_time - st.start_time).max(0.0);
                    let elapsed = if span > 0.0 {
                        span * k
                    } else {
                        (t - st.start_time).max(0.0)
                    };
                    let delta = Vec3::new(
                        target[0] * elapsed,
                        target[1] * elapsed,
                        target[2] * elapsed,
                    );
                    obj_rt.cur_pos = Vec3::new(
                        obj_rt.cur_pos.x + delta.x,
                        obj_rt.cur_pos.y + delta.y,
                        obj_rt.cur_pos.z + delta.z,
                    );
                }
            }
            EftTaskKind::Scale { .. } | EftTaskKind::Rotate { .. } => {
                let params = EftVectorTaskParams::from_task(st.task);
                let is_scale = matches!(st.task.kind, EftTaskKind::Scale { .. });
                if let EftTaskKind::Rotate { locked_look_at, .. } = st.task.kind {
                    if let EftObjectKind::Camera(camera) =
                        &inst.effect.objects[task.object_index].kind
                    {
                        if just_started {
                            let start = if camera.inherit_current || !obj_rt.camera_active {
                                Vec3::new(0.0, 0.0, 0.0)
                            } else {
                                obj_rt.cur_rot
                            };
                            clock.vector = Some(EftVectorTaskState::new(
                                &params,
                                &start,
                                out.task_random_seed,
                            ));
                        } else if active_window {
                            if let Some(state) = clock.vector.as_mut() {
                                let mut rotation = obj_rt.cur_rot;
                                let holding = state.interval_elapsed.is_some_and(|elapsed| {
                                    elapsed < params.intervals[usize::from(!state.returning)]
                                });
                                if obj_rt.camera_active
                                    && !camera.inherit_current
                                    && (!holding || (just_completed && params.absolute))
                                {
                                    if obj_rt.camera.locked.unwrap_or(camera.lock_look_at) {
                                        obj_rt.camera.saved_rotation = Some(rotation);
                                        obj_rt.camera.locked = Some(false);
                                        rotation = camera_euler_from_look_at(
                                            obj_rt.cam_cur_pos,
                                            obj_rt.cam_cur_look_at,
                                            rotation.z,
                                        );
                                    }
                                    state.update(&params, &mut rotation, dt, out.task_random_seed);
                                    obj_rt.cur_rot = if just_completed && params.absolute {
                                        vec3_from(params.stop_target)
                                    } else {
                                        rotation
                                    };
                                } else {
                                    state.update(&params, &mut rotation, dt, out.task_random_seed);
                                }
                            }
                            if just_completed {
                                obj_rt.camera.locked = Some(locked_look_at);
                                if locked_look_at {
                                    obj_rt.cur_rot = obj_rt
                                        .camera
                                        .saved_rotation
                                        .unwrap_or(Vec3::new(0.0, 0.0, 0.0));
                                }
                            }
                        }
                        continue;
                    }
                }
                let kind = &inst.effect.objects[task.object_index].kind;
                let start_from_position = !is_scale && matches!(kind, EftObjectKind::Particle(_));
                let current = if is_scale {
                    &mut obj_rt.cur_scale
                } else {
                    &mut obj_rt.cur_rot
                };
                if just_started {
                    // The native particle Rotate getter reads translation; its setter writes angles.
                    let start: &Vec3 = if start_from_position {
                        &obj_rt.cur_pos
                    } else {
                        current
                    };
                    clock.vector = Some(EftVectorTaskState::new(
                        &params,
                        start,
                        out.task_random_seed,
                    ));
                } else if active_window {
                    let is_clump = matches!(kind, EftObjectKind::Clump(_));
                    let planar_scale = is_scale
                        && matches!(
                            kind,
                            EftObjectKind::Billboard(_) | EftObjectKind::SequenceAnim(_)
                        );
                    let clamp_scale = is_scale
                        && matches!(
                            kind,
                            EftObjectKind::DynamicStrip(_) | EftObjectKind::Thunder(_)
                        );
                    let mut write = |current: &mut Vec3, value, relative| {
                        let mut value = if relative {
                            Vec3::add(current, &value)
                        } else {
                            value
                        };
                        if planar_scale {
                            value.z = 0.0;
                        }
                        if is_clump && is_scale {
                            let wrote = write_clump_task_scale(
                                current,
                                &mut obj_rt.clump_retained_scale,
                                value,
                            );
                            obj_rt.clump_frame_written |= wrote;
                            if wrote {
                                mark_clump_frame(obj_rt.entity.as_ref());
                            }
                        } else {
                            obj_rt.clump_frame_written |= is_clump;
                            mark_clump_frame(procedural_model.or(obj_rt.entity.as_ref()));
                            *current = if is_clump {
                                wrap_clump_rotation(value)
                            } else if clamp_scale {
                                nonnegative_scale(value)
                            } else {
                                value
                            };
                            obj_rt.clump_retained_scale = None;
                        }
                    };
                    if let Some(state) = clock.vector.as_mut() {
                        state.update_with_writer(
                            &params,
                            current,
                            dt,
                            out.task_random_seed,
                            &mut write,
                        );
                    }
                    if just_completed && params.absolute {
                        write(current, vec3_from(params.stop_target), false);
                    }
                }
                if !is_scale
                    && matches!(
                        inst.effect.objects[task.object_index].kind,
                        EftObjectKind::Billboard(_) | EftObjectKind::SequenceAnim(_)
                    )
                {
                    current.y = 0.0;
                    current.z = 0.0;
                }
            }
            EftTaskKind::Revolute {
                angle,
                camera_target,
                origin,
                center_velocity,
                end_center_velocity,
                animate_center,
                correct_result,
            } => {
                let kind = &inst.effect.objects[task.object_index].kind;
                let use_camera_target = match kind {
                    EftObjectKind::Camera(camera) => {
                        *camera_target
                            && obj_rt.camera_active
                            && !camera.inherit_current
                            && obj_rt.camera.locked.unwrap_or(camera.lock_look_at)
                    }
                    EftObjectKind::Clump(clump) if !clump.dummy => false,
                    EftObjectKind::Strip(_)
                    | EftObjectKind::DynamicStrip(_)
                    | EftObjectKind::Particle(_)
                    | EftObjectKind::SubEffect(_) => false,
                    _ => continue,
                };
                let angle = vec3_from(*angle);
                if just_started {
                    let velocity = vec3_from(*center_velocity);
                    let end_velocity = vec3_from(*end_center_velocity);
                    clock.orbit = Some(EftOrbit {
                        origin: if use_camera_target {
                            obj_rt.cam_cur_look_at
                        } else {
                            vec3_from(*origin)
                        },
                        velocity,
                        acceleration: if *animate_center && task.expect_time != 0.0 {
                            Vec3::scalar_mul(
                                task.expect_time.recip(),
                                &Vec3::sub(&end_velocity, &velocity),
                            )
                        } else {
                            end_velocity
                        },
                    });
                } else if active_window {
                    let orbit = clock.orbit.as_mut().unwrap();
                    if *animate_center {
                        orbit.velocity =
                            Vec3::add(&orbit.velocity, &Vec3::scalar_mul(dt, &orbit.acceleration));
                    }
                    let position = match kind {
                        EftObjectKind::Camera(camera)
                            if obj_rt.camera_active && !camera.inherit_current =>
                        {
                            &mut obj_rt.cam_cur_pos
                        }
                        EftObjectKind::Clump(_) => {
                            // The Clump adapter ends with an absolute Position write.
                            obj_rt.clump_frame_written = true;
                            mark_clump_frame(obj_rt.entity.as_ref());
                            obj_rt.clump_retained_scale = None;
                            &mut obj_rt.cur_pos
                        }
                        EftObjectKind::Strip(_)
                        | EftObjectKind::DynamicStrip(_)
                        | EftObjectKind::Particle(_)
                        | EftObjectKind::SubEffect(_) => &mut obj_rt.cur_pos,
                        _ => continue,
                    };
                    mark_clump_frame(procedural_model);
                    // The task passes its center channels as rotations and Angle as
                    // the adapter's signed per-axis position correction.
                    *position = orbit_position_step(
                        *position,
                        orbit.origin,
                        Vec3::scalar_mul(dt, &orbit.velocity),
                        Vec3::scalar_mul(dt, &angle),
                    );
                    if just_completed && *correct_result && task.expect_time > 0.0 {
                        let remainder = task.expect_time - elapsed;
                        let velocity = Vec3::add(
                            &orbit.velocity,
                            &Vec3::scalar_mul(remainder.abs(), &orbit.acceleration),
                        );
                        *position = orbit_position_step(
                            *position,
                            orbit.origin,
                            Vec3::scalar_mul(remainder, &velocity),
                            Vec3::scalar_mul(remainder.abs(), &angle),
                        );
                    }
                }
            }
            EftTaskKind::ChangeColor { total, .. } => {
                let def = &inst.effect.objects[task.object_index];
                if just_started {
                    if matches!(def.kind, EftObjectKind::Particle(_)) {
                        obj_rt.particle_color.total = *total;
                    }
                    clock.color = Some(EftColorTaskState::new(
                        st.task,
                        obj_rt.cur_color,
                        out.task_random_seed,
                    ));
                } else if active_window {
                    if let Some(state) = clock.color.as_mut() {
                        let written =
                            state.update(st.task, &mut obj_rt.cur_color, dt, out.task_random_seed);
                        if just_completed {
                            obj_rt.cur_color = quantize_eft_color(state.target);
                        }
                        if written || just_completed {
                            obj_rt.particle_color.ramp_disabled = true;
                            if caps_eft_alpha(&def.kind) {
                                obj_rt.cur_color[3] = obj_rt.cur_color[3].min(254.0 / 255.0);
                            }
                            publish_clump_color(obj_rt, &def.label, obj_rt.cur_color);
                        }
                    }
                }
            }
            EftTaskKind::Decress {
                decress,
                incress,
                time,
            } => {
                if just_started {
                    if let EftObjectKind::Particle(spec) =
                        &inst.effect.objects[st.task.object_index].kind
                    {
                        obj_rt.particle_emission.apply_task(
                            *decress,
                            *incress,
                            *time,
                            spec.max_prt.max(0) as usize,
                        );
                    }
                }
            }
            EftTaskKind::Wobble { fps, range } => {
                if just_started || !active_window {
                    continue;
                }
                let offset = || {
                    let phase =
                        f64::from((out.wobble_ticks)()) * f64::from(*fps) * f64::from(0.001_f32);
                    (phase.sin() * f64::from(*range)) as f32
                };
                match &inst.effect.objects[task.object_index].kind {
                    EftObjectKind::Camera(camera) if obj_rt.camera_active => {
                        if camera.inherit_current {
                            obj_rt.cam_cur_pos = Vec3::new(0.0, offset(), 0.0);
                        } else {
                            obj_rt.cam_cur_pos.y += offset();
                        }
                    }
                    EftObjectKind::Clump(_) if obj_rt.entity.is_some() => {
                        obj_rt.cur_pos.y += offset();
                        obj_rt.clump_retained_scale = None;
                        obj_rt.clump_frame_written = true;
                        mark_clump_frame(obj_rt.entity.as_ref());
                    }
                    _ => {}
                }
            }
            EftTaskKind::SlowMotion { scale_time } => {
                if just_started
                    && let Some(scale) = out.battle_time_scale.as_deref_mut()
                    && matches!(
                        inst.effect.objects[task.object_index].kind,
                        EftObjectKind::Camera(_)
                    )
                {
                    // This camera adapter forwards to the battle owner even if CameraStart denied it.
                    *scale = *scale_time;
                }
            }
            EftTaskKind::Message { what } => {
                if just_started && !what.is_empty() {
                    let cue = EftNotification::Message(what.clone(), inst.action);
                    if message_cursor.is_some() && inst.action.is_some() {
                        return Some((task_idx + 1, cue));
                    }
                    out.pending_notifications.push(cue);
                }
            }
            EftTaskKind::Track {
                points,
                track_time,
                looping,
                result_relative,
                track_type,
                sampled,
                sampled_points,
                min_time,
                autoface,
                ..
            } => {
                if !active_window {
                    continue;
                }
                let kind = &inst.effect.objects[task.object_index].kind;
                let ignores_facing = matches!(
                    kind,
                    EftObjectKind::Billboard(_)
                        | EftObjectKind::Clump(_)
                        | EftObjectKind::Cylinder(_)
                        | EftObjectKind::DynamicStrip(_)
                        | EftObjectKind::Particle(_)
                        | EftObjectKind::SequenceAnim(_)
                        | EftObjectKind::Sound3D(_)
                        | EftObjectKind::Strip(_)
                        | EftObjectKind::SubEffect(_)
                        | EftObjectKind::Thunder(_)
                );
                let camera = match kind {
                    EftObjectKind::Camera(camera) => Some(camera),
                    _ => None,
                };
                let raw_points = !sampled && (ignores_facing || camera.is_some());
                let native_points = sampled_points
                    .as_deref()
                    .or_else(|| raw_points.then_some(points.as_slice()));
                let mut facing = None;
                let position = if let Some(points) = native_points
                    && min_time.is_finite()
                    && (!autoface || ignores_facing || camera.is_some())
                    && track_time.is_finite()
                    && *track_time != 0.0
                    && points.len() >= 2
                {
                    let position = if just_started {
                        // The unsampled type-2 reader appends the first point even without Loop.
                        let close_raw_path = raw_points && *track_type == 2;
                        if track_modeling.is_some() || close_raw_path {
                            clock.modeled_track_points = Some(
                                points
                                    .iter()
                                    .copied()
                                    .chain(close_raw_path.then_some(points[0]))
                                    .map(|point| {
                                        track_modeling.map_or(point, |matrix| {
                                            let p = transform_windows_eft_point(
                                                matrix,
                                                vec3_from(point),
                                            );
                                            [p.x, p.y, p.z]
                                        })
                                    })
                                    .collect(),
                            );
                        }
                        let points = clock.modeled_track_points.as_deref().unwrap_or(points);
                        clock.linear_track = Some(EftLinearTrack::new(
                            points,
                            *track_time,
                            *min_time,
                            *result_relative,
                        ));
                        Some(vec3_from(points[0]))
                    } else {
                        let points = clock.modeled_track_points.as_deref().unwrap_or(points);
                        clock
                            .linear_track
                            .as_mut()
                            .and_then(|track| track.advance(points, *looping, dt))
                    };
                    if *autoface
                        && position.is_some()
                        && obj_rt.camera_active
                        && camera.is_some_and(|camera| !camera.inherit_current)
                        && let Some(track) = clock.linear_track.as_ref()
                    {
                        let points = clock.modeled_track_points.as_deref().unwrap_or(points);
                        // The native terminal update indexes past the modeled points.
                        facing = points.get(track.next_point).copied();
                    }
                    position
                } else if let Some(sampled) = sample_track_points(
                    points,
                    t - st.start_time,
                    *track_time,
                    *looping,
                    *track_type,
                ) {
                    let pos = if *result_relative {
                        Vec3::new(
                            obj_rt.base_pos.x + sampled.x,
                            obj_rt.base_pos.y + sampled.y,
                            obj_rt.base_pos.z + sampled.z,
                        )
                    } else {
                        sampled
                    };
                    Some(pos)
                } else {
                    None
                };
                if let Some(position) = position {
                    if let Some(camera) = camera {
                        if obj_rt.camera_active {
                            obj_rt.cam_cur_pos = position;
                            if let Some(facing) = facing {
                                if obj_rt.camera.locked.unwrap_or(camera.lock_look_at) {
                                    obj_rt.camera.saved_rotation = Some(obj_rt.cur_rot);
                                    obj_rt.camera.locked = Some(false);
                                }
                                obj_rt.cur_rot = camera_track_facing_rotation(vec3_from(facing));
                            }
                        }
                    } else {
                        obj_rt.cur_pos = position;
                        obj_rt.clump_retained_scale = None;
                        if matches!(kind, EftObjectKind::Clump(_)) {
                            obj_rt.clump_frame_written = true;
                        }
                        mark_clump_frame(procedural_model.or(obj_rt.entity.as_ref()));
                    }
                }
            }
            EftTaskKind::RumpShadow {
                fps,
                life,
                max_count,
                check_change,
            } => {
                let kind = &inst.effect.objects[task.object_index].kind;
                if matches!(
                    kind,
                    EftObjectKind::Billboard(_) | EftObjectKind::Cylinder(_)
                ) || (matches!(kind, EftObjectKind::Clump(_)) && !obj_rt.rump.clumps.is_empty())
                    || matches!(kind, EftObjectKind::Strip(spec)
                        if obj_rt.quad_entity.is_some() && strip_supports_rump(spec))
                {
                    if just_started {
                        stop_rump_trail(kind, obj_rt);
                        if let Some(pass) = eft_draw_pass(kind)
                            && let Some(rc) = obj_rt
                                .quad_entity
                                .as_ref()
                                .and_then(|e| e.get_rendering_component())
                        {
                            register_eft_draws(
                                &rc,
                                pass,
                                1..rc.render_objects().len().min(max_count.saturating_add(1)),
                                out.next_draw_order,
                            );
                        }
                        if !obj_rt.rump.clumps.is_empty() {
                            // Only the rigid, single-binding factory path has verified sync order.
                            let owner = deferred_owner.filter(|_| {
                                obj_rt.clump_animation.is_none()
                                    && inst
                                        .effect
                                        .tasks
                                        .iter()
                                        .filter(|other| {
                                            other.object_index == task.object_index
                                                && matches!(
                                                    other.kind,
                                                    EftTaskKind::RumpShadow { .. }
                                                )
                                        })
                                        .nth(1)
                                        .is_none()
                            });
                            obj_rt.rump.start_clumps(
                                *max_count,
                                clump_model_matrix(
                                    obj_rt.base_pos,
                                    obj_rt.base_rot,
                                    obj_rt.base_scale,
                                ),
                                obj_rt.base_color,
                                out.next_draw_order,
                                owner,
                            );
                        }
                    } else if active_window {
                        let frame = || {
                            let local = match kind {
                                EftObjectKind::Strip(spec) => strip_local_frame(
                                    spec,
                                    obj_rt.cur_pos,
                                    obj_rt.cur_rot,
                                    obj_rt.clump_retained_scale.unwrap_or(obj_rt.cur_scale),
                                ),
                                EftObjectKind::Clump(_) => clump_model_matrix(
                                    obj_rt.cur_pos,
                                    obj_rt.cur_rot,
                                    obj_rt.clump_retained_scale.unwrap_or(obj_rt.cur_scale),
                                ),
                                EftObjectKind::Cylinder(_) => particle_emitter_matrix(
                                    obj_rt.cur_pos,
                                    obj_rt.cur_rot,
                                    obj_rt.cur_scale,
                                ),
                                // The billboard's control frame contains position, not draw roll or scale.
                                _ => *Transform::new().translate(&obj_rt.cur_pos).matrix(),
                            };
                            Mat44::multiplied(&world_frame, &local)
                        };
                        obj_rt
                            .rump
                            .advance(dt, *fps, *life, *max_count, *check_change, || {
                                (frame(), pack_argb_f32(obj_rt.cur_color))
                            });
                        if just_completed {
                            stop_rump_trail(kind, obj_rt);
                        }
                    }
                } else if !just_started && active_window && obj_rt.visible && *max_count > 0 {
                    if obj_rt.rump.sample_due(dt, *fps) {
                        if obj_rt.particles.len() >= *max_count {
                            obj_rt.particles.remove(0);
                        }
                        let world_pos = transform_particle_point(&world_frame, obj_rt.cur_pos);
                        obj_rt.particles.push(LiveParticle {
                            slot: obj_rt.particles.len(),
                            cur_rgba: None,
                            pos: world_pos,
                            vel: Vec3::new(0.0, 0.0, 0.0),
                            age: 0.0,
                            life: *life,
                            start_size: [16.0 * obj_rt.cur_scale.x.clamp(0.4, 3.0); 2],
                            size_rate: [-6.0 * obj_rt.cur_scale.x.clamp(0.4, 3.0) / *life; 2],
                            start_rgba: [
                                obj_rt.cur_color[0],
                                obj_rt.cur_color[1],
                                obj_rt.cur_color[2],
                                obj_rt.cur_color[3] * 0.55,
                            ],
                            end_rgba: [
                                obj_rt.cur_color[0],
                                obj_rt.cur_color[1],
                                obj_rt.cur_color[2],
                                0.0,
                            ],
                            color_rate: [0.; 4],
                            rot2d: 0.,
                            rot2d_rate: 0.,
                            additive: true,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn collect_particle_updates<'a>(
    inst: &'a mut ActiveEftInstance,
    world_frame: &Mat44,
    updates: &mut Vec<(&'a mut EftObjectRuntime, &'a EftParticle, Mat44, bool)>,
) {
    let draining = inst.drain.is_some();
    for (def, object) in inst.effect.objects.iter().zip(&mut inst.objects) {
        let local = || {
            particle_emitter_matrix(
                object.cur_pos,
                object.cur_rot,
                object.clump_retained_scale.unwrap_or(object.cur_scale),
            )
        };
        match &def.kind {
            EftObjectKind::Particle(spec) if object.visible => {
                let frame = Mat44::multiplied(world_frame, &local());
                updates.push((object, spec, frame, draining));
            }
            EftObjectKind::SubEffect(_) => {
                let frame = Mat44::multiplied(world_frame, &local());
                if let Some(child) = object.sub_instance.as_deref_mut()
                    && child.nested_objects_pending
                {
                    collect_particle_updates(child, &frame, updates);
                }
            }
            _ => {}
        }
    }
}

fn clump_model_matrix(position: Vec3, rotation: Vec3, scale: Vec3) -> Mat44 {
    let mut matrix = Mat44::new_identity();
    for (axis, value) in [scale.x, scale.y, scale.z].into_iter().enumerate() {
        matrix[axis][axis] = value;
    }
    // The native setter builds scale first, then concatenates X, Y and Z
    // separately. Its axis builder stores (1 - cos) before forming the diagonal.
    for (axis, degrees) in [rotation.x, rotation.y, rotation.z].into_iter().enumerate() {
        let radians = f64::from(degrees.to_radians());
        let sin = radians.sin() as f32;
        let cos = 1.0 - (1.0 - radians.cos()) as f32;
        let a = (axis + 1) % 3;
        let b = (axis + 2) % 3;
        for column in 0..3 {
            let (x, y) = (matrix[a][column], matrix[b][column]);
            matrix[a][column] = cos * x - sin * y;
            matrix[b][column] = sin * x + cos * y;
        }
    }
    matrix[0][3] = position.x;
    matrix[1][3] = position.y;
    matrix[2][3] = position.z;
    matrix
}

fn update_instance_objects(
    inst: &mut ActiveEftInstance,
    dt: f32,
    cam_right: Vec3,
    cam_up: Vec3,
    frame_camera: Option<EftCameraPose>,
    parent_frame: Option<Mat44>,
) {
    let draining = inst.drain.is_some();
    let world_frame = parent_frame.unwrap_or_else(|| root_effect_frame(inst));
    for (obj_idx, obj_rt) in inst.objects.iter_mut().enumerate() {
        let def = &inst.effect.objects[obj_idx];
        let scale = obj_rt.clump_retained_scale.unwrap_or(obj_rt.cur_scale);
        let object_local = match &def.kind {
            EftObjectKind::Clump(_) => clump_model_matrix(obj_rt.cur_pos, obj_rt.cur_rot, scale),
            EftObjectKind::Strip(s) => strip_local_frame(s, obj_rt.cur_pos, obj_rt.cur_rot, scale),
            _ => particle_emitter_matrix(obj_rt.cur_pos, obj_rt.cur_rot, scale),
        };
        let object_frame = Mat44::multiplied(&world_frame, &object_local);
        let world_pos = transform_particle_point(&object_frame, Vec3::new(0., 0., 0.));
        if let Some(ref entity) = obj_rt.entity {
            entity.set_visible(obj_rt.visible);
            if obj_rt.visible {
                let transform = entity.transform();
                let mut transform = transform.borrow_mut();
                let is_clump = matches!(def.kind, EftObjectKind::Clump(_));
                if !is_clump
                    || obj_rt.clump_frame_written
                    || obj_rt.clump_animation.is_some()
                    || !transform
                        .matrix()
                        .floats()
                        .iter()
                        .flatten()
                        .zip(object_frame.floats().iter().flatten())
                        .all(|(old, new)| old.to_bits() == new.to_bits())
                {
                    transform.set_matrix(object_frame);
                    if is_clump {
                        mark_clump_frame(Some(entity));
                    }
                }
                drop(transform);
                if let Some(animation) = &mut obj_rt.clump_animation {
                    animation.advance(dt);
                }
            }
        }
        obj_rt.clump_frame_written = false;

        if !obj_rt.rump.clumps.is_empty() {
            obj_rt.rump.publish_clumps();
        }

        if let EftObjectKind::Particle(p) = &def.kind {
            if let Some(ref qe) = obj_rt.quad_entity {
                update_particle_quad_mesh(
                    qe,
                    if obj_rt.visible {
                        &obj_rt.particles
                    } else {
                        &[]
                    },
                    obj_rt.quad_capacity,
                    cam_right,
                    cam_up,
                    PointParticleFacing::from_emitter(p, world_pos, frame_camera),
                    p.alpha_auto_gradual,
                    obj_rt.particle_render_frame.as_ref(),
                );
            }
        } else if let EftObjectKind::Billboard(b) = &def.kind {
            if let Some(ref qe) = obj_rt.quad_entity {
                update_billboard_quad_mesh(
                    qe,
                    obj_rt.quad_capacity,
                    obj_rt.visible,
                    &world_frame,
                    world_pos,
                    b,
                    obj_rt.cur_scale,
                    obj_rt.cur_rot.x,
                    obj_rt.cur_color,
                    &obj_rt.rump.samples,
                    |pos| eye_facing_basis(b.axis_billboard, pos, frame_camera, cam_right, cam_up),
                );
            }
        } else if let EftObjectKind::Cylinder(c) = &def.kind {
            if let Some(ref qe) = obj_rt.quad_entity {
                update_cylinder_quad_mesh(
                    qe,
                    obj_rt.visible,
                    obj_rt.quad_capacity,
                    obj_rt.quad_texture_dims,
                    &object_frame,
                    c,
                    obj_rt.cur_color,
                    &obj_rt.rump.samples,
                );
            }
        } else if let EftObjectKind::Strip(s) = &def.kind {
            if obj_rt.visible
                && obj_rt.quad_entity.is_some()
                && !s.cylinder_creator
                && let Some(atlas) = &s.straight_atlas
            {
                obj_rt.sequence.advance(dt, 1.0_f32 / atlas.fps);
            }
            if let Some(ref qe) = obj_rt.quad_entity {
                update_strip_quad_mesh(
                    qe,
                    obj_rt.visible,
                    obj_rt.quad_capacity,
                    s,
                    &object_frame,
                    obj_rt.cur_color,
                    obj_rt.sequence.uv_rect(),
                    &obj_rt.rump.samples,
                );
            }
        } else if let EftObjectKind::DynamicStrip(ds) = &def.kind {
            if obj_rt.visible {
                obj_rt.trail.update(!draining, &object_frame, ds, dt);
            }
            if let Some(ref qe) = obj_rt.quad_entity {
                if obj_rt.visible {
                    obj_rt
                        .trail
                        .grow_mesh(qe, &mut obj_rt.quad_capacity, ds.sample_ends_only);
                    update_dynamic_strip_quad_mesh(
                        qe,
                        &obj_rt.trail,
                        obj_rt.quad_capacity,
                        ds,
                        obj_rt.cur_color,
                    );
                } else {
                    qe.set_visible(false);
                }
            }
        } else if let EftObjectKind::SequenceAnim(sa) = &def.kind {
            let period = obj_rt.sequence.sequence_anim_period(sa.fps);
            let visible = obj_rt.visible && period.is_some();
            if let Some(period) = period.filter(|_| obj_rt.visible) {
                obj_rt.sequence.advance(dt, period);
            }
            if let Some(ref qe) = obj_rt.quad_entity {
                update_sequence_anim_quad_mesh(
                    qe,
                    visible,
                    sa,
                    obj_rt.sequence.uv_rect(),
                    &world_frame,
                    world_pos,
                    obj_rt.cur_scale,
                    obj_rt.cur_rot.x,
                    obj_rt.cur_color,
                    eye_facing_basis(
                        sa.axis_billboard,
                        world_pos,
                        frame_camera,
                        cam_right,
                        cam_up,
                    ),
                );
            }
        } else if let EftObjectKind::Thunder(th) = &def.kind {
            if obj_rt.visible && obj_rt.quad_capacity != 0 {
                advance_thunder_refresh(&mut obj_rt.thunder_timer, th.fps, dt);
            }
        } else if let Some(sub) = obj_rt.sub_instance.as_deref_mut()
            && std::mem::take(&mut sub.nested_objects_pending)
        {
            update_instance_objects(sub, dt, cam_right, cam_up, frame_camera, Some(object_frame));
        }
    }
}

fn collect_instance_camera_writes(
    inst: &ActiveEftInstance,
    parent_frame: Option<Mat44>,
    writes: &mut Vec<(u64, EftCameraWrite)>,
) {
    let world_frame = parent_frame.unwrap_or_else(|| root_effect_frame(inst));
    for (def, object) in inst.effect.objects.iter().zip(&inst.objects) {
        if let Some(sub) = object.sub_instance.as_deref()
            && sub.nested_objects_pending
        {
            let local = particle_emitter_matrix(
                object.cur_pos,
                object.cur_rot,
                object.clump_retained_scale.unwrap_or(object.cur_scale),
            );
            collect_instance_camera_writes(
                sub,
                Some(Mat44::multiplied(&world_frame, &local)),
                writes,
            );
        }
        let EftObjectKind::Camera(camera) = &def.kind else {
            continue;
        };
        if !object.camera_active {
            continue;
        }
        if camera.inherit_current {
            writes.push((
                object.camera.registration_order,
                EftCameraWrite::Translate(object.cam_cur_pos),
            ));
            continue;
        }
        let eye = transform_particle_point(&world_frame, object.cam_cur_pos);
        let look_at = transform_particle_point(&world_frame, object.cam_cur_look_at);
        let distance = Vec3::sub(&look_at, &eye).norm();
        let pose = if !object.camera.locked.unwrap_or(camera.lock_look_at) {
            unlocked_camera_pose(eye, object.cur_rot, &world_frame, distance)
        } else if distance > 0.0 {
            let roll = if camera.lock_look_at {
                camera.roll
            } else {
                0.0
            };
            let has_oriented_parent = parent_frame.is_some()
                || inst.root_orientation.is_some()
                || inst.attachment_socket.is_some();
            EftCameraPose {
                eye,
                look_at,
                up: (has_oriented_parent || roll != 0.0)
                    .then(|| {
                        let forward = Vec3::normalized(&Vec3::sub(
                            &object.cam_cur_look_at,
                            &object.cam_cur_pos,
                        ));
                        let right = Vec3::normalized(&Vec3::cross(&Vec3::UP, &forward));
                        let up = Vec3::cross(&forward, &right);
                        let (sin, cos) = roll.to_radians().sin_cos();
                        let rolled_up =
                            Vec3::sub(&Vec3::scalar_mul(cos, &up), &Vec3::scalar_mul(sin, &right));
                        transform_particle_vector(&world_frame, rolled_up)
                    })
                    .filter(|up| up.norm2() > 0.0),
            }
        } else {
            continue;
        };
        writes.push((object.camera.registration_order, EftCameraWrite::Pose(pose)));
    }
}

#[cfg(windows)]
fn wobble_ticks() -> u32 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetTickCount() -> u32;
    }
    unsafe { GetTickCount() }
}

#[cfg(not(windows))]
fn wobble_ticks() -> u32 {
    use std::{sync::OnceLock, time::Instant};
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u32
}

fn orbit_position_step(position: Vec3, origin: Vec3, rotation: Vec3, correction: Vec3) -> Vec3 {
    let rotation =
        particle_emitter_matrix(Vec3::new(0.0, 0.0, 0.0), rotation, Vec3::new(1.0, 1.0, 1.0));
    let relative = Vec3::sub(&position, &origin);
    let rotate = |i: usize| {
        (rotation[i][0] as f64 * relative.x as f64
            + rotation[i][1] as f64 * relative.y as f64
            + rotation[i][2] as f64 * relative.z as f64) as f32
    };
    // Native stores the absolute rotated point before correcting each axis.
    let correct = |axis: f32, pivot: f32, amount: f32| {
        let axis = axis + pivot;
        if axis > pivot {
            (axis - amount).max(pivot)
        } else if axis < pivot {
            (axis + amount).min(pivot)
        } else {
            axis
        }
    };
    Vec3::new(
        correct(rotate(0), origin.x, correction.x),
        correct(rotate(1), origin.y, correction.y),
        correct(rotate(2), origin.z, correction.z),
    )
}

fn camera_euler_from_look_at(eye: Vec3, target: Vec3, roll: f32) -> Vec3 {
    let forward = Vec3::normalized(&Vec3::sub(&target, &eye));
    let right = Vec3::normalized(&Vec3::cross(&Vec3::UP, &forward));
    let up = Vec3::cross(&forward, &right);
    let (sin, cos) = roll.to_radians().sin_cos();
    let right = Vec3::add(&Vec3::scalar_mul(cos, &right), &Vec3::scalar_mul(sin, &up));
    let up = Vec3::cross(&forward, &right);
    camera_frame_euler(right, up, forward)
}

fn camera_track_facing_rotation(point: Vec3) -> Vec3 {
    // The facing adapter treats the absolute path point as a direction.
    let forward = normalize_eft_direction_rounded(point);
    let right = normalize_eft_direction_rounded(Vec3::cross(&Vec3::UP, &forward));
    let up = normalize_eft_direction_rounded(Vec3::cross(&forward, &right));
    camera_frame_euler(right, up, forward)
}

fn camera_frame_euler(right: Vec3, up: Vec3, forward: Vec3) -> Vec3 {
    // Native 0x6677d0 uses the 0x6674c0 asin approximation before its gimbal check.
    let z = right.z as f64;
    let a = z.abs();
    let yaw = if a < 1.0 {
        let polynomial =
            (((-0.018729299_f32 as f64 * a + 0.074261_f32 as f64) * a - 0.2121144_f32 as f64) * a
                + 1.5707288_f32 as f64)
                * (1.0 - a).sqrt();
        ((std::f32::consts::FRAC_PI_2 as f64 - polynomial).copysign(-z)) as f32
    } else {
        0.0
    };
    let y2 = yaw * yaw;
    let cos_yaw = 1.0 + y2 * (0.03705 * y2 - 0.4967);
    let (pitch, roll) = if cos_yaw.abs() > 0.0005 {
        (up.z.atan2(forward.z), right.y.atan2(right.x))
    } else {
        (0.0, (-up.x).atan2(up.y))
    };
    let degrees = |angle: f32| angle.to_degrees().rem_euclid(360.0);
    Vec3::new(degrees(pitch), degrees(yaw), degrees(roll))
}

fn position_facing_rotation(position: Vec3, target: Vec3, scale: Vec3, fixed: Vec3) -> Vec3 {
    let forward = Vec3::normalized(&Vec3::sub(&target, &position));
    let right = Vec3::normalized(&Vec3::cross(&Vec3::UP, &forward));
    let up = Vec3::normalized(&Vec3::cross(&forward, &right));
    let scaled_axis = |axis, scale| Vec3::normalized(&Vec3::scalar_mul(scale, &axis));
    let basis = [
        scaled_axis(right, scale.x),
        scaled_axis(up, scale.y),
        scaled_axis(forward, scale.z),
    ];
    // 0x661cd0 rotates about the original frame axes X, Y, Z. In frame-local
    // coordinates this is the reverse order on each basis vector.
    let (sx, cx) = fixed.x.to_radians().sin_cos();
    let (sy, cy) = fixed.y.to_radians().sin_cos();
    let (sz, cz) = fixed.z.to_radians().sin_cos();
    let apply = |x: f32, y: f32, z: f32| {
        let (x, y) = (x * cz - y * sz, x * sz + y * cz);
        let (x, z) = (x * cy + z * sy, z * cy - x * sy);
        let (y, z) = (y * cx - z * sx, y * sx + z * cx);
        Vec3::add(
            &Vec3::add(
                &Vec3::scalar_mul(x, &basis[0]),
                &Vec3::scalar_mul(y, &basis[1]),
            ),
            &Vec3::scalar_mul(z, &basis[2]),
        )
    };
    camera_frame_euler(
        apply(1.0, 0.0, 0.0),
        apply(0.0, 1.0, 0.0),
        apply(0.0, 0.0, 1.0),
    )
}

fn camera_target_in_parent(
    authored: Vec3,
    reference: Vec3,
    live: Vec3,
    world: &Mat44,
    local: Option<&Mat44>,
) -> Vec3 {
    let live_relative = Vec3::sub(&live, &Vec3::new(world[0][3], world[1][3], world[2][3]));
    let reference_offset = Vec3::sub(&reference, &authored);
    let Some(local) = local else {
        return Vec3::sub(&live_relative, &reference_offset);
    };
    let mapping = effect_world_to_modeling(world, local);
    // Native transforms the live point and reference offset separately;
    // only the point receives the affine translation.
    let point = transform_windows_eft_point(&mapping, live_relative);
    let offset = transform_particle_vector(&mapping, reference_offset);
    Vec3::sub(&point, &offset)
}

fn effect_world_to_modeling(world: &Mat44, local: &Mat44) -> Mat44 {
    let position = |m: &Mat44, i: usize| Vec3::new(m[0][i], m[1][i], m[2][i]);
    let x = position(world, 0);
    let y = position(world, 1);
    let z = position(world, 2);
    let yz = Vec3::cross(&y, &z);
    let zx = Vec3::cross(&z, &x);
    let xy = Vec3::cross(&x, &y);
    let det = x.x * yz.x + (y.x * zx.x + z.x * xy.x);
    // RenderWare leaves the cofactors unscaled for a zero determinant.
    let inv_det = if det.to_bits() == 0 { 1.0 } else { 1.0 / det };
    let translation = position(world, 3);
    let mut inverse = Mat44::new_identity();
    for (i, row) in [yz, zx, xy].into_iter().enumerate() {
        let row = Vec3::scalar_mul(inv_det, &row);
        let [x, y, z] = [
            row.x * translation.x,
            row.y * translation.y,
            row.z * translation.z,
        ];
        let offset = if i == 2 { (x + y) + z } else { (y + z) + x };
        inverse[i] = [row.x, row.y, row.z, -offset];
    }

    Mat44::multiplied(local, &inverse)
}

fn unlocked_camera_pose(eye: Vec3, rotation: Vec3, parent: &Mat44, distance: f32) -> EftCameraPose {
    // Native CameraObject (0x607e82) applies pitch, yaw and roll about X, Y and Z in order.
    let frame =
        particle_emitter_matrix(Vec3::new(0.0, 0.0, 0.0), rotation, Vec3::new(1.0, 1.0, 1.0));
    let frame = Mat44::multiplied(parent, &frame);
    let forward = Vec3::normalized(&transform_particle_vector(&frame, Vec3::new(0.0, 0.0, 1.0)));
    let up = transform_particle_vector(&frame, Vec3::UP);
    EftCameraPose {
        eye,
        look_at: Vec3::add(&eye, &Vec3::scalar_mul(distance.max(1.0), &forward)),
        up: Some(up),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_texturable_eft_quad_entity(
    loader: &AssetLoader,
    texture_rel: &str,
    additive: bool,
    quad_capacity: usize,
    reverse_winding: bool,
    cull: CullMode,
    split_quads: bool,
) -> Option<ComRc<IEntity>> {
    #[cfg(vita)]
    {
        let _ = (
            loader,
            texture_rel,
            additive,
            quad_capacity,
            reverse_winding,
            cull,
            split_quads,
        );
        return None;
    }
    #[cfg(not(vita))]
    {
        let texture = load_eft_texture_or_untextured(loader, texture_rel);
        build_eft_quad_entity(
            loader,
            texture_rel,
            texture,
            additive,
            quad_capacity,
            reverse_winding,
            cull,
            split_quads,
        )
    }
}

#[cfg(not(vita))]
#[allow(clippy::too_many_arguments)]
fn build_eft_quad_entity(
    loader: &AssetLoader,
    texture_rel: &str,
    texture: std::sync::Arc<radiance::rendering::TextureDef>,
    additive: bool,
    quad_capacity: usize,
    reverse_winding: bool,
    cull: CullMode,
    split_quads: bool,
) -> Option<ComRc<IEntity>> {
    let material = eft_quad_material(texture, additive).with_cull(cull);
    let factory = loader.component_factory();
    let rendering = if split_quads && quad_capacity > 1 {
        (0..quad_capacity)
            .map(|_| {
                let (vertices, indices) = eft_quad_geometry(1, reverse_winding);
                factory.try_create_render_object(vertices, indices, &material, true)
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|objects| factory.create_rendering_component(objects))
    } else {
        eft_quad_rendering_with_winding(factory.as_ref(), &material, quad_capacity, reverse_winding)
    }
    .map_err(|error| log_eft_mesh_error(texture_rel, error))
    .ok()?;
    Some(create_eft_quad_entity(texture_rel, rendering))
}

#[cfg(not(vita))]
fn log_eft_mesh_error(texture: &str, error: Box<dyn std::error::Error>) {
    log::warn!("PAL4: create EFT mesh for {texture}: {error}");
}

#[cfg(not(vita))]
fn eft_immediate_raster_material(
    texture: std::sync::Arc<radiance::rendering::TextureDef>,
    additive: bool,
) -> MaterialDef {
    eft_quad_material(texture, additive)
        .with_stage_zero_addressing(radiance::rendering::StageZeroAddressing::Inherited)
}

#[cfg(not(vita))]
fn eft_quad_material(
    texture: std::sync::Arc<radiance::rendering::TextureDef>,
    additive: bool,
) -> MaterialDef {
    let blend = if additive {
        BlendMode::Additive
    } else {
        BlendMode::AlphaBlend
    };
    MaterialDef::builder(&crate::programs::PAL4_EFFECT_PROGRAM)
        .debug_name("PAL4 Combat EFT Quad")
        .textures_with_samplers(
            vec![texture],
            vec![crate::openpal4::effect_particles::EFT_TEXTURE_SAMPLER],
        )
        .params(MaterialParams {
            alpha_ref: -1.,
            fog_exempt: true,
            render_last: true,
            ..Default::default()
        })
        .blend(blend)
        .depth(DepthMode::TestOnly)
        .cull(CullMode::None)
        .build()
}

#[cfg(any(not(vita), test))]
fn eft_quad_geometry(quad_capacity: usize, reverse_winding: bool) -> (VertexBuffer, Vec<u32>) {
    let cap = quad_capacity.max(1);
    let mut vertices = VertexBuffer::new(
        VertexComponents::POSITION | VertexComponents::DIFFUSE_ARGB | VertexComponents::TEXCOORD,
        cap * 4,
    );
    let mut indices = Vec::with_capacity(cap * 6);
    for i in 0..cap {
        let base = (i * 4) as u32;
        for corner in 0..4 {
            let idx = i * 4 + corner;
            vertices.set_component(idx, VertexComponents::POSITION, |p: &mut Vec3| {
                *p = Vec3::new(0.0, 0.0, 0.0);
            });
            vertices.set_component(idx, VertexComponents::DIFFUSE_ARGB, |c: &mut u32| {
                *c = 0;
            });
            let uv = match corner {
                0 => Vec2::new(0.0, 0.0),
                1 => Vec2::new(1.0, 0.0),
                2 => Vec2::new(0.0, 1.0),
                _ => Vec2::new(1.0, 1.0),
            };
            vertices.set_component(idx, VertexComponents::TEXCOORD, |t: &mut Vec2| {
                *t = uv;
            });
        }
        // Translate the native TL/BL/TR/BR indices to our TL/TR/BL/BR layout.
        let corners = if reverse_winding {
            [0, 2, 1, 2, 3, 1]
        } else {
            [0, 1, 2, 1, 3, 2]
        };
        indices.extend(corners.map(|corner| base + corner));
    }

    (vertices, indices)
}

#[cfg(not(vita))]
fn eft_quad_rendering(
    factory: &dyn radiance::rendering::ComponentFactory,
    material: &MaterialDef,
    capacity: usize,
) -> Result<RenderingComponent, Box<dyn std::error::Error>> {
    eft_quad_rendering_with_winding(factory, material, capacity, false)
}

#[cfg(not(vita))]
fn eft_quad_rendering_with_winding(
    factory: &dyn radiance::rendering::ComponentFactory,
    material: &MaterialDef,
    capacity: usize,
    reverse_winding: bool,
) -> Result<RenderingComponent, Box<dyn std::error::Error>> {
    let (vertices, indices) = eft_quad_geometry(capacity, reverse_winding);
    let object = factory.try_create_render_object(vertices, indices, material, true)?;
    Ok(factory.create_rendering_component(vec![object]))
}

#[cfg(not(vita))]
fn create_eft_quad_entity(texture_rel: &str, rendering: RenderingComponent) -> ComRc<IEntity> {
    let entity = CoreEntity::create(format!("eft-quads-{texture_rel}"), false);
    entity.set_rendering_component(Some(Rc::new(rendering)));
    entity.set_visible(false);
    entity
}

fn publish_instance_quads(instance: &ActiveEftInstance, scene: &ComRc<IScene>) {
    for object in &instance.objects {
        if let Some(entity) = &object.quad_entity {
            scene.add_entity(entity.clone());
        }
        if let Some(child) = &object.sub_instance {
            publish_instance_quads(child, scene);
        }
    }
}

fn try_load_eft_texture(
    loader: &AssetLoader,
    directory: &str,
    texture_rel: &str,
) -> Option<(std::sync::Arc<radiance::rendering::TextureDef>, (u32, u32))> {
    let clean = texture_rel.trim().replace('\\', "/");
    if !clean.is_empty() {
        let base = Path::new(directory).join(&clean);
        let candidates = [
            base.clone(),
            base.with_extension("dds"),
            base.with_extension("tga"),
        ];
        for (index, cand) in candidates.iter().enumerate() {
            if !candidates[..index].contains(cand)
                && let Ok(bytes) = loader.vfs().read_to_end(cand)
                && let Ok(img) = image::load_from_memory(&bytes)
            {
                let key = cand.to_string_lossy().into_owned();
                let rgba = img.to_rgba8();
                let dims = (rgba.width().max(1), rgba.height().max(1));
                let tex = TextureStore::get_or_update_straight(&key, || Some(rgba));
                return Some((tex, dims));
            }
        }
    }
    None
}

fn resolve_eft_texture(
    loader: &AssetLoader,
    texture_rel: &str,
) -> Option<(std::sync::Arc<radiance::rendering::TextureDef>, (u32, u32))> {
    try_load_eft_texture(loader, "/gamedata/effect/tex", texture_rel)
        .or_else(|| try_load_eft_texture(loader, "/gamedata/effect/Effect/tex", texture_rel))
}

#[cfg(not(vita))]
fn load_eft_texture_or_untextured(
    loader: &AssetLoader,
    texture_rel: &str,
) -> std::sync::Arc<radiance::rendering::TextureDef> {
    resolve_eft_texture(loader, texture_rel)
        .map_or_else(untextured_eft_material_sample, |(texture, _)| texture)
}

#[cfg(not(vita))]
fn untextured_eft_material_sample() -> std::sync::Arc<radiance::rendering::TextureDef> {
    // A white sample preserves vertex color like the native untextured material.
    TextureStore::get_or_update_straight("pal4-combat:eft_untextured", || {
        Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
    })
}

fn pack_argb_f32(rgba: [f32; 4]) -> u32 {
    let r = (rgba[0].clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba[1].clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba[2].clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (rgba[3].clamp(0.0, 1.0) * 255.0).round() as u32;
    (a << 24) | (r << 16) | (g << 8) | b
}

fn write_quad_vertices(
    vb: &mut VertexBuffer,
    quad_idx: usize,
    center: Vec3,
    half_w: f32,
    half_h: f32,
    argb: u32,
    cam_right: Vec3,
    cam_up: Vec3,
) {
    let rx = cam_right.x * half_w;
    let ry = cam_right.y * half_w;
    let rz = cam_right.z * half_w;
    let ux = cam_up.x * half_h;
    let uy = cam_up.y * half_h;
    let uz = cam_up.z * half_h;
    let corners = [
        Vec3::new(center.x - rx + ux, center.y - ry + uy, center.z - rz + uz),
        Vec3::new(center.x + rx + ux, center.y + ry + uy, center.z + rz + uz),
        Vec3::new(center.x - rx - ux, center.y - ry - uy, center.z - rz - uz),
        Vec3::new(center.x + rx - ux, center.y + ry - uy, center.z + rz - uz),
    ];
    for (c, pos) in corners.into_iter().enumerate() {
        let vi = quad_idx * 4 + c;
        vb.set_component(vi, VertexComponents::POSITION, |p: &mut Vec3| {
            *p = pos;
        });
        vb.set_component(vi, VertexComponents::DIFFUSE_ARGB, |col: &mut u32| {
            *col = argb;
        });
    }
}

fn clear_quad_vertices(vb: &mut VertexBuffer, quad_idx: usize) {
    for c in 0..4 {
        let vi = quad_idx * 4 + c;
        vb.set_component(vi, VertexComponents::POSITION, |p: &mut Vec3| {
            *p = Vec3::new(0.0, 0.0, 0.0);
        });
        vb.set_component(vi, VertexComponents::DIFFUSE_ARGB, |col: &mut u32| {
            *col = 0;
        });
    }
}

#[derive(Clone, Copy)]
enum ParticleRenderFrame {
    Inherited(Mat44),
    Strip(Mat44),
}

fn point_strip_axes(frame: &Mat44, size: [f32; 2], spin_deg: f32) -> (Vec3, Vec3) {
    let (sin, cos) = spin_deg.to_radians().sin_cos();
    // The mesh uses a unit primitive; native divides size by the primitive dimensions.
    (
        transform_particle_vector(frame, Vec3::new(cos * size[0], sin * size[1], 0.)),
        transform_particle_vector(frame, Vec3::new(-sin * size[0], cos * size[1], 0.)),
    )
}

#[derive(Clone, Copy)]
struct PointParticleFacing {
    target: Vec3,
    emitter: bool,
    face_point: bool,
    axis_xz: bool,
}

impl PointParticleFacing {
    fn is_one_sided(spec: &EftParticle) -> bool {
        spec.is_point
            && !spec.is_strip
            && !spec.axis_face_point
            && (spec.is_billboard || spec.axis_xz)
    }

    fn from_emitter(
        spec: &EftParticle,
        origin: Vec3,
        camera: Option<EftCameraPose>,
    ) -> Option<Self> {
        if !spec.is_point
            || spec.is_strip
            || !(spec.is_billboard || spec.axis_face_point || spec.axis_xz)
        {
            return None;
        }
        Some(Self {
            target: if spec.is_billboard {
                origin
            } else {
                camera?.eye
            },
            emitter: spec.is_billboard,
            face_point: spec.axis_face_point,
            axis_xz: spec.axis_xz,
        })
    }

    fn axes(self, center: Vec3, size: [f32; 2], spin: f32, camera_up: Vec3) -> (Vec3, Vec3) {
        let (sin, cos) = spin.to_radians().sin_cos();
        let normalize = normalize_eft_direction_rounded;
        // XZ keeps world up even in the camera-facing adapter.
        let up_axis = if self.emitter || self.axis_xz {
            Vec3::UP
        } else {
            camera_up
        };
        let forward = normalize(Vec3::sub(&self.target, &center));
        let right = normalize(if self.emitter && self.axis_xz {
            Vec3::cross(&forward, &up_axis)
        } else {
            Vec3::cross(&up_axis, &forward)
        });
        let up = if self.axis_xz {
            up_axis
        } else {
            normalize(normalize(Vec3::cross(&forward, &right)))
        };
        // The detached node's frame conversion is identity, but the draw adapters
        // still normalize the axes after conversion.
        let right = normalize(right);
        let forward = normalize(forward);
        let right = if self.emitter && self.axis_xz {
            normalize(right)
        } else {
            right
        };
        let forward = if self.emitter || !self.axis_xz {
            normalize(forward)
        } else {
            forward
        };
        if self.emitter {
            // 0x642630 scales before spinning; 0x641fe0 scales afterward.
            let up = if self.face_point {
                Vec3::scalar_mul(-1.0, &forward)
            } else {
                up
            };
            (
                Vec3::scalar_mul(
                    size[0],
                    &Vec3::add(&Vec3::scalar_mul(cos, &right), &Vec3::scalar_mul(sin, &up)),
                ),
                Vec3::scalar_mul(
                    size[1],
                    &Vec3::sub(&Vec3::scalar_mul(cos, &up), &Vec3::scalar_mul(sin, &right)),
                ),
            )
        } else {
            (
                Vec3::add(
                    &Vec3::scalar_mul(cos * size[0], &right),
                    &Vec3::scalar_mul(sin * size[1], &up),
                ),
                if self.face_point {
                    if self.axis_xz {
                        forward
                    } else {
                        Vec3::scalar_mul(-1.0, &forward)
                    }
                } else {
                    Vec3::sub(
                        &Vec3::scalar_mul(cos * size[1], &up),
                        &Vec3::scalar_mul(sin * size[0], &right),
                    )
                },
            )
        }
    }
}

fn update_particle_quad_mesh(
    entity: &ComRc<IEntity>,
    particles: &[LiveParticle],
    capacity: usize,
    cam_right: Vec3,
    cam_up: Vec3,
    facing: Option<PointParticleFacing>,
    alpha_auto_gradual: bool,
    render_frame: Option<&ParticleRenderFrame>,
) {
    if particles.is_empty() {
        entity.set_visible(false);
        return;
    }
    entity.set_visible(true);
    let Some(rc) = entity.get_rendering_component() else {
        return;
    };
    let Some(ro) = rc.render_objects().first() else {
        return;
    };
    ro.as_dyn().update_vertices(&|mut vb| {
        let n = particles.len().min(capacity);
        for (i, p) in particles.iter().take(n).enumerate() {
            let size = particle_size(p);
            let rgba = particle_rgba(p, alpha_auto_gradual);
            let center = particle_world_position(p, render_frame);
            let (right, up, [half_w, half_h]) =
                if let Some(ParticleRenderFrame::Strip(frame)) = render_frame {
                    let (right, up) = point_strip_axes(frame, size, p.rot2d);
                    (right, up, [0.5, 0.5])
                } else if let Some(facing) = facing {
                    let (right, up) = facing.axes(center, size, p.rot2d, cam_up);
                    (right, up, [0.5, 0.5])
                } else {
                    let (sin, cos) = p.rot2d.sin_cos();
                    (
                        Vec3::new(
                            cam_right.x * cos + cam_up.x * sin,
                            cam_right.y * cos + cam_up.y * sin,
                            cam_right.z * cos + cam_up.z * sin,
                        ),
                        Vec3::new(
                            cam_up.x * cos - cam_right.x * sin,
                            cam_up.y * cos - cam_right.y * sin,
                            cam_up.z * cos - cam_right.z * sin,
                        ),
                        size.map(|side| side * 0.5),
                    )
                };
            write_quad_vertices(
                &mut vb,
                i,
                center,
                half_w,
                half_h,
                pack_argb_f32(rgba),
                right,
                up,
            );
        }
        for i in n..capacity {
            clear_quad_vertices(&mut vb, i);
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn update_billboard_quad_mesh(
    entity: &ComRc<IEntity>,
    capacity: usize,
    visible: bool,
    parent: &Mat44,
    world_pos: Vec3,
    spec: &EftBillboard,
    scale: Vec3,
    roll_deg: f32,
    color_rgba: [f32; 4],
    clones: &[EftRumpSample],
    facing: impl Fn(Vec3) -> (Vec3, Vec3),
) {
    let show_source = visible;
    if capacity == 0 || (!show_source && !clones.iter().any(|sample| sample.argb >> 24 != 0)) {
        entity.set_visible(false);
        return;
    }
    entity.set_visible(true);
    let Some(rc) = entity.get_rendering_component() else {
        return;
    };
    let Some(source) = rc.render_objects().first() else {
        return;
    };
    let write =
        |draw: &radiance::rendering::RenderObjectHandle, frame: &Mat44, pos, roll, scale, argb| {
            draw.as_dyn().update_vertices(&|mut vb| {
                let (right, up) = parented_billboard_basis(frame, facing(pos), roll, scale);
                let half_h = spec.height * 0.5;
                let center = if spec.bottom_anchored {
                    Vec3::add(&pos, &Vec3::scalar_mul(half_h, &up))
                } else {
                    pos
                };
                write_quad_vertices(
                    &mut vb,
                    0,
                    center,
                    spec.width * 0.5,
                    half_h,
                    argb,
                    right,
                    up,
                );
            });
        };
    if show_source {
        write(
            source,
            parent,
            world_pos,
            roll_deg,
            scale,
            pack_argb_f32(color_rgba),
        );
    } else {
        source
            .as_dyn()
            .update_vertices(&|mut vb| clear_quad_vertices(&mut vb, 0));
    }
    let clone_scale = Vec3::new(spec.scale_width, spec.scale_height, 1.0);
    for (slot, draw) in rc.render_objects().iter().skip(1).enumerate() {
        if let Some(sample) = clones
            .iter()
            .find(|sample| sample.slot == slot && sample.argb >> 24 != 0)
        {
            let pos = transform_particle_point(&sample.frame, Vec3::new(0.0, 0.0, 0.0));
            write(
                draw,
                &sample.frame,
                pos,
                spec.rotate[0],
                clone_scale,
                sample.argb,
            );
        } else {
            draw.as_dyn()
                .update_vertices(&|mut vb| clear_quad_vertices(&mut vb, 0));
        }
    }
}

fn billboard_basis(
    right: Vec3,
    up: Vec3,
    roll_deg: f32,
    scale_x: f32,
    scale_y: f32,
) -> (Vec3, Vec3) {
    let (sin, cos) = roll_deg.to_radians().sin_cos();
    // The original applies local Z roll, then XY scale, then the camera-facing frame.
    let in_plane = |horizontal: f32, vertical: f32| {
        Vec3::new(
            right.x * horizontal + up.x * vertical,
            right.y * horizontal + up.y * vertical,
            right.z * horizontal + up.z * vertical,
        )
    };
    (
        in_plane(cos * scale_x, sin * scale_y),
        in_plane(-sin * scale_x, cos * scale_y),
    )
}

fn cylinder_quad_count(cylinder: &EftCylinder) -> usize {
    if !(3..=128).contains(&cylinder.sides) {
        return 0;
    }
    cylinder.sides as usize * if cylinder.star { 4 } else { 1 }
}

#[allow(clippy::too_many_arguments)]
fn update_cylinder_quad_mesh(
    entity: &ComRc<IEntity>,
    visible: bool,
    capacity: usize,
    texture_dims: (u32, u32),
    frame: &Mat44,
    cylinder: &EftCylinder,
    color_rgba: [f32; 4],
    clones: &[EftRumpSample],
) {
    let segments = cylinder_quad_count(cylinder);
    let show_source = visible;
    if segments == 0
        || capacity < segments
        || (!show_source && !clones.iter().any(|sample| sample.argb >> 24 != 0))
    {
        entity.set_visible(false);
        return;
    }
    entity.set_visible(true);
    let Some(rc) = entity.get_rendering_component() else {
        return;
    };
    let (upper_y, lower_y) = if cylinder.centered {
        (cylinder.height * 0.5, cylinder.height * -0.5)
    } else {
        (cylinder.height, 0.0)
    };
    // Star mode walks twice the authored arc at half the normal angular step.
    let arc_steps = if cylinder.star {
        segments / 2
    } else {
        segments
    } as f64;
    let step =
        (f64::from(cylinder.angle) * f64::from(std::f32::consts::PI / 180.0) / arc_steps) as f32;
    let (half_u, half_v) = match texture_dims {
        (0, _) | (_, 0) => (0.0, 0.0),
        (width, height) => (0.5 / width as f32, 0.5 / height as f32),
    };
    let write_ring = |draw: &radiance::rendering::RenderObjectHandle,
                      geometry: Option<(&Mat44, u32)>| {
        draw.as_dyn().update_vertices(&|mut vb| {
            let Some((frame, argb)) = geometry else {
                for quad in 0..segments {
                    clear_quad_vertices(&mut vb, quad);
                }
                return;
            };
            for i in 0..segments {
                for corner in 0..4 {
                    let pair = i + corner / 2;
                    let upper = corner % 2 == 0;
                    let inset = cylinder.star && pair % 2 != 0;
                    let (sin, cos) = f64::from(pair as f32 * step).sin_cos();
                    let (radius, y) = if upper {
                        (cylinder.top_radius, upper_y)
                    } else {
                        (cylinder.bottom_radius, lower_y)
                    };
                    let radius = f64::from(radius)
                        - if inset {
                            f64::from(cylinder.shrink_size)
                        } else {
                            0.0
                        };
                    let pos = Vec3::new(
                        (f64::from(cos as f32) * radius) as f32,
                        y,
                        (f64::from(sin as f32) * radius) as f32,
                    );
                    let along = pair as f64 / arc_steps;
                    let across = if upper { 0.0 } else { 1.0 };
                    let uv = if cylinder.star && upper && !inset {
                        // Unshrunken upper vertices keep this UV in both orientations.
                        Vec2::new(0.0, along as f32)
                    } else if cylinder.flip_uv {
                        Vec2::new(half_u + across, (f64::from(half_v) + along) as f32)
                    } else {
                        Vec2::new((f64::from(half_u) + along) as f32, half_v + across)
                    };
                    let vi = i * 4 + corner;
                    vb.set_component(vi, VertexComponents::POSITION, |p: &mut Vec3| {
                        *p = transform_particle_point(frame, pos);
                    });
                    vb.set_component(vi, VertexComponents::TEXCOORD, |out: &mut Vec2| *out = uv);
                    vb.set_component(vi, VertexComponents::DIFFUSE_ARGB, |col: &mut u32| {
                        *col = argb;
                    });
                }
            }
        });
    };
    if let Some(source) = rc.render_objects().first() {
        write_ring(
            source,
            show_source.then(|| (frame, pack_argb_f32(color_rgba))),
        );
    }
    for (slot, draw) in rc.render_objects().iter().skip(1).enumerate() {
        let sample = clones
            .iter()
            .find(|sample| sample.slot == slot && sample.argb >> 24 != 0);
        write_ring(draw, sample.map(|sample| (&sample.frame, sample.argb)));
    }
}

fn strip_quad_count(spec: &EftStrip) -> usize {
    if spec.cylinder_creator {
        let points = i64::from(spec.cylinder_border_count) * i64::from(spec.cylinder_loop_count);
        // Reject oversized geometry rather than changing the authored spiral.
        if spec.width > 0.0
            && spec.cylinder_border_count > 0
            && spec.cylinder_loop_count > 0
            && (2..=32_768).contains(&points)
        {
            points as usize - 1
        } else {
            0
        }
    } else if !spec.straight_creator {
        0
    } else {
        1
    }
}

fn cylinder_strip_points(spec: &EftStrip, segments: usize) -> impl Iterator<Item = Vec3> {
    let borders = spec.cylinder_border_count as usize;
    let tau = f64::from(std::f32::consts::TAU);
    let angular_step = (tau / borders as f64) as f32;
    let vertical_step =
        (f64::from(spec.height) / f64::from(spec.cylinder_loop_count) / borders as f64) as f32;
    let slope = ((f64::from(spec.cylinder_top_radius) - f64::from(spec.cylinder_bottom_radius))
        / f64::from(spec.height)) as f32;
    let mut y = 0.0_f32;
    (0..=segments).map(move |i| {
        let angle = (f64::from(angular_step) * (i % borders) as f64) as f32;
        let (sin, cos) = f64::from(angle).sin_cos();
        y += vertical_step;
        let radius = f64::from(spec.cylinder_bottom_radius) + f64::from(slope) * f64::from(y);
        Vec3::new(
            (radius * f64::from(cos as f32)) as f32,
            y,
            (radius * f64::from(sin as f32)) as f32,
        )
    })
}

const MAX_QUAD_RUMP_COPIES: usize = 128;

fn strip_supports_rump(spec: &EftStrip) -> bool {
    spec.straight_creator && !spec.cylinder_creator && spec.straight_atlas.is_none()
}

fn strip_local_frame(spec: &EftStrip, position: Vec3, rotate: Vec3, scale: Vec3) -> Mat44 {
    if spec.rotate_before_scale {
        let zero = Vec3::new(0.0, 0.0, 0.0);
        let translation_scale = particle_emitter_matrix(position, zero, scale);
        let rotation = particle_emitter_matrix(zero, rotate, Vec3::new(1.0, 1.0, 1.0));
        Mat44::multiplied(&translation_scale, &rotation)
    } else {
        particle_emitter_matrix(position, rotate, scale)
    }
}

#[derive(Default)]
struct EftRumpTrail {
    elapsed: f32,
    next_slot: usize,
    samples: Vec<EftRumpSample>,
    clumps: Vec<EftRumpClump>,
}

struct EftRumpClump {
    entity: ComRc<IEntity>,
    color: ClumpColorModel,
    key: String,
    slot: usize,
}

impl EftRumpClump {
    fn prepare(&self, frame: Mat44, color: [f32; 4]) -> bool {
        let [_, r, g, b] = pack_argb_f32(color).to_be_bytes();
        self.entity.transform().borrow_mut().set_matrix(frame);
        mark_clump_frame(Some(&self.entity));
        if self.color.set_color(Some([r, g, b, 0])) {
            true
        } else {
            log::warn!("EFT afterimage '{}' lost material color support", self.key);
            false
        }
    }
}

struct EftRumpSample {
    frame: Mat44,
    slot: usize,
    age: f32,
    source_argb: u32,
    argb: u32,
}

impl EftRumpTrail {
    fn start_clumps(
        &self,
        count: usize,
        authored_frame: Mat44,
        color: [f32; 4],
        order: &Cell<u64>,
        owner: Option<&Rc<()>>,
    ) {
        for copy in self.clumps.iter().take(count) {
            // Unfilled clones are detached and shown before their first capture.
            if copy.prepare(authored_frame, color) {
                set_clump_draw_order(&copy.entity, take_eft_draw_order(order), owner, None);
                copy.entity.set_visible(true);
            }
        }
    }

    fn reset(&mut self) {
        self.elapsed = 0.0;
        self.next_slot = 0;
        self.samples.clear();
        for copy in &self.clumps {
            copy.entity.set_visible(false);
        }
    }

    fn publish_clumps(&self) {
        for sample in &self.samples {
            let Some(copy) = self.clumps.get(sample.slot) else {
                continue;
            };
            let [a, r, g, b] = sample.argb.to_be_bytes();
            let tinted = copy.color.set_color(Some([r, g, b, a.min(254)]));
            copy.entity.set_visible(tinted);
        }
    }

    fn sample_due(&mut self, dt: f32, fps: f32) -> bool {
        let elapsed = self.elapsed + dt;
        if elapsed > 1.0_f32 / fps {
            self.elapsed = 0.0;
            true
        } else {
            self.elapsed = elapsed;
            false
        }
    }

    fn advance(
        &mut self,
        dt: f32,
        fps: f32,
        life: f32,
        max_count: usize,
        check_change: bool,
        capture: impl FnOnce() -> (Mat44, u32),
    ) {
        let capacity = max_count.min(if self.clumps.is_empty() {
            MAX_QUAD_RUMP_COPIES
        } else {
            self.clumps.len()
        });
        if capacity == 0 || life < 0.0 {
            return;
        }
        let next = self.sample_due(dt, fps).then(capture);
        if let Some((frame, argb)) = next
            && (!check_change
                || self.samples.first().is_none_or(|previous| {
                    // The native affine frame test excludes matrix padding and alpha.
                    (previous.source_argb ^ argb) & 0x00ff_ffff != 0
                        || (0..3).any(|row| {
                            (0..4).any(|col| {
                                (f64::from(previous.frame[row][col]) - f64::from(frame[row][col]))
                                    .abs()
                                    >= f64::from(0.01_f32)
                            })
                        })
                }))
        {
            // Native takes the final clone in its preallocated rank list, then moves it to the front.
            let slot = (self.next_slot + capacity - 1) % capacity;
            self.next_slot = slot;
            if let Some(copy) = self.clumps.get(slot) {
                copy.entity.transform().borrow_mut().set_matrix(frame);
                mark_clump_frame(Some(&copy.entity));
            }
            if self.samples.len() == capacity {
                self.samples.pop();
            }
            self.samples.insert(
                0,
                EftRumpSample {
                    frame,
                    slot,
                    age: 0.0,
                    source_argb: argb,
                    argb: 0,
                },
            );
        }
        let clone_count = capacity as f32;
        for (rank, sample) in self.samples.iter_mut().enumerate() {
            sample.age = (sample.age + dt).min(life);
            let rank_alpha = 1.0 - rank as f32 / clone_count;
            let life_alpha = if life == 0.0 {
                0.0
            } else {
                1.0 - sample.age / life
            };
            let alpha = (rank_alpha * life_alpha * (sample.source_argb >> 24) as f32) as u32;
            sample.argb = (sample.source_argb & 0x00ff_ffff) | (alpha << 24);
        }
    }
}

fn strip_cull_mode(spec: &EftStrip) -> CullMode {
    match spec.cull_mode {
        1 => CullMode::Front,
        2 => CullMode::Back,
        _ => CullMode::None,
    }
}

pub(in crate::openpal4) const PARTICLE_PASS: u8 = 10;
pub(in crate::openpal4) const CYLINDER_PASS: u8 = 7;
const WORLD_CLUMP_PASS: u8 = 8;
pub(in crate::openpal4) const FINAL_PASS: u8 = u8::MAX;
pub(in crate::openpal4) const THUNDER_PASS: u8 = 2;

fn eft_draw_pass(kind: &EftObjectKind) -> Option<u8> {
    const BILLBOARD_PASS: u8 = 3;
    const SEQUENCE_ANIM_PASS: u8 = 4;
    const PARTICLE_BEFORE_CLUMP_PASS: u8 = 5;
    const STRIP_PASS: u8 = 6;
    const DYNAMIC_STRIP_PASS: u8 = 9;
    let (ordinary, render_last) = match kind {
        EftObjectKind::Thunder(_) => (THUNDER_PASS, false),
        EftObjectKind::Billboard(spec) => (BILLBOARD_PASS, spec.render_last),
        EftObjectKind::SequenceAnim(spec) => (SEQUENCE_ANIM_PASS, spec.render_last),
        EftObjectKind::Particle(spec) => (
            if spec.render_before_clump {
                PARTICLE_BEFORE_CLUMP_PASS
            } else {
                PARTICLE_PASS
            },
            false,
        ),
        EftObjectKind::Strip(spec) => (STRIP_PASS, spec.render_last),
        EftObjectKind::Cylinder(_) => (CYLINDER_PASS, false),
        EftObjectKind::DynamicStrip(_) => (DYNAMIC_STRIP_PASS, false),
        _ => return None,
    };
    Some(if render_last { FINAL_PASS } else { ordinary })
}

pub(in crate::openpal4) fn register_eft_draws(
    rendering: &RenderingComponent,
    pass: u8,
    draws: std::ops::Range<usize>,
    next_order: &Cell<u64>,
) {
    for index in draws {
        rendering.set_transparent_order(index, (pass, take_eft_draw_order(next_order)));
    }
}

fn take_eft_draw_order(next_order: &Cell<u64>) -> u64 {
    let order = next_order.get();
    next_order.set(order + 1);
    order
}

struct ClumpDrawRegistration<'a> {
    order: u64,
    owner: Option<&'a Rc<()>>,
    clip_distance: Option<&'a Rc<Cell<f32>>>,
}

fn set_clump_draw_order(
    entity: &ComRc<IEntity>,
    order: u64,
    owner: Option<&Rc<()>>,
    clip_distance: Option<&Rc<Cell<f32>>>,
) {
    update_clump_draw_order(
        entity,
        Some(&ClumpDrawRegistration {
            order,
            owner,
            clip_distance,
        }),
    );
}

fn mark_clump_frame(entity: Option<&ComRc<IEntity>>) {
    if let Some(entity) = entity {
        entity.inner::<CoreEntity>().mark_deferred_frame();
    }
}

fn update_clump_draw_order(
    entity: &ComRc<IEntity>,
    registration: Option<&ClumpDrawRegistration<'_>>,
) {
    if let Some(rendering) = entity.get_rendering_component() {
        if let Some(registration) = registration {
            let sphere = entity
                .get_component(IStaticMeshComponent::uuid())
                .and_then(|component| component.inner::<StaticMeshComponent>().model_sphere())
                .or_else(|| {
                    entity
                        .get_component(ISkinnedMeshComponent::uuid())
                        .and_then(|component| {
                            component.inner::<SkinnedMeshComponent>().model_sphere()
                        })
                });
            let key = (WORLD_CLUMP_PASS, registration.order);
            let core_entity = entity.inner::<CoreEntity>();
            if let Some(sphere) = sphere {
                core_entity.set_deferred_atomic(key, sphere);
                core_entity.set_deferred_queue_owner(registration.owner);
                core_entity.set_deferred_clip_distance(registration.clip_distance);
            } else {
                core_entity.clear_deferred_atomic();
                for index in 0..rendering.render_objects().len() {
                    rendering.set_transparent_order(index, key);
                }
            }
        } else {
            entity.inner::<CoreEntity>().clear_deferred_atomic();
            for index in 0..rendering.render_objects().len() {
                rendering.clear_transparent_order(index);
            }
        }
    }
    for child in entity.children() {
        update_clump_draw_order(&child, registration);
    }
}

fn stop_rump_trail(kind: &EftObjectKind, obj: &mut EftObjectRuntime) {
    let quads_per_copy = match kind {
        EftObjectKind::Cylinder(cylinder) => cylinder_quad_count(cylinder),
        _ => 1,
    };
    if let Some(entity) = &obj.quad_entity
        && let Some(rendering) = entity.get_rendering_component()
    {
        for (index, copy) in rendering.render_objects().iter().enumerate().skip(1) {
            if rendering.transparent_order(index).is_some() || !obj.rump.samples.is_empty() {
                rendering.clear_transparent_order(index);
                copy.as_dyn().update_vertices(&|mut vb| {
                    for quad in 0..quads_per_copy {
                        clear_quad_vertices(&mut vb, quad);
                    }
                });
            }
        }
        if !obj.rump.samples.is_empty() {
            entity.set_visible(obj.visible);
        }
    }
    for copy in &obj.rump.clumps {
        update_clump_draw_order(&copy.entity, None);
    }
    obj.rump.reset();
}

fn register_instance_sources(
    inst: &mut ActiveEftInstance,
    next_draw_order: &Cell<u64>,
    next_particle_order: &Cell<u64>,
) {
    for (def, object) in inst.effect.objects.iter().zip(&mut inst.objects) {
        object.particle_order = register_source(
            &def.kind,
            object.quad_entity.as_ref(),
            next_draw_order,
            next_particle_order,
        );
        if let Some(child) = &mut object.sub_instance {
            register_instance_sources(child, next_draw_order, next_particle_order);
        }
    }
}

fn register_source(
    kind: &EftObjectKind,
    quad: Option<&ComRc<IEntity>>,
    next_draw_order: &Cell<u64>,
    next_particle_order: &Cell<u64>,
) -> u64 {
    let particle_order = if matches!(kind, EftObjectKind::Particle(_)) {
        let order = next_particle_order.get();
        next_particle_order.set(order + 1);
        order
    } else {
        0
    };
    if let Some(pass) = eft_draw_pass(kind)
        && let Some(rendering) = quad.and_then(|entity| entity.get_rendering_component())
    {
        if pass == PARTICLE_PASS {
            rendering.set_transparent_order(0, (pass, particle_order));
        } else {
            register_eft_draws(&rendering, pass, 0..1, next_draw_order);
        }
    }
    particle_order
}

fn update_strip_quad_mesh(
    entity: &ComRc<IEntity>,
    visible: bool,
    capacity: usize,
    spec: &EftStrip,
    frame: &Mat44,
    color_rgba: [f32; 4],
    uv_rect: [f32; 4],
    clones: &[EftRumpSample],
) {
    let show_source = visible;
    let spiral_segments = if spec.cylinder_creator {
        strip_quad_count(spec)
    } else {
        0
    };
    if capacity == 0
        || (spec.cylinder_creator && spiral_segments == 0)
        || (!show_source && !clones.iter().any(|sample| sample.argb >> 24 != 0))
    {
        entity.set_visible(false);
        return;
    }
    entity.set_visible(true);
    let Some(rc) = entity.get_rendering_component() else {
        return;
    };
    let Some(ro) = rc.render_objects().first() else {
        return;
    };
    let argb = pack_argb_f32(color_rgba);
    if !spec.cylinder_creator {
        let [u0, v0, u1, v1] = uv_rect;
        let half_w = spec.width * 0.5;
        let bottom = if spec.bottom_anchored {
            0.0
        } else {
            -spec.height * 0.5
        };
        let top = bottom + spec.height;
        let corners = [
            (-half_w, top, u0, v0),
            (half_w, top, u1, v0),
            (-half_w, bottom, u0, v1),
            (half_w, bottom, u1, v1),
        ];
        let write = |draw: &radiance::rendering::RenderObjectHandle,
                     geometry: Option<(&Mat44, u32)>| {
            draw.as_dyn().update_vertices(&|mut vb| {
                let Some((frame, argb)) = geometry else {
                    clear_quad_vertices(&mut vb, 0);
                    return;
                };
                for (index, (x, y, u, v)) in corners.into_iter().enumerate() {
                    vb.set_component(index, VertexComponents::POSITION, |p: &mut Vec3| {
                        *p = transform_particle_point(frame, Vec3::new(x, y, 0.0));
                    });
                    vb.set_component(index, VertexComponents::DIFFUSE_ARGB, |col: &mut u32| {
                        *col = argb;
                    });
                    vb.set_component(index, VertexComponents::TEXCOORD, |uv: &mut Vec2| {
                        *uv = if spec.flip_uv {
                            Vec2::new(v, u)
                        } else {
                            Vec2::new(u, v)
                        };
                    });
                }
            });
        };
        write(ro, show_source.then_some((frame, argb)));
        for (slot, draw) in rc.render_objects().iter().skip(1).enumerate() {
            let sample = clones
                .iter()
                .find(|sample| sample.slot == slot && sample.argb >> 24 != 0);
            write(draw, sample.map(|sample| (&sample.frame, sample.argb)));
        }
    } else {
        ro.as_dyn().update_vertices(&|mut vb| {
            let half_width = spec.width * 0.5;
            let mut points = cylinder_strip_points(spec, spiral_segments);
            let mut start = points.next().unwrap();
            for (i, end) in points.take(capacity).enumerate() {
                let t0 = i as f32 / spiral_segments as f32;
                let t1 = (i + 1) as f32 / spiral_segments as f32;
                let local_corners = [
                    Vec3::new(start.x, start.y + half_width, start.z),
                    Vec3::new(end.x, end.y + half_width, end.z),
                    Vec3::new(start.x, start.y - half_width, start.z),
                    Vec3::new(end.x, end.y - half_width, end.z),
                ];
                start = end;
                let uvs = if spec.flip_uv {
                    [
                        Vec2::new(0.0, t0),
                        Vec2::new(0.0, t1),
                        Vec2::new(1.0, t0),
                        Vec2::new(1.0, t1),
                    ]
                } else {
                    [
                        Vec2::new(t0, 0.0),
                        Vec2::new(t1, 0.0),
                        Vec2::new(t0, 1.0),
                        Vec2::new(t1, 1.0),
                    ]
                };
                for c in 0..4 {
                    let vi = i * 4 + c;
                    vb.set_component(vi, VertexComponents::POSITION, |p: &mut Vec3| {
                        *p = transform_particle_point(frame, local_corners[c]);
                    });
                    vb.set_component(vi, VertexComponents::DIFFUSE_ARGB, |col: &mut u32| {
                        *col = argb;
                    });
                    vb.set_component(vi, VertexComponents::TEXCOORD, |uv: &mut Vec2| {
                        *uv = uvs[c];
                    });
                }
            }
        });
    }
}

#[derive(Default)]
struct EftDynamicStripTrail {
    texture_missing: bool,
    samples: Vec<([Vec3; 2], f32)>,
    // The native movement baseline survives expiration of the last sample.
    last_endpoints: Option<[Vec3; 2]>,
    uv_inset: [f32; 2],
    cadence_elapsed: f32,
    allocate_mesh:
        Option<Box<dyn Fn(usize) -> Result<RenderingComponent, Box<dyn std::error::Error>>>>,
}

fn dynamic_strip_has_dimensions(spec: &EftDynamicStrip) -> bool {
    spec.width > 0.0 && spec.life > 0.0
}

impl EftDynamicStripTrail {
    fn new((width, height): (u32, u32)) -> Self {
        Self {
            uv_inset: [0.5 / width as f32, 0.5 / height as f32],
            ..Self::default()
        }
    }

    fn update(&mut self, emit: bool, frame: &Mat44, spec: &EftDynamicStrip, dt: f32) {
        if self.texture_missing || !dynamic_strip_has_dimensions(spec) {
            return;
        }
        let endpoints = || {
            let half_width = spec.width * 0.5;
            [-half_width, half_width]
                .map(|x| transform_particle_point(frame, Vec3::new(x, 0.0, 0.0)))
        };
        if self.last_endpoints.is_none() {
            let first = endpoints();
            self.last_endpoints = Some(first);
            self.samples.push((first, spec.life));
        }
        self.age_samples(dt);
        if spec.fps != 0 {
            let period = (1.0 / f64::from(spec.fps)) as f32;
            self.cadence_elapsed += dt;
            if self.cadence_elapsed < period {
                return;
            }
            self.cadence_elapsed = 0.0;
        }
        if !emit {
            return;
        }
        self.append_if_moved(endpoints(), spec.life);
    }

    fn age_samples(&mut self, dt: f32) {
        self.samples.retain_mut(|(_, remaining)| {
            *remaining -= dt;
            *remaining > 0.0
        });
    }

    fn append_if_moved(&mut self, endpoints: [Vec3; 2], life: f32) {
        const ENDPOINT_EPSILON: f32 = 0.0001;
        // The native test rounds the interval around the current endpoint,
        // so an endpoint exactly on either bound admits a sample.
        if let Some(previous) = self.last_endpoints
            && previous.into_iter().zip(endpoints).all(|(old, new)| {
                [old.x, old.y, old.z]
                    .into_iter()
                    .zip([new.x, new.y, new.z])
                    .all(|(old, new)| new - ENDPOINT_EPSILON < old && old < new + ENDPOINT_EPSILON)
            })
        {
            return;
        }
        self.last_endpoints = Some(endpoints);
        self.samples.push((endpoints, life));
    }

    fn grow_mesh(&self, entity: &ComRc<IEntity>, capacity: &mut usize, endpoints_only: bool) {
        let needed = self.samples.len().saturating_sub(1);
        if !endpoints_only
            && needed > *capacity
            && let Some(allocate) = &self.allocate_mesh
        {
            let new_capacity = needed.next_power_of_two();
            let rendering = match allocate(new_capacity) {
                Ok(rendering) => rendering,
                Err(error) => {
                    log::warn!("PAL4: grow trail mesh {}: {error}", entity.name());
                    return;
                }
            };
            if let Some(order) = entity
                .get_rendering_component()
                .and_then(|current| current.transparent_order(0))
            {
                rendering.set_transparent_order(0, order);
            }
            entity.set_rendering_component(Some(Rc::new(rendering)));
            *capacity = new_capacity;
        }
    }
}

fn update_dynamic_strip_quad_mesh(
    entity: &ComRc<IEntity>,
    trail: &EftDynamicStripTrail,
    capacity: usize,
    spec: &EftDynamicStrip,
    color_rgba: [f32; 4],
) {
    update_strip_history_mesh(
        entity,
        trail,
        capacity,
        spec.sample_ends_only,
        spec.life,
        pack_argb_f32(color_rgba),
    );
}

fn update_strip_history_mesh(
    entity: &ComRc<IEntity>,
    trail: &EftDynamicStripTrail,
    capacity: usize,
    endpoints_only: bool,
    life: f32,
    argb: u32,
) {
    let max_segments = if endpoints_only {
        capacity.min(1)
    } else {
        capacity
    };
    let sample_count = trail.samples.len();
    let seg_count = sample_count.saturating_sub(1).min(max_segments);
    if seg_count == 0 {
        entity.set_visible(false);
        return;
    }
    entity.set_visible(true);
    let Some(rc) = entity.get_rendering_component() else {
        return;
    };
    let Some(ro) = rc.render_objects().first() else {
        return;
    };
    let alpha = (argb >> 24) as f32;
    let reciprocal_life = 1.0 / life;
    let rgb = argb & 0x00ff_ffff;
    let color = |remaining| {
        let alpha = native_ftol_i32(f64::from((alpha * remaining) * reciprocal_life)) as u8;
        rgb | (u32::from(alpha) << 24)
    };
    let [u_inset, v_inset] = trail.uv_inset;
    let step = 1.0_f32 / seg_count as f32;
    let u = |i| (u_inset + i as f32 * step).min(1.0);

    ro.as_dyn().update_vertices(&|mut vb| {
        for i in 0..capacity {
            if i >= seg_count {
                clear_quad_vertices(&mut vb, i);
                continue;
            }
            let ([left0, right0], remaining0) = trail.samples[sample_count - 1 - i];
            let next = if endpoints_only {
                0
            } else {
                sample_count - 2 - i
            };
            let ([left1, right1], remaining1) = trail.samples[next];
            let col0 = color(remaining0);
            let col1 = color(remaining1);
            let u0 = u(i);
            let u1 = u(i + 1);
            let corners = [
                (left0, col0, Vec2::new(u0, v_inset)),
                (left1, col1, Vec2::new(u1, v_inset)),
                (right0, col0, Vec2::new(u0, 1.0)),
                // The native writer reuses the newer sample's color on this edge.
                (right1, col0, Vec2::new(u1, 1.0)),
            ];
            for (c, (pos, argb, uv)) in corners.into_iter().enumerate() {
                let vi = i * 4 + c;
                vb.set_component(vi, VertexComponents::POSITION, |p: &mut Vec3| {
                    *p = pos;
                });
                vb.set_component(vi, VertexComponents::DIFFUSE_ARGB, |col: &mut u32| {
                    *col = argb;
                });
                vb.set_component(vi, VertexComponents::TEXCOORD, |t: &mut Vec2| {
                    *t = uv;
                });
            }
        }
    });
}

struct EftSequencePlayback {
    atlas_missing: bool,
    grid: (i32, i32),
    uv_step: (f32, f32),
    cell: Option<(i32, i32)>,
    elapsed: f32,
}

impl Default for EftSequencePlayback {
    fn default() -> Self {
        Self {
            atlas_missing: false,
            grid: (1, 1),
            uv_step: (1.0, 1.0),
            cell: None,
            elapsed: 0.0,
        }
    }
}

impl EftSequencePlayback {
    fn sequence_anim_period(&self, fps: i32) -> Option<f32> {
        (!self.atlas_missing && fps >= 0).then(|| (1.0 / f64::from(fps)) as f32)
    }

    fn from_atlas((width, height): (u32, u32), [cell_width, cell_height]: [f32; 2]) -> Self {
        let (width, height) = (width.max(1) as f32, height.max(1) as f32);
        let grid = (
            native_ftol_i32(f64::from(width / cell_width)),
            native_ftol_i32(f64::from(height / cell_height)),
        );
        Self {
            grid,
            uv_step: (cell_width / width, cell_height / height),
            ..Self::default()
        }
    }

    fn advance(&mut self, dt: f32, period: f32) {
        // RenderWare startup sets x87 precision to 24 bits before this add.
        let elapsed = self.elapsed + dt;
        if elapsed >= period {
            let bottom_row = self.grid.1.wrapping_sub(1);
            let (mut col, mut row) = self.cell.unwrap_or((0, bottom_row));
            col = col.wrapping_add(1);
            if col >= self.grid.0 {
                col = 0;
                row = row.wrapping_sub(1);
                if row < 0 {
                    row = bottom_row;
                }
            }
            self.cell = Some((col, row));
            self.elapsed = 0.0;
        } else {
            self.elapsed = elapsed;
        }
    }

    fn uv_rect(&self) -> [f32; 4] {
        let (col, row) = self.cell.unwrap_or((0, self.grid.1.wrapping_sub(1)));
        let (du, dv) = self.uv_step;
        // FILD reads exact cell indices; the multiply rounds before the add.
        let u0 = (f64::from(col) * f64::from(du)) as f32;
        let v0 = (f64::from(row) * f64::from(dv)) as f32;
        [u0, v0, u0 + du, v0 + dv]
    }
}

#[allow(clippy::too_many_arguments)]
fn update_sequence_anim_quad_mesh(
    entity: &ComRc<IEntity>,
    visible: bool,
    spec: &EftSequenceAnim,
    [u0, v0, u1, v1]: [f32; 4],
    parent: &Mat44,
    world_pos: Vec3,
    cur_scale: Vec3,
    roll_deg: f32,
    color_rgba: [f32; 4],
    (right, up): (Vec3, Vec3),
) {
    if !visible {
        entity.set_visible(false);
        return;
    }
    entity.set_visible(true);
    let Some(rc) = entity.get_rendering_component() else {
        return;
    };
    let Some(ro) = rc.render_objects().first() else {
        return;
    };
    let half_w = spec.sub_tex_width * 0.5;
    let half_h = spec.sub_tex_height * 0.5;
    let (right, up) = parented_billboard_basis(parent, (right, up), roll_deg, cur_scale);
    let center = if spec.bottom_anchored {
        Vec3::add(&world_pos, &Vec3::scalar_mul(half_h, &up))
    } else {
        world_pos
    };
    let argb = pack_argb_f32(color_rgba);
    let uvs = [
        Vec2::new(u0, v0),
        Vec2::new(u1, v0),
        Vec2::new(u0, v1),
        Vec2::new(u1, v1),
    ];
    ro.as_dyn().update_vertices(&|mut vb| {
        write_quad_vertices(&mut vb, 0, center, half_w, half_h, argb, right, up);
        for (c, uv) in uvs.into_iter().enumerate() {
            vb.set_component(c, VertexComponents::TEXCOORD, |t: &mut Vec2| {
                *t = uv;
            });
        }
    });
}

fn parented_billboard_basis(
    parent: &Mat44,
    (right, up): (Vec3, Vec3),
    roll_deg: f32,
    scale: Vec3,
) -> (Vec3, Vec3) {
    // Mat44::inversed only handles rigid frames. Use the linear inverse here,
    // since a nested effect can contain anisotropic scale and shear.
    let [x, y, z] = [Vec3::EAST, Vec3::UP, Vec3::new(0.0, 0.0, 1.0)]
        .map(|axis| transform_particle_vector(parent, axis));
    let rows = [
        Vec3::cross(&y, &z),
        Vec3::cross(&z, &x),
        Vec3::cross(&x, &y),
    ];
    let determinant = Vec3::dot(&x, &rows[0]);
    let to_local = |axis| {
        let [x, y, z] = rows.map(|row| Vec3::dot(&row, &axis) / determinant);
        Vec3::normalized(&Vec3::new(x, y, z))
    };
    let (right, up) = if determinant == 0.0 {
        (right, up)
    } else {
        (to_local(right), to_local(up))
    };
    let (right, up) = billboard_basis(right, up, roll_deg, scale.x, scale.y);
    (
        transform_particle_vector(parent, right),
        transform_particle_vector(parent, up),
    )
}

fn eye_facing_basis(
    axis_billboard: bool,
    world_pos: Vec3,
    camera: Option<EftCameraPose>,
    cam_right: Vec3,
    cam_up: Vec3,
) -> (Vec3, Vec3) {
    let up = if axis_billboard {
        Vec3::UP
    } else {
        camera.and_then(|view| view.up).unwrap_or(cam_up)
    };
    let Some(camera) = camera else {
        return (cam_right, up);
    };
    let toward_eye = Vec3::normalized(&Vec3::sub(&camera.eye, &world_pos));
    let right = Vec3::normalized(&Vec3::cross(&up, &toward_eye));
    let up = if axis_billboard {
        up
    } else {
        Vec3::normalized(&Vec3::cross(&toward_eye, &right))
    };
    (right, up)
}

fn resolve_thunder_end(
    spec: &EftThunder,
    targets: &[EftTarget],
    bound_t1: Option<&ComRc<IEntity>>,
    world: &Mat44,
    local: &Mat44,
) -> Vec3 {
    if spec.local_model {
        return transform_windows_eft_point(world, vec3_from(spec.target));
    }
    // The draw wrapper (0x61b590) samples again into a zero-initialized point.
    let live = bound_t1
        .filter(|_| spec.target_name == b"T1")
        .map(|entity| entity.transform().borrow().position());
    let point = live.unwrap_or_else(|| {
        targets
            .iter()
            .find(|target| target.name == spec.target_name)
            .map_or_else(Vec3::new_zeros, |target| vec3_from(target.position))
    });
    transform_windows_eft_point(&effect_world_to_modeling(world, local), point)
}

fn prepare_instance_draws<'a>(
    instance: &'a mut ActiveEftInstance,
    parent: &Mat44,
    eye: Vec3,
    clip_distance: f32,
    draws: &mut Vec<ThunderDraw<'a>>,
) {
    let clip = instance.effect.distance_clip > 0.0;
    for (object, def) in instance.objects.iter_mut().zip(&instance.effect.objects) {
        if let EftObjectKind::Thunder(spec) = &def.kind {
            let Some(order) = object
                .quad_entity
                .as_ref()
                .and_then(|entity| entity.get_rendering_component())
                .and_then(|component| component.transparent_order(0))
            else {
                continue;
            };
            let local = particle_emitter_matrix(object.cur_pos, object.cur_rot, object.cur_scale);
            let frame = Mat44::multiplied(parent, &local);
            draws.push(ThunderDraw {
                object,
                spec,
                order,
                source: transform_particle_point(&frame, Vec3::new_zeros()),
                target: resolve_thunder_end(
                    spec,
                    &instance.effect.targets,
                    instance.bound_t1.as_ref(),
                    &frame,
                    &local,
                ),
                clip,
            });
        } else if matches!(&def.kind, EftObjectKind::Particle(_)) {
            if let Some(entity) = &object.quad_entity {
                entity.set_visible(
                    object.visible
                        && !object.particles.is_empty()
                        && effect_within_clip(
                            clip,
                            transform_particle_point(parent, object.cur_pos),
                            eye,
                            clip_distance,
                        ),
                );
            }
        } else if matches!(&def.kind, EftObjectKind::DynamicStrip(_)) {
            if let Some(entity) = &object.quad_entity {
                let source = transform_particle_point(parent, object.cur_pos);
                entity.set_visible(
                    object.visible
                        && object.quad_capacity > 0
                        && object.trail.samples.len() >= 2
                        && effect_within_clip(clip, source, eye, clip_distance),
                );
            }
        } else if matches!(&def.kind, EftObjectKind::SequenceAnim(_)) {
            if let Some(entity) = &object.quad_entity
                && entity.visible()
                && !effect_within_clip(
                    clip,
                    transform_particle_point(parent, object.cur_pos),
                    eye,
                    clip_distance,
                )
            {
                entity.set_visible(false);
            }
        } else if matches!(
            &def.kind,
            EftObjectKind::Billboard(_) | EftObjectKind::Cylinder(_) | EftObjectKind::Strip(_)
        ) {
            if clip {
                clip_object_quad_draws(
                    object,
                    object
                        .visible
                        .then(|| transform_particle_point(parent, object.cur_pos)),
                    eye,
                    clip_distance,
                );
            }
        } else if object.sub_playing
            && let Some(child) = object.sub_instance.as_deref_mut()
        {
            let local = particle_emitter_matrix(object.cur_pos, object.cur_rot, object.cur_scale);
            prepare_instance_draws(
                child,
                &Mat44::multiplied(parent, &local),
                eye,
                clip_distance,
                draws,
            );
        }
    }
}

fn clip_object_quad_draws(
    object: &EftObjectRuntime,
    source: Option<Vec3>,
    eye: Vec3,
    distance: f32,
) {
    let Some(entity) = object
        .quad_entity
        .as_ref()
        .filter(|entity| entity.visible())
    else {
        return;
    };
    let Some(rendering) = entity.get_rendering_component() else {
        return;
    };
    let mut any_in_range = false;
    for (index, draw) in rendering.render_objects().iter().enumerate() {
        let origin = if index == 0 {
            source
        } else {
            object
                .rump
                .samples
                .iter()
                .find(|sample| sample.slot == index - 1 && sample.argb >> 24 != 0)
                .map(|sample| transform_particle_point(&sample.frame, Vec3::new_zeros()))
        };
        if let Some(origin) = origin {
            if effect_within_clip(true, origin, eye, distance) {
                any_in_range = true;
            } else {
                draw.as_dyn().update_vertices(&|mut vb| {
                    for quad in 0..vb.count() / 4 {
                        clear_quad_vertices(&mut vb, quad);
                    }
                });
            }
        }
    }
    entity.set_visible(any_in_range);
}

pub(in crate::openpal4) fn effect_within_clip(
    enabled: bool,
    source: Vec3,
    eye: Vec3,
    distance: f32,
) -> bool {
    if !enabled {
        return true;
    }
    let delta = Vec3::sub(&eye, &source);
    // The native gate adds the Z and Y squares before the X square.
    (delta.z * delta.z + delta.y * delta.y) + delta.x * delta.x <= distance * distance
}

fn rebuild_thunder_bolt_points(
    points: &mut Vec<[Vec3; 2]>,
    seed: &mut u32,
    start_world: Vec3,
    end_world: Vec3,
    eye: Vec3,
    spec: &EftThunder,
    segments: usize,
) {
    let direction = Vec3::sub(&end_world, &start_world);
    points.clear();
    let squared = direction.norm2();
    if !squared.is_finite() || squared <= 0.0 {
        return;
    }
    let length = eft_length_from_squared(squared);
    let axis = normalize_eft_direction_rounded(direction);
    let middle = Vec3::add(&start_world, &Vec3::scalar_mul(length * 0.5, &axis));
    // Setup renormalizes the axis for the basis, but keeps the first result for the midpoint.
    let axis = normalize_eft_direction_rounded(axis);
    let depth = normalize_eft_direction_rounded(Vec3::sub(&eye, &start_world));
    let side = normalize_eft_direction_rounded(Vec3::cross(&axis, &depth));
    build_thunder_rows(points, seed, spec, length, segments + 1);
    for point in points.iter_mut().flatten() {
        let x = Vec3::scalar_mul(point.x, &side);
        let y = Vec3::scalar_mul(point.y, &axis);
        let z = Vec3::scalar_mul(point.z, &depth);
        let rotated = Vec3::add(&Vec3::add(&x, &y), &z);
        *point = Vec3::add(&middle, &rotated);
    }
}

fn build_thunder_rows(
    rows: &mut Vec<[Vec3; 2]>,
    seed: &mut u32,
    spec: &EftThunder,
    length: f32,
    capacity: usize,
) {
    fn draw(seed: &mut u32, min: f32, max: f32, scale: f32) -> f32 {
        let draw = next_effect_rand(seed) as f32;
        (max - min) * draw * (scale / 32767.0) + min * scale
    }

    let min_width = spec.section_min_width * length;
    let max_width = spec.section_max_width * length;
    let min_height = spec.section_min_height * length;
    let max_height = spec.section_max_height * length;
    let min_range = spec.min_range * length;
    let max_range = spec.max_range * length;
    let target_y = length * 0.5;
    let mut remaining = length;
    let mut y = -target_y;
    for index in 0..capacity {
        let half_width = if spec.size_gradual {
            max_width * 0.5
        } else {
            draw(seed, min_width, max_width, 0.5)
        };
        let range = if spec.range_gradual {
            min_range
        } else {
            draw(seed, min_range, max_range, 1.0)
        };
        let (x, z) = if index == 0 {
            (0.0, 0.0)
        } else {
            let step = if remaining < max_height {
                remaining
            } else {
                draw(seed, min_height, max_height, 1.0)
            };
            if !step.is_finite() || step <= 0.0 {
                break;
            }
            remaining -= step;
            y += step;
            if spec.lock_target && y - 0.0001 < target_y && target_y < y + 0.0001 {
                y = target_y;
                (0.0, 0.0)
            } else {
                (
                    draw(seed, -range, range, 1.0),
                    draw(seed, -range, range, 1.0),
                )
            }
        };
        rows.push([
            Vec3::new(x - half_width, y, z),
            Vec3::new(x + half_width, y, z),
        ]);
        if remaining <= 0.0 {
            break;
        }
    }
    if rows.len() < 2 {
        return;
    }
    let last = rows.len() - 1;
    if spec.size_gradual {
        let taper = (max_width - min_width) / last as f32 * 0.5;
        for (index, row) in rows.iter_mut().enumerate().skip(1) {
            let offset = taper * index as f32;
            row[0].x += offset;
            row[1].x -= offset;
        }
    }
    if spec.range_gradual {
        let taper = (max_range - min_range) / last as f32;
        let end = if spec.lock_target { last } else { last + 1 };
        for (index, row) in rows[..end].iter_mut().enumerate().skip(1) {
            let x = draw(seed, -taper, taper, 1.0) * index as f32;
            let z = draw(seed, -taper, taper, 1.0) * index as f32;
            for point in row {
                point.x += x;
                point.z += z;
            }
        }
    }
}

fn advance_thunder_refresh(elapsed: &mut f32, fps: f32, dt: f32) {
    let interval = if fps > 0.0 { fps.recip() } else { 0.0 };
    let total = *elapsed + dt;
    *elapsed = if total >= interval { 0.0 } else { total };
}

fn thunder_refresh_due(elapsed: f32) -> bool {
    elapsed.abs() < 0.0001
}

#[allow(clippy::too_many_arguments)]
fn update_thunder_quad_mesh(
    entity: &ComRc<IEntity>,
    visible: bool,
    points: &[[Vec3; 2]],
    capacity: usize,
    color_rgba: [f32; 4],
) {
    let seg_count = points.len().saturating_sub(1).min(capacity);
    if !visible || seg_count == 0 {
        entity.set_visible(false);
        return;
    }
    entity.set_visible(true);
    let Some(rc) = entity.get_rendering_component() else {
        return;
    };
    let Some(ro) = rc.render_objects().first() else {
        return;
    };
    let argb = pack_argb_f32(color_rgba);

    ro.as_dyn().update_vertices(&|mut vb| {
        for i in 0..capacity {
            if i >= seg_count {
                clear_quad_vertices(&mut vb, i);
                continue;
            }
            let corners = [
                (points[i][0], Vec2::new(0.0, 0.0)),
                (points[i][1], Vec2::new(0.0, 1.0)),
                (points[i + 1][0], Vec2::new(1.0, 0.0)),
                (points[i + 1][1], Vec2::new(1.0, 1.0)),
            ];
            for (c, (pos, uv)) in corners.into_iter().enumerate() {
                let vi = i * 4 + c;
                vb.set_component(vi, VertexComponents::POSITION, |p: &mut Vec3| {
                    *p = pos;
                });
                vb.set_component(vi, VertexComponents::DIFFUSE_ARGB, |col: &mut u32| {
                    *col = argb;
                });
                vb.set_component(vi, VertexComponents::TEXCOORD, |t: &mut Vec2| {
                    *t = uv;
                });
            }
        }
    });
}

fn update_emitter(
    rt: &mut EftObjectRuntime,
    spec: &EftParticle,
    frame: &Mat44,
    dt: f32,
    draining: bool,
    random_seed: &mut u32,
) {
    if rt.visible {
        step_emitter(rt, spec, frame, f64::from(dt), draining, random_seed);
    }
}

fn step_emitter(
    rt: &mut EftObjectRuntime,
    spec: &EftParticle,
    frame: &Mat44,
    dt: f64,
    draining: bool,
    random_seed: &mut u32,
) {
    step_emitter_with_pool(rt, spec, frame, dt, draining, random_seed, None);
}

fn sample_hef_position(pool: &[Vec3], bias: [f32; 3], mut next_rand: impl FnMut() -> u32) -> Vec3 {
    let vertex = if pool.len() == 1 {
        pool[0]
    } else {
        pool[next_rand() as usize % pool.len()]
    };
    let mut draw = |bias: f32| next_rand() as f32 * (bias - -bias) * (1.0 / 32767.0);
    // The native Z expression adds the lower bound before the vertex.
    Vec3::new(
        (draw(bias[0]) + vertex.x) - bias[0],
        (draw(bias[1]) + vertex.y) - bias[1],
        (draw(bias[2]) - bias[2]) + vertex.z,
    )
}

fn step_emitter_with_pool(
    rt: &mut EftObjectRuntime,
    spec: &EftParticle,
    frame: &Mat44,
    dt: f64,
    draining: bool,
    random_seed: &mut u32,
    hef: Option<(&[Vec3], [f32; 3])>,
) {
    let point_strip = spec.is_point && spec.is_strip;
    let modeling = (point_strip && !spec.strip_twice).then(|| {
        if hef.is_some() {
            // Star construction leaves the modeling matrix at identity.
            // Stop replaces it with the unparented emitter's former LTM.
            if draining {
                *frame
            } else {
                Mat44::new_identity()
            }
        } else {
            particle_emitter_matrix(
                rt.cur_pos,
                rt.cur_rot,
                rt.clump_retained_scale.unwrap_or(rt.cur_scale),
            )
        }
    });
    let motion_frame = if point_strip {
        modeling.as_ref()
    } else {
        (!spec.inherit_frame).then_some(frame)
    };
    rt.particle_render_frame = if point_strip {
        Some(ParticleRenderFrame::Strip(*frame))
    } else {
        spec.inherit_frame
            .then_some(ParticleRenderFrame::Inherited(*frame))
    };
    if !draining && rt.particle_emission.is_emitting() {
        // The native x87 clock rounds to float precision even with a double delta.
        rt.emit_accum = (f64::from(rt.emit_accum) + dt) as f32;
        let gap = rt.particle_emission.next_gap();
        if rt.emit_accum >= gap {
            rt.emit_accum = 0.0;
            rt.particle_emission
                .sample_next_gap(spec.emit_gap, spec.emit_gap_bias, random_seed);
            let max_prt = rt
                .particle_emission
                .emission_limit(spec.max_prt.max(0) as usize, dt);
            let slots = if rt.particles.len() < max_prt {
                let requested =
                    sample_particle_burst(spec.prt_emit, spec.prt_emit_bias, random_seed);
                rt.particle_emission.allocate_slots(
                    requested.min((max_prt - rt.particles.len()) as i32),
                    rt.particles.iter().map(|p| p.slot),
                )
            } else {
                Vec::new()
            };
            for slot in slots {
                let life = sample_particle_scalar(
                    spec.prt_life,
                    spec.prt_life_bias,
                    next_effect_rand(random_seed),
                );
                let speed = sample_particle_scalar(
                    spec.init_vel,
                    spec.init_vel_bias,
                    next_effect_rand(random_seed),
                );
                let direction: [f32; 3] = std::array::from_fn(|i| {
                    sample_particle_scalar(
                        spec.init_dir[i],
                        spec.init_dir_bias[i],
                        next_effect_rand(random_seed),
                    )
                });
                let dir = normalize_eft_direction_rounded(vec3_from(direction));
                let vel = Vec3::new(dir.x * speed, dir.y * speed, dir.z * speed);
                let position = if let Some((pool, bias)) = hef {
                    sample_hef_position(pool, bias, || next_effect_rand(random_seed))
                } else {
                    let position =
                        sample_particle_position(spec.emitter_shape, spec.emitter_size, || {
                            next_effect_rand(random_seed)
                        });
                    if spec.inherit_frame {
                        position
                    } else {
                        transform_windows_eft_point(modeling.as_ref().unwrap_or(frame), position)
                    }
                };
                let (start_rgba, color_rate) = if spec.color_gradual
                    && !rt.particle_color.total
                    && !rt.particle_color.ramp_disabled
                {
                    sample_particle_ramp(
                        spec.start_color.map(|c| c as f32 * (1.0 / 255.)),
                        spec.end_color.map(|c| c as f32 * (1.0 / 255.)),
                        spec.start_color_bias.map(|c| c as f32 * (1.0 / 255.)),
                        spec.end_color_bias.map(|c| c as f32 * (1.0 / 255.)),
                        life,
                        || next_effect_rand(random_seed),
                    )
                } else {
                    (rt.cur_color, [0.; 4])
                };
                let (start_size, size_rate) = if spec.size_gradual {
                    sample_particle_ramp(
                        spec.start_size,
                        spec.end_size,
                        spec.start_size_bias,
                        spec.end_size_bias,
                        life,
                        || next_effect_rand(random_seed),
                    )
                } else {
                    (spec.size, [0.; 2])
                };
                let (rot2d, rot2d_rate) = if spec.rot2d_gradual {
                    sample_particle_rotation(
                        spec.start_rot2d,
                        spec.end_rot2d,
                        spec.start_rot2d_bias,
                        spec.end_rot2d_bias,
                        || next_effect_rand(random_seed),
                    )
                } else {
                    (spec.rot2d, 0.)
                };
                let index = rt
                    .particles
                    .binary_search_by_key(&slot, |p| p.slot)
                    .unwrap_err();
                rt.particles.insert(
                    index,
                    LiveParticle {
                        slot,
                        cur_rgba: Some(start_rgba),
                        pos: position,
                        vel,
                        age: 0.0,
                        life,
                        start_size,
                        size_rate,
                        start_rgba,
                        end_rgba: rgba_u8_to_f32(spec.end_color),
                        color_rate,
                        rot2d,
                        rot2d_rate,
                        additive: spec.alpha_blend,
                    },
                );
            }
        }
    }

    let radial_motion = (spec.gravitate.abs() >= GRAVITATE_EPS).then(|| {
        let target = vec3_from(spec.gravitate_pos);
        let target = motion_frame.map_or(target, |mat| transform_windows_eft_point(mat, target));
        (target, (f64::from(spec.gravitate) * dt) as f32)
    });
    // Native emits before aging, including the new particles in this full tick.
    rt.particles.retain_mut(|p| {
        p.age = (f64::from(p.age) + dt) as f32;
        if p.age >= p.life {
            return false;
        }
        if rt.particle_color.total {
            p.cur_rgba = Some(rt.cur_color);
        } else if spec.color_gradual && !rt.particle_color.ramp_disabled {
            p.cur_rgba = Some(particle_ramp_color(p.start_rgba, p.color_rate, p.age));
        }
        p.rot2d += (f64::from(p.rot2d_rate) * dt) as f32;
        let step = Vec3::new(
            (p.vel.x as f64 * dt) as f32,
            (p.vel.y as f64 * dt) as f32,
            (p.vel.z as f64 * dt) as f32,
        );
        let step = motion_frame.map_or(step, |mat| transform_particle_vector(mat, step));
        p.pos = Vec3::add(&p.pos, &step);
        p.vel.y -= (f64::from(spec.force[0]) * dt) as f32;
        if let Some((target, distance)) = radial_motion {
            apply_particle_gravitate(&mut p.pos, target, distance);
        }
        true
    });
}

fn particle_world_position(p: &LiveParticle, frame: Option<&ParticleRenderFrame>) -> Vec3 {
    match frame {
        Some(ParticleRenderFrame::Strip(parent)) => transform_particle_point(parent, p.pos),
        Some(ParticleRenderFrame::Inherited(frame)) => transform_windows_eft_point(frame, p.pos),
        None => p.pos,
    }
}

fn particle_size(p: &LiveParticle) -> [f32; 2] {
    particle_ramp_size(p.start_size, p.size_rate, p.age)
}

fn particle_rgba(p: &LiveParticle, alpha_auto_gradual: bool) -> [f32; 4] {
    if let Some(color) = p.cur_rgba {
        let mut rgba = quantize_eft_color(color);
        if alpha_auto_gradual {
            let remaining = 1.0 - p.age / p.life;
            let alpha = (rgba[3] * 255.0).round();
            rgba[3] = (alpha * remaining).trunc() / 255.0;
        }
        rgba
    } else {
        let k = (p.age / p.life).clamp(0.0, 1.0);
        let mut rgba =
            std::array::from_fn(|i| p.start_rgba[i] + (p.end_rgba[i] - p.start_rgba[i]) * k);
        rgba[3] *= 1.0 - k * 0.4;
        rgba
    }
}

fn sample_camera_permission(probability: f32, seed: &mut u32) -> bool {
    if probability == 1.0 {
        return true;
    }
    let draw = next_effect_rand(seed) as f64 * (1.0_f32 / 32767.0) as f64;
    probability > 0.0 && draw <= probability as f64
}

fn vec3_from(v: [f32; 3]) -> Vec3 {
    Vec3::new(v[0], v[1], v[2])
}

fn lerp_vec3(a: Vec3, b: Vec3, k: f32) -> Vec3 {
    Vec3::new(
        a.x + (b.x - a.x) * k,
        a.y + (b.y - a.y) * k,
        a.z + (b.z - a.z) * k,
    )
}

#[derive(Clone, Copy)]
struct EftLinearTrack {
    next_point: usize,
    speed: f32,
    acceleration: f32,
    segment_elapsed: f32,
    position: Vec3,
    direction: Vec3,
}

impl EftLinearTrack {
    fn new(points: &[[f32; 3]], duration: f32, min_time: f32, result: bool) -> Self {
        let length: f32 = points
            .windows(2)
            .map(|pair| {
                let delta = Vec3::sub(&vec3_from(pair[1]), &vec3_from(pair[0]));
                ((delta.z * delta.z + delta.y * delta.y) + delta.x * delta.x).sqrt()
            })
            .sum();
        let speed = length / duration;
        let acceleration = if min_time <= 0.0 {
            0.0
        } else if result {
            let final_speed = length / min_time;
            let travel_time = length / ((final_speed + speed) * 0.5);
            (final_speed - speed) / travel_time
        } else {
            2.0 * (length - speed * min_time) / (min_time * min_time)
        };
        let position = vec3_from(points[0]);
        Self {
            next_point: 1,
            speed,
            acceleration,
            segment_elapsed: 0.0,
            direction: normalize_eft_direction_rounded(Vec3::sub(&vec3_from(points[1]), &position)),
            position,
        }
    }

    fn advance(&mut self, points: &[[f32; 3]], looping: bool, dt: f32) -> Option<Vec3> {
        let endpoint = vec3_from(*points.get(self.next_point)?);
        let elapsed = self.segment_elapsed;
        self.segment_elapsed += dt;
        let distance = |t| (self.speed + self.acceleration * t * 0.5) * t;
        let step = distance(self.segment_elapsed) - distance(elapsed);
        self.position = Vec3::add(&self.position, &Vec3::scalar_mul(step, &self.direction));
        let remaining = Vec3::sub(&endpoint, &self.position);
        let near = |a: Vec3, b: Vec3| {
            [a.x, a.y, a.z]
                .into_iter()
                .zip([b.x, b.y, b.z])
                .all(|(a, b)| (f64::from(a) - f64::from(b)).abs() < f64::from(0.01_f32))
        };
        if near(remaining, Vec3::new(0.0, 0.0, 0.0))
            || !near(normalize_eft_direction_rounded(remaining), self.direction)
        {
            self.next_point += 1;
            if self.next_point == points.len() && looping {
                self.next_point = 1;
                self.segment_elapsed = 0.0;
            }
            if let Some(&next) = points.get(self.next_point) {
                self.position = vec3_from(points[self.next_point - 1]);
                self.direction =
                    normalize_eft_direction_rounded(Vec3::sub(&vec3_from(next), &self.position));
            }
        }
        Some(self.position)
    }
}

fn sample_track_points(
    points: &[[f32; 3]],
    elapsed: f32,
    track_time: f32,
    looping: bool,
    track_type: i32,
) -> Option<Vec3> {
    if points.is_empty() {
        return None;
    }
    if points.len() == 1 {
        return Some(vec3_from(points[0]));
    }
    let dur = track_time.max(1e-4);
    let u = if looping {
        (elapsed / dur).rem_euclid(1.0)
    } else {
        (elapsed / dur).clamp(0.0, 1.0)
    };
    let n = points.len();
    let seg_count = if looping { n } else { n - 1 };
    let scaled = u * seg_count as f32;
    let idx = (scaled.floor() as usize).min(seg_count - 1);
    let local_t = (scaled - idx as f32).clamp(0.0, 1.0);
    let p1 = vec3_from(points[idx % n]);
    let p2 = vec3_from(points[(idx + 1) % n]);
    if track_type == 2 && n >= 4 {
        let p0 = vec3_from(points[(idx + n - 1) % n]);
        let p3 = vec3_from(points[(idx + 2) % n]);
        let t = local_t;
        let t2 = t * t;
        let t3 = t2 * t;
        let cr = |a: f32, b: f32, c: f32, d: f32| {
            0.5 * ((2.0 * b)
                + (-a + c) * t
                + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2
                + (-a + 3.0 * b - 3.0 * c + d) * t3)
        };
        Some(Vec3::new(
            cr(p0.x, p1.x, p2.x, p3.x),
            cr(p0.y, p1.y, p2.y, p3.y),
            cr(p0.z, p1.z, p2.z, p3.z),
        ))
    } else {
        Some(lerp_vec3(p1, p2, local_t))
    }
}

fn rgba_u8_to_f32(c: [u8; 4]) -> [f32; 4] {
    [
        c[0] as f32 / 255.0,
        c[1] as f32 / 255.0,
        c[2] as f32 / 255.0,
        c[3] as f32 / 255.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal4::effect_cache::ReleasedEffectRoots;

    #[test]
    fn weapon_history_ages_the_first_pose_and_keeps_the_last_motion_baseline() {
        let mut trail = EftDynamicStripTrail::default();
        let start = [Vec3::new(1.0, 2.0, 3.0), Vec3::new(5.0, 6.0, 7.0)];
        let mut moved = start;
        moved[1].z += 1.0;
        let snapshot = |trail: &EftDynamicStripTrail| {
            trail
                .samples
                .iter()
                .map(|(pair, life)| (pair.map(|p| [p.x, p.y, p.z]), *life))
                .collect::<Vec<_>>()
        };
        let first = [[1.0, 2.0, 3.0], [5.0, 6.0, 7.0]];
        let second = [[1.0, 2.0, 3.0], [5.0, 6.0, 8.0]];
        sample_weapon_trail(&mut trail, start, 0.25, 0.125);
        assert_eq!(snapshot(&trail), vec![(first, 0.125)]);
        sample_weapon_trail(&mut trail, moved, 0.25, 0.0625);
        assert_eq!(snapshot(&trail), vec![(first, 0.0625), (second, 0.25)]);
        sample_weapon_trail(&mut trail, moved, 0.25, 0.25);
        assert!(trail.samples.is_empty());
        sample_weapon_trail(&mut trail, moved, 0.25, 0.0);
        assert!(trail.samples.is_empty(), "still sockets must not reseed");
        sample_weapon_trail(&mut trail, start, 0.25, 0.0);
        assert_eq!(snapshot(&trail), vec![(first, 0.25)]);
    }

    #[test]
    fn released_effect_roots_evict_at_threshold_by_release_frequency_then_name() {
        let mut roots = ReleasedEffectRoots::default();
        roots.release("z-frequent".into());
        assert!(roots.take("z-frequent"));
        roots.release("z-frequent".into());
        for i in 0..28 {
            roots.release(format!("effect-{i:02}"));
        }
        roots.release("a-rare".into());
        roots.release("y-rare".into());
        assert!(roots.take("y-rare"), "31 released roots do not evict");
        roots.release("x-rare".into());
        roots.release("w-rare".into());
        assert!(
            !roots.take("x-rare"),
            "last name on the frequency tie is evicted"
        );
        assert!(roots.take("w-rare"));
        assert!(roots.take("z-frequent"), "frequency survives reacquisition");
        assert!(
            !roots.take("z-frequent"),
            "one release only backs one reuse"
        );
    }

    #[test]
    fn parse_hef_strip_system_requires_the_strip_tag_and_positive_life() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&1u32.to_le_bytes()); // section version
        buf.extend_from_slice(&1u32.to_le_bytes()); // node version
        buf.extend_from_slice(&0u32.to_le_bytes()); // empty root name
        buf.extend_from_slice(&8u32.to_le_bytes()); // attr_count
        let push_i32 = |b: &mut Vec<u8>, name: &str, v: i32| {
            b.extend_from_slice(&1u32.to_le_bytes());
            b.extend_from_slice(&(name.len() as u32).to_le_bytes());
            b.extend_from_slice(name.as_bytes());
            b.extend_from_slice(&v.to_le_bytes());
        };
        let push_f32 = |b: &mut Vec<u8>, name: &str, v: f32| {
            b.extend_from_slice(&2u32.to_le_bytes());
            b.extend_from_slice(&(name.len() as u32).to_le_bytes());
            b.extend_from_slice(name.as_bytes());
            b.extend_from_slice(&v.to_le_bytes());
        };
        let push_str = |b: &mut Vec<u8>, name: &str, s: &str| {
            b.extend_from_slice(&3u32.to_le_bytes());
            b.extend_from_slice(&(name.len() as u32).to_le_bytes());
            b.extend_from_slice(name.as_bytes());
            b.extend_from_slice(&(s.len() as u32).to_le_bytes());
            b.extend_from_slice(s.as_bytes());
        };
        push_i32(&mut buf, "Attr_StripSystem_AlphaBlend", 1);
        push_i32(&mut buf, "Attr_StripSystem_Color_Alpha", 100);
        push_i32(&mut buf, "Attr_StripSystem_Color_Blue", 456);
        push_i32(&mut buf, "Attr_StripSystem_Color_Green", 255);
        push_i32(&mut buf, "Attr_StripSystem_Color_Red", -245);
        push_f32(&mut buf, "Attr_StripSystem_Life", 0.125);
        let life_end = buf.len();
        push_str(&mut buf, "Attr_StripSystem_Texture", "HY\\DG.png");
        let tag_start = buf.len();
        push_i32(&mut buf, "Hook_Tag", 1);
        let tag_end = buf.len();
        buf.extend_from_slice(&0u32.to_le_bytes()); // child count

        let parsed = parse_hef_strip_system(&buf).expect("valid .hef");
        assert_eq!(parsed.alpha_blend, 1);
        assert_eq!(parsed.color, [11, 255, 200, 100]);
        assert_eq!(parsed.life, 0.125);
        assert_eq!(parsed.texture, "HY\\DG.png");
        assert_eq!(parsed.hook_tag, 1);
        assert!(parse_hef_strip_system(&buf[..tag_end]).is_none());

        let mut mixed = buf[..12].to_vec();
        mixed.extend_from_slice(&7u32.to_le_bytes());
        push_f32(&mut mixed, "Attr_StripSystem_AlphaBlend", 0.99);
        push_f32(&mut mixed, "Attr_StripSystem_Color_Alpha", 100.75);
        push_f32(&mut mixed, "Attr_StripSystem_Color_Blue", 4_294_967_808.0);
        push_f32(&mut mixed, "Attr_StripSystem_Color_Red", -245.75);
        push_i32(&mut mixed, "Attr_StripSystem_Life", 2);
        push_str(&mut mixed, "Attr_StripSystem_Texture", "HY\\DG.png");
        push_f32(&mut mixed, "Hook_Tag", 1.75);
        let tag_payload = mixed.len() - 4;
        mixed.extend_from_slice(&0u32.to_le_bytes());
        let parsed = parse_hef_strip_system(&mixed).expect("valid mixed-type .hef");
        assert_eq!(parsed.alpha_blend, 0);
        assert_eq!(parsed.color, [11, 255, 0, 100]);
        assert_eq!(parsed.life, 2.0);
        assert_eq!(parsed.hook_tag, 1);
        mixed[tag_payload..tag_payload + 4].copy_from_slice(&0.99f32.to_le_bytes());
        assert!(parse_hef_strip_system(&mixed).is_none());

        for tag in [-1i32, 0, 2] {
            let mut other = buf.clone();
            other[tag_end - 4..tag_end].copy_from_slice(&tag.to_le_bytes());
            assert!(parse_hef_strip_system(&other).is_none());
        }
        for life in [-1.0f32, 0.0, f32::NAN] {
            let mut other = buf.clone();
            other[life_end - 4..life_end].copy_from_slice(&life.to_le_bytes());
            assert!(parse_hef_strip_system(&other).is_none());
        }
        buf.truncate(tag_start);
        buf[12..16].copy_from_slice(&7u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        assert!(parse_hef_strip_system(&buf).is_none());
    }

    #[test]
    #[ignore = "requires extracted original HEF assets; set PAL4_ASSET_ROOT"]
    fn shipped_weapon_strips_decode_without_admitting_model_hook_particles() {
        let scripts = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script");
        let mut trails = 0;
        let mut particles = 0;
        for entry in std::fs::read_dir(scripts).unwrap() {
            let path = entry.unwrap().path();
            let name = path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_ascii_uppercase();
            if !name.ends_with(".HEF") {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let section =
                EftFile::read(&bytes).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
            assert!(section.root.name.data().is_empty());
            assert!(section.root.children.is_empty());
            if name.starts_with("DG-") {
                let cfg = parse_hef_strip_system(&bytes)
                    .unwrap_or_else(|| panic!("{} is not a weapon strip", path.display()));
                assert!(cfg.life > 0.0);
                assert!(section.decode_model_hook_particle().is_none());
                trails += 1;
            } else if name.starts_with("ZL") {
                assert!(parse_hef_strip_system(&bytes).is_none());
                assert!(section.decode_model_hook_particle().is_some());
                particles += 1;
            }
        }
        assert!(trails > 0 && particles > 0);
    }

    #[test]
    fn hef_star_birth_uses_one_whole_vertex_and_three_bias_draws() {
        let large = Vec3::new(16777216.0, 16777216.0, 16777216.0);
        let second = Vec3::new(10.0, 20.0, 30.0);
        for (pool, draws, expected) in [
            (
                &[large][..],
                &[16384, 0, 32767][..],
                [16777216.0, 16777215.0, 16777216.0],
            ),
            (
                &[large, second][..],
                &[1, 32767, 32767, 32767][..],
                [11.0, 21.0, 31.0],
            ),
        ] {
            let mut draws = draws.iter().copied();
            let result = sample_hef_position(pool, [1.0; 3], || draws.next().unwrap());
            assert_eq!([result.x, result.y, result.z], expected);
            assert!(draws.next().is_none());
        }
    }

    #[test]
    #[cfg(not(vita))]
    fn hef_star_constructor_keeps_hook_basis_in_both_geometry_modes() {
        use crate::openpal4::{
            hef_geometry::{HefHookGeometry, Pal4HefHookGeometry},
            object_blend::tests::eft_fixture_loader,
        };
        use radiance::scene::CoreScene;

        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false));
        let random = loader.crt_random();
        random.set_seed_override(Some(1));
        let scene = CoreScene::create();
        let model = CoreEntity::create("model".into(), true);
        let hook = CoreEntity::create("hook".into(), true);
        Pal4HefHookGeometry::set(
            &hook,
            Some(HefHookGeometry {
                positions: Box::new([Vec3::new(1.0, 2.0, 3.0)]),
                skin: None,
            }),
        );
        hook.set_position(10.0, 20.0, 30.0);
        model.attach(hook.clone());
        model.update_world_transform(&Transform::new());

        for is_point in [false, true] {
            let mut player = EftCombatPlayer::default();
            let spec = EftParticle {
                rotate: [30.0, 45.0, 70.0],
                prt_life: 2.0,
                emit_gap: 1.0,
                prt_emit: 1,
                max_prt: 1,
                is_point,
                ..Default::default()
            };
            assert!(player.attach_hef_particle(
                "hef".into(),
                &model,
                hook.clone(),
                spec,
                [0.0; 3],
                &scene,
                &loader,
            ));
            let runtime = &player.hef_particles[0].runtime;
            assert_eq!(runtime.emit_accum, 0.0);
            assert_eq!(runtime.particle_emission.next_gap(), 0.0);
            assert_eq!(random.script_integer(0, 32768), 41);
            player.update(0.0);
            let effect = &player.hef_particles[0];
            let pos = effect.runtime.particles[0].pos;
            assert_eq!([pos.x, pos.y, pos.z], [11.0, 22.0, 33.0]);
            let mut expected = 1;
            // One script draw, then gap, life, speed, direction and position.
            for _ in 0..10 {
                next_effect_rand(&mut expected);
            }
            assert_eq!(*random.state(), expected);
            player.retire_field_hef("hef", &model);
            player.update(0.25);
            assert_eq!(
                random.script_integer(0, 32768),
                next_effect_rand(&mut expected) as i32
            );
            player.release_group();
        }
    }

    use fileformats::pal4::eft::{EftCamera, EftObject, EftSound3D, EftTask};

    #[test]
    fn eft_player_evaluates_camera_track_particles_and_sounds() {
        let effect = Rc::new(EftEffect {
            camera_start: 1.0,
            distance_clip: 0.0,
            objects: vec![
                EftObject {
                    label: "cam".into(),
                    kind: EftObjectKind::Camera(EftCamera {
                        position: [0.0, 30.0, 80.0],
                        look_at: [0.0, 20.0, 0.0],
                        lock_look_at: true,
                        ..Default::default()
                    }),
                },
                EftObject {
                    label: "prt".into(),
                    kind: EftObjectKind::Particle(EftParticle {
                        position: [0.0, 10.0, 0.0],
                        start_size: [10.0, 10.0],
                        end_size: [20.0, 20.0],
                        size_gradual: true,
                        start_color: [255, 128, 0, 255],
                        end_color: [255, 0, 0, 0],
                        color_rgba: [255; 4],
                        color_gradual: true,
                        alpha_auto_gradual: true,
                        init_vel: 15.0,
                        init_dir: [0.0, 1.0, 0.0],
                        emit_gap: 0.05,
                        prt_emit: 2,
                        max_prt: 16,
                        prt_life: 1.0,
                        is_billboard: true,
                        alpha_blend: true,
                        ..Default::default()
                    }),
                },
                EftObject {
                    label: "sfx".into(),
                    kind: EftObjectKind::Sound3D(EftSound3D {
                        sound_file: "WE221.wav".into(),
                        positional: false,
                        position: [0.0; 3],
                    }),
                },
            ],
            tasks: vec![
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::StartCamera,
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::Position {
                        target: [0.0, 50.0, 120.0],
                        end_velocity: None,
                        modifiers: Default::default(),
                        rollback: false,
                        time_bias: 0.0,
                        interval: 0.0,
                        interval2: 0.0,
                        is_absolute_target: true,
                    },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 1,
                    wait_time: 0.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::StopCamera,
                },
                EftTask {
                    object_index: 1,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::ShowObj,
                },
                EftTask {
                    object_index: 2,
                    wait_mode: 2,
                    wait_time: 0.1,
                    expect_time: 0.0,
                    kind: EftTaskKind::PlaySound3D { looping: false },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.2,
                    expect_time: 0.6,
                    kind: EftTaskKind::Wobble {
                        fps: 25.0,
                        range: 8.5,
                    },
                },
            ],
            targets: vec![],
            ..Default::default()
        });

        let mut player = EftCombatPlayer::new();
        let runtimes = vec![
            EftObjectRuntime {
                visible: false,
                entity: None,
                clump_slot: None,
                clump_color: None,
                clump_animation: None,
                clump_retained_scale: None,
                clump_frame_written: false,
                quad_entity: None,
                quad_capacity: 0,
                quad_texture_dims: (32, 32),
                base_pos: Vec3::new(0.0, 30.0, 80.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 30.0, 80.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0, 1.0, 1.0, 1.0],
                cur_color: [1.0, 1.0, 1.0, 1.0],
                particle_color: EftParticleColorControl::default(),
                particle_emission: ParticleEmissionControl::default(),
                particle_order: 0,
                particle_render_frame: None,
                emit_accum: 0.0,
                rump: EftRumpTrail::default(),
                particles: vec![],
                trail: EftDynamicStripTrail::default(),
                sequence: EftSequencePlayback::default(),
                thunder_points: vec![],
                thunder_timer: 0.0,
                camera_active: false,
                camera: EftCameraRuntime::default(),
                cam_base_pos: Vec3::new(0.0, 30.0, 80.0),
                cam_base_look_at: Vec3::new(0.0, 20.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 30.0, 80.0),
                cam_cur_look_at: Vec3::new(0.0, 20.0, 0.0),
                sub_instance: None,
                sub_playing: false,
                sound: None,
                sub_looping: false,
            },
            EftObjectRuntime {
                visible: false,
                entity: None,
                clump_slot: None,
                clump_color: None,
                clump_animation: None,
                clump_retained_scale: None,
                clump_frame_written: false,
                quad_entity: None,
                quad_capacity: 0,
                quad_texture_dims: (32, 32),
                base_pos: Vec3::new(0.0, 10.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 10.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0, 1.0, 1.0, 1.0],
                cur_color: [1.0, 1.0, 1.0, 1.0],
                particle_color: EftParticleColorControl::default(),
                particle_emission: ParticleEmissionControl::default(),
                particle_order: 0,
                particle_render_frame: None,
                emit_accum: 0.0,
                rump: EftRumpTrail::default(),
                particles: vec![],
                trail: EftDynamicStripTrail::default(),
                sequence: EftSequencePlayback::default(),
                thunder_points: vec![],
                thunder_timer: 0.0,
                camera_active: false,
                camera: EftCameraRuntime::default(),
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
                sub_instance: None,
                sub_playing: false,
                sound: None,
                sub_looping: false,
            },
            EftObjectRuntime {
                visible: false,
                entity: None,
                clump_slot: None,
                clump_color: None,
                clump_animation: None,
                clump_retained_scale: None,
                clump_frame_written: false,
                quad_entity: None,
                quad_capacity: 0,
                quad_texture_dims: (32, 32),
                base_pos: Vec3::new(0.0, 0.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0, 1.0, 1.0, 1.0],
                cur_color: [1.0, 1.0, 1.0, 1.0],
                particle_color: EftParticleColorControl::default(),
                particle_emission: ParticleEmissionControl::default(),
                particle_order: 0,
                particle_render_frame: None,
                emit_accum: 0.0,
                rump: EftRumpTrail::default(),
                particles: vec![],
                trail: EftDynamicStripTrail::default(),
                sequence: EftSequencePlayback::default(),
                thunder_points: vec![],
                thunder_timer: 0.0,
                camera_active: false,
                camera: EftCameraRuntime::default(),
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
                sub_instance: None,
                sub_playing: false,
                sound: None,
                sub_looping: false,
            },
        ];

        player.active.push(ActiveEftInstance {
            tag: None,
            action: None,
            cached_root: None,
            non_blocking: false,
            looping: false,
            script_repeats: None,
            duration: effect.total_duration(),
            task_clocks: vec![EftTaskClock::default(); effect.tasks.len()],
            effect,
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            target_pos: Vec3::new(0.0, 0.0, 0.0),
            bound_t1: None,
            attachment_socket: None,
            camera_allowed: true,
            prepared: true,
            particle_preroll_pending: false,
            yaw_rad: 0.0,
            root_orientation: None,
            parent_scale: Vec3::new(1.0, 1.0, 1.0),
            age: 0.0,
            objects: runtimes,
            drain: None,
            parent_drain_latched: false,
            nested_objects_pending: false,
            poll_order: 0,
            amf_slot: None,
        });

        // Wobble starts alongside the interpolated camera, particles and sound.
        player.update(0.0);
        player.update(0.5);
        let cam = player.active_camera.expect("camera track should be active");
        assert!((cam.eye.y - 40.0).abs() < 1e-3);
        assert!((cam.eye.z - 100.0).abs() < 1e-3);
        assert!(!player.collect_sprites().is_empty());
        assert_eq!(player.pending_sounds, vec!["WE221.wav".to_string()]);

        // Completing movement does not start its mode-1 successor in the same scan.
        player.update_with_camera_ticks(0.55, Vec3::EAST, Vec3::UP, Some(cam), || 40);
        assert!((player.active_camera.unwrap().eye.y - 57.1525).abs() < 0.001);
        player.update(0.05);
        assert!(player.active_camera.is_none());
    }

    #[test]
    fn wobble_writes_bound_camera_y_after_startup_and_on_the_final_running_tick() {
        let stage = EftCameraPose {
            eye: Vec3::new(12.0, 30.0, 45.0),
            look_at: Vec3::new(12.0, 30.0, 95.0),
            up: Some(Vec3::UP),
        };
        for (inherit_current, range) in [(false, 4.0), (true, -4.0)] {
            let mut player = camera_adapter_player(
                EftCamera {
                    position: [12.0, 30.0, 45.0],
                    look_at: [12.0, 30.0, 95.0],
                    inherit_current,
                    ..Default::default()
                },
                vec![EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 0.5,
                    kind: EftTaskKind::Wobble { fps: 80.0, range },
                }],
            );
            player.update_with_camera_ticks(0.0, Vec3::EAST, Vec3::UP, Some(stage), || {
                panic!("startup must not sample the clock")
            });
            assert_eq!(
                player.active_camera.unwrap().eye.y,
                if inherit_current { 31.0 } else { 30.0 }
            );
            let ys = if inherit_current {
                [29.277615, 29.277615, 31.0]
            } else {
                [30.722385, 31.44477, 31.44477]
            };
            for (index, expected_y) in ys.into_iter().enumerate() {
                player.update_with_camera_ticks(0.25, Vec3::EAST, Vec3::UP, Some(stage), || 37);
                let eye = player.active_camera.unwrap().eye;
                let expected_z = if inherit_current && index == 2 {
                    46.0
                } else {
                    45.0
                };
                assert_eq!([eye.x, eye.y, eye.z], [12.0, expected_y, expected_z]);
            }
        }
    }

    #[test]
    fn wobble_clump_position_rebuilds_even_at_zero_range() {
        use fileformats::pal4::eft::EftClump;
        use radiance::scene::CoreScene;

        for (range, positions) in [(0.0, [-8.0, -8.0]), (2.0, [-6.317058, -4.634116])] {
            let mut player = scale_task_player(false, false, 0.5, 0.0, 0.0, 0.0);
            let root = &mut player.active[0];
            root.anchor_pos = Vec3::new_zeros();
            root.yaw_rad = 0.0;
            root.parent_scale = Vec3::new(1.0, 1.0, 1.0);
            let effect = Rc::make_mut(&mut root.effect);
            effect.objects[0].kind = EftObjectKind::Clump(EftClump::default());
            effect.tasks[0].kind = EftTaskKind::Wobble { fps: 1.0, range };
            let object = &mut root.objects[0];
            object.cur_pos = Vec3::new(4.0, -8.0, 3.0);
            object.cur_rot = Vec3::new_zeros();
            object.cur_scale = Vec3::new_zeros();
            object.clump_retained_scale = Some(Vec3::new(0.75, 0.0, 2.0));
            object.sub_instance = None;
            object.visible = true;
            let entity = CoreEntity::create("wobble-clump".into(), false);
            object.entity = Some(entity.clone());
            let scene = CoreScene::create();
            let scene = scene.inner::<CoreScene>();
            scene.track_deferred_frame(&entity);
            let serial = || entity.inner::<CoreEntity>().deferred_frame_sync_serial();
            player.update_with_camera_ticks(0.0, Vec3::EAST, Vec3::UP, None, || {
                panic!("startup must not sample the clock")
            });
            scene.sync_deferred_frames();
            let initial = serial();
            assert_ne!(entity.transform().borrow().matrix()[0][0], 0.0);
            for (i, y) in positions.into_iter().enumerate() {
                player.update_with_camera_ticks(0.25, Vec3::EAST, Vec3::UP, None, || 1000);
                scene.sync_deferred_frames();
                let transform = entity.transform();
                let transform = transform.borrow();
                assert_eq!(transform.matrix()[0][0], 0.0);
                assert!((transform.position().y - y).abs() < 1e-6);
                assert_eq!(serial(), initial.map(|serial| serial + 1 + i as u64));
            }
        }
    }

    #[test]
    fn slow_motion_writes_once_without_an_active_camera() {
        let task = |wait_time, expect_time, scale_time| EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time,
            expect_time,
            kind: EftTaskKind::SlowMotion { scale_time },
        };
        let mut player = camera_adapter_player(
            EftCamera::default(),
            vec![task(0.0, 2.0, 0.25), task(0.5, 0.0, 1.0)],
        );
        player.active[0].camera_allowed = false;

        player.update(0.25);
        assert_eq!(player.time_scale, 0.25);
        assert!(player.active_camera.is_none());
        assert_eq!(player.active[0].age, 0.25);
        player.update(1.0);
        assert_eq!(player.active[0].age, 0.5);
        assert_eq!(player.time_scale, 1.0);
        player.update(0.25);
        assert_eq!(player.active[0].age, 0.75);
        assert_eq!(
            player.time_scale, 1.0,
            "the earlier task must not write again"
        );
    }

    #[test]
    fn field_slow_motion_does_not_stall_the_group_clock() {
        let mut player = camera_adapter_player(
            EftCamera::default(),
            vec![EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time: 2.0,
                kind: EftTaskKind::SlowMotion { scale_time: 0.0 },
            }],
        );
        player.active[0].camera_allowed = false;
        let view = EftCameraPose::from_view(&Transform::new());
        for expected_age in [0.25, 0.5] {
            player.update_field_frame(0.25, (Vec3::EAST, Vec3::UP), view, &mut |_| {});
            assert_eq!(player.active[0].age, expected_age);
        }
        assert_eq!(player.time_scale, 1.0);
    }

    #[test]
    #[ignore = "requires extracted original H_TY06.1.eft; set PAL4_ASSET_ROOT"]
    fn h_ty06_slow_motion_persists_until_the_authored_scaled_restore() {
        let file = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/H_TY06.1.eft");
        let effect = fileformats::pal4::eft::EftFile::read(&std::fs::read(file).unwrap())
            .unwrap()
            .decode();
        fn slow_motion_group(effect: &EftEffect) -> Option<&EftEffect> {
            if effect
                .tasks
                .iter()
                .any(|task| matches!(task.kind, EftTaskKind::SlowMotion { .. }))
            {
                return Some(effect);
            }
            effect.objects.iter().find_map(|object| match &object.kind {
                EftObjectKind::SubEffect(child) => {
                    child.effect.as_deref().and_then(slow_motion_group)
                }
                _ => None,
            })
        }
        let group = slow_motion_group(&effect).unwrap();
        let authored: Vec<_> = group
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| matches!(task.kind, EftTaskKind::SlowMotion { .. }))
            .collect();
        let [(first, slow), (second, restore)] = authored.as_slice() else {
            panic!("expected a slow-motion command and restore");
        };
        assert_eq!(*first + 1, *second);
        assert_eq!(slow.object_index, restore.object_index);
        assert_eq!(slow.expect_time, 0.0);
        assert_eq!(restore.wait_mode, 1);
        let EftObjectKind::Camera(camera) = &group.objects[slow.object_index].kind else {
            panic!("expected a camera binding");
        };
        let tasks = [*slow, *restore]
            .into_iter()
            .map(|task| EftTask {
                object_index: 0,
                ..task.clone()
            })
            .collect();
        let mut player = camera_adapter_player(camera.clone(), tasks);

        player.update(slow.wait_time);
        assert_eq!(player.time_scale, 0.04);
        player.update(1.0);
        assert!(player.active[0].task_clocks[1].finished_at.is_some());
        player.update(2.0);
        assert_eq!(player.time_scale, 0.04);
        player.update(1.0);
        assert_eq!(player.time_scale, 1.0);
    }

    #[test]
    fn eft_billboard_decress_does_not_override_change_color_alpha() {
        use fileformats::pal4::eft::EftBillboard;
        let effect = Rc::new(EftEffect {
            camera_start: 0.0,
            distance_clip: 0.0,
            objects: vec![EftObject {
                label: "bb".into(),
                kind: EftObjectKind::Billboard(EftBillboard {
                    width: 20.0,
                    height: 20.0,
                    color_rgba: [255, 255, 255, 255],
                    ..Default::default()
                }),
            }],
            tasks: vec![
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::ShowObj,
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::ChangeColor {
                        end_rgba: [0, 0, 255, 255],
                        alpha_only: false,
                        total: false,
                        rollback: false,
                        time_bias: 0.0,
                        interval: 0.0,
                        interval2: 0.0,
                    },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::Decress {
                        decress: true,
                        incress: false,
                        time: 1.0,
                    },
                },
            ],
            targets: vec![],
            ..Default::default()
        });

        let mut player = EftCombatPlayer::new();
        player.active.push(ActiveEftInstance {
            tag: None,
            action: None,
            cached_root: None,
            non_blocking: false,
            looping: false,
            script_repeats: None,
            duration: 1.5,
            task_clocks: vec![EftTaskClock::default(); effect.tasks.len()],
            effect,
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            target_pos: Vec3::new(0.0, 0.0, 0.0),
            bound_t1: None,
            attachment_socket: None,
            camera_allowed: true,
            prepared: true,
            particle_preroll_pending: false,
            yaw_rad: 0.0,
            root_orientation: None,
            parent_scale: Vec3::new(1.0, 1.0, 1.0),
            age: 0.0,
            drain: None,
            parent_drain_latched: false,
            nested_objects_pending: false,
            poll_order: 0,
            amf_slot: None,
            objects: vec![EftObjectRuntime {
                visible: false,
                entity: None,
                clump_slot: None,
                clump_color: None,
                clump_animation: None,
                clump_retained_scale: None,
                clump_frame_written: false,
                quad_entity: None,
                quad_capacity: 0,
                quad_texture_dims: (32, 32),
                base_pos: Vec3::new(0.0, 0.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0, 1.0, 1.0, 1.0],
                cur_color: [1.0, 1.0, 1.0, 1.0],
                particle_color: EftParticleColorControl::default(),
                particle_emission: ParticleEmissionControl::default(),
                particle_order: 0,
                particle_render_frame: None,
                emit_accum: 0.0,
                rump: EftRumpTrail::default(),
                particles: vec![],
                trail: EftDynamicStripTrail::default(),
                sequence: EftSequencePlayback::default(),
                thunder_points: vec![],
                thunder_timer: 0.0,
                camera_active: false,
                camera: EftCameraRuntime::default(),
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
                sub_instance: None,
                sub_playing: false,
                sound: None,
                sub_looping: false,
            }],
        });

        player.update(0.0);
        player.update(0.5);
        let sprites = player.collect_sprites();
        assert_eq!(sprites.len(), 1);
        assert!((sprites[0].rgba[0] - 128.0 / 255.0).abs() < 1e-3);
        assert!((sprites[0].rgba[2] - 1.0).abs() < 1e-3);
        assert_eq!(sprites[0].rgba[3], 254.0 / 255.0);
    }

    #[test]
    fn owned_message_resumes_tasks_and_visits_callback_roots_in_the_same_scan() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let effect = |messages: &[(&str, f32)]| {
            Rc::new(EftEffect {
                camera_start: 1.0,
                distance_clip: 0.0,
                objects: vec![EftObject {
                    label: "fixture".into(),
                    kind: EftObjectKind::Billboard(EftBillboard::default()),
                }],
                tasks: messages
                    .iter()
                    .map(|&(what, wait_time)| EftTask {
                        object_index: 0,
                        wait_mode: 2,
                        wait_time,
                        expect_time: 0.0,
                        kind: EftTaskKind::Message { what: what.into() },
                    })
                    .collect(),
                targets: vec![],
                ..Default::default()
            })
        };
        let mut player = EftCombatPlayer::new();
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false));
        player.shared_random = Some(loader.crt_random().clone());
        let scene = CoreScene::create();
        let origin = Vec3::new_zeros();
        let delta = 0.125;
        for (name, messages) in [
            ("EARLIER", &[("earlier", 0.0)][..]),
            ("PARENT", &[("ATK", delta), ("after", delta)]),
            ("REMOVED", &[("removed", 0.0)]),
            ("LATER", &[("later", 0.0)]),
            ("BORN", &[("born", delta)]),
        ] {
            loader.insert_effect_script_fixture(name, effect(messages));
        }
        let spawn = |player: &mut EftCombatPlayer, name, id| {
            assert!(player.play_amf_attachment(
                AmfEftSlot {
                    action: EftActionId(id),
                    index: 0
                },
                Some(EftActionId(id)),
                false,
                name,
                origin,
                origin,
                EftRootPlacement::Facing,
                &scene,
                &loader,
            ));
        };
        for (name, id) in [("EARLIER", 1), ("PARENT", 2), ("REMOVED", 3), ("LATER", 4)] {
            spawn(&mut player, name, id);
        }
        let mut cues = Vec::new();
        player.update_with_camera_notifier(
            delta,
            Vec3::EAST,
            Vec3::UP,
            None,
            &mut |player, cue| {
                let EftNotification::Message(what, Some(EftActionOwner::Attachment(_))) = cue
                else {
                    panic!("unexpected notification: {cue:?}");
                };
                if what == "ATK" {
                    for action in [EftActionId(1), EftActionId(3)] {
                        player.stop_tag(&AmfEftSlot { action, index: 0 }.tag());
                    }
                    spawn(player, "BORN", 5);
                }
                cues.push(what);
            },
        );
        assert_eq!(cues, ["earlier", "ATK", "after", "later", "born"]);
        assert!(player.pending_notifications.is_empty());
        for action in [EftActionId(2), EftActionId(4), EftActionId(5)] {
            let tag = AmfEftSlot { action, index: 0 }.tag();
            assert_eq!(player.tag_age(&tag), Some(delta), "{tag}");
        }
    }

    #[test]
    fn eft_player_emits_atk_and_endact_message_tasks() {
        use fileformats::pal4::eft::EftBillboard;
        let effect = Rc::new(EftEffect {
            camera_start: 0.0,
            distance_clip: 0.0,
            objects: vec![EftObject {
                label: "bb".into(),
                kind: EftObjectKind::Billboard(EftBillboard::default()),
            }],
            tasks: vec![
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.3,
                    expect_time: 0.0,
                    kind: EftTaskKind::Message { what: "ATK".into() },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.8,
                    expect_time: 0.0,
                    kind: EftTaskKind::Message {
                        what: "ENDACT".into(),
                    },
                },
            ],
            targets: vec![],
            ..Default::default()
        });

        let mut player = EftCombatPlayer::new();
        player.active.push(ActiveEftInstance {
            tag: None,
            action: None,
            cached_root: None,
            non_blocking: false,
            looping: false,
            script_repeats: None,
            duration: 2.0,
            task_clocks: vec![EftTaskClock::default(); effect.tasks.len()],
            effect,
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            target_pos: Vec3::new(10.0, 0.0, 20.0),
            bound_t1: None,
            attachment_socket: None,
            camera_allowed: true,
            prepared: true,
            particle_preroll_pending: false,
            yaw_rad: 0.0,
            root_orientation: None,
            parent_scale: Vec3::new(1.0, 1.0, 1.0),
            age: 0.0,
            drain: None,
            parent_drain_latched: false,
            nested_objects_pending: false,
            poll_order: 0,
            amf_slot: None,
            objects: vec![EftObjectRuntime {
                visible: false,
                entity: None,
                clump_slot: None,
                clump_color: None,
                clump_animation: None,
                clump_retained_scale: None,
                clump_frame_written: false,
                quad_entity: None,
                quad_capacity: 0,
                quad_texture_dims: (32, 32),
                base_pos: Vec3::new(0.0, 0.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0, 1.0, 1.0, 1.0],
                cur_color: [1.0, 1.0, 1.0, 1.0],
                particle_color: EftParticleColorControl::default(),
                particle_emission: ParticleEmissionControl::default(),
                particle_order: 0,
                particle_render_frame: None,
                emit_accum: 0.0,
                rump: EftRumpTrail::default(),
                particles: vec![],
                trail: EftDynamicStripTrail::default(),
                sequence: EftSequencePlayback::default(),
                thunder_points: vec![],
                thunder_timer: 0.0,
                camera_active: false,
                camera: EftCameraRuntime::default(),
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
                sub_instance: None,
                sub_playing: false,
                sound: None,
                sub_looping: false,
            }],
        });

        player.update(0.2);
        assert!(player.pending_notifications.is_empty());
        assert!(player.has_blocking_effect());

        player.update(0.2);
        assert_eq!(
            player.pending_notifications,
            [EftNotification::Message("ATK".into(), None)]
        );
        assert!(player.has_blocking_effect());

        player.pending_notifications.clear();
        player.update(0.5);
        assert_eq!(
            player.pending_notifications,
            [EftNotification::Message("ENDACT".into(), None)]
        );
        assert!(player.has_blocking_effect());
        assert_eq!(player.active_count(), 1);

        player.pending_notifications.clear();
        restart_instance(&mut player.active[0]);
        let action = EftActionId(17);
        player.active[0].action = Some(EftActionOwner::Cast(action, None));
        player.update(0.9);
        assert_eq!(
            player.pending_notifications,
            [
                EftNotification::Message("ATK".into(), Some(EftActionOwner::Cast(action, None))),
                EftNotification::Message("ENDACT".into(), Some(EftActionOwner::Cast(action, None)))
            ]
        );
        assert!(!player.has_blocking_effect());
        assert_eq!(player.active_count(), 1);

        player.pending_notifications.clear();
        restart_instance(&mut player.active[0]);
        player.active[0].action = Some(EftActionOwner::Attachment(action));
        player.active[0].tag = Some("slot".into());
        player.update(0.9);
        assert_eq!(
            player.pending_notifications.last(),
            Some(&EftNotification::Message(
                "ENDACT".into(),
                Some(EftActionOwner::Attachment(action))
            ))
        );
        assert!(player.has_blocking_effect());

        player.pending_notifications.clear();
        player.active[0].action = Some(EftActionOwner::Cast(action, None));
        player.active[0].tag = None;
        for _ in 0..4 {
            player.update(0.1);
        }
        assert_eq!(player.active_count(), 0);
        assert_eq!(
            player.pending_notifications,
            [EftNotification::PlayEnd(action)]
        );
    }

    #[test]
    fn eft_unsampled_strip_track_advances_one_segment_and_discards_corner_overshoot() {
        for (looping, after_corner) in [(false, [10.0, 35.0, 0.0]), (true, [0.0; 3])] {
            let mut player = nested_sub_effect_player();
            let mut root = *player.active[0].objects[0].sub_instance.take().unwrap();
            let effect = Rc::make_mut(&mut root.effect);
            effect.objects[0].kind = EftObjectKind::DynamicStrip(EftDynamicStrip::default());
            effect.tasks[0].kind = EftTaskKind::Track {
                points: vec![[0.0; 3], [10.0, 0.0, 0.0], [10.0, 20.0, 0.0]],
                track_time: 3.0,
                looping,
                result_relative: false,
                track_type: 1,
                autoface: false,
                sampled: false,
                sampled_points: None,
                min_time: 0.0,
            };
            effect.tasks[0].expect_time = 10.0;
            root.duration = 10.0;
            player.active[0] = root;
            for (dt, expected) in [
                (0.0, [0.0; 3]),
                (0.5, [5.0, 0.0, 0.0]),
                (0.75, [10.0, 0.0, 0.0]),
                (0.5, [10.0, 5.0, 0.0]),
                (3.0, after_corner),
                (
                    0.5,
                    if looping {
                        [5.0, 0.0, 0.0]
                    } else {
                        after_corner
                    },
                ),
            ] {
                player.update(dt);
                let position = player.active[0].objects[0].cur_pos;
                assert_eq!([position.x, position.y, position.z], expected);
            }
        }
    }

    #[test]
    fn eft_track_with_negative_duration_moves_away_from_its_next_point() {
        let mut player = nested_sub_effect_player();
        let mut root = *player.active[0].objects[0].sub_instance.take().unwrap();
        let effect = Rc::make_mut(&mut root.effect);
        effect.objects[0].kind = EftObjectKind::DynamicStrip(EftDynamicStrip::default());
        effect.tasks[0].kind = EftTaskKind::Track {
            points: vec![[0.0; 3], [10.0, 0.0, 0.0], [10.0, 20.0, 0.0]],
            track_time: -3.0,
            looping: false,
            result_relative: false,
            track_type: 1,
            autoface: false,
            sampled: false,
            sampled_points: None,
            min_time: 0.0,
        };
        effect.tasks[0].expect_time = 2.0;
        root.duration = 2.0;
        player.active[0] = root;
        for (dt, x) in [(0.0, 0.0), (0.5, -5.0), (0.75, -12.5)] {
            player.update(dt);
            let position = player.active[0].objects[0].cur_pos;
            assert_eq!([position.x, position.y, position.z], [x, 0.0, 0.0]);
        }
    }

    #[test]
    fn eft_rump_check_change_skips_unchanged_captures_but_ages_existing_copies() {
        let mut player = nested_sub_effect_player();
        let mut root = *player.active[0].objects[0].sub_instance.take().unwrap();
        Rc::make_mut(&mut root.effect).tasks[0].kind = EftTaskKind::RumpShadow {
            fps: 16.0,
            life: 1.0,
            max_count: 3,
            check_change: true,
        };
        player.active[0] = root;
        let counts = |player: &EftCombatPlayer| {
            let obj = &player.active[0].objects[0];
            assert!(obj.particles.is_empty());
            obj.rump.samples.len()
        };

        player.update(0.0);
        player.update(0.0625);
        assert_eq!(counts(&player), 0);
        player.update(0.0625);
        assert_eq!(counts(&player), 1);

        let object = &mut player.active[0].objects[0];
        object.cur_pos.x = 0.005;
        object.cur_color[3] = 0.5;
        player.update(0.125);
        assert_eq!(counts(&player), 1);
        assert_eq!(player.active[0].objects[0].rump.samples[0].age, 0.1875);

        player.active[0].objects[0].cur_pos.x = 0.01;
        player.update(0.0625);
        assert_eq!(counts(&player), 1);
        player.update(0.0625);
        assert_eq!(counts(&player), 2);

        player.active[0].objects[0].cur_color[0] = 0.5;
        player.update(0.125);
        assert_eq!(counts(&player), 3);
    }

    #[test]
    fn eft_zero_life_rump_captures_and_recycles_at_zero_alpha() {
        let mut trail = EftRumpTrail::default();
        let capture = |x| {
            let mut frame = Mat44::new_identity();
            frame[0][3] = x;
            (frame, 0xc8648cb4)
        };
        trail.advance(0.125, 8.0, 0.0, 2, false, || {
            panic!("capture must wait until strictly after the interval")
        });
        for (x, slot) in [(1.0, 1), (2.0, 0), (3.0, 1)] {
            trail.advance(0.25, 8.0, 0.0, 2, false, || capture(x));
            let sample = &trail.samples[0];
            assert_eq!(sample.slot, slot);
            assert_eq!(sample.frame[0][3], x);
            assert!(
                trail
                    .samples
                    .iter()
                    .all(|sample| sample.age == 0.0 && sample.argb == 0x00648cb4)
            );
        }
        assert_eq!(trail.samples[1].frame[0][3], 2.0);
    }

    #[test]
    fn eft_track_captures_root_modeling_but_not_the_embedded_wrapper_transform() {
        for embedded in [false, true] {
            let mut player = nested_sub_effect_player();
            let root = &mut player.active[0];
            let mut child = *root.objects[0].sub_instance.take().unwrap();
            let effect = Rc::make_mut(&mut child.effect);
            effect.objects[0].kind = EftObjectKind::DynamicStrip(EftDynamicStrip {
                width: 2.0,
                life: 8.0,
                ..Default::default()
            });
            child.objects[0].base_pos = Vec3::new(0.0, 0.0, 0.0);
            child.objects[0].cur_pos = child.objects[0].base_pos;
            effect.tasks.push(EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time: 2.0,
                kind: EftTaskKind::Track {
                    points: vec![[1.0, 2.0, 3.0], [11.0, 2.0, 3.0], [11.0, 22.0, 3.0]],
                    track_time: 3.0,
                    looping: false,
                    result_relative: false,
                    track_type: 1,
                    autoface: false,
                    sampled: false,
                    sampled_points: None,
                    min_time: 0.0,
                },
            });
            child.task_clocks.push(EftTaskClock::default());
            if embedded {
                let wrapper = &mut root.objects[0];
                wrapper.cur_pos = Vec3::new(0.0, 0.0, 0.0);
                wrapper.cur_scale = Vec3::new(1.0, 1.0, 1.0);
                wrapper.sub_instance = Some(Box::new(child));
            } else {
                *root = child;
            }
            root.anchor_pos = Vec3::new(7.0, 11.0, 13.0);
            root.parent_scale = Vec3::new(2.0, 3.0, 1.0);
            let (start, next, moved) = if embedded {
                ([9.0, 17.0, 16.0], [16.5, 17.0, 16.0], [17.5, 17.0, 16.0])
            } else {
                ([25.0, 62.0, 29.0], [45.0, 62.0, 29.0], [46.0, 62.0, 29.0])
            };
            for (dt, expected) in [(0.0, start), (0.375, next), (0.0, moved)] {
                if expected == moved {
                    player.active[0].anchor_pos.x += 1.0;
                }
                player.update(dt);
                let obj = &player.active[0].objects[0];
                let strip = if embedded {
                    &obj.sub_instance.as_ref().unwrap().objects[0]
                } else {
                    obj
                };
                let [left, right] = strip.trail.samples.last().unwrap().0;
                let center = Vec3::lerp(&left, &right, 0.5);
                assert_eq!(
                    [center.x, center.y, center.z],
                    expected,
                    "embedded={embedded}"
                );
            }
        }
    }

    #[test]
    fn eft_track_captures_socket_local_placement_without_the_socket_world_transform() {
        let mut player = nested_sub_effect_player();
        let mut root = *player.active[0].objects[0].sub_instance.take().unwrap();
        let effect = Rc::make_mut(&mut root.effect);
        effect.objects[0].kind = EftObjectKind::DynamicStrip(EftDynamicStrip::default());
        effect.tasks[0].kind = EftTaskKind::Track {
            points: vec![[0.0; 3], [0.0, 10.0, 0.0]],
            track_time: 2.0,
            looping: false,
            result_relative: false,
            track_type: 1,
            autoface: false,
            sampled: false,
            sampled_points: None,
            min_time: 0.0,
        };
        effect.tasks[0].expect_time = 2.0;
        root.duration = 2.0;
        let socket = CoreEntity::create("track socket".into(), true);
        socket
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(50.0, 5.0, 80.0))
            .rotate_axis_angle_local(&Vec3::new(0.0, 0.0, 1.0), std::f32::consts::FRAC_PI_2);
        socket
            .inner::<CoreEntity>()
            .update_world_transform(&Transform::new());
        root.attachment_socket = Some((Some(socket), Vec3::new(0.0, 1.0, 1.0)));
        player.active[0] = root;
        player.update(0.0);
        let points = player.active[0].task_clocks[0]
            .modeled_track_points
            .as_ref()
            .unwrap();
        assert_eq!(points.len(), 2);
        for (point, expected) in points.iter().zip([[0.0, 1.0, 1.0], [0.0, 1.0, 11.0]]) {
            assert!(Vec3::sub(&vec3_from(*point), &vec3_from(expected)).norm() < 1e-5);
        }
    }

    #[test]
    fn eft_track_start_models_points_in_windows_array_order() {
        let mut player = nested_sub_effect_player();
        let mut root = *player.active[0].objects[0].sub_instance.take().unwrap();
        let effect = Rc::make_mut(&mut root.effect);
        effect.objects[0].kind = EftObjectKind::DynamicStrip(EftDynamicStrip::default());
        effect.tasks[0].kind = EftTaskKind::Track {
            points: vec![[16_777_216., 1., 1.], [16_777_216., 3., 4.]],
            track_time: 2.,
            looping: false,
            result_relative: false,
            track_type: 1,
            autoface: false,
            sampled: false,
            sampled_points: None,
            min_time: 0.,
        };
        effect.tasks[0].expect_time = 2.;
        root.duration = 2.;
        let mut basis = Mat44::new_identity();
        basis[0] = [1., 1., 1., 0.];
        root.root_orientation = Some(EftRootOrientation::Fixed(basis));
        root.anchor_pos = Vec3::new(-16_777_216., 0., 0.);
        root.parent_scale = Vec3::new(1., 1., 1.);
        player.active[0] = root;
        player.update(0.);
        let root = &player.active[0];
        assert_eq!(
            root.task_clocks[0].modeled_track_points.as_deref().unwrap(),
            [[2., 1., 1.], [7., 3., 4.]]
        );
        let start = root.objects[0].cur_pos;
        assert_eq!([start.x, start.y, start.z], [2., 1., 1.]);
    }

    #[test]
    #[ignore = "requires extracted original H_B12_X01_2.1.eft; set PAL4_ASSET_ROOT"]
    fn eft_shipped_unsampled_tracks_move_both_bound_strip_heads() {
        use fileformats::pal4::eft::EftFile;

        let file = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/H_B12_X01_2.1.eft");
        let authored = EftFile::read(&std::fs::read(file).unwrap())
            .unwrap()
            .decode();
        fn collect_tracks<'a>(
            effect: &'a EftEffect,
            tracks: &mut Vec<(&'a EftObject, &'a fileformats::pal4::eft::EftTask)>,
        ) {
            for task in &effect.tasks {
                if matches!(task.kind, EftTaskKind::Track { .. }) {
                    tracks.push((&effect.objects[task.object_index], task));
                }
            }
            for object in &effect.objects {
                if let EftObjectKind::SubEffect(sub) = &object.kind
                    && let Some(child) = &sub.effect
                {
                    collect_tracks(child, tracks);
                }
            }
        }
        let mut tracks = Vec::new();
        collect_tracks(&authored, &mut tracks);
        assert_eq!(tracks.len(), 2);
        for (expected_index, (definition, task)) in [12, 13].into_iter().zip(tracks) {
            let EftTaskKind::Track {
                points,
                sampled: false,
                ..
            } = &task.kind
            else {
                panic!("expected an unsampled track, got {task:?}");
            };
            assert_eq!(points.len(), 14);
            assert_eq!(task.object_index, expected_index);
            assert!(matches!(definition.kind, EftObjectKind::DynamicStrip(_)));
            assert_eq!(definition.label, "tdtd");

            let mut player = nested_sub_effect_player();
            let mut root = *player.active[0].objects[0].sub_instance.take().unwrap();
            let effect = Rc::make_mut(&mut root.effect);
            effect.objects[0] = definition.clone();
            effect.tasks[0] = EftTask {
                object_index: 0,
                ..task.clone()
            };
            player.active[0] = root;
            for (dt, expected) in [(0.0, points[0]), (0.25, points[1]), (0.25, points[2])] {
                player.update(dt);
                let position = player.active[0].objects[0].cur_pos;
                assert_eq!([position.x, position.y, position.z], expected);
            }
            restart_instance(&mut player.active[0]);
            player.update(0.0);
            let position = player.active[0].objects[0].cur_pos;
            assert_eq!([position.x, position.y, position.z], points[0]);
        }
    }

    #[test]
    fn eft_track_keeps_acceleration_for_no_op_facing_receivers() {
        for (sampled, result, autoface, expected) in [
            (
                false,
                false,
                false,
                [5.0, 15.0, 35.0, 65.0, 105.0, 105.0, 105.0],
            ),
            (
                false,
                true,
                false,
                [5.0, 11.5, 21.0, 33.5, 35.0, 53.5, 75.0],
            ),
            (false, true, true, [5.0, 11.5, 21.0, 33.5, 35.0, 53.5, 75.0]),
            (true, true, true, [5.0, 11.5, 21.0, 33.5, 35.0, 53.5, 75.0]),
        ] {
            let mut player = nested_sub_effect_player();
            let mut root = *player.active[0].objects[0].sub_instance.take().unwrap();
            let effect = Rc::make_mut(&mut root.effect);
            effect.objects[0].kind = if sampled {
                EftObjectKind::Billboard(EftBillboard::default())
            } else {
                EftObjectKind::DynamicStrip(EftDynamicStrip::default())
            };
            let points = vec![[5.0, 0.0, 0.0], [35.0, 0.0, 0.0], [105.0, 0.0, 0.0]];
            effect.tasks[0] = EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time: 10.0,
                kind: EftTaskKind::Track {
                    points: points.clone(),
                    track_time: 10.0,
                    looping: false,
                    result_relative: result,
                    track_type: if sampled { 2 } else { 1 },
                    autoface,
                    sampled,
                    sampled_points: sampled.then_some(points),
                    min_time: 2.0,
                },
            };
            root.objects[0].base_pos = Vec3::new(200.0, 0.0, 0.0);
            let rotation = Vec3::new(10.0, 20.0, 30.0);
            root.objects[0].base_rot = rotation;
            root.objects[0].cur_rot = rotation;
            player.active[0] = root;
            for (index, x) in expected.into_iter().enumerate() {
                player.update(if index == 0 { 0.0 } else { 0.5 });
                let object = &player.active[0].objects[0];
                assert_eq!(
                    object.cur_pos.x, x,
                    "Sampled={sampled}, Result={result}, Autoface={autoface}"
                );
                assert_eq!(
                    [object.cur_rot.x, object.cur_rot.y, object.cur_rot.z],
                    [10.0, 20.0, 30.0]
                );
            }
        }
    }

    #[test]
    fn eft_unsampled_track_uses_raw_points_and_closes_only_type_two() {
        for (track_type, first_step) in [(1, 10.0), (2, 15.0), (3, 10.0)] {
            let mut player = nested_sub_effect_player();
            let mut root = *player.active[0].objects[0].sub_instance.take().unwrap();
            let effect = Rc::make_mut(&mut root.effect);
            effect.objects[0].kind = EftObjectKind::Billboard(EftBillboard::default());
            effect.tasks[0] = EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time: 10.0,
                kind: EftTaskKind::Track {
                    points: vec![[5.0, 0.0, 0.0], [35.0, 0.0, 0.0], [105.0, 0.0, 0.0]],
                    track_time: 10.0,
                    looping: false,
                    result_relative: true,
                    track_type,
                    autoface: false,
                    sampled: false,
                    sampled_points: None,
                    min_time: 0.0,
                },
            };
            root.objects[0].base_pos = Vec3::new(200.0, 0.0, 0.0);
            player.active[0] = root;
            player.update(0.0);
            assert_eq!(player.active[0].objects[0].cur_pos.x, 5.0);
            player.update(0.5);
            assert_eq!(player.active[0].objects[0].cur_pos.x, first_step);
        }
    }

    #[test]
    fn eft_track_only_publishes_to_an_active_camera() {
        let mut player = nested_sub_effect_player();
        let mut root = *player.active[0].objects[0].sub_instance.take().unwrap();
        let effect = Rc::make_mut(&mut root.effect);
        effect.objects[0].kind = EftObjectKind::Camera(EftCamera::default());
        let points = vec![[5.0, 0.0, 0.0], [25.0, 0.0, 0.0]];
        effect.tasks[0] = EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time: 0.0,
            expect_time: 2.0,
            kind: EftTaskKind::Track {
                points: points.clone(),
                track_time: 2.0,
                looping: false,
                result_relative: false,
                track_type: 2,
                autoface: false,
                sampled: true,
                sampled_points: Some(points),
                min_time: 0.0,
            },
        };
        root.objects[0].cam_cur_pos = Vec3::new(100.0, 0.0, 0.0);
        player.active[0] = root;

        player.update(0.0);
        assert_eq!(player.active[0].objects[0].cam_cur_pos.x, 100.0);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cam_cur_pos.x, 100.0);

        player.active[0].objects[0].camera_active = true;
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cam_cur_pos.x, 15.0);
    }

    #[test]
    fn eft_camera_track_autoface_uses_the_next_modeled_point_as_a_direction() {
        for inherit_current in [false, true] {
            let mut player = nested_sub_effect_player();
            let mut root = *player.active[0].objects[0].sub_instance.take().unwrap();
            let effect = Rc::make_mut(&mut root.effect);
            effect.objects[0].kind = EftObjectKind::Camera(EftCamera {
                inherit_current,
                lock_look_at: true,
                ..Default::default()
            });
            let points = vec![[5.0, 0.0, 0.0], [10.0, 3.0, 15.0], [-11.0, 22.0, 5.0]];
            effect.tasks[0] = EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time: 2.0,
                kind: EftTaskKind::Track {
                    points: points.clone(),
                    track_time: 2.0,
                    looping: false,
                    result_relative: true,
                    track_type: 2,
                    autoface: true,
                    sampled: true,
                    sampled_points: Some(points),
                    min_time: 0.0,
                },
            };
            root.objects[0].base_pos = Vec3::new(200.0, 0.0, 0.0);
            root.objects[0].camera_active = true;
            root.objects[0].cur_rot = Vec3::new(101.0, 102.0, 103.0);
            player.active[0] = root;
            for (dt, eye, angles) in [
                (0.0, [5.0, 0.0, 0.0], [350.55243, 33.690292, 0.0]),
                (1.0, [10.0, 3.0, 15.0], [298.7771, 294.44592, 0.0]),
            ] {
                player.update(dt);
                let camera = &player.active[0].objects[0];
                assert_eq!(
                    [
                        camera.cam_cur_pos.x,
                        camera.cam_cur_pos.y,
                        camera.cam_cur_pos.z
                    ],
                    eye
                );
                let rotation = camera.cur_rot;
                let expected = if inherit_current {
                    assert_eq!(camera.camera.locked, None);
                    assert!(camera.camera.saved_rotation.is_none());
                    [101.0, 102.0, 103.0]
                } else {
                    assert_eq!(camera.camera.locked, Some(false));
                    let saved = camera.camera.saved_rotation.unwrap();
                    assert_eq!([saved.x, saved.y, saved.z], [101.0, 102.0, 103.0]);
                    angles
                };
                for (actual, expected) in [rotation.x, rotation.y, rotation.z]
                    .into_iter()
                    .zip(expected)
                {
                    assert!((actual - expected).abs() < 0.001, "{actual} != {expected}");
                }
            }
        }
    }

    #[test]
    fn eft_camera_track_autoface_uses_runtime_precision_for_its_basis() {
        let [x, y, z] = [0x400a_0cc1, 0x411f_2f99, 0xc0d0_a8e9].map(f32::from_bits);
        let rotation = camera_track_facing_rotation(Vec3::new(x, y, z));
        for (actual, expected) in [rotation.x, rotation.y, rotation.z]
            .into_iter()
            .zip([0x42f9_3ba2, 0x4192_73b6, 0x4334_0000].map(f32::from_bits))
        {
            assert!((actual - expected).abs() < 0.0002, "{actual} != {expected}");
        }
    }

    #[test]
    fn eft_track_non_axis_motion_matches_native_position_writes() {
        let points = [[0.0; 3], [1.1, 2.3, 4.9], [12.865, 1.88, 9.156]];
        let mut track = EftLinearTrack::new(&points, 3.0, 0.0, false);
        assert_eq!(track.speed.to_bits(), 0x40c07215);
        for (dt, expected) in [
            (0.15, [0x3e37f72d, 0x3ec053de, 0x3f4cdee7]),
            (0.125, [0x3ea8a294, 0x3f304ce0, 0x3fbbcc54]),
            (0.75, [0x3f8ccccd, 0x40133333, 0x409ccccd]),
            (0.5, [0x407b46da, 0x400cbe2c, 0x40bd8424]),
            (3.0, [0x41a71132, 0x3fcc0004, 0x4140e818]),
        ] {
            let p = track.advance(&points, false, dt).unwrap();
            assert_eq!([p.x, p.y, p.z].map(f32::to_bits), expected);
        }
        assert!(track.advance(&points, false, 0.2).is_none());

        for (result, acceleration) in [(false, 0x41f9_7773), (true, 0x4122_273d)] {
            let track = EftLinearTrack::new(&points, 3.0, 0.9, result);
            assert_eq!(track.acceleration.to_bits(), acceleration);
        }
    }

    #[test]
    fn eft_track_normalization_uses_the_rounded_reciprocal_table_index() {
        let endpoint = [0x400a_0cc1, 0x411f_2f99, 0xc0d0_a8e9].map(f32::from_bits);
        let track = EftLinearTrack::new(&[[0.0; 3], endpoint], 3.0, 0.0, false);
        assert_eq!(
            [track.direction.x, track.direction.y, track.direction.z].map(f32::to_bits),
            [0x3e36_af20, 0x3f52_a767, 0xbf0a_0fd5]
        );
    }

    #[test]
    fn eft_track_rounds_displacement_before_adding_position() {
        let points = [[-1.0, 0.0, 0.0], [10.0, 0.0, 0.0]];
        let mut track = EftLinearTrack {
            next_point: 1,
            speed: f32::from_bits(0x3f7f_fffe),
            acceleration: 0.0,
            segment_elapsed: 0.0,
            position: vec3_from(points[0]),
            direction: Vec3::EAST,
        };
        let position = track
            .advance(&points, false, f32::from_bits(0x3f80_0001))
            .unwrap();
        assert_eq!(position.x.to_bits(), 0);
    }

    #[test]
    fn eft_track_arrival_uses_a_coordinate_tolerance_before_crossing_the_vertex() {
        let points = [[0.0; 3], [10.0, 0.0, 0.0], [10.0, 20.0, 0.0]];
        let mut track = EftLinearTrack::new(&points, 3.0, 0.0, false);
        let before = track.advance(&points, false, 0.998).unwrap();
        assert!((before.x - 9.98).abs() < 0.000_01);
        let vertex = track.advance(&points, false, 0.0015).unwrap();
        assert_eq!([vertex.x, vertex.y], [10.0, 0.0]);
        let next = track.advance(&points, false, 0.1).unwrap();
        assert_eq!([next.x, next.y], [10.0, 1.0]);
    }

    #[test]
    #[ignore = "requires extracted original H_190.eft; set PAL4_ASSET_ROOT"]
    fn field_script_eft_replays_the_m16_tomb_cue_twice_at_the_same_position() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let file = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/H_190.eft");
        let mut files = mini_fs::RamFs::new();
        files.touch("H_190.eft", std::fs::read(file).unwrap());
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false).mount("/gamedata/effect/Effect/script", files),
        );
        let scene = CoreScene::create();
        let position = Vec3::new(
            f32::from_bits(3295972763),
            f32::from_bits(1108580762),
            f32::from_bits(1142859861),
        );
        let mut player = EftCombatPlayer::new();
        assert!(player.play_script_effect("H_190", 2, position, &scene, &loader));
        let (_, authored) = loader.acquire_effect_script("H_190").unwrap();
        assert_eq!(authored.distance_clip, 1.0);
        let mut starts = 0;
        let mut playing = false;
        for _ in 0..1800 {
            let Some(root) = player.active.first() else {
                break;
            };
            assert_eq!(root.effect.distance_clip, 0.0);
            let actual = Transform::from_matrix(root_effect_frame(root)).position();
            assert_eq!(
                [actual.x, actual.y, actual.z],
                [position.x, position.y, position.z]
            );
            assert!(root.attachment_socket.is_none());
            if root.prepared && !playing {
                starts += 1;
            }
            playing = root.prepared;
            player.update(1.0 / 30.0);
        }
        assert_eq!(starts, 2);
        assert_eq!(player.active_count(), 0);

        assert!(player.play_script_effect("H_190", 0, position, &scene, &loader));
        player.update(0.);
        assert_eq!(player.active_count(), 0);

        assert!(player.play_script_effect("H_190", -1, position, &scene, &loader));
        for _ in 0..1800 {
            player.update(1.0 / 30.0);
        }
        assert_eq!(player.active_count(), 1);
        player.release_group();
        assert_eq!(player.active_count(), 0);
    }

    #[test]
    #[ignore = "requires extracted original H_190.eft; set PAL4_ASSET_ROOT"]
    fn eft_shipped_sampled_track_advances_one_resampled_segment_per_tick() {
        use fileformats::pal4::eft::EftFile;

        let file = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/H_190.eft");
        let authored = EftFile::read(&std::fs::read(file).unwrap())
            .unwrap()
            .decode();
        fn find_track(
            effect: &EftEffect,
        ) -> Option<(&EftObject, &fileformats::pal4::eft::EftTask)> {
            effect
                .tasks
                .iter()
                .find(|task| matches!(task.kind, EftTaskKind::Track { .. }))
                .map(|task| (&effect.objects[task.object_index], task))
                .or_else(|| {
                    effect.objects.iter().find_map(|object| match &object.kind {
                        EftObjectKind::SubEffect(sub) => find_track(sub.effect.as_deref()?),
                        _ => None,
                    })
                })
        }
        let (definition, task) = find_track(&authored).unwrap();
        let mut player = nested_sub_effect_player();
        let mut root = *player.active[0].objects[0].sub_instance.take().unwrap();
        root.duration = 4.0;
        let effect = Rc::make_mut(&mut root.effect);
        effect.objects[0] = definition.clone();
        effect.tasks[0] = EftTask {
            object_index: 0,
            ..task.clone()
        };
        player.active[0] = root;
        for (dt, expected) in [
            (0.0, [-8.41, 111.05001, 11.090001]),
            (0.5, [-6.6050878, 113.284485, 9.720836]),
            (0.0, [-6.6050878, 113.284485, 9.720836]),
        ] {
            player.update(dt);
            let actual = player.active[0].objects[0].cur_pos;
            for (actual, expected) in [actual.x, actual.y, actual.z].into_iter().zip(expected) {
                assert!((actual - expected).abs() <= 0.000_05);
            }
        }
    }

    #[test]
    fn eft_billboard_afterimages_keep_their_track_position_and_reface_the_camera() {
        use fileformats::pal4::eft::EftBillboard;
        let effect = Rc::new(EftEffect {
            camera_start: 0.0,
            distance_clip: 0.0,
            objects: vec![EftObject {
                label: "bb".into(),
                kind: EftObjectKind::Billboard(EftBillboard {
                    width: 4.0,
                    height: 2.0,
                    rotate: [90.0, 0.0, 0.0],
                    scale_width: 2.0,
                    scale_height: 3.0,
                    ..Default::default()
                }),
            }],
            tasks: vec![
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::ShowObj,
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::Track {
                        points: vec![[0.0, 0.0, 0.0], [100.0, 20.0, 0.0]],
                        track_time: 1.0,
                        looping: false,
                        result_relative: false,
                        track_type: 1,
                        autoface: false,
                        sampled: true,
                        sampled_points: None,
                        min_time: 0.0,
                    },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::RumpShadow {
                        fps: 8.0,
                        life: 0.5,
                        max_count: 6,
                        check_change: false,
                    },
                },
            ],
            targets: vec![],
            ..Default::default()
        });

        let mut player = EftCombatPlayer::new();
        player.active.push(ActiveEftInstance {
            tag: None,
            action: None,
            cached_root: None,
            non_blocking: false,
            looping: false,
            script_repeats: None,
            duration: 1.5,
            task_clocks: vec![EftTaskClock::default(); effect.tasks.len()],
            effect,
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            target_pos: Vec3::new(0.0, 0.0, 0.0),
            bound_t1: None,
            attachment_socket: None,
            camera_allowed: true,
            prepared: true,
            particle_preroll_pending: false,
            yaw_rad: 0.0,
            root_orientation: None,
            parent_scale: Vec3::new(1.0, 1.0, 1.0),
            age: 0.0,
            drain: None,
            parent_drain_latched: false,
            nested_objects_pending: false,
            poll_order: 0,
            amf_slot: None,
            objects: vec![EftObjectRuntime {
                visible: false,
                entity: None,
                clump_slot: None,
                clump_color: None,
                clump_animation: None,
                clump_retained_scale: None,
                clump_frame_written: false,
                quad_entity: None,
                quad_capacity: 0,
                quad_texture_dims: (32, 32),
                base_pos: Vec3::new(0.0, 0.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0, 1.0, 1.0, 1.0],
                cur_color: [1.0, 1.0, 1.0, 1.0],
                particle_color: EftParticleColorControl::default(),
                particle_emission: ParticleEmissionControl::default(),
                particle_order: 0,
                particle_render_frame: None,
                emit_accum: 0.0,
                rump: EftRumpTrail::default(),
                particles: vec![],
                trail: EftDynamicStripTrail::default(),
                sequence: EftSequencePlayback::default(),
                thunder_points: vec![],
                thunder_timer: 0.0,
                camera_active: false,
                camera: EftCameraRuntime::default(),
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
                sub_instance: None,
                sub_playing: false,
                sound: None,
                sub_looping: false,
            }],
        });

        let entity = CoreEntity::create("billboard-afterimages".into(), false);
        let draws = capture_quad_meshes(&entity, [1; 7]);
        let object = &mut player.active[0].objects[0];
        object.quad_entity = Some(entity.clone());
        object.quad_capacity = 7;
        let camera = |eye| {
            Some(EftCameraPose {
                eye,
                look_at: Vec3::new(50.0, 10.0, 0.0),
                up: Some(Vec3::UP),
            })
        };
        let assert_corner = |expected: [f32; 3]| {
            let vertices = draws[6].0.borrow();
            let v = vertices.position(0).unwrap();
            for (actual, expected) in [v.x, v.y, v.z].into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() < 0.00001,
                    "{actual} vs {expected}"
                );
            }
        };

        player.update(0.0);
        player.update(0.125);
        assert!(player.active[0].objects[0].rump.samples.is_empty());
        player.update_with_camera(
            0.375,
            Vec3::EAST,
            Vec3::UP,
            camera(Vec3::new(50.0, 10.0, 100.0)),
        );
        assert_corner([48.0, 4.0, 0.0]);
        assert_eq!(player.active[0].objects[0].rump.samples[0].argb >> 24, 63);
        player.update_with_camera(
            0.0625,
            Vec3::EAST,
            Vec3::UP,
            camera(Vec3::new(150.0, 10.0, 0.0)),
        );
        assert_corner([50.0, 4.0, 2.0]);
        let obj = &player.active[0].objects[0];
        assert_eq!(obj.rump.samples.len(), 1);
        assert!(obj.cur_pos.x > 50.0);

        begin_instance_drain(&mut player.active[0]);
        assert!(entity.visible());
        assert_corner([0.0; 3]);
    }

    #[test]
    fn looping_root_with_no_tasks_does_not_restart_on_an_estimate() {
        let effect = Rc::new(EftEffect {
            camera_start: 0.0,
            distance_clip: 0.0,
            objects: vec![],
            tasks: vec![],
            targets: vec![],
            ..Default::default()
        });
        let mut player = EftCombatPlayer::new();
        player.active.push(ActiveEftInstance {
            tag: Some("target_pick".to_string()),
            action: None,
            cached_root: None,
            non_blocking: true,
            looping: true,
            script_repeats: None,
            duration: 1.0,
            task_clocks: vec![],
            effect,
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            target_pos: Vec3::new(0.0, 0.0, 10.0),
            bound_t1: None,
            attachment_socket: None,
            camera_allowed: true,
            prepared: true,
            particle_preroll_pending: false,
            yaw_rad: 0.0,
            root_orientation: None,
            parent_scale: Vec3::new(1.0, 1.0, 1.0),
            age: 0.0,
            drain: None,
            parent_drain_latched: false,
            nested_objects_pending: false,
            poll_order: 0,
            amf_slot: None,
            objects: vec![],
        });

        assert!(player.has_tag("target_pick"));
        assert!(!player.has_blocking_effect());
        player.update(1.35);
        assert!(player.has_tag("target_pick"));
        assert_eq!(player.active[0].age, 1.35);

        player.update_tag_anchor("target_pick", Vec3::new(12.0, 3.0, -4.0));
        assert_eq!(player.active[0].anchor_pos.x, 12.0);
        assert_eq!(player.active[0].anchor_pos.y, 3.0);
        assert_eq!(player.active[0].anchor_pos.z, -4.0);

        player.stop_tag("target_pick");
        assert!(!player.has_tag("target_pick"));
        assert_eq!(player.active_count(), 0);
    }

    #[test]
    fn looping_track_and_root_repeat_are_independent() {
        for (repeat, expect_time) in [(false, 0.0), (true, 0.0), (true, -1.0)] {
            let mut player = nested_sub_effect_player();
            let root = &mut player.active[0];
            let mut leaf = *root.objects[0].sub_instance.take().unwrap();
            leaf.looping = repeat;
            leaf.duration = 0.0;
            Rc::make_mut(&mut leaf.effect).tasks[0] = EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time,
                kind: EftTaskKind::Track {
                    points: vec![[0.0; 3], [10.0, 0.0, 0.0]],
                    track_time: 1.0,
                    looping: true,
                    result_relative: false,
                    track_type: 1,
                    sampled: false,
                    sampled_points: None,
                    min_time: 0.0,
                    autoface: false,
                },
            };
            *root = leaf;
            if expect_time < 0.0 {
                root.duration = 0.25;
                player.update(0.125);
                player.update(0.375);
                assert_eq!(player.active[0].age, 0.5);
                assert_eq!(player.active[0].task_clocks[0].elapsed, Some(0.375));
                continue;
            }

            for _ in 0..3 {
                player.update(0.125);
            }
            assert!(!player.active[0].prepared);
            player.update(0.125);
            assert_eq!(player.active_count(), usize::from(repeat));
            if repeat {
                assert_eq!(player.active[0].age, 0.0);
                assert!(player.active[0].task_clocks[0].elapsed.is_none());
            }
        }
    }

    #[test]
    fn eft_fallback_track_stops_publishing_after_its_final_update() {
        let mut player = nested_sub_effect_player();
        let root = &mut player.active[0];
        *root = *root.objects[0].sub_instance.take().unwrap();
        Rc::make_mut(&mut root.effect).tasks.push(EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time: 0.0,
            expect_time: 0.25,
            kind: EftTaskKind::Track {
                points: vec![[0.0; 3], [10.0, 0.0, 0.0]],
                track_time: 1.0,
                looping: false,
                result_relative: false,
                track_type: 1,
                sampled: true,
                sampled_points: None,
                min_time: 0.0,
                autoface: false,
            },
        });
        root.task_clocks.push(EftTaskClock::default());

        player.update(0.0);
        player.update(0.25);
        assert_eq!(player.collect_sprites()[0].world_pos.x, 2.5);
        player.update(0.25);
        assert_eq!(player.collect_sprites()[0].world_pos.x, 2.5);
    }

    #[test]
    #[ignore = "requires extracted original CA6.eft; set PAL4_ASSET_ROOT"]
    fn ca6_unlocked_camera_uses_original_euler_basis() {
        let file = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/CA6.eft");
        let effect = fileformats::pal4::eft::EftFile::read(&std::fs::read(file).unwrap())
            .unwrap()
            .decode();
        let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
        let shot = &effect.objects[0];
        let EftObjectKind::Camera(camera) = &shot.kind else {
            panic!("expected CA6 camera");
        };
        let instance = &mut player.active[0];
        let fixture = Rc::make_mut(&mut instance.effect);
        fixture.objects[0] = shot.clone();
        fixture.tasks[0] = effect
            .tasks
            .iter()
            .find(|t| t.object_index == 0 && matches!(t.kind, EftTaskKind::StartCamera))
            .unwrap()
            .clone();
        let obj = &mut instance.objects[0];
        obj.cam_base_pos = vec3_from(camera.position);
        obj.cam_base_look_at = vec3_from(camera.look_at);
        obj.cam_cur_pos = obj.cam_base_pos;
        obj.base_rot = Vec3::new(camera.pitch, camera.yaw, camera.roll);
        obj.cur_rot = obj.base_rot;

        player.update(0.0);
        let pose = player.active_camera.unwrap();
        assert_eq!([pose.eye.x, pose.eye.y, pose.eye.z], [-54.0, 38.0, -3.0]);
        let forward = Vec3::normalized(&Vec3::sub(&pose.look_at, &pose.eye));
        let up = pose.up.unwrap();
        // Native CameraObject matrix from pitch -18, yaw -215, roll -370.
        for (got, expected) in [forward.x, forward.y, forward.z, up.x, up.y, up.z]
            .into_iter()
            .zip([
                0.5908764, 0.2095966, -0.77906, -0.0094027, 0.9673861, 0.2531319,
            ])
        {
            assert!((got - expected).abs() < 1e-5, "{got} != {expected}");
        }
    }

    #[test]
    fn inherited_camera_keeps_the_view_basis_translates_and_restores_it() {
        let camera = EftCamera {
            position: [400.0, 500.0, 600.0],
            look_at: [700.0, 800.0, 900.0],
            pitch: 45.0,
            yaw: 90.0,
            roll: 25.0,
            lock_look_at: true,
            inherit_current: true,
            target_mode: 0,
            target_name: Vec::new(),
        };
        let mut player = camera_adapter_player(
            camera,
            vec![
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 2.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::StopCamera,
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::Position {
                        target: [2.0, -3.0, 7.0],
                        end_velocity: None,
                        modifiers: Default::default(),
                        rollback: false,
                        time_bias: 0.0,
                        interval: 0.0,
                        interval2: 0.0,
                        is_absolute_target: false,
                    },
                },
            ],
        );
        let original = unlocked_camera_pose(
            Vec3::new(8.0, 11.0, -21.0),
            Vec3::new(10.0, 30.0, 45.0),
            &Mat44::new_identity(),
            50.0,
        );
        player.update_with_camera(0.0, Vec3::EAST, Vec3::UP, Some(original));
        player.update(1.0);
        let inherited = player.active_camera.unwrap();
        assert_eq!(
            [inherited.eye.x, inherited.eye.y, inherited.eye.z],
            [10.0, 9.0, -13.0]
        );
        assert_eq!(
            Vec3::sub(&inherited.up.unwrap(), &original.up.unwrap()).norm2(),
            0.0
        );
        let inherited_direction = Vec3::sub(&inherited.look_at, &inherited.eye);
        let original_direction = Vec3::sub(&original.look_at, &original.eye);
        assert!(Vec3::sub(&inherited_direction, &original_direction).norm() < 1e-5);
        player.update(1.0);
        let restored = player.active_camera.unwrap();
        assert_eq!(Vec3::sub(&restored.eye, &original.eye).norm2(), 0.0);
        assert_eq!(Vec3::sub(&restored.look_at, &original.look_at).norm2(), 0.0);
        assert_eq!(
            Vec3::sub(&restored.up.unwrap(), &original.up.unwrap()).norm2(),
            0.0
        );
    }

    fn camera_adapter_player(camera: EftCamera, tasks: Vec<EftTask>) -> EftCombatPlayer {
        let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        instance.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
        let effect = Rc::make_mut(&mut instance.effect);
        let obj = &mut instance.objects[0];
        obj.cam_base_pos = vec3_from(camera.position);
        obj.cam_cur_pos = obj.cam_base_pos;
        obj.cam_base_look_at = vec3_from(camera.look_at);
        obj.cur_rot = if camera.lock_look_at || camera.inherit_current {
            Vec3::new(0.0, 0.0, 0.0)
        } else {
            Vec3::new(camera.pitch, camera.yaw, camera.roll)
        };
        obj.base_rot = obj.cur_rot;
        effect.objects[0].kind = EftObjectKind::Camera(camera);
        effect.tasks = vec![EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time: 0.0,
            expect_time: -1.0,
            kind: EftTaskKind::StartCamera,
        }];
        effect.tasks.extend(tasks);
        instance.duration = 10.0;
        instance.task_clocks = vec![EftTaskClock::default(); effect.tasks.len()];
        player
    }

    #[test]
    fn absolute_camera_position_snaps_after_overlapping_motion() {
        let stage = EftCameraPose {
            eye: Vec3::new(100.0, 200.0, 300.0),
            look_at: Vec3::new(100.0, 200.0, 350.0),
            up: None,
        };
        for inherit_current in [false, true] {
            let camera = EftCamera {
                position: [10.0, 20.0, 30.0],
                look_at: [8.0, 18.0, 90.0],
                pitch: 0.0,
                yaw: 0.0,
                roll: 0.0,
                lock_look_at: true,
                inherit_current,
                target_mode: 0,
                target_name: Vec::new(),
            };
            let position = |target, expect_time, is_absolute_target| EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time,
                kind: EftTaskKind::Position {
                    target,
                    end_velocity: None,
                    modifiers: Default::default(),
                    rollback: false,
                    time_bias: 0.0,
                    interval: 0.0,
                    interval2: 0.0,
                    is_absolute_target,
                },
            };
            let mut player = camera_adapter_player(
                camera,
                vec![
                    position([4.0, -2.0, 8.0], 3.0, false),
                    position([30.0, 40.0, 50.0], 2.0, true),
                ],
            );
            player.update_with_camera(0.0, Vec3::EAST, Vec3::UP, Some(stage));
            for (dt, world_eye, inherited_eye) in [
                (1.0, [24.0, 28.0, 48.0], [115.0, 220.0, 325.0]),
                (1.5, [30.0, 40.0, 50.0], [130.0, 240.0, 350.0]),
            ] {
                player.update_with_camera(dt, Vec3::EAST, Vec3::UP, Some(stage));
                let eye = player.active_camera.unwrap().eye;
                let expected = if inherit_current {
                    inherited_eye
                } else {
                    world_eye
                };
                assert_eq!([eye.x, eye.y, eye.z], expected, "inherit={inherit_current}");
            }
        }
    }

    #[test]
    fn absolute_camera_position_matches_native_eye_rounding() {
        let mut player = camera_adapter_player(
            EftCamera {
                position: [0.0, 0.1, 0.0],
                look_at: [0.0, 0.0, 90.0],
                pitch: 0.0,
                yaw: 0.0,
                roll: 0.0,
                lock_look_at: true,
                inherit_current: false,
                target_mode: 0,
                target_name: Vec::new(),
            },
            vec![EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time: 0.9,
                kind: EftTaskKind::Position {
                    target: [0.0, 42.3, 0.0],
                    end_velocity: None,
                    modifiers: Default::default(),
                    rollback: false,
                    time_bias: 0.0,
                    interval: 0.0,
                    interval2: 0.0,
                    is_absolute_target: true,
                },
            }],
        );
        for (dt, expected) in [(0.0, 0x3dcccccd), (0.125, 0x40bec16d), (1.0, 0x42293333)] {
            player.update_with_camera(dt, Vec3::EAST, Vec3::UP, None);
            assert_eq!(player.active_camera.unwrap().eye.y.to_bits(), expected);
        }
    }

    #[test]
    fn camera_position_rollback_matches_world_eye_and_inherited_writes() {
        for inherit_current in [false, true] {
            let mut player = camera_adapter_player(
                EftCamera {
                    position: [0.0, 0.0, 0.0],
                    look_at: [0.0, 0.0, 90.0],
                    pitch: 0.0,
                    yaw: 0.0,
                    roll: 0.0,
                    lock_look_at: true,
                    inherit_current,
                    target_mode: 0,
                    target_name: Vec::new(),
                },
                vec![EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::Position {
                        target: [0.0, 2.0, 0.0],
                        end_velocity: None,
                        modifiers: Default::default(),
                        rollback: true,
                        time_bias: 0.0,
                        interval: 0.25,
                        interval2: 0.5,
                        is_absolute_target: false,
                    },
                }],
            );
            player.active[0].duration = 0.0;
            player.active[0].non_blocking = true;
            player.task_random_seed = 1;
            let stage = EftCameraPose {
                eye: Vec3::new(0.0, 100.0, 0.0),
                look_at: Vec3::new(0.0, 100.0, 90.0),
                up: None,
            };
            for (dt, y, offset_yz, seed) in [
                (0.0, 0.0, [1.0, 1.0], 0x0029e2c0),
                (0.5, 1.0, [1.0, 0.0], 0x0029e2c0),
                (0.75, 2.0, [1.0, 0.0], 0x0029e2c0),
                (0.25, 2.0, [1.0, 1.0], 0x0029e2c0),
                (0.5, 1.0, [-1.0, 0.0], 0x0029e2c0),
                (0.5, 0.0, [0.0, 0.0], 0xc823f683),
                (0.5, 0.0, [1.0, 1.0], 0xc823f683),
                (0.25, 0.5, [0.5, 0.0], 0xc823f683),
            ] {
                player.update_with_camera(dt, Vec3::EAST, Vec3::UP, Some(stage));
                let eye = player.active_camera.unwrap().eye;
                assert_eq!(
                    [eye.y, eye.z],
                    if inherit_current {
                        [stage.eye.y + offset_yz[0], offset_yz[1]]
                    } else {
                        [y, 0.0]
                    }
                );
                assert_eq!(player.task_random_seed, seed);
            }
        }
    }

    #[test]
    fn camera_permission_uses_the_native_crt_draw_boundary() {
        let mut seed = 1;
        assert!(sample_camera_permission(1.0, &mut seed));
        assert_eq!(seed, 1);
        assert!(!sample_camera_permission(0.0, &mut seed));
        assert_eq!(seed, 0x0029e2c0);
        for (mut seed, allowed) in [(0xb01bf641, true), (0xe170f641, false)] {
            assert_eq!(sample_camera_permission(0.5, &mut seed), allowed);
        }
        let draw_one = 1.0_f32 / 32767.0;
        let just_below = f32::from_bits(draw_one.to_bits() - 1);
        for (probability, allowed) in [(draw_one, true), (just_below, false)] {
            let mut seed = 0xd2c5f641;
            assert_eq!(sample_camera_permission(probability, &mut seed), allowed);
        }
    }

    #[test]
    fn embedded_camera_respects_parent_permission_over_its_own_sample() {
        for parent_allowed in [false, true] {
            let mut player = nested_sub_effect_player();
            let mut child = camera_adapter_player(
                EftCamera {
                    position: [10.0, 0.0, 0.0],
                    look_at: [20.0, 20.0, 20.0],
                    pitch: 0.0,
                    yaw: 0.0,
                    roll: 0.0,
                    lock_look_at: true,
                    inherit_current: false,
                    target_mode: 0,
                    target_name: Vec::new(),
                },
                vec![],
            )
            .active
            .pop()
            .unwrap();
            child.camera_allowed = !parent_allowed;
            player.active[0].objects[0].sub_instance = Some(Box::new(child));
            player.active[0].camera_allowed = parent_allowed;
            player.update(0.0);
            assert_eq!(player.active_camera.is_some(), parent_allowed);
        }
    }

    #[test]
    fn parented_camera_points_at_live_t1_with_the_authored_reference_offset() {
        let camera = EftCamera {
            position: [-5.0, 58.0, -74.0],
            look_at: [-6.0, 45.0, -3.0],
            pitch: 0.0,
            yaw: 0.0,
            roll: 0.0,
            lock_look_at: true,
            inherit_current: false,
            target_mode: 1,
            target_name: b"T1".to_vec(),
        };
        let mut player = camera_adapter_player(camera, vec![]);
        let target = CoreEntity::create("camera anchor".into(), false);
        target
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(110.0, 22.0, 93.0));
        let instance = &mut player.active[0];
        instance.bound_t1 = Some(target.clone());
        instance.anchor_pos = Vec3::new(50.0, 5.0, 80.0);
        instance.yaw_rad = 1.0;
        Rc::make_mut(&mut instance.effect).targets.push(EftTarget {
            name: b"T1".to_vec(),
            position: [8.0, 0.0, 156.0],
        });

        player.update(0.0);
        let first = player.active_camera.unwrap();
        let local = player.active[0].objects[0].cam_cur_look_at;
        assert!(Vec3::sub(&local, &Vec3::new(46.0, 62.0, -146.0)).norm() < 3e-5);
        target
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(110.0, 42.0, 93.0));
        player.update(0.25);
        let second = player.active_camera.unwrap();
        assert_eq!(Vec3::sub(&second.eye, &first.eye).norm2(), 0.0);
        assert_eq!(second.look_at.y - first.look_at.y, 20.0);
    }

    #[test]
    fn nested_camera_target_uses_the_parent_modeling_and_world_frames() {
        let yaw_frame = |yaw, position| {
            let mut transform = Transform::new();
            transform
                .translate(&position)
                .rotate_axis_angle_local(&Vec3::UP, yaw);
            *transform.matrix()
        };
        let world = yaw_frame(1.0, Vec3::new(50.0, 5.0, 80.0));
        let local = yaw_frame(0.35, Vec3::new(2.0, 3.0, 4.0));
        let target = camera_target_in_parent(
            Vec3::new(-6.0, 45.0, -3.0),
            Vec3::new(8.0, 0.0, 156.0),
            Vec3::new(110.0, 22.0, 93.0),
            &world,
            Some(&local),
        );
        // Native 0x607a90 with the Windows matrix backend (0x8412a0).
        assert!(Vec3::sub(&target, &Vec3::new(135.5878, 60.0, -178.33568)).norm() < 3e-5);
    }

    #[test]
    fn nested_camera_target_matches_native_windows_point_order() {
        let (world, local) = oblique_eft_frames();
        let target = camera_target_in_parent(
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(3.875, 5.75, 1.875),
            Vec3::new(world[0][3] + 8.25, world[1][3] - 2.5, world[2][3] + 4.125),
            &world,
            Some(&local),
        );
        assert_eq!(
            [target.x, target.y, target.z].map(f32::to_bits),
            [0xc232_e0a9, 0x407e_fe1e, 0x4142_5c9c]
        );
    }

    #[test]
    fn nested_camera_target_subtracts_the_offset_after_transforming_the_live_point() {
        let world = Mat44::new_identity();
        let mut local = world;
        local[0][3] = 16_777_216.0;
        let target = camera_target_in_parent(
            Vec3::new(1.0, 1.0, 0.0),
            Vec3::new_zeros(),
            Vec3::new(1.0, 0.0, 0.0),
            &world,
            Some(&local),
        );
        assert_eq!(target.x.to_bits(), 0x4b80_0000);
        assert_eq!(target.y, 1.0);
    }

    #[test]
    fn socket_parented_camera_target_uses_the_root_modeling_frame() {
        let camera = EftCamera {
            look_at: [-6.0, 45.0, -3.0],
            lock_look_at: true,
            target_mode: 1,
            target_name: b"T1".to_vec(),
            ..Default::default()
        };
        let mut player = camera_adapter_player(camera, vec![]);
        let socket = CoreEntity::create("camera socket".into(), true);
        socket
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(50.0, 5.0, 80.0))
            .rotate_axis_angle_local(&Vec3::new(0.0, 0.0, 1.0), std::f32::consts::FRAC_PI_2);
        socket
            .inner::<CoreEntity>()
            .update_world_transform(&Transform::new());
        let target = CoreEntity::create("camera target".into(), false);
        target
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(110.0, 22.0, 93.0));
        let root = &mut player.active[0];
        root.attachment_socket = Some((Some(socket), Vec3::new(0.0, 1.0, 1.0)));
        root.bound_t1 = Some(target);
        Rc::make_mut(&mut root.effect).targets.push(EftTarget {
            name: b"T1".to_vec(),
            position: [8.0, 0.0, 156.0],
        });
        player.update(0.0);
        let local = player.active[0].objects[0].cam_cur_look_at;
        assert!(Vec3::sub(&local, &Vec3::new(57.0, 3.0, -227.0)).norm() < 1e-4);
    }

    #[test]
    fn interrupted_camera_tracks_restore_their_own_snapshot_not_a_global_stack() {
        let camera = |position| EftCamera {
            position,
            look_at: [30.0, 40.0, 50.0],
            pitch: 0.0,
            yaw: 0.0,
            roll: 0.0,
            lock_look_at: true,
            inherit_current: false,
            target_mode: 0,
            target_name: Vec::new(),
        };
        let initial = EftCameraPose {
            eye: Vec3::new(1.0, 2.0, 3.0),
            look_at: Vec3::new(1.0, 2.0, 20.0),
            up: Some(Vec3::UP),
        };
        let mut player = camera_adapter_player(camera([4.0, 5.0, 6.0]), vec![]);
        player.active[0].tag = Some("first".into());
        player.update_with_camera(0.0, Vec3::EAST, Vec3::UP, Some(initial));
        let mut second = camera_adapter_player(
            camera([7.0, 8.0, 9.0]),
            vec![
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::ShowObj,
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 1.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::HideObj,
                },
            ],
        )
        .active
        .pop()
        .unwrap();
        second.tag = Some("second".into());
        player.active.push(second);
        player.update(0.0);
        player.stop_tag("first");
        player.update(0.0);
        assert_eq!(player.active_camera.unwrap().eye.x, 7.0);
        player.update(1.0);
        let restored = player.active_camera.unwrap();
        assert_eq!(
            [restored.eye.x, restored.eye.y, restored.eye.z],
            [4.0, 5.0, 6.0]
        );
        player.update(0.0);
        assert!(
            player.active_camera.is_none(),
            "restoration must not keep an interrupted track active"
        );
    }

    #[test]
    fn camera_writes_follow_all_start_tasks_in_registration_order() {
        let camera = |x| EftCamera {
            position: [x, 5.0, 6.0],
            look_at: [30.0, 40.0, 50.0],
            pitch: 0.0,
            yaw: 0.0,
            roll: 0.0,
            lock_look_at: true,
            inherit_current: false,
            target_mode: 0,
            target_name: Vec::new(),
        };
        let initial = EftCameraPose {
            eye: Vec3::new(1.0, 2.0, 3.0),
            look_at: Vec3::new(1.0, 2.0, 20.0),
            up: Some(Vec3::UP),
        };

        for delayed_first in [false, true] {
            let mut player = camera_adapter_player(camera(4.0), vec![]);
            player.active[0].tag = Some("first effect".into());
            if delayed_first {
                Rc::make_mut(&mut player.active[0].effect).tasks[0].wait_time = 1.0;
            }
            let mut second = camera_adapter_player(camera(7.0), vec![])
                .active
                .pop()
                .unwrap();
            second.tag = Some("second effect".into());
            player.active.push(second);
            player.update_with_camera(0.0, Vec3::EAST, Vec3::UP, Some(initial));
            assert_eq!(player.active_camera.unwrap().eye.x, 7.0);
            if delayed_first {
                player.update(1.0);
                assert_eq!(player.active_camera.unwrap().eye.x, 4.0);
                player.stop_tag("second effect");
                player.stop_tag("first effect");
            } else {
                player.stop_tag("first effect");
                player.stop_tag("second effect");
            }
            player.update(0.0);
            // Same-tick starts both saved the original view. A later start saves the visible shot.
            let expected = if delayed_first { 7.0 } else { 1.0 };
            assert_eq!(player.active_camera.unwrap().eye.x, expected);
        }
    }

    #[test]
    fn locked_camera_publishes_with_a_subunit_target_separation() {
        for separation in [0.25, 1.0, 2.0] {
            let mut player = camera_adapter_player(
                EftCamera {
                    position: [4.0, 5.0, 6.0],
                    look_at: [4.0 + separation, 5.0, 6.0],
                    pitch: 0.0,
                    yaw: 0.0,
                    roll: 0.0,
                    lock_look_at: true,
                    inherit_current: false,
                    target_mode: 0,
                    target_name: Vec::new(),
                },
                vec![],
            );
            player.update(0.0);
            let pose = player.active_camera.expect("locked camera should publish");
            assert_eq!([pose.eye.x, pose.eye.y, pose.eye.z], [4.0, 5.0, 6.0]);
            assert_eq!(
                [pose.look_at.x, pose.look_at.y, pose.look_at.z],
                [4.0 + separation, 5.0, 6.0]
            );
        }
    }

    #[test]
    fn locked_camera_keeps_the_up_axis_of_a_tilted_root_or_socket() {
        for socket_bound in [false, true] {
            let mut player = camera_adapter_player(
                EftCamera {
                    position: [0.0; 3],
                    look_at: [0.0, 0.0, 10.0],
                    pitch: 0.0,
                    yaw: 0.0,
                    roll: 0.0,
                    lock_look_at: true,
                    inherit_current: false,
                    target_mode: 0,
                    target_name: Vec::new(),
                },
                vec![],
            );
            let mut tilt = Transform::new();
            tilt.rotate_axis_angle_local(&Vec3::new(0.0, 0.0, 1.0), std::f32::consts::FRAC_PI_2);
            let root = &mut player.active[0];
            let (expected_up, expected_forward) = if socket_bound {
                let socket = CoreEntity::create("camera fixture socket".into(), true);
                socket.transform().borrow_mut().set_matrix(*tilt.matrix());
                socket
                    .inner::<CoreEntity>()
                    .update_world_transform(&Transform::new());
                root.attachment_socket = Some((Some(socket), Vec3::new_zeros()));
                (Vec3::new(0.0, 0.0, 1.0), Vec3::EAST)
            } else {
                root.root_orientation = Some(EftRootOrientation::Fixed(*tilt.matrix()));
                (Vec3::new(-1.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 1.0))
            };
            player.update(0.0);
            let pose = player.active_camera.unwrap();
            let up = pose.up.expect("tilted parent supplies camera up");
            let forward = Vec3::normalized(&Vec3::sub(&pose.look_at, &pose.eye));
            assert!(Vec3::sub(&up, &expected_up).norm() < 1e-5);
            assert!(Vec3::sub(&forward, &expected_forward).norm() < 1e-5);
        }
    }

    #[test]
    #[ignore = "requires extracted original camera EFT assets; set PAL4_ASSET_ROOT"]
    fn shipped_locked_ground_cameras_publish_their_authored_roll() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let dir =
            Path::new(&std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&dir)),
        );
        let scene = CoreScene::create();
        let origin = Vec3::new_zeros();
        for name in ["CA12", "CA13", "CA14"] {
            let mut player = EftCombatPlayer::new();
            assert!(
                player.play_owner_managed_tagged("ground", name, origin, origin, &scene, &loader)
            );
            player.update(0.0);
            let pose = player.active_camera.expect(name);
            assert!(pose.up.expect("authored half-turn roll").y < -0.5, "{name}");
        }
    }

    #[test]
    fn rotate_unlocks_from_the_look_at_frame_then_applies_the_task_stop_lock() {
        for (locked_look_at, is_absolute_target) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let mut player = camera_adapter_player(
                EftCamera {
                    position: [0.0; 3],
                    look_at: [10.0, 0.0, 10.0],
                    pitch: 120.0,
                    yaw: -35.0,
                    roll: 45.0,
                    lock_look_at: true,
                    inherit_current: false,
                    target_mode: 0,
                    target_name: Vec::new(),
                },
                vec![EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 2.0,
                    kind: EftTaskKind::Rotate {
                        angle: [0.0, 0.0, if is_absolute_target { 30.0 } else { 15.0 }],
                        add_velocity: false,
                        end_velocity: [5.0, 10.0, 35.0],
                        rollback: false,
                        locked_look_at,
                        time_bias: 0.0,
                        interval: 0.0,
                        interval2: 0.0,
                        is_absolute_target,
                    },
                }],
            );
            player.update(0.0);
            assert!(player.active_camera.unwrap().up.unwrap().x < -0.1);
            player.update(1.0);
            let pose = player.active_camera.unwrap();
            let forward = Vec3::normalized(&Vec3::sub(&pose.look_at, &pose.eye));
            assert!(forward.y > 0.1 && pose.up.unwrap().x < -0.1);
            player.update(1.0);
            assert!(player.active_camera.unwrap().up.unwrap().x < -0.1);
            assert_eq!(
                player.active[0].objects[0].cur_rot.z,
                if locked_look_at {
                    0.0
                } else if is_absolute_target {
                    35.0
                } else {
                    30.0
                }
            );
        }
    }

    #[test]
    fn orbit_matches_original_three_axis_acceleration_and_overshoot_correction() {
        let mut player = camera_adapter_player(
            EftCamera {
                position: [8.0, 12.0, -20.0],
                look_at: [100.0, 100.0, 100.0],
                pitch: 0.0,
                yaw: 0.0,
                roll: 0.0,
                lock_look_at: true,
                inherit_current: false,
                target_mode: 0,
                target_name: Vec::new(),
            },
            vec![EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time: 2.0,
                kind: EftTaskKind::Revolute {
                    angle: [2.0, 1.0, -1.0],
                    camera_target: false,
                    origin: [1.0, 5.0, -2.0],
                    center_velocity: [8.0, 20.0, 35.0],
                    end_center_velocity: [12.0, 40.0, 55.0],
                    animate_center: true,
                    correct_result: true,
                },
            }],
        );
        player.update(0.0);
        // Native task Start/Update/Stop goldens; the last tick must preserve the eye.
        for (dt, expected) in [
            (1.0, [-5.635644, 9.533816, -20.798946]),
            (1.25, [-12.068401, -4.325039, -9.827071]),
            (0.25, [-12.068401, -4.325039, -9.827071]),
        ] {
            player.update(dt);
            let eye = player.active_camera.unwrap().eye;
            assert!(
                Vec3::sub(&eye, &vec3_from(expected)).norm() < 2e-5,
                "{eye:?}"
            );
        }
    }

    #[test]
    fn position_task_velocity_mode_composes_with_revolute_like_ca16() {
        // Mirrors native `CA16.eft` (Lingsha command camera):
        // Camera starts at (-5, 58, -74) looking at (-6.278, 45.479, -3.606),
        // with RevoluteTask (Angle_y = -5.0) and PositionTask tapering Y velocity
        // from 2 units/sec to zero over 12 seconds.
        let effect = Rc::new(EftEffect {
            camera_start: 0.0,
            distance_clip: 0.0,
            objects: vec![EftObject {
                label: "jt".into(),
                kind: EftObjectKind::Camera(EftCamera {
                    position: [-5.0, 58.0, -74.0],
                    look_at: [-6.278, 45.479, -3.606],
                    pitch: 45.0,
                    yaw: 180.0,
                    roll: 0.0,
                    lock_look_at: true,
                    inherit_current: false,
                    target_mode: 0,
                    target_name: Vec::new(),
                }),
            }],
            tasks: vec![
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: -1.0,
                    kind: EftTaskKind::StartCamera,
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 12.0,
                    kind: EftTaskKind::Revolute {
                        angle: [0.0, -5.0, 0.0],
                        camera_target: true,
                        origin: [6.722, 50.479, 153.606],
                        center_velocity: [0.0; 3],
                        end_center_velocity: [0.0; 3],
                        animate_center: true,
                        correct_result: false,
                    },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 12.0,
                    kind: EftTaskKind::Position {
                        target: [0.0, 2.0, 0.0],
                        end_velocity: Some([0.0; 3]),
                        modifiers: Default::default(),
                        rollback: false,
                        time_bias: 0.0,
                        interval: 0.0,
                        interval2: 0.0,
                        is_absolute_target: false,
                    },
                },
            ],
            targets: vec![],
            ..Default::default()
        });

        let mut player = EftCombatPlayer::new();
        player.active.push(ActiveEftInstance {
            tag: Some("ui_control".into()),
            action: None,
            cached_root: None,
            non_blocking: true,
            looping: true,
            script_repeats: None,
            duration: 12.0,
            task_clocks: vec![EftTaskClock::default(); effect.tasks.len()],
            effect,
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            target_pos: Vec3::new(0.0, 0.0, 0.0),
            bound_t1: None,
            attachment_socket: None,
            camera_allowed: true,
            prepared: true,
            particle_preroll_pending: false,
            yaw_rad: 0.0,
            root_orientation: None,
            parent_scale: Vec3::new(1.0, 1.0, 1.0),
            age: 0.0,
            drain: None,
            parent_drain_latched: false,
            nested_objects_pending: false,
            poll_order: 0,
            amf_slot: None,
            objects: vec![EftObjectRuntime {
                visible: true,
                base_pos: Vec3::new(-5.0, 58.0, -74.0),
                base_rot: Vec3::new(45.0, 180.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0; 4],
                cur_pos: Vec3::new(-5.0, 58.0, -74.0),
                cur_rot: Vec3::new(45.0, 180.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_color: [1.0; 4],
                entity: None,
                clump_slot: None,
                clump_color: None,
                clump_animation: None,
                clump_retained_scale: None,
                clump_frame_written: false,
                quad_entity: None,
                quad_capacity: 0,
                quad_texture_dims: (32, 32),
                particles: vec![],
                particle_color: EftParticleColorControl::default(),
                particle_emission: ParticleEmissionControl::default(),
                particle_order: 0,
                particle_render_frame: None,
                emit_accum: 0.0,
                rump: EftRumpTrail::default(),
                trail: EftDynamicStripTrail::default(),
                sequence: EftSequencePlayback::default(),
                thunder_points: vec![],
                thunder_timer: 0.0,
                camera_active: false,
                camera: EftCameraRuntime::default(),
                cam_base_pos: Vec3::new(-5.0, 58.0, -74.0),
                cam_base_look_at: Vec3::new(-6.278, 45.479, -3.606),
                cam_cur_pos: Vec3::new(-5.0, 58.0, -74.0),
                cam_cur_look_at: Vec3::new(-6.278, 45.479, -3.606),
                sub_instance: None,
                sub_playing: false,
                sound: None,
                sub_looping: false,
            }],
        });

        // The native adapter treats CA16's Angle_y=-5 as a signed correction:
        // the eye moves 30 units away from the target Y plus 8.5 from PositionTask.
        player.update(0.0);
        for _ in 0..6 {
            player.update(1.0);
        }
        let cam = player.active_camera.expect("CA16 camera should be active");
        assert!(Vec3::sub(&cam.eye, &Vec3::new(-5.0, 96.5, -74.0)).norm() < 1e-3);
    }

    #[test]
    fn scale_and_rotate_tasks_respect_result_velocity_vs_target() {
        let effect = Rc::new(EftEffect {
            camera_start: 0.0,
            distance_clip: 0.0,
            objects: vec![EftObject {
                label: "obj".into(),
                kind: EftObjectKind::Other {
                    class_name: "MeshObj".into(),
                    position: [0.0; 3],
                },
            }],
            tasks: vec![
                // Result == 0 -> velocity: +0.5 scale/sec over 4.0s => at t=2.0s, +1.0 => 2.0
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 4.0,
                    kind: EftTaskKind::Scale {
                        scale: [0.5, 0.0, 0.0],
                        rollback: false,
                        time_bias: 0.0,
                        interval: 0.0,
                        interval2: 0.0,
                        is_absolute_target: false,
                    },
                },
                // Result == 0 -> angular velocity: 90 deg/sec over 4.0s => at t=2.0s, +180 deg
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 4.0,
                    kind: EftTaskKind::Rotate {
                        angle: [0.0, 90.0, 0.0],
                        add_velocity: false,
                        end_velocity: [0.0; 3],
                        locked_look_at: false,
                        rollback: false,
                        time_bias: 0.0,
                        interval: 0.0,
                        interval2: 0.0,
                        is_absolute_target: false,
                    },
                },
            ],
            targets: vec![],
            ..Default::default()
        });

        let mut player = EftCombatPlayer::new();
        player.active.push(ActiveEftInstance {
            tag: None,
            action: None,
            cached_root: None,
            non_blocking: true,
            looping: false,
            script_repeats: None,
            duration: 4.0,
            task_clocks: vec![EftTaskClock::default(); effect.tasks.len()],
            effect,
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            target_pos: Vec3::new(0.0, 0.0, 0.0),
            bound_t1: None,
            attachment_socket: None,
            camera_allowed: true,
            prepared: true,
            particle_preroll_pending: false,
            yaw_rad: 0.0,
            root_orientation: None,
            parent_scale: Vec3::new(1.0, 1.0, 1.0),
            age: 0.0,
            drain: None,
            parent_drain_latched: false,
            nested_objects_pending: false,
            poll_order: 0,
            amf_slot: None,
            objects: vec![EftObjectRuntime {
                visible: true,
                base_pos: Vec3::new(0.0, 0.0, 0.0),
                base_rot: Vec3::new(0.0, 10.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0; 4],
                cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cur_rot: Vec3::new(0.0, 10.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_color: [1.0; 4],
                entity: None,
                clump_slot: None,
                clump_color: None,
                clump_animation: None,
                clump_retained_scale: None,
                clump_frame_written: false,
                quad_entity: None,
                quad_capacity: 0,
                quad_texture_dims: (32, 32),
                particles: vec![],
                particle_color: EftParticleColorControl::default(),
                particle_emission: ParticleEmissionControl::default(),
                particle_order: 0,
                particle_render_frame: None,
                emit_accum: 0.0,
                rump: EftRumpTrail::default(),
                trail: EftDynamicStripTrail::default(),
                sequence: EftSequencePlayback::default(),
                thunder_points: vec![],
                thunder_timer: 0.0,
                camera_active: false,
                camera: EftCameraRuntime::default(),
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
                sub_instance: None,
                sub_playing: false,
                sound: None,
                sub_looping: false,
            }],
        });

        player.update(0.0);
        player.update(2.0);
        let obj = &player.active[0].objects[0];
        assert!(
            (obj.cur_scale.x - 2.0).abs() < 1e-3,
            "got {}",
            obj.cur_scale.x
        );
        assert!(
            (obj.cur_scale.y - 1.0).abs() < 1e-3,
            "got {}",
            obj.cur_scale.y
        );
        assert!(
            (obj.cur_rot.y - 190.0).abs() < 1e-3,
            "got {}",
            obj.cur_rot.y
        );
    }

    #[test]
    fn thunder_refresh_waits_for_the_native_gate_and_drops_overshoot() {
        for (fps, frames) in [
            (
                40.0,
                &[
                    (0.1, true),
                    (0.01, false),
                    (0.015, false),
                    (0.00009, true),
                    (0.00001, true),
                ][..],
            ),
            (40.0, &[(0.0, true), (0.00005, true), (0.00005, false)]),
            (0.0, &[(0.0, true), (0.01, true), (0.01, true)]),
            (0.5, &[(1.0, false), (0.99, false), (0.1, true)]),
            (30.0, &[(0.016, false), (0.016, false), (0.016, true)]),
        ] {
            let mut elapsed = 0.0;
            for &(dt, refresh) in frames {
                advance_thunder_refresh(&mut elapsed, fps, dt);
                assert_eq!(
                    thunder_refresh_due(elapsed),
                    refresh,
                    "fps={fps}, dt={dt}, elapsed={elapsed}",
                );
            }
        }
        for (fps, elapsed, deadline_tick, held) in [
            (30.0, 0x3b88_8889, 0x3cee_eeef, 0x3d08_8888),
            (40.0, 0x3b4c_cccd, 0x3cb3_3333, 0x3ccc_cccc),
        ] {
            for (dt, expected) in [(deadline_tick - 1, held), (deadline_tick, 0)] {
                let mut elapsed = f32::from_bits(elapsed);
                advance_thunder_refresh(&mut elapsed, fps, f32::from_bits(dt));
                assert_eq!(elapsed.to_bits(), expected, "fps={fps}, dt={dt:#x}");
            }
        }
    }

    #[test]
    fn thunder_hide_and_restart_keep_the_cached_ribbon_until_refresh() {
        let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        let effect = Rc::make_mut(&mut instance.effect);
        effect.camera_start = 1.0;
        effect.tasks.clear();
        instance.task_clocks.clear();
        effect.objects[0].kind = EftObjectKind::Thunder(EftThunder {
            fps: 40.0,
            local_model: true,
            ..Default::default()
        });
        let object = &mut instance.objects[0];
        object.sub_instance = None;
        object.visible = false;
        object.thunder_timer = 0.01;
        object.thunder_points = vec![
            [Vec3::new(1.0, 2.0, 0.0), Vec3::new(3.0, 2.0, 0.0)],
            [Vec3::new(1.0, 4.0, 0.0), Vec3::new(3.0, 4.0, 0.0)],
        ];
        let entity = CoreEntity::create("cached-thunder-ribbon".into(), false);
        let draw = capture_quad_mesh(&entity, 1);
        entity
            .get_rendering_component()
            .unwrap()
            .set_transparent_order(0, (2, 0));
        object.quad_entity = Some(entity.clone());
        object.quad_capacity = 1;

        player.update(0.1);
        player.prepare_effect_draws(Vec3::new_zeros());
        assert!(!entity.visible());
        let object = &mut player.active[0].objects[0];
        assert_eq!(object.thunder_timer, 0.01);
        object.visible = true;
        player.update(0.0);
        player.prepare_effect_draws(Vec3::new_zeros());
        assert!(entity.visible());
        assert_eq!(draw.0.borrow().position(0).unwrap().x, 1.0);

        let seed = player.task_random_seed;
        let instance = &mut player.active[0];
        complete_task_group(instance, &mut None);
        assert!(!entity.visible());
        restart_instance(instance);
        prepare_playback(instance, &mut player.task_random_seed, None);
        instance.objects[0].visible = true;
        player.update(0.005);
        player.prepare_effect_draws(Vec3::new_zeros());
        assert!(entity.visible());
        assert_eq!(draw.0.borrow().position(0).unwrap().x, 1.0);
        assert!((player.active[0].objects[0].thunder_timer - 0.015).abs() < 1e-8);
        assert_eq!(player.task_random_seed, seed);

        player.update(0.011);
        player.prepare_effect_draws(Vec3::new_zeros());
        // A fresh zero-length bolt has no rows; this drops the old ribbon.
        assert_eq!(player.active[0].objects[0].thunder_timer, 0.0);
        assert!(!entity.visible());
    }

    #[test]
    fn eft_smooth_stop_quantizes_visible_alpha_each_tick() {
        use fileformats::pal4::eft::EftClump;

        for kind in [
            EftObjectKind::Billboard(EftBillboard::default()),
            EftObjectKind::Clump(EftClump::default()),
            EftObjectKind::Cylinder(EftCylinder::default()),
            EftObjectKind::SequenceAnim(EftSequenceAnim::default()),
            EftObjectKind::Strip(EftStrip::default()),
            EftObjectKind::Thunder(EftThunder::default()),
        ] {
            let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
            let instance = &mut player.active[0];
            if matches!(kind, EftObjectKind::Thunder(_)) {
                instance.objects[0].quad_capacity = 1;
            }
            Rc::make_mut(&mut instance.effect).objects[0].kind = kind;
            let object = &mut instance.objects[0];
            object.cur_color = rgba_u8_to_f32([24, 48, 96, 100]);
            object.visible = false;
            begin_instance_drain(instance);
            for (visible, dt, alpha) in [
                (false, 0.25, 100),
                (true, 0.016, 98),
                (true, 0.016, 96),
                (true, 0.4, 46),
                (true, 0.5, 0),
            ] {
                player.active[0].objects[0].visible = visible;
                player.update(dt);
                let color = player.active[0].objects[0].cur_color;
                assert_eq!(color, rgba_u8_to_f32([24, 48, 96, alpha]));
            }
        }
    }

    #[test]
    fn thunder_position_tasks_keep_the_last_destination_until_restart() {
        let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        let object = &mut instance.objects[0];
        object.sub_instance = None;
        object.base_pos = Vec3::new(4.0, 6.0, 8.0);
        object.cur_pos = object.base_pos;
        let effect = Rc::make_mut(&mut instance.effect);
        effect.objects[0].kind = EftObjectKind::Thunder(EftThunder {
            local_model: true,
            ..Default::default()
        });
        effect.tasks = [(0.0, [8.0, 14.0, 20.0]), (0.75, [12.0, 22.0, 32.0])]
            .into_iter()
            .map(|(wait_time, target)| EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time,
                expect_time: 0.5,
                kind: EftTaskKind::Position {
                    target,
                    end_velocity: None,
                    modifiers: Default::default(),
                    rollback: false,
                    time_bias: 0.0,
                    interval: 0.0,
                    interval2: 0.0,
                    is_absolute_target: true,
                },
            })
            .collect();
        instance.task_clocks = vec![EftTaskClock::default(); 2];
        keep_position_fixture_visible(instance);

        for (dt, expected) in [
            (0.0, [4.0, 6.0, 8.0]),
            (0.25, [6.0, 10.0, 14.0]),
            (0.25, [8.0, 14.0, 20.0]),
            (0.25, [8.0, 14.0, 20.0]),
            (0.25, [10.0, 18.0, 26.0]),
            (0.25, [12.0, 22.0, 32.0]),
            (0.25, [12.0, 22.0, 32.0]),
        ] {
            player.update(dt);
            let pos = player.active[0].objects[0].cur_pos;
            assert_eq!([pos.x, pos.y, pos.z], expected);
        }
        restart_instance(&mut player.active[0]);
        player.update(0.0);
        let pos = player.active[0].objects[0].cur_pos;
        assert_eq!([pos.x, pos.y, pos.z], [4.0, 6.0, 8.0]);
    }

    #[test]
    fn thunder_distance_clip_uses_the_inclusive_3d_limit() {
        let start = Vec3::new(100.0, 0.0, 1400.0);
        let eye = Vec3::new(100.0, 0.0, 200.0);
        assert!(effect_within_clip(true, start, eye, 1200.0));
        let beyond = Vec3::new(100.0, 1.0, 1400.0);
        assert!(!effect_within_clip(true, beyond, eye, 1200.0));
        assert!(effect_within_clip(true, beyond, eye, 1800.0));
        assert!(effect_within_clip(false, beyond, eye, 1200.0));

        let eye = Vec3::new_zeros();
        for (y, z, admitted) in [
            (0.25, 0.0, true),
            (0.25, 0.25, false),
            (f32::from_bits(0x3e80_0001), 0.0, false),
        ] {
            assert_eq!(
                effect_within_clip(true, Vec3::new(1200.0, y, z), eye, 1200.0),
                admitted,
                "near clip at (1200, {y}, {z})"
            );
        }
    }

    #[test]
    #[cfg(not(vita))]
    fn thunder_draw_follows_task_and_particle_updates_on_the_shared_crt() {
        use radiance::scene::CoreScene;

        let loader = sequence_atlas_fixture_loader();
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let random = loader.crt_random();
        player.shared_random = Some(random.clone());
        let spec = EftThunder {
            position: [0.0, 200.0, 0.0],
            target: [0.0, -100.0, 0.0],
            local_model: true,
            scale: [1.0; 3],
            fps: 40.0,
            size_gradual: true,
            min_range: 0.06,
            max_range: 0.06,
            section_min_width: 0.05,
            section_max_width: 0.1,
            section_min_height: 0.1,
            section_max_height: 0.2,
            color_rgba: [255; 4],
            ..Default::default()
        };
        for (order, texture) in [
            "sequence-fixture.png",
            "sequence-fixture.png",
            "missing.png",
        ]
        .into_iter()
        .enumerate()
        {
            let mut instance = player
                .build_instance(
                    None,
                    Rc::new(EftEffect {
                        distance_clip: 1.0,
                        objects: vec![EftObject {
                            label: "bolt".into(),
                            kind: EftObjectKind::Thunder(EftThunder {
                                texture: texture.into(),
                                ..spec.clone()
                            }),
                        }],
                        ..Default::default()
                    }),
                    Vec3::new_zeros(),
                    Vec3::new_zeros(),
                    0.0,
                    Vec3::new(1.0, 1.0, 1.0),
                    false,
                    true,
                    &scene,
                    &loader,
                    0,
                    false,
                )
                .unwrap();
            let object = &mut instance.objects[0];
            object.visible = true;
            if order == 2 {
                begin_instance_drain(&mut instance);
                player.active.push(instance);
                continue;
            }
            let entity = object.quad_entity.as_ref().unwrap();
            let _capture = capture_quad_mesh(entity, object.quad_capacity);
            entity
                .get_rendering_component()
                .unwrap()
                .set_transparent_order(0, (2, order as u64));
            player.active.insert(0, instance);
        }
        *random.state() = 0x18d70e33;
        let far = Vec3::new(0.0, 150.0, 1500.0);
        let near = Vec3::new(0.0, 200.0, 100.0);
        player.update(0.025);
        player.prepare_effect_draws(far);
        assert_eq!(*random.state(), 0x18d70e33);
        player.update(0.01);
        player.prepare_effect_draws(near);
        assert_eq!(*random.state(), 0x18d70e33);
        let missing = &player.active[2].objects[0];
        assert!(missing.quad_entity.is_none());
        assert_eq!(missing.thunder_timer, 0.0);
        assert_eq!(missing.cur_color[3], 1.0);

        let mut emitter = particle_color_task_player(false).active.remove(0);
        emitter.particle_preroll_pending = false;
        let EftObjectKind::Particle(spec) = &mut Rc::make_mut(&mut emitter.effect).objects[0].kind
        else {
            unreachable!();
        };
        spec.max_prt = 0;
        spec.emit_gap = 2.0;
        spec.emit_gap_bias = 0.25;
        player.active.push(emitter);
        player.active.push(
            scale_task_player(true, true, 1.0, 0.25, 0.0, 0.0)
                .active
                .remove(0),
        );
        *random.state() = 0xd3397030;
        player.update_with_camera(
            0.02,
            Vec3::EAST,
            Vec3::UP,
            Some(EftCameraPose {
                eye: far,
                look_at: Vec3::new_zeros(),
                up: None,
            }),
        );
        let duration = player.active[4].task_clocks[0].vector.unwrap().duration;
        let gap = player.active[3].objects[0].particle_emission.next_gap();
        assert!((duration - (0.75 + 0.5 * (6359.0 / 32767.0))).abs() < 1e-6);
        assert_eq!(gap, 1.75);
        assert_eq!(*random.state(), 42, "Thunder must not draw during update");
        player.prepare_effect_draws(near);
        assert_eq!(*random.state(), 0xf406f662);
        assert!(player.active[2].objects[0].thunder_points.is_empty());
        for (instance, row_y) in player.active.iter().zip([180.7889, 184.54665]) {
            let object = &instance.objects[0];
            assert!(object.quad_entity.as_ref().unwrap().visible());
            assert_eq!(object.thunder_points.len(), 8);
            assert!((object.thunder_points[1][0].y - row_y).abs() < 1e-4);
        }
        assert_eq!(random.script_integer(0, 100), 45);
    }

    #[test]
    fn thunder_local_endpoint_inherits_world_frame_and_ignores_name_and_lock() {
        let mut frame = Mat44::new_identity();
        frame[0] = [0.0, 0.0, 4.0, 100.0];
        frame[1] = [0.0, 2.0, 0.0, 10.0];
        frame[2] = [-3.0, 0.0, 0.0, 200.0];
        let targets = [EftTarget {
            name: b"T1".to_vec(),
            position: [999.0; 3],
        }];
        let bound_t1 = CoreEntity::create("thunder target".into(), false);
        for lock_target in [false, true] {
            let spec = EftThunder {
                target: [5.0, -8.0, 3.0],
                target_name: b"T1".to_vec(),
                local_model: true,
                lock_target,
                ..Default::default()
            };
            let end = resolve_thunder_end(
                &spec,
                &targets,
                Some(&bound_t1),
                &frame,
                &Mat44::new_identity(),
            );
            assert_eq!([end.x, end.y, end.z], [112.0, -6.0, 185.0]);
        }
    }

    #[test]
    fn thunder_nonlocal_endpoint_samples_live_static_or_missing_points() {
        let mut world = Mat44::new_identity();
        world[0][3] = 100.0;
        world[1][3] = 20.0;
        world[2][3] = 30.0;
        let mut local = Mat44::new_identity();
        local[0][3] = 10.0;
        local[1][3] = 3.0;
        local[2][3] = 4.0;
        let spec = EftThunder {
            target: [5.0, -8.0, 3.0],
            target_name: b"T1".to_vec(),
            ..Default::default()
        };
        let named = [EftTarget {
            name: b"T1".to_vec(),
            position: [112.0, 24.0, 46.0],
        }];
        let bound_t1 = CoreEntity::create("thunder target".into(), false);
        for (targets, live, scale_x, expected) in [
            (named.as_slice(), None, 1.0, [22.0, 7.0, 20.0]),
            (
                named.as_slice(),
                Some(Vec3::new(115.0, 25.0, 48.0)),
                1.0,
                [25.0, 8.0, 22.0],
            ),
            (
                named.as_slice(),
                Some(Vec3::new(112.0, 29.0, 46.0)),
                1.0,
                [22.0, 12.0, 20.0],
            ),
            (&[], None, 1.0, [-90.0, -17.0, -26.0]),
            (named.as_slice(), None, 0.0, [22.0, 3.0, 4.0]),
            (
                named.as_slice(),
                None,
                f32::EPSILON / 2.0,
                [201_326_592.0, 7.0, 20.0],
            ),
        ] {
            world[0][0] = scale_x;
            let live = live.map(|pos| {
                bound_t1.transform().borrow_mut().set_position(&pos);
                &bound_t1
            });
            let end = resolve_thunder_end(&spec, targets, live, &world, &local);
            assert_eq!([end.x, end.y, end.z], expected);
        }
    }

    fn oblique_eft_frames() -> (Mat44, Mat44) {
        let mut world = Mat44::new_identity();
        world[0] = [1.27, 0.14, -0.61, 104.2];
        world[1] = [-0.32, 0.91, 0.20, -37.4];
        world[2] = [0.81, -0.28, 1.31, 79.8];
        let mut local = Mat44::new_identity();
        local[0] = [0.68, -0.14, 0.18, 12.35];
        local[1] = [0.125, 1.11, -0.34, 4.7];
        local[2] = [-0.26, 0.63, 0.73, -9.41];
        (world, local)
    }

    #[test]
    fn thunder_nonlocal_endpoint_matches_native_oblique_frames() {
        let (world, local) = oblique_eft_frames();
        let spec = EftThunder {
            target_name: b"T1".to_vec(),
            ..Default::default()
        };
        let targets = [EftTarget {
            name: b"T1".to_vec(),
            position: [114.125, -26.91, 82.7],
        }];
        let end = resolve_thunder_end(&spec, &targets, None, &world, &local);
        assert_eq!(
            [end.x, end.y, end.z].map(f32::to_bits),
            [0x4173_4964, 0x41a3_6128, 0xbfeb_acf0]
        );
    }

    #[test]
    fn thunder_rows_match_native_geometry_and_random_consumption() {
        for (lock, size_gradual, range_gradual, count, state, first, last) in [
            (
                false,
                true,
                false,
                8,
                0x97cb95a6,
                0.3643145,
                [-6.179617, -3.769341],
            ),
            (true, true, false, 8, 0x9b8020cc, 0.3643145, [-2.5, 0.0]),
            (
                false,
                true,
                true,
                8,
                0xc425cb14,
                -7.439229,
                [-4.3986483, 0.47331157],
            ),
            (true, true, true, 8, 0x0e834150, -7.5341678, [-2.5, 0.0]),
            (
                false,
                false,
                false,
                9,
                0x6b4d62cd,
                -5.146764,
                [-3.6405377, 4.0597553],
            ),
        ] {
            let mut seed = 42;
            let mut rows = Vec::new();
            let spec = EftThunder {
                lock_target: lock,
                size_gradual,
                range_gradual,
                min_range: if range_gradual { 0.03 } else { 0.06 },
                max_range: if range_gradual { 0.01 } else { 0.06 },
                section_min_height: 0.1,
                section_max_height: 0.2,
                section_min_width: 0.05,
                section_max_width: 0.1,
                ..Default::default()
            };
            build_thunder_rows(&mut rows, &mut seed, &spec, 100.0, 13);
            assert_eq!(rows.len(), count);
            assert_eq!(seed, state);
            assert!((rows[1][0].x - first).abs() < 1e-5);
            let end = rows[count - 1][0];
            assert!((end.x - last[0]).abs() < 1e-5);
            assert!((end.y - 50.0).abs() < 1e-5);
            assert!((end.z - last[1]).abs() < 1e-5);
        }
    }

    #[test]
    fn thunder_gradual_width_rounds_each_row_offset_before_applying_it() {
        let spec = EftThunder {
            size_gradual: true,
            section_min_width: 0.25,
            section_max_width: 0.75,
            section_min_height: 0.375,
            section_max_height: 0.375,
            ..Default::default()
        };
        let mut rows = Vec::new();
        build_thunder_rows(&mut rows, &mut 42, &spec, 1.0, 4);

        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows[3].map(|point| point.x.to_bits()),
            [0xbe00_0000, 0x3e00_0000]
        );
    }

    #[test]
    fn thunder_jitter_rounds_each_random_sample_without_changing_draw_order() {
        for (lock_target, gradual, second_last, final_seed) in [
            (
                false,
                true,
                [0xbeb0_4246, 0x3d94_4c3c, 0xbe32_c4dd],
                0x1bbb_0ec0,
            ),
            (
                true,
                true,
                [0xbe56_2e21, 0x3e54_7c89, 0x3d60_51c2],
                0x86e9_ab3c,
            ),
            (
                true,
                false,
                [0x3c80_eeb0, 0x3ec3_c763, 0x3e2c_8f4e],
                0x1bbb_0ec0,
            ),
        ] {
            let spec = EftThunder {
                lock_target,
                size_gradual: gradual,
                range_gradual: gradual,
                min_range: 0.3,
                max_range: 0.1,
                section_min_width: 0.25,
                section_max_width: 0.75,
                section_min_height: 0.375,
                section_max_height: 0.375,
                ..Default::default()
            };
            let mut rows = Vec::new();
            let mut seed = 42;
            build_thunder_rows(&mut rows, &mut seed, &spec, 1.0, 4);
            assert_eq!(rows.len(), 4);
            assert_eq!(seed, final_seed);
            assert_eq!(
                [rows[2][0].x, rows[2][1].x, rows[2][0].z].map(f32::to_bits),
                second_last,
                "lock={lock_target}, gradual={gradual}"
            );
            if lock_target {
                assert_eq!(rows[3].map(|point| point.z), [0.0; 2]);
            }
        }
    }

    #[test]
    fn thunder_target_lock_checks_the_rounded_endpoint_bounds() {
        let spec = EftThunder {
            lock_target: true,
            size_gradual: true,
            range_gradual: true,
            min_range: 0.3,
            max_range: 0.1,
            section_min_width: 0.25,
            section_max_width: 0.75,
            section_min_height: 0.375,
            section_max_height: 0.375,
            ..Default::default()
        };
        for (length, expected, final_seed) in [
            (2048.0, [0xc380_0000, 0x4380_0000, 0], 0x86e9_ab3c),
            (4096.0, [0xc48e_729c, 0xc2e7_29d0, 0xc423_dee1], 0xf4fe_f396),
        ] {
            let mut rows = Vec::new();
            let mut seed = 42;
            build_thunder_rows(&mut rows, &mut seed, &spec, length, 4);
            assert_eq!(rows.len(), 4);
            let [left, right] = rows[3];
            assert_eq!([left.x, right.x, left.z].map(f32::to_bits), expected);
            assert_eq!(seed, final_seed);
        }
    }

    #[test]
    fn thunder_world_points_match_native_camera_basis() {
        let spec = EftThunder {
            lock_target: true,
            size_gradual: true,
            range_gradual: true,
            min_range: 0.03,
            max_range: 0.01,
            section_min_height: 0.1,
            section_max_height: 0.2,
            section_min_width: 0.05,
            section_max_width: 0.1,
            ..Default::default()
        };
        let start = Vec3::new(8.0, -12.0, 21.0);
        let mut points = Vec::new();
        let mut seed = 42;
        rebuild_thunder_bolt_points(
            &mut points,
            &mut seed,
            start,
            Vec3::new(41.123, 84.543, 38.77),
            Vec3::new(94.0, 12.0, 132.0),
            &spec,
            12,
        );
        assert_eq!((points.len(), seed), (8, 0x0e834150));
        for (index, expected) in [
            (
                0,
                [
                    [0x4077_f048, 0xc132_376c, 0x41c0_155a],
                    [0x4142_03ee, 0xc14d_c894, 0x418f_eaa6],
                ],
            ),
            (
                1,
                [
                    [0x40a7_e7e0, 0xbf75_6680, 0x41db_f7a0],
                    [0x414e_8d85, 0xc023_bdf0, 0x41af_3db0],
                ],
            ),
            (
                7,
                [
                    [0x421c_3d76, 0x42a9_f28e, 0x4221_19d2],
                    [0x422c_be72, 0x42a8_397a, 0x4215_0f24],
                ],
            ),
        ] {
            for (point, expected) in points[index].iter().zip(expected) {
                assert_eq!(
                    [point.x, point.y, point.z].map(f32::to_bits),
                    expected,
                    "row {index}"
                );
            }
        }

        seed = 42;
        let end = Vec3::new(8.0, 88.0, 21.0);
        rebuild_thunder_bolt_points(
            &mut points,
            &mut seed,
            start,
            end,
            Vec3::new(8.0, 200.0, 21.0),
            &spec,
            12,
        );
        assert_eq!((points.len(), seed), (8, 0x0e834150));
        for [a, b] in &points {
            assert_eq!([a.x, a.y, a.z], [b.x, b.y, b.z]);
            assert_eq!([a.x, a.z], [8.0, 21.0]);
        }
        assert_eq!(points[7][0].y, 88.0);

        rebuild_thunder_bolt_points(&mut points, &mut seed, start, start, end, &spec, 12);
        assert!(points.is_empty());
        assert_eq!(seed, 0x0e834150);
    }

    fn nested_sub_effect_player() -> EftCombatPlayer {
        use fileformats::pal4::eft::{EftBillboard, EftSubEffect};

        let child_effect = EftEffect {
            camera_start: 0.0,
            distance_clip: 0.0,
            objects: vec![EftObject {
                label: "child_bb".into(),
                kind: EftObjectKind::Billboard(EftBillboard {
                    position: [0.0, 10.0, 0.0],
                    width: 20.0,
                    height: 20.0,
                    color_rgba: [255, 255, 255, 255],
                    ..Default::default()
                }),
            }],
            tasks: vec![EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time: 2.0,
                kind: EftTaskKind::ShowObj,
            }],
            targets: vec![],
            ..Default::default()
        };

        let parent_effect = Rc::new(EftEffect {
            camera_start: 0.0,
            distance_clip: 0.0,
            objects: vec![EftObject {
                label: "pick_1".into(),
                kind: EftObjectKind::SubEffect(EftSubEffect {
                    position: [5.0, 0.0, 0.0],
                    rotate: [0.0, 0.0, 0.0],
                    scale: [1.5, 1.5, 1.5],
                    effect: Some(Box::new(child_effect.clone())),
                }),
            }],
            tasks: vec![
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::PlayEffect { looping: true },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.3,
                    expect_time: 0.0,
                    kind: EftTaskKind::PlayEffect { looping: false },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.5,
                    expect_time: 0.0,
                    kind: EftTaskKind::PauseEffect,
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 1.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::StopEffect { smooth: false },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 1.25,
                    expect_time: 0.0,
                    kind: EftTaskKind::PlayEffect { looping: false },
                },
            ],
            targets: vec![],
            ..Default::default()
        });

        let sub_instance = ActiveEftInstance {
            tag: None,
            action: None,
            cached_root: None,
            non_blocking: true,
            looping: false,
            script_repeats: None,
            duration: 2.0,
            task_clocks: vec![EftTaskClock::default(); child_effect.tasks.len()],
            effect: Rc::new(child_effect),
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            target_pos: Vec3::new(0.0, 0.0, 0.0),
            bound_t1: None,
            attachment_socket: None,
            camera_allowed: true,
            prepared: true,
            particle_preroll_pending: false,
            yaw_rad: 0.0,
            root_orientation: None,
            parent_scale: Vec3::new(1.0, 1.0, 1.0),
            age: 0.0,
            drain: None,
            parent_drain_latched: false,
            nested_objects_pending: false,
            poll_order: 0,
            amf_slot: None,
            objects: vec![EftObjectRuntime {
                visible: false,
                base_pos: Vec3::new(0.0, 10.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0; 4],
                cur_pos: Vec3::new(0.0, 10.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_color: [1.0; 4],
                entity: None,
                clump_slot: None,
                clump_color: None,
                clump_animation: None,
                clump_retained_scale: None,
                clump_frame_written: false,
                quad_entity: None,
                quad_capacity: 0,
                quad_texture_dims: (32, 32),
                particles: vec![],
                particle_color: EftParticleColorControl::default(),
                particle_emission: ParticleEmissionControl::default(),
                particle_order: 0,
                particle_render_frame: None,
                emit_accum: 0.0,
                rump: EftRumpTrail::default(),
                trail: EftDynamicStripTrail::default(),
                sequence: EftSequencePlayback::default(),
                thunder_points: vec![],
                thunder_timer: 0.0,
                camera_active: false,
                camera: EftCameraRuntime::default(),
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
                sub_instance: None,
                sub_playing: false,
                sound: None,
                sub_looping: false,
            }],
        };

        let mut player = EftCombatPlayer::new();
        player.active.push(ActiveEftInstance {
            tag: Some("target_pick".into()),
            action: None,
            cached_root: None,
            non_blocking: true,
            looping: false,
            script_repeats: None,
            duration: 2.0,
            task_clocks: vec![EftTaskClock::default(); parent_effect.tasks.len()],
            effect: parent_effect,
            anchor_pos: Vec3::new(10.0, 0.0, 0.0),
            target_pos: Vec3::new(0.0, 0.0, 0.0),
            bound_t1: None,
            attachment_socket: None,
            camera_allowed: true,
            prepared: true,
            particle_preroll_pending: false,
            yaw_rad: 0.0,
            root_orientation: None,
            parent_scale: Vec3::new(1.0, 1.0, 1.0),
            age: 0.0,
            drain: None,
            parent_drain_latched: false,
            nested_objects_pending: false,
            poll_order: 0,
            amf_slot: None,
            objects: vec![EftObjectRuntime {
                visible: false,
                base_pos: Vec3::new(5.0, 0.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.5, 1.5, 1.5),
                base_color: [1.0; 4],
                cur_pos: Vec3::new(5.0, 0.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.5, 1.5, 1.5),
                cur_color: [1.0; 4],
                entity: None,
                clump_slot: None,
                clump_color: None,
                clump_animation: None,
                clump_retained_scale: None,
                clump_frame_written: false,
                quad_entity: None,
                quad_capacity: 0,
                quad_texture_dims: (32, 32),
                particles: vec![],
                particle_color: EftParticleColorControl::default(),
                particle_emission: ParticleEmissionControl::default(),
                particle_order: 0,
                particle_render_frame: None,
                emit_accum: 0.0,
                rump: EftRumpTrail::default(),
                trail: EftDynamicStripTrail::default(),
                sequence: EftSequencePlayback::default(),
                thunder_points: vec![],
                thunder_timer: 0.0,
                camera_active: false,
                camera: EftCameraRuntime::default(),
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
                sub_instance: Some(Box::new(sub_instance)),
                sub_playing: false,
                sound: None,
                sub_looping: false,
            }],
        });

        player
    }

    #[test]
    fn natural_play_end_is_emitted_on_retirement_in_root_visit_order() {
        let id = EftActionId(42);
        for (owner, ends_cast) in [
            (Some(EftActionOwner::Cast(id, None)), true),
            (Some(EftActionOwner::Attachment(id)), false),
            (None, false),
        ] {
            let mut player = nested_sub_effect_player();
            let root = &mut player.active[0];
            root.action = owner;
            root.task_clocks.fill(EftTaskClock {
                finished_at: Some(0.0),
                ..Default::default()
            });
            assert!(has_finite_task_group(root));
            player.update(0.1);
            assert_eq!(player.active_count(), 1);
            assert!(player.pending_notifications.is_empty());

            let mut later = nested_sub_effect_player().active.pop().unwrap();
            later.action = Some(EftActionOwner::Attachment(id));
            Rc::make_mut(&mut later.effect).tasks = vec![EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time: 0.0,
                kind: EftTaskKind::Message { what: "ATK".into() },
            }];
            later.task_clocks = vec![EftTaskClock::default()];
            player.active.push(later);
            player.update(0.1);
            assert_eq!(player.active_count(), 1);
            let expected: Vec<_> = ends_cast
                .then_some(EftNotification::PlayEnd(id))
                .into_iter()
                .chain([EftNotification::Message(
                    "ATK".into(),
                    Some(EftActionOwner::Attachment(id)),
                )])
                .collect();
            assert_eq!(player.pending_notifications, expected);
        }
    }

    #[test]
    fn embedded_messages_cannot_trigger_the_root_action_or_unlock_it() {
        let mut player = nested_sub_effect_player();
        let root = &mut player.active[0];
        root.action = Some(EftActionOwner::Attachment(EftActionId(42)));
        root.non_blocking = false;
        let child = root.objects[0].sub_instance.as_deref_mut().unwrap();
        for what in ["ATK", "ENDACT"] {
            Rc::make_mut(&mut child.effect).tasks.push(EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time: 0.0,
                kind: EftTaskKind::Message { what: what.into() },
            });
            child.task_clocks.push(EftTaskClock::default());
        }

        player.update(0.1);
        assert_eq!(
            player.pending_notifications,
            [
                EftNotification::Message("ATK".into(), None),
                EftNotification::Message("ENDACT".into(), None)
            ]
        );
        assert!(player.has_blocking_effect());
    }

    #[test]
    fn nested_clump_publishes_the_full_live_parent_frame() {
        use fileformats::pal4::eft::EftClump;

        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0].objects[0];
        parent.cur_scale = Vec3::new(2.0, 3.0, 4.0);
        let child = parent.sub_instance.as_deref_mut().unwrap();
        Rc::make_mut(&mut child.effect).objects[0].kind = EftObjectKind::Clump(EftClump::default());
        let entity = CoreEntity::create("nested-clump".into(), false);
        let mesh = &mut child.objects[0];
        mesh.entity = Some(entity.clone());
        mesh.base_rot = Vec3::new(0.0, 90.0, 0.0);
        let fixtures = [
            (
                [90.0, 0.0, 0.0],
                [[0., 4., 0.], [0., 0., 3.], [2., 0., 0.], [15., 0., 30.]],
            ),
            (
                [0.0, 0.0, 90.0],
                [[0., 0., -4.], [-3., 0., 0.], [0., 2., 0.], [-15., 0., 0.]],
            ),
        ];
        for (rotation, expected) in fixtures {
            player.active[0].objects[0].cur_rot = vec3_from(rotation);
            player.update(0.0);
            assert!(entity.visible());
            let transform = entity.transform();
            let transform = transform.borrow();
            let matrix = transform.matrix();
            for (column, expected) in expected.into_iter().enumerate() {
                for (row, expected) in expected.into_iter().enumerate() {
                    let actual = matrix[row][column];
                    assert!(
                        (actual - expected).abs() < 0.00001,
                        "{actual} vs {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn nested_billboard_and_afterimage_use_the_full_parent_frame() {
        for (rotation, expected) in [
            ([90.0, 0.0, 0.0], [15.0, 0.0, 30.0]),
            ([0.0, 0.0, 90.0], [-15.0, 0.0, 0.0]),
        ] {
            let mut player = nested_sub_effect_player();
            let parent = &mut player.active[0].objects[0];
            parent.cur_rot = vec3_from(rotation);
            parent.cur_scale = Vec3::new(2.0, 3.0, 4.0);
            let child = parent.sub_instance.as_mut().unwrap();
            let effect = Rc::make_mut(&mut child.effect);
            effect.distance_clip = 1.0;
            effect.tasks.push(EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time: 1.0,
                kind: EftTaskKind::RumpShadow {
                    fps: 8.0,
                    life: 1.0,
                    max_count: 1,
                    check_change: true,
                },
            });
            child.task_clocks.push(EftTaskClock::default());

            player.update(0.0);
            player.update(0.25);
            let expected = vec3_from(expected);
            let sprites = player.collect_sprites_with_view(Some((expected, 2.0)));
            assert_eq!(sprites.len(), 1);
            assert!(Vec3::sub(&sprites[0].world_pos, &expected).norm() < 0.00001);
            let child = player.active[0].objects[0].sub_instance.as_ref().unwrap();
            let samples = &child.objects[0].rump.samples;
            assert_eq!(samples.len(), 1);
            let frame = &samples[0].frame;
            let position = Vec3::new(frame[0][3], frame[1][3], frame[2][3]);
            assert!(Vec3::sub(&position, &expected).norm() < 0.00001);
        }
    }

    #[test]
    fn root_clump_composes_nonuniform_parent_and_preserves_unclamped_scale() {
        use fileformats::pal4::eft::EftClump;

        let mut player = nested_sub_effect_player();
        let mut instance = player.active[0].objects[0].sub_instance.take().unwrap();
        instance.anchor_pos = Vec3::new(10.0, 20.0, 30.0);
        instance.yaw_rad = std::f32::consts::FRAC_PI_2;
        instance.parent_scale = Vec3::new(2.0, 3.0, 4.0);
        let effect = Rc::make_mut(&mut instance.effect);
        effect.tasks.clear();
        effect.objects[0].kind = EftObjectKind::Clump(EftClump::default());
        instance.task_clocks.clear();
        let mesh = &mut instance.objects[0];
        let entity = CoreEntity::create("root-clump".into(), false);
        mesh.entity = Some(entity.clone());
        mesh.visible = true;
        mesh.cur_pos = Vec3::new(1.0, 2.0, 3.0);
        mesh.cur_rot = Vec3::new(0.0, 0.0, 90.0);
        player.active[0] = *instance;

        for (scale_y, expected_z) in [(0.015625, 0.03125), (0.0, 0.0)] {
            player.active[0].objects[0].cur_scale = Vec3::new(-2.0, scale_y, 14.0);
            player.update(0.0);
            assert!(entity.visible());
            let transform = entity.transform();
            let transform = transform.borrow();
            let matrix = transform.matrix();
            for (column, expected) in [
                [0.0, -6.0, 0.0],
                [0.0, 0.0, expected_z],
                [56.0, 0.0, 0.0],
                [22.0, 26.0, 28.0],
            ]
            .into_iter()
            .enumerate()
            {
                for (row, expected) in expected.into_iter().enumerate() {
                    assert!((matrix[row][column] - expected).abs() < 0.00001);
                }
            }
        }
    }

    #[test]
    fn eft_player_evaluates_nested_sub_effect_play_pause_stop_and_scale() {
        let mut player = nested_sub_effect_player();

        // PlayEffect fires at t=0 -> child billboard becomes visible, inherits anchor (10+5=15)
        // and parent scale (20 * 1.5 = 30).
        player.update(0.25);
        let sprites = player.collect_sprites();
        assert_eq!(sprites.len(), 1);
        assert!((sprites[0].world_pos.x - 15.0).abs() < 1e-3);
        assert!((sprites[0].world_pos.y - 15.0).abs() < 1e-3);
        assert_eq!(sprites[0].size, [30.0; 2]);

        player.update(0.15);
        let sub = player.active[0].objects[0].sub_instance.as_ref().unwrap();
        assert!((sub.age - 0.4).abs() < 1e-3);
        assert!(
            sub.looping,
            "Play on an active child must not change its loop mode"
        );
        let sub_age_before_pause = player.active[0].objects[0]
            .sub_instance
            .as_ref()
            .unwrap()
            .age;
        assert!((sub_age_before_pause - 0.4).abs() < 1e-3);

        // Native EffectObject's pause guard leaves a loaded child running.
        player.update(0.2);
        let sub_age_paused = player.active[0].objects[0]
            .sub_instance
            .as_ref()
            .unwrap()
            .age;
        assert!((sub_age_paused - sub_age_before_pause - 0.2).abs() < 1e-3);
        assert_eq!(player.collect_sprites().len(), 1);

        // StopEffect fires at t=1.0 -> child is hidden and produces no sprites.
        player.update(0.5);
        assert!(player.collect_sprites().is_empty());

        player.update(0.2);
        assert_eq!(player.collect_sprites().len(), 1);
        player.update(0.2);
        let obj = &player.active[0].objects[0];
        let sub = obj.sub_instance.as_ref().unwrap();
        assert!((sub.age - 0.4).abs() < 1e-3);
        assert!(!sub.looping);
        assert_eq!(player.collect_sprites().len(), 1);

        player.stop_tag("target_pick");
        assert!(player.collect_sprites().is_empty());
    }

    fn nested_position_player(base: [f32; 3], positions: Vec<EftTask>) -> EftCombatPlayer {
        let mut player = nested_sub_effect_player();
        let root = &mut player.active[0];
        root.duration = 0.0;
        let obj = &mut root.objects[0];
        obj.base_pos = vec3_from(base);
        obj.cur_pos = obj.base_pos;
        let sub = obj.sub_instance.as_mut().unwrap();
        sub.duration = 0.0;
        let child = Rc::make_mut(&mut sub.effect);
        child.camera_start = 1.0;
        child.tasks[0].expect_time = -1.0;
        let effect = Rc::make_mut(&mut root.effect);
        effect.tasks.truncate(1);
        effect.tasks.extend(positions);
        root.task_clocks = vec![EftTaskClock::default(); effect.tasks.len()];
        player.task_random_seed = 1;
        player
    }

    #[test]
    fn nested_position_facing_publishes_sampled_rotation_and_only_relative_updates_reface() {
        use crate::openpal4::random::EftBiasRandom;
        use fileformats::pal4::eft::EftPositionModifiers;

        for (absolute, target, fixed_rotation, rotation_bias) in [
            (
                true,
                [60.0, 45.0, 90.0],
                [3.9084778, 4.0, 5.0],
                [3.0, 0.0, 0.0],
            ),
            (false, [0.0, 0.0, 1.0], [0.0; 3], [0.0; 3]),
        ] {
            let task = EftTask {
                object_index: 0,
                wait_mode: 3,
                wait_time: 0.0,
                expect_time: 0.5,
                kind: EftTaskKind::Position {
                    target,
                    end_velocity: None,
                    modifiers: EftPositionModifiers {
                        face_target: true,
                        fixed_rotation,
                        rotation_bias,
                        ..Default::default()
                    },
                    rollback: false,
                    time_bias: 0.0,
                    interval: 0.0,
                    interval2: 0.0,
                    is_absolute_target: absolute,
                },
            };
            let mut player = nested_position_player([91.0, 92.0, 93.0], vec![task]);
            prepare_playback(
                &mut player.active[0],
                &mut player.task_random_seed,
                Some(&EftBiasRandom::seeded(1)),
            );
            player.update(0.0);
            let obj = &player.active[0].objects[0];
            let start = obj.cur_rot;
            let expected = if absolute {
                [276.936, 279.83057, 142.41884]
            } else {
                [45.22945, 274.37613, 0.0]
            };
            for (got, want) in [start.x, start.y, start.z].into_iter().zip(expected) {
                assert!((got - want).abs() < 0.05, "{got} vs {want}");
            }
            player.update(0.25);
            let motion_yaw = player.active[0].objects[0].cur_rot.y;
            player.update(0.25);
            let final_yaw = player.active[0].objects[0].cur_rot.y;
            if absolute {
                assert_eq!((motion_yaw, final_yaw), (start.y, start.y));
            } else {
                assert!(start.y > motion_yaw && motion_yaw > final_yaw);
            }
        }
    }

    #[test]
    fn absolute_position_bias_is_sampled_at_prepare_and_used_for_the_stop_snap() {
        use crate::openpal4::random::EftBiasRandom;
        use fileformats::pal4::eft::EftPositionModifiers;

        let position = |is_absolute_target, target, position_bias| EftTask {
            object_index: 0,
            wait_mode: 3,
            wait_time: 0.0,
            expect_time: 0.5,
            kind: EftTaskKind::Position {
                target,
                end_velocity: None,
                modifiers: EftPositionModifiers {
                    position_bias,
                    ..Default::default()
                },
                rollback: false,
                time_bias: 0.0,
                interval: 0.0,
                interval2: 0.0,
                is_absolute_target,
            },
        };
        let mut player = nested_position_player(
            [0.0; 3],
            vec![
                position(false, [0.0; 3], [40.0; 3]),
                position(true, [1.0, 2.0, 3.0], [3.0, 0.0, -12.0]),
            ],
        );
        let random = EftBiasRandom::seeded(1);
        for expected in [[0.09152222, 2.0, -5.5792236], [2.7704468, 2.0, 13.022461]] {
            let root = &mut player.active[0];
            restart_instance(root);
            prepare_playback(root, &mut player.task_random_seed, Some(&random));
            assert!(root.task_clocks[1].position_target.is_none());
            player.update(0.0);
            player.update(0.25);
            let partial = player.active[0].objects[0].cur_pos;
            assert_eq!(
                [partial.x, partial.y, partial.z],
                expected.map(|axis| axis * 0.5)
            );
            player.update(0.25);
            let finish = player.active[0].objects[0].cur_pos;
            assert_eq!([finish.x, finish.y, finish.z], expected);
        }
    }

    #[test]
    #[ignore = "requires extracted original H_142.eft; set PAL4_ASSET_ROOT"]
    fn nested_position_retains_shipped_velocity_then_captures_it_for_absolute_motion() {
        use fileformats::pal4::eft::EftFile;

        let file = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/H_142.eft");
        let effect = EftFile::read(&std::fs::read(file).unwrap())
            .unwrap()
            .decode();
        let EftObjectKind::SubEffect(outer) = &effect.objects[0].kind else {
            panic!("expected the original nested effect");
        };
        let outer = outer.effect.as_ref().unwrap();
        let EftObjectKind::SubEffect(branch) = &outer.objects[0].kind else {
            panic!("expected the original nested branch");
        };
        let branch = branch.effect.as_ref().unwrap();
        let EftObjectKind::SubEffect(inner) = &branch.objects[0].kind else {
            panic!("expected the original moving child");
        };
        let velocity = branch
            .tasks
            .iter()
            .find(|t| t.object_index == 0 && matches!(t.kind, EftTaskKind::Position { .. }))
            .unwrap()
            .clone();
        let absolute = EftTask {
            object_index: 0,
            wait_mode: 1,
            wait_time: 0.0,
            expect_time: 0.5,
            kind: EftTaskKind::Position {
                target: [0.0, 12.5, 27.5],
                end_velocity: None,
                modifiers: Default::default(),
                rollback: false,
                time_bias: 0.0,
                interval: 0.0,
                interval2: 0.0,
                is_absolute_target: true,
            },
        };
        let mut player = nested_position_player(inner.position, vec![velocity, absolute]);
        for (dt, world_y, world_z) in [
            (0.0, -85.0, -110.0),
            (0.25, 227.5, 427.5),
            (0.25, 227.5, 1427.5),
            (0.125, 227.5, 1427.5),
            (0.25, 127.5, 727.5),
            (0.5, 27.5, 27.5),
        ] {
            player.update(dt);
            let pos = player.collect_sprites()[0].world_pos;
            assert_eq!([pos.x, pos.y, pos.z], [10.0, world_y, world_z]);
        }
        restart_instance(&mut player.active[0]);
        player.update(0.0);
        let pos = player.collect_sprites()[0].world_pos;
        assert_eq!([pos.x, pos.y, pos.z], [10.0, -85.0, -110.0]);
    }

    #[test]
    #[ignore = "requires original H_200.eft; set PAL4_ASSET_ROOT"]
    fn nested_revolute_carries_the_child_through_the_authored_orbit() {
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let data = std::fs::read(root.join("gamedata/effect/Effect/script/H_200.eft")).unwrap();
        let authored = EftFile::read(&data).unwrap().decode();
        let index = authored
            .objects
            .iter()
            .position(|o| o.label == "rq")
            .unwrap();
        let EftObjectKind::SubEffect(spec) = &authored.objects[index].kind else {
            panic!("rq must be a child group");
        };
        let mut task = authored
            .tasks
            .iter()
            .find(|t| t.object_index == index && matches!(t.kind, EftTaskKind::Revolute { .. }))
            .unwrap()
            .clone();
        task.object_index = 0;
        let mut player = nested_position_player(spec.position, vec![task]);
        player.update(0.0);
        for _ in 0..2 {
            if player.active[0].task_clocks[1].elapsed.is_some() {
                break;
            }
            player.update(0.125);
        }
        assert_eq!(player.active[0].task_clocks[1].elapsed, Some(0.0));
        let first = player.collect_sprites()[0].world_pos;
        for expected in [
            [5.5274587, 42.053932, 79.88146],
            [10.27948, 54.653828, 79.482704],
        ] {
            player.update(0.125);
            let actual = Vec3::sub(&player.collect_sprites()[0].world_pos, &first);
            let offset = Vec3::sub(&vec3_from(expected), &vec3_from(spec.position));
            assert!(Vec3::sub(&actual, &offset).norm() < 0.00005, "{actual:?}");
        }
    }

    #[test]
    fn nested_position_rollback_holds_and_rerolls_only_after_the_return_leg() {
        let mut player = nested_position_player(
            [5.0, 0.0, 0.0],
            vec![EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.0,
                expect_time: 1.0,
                kind: EftTaskKind::Position {
                    target: [0.0, 2.0, 0.0],
                    end_velocity: None,
                    modifiers: Default::default(),
                    rollback: true,
                    time_bias: 0.0,
                    interval: 0.25,
                    interval2: 0.5,
                    is_absolute_target: false,
                },
            }],
        );
        for (dt, local_y, rng) in [
            (0.0, 0.0, 0x0029e2c0),
            (0.5, 1.0, 0x0029e2c0),
            (0.75, 2.0, 0x0029e2c0),
            (0.25, 2.0, 0x0029e2c0),
            (0.5, 1.0, 0x0029e2c0),
            (0.5, 0.0, 0xc823f683),
            (0.5, 0.0, 0xc823f683),
            (0.25, 0.5, 0xc823f683),
        ] {
            player.update(dt);
            assert_eq!(player.collect_sprites()[0].world_pos.y, 15.0 + local_y);
            assert_eq!(player.task_random_seed, rng);
        }
    }

    #[test]
    fn eft_position_rollback_rounds_duration_and_displacement_at_native_boundaries() {
        let mut params = EftVectorTaskParams::from_task(&EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time: 0.0,
            expect_time: 0.05,
            kind: EftTaskKind::Position {
                target: [0.0, 2.0, 0.0],
                end_velocity: None,
                modifiers: Default::default(),
                rollback: true,
                time_bias: 0.05,
                interval: 0.0,
                interval2: 0.0,
                is_absolute_target: false,
            },
        });
        let mut seed = 1;
        let mut pos = Vec3::new(0.0, 0.0, 0.0);
        let mut state = EftVectorTaskState::new(&params, &pos, &mut seed);
        state.update(&params, &mut pos, 0.25, &mut seed);
        assert_eq!(pos.y.to_bits(), 0x39833400);
        assert_eq!(seed, 0x0029e2c0);
        state.update(&params, &mut pos, 0.25, &mut seed);
        assert_eq!(pos.y, 0.0);
        assert_eq!(state.duration.to_bits(), 0x3d66d835);
        assert_eq!(seed, 0xc823f683);

        params.expect_time = 1.0;
        params.time_bias = 0.0;
        params.target[1] = 1.0;
        let first_step = f32::from_bits(0x3f7fffff);
        pos.y = -first_step;
        let mut state = EftVectorTaskState::new(&params, &pos, &mut seed);
        state.update(&params, &mut pos, first_step, &mut seed);
        assert_eq!(pos.y, 0.0);
        state.update(&params, &mut pos, 3.0 / 67_108_864.0, &mut seed);
        assert_eq!(pos.y.to_bits(), 0x33800000);
        assert!(state.returning);
    }

    #[test]
    fn eft_absolute_position_uses_native_velocity_on_start_and_after_rollback() {
        let mut params = EftVectorTaskParams::from_task(&EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time: 0.0,
            expect_time: 0.3,
            kind: EftTaskKind::Position {
                target: [0.0, 15.3, 0.0],
                end_velocity: None,
                modifiers: Default::default(),
                rollback: true,
                time_bias: 0.0,
                interval: 0.0,
                interval2: 0.0,
                is_absolute_target: true,
            },
        });
        let mut seed = 1;
        let mut pos = Vec3::new(0.0, 100.1, 0.0);
        let mut state = EftVectorTaskState::new(&params, &pos, &mut seed);
        for (dt, expected) in [
            (0.125, 0x42818888),
            (0.25, 0x4174ccc8),
            (0.375, 0x42c83333),
            (0.125, 0x42818888),
        ] {
            state.update(&params, &mut pos, dt, &mut seed);
            assert_eq!(pos.y.to_bits(), expected);
        }

        params.target[1] = 42.3;
        params.expect_time = 0.9;
        pos.y = 0.1;
        let mut state = EftVectorTaskState::new(&params, &pos, &mut seed);
        assert_eq!(state.velocity[1].to_bits(), 0x423b8e3a);
        state.update(&params, &mut pos, 0.9, &mut seed);
        state.update(&params, &mut pos, 0.9, &mut seed);
        assert_eq!(pos.y, 0.1);
        assert_eq!(state.velocity[1].to_bits(), 0x423b8e3a);
    }

    #[test]
    fn eft_position_acceleration_rounds_before_adding_to_velocity() {
        let params = EftVectorTaskParams::from_task(&EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time: 0.0,
            expect_time: 0.9,
            kind: EftTaskKind::Position {
                target: [0.0, 0.1, 0.0],
                end_velocity: Some([0.0; 3]),
                modifiers: Default::default(),
                rollback: false,
                time_bias: 0.0,
                interval: 0.0,
                interval2: 0.0,
                is_absolute_target: false,
            },
        });
        let mut seed = 1;
        let mut pos = Vec3::new_zeros();
        let mut state = EftVectorTaskState::new(&params, &pos, &mut seed);
        state.update(&params, &mut pos, 0.2, &mut seed);
        assert_eq!(state.velocity[1].to_bits(), 0x3d9f49f4);
        assert_eq!(pos.y.to_bits(), 0x3c7edcba);
    }

    #[test]
    fn eft_finite_combat_root_detaches_then_releases_without_waiting_for_estimate() {
        let mut player = nested_sub_effect_player();
        let mut root = player.active[0].objects[0].sub_instance.take().unwrap();
        root.duration = 10.0;
        Rc::make_mut(&mut root.effect).tasks[0].expect_time = 0.0;
        player.active[0] = *root;

        player.update(0.125); // Start
        player.update(0.125); // Finish the final task
        assert_eq!(player.collect_sprites().len(), 1);
        assert_eq!(player.active_count(), 1);

        player.update(0.125); // Tear down the group before objects update
        assert!(player.collect_sprites().is_empty());
        assert_eq!(player.active_count(), 1);

        player.update(0.125); // Release the one-shot root
        assert_eq!(player.active_count(), 0);
    }

    #[test]
    fn eft_simultaneous_retirements_return_attached_roots_in_registration_order() {
        let cache = Rc::new(RefCell::new(ReleasedEffectRoots::default()));
        let mut player = EftCombatPlayer::new();
        let colors = [[20, 40, 60, 80], [25, 45, 65, 85], [30, 50, 70, 90]];
        for (tag, color) in ["detached", "first", "second"].into_iter().zip(colors) {
            let mut fixture = nested_sub_effect_player();
            let mut root = fixture.active[0].objects[0].sub_instance.take().unwrap();
            let effect = Rc::make_mut(&mut root.effect);
            effect.tasks[0].expect_time = 0.0;
            effect.objects[0].kind = EftObjectKind::Clump(Default::default());
            root.objects[0].cur_color = rgba_u8_to_f32(color);
            root.tag = Some(tag.into());
            root.cached_root = Some((cache.clone(), "same".into()));
            player.active.push(*root);
        }
        player.update(0.125);
        player.update(0.125);
        player.drain_tag("detached");
        player.update(0.0);
        assert_eq!(player.active_count(), 3);
        player.active[0].drain.as_mut().unwrap().duration = 0.0;
        player.update(0.0);
        assert_eq!(player.active_count(), 0);

        for expected in [colors[1], colors[2], colors[0]] {
            let released = cache.borrow_mut().take_root("same").unwrap();
            assert!(matches!(
                released.objects.as_slice(),
                [ReleasedEffectObject::ClumpColor(color)] if *color == expected
            ));
        }
    }

    #[test]
    fn expired_detached_root_returns_before_embedded_tasks_run() {
        use fileformats::pal4::eft::EftSound3D;

        let cache = Rc::new(RefCell::new(ReleasedEffectRoots::default()));
        let mut player = nested_sub_effect_player();
        let child = player.active[0].objects[0]
            .sub_instance
            .as_deref_mut()
            .unwrap();
        let effect = Rc::make_mut(&mut child.effect);
        effect.objects[0].kind = EftObjectKind::Sound3D(EftSound3D {
            sound_file: "nested.wav".into(),
            ..Default::default()
        });
        effect.tasks[0].kind = EftTaskKind::PlaySound3D { looping: false };

        let mut tail = nested_sub_effect_player().active.pop().unwrap();
        tail.tag = Some("tail".into());
        tail.cached_root = Some((cache.clone(), "tail".into()));
        player.active.push(tail);
        player.drain_tag("tail");
        player.active[1].drain.as_mut().unwrap().duration = 0.0;

        player.set_sound_loader(move |path| {
            assert_eq!(path, "nested.wav");
            assert!(cache.borrow_mut().take_root("tail").is_some());
            None
        });
        player.update(0.125);
        assert_eq!(player.pending_sounds, ["nested.wav"]);
        assert_eq!(player.active_count(), 1);
    }

    #[test]
    fn smooth_stop_between_loop_completion_and_replay_retires_the_root() {
        let mut player = nested_sub_effect_player();
        let mut root = player.active[0].objects[0].sub_instance.take().unwrap();
        root.looping = true;
        root.tag = Some("loop".into());
        Rc::make_mut(&mut root.effect).tasks[0].expect_time = 0.0;
        let cache = Rc::new(RefCell::new(ReleasedEffectRoots::default()));
        root.cached_root = Some((cache.clone(), "loop".into()));
        player.active[0] = *root;

        player.update(0.125); // Start
        player.update(0.125); // Finish the final task
        player.update(0.125); // Tear down the group, leaving the root registered
        assert!(player.has_tag("loop"));

        player.drain_tag("loop");
        assert!(!player.has_tag("loop"));
        assert_eq!(
            player.active_count(),
            1,
            "cache return waits for manager poll"
        );
        player.update(0.125);
        assert_eq!(player.active_count(), 0, "the loop must not reprepare");
        assert!(cache.borrow_mut().take_root("loop").is_some());
        assert!(player.pending_notifications.is_empty());
    }

    #[test]
    fn missing_required_resources_recycle_partial_build_without_registering_slot() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use fileformats::pal4::eft::{EftClump, EftObject, EftSubEffect};
        use radiance::scene::{CoreScene, ISceneExt};

        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false));
        let scene = CoreScene::create();
        let clump = |name: &str| EftObject {
            label: String::new(),
            kind: EftObjectKind::Clump(EftClump {
                file_name: name.into(),
                ..Default::default()
            }),
        };
        let origin = Vec3::new_zeros();
        let action = EftActionId(1);
        let slot = AmfEftSlot { action, index: 0 };
        let wrapper = |effect| EftObject {
            label: String::new(),
            kind: EftObjectKind::SubEffect(EftSubEffect {
                effect,
                ..Default::default()
            }),
        };
        let cylinder = || EftObject {
            label: String::new(),
            kind: EftObjectKind::Cylinder(EftCylinder {
                sides: 5,
                ..Default::default()
            }),
        };
        for (depth, broken_object) in [
            (0, clump("MISSING")),
            (2, clump("MISSING")),
            (1, wrapper(None)),
            (
                1,
                EftObject {
                    label: "missing-object".into(),
                    kind: EftObjectKind::MissingBinding,
                },
            ),
            (
                1,
                EftObject {
                    label: "untyped-object".into(),
                    kind: EftObjectKind::MissingClass,
                },
            ),
        ] {
            let mut effect = EftEffect {
                objects: vec![clump("CACHED"), cylinder(), broken_object],
                ..Default::default()
            };
            for _ in 0..depth {
                effect = EftEffect {
                    objects: vec![clump("CACHED"), wrapper(Some(Box::new(effect)))],
                    ..Default::default()
                };
            }
            let mut player = EftCombatPlayer::new();
            player.clump_pool.insert(
                "CACHED".into(),
                (0..=depth)
                    .map(|_| (CoreEntity::create("cached clump".into(), true), false))
                    .collect(),
            );
            loader.insert_effect_script_fixture("INCOMPLETE", Rc::new(effect));
            assert!(!player.play_amf_attachment(
                slot,
                Some(action),
                true,
                "INCOMPLETE",
                origin,
                origin,
                EftRootPlacement::Facing,
                &scene,
                &loader,
            ));
            assert!(!player.has_tag(&slot.tag()));
            assert_eq!(player.active_count(), 0);
            assert!(scene.root_entities().is_empty());
            assert!(
                player.clump_pool["CACHED"]
                    .iter()
                    .all(|(entity, busy)| !entity.visible() && !busy)
            );
            player.update(0.0);
            assert!(player.pending_notifications.is_empty());
            assert!(
                loader
                    .released_effect_roots
                    .borrow_mut()
                    .take_root("INCOMPLETE")
                    .is_none()
            );
        }
        #[cfg(not(vita))]
        {
            let mut player = EftCombatPlayer::new();
            let child = EftEffect {
                objects: vec![cylinder()],
                ..Default::default()
            };
            loader.insert_effect_script_fixture(
                "COMPLETE",
                Rc::new(EftEffect {
                    objects: vec![cylinder(), wrapper(Some(Box::new(child)))],
                    ..Default::default()
                }),
            );
            assert!(player.play_amf_attachment(
                slot,
                Some(action),
                true,
                "COMPLETE",
                origin,
                origin,
                EftRootPlacement::Facing,
                &scene,
                &loader,
            ));
            assert_eq!(scene.root_entities().len(), 2);
        }
    }

    #[test]
    fn battle_release_returns_numbered_slots_before_the_effect_group() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false));
        let scene = CoreScene::create();
        let mut fixture = nested_sub_effect_player();
        let mut effect = fixture.active[0].objects[0]
            .sub_instance
            .take()
            .unwrap()
            .effect;
        Rc::make_mut(&mut effect).objects[0].kind = EftObjectKind::Thunder(Default::default());
        let mut player = EftCombatPlayer::new();
        loader.insert_effect_script_fixture("SAME", effect);
        let origin = Vec3::new_zeros();
        let slot = |action, index| AmfEftSlot {
            action: EftActionId(action),
            index,
        };
        let cache = Rc::new(RefCell::new(ReleasedEffectRoots::default()));
        for (marker, numbered) in [
            (10, None),
            (20, Some(slot(2, 0))),
            (30, Some(slot(1, 4))),
            (40, Some(slot(1, 0))),
            (50, Some(slot(1, 4))),
        ] {
            let started = if let Some(numbered) = numbered {
                player.play_amf_attachment(
                    numbered,
                    None,
                    false,
                    "SAME",
                    origin,
                    origin,
                    EftRootPlacement::Facing,
                    &scene,
                    &loader,
                )
            } else {
                player.play_internal(
                    None,
                    "SAME",
                    origin,
                    origin,
                    false,
                    EftLifetime::Once,
                    EftRootPlacement::Facing,
                    &scene,
                    &loader,
                )
            };
            assert!(started);
            let root = player.active.last_mut().unwrap();
            root.objects[0].thunder_timer = marker as f32;
            root.cached_root = Some((cache.clone(), "same".into()));
        }

        player.release_group();
        assert_eq!(player.active_count(), 0);
        for expected in [40, 50, 20, 10, 30] {
            let released = cache.borrow_mut().take_root("same").unwrap();
            assert!(matches!(
                released.objects.as_slice(),
                [ReleasedEffectObject::Thunder { elapsed, .. }] if *elapsed == expected as f32
            ));
        }
    }

    #[test]
    fn eft_finite_loop_reprepares_without_ticking_the_new_group() {
        let mut player = nested_sub_effect_player();
        let mut root = player.active[0].objects[0].sub_instance.take().unwrap();
        root.duration = 10.0;
        root.looping = true;
        root.tag = Some("loop".into());
        let definition = Rc::make_mut(&mut root.effect);
        definition.tasks[0].expect_time = 0.0;
        definition.camera_start = 0.5;
        player.active[0] = *root;
        let random = Rc::new(crate::openpal4::random::Pal4CrtRandom::new());
        *random.state() = 1;
        player.shared_random = Some(random.clone());

        player.update(0.125); // Start
        player.update(0.125); // Finish the final task
        assert_eq!(player.collect_sprites().len(), 1);
        player.update(0.125); // Detach the completed group
        assert!(player.collect_sprites().is_empty());
        assert_eq!(*random.state(), 1);

        player.update_tag_anchor("loop", Vec3::new(8.0, 3.0, 2.0));
        player.update(0.125); // Prepare a new group at the current anchor
        assert_eq!(*random.state(), 0x0029e2c0);
        assert!(player.collect_sprites().is_empty());
        assert!(player.active[0].task_clocks[0].elapsed.is_none());

        player.update(0.125);
        assert_eq!(player.collect_sprites()[0].world_pos.x, 8.0);
        assert_eq!(*random.state(), 0x0029e2c0);
        player.stop_tag("loop");
        assert_eq!(player.active_count(), 0);
    }

    #[test]
    fn eft_loop_prerolls_on_the_prepare_frame_for_roots_and_nested_effects() {
        fn playback(root: &ActiveEftInstance, nested: bool) -> &ActiveEftInstance {
            if nested {
                root.objects[0].sub_instance.as_deref().unwrap()
            } else {
                root
            }
        }

        for nested in [false, true] {
            let mut player = nested_sub_effect_player();
            let parent = &mut player.active[0];
            let child = parent.objects[0].sub_instance.as_deref_mut().unwrap();
            let definition = Rc::make_mut(&mut child.effect);
            definition.tasks[0].expect_time = 0.0;
            definition.objects[0].kind = EftObjectKind::Particle(EftParticle {
                pre_render_time: 4.5,
                emit_gap: 10.0,
                prt_life: 10.0,
                prt_emit: 1,
                max_prt: 1,
                ..Default::default()
            });
            if !nested {
                player.active[0] = *parent.objects[0].sub_instance.take().unwrap();
                player.active[0].looping = true;
                player.active[0].tag = Some("target_pick".into());
            }
            for _ in 0..3 {
                player.update(0.0625); // Start, finish, then detach the first task group.
            }
            assert!(!playback(&player.active[0], nested).prepared);

            let seed = player.task_random_seed;
            player.update_tag_anchor("target_pick", Vec3::new(20.0, 0.0, 0.0));
            player.update(0.0625); // Prepare without ticking or publishing.
            assert_ne!(player.task_random_seed, seed);
            let warmed_seed = player.task_random_seed;
            let replay = playback(&player.active[0], nested);
            assert_eq!(replay.age, 0.0);
            assert_eq!(replay.task_clocks[0].elapsed, None);
            assert!(player.collect_sprites().is_empty());
            let birth_x = if nested { 25.0 } else { 20.0 };
            assert_eq!(replay.objects[0].particles[0].pos.x, birth_x);

            player.update_tag_anchor("target_pick", Vec3::new(50.0, 0.0, 0.0));
            player.update(0.0625);
            assert_eq!(player.task_random_seed, warmed_seed);
            assert_eq!(player.collect_sprites()[0].world_pos.x, birth_x);
        }
    }

    #[test]
    fn eft_embedded_replay_draws_only_when_repreparing_on_the_shared_stream() {
        let random = Rc::new(crate::openpal4::random::Pal4CrtRandom::new());
        random.set_seed_override(Some(0));
        *random.state() = 1;
        let mut player = nested_sub_effect_player();
        player.shared_random = Some(random.clone());
        let parent = &mut player.active[0];
        parent.camera_allowed = false;
        let child = parent.objects[0].sub_instance.as_deref_mut().unwrap();
        let definition = Rc::make_mut(&mut child.effect);
        definition.camera_start = 0.5;
        definition.tasks[0].expect_time = 0.0;
        child.duration = 10.0; // A finite group must not wait for this estimate.
        child.camera_allowed =
            sample_camera_permission(child.effect.camera_start, &mut random.state());
        assert_eq!(*random.state(), 0x0029e2c0); // load

        player.update(0.25); // first Play reuses preparation
        assert!(
            !player.active[0].objects[0]
                .sub_instance
                .as_ref()
                .unwrap()
                .camera_allowed
        );
        assert_eq!(random.script_integer(0, 100), 67);
        player.update(0.25); // duplicate Play, then the last task finishes
        assert_eq!(*random.state(), 0xc823f683);
        assert_eq!(player.collect_sprites().len(), 1);

        random.tick_seeded_range(1.0, 1.0);
        player.update(0.125); // completion poll tears down the group without drawing
        assert_eq!(*random.state(), 0x18be873a);
        assert!(player.collect_sprites().is_empty());
        player.update(0.125); // loop prepares, but does not publish child output yet
        assert_eq!(*random.state(), 0xe7847115);
        assert!(player.collect_sprites().is_empty());
        player.update(0.125);
        assert_eq!(player.collect_sprites().len(), 1);
        player.update(0.125); // Stop unloads without drawing
        assert_eq!(*random.state(), 0xe7847115);
        assert!(player.collect_sprites().is_empty());

        assert_eq!(random.script_integer(0, 100), 69);
        player.update(0.25); // explicit Play prepares before the object update
        assert_eq!(*random.state(), 0x3d6c1037);
        assert_eq!(player.collect_sprites().len(), 1);
        assert_eq!(random.script_integer(0, 100), 78);
    }

    #[test]
    #[ignore = "requires extracted original numbered EFT assets; set PAL4_ASSET_ROOT"]
    fn numbered_effects_with_dummy_show_tasks_can_retire_naturally() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let dir =
            Path::new(&std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&dir)),
        );
        let scene = CoreScene::create();
        let origin = Vec3::new(0.0, 0.0, 0.0);
        for name in ["H_TM03.1", "H_TM05.2"] {
            let mut player = EftCombatPlayer::new();
            let id = EftActionId(17);
            let slot = AmfEftSlot {
                action: id,
                index: 0,
            };
            let tag = slot.tag();
            assert!(player.play_amf_attachment(
                slot,
                Some(id),
                true,
                name,
                origin,
                origin,
                EftRootPlacement::Facing,
                &scene,
                &loader,
            ));
            player.live_amf_stop_tags.insert(tag.clone());
            assert!(has_finite_task_group(&player.active[0]), "{name}");
            for _ in 0..200 {
                player.update(0.1);
                if !player.has_tag(&tag) {
                    break;
                }
            }
            assert!(!player.has_tag(&tag), "{name}");
            assert_eq!(
                player.pending_notifications,
                [EftNotification::Message(
                    "ATK".into(),
                    Some(EftActionOwner::Attachment(id)),
                )],
                "{name}"
            );
        }
    }

    #[test]
    #[ignore = "requires extracted original status EFT assets; set PAL4_ASSET_ROOT"]
    fn eft_status_children_outlive_estimated_duration_until_owner_stop() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        fn running_past_estimate(instance: &ActiveEftInstance) -> bool {
            instance.objects.iter().any(|obj| {
                obj.sub_playing
                    && obj.sub_instance.as_deref().is_some_and(|sub| {
                        (sub.prepared
                            && sub.age > sub.duration
                            && sub.effect.tasks.iter().any(task_runs_until_stopped))
                            || running_past_estimate(sub)
                    })
            })
        }

        let dir =
            Path::new(&std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&dir)),
        );
        let scene = CoreScene::create();
        let origin = Vec3::new(0.0, 0.0, 0.0);
        for name in ["H_B19_X03.1", "H_TM03.2", "H_TM05.3"] {
            let mut player = EftCombatPlayer::new();
            assert!(
                player.play_owner_managed_tagged("status", name, origin, origin, &scene, &loader)
            );
            for _ in 0..128 {
                player.update(0.125);
            }
            assert!(running_past_estimate(&player.active[0]), "{name}");
            player.stop_tag("status");
            assert_eq!(player.active_count(), 0);
        }
    }

    #[test]
    fn eft_nested_play_does_not_activate_an_unavailable_child() {
        let mut player = nested_sub_effect_player();
        player.active[0].objects[0].sub_instance = None;

        player.update(0.0);

        let wrapper = &player.active[0].objects[0];
        assert!(!wrapper.visible);
        assert!(!wrapper.sub_playing);
        assert!(!wrapper.sub_looping);
    }

    #[test]
    fn eft_hard_stop_completion_stops_a_child_replayed_during_its_expectation() {
        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0];
        let tasks = &mut Rc::make_mut(&mut parent.effect).tasks;
        tasks[1].wait_time = 0.25;
        tasks[1].expect_time = 0.5;
        tasks[1].kind = EftTaskKind::StopEffect { smooth: false };
        tasks[2].wait_time = 0.5;
        tasks[2].kind = EftTaskKind::PlayEffect { looping: false };
        tasks[3].wait_time = 1.0;
        tasks[3].kind = EftTaskKind::PlayEffect { looping: false };
        tasks.truncate(4);
        parent.task_clocks.truncate(4);

        for (dt, playing) in [
            (0.0, true),
            (0.25, false),
            (0.25, true),
            (0.25, false),
            (0.25, true),
        ] {
            player.update(dt);
            assert_eq!(player.active[0].objects[0].sub_playing, playing);
            assert_eq!(!player.collect_sprites().is_empty(), playing);
        }
    }

    #[test]
    fn eft_nested_play_prerolls_before_a_later_stop_in_the_same_parent_tick() {
        let mut player = nested_sub_effect_player();
        let random = Rc::new(crate::openpal4::random::Pal4CrtRandom::new());
        *random.state() = 1;
        player.shared_random = Some(random.clone());
        let parent = &mut player.active[0];
        let definition = Rc::make_mut(&mut parent.effect);
        definition.tasks[1].wait_time = 0.0; // Duplicate Play must not start twice.
        definition.tasks[2].wait_time = 0.0;
        definition.tasks[2].kind = EftTaskKind::StopEffect { smooth: false };
        let child = parent.objects[0].sub_instance.as_deref_mut().unwrap();
        Rc::make_mut(&mut child.effect).objects[0].kind = EftObjectKind::Particle(EftParticle {
            pre_render_time: 4.5,
            emit_gap: 10.0,
            prt_life: 10.0,
            prt_emit: 1,
            max_prt: 1,
            ..Default::default()
        });

        player.update(0.0);
        // One unbiased burst: gap, lifetime, speed, three direction and three volume draws.
        let mut expected = 1;
        for _ in 0..9 {
            next_effect_rand(&mut expected);
        }
        assert_eq!(*random.state(), expected);
        assert!(!player.active[0].objects[0].sub_playing);
        assert!(player.collect_sprites().is_empty());
    }

    #[test]
    fn eft_rewind_neither_restarts_active_children_nor_replays_stopped_children() {
        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0];
        let tasks = &mut Rc::make_mut(&mut parent.effect).tasks;
        tasks[2].kind = EftTaskKind::RewindEffect;
        tasks[4].kind = EftTaskKind::RewindEffect;
        tasks[4].wait_time = 1.125;
        player.update(0.25);
        player.update(0.25);
        let child = player.active[0].objects[0].sub_instance.as_ref().unwrap();
        assert_eq!(child.age, 0.5);
        assert_eq!(player.collect_sprites().len(), 1);
        player.update(0.5);
        player.update(0.125);
        assert!(!player.active[0].objects[0].sub_playing);
        assert!(player.collect_sprites().is_empty());
    }

    #[test]
    fn eft_smooth_stop_cancels_child_tasks_fades_and_outlives_estimated_parent_duration() {
        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0];
        parent.duration = 0.6;
        let tasks = &mut Rc::make_mut(&mut parent.effect).tasks;
        tasks[3].kind = EftTaskKind::StopEffect { smooth: true };
        tasks[3].wait_time = 0.5;
        tasks[4].kind = EftTaskKind::RewindEffect;
        tasks[4].wait_time = 0.75;
        let child = parent.objects[0].sub_instance.as_deref_mut().unwrap();
        Rc::make_mut(&mut child.effect).tasks.push(EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time: 0.625,
            expect_time: 0.0,
            kind: EftTaskKind::Message {
                what: "cancelled".into(),
            },
        });
        child.task_clocks.push(EftTaskClock::default());

        player.update(0.25);
        assert_eq!(player.collect_sprites()[0].rgba[3], 1.0);
        player.update(0.25);
        let alpha = player.collect_sprites()[0].rgba[3];
        assert!(alpha > 0.0 && alpha < 1.0);
        player.update(0.125);
        assert_eq!(player.active_count(), 1, "do not truncate draining tails");
        assert!(player.collect_sprites()[0].rgba[3] < alpha);
        player.update(0.375);
        let child = player.active[0].objects[0].sub_instance.as_ref().unwrap();
        assert_eq!(child.drain.as_ref().unwrap().elapsed, 0.75);
        assert!(child.task_clocks[1].elapsed.is_none());
        assert!(player.pending_notifications.is_empty());
        player.update(0.0625);
        assert_eq!(
            player.active_count(),
            1,
            "stop's own running clock starts after startup"
        );
        player.update(0.25);
        assert!(player.collect_sprites().is_empty());
        player.update(0.0); // Complete the parent task group.
        player.update(0.0); // Release the parent root.
        assert_eq!(player.active_count(), 0);
    }

    #[test]
    fn eft_smooth_stop_finishes_on_the_rounded_elapsed_deadline() {
        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0];
        parent.duration = 10.0;
        let tasks = &mut Rc::make_mut(&mut parent.effect).tasks;
        tasks[3].kind = EftTaskKind::StopEffect { smooth: true };
        tasks[3].wait_time = 0.5;
        tasks[4].wait_time = 5.0;

        player.update(0.25);
        player.update(0.25);
        let duration = EFT_OBJECT_FADE_DURATION;
        let below = f32::from_bits(duration.to_bits() - 1);
        player.update(below);
        player.update((duration - below) * 0.375);
        let parent = &player.active[0];
        assert_eq!(parent.task_clocks[3].elapsed, Some(below));
        assert!(parent.task_clocks[3].finished_at.is_none());
        assert!(parent.objects[0].sub_playing);

        player.update((duration - below) * 0.75);
        let parent = &player.active[0];
        assert_eq!(parent.task_clocks[3].elapsed, Some(duration));
        assert!(parent.task_clocks[3].finished_at.is_some());
        assert!(!parent.objects[0].sub_playing);
    }

    #[test]
    fn eft_smooth_stop_preserves_particle_tails_without_emitting_and_can_be_interrupted() {
        use fileformats::pal4::eft::EftParticle;

        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0];
        let tasks = &mut Rc::make_mut(&mut parent.effect).tasks;
        tasks[3].kind = EftTaskKind::StopEffect { smooth: true };
        tasks[3].wait_time = 0.5;
        tasks[4].kind = EftTaskKind::StopEffect { smooth: false };
        tasks[4].wait_time = 0.75;
        let child = parent.objects[0].sub_instance.as_deref_mut().unwrap();
        Rc::make_mut(&mut child.effect).objects[0].kind = EftObjectKind::Particle(EftParticle {
            prt_life: 1.25,
            prt_life_bias: 0.5,
            emit_gap: 0.125,
            prt_emit: 1,
            max_prt: 16,
            ..Default::default()
        });
        player.update(0.25);
        let count = player.collect_sprites().len();
        assert!(count > 0);
        player.update(0.25);
        let child = player.active[0].objects[0].sub_instance.as_ref().unwrap();
        assert_eq!(child.drain.as_ref().unwrap().duration, 1.75);
        assert!(child.objects[0].visible);
        assert_eq!(child.objects[0].particles[0].age, 0.5);
        assert_eq!(player.collect_sprites().len(), count);
        player.update(0.125);
        assert_eq!(player.collect_sprites().len(), count);
        assert_eq!(
            player.active[0].objects[0]
                .sub_instance
                .as_ref()
                .unwrap()
                .objects[0]
                .particles[0]
                .age,
            0.625,
        );
        player.update(0.125);
        assert!(!player.active[0].objects[0].sub_playing);
        assert!(player.collect_sprites().is_empty());
    }

    #[test]
    fn eft_sound_snapshots_spatial_pose_and_preserves_voice_ownership() {
        use fileformats::pal4::eft::EftSound3D;
        use radiance::audio::{AudioSource, AudioSourceState, Codec};
        use std::sync::{Arc, Mutex};

        struct RecordingSound(Arc<Mutex<(bool, Vec<&'static str>)>>);

        impl AudioSource for RecordingSound {
            fn update(&mut self) {}
            fn play(&mut self, looping: bool) {
                self.0
                    .lock()
                    .unwrap()
                    .1
                    .push(if looping { "loop" } else { "one-shot" });
            }
            fn restart(&mut self) {
                panic!("voice should not restart");
            }
            fn pause(&mut self) {}
            fn resume(&mut self) {}
            fn stop(&mut self) {
                self.0.lock().unwrap().1.push("stop");
            }
            fn state(&self) -> AudioSourceState {
                if self.0.lock().unwrap().0 {
                    AudioSourceState::Playing
                } else {
                    AudioSourceState::Stopped
                }
            }
            fn set_relative(&mut self, relative: bool) {
                self.0
                    .lock()
                    .unwrap()
                    .1
                    .push(if relative { "flat" } else { "spatial" });
            }
            fn set_position(&mut self, position: [f32; 3]) {
                assert_eq!(position, [15.0, 35.0, 30.0]);
                self.0.lock().unwrap().1.push("position");
            }
            fn set_reference_distance(&mut self, distance: f32) {
                assert_eq!(distance, 300.0);
                self.0.lock().unwrap().1.push("near");
            }
            fn set_max_distance(&mut self, distance: f32) {
                assert_eq!(distance, 600.0);
                self.0.lock().unwrap().1.push("far");
            }
        }

        impl AudioMemorySource for RecordingSound {
            fn set_data(&mut self, _: Vec<u8>, _: Codec) {}
        }

        for (looping, finishes, positional) in [
            (true, false, true),
            (false, false, false),
            (false, true, true),
        ] {
            let mut player = nested_sub_effect_player();
            let calls = Arc::new(Mutex::new((true, Vec::new())));
            let recorded = calls.clone();
            player.set_sound_loader(move |path| {
                assert_eq!(path, "WE191.wav");
                Some(Box::new(RecordingSound(recorded.clone())))
            });
            let parent = &mut player.active[0];
            parent.anchor_pos = Vec3::new(10.0, 20.0, 30.0);
            let tasks = &mut Rc::make_mut(&mut parent.effect).tasks;
            tasks.truncate(2);
            tasks[1].wait_time = 0.5;
            tasks[1].kind = EftTaskKind::StopEffect { smooth: true };
            parent.task_clocks.truncate(2);
            let child = parent.objects[0].sub_instance.as_deref_mut().unwrap();
            let effect = Rc::make_mut(&mut child.effect);
            effect.objects[0].kind = EftObjectKind::Sound3D(EftSound3D {
                sound_file: "WE191.wav".into(),
                positional,
                ..Default::default()
            });
            effect.tasks[0].kind = EftTaskKind::PlaySound3D { looping };
            let mut duplicate = effect.tasks[0].clone();
            duplicate.wait_time = 0.25;
            effect.tasks.push(duplicate);
            child.task_clocks.push(EftTaskClock::default());

            let mut expected = if positional {
                vec!["spatial", "position", "near", "far"]
            } else {
                vec!["flat"]
            };
            expected.push(if looping { "loop" } else { "one-shot" });
            player.update(0.125);
            assert_eq!(calls.lock().unwrap().1, expected);
            calls.lock().unwrap().0 = !finishes;
            player.active[0].anchor_pos.x += 50.0;
            player.update(0.125);
            player.update(0.125);
            assert_eq!(calls.lock().unwrap().1, expected);
            player.update(0.125);
            if !finishes {
                expected.push("stop");
            }
            assert_eq!(calls.lock().unwrap().1, expected);
        }
    }

    #[test]
    fn eft_repeated_smooth_stop_keeps_replayed_child_tasks_latched_until_parent_reset() {
        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0];
        let tasks = &mut Rc::make_mut(&mut parent.effect).tasks;
        tasks[3].kind = EftTaskKind::StopEffect { smooth: true };
        tasks[3].wait_time = 0.5;
        tasks[4].kind = EftTaskKind::StopEffect { smooth: true };
        tasks[4].wait_time = 0.75;
        let mut replay = tasks[0].clone();
        replay.wait_time = 1.0;
        tasks.push(replay);
        parent
            .task_clocks
            .resize(tasks.len(), EftTaskClock::default());
        player.update(0.25);
        player.update(0.25);
        assert_eq!(player.collect_sprites().len(), 1);
        player.update(0.25);
        assert!(player.active[0].objects[0].sub_playing);
        let child = player.active[0].objects[0].sub_instance.as_ref().unwrap();
        assert_eq!(child.drain.as_ref().unwrap().elapsed, 0.5);
        player.update(0.25);
        assert!(player.active[0].objects[0].sub_playing);
        let child = player.active[0].objects[0].sub_instance.as_ref().unwrap();
        assert!(child.drain.is_none());
        assert_eq!(child.age, 0.0);
        assert_eq!(child.objects[0].cur_color[3], 1.0);
        assert!(child.task_clocks[0].elapsed.is_none());
        assert!(player.collect_sprites().is_empty());

        restart_instance(&mut player.active[0]);
        player.update(0.25);
        assert_eq!(player.collect_sprites().len(), 1);
    }

    #[test]
    fn eft_completed_parent_tears_down_a_descendant_still_draining() {
        let mut child = nested_sub_effect_player().active.pop().unwrap();
        let tasks = &mut Rc::make_mut(&mut child.effect).tasks;
        tasks.truncate(2);
        tasks[1].kind = EftTaskKind::StopEffect { smooth: true };
        child.task_clocks.truncate(2);

        let mut player = nested_sub_effect_player();
        let root = &mut player.active[0];
        let tasks = &mut Rc::make_mut(&mut root.effect).tasks;
        tasks.truncate(2);
        tasks[1].kind = EftTaskKind::PauseEffect;
        root.task_clocks.truncate(2);
        root.objects[0].sub_instance = Some(Box::new(child));

        player.update(0.25);
        player.update(0.25);
        player.update(0.0);
        assert!(has_draining_children(&player.active[0]));
        assert!(!player.collect_sprites().is_empty());

        player.update(0.0);
        assert!(!player.active[0].prepared);
        assert!(player.collect_sprites().is_empty());
        player.update(0.0);
        assert_eq!(player.active_count(), 0);
    }

    #[test]
    fn eft_smooth_stop_includes_dormant_prepared_descendants() {
        for prepared in [true, false] {
            let mut child = nested_sub_effect_player().active.pop().unwrap();
            let tasks = &mut Rc::make_mut(&mut child.effect).tasks;
            tasks.truncate(1);
            tasks[0].wait_time = 10.0;
            child.task_clocks.truncate(1);
            child.objects[0].sub_instance.as_mut().unwrap().prepared = prepared;

            let mut player = nested_sub_effect_player();
            let root = &mut player.active[0];
            let tasks = &mut Rc::make_mut(&mut root.effect).tasks;
            tasks.truncate(2);
            tasks[1].kind = EftTaskKind::StopEffect { smooth: true };
            root.task_clocks.truncate(2);
            root.objects[0].sub_instance = Some(Box::new(child));

            player.update(0.125);
            player.update(0.25);
            let root = &player.active[0];
            assert_eq!(
                root.task_clocks[1].stop_delay,
                Some(if prepared { 0.8 } else { 0.0 })
            );
            assert!(player.collect_sprites().is_empty());

            player.update(0.5);
            assert_eq!(player.active[0].objects[0].sub_playing, prepared);
            player.update(0.375);
            assert!(!player.active[0].objects[0].sub_playing);
        }
    }

    #[test]
    fn eft_smooth_stop_recursively_preserves_dynamic_strip_tails_until_exact_deadline() {
        let mut inner = nested_sub_effect_player().active.pop().unwrap();
        Rc::make_mut(&mut inner.effect).tasks.truncate(1);
        inner.task_clocks.truncate(1);
        inner.duration = 0.5;
        let grandchild = inner.objects[0].sub_instance.as_deref_mut().unwrap();
        Rc::make_mut(&mut grandchild.effect).objects[0].kind =
            EftObjectKind::DynamicStrip(EftDynamicStrip {
                width: 2.0,
                life: 1.5,
                ..Default::default()
            });

        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0];
        parent.duration = 0.6;
        let tasks = &mut Rc::make_mut(&mut parent.effect).tasks;
        tasks[3].kind = EftTaskKind::StopEffect { smooth: true };
        tasks[3].wait_time = 0.5;
        parent.objects[0].sub_instance = Some(Box::new(inner));

        player.update(0.25);
        player.update(0.25);
        let child = player.active[0].objects[0].sub_instance.as_ref().unwrap();
        let grandchild = child.objects[0].sub_instance.as_ref().unwrap();
        assert_eq!(child.drain.as_ref().unwrap().duration, 1.5);
        assert!(grandchild.objects[0].visible);
        assert_eq!(grandchild.objects[0].trail.samples.len(), 1);
        assert_eq!(grandchild.objects[0].trail.samples[0].1, 1.0);
        player.update(0.5);
        assert_eq!(player.active_count(), 1);
        player.update(0.75);
        assert_eq!(player.active_count(), 1);
        player.update(0.25);
        assert!(player.collect_sprites().is_empty());
        player.update(0.0);
        player.update(0.0);
        assert_eq!(player.active_count(), 0);
    }

    #[test]
    fn eft_dynamic_strip_hide_freezes_samples_and_smooth_stop_only_ages_visible_trails() {
        let mut player = particle_color_task_player(false);
        let instance = &mut player.active[0];
        instance.duration = 10.0;
        let effect = Rc::make_mut(&mut instance.effect);
        effect.objects[0].kind = EftObjectKind::DynamicStrip(EftDynamicStrip {
            width: 2.0,
            life: 1.0,
            ..Default::default()
        });
        effect.tasks = [EftTaskKind::HideObj, EftTaskKind::ShowObj]
            .into_iter()
            .zip([0.25, 2.5])
            .map(|(kind, wait_time)| EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time,
                expect_time: 0.0,
                kind,
            })
            .collect();
        instance.task_clocks = vec![EftTaskClock::default(); 2];
        let object = &mut instance.objects[0];
        let quad = CoreEntity::create("dynamic-strip-visibility".into(), false);
        let _draw = capture_quad_mesh(&quad, 2);
        object.quad_entity = Some(quad.clone());
        object.quad_capacity = 2;
        object.visible = true;

        player.update(0.0);
        player.active[0].anchor_pos.z += 1.0;
        player.update(0.125);
        assert!(quad.visible());
        player.update(2.0);
        assert!(!quad.visible());
        let trail = &player.active[0].objects[0].trail;
        assert_eq!(trail.samples.len(), 2);
        assert_eq!([trail.samples[0].1, trail.samples[1].1], [0.875, 1.0]);

        player.update(0.375);
        assert!(quad.visible());
        begin_instance_drain(&mut player.active[0]);
        player.active[0].anchor_pos.z += 1.0;
        player.update(0.125);
        assert!(quad.visible());
        let trail = &player.active[0].objects[0].trail;
        assert_eq!(trail.samples.len(), 2);
        assert_eq!([trail.samples[0].1, trail.samples[1].1], [0.375, 0.5]);
        player.update(0.375);
        assert!(!quad.visible());
    }

    #[test]
    fn eft_dynamic_strip_ages_the_first_sample_and_gates_later_samples_at_the_period() {
        let mut trail = EftDynamicStripTrail::default();
        let spec = EftDynamicStrip {
            width: 2.0,
            life: 0.5,
            fps: 8,
            ..Default::default()
        };
        for (dt, z, expected) in [
            (0.125, 0.0, &[(0.0, 0.375)][..]),
            (0.125, 1.0, &[(0.0, 0.25), (1.0, 0.5)][..]),
            (0.03125, 2.0, &[(0.0, 0.21875), (1.0, 0.46875)][..]),
            (0.21875, 3.0, &[(1.0, 0.25), (3.0, 0.5)][..]),
            (0.0, 4.0, &[(1.0, 0.25), (3.0, 0.5)][..]),
        ] {
            let frame = particle_emitter_matrix(
                Vec3::new(0.0, 0.0, z),
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 1.0, 1.0),
            );
            trail.update(true, &frame, &spec, dt);
            let samples: Vec<_> = trail.samples.iter().map(|(p, t)| (p[0].z, *t)).collect();
            assert_eq!(samples, expected, "dt={dt}, z={z}");
        }
    }

    #[test]
    fn eft_dynamic_strip_admits_motion_on_the_rounded_cadence_boundary() {
        let spec = EftDynamicStrip {
            width: 2.0,
            life: 0.5,
            fps: 10,
            ..Default::default()
        };
        let previous = f32::from_bits(0x3c4ccccd);
        let frame = |z| *Transform::new().translate(&Vec3::new(0.0, 0.0, z)).matrix();
        for (dt, admitted) in [(0x3db33332, false), (0x3db33333, true)] {
            let mut trail = EftDynamicStripTrail::default();
            trail.update(true, &frame(0.0), &spec, previous);
            trail.update(true, &frame(1.0), &spec, f32::from_bits(dt));
            assert_eq!(trail.samples.len(), if admitted { 2 } else { 1 });
            if admitted {
                assert_eq!(trail.samples[1].0[0].z, 1.0);
                assert_eq!(trail.samples[1].1, 0.5);
            }
        }
    }

    #[test]
    fn eft_dynamic_strip_uses_rounded_world_endpoint_bounds() {
        let spec = EftDynamicStrip {
            width: 2.0,
            life: 0.5,
            ..Default::default()
        };
        for (z, first, second) in [
            (1024.0, &[0.375][..], &[0.25][..]),
            (2048.0, &[0.375, 0.5][..], &[0.25, 0.375, 0.5][..]),
            (-2048.0, &[0.375, 0.5][..], &[0.25, 0.375, 0.5][..]),
        ] {
            let frame = *Transform::new().translate(&Vec3::new(0.0, 0.0, z)).matrix();
            let mut trail = EftDynamicStripTrail::default();
            for expected in [first, second] {
                trail.update(true, &frame, &spec, 0.125);
                let lives: Vec<_> = trail.samples.iter().map(|(_, life)| *life).collect();
                assert_eq!(lives, expected, "world Z={z}");
            }
        }
    }

    #[test]
    fn eft_waits_on_actual_smooth_stop_completion_but_absolute_tasks_remain_independent() {
        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0];
        parent.duration = 0.6;
        let mut play = parent.effect.tasks[0].clone();
        play.expect_time = 0.0;
        Rc::make_mut(&mut parent.effect).tasks = vec![
            play,
            EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.5,
                expect_time: 10.0,
                kind: EftTaskKind::StopEffect { smooth: true },
            },
            EftTask {
                object_index: 0,
                wait_mode: 1,
                wait_time: 0.25,
                expect_time: 0.0,
                kind: EftTaskKind::Message {
                    what: "after-stop".into(),
                },
            },
            EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.75,
                expect_time: 0.0,
                kind: EftTaskKind::Message {
                    what: "absolute".into(),
                },
            },
        ];
        parent.task_clocks = vec![EftTaskClock::default(); 4];
        player.update(0.25);
        player.update(0.25);
        assert_eq!(player.active[0].task_clocks[1].elapsed, Some(0.0));
        player.update(0.25);
        assert_eq!(
            player.pending_notifications,
            [EftNotification::Message("absolute".into(), None)]
        );
        player.update(0.25);
        player.update(0.25);
        assert!(player.active[0].objects[0].sub_playing);
        player.update(0.0625);
        assert!(!player.active[0].objects[0].sub_playing);
        assert_eq!(player.active[0].task_clocks[1].finished_at, Some(1.3125));
        player.update(0.25);
        assert_eq!(
            player.pending_notifications.len(),
            1,
            "equality is not ready"
        );
        player.update(0.0625);
        assert_eq!(player.pending_notifications.len(), 2);
        assert_eq!(
            player.pending_notifications[1],
            EftNotification::Message("after-stop".into(), None)
        );
        assert_eq!(
            player.active_count(),
            1,
            "zero-duration tasks still need a running update"
        );
        player.update(0.125);
        assert_eq!(player.active_count(), 1, "the last task just finished");
        player.update(0.0);
        assert_eq!(player.active_count(), 1, "the root is still registered");
        player.update(0.0);
        assert_eq!(player.active_count(), 0);
    }

    #[test]
    fn eft_predecessor_is_the_previous_task_even_across_objects_and_overlapping_tasks() {
        let mut player = nested_sub_effect_player();
        let mut other = nested_sub_effect_player().active.pop().unwrap();
        let parent = &mut player.active[0];
        let effect = Rc::make_mut(&mut parent.effect);
        effect.objects.push(other.effect.objects[0].clone());
        parent.objects.push(other.objects.pop().unwrap());
        let message = |object_index, wait_mode, wait_time, expect_time, what: &str| EftTask {
            object_index,
            wait_mode,
            wait_time,
            expect_time,
            kind: EftTaskKind::Message { what: what.into() },
        };
        effect.tasks = vec![
            message(0, 2, 0.0, 10.0, "long"),
            message(1, 2, 0.25, 0.0, "short"),
            message(0, 1, 0.25, 0.0, "dependent"),
            message(1, 3, 100.0, 0.0, "immediate"),
        ];
        parent.task_clocks = vec![EftTaskClock::default(); 4];
        parent.duration = 0.5;
        player.update(0.25);
        assert_eq!(
            player
                .pending_notifications
                .iter()
                .filter_map(|event| match event {
                    EftNotification::Message(what, _) => Some(what.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            ["long", "short", "immediate"]
        );
        assert_eq!(player.active[0].task_clocks[1].elapsed, Some(0.0));
        player.update(0.25);
        assert_eq!(player.active[0].task_clocks[1].finished_at, Some(0.5));
        player.update(0.25);
        assert_eq!(player.pending_notifications.len(), 3);
        player.update(0.125);
        assert_eq!(
            player.pending_notifications[3],
            EftNotification::Message("dependent".into(), None)
        );
        assert!(player.active[0].task_clocks[0].finished_at.is_none());
    }

    #[test]
    fn eft_negative_expectation_stays_running_and_first_mode_one_uses_inclusive_wait() {
        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0];
        let tasks = &mut Rc::make_mut(&mut parent.effect).tasks;
        tasks.truncate(2);
        tasks[0].kind = EftTaskKind::Message {
            what: "indefinite".into(),
        };
        tasks[0].wait_mode = 1;
        tasks[0].wait_time = 0.5;
        tasks[0].expect_time = -1.0;
        tasks[1].kind = EftTaskKind::Message {
            what: "blocked".into(),
        };
        tasks[1].wait_mode = 1;
        tasks[1].wait_time = 0.0;
        parent.task_clocks.truncate(2);
        player.update(0.25);
        assert!(player.pending_notifications.is_empty());
        player.update(0.25);
        assert_eq!(
            player.pending_notifications[0],
            EftNotification::Message("indefinite".into(), None)
        );
        assert_eq!(player.active[0].task_clocks[0].elapsed, Some(0.0));
        player.update(0.5);
        assert_eq!(player.active_count(), 1);
        assert_eq!(player.pending_notifications.len(), 1);
        assert!(player.active[0].task_clocks[1].elapsed.is_none());
        player.update(1.0);
        assert_eq!(
            player.active_count(),
            0,
            "retain the host's legacy indefinite-effect timeout"
        );
        assert!(!player.has_blocking_effect());
    }

    #[test]
    fn eft_rollback_completion_override_blocks_successors_until_cancelled() {
        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0];
        let tasks = &mut Rc::make_mut(&mut parent.effect).tasks;
        tasks.truncate(2);
        tasks[0].kind = EftTaskKind::Scale {
            scale: [2.0; 3],
            rollback: true,
            time_bias: 0.0,
            interval: 0.0,
            interval2: 0.0,
            is_absolute_target: true,
        };
        tasks[0].expect_time = 0.5;
        tasks[1].kind = EftTaskKind::Message {
            what: "blocked".into(),
        };
        tasks[1].wait_mode = 1;
        tasks[1].wait_time = 0.0;
        parent.task_clocks.truncate(2);
        player.update(0.0);
        player.update(0.75);
        assert_eq!(player.active_count(), 1);
        assert!(player.active[0].task_clocks[0].finished_at.is_none());
        assert!(player.pending_notifications.is_empty());
        player.stop_tag("target_pick");
        assert_eq!(player.active_count(), 0);
    }

    #[test]
    fn eft_scale_tasks_capture_current_scale_and_preserve_completed_results() {
        let mut player = scale_task_player(false, true, 1.0, 0.0, 0.0, 0.0);
        let parent = &mut player.active[0];
        let effect = Rc::make_mut(&mut parent.effect);
        let mut next = effect.tasks[0].clone();
        next.wait_mode = 1;
        if let EftTaskKind::Scale { scale, .. } = &mut next.kind {
            *scale = [5.5; 3];
        }
        effect.tasks.push(next);
        parent.task_clocks.push(EftTaskClock::default());

        player.update(0.0);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 1.5);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 2.5);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 3.5);
        player.update(0.25);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 3.5);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 4.5);
        player.update(0.75);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 5.5);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 5.5);
    }

    #[test]
    fn eft_clump_scale_task_saturates_before_the_next_write() {
        use fileformats::pal4::eft::EftClump;

        let mut player = scale_task_player(false, false, 0.5, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        instance.objects[0].cur_scale = Vec3::new(1.0, 0.015625, 14.0);
        let effect = Rc::make_mut(&mut instance.effect);
        effect.objects[0].kind = EftObjectKind::Clump(EftClump::default());
        let mut next = effect.tasks[0].clone();
        if let EftTaskKind::Scale { scale, .. } = &mut effect.tasks[0].kind {
            *scale = [-4.0, 0.0, 2.0];
        }
        next.wait_time = 0.5;
        if let EftTaskKind::Scale { scale, .. } = &mut next.kind {
            *scale = [1.0, 0.0, -100.0];
        }
        effect.tasks.push(next);
        instance.task_clocks.push(EftTaskClock::default());

        for (dt, expected) in [
            (0.0, [1.0, 0.015625, 14.0]),
            (0.5, [0.0, 0.015625, 15.0]),
            (0.25, [0.25, 0.015625, 0.0]),
        ] {
            player.update(dt);
            let scale = player.active[0].objects[0].cur_scale;
            assert_eq!([scale.x, scale.y, scale.z], expected);
        }
    }

    #[test]
    fn eft_clump_scale_task_saturates_the_absolute_stop_snap() {
        use fileformats::pal4::eft::EftClump;

        let mut player = scale_task_player(false, true, 0.0, 0.0, 0.0, 0.0);
        let effect = Rc::make_mut(&mut player.active[0].effect);
        effect.objects[0].kind = EftObjectKind::Clump(EftClump::default());
        if let EftTaskKind::Scale { scale, .. } = &mut effect.tasks[0].kind {
            *scale = [-2.0, 0.015625, 14.0];
        }
        player.update(0.0);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 1.5);
        player.update(0.0);
        let scale = player.active[0].objects[0].cur_scale;
        assert_eq!([scale.x, scale.y, scale.z], [0.0, 0.015625, 14.0]);
    }

    #[test]
    fn eft_clump_zero_scale_retains_last_write_until_position_rebuilds_the_frame() {
        use fileformats::pal4::eft::EftClump;

        let mut player = scale_task_player(false, false, 0.25, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        instance.anchor_pos = Vec3::new_zeros();
        instance.yaw_rad = 0.0;
        instance.parent_scale = Vec3::new(1.0, 1.0, 1.0);
        let object = &mut instance.objects[0];
        object.cur_pos = Vec3::new_zeros();
        object.cur_rot = Vec3::new_zeros();
        object.cur_scale = Vec3::new(1.0, 1.0, 1.0);
        object.visible = true;
        let entity = CoreEntity::create("zero-scale-clump".into(), false);
        object.entity = Some(entity.clone());
        let effect = Rc::make_mut(&mut instance.effect);
        effect.objects[0].kind = EftObjectKind::Clump(EftClump::default());
        let scale_task = |scale, wait_time, expect_time| EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time,
            expect_time,
            kind: EftTaskKind::Scale {
                scale,
                rollback: false,
                time_bias: 0.0,
                interval: 0.0,
                interval2: 0.0,
                is_absolute_target: false,
            },
        };
        effect.tasks = vec![
            scale_task([4.0, 8.0, 12.0], 0.0, 0.25),
            scale_task([-8.0, -12.0, -16.0], 0.0, 0.25),
            scale_task([0.0; 3], 0.25, -1.0),
            EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.5,
                expect_time: 0.25,
                kind: EftTaskKind::Position {
                    target: [4.0, 0.0, 0.0],
                    end_velocity: None,
                    modifiers: Default::default(),
                    rollback: false,
                    time_bias: 0.0,
                    interval: 0.0,
                    interval2: 0.0,
                    is_absolute_target: false,
                },
            },
        ];
        instance.task_clocks.resize_with(4, EftTaskClock::default);

        player.update(0.0);
        player.update(0.25);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 0.0);
        let basis_x = || entity.transform().borrow().matrix()[0][0];
        let frame_version = || entity.transform().borrow().version();
        assert_eq!(basis_x(), 2.0);
        let before_zero_scale = frame_version();
        player.update(0.0);
        assert_eq!(frame_version(), before_zero_scale);

        player.active[0].parent_scale.x = 3.0;
        player.update(0.25);
        assert_eq!(basis_x(), 6.0);
        player.update(0.0);
        assert_eq!(basis_x(), 0.0);
        let before_unchanged_position = frame_version();
        player.update(0.0);
        assert_eq!(basis_x(), 0.0);
        assert_ne!(frame_version(), before_unchanged_position);
        player.update(0.25);
        assert_eq!(basis_x(), 0.0);
        assert_eq!(entity.transform().borrow().position().x, 3.0);
        let idle_frame = frame_version();
        player.update(0.0);
        assert_eq!(frame_version(), idle_frame);
    }

    #[test]
    fn eft_scale_velocity_uses_full_final_tick_and_negative_duration_keeps_moving() {
        for expect_time in [1.0, -1.0] {
            let mut player = scale_task_player(false, false, expect_time, 0.0, 0.0, 0.0);
            player.update(0.0);
            player.update(1.25);
            assert_eq!(player.active[0].objects[0].cur_scale.x, 4.0);
            player.update(1.25);
            assert_eq!(
                player.active[0].objects[0].cur_scale.x,
                if expect_time < 0.0 { 6.5 } else { 4.0 }
            );
        }
        let mut player = scale_task_player(false, true, 0.0, 0.0, 0.0, 0.0);
        player.update(0.0);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 1.5);
        player.update(0.0);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 3.5);
    }

    #[test]
    fn eft_scale_rollback_repeats_full_legs_with_frame_quantized_holds() {
        for absolute in [false, true] {
            let mut player = scale_task_player(true, absolute, 1.0, 0.0, 0.5, 0.25);
            player.update(0.0);
            player.update(0.5);
            assert_eq!(player.active[0].objects[0].cur_scale.x, 2.5);
            player.update(0.75);
            assert_eq!(player.active[0].objects[0].cur_scale.x, 3.5);
            player.update(0.75);
            assert_eq!(player.active[0].objects[0].cur_scale.x, 3.5);
            player.update(0.25);
            assert_eq!(player.active[0].objects[0].cur_scale.x, 3.0);
            player.update(1.25);
            assert_eq!(player.active[0].objects[0].cur_scale.x, 1.5);
            player.update(0.25);
            assert_eq!(player.active[0].objects[0].cur_scale.x, 1.5);
            player.update(0.5);
            assert_eq!(player.active[0].objects[0].cur_scale.x, 2.5);
            assert!(player.active[0].task_clocks[0].finished_at.is_none());
        }
    }

    #[test]
    fn eft_replayed_nested_particle_moves_behind_later_root_in_simulation_order() {
        let mut player = nested_sub_effect_player();
        let mut later = particle_color_task_player(false).active.remove(0);
        let particle = EftObjectKind::Particle(EftParticle {
            emit_gap: 2.0,
            emit_gap_bias: 0.25,
            max_prt: 0,
            ..Default::default()
        });
        let child = player.active[0].objects[0].sub_instance.as_mut().unwrap();
        Rc::make_mut(&mut child.effect).objects[0].kind = particle.clone();
        Rc::make_mut(&mut later.effect).objects[0].kind = particle;
        register_instance_sources(
            &mut player.active[0],
            &player.next_draw_order,
            &player.next_particle_order,
        );
        register_instance_sources(
            &mut later,
            &player.next_draw_order,
            &player.next_particle_order,
        );
        player.active.push(later);

        player.update(0.0);
        player.update(1.0);
        assert!(!player.active[0].objects[0].sub_playing);
        player.active[1].objects[0].emit_accum = 2.25;
        player.task_random_seed = 1;
        player.update(0.25);

        let nested = player.active[0].objects[0].sub_instance.as_ref().unwrap();
        // Child preparation consumes 41 for its camera gate before either regular update.
        for (object, draw) in [
            (&player.active[1].objects[0], 18467),
            (&nested.objects[0], 6334),
        ] {
            assert!(object.quad_entity.is_none() && object.visible);
            let gap = object.particle_emission.next_gap();
            assert!(
                (gap - (1.75 + 0.5 * (draw as f32 / 32767.0))).abs() < 1e-6,
                "expected draw {draw}, gap was {gap}"
            );
        }
    }

    #[test]
    fn eft_root_and_nested_tasks_draw_before_an_earlier_roots_particle_updates() {
        for nested in [false, true] {
            let mut player = particle_color_task_player(false);
            let emitter = &mut player.active[0];
            emitter.particle_preroll_pending = false;
            // A full emitter still samples its next gap without taking birth draws.
            let EftObjectKind::Particle(spec) =
                &mut Rc::make_mut(&mut emitter.effect).objects[0].kind
            else {
                unreachable!();
            };
            spec.max_prt = 0;
            spec.emit_gap = 2.0;
            spec.emit_gap_bias = 0.25;
            let mut scale = scale_task_player(true, true, 1.0, 0.25, 0.0, 0.0);
            if nested {
                let mut wrapper = nested_sub_effect_player().active.remove(0);
                let child = wrapper.objects[0].sub_instance.as_deref_mut().unwrap();
                Rc::make_mut(&mut child.effect).tasks = scale.active[0].effect.tasks.clone();
                child.task_clocks = vec![EftTaskClock::default()];
                player.active.push(wrapper);
            } else {
                player.active.push(scale.active.remove(0));
            }
            player.task_random_seed = 1;
            player.update(0.0);

            let scale = &player.active[1];
            let scale = if nested {
                scale.objects[0].sub_instance.as_deref().unwrap()
            } else {
                scale
            };
            let duration = scale.task_clocks[0].vector.unwrap().duration;
            assert!(
                (duration - (0.75 + 0.5 * (41.0 / 32767.0))).abs() < 1e-6,
                "nested={nested}: {duration}"
            );
            let gap = player.active[0].objects[0].particle_emission.next_gap();
            assert!((gap - (1.75 + 0.5 * (18467.0 / 32767.0))).abs() < 1e-6);
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_field_eft_resource_graph_resolves() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use fileformats::{
            binrw::BinRead,
            pal4::gob::{GobEffectProperty, GobFile, GobObjectType, GobProperty},
        };
        use mini_fs::{EntryKind, Store};
        use std::{collections::BTreeMap, io::Cursor};

        fn directories(vfs: &mini_fs::MiniFs, path: &Path) -> Vec<std::ffi::OsString> {
            vfs.entries_path(path)
                .unwrap()
                .map(Result::unwrap)
                .filter(|entry| matches!(entry.kind, EntryKind::Dir))
                .map(|entry| Path::new(&entry.name).file_name().unwrap().to_os_string())
                .collect()
        }

        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
        enum Resource {
            Texture,
            Clump,
            Sound,
        }

        fn collect(
            root: &str,
            effect: &EftEffect,
            references: &mut BTreeMap<(Resource, String), std::collections::BTreeSet<String>>,
        ) {
            for object in &effect.objects {
                let (kind, name) = match &object.kind {
                    EftObjectKind::Particle(spec) => (Resource::Texture, &spec.texture),
                    EftObjectKind::Billboard(spec) => (Resource::Texture, &spec.texture),
                    EftObjectKind::Cylinder(spec) => (Resource::Texture, &spec.texture),
                    EftObjectKind::Strip(spec) => (Resource::Texture, &spec.texture),
                    EftObjectKind::DynamicStrip(spec) => (Resource::Texture, &spec.texture),
                    EftObjectKind::SequenceAnim(spec) => (Resource::Texture, &spec.texture),
                    EftObjectKind::Thunder(spec) => (Resource::Texture, &spec.texture),
                    EftObjectKind::Clump(spec) if !spec.dummy => (Resource::Clump, &spec.file_name),
                    EftObjectKind::Sound3D(spec) => (Resource::Sound, &spec.sound_file),
                    EftObjectKind::SubEffect(child) => {
                        if let Some(effect) = &child.effect {
                            collect(root, effect, references);
                        }
                        continue;
                    }
                    _ => continue,
                };
                if !name.trim().is_empty() {
                    references
                        .entry((kind, name.clone()))
                        .or_default()
                        .insert(root.to_owned());
                }
            }
        }

        let install = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let stock = packfs::init_virtual_fs(&install, None);
        let scenedata = Path::new("/gamedata/scenedata");
        let mut names = std::collections::BTreeSet::new();
        for map in directories(&stock, scenedata) {
            let map = scenedata.join(map);
            for block in directories(&stock, &map) {
                let path = map.join(block).join("GameObjs.gob");
                let bytes = match stock.read_to_end(&path) {
                    Ok(bytes) => bytes,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => panic!("{}: {error}", path.display()),
                };
                let gob = GobFile::read(&mut Cursor::new(bytes)).unwrap();
                for (entry, &kind) in gob.entries.iter().zip(&gob.header.object_types) {
                    if kind == GobObjectType::EFFECT
                        && let Some(name) = entry
                            .get_parameter(GobEffectProperty::NAME)
                            .and_then(GobProperty::value_string)
                        && !name.is_empty()
                    {
                        names.insert(name.to_owned());
                    }
                }
            }
        }

        // The EFT fixture does not instantiate the unrelated UI portrait atlas.
        let mut portraits = mini_fs::RamFs::new();
        for index in 0..9 {
            portraits.touch(format!("portrait{index}_0.imageset"), Vec::new());
        }
        let loader = eft_fixture_loader(stock.mount("/gamedata/ui/portrait", portraits));
        let mut missing_roots = Vec::new();
        let mut references = BTreeMap::new();
        for name in &names {
            if let Some((_, effect)) = loader.acquire_effect_script(name) {
                collect(name, &effect, &mut references);
            } else {
                missing_roots.push(name.as_str());
            }
        }
        assert_eq!(names.len(), 144);
        assert_eq!(missing_roots, ["066"]);
        let mut unresolved = Vec::new();
        for ((kind, name), roots) in &references {
            let resolved = match kind {
                Resource::Texture => resolve_eft_texture(&loader, name).is_some(),
                Resource::Clump => loader.load_effect_clump_rel(name).is_some_and(|entity| {
                    entity.unload();
                    true
                }),
                Resource::Sound => loader.load_eft_sound(name).is_ok(),
            };
            if !resolved {
                unresolved.push((kind, name, roots));
            }
        }
        eprintln!(
            "{} distinct field EFT resource references",
            references.len()
        );
        assert!(
            unresolved.is_empty(),
            "Unresolved resources: {unresolved:#?}"
        );
    }

    #[test]
    fn empty_task_group_only_retires_on_explicit_stop_or_zero_repeats() {
        let camera = EftCameraPose::from_view(&Transform::new());
        for repeats in [None, Some(0), Some(1), Some(-1)] {
            let mut player = scale_task_player(true, true, 1.0, 0.25, 0.0, 0.0);
            let root = &mut player.active[0];
            root.tag = Some("empty".into());
            root.script_repeats = repeats;
            root.duration = 0.25;
            Rc::make_mut(&mut root.effect).tasks.clear();
            root.task_clocks.clear();

            for _ in 0..4 {
                if repeats.is_some() {
                    player.update_field_frame(1.0, (Vec3::EAST, Vec3::UP), camera, &mut |_| {});
                } else {
                    player.update(1.0);
                }
                if repeats == Some(0) {
                    assert!(!player.has_tag("empty"));
                } else {
                    assert!(player.has_tag("empty"));
                    assert!(player.active[0].prepared);
                    assert_eq!(player.active[0].script_repeats, repeats);
                }
            }
            player.stop_tag("empty");
            assert!(!player.has_tag("empty"));
        }
    }

    #[test]
    fn field_attached_tasks_follow_registration_before_the_detached_pass() {
        let mut player = scale_task_player(true, true, 1.0, 0.25, 0.0, 0.0);
        let mut last = scale_task_player(true, true, 1.0, 0.25, 0.0, 0.0);
        player.active[0].poll_order = 4;
        last.active[0].poll_order = 8;
        player.active.append(&mut last.active);
        let random = Rc::new(crate::openpal4::random::Pal4CrtRandom::new());
        player.shared_random = Some(random.clone());
        let mut bounded_pending = true;
        let mut detached_polls = 0;
        let camera = EftCameraPose::from_view(&Transform::new());
        player.update_field_frame(
            0.0,
            (Vec3::EAST, Vec3::UP),
            camera,
            &mut |pass| match pass {
                FieldEffectPass::RootTasksBefore(before) if before > 6 && bounded_pending => {
                    bounded_pending = false;
                    assert_eq!(random.script_integer(0, 32768), 18467);
                }
                FieldEffectPass::PollDetached => {
                    assert!(!bounded_pending);
                    detached_polls += 1;
                }
                _ => {}
            },
        );
        assert_eq!(detached_polls, 1);
        for (root, draw) in player.active.iter().zip([41, 6334]) {
            let duration = root.task_clocks[0].vector.unwrap().duration;
            assert!((duration - (0.75 + 0.5 * (draw as f32 / 32767.0))).abs() < 1e-6);
        }
    }

    #[test]
    fn field_eft_tasks_precede_generally_and_locally_registered_emitters() {
        let emitter = || {
            let mut emitter = particle_color_task_player(false).active.remove(0);
            emitter.particle_preroll_pending = false;
            let EftObjectKind::Particle(spec) =
                &mut Rc::make_mut(&mut emitter.effect).objects[0].kind
            else {
                unreachable!();
            };
            spec.max_prt = 0;
            spec.emit_gap = 2.0;
            spec.emit_gap_bias = 0.25;
            emitter
        };
        let mut player = EftCombatPlayer::new();
        let sequence = Rc::new(Cell::new(0));
        player.use_field_registration_sequence(sequence.clone());
        let mut first = emitter();
        register_instance_sources(&mut first, &player.next_draw_order, &sequence);
        let bounded_order = sequence.get();
        sequence.set(bounded_order + 1);
        let mut last = emitter();
        register_instance_sources(&mut last, &player.next_draw_order, &sequence);
        // The visitation order need not match source registration.
        player.active.extend([last, first]);
        let mut scale = scale_task_player(true, true, 1.0, 0.25, 0.0, 0.0);
        player.active.push(scale.active.remove(0));
        for (index, root) in player.active.iter_mut().enumerate() {
            root.poll_order = index as u64;
        }
        let random = Rc::new(crate::openpal4::random::Pal4CrtRandom::new());
        player.shared_random = Some(random.clone());
        let camera = EftCameraPose {
            eye: Vec3::new(0.0, 0.0, 10.0),
            look_at: Vec3::new_zeros(),
            up: Some(Vec3::UP),
        };
        let mut pending = Some(bounded_order);
        player.update_field_frame(0.0, (Vec3::EAST, Vec3::UP), camera, &mut |pass| {
            if let FieldEffectPass::ObjectsBefore(before) = pass
                && pending.is_some_and(|order| order < before)
            {
                pending = None;
                assert_eq!(random.script_integer(0, 32768), 6334);
            }
        });
        assert_eq!(pending, None);
        let duration = player.active[2].task_clocks[0].vector.unwrap().duration;
        assert!((duration - (0.75 + 0.5 * (41.0 / 32767.0))).abs() < 1e-6);
        for (index, draw) in [(1, 18467), (0, 26500)] {
            let gap = player.active[index].objects[0].particle_emission.next_gap();
            assert!((gap - (1.75 + 0.5 * (draw as f32 / 32767.0))).abs() < 1e-6);
        }
    }

    #[test]
    fn eft_scale_bias_draw_is_shared_by_both_legs_and_redrawn_after_return() {
        let mut player = scale_task_player(true, true, 1.0, 0.25, 0.0, 0.0);
        player.update(0.0);
        let first_duration = player.active[0].task_clocks[0].vector.unwrap().duration;
        let expected = 0.75 + 0.5 * (41.0 / 32767.0);
        assert!((first_duration - expected).abs() < 1e-6);
        let first_seed = player.task_random_seed;
        player.update(first_duration);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 3.5);
        assert_eq!(player.task_random_seed, first_seed);
        assert_eq!(
            player.active[0].task_clocks[0].vector.unwrap().duration,
            first_duration
        );
        player.update(first_duration);
        assert_eq!(player.active[0].objects[0].cur_scale.x, 1.5);
        let next_duration = player.active[0].task_clocks[0].vector.unwrap().duration;
        let expected = 0.75 + 0.5 * (18467.0 / 32767.0);
        assert!((next_duration - expected).abs() < 1e-6);
        player.update(next_duration * 0.5);
        assert!((player.active[0].objects[0].cur_scale.x - 2.5).abs() < 1e-5);
    }

    fn scale_task_player(
        rollback: bool,
        absolute: bool,
        expect_time: f32,
        time_bias: f32,
        interval: f32,
        interval2: f32,
    ) -> EftCombatPlayer {
        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0];
        parent.duration = 100.0;
        Rc::make_mut(&mut parent.effect).tasks = vec![EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time: 0.0,
            expect_time,
            kind: EftTaskKind::Scale {
                scale: [if absolute { 3.5 } else { 2.0 }; 3],
                rollback,
                time_bias,
                interval,
                interval2,
                is_absolute_target: absolute,
            },
        }];
        parent.task_clocks = vec![EftTaskClock::default()];
        player
    }

    #[test]
    fn eft_rotation_accelerates_before_turning_and_preserves_its_finished_pose() {
        let mut player = rotation_task_player(EftTaskKind::Rotate {
            angle: [0.0, 500.0, 0.0],
            add_velocity: true,
            end_velocity: [0.0, 1000.0, 0.0],
            rollback: false,
            locked_look_at: false,
            time_bias: 0.0,
            interval: 0.0,
            interval2: 0.0,
            is_absolute_target: false,
        });
        player.update(0.0);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 10.0);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 385.0);
        player.update(0.75);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 1228.75);
        player.update(0.25);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 1228.75);
    }

    #[test]
    fn eft_clump_rotation_task_captures_wrapped_angles_and_wraps_its_stop_write() {
        use fileformats::pal4::eft::EftClump;

        let mut player = rotation_task_player(EftTaskKind::Rotate {
            angle: [40.0, -50.0, 0.0],
            add_velocity: false,
            end_velocity: [0.0; 3],
            rollback: false,
            locked_look_at: false,
            time_bias: 0.0,
            interval: 0.0,
            interval2: 0.0,
            is_absolute_target: false,
        });
        let instance = &mut player.active[0];
        instance.objects[0].cur_rot = wrap_clump_rotation(Vec3::new(350.0, 5.0, -360.0));
        let effect = Rc::make_mut(&mut instance.effect);
        effect.objects[0].kind = EftObjectKind::Clump(EftClump::default());
        effect.tasks[0].expect_time = 0.5;
        effect.tasks.push(EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time: 0.5,
            expect_time: 1.0,
            kind: EftTaskKind::Rotate {
                angle: [35.0, 350.0, 350.0],
                add_velocity: false,
                end_velocity: [-720.0, 720.0, 360.0],
                rollback: false,
                locked_look_at: false,
                time_bias: 0.0,
                interval: 0.0,
                interval2: 0.0,
                is_absolute_target: true,
            },
        });
        instance.task_clocks.push(EftTaskClock::default());

        for (dt, expected) in [
            (0.0, [350.0, 5.0, 360.0]),
            (0.5, [10.0, 340.0, 360.0]),
            (0.5, [22.5, 345.0, 355.0]),
            (0.5, [360.0, 0.0, 360.0]),
        ] {
            player.update(dt);
            let rotation = player.active[0].objects[0].cur_rot;
            assert_eq!([rotation.x, rotation.y, rotation.z], expected);
        }
    }

    #[test]
    fn eft_rotation_target_captures_current_pose_but_stop_snaps_to_add_vel_vector() {
        let mut player = rotation_task_player(EftTaskKind::Rotate {
            angle: [0.0, 90.0, 0.0],
            add_velocity: false,
            end_velocity: [0.0, 30.0, 0.0],
            rollback: false,
            locked_look_at: false,
            time_bias: 0.0,
            interval: 0.0,
            interval2: 0.0,
            is_absolute_target: true,
        });
        player.active[0].objects[0].cur_rot.y = 70.0;
        player.update(0.0);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 70.0);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 80.0);
        player.update(0.75);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 30.0);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 30.0);
        restart_instance(&mut player.active[0]);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 10.0);
        assert!(player.active[0].task_clocks[0].vector.is_none());
    }

    #[test]
    fn eft_particle_rotation_reads_live_position_but_writes_angles() {
        for rollback in [false, true] {
            let mut player = rotation_task_player(EftTaskKind::Rotate {
                angle: [51.0, -61.0, 71.0],
                add_velocity: false,
                end_velocity: [90.0, 180.0, -90.0],
                rollback,
                locked_look_at: false,
                time_bias: 0.0,
                interval: 0.0,
                interval2: 0.0,
                is_absolute_target: true,
            });
            let instance = &mut player.active[0];
            Rc::make_mut(&mut instance.effect).objects[0].kind =
                EftObjectKind::Particle(Default::default());
            instance.objects[0].cur_pos = Vec3::new(31.0, -41.0, 51.0);
            instance.objects[0].cur_rot = Vec3::new(-2.0, 370.0, -725.0);

            let mut check_tick = |dt, expected: [f32; 3]| {
                player.update(dt);
                let obj = &player.active[0].objects[0];
                assert_eq!([obj.cur_rot.x, obj.cur_rot.y, obj.cur_rot.z], expected);
                assert_eq!(
                    [obj.cur_pos.x, obj.cur_pos.y, obj.cur_pos.z],
                    [31.0, -41.0, 51.0]
                );
            };
            check_tick(0.0, [-2.0, 370.0, -725.0]);
            check_tick(0.5, [8.0, 360.0, -715.0]);
            if rollback {
                check_tick(0.5, [51.0, -61.0, 71.0]);
                check_tick(0.5, [41.0, -51.0, 61.0]);
                check_tick(0.5, [31.0, -41.0, 51.0]);
            } else {
                check_tick(0.5, [90.0, 180.0, -90.0]);
            }
        }
    }

    #[test]
    fn eft_rotation_rollback_repeats_legs_and_holds_without_completing() {
        let mut player = rotation_task_player(EftTaskKind::Rotate {
            angle: [0.0, 90.0, 0.0],
            add_velocity: false,
            end_velocity: [0.0; 3],
            rollback: true,
            locked_look_at: false,
            time_bias: 0.0,
            interval: 0.5,
            interval2: 0.25,
            is_absolute_target: false,
        });
        player.update(0.0);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 55.0);
        player.update(0.75);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 100.0);
        player.update(0.75);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 100.0);
        player.update(1.25);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 10.0);
        player.update(0.25);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 10.0);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 55.0);
        assert!(player.active[0].task_clocks[0].finished_at.is_none());
    }

    #[test]
    fn eft_rotation_return_negates_velocity_but_not_acceleration() {
        let mut player = rotation_task_player(EftTaskKind::Rotate {
            angle: [0.0; 3],
            add_velocity: true,
            end_velocity: [0.0, 100.0, 0.0],
            rollback: true,
            locked_look_at: false,
            time_bias: 0.0,
            interval: 0.0,
            interval2: 0.0,
            is_absolute_target: false,
        });
        player.update(0.0);
        player.update(0.5);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 85.0);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 60.0);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 10.0);
        player.update(0.5);
        assert_eq!(player.active[0].objects[0].cur_rot.y, 35.0);
    }

    fn rotation_task_player(kind: EftTaskKind) -> EftCombatPlayer {
        let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
        Rc::make_mut(&mut player.active[0].effect).tasks[0].kind = kind;
        player.active[0].objects[0].base_rot = Vec3::new(0.0, 10.0, 0.0);
        player.active[0].objects[0].cur_rot = Vec3::new(0.0, 10.0, 0.0);
        player
    }

    #[cfg(not(vita))]
    #[test]
    #[ignore = "requires extracted original Billboard and particle assets; set PAL4_ASSET_ROOT"]
    fn eft_billboard_and_particle_use_shipped_texture_or_untextured_material() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        fn find_texture<'a>(effect: &'a EftEffect, needle: &str) -> Option<&'a str> {
            effect.objects.iter().find_map(|object| match &object.kind {
                EftObjectKind::Billboard(spec) if spec.texture.contains(needle) => {
                    Some(spec.texture.as_str())
                }
                EftObjectKind::Particle(spec) if spec.texture.contains(needle) => {
                    Some(spec.texture.as_str())
                }
                EftObjectKind::SubEffect(sub) => find_texture(sub.effect.as_ref()?, needle),
                _ => None,
            })
        }

        let dir =
            Path::new(&std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&dir)),
        );
        let texture = load_eft_texture_or_untextured(&loader, "missing-effect.dds");
        texture.with_image(|image| {
            let image = image.unwrap();
            assert_eq!(image.dimensions(), (1, 1));
            assert_eq!(image.get_pixel(0, 0).0, [255; 4]);
        });

        for (effect, name) in [("CA43", "FlareBrightOrange2.1"), ("H_077", "smoke 1")] {
            let effect = loader.load_effect_script(effect).unwrap();
            let authored = find_texture(&effect, name).unwrap();
            let texture = load_eft_texture_or_untextured(&loader, authored);
            assert!(
                texture
                    .name()
                    .to_ascii_lowercase()
                    .ends_with(&format!("{}.dds", name.to_ascii_lowercase()))
            );
        }
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn eft_stock_multilevel_dds_draws_sample_only_level_zero() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::rendering::{AddressMode, FilterMode, MipmapMode};

        let loader = eft_fixture_loader(packfs::init_virtual_fs(
            std::env::var("PAL4_ASSET_ROOT").unwrap(),
            None,
        ));
        for (effect, authored, levels) in [
            ("foot_2", "HY\\smoke 1.png", 6),
            ("H_B06_X02.1", "HY\\161.png", 7),
            ("w_fog_L", "Weather\\smoke3.1.png", 5),
        ] {
            let effect = loader.load_effect_script(effect).unwrap();
            let authored = effect
                .objects
                .iter()
                .filter_map(|object| match &object.kind {
                    EftObjectKind::Billboard(spec) => Some(spec.texture.as_str()),
                    EftObjectKind::Particle(spec) => Some(spec.texture.as_str()),
                    _ => None,
                })
                .find(|texture| *texture == authored)
                .unwrap();
            let (texture, _) = resolve_eft_texture(&loader, authored).unwrap();
            let dds = loader.vfs().read_to_end(Path::new(texture.name())).unwrap();
            assert_eq!(&dds[..4], b"DDS ");
            assert_eq!(u32::from_le_bytes(dds[28..32].try_into().unwrap()), levels);

            let material = eft_quad_material(texture, false);
            let [sampler] = material.samplers() else {
                panic!("expected exactly one EFT texture sampler");
            };
            assert_eq!(sampler.mipmap_mode, MipmapMode::Disabled);
            assert_eq!(sampler.min_filter, FilterMode::Linear);
            assert_eq!(sampler.mag_filter, FilterMode::Linear);
            assert_eq!(sampler.address_u, AddressMode::Repeat);
            assert_eq!(sampler.address_v, AddressMode::Repeat);
            assert!(!sampler.uses_anisotropy());
        }
    }

    #[test]
    #[cfg(not(vita))]
    #[ignore = "requires extracted original Billboard assets; set PAL4_ASSET_ROOT"]
    fn eft_shipped_billboard_keeps_its_tiny_scale_at_creation_and_restart() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        fn find_billboard(effect: &EftEffect) -> Option<&EftObject> {
            effect.objects.iter().find_map(|object| match &object.kind {
                EftObjectKind::Billboard(spec)
                    if object.label == "ggb" && spec.texture.contains("64.1") =>
                {
                    Some(object)
                }
                EftObjectKind::SubEffect(sub) => find_billboard(sub.effect.as_ref()?),
                _ => None,
            })
        }

        let dir =
            Path::new(&std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&dir)),
        );
        let original = loader.load_effect_script("H_437_X01.2").unwrap();
        let object = find_billboard(&original).unwrap().clone();
        let origin = Vec3::new_zeros();
        let mut player = EftCombatPlayer::new();
        let instance = player
            .build_instance(
                None,
                Rc::new(EftEffect {
                    objects: vec![object],
                    ..Default::default()
                }),
                origin,
                origin,
                0.0,
                Vec3::new(1.0, 1.0, 1.0),
                false,
                false,
                &CoreScene::create(),
                &loader,
                0,
                false,
            )
            .unwrap();
        let draw = capture_quad_mesh(instance.objects[0].quad_entity.as_ref().unwrap(), 1);
        player.active.push(instance);
        let check_dimensions = || {
            let vertices = draw.0.borrow();
            let first = vertices.position(0).unwrap();
            for adjacent in [1, 2] {
                let length = Vec3::sub(vertices.position(adjacent).unwrap(), first).norm();
                assert!((length - 0.64).abs() < 0.0001, "{length}");
            }
        };

        player.active[0].objects[0].visible = true;
        player.update(0.0);
        check_dimensions();
        player.active[0].objects[0].cur_scale = Vec3::new(1.0, 1.0, 1.0);
        restart_instance(&mut player.active[0]);
        player.active[0].objects[0].visible = true;
        player.update(0.0);
        check_dimensions();
    }

    #[test]
    fn eft_planar_scale_tasks_preserve_signed_xy_and_ignore_z() {
        for kind in [
            EftObjectKind::Billboard(EftBillboard::default()),
            EftObjectKind::SequenceAnim(EftSequenceAnim::default()),
        ] {
            let mut player = scale_task_player(false, true, 0.0, 0.0, 0.0, 0.0);
            let instance = &mut player.active[0];
            let effect = Rc::make_mut(&mut instance.effect);
            effect.objects[0].kind = kind;
            let EftTaskKind::Scale { scale, .. } = &mut effect.tasks[0].kind else {
                unreachable!()
            };
            *scale = [-2.0, 0.015625, 14.0];
            effect.tasks.push(EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time: 0.5,
                expect_time: 0.5,
                kind: EftTaskKind::Scale {
                    scale: [2.0, -0.0625, -100.0],
                    rollback: false,
                    time_bias: 0.0,
                    interval: 0.0,
                    interval2: 0.0,
                    is_absolute_target: false,
                },
            });
            instance.task_clocks.push(EftTaskClock::default());

            player.update(0.0);
            for (dt, expected) in [
                (0.0, [-2.0, 0.015625, 0.0]),
                (0.5, [-2.0, 0.015625, 0.0]),
                (0.5, [-1.0, -0.015625, 0.0]),
            ] {
                player.update(dt);
                let scale = player.active[0].objects[0].cur_scale;
                assert_eq!([scale.x, scale.y, scale.z], expected);
            }
        }
    }

    #[test]
    fn eft_billboard_rotate_uses_only_x_and_rolls_before_camera_plane_scale() {
        let mut player = rotation_task_player(EftTaskKind::Rotate {
            angle: [150.0, 360.0, 720.0],
            add_velocity: false,
            end_velocity: [-30.0, 40.0, 50.0],
            rollback: false,
            time_bias: 0.0,
            interval: 0.0,
            interval2: 0.0,
            locked_look_at: false,
            is_absolute_target: true,
        });
        Rc::make_mut(&mut player.active[0].effect).objects[0].kind =
            EftObjectKind::Billboard(Default::default());
        let pose = Vec3::new(30.0, 0.0, 0.0);
        player.active[0].objects[0].base_rot = pose;
        player.active[0].objects[0].cur_rot = pose;
        player.update(0.0);
        player.update(0.5);
        let components = |v: Vec3| [v.x, v.y, v.z];
        let roll = player.active[0].objects[0].cur_rot;
        assert_eq!(components(roll), [90.0, 0.0, 0.0]);

        let (right, up) = billboard_basis(Vec3::new(0.0, 0.0, -1.0), Vec3::UP, roll.x, 2.0, 3.0);
        for (actual, expected) in components(right)
            .into_iter()
            .chain(components(up))
            .zip([0.0, 3.0, 0.0, 0.0, 0.0, 2.0])
        {
            assert!((actual - expected).abs() < 1e-5);
        }

        player.update(0.5);
        assert_eq!(
            components(player.active[0].objects[0].cur_rot),
            [-30.0, 0.0, 0.0]
        );
        restart_instance(&mut player.active[0]);
        assert_eq!(
            components(player.active[0].objects[0].cur_rot),
            [30.0, 0.0, 0.0]
        );
    }

    #[test]
    fn eft_color_alpha_only_captures_current_rgb_and_persists_after_completion() {
        let mut player = color_task_player(true, false, 1.0, 0.0, 0.0, 0.0);
        player.active[0].objects[0].cur_color = rgba_u8_to_f32([51, 102, 153, 204]);
        player.update(0.0);
        assert_task_color(&player, [51, 102, 153, 204]);
        player.update(0.25);
        assert_task_color(&player, [51, 102, 153, 153]);
        player.update(0.75);
        assert_task_color(&player, [51, 102, 153, 0]);
        player.update(0.5);
        assert_task_color(&player, [51, 102, 153, 0]);
        restart_instance(&mut player.active[0]);
        assert_task_color(&player, [255; 4]);
        assert!(player.active[0].task_clocks[0].color.is_none());
    }

    #[test]
    fn eft_change_color_alpha_matches_the_main_thread_publication_boundary() {
        let mut player = color_task_player(false, false, 2.0, 0.0, 0.0, 0.0);
        player.update(0.0);
        let clock = &mut player.active[0].task_clocks[0];
        let state = clock.color.as_mut().unwrap();
        state.value[3] = f32::from_bits(0x3ebf_de48);
        state.velocity[3] = f32::from_bits(0xbf6d_038e);

        player.update(f32::from_bits(0x3ec7_a5c9));

        let state = player.active[0].task_clocks[0].color.unwrap();
        assert_eq!(state.value[3].to_bits(), 0x3c60_e0e0);
        let alpha = player.active[0].objects[0].cur_color[3];
        assert_eq!(eft_color_bytes([0., 0., 0., alpha])[3], 3);
    }

    #[test]
    fn eft_change_color_uses_the_native_reciprocal_for_velocity() {
        let mut player = color_task_player(true, false, f32::from_bits(0x408d_cd1c), 0.0, 0.0, 0.0);
        player.active[0].objects[0].cur_color = rgba_u8_to_f32([255, 255, 255, 247]);
        let effect = Rc::make_mut(&mut player.active[0].effect);
        let EftTaskKind::ChangeColor { end_rgba, .. } = &mut effect.tasks[0].kind else {
            unreachable!();
        };
        end_rgba[3] = 17;

        player.update(0.0);
        player.update(f32::from_bits(0x407a_ed2f));

        assert_task_color(&player, [255, 255, 255, 44]);
    }

    #[test]
    fn eft_color_accumulates_before_byte_rounding_and_wraps_unbounded_values() {
        let mut player = color_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
        player.active[0].objects[0].cur_color = [0.0; 4];
        player.update(0.0);
        for expected in [0, 0, 1] {
            player.update(1.0 / 1024.0);
            assert_task_color(&player, [expected, 0, expected, 0]);
        }

        let mut player = color_task_player(true, false, -1.0, 0.0, 0.0, 0.0);
        player.update(0.0);
        player.update(0.5);
        assert_task_color(&player, [255, 255, 255, 127]);
        assert!(player.active[0].task_clocks[0].finished_at.is_none());

        let mut player = color_task_player(true, false, -1e-38, 0.0, 0.0, 0.0);
        player.update(0.0);
        player.update(1.0);
        assert_task_color(&player, [255, 255, 255, 0]);

        let mut player = color_task_player(false, false, 0.0, 0.0, 0.0, 0.0);
        player.update(0.0);
        assert_task_color(&player, [255; 4]);
        player.update(0.0);
        assert_task_color(&player, [255, 0, 255, 0]);
    }

    #[test]
    fn eft_color_rollback_reuses_randomized_leg_duration_and_holds_both_endpoints() {
        let mut player = color_task_player(false, true, 1.0, 0.25, 0.5, 0.25);
        player.active[0].objects[0].cur_color = rgba_u8_to_f32([0, 128, 255, 255]);
        player.update(0.0);
        let duration = player.active[0].task_clocks[0].color.unwrap().duration;
        let seed = player.task_random_seed;
        assert!((duration - (0.75 + 0.5 * (41.0 / 32767.0))).abs() < 1e-6);
        player.update(duration * 0.5);
        assert_task_color(&player, [128, 64, 255, 128]);
        player.update(duration * 0.75);
        assert_task_color(&player, [255, 0, 255, 0]);
        assert_eq!(player.task_random_seed, seed);
        player.update(0.75);
        assert_task_color(&player, [255, 0, 255, 0]);
        player.update(duration * 0.5);
        assert_task_color(&player, [128, 64, 255, 128]);
        player.update(duration);
        assert_task_color(&player, [0, 128, 255, 255]);
        assert_ne!(player.task_random_seed, seed);
        let next_duration = player.active[0].task_clocks[0].color.unwrap().duration;
        player.update(0.25);
        assert_task_color(&player, [0, 128, 255, 255]);
        player.update(next_duration * 0.5);
        assert_task_color(&player, [128, 64, 255, 128]);
        assert!(player.active[0].task_clocks[0].finished_at.is_none());
    }

    fn assert_task_color(player: &EftCombatPlayer, expected: [u8; 4]) {
        for (i, expected) in expected.into_iter().enumerate() {
            let actual = player.active[0].objects[0].cur_color[i];
            assert!(
                (actual - expected as f32 / 255.0).abs() < 1e-6,
                "channel {i}: expected {expected}, got {}",
                actual * 255.0,
            );
        }
    }

    fn color_task_player(
        alpha_only: bool,
        rollback: bool,
        expect_time: f32,
        time_bias: f32,
        interval: f32,
        interval2: f32,
    ) -> EftCombatPlayer {
        let mut player = scale_task_player(false, false, expect_time, 0.0, 0.0, 0.0);
        Rc::make_mut(&mut player.active[0].effect).tasks[0].kind = EftTaskKind::ChangeColor {
            end_rgba: [255, 0, 255, 0],
            alpha_only,
            total: false,
            rollback,
            time_bias,
            interval,
            interval2,
        };
        player
    }

    #[test]
    fn eft_particle_color_total_updates_existing_particles_otherwise_freezes_their_ramp() {
        for total in [false, true] {
            for auto_alpha in [false, true] {
                let mut player = particle_color_task_player(total);
                let effect = Rc::make_mut(&mut player.active[0].effect);
                let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
                    unreachable!()
                };
                spec.alpha_auto_gradual = auto_alpha;
                player.update(0.25);
                player.update(0.25);
                let color = player.collect_sprites()[0].rgba;
                assert_eq!(
                    color.map(|v| (v * 255.0).round() as u8),
                    if total {
                        [51, 102, 153, if auto_alpha { 153 } else { 204 }]
                    } else {
                        [191, 0, 64, if auto_alpha { 191 } else { 255 }]
                    },
                );
                player.update(0.25);
                let expected = if total {
                    [
                        [102, 77, 179, if auto_alpha { 95 } else { 153 }],
                        [102, 77, 179, if auto_alpha { 114 } else { 153 }],
                        [102, 77, 179, if auto_alpha { 133 } else { 153 }],
                    ]
                } else {
                    [
                        [191, 0, 64, if auto_alpha { 159 } else { 255 }],
                        [223, 0, 32, if auto_alpha { 191 } else { 255 }],
                        [102, 77, 179, if auto_alpha { 133 } else { 153 }],
                    ]
                };
                let sprites = player.collect_sprites();
                assert_eq!(sprites.len(), 3);
                for (sprite, expected) in sprites.iter().zip(expected) {
                    assert_eq!(sprite.rgba.map(|v| (v * 255.0).round() as u8), expected);
                }

                restart_instance(&mut player.active[0]);
                Rc::make_mut(&mut player.active[0].effect).tasks[0].wait_time = 10.0;
                player.active[0].objects[0].visible = true;
                player.update(0.25);
                player.update(0.5);
                assert_eq!(
                    player.collect_sprites()[0]
                        .rgba
                        .map(|v| (v * 255.0).round() as u8),
                    [159, 0, 96, if auto_alpha { 159 } else { 255 }],
                );
            }
        }
    }

    #[test]
    fn eft_particle_alpha_matches_runtime_rounding_before_byte_conversion() {
        let mut player = particle_color_task_player(false);
        player.update(0.25);
        let particle = &mut player.active[0].objects[0].particles[0];
        for (age, life, alpha, expected) in [
            (0x3e8b63b0, 0x3f2104cf, 67, 38),
            (0x3fdb7590, 0x409c3659, 205, 133),
        ] {
            particle.age = f32::from_bits(age);
            particle.life = f32::from_bits(life);
            particle.cur_rgba = Some(rgba_u8_to_f32([25, 50, 75, alpha]));
            let bytes = |fade| particle_rgba(particle, fade).map(|v| (v * 255.0).round() as u8);
            assert_eq!(bytes(true), [25, 50, 75, expected]);
            assert_eq!(bytes(false), [25, 50, 75, alpha]);
        }
    }

    #[test]
    fn eft_particle_authored_constant_and_gradual_colors_have_independent_alpha_fade() {
        for gradual in [false, true] {
            for auto_alpha in [false, true] {
                let mut player = particle_color_task_player(false);
                let effect = Rc::make_mut(&mut player.active[0].effect);
                effect.tasks[0].wait_time = 10.0;
                let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
                    unreachable!()
                };
                spec.color_gradual = gradual;
                spec.alpha_auto_gradual = auto_alpha;
                player.update(0.25);
                player.update(0.5);
                let rgba = player.collect_sprites()[0].rgba;
                assert_eq!(
                    rgba.map(|v| (v * 255.0).round() as u8),
                    if gradual {
                        [159, 0, 96, if auto_alpha { 159 } else { 255 }]
                    } else {
                        [51, 102, 153, if auto_alpha { 127 } else { 204 }]
                    },
                );
            }
        }
    }

    fn particle_color_task_player(total: bool) -> EftCombatPlayer {
        let mut player = color_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        let effect = Rc::make_mut(&mut instance.effect);
        effect.tasks[0].wait_time = 0.5;
        if let EftTaskKind::ChangeColor { total: flag, .. } = &mut effect.tasks[0].kind {
            *flag = total;
        }
        let color = [51, 102, 153, 204];
        effect.objects[0].kind = EftObjectKind::Particle(EftParticle {
            color_rgba: color,
            color_gradual: true,
            start_color: [255, 0, 0, 255],
            end_color: [0, 0, 255, 255],
            emit_gap: 0.25,
            prt_life: 2.0,
            prt_emit: 1,
            max_prt: 16,
            ..Default::default()
        });
        instance.objects[0].sub_instance = None;
        instance.objects[0].visible = true;
        instance.objects[0].base_color = rgba_u8_to_f32(color);
        instance.objects[0].cur_color = rgba_u8_to_f32(color);
        player
    }

    fn keep_position_fixture_visible(instance: &mut ActiveEftInstance) {
        Rc::make_mut(&mut instance.effect).tasks.push(EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time: 0.0,
            expect_time: -1.0,
            kind: EftTaskKind::ShowObj,
        });
        instance.task_clocks.push(EftTaskClock::default());
    }

    #[test]
    fn eft_particle_position_moves_new_births_without_relocating_existing_particles() {
        let mut player = particle_color_task_player(false);
        let instance = &mut player.active[0];
        instance.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
        let object = &mut instance.objects[0];
        object.base_pos = Vec3::new(0.0, -20.0, 0.0);
        object.cur_pos = object.base_pos;
        let effect = Rc::make_mut(&mut instance.effect);
        let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
            unreachable!()
        };
        spec.prt_life = 30.0;
        effect.tasks[0] = EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time: 0.0,
            expect_time: 3.0,
            kind: EftTaskKind::Position {
                target: [0.0, 50.0, 0.0],
                end_velocity: Some([0.0; 3]),
                modifiers: Default::default(),
                rollback: false,
                time_bias: 0.0,
                interval: 0.0,
                interval2: 0.0,
                is_absolute_target: false,
            },
        };
        keep_position_fixture_visible(instance);
        // H_221's native emitter translations, including the overshooting update.
        let mut expected = Vec::new();
        for (dt, y) in [
            (0.0, -20.0),
            (1.0, f32::from_bits(0x41555554)),
            (1.0, f32::from_bits(0x41effffe)),
            (1.25, f32::from_bits(0x41c65550)),
            (0.5, f32::from_bits(0x41c65550)),
        ] {
            player.update(dt);
            expected.push(y);
            let sprites = player.collect_sprites();
            assert_eq!(sprites.len(), expected.len());
            for (sprite, y) in sprites.iter().zip(&expected) {
                assert_eq!(sprite.world_pos.y.to_bits(), y.to_bits());
            }
        }
    }

    #[test]
    #[ignore = "requires original H_XS028.eft; set PAL4_ASSET_ROOT"]
    fn particle_revolute_moves_new_births_without_relocating_existing_particles() {
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let data = std::fs::read(root.join("gamedata/effect/Effect/script/H_XS028.eft")).unwrap();
        let authored = EftFile::read(&data).unwrap().decode();
        let index = authored
            .objects
            .iter()
            .position(|o| o.label == "lzh")
            .unwrap();
        let EftObjectKind::Particle(spec) = &authored.objects[index].kind else {
            panic!("lzh must be a particle emitter");
        };
        let mut task = authored
            .tasks
            .iter()
            .find(|t| t.object_index == index && matches!(t.kind, EftTaskKind::Revolute { .. }))
            .unwrap()
            .clone();
        task.object_index = 0;
        let mut player = particle_color_task_player(false);
        let instance = &mut player.active[0];
        instance.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
        instance.age = task.wait_time;
        let object = &mut instance.objects[0];
        object.base_pos = vec3_from(spec.position);
        object.cur_pos = object.base_pos;
        object.cur_rot = vec3_from(spec.rotate);
        let effect = Rc::make_mut(&mut instance.effect);
        effect.tasks[0] = task;
        let EftObjectKind::Particle(emitter) = &mut effect.objects[0].kind else {
            unreachable!();
        };
        emitter.emit_gap = 0.02;
        keep_position_fixture_visible(instance);

        let expected = [60.0, 28.75, 0.0];
        for (i, dt) in [0.0, 0.03125, 0.03125].into_iter().enumerate() {
            player.update(dt);
            let sprites = player.collect_sprites();
            assert_eq!(sprites.len(), i + 1);
            for (sprite, z) in sprites.iter().zip(expected) {
                let pos = sprite.world_pos;
                assert_eq!([pos.x, pos.y, pos.z], [25.0, 40.0, z]);
            }
        }
    }

    #[test]
    fn eft_billboard_position_keeps_its_absolute_destination_until_reset() {
        use fileformats::pal4::eft::EftBillboard;

        let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        instance.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
        let object = &mut instance.objects[0];
        object.base_pos = Vec3::new(10.0, 20.0, 30.0);
        object.cur_pos = object.base_pos;
        object.sub_instance = None;
        object.visible = true;
        let effect = Rc::make_mut(&mut instance.effect);
        effect.objects[0].kind = EftObjectKind::Billboard(EftBillboard::default());
        effect.tasks[0].kind = EftTaskKind::Position {
            target: [-1.0, 5.0, 11.0],
            end_velocity: None,
            modifiers: Default::default(),
            rollback: false,
            time_bias: 0.0,
            interval: 0.0,
            interval2: 0.0,
            is_absolute_target: true,
        };
        keep_position_fixture_visible(instance);

        for (dt, expected) in [
            (0.0, [10.0, 20.0, 30.0]),
            (0.5, [4.5, 12.5, 20.5]),
            (0.75, [-1.0, 5.0, 11.0]),
            (0.25, [-1.0, 5.0, 11.0]),
        ] {
            player.update(dt);
            let pos = player.collect_sprites()[0].world_pos;
            assert_eq!([pos.x, pos.y, pos.z], expected);
        }
        restart_instance(&mut player.active[0]);
        player.update(0.0);
        let pos = player.collect_sprites()[0].world_pos;
        assert_eq!([pos.x, pos.y, pos.z], [10.0, 20.0, 30.0]);
    }

    #[test]
    #[ignore = "requires extracted original H_XS001.eft; set PAL4_ASSET_ROOT"]
    fn eft_clump_position_facing_publishes_the_shipped_ice_model_pitch() {
        use crate::openpal4::random::EftBiasRandom;
        use fileformats::pal4::eft::EftFile;

        let file = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/H_XS001.eft");
        let authored = EftFile::read(&std::fs::read(file).unwrap())
            .unwrap()
            .decode();
        let (def, mut task) = authored
            .tasks
            .into_iter()
            .find_map(|task| {
                let def = &authored.objects[task.object_index];
                match (&def.kind, &task.kind) {
                    (EftObjectKind::Clump(_), EftTaskKind::Position { modifiers, .. })
                        if modifiers.face_target =>
                    {
                        Some((def, task))
                    }
                    _ => None,
                }
            })
            .unwrap();
        let EftObjectKind::Clump(clump) = &def.kind else {
            unreachable!();
        };
        assert!(!clump.dummy);

        let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        instance.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
        instance.yaw_rad = 0.0;
        let object = &mut instance.objects[0];
        object.cur_pos = vec3_from(clump.position);
        object.cur_scale = vec3_from(clump.scale);
        object.sub_instance = None;
        let entity = CoreEntity::create("ice-clump-facing".into(), false);
        object.entity = Some(entity.clone());

        let effect = Rc::make_mut(&mut instance.effect);
        effect.objects[0] = def.clone();
        task.object_index = 0;
        effect.tasks = vec![task];
        sample_position_targets(
            &instance.effect,
            &mut instance.task_clocks,
            &EftBiasRandom::seeded(1),
        );
        keep_position_fixture_visible(instance);

        for (dt, expected) in [
            (0.0, [63.0, -56.0, 9.0]),
            (0.2, [-10.873108, 6.3243103, 5.569458]),
        ] {
            player.update(dt);
            let transform = entity.transform();
            let transform = transform.borrow();
            let pos = transform.position();
            assert_eq!([pos.x, pos.y, pos.z], expected);
            let matrix = transform.matrix();
            // Forward axis reconstructed from the native model Euler write.
            for (row, axis) in [-0.485939, -0.115560, -0.022568].into_iter().enumerate() {
                assert!((matrix[row][2] - axis).abs() < 0.001);
            }
        }
    }

    #[test]
    #[ignore = "requires extracted original H_B09_X02.2.eft; set PAL4_ASSET_ROOT"]
    fn eft_clump_position_chain_moves_the_scene_entity_from_its_last_destination() {
        use fileformats::pal4::eft::EftFile;

        let file = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/H_B09_X02.2.eft");
        let authored = EftFile::read(&std::fs::read(file).unwrap())
            .unwrap()
            .decode();
        let EftObjectKind::Clump(clump) = &authored.objects[0].kind else {
            panic!("expected the original moving clump");
        };
        assert!(!clump.dummy);

        let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        instance.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
        let object = &mut instance.objects[0];
        object.base_pos = vec3_from(clump.position);
        object.cur_pos = object.base_pos;
        object.sub_instance = None;
        object.visible = true;
        let entity = CoreEntity::create("moving-clump".into(), false);
        object.entity = Some(entity.clone());

        let effect = Rc::make_mut(&mut instance.effect);
        effect.objects[0] = authored.objects[0].clone();
        effect.tasks = authored
            .tasks
            .into_iter()
            .filter(|task| {
                task.object_index == 0 && matches!(task.kind, EftTaskKind::Position { .. })
            })
            .collect();
        assert_eq!(effect.tasks.len(), 3);
        instance.task_clocks = vec![EftTaskClock::default(); effect.tasks.len()];
        keep_position_fixture_visible(instance);

        for (dt, y) in [
            (2.0, 300.0),
            (0.1, 175.0),
            (0.15, 50.0),
            (0.0, 50.0),
            (0.01, 50.0),
            (0.05, 55.0),
            (0.075, 60.0),
            (0.01, 60.0),
            (0.05, 55.0),
            (0.075, 50.0),
            (0.25, 50.0),
        ] {
            player.update(dt);
            let pos = entity.transform().borrow().position();
            assert_eq!([pos.x, pos.y, pos.z], [0.0, y, 0.0]);
        }
        restart_instance(&mut player.active[0]);
        player.update(0.0);
        assert_eq!(entity.transform().borrow().position().y, 300.0);
    }

    fn capture_quad_mesh(entity: &ComRc<IEntity>, quads: usize) -> Rc<QuadMeshCapture> {
        capture_quad_meshes(entity, [quads]).pop().unwrap()
    }

    fn capture_quad_meshes(
        entity: &ComRc<IEntity>,
        quads: impl IntoIterator<Item = usize>,
    ) -> Vec<Rc<QuadMeshCapture>> {
        use radiance::rendering::{RenderObjectHandle, RenderingComponent};

        let mut rendering = RenderingComponent::new();
        let draws = quads
            .into_iter()
            .map(|quads| {
                let draw = Rc::new(QuadMeshCapture(RefCell::new(VertexBuffer::new(
                    VertexComponents::POSITION
                        | VertexComponents::DIFFUSE_ARGB
                        | VertexComponents::TEXCOORD,
                    quads * 4,
                ))));
                rendering.push_render_object(RenderObjectHandle::from_dyn(draw.clone()));
                draw
            })
            .collect();
        entity.set_rendering_component(Some(Rc::new(rendering)));
        draws
    }

    struct QuadMeshCapture(RefCell<VertexBuffer>);

    impl radiance::rendering::RenderObject for QuadMeshCapture {
        fn update_vertices(&self, update: &dyn Fn(std::cell::RefMut<VertexBuffer>)) {
            update(self.0.borrow_mut());
        }
    }

    #[test]
    fn eft_cylinder_color_cap_carries_through_tasks_mesh_and_reset() {
        let mut player = color_task_player(true, false, 0.5, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        let effect = Rc::make_mut(&mut instance.effect);
        let kind = EftObjectKind::Cylinder(EftCylinder {
            top_radius: 5.0,
            bottom_radius: 3.0,
            height: 20.0,
            angle: 360,
            sides: 4,
            color_rgba: [169, 185, 248, 255],
            ..Default::default()
        });
        let object = &mut instance.objects[0];
        object.base_color = eft_initial_color(&kind);
        object.cur_color = object.base_color;
        object.quad_capacity = 4;
        let entity = CoreEntity::create("cylinder-color".into(), false);
        let draw = capture_quad_mesh(&entity, object.quad_capacity);
        object.quad_entity = Some(entity.clone());
        effect.objects[0].kind = kind;

        let mut fade = effect.tasks[0].clone();
        fade.wait_time = 0.5;
        fade.expect_time = 1.0;
        let EftTaskKind::ChangeColor {
            end_rgba, total, ..
        } = &mut effect.tasks[0].kind
        else {
            unreachable!()
        };
        *end_rgba = [0, 0, 0, 255];
        *total = true;
        effect.tasks.push(fade);
        instance.task_clocks.resize(2, EftTaskClock::default());
        keep_position_fixture_visible(instance);

        for (dt, alpha) in [(0.0, 254), (0.5, 254), (0.5, 127), (0.496, 1), (0.005, 0)] {
            player.update(dt);
            assert_task_color(&player, [169, 185, 248, alpha]);
            assert!(entity.visible());
            let vertices = draw.0.borrow();
            let offset = vertices
                .layout()
                .get_offset(VertexComponents::DIFFUSE_ARGB)
                .unwrap();
            for vertex in vertices
                .data()
                .chunks_exact(vertices.data().len() / vertices.count())
            {
                assert_eq!(&vertex[offset..offset + 4], &[248, 185, 169, alpha]);
            }
        }
        restart_instance(&mut player.active[0]);
        assert_task_color(&player, [169, 185, 248, 254]);
    }

    #[test]
    fn eft_billboard_and_sequence_color_cap_reaches_tasks_mesh_and_reset() {
        let rgba = [20, 40, 80, 255];
        for kind in [
            EftObjectKind::Billboard(EftBillboard {
                color_rgba: rgba,
                width: 8.0,
                height: 6.0,
                ..Default::default()
            }),
            EftObjectKind::SequenceAnim(EftSequenceAnim {
                color_rgba: rgba,
                sub_tex_width: 8.0,
                sub_tex_height: 6.0,
                fps: 8,
                ..Default::default()
            }),
        ] {
            let mut player = color_task_player(true, false, 0.5, 0.0, 0.0, 0.0);
            let instance = &mut player.active[0];
            let object = &mut instance.objects[0];
            object.base_color = eft_initial_color(&kind);
            object.cur_color = object.base_color;
            object.sequence = EftSequencePlayback::from_atlas((16, 12), [8.0, 6.0]);
            object.quad_capacity = 1;
            let entity = CoreEntity::create("quad-color".into(), false);
            let draw = capture_quad_mesh(&entity, 1);
            object.quad_entity = Some(entity.clone());
            let effect = Rc::make_mut(&mut instance.effect);
            effect.objects[0].kind = kind;

            let mut fade = effect.tasks[0].clone();
            fade.wait_time = 0.5;
            fade.expect_time = 1.0;
            let EftTaskKind::ChangeColor { end_rgba, .. } = &mut effect.tasks[0].kind else {
                unreachable!()
            };
            *end_rgba = [0, 0, 0, 255];
            effect.tasks.push(fade);
            instance.task_clocks.resize(2, EftTaskClock::default());
            keep_position_fixture_visible(instance);

            for (dt, alpha) in [(0.0, 254), (0.5, 254), (0.5, 127)] {
                player.update(dt);
                assert_task_color(&player, [20, 40, 80, alpha]);
                assert!(entity.visible());
                let vertices = draw.0.borrow();
                let offset = vertices
                    .layout()
                    .get_offset(VertexComponents::DIFFUSE_ARGB)
                    .unwrap();
                assert_eq!(&vertices.data()[offset..offset + 4], &[80, 40, 20, alpha]);
            }
            restart_instance(&mut player.active[0]);
            assert_task_color(&player, [20, 40, 80, 254]);
        }
    }

    #[test]
    fn eft_strip_color_caps_initial_and_task_alpha_for_both_creators() {
        for cylinder_creator in [true, false] {
            let mut player = color_task_player(true, false, 0.5, 0.0, 0.0, 0.0);
            let instance = &mut player.active[0];
            let effect = Rc::make_mut(&mut instance.effect);
            effect.objects[0].kind = EftObjectKind::Strip(EftStrip {
                color_rgba: [20, 40, 80, 255],
                straight_creator: !cylinder_creator,
                cylinder_creator,
                ..Default::default()
            });
            let initial = eft_initial_color(&effect.objects[0].kind);
            instance.objects[0].base_color = initial;
            instance.objects[0].cur_color = initial;

            let mut fade = effect.tasks[0].clone();
            fade.wait_time = 0.5;
            fade.expect_time = 1.0;
            let EftTaskKind::ChangeColor { end_rgba, .. } = &mut effect.tasks[0].kind else {
                unreachable!()
            };
            *end_rgba = [0, 0, 0, 255];
            effect.tasks.push(fade);
            instance.task_clocks.resize(2, EftTaskClock::default());

            for (dt, alpha) in [(0.0, 254), (0.5, 254), (0.5, 127)] {
                player.update(dt);
                assert_task_color(&player, [20, 40, 80, alpha]);
            }
            restart_instance(&mut player.active[0]);
            assert_task_color(&player, [20, 40, 80, 254]);
        }
    }

    #[test]
    #[ignore = "requires extracted original EFT and DDS assets; set PAL4_ASSET_ROOT"]
    fn eft_shipped_item_cast_strips_keep_capped_alpha_on_reacquisition() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        fn assert_strip_colors(instance: &ActiveEftInstance) -> usize {
            let mut count = 0;
            for (def, state) in instance.effect.objects.iter().zip(&instance.objects) {
                if matches!(&def.kind, EftObjectKind::Strip(s) if s.color_rgba[3] == 255)
                    && state.quad_entity.is_some()
                {
                    assert_eq!((state.cur_color[3] * 255.0).round(), 254.0);
                    count += 1;
                }
                if let Some(child) = state.sub_instance.as_deref() {
                    count += assert_strip_colors(child);
                }
            }
            count
        }

        let directory = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&directory)),
        );
        let scene = CoreScene::create();
        let origin = Vec3::new_zeros();
        let mut player = EftCombatPlayer::new();
        let start = |player: &mut EftCombatPlayer, tag| {
            assert!(
                player.play_owner_managed_tagged(tag, "EFF15", origin, origin, &scene, &loader)
            );
            assert!(assert_strip_colors(&player.active[0]) > 0);
        };
        start(&mut player, "cast");
        player.release_group();
        let cache = &loader.released_effect_roots;
        let released = cache.borrow_mut().take_root("EFF15").unwrap();
        cache.borrow_mut().release_root("EFF15".into(), released);
        start(&mut player, "replay");
        assert!(cache.borrow_mut().take_root("EFF15").is_none());
    }

    #[test]
    fn eft_nested_cylinder_transforms_local_vertices_with_the_live_frame() {
        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0].objects[0];
        parent.cur_rot = Vec3::new(90.0, 0.0, 0.0);
        parent.cur_scale = Vec3::new(2.0, 3.0, 4.0);
        let child = parent.sub_instance.as_deref_mut().unwrap();
        Rc::make_mut(&mut child.effect).objects[0].kind = EftObjectKind::Cylinder(EftCylinder {
            bottom_radius: 3.0,
            top_radius: 2.0,
            height: 5.0,
            sides: 4,
            angle: 180,
            ..Default::default()
        });
        let mesh = &mut child.objects[0];
        mesh.base_rot = Vec3::new(90.0, 0.0, 90.0);
        mesh.base_scale = Vec3::new(1.0, 2.0, 0.5);
        mesh.quad_capacity = 4;
        let entity = CoreEntity::create("nested-cylinder".into(), false);
        let draw = capture_quad_mesh(&entity, mesh.quad_capacity);
        mesh.quad_entity = Some(entity.clone());

        player.update(0.0);
        assert!(entity.visible());
        let vertices = draw.0.borrow();
        for (index, expected) in [
            (0, [15.0, -40.0, 36.0]),
            (1, [15.0, 0.0, 39.0]),
            (7, [18.0, 0.0, 30.0]),
            (15, [15.0, 0.0, 21.0]),
        ] {
            let vertex = vertices.position(index).unwrap();
            for (actual, expected) in [vertex.x, vertex.y, vertex.z].into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() < 0.00001,
                    "{actual} vs {expected}"
                );
            }
        }
    }

    #[test]
    fn eft_nested_quads_clip_source_and_afterimage_at_their_own_origins() {
        for (kind, quads) in [
            (
                EftObjectKind::Cylinder(EftCylinder {
                    bottom_radius: 3.0,
                    top_radius: 2.0,
                    height: 5.0,
                    sides: 4,
                    angle: 180,
                    ..Default::default()
                }),
                4,
            ),
            (
                EftObjectKind::Billboard(EftBillboard {
                    width: 12.0,
                    height: 4.0,
                    ..Default::default()
                }),
                1,
            ),
            (
                EftObjectKind::Strip(EftStrip {
                    width: 12.0,
                    height: 4.0,
                    straight_creator: true,
                    ..Default::default()
                }),
                1,
            ),
        ] {
            let mut player = nested_sub_effect_player();
            let root = &mut player.active[0];
            let child = root.objects[0].sub_instance.as_deref_mut().unwrap();
            Rc::make_mut(&mut child.effect).objects[0].kind = kind;
            let mesh = &mut child.objects[0];
            mesh.cur_pos = Vec3::new_zeros();
            mesh.base_pos = mesh.cur_pos;
            mesh.quad_capacity = quads;
            let entity = CoreEntity::create("clipped-quad".into(), false);
            let draws = capture_quad_meshes(&entity, [quads; 2]);
            mesh.quad_entity = Some(entity.clone());
            player.update(0.0);

            let first_x = |index: usize| draws[index].0.borrow().position(0).unwrap().x;
            for (clip, source_x, copy_y, eye_x, expected) in [
                (1.0, 1201.0, 0.0, 0.0, [false, true]),
                (1.0, 1200.0, 1.0, 0.0, [true, false]),
                (1.0, 1201.0, 1.0, 0.0, [false, false]),
                (1.0, 1201.0, 1.0, 1.0, [true, true]),
                (0.0, 1201.0, 1.0, 0.0, [true, true]),
            ] {
                let root = &mut player.active[0];
                root.anchor_pos.x = source_x - 5.0;
                let child = root.objects[0].sub_instance.as_deref_mut().unwrap();
                Rc::make_mut(&mut child.effect).distance_clip = clip;
                let mut frame = Transform::new();
                frame.translate(&Vec3::new(1200.0, copy_y, 0.0));
                child.objects[0].rump.samples = vec![EftRumpSample {
                    frame: frame.matrix().clone(),
                    slot: 0,
                    age: 0.0,
                    source_argb: u32::MAX,
                    argb: u32::MAX,
                }];
                player.update(0.0);
                let xs = [first_x(0), first_x(1)];
                assert!(xs.into_iter().all(|x| x.abs() > 1000.0));
                player.prepare_effect_draws(Vec3::new(eye_x, 0.0, 0.0));
                assert_eq!(
                    entity.visible(),
                    expected.into_iter().any(|visible| visible)
                );
                assert_eq!(
                    [first_x(0), first_x(1)],
                    std::array::from_fn(|i| if expected[i] { xs[i] } else { 0.0 })
                );
            }
        }
    }

    fn mesh_tint(entity: &ComRc<IEntity>) -> Option<[u8; 4]> {
        use radiance::{comdef::IStaticMeshComponent, components::mesh::StaticMeshComponent};
        entity
            .get_component(IStaticMeshComponent::uuid())
            .and_then(|c| c.query_interface::<IStaticMeshComponent>())
            .and_then(|c| c.inner::<StaticMeshComponent>().color_override())
            .or_else(|| entity.children().iter().find_map(mesh_tint))
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn named_effect_cache_retries_failures_and_reuses_decoded_scripts() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use mini_fs::{Entries, RamFile, RamFs, Store};
        use radiance::scene::CoreScene;

        #[derive(Clone, Copy)]
        enum ScriptState {
            Missing,
            Malformed,
            WrongRoot,
            MissingObjectDefinitions,
            Valid,
        }

        struct GatedEftStore {
            state: Rc<Cell<ScriptState>>,
            malformed: RamFs,
            wrong_root: RamFs,
            missing_object_definitions: RamFs,
            valid: RamFs,
        }

        impl Store for GatedEftStore {
            type File = RamFile;

            fn open_path(&self, path: &Path) -> std::io::Result<Self::File> {
                match self.state.get() {
                    ScriptState::Missing => Err(std::io::ErrorKind::NotFound.into()),
                    ScriptState::Malformed => self.malformed.open_path(path),
                    ScriptState::WrongRoot => self.wrong_root.open_path(path),
                    ScriptState::MissingObjectDefinitions => {
                        self.missing_object_definitions.open_path(path)
                    }
                    ScriptState::Valid => self.valid.open_path(path),
                }
            }

            fn entries_path(&self, path: &Path) -> std::io::Result<Entries<'_>> {
                self.valid.entries_path(path)
            }
        }

        let script = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/TX2.eft");
        let mut bytes = std::fs::read(script).unwrap();
        assert_eq!(&bytes[12..18], b"Effect");
        let mut wrong_bytes = bytes.clone();
        wrong_bytes[12..18].copy_from_slice(b"Object");
        let mut wrong_root = RamFs::new();
        wrong_root.touch("TX2.eft", wrong_bytes);
        wrong_root.touch("tx2.eft", bytes.clone());
        let mut missing_definitions = bytes.clone();
        let offset = bytes
            .windows(b"OxnList".len())
            .position(|window| window == b"OxnList")
            .unwrap();
        missing_definitions[offset] = b'o';
        let mut missing_object_definitions = RamFs::new();
        missing_object_definitions.touch("TX2.eft", missing_definitions);
        bytes[12..18].copy_from_slice(b"eFfEcT");
        let mut valid = RamFs::new();
        valid.touch("TX2.eft", bytes.clone());
        let mut malformed = RamFs::new();
        malformed.touch("TX2.eft", vec![0]);
        malformed.touch("tx2.eft", bytes);
        let state = Rc::new(Cell::new(ScriptState::Missing));
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/effect/Effect/script",
            GatedEftStore {
                state: state.clone(),
                malformed,
                wrong_root,
                missing_object_definitions,
                valid,
            },
        ));
        let scene = CoreScene::create();
        let origin = Vec3::new_zeros();
        let mut player = EftCombatPlayer::new();
        for unavailable in [
            ScriptState::Missing,
            ScriptState::Malformed,
            ScriptState::WrongRoot,
            ScriptState::MissingObjectDefinitions,
        ] {
            state.set(unavailable);
            assert!(!player.play_non_blocking("TX2", origin, origin, &scene, &loader));
            assert_eq!(player.active_count(), 0);
        }
        state.set(ScriptState::Valid);
        assert!(player.play_non_blocking("TX2", origin, origin, &scene, &loader));
        assert_eq!(player.active_count(), 1);
        state.set(ScriptState::Missing);
        assert!(player.play_non_blocking("TX2", origin, origin, &scene, &loader));
        assert_eq!(player.active_count(), 2);
        let next_battle = CoreScene::create();
        let mut next_player = EftCombatPlayer::new();
        assert!(next_player.play_non_blocking("TX2", origin, origin, &next_battle, &loader));
        assert_eq!(next_player.active_count(), 1);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn named_effect_rejects_incomplete_authored_work() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use mini_fs::{MiniFs, RamFs};
        use radiance::{comdef::ISceneExt, scene::CoreScene};

        let script = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/TX2.eft");
        let bytes = std::fs::read(script).unwrap();
        let mut files = RamFs::new();
        for (script, marker) in [
            ("no_objects.eft", b"ObjectList".as_slice()),
            ("no_tasks.eft", b"TaskList".as_slice()),
            ("no_task_params.eft", b"TaskParamList".as_slice()),
            ("no_task_class.eft", b"Attr_Class_Name".as_slice()),
        ] {
            let mut modified = bytes.clone();
            let offset = modified
                .windows(marker.len())
                .position(|name| name == marker)
                .unwrap();
            modified[offset] = modified[offset].to_ascii_lowercase();
            files.touch(script, modified);
        }
        for (script, list) in [
            ("unknown_task_class.eft", b"TaskParamList".as_slice()),
            ("unknown_object_class.eft", b"OxnList".as_slice()),
        ] {
            let mut modified = bytes.clone();
            let list_offset = bytes
                .windows(list.len())
                .position(|name| name == list)
                .unwrap();
            let key = b"Attr_Class_Name";
            let key_offset = bytes[list_offset..]
                .windows(key.len())
                .position(|name| name == key)
                .unwrap();
            modified[list_offset + key_offset + key.len() + 4] = b'?';
            files.touch(script, modified);
        }
        let loader =
            eft_fixture_loader(MiniFs::new(false).mount("/gamedata/effect/Effect/script", files));
        let scene = CoreScene::create();
        let origin = Vec3::new_zeros();
        let mut player = EftCombatPlayer::new();
        for name in [
            "no_objects",
            "no_tasks",
            "no_task_params",
            "no_task_class",
            "unknown_task_class",
            "unknown_object_class",
        ] {
            assert!(
                !player.play_non_blocking(name, origin, origin, &scene, &loader),
                "{name}"
            );
            assert_eq!(player.active_count(), 0);
            assert!(scene.root_entities().is_empty());
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn named_effect_lookup_preserves_subpaths_suffixes_and_cache_separators() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let scripts = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script");
        let mut files = mini_fs::RamFs::new();
        files.touch("FX.eft", std::fs::read(scripts.join("TX2.eft")).unwrap());
        files.touch(
            "variant/FX.eft",
            std::fs::read(scripts.join("H_193.eft")).unwrap(),
        );
        files.touch(
            "FX.eft.eft",
            std::fs::read(scripts.join("TX1.eft")).unwrap(),
        );
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false).mount("/gamedata/effect/Effect/script", files),
        );
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let origin = Vec3::new_zeros();
        let play = |player: &mut EftCombatPlayer, name| {
            player.play_non_blocking(name, origin, origin, &scene, &loader)
        };
        assert!(play(&mut player, "FX"));
        assert!(!play(&mut player, r"missing\FX"));
        assert!(!play(&mut player, " FX"));
        assert!(play(&mut player, r"variant\FX"));
        assert!(play(&mut player, "variant/FX"));
        assert!(play(&mut player, r"VARIANT\FX"));
        assert!(play(&mut player, "FX.eft"));
        let [base, variant, slash, upper, suffixed] = player.active.as_slice() else {
            panic!("expected five roots");
        };
        assert_ne!(base.effect.tasks.len(), variant.effect.tasks.len());
        assert_ne!(base.effect.tasks.len(), suffixed.effect.tasks.len());
        assert_eq!(variant.effect.tasks.len(), slash.effect.tasks.len());
        assert!(!Rc::ptr_eq(&variant.effect, &slash.effect));
        assert!(Rc::ptr_eq(&variant.effect, &upper.effect));
        player.release_group();
        let mut roots = loader.released_effect_roots.borrow_mut();
        assert!(roots.take_root(r"VARIANT\FX").is_some());
        assert!(roots.take_root(r"VARIANT\FX").is_some());
        assert!(roots.take_root(r"VARIANT\FX").is_none());
        assert!(roots.take_root("VARIANT/FX").is_some());
    }

    #[test]
    #[ignore = "requires original H_XS028.eft and tukuai.dff; set PAL4_ASSET_ROOT"]
    fn eft_shipped_clump_revolute_composes_with_rotate() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
        );
        let original = loader.load_effect_script("H_XS028").unwrap();
        let scene = CoreScene::create();
        let zero = Vec3::new(0.0, 0.0, 0.0);
        for label in ["rq", "rq2"] {
            let group = original
                .objects
                .iter()
                .find(|object| object.label == label)
                .unwrap();
            let EftObjectKind::SubEffect(group) = &group.kind else {
                panic!("{label} must be a child group");
            };
            let group = group.effect.as_deref().unwrap();
            let index = group
                .objects
                .iter()
                .position(|object| object.label == "mx4")
                .unwrap();
            let effect = Rc::new(EftEffect {
                objects: vec![group.objects[index].clone()],
                tasks: group
                    .tasks
                    .iter()
                    .filter(|task| task.object_index == index)
                    .cloned()
                    .map(|task| EftTask {
                        object_index: 0,
                        ..task
                    })
                    .collect(),
                ..Default::default()
            });
            let mut player = EftCombatPlayer::new();
            let instance = player
                .build_instance(
                    None,
                    effect,
                    zero,
                    zero,
                    0.0,
                    Vec3::new(1.0, 1.0, 1.0),
                    false,
                    false,
                    &scene,
                    &loader,
                    0,
                    false,
                )
                .unwrap();
            let entity = instance.objects[0].entity.as_ref().unwrap().clone();
            player.active.push(instance);
            for (dt, height, yaw) in [
                (0.0, -26.6, 0.0),
                (0.05, -11.6, 15.0),
                (0.05, 0.0, 30.0),
                (0.05, 0.0, 45.0),
            ] {
                player.update(dt);
                let object = &player.active[0].objects[0];
                assert!(entity.visible());
                assert!((object.cur_rot.y - yaw).abs() < 1e-5, "{label}");
                let matrix = *entity.transform().borrow().matrix();
                assert!((matrix[1][3] - height).abs() < 1e-5, "{label}");
                assert_eq!(matrix[2][3], 80.0, "{label}");
            }
        }
    }

    #[test]
    fn eft_clump_model_matrix_matches_native_scale_and_rotation_order() {
        let position = Vec3::new(10.0, 20.0, 30.0);
        for (rotation, scale, expected) in [
            (
                Vec3::new(37.0, 291.0, 133.0),
                Vec3::new(0.9, 0.4, 0.2),
                [
                    0xbe613eab, 0x3e718ba4, 0x3f5718d1, 0xbda495ba, 0xbec3b398, 0x3db0ad83,
                    0x3e424798, 0xbcdcf1b0, 0x3d6a7598,
                ],
            ),
            (
                Vec3::new(90.0, 180.0, 270.0),
                Vec3::new(1.0, 1.0, 1.0),
                [
                    0, 0x3f800000, 0x33bbbd2e, 0, 0x33bbbd2e, 0xbf800000, 0xbf800000, 0, 0,
                ],
            ),
        ] {
            let matrix = clump_model_matrix(position, rotation, scale);
            for column in 0..3 {
                for row in 0..3 {
                    let value = matrix[row][column];
                    assert_eq!(
                        if value == 0.0 { 0 } else { value.to_bits() },
                        expected[column * 3 + row],
                    );
                }
            }
            assert_eq!(
                [matrix[0][3], matrix[1][3], matrix[2][3]],
                [10.0, 20.0, 30.0]
            );
        }
    }

    #[test]
    #[ignore = "requires original HY/deng/deng.dff; set PAL4_ASSET_ROOT"]
    fn eft_shipped_clump_submits_triangles_in_native_bin_mesh_order() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
        );
        let clump = loader.load_effect_clump_rel(r"HY\deng\deng").unwrap();
        let atomic_frame = clump.children()[0].children()[0].children()[0].clone();
        let component = atomic_frame
            .get_component(IStaticMeshComponent::uuid())
            .unwrap();
        let geometries = component.inner::<StaticMeshComponent>().get_geometries();
        let [geometry] = &*geometries else {
            panic!("The first lantern atomic must have one material");
        };
        assert_eq!(geometry.indices.len(), 66 * 3);
        assert_eq!(
            &geometry.indices[..12],
            &[23, 7, 31, 15, 31, 7, 20, 30, 47, 50, 47, 30]
        );
    }

    #[test]
    #[ignore = "requires original H_070.eft and hd.dff; set PAL4_ASSET_ROOT"]
    fn eft_shipped_clump_replaces_the_streamed_model_root() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
        );
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let origin = Vec3::new(10.0, 20.0, 30.0);
        assert!(player.play_owner_managed_tagged("root", "H_070", origin, origin, &scene, &loader));
        player.update(0.0);
        let instance = &player.active[0];
        let index = instance.effect.objects.iter().position(|object| {
            matches!(&object.kind, EftObjectKind::Clump(clump) if clump.file_name.eq_ignore_ascii_case(r"HY\hd\hd"))
        }).unwrap();
        let clump = instance.objects[index].entity.as_ref().unwrap();
        let root_frame = &clump.children()[0];
        assert_eq!(
            root_frame.world_transform().matrix().floats(),
            clump.world_transform().matrix().floats()
        );

        let ordinary = loader.load_effect_clump("hd").unwrap();
        let ordinary_root = &ordinary.children()[0];
        assert_eq!(ordinary_root.transform().borrow().matrix()[1][2], 1.0);
        assert_eq!(ordinary_root.transform().borrow().matrix()[1][3], 2.4263916);
        assert_eq!(
            root_frame.children()[0]
                .transform()
                .borrow()
                .matrix()
                .floats(),
            ordinary_root.children()[0]
                .transform()
                .borrow()
                .matrix()
                .floats()
        );
    }

    #[test]
    #[ignore = "requires original H_070.eft, H_TM06.2.eft and hd.dff; set PAL4_ASSET_ROOT"]
    fn eft_deferred_clump_writes_resync_siblings_in_attachment_order() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use fileformats::pal4::eft::EftSubEffect;

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
        );
        let original = loader.load_effect_script("H_070").unwrap();
        let (index, object) = original.objects.iter().enumerate().find(|(_, object)| {
            matches!(&object.kind, EftObjectKind::Clump(clump) if clump.file_name.eq_ignore_ascii_case(r"HY\hd\hd"))
        }).unwrap();
        let EftObjectKind::Clump(clump) = &object.kind else {
            unreachable!();
        };
        let show = original
            .tasks
            .iter()
            .find(|task| task.object_index == index && matches!(task.kind, EftTaskKind::ShowObj))
            .unwrap();
        let effect = Rc::new(EftEffect {
            objects: vec![object.clone(), object.clone()],
            tasks: [1, 0, 1]
                .into_iter()
                .map(|object_index| EftTask {
                    object_index,
                    wait_mode: 3,
                    ..show.clone()
                })
                .collect(),
            ..Default::default()
        });
        let scene = CoreScene::create();
        let core = scene.inner::<CoreScene>();
        let zero = Vec3::new_zeros();
        let build = |player: &mut EftCombatPlayer, effect| {
            player
                .build_instance(
                    None,
                    effect,
                    zero,
                    zero,
                    0.0,
                    Vec3::new(1.0, 1.0, 1.0),
                    false,
                    false,
                    &scene,
                    &loader,
                    0,
                    false,
                )
                .unwrap()
        };
        let mut player = EftCombatPlayer::new();
        let instance = build(&mut player, effect);
        fn first_atomic(entity: &ComRc<IEntity>) -> Option<(u64, u32, u32)> {
            entity
                .inner::<CoreEntity>()
                .deferred_atomic_sync_key()
                .or_else(|| entity.children().iter().find_map(first_atomic))
        }
        let [a, b] = [0, 1].map(|i| instance.objects[i].entity.clone().unwrap());
        let serials =
            || [&a, &b].map(|entity| entity.inner::<CoreEntity>().deferred_frame_sync_serial());
        player.active.push(instance);

        player.update(0.);
        assert!(a.visible() && b.visible());
        assert_eq!(serials(), [None, None]);
        core.sync_deferred_frames();
        assert_eq!(serials(), [Some(1), Some(1)]);
        assert_eq!(first_atomic(&a), Some((1, 1, 16)));
        assert_eq!(first_atomic(&b), Some((1, 0, 16)));

        player.update(0.);
        core.sync_deferred_frames();
        assert_eq!(serials(), [Some(1), Some(1)]);

        mark_clump_frame(Some(&a));
        core.sync_deferred_frames();
        assert_eq!(first_atomic(&a), Some((2, 1, 16)));
        assert_eq!(first_atomic(&b), Some((2, 0, 16)));

        restart_instance(&mut player.active[0]);
        assert!(!a.visible() && !b.visible());
        core.sync_deferred_frames();
        assert_eq!(serials(), [Some(3), Some(3)]);

        let retired = player.active.pop().unwrap();
        player.release_instance(retired);
        let show = EftTask {
            object_index: 0,
            wait_mode: 3,
            ..show.clone()
        };
        let child = EftEffect {
            objects: vec![object.clone()],
            tasks: vec![EftTask {
                expect_time: -1.,
                ..show.clone()
            }],
            ..Default::default()
        };
        let procedural_effect = loader.load_effect_script("H_TM06.2").unwrap();
        let cylinder = procedural_effect
            .objects
            .iter()
            .find(|obj| matches!(obj.kind, EftObjectKind::Cylinder(_)))
            .unwrap();
        let EftObjectKind::Cylinder(cylinder_spec) = &cylinder.kind else {
            unreachable!()
        };
        let particle = procedural_effect
            .objects
            .iter()
            .find(|obj| matches!(obj.kind, EftObjectKind::Particle(_)))
            .unwrap();
        let EftObjectKind::Particle(particle_spec) = &particle.kind else {
            unreachable!()
        };
        let mut wrapper = object.clone();
        wrapper.kind = EftObjectKind::SubEffect(EftSubEffect {
            scale: [1.0; 3],
            effect: Some(Box::new(child)),
            ..Default::default()
        });
        let nested = Rc::new(EftEffect {
            objects: vec![wrapper, object.clone(), cylinder.clone(), particle.clone()],
            tasks: vec![
                EftTask {
                    kind: EftTaskKind::PlayEffect { looping: true },
                    ..show.clone()
                },
                EftTask {
                    expect_time: 0.25,
                    kind: EftTaskKind::Position {
                        target: [0.; 3],
                        end_velocity: None,
                        modifiers: Default::default(),
                        rollback: false,
                        time_bias: 0.,
                        interval: 0.,
                        interval2: 0.,
                        is_absolute_target: true,
                    },
                    ..show.clone()
                },
                EftTask {
                    object_index: 2,
                    wait_mode: 2,
                    wait_time: 0.5,
                    expect_time: 0.25,
                    kind: EftTaskKind::Scale {
                        scale: cylinder_spec.scale,
                        rollback: false,
                        time_bias: 0.,
                        interval: 0.,
                        interval2: 0.,
                        is_absolute_target: true,
                    },
                },
                EftTask {
                    object_index: 3,
                    wait_mode: 2,
                    wait_time: 1.,
                    expect_time: 0.25,
                    kind: EftTaskKind::Scale {
                        scale: particle_spec.scale,
                        rollback: false,
                        time_bias: 0.,
                        interval: 0.,
                        interval2: 0.,
                        is_absolute_target: true,
                    },
                },
                EftTask {
                    object_index: 1,
                    ..show.clone()
                },
                EftTask {
                    object_index: 1,
                    wait_mode: 2,
                    wait_time: 1.5,
                    expect_time: 1.,
                    kind: EftTaskKind::Track {
                        points: vec![
                            clump.position,
                            [clump.position[0] + 1., clump.position[1], clump.position[2]],
                        ],
                        track_time: 1.,
                        looping: false,
                        result_relative: false,
                        track_type: 1,
                        autoface: false,
                        sampled: false,
                        sampled_points: None,
                        min_time: 0.,
                    },
                },
            ],
            ..Default::default()
        });
        let instance = build(&mut player, nested);
        let a = instance.objects[0].sub_instance.as_ref().unwrap().objects[0]
            .entity
            .clone()
            .unwrap();
        let b = instance.objects[1].entity.clone().unwrap();
        player.active.push(instance);
        player.update(0.);
        assert!(a.visible() && b.visible());
        core.sync_deferred_frames();
        assert_eq!(first_atomic(&a), Some((4, 1, 16)));
        assert_eq!(first_atomic(&b), Some((4, 0, 16)));
        mark_clump_frame(Some(&a));
        core.sync_deferred_frames();
        assert_eq!(first_atomic(&a), Some((5, 1, 16)));
        assert_eq!(first_atomic(&b), Some((5, 0, 16)));
        let frame = *a.transform().borrow().matrix().floats();
        player.update(0.25);
        core.sync_deferred_frames();
        assert_eq!(*a.transform().borrow().matrix().floats(), frame);
        assert_eq!(first_atomic(&a), Some((6, 1, 16)));
        assert_eq!(first_atomic(&b), Some((6, 0, 16)));
        player.update(0.25);
        core.sync_deferred_frames();
        assert_eq!(first_atomic(&a), Some((6, 1, 16)));
        player.update(0.25);
        core.sync_deferred_frames();
        assert_eq!(*a.transform().borrow().matrix().floats(), frame);
        assert_eq!(first_atomic(&a), Some((7, 1, 16)));
        assert_eq!(first_atomic(&b), Some((7, 0, 16)));
        player.update(0.25);
        core.sync_deferred_frames();
        assert_eq!(first_atomic(&a), Some((7, 1, 16)));
        player.update(0.25);
        core.sync_deferred_frames();
        assert_eq!(*a.transform().borrow().matrix().floats(), frame);
        assert_eq!(first_atomic(&a), Some((8, 1, 16)));
        assert_eq!(first_atomic(&b), Some((8, 0, 16)));

        let tracked_frame = *b.transform().borrow().matrix().floats();
        player.update(0.25);
        core.sync_deferred_frames();
        assert_eq!(*b.transform().borrow().matrix().floats(), tracked_frame);
        assert_eq!(first_atomic(&a), Some((9, 1, 16)));
        assert_eq!(first_atomic(&b), Some((9, 0, 16)));

        let retired = player.active.pop().unwrap();
        player.release_instance(retired);
        let wrapper = EftObject {
            label: "loop".into(),
            kind: EftObjectKind::SubEffect(EftSubEffect {
                scale: [1.; 3],
                effect: Some(Box::new(EftEffect {
                    objects: vec![particle.clone()],
                    tasks: vec![EftTask {
                        expect_time: 0.,
                        ..show.clone()
                    }],
                    ..Default::default()
                })),
                ..Default::default()
            }),
        };
        let replay = Rc::new(EftEffect {
            objects: vec![wrapper, object.clone()],
            tasks: vec![
                EftTask {
                    kind: EftTaskKind::PlayEffect { looping: true },
                    ..show.clone()
                },
                EftTask {
                    object_index: 1,
                    expect_time: -1.,
                    ..show
                },
            ],
            ..Default::default()
        });
        let mut instance = build(&mut player, replay);
        instance.tag = Some("replay".into());
        let b = instance.objects[1].entity.clone().unwrap();
        player.active.push(instance);
        player.update(0.);
        core.sync_deferred_frames();
        let initial_sync = first_atomic(&b).unwrap();
        player.update(0.125); // Finish the child task.
        player.update(0.125); // Tear down the group without touching the sibling.
        core.sync_deferred_frames();
        assert_eq!(first_atomic(&b), Some(initial_sync));
        player.update(0.125); // Reattach the re-prepared child, which has no Clump.
        core.sync_deferred_frames();
        assert_eq!(first_atomic(&b), Some((initial_sync.0 + 1, 0, 16)));

        let frame = *b.transform().borrow().matrix().floats();
        player.update_tag_anchor("replay", zero);
        core.sync_deferred_frames();
        assert_eq!(first_atomic(&b), Some((initial_sync.0 + 2, 0, 16)));
        assert_eq!(*b.transform().borrow().matrix().floats(), frame);

        let owner = CoreEntity::create("fixed-position-gob".into(), false);
        player.active[0].root_orientation = Some(EftRootOrientation::BoundPosition(owner));
        player.update(0.125);
        core.sync_deferred_frames();
        assert_eq!(first_atomic(&b), Some((initial_sync.0 + 3, 0, 16)));
        assert_eq!(*b.transform().borrow().matrix().floats(), frame);
    }

    #[test]
    #[ignore = "requires original hd, hd2, and hudie models; set PAL4_ASSET_ROOT"]
    fn eft_deferred_draws_keep_streamed_atomic_callback_ordinals() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        fn collect(entity: &ComRc<IEntity>, keys: &mut Vec<(u64, u32, u32)>) {
            if entity.get_component(IStaticMeshComponent::uuid()).is_some()
                || entity
                    .get_component(ISkinnedMeshComponent::uuid())
                    .is_some()
            {
                keys.push(
                    entity
                        .inner::<CoreEntity>()
                        .deferred_atomic_sync_key()
                        .unwrap(),
                );
            }
            for child in entity.children() {
                collect(&child, keys);
            }
        }

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
        );
        let scene = CoreScene::create();
        let core = scene.inner::<CoreScene>();
        let mut player = EftCombatPlayer::new();
        let models = [
            (r"HY\hd\hd", 17),
            (r"HY\hd2\hd2", 16),
            (r"HY\hudie\hudie", 8),
        ];
        let entities = models.map(|(path, _)| {
            player
                .acquire_clump(path, &scene, &loader, false)
                .unwrap()
                .0
        });
        for entity in &entities {
            core.track_deferred_frame(entity);
            mark_clump_frame(Some(entity));
        }
        core.sync_deferred_frames();
        for (i, ((_, count), entity)) in models.iter().zip(&entities).enumerate() {
            let mut keys = Vec::new();
            collect(entity, &mut keys);
            let expected: Vec<_> = (0..*count)
                .rev()
                .map(|rank| (3 - i as u64, 0, rank))
                .collect();
            assert_eq!(keys, expected);
        }
    }

    #[test]
    #[ignore = "requires original H_068.eft and OQ18.dff; set PAL4_ASSET_ROOT"]
    fn eft_shipped_clump_morph_track_does_not_change_culling_sphere() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        fn ordered_spheres(
            entity: &ComRc<IEntity>,
            result: &mut Vec<radiance::math::BoundingSphere>,
        ) {
            if let Some(((pass, _), sphere)) = entity.inner::<CoreEntity>().deferred_atomic() {
                assert_eq!(pass, WORLD_CLUMP_PASS);
                result.push(sphere);
            }
            for child in entity.children() {
                ordered_spheres(&child, result);
            }
        }

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
        );
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let origin = Vec3::new_zeros();
        assert!(
            player.play_owner_managed_tagged("morph", "H_068", origin, origin, &scene, &loader)
        );
        let instance = &player.active[0];
        let index = instance
            .effect
            .objects
            .iter()
            .position(|object| {
                matches!(&object.kind, EftObjectKind::Clump(clump) if clump.file_name.eq_ignore_ascii_case(r"HY\OQ18\OQ18"))
            })
            .unwrap();
        let show_time = instance
            .effect
            .tasks
            .iter()
            .find(|task| task.object_index == index && matches!(task.kind, EftTaskKind::ShowObj))
            .unwrap()
            .wait_time;
        let entity = instance.objects[index].entity.as_ref().unwrap().clone();
        let mut initial = Vec::new();
        ordered_spheres(&entity, &mut initial);
        assert!(initial.is_empty());

        // Target zero from both native probes. The same geometry's segment
        // 10/11 has a substantially different center in the forced case.
        player.update(show_time);
        for dt in [0.0, 0.35, 0.35] {
            player.update(dt);
            let mut spheres = Vec::new();
            ordered_spheres(&entity, &mut spheres);
            assert_eq!(spheres.len(), 1);
            for sphere in spheres {
                assert_eq!(
                    sphere.center.map(f32::to_bits),
                    [0x3a36c000, 0x41a1cd95, 0x3d3c6d80]
                );
                assert_eq!(sphere.radius.to_bits(), 0x418c6cfc);
            }
        }
    }

    #[test]
    fn eft_type_one_clump_interpolation_matches_native_wide_rotations() {
        let frame = |rotation| AnimKeyFrame {
            rotation,
            position: Vec3::new_zeros(),
            timestamp: 0.0,
        };
        let identity = frame(Quaternion::new(0.0, 0.0, 0.0, 1.0));
        for (dot, expected) in [
            (0.25_f32, [0x3f0cc450, 0xbf55d2f0, 0, 0]),
            (0.0, [0x3ec3ef10, 0xbf6c8363, 0, 0]),
        ] {
            let target = frame(Quaternion::new(0.0, 0.0, (1.0 - dot * dot).sqrt(), dot));
            let matrix = renderware_type_one_matrix(&identity, &target, 0.375);
            assert_eq!(matrix[0].map(f32::to_bits), expected);
        }
    }

    #[test]
    #[ignore = "requires original effect companions; set PAL4_ASSET_ROOT"]
    fn eft_shipped_clump_companions_publish_and_rewind_independent_poses() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
        );
        let scene = CoreScene::create();
        let origin = Vec3::new_zeros();
        fn clump_owner<'a>(
            instance: &'a mut ActiveEftInstance,
            name: &str,
        ) -> Option<(&'a mut ActiveEftInstance, usize)> {
            if let Some(index) = instance.effect.objects.iter().position(|object| {
                matches!(&object.kind, EftObjectKind::Clump(clump) if clump.file_name.eq_ignore_ascii_case(name))
            }) {
                return Some((instance, index));
            }
            instance
                .objects
                .iter_mut()
                .filter_map(|object| object.sub_instance.as_deref_mut())
                .find_map(|sub| clump_owner(sub, name))
        }
        for (effect, name) in [
            ("M_011", r"HY\xianhe\XH"),
            ("H_213", r"HY\hudie\hudie"),
            ("OM03", r"HY\OM03\OM03"),
        ] {
            let mut player = EftCombatPlayer::new();
            for tag in ["first", "second"] {
                assert!(
                    player.play_owner_managed_tagged(tag, effect, origin, origin, &scene, &loader)
                );
            }
            let (first, second) = player.active.split_at_mut(1);
            let (instance, animation_index) =
                clump_owner(&mut first[0], name).expect("stock clump");
            let (other, second_index) =
                clump_owner(&mut second[0], name).expect("second stock clump");
            let pose = |instance: &ActiveEftInstance, index: usize| {
                instance.objects[index]
                    .clump_animation
                    .as_ref()
                    .unwrap_or_else(|| panic!("{effect}: missing model animation"))
                    .armature
                    .inner::<ArmatureComponent>()
                    .bones()
                    .iter()
                    .map(|bone| {
                        let transform = bone.transform();
                        let matrix = transform.borrow();
                        std::array::from_fn::<_, 4, _>(|row| matrix.matrix()[row])
                    })
                    .collect::<Vec<_>>()
            };
            let initial_pose = pose(instance, animation_index);
            assert_eq!(pose(other, second_index), initial_pose);
            let (spherical_bone, expected_row) = match effect {
                "M_011" => (34, [0xbe46ea08, 0x3f632aea, 0xbed615ba, 0x3d6cd766]),
                "H_213" => (3, [0xbb1a3a00, 0x3bbc5dc0, 0x3f7ffebf, 0x3f5aab65]),
                "OM03" => (2, [0x3f7fd75a, 0xbd103de6, 0, 0]),
                _ => unreachable!(),
            };
            instance.objects[animation_index].visible = true;
            update_instance_objects(
                instance,
                f32::from_bits(0x3c4a11c1),
                Vec3::EAST,
                Vec3::UP,
                None,
                None,
            );
            assert_eq!(
                pose(instance, animation_index)[spherical_bone][0].map(f32::to_bits),
                expected_row,
                "{effect} native spherical sample",
            );
            restart_instance(instance);
            // Both native type-1 callbacks agree on these local bone matrices.
            let (time, bone, expected) = match effect {
                "M_011" => (
                    0.94566667,
                    34,
                    [
                        [-0.13825226, 0.8869886, -0.43949127, 0.057824008],
                        [0.26686376, 0.46128637, 0.8458915, -0.44739476],
                        [0.9532497, 0.000028163, -0.30031598, 3.7499988],
                    ],
                ),
                "H_213" => (
                    0.64566666,
                    7,
                    [
                        [-0.57042706, 0.56973827, 0.59036356, -1.578431],
                        [0.7373369, 0.6721816, 0.06478399, 11.133982],
                        [-0.3598128, 0.47250485, -0.8034748, 1.4851267],
                    ],
                ),
                "OM03" => (
                    0.94566667,
                    2,
                    [
                        [-0.90433, -0.4266551, 0.0, 0.0],
                        [0.4266551, -0.90433, 0.0, 0.0],
                        [0.0, 0.0, 1.0, 18.83712],
                    ],
                ),
                _ => unreachable!(),
            };
            instance.objects[animation_index].visible = true;
            update_instance_objects(instance, time, Vec3::EAST, Vec3::UP, None, None);
            let sampled = pose(instance, animation_index);
            for (row, entries) in expected.iter().enumerate() {
                for (column, expected) in entries.iter().enumerate() {
                    let actual = sampled[bone][row][column];
                    assert!(
                        (actual - expected).abs() < 0.00001,
                        "{effect} bone {bone} [{row}][{column}]: {actual} vs {expected}"
                    );
                }
            }
            restart_instance(instance);
            assert_eq!(pose(instance, animation_index), initial_pose);
            let object = &mut instance.objects[animation_index];
            let duration = object.clump_animation.as_ref().unwrap().duration;
            object.visible = true;
            update_instance_objects(instance, duration * 0.5, Vec3::EAST, Vec3::UP, None, None);
            assert_ne!(
                pose(instance, animation_index),
                initial_pose,
                "{effect}: no bone moved"
            );
            let advanced_pose = pose(instance, animation_index);
            scene.update(duration * 0.25);
            assert_eq!(pose(instance, animation_index), advanced_pose);
            instance.objects[animation_index].visible = false;
            update_instance_objects(instance, duration * 0.5, Vec3::EAST, Vec3::UP, None, None);
            assert_eq!(pose(instance, animation_index), advanced_pose);
            instance.objects[animation_index].visible = true;
            update_instance_objects(instance, duration * 0.5, Vec3::EAST, Vec3::UP, None, None);
            assert_eq!(pose(instance, animation_index), initial_pose);
            update_instance_objects(instance, duration * 1.25, Vec3::EAST, Vec3::UP, None, None);
            assert_eq!(pose(instance, animation_index), initial_pose);
            update_instance_objects(instance, duration * 0.3, Vec3::EAST, Vec3::UP, None, None);
            restart_instance(instance);
            assert_eq!(pose(instance, animation_index), initial_pose);
            assert_eq!(pose(other, second_index), initial_pose);
        }
    }

    #[test]
    #[ignore = "requires original SJ.dff; set PAL4_ASSET_ROOT"]
    fn overlapping_effects_each_get_a_required_clump_beyond_four_instances() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use fileformats::pal4::eft::{EftClump, EftObject};
        use radiance::scene::CoreScene;

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
        );
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let key = "HY\\SJ\\SJ";
        assert!(loader.load_effect_clump_rel("HY\\missing\\SJ").is_none());
        assert!(loader.load_effect_clump_rel("HY\\SJ\\SJ.dff").is_none());
        loader.insert_effect_script_fixture(
            "CLUMP",
            Rc::new(EftEffect {
                camera_start: 1.0,
                objects: vec![EftObject {
                    label: String::new(),
                    kind: EftObjectKind::Clump(EftClump {
                        file_name: key.into(),
                        ..Default::default()
                    }),
                }],
                ..Default::default()
            }),
        );
        let origin = Vec3::new_zeros();
        let play = |player: &mut EftCombatPlayer, tag| {
            player.play_owner_managed_tagged(tag, "CLUMP", origin, origin, &scene, &loader)
        };
        for (index, tag) in ["a", "b", "c", "d", "e"].into_iter().enumerate() {
            assert!(play(&mut player, tag));
            let object = &player.active[index].objects[0];
            assert!(object.entity.is_some());
            assert_eq!(object.clump_slot.as_ref().unwrap().1, index);
        }
        player.release_group();
        assert!(play(&mut player, "replay"));
        assert_eq!(player.clump_pool[key].len(), 5);
        assert_eq!(
            player.active[0].objects[0].clump_slot.as_ref().unwrap().1,
            0
        );
    }

    fn q09y_stock_effect_loader(
        factory: Rc<crate::openpal4::object_blend::tests::Factory>,
    ) -> Rc<AssetLoader> {
        let data =
            std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        crate::openpal4::object_blend::tests::eft_fixture_loader_with_factory(
            mini_fs::MiniFs::new(false)
                .mount(
                    "/gamedata/scenedata",
                    mini_fs::LocalFs::new(&data.join("scenedata/scenedata")),
                )
                .mount(
                    "/gamedata/effect/Effect",
                    mini_fs::LocalFs::new(&data.join("effect/Effect")),
                ),
            factory,
        )
    }

    fn q09y_stock_effect_owner(
        entry: &fileformats::pal4::gob::GobEntry,
        name: &str,
    ) -> ComRc<IEntity> {
        use fileformats::pal4::gob::{GobCommonProperties, GobProperty};

        let owner = CoreEntity::create(name.into(), true);
        let scale = entry
            .get_common_property(GobCommonProperties::Scale)
            .and_then(GobProperty::value_f32)
            .unwrap_or(1.0);
        owner
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(scale, scale, scale))
            .rotate_axis_angle_local(&Vec3::BACK, entry.rotation[2].to_radians())
            .rotate_axis_angle_local(&Vec3::UP, entry.rotation[1].to_radians())
            .rotate_axis_angle_local(&Vec3::EAST, entry.rotation[0].to_radians())
            .set_position(&Vec3::from(entry.position));
        owner
    }

    #[test]
    #[ignore = "requires original Q09Y GOB and H_008/H_069 assets; set PAL4_ASSET_ROOT"]
    fn eft_stock_q09y_activates_clumps_with_capped_material_alpha() {
        use fileformats::pal4::gob::{GobEffectProperty as Effect, GobProperty};

        let loader = q09y_stock_effect_loader(Rc::default());
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let gob = loader.load_gob("Q09", "Q09Y").unwrap();
        let mut expected_atomics = HashMap::new();
        let mut count_one_tags = Vec::new();
        for entry in gob.entries.iter().filter(|entry| entry.active != 0) {
            let Some(effect) = entry
                .get_parameter(Effect::NAME)
                .and_then(GobProperty::value_string)
            else {
                continue;
            };
            let atomics = match effect {
                "H_008" => 16,
                "H_069" => 7,
                _ => continue,
            };
            let name = entry.name.to_string().unwrap();
            let owner = q09y_stock_effect_owner(entry, &name);
            let int = |key| entry.get_parameter(key).and_then(GobProperty::value_i32);
            let repeats = int(Effect::TIMES).unwrap();
            let clipped = int(Effect::DISTANCE_CLIP).unwrap_or_default() != 0;
            assert!(
                player.play_gob_effect(&name, effect, repeats, clipped, &owner, &scene, &loader,)
            );
            if repeats == 1 {
                count_one_tags.push(name.clone());
            }
            assert!(expected_atomics.insert(name, atomics).is_none());
        }

        assert_eq!(player.active.len(), 75);
        assert_eq!(expected_atomics.values().sum::<usize>(), 1065);
        assert!(player.active.iter().all(|inst| {
            inst.objects
                .iter()
                .filter_map(|obj| obj.entity.as_ref())
                .all(|entity| !entity.visible())
        }));
        player.update(0.0);

        fn check_mx(inst: &ActiveEftInstance, atomics: usize, clip: f32) {
            fn check_clip(entity: &ComRc<IEntity>, clip: f32) {
                let core = entity.inner::<CoreEntity>();
                if core.deferred_atomic().is_some() {
                    assert_eq!(core.deferred_clip_distance(), Some(clip));
                }
                for child in entity.children() {
                    check_clip(&child, clip);
                }
            }

            let tag = inst.tag.as_deref().unwrap();
            let i = inst
                .effect
                .objects
                .iter()
                .position(|obj| obj.label == "mx")
                .unwrap();
            let entity = inst.objects[i].entity.as_ref().unwrap();
            assert!(entity.visible(), "{tag}");
            assert!(
                inst.objects[i]
                    .clump_color
                    .as_ref()
                    .unwrap()
                    .has_color(Some([255, 255, 255, 254]))
            );
            assert_eq!(deferred_atomic_counts(entity), (atomics, 0), "{tag}");
            check_clip(entity, clip);
        }

        assert_eq!(player.active.len(), expected_atomics.len());
        player.set_clip_distance(1800.0); // Registered atomics read the current setting.
        for inst in &player.active {
            let atomics = expected_atomics
                .remove(inst.tag.as_deref().unwrap())
                .unwrap();
            check_mx(inst, atomics, 1800.0);
        }
        assert!(expected_atomics.is_empty());

        assert_eq!(count_one_tags.len(), 5);
        for hz in [20, 60] {
            for _ in 0..10 * hz {
                player.update(1.0 / hz as f32);
            }
            for tag in &count_one_tags {
                let inst = player
                    .active
                    .iter()
                    .find(|inst| inst.tag.as_deref() == Some(tag.as_str()))
                    .unwrap_or_else(|| panic!("{tag} retired with an indefinite Show"));
                assert_eq!(inst.script_repeats, Some(1), "{tag}");
                check_mx(inst, 16, 1800.0);
            }
        }
    }

    fn q09y_stock_effect_camera() -> (Vec3, Vec3, EftCameraPose) {
        let right = Vec3::new(-0.5446391, 0.0, -0.8386705);
        let up = Vec3::new(-0.17436941, 0.9781476, 0.113236845);
        let forward = Vec3::new(-0.82034355, -0.2079117, 0.53273743);
        let eye = Vec3::new(2036.9358, 698.8828, -1311.958);
        let camera = EftCameraPose {
            eye,
            look_at: Vec3::add(&eye, &forward),
            up: Some(up),
        };
        (right, up, camera)
    }

    #[test]
    #[ignore = "requires original Q09Y GOB and H_008 assets; set PAL4_ASSET_ROOT"]
    fn eft_stock_q09y_procedural_admission_by_owner() {
        use fileformats::pal4::gob::{GobEffectProperty as Effect, GobProperty};

        fn quads(root: &ActiveEftInstance) -> [ComRc<IEntity>; 4] {
            let child = root
                .objects
                .iter()
                .find(|object| object.sub_playing)
                .and_then(|object| object.sub_instance.as_deref())
                .unwrap();
            assert!(child.prepared);
            [
                (root, "ggb"),
                (root, "xlz"),
                (child, "ggb"),
                (child, "ggb2"),
            ]
            .map(|(instance, label)| {
                let i = instance
                    .effect
                    .objects
                    .iter()
                    .position(|object| object.label == label)
                    .unwrap();
                let object = &instance.objects[i];
                assert!(object.visible, "{:?}/{label}", root.tag);
                object.quad_entity.as_ref().unwrap().clone()
            })
        }

        let loader = q09y_stock_effect_loader(Rc::default());
        let gob = loader.load_gob("Q09", "Q09Y").unwrap();
        let (right, up, camera) = q09y_stock_effect_camera();
        let mut player = EftCombatPlayer::new();
        player.set_clip_distance(1200.);
        let scene = CoreScene::create();
        for entry in gob.entries.iter().filter(|entry| entry.active != 0) {
            if entry
                .get_parameter(Effect::NAME)
                .and_then(GobProperty::value_string)
                != Some("H_008")
            {
                continue;
            }
            let tag = entry.name.to_string().unwrap();
            let owner = q09y_stock_effect_owner(entry, &tag);
            let int = |key| entry.get_parameter(key).and_then(GobProperty::value_i32);
            let clip = int(Effect::DISTANCE_CLIP).unwrap_or(1) != 0;
            assert!(player.play_gob_effect(
                &tag,
                "H_008",
                int(Effect::TIMES).unwrap(),
                clip,
                &owner,
                &scene,
                &loader
            ));
        }
        for _ in 0..5468 {
            player.update_field_frame(1.0 / 60.0, (right, up), camera, &mut |_| {});
        }
        assert_eq!(player.active.len(), 60);
        for root in &player.active {
            assert!(
                quads(root).iter().all(|entity| entity.visible()),
                "{:?}",
                root.tag
            );
            let embedded = root
                .objects
                .iter()
                .find_map(|object| object.sub_instance.as_ref())
                .unwrap();
            assert_eq!(
                embedded.effect.distance_clip, root.effect.distance_clip,
                "{:?}",
                root.tag
            );
        }

        let retail_unclipped = [
            16, 17, 19, 20, 21, 22, 24, 25, 29, 30, 31, 32, 33, 34, 35, 36, 37, 39, 40, 41, 42, 43,
            44, 45, 46, 47, 48, 50, 51, 52, 53, 68, 69, 72, 97, 98,
        ];
        let retail_near = [55, 56, 57, 58, 92, 95];
        let owner_id = |root: &ActiveEftInstance| {
            root.tag
                .as_deref()
                .unwrap()
                .strip_prefix("effect")
                .unwrap()
                .parse::<u32>()
                .unwrap()
        };
        player.prepare_effect_draws(camera.eye);
        let mut observed = [0; 4];
        for root in &player.active {
            let id = owner_id(root);
            let native_visible = retail_near.contains(&id) || retail_unclipped.contains(&id);
            let actual = quads(root).map(|entity| entity.visible());
            assert_eq!(actual, [native_visible; 4], "{:?}", root.tag);
            for (count, visible) in observed.iter_mut().zip(actual) {
                *count += usize::from(visible);
            }
        }
        assert_eq!(observed, [42, 42, 42, 42]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "requires original Q09Y GOB and H_008 assets; set PAL4_ASSET_ROOT"]
    fn eft_stock_q09y_billboard_and_sequence_keep_the_retail_front_face() {
        use crate::openpal4::object_blend::tests::Factory;

        let factory = Rc::new(Factory::capturing_eft_geometry());
        let loader = q09y_stock_effect_loader(factory.clone());
        let gob = loader.load_gob("Q09", "Q09Y").unwrap();
        let entry = gob
            .entries
            .iter()
            .find(|entry| entry.name.to_string().unwrap() == "effect095")
            .unwrap();
        let owner = q09y_stock_effect_owner(entry, "effect095");
        let (right, up, camera) = q09y_stock_effect_camera();
        let eye = camera.eye;
        let forward = Vec3::sub(&camera.look_at, &eye);
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        assert!(player.play_gob_effect("effect095", "H_008", -1, true, &owner, &scene, &loader));
        for _ in 0..5468 {
            player.update_with_camera(1.0 / 60.0, right, up, Some(camera));
        }

        let root = &player.active[0];
        let child = root
            .objects
            .iter()
            .find_map(|object| object.sub_instance.as_deref())
            .unwrap();
        for (instance, label) in [
            (root, "ggb"),
            (root, "xlz"),
            (child, "ggb"),
            (child, "ggb2"),
        ] {
            let i = instance
                .effect
                .objects
                .iter()
                .position(|object| object.label == label)
                .unwrap();
            let entity = instance.objects[i].quad_entity.as_ref().unwrap();
            assert!(entity.visible(), "{label}");
            let rendering = entity.get_rendering_component().unwrap();
            let draw = &rendering.render_objects()[0];
            assert_eq!(factory.eft_material(draw).unwrap().cull(), CullMode::Back);
            let (points, indices) = factory.eft_geometry(draw).unwrap();
            assert_eq!(indices.len(), 6);
            let screen = |i: u32| {
                let offset = Vec3::sub(&points[i as usize], &eye);
                let depth = Vec3::dot(&offset, &forward);
                assert!(depth > 5.0, "{label}");
                // Pal4Effect flips clip Y; the Vulkan viewport has positive height.
                (
                    2.0 * Vec3::dot(&offset, &right) / depth,
                    -(8.0 / 3.0) * Vec3::dot(&offset, &up) / depth,
                )
            };
            for triangle in indices.chunks_exact(3) {
                let (ax, ay) = screen(triangle[0]);
                let (bx, by) = screen(triangle[1]);
                let (cx, cy) = screen(triangle[2]);
                let area = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
                assert!(area < 0.0, "{label} is not CCW: {area}");
            }
        }
    }

    #[test]
    #[ignore = "requires original H_008/H_069 assets; set PAL4_ASSET_ROOT"]
    fn eft_stock_q09y_child_task_clocks_at_night_shot() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&data)),
        );
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        for (name, repeats, show_count) in [("H_008", 1, 3), ("H_069", -1, 2)] {
            let owner = CoreEntity::create(name.into(), true);
            assert!(player.play_gob_effect(name, name, repeats, true, &owner, &scene, &loader));
            let tasks = &player.active.last().unwrap().effect.tasks;
            assert_eq!(tasks.len(), show_count + 1, "{name}");
            for (i, task) in tasks.iter().enumerate() {
                assert_eq!((task.wait_time, task.expect_time), (0.0, -1.0), "{name}");
                assert!(
                    if i < show_count {
                        matches!(task.kind, EftTaskKind::ShowObj)
                    } else {
                        matches!(task.kind, EftTaskKind::PlayEffect { .. })
                    },
                    "{name}: root task {i}",
                );
            }
        }

        let bits = |clock: &EftTaskClock| {
            (
                clock.elapsed.map(f32::to_bits),
                clock.finished_at.map(f32::to_bits),
            )
        };
        let started = (Some(0), None);
        let waiting = (None, None);
        let show_done = (Some(0x3c888889), Some(0x3d088889));
        for tick in 1..=5468 {
            let cycle = (tick - 1) % 150 + 1;
            player.update(1.0 / 60.0);
            assert_eq!(player.active.len(), 2, "update {tick}");
            for root in &player.active {
                let tag = root.tag.as_deref().unwrap();
                let wrapper = root
                    .objects
                    .iter()
                    .find(|obj| obj.sub_instance.is_some())
                    .unwrap();
                let child = wrapper.sub_instance.as_ref().unwrap();
                assert!(wrapper.sub_playing, "{tag} update {tick}");
                if tick == 1 {
                    let authored = [
                        (0, "show", 2, 0.0, 0.0),
                        (0, "scale", 2, 0.0, 1.2),
                        (0, "scale", 1, 0.0, 1.2),
                        (0, "color", 2, 0.0, 1.2),
                        (1, "show", 2, 0.0, 0.0),
                        (1, "color", 2, 0.0, 1.2),
                        (1, "scale", 2, 0.0, 1.2),
                        (1, "scale", 1, 0.0, 1.2),
                        (1, "color", 2, 1.0, 1.2),
                        (0, "color", 2, 1.0, 1.2),
                    ];
                    assert_eq!(child.effect.tasks.len(), authored.len(), "{tag}");
                    for (task, expected) in child.effect.tasks.iter().zip(authored) {
                        let kind = match task.kind {
                            EftTaskKind::ShowObj => "show",
                            EftTaskKind::Scale { .. } => "scale",
                            EftTaskKind::ChangeColor { .. } => "color",
                            _ => panic!("{tag}: unexpected child task {:?}", task.kind),
                        };
                        assert_eq!(
                            (
                                task.object_index,
                                kind,
                                task.wait_mode,
                                task.wait_time,
                                task.expect_time
                            ),
                            expected,
                            "{tag}",
                        );
                    }
                }
                let check = |i: usize, expected| {
                    assert_eq!(
                        bits(&child.task_clocks[i]),
                        expected,
                        "{tag} update {tick} task {i}"
                    );
                };
                match cycle {
                    1 => {
                        assert_eq!(child.age.to_bits(), 0x3c888889, "{tag} update {tick}");
                        for i in 0..10 {
                            check(
                                i,
                                if [2, 7, 8, 9].contains(&i) {
                                    waiting
                                } else {
                                    started
                                },
                            );
                        }
                    }
                    2 => {
                        check(0, show_done);
                        check(4, show_done);
                    }
                    60 | 61 => {
                        for i in [8, 9] {
                            check(i, if cycle == 60 { waiting } else { started });
                        }
                    }
                    64 | 68 => {
                        let (age, immediate, delayed) = if cycle == 64 {
                            (0x3f888886, 0x3f866664, 0x3d4cccce)
                        } else {
                            (0x3f91110e, 0x3f8eeeec, 0x3deeeeef)
                        };
                        assert_eq!(child.age.to_bits(), age, "{tag} update {tick}");
                        for i in 0..10 {
                            check(
                                i,
                                match i {
                                    0 | 4 => show_done,
                                    2 | 7 => waiting,
                                    8 | 9 => (Some(delayed), None),
                                    _ => (Some(immediate), None),
                                },
                            );
                        }
                    }
                    74 | 75 | 134 | 148 | 149 => {
                        for (indices, finish_tick, completed_at) in [
                            ([1, 3], 74, 0x3f9dddda),
                            ([5, 6], 74, 0x3f9dddda),
                            ([8, 9], 134, 0x400eeee9),
                            ([2, 7], 148, 0x401dddd7),
                        ] {
                            if cycle >= finish_tick {
                                for i in indices {
                                    check(i, (Some(0x3f9bbbb8), Some(completed_at)));
                                }
                            }
                        }
                        if cycle <= 75 {
                            for i in [2, 7] {
                                check(i, if cycle == 74 { waiting } else { started });
                            }
                        }
                        assert_eq!(
                            task_group_finished(child),
                            cycle >= 148,
                            "{tag} update {tick}"
                        );
                    }
                    150 => {
                        assert_eq!(child.age, 0.0, "{tag} update {tick}");
                        assert!(child.task_clocks.iter().all(|clock| bits(clock) == waiting));
                    }
                    _ => {}
                }
                if tick == 5468 {
                    assert_eq!(root.age.to_bits(), 0x42b646d2, "{tag}");
                    assert!(
                        root.task_clocks
                            .iter()
                            .all(|clock| bits(clock) == (Some(0x42b63e49), None))
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "requires original H_008.eft and hd2.dff; set PAL4_ASSET_ROOT"]
    fn eft_q09y_gob_frame_lifecycle_replays_retail_write_order() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        fn frame(entity: &ComRc<IEntity>) -> [[u32; 4]; 4] {
            entity
                .transform()
                .borrow()
                .matrix()
                .floats()
                .map(|column| column.map(f32::to_bits))
        }

        fn collect(entity: &ComRc<IEntity>, base: u32, rows: &mut Vec<((u64, u32, u32), u32)>) {
            let core = entity.inner::<CoreEntity>();
            if core.deferred_atomic().is_some() {
                assert!(core.deferred_queue_owner().is_some());
                let key = core.deferred_atomic_sync_key().unwrap();
                rows.push((key, base + key.2));
            }
            for child in entity.children() {
                collect(&child, base, rows);
            }
        }

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
        );
        let original = loader.load_effect_script("H_008").unwrap();
        let index = original
            .objects
            .iter()
            .position(|obj| obj.label == "mx")
            .unwrap();
        let show = original
            .tasks
            .iter()
            .find(|task| task.object_index == index && matches!(task.kind, EftTaskKind::ShowObj))
            .unwrap();
        // Isolate GOB frame writes from stock task and animation writes.
        let effect = Rc::new(EftEffect {
            objects: vec![original.objects[index].clone()],
            tasks: vec![EftTask {
                object_index: 0,
                wait_mode: 3,
                expect_time: -1.,
                ..show.clone()
            }],
            ..Default::default()
        });

        let scene = CoreScene::create();
        let core = scene.inner::<CoreScene>();
        let mut player = EftCombatPlayer::new();
        let [owner, same_pose, moved, owner_b] = ["owner", "same pose", "moved", "owner b"]
            .map(|name| CoreEntity::create(name.into(), true));
        moved
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(8., 0., 0.));
        owner_b
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(4., 0., 0.));
        let start = |player: &mut EftCombatPlayer, tag: &str, owner: &ComRc<IEntity>| {
            let mut inst = player
                .build_instance(
                    Some(tag.into()),
                    effect.clone(),
                    Vec3::new_zeros(),
                    Vec3::new_zeros(),
                    0.,
                    Vec3::new(1., 1., 1.),
                    true,
                    false,
                    &scene,
                    &loader,
                    0,
                    false,
                )
                .unwrap();
            bind_gob_frame(&mut inst, owner, &scene);
            inst.script_repeats = Some(-1);
            inst.objects[0].clump_animation = None;
            let entity = inst.objects[0].entity.clone().unwrap();
            player.active.push(inst);
            entity
        };
        let serial =
            |entity: &ComRc<IEntity>| entity.inner::<CoreEntity>().deferred_frame_sync_serial();
        let snapshot = |groups: &[(&ComRc<IEntity>, u32)], expected: std::ops::Range<u32>| {
            let mut rows = Vec::new();
            for (entity, base) in groups {
                if entity.visible() {
                    collect(entity, *base, &mut rows);
                }
            }
            rows.sort_unstable_by_key(|&(key, _)| std::cmp::Reverse(key));
            assert!(rows.windows(2).all(|pair| pair[0].0 > pair[1].0));
            assert!(rows.into_iter().map(|(_, id)| id).eq(expected.rev()));
        };

        let initial = start(&mut player, "gob", &owner);
        player.update(0.);
        assert_eq!(serial(&initial), None);
        core.sync_deferred_frames();
        snapshot(&[(&initial, 0)], 0..16);
        let bound = serial(&initial);
        let pose = frame(&initial);
        player.update(0.);
        core.sync_deferred_frames();
        assert_eq!(serial(&initial), bound);

        bind_gob_frame(&mut player.active[0], &same_pose, &scene);
        player.update(0.);
        assert_eq!(serial(&initial), None);
        core.sync_deferred_frames();
        assert!(serial(&initial) > bound);
        assert_eq!(frame(&initial), pose);
        snapshot(&[(&initial, 0)], 0..16);

        let same_pose_sync = serial(&initial);
        same_pose.inner::<CoreEntity>().mark_deferred_frame();
        same_pose.inner::<CoreEntity>().mark_deferred_frame();
        core.sync_deferred_frames();
        assert_eq!(serial(&initial), same_pose_sync.map(|sync| sync + 1));
        assert_eq!(frame(&initial), pose);

        let before_move = serial(&initial);
        bind_gob_frame(&mut player.active[0], &moved, &scene);
        player.update(0.);
        core.sync_deferred_frames();
        assert!(serial(&initial) > before_move);
        assert_eq!(initial.transform().borrow().position().x, 8.);
        snapshot(&[(&initial, 0)], 0..16);

        player.stop_tag("gob");
        assert!(player.active.is_empty());
        assert!(!initial.visible());
        assert_eq!(deferred_atomic_counts(&initial), (0, 0));
        let tail = start(&mut player, "gob", &owner);
        player.update(0.);
        core.sync_deferred_frames();
        assert!(serial(&tail) > before_move);
        snapshot(&[(&tail, 0)], 0..16);

        let before_detach = serial(&tail);
        player.drain_tag("gob");
        assert_eq!(serial(&tail), None);
        core.sync_deferred_frames();
        assert!(serial(&tail) > before_detach);
        assert_eq!(frame(&tail), pose);
        snapshot(&[(&tail, 0)], 0..16);

        // Same-camera-interval stop -> start: tail detaches before active binds,
        // so reverse drain syncs active first and detached tail second (retail T1).
        let sibling = start(&mut player, "gob_b", &owner_b);
        player.update(0.);
        core.sync_deferred_frames();
        let active_a1 = start(&mut player, "gob", &owner);
        player.update(0.);
        core.sync_deferred_frames();

        // CASE 1: same-interval anchor writes A, B, A -> reverse drain syncs B before A.
        owner.inner::<CoreEntity>().mark_deferred_frame();
        owner_b.inner::<CoreEntity>().mark_deferred_frame();
        owner.inner::<CoreEntity>().mark_deferred_frame();
        core.sync_deferred_frames();
        assert!(serial(&sibling) < serial(&active_a1));

        // T1: same-interval stop(A1) + start(A2) -> reverse drain syncs A2 before A1.
        player.drain_tag("gob");
        let active_a2 = start(&mut player, "gob", &owner);
        player.update(0.);
        core.sync_deferred_frames();
        assert!(serial(&active_a2) < serial(&active_a1));
        snapshot(&[(&active_a2, 0), (&active_a1, 16)], 0..32);

        // T2: same-interval stop(A2) + move(B) -> reverse drain syncs B before A2.
        player.drain_tag("gob");
        owner_b.inner::<CoreEntity>().mark_deferred_frame();
        core.sync_deferred_frames();
        assert!(serial(&sibling) < serial(&active_a2));

        let (tail_sync, sibling_sync) = (serial(&active_a2), serial(&sibling));
        bind_gob_frame(&mut player.active[1], &same_pose, &scene);
        player.update(0.);
        core.sync_deferred_frames();
        assert_eq!(serial(&active_a2), tail_sync);
        assert!(serial(&sibling) > sibling_sync);
        assert_eq!(frame(&active_a2), pose);

        player.update(EFT_OBJECT_FADE_DURATION);
        player.update(0.);
        assert_eq!(player.active.len(), 1);
        assert!(!tail.visible());
        assert!(!active_a1.visible());
        assert!(!active_a2.visible());
        assert_eq!(deferred_atomic_counts(&active_a2), (0, 0));
        core.sync_deferred_frames();
        snapshot(&[(&sibling, 0)], 0..16);
    }

    fn deferred_atomic_counts(entity: &ComRc<IEntity>) -> (usize, usize) {
        let core = entity.inner::<CoreEntity>();
        let own_counts = core.deferred_atomic().map_or((0, 0), |((pass, _), _)| {
            assert_eq!(pass, WORLD_CLUMP_PASS);
            (1, usize::from(core.deferred_queue_owner().is_some()))
        });
        entity.children().iter().map(deferred_atomic_counts).fold(
            own_counts,
            |(total, native), (child_total, child_native)| {
                (total + child_total, native + child_native)
            },
        )
    }

    #[test]
    #[ignore = "requires original H_TM06.2.eft and SJ.dff; set PAL4_ASSET_ROOT"]
    fn eft_shipped_clump_afterimages_use_independent_meshes_and_release_slots() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        fn bound_clump(
            effect: &EftEffect,
        ) -> Option<(
            &fileformats::pal4::eft::EftObject,
            &fileformats::pal4::eft::EftTask,
        )> {
            effect
                .tasks
                .iter()
                .find_map(|task| {
                    let object = effect.objects.get(task.object_index)?;
                    (object.label == "mx1"
                        && matches!(object.kind, EftObjectKind::Clump(_))
                        && matches!(task.kind, EftTaskKind::RumpShadow { .. }))
                    .then_some((object, task))
                })
                .or_else(|| {
                    effect.objects.iter().find_map(|object| match &object.kind {
                        EftObjectKind::SubEffect(sub) => {
                            sub.effect.as_deref().and_then(bound_clump)
                        }
                        _ => None,
                    })
                })
        }

        fn mesh_order(entity: &ComRc<IEntity>) -> Option<(u8, u64)> {
            entity
                .inner::<CoreEntity>()
                .deferred_atomic()
                .map(|(key, sphere)| {
                    assert_eq!(sphere.center.map(f32::to_bits), [0, 0xb6800000, 0xb61c0000]);
                    assert!(sphere.radius > 0.0);
                    assert_eq!(key.0, WORLD_CLUMP_PASS);
                    key
                })
                .or_else(|| entity.children().iter().find_map(mesh_order))
        }

        fn mesh_owner(entity: &ComRc<IEntity>) -> Option<Rc<()>> {
            entity
                .inner::<CoreEntity>()
                .deferred_queue_owner()
                .or_else(|| entity.children().iter().find_map(mesh_owner))
        }

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
        );
        let original = loader.load_effect_script("H_TM06.2").unwrap();
        let (object, task) = bound_clump(&original).unwrap();
        let mut task = task.clone();
        task.object_index = 0;
        let visibility = |kind, wait_time| EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time,
            expect_time: 0.0,
            kind,
        };
        let mut object = object.clone();
        let EftObjectKind::Clump(clump) = &mut object.kind else {
            unreachable!();
        };
        clump.position = [4.0, -8.0, 3.0];
        clump.rotate = [20.0, 35.0, 12.0];
        clump.scale = [0.75, 1.25, 2.0];
        let expected_tint = [
            clump.color_rgba[0],
            clump.color_rgba[1],
            clump.color_rgba[2],
            0,
        ];
        let effect = Rc::new(EftEffect {
            camera_start: 1.0,
            distance_clip: 0.0,
            objects: vec![object],
            tasks: vec![
                visibility(EftTaskKind::ShowObj, task.wait_time),
                visibility(EftTaskKind::ShowObj, task.wait_time),
                task.clone(),
                visibility(EftTaskKind::HideObj, task.wait_time + 0.5),
                visibility(EftTaskKind::ShowObj, task.wait_time + 1.0),
            ],
            targets: vec![],
            ..Default::default()
        });
        let scene = CoreScene::create();
        let anchor = Vec3::new(10.0, 0.0, 0.0);
        let scale = Vec3::new(1.0, 1.0, 1.0);
        let mut player = EftCombatPlayer::new();
        let mut instance = player
            .build_instance(
                None,
                effect.clone(),
                anchor,
                anchor,
                0.0,
                scale,
                false,
                false,
                &scene,
                &loader,
                0,
                false,
            )
            .unwrap();
        instance.age = task.wait_time;
        instance.duration = 0.0;
        let object = &mut instance.objects[0];
        object.cur_pos = Vec3::new(0.0, 0.0, 0.0);
        object.cur_rot = Vec3::new(30.0, 60.0, 31.0);
        object.cur_scale = Vec3::new(2.0, 3.0, 4.0);
        object.cur_color = [53.0 / 255.0, 73.0 / 255.0, 253.0 / 255.0, 100.0 / 255.0];
        publish_clump_color(object, "mx1", object.cur_color);
        assert_eq!(object.rump.clumps.len(), 8);
        let source = object.entity.as_ref().unwrap().clone();
        let copy = object.rump.clumps[7].entity.clone();
        // Cold placement captured from both original executables.
        let authored_bits = [
            [0x3f19d71f, 0xbb8ec1c0, 0x3f992b55, 0x40800000],
            [0x3e02cc90, 0x3f99975a, 0xbee3d30c, 0xc1000000],
            [0xbedc40dc, 0x3eb34e7a, 0x3fc50e69, 0x40400000],
        ];
        let assert_prepared = |entity: &ComRc<IEntity>| {
            assert_eq!(mesh_tint(entity), Some(expected_tint));
            let frame = *entity.transform().borrow().matrix().floats();
            for (row, expected) in frame.into_iter().zip(authored_bits) {
                assert_eq!(row.map(f32::to_bits), expected);
            }
        };
        let assert_unfilled = |entity: &ComRc<IEntity>| {
            assert!(entity.visible());
            assert_prepared(entity);
        };
        assert_eq!(mesh_order(&source), None);
        assert_eq!(mesh_order(&copy), None);
        assert!(!copy.visible());
        assert_prepared(&copy);
        scene.inner::<CoreScene>().sync_deferred_frames();
        assert_eq!(
            source.inner::<CoreEntity>().deferred_frame_sync_serial(),
            Some(9)
        );
        assert_eq!(
            copy.inner::<CoreEntity>().deferred_frame_sync_serial(),
            Some(1)
        );
        player.active.push(instance);
        player.update(0.0);
        let source_order = mesh_order(&source).unwrap();
        assert_eq!(
            source_order.1, 0,
            "duplicate Show must preserve the fallback registration key"
        );
        let copy_order = mesh_order(&copy).unwrap();
        assert_eq!(copy_order, (source_order.0, source_order.1 + 8));
        let owner = mesh_owner(&source).unwrap();
        assert!(player.active[0].objects[0].rump.samples.is_empty());
        for slot in &player.active[0].objects[0].rump.clumps {
            assert_unfilled(&slot.entity);
            assert!(Rc::ptr_eq(&mesh_owner(&slot.entity).unwrap(), &owner));
        }
        player.update(0.0625);
        assert_unfilled(&player.active[0].objects[0].rump.clumps[0].entity);
        assert!(copy.visible());
        assert_eq!(mesh_tint(&copy), Some([53, 73, 253, 87]));
        assert_eq!(mesh_tint(&source), Some([53, 73, 253, 100]));
        let copied_frame = *copy.transform().borrow().matrix();
        let source_frame = *source.transform().borrow().matrix();
        assert_eq!(
            copied_frame.floats().map(|row| row.map(f32::to_bits)),
            source_frame.floats().map(|row| row.map(f32::to_bits)),
            "capture must use the Clump model transform, including its rounding"
        );
        let point = Vec3::new(1.0, 2.0, 3.0);
        let sampled = transform_particle_point(&copied_frame, point);
        player.active[0].anchor_pos.x = 20.0;
        player.update(0.0);
        let x = |entity: &ComRc<IEntity>| {
            transform_particle_point(entity.transform().borrow().matrix(), point).x
        };
        assert_eq!(x(&copy), sampled.x);
        assert!((x(&source) - sampled.x - 10.0).abs() < 0.00001);

        let next_copy = player.active[0].objects[0].rump.clumps[6].entity.clone();
        let alpha = player.active[0].objects[0].cur_color[3];
        player.active[0].objects[0].cur_color[3] = 0.0;
        player.update(0.0625);
        assert!(
            next_copy.visible(),
            "zero-alpha captures remain queue candidates"
        );
        assert_eq!(
            mesh_order(&next_copy),
            Some((source_order.0, source_order.1 + 7))
        );
        assert_eq!(mesh_tint(&next_copy), Some([53, 73, 253, 0]));
        assert_eq!(
            x(&next_copy),
            x(&source),
            "a zero-alpha capture still writes its frame"
        );
        player.active[0].objects[0].cur_color[3] = alpha;

        begin_instance_drain(&mut player.active[0]);
        assert!(source.visible());
        assert!(!copy.visible());
        assert!(!next_copy.visible());
        assert_eq!(mesh_order(&next_copy), None);
        assert!(mesh_owner(&copy).is_none());
        restart_instance(&mut player.active[0]);
        assert_eq!(mesh_order(&source), None);
        let authored_tint = player.active[0].objects[0]
            .base_color
            .map(|c| (c * 255.0).round() as u8);
        assert_eq!(mesh_tint(&source), Some(authored_tint));
        player.update(0.0);
        assert_eq!(mesh_tint(&source), Some(authored_tint));
        assert_task_color(&player, [53, 73, 253, 100]);
        let retired = player.active.pop().unwrap();
        player.release_instance(retired);
        assert_eq!(mesh_tint(&copy), None);
        let mut replay = player
            .build_instance(
                None, effect, anchor, anchor, 0.0, scale, false, false, &scene, &loader, 0, false,
            )
            .unwrap();
        assert_eq!(player.rump_clump_pool["HY\\SJ\\SJ"].len(), 8);
        assert!(!replay.objects[0].rump.clumps[7].entity.visible());
        assert_eq!(mesh_order(&source), None);
        assert_prepared(&copy);
        assert_eq!(
            copy.inner::<CoreEntity>().deferred_frame_sync_serial(),
            None,
            "a newly bound copy must not inherit its previous camera sync"
        );
        scene.inner::<CoreScene>().sync_deferred_frames();
        let serial = |entity: &ComRc<IEntity>| {
            entity
                .inner::<CoreEntity>()
                .deferred_frame_sync_serial()
                .unwrap()
        };
        assert_eq!(serial(&source), serial(&copy) + 8);
        replay.attachment_socket = Some((
            Some(CoreEntity::create("Rump replay socket".into(), false)),
            Vec3::new_zeros(),
        ));
        replay.age = task.wait_time;
        replay.duration = 0.0;
        player.active.push(replay);
        player.update(0.0);
        let replay_source_order = mesh_order(&source).unwrap();
        assert!(replay_source_order > copy_order);
        assert_unfilled(&copy);
        assert!(mesh_owner(&copy).is_none());
        assert_eq!(
            mesh_order(&copy),
            Some((replay_source_order.0, replay_source_order.1 + 8))
        );
        player.active[0].age = task.wait_time + 0.5;
        player.update(0.0);
        assert!(!source.visible());
        assert_eq!(mesh_order(&source), None);
        player.active[0].age = task.wait_time + 1.0;
        player.update(0.0);
        assert!(source.visible());
        assert!(mesh_order(&source).unwrap() > replay_source_order);
    }

    #[test]
    #[ignore = "requires extracted original H_B18_X02.eft; set PAL4_ASSET_ROOT"]
    fn eft_shipped_cylinder_afterimage_keeps_the_sampled_ring_and_clears_on_stop() {
        use fileformats::pal4::eft::EftFile;

        let path = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/H_B18_X02.eft");
        let mut effect = EftFile::read(&std::fs::read(path).unwrap())
            .unwrap()
            .decode();
        let mut task = effect
            .tasks
            .into_iter()
            .find(|task| {
                matches!(task.kind, EftTaskKind::RumpShadow { .. })
                    && matches!(
                        effect.objects[task.object_index].kind,
                        EftObjectKind::Cylinder(_)
                    )
            })
            .unwrap();
        let cylinder = effect.objects.swap_remove(task.object_index);
        let EftObjectKind::Cylinder(spec) = &cylinder.kind else {
            panic!("expected a CylinderObject")
        };
        let segments = cylinder_quad_count(spec);
        let EftTaskKind::RumpShadow { max_count, .. } = task.kind else {
            unreachable!()
        };
        let capacity = segments * (max_count + 1);
        // The first copy recycles the last slot.
        let start_time = task.wait_time;
        task.object_index = 0;
        effect.objects = vec![cylinder];
        effect.tasks = vec![task];

        let mut player = nested_sub_effect_player();
        let mut instance = player.active[0].objects[0].sub_instance.take().unwrap();
        instance.effect = Rc::new(effect);
        instance.task_clocks = vec![EftTaskClock::default()];
        instance.duration = 0.0;
        instance.age = start_time;
        instance.anchor_pos = Vec3::new(10.0, 0.0, 0.0);
        let object = &mut instance.objects[0];
        object.cur_rot = Vec3::new(30.0, 0.0, 60.0);
        object.cur_scale = Vec3::new(2.0, 3.0, 4.0);
        object.cur_color[3] = 100.0 / 255.0;
        object.visible = true;
        let entity = CoreEntity::create("cylinder-afterimages".into(), false);
        let draws = capture_quad_meshes(&entity, std::iter::repeat_n(segments, max_count + 1));
        let source = &draws[0];
        let copy = &draws[max_count];
        let rendering = entity.get_rendering_component().unwrap();
        assert_eq!(rendering.transparent_order(max_count), None);
        object.quad_entity = Some(entity.clone());
        object.quad_capacity = capacity;
        player.active[0] = *instance;

        player.update(0.0);
        let first_order = rendering.transparent_order(1).unwrap();
        let last_order = rendering.transparent_order(max_count).unwrap();
        assert_eq!(first_order.0, last_order.0);
        assert_eq!(last_order.1 - first_order.1, (max_count - 1) as u64);
        player.update(0.125);
        assert_eq!(player.active[0].objects[0].rump.samples[0].argb >> 24, 75);
        let xyz = |v: &Vec3| [v.x, v.y, v.z];
        let first_position = {
            let vertices = source.0.borrow();
            let captured = copy.0.borrow();
            for i in 0..segments * 4 {
                assert_eq!(vertices.position(i).map(xyz), captured.position(i).map(xyz));
                let uv = |v: &Vec2| [v.x, v.y];
                assert_eq!(vertices.tex_coord(i).map(uv), captured.tex_coord(i).map(uv));
            }
            xyz(vertices.position(0).unwrap())
        };
        player.active[0].anchor_pos.x = 20.0;
        player.update(0.0);
        let moved_source = xyz(source.0.borrow().position(0).unwrap());
        assert!((moved_source[0] - first_position[0] - 10.0).abs() < 0.00001);
        assert_eq!(xyz(copy.0.borrow().position(0).unwrap()), first_position);

        begin_instance_drain(&mut player.active[0]);
        assert!(entity.visible());
        let vertices = source.0.borrow();
        assert_eq!(xyz(vertices.position(0).unwrap()), moved_source);
        for draw in &draws[1..] {
            let vertices = draw.0.borrow();
            for i in 0..segments * 4 {
                assert_eq!(xyz(vertices.position(i).unwrap()), [0.0; 3]);
            }
        }
    }

    #[test]
    fn eft_star_cylinder_repeats_arc_and_preserves_alternating_native_uvs() {
        let mut spec = EftCylinder {
            top_radius: 10.0,
            bottom_radius: 2.0,
            height: 20.0,
            sides: 3,
            angle: 195,
            centered: true,
            star: true,
            shrink_size: 2.5,
            ..Default::default()
        };
        let quads = cylinder_quad_count(&spec);
        assert_eq!(quads, 12);
        let entity = CoreEntity::create("star-cylinder".into(), false);
        let draw = capture_quad_mesh(&entity, quads);
        for flip in [false, true] {
            spec.flip_uv = flip;
            update_cylinder_quad_mesh(
                &entity,
                true,
                quads,
                (64, 32),
                &Mat44::new_identity(),
                &spec,
                [1.0; 4],
                &[],
            );
            let vertices = draw.0.borrow();
            let upper_odd_uv = if flip {
                [0.0078125, 0.18229167]
            } else {
                [0.17447917, 0.015625]
            };
            let lower_end_uv = if flip {
                [1.0078125, 2.015625]
            } else {
                [2.0078125, 1.015625]
            };
            for (index, position, uv) in [
                (0, [10.0, 10.0, 0.0], [0.0, 0.0]),
                (2, [6.3254356, 10.0, 4.029747], upper_odd_uv),
                (4, [6.3254356, 10.0, 4.029747], upper_odd_uv),
                (6, [4.2261825, 10.0, 9.063078], [0.0, 1.0 / 3.0]),
                (22, [-9.659258, 10.0, -2.5881908], [0.0, 1.0]),
                (46, [8.660254, 10.0, 5.0], [0.0, 2.0]),
                (47, [1.7320508, -10.0, 1.0], lower_end_uv),
            ] {
                let v = vertices.position(index).unwrap();
                for (actual, expected) in [v.x, v.y, v.z].into_iter().zip(position) {
                    assert!((actual - expected).abs() < 0.00001, "vertex {index}");
                }
                let t = vertices.tex_coord(index).unwrap();
                assert_eq!([t.x, t.y], uv, "vertex {index}");
            }
            let inset_lower = vertices.position(3).unwrap();
            assert!((inset_lower.x + 0.4216957).abs() < 0.00001);
            assert!((inset_lower.z + 0.2686498).abs() < 0.00001);
        }
        spec.sides = 4;
        assert_eq!(cylinder_quad_count(&spec), 16);
        spec.sides = 2;
        assert_eq!(cylinder_quad_count(&spec), 0);
    }

    #[cfg(not(vita))]
    #[test]
    #[ignore = "requires extracted original EFT assets; set PAL4_ASSET_ROOT"]
    fn eft_cylinder_mesh_matches_original_centered_and_unflipped_layouts() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use fileformats::pal4::eft::EftFile;
        use radiance::scene::CoreScene;

        fn find_cylinder(effect: &EftEffect, top: f32) -> Option<&EftCylinder> {
            effect.objects.iter().find_map(|o| match &o.kind {
                EftObjectKind::Cylinder(c) if c.top_radius == top => Some(c),
                EftObjectKind::SubEffect(sub) => find_cylinder(sub.effect.as_ref()?, top),
                _ => None,
            })
        }

        let dir =
            Path::new(&std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&dir)),
        );
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let mut build_cylinder = |spec: EftCylinder| {
            let effect = Rc::new(EftEffect {
                camera_start: 1.0,
                distance_clip: 0.0,
                objects: vec![EftObject {
                    label: String::new(),
                    kind: EftObjectKind::Cylinder(spec),
                }],
                tasks: vec![],
                targets: vec![],
                ..Default::default()
            });
            player
                .build_instance(
                    None,
                    effect,
                    Vec3::new_zeros(),
                    Vec3::new_zeros(),
                    0.0,
                    Vec3::new(1.0, 1.0, 1.0),
                    false,
                    false,
                    &scene,
                    &loader,
                    0,
                    false,
                )
                .unwrap()
        };
        for (file, sides, top, bottom, upper_y, lower_y, first_uv, last_uv) in [
            (
                "H_082.eft",
                10,
                20.0,
                6.0,
                20.0,
                -20.0,
                [1.0 / 256.0, 1.0 / 256.0],
                [1.0 + 1.0 / 256.0, 1.0 + 1.0 / 256.0],
            ),
            (
                "H_090.eft",
                8,
                50.0,
                30.0,
                500.0,
                0.0,
                [1.0 / 128.0, 1.0 / 128.0],
                [1.0 + 1.0 / 128.0, 1.0 + 1.0 / 128.0],
            ),
        ] {
            let effect = EftFile::read(&std::fs::read(dir.join("script").join(file)).unwrap())
                .unwrap()
                .decode();
            let spec = find_cylinder(&effect, top).unwrap_or_else(|| panic!("{file}: no Cylinder"));
            assert_eq!(spec.sides, sides);
            let instance = build_cylinder(spec.clone());
            let runtime = &instance.objects[0];
            let entity = runtime.quad_entity.as_ref().unwrap();
            let draw = capture_quad_mesh(entity, sides as usize);
            update_cylinder_quad_mesh(
                entity,
                true,
                runtime.quad_capacity,
                runtime.quad_texture_dims,
                &Mat44::new_identity(),
                spec,
                [1.0; 4],
                &[],
            );
            let vertices = draw.0.borrow();
            let last = vertices.count() - 1;
            for (index, expected) in [(0, [top, upper_y, 0.0]), (1, [bottom, lower_y, 0.0])] {
                let vertex = vertices.position(index).unwrap();
                assert_eq!(
                    [vertex.x, vertex.y, vertex.z],
                    expected,
                    "{file}, vertex {index}"
                );
            }
            let end = vertices.position(last).unwrap();
            assert!((end.x - bottom).abs() < 1e-5 && end.z > 0.0 && end.z < 1e-5);
            let first_lower = if file == "H_082.eft" {
                [last_uv[0], first_uv[1]]
            } else {
                [first_uv[0], last_uv[1]]
            };
            let second_upper = if file == "H_082.eft" {
                [first_uv[0], first_uv[1] + 0.1]
            } else {
                [first_uv[0] + 0.125, first_uv[1]]
            };
            for (index, expected) in [
                (0, first_uv),
                (1, first_lower),
                (2, second_upper),
                (last, last_uv),
            ] {
                let uv = vertices.tex_coord(index).unwrap();
                assert_eq!([uv.x, uv.y], expected, "{file}, vertex {index}");
            }

            let mut missing = spec.clone();
            missing.texture = "missing-cylinder.dds".into();
            let instance = build_cylinder(missing.clone());
            let runtime = &instance.objects[0];
            let entity = runtime.quad_entity.as_ref().unwrap();
            let draw = capture_quad_mesh(entity, sides as usize);
            update_cylinder_quad_mesh(
                entity,
                true,
                runtime.quad_capacity,
                runtime.quad_texture_dims,
                &Mat44::new_identity(),
                &missing,
                [1.0; 4],
                &[],
            );
            let vertices = draw.0.borrow();
            let lower = if missing.flip_uv {
                [1.0, 0.0]
            } else {
                [0.0, 1.0]
            };
            for (index, expected) in [(0, [0.0, 0.0]), (1, lower), (last, [1.0, 1.0])] {
                let uv = vertices.tex_coord(index).unwrap();
                assert_eq!([uv.x, uv.y], expected, "{file} untextured, vertex {index}");
            }
        }
    }

    #[test]
    fn eft_sequence_rotate_task_rolls_the_mesh_before_scaling() {
        let mut player = rotation_task_player(EftTaskKind::Rotate {
            angle: [180.0, 720.0, -360.0],
            add_velocity: false,
            end_velocity: [0.0; 3],
            rollback: false,
            time_bias: 0.0,
            interval: 0.0,
            interval2: 0.0,
            locked_look_at: false,
            is_absolute_target: true,
        });
        let instance = &mut player.active[0];
        instance.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
        let spec = EftSequenceAnim {
            sub_tex_width: 8.0,
            sub_tex_height: 4.0,
            ..Default::default()
        };
        let object = &mut instance.objects[0];
        object.cur_pos = Vec3::new(0.0, 0.0, 0.0);
        object.cur_rot = Vec3::new(0.0, 0.0, 0.0);
        object.cur_scale = Vec3::new(2.0, 3.0, 1.0);
        let entity = CoreEntity::create("sequence-roll".into(), false);
        let draw = capture_quad_mesh(&entity, 1);
        object.quad_entity = Some(entity.clone());
        Rc::make_mut(&mut instance.effect).objects[0].kind = EftObjectKind::SequenceAnim(spec);
        keep_position_fixture_visible(instance);

        player.update(0.0);
        player.update(0.5);
        assert!(entity.visible());
        let rotation = player.active[0].objects[0].cur_rot;
        assert_eq!([rotation.x, rotation.y, rotation.z], [90.0, 0.0, 0.0]);
        let vertices = draw.0.borrow();
        for (index, expected) in [(0, [-4.0, -12.0, 0.0]), (3, [4.0, 12.0, 0.0])] {
            let vertex = vertices.position(index).unwrap();
            for (actual, expected) in [vertex.x, vertex.y, vertex.z].into_iter().zip(expected) {
                assert!((actual - expected).abs() < 1e-5, "{actual} vs {expected}");
            }
        }
    }

    #[test]
    fn eft_billboard_and_sequence_face_the_eye_with_the_authored_up_axis() {
        use fileformats::pal4::eft::EftBillboard;

        for (sequence, (axis_billboard, expected_right, expected_up)) in [
            (
                false,
                [0.0, 0.832050, -0.554700],
                [-0.923287, 0.213066, 0.319599],
            ),
            (true, [0.894427, 0.0, -0.447214], [0.0, 1.0, 0.0]),
        ]
        .into_iter()
        .flat_map(|case| [(true, case), (false, case)])
        {
            let mut player = nested_sub_effect_player();
            let instance = &mut player.active[0];
            instance.anchor_pos = Vec3::new(1.0, 2.0, 2.0);
            instance.yaw_rad = 0.0;
            instance.parent_scale = Vec3::new(1.0, 1.0, 1.0);
            let effect = Rc::make_mut(&mut instance.effect);
            effect.tasks.clear();
            effect.objects[0].kind = if sequence {
                EftObjectKind::SequenceAnim(EftSequenceAnim {
                    sub_tex_width: 8.0,
                    sub_tex_height: 8.0,
                    axis_billboard,
                    ..Default::default()
                })
            } else {
                EftObjectKind::Billboard(EftBillboard {
                    width: 8.0,
                    height: 8.0,
                    axis_billboard,
                    ..Default::default()
                })
            };
            instance.task_clocks.clear();
            let object = &mut instance.objects[0];
            object.visible = true;
            object.sub_instance = None;
            object.cur_pos = Vec3::new(0.0, 0.0, 0.0);
            object.cur_rot = Vec3::new(0.0, 0.0, 0.0);
            object.cur_scale = Vec3::new(1.0, 1.0, 1.0);
            let entity = CoreEntity::create("eye-facing".into(), false);
            let draw = capture_quad_mesh(&entity, 1);
            object.quad_entity = Some(entity.clone());
            object.quad_capacity = 1;

            player.update_with_camera(
                0.0,
                Vec3::EAST,
                Vec3::UP,
                Some(EftCameraPose {
                    eye: Vec3::new(4.0, 6.0, 8.0),
                    look_at: Vec3::new(4.0, 6.0, 7.0),
                    up: Some(Vec3::new(-1.0, 0.0, 0.0)),
                }),
            );
            assert!(entity.visible());
            let vertices = draw.0.borrow();
            let tl = vertices.position(0).unwrap();
            let tr = vertices.position(1).unwrap();
            let bl = vertices.position(2).unwrap();
            for (edge, expected) in [
                (Vec3::sub(&tr, &tl), expected_right),
                (Vec3::sub(&tl, &bl), expected_up),
            ] {
                for (actual, expected) in [edge.x, edge.y, edge.z].into_iter().zip(expected) {
                    assert!(
                        (actual / 8.0 - expected).abs() < 0.00001,
                        "{actual} vs {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn eft_nested_billboards_and_sequences_normalize_facing_in_the_scaled_parent_frame() {
        use fileformats::pal4::eft::EftBillboard;

        for (sequence, (axis_billboard, expected_right, expected_up)) in [
            (
                false,
                [0.0, 3.794733, -2.529822],
                [-8.259931, 1.906138, 2.859207],
            ),
            (true, [5.617975, 0.0, -2.808987], [0.0, 6.0, 0.0]),
        ]
        .into_iter()
        .flat_map(|case| [(true, case), (false, case)])
        {
            let mut player = nested_sub_effect_player();
            let root = &mut player.active[0];
            root.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
            let parent = &mut root.objects[0];
            parent.base_pos = Vec3::new(1.0, 2.0, 2.0);
            parent.cur_pos = parent.base_pos;
            parent.cur_rot = Vec3::new(0.0, 0.0, 90.0);
            parent.cur_scale = Vec3::new(2.0, 3.0, 4.0);
            let child = parent.sub_instance.as_deref_mut().unwrap();
            let [width, height] = if sequence { [8.0, 8.0] } else { [1.0, 64.0] };
            Rc::make_mut(&mut child.effect).objects[0].kind = if sequence {
                EftObjectKind::SequenceAnim(EftSequenceAnim {
                    sub_tex_width: width,
                    sub_tex_height: height,
                    axis_billboard,
                    ..Default::default()
                })
            } else {
                EftObjectKind::Billboard(EftBillboard {
                    width,
                    height,
                    axis_billboard,
                    ..Default::default()
                })
            };
            let object = &mut child.objects[0];
            object.base_pos = Vec3::new(1.0, 0.0, 1.0);
            object.base_scale = Vec3::new(2.0, 3.0, 1.0);
            let entity = CoreEntity::create("nested-eye-facing".into(), false);
            let draw = capture_quad_mesh(&entity, 1);
            object.quad_entity = Some(entity.clone());
            object.quad_capacity = 1;

            player.update_with_camera(
                0.0,
                Vec3::EAST,
                Vec3::UP,
                Some(EftCameraPose {
                    eye: Vec3::new(4.0, 8.0, 12.0),
                    look_at: Vec3::new(4.0, 8.0, 11.0),
                    up: Some(Vec3::new(-1.0, 0.0, 0.0)),
                }),
            );
            assert!(entity.visible());
            let vertices = draw.0.borrow();
            let tl = vertices.position(0).unwrap();
            let tr = vertices.position(1).unwrap();
            let bl = vertices.position(2).unwrap();
            let br = vertices.position(3).unwrap();
            for (actual, expected) in [
                (Vec3::scalar_mul(0.5, &Vec3::add(&tl, &br)), [1.0, 4.0, 6.0]),
                (
                    Vec3::scalar_mul(width.recip(), &Vec3::sub(&tr, &tl)),
                    expected_right,
                ),
                (
                    Vec3::scalar_mul(height.recip(), &Vec3::sub(&tl, &bl)),
                    expected_up,
                ),
            ] {
                for (actual, expected) in [actual.x, actual.y, actual.z].into_iter().zip(expected) {
                    assert!(
                        (actual - expected).abs() < 0.00001,
                        "{actual} vs {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn eft_static_strip_preserves_single_quad_origin_and_transposes_uvs() {
        let entity = CoreEntity::create("static-strip".into(), false);
        let draw = capture_quad_mesh(&entity, 1);
        let frame = Transform::new();
        for (bottom_anchored, flip_uv, top, bottom, tr_uv) in [
            (false, false, 200.0, -200.0, [1.0, 0.0]),
            (true, true, 400.0, 0.0, [0.0, 1.0]),
        ] {
            let spec = EftStrip {
                width: 1.5,
                height: 400.0,
                straight_creator: true,
                straight_face_count: 4,
                flip_uv,
                bottom_anchored,
                ..Default::default()
            };
            let capacity = strip_quad_count(&spec);
            assert_eq!(capacity, 1);
            update_strip_quad_mesh(
                &entity,
                true,
                capacity,
                &spec,
                frame.matrix(),
                [1.0; 4],
                [0.0, 0.0, 1.0, 1.0],
                &[],
            );
            let vertices = draw.0.borrow();
            let tr = vertices.position(1).unwrap();
            let bl = vertices.position(2).unwrap();
            let uv = vertices.tex_coord(1).unwrap();
            assert_eq!([tr.x, tr.y, tr.z], [0.75, top, 0.0]);
            assert_eq!([bl.x, bl.y, bl.z], [-0.75, bottom, 0.0]);
            assert_eq!([uv.x, uv.y], tr_uv);
        }
    }

    #[test]
    fn eft_cylindrical_strip_matches_native_spiral_ribbon() {
        let entity = CoreEntity::create("spiral-strip".into(), false);
        let mut spec = EftStrip {
            cylinder_creator: true,
            cylinder_border_count: 4,
            cylinder_loop_count: 2,
            cylinder_bottom_radius: 10.0,
            cylinder_top_radius: 2.0,
            width: 6.0,
            height: 16.0,
            color_rgba: [255; 4],
            bottom_anchored: true,
            ..Default::default()
        };
        let capacity = strip_quad_count(&spec);
        assert_eq!(capacity, 7);
        let draw = capture_quad_mesh(&entity, capacity);
        for flip_uv in [false, true] {
            spec.flip_uv = flip_uv;
            let color = eft_initial_color(&EftObjectKind::Strip(spec.clone()));
            assert_eq!(pack_argb_f32(color), 0xfeffffff);
            update_strip_quad_mesh(
                &entity,
                true,
                capacity,
                &spec,
                Transform::new().matrix(),
                color,
                [0.0, 0.0, 1.0, 1.0],
                &[],
            );
            let vertices = draw.0.borrow();
            for (vertex, expected, uv) in [
                (0, [9.0, 5.0, 0.0], [0.0, 0.0]),
                (2, [9.0, -1.0, 0.0], [0.0, 1.0]),
                (1, [0.0, 7.0, 8.0], [1.0 / 7.0, 0.0]),
                (13, [5.0, 13.0, 0.0], [4.0 / 7.0, 0.0]),
                (27, [0.0, 13.0, -2.0], [1.0, 1.0]),
            ] {
                let p = vertices.position(vertex).unwrap();
                for (actual, expected) in [p.x, p.y, p.z].into_iter().zip(expected) {
                    assert!((actual - expected).abs() < 0.00001, "{p:?}");
                }
                let actual = vertices.tex_coord(vertex).unwrap();
                assert_eq!(
                    [actual.x, actual.y],
                    if flip_uv { [uv[1], uv[0]] } else { uv }
                );
            }
        }
        spec.cylinder_border_count = 1;
        assert_eq!(strip_quad_count(&spec), 1);
        spec.cylinder_loop_count = 1;
        assert_eq!(strip_quad_count(&spec), 0);
        spec.cylinder_border_count = 4;
        spec.width = 0.0;
        assert_eq!(strip_quad_count(&spec), 0);
    }

    #[test]
    #[ignore = "requires extracted original H_168.eft; set PAL4_ASSET_ROOT"]
    fn eft_shipped_strip_afterimages_capture_frames_age_and_clear_on_stop() {
        use fileformats::pal4::eft::EftFile;

        let path = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/H_168.eft");
        let mut effect = EftFile::read(&std::fs::read(path).unwrap())
            .unwrap()
            .decode();
        let mut task = effect
            .tasks
            .into_iter()
            .find(|t| matches!(t.kind, EftTaskKind::RumpShadow { .. }))
            .unwrap();
        let strip = effect.objects.swap_remove(task.object_index);
        let EftObjectKind::Strip(spec) = &strip.kind else {
            panic!("expected a StripObject")
        };
        let half_width = spec.width * 0.5;
        task.object_index = 0;
        effect.objects = vec![strip];
        effect.tasks = vec![task];

        let mut player = nested_sub_effect_player();
        let mut instance = player.active[0].objects[0].sub_instance.take().unwrap();
        instance.effect = Rc::new(effect);
        instance.task_clocks = vec![EftTaskClock::default()];
        instance.duration = 0.0;
        instance.anchor_pos = Vec3::new(10.0, 0.0, 0.0);
        let object = &mut instance.objects[0];
        object.cur_pos = Vec3::new(0.0, 0.0, 0.0);
        object.cur_color[3] = 100.0 / 255.0;
        object.visible = true;
        let entity = CoreEntity::create("strip-afterimages".into(), false);
        let draws = capture_quad_meshes(&entity, [1; 5]);
        object.quad_entity = Some(entity.clone());
        object.quad_capacity = 5;
        player.active[0] = *instance;

        player.update(0.0);
        let start = f32::from_bits(0x3c92_4925);
        let at_deadline = f32::from_bits(0x3d5b_6db8);
        player.update(start);
        player.update(at_deadline);
        assert!(player.active[0].objects[0].rump.samples.is_empty());
        player.active[0].objects[0].rump.reset();
        player.update(start);
        player.update(f32::from_bits(at_deadline.to_bits() + 1));
        assert_eq!(player.active[0].objects[0].rump.samples.len(), 1);
        player.active[0].objects[0].rump.reset();

        player.update(f32::from_bits(0x3eae_147b));
        assert_eq!(player.active[0].objects[0].rump.samples[0].argb >> 24, 32);
        player.active[0].objects[0].rump.reset();

        player.update(0.125);
        assert_eq!(player.active[0].objects[0].rump.samples[0].argb >> 24, 75);
        player.active[0].anchor_pos.x = 20.0;
        player.update(0.125);
        let samples = &player.active[0].objects[0].rump.samples;
        assert_eq!([samples[0].argb >> 24, samples[1].argb >> 24], [75, 37]);
        let left = |index: usize| draws[index].0.borrow().position(0).unwrap().x;
        assert_eq!(left(0), 20.0 - half_width);
        assert_eq!(left(4), 10.0 - half_width);
        assert_eq!(left(3), 20.0 - half_width);
        begin_instance_drain(&mut player.active[0]);
        assert!(entity.visible());
        assert!(player.active[0].objects[0].rump.samples.is_empty());
        assert_eq!(left(4), 0.0);
        assert_eq!(left(0), 20.0 - half_width);
        for (dt, expected) in [(0.016, 98.0), (0.016, 96.0), (0.4, 46.0)] {
            player.update(dt);
            assert_eq!(player.active[0].objects[0].cur_color[3], expected / 255.0);
        }
    }

    #[test]
    #[cfg(not(vita))]
    fn eft_billboard_and_strip_share_the_final_list_and_keep_slot_order() {
        assert_final_list_order(true);
        assert_final_list_order(false);
    }

    #[cfg(not(vita))]
    fn sequence_atlas_fixture_loader() -> Rc<AssetLoader> {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            32,
            32,
            image::Rgba([255; 4]),
        ))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
        let mut files = mini_fs::RamFs::new();
        files.touch("sequence-fixture.png", bytes.into_inner());
        eft_fixture_loader(mini_fs::MiniFs::new(false).mount("/gamedata/effect/Effect/tex", files))
    }

    #[test]
    fn eft_texture_candidates_are_opened_once_each() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use mini_fs::{Entries, RamFile, RamFs, Store};

        struct CountingTextures {
            files: RamFs,
            opens: Rc<RefCell<Vec<std::path::PathBuf>>>,
        }

        impl Store for CountingTextures {
            type File = RamFile;

            fn open_path(&self, path: &Path) -> std::io::Result<Self::File> {
                self.opens.borrow_mut().push(path.to_owned());
                self.files.open_path(path)
            }

            fn entries_path(&self, path: &Path) -> std::io::Result<Entries<'_>> {
                self.files.entries_path(path)
            }
        }

        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2, 4, image::Rgba([255; 4])))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let mut files = RamFs::new();
        files.touch("single-open-fixture.png", vec![0]);
        let valid = bytes.into_inner();
        files.touch("single-open-fixture.dds", valid.clone());
        files.touch("single-open-repeat.dds", vec![0]);
        files.touch("single-open-repeat.tga", valid);
        let opens = Rc::new(RefCell::new(Vec::new()));
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/effect/tex",
            CountingTextures {
                files,
                opens: opens.clone(),
            },
        ));
        let (_, dims) = resolve_eft_texture(&loader, "single-open-fixture.png").unwrap();
        assert_eq!(dims, (2, 4));
        assert_eq!(
            &*opens.borrow(),
            &[
                Path::new("single-open-fixture.png"),
                Path::new("single-open-fixture.dds")
            ]
        );
        opens.borrow_mut().clear();
        assert!(resolve_eft_texture(&loader, "single-open-repeat.dds").is_some());
        assert_eq!(
            &*opens.borrow(),
            &[
                Path::new("single-open-repeat.dds"),
                Path::new("single-open-repeat.tga")
            ]
        );
    }

    #[test]
    #[cfg(not(vita))]
    fn eft_strip_requires_a_resolved_texture_before_creating_geometry() {
        use fileformats::pal4::eft::EftStripAtlas;
        use radiance::scene::CoreScene;

        let loader = sequence_atlas_fixture_loader();
        let scene = CoreScene::create();
        let origin = Vec3::new_zeros();
        let mut player = EftCombatPlayer::new();
        let mut instance = player
            .build_instance(
                None,
                Rc::new(EftEffect {
                    objects: ["missing.png", "sequence-fixture.png"]
                        .into_iter()
                        .flat_map(|texture| {
                            [(false, false), (false, true), (true, false)].map(
                                |(cylinder_creator, animated)| EftObject {
                                    label: String::new(),
                                    kind: EftObjectKind::Strip(EftStrip {
                                        texture: texture.into(),
                                        width: 2.0,
                                        height: 2.0,
                                        cylinder_creator,
                                        cylinder_border_count: 4,
                                        cylinder_loop_count: 1,
                                        straight_creator: !cylinder_creator,
                                        straight_atlas: animated.then_some(EftStripAtlas {
                                            cell_size: [8.0, 8.0],
                                            fps: 8.0,
                                        }),
                                        ..Default::default()
                                    }),
                                },
                            )
                        })
                        .collect(),
                    ..Default::default()
                }),
                origin,
                origin,
                0.0,
                Vec3::new(1.0, 1.0, 1.0),
                false,
                true,
                &scene,
                &loader,
                0,
                false,
            )
            .unwrap();
        for object in &mut instance.objects {
            object.visible = true;
        }
        player.active.push(instance);
        player.update(0.125);

        let (missing, loaded) = player.active[0].objects.split_at(3);
        for object in missing {
            assert!(object.quad_entity.is_none());
            assert_eq!(object.sequence.elapsed, 0.0);
        }
        for object in loaded {
            assert!(object.quad_entity.as_ref().unwrap().visible());
        }
        assert_eq!(loaded[1].sequence.uv_rect(), [0.25, 0.75, 0.5, 1.0]);
    }

    #[test]
    #[cfg(not(vita))]
    fn eft_dynamic_strip_only_samples_with_a_resolved_texture() {
        use radiance::scene::CoreScene;

        let loader = sequence_atlas_fixture_loader();
        let scene = CoreScene::create();
        let origin = Vec3::new_zeros();
        let mut player = EftCombatPlayer::new();
        let mut instance = player
            .build_instance(
                None,
                Rc::new(EftEffect {
                    objects: ["missing.png", "sequence-fixture.png"]
                        .into_iter()
                        .map(|texture| EftObject {
                            label: String::new(),
                            kind: EftObjectKind::DynamicStrip(EftDynamicStrip {
                                texture: texture.into(),
                                width: 2.0,
                                life: 1.0,
                                ..Default::default()
                            }),
                        })
                        .collect(),
                    ..Default::default()
                }),
                origin,
                origin,
                0.0,
                Vec3::new(1.0, 1.0, 1.0),
                false,
                true,
                &scene,
                &loader,
                0,
                false,
            )
            .unwrap();
        for object in &mut instance.objects {
            object.visible = true;
        }
        player.active.push(instance);
        player.update(0.125);
        player.active[0].anchor_pos.x = 10.0;
        player.update(0.125);
        player.prepare_effect_draws(origin);

        let [missing, loaded] = player.active[0].objects.as_slice() else {
            panic!("expected two ribbons");
        };
        assert!(missing.quad_entity.is_none());
        assert!(missing.trail.samples.is_empty());
        assert_eq!(loaded.trail.samples.len(), 2);
        assert!(loaded.quad_entity.as_ref().unwrap().visible());
    }

    #[test]
    #[cfg(not(vita))]
    fn eft_sequence_missing_atlas_disables_updates_but_zero_fps_keeps_initial_cell() {
        use radiance::scene::CoreScene;

        let loader = sequence_atlas_fixture_loader();
        let scene = CoreScene::create();
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let mut player = EftCombatPlayer::new();
        let mut instance = player
            .build_instance(
                None,
                Rc::new(EftEffect {
                    objects: [("missing.png", 60), ("sequence-fixture.png", 0)]
                        .into_iter()
                        .map(|(texture, fps)| EftObject {
                            label: String::new(),
                            kind: EftObjectKind::SequenceAnim(EftSequenceAnim {
                                texture: texture.into(),
                                fps,
                                sub_tex_width: 16.0,
                                sub_tex_height: 16.0,
                                scale_width: 1.0,
                                scale_height: 1.0,
                                color_rgba: [255; 4],
                                ..Default::default()
                            }),
                        })
                        .collect(),
                    ..Default::default()
                }),
                origin,
                origin,
                0.0,
                Vec3::new(1.0, 1.0, 1.0),
                false,
                false,
                &scene,
                &loader,
                0,
                false,
            )
            .unwrap();
        for object in &mut instance.objects {
            object.visible = true;
        }
        begin_instance_drain(&mut instance);
        player.active.push(instance);
        player.update(0.125);

        let [missing, static_cell] = player.active[0].objects.as_slice() else {
            panic!("expected two atlas objects");
        };
        assert!(missing.quad_entity.is_none());
        assert_eq!(missing.sequence.elapsed, 0.0);
        assert_eq!(missing.cur_color[3], missing.base_color[3]);
        assert!(static_cell.quad_entity.as_ref().unwrap().visible());
        assert_eq!(static_cell.sequence.uv_rect(), [0.0, 0.5, 0.5, 1.0]);
        assert!(static_cell.cur_color[3] < static_cell.base_color[3]);
    }

    #[cfg(not(vita))]
    fn assert_final_list_order(billboard_trail: bool) {
        use fileformats::pal4::eft::{EftObject, EftTask};
        use radiance::scene::CoreScene;

        let loader = sequence_atlas_fixture_loader();
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let mut build = |trail: bool| {
            let effect = EftEffect {
                camera_start: 1.0,
                objects: [EftObject {
                    label: "order-test".into(),
                    kind: if trail == billboard_trail {
                        EftObjectKind::Billboard(EftBillboard {
                            width: 2.0,
                            height: 2.0,
                            render_last: true,
                            ..Default::default()
                        })
                    } else {
                        EftObjectKind::Strip(EftStrip {
                            texture: "sequence-fixture.png".into(),
                            width: 2.0,
                            height: 2.0,
                            straight_creator: true,
                            render_last: true,
                            ..Default::default()
                        })
                    },
                }]
                .into_iter()
                .chain((!trail).then(|| EftObject {
                    label: "sequence-between-source-and-copies".into(),
                    kind: EftObjectKind::SequenceAnim(EftSequenceAnim {
                        texture: "sequence-fixture.png".into(),
                        render_last: true,
                        ..Default::default()
                    }),
                }))
                .collect(),
                tasks: if trail {
                    vec![EftTask {
                        object_index: 0,
                        wait_mode: 2,
                        wait_time: 0.0,
                        expect_time: 2.0,
                        kind: EftTaskKind::RumpShadow {
                            life: 1.0,
                            fps: 16.0,
                            max_count: 2,
                            check_change: false,
                        },
                    }]
                } else {
                    vec![]
                },
                ..Default::default()
            };
            player
                .build_instance(
                    None,
                    Rc::new(effect),
                    origin,
                    origin,
                    0.0,
                    Vec3::new(1.0, 1.0, 1.0),
                    false,
                    false,
                    &scene,
                    &loader,
                    0,
                    false,
                )
                .unwrap()
        };
        let trail = build(true);
        let unrelated = build(false);
        let rendering = |instance: &ActiveEftInstance, index: usize| {
            instance.objects[index]
                .quad_entity
                .as_ref()
                .unwrap()
                .get_rendering_component()
                .unwrap()
        };
        let source_and_copies = rendering(&trail, 0);
        let other = rendering(&unrelated, 0);
        let sequence = rendering(&unrelated, 1);
        let order = || {
            [
                source_and_copies.transparent_order(0),
                other.transparent_order(0),
                sequence.transparent_order(0),
                source_and_copies.transparent_order(1),
                source_and_copies.transparent_order(2),
            ]
        };
        assert_eq!(
            order(),
            [Some((255, 0)), Some((255, 1)), Some((255, 2)), None, None]
        );
        player.active.extend([trail, unrelated]);
        player.update(0.0);
        let expected = [
            Some((255, 0)),
            Some((255, 1)),
            Some((255, 2)),
            Some((255, 3)),
            Some((255, 4)),
        ];
        assert_eq!(order(), expected);
        for _ in 0..3 {
            player.update(0.125);
        }
        let samples = &player.active[0].objects[0].rump.samples;
        assert_eq!([samples[0].slot, samples[1].slot], [1, 0]);
        assert_eq!(order(), expected);
        player.update(1.5);
        assert_eq!(order(), expected);
        player.update(0.125);
        assert_eq!(
            order(),
            [Some((255, 0)), Some((255, 1)), Some((255, 2)), None, None]
        );
        assert!(player.active[0].objects[0].rump.samples.is_empty());
    }

    #[test]
    #[cfg(not(vita))]
    fn eft_nested_play_keeps_prepared_source_order_and_reregisters_after_stop() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use fileformats::pal4::eft::EftSubEffect;
        use radiance::scene::CoreScene;

        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false));
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let billboard = || EftObject {
            label: "billboard".into(),
            kind: EftObjectKind::Billboard(EftBillboard {
                width: 2.0,
                height: 2.0,
                render_last: true,
                ..Default::default()
            }),
        };
        let task = |wait_time, expect_time, kind| EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time,
            expect_time,
            kind,
        };
        let child = EftEffect {
            objects: vec![billboard()],
            tasks: vec![task(
                0.0,
                4.0,
                EftTaskKind::RumpShadow {
                    life: 1.0,
                    fps: 16.0,
                    max_count: 2,
                    check_change: false,
                },
            )],
            ..Default::default()
        };
        let play = EftTaskKind::PlayEffect { looping: false };
        let effect = EftEffect {
            objects: vec![
                EftObject {
                    label: "nested".into(),
                    kind: EftObjectKind::SubEffect(EftSubEffect {
                        scale: [1.0; 3],
                        effect: Some(Box::new(child)),
                        ..Default::default()
                    }),
                },
                billboard(),
            ],
            tasks: vec![
                task(0.0, 0.0, play.clone()),
                task(0.5, 0.0, EftTaskKind::StopEffect { smooth: false }),
                task(1.0, 0.0, play),
            ],
            ..Default::default()
        };
        let instance = player
            .build_instance(
                None,
                Rc::new(effect),
                origin,
                origin,
                0.0,
                Vec3::new(1.0, 1.0, 1.0),
                false,
                false,
                &scene,
                &loader,
                0,
                false,
            )
            .unwrap();
        let rendering = |object: &EftObjectRuntime| {
            object
                .quad_entity
                .as_ref()
                .unwrap()
                .get_rendering_component()
                .unwrap()
        };
        let sub = instance.objects[0].sub_instance.as_ref().unwrap();
        let child_draws = rendering(&sub.objects[0]);
        let sibling = rendering(&instance.objects[1]);
        let order = || {
            [
                child_draws.transparent_order(0),
                child_draws.transparent_order(1),
                child_draws.transparent_order(2),
            ]
        };
        assert_eq!(order(), [Some((255, 0)), None, None]);
        player.active.push(instance);
        player.update(0.0);
        assert_eq!(order(), [Some((255, 0)), Some((255, 2)), Some((255, 3))]);
        player.update(0.625);
        assert_eq!(order(), [Some((255, 0)), None, None]);
        player.update(0.5);
        assert_eq!(order(), [Some((255, 4)), Some((255, 5)), Some((255, 6))]);
        assert_eq!(sibling.transparent_order(0), Some((255, 1)));
    }

    #[test]
    #[cfg(not(vita))]
    fn eft_ordinary_quads_draw_by_class_not_registration_order() {
        use radiance::scene::CoreScene;

        let loader = sequence_atlas_fixture_loader();
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        player.next_particle_order.set(20);
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let instance = player
            .build_instance(
                None,
                Rc::new(EftEffect {
                    objects: [
                        EftObjectKind::Particle(EftParticle {
                            max_prt: 1,
                            ..Default::default()
                        }),
                        EftObjectKind::DynamicStrip(EftDynamicStrip {
                            texture: "sequence-fixture.png".into(),
                            width: 2.0,
                            life: 1.0,
                            ..Default::default()
                        }),
                        EftObjectKind::Cylinder(EftCylinder {
                            sides: 5,
                            ..Default::default()
                        }),
                        EftObjectKind::Strip(EftStrip {
                            texture: "sequence-fixture.png".into(),
                            straight_creator: true,
                            ..Default::default()
                        }),
                        EftObjectKind::Particle(EftParticle {
                            max_prt: 1,
                            render_before_clump: true,
                            ..Default::default()
                        }),
                        EftObjectKind::SequenceAnim(EftSequenceAnim {
                            texture: "sequence-fixture.png".into(),
                            ..Default::default()
                        }),
                        EftObjectKind::Billboard(EftBillboard::default()),
                        EftObjectKind::Thunder(EftThunder {
                            texture: "sequence-fixture.png".into(),
                            ..Default::default()
                        }),
                    ]
                    .into_iter()
                    .map(|kind| EftObject {
                        label: String::new(),
                        kind,
                    })
                    .collect(),
                    ..Default::default()
                }),
                origin,
                origin,
                0.0,
                Vec3::new(1.0, 1.0, 1.0),
                false,
                false,
                &scene,
                &loader,
                0,
                false,
            )
            .unwrap();
        let mut order = instance
            .objects
            .iter()
            .map(|object| {
                object
                    .quad_entity
                    .as_ref()
                    .unwrap()
                    .get_rendering_component()
                    .unwrap()
                    .transparent_order(0)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        order.sort_unstable();
        assert_eq!(
            order,
            [
                (2, 6),
                (3, 5),
                (4, 4),
                (5, 3),
                (6, 2),
                (7, 1),
                (9, 0),
                (10, 20)
            ]
        );
    }

    #[test]
    fn eft_nested_static_strip_uses_the_authored_transform_order() {
        for (rotate_before_scale, top_left, bottom_right) in [
            (
                false,
                [-9.743782, 6.968006, 76.59679],
                [-0.256218, 49.031994, 31.403214],
            ),
            (
                true,
                [-2.067906, 10.797395, 94.47166],
                [-7.932094, 45.202606, 13.528346],
            ),
        ] {
            let mut player = nested_sub_effect_player();
            let root = &mut player.active[0];
            root.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
            let parent = &mut root.objects[0];
            parent.base_pos = Vec3::new(10.0, 20.0, 30.0);
            parent.cur_pos = parent.base_pos;
            parent.cur_rot = Vec3::new(0.0, 0.0, 90.0);
            parent.cur_scale = Vec3::new(2.0, 3.0, 4.0);
            let child = parent.sub_instance.as_deref_mut().unwrap();
            Rc::make_mut(&mut child.effect).objects[0].kind = EftObjectKind::Strip(EftStrip {
                width: 8.0,
                height: 6.0,
                rotate_before_scale,
                straight_creator: true,
                straight_face_count: 1,
                ..Default::default()
            });
            let object = &mut child.objects[0];
            object.base_pos = Vec3::new(4.0, 5.0, 6.0);
            object.base_rot = Vec3::new(13.0, 29.0, 47.0);
            object.base_scale = Vec3::new(2.0, 3.0, 4.0);
            let entity = CoreEntity::create("nested-static-strip".into(), false);
            let draw = capture_quad_mesh(&entity, 1);
            object.quad_entity = Some(entity.clone());
            object.quad_capacity = 1;

            player.update(0.0);

            assert!(entity.visible());
            let vertices = draw.0.borrow();
            for (index, expected) in [(0, top_left), (3, bottom_right)] {
                let vertex = vertices.position(index).unwrap();
                for (actual, expected) in [vertex.x, vertex.y, vertex.z].into_iter().zip(expected) {
                    assert!(
                        (actual - expected).abs() < 0.00003,
                        "{actual} vs {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn eft_sequence_bottom_anchor_stays_at_the_authored_position_after_roll() {
        let entity = CoreEntity::create("sequence-origin".into(), false);
        let draw = capture_quad_mesh(&entity, 1);
        for (bottom_anchored, left, right) in [(false, -9.0, 3.0), (true, -15.0, -3.0)] {
            let spec = EftSequenceAnim {
                sub_tex_width: 8.0,
                sub_tex_height: 6.0,
                bottom_anchored,
                ..Default::default()
            };
            update_sequence_anim_quad_mesh(
                &entity,
                true,
                &spec,
                [0.0, 0.0, 1.0, 1.0],
                &Mat44::new_identity(),
                Vec3::new(-3.0, 4.0, 7.0),
                Vec3::new(2.0, 3.0, 1.0),
                90.0,
                [1.0; 4],
                (Vec3::EAST, Vec3::UP),
            );
            let vertices = draw.0.borrow();
            for (index, (x, y)) in [(left, -8.0), (left, 16.0), (right, -8.0), (right, 16.0)]
                .into_iter()
                .enumerate()
            {
                let v = vertices.position(index).unwrap();
                assert!((v.x - x).abs() < 0.00001, "{index}: {}", v.x);
                assert!((v.y - y).abs() < 0.00001, "{index}: {}", v.y);
                assert_eq!(v.z, 7.0);
            }
        }
    }

    #[test]
    fn eft_billboard_bottom_anchor_moves_source_and_afterimage_along_rolled_up() {
        let entity = CoreEntity::create("billboard-origin".into(), false);
        let draws = capture_quad_meshes(&entity, [1, 1]);
        let spec = EftBillboard {
            width: 8.0,
            height: 6.0,
            rotate: [90.0, 0.0, 0.0],
            scale_width: 2.0,
            scale_height: 3.0,
            bottom_anchored: true,
            ..Default::default()
        };
        let source_origin = Vec3::new(-3.0, 4.0, 7.0);
        let faced_origins = RefCell::new(Vec::new());
        update_billboard_quad_mesh(
            &entity,
            2,
            true,
            &Mat44::new_identity(),
            source_origin,
            &spec,
            Vec3::new(2.0, 3.0, 1.0),
            90.0,
            [1.0; 4],
            &[EftRumpSample {
                frame: Mat44::new_identity(),
                slot: 0,
                age: 0.0,
                source_argb: u32::MAX,
                argb: u32::MAX,
            }],
            |pos| {
                faced_origins.borrow_mut().push((pos.x, pos.y, pos.z));
                (Vec3::EAST, Vec3::UP)
            },
        );
        assert_eq!(*faced_origins.borrow(), [(-3.0, 4.0, 7.0), (0.0, 0.0, 0.0)]);
        for (draw, origin) in draws.iter().zip([source_origin, Vec3::new(0.0, 0.0, 0.0)]) {
            let vertices = draw.0.borrow();
            for (index, (dx, dy)) in [(-12.0, -12.0), (-12.0, 12.0), (0.0, -12.0), (0.0, 12.0)]
                .into_iter()
                .enumerate()
            {
                let v = vertices.position(index).unwrap();
                assert!((v.x - origin.x - dx).abs() < 0.00001, "{index}: {}", v.x);
                assert!((v.y - origin.y - dy).abs() < 0.00001, "{index}: {}", v.y);
                assert_eq!(v.z, origin.z);
            }
        }
    }

    #[test]
    fn eft_source_quads_with_low_alpha_still_obey_visibility_and_clipping() {
        for kind in [
            EftObjectKind::Billboard(EftBillboard {
                width: 8.0,
                height: 6.0,
                ..Default::default()
            }),
            EftObjectKind::SequenceAnim(EftSequenceAnim {
                sub_tex_width: 8.0,
                sub_tex_height: 6.0,
                fps: 8,
                ..Default::default()
            }),
            EftObjectKind::Strip(EftStrip {
                straight_creator: true,
                width: 8.0,
                height: 6.0,
                ..Default::default()
            }),
            EftObjectKind::Strip(EftStrip {
                cylinder_creator: true,
                cylinder_border_count: 4,
                cylinder_loop_count: 1,
                cylinder_top_radius: 5.0,
                cylinder_bottom_radius: 5.0,
                width: 8.0,
                height: 6.0,
                ..Default::default()
            }),
            EftObjectKind::Cylinder(EftCylinder {
                sides: 4,
                angle: 360,
                top_radius: 5.0,
                bottom_radius: 5.0,
                height: 6.0,
                ..Default::default()
            }),
        ] {
            let capacity = match &kind {
                EftObjectKind::Strip(spec) => strip_quad_count(spec),
                EftObjectKind::Cylinder(spec) => cylinder_quad_count(spec),
                _ => 1,
            };
            let mut player = nested_sub_effect_player();
            let mut instance = player.active[0].objects[0].sub_instance.take().unwrap();
            instance.duration = 0.0;
            instance.anchor_pos = Vec3::new(1201.0, 0.0, 0.0);
            let effect = Rc::make_mut(&mut instance.effect);
            effect.tasks.clear();
            effect.distance_clip = 1.0;
            effect.objects[0].kind = kind;
            instance.task_clocks.clear();
            let entity = CoreEntity::create("low-alpha-quad".into(), false);
            let draw = capture_quad_mesh(&entity, capacity);
            let object = &mut instance.objects[0];
            object.quad_entity = Some(entity.clone());
            object.quad_capacity = capacity;
            object.cur_pos = Vec3::new_zeros();
            object.visible = true;
            player.active[0] = *instance;

            for alpha in [0_u8, 1] {
                player.active[0].objects[0].cur_color[3] = f32::from(alpha) / 255.0;
                player.update(0.0);
                player.prepare_effect_draws(Vec3::new(1.0, 0.0, 0.0));
                assert!(entity.visible());
                let vertices = draw.0.borrow();
                let a = vertices.position(0).unwrap();
                let b = vertices.position(1).unwrap();
                assert_ne!([a.x, a.y, a.z], [b.x, b.y, b.z]);
                drop(vertices);
                player.prepare_effect_draws(Vec3::new_zeros());
                assert!(!entity.visible());
            }
            player.active[0].objects[0].visible = false;
            player.update(0.0);
            player.prepare_effect_draws(Vec3::new(1.0, 0.0, 0.0));
            assert!(!entity.visible());
        }
    }

    #[test]
    fn eft_thunder_submits_low_alpha_only_with_a_visible_segment() {
        let entity = CoreEntity::create("low-alpha-thunder".into(), false);
        let draw = capture_quad_mesh(&entity, 1);
        let rows = [
            [Vec3::new_zeros(), Vec3::EAST],
            [Vec3::UP, Vec3::new(1.0, 1.0, 0.0)],
        ];
        for (visible, row_count, alpha, submitted) in [
            (true, 2, 0, true),
            (true, 2, 1, true),
            (false, 2, 1, false),
            (true, 1, 1, false),
        ] {
            let color = [1.0, 1.0, 1.0, alpha as f32 / 255.0];
            update_thunder_quad_mesh(&entity, visible, &rows[..row_count], 1, color);
            assert_eq!(entity.visible(), submitted);
            if submitted {
                assert_eq!(draw.0.borrow().position(3).unwrap().y, 1.0);
            }
        }
    }

    #[test]
    fn eft_sequence_atlas_steps_once_per_visible_tick_and_restarts_at_bottom() {
        let mut player = nested_sub_effect_player();
        let mut instance = player.active[0].objects[0].sub_instance.take().unwrap();
        instance.duration = 0.0;
        Rc::make_mut(&mut instance.effect).tasks.clear();
        instance.task_clocks.clear();
        let spec = EftSequenceAnim {
            sub_tex_width: 40.0,
            sub_tex_height: 30.0,
            fps: 8,
            ..Default::default()
        };
        let object = &mut instance.objects[0];
        object.sequence = EftSequencePlayback::from_atlas((100, 80), [40.0, 30.0]);
        Rc::make_mut(&mut instance.effect).objects[0].kind = EftObjectKind::SequenceAnim(spec);
        let entity = CoreEntity::create("sequence-atlas".into(), false);
        let draw = capture_quad_mesh(&entity, 1);
        object.quad_entity = Some(entity.clone());
        player.active[0] = *instance;

        let first = [0.0, 0.375, 0.4, 0.75];
        let second = [0.4, 0.375, 0.8, 0.75];
        let third = [0.0, 0.0, 0.4, 0.375];
        let fourth = [0.4, 0.0, 0.8, 0.375];
        let below_half_period = f32::from_bits(0.0625_f32.to_bits() - 1);
        for (visible, dt, expected) in [
            (false, 0.5, None),
            (true, 0.0625, Some(first)),
            (true, below_half_period, Some(second)),
            (true, 0.0, Some(second)),
            (true, 0.5, Some(third)),
            (true, 0.0625, Some(third)),
            (false, 0.5, None),
            (true, 0.0625, Some(fourth)),
            (true, 0.125, Some(first)),
            (true, 0.125, Some(second)),
        ] {
            player.active[0].objects[0].visible = visible;
            player.update(dt);
            assert_eq!(entity.visible(), visible);
            if let Some(expected) = expected {
                let vertices = draw.0.borrow();
                let tl = vertices.tex_coord(0).unwrap();
                let br = vertices.tex_coord(3).unwrap();
                assert_eq!([tl.x, tl.y, br.x, br.y], expected);
            }
        }
        restart_instance(&mut player.active[0]);
        player.active[0].objects[0].visible = true;
        player.update(0.0);
        let vertices = draw.0.borrow();
        let tl = vertices.tex_coord(0).unwrap();
        let br = vertices.tex_coord(3).unwrap();
        assert_eq!([tl.x, tl.y, br.x, br.y], first);
        drop(vertices);

        let clip_fixture = &mut player.active[0];
        clip_fixture.anchor_pos = Vec3::new(1201.0, 0.0, 0.0);
        clip_fixture.objects[0].cur_pos = Vec3::new_zeros();
        Rc::make_mut(&mut clip_fixture.effect).distance_clip = 1.0;
        player.update(0.125);
        player.prepare_effect_draws(Vec3::new_zeros());
        assert!(!entity.visible());
        player.update(0.125);
        player.prepare_effect_draws(Vec3::new(1.0, 0.0, 0.0));
        assert!(entity.visible());
        assert_eq!(player.active[0].objects[0].sequence.uv_rect(), third);
    }

    #[test]
    fn eft_sequence_atlas_steps_at_the_native_integer_fps_boundary() {
        let mut player = nested_sub_effect_player();
        let mut instance = player.active[0].objects[0].sub_instance.take().unwrap();
        instance.duration = 0.0;
        let effect = Rc::make_mut(&mut instance.effect);
        effect.tasks.clear();
        instance.task_clocks.clear();
        effect.objects[0].kind = EftObjectKind::SequenceAnim(EftSequenceAnim {
            fps: 16_777_217,
            ..Default::default()
        });
        instance.objects[0].visible = true;
        instance.objects[0].sequence = EftSequencePlayback::from_atlas((16, 8), [8.0, 8.0]);
        player.active[0] = *instance;
        let native_period = f32::from_bits(0x337f_ffff);
        let just_below = f32::from_bits(native_period.to_bits() - 1);

        player.update(just_below);
        assert_eq!(player.active[0].objects[0].sequence.uv_rect()[0], 0.0);
        restart_instance(&mut player.active[0]);
        player.active[0].objects[0].visible = true;
        player.update(native_period);
        assert_eq!(player.active[0].objects[0].sequence.uv_rect()[0], 0.5);
    }

    #[test]
    fn eft_atlas_compares_the_renderware_precision_clock_sum() {
        let period = 0.1_f32;
        let initial_elapsed = f32::from_bits(0x3c4c_cccd);
        for (dt, expected_u) in [(0x3db3_3332, 0.0), (0x3db3_3333, 0.25)] {
            let mut playback = EftSequencePlayback::from_atlas((256, 256), [64.0, 64.0]);
            playback.advance(initial_elapsed, period);
            playback.advance(f32::from_bits(dt), period);
            assert_eq!(playback.uv_rect()[0], expected_u);
        }
    }

    #[test]
    fn eft_atlas_rounds_grid_division_before_truncating() {
        let cell = [f32::from_bits(0x406a_aaab), f32::from_bits(0x4096_db6e)];
        let playback = EftSequencePlayback::from_atlas((11, 33), cell);
        assert_eq!(playback.grid, (3, 7));
        assert_eq!(
            playback.uv_rect().map(f32::to_bits),
            [0, 0x3f5b_6db8, 0x3eaa_aaab, 0x3f80_0001]
        );
    }

    #[test]
    fn eft_sequence_atlas_wrap_and_restart_restore_the_bottom_uv() {
        let mut player = nested_sub_effect_player();
        let mut instance = player.active[0].objects[0].sub_instance.take().unwrap();
        instance.objects[0].sequence = EftSequencePlayback::from_atlas((11, 33), [11.0, 5.0]);
        let playback = &mut instance.objects[0].sequence;
        let uv_bits = |state: &EftSequencePlayback| state.uv_rect().map(f32::to_bits);
        let initial = [0, 0x3f41_f07c, 0x3f80_0000, 0x3f68_ba2e];
        assert_eq!(uv_bits(playback), initial);
        for _ in 0..6 {
            playback.advance(0.125, 0.125);
        }
        assert_eq!(uv_bits(playback), initial);
        playback.advance(0.125, 0.125);
        assert_ne!(uv_bits(playback), initial);
        restart_instance(&mut instance);
        assert_eq!(uv_bits(&instance.objects[0].sequence), initial);
    }

    #[test]
    fn eft_straight_atlas_replays_saved_uvs_and_retains_partial_time() {
        use fileformats::pal4::eft::EftStripAtlas;

        let mut player = nested_sub_effect_player();
        let mut instance = player.active[0].objects[0].sub_instance.take().unwrap();
        Rc::make_mut(&mut instance.effect).objects[0].kind = EftObjectKind::Strip(EftStrip {
            straight_creator: true,
            straight_atlas: Some(EftStripAtlas {
                cell_size: [11.0, 5.0],
                fps: 8.0,
            }),
            ..Default::default()
        });
        instance.objects[0].sequence = EftSequencePlayback::from_atlas((11, 33), [11.0, 5.0]);
        let playback = &mut instance.objects[0].sequence;
        let initial = [0, 0x3f41_f07c, 0x3f80_0000, 0x3f68_ba2e];
        assert_eq!(playback.uv_rect().map(f32::to_bits), initial);
        playback.advance(0.125, 0.125);
        assert_ne!(playback.uv_rect().map(f32::to_bits), initial);
        playback.advance(0.0625, 0.125);

        restart_instance(&mut instance);
        let playback = &mut instance.objects[0].sequence;
        assert_eq!(playback.uv_rect().map(f32::to_bits), initial);
        playback.advance(0.0625, 0.125);
        assert_ne!(playback.uv_rect().map(f32::to_bits), initial);

        let mut oversized = EftSequencePlayback::from_atlas((11, 33), [20.0, 40.0]);
        let [u0, v0, u1, v1] = oversized.uv_rect();
        assert_eq!([u0, v0, u1], [0.0, -40.0 / 33.0, 20.0 / 11.0]);
        assert!(v1.abs() < f32::EPSILON);
        oversized.advance(0.125, 0.125);
        assert_eq!(oversized.uv_rect(), [u0, v0, u1, 0.0]);
    }

    #[test]
    fn eft_sequence_atlas_oversized_cells_preserve_native_wrap_per_axis() {
        for (cell, first_tick, second_tick) in [
            (
                [20.0, 5.0],
                [0, 0x3f1b_26ca, 0x3fe8_ba2f, 0x3f41_f07c],
                [0, 0x3ee8_ba2f, 0x3fe8_ba2f, 0x3f1b_26ca],
            ),
            (
                [5.0, 40.0],
                [0x3ee8_ba2f, 0xbf9b_26ca, 0x3f68_ba2f, 0],
                [0, 0xbf9b_26ca, 0x3ee8_ba2f, 0],
            ),
            (
                [20.0, 40.0],
                [0, 0xbf9b_26ca, 0x3fe8_ba2f, 0],
                [0, 0xbf9b_26ca, 0x3fe8_ba2f, 0],
            ),
        ] {
            let mut playback = EftSequencePlayback::from_atlas((11, 33), cell);
            for expected in [first_tick, second_tick] {
                playback.advance(0.125, 0.125);
                assert_eq!(playback.uv_rect().map(f32::to_bits), expected);
            }
        }
    }

    #[test]
    fn eft_sequence_atlas_preserves_fractional_signed_and_zero_cell_geometry() {
        let entity = CoreEntity::create("sequence-cell-dimensions".into(), false);
        let draw = capture_quad_mesh(&entity, 1);
        let identity = Mat44::new_identity();
        for (cell, first, next) in [
            (
                [0.5, 0.25],
                [0, 0x3f7e_0f84, 0x3d3a_2e8c, 0x3f80_0000],
                [0x3d3a_2e8c, 0x3f7e_0f84, 0x3dba_2e8c, 0x3f80_0000],
            ),
            (
                [-5.0, -4.0],
                [0x8000_0000, 0x3f8b_a2e9, 0xbee8_ba2f, 0x3f78_3e10],
                [0x8000_0000, 0x3f8b_a2e9, 0xbee8_ba2f, 0x3f78_3e10],
            ),
            ([0.0, 0.0], [0, 0x8000_0000, 0, 0], [0, 0x8000_0000, 0, 0]),
        ] {
            let spec = EftSequenceAnim {
                sub_tex_width: cell[0],
                sub_tex_height: cell[1],
                ..Default::default()
            };
            let mut playback = EftSequencePlayback::from_atlas((11, 33), cell);
            assert_eq!(playback.uv_rect().map(f32::to_bits), first);
            playback.advance(0.125, 0.125);
            assert_eq!(playback.uv_rect().map(f32::to_bits), next);
            update_sequence_anim_quad_mesh(
                &entity,
                true,
                &spec,
                playback.uv_rect(),
                &identity,
                Vec3::new_zeros(),
                Vec3::new(1.0, 1.0, 1.0),
                0.0,
                [1.0; 4],
                (Vec3::EAST, Vec3::UP),
            );
            let vertices = draw.0.borrow();
            let top_left = vertices.position(0).unwrap();
            let bottom_right = vertices.position(3).unwrap();
            assert_eq!(
                [bottom_right.x - top_left.x, top_left.y - bottom_right.y],
                cell
            );
        }
    }

    #[test]
    #[ignore = "requires extracted original EFT and DDS assets; set PAL4_ASSET_ROOT"]
    fn eft_shipped_straight_strip_atlas_animates_and_retains_partial_reset_time() {
        use fileformats::pal4::eft::EftFile;

        let directory = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let bytes = std::fs::read(directory.join("script/H_B06_X02.1.eft")).unwrap();
        let effect = EftFile::read(&bytes).unwrap().decode();
        let strip = effect
            .objects
            .into_iter()
            .find(|object| matches!(&object.kind, EftObjectKind::Strip(s) if s.straight_atlas.is_some()))
            .expect("shipped strip with atlas");
        let EftObjectKind::Strip(spec) = &strip.kind else {
            unreachable!()
        };
        let atlas = spec.straight_atlas.as_ref().unwrap();
        let tex_path =
            std::path::PathBuf::from(spec.texture.replace('\\', "/")).with_extension("dds");
        let dds = std::fs::read(directory.join("tex").join(tex_path)).unwrap();
        assert_eq!(&dds[..4], b"DDS ");
        let height = u32::from_le_bytes(dds[12..16].try_into().unwrap());
        let width = u32::from_le_bytes(dds[16..20].try_into().unwrap());
        assert_eq!((width, height), (256, 256));

        let mut player = nested_sub_effect_player();
        let mut instance = player.active[0].objects[0].sub_instance.take().unwrap();
        instance.duration = 0.0;
        instance.task_clocks.clear();
        let object = &mut instance.objects[0];
        object.sequence = EftSequencePlayback::from_atlas((width, height), atlas.cell_size);
        object.quad_capacity = strip_quad_count(spec);
        let entity = CoreEntity::create("strip-atlas".into(), false);
        let draw = capture_quad_mesh(&entity, object.quad_capacity);
        object.quad_entity = Some(entity.clone());
        let effect = Rc::make_mut(&mut instance.effect);
        effect.tasks.clear();
        effect.objects[0] = strip;
        player.active[0] = *instance;

        let mut tick = |visible, dt, expected| {
            player.active[0].objects[0].visible = visible;
            player.update(dt);
            assert_eq!(entity.visible(), visible);
            if let Some(expected) = expected {
                let vertices = draw.0.borrow();
                let tl = vertices.tex_coord(0).unwrap();
                let br = vertices.tex_coord(3).unwrap();
                assert_eq!([tl.x, tl.y, br.x, br.y], expected);
            }
        };
        let first = [0.0, 0.75, 0.25, 1.0];
        let second = [0.25, 0.75, 0.5, 1.0];
        for (visible, dt, expected) in [
            (true, 0.0625, Some(first)),
            (false, 0.5, None),
            (true, 0.5, Some(second)),
            (true, 0.125, Some([0.5, 0.75, 0.75, 1.0])),
            (true, 0.125, Some([0.75, 0.75, 1.0, 1.0])),
            (true, 0.125, Some([0.0, 0.5, 0.25, 0.75])),
            (true, 0.0625, Some([0.0, 0.5, 0.25, 0.75])),
        ] {
            tick(visible, dt, expected);
        }
        restart_instance(&mut player.active[0]);
        player.active[0].objects[0].visible = true;
        player.update(0.0);
        assert_eq!(player.active[0].objects[0].sequence.uv_rect(), first);
        player.update(0.0625);
        let vertices = draw.0.borrow();
        let tl = vertices.tex_coord(0).unwrap();
        let br = vertices.tex_coord(3).unwrap();
        assert_eq!([tl.x, tl.y, br.x, br.y], second);
        drop(vertices);

        restart_instance(&mut player.active[0]);
        player.active[0].objects[0].visible = true;
        player.update(f32::from_bits(0x3c4c_cccd));
        assert_eq!(player.active[0].objects[0].sequence.uv_rect(), first);
        player.update(f32::from_bits(0x3db3_3333));
        let vertices = draw.0.borrow();
        let tl = vertices.tex_coord(0).unwrap();
        let br = vertices.tex_coord(3).unwrap();
        assert_eq!([tl.x, tl.y, br.x, br.y], second);
    }

    #[test]
    #[ignore = "requires extracted original EFT and DDS assets; set PAL4_ASSET_ROOT"]
    fn eft_released_straight_atlas_rewinds_its_cell_but_keeps_partial_time() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let directory = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&directory)),
        );
        let scene = CoreScene::create();
        let origin = Vec3::new_zeros();
        let mut player = EftCombatPlayer::new();
        let start = |player: &mut EftCombatPlayer, tag| {
            assert!(player.play_looping_tagged(
                tag,
                "H_B06_X02.1",
                origin,
                origin,
                &scene,
                &loader
            ));
            let instance = player.active.last_mut().unwrap();
            Rc::make_mut(&mut instance.effect).tasks.clear();
            instance.task_clocks.clear();
            instance
                .effect
                .objects
                .iter()
                .position(|def| matches!(&def.kind, EftObjectKind::Strip(s) if s.straight_atlas.is_some()))
                .unwrap()
        };
        let strip = start(&mut player, "atlas");
        player.active[0].objects[strip].visible = true;
        player.update(0.125);
        player.update(0.0625);
        let first = [0.0, 0.75, 0.25, 1.0];
        let second = [0.25, 0.75, 0.5, 1.0];
        assert_eq!(player.active[0].objects[strip].sequence.uv_rect(), second);
        player.stop_tag("atlas");

        let strip = start(&mut player, "reused");
        let instance = &mut player.active[0];
        assert_eq!(instance.objects[strip].sequence.uv_rect(), first);
        instance.objects[strip].visible = true;
        player.update(0.0625);
        assert_eq!(player.active[0].objects[strip].sequence.uv_rect(), second);
    }

    #[test]
    #[ignore = "requires extracted original EFT assets; set PAL4_ASSET_ROOT"]
    fn eft_quad_position_persists_in_rendered_meshes_until_reset() {
        use fileformats::pal4::eft::EftFile;

        let dir = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script");
        for (file, nested, label, steps) in [
            (
                "H_090.eft",
                false,
                "yzt",
                [(0.0, 341.0), (0.125, 228.5), (0.25, 3.5), (0.125, 3.5)],
            ),
            (
                "H_401_X01_1.eft",
                true,
                "xlz",
                [(0.0, 15.0), (0.125, 29.583332), (0.25, 50.0), (0.125, 50.0)],
            ),
            (
                "H_496_X01.eft",
                false,
                "tdt2.1",
                [(0.5, 100.0), (0.5, 50.0), (0.75, 0.0), (0.125, 0.0)],
            ),
        ] {
            let authored = EftFile::read(&std::fs::read(dir.join(file)).unwrap())
                .unwrap()
                .decode();
            let effect = if nested {
                let EftObjectKind::SubEffect(child) = &authored
                    .objects
                    .iter()
                    .find(|object| object.label == "rq")
                    .unwrap()
                    .kind
                else {
                    panic!("expected the original animated quad's parent");
                };
                child.effect.as_ref().unwrap()
            } else {
                &authored
            };
            let index = effect
                .objects
                .iter()
                .position(|o| o.label == label)
                .unwrap();
            let definition = &effect.objects[index];
            let (position, cylinder_sides) = match &definition.kind {
                EftObjectKind::Cylinder(spec) => (spec.position, Some(spec.sides as usize)),
                EftObjectKind::SequenceAnim(spec) => (spec.position, None),
                EftObjectKind::Strip(spec) => (spec.position, None),
                _ => unreachable!(),
            };
            let mut task = effect
                .tasks
                .iter()
                .find(|t| t.object_index == index && matches!(t.kind, EftTaskKind::Position { .. }))
                .unwrap()
                .clone();
            task.object_index = 0;

            let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
            let instance = &mut player.active[0];
            instance.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
            let runtime = &mut instance.objects[0];
            runtime.cur_color = [1.0; 4];
            runtime.base_color = runtime.cur_color;
            runtime.base_pos = vec3_from(position);
            runtime.cur_pos = runtime.base_pos;
            runtime.sub_instance = None;
            runtime.quad_capacity = cylinder_sides.unwrap_or(1);
            let quad = CoreEntity::create(label.into(), false);
            let draw = capture_quad_mesh(&quad, runtime.quad_capacity);
            runtime.quad_entity = Some(quad.clone());
            let effect = Rc::make_mut(&mut instance.effect);
            effect.objects[0] = definition.clone();
            effect.tasks[0] = task;
            keep_position_fixture_visible(instance);

            let mesh_y = || {
                assert!(quad.visible());
                let vertices = draw.0.borrow();
                if cylinder_sides.is_some() {
                    vertices.position(1).unwrap().y
                } else {
                    (vertices.position(0).unwrap().y + vertices.position(2).unwrap().y) * 0.5
                }
            };
            for (dt, y) in steps {
                player.update(dt);
                assert!((mesh_y() - y).abs() < 1e-5, "{file}, y={y}");
            }
            restart_instance(&mut player.active[0]);
            player.update(0.0);
            assert!((mesh_y() - steps[0].1).abs() < 1e-5, "{file}, reset");
        }
    }

    #[test]
    fn eft_dynamic_strip_admits_endpoint_movement_and_retains_the_baseline() {
        let mut trail = EftDynamicStripTrail::default();
        let spec = EftDynamicStrip {
            width: 2.0,
            life: 0.5,
            ..Default::default()
        };
        for (y, roll, dt, samples) in [
            (0.0, 0.0, 0.0, 1),
            (0.00005, 0.0, 0.0, 1),
            (0.0001, 0.0, 0.0, 2),
            (0.0, 0.0, 0.0, 3),
            (0.0, 90.0, 0.0, 4),
            (0.0, 90.0, 0.5, 0),
            (0.0, 90.0, 0.0, 0),
            (0.001, 90.0, 0.0, 1),
        ] {
            let frame = particle_emitter_matrix(
                Vec3::new(0.0, y, 0.0),
                Vec3::new(0.0, 0.0, roll),
                Vec3::new(1.0, 1.0, 1.0),
            );
            trail.update(true, &frame, &spec, dt);
            assert_eq!(trail.samples.len(), samples, "y={y}, roll={roll}, dt={dt}");
        }
    }

    #[test]
    #[ignore = "requires extracted original EFF13.eft; set PAL4_ASSET_ROOT"]
    fn eft_dynamic_strip_position_moves_the_trail_head_without_rewriting_history() {
        use fileformats::pal4::eft::EftFile;

        let file = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script/EFF13.eft");
        let authored = EftFile::read(&std::fs::read(file).unwrap())
            .unwrap()
            .decode();
        let index = authored
            .objects
            .iter()
            .position(|o| o.label == "tdtd")
            .unwrap();
        let definition = &authored.objects[index];
        let EftObjectKind::DynamicStrip(spec) = &definition.kind else {
            panic!("expected the original moving trail");
        };
        let mut task = authored
            .tasks
            .into_iter()
            .find(|t| t.object_index == index && matches!(t.kind, EftTaskKind::Position { .. }))
            .unwrap();
        task.object_index = 0;

        let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        instance.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
        let runtime = &mut instance.objects[0];
        runtime.base_pos = vec3_from(spec.position);
        runtime.cur_pos = runtime.base_pos;
        runtime.sub_instance = None;
        runtime.quad_capacity = 8;
        let effect = Rc::make_mut(&mut instance.effect);
        effect.objects[0] = definition.clone();
        effect.tasks[0] = task;
        keep_position_fixture_visible(instance);

        for (dt, expected) in [
            (0.0, &[0.0][..]),
            (0.25, &[0.0, 175.0]),
            (0.375, &[175.0, 437.5]),
            (0.0625, &[175.0, 437.5]),
        ] {
            player.update(dt);
            let trail = &player.active[0].objects[0].trail.samples;
            assert_eq!(trail.len(), expected.len());
            for ((endpoints, _), z) in trail.iter().zip(expected) {
                for pos in endpoints {
                    assert_eq!([pos.y, pos.z], [50.0, *z]);
                }
            }
        }
        restart_instance(&mut player.active[0]);
        player.update(0.0);
        let trail = &player.active[0].objects[0].trail.samples;
        assert_eq!(trail.len(), 1);
        assert_eq!(trail[0].0.map(|pos| pos.z), [0.0; 2]);
    }

    #[test]
    #[ignore = "requires original H_TM03.1.eft; set PAL4_ASSET_ROOT"]
    fn eft_straight_strip_revolute_approaches_and_recedes_in_the_rendered_mesh() {
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let data = std::fs::read(root.join("gamedata/effect/Effect/script/H_TM03.1.eft")).unwrap();
        let authored = EftFile::read(&data).unwrap().decode();
        let group = authored.objects.iter().find(|o| o.label == "rq").unwrap();
        let EftObjectKind::SubEffect(group) = &group.kind else {
            panic!("rq must be a child group");
        };
        let group = group.effect.as_deref().unwrap();

        for (label, z_samples) in [("tdt4", [40.0, 8.75, 0.0]), ("tdt4.1", [30.0, 61.25, 92.5])] {
            let index = group.objects.iter().position(|o| o.label == label).unwrap();
            let definition = &group.objects[index];
            let EftObjectKind::Strip(spec) = &definition.kind else {
                panic!("{label} must be a strip");
            };
            let mut task = group
                .tasks
                .iter()
                .find(|t| t.object_index == index && matches!(t.kind, EftTaskKind::Revolute { .. }))
                .unwrap()
                .clone();
            task.object_index = 0;
            let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
            let instance = &mut player.active[0];
            instance.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
            let runtime = &mut instance.objects[0];
            runtime.base_pos = vec3_from(spec.position);
            runtime.cur_pos = runtime.base_pos;
            runtime.cur_rot = vec3_from(spec.rotate);
            runtime.cur_scale = vec3_from(spec.scale);
            runtime.cur_color = [1.0; 4];
            runtime.sub_instance = None;
            runtime.quad_capacity = 1;
            let quad = CoreEntity::create(label.into(), false);
            let draw = capture_quad_mesh(&quad, runtime.quad_capacity);
            runtime.quad_entity = Some(quad.clone());
            let effect = Rc::make_mut(&mut instance.effect);
            effect.objects[0] = definition.clone();
            effect.tasks[0] = task;
            keep_position_fixture_visible(instance);

            let corners = || {
                let vertices = draw.0.borrow();
                [0, 1, 2, 3].map(|i| *vertices.position(i).unwrap())
            };
            player.update(0.0);
            assert!(quad.visible(), "{label}");
            let first = corners();
            for z in z_samples.into_iter().skip(1) {
                player.update(0.0390625);
                assert!(quad.visible(), "{label}");
                let translation = Vec3::new(0.0, 0.0, z - z_samples[0]);
                for (before, after) in first.into_iter().zip(corners()) {
                    let offset = Vec3::sub(&after, &before);
                    assert!(
                        Vec3::sub(&offset, &translation).norm() < 0.00005,
                        "{label}: {offset:?}"
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "requires original EFF17.eft; set PAL4_ASSET_ROOT"]
    fn eft_dynamic_strip_revolute_moves_the_head_without_rewriting_history() {
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let data = std::fs::read(root.join("gamedata/effect/Effect/script/EFF17.eft")).unwrap();
        let authored = EftFile::read(&data).unwrap().decode();

        for (label, expected) in [
            (
                "dtd2",
                [[12.604986, 100.0, 34.46827], [18.359447, 100.0, 31.755785]],
            ),
            (
                "dtd",
                [
                    [12.604986, -99.3884, 34.46827],
                    [31.400074, -197.75816, 31.755785],
                ],
            ),
        ] {
            let index = authored
                .objects
                .iter()
                .position(|o| o.label == label)
                .unwrap();
            let definition = &authored.objects[index];
            let EftObjectKind::DynamicStrip(spec) = &definition.kind else {
                panic!("{label} must be a dynamic strip");
            };
            let mut task = authored
                .tasks
                .iter()
                .find(|t| t.object_index == index && matches!(t.kind, EftTaskKind::Revolute { .. }))
                .unwrap()
                .clone();
            task.object_index = 0;
            let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
            let instance = &mut player.active[0];
            instance.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
            instance.age = task.wait_time;
            let runtime = &mut instance.objects[0];
            runtime.base_pos = vec3_from(spec.position);
            runtime.cur_pos = runtime.base_pos;
            runtime.sub_instance = None;
            runtime.quad_capacity = 8;
            let effect = Rc::make_mut(&mut instance.effect);
            effect.objects[0] = definition.clone();
            effect.tasks[0] = task;
            keep_position_fixture_visible(instance);

            player.update(0.0);
            let components = |v: Vec3| [v.x, v.y, v.z];
            let first = player.active[0].objects[0].trail.samples[0]
                .0
                .map(components);
            for (i, position) in expected.into_iter().enumerate() {
                player.update(0.125);
                let trail = &player.active[0].objects[0].trail.samples;
                assert_eq!(trail.len(), i + 2, "{label}");
                assert_eq!(trail[0].0.map(components), first);
                let [left, right] = trail.last().unwrap().0;
                let center = Vec3::scalar_mul(0.5, &Vec3::add(&left, &right));
                assert!(
                    Vec3::sub(&center, &vec3_from(position)).norm() < 0.00005,
                    "{label}: {center:?}"
                );
            }
        }
    }

    #[test]
    #[cfg(not(vita))]
    fn eft_dynamic_strip_saturates_local_scale_without_clamping_its_parent() {
        use radiance::scene::CoreScene;

        let loader = sequence_atlas_fixture_loader();
        let scene = CoreScene::create();
        for (width, life, local_x, expected) in [
            (2.0, 0.5, -2.0, Some([10.0, 10.0])),
            (2.0, 0.5, 2.0, Some([14.0, 6.0])),
            (0.0, 0.5, 2.0, None),
            (-2.0, 0.5, 2.0, None),
            (2.0, 0.0, 2.0, None),
        ] {
            let mut player = EftCombatPlayer::new();
            let instance = player
                .build_instance(
                    None,
                    Rc::new(EftEffect {
                        objects: vec![EftObject {
                            label: String::new(),
                            kind: EftObjectKind::DynamicStrip(EftDynamicStrip {
                                texture: "sequence-fixture.png".into(),
                                width,
                                life,
                                scale: [local_x, 1.0, 1.0],
                                ..Default::default()
                            }),
                        }],
                        ..Default::default()
                    }),
                    Vec3::new(10.0, 0.0, 0.0),
                    Vec3::new_zeros(),
                    0.0,
                    Vec3::new(-2.0, 1.0, 1.0),
                    false,
                    true,
                    &scene,
                    &loader,
                    0,
                    false,
                )
                .unwrap();
            player.active.push(instance);
            for _ in 0..2 {
                player.active[0].objects[0].visible = true;
                player.update(0.0);
                let samples = &player.active[0].objects[0].trail.samples;
                assert_eq!(samples.len(), usize::from(expected.is_some()));
                assert_eq!(samples.first().map(|(pair, _)| pair.map(|p| p.x)), expected);
                restart_instance(&mut player.active[0]);
            }
        }
    }

    #[test]
    fn eft_ribbon_scale_tasks_read_the_preceding_saturated_write() {
        for kind in [
            EftObjectKind::DynamicStrip(EftDynamicStrip::default()),
            EftObjectKind::Thunder(EftThunder::default()),
        ] {
            check_ribbon_scale_tasks(kind);
        }
    }

    fn check_ribbon_scale_tasks(kind: EftObjectKind) {
        let mut player = scale_task_player(false, true, 0.0, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        let effect = Rc::make_mut(&mut instance.effect);
        effect.objects[0].kind = kind;
        let mut next = effect.tasks[0].clone();
        if let EftTaskKind::Scale { scale, .. } = &mut effect.tasks[0].kind {
            *scale = [-2.0, 0.015625, 14.0];
        }
        next.wait_time = 0.5;
        next.expect_time = 0.5;
        if let EftTaskKind::Scale {
            scale,
            is_absolute_target,
            ..
        } = &mut next.kind
        {
            *scale = [2.0, 0.0, -30.0];
            *is_absolute_target = false;
        }
        effect.tasks.push(next);
        instance.task_clocks.push(EftTaskClock::default());

        player.update(0.0);
        for (dt, expected) in [
            (0.0, [0.0, 0.015625, 14.0]),
            (0.5, [0.0, 0.015625, 14.0]),
            (0.5, [1.0, 0.015625, 0.0]),
        ] {
            player.update(dt);
            let scale = player.active[0].objects[0].cur_scale;
            assert_eq!([scale.x, scale.y, scale.z], expected);
        }
    }

    #[test]
    fn eft_dynamic_strip_clips_the_emitter_without_pausing_trail_history() {
        let mut player = scale_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
        let entity = CoreEntity::create("distance-clipped-strip".into(), false);
        let _capture = capture_quad_mesh(&entity, 4);
        let instance = &mut player.active[0];
        let effect = Rc::make_mut(&mut instance.effect);
        effect.distance_clip = 1.0;
        effect.tasks[0].kind = EftTaskKind::ShowObj;
        effect.objects[0].kind = EftObjectKind::DynamicStrip(EftDynamicStrip {
            width: 2000.0,
            life: 0.5,
            ..Default::default()
        });
        let object = &mut instance.objects[0];
        object.base_pos = Vec3::new_zeros();
        object.cur_pos = object.base_pos;
        object.cur_scale = Vec3::new(1.0, 1.0, 1.0);
        object.sub_instance = None;
        object.quad_entity = Some(entity.clone());
        object.quad_capacity = 4;
        object.visible = true;

        for (source_x, expected_visible) in [(1201.0, false), (1202.0, false), (1200.0, true)] {
            player.active[0].anchor_pos = Vec3::new(source_x, 0.0, 0.0);
            player.update(0.125);
            player.prepare_effect_draws(Vec3::new_zeros());
            assert_eq!(entity.visible(), expected_visible);
        }
        let samples = &player.active[0].objects[0].trail.samples;
        assert_eq!(
            samples
                .iter()
                .map(|(pair, life)| (pair[0].x, *life))
                .collect::<Vec<_>>(),
            [(201.0, 0.125), (201.0, 0.25), (202.0, 0.375), (200.0, 0.5)]
        );
    }

    #[test]
    fn eft_dynamic_strip_mesh_preserves_the_edges_of_each_sample() {
        let mut trail = EftDynamicStripTrail::default();
        let spec = EftDynamicStrip {
            width: 2.0,
            life: 0.5,
            ..Default::default()
        };
        for (z, roll, scale_x) in [(0.0, 0.0, 1.0), (3.0, 90.0, 2.0)] {
            let frame = particle_emitter_matrix(
                Vec3::new(0.0, 0.0, z),
                Vec3::new(0.0, 0.0, roll),
                Vec3::new(scale_x, 1.0, 1.0),
            );
            trail.update(true, &frame, &spec, 0.0);
        }
        let entity = CoreEntity::create("dynamic-strip-edges".into(), false);
        let draw = capture_quad_mesh(&entity, 1);
        update_dynamic_strip_quad_mesh(&entity, &trail, 1, &spec, [1.0; 4]);
        assert!(entity.visible());
        let vertices = draw.0.borrow();
        // Compare in native pair order; Yaobow's quad interleaves the pairs.
        for (index, expected) in [
            (0, [0.0, -2.0, 3.0]),
            (2, [0.0, 2.0, 3.0]),
            (1, [-1.0, 0.0, 0.0]),
            (3, [1.0, 0.0, 0.0]),
        ] {
            let pos = vertices.position(index).unwrap();
            for (actual, expected) in [pos.x, pos.y, pos.z].into_iter().zip(expected) {
                assert!((actual - expected).abs() < 1e-5, "{actual} vs {expected}");
            }
        }
    }

    #[test]
    fn eft_dynamic_strip_draws_all_live_samples_beyond_the_initial_mesh_capacity() {
        use radiance::rendering::RenderObjectHandle;

        for sample_ends_only in [false, true] {
            let spec = EftDynamicStrip {
                width: 2.0,
                life: 2.0,
                sample_ends_only,
                ..Default::default()
            };
            let entity = CoreEntity::create("dynamic-strip-growth".into(), false);
            let mut capacity = if sample_ends_only { 1 } else { 24 };
            let draw = capture_quad_mesh(&entity, capacity);
            let initial_rendering = entity.get_rendering_component().unwrap();
            let order = (7, 23);
            initial_rendering.set_transparent_order(0, order);
            let current_draw = Rc::new(RefCell::new(draw));
            let mut trail = EftDynamicStripTrail::new((256, 128));
            let capture = current_draw.clone();
            let fail_first_growth = Cell::new(true);
            trail.allocate_mesh = Some(Box::new(move |capacity| {
                if fail_first_growth.replace(false) {
                    return Err(std::io::Error::other("injected mesh allocation failure").into());
                }
                let (vertices, indices) = eft_quad_geometry(capacity, false);
                assert_eq!(indices.len(), 6 * capacity);
                let draw = Rc::new(QuadMeshCapture(RefCell::new(vertices)));
                *capture.borrow_mut() = draw.clone();
                let mut rendering = RenderingComponent::new();
                rendering.push_render_object(RenderObjectHandle::from_dyn(draw));
                Ok(rendering)
            }));

            for z in 0..64 {
                let frame = particle_emitter_matrix(
                    Vec3::new(0.0, 0.0, z as f32),
                    Vec3::new(0.0, 0.0, 0.0),
                    Vec3::new(1.0, 1.0, 1.0),
                );
                trail.update(true, &frame, &spec, 1.0 / 64.0);
                trail.grow_mesh(&entity, &mut capacity, sample_ends_only);
                if !sample_ends_only && z == 25 {
                    assert_eq!(capacity, 24);
                    assert!(Rc::ptr_eq(
                        &entity.get_rendering_component().unwrap(),
                        &initial_rendering
                    ));
                }
            }
            update_dynamic_strip_quad_mesh(&entity, &trail, capacity, &spec, [1.0; 4]);

            let rendering = entity.get_rendering_component().unwrap();
            assert_eq!(Rc::ptr_eq(&rendering, &initial_rendering), sample_ends_only);
            assert_eq!(rendering.transparent_order(0), Some(order));
            assert_eq!(trail.samples.len(), 64);
            assert_eq!(trail.samples[0].1, 1.0);
            let draw = current_draw.borrow();
            let vb = draw.0.borrow();
            let segments = if sample_ends_only { 1 } else { 63 };
            if sample_ends_only {
                assert_eq!(vb.count(), 4);
            }
            assert!(entity.visible());
            assert_eq!(vb.position(0).unwrap().z, 63.0);
            assert_eq!(vb.position((segments - 1) * 4 + 1).unwrap().z, 0.0);
            assert_eq!(vb.tex_coord((segments - 1) * 4 + 1).unwrap().x, 1.0);
        }
    }

    #[test]
    fn eft_dynamic_strip_mesh_matches_native_uvs_and_vertex_alpha() {
        let mut trail = EftDynamicStripTrail::new((256, 128));
        let older = Vec3::new(0.0, 0.0, 0.0);
        let middle = Vec3::new(0.0, 0.0, 1.0);
        let newer = Vec3::new(0.0, 0.0, 2.0);
        trail.samples = vec![([older; 2], 0.125), ([middle; 2], 0.25), ([newer; 2], 0.5)];
        let spec = EftDynamicStrip {
            life: 0.5,
            sample_ends_only: true,
            ..Default::default()
        };
        let entity = CoreEntity::create("dynamic-strip-shading".into(), false);
        let draw = capture_quad_mesh(&entity, 2);

        update_dynamic_strip_quad_mesh(
            &entity,
            &trail,
            2,
            &EftDynamicStrip {
                sample_ends_only: false,
                ..spec.clone()
            },
            [1.0; 4],
        );
        {
            let vb = draw.0.borrow();
            assert_eq!(vb.position(1).unwrap().z, 1.0);
            assert_eq!(vb.position(5).unwrap().z, 0.0);
            assert_eq!(vb.tex_coord(1).unwrap().x, 0.5 + 1.0 / 512.0);
            assert_eq!(vb.tex_coord(4).unwrap().x, 0.5 + 1.0 / 512.0);
            assert_eq!(vb.tex_coord(5).unwrap().x, 1.0);
        }

        for (alpha, expected) in [(125u8, [125, 31, 125, 125]), (0, [0; 4])] {
            let color = [11, 22, 33, alpha].map(|channel| f32::from(channel) / 255.0);
            update_dynamic_strip_quad_mesh(&entity, &trail, 2, &spec, color);
            let mut vb = draw.0.borrow_mut();
            assert_eq!(vb.position(0).unwrap().z, 2.0);
            assert_eq!(vb.position(1).unwrap().z, 0.0);
            assert_eq!(vb.position(4).unwrap().z, 0.0);
            for (index, (alpha, uv)) in expected
                .into_iter()
                .zip([
                    [1.0 / 512.0, 1.0 / 256.0],
                    [1.0, 1.0 / 256.0],
                    [1.0 / 512.0, 1.0],
                    [1.0, 1.0],
                ])
                .enumerate()
            {
                let tex_coord = vb.tex_coord(index).unwrap();
                assert_eq!([tex_coord.x, tex_coord.y], uv);
                vb.set_component(index, VertexComponents::DIFFUSE_ARGB, |argb: &mut u32| {
                    assert_eq!(*argb, u32::from_be_bytes([alpha, 11, 22, 33]));
                });
            }
        }
    }

    #[test]
    fn eft_strip_vertex_u_rounds_the_segment_step_before_the_texel_inset() {
        let mut trail = EftDynamicStripTrail::new((16, 16));
        trail.samples = (0..=21)
            .map(|z| ([Vec3::new(0.0, 0.0, z as f32); 2], 0.5))
            .collect();
        let entity = CoreEntity::create("strip-native-uv".into(), false);
        let draw = capture_quad_mesh(&entity, 21);

        update_strip_history_mesh(&entity, &trail, 21, false, 0.5, 0xffff_ffff);

        let vertices = draw.0.borrow();
        for index in [4 * 4 + 1, 5 * 4] {
            assert_eq!(vertices.tex_coord(index).unwrap().x.to_bits(), 0x3e89_e79e);
        }
        assert_eq!(vertices.tex_coord(20 * 4 + 1).unwrap().x, 1.0);
    }

    #[test]
    fn eft_strip_vertex_alpha_preserves_native_reciprocal_rounding() {
        let mut trail = EftDynamicStripTrail::new((256, 128));
        let older = Vec3::new_zeros();
        let newer = Vec3::new(0.0, 0.0, 1.0);
        let life = 0.03;
        let entity = CoreEntity::create("strip-native-alpha".into(), false);
        let draw = capture_quad_mesh(&entity, 1);
        for (argb, remaining, expected) in [
            (0x8011_2233, [life / 2.0, life], [128, 64, 128, 128]),
            (0x6411_2233, [f32::from_bits(0x3bff9724); 2], [26; 4]),
        ] {
            trail.samples = vec![([older; 2], remaining[0]), ([newer; 2], remaining[1])];
            update_strip_history_mesh(&entity, &trail, 1, false, life, argb);
            let mut vertices = draw.0.borrow_mut();
            for (index, alpha) in expected.into_iter().enumerate() {
                vertices.set_component(index, VertexComponents::DIFFUSE_ARGB, |argb: &mut u32| {
                    assert_eq!(*argb, u32::from_be_bytes([alpha, 0x11, 0x22, 0x33]));
                });
            }
        }
    }

    #[test]
    fn eft_hidden_particles_freeze_and_disappear_from_both_render_paths_until_shown() {
        let mut player = particle_color_task_player(false);
        let instance = &mut player.active[0];
        instance.duration = 10.0;
        let effect = Rc::make_mut(&mut instance.effect);
        effect.tasks = [EftTaskKind::HideObj, EftTaskKind::ShowObj]
            .into_iter()
            .zip([0.5, 2.75])
            .map(|(kind, wait_time)| EftTask {
                object_index: 0,
                wait_mode: 2,
                wait_time,
                expect_time: 0.0,
                kind,
            })
            .collect();
        instance.task_clocks = vec![EftTaskClock::default(); 2];
        let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
            unreachable!()
        };
        spec.init_vel = 2.0;
        spec.init_dir = [0.0, 1.0, 0.0];
        spec.force = [1.0, 0.0, 0.0];
        let quad = CoreEntity::create("particle-visibility".into(), false);
        instance.objects[0].quad_entity = Some(quad.clone());
        instance.objects[0].quad_capacity = 16;
        player.update(0.25);
        assert_eq!(player.collect_sprites().len(), 1);
        assert!(quad.visible());
        let object = &mut player.active[0].objects[0];
        let position = object.particles[0].pos;
        let velocity = object.particles[0].vel;
        let color = object.particles[0].cur_rgba;
        object.particle_color.total = true;
        object.cur_color = [0.0, 1.0, 0.0, 1.0];
        object.particle_emission.apply_task(true, false, 1.0, 16);
        for dt in [0.25, 2.0] {
            player.update(dt);
            assert!(player.collect_sprites().is_empty());
            assert!(!quad.visible());
            let object = &player.active[0].objects[0];
            assert_eq!(object.particles.len(), 1);
            let particle = &object.particles[0];
            assert_eq!(particle.age, 0.25);
            assert_eq!(
                [particle.pos.x, particle.pos.y, particle.pos.z],
                [position.x, position.y, position.z]
            );
            assert_eq!(
                [particle.vel.x, particle.vel.y, particle.vel.z],
                [velocity.x, velocity.y, velocity.z]
            );
            assert_eq!(particle.cur_rgba, color);
            assert_eq!(object.emit_accum, 0.0);
            assert_eq!(object.particle_emission.current_limit(16), 16);
        }
        player.update(0.25);
        assert!(quad.visible());
        assert_eq!(player.collect_sprites().len(), 2);
        let object = &player.active[0].objects[0];
        assert_eq!(object.particles[0].age, 0.5);
        assert_eq!(object.particles[0].cur_rgba, Some([0.0, 1.0, 0.0, 1.0]));
        assert_eq!(object.particle_emission.current_limit(16), 12);
    }

    #[test]
    fn eft_particle_distance_clips_at_emitter_without_pausing_live_particles() {
        for is_point in [false, true] {
            let mut player = particle_color_task_player(false);
            let instance = &mut player.active[0];
            instance.anchor_pos = Vec3::new(1180.0, 0.0, 0.0);
            instance.parent_scale = Vec3::new(2.0, 1.0, 1.0);
            let effect = Rc::make_mut(&mut instance.effect);
            effect.distance_clip = 1.0;
            let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
                unreachable!()
            };
            spec.is_point = is_point;
            spec.inherit_frame = false;
            let object = &mut instance.objects[0];
            object.cur_pos = Vec3::new(10.0, 0.0, 0.0);
            object.base_pos = object.cur_pos;
            let quad = CoreEntity::create("distance-clipped-particles".into(), false);
            let _draw = capture_quad_mesh(&quad, 16);
            object.quad_entity = Some(quad.clone());
            object.quad_capacity = 16;

            let eye = Vec3::new_zeros();
            player.update(0.25);
            player.prepare_effect_draws(eye);
            assert!(quad.visible());
            assert_eq!(player.collect_overlay_sprites(eye)[0].world_pos.x, 1200.0);

            player.active[0].anchor_pos.x = 1181.0;
            player.update(0.25);
            player.prepare_effect_draws(eye);
            assert!(!quad.visible());
            assert!(player.collect_overlay_sprites(eye).is_empty());
            let sprites = player.collect_sprites();
            assert_eq!(sprites.len(), 2);
            assert_eq!(sprites[0].world_pos.x, 1200.0);
            assert_eq!(player.active[0].objects[0].particles[0].age, 0.5);

            let near_eye = Vec3::new(1.0, 0.0, 0.0);
            player.prepare_effect_draws(near_eye);
            assert!(quad.visible());
            assert_eq!(player.collect_overlay_sprites(near_eye).len(), 2);

            Rc::make_mut(&mut player.active[0].effect).distance_clip = 0.0;
            player.prepare_effect_draws(eye);
            assert!(quad.visible());
            assert_eq!(player.collect_overlay_sprites(eye).len(), 2);
        }
    }

    #[test]
    fn eft_particle_restart_primes_a_single_burst_even_on_a_zero_delta_show() {
        let mut player = particle_color_task_player(false);
        let effect = Rc::make_mut(&mut player.active[0].effect);
        effect.tasks[0].wait_time = 0.0;
        effect.tasks[0].kind = EftTaskKind::ShowObj;
        for _ in 0..2 {
            restart_instance(&mut player.active[0]);
            player.update(0.0);
            assert_eq!(player.collect_sprites().len(), 1);
            player.update(0.0);
            assert_eq!(player.collect_sprites().len(), 1);
        }
    }

    #[test]
    fn eft_particle_preroll_runs_once_before_delayed_show_and_repeats_on_restart() {
        for (pre_render_time, warmed_age) in [
            (-1.0, None),
            (0.0, None),
            (4.5, Some(0x408ffffc)),
            (15.0, Some(0x416fffd8)),
        ] {
            let mut player = particle_color_task_player(false);
            let instance = &mut player.active[0];
            let effect = Rc::make_mut(&mut instance.effect);
            effect.tasks[0].kind = EftTaskKind::ShowObj;
            effect.tasks[0].wait_mode = 2;
            effect.tasks[0].wait_time = 0.25;
            let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
                unreachable!()
            };
            spec.pre_render_time = pre_render_time;
            spec.prt_life = 30.0;
            spec.emit_gap = 30.0;

            for _ in 0..2 {
                restart_instance(&mut player.active[0]);
                let initial_seed = player.task_random_seed;
                player.update(0.0);
                let instance = &player.active[0];
                assert_eq!(instance.age, 0.0);
                assert_eq!(instance.task_clocks[0].elapsed, None);
                assert!(!instance.objects[0].visible);
                assert!(player.collect_sprites().is_empty());
                if let Some(warmed_age) = warmed_age {
                    let [particle] = instance.objects[0].particles.as_slice() else {
                        panic!("expected a single pre-aged particle");
                    };
                    assert_eq!(particle.age.to_bits(), warmed_age);
                    let warmed_seed = player.task_random_seed;
                    assert_ne!(warmed_seed, initial_seed);
                    player.update(0.25);
                    assert_eq!(player.task_random_seed, warmed_seed);
                    assert_eq!(
                        player.active[0].objects[0].particles[0].age,
                        f32::from_bits(warmed_age) + 0.25
                    );
                } else {
                    assert_eq!(player.task_random_seed, initial_seed);
                    assert!(instance.objects[0].particles.is_empty());
                    player.update(0.25);
                    assert_eq!(player.active[0].objects[0].particles[0].age, 0.25);
                }
                assert_eq!(player.collect_sprites().len(), 1);
            }
        }
    }

    #[test]
    fn eft_root_start_prerolls_on_the_placed_socket_before_returning() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false));
        let random = loader.crt_random();
        random.set_seed_override(Some(1));
        let scene = CoreScene::create();
        let mut player = particle_color_task_player(false);
        let mut effect = player.active.pop().unwrap().effect;
        let definition = Rc::make_mut(&mut effect);
        definition.camera_start = 1.0;
        definition.tasks[0].kind = EftTaskKind::ShowObj;
        definition.tasks[0].wait_time = 0.0;
        definition.objects[0].kind = EftObjectKind::Particle(EftParticle {
            position: [2.0, 0.0, 0.0],
            scale: [1.0; 3],
            pre_render_time: 4.5,
            emit_gap: 10.0,
            prt_life: 10.0,
            prt_emit: 1,
            max_prt: 1,
            ..Default::default()
        });
        loader.insert_effect_script_fixture("FIXTURE", effect);
        let socket = CoreEntity::create("fixture-socket".into(), true);
        socket
            .transform()
            .borrow_mut()
            .translate(&Vec3::new(20.0, 0.0, 0.0))
            .rotate_axis_angle_local(&Vec3::UP, std::f32::consts::FRAC_PI_2)
            .scale_local(&Vec3::new(2.0, 1.0, 1.0));
        socket
            .inner::<CoreEntity>()
            .update_world_transform(&Transform::new());
        let origin = Vec3::new(0.0, 0.0, 0.0);
        assert!(player.play_owner_managed_placed(
            "bound",
            "fixture",
            origin,
            origin,
            EftRootPlacement::Socket {
                entity: Some(socket.clone()),
                scale: 1.0,
            },
            &scene,
            &loader,
        ));
        let mut expected = 1;
        for _ in 0..9 {
            next_effect_rand(&mut expected);
        }
        assert_eq!(*random.state(), expected);
        assert!(player.active[0].task_clocks[0].elapsed.is_none());
        assert!(player.collect_sprites().is_empty());
        let pos = player.active[0].objects[0].particles[0].pos;
        assert!(Vec3::sub(&pos, &Vec3::new(21.0, 1.0, -4.0)).norm() < 1e-5);

        socket.transform().borrow_mut().translate(&Vec3::EAST);
        socket
            .inner::<CoreEntity>()
            .update_world_transform(&Transform::new());
        player.update(0.0);
        assert_eq!(*random.state(), expected);
        assert!(Vec3::sub(&player.collect_sprites()[0].world_pos, &pos).norm() < 1e-5);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn jdg_particles_follow_the_live_camera_after_startup() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let assets = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/effect/Effect",
            mini_fs::LocalFs::new(&assets.join("gamedata/effect/Effect")),
        ));
        loader.crt_random().set_seed_override(Some(1));
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::default();
        let local = Vec3::new(-108.767_31, 78.726_814, 300.1);
        assert!(player.play_non_blocking_placed(
            "jdg",
            local,
            local,
            EftRootPlacement::CameraRelative,
            &scene,
            &loader,
        ));
        assert!(!player.has_blocking_effect());
        let pose = EftCameraPose {
            eye: Vec3::new(0.0, 0.0, 0.0),
            look_at: Vec3::new(0.0, 0.0, 1.0),
            up: Some(Vec3::UP),
        };
        player.update_with_camera(0.1, Vec3::EAST, Vec3::UP, Some(pose));
        let before = player.collect_sprites();
        assert!(
            !before.is_empty(),
            "the stock effect must publish visible particles"
        );
        let moved = EftCameraPose {
            eye: Vec3::new(20.0, 10.0, 30.0),
            look_at: Vec3::new(21.0, 10.0, 30.0),
            ..pose
        };
        player.update_with_camera(0.0, Vec3::EAST, Vec3::UP, Some(moved));
        let after = player.collect_sprites();
        for old in before {
            let Vec3 { x, y, z } = old.world_pos;
            let expected = Vec3::new(20.0 + z, 10.0 + y, 30.0 - x);
            assert!(
                after
                    .iter()
                    .any(|new| (Vec3::sub(&new.world_pos, &expected)).norm() < 0.001),
                "camera-relative sample missing at {expected:?}"
            );
        }
        for _ in 0..50 {
            player.update_with_camera(0.1, Vec3::EAST, Vec3::UP, Some(moved));
        }
        assert_eq!(
            player.active_count(),
            0,
            "the camera must not own the root's lifetime"
        );
        assert!(player.collect_sprites().is_empty());
        assert!(
            loader
                .released_effect_roots
                .borrow_mut()
                .take_root("JDG")
                .is_some()
        );
    }

    #[test]
    fn eft_socket_effect_stops_following_at_its_detached_world_frame() {
        let mut player = nested_sub_effect_player();
        let socket = CoreEntity::create("fixture-socket".into(), true);
        socket
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(2.0, 3.0, 4.0));
        let publish = |pos| {
            socket.transform().borrow_mut().set_position(&pos);
            socket
                .inner::<CoreEntity>()
                .update_world_transform(&Transform::new());
        };
        publish(Vec3::new(1.0, 2.0, 3.0));
        player.active[0].tag = Some("slot".into());
        player.active[0].attachment_socket = Some((Some(socket.clone()), Vec3::new(0.0, 0.0, 0.0)));
        let initial = root_effect_frame(&player.active[0]);
        publish(Vec3::new(5.0, 7.0, 9.0));
        let last = root_effect_frame(&player.active[0]);
        assert_eq!(
            [initial[0][3], initial[1][3], initial[2][3]],
            [1.0, 2.0, 3.0]
        );
        assert_eq!([last[0][3], last[1][3], last[2][3]], [5.0, 7.0, 9.0]);
        let local_y = transform_particle_point(&last, Vec3::new(0.0, 1.0, 0.0));
        assert!(Vec3::sub(&local_y, &Vec3::new(5.0, 7.0, 13.0)).norm() < 1e-5);

        player.drain_tag("slot");
        publish(Vec3::new(20.0, 30.0, 40.0));
        assert_eq!(root_effect_frame(&player.active[0]).floats(), last.floats());
        assert!(!player.has_blocking_effect());
    }

    #[test]
    fn eft_smooth_stop_releases_ownership_without_notifying_on_drain_expiry() {
        let mut player = nested_sub_effect_player();
        let root = &mut player.active[0];
        root.tag = Some("old".into());
        root.action = Some(EftActionOwner::Cast(EftActionId(17), None));
        player.drain_tag("old");
        assert!(!player.has_tag("old"));
        assert!(player.active[0].action.is_none());

        let duration = player.active[0].drain.as_ref().unwrap().duration;
        assert!(duration > 0.0);
        player.update(duration);
        assert_eq!(player.active_count(), 1);
        player.update(0.0);
        assert_eq!(player.active_count(), 0);
        assert!(player.pending_notifications.is_empty());
    }

    #[test]
    fn eft_particle_drain_preserves_visibility_and_only_advances_visible_tails() {
        for visible in [false, true] {
            let mut player = particle_color_task_player(false);
            Rc::make_mut(&mut player.active[0].effect).tasks[0].wait_time = 10.0;
            player.active[0].duration = 10.0;
            player.update(0.25);
            player.active[0].objects[0].visible = visible;
            begin_instance_drain(&mut player.active[0]);
            player.update(0.5);
            let object = &player.active[0].objects[0];
            assert_eq!(object.visible, visible);
            assert_eq!(object.particles.len(), 1);
            assert_eq!(object.particles[0].age, if visible { 0.75 } else { 0.25 });
            assert!(object.particle_emission.is_emitting());
            assert_eq!(player.collect_sprites().len(), usize::from(visible));
        }
    }

    #[test]
    fn eft_particle_force_x_applies_y_gravity_after_movement_ignoring_other_channels() {
        for gravity in [-4.0, 0.0, 4.0] {
            let mut player = particle_color_task_player(false);
            let effect = Rc::make_mut(&mut player.active[0].effect);
            effect.tasks[0].wait_time = 10.0;
            let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
                unreachable!()
            };
            spec.max_prt = 1;
            spec.force = [gravity, 8.0, -9.0];
            restart_instance(&mut player.active[0]);
            player.active[0].objects[0].visible = true;
            player.update(0.0);
            let particle = &mut player.active[0].objects[0].particles[0];
            particle.pos = Vec3::new(10.0, 20.0, 30.0);
            particle.vel = Vec3::new(2.0, 3.0, -4.0);
            player.update(0.25);
            let particle = &player.active[0].objects[0].particles[0];
            assert_eq!(
                [particle.pos.x, particle.pos.y, particle.pos.z],
                [10.75, 21.125, 28.5],
            );
            assert_eq!(
                [particle.vel.x, particle.vel.y, particle.vel.z],
                [2.0, 3.0 - gravity * 0.25, -4.0],
            );
            player.update(0.25);
            let particle = &player.active[0].objects[0].particles[0];
            assert_eq!(
                [particle.pos.x, particle.pos.y, particle.pos.z],
                [11.5, 22.25 - gravity * 0.09375, 27.0],
            );
            assert_eq!(
                [particle.vel.x, particle.vel.y, particle.vel.z],
                [2.0, 3.0 - gravity * 0.5, -4.0],
            );
        }
    }

    #[test]
    fn eft_particle_gravity_rounds_before_subtracting_from_velocity() {
        let mut player = particle_color_task_player(false);
        let effect = Rc::make_mut(&mut player.active[0].effect);
        effect.tasks[0].wait_time = 10.0;
        let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
            unreachable!()
        };
        spec.force[0] = 0.1;
        player.update(0.25);
        player.active[0].objects[0].particles[0].vel.y = 0.1;
        let dt = f32::from_bits(1.0_f32.to_bits() - 1);
        player.update(dt);
        assert_eq!(
            player.active[0].objects[0].particles[0].vel.y.to_bits(),
            0x3200_0000,
        );
    }

    #[test]
    fn eft_sampled_gap_is_retained_and_full_emitters_still_consume_its_draw() {
        let mut player = particle_color_task_player(false);
        let instance = &mut player.active[0];
        let effect = Rc::make_mut(&mut instance.effect);
        effect.tasks[0].wait_time = 100.;
        let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
            unreachable!()
        };
        spec.max_prt = 1;
        spec.prt_life = 100.;
        spec.emit_gap = 2.;
        spec.emit_gap_bias = 0.5;
        restart_instance(instance);
        instance.objects[0].visible = true;
        player.update(0.);
        let gap = player.active[0].objects[0].particle_emission.next_gap();
        assert!((1.5..=2.5).contains(&gap));
        let seed = player.task_random_seed;
        player.update(gap * 0.5);
        assert_eq!(player.task_random_seed, seed);
        player.update(gap * 0.5);
        let mut expected = seed;
        next_effect_rand(&mut expected);
        assert_eq!(player.task_random_seed, expected);
        assert_eq!(player.active[0].objects[0].particles.len(), 1);
        let retained = player.active[0].objects[0].particle_emission.next_gap();
        restart_instance(&mut player.active[0]);
        assert_eq!(
            player.active[0].objects[0].particle_emission.next_gap(),
            retained
        );
        assert_eq!(player.active[0].objects[0].emit_accum, retained);
        player.active[0].objects[0].visible = true;
        player.update(0.);
        assert_eq!(player.active[0].objects[0].particles.len(), 1);
    }

    #[test]
    #[ignore = "requires extracted original H_077.eft; set PAL4_ASSET_ROOT"]
    fn eft_released_particle_retains_gap_and_reuses_an_inactive_slot() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let directory = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&directory)),
        );
        let scene = CoreScene::create();
        let origin = Vec3::new_zeros();
        let mut player = EftCombatPlayer::new();
        let start = |player: &mut EftCombatPlayer, tag| {
            assert!(player.play_looping_tagged(tag, "H_077", origin, origin, &scene, &loader));
            player
                .active
                .last_mut()
                .unwrap()
                .effect
                .objects
                .iter()
                .position(|def| def.label == "lz")
                .unwrap()
        };
        let index = start(&mut player, "first");
        let inst = &mut player.active[0];
        let EftObjectKind::Particle(mut spec) = inst.effect.objects[index].kind.clone() else {
            panic!("expected shipped lz particle");
        };
        let mut seed = 41;
        let frame = Mat44::new_identity();
        let object = &mut inst.objects[index];
        object.visible = true;
        update_emitter(object, &spec, &frame, 0.0, false, &mut seed);
        assert!(!object.particles.is_empty());
        let sampled_gap = object.particle_emission.next_gap();
        assert_eq!(sampled_gap, 2.0);
        object.emit_accum = f32::from_bits(sampled_gap.to_bits() - 1);
        let before_boundary = seed;
        update_emitter(object, &spec, &frame, f32::EPSILON / 4.0, false, &mut seed);
        assert_eq!(seed, before_boundary);
        update_emitter(object, &spec, &frame, f32::EPSILON / 2.0, false, &mut seed);
        assert_ne!(seed, before_boundary);
        assert_eq!(object.emit_accum, 0.0);
        player.stop_tag("first");

        let index = start(&mut player, "reused");
        let reused = &mut player.active[0].objects[index];
        assert!(reused.particles.is_empty());
        assert_eq!(reused.particle_emission.next_gap(), sampled_gap);
        assert_eq!(reused.emit_accum, sampled_gap);
        // A nonpositive request can revive an inactive slot, but cannot allocate one.
        spec.prt_emit = 0;
        spec.prt_emit_bias = 0;
        reused.visible = true;
        update_emitter(reused, &spec, &frame, 0.0, false, &mut seed);
        assert_eq!(reused.particles.len(), 1);
        let index = start(&mut player, "cold overlap");
        let cold = &mut player.active[1].objects[index];
        cold.visible = true;
        update_emitter(cold, &spec, &frame, 0.0, false, &mut seed);
        assert!(cold.particles.is_empty());
    }

    #[test]
    fn eft_particle_density_and_sparse_reuse_preserve_authored_capacity() {
        let mut player = particle_color_task_player(false);
        let instance = &mut player.active[0];
        let effect = Rc::make_mut(&mut instance.effect);
        effect.tasks.clear();
        let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
            unreachable!()
        };
        spec.max_prt = 600;
        spec.prt_emit = 600;
        spec.emit_gap = 0.;
        let spec = spec.clone();
        let object = &mut instance.objects[0];
        let mut seed = 1;
        let frame = Mat44::new_identity();
        update_emitter(object, &spec, &frame, 0., false, &mut seed);
        assert_eq!(object.particles.len(), 600);
        for slot in [2, 17] {
            object.particles[slot].life = 0.;
        }
        let before = seed;
        update_emitter(object, &spec, &frame, 0., false, &mut seed);
        let mut expected = before;
        next_effect_rand(&mut expected);
        assert_eq!(seed, expected, "full emitters only sample the next gap");
        assert_eq!(object.particles.len(), 598);
        update_emitter(object, &spec, &frame, 0., false, &mut seed);
        assert_eq!(
            object.particles.iter().map(|p| p.slot).collect::<Vec<_>>(),
            (0..600).collect::<Vec<_>>(),
        );
        object.particles.clear();
        object.particle_emission.reset();
        let mut spec = spec;
        for burst in [0, -3] {
            spec.prt_emit = burst;
            update_emitter(object, &spec, &frame, 0., false, &mut seed);
        }
        assert_eq!(
            object.particles.iter().map(|p| p.slot).collect::<Vec<_>>(),
            [0, 1],
        );
        object.particles.clear();
        spec.max_prt = -1;
        update_emitter(object, &spec, &frame, 0., false, &mut seed);
        assert!(object.particles.is_empty());
    }

    #[test]
    fn eft_particles_transform_local_motion_through_the_current_signed_scale_frame() {
        let mut player = particle_color_task_player(false);
        let object = &mut player.active[0].objects[0];
        let spec = EftParticle {
            prt_life: 100.,
            prt_emit: 1,
            max_prt: 1,
            force: [4., 0., 0.],
            ..Default::default()
        };
        let mut seed = 1;
        let frame = particle_emitter_matrix(
            Vec3::new(10., 20., 30.),
            Vec3::new(30., 45., 60.),
            Vec3::new(2., -3., 4.),
        );
        update_emitter(object, &spec, &frame, 0., false, &mut seed);
        let particle = &mut object.particles[0];
        assert_eq!(
            [particle.pos.x, particle.pos.y, particle.pos.z],
            [10., 20., 30.]
        );
        particle.vel = Vec3::new(1., 2., 3.);
        update_emitter(object, &spec, &frame, 0.25, true, &mut seed);
        let particle = &object.particles[0];
        for (actual, expected) in [particle.pos.x, particle.pos.y, particle.pos.z]
            .into_iter()
            .zip([13.254208565, 20.038377762, 30.953233719])
        {
            assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
        }
        assert_eq!(
            [particle.vel.x, particle.vel.y, particle.vel.z],
            [1., 1., 3.]
        );
        let frame = particle_emitter_matrix(
            Vec3::new(100., 200., 300.),
            Vec3::new(0., 0., 90.),
            Vec3::new(1., 2., -3.),
        );
        update_emitter(object, &spec, &frame, 0.25, true, &mut seed);
        let particle = &object.particles[0];
        for (actual, expected) in [particle.pos.x, particle.pos.y, particle.pos.z]
            .into_iter()
            .zip([12.754208565, 20.288377762, 28.703233719])
        {
            assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
        }
        assert_eq!(
            [particle.vel.x, particle.vel.y, particle.vel.z],
            [1., 0., 3.]
        );
    }

    #[test]
    fn eft_inherited_particle_frame_moves_existing_particles_in_render_space() {
        for inherit_frame in [false, true] {
            let mut player = particle_color_task_player(false);
            let spec = EftParticle {
                inherit_frame,
                prt_life: 4.,
                prt_emit: 1,
                max_prt: 1,
                force: [4., 0., 0.],
                ..Default::default()
            };
            let frame_at = |position| {
                particle_emitter_matrix(position, Vec3::new(0., 0., 90.), Vec3::new(1., 2., -3.))
            };
            let object = &mut player.active[0].objects[0];
            let mut seed = 1;
            let birth_frame = frame_at(Vec3::new(10., 20., 30.));
            update_emitter(object, &spec, &birth_frame, 0., false, &mut seed);
            let particle = &mut object.particles[0];
            let xyz = |v: Vec3| [v.x, v.y, v.z];
            assert_eq!(
                xyz(particle.pos),
                if inherit_frame {
                    [0.; 3]
                } else {
                    [10., 20., 30.]
                }
            );
            particle.pos = if inherit_frame {
                Vec3::new(1., 2., 3.)
            } else {
                Vec3::new(6., 21., 21.)
            };
            particle.vel = Vec3::new(1., 2., 3.);
            let next_frame = frame_at(Vec3::new(100., 200., 300.));
            update_emitter(object, &spec, &next_frame, 0.25, true, &mut seed);
            let particle = &object.particles[0];
            assert_eq!(xyz(particle.vel), [1., 1., 3.]);
            let (stored, rendered) = if inherit_frame {
                ([1.25, 2.5, 3.75], [95., 201.25, 288.75])
            } else {
                ([5., 21.25, 18.75], [5., 21.25, 18.75])
            };
            for (actual, expected) in xyz(particle.pos).into_iter().zip(stored).chain(
                xyz(player.collect_sprites()[0].world_pos)
                    .into_iter()
                    .zip(rendered),
            ) {
                assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
            }
        }
    }

    #[test]
    fn eft_point_strip_keeps_emitter_parented_storage_for_both_coordinate_modes() {
        let frame = particle_emitter_matrix(
            Vec3::new(110., 240., 330.),
            Vec3::new_zeros(),
            Vec3::new(2., 6., 4.),
        );
        let xyz = |v: Vec3| [v.x, v.y, v.z];
        for (inherit_frame, strip_twice, birth, moved, radial) in [
            (
                false,
                false,
                [10., 20., 30.],
                [14., 32., 54.],
                [13.852558, 31.557674, 53.11535],
            ),
            (
                false,
                true,
                [110., 240., 330.],
                [113., 254., 345.],
                [112.74507, 253.42642, 344.22156],
            ),
            (
                true,
                false,
                [0.; 3],
                [3., 8., 15.],
                [3.2672613, 8.534522, 15.801784],
            ),
            (
                true,
                true,
                [0.; 3],
                [2., 4., 6.],
                [1.7327387, 3.4654775, 5.1982164],
            ),
        ] {
            let mut player = particle_color_task_player(false);
            let object = &mut player.active[0].objects[0];
            object.cur_pos = Vec3::new(10., 20., 30.);
            object.cur_scale = Vec3::new(2., 3., 4.);
            let mut spec = EftParticle {
                is_point: true,
                is_strip: true,
                strip_twice,
                inherit_frame,
                prt_life: 10.,
                prt_emit: 1,
                max_prt: 1,
                gravitate_pos: [1., 2., 3.],
                ..Default::default()
            };
            let mut seed = 1;
            update_emitter(object, &spec, &frame, 0., false, &mut seed);
            let p = &mut object.particles[0];
            assert_eq!(xyz(p.pos), birth);
            let displacement = if strip_twice {
                [1., 2., 3.]
            } else {
                [2., 6., 12.]
            };
            p.pos = Vec3::sub(&vec3_from(moved), &vec3_from(displacement));
            p.vel = Vec3::new(1., 2., 3.);
            update_emitter(object, &spec, &frame, 1., true, &mut seed);
            assert_eq!(xyz(object.particles[0].pos), moved);
            object.particles[0].vel = Vec3::new_zeros();
            spec.gravitate = 4.;
            update_emitter(object, &spec, &frame, 0.25, true, &mut seed);
            assert_eq!(xyz(object.particles[0].pos), radial);
            let expected = [
                radial[0] * 2. + 110.,
                radial[1] * 6. + 240.,
                radial[2] * 4. + 330.,
            ];
            assert_eq!(xyz(player.collect_sprites()[0].world_pos), expected);
        }
    }

    #[test]
    fn hef_point_strip_birth_keeps_local_pool_and_retirement_uses_detached_modeling_frame() {
        let frame = particle_emitter_matrix(
            Vec3::new(110., 240., 330.),
            Vec3::new_zeros(),
            Vec3::new(2., 6., 4.),
        );
        for (strip_twice, after_stop) in [(false, [3., 8., 7.]), (true, [2., 3., 4.])] {
            let mut player = particle_color_task_player(false);
            let object = &mut player.active[0].objects[0];
            let spec = EftParticle {
                is_point: true,
                is_strip: true,
                strip_twice,
                prt_life: 10.,
                prt_emit: 1,
                max_prt: 1,
                ..Default::default()
            };
            let vertex = Vec3::new(1., 2., 3.);
            let mut seed = 1;
            step_emitter_with_pool(
                object,
                &spec,
                &frame,
                0.,
                false,
                &mut seed,
                Some((&[vertex], [0.; 3])),
            );
            let p = &mut object.particles[0];
            assert_eq!([p.pos.x, p.pos.y, p.pos.z], [1., 2., 3.]);
            assert!(matches!(
                object.particle_render_frame,
                Some(ParticleRenderFrame::Strip(_))
            ));
            p.vel = Vec3::new(1., 1., 1.);
            step_emitter_with_pool(
                object,
                &spec,
                &frame,
                1.,
                true,
                &mut seed,
                Some((&[], [0.; 3])),
            );
            let p = &object.particles[0];
            assert_eq!([p.pos.x, p.pos.y, p.pos.z], after_stop);
        }
    }

    #[test]
    fn eft_point_strip_quad_composes_local_spin_with_emitter_world_axes() {
        let mut frame = Mat44::new_identity();
        frame[0] = [0., -6., 0., 110.];
        frame[1] = [2., 0., 0., 240.];
        frame[2] = [0., 0., 4., 330.];
        let mut player = particle_color_task_player(false);
        let object = &mut player.active[0].objects[0];
        let spec = EftParticle {
            is_point: true,
            is_strip: true,
            prt_life: 10.,
            prt_emit: 1,
            max_prt: 1,
            ..Default::default()
        };
        update_emitter(object, &spec, &frame, 0., false, &mut 1);
        let p = &mut object.particles[0];
        p.pos = Vec3::new(14., 32., 54.);
        let center = particle_world_position(p, object.particle_render_frame.as_ref());
        assert_eq!([center.x, center.y, center.z], [-82., 268., 546.]);
        let (right, up) = point_strip_axes(&frame, [2., 4.], 30.);
        assert_eq!([right.x, right.y, right.z], [-12., 3.4641016, 0.]);
        assert_eq!([up.x, up.y, up.z], [-20.784609, -2., 0.]);
    }

    #[test]
    fn eft_particle_draw_and_radial_target_use_windows_point_order() {
        let mut player = particle_color_task_player(false);
        let object = &mut player.active[0].objects[0];
        let mut frame = Mat44::new_identity();
        frame[0] = [1., 1., 1., -16_777_216.];
        let authored = Vec3::new(16_777_216., 1., 1.);
        let spec = EftParticle {
            prt_life: 4.,
            prt_emit: 1,
            max_prt: 1,
            gravitate: 4.,
            gravitate_pos: [authored.x, authored.y, authored.z],
            ..Default::default()
        };
        let mut seed = 1;
        update_emitter(object, &spec, &frame, 0., false, &mut seed);
        let particle = &mut object.particles[0];
        particle.pos = authored;
        let rendered =
            particle_world_position(particle, Some(&ParticleRenderFrame::Inherited(frame)));
        assert_eq!([rendered.x, rendered.y, rendered.z], [2., 1., 1.]);

        particle.pos = Vec3::new(1., 1., 1.);
        particle.vel = Vec3::new_zeros();
        update_emitter(object, &spec, &frame, 0.25, true, &mut seed);
        let pos = object.particles[0].pos;
        assert_eq!([pos.x, pos.y, pos.z], [2., 1., 1.]);
    }

    #[test]
    fn eft_particle_gravitate_moves_positions_after_velocity_in_their_storage_space() {
        let mut player = particle_color_task_player(false);
        let object = &mut player.active[0].objects[0];
        let mut seed = 1;
        let frame = particle_emitter_matrix(
            Vec3::new(100., 200., 300.),
            Vec3::new(0., 0., 90.),
            Vec3::new(1., 2., -3.),
        );
        let mut spec = EftParticle {
            prt_life: 4.,
            prt_emit: 1,
            max_prt: 1,
            force: [4., 0., 0.],
            gravitate_pos: [4., 3., -2.],
            ..Default::default()
        };
        update_emitter(object, &spec, &frame, 0., false, &mut seed);
        for (inherit_frame, strength, expected) in [
            (false, 12., [94.828537, 201.72153, 291.70773]),
            (false, -12., [95.17146, 200.77847, 285.79227]),
            (true, 12., [2.5404022, 2.7346187, 1.0518866]),
            (true, -12., [-0.040402085, 2.2653813, 6.4481134]),
            (false, 1e-4, [95., 201.25, 288.75003]),
            (false, -1e-4, [95., 201.25, 288.74997]),
            (false, 0.00009999, [95., 201.25, 288.75]),
            (false, -0.00009999, [95., 201.25, 288.75]),
        ] {
            spec.inherit_frame = inherit_frame;
            spec.gravitate = strength;
            let particle = &mut object.particles[0];
            particle.pos = if inherit_frame {
                Vec3::new(1., 2., 3.)
            } else {
                Vec3::new(96., 201., 291.)
            };
            particle.age = 0.;
            particle.vel = Vec3::new(1., 2., 3.);
            let seed_before = seed;
            update_emitter(object, &spec, &frame, 0.25, true, &mut seed);
            let particle = &object.particles[0];
            assert_eq!(
                [particle.vel.x, particle.vel.y, particle.vel.z],
                [1., 1., 3.]
            );
            assert_eq!(seed, seed_before);
            for (actual, expected) in [particle.pos.x, particle.pos.y, particle.pos.z]
                .into_iter()
                .zip(expected)
            {
                assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
            }
        }
    }

    #[test]
    fn eft_nested_particles_inherit_full_parent_euler_and_signed_scale_frames() {
        let mut player = nested_sub_effect_player();
        let parent = &mut player.active[0];
        parent.anchor_pos = Vec3::new(0., 0., 0.);
        let object = &mut parent.objects[0];
        object.cur_pos = Vec3::new(10., 20., 30.);
        object.cur_rot = Vec3::new(30., 45., 60.);
        object.cur_scale = Vec3::new(2., -3., 4.);
        let child = object.sub_instance.as_mut().unwrap();
        Rc::make_mut(&mut child.effect).objects[0].kind = EftObjectKind::Particle(EftParticle {
            prt_life: 100.,
            prt_emit: 1,
            max_prt: 1,
            ..Default::default()
        });
        child.objects[0].base_pos = Vec3::new(1., 2., 3.);
        child.objects[0].cur_pos = child.objects[0].base_pos;
        player.update(0.);
        let child = player.active[0].objects[0].sub_instance.as_ref().unwrap();
        let particle = &child.objects[0].particles[0];
        for (actual, expected) in [particle.pos.x, particle.pos.y, particle.pos.z]
            .into_iter()
            .zip([23.016834259, 20.153512955, 33.812934875])
        {
            assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
        }
    }

    #[test]
    fn eft_players_and_script_random_share_one_game_owned_crt_stream() {
        let random = Rc::new(crate::openpal4::random::Pal4CrtRandom::new());
        random.set_seed_override(Some(1));
        let mut first = particle_color_task_player(false);
        let mut second = particle_color_task_player(false);
        first.shared_random = Some(random.clone());
        second.shared_random = Some(random.clone());
        random.construct_emitter();
        random.construct_emitter();
        first.update(0.);
        assert_eq!(random.script_integer(0, 1000), 942);
        second.update(0.);
        assert_eq!(*random.state(), 0x074d495a);
        random.construct_emitter();
        assert_eq!(random.script_integer(0, 1000), 41);
    }

    #[test]
    fn eft_particles_and_task_timing_share_the_native_crt_stream() {
        for (second_before_clump, draws) in [(false, [18467, 4827]), (true, [4827, 18467])] {
            let mut player = particle_color_task_player(false);
            let mut second = particle_color_task_player(false);
            player.active.push(second.active.pop().unwrap());
            for (index, instance) in player.active.iter_mut().enumerate() {
                let effect = Rc::make_mut(&mut instance.effect);
                effect.tasks[0].wait_time = 10.;
                let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
                    unreachable!()
                };
                spec.prt_life_bias = 1.;
                spec.render_before_clump = index == 1 && second_before_clump;
                restart_instance(instance);
                instance.objects[0].visible = true;
                instance.objects[0].particle_order = index as u64;
            }
            player.update(0.);
            for (instance, draw) in player.active.iter().zip(draws) {
                assert_eq!(
                    instance.objects[0].particles[0].life,
                    sample_particle_scalar(2., 1., draw)
                );
            }
            // Original rand from seed 1 after two (gap + 16 birth draws) updates.
            assert_eq!(player.task_random_seed, 0x2d128b23);
            assert_eq!(task_leg_duration(1., 0., &mut player.task_random_seed), 1.);
            assert_eq!(player.task_random_seed, 0x074d495a);
        }
    }

    #[test]
    fn eft_particle_draw_gates_and_rotation_follow_native_flags() {
        for (total, gradual, size_gradual, rot2d_gradual, count) in [
            (false, true, true, true, 23),
            (true, true, true, true, 15),
            (false, false, false, false, 9),
        ] {
            let mut player = particle_color_task_player(false);
            let rt = &mut player.active[0].objects[0];
            rt.particle_color.total = total;
            let spec = EftParticle {
                prt_life: 8.,
                prt_emit: 1,
                max_prt: 1,
                color_gradual: gradual,
                size_gradual,
                rot2d: 0.7,
                rot2d_gradual,
                start_rot2d: 0.3,
                end_rot2d: 2.7,
                ..Default::default()
            };
            let mut seed = 1;
            update_emitter(rt, &spec, &Mat44::new_identity(), 0., false, &mut seed);
            let mut expected = 1;
            for _ in 0..count {
                next_effect_rand(&mut expected);
            }
            assert_eq!(seed, expected);
            let before = rt.particles[0].rot2d;
            update_emitter(rt, &spec, &Mat44::new_identity(), 0.5, true, &mut seed);
            let expected_angle = if rot2d_gradual { 1.5 } else { 0.7 };
            assert!((rt.particles[0].rot2d - expected_angle).abs() < 1e-6);
            assert_eq!(before, if rot2d_gradual { 0.3 } else { 0.7 });
        }
    }

    #[test]
    fn eft_particle_birth_samples_lifetime_and_size_biases() {
        let mut saw_expired = false;
        let mut saw_short_life = false;
        let mut saw_start_bias = false;
        let mut saw_end_bias = false;
        for seed in 1u32..=128 {
            let mut player = particle_color_task_player(false);
            let rt = &mut player.active[0].objects[0];
            player.task_random_seed = seed.wrapping_mul(0x9e3779b9);
            let spec = EftParticle {
                emit_gap: 0.,
                prt_life: 1.,
                prt_life_bias: 2.,
                prt_emit: 1,
                max_prt: 16,
                size_gradual: true,
                start_size: [10., 20.],
                end_size: [0., -5.],
                start_size_bias: [2., 4.],
                end_size_bias: [1., 2.],
                ..Default::default()
            };
            update_emitter(
                rt,
                &spec,
                &Mat44::new_identity(),
                0.,
                false,
                &mut player.task_random_seed,
            );
            let Some(p) = rt.particles.first() else {
                saw_expired = true;
                continue;
            };
            assert!(p.life > 0. && p.life <= 3.);
            saw_short_life |= p.life < 0.15;
            assert!((8.0..=12.0).contains(&p.start_size[0]));
            assert!((16.0..=24.0).contains(&p.start_size[1]));
            let end: [f32; 2] = std::array::from_fn(|i| p.start_size[i] + p.size_rate[i] * p.life);
            assert!((-1.0001..=1.0001).contains(&end[0]));
            assert!((-7.0001..=-2.9999).contains(&end[1]));
            saw_start_bias |= (p.start_size[0] - 10.).abs() > 0.1;
            saw_end_bias |= end[0].abs() > 0.1;
        }
        assert!(saw_expired && saw_short_life && saw_start_bias && saw_end_bias);

        let mut player = particle_color_task_player(false);
        let rt = &mut player.active[0].objects[0];
        let spec = EftParticle {
            emit_gap: 0.,
            prt_life: 1.,
            prt_emit: 1,
            max_prt: 16,
            size: [2., 100.],
            start_size_bias: [100.; 2],
            end_size_bias: [100.; 2],
            ..Default::default()
        };
        update_emitter(
            rt,
            &spec,
            &Mat44::new_identity(),
            0.,
            false,
            &mut player.task_random_seed,
        );
        assert_eq!(rt.particles[0].start_size, [2., 100.]);
        assert_eq!(rt.particles[0].size_rate, [0.; 2]);
    }

    #[test]
    fn eft_zero_volume_particles_spawn_at_the_emitter_without_synthetic_offsets() {
        use fileformats::pal4::eft::EftEmitterShape;
        for shape in [
            EftEmitterShape::Cuboid,
            EftEmitterShape::Cylinder,
            EftEmitterShape::Sphere,
        ] {
            let mut player = particle_color_task_player(false);
            let rt = &mut player.active[0].objects[0];
            let spec = EftParticle {
                emitter_shape: shape,
                emit_gap: 0.,
                prt_life: 2.,
                prt_emit: 3,
                max_prt: 16,
                ..Default::default()
            };
            let anchor = Vec3::new(10., 20., -30.);
            update_emitter(
                rt,
                &spec,
                &particle_emitter_matrix(
                    anchor,
                    Vec3::new(0., 0.7f32.to_degrees(), 0.),
                    Vec3::new(1., 1., 1.),
                ),
                0.,
                false,
                &mut player.task_random_seed,
            );
            assert_eq!(rt.particles.len(), 3);
            for p in &rt.particles {
                assert_eq!([p.pos.x, p.pos.y, p.pos.z], [10., 20., -30.]);
            }
        }
    }

    #[test]
    fn eft_cuboid_spawn_volume_rotates_with_the_emitter_heading() {
        let mut saw_positive = false;
        let mut saw_negative = false;
        for seed in 1..=64 {
            let mut player = particle_color_task_player(false);
            let rt = &mut player.active[0].objects[0];
            player.task_random_seed = seed;
            let spec = EftParticle {
                emitter_size: [200., 0., 0.],
                emit_gap: 0.,
                prt_life: 2.,
                prt_emit: 1,
                max_prt: 16,
                ..Default::default()
            };
            update_emitter(
                rt,
                &spec,
                &particle_emitter_matrix(
                    Vec3::new(10., 20., -30.),
                    Vec3::new(0., 90., 0.),
                    Vec3::new(1., 1., 1.),
                ),
                0.,
                false,
                &mut player.task_random_seed,
            );
            let p = &rt.particles[0];
            assert!((p.pos.x - 10.).abs() < 1e-4);
            assert_eq!(p.pos.y, 20.);
            assert!((p.pos.z + 30.).abs() <= 100.);
            saw_positive |= p.pos.z + 30. > 20.;
            saw_negative |= p.pos.z + 30. < -20.;
        }
        assert!(saw_positive && saw_negative);
    }

    #[test]
    fn eft_unbiased_particle_velocity_normalizes_direction_without_synthetic_jitter() {
        for (direction, speed, expected) in [
            ([3., 4., 0.], 10., [6., 8., 0.]),
            ([3., 4., 0.], -10., [-6., -8., 0.]),
            ([0.; 3], 10., [0.; 3]),
        ] {
            let mut player = particle_color_task_player(false);
            let effect = Rc::make_mut(&mut player.active[0].effect);
            effect.tasks[0].wait_time = 10.;
            let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
                unreachable!()
            };
            spec.init_dir = direction;
            spec.init_vel = speed;
            restart_instance(&mut player.active[0]);
            player.active[0].objects[0].visible = true;
            player.update(0.);
            let velocity = player.active[0].objects[0].particles[0].vel;
            assert_eq!([velocity.x, velocity.y, velocity.z], expected);
        }
    }

    #[test]
    fn eft_particle_velocity_uses_authored_bias_axes_and_signed_speed_range() {
        let mut saw_positive_y = false;
        let mut saw_negative_y = false;
        let mut saw_speed_offset = false;
        for seed in 1..=64 {
            let mut player = particle_color_task_player(false);
            let effect = Rc::make_mut(&mut player.active[0].effect);
            effect.tasks[0].wait_time = 10.;
            let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
                unreachable!()
            };
            spec.init_dir = [0., 0., 1.];
            spec.init_dir_bias = [0., 4., 0.];
            spec.init_vel = -3.;
            spec.init_vel_bias = 0.5;
            restart_instance(&mut player.active[0]);
            player.active[0].objects[0].visible = true;
            player.task_random_seed = seed;
            player.update(0.);
            let velocity = player.active[0].objects[0].particles[0].vel;
            assert_eq!(velocity.x, 0.);
            assert!(velocity.z < 0.);
            let speed = (velocity.x.powi(2) + velocity.y.powi(2) + velocity.z.powi(2)).sqrt();
            assert!((2.49..=3.51).contains(&speed));
            saw_speed_offset |= (speed - 3.).abs() > 0.1;
            saw_positive_y |= velocity.y > 0.;
            saw_negative_y |= velocity.y < 0.;
        }
        assert!(saw_positive_y && saw_negative_y && saw_speed_offset);
    }

    #[test]
    fn eft_particle_sizes_preserve_rectangles_constant_mode_and_unclamped_ramps_in_meshes() {
        use radiance::rendering::{RenderObject, RenderObjectHandle, RenderingComponent};
        use std::cell::{RefCell, RefMut};

        struct Draw(RefCell<VertexBuffer>);
        impl RenderObject for Draw {
            fn update_vertices(&self, update: &dyn Fn(RefMut<VertexBuffer>)) {
                update(self.0.borrow_mut());
            }
        }

        for (gradual, size, start, end, expected) in [
            (false, [2., 100.], [50., 60.], [100., 200.], [[2., 100.]; 3]),
            (
                true,
                [50.; 2],
                [2., 100.],
                [10., 180.],
                [[2., 100.], [4., 120.], [6., 140.]],
            ),
            (
                true,
                [50.; 2],
                [2., 100.],
                [0.; 2],
                [[2., 100.], [1.5, 75.], [1., 50.]],
            ),
            (false, [-2., 0.], [1.; 2], [9.; 2], [[-2., 0.]; 3]),
        ] {
            let mut player = particle_color_task_player(false);
            let effect = Rc::make_mut(&mut player.active[0].effect);
            effect.tasks[0].wait_time = 10.;
            let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
                unreachable!()
            };
            spec.max_prt = 1;
            spec.size = size;
            spec.size_gradual = gradual;
            spec.start_size = start;
            spec.end_size = end;
            restart_instance(&mut player.active[0]);
            player.active[0].objects[0].visible = true;
            let quad = CoreEntity::create("particle-size".into(), false);
            let draw = Rc::new(Draw(RefCell::new(VertexBuffer::new(
                VertexComponents::POSITION | VertexComponents::DIFFUSE_ARGB,
                4,
            ))));
            let mut rendering = RenderingComponent::new();
            rendering.push_render_object(RenderObjectHandle::from_dyn(draw.clone()));
            quad.set_rendering_component(Some(Rc::new(rendering)));
            for (dt, expected) in [0., 0.5, 0.5].into_iter().zip(expected) {
                player.update(dt);
                assert_eq!(player.collect_sprites()[0].size, expected);
                update_particle_quad_mesh(
                    &quad,
                    &player.active[0].objects[0].particles,
                    1,
                    Vec3::new(1., 0., 0.),
                    Vec3::new(0., 1., 0.),
                    None,
                    false,
                    None,
                );
                let vertices = draw.0.borrow();
                let top_left = vertices.position(0).unwrap();
                let top_right = vertices.position(1).unwrap();
                let bottom_left = vertices.position(2).unwrap();
                assert!((top_right.x - top_left.x - expected[0]).abs() < 1e-4);
                assert!((top_left.y - bottom_left.y - expected[1]).abs() < 1e-4);
                drop(vertices);
                player.active[0].objects[0].particles[0].rot2d = std::f32::consts::FRAC_PI_2;
                update_particle_quad_mesh(
                    &quad,
                    &player.active[0].objects[0].particles,
                    1,
                    Vec3::new(1., 0., 0.),
                    Vec3::new(0., 1., 0.),
                    None,
                    false,
                    None,
                );
                let vertices = draw.0.borrow();
                let left = vertices.position(0).unwrap();
                let right = vertices.position(1).unwrap();
                let bottom = vertices.position(2).unwrap();
                assert!((right.x - left.x).abs() < 1e-4);
                assert!((right.y - left.y - expected[0]).abs() < 1e-4);
                assert!((left.x - bottom.x + expected[1]).abs() < 1e-4);
                player.active[0].objects[0].particles[0].rot2d = 0.;
            }
        }
    }

    #[test]
    fn eft_point_particles_publish_distinct_native_corner_transforms() {
        let center = Vec3::new_zeros();
        let [x, y, z] = [0x400a_0cc1, 0x411f_2f99, 0xc0d0_a8e9].map(f32::from_bits);
        let origin = Vec3::new(x, y, z);
        for (billboard, face_point, axis_xz, basis) in [
            (
                false,
                true,
                false,
                [
                    [0xc01c_3b19, 0xbe08_edc0, 0xbf81_7a73],
                    [0xbe36_b4d5, 0xbf52_adfc, 0x3f0a_1425],
                ],
            ),
            (
                true,
                true,
                false,
                [
                    [0xbfe9_566e, 0xbf52_adfc, 0xbb98_1580],
                    [0x3fa3_f312, 0xc036_7433, 0x401f_c854],
                ],
            ),
            (
                true,
                false,
                false,
                [
                    [0xbff3_94b8, 0x3f11_6e08, 0x3e72_f804],
                    [0x3f80_7732, 0x3ffb_e44e, 0x4055_6a72],
                ],
            ),
            (
                false,
                true,
                true,
                [
                    [0xbfd2_7fd3, 0x4000_0000, 0xbf0b_4450],
                    [0x3e36_b4d5, 0x3f52_adfc, 0xbf0a_1425],
                ],
            ),
            (
                false,
                false,
                true,
                [
                    [0xbfd2_7fd3, 0x4000_0000, 0xbf0b_4450],
                    [0x3f73_104d, 0x405d_b3d7, 0x3ea0_cfbf],
                ],
            ),
            (
                true,
                true,
                true,
                [
                    [0x3fbb_a938, 0xbf52_adfc, 0x3f8a_ac3a],
                    [0xc021_16c4, 0xc036_7433, 0x3f9e_c0e8],
                ],
            ),
            (
                true,
                false,
                true,
                [
                    [0x3fd2_7fd3, 0x3f80_0000, 0x3f0b_4450],
                    [0xbff3_104d, 0x405d_b3d7, 0xbf20_cfbf],
                ],
            ),
        ] {
            let mut player = particle_color_task_player(false);
            player.update(0.25);
            let instance = &mut player.active[0];
            instance.anchor_pos = Vec3::new(0.0, 0.0, 0.0);
            instance.yaw_rad = 0.0;
            instance.parent_scale = Vec3::new(1.0, 1.0, 1.0);
            let EftObjectKind::Particle(spec) =
                &mut Rc::make_mut(&mut instance.effect).objects[0].kind
            else {
                unreachable!()
            };
            spec.is_point = true;
            spec.axis_face_point = face_point;
            spec.is_billboard = billboard;
            spec.axis_xz = axis_xz;
            let one_sided = PointParticleFacing::is_one_sided(spec);
            let object = &mut instance.objects[0];
            object.cur_pos = origin;
            object.base_pos = object.cur_pos;
            let particle = &mut object.particles[0];
            particle.pos = center;
            particle.start_size = [2.0, 4.0];
            particle.rot2d = 30.0;
            let quad = CoreEntity::create("point-face-particle".into(), false);
            let draw = capture_quad_mesh(&quad, 1);
            object.quad_entity = Some(quad);
            object.quad_capacity = 1;

            player.update_with_camera(
                0.0,
                Vec3::new(0.6, 0.8, 0.0),
                Vec3::new(-0.8, 0.6, 0.0),
                Some(EftCameraPose {
                    eye: origin,
                    look_at: center,
                    up: None,
                }),
            );
            let vertices = draw.0.borrow();
            let [right, up] = basis.map(|axis| vec3_from(axis.map(f32::from_bits)));
            for (index, (x, y)) in [(-0.5, 0.5), (0.5, 0.5), (-0.5, -0.5), (0.5, -0.5)]
                .into_iter()
                .enumerate()
            {
                let expected = Vec3::add(&Vec3::scalar_mul(x, &right), &Vec3::scalar_mul(y, &up));
                let actual = vertices.position(index).unwrap();
                assert!(
                    Vec3::sub(actual, &expected).norm2() < 1e-11,
                    "billboard={billboard} face_point={face_point} xz={axis_xz} corner {index}: {actual:?} != {expected:?}"
                );
            }
            assert_eq!(one_sided, !face_point);
            if one_sided && !axis_xz {
                let (_, indices) = eft_quad_geometry(1, one_sided);
                for triangle in indices.chunks_exact(3) {
                    let [a, b, c] =
                        std::array::from_fn(|i| *vertices.position(triangle[i] as usize).unwrap());
                    let normal = Vec3::cross(&Vec3::sub(&b, &a), &Vec3::sub(&c, &a));
                    assert!(Vec3::dot(&normal, &Vec3::sub(&origin, &center)) > 0.0);
                }
            }
        }
    }

    #[test]
    fn eft_camera_facing_quads_use_same_tick_camera_cut() {
        use fileformats::pal4::eft::EftBillboard;

        let mut player = particle_color_task_player(false);
        player.update(0.25);
        let instance = &mut player.active[0];
        let EftObjectKind::Particle(spec) = &mut Rc::make_mut(&mut instance.effect).objects[0].kind
        else {
            unreachable!();
        };
        spec.is_point = true;
        spec.axis_face_point = true;
        spec.is_billboard = false;
        let object = &mut instance.objects[0];
        object.particles[0].pos = Vec3::new_zeros();
        object.particles[0].rot2d = 0.0;
        let quad = CoreEntity::create("camera-cut-particle".into(), false);
        let draw = capture_quad_mesh(&quad, 1);
        object.quad_entity = Some(quad);
        object.quad_capacity = 1;

        let mut screen_player = particle_color_task_player(false);
        screen_player.update(0.25);
        let mut screen = screen_player.active.remove(0);
        let EftObjectKind::Particle(spec) = &mut Rc::make_mut(&mut screen.effect).objects[0].kind
        else {
            unreachable!();
        };
        spec.is_point = true;
        spec.is_billboard = false;
        spec.axis_face_point = false;
        let object = &mut screen.objects[0];
        object.particles[0].pos = Vec3::new_zeros();
        object.particles[0].rot2d = 0.0;
        object.particles[0].start_size = [6.0, 4.0];
        let quad = CoreEntity::create("camera-cut-screen-particle".into(), false);
        let screen_draw = capture_quad_mesh(&quad, 1);
        object.quad_entity = Some(quad);
        object.quad_capacity = 1;
        player.active.push(screen);

        let mut sprite_draws = Vec::new();
        for kind in [
            EftObjectKind::Billboard(EftBillboard {
                width: 8.0,
                height: 8.0,
                ..Default::default()
            }),
            EftObjectKind::SequenceAnim(EftSequenceAnim {
                sub_tex_width: 8.0,
                sub_tex_height: 8.0,
                ..Default::default()
            }),
        ] {
            let mut sprite = nested_sub_effect_player().active.remove(0);
            sprite.anchor_pos = Vec3::new_zeros();
            sprite.task_clocks.clear();
            let effect = Rc::make_mut(&mut sprite.effect);
            effect.tasks.clear();
            effect.objects[0].kind = kind;
            let object = &mut sprite.objects[0];
            object.visible = true;
            object.sub_instance = None;
            object.cur_pos = Vec3::new_zeros();
            object.cur_rot = Vec3::new_zeros();
            object.cur_scale = Vec3::new(1.0, 1.0, 1.0);
            let quad = CoreEntity::create("camera-cut-sprite".into(), false);
            sprite_draws.push(capture_quad_mesh(&quad, 1));
            object.quad_entity = Some(quad);
            object.quad_capacity = 1;
            player.active.push(sprite);
        }

        let camera = camera_adapter_player(
            EftCamera {
                position: [10.0, 0.0, 0.0],
                lock_look_at: true,
                ..Default::default()
            },
            vec![],
        )
        .active
        .remove(0);
        player.active.push(camera);
        player.update_with_camera(
            0.0,
            Vec3::new(0.0, -1.0, 0.0),
            Vec3::EAST,
            Some(EftCameraPose {
                eye: Vec3::new(0.0, 0.0, 10.0),
                look_at: Vec3::new_zeros(),
                up: Some(Vec3::EAST),
            }),
        );

        let eye = player.active_camera.unwrap().eye;
        assert_eq!([eye.x, eye.y, eye.z], [10.0, 0.0, 0.0]);
        let vertices = draw.0.borrow();
        let edge = Vec3::sub(vertices.position(2).unwrap(), vertices.position(0).unwrap());
        assert!(
            edge.x.abs() > 0.0 && edge.y == 0.0 && edge.z == 0.0,
            "{edge:?}"
        );
        let vertices = screen_draw.0.borrow();
        let edge = Vec3::sub(vertices.position(1).unwrap(), vertices.position(0).unwrap());
        assert_eq!([edge.x, edge.y, edge.z], [0.0, 0.0, -6.0]);
        let edge = Vec3::sub(vertices.position(2).unwrap(), vertices.position(0).unwrap());
        assert_eq!([edge.x, edge.y, edge.z], [0.0, -4.0, 0.0]);
        for draw in sprite_draws {
            let vertices = draw.0.borrow();
            let edge = Vec3::sub(vertices.position(1).unwrap(), vertices.position(0).unwrap());
            assert!(
                edge.z.abs() == 8.0 && edge.x == 0.0 && edge.y == 0.0,
                "{edge:?}"
            );
        }
    }

    #[test]
    fn eft_unbiased_particles_keep_authored_lifetimes_without_minimum_or_maximum() {
        for life in [-1.0, 0.0, 0.03125, 0.125, 4.0, 8.0] {
            let mut player = particle_color_task_player(false);
            let instance = &mut player.active[0];
            instance.duration = 30.0;
            let effect = Rc::make_mut(&mut instance.effect);
            effect.tasks[0].wait_time = 30.0;
            let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
                unreachable!()
            };
            spec.max_prt = 1;
            spec.prt_life = life;
            restart_instance(instance);
            instance.objects[0].visible = true;
            player.update(0.0);
            if life <= 0.0 {
                assert!(player.collect_sprites().is_empty());
                assert!(player.active[0].objects[0].particles.is_empty());
                continue;
            }
            assert_eq!(player.active[0].objects[0].particles[0].life, life);
            player.update(life * 0.5);
            assert_eq!(player.collect_sprites().len(), 1);
            player.update(life * 0.5);
            assert!(player.collect_sprites().is_empty());
            assert!(player.active[0].objects[0].particles.is_empty());
        }
    }

    #[test]
    fn eft_nonpositive_particle_gaps_emit_once_on_each_zero_delta_update() {
        for gap in [-0.25, 0.0] {
            let mut player = particle_color_task_player(false);
            let effect = Rc::make_mut(&mut player.active[0].effect);
            effect.tasks[0].wait_time = 10.0;
            let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
                unreachable!()
            };
            spec.emit_gap = gap;
            restart_instance(&mut player.active[0]);
            player.active[0].objects[0].visible = true;
            for count in 1..=3 {
                player.update(0.0);
                assert_eq!(player.collect_sprites().len(), count);
            }
        }
    }

    #[test]
    fn eft_short_particle_gaps_keep_thresholds_and_discard_overshoot() {
        let mut player = particle_color_task_player(false);
        let effect = Rc::make_mut(&mut player.active[0].effect);
        effect.tasks[0].wait_time = 10.0;
        let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
            unreachable!()
        };
        let gap = 1.0 / 128.0;
        spec.emit_gap = gap;
        restart_instance(&mut player.active[0]);
        player.active[0].objects[0].visible = true;
        for (dt, count) in [
            (0.0, 1),
            (gap * 0.5, 1),
            (gap * 0.5, 2),
            (gap * 8.0, 3),
            (0.0, 3),
            (gap * 0.5, 3),
            (gap * 0.5, 4),
        ] {
            player.update(dt);
            assert_eq!(player.collect_sprites().len(), count);
        }
        restart_instance(&mut player.active[0]);
        player.active[0].objects[0].visible = true;
        player.update(0.0);
        assert_eq!(player.collect_sprites().len(), 1);
    }

    #[test]
    fn eft_particles_age_on_birth_and_full_emitters_wait_for_the_next_tick_to_refill() {
        let mut player = particle_color_task_player(false);
        player.active[0].duration = 10.0;
        let effect = Rc::make_mut(&mut player.active[0].effect);
        effect.tasks[0].wait_time = 10.0;
        let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
            unreachable!()
        };
        spec.max_prt = 1;
        spec.prt_life = 0.5;
        restart_instance(&mut player.active[0]);
        player.active[0].objects[0].visible = true;
        player.update(0.0);
        assert_eq!(player.active[0].objects[0].particles.len(), 1);
        player.update(0.5);
        assert!(player.active[0].objects[0].particles.is_empty());
        player.update(0.25);
        assert_eq!(player.active[0].objects[0].particles.len(), 1);
        assert_eq!(player.active[0].objects[0].particles[0].age, 0.25);
        assert_eq!(
            player.collect_sprites()[0]
                .rgba
                .map(|v| (v * 255.0).round() as u8),
            [128, 0, 128, 255],
        );
        restart_instance(&mut player.active[0]);
        player.active[0].objects[0].visible = true;
        player.update(0.5);
        assert!(player.active[0].objects[0].particles.is_empty());
    }

    #[test]
    fn eft_particle_clocks_admit_rounded_equality() {
        let mut player = particle_color_task_player(false);
        player.active[0].duration = 10.0;
        let effect = Rc::make_mut(&mut player.active[0].effect);
        effect.tasks[0].wait_time = 10.0;
        let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
            unreachable!()
        };
        spec.emit_gap = 1.0;
        spec.prt_life = 1.0;
        spec.max_prt = 1;
        let previous = f32::from_bits(1.0_f32.to_bits() - 1);
        let dt = f32::EPSILON / 4.0;
        player.active[0].objects[0]
            .particle_emission
            .sample_next_gap(1., 0., &mut player.task_random_seed);
        player.active[0].objects[0].emit_accum = previous;
        player.update(dt / 2.0);
        assert!(player.active[0].objects[0].particles.is_empty());
        assert_eq!(player.active[0].objects[0].emit_accum, previous);
        player.update(dt);
        assert_eq!(player.active[0].objects[0].particles.len(), 1);
        let object = &mut player.active[0].objects[0];
        object.particles[0].age = previous;
        object.particle_emission.apply_task(false, false, 0.0, 1);
        player.update(dt / 2.0);
        assert_eq!(player.active[0].objects[0].particles.len(), 1);
        assert_eq!(player.active[0].objects[0].particles[0].age, previous);
        player.update(dt);
        assert!(player.active[0].objects[0].particles.is_empty());
    }

    #[test]
    fn eft_decrease_dispatches_once_and_outlives_task_completion_without_fading() {
        let mut player = particle_color_task_player(false);
        let instance = &mut player.active[0];
        instance.duration = 10.0;
        let effect = Rc::make_mut(&mut instance.effect);
        effect.tasks[0].wait_time = 0.0;
        effect.tasks[0].expect_time = 0.125;
        effect.tasks[0].kind = EftTaskKind::Decress {
            decress: true,
            incress: false,
            time: 1.0,
        };
        effect.tasks.push(EftTask {
            object_index: 0,
            wait_mode: 2,
            wait_time: 10.0,
            expect_time: 0.0,
            kind: EftTaskKind::HideObj,
        });
        instance.task_clocks.push(EftTaskClock::default());
        let EftObjectKind::Particle(spec) = &mut effect.objects[0].kind else {
            unreachable!()
        };
        spec.max_prt = 4;
        spec.color_gradual = false;
        spec.alpha_auto_gradual = false;
        player.update(0.0);
        assert_eq!(player.active[0].objects[0].particles.len(), 1);
        for expected_limit in [3, 2, 1, 0] {
            player.update(0.25);
            let instance = &player.active[0];
            assert!(instance.task_clocks[0].finished_at.is_some());
            assert_eq!(
                instance.objects[0].particle_emission.current_limit(4),
                expected_limit,
            );
            assert_eq!(
                instance.objects[0].cur_color,
                rgba_u8_to_f32([51, 102, 153, 204]),
            );
        }
        assert_eq!(player.active[0].objects[0].particles.len(), 3);
        assert!(
            player
                .collect_sprites()
                .iter()
                .all(|p| p.rgba.map(|v| (v * 255.0).round() as u8) == [51, 102, 153, 204]),
        );
        restart_instance(&mut player.active[0]);
        let object = &player.active[0].objects[0];
        assert!(object.particles.is_empty());
        assert!(object.particle_emission.is_emitting());
        assert_eq!(object.particle_emission.current_limit(4), 4);
    }

    #[test]
    fn eft_particle_decrease_rounds_before_truncating_the_next_cap() {
        let mut player = particle_color_task_player(false);
        let instance = &mut player.active[0];
        let EftObjectKind::Particle(spec) = &mut Rc::make_mut(&mut instance.effect).objects[0].kind
        else {
            unreachable!()
        };
        spec.max_prt = 4;
        spec.prt_emit = 4;
        spec.prt_life = 10.0;
        let frame = Mat44::new_identity();
        let object = &mut instance.objects[0];
        for (time, dt, next_cap) in [
            (2.0, 0.5, 3),
            (2.0, 0.5 + 2_f64.powi(-26), 3),
            (2.0, 0.5 + 2_f64.powi(-23), 2),
            (0.4, f64::from(0.1_f32), 3),
        ] {
            object.particles.clear();
            object.particle_emission.reset();
            object.emit_accum = object.particle_emission.next_gap();
            object.particle_emission.apply_task(true, false, time, 4);
            step_emitter(object, spec, &frame, dt, false, &mut 1);
            assert_eq!(object.particles.len(), 4);
            assert_eq!(object.particle_emission.current_limit(4), next_cap);
        }
    }

    #[test]
    fn eft_particle_negative_decrease_uses_the_growing_cap_for_births() {
        let mut player = particle_color_task_player(false);
        let instance = &mut player.active[0];
        let EftObjectKind::Particle(spec) = &mut Rc::make_mut(&mut instance.effect).objects[0].kind
        else {
            unreachable!()
        };
        spec.max_prt = 4;
        spec.prt_emit = 4;
        spec.prt_life = 10.0;
        spec.emit_gap = 0.0;
        let frame = Mat44::new_identity();
        let object = &mut instance.objects[0];
        let mut seed = 1;
        step_emitter(object, spec, &frame, 0.0, false, &mut seed);
        assert_eq!(object.particles.len(), 4);

        object.particle_emission.apply_task(true, false, -1.0, 4);
        for (expected_count, next_cap) in [(4, 5), (5, 6)] {
            step_emitter(object, spec, &frame, 0.25, false, &mut seed);
            assert_eq!(object.particles.len(), expected_count);
            assert_eq!(object.particle_emission.current_limit(4), next_cap);
        }
    }

    #[test]
    fn eft_particle_emission_discards_overshoot_instead_of_catching_up_bursts() {
        let mut player = particle_color_task_player(false);
        Rc::make_mut(&mut player.active[0].effect).tasks[0].wait_time = 10.0;
        player.active[0].duration = 10.0;
        player.update(0.625);
        assert_eq!(player.active[0].objects[0].particles.len(), 1);
        player.update(0.125);
        assert_eq!(player.active[0].objects[0].particles.len(), 1);
        player.update(0.125);
        assert_eq!(player.active[0].objects[0].particles.len(), 2);
    }

    #[test]
    fn eft_disabled_decrease_stops_new_particles_but_drains_existing_ones() {
        let mut player = particle_color_task_player(false);
        player.active[0].duration = 10.0;
        let effect = Rc::make_mut(&mut player.active[0].effect);
        effect.tasks[0].expect_time = 0.01;
        effect.tasks[0].kind = EftTaskKind::Decress {
            decress: false,
            incress: false,
            time: 0.0,
        };
        player.update(0.25);
        assert_eq!(player.active[0].objects[0].particles.len(), 1);
        player.update(0.25);
        assert_eq!(player.active[0].objects[0].particles.len(), 1);
        assert!(!player.active[0].objects[0].particle_emission.is_emitting());
        player.update(1.75);
        assert!(player.active[0].objects[0].particles.is_empty());
        restart_instance(&mut player.active[0]);
        player.active[0].objects[0].visible = true;
        player.update(0.25);
        assert_eq!(player.active[0].objects[0].particles.len(), 1);
    }

    fn eft_object_by_label<'a>(inst: &'a ActiveEftInstance, label: &str) -> &'a EftObjectRuntime {
        inst.effect
            .objects
            .iter()
            .zip(&inst.objects)
            .find_map(|(def, runtime)| (def.label == label).then_some(runtime))
            .unwrap()
    }

    fn stock_tm06_sources(root: &ActiveEftInstance) -> [&EftObjectRuntime; 3] {
        let group = eft_object_by_label(root, "rq")
            .sub_instance
            .as_deref()
            .unwrap();
        let first = eft_object_by_label(group, "rq")
            .sub_instance
            .as_deref()
            .unwrap();
        let second = eft_object_by_label(group, "rq2")
            .sub_instance
            .as_deref()
            .unwrap();
        [
            eft_object_by_label(first, "mx1"),
            eft_object_by_label(first, "mx"),
            eft_object_by_label(second, "mx2"),
        ]
    }

    #[test]
    #[ignore = "requires original H_TM06.2.eft and SJ.dff; set PAL4_ASSET_ROOT"]
    fn eft_stock_h_tm06_2_captures_and_retires_nested_afterimages() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
        );
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let target = Vec3::new(0.0, 0.0, 200.0);
        assert!(player.play_owner_managed_tagged(
            "stock",
            "H_TM06.2",
            Vec3::new_zeros(),
            target,
            &scene,
            &loader,
        ));
        let mut camera = Some(EftCameraPose {
            eye: Vec3::new(0.0, 500.0, 800.0),
            look_at: target,
            up: Some(Vec3::UP),
        });
        let mut first = [None; 3];
        let mut last = [None; 3];
        let mut captured_while_camera_and_particle_visible = [false; 3];
        let mut captures: [Vec<(usize, usize)>; 3] = std::array::from_fn(|_| Vec::new());
        for frame in 0..=500 {
            let t = frame as f32 * 0.01;
            player.update_with_camera_ticks(
                if frame == 0 { 0.0 } else { 0.01 },
                Vec3::EAST,
                Vec3::UP,
                camera,
                || 1000,
            );
            camera = player.active_camera.or(camera);
            scene.inner::<CoreScene>().sync_deferred_frames();
            let Some(root) = player.active.first() else {
                assert!(
                    t > 4.0,
                    "effect ended before its authored particle hide: {t}"
                );
                break;
            };
            for (i, (source, count)) in stock_tm06_sources(root)
                .into_iter()
                .zip([8, 8, 4])
                .enumerate()
            {
                let trail = &source.rump;
                let visible = trail
                    .clumps
                    .iter()
                    .filter(|copy| copy.entity.visible())
                    .count();
                if visible == 0 {
                    assert!(trail.samples.is_empty());
                    continue;
                }
                assert_eq!(visible, count);
                first[i].get_or_insert(t);
                last[i] = Some(t);
                if let Some(sample) = trail.samples.first() {
                    let copy = &trail.clumps[sample.slot].entity;
                    assert_eq!(
                        copy.transform().borrow().matrix().floats(),
                        sample.frame.floats()
                    );
                    if sample.age == 0.01 {
                        captures[i].push((frame, sample.slot));
                    }
                    captured_while_camera_and_particle_visible[i] |=
                        player.active_camera.is_some() && eft_object_by_label(root, "lz2").visible;
                }
            }
        }
        for (i, ((start, end), (expected_start, expected_end))) in first
            .into_iter()
            .zip(last)
            .zip([(1.0, 2.5), (1.05, 2.55), (2.1, 2.6)])
            .enumerate()
        {
            assert!(
                (start.unwrap() - expected_start).abs() <= 0.05,
                "{i}: {start:?}"
            );
            assert!((end.unwrap() - expected_end).abs() <= 0.05, "{i}: {end:?}");
        }
        assert_eq!(captured_while_camera_and_particle_visible, [true; 3]);
        for (samples, expected_slots) in captures.iter().zip([
            [7, 6, 5, 4, 3, 2, 1, 0, 7, 6],
            [7, 6, 5, 4, 3, 2, 1, 0, 7, 6],
            [3, 2, 1, 0, 3, 2, 1, 0, 3, 2],
        ]) {
            assert!(samples.len() >= expected_slots.len());
            assert_eq!(
                samples[..expected_slots.len()]
                    .iter()
                    .map(|&(_, slot)| slot)
                    .collect::<Vec<_>>(),
                expected_slots
            );
            assert!(samples.windows(2).all(|pair| pair[1].0 - pair[0].0 == 2));
        }

        // Native wrapper replay with the parent visited before both children.
        for (dt, show_frames, rump_frames, mx2_poses, mx2_capture_polls, mx2_copy_poses) in [
            (
                0.05,
                [19, 19, 16],
                [19, 19, 42],
                [
                    (19, [0xc3285556, 0x412d5555, 0x41000000, 0x41000000]),
                    (24, [0x430c0000, 0x41700000, 0x41000000, 0x41000000]),
                    (42, [0x43340000, 0x41700000, 0x41000000, 0x41000000]),
                    (46, [0x433e0000, 0x41700000, 0x40d80000, 0x40f00000]),
                    (54, [0x43c30000, 0x41700000, 0x3f000000, 0x40a00000]),
                ],
                (43..=52).step_by(1),
                [
                    (43, [0x43390000, 0x41000000]),
                    (46, [0x433e0000, 0x40f00000]),
                    (52, [0x433e0000, 0x40a00000]),
                ],
            ),
            (
                1.0 / 60.0,
                [60, 62, 49],
                [60, 62, 127],
                [
                    (52, [0xc35171c7, 0x412471c7, 0x41000000, 0x41000000]),
                    (69, [0x430c0000, 0x41700000, 0x41000000, 0x41000000]),
                    (127, [0x43390009, 0x41700000, 0x41000000, 0x41000000]),
                    (132, [0x433e000a, 0x41700000, 0x40f2aaab, 0x40faaaab]),
                    (163, [0x43c30007, 0x41700000, 0x3f00000e, 0x40a00006]),
                ],
                (129..=157).step_by(2),
                [
                    (129, [0x433c555f, 0x41000000]),
                    (133, [0x433e000a, 0x40f55556]),
                    (157, [0x433e000a, 0x40a00006]),
                ],
            ),
        ] {
            let scene = CoreScene::create();
            let mut player = EftCombatPlayer::new();
            assert!(player.play_owner_managed_tagged(
                "stock",
                "H_TM06.2",
                Vec3::new_zeros(),
                target,
                &scene,
                &loader,
            ));
            let last_start = *rump_frames.iter().max().unwrap();
            let mut captures = Vec::new();
            let expected_captures: Vec<_> = mx2_capture_polls
                .zip([3, 2, 1, 0].into_iter().cycle())
                .collect();
            let &(finish_poll, final_slot) = expected_captures.last().unwrap();
            for frame in 1..=mx2_poses.last().unwrap().0 {
                let before_finish = (frame == finish_poll).then(|| {
                    let mx2 = stock_tm06_sources(&player.active[0])[2];
                    let copy = &mx2.rump.clumps[final_slot].entity;
                    assert!(copy.visible());
                    copy.inner::<CoreEntity>()
                        .deferred_frame_sync_serial()
                        .unwrap()
                });
                player.update(dt);
                scene.inner::<CoreScene>().sync_deferred_frames();
                let sources = stock_tm06_sources(&player.active[0]);
                let mx2 = sources[2];
                let mut written_slot = None;
                if let Some(sample) = mx2.rump.samples.first().filter(|sample| sample.age == dt) {
                    written_slot = Some(sample.slot);
                }
                if let Some(before) = before_finish {
                    // Finish clears samples but the last Update still writes the slot.
                    let copy = &mx2.rump.clumps[final_slot].entity;
                    assert!(mx2.rump.samples.is_empty() && !copy.visible());
                    assert!(
                        copy.inner::<CoreEntity>()
                            .deferred_frame_sync_serial()
                            .unwrap()
                            > before
                    );
                    written_slot = Some(final_slot);
                }
                if let Some(slot) = written_slot {
                    captures.push((frame, slot));
                }
                if let Some((_, expected)) = mx2_copy_poses.iter().find(|(poll, _)| *poll == frame)
                {
                    let copy = &mx2.rump.clumps[written_slot.unwrap()].entity;
                    let matrix = *copy.transform().borrow().matrix();
                    assert_eq!(
                        [matrix[1][3].to_bits(), matrix[1][1].to_bits()],
                        *expected,
                        "{dt}: {frame}, mx2 copy pose"
                    );
                }
                if let Some((_, expected)) = mx2_poses.iter().find(|(poll, _)| *poll == frame) {
                    let actual = [
                        mx2.cur_pos.y,
                        mx2.cur_pos.z,
                        mx2.cur_scale.x,
                        mx2.cur_scale.y,
                    ];
                    assert_eq!(
                        actual.map(f32::to_bits),
                        *expected,
                        "{dt}: {frame}, mx2 pose {actual:?}"
                    );
                }
                if frame > last_start {
                    continue;
                }
                for (i, (source, copy_count)) in sources.into_iter().zip([8, 8, 4]).enumerate() {
                    let entity = source.entity.as_ref().unwrap();
                    if entity.visible() {
                        assert_eq!(deferred_atomic_counts(entity), (1, 0));
                    }
                    let mut visible_copies = 0;
                    for copy in &source.rump.clumps {
                        if copy.entity.visible() {
                            visible_copies += 1;
                            assert_eq!(deferred_atomic_counts(&copy.entity), (1, 0));
                        }
                    }
                    assert_eq!(
                        entity.visible(),
                        frame >= show_frames[i],
                        "{dt}: {frame}, source {i}"
                    );
                    assert_eq!(
                        visible_copies,
                        if frame >= rump_frames[i] {
                            copy_count
                        } else {
                            0
                        },
                        "{dt}: {frame}, Rump {i}"
                    );
                }
            }
            assert_eq!(captures, expected_captures, "delta {dt}");
        }
    }

    #[test]
    #[ignore = "requires original H_TM06.2.eft and SJ.dff; set PAL4_ASSET_ROOT"]
    fn eft_stock_h_tm06_2_seeded_sibling_poses_and_rump_writes() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use crate::openpal4::random::EftBiasRandom;
        use radiance::scene::CoreScene;

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        // Native parent-first trace with Position's separate RNG seeded to 1.
        let destinations = [
            [0x41700000, 0x42029830, 0x41f48e40],
            [0xc1a00000, 0x422831d0, 0x41f00000],
        ];
        let bits = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
        for (dt, cases) in [
            (
                0.05,
                [
                    (
                        20,
                        25,
                        40,
                        49,
                        50,
                        [0x42abaaab, 0x43948dd6, 0x40a30980],
                        -1.3422304,
                    ),
                    (
                        20,
                        25,
                        42,
                        51,
                        50,
                        [0xc3005555, 0x43aa2bb4, 0x40a00000],
                        1.3422309,
                    ),
                ],
            ),
            (
                1.0 / 60.0,
                [
                    (
                        61,
                        78,
                        122,
                        151,
                        151,
                        [0x42be8e39, 0x43a62f47, 0x3fd96201],
                        -1.3422333,
                    ),
                    (
                        63,
                        80,
                        127,
                        156,
                        153,
                        [0xc30ec71c, 0x43be0e91, 0x3fd55556],
                        1.342232,
                    ),
                ],
            ),
        ] {
            let mut loader = eft_fixture_loader(
                mini_fs::MiniFs::new(false)
                    .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
            );
            Rc::get_mut(&mut loader).unwrap().eft_bias_random = Rc::new(EftBiasRandom::seeded(1));
            let scene = CoreScene::create();
            let mut player = EftCombatPlayer::new();
            assert!(player.play_owner_managed_tagged(
                "stock",
                "H_TM06.2",
                Vec3::new_zeros(),
                Vec3::new(0.0, 0.0, 200.0),
                &scene,
                &loader,
            ));

            for poll in 1..=cases[1].3 {
                let before: [[Option<u64>; 8]; 2] = std::array::from_fn(|i| {
                    let source = stock_tm06_sources(&player.active[0])[i];
                    std::array::from_fn(|slot| {
                        source.rump.clumps[slot]
                            .entity
                            .inner::<CoreEntity>()
                            .deferred_frame_sync_serial()
                    })
                });
                player.update(dt);
                scene.inner::<CoreScene>().sync_deferred_frames();
                for (i, &(first, arrive, scale_start, scale_end, finish, first_pos, scale_basis)) in
                    cases.iter().enumerate()
                {
                    let source = stock_tm06_sources(&player.active[0])[i];
                    let context = (dt, poll, i);
                    if poll == arrive {
                        assert_eq!(bits(source.cur_pos), destinations[i], "{context:?}");
                    }
                    if poll == scale_start - 1 {
                        assert_eq!(source.cur_scale.x, 3.3, "{context:?}");
                    }
                    if poll == scale_end {
                        assert_eq!(
                            [source.cur_scale.x, source.cur_scale.z],
                            [0.0; 2],
                            "{context:?}"
                        );
                    }
                    if !(first..=finish).contains(&poll) {
                        continue;
                    }
                    let slot = 7 - (poll - first) % 8;
                    let copy = &source.rump.clumps[slot].entity;
                    let matrix = *copy.transform().borrow().matrix();
                    if poll == first {
                        assert_eq!(
                            [matrix[0][3], matrix[1][3], matrix[2][3]].map(f32::to_bits),
                            first_pos,
                            "{context:?}"
                        );
                        // Rump samples after Position but before the first Rotate write.
                        assert_eq!(matrix[1][0], 0.0, "{context:?}");
                        assert_ne!(source.cur_rot.z, 0.0, "{context:?}");
                    }
                    if poll == scale_start {
                        assert!((matrix[1][0] - scale_basis).abs() < 0.00001, "{context:?}");
                    }
                    if poll == finish {
                        assert!(
                            source.rump.samples.is_empty() && !copy.visible(),
                            "{context:?}"
                        );
                    } else {
                        let sample = &source.rump.samples[0];
                        assert_eq!((sample.slot, sample.age), (slot, dt), "{context:?}");
                    }
                    let written = source
                        .rump
                        .clumps
                        .iter()
                        .enumerate()
                        .filter_map(|(j, copy)| {
                            (copy
                                .entity
                                .inner::<CoreEntity>()
                                .deferred_frame_sync_serial()
                                > before[i][j])
                                .then_some(j)
                        });
                    assert!(
                        written.eq([slot]),
                        "{context:?}: expected write to slot {slot}"
                    );
                }
            }
        }
    }
    #[test]
    #[ignore = "requires extracted original H_TM06.2.eft; set PAL4_ASSET_ROOT"]
    fn eft_released_roots_keep_distinct_nested_clump_colors() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::scene::CoreScene;

        fn ice_clump(inst: &mut ActiveEftInstance) -> Option<&mut EftObjectRuntime> {
            for (def, obj) in inst.effect.objects.iter().zip(&mut inst.objects) {
                if def.label == "mx1" && matches!(def.kind, EftObjectKind::Clump(_)) {
                    return Some(obj);
                }
                if let Some(clump) = obj.sub_instance.as_deref_mut().and_then(ice_clump) {
                    return Some(clump);
                }
            }
            None
        }

        fn copy_serials(objects: &[EftObjectRuntime], serials: &mut Vec<u64>) {
            for obj in objects {
                serials.extend(obj.rump.clumps.iter().map(|copy| {
                    copy.entity
                        .inner::<CoreEntity>()
                        .deferred_frame_sync_serial()
                        .unwrap()
                }));
                if let Some(sub) = obj.sub_instance.as_deref() {
                    copy_serials(&sub.objects, serials);
                }
            }
        }

        let assert_drain = |inst: &ActiveEftInstance, scene: &ComRc<IScene>| {
            scene.inner::<CoreScene>().sync_deferred_frames();
            let mut sources = Vec::new();
            collect_deferred_clump_frames(&inst.objects, &mut sources);
            assert_eq!(sources.len(), 3);
            let serial = |entity: &ComRc<IEntity>| {
                entity
                    .inner::<CoreEntity>()
                    .deferred_frame_sync_serial()
                    .unwrap()
            };
            let group = serial(sources[0]);
            assert!(sources.iter().all(|model| serial(model) == group));
            let mut copies = Vec::new();
            copy_serials(&inst.objects, &mut copies);
            assert!(!copies.is_empty());
            assert!(copies.into_iter().all(|copy| copy < group));
        };

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root)),
        );
        let play = |player: &mut EftCombatPlayer, tag, scene| {
            let origin = Vec3::new_zeros();
            assert!(player.play_looping_tagged(tag, "H_TM06.2", origin, origin, scene, &loader));
        };
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let colors = [[20, 40, 80, 40], [200, 150, 100, 254]];
        for (tag, color) in ["first", "second"].into_iter().zip(colors) {
            play(&mut player, tag, &scene);
            assert_drain(player.active.last().unwrap(), &scene);
            let clump = ice_clump(player.active.last_mut().unwrap()).unwrap();
            assert!(clump.entity.is_some());
            assert_eq!(clump.cur_color, clump.base_color);
            clump.cur_color = rgba_u8_to_f32(color);
            publish_clump_color(clump, "mx1", clump.cur_color);
        }
        player.stop_tag("first");
        player.stop_tag("second");

        let next_scene = CoreScene::create();
        let mut next_player = EftCombatPlayer::new();
        for (tag, color) in ["first", "second"].into_iter().zip(colors) {
            play(&mut next_player, tag, &next_scene);
            assert_drain(next_player.active.last().unwrap(), &next_scene);
            let clump = ice_clump(next_player.active.last_mut().unwrap()).unwrap();
            assert_eq!(
                mesh_tint(clump.entity.as_ref().unwrap()),
                Some(clump.base_color.map(|c| (c * 255.0).round() as u8))
            );
            assert_eq!(clump.cur_color, rgba_u8_to_f32(color));
        }
        play(&mut next_player, "cold overlap", &next_scene);
        let clump = ice_clump(next_player.active.last_mut().unwrap()).unwrap();
        assert_eq!(clump.cur_color, clump.base_color);
    }

    #[test]
    #[ignore = "requires extracted original H_188.eft; set PAL4_ASSET_ROOT"]
    fn eft_released_thunder_reuses_cached_world_rows_without_resampling() {
        use crate::openpal4::object_blend::tests::{Factory, eft_fixture_loader_with_factory};
        use radiance::scene::CoreScene;

        fn thunder(
            inst: &mut ActiveEftInstance,
            play_nested: bool,
        ) -> Option<&mut EftObjectRuntime> {
            let bolt = inst
                .effect
                .objects
                .iter()
                .zip(&mut inst.objects)
                .find_map(|(def, obj)| {
                    if matches!(def.kind, EftObjectKind::Thunder(_)) {
                        Some(obj)
                    } else {
                        let bolt = thunder(obj.sub_instance.as_deref_mut()?, play_nested)?;
                        if play_nested {
                            obj.sub_playing = true;
                        }
                        Some(bolt)
                    }
                });
            if play_nested && bolt.is_some() {
                inst.nested_objects_pending = true;
            }
            bolt
        }

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let vfs = mini_fs::MiniFs::new(false)
            .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&root));
        let factory = std::rc::Rc::new(Factory::capturing_eft_geometry());
        let loader = eft_fixture_loader_with_factory(vfs, factory.clone());
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let origin = Vec3::new_zeros();
        assert!(player.play_looping_tagged("bolt", "H_188", origin, origin, &scene, &loader));
        let bolt = thunder(&mut player.active[0], false).unwrap();
        {
            let rendering = bolt
                .quad_entity
                .as_ref()
                .unwrap()
                .get_rendering_component()
                .unwrap();
            let material = factory
                .eft_material(&rendering.render_objects()[0])
                .unwrap();
            assert_eq!(
                material.stage_zero_addressing(),
                radiance::rendering::StageZeroAddressing::Inherited
            );
            assert_eq!(
                material.samplers(),
                &[crate::openpal4::effect_particles::EFT_TEXTURE_SAMPLER]
            );
        }
        bolt.thunder_points = vec![
            [Vec3::new(1.0, 2.0, 0.0), Vec3::new(3.0, 2.0, 0.0)],
            [Vec3::new(1.0, 4.0, 0.0), Vec3::new(3.0, 4.0, 0.0)],
        ];
        bolt.thunder_timer = 0.01;
        player.stop_tag("bolt");

        let next_scene = CoreScene::create();
        let mut next_player = EftCombatPlayer::new();
        let moved = Vec3::new(10.0, 0.0, 0.0);
        assert!(next_player.play_looping_tagged(
            "bolt",
            "H_188",
            moved,
            moved,
            &next_scene,
            &loader
        ));
        let bolt = thunder(&mut next_player.active[0], true).unwrap();
        assert_eq!(bolt.thunder_timer, 0.01);
        assert_eq!(bolt.thunder_points.len(), 2);
        assert!(!bolt.visible);
        bolt.visible = true;
        let random = loader.crt_random();
        let seed = *random.state();
        next_player.prepare_effect_draws(origin);
        assert_eq!(*random.state(), seed);
        let bolt = thunder(&mut next_player.active[0], false).unwrap();
        assert!(bolt.quad_entity.as_ref().unwrap().visible());
        assert_eq!(bolt.thunder_points[0][0].x, 1.0);
        assert_eq!(bolt.thunder_points[1][1].y, 4.0);

        for (dt, refresh) in [(0x3cb3_3332, false), (0x3cb3_3333, true)] {
            let instance = &mut next_player.active[0];
            let bolt = thunder(instance, true).unwrap();
            bolt.thunder_timer = f32::from_bits(0x3b4c_cccd);
            update_instance_objects(
                instance,
                f32::from_bits(dt),
                Vec3::EAST,
                Vec3::UP,
                None,
                None,
            );
            next_player.prepare_effect_draws(origin);
            assert_eq!(*random.state() != seed, refresh);
        }

        assert!(next_player.play_looping_tagged(
            "cold",
            "H_188",
            moved,
            moved,
            &next_scene,
            &loader
        ));
        let cold = thunder(&mut next_player.active[1], false).unwrap();
        assert_eq!(cold.thunder_timer, 0.0);
        assert!(cold.thunder_points.is_empty());
    }

    #[test]
    fn eft_clump_color_replay_captures_the_previous_task_color() {
        let mut player = color_task_player(true, false, 1.0, 0.0, 0.0, 0.0);
        let instance = &mut player.active[0];
        Rc::make_mut(&mut instance.effect).objects[0].kind =
            EftObjectKind::Clump(fileformats::pal4::eft::EftClump::default());
        instance.objects[0].base_color[3] = 254.0 / 255.0;
        instance.objects[0].cur_color = instance.objects[0].base_color;
        player.update(0.0);
        player.update(0.5);
        assert_task_color(&player, [255, 255, 255, 127]);

        restart_instance(&mut player.active[0]);
        player.update(0.0);
        assert_task_color(&player, [255, 255, 255, 127]);
        player.update(0.5);
        assert_task_color(&player, [255, 255, 255, 64]);
    }

    #[test]
    fn eft_clump_color_limits_alpha_before_later_tasks_capture_it() {
        use fileformats::pal4::eft::EftClump;

        for total in [false, true] {
            let mut player = color_task_player(false, false, 1.0, 0.0, 0.0, 0.0);
            let instance = &mut player.active[0];
            let effect = Rc::make_mut(&mut instance.effect);
            effect.objects[0].kind = EftObjectKind::Clump(EftClump::default());
            effect.tasks[0].kind = EftTaskKind::ChangeColor {
                end_rgba: [255, 0, 255, 255],
                alpha_only: false,
                total,
                rollback: false,
                time_bias: 0.0,
                interval: 0.0,
                interval2: 0.0,
            };
            let mut next = effect.tasks[0].clone();
            next.wait_time = 0.5;
            next.kind = EftTaskKind::ChangeColor {
                end_rgba: [0; 4],
                alpha_only: true,
                total: !total,
                rollback: false,
                time_bias: 0.0,
                interval: 0.0,
                interval2: 0.0,
            };
            effect.tasks.push(next);
            instance.task_clocks.resize(2, EftTaskClock::default());
            instance.objects[0].cur_color[3] = 254.0 / 255.0;
            instance.objects[0].base_color = instance.objects[0].cur_color;
            player.update(0.0);
            player.update(0.5);
            assert_task_color(&player, [255, 128, 255, 254]);
            player.update(0.5);
            assert_task_color(&player, [255, 128, 255, 127]);
            player.update(0.5);
            assert_task_color(&player, [255, 128, 255, 0]);
            player.update(0.5);
            assert_task_color(&player, [255, 128, 255, 0]);
        }
    }

    #[test]
    fn real_pick_eft_decodes_nested_strip_sub_effect() {
        let home = std::env::var("HOME").unwrap_or_default();
        let path =
            std::path::PathBuf::from(home).join("data/PAL4/gamedata/effect/Effect/script/pick.eft");
        if !path.exists() {
            return;
        }
        let bytes = std::fs::read(&path).expect("read pick.eft");
        let effect = fileformats::pal4::eft::EftFile::read(&bytes)
            .expect("decode pick.eft")
            .decode();
        assert_eq!(effect.objects.len(), 1);
        let EftObjectKind::SubEffect(sub) = &effect.objects[0].kind else {
            panic!("expected SubEffect in pick.eft");
        };
        let nested = sub
            .effect
            .as_ref()
            .expect("pick.eft SubEffect must carry nested Effect");
        let strip_count = nested
            .objects
            .iter()
            .filter(|o| matches!(o.kind, EftObjectKind::Strip(_)))
            .count();
        assert_eq!(
            strip_count, 3,
            "pick.eft/pick_1 should contain 3 StripObjects"
        );
    }
}
