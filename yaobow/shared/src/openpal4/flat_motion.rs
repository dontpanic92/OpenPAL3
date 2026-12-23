use crate::compat::rw::deferred::RwDeferredEntityExt;
use crosscom::ComRc;
use fileformats::pal4::gob::{
    GobEntry, GobFixedProperty as Fixed, GobFloatProperty as Float, GobGomTaskProperty as Task,
    GobMachineProperty as Machine, GobObjectType, GobProperty,
};
use radiance::{
    comdef::{IEntity, IEntityExt},
    math::{Mat44, Transform, Vec3},
};
use serde::{Deserialize, Serialize};

use super::mechanisms::{MotionTaskClock, MotionTaskEvent, TaskPhase};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct FlatMotionProgress {
    tasks: Option<[MotionTaskClock; 6]>,
    leg_start: Option<Vec3>,
    pose: Mat44,
}

impl FlatMotionProgress {
    pub fn elapsed(&self) -> Option<f32> {
        self.tasks.as_ref().map(|tasks| {
            if tasks[2].phase != TaskPhase::Waiting {
                tasks[2].elapsed
            } else {
                tasks[1].elapsed
            }
        })
    }
}

#[derive(Clone, Debug)]
struct FlatLeg {
    target: Vec3,
    duration: f32,
    sound: String,
}

/// Native 6-task floating platform sequence `[16, 0, 0, 15, 15, 15]` (M14/3 `flat01`/`flat02`):
/// start pose -> move up -> stationary hold -> deactivate 3 effect walls.
pub(super) struct FlatMotion {
    pub initial_transform: Mat44,
    legs: [FlatLeg; 2],
    waits: [f32; 6],
    targets: [String; 3],
    tasks: Option<[MotionTaskClock; 6]>,
    leg_start: Option<Vec3>,
    pending_sound: Option<String>,
    pending_deactivations: Vec<String>,
}

