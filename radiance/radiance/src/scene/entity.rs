use crosscom::ComRc;
use uuid::Uuid;

use crate::comdef::{
    IArmatureComponent, IComponent, IComponentContainerImpl, IEntity, IEntityImpl,
};
use crate::components::mesh::armature::ArmatureComponent;
use crate::components::mesh::hanim_bone::CompactBoneTick;
use crate::math::{Mat44, Transform, Vec3};
use crate::rendering::RenderingComponent;
use std::any::{Any, TypeId};
use std::cell::{Cell, Ref, RefCell, RefMut};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use super::mutation::{ComponentBag, MutationQueue};

#[cfg(vulkan)]
type BoundsObservers = Vec<(std::rc::Weak<RefCell<Vec<usize>>>, usize)>;

enum EntityPendingChange {
    AddComponent(Uuid, ComRc<IComponent>),
    RemoveComponent(Uuid),
    AttachChild(ComRc<IEntity>),
    DetachFirstByName(String),
    ReplaceChild(ComRc<IEntity>, ComRc<IEntity>),
}

pub struct CoreEntity {
    transform: Rc<RefCell<Transform>>,
    components: ComponentBag,
    loaded: Cell<bool>,
    mutations: MutationQueue<EntityPendingChange>,
    props: RefCell<CoreEntityProps>,
    compact_bone_plan: RefCell<Weak<Cell<bool>>>,
    #[cfg(vulkan)]
    render_bounds_observers: std::cell::OnceCell<Box<RefCell<BoundsObservers>>>,
}

pub(crate) struct DetachedPoseNode {
    entity: ComRc<IEntity>,
    parent: Option<usize>,
    world: Mat44,
}

impl DetachedPoseNode {
    pub(crate) fn snapshot(&self) -> (Transform, u64) {
        let props = self.entity.inner::<CoreEntity>().props();
        (props.world_transform.clone(), props.last_local_version)
    }

    pub(crate) fn restore(&self, (world, local_version): (Transform, u64)) {
        let mut props = self.entity.inner::<CoreEntity>().props_mut();
        props.world_transform = world;
        props.last_local_version = local_version;
    }

    pub(crate) fn publish(nodes: &mut [Self]) {
        let identity = Mat44::new_identity();
        for i in 0..nodes.len() {
            let parent = nodes[i]
                .parent
                .map_or(identity, |parent| nodes[parent].world);
            let node = &mut nodes[i];
            let core = node.entity.inner::<CoreEntity>();
            let mut props = core.props_mut();
            core.publish_world_matrix(&mut props, &core.transform.borrow(), &parent);
            node.world = *props.world_transform.matrix();
        }
    }
}

pub struct CoreEntityProps {
    name: String,
    tags: HashSet<String>,
    world_transform: Transform,
    world_parent_snapshot: Option<Box<Transform>>,
    world_translation_offset: Option<Vec3>,
    last_local_version: u64,
    children: Vec<ComRc<IEntity>>,
    visible: bool,
    enabled: bool,

    rendering_component: Option<Rc<RenderingComponent>>,
    user_data: Option<Vec<(TypeId, Rc<dyn Any>)>>,
}

ComObject_Entity!(super::CoreEntity);

impl CoreEntity {
    pub fn create(name: String, visible: bool) -> ComRc<IEntity> {
        ComRc::<IEntity>::from_object(Self::new(name, visible))
    }

    pub fn from_object(entity: CoreEntity) -> ComRc<IEntity> {
        ComRc::<IEntity>::from_object(entity)
    }

    pub fn new(name: String, visible: bool) -> Self {
        Self {
            transform: Rc::new(RefCell::new(Transform::new())),
            components: ComponentBag::new(),
            loaded: Cell::new(false),
            mutations: MutationQueue::new(),
            compact_bone_plan: RefCell::new(Weak::new()),
            #[cfg(vulkan)]
            render_bounds_observers: Default::default(),
            props: RefCell::new(CoreEntityProps {
                name,
                tags: HashSet::new(),
                world_transform: Transform::new(),
                world_parent_snapshot: None,
                world_translation_offset: None,
                last_local_version: 0,
                children: vec![],
                visible,
                enabled: true,

                rendering_component: None,
                user_data: None,
            }),
        }
    }

