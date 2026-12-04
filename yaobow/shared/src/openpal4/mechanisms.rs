use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;
use fileformats::pal4::gob::{
    GobEntry, GobFixedProperty as Fixed, GobGomTaskProperty as Task, GobMachineProperty as Machine,
    GobObjectType, GobProperty,
};
use radiance::{
    audio::{AudioMemorySource, AudioSourceState, Codec},
    comdef::{IArmatureComponentExt, IEntity, IEntityExt, ISceneExt},
    components::mesh::skinned_mesh::AnimationState,
    math::{Mat44, Transform, Vec3},
};
use serde::{Deserialize, Serialize};

use super::{
    object_component::Pal4ObjectComponent,
    platform_motion::{SequentialMotion, SequentialProgress},
    quake_motion::{QuakeMotion, QuakeMotionProgress},
    scene::{TAG_OBJECT, object_armature, object_component, play_object_animation},
    vm_context::Pal4VmContext,
};

pub(crate) struct ScriptObjectMotion {
    start: Vec3,
    target: Vec3,
    duration: f32,
    elapsed: f32,
    completed: Rc<Cell<bool>>,
}

impl ScriptObjectMotion {
    fn new(entity: &ComRc<IEntity>, duration: f32, target: Vec3) -> Option<Self> {
        if !entity.enabled()
            || !duration.is_finite()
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

    fn advance(&mut self, entity: &ComRc<IEntity>, delta_sec: f32) {
        if !entity.enabled() {
            self.completed.set(true);
            return;
        }
        if self.completed.get() || !delta_sec.is_finite() || delta_sec <= 0. {
            return;
        }
        self.elapsed = (self.elapsed + delta_sec).min(self.duration);
        let amount = self.elapsed / self.duration;
        entity.transform().borrow_mut().set_position(&Vec3::new(
            self.start.x * (1. - amount) + self.target.x * amount,
            self.start.y * (1. - amount) + self.target.y * amount,
            self.start.z * (1. - amount) + self.target.z * amount,
        ));
        self.completed.set(self.elapsed == self.duration);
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
        let ready = predecessor.is_none_or(|previous| {
            previous.phase == TaskPhase::Finished && self.clock - previous.finished_at > wait
        }) && (predecessor.is_some() || self.clock > wait);
        self.update(index, delta, duration, ready)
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
    pub progress: MotionProgress,
}

impl ObjectMotion {
    pub(crate) fn is_quake_motion(&self) -> bool {
        self.quake.is_some()
    }

    pub fn from_entry(entry: &GobEntry, kind: u32) -> Option<RefCell<Self>> {
        if let Some(quake) = QuakeMotion::from_entry(entry, kind) {
            return Some(RefCell::new(Self {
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
                progress: MotionProgress {
                    active: entry.active != 0,
                    visible: !entry.is_initially_hidden(),
                    remaining: -1,
                    elapsed: None,
                    stopped_pose: None,
                    linear: None,
                    rollback: None,
                    sequential: None,
                    quake: None,
                },
            }));
        }
        if let Some(sequential) = SequentialMotion::from_entry(entry, kind) {
            return Some(RefCell::new(Self {
                initial_transform: sequential.initial_transform,
                render_ready: kind == GobObjectType::FLOAT
                    || entry
                        .get_property(Fixed::CLIP)
                        .or_else(|| entry.get_parameter(Fixed::CLIP))
                        .and_then(GobProperty::value_i32)
                        .unwrap_or(0)
                        == 0,
                target: Transform::from_matrix(sequential.initial_transform).position(),
                duration: 1.,
                stored: sequential.stored,
                sound: sequential.sound.clone(),
                sound_source: None,
                rollback: None,
                linear: None,
                sequential: Some(sequential),
                quake: None,
                progress: MotionProgress {
                    active: entry.active != 0,
                    visible: !entry.is_initially_hidden(),
                    remaining: -1,
                    elapsed: None,
                    stopped_pose: None,
                    linear: None,
                    rollback: None,
                    sequential: None,
                    quake: None,
                },
            }));
        }
        use fileformats::pal4::gob::GobFloatProperty;
        let floating = kind == GobObjectType::FLOAT;
        let integer = |name, default| {
            entry
                .get_property(name)
                .or_else(|| entry.get_parameter(name))
                .and_then(GobProperty::value_i32)
                .unwrap_or(default)
        };
        if (!floating && kind != GobObjectType::MACHINE)
            || !entry.research_function.to_string().ok()?.is_empty()
            || (!floating
                && entry
                    .parameters
                    .iter()
                    .any(|p| p.name().starts_with("PAL4_GAMEOBJECT_float")))
            || (floating && !super::platforms::supported_metadata(entry))
            || (!floating && integer(Fixed::CLIP, 0) != 0)
            || (!floating && integer(Fixed::AUTO_DISAPPEAR, 0) != 0)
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
        let (start, movement, rollback_task) = match tasks.as_slice() {
            [start, movement] => (*start, *movement, None),
            [start, movement, rollback] => (*start, *movement, Some(*rollback)),
            _ => return None,
        };
        let movement_type = movement.get_property(Task::TYPE)?.value_i32()?;
        let combined = movement_type == 10;
        let rotating = movement_type == 1;
        if !matches!(movement_type, 0 | 1 | 10)
            || (combined && (!floating || rollback_task.is_none()))
            || (rotating && (floating || rollback_task.is_some()))
        {
            return None;
        }
        let (target_properties, effect_property, sound_property, sound_time_property) = if combined
        {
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
        } else if rotating {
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
        };
        if floating
            && (integer(GobFloatProperty::TOUCH_TYPE, 1) != 1
                || (rollback_task.is_some() && integer(GobFloatProperty::AUTO_TOUCH, 0) != 1))
        {
            return None;
        }
        let automatic = integer(
            if floating {
                GobFloatProperty::AUTO_TOUCH
            } else {
                Machine::AUTO_TOUCH
            },
            0,
        );
        let repeat = integer(Machine::REPEAT, 0);
        if !matches!(automatic, 0 | 1)
            || !matches!(repeat, 0 | 1)
            || (rollback_task.is_none() && (repeat != 0 || (!floating && automatic != 0)))
        {
            return None;
        }
        let scalar = |task: &fileformats::pal4::gob::GobObject, name| {
            task.get_property(name)
                .and_then(GobProperty::value_f32)
                .filter(|value| value.is_finite())
        };
        for task in tasks {
            if task
                .get_property(Task::WAIT_MODE)
                .and_then(GobProperty::value_i32)
                != Some(1)
                || !scalar(task, Task::WAIT_TIME).is_some_and(|time| {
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
            || scalar(start, Task::EXPT_TIME) != Some(0.)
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
        let mut rollback = if let Some(task) = rollback_task {
            if task
                .get_property(Task::TYPE)
                .and_then(GobProperty::value_i32)
                != Some(6)
                || scalar(task, Task::EXPT_TIME) != Some(0.)
                || !sound.is_empty()
                || (integer(Fixed::STORE, 0) != 0 && !(floating && combined))
                || (floating && !combined && (entry.rotation[0] != 0. || entry.rotation[2] != 0.))
                || (combined && entry.rotation.iter().any(|angle| !angle.is_finite()))
            {
                return None;
            }
            Some(RollbackProgram {
                waits: [
                    scalar(start, Task::WAIT_TIME)?,
                    scalar(movement, Task::WAIT_TIME)?,
                    scalar(task, Task::WAIT_TIME)?,
                ],
                phase: RollbackPhase::Idle,
                repeat: repeat != 0,
                automatic_pending: automatic != 0 && entry.active != 0,
                outbound_start: None,
                return_start: None,
                yaw: if combined {
                    scalar(movement, Task::MOVMENT_ROT_X)?;
                    scalar(movement, Task::MOVMENT_ROT_Z)?;
                    Some(RollbackYaw {
                        target: scalar(movement, Task::MOVMENT_ROT_Y)
                            .filter(|yaw| (0. ..=360.).contains(yaw))?
                            .to_radians(),
                        reference: Vec3::new(0., 0., 0.),
                        outbound_start: None,
                        return_start: None,
                    })
                } else {
                    None
                },
            })
        } else {
            None
        };
        let mut linear = if (floating || rotating) && rollback_task.is_none() {
            Some(LinearProgram {
                waits: [
                    scalar(start, Task::WAIT_TIME)?,
                    scalar(movement, Task::WAIT_TIME)?,
                ],
                group: None,
                start: None,
                automatic_pending: automatic != 0 && entry.active != 0,
                yaw: if rotating {
                    scalar(movement, Task::ROTATE_TARGET_X)?;
                    scalar(movement, Task::ROTATE_TARGET_Z)?;
                    Some(LinearYaw {
                        target: scalar(movement, Task::ROTATE_TARGET_Y)
                            .filter(|yaw| (0. ..=360.).contains(yaw))?
                            .to_radians(),
                        reference: Vec3::new(0., 0., 0.),
                        start: None,
                    })
                } else {
                    None
                },
            })
        } else {
            None
        };
        let duration = scalar(movement, Task::EXPT_TIME).filter(|time| *time > 0.)?;
        let start_scalar = |name| match start.get_property(name) {
            None if floating => Some(0.),
            _ => scalar(start, name),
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
        if let Some(yaw) = rollback.as_mut().and_then(|rollback| rollback.yaw.as_mut()) {
            yaw.reference = Vec3::new(
                rotation.x.to_radians(),
                rotation.y.to_radians(),
                rotation.z.to_radians(),
            );
        }
        if let Some(yaw) = linear.as_mut().and_then(|linear| linear.yaw.as_mut()) {
            yaw.reference = Vec3::new(
                rotation.x.to_radians(),
                rotation.y.to_radians(),
                rotation.z.to_radians(),
            );
        }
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
        Some(RefCell::new(Self {
            initial_transform: *transform.matrix(),
            render_ready: true,
            target: if rotating {
                position
            } else {
                Vec3::new(
                    scalar(movement, target_properties[0])?,
                    scalar(movement, target_properties[1])?,
                    scalar(movement, target_properties[2])?,
                )
            },
            duration,
            stored: integer(Fixed::STORE, 0) != 0,
            sound: (!sound.is_empty()).then(|| sound.to_owned()),
            sound_source: None,
            rollback,
            linear,
            sequential: None,
            quake: None,
            progress: MotionProgress {
                active: entry.active != 0,
                visible: !entry.is_initially_hidden(),
                remaining: if floating {
                    -1
                } else {
                    integer(Fixed::RESEARCH_NUM, -1)
                },
                elapsed: None,
                stopped_pose: None,
                linear: None,
                rollback: None,
                sequential: None,
                quake: None,
            },
        }))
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
        if let Some(quake) = self.quake.as_mut() {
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
        let transform = entity.transform();
        let mut transform = transform.borrow_mut();
        let mut pose = self.initial_transform;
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
    }

    fn apply_pose(&self, entity: &ComRc<IEntity>) {
        entity
            .transform()
            .borrow_mut()
            .set_matrix(self.initial_transform);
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
            && self.linear.is_none()
            && self.rollback.is_none()
            && progress.elapsed.is_none())
        .then(|| *entity.transform().borrow().matrix());
        progress.sequential = self
            .sequential
            .as_ref()
            .map(|motion| motion.snapshot(entity));
        progress.quake = self.quake.as_ref().map(|motion| motion.snapshot(entity));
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
                && (rollback.yaw.is_none()
                    || (saved.outbound_start.is_some() == saved.outbound_rotation.is_some()
                        && saved.return_start.is_some() == saved.return_rotation.is_some()))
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
            self.progress = progress;
        } else {
            let stopped_pose = progress.stopped_pose.take();
            self.progress = progress;
            if let Some(pose) = stopped_pose {
                entity.transform().borrow_mut().set_matrix(pose);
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
    Animation,
    Delay(f32),
    Target,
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
        if kind != GobObjectType::FLOAT
            || !super::platforms::supported_metadata(entry)
            || integer(fileformats::pal4::gob::GobFloatProperty::AUTO_TOUCH, 0) != 1
            || integer(fileformats::pal4::gob::GobFloatProperty::TOUCH_TYPE, 1) != 1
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
        self.automatic_pending = false;
        self.clocks = Some(vec![MotionTaskClock::new(); self.targets.len()]);
        true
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

    pub(crate) fn targets_supported(&self, scene: &ComRc<radiance::comdef::IScene>) -> bool {
        use radiance::scene::ISceneExt;
        let entities = scene.find_entities_by_tag(TAG_OBJECT);
        self.targets.iter().all(|(name, _)| {
            entities
                .iter()
                .find(|entity| entity.name() == *name)
                .is_some_and(|entity| {
                    object_component(entity).is_some_and(|component| {
                        let component = component.inner::<Pal4ObjectComponent>();
                        component.continuous_rotation.is_some()
                            || (component
                                .motion
                                .as_ref()
                                .is_some_and(|motion| motion.borrow().render_ready)
                                && (component.object_type() != GobObjectType::FLOAT
                                    || component.platform.get()))
                    })
                })
        })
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
        && integer(Fixed::STORE, 0) == 0
        && integer(Fixed::AUTO_DISAPPEAR, 0) == 0
        && integer(Fixed::RESEARCH_NUM, -1) == -1
        && integer(Fixed::MARKER, 0) == 0
        && integer(Fixed::VALIDFOR, -1) == -1
        && (!rendered(entity) || hidden_dummy)
}

pub(crate) struct ObjectTimer {
    action: TimerAction,
    duration: f32,
    waits: [f32; 2],
    clocks: Option<[MotionTaskClock; 2]>,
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
        if kind != GobObjectType::MACHINE
            || entry.active == 0
            || !entry.research_function.to_string().ok()?.is_empty()
            || integer(Machine::AUTO_TOUCH, 0) != 1
            || integer(Machine::REPEAT, 0) != 1
            || integer(Fixed::STORE, 0) != 0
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
        let [timer, next] = tasks.as_slice() else {
            return None;
        };
        let kind = next.get_property(Task::TYPE)?.value_i32()?;
        let action = match kind {
            2 if next.get_property(Task::SCRIPT_WAIT)?.value_i32()? == 0 => TimerAction::Script(
                next.get_property(Task::SCRIPT_FUNC)?
                    .value_string()?
                    .to_owned(),
            ),
            15 if next.get_property(Task::ACTIVE_OBJECT_CTRL)?.value_i32()? == 1 => {
                TimerAction::Activate(
                    next.get_property(Task::ACTIVE_OBJECT_NAME)?
                        .value_string()?
                        .to_owned(),
                )
            }
            _ => return None,
        };
        if match &action {
            TimerAction::Script(name) | TimerAction::Activate(name) => name.is_empty(),
        } {
            return None;
        }
        let mut waits = [0.; 2];
        for (index, (task, kind)) in [(timer, 19), (next, kind)].into_iter().enumerate() {
            if task.get_property(Task::TYPE)?.value_i32()? != kind
                || task.get_property(Task::WAIT_MODE)?.value_i32()? != 1
                || task.get_property(Task::EXPT_TIME)?.value_f32()? != 0.
            {
                return None;
            }
            waits[index] = task.get_property(Task::WAIT_TIME)?.value_f32()?;
            if !waits[index].is_finite() || waits[index] < 0. {
                return None;
            }
        }
        let duration = timer.get_property(Task::TIME_WAIT_MINVAL)?.value_f32()?;
        if !duration.is_finite()
            || duration < 0.
            || timer.get_property(Task::TIME_WAIT_MAXVAL)?.value_f32()? != duration
        {
            return None;
        }
        Some(RefCell::new(Self {
            action,
            duration,
            waits,
            clocks: None,
            automatic_pending: true,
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
        let script = match &self.action {
            TimerAction::Activate(name) => {
                return scene
                    .find_entities_by_tag(TAG_OBJECT)
                    .iter()
                    .find(|entity| entity.name() == *name)
                    .is_some_and(activation_target);
            }
            TimerAction::Script(name) => name,
        };
        let Some(function) = module
            .functions
            .iter()
            .find(|function| function.name == *script)
        else {
            return false;
        };
        let global = super::scripting::create_context();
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
                            )
                        })
                }
                AsInst::Call { .. } | AsInst::CallBnd { .. } => false,
                _ => true,
            })
    }

    fn start(&mut self) -> bool {
        if !self.render_ready || !self.action_ready || self.clocks.is_some() || self.settling {
            return false;
        }
        self.automatic_pending = false;
        self.clocks = Some([MotionTaskClock::new(); 2]);
        true
    }

    fn advance(&mut self, delta: f32) -> Option<TimerAction> {
        if !delta.is_finite() || delta <= 0. || !self.render_ready || !self.action_ready {
            return None;
        }
        if self.automatic_pending || self.settling {
            self.settling = false;
            self.start();
            return None;
        }
        let clocks = self.clocks.as_mut()?;
        if clocks
            .iter()
            .all(|clock| clock.phase == TaskPhase::Finished)
        {
            self.clocks = None;
            self.settling = true;
            return None;
        }
        if clocks[0].phase == TaskPhase::Running {
            clocks[0].clock += delta;
            clocks[0].elapsed += delta;
            // Native task19 finishes only after elapsed > sampled duration.
            if clocks[0].elapsed > self.duration {
                clocks[0].phase = TaskPhase::Finished;
                clocks[0].finished_at = clocks[0].clock;
            }
        } else if clocks[0].phase == TaskPhase::Waiting {
            clocks[0].advance(0, None, delta, self.waits[0], Some(self.duration));
        }
        if clocks[1].phase != TaskPhase::Finished
            && matches!(
                clocks[1].advance(1, Some(clocks[0]), delta, self.waits[1], None),
                Some(MotionTaskEvent::Started(_))
            )
        {
            if matches!(self.action, TimerAction::Activate(_)) {
                // Task15 completes in startup, unlike a nonwaiting script update.
                clocks[1].phase = TaskPhase::Finished;
                clocks[1].finished_at = clocks[1].clock;
            }
            return Some(self.action.clone());
        }
        None
    }

    pub(crate) fn cancel(&mut self) {
        self.clocks = None;
        self.settling = false;
        self.automatic_pending = false;
    }

    pub(crate) fn set_active(&mut self, active: bool) {
        self.cancel();
        self.automatic_pending = active;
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
        }))
    }

    pub(crate) fn available(&self) -> bool {
        self.remaining != 0 && self.phase == SwitchPhase::Idle
    }

    fn start(&mut self) -> Option<String> {
        if !self.available() {
            return None;
        }
        self.remaining -= 1;
        self.phase = SwitchPhase::Animation;
        Some(self.script.clone())
    }

    fn advance(&mut self, delta_sec: f32, animation_running: bool, target_running: bool) -> bool {
        if !delta_sec.is_finite() || delta_sec <= 0. {
            return false;
        }
        match &mut self.phase {
            SwitchPhase::Animation if !animation_running => self.phase = SwitchPhase::Delay(0.),
            SwitchPhase::Delay(elapsed) => {
                *elapsed += delta_sec;
                // Mode 1's predecessor-relative delay is strictly greater than the authored time.
                if *elapsed > self.delay {
                    self.phase = if self.wait_target {
                        SwitchPhase::Target
                    } else {
                        SwitchPhase::Idle
                    };
                    return true;
                }
            }
            SwitchPhase::Target if !target_running => self.phase = SwitchPhase::Idle,
            _ => {}
        }
        false
    }

    pub(crate) fn cancel(&mut self) {
        self.phase = SwitchPhase::Idle;
    }
}

impl Pal4VmContext {
    pub(crate) fn tick_object_links(&mut self, delta_sec: f32) {
        let entities = self.scene.borrow().scene.find_entities_by_tag(TAG_OBJECT);
        for entity in entities {
            if !entity.enabled() {
                continue;
            }
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let Some(links) = component.inner::<Pal4ObjectComponent>().links.as_ref() else {
                continue;
            };
            let targets = {
                let mut links = links.borrow_mut();
                if !links.targets_supported(&self.scene.borrow().scene) {
                    continue;
                }
                links.advance(delta_sec)
            };
            for target in targets {
                self.touch_object_motion(&target);
                log::debug!("PAL4 linked touch: {} -> {}", entity.name(), target);
            }
        }
    }

    pub(crate) fn move_script_object(
        &self,
        name: &str,
        duration: f32,
        target: Vec3,
    ) -> Option<Rc<Cell<bool>>> {
        let entity = self.scene.borrow().get_object(name)?;
        let component = object_component(&entity)?;
        let motion = ScriptObjectMotion::new(&entity, duration, target)?;
        let completed = motion.completed.clone();
        *component
            .inner::<Pal4ObjectComponent>()
            .script_motion
            .borrow_mut() = Some(motion);
        Some(completed)
    }

    pub(crate) fn start_object_switch(&mut self, entity: &ComRc<IEntity>) -> Option<String> {
        let component = object_component(entity)?;
        let component = component.inner::<Pal4ObjectComponent>();
        let switch = component.switch.as_ref()?;
        let mut switch = switch.borrow_mut();
        if component.entry().active == 0
            || !entity.enabled()
            || !entity.visible()
            || !switch.available()
        {
            return None;
        }
        let height_limited = component
            .entry()
            .get_property(Fixed::HEIGHT_LIMIT)
            .and_then(GobProperty::value_i32)
            .unwrap_or(0)
            != 0;
        if height_limited {
            let leader = self.session_handle().borrow().state().leader();
            let scene = self.scene.borrow();
            let player_y = scene.get_player(leader).world_transform().position().y;
            let object_y = entity.world_transform().position().y;
            let tolerance = scene.player_interaction_diameters[leader];
            if !(object_y > player_y - tolerance && object_y < player_y + tolerance) {
                return None;
            }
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
        if !play_object_animation(entity, animation.keyframes, animation.events, false, true) {
            return None;
        }
        log::debug!(
            "PAL4 switch started: {} -> {}",
            entity.name(),
            switch.target
        );
        switch.start()
    }

    pub(crate) fn tick_object_switches(&mut self, delta_sec: f32) {
        let entities = self.scene.borrow().scene.find_entities_by_tag(TAG_OBJECT);
        for entity in entities {
            if !entity.enabled() {
                continue;
            }
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let Some(switch) = component.inner::<Pal4ObjectComponent>().switch.as_ref() else {
                continue;
            };
            let mut switch = switch.borrow_mut();
            if switch.phase == SwitchPhase::Idle {
                continue;
            }
            let target_running =
                self.scene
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
            let animation_running = object_armature(&entity)
                .is_some_and(|armature| armature.animation_state() == AnimationState::Playing);
            if switch.advance(delta_sec, animation_running, target_running) {
                let target = switch.target.clone();
                drop(switch);
                self.touch_object_motion(&target);
                log::debug!("PAL4 switch activated: {} -> {}", entity.name(), target);
            }
        }
    }

    pub(crate) fn touch_object_motion(&mut self, name: &str) -> bool {
        let Some(entity) = self.scene.borrow().get_object(name) else {
            return false;
        };
        let Some(component) = object_component(&entity) else {
            return false;
        };
        let component = component.inner::<Pal4ObjectComponent>();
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
            return entity.enabled() && timer.start();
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
                if let Some(controller) = &component.inner::<Pal4ObjectComponent>().traversal {
                    controller.borrow_mut().stop_sound();
                }
                if let Some(motion) = component.inner::<Pal4ObjectComponent>().motion.as_ref() {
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
            if component.object_type() != GobObjectType::FLOAT || component.platform.get() {
                if let Some(motion) = component.motion.as_ref() {
                    let (start_sound, quake_action) = {
                        let mut motion = motion.borrow_mut();
                        let was_ready = motion.sound_ready();
                        motion.advance(&entity, delta_sec);
                        (
                            !was_ready && motion.sound_ready(),
                            motion.quake.as_mut().and_then(QuakeMotion::take_action),
                        )
                    };
                    if let Some(action) = quake_action {
                        self.apply_quake_action(action);
                    }
                    if start_sound {
                        self.start_object_motion_sound(&entity);
                    }
                    self.persist_object_motion(&entity);
                }
            }
            let mut script_motion = component.script_motion.borrow_mut();
            if let Some(motion) = script_motion.as_mut() {
                motion.advance(&entity, delta_sec);
                if motion.completed.get() {
                    *script_motion = None;
                }
            }
            drop(script_motion);
            self.persist_fixed_platform(&entity);
        }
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
                    self.scene.borrow().clear_platform_rider_for(&entity);
                    drop(motion);
                    self.start_object_motion_sound(&entity);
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
                        .is_some_and(|linear| linear.automatic_pending))
            {
                motion.start(&entity);
            }
        }
    }
}

impl crate::scripting::angelscript::ScriptVm<Pal4VmContext> {
    pub(crate) fn tick_timer_tasks(&mut self, delta_sec: f32) {
        let (entities, module) = {
            let scene = self.vm_context().scene.borrow();
            (
                scene.scene.find_entities_by_tag(TAG_OBJECT),
                scene.module.clone(),
            )
        };
        let Some(module) = module else { return };
        for entity in entities {
            if !entity.enabled() {
                continue;
            }
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let Some(timer) = component.inner::<Pal4ObjectComponent>().timer.as_ref() else {
                continue;
            };
            let action = {
                let mut timer = timer.borrow_mut();
                timer.advance(delta_sec)
            };
            match action {
                Some(TimerAction::Script(script)) => {
                    self.start_task_script(module.clone(), &script);
                    log::debug!("PAL4 timer script: {} -> {}", entity.name(), script);
                }
                Some(TimerAction::Activate(target)) => {
                    if self.vm_context().activate_object(&target, true) {
                        log::debug!("PAL4 timer activation: {} -> {}", entity.name(), target);
                    }
                }
                None => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn automatic_sequence_render_gate_blocks_start_restore_and_preserves_activation_pose() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/Q04/Q04H/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let index = gob
            .entries
            .iter()
            .position(|entry| entry.name.to_string().unwrap() == "MO001")
            .unwrap();
        let mut motion =
            ObjectMotion::from_entry(&gob.entries[index], gob.header.object_types[index])
                .unwrap()
                .into_inner();
        let entity = CoreEntity::create("MO001".into(), true);
        let pose = *entity.transform().borrow().matrix();
        let saved = motion.snapshot(&entity);
        assert!(!motion.render_ready);
        assert!(!motion.start(&entity));
        motion.advance(&entity, 100.);
        assert!(!motion.running());
        assert_eq!(motion.progress.remaining, -1);
        assert!(!motion.restore(&entity, saved));
        assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
        motion.render_ready = true;
        for _ in 0..5 {
            motion.advance(&entity, 0.1);
        }
        assert!(motion.running());
        let midpoint = *entity.transform().borrow().matrix();
        assert_ne!(midpoint.floats(), motion.initial_transform.floats());
        motion.set_active(&entity, false, true);
        motion.advance(&entity, 100.);
        assert!(!motion.running());
        assert_eq!(
            entity.transform().borrow().matrix().floats(),
            midpoint.floats()
        );
        motion.set_active(&entity, true, true);
        assert_eq!(
            entity.transform().borrow().matrix().floats(),
            midpoint.floats()
        );
        motion.advance(&entity, 0.1);
        for row in 0..4 {
            for column in 0..4 {
                assert!(
                    (entity.transform().borrow().matrix()[row][column]
                        - motion.initial_transform[row][column])
                        .abs()
                        < 0.00001
                );
            }
        }
        motion.cancel();
        motion.advance(&entity, 100.);
        assert!(!motion.running());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_rotation_doors_capture_yaw_preserve_placement_and_restore_every_tick() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M08/1/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        for name in ["door01", "door02"] {
            let index = gob
                .entries
                .iter()
                .position(|entry| entry.name.to_string().unwrap() == name)
                .unwrap();
            let entry = &gob.entries[index];
            let fresh = || {
                ObjectMotion::from_entry(entry, gob.header.object_types[index])
                    .unwrap()
                    .into_inner()
            };
            let mut motion = fresh();
            assert!(motion.stored);
            assert_eq!(motion.duration, 3.);
            assert_eq!(motion.progress.remaining, 1);
            let entity = CoreEntity::create(name.into(), true);
            entity
                .transform()
                .borrow_mut()
                .set_matrix(motion.initial_transform);
            entity
                .transform()
                .borrow_mut()
                .scale_local(&Vec3::new(2., 3., 4.));
            let scales = |matrix: &Mat44| {
                (0..3)
                    .map(|column| {
                        (0..3)
                            .map(|row| matrix[row][column].powi(2))
                            .sum::<f32>()
                            .sqrt()
                    })
                    .collect::<Vec<_>>()
            };
            let expected_scales = scales(entity.transform().borrow().matrix());
            assert!(motion.start(&entity));
            assert!(!motion.start(&entity));
            motion.advance(&entity, 0.25);
            motion.advance(&entity, 0.25);
            let authored = motion
                .linear
                .as_ref()
                .unwrap()
                .yaw
                .as_ref()
                .unwrap()
                .reference;
            let mut scripted = Transform::new();
            scripted
                .rotate_axis_angle_local(&Vec3::BACK, authored.z + 0.2)
                .rotate_axis_angle_local(&Vec3::UP, authored.y)
                .rotate_axis_angle_local(&Vec3::EAST, authored.x - 0.1)
                .scale_local(&Vec3::new(2., 3., 4.))
                .set_position(&Vec3::new(10., 20., 30.));
            entity
                .transform()
                .borrow_mut()
                .set_matrix(*scripted.matrix());
            motion.advance(&entity, 0.25);
            assert!(motion.sound_ready());
            let capture = motion.linear.as_ref().unwrap().yaw.as_ref().unwrap();
            let rotation = capture.start.unwrap();
            let target = capture.target;
            let reference = capture.reference;
            assert!(shortest_yaw_delta(rotation.y, target) < 0.);
            let events = attach_test_sound(&mut motion);
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(11., 22., 33.));
            let before_pause = motion.snapshot(&entity);
            entity.set_enabled(false);
            motion.advance(&entity, 1.);
            assert_eq!(motion.progress.elapsed, before_pause.elapsed);
            assert_eq!(events.lock().unwrap().last(), Some(&"pause"));
            entity.set_enabled(true);
            let mut ticks = 0;
            while motion.running() {
                let saved = motion.snapshot(&entity);
                let encoded = serde_json::to_string(&saved).unwrap();
                let saved: MotionProgress = serde_json::from_str(&encoded).unwrap();
                if saved.elapsed.is_some_and(|elapsed| elapsed > 0.) {
                    for missing in [false, true] {
                        let mut invalid = saved.clone();
                        invalid.linear.as_mut().unwrap().rotation = if missing {
                            None
                        } else {
                            Some(Vec3::new(f32::NAN, 0., 0.))
                        };
                        let untouched = CoreEntity::create("invalid".into(), true);
                        let matrix = *untouched.transform().borrow().matrix();
                        assert!(!fresh().restore(&untouched, invalid));
                        assert_eq!(
                            untouched.transform().borrow().matrix().floats(),
                            matrix.floats()
                        );
                    }
                }
                let mut restored = fresh();
                let reloaded = CoreEntity::create("restored".into(), true);
                assert!(restored.restore(&reloaded, saved));
                assert!(!restored.start(&reloaded));
                motion.advance(&entity, 0.25);
                restored.advance(&reloaded, 0.25);
                assert_eq!(
                    entity.transform().borrow().matrix().floats(),
                    reloaded.transform().borrow().matrix().floats()
                );
                assert_eq!(motion.running(), restored.running());
                let pose = entity.transform();
                let pose = pose.borrow();
                let position = pose.position();
                assert_eq!([position.x, position.y, position.z], [11., 22., 33.]);
                for (actual, expected) in scales(pose.matrix()).iter().zip(&expected_scales) {
                    assert!((actual - expected).abs() < 0.0001);
                }
                let actual = captured_rotation(pose.matrix(), &reference);
                let elapsed = motion.progress.elapsed.unwrap();
                let expected = rotation.y + shortest_yaw_delta(rotation.y, target) * elapsed / 3.;
                assert!(shortest_yaw_delta(actual.y, expected).abs() < 0.00001);
                assert!(shortest_yaw_delta(actual.x, rotation.x).abs() < 0.00001);
                assert!(shortest_yaw_delta(actual.z, rotation.z).abs() < 0.00001);
                ticks += 1;
                assert!(ticks < 30);
            }
            assert_eq!(motion.progress.elapsed, Some(3.));
            assert!(!motion.start(&entity), "single-use doors must not recharge");
            assert_eq!(events.lock().unwrap().last(), Some(&"stop"));
            let endpoint = motion.snapshot(&entity);
            let reloaded = CoreEntity::create("completed".into(), true);
            let mut completed = fresh();
            assert!(completed.restore(&reloaded, endpoint));
            assert!(!completed.running());
            assert!(!completed.start(&reloaded));
            motion.cancel();
            assert!(
                motion
                    .linear
                    .as_ref()
                    .unwrap()
                    .yaw
                    .as_ref()
                    .unwrap()
                    .start
                    .is_none()
            );
            let pose = *entity.transform().borrow().matrix();
            motion.advance(&entity, 100.);
            assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_timed_activation_preserves_pose_and_rejects_incomplete_targets() {
        use super::super::{comdef::IPal4ObjectComponent, scene::Pal4Scene};
        use crate::scripting::angelscript::ScriptModule;
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        use radiance::{comdef::IComponent, rendering::RenderingComponent};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M03/3/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let find = |name: &str| {
            gob.entries
                .iter()
                .position(|entry| entry.name.to_string().unwrap() == name)
                .unwrap()
        };
        let source = find("calMst");
        let flag = find("flag");
        let mut timer =
            ObjectTimer::from_entry(&gob.entries[source], gob.header.object_types[source])
                .unwrap()
                .into_inner();
        let module =
            ScriptModule::read_from_buffer(&vfs.read_to_end("/gamedata/script/M03.csb").unwrap())
                .unwrap();
        let mut scene = Pal4Scene::new_empty();
        assert!(!timer.action_available(&module, &scene.scene));
        timer.render_ready = true;
        assert!(!timer.start());
        assert!(timer.advance(1000.).is_none());
        let entity = CoreEntity::create("flag".into(), false);
        let component = Pal4ObjectComponent::create(
            gob.entries[flag].clone(),
            gob.header.object_types[flag],
            Mat44::new_identity(),
        );
        entity.add_component(
            IPal4ObjectComponent::uuid(),
            component.query_interface::<IComponent>().unwrap(),
        );
        entity.add_tag(TAG_OBJECT);
        entity
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(2., 3., 4.))
            .rotate_axis_angle_local(&Vec3::UP, 0.7)
            .set_position(&Vec3::new(5., 6., 7.));
        let pose = *entity.transform().borrow().matrix();
        scene.scene.add_entity(entity.clone());
        assert!(
            scene.object_active("flag"),
            "activation is independent of hidden rendering"
        );
        assert!(!scene.object_active("missing"));
        assert!(timer.action_available(&module, &scene.scene));
        let motion = ScriptObjectMotion::new(&entity, 1., Vec3::new(10., 20., 30.)).unwrap();
        let completed = motion.completed.clone();
        *component
            .inner::<Pal4ObjectComponent>()
            .script_motion
            .borrow_mut() = Some(motion);
        assert!(scene.activate_object_flag("flag", false));
        assert!(
            completed.get(),
            "unregistration cancels pending interpolation"
        );
        assert!(!scene.object_active("flag"));
        timer.action_ready = true;
        timer.duration = 0.5;
        let mut starts = Vec::new();
        for tick in 0..22 {
            if let Some(action) = timer.advance(0.25) {
                assert_eq!(action, TimerAction::Activate("flag".into()));
                assert_eq!(timer.clocks.unwrap()[1].phase, TaskPhase::Finished);
                assert!(scene.activate_object_flag("flag", true));
                assert!(scene.object_active("flag"));
                assert!(entity.enabled());
                assert!(
                    !entity.visible(),
                    "activation must not overwrite render visibility"
                );
                let current = *entity.transform().borrow().matrix();
                for row in 0..4 {
                    for column in 0..4 {
                        assert_eq!(current[row][column], pose[row][column]);
                    }
                }
                starts.push(tick);
                assert!(scene.activate_object_flag("flag", false));
            }
        }
        assert_eq!(
            starts,
            [5, 12, 19],
            "task15 completes in startup before group/repeat settlement"
        );
        entity.set_rendering_component(Some(Rc::new(RenderingComponent::new())));
        assert!(timer.action_available(&module, &scene.scene));
        assert!(
            scene.activate_object_flag("flag", true),
            "loading an empty placeholder renderer must not invalidate the target"
        );
        assert!(scene.object_active("flag"));
        entity.set_rendering_component(None);
        let unsupported = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M17/5/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let index = unsupported
            .entries
            .iter()
            .position(|entry| entry.name.to_string().unwrap() == "blueBall01")
            .unwrap();
        let hazard = CoreEntity::create("hazard".into(), false);
        hazard.add_component(
            IPal4ObjectComponent::uuid(),
            Pal4ObjectComponent::create(
                unsupported.entries[index].clone(),
                unsupported.header.object_types[index],
                Mat44::new_identity(),
            )
            .query_interface::<IComponent>()
            .unwrap(),
        );
        assert!(
            !flag_activation_target(&hazard),
            "obstacle targets are not empty flags"
        );
        timer.cancel();
        assert!(timer.advance(1000.).is_none());
        timer.set_active(true);
        for _ in 0..3 {
            assert!(timer.advance(0.25).is_none());
        }
        timer.set_active(true);
        for _ in 0..5 {
            assert!(timer.advance(0.25).is_none());
        }
        assert_eq!(
            timer.advance(0.25),
            Some(TimerAction::Activate("flag".into())),
            "reactivation resets elapsed time even when already active"
        );
        timer.set_active(false);
        assert!(timer.advance(1000.).is_none());
        let source_entity = CoreEntity::create("calMst".into(), true);
        let source_component = Pal4ObjectComponent::create(
            gob.entries[source].clone(),
            gob.header.object_types[source],
            Mat44::new_identity(),
        );
        source_entity.add_tag(TAG_OBJECT);
        source_entity.add_component(
            IPal4ObjectComponent::uuid(),
            source_component.query_interface::<IComponent>().unwrap(),
        );
        scene.scene.add_entity(source_entity);
        let source_timer = source_component
            .inner::<Pal4ObjectComponent>()
            .timer
            .as_ref()
            .unwrap();
        source_timer.borrow_mut().action_ready = true;
        source_timer.borrow_mut().render_ready = true;
        assert!(source_timer.borrow_mut().start());
        assert!(scene.reset_object("calMst"));
        assert!(source_timer.borrow_mut().advance(1000.).is_none());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_rendered_activation_targets_require_complete_registered_motion_programs() {
        use crate::scripting::angelscript::ScriptModule;
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M14/3/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let timers = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M03/3/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let timer_entry = timers
            .entries
            .iter()
            .find(|e| e.name.to_string().unwrap() == "calMst")
            .unwrap();
        let module =
            ScriptModule::read_from_buffer(&vfs.read_to_end("/gamedata/script/M03.csb").unwrap())
                .unwrap();
        for controller in ["ctrl_trans02", "ctrl_trans08"] {
            let source = gob
                .entries
                .iter()
                .find(|e| e.name.to_string().unwrap() == controller)
                .unwrap();
            let task = source
                .gom_task_lists()
                .flat_map(|(_, tasks)| tasks.0.iter())
                .find(|t| t.get_property(Task::TYPE).and_then(GobProperty::value_i32) == Some(15))
                .unwrap();
            let target = task
                .get_property(Task::ACTIVE_OBJECT_NAME)
                .unwrap()
                .value_string()
                .unwrap();
            assert_eq!(
                task.get_property(Task::ACTIVE_OBJECT_CTRL)
                    .unwrap()
                    .value_i32(),
                Some(1)
            );
            let source_component = Pal4ObjectComponent::create(
                source.clone(),
                GobObjectType::FLOAT,
                Mat44::new_identity(),
            );
            let source_component = source_component.inner::<Pal4ObjectComponent>();
            assert!(
                source_component.motion.is_none()
                    && source_component.camera.is_none()
                    && source_component.timer.is_none()
                    && source_component.links.is_none(),
                "the complete mixed source remains gated"
            );
            let mut timer = ObjectTimer::from_entry(timer_entry, GobObjectType::MACHINE)
                .unwrap()
                .into_inner();
            timer.action = TimerAction::Activate(target.into());
            timer.duration = 0.1;
            timer.render_ready = true;
            let scene = Pal4Scene::new_empty();
            assert!(!timer.action_available(&module, &scene.scene));
            assert!(scene.activate_object(target, true).is_none());
            let entry = gob
                .entries
                .iter()
                .find(|e| e.name.to_string().unwrap() == target)
                .unwrap();
            let entity = CoreEntity::create(target.into(), false);
            let component = Pal4ObjectComponent::create(
                entry.clone(),
                GobObjectType::FLOAT,
                Mat44::new_identity(),
            );
            let object = component.inner::<Pal4ObjectComponent>();
            let motion = object.motion.as_ref().unwrap();
            entity.add_tag(TAG_OBJECT);
            entity.add_component(
                IPal4ObjectComponent::uuid(),
                component.query_interface().unwrap(),
            );
            scene.scene.add_entity(entity.clone());
            let initial = *entity.transform().borrow().matrix();
            assert!(!activation_target(&entity), "unregistered mesh");
            assert!(scene.activate_object(target, true).is_none());
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                initial.floats()
            );
            object.platform.set(true);
            motion.borrow_mut().render_ready = false;
            assert!(
                !timer.action_available(&module, &scene.scene),
                "unsupported renderer"
            );
            motion.borrow_mut().render_ready = true;
            assert!(timer.action_available(&module, &scene.scene));
            timer.action_ready = true;
            let action = (0..10).find_map(|_| timer.advance(0.1)).unwrap();
            assert_eq!(action, TimerAction::Activate(target.into()));
            assert_eq!(timer.clocks.unwrap()[1].phase, TaskPhase::Finished);
            scene.activate_object(target, true).unwrap();
            assert!(entity.enabled() && entity.visible() && scene.object_active(target));
            assert!(motion.borrow().running());
            for _ in 0..8 {
                motion.borrow_mut().advance(&entity, 0.1);
            }
            let pose = *entity.transform().borrow().matrix();
            let sound = attach_test_sound(&mut motion.borrow_mut());
            let scripted = ScriptObjectMotion::new(&entity, 1., Vec3::new(1., 2., 3.)).unwrap();
            let finished = scripted.completed.clone();
            object.script_motion.replace(Some(scripted));
            scene.activate_object(target, false).unwrap();
            assert!(!entity.enabled() && !entity.visible() && !scene.object_active(target));
            assert!(finished.get());
            assert_eq!(*sound.lock().unwrap(), ["stop"]);
            motion.borrow_mut().advance(&entity, 100.);
            assert!(!motion.borrow().running());
            assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
            scene.activate_object(target, true).unwrap();
            assert!(motion.borrow().running());
            assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
            let sound = attach_test_sound(&mut motion.borrow_mut());
            scene.activate_object(target, true).unwrap();
            assert!(motion.borrow().running());
            assert_eq!(
                *sound.lock().unwrap(),
                ["stop"],
                "repeated enable still unregisters"
            );
            object.platform.set(false);
            assert!(
                scene.activate_object(target, false).is_none(),
                "eligibility is revalidated"
            );
            assert!(entity.enabled() && scene.object_active(target));
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_timer_scripts_preserve_strict_duration_repeat_and_reset() {
        use crate::scripting::angelscript::ScriptModule;
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        for (scene, block, name, supported) in [
            ("M06", "1A", "playerRot", true),
            ("M10", "1", "calCtrl", true),
            ("M13", "1", "calculagraphMst", false),
            ("M11", "1", "auto_weather", false),
            ("M03", "3", "calMst", true),
        ] {
            let gob = GobFile::read(&mut std::io::Cursor::new(
                vfs.read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
                    .unwrap(),
            ))
            .unwrap();
            let index = gob
                .entries
                .iter()
                .position(|entry| entry.name.to_string().unwrap() == name)
                .unwrap();
            let entry = &gob.entries[index];
            let parsed = ObjectTimer::from_entry(entry, gob.header.object_types[index]);
            assert_eq!(parsed.is_some(), supported);
            let Some(parsed) = parsed else { continue };
            let mut timer = parsed.into_inner();
            let module = ScriptModule::read_from_buffer(
                &vfs.read_to_end(&format!("/gamedata/script/{scene}.csb"))
                    .unwrap(),
            )
            .unwrap();
            let target_scene = super::super::scene::Pal4Scene::new_empty();
            timer.action_ready = timer.action_available(&module, &target_scene.scene);
            assert_eq!(
                timer.action_ready,
                scene == "M10",
                "unfinished callbacks or missing targets remain gated"
            );
            if !timer.action_ready {
                timer.render_ready = true;
                assert!(!timer.start());
                assert!(timer.advance(1000.).is_none());
                continue;
            }
            let mut missing = module.clone();
            missing.functions.clear();
            assert!(!timer.action_available(&missing, &target_scene.scene));
            assert!(timer.advance(1000.).is_none(), "render gate");
            timer.render_ready = true;
            timer.duration = 0.5;
            let mut starts = Vec::new();
            for tick in 0..28 {
                if timer.advance(0.25).is_some() {
                    starts.push(tick);
                }
                let before = serde_json::to_value(timer.clocks).unwrap();
                assert!(timer.advance(0.).is_none());
                assert!(timer.advance(f32::NAN).is_none());
                assert_eq!(before, serde_json::to_value(timer.clocks).unwrap());
                if tick == 3 {
                    assert_eq!(timer.clocks.unwrap()[0].elapsed, 0.5);
                    assert_eq!(timer.clocks.unwrap()[0].phase, TaskPhase::Running);
                    assert!(!timer.start());
                }
            }
            assert_eq!(
                starts,
                [5, 13, 21],
                "strict > duration and separate group/machine settlement"
            );
            timer.cancel();
            assert!(timer.advance(1000.).is_none());
            assert!(timer.start());
            let mut invalid = entry.clone();
            for property in &mut invalid.properties {
                if let GobProperty::GobPropertyI32(property) = property {
                    if property.name == Fixed::STORE {
                        property.value = 1;
                    }
                }
            }
            assert!(ObjectTimer::from_entry(&invalid, gob.header.object_types[index]).is_none());
            let entity = CoreEntity::create(name.into(), true);
            let component = Pal4ObjectComponent::create(
                entry.clone(),
                gob.header.object_types[index],
                Mat44::new_identity(),
            );
            {
                let mut timer = component
                    .inner::<Pal4ObjectComponent>()
                    .timer
                    .as_ref()
                    .unwrap()
                    .borrow_mut();
                timer.render_ready = true;
                timer.action_ready = true;
                timer.start();
            }
            use super::super::{comdef::IPal4ObjectComponent, scene::Pal4Scene};
            use radiance::comdef::IComponent;
            entity.add_component(
                IPal4ObjectComponent::uuid(),
                component.query_interface::<IComponent>().unwrap(),
            );
            entity.add_tag(TAG_OBJECT);
            let mut scene = Pal4Scene::new_empty();
            scene.scene.add_entity(entity);
            assert!(scene.reset_object(name));
            let timer = component
                .inner::<Pal4ObjectComponent>()
                .timer
                .as_ref()
                .unwrap()
                .borrow();
            assert!(timer.clocks.is_none() && !timer.automatic_pending && !timer.settling);
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_link_controllers_dispatch_once_in_order_and_require_complete_targets() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        use super::super::{comdef::IPal4ObjectComponent, scene::Pal4Scene};
        use radiance::comdef::IComponent;
        for (scene, block, name) in [
            ("M14", "1", "autoLava"),
            ("M14", "3", "antoLava"),
            ("M17", "1", "ctrlr"),
            ("M17", "3", "ctrlr"),
            ("M17", "4", "autoexe"),
        ] {
            let gob = GobFile::read(&mut std::io::Cursor::new(
                vfs.read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
                    .unwrap(),
            ))
            .unwrap();
            let index = gob
                .entries
                .iter()
                .position(|entry| entry.name.to_string().unwrap() == name)
                .unwrap();
            let entry = &gob.entries[index];
            if name != "autoexe" {
                assert!(ObjectLinks::from_entry(entry, gob.header.object_types[index]).is_none());
                continue;
            }
            let fresh = || {
                ObjectLinks::from_entry(entry, gob.header.object_types[index])
                    .unwrap()
                    .into_inner()
            };
            let mut links = fresh();
            assert_eq!(links.targets.len(), 3);
            let mut target_scene = Pal4Scene::new_empty();
            assert!(!links.targets_supported(&target_scene.scene));
            for (target, _) in &links.targets {
                let index = gob
                    .entries
                    .iter()
                    .position(|entry| entry.name.to_string().unwrap() == *target)
                    .unwrap();
                let entry = &gob.entries[index];
                assert!(
                    super::super::scene::continuous_rotation_speed(
                        entry,
                        gob.header.object_types[index],
                    )
                    .is_some()
                );
                let entity = CoreEntity::create(target.clone(), true);
                let component = Pal4ObjectComponent::create(
                    entry.clone(),
                    gob.header.object_types[index],
                    Mat44::new_identity(),
                );
                entity.add_component(
                    IPal4ObjectComponent::uuid(),
                    component.query_interface::<IComponent>().unwrap(),
                );
                entity.add_tag(TAG_OBJECT);
                target_scene.scene.add_entity(entity);
                assert_eq!(
                    links.targets_supported(&target_scene.scene),
                    target == "rotate3",
                    "every dependency is required before starting"
                );
            }
            assert!(links.advance(1.).is_empty(), "rendering gate");
            links.render_ready = true;
            let mut dispatched = Vec::new();
            for tick in 0..20 {
                for target in links.advance(0.125) {
                    dispatched.push((tick, target));
                }
                let before = serde_json::to_value(&links.clocks).unwrap();
                assert!(links.advance(0.).is_empty());
                assert_eq!(before, serde_json::to_value(&links.clocks).unwrap());
                if tick == 1 {
                    assert!(!links.start(), "busy controller must not restart");
                }
            }
            assert_eq!(
                dispatched,
                links
                    .targets
                    .iter()
                    .enumerate()
                    .map(|(i, (name, _))| (2 + i * 2, name.clone()))
                    .collect::<Vec<_>>()
            );
            assert!(!links.automatic_pending);
            assert!(links.clocks.is_none());
            assert!(links.start(), "explicit native touch may restart");
            links.set_active(false);
            assert!(links.advance(100.).is_empty());
            links.set_active(true);
            assert!(links.clocks.is_some());
            links.advance(0.125);
            links.set_active(true);
            let replayed: Vec<_> = (0..20).flat_map(|_| links.advance(0.125)).collect();
            assert_eq!(
                replayed,
                links
                    .targets
                    .iter()
                    .map(|(name, _)| name.clone())
                    .collect::<Vec<_>>()
            );

            let mut delayed = fresh();
            delayed.render_ready = true;
            delayed.targets[1].1 = 0.125;
            let mut ticks = Vec::new();
            for tick in 0..12 {
                ticks.extend(delayed.advance(0.125).into_iter().map(|_| tick));
            }
            assert_eq!(ticks, [2, 5, 7], "strict predecessor-relative wait");

            let source = CoreEntity::create(name.into(), true);
            let component = Pal4ObjectComponent::create(
                entry.clone(),
                gob.header.object_types[index],
                Mat44::new_identity(),
            );
            {
                let mut program = component
                    .inner::<Pal4ObjectComponent>()
                    .links
                    .as_ref()
                    .unwrap()
                    .borrow_mut();
                program.render_ready = true;
                assert!(program.start());
            }
            source.add_component(
                IPal4ObjectComponent::uuid(),
                component.query_interface::<IComponent>().unwrap(),
            );
            source.add_tag(TAG_OBJECT);
            target_scene.scene.add_entity(source);
            assert!(target_scene.reset_object(name));
            let program = component
                .inner::<Pal4ObjectComponent>()
                .links
                .as_ref()
                .unwrap()
                .borrow();
            assert!(program.clocks.is_none());
            assert!(!program.automatic_pending);

            for property_name in [Machine::REPEAT, Fixed::STORE] {
                let mut invalid = entry.clone();
                if let Some(GobProperty::GobPropertyI32(property)) = invalid
                    .properties
                    .iter_mut()
                    .chain(invalid.parameters.iter_mut())
                    .find(|property| property.name() == property_name)
                {
                    property.value = 1;
                    assert!(
                        ObjectLinks::from_entry(&invalid, gob.header.object_types[index]).is_none()
                    );
                }
                for property_name in [Task::TYPE, Task::WAIT_MODE, Task::TOUCH_OTHER_WAIT] {
                    let mut invalid = entry.clone();
                    let task = invalid
                        .parameters
                        .iter_mut()
                        .find_map(|property| {
                            if property.name().starts_with(Machine::TASK_LIST_PREFIX) {
                                if let GobProperty::GobPropertyObjectArray(array) = property {
                                    return array.0.first_mut();
                                }
                            }
                            None
                        })
                        .unwrap();
                    let property = task
                        .properties
                        .iter_mut()
                        .find(|property| property.name() == property_name)
                        .unwrap();
                    if let GobProperty::GobPropertyI32(property) = property {
                        property.value = if property_name == Task::TYPE { 15 } else { 2 };
                    }
                    assert!(
                        ObjectLinks::from_entry(&invalid, gob.header.object_types[index]).is_none()
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_forward_sequence_is_manual_reaches_both_waypoints_and_never_rolls_back() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M15/1/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let entry = gob
            .entries
            .iter()
            .find(|e| e.name.to_string().unwrap() == "JPuzzleC03")
            .unwrap();
        let fresh = || ObjectMotion::from_entry(entry, GobObjectType::FLOAT).unwrap();
        let parsed = fresh();
        let mut motion = parsed.borrow_mut();
        assert!(!motion.stored);
        let entity = CoreEntity::create("JPuzzleC03".into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_matrix(motion.initial_transform);
        let initial = motion.initial_transform;
        motion.advance(&entity, 1.);
        assert!(!motion.running());
        assert_eq!(
            entity.transform().borrow().matrix().floats(),
            initial.floats()
        );
        assert!(motion.start(&entity));
        assert!(!motion.start(&entity));
        let points = [
            Vec3::new(113.966095, 389.6297, 1469.078),
            Vec3::new(74.14251, 389.6297, 1309.9594),
        ];
        let mut reached = [false; 2];
        for _ in 0..100 {
            let saved: MotionProgress =
                serde_json::from_str(&serde_json::to_string(&motion.snapshot(&entity)).unwrap())
                    .unwrap();
            let restored = fresh();
            let mut restored = restored.borrow_mut();
            let reloaded = CoreEntity::create("reloaded".into(), true);
            assert!(restored.restore(&reloaded, saved));
            motion.advance(&entity, 0.1);
            restored.advance(&reloaded, 0.1);
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                reloaded.transform().borrow().matrix().floats()
            );
            let position = entity.transform().borrow().position();
            for (index, target) in points.iter().enumerate() {
                if Vec3::sub(&position, target).norm() < 0.001 {
                    reached[index] = true;
                }
            }
            for row in 0..3 {
                for col in 0..3 {
                    assert_eq!(
                        entity.transform().borrow().matrix()[row][col],
                        initial[row][col]
                    );
                }
            }
        }
        assert_eq!(reached, [true, true]);
        assert!(!motion.running());
        assert!(Vec3::sub(&entity.transform().borrow().position(), &points[1]).norm() < 0.001);
        assert_eq!(motion.progress.remaining, -1);
        assert!(motion.start(&entity));
        entity.set_enabled(false);
        let paused = serde_json::to_value(motion.snapshot(&entity)).unwrap();
        motion.advance(&entity, 10.);
        assert_eq!(
            serde_json::to_value(motion.snapshot(&entity)).unwrap(),
            paused
        );
        entity.set_enabled(true);
        motion.cancel();
        motion.advance(&entity, 10.);
        assert!(!motion.running());
        assert!(motion.start(&entity));
        let mut invalid = serde_json::to_value(motion.snapshot(&entity)).unwrap();
        invalid["sequential"]["phase"] = "Returning".into();
        let before = *entity.transform().borrow().matrix();
        assert!(!motion.restore(&entity, serde_json::from_value(invalid).unwrap()));
        assert_eq!(
            entity.transform().borrow().matrix().floats(),
            before.floats()
        );
        for name in [
            fileformats::pal4::gob::GobFixedProperty::STORE,
            fileformats::pal4::gob::GobFloatProperty::AUTO_TOUCH,
        ] {
            let mut unsupported = entry.clone();
            let property = unsupported
                .properties
                .iter_mut()
                .chain(&mut unsupported.parameters)
                .find(|p| p.name() == name)
                .unwrap();
            let GobProperty::GobPropertyI32(property) = property else {
                panic!()
            };
            property.value = 1;
            assert!(ObjectMotion::from_entry(&unsupported, GobObjectType::FLOAT).is_none());
        }
    }

    use super::super::{
        comdef::IPal4ObjectComponent,
        scene::Pal4Scene,
        states::persistent_state::{PAL4_APP_NAME, Pal4PersistentState},
    };
    use super::*;
    use radiance::{
        comdef::{IComponent, IEntityExt},
        scene::CoreEntity,
    };

    use radiance::audio::AudioSource;
    use std::sync::{Arc, Mutex};

    #[test]
    fn scripted_motion_uses_duration_and_xyz_without_changing_rotation_or_scale() {
        let entity = CoreEntity::create("prop".into(), true);
        entity
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(2., 3., 4.))
            .rotate_axis_angle_local(&Vec3::UP, 0.7)
            .set_position(&Vec3::new(30., 40., 50.));
        let initial = *entity.transform().borrow().matrix();
        let mut motion = ScriptObjectMotion::new(&entity, 2., Vec3::new(10., 20., -30.)).unwrap();
        let completed = motion.completed.clone();
        assert_eq!(
            entity.transform().borrow().matrix().floats(),
            initial.floats()
        );
        for delta in [0., -1., f32::NAN, f32::INFINITY] {
            motion.advance(&entity, delta);
        }
        assert_eq!(motion.elapsed, 0.);
        motion.advance(&entity, 1.);
        let position = entity.transform().borrow().position();
        assert_eq!([position.x, position.y, position.z], [20., 30., 10.]);
        assert!(!completed.get());
        motion.advance(&entity, 100.);
        let position = entity.transform().borrow().position();
        assert_eq!([position.x, position.y, position.z], [10., 20., -30.]);
        assert!(completed.get());
        for row in 0..3 {
            for column in 0..3 {
                assert_eq!(
                    entity.transform().borrow().matrix()[row][column],
                    initial[row][column]
                );
            }
        }
    }

    #[test]
    fn scripted_motion_rejects_invalid_duration_and_finishes_if_disabled() {
        let entity = CoreEntity::create("prop".into(), true);
        for duration in [0., -1., f32::NAN, f32::INFINITY] {
            assert!(ScriptObjectMotion::new(&entity, duration, Vec3::new(1., 2., 3.)).is_none());
        }
        assert!(ScriptObjectMotion::new(&entity, 1., Vec3::new(f32::NAN, 2., 3.)).is_none());
        let mut motion = ScriptObjectMotion::new(&entity, 2., Vec3::new(10., 20., 30.)).unwrap();
        motion.advance(&entity, 1.);
        let position = entity.transform().borrow().position();
        entity.set_enabled(false);
        motion.advance(&entity, 1.);
        assert!(motion.completed.get());
        entity.set_enabled(true);
        motion.advance(&entity, 1.);
        let actual = entity.transform().borrow().position();
        assert_eq!(
            [actual.x, actual.y, actual.z],
            [position.x, position.y, position.z]
        );
    }

    struct TestSound {
        events: Arc<Mutex<Vec<&'static str>>>,
        state: AudioSourceState,
    }

    impl AudioSource for TestSound {
        fn update(&mut self) {}
        fn play(&mut self, _: bool) {
            self.state = AudioSourceState::Playing;
        }
        fn restart(&mut self) {
            self.play(true);
        }
        fn pause(&mut self) {
            self.events.lock().unwrap().push("pause");
            self.state = AudioSourceState::Paused;
        }
        fn resume(&mut self) {
            self.events.lock().unwrap().push("resume");
            self.state = AudioSourceState::Playing;
        }
        fn stop(&mut self) {
            self.events.lock().unwrap().push("stop");
            self.state = AudioSourceState::Stopped;
        }
        fn state(&self) -> AudioSourceState {
            self.state
        }
    }

    impl AudioMemorySource for TestSound {
        fn set_data(&mut self, _: Vec<u8>, _: Codec) {}
    }

    fn attach_test_sound(motion: &mut ObjectMotion) -> Arc<Mutex<Vec<&'static str>>> {
        let events = Arc::new(Mutex::new(Vec::new()));
        motion.sound_source = Some(Box::new(TestSound {
            events: events.clone(),
            state: AudioSourceState::Playing,
        }));
        events
    }

    #[test]
    fn owned_motion_sound_pauses_and_stops_on_finish_cancel_and_drop() {
        let entity = CoreEntity::create("door".into(), true);
        let mut motion = motion();
        assert!(motion.start(&entity));
        let events = attach_test_sound(&mut motion);
        assert!(!motion.start(&entity));
        assert!(events.lock().unwrap().is_empty());
        entity.set_enabled(false);
        motion.advance(&entity, 1.);
        motion.advance(&entity, 1.);
        assert_eq!(motion.progress.elapsed, Some(0.));
        entity.set_enabled(true);
        motion.advance(&entity, 2.);
        motion.advance(&entity, 2.);
        assert_eq!(*events.lock().unwrap(), ["pause", "resume", "stop"]);
        let cancelled = attach_test_sound(&mut motion);
        motion.cancel();
        assert_eq!(*cancelled.lock().unwrap(), ["stop"]);
        let unloaded = attach_test_sound(&mut motion);
        drop(motion);
        assert_eq!(*unloaded.lock().unwrap(), ["stop"]);
    }

    fn switch(wait_target: bool) -> ObjectSwitch {
        ObjectSwitch {
            script: "callback".into(),
            action: "handle".into(),
            target: "door".into(),
            delay: 0.3,
            wait_target,
            remaining: 1,
            phase: SwitchPhase::Idle,
        }
    }

    #[test]
    fn linked_switch_orders_animation_delay_and_optional_target_wait() {
        for wait in [false, true] {
            let mut switch = switch(wait);
            assert_eq!(switch.start().as_deref(), Some("callback"));
            assert!(switch.start().is_none());
            assert!(!switch.advance(10., true, false));
            assert!(!switch.advance(0.1, false, false));
            assert!(!switch.advance(f32::NAN, false, false));
            assert!(!switch.advance(-1., false, false));
            assert!(!switch.advance(0.3, false, false));
            assert!(switch.advance(0.01, false, false));
            assert!(!switch.advance(1., false, true));
            assert_eq!(
                switch.phase,
                if wait {
                    SwitchPhase::Target
                } else {
                    SwitchPhase::Idle
                }
            );
            assert!(!switch.advance(0.1, false, false));
            assert_eq!(switch.phase, SwitchPhase::Idle);
            assert!(switch.start().is_none());
        }
    }

    #[test]
    fn resetting_linked_switch_cancels_pending_activation_without_recharging_it() {
        let mut switch = switch(true);
        assert!(switch.start().is_some());
        switch.advance(0.1, false, false);
        switch.advance(0.1, false, false);
        switch.cancel();
        assert!(!switch.advance(1., false, false));
        assert!(!switch.available());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m07_switches_resolve_complete_motion_targets_and_physical_interaction() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        use radiance::input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge};
        struct Input;
        impl InputEngine for Input {
            fn get_key_state(&self, _: Key) -> KeyState {
                KeyState::default()
            }
            fn get_axis_state(&self, _: Axis) -> AxisState {
                AxisState::default()
            }
        }
        let input = || {
            let bridge = SyntheticInputBridge::new(std::rc::Rc::new(RefCell::new(Input)));
            bridge.tap(Key::F);
            std::rc::Rc::new(RefCell::new(bridge)) as std::rc::Rc<RefCell<dyn InputEngine>>
        };
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let mut found = 0;
        for block in ["2", "3", "4", "5", "8", "10a", "10b", "10c", "11a", "11b"] {
            let bytes = vfs
                .read_to_end(&format!("/gamedata/scenedata/M07/{block}/GameObjs.gob"))
                .unwrap();
            let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
            for (entry, kind) in gob.entries.iter().zip(&gob.header.object_types) {
                let Some(switch) = ObjectSwitch::from_entry(entry, *kind) else {
                    continue;
                };
                found += 1;
                let target = gob
                    .entries
                    .iter()
                    .position(|entry| entry.name.to_string().unwrap() == switch.borrow().target)
                    .unwrap();
                assert!(
                    ObjectMotion::from_entry(&gob.entries[target], gob.header.object_types[target])
                        .is_some()
                );
                let animation = format!(
                    "/{}{}.anm",
                    entry.folder.to_string().unwrap(),
                    switch.borrow().action
                )
                .replace("\\", "/");
                assert!(!vfs.read_to_end(&animation).unwrap().is_empty());
                let mut unsupported = entry.clone();
                for property in &mut unsupported.properties {
                    if let GobProperty::GobPropertyI32(property) = property {
                        if property.name == Fixed::STORE {
                            property.value = 1;
                        }
                    }
                }
                assert!(ObjectSwitch::from_entry(&unsupported, *kind).is_none());

                let entity = CoreEntity::create(entry.name.to_string().unwrap(), true);
                let component =
                    Pal4ObjectComponent::create(entry.clone(), *kind, Mat44::new_identity());
                entity.add_component(
                    IPal4ObjectComponent::uuid(),
                    component.query_interface::<IComponent>().unwrap(),
                );
                entity.add_tag(TAG_OBJECT);
                let mut scene = Pal4Scene::new_empty();
                scene.player_interaction_diameters[0] = 80.;
                scene.scene.add_entity(entity.clone());
                assert!(matches!(
                    scene.test_interaction(input(), 0),
                    Some(super::super::scene::SceneInteraction::Switch(_))
                ));
                entity.set_enabled(false);
                assert!(scene.test_interaction(input(), 0).is_none());
                entity.set_enabled(true);
                if entry
                    .get_property(Fixed::HEIGHT_LIMIT)
                    .and_then(GobProperty::value_i32)
                    == Some(1)
                {
                    entity
                        .transform()
                        .borrow_mut()
                        .set_position(&Vec3::new(0., 100., 0.));
                    entity.update_world_transform(&Transform::new());
                    assert!(scene.test_interaction(input(), 0).is_none());
                    entity
                        .transform()
                        .borrow_mut()
                        .set_position(&Vec3::new(0., 0., 0.));
                    entity.update_world_transform(&Transform::new());
                }
                entity.set_visible(false);
                assert!(scene.test_interaction(input(), 0).is_none());
                entity.set_visible(true);
                let component = component.inner::<Pal4ObjectComponent>();
                component.switch.as_ref().unwrap().borrow_mut().start();
                assert!(scene.test_interaction(input(), 0).is_none());
                assert!(scene.reset_object(&entity.name()));
                for _ in 0..2 {
                    assert!(
                        !component
                            .switch
                            .as_ref()
                            .unwrap()
                            .borrow_mut()
                            .advance(1., false, false)
                    );
                }
            }
        }
        assert_eq!(found, 14);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m17_complete_quake_lift_preserves_every_saved_task_boundary() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M17/5/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let entry = gob
            .entries
            .iter()
            .find(|entry| entry.name.to_string().unwrap() == "MO002")
            .unwrap();
        let fresh = || {
            ObjectMotion::from_entry(entry, GobObjectType::MACHINE)
                .unwrap()
                .into_inner()
        };
        let mut motion = fresh();
        assert!(motion.is_quake_motion() && motion.stored && motion.render_ready);
        assert_eq!(motion.duration, 15.);
        assert_eq!(motion.sound.as_deref(), Some("wc001"));
        let entity = CoreEntity::create("MO002".into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_matrix(motion.initial_transform);
        assert!(motion.start(&entity));
        assert!(!motion.start(&entity));
        let action_key = |action| match action {
            None => serde_json::Value::Null,
            Some(super::super::camera_quake::Action::Start(parameters)) => {
                serde_json::to_value(parameters).unwrap()
            }
            Some(super::super::camera_quake::Action::Stop) => serde_json::json!("stop"),
        };
        let mut actions = Vec::new();
        for tick in 0..80 {
            let saved =
                serde_json::from_value(serde_json::to_value(motion.snapshot(&entity)).unwrap())
                    .unwrap();
            let mut resumed = fresh();
            let restored = CoreEntity::create("restored".into(), true);
            assert!(resumed.restore(&restored, saved));
            motion.advance(&entity, 0.25);
            resumed.advance(&restored, 0.25);
            let action = action_key(motion.quake.as_mut().unwrap().take_action());
            assert_eq!(
                action,
                action_key(resumed.quake.as_mut().unwrap().take_action())
            );
            if !action.is_null() {
                actions.push(action);
            }
            assert_eq!(
                serde_json::to_value(motion.snapshot(&entity)).unwrap(),
                serde_json::to_value(resumed.snapshot(&restored)).unwrap(),
                "tick {tick}"
            );
            assert_eq!(motion.sound_ready(), resumed.sound_ready());
            if tick == 10 {
                entity.set_visible(false);
            }
            if tick == 15 {
                entity
                    .transform()
                    .borrow_mut()
                    .rotate_axis_angle_local(&Vec3::UP, 0.1);
            }
        }
        assert_eq!(
            actions,
            [
                serde_json::json!({"duration":22.,"amplitude":15.,"frequency":55.}),
                serde_json::json!("stop")
            ]
        );
        assert!(!motion.running() && !motion.sound_ready());
        assert!(!entity.visible() && entity.enabled());
        assert!((entity.transform().borrow().position().y - 448.4).abs() < 0.001);
        assert_eq!(motion.progress.remaining, -1);
        motion.cancel();
        assert!(motion.start(&entity));
        motion.cancel();
        motion.advance(&entity, 100.);
        assert!(motion.quake.as_mut().unwrap().take_action().is_none());
        for (name, value) in [
            (Fixed::STORE, 0),
            (Fixed::CLIP, 1),
            (Machine::AUTO_TOUCH, 1),
            (Machine::REPEAT, 1),
            (Fixed::RESEARCH_NUM, 1),
        ] {
            let mut unsupported = entry.clone();
            for property in unsupported
                .properties
                .iter_mut()
                .chain(unsupported.parameters.iter_mut())
            {
                if let GobProperty::GobPropertyI32(property) = property {
                    if property.name == name {
                        property.value = value;
                    }
                }
            }
            assert!(QuakeMotion::from_entry(&unsupported, GobObjectType::MACHINE).is_none());
        }
    }

    fn motion() -> ObjectMotion {
        let mut transform = Transform::new();
        transform
            .scale_local(&Vec3::new(2., 2., 2.))
            .rotate_axis_angle_local(&Vec3::UP, 0.4)
            .set_position(&Vec3::new(30., 40., 50.));
        ObjectMotion {
            initial_transform: *transform.matrix(),
            render_ready: true,
            target: Vec3::new(10., 20., -30.),
            duration: 2.,
            stored: true,
            sound: None,
            sound_source: None,
            rollback: None,
            linear: None,
            sequential: None,
            quake: None,
            progress: MotionProgress {
                active: true,
                visible: true,
                remaining: 1,
                elapsed: None,
                stopped_pose: None,
                linear: None,
                rollback: None,
                sequential: None,
                quake: None,
            },
        }
    }

    #[test]
    fn compound_task_clock_uses_strict_delays_and_separate_start_update_finish_ticks() {
        let mut group = MotionTaskGroup::new([0.5, 0., 0.5], 1);
        assert!(!group.advance(0.5, 1.).1);
        assert_eq!(group.tasks[0].phase, TaskPhase::Waiting);
        group.advance(0.125, 1.);
        assert_eq!(group.tasks[0].phase, TaskPhase::Running);
        group.advance(0.125, 1.);
        assert_eq!(group.tasks[0].phase, TaskPhase::Finished);
        assert_eq!(group.tasks[1].phase, TaskPhase::Waiting);
        group.advance(0.125, 1.);
        assert_eq!(group.tasks[1].phase, TaskPhase::Running);
        assert_eq!(group.tasks[1].elapsed, 0.);
        group.advance(0.5, 1.);
        assert_eq!(group.tasks[1].elapsed, 0.5);
        group.advance(0.5, 1.);
        assert_eq!(group.tasks[1].phase, TaskPhase::Finished);
        group.advance(0.5, 1.);
        assert_eq!(group.tasks[2].phase, TaskPhase::Waiting);
        group.advance(0.125, 1.);
        assert_eq!(group.tasks[2].phase, TaskPhase::Running);
        assert!(!group.advance(0.125, 1.).1);
        assert!(group.advance(0.125, 1.).1);
    }

    #[test]
    fn linear_platform_waits_captures_actual_start_and_preserves_scale_and_lifetime() {
        let entity = CoreEntity::create("platform".into(), true);
        entity
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(3., 3., 3.));
        let mut motion = motion();
        motion.stored = false;
        motion.progress.remaining = -1;
        motion.linear = Some(LinearProgram {
            waits: [0.5, 0.25],
            group: None,
            start: None,
            automatic_pending: false,
            yaw: None,
        });
        assert!(motion.start(&entity));
        assert!(!motion.start(&entity));
        motion.advance(&entity, 0.5);
        assert_eq!(entity.transform().borrow().position().x, 0.);
        motion.advance(&entity, 0.125);
        assert_eq!(entity.transform().borrow().position().x, 30.);
        motion.advance(&entity, 0.125);
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(70., 80., 90.));
        motion.advance(&entity, 0.25);
        assert!(motion.linear.as_ref().unwrap().start.is_none());
        motion.advance(&entity, 0.125);
        assert_eq!(entity.transform().borrow().position().x, 70.);
        entity.set_enabled(false);
        motion.advance(&entity, 10.);
        assert_eq!(entity.transform().borrow().position().x, 70.);
        entity.set_enabled(true);
        motion.advance(&entity, 1.);
        let transform = entity.transform();
        let transform = transform.borrow();
        let position = transform.position();
        assert_eq!([position.x, position.y, position.z], [40., 50., 30.]);
        let scale = (0..3)
            .map(|row| transform.matrix()[row][0].powi(2))
            .sum::<f32>()
            .sqrt();
        assert!((scale - 3.).abs() < 0.0001);
        drop(transform);
        motion.advance(&entity, 1.);
        assert!(motion.running());
        motion.advance(&entity, 0.125);
        assert!(!motion.running());
        assert!(motion.start(&entity));
        motion.cancel();
        motion.advance(&entity, 10.);
        assert_eq!(entity.transform().borrow().position().x, motion.target.x);
        assert!(!motion.running());
    }

    fn stored_linear_motion() -> ObjectMotion {
        let mut motion = motion();
        motion.progress.remaining = -1;
        motion.linear = Some(LinearProgram {
            waits: [0.5, 0.5],
            group: None,
            start: None,
            automatic_pending: false,
            yaw: None,
        });
        motion
    }

    #[test]
    fn object_reactivation_cancels_instead_of_resuming_and_does_not_refund_research() {
        for automatic in [false, true] {
            let entity = CoreEntity::create("reactivation".into(), true);
            let mut motion = stored_linear_motion();
            motion.progress.remaining = 2;
            assert!(motion.start(&entity));
            for _ in 0..8 {
                motion.advance(&entity, 0.25);
            }
            assert!(motion.running());
            let pose = *entity.transform().borrow().matrix();
            motion.set_active(&entity, false, automatic);
            assert!(!motion.running());
            assert_eq!(motion.progress.remaining, 1);
            motion.advance(&entity, 100.);
            assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
            motion.set_active(&entity, true, automatic);
            assert_eq!(motion.running(), automatic);
            assert_eq!(motion.progress.remaining, if automatic { 0 } else { 1 });
            assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
            motion.set_active(&entity, true, automatic);
            assert!(!motion.running());
            assert_eq!(motion.progress.remaining, if automatic { 0 } else { 1 });
        }
    }

    #[test]
    fn cancelled_legacy_motion_restores_its_actual_pose_without_restarting() {
        let entity = CoreEntity::create("cancelled".into(), true);
        let mut original = motion();
        assert!(original.start(&entity));
        original.advance(&entity, 1.);
        original.cancel();
        let pose = *entity.transform().borrow().matrix();
        let saved: MotionProgress =
            serde_json::from_str(&serde_json::to_string(&original.snapshot(&entity)).unwrap())
                .unwrap();
        let restored = CoreEntity::create("restored".into(), true);
        let mut fresh = motion();
        assert!(fresh.restore(&restored, saved.clone()));
        fresh.advance(&restored, 100.);
        assert!(!fresh.running());
        assert_eq!(
            restored.transform().borrow().matrix().floats(),
            pose.floats()
        );
        for invalid in 0..2 {
            let mut saved = saved.clone();
            if invalid == 0 {
                saved.stopped_pose.as_mut().unwrap()[0][0] = f32::NAN;
            } else {
                saved.elapsed = Some(0.);
            }
            assert!(!fresh.restore(&restored, saved));
            assert_eq!(
                restored.transform().borrow().matrix().floats(),
                pose.floats()
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_object_reactivation_cancels_groups_and_script_motion_and_restarts_only_auto() {
        use super::super::{comdef::IPal4ObjectComponent, scene::Pal4Scene};
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        for (map, block, name) in [
            ("M14", "3", "trans02"),
            ("M14", "3", "trans01"),
            ("M15", "1", "JPuzzleC03"),
            ("M15", "1", "JPuzzleA01"),
            ("M15", "1", "trans01"),
            ("M15", "2", "trans19"),
            ("M07", "6", "dy"),
            ("M08", "1", "door01"),
            ("Q04", "Q04H", "MO001"),
        ] {
            let gob = GobFile::read(&mut std::io::Cursor::new(
                vfs.read_to_end(&format!("/gamedata/scenedata/{map}/{block}/GameObjs.gob"))
                    .unwrap(),
            ))
            .unwrap();
            let index = gob
                .entries
                .iter()
                .position(|e| e.name.to_string().unwrap() == name)
                .unwrap();
            let entry = &gob.entries[index];
            let kind = gob.header.object_types[index];
            let component = Pal4ObjectComponent::create(entry.clone(), kind, Mat44::new_identity());
            let object = component.inner::<Pal4ObjectComponent>();
            object.platform.set(kind == GobObjectType::FLOAT);
            let motion = object.motion.as_ref().unwrap();
            let scene = Pal4Scene::new_empty();
            let entity = CoreEntity::create(name.into(), true);
            entity.add_tag(TAG_OBJECT);
            entity.add_component(
                IPal4ObjectComponent::uuid(),
                component.query_interface().unwrap(),
            );
            scene.scene.add_entity(entity.clone());
            motion.borrow_mut().render_ready = true;
            assert!(motion.borrow_mut().start(&entity));
            let initial = motion.borrow().initial_transform;
            for _ in 0..100 {
                motion.borrow_mut().advance(&entity, 0.1);
                if entity.transform().borrow().matrix().floats() != initial.floats()
                    && motion.borrow().running()
                {
                    break;
                }
            }
            assert!(motion.borrow().running(), "{name}");
            let pose = *entity.transform().borrow().matrix();
            let remaining = motion.borrow().progress.remaining;
            let sound = attach_test_sound(&mut motion.borrow_mut());
            let scripted = ScriptObjectMotion::new(&entity, 10., Vec3::new(1., 2., 3.)).unwrap();
            let completed = scripted.completed.clone();
            object.script_motion.replace(Some(scripted));
            assert!(scene.enable_object(name, false).is_some());
            assert!(completed.get(), "{name} script wait");
            assert_eq!(
                *sound.lock().unwrap(),
                ["stop"],
                "{name} sound cancellation"
            );
            assert!(!motion.borrow().running(), "{name} old group");
            assert_eq!(motion.borrow().progress.remaining, remaining);
            assert!(!entity.enabled() && !entity.visible() && !scene.object_active(name));
            motion.borrow_mut().advance(&entity, 100.);
            assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
            let automatic = [
                Machine::AUTO_TOUCH,
                fileformats::pal4::gob::GobFloatProperty::AUTO_TOUCH,
            ]
            .into_iter()
            .any(|property| {
                entry
                    .get_property(property)
                    .or_else(|| entry.get_parameter(property))
                    .and_then(GobProperty::value_i32)
                    .is_some_and(|v| v != 0)
            });
            scene.enable_object(name, true).unwrap();
            assert!(entity.enabled() && entity.visible() && scene.object_active(name));
            assert_eq!(motion.borrow().running(), automatic, "{name} restart");
            assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
            if !automatic {
                motion.borrow_mut().advance(&entity, 100.);
                assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
                let available = motion.borrow().progress.remaining != 0;
                assert_eq!(motion.borrow_mut().start(&entity), available, "{name}");
            }
            motion.borrow_mut().advance(&entity, 0.1);
            scene.enable_object(name, true).unwrap();
            assert_eq!(
                motion.borrow().running(),
                automatic,
                "{name} repeated enable"
            );
            scene.enable_object(name, false).unwrap();
            if motion.borrow().stored {
                let key = format!("{map}\\{block}\\{name}").to_lowercase();
                let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
                state.set_object_motion(key.clone(), motion.borrow().snapshot(&entity));
                let state: Pal4PersistentState =
                    serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
                let saved = state.object_motion(&key).unwrap();
                assert!(!saved.active && !saved.visible);
                let restored_scene = Pal4Scene::new_empty();
                let restored = CoreEntity::create(name.into(), true);
                let fresh = Pal4ObjectComponent::create(entry.clone(), kind, Mat44::new_identity());
                let object = fresh.inner::<Pal4ObjectComponent>();
                object.platform.set(kind == GobObjectType::FLOAT);
                let fresh_motion = object.motion.as_ref().unwrap();
                fresh_motion.borrow_mut().render_ready = true;
                restored.add_tag(TAG_OBJECT);
                restored.add_component(
                    IPal4ObjectComponent::uuid(),
                    fresh.query_interface().unwrap(),
                );
                restored_scene.scene.add_entity(restored.clone());
                assert!(fresh_motion.borrow_mut().restore(&restored, saved.clone()));
                assert!(!restored.enabled() && !restored.visible());
                assert!(!restored_scene.object_active(name));
                fresh_motion.borrow_mut().advance(&restored, 100.);
                assert!(
                    !fresh_motion.borrow().running(),
                    "{name} restored cancellation"
                );
                assert_eq!(
                    restored.transform().borrow().matrix().floats(),
                    entity.transform().borrow().matrix().floats()
                );
                assert_eq!(
                    serde_json::to_value(fresh_motion.borrow().snapshot(&restored)).unwrap(),
                    serde_json::to_value(saved).unwrap(),
                    "{name} inactive save round-trip"
                );
                let mut invalid = saved.clone();
                invalid.active = true;
                invalid.visible = true;
                let mut invalid_pose = Mat44::new_identity();
                invalid_pose[0][0] = f32::NAN;
                invalid.stopped_pose = Some(invalid_pose);
                assert!(!fresh_motion.borrow_mut().restore(&restored, invalid));
                assert!(
                    !restored.enabled()
                        && !restored.visible()
                        && !restored_scene.object_active(name)
                );
                assert_eq!(
                    serde_json::to_value(fresh_motion.borrow().snapshot(&restored)).unwrap(),
                    serde_json::to_value(saved).unwrap(),
                    "{name} invalid record changed activation or cursor"
                );
                let mut hidden_active = saved.clone();
                hidden_active.active = true;
                assert!(fresh_motion.borrow_mut().restore(&restored, hidden_active));
                assert!(restored.enabled() && restored_scene.object_active(name));
                assert!(!restored.visible(), "{name} rendering is independent");
                fresh_motion.borrow_mut().advance(&restored, 100.);
                assert!(
                    !fresh_motion.borrow().running(),
                    "{name} restore auto-started"
                );
                assert_eq!(fresh_motion.borrow().progress.remaining, saved.remaining);
                restored_scene.enable_object(name, true).unwrap();
                assert!(
                    restored.enabled() && restored.visible() && restored_scene.object_active(name)
                );
                assert_eq!(
                    fresh_motion.borrow().running(),
                    automatic,
                    "{name} explicit activation"
                );
            }
        }
    }

    #[test]
    fn automatic_linear_startup_runs_once_and_saved_or_cancelled_states_do_not_rearm_it() {
        let entity = CoreEntity::create("automatic".into(), true);
        let fresh = || {
            let mut motion = stored_linear_motion();
            motion.linear.as_mut().unwrap().automatic_pending = true;
            motion
        };
        let mut original = fresh();
        entity.set_enabled(false);
        original.advance(&entity, 1.);
        assert!(original.linear.as_ref().unwrap().automatic_pending);
        entity.set_enabled(true);
        original.advance(&entity, 0.);
        assert!(!original.running());
        original.advance(&entity, 0.25);
        assert!(original.running());
        assert!(!original.linear.as_ref().unwrap().automatic_pending);
        assert!(!original.start(&entity));
        for _ in 0..24 {
            let snapshot: MotionProgress =
                serde_json::from_str(&serde_json::to_string(&original.snapshot(&entity)).unwrap())
                    .unwrap();
            let reloaded = CoreEntity::create("reloaded".into(), true);
            let mut restored = fresh();
            assert!(restored.restore(&reloaded, snapshot));
            original.advance(&entity, 0.25);
            restored.advance(&reloaded, 0.25);
            assert_eq!(restored.running(), original.running());
            assert_eq!(
                reloaded.transform().borrow().matrix().floats(),
                entity.transform().borrow().matrix().floats()
            );
        }
        assert!(!original.running());
        original.advance(&entity, 10.);
        assert!(!original.running());
        assert!(original.start(&entity));
        original.cancel();
        let mut restored = fresh();
        assert!(restored.restore(&entity, original.snapshot(&entity)));
        restored.advance(&entity, 10.);
        assert!(!restored.running());
        assert!(restored.start(&entity));
    }

    #[test]
    fn stored_linear_platform_round_trips_delays_captured_start_pose_and_settlement() {
        let entity = CoreEntity::create("platform".into(), true);
        entity
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(3., 4., 5.))
            .set_position(&Vec3::new(100., 200., 300.));
        let mut original = stored_linear_motion();
        assert!(original.start(&entity));
        for tick in 0..24 {
            if tick == 4 {
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(70., 80., 90.));
            }
            let snapshot = original.snapshot(&entity);
            let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
            state.set_object_motion("m15\\1\\platform".into(), snapshot);
            let state: Pal4PersistentState =
                serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
            let saved = state.object_motion("m15\\1\\platform").unwrap().clone();
            let reloaded = CoreEntity::create("reloaded".into(), true);
            let mut restored = stored_linear_motion();
            assert!(restored.restore(&reloaded, saved));
            assert_eq!(
                reloaded.transform().borrow().matrix().floats(),
                entity.transform().borrow().matrix().floats()
            );
            assert_eq!(restored.running(), original.running());
            assert_eq!(restored.sound_ready(), original.sound_ready());
            if original.running() {
                assert!(!restored.start(&reloaded));
            }
            original.advance(&entity, 0.25);
            restored.advance(&reloaded, 0.25);
            assert_eq!(
                restored
                    .linear
                    .as_ref()
                    .unwrap()
                    .group
                    .as_ref()
                    .map(|g| g.tasks),
                original
                    .linear
                    .as_ref()
                    .unwrap()
                    .group
                    .as_ref()
                    .map(|g| g.tasks)
            );
            assert_eq!(
                reloaded.transform().borrow().matrix().floats(),
                entity.transform().borrow().matrix().floats()
            );
            assert_eq!(restored.running(), original.running());
        }
        assert!(!original.running());
        original.cancel();
        entity
            .transform()
            .borrow_mut()
            .set_matrix(original.initial_transform);
        let mut restored = stored_linear_motion();
        let reloaded = CoreEntity::create("reset".into(), true);
        assert!(restored.restore(&reloaded, original.snapshot(&entity)));
        assert!(!restored.running());
        assert_eq!(
            reloaded.transform().borrow().matrix().floats(),
            original.initial_transform.floats()
        );
        assert!(restored.start(&reloaded));
    }

    #[test]
    fn stored_linear_platform_rejects_invalid_clocks_or_missing_capture_without_changing_pose() {
        let entity = CoreEntity::create("platform".into(), true);
        let mut original = stored_linear_motion();
        original.start(&entity);
        for _ in 0..7 {
            original.advance(&entity, 0.25);
        }
        assert!(original.sound_ready());
        let valid = original.snapshot(&entity);
        for invalid in 0..4 {
            let mut saved = valid.clone();
            let linear = saved.linear.as_mut().unwrap();
            match invalid {
                0 => linear.tasks.as_mut().unwrap()[1].clock = f32::NAN,
                1 => linear.tasks.as_mut().unwrap()[1].elapsed = -1.,
                2 => linear.start = None,
                _ => linear.pose[0][3] = f32::INFINITY,
            }
            let reloaded = CoreEntity::create("invalid".into(), true);
            assert!(!stored_linear_motion().restore(&reloaded, saved));
            assert_eq!(reloaded.transform().borrow().position().x, 0.);
        }
    }

    #[test]
    fn linear_platform_sound_begins_at_movement_and_survives_until_group_cleanup() {
        let entity = CoreEntity::create("platform".into(), true);
        let mut motion = stored_linear_motion();
        motion.start(&entity);
        for _ in 0..6 {
            motion.advance(&entity, 0.25);
            assert!(!motion.sound_ready());
        }
        motion.advance(&entity, 0.25);
        assert!(motion.sound_ready());
        let events = attach_test_sound(&mut motion);
        assert!(!motion.start(&entity));
        motion.advance(&entity, 2.);
        assert!(motion.sound_ready());
        assert!(!events.lock().unwrap().contains(&"stop"));
        motion.advance(&entity, 0.25);
        assert!(!motion.sound_ready());
        assert_eq!(events.lock().unwrap().last(), Some(&"stop"));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m20_sound_waits_for_movement_and_stops_only_at_group_cleanup_or_cancel() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        for (block, name, first_tick) in [("1", "MO001", 1), ("1Y", "MO002", 4)] {
            let gob = GobFile::read(&mut std::io::Cursor::new(
                vfs.read_to_end(&format!("/gamedata/scenedata/M20/{block}/GameObjs.gob"))
                    .unwrap(),
            ))
            .unwrap();
            let entry = gob
                .entries
                .iter()
                .find(|e| e.name.to_string().unwrap() == name)
                .unwrap();
            let mut motion = ObjectMotion::from_entry(entry, GobObjectType::MACHINE)
                .unwrap()
                .into_inner();
            let entity = CoreEntity::create(name.into(), true);
            assert!(motion.start(&entity));
            assert!(!motion.sound_ready());
            for tick in 1..first_tick {
                motion.advance(&entity, 0.25);
                assert!(!motion.sound_ready(), "{name} tick {tick}");
            }
            motion.advance(&entity, 0.25);
            assert!(motion.sound_ready());
            let events = attach_test_sound(&mut motion);
            assert!(
                !motion.start(&entity),
                "busy touch cannot restart either clock or audio"
            );
            for _ in 0..15 {
                motion.advance(&entity, 0.25);
            }
            assert!(
                motion.sound_ready(),
                "the first movement's loop survives the open hold"
            );
            assert!(events.lock().unwrap().is_empty());
            let before = serde_json::to_value(motion.snapshot(&entity)).unwrap();
            entity.set_enabled(false);
            motion.advance(&entity, 100.);
            assert_eq!(
                serde_json::to_value(motion.snapshot(&entity)).unwrap()["sequential"],
                before["sequential"]
            );
            entity.set_enabled(true);
            for _ in 0..32 {
                motion.advance(&entity, 0.25);
            }
            assert!(!motion.running());
            assert_eq!(*events.lock().unwrap(), ["pause", "resume", "stop"]);
            assert!(
                motion.start(&entity),
                "manual unlimited program can be touched again"
            );
            let events = attach_test_sound(&mut motion);
            motion.cancel();
            motion.advance(&entity, 100.);
            assert!(!motion.running());
            assert_eq!(*events.lock().unwrap(), ["stop"]);
        }
    }

    #[test]
    fn rollback_captures_each_leg_start_and_then_reapplies_the_authored_pose() {
        let entity = CoreEntity::create("bob".into(), true);
        let mut motion = motion();
        entity
            .transform()
            .borrow_mut()
            .set_matrix(motion.initial_transform);
        motion.rollback = Some(RollbackProgram {
            waits: [0., 0., 0.],
            phase: RollbackPhase::Idle,
            repeat: false,
            automatic_pending: false,
            outbound_start: None,
            return_start: None,
            yaw: None,
        });
        assert!(motion.start(&entity));
        motion.advance(&entity, 0.1);
        motion.advance(&entity, 0.1);
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(3., 4., 5.));
        motion.advance(&entity, 0.1);
        motion.advance(&entity, 1.);
        let midpoint = entity.transform().borrow().position();
        assert_eq!([midpoint.x, midpoint.y, midpoint.z], [6.5, 12., -12.5]);
        motion.advance(&entity, 1.);
        for _ in 0..10 {
            motion.advance(&entity, 0.1);
            if matches!(
                motion.rollback.as_ref().unwrap().phase,
                RollbackPhase::Returning(_)
            ) {
                break;
            }
        }
        assert!(matches!(
            motion.rollback.as_ref().unwrap().phase,
            RollbackPhase::Returning(_)
        ));
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(70., 80., 90.));
        entity
            .transform()
            .borrow_mut()
            .scale_local(&Vec3::new(1.5, 2., 2.5));
        motion.advance(&entity, 0.1);
        motion.advance(&entity, 1.);
        let midpoint = entity.transform().borrow().position();
        assert_eq!([midpoint.x, midpoint.y, midpoint.z], [36.5, 42., 47.5]);
        motion.advance(&entity, 1.);
        let returned = entity.transform().borrow().position();
        assert_eq!([returned.x, returned.y, returned.z], [3., 4., 5.]);
        motion.advance(&entity, 0.1);
        let mut expected = Transform::from_matrix(motion.initial_transform);
        expected.scale_local(&Vec3::new(1.5, 2., 2.5));
        let actual = *entity.transform().borrow().matrix();
        for (actual, expected) in actual
            .floats()
            .iter()
            .flatten()
            .zip(expected.matrix().floats().iter().flatten())
        {
            assert!((actual - expected).abs() < 0.0001);
        }
    }

    #[test]
    fn automatic_rollback_waits_for_the_return_before_repeating_and_reset_cancels_it() {
        for remaining in [-1, 1] {
            let entity = CoreEntity::create("bob".into(), true);
            let mut motion = motion();
            entity
                .transform()
                .borrow_mut()
                .set_matrix(motion.initial_transform);
            motion.progress.remaining = remaining;
            motion.rollback = Some(RollbackProgram {
                waits: [0., 0., 0.],
                phase: RollbackPhase::Idle,
                repeat: true,
                automatic_pending: true,
                outbound_start: None,
                return_start: None,
                yaw: None,
            });
            entity.set_enabled(false);
            motion.advance(&entity, 1.);
            assert!(!motion.running());
            entity.set_enabled(true);
            motion.advance(&entity, 0.1);
            assert!(motion.running());
            let mut returned = false;
            for _ in 0..100 {
                motion.advance(&entity, 0.1);
                if !motion.running() {
                    returned = true;
                    break;
                }
            }
            assert!(returned);
            let initial = Transform::from_matrix(motion.initial_transform).position();
            let actual = entity.transform().borrow().position();
            assert_eq!(
                [actual.x, actual.y, actual.z],
                [initial.x, initial.y, initial.z]
            );
            motion.advance(&entity, 0.1);
            assert_eq!(motion.running(), remaining == -1);
            let consumed = motion.progress.remaining;
            motion.cancel();
            motion.advance(&entity, 100.);
            assert!(!motion.running());
            assert_eq!(motion.progress.remaining, consumed);
            assert!(!motion.rollback.as_ref().unwrap().automatic_pending);
        }
    }

    #[test]
    fn combined_motion_captures_each_yaw_and_uses_short_arcs_on_both_legs() {
        fn pose(yaw: f32, position: Vec3, pitch: f32, roll: f32) -> Mat44 {
            let mut transform = Transform::new();
            transform
                .rotate_axis_angle_local(&Vec3::BACK, roll.to_radians())
                .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, pitch.to_radians())
                .scale_local(&Vec3::new(2., 3., 4.))
                .set_position(&position);
            *transform.matrix()
        }
        fn assert_pose(entity: &ComRc<IEntity>, expected: Mat44) {
            for (actual, expected) in entity
                .transform()
                .borrow()
                .matrix()
                .floats()
                .iter()
                .flatten()
                .zip(expected.floats().iter().flatten())
            {
                assert!((actual - expected).abs() < 0.0001, "{actual} != {expected}");
            }
        }
        for (pitch, roll) in [(0_f32, 0_f32), (25., 30.), (180.004, 359.9997)] {
            for (start, target, midpoint, returning, return_midpoint) in [
                (350_f32, 10_f32, 360_f32, 20_f32, 5_f32),
                (10., 350., 0., 340., 355.),
                (45., 90., 67.5, 80., 62.5),
                (70., 110., 90., 120., 95.),
            ] {
                let entity = CoreEntity::create("yaw".into(), true);
                let mut motion = motion();
                motion.progress.remaining = -1;
                entity
                    .transform()
                    .borrow_mut()
                    .set_matrix(pose(0., Vec3::new(0., 0., 0.), 0., 0.));
                motion.rollback = Some(RollbackProgram {
                    waits: [0., 0., 0.],
                    phase: RollbackPhase::Idle,
                    repeat: false,
                    automatic_pending: false,
                    outbound_start: None,
                    return_start: None,
                    yaw: Some(RollbackYaw {
                        target: target.to_radians(),
                        reference: Vec3::new(pitch.to_radians(), 0., roll.to_radians()),
                        outbound_start: None,
                        return_start: None,
                    }),
                });
                assert!(motion.start(&entity));
                motion.advance(&entity, 0.1);
                motion.advance(&entity, 0.1);
                entity.transform().borrow_mut().set_matrix(pose(
                    start,
                    Vec3::new(3., 4., 5.),
                    pitch,
                    roll,
                ));
                motion.advance(&entity, 0.1);
                motion.advance(&entity, 1.);
                assert_pose(
                    &entity,
                    pose(midpoint, Vec3::new(6.5, 12., -12.5), pitch, roll),
                );
                let actual_yaw = motion.platform_yaw(&entity).unwrap();
                assert!((actual_yaw.sin() - midpoint.to_radians().sin()).abs() < 0.0001);
                assert!((actual_yaw.cos() - midpoint.to_radians().cos()).abs() < 0.0001);
                let paused = *entity.transform().borrow().matrix();
                entity.set_enabled(false);
                motion.advance(&entity, 1.);
                assert_eq!(
                    entity.transform().borrow().matrix().floats(),
                    paused.floats()
                );
                entity.set_enabled(true);
                motion.advance(&entity, 1.);
                assert_pose(&entity, pose(target, motion.target, pitch, roll));
                for _ in 0..10 {
                    motion.advance(&entity, 0.1);
                    if matches!(
                        motion.rollback.as_ref().unwrap().phase,
                        RollbackPhase::Returning(_)
                    ) {
                        break;
                    }
                }
                assert!(matches!(
                    motion.rollback.as_ref().unwrap().phase,
                    RollbackPhase::Returning(_)
                ));
                entity.transform().borrow_mut().set_matrix(pose(
                    returning,
                    Vec3::new(70., 80., 90.),
                    pitch + 5.,
                    roll - 4.,
                ));
                motion.advance(&entity, 0.1);
                motion.advance(&entity, 1.);
                assert_pose(
                    &entity,
                    pose(
                        return_midpoint,
                        Vec3::new(36.5, 42., 47.5),
                        pitch + 5.,
                        roll - 4.,
                    ),
                );
                motion.advance(&entity, 1.);
                assert_pose(
                    &entity,
                    pose(start, Vec3::new(3., 4., 5.), pitch + 5., roll - 4.),
                );
                motion.advance(&entity, 0.1);
                assert_pose(
                    &entity,
                    pose(0.4_f32.to_degrees(), Vec3::new(30., 40., 50.), 0., 0.),
                );
                motion.cancel();
                let cancelled = *entity.transform().borrow().matrix();
                motion.advance(&entity, 100.);
                assert_eq!(
                    entity.transform().borrow().matrix().floats(),
                    cancelled.floats()
                );
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_silent_rollback_programs_return_linearly_and_reject_partial_variants() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let mut found = 0;
        for (scene_name, block, names) in [
            ("M13", "1", vec!["SO003"]),
            (
                "M17",
                "5",
                vec![
                    "move1", "move2", "move3", "move4", "move5", "move6", "move7", "move8",
                ],
            ),
            ("Q04", "Q04C", vec!["MO003"]),
        ] {
            let bytes = vfs
                .read_to_end(&format!(
                    "/gamedata/scenedata/{scene_name}/{block}/GameObjs.gob"
                ))
                .unwrap();
            let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
            for name in names {
                let index = gob
                    .entries
                    .iter()
                    .position(|e| e.name.to_string().unwrap() == name)
                    .unwrap();
                let entry = &gob.entries[index];
                let runtime =
                    ObjectMotion::from_entry(entry, gob.header.object_types[index]).unwrap();
                let mut motion = runtime.borrow_mut();
                assert!(motion.rollback.is_some());
                assert!(!motion.stored);
                let entity = CoreEntity::create(name.into(), true);
                entity
                    .transform()
                    .borrow_mut()
                    .set_matrix(motion.initial_transform);
                assert!(motion.start(&entity));
                let mut returning = false;
                for _ in 0..300 {
                    motion.advance(&entity, 0.1);
                    if matches!(&motion.rollback.as_ref().unwrap().phase, RollbackPhase::Returning(group) if group.tasks[0].phase == TaskPhase::Running)
                    {
                        returning = true;
                        break;
                    }
                }
                assert!(returning, "{scene_name}/{block}/{name}");
                assert!(motion.running());
                assert!(!motion.start(&entity));
                let duration = motion.duration;
                motion.advance(&entity, duration / 2.);
                let halfway = entity.transform().borrow().position();
                let start = Transform::from_matrix(motion.initial_transform).position();
                let target = motion.target;
                for (actual, expected) in [
                    (halfway.x, (start.x + target.x) / 2.),
                    (halfway.y, (start.y + target.y) / 2.),
                    (halfway.z, (start.z + target.z) / 2.),
                ] {
                    assert!((actual - expected).abs() < 0.001);
                }
                entity.set_enabled(false);
                motion.advance(&entity, duration);
                let paused = entity.transform().borrow().position();
                assert_eq!(
                    [paused.x, paused.y, paused.z],
                    [halfway.x, halfway.y, halfway.z]
                );
                entity.set_enabled(true);
                motion.advance(&entity, duration / 2.);
                for _ in 0..30 {
                    motion.advance(&entity, 0.1);
                    if !motion.running() {
                        break;
                    }
                }
                assert!(!motion.running());
                assert_eq!(
                    entity.transform().borrow().matrix().floats(),
                    motion.initial_transform.floats()
                );
                motion.cancel();
                motion.advance(&entity, 100.);
                assert!(!motion.running());
                found += 1;
                for property_name in [Fixed::STORE, Fixed::CLIP] {
                    let mut unsupported = entry.clone();
                    for property in &mut unsupported.properties {
                        if let GobProperty::GobPropertyI32(p) = property {
                            if p.name == property_name {
                                p.value = 1;
                            }
                        }
                    }
                    assert!(
                        ObjectMotion::from_entry(&unsupported, gob.header.object_types[index])
                            .is_none()
                    );
                }
            }
        }
        assert_eq!(found, 10);
        for (scene_name, block, name) in [("M14", "3", "ctrl_flat01"), ("Q04", "Q04CY", "MO003")] {
            let bytes = vfs
                .read_to_end(&format!(
                    "/gamedata/scenedata/{scene_name}/{block}/GameObjs.gob"
                ))
                .unwrap();
            let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
            let index = gob
                .entries
                .iter()
                .position(|e| e.name.to_string().unwrap() == name)
                .unwrap();
            assert!(
                ObjectMotion::from_entry(&gob.entries[index], gob.header.object_types[index])
                    .is_none()
            );
        }
    }

    #[test]
    fn motion_is_linear_does_not_restart_and_preserves_later_script_rotation() {
        let entity = CoreEntity::create("lift".into(), true);
        let mut motion = motion();
        assert!(motion.start(&entity));
        assert_eq!(motion.progress.remaining, 0);
        assert!(!motion.start(&entity));
        entity
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 0.3);
        let rotated = *entity.transform().borrow().matrix();
        motion.advance(&entity, 1.);
        let actual = entity.transform().borrow().position();
        assert_eq!([actual.x, actual.y, actual.z], [20., 30., 10.]);
        for row in 0..3 {
            for column in 0..3 {
                assert_eq!(
                    entity.transform().borrow().matrix()[row][column],
                    rotated[row][column]
                );
            }
        }
        entity.set_enabled(false);
        motion.advance(&entity, 1.);
        assert_eq!(motion.progress.elapsed, Some(1.));
        entity.set_enabled(true);
        for delta in [0., -1., f32::NAN, f32::INFINITY] {
            motion.advance(&entity, delta);
        }
        assert_eq!(motion.progress.elapsed, Some(1.));
        motion.advance(&entity, 100.);
        let actual = entity.transform().borrow().position();
        assert_eq!([actual.x, actual.y, actual.z], [10., 20., -30.]);
        assert_eq!(motion.progress.elapsed, Some(2.));
        assert!(!motion.start(&entity));
    }

    #[test]
    fn stored_motion_resumes_at_saved_time_and_restores_completed_pose() {
        let entity = CoreEntity::create("lift".into(), true);
        let mut original = motion();
        assert!(original.start(&entity));
        original.advance(&entity, 0.5);
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
        state.set_object_motion("m07\\6\\dy".into(), original.progress.clone());
        let state: Pal4PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        let mut restored = motion();
        restored.progress = state.object_motion("m07\\6\\dy").unwrap().clone();
        restored.apply_pose(&entity);
        assert_eq!(restored.progress.remaining, 0);
        restored.advance(&entity, 1.5);
        let actual = entity.transform().borrow().position();
        assert_eq!([actual.x, actual.y, actual.z], [10., 20., -30.]);
        let mut completed = motion();
        completed.progress = restored.progress.clone();
        completed.apply_pose(&entity);
        assert_eq!(
            entity.transform().borrow().matrix().floats(),
            Transform::from_matrix(restored.initial_transform)
                .set_position(&restored.target)
                .matrix()
                .floats()
        );
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_motion_metadata_reset_sound_and_unsupported_platforms() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        for (scene_name, block, name, stored, sound) in [
            ("M07", "6", "dy", true, None),
            ("M07", "7", "ladder", false, None),
            ("M07", "1", "huaRongDoor01", true, Some("wc001")),
            ("M08", "2", "door01", true, Some("WJ069")),
        ] {
            let bytes = vfs
                .read_to_end(&format!(
                    "/gamedata/scenedata/{scene_name}/{block}/GameObjs.gob"
                ))
                .unwrap();
            let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
            let index = gob
                .entries
                .iter()
                .position(|entry| entry.name.to_string().unwrap() == name)
                .unwrap();
            let entry = &gob.entries[index];
            let parsed = ObjectMotion::from_entry(entry, gob.header.object_types[index]).unwrap();
            assert_eq!(parsed.borrow().stored, stored);
            assert_eq!(parsed.borrow().sound.as_deref(), sound);
            if let Some(sound) = sound {
                assert!(
                    vfs.read_to_end(&format!("/gamedata/PALSound/{sound}.wav"))
                        .is_ok()
                );
                let mut unsupported = entry.clone();
                for property in &mut unsupported.parameters {
                    if let GobProperty::GobPropertyObjectArray(array) = property {
                        for task in &mut array.0 {
                            for property in &mut task.properties {
                                if let GobProperty::GobPropertyI32(property) = property {
                                    if property.name == Task::MOVE_SOUND_TIME {
                                        property.value = 1;
                                    }
                                }
                            }
                        }
                    }
                }
                assert!(ObjectMotion::from_entry(&unsupported, GobObjectType::MACHINE).is_none());
            }
            let entity = CoreEntity::create(name.into(), true);
            let component = Pal4ObjectComponent::create(
                entry.clone(),
                GobObjectType::MACHINE,
                Mat44::new_identity(),
            );
            entity.add_component(
                IPal4ObjectComponent::uuid(),
                component.query_interface::<IComponent>().unwrap(),
            );
            entity.add_tag(TAG_OBJECT);
            let pending = ScriptObjectMotion::new(&entity, 1., Vec3::new(10., 20., 30.)).unwrap();
            let replaced = pending.completed.clone();
            let component_impl = component.inner::<Pal4ObjectComponent>();
            *component_impl.script_motion.borrow_mut() = Some(pending);
            let replacement =
                ScriptObjectMotion::new(&entity, 2., Vec3::new(20., 30., 40.)).unwrap();
            let unloaded = replacement.completed.clone();
            *component_impl.script_motion.borrow_mut() = Some(replacement);
            assert!(replaced.get());
            assert!(!unloaded.get());
            component
                .query_interface::<IComponent>()
                .unwrap()
                .on_unloading();
            assert!(unloaded.get());
            let mut scene = Pal4Scene::new_empty();
            scene.scene.add_entity(entity.clone());
            let motion = component
                .inner::<Pal4ObjectComponent>()
                .motion
                .as_ref()
                .unwrap();
            let initial = motion.borrow().initial_transform;
            assert!(motion.borrow_mut().start(&entity));
            let duration = motion.borrow().duration;
            motion.borrow_mut().advance(&entity, duration / 2.);
            let halfway = entity.transform().borrow().position();
            let start = Transform::from_matrix(initial).position();
            let target = motion.borrow().target;
            assert!((halfway.y - (start.y + target.y) / 2.).abs() < 0.0001);
            let exhausted = motion.borrow().progress.remaining == 0;
            if !exhausted {
                assert!(scene.reset_object(name));
                motion.borrow_mut().advance(&entity, duration);
                assert_eq!(
                    entity.transform().borrow().matrix().floats(),
                    initial.floats()
                );
                assert!(motion.borrow_mut().start(&entity));
            }
            motion.borrow_mut().advance(&entity, duration);
            let actual = entity.transform().borrow().position();
            assert_eq!(
                [actual.x, actual.y, actual.z],
                [target.x, target.y, target.z]
            );
            if exhausted {
                assert!(scene.reset_object(name));
                assert!(!motion.borrow_mut().start(&entity));
                assert_eq!(
                    entity.transform().borrow().matrix().floats(),
                    initial.floats()
                );
            }
            let events = attach_test_sound(&mut motion.borrow_mut());
            component
                .query_interface::<IComponent>()
                .unwrap()
                .on_unloading();
            assert_eq!(*events.lock().unwrap(), ["stop"]);
        }
        for (scene, block, name) in [
            ("M14", "3", "ctrl_flat01"), // unsupported controller compound
            ("M17", "4", "rotate1"),     // different task program
        ] {
            let bytes = vfs
                .read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
                .unwrap();
            let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
            let index = gob
                .entries
                .iter()
                .position(|entry| entry.name.to_string().unwrap() == name)
                .unwrap();
            assert!(
                ObjectMotion::from_entry(&gob.entries[index], gob.header.object_types[index])
                    .is_none()
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_linear_platforms_restore_tasks_and_tilted_poses_and_reach_their_targets() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        for (block, name, stored, sound) in [
            ("1", "JPuzzleA01", true, Some("WE136")),
            ("1", "JPuzzleA03", true, None),
            ("1", "JPuzzleA05", true, None),
            ("1", "JPuzzleB04", true, Some("WE136")),
            ("1", "JPuzzleB05", true, Some("wc009")),
            ("1", "JPuzzleB06", true, Some("wc009")),
            ("1", "JPuzzleC05", false, None),
            ("1", "JPuzzleD_1", true, Some("WE136")),
            ("1", "JPuzzleD_2", true, None),
            ("1", "JPuzzleD_9", true, None),
            ("1", "JPuzzleE_5", false, Some("wc009")),
            ("1", "JPuzzleE_8", false, None),
            ("2", "JPuzzleF_1", true, None),
            ("2", "JPuzzleF_2", true, None),
            ("2", "JPuzzleF_5", true, Some("WE136")),
            ("2", "JPuzzleF_6", true, None),
            ("2", "JPuzzleG_2", false, None),
            ("2", "JPuzzleG_7", false, None),
            ("2", "JPuzzleH_1", true, None),
            ("2", "JPuzzleH_11", true, None),
            ("2", "JPuzzleH_3", true, None),
            ("2", "JPuzzleH_8", true, Some("WE136")),
            ("2", "JPuzzleI_13", false, None),
            ("2", "JPuzzleI_14", false, None),
            ("2", "JPuzzleI_9", false, None),
        ] {
            let bytes = vfs
                .read_to_end(&format!("/gamedata/scenedata/M15/{block}/GameObjs.gob"))
                .unwrap();
            let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
            let entry = gob
                .entries
                .iter()
                .find(|e| e.name.to_string().unwrap() == name)
                .unwrap();
            let parsed = ObjectMotion::from_entry(entry, GobObjectType::FLOAT).unwrap();
            let mut original = parsed.borrow_mut();
            assert_eq!(original.stored, stored);
            assert_eq!(original.sound.as_deref(), sound);
            assert_eq!(original.progress.remaining, -1);
            if let Some(sound) = sound {
                assert!(
                    vfs.read_to_end(&format!("/gamedata/PALSound/{sound}.wav"))
                        .is_ok()
                );
            }
            let entity = CoreEntity::create(name.into(), true);
            entity
                .transform()
                .borrow_mut()
                .set_matrix(original.initial_transform);
            assert!(original.start(&entity));
            let step = 0.125;
            let mut ticks = 0;
            while original.running() {
                let saved: MotionProgress = serde_json::from_str(
                    &serde_json::to_string(&original.snapshot(&entity)).unwrap(),
                )
                .unwrap();
                let restored = ObjectMotion::from_entry(entry, GobObjectType::FLOAT).unwrap();
                let mut restored = restored.borrow_mut();
                let reloaded = CoreEntity::create("reloaded".into(), true);
                assert!(restored.restore(&reloaded, saved));
                original.advance(&entity, step);
                restored.advance(&reloaded, step);
                assert_eq!(
                    reloaded.transform().borrow().matrix().floats(),
                    entity.transform().borrow().matrix().floats(),
                    "{name} tick {ticks}"
                );
                assert_eq!(restored.sound_ready(), original.sound_ready());
                ticks += 1;
                assert!(ticks < 500);
            }
            let position = entity.transform().borrow().position();
            assert_eq!(
                [position.x, position.y, position.z],
                [original.target.x, original.target.y, original.target.z]
            );
            assert!(!original.sound_ready());
            assert!(entity.visible());
            assert!(entity.enabled());
            assert!(original.start(&entity));
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_platform_start_pose_defaults_only_absent_components_not_invalid_values() {
        use common::store_ext::StoreExt2;
        use fileformats::{
            binrw::BinRead,
            pal4::gob::{GobFile, GobPropertyF32, GobPropertyI32},
        };
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let bytes = vfs
            .read_to_end("/gamedata/scenedata/M15/1/GameObjs.gob")
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let mut entry = gob
            .entries
            .into_iter()
            .find(|entry| entry.name.to_string().unwrap() == "trans04")
            .unwrap();
        let fields = [
            Task::START_POS_X,
            Task::START_POS_Y,
            Task::START_POS_Z,
            Task::START_ROT_X,
            Task::START_ROT_Y,
            Task::START_ROT_Z,
        ];
        let list = entry
            .parameters
            .iter()
            .position(|property| property.name().starts_with(Machine::TASK_LIST_PREFIX))
            .unwrap();
        let GobProperty::GobPropertyObjectArray(array) = &mut entry.parameters[list] else {
            unreachable!();
        };
        array.0[0]
            .properties
            .retain(|property| !fields.contains(&property.name()));
        let motion = ObjectMotion::from_entry(&entry, GobObjectType::FLOAT).unwrap();
        assert_eq!(
            motion.borrow().initial_transform.floats(),
            Mat44::new_identity().floats()
        );
        for field in fields {
            for property in [
                GobProperty::GobPropertyF32(GobPropertyF32 {
                    ty: 2,
                    name: field.into(),
                    value: f32::NAN,
                }),
                GobProperty::GobPropertyI32(GobPropertyI32 {
                    ty: 1,
                    name: field.into(),
                    value: 0,
                }),
            ] {
                let mut invalid = entry.clone();
                let GobProperty::GobPropertyObjectArray(array) = &mut invalid.parameters[list]
                else {
                    unreachable!();
                };
                array.0[0].properties.push(property);
                assert!(ObjectMotion::from_entry(&invalid, GobObjectType::FLOAT).is_none());
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_stored_returns_restore_every_task_phase_and_captured_pose() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M14/3/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        for name in [
            "trans01", "trans03", "trans04", "trans05", "trans06", "trans07",
        ] {
            let entry = gob
                .entries
                .iter()
                .find(|e| e.name.to_string().unwrap() == name)
                .unwrap();
            let fresh = || {
                ObjectMotion::from_entry(entry, GobObjectType::FLOAT)
                    .unwrap()
                    .into_inner()
            };
            let mut original = fresh();
            assert!(original.stored);
            let entity = CoreEntity::create(name.into(), true);
            entity
                .transform()
                .borrow_mut()
                .set_matrix(original.initial_transform);
            let mut outbound = false;
            let mut returning = false;
            for _ in 0..180 {
                let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
                state.set_object_motion(name.into(), original.snapshot(&entity));
                let saved: Pal4PersistentState =
                    serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
                let reloaded = CoreEntity::create("reloaded".into(), true);
                let mut restored = fresh();
                assert!(restored.restore(&reloaded, saved.object_motion(name).unwrap().clone()));
                assert_eq!(
                    entity.transform().borrow().matrix().floats(),
                    reloaded.transform().borrow().matrix().floats()
                );
                original.advance(&entity, 0.1);
                restored.advance(&reloaded, 0.1);
                assert_eq!(
                    entity.transform().borrow().matrix().floats(),
                    reloaded.transform().borrow().matrix().floats(),
                    "{name}"
                );
                assert_eq!(
                    serde_json::to_value(original.snapshot(&entity)).unwrap(),
                    serde_json::to_value(restored.snapshot(&reloaded)).unwrap()
                );
                outbound |= matches!(
                    original.rollback.as_ref().unwrap().phase,
                    RollbackPhase::Outbound(_)
                ) && original.progress.elapsed == Some(original.duration);
                returning |= matches!(
                    original.rollback.as_ref().unwrap().phase,
                    RollbackPhase::Returning(_)
                );
            }
            assert!(outbound && returning && !original.running(), "{name}");
            for (actual, expected) in entity
                .transform()
                .borrow()
                .matrix()
                .floats()
                .iter()
                .flatten()
                .zip(original.initial_transform.floats().iter().flatten())
            {
                assert!((actual - expected).abs() < 0.0001);
            }
            original.cancel();
            let mut restored = fresh();
            assert!(restored.restore(&entity, original.snapshot(&entity)));
            restored.advance(&entity, 100.);
            assert!(!restored.running());
        }
    }

    #[test]
    fn stored_return_rejects_invalid_capture_or_task_cursor_without_mutation() {
        let fresh = || {
            let mut motion = motion();
            motion.rollback = Some(RollbackProgram {
                waits: [0., 0., 0.],
                phase: RollbackPhase::Idle,
                repeat: false,
                automatic_pending: true,
                outbound_start: None,
                return_start: None,
                yaw: Some(RollbackYaw {
                    target: 1.,
                    reference: Vec3::new(0., 0.4, 0.),
                    outbound_start: None,
                    return_start: None,
                }),
            });
            motion
        };
        let entity = CoreEntity::create("original".into(), true);
        let mut original = fresh();
        for _ in 0..5 {
            original.advance(&entity, 0.1);
        }
        let valid = original.snapshot(&entity);
        for case in 0..5 {
            let mut saved = valid.clone();
            let rollback = saved.rollback.as_mut().unwrap();
            match case {
                0 => rollback.outbound_start = None,
                1 => rollback.outbound_rotation = Some(Vec3::new(f32::NAN, 0., 0.)),
                2 => rollback.automatic_pending = true,
                3 => {
                    if let RollbackCursor::Outbound(tasks) = &mut rollback.phase {
                        tasks[0].phase = TaskPhase::Waiting;
                    }
                }
                _ => {
                    if let RollbackCursor::Outbound(tasks) = &mut rollback.phase {
                        tasks[1].elapsed = 100.;
                    }
                }
            }
            let reloaded = CoreEntity::create("reloaded".into(), true);
            let before = *reloaded.transform().borrow().matrix();
            let mut restored = fresh();
            assert!(!restored.restore(&reloaded, saved));
            assert_eq!(
                reloaded.transform().borrow().matrix().floats(),
                before.floats()
            );
            assert!(!restored.running());
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_combined_platforms_reach_target_yaw_and_complete_repeatable_returns() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        for (block, name) in [
            ("1", "trans06"),
            ("1", "trans10"),
            ("2", "trans01"),
            ("2", "trans02"),
            ("2", "trans03"),
            ("2", "trans04"),
            ("2", "trans07"),
            ("2", "trans11"),
            ("2", "trans12"),
            ("2", "trans17"),
            ("2", "trans18"),
            ("2", "trans21"),
        ] {
            let bytes = vfs
                .read_to_end(&format!("/gamedata/scenedata/M15/{block}/GameObjs.gob"))
                .unwrap();
            let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
            let entry = gob
                .entries
                .iter()
                .find(|entry| entry.name.to_string().unwrap() == name)
                .unwrap();
            let motion = ObjectMotion::from_entry(entry, GobObjectType::FLOAT).unwrap();
            let mut motion = motion.borrow_mut();
            let entity = CoreEntity::create(name.into(), true);
            let component = Pal4ObjectComponent::create(
                entry.clone(),
                GobObjectType::FLOAT,
                motion.initial_transform,
            );
            entity.add_component(
                IPal4ObjectComponent::uuid(),
                component.query_interface::<IComponent>().unwrap(),
            );
            entity
                .transform()
                .borrow_mut()
                .set_matrix(motion.initial_transform);
            assert!(!motion.stored);
            for _ in 0..3 {
                let mut reached_target = false;
                for _ in 0..500 {
                    motion.advance(&entity, 0.1);
                    if matches!(
                        motion.rollback.as_ref().unwrap().phase,
                        RollbackPhase::Outbound(_)
                    ) && motion.progress.elapsed == Some(motion.duration)
                    {
                        let position = entity.transform().borrow().position();
                        assert_eq!(
                            [position.x, position.y, position.z],
                            [motion.target.x, motion.target.y, motion.target.z]
                        );
                        let target = motion
                            .rollback
                            .as_ref()
                            .unwrap()
                            .yaw
                            .as_ref()
                            .unwrap()
                            .target;
                        let actual = super::super::platforms::yaw(&entity);
                        assert!((actual.sin() - target.sin()).abs() < 0.0001);
                        assert!((actual.cos() - target.cos()).abs() < 0.0001);
                        let rotation = &motion
                            .rollback
                            .as_ref()
                            .unwrap()
                            .yaw
                            .as_ref()
                            .unwrap()
                            .reference;
                        let mut expected = Transform::new();
                        expected
                            .rotate_axis_angle_local(&Vec3::BACK, rotation.z)
                            .rotate_axis_angle_local(&Vec3::UP, target)
                            .rotate_axis_angle_local(&Vec3::EAST, rotation.x)
                            .set_position(&motion.target);
                        for (actual, expected) in entity
                            .transform()
                            .borrow()
                            .matrix()
                            .floats()
                            .iter()
                            .flatten()
                            .zip(expected.matrix().floats().iter().flatten())
                        {
                            assert!((actual - expected).abs() < 0.0001, "{name} target matrix");
                        }

                        reached_target = true;
                    }
                    if !motion.running() {
                        break;
                    }
                }
                assert!(reached_target, "{name} did not reach its target");
                assert!(!motion.running());
                for (actual, expected) in entity
                    .transform()
                    .borrow()
                    .matrix()
                    .floats()
                    .iter()
                    .flatten()
                    .zip(motion.initial_transform.floats().iter().flatten())
                {
                    assert!((actual - expected).abs() < 0.0001, "{name}");
                }
                assert!(motion.start(&entity));
                assert!(!motion.start(&entity));
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_auto_platform_can_restart_after_return_despite_authored_single_use_count() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        for (scene, block, name) in [
            ("M17", "2", "trans01"),
            ("M15", "1", "trans02"),
            ("M15", "1", "trans03"),
            ("M15", "1", "trans04"),
        ] {
            let bytes = vfs
                .read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
                .unwrap();
            let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
            let index = gob
                .entries
                .iter()
                .position(|entry| entry.name.to_string().unwrap() == name)
                .unwrap();
            let motion =
                ObjectMotion::from_entry(&gob.entries[index], gob.header.object_types[index])
                    .unwrap();
            let mut motion = motion.borrow_mut();
            let entity = CoreEntity::create(name.into(), true);
            for _ in 0..3 {
                for _ in 0..300 {
                    motion.advance(&entity, 0.1);
                }
                assert!(!motion.running());
                assert_eq!(
                    entity.transform().borrow().matrix().floats(),
                    motion.initial_transform.floats()
                );
                assert!(entity.visible());
                assert!(entity.enabled());
                assert!(motion.start(&entity));
                assert!(!motion.start(&entity));
            }
        }
    }
}
