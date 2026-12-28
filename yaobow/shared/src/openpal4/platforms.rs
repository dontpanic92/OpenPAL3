use crosscom::ComRc;
use fileformats::pal4::gob::{
    GobEntry, GobFixedProperty as Fixed, GobFloatProperty as Float, GobGomTaskProperty as Task,
    GobMachineProperty as Machine, GobObjectType, GobParameterBlock, GobProperty,
};
use radiance::{
    comdef::{IEntity, IEntityExt},
    components::collision::CollisionWorldComponent,
    math::{Transform, Vec3},
    scene::ISceneExt,
};

use super::vm_context::Pal4VmContext;
use super::{
    object_component::Pal4ObjectComponent,
    scene::{Pal4Scene, object_component},
};
use crate::scripting::angelscript::{ScriptModule, ScriptVm};

const BOARD_HEIGHT: f32 = 15.;

pub(crate) fn supported_metadata(entry: &GobEntry) -> bool {
    entry
        .research_function
        .to_string()
        .is_ok_and(|name| name.is_empty())
        && supported_motion_metadata(entry)
}

pub(crate) fn supported_motion_metadata(entry: &GobEntry) -> bool {
    let integer = |name, default| {
        entry
            .get_property(name)
            .or_else(|| entry.get_parameter(name))
            .and_then(GobProperty::value_i32)
            .unwrap_or(default)
    };
    entry.active != 0
        && entry.research_function.to_string().is_ok()
        && matches!(integer(GobParameterBlock::FLOAT, -1), 1 | 2)
        && matches!(integer(Float::AUTO_TOUCH, 0), 0 | 1)
        && matches!(integer(Float::TOUCH_TYPE, 1), 0 | 1)
        && matches!(integer(Fixed::STORE, 0), 0 | 1)
        && matches!(integer(Fixed::CLIP, 0), 0 | 1)
        && matches!(integer(Fixed::AUTO_DISAPPEAR, 0), 0 | 1)
        && integer(Fixed::MARKER, 0) == 0
        && integer(Fixed::HIDE, 0) == 0
        && integer(Fixed::VALIDFOR, -1) == -1
        && !entry.parameters.iter().any(|property| {
            if let GobProperty::GobPropertyObjectArray(array) = property {
                property.name() == Machine::CONDITION
                    && array.0.iter().any(|condition| {
                        condition
                            .get_property(Machine::PROPID)
                            .and_then(GobProperty::value_i32)
                            .is_some_and(|id| id >= 0)
                    })
            } else {
                false
            }
        })
}

pub(crate) fn supported_platform(entry: &GobEntry, kind: u32, has_motion: bool) -> bool {
    kind == GobObjectType::FLOAT
        && if has_motion {
            supported_motion_metadata(entry)
        } else {
            supported_metadata(entry)
        }
        && (has_motion
            || ScriptPlatform::from_entry(entry, kind).is_some()
            || supported_fixed_platform(entry))
}

