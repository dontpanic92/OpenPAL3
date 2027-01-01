//! PAL4 `GobObjectType::OBSTACLE` (type 10) hazard runtime.
//!
//! Native `GameObjectObstacle` (inherits `GameObjectMachine`) combines:
//! - Optional mesh visibility (`PAL4_GameObject-obstacle_selfvisible`, default 1)
//! - A GOM task program (`Task 16` StartPose, `Task 19` Wait, `Task 0` Move,
//!   `Task 17` TouchOther, `Task 22` MoveAndSelfRot, `Task 6` Rollback)
//! - Optional periodic projectile launching (`launch_name`, `launch_tMin/tMax`, `launchEff`)
//! - Proximity player physics (`suction` pull, `thrust` push with `0.75` per-frame decay,
//!   optional `applyDirect` forward push)
//! - Proximity leader effects (`effType`: 1 = instant % max HP damage, 2 = DoT,
//!   3 = temporary slow; damage always clamps leader HP to `>= 1`).

use std::cell::RefCell;

use crate::compat::rw::deferred::RwDeferredEntityExt;
use crosscom::ComRc;
use fileformats::pal4::gob::{
    GobCommonProperties, GobEntry, GobFixedProperty, GobGomTaskProperty as Task,
    GobMachineProperty as Machine, GobObjectType, GobObstacleProperty as Obstacle, GobProperty,
};
use radiance::{
    comdef::{IEntity, IScene},
    math::{Mat44, Transform, Vec3},
    scene::IEntityExt,
};

use super::{
    asset_loader::AssetLoader,
    combat::eft_player::EftCombatPlayer,
    mechanisms::{MotionTaskClock, TaskPhase, apply_task_start_pose},
    random::Pal4CrtRandom,
};

const THRUST_DECAY_PER_SCAN: f32 = 0.75;
const SUCTION_STOP_RATIO: f32 = 0.8;

#[derive(Clone, Debug)]
pub(crate) enum ObstacleTask {
    StartPose {
        pos: Vec3,
        rot_deg: Vec3,
    },
    Wait {
        min_sec: f32,
        max_sec: f32,
    },
    Move {
        target: Vec3,
        duration: f32,
        lava_effect: bool,
    },
    TouchOther {
        target: String,
    },
    MoveAndSelfRot {
        target: Vec3,
        speed_deg: Vec3,
        direct: bool,
        direct_dist: f32,
        duration: f32,
        effect: Option<(String, i32)>,
    },
    Rollback,
}

const LAVA_MOVE_EFFECT: &str = "H_187";

#[derive(Default)]
struct LavaMoveEffects {
    attached: Vec<usize>,
    retained_return: Vec<usize>,
    pending: Vec<(usize, LavaMoveEffectEvent)>,
}

enum LavaMoveEffectEvent {
    Attach(Mat44),
    Release(Mat44),
}

impl LavaMoveEffects {
    fn attach(&mut self, task: usize, entity: &ComRc<IEntity>) {
        self.attached.push(task);
        self.pending.push((
            task,
            LavaMoveEffectEvent::Attach(*entity.transform().borrow().matrix()),
        ));
    }

    fn release_group(&mut self, entity: &ComRc<IEntity>) {
        Self::release(&mut self.pending, &mut self.attached, entity);
    }

    fn release_return(&mut self, entity: &ComRc<IEntity>) {
        Self::release(&mut self.pending, &mut self.retained_return, entity);
    }

    fn release_all(&mut self, entity: &ComRc<IEntity>) {
        self.release_group(entity);
        self.release_return(entity);
    }

    fn release(
        pending: &mut Vec<(usize, LavaMoveEffectEvent)>,
        group: &mut Vec<usize>,
        entity: &ComRc<IEntity>,
    ) {
        if !group.is_empty() {
            let frame = *entity.transform().borrow().matrix();
            pending.extend(
                group
                    .drain(..)
                    .map(|task| (task, LavaMoveEffectEvent::Release(frame))),
            );
        }
    }

    fn tag(entity: &ComRc<IEntity>, task: usize) -> String {
        format!("obstacle-move:{}:{task}", entity.name())
    }

    fn sync(
        &mut self,
        entity: &ComRc<IEntity>,
        effects: &mut EftCombatPlayer,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) {
        for (task, event) in self.pending.drain(..) {
            let tag = Self::tag(entity, task);
            match event {
                LavaMoveEffectEvent::Attach(frame) => {
                    if !effects.play_field_obstacle_effect(
                        &tag,
                        LAVA_MOVE_EFFECT,
                        &Transform::from_matrix(frame),
                        true,
                        scene,
                        loader,
                    ) {
                        log::warn!(
                            "PAL4 obstacle '{}' could not load {LAVA_MOVE_EFFECT}",
                            entity.name()
                        );
                    }
                }
                LavaMoveEffectEvent::Release(frame) => {
                    effects.update_field_obstacle_effect(&tag, &Transform::from_matrix(frame));
                    effects.drain_tag(&tag);
                }
            }
        }
        let transform = entity.transform();
        let frame = transform.borrow();
        for &task in self.attached.iter().chain(&self.retained_return) {
            effects.update_field_obstacle_effect(&Self::tag(entity, task), &frame);
        }
    }
}

#[derive(Clone, Copy)]
enum CompoundGroup {
    Outbound,
    Return,
    Settled,
}

#[derive(Clone, Copy)]
enum LavaStep {
    Outbound(usize),
    Return(usize),
    Cleanup,
}

struct LavaScan {
    group: CompoundGroup,
    rollback_group_relative: bool,
    tasks: Vec<(LavaStep, MotionTaskClock)>,
}

impl LavaScan {
    fn new(task_count: usize, rollback_group_relative: bool) -> Self {
        Self {
            group: CompoundGroup::Outbound,
            rollback_group_relative,
            tasks: (0..task_count)
                .map(|index| (LavaStep::Outbound(index), MotionTaskClock::new()))
                .collect(),
        }
    }

    fn start_return(&mut self, tasks: &[ObstacleTask]) {
        self.tasks.clear();
        self.tasks
            .extend(tasks.iter().enumerate().rev().filter_map(|(index, task)| {
                (!matches!(
                    task,
                    ObstacleTask::TouchOther { .. } | ObstacleTask::Rollback
                ))
                .then(|| (LavaStep::Return(index), MotionTaskClock::new()))
            }));
        self.tasks.push((LavaStep::Cleanup, MotionTaskClock::new()));
        self.group = CompoundGroup::Return;
    }
}

#[derive(Clone, Copy)]
enum ProjectileScan {
    Waiting,
    Running,
    Finished,
    Settled,
}

#[derive(Clone, Copy)]
struct CompoundScan {
    group: CompoundGroup,
    // Outbound: reset, move, rollback barrier. Return: move, reset, cleanup.
    tasks: [MotionTaskClock; 3],
}

