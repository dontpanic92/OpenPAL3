use crosscom::ComRc;
use uuid::Uuid;

use super::{
    Camera,
    entity::IEntityExt,
    mutation::{ComponentBag, MutationQueue},
};
use crate::{
    comdef::{IComponent, IComponentContainerImpl, IEntity, IScene, ISceneImpl},
    math::Transform,
    scene::SceneLight,
};
use std::{
    any::{Any, TypeId},
    cell::{Cell, Ref, RefCell, RefMut},
    rc::Rc,
    time::Duration,
};

#[derive(Clone, Copy)]
pub struct SceneCaptureClock {
    pub step: Option<f32>,
    pub elapsed: Duration,
}

#[cfg(vulkan)]
thread_local! {
    // Roots and subtrees can be shared; a scene cannot infer all owners of an edited entity.
    static RENDER_ROSTER_EPOCH: Cell<u64> = const { Cell::new(0) };
}

#[cfg(vulkan)]
pub(crate) fn invalidate_render_roster() {
    RENDER_ROSTER_EPOCH.with(|epoch| epoch.set(epoch.get().wrapping_add(1)));
}

#[cfg(vulkan)]
#[derive(Default)]
pub(crate) struct VisibleRenderRoster {
    pub(crate) entries: Vec<(usize, ComRc<IEntity>)>,
    pub(crate) visible_count: usize,
}

enum ScenePendingChange {
    AddEntity(ComRc<IEntity>),
    RemoveEntity(ComRc<IEntity>),
    UnlinkRoot(ComRc<IEntity>),
    RemoveEntitiesByName(String),
    AddComponent(Uuid, ComRc<IComponent>),
    RemoveComponent(Uuid),
}

type DrawOwners = Vec<(ComRc<IEntity>, usize)>;

pub struct MainDrawCapture {
    pub entity: ComRc<IEntity>,
    pub object_index: usize,
    pub world_bounds: Option<([f32; 3], [f32; 3])>,
    pub camera_distance_sq: f32,
    pub index_count: u32,
    pub material: crate::rendering::MaterialKey,
}

pub struct MirrorSkinDrawCapture {
    pub entity: ComRc<IEntity>,
    pub object_index: usize,
    pub world_bounds: Option<([f32; 3], [f32; 3])>,
    pub mirror_only: bool,
}

pub struct PlanarDrawCapture {
    pub entity: ComRc<IEntity>,
    pub object_index: usize,
    pub list: &'static str,
    pub index_count: u32,
    pub material_blend: crate::rendering::BlendMode,
    pub material_depth: crate::rendering::DepthMode,
    pub split_tail: bool,
}

#[derive(Default)]
pub struct MainDrawOwners {
    pub opaque: Vec<MainDrawCapture>,
    pub cutout: Vec<MainDrawCapture>,
    pub transparent: Vec<MainDrawCapture>,
}

pub struct CoreScene {
    active: Cell<bool>,
    time_scale: Cell<f32>,
    capture_clock: Cell<Option<SceneCaptureClock>>,
    capture_producer_index: Cell<Option<bool>>,
    capture_main_draws: RefCell<MainDrawOwners>,
    capture_mirror_skin_draws: RefCell<Vec<Option<MirrorSkinDrawCapture>>>,
    capture_planar_draws: RefCell<Vec<Option<PlanarDrawCapture>>>,
    capture_other_mirror_draws: RefCell<DrawOwners>,
    capture_shadow_draws: RefCell<DrawOwners>,
    visible: Cell<bool>,
    entities: RefCell<Vec<ComRc<IEntity>>>,
    #[cfg(vulkan)]
    render_roster: RefCell<Option<(u64, Rc<VisibleRenderRoster>)>>,
    camera: RefCell<Camera>,
    camera_distance_opt_enabled: Cell<bool>,
    user_data: RefCell<Option<Vec<(TypeId, Rc<dyn Any>)>>>,
    lighting: RefCell<crate::scene::SceneLighting>,
    water_time: Cell<Option<f32>>,
    anchored_light: RefCell<Option<(SceneLight, Option<ComRc<IEntity>>)>>,
    preparer: RefCell<Rc<dyn crate::rendering::ScenePreparer>>,
    components: ComponentBag,
    loaded: Cell<bool>,
    mutations: MutationQueue<ScenePendingChange>,
}

ComObject_Scene!(super::CoreScene);

