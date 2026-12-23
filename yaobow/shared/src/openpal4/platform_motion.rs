use crate::compat::rw::deferred::RwDeferredEntityExt;
use crosscom::ComRc;
use fileformats::pal4::gob::{
    GobEntry, GobFixedProperty as Fixed, GobFloatProperty as Float, GobGomTaskProperty as Task,
    GobMachineProperty as Machine, GobObject, GobObjectType, GobProperty,
};
use radiance::{
    comdef::{IEntity, IEntityExt},
    math::{Mat44, Transform, Vec3},
};
use serde::{Deserialize, Serialize};

use super::mechanisms::{
    MotionTaskClock, MotionTaskEvent, TaskPhase, captured_rotation, shortest_yaw_delta,
};

struct Leg {
    target: Vec3,
    duration: f32,
    wait: f32,
    yaw: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum Phase {
    Idle,
    Outbound,
    Returning,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Capture {
    position: Vec3,
    rotation: Option<Vec3>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct SequentialProgress {
    phase: Phase,
    clocks: Vec<MotionTaskClock>,
    outbound: Vec<Option<Capture>>,
    returning: Vec<Option<Capture>>,
    automatic_pending: bool,
    pose: Mat44,
}

pub(super) struct SequentialMotion {
    pub initial_transform: Mat44,
    pub stored: bool,
    pub sound: Option<String>,
    reference: Vec3,
    legs: Vec<Leg>,
    start_wait: f32,
    rollback_wait: Option<f32>,
    repeat: bool,
    group_relative: bool,
    progress: SequentialProgress,
}

impl SequentialMotion {
    pub fn from_entry(entry: &GobEntry, kind: u32) -> Option<Self> {
        let integer = |name, default| {
            entry
                .get_property(name)
                .or_else(|| entry.get_parameter(name))
                .and_then(GobProperty::value_i32)
                .unwrap_or(default)
        };
        let floating = kind == GobObjectType::FLOAT;
        let group_relative = !floating
            && integer(Machine::AUTO_TOUCH, 0) == 0
            && integer(Machine::REPEAT, 0) == 0
            && integer(Fixed::STORE, 0) == 0
            && integer(Fixed::CLIP, 0) == 0;
        let supported = if floating {
            super::platforms::supported_motion_metadata(entry)
                && integer(Float::TOUCH_TYPE, 1) == 1
                && matches!(integer(Float::AUTO_TOUCH, 0), 0 | 1)
                && matches!(integer(Machine::REPEAT, 0), 0 | 1)
        } else {
            kind == GobObjectType::MACHINE
                && entry.active != 0
                && entry
                    .research_function
                    .to_string()
                    .is_ok_and(|name| name.is_empty())
                && (group_relative
                    || (integer(Machine::AUTO_TOUCH, 0) == 1 && integer(Machine::REPEAT, 0) == 1))
                && integer(Fixed::RESEARCH_NUM, -1) == -1
                && matches!(integer(Fixed::STORE, 0), 0 | 1)
                && matches!(integer(Fixed::CLIP, 0), 0 | 1)
                && integer(Fixed::AUTO_DISAPPEAR, 0) == 0
                && integer(Fixed::HIDE, 0) == 0
                && integer(Fixed::MARKER, 0) == 0
                && integer(Fixed::VALIDFOR, -1) == -1
                && !entry.parameters.iter().any(|property| {
                    property.name().starts_with("PAL4_GAMEOBJECT_float")
                        || property.name() == "PAL4_GameObject-obstacle"
                        || matches!(property, GobProperty::GobPropertyObjectArray(array)
                        if property.name() == Machine::CONDITION
                            && array.0.iter().any(|condition| {
                                condition.get_property(Machine::PROPID)
                                    .and_then(GobProperty::value_i32)
                                    .is_some_and(|id| id >= 0)
                            }))
                })
        };
        if !supported {
            return None;
        }
        let tasks: Vec<_> = entry
            .parameters
            .iter()
            .filter_map(|p| match p {
                GobProperty::GobPropertyObjectArray(array)
                    if p.name().starts_with(Machine::TASK_LIST_PREFIX) =>
                {
                    Some(&array.0)
                }
                _ => None,
            })
            .flatten()
            .collect();
        if tasks.len() < 3 || (!floating && tasks.len() != 3) {
            return None;
        }
        let scalar = |task: &GobObject, name| {
            task.get_property(name)?
                .value_f32()
                .filter(|v| v.is_finite())
        };
        let ty = |task: &GobObject| task.get_property(Task::TYPE)?.value_i32();
        let start = tasks[0];
        let rollback = (ty(tasks[tasks.len() - 1]) == Some(6)).then_some(tasks[tasks.len() - 1]);
        if !floating {
            if rollback.is_some() {
                return None;
            }
        } else if rollback.is_some() {
            if tasks.len() < 4 || integer(Float::AUTO_TOUCH, 0) != 1 {
                return None;
            }
        } else if integer(Float::AUTO_TOUCH, 0) != 0
            || integer(Machine::REPEAT, 0) != 0
            || integer(Fixed::STORE, 0) != 0
            || !super::platforms::supported_metadata(entry)
        {
            return None;
        }
        if ty(start) != Some(16)
            || scalar(start, Task::EXPT_TIME) != Some(0.)
            || rollback.is_some_and(|task| scalar(task, Task::EXPT_TIME) != Some(0.))
            || tasks.iter().any(|t| {
                t.get_property(Task::WAIT_MODE)
                    .and_then(GobProperty::value_i32)
                    != Some(if group_relative { 2 } else { 1 })
                    || !scalar(t, Task::WAIT_TIME).is_some_and(|v| v >= 0.)
            })
        {
            return None;
        }
        let start_scalar = |name| match start.get_property(name) {
            None if floating => Some(0.),
            _ => scalar(start, name),
        };
        let reference = Vec3::new(
            start_scalar(Task::START_ROT_X)?.to_radians(),
            start_scalar(Task::START_ROT_Y)?.to_radians(),
            start_scalar(Task::START_ROT_Z)?.to_radians(),
        );
        let scale = entry
            .get_property(Fixed::SCALE)
            .and_then(GobProperty::value_f32)
            .unwrap_or(1.);
        if !scale.is_finite() || scale <= 0. {
            return None;
        }
        let mut initial = Transform::new();
        initial
            .rotate_axis_angle_local(&Vec3::BACK, reference.z)
            .rotate_axis_angle_local(&Vec3::UP, reference.y)
            .rotate_axis_angle_local(&Vec3::EAST, reference.x)
            .scale_local(&Vec3::new(scale, scale, scale))
            .set_position(&Vec3::new(
                start_scalar(Task::START_POS_X)?,
                start_scalar(Task::START_POS_Y)?,
                start_scalar(Task::START_POS_Z)?,
            ));
        let mut legs = Vec::new();
        let mut movement_sound = None;
        for task in &tasks[1..tasks.len() - usize::from(rollback.is_some())] {
            let combined = ty(task)? == 10;
            if !matches!(ty(task), Some(0 | 10)) || (!floating && combined) {
                return None;
            }
            let (positions, effect, sound) = if combined {
                (
                    [
                        Task::MOVMENT_POS_X,
                        Task::MOVMENT_POS_Y,
                        Task::MOVMENT_POS_Z,
                    ],
                    Task::MOVMENT_EFFECT_NAME,
                    Task::MOVMENT_SOUND_NAME,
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
                )
            };
            if task.get_property(effect)?.value_string()? != "" {
                return None;
            }
            let sound = task.get_property(sound)?.value_string()?;
            if !sound.is_empty() {
                if !group_relative
                    || !legs.is_empty()
                    || task.get_property(Task::MOVE_SOUND_TIME)?.value_i32()? != -1
                {
                    return None;
                }
                movement_sound = Some(sound.to_string());
            }
            let yaw = if combined {
                scalar(task, Task::MOVMENT_ROT_X)?;
                scalar(task, Task::MOVMENT_ROT_Z)?;
                Some(
                    scalar(task, Task::MOVMENT_ROT_Y)
                        .filter(|v| (0. ..=360.).contains(v))?
                        .to_radians(),
                )
            } else {
                None
            };
            legs.push(Leg {
                target: Vec3::new(
                    scalar(task, positions[0])?,
                    scalar(task, positions[1])?,
                    scalar(task, positions[2])?,
                ),
                duration: scalar(task, Task::EXPT_TIME).filter(|v| *v > 0.)?,
                wait: scalar(task, Task::WAIT_TIME)?,
                yaw,
            });
        }
        Some(Self {
            initial_transform: *initial.matrix(),
            stored: integer(Fixed::STORE, 0) != 0,
            sound: movement_sound,
            reference,
            start_wait: scalar(start, Task::WAIT_TIME)?,
            rollback_wait: rollback.and_then(|task| scalar(task, Task::WAIT_TIME)),
            repeat: integer(Machine::REPEAT, 0) != 0,
            group_relative,
            progress: SequentialProgress {
                phase: Phase::Idle,
                clocks: Vec::new(),
                outbound: vec![None; legs.len()],
                returning: vec![None; legs.len()],
                automatic_pending: rollback.is_some() || (!floating && !group_relative),
                pose: *initial.matrix(),
            },
            legs,
        })
    }

    pub fn running(&self) -> bool {
        self.progress.phase != Phase::Idle
    }

    pub(super) fn automatic_pending(&self) -> bool {
        self.progress.automatic_pending
    }

    pub fn sound_ready(&self) -> bool {
        self.progress
            .clocks
            .get(1)
            .is_some_and(|clock| clock.phase != TaskPhase::Waiting)
    }

    pub fn start(&mut self) {
        self.progress.phase = Phase::Outbound;
        self.progress.clocks = vec![
            MotionTaskClock::new();
            self.legs.len() + 1 + usize::from(self.rollback_wait.is_some())
        ];
        self.progress.outbound.fill(None);
        self.progress.returning.fill(None);
        self.progress.automatic_pending = false;
    }

    pub fn cancel(&mut self) {
        self.progress.phase = Phase::Idle;
        self.progress.clocks.clear();
        self.progress.outbound.fill(None);
        self.progress.returning.fill(None);
        self.progress.automatic_pending = false;
    }

    fn leg_index(&self, index: usize) -> Option<usize> {
        if self.progress.phase == Phase::Returning {
            (index < self.legs.len()).then(|| self.legs.len() - index - 1)
        } else {
            (index > 0 && index <= self.legs.len()).then(|| index - 1)
        }
    }

    fn wait(&self, index: usize) -> f32 {
        self.leg_index(index)
            .map(|i| self.legs[i].wait)
            .unwrap_or_else(|| {
                if self.progress.phase == Phase::Returning {
                    if index == self.legs.len() {
                        self.start_wait
                    } else {
                        0.
                    }
                } else if index == 0 {
                    self.start_wait
                } else {
                    self.rollback_wait.unwrap_or(0.)
                }
            })
    }

    pub fn advance(&mut self, entity: &ComRc<IEntity>, delta: f32) {
        if self.progress.automatic_pending {
            self.start();
            return;
        }
        if !self.running() {
            return;
        }
        if self
            .progress
            .clocks
            .iter()
            .all(|t| t.phase == TaskPhase::Finished)
        {
            if self.progress.phase == Phase::Outbound && self.rollback_wait.is_some() {
                self.progress.phase = Phase::Returning;
                self.progress.clocks.fill(MotionTaskClock::new());
            } else {
                self.progress.phase = Phase::Idle;
                self.progress.clocks.clear();
                self.progress.automatic_pending = self.repeat;
            }
            return;
        }
        for index in 0..self.progress.clocks.len() {
            if self.progress.clocks[index].phase == TaskPhase::Finished {
                continue;
            }
            let previous = index.checked_sub(1).map(|i| self.progress.clocks[i]);
            let leg = self.leg_index(index);
            let duration = leg.map(|i| self.legs[i].duration);
            let wait = self.wait(index);
            let event = if self.group_relative {
                self.progress.clocks[index].advance_group_relative(index, delta, wait, duration)
            } else {
                self.progress.clocks[index].advance(index, previous, delta, wait, duration)
            };
            match event {
                Some(MotionTaskEvent::Started(_)) => {
                    if let Some(i) = leg {
                        let capture = Capture {
                            position: entity.transform().borrow().position(),
                            rotation: self.legs[i].yaw.map(|_| {
                                captured_rotation(
                                    entity.transform().borrow().matrix(),
                                    &self.reference,
                                )
                            }),
                        };
                        if self.progress.phase == Phase::Returning {
                            self.progress.returning[i] = Some(capture);
                        } else {
                            self.progress.outbound[i] = Some(capture);
                        }
                    } else if index == 0 || index == self.legs.len() {
                        self.apply_initial(entity);
                    }
                }
                Some(MotionTaskEvent::Moved(elapsed)) => {
                    self.apply_leg(entity, leg.unwrap(), elapsed)
                }
                None => {}
            }
        }
    }

    fn apply_initial(&self, entity: &ComRc<IEntity>) {
        let transform = entity.transform();
        let mut transform = transform.borrow_mut();
        let mut pose = self.initial_transform;
        for column in 0..3 {
            let length = |m: &Mat44| (0..3).map(|r| m[r][column].powi(2)).sum::<f32>().sqrt();
            let ratio = length(transform.matrix()) / length(&pose);
            for row in 0..3 {
                pose[row][column] *= ratio;
            }
        }
        transform.set_matrix(pose);
        entity
            .inner::<radiance::scene::CoreEntity>()
            .mark_deferred_frame();
    }

    fn apply_leg(&self, entity: &ComRc<IEntity>, i: usize, elapsed: f32) {
        let returning = self.progress.phase == Phase::Returning;
        let capture = if returning {
            &self.progress.returning[i]
        } else {
            &self.progress.outbound[i]
        }
        .as_ref()
        .unwrap();
        let amount = elapsed / self.legs[i].duration;
        let target = if returning {
            self.progress.outbound[i].as_ref().unwrap().position
        } else {
            self.legs[i].target
        };
        let transform = entity.transform();
        let mut transform = transform.borrow_mut();
        if let Some(start) = &capture.rotation {
            let yaw = if returning {
                self.progress.outbound[i]
                    .as_ref()
                    .unwrap()
                    .rotation
                    .as_ref()
                    .unwrap()
                    .y
            } else {
                self.legs[i].yaw.unwrap()
            };
            let scale = |column: usize| {
                (0..3)
                    .map(|r| transform.matrix()[r][column].powi(2))
                    .sum::<f32>()
                    .sqrt()
            };
            let mut pose = Transform::new();
            pose.rotate_axis_angle_local(&Vec3::BACK, start.z)
                .rotate_axis_angle_local(
                    &Vec3::UP,
                    start.y + shortest_yaw_delta(start.y, yaw) * amount,
                )
                .rotate_axis_angle_local(&Vec3::EAST, start.x)
                .scale_local(&Vec3::new(scale(0), scale(1), scale(2)));
            transform.set_matrix(*pose.matrix());
        }
        transform.set_position(&Vec3::lerp(&capture.position, &target, amount));
        entity
            .inner::<radiance::scene::CoreEntity>()
            .mark_deferred_frame();
    }

    pub fn yaw(&self, entity: &ComRc<IEntity>) -> f32 {
        captured_rotation(entity.transform().borrow().matrix(), &self.reference).y
    }

    pub fn snapshot(&self, entity: &ComRc<IEntity>) -> SequentialProgress {
        let mut saved = self.progress.clone();
        saved.pose = *entity.transform().borrow().matrix();
        saved
    }

    pub fn restore(&mut self, entity: &ComRc<IEntity>, saved: SequentialProgress) -> bool {
        let n = self.legs.len();
        let finite = |v: &Vec3| [v.x, v.y, v.z].iter().all(|v| v.is_finite());
        if saved.outbound.len() != n
            || saved.returning.len() != n
            || !saved.pose.floats().iter().flatten().all(|v| v.is_finite())
            || saved
                .outbound
                .iter()
                .chain(&saved.returning)
                .enumerate()
                .any(|(i, capture)| {
                    capture.as_ref().is_some_and(|c| {
                        !finite(&c.position)
                            || c.rotation.as_ref().is_some_and(|r| !finite(r))
                            || c.rotation.is_some() != self.legs[i % n].yaw.is_some()
                    })
                })
            || (saved.phase == Phase::Idle && !saved.clocks.is_empty())
            || (saved.phase != Phase::Idle
                && (saved.clocks.len() != n + 1 + usize::from(self.rollback_wait.is_some())
                    || saved.automatic_pending))
            || (self.rollback_wait.is_none()
                && (saved.phase == Phase::Returning
                    || (saved.automatic_pending && !self.repeat)
                    || saved.returning.iter().any(Option::is_some)))
        {
            return false;
        }
        for (index, clock) in saved.clocks.iter().enumerate() {
            let leg = if saved.phase == Phase::Returning {
                (index < n).then(|| n - index - 1)
            } else {
                (index > 0 && index <= n).then(|| index - 1)
            };
            if ![clock.clock, clock.elapsed, clock.finished_at]
                .iter()
                .all(|v| v.is_finite() && *v >= 0.)
                || clock.finished_at > clock.clock
                || (clock.phase == TaskPhase::Waiting
                    && (clock.elapsed != 0. || clock.finished_at != 0.))
                || (clock.phase == TaskPhase::Running && clock.finished_at != 0.)
                || (!self.group_relative
                    && index > 0
                    && clock.phase != TaskPhase::Waiting
                    && saved.clocks[index - 1].phase != TaskPhase::Finished)
                || leg.is_some_and(|i| {
                    clock.elapsed > self.legs[i].duration
                        || (clock.phase == TaskPhase::Finished
                            && clock.elapsed != self.legs[i].duration)
                })
                || (leg.is_none() && clock.elapsed != 0.)
                || (clock.phase != TaskPhase::Waiting
                    && leg.is_some_and(|i| {
                        saved.outbound[i].is_none()
                            || (saved.phase == Phase::Returning && saved.returning[i].is_none())
                    }))
            {
                return false;
            }
        }
        if saved.phase == Phase::Returning && saved.outbound.iter().any(Option::is_none) {
            return false;
        }
        entity.transform().borrow_mut().set_matrix(saved.pose);
        entity
            .inner::<radiance::scene::CoreEntity>()
            .mark_deferred_frame();
        self.progress = saved;
        true
    }
}

#[cfg(test)]
#[path = "platform_motion_tests.rs"]
mod tests;
