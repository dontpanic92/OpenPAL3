use std::{cell::Cell, rc::Rc};

use crate::compat::rw::deferred::RwDeferredEntityExt;
use crosscom::ComRc;
use fileformats::pal4::{
    cam::CameraOrbitTarget,
    gob::{
        GobEntry, GobFixedProperty as Fixed, GobFloatProperty as Float, GobGomTaskProperty as Task,
        GobMachineProperty as Machine, GobObjectType, GobProperty,
    },
};
use radiance::{
    audio::AudioMemorySource,
    comdef::{IEntity, IEntityExt},
    math::{Mat44, Transform, Vec3},
};
use serde::{Deserialize, Serialize};

use super::{
    mechanisms::{MotionTaskClock, MotionTaskEvent, TaskPhase},
    vm_context::CameraOrbit,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct TraversalProgress {
    remaining: i32,
    active: bool,
    visible: bool,
    pose: Mat44,
    tasks: Option<Vec<MotionTaskClock>>,
    movement_start: Option<Vec3>,
    camera: Option<CameraOrbit>,
}

impl TraversalProgress {
    pub fn running(&self) -> bool {
        self.tasks.is_some()
    }
}

pub(super) enum TraversalEvent {
    Lock,
    Sound,
    Camera,
    CameraPose(Vec3, Vec3),
    TouchOther(String),
    Activate,
    Seek,
    Script(String),
    Unlock,
}

#[derive(Clone, Debug)]
enum TraversalKind {
    /// `[13, 16, 0, 11, 15, 12, 14]` (M14/3 `ctrl_trans02`/`ctrl_trans08`).
    Direct,
    /// `[13, 16, 0, 11, 17, 12, 15, 2, 14]` (M14/3 `ctrl_flat01`/`ctrl_flat02`).
    Flat {
        linked_name: String,
        touch_wait_mode: i32,
        script_name: String,
    },
}

pub(crate) struct TraversalController {
    pub render_ready: bool,
    pub camera_name: String,
    pub target_name: String,
    pub sound_name: String,
    pub sound_looping: bool,
    pub input: Rc<Cell<bool>>,
    pub sound_source: Option<Box<dyn AudioMemorySource>>,
    kind: TraversalKind,
    start: Mat44,
    target: Vec3,
    duration: f32,
    waits: Vec<f32>,
    camera_spec: Option<(CameraOrbitTarget, f32)>,
    progress: TraversalProgress,
}

impl TraversalController {
    pub fn from_entry(entry: &GobEntry, kind: u32, initial: Mat44) -> Option<Self> {
        let integer = |name, default| {
            entry
                .get_property(name)
                .or_else(|| entry.get_parameter(name))
                .and_then(GobProperty::value_i32)
                .unwrap_or(default)
        };
        if kind != GobObjectType::FLOAT
            || entry.flags != [1, 0, 0]
            || !entry
                .position
                .iter()
                .chain(&entry.rotation)
                .all(|value| value.is_finite())
            || !initial
                .floats()
                .iter()
                .flatten()
                .all(|value| value.is_finite())
            || !super::platforms::supported_metadata(entry)
            || integer(Float::TOUCH_TYPE, 1) != 0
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
        let (expected_types, activate_index, traversal_kind): (&[i32], usize, TraversalKind) =
            match tasks.len() {
                7 => (&[13, 16, 0, 11, 15, 12, 14], 4, TraversalKind::Direct),
                9 => {
                    let touch_wait_mode = tasks[4].get_property(Task::WAIT_MODE)?.value_i32()?;
                    if !matches!(touch_wait_mode, 1 | 2)
                        || tasks[4].get_property(Task::TOUCH_OTHER_WAIT)?.value_i32()? != 1
                        || tasks[7].get_property(Task::SCRIPT_WAIT)?.value_i32()? != 0
                    {
                        return None;
                    }
                    let linked_name = tasks[4]
                        .get_property(Task::TOUCH_OTHER_NAME)?
                        .value_string()?
                        .to_string();
                    let script_name = tasks[7]
                        .get_property(Task::SCRIPT_FUNC)?
                        .value_string()?
                        .to_string();
                    if [&linked_name, &script_name]
                        .into_iter()
                        .any(|name| name.is_empty() || name.contains(['/', '\\', '.', ':']))
                    {
                        return None;
                    }
                    (
                        &[13, 16, 0, 11, 17, 12, 15, 2, 14],
                        6,
                        TraversalKind::Flat {
                            linked_name,
                            touch_wait_mode,
                            script_name,
                        },
                    )
                }
                _ => return None,
            };
        let mut waits = Vec::with_capacity(tasks.len());
        for (i, (task, expected)) in tasks.iter().zip(expected_types).enumerate() {
            let expected_wait_mode = match &traversal_kind {
                TraversalKind::Flat {
                    touch_wait_mode, ..
                } if i == 4 => *touch_wait_mode,
                _ => 1,
            };
            if task.get_property(Task::TYPE)?.value_i32()? != *expected
                || task.get_property(Task::WAIT_MODE)?.value_i32()? != expected_wait_mode
            {
                return None;
            }
            let wait = task.get_property(Task::WAIT_TIME)?.value_f32()?;
            let duration = task.get_property(Task::EXPT_TIME)?.value_f32()?;
            if !wait.is_finite()
                || wait < 0.
                || !duration.is_finite()
                || if i == 2 {
                    duration <= 0.
                } else {
                    duration != 0.
                }
            {
                return None;
            }
            waits.push(wait);
        }
        let vector = |task: usize, names: [&str; 3]| {
            let values: Option<Vec<f32>> = names
                .into_iter()
                .map(|name| {
                    tasks[task]
                        .get_property(name)?
                        .value_f32()
                        .filter(|v| v.is_finite())
                })
                .collect();
            let values = values?;
            Some(Vec3::new(values[0], values[1], values[2]))
        };
        let position = vector(1, [Task::START_POS_X, Task::START_POS_Y, Task::START_POS_Z])?;
        let rotation = vector(1, [Task::START_ROT_X, Task::START_ROT_Y, Task::START_ROT_Z])?;
        let target = vector(
            2,
            [
                Task::MOVE_TARGET_X,
                Task::MOVE_TARGET_Y,
                Task::MOVE_TARGET_Z,
            ],
        )?;
        let scale = entry
            .get_property(Fixed::SCALE)
            .map_or(Some(1.), GobProperty::value_f32)?;
        let sound_time = tasks[2].get_property(Task::MOVE_SOUND_TIME)?.value_i32()?;
        let sound_valid = match traversal_kind {
            TraversalKind::Direct => sound_time == -1,
            TraversalKind::Flat { .. } => matches!(sound_time, -1 | 1),
        };
        if !scale.is_finite()
            || scale <= 0.
            || !sound_valid
            || tasks[2]
                .get_property(Task::MOVE_EFFECT_NAME)?
                .value_string()?
                != ""
            || tasks[3].get_property(Task::CAMERA_AUTOSEEK)?.value_i32()? != 0
            || tasks[activate_index]
                .get_property(Task::ACTIVE_OBJECT_CTRL)?
                .value_i32()?
                != 1
        {
            return None;
        }
        let sound_name = tasks[2]
            .get_property(Task::MOVE_SOUND_NAME)?
            .value_string()?
            .to_string();
        let camera_name = tasks[3]
            .get_property(Task::CAMERA_FILENAME)?
            .value_string()?
            .to_string();
        let target_name = tasks[activate_index]
            .get_property(Task::ACTIVE_OBJECT_NAME)?
            .value_string()?
            .to_string();
        if [&sound_name, &camera_name, &target_name]
            .into_iter()
            .any(|name| name.is_empty() || name.contains(['/', '\\', '.', ':']))
        {
            return None;
        }
        let mut start = Transform::new();
        start
            .scale_local(&Vec3::new(scale, scale, scale))
            .rotate_axis_angle_local(&Vec3::BACK, rotation.z.to_radians())
            .rotate_axis_angle_local(&Vec3::UP, rotation.y.to_radians())
            .rotate_axis_angle_local(&Vec3::EAST, rotation.x.to_radians())
            .set_position(&position);
        Some(Self {
            render_ready: false,
            camera_name,
            target_name,
            sound_name,
            sound_looping: sound_time == -1,
            input: Rc::new(Cell::new(false)),
            sound_source: None,
            kind: traversal_kind,
            start: *start.matrix(),
            target,
            duration: tasks[2].get_property(Task::EXPT_TIME)?.value_f32()?,
            waits,
            camera_spec: None,
            progress: TraversalProgress {
                remaining: 1,
                active: entry.active != 0,
                visible: !entry.is_initially_hidden(),
                pose: initial,
                tasks: None,
                movement_start: None,
                camera: None,
            },
        })
    }

    pub fn linked_name(&self) -> Option<&str> {
        match &self.kind {
            TraversalKind::Direct => None,
            TraversalKind::Flat { linked_name, .. } => Some(linked_name.as_str()),
        }
    }

    pub fn script_name(&self) -> Option<&str> {
        match &self.kind {
            TraversalKind::Direct => None,
            TraversalKind::Flat { script_name, .. } => Some(script_name.as_str()),
        }
    }

    fn task_count(&self) -> usize {
        self.waits.len()
    }

    pub fn bind_camera(&mut self, spec: (CameraOrbitTarget, f32)) {
        self.camera_spec = Some(spec);
    }

    pub fn camera_spec(&self) -> Option<(CameraOrbitTarget, f32)> {
        self.camera_spec
    }

    pub fn available(&self) -> bool {
        self.render_ready && self.progress.remaining > 0 && !self.running()
    }

    pub fn running(&self) -> bool {
        self.progress.tasks.is_some()
    }

    pub fn active(&self) -> bool {
        self.progress.active
    }

    pub fn camera_running(&self) -> bool {
        self.progress
            .tasks
            .as_ref()
            .is_some_and(|tasks| tasks[3].phase == TaskPhase::Running)
    }

    pub fn start(&mut self) -> bool {
        if !self.available() || self.camera_spec.is_none() {
            return false;
        }
        self.progress.remaining -= 1;
        self.progress.tasks = Some(vec![MotionTaskClock::new(); self.task_count()]);
        self.progress.movement_start = None;
        self.progress.camera = None;
        true
    }

    pub(super) fn capture_camera(&mut self, orbit: CameraOrbit) {
        self.progress.camera = Some(orbit);
    }

    pub(super) fn finish_camera_playback(&mut self) {
        if let Some((_, duration)) = self.camera_spec
            && let Some(tasks) = &mut self.progress.tasks
            && tasks[3].phase == TaskPhase::Running
        {
            let task = &mut tasks[3];
            task.elapsed = duration;
            task.finished_at = task.clock;
            task.phase = TaskPhase::Finished;
        }
    }

    pub fn sound_ready(&self) -> bool {
        self.progress.tasks.as_ref().is_some_and(|tasks| {
            if self.sound_looping {
                tasks[2].phase != TaskPhase::Waiting
            } else {
                tasks[2].phase == TaskPhase::Running
            }
        })
    }

    pub fn stop_sound(&mut self) {
        if let Some(mut source) = self.sound_source.take() {
            source.stop();
        }
    }

    pub fn cancel(&mut self) {
        self.progress.tasks = None;
        self.progress.camera = None;
        self.input.set(false);
        self.stop_sound();
    }

    pub fn reset(&mut self) {
        self.cancel();
        self.progress.movement_start = None;
    }

    pub(super) fn advance(
        &mut self,
        entity: &ComRc<IEntity>,
        delta: f32,
        linked_running: bool,
    ) -> Vec<TraversalEvent> {
        let mut events = Vec::new();
        if !delta.is_finite() || delta <= 0. || !entity.enabled() {
            return events;
        }
        let Some(mut tasks) = self.progress.tasks.take() else {
            return events;
        };
        if let Some(source) = self.sound_source.as_mut() {
            source.update();
        }
        if tasks.iter().all(|task| task.phase == TaskPhase::Finished) {
            self.cancel();
            return events;
        }
        for i in 0..tasks.len() {
            if tasks[i].phase == TaskPhase::Finished {
                continue;
            }
            if let TraversalKind::Flat {
                linked_name,
                touch_wait_mode,
                ..
            } = &self.kind
                && i == 4
            {
                match tasks[i].phase {
                    TaskPhase::Waiting => {
                        let predecessor = tasks[i - 1];
                        let started = if *touch_wait_mode == 2 {
                            tasks[i].advance_group_relative(i, delta, self.waits[i], None)
                        } else {
                            tasks[i].advance(i, Some(predecessor), delta, self.waits[i], None)
                        };
                        if matches!(started, Some(MotionTaskEvent::Started(4))) {
                            events.push(TraversalEvent::TouchOther(linked_name.clone()));
                        }
                    }
                    TaskPhase::Running => {
                        tasks[i].clock += delta;
                        if !linked_running {
                            tasks[i].finished_at = tasks[i].clock;
                            tasks[i].phase = TaskPhase::Finished;
                        }
                    }
                    TaskPhase::Finished => {}
                }
                continue;
            }
            let duration = match i {
                2 => Some(self.duration),
                3 => self.camera_spec.map(|spec| spec.1),
                _ => None,
            };
            let predecessor = i.checked_sub(1).map(|p| tasks[p]);
            match tasks[i].advance(i, predecessor, delta, self.waits[i], duration) {
                Some(MotionTaskEvent::Started(0)) => {
                    self.input.set(true);
                    events.push(TraversalEvent::Lock);
                }
                Some(MotionTaskEvent::Started(1)) => {
                    entity.transform().borrow_mut().set_matrix(self.start);
                    entity
                        .inner::<radiance::scene::CoreEntity>()
                        .mark_deferred_frame();
                }
                Some(MotionTaskEvent::Started(2)) => {
                    self.progress.movement_start = Some(entity.transform().borrow().position());
                    events.push(TraversalEvent::Sound);
                }
                Some(MotionTaskEvent::Started(3)) => events.push(TraversalEvent::Camera),
                Some(MotionTaskEvent::Started(index)) => match &self.kind {
                    TraversalKind::Direct => match index {
                        4 => events.push(TraversalEvent::Activate),
                        5 => events.push(TraversalEvent::Seek),
                        6 => {
                            self.input.set(false);
                            events.push(TraversalEvent::Unlock);
                        }
                        _ => {}
                    },
                    TraversalKind::Flat { script_name, .. } => match index {
                        5 => events.push(TraversalEvent::Seek),
                        6 => events.push(TraversalEvent::Activate),
                        7 => events.push(TraversalEvent::Script(script_name.clone())),
                        8 => {
                            self.input.set(false);
                            events.push(TraversalEvent::Unlock);
                        }
                        _ => {}
                    },
                },
                Some(MotionTaskEvent::Moved(elapsed)) if i == 2 => {
                    let start = self.progress.movement_start.unwrap();
                    let amount = elapsed / self.duration;
                    entity.transform().borrow_mut().set_position(&Vec3::new(
                        start.x * (1. - amount) + self.target.x * amount,
                        start.y * (1. - amount) + self.target.y * amount,
                        start.z * (1. - amount) + self.target.z * amount,
                    ));
                    entity
                        .inner::<radiance::scene::CoreEntity>()
                        .mark_deferred_frame();
                }
                Some(MotionTaskEvent::Moved(elapsed)) if i == 3 => {
                    if let Some(camera) = &self.progress.camera {
                        let (eye, target) = camera.pose(elapsed / duration.unwrap());
                        events.push(TraversalEvent::CameraPose(eye, target));
                    }
                }
                _ => {}
            }
        }
        self.progress.tasks = Some(tasks);
        events
    }

    pub fn snapshot(&self, entity: &ComRc<IEntity>, active: bool) -> TraversalProgress {
        let mut progress = self.progress.clone();
        progress.pose = *entity.transform().borrow().matrix();
        progress.active = active;
        progress.visible = entity.visible();
        progress
    }

    pub fn restore(&mut self, entity: &ComRc<IEntity>, progress: TraversalProgress) -> bool {
        let finite = |point: Vec3| [point.x, point.y, point.z].into_iter().all(f32::is_finite);
        if !self.render_ready
            || self.camera_spec.is_none()
            || !matches!(progress.remaining, 0 | 1)
            || !progress
                .pose
                .floats()
                .iter()
                .flatten()
                .all(|v| v.is_finite())
            || progress.movement_start.is_some_and(|p| !finite(p))
            || progress
                .camera
                .as_ref()
                .is_some_and(|camera| !camera.valid())
        {
            return false;
        }
        let unlock_index = self.task_count() - 1;
        let mode2_touch = matches!(
            self.kind,
            TraversalKind::Flat {
                touch_wait_mode: 2,
                ..
            }
        );
        if let Some(tasks) = progress.tasks.as_ref() {
            if tasks.len() != self.task_count()
                || progress.remaining != 0
                || !progress.active
                || tasks.iter().enumerate().any(|(i, task)| {
                    let duration = match i {
                        2 => self.duration,
                        3 => self.camera_spec.unwrap().1,
                        _ => 0.,
                    };
                    let mode2 = mode2_touch && i == 4;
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
                            && if mode2 {
                                task.clock < self.waits[i]
                            } else {
                                !task.ready_mode_one(
                                    i.checked_sub(1).map(|p| tasks[p]),
                                    self.waits[i],
                                )
                            })
                })
                || (tasks[2].phase != TaskPhase::Waiting && progress.movement_start.is_none())
                || (tasks[3].phase != TaskPhase::Waiting && progress.camera.is_none())
                || (tasks[3].phase == TaskPhase::Waiting && progress.camera.is_some())
            {
                return false;
            }
        } else if progress.camera.is_some() {
            return false;
        }
        self.stop_sound();
        entity.transform().borrow_mut().set_matrix(progress.pose);
        entity
            .inner::<radiance::scene::CoreEntity>()
            .mark_deferred_frame();
        entity.set_enabled(progress.active);
        entity.set_visible(progress.visible);
        self.input.set(progress.tasks.as_ref().is_some_and(|tasks| {
            tasks[0].phase != TaskPhase::Waiting && tasks[unlock_index].phase == TaskPhase::Waiting
        }));
        self.progress = progress;
        true
    }
}