    pub(crate) fn invalidate_world_transform(&self) {
        self.props_mut().last_local_version = 0;
    }

    #[cfg(vulkan)]
    pub(crate) fn watch_render_bounds(&self, changes: &Rc<RefCell<Vec<usize>>>, slot: usize) {
        let mut observers = self
            .render_bounds_observers
            .get_or_init(Default::default)
            .borrow_mut();
        observers.retain(|(observer, _)| observer.strong_count() != 0);
        observers.push((Rc::downgrade(changes), slot));
    }

    /// Notify the render index that presentation state may have changed culling eligibility.
    pub fn invalidate_render_bounds(&self) {
        #[cfg(vulkan)]
        if let Some(observers) = self.render_bounds_observers.get() {
            observers.borrow_mut().retain(|(observer, slot)| {
                if let Some(changes) = observer.upgrade() {
                    changes.borrow_mut().push(*slot);
                    true
                } else {
                    false
                }
            });
        }
    }

    /// Add a world-axis displacement after composing this entity with its parent.
    pub fn set_world_translation_offset(&self, offset: Option<Vec3>) {
        let mut props = self.props_mut();
        props.world_translation_offset = offset;
        props.last_local_version = 0;
    }

    /// Compose with a sampled parent pose while keeping the live hierarchy for
    /// visibility, updates, and ownership.
    pub fn set_world_parent_snapshot(&self, snapshot: Transform) {
        let mut props = self.props_mut();
        match &mut props.world_parent_snapshot {
            Some(parent) => **parent = snapshot,
            None => props.world_parent_snapshot = Some(Box::new(snapshot)),
        }
        props.last_local_version = 0;
    }