impl CoreScene {
    pub fn new() -> Self {
        Self {
            active: Cell::new(true),
            time_scale: Cell::new(1.0),
            capture_clock: Cell::new(None),
            capture_producer_index: Cell::new(None),
            capture_main_draws: RefCell::new(MainDrawOwners::default()),
            capture_mirror_skin_draws: RefCell::new(Vec::new()),
            capture_planar_draws: RefCell::new(Vec::new()),
            capture_other_mirror_draws: RefCell::new(Vec::new()),
            capture_shadow_draws: RefCell::new(Vec::new()),
            visible: Cell::new(true),
            entities: RefCell::new(vec![]),
            #[cfg(vulkan)]
            render_roster: RefCell::new(None),
            camera: RefCell::new(Camera::new()),
            camera_distance_opt_enabled: Cell::new(true),
            user_data: RefCell::new(None),
            lighting: RefCell::new(crate::scene::SceneLighting::default()),
            water_time: Cell::new(None),
            anchored_light: RefCell::new(None),
            preparer: RefCell::new(Rc::new(crate::rendering::DefaultScenePreparer)),
            components: ComponentBag::new(),
            loaded: Cell::new(false),
            mutations: MutationQueue::new(),
        }
    }

    pub fn create() -> ComRc<IScene> {
        ComRc::from_object(Self::new())
    }

    pub fn water_time(&self) -> Option<f32> {
        self.water_time.get()
    }

    pub fn set_water_time(&self, seconds: f32) {
        self.water_time.set(Some(seconds));
    }

    /// Override simulation and presentation timing for an externally stepped capture.
    /// A clock with no step still publishes explicitly edited world transforms.
    pub fn set_capture_clock(&self, clock: Option<SceneCaptureClock>) {
        let was_capturing = self.capture_clock.replace(clock).is_some();
        if clock.is_none() {
            self.capture_producer_index.set(None);
            if was_capturing {
                let mut main = self.capture_main_draws.borrow_mut();
                main.opaque.clear();
                main.cutout.clear();
                main.transparent.clear();
                self.capture_mirror_skin_draws.borrow_mut().clear();
                self.capture_planar_draws.borrow_mut().clear();
                self.capture_other_mirror_draws.borrow_mut().clear();
                self.capture_shadow_draws.borrow_mut().clear();
            }
        }
    }

    pub fn set_capture_producer_index(&self, enabled: bool) {
        self.capture_producer_index.set(Some(enabled));
    }

    #[cfg(vulkan)]
    pub(crate) fn capture_producer_index(&self) -> Option<bool> {
        self.capture_producer_index.get()
    }

    pub fn capture_elapsed(&self) -> Option<Duration> {
        self.capture_clock.get().map(|clock| clock.elapsed)
    }

