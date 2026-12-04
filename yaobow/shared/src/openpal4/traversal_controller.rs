use std::{cell::Cell, rc::Rc};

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
    tasks: Option<[MotionTaskClock; 7]>,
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
    Activate,
    Seek,
    Unlock,
}

pub(crate) struct TraversalController {
    pub render_ready: bool,
    pub camera_name: String,
    pub target_name: String,
    pub sound_name: String,
    pub input: Rc<Cell<bool>>,
    pub sound_source: Option<Box<dyn AudioMemorySource>>,
    start: Mat44,
    target: Vec3,
    duration: f32,
    waits: [f32; 7],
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
        if tasks.len() != 7 {
            return None;
        }
        let mut waits = [0.; 7];
        for (i, (task, kind)) in tasks.iter().zip([13, 16, 0, 11, 15, 12, 14]).enumerate() {
            if task.get_property(Task::TYPE)?.value_i32()? != kind
                || task.get_property(Task::WAIT_MODE)?.value_i32()? != 1
            {
                return None;
            }
            waits[i] = task.get_property(Task::WAIT_TIME)?.value_f32()?;
            let duration = task.get_property(Task::EXPT_TIME)?.value_f32()?;
            if !waits[i].is_finite()
                || waits[i] < 0.
                || !duration.is_finite()
                || if i == 2 {
                    duration <= 0.
                } else {
                    duration != 0.
                }
            {
                return None;
            }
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
        if !scale.is_finite()
            || scale <= 0.
            || tasks[2]
                .get_property(Task::MOVE_EFFECT_NAME)?
                .value_string()?
                != ""
            || tasks[2].get_property(Task::MOVE_SOUND_TIME)?.value_i32()? != -1
            || tasks[3].get_property(Task::CAMERA_AUTOSEEK)?.value_i32()? != 0
            || tasks[4]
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
        let target_name = tasks[4]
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
            input: Rc::new(Cell::new(false)),
            sound_source: None,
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
            .is_some_and(|tasks| tasks[3].phase == TaskPhase::Running)
    }

    pub fn start(&mut self) -> bool {
        if !self.available() || self.camera_spec.is_none() {
            return false;
        }
        self.progress.remaining -= 1;
        self.progress.tasks = Some([MotionTaskClock::new(); 7]);
        self.progress.movement_start = None;
        self.progress.camera = None;
        true
    }

    pub(super) fn capture_camera(&mut self, orbit: CameraOrbit) {
        self.progress.camera = Some(orbit);
    }