fn supported_fixed_platform(entry: &GobEntry) -> bool {
    supported_metadata(entry)
        && entry
            .get_property(Fixed::CLIP)
            .or_else(|| entry.get_parameter(Fixed::CLIP))
            .and_then(GobProperty::value_i32)
            .unwrap_or(0)
            == 0
        && !entry
            .parameters
            .iter()
            .any(|property| property.name().starts_with(Machine::TASK_LIST_PREFIX))
        && entry
            .position
            .iter()
            .chain(&entry.rotation)
            .all(|value| value.is_finite())
        && entry.get_property(Fixed::SCALE).is_none_or(|property| {
            property
                .value_f32()
                .is_some_and(|scale| scale.is_finite() && scale > 0.)
        })
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct FixedPlatformProgress {
    active: bool,
    visible: bool,
    position: Vec3,
    rotation: Vec3,
}

impl FixedPlatformProgress {
    fn stored_component(
        entity: &ComRc<IEntity>,
    ) -> Option<ComRc<super::comdef::IPal4ObjectComponent>> {
        let component = object_component(entity)?;
        let object = component.inner::<Pal4ObjectComponent>();
        let entry = object.entry();
        (object.platform.get()
            && object.object_type() == GobObjectType::FLOAT
            && supported_fixed_platform(entry)
            && entry
                .get_property(Fixed::STORE)
                .or_else(|| entry.get_parameter(Fixed::STORE))
                .and_then(GobProperty::value_i32)
                == Some(1))
        .then_some(component)
    }

    fn valid(&self) -> bool {
        [
            self.position.x,
            self.position.y,
            self.position.z,
            self.rotation.x,
            self.rotation.y,
            self.rotation.z,
        ]
        .iter()
        .all(|value| value.is_finite())
    }

    fn snapshot(entity: &ComRc<IEntity>) -> Option<Self> {
        let component = Self::stored_component(entity)?;
        let reference = Vec3::from(component.inner::<Pal4ObjectComponent>().entry().rotation);
        let reference = Vec3::new(
            reference.x.to_radians(),
            reference.y.to_radians(),
            reference.z.to_radians(),
        );
        let transform = entity.transform();
        let transform = transform.borrow();
        let saved = Self {
            active: component.inner::<Pal4ObjectComponent>().active.get(),
            visible: entity.visible(),
            position: transform.position(),
            rotation: super::mechanisms::captured_rotation(transform.matrix(), &reference),
        };
        saved.valid().then_some(saved)
    }

    fn restore(&self, entity: &ComRc<IEntity>, scene: &Pal4Scene) -> bool {
        let Some(component) = Self::stored_component(entity) else {
            return false;
        };
        if !self.valid() {
            return false;
        }
        let mut transform =
            Transform::from_matrix(component.inner::<Pal4ObjectComponent>().initial_transform());
        let scale: [f32; 3] = std::array::from_fn(|column| {
            (0..3)
                .map(|row| transform.matrix()[row][column].powi(2))
                .sum::<f32>()
                .sqrt()
        });
        transform
            .clear_rotation()
            .scale_local(&Vec3::new(scale[0], scale[1], scale[2]))
            .rotate_axis_angle_local(&Vec3::BACK, self.rotation.z)
            .rotate_axis_angle_local(&Vec3::UP, self.rotation.y)
            .rotate_axis_angle_local(&Vec3::EAST, self.rotation.x)
            .set_position(&self.position);
        entity
            .transform()
            .borrow_mut()
            .set_matrix(*transform.matrix());
        #[cfg(vulkan)]
        super::field_order::FieldClump::mark_transform_write(
            entity.inner::<radiance::scene::CoreEntity>(),
        );
        component
            .inner::<Pal4ObjectComponent>()
            .active
            .set(self.active);
        entity.set_visible(self.visible);
        entity.set_enabled(self.active);
        scene.clear_platform_rider_for(entity);
        true
    }
}

impl Pal4VmContext {
    pub(crate) fn persist_fixed_platform(&self, entity: &ComRc<IEntity>) {
        if let Some(saved) = FixedPlatformProgress::snapshot(entity) {
            let key = self.reward_key(entity);
            self.session_handle()
                .borrow_mut()
                .state_mut()
                .set_fixed_platform(key, saved);
        }
    }

    pub(crate) fn restore_fixed_platforms(&self) {
        for entity in self.scene.borrow().object_entities() {
            let saved = self
                .session_handle()
                .borrow()
                .state()
                .fixed_platform(&self.reward_key(&entity))
                .cloned();
            if let Some(saved) = saved {
                saved.restore(&entity, &self.scene.borrow());
            }
        }
    }
}

pub(crate) fn examine_available(entry: &GobEntry, module: &ScriptModule) -> bool {
    entry.research_function.to_string().is_ok_and(|name| {
        name.is_empty()
            || module
                .functions
                .iter()
                .any(|function| function.name == name)
    })
}

enum ScriptPlatformPhase {
    Idle,
    Waiting(f32),
    Running,
    Settling,
}

pub(crate) struct ScriptPlatform {
    function: String,
    delay: f32,
    remaining: i32,
    phase: ScriptPlatformPhase,
}

impl ScriptPlatform {
    pub(crate) fn function_name(&self) -> &str {
        &self.function
    }

    pub(crate) fn from_entry(entry: &GobEntry, kind: u32) -> Option<Self> {
        if kind != GobObjectType::FLOAT || !supported_metadata(entry) {
            return None;
        }
        let integer = |name, default| {
            entry
                .get_property(name)
                .or_else(|| entry.get_parameter(name))
                .and_then(GobProperty::value_i32)
                .unwrap_or(default)
        };
        if integer(Fixed::CLIP, 0) != 0
            || integer(Fixed::STORE, 0) != 0
            || integer(Fixed::AUTO_DISAPPEAR, 0) != 0
            || integer(Float::TOUCH_TYPE, 1) != 0
            || integer(Float::AUTO_TOUCH, 0) != 0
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
        let [task] = tasks.as_slice() else {
            return None;
        };
        let get_i32 = |name| task.get_property(name).and_then(GobProperty::value_i32);
        let get_f32 = |name| task.get_property(name).and_then(GobProperty::value_f32);
        let delay = get_f32(Task::WAIT_TIME)?;
        let function = task
            .get_property(Task::SCRIPT_FUNC)?
            .value_string()?
            .to_owned();
        // With no predecessor, start-relative and finish-relative waits coincide.
        if get_i32(Task::TYPE) != Some(2)
            || !matches!(get_i32(Task::WAIT_MODE), Some(1 | 2))
            || !matches!(get_i32(Task::SCRIPT_WAIT), Some(0 | 1))
            || get_f32(Task::EXPT_TIME) != Some(0.)
            || !delay.is_finite()
            || delay < 0.
            || function.is_empty()
        {
            return None;
        }
        Some(Self {
            function,
            delay,
            remaining: integer(Fixed::RESEARCH_NUM, -1),
            phase: ScriptPlatformPhase::Idle,
        })
    }

    fn board(&mut self) {
        if matches!(self.phase, ScriptPlatformPhase::Idle) && self.remaining != 0 {
            if self.remaining > 0 {
                self.remaining -= 1;
            }
            self.phase = ScriptPlatformPhase::Waiting(0.);
        }
    }

    pub(crate) fn reset(&mut self) {
        // Native task destruction/reset does not destroy the separately registered script.
        self.phase = ScriptPlatformPhase::Idle;
    }

    fn advance(&mut self, delta_sec: f32) -> Option<String> {
        if !delta_sec.is_finite() || delta_sec <= 0. {
            return None;
        }
        match &mut self.phase {
            ScriptPlatformPhase::Waiting(clock) => {
                *clock += delta_sec;
                if *clock > self.delay {
                    self.phase = ScriptPlatformPhase::Running;
                    return Some(self.function.clone());
                }
            }
            ScriptPlatformPhase::Running => {
                self.phase = ScriptPlatformPhase::Settling;
            }
            ScriptPlatformPhase::Settling => self.phase = ScriptPlatformPhase::Idle,
            _ => {}
        }
        None
    }
}

pub(crate) fn enable_motion_camera_clip(entity: &ComRc<IEntity>) -> bool {
    use radiance::{
        comdef::{ISkinnedMeshComponent, IStaticMeshComponent},
        components::mesh::skinned_mesh::SkinnedMeshComponent,
    };
    fn contains_skin(entity: &ComRc<IEntity>) -> bool {
        entity
            .get_component(ISkinnedMeshComponent::uuid())
            .is_some()
            || entity.children().iter().any(contains_skin)
    }
    if !contains_skin(entity) {
        return enable_camera_clip(entity);
    }
    fn collect(entity: &ComRc<IEntity>, meshes: &mut Vec<ComRc<ISkinnedMeshComponent>>) -> bool {
        if let Some(mesh) = entity.get_component(ISkinnedMeshComponent::uuid()) {
            meshes.push(mesh.query_interface::<ISkinnedMeshComponent>().unwrap());
        } else if entity.get_component(IStaticMeshComponent::uuid()).is_some()
            || entity.get_rendering_component().is_some()
        {
            return false;
        }
        entity.children().iter().all(|child| collect(child, meshes))
    }
    let mut meshes = Vec::new();
    if !collect(entity, &mut meshes) || meshes.is_empty() {
        return false;
    }
    for mesh in &meshes {
        if !mesh
            .inner::<SkinnedMeshComponent>()
            .enable_bind_pose_camera_clip(1200.)
        {
            for mesh in &meshes {
                mesh.inner::<SkinnedMeshComponent>().disable_camera_clip();
            }
            return false;
        }
    }
    true
}

pub(crate) fn update_entity_camera_clip_distance(entity: &ComRc<IEntity>, distance: f32) {
    use radiance::{
        comdef::{ISkinnedMeshComponent, IStaticMeshComponent},
        components::mesh::{StaticMeshComponent, skinned_mesh::SkinnedMeshComponent},
    };
    if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
        let mesh = mesh.query_interface::<IStaticMeshComponent>().unwrap();
        let _ = mesh
            .inner::<StaticMeshComponent>()
            .update_camera_clip_distance(distance);
    }
    if let Some(mesh) = entity.get_component(ISkinnedMeshComponent::uuid()) {
        let mesh = mesh.query_interface::<ISkinnedMeshComponent>().unwrap();
        let _ = mesh
            .inner::<SkinnedMeshComponent>()
            .update_camera_clip_distance(distance);
    }
    for child in entity.children() {
        update_entity_camera_clip_distance(&child, distance);
    }
}