impl Drop for TraversalController {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::scene::CoreEntity;

    fn fixture() -> (TraversalController, ComRc<IEntity>) {
        let entity = CoreEntity::create("button".into(), true);
        let target = CameraOrbitTarget {
            look_at: [100., 0., 0.],
            cached_eye: [100., 100., -300.],
            cached_look_at: [100., 0., 0.],
            distance: 412.,
        };
        (
            TraversalController {
                render_ready: true,
                camera_name: "view".into(),
                target_name: "transport".into(),
                sound_name: "we016".into(),
                sound_looping: true,
                input: Rc::new(Cell::new(false)),
                sound_source: None,
                kind: TraversalKind::Direct,
                start: Mat44::new_identity(),
                target: Vec3::new(0., -4., 0.),
                duration: 1.2,
                waits: vec![0., 0., 0., 0., 0., 1.5, 0.],
                camera_spec: Some((target, 3.)),
                progress: TraversalProgress {
                    remaining: 1,
                    active: true,
                    visible: true,
                    pose: Mat44::new_identity(),
                    tasks: None,
                    movement_start: None,
                    camera: None,
                },
            },
            entity,
        )
    }

    fn tick_with(
        controller: &mut TraversalController,
        entity: &ComRc<IEntity>,
        linked_running: bool,
    ) -> Vec<u8> {
        controller
            .advance(entity, 0.25, linked_running)
            .into_iter()
            .map(|event| match event {
                TraversalEvent::Lock => 0,
                TraversalEvent::Sound => 2,
                TraversalEvent::Camera => {
                    controller.capture_camera(
                        CameraOrbit::new(
                            Vec3::new(10., 50., -200.),
                            Vec3::new(10., 0., 0.),
                            controller.camera_spec().unwrap().0,
                        )
                        .unwrap(),
                    );
                    3
                }
                TraversalEvent::CameraPose(eye, target) => {
                    assert!(
                        [eye.x, eye.y, eye.z, target.x, target.y, target.z]
                            .into_iter()
                            .all(f32::is_finite)
                    );
                    7
                }
                TraversalEvent::Activate => 4,
                TraversalEvent::Seek => 5,
                TraversalEvent::Unlock => 6,
                TraversalEvent::TouchOther(_) => 8,
                TraversalEvent::Script(_) => 9,
            })
            .collect()
    }

