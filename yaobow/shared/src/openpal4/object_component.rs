//! Host-implemented `IPal4ObjectComponent`.
//!
//! Per-object metadata carried on each loaded GOB object entity.
//! Replaces the old index-parallel `objects_gob_indices` /
//! `objects_initial_transforms` Vecs on [`Pal4Scene`] *and* the
//! `objects_gob` lookup table: object entities are discovered via the
//! engine tag query (`TAG_OBJECT`), and the bits that aren't recoverable
//! from the entity itself — the authoring [`GobEntry`], its per-index
//! object-type tag (from `GobHeader::object_types`), and the load-time
//! transform `giGOBReset` restores to — ride on the entity as a
//! component. Nothing external indexes back into the parsed `GobFile`.
//!
//! The component is read back through the inherent Rust impl via
//! `query_interface().inner::<Pal4ObjectComponent>()` (the same pattern
//! used by `TriggerVolumeComponent`); the COM interface itself carries
//! no methods.
//!
//! [`Pal4Scene`]: super::scene::Pal4Scene

use crosscom::ComRc;
#[cfg(vulkan)]
use fileformats::pal4::gob::GobParameterBlock;
use fileformats::pal4::gob::{GobEntry, GobFixedProperty, GobObjectType, GobProperty};
use radiance::math::Mat44;

use super::comdef::{IPal4ObjectComponent, IPal4ObjectComponentImpl};

pub struct Pal4ObjectComponent {
    /// The authoring `GobEntry` (cloned at load) that produced this
    /// object. Carries everything callers used to recover via
    /// `objects_gob.entries.get(gob_index)`: `folder` for sibling
    /// `.anm`/`.dff` lookups, `research_function`/`trigger_distance`
    /// for the proximity-interaction trigger, the authored
    /// position/rotation, etc.
    entry: GobEntry,

    /// The object's GOB type tag (`GobObjectType::*`), sourced from
    /// `GobHeader::object_types[i]`. It is stored per-index in the
    /// header rather than on `GobEntry`, so it is captured separately
    /// here for the `/v1/state` `kind` field.
    object_type: u32,

    /// The object's full `Transform` matrix captured at scene load.
    /// `giGOBReset` restores the entity to this matrix after any number
    /// of `giGOBSetPosition` / `giGOBMovment` / `giGOBScale` calls. We
    /// snapshot the whole `Mat44` (not a decomposed pos/rot/scale) to
    /// sidestep the multiplicative load-time transform chain and gimbal
    /// lock — see the historical note in `Pal4Scene`.
    initial_transform: Mat44,
    pub(crate) active: std::cell::Cell<bool>,
    pub(crate) research_enabled: std::cell::Cell<bool>,
    remaining_research: std::cell::Cell<i32>,
    pub(crate) effect: std::cell::RefCell<Option<super::world_effect::ObjectEffect>>,
    pub(crate) rewards: Option<std::cell::RefCell<super::rewards::ObjectRewards>>,
    pub(crate) continuous_rotation: Option<f32>,
    pub(crate) motion: Option<std::cell::RefCell<super::mechanisms::ObjectMotion>>,
    pub(crate) switch: Option<std::cell::RefCell<super::mechanisms::ObjectSwitch>>,
    pub(crate) links: Option<std::cell::RefCell<super::mechanisms::ObjectLinks>>,
    pub(crate) timer: Option<std::cell::RefCell<super::mechanisms::ObjectTimer>>,
    pub(crate) camera: Option<super::object_camera::ObjectCamera>,
    pub(crate) quake: Option<std::cell::RefCell<super::camera_quake::ObjectQuake>>,
    pub(crate) item_activation: Option<std::cell::RefCell<super::item_activation::ItemActivation>>,
    pub(crate) static_activation: std::cell::Cell<bool>,
    pub(crate) traversal:
        Option<std::cell::RefCell<super::traversal_controller::TraversalController>>,
    pub(crate) script_motion: std::cell::RefCell<Option<super::mechanisms::ScriptObjectMotion>>,
    pub(crate) platform: std::cell::Cell<bool>,
    pub(crate) platform_script: Option<std::cell::RefCell<super::platforms::ScriptPlatform>>,
    pub(crate) obstacle: Option<std::cell::RefCell<super::obstacle::ObjectObstacle>>,
}

ComObject_Pal4ObjectComponent!(super::Pal4ObjectComponent);