    /// Ordered main buckets from the last paused Vulkan view.
    pub fn capture_main_draws(&self) -> Ref<'_, MainDrawOwners> {
        self.capture_main_draws.borrow()
    }

    #[cfg(vulkan)]
    pub(crate) fn set_capture_main_draws(
        &self,
        opaque: impl Iterator<Item = MainDrawCapture>,
        cutout: impl Iterator<Item = MainDrawCapture>,
        transparent: impl Iterator<Item = MainDrawCapture>,
    ) {
        let mut captured = self.capture_main_draws.borrow_mut();
        captured.opaque.clear();
        captured.opaque.extend(opaque);
        captured.cutout.clear();
        captured.cutout.extend(cutout);
        captured.transparent.clear();
        captured.transparent.extend(transparent);
    }

    /// Ordered deferred mirror skin bucket. `None` preserves an unattributed row's index.
    pub fn capture_mirror_skin_draws(&self) -> Ref<'_, [Option<MirrorSkinDrawCapture>]> {
        Ref::map(self.capture_mirror_skin_draws.borrow(), Vec::as_slice)
    }

    #[cfg(vulkan)]
    pub(crate) fn set_capture_secondary_draws(
        &self,
        mirror_skin: impl Iterator<Item = Option<MirrorSkinDrawCapture>>,
        other_mirror: impl Iterator<Item = (ComRc<IEntity>, usize)>,
        shadow: impl Iterator<Item = (ComRc<IEntity>, usize)>,
    ) {
        let mut captured_skin = self.capture_mirror_skin_draws.borrow_mut();
        captured_skin.clear();
        captured_skin.extend(mirror_skin);
        let mut captured_mirror = self.capture_other_mirror_draws.borrow_mut();
        captured_mirror.clear();
        captured_mirror.extend(other_mirror);
        let mut captured_shadow = self.capture_shadow_draws.borrow_mut();
        captured_shadow.clear();
        captured_shadow.extend(shadow);
    }

    pub fn capture_other_mirror_draws(&self) -> Ref<'_, [(ComRc<IEntity>, usize)]> {
        Ref::map(self.capture_other_mirror_draws.borrow(), Vec::as_slice)
    }

    pub fn capture_planar_draws(&self) -> Ref<'_, [Option<PlanarDrawCapture>]> {
        Ref::map(self.capture_planar_draws.borrow(), Vec::as_slice)
    }

    #[cfg(vulkan)]
    pub(crate) fn set_capture_planar_draws(
        &self,
        draws: impl Iterator<Item = Option<PlanarDrawCapture>>,
    ) {
        let mut captured = self.capture_planar_draws.borrow_mut();
        captured.clear();
        captured.extend(draws);
    }

    pub fn capture_shadow_draws(&self) -> Ref<'_, [(ComRc<IEntity>, usize)]> {
        Ref::map(self.capture_shadow_draws.borrow(), Vec::as_slice)
    }

    /// Returns the scene-owned [`crate::rendering::ScenePreparer`] invoked for
    /// each requested view (main, offscreen preview, capture, shadow, reflection).
    pub fn scene_preparer(&self) -> Rc<dyn crate::rendering::ScenePreparer> {
        self.preparer.borrow().clone()
    }

    /// Installs a custom [`crate::rendering::ScenePreparer`] for this scene.
    /// The preparer's lifetime is tied to the scene; it receives read-only view
    /// inputs and should not retain `ComRc<IScene>`.
    pub fn set_scene_preparer(&self, preparer: Rc<dyn crate::rendering::ScenePreparer>) {
        self.preparer.replace(preparer);
    }

    /// Attach or remove typed game/extension data owned alongside this scene.
    pub fn set_user_data<T: 'static>(&self, data: Option<Rc<T>>) {
        let mut user_data = self.user_data.borrow_mut();
        let tid = TypeId::of::<T>();
        match data {
            Some(value) => {
                let list = user_data.get_or_insert_with(Vec::new);
                if let Some((_, slot)) = list.iter_mut().find(|(id, _)| *id == tid) {
                    *slot = value;
                } else {
                    list.push((tid, value));
                }
            }
            None => {
                if let Some(list) = user_data.as_mut() {
                    list.retain(|(id, _)| *id != tid);
                    if list.is_empty() {
                        *user_data = None;
                    }
                }
            }
        }
    }

    /// Retrieve typed game/extension data previously attached via [`Self::set_user_data`].
    pub fn user_data<T: 'static>(&self) -> Option<Rc<T>> {
        let tid = TypeId::of::<T>();
        let user_data = self.user_data.borrow();
        let (_, slot) = user_data.as_ref()?.iter().find(|(id, _)| *id == tid)?;
        Rc::downcast::<T>(slot.clone()).ok()
    }

    /// Pause/resume per-frame entity updates for this scene. While
    /// inactive, `update` is a no-op so entity animations, world
    /// transforms and component updates all freeze in place (the scene
    /// still renders in its current pose). Settable through `&self` so it
    /// can be toggled via a shared `inner::<CoreScene>()` handle.
    pub fn set_active(&self, active: bool) {
        self.active.set(active);
    }

    /// Whether per-frame updates are currently running (see
    /// [`set_active`](Self::set_active)).
    pub fn is_active(&self) -> bool {
        self.active.get()
    }

    pub fn set_time_scale(&self, scale: f32) {
        self.time_scale.set(if scale.is_finite() {
            scale.max(0.0)
        } else {
            1.0
        });
    }

    pub fn time_scale(&self) -> f32 {
        self.time_scale.get()
    }

    /// Control main scene submission without pausing scene or camera updates.
    pub fn set_visible(&self, visible: bool) {
        self.visible.set(visible);
    }

    fn collect_entities(entity: ComRc<IEntity>, entities: &mut Vec<ComRc<IEntity>>) {
        entities.push(entity.clone());
        for e in entity.children() {
            Self::collect_entities(e, entities);
        }
    }

    fn remove_entities_immediate(
        &self,
        matches: impl Fn(&ComRc<IEntity>) -> bool,
    ) -> Vec<ComRc<IEntity>> {
        let mut entities = vec![];
        let mut i = 0;
        while i < self.entities.borrow().len() {
            let e = self.entities.borrow()[i].clone();
            if matches(&e) {
                entities.push(e.clone());
                self.entities.borrow_mut().remove(i);
            } else {
                i += 1;
            }
        }

        #[cfg(vulkan)]
        if !entities.is_empty() {
            invalidate_render_roster();
        }
        if self.loaded.get() {
            for e in &entities {
                e.unload();
            }
        }

        entities
    }

    fn apply_or_queue_add_entity(&self, entity: ComRc<IEntity>) {
        if self.mutations.is_iterating() {
            self.mutations
                .enqueue(ScenePendingChange::AddEntity(entity));
        } else {
            entity
                .inner::<super::CoreEntity>()
                .invalidate_world_transform();
            if self.loaded.get() {
                entity.load();
            }
            self.entities.borrow_mut().push(entity);
            #[cfg(vulkan)]
            invalidate_render_roster();
        }
    }

    fn apply_or_queue_remove_entities_by_name(&self, name: &str) -> Vec<ComRc<IEntity>> {
        if self.mutations.is_iterating() {
            let entities: Vec<_> = self
                .entities
                .borrow()
                .iter()
                .filter(|entity| entity.name() == name)
                .cloned()
                .collect();
            if entities.is_empty() {
                return entities;
            }

            // Defer both the structural removal and entity.unload(). Unlike
            // component removal, unloading immediately would tear down the
            // entity's components before its already-snapshotted update work
            // finishes later in the current tick.
            self.mutations
                .enqueue(ScenePendingChange::RemoveEntitiesByName(name.to_string()));
            entities
        } else {
            self.remove_entities_immediate(|entity| entity.name() == name)
        }
    }

    fn apply_or_queue_add_component(&self, uuid: Uuid, component: ComRc<IComponent>) {
        let fire_now = self.loaded.get();
        if fire_now {
            component.on_loading();
        }
        if self.mutations.is_iterating() {
            self.mutations
                .enqueue(ScenePendingChange::AddComponent(uuid, component));
        } else {
            self.components.insert(uuid, component, fire_now);
        }
    }

    fn apply_or_queue_remove_component(&self, uuid: Uuid) -> Option<ComRc<IComponent>> {
        if self.mutations.is_iterating() {
            let (component, was_loaded) = self.components.mark_pending_removal(uuid)?;
            if was_loaded {
                component.on_unloading();
            }
            self.mutations
                .enqueue(ScenePendingChange::RemoveComponent(uuid));
            Some(component)
        } else {
            let entry = self.components.shift_remove(uuid)?;
            if entry.loaded {
                entry.component.on_unloading();
            }
            Some(entry.component)
        }
    }

    fn drain_pending(&self) {
        self.mutations.drain(|change| match change {
            ScenePendingChange::AddEntity(entity) => self.apply_or_queue_add_entity(entity),
            ScenePendingChange::RemoveEntity(entity) => {
                self.remove_entities_immediate(|root| root.ptr_value() == entity.ptr_value());
            }
            ScenePendingChange::UnlinkRoot(entity) => self.unlink_root_immediate(&entity),
            ScenePendingChange::RemoveEntitiesByName(name) => {
                self.remove_entities_immediate(|entity| entity.name() == name);
            }
            ScenePendingChange::AddComponent(uuid, component) => {
                self.apply_or_queue_add_component(uuid, component);
            }
            ScenePendingChange::RemoveComponent(uuid) => {
                self.components.shift_remove(uuid);
            }
        });
    }

    // ---- inherent counterparts of formerly-IDL accessors ----

    pub fn remove_entity(&self, entity: &ComRc<IEntity>) {
        if self.mutations.is_iterating() {
            self.mutations
                .enqueue(ScenePendingChange::RemoveEntity(entity.clone()));
        } else {
            self.remove_entities_immediate(|root| root.ptr_value() == entity.ptr_value());
        }
    }

    /// Unlink a root for reparenting within this scene without unloading its resources.
    pub fn unlink_root(&self, entity: &ComRc<IEntity>) {
        if self.mutations.is_iterating() {
            self.mutations
                .enqueue(ScenePendingChange::UnlinkRoot(entity.clone()));
        } else {
            self.unlink_root_immediate(entity);
        }
    }

    fn unlink_root_immediate(&self, entity: &ComRc<IEntity>) {
        self.entities
            .borrow_mut()
            .retain(|root| root.ptr_value() != entity.ptr_value());
    }

    pub fn remove_entities_by_name(&self, name: &str) -> Vec<ComRc<IEntity>> {
        self.apply_or_queue_remove_entities_by_name(name)
    }

    pub fn root_entities(&self) -> Vec<ComRc<IEntity>> {
        self.entities.borrow().clone()
    }

    pub fn entities(&self) -> Vec<ComRc<IEntity>> {
        let mut entities = vec![];
        for e in self.entities.borrow().clone() {
            Self::collect_entities(e, &mut entities);
        }
        entities
    }

    pub fn visible_entities(&self) -> Vec<ComRc<IEntity>> {
        let roots = self.entities.borrow();
        let mut entities = Vec::with_capacity(roots.len());
        for e in roots.iter() {
            super::CoreEntity::collect_visible_subtree(e, &mut entities);
        }
        entities
    }

    #[cfg(vulkan)]
    pub(crate) fn visible_render_roster(&self) -> Rc<VisibleRenderRoster> {
        let epoch = RENDER_ROSTER_EPOCH.with(Cell::get);
        let mut cache = self.render_roster.borrow_mut();
        if let Some((previous, roster)) = cache.as_ref()
            && *previous == epoch
        {
            return roster.clone();
        }
        let mut roster = VisibleRenderRoster::default();
        for root in self.entities.borrow().iter() {
            super::CoreEntity::collect_render_subtree(root, &mut roster);
        }
        let roster = Rc::new(roster);
        *cache = Some((epoch, roster.clone()));
        crate::perf::count("scene.render_roster_rebuilds", 1);
        roster
    }

    pub fn find_entities_by_tag(&self, tag: &str) -> Vec<ComRc<IEntity>> {
        self.entities()
            .into_iter()
            .filter(|e| e.has_tag(tag))
            .collect()
    }

    pub fn find_entity_by_tag(&self, tag: &str) -> Option<ComRc<IEntity>> {
        self.entities().into_iter().find(|e| e.has_tag(tag))
    }

    pub fn find_entity_by_tag_and_name(&self, tag: &str, name: &str) -> Option<ComRc<IEntity>> {
        self.entities()
            .into_iter()
            .find(|e| e.has_tag(tag) && e.name() == name)
    }

    pub fn camera(&self) -> Ref<'_, Camera> {
        self.camera.borrow()
    }

    pub fn camera_mut(&self) -> RefMut<'_, Camera> {
        self.camera.borrow_mut()
    }

    pub fn lighting(&self) -> Ref<'_, crate::scene::SceneLighting> {
        self.lighting.borrow()
    }

    pub fn set_lighting(&self, lighting: crate::scene::SceneLighting) {
        *self.lighting.borrow_mut() = lighting;
    }

    pub fn set_anchored_light(&self, light: Option<(SceneLight, Option<ComRc<IEntity>>)>) {
        *self.anchored_light.borrow_mut() = light;
    }

    pub(crate) fn anchored_light(&self) -> Option<SceneLight> {
        let binding = self.anchored_light.borrow();
        let (light, anchor) = binding.as_ref()?;
        let mut light = *light;
        // Resolve after the scene has evaluated animation and world transforms.
        if let Some(anchor) = anchor {
            use crate::components::mesh::armature::{PoseSocketRead, record_pose_socket_read};
            record_pose_socket_read(anchor, PoseSocketRead::LightAnchor);
            light.position = anchor.world_transform().position();
        }
        Some(light)
    }
}