pub(crate) fn enable_camera_clip(entity: &ComRc<IEntity>) -> bool {
    configure_static_camera_clip(entity, Some(1200.), false)
}

pub(super) fn set_field_camera_clip(entity: &ComRc<IEntity>, distance: Option<f32>) -> bool {
    configure_static_camera_clip(entity, distance, true)
}

fn configure_static_camera_clip(
    entity: &ComRc<IEntity>,
    distance: Option<f32>,
    shared_color: bool,
) -> bool {
    use radiance::{comdef::IStaticMeshComponent, components::mesh::StaticMeshComponent};
    fn collect(entity: &ComRc<IEntity>, meshes: &mut Vec<ComRc<IStaticMeshComponent>>) -> bool {
        if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
            meshes.push(mesh.query_interface::<IStaticMeshComponent>().unwrap());
        } else if entity.get_rendering_component().is_some() {
            log::debug!(
                "Camera clipping unavailable for {}: rendering subtree is not rigid",
                entity.name()
            );
            return false;
        }
        entity.children().iter().all(|child| collect(child, meshes))
    }
    let mut meshes = Vec::new();
    if !collect(entity, &mut meshes) || meshes.is_empty() {
        return false;
    }
    let Some(distance) = distance else {
        for mesh in &meshes {
            mesh.inner::<StaticMeshComponent>().disable_camera_clip();
        }
        return true;
    };
    for mesh in &meshes {
        let component = mesh.inner::<StaticMeshComponent>();
        let enabled = if shared_color {
            component.enable_camera_clip_shared_color(distance, super::field_clip::FIELD_CLIP_POLICY)
        } else {
            component.enable_camera_clip(distance)
        };
        if !enabled {
            log::debug!(
                "Camera clipping unavailable for {}: missing sphere or unsupported renderer/material",
                entity.name()
            );
            for mesh in &meshes {
                mesh.inner::<StaticMeshComponent>().disable_camera_clip();
            }
            return false;
        }
    }
    true
}