    pub fn props(&self) -> Ref<'_, CoreEntityProps> {
        self.props.borrow()
    }

    pub fn props_mut(&self) -> RefMut<'_, CoreEntityProps> {
        self.props.borrow_mut()
    }

    pub fn detach_first(&self, name: &str) -> Option<ComRc<IEntity>> {
        self.apply_or_queue_detach_first_by_name(name)
    }

    pub fn replace_child(&self, old: &ComRc<IEntity>, new: ComRc<IEntity>) {
        if self.mutations.is_iterating() {
            self.mutations
                .enqueue(EntityPendingChange::ReplaceChild(old.clone(), new));
        } else {
            self.replace_child_immediate(old, new);
        }
    }

    fn replace_child_immediate(&self, old: &ComRc<IEntity>, new: ComRc<IEntity>) {
        let index = self
            .props()
            .children
            .iter()
            .position(|child| child.ptr_value() == old.ptr_value());
        let Some(index) = index else {
            log::warn!(
                "Cannot replace missing child {} on {}",
                old.name(),
                self.name()
            );
            return;
        };
        if old.ptr_value() == new.ptr_value() {
            return;
        }
        self.invalidate_compact_bone_plan();
        new.inner::<CoreEntity>().invalidate_world_transform();
        self.props_mut().children[index] = new.clone();
        #[cfg(vulkan)]
        super::invalidate_render_roster();
        if self.loaded.get() {
            old.unload();
            new.load();
        }
    }

    fn detach_first_immediate(&self, name: &str) -> Option<ComRc<IEntity>> {
        let position = {
            let props = self.props();
            props.children.iter().position(|e| e.name() == name)
        };
        position.map(|p| {
            self.invalidate_compact_bone_plan();
            #[cfg(vulkan)]
            super::invalidate_render_roster();
            self.props_mut().children.remove(p)
        })
    }

    fn attach_child_immediate(&self, child: ComRc<IEntity>) {
        self.invalidate_compact_bone_plan();
        child.inner::<CoreEntity>().invalidate_world_transform();
        self.props_mut().children.push(child);
        #[cfg(vulkan)]
        super::invalidate_render_roster();
    }

    fn apply_or_queue_add_component(&self, uuid: Uuid, component: ComRc<IComponent>) {
        self.invalidate_compact_bone_plan();
        #[cfg(vulkan)]
        if uuid == crate::comdef::IBillboardComponent::uuid() {
            self.invalidate_render_bounds();
        }
        if self.mutations.is_iterating() {
            self.mutations
                .enqueue(EntityPendingChange::AddComponent(uuid, component));
        } else {
            self.components.insert(uuid, component, self.loaded.get());
        }
    }

    fn apply_or_queue_remove_component(&self, uuid: Uuid) -> Option<ComRc<IComponent>> {
        self.invalidate_compact_bone_plan();
        if self.mutations.is_iterating() {
            let (component, was_loaded) = self.components.mark_pending_removal(uuid)?;
            if was_loaded {
                component.on_unloading();
            }
            self.mutations
                .enqueue(EntityPendingChange::RemoveComponent(uuid));
            Some(component)
        } else {
            let entry = self.components.shift_remove(uuid)?;
            if entry.loaded {
                entry.component.on_unloading();
            }
            Some(entry.component)
        }
    }

    fn apply_or_queue_attach_child(&self, child: ComRc<IEntity>) {
        if self.mutations.is_iterating() {
            self.mutations
                .enqueue(EntityPendingChange::AttachChild(child));
            return;
        }

        self.attach_child_immediate(child);
    }

    fn apply_or_queue_detach_first_by_name(&self, name: &str) -> Option<ComRc<IEntity>> {
        if self.mutations.is_iterating() {
            let child = {
                let props = self.props();
                props.children.iter().find(|e| e.name() == name).cloned()
            };
            if child.is_some() {
                self.mutations
                    .enqueue(EntityPendingChange::DetachFirstByName(name.to_owned()));
            }
            return child;
        }

        self.detach_first_immediate(name)
    }

    fn drain_pending(&self) {
        self.mutations.drain(|change| match change {
            EntityPendingChange::AddComponent(uuid, component) => {
                self.components.insert(uuid, component, self.loaded.get())
            }
            EntityPendingChange::RemoveComponent(uuid) => {
                self.components.shift_remove(uuid);
            }
            EntityPendingChange::AttachChild(child) => self.attach_child_immediate(child),
            EntityPendingChange::DetachFirstByName(name) => {
                let _ = self.detach_first_immediate(&name);
            }
            EntityPendingChange::ReplaceChild(old, new) => self.replace_child_immediate(&old, new),
        });
    }

    // ---- inherent counterparts of the formerly-IDL accessors ----
    //
    // These methods previously lived on `IEntity` via `[internal(),
    // rust()]` shims. They are now pure-Rust inherent methods on
    // `CoreEntity`; callers holding a `ComRc<IEntity>` reach them via
    // the [`IEntityExt`] extension trait.

    pub fn name(&self) -> String {
        self.props().name.clone()
    }

    pub fn set_name(&self, name: &str) {
        self.props_mut().name = name.to_owned();
    }

    /// Add a role tag to this entity. Tags are an unordered set of
    /// free-form labels used by [`ISceneExt`](super::scene::ISceneExt)
    /// tag queries to find entities by role (e.g. `"npc"`, `"floor"`)
    /// without the game keeping a parallel handle cache. Adding a tag
    /// that is already present is a no-op.
    pub fn add_tag(&self, tag: &str) {
        self.props_mut().tags.insert(tag.to_owned());
    }

    pub fn remove_tag(&self, tag: &str) {
        self.props_mut().tags.remove(tag);
    }

    pub fn has_tag(&self, tag: &str) -> bool {
        self.props().tags.contains(tag)
    }

    pub fn tags(&self) -> Vec<String> {
        self.props().tags.iter().cloned().collect()
    }

    pub fn transform(&self) -> Rc<RefCell<Transform>> {
        self.transform.clone()
    }

    pub(crate) fn local_transform_cell(&self) -> &RefCell<Transform> {
        &self.transform
    }

    pub fn world_transform(&self) -> Transform {
        self.props().world_transform.clone()
    }

    pub(crate) fn world_transform_ref(&self) -> Ref<'_, Transform> {
        Ref::map(self.props(), |props| &props.world_transform)
    }

    /// Attach or remove typed game/extension data owned alongside this entity.
    pub fn set_user_data<T: 'static>(&self, data: Option<Rc<T>>) {
        let mut props = self.props_mut();
        let tid = TypeId::of::<T>();
        match data {
            Some(value) => {
                let list = props.user_data.get_or_insert_with(Vec::new);
                if let Some((_, slot)) = list.iter_mut().find(|(id, _)| *id == tid) {
                    *slot = value;
                } else {
                    list.push((tid, value));
                }
            }
            None => {
                if let Some(list) = props.user_data.as_mut() {
                    list.retain(|(id, _)| *id != tid);
                    if list.is_empty() {
                        props.user_data = None;
                    }
                }
            }
        }
    }

    /// Retrieve typed game/extension data previously attached via [`Self::set_user_data`].
    pub fn user_data<T: 'static>(&self) -> Option<Rc<T>> {
        let tid = TypeId::of::<T>();
        let props = self.props();
        let (_, slot) = props
            .user_data
            .as_ref()?
            .iter()
            .find(|(id, _)| *id == tid)?;
        Rc::downcast::<T>(slot.clone()).ok()
    }

    /// Publishes a loaded scene root's detached pose and socket transforms before
    /// the normal scene update, which will not advance this armature a second time.
    pub fn publish_animation_before_scene(&self, delta_sec: f32) {
        if !self.loaded.get() || !self.props().enabled {
            return;
        }
        let guard = self.mutations.iter_guard();
        let armature = self
            .components
            .get(IArmatureComponent::uuid())
            .and_then(|c| c.query_interface::<IArmatureComponent>());
        let armature = armature.as_ref().map(|a| a.inner::<ArmatureComponent>());
        let advanced = armature
            .filter(|a| !a.is_frame_driven())
            .and_then(|a| a.advance_before_scene_pose(delta_sec));
        self.update_world_transform_root(&Transform::new());
        if let (Some(armature), Some(advance)) = (armature, advanced) {
            armature.dispatch_events(advance);
        }
        drop(guard);
        if !self.mutations.is_iterating() {
            self.drain_pending();
        }
    }

    pub(crate) fn update_fast(&self, delta_sec: f32) {
        self.update_tree::<false>(delta_sec);
    }

    pub(crate) fn update_detached_bones(&self, delta_sec: f32) {
        self.update_tree::<true>(delta_sec);
    }

    pub(crate) fn invalidate_compact_bone_plan(&self) {
        if let Some(valid) = self.compact_bone_plan.take().upgrade() {
            valid.set(false);
        }
    }

    pub(crate) fn plan_detached_bone_ticks(
        root: &ComRc<IEntity>,
        native_bones: &[CompactBoneTick],
        valid: &Rc<Cell<bool>>,
    ) -> Option<(Vec<CompactBoneTick>, Vec<DetachedPoseNode>)> {
        use std::{collections::HashMap, ffi::c_void};

        fn collect(
            entity: &ComRc<IEntity>,
            native: &HashMap<*const c_void, &CompactBoneTick>,
            seen: &mut HashSet<*const c_void>,
            nodes: &mut Vec<DetachedPoseNode>,
            ticks: &mut Vec<CompactBoneTick>,
            parent: Option<usize>,
        ) -> Option<()> {
            let core = entity.inner::<CoreEntity>();
            let props = core.props();
            if !props.enabled
                || core.mutations.is_iterating()
                || core.mutations.has_pending()
                || core
                    .compact_bone_plan
                    .borrow()
                    .upgrade()
                    .is_some_and(|v| v.get())
                || !seen.insert(entity.ptr_value())
            {
                return None;
            }
            let bone = if core.components.has_updatable() {
                let component = core.components.single_hanim_bone()?;
                let bone = *native.get(&component.ptr_value())?;
                if !bone.eligible_for(entity) {
                    return None;
                }
                Some(bone)
            } else {
                None
            };
            let index = nodes.len();
            nodes.push(DetachedPoseNode {
                entity: entity.clone(),
                parent,
                world: Mat44::new_identity(),
            });
            for child in &props.children {
                collect(child, native, seen, nodes, ticks, Some(index))?;
            }
            ticks.extend(bone.cloned());
            Some(())
        }

        let native = native_bones
            .iter()
            .map(|bone| (bone.component().ptr_value(), bone))
            .collect();
        let mut nodes = Vec::new();
        let mut ticks = Vec::new();
        collect(
            root,
            &native,
            &mut HashSet::new(),
            &mut nodes,
            &mut ticks,
            None,
        )?;
        if ticks.is_empty() {
            return None;
        }
        for node in &nodes {
            *node.entity.inner::<Self>().compact_bone_plan.borrow_mut() = Rc::downgrade(valid);
        }
        Some((ticks, nodes))
    }

    fn update_tree<const DETACHED: bool>(&self, delta_sec: f32) {
        let has_updatable = self.components.has_updatable();
        let children_len = {
            let props = self.props();
            if !props.enabled {
                return;
            }
            props.children.len()
        };
        if !has_updatable && children_len == 0 {
            return;
        }

        let guard = self.mutations.iter_guard();
        let bone = if DETACHED && has_updatable {
            self.components.single_hanim_bone()
        } else {
            None
        };
        let armature = if has_updatable && bone.is_none() {
            self.components
                .get(IArmatureComponent::uuid())
                .and_then(|component| component.query_interface::<IArmatureComponent>())
                .filter(|armature| !armature.inner::<ArmatureComponent>().is_frame_driven())
        } else {
            None
        };
        // Skin meshes live on descendants. Publish the detached pose before
        // either they or the mirrored attachment frames consume it.
        let animation_advance = armature.as_ref().and_then(|armature| {
            armature
                .inner::<ArmatureComponent>()
                .advance_scene_pose(delta_sec)
        });
        for i in 0..children_len {
            let child = { self.props().children[i].clone() };
            child
                .inner::<CoreEntity>()
                .update_tree::<DETACHED>(delta_sec);
        }
        if let Some(bone) = bone {
            // Descendant callbacks can mark this component for removal.
            if !self.mutations.has_pending() {
                bone.on_updating(delta_sec);
            } else if let Some(bone) = self.components.single_hanim_bone() {
                bone.on_updating(delta_sec);
            }
        } else if has_updatable {
            self.components.dispatch_each(|id, component| {
                if id == IArmatureComponent::uuid()
                    && let Some(armature) = &armature
                {
                    if let Some(advance) = animation_advance {
                        armature
                            .inner::<ArmatureComponent>()
                            .dispatch_events(advance);
                    }
                } else {
                    component.on_updating(delta_sec);
                }
            });
        }
        drop(guard);
        if !self.mutations.is_iterating() && (!DETACHED || self.mutations.has_pending()) {
            self.drain_pending();
        }
    }

    pub fn update_world_transform(&self, parent_transform: &Transform) {
        self.update_world_transform_inner(parent_transform, true);
    }

    pub(crate) fn update_world_transform_root(&self, identity: &Transform) {
        self.update_world_transform_inner(identity, false);
    }

    fn update_world_transform_inner(&self, parent_transform: &Transform, parent_dirty: bool) {
        let local = self.transform.borrow();
        let local_version = local.version();
        let mut props = self.props_mut();
        let dirty = parent_dirty || props.last_local_version != local_version;
        if dirty {
            self.publish_world_matrix(&mut props, &local, parent_transform.matrix());
        }
        drop(local);

        for e in &props.children {
            e.inner::<CoreEntity>()
                .update_world_transform_inner(&props.world_transform, dirty);
        }
    }

    fn publish_world_matrix(&self, props: &mut CoreEntityProps, local: &Transform, parent: &Mat44) {
        let parent = props
            .world_parent_snapshot
            .as_deref()
            .map_or(parent, Transform::matrix);
        let mut world = Mat44::multiplied(parent, local.matrix());
        if let Some(offset) = props.world_translation_offset {
            world[0][3] += offset.x;
            world[1][3] += offset.y;
            world[2][3] += offset.z;
        }
        // Forced publication can recompute the same pose (e.g. detached bones).
        if props
            .world_transform
            .matrix()
            .floats()
            .iter()
            .flatten()
            .zip(world.floats().iter().flatten())
            .any(|(old, new)| old.to_bits() != new.to_bits())
        {
            props.world_transform.set_matrix(world);
            self.invalidate_render_bounds();
        }
        props.last_local_version = local.version();
    }

    pub fn children(&self) -> Vec<ComRc<IEntity>> {
        self.props().children.clone()
    }

    pub(super) fn collect_visible_subtree(
        entity: &ComRc<IEntity>,
        entities: &mut Vec<ComRc<IEntity>>,
    ) {
        let props = entity.inner::<Self>().props();
        if props.visible {
            entities.push(entity.clone());
            for child in &props.children {
                Self::collect_visible_subtree(child, entities);
            }
        }
    }

    #[cfg(vulkan)]
    pub(super) fn collect_render_subtree(
        entity: &ComRc<IEntity>,
        roster: &mut super::VisibleRenderRoster,
    ) {
        let props = entity.inner::<Self>().props();
        if !props.visible {
            return;
        }
        let index = roster.visible_count;
        roster.visible_count += 1;
        if props.rendering_component.is_some() {
            roster.entries.push((index, entity.clone()));
        }
        for child in &props.children {
            Self::collect_render_subtree(child, roster);
        }
    }

    pub fn get_rendering_component(&self) -> Option<Rc<RenderingComponent>> {
        self.props().rendering_component.clone()
    }

    pub fn set_rendering_component(&self, component: Option<Rc<RenderingComponent>>) {
        let mut props = self.props_mut();
        #[cfg(vulkan)]
        if props.rendering_component.is_some() != component.is_some() {
            super::invalidate_render_roster();
        }
        props.rendering_component = component;
        self.invalidate_render_bounds();
    }
}

