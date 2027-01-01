use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::compat::rw::deferred::RwDeferredEntityExt;
use crosscom::ComRc;
use fileformats::pal4::gob::{
    GobEntry, GobFixedProperty as Fixed, GobGomTaskProperty as Task, GobMachineProperty as Machine,
    GobObjectType, GobProperty,
};
use radiance::{
    audio::{AudioMemorySource, AudioSourceState, Codec},
    comdef::{IArmatureComponentExt, IEntity, IEntityExt, ISceneExt},
    components::audio::AudioSourceComponent,
    components::mesh::skinned_mesh::AnimationState,
    math::{Mat44, Transform, Vec3},
};
use serde::{Deserialize, Serialize};

use crate::scripting::angelscript::{ScriptModule, ScriptVm};

use super::{
    asset_loader::Animation,
    flat_motion::{FlatMotion, FlatMotionProgress},
    native_math::{advance_linear_clock, linear_interpolate},
    object_component::Pal4ObjectComponent,
    obstacle::ObjectObstacle,
    platform_motion::{SequentialMotion, SequentialProgress},
    quake_motion::{QuakeMotion, QuakeMotionProgress},
    random::Pal4CrtRandom,
    scene::{
        TAG_OBJECT, WorldGob, gob_interaction_height_contains, object_armature, object_component,
        play_object_animation,
    },
    vm_context::Pal4VmContext,
};

fn visit_world_gobs(
    objects: Vec<WorldGob>,
    sound_delta_sec: f32,
    mut object_tick: impl FnMut(ComRc<IEntity>),
) {
    for object in objects {
        match object {
            WorldGob::Sound(entity, sound) if entity.enabled() => {
                if sound_delta_sec.is_finite() && sound_delta_sec >= 0.0 {
                    sound
                        .inner::<AudioSourceComponent>()
                        .advance_schedule(sound_delta_sec);
                }
            }
            WorldGob::Object(entity) => object_tick(entity),
            _ => {}
        }
    }
}

pub(crate) struct ScriptObjectMotion {
    start: Vec3,
    target: Vec3,
    duration: f32,
    elapsed: f32,
    completed: Rc<Cell<bool>>,
}

impl ScriptObjectMotion {
    fn new(entity: &ComRc<IEntity>, duration: f32, target: Vec3) -> Option<Self> {
        if !duration.is_finite()
            || duration <= 0.
            || ![target.x, target.y, target.z].iter().all(|v| v.is_finite())
        {
            return None;
        }
        Some(Self {
            start: entity.transform().borrow().position(),
            target,
            duration,
            elapsed: 0.,
            completed: Rc::new(Cell::new(false)),
        })
    }

    fn advance(&mut self, entity: &ComRc<IEntity>, delta_sec: f32, registered: bool) {
        if !registered {
            self.completed.set(true);
            return;
        }
        if self.completed.get() || !delta_sec.is_finite() || delta_sec <= 0. {
            return;
        }
        let done = advance_linear_clock(&mut self.elapsed, self.duration, delta_sec);
        let amount = self.elapsed / self.duration;
        entity
            .transform()
            .borrow_mut()
            .set_position(&linear_interpolate(self.start, self.target, amount));
        entity
            .inner::<radiance::scene::CoreEntity>()
            .mark_deferred_frame();
        self.completed.set(done);
    }
}