impl ScriptVm<Pal4VmContext> {
    pub(crate) fn tick_platform_script(
        &mut self,
        component: &Pal4ObjectComponent,
        module: &Rc<RefCell<ScriptModule>>,
        delta_sec: f32,
        script_present: bool,
    ) {
        if component.platform.get() {
            if let Some(program) = component.platform_script.as_ref() {
                let function = program.borrow_mut().advance(delta_sec);
                if let Some(function) = function {
                    self.start_gob_task_script(module.clone(), &function, script_present);
                }
            }
        }
    }
}

pub(crate) struct PlatformRide {
    platform: ComRc<IEntity>,
    leader: usize,
    position: Vec3,
    yaw: f32,
    rider_position: Vec3,
}

pub(super) struct GroundHit {
    pub height: f32,
    pub platform: Option<ComRc<IEntity>>,
    pub prelight: Option<[u32; 3]>,
}

pub(super) fn ground_handoff_exceeds_limit(from_y: f32, support_y: f32) -> bool {
    (f64::from(from_y) - f64::from(support_y)).abs() > 10.
}

pub(super) fn ground_hit(
    world: &CollisionWorldComponent,
    point: Vec3,
    rise: f32,
    drop: f32,
) -> Option<GroundHit> {
    let origin = Vec3::new(point.x, point.y + rise, point.z);
    let limit = rise + drop;
    let floor = world
        .static_floor_hit(&origin)
        .filter(|hit| hit.depth <= limit);
    let deck = floating_floor_contact(world, &origin);
    // The movement selector (0x428980) visits static before floating and
    // replaces the candidate only on a strictly higher hit.
    if let Some((platform, hit)) = deck {
        if hit.depth <= limit && floor.is_none_or(|floor| hit.depth < floor.depth) {
            return Some(GroundHit {
                height: origin.y - hit.depth,
                platform: Some(platform),
                prelight: hit.prelight,
            });
        }
    }
    floor.map(|hit| GroundHit {
        height: origin.y - hit.depth,
        platform: None,
        prelight: hit.prelight,
    })
}