    fn tick(controller: &mut TraversalController, entity: &ComRc<IEntity>) -> Vec<u8> {
        tick_with(controller, entity, false)
    }

    #[test]
    fn traversal_restore_accepts_native_mode_one_start_boundaries() {
        let quarter_ulp = (1. - 1.0_f32.next_down()) * 0.25;
        for (index, waits, steps) in [
            (0, [0.5, 0.], [0.5, 0., 0.]),
            (
                1,
                [0., 1.0_f32.next_down()],
                [quarter_ulp, 2. * quarter_ulp, 1.],
            ),
        ] {
            let (mut original, entity) = fixture();
            original.waits[..2].copy_from_slice(&waits);
            assert!(original.start());
            for delta in steps {
                original.advance(&entity, delta, false);
            }
            let saved = original.snapshot(&entity, true);
            assert_eq!(
                saved.tasks.as_ref().unwrap()[index].phase,
                TaskPhase::Running
            );

            let (mut restored, reloaded) = fixture();
            restored.waits[..2].copy_from_slice(&waits);
            let mut early = saved.clone();
            let task = &mut early.tasks.as_mut().unwrap()[index];
            task.clock = task.clock.next_down();
            assert!(!restored.restore(&reloaded, early));
            assert!(restored.restore(&reloaded, saved));
            assert!(restored.input.get());
            assert_eq!(tick(&mut restored, &reloaded), tick(&mut original, &entity));
        }
    }