/// Extension trait exposing `CoreScene`'s formerly-IDL accessors on a
/// `ComRc<IScene>` handle.
pub trait ISceneExt {
    fn remove_entity(&self, entity: &ComRc<IEntity>);
    fn remove_entities_by_name(&self, name: &str) -> Vec<ComRc<IEntity>>;
    fn root_entities(&self) -> Vec<ComRc<IEntity>>;
    fn entities(&self) -> Vec<ComRc<IEntity>>;
    fn visible_entities(&self) -> Vec<ComRc<IEntity>>;

    /// Find all entities carrying `tag`, anywhere in the scene tree.
    ///
    /// This is a lazy O(n) walk over the recursively-flattened entity
    /// list (no maintained index), which is fine for the modestly-sized
    /// scenes this engine hosts. Perf-critical callers that query the
    /// same role every frame should cache the returned `ComRc<IEntity>`
    /// (e.g. on a component) rather than re-querying.
    fn find_entities_by_tag(&self, tag: &str) -> Vec<ComRc<IEntity>>;

    /// First entity carrying `tag`, or `None`. Same lazy-walk caveats
    /// as [`find_entities_by_tag`](Self::find_entities_by_tag).
    fn find_entity_by_tag(&self, tag: &str) -> Option<ComRc<IEntity>>;