pub(super) fn floating_floor_hit(
    world: &CollisionWorldComponent,
    origin: &Vec3,
) -> Option<(ComRc<IEntity>, f32)> {
    floating_floor_contact(world, origin).map(|(entity, hit)| (entity, hit.depth))
}

pub(super) fn placement_support(
    world: &CollisionWorldComponent,
    floating: bool,
    point: Vec3,
    rise: f32,
    drop: f32,
) -> Option<Vec3> {
    let origin = Vec3::new(point.x, point.y + rise, point.z);
    let depth = if floating {
        floating_floor_hit(world, &origin).map(|(_, depth)| depth)
    } else {
        world.static_floor_depth(&origin)
    }?;
    (depth <= rise + drop).then(|| Vec3::new(point.x, origin.y - depth, point.z))
}

fn floating_floor_contact(
    world: &CollisionWorldComponent,
    origin: &Vec3,
) -> Option<(ComRc<IEntity>, radiance::utils::ray_casting::RayHit)> {
    world.dynamic_floor_contact_filtered(origin, |entity| {
        entity.visible()
            && object_component(entity)
                .is_some_and(|component| component.inner::<Pal4ObjectComponent>().platform.get())
    })
}

impl PlatformRide {
    pub(super) fn platform(&self) -> &ComRc<IEntity> {
        &self.platform
    }

    pub(super) fn belongs_to(&self, leader: usize) -> bool {
        self.leader == leader && self.platform.enabled() && self.platform.visible()
    }
}

pub(super) fn yaw(entity: &ComRc<IEntity>) -> f32 {
    if let Some(component) = object_component(entity) {
        if let Some(motion) = component.inner::<Pal4ObjectComponent>().motion.as_ref() {
            if let Some(angle) = motion.borrow().platform_yaw(entity) {
                return angle;
            }
        }
    }
    let transform = entity.transform();
    let transform = transform.borrow();
    transform.matrix()[0][2].atan2(transform.matrix()[2][2])
}

