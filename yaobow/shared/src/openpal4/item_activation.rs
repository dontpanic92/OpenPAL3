use std::cell::RefCell;

use crosscom::ComRc;
use fileformats::pal4::gob::{
    GobEntry, GobFixedProperty as Fixed, GobGomTaskProperty as Task, GobMachineProperty as Machine,
    GobObjectType, GobProperty,
};
use radiance::{
    comdef::{IEntity, IEntityExt},
    math::Mat44,
    scene::ISceneExt,
};
use serde::{Deserialize, Serialize};

use super::{
    mechanisms::{MotionTaskClock, MotionTaskEvent, TaskPhase},
    object_component::Pal4ObjectComponent,
    scene::{TAG_OBJECT, object_component},
    states::persistent_state::Pal4PersistentState,
    vm_context::Pal4VmContext,
};
use crate::scripting::angelscript::{ScriptModule, ScriptVm};

pub(crate) struct ItemActivation {
    pub ready: bool,
    pub targets: [String; 3],
    pub script: String,
    condition: (i32, i32),
    waits: [f32; 4],
    remaining: i32,
    clocks: Option<[MotionTaskClock; 4]>,
    script_started: bool,
}

enum Action {
    Activate(usize),
    Script,
}

impl ItemActivation {
    pub fn from_entry(entry: &GobEntry, kind: u32) -> Option<RefCell<Self>> {
        let integer = |name, default| {
            entry
                .get_property(name)
                .or_else(|| entry.get_parameter(name))
                .and_then(GobProperty::value_i32)
                .unwrap_or(default)
        };
        if kind != GobObjectType::MACHINE
            || entry.active == 0
            || entry.flags != [1, 1, 1]
            || !finite_pose(entry)
            || !entry.research_function.to_string().ok()?.is_empty()
            || integer(Machine::AUTO_TOUCH, 0) != 0
            || integer(Machine::REPEAT, 0) != 0
            || integer(Fixed::STORE, 0) != 0
            || integer(Fixed::RESEARCH_NUM, -1) != 1
            || integer(Fixed::CLIP, 0) != 0
            || integer(Fixed::AUTO_DISAPPEAR, 0) != 0
            || integer(Fixed::HIDE, 0) != 0
            || integer(Fixed::MARKER, 0) != 0
            || integer(Fixed::VALIDFOR, -1) != -1
            || entry
                .parameters
                .iter()
                .any(|property| property.name().starts_with("PAL4_GAMEOBJECT_float"))
        {
            return None;
        }
        let mut conditions = Vec::new();
        let mut tasks = Vec::new();
        for property in &entry.parameters {
            if let GobProperty::GobPropertyObjectArray(array) = property {
                if property.name() == Machine::CONDITION {
                    for condition in &array.0 {
                        if condition.properties.is_empty() {
                            continue;
                        }
                        if condition.name != Machine::CONDITION {
                            return None;
                        }
                        let id = condition.get_property(Machine::PROPID)?.value_i32()?;
                        let count = condition.get_property(Machine::PROPNUM)?.value_i32()?;
                        if id >= 0 {
                            if count <= 0 {
                                return None;
                            }
                            conditions.push((id, count));
                        } else if id != -1 || count != 0 {
                            return None;
                        }
                    }
                } else if property.name().starts_with(Machine::TASK_LIST_PREFIX) {
                    tasks.extend(&array.0);
                }
            }
        }
        let [condition] = conditions.as_slice() else {
            return None;
        };
        let [first, second, third, script] = tasks.as_slice() else {
            return None;
        };
        let mut waits = [0.; 4];
        for (i, task) in tasks.iter().enumerate() {
            if task.get_property(Task::TYPE)?.value_i32()? != if i == 3 { 2 } else { 15 }
                || task.get_property(Task::WAIT_MODE)?.value_i32()? != 1
                || task.get_property(Task::EXPT_TIME)?.value_f32()? != 0.
            {
                return None;
            }
            waits[i] = task.get_property(Task::WAIT_TIME)?.value_f32()?;
            if !waits[i].is_finite() || waits[i] < 0. {
                return None;
            }
        }
        let target = |task: &fileformats::pal4::gob::GobObject| {
            if task.get_property(Task::ACTIVE_OBJECT_CTRL)?.value_i32()? != 1 {
                return None;
            }
            let name = task
                .get_property(Task::ACTIVE_OBJECT_NAME)?
                .value_string()?;
            (!name.is_empty()).then(|| name.to_owned())
        };
        if script.get_property(Task::SCRIPT_WAIT)?.value_i32()? != 1 {
            return None;
        }
        let script = script
            .get_property(Task::SCRIPT_FUNC)?
            .value_string()?
            .to_owned();
        if script != "func7001" {
            return None;
        }
        Some(RefCell::new(Self {
            ready: false,
            targets: [target(first)?, target(second)?, target(third)?],
            script,
            condition: *condition,
            waits,
            remaining: 1,
            clocks: None,
            script_started: false,
        }))
    }