    /// First entity carrying `tag` whose name equals `name`, or `None`.
    /// Mirrors the by-name lookups games used to do over a parallel
    /// per-role `Vec`.
    fn find_entity_by_tag_and_name(&self, tag: &str, name: &str) -> Option<ComRc<IEntity>>;

    /// Borrow the scene's `Camera`. The returned `Ref` lifetime is
    /// tied to `&self`, so the camera handle cannot outlive the
    /// `ComRc<IScene>` borrow. The camera is engine-internal and is
    /// never handed out as an `Rc<RefCell<…>>`.
    fn camera(&self) -> Ref<'_, Camera>;

    /// Mutable counterpart to [`camera`].
    fn camera_mut(&self) -> RefMut<'_, Camera>;

    /// Whether registered meshes update their camera-distance fade and culling.
    fn camera_distance_opt_enabled(&self) -> bool;

    /// Suspend or resume camera-distance optimization without removing registrations.
    fn set_camera_distance_opt_enabled(&self, enabled: bool);

    /// Get-or-create the scene's [`CollisionWorldComponent`] — the
    /// scene-level aggregator for colliders and trigger volumes. The
    /// component is hosted on the scene itself; the first call attaches
    /// it. Returns the same instance on subsequent calls.
    fn collision_world(&self) -> ComRc<crate::comdef::ICollisionWorldComponent>;