impl CompoundScan {
    fn new() -> Self {
        Self {
            group: CompoundGroup::Outbound,
            tasks: [MotionTaskClock::new(); 3],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ObstacleEffectSpec {
    pub(crate) eff_type: i32,
    pub(crate) eff_time: f32,
    pub(crate) eff_duration: f32,
    pub(crate) eff_hurt: f32,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ObstaclePlayerImpact {
    pub(crate) submissions: [Option<Vec3>; 2],
    pub(crate) triggered_effect: Option<ObstacleEffectSpec>,
}

/// Active obstacle DoT tracked on the party leader.
#[derive(Clone, Debug, Default)]
pub(crate) struct ObstacleDamageState {
    dot: Option<ObstacleDot>,
    stun_remaining: f32,
}

#[derive(Clone, Debug)]
struct ObstacleDot {
    duration: f32,
    interval: f32,
    elapsed: f32,
    since_tick: f32,
    hurt_pct: f32,
}

impl ObstacleDamageState {
    /// Applies a newly triggered obstacle effect and returns the displayed damage.
    pub(crate) fn trigger(&mut self, spec: ObstacleEffectSpec, hp: &mut i32, max_hp: i32) -> i32 {
        match spec.eff_type {
            1 => apply_obstacle_damage(hp, max_hp, spec.eff_hurt),
            2 => {
                if self.dot.is_some() {
                    return 0;
                }
                self.dot = Some(ObstacleDot {
                    duration: spec.eff_time,
                    interval: spec.eff_duration,
                    hurt_pct: spec.eff_hurt,
                    elapsed: 0.0,
                    since_tick: 0.0,
                });
                apply_obstacle_damage(hp, max_hp, spec.eff_hurt)
            }
            3 => {
                self.stun_remaining = self.stun_remaining.max(spec.eff_time.max(0.0));
                0
            }
            _ => 0,
        }
    }

    /// Advances active DoT and returns the displayed damage for this tick.
    pub(crate) fn advance(&mut self, delta_sec: f32, hp: &mut i32, max_hp: i32) -> i32 {
        if !delta_sec.is_finite() || delta_sec < 0.0 {
            return 0;
        }
        if self.stun_remaining > 0.0 {
            self.stun_remaining = (self.stun_remaining - delta_sec).max(0.0);
        }
        let Some(dot) = &mut self.dot else {
            return 0;
        };
        let elapsed = f64::from(dot.elapsed) + f64::from(delta_sec);
        if elapsed >= f64::from(dot.duration) {
            self.dot = None;
            return 0;
        }
        let since_tick = f64::from(dot.since_tick) + f64::from(delta_sec);
        dot.elapsed = elapsed as f32;
        if since_tick >= f64::from(dot.interval) {
            dot.since_tick = 0.0;
            apply_obstacle_damage(hp, max_hp, dot.hurt_pct)
        } else {
            dot.since_tick = since_tick as f32;
            0
        }
    }

    #[allow(dead_code)]
    pub(crate) fn is_stunned(&self) -> bool {
        self.stun_remaining > 0.0
    }

    #[cfg(all(test, target_os = "windows"))]
    pub(super) fn dot_active(&self) -> bool {
        self.dot.is_some()
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Native obstacle damage formula (`0x426500`):
/// removes `max(1, (int)(max_hp * 0.01 * hurt_pct))` HP and clamps leader HP to `>= 1`.
pub(crate) fn apply_obstacle_damage(hp: &mut i32, max_hp: i32, hurt_pct: f32) -> i32 {
    if *hp <= 1 {
        return 0;
    }
    // FILD loads max HP exactly; RenderWare's x87 mode rounds each multiply to 24 bits.
    let percent_base = (f64::from(max_hp) * f64::from(0.01_f32)) as f32;
    let product = f64::from(percent_base * hurt_pct);
    // Retail reads the low 32 bits of the truncating x87 i64 conversion.
    let raw = if product.abs() < (i64::MAX as f64) {
        (product as i64) as i32
    } else {
        0
    };
    let dmg = raw.max(1);
    *hp = (*hp - dmg).max(1);
    dmg
}

pub(super) struct ObstacleDamageLabel {
    pub(super) damage: i32,
    pub(super) anchor: [f32; 2],
    pub(super) rise: f32,
    elapsed: f32,
    pulse: super::combat::presentation::NumberPulse,
}

impl ObstacleDamageLabel {
    pub(super) fn new(damage: i32, anchor: [f32; 2]) -> Self {
        Self {
            damage,
            anchor,
            rise: 0.,
            elapsed: 0.,
            pulse: Default::default(),
        }
    }

    pub(super) fn scale(&self) -> f32 {
        self.pulse.scale
    }

    pub(super) fn advance(&mut self, dt: f32) -> bool {
        self.elapsed += dt;
        if self.elapsed >= 0.5 {
            return false;
        }
        self.rise = dt.mul_add(80., self.rise);
        self.pulse.advance(dt);
        true
    }
}

#[derive(Debug)]
pub(crate) enum ObstacleLaunch {
    Effect(String),
    Projectile(String, Vec3),
}

pub(crate) struct ObjectObstacle {
    pub(crate) self_visible: bool,
    pub(crate) suction: f32,
    pub(crate) thrust: f32,
    pub(crate) apply_direct: bool,
    pub(crate) effect: ObstacleEffectSpec,
    pub(crate) launch_name: String,
    pub(crate) launch_t_min: f32,
    pub(crate) launch_t_max: f32,
    pub(crate) launch_eff: String,
    pub(crate) touch_radius: f32,
    pub(super) model_radius: f32,
    pub(crate) repeat: bool,
    pub(crate) auto_touch: bool,
    pub(crate) tasks: Vec<ObstacleTask>,
    task_program_supported: bool,
    taskless_touch: bool,

    // Runtime state
    research_count: i32,
    research_remaining: i32,
    start_pending: bool,
    running: bool,
    sampled_waits: Vec<f32>,
    task_index: usize,
    task_elapsed: f32,
    task_duration: f32,
    task_start_pos: Vec3,
    task_forward: Vec3,
    rolling_back: bool,
    rollback_index: usize,
    rollback_start_pos: Vec3,
    rollback_target_pos: Vec3,
    rollback_speed_deg: Vec3,
    rollback_duration: f32,
    rollback_elapsed: f32,
    saved_starts: Vec<Vec3>,
    launch_countdown: Option<f32>,
    motion_effect: Option<(String, i32)>,
    effect_distance_clip: bool,
    motion_effect_changed: bool,
    lava_move_effects: LavaMoveEffects,
    projectile_scan: Option<ProjectileScan>,
    compound_scan: Option<CompoundScan>,
    lava_scan: Option<LavaScan>,
    thrust_latched: bool,
    active_thrust: f32,
    thrust_basis: Vec3,
}

impl ObjectObstacle {
    pub(crate) fn from_entry(entry: &GobEntry, kind: u32) -> Option<RefCell<Self>> {
        if kind != GobObjectType::OBSTACLE {
            return None;
        }
        let param_i32 = |name, default| {
            entry
                .get_parameter(name)
                .or_else(|| entry.get_property(name))
                .and_then(GobProperty::value_i32)
                .unwrap_or(default)
        };
        let float_property = |name| {
            entry
                .get_parameter(name)
                .or_else(|| entry.get_property(name))
                .and_then(GobProperty::value_f32)
        };
        let param_f32 = |name, default| {
            float_property(name)
                .filter(|v| v.is_finite())
                .unwrap_or(default)
        };
        let param_str = |name| {
            entry
                .get_parameter(name)
                .and_then(GobProperty::value_string)
                .unwrap_or("")
                .to_owned()
        };

        let self_visible = entry.obstacle_self_visible();
        let suction = param_f32(Obstacle::SUCTION, 0.0).max(0.0);
        let thrust = param_f32(Obstacle::THRUST, 0.0).max(0.0);
        let apply_direct = param_i32(Obstacle::APPLY_DIRECT, 0) != 0;
        let eff_type = param_i32(Obstacle::EFF_TYPE, 0);
        let eff_time = float_property(Obstacle::EFF_TIME).unwrap_or(0.0);
        let eff_duration = float_property(Obstacle::EFF_DURATION).unwrap_or(0.0);
        let eff_hurt = float_property(Obstacle::EFF_HURT).unwrap_or(0.0);
        let launch_name = param_str(Obstacle::LAUNCH_NAME);
        let launch_t_min = param_f32(Obstacle::LAUNCH_TMIN, 0.0);
        let launch_t_max = param_f32(Obstacle::LAUNCH_TMAX, 1.0);
        let launch_eff = param_str(Obstacle::LAUNCH_EFF);
        let repeat = param_i32(Machine::REPEAT, 0) != 0;
        let auto_touch = param_i32(Machine::AUTO_TOUCH, 0) != 0;

        let mut tasks = Vec::new();
        let mut zero_delay_mode_one = true;
        let mut lava_timing_supported = true;
        let mut lava_rollback_group_relative = false;
        let mut task_program_supported = true;
        for property in &entry.parameters {
            let GobProperty::GobPropertyObjectArray(array) = property else {
                continue;
            };
            if !property.name().starts_with(Machine::TASK_LIST_PREFIX) {
                continue;
            }
            for task in &array.0 {
                let opcode = task
                    .get_property(Task::TYPE)
                    .and_then(GobProperty::value_i32)?;
                let tf = |name, default| {
                    task.get_property(name)
                        .and_then(GobProperty::value_f32)
                        .filter(|v| v.is_finite())
                        .unwrap_or(default)
                };
                let ti = |name, default| {
                    task.get_property(name)
                        .and_then(GobProperty::value_i32)
                        .unwrap_or(default)
                };
                let wait_mode = ti(Task::WAIT_MODE, 0);
                let zero_delay = task
                    .get_property(Task::WAIT_TIME)
                    .and_then(GobProperty::value_f32)
                    == Some(0.0);
                zero_delay_mode_one &= wait_mode == 1 && zero_delay;
                let lava_mode_two = opcode == 6 && wait_mode == 2;
                lava_rollback_group_relative |= lava_mode_two;
                lava_timing_supported &= zero_delay
                    && (wait_mode == 1 || lava_mode_two)
                    && (opcode != 17 || ti(Task::TOUCH_OTHER_WAIT, -1) == 0);
                match opcode {
                    16 => tasks.push(ObstacleTask::StartPose {
                        pos: Vec3::new(
                            tf(Task::START_POS_X, entry.position[0]),
                            tf(Task::START_POS_Y, entry.position[1]),
                            tf(Task::START_POS_Z, entry.position[2]),
                        ),
                        rot_deg: Vec3::new(
                            tf(Task::START_ROT_X, entry.rotation[0]),
                            tf(Task::START_ROT_Y, entry.rotation[1]),
                            tf(Task::START_ROT_Z, entry.rotation[2]),
                        ),
                    }),
                    19 => {
                        let min_sec = tf(Task::TIME_WAIT_MINVAL, 0.0);
                        let max_sec = tf(Task::TIME_WAIT_MAXVAL, 1.0);
                        tasks.push(ObstacleTask::Wait { min_sec, max_sec });
                    }
                    0 => {
                        let move_sound_empty = task
                            .get_property(Task::MOVE_SOUND_NAME)
                            .is_none_or(|property| property.value_string() == Some(""));
                        let move_effect_empty = task
                            .get_property(Task::MOVE_EFFECT_NAME)
                            .is_none_or(|property| property.value_string() == Some(""));
                        task_program_supported &= move_sound_empty && move_effect_empty;
                        lava_timing_supported &= move_sound_empty;
                        let duration = tf(Task::EXPT_TIME, 0.0).max(0.0);
                        tasks.push(ObstacleTask::Move {
                            lava_effect: task
                                .get_property(Task::MOVE_EFFECT_NAME)
                                .and_then(GobProperty::value_string)
                                == Some(LAVA_MOVE_EFFECT)
                                && task
                                    .get_property(Task::MOVE_EFFECT_TIME)
                                    .and_then(GobProperty::value_i32)
                                    == Some(-1),
                            target: Vec3::new(
                                tf(Task::MOVE_TARGET_X, entry.position[0]),
                                tf(Task::MOVE_TARGET_Y, entry.position[1]),
                                tf(Task::MOVE_TARGET_Z, entry.position[2]),
                            ),
                            duration,
                        });
                    }
                    17 => {
                        let target = task
                            .get_property(Task::TOUCH_OTHER_NAME)
                            .and_then(GobProperty::value_string)
                            .unwrap_or("")
                            .to_owned();
                        if !target.is_empty() {
                            tasks.push(ObstacleTask::TouchOther { target });
                        }
                    }
                    22 => {
                        let duration = tf(Task::EXPT_TIME, 0.0).max(0.0);
                        let effect = task
                            .get_property(Task::MOVE_SELF_ROT_EFFECT_NAME)
                            .and_then(GobProperty::value_string)
                            .filter(|name| !name.is_empty())
                            .map(|name| (name.to_owned(), ti(Task::MOVE_SELF_ROT_EFFECT_TIME, 0)));
                        tasks.push(ObstacleTask::MoveAndSelfRot {
                            target: Vec3::new(
                                tf(Task::MOVE_SELF_ROT_TARGET_X, entry.position[0]),
                                tf(Task::MOVE_SELF_ROT_TARGET_Y, entry.position[1]),
                                tf(Task::MOVE_SELF_ROT_TARGET_Z, entry.position[2]),
                            ),
                            speed_deg: Vec3::new(
                                tf(Task::MOVE_SELF_ROT_SPEED_X, 0.0),
                                tf(Task::MOVE_SELF_ROT_SPEED_Y, 0.0),
                                tf(Task::MOVE_SELF_ROT_SPEED_Z, 0.0),
                            ),
                            direct: ti(Task::MOVE_SELF_ROT_DIRECT, 0) != 0,
                            direct_dist: tf(Task::MOVE_SELF_ROT_DIRECT_DIST, 0.0),
                            duration,
                            effect,
                        });
                    }
                    6 => tasks.push(ObstacleTask::Rollback),
                    _ => return None,
                }
            }
        }

        let research_count = entry
            .get_common_property(GobCommonProperties::ResearchNum)
            .and_then(|property| {
                property
                    .value_i32()
                    .or_else(|| property.value_f32().map(|value| value as i32))
            })
            .unwrap_or(1);

        let projectile_scan = (zero_delay_mode_one
            && matches!(tasks.as_slice(), [ObstacleTask::MoveAndSelfRot { .. }]))
        .then_some(ProjectileScan::Waiting);
        let compound_scan = (zero_delay_mode_one
            && matches!(
                tasks.as_slice(),
                [
                    ObstacleTask::StartPose { .. },
                    ObstacleTask::MoveAndSelfRot { .. },
                    ObstacleTask::Rollback
                ]
            ))
        .then(CompoundScan::new);
        use ObstacleTask::{Move, Rollback, StartPose, TouchOther, Wait};
        let is_lava_move = |task: &ObstacleTask| matches!(task, Move { lava_effect: true, duration, .. } if *duration > 0.0);
        let lava_shape = match tasks.as_slice() {
            [StartPose { .. }, rise, fall]
            | [
                StartPose { .. },
                Wait { .. },
                rise,
                fall,
                Wait { .. },
                Rollback,
            ]
            | [
                StartPose { .. },
                Wait { .. },
                rise,
                TouchOther { .. },
                fall,
                Wait { .. },
                Rollback,
            ] => is_lava_move(rise) && is_lava_move(fall),
            _ => false,
        };
        let lava_scan = (lava_timing_supported && lava_shape)
            .then(|| LavaScan::new(tasks.len(), lava_rollback_group_relative));
        if lava_scan.is_some() {
            task_program_supported = true;
        }
        let taskless_touch = entry.parameters.iter().all(|property| {
            let name = property.name();
            if name == Machine::CONDITION {
                matches!(property, GobProperty::GobPropertyObjectArray(array)
                    if array.0.iter().all(|condition| condition.properties.is_empty()))
            } else if name.starts_with(Machine::TASK_LIST_PREFIX) {
                matches!(property, GobProperty::GobPropertyObjectArray(array) if array.0.is_empty())
            } else {
                true
            }
        });

        Some(RefCell::new(Self {
            self_visible,
            suction,
            thrust,
            apply_direct,
            effect: ObstacleEffectSpec {
                eff_type,
                eff_time,
                eff_duration,
                eff_hurt,
            },
            launch_name,
            launch_t_min,
            launch_t_max,
            launch_eff,
            touch_radius: entry.trigger_distance,
            model_radius: 0.0,
            repeat,
            auto_touch,
            tasks,
            task_program_supported,
            taskless_touch,
            research_count,
            research_remaining: research_count,
            start_pending: auto_touch && task_program_supported,
            running: false,
            sampled_waits: Vec::new(),
            task_index: 0,
            task_elapsed: 0.0,
            task_duration: 0.0,
            task_start_pos: Vec3::new(entry.position[0], entry.position[1], entry.position[2]),
            task_forward: Vec3::new(0.0, 0.0, 1.0),
            rolling_back: false,
            rollback_index: 0,
            rollback_start_pos: Vec3::new(0.0, 0.0, 0.0),
            rollback_target_pos: Vec3::new(0.0, 0.0, 0.0),
            rollback_speed_deg: Vec3::new(0.0, 0.0, 0.0),
            rollback_duration: 0.0,
            rollback_elapsed: 0.0,
            saved_starts: Vec::new(),
            launch_countdown: None,
            motion_effect: None,
            effect_distance_clip: entry
                .get_property(GobFixedProperty::CLIP)
                .and_then(GobProperty::value_i32)
                .unwrap_or(1)
                != 0,
            motion_effect_changed: false,
            lava_move_effects: LavaMoveEffects::default(),
            projectile_scan,
            compound_scan,
            lava_scan,
            thrust_latched: false,
            active_thrust: 0.0,
            thrust_basis: Vec3::new(0.0, 0.0, 0.0),
        }))
    }

    pub(crate) fn sample_launch_interval(&mut self, random: &Pal4CrtRandom) {
        self.launch_countdown =
            Some(random.tick_seeded_range(self.launch_t_min, self.launch_t_max));
    }

    pub(crate) fn running(&self) -> bool {
        self.running
    }

    pub(super) fn linked_task_program_supported(&self) -> bool {
        self.task_program_supported
    }

    pub(super) fn supports_taskless_touch(&self) -> bool {
        self.taskless_touch
    }

    pub(super) fn has_remaining_research(&self) -> bool {
        self.research_remaining != 0
    }

    pub(super) fn settle_taskless_touch(&mut self) -> bool {
        debug_assert!(self.taskless_touch && !self.running && self.has_remaining_research());
        if self.research_remaining < 0 {
            return false;
        }
        // The empty machine spends a use before the obstacle's immediate settlement.
        self.research_remaining = (self.research_remaining - 2).max(0);
        self.research_remaining == 0
    }

    pub(super) fn lava_link_targets(&self) -> impl Iterator<Item = &str> {
        self.tasks.iter().filter_map(|task| match task {
            ObstacleTask::TouchOther { target } if self.lava_scan.is_some() => {
                Some(target.as_str())
            }
            _ => None,
        })
    }

    pub(crate) fn start(&mut self, entity: &ComRc<IEntity>, random: &Pal4CrtRandom) -> bool {
        if !self.task_program_supported {
            return false;
        }
        self.start_program(entity, random)
    }

    fn start_program(&mut self, entity: &ComRc<IEntity>, random: &Pal4CrtRandom) -> bool {
        if self.running || self.research_remaining == 0 || self.tasks.is_empty() {
            return false;
        }
        if self.research_remaining > 0 {
            self.research_remaining -= 1;
        }
        self.sample_program_waits(random);
        self.start_pending = false;
        self.running = true;
        self.rolling_back = false;
        self.task_index = 0;
        self.saved_starts.clear();
        if let Some(scan) = &mut self.projectile_scan {
            *scan = ProjectileScan::Waiting;
        } else if let Some(scan) = &mut self.compound_scan {
            *scan = CompoundScan::new();
        } else if let Some(scan) = &mut self.lava_scan {
            *scan = LavaScan::new(self.tasks.len(), scan.rollback_group_relative);
        } else {
            self.begin_current_task(entity);
        }
        true
    }

    fn sample_program_waits(&mut self, random: &Pal4CrtRandom) {
        self.sampled_waits.clear();
        self.sampled_waits
            .extend(self.tasks.iter().map(|task| match task {
                ObstacleTask::Wait { min_sec, max_sec } => {
                    random.tick_seeded_range(*min_sec, *max_sec)
                }
                _ => 0.0,
            }));
    }

    pub(crate) fn cancel(&mut self, entity: &ComRc<IEntity>) {
        self.set_motion_effect(None);
        self.lava_move_effects.release_all(entity);
        self.start_pending = false;
        self.running = false;
        self.rolling_back = false;
        self.thrust_latched = false;
        self.active_thrust = 0.0;
    }

    pub(crate) fn set_active(&mut self, entity: &ComRc<IEntity>, active: bool) {
        self.cancel(entity);
        self.start_pending = active && self.auto_touch && self.task_program_supported;
    }

    pub(crate) fn relaunch(&mut self, entity: &ComRc<IEntity>, random: &Pal4CrtRandom) {
        // The launcher calls the projectile's ReadProperties before activation and touch.
        self.sample_launch_interval(random);
        self.research_remaining = self.research_count;
        self.cancel(entity);
        self.start(entity, random);
    }

    fn begin_current_task(&mut self, entity: &ComRc<IEntity>) {
        self.task_elapsed = 0.0;
        let Some(task) = self.tasks.get(self.task_index).cloned() else {
            self.finish_group(entity);
            return;
        };
        let pos = entity.transform().borrow().position();
        self.task_start_pos = pos;
        self.task_forward = entity_forward(entity);
        if self.saved_starts.len() <= self.task_index {
            self.saved_starts.resize(self.task_index + 1, pos);
        }
        self.saved_starts[self.task_index] = pos;
        if !matches!(task, ObstacleTask::Rollback) {
            let effect = match &task {
                ObstacleTask::MoveAndSelfRot { effect, .. } => effect.clone(),
                _ => None,
            };
            self.set_motion_effect(effect);
        }
        match task {
            ObstacleTask::StartPose { pos, rot_deg } => {
                apply_pose(entity, pos, rot_deg);
                self.task_duration = 0.0;
            }
            ObstacleTask::Wait { .. } => {
                self.task_duration = self.sampled_waits[self.task_index];
            }
            ObstacleTask::Move {
                duration,
                lava_effect,
                ..
            } => {
                self.task_duration = duration;
                if lava_effect {
                    self.lava_move_effects.attach(self.task_index, entity);
                }
            }
            ObstacleTask::MoveAndSelfRot { duration, .. } => {
                self.task_duration = duration;
            }
            ObstacleTask::TouchOther { .. } => {
                self.task_duration = 0.0;
            }
            ObstacleTask::Rollback => {
                self.lava_move_effects.release_group(entity);
                self.rolling_back = true;
                self.rollback_index = self.task_index;
                self.begin_next_rollback_step(entity);
            }
        }
    }

    fn begin_next_rollback_step(&mut self, entity: &ComRc<IEntity>) {
        while self.rollback_index > 0 {
            self.rollback_index -= 1;
            let idx = self.rollback_index;
            let saved = self
                .saved_starts
                .get(idx)
                .copied()
                .unwrap_or(self.task_start_pos);
            match &self.tasks[idx] {
                ObstacleTask::Move {
                    duration,
                    lava_effect,
                    ..
                } => {
                    self.rollback_start_pos = entity.transform().borrow().position();
                    self.rollback_target_pos = saved;
                    self.rollback_speed_deg = Vec3::new(0.0, 0.0, 0.0);
                    self.rollback_duration = *duration;
                    self.rollback_elapsed = 0.0;
                    if *lava_effect {
                        self.lava_move_effects.attach(idx, entity);
                    }
                    self.set_motion_effect(None);
                    return;
                }
                ObstacleTask::MoveAndSelfRot {
                    speed_deg,
                    duration,
                    effect,
                    ..
                } => {
                    self.rollback_start_pos = entity.transform().borrow().position();
                    self.rollback_target_pos = saved;
                    self.rollback_speed_deg = Vec3::new(-speed_deg.x, -speed_deg.y, -speed_deg.z);
                    self.rollback_duration = *duration;
                    self.rollback_elapsed = 0.0;
                    self.set_motion_effect(effect.clone());
                    return;
                }
                ObstacleTask::StartPose { pos, rot_deg } => {
                    apply_pose(entity, *pos, *rot_deg);
                }
                ObstacleTask::Wait { .. } => {
                    self.rollback_duration = self.sampled_waits[idx];
                    self.rollback_elapsed = 0.0;
                    self.set_motion_effect(None);
                    return;
                }
                ObstacleTask::TouchOther { .. } | ObstacleTask::Rollback => {}
            }
        }
        self.rolling_back = false;
        self.finish_group(entity);
    }

    pub(super) fn advance_launch(
        &mut self,
        entity: &ComRc<IEntity>,
        delta_sec: f32,
        effect_active: bool,
    ) -> Option<ObstacleLaunch> {
        let countdown = self.launch_countdown.as_mut()?;
        if self.launch_name.is_empty() || effect_active {
            return None;
        }
        if *countdown > 0.0 {
            *countdown -= delta_sec;
            if *countdown > 0.0 {
                return None;
            }
            if !self.launch_eff.is_empty() {
                *countdown = 0.0;
                return Some(ObstacleLaunch::Effect(self.launch_eff.clone()));
            }
        } else if self.launch_eff.is_empty() {
            return None;
        }
        if self.launch_eff.is_empty() {
            self.launch_countdown = None;
        }
        Some(ObstacleLaunch::Projectile(
            self.launch_name.clone(),
            entity.transform().borrow().position(),
        ))
    }

    pub(crate) fn advance_tasks(
        &mut self,
        entity: &ComRc<IEntity>,
        delta_sec: f32,
        random: &Pal4CrtRandom,
    ) -> Vec<String> {
        let mut linked_touches = Vec::new();
        if !self.should_scan_tasks(delta_sec) {
            return linked_touches;
        }

        if !self.running {
            if self.start_pending {
                self.start_pending = false;
                self.start(entity, random);
            }
            return linked_touches;
        }

        if let Some(scan) = self.compound_scan {
            self.advance_compound(scan, entity, delta_sec);
            return linked_touches;
        }

        if let Some(mut scan) = self.lava_scan.take() {
            if matches!(scan.group, CompoundGroup::Settled) {
                self.lava_scan = Some(scan);
                self.settle_scanned_group(entity, random);
            } else {
                self.advance_lava(&mut scan, entity, delta_sec, random, &mut linked_touches);
                self.lava_scan = Some(scan);
            }
            return linked_touches;
        }

        match self.projectile_scan {
            Some(ProjectileScan::Waiting) => {
                self.projectile_scan = Some(ProjectileScan::Running);
                self.begin_current_task(entity);
                return linked_touches;
            }
            Some(ProjectileScan::Finished) => {
                self.projectile_scan = Some(ProjectileScan::Settled);
                return linked_touches;
            }
            Some(ProjectileScan::Settled) => {
                self.settle_scanned_group(entity, random);
                return linked_touches;
            }
            Some(ProjectileScan::Running) | None => {}
        }

        if self.rolling_back {
            self.advance_rollback(entity, delta_sec);
            return linked_touches;
        }

        let mut remaining = delta_sec;
        // Guard against zero-duration infinite loops.
        for _ in 0..=self.tasks.len() {
            if !self.running || self.rolling_back {
                break;
            }
            let Some(task) = self.tasks.get(self.task_index).cloned() else {
                self.finish_group(entity);
                break;
            };
            match task {
                ObstacleTask::StartPose { .. } => {
                    self.advance_to_next_task(entity);
                }
                ObstacleTask::TouchOther { target } => {
                    linked_touches.push(target);
                    self.advance_to_next_task(entity);
                }
                ObstacleTask::Wait { .. } => {
                    let elapsed = f64::from(self.task_elapsed) + f64::from(remaining);
                    if elapsed <= f64::from(self.task_duration) {
                        self.task_elapsed = elapsed as f32;
                        break;
                    }
                    remaining -= (self.task_duration - self.task_elapsed).max(0.0);
                    self.advance_to_next_task(entity);
                }
                ObstacleTask::Move { target, .. } => {
                    let left = (self.task_duration - self.task_elapsed).max(0.0);
                    let used = remaining.min(left);
                    self.task_elapsed += used;
                    remaining -= used;
                    let t = if self.task_duration > 0.0 {
                        (self.task_elapsed / self.task_duration).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    let pos = Vec3::lerp(&self.task_start_pos, &target, t);
                    entity.transform().borrow_mut().set_position(&pos);
                    entity
                        .inner::<radiance::scene::CoreEntity>()
                        .mark_deferred_frame();
                    if self.task_elapsed >= self.task_duration {
                        self.advance_to_next_task(entity);
                    } else {
                        break;
                    }
                }
                ObstacleTask::MoveAndSelfRot {
                    target,
                    speed_deg,
                    direct,
                    direct_dist,
                    ..
                } => {
                    let left = (self.task_duration - self.task_elapsed).max(0.0);
                    let step = remaining;
                    let finished = self.advance_move_and_spin(
                        entity,
                        target,
                        speed_deg,
                        direct.then_some(direct_dist),
                        step,
                    );
                    remaining -= step.min(left);
                    if finished {
                        if let Some(scan) = &mut self.projectile_scan {
                            *scan = ProjectileScan::Finished;
                            self.set_motion_effect(None);
                            break;
                        }
                        self.advance_to_next_task(entity);
                    } else {
                        break;
                    }
                }
                ObstacleTask::Rollback => {
                    self.lava_move_effects.release_group(entity);
                    self.rolling_back = true;
                    self.rollback_index = self.task_index;
                    self.begin_next_rollback_step(entity);
                    break;
                }
            }
        }
        linked_touches
    }

    pub(super) fn should_scan_tasks(&self, delta: f32) -> bool {
        delta.is_finite()
            && (delta > 0.0
                || (delta == 0.0
                    && (self.projectile_scan.is_some()
                        || self.compound_scan.is_some()
                        || self.lava_scan.is_some())))
    }

    pub(super) fn projectile_research_settled(&self) -> bool {
        matches!(self.projectile_scan, Some(ProjectileScan::Settled))
            && !self.running
            && !self.repeat
            && !self.has_remaining_research()
    }

    fn advance_lava(
        &mut self,
        scan: &mut LavaScan,
        entity: &ComRc<IEntity>,
        delta: f32,
        random: &Pal4CrtRandom,
        linked_touches: &mut Vec<String>,
    ) {
        if scan
            .tasks
            .iter()
            .all(|(_, clock)| clock.phase == TaskPhase::Finished)
        {
            self.lava_move_effects.release_group(entity);
            match scan.group {
                CompoundGroup::Outbound
                    if matches!(self.tasks.last(), Some(ObstacleTask::Rollback)) =>
                {
                    scan.start_return(&self.tasks);
                }
                CompoundGroup::Return => unreachable!("cleanup switches to the rebuilt primary"),
                _ => scan.group = CompoundGroup::Settled,
            }
            return;
        }

        for index in 0..scan.tasks.len() {
            let predecessor = index.checked_sub(1).map(|p| scan.tasks[p].1);
            let (step, clock) = &mut scan.tasks[index];
            if clock.phase == TaskPhase::Finished {
                continue;
            }
            let step = *step;
            clock.clock += delta;
            if clock.phase == TaskPhase::Waiting {
                let rollback = matches!(step, LavaStep::Outbound(task) if matches!(self.tasks[task], ObstacleTask::Rollback));
                let ready = if rollback && scan.rollback_group_relative {
                    // This is the last authored task; a finished predecessor implies all
                    // earlier tasks finished, satisfying the separate task-6 readiness check.
                    predecessor.is_some_and(|p| p.phase == TaskPhase::Finished)
                } else {
                    clock.ready_mode_one(predecessor, 0.0)
                };
                if ready {
                    if matches!(step, LavaStep::Cleanup) {
                        // Native cleanup re-arms primary immediately; the next Task 6 owns
                        // disposal of the still-attached return group's roots.
                        self.sample_program_waits(random);
                        self.saved_starts.clear();
                        self.lava_move_effects
                            .retained_return
                            .append(&mut self.lava_move_effects.attached);
                        *scan = LavaScan::new(self.tasks.len(), scan.rollback_group_relative);
                        return;
                    }
                    self.start_lava_step(step, entity);
                    clock.phase = TaskPhase::Running;
                }
                continue;
            }

            if self.update_lava_step(step, clock, entity, delta, linked_touches) {
                clock.phase = TaskPhase::Finished;
                clock.finished_at = clock.clock;
            }
        }
    }

    fn start_lava_step(&mut self, step: LavaStep, entity: &ComRc<IEntity>) {
        match step {
            LavaStep::Outbound(task) if !matches!(self.tasks[task], ObstacleTask::Rollback) => {
                self.task_index = task;
                self.begin_current_task(entity);
            }
            LavaStep::Return(task) => match self.tasks[task] {
                ObstacleTask::StartPose { pos, rot_deg } => apply_pose(entity, pos, rot_deg),
                ObstacleTask::Move {
                    lava_effect: true, ..
                } => {
                    self.task_start_pos = entity.transform().borrow().position();
                    self.lava_move_effects
                        .attach(self.tasks.len() + task, entity);
                }
                _ => {}
            },
            LavaStep::Outbound(_) => self.lava_move_effects.release_return(entity),
            LavaStep::Cleanup => unreachable!("cleanup switches to the rebuilt primary"),
        }
    }

    fn update_lava_step(
        &self,
        step: LavaStep,
        clock: &mut MotionTaskClock,
        entity: &ComRc<IEntity>,
        delta: f32,
        linked_touches: &mut Vec<String>,
    ) -> bool {
        let (index, returning) = match step {
            LavaStep::Outbound(index) => (index, false),
            LavaStep::Return(index) => (index, true),
            LavaStep::Cleanup => unreachable!("cleanup switches to the rebuilt primary"),
        };
        match &self.tasks[index] {
            ObstacleTask::Wait { .. } => {
                let elapsed = f64::from(clock.elapsed) + f64::from(delta);
                clock.elapsed = elapsed as f32;
                elapsed > f64::from(self.sampled_waits[index])
            }
            ObstacleTask::Move {
                duration, target, ..
            } => {
                let finished =
                    super::native_math::advance_linear_clock(&mut clock.elapsed, *duration, delta);
                let target = if returning {
                    &self.saved_starts[index]
                } else {
                    target
                };
                let pos = Vec3::lerp(&self.task_start_pos, target, clock.elapsed / duration);
                entity.transform().borrow_mut().set_position(&pos);
                entity
                    .inner::<radiance::scene::CoreEntity>()
                    .mark_deferred_frame();
                finished
            }
            ObstacleTask::TouchOther { target } => {
                linked_touches.push(target.clone());
                true
            }
            _ => true,
        }
    }

    fn advance_compound(&mut self, mut scan: CompoundScan, entity: &ComRc<IEntity>, delta: f32) {
        if scan
            .tasks
            .iter()
            .all(|task| task.phase == TaskPhase::Finished)
        {
            scan.group = match scan.group {
                CompoundGroup::Outbound => CompoundGroup::Return,
                CompoundGroup::Return => unreachable!("cleanup switches to the rebuilt primary"),
                CompoundGroup::Settled => unreachable!("compound task 22 rearms on cleanup"),
            };
            scan.tasks = [MotionTaskClock::new(); 3];
            self.compound_scan = Some(scan);
            return;
        }

        for index in 0..scan.tasks.len() {
            let predecessor = index.checked_sub(1).map(|p| scan.tasks[p]);
            let task = &mut scan.tasks[index];
            if task.phase == TaskPhase::Finished {
                continue;
            }
            task.clock += delta;
            if task.phase == TaskPhase::Waiting {
                if !task.ready_mode_one(predecessor, 0.0) {
                    continue;
                }
                match (scan.group, index) {
                    (CompoundGroup::Outbound, 0 | 1) => {
                        self.task_index = index;
                        self.begin_current_task(entity);
                    }
                    (CompoundGroup::Return, 0) => {
                        self.rollback_index = 2;
                        self.begin_next_rollback_step(entity);
                    }
                    (CompoundGroup::Return, 1) => {
                        self.task_index = 0;
                        self.begin_current_task(entity);
                    }
                    (CompoundGroup::Return, 2) => {
                        // The cleanup startup re-arms primary for the next machine update.
                        self.compound_scan = Some(CompoundScan::new());
                        return;
                    }
                    _ => {}
                }
                task.phase = TaskPhase::Running;
                continue;
            }

            let finished = match (scan.group, index) {
                (CompoundGroup::Outbound, 1) => {
                    let ObstacleTask::MoveAndSelfRot {
                        target,
                        speed_deg,
                        direct,
                        direct_dist,
                        ..
                    } = self.tasks[1]
                    else {
                        unreachable!("compound scan requires Task 22");
                    };
                    self.advance_move_and_spin(
                        entity,
                        target,
                        speed_deg,
                        direct.then_some(direct_dist),
                        delta,
                    )
                }
                (CompoundGroup::Return, 0) => self.update_rollback_motion(entity, delta),
                _ => true,
            };
            if finished {
                task.phase = TaskPhase::Finished;
                task.finished_at = task.clock;
                if matches!(
                    (scan.group, index),
                    (CompoundGroup::Outbound, 1) | (CompoundGroup::Return, 0)
                ) {
                    self.set_motion_effect(None);
                }
            }
        }
        self.compound_scan = Some(scan);
    }

    fn advance_move_and_spin(
        &mut self,
        entity: &ComRc<IEntity>,
        target: Vec3,
        speed_deg: Vec3,
        direct_dist: Option<f32>,
        delta: f32,
    ) -> bool {
        let finished = super::native_math::advance_linear_clock(
            &mut self.task_elapsed,
            self.task_duration,
            delta,
        );
        let t = if self.task_duration > 0.0 {
            (self.task_elapsed / self.task_duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let pos = if let Some(dist) = direct_dist {
            let d = dist * t;
            Vec3::new(
                self.task_start_pos.x + self.task_forward.x * d,
                self.task_start_pos.y + self.task_forward.y * d,
                self.task_start_pos.z + self.task_forward.z * d,
            )
        } else {
            super::native_math::linear_interpolate(self.task_start_pos, target, t)
        };
        let tf = entity.transform();
        let mut transform = tf.borrow_mut();
        transform.set_position(&pos);
        apply_self_rotation(&mut transform, speed_deg, delta);
        entity
            .inner::<radiance::scene::CoreEntity>()
            .mark_deferred_frame();
        finished
    }

    fn advance_rollback(&mut self, entity: &ComRc<IEntity>, delta_sec: f32) {
        if matches!(self.tasks[self.rollback_index], ObstacleTask::Wait { .. }) {
            let elapsed = f64::from(self.rollback_elapsed) + f64::from(delta_sec);
            self.rollback_elapsed = elapsed as f32;
            if elapsed > f64::from(self.rollback_duration) {
                self.begin_next_rollback_step(entity);
            }
            return;
        }
        if self.update_rollback_motion(entity, delta_sec) {
            self.begin_next_rollback_step(entity);
        }
    }

    fn update_rollback_motion(&mut self, entity: &ComRc<IEntity>, delta_sec: f32) -> bool {
        let task22 = matches!(
            self.tasks[self.rollback_index],
            ObstacleTask::MoveAndSelfRot { .. }
        );
        let finished = if task22 {
            super::native_math::advance_linear_clock(
                &mut self.rollback_elapsed,
                self.rollback_duration,
                delta_sec,
            )
        } else {
            self.rollback_elapsed = (self.rollback_elapsed + delta_sec).min(self.rollback_duration);
            self.rollback_elapsed >= self.rollback_duration
        };
        let t = if self.rollback_duration > 0.0 {
            (self.rollback_elapsed / self.rollback_duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let pos = if task22 {
            super::native_math::linear_interpolate(
                self.rollback_start_pos,
                self.rollback_target_pos,
                t,
            )
        } else {
            Vec3::lerp(&self.rollback_start_pos, &self.rollback_target_pos, t)
        };
        {
            let tf = entity.transform();
            let mut transform = tf.borrow_mut();
            transform.set_position(&pos);
            apply_self_rotation(&mut transform, self.rollback_speed_deg, delta_sec);
        }
        entity
            .inner::<radiance::scene::CoreEntity>()
            .mark_deferred_frame();
        finished
    }

    fn advance_to_next_task(&mut self, entity: &ComRc<IEntity>) {
        self.task_index += 1;
        if self.task_index >= self.tasks.len() {
            self.finish_group(entity);
        } else {
            self.begin_current_task(entity);
        }
    }

    fn finish_group(&mut self, entity: &ComRc<IEntity>) {
        self.set_motion_effect(None);
        self.lava_move_effects.release_all(entity);
        self.running = false;
        self.start_pending = self.repeat && self.research_remaining != 0;
    }

    fn settle_scanned_group(&mut self, entity: &ComRc<IEntity>, random: &Pal4CrtRandom) {
        self.finish_group(entity);
        if self.start_pending {
            self.start(entity, random);
        }
    }

    fn set_motion_effect(&mut self, effect: Option<(String, i32)>) {
        self.motion_effect_changed |= self.motion_effect.is_some() || effect.is_some();
        self.motion_effect = effect;
    }

    pub(super) fn has_motion_effect(&self) -> bool {
        self.motion_effect.is_some()
    }

    pub(super) fn take_motion_effect_change(&mut self) -> (bool, Option<(&str, i32, bool)>) {
        (
            std::mem::take(&mut self.motion_effect_changed),
            self.motion_effect
                .as_ref()
                .map(|(name, repeats)| (name.as_str(), *repeats, self.effect_distance_clip)),
        )
    }

    #[cfg(test)]
    fn motion_effect(&mut self) -> (bool, Option<&str>) {
        let (changed, effect) = self.take_motion_effect_change();
        (changed, effect.map(|(name, _, _)| name))
    }

    pub(super) fn has_lava_move_effects(&self) -> bool {
        !self.lava_move_effects.pending.is_empty()
            || !self.lava_move_effects.attached.is_empty()
            || !self.lava_move_effects.retained_return.is_empty()
    }

    pub(super) fn sync_lava_move_effects(
        &mut self,
        entity: &ComRc<IEntity>,
        effects: &mut EftCombatPlayer,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) {
        if !entity.enabled() {
            self.lava_move_effects.release_all(entity);
        }
        self.lava_move_effects.sync(entity, effects, scene, loader);
    }

    /// Evaluates proximity suction, thrust, and effect triggers
    /// matching native `GameObjectObstacle::Update` (`0x5a3fd0`).
    pub(crate) fn apply_player_interaction(
        &mut self,
        entity: &ComRc<IEntity>,
        player_pos: Vec3,
        player_radius: f32,
        player_height: f32,
        delta_sec: f32,
    ) -> ObstaclePlayerImpact {
        let mut impact = ObstaclePlayerImpact::default();
        if !delta_sec.is_finite() || delta_sec < 0.0 {
            return impact;
        }
        let obj_pos = entity.transform().borrow().position();
        let dx = obj_pos.x - player_pos.x;
        let dz = obj_pos.z - player_pos.z;
        let dist = super::native_math::vector_length(Vec3::new(dx, 0., dz));
        let height_gap = (f64::from(player_pos.y) - f64::from(obj_pos.y)).abs();
        let in_range = dist <= self.touch_radius && height_gap < f64::from(player_height);

        if in_range {
            let stop_dist = (f64::from(player_radius) + f64::from(self.model_radius))
                * f64::from(SUCTION_STOP_RATIO);
            let outside_stop_radius = f64::from(dist) > stop_dist;
            let toward = if outside_stop_radius {
                // Retail normalizes separately from the table-based contact length.
                let divisor = f64::from(dx.hypot(dz)) + f64::from(f32::EPSILON);
                Vec3::new(
                    (f64::from(dx) / divisor) as f32,
                    0.,
                    (f64::from(dz) / divisor) as f32,
                )
            } else {
                Vec3::new(dx, 0., dz)
            };
            if self.suction > 0.0 && outside_stop_radius {
                impact.submissions[0] =
                    Some(force_step(&toward, f64::from(self.suction), delta_sec));
            }

            // Thrust pushes player along object forward (applyDirect) or radially outward.
            if self.thrust > 0.0 {
                if !self.thrust_latched {
                    self.thrust_latched = true;
                    if self.effect.eff_type > 0 {
                        impact.triggered_effect = Some(self.effect);
                    }
                    self.active_thrust = self.thrust;
                    self.thrust_basis = if self.apply_direct {
                        Vec3::scalar_mul(dist, &entity_forward(entity))
                    } else {
                        Vec3::scalar_mul(-1.0, &toward)
                    };
                }
                if self.active_thrust > 0.0 {
                    impact.submissions[1] = Some(force_step(
                        &self.thrust_basis,
                        f64::from(self.active_thrust),
                        delta_sec,
                    ));
                }
            }
        } else {
            if self.active_thrust > 0.0 {
                let strength = f64::from(self.active_thrust) - f64::from(THRUST_DECAY_PER_SCAN);
                self.active_thrust = strength.max(0.0) as f32;
                if strength > 0.0 {
                    impact.submissions[1] =
                        Some(force_step(&self.thrust_basis, strength, delta_sec));
                }
            }
            if self.active_thrust == 0.0 {
                self.thrust_latched = false;
            }
        }

        impact
    }
}

fn force_step(basis: &Vec3, strength: f64, delta: f32) -> Vec3 {
    // Retail keeps the time-scaled strength in the FPU until each component is stored.
    let scale = strength * f64::from(delta);
    Vec3::new(
        (f64::from(basis.x) * scale) as f32,
        (f64::from(basis.y) * scale) as f32,
        (f64::from(basis.z) * scale) as f32,
    )
}

fn entity_forward(entity: &ComRc<IEntity>) -> Vec3 {
    let tf = entity.transform();
    let borrowed = tf.borrow();
    let m = borrowed.matrix();
    Vec3::new(m[0][2], m[1][2], m[2][2])
}

fn apply_pose(entity: &ComRc<IEntity>, pos: Vec3, rot_deg: Vec3) {
    let mut pose = Transform::new();
    pose.rotate_axis_angle_local(&Vec3::BACK, rot_deg.z.to_radians())
        .rotate_axis_angle_local(&Vec3::UP, rot_deg.y.to_radians())
        .rotate_axis_angle_local(&Vec3::EAST, rot_deg.x.to_radians())
        .set_position(&pos);
    apply_task_start_pose(entity, *pose.matrix());
}

fn apply_self_rotation(transform: &mut Transform, speed_deg: Vec3, delta_sec: f32) {
    if speed_deg.x == 0.0 && speed_deg.y == 0.0 && speed_deg.z == 0.0 {
        return;
    }

    let mut basis = *transform.matrix();
    let scale: [f32; 3] = std::array::from_fn(|column| {
        Vec3::new(basis[0][column], basis[1][column], basis[2][column]).norm()
    });
    // Retail rebuilds the frame from the new rotation and the stored scale.
    let separate_scale = scale.iter().all(|&value| value.is_finite() && value > 0.0);
    if separate_scale {
        for row in 0..3 {
            for (column, factor) in scale.iter().enumerate() {
                basis[row][column] /= factor;
            }
        }
    }

    let mut rotated = Transform::from_matrix(basis);
    for (axis, speed) in [
        (Vec3::EAST, speed_deg.x),
        (Vec3::UP, speed_deg.y),
        (Vec3::BACK, speed_deg.z),
    ] {
        if speed != 0.0 {
            rotated.rotate_axis_angle_local(&axis, (speed * delta_sec).to_radians());
        }
    }

    let mut pose = *rotated.matrix();
    if separate_scale {
        for row in 0..3 {
            for (column, factor) in scale.iter().enumerate() {
                pose[row][column] *= factor;
            }
        }
    }
    transform.set_matrix(pose);
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::{
        pal4::gob::{
            GobEntry, GobObject, GobPropertyF32, GobPropertyI32, GobPropertyObjectArray,
            GobPropertyString,
        },
        utils::SizedString,
    };
    use radiance::scene::CoreEntity;

    fn prop_i32(name: &str, value: i32) -> GobProperty {
        GobProperty::GobPropertyI32(GobPropertyI32 {
            ty: 0,
            name: name.to_owned(),
            value,
        })
    }

    fn prop_f32(name: &str, value: f32) -> GobProperty {
        GobProperty::GobPropertyF32(GobPropertyF32 {
            ty: 1,
            name: name.to_owned(),
            value,
        })
    }

    fn prop_str(name: &str, value: &str) -> GobProperty {
        GobProperty::GobPropertyString(GobPropertyString {
            ty: 2,
            name: name.to_owned(),
            value: value.to_owned(),
        })
    }

    fn sample_obstacle_entry(params: Vec<GobProperty>) -> GobEntry {
        GobEntry {
            name: SizedString::from("test_obs"),
            folder: SizedString::from("M17"),
            file_name: SizedString::from("test.dff"),
            file_name2: SizedString::from(""),
            position: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
            research_function: SizedString::from(""),
            flags: [0, 0, 0],
            trigger_distance: 50.0,
            active: 1,
            game_object: GobPropertyI32 {
                ty: 0,
                name: "PAL4-GameObject".to_owned(),
                value: 0,
            },
            properties: Vec::new(),
            parameters_begin: GobPropertyI32 {
                ty: 0,
                name: "PAL4-GameObject-parameters".to_owned(),
                value: 0,
            },
            parameters: params,
        }
    }

    #[test]
    fn obstacle_damage_uses_max_hp_percent_and_clamps_to_one() {
        let mut hp = 100;
        assert_eq!(apply_obstacle_damage(&mut hp, 200, 10.0), 20);
        assert_eq!(apply_obstacle_damage(&mut hp, 200, 0.0), 1);
        assert_eq!(hp, 79);

        let mut low_hp = 5;
        assert_eq!(apply_obstacle_damage(&mut low_hp, 200, 10.0), 20);
        assert_eq!(low_hp, 1, "obstacle damage never kills leader");

        assert_eq!(apply_obstacle_damage(&mut low_hp, 200, 10.0), 0);
        assert_eq!(low_hp, 1);
    }

    #[test]
    fn obstacle_damage_label_rises_from_impact_and_retires_at_half_a_second() {
        let mut label = ObstacleDamageLabel::new(19, [0.25, 0.5]);
        for frame in 1..8 {
            assert!(label.advance(1. / 16.));
            assert_eq!(label.anchor, [0.25, 0.5]);
            assert_eq!(label.rise, frame as f32 * 5.);
            if frame == 2 {
                assert_eq!(label.scale(), 1.625);
            } else if frame >= 4 {
                assert_eq!(label.scale(), 1.);
            }
        }
        assert!(!label.advance(1. / 16.));
    }

    #[test]
    fn obstacle_damage_uses_the_low_half_of_the_retail_integer_conversion() {
        let mut hp = 100;
        assert_eq!(apply_obstacle_damage(&mut hp, 100, 3_000_000_000.0), 1);
        assert_eq!(apply_obstacle_damage(&mut hp, 100, f32::INFINITY), 1);
        assert_eq!(apply_obstacle_damage(&mut hp, 100, f32::NAN), 1);
        assert_eq!(apply_obstacle_damage(&mut hp, 0, 10.0), 1);
        assert_eq!(hp, 96);
    }

    #[test]
    fn obstacle_dot_uses_authored_float_clock_values() {
        let entry = sample_obstacle_entry(vec![
            prop_i32(Obstacle::EFF_TYPE, 2),
            prop_f32(Obstacle::EFF_TIME, f32::INFINITY),
            prop_f32(Obstacle::EFF_DURATION, f32::NAN),
            prop_f32(Obstacle::EFF_HURT, -10.0),
        ]);
        let effect = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner()
            .effect;
        assert_eq!(effect.eff_hurt, -10.0);
        let mut state = ObstacleDamageState::default();
        let mut hp = 100;
        assert_eq!(state.trigger(effect, &mut hp, 100), 1);
        assert_eq!(state.advance(60., &mut hp, 100), 0);
        assert_eq!(state.trigger(effect, &mut hp, 100), 0);
    }

    #[test]
    fn obstacle_dot_keeps_its_first_schedule_and_drops_tick_overshoot() {
        let mut state = ObstacleDamageState::default();
        let mut hp = 100;
        let spec = ObstacleEffectSpec {
            eff_type: 2,
            eff_time: 5.5,
            eff_duration: 1.0,
            eff_hurt: 10.0,
        };
        assert_eq!(state.trigger(spec, &mut hp, 100), 10);
        assert_eq!(state.advance(0.5, &mut hp, 100), 0);
        let replacement = ObstacleEffectSpec {
            eff_time: 99.0,
            eff_duration: 0.125,
            eff_hurt: 20.0,
            ..spec
        };
        assert_eq!(state.trigger(replacement, &mut hp, 100), 0);
        assert_eq!(state.advance(0.5, &mut hp, 100), 10);
        assert_eq!(state.advance(2.5, &mut hp, 100), 10);
        assert_eq!(state.advance(0.5, &mut hp, 100), 0);
        assert_eq!(state.advance(0.5, &mut hp, 100), 10);
        assert_eq!(state.advance(1.0, &mut hp, 100), 0);
        assert_eq!(state.trigger(replacement, &mut hp, 100), 20);
        assert_eq!(hp, 40);
    }

    #[test]
    #[ignore = "requires stock M17 GameObjs.gob; set PAL4_ASSET_ROOT"]
    fn stock_cookie_damage_cannot_refresh_or_tick_at_expiry() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let bytes = vfs
            .read_to_end("/gamedata/scenedata/M17/1/GameObjs.gob")
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let spec = |name| {
            let entry = gob
                .entries
                .iter()
                .find(|e| e.name.to_string().unwrap() == name)
                .unwrap();
            ObjectObstacle::from_entry(entry, GobObjectType::OBSTACLE)
                .unwrap()
                .into_inner()
                .effect
        };
        let slow_cookie = spec("cookie01_1");
        let projectile = spec("cookie01_2");
        let mut state = ObstacleDamageState::default();
        let mut hp = 100;
        let initial_damage = state.trigger(projectile, &mut hp, 100);
        assert!(initial_damage > 0);
        assert_eq!(state.advance(0.5, &mut hp, 100), 0);
        assert_eq!(state.trigger(slow_cookie, &mut hp, 100), 0);
        assert_eq!(state.advance(0.5, &mut hp, 100), 0);
        assert_eq!(hp, 100 - initial_damage);
        assert!(state.trigger(slow_cookie, &mut hp, 100) > 0);
    }

    #[test]
    fn obstacle_dot_with_zero_interval_ticks_once_per_scan_before_expiry() {
        let mut state = ObstacleDamageState::default();
        let mut hp = 100;
        let spec = ObstacleEffectSpec {
            eff_type: 2,
            eff_time: 1.0,
            eff_duration: 0.0,
            eff_hurt: 10.0,
        };
        assert_eq!(state.trigger(spec, &mut hp, 100), 10);
        assert_eq!(state.advance(0.0, &mut hp, 100), 10);
        assert_eq!(state.advance(0.25, &mut hp, 100), 10);
        assert_eq!(state.advance(0.75, &mut hp, 100), 0);
        assert_eq!(state.advance(0.0, &mut hp, 100), 0);
    }

    #[test]
    fn obstacle_dot_can_reach_its_interval_after_rounding_on_the_previous_scan() {
        let mut state = ObstacleDamageState::default();
        let mut hp = 100;
        let interval = 0.2_f32;
        let below = f32::from_bits(interval.to_bits() - 1);
        let spec = ObstacleEffectSpec {
            eff_type: 2,
            eff_time: 1.0,
            eff_duration: interval,
            eff_hurt: 10.0,
        };
        assert_eq!(state.trigger(spec, &mut hp, 100), 10);
        assert_eq!(state.advance(below, &mut hp, 100), 0);
        assert_eq!(state.advance((interval - below) * 0.75, &mut hp, 100), 0);
        assert_eq!(state.advance(0.0, &mut hp, 100), 10);
        assert_eq!(state.advance(0.0, &mut hp, 100), 0);
    }

    #[test]
    fn task22_mixed_axis_spin_preserves_nonuniform_scale_and_position() {
        let position = Vec3::new(10.0, 20.0, 30.0);
        for (speed, expected_columns) in [
            (
                Vec3::new(20.0, 30.0, 40.0),
                [
                    [1.0840943, 1.4700183, -0.8147304],
                    [-0.7983955, 1.8298514, 2.2392428],
                    [3.1883757, -1.1847155, 2.1049252],
                ],
            ),
            (
                Vec3::new(-20.0, -30.0, -40.0),
                [
                    [1.6925651, -0.9460477, 0.4901195],
                    [1.5642594, 2.4893141, -0.5969992],
                    [-0.4368477, 1.184756, 3.79546],
                ],
            ),
        ] {
            let mut transform = Transform::new();
            transform.rotate_axis_angle_local(&Vec3::UP, 25.0_f32.to_radians());
            let mut pose = *transform.matrix();
            for row in 0..3 {
                for (column, factor) in [2.0, 3.0, 4.0].into_iter().enumerate() {
                    pose[row][column] *= factor;
                }
            }
            transform.set_matrix(pose).set_position(&position);

            apply_self_rotation(&mut transform, speed, 1.0);

            let actual_position = transform.position();
            assert_eq!(
                [actual_position.x, actual_position.y, actual_position.z],
                [position.x, position.y, position.z]
            );
            for (column, expected) in expected_columns.iter().enumerate() {
                for (row, value) in expected.iter().enumerate() {
                    assert!((transform.matrix()[row][column] - value).abs() < 0.0005);
                }
            }
        }
    }

    #[test]
    fn task22_applies_small_nonzero_spin_and_its_reverse() {
        let mut transform = Transform::new();
        let speed = 1.0 / 32768.0_f32;
        let delta = 2.0;
        let expected = (speed * delta).to_radians().sin();
        apply_self_rotation(&mut transform, Vec3::new(0.0, 0.0, speed), delta);
        assert!((transform.matrix()[1][0].abs() - expected).abs() < 1e-9);
        apply_self_rotation(&mut transform, Vec3::new(0.0, 0.0, -speed), delta);
        assert!(transform.matrix()[1][0].abs() < 1e-9);
    }

    #[test]
    fn task22_clamps_travel_but_spins_for_the_whole_final_scan_and_reverses_on_rollback() {
        let direct_task = GobObject {
            name: "PAL4-GOMTask-[ 0 ]".to_owned(),
            prop_count: 7,
            properties: vec![
                prop_i32(Task::TYPE, 22),
                prop_i32(Task::MOVE_SELF_ROT_DIRECT, 1),
                prop_f32(Task::MOVE_SELF_ROT_DIRECT_DIST, 100.0),
                prop_f32(Task::MOVE_SELF_ROT_SPEED_Z, 80.0),
                prop_f32(Task::EXPT_TIME, 1.0),
                prop_str(Task::MOVE_SELF_ROT_EFFECT_NAME, "H_168"),
                prop_i32(Task::MOVE_SELF_ROT_EFFECT_TIME, -1),
            ],
        };
        let rollback = GobObject {
            name: "PAL4-GOMTask-[ 0 ]".to_owned(),
            prop_count: 1,
            properties: vec![prop_i32(Task::TYPE, 6)],
        };
        let entry = sample_obstacle_entry(vec![GobProperty::GobPropertyObjectArray(
            GobPropertyObjectArray(vec![direct_task, rollback]),
        )]);
        let mut obs = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        let entity = CoreEntity::create("proj".to_owned(), true);
        let random = Pal4CrtRandom::new();
        assert!(obs.start(&entity, &random));
        assert_eq!(obs.motion_effect(), (true, Some("H_168")));
        let assert_pose = |z: f32, spin_deg: f32| {
            let transform = entity.transform();
            let transform = transform.borrow();
            assert!((transform.position().z - z).abs() < 1e-3);
            assert!((transform.matrix()[0][0] - spin_deg.to_radians().cos()).abs() < 1e-4);
        };
        obs.advance_tasks(&entity, 0.75, &random);
        assert_pose(75.0, 60.0);
        assert_eq!(obs.motion_effect(), (false, Some("H_168")));
        obs.advance_tasks(&entity, 0.5, &random);
        assert_pose(100.0, 100.0);
        assert_eq!(obs.motion_effect(), (true, Some("H_168")));
        obs.advance_tasks(&entity, 0.5, &random);
        assert_pose(50.0, 60.0);
        obs.advance_tasks(&entity, 0.75, &random);
        assert_pose(0.0, 0.0);
        assert!(!obs.running());
        assert_eq!(obs.motion_effect(), (true, None));
    }

    #[test]
    fn obstacle_start_pose_replaces_position_and_rotation_without_resizing() {
        let task = GobObject {
            name: "PAL4-GOMTask-[ 0 ]".to_owned(),
            prop_count: 3,
            properties: vec![
                prop_i32(Task::TYPE, 16),
                prop_f32(Task::START_POS_Z, 10.0),
                prop_f32(Task::START_ROT_Y, 90.0),
            ],
        };
        let entry = sample_obstacle_entry(vec![GobProperty::GobPropertyObjectArray(
            GobPropertyObjectArray(vec![task]),
        )]);
        let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        let entity = CoreEntity::create("obstacle".to_owned(), true);
        entity
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::BACK, 0.6)
            .scale_local(&Vec3::new(0.5, 2.0, 3.0));

        assert!(obstacle.start(&entity, &Pal4CrtRandom::new()));

        let transform = entity.transform();
        let transform = transform.borrow();
        let pos = transform.position();
        assert_eq!((pos.x, pos.y, pos.z), (0.0, 0.0, 10.0));
        let matrix = transform.matrix();
        assert!((matrix[2][0] + 0.5).abs() < 1e-5);
        assert!((matrix[1][1] - 2.0).abs() < 1e-5);
        assert!((matrix[0][2] - 3.0).abs() < 1e-5);
    }

    #[test]
    fn authored_projectile_starts_and_settles_on_separate_scans() {
        let task = GobObject {
            name: "PAL4-GOMTask-[ 0 ]".to_owned(),
            prop_count: 8,
            properties: vec![
                prop_i32(Task::TYPE, 22),
                prop_i32(Task::WAIT_MODE, 1),
                prop_f32(Task::WAIT_TIME, 0.0),
                prop_i32(Task::MOVE_SELF_ROT_DIRECT, 1),
                prop_f32(Task::MOVE_SELF_ROT_DIRECT_DIST, 100.0),
                prop_f32(Task::EXPT_TIME, 1.0),
                prop_str(Task::MOVE_SELF_ROT_EFFECT_NAME, "H_168"),
                prop_i32(Task::MOVE_SELF_ROT_EFFECT_TIME, -1),
            ],
        };
        let entry = sample_obstacle_entry(vec![GobProperty::GobPropertyObjectArray(
            GobPropertyObjectArray(vec![task]),
        )]);
        let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        obstacle.research_remaining = 2;
        let entity = CoreEntity::create("proj".to_owned(), true);
        let random = Pal4CrtRandom::new();
        assert!(obstacle.start(&entity, &random));
        assert_eq!(obstacle.motion_effect(), (false, None));

        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0.0, 0.0, 10.0));
        obstacle.advance_tasks(&entity, 0.0, &random);
        assert_eq!(entity.transform().borrow().position().z, 10.0);
        assert_eq!(obstacle.motion_effect(), (true, Some("H_168")));

        obstacle.advance_tasks(&entity, 0.0, &random);
        assert_eq!(entity.transform().borrow().position().z, 10.0);
        obstacle.advance_tasks(&entity, 0.5, &random);
        assert_eq!(entity.transform().borrow().position().z, 60.0);
        obstacle.advance_tasks(&entity, 0.5, &random);
        assert_eq!(entity.transform().borrow().position().z, 110.0);
        assert_eq!(obstacle.motion_effect(), (true, None));
        assert!(!obstacle.start(&entity, &random));

        obstacle.advance_tasks(&entity, 0.0, &random);
        assert!(!obstacle.start(&entity, &random));
        obstacle.advance_tasks(&entity, 0.0, &random);
        assert!(obstacle.start(&entity, &random));
        assert_eq!(obstacle.motion_effect(), (false, None));
    }

    #[test]
    fn authored_launcher_scans_outbound_and_return_groups_separately() {
        let task = |opcode, mut properties: Vec<GobProperty>| {
            properties.extend([
                prop_i32(Task::TYPE, opcode),
                prop_i32(Task::WAIT_MODE, 1),
                prop_f32(Task::WAIT_TIME, 0.0),
            ]);
            GobObject {
                name: "PAL4-GOMTask-[ 0 ]".to_owned(),
                prop_count: properties.len() as u32,
                properties,
            }
        };
        let entry = sample_obstacle_entry(vec![GobProperty::GobPropertyObjectArray(
            GobPropertyObjectArray(vec![
                task(16, vec![prop_f32(Task::START_POS_Z, 10.0)]),
                task(
                    22,
                    vec![
                        prop_i32(Task::MOVE_SELF_ROT_DIRECT, 1),
                        prop_f32(Task::MOVE_SELF_ROT_DIRECT_DIST, 100.0),
                        prop_f32(Task::MOVE_SELF_ROT_SPEED_Z, 80.0),
                        prop_f32(Task::EXPT_TIME, 1.0),
                        prop_str(Task::MOVE_SELF_ROT_EFFECT_NAME, "H_168"),
                        prop_i32(Task::MOVE_SELF_ROT_EFFECT_TIME, -1),
                    ],
                ),
                task(6, vec![]),
            ]),
        )]);
        let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        let entity = CoreEntity::create("launcher".to_owned(), true);
        let random = Pal4CrtRandom::new();
        let z = || entity.transform().borrow().position().z;
        assert!(obstacle.start(&entity, &random));
        assert_eq!(z(), 0.0);
        for delta in [0.0, 4.0, 0.0] {
            obstacle.advance_tasks(&entity, delta, &random);
            assert_eq!(z(), 10.0);
            assert_eq!(obstacle.motion_effect(), (false, None));
        }
        // A positive delta that rounds away does not satisfy the successor's strict wait.
        obstacle.advance_tasks(&entity, f32::EPSILON, &random);
        assert_eq!(obstacle.motion_effect(), (false, None));
        obstacle.advance_tasks(&entity, 2.0, &random);
        assert_eq!(z(), 10.0);
        assert_eq!(obstacle.motion_effect(), (true, Some("H_168")));
        obstacle.advance_tasks(&entity, 1.5, &random);
        assert_eq!(z(), 110.0);
        assert_eq!(obstacle.motion_effect(), (true, None));

        for _ in 0..3 {
            // Rollback barrier starts, completes, then the primary group settles.
            obstacle.advance_tasks(&entity, 2.0, &random);
            assert_eq!(z(), 110.0);
            assert_eq!(obstacle.motion_effect(), (false, None));
        }
        obstacle.advance_tasks(&entity, 2.0, &random);
        assert_eq!(z(), 110.0);
        assert_eq!(obstacle.motion_effect(), (true, Some("H_168")));
        obstacle.advance_tasks(&entity, 0.25, &random);
        assert_eq!(z(), 85.0);
        obstacle.advance_tasks(&entity, 1.0, &random);
        assert_eq!(z(), 10.0);
        assert_eq!(obstacle.motion_effect(), (true, None));
        let rotation = || entity.transform().borrow().matrix()[0][0];
        assert!(rotation() < 0.99);
        obstacle.advance_tasks(&entity, 2.0, &random);
        assert_eq!(rotation(), 1.0);
        for _ in 0..2 {
            obstacle.advance_tasks(&entity, 2.0, &random);
            assert!(obstacle.running());
        }
        assert!(matches!(
            obstacle.compound_scan.unwrap().group,
            CompoundGroup::Outbound
        ));
        for _ in 0..2 {
            obstacle.advance_tasks(&entity, 2.0, &random);
            assert_eq!(obstacle.motion_effect(), (false, None));
        }
        obstacle.advance_tasks(&entity, 2.0, &random);
        assert_eq!(obstacle.motion_effect(), (true, Some("H_168")));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m17_compound_startup_matches_retail_pose_publication() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let random = Pal4CrtRandom::new();
        for (block, reset, first_move, fourth_move, spin) in [
            (
                1,
                [339.715_94, 18.9674, 4533.4],
                [336.8826, 18.9674, 4533.4067],
                [328.3826, 18.9674, 4533.4277],
                8.0_f32,
            ),
            (
                3,
                [750.6521, 196.9, -182.602_81],
                [757.180_05, 196.9, -184.174_77],
                [776.764, 196.9, -188.890_66],
                -8.5,
            ),
        ] {
            let gob = GobFile::read(&mut std::io::Cursor::new(
                vfs.read_to_end(&format!("/gamedata/scenedata/M17/{block}/GameObjs.gob"))
                    .unwrap(),
            ))
            .unwrap();
            let (entry, &kind) = gob
                .entries
                .iter()
                .zip(&gob.header.object_types)
                .find(|(entry, _)| entry.name.to_string().unwrap() == "cookie01_1")
                .unwrap();
            let mut launcher = ObjectObstacle::from_entry(entry, kind)
                .unwrap()
                .into_inner();
            let entity = CoreEntity::create("cookie01_1".into(), true);
            let transform = entity.transform();
            transform
                .borrow_mut()
                .set_position(&Vec3::from(entry.position));
            let position = || {
                let p = transform.borrow().position();
                [p.x, p.y, p.z]
            };
            let reference = |scan| match scan {
                1 | 2 => Some(entry.position),
                3..=5 => Some(reset),
                6 => Some(first_move),
                9 => Some(fourth_move),
                _ => None,
            };

            assert!(launcher.linked_task_program_supported());
            let mut reset_basis = None;
            for scan in 1..=9 {
                launcher.advance_tasks(&entity, 0.1, &random);
                if scan == 2 {
                    // The launcher has already had its turn when ctrlr touches it.
                    assert!(launcher.start(&entity, &random));
                }
                if let Some(expected) = reference(scan) {
                    assert_eq!(position(), expected, "M17/{block} scan {scan}");
                }
                if scan == 4 || scan == 5 {
                    let phase = launcher.compound_scan.unwrap().tasks[1].phase;
                    let expected = if scan == 4 {
                        TaskPhase::Waiting
                    } else {
                        TaskPhase::Running
                    };
                    assert_eq!(phase, expected, "M17/{block} scan {scan}");
                }
                if scan == 3 {
                    let pose = *transform.borrow().matrix();
                    reset_basis = Some((
                        Vec3::new(pose[0][0], pose[1][0], pose[2][0]),
                        Vec3::new(pose[0][1], pose[1][1], pose[2][1]),
                    ));
                }
                if scan == 5 || scan == 6 {
                    let (right, up) = reset_basis.unwrap();
                    let pose = *transform.borrow().matrix();
                    let spun_right = Vec3::new(pose[0][0], pose[1][0], pose[2][0]);
                    let roll = Vec3::dot(&up, &spun_right).atan2(Vec3::dot(&right, &spun_right));
                    let expected = if scan == 5 { 0.0 } else { spin.to_radians() };
                    assert!((roll - expected).abs() < 1e-5, "M17/{block} scan {scan}");
                }
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m17_cookie_rolls_through_overshoot_and_rearms_after_rollback() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M17/1/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let (entry, &kind) = gob
            .entries
            .iter()
            .zip(&gob.header.object_types)
            .find(|(entry, _)| entry.name.to_string().unwrap() == "cookie01_1")
            .unwrap();
        let mut obstacle = ObjectObstacle::from_entry(entry, kind)
            .unwrap()
            .into_inner();
        let entity = CoreEntity::create("cookie01_1".into(), true);
        entity
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(2., 3., 4.));
        let random = Pal4CrtRandom::new();
        assert!(obstacle.linked_task_program_supported());
        assert!(obstacle.start(&entity, &random));

        let start = [339.71594, 18.9674, 4533.4];
        let end = [254.71594, 18.9674, 4533.609];
        let outbound = [304.2993, 18.9674, 4533.487];
        let xyz = |pos: Vec3| [pos.x, pos.y, pos.z];
        // Positions and signed spin deltas captured from the retail task update. These
        // unequal finishing deltas leave a residual roll until the generated reset starts.
        for (frame, (delta, position, roll)) in [
            (0., start, 0.),
            (0., start, 0.),
            (0.25, start, 0.),
            (1.25, outbound, 100.),
            (2., end, 260.),
            (0.25, end, 260.),
            (0., end, 260.),
            (0., end, 260.),
            (0., end, 260.),
            (0.5, [268.8826, 18.9674, 4533.574], 220.),
            (3., start, -20.),
            (0.25, start, 0.),
            (0., start, 0.),
            (0.25, start, 0.),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(obstacle.advance_tasks(&entity, delta, &random).is_empty());
            assert!(obstacle.running(), "frame {frame}");
            let transform = entity.transform();
            let transform = transform.borrow();
            assert_eq!(
                xyz(transform.position()),
                position,
                "position on frame {frame}"
            );
            let (sin, cos) = f32::to_radians(roll).sin_cos();
            let pose = transform.matrix();
            for (row, expected) in [
                [2. * cos, -3. * sin, 0.],
                [2. * sin, 3. * cos, 0.],
                [0., 0., 4.],
            ]
            .into_iter()
            .enumerate()
            {
                for (col, value) in expected.into_iter().enumerate() {
                    assert!(
                        (pose[row][col] - value).abs() < 1e-5,
                        "roll or scale on frame {frame}, basis [{row}][{col}]"
                    );
                }
            }
        }

        // Cleanup re-arms primary immediately, but the next startup still consumes no motion.
        let scan = obstacle.compound_scan.unwrap();
        assert!(matches!(scan.group, CompoundGroup::Outbound));
        assert_eq!(scan.tasks[0].phase, TaskPhase::Waiting);
        for delta in [0., 0., 0.25] {
            obstacle.advance_tasks(&entity, delta, &random);
            assert_eq!(xyz(entity.transform().borrow().position()), start);
        }
        obstacle.advance_tasks(&entity, 1.25, &random);
        assert_eq!(xyz(entity.transform().borrow().position()), outbound);
    }

    #[test]
    fn task22_can_reach_its_endpoint_before_the_unrounded_clock_finishes() {
        let entry = sample_obstacle_entry(vec![]);
        let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        obstacle.tasks.push(ObstacleTask::MoveAndSelfRot {
            target: Vec3::new(0.0, 0.0, 100.0),
            speed_deg: Vec3::new(0.0, 0.0, 0.0),
            direct: false,
            direct_dist: 0.0,
            duration: 1.0,
            effect: None,
        });
        let entity = CoreEntity::create("proj".to_owned(), true);
        let random = Pal4CrtRandom::new();
        assert!(obstacle.start(&entity, &random));
        obstacle.advance_tasks(&entity, 1.0_f32.next_down(), &random);
        let rounded_endpoint_step = 3.0 * 2.0_f32.powi(-26);
        obstacle.advance_tasks(&entity, rounded_endpoint_step, &random);
        assert_eq!(entity.transform().borrow().position().z, 100.0);
        assert!(obstacle.running());
        obstacle.advance_tasks(&entity, rounded_endpoint_step, &random);
        assert!(!obstacle.running());
    }

    #[test]
    fn obstacle_waits_sample_at_group_start_and_reuse_samples_during_rollback() {
        let random = Pal4CrtRandom::new();
        random.set_seed_override(Some(0));
        *random.state() = 1;
        let entry = sample_obstacle_entry(vec![]);
        let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        obstacle.research_remaining = 2;
        obstacle.repeat = true;
        obstacle.tasks = vec![
            ObstacleTask::Wait {
                min_sec: 1.0,
                max_sec: 1.0,
            },
            ObstacleTask::Wait {
                min_sec: 2.0,
                max_sec: 2.0,
            },
            ObstacleTask::Rollback,
        ];
        let entity = CoreEntity::create("wait_obstacle".to_owned(), true);
        assert!(obstacle.start(&entity, &random));
        assert_eq!(*random.state(), 0xc823_f683);
        assert!(!obstacle.start(&entity, &random));
        obstacle.advance_tasks(&entity, 1.0, &random);
        assert_eq!(obstacle.task_index, 0, "equality does not finish a wait");
        obstacle.advance_tasks(&entity, 2.25, &random);
        assert!(obstacle.rolling_back);
        obstacle.advance_tasks(&entity, 2.0, &random);
        assert_eq!(obstacle.rollback_index, 1);
        obstacle.advance_tasks(&entity, 0.25, &random);
        obstacle.advance_tasks(&entity, 1.25, &random);
        assert!(!obstacle.running());
        assert_eq!(
            *random.state(),
            0xc823_f683,
            "rollback only copies durations"
        );
        obstacle.advance_tasks(&entity, 0.25, &random);
        assert!(obstacle.running());
        assert_eq!(*random.state(), 0xe784_7115, "repeat builds a fresh group");
        obstacle.cancel(&entity);
        assert!(!obstacle.start(&entity, &random));
        assert_eq!(
            *random.state(),
            0xe784_7115,
            "exhausted touch does not draw"
        );

        obstacle.relaunch(&entity, &random);
        assert!(obstacle.running());
        let reference = Pal4CrtRandom::new();
        *reference.state() = 0xe784_7115;
        for _ in 0..3 {
            reference.script_integer(0, 100);
        }
        assert_eq!(
            *random.state(),
            *reference.state(),
            "target property read precedes its two waits"
        );
    }

    #[test]
    fn launcher_fires_projectile_and_thrust_decays_after_exit() {
        let entry = sample_obstacle_entry(vec![
            prop_str(Obstacle::LAUNCH_NAME, "cookie01_2"),
            prop_f32(Obstacle::LAUNCH_TMIN, 2.0),
            prop_f32(Obstacle::LAUNCH_TMAX, 2.0),
            prop_f32(Obstacle::THRUST, 30.0),
            prop_i32(Obstacle::APPLY_DIRECT, 1),
            prop_i32(Obstacle::EFF_TYPE, 1),
            prop_f32(Obstacle::EFF_HURT, 10.0),
        ]);
        let mut obs = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        let random = Pal4CrtRandom::new();
        random.set_seed_override(Some(1));
        obs.sample_launch_interval(&random);
        assert_eq!(*random.state(), 0x0029_e2c0);
        let entity = CoreEntity::create("launcher".to_owned(), true);
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(10.0, 0.0, 20.0));

        assert!(obs.advance_launch(&entity, 1.0, false).is_none());
        let Some(ObstacleLaunch::Projectile(name, position)) =
            obs.advance_launch(&entity, 1.0, false)
        else {
            panic!("direct launcher did not fire");
        };
        assert_eq!(name, "cookie01_2");
        assert!((position.x - 10.0).abs() < 1e-3 && (position.z - 20.0).abs() < 1e-3);
        assert_eq!(random.script_integer(0, 100), 67);
        obs.set_active(&entity, false);
        obs.set_active(&entity, true);
        assert!(obs.advance_launch(&entity, 2.0, false).is_none());
        obs.sample_launch_interval(&random);
        assert_eq!(random.script_integer(0, 100), 67);
        assert!(obs.advance_launch(&entity, 2.0, false).is_some());

        let hit =
            obs.apply_player_interaction(&entity, Vec3::new(10.0, 0.0, 30.0), 10.0, 50.0, 0.5);
        assert!(hit.triggered_effect.is_some());
        assert!(hit.submissions[0].is_none());
        assert!((hit.submissions[1].unwrap().z - 150.0).abs() < 1e-3);

        let decay =
            obs.apply_player_interaction(&entity, Vec3::new(500.0, 0.0, 500.0), 10.0, 50.0, 0.5);
        assert!(decay.triggered_effect.is_none());
        assert!(decay.submissions[0].is_none());
        assert!((decay.submissions[1].unwrap().z - 146.25).abs() < 1e-3);
    }

    #[test]
    fn obstacle_contact_includes_the_radius_but_excludes_both_height_boundaries() {
        let entry = sample_obstacle_entry(vec![prop_f32(Obstacle::THRUST, 2.0)]);
        let entity = CoreEntity::create("obstacle".to_owned(), true);
        for (x, y, expected) in [
            (20., 49.999, true),
            (20., 50., false),
            (20., -50., false),
            (20., -49.999, true),
            (20.001, 0., false),
        ] {
            let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
                .unwrap()
                .into_inner();
            obstacle.touch_radius = 20.;
            let hit =
                obstacle.apply_player_interaction(&entity, Vec3::new(x, y, 0.), 10., 50., 0.5);
            assert_eq!(hit.submissions[1].is_some(), expected, "at ({x}, {y})");
        }
    }

    #[test]
    fn obstacle_contact_uses_the_authored_trigger_radius_without_a_fallback() {
        let entity = CoreEntity::create("obstacle".to_owned(), true);
        for (radius, x, expected) in [
            (0., 0., true),
            (0., 1., false),
            (-1., 0., false),
            (f32::NAN, 0., false),
            (f32::INFINITY, 100., true),
        ] {
            let mut entry = sample_obstacle_entry(vec![prop_f32(Obstacle::THRUST, 2.0)]);
            entry.trigger_distance = radius;
            let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
                .unwrap()
                .into_inner();
            let hit =
                obstacle.apply_player_interaction(&entity, Vec3::new(x, 0., 0.), 10., 50., 0.5);
            assert_eq!(
                hit.submissions[1].is_some(),
                expected,
                "radius {radius}, x {x}"
            );
        }
    }

    #[test]
    fn obstacle_contact_uses_native_length_at_the_lava_radius() {
        let mut entry = sample_obstacle_entry(vec![prop_f32(Obstacle::THRUST, 2.0)]);
        entry.trigger_distance = 60.;
        let entity = CoreEntity::create("obstacle".to_owned(), true);
        for (z, expected) in [(0., true), (0.25, true), (1., false)] {
            let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
                .unwrap()
                .into_inner();
            let impact =
                obstacle.apply_player_interaction(&entity, Vec3::new(60., 0., z), 10., 50., 0.01);
            assert_eq!(impact.submissions[1].is_some(), expected, "Z offset {z}");
        }
    }

    #[test]
    fn direct_thrust_latches_the_full_forward_basis_times_contact_distance() {
        let entry = sample_obstacle_entry(vec![
            prop_f32(Obstacle::THRUST, 2.0),
            prop_i32(Obstacle::APPLY_DIRECT, 1),
        ]);
        let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        let entity = CoreEntity::create("obstacle".to_owned(), true);
        let transform = entity.transform();
        let mut matrix = *transform.borrow().matrix();
        matrix[1][2] = -0.5;
        matrix[2][2] = 2.0;
        transform.borrow_mut().set_matrix(matrix);

        let mut scan = |z, delta| {
            let step = obstacle
                .apply_player_interaction(&entity, Vec3::new(0., 0., z), 10., 50., delta)
                .submissions[1]
                .unwrap();
            (step.x, step.y, step.z)
        };
        assert_eq!(scan(6., 0.25), (0., -1.5, 6.));

        transform
            .borrow_mut()
            .set_matrix(*Transform::new().matrix());
        assert_eq!(scan(1., 0.5), (0., -3., 12.));
    }

    #[test]
    fn zero_delta_contact_dispatches_and_decay_still_consumes_a_scan() {
        let entry = sample_obstacle_entry(vec![
            prop_f32(Obstacle::SUCTION, 2.0),
            prop_f32(Obstacle::THRUST, 2.0),
            prop_i32(Obstacle::EFF_TYPE, 1),
        ]);
        let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        let entity = CoreEntity::create("obstacle".to_owned(), true);
        let mut scan = |z, delta| {
            let hit =
                obstacle.apply_player_interaction(&entity, Vec3::new(0., 0., z), 10., 50., delta);
            (
                hit.submissions.map(|step| step.map(|step| step.z)),
                hit.triggered_effect.is_some(),
            )
        };
        assert_eq!(scan(30., 0.), ([Some(0.), Some(0.)], true));
        assert_eq!(scan(100., 0.), ([None, Some(0.)], false));
        assert_eq!(scan(100., 0.5), ([None, Some(0.25)], false));
        assert_eq!(scan(100., 0.), ([None, None], false));
        assert_eq!(scan(30., 0.), ([Some(0.), Some(0.)], true));
    }

    #[test]
    fn suction_only_contact_does_not_consume_the_thrust_effect() {
        let entry = sample_obstacle_entry(vec![
            prop_f32(Obstacle::SUCTION, 2.0),
            prop_i32(Obstacle::EFF_TYPE, 1),
        ]);
        let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        let entity = CoreEntity::create("obstacle".to_owned(), true);
        let player_pos = Vec3::new(0., 0., 30.);
        for (thrust, has_thrust, has_effect) in [
            (0., false, false),
            (-1., false, false),
            (2., true, true),
            (2., true, false),
        ] {
            obstacle.thrust = thrust;
            let hit = obstacle.apply_player_interaction(&entity, player_pos, 10., 50., 0.5);
            assert!(hit.submissions[0].is_some());
            assert_eq!(hit.submissions[1].is_some(), has_thrust);
            assert_eq!(hit.triggered_effect.is_some(), has_effect);
        }
    }

    #[test]
    fn thrust_latches_until_linear_decay_reaches_zero() {
        let entry = sample_obstacle_entry(vec![
            prop_f32(Obstacle::THRUST, 1.515625),
            prop_i32(Obstacle::EFF_TYPE, 1),
        ]);
        let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        let entity = CoreEntity::create("obstacle".to_owned(), true);
        let mut scan = |z, delta| {
            let hit =
                obstacle.apply_player_interaction(&entity, Vec3::new(0., 0., z), 10., 50., delta);
            (
                hit.submissions[1].map(|step| step.z),
                hit.triggered_effect.is_some(),
            )
        };
        assert_eq!(scan(10., 1.), (Some(1.515625), true));
        assert_eq!(scan(500., 0.25), (Some(0.19140625), false));
        // Re-entry neither re-arms the effect nor replaces the latched direction.
        assert_eq!(scan(-10., 2.), (Some(1.53125), false));
        assert_eq!(scan(500., 1.), (Some(0.015625), false));
        assert_eq!(scan(500., 0.5), (None, false));
        assert_eq!(scan(-10., 1.), (Some(-1.515625), true));
    }

    #[test]
    fn force_components_match_retail_rounding_on_contact_and_decay() {
        let entry = sample_obstacle_entry(vec![
            prop_f32(Obstacle::SUCTION, 35.),
            prop_f32(Obstacle::THRUST, 35.),
        ]);
        let entity = CoreEntity::create("obstacle".to_owned(), true);
        let mut suction = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        let pull = suction
            .apply_player_interaction(&entity, Vec3::new(-1., 0., -1.), 0., 50., 1. / 60.)
            .submissions[0]
            .unwrap();
        assert_eq!([pull.x.to_bits(), pull.z.to_bits()], [0x3ed3_3070; 2]);

        let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        let hit =
            obstacle.apply_player_interaction(&entity, Vec3::new(5., 0., 0.), 10., 50., 1. / 60.);
        assert_eq!(hit.submissions[1].unwrap().x.to_bits(), 0x403a_aaab);
        let decay =
            obstacle.apply_player_interaction(&entity, Vec3::new(500., 0., 0.), 10., 50., 1. / 60.);
        assert_eq!(decay.submissions[1].unwrap().x.to_bits(), 0x4036_aaab);
    }

    #[test]
    fn radial_contact_uses_raw_displacement_inside_the_combined_model_radii() {
        let entity = CoreEntity::create("obstacle".to_owned(), true);
        for (distance, player_radius, model_radius, suction, pull, push) in [
            (0., 4., 6., 3., None, 0.),
            (3., 4., 6., 3., None, 6.),
            (8., 4., 6., 3., None, 16.),
            (8.000001, 4., 6., 3., Some(-3.), 2.),
            (12., 4., 6., 0., None, 2.),
            (f32::EPSILON, 0., 0., 3., Some(-1.5), 1.),
        ] {
            let entry = sample_obstacle_entry(vec![
                prop_f32(Obstacle::SUCTION, suction),
                prop_f32(Obstacle::THRUST, 2.),
            ]);
            let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
                .unwrap()
                .into_inner();
            obstacle.model_radius = model_radius;
            let hit = obstacle.apply_player_interaction(
                &entity,
                Vec3::new(0., 0., distance),
                player_radius,
                50.,
                1.,
            );
            assert_eq!(hit.submissions[0].is_some(), pull.is_some(), "{distance}");
            if let Some(expected) = pull {
                assert!((hit.submissions[0].unwrap().z - expected).abs() < 1e-6);
            }
            assert!((hit.submissions[1].unwrap().z - push).abs() < 1e-6);
        }
    }

    #[test]
    fn suction_and_thrust_submit_separately_even_when_they_cancel() {
        let entry = sample_obstacle_entry(vec![
            prop_f32(Obstacle::SUCTION, 30.0),
            prop_f32(Obstacle::THRUST, 30.0),
        ]);
        let mut obstacle = ObjectObstacle::from_entry(&entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        let entity = CoreEntity::create("obstacle".to_owned(), true);
        let impact =
            obstacle.apply_player_interaction(&entity, Vec3::new(0., 0., 30.), 10., 50., 0.5);
        let [Some(suction), Some(thrust)] = impact.submissions else {
            panic!("both forces should submit");
        };
        assert_eq!((suction.z, thrust.z), (-15., 15.));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_lava_task_zero_roots_follow_until_group_cleanup() {
        use super::super::world_effect::tests::original_field_fixture;
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        use radiance::scene::ISceneExt;

        let (scene, loader) = original_field_fixture();
        let gob = GobFile::read(&mut std::io::Cursor::new(
            loader
                .vfs()
                .read_to_end("/gamedata/scenedata/M14/3/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let entry = gob
            .entries
            .iter()
            .find(|entry| entry.name.to_string().unwrap() == "lava03")
            .unwrap();
        let mut obstacle = ObjectObstacle::from_entry(entry, GobObjectType::OBSTACLE)
            .unwrap()
            .into_inner();
        let entity = CoreEntity::create("lava03".into(), false);
        entity.set_enabled(true);
        entity.set_visible(false);
        let mut effects = EftCombatPlayer::new_field(scene.clone());
        assert!(
            obstacle.linked_task_program_supported(),
            "M14 lava program is natively admitted"
        );

        let moves: Vec<_> = obstacle
            .tasks
            .iter()
            .enumerate()
            .filter_map(|(index, task)| match task {
                ObstacleTask::Move {
                    target,
                    lava_effect: true,
                    ..
                } => Some((index, *target)),
                _ => None,
            })
            .collect();
        let [(rise, top), (fall, bottom)] = moves.as_slice() else {
            panic!("expected both authored H_187 movement legs");
        };
        let (rise, fall) = (*rise, *fall);
        let rise_tag = LavaMoveEffects::tag(&entity, rise);
        let fall_tag = LavaMoveEffects::tag(&entity, fall);
        let assert_frames = |effects: &EftCombatPlayer, tags: &[Option<&str>], expected: Mat44| {
            let frames: Vec<_> = effects.test_root_frames().collect();
            assert_eq!(frames.len(), tags.len());
            for ((tag, frame), expected_tag) in frames.iter().zip(tags) {
                assert_eq!(tag, expected_tag);
                assert_eq!(frame.floats(), expected.floats());
            }
        };

        // Drive only task and group lifecycle boundaries; do not admit the mixed scheduler.
        obstacle.begin_current_task(&entity); // Authored, tilted reset pose.
        let transform = entity.transform();
        let start = transform.borrow().position();
        obstacle.task_index = rise;
        obstacle.begin_current_task(&entity);
        transform
            .borrow_mut()
            .set_position(&Vec3::lerp(&start, top, 0.5));
        loader.crt_random().set_seed_override(Some(12345));
        obstacle.sync_lava_move_effects(&entity, &mut effects, &scene, &loader);
        assert_frames(&effects, &[Some(&rise_tag)], *transform.borrow().matrix());
        effects.update(0.05);
        assert_eq!(
            *loader.crt_random().state(),
            0xc8d0f32f,
            "retail first H_187 update"
        );
        for _ in 1..6 {
            effects.update(0.05);
        }
        assert!(!entity.visible());
        assert!(
            scene
                .root_entities()
                .iter()
                .any(|particle| particle.visible())
        );

        transform.borrow_mut().set_position(top);
        obstacle.task_index = fall;
        obstacle.begin_current_task(&entity);
        transform.borrow_mut().set_position(bottom);
        obstacle.sync_lava_move_effects(&entity, &mut effects, &scene, &loader);
        let outbound_frame = *transform.borrow().matrix();
        assert_frames(
            &effects,
            &[Some(&rise_tag), Some(&fall_tag)],
            outbound_frame,
        );
        effects.update(0.05);

        // Call the rollback lifecycle with fixed wait samples rather than admitting the controller.
        obstacle.sampled_waits = vec![1.5; obstacle.tasks.len()];
        obstacle.task_index = obstacle.tasks.len() - 1;
        obstacle.begin_current_task(&entity);
        obstacle.advance_rollback(&entity, 1.6);
        obstacle.advance_rollback(&entity, 0.5);
        let return_frame = *transform.borrow().matrix();
        assert_ne!(outbound_frame.floats(), return_frame.floats());
        obstacle.sync_lava_move_effects(&entity, &mut effects, &scene, &loader);
        let frames: Vec<_> = effects.test_root_frames().collect();
        assert_eq!(frames.len(), 3);
        for (tag, frame) in &frames[..2] {
            assert!(tag.is_none());
            assert_eq!(frame.floats(), outbound_frame.floats());
        }
        assert_eq!(frames[2].0, Some(fall_tag.as_str()));
        assert_eq!(frames[2].1.floats(), return_frame.floats());

        effects.update(0.05);
        obstacle.advance_rollback(&entity, 1.5);
        obstacle.advance_rollback(&entity, 2.0);
        obstacle.sync_lava_move_effects(&entity, &mut effects, &scene, &loader);
        assert!(effects.has_tag(&fall_tag) && effects.has_tag(&rise_tag));
        assert_eq!(effects.active_count(), 4);
        let reset_frame = *transform.borrow().matrix();
        obstacle.advance_rollback(&entity, 1.6);
        obstacle.sync_lava_move_effects(&entity, &mut effects, &scene, &loader);
        assert!(effects.test_root_frames().all(|(tag, _)| tag.is_none()));
        for (_, frame) in effects.test_root_frames().skip(2) {
            assert_eq!(frame.floats(), reset_frame.floats());
        }

        obstacle.task_index = rise;
        obstacle.begin_current_task(&entity);
        obstacle.sync_lava_move_effects(&entity, &mut effects, &scene, &loader);
        effects.update(0.05);
        obstacle.set_active(&entity, false);
        entity.set_enabled(false);
        transform.borrow_mut().set_position(&Vec3::new(0., 0., 0.));
        obstacle.sync_lava_move_effects(&entity, &mut effects, &scene, &loader);
        assert_eq!(
            effects.test_root_frames().last().unwrap().1.floats(),
            reset_frame.floats()
        );
        assert!(effects.test_root_frames().all(|(tag, _)| tag.is_none()));
        for _ in 0..120 {
            effects.update(0.05);
        }
        assert_eq!(effects.active_count(), 0);
        assert!(scene.root_entities().is_empty());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_lava04_matches_native_link_to_settlement_trace() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M14/3/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let entry = gob
            .entries
            .iter()
            .find(|e| e.name.to_string().unwrap() == "lava04")
            .unwrap();
        let obstacle = || {
            ObjectObstacle::from_entry(entry, GobObjectType::OBSTACLE)
                .unwrap()
                .into_inner()
        };
        let mut child = obstacle();
        let ObstacleTask::StartPose { pos: low, .. } = child.tasks[0] else {
            panic!("reset pose")
        };
        let entity = CoreEntity::create("lava04".into(), true);
        let ObstacleTask::Move { target: high, .. } = child.tasks[1] else {
            panic!("rise pose")
        };
        let player = Vec3::new(low.x, low.y + (high.y - low.y) / 4., low.z);
        let random = Pal4CrtRandom::new();
        assert!(child.start_program(&entity, &random));

        // Native trace starts with lava04's same-pass visit after lava03's touch.
        let quarter_steps = [0_u8, 0, 0, 1, 2, 3, 4, 4, 3, 2, 1, 0, 0, 0, 0];
        for (i, level) in quarter_steps.into_iter().enumerate() {
            let scan = i + 1;
            assert!(child.advance_tasks(&entity, 0.5, &random).is_empty());
            let y = entity.transform().borrow().position().y;
            let expected = low.y + (high.y - low.y) * f32::from(level) / 4.;
            assert!((y - expected).abs() < 0.001, "pose on scan {scan}");
            let impact = child.apply_player_interaction(&entity, player, 5., 10., 0.5);
            assert!(impact.triggered_effect.is_none());
            assert!(impact.submissions.iter().all(Option::is_none));
            let mut probe = obstacle();
            probe.thrust = 1.;
            let overlap = probe
                .apply_player_interaction(&entity, player, 5., 10., 0.5)
                .triggered_effect
                .is_some();
            assert_eq!(overlap, matches!(scan, 4 | 11), "overlap on scan {scan}");
            assert_eq!(
                child.lava_move_effects.attached.len(),
                match scan {
                    3..=7 => 1,
                    8..=12 => 2,
                    _ => 0,
                },
                "attached roots on scan {scan}"
            );
            assert_eq!(child.running(), scan < 14, "busy on scan {scan}");
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_lava03_scans_both_groups_and_contacts_only_at_the_published_pose() {
        use super::super::world_effect::tests::original_field_fixture;
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};

        let (scene, loader) = original_field_fixture();
        let mut eft = EftCombatPlayer::new_field(scene.clone());
        let read = |block| {
            GobFile::read(&mut std::io::Cursor::new(
                loader
                    .vfs()
                    .read_to_end(&format!("/gamedata/scenedata/M14/{block}/GameObjs.gob"))
                    .unwrap(),
            ))
            .unwrap()
        };
        let gob = read(3);
        let entry = |name| {
            gob.entries
                .iter()
                .find(|e| e.name.to_string().unwrap() == name)
                .unwrap()
        };
        let obstacle = |entry| {
            ObjectObstacle::from_entry(entry, GobObjectType::OBSTACLE)
                .unwrap()
                .into_inner()
        };
        let mut lava = obstacle(entry("lava03"));
        let mut child = obstacle(entry("lava04"));
        let mut contact_control = obstacle(entry("lava03"));
        // The native contact callback has no damage branch for the original zero thrust.
        // Positive thrust on a separate copy makes range entry visible without changing the map.
        contact_control.thrust = 0.5;
        let parent_entity = CoreEntity::create("lava03".into(), true);
        let child_entity = CoreEntity::create("lava04".into(), true);
        let ObstacleTask::StartPose { pos: low, .. } = lava.tasks[0] else {
            panic!("reset pose")
        };
        let ObstacleTask::Move { target: high, .. } = lava.tasks[2] else {
            panic!("rise pose")
        };
        let ObstacleTask::Move { target: bottom, .. } = lava.tasks[4] else {
            panic!("fall pose")
        };
        assert_eq!((low.x, low.z), (high.x, high.z));
        let player = high;
        let edge = Vec3::new(player.x + 60., player.y, player.z);
        let random = Pal4CrtRandom::new();
        random.set_seed_override(Some(1));
        assert!(lava.start(&parent_entity, &random));
        assert!((1.0..=2.0).contains(&lava.sampled_waits[1]));
        assert!((1.0..=2.0).contains(&lava.sampled_waits[5]));
        // Set distinct, exactly representable samples to check both strict expiry boundaries.
        lava.sampled_waits[1] = 1.25;
        lava.sampled_waits[5] = 1.75;
        random.set_seed_override(Some(2));
        let rng_before_cleanup = *random.state();
        let mid_rise = (low.y + high.y) / 2.0;
        let mid_fall = (bottom.y + high.y) / 2.0;

        // delta, owner Y after this scan, attached roots, nested touch, contact-control hit.
        let frames = [
            (0., low.y, 0, false, false),   // reset startup
            (0., low.y, 0, false, false),   // reset update; successor waits
            (0.25, low.y, 0, false, false), // first wait startup
            (1.25, low.y, 0, false, false), // exact duration is not done
            (0.25, low.y, 0, false, false), // wait ends without passing excess to motion
            (0.25, low.y, 1, false, false), // first move startup
            (1., mid_rise, 1, false, false),
            (1., high.y, 1, false, true), // release neither the root nor the nested task yet
            (0.25, high.y, 1, false, false), // task-17 startup
            (0.25, high.y, 1, true, false), // task-17 update, exactly once
            (0.25, high.y, 2, false, false), // descent startup
            (1., mid_fall, 2, false, false),
            (1., bottom.y, 2, false, false),
            (0.25, bottom.y, 2, false, false),
            (1.75, bottom.y, 2, false, false),
            (0.25, bottom.y, 2, false, false), // second wait ends
            (0.25, bottom.y, 2, false, false), // barrier starts
            (0., bottom.y, 2, false, false),   // barrier finishes
            (0., bottom.y, 0, false, false),   // outbound recognized and cleaned up
            (0., bottom.y, 0, false, false),   // first return wait starts
            (1.75, bottom.y, 0, false, false),
            (0.25, bottom.y, 0, false, false),
            (0.25, bottom.y, 1, false, false), // new return handle, not reused
            (1., mid_fall, 1, false, false),
            (1., high.y, 1, false, true),
            (0.25, high.y, 2, false, false), // no second nested touch
            (2., low.y, 2, false, false),
            (0.25, low.y, 2, false, false),
            (1.25, low.y, 2, false, false),
            (0.25, low.y, 2, false, false),
            (0.25, low.y, 2, false, false), // generated reset starts
            (0., low.y, 2, false, false),
            (0.25, low.y, 0, false, false), // cleanup arms primary but leaves return roots bound
        ];
        for (frame, (delta, expected_y, roots, touch, hit)) in frames.into_iter().enumerate() {
            let links = lava.advance_tasks(&parent_entity, delta, &random);
            assert!(lava.running(), "settled early on frame {frame}");
            assert!(
                (parent_entity.transform().borrow().position().y - expected_y).abs() < 0.001,
                "pose on frame {frame}"
            );
            assert_eq!(
                lava.lava_move_effects.attached.len(),
                roots,
                "roots on frame {frame}"
            );
            assert_eq!(
                links,
                if touch { vec!["lava04"] } else { Vec::new() },
                "link on frame {frame}"
            );
            if touch {
                assert!(child.start_program(&child_entity, &random));
            }
            if child.running() {
                assert!(
                    child
                        .advance_tasks(&child_entity, delta, &random)
                        .is_empty()
                );
            }
            if let Some(expected_roots) = match frame {
                11 | 14 => Some(1),
                15 | 20 => Some(2),
                21 => Some(0),
                _ => None,
            } {
                assert!(child.running(), "child settled early on frame {frame}");
                assert_eq!(
                    child.lava_move_effects.attached.len(),
                    expected_roots,
                    "child roots on frame {frame}"
                );
            }
            let authored = lava.apply_player_interaction(&parent_entity, player, 20., 40., delta);
            assert!(
                authored.triggered_effect.is_none(),
                "authored zero thrust on frame {frame}"
            );
            if hit {
                let above = Vec3::new(player.x, player.y + 40., player.z);
                assert!(
                    contact_control
                        .apply_player_interaction(&parent_entity, above, 20., 40., delta)
                        .triggered_effect
                        .is_none(),
                    "vertical equality on frame {frame}"
                );
            }
            let control =
                contact_control.apply_player_interaction(&parent_entity, edge, 20., 40., delta);
            assert_eq!(
                control.triggered_effect.is_some(),
                hit,
                "contact on frame {frame}"
            );
            assert_eq!(
                *random.state() == rng_before_cleanup,
                frame < 32,
                "only cleanup startup should resample waits (frame {frame})"
            );
            lava.sync_lava_move_effects(&parent_entity, &mut eft, &scene, &loader);
            eft.update(delta);
        }
        let scan = lava.lava_scan.as_ref().unwrap();
        assert!(matches!(scan.group, CompoundGroup::Outbound));
        assert_eq!(scan.tasks[0].1.phase, TaskPhase::Waiting);
        assert_eq!(lava.lava_move_effects.retained_return.len(), 2);
        lava.advance_tasks(&parent_entity, 0., &random);
        assert_eq!(
            lava.lava_scan.as_ref().unwrap().tasks[0].1.phase,
            TaskPhase::Running
        );
        assert!(lava.running() && !child.running());
        let retained_tags: Vec<_> = lava
            .lava_move_effects
            .retained_return
            .iter()
            .map(|&id| LavaMoveEffects::tag(&parent_entity, id))
            .collect();
        let mut started_overlap = false;
        let mut drained_return = false;
        for _ in 0..64 {
            lava.advance_tasks(&parent_entity, 0.25, &random);
            lava.sync_lava_move_effects(&parent_entity, &mut eft, &scene, &loader);
            let effects = &lava.lava_move_effects;
            if effects.retained_return.is_empty() {
                assert_eq!(
                    effects.attached.len(),
                    2,
                    "new outbound roots still bound at Task 6"
                );
                assert!(retained_tags.iter().all(|tag| !eft.has_tag(tag)));
                assert!(
                    effects
                        .attached
                        .iter()
                        .all(|&id| { eft.has_tag(&LavaMoveEffects::tag(&parent_entity, id)) })
                );
                assert!(started_overlap);
                drained_return = true;
                break;
            }
            assert!(retained_tags.iter().all(|tag| eft.has_tag(tag)));
            if effects.attached.len() == 2 {
                assert_eq!(
                    eft.test_root_frames()
                        .filter(|(tag, _)| tag.is_some())
                        .count(),
                    4
                );
                started_overlap = true;
            }
            eft.update(0.25);
        }
        assert!(
            drained_return,
            "the next Task 6 must release the retained return roots"
        );

        // M14/1 lava01's final task is mode two. With the barrier's own delay zero
        // it starts on the last wait's finish scan; the standard mode-one variant cannot.
        let gob = read(1);
        for (name, expected) in [
            ("lava01", TaskPhase::Running),
            ("lava02", TaskPhase::Waiting),
        ] {
            let entry = gob
                .entries
                .iter()
                .find(|e| e.name.to_string().unwrap() == name)
                .unwrap();
            let mut lava = obstacle(entry);
            let entity = CoreEntity::create(name.into(), true);
            assert!(lava.start(&entity, &random));
            for _ in 0..15 {
                lava.advance_tasks(&entity, 2.5, &random);
                let scan = lava.lava_scan.as_ref().unwrap();
                if scan.tasks[4].1.phase == TaskPhase::Finished {
                    assert_eq!(scan.tasks[5].1.phase, expected, "{name}");
                    break;
                }
            }
            assert_eq!(
                lava.lava_scan.as_ref().unwrap().tasks[4].1.phase,
                TaskPhase::Finished
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_obstacle_corpus_parses_all_237_entries() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let blocks = [
            ("M10", "1"),
            ("M10", "10"),
            ("M14", "1"),
            ("M14", "3"),
            ("M17", "1"),
            ("M17", "3"),
            ("M17", "5"),
            ("M18", "1"),
            ("Q06", "Q06Q"),
            ("Q06", "Q06QY"),
        ];
        let mut total = 0usize;
        let mut launch_effects = 0;
        let mut saw_direct_thrust = false;
        let mut motion_effects = 0;
        let mut single_projectiles = 0;
        let mut compound_by_block = [0; 2];
        let mut saw_cookie_launcher = false;
        let mut visible_finite_taskless = 0;
        let mut hidden_finite_with_tasks = 0;
        let mut admitted_lava = Vec::new();
        let random = Pal4CrtRandom::new();
        random.set_seed_override(Some(1));
        for (scene, block) in blocks {
            let gob = GobFile::read(&mut std::io::Cursor::new(
                vfs.read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
                    .unwrap(),
            ))
            .unwrap();
            for (i, entry) in gob.entries.iter().enumerate() {
                if gob.header.object_types[i] != GobObjectType::OBSTACLE {
                    continue;
                }
                let name = entry.name.to_string().unwrap_or_default();
                let mut obstacle = ObjectObstacle::from_entry(entry, GobObjectType::OBSTACLE)
                    .unwrap_or_else(|| panic!("failed to parse OBSTACLE {scene}/{block}/{name}"))
                    .into_inner();
                if obstacle.research_count > 0 {
                    if obstacle.self_visible {
                        assert!(obstacle.supports_taskless_touch(), "{scene}/{block}/{name}");
                        visible_finite_taskless += 1;
                    } else {
                        assert!(
                            !obstacle.supports_taskless_touch(),
                            "{scene}/{block}/{name}"
                        );
                        hidden_finite_with_tasks += 1;
                    }
                }
                saw_direct_thrust |= obstacle.apply_direct && obstacle.thrust > 0.0;
                if !obstacle.launch_name.is_empty() && !obstacle.launch_eff.is_empty() {
                    assert_eq!(obstacle.launch_eff, "H_167");
                    launch_effects += 1;
                }
                for task in &obstacle.tasks {
                    if let ObstacleTask::MoveAndSelfRot {
                        effect: Some((effect, -1)),
                        ..
                    } = task
                    {
                        assert_eq!(effect, "H_168");
                        motion_effects += 1;
                    }
                    if obstacle.projectile_scan.is_some() {
                        assert!(matches!(scene, "M17"), "{scene}/{block}/{name}");
                        single_projectiles += 1;
                    }
                    if obstacle.compound_scan.is_some() {
                        let index = match (scene, block) {
                            ("M17", "1") => 0,
                            ("M17", "3") => 1,
                            _ => panic!("unexpected compound obstacle {scene}/{block}/{name}"),
                        };
                        compound_by_block[index] += 1;
                    }
                }
                *random.state() = 0x1234_5678;
                obstacle.sample_launch_interval(&random);
                assert_eq!(*random.state(), 0x0029_e2c0, "{scene}/{block}/{name}");
                if scene == "M14" && block == "3" && name.starts_with("lava") {
                    assert_eq!(
                        obstacle
                            .tasks
                            .iter()
                            .filter(|task| {
                                matches!(
                                    task,
                                    ObstacleTask::Move {
                                        lava_effect: true,
                                        ..
                                    }
                                )
                            })
                            .count(),
                        2,
                        "{name}"
                    );
                    let entity = CoreEntity::create(name.clone(), true);
                    assert!(obstacle.linked_task_program_supported(), "{name}");
                    assert!(obstacle.start(&entity, &random), "{name}");
                    assert!(obstacle.running(), "{name}");
                    admitted_lava.push(name.clone());
                }
                if scene == "M17" && block == "1" && name == "cookie01_1" {
                    saw_cookie_launcher = true;
                    let entity = CoreEntity::create(name, true);
                    let duration = obstacle.launch_countdown.unwrap();
                    assert!(duration > 0.0);
                    assert!(matches!(
                        obstacle.advance_launch(&entity, duration, false),
                        Some(ObstacleLaunch::Effect(name)) if name == "H_167"
                    ));
                    assert!(obstacle.advance_launch(&entity, duration, true).is_none());
                    assert!(matches!(
                        obstacle.advance_launch(&entity, 0.0, false),
                        Some(ObstacleLaunch::Projectile(name, _)) if name == "cookie01_2"
                    ));
                }
                total += 1;
            }
        }
        admitted_lava.sort_unstable();
        assert_eq!(
            admitted_lava,
            [
                "lava01", "lava02", "lava03", "lava04", "lava05", "lava06", "lava07", "lava08"
            ]
        );
        assert_eq!(total, 237);
        assert_eq!(visible_finite_taskless, 109);
        assert_eq!(hidden_finite_with_tasks, 20);
        assert_eq!(launch_effects, 20);
        assert!(saw_direct_thrust);
        assert_eq!(motion_effects, 20);
        assert_eq!(single_projectiles, 20);
        assert_eq!(compound_by_block, [33, 18]);
        assert!(saw_cookie_launcher);
    }
}