impl Pal4ObjectComponent {
    pub fn create(
        entry: GobEntry,
        object_type: u32,
        initial_transform: Mat44,
    ) -> ComRc<IPal4ObjectComponent> {
        let rewards = super::rewards::ObjectRewards::from_entry(&entry, object_type);
        let continuous_rotation = super::scene::continuous_rotation_speed(&entry, object_type);
        let motion = super::mechanisms::ObjectMotion::from_entry(&entry, object_type);
        let switch = super::mechanisms::ObjectSwitch::from_entry(&entry, object_type);
        let links = super::mechanisms::ObjectLinks::from_entry(&entry, object_type);
        let timer = super::mechanisms::ObjectTimer::from_entry(&entry, object_type);
        let camera = super::object_camera::ObjectCamera::from_entry(&entry, object_type);
        let quake = super::camera_quake::ObjectQuake::from_entry(&entry, object_type);
        let item_activation =
            super::item_activation::ItemActivation::from_entry(&entry, object_type);
        let traversal = super::traversal_controller::TraversalController::from_entry(
            &entry,
            object_type,
            initial_transform,
        )
        .map(std::cell::RefCell::new);
        let platform_script = super::platforms::ScriptPlatform::from_entry(&entry, object_type)
            .map(std::cell::RefCell::new);
        let obstacle = super::obstacle::ObjectObstacle::from_entry(&entry, object_type);
        let initial_transform = motion.as_ref().map_or(initial_transform, |motion| {
            motion.borrow().initial_transform
        });
        ComRc::from_object(Self {
            active: std::cell::Cell::new(entry.active != 0),
            research_enabled: std::cell::Cell::new(entry.flags[2] != 0),
            remaining_research: std::cell::Cell::new(if object_type == GobObjectType::GENERIC {
                Self::authored_generic_research_count(&entry)
            } else {
                entry
                    .get_property(GobFixedProperty::RESEARCH_NUM)
                    .and_then(GobProperty::value_i32)
                    .unwrap_or(-1)
            }),
            effect: std::cell::RefCell::new(None),
            entry,
            object_type,
            initial_transform,
            rewards,
            continuous_rotation,
            motion,
            switch,
            links,
            timer,
            camera,
            quake,
            item_activation,
            static_activation: std::cell::Cell::new(false),
            traversal,
            script_motion: std::cell::RefCell::new(None),
            platform: std::cell::Cell::new(false),
            platform_script,
            obstacle,
        })
    }

    /// The full authoring `GobEntry`.
    pub fn entry(&self) -> &GobEntry {
        &self.entry
    }

    /// The object's GOB type tag (`GobObjectType::*`).
    pub fn object_type(&self) -> u32 {
        self.object_type
    }

    pub(super) fn minimap_marker(&self) -> i32 {
        self.entry
            .get_property(GobFixedProperty::MARKER)
            .and_then(GobProperty::value_i32)
            .unwrap_or(0)
    }

    pub(super) fn supports_taskless_obstacle_touch(&self) -> bool {
        self.obstacle
            .as_ref()
            .is_some_and(|obstacle| obstacle.borrow().supports_taskless_touch())
    }

    pub(super) fn has_remaining_research(&self) -> bool {
        if let Some(obstacle) = &self.obstacle {
            let obstacle = obstacle.borrow();
            if obstacle.supports_taskless_touch() {
                return obstacle.has_remaining_research();
            }
        }
        self.rewards.as_ref().map_or_else(
            || self.remaining_research.get() != 0,
            |rewards| rewards.borrow().has_remaining_research(),
        )
    }

    pub(super) fn settle_generic_research(&self) -> bool {
        debug_assert_eq!(self.object_type, GobObjectType::GENERIC);
        let count = self.remaining_research.get();
        if count > 0 {
            self.remaining_research.set(count - 1);
        }
        count == 1
    }

    pub(super) fn reset_generic_research(&self) {
        debug_assert_eq!(self.object_type, GobObjectType::GENERIC);
        self.remaining_research
            .set(Self::authored_generic_research_count(&self.entry));
    }

    pub(super) fn research_auto_disappears(&self) -> bool {
        Self::numeric_property(&self.entry, GobFixedProperty::AUTO_DISAPPEAR).unwrap_or(1) != 0
    }

    pub(super) fn generic_stores_activation(&self) -> bool {
        debug_assert_eq!(self.object_type, GobObjectType::GENERIC);
        Self::numeric_property(&self.entry, GobFixedProperty::STORE).unwrap_or(1) != 0
    }