    /// Borrow the scene's lighting environment (ambient + point lights)
    /// consumed by dynamically-lit objects.
    fn lighting(&self) -> Ref<'_, crate::scene::SceneLighting>;

    /// Replace the scene's lighting environment.
    fn set_lighting(&self, lighting: crate::scene::SceneLighting);

    /// Pause/resume per-frame entity updates for this scene (freezes
    /// animations, world transforms and component updates while the
    /// scene keeps rendering in place). Used e.g. to halt the game world
    /// while a full-screen menu is open.
    fn set_active(&self, active: bool);

    /// Whether per-frame entity updates are currently running.
    fn is_active(&self) -> bool;
}

impl ISceneExt for ComRc<IScene> {
    fn remove_entity(&self, entity: &ComRc<IEntity>) {
        self.inner::<CoreScene>().remove_entity(entity);
    }
    fn remove_entities_by_name(&self, name: &str) -> Vec<ComRc<IEntity>> {
        self.inner::<CoreScene>().remove_entities_by_name(name)
    }
    fn root_entities(&self) -> Vec<ComRc<IEntity>> {
        self.inner::<CoreScene>().root_entities()
    }
    fn entities(&self) -> Vec<ComRc<IEntity>> {
        self.inner::<CoreScene>().entities()
    }
    fn visible_entities(&self) -> Vec<ComRc<IEntity>> {
        self.inner::<CoreScene>().visible_entities()
    }
    fn find_entities_by_tag(&self, tag: &str) -> Vec<ComRc<IEntity>> {
        self.inner::<CoreScene>().find_entities_by_tag(tag)
    }
    fn find_entity_by_tag(&self, tag: &str) -> Option<ComRc<IEntity>> {
        self.inner::<CoreScene>().find_entity_by_tag(tag)
    }
    fn find_entity_by_tag_and_name(&self, tag: &str, name: &str) -> Option<ComRc<IEntity>> {
        self.inner::<CoreScene>()
            .find_entity_by_tag_and_name(tag, name)
    }
    fn camera(&self) -> Ref<'_, Camera> {
        self.inner::<CoreScene>().camera()
    }
    fn camera_mut(&self) -> RefMut<'_, Camera> {
        self.inner::<CoreScene>().camera_mut()
    }
    fn camera_distance_opt_enabled(&self) -> bool {
        self.inner::<CoreScene>().camera_distance_opt_enabled.get()
    }
    fn set_camera_distance_opt_enabled(&self, enabled: bool) {
        self.inner::<CoreScene>()
            .camera_distance_opt_enabled
            .set(enabled);
    }
    fn collision_world(&self) -> ComRc<crate::comdef::ICollisionWorldComponent> {
        use crate::comdef::ICollisionWorldComponent;
        if let Some(existing) = self.get_component(ICollisionWorldComponent::uuid()) {
            return existing
                .query_interface::<ICollisionWorldComponent>()
                .unwrap();
        }
        let world = crate::components::collision::CollisionWorldComponent::create();
        self.add_component(
            ICollisionWorldComponent::uuid(),
            world.query_interface::<IComponent>().unwrap(),
        );
        world
    }
    fn lighting(&self) -> Ref<'_, crate::scene::SceneLighting> {
        self.inner::<CoreScene>().lighting()
    }
    fn set_lighting(&self, lighting: crate::scene::SceneLighting) {
        self.inner::<CoreScene>().set_lighting(lighting)
    }
    fn set_active(&self, active: bool) {
        self.inner::<CoreScene>().set_active(active)
    }
    fn is_active(&self) -> bool {
        self.inner::<CoreScene>().is_active()
    }
}