impl Pal4Scene {
    pub(crate) fn clear_platform_rider_for(&self, entity: &ComRc<IEntity>) {
        let mut ride = self.platform_rider.borrow_mut();
        if ride
            .as_ref()
            .is_some_and(|ride| ride.platform.ptr_value() == entity.ptr_value())
        {
            ride.take();
        }
    }
    pub(crate) fn prepare_platform_rider(&self, leader: usize) {
        let previous = self.platform_rider.borrow_mut().take();
        if self.game_context.as_ref().is_some_and(|game| {
            game.inner::<super::game_context::Pal4GameContext>()
                .leap_in_flight(leader)
        }) {
            return;
        }
        let Some(player) = self.try_get_player(leader) else {
            return;
        };
        let point = player.transform().borrow().position();
        let previous_platform = previous
            .as_ref()
            .map(|ride| (ride.platform.ptr_value(), ride.leader));
        let world = self.scene.collision_world();
        let world = world.inner::<CollisionWorldComponent>();
        let retain_stationary = || {
            // Native selection leaves ownership intact on a missed/rejected query.
            // A moved/teleported actor must establish fresh mesh contact.
            if let Some(mut ride) = previous {
                if ride.leader == leader
                    && [point.x, point.y, point.z]
                        == [
                            ride.rider_position.x,
                            ride.rider_position.y,
                            ride.rider_position.z,
                        ]
                    && ride.platform.enabled()
                    && ride.platform.visible()
                {
                    ride.position = ride.platform.transform().borrow().position();
                    ride.yaw = yaw(&ride.platform);
                    *self.platform_rider.borrow_mut() = Some(ride);
                }
            }
        };
        let Some(support) = ground_hit(world, point, BOARD_HEIGHT, BOARD_HEIGHT) else {
            retain_stationary();
            return;
        };
        let Some(platform) = support.platform else {
            if ground_handoff_exceeds_limit(point.y, support.height) {
                retain_stationary();
            }
            return;
        };
        let position = platform.transform().borrow().position();
        let yaw = yaw(&platform);
        if previous_platform != Some((platform.ptr_value(), leader)) {
            if let Some(component) = object_component(&platform) {
                if let Some(program) = component
                    .inner::<Pal4ObjectComponent>()
                    .platform_script
                    .as_ref()
                {
                    program.borrow_mut().board();
                }
            }
        }
        *self.platform_rider.borrow_mut() = Some(PlatformRide {
            platform,
            leader,
            position,
            yaw,
            rider_position: point,
        });
    }
}

impl Pal4Scene {
    pub(super) fn snapshot_platform_rider_pose(&self, platform: &ComRc<IEntity>) -> bool {
        let mut ride = self.platform_rider.borrow_mut();
        let Some(ride) = ride
            .as_mut()
            .filter(|ride| ride.platform.ptr_value() == platform.ptr_value())
        else {
            return false;
        };
        ride.position = platform.transform().borrow().position();
        ride.yaw = yaw(platform);
        true
    }

    pub(crate) fn carry_platform_rider(&self) {
        let mut ride = self.platform_rider.borrow_mut();
        let Some(ride) = ride.as_mut() else { return };
        if !ride.platform.enabled() || !ride.platform.visible() {
            return;
        }
        let position = ride.platform.transform().borrow().position();
        let delta = Vec3::sub(&position, &ride.position);
        // Native floating update transports yaw only when translation also changed.
        if delta.x == 0. && delta.y == 0. && delta.z == 0. {
            return;
        }
        let angle = yaw(&ride.platform) - ride.yaw;
        let player = self.get_player(ride.leader).transform();
        let mut player = player.borrow_mut();
        let moved = Vec3::add(&player.position(), &delta);
        let offset = Vec3::sub(&moved, &position);
        let (sin, cos) = angle.sin_cos();
        let moved = Vec3::new(
            position.x + cos * offset.x + sin * offset.z,
            moved.y,
            position.z - sin * offset.x + cos * offset.z,
        );
        let frame = player.matrix();
        let rider_angle = if frame[0][1] == 0.
            && frame[1][0] == 0.
            && frame[1][1] > 0.
            && frame[1][2] == 0.
            && frame[2][1] == 0.
        {
            let heading = frame[0][2].atan2(frame[2][2]);
            // A zero axis leaves the old heading in the native additive setter's input.
            if heading != 0.
                && (f64::from(heading) + f64::from(angle)) % f64::from(std::f32::consts::TAU) == 0.
            {
                heading
            } else {
                angle
            }
        } else {
            angle
        };
        player
            .rotate_axis_angle(&Vec3::UP, rider_angle)
            .set_position(&moved);
        ride.rider_position = moved;
        if let Some(game) = &self.game_context {
            game.inner::<super::game_context::Pal4GameContext>()
                .record_mechanism_minimap_position(moved);
        }
    }
}

#[cfg(test)]
#[path = "platforms_tests.rs"]
pub(super) mod tests;
use std::{cell::RefCell, rc::Rc};