    pub fn available(&self) -> bool {
        self.ready && self.remaining > 0 && !self.running()
    }

    pub fn running(&self) -> bool {
        self.clocks.is_some()
    }

    fn begin(&mut self, state: &mut Pal4PersistentState) -> Result<bool, ()> {
        if !self.available() {
            return Ok(false);
        }
        let (id, count) = self.condition;
        if state.equipment_count(id) < count {
            return Err(());
        }
        state.remove_equipment(id, count);
        self.remaining -= 1;
        self.clocks = Some([MotionTaskClock::new(); 4]);
        self.script_started = false;
        Ok(true)
    }

    fn advance(&mut self, delta: f32, script_running: bool) -> Vec<Action> {
        let mut actions = Vec::new();
        if !self.ready || !delta.is_finite() || delta <= 0. {
            return actions;
        }
        let Some(mut clocks) = self.clocks else {
            return actions;
        };
        if clocks
            .iter()
            .all(|clock| clock.phase == TaskPhase::Finished)
        {
            self.cancel();
            return actions;
        }
        for index in 0..4 {
            if clocks[index].phase == TaskPhase::Finished {
                continue;
            }
            if index == 3 && clocks[index].phase == TaskPhase::Running {
                clocks[index].clock += delta;
                if !self.script_started {
                    self.script_started = true;
                    actions.push(Action::Script);
                } else if !script_running {
                    clocks[index].phase = TaskPhase::Finished;
                    clocks[index].finished_at = clocks[index].clock;
                }
                continue;
            }
            let previous = index.checked_sub(1).map(|p| clocks[p]);
            if let Some(MotionTaskEvent::Started(_)) =
                clocks[index].advance(index, previous, delta, self.waits[index], None)
            {
                if index < 3 {
                    clocks[index].phase = TaskPhase::Finished;
                    clocks[index].finished_at = clocks[index].clock;
                    actions.push(Action::Activate(index));
                }
            }
        }
        self.clocks = Some(clocks);
        actions
    }

    pub fn cancel(&mut self) {
        self.clocks = None;
        self.script_started = false;
    }
}

fn has_geometry(entity: &ComRc<IEntity>) -> bool {
    use radiance::{comdef::IStaticMeshComponent, components::mesh::StaticMeshComponent};
    entity
        .get_component(IStaticMeshComponent::uuid())
        .is_some_and(|mesh| {
            mesh.inner::<StaticMeshComponent>()
                .get_geometries()
                .iter()
                .any(|geometry| !geometry.indices.is_empty())
        })
        || entity
            .get_rendering_component()
            .is_some_and(|rendering| !rendering.render_objects().is_empty())
        || entity.children().iter().any(has_geometry)
}

