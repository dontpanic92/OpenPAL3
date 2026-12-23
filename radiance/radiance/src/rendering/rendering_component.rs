use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::math::BoundingSphere;

use super::RenderObjectHandle;

/// Per-entity collection of render objects, owned by an `IEntity` and
/// consumed by the active rendering engine each frame.
///
/// Holds two parallel views of the same underlying objects:
///
/// - `objects` — every handle, regardless of backend. Used by polymorphic
///   trait-method consumers (`UvAnimationComponent`, the morph animator, the
///   skinned-mesh updater) through [`Self::render_objects`].
/// - `vulkan_objects` — backend-typed `Rc<VulkanRenderObject>` clones
///   populated by the Vulkan factory at insertion time, so the rendering
///   engine's per-frame draw loop iterates concrete types without ever
///   calling `downcast_ref`. Mirrors how `VulkanMaterial` already holds
///   `Rc<VulkanShader>` and `Rc<VulkanTexture>` directly. Empty on
///   non-Vulkan backends and on the cfg path where vulkan isn't compiled.
pub struct RenderingComponent {
    objects: Vec<RenderObjectHandle>,
    transparent_order: RefCell<Vec<Option<(u8, u64)>>>,
    deferred_atomic: Cell<Option<((u8, u64), BoundingSphere)>>,
    deferred_queue_owner: RefCell<Option<Rc<()>>>,
    deferred_clip_distance: RefCell<Option<Rc<Cell<f32>>>>,
    #[cfg(vulkan)]
    vulkan_objects: Vec<std::rc::Rc<super::vulkan::VulkanRenderObject>>,
    #[cfg(vitagl)]
    vitagl_objects: Vec<std::rc::Rc<super::vitagl::VitaGLRenderObject>>,
}

impl RenderingComponent {
    pub fn new() -> Self {
        RenderingComponent {
            objects: vec![],
            transparent_order: RefCell::new(vec![]),
            deferred_atomic: Cell::new(None),
            deferred_queue_owner: RefCell::new(None),
            deferred_clip_distance: RefCell::new(None),
            #[cfg(vulkan)]
            vulkan_objects: vec![],
            #[cfg(vitagl)]
            vitagl_objects: vec![],
        }
    }

    pub fn push_render_object(&mut self, handle: RenderObjectHandle) {
        #[cfg(vulkan)]
        if let Some(v) = handle.as_vulkan() {
            self.vulkan_objects.push(v.clone());
        }
        #[cfg(vitagl)]
        if let Some(v) = handle.as_vitagl() {
            self.vitagl_objects.push(v.clone());
        }
        self.objects.push(handle);
    }

    pub fn render_objects(&self) -> &[RenderObjectHandle] {
        &self.objects
    }

    /// Places participating draws in the ordered effect pass, preserving their material.
    pub fn set_transparent_order(&self, index: usize, order: (u8, u64)) {
        assert!(index < self.objects.len());
        let mut orders = self.transparent_order.borrow_mut();
        if index >= orders.len() {
            orders.resize(index + 1, None);
        }
        orders[index] = Some(order);
    }

    /// Register all material subsets of this Clump atomic as one deferred entry.
    pub fn set_deferred_atomic(&self, order: (u8, u64), sphere: BoundingSphere) {
        self.deferred_atomic.set(Some((order, sphere)));
        self.deferred_queue_owner.replace(None);
        self.deferred_clip_distance.replace(None);
    }

    /// Use the owning effect group's current clip setting for this atomic.
    pub fn set_deferred_clip_distance(&self, distance: Option<&Rc<Cell<f32>>>) {
        self.deferred_clip_distance.replace(distance.cloned());
    }

    pub fn deferred_clip_distance(&self) -> Option<f32> {
        self.deferred_clip_distance
            .borrow()
            .as_ref()
            .map(|limit| limit.get())
    }

    pub fn set_deferred_queue_owner(&self, owner: Option<&Rc<()>>) {
        self.deferred_queue_owner.replace(owner.cloned());
    }

    pub fn deferred_queue_owner(&self) -> Option<Rc<()>> {
        self.deferred_queue_owner.borrow().clone()
    }

    pub fn deferred_atomic(&self) -> Option<((u8, u64), BoundingSphere)> {
        self.deferred_atomic.get()
    }

    pub fn clear_deferred_atomic(&self) {
        self.deferred_atomic.set(None);
        self.deferred_queue_owner.replace(None);
        self.deferred_clip_distance.replace(None);
    }

    pub fn transparent_order(&self, index: usize) -> Option<(u8, u64)> {
        if index < self.objects.len()
            && let Some((key, _)) = self.deferred_atomic()
        {
            return Some(key);
        }
        self.transparent_order
            .borrow()
            .get(index)
            .copied()
            .flatten()
    }

    pub fn clear_transparent_order(&self, index: usize) {
        if let Some(order) = self.transparent_order.borrow_mut().get_mut(index) {
            *order = None;
        }
    }

    /// Backend-typed view of the same render objects, populated for
    /// handles that originated from the Vulkan factory. The slice
    /// length matches `render_objects()` exactly when every render
    /// object in this component came from the Vulkan factory, which is
    /// the only configuration that uses this accessor today.
    #[cfg(vulkan)]
    pub fn vulkan_render_objects(&self) -> &[std::rc::Rc<super::vulkan::VulkanRenderObject>] {
        &self.vulkan_objects
    }

    /// VitaGL counterpart to [`Self::vulkan_render_objects`].
    #[cfg(vitagl)]
    pub fn vitagl_render_objects(&self) -> &[std::rc::Rc<super::vitagl::VitaGLRenderObject>] {
        &self.vitagl_objects
    }
}