/// Extension trait that re-exposes `CoreEntity`'s formerly-IDL
/// accessors on a `ComRc<IEntity>` handle. Method names match the
/// previous IDL surface so existing callers compile unchanged once
/// they import this trait (re-exported from `radiance::comdef`).
pub trait IEntityExt {
    fn name(&self) -> String;
    fn set_name(&self, name: &str);
    fn add_tag(&self, tag: &str);
    fn remove_tag(&self, tag: &str);
    fn has_tag(&self, tag: &str) -> bool;
    fn tags(&self) -> Vec<String>;
    fn transform(&self) -> Rc<RefCell<Transform>>;
    fn world_transform(&self) -> Transform;
    fn update_world_transform(&self, parent_transform: &Transform);
    fn children(&self) -> Vec<ComRc<IEntity>>;
    fn get_rendering_component(&self) -> Option<Rc<RenderingComponent>>;
    fn set_rendering_component(&self, component: Option<Rc<RenderingComponent>>);
}

impl IEntityExt for ComRc<IEntity> {
    fn name(&self) -> String {
        self.inner::<CoreEntity>().name()
    }
    fn set_name(&self, name: &str) {
        self.inner::<CoreEntity>().set_name(name)
    }
    fn add_tag(&self, tag: &str) {
        self.inner::<CoreEntity>().add_tag(tag)
    }
    fn remove_tag(&self, tag: &str) {
        self.inner::<CoreEntity>().remove_tag(tag)
    }
    fn has_tag(&self, tag: &str) -> bool {
        self.inner::<CoreEntity>().has_tag(tag)
    }
    fn tags(&self) -> Vec<String> {
        self.inner::<CoreEntity>().tags()
    }
    fn transform(&self) -> Rc<RefCell<Transform>> {
        self.inner::<CoreEntity>().transform()
    }
    fn world_transform(&self) -> Transform {
        self.inner::<CoreEntity>().world_transform()
    }
    fn update_world_transform(&self, parent_transform: &Transform) {
        self.inner::<CoreEntity>()
            .update_world_transform(parent_transform)
    }
    fn children(&self) -> Vec<ComRc<IEntity>> {
        self.inner::<CoreEntity>().children()
    }
    fn get_rendering_component(&self) -> Option<Rc<RenderingComponent>> {
        self.inner::<CoreEntity>().get_rendering_component()
    }
    fn set_rendering_component(&self, component: Option<Rc<RenderingComponent>>) {
        self.inner::<CoreEntity>()
            .set_rendering_component(component)
    }
}

