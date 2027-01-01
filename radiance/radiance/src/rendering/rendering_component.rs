use std::cell::RefCell;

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
    #[cfg(vulkan)]
    vulkan_objects: Vec<std::rc::Rc<super::vulkan::VulkanRenderObject>>,
    #[cfg(vulkan)]
    mixed_vulkan_owners: bool,
    #[cfg(vulkan)]
    has_vulkan_water: bool,
    #[cfg(vulkan)]
    rigid_group: std::cell::OnceCell<Box<super::vulkan::rigid_group::RigidGroup>>,
    #[cfg(vulkan)]
    pub(crate) draw_gated_skinning: bool,
    #[cfg(vitagl)]
    vitagl_objects: Vec<std::rc::Rc<super::vitagl::VitaGLRenderObject>>,
    #[cfg(vitagl)]
    mixed_vitagl_owners: bool,
}

impl RenderingComponent {
    pub fn new() -> Self {
        RenderingComponent {
            objects: vec![],
            transparent_order: RefCell::new(vec![]),
            #[cfg(vulkan)]
            vulkan_objects: vec![],
            #[cfg(vulkan)]
            mixed_vulkan_owners: false,
            #[cfg(vulkan)]
            has_vulkan_water: false,
            #[cfg(vulkan)]
            rigid_group: Default::default(),
            #[cfg(vulkan)]
            draw_gated_skinning: false,
            #[cfg(vitagl)]
            vitagl_objects: vec![],
            #[cfg(vitagl)]
            mixed_vitagl_owners: false,
        }
    }

    pub fn push_render_object(&mut self, handle: RenderObjectHandle) {
        #[cfg(vulkan)]
        if let Some(v) = handle.as_vulkan() {
            self.mixed_vulkan_owners |= self
                .vulkan_objects
                .first()
                .is_some_and(|first| !v.belongs_to(first.resource_owner()));
            self.has_vulkan_water |= v.is_water_surface();
            drop(self.rigid_group.take());
            self.vulkan_objects.push(v.clone());
        }
        #[cfg(vitagl)]
        if let Some(v) = handle.as_vitagl() {
            self.mixed_vitagl_owners |= self.vitagl_objects.first().is_some_and(|first| {
                !std::rc::Rc::ptr_eq(first.resource_owner(), v.resource_owner())
            });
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

    pub fn transparent_order(&self, index: usize) -> Option<(u8, u64)> {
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

    #[cfg(vulkan)]
    pub(super) fn check_vulkan_owner(
        &self,
        owner: &std::rc::Rc<super::vulkan::descriptor_managers::DescriptorManager>,
        entity_index: usize,
    ) -> Result<(), super::DrawResourceError> {
        use super::DrawResourceError;
        if self.vulkan_objects.len() != self.objects.len() {
            return Err(DrawResourceError::WrongBackend { entity_index });
        }
        if self.mixed_vulkan_owners
            || self
                .vulkan_objects
                .first()
                .is_some_and(|object| !object.belongs_to(owner))
        {
            return Err(DrawResourceError::WrongOwner { entity_index });
        }
        Ok(())
    }

    #[cfg(vulkan)]
    pub(crate) fn has_vulkan_water(&self) -> bool {
        self.has_vulkan_water
    }

    #[cfg(vulkan)]
    pub(crate) fn rigid_group(&self) -> &super::vulkan::rigid_group::RigidGroup {
        self.rigid_group.get_or_init(Box::default)
    }

    /// VitaGL counterpart to [`Self::vulkan_render_objects`].
    #[cfg(vitagl)]
    pub fn vitagl_render_objects(&self) -> &[std::rc::Rc<super::vitagl::VitaGLRenderObject>] {
        &self.vitagl_objects
    }

    #[cfg(vitagl)]
    pub(super) fn check_vitagl_owner(
        &self,
        owner: &std::rc::Rc<super::vitagl::VitaGlResourceOwner>,
        entity_index: usize,
    ) -> Result<(), super::DrawResourceError> {
        use super::DrawResourceError;
        if self.vitagl_objects.len() != self.objects.len() {
            return Err(DrawResourceError::WrongBackend { entity_index });
        }
        if self.mixed_vitagl_owners
            || self
                .vitagl_objects
                .first()
                .is_some_and(|object| !std::rc::Rc::ptr_eq(object.resource_owner(), owner))
        {
            return Err(DrawResourceError::WrongOwner { entity_index });
        }
        Ok(())
    }
}