impl Drop for ScriptObjectMotion {
    fn drop(&mut self) {
        self.completed.set(true);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct MotionProgress {
    active: bool,
    visible: bool,
    remaining: i32,
    elapsed: Option<f32>,
    #[serde(default)]
    stopped_pose: Option<Mat44>,
    #[serde(default)]
    linear: Option<LinearProgress>,
    #[serde(default)]
    rollback: Option<RollbackProgress>,
    #[serde(default)]
    sequential: Option<SequentialProgress>,
    #[serde(default)]
    quake: Option<QuakeMotionProgress>,
    #[serde(default)]
    flat: Option<FlatMotionProgress>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RollbackProgress {
    phase: RollbackCursor,
    automatic_pending: bool,
    outbound_start: Option<Vec3>,
    return_start: Option<Vec3>,
    outbound_rotation: Option<Vec3>,
    return_rotation: Option<Vec3>,
    pose: Mat44,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum RollbackCursor {
    Idle,
    Outbound([MotionTaskClock; 3]),
    Returning([MotionTaskClock; 3]),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LinearProgress {
    tasks: Option<[MotionTaskClock; 2]>,
    start: Option<Vec3>,
    #[serde(default)]
    rotation: Option<Vec3>,
    pose: Mat44,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(super) enum TaskPhase {
    Waiting,
    Running,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct MotionTaskClock {
    pub phase: TaskPhase,
    pub clock: f32,
    pub elapsed: f32,
    pub finished_at: f32,
}

impl MotionTaskClock {
    pub(super) fn new() -> Self {
        Self {
            phase: TaskPhase::Waiting,
            clock: 0.,
            elapsed: 0.,
            finished_at: 0.,
        }
    }

    pub(super) fn advance(
        &mut self,
        index: usize,
        predecessor: Option<Self>,
        delta: f32,
        wait: f32,
        duration: Option<f32>,
    ) -> Option<MotionTaskEvent> {
        self.clock += delta;
        self.update(
            index,
            delta,
            duration,
            self.ready_mode_one(predecessor, wait),
        )
    }

    pub(super) fn ready_mode_one(&self, predecessor: Option<Self>, wait: f32) -> bool {
        match predecessor {
            None => self.clock >= wait,
            Some(previous) => {
                previous.phase == TaskPhase::Finished
                    && predecessor_delay_ready(self.clock, previous.finished_at, wait)
            }
        }
    }

    pub(super) fn advance_group_relative(
        &mut self,
        index: usize,
        delta: f32,
        wait: f32,
        duration: Option<f32>,
    ) -> Option<MotionTaskEvent> {
        self.clock += delta;
        self.update(index, delta, duration, self.clock >= wait)
    }

    pub(super) fn advance_immediate(
        &mut self,
        index: usize,
        delta: f32,
        duration: Option<f32>,
    ) -> Option<MotionTaskEvent> {
        self.clock += delta;
        self.update(index, delta, duration, true)
    }

    fn update(
        &mut self,
        index: usize,
        delta: f32,
        duration: Option<f32>,
        ready: bool,
    ) -> Option<MotionTaskEvent> {
        match self.phase {
            TaskPhase::Waiting => {
                if ready {
                    self.phase = TaskPhase::Running;
                    return Some(MotionTaskEvent::Started(index));
                }
            }
            TaskPhase::Running => {
                let event = duration.map(|duration| {
                    self.elapsed = (self.elapsed + delta).min(duration);
                    MotionTaskEvent::Moved(self.elapsed)
                });
                if duration.is_none_or(|duration| self.elapsed == duration) {
                    self.finished_at = self.clock;
                    self.phase = TaskPhase::Finished;
                }
                return event;
            }
            TaskPhase::Finished => {}
        }
        None
    }
}

fn predecessor_delay_ready(clock: f32, finished_at: f32, wait: f32) -> bool {
    f64::from(clock) - f64::from(finished_at) > f64::from(wait)
}

#[derive(Clone, Copy)]
pub(super) enum MotionTaskEvent {
    Started(usize),
    Moved(f32),
}

struct MotionTaskGroup<const N: usize = 3> {
    tasks: [MotionTaskClock; N],
    waits: [f32; N],
    movement: usize,
}

impl<const N: usize> MotionTaskGroup<N> {
    fn new(waits: [f32; N], movement: usize) -> Self {
        Self {
            tasks: [MotionTaskClock {
                phase: TaskPhase::Waiting,
                clock: 0.,
                elapsed: 0.,
                finished_at: 0.,
            }; N],
            waits,
            movement,
        }
    }

    fn advance(&mut self, delta_sec: f32, duration: f32) -> ([Option<MotionTaskEvent>; N], bool) {
        let mut events = [None; N];
        let mut finished = true;
        for (index, event) in events.iter_mut().enumerate() {
            if self.tasks[index].phase == TaskPhase::Finished {
                continue;
            }
            finished = false;
            let predecessor = index.checked_sub(1).map(|i| self.tasks[i]);
            *event = self.tasks[index].advance(
                index,
                predecessor,
                delta_sec,
                self.waits[index],
                (index == self.movement).then_some(duration),
            );
        }
        // Native groups recognize completion on the tick after all tasks finish.
        (events, finished)
    }
}

enum RollbackPhase {
    Idle,
    Outbound(MotionTaskGroup),
    Returning(MotionTaskGroup),
}

struct RollbackYaw {
    target: f32,
    reference: Vec3,
    outbound_start: Option<Vec3>,
    return_start: Option<Vec3>,
}

pub(super) fn captured_rotation(matrix: &Mat44, reference: &Vec3) -> Vec3 {
    use std::f32::consts::{FRAC_PI_2, PI};
    let mut rotation = *matrix;
    for column in 0..3 {
        let scale = (0..3)
            .map(|row| matrix[row][column].powi(2))
            .sum::<f32>()
            .sqrt();
        if scale > 0. {
            for row in 0..3 {
                rotation[row][column] /= scale;
            }
        }
    }
    let cos_yaw = rotation[0][0].hypot(rotation[1][0]);
    if cos_yaw < f32::EPSILON * 4. {
        // At the Euler pole, retain the authored-equivalent roll.
        let sign = (-rotation[2][0]).signum();
        let (sin, cos) = reference.z.sin_cos();
        return Vec3::new(
            (sign * (cos * rotation[0][1] + sin * rotation[1][1]))
                .atan2(sign * (cos * rotation[0][2] + sin * rotation[1][2])),
            sign * FRAC_PI_2,
            reference.z,
        );
    }
    let primary = Vec3::new(
        rotation[2][1].atan2(rotation[2][2]),
        (-rotation[2][0]).atan2(cos_yaw),
        rotation[1][0].atan2(rotation[0][0]),
    );
    let alternate = Vec3::new(primary.x + PI, PI - primary.y, primary.z + PI);
    let distance = |rotation: &Vec3| {
        shortest_yaw_delta(reference.x, rotation.x).abs()
            + shortest_yaw_delta(reference.z, rotation.z).abs()
    };
    // Equivalent matrices can encode different yaw arcs; retain the captured
    // pitch/roll branch, including flipped platforms and travel across 90 degrees.
    if distance(&alternate) < distance(&primary) {
        alternate
    } else {
        primary
    }
}

pub(super) fn shortest_yaw_delta(start: f32, target: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    let delta = (target - start) % TAU;
    if delta > PI {
        delta - TAU
    } else if delta < -PI {
        delta + TAU
    } else {
        delta
    }
}

struct RollbackProgram {
    waits: [f32; 3],
    phase: RollbackPhase,
    repeat: bool,
    automatic_pending: bool,
    outbound_start: Option<Vec3>,
    return_start: Option<Vec3>,
    yaw: Option<RollbackYaw>,
}

struct LinearProgram {
    waits: [f32; 2],
    group: Option<MotionTaskGroup<2>>,
    start: Option<Vec3>,
    automatic_pending: bool,
    yaw: Option<LinearYaw>,
}

struct LinearYaw {
    target: f32,
    reference: Vec3,
    start: Option<Vec3>,
}

pub(crate) struct ObjectMotion {
    pub initial_transform: Mat44,
    pub(crate) render_ready: bool,
    target: Vec3,
    duration: f32,
    stored: bool,
    sound: Option<String>,
    sound_source: Option<Box<dyn AudioMemorySource>>,
    rollback: Option<RollbackProgram>,
    linear: Option<LinearProgram>,
    sequential: Option<SequentialMotion>,
    quake: Option<QuakeMotion>,
    flat: Option<FlatMotion>,
    pub progress: MotionProgress,
}

impl ObjectMotion {
    pub(crate) fn is_quake_motion(&self) -> bool {
        self.quake.is_some()
    }

    pub(crate) fn effect_targets(&self) -> Option<&[String]> {
        self.quake
            .as_ref()
            .map(QuakeMotion::targets)
            .filter(|targets| !targets.is_empty())
    }

    pub(crate) fn flat_targets(&self) -> Option<&[String; 3]> {
        self.flat.as_ref().map(FlatMotion::targets)
    }

    pub(crate) fn flat_sounds(&self) -> Option<[&str; 2]> {
        self.flat.as_ref().map(FlatMotion::sounds)
    }

    pub fn from_entry(entry: &GobEntry, kind: u32) -> Option<RefCell<Self>> {
        if let Some(flat) = FlatMotion::from_entry(entry, kind) {
            return Some(RefCell::new(Self::from_flat(entry, flat)));
        }
        if let Some(quake) = QuakeMotion::from_entry(entry, kind) {
            return Some(RefCell::new(Self::from_quake(entry, quake)));
        }
        if let Some(sequential) = SequentialMotion::from_entry(entry, kind) {
            return Some(RefCell::new(Self::from_sequential(entry, kind, sequential)));
        }
        use fileformats::pal4::gob::GobFloatProperty;
        let floating = kind == GobObjectType::FLOAT;
        if !supports_simple_motion_entry(entry, kind, floating) {
            return None;
        }
        let (start, movement, rollback_task) = extract_motion_tasks(entry)?;
        let movement_type = movement.get_property(Task::TYPE)?.value_i32()?;
        let combined = movement_type == 10;
        let rotating = movement_type == 1;
        if !matches!(movement_type, 0 | 1 | 10)
            || (combined && (!floating || rollback_task.is_none()))
            || (rotating && (floating || rollback_task.is_some()))
        {
            return None;
        }
        let (target_properties, effect_property, sound_property, sound_time_property) =
            movement_task_properties(movement_type);
        if floating
            && (entry_integer(entry, GobFloatProperty::TOUCH_TYPE, 1) != 1
                || (rollback_task.is_some()
                    && entry_integer(entry, GobFloatProperty::AUTO_TOUCH, 0) != 1))
        {
            return None;
        }
        let automatic = entry_integer(
            entry,
            if floating {
                GobFloatProperty::AUTO_TOUCH
            } else {
                Machine::AUTO_TOUCH
            },
            0,
        );
        let repeat = entry_integer(entry, Machine::REPEAT, 0);
        if !matches!(automatic, 0 | 1)
            || !matches!(repeat, 0 | 1)
            || (rollback_task.is_none() && (repeat != 0 || (!floating && automatic != 0)))
        {
            return None;
        }
        let all_tasks = [Some(start), Some(movement), rollback_task];
        for task in all_tasks.into_iter().flatten() {
            if task
                .get_property(Task::WAIT_MODE)
                .and_then(GobProperty::value_i32)
                != Some(1)
                || !task_scalar(task, Task::WAIT_TIME).is_some_and(|time| {
                    if rollback_task.is_some() || floating {
                        time >= 0.
                    } else {
                        time == 0.
                    }
                })
            {
                return None;
            }
        }
        if start
            .get_property(Task::TYPE)
            .and_then(GobProperty::value_i32)
            != Some(16)
            || task_scalar(start, Task::EXPT_TIME) != Some(0.)
            || movement
                .get_property(effect_property)
                .and_then(GobProperty::value_string)
                != Some("")
        {
            return None;
        }
        let sound = movement.get_property(sound_property)?.value_string()?;
        if !sound.is_empty()
            && movement
                .get_property(sound_time_property)
                .and_then(GobProperty::value_i32)
                != Some(-1)
        {
            return None;
        }
        let mut rollback = match rollback_task {
            Some(task) => Some(build_rollback_program(
                entry, start, movement, task, sound, floating, combined, repeat, automatic,
            )?),
            None => None,
        };
        let mut linear = if (floating || rotating) && rollback_task.is_none() {
            Some(build_linear_program(
                entry, start, movement, rotating, automatic,
            )?)
        } else {
            None
        };
        let duration = task_scalar(movement, Task::EXPT_TIME).filter(|time| *time > 0.)?;
        let (initial_transform, position, rotation) = initial_motion_pose(entry, start, floating)?;
        let reference = Vec3::new(
            rotation.x.to_radians(),
            rotation.y.to_radians(),
            rotation.z.to_radians(),
        );
        if let Some(yaw) = rollback.as_mut().and_then(|rollback| rollback.yaw.as_mut()) {
            yaw.reference = reference;
        }
        if let Some(yaw) = linear.as_mut().and_then(|linear| linear.yaw.as_mut()) {
            yaw.reference = reference;
        }
        let remaining = if floating {
            -1
        } else {
            entry_integer(entry, Fixed::RESEARCH_NUM, -1)
        };
        Some(RefCell::new(Self {
            initial_transform,
            render_ready: floating || entry_integer(entry, Fixed::CLIP, 0) == 0,
            target: if rotating {
                position
            } else {
                Vec3::new(
                    task_scalar(movement, target_properties[0])?,
                    task_scalar(movement, target_properties[1])?,
                    task_scalar(movement, target_properties[2])?,
                )
            },
            duration,
            stored: entry_integer(entry, Fixed::STORE, 0) != 0,
            sound: (!sound.is_empty()).then(|| sound.to_owned()),
            sound_source: None,
            rollback,
            linear,
            sequential: None,
            quake: None,
            flat: None,
            progress: initial_motion_progress(entry, remaining),
        }))
    }

    fn from_flat(entry: &GobEntry, flat: FlatMotion) -> Self {
        Self {
            initial_transform: flat.initial_transform,
            render_ready: true,
            target: flat.final_target(),
            duration: flat.total_duration(),
            stored: true,
            sound: None,
            sound_source: None,
            rollback: None,
            linear: None,
            sequential: None,
            quake: None,
            flat: Some(flat),
            progress: initial_motion_progress(entry, -1),
        }
    }

    fn from_quake(entry: &GobEntry, quake: QuakeMotion) -> Self {
        Self {
            initial_transform: quake.initial_transform,
            render_ready: true,
            target: quake.target,
            duration: quake.duration,
            stored: true,
            sound: quake.sound.clone(),
            sound_source: None,
            rollback: None,
            linear: None,
            sequential: None,
            quake: Some(quake),
            flat: None,
            progress: initial_motion_progress(entry, -1),
        }
    }

    fn from_sequential(entry: &GobEntry, kind: u32, sequential: SequentialMotion) -> Self {
        Self {
            initial_transform: sequential.initial_transform,
            render_ready: kind == GobObjectType::FLOAT || entry_integer(entry, Fixed::CLIP, 0) == 0,
            target: Transform::from_matrix(sequential.initial_transform).position(),
            duration: 1.,
            stored: sequential.stored,
            sound: sequential.sound.clone(),
            sound_source: None,
            rollback: None,
            linear: None,
            sequential: Some(sequential),
            quake: None,
            flat: None,
            progress: initial_motion_progress(entry, -1),
        }
    }

    fn start(&mut self, entity: &ComRc<IEntity>) -> bool {
        if !self.render_ready || self.progress.remaining == 0 || self.running() {
            return false;
        }
        if self.progress.remaining > 0 {
            self.progress.remaining -= 1;
        }
        self.progress.elapsed = Some(0.);
        self.stop_sound();
        if let Some(flat) = self.flat.as_mut() {
            flat.start();
        } else if let Some(quake) = self.quake.as_mut() {
            quake.start();
        } else if let Some(sequential) = self.sequential.as_mut() {
            sequential.start();
        } else if let Some(rollback) = self.rollback.as_mut() {
            rollback.automatic_pending = false;
            rollback.outbound_start = None;
            rollback.return_start = None;
            if let Some(yaw) = rollback.yaw.as_mut() {
                yaw.outbound_start = None;
                yaw.return_start = None;
            }
            rollback.phase = RollbackPhase::Outbound(MotionTaskGroup::new(rollback.waits, 1));
        } else if let Some(linear) = self.linear.as_mut() {
            linear.automatic_pending = false;
            linear.group = Some(MotionTaskGroup::new(linear.waits, 1));
            linear.start = None;
            if let Some(yaw) = linear.yaw.as_mut() {
                yaw.start = None;
            }
        } else {
            self.apply_pose(entity);
        }
        true
    }

    fn advance(&mut self, entity: &ComRc<IEntity>, delta_sec: f32) {
        if !self.render_ready || !delta_sec.is_finite() || delta_sec <= 0. {
            return;
        }
        if let Some(source) = self.sound_source.as_mut() {
            if !entity.enabled() {
                if source.state() == AudioSourceState::Playing {
                    source.pause();
                }
            } else {
                if source.state() == AudioSourceState::Paused {
                    source.resume();
                }
                source.update();
            }
        }
        if !entity.enabled() {
            return;
        }
        if let Some(flat) = self.flat.as_mut() {
            self.progress.elapsed = flat.advance(entity, delta_sec);
            if !flat.running() {
                self.stop_sound();
            }
            return;
        }
        if let Some(quake) = self.quake.as_mut() {
            quake.advance(entity, delta_sec);
            self.progress.elapsed = quake.elapsed();
            if !quake.sound_ready() {
                self.stop_sound();
            }
            return;
        }
        if let Some(sequential) = self.sequential.as_mut() {
            sequential.advance(entity, delta_sec);
            if !sequential.running() {
                self.stop_sound();
            }
            return;
        }
        if self.rollback.is_some() {
            self.advance_rollback(entity, delta_sec);
            return;
        }
        if self.linear.is_some() {
            self.advance_linear(entity, delta_sec);
            return;
        }
        if let Some(elapsed) = self.progress.elapsed.as_mut() {
            if *elapsed < self.duration {
                *elapsed = (*elapsed + delta_sec).min(self.duration);
                self.apply_position(entity);
                if !self.running() {
                    self.stop_sound();
                }
            }
        }
    }

    fn advance_linear(&mut self, entity: &ComRc<IEntity>, delta_sec: f32) {
        if self.linear.as_ref().unwrap().automatic_pending {
            self.start(entity);
            return;
        }
        let linear = self.linear.as_mut().unwrap();
        let Some(group) = linear.group.as_mut() else {
            return;
        };
        let (events, finished) = group.advance(delta_sec, self.duration);
        if finished {
            linear.group = None;
        }
        for event in events.into_iter().flatten() {
            match event {
                MotionTaskEvent::Started(0) => self.apply_authored_pose(entity),
                MotionTaskEvent::Started(1) => {
                    let transform = entity.transform();
                    let transform = transform.borrow();
                    let linear = self.linear.as_mut().unwrap();
                    linear.start = Some(transform.position());
                    if let Some(yaw) = linear.yaw.as_mut() {
                        yaw.start = Some(captured_rotation(transform.matrix(), &yaw.reference));
                    }
                }
                MotionTaskEvent::Moved(elapsed) => {
                    self.progress.elapsed = Some(elapsed);
                    let linear = self.linear.as_ref().unwrap();
                    if let Some(yaw) = linear.yaw.as_ref() {
                        let start = yaw.start.unwrap();
                        let rotation = Vec3::new(
                            start.x,
                            start.y
                                + shortest_yaw_delta(start.y, yaw.target)
                                    * (elapsed / self.duration),
                            start.z,
                        );
                        let transform = entity.transform();
                        let mut transform = transform.borrow_mut();
                        let scale = |column: usize| {
                            (0..3)
                                .map(|row| transform.matrix()[row][column].powi(2))
                                .sum::<f32>()
                                .sqrt()
                        };
                        let mut pose = Transform::new();
                        pose.rotate_axis_angle_local(&Vec3::BACK, rotation.z)
                            .rotate_axis_angle_local(&Vec3::UP, rotation.y)
                            .rotate_axis_angle_local(&Vec3::EAST, rotation.x)
                            .scale_local(&Vec3::new(scale(0), scale(1), scale(2)))
                            .set_position(&transform.position());
                        transform.set_matrix(*pose.matrix());
                    } else {
                        entity.transform().borrow_mut().set_position(&Vec3::lerp(
                            &linear.start.unwrap(),
                            &self.target,
                            elapsed / self.duration,
                        ));
                    }
                    entity
                        .inner::<radiance::scene::CoreEntity>()
                        .mark_deferred_frame();
                }
                _ => {}
            }
        }
        if finished {
            self.stop_sound();
        }
    }

    fn advance_rollback(&mut self, entity: &ComRc<IEntity>, delta_sec: f32) {
        if self.rollback.as_ref().unwrap().automatic_pending {
            self.rollback.as_mut().unwrap().automatic_pending = false;
            self.start(entity);
            return;
        }
        let rollback = self.rollback.as_mut().unwrap();
        let returning = matches!(rollback.phase, RollbackPhase::Returning(_));
        let (events, finished) = match &mut rollback.phase {
            RollbackPhase::Idle => return,
            RollbackPhase::Outbound(group) | RollbackPhase::Returning(group) => {
                group.advance(delta_sec, self.duration)
            }
        };
        if finished {
            if returning {
                rollback.phase = RollbackPhase::Idle;
                rollback.automatic_pending = rollback.repeat;
            } else {
                // Task 6 recursively queues move-back, start-pose and cleanup tasks.
                rollback.phase = RollbackPhase::Returning(MotionTaskGroup::new(
                    [rollback.waits[1], rollback.waits[0], 0.],
                    0,
                ));
            }
        }
        for event in events.into_iter().flatten() {
            match event {
                MotionTaskEvent::Started(index) if index == usize::from(returning) => {
                    self.progress.elapsed = Some(0.);
                    self.apply_authored_pose(entity);
                }
                MotionTaskEvent::Moved(elapsed) => {
                    self.progress.elapsed = Some(if returning {
                        self.duration - elapsed
                    } else {
                        elapsed
                    });
                    let rollback = self.rollback.as_ref().unwrap();
                    let start = if returning {
                        rollback.return_start.unwrap()
                    } else {
                        rollback.outbound_start.unwrap()
                    };
                    let target = if returning {
                        rollback.outbound_start.unwrap()
                    } else {
                        self.target
                    };
                    let amount = elapsed / self.duration;
                    let rotation = rollback.yaw.as_ref().map(|yaw| {
                        let (start, target) = if returning {
                            (
                                yaw.return_start.as_ref().unwrap(),
                                yaw.outbound_start.as_ref().unwrap().y,
                            )
                        } else {
                            (yaw.outbound_start.as_ref().unwrap(), yaw.target)
                        };
                        Vec3::new(
                            start.x,
                            start.y + shortest_yaw_delta(start.y, target) * amount,
                            start.z,
                        )
                    });
                    let transform = entity.transform();
                    let mut transform = transform.borrow_mut();
                    if let Some(rotation) = rotation {
                        let scale = Vec3::new(
                            (0..3)
                                .map(|row| transform.matrix()[row][0].powi(2))
                                .sum::<f32>()
                                .sqrt(),
                            (0..3)
                                .map(|row| transform.matrix()[row][1].powi(2))
                                .sum::<f32>()
                                .sqrt(),
                            (0..3)
                                .map(|row| transform.matrix()[row][2].powi(2))
                                .sum::<f32>()
                                .sqrt(),
                        );
                        let mut pose = Transform::new();
                        pose.rotate_axis_angle_local(&Vec3::BACK, rotation.z)
                            .rotate_axis_angle_local(&Vec3::UP, rotation.y)
                            .rotate_axis_angle_local(&Vec3::EAST, rotation.x)
                            .scale_local(&scale);
                        transform.set_matrix(*pose.matrix());
                    }
                    transform.set_position(&Vec3::lerp(&start, &target, amount));
                    entity
                        .inner::<radiance::scene::CoreEntity>()
                        .mark_deferred_frame();
                }
                MotionTaskEvent::Started(index) if index == usize::from(!returning) => {
                    let rollback = self.rollback.as_mut().unwrap();
                    let start = entity.transform().borrow().position();
                    if returning {
                        rollback.return_start = Some(start);
                    } else {
                        rollback.outbound_start = Some(start);
                    }
                    if let Some(yaw) = rollback.yaw.as_mut() {
                        let rotation =
                            captured_rotation(entity.transform().borrow().matrix(), &yaw.reference);
                        if returning {
                            yaw.return_start = Some(rotation);
                        } else {
                            yaw.outbound_start = Some(rotation);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn platform_yaw(&self, entity: &ComRc<IEntity>) -> Option<f32> {
        if let Some(sequential) = &self.sequential {
            return Some(sequential.yaw(entity));
        }
        let yaw = self.rollback.as_ref()?.yaw.as_ref()?;
        Some(captured_rotation(entity.transform().borrow().matrix(), &yaw.reference).y)
    }

    fn apply_authored_pose(&self, entity: &ComRc<IEntity>) {
        apply_task_start_pose(entity, self.initial_transform);
    }

    fn apply_pose(&self, entity: &ComRc<IEntity>) {
        entity
            .transform()
            .borrow_mut()
            .set_matrix(self.initial_transform);
        entity
            .inner::<radiance::scene::CoreEntity>()
            .mark_deferred_frame();
        self.apply_position(entity);
    }

    fn apply_position(&self, entity: &ComRc<IEntity>) {
        if let Some(elapsed) = self.progress.elapsed {
            let amount = (elapsed / self.duration).clamp(0., 1.);
            let start = Transform::from_matrix(self.initial_transform).position();
            let position = Vec3::new(
                start.x * (1. - amount) + self.target.x * amount,
                start.y * (1. - amount) + self.target.y * amount,
                start.z * (1. - amount) + self.target.z * amount,
            );
            entity.transform().borrow_mut().set_position(&position);
            entity
                .inner::<radiance::scene::CoreEntity>()
                .mark_deferred_frame();
        }
    }

    fn snapshot(&self, entity: &ComRc<IEntity>) -> MotionProgress {
        let mut progress = self.progress.clone();
        progress.active = object_component(entity).map_or_else(
            || entity.enabled(),
            |component| component.inner::<Pal4ObjectComponent>().active.get(),
        );
        progress.visible = entity.visible();
        progress.stopped_pose = (self.sequential.is_none()
            && self.quake.is_none()
            && self.flat.is_none()
            && self.linear.is_none()
            && self.rollback.is_none()
            && progress.elapsed.is_none())
        .then(|| *entity.transform().borrow().matrix());
        progress.sequential = self
            .sequential
            .as_ref()
            .map(|motion| motion.snapshot(entity));
        progress.quake = self.quake.as_ref().map(|motion| motion.snapshot(entity));
        progress.flat = self.flat.as_ref().map(|motion| motion.snapshot(entity));
        progress.linear = self.linear.as_ref().map(|linear| LinearProgress {
            tasks: linear.group.as_ref().map(|group| group.tasks),
            start: linear.start,
            rotation: linear.yaw.as_ref().and_then(|yaw| yaw.start),
            pose: *entity.transform().borrow().matrix(),
        });
        progress.rollback = self.rollback.as_ref().map(|rollback| RollbackProgress {
            phase: match &rollback.phase {
                RollbackPhase::Idle => RollbackCursor::Idle,
                RollbackPhase::Outbound(group) => RollbackCursor::Outbound(group.tasks),
                RollbackPhase::Returning(group) => RollbackCursor::Returning(group.tasks),
            },
            automatic_pending: rollback.automatic_pending,
            outbound_start: rollback.outbound_start,
            return_start: rollback.return_start,
            outbound_rotation: rollback.yaw.as_ref().and_then(|yaw| yaw.outbound_start),
            return_rotation: rollback.yaw.as_ref().and_then(|yaw| yaw.return_start),
            pose: *entity.transform().borrow().matrix(),
        });
        progress
    }

    fn restore(&mut self, entity: &ComRc<IEntity>, progress: MotionProgress) -> bool {
        let active = progress.active;
        let visible = progress.visible;
        if !self.restore_motion(entity, progress) {
            return false;
        }
        if let Some(component) = object_component(entity) {
            component.inner::<Pal4ObjectComponent>().active.set(active);
        }
        entity.set_enabled(active);
        entity.set_visible(visible);
        true
    }

    fn restore_motion(&mut self, entity: &ComRc<IEntity>, mut progress: MotionProgress) -> bool {
        if !self.render_ready {
            return false;
        }
        if progress.stopped_pose.is_some_and(|pose| {
            self.sequential.is_some()
                || self.quake.is_some()
                || self.flat.is_some()
                || self.linear.is_some()
                || self.rollback.is_some()
                || progress.elapsed.is_some()
                || pose
                    .floats()
                    .iter()
                    .flatten()
                    .any(|value| !value.is_finite())
        }) {
            return false;
        }
        if let Some(flat) = self.flat.as_mut() {
            let Some(saved) = progress.flat.take() else {
                return false;
            };
            if progress.remaining != -1
                || progress.linear.is_some()
                || progress.rollback.is_some()
                || progress.sequential.is_some()
                || progress.quake.is_some()
                || progress.elapsed != saved.elapsed()
                || !flat.restore(entity, saved)
            {
                return false;
            }
            self.stop_sound();
            self.progress = progress;
            return true;
        }
        if let Some(quake) = self.quake.as_mut() {
            let Some(saved) = progress.quake.take() else {
                return false;
            };
            if progress.remaining != -1
                || progress.linear.is_some()
                || progress.rollback.is_some()
                || progress.sequential.is_some()
                || progress.elapsed != saved.elapsed()
                || !quake.restore(entity, saved)
            {
                return false;
            }
            self.stop_sound();
            self.progress = progress;
            return true;
        }
        if let Some(sequential) = self.sequential.as_mut() {
            let Some(saved) = progress.sequential.take() else {
                return false;
            };
            if !sequential.restore(entity, saved) {
                return false;
            }
            self.progress = progress;
            return true;
        }
        if let Some(time) = progress.elapsed {
            if !time.is_finite()
                || ((self.linear.is_some() || self.rollback.is_some())
                    && (time < 0. || time > self.duration))
            {
                return false;
            }
            progress.elapsed = Some(time.clamp(0., self.duration));
        }
        if let Some(rollback) = self.rollback.as_mut() {
            let Some(saved) = progress.rollback.take() else {
                return false;
            };
            let finite = |p: Vec3| [p.x, p.y, p.z].iter().all(|v| v.is_finite());
            let captures_valid = saved.outbound_start.is_none_or(finite)
                && saved.return_start.is_none_or(finite)
                && saved.outbound_rotation.is_none_or(finite)
                && saved.return_rotation.is_none_or(finite)
                && if rollback.yaw.is_some() {
                    saved.outbound_start.is_some() == saved.outbound_rotation.is_some()
                        && saved.return_start.is_some() == saved.return_rotation.is_some()
                } else {
                    saved.outbound_rotation.is_none() && saved.return_rotation.is_none()
                }
                && (saved.return_start.is_none() || saved.outbound_start.is_some());
            let clocks_valid = |tasks: &[MotionTaskClock; 3], movement: usize| {
                tasks.iter().enumerate().all(|(index, task)| {
                    [task.clock, task.elapsed, task.finished_at]
                        .iter()
                        .all(|v| v.is_finite() && *v >= 0.)
                        && task.finished_at <= task.clock
                        && task.elapsed <= self.duration
                        && (index == movement || task.elapsed == 0.)
                        && (task.phase != TaskPhase::Waiting
                            || (task.elapsed == 0. && task.finished_at == 0.))
                        && (task.phase != TaskPhase::Running || task.finished_at == 0.)
                        && (task.phase != TaskPhase::Finished
                            || index != movement
                            || task.elapsed == self.duration)
                        && (index == 0
                            || task.phase == TaskPhase::Waiting
                            || tasks[index - 1].phase == TaskPhase::Finished)
                })
            };
            let phase_valid = match &saved.phase {
                RollbackCursor::Idle => true,
                RollbackCursor::Outbound(tasks) => {
                    !saved.automatic_pending
                        && clocks_valid(tasks, 1)
                        && (tasks[1].phase == TaskPhase::Waiting || saved.outbound_start.is_some())
                }
                RollbackCursor::Returning(tasks) => {
                    !saved.automatic_pending
                        && clocks_valid(tasks, 0)
                        && saved.outbound_start.is_some()
                        && (tasks[0].phase == TaskPhase::Waiting || saved.return_start.is_some())
                }
            };
            if !captures_valid
                || !phase_valid
                || !saved.pose.floats().iter().flatten().all(|v| v.is_finite())
            {
                return false;
            }
            rollback.phase = match saved.phase {
                RollbackCursor::Idle => RollbackPhase::Idle,
                RollbackCursor::Outbound(tasks) => RollbackPhase::Outbound(MotionTaskGroup {
                    tasks,
                    waits: rollback.waits,
                    movement: 1,
                }),
                RollbackCursor::Returning(tasks) => RollbackPhase::Returning(MotionTaskGroup {
                    tasks,
                    waits: [rollback.waits[1], rollback.waits[0], 0.],
                    movement: 0,
                }),
            };
            rollback.automatic_pending = saved.automatic_pending;
            rollback.outbound_start = saved.outbound_start;
            rollback.return_start = saved.return_start;
            if let Some(yaw) = rollback.yaw.as_mut() {
                yaw.outbound_start = saved.outbound_rotation;
                yaw.return_start = saved.return_rotation;
            }
            entity.transform().borrow_mut().set_matrix(saved.pose);
            entity
                .inner::<radiance::scene::CoreEntity>()
                .mark_deferred_frame();
            self.progress = progress;
        } else if let Some(linear) = self.linear.as_mut() {
            let Some(saved) = progress.linear.take() else {
                return false;
            };
            if !saved.pose.floats().iter().flatten().all(|v| v.is_finite())
                || saved
                    .start
                    .is_some_and(|p| ![p.x, p.y, p.z].iter().all(|v| v.is_finite()))
                || saved
                    .rotation
                    .is_some_and(|p| ![p.x, p.y, p.z].iter().all(|v| v.is_finite()))
                || (linear.yaw.is_some() && saved.start.is_some() != saved.rotation.is_some())
                || (linear.yaw.is_none() && saved.rotation.is_some())
                || saved.tasks.is_some_and(|tasks| {
                    tasks.iter().any(|task| {
                        ![task.clock, task.elapsed, task.finished_at]
                            .iter()
                            .all(|v| v.is_finite() && *v >= 0.)
                            || task.elapsed > self.duration
                            || task.finished_at > task.clock
                    }) || (tasks[1].phase != TaskPhase::Waiting
                        && (saved.start.is_none() || tasks[0].phase != TaskPhase::Finished))
                })
            {
                return false;
            }
            linear.group = saved.tasks.map(|tasks| MotionTaskGroup {
                tasks,
                waits: linear.waits,
                movement: 1,
            });
            linear.start = saved.start;
            if let Some(yaw) = linear.yaw.as_mut() {
                yaw.start = saved.rotation;
            }
            linear.automatic_pending = false;
            entity.transform().borrow_mut().set_matrix(saved.pose);
            entity
                .inner::<radiance::scene::CoreEntity>()
                .mark_deferred_frame();
            self.progress = progress;
        } else {
            let stopped_pose = progress.stopped_pose.take();
            self.progress = progress;
            if let Some(pose) = stopped_pose {
                entity.transform().borrow_mut().set_matrix(pose);
                entity
                    .inner::<radiance::scene::CoreEntity>()
                    .mark_deferred_frame();
            } else {
                self.apply_pose(entity);
            }
        }
        true
    }

    fn sound_ready(&self) -> bool {
        self.running()
            && self.quake.as_ref().is_none_or(QuakeMotion::sound_ready)
            && self
                .sequential
                .as_ref()
                .is_none_or(SequentialMotion::sound_ready)
            && self.linear.as_ref().is_none_or(|linear| {
                linear
                    .group
                    .as_ref()
                    .is_some_and(|group| group.tasks[1].phase != TaskPhase::Waiting)
            })
    }

    pub(crate) fn cancel(&mut self) {
        self.progress.elapsed = None;
        if let Some(flat) = self.flat.as_mut() {
            flat.cancel();
        }
        if let Some(quake) = self.quake.as_mut() {
            quake.cancel();
        }
        if let Some(sequential) = self.sequential.as_mut() {
            sequential.cancel();
        }
        if let Some(rollback) = self.rollback.as_mut() {
            rollback.phase = RollbackPhase::Idle;
            rollback.automatic_pending = false;
            rollback.outbound_start = None;
            rollback.return_start = None;
            if let Some(yaw) = rollback.yaw.as_mut() {
                yaw.outbound_start = None;
                yaw.return_start = None;
            }
        }
        if let Some(linear) = self.linear.as_mut() {
            linear.group = None;
            linear.start = None;
            if let Some(yaw) = linear.yaw.as_mut() {
                yaw.start = None;
            }
            linear.automatic_pending = false;
        }
        self.stop_sound();
    }

    pub(crate) fn set_active(&mut self, entity: &ComRc<IEntity>, active: bool, automatic: bool) {
        self.cancel();
        if active && automatic {
            self.start(entity);
        }
    }

    fn running(&self) -> bool {
        if !self.render_ready {
            return false;
        }
        if let Some(flat) = &self.flat {
            return flat.running();
        }
        if let Some(quake) = &self.quake {
            return quake.running();
        }
        if let Some(sequential) = &self.sequential {
            return sequential.running();
        }
        if let Some(rollback) = &self.rollback {
            return !matches!(rollback.phase, RollbackPhase::Idle);
        }
        if let Some(linear) = &self.linear {
            return linear.group.is_some();
        }
        self.progress
            .elapsed
            .is_some_and(|time| time < self.duration)
    }

    pub(crate) fn stop_sound(&mut self) {
        if let Some(mut source) = self.sound_source.take() {
            source.stop();
            log::debug!(
                "PAL4 motion sound stopped: {}",
                self.sound.as_deref().unwrap_or("")
            );
        }
    }
}

impl Drop for ObjectMotion {
    fn drop(&mut self) {
        self.stop_sound();
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum SwitchPhase {
    Idle,
    ScriptStart,
    ScriptRetire(f32),
    ActionPending { clock: f32, finished_at: f32 },
    Animation(f32),
    Delay { clock: f32, finished_at: f32 },
    LinkReady,
    Target,
}

#[derive(Debug, PartialEq, Eq)]
enum SwitchEvent {
    RunCallback,
    PlayHandle,
    TouchTarget,
}

pub(crate) struct ObjectLinks {
    targets: Vec<(String, f32)>,
    clocks: Option<Vec<MotionTaskClock>>,
    automatic_pending: bool,
    pub(crate) render_ready: bool,
}

impl ObjectLinks {
    pub(crate) fn from_entry(entry: &GobEntry, kind: u32) -> Option<RefCell<Self>> {
        let integer = |name, default| {
            entry
                .get_property(name)
                .or_else(|| entry.get_parameter(name))
                .and_then(GobProperty::value_i32)
                .unwrap_or(default)
        };
        let valid_kind = match kind {
            GobObjectType::FLOAT => {
                super::platforms::supported_metadata(entry)
                    && integer(fileformats::pal4::gob::GobFloatProperty::AUTO_TOUCH, 0) == 1
                    && integer(fileformats::pal4::gob::GobFloatProperty::TOUCH_TYPE, 1) == 1
            }
            GobObjectType::MACHINE => integer(Machine::AUTO_TOUCH, 0) == 1,
            _ => false,
        };
        if !valid_kind
            || integer(Machine::REPEAT, 0) != 0
            || integer(Fixed::STORE, 0) != 0
            || integer(Fixed::RESEARCH_NUM, -1) != -1
            || integer(Fixed::VALIDFOR, -1) != -1
            || integer(Fixed::MARKER, 0) != 0
            || integer(Fixed::HIDE, 0) != 0
            || !matches!(integer(Fixed::CLIP, 0), 0 | 1)
            || !matches!(integer(Fixed::AUTO_DISAPPEAR, 0), 0 | 1)
        {
            return None;
        }
        let mut targets = Vec::new();
        for property in &entry.parameters {
            let GobProperty::GobPropertyObjectArray(array) = property else {
                continue;
            };
            if property.name() == Machine::CONDITION {
                if array.0.iter().any(|condition| {
                    condition
                        .get_property(Machine::PROPID)
                        .and_then(GobProperty::value_i32)
                        .is_some_and(|id| id >= 0)
                }) {
                    return None;
                }
            } else if property.name().starts_with(Machine::TASK_LIST_PREFIX) {
                for task in &array.0 {
                    if task.get_property(Task::TYPE)?.value_i32()? != 17
                        || task.get_property(Task::WAIT_MODE)?.value_i32()? != 1
                        || task.get_property(Task::TOUCH_OTHER_WAIT)?.value_i32()? != 0
                    {
                        return None;
                    }
                    let wait = task.get_property(Task::WAIT_TIME)?.value_f32()?;
                    let duration = task.get_property(Task::EXPT_TIME)?.value_f32()?;
                    let target = task.get_property(Task::TOUCH_OTHER_NAME)?.value_string()?;
                    if target.is_empty()
                        || !wait.is_finite()
                        || wait < 0.
                        || !duration.is_finite()
                        || duration < 0.
                    {
                        return None;
                    }
                    targets.push((target.to_owned(), wait));
                }
            }
        }
        if targets.is_empty() {
            return None;
        }
        Some(RefCell::new(Self {
            targets,
            clocks: None,
            automatic_pending: true,
            render_ready: integer(Fixed::CLIP, 0) == 0,
        }))
    }

    fn start(&mut self) -> bool {
        if !self.render_ready || self.clocks.is_some() {
            return false;
        }
        self.prepare_loader_start();
        true
    }

    pub(super) fn prepare_loader_start(&mut self) {
        self.automatic_pending = false;
        self.clocks = Some(vec![MotionTaskClock::new(); self.targets.len()]);
    }

    fn advance(&mut self, delta: f32) -> Vec<String> {
        if !delta.is_finite() || delta <= 0. || !self.render_ready {
            return Vec::new();
        }
        if self.automatic_pending {
            self.start();
            return Vec::new();
        }
        let Some(clocks) = self.clocks.as_mut() else {
            return Vec::new();
        };
        let mut targets = Vec::new();
        let mut finished = true;
        for index in 0..clocks.len() {
            if clocks[index].phase == TaskPhase::Finished {
                continue;
            }
            finished = false;
            // Native task17 dispatches once on its first update, not its start.
            if clocks[index].phase == TaskPhase::Running {
                targets.push(self.targets[index].0.clone());
            }
            let previous = index.checked_sub(1).map(|i| clocks[i]);
            clocks[index].advance(index, previous, delta, self.targets[index].1, None);
        }
        if finished {
            self.clocks = None;
        }
        targets
    }

    fn advance_supported(
        &mut self,
        scene: &ComRc<radiance::comdef::IScene>,
        delta_sec: f32,
    ) -> Vec<String> {
        if !self.targets_supported(scene) {
            return Vec::new();
        }
        self.advance(delta_sec)
    }

    pub(crate) fn targets_supported(&self, scene: &ComRc<radiance::comdef::IScene>) -> bool {
        fn target_supported(
            name: &str,
            entities: &[ComRc<IEntity>],
            parents: &mut Vec<*const std::ffi::c_void>,
        ) -> bool {
            entities
                .iter()
                .find(|entity| entity.name() == name)
                .is_some_and(|entity| {
                    object_component(entity).is_some_and(|component| {
                        let component = component.inner::<Pal4ObjectComponent>();
                        component.object_type() == GobObjectType::GENERIC
                            || component.continuous_rotation.is_some()
                            || component.obstacle.as_ref().is_some_and(|obstacle| {
                                let id = entity.ptr_value();
                                if parents.contains(&id) {
                                    return false;
                                }
                                let obstacle = obstacle.borrow();
                                if !obstacle.linked_task_program_supported() {
                                    return false;
                                }
                                let mut children = obstacle.lava_link_targets().peekable();
                                if children.peek().is_none() {
                                    return true;
                                }
                                parents.push(id);
                                let supported = children
                                    .all(|child| target_supported(child, entities, parents));
                                parents.pop();
                                supported
                            })
                            || (component
                                .motion
                                .as_ref()
                                .is_some_and(|motion| motion.borrow().render_ready)
                                && (component.object_type() != GobObjectType::FLOAT
                                    || component.platform.get()))
                    })
                })
        }

        let entities = scene.find_entities_by_tag(TAG_OBJECT);
        let mut parents = Vec::new();
        self.targets
            .iter()
            .all(|(name, _)| target_supported(name, &entities, &mut parents))
    }

    pub(crate) fn cancel(&mut self) {
        self.clocks = None;
        self.automatic_pending = false;
    }

    pub(crate) fn set_active(&mut self, active: bool) {
        self.cancel();
        if active {
            self.start();
        }
    }
}

pub(crate) struct ObjectSwitch {
    script: String,
    action: String,
    target: String,
    delay: f32,
    wait_target: bool,
    remaining: i32,
    phase: SwitchPhase,
    handle_clip: Option<Animation>,
}

#[derive(Clone, Debug, PartialEq)]
enum TimerAction {
    Script(String),
    Activate(String),
}

pub(crate) fn activation_target(entity: &ComRc<IEntity>) -> bool {
    flag_activation_target(entity)
        || object_component(entity).is_some_and(|component| {
            let component = component.inner::<Pal4ObjectComponent>();
            component.static_activation.get() || component.effect.borrow().is_some()
        })
        || object_component(entity).is_some_and(|component| {
            let component = component.inner::<Pal4ObjectComponent>();
            component.object_type() == GobObjectType::FLOAT
                && component.platform.get()
                && component
                    .motion
                    .as_ref()
                    .is_some_and(|motion| motion.borrow().render_ready)
        })
}

pub(crate) fn flag_activation_target(entity: &ComRc<IEntity>) -> bool {
    fn rendered(entity: &ComRc<IEntity>) -> bool {
        use radiance::{comdef::IStaticMeshComponent, components::mesh::StaticMeshComponent};
        entity
            .get_rendering_component()
            .is_some_and(|rendering| !rendering.render_objects().is_empty())
            || entity
                .get_component(IStaticMeshComponent::uuid())
                .is_some_and(|mesh| {
                    mesh.inner::<StaticMeshComponent>()
                        .get_geometries()
                        .iter()
                        .any(|geometry| !geometry.indices.is_empty())
                })
            || entity.children().iter().any(rendered)
    }
    let Some(component) = object_component(entity) else {
        return false;
    };
    let component = component.inner::<Pal4ObjectComponent>();
    let entry = component.entry();
    let hidden_dummy = !entity.visible()
        && entry.flags[0] == 0
        && entry
            .file_name
            .to_string()
            .is_ok_and(|name| name == "JDumy")
        && entry
            .folder
            .to_string()
            .is_ok_and(|folder| folder.eq_ignore_ascii_case("gamedata\\PALObject\\JDumy\\"));
    let integer = |name, default| {
        entry
            .get_property(name)
            .and_then(GobProperty::value_i32)
            .unwrap_or(default)
    };
    component.object_type() == GobObjectType::GENERIC
        && entry.parameters.is_empty()
        && entry
            .research_function
            .to_string()
            .is_ok_and(|name| name.is_empty())
        && (integer(Fixed::STORE, 0) == 0 || (integer(Fixed::STORE, 0) == 1 && hidden_dummy))
        && integer(Fixed::AUTO_DISAPPEAR, 0) == 0
        && integer(Fixed::RESEARCH_NUM, -1) == -1
        && integer(Fixed::MARKER, 0) == 0
        && integer(Fixed::VALIDFOR, -1) == -1
        && (!rendered(entity) || hidden_dummy)
}

pub(crate) fn stored_flag_activation_target(entity: &ComRc<IEntity>) -> bool {
    flag_activation_target(entity)
        && object_component(entity).is_some_and(|component| {
            component
                .inner::<Pal4ObjectComponent>()
                .entry()
                .get_property(Fixed::STORE)
                .and_then(GobProperty::value_i32)
                .unwrap_or(0)
                == 1
        })
}

#[derive(Clone, Debug, PartialEq)]
enum TimerTaskKind {
    Wait { duration: f32, max_duration: f32 },
    Script { func: String },
    Activate { target: String },
}

#[derive(Clone, Debug, PartialEq)]
struct TimerTask {
    kind: TimerTaskKind,
    wait: f32,
}

pub(crate) struct ObjectTimer {
    tasks: Vec<TimerTask>,
    sampled_durations: Vec<f32>,
    stored: bool,
    auto_touch: bool,
    clocks: Option<Vec<MotionTaskClock>>,
    automatic_pending: bool,
    settling: bool,
    pub(crate) render_ready: bool,
    pub(crate) action_ready: bool,
}

impl ObjectTimer {
    pub(crate) fn from_entry(entry: &GobEntry, kind: u32) -> Option<RefCell<Self>> {
        let integer = |name, default| {
            entry
                .get_property(name)
                .or_else(|| entry.get_parameter(name))
                .and_then(GobProperty::value_i32)
                .unwrap_or(default)
        };
        let store = integer(Fixed::STORE, 0);
        let auto_touch = integer(Machine::AUTO_TOUCH, 0);
        if kind != GobObjectType::MACHINE
            || entry.active == 0
            || !entry.research_function.to_string().ok()?.is_empty()
            || !matches!(auto_touch, 0 | 1)
            || integer(Machine::REPEAT, 0) != 1
            || !matches!(store, 0 | 1)
            || integer(Fixed::RESEARCH_NUM, -1) != -1
            || integer(Fixed::AUTO_DISAPPEAR, 0) != 0
            || integer(Fixed::HIDE, 0) != 0
            || integer(Fixed::MARKER, 0) != 0
            || integer(Fixed::VALIDFOR, -1) != -1
            || !matches!(integer(Fixed::CLIP, 0), 0 | 1)
            || entry.parameters.iter().any(|property| {
                property.name().starts_with("PAL4_GAMEOBJECT_float")
                    || property.name() == "PAL4_GameObject-obstacle"
            })
        {
            return None;
        }
        let mut raw_tasks = Vec::new();
        for property in &entry.parameters {
            if let GobProperty::GobPropertyObjectArray(array) = property {
                if property.name() == Machine::CONDITION {
                    if array.0.iter().any(|condition| {
                        condition
                            .get_property(Machine::PROPID)
                            .and_then(GobProperty::value_i32)
                            .is_some_and(|id| id >= 0)
                    }) {
                        return None;
                    }
                } else if property.name().starts_with(Machine::TASK_LIST_PREFIX) {
                    raw_tasks.extend(&array.0);
                }
            }
        }
        if raw_tasks.len() < 2 {
            return None;
        }
        let mut tasks = Vec::with_capacity(raw_tasks.len());
        let mut has_wait = false;
        let mut has_action = false;
        for task in raw_tasks {
            if task.get_property(Task::WAIT_MODE)?.value_i32()? != 1 {
                return None;
            }
            let expt = task.get_property(Task::EXPT_TIME)?.value_f32()?;
            let wait = task.get_property(Task::WAIT_TIME)?.value_f32()?;
            if !wait.is_finite() || wait < 0. || !expt.is_finite() || expt < 0. {
                return None;
            }
            let task_type = task.get_property(Task::TYPE)?.value_i32()?;
            if task_type != 19 && expt != 0. {
                return None;
            }
            let kind = match task_type {
                19 => {
                    let duration = task.get_property(Task::TIME_WAIT_MINVAL)?.value_f32()?;
                    let max_duration = task.get_property(Task::TIME_WAIT_MAXVAL)?.value_f32()?;
                    if !duration.is_finite()
                        || !max_duration.is_finite()
                        || duration < 0.
                        || max_duration < duration
                    {
                        return None;
                    }
                    has_wait = true;
                    TimerTaskKind::Wait {
                        duration,
                        max_duration,
                    }
                }
                2 => {
                    let script_wait = task.get_property(Task::SCRIPT_WAIT)?.value_i32()?;
                    if !matches!(script_wait, 0 | 1) {
                        return None;
                    }
                    let func = task
                        .get_property(Task::SCRIPT_FUNC)?
                        .value_string()?
                        .to_owned();
                    if func.is_empty() {
                        return None;
                    }
                    has_action = true;
                    TimerTaskKind::Script { func }
                }
                15 => {
                    if task.get_property(Task::ACTIVE_OBJECT_CTRL)?.value_i32()? != 1 {
                        return None;
                    }
                    let target = task
                        .get_property(Task::ACTIVE_OBJECT_NAME)?
                        .value_string()?
                        .to_owned();
                    if target.is_empty() {
                        return None;
                    }
                    has_action = true;
                    TimerTaskKind::Activate { target }
                }
                _ => return None,
            };
            tasks.push(TimerTask { kind, wait });
        }
        if !has_wait || !has_action {
            return None;
        }
        let sampled_durations = vec![0.0; tasks.len()];
        Some(RefCell::new(Self {
            tasks,
            sampled_durations,
            stored: store == 1,
            auto_touch: auto_touch == 1,
            clocks: None,
            automatic_pending: auto_touch == 1,
            settling: false,
            render_ready: integer(Fixed::CLIP, 0) == 0,
            action_ready: false,
        }))
    }

    pub(crate) fn action_available(
        &self,
        module: &crate::scripting::angelscript::ScriptModule,
        scene: &ComRc<radiance::comdef::IScene>,
    ) -> bool {
        use crate::scripting::angelscript::{AsInst, disasm};
        let global = super::scripting::create_context();
        self.tasks.iter().all(|task| match &task.kind {
            TimerTaskKind::Wait { .. } => true,
            TimerTaskKind::Activate { target } => scene
                .find_entities_by_tag(TAG_OBJECT)
                .iter()
                .find(|entity| entity.name() == *target)
                .is_some_and(activation_target),
            TimerTaskKind::Script { func, .. } => {
                let Some(function) = module
                    .functions
                    .iter()
                    .find(|function| function.name == *func)
                else {
                    return false;
                };
                disasm(function)
                    .iter()
                    .all(|instruction| match instruction.inst {
                        AsInst::CallSys { function_index } => {
                            let Some(index) = function_index
                                .checked_neg()
                                .and_then(|index| index.checked_sub(1))
                            else {
                                return false;
                            };
                            global
                                .functions()
                                .get(index as usize)
                                .is_some_and(|function| {
                                    matches!(
                                        function.name.as_str(),
                                        "string@"
                                            | "string.operator="
                                            | "string.operator+="
                                            | "string.AddAssignIntToString"
                                            | "giIMMBegin"
                                            | "giIMMEnd"
                                            | "giGetVisibleObject"
                                            | "giGOBReset"
                                            | "giSetObjectVisible"
                                            | "giOBJBlendOut"
                                            | "giOBJBlendIn"
                                            | "giGOBSetPosition"
                                            | "giObjectDoAction"
                                            | "giGOBMovment"
                                            | "giPlayerLock"
                                            | "giPlayerUnLock"
                                            | "giOpenWeather"
                                            | "giCloseWeather"
                                            | "gi2DSoundPlay"
                                            | "gi2DSoundStopID"
                                            | "giWait"
                                            | "giPlayerCurrentDoAction"
                                            | "giPlayerCurrentEndAction"
                                            | "giFlashOutBlack"
                                            | "giFlashInBlack"
                                            | "giPlayerCurrentRandomPosition"
                                            | "giGetRandnum"
                                            | "giPlayerCurrentSetAng"
                                            | "giSetMinimapExpmode"
                                            | "giCameraSetMode"
                                            | "giCameraAutoSeek"
                                            | "giFlushTailYAngle"
                                    )
                                })
                        }
                        AsInst::Call { .. } | AsInst::CallBnd { .. } => false,
                        _ => true,
                    })
            }
        })
    }

    fn start(&mut self, random: &Pal4CrtRandom) -> bool {
        if !self.render_ready || !self.action_ready || self.clocks.is_some() || self.settling {
            return false;
        }
        self.automatic_pending = false;
        self.sampled_durations = self
            .tasks
            .iter()
            .map(|task| match task.kind {
                TimerTaskKind::Wait {
                    duration,
                    max_duration,
                } => random.tick_seeded_range(duration, max_duration),
                _ => 0.0,
            })
            .collect();
        self.clocks = Some(vec![MotionTaskClock::new(); self.tasks.len()]);
        true
    }

    #[cfg(test)]
    fn advance(&mut self, delta: f32) -> Option<TimerAction> {
        self.advance_tasks(delta, &Pal4CrtRandom::new())
            .into_iter()
            .next()
    }

    fn advance_tasks(&mut self, delta: f32, random: &Pal4CrtRandom) -> Vec<TimerAction> {
        if !delta.is_finite() || delta <= 0. || !self.render_ready || !self.action_ready {
            return Vec::new();
        }
        if self.automatic_pending || self.settling {
            self.settling = false;
            self.start(random);
            return Vec::new();
        }
        let Some(clocks) = self.clocks.as_mut() else {
            return Vec::new();
        };
        if clocks
            .iter()
            .all(|clock| clock.phase == TaskPhase::Finished)
        {
            self.clocks = None;
            self.settling = true;
            return Vec::new();
        }
        let mut actions = Vec::new();
        for (index, task) in self.tasks.iter().enumerate() {
            let prev = index.checked_sub(1).map(|p| clocks[p]);
            match &task.kind {
                TimerTaskKind::Wait { duration, .. } => {
                    let target_duration = self
                        .sampled_durations
                        .get(index)
                        .copied()
                        .unwrap_or(*duration);
                    if clocks[index].phase == TaskPhase::Running {
                        clocks[index].clock += delta;
                        clocks[index].elapsed += delta;
                        // Native task19 finishes only after elapsed > sampled duration.
                        if clocks[index].elapsed > target_duration {
                            clocks[index].phase = TaskPhase::Finished;
                            clocks[index].finished_at = clocks[index].clock;
                        }
                    } else if clocks[index].phase == TaskPhase::Waiting {
                        clocks[index].advance(index, prev, delta, task.wait, Some(target_duration));
                    }
                }
                TimerTaskKind::Script { func } => {
                    if clocks[index].phase == TaskPhase::Running {
                        clocks[index].clock += delta;
                        // Native polls the bare group key, not the queued callback's qualified name.
                        clocks[index].phase = TaskPhase::Finished;
                        clocks[index].finished_at = clocks[index].clock;
                    } else if clocks[index].phase == TaskPhase::Waiting
                        && matches!(
                            clocks[index].advance(index, prev, delta, task.wait, None),
                            Some(MotionTaskEvent::Started(_))
                        )
                    {
                        actions.push(TimerAction::Script(func.clone()));
                    }
                }
                TimerTaskKind::Activate { target } => {
                    if clocks[index].phase == TaskPhase::Waiting
                        && matches!(
                            clocks[index].advance(index, prev, delta, task.wait, None),
                            Some(MotionTaskEvent::Started(_))
                        )
                    {
                        // Task15 completes in startup, unlike a nonwaiting script update.
                        clocks[index].phase = TaskPhase::Finished;
                        clocks[index].finished_at = clocks[index].clock;
                        actions.push(TimerAction::Activate(target.clone()));
                    }
                }
            }
        }
        actions
    }

    pub(crate) fn cancel(&mut self) {
        self.clocks = None;
        self.settling = false;
        self.automatic_pending = false;
    }

    pub(crate) fn set_active(&mut self, active: bool) {
        self.cancel();
        self.automatic_pending = active && self.auto_touch;
    }
}

impl ObjectSwitch {
    pub(crate) fn from_entry(entry: &GobEntry, kind: u32) -> Option<RefCell<Self>> {
        let integer = |name, default| {
            entry
                .get_property(name)
                .or_else(|| entry.get_parameter(name))
                .and_then(GobProperty::value_i32)
                .unwrap_or(default)
        };
        if kind != GobObjectType::MACHINE
            || !entry.research_function.to_string().ok()?.is_empty()
            || entry
                .parameters
                .iter()
                .any(|p| p.name().starts_with("PAL4_GAMEOBJECT_float"))
            || integer(Machine::AUTO_TOUCH, 0) != 0
            || integer(Machine::REPEAT, 0) != 0
            || integer(Fixed::STORE, 0) != 0
            || integer(Fixed::RESEARCH_NUM, -1) != 1
            || integer(Fixed::CLIP, 0) != 0
            || integer(Fixed::AUTO_DISAPPEAR, 0) != 0
            || integer(Fixed::VALIDFOR, -1) != -1
            || integer(Fixed::MARKER, 0) != 0
        {
            return None;
        }
        let mut tasks = Vec::new();
        for property in &entry.parameters {
            if let GobProperty::GobPropertyObjectArray(array) = property {
                if property.name() == Machine::CONDITION {
                    if array.0.iter().any(|condition| {
                        condition
                            .get_property(Machine::PROPID)
                            .and_then(GobProperty::value_i32)
                            .is_some_and(|id| id >= 0)
                    }) {
                        return None;
                    }
                } else if property.name().starts_with(Machine::TASK_LIST_PREFIX) {
                    tasks.extend(&array.0);
                }
            }
        }
        let [script, action, linked] = tasks.as_slice() else {
            return None;
        };
        for (task, kind) in [(script, 2), (action, 3), (linked, 17)] {
            if task
                .get_property(Task::TYPE)
                .and_then(GobProperty::value_i32)
                != Some(kind)
                || task
                    .get_property(Task::WAIT_MODE)
                    .and_then(GobProperty::value_i32)
                    != Some(1)
                || task
                    .get_property(Task::EXPT_TIME)
                    .and_then(GobProperty::value_f32)
                    != Some(0.)
            {
                return None;
            }
        }
        if script
            .get_property(Task::SCRIPT_WAIT)
            .and_then(GobProperty::value_i32)
            != Some(0)
            || action
                .get_property(Task::ACTION_TIME)
                .and_then(GobProperty::value_i32)
                != Some(1)
            || [script, action].iter().any(|task| {
                task.get_property(Task::WAIT_TIME)
                    .and_then(GobProperty::value_f32)
                    != Some(0.)
            })
        {
            return None;
        }
        let delay = linked.get_property(Task::WAIT_TIME)?.value_f32()?;
        if !delay.is_finite() || delay < 0. {
            return None;
        }
        let wait_target = match linked.get_property(Task::TOUCH_OTHER_WAIT)?.value_i32()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let script = script.get_property(Task::SCRIPT_FUNC)?.value_string()?;
        let action = action.get_property(Task::ACTION_NAME)?.value_string()?;
        let target = linked
            .get_property(Task::TOUCH_OTHER_NAME)?
            .value_string()?;
        if [script, action, target].iter().any(|name| name.is_empty()) {
            return None;
        }
        Some(RefCell::new(Self {
            script: script.to_owned(),
            action: action.to_owned(),
            target: target.to_owned(),
            delay,
            wait_target,
            remaining: 1,
            phase: SwitchPhase::Idle,
            handle_clip: None,
        }))
    }

    pub(crate) fn available(&self) -> bool {
        self.remaining != 0 && self.phase == SwitchPhase::Idle
    }

    fn can_touch(
        &self,
        entry: &GobEntry,
        entity: &ComRc<IEntity>,
        player_height: Option<(f32, f32)>,
    ) -> bool {
        if entry.active == 0 || !entity.enabled() || !entity.visible() || !self.available() {
            return false;
        }
        let height_limited = entry
            .get_property(Fixed::HEIGHT_LIMIT)
            .and_then(GobProperty::value_i32)
            .unwrap_or(0)
            != 0;
        !height_limited
            || player_height.is_none_or(|(player_y, tolerance)| {
                let object_y = entity.world_transform().position().y;
                gob_interaction_height_contains(player_y, tolerance, object_y)
            })
    }

    fn start(&mut self) -> Option<()> {
        if !self.available() {
            return None;
        }
        self.remaining -= 1;
        self.phase = SwitchPhase::ScriptStart;
        Some(())
    }

    fn advance(
        &mut self,
        delta_sec: f32,
        animation_running: bool,
        target_running: bool,
    ) -> Option<SwitchEvent> {
        if !delta_sec.is_finite() || delta_sec < 0. {
            return None;
        }
        match &mut self.phase {
            SwitchPhase::ScriptStart => {
                self.phase = SwitchPhase::ScriptRetire(delta_sec);
                return Some(SwitchEvent::RunCallback);
            }
            SwitchPhase::ScriptRetire(clock) => {
                let finished_at = *clock + delta_sec;
                self.phase = SwitchPhase::ActionPending {
                    clock: finished_at,
                    finished_at,
                };
            }
            SwitchPhase::ActionPending { clock, finished_at } => {
                *clock += delta_sec;
                if predecessor_delay_ready(*clock, *finished_at, 0.) {
                    self.phase = SwitchPhase::Animation(*clock);
                    return Some(SwitchEvent::PlayHandle);
                }
            }
            SwitchPhase::Animation(clock) => {
                *clock += delta_sec;
                if !animation_running {
                    self.phase = SwitchPhase::Delay {
                        clock: *clock,
                        finished_at: *clock,
                    };
                }
            }
            SwitchPhase::Delay { clock, finished_at } => {
                *clock += delta_sec;
                if predecessor_delay_ready(*clock, *finished_at, self.delay) {
                    self.phase = SwitchPhase::LinkReady;
                }
            }
            SwitchPhase::LinkReady => {
                self.phase = if self.wait_target {
                    SwitchPhase::Target
                } else {
                    SwitchPhase::Idle
                };
                return Some(SwitchEvent::TouchTarget);
            }
            SwitchPhase::Target if !target_running => self.phase = SwitchPhase::Idle,
            _ => {}
        }
        None
    }

    pub(crate) fn cancel(&mut self) {
        self.phase = SwitchPhase::Idle;
        self.handle_clip = None;
    }
}

impl ScriptVm<Pal4VmContext> {
    fn tick_object_links(
        &mut self,
        entity: &ComRc<IEntity>,
        links: &RefCell<ObjectLinks>,
        delta_sec: f32,
    ) {
        let targets = links
            .borrow_mut()
            .advance_supported(&self.vm_context().scene.borrow().scene, delta_sec);
        for target in targets {
            self.touch_named_gob(&target);
            log::debug!("PAL4 linked touch: {} -> {}", entity.name(), target);
        }
    }
}

impl ScriptVm<Pal4VmContext> {
    pub(crate) fn tick_world_gobs(
        &mut self,
        delta_sec: f32,
        sound_delta_sec: f32,
        task_delta_sec: f32,
        script_present: bool,
    ) {
        let valid_world_delta = delta_sec.is_finite() && delta_sec >= 0.0;
        let app = self.vm_context();
        let (objects, module) = {
            let scene = app.scene.borrow();
            // Retail tests arena ready (0x0058e128) before entering the GOB traversal
            // (0x00519930) and EFT manager (0x005199a8).
            if scene.waiting_for_arena_ready {
                return;
            }
            (
                scene.world_gobs.values().cloned().collect(),
                scene.module.clone(),
            )
        };
        let leader = app.session_handle().borrow().state().leader();

        let random = app.loader.crt_random();

        visit_world_gobs(objects, sound_delta_sec, |entity| {
            let Some(component) = object_component(&entity) else {
                return;
            };
            let component = component.inner::<Pal4ObjectComponent>();
            if valid_world_delta
                && component.platform.get()
                && let Some(motion) = component.ordered_float_motion()
            {
                let app = self.vm_context_mut();
                let has_rider = app.scene.borrow().snapshot_platform_rider_pose(&entity);
                app.tick_authored_object_motion(&entity, motion, delta_sec);
                if has_rider {
                    app.scene.borrow().carry_platform_rider();
                }
            }
            if entity.enabled() {
                if valid_world_delta && let Some(camera) = &component.camera {
                    camera.advance_settlement();
                }
                if let Some(switch) = &component.switch {
                    self.tick_object_switch(
                        &entity,
                        switch,
                        module.as_ref(),
                        delta_sec,
                        script_present,
                    );
                }
                if let Some(links) = &component.links {
                    self.tick_object_links(&entity, links, delta_sec);
                }
            }
            if valid_world_delta && component.camera.is_some() {
                self.vm_context_mut().tick_object_camera(&entity);
            }
            let Some(obstacle) = &component.obstacle else {
                if let Some(module) = &module {
                    if entity.enabled() {
                        self.tick_platform_script(
                            component,
                            module,
                            task_delta_sec,
                            script_present,
                        );
                        if let Some(timer) = &component.timer {
                            self.tick_timer_task(
                                &entity,
                                timer,
                                module,
                                task_delta_sec,
                                script_present,
                            );
                        }
                    }
                    self.tick_item_activation(
                        &entity,
                        component,
                        module,
                        task_delta_sec,
                        script_present,
                    );
                }
                return;
            };
            let app = self.vm_context_mut();
            let (linked_touches, projectile_settled) = {
                let mut obstacle = obstacle.borrow_mut();
                if !entity.enabled() {
                    app.sync_obstacle_motion_effect(&entity, &mut obstacle);
                    app.sync_lava_move_effects(&entity, &mut obstacle);
                    return;
                }
                if !valid_world_delta {
                    return;
                }
                let was_running = obstacle.running();
                let linked_touches = if obstacle.should_scan_tasks(delta_sec) {
                    app.scene.borrow().advance_obstacle_tasks(
                        &app.loader,
                        &entity,
                        &mut obstacle,
                        delta_sec,
                        &random,
                    )
                } else {
                    Vec::new()
                };
                app.sync_lava_move_effects(&entity, &mut obstacle);
                (
                    linked_touches,
                    was_running && obstacle.projectile_research_settled(),
                )
            };
            if projectile_settled {
                self.finish_gob_research(&entity, component);
            }
            for target in linked_touches {
                self.touch_named_gob(&target);
            }
            let app = self.vm_context_mut();
            if app.player_controller_inactive() {
                return;
            }

            let (player, diameter, game) = {
                let scene = app.scene.borrow();
                (
                    scene.get_player(leader),
                    scene.player_interaction_diameters[leader],
                    scene.game_context.clone(),
                )
            };
            let transform = player.transform();
            let impact = obstacle.borrow_mut().apply_player_interaction(
                &entity,
                transform.borrow().position(),
                diameter * 0.5,
                diameter,
                delta_sec,
            );
            let game = game
                .as_ref()
                .map(|g| g.inner::<super::game_context::Pal4GameContext>());
            let [suction, thrust] = impact.submissions;
            if let (Some(game), Some(step)) = (game, suction) {
                game.submit_obstacle_force(leader, &player, step, delta_sec);
            }
            if let Some(effect) = impact.triggered_effect {
                if effect.eff_type == 3 {
                    if let Some(game) = game {
                        game.apply_obstacle_slow(effect.eff_time);
                    }
                } else {
                    let damage = {
                        let session_handle = app.session_handle();
                        let mut session = session_handle.borrow_mut();
                        let player = session.state_mut().player_mut(leader);
                        app.obstacle_damage
                            .trigger(effect, &mut player.hp, player.max_hp)
                    };
                    app.record_obstacle_damage_label(leader, damage);
                }
            }
            if let (Some(game), Some(step)) = (game, thrust) {
                game.submit_obstacle_force(leader, &player, step, delta_sec);
            }
            app.scene.borrow().advance_obstacle_launch(
                &app.loader,
                &entity,
                obstacle,
                delta_sec,
                &random,
            );
        });

        let app = self.vm_context_mut();
        // The party updates labels after the GOBs but before the controller's DoT scan.
        if valid_world_delta && sound_delta_sec.is_finite() && sound_delta_sec >= 0. {
            app.obstacle_damage_labels
                .retain_mut(|label| label.advance(sound_delta_sec));
        }
        if valid_world_delta && !app.player_controller_inactive() {
            let damage = {
                let session_handle = app.session_handle();
                let mut session = session_handle.borrow_mut();
                let player = session.state_mut().player_mut(leader);
                app.obstacle_damage
                    .advance(delta_sec, &mut player.hp, player.max_hp)
            };
            app.record_obstacle_damage_label(leader, damage);
        }
    }
}

impl Pal4VmContext {
    fn sync_obstacle_motion_effect(
        &mut self,
        entity: &ComRc<IEntity>,
        obstacle: &mut ObjectObstacle,
    ) {
        self.scene
            .borrow()
            .sync_obstacle_task_effect(&self.loader, entity, obstacle);
    }

    pub(crate) fn move_script_object(
        &self,
        name: &str,
        duration: f32,
        target: Vec3,
    ) -> Option<Rc<Cell<bool>>> {
        let entity = self.scene.borrow().get_object(name)?;
        let component = object_component(&entity)?;
        let component = component.inner::<Pal4ObjectComponent>();
        if !component.active.get() {
            log::debug!("giGOBMovment: object {name:?} is not registered");
            return None;
        }
        let motion = ScriptObjectMotion::new(&entity, duration, target)?;
        let completed = motion.completed.clone();
        *component.script_motion.borrow_mut() = Some(motion);
        Some(completed)
    }

    pub(crate) fn start_object_switch(&mut self, entity: &ComRc<IEntity>) -> Option<()> {
        let leader = self.session_handle().borrow().state().leader();
        let player_height = {
            let scene = self.scene.borrow();
            (
                scene.get_player(leader).world_transform().position().y,
                scene.player_interaction_diameters[leader],
            )
        };
        self.admit_object_switch(entity, Some(player_height))
    }

    fn admit_object_switch(
        &mut self,
        entity: &ComRc<IEntity>,
        player_height: Option<(f32, f32)>,
    ) -> Option<()> {
        let component = object_component(entity)?;
        let component = component.inner::<Pal4ObjectComponent>();
        let switch = component.switch.as_ref()?;
        let mut switch = switch.borrow_mut();
        if !switch.can_touch(component.entry(), entity, player_height) {
            return None;
        }
        let module = self.scene.borrow().module.clone()?;
        if !module
            .borrow()
            .functions
            .iter()
            .any(|function| function.name.as_str() == switch.script.as_str())
        {
            return None;
        }
        let target = self.scene.borrow().get_object(&switch.target)?;
        if !object_component(&target)
            .is_some_and(|c| c.inner::<Pal4ObjectComponent>().motion.is_some())
        {
            return None;
        }
        let animation = match self
            .loader
            .load_object_animation(&component.folder(), &switch.action)
        {
            Ok(animation) => animation,
            Err(error) => {
                log::warn!("PAL4 switch animation '{}': {error:#}", switch.action);
                return None;
            }
        };
        if object_armature(entity).is_none() {
            log::warn!("PAL4 switch '{}' has no armature", entity.name());
            return None;
        }
        switch.start()?;
        switch.handle_clip = Some(animation);
        log::debug!(
            "PAL4 switch started: {} -> {}",
            entity.name(),
            switch.target
        );
        Some(())
    }
}

impl ScriptVm<Pal4VmContext> {
    fn tick_object_switch(
        &mut self,
        entity: &ComRc<IEntity>,
        switch: &RefCell<ObjectSwitch>,
        module: Option<&Rc<RefCell<ScriptModule>>>,
        delta_sec: f32,
        script_present: bool,
    ) {
        let mut switch = switch.borrow_mut();
        if switch.phase == SwitchPhase::Idle {
            return;
        }
        let target_running = switch.phase == SwitchPhase::Target
            && self
                .vm_context()
                .scene
                .borrow()
                .get_object(&switch.target)
                .is_some_and(|target| {
                    target.enabled()
                        && object_component(&target).is_some_and(|c| {
                            c.inner::<Pal4ObjectComponent>()
                                .motion
                                .as_ref()
                                .is_some_and(|motion| motion.borrow().running())
                        })
                });
        let animation_running = object_armature(entity)
            .is_some_and(|armature| armature.animation_state() == AnimationState::Playing);
        match switch.advance(delta_sec, animation_running, target_running) {
            Some(SwitchEvent::RunCallback) => {
                let Some(module) = module else {
                    log::warn!("PAL4 switch '{}' lost its script module", entity.name());
                    switch.cancel();
                    return;
                };
                self.start_gob_task_script(module.clone(), &switch.script, script_present);
            }
            Some(SwitchEvent::PlayHandle) => {
                let Some(clip) = switch.handle_clip.take() else {
                    log::warn!("PAL4 switch '{}' lost its handle clip", entity.name());
                    switch.cancel();
                    return;
                };
                if !play_object_animation(entity, clip.keyframes, clip.events, false, true) {
                    switch.cancel();
                }
            }
            Some(SwitchEvent::TouchTarget) => {
                let target = switch.target.clone();
                drop(switch);
                self.touch_named_gob(&target);
                log::debug!("PAL4 switch activated: {} -> {}", entity.name(), target);
            }
            None => {}
        }
    }
}

impl Pal4VmContext {
    pub(crate) fn touch_object_motion(&mut self, name: &str) -> bool {
        let Some(entity) = self.scene.borrow().get_object(name) else {
            return false;
        };
        let Some(component) = object_component(&entity) else {
            return false;
        };
        let component = component.inner::<Pal4ObjectComponent>();
        if component.switch.is_some() {
            return self.admit_object_switch(&entity, None).is_some();
        }
        if component.item_activation.is_some() {
            return self.start_item_activation(&entity);
        }
        if component.quake.is_some() {
            return self.start_object_quake(&entity);
        }
        if component.traversal.is_some() {
            return self.start_traversal_controller(&entity);
        }
        if component.camera.is_some() {
            return self.start_object_camera(&entity);
        }
        if let Some(links) = component.links.as_ref() {
            let mut links = links.borrow_mut();
            return entity.enabled()
                && links.targets_supported(&self.scene.borrow().scene)
                && links.start();
        }
        if let Some(timer) = component.timer.as_ref() {
            let mut timer = timer.borrow_mut();
            return entity.enabled() && timer.start(&self.loader.crt_random());
        }
        if let Some(obstacle) = component.obstacle.as_ref() {
            let mut obstacle = obstacle.borrow_mut();
            let started = entity.enabled() && obstacle.start(&entity, &self.loader.crt_random());
            if started {
                self.sync_obstacle_motion_effect(&entity, &mut obstacle);
            }
            return started;
        }
        if component.object_type() == GobObjectType::FLOAT && !component.platform.get() {
            return false;
        }
        let Some(motion) = component.motion.as_ref() else {
            return false;
        };
        if motion.borrow().quake.is_some() && !self.quake_camera_ready() {
            return false;
        }
        if component.entry().active == 0 || !entity.enabled() {
            return false;
        }
        let started = motion.borrow_mut().start(&entity);
        if started {
            self.start_object_motion_sound(&entity);
        }
        self.persist_object_motion(&entity);
        started
    }

    fn start_flat_motion_sound(&mut self, entity: &ComRc<IEntity>, sound: &str) {
        let component = object_component(entity).unwrap();
        let motion = component
            .inner::<Pal4ObjectComponent>()
            .motion
            .as_ref()
            .unwrap();
        let mut motion = motion.borrow_mut();
        motion.stop_sound();
        if !entity.enabled() {
            return;
        }
        match self.play_sound_internal(sound, Codec::Wav, false) {
            Ok(source) => {
                log::debug!(
                    "PAL4 flat motion sound started: {} ({})",
                    sound,
                    entity.name()
                );
                motion.sound_source = Some(source);
            }
            Err(error) => log::warn!("PAL4 flat motion sound '{}': {error:#}", sound),
        }
    }

    pub(crate) fn start_flat_motion(&mut self, name: &str) -> bool {
        let Some(entity) = self.scene.borrow().get_object(name) else {
            return false;
        };
        if !entity.enabled() {
            return false;
        }
        let Some(component) = object_component(&entity) else {
            return false;
        };
        let component = component.inner::<Pal4ObjectComponent>();
        if !component.platform.get() || !component.active.get() {
            return false;
        }
        let Some(motion) = component.motion.as_ref() else {
            return false;
        };
        let started = {
            let mut motion = motion.borrow_mut();
            motion.flat.is_some() && motion.start(&entity)
        };
        if started {
            self.persist_object_motion(&entity);
            log::debug!("PAL4 flat motion started: {}", entity.name());
        }
        started
    }

    pub(crate) fn object_motion_running(&self, name: &str) -> bool {
        let Some(entity) = self.scene.borrow().get_object(name) else {
            return false;
        };
        object_component(&entity).is_some_and(|component| {
            component
                .inner::<Pal4ObjectComponent>()
                .motion
                .as_ref()
                .is_some_and(|motion| motion.borrow().running())
        })
    }

    fn start_object_motion_sound(&mut self, entity: &ComRc<IEntity>) {
        let component = object_component(entity).unwrap();
        let motion = component
            .inner::<Pal4ObjectComponent>()
            .motion
            .as_ref()
            .unwrap();
        let mut motion = motion.borrow_mut();
        motion.stop_sound();
        if !entity.enabled() || !motion.sound_ready() {
            return;
        }
        let Some(sound) = motion.sound.as_ref() else {
            return;
        };
        match self.play_sound_internal(sound, Codec::Wav, true) {
            Ok(mut source) => {
                log::debug!("PAL4 motion sound started: {} ({})", sound, entity.name());
                if !entity.enabled() {
                    source.pause();
                }
                motion.sound_source = Some(source);
            }
            Err(error) => log::warn!("PAL4 motion sound '{}': {error:#}", sound),
        }
    }

    pub(crate) fn stop_object_motion_sounds(&self) {
        for entity in self.scene.borrow().scene.find_entities_by_tag(TAG_OBJECT) {
            if let Some(component) = object_component(&entity) {
                let component = component.inner::<Pal4ObjectComponent>();
                if let Some(quake) = &component.quake {
                    quake.borrow_mut().stop_sound();
                }
                if let Some(controller) = &component.traversal {
                    controller.borrow_mut().stop_sound();
                }
                if let Some(motion) = component.motion.as_ref() {
                    motion.borrow_mut().stop_sound();
                }
            }
        }
    }

    pub(crate) fn persist_object_motion(&self, entity: &ComRc<IEntity>) {
        let Some(component) = object_component(entity) else {
            return;
        };
        let component = component.inner::<Pal4ObjectComponent>();
        let Some(motion) = component.motion.as_ref() else {
            return;
        };
        let motion = motion.borrow();
        if motion.stored && motion.render_ready {
            let key = self.reward_key(entity);
            self.session_handle()
                .borrow_mut()
                .state_mut()
                .set_object_motion(key, motion.snapshot(entity));
        }
    }

    pub(crate) fn tick_object_motions(&mut self, delta_sec: f32) {
        let entities = self.scene.borrow().scene.find_entities_by_tag(TAG_OBJECT);
        for entity in entities {
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let component = component.inner::<Pal4ObjectComponent>();
            if component.ordered_float_motion().is_none()
                && let Some(motion) = component.motion.as_ref()
            {
                self.tick_authored_object_motion(&entity, motion, delta_sec);
            }
            let mut script_motion = component.script_motion.borrow_mut();
            if let Some(motion) = script_motion.as_mut() {
                motion.advance(&entity, delta_sec, component.active.get());
                if motion.completed.get() {
                    *script_motion = None;
                }
            }
            drop(script_motion);
            self.persist_fixed_platform(&entity);
        }
    }

    fn tick_authored_object_motion(
        &mut self,
        entity: &ComRc<IEntity>,
        motion: &RefCell<ObjectMotion>,
        delta_sec: f32,
    ) {
        let (start_sound, flat_sound, quake_action, activations, deactivations) = {
            let mut motion = motion.borrow_mut();
            let was_ready = motion.sound_ready();
            motion.advance(entity, delta_sec);
            (
                !was_ready && motion.sound_ready(),
                motion.flat.as_mut().and_then(FlatMotion::take_sound),
                motion.quake.as_mut().and_then(QuakeMotion::take_action),
                motion
                    .quake
                    .as_mut()
                    .map(QuakeMotion::take_activations)
                    .unwrap_or_default(),
                motion
                    .flat
                    .as_mut()
                    .map(FlatMotion::take_deactivations)
                    .unwrap_or_default(),
            )
        };
        if let Some(action) = quake_action {
            self.apply_quake_action(action);
        }
        for target in activations {
            self.scene.borrow().enable_object(&target, true);
        }
        for target in deactivations {
            self.activate_object(&target, false);
        }
        if let Some(sound) = flat_sound {
            self.start_flat_motion_sound(entity, &sound);
        } else if start_sound {
            self.start_object_motion_sound(entity);
        }
        self.persist_object_motion(entity);
    }

    pub(crate) fn restore_object_motions(&mut self) {
        let entities = self.scene.borrow().scene.find_entities_by_tag(TAG_OBJECT);
        for entity in entities {
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let component = component.inner::<Pal4ObjectComponent>();
            if component.object_type() == GobObjectType::FLOAT && !component.platform.get() {
                continue;
            }
            let Some(motion) = component.motion.as_ref() else {
                continue;
            };
            if !motion.borrow().render_ready {
                continue;
            }
            let restored = self
                .session_handle()
                .borrow()
                .state()
                .object_motion(&self.reward_key(&entity))
                .cloned();
            let mut motion = motion.borrow_mut();
            if let Some(restored) = restored.filter(|_| motion.stored) {
                if motion.restore(&entity, restored) {
                    let flat_sound = motion.flat.as_mut().and_then(FlatMotion::take_sound);
                    self.scene.borrow().clear_platform_rider_for(&entity);
                    drop(motion);
                    if let Some(sound) = flat_sound {
                        self.start_flat_motion_sound(&entity, &sound);
                    } else {
                        self.start_object_motion_sound(&entity);
                    }
                    continue;
                }
            }
            if entity.enabled()
                && (motion
                    .rollback
                    .as_ref()
                    .is_some_and(|r| r.automatic_pending)
                    || motion
                        .linear
                        .as_ref()
                        .is_some_and(|linear| linear.automatic_pending)
                    || (component.object_type() == GobObjectType::FLOAT
                        && motion
                            .sequential
                            .as_ref()
                            .is_some_and(SequentialMotion::automatic_pending)))
            {
                motion.start(&entity);
            }
        }
    }

    pub(crate) fn persist_flag_activation(&self, entity: &ComRc<IEntity>) {
        if !stored_flag_activation_target(entity) {
            return;
        }
        let Some(component) = object_component(entity) else {
            return;
        };
        let active = component.inner::<Pal4ObjectComponent>().active.get();
        let key = self.reward_key(entity);
        self.session_mut()
            .state_mut()
            .set_flag_activation(key, active);
    }

    pub(crate) fn restore_flag_activations(&self) {
        let scene = self.scene.borrow();
        for entity in scene.object_entities() {
            if !stored_flag_activation_target(&entity) {
                continue;
            }
            if let Some(active) = self
                .persistent_state()
                .flag_activation(&self.reward_key(&entity))
            {
                scene.activate_object_flag(&entity.name(), active);
            }
        }
    }

    pub(crate) fn persist_timer_activation(&self, entity: &ComRc<IEntity>) {
        let Some(component) = object_component(entity) else {
            return;
        };
        let inner = component.inner::<Pal4ObjectComponent>();
        let Some(timer) = inner.timer.as_ref() else {
            return;
        };
        if !timer.borrow().stored {
            return;
        }
        let active = inner.active.get();
        let key = self.reward_key(entity);
        self.session_mut()
            .state_mut()
            .set_timer_activation(key, active);
    }

    pub(crate) fn restore_timer_activations(&self) {
        let scene = self.scene.borrow();
        for entity in scene.object_entities() {
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let Some(timer) = component.inner::<Pal4ObjectComponent>().timer.as_ref() else {
                continue;
            };
            if !timer.borrow().stored {
                continue;
            }
            if let Some(active) = self
                .persistent_state()
                .timer_activation(&self.reward_key(&entity))
            {
                scene.enable_object(&entity.name(), active);
            }
        }
    }
}

impl ScriptVm<Pal4VmContext> {
    fn tick_timer_task(
        &mut self,
        entity: &ComRc<IEntity>,
        timer: &RefCell<ObjectTimer>,
        module: &Rc<RefCell<ScriptModule>>,
        delta_sec: f32,
        script_present: bool,
    ) {
        let random = self.vm_context().loader.crt_random();
        let actions = timer.borrow_mut().advance_tasks(delta_sec, &random);
        for action in actions {
            match action {
                TimerAction::Script(script) => {
                    self.start_gob_task_script(module.clone(), &script, script_present);
                }
                TimerAction::Activate(target) => {
                    if self.vm_context().activate_object(&target, true) {
                        log::debug!("PAL4 timer activation: {} -> {}", entity.name(), target);
                    }
                }
            }
        }
    }
}

fn initial_motion_progress(entry: &GobEntry, remaining: i32) -> MotionProgress {
    MotionProgress {
        active: entry.active != 0,
        visible: !entry.is_initially_hidden(),
        remaining,
        elapsed: None,
        stopped_pose: None,
        linear: None,
        rollback: None,
        sequential: None,
        quake: None,
        flat: None,
    }
}

fn entry_integer(entry: &GobEntry, name: &str, default: i32) -> i32 {
    entry
        .get_property(name)
        .or_else(|| entry.get_parameter(name))
        .and_then(GobProperty::value_i32)
        .unwrap_or(default)
}

fn task_scalar(task: &fileformats::pal4::gob::GobObject, name: &str) -> Option<f32> {
    task.get_property(name)
        .and_then(GobProperty::value_f32)
        .filter(|value| value.is_finite())
}

fn supports_simple_motion_entry(entry: &GobEntry, kind: u32, floating: bool) -> bool {
    let Ok(research_fn) = entry.research_function.to_string() else {
        return false;
    };
    let research_num = entry_integer(entry, Fixed::RESEARCH_NUM, -1);
    let auto_disappear = entry_integer(entry, Fixed::AUTO_DISAPPEAR, 0);
    !((!floating && kind != GobObjectType::MACHINE)
        || !research_fn.is_empty()
        || (!floating
            && entry.parameters.iter().any(|p| {
                p.name().starts_with("PAL4_GAMEOBJECT_float")
                    || p.name() == "PAL4_GameObject-obstacle"
            }))
        || (floating && !super::platforms::supported_metadata(entry))
        || (!floating && !matches!(entry_integer(entry, Fixed::CLIP, 0), 0 | 1))
        || (!floating && auto_disappear != 0 && !(auto_disappear == 1 && research_num == -1))
        || entry_integer(entry, Fixed::VALIDFOR, -1) != -1
        || entry_integer(entry, Fixed::MARKER, 0) != 0)
}

fn extract_motion_tasks(
    entry: &GobEntry,
) -> Option<(
    &fileformats::pal4::gob::GobObject,
    &fileformats::pal4::gob::GobObject,
    Option<&fileformats::pal4::gob::GobObject>,
)> {
    let mut tasks = Vec::new();
    for property in &entry.parameters {
        if let GobProperty::GobPropertyObjectArray(array) = property {
            if property.name() == Machine::CONDITION {
                if array.0.iter().any(|condition| {
                    condition
                        .get_property(Machine::PROPID)
                        .and_then(GobProperty::value_i32)
                        .is_some_and(|id| id >= 0)
                }) {
                    return None;
                }
            } else if property.name().starts_with(Machine::TASK_LIST_PREFIX) {
                tasks.extend(&array.0);
            }
        }
    }
    match tasks.as_slice() {
        [start, movement] => Some((*start, *movement, None)),
        [start, movement, rollback] => Some((*start, *movement, Some(*rollback))),
        _ => None,
    }
}

fn movement_task_properties(
    movement_type: i32,
) -> ([&'static str; 3], &'static str, &'static str, &'static str) {
    if movement_type == 10 {
        (
            [
                Task::MOVMENT_POS_X,
                Task::MOVMENT_POS_Y,
                Task::MOVMENT_POS_Z,
            ],
            Task::MOVMENT_EFFECT_NAME,
            Task::MOVMENT_SOUND_NAME,
            Task::MOVMENT_SOUND_TIME,
        )
    } else if movement_type == 1 {
        (
            [
                Task::ROTATE_TARGET_X,
                Task::ROTATE_TARGET_Y,
                Task::ROTATE_TARGET_Z,
            ],
            Task::ROTATE_EFFECT_NAME,
            Task::ROTATE_SOUND_NAME,
            Task::ROTATE_SOUND_TIME,
        )
    } else {
        (
            [
                Task::MOVE_TARGET_X,
                Task::MOVE_TARGET_Y,
                Task::MOVE_TARGET_Z,
            ],
            Task::MOVE_EFFECT_NAME,
            Task::MOVE_SOUND_NAME,
            Task::MOVE_SOUND_TIME,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn build_rollback_program(
    entry: &GobEntry,
    start: &fileformats::pal4::gob::GobObject,
    movement: &fileformats::pal4::gob::GobObject,
    task: &fileformats::pal4::gob::GobObject,
    sound: &str,
    floating: bool,
    combined: bool,
    repeat: i32,
    automatic: i32,
) -> Option<RollbackProgram> {
    if task
        .get_property(Task::TYPE)
        .and_then(GobProperty::value_i32)
        != Some(6)
        || task_scalar(task, Task::EXPT_TIME) != Some(0.)
        || !sound.is_empty()
        || !matches!(entry_integer(entry, Fixed::STORE, 0), 0 | 1)
        || (floating && !combined && (entry.rotation[0] != 0. || entry.rotation[2] != 0.))
        || (combined && entry.rotation.iter().any(|angle| !angle.is_finite()))
    {
        return None;
    }
    let yaw = if combined {
        task_scalar(movement, Task::MOVMENT_ROT_X)?;
        task_scalar(movement, Task::MOVMENT_ROT_Z)?;
        Some(RollbackYaw {
            target: task_scalar(movement, Task::MOVMENT_ROT_Y)
                .filter(|yaw| (0. ..=360.).contains(yaw))?
                .to_radians(),
            reference: Vec3::new(0., 0., 0.),
            outbound_start: None,
            return_start: None,
        })
    } else {
        None
    };
    Some(RollbackProgram {
        waits: [
            task_scalar(start, Task::WAIT_TIME)?,
            task_scalar(movement, Task::WAIT_TIME)?,
            task_scalar(task, Task::WAIT_TIME)?,
        ],
        phase: RollbackPhase::Idle,
        repeat: repeat != 0,
        automatic_pending: automatic != 0 && entry.active != 0,
        outbound_start: None,
        return_start: None,
        yaw,
    })
}

fn build_linear_program(
    entry: &GobEntry,
    start: &fileformats::pal4::gob::GobObject,
    movement: &fileformats::pal4::gob::GobObject,
    rotating: bool,
    automatic: i32,
) -> Option<LinearProgram> {
    let yaw = if rotating {
        task_scalar(movement, Task::ROTATE_TARGET_X)?;
        task_scalar(movement, Task::ROTATE_TARGET_Z)?;
        Some(LinearYaw {
            target: task_scalar(movement, Task::ROTATE_TARGET_Y)
                .filter(|yaw| (0. ..=360.).contains(yaw))?
                .to_radians(),
            reference: Vec3::new(0., 0., 0.),
            start: None,
        })
    } else {
        None
    };
    Some(LinearProgram {
        waits: [
            task_scalar(start, Task::WAIT_TIME)?,
            task_scalar(movement, Task::WAIT_TIME)?,
        ],
        group: None,
        start: None,
        automatic_pending: automatic != 0 && entry.active != 0,
        yaw,
    })
}

pub(super) fn apply_task_start_pose(entity: &ComRc<IEntity>, mut pose: Mat44) {
    let transform = entity.transform();
    let mut transform = transform.borrow_mut();
    // Task 16 sets position/rotation, not the object's current scale.
    for column in 0..3 {
        let length = |matrix: &Mat44| {
            (0..3)
                .map(|row| matrix[row][column].powi(2))
                .sum::<f32>()
                .sqrt()
        };
        let initial_scale = length(&pose);
        if initial_scale > 0. {
            let ratio = length(transform.matrix()) / initial_scale;
            for row in 0..3 {
                pose[row][column] *= ratio;
            }
        }
    }
    transform.set_matrix(pose);
    entity
        .inner::<radiance::scene::CoreEntity>()
        .mark_deferred_frame();
}

fn initial_motion_pose(
    entry: &GobEntry,
    start: &fileformats::pal4::gob::GobObject,
    floating: bool,
) -> Option<(Mat44, Vec3, Vec3)> {
    let start_scalar = |name| match start.get_property(name) {
        None if floating => Some(0.),
        _ => task_scalar(start, name),
    };
    let position = Vec3::new(
        start_scalar(Task::START_POS_X)?,
        start_scalar(Task::START_POS_Y)?,
        start_scalar(Task::START_POS_Z)?,
    );
    let rotation = Vec3::new(
        start_scalar(Task::START_ROT_X)?,
        start_scalar(Task::START_ROT_Y)?,
        start_scalar(Task::START_ROT_Z)?,
    );
    let scale = entry
        .get_property(Fixed::SCALE)
        .and_then(GobProperty::value_f32)
        .unwrap_or(1.);
    if !scale.is_finite() || scale <= 0. {
        return None;
    }
    let mut transform = Transform::new();
    transform
        .scale_local(&Vec3::new(scale, scale, scale))
        .rotate_axis_angle_local(&Vec3::BACK, rotation.z.to_radians())
        .rotate_axis_angle_local(&Vec3::UP, rotation.y.to_radians())
        .rotate_axis_angle_local(&Vec3::EAST, rotation.x.to_radians())
        .set_position(&position);
    Some((*transform.matrix(), position, rotation))
}

#[cfg(test)]
#[path = "mechanisms_tests.rs"]
mod tests;