impl IComponentContainerImpl for CoreEntity {
    fn add_component(&self, uuid: uuid::Uuid, component: crosscom::ComRc<IComponent>) -> () {
        // Fire on_loading immediately only if the entity itself is
        // already loaded; otherwise defer to `IEntity::load`. This
        // makes on_loading exactly-once per (component, entity)
        // regardless of attach-vs-load ordering.
        let fire_now = self.loaded.get();
        if fire_now {
            component.on_loading();
        }
        self.apply_or_queue_add_component(uuid, component);
    }

    fn get_component(&self, uuid: uuid::Uuid) -> Option<ComRc<IComponent>> {
        self.components.get(uuid)
    }

    fn remove_component(&self, uuid: uuid::Uuid) -> Option<ComRc<IComponent>> {
        self.apply_or_queue_remove_component(uuid)
    }
}

impl IEntityImpl for CoreEntity {
    fn load(&self) -> crosscom::Void {
        if self.loaded.get() {
            return;
        }

        self.loaded.set(true);

        for e in self.props().children.clone() {
            e.load();
        }

        self.components.load_all();
    }

    fn unload(&self) -> () {
        if !self.loaded.get() {
            return;
        }
        self.loaded.set(false);
        self.invalidate_compact_bone_plan();

        for e in self.props().children.clone() {
            e.unload();
        }

        let unloading = self.components.drain_loaded_for_unload();
        for c in unloading {
            c.on_unloading();
        }

        self.props_mut().rendering_component = None;
        self.props_mut().children.clear();
        #[cfg(vulkan)]
        super::invalidate_render_roster();
    }