impl FlatMotion {
    pub fn from_entry(entry: &GobEntry, kind: u32) -> Option<Self> {
        let integer = |name, default| {
            entry
                .get_property(name)
                .or_else(|| entry.get_parameter(name))
                .and_then(GobProperty::value_i32)
                .unwrap_or(default)
        };
        if kind != GobObjectType::FLOAT
            || entry.flags != [1, 0, 0]
            || !super::platforms::supported_metadata(entry)
            || integer(Float::TOUCH_TYPE, 1) != 1
            || integer(Float::AUTO_TOUCH, 0) != 0
            || integer(Machine::AUTO_TOUCH, 0) != 0
            || integer(Machine::REPEAT, 0) != 0
            || integer(Fixed::STORE, 0) != 1
            || integer(Fixed::RESEARCH_NUM, -1) != 1
            || integer(Fixed::CAMERA_COLLIDE, 0) != 0
        {
            return None;
        }
        let tasks: Vec<_> = entry
            .parameters
            .iter()
            .filter_map(|property| match property {
                GobProperty::GobPropertyObjectArray(array)
                    if property.name().starts_with(Machine::TASK_LIST_PREFIX) =>
                {
                    Some(&array.0)
                }
                _ => None,
            })
            .flatten()
            .collect();
        if tasks.len() != 6 {
            return None;
        }
        let scalar = |task: &fileformats::pal4::gob::GobObject, name: &str| {
            task.get_property(name)?
                .value_f32()
                .filter(|v| v.is_finite())
        };
        let mut waits = [0.; 6];
        for (i, (task, expected)) in tasks.iter().zip([16, 0, 0, 15, 15, 15]).enumerate() {
            if task.get_property(Task::TYPE)?.value_i32()? != expected
                || task.get_property(Task::WAIT_MODE)?.value_i32()? != 1
            {
                return None;
            }
            waits[i] = scalar(task, Task::WAIT_TIME)?;
            let duration = scalar(task, Task::EXPT_TIME)?;
            if waits[i] < 0.
                || if matches!(i, 1 | 2) {
                    duration <= 0.
                } else {
                    duration != 0.
                }
            {
                return None;
            }
        }
        let vector = |index: usize, names: [&str; 3]| {
            let values: Option<Vec<f32>> = names
                .into_iter()
                .map(|name| scalar(tasks[index], name))
                .collect();
            let values = values?;
            Some(Vec3::new(values[0], values[1], values[2]))
        };
        let start_pos = vector(0, [Task::START_POS_X, Task::START_POS_Y, Task::START_POS_Z])?;
        let start_rot = vector(0, [Task::START_ROT_X, Task::START_ROT_Y, Task::START_ROT_Z])?;
        let scale = entry
            .get_property(Fixed::SCALE)
            .map_or(Some(1.), GobProperty::value_f32)?;
        if !scale.is_finite() || scale <= 0. {
            return None;
        }
        let mut legs = Vec::with_capacity(2);
        for index in [1, 2] {
            let task = tasks[index];
            if task.get_property(Task::MOVE_EFFECT_NAME)?.value_string()? != ""
                || task.get_property(Task::MOVE_SOUND_TIME)?.value_i32()? != 1
            {
                return None;
            }
            let sound = task
                .get_property(Task::MOVE_SOUND_NAME)?
                .value_string()?
                .to_string();
            if sound.is_empty() || sound.contains(['/', '\\', '.', ':']) {
                return None;
            }
            let target = vector(
                index,
                [
                    Task::MOVE_TARGET_X,
                    Task::MOVE_TARGET_Y,
                    Task::MOVE_TARGET_Z,
                ],
            )?;
            let duration = scalar(task, Task::EXPT_TIME)?;
            legs.push(FlatLeg {
                target,
                duration,
                sound,
            });
        }
        let mut targets = Vec::with_capacity(3);
        for index in 3..6 {
            let task = tasks[index];
            if task.get_property(Task::ACTIVE_OBJECT_CTRL)?.value_i32()? != 0 {
                return None;
            }
            let name = task
                .get_property(Task::ACTIVE_OBJECT_NAME)?
                .value_string()?
                .to_string();
            if name.is_empty() || name.contains(['/', '\\', '.', ':']) {
                return None;
            }
            targets.push(name);
        }
        let mut transform = Transform::new();
        transform
            .scale_local(&Vec3::new(scale, scale, scale))
            .rotate_axis_angle_local(&Vec3::BACK, start_rot.z.to_radians())
            .rotate_axis_angle_local(&Vec3::UP, start_rot.y.to_radians())
            .rotate_axis_angle_local(&Vec3::EAST, start_rot.x.to_radians())
            .set_position(&start_pos);
        Some(Self {
            initial_transform: *transform.matrix(),
            legs: legs.try_into().ok()?,
            waits,
            targets: targets.try_into().ok()?,
            tasks: None,
            leg_start: None,
            pending_sound: None,
            pending_deactivations: Vec::new(),
        })
    }

    pub fn targets(&self) -> &[String; 3] {
        &self.targets
    }

    pub fn sounds(&self) -> [&str; 2] {
        [self.legs[0].sound.as_str(), self.legs[1].sound.as_str()]
    }

    pub fn final_target(&self) -> Vec3 {
        self.legs[1].target
    }

    pub fn total_duration(&self) -> f32 {
        self.legs[0].duration + self.legs[1].duration
    }

    pub fn running(&self) -> bool {
        self.tasks.is_some()
    }

    pub fn start(&mut self) -> bool {
        if self.tasks.is_some() {
            return false;
        }
        self.tasks = Some([MotionTaskClock::new(); 6]);
        self.leg_start = None;
        self.pending_sound = None;
        self.pending_deactivations.clear();
        true
    }

    pub fn cancel(&mut self) {
        self.tasks = None;
        self.leg_start = None;
        self.pending_sound = None;
        self.pending_deactivations.clear();
    }

    pub fn take_sound(&mut self) -> Option<String> {
        self.pending_sound.take()
    }