impl ISceneImpl for CoreScene {
    fn load(&self) {
        if self.loaded.get() {
            return;
        }
        self.loaded.set(true);
        self.components.load_all();
        for entity in self.entities.borrow().clone() {
            entity.load();
        }
    }

    fn update(&self, delta_sec: f32) {
        if !self.active.get() {
            return;
        }
        let step = self
            .capture_clock
            .get()
            .map_or(Some(delta_sec), |mut clock| {
                let step = clock.step.take();
                self.capture_clock.set(Some(clock));
                step
            });
        let step = step.map(|dt| dt * self.time_scale.get());
        let guard = self.mutations.iter_guard();
        let entities_len = self.entities.borrow().len();
        crate::perf::gauge("scene.root_entities", entities_len as u64);
        if let Some(delta_sec) = step {
            crate::perf::time("scene.entity_update_total_ns", || {
                for i in 0..entities_len {
                    let entity = self.entities.borrow()[i].clone();
                    entity.inner::<super::CoreEntity>().update_fast(delta_sec);
                }
            });
        }
        crate::perf::time("scene.entity_world_transform_total_ns", || {
            let identity = Transform::new();
            let entities = self.entities.borrow();
            for i in 0..entities_len {
                entities[i]
                    .inner::<super::CoreEntity>()
                    .update_world_transform_root(&identity);
            }
        });
        if let Some(delta_sec) = step {
            self.components
                .dispatch_each(|_, component| component.on_updating(delta_sec));
        }
        drop(guard);
        if !self.mutations.is_iterating() {
            self.drain_pending();
        }
    }

    fn visible(&self) -> bool {
        self.visible.get()
    }

    fn unload(&self) {
        if !self.loaded.get() {
            return;
        }
        self.loaded.set(false);
        for e in self.entities.borrow().clone() {
            e.unload();
        }
        self.entities.borrow_mut().clear();
        #[cfg(vulkan)]
        {
            self.render_roster.borrow_mut().take();
            invalidate_render_roster();
        }
        let unloading = self.components.drain_loaded_for_unload();
        for c in unloading {
            c.on_unloading();
        }
    }

    fn add_entity(&self, entity: ComRc<IEntity>) {
        self.apply_or_queue_add_entity(entity);
    }
}

impl IComponentContainerImpl for CoreScene {
    fn add_component(&self, uuid: uuid::Uuid, component: crosscom::ComRc<IComponent>) {
        self.apply_or_queue_add_component(uuid, component);
    }

    fn get_component(&self, uuid: uuid::Uuid) -> Option<ComRc<IComponent>> {
        self.components.get(uuid)
    }

    fn remove_component(&self, uuid: uuid::Uuid) -> Option<ComRc<IComponent>> {
        self.apply_or_queue_remove_component(uuid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Vec3;
    use crate::scene::entity::CoreEntity;

    #[test]
    fn deferred_identity_removal_keeps_other_roots_with_the_same_name() {
        let scene = CoreScene::create();
        let original = CoreEntity::create("actor".into(), true);
        let replacement = CoreEntity::create("actor".into(), true);
        scene.add_entity(original.clone());
        let core = scene.inner::<CoreScene>();
        {
            let _guard = core.mutations.iter_guard();
            scene.add_entity(replacement.clone());
            scene.remove_entity(&original);
            assert_eq!(scene.root_entities()[0].ptr_value(), original.ptr_value());
        }
        core.drain_pending();
        let roots = scene.root_entities();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].ptr_value(), replacement.ptr_value());
    }

