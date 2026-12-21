use std::cell::RefCell;

use crosscom::ComRc;
use fileformats::pal4::gob::{
    GobEntry, GobFixedProperty as Fixed, GobGomTaskProperty as Task, GobMachineProperty as Machine,
    GobObjectType, GobProperty,
};
use radiance::{
    audio::{AudioSource, Codec},
    comdef::{IEntity, IEntityExt, ISceneExt},
    math::{Transform, Vec3},
};
use serde::{Deserialize, Serialize};

use super::{
    mechanisms::{MotionTaskClock, MotionTaskEvent, TaskPhase},
    object_component::Pal4ObjectComponent,
    random::{Pal4CrtRandom, next_effect_rand},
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
}

impl CameraQuake {
    fn start(parameters: QuakeParameters, base_height: f32) -> Option<Self> {
        (parameters.valid() && base_height.is_finite()).then_some(Self {
            parameters,
            base_height,
            height: base_height,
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

    fn advance(&mut self, delta: f32, random: &Pal4CrtRandom) -> Option<f32> {
        if !self.valid() || !self.enabled || !delta.is_finite() || delta <= 0. {
            return None;
        }
        let elapsed = self.elapsed + delta;
        let phase = self.phase + delta * self.parameters.frequency;
        if !phase.is_finite() {
            return None;
        }
        self.elapsed = elapsed.min(self.parameters.duration);
        self.phase = phase;
        self.enabled = elapsed < self.parameters.duration;
        self.held = true;
        let noise = (next_effect_rand(&mut random.state()) % 100) as f32 * 0.01;
        // The native x87 sin stays wide until it is added to the rounded noise.
        let offset = (f64::from(noise) + f64::from(phase).sin()) as f32;
        let envelope = (1. - self.elapsed / self.parameters.duration) * 0.5;
        self.height = self.base_height + offset * envelope * self.parameters.amplitude;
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

#[derive(Clone, Debug)]
enum QuakeTaskKind {
    Start(QuakeParameters),
    Stop,
    RotateSound { sound: String, looping: bool },
}

#[derive(Clone, Debug)]
struct QuakeTask {
    kind: QuakeTaskKind,
    wait_mode: i32,
    wait: f32,
    expected: f32,
}

#[derive(Default)]
struct QuakeTickOutcome {
    actions: Vec<Action>,
    start_sound: Option<(String, bool)>,
    disappear: bool,
    settled: bool,
}

pub(crate) struct ObjectQuake {
    tasks: Vec<QuakeTask>,
    clocks: Option<Vec<MotionTaskClock>>,
    automatic: bool,
    automatic_pending: bool,
    stored: bool,
    auto_disappear: bool,
    remaining_uses: Option<i32>,
    sound_source: Option<Box<dyn AudioSource>>,
}

impl Drop for ObjectQuake {
    fn drop(&mut self) {
        self.stop_sound();
    }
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
        let automatic = integer(Machine::AUTO_TOUCH, 0);
        let stored = integer(Fixed::STORE, 0);
        let research_num = integer(Fixed::RESEARCH_NUM, -1);
        let auto_disappear = integer(Fixed::AUTO_DISAPPEAR, 0);
        if kind != GobObjectType::MACHINE
            || !matches!(entry.flags, [1, 0, 0] | [0, 0, 0])
            || !entry.research_function.to_string().ok()?.is_empty()
            || !matches!(automatic, 0 | 1)
            || integer(Machine::REPEAT, 0) != 0
            || !matches!(stored, 0 | 1)
            || !matches!(research_num, -1 | 1)
            || !matches!(integer(Fixed::CLIP, 0), 0 | 1)
            || integer(Fixed::CAMERA_COLLIDE, 0) != 0
            || !matches!(auto_disappear, 0 | 1)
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
        let is_mc_dummy = entry.file_name.to_string().is_ok_and(|name| name == "MC")
            && entry
                .folder
                .to_string()
                .is_ok_and(|folder| folder.eq_ignore_ascii_case("gamedata\\PALObject\\MC\\"));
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
        if raw_tasks.is_empty() || raw_tasks.len() > 3 {
            return None;
        }
        let mut tasks = Vec::with_capacity(raw_tasks.len());
        let mut has_quake_task = false;
        for task in raw_tasks {
            let mode = task.get_property(Task::WAIT_MODE)?.value_i32()?;
            let wait = task.get_property(Task::WAIT_TIME)?.value_f32()?;
            let expected = task.get_property(Task::EXPT_TIME)?.value_f32()?;
            if !matches!(mode, 1 | 2 | 3)
                || !wait.is_finite()
                || wait < 0.
                || !expected.is_finite()
                || expected < 0.
            {
                return None;
            }
            let kind = match task.get_property(Task::TYPE)?.value_i32()? {
                20 => {
                    has_quake_task = true;
                    QuakeTaskKind::Start(QuakeParameters::from_task(task)?)
                }
                21 => {
                    has_quake_task = true;
                    QuakeTaskKind::Stop
                }
                1 if is_mc_dummy && expected > 0. => {
                    if task
                        .get_property(Task::ROTATE_EFFECT_NAME)?
                        .value_string()?
                        != ""
                    {
                        return None;
                    }
                    let sound = task.get_property(Task::ROTATE_SOUND_NAME)?.value_string()?;
                    let sound_time = task.get_property(Task::ROTATE_SOUND_TIME)?.value_i32()?;
                    if sound.is_empty() || !matches!(sound_time, -1 | 1) {
                        return None;
                    }
                    for prop in [
                        Task::ROTATE_TARGET_X,
                        Task::ROTATE_TARGET_Y,
                        Task::ROTATE_TARGET_Z,
                    ] {
                        if !task.get_property(prop)?.value_f32()?.is_finite() {
                            return None;
                        }
                    }
                    QuakeTaskKind::RotateSound {
                        sound: sound.to_owned(),
                        looping: sound_time == -1,
                    }
                }
                _ => return None,
            };
            tasks.push(QuakeTask {
                kind,
                wait_mode: mode,
                wait,
                expected,
            });
        }
        if !has_quake_task {
            return None;
        }
        let automatic = automatic != 0;
        Some(RefCell::new(Self {
            tasks,
            clocks: None,
            automatic,
            automatic_pending: automatic && entry.active != 0,
            stored: stored != 0,
            auto_disappear: auto_disappear != 0,
            remaining_uses: (research_num > 0).then_some(research_num),
            sound_source: None,
        }))
    }

    pub fn available(&self) -> bool {
        self.clocks.is_none() && self.remaining_uses.is_none_or(|uses| uses > 0)
    }

    fn begin(&mut self) -> bool {
        if !self.available() {
            return false;
        }
        self.automatic_pending = false;
        if let Some(uses) = &mut self.remaining_uses {
            *uses -= 1;
        }
        self.clocks = Some(vec![MotionTaskClock::new(); self.tasks.len()]);
        true
    }

    fn advance(&mut self, delta: f32) -> QuakeTickOutcome {
        let mut outcome = QuakeTickOutcome::default();
        if !delta.is_finite() || delta <= 0. {
            return outcome;
        }
        let Some(mut clocks) = self.clocks.take() else {
            return outcome;
        };
        if clocks
            .iter()
            .all(|clock| clock.phase == TaskPhase::Finished)
        {
            self.stop_sound();
            outcome.settled = true;
            if self.remaining_uses == Some(0) && self.auto_disappear {
                outcome.disappear = true;
            }
            return outcome;
        }
        let mut stop_sound = false;
        for (index, task) in self.tasks.iter().enumerate() {
            let was_running = clocks[index].phase == TaskPhase::Running;
            let predecessor = index.checked_sub(1).map(|prev| clocks[prev]);
            let event = match (task.wait_mode, predecessor) {
                (1, Some(prev)) => {
                    clocks[index].advance(index, Some(prev), delta, task.wait, Some(task.expected))
                }
                (1, None) | (2, _) => clocks[index].advance_group_relative(
                    index,
                    delta,
                    task.wait,
                    Some(task.expected),
                ),
                (3, _) => clocks[index].advance_immediate(index, delta, Some(task.expected)),
                _ => None,
            };
            if matches!(event, Some(MotionTaskEvent::Started(_))) {
                match &task.kind {
                    QuakeTaskKind::Start(parameters) => {
                        outcome.actions.push(Action::Start(*parameters));
                    }
                    QuakeTaskKind::Stop => outcome.actions.push(Action::Stop),
                    QuakeTaskKind::RotateSound { sound, looping } => {
                        outcome.start_sound = Some((sound.clone(), *looping));
                    }
                }
            }
            if was_running
                && clocks[index].phase == TaskPhase::Finished
                && matches!(task.kind, QuakeTaskKind::RotateSound { .. })
            {
                stop_sound = true;
            }
        }
        self.clocks = Some(clocks);
        if stop_sound {
            self.stop_sound();
        }
        outcome
    }

    pub fn stop_sound(&mut self) {
        if let Some(mut source) = self.sound_source.take() {
            source.stop();
        }
    }

    pub fn set_active(&mut self, active: bool) {
        self.cancel();
        if active && self.automatic && self.remaining_uses.is_none_or(|uses| uses > 0) {
            self.automatic_pending = true;
        }
    }

    fn mark_exhausted(&mut self) {
        self.cancel();
        if self.remaining_uses.is_some() {
            self.remaining_uses = Some(0);
        }
    }

    pub fn cancel(&mut self) {
        self.clocks = None;
        self.automatic_pending = false;
        self.stop_sound();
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
            Action::Start(parameters) => CameraQuake::start(parameters, height),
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
        if !entity.enabled() || !self.quake_camera_ready() {
            return false;
        }
        let Some(component) = object_component(entity) else {
            return false;
        };
        let component = component.inner::<Pal4ObjectComponent>();
        if !component.active.get() {
            return false;
        }
        let Some(quake) = component.quake.as_ref() else {
            return false;
        };
        let started = quake.borrow_mut().begin();
        if started {
            let persist = {
                let quake = quake.borrow();
                quake.stored && quake.remaining_uses == Some(0)
            };
            if persist {
                let key = self.reward_key(entity);
                self.persistent_state_mut().set_quake_exhausted(key, true);
            }
        }
        started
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
            let auto_ready = quake.borrow().automatic_pending
                && delta.is_finite()
                && delta > 0.
                && self.quake_camera_ready();
            if auto_ready {
                quake.borrow_mut().begin();
            }
            let outcome = quake.borrow_mut().advance(delta);
            for action in outcome.actions {
                self.apply_quake_action(action);
            }
            if let Some((sound, looping)) = outcome.start_sound {
                quake.borrow_mut().stop_sound();
                match self.play_sound_internal(&sound, Codec::Wav, looping) {
                    Ok(source) => {
                        log::debug!(
                            "PAL4 quake sound started: {} (loop={}, {})",
                            sound,
                            looping,
                            entity.name()
                        );
                        quake.borrow_mut().sound_source = Some(source);
                    }
                    Err(error) => log::warn!("PAL4 quake sound '{}': {error:#}", sound),
                }
            }
            if outcome.disappear {
                component.active.set(false);
                entity.set_enabled(false);
                entity.set_visible(false);
            }
            if outcome.disappear || outcome.settled {
                let persist = {
                    let quake = quake.borrow();
                    quake.stored && quake.remaining_uses == Some(0)
                };
                if persist {
                    let key = self.reward_key(&entity);
                    self.persistent_state_mut().set_quake_exhausted(key, true);
                }
            }
        }
    }

    pub(crate) fn restore_object_quakes(&self) {
        let entities = self.scene.borrow().object_entities();
        for entity in entities {
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let component = component.inner::<Pal4ObjectComponent>();
            let Some(quake) = &component.quake else {
                continue;
            };
            if !quake.borrow().stored {
                continue;
            }
            let key = self.reward_key(&entity);
            if self.persistent_state().quake_exhausted(&key) {
                let auto_disappear = {
                    let mut quake = quake.borrow_mut();
                    quake.mark_exhausted();
                    quake.auto_disappear
                };
                if auto_disappear {
                    component.active.set(false);
                    entity.set_enabled(false);
                    entity.set_visible(false);
                }
            }
        }
    }

    pub(super) fn sample_camera_quake(&mut self, delta: f32) -> bool {
        if self.session().menu_tab().is_some() {
            return false;
        }
        let mut quake = match self.persistent_state().camera_quake().cloned() {
            Some(quake) if quake.valid() => quake,
            _ => return false,
        };
        // Keep the final sample through scene composition, including paused frames.
        if !quake.enabled && quake.held && delta.is_finite() && delta > 0. {
            quake.held = false;
            self.persistent_state_mut().set_camera_quake(Some(quake));
            return false;
        }
        if !quake.enabled
            || !self.quake_camera_ready()
            || quake.advance(delta, &self.loader.crt_random()).is_none()
        {
            return false;
        }
        self.persistent_state_mut().set_camera_quake(Some(quake))
    }

    pub(super) fn publish_camera_quake_sample(&mut self) {
        let Some(height) = self
            .persistent_state()
            .camera_quake()
            .and_then(CameraQuake::active_height)
        else {
            return;
        };
        let Some(scene) = self.scene_manager.scene() else {
            return;
        };
        let target = self
            .persistent_state()
            .camera_target()
            .unwrap_or_else(|| self.leader_pos());
        let mut camera = scene.camera_mut();
        let mut state = self.persistent_state_mut();
        apply_height(camera.transform_mut(), &mut state, target, height);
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
    fn m17_quake_matches_native_phase_and_height_rounding() {
        let random = Pal4CrtRandom::new();
        let parameters = QuakeParameters {
            duration: 22.,
            amplitude: 15.,
            frequency: 55.,
        };
        let mut quake = CameraQuake::start(parameters, 0.125).unwrap();
        for (dt, height, phase) in [
            (0x3c888889, 0x411251e6, 0x3f6aaaab),
            (0x3ca0902e, 0x413f77b5, 0x3fff513e),
            (0x3e800000, 0x4017b117, 0x417bea28),
            (0x3c9374bc, 0xc0c680dd, 0x4185e099),
        ] {
            assert_eq!(
                quake
                    .advance(f32::from_bits(dt), &random)
                    .unwrap()
                    .to_bits(),
                height
            );
            assert_eq!(quake.phase.to_bits(), phase);
        }
    }

    #[test]
    fn quake_expires_when_rounded_elapsed_reaches_duration() {
        let random = Pal4CrtRandom::new();
        let mut params = parameters();
        params.duration = 1.;
        let mut quake = CameraQuake::start(params, 10.).unwrap();
        quake.elapsed = f32::from_bits(0x3f7fffff);
        assert_eq!(
            quake.advance(f32::from_bits(0x33000000), &random),
            Some(10.)
        );
        assert_eq!(quake.active_height(), Some(10.));
        assert_eq!(quake.advance(0.1, &random), None);
        assert_eq!(random.script_integer(0, 32768), 18467);
    }

    #[test]
    fn quake_samples_between_script_and_world_draws_and_consumes_one_at_expiry() {
        let random = Pal4CrtRandom::new();
        let mut params = parameters();
        params.duration = 0.25;
        let mut quake = CameraQuake::start(params, 500.).unwrap();
        // The native field dispatcher reaches script, quake, GOB, then EFT.
        assert_eq!(random.script_integer(0, 32768), 41);
        assert_eq!(quake.advance(0.1, &random).unwrap().to_bits(), 0x43fca7c6);
        assert_eq!(next_effect_rand(&mut random.state()), 6334);
        assert_eq!(next_effect_rand(&mut random.state()), 26500);
        assert_eq!(random.script_integer(0, 32768), 19169);
        assert_eq!(quake.advance(0.15, &random), Some(500.));
        assert_eq!(quake.advance(0.1, &random), None);
        assert_eq!(random.script_integer(0, 32768), 11478);
    }

    #[test]
    fn quake_resumes_its_phase_at_every_saved_frame_using_the_current_shared_stream() {
        let random = Pal4CrtRandom::new();
        let mut quake = CameraQuake::start(parameters(), 500.).unwrap();
        let mut deviated = false;
        for _ in 0..30 {
            let mut resumed: CameraQuake =
                serde_json::from_value(serde_json::to_value(&quake).unwrap()).unwrap();
            let resumed_random = Pal4CrtRandom::new();
            *resumed_random.state() = *random.state();
            let height = quake.advance(0.1, &random);
            assert_eq!(height, resumed.advance(0.1, &resumed_random));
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
        assert!(quake.advance(0.1, &random).is_none());
    }

    #[test]
    fn pause_stop_expiry_and_replacement_preserve_native_height_semantics() {
        let random = Pal4CrtRandom::new();
        let mut quake = CameraQuake::start(parameters(), 500.).unwrap();
        let before = serde_json::to_value(&quake).unwrap();
        for delta in [0., -1., f32::NAN, f32::INFINITY] {
            assert!(quake.advance(delta, &random).is_none());
            assert_eq!(serde_json::to_value(&quake).unwrap(), before);
            assert_eq!(*random.state(), 1);
        }
        let current = quake.advance(0.25, &random).unwrap();
        let seed = *random.state();
        quake.enabled = false;
        assert!(quake.advance(1., &random).is_none());
        let replacement = CameraQuake::start(parameters(), current).unwrap();
        assert_eq!(replacement.base_height, current);
        assert_eq!(replacement.elapsed, 0.);
        assert_eq!(*random.state(), seed);
        let mut expired = replacement;
        assert_eq!(expired.advance(10., &random), Some(current));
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
        let random = Pal4CrtRandom::new();
        let mut quake = CameraQuake::start(parameters(), 50.).unwrap();
        let height = quake.advance(0.1, &random).unwrap();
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
        let mut expired = CameraQuake::start(parameters(), 50.).unwrap();
        assert_eq!(expired.advance(3., &random), Some(50.));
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
        let valid = CameraQuake::start(parameters(), 500.).unwrap();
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
    fn compound_quake_scheduling_sound_ownership_and_single_use_disappear() {
        use radiance::audio::{AudioSource, AudioSourceState};
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        struct MockSound {
            stopped: Arc<AtomicBool>,
        }
        impl AudioSource for MockSound {
            fn play(&mut self, _: bool) {}
            fn restart(&mut self) {}
            fn pause(&mut self) {}
            fn resume(&mut self) {}
            fn stop(&mut self) {
                self.stopped.store(true, Ordering::SeqCst);
            }
            fn state(&self) -> AudioSourceState {
                if self.stopped.load(Ordering::SeqCst) {
                    AudioSourceState::Stopped
                } else {
                    AudioSourceState::Playing
                }
            }
            fn update(&mut self) {}
        }

        // wait_mode 3 immediate start + Rotate sound carrier + QuakeStop + single-use disappear
        let mut quake = ObjectQuake {
            tasks: vec![
                QuakeTask {
                    kind: QuakeTaskKind::Start(parameters()),
                    wait_mode: 3,
                    wait: 99.,
                    expected: 0.,
                },
                QuakeTask {
                    kind: QuakeTaskKind::RotateSound {
                        sound: "WE017".into(),
                        looping: true,
                    },
                    wait_mode: 2,
                    wait: 0.,
                    expected: 2.0,
                },
                QuakeTask {
                    kind: QuakeTaskKind::Stop,
                    wait_mode: 1,
                    wait: 0.5,
                    expected: 0.,
                },
            ],
            clocks: None,
            automatic: false,
            automatic_pending: false,
            stored: true,
            auto_disappear: true,
            remaining_uses: Some(1),
            sound_source: None,
        };
        assert!(quake.begin());
        assert!(!quake.begin());

        // Tick 1: task 0 (wait_mode 3) and task 1 (wait_mode 2, wait 0) both start immediately.
        let tick1 = quake.advance(0.1);
        assert!(matches!(tick1.actions.as_slice(), [Action::Start(_)]));
        assert_eq!(tick1.start_sound, Some(("WE017".into(), true)));
        let stopped = Arc::new(AtomicBool::new(false));
        quake.sound_source = Some(Box::new(MockSound {
            stopped: stopped.clone(),
        }));

        // Run task 1 to completion (2.0s) -> sound stops on Rotate::OnEnd.
        let _ = quake.advance(1.0);
        assert!(!stopped.load(Ordering::SeqCst));
        let _ = quake.advance(1.0);
        assert!(
            stopped.load(Ordering::SeqCst),
            "Rotate task end must stop its owned sound"
        );

        // Task 2 has wait_mode 1, wait 0.5s after task 1 finishes (strictly greater).
        let at_exact = quake.advance(0.5);
        assert!(
            at_exact.actions.is_empty(),
            "wait_mode 1 requires elapsed > wait, not =="
        );
        let after = quake.advance(0.1);
        assert!(matches!(after.actions.as_slice(), [Action::Stop]));

        // Task 2 finishes on next tick, group settles on the tick after with disappear = true.
        let finish_tick = quake.advance(0.1);
        assert!(!finish_tick.settled);
        let settle_tick = quake.advance(0.1);
        assert!(settle_tick.settled);
        assert!(settle_tick.disappear);
        assert!(!quake.available(), "single-use quake stays exhausted");

        // Drop must also stop any active owned sound.
        let drop_stopped = Arc::new(AtomicBool::new(false));
        quake.sound_source = Some(Box::new(MockSound {
            stopped: drop_stopped.clone(),
        }));
        drop(quake);
        assert!(drop_stopped.load(Ordering::SeqCst));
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
        for (scene, block) in [("M19", "2"), ("M07", "4")] {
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
                    "M07/4 mixed motion+quake+activation sources must stay in QuakeMotion"
                );
                found.push(name.clone());
                assert!(program.begin());
                assert!(!program.begin());
                assert!(program.advance(0.).actions.is_empty());
                let tick = program.advance(0.1);
                let [action] = tick.actions.as_slice() else {
                    panic!("expected single startup quake action for {name}");
                };
                match (name.as_str(), *action) {
                    ("MO006", Action::Start(parameters)) => {
                        assert_eq!(parameters.duration, 1200.);
                        assert_eq!(parameters.amplitude, 20.);
                        assert_eq!(parameters.frequency, 1.);
                        assert!(tick.start_sound.is_none());
                    }
                    ("MO008", Action::Start(parameters)) => {
                        assert_eq!(parameters.duration, 1200.);
                        assert_eq!(parameters.amplitude, 40.);
                        assert_eq!(parameters.frequency, 1.);
                        assert_eq!(tick.start_sound, Some(("WE017".into(), true)));
                    }
                    ("MO009", Action::Stop) => {
                        assert!(tick.start_sound.is_none());
                    }
                    _ => panic!("unexpected source {name}"),
                }
                assert!(!program.available());
                let max_expected = program
                    .tasks
                    .iter()
                    .map(|task| task.expected)
                    .fold(0.0_f32, f32::max);
                assert!(program.advance(0.5).actions.is_empty());
                assert!(
                    !program.available(),
                    "authored expected time controls completion, not update's return value"
                );
                assert!(program.advance(max_expected - 0.5).actions.is_empty());
                assert!(
                    !program.available(),
                    "task completion and group settlement are separate ticks"
                );
                assert!(program.advance(0.1).settled);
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
        assert_eq!(found, ["MO006", "MO008", "MO009"]);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_compound_quakes_admit_all_seventeen_sources_with_native_scheduling_and_sounds() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let scenes = [
            ("M03", "3"),
            ("M06", "1B"),
            ("M09", "1"),
            ("M13", "1"),
            ("M14", "3"),
            ("M15", "1"),
            ("M15", "2"),
            ("M17", "5"),
            ("M19", "2"),
            ("Q06", "Q06H"),
            ("Q06", "QN05"),
            ("Q14", "LN01"),
        ];
        let mut admitted = Vec::new();
        for (scene, block) in scenes {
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
                let key = format!("{scene}/{block}:{name}");
                admitted.push(key.clone());

                // Verify every RotateSound asset exists in VFS.
                for task in &program.tasks {
                    if let QuakeTaskKind::RotateSound { sound, .. } = &task.kind {
                        let path = format!("/gamedata/PALSound/{sound}.wav");
                        assert!(
                            vfs.read_to_end(&path).is_ok(),
                            "missing quake sound asset {path} for {key}"
                        );
                    }
                }

                if matches!(key.as_str(), "M03/3:MO001" | "M17/5:quake") {
                    assert!(program.automatic && program.automatic_pending, "{key}");
                } else {
                    assert!(!program.automatic, "unexpected auto_touch on {key}");
                }

                assert!(program.begin(), "{key} must begin");
                let mut saw_start = false;
                let mut saw_stop = false;
                let mut saw_sound = None;
                let mut disappeared = false;
                let mut settled = false;
                for _ in 0..300 {
                    let tick = program.advance(0.25);
                    for action in tick.actions {
                        match action {
                            Action::Start(_) => saw_start = true,
                            Action::Stop => saw_stop = true,
                        }
                    }
                    if tick.start_sound.is_some() {
                        saw_sound = tick.start_sound;
                    }
                    disappeared |= tick.disappear;
                    if tick.settled {
                        settled = true;
                        break;
                    }
                }
                if key == "M19/2:MO008" {
                    // 1200s sound carrier; advance remaining duration in one step + settle.
                    let _ = program.advance(1200.);
                    let _ = program.advance(0.1);
                    settled = program.available();
                }
                assert!(settled, "{key} must settle cleanly");
                if key == "M19/2:MO009" {
                    assert!(saw_stop && !saw_start);
                } else {
                    assert!(saw_start, "{key} must emit Action::Start");
                }
                if program
                    .tasks
                    .iter()
                    .any(|task| matches!(task.kind, QuakeTaskKind::Stop))
                {
                    assert!(saw_stop, "{key} must emit Action::Stop");
                }
                if let Some(QuakeTaskKind::RotateSound { sound, looping }) =
                    program.tasks.iter().find_map(|task| {
                        matches!(task.kind, QuakeTaskKind::RotateSound { .. }).then_some(&task.kind)
                    })
                {
                    assert_eq!(saw_sound, Some((sound.clone(), *looping)), "{key}");
                }
                if matches!(key.as_str(), "M06/1B:Jeffect001" | "M13/1:Jeffect011") {
                    assert!(disappeared, "{key} single-use quake must disappear");
                    assert!(!program.available());
                } else {
                    assert!(!disappeared, "{key} unlimited quake must not disappear");
                    assert!(program.available());
                }
            }
        }
        admitted.sort();
        assert_eq!(
            admitted,
            [
                "M03/3:MO001",
                "M06/1B:Jeffect001",
                "M09/1:Jeffect002",
                "M13/1:Jeffect011",
                "M14/3:Jeffect003",
                "M15/1:Jeffect001",
                "M15/2:Jeffect002",
                "M15/2:Jeffect003",
                "M17/5:Jeffect001",
                "M17/5:Jeffect002",
                "M17/5:quake",
                "M19/2:MO006",
                "M19/2:MO008",
                "M19/2:MO009",
                "Q06/Q06H:Jeffect001",
                "Q06/QN05:Jeffect001",
                "Q14/LN01:Jeffect001",
            ]
        );
    }
}
