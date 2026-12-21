use std::cell::RefCell;

use super::RenderObjectHandle;

#[derive(Clone, Copy)]
struct TransparentOrder {
    key: (u8, u64),
    local_sort_center: Option<[f32; 3]>,
}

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
    transparent_order: RefCell<Vec<Option<TransparentOrder>>>,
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
        self.set_transparent_order_inner(index, order, None);
    }

    /// Sorts this draw farthest first within its effect pass, using registration to break ties.
    pub fn set_distance_sorted_transparent_order(
        &self,
        index: usize,
        order: (u8, u64),
        local_sort_center: [f32; 3],
    ) {
        self.set_transparent_order_inner(index, order, Some(local_sort_center));
    }

    fn set_transparent_order_inner(
        &self,
        index: usize,
        key: (u8, u64),
        local_sort_center: Option<[f32; 3]>,
    ) {
        assert!(index < self.objects.len());
        let mut orders = self.transparent_order.borrow_mut();
        if index >= orders.len() {
            orders.resize(index + 1, None);
        }
        orders[index] = Some(TransparentOrder {
            key,
            local_sort_center,
        });
    }

    pub fn transparent_order(&self, index: usize) -> Option<(u8, u64)> {
        self.transparent_order_and_center(index).map(|(key, _)| key)
    }

    pub fn transparent_order_and_center(
        &self,
        index: usize,
    ) -> Option<((u8, u64), Option<[f32; 3]>)> {
        self.transparent_order
            .borrow()
            .get(index)
            .copied()
            .flatten()
            .map(|order| (order.key, order.local_sort_center))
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