    #[test]
    fn anchored_light_follows_current_world_pose_without_replacing_scene_lighting() {
        use crate::components::mesh::armature::ArmatureComponent;

        let scene = CoreScene::create();
        let root = CoreEntity::create("actor".into(), true);
        let socket = CoreEntity::create("socket".into(), false);
        let bone = CoreEntity::create("light bone".into(), true);
        let armature = ArmatureComponent::new(root.clone(), bone.clone(), vec![bone.clone()]);
        armature.set_frame_mirrors(vec![(bone, socket.clone())]);
        root.attach(socket.clone());
        scene.add_entity(root.clone());
        let core = scene.inner::<CoreScene>();
        let fixed = SceneLight::new(Vec3::new(0.0, 0.0, 1.0), [1.0; 3]);
        scene.set_lighting(crate::scene::SceneLighting::new([0.3; 3], vec![fixed]));
        core.set_anchored_light(Some((fixed, Some(socket.clone()))));

        root.set_position(10.0, 0.0, 0.0);
        socket.set_position(0.0, 5.0, 0.0);
        scene.update(0.0);
        let p = core.anchored_light().unwrap().position;
        assert_eq!([p.x, p.y, p.z], [10.0, 5.0, 0.0]);

        core.set_anchored_light(Some((fixed, Some(root))));
        assert_eq!(core.anchored_light().unwrap().position.y, 0.0);
        core.set_anchored_light(None);
        assert!(core.anchored_light().is_none());
        assert_eq!(scene.lighting().lights.len(), 1);
        assert_eq!(
            armature
                .pose_work()
                .map(|work| (work.projectile_socket_reads, work.light_anchor_reads)),
            std::env::var_os("RADIANCE_POSE_WORK_CENSUS")
                .is_some_and(|v| v == "1")
                .then_some((0, 1))
        );
        assert_eq!(scene.lighting().ambient, [0.3; 3]);
    }

    #[test]
    fn tag_queries_walk_nested_entities() {
        let scene = CoreScene::create();

        let parent = CoreEntity::create("parent".to_string(), true);
        parent.add_tag("role_a");

        // A nested child carrying a different tag must still be found by
        // the recursive tag walk.
        let child = CoreEntity::create("child".to_string(), true);
        child.add_tag("role_b");
        child.add_tag("shared");
        parent.attach(child);

        let sibling = CoreEntity::create("sibling".to_string(), true);
        sibling.add_tag("shared");

        scene.add_entity(parent);
        scene.add_entity(sibling);

        assert_eq!(scene.find_entities_by_tag("role_a").len(), 1);
        assert_eq!(scene.find_entities_by_tag("shared").len(), 2);
        assert!(scene.find_entity_by_tag("role_b").is_some());
        assert!(scene.find_entity_by_tag("missing").is_none());

        let by_name = scene
            .find_entity_by_tag_and_name("shared", "child")
            .expect("nested tagged entity should be found by tag + name");
        assert_eq!(by_name.name(), "child");
        assert!(
            scene
                .find_entity_by_tag_and_name("role_a", "child")
                .is_none(),
            "tag must also match, not just name"
        );
    }

    #[test]
    fn world_transform_tracks_local_and_parent_mutations_and_reparenting() {
        let scene = CoreScene::create();
        let parent_a = CoreEntity::create("parent_a".to_string(), true);
        let parent_b = CoreEntity::create("parent_b".to_string(), true);
        let child = CoreEntity::create("child".to_string(), true);

        parent_a.set_position(10.0, 0.0, 0.0);
        parent_b.set_position(100.0, 0.0, 0.0);
        child.set_position(1.0, 2.0, 3.0);
        parent_a.attach(child.clone());

        scene.add_entity(parent_a.clone());
        scene.add_entity(parent_b.clone());

        scene.update(0.016);
        let p = child.world_transform().position();
        assert_eq!((p.x, p.y, p.z), (11.0, 2.0, 3.0));

        // Second frame with no mutations preserves the cached world transform.
        scene.update(0.016);
        let p = child.world_transform().position();
        assert_eq!((p.x, p.y, p.z), (11.0, 2.0, 3.0));

        // Mutating parent propagates to child even when child's local transform
        // did not change.
        parent_a.set_position(20.0, 0.0, 0.0);
        scene.update(0.016);
        let p = child.world_transform().position();
        assert_eq!((p.x, p.y, p.z), (21.0, 2.0, 3.0));

        // Reparenting invalidates child's cached transform under the new parent.
        parent_a.inner::<CoreEntity>().detach_first("child");
        parent_b.attach(child.clone());
        scene.update(0.016);
        let p = child.world_transform().position();
        assert_eq!((p.x, p.y, p.z), (101.0, 2.0, 3.0));
    }
}