    #[test]
    fn clearing_camera_playback_finishes_only_the_camera_child() {
        let (mut controller, entity) = fixture();
        assert!(controller.start());
        assert!((0..32).any(|_| tick(&mut controller, &entity).contains(&3)));
        assert!(controller.camera_running());
        controller.finish_camera_playback();
        assert!(!controller.camera_running());
        assert!(controller.running());
        assert!(controller.input.get());
        let snapshot = controller.snapshot(&entity, true);
        let (mut restored, restored_entity) = fixture();
        assert!(restored.restore(&restored_entity, snapshot));
        let events: Vec<_> = (0..32)
            .flat_map(|_| tick(&mut restored, &restored_entity))
            .collect();
        assert_eq!(events, [4, 5, 6]);
        assert!(!restored.input.get());
    }

    fn exercise(mut controller: TraversalController, entity: ComRc<IEntity>) {
        let original = *entity.transform().borrow().matrix();
        let is_flat = matches!(controller.kind, TraversalKind::Flat { .. });
        let seek_index = 5;
        let seek_wait = controller.waits[seek_index];
        assert!(controller.start());
        assert!(!controller.start());
        assert_eq!(
            entity.transform().borrow().matrix().floats(),
            original.floats()
        );
        let mut history = vec![controller.snapshot(&entity, true)];
        let mut events = Vec::new();
        let mut linked_steps = Vec::new();
        let mut linked_ticks_left = 0usize;
        for _ in 0..120 {
            let before = controller.progress.tasks.clone();
            let linked_running = linked_ticks_left > 0;
            linked_steps.push(linked_running);
            let actual = tick_with(&mut controller, &entity, linked_running);
            if actual.contains(&8) {
                linked_ticks_left = 4;
            } else if linked_ticks_left > 0 {
                linked_ticks_left -= 1;
            }
            if actual.contains(&5) {
                let tasks = controller.progress.tasks.as_ref().unwrap();
                assert!(tasks[seek_index].clock - tasks[4].finished_at > seek_wait);
            }
            if before
                .as_ref()
                .is_some_and(|tasks| tasks[1].phase == TaskPhase::Waiting)
                && controller
                    .progress
                    .tasks
                    .as_ref()
                    .is_some_and(|tasks| tasks[1].phase == TaskPhase::Running)
            {
                assert_eq!(
                    entity.transform().borrow().matrix().floats(),
                    controller.start.floats()
                );
            }
            events.push(actual);
            history.push(controller.snapshot(&entity, true));
            if !controller.running() {
                break;
            }
        }
        assert!(!controller.running());
        assert!(!controller.input.get());
        assert!(!controller.available());
        let observed: Vec<u8> = events
            .iter()
            .flatten()
            .copied()
            .filter(|event| *event != 7)
            .collect();
        match &controller.kind {
            TraversalKind::Direct => assert_eq!(observed, [0, 2, 3, 4, 5, 6]),
            TraversalKind::Flat {
                touch_wait_mode: 1, ..
            } => assert_eq!(observed, [0, 2, 3, 8, 5, 4, 9, 6]),
            TraversalKind::Flat {
                touch_wait_mode: 2, ..
            } => {
                // Mode 2 starts TouchOther (8) on tick 1 alongside Lock (0) without waiting for Camera (3).
                assert!(events[0].contains(&0) && events[0].contains(&8));
                assert_eq!(observed.len(), 8);
                assert!(observed.ends_with(&[5, 4, 9, 6]));
            }
            TraversalKind::Flat { .. } => unreachable!(),
        }
        let final_position = entity.transform().borrow().position();
        assert!((Vec3::sub(&final_position, &controller.target)).norm() < 0.001);
        for (split, saved) in history.iter().enumerate() {
            let (mut resumed, restored_entity) = fixture();
            resumed.kind = controller.kind.clone();
            resumed.sound_looping = controller.sound_looping;
            resumed.start = controller.start;
            resumed.target = controller.target;
            resumed.duration = controller.duration;
            resumed.waits = controller.waits.clone();
            resumed.camera_spec = controller.camera_spec;
            let saved = serde_json::from_str(&serde_json::to_string(saved).unwrap()).unwrap();
            assert!(
                resumed.restore(&restored_entity, saved),
                "checkpoint {split}"
            );
            for step in split..events.len() {
                assert_eq!(
                    tick_with(&mut resumed, &restored_entity, linked_steps[step]),
                    events[step],
                    "replayed side effect at {split}/{step}"
                );
                assert_eq!(
                    serde_json::to_value(resumed.snapshot(&restored_entity, true)).unwrap(),
                    serde_json::to_value(&history[step + 1]).unwrap(),
                    "resumed pose/clock/camera at {split}/{step}"
                );
            }
            assert!(!resumed.available());
            resumed.reset();
            assert!(
                !resumed.available(),
                "reset must not refund single-use research"
            );
        }
        let valid = history
            .iter()
            .find(|saved| {
                saved.camera.is_some()
                    && saved.tasks.as_ref().unwrap()[3].phase == TaskPhase::Running
            })
            .unwrap();
        for invalid in 0..6 {
            let mut broken = valid.clone();
            match invalid {
                0 => broken.remaining = 1,
                1 => broken.tasks.as_mut().unwrap()[0].clock = f32::NAN,
                2 => broken.movement_start = None,
                3 => broken.camera = None,
                4 => {
                    let check_idx = if is_flat { 6 } else { 4 };
                    broken.tasks.as_mut().unwrap()[check_idx].phase = TaskPhase::Running;
                }
                _ => broken.pose[1][1] = f32::INFINITY,
            }
            let before = serde_json::to_value(controller.snapshot(&entity, true)).unwrap();
            assert!(!controller.restore(&entity, broken));
            assert_eq!(
                serde_json::to_value(controller.snapshot(&entity, true)).unwrap(),
                before
            );
            assert!(!controller.input.get());
        }
    }

