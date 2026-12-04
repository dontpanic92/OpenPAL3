use std::cell::RefCell;

use crosscom::ComRc;
use fileformats::pal4::gob::{
    GobEntry, GobFixedProperty as Fixed, GobGomTaskProperty as Task, GobMachineProperty as Machine,
    GobObjectType, GobProperty,
};
use radiance::{
    comdef::{IEntity, ISceneExt},
    math::{Transform, Vec3},
};
use serde::{Deserialize, Serialize};

use super::{
    mechanisms::{MotionTaskClock, MotionTaskEvent, TaskPhase},
    object_component::Pal4ObjectComponent,
    scene::object_component,
    states::persistent_state::Pal4PersistentState,
    vm_context::Pal4VmContext,
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct QuakeParameters {
    duration: f32,
    amplitude: f32,
    frequency: f32,
}

impl QuakeParameters {
    pub(super) fn from_task(task: &fileformats::pal4::gob::GobObject) -> Option<Self> {
        let parameters = Self {
            duration: task.get_property(Task::CAMERA_QUAKE_TIME)?.value_f32()?,
            amplitude: task
                .get_property(Task::CAMERA_QUAKE_AMPLITUDE)?
                .value_f32()?,
            frequency: task
                .get_property(Task::CAMERA_QUAKE_FREQUENCY)?
                .value_f32()?,
        };
        parameters.valid().then_some(parameters)
    }

    fn valid(self) -> bool {
        self.duration.is_finite()
            && self.duration > 0.
            && self.amplitude.is_finite()
            && self.amplitude >= 0.
            && self.frequency.is_finite()
            && self.frequency >= 0.
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct CameraQuake {
    parameters: QuakeParameters,
    elapsed: f32,
    phase: f32,
    base_height: f32,
    height: f32,
    enabled: bool,
    held: bool,
    random: u32,
}

impl CameraQuake {
    fn start(parameters: QuakeParameters, base_height: f32, random: u32) -> Option<Self> {
        (parameters.valid() && base_height.is_finite()).then_some(Self {
            parameters,
            base_height,
            height: base_height,
            random,
            elapsed: 0.,
            phase: 0.,
            enabled: true,
            held: true,
        })
    }

    pub fn valid(&self) -> bool {
        self.parameters.valid()
            && self.base_height.is_finite()
            && self.height.is_finite()
            && self.elapsed.is_finite()
            && (0. ..=self.parameters.duration).contains(&self.elapsed)
            && self.phase.is_finite()
            && self.phase >= 0.
    }

    fn advance(&mut self, delta: f32) -> Option<f32> {
        if !self.valid() || !self.enabled || !delta.is_finite() || delta <= 0. {
            return None;
        }
        let elapsed = f64::from(self.elapsed) + f64::from(delta);
        let phase = f64::from(self.phase) + f64::from(delta) * f64::from(self.parameters.frequency);
        if !(phase as f32).is_finite() {
            return None;
        }
        self.elapsed = (elapsed as f32).min(self.parameters.duration);
        self.phase = phase as f32;
        self.enabled = elapsed < f64::from(self.parameters.duration);
        self.held = true;
        // Native 0x6751e8 uses this stream; keep it local and serializable.
        self.random = self.random.wrapping_mul(214013).wrapping_add(2531011);
        let noise = f64::from(((self.random >> 16) & 0x7fff) % 100) * f64::from(0.01_f32);
        let envelope = (1. - f64::from(self.elapsed) / f64::from(self.parameters.duration)) * 0.5;
        self.height = (f64::from(self.base_height)
            + (noise + phase.sin()) * envelope * f64::from(self.parameters.amplitude))
            as f32;
        Some(self.height)
    }

    pub(super) fn active_height(&self) -> Option<f32> {
        (self.valid() && (self.enabled || self.held)).then_some(self.height)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Start(QuakeParameters),
    Stop,
}

pub(crate) struct ObjectQuake {
    action: Action,
    wait: f32,
    expected: f32,
    clock: Option<MotionTaskClock>,
}

impl ObjectQuake {
    pub fn from_entry(entry: &GobEntry, kind: u32) -> Option<RefCell<Self>> {
        let integer = |name, default| {
            entry
                .get_property(name)
                .or_else(|| entry.get_parameter(name))
                .and_then(GobProperty::value_i32)
                .unwrap_or(default)
        };
        if kind != GobObjectType::MACHINE
            || entry.flags != [1, 0, 0]
            || !entry.research_function.to_string().ok()?.is_empty()
            || integer(Machine::AUTO_TOUCH, 0) != 0
            || integer(Machine::REPEAT, 0) != 0
            || integer(Fixed::STORE, 0) != 0
            || integer(Fixed::RESEARCH_NUM, -1) != -1
            || integer(Fixed::CLIP, 0) != 0
            || integer(Fixed::CAMERA_COLLIDE, 0) != 0
            || integer(Fixed::AUTO_DISAPPEAR, 0) != 0
            || integer(Fixed::HIDE, 0) != 0
            || integer(Fixed::VALIDFOR, -1) != -1
            || integer(Fixed::MARKER, 0) != 0
            || !entry
                .position
                .iter()
                .chain(&entry.rotation)
                .all(|value| value.is_finite())
            || entry
                .parameters
                .iter()
                .any(|property| property.name().starts_with("PAL4_GAMEOBJECT_float"))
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
        let [task] = tasks.as_slice() else {
            return None;
        };
        let action = match task.get_property(Task::TYPE)?.value_i32()? {
            20 => Action::Start(QuakeParameters::from_task(task)?),
            21 => Action::Stop,
            _ => return None,
        };
        let mode = task.get_property(Task::WAIT_MODE)?.value_i32()?;
        let wait = task.get_property(Task::WAIT_TIME)?.value_f32()?;
        let expected = task.get_property(Task::EXPT_TIME)?.value_f32()?;
        if !matches!(mode, 1 | 2)
            || !wait.is_finite()
            || wait < 0.
            || !expected.is_finite()
            || expected < 0.
        {
            return None;
        }
        Some(RefCell::new(Self {
            action,
            wait,
            expected,
            clock: None,
        }))
    }

    pub fn available(&self) -> bool {
        self.clock.is_none()
    }

    fn begin(&mut self) -> bool {
        if !self.available() {
            return false;
        }
        self.clock = Some(MotionTaskClock::new());
        true
    }

    fn advance(&mut self, delta: f32) -> Option<Action> {
        if !delta.is_finite() || delta <= 0. {
            return None;
        }
        let clock = self.clock.as_mut()?;
        if clock.phase == TaskPhase::Finished {
            self.cancel();
            return None;
        }
        // With no predecessor, both native wait modes use the group clock.
        let event = clock.advance_group_relative(0, delta, self.wait, Some(self.expected));
        matches!(event, Some(MotionTaskEvent::Started(_))).then_some(self.action)
    }

    pub fn cancel(&mut self) {
        self.clock = None;
    }
}

fn valid_camera(transform: &Transform, target: Vec3) -> bool {
    let m = transform.matrix();
    if !m.floats().iter().flatten().all(|value| value.is_finite()) {
        return false;
    }
    let length = (m[0][2].powi(2) + m[1][2].powi(2) + m[2][2].powi(2)).sqrt();
    length.is_finite()
        && length > Transform::EPS
        && [target.x, target.y, target.z]
            .into_iter()
            .all(f32::is_finite)
}

pub(super) fn apply_height(
    transform: &mut Transform,
    state: &mut Pal4PersistentState,
    mut target: Vec3,
    height: f32,
) -> bool {
    if !height.is_finite() || !valid_camera(transform, target) {
        return false;
    }
    let mut eye = transform.position();
    eye.y = (f64::from(eye.y) + f64::from(height) - f64::from(target.y)) as f32;
    if !eye.y.is_finite() {
        return false;
    }
    target.y = height;
    transform.set_position(&eye);
    state.set_camera_target(Some(target));
    true
}

impl Pal4VmContext {
    pub(super) fn quake_camera_ready(&self) -> bool {
        self.camera_transform().is_some_and(|transform| {
            valid_camera(
                &transform,
                self.persistent_state()
                    .camera_target()
                    .unwrap_or_else(|| self.leader_pos()),
            )
        })
    }

    pub(super) fn apply_quake_action(&mut self, action: Action) -> bool {
        if !self.quake_camera_ready() {
            return false;
        }
        let height = self
            .persistent_state()
            .camera_target()
            .unwrap_or_else(|| self.leader_pos())
            .y;
        let previous = self.persistent_state().camera_quake().cloned();
        let next = match action {
            Action::Start(parameters) => {
                CameraQuake::start(parameters, height, previous.map_or(1, |quake| quake.random))
            }
            Action::Stop => previous.map(|mut quake| {
                quake.enabled = false;
                quake.base_height = height;
                quake.height = height;
                quake.held = true;
                quake
            }),
        };
        self.persistent_state_mut().set_camera_quake(next)
    }

    pub(crate) fn start_object_quake(&mut self, entity: &ComRc<IEntity>) -> bool {
        if !entity.visible()
            || !entity.enabled()
            || self.camera_transform().is_none_or(|transform| {
                !valid_camera(
                    &transform,
                    self.persistent_state()
                        .camera_target()
                        .unwrap_or_else(|| self.leader_pos()),
                )
            })
        {
            return false;
        }
        let Some(component) = object_component(entity) else {
            return false;
        };
        let component = component.inner::<Pal4ObjectComponent>();
        component.active.get()
            && component
                .quake
                .as_ref()
                .is_some_and(|quake| quake.borrow_mut().begin())
    }

    pub(crate) fn tick_object_quakes(&mut self, delta: f32) {
        let entities = self.scene.borrow().object_entities();
        for entity in entities {
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let component = component.inner::<Pal4ObjectComponent>();
            let Some(quake) = &component.quake else {
                continue;
            };
            if !component.active.get() || !entity.enabled() {
                quake.borrow_mut().cancel();
                continue;
            }
            let Some(action) = quake.borrow_mut().advance(delta) else {
                continue;
            };
            self.apply_quake_action(action);
        }
    }

    pub(crate) fn tick_camera_quake(&mut self, delta: f32) {
        if self.session().menu_tab().is_some() {
            return;
        }
        let mut quake = match self.persistent_state().camera_quake().cloned() {
            Some(quake) if quake.valid() => quake,
            _ => return,
        };
        // Keep the final sample through scene composition, including paused frames.
        if !quake.enabled && quake.held && delta.is_finite() && delta > 0. {
            quake.held = false;
            self.persistent_state_mut().set_camera_quake(Some(quake));
            return;
        }
        let Some(height) = quake.advance(delta) else {
            return;
        };
        let Some(scene) = self.scene_manager.scene() else {
            return;
        };
        let target = self
            .persistent_state()
            .camera_target()
            .unwrap_or_else(|| self.leader_pos());
        let applied = {
            let mut camera = scene.camera_mut();
            let mut state = self.persistent_state_mut();
            apply_height(camera.transform_mut(), &mut state, target, height)
        };
        if applied {
            self.persistent_state_mut().set_camera_quake(Some(quake));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parameters() -> QuakeParameters {
        QuakeParameters {
            duration: 2.,
            amplitude: 20.,
            frequency: 65.,
        }
    }

    #[test]
    fn native_height_samples_use_radians_and_the_native_random_recurrence() {
        let mut quake = CameraQuake::start(parameters(), 500., 1).unwrap();
        let expected = [505.93863, 509.8115, 508.03708];
        for expected in expected {
            assert!((quake.advance(0.1).unwrap() - expected).abs() < 0.0001);
        }
    }

    #[test]
    fn quake_resumes_its_random_stream_and_phase_at_every_saved_frame() {
        let mut quake = CameraQuake::start(parameters(), 500., 1).unwrap();
        let mut deviated = false;
        for _ in 0..30 {
            let mut resumed: CameraQuake =
                serde_json::from_value(serde_json::to_value(&quake).unwrap()).unwrap();
            let height = quake.advance(0.1);
            assert_eq!(height, resumed.advance(0.1));
            assert_eq!(
                serde_json::to_value(&quake).unwrap(),
                serde_json::to_value(resumed).unwrap()
            );
            if let Some(height) = height {
                assert!((height - 500.).abs() <= 20.);
                deviated |= height != 500.;
                if !quake.enabled {
                    assert_eq!(height, 500.);
                }
            }
        }
        assert!(deviated && !quake.enabled);
        assert!(quake.advance(0.1).is_none());
    }

    #[test]
    fn pause_stop_expiry_and_replacement_preserve_native_height_semantics() {
        let mut quake = CameraQuake::start(parameters(), 500., 1).unwrap();
        let before = serde_json::to_value(&quake).unwrap();
        for delta in [0., -1., f32::NAN, f32::INFINITY] {
            assert!(quake.advance(delta).is_none());
            assert_eq!(serde_json::to_value(&quake).unwrap(), before);
        }
        let current = quake.advance(0.25).unwrap();
        let random = quake.random;
        quake.enabled = false;
        assert!(quake.advance(1.).is_none());
        assert_eq!(quake.random, random);
        let replacement = CameraQuake::start(parameters(), current, random).unwrap();
        assert_eq!(replacement.base_height, current);
        assert_eq!(replacement.elapsed, 0.);
        assert_eq!(replacement.random, random);
        let mut expired = replacement;
        assert_eq!(expired.advance(10.), Some(current));
        assert!(!expired.enabled);
    }

    #[test]
    fn vertical_translation_preserves_view_distance_orientation_orbit_and_control_state() {
        for height in [0., -20., 4., 400., 50000.] {
            let mut transform = Transform::new();
            let target = Vec3::new(100., 50., -200.);
            transform
                .set_position(&Vec3::new(300., 400., 500.))
                .look_at(&target);
            let before = *transform.matrix();
            let mut state = Pal4PersistentState::new("OpenPAL4".into());
            state.set_camera_mode(5);
            state.set_camera_auto_seek(false);
            state.set_player_locked(true);
            let following = (0..4)
                .map(|p| state.camera_follows_player(p))
                .collect::<Vec<_>>();
            let orbit = state.camera_orbit();
            let original_offset = Vec3::sub(&transform.position(), &target);
            assert!(apply_height(&mut transform, &mut state, target, height));
            let translated = state.camera_target().unwrap();
            assert_eq!(translated.x, target.x);
            assert_eq!(translated.z, target.z);
            assert_eq!(translated.y, height);
            let offset = Vec3::sub(&transform.position(), &translated);
            assert!(Vec3::sub(&offset, &original_offset).norm() < 0.02);
            assert_eq!(state.camera_orbit(), orbit);
            for row in 0..3 {
                for col in 0..3 {
                    assert_eq!(transform.matrix()[row][col], before[row][col]);
                }
            }
            assert_eq!(state.camera_mode(), Some(5));
            assert!(!state.camera_follows_player(state.leader()));
            assert!(state.player_locked());
            assert_eq!(
                (0..4)
                    .map(|p| state.camera_follows_player(p))
                    .collect::<Vec<_>>(),
                following
            );
        }
    }

    #[test]
    fn following_camera_composition_reapplies_the_held_height_without_advancing_the_quake() {
        use super::super::{game_context::Pal4GameContext, session::Pal4Session};
        use radiance::scene::CoreScene;
        use std::{cell::RefCell, rc::Rc};

        let scene = CoreScene::create();
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        let context = Pal4GameContext::create(scene.clone());
        context
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        let mut quake = CameraQuake::start(parameters(), 50., 1).unwrap();
        let height = quake.advance(0.1).unwrap();
        session
            .borrow_mut()
            .state_mut()
            .set_camera_quake(Some(quake.clone()));
        let saved = serde_json::to_value(&quake).unwrap();
        for target in [Vec3::new(10., 50., 20.), Vec3::new(30., 80., 40.)] {
            scene
                .camera_mut()
                .transform_mut()
                .set_position(&Vec3::new(
                    target.x + 100.,
                    target.y + 200.,
                    target.z + 300.,
                ))
                .look_at(&target);
            context.set_camera_target(target.x, target.y, target.z);
            let actual = session.borrow().state().camera_target().unwrap();
            assert_eq!(actual.y, height);
            assert_eq!(actual.x, target.x);
            assert_eq!(actual.z, target.z);
            assert!((scene.camera().transform().position().y - height - 200.).abs() < 0.001);
            assert_eq!(
                serde_json::to_value(session.borrow().state().camera_quake()).unwrap(),
                saved
            );
        }
        let mut expired = CameraQuake::start(parameters(), 50., 1).unwrap();
        assert_eq!(expired.advance(3.), Some(50.));
        session
            .borrow_mut()
            .state_mut()
            .set_camera_quake(Some(expired));
        scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(130., 280., 340.));
        context.set_camera_target(30., 80., 40.);
        assert_eq!(session.borrow().state().camera_target().unwrap().y, 50.);
        quake.enabled = false;
        quake.held = false;
        session
            .borrow_mut()
            .state_mut()
            .set_camera_quake(Some(quake));
        context.set_camera_target(30., 80., 40.);
        assert_eq!(session.borrow().state().camera_target().unwrap().y, 80.);
    }

    #[test]
    fn malformed_saved_quakes_are_rejected_without_overwriting_valid_state() {
        let valid = CameraQuake::start(parameters(), 500., 1).unwrap();
        let mut state = Pal4PersistentState::new("OpenPAL4".into());
        assert!(state.set_camera_quake(Some(valid.clone())));
        let before = serde_json::to_value(state.camera_quake()).unwrap();
        for broken in 0..6 {
            let mut quake = valid.clone();
            match broken {
                0 => quake.elapsed = -1.,
                1 => quake.phase = f32::INFINITY,
                2 => quake.base_height = f32::NAN,
                3 => quake.parameters.duration = 0.,
                4 => quake.parameters.frequency = -1.,
                _ => quake.elapsed = 3.,
            }
            assert!(!state.set_camera_quake(Some(quake)));
            assert_eq!(serde_json::to_value(state.camera_quake()).unwrap(), before);
        }
        let restored: Pal4PersistentState =
            serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(restored.camera_quake()).unwrap(),
            before
        );
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_standalone_m19_quakes_keep_complete_groups_and_native_startup_ticks() {
        use crate::openpal4::{
            comdef::IPal4ObjectComponent,
            scene::{Pal4Scene, SceneInteraction, TAG_OBJECT},
        };
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        use radiance::{
            comdef::{IComponent, IEntityExt},
            input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge},
            math::Mat44,
            scene::CoreEntity,
        };
        use std::{cell::RefCell, rc::Rc};
        struct Input;
        impl InputEngine for Input {
            fn get_key_state(&self, _: Key) -> KeyState {
                KeyState::default()
            }
            fn get_axis_state(&self, _: Axis) -> AxisState {
                AxisState::default()
            }
        }
        let input = |pressed| {
            let bridge = SyntheticInputBridge::new(Rc::new(RefCell::new(Input)));
            if pressed {
                bridge.tap(Key::F);
            }
            Rc::new(RefCell::new(bridge)) as Rc<RefCell<dyn InputEngine>>
        };
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let mut found = Vec::new();
        for (scene, block) in [("M19", "2"), ("M17", "5"), ("M09", "1"), ("M07", "4")] {
            let gob = GobFile::read(&mut std::io::Cursor::new(
                vfs.read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
                    .unwrap(),
            ))
            .unwrap();
            for (entry, kind) in gob.entries.iter().zip(&gob.header.object_types) {
                let Some(program) = ObjectQuake::from_entry(entry, *kind) else {
                    continue;
                };
                let mut program = program.into_inner();
                let name = entry.name.to_string().unwrap();
                assert_eq!(
                    scene, "M19",
                    "mixed/collidable/automatic sources must stay gated"
                );
                found.push(name.clone());
                assert!(program.begin());
                assert!(!program.begin());
                assert!(program.advance(0.).is_none());
                let action = program.advance(0.1).unwrap();
                match (name.as_str(), action) {
                    ("MO006", Action::Start(parameters)) => {
                        assert_eq!(parameters.duration, 1200.);
                        assert_eq!(parameters.amplitude, 20.);
                        assert_eq!(parameters.frequency, 1.);
                    }
                    ("MO009", Action::Stop) => {}
                    _ => panic!("unexpected source {name}"),
                }
                assert!(!program.available());
                assert!(program.advance(0.5).is_none());
                assert!(
                    !program.available(),
                    "authored expected time controls completion, not update's return value"
                );
                assert!(program.advance(program.expected - 0.5).is_none());
                assert!(
                    !program.available(),
                    "task completion and group settlement are separate ticks"
                );
                assert!(program.advance(0.1).is_none());
                assert!(program.available());
                assert!(program.begin());
                program.cancel();
                assert!(program.begin(), "unlimited source can be touched again");

                let mut scene = Pal4Scene::new_empty();
                scene.player_interaction_diameters[0] = 80.;
                let entity = CoreEntity::create(name, true);
                entity.add_tag(TAG_OBJECT);
                let component =
                    Pal4ObjectComponent::create(entry.clone(), *kind, Mat44::new_identity());
                entity.add_component(
                    IPal4ObjectComponent::uuid(),
                    component.query_interface::<IComponent>().unwrap(),
                );
                entity.update_world_transform(&Transform::new());
                scene.scene.add_entity(entity.clone());
                assert!(scene.test_interaction(input(false), 0).is_none());
                assert!(matches!(
                    scene.test_interaction(input(true), 0),
                    Some(SceneInteraction::Quake(_))
                ));
                let quake = component
                    .inner::<Pal4ObjectComponent>()
                    .quake
                    .as_ref()
                    .unwrap();
                assert!(quake.borrow_mut().begin());
                assert!(scene.test_interaction(input(true), 0).is_none());
                assert!(scene.reset_object(&entity.name()));
                assert!(quake.borrow().available());
                assert!(quake.borrow_mut().begin());
                assert!(scene.enable_object(&entity.name(), false).is_some());
                assert!(quake.borrow().available());
                assert!(scene.test_interaction(input(true), 0).is_none());
                assert!(scene.enable_object(&entity.name(), true).is_some());
                assert!(matches!(
                    scene.test_interaction(input(true), 0),
                    Some(SceneInteraction::Quake(_))
                ));
            }
        }
        found.sort();
        assert_eq!(found, ["MO006", "MO009"]);
    }
}