    fn update(&self, delta_sec: f32) -> crosscom::Void {
        self.update_fast(delta_sec);
    }

    fn visible(&self) -> bool {
        self.props().visible
    }

    fn set_visible(&self, visible: bool) -> () {
        let mut props = self.props_mut();
        if props.visible != visible {
            props.visible = visible;
            #[cfg(vulkan)]
            super::invalidate_render_roster();
        }
    }

    fn attach(&self, child: ComRc<IEntity>) -> () {
        // Mirror add_component's exactly-once contract: if the parent
        // is loaded, the new child must also be loaded immediately.
        if self.loaded.get() {
            child.load();
        }
        self.apply_or_queue_attach_child(child);
    }

    fn enabled(&self) -> bool {
        self.props().enabled
    }

    fn set_enabled(&self, enabled: bool) -> () {
        let mut props = self.props_mut();
        if props.enabled != enabled {
            props.enabled = enabled;
            self.invalidate_compact_bone_plan();
        }
    }

    fn position_x(&self) -> f32 {
        self.transform.borrow().position().x
    }

    fn position_y(&self) -> f32 {
        self.transform.borrow().position().y
    }

    fn position_z(&self) -> f32 {
        self.transform.borrow().position().z
    }

    fn set_position(&self, x: f32, y: f32, z: f32) -> () {
        self.transform
            .borrow_mut()
            .set_position(&Vec3::new(x, y, z));
    }

    fn look_at(&self, x: f32, y: f32, z: f32) -> () {
        self.transform.borrow_mut().look_at(&Vec3::new(x, y, z));
    }

    fn set_position_and_look_at(&self, px: f32, py: f32, pz: f32, lx: f32, ly: f32, lz: f32) -> () {
        self.transform
            .borrow_mut()
            .set_position(&Vec3::new(px, py, pz))
            .look_at(&Vec3::new(lx, ly, lz));
    }
}