    pub fn take_deactivations(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_deactivations)
    }

    pub fn advance(&mut self, entity: &ComRc<IEntity>, delta: f32) -> Option<f32> {
        let mut tasks = self.tasks?;
        if tasks.iter().all(|task| task.phase == TaskPhase::Finished) {
            self.cancel();
            return None;
        }
        for i in 0..6 {
            if tasks[i].phase == TaskPhase::Finished {
                continue;
            }
            let duration = match i {
                1 => Some(self.legs[0].duration),
                2 => Some(self.legs[1].duration),
                _ => None,
            };
            let predecessor = i.checked_sub(1).map(|p| tasks[p]);
            match tasks[i].advance(i, predecessor, delta, self.waits[i], duration) {
                Some(MotionTaskEvent::Started(0)) => {
                    entity
                        .transform()
                        .borrow_mut()
                        .set_matrix(self.initial_transform);
                    entity
                        .inner::<radiance::scene::CoreEntity>()
                        .mark_deferred_frame();
                }
                Some(MotionTaskEvent::Started(1)) => {
                    self.leg_start = Some(entity.transform().borrow().position());
                    self.pending_sound = Some(self.legs[0].sound.clone());
                }
                Some(MotionTaskEvent::Started(2)) => {
                    self.leg_start = Some(entity.transform().borrow().position());
                    self.pending_sound = Some(self.legs[1].sound.clone());
                }
                Some(MotionTaskEvent::Started(index @ 3..=5)) => {
                    self.pending_deactivations
                        .push(self.targets[index - 3].clone());
                }
                Some(MotionTaskEvent::Moved(elapsed)) if matches!(i, 1 | 2) => {
                    let leg = &self.legs[i - 1];
                    let start = self.leg_start.unwrap();
                    let amount = elapsed / leg.duration;
                    entity.transform().borrow_mut().set_position(&Vec3::new(
                        start.x * (1. - amount) + leg.target.x * amount,
                        start.y * (1. - amount) + leg.target.y * amount,
                        start.z * (1. - amount) + leg.target.z * amount,
                    ));
                    entity
                        .inner::<radiance::scene::CoreEntity>()
                        .mark_deferred_frame();
                }
                _ => {}
            }
        }
        self.tasks = Some(tasks);
        Some(if tasks[2].phase != TaskPhase::Waiting {
            tasks[2].elapsed
        } else {
            tasks[1].elapsed
        })
    }

    pub fn snapshot(&self, entity: &ComRc<IEntity>) -> FlatMotionProgress {
        FlatMotionProgress {
            tasks: self.tasks,
            leg_start: self.leg_start,
            pose: *entity.transform().borrow().matrix(),
        }
    }

    pub fn restore(&mut self, entity: &ComRc<IEntity>, progress: FlatMotionProgress) -> bool {
        let finite = |p: Vec3| [p.x, p.y, p.z].into_iter().all(f32::is_finite);
        if !progress
            .pose
            .floats()
            .iter()
            .flatten()
            .all(|v| v.is_finite())
            || progress.leg_start.is_some_and(|p| !finite(p))
        {
            return false;
        }
        if let Some(tasks) = progress.tasks {
            if tasks.iter().enumerate().any(|(i, task)| {
                let duration = match i {
                    1 => self.legs[0].duration,
                    2 => self.legs[1].duration,
                    _ => 0.,
                };
                ![task.clock, task.elapsed, task.finished_at]
                    .into_iter()
                    .all(|v| v.is_finite() && v >= 0.)
                    || task.finished_at > task.clock
                    || task.elapsed > duration
                    || (task.phase == TaskPhase::Waiting
                        && (task.elapsed != 0. || task.finished_at != 0.))
                    || (task.phase == TaskPhase::Running && task.finished_at != 0.)
                    || (task.phase == TaskPhase::Finished && task.elapsed != duration)
                    || (task.phase == TaskPhase::Finished && task.finished_at != task.clock)
                    || (task.phase != TaskPhase::Waiting
                        && !task.ready_mode_one(i.checked_sub(1).map(|p| tasks[p]), self.waits[i]))
            }) || ((tasks[1].phase != TaskPhase::Waiting
                || tasks[2].phase != TaskPhase::Waiting)
                && progress.leg_start.is_none())
            {
                return false;
            }
            self.tasks = Some(tasks);
            self.leg_start = progress.leg_start;
            self.pending_sound = if tasks[2].phase == TaskPhase::Running {
                Some(self.legs[1].sound.clone())
            } else if tasks[1].phase == TaskPhase::Running {
                Some(self.legs[0].sound.clone())
            } else {
                None
            };
        } else {
            self.tasks = None;
            self.leg_start = None;
            self.pending_sound = None;
        }
        self.pending_deactivations.clear();
        entity.transform().borrow_mut().set_matrix(progress.pose);
        entity
            .inner::<radiance::scene::CoreEntity>()
            .mark_deferred_frame();
        true
    }
}