    pub fn sound_ready(&self) -> bool {
        self.progress
            .tasks
            .is_some_and(|tasks| tasks[2].phase != TaskPhase::Waiting)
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

    pub(super) fn advance(&mut self, entity: &ComRc<IEntity>, delta: f32) -> Vec<TraversalEvent> {
        let mut events = Vec::new();
        if !delta.is_finite() || delta <= 0. || !entity.enabled() {
            return events;
        }
        let Some(mut tasks) = self.progress.tasks else {
            return events;
        };
        if let Some(source) = self.sound_source.as_mut() {
            source.update();
        }
        if tasks.iter().all(|task| task.phase == TaskPhase::Finished) {
            self.cancel();
            return events;
        }
        for i in 0..7 {
            if tasks[i].phase == TaskPhase::Finished {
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
                }
                Some(MotionTaskEvent::Started(2)) => {
                    self.progress.movement_start = Some(entity.transform().borrow().position());
                    events.push(TraversalEvent::Sound);
                }
                Some(MotionTaskEvent::Started(3)) => events.push(TraversalEvent::Camera),
                Some(MotionTaskEvent::Started(4)) => events.push(TraversalEvent::Activate),
                Some(MotionTaskEvent::Started(5)) => events.push(TraversalEvent::Seek),
                Some(MotionTaskEvent::Started(6)) => {
                    self.input.set(false);
                    events.push(TraversalEvent::Unlock);
                }
                Some(MotionTaskEvent::Moved(elapsed)) if i == 2 => {
                    let start = self.progress.movement_start.unwrap();
                    let amount = elapsed / self.duration;
                    entity.transform().borrow_mut().set_position(&Vec3::new(
                        start.x * (1. - amount) + self.target.x * amount,
                        start.y * (1. - amount) + self.target.y * amount,
                        start.z * (1. - amount) + self.target.z * amount,
                    ));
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
        if let Some(tasks) = progress.tasks {
            if progress.remaining != 0
                || !progress.active
                || tasks.iter().enumerate().any(|(i, task)| {
                    let duration = match i {
                        2 => self.duration,
                        3 => self.camera_spec.unwrap().1,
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
                        || (i > 0
                            && task.phase != TaskPhase::Waiting
                            && tasks[i - 1].phase != TaskPhase::Finished)
                        || (task.phase != TaskPhase::Waiting
                            && task.clock - if i == 0 { 0. } else { tasks[i - 1].finished_at }
                                <= self.waits[i])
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
        entity.set_enabled(progress.active);
        entity.set_visible(progress.visible);
        self.input.set(progress.tasks.is_some_and(|tasks| {
            tasks[0].phase != TaskPhase::Waiting && tasks[6].phase == TaskPhase::Waiting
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
                input: Rc::new(Cell::new(false)),
                sound_source: None,
                start: Mat44::new_identity(),
                target: Vec3::new(0., -4., 0.),
                duration: 1.2,
                waits: [0., 0., 0., 0., 0., 1.5, 0.],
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

    fn tick(controller: &mut TraversalController, entity: &ComRc<IEntity>) -> Vec<u8> {
        controller
            .advance(entity, 0.25)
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
            })
            .collect()
    }

    fn exercise(mut controller: TraversalController, entity: ComRc<IEntity>) {
        let original = *entity.transform().borrow().matrix();
        assert!(controller.start());
        assert!(!controller.start());
        assert_eq!(
            entity.transform().borrow().matrix().floats(),
            original.floats()
        );
        let mut history = vec![controller.snapshot(&entity, true)];
        let mut events = Vec::new();
        for _ in 0..80 {
            let before = controller.progress.tasks;
            let actual = tick(&mut controller, &entity);
            if actual.contains(&5) {
                let tasks = controller.progress.tasks.unwrap();
                assert!(tasks[5].clock - tasks[4].finished_at > 1.5);
            }
            if before.is_some_and(|tasks| tasks[1].phase == TaskPhase::Waiting)
                && controller
                    .progress
                    .tasks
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
        assert_eq!(
            events
                .iter()
                .flatten()
                .copied()
                .filter(|event| *event != 7)
                .collect::<Vec<_>>(),
            [0, 2, 3, 4, 5, 6]
        );
        let final_position = entity.transform().borrow().position();
        assert!((Vec3::sub(&final_position, &controller.target)).norm() < 0.001);
        for (split, saved) in history.iter().enumerate() {
            let (mut resumed, restored_entity) = fixture();
            resumed.start = controller.start;
            resumed.target = controller.target;
            resumed.duration = controller.duration;
            resumed.waits = controller.waits;
            resumed.camera_spec = controller.camera_spec;
            let saved = serde_json::from_str(&serde_json::to_string(saved).unwrap()).unwrap();
            assert!(
                resumed.restore(&restored_entity, saved),
                "checkpoint {split}"
            );
            for step in split..events.len() {
                assert_eq!(
                    tick(&mut resumed, &restored_entity),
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
                saved.camera.is_some() && saved.tasks.unwrap()[3].phase == TaskPhase::Running
            })
            .unwrap();
        for invalid in 0..6 {
            let mut broken = valid.clone();
            match invalid {
                0 => broken.remaining = 1,
                1 => broken.tasks.as_mut().unwrap()[0].clock = f32::NAN,
                2 => broken.movement_start = None,
                3 => broken.camera = None,
                4 => broken.tasks.as_mut().unwrap()[4].phase = TaskPhase::Running,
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
            found.push(entity.name());
            assert!(["ctrl_trans02", "ctrl_trans08"].contains(&entity.name().as_str()));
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
        assert_eq!(found, ["ctrl_trans02", "ctrl_trans08"]);
    }
}
