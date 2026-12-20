use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use fileformats::pal4::gob::{
    GobEntry, GobFixedProperty as Fixed, GobGomTaskProperty as Task, GobMachineProperty as Machine,
    GobObjectType, GobProperty,
};

pub(crate) struct ObjectCamera {
    pub filename: String,
    pub auto_seek: bool,
    running: RefCell<Option<Rc<Cell<bool>>>>,
    settlement_scans: Cell<u8>,
}

impl ObjectCamera {
    pub fn from_entry(entry: &GobEntry, kind: u32) -> Option<Self> {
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
            || entry
                .parameters
                .iter()
                .any(|property| property.name().starts_with("PAL4_GAMEOBJECT_float"))
            || integer(Machine::AUTO_TOUCH, 0) != 0
            || integer(Machine::REPEAT, 0) != 0
            || integer(Fixed::STORE, 0) != 0
            || integer(Fixed::RESEARCH_NUM, -1) != -1
            || integer(Fixed::CLIP, 0) != 0
            || integer(Fixed::CAMERA_COLLIDE, 0) != 0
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
        let [task] = tasks.as_slice() else {
            return None;
        };
        if task.get_property(Task::TYPE)?.value_i32()? != 11
            || task.get_property(Task::WAIT_MODE)?.value_i32()? != 1
            || task.get_property(Task::WAIT_TIME)?.value_f32()? != 0.
            || task.get_property(Task::EXPT_TIME)?.value_f32()? != 0.
        {
            return None;
        }
        let filename = task.get_property(Task::CAMERA_FILENAME)?.value_string()?;
        if filename.is_empty() || filename.contains(['/', '\\', '.', ':']) {
            return None;
        }
        let auto_seek = match task.get_property(Task::CAMERA_AUTOSEEK)?.value_i32()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        // Unlimited research counts never reach the native disappearance branch.
        Some(Self {
            filename: filename.to_string(),
            auto_seek,
            running: RefCell::new(None),
            settlement_scans: Cell::new(0),
        })
    }

    pub fn available(&self) -> bool {
        self.settlement_scans.get() == 0
            && self.running.borrow().as_ref().is_none_or(|run| !run.get())
    }

    pub fn begin(&self) -> Option<Rc<Cell<bool>>> {
        if !self.available() {
            return None;
        }
        let running = Rc::new(Cell::new(true));
        self.running.replace(Some(running.clone()));
        Some(running)
    }

    pub fn cancel(&self) {
        self.settlement_scans.set(0);
        if let Some(run) = self.running.take() {
            run.set(false);
        }
    }

    pub(super) fn finish_task(&self) {
        // The group recognizes completion first; the next machine scan clears busy.
        self.settlement_scans.set(2);
    }

    pub(super) fn advance_settlement(&self) {
        self.settlement_scans
            .set(self.settlement_scans.get().saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m08_object_camera_admission_and_interaction() {
        use crate::openpal4::{
            comdef::IPal4ObjectComponent,
            object_component::Pal4ObjectComponent,
            scene::{Pal4Scene, SceneInteraction, TAG_OBJECT},
        };
        use radiance::{
            comdef::{IComponent, IEntityExt},
            input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge},
            math::{Mat44, Transform, Vec3},
            scene::CoreEntity,
        };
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
        let mut found = 0;
        for (map, block) in [("M08", "2"), ("M08", "3"), ("M14", "3")] {
            let bytes = vfs
                .read_to_end(&format!("/gamedata/scenedata/{map}/{block}/GameObjs.gob"))
                .unwrap();
            let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
            let mut scene = Pal4Scene::new_empty();
            scene.player_interaction_diameters[0] = 80.;
            for (entry, kind) in gob.entries.iter().zip(&gob.header.object_types) {
                let Some(program) = ObjectCamera::from_entry(entry, *kind) else {
                    continue;
                };
                assert_eq!(map, "M08", "mixed M14 programs must stay gated");
                found += 1;
                assert!(matches!(
                    program.filename.as_str(),
                    "viewfloor" | "restoreMode5"
                ));
                assert!(program.auto_seek);
                let mut unsupported = entry.clone();
                for property in &mut unsupported.properties {
                    if let GobProperty::GobPropertyI32(property) = property {
                        if property.name == Fixed::RESEARCH_NUM {
                            property.value = 1;
                        }
                    }
                }
                assert!(ObjectCamera::from_entry(&unsupported, *kind).is_none());
                for property in &mut unsupported.properties {
                    if let GobProperty::GobPropertyI32(property) = property {
                        if property.name == Fixed::RESEARCH_NUM {
                            property.value = -1;
                        } else if property.name == Fixed::STORE {
                            property.value = 1;
                        }
                    }
                }
                assert!(ObjectCamera::from_entry(&unsupported, *kind).is_none());
                let entity = CoreEntity::create(entry.name.to_string().unwrap(), true);
                entity.add_tag(TAG_OBJECT);
                let component =
                    Pal4ObjectComponent::create(entry.clone(), *kind, Mat44::new_identity());
                entity.add_component(
                    IPal4ObjectComponent::uuid(),
                    component.query_interface::<IComponent>().unwrap(),
                );
                // Both original centers lie inside each other's radius. Select
                // the nearer controller, never activate both on proximity.
                entity.transform().borrow_mut().set_position(&Vec3::new(
                    (found % 2) as f32 * 12.,
                    0.,
                    0.,
                ));
                entity.update_world_transform(&Transform::new());
                scene.scene.add_entity(entity.clone());
                assert!(scene.test_interaction(input(false), 0).is_none());
                assert!(matches!(
                    scene.test_interaction(input(true), 0),
                    Some(SceneInteraction::Camera(_))
                ));
                let program = component
                    .inner::<Pal4ObjectComponent>()
                    .camera
                    .as_ref()
                    .unwrap();
                let run = program.begin().unwrap();
                assert!(program.begin().is_none());
                assert!(scene.reset_object(&entity.name()));
                assert!(!run.get());
                let replacement = program.begin().unwrap();
                assert!(!Rc::ptr_eq(&run, &replacement));
                assert!(!run.get());
                program.cancel();
                assert!(!replacement.get());
                entity.set_visible(false);
                entity.set_enabled(false);
            }
            if map == "M08" {
                for entity in scene.object_entities() {
                    entity.set_visible(true);
                    entity.set_enabled(true);
                }
                let Some(SceneInteraction::Camera(nearest)) =
                    scene.test_interaction(input(true), 0)
                else {
                    panic!("camera interaction missing");
                };
                assert_eq!(nearest.name(), "camera2");
            }
        }
        assert_eq!(found, 4);
    }
}