    pub(super) fn generic_uses_camera_clip(&self) -> bool {
        self.object_type == GobObjectType::GENERIC
            && Self::numeric_property(&self.entry, GobFixedProperty::CLIP).unwrap_or(1) != 0
    }

    #[cfg(vulkan)]
    pub(super) fn float_uses_camera_clip(&self) -> bool {
        self.object_type == GobObjectType::FLOAT
            && Self::numeric_property(&self.entry, GobFixedProperty::CLIP).unwrap_or(1) != 0
    }

    #[cfg(vulkan)]
    pub(super) fn uses_field_clump_order(&self) -> bool {
        match self.object_type {
            GobObjectType::GENERIC | GobObjectType::GET_ITEM => true,
            GobObjectType::FLOAT => {
                // The FLOAT parameter reader cancels inherited auto-disappearance.
                !self.research_auto_disappears()
                    || self.entry.get_parameter(GobParameterBlock::FLOAT).is_some()
            }
            GobObjectType::OBSTACLE => {
                // Finite task-backed clumps still lack native task-settlement retirement.
                !self.entry.obstacle_self_visible()
                    || !self.research_auto_disappears()
                    || Self::numeric_property(&self.entry, GobFixedProperty::RESEARCH_NUM)
                        .is_some_and(|count| count < 0)
                    || self.obstacle.as_ref().is_some_and(|obstacle| {
                        obstacle.borrow().supports_taskless_touch()
                    })
            }
            _ => false,
        }
    }

    pub(super) fn interaction_height_limited(&self) -> bool {
        let value = if self.object_type == GobObjectType::GENERIC {
            Self::numeric_property(&self.entry, GobFixedProperty::HEIGHT_LIMIT).unwrap_or(1)
        } else {
            self.entry
                .get_property(GobFixedProperty::HEIGHT_LIMIT)
                .and_then(GobProperty::value_i32)
                .unwrap_or(0)
        };
        value != 0
    }

    fn authored_generic_research_count(entry: &GobEntry) -> i32 {
        Self::numeric_property(entry, GobFixedProperty::RESEARCH_NUM).unwrap_or(1)
    }

    fn numeric_property(entry: &GobEntry, name: &str) -> Option<i32> {
        entry.get_property(name).and_then(|property| {
            property
                .value_i32()
                .or_else(|| property.value_f32().map(|value| value as i32))
        })
    }

    pub(crate) fn ordered_float_motion(
        &self,
    ) -> Option<&std::cell::RefCell<super::mechanisms::ObjectMotion>> {
        self.motion
            .as_ref()
            .filter(|_| self.object_type == fileformats::pal4::gob::GobObjectType::FLOAT)
    }

    /// The raw GOB `folder` (e.g. `gamedata\PALObject\OM01\`) that
    /// authored this object, used to locate its sibling `.anm`/`.dff`.
    /// Empty string if the field fails to decode.
    pub fn folder(&self) -> String {
        self.entry.folder.to_string().unwrap_or_default()
    }

    /// The script function invoked on the player's "Examine"/"Research"
    /// action; empty string means no handler.
    pub fn research_function(&self) -> String {
        self.entry.research_function.to_string().unwrap_or_default()
    }

    /// Trigger / culling distance in world units.
    pub fn trigger_distance(&self) -> f32 {
        self.entry.trigger_distance
    }

    pub fn initial_transform(&self) -> Mat44 {
        self.initial_transform
    }
}

impl IPal4ObjectComponentImpl for Pal4ObjectComponent {}

impl radiance::comdef::IComponentImpl for Pal4ObjectComponent {
    fn on_loading(&self) -> crosscom::Void {}
    fn on_updating(&self, _delta_sec: f32) -> crosscom::Void {}
    fn on_unloading(&self) {
        if let Some(effect) = self.effect.borrow_mut().take() {
            effect.release_group();
        }
        if let Some(quake) = &self.quake {
            quake.borrow_mut().cancel();
        }
        if let Some(controller) = &self.item_activation {
            controller.borrow_mut().cancel();
        }
        if let Some(traversal) = &self.traversal {
            traversal.borrow_mut().cancel();
        }
        if let Some(camera) = &self.camera {
            camera.cancel();
        }
        self.script_motion.borrow_mut().take();
        if let Some(motion) = self.motion.as_ref() {
            motion.borrow_mut().stop_sound();
        }
    }
}