    #[test]
    fn complete_controller_resumes_every_cursor_without_replaying_actions() {
        let (controller, entity) = fixture();
        exercise(controller, entity);
    }

    #[test]
    fn flat_controller_handles_wait_mode_1_and_2_and_resumes_every_cursor() {
        for (wait_mode, sound_looping) in [(1, false), (2, true)] {
            let (mut controller, entity) = fixture();
            controller.sound_looping = sound_looping;
            controller.kind = TraversalKind::Flat {
                linked_name: "flat01".into(),
                touch_wait_mode: wait_mode,
                script_name: "func7002".into(),
            };
            controller.waits = vec![0., 0., 0., 0., 0., 1.0, 0., 0., 0.];
            exercise(controller, entity);
        }
    }

    #[test]
    fn cancellation_and_drop_release_only_owned_input_and_sound_without_refunding() {
        use radiance::audio::{AudioSource, AudioSourceState, Codec};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        struct Sound(Arc<AtomicUsize>);
        impl AudioSource for Sound {
            fn update(&mut self) {}
            fn play(&mut self, _: bool) {}
            fn restart(&mut self) {}
            fn pause(&mut self) {}
            fn resume(&mut self) {}
            fn stop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            fn state(&self) -> AudioSourceState {
                AudioSourceState::Playing
            }
        }
        impl AudioMemorySource for Sound {
            fn set_data(&mut self, _: Vec<u8>, _: Codec) {}
        }
        for cancel in [false, true] {
            let (mut controller, entity) = fixture();
            let mut session = super::super::session::Pal4Session::new();
            session.state_mut().set_player_locked(true);
            let replacement = Rc::new(Cell::new(true));
            session.bind_camera_input(&controller.input);
            assert!(controller.start());
            tick(&mut controller, &entity);
            assert!(session.camera_input_blocked());
            let stops = Arc::new(AtomicUsize::new(0));
            controller.sound_source = Some(Box::new(Sound(stops.clone())));
            let lease = controller.input.clone();
            if cancel {
                controller.cancel();
                assert!(!controller.start());
                assert!(!lease.get());
                assert!(!session.camera_input_blocked());
            }
            session.bind_camera_input(&replacement);
            drop(controller);
            assert!(!lease.get());
            assert!(
                session.camera_input_blocked(),
                "old owner must not clear a newer lease"
            );
            assert!(session.state().player_locked());
            assert_eq!(stops.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m14_transport_controllers_keep_complete_groups_and_saved_cursors() {
        use common::store_ext::StoreExt2;
        use fileformats::{
            binrw::BinRead,
            pal4::{cam::CameraDataFile, gob::GobFile},
        };
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M14/3/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let mut found = Vec::new();
        let csb_bytes = vfs.read_to_end("/gamedata/script/M14.csb").unwrap();
        let module =
            crate::scripting::angelscript::ScriptModule::read_from_buffer(&csb_bytes).unwrap();
        for (entry, kind) in gob.entries.iter().zip(&gob.header.object_types) {
            let entity = CoreEntity::create(entry.name.to_string().unwrap(), true);
            entity
                .transform()
                .borrow_mut()
                .rotate_axis_angle_local(&Vec3::BACK, entry.rotation[2].to_radians())
                .rotate_axis_angle_local(&Vec3::UP, entry.rotation[1].to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, entry.rotation[0].to_radians())
                .set_position(&Vec3::from(entry.position));
            let initial = *entity.transform().borrow().matrix();
            let Some(mut controller) = TraversalController::from_entry(entry, *kind, initial)
            else {
                continue;
            };
            assert!(
                super::super::platforms::supported_platform(entry, *kind, true),
                "controller {} failed supported_platform",
                entity.name()
            );
            if let Some(script_name) = controller.script_name() {
                assert!(
                    module
                        .functions
                        .iter()
                        .any(|f| f.name == script_name && f.param_types.is_empty()),
                    "controller {} script {script_name} missing or has params",
                    entity.name()
                );
            }
            found.push(entity.name());
            assert!(
                ["ctrl_flat01", "ctrl_flat02", "ctrl_trans02", "ctrl_trans08"]
                    .contains(&entity.name().as_str())
            );
            assert!(
                !controller.start(),
                "missing rendered mesh/camera dependencies"
            );
            controller.render_ready = true;
            assert!(!controller.start(), "missing original camera");
            let camera = CameraDataFile::read(&mut std::io::Cursor::new(
                vfs.read_to_end(&format!(
                    "/gamedata/scenedata/M14/3/{}.cam",
                    controller.camera_name
                ))
                .unwrap(),
            ))
            .unwrap();
            let [record] = camera.entries() else {
                panic!("expected sole original camera record")
            };
            controller.bind_camera((record.orbit_target().unwrap(), record.duration()));
            let mut unsupported = entry.clone();
            for property in &mut unsupported.parameters {
                if let GobProperty::GobPropertyObjectArray(array) = property {
                    if array.0.iter().any(|task| {
                        task.get_property(Task::TYPE)
                            .and_then(GobProperty::value_i32)
                            == Some(13)
                    }) {
                        array.0.remove(0);
                        break;
                    }
                }
            }
            assert!(TraversalController::from_entry(&unsupported, *kind, initial).is_none());
            exercise(controller, entity);
        }
        found.sort();
        assert_eq!(
            found,
            ["ctrl_flat01", "ctrl_flat02", "ctrl_trans02", "ctrl_trans08"]
        );

        let mut flats = Vec::new();
        for (entry, kind) in gob.entries.iter().zip(&gob.header.object_types) {
            let name = entry.name.to_string().unwrap();
            let Some(mut flat) = super::super::flat_motion::FlatMotion::from_entry(entry, *kind)
            else {
                continue;
            };
            assert!(
                super::super::platforms::supported_platform(entry, *kind, true),
                "flat {name} failed supported_platform"
            );
            let entity = CoreEntity::create(name.clone(), true);
            assert_eq!(flat.sounds(), ["WE136", "WJ048"]);
            if name == "flat01" {
                assert_eq!(flat.targets(), &["wallA", "wallB", "wallC"]);
            } else {
                assert_eq!(name, "flat02");
                assert_eq!(flat.targets(), &["wallD", "wallE", "wallF"]);
            }
            assert!(flat.start());
            let mut sounds = Vec::new();
            let mut deactivations = Vec::new();
            for _ in 0..40 {
                flat.advance(&entity, 0.2);
                if let Some(sound) = flat.take_sound() {
                    sounds.push(sound);
                }
                deactivations.extend(flat.take_deactivations());
                if !flat.running() {
                    break;
                }
            }
            assert!(!flat.running());
            assert_eq!(sounds, ["WE136", "WJ048"]);
            assert_eq!(deactivations.as_slice(), flat.targets());
            let final_pos = entity.transform().borrow().position();
            assert!(Vec3::sub(&final_pos, &flat.final_target()).norm() < 0.001);
            flats.push(name);
        }
        flats.sort();
        for (entry, kind) in gob.entries.iter().zip(&gob.header.object_types) {
            let name = entry.name.to_string().unwrap();
            if name == "flag01" || name == "flag02" {
                let entity = CoreEntity::create(name.clone(), true);
                entity.set_visible(false);
                let comp = super::super::object_component::Pal4ObjectComponent::create(
                    entry.clone(),
                    *kind,
                    Mat44::new_identity(),
                );
                entity.add_component(
                    super::super::comdef::IPal4ObjectComponent::uuid(),
                    comp.query_interface().unwrap(),
                );
                assert!(
                    super::super::mechanisms::flag_activation_target(&entity),
                    "{name} failed flag_activation_target: props={:#?} flags={:?} params={:#?}",
                    entry.properties,
                    entry.flags,
                    entry.parameters
                );
            }
        }
        assert_eq!(flats, ["flat01", "flat02"]);
    }
}