fn target_metadata(entry: &GobEntry, kind: u32) -> bool {
    let integer = |name, default| {
        entry
            .get_property(name)
            .and_then(GobProperty::value_i32)
            .unwrap_or(default)
    };
    kind == GobObjectType::GENERIC
        && entry.flags == [0, 0, 0]
        && finite_pose(entry)
        && entry.parameters.is_empty()
        && entry
            .research_function
            .to_string()
            .is_ok_and(|name| name.is_empty())
        && integer(Fixed::STORE, 0) == 1
        && integer(Fixed::CLIP, 0) == 0
        && integer(Fixed::AUTO_DISAPPEAR, 0) == 0
        && integer(Fixed::CAMERA_COLLIDE, 0) == 0
        && integer(Fixed::RESEARCH_NUM, -1) == -1
        && integer(Fixed::MARKER, 0) == 0
        && integer(Fixed::VALIDFOR, -1) == -1
        && integer(Fixed::HIDE, 0) == 0
}

fn finite_pose(entry: &GobEntry) -> bool {
    entry
        .position
        .iter()
        .chain(&entry.rotation)
        .all(|value| value.is_finite())
        && entry
            .get_property(Fixed::SCALE)
            .and_then(GobProperty::value_f32)
            .is_none_or(|scale| scale.is_finite() && scale > 0.)
}

pub(crate) fn admit(scene: &ComRc<radiance::comdef::IScene>, module: &ScriptModule) {
    let entities = scene.find_entities_by_tag(TAG_OBJECT);
    for source in &entities {
        let Some(component) = object_component(source) else {
            continue;
        };
        let Some(controller) = &component.inner::<Pal4ObjectComponent>().item_activation else {
            continue;
        };
        let mut controller = controller.borrow_mut();
        controller.ready = false;
        let targets: Option<Vec<_>> = controller
            .targets
            .iter()
            .map(|name| {
                let target = entities.iter().find(|entity| entity.name() == *name)?;
                let component = object_component(target)?;
                let component = component.inner::<Pal4ObjectComponent>();
                (target_metadata(component.entry(), component.object_type())
                    && has_geometry(target))
                .then(|| target.clone())
            })
            .collect();
        if !has_geometry(source)
            || targets.is_none()
            || !module.functions.iter().any(|function| {
                function.name == controller.script && function.param_types.is_empty()
            })
        {
            continue;
        }
        for target in targets.unwrap() {
            object_component(&target)
                .unwrap()
                .inner::<Pal4ObjectComponent>()
                .static_activation
                .set(true);
        }
        controller.ready = callback_ready(scene);
    }
}

fn callback_ready(scene: &ComRc<radiance::comdef::IScene>) -> bool {
    let entities = scene.find_entities_by_tag(TAG_OBJECT);
    for color in ["blue", "red", "yellow"] {
        for index in 1..=3 {
            let name = format!("{color}Ball{index:02}");
            let Some(entity) = entities.iter().find(|entity| entity.name() == name) else {
                return false;
            };
            if !has_geometry(entity)
                || !object_component(entity).is_some_and(|component| {
                    let component = component.inner::<Pal4ObjectComponent>();
                    target_metadata(component.entry(), component.object_type())
                })
            {
                return false;
            }
        }
    }
    // The original callback uses real stored effects, not empty flag sentinels.
    for name in ["mark01", "mark02", "mark03"] {
        let Some(entity) = entities.iter().find(|entity| entity.name() == name) else {
            return false;
        };
        if !has_geometry(entity)
            || !object_component(entity).is_some_and(|component| {
                let component = component.inner::<Pal4ObjectComponent>();
                component.object_type() == GobObjectType::EFFECT
                    && component
                        .entry()
                        .get_property(Fixed::STORE)
                        .and_then(GobProperty::value_i32)
                        == Some(1)
            })
        {
            return false;
        }
    }
    for name in [
        "move1", "move2", "move3", "move4", "move5", "move6", "move7", "move8", "JA01", "JA02",
        "mark", "MO002",
    ] {
        let Some(entity) = entities.iter().find(|entity| entity.name() == name) else {
            return false;
        };
        if !has_geometry(entity) {
            return false;
        }
        if name == "MO002"
            && !object_component(entity).is_some_and(|component| {
                component
                    .inner::<Pal4ObjectComponent>()
                    .motion
                    .as_ref()
                    .is_some_and(|motion| motion.borrow().render_ready)
            })
        {
            return false;
        }
    }
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct StaticActivationProgress {
    active: bool,
    visible: bool,
    pose: Mat44,
}

impl Pal4VmContext {
    pub(crate) fn item_activation_running(&self) -> bool {
        self.scene.borrow().object_entities().iter().any(|entity| {
            object_component(entity).is_some_and(|component| {
                component
                    .inner::<Pal4ObjectComponent>()
                    .item_activation
                    .as_ref()
                    .is_some_and(|controller| controller.borrow().running())
            })
        })
    }

    pub(crate) fn start_item_activation(&mut self, entity: &ComRc<IEntity>) -> bool {
        if self.item_activation_running() || !entity.enabled() || !entity.visible() {
            return false;
        }
        let Some(component) = object_component(entity) else {
            return false;
        };
        let component = component.inner::<Pal4ObjectComponent>();
        let Some(controller) = &component.item_activation else {
            return false;
        };
        if !component.active.get() {
            return false;
        }
        let mut controller = controller.borrow_mut();
        if !callback_ready(&self.scene.borrow().scene) {
            return false;
        }
        if !controller.targets.iter().all(|name| {
            self.scene.borrow().get_object(name).is_some_and(|target| {
                object_component(&target).is_some_and(|component| {
                    component
                        .inner::<Pal4ObjectComponent>()
                        .static_activation
                        .get()
                })
            })
        }) {
            return false;
        }
        let handle = self.session_handle();
        let mut session = handle.borrow_mut();
        let catalog = session.catalog();
        let (id, count) = controller.condition;
        let Some(property) = catalog.properties.get(&id) else {
            return false;
        };
        let result = controller.begin(session.state_mut());
        let (format_id, started) = match result {
            Ok(false) => return false,
            Ok(true) => (249, true),
            Err(_) => (247, false),
        };
        if let Some(format) = catalog.game_strings.get(&format_id) {
            let text =
                format
                    .replacen("%s", &property.name, 1)
                    .replacen("%d", &count.to_string(), 1);
            let _ = self.loader.dialog_artwork();
            session.show_reward_notice(text);
        }
        started
    }

    pub(crate) fn persist_static_activation(&self, entity: &ComRc<IEntity>) {
        let Some(component) = object_component(entity) else {
            return;
        };
        let component = component.inner::<Pal4ObjectComponent>();
        if !component.static_activation.get() {
            return;
        }
        let progress = StaticActivationProgress {
            active: component.active.get(),
            visible: entity.visible(),
            pose: *entity.transform().borrow().matrix(),
        };
        let key = self.reward_key(entity);
        self.session_mut()
            .state_mut()
            .set_static_activation(key, progress);
    }

    pub(crate) fn restore_static_activations(&self) {
        for entity in self.scene.borrow().object_entities() {
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let component = component.inner::<Pal4ObjectComponent>();
            if !component.static_activation.get() {
                continue;
            }
            let saved = self
                .persistent_state()
                .static_activation(&self.reward_key(&entity))
                .cloned();
            let Some(saved) = saved else { continue };
            if !saved.valid() {
                continue;
            }
            entity.transform().borrow_mut().set_matrix(saved.pose);
            entity.set_visible(saved.visible);
            entity.set_enabled(saved.active);
            component.active.set(saved.active);
        }
    }
}

impl StaticActivationProgress {
    fn valid(&self) -> bool {
        self.pose
            .floats()
            .iter()
            .flatten()
            .all(|value| value.is_finite())
            && self.pose[3] == [0., 0., 0., 1.]
    }
}

impl ScriptVm<Pal4VmContext> {
    pub(crate) fn item_activation_busy(&self) -> bool {
        if self.vm_context().item_activation_running() {
            return true;
        }
        let scene = self.vm_context().scene.borrow();
        let Some(module) = &scene.module else {
            return false;
        };
        scene.object_entities().iter().any(|entity| {
            object_component(entity).is_some_and(|component| {
                component
                    .inner::<Pal4ObjectComponent>()
                    .item_activation
                    .as_ref()
                    .is_some_and(|controller| {
                        self.task_script_running(module, &controller.borrow().script)
                    })
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controller() -> ItemActivation {
        ItemActivation {
            ready: true,
            targets: ["first".into(), "second".into(), "third".into()],
            script: "callback".into(),
            condition: (3250, 3),
            waits: [0.; 4],
            remaining: 1,
            clocks: None,
            script_started: false,
        }
    }

    #[test]
    fn conditions_are_atomic_single_use_and_not_refunded_by_cancellation() {
        for quantity in [0, 2, 3, 5] {
            let mut state = Pal4PersistentState::new("OpenPAL4".into());
            state.add_equipment(3250, quantity);
            state.add_equipment(3251, 7);
            let mut program = controller();
            program.ready = false;
            assert_eq!(program.begin(&mut state), Ok(false));
            program.ready = true;
            if quantity < 3 {
                assert_eq!(program.begin(&mut state), Err(()));
                assert!(program.available());
                assert!(!program.running());
                assert_eq!(state.equipment_count(3250), quantity);
            } else {
                assert_eq!(program.begin(&mut state), Ok(true));
                assert_eq!(program.begin(&mut state), Ok(false));
                program.cancel();
                assert_eq!(program.begin(&mut state), Ok(false));
                assert_eq!(state.equipment_count(3250), quantity - 3);
                assert!(
                    controller().available(),
                    "nonstored source is fresh on a new visit"
                );
            }
            assert_eq!(state.equipment_count(3251), 7);
        }
    }

    #[test]
    fn activation_startup_and_waited_script_have_distinct_strict_clocks() {
        let mut state = Pal4PersistentState::new("OpenPAL4".into());
        state.add_equipment(3250, 3);
        let mut program = controller();
        program.waits[0] = 0.25;
        assert_eq!(program.begin(&mut state), Ok(true));
        for delta in [0., f32::NAN, -1., 0.25] {
            assert!(program.advance(delta, false).is_empty());
        }
        for expected in 0..3 {
            let actions = program.advance(0.25, false);
            assert!(matches!(actions.as_slice(), [Action::Activate(index)] if *index == expected));
        }
        assert!(
            program.advance(0.25, false).is_empty(),
            "task2 startup does not launch its callback"
        );
        assert!(matches!(
            program.advance(0.25, false).as_slice(),
            [Action::Script]
        ));
        for _ in 0..5 {
            assert!(program.advance(0.25, true).is_empty());
            assert!(program.running());
        }
        assert!(program.advance(0.25, false).is_empty());
        assert!(program.running(), "group settles after its task completes");
        program.advance(0.25, false);
        assert!(!program.running());
        assert!(!program.available());
    }

    #[test]
    fn stored_static_activation_preserves_independent_render_activation_and_pose() {
        let mut pose = Mat44::new_identity();
        pose[0][3] = 123.;
        let progress = StaticActivationProgress {
            active: true,
            visible: false,
            pose,
        };
        let mut state = Pal4PersistentState::new("OpenPAL4".into());
        state.set_static_activation("m17\\5\\redball01".into(), progress);
        let restored: Pal4PersistentState =
            serde_json::from_value(serde_json::to_value(state).unwrap()).unwrap();
        let saved = restored.static_activation("m17\\5\\redball01").unwrap();
        assert!(saved.active && !saved.visible && saved.valid());
        assert_eq!(saved.pose[0][3], 123.);
        for value in [f32::NAN, f32::INFINITY, 2.] {
            let mut malformed = saved.clone();
            malformed.pose[3][3] = value;
            assert!(!malformed.valid());
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m17_complete_item_programs_reject_partial_or_unsupported_tasks() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end("/gamedata/scenedata/M17/5/GameObjs.gob")
                .unwrap(),
        ))
        .unwrap();
        let catalog = super::super::gameplay::GameplayCatalog::load(&vfs).unwrap();
        for id in 247..=250 {
            println!(
                "original condition feedback {id}: {}",
                catalog.game_strings[&id]
            );
        }
        let mut found = Vec::new();
        for (entry, kind) in gob.entries.iter().zip(&gob.header.object_types) {
            let Some(program) = ItemActivation::from_entry(entry, *kind) else {
                continue;
            };
            let program = program.into_inner();
            let name = entry.name.to_string().unwrap();
            let id = match name.as_str() {
                "blue" => 3252,
                "red" => 3250,
                "yellow" => 3251,
                _ => panic!("{name}"),
            };
            assert_eq!(program.condition, (id, 3));
            assert_eq!(program.script, "func7001");
            assert!(
                !program.available(),
                "rendering and callback must first be admitted"
            );
            for (index, target) in program.targets.iter().enumerate() {
                assert_eq!(target, &format!("{name}Ball{:02}", index + 1));
                let i = gob
                    .entries
                    .iter()
                    .position(|entry| entry.name.to_string().unwrap() == *target)
                    .unwrap();
                assert!(target_metadata(&gob.entries[i], gob.header.object_types[i]));
            }
            for broken in 0..3 {
                let mut unsupported = entry.clone();
                let list = unsupported
                    .parameters
                    .iter_mut()
                    .find_map(|property| {
                        if let GobProperty::GobPropertyObjectArray(array) = property {
                            if array
                                .0
                                .first()
                                .is_some_and(|task| task.get_property(Task::TYPE).is_some())
                            {
                                return Some(&mut array.0);
                            }
                        }
                        None
                    })
                    .unwrap();
                match broken {
                    0 => {
                        list.remove(0);
                    }
                    1 => {
                        list[0]
                            .properties
                            .retain(|property| property.name() != Task::WAIT_MODE);
                    }
                    _ => {
                        list[3]
                            .properties
                            .retain(|property| property.name() != Task::SCRIPT_WAIT);
                    }
                }
                assert!(ItemActivation::from_entry(&unsupported, *kind).is_none());
            }
            found.push(name);
        }
        found.sort();
        assert_eq!(found, ["blue", "red", "yellow"]);
    }
}

impl ScriptVm<Pal4VmContext> {
    pub(crate) fn tick_item_activations(&mut self, delta: f32) {
        let (entities, module) = {
            let scene = self.vm_context().scene.borrow();
            (scene.object_entities(), scene.module.clone())
        };
        let Some(module) = module else { return };
        for entity in entities {
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let component = component.inner::<Pal4ObjectComponent>();
            let Some(controller) = &component.item_activation else {
                continue;
            };
            if !entity.enabled() || !component.active.get() {
                controller.borrow_mut().cancel();
                continue;
            }
            let running = self.task_script_running(&module, &controller.borrow().script);
            let actions = controller.borrow_mut().advance(delta, running);
            for action in actions {
                let success = match action {
                    Action::Activate(index) => {
                        let name = controller.borrow().targets[index].clone();
                        self.vm_context().activate_object(&name, true)
                    }
                    Action::Script => {
                        self.start_task_script(module.clone(), &controller.borrow().script)
                    }
                };
                if !success {
                    controller.borrow_mut().cancel();
                    log::warn!("PAL4 item activation dependency lost: {}", entity.name());
                    break;
                }
            }
        }
    }
}
