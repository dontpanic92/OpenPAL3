use super::allocator::DeviceAllocator;
use super::buffer::{Buffer, BufferType};
use super::descriptor_managers::DescriptorManager;
use super::descriptor_pool::DescriptorPool;
use super::material::VulkanMaterial;
use super::pipeline::SkinAlphaPass;
use super::pipeline_manager::PipelineManager;
use super::render_object::VulkanRenderObject;
use super::uniform_buffers::{
    DynamicUniformBufferManager, MaterialParamsGpu, PerInstanceUniformBuffer,
};
#[cfg(test)]
use crate::comdef::{IEntity, IEntityExt};
use crate::math::{Mat44, Vec3};
use crate::rendering::{ClipSpaceQuadDraw, RenderObject, ScenePreparer};
use crate::scene::SceneLightShading;
use ash::vk;
#[cfg(test)]
use crosscom::ComRc;
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum QuadPrepareFailure {
    Descriptor(usize),
    VertexUpload,
    ModelBuffer,
}

struct FrameObject {
    object: Rc<VulkanRenderObject>,
    vertices: Option<Buffer>,
    revision: u64,
    shadow_vertices: Option<(Buffer, u64)>,
    first_joint_shadow: Option<(vk::Buffer, [u32; 2])>,
    weighted_skin: Option<vk::Buffer>,
}

type ShadowJoint = [[f32; 4]; 4];

struct FrameMaterial {
    _material: Rc<VulkanMaterial>,
    buffer: Buffer,
    descriptor_set: vk::DescriptorSet,
    revision: u64,
    descriptor_manager: Rc<DescriptorManager>,
    descriptor_pool: Rc<DescriptorPool>,
}

struct FrameQuad {
    material: Rc<VulkanMaterial>,
    descriptor_set: vk::DescriptorSet,
    descriptor_manager: Rc<DescriptorManager>,
    first_vertex: u32,
    vertex_count: u32,
    model_slot: usize,
}

struct VisibilityQuery {
    device: Rc<super::device::Device>,
    pool: vk::QueryPool,
}

impl Drop for VisibilityQuery {
    fn drop(&mut self) {
        unsafe { self.device.vk_device().destroy_query_pool(self.pool, None) };
    }
}

impl Drop for FrameQuad {
    fn drop(&mut self) {
        self.descriptor_manager
            .free_per_object_descriptor_set(self.descriptor_set);
    }
}

impl Drop for FrameMaterial {
    fn drop(&mut self) {
        self.descriptor_manager
            .free_material_params_descriptor_set(&self.descriptor_pool, self.descriptor_set);
    }
}

/// GPU snapshots and resource references owned by one submission slot.
/// Prepare or retire this slot only after its submission fence signals.
pub(super) struct DrawFrame {
    // Drop GPU resources before the allocator/device-owning managers.
    models: Buffer,
    shadow_palette_buffer: Option<Buffer>,
    shadow_palette_set: Option<vk::DescriptorSet>,
    shadow_palette_rows: Vec<ShadowJoint>,
    shadow_palette_offsets: HashMap<usize, u32>,
    objects: HashMap<usize, FrameObject>,
    materials: HashMap<usize, FrameMaterial>,
    quad_vertices: Option<Buffer>,
    quads: Vec<FrameQuad>,
    visibility: Option<(usize, Rc<Cell<Option<bool>>>)>,
    visibility_query: Option<VisibilityQuery>,
    visibility_submitted: bool,
    color_visibility_buffer: Option<Buffer>,
    color_visibility_result: Option<Rc<Cell<Option<bool>>>>,
    allocator: Rc<DeviceAllocator>,
    descriptor_manager: Rc<DescriptorManager>,
    material_pool: Rc<DescriptorPool>,
    descriptor_set: vk::DescriptorSet,
    alignment: u64,
    used_objects: HashSet<usize>,
    used_materials: HashSet<usize>,
    instances: Vec<(usize, PerInstanceUniformBuffer)>,
    elapsed_ms: u64,
    recorded_uv_draws: RefCell<Vec<Rc<VulkanMaterial>>>,
    pub(super) untested_alpha_heads: Vec<*const VulkanRenderObject>,
    pub(super) main_immediate_alpha: Vec<(*const VulkanRenderObject, Option<u8>)>,
    pub(super) mirror_untested_alpha_heads: Vec<*const VulkanRenderObject>,
    pub(super) mirror_immediate_alpha: Vec<(*const VulkanRenderObject, SkinAlphaPass)>,
    #[cfg(test)]
    pub(super) quad_failure: Option<QuadPrepareFailure>,
}

impl DrawFrame {
    pub fn new(
        allocator: &Rc<DeviceAllocator>,
        descriptor_manager: &Rc<DescriptorManager>,
        manager: &DynamicUniformBufferManager,
    ) -> Self {
        Self::try_new(allocator, descriptor_manager, manager).expect("allocate draw frame")
    }

    pub(super) fn try_new(
        allocator: &Rc<DeviceAllocator>,
        descriptor_manager: &Rc<DescriptorManager>,
        manager: &DynamicUniformBufferManager,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let material_pool = descriptor_manager.try_create_frame_material_pool()?;
        let models = Buffer::new_dynamic_buffer(
            allocator,
            BufferType::Uniform,
            manager.alignment() as usize,
            64,
        )?;
        let descriptor_set = descriptor_manager
            .dub_descriptor_manager()
            .try_allocate_descriptor_sets(&models)?;
        Ok(Self {
            allocator: allocator.clone(),
            descriptor_manager: descriptor_manager.clone(),
            material_pool,
            models,
            shadow_palette_buffer: None,
            shadow_palette_set: None,
            shadow_palette_rows: Vec::new(),
            shadow_palette_offsets: HashMap::new(),
            descriptor_set,
            alignment: manager.alignment(),
            objects: HashMap::new(),
            materials: HashMap::new(),
            quad_vertices: None,
            quads: Vec::new(),
            visibility: None,
            visibility_query: None,
            visibility_submitted: false,
            color_visibility_buffer: None,
            color_visibility_result: None,
            used_objects: HashSet::new(),
            used_materials: HashSet::new(),
            instances: Vec::new(),
            elapsed_ms: 0,
            recorded_uv_draws: RefCell::new(Vec::new()),
            untested_alpha_heads: Vec::new(),
            main_immediate_alpha: Vec::new(),
            mirror_untested_alpha_heads: Vec::new(),
            mirror_immediate_alpha: Vec::new(),
            #[cfg(test)]
            quad_failure: None,
        })
    }

    pub(super) fn set_elapsed_ms(&mut self, elapsed_ms: u64) {
        self.elapsed_ms = elapsed_ms;
    }

    pub(super) fn record_uv_draw(&self, material: &Rc<VulkanMaterial>) {
        if material.has_uv_draw_clock() {
            self.recorded_uv_draws.borrow_mut().push(material.clone());
        }
    }

    pub(super) fn commit_uv_draws(&self) {
        for material in self.recorded_uv_draws.borrow_mut().drain(..) {
            material.mark_uv_drawn();
        }
    }

    pub(super) fn texture_set(&self, object: &VulkanRenderObject) -> vk::DescriptorSet {
        object
            .material()
            .animated_texture_set(self.elapsed_ms)
            .unwrap_or_else(|| object.vk_descriptor_set())
    }

    #[cfg(test)]
    pub fn prepare(&mut self, entities: &[ComRc<IEntity>]) -> u64 {
        self.prepare_with_quads(entities, &[])
    }

    /// Prepare only the render objects that survived frustum culling (and
    /// light-frustum shadow culling when shadows are active), avoiding per-frame
    /// UBO writes and material/object bookkeeping for off-screen geometry.
    pub fn prepare_visible_with_quads(
        &mut self,
        visible: &[(Rc<VulkanRenderObject>, PerInstanceUniformBuffer)],
        shadow_casters: &[(Rc<VulkanRenderObject>, PerInstanceUniformBuffer)],
        quads: &[(ClipSpaceQuadDraw, Rc<VulkanMaterial>)],
        scene_lights: &[SceneLightShading],
        preparer: &dyn ScenePreparer,
    ) -> u64 {
        self.recorded_uv_draws.get_mut().clear();
        self.used_objects.clear();
        self.untested_alpha_heads.clear();
        self.main_immediate_alpha.clear();
        self.mirror_untested_alpha_heads.clear();
        self.mirror_immediate_alpha.clear();
        self.used_materials.clear();
        self.instances.clear();
        self.shadow_palette_rows.clear();
        self.shadow_palette_offsets.clear();
        let mut count = 0u64;
        let visible_timer = crate::perf::timer("vulkan.prepare.color_ns");
        for (object, instance) in visible {
            let mut instance = *instance;
            if let Some((base, influences)) = self.prepare_object(object) {
                instance = instance.with_weighted_palette(base, influences);
            }
            let key = object.material().key();
            let params = object.material().params();
            let program_spec = object.material().program_spec();
            if !scene_lights.is_empty()
                && !params.uses_vertex_color
                && program_spec.uses_instance_lights()
            {
                let world = instance.model();
                let center = params
                    .light_sample_point
                    .unwrap_or_else(|| object.local_centroid());
                let point = Vec3::new(
                    world[0][0] * center[0]
                        + world[0][1] * center[1]
                        + world[0][2] * center[2]
                        + world[0][3],
                    world[1][0] * center[0]
                        + world[1][1] * center[1]
                        + world[1][2] * center[2]
                        + world[1][3],
                    world[2][0] * center[0]
                        + world[2][1] * center[1]
                        + world[2][2] * center[2]
                        + world[2][3],
                );
                let custom_flags = [
                    if params.uses_vertex_color { 1.0 } else { 0.0 },
                    params.custom_opacity.unwrap_or(1.0),
                    0.0,
                    0.0,
                ];
                let selected = preparer.select_instance_lights(
                    program_spec.key(),
                    key.blend,
                    point,
                    scene_lights,
                    custom_flags,
                );
                instance = instance.with_instance_lights(selected);
            }
            self.instances.push((object.dub_index(), instance));
            count += 1;
        }
        drop(visible_timer);
        let shadow_timer = crate::perf::timer("vulkan.prepare.shadow_ns");
        for (object, shadow) in shadow_casters {
            let key = Rc::as_ptr(object) as usize;
            let shadow_only = !self.used_objects.contains(&key);
            self.prepare_shadow_object(object, shadow_only);
            if shadow_only {
                count += 1;
            }
            self.instances.push((object.shadow_dub_index(), *shadow));
        }
        drop(shadow_timer);
        self.finalize_prepare(count, quads)
    }

    #[cfg(test)]
    pub fn prepare_with_quads(
        &mut self,
        entities: &[ComRc<IEntity>],
        quads: &[(ClipSpaceQuadDraw, Rc<VulkanMaterial>)],
    ) -> u64 {
        self.used_objects.clear();
        self.used_materials.clear();
        self.instances.clear();
        self.shadow_palette_rows.clear();
        self.shadow_palette_offsets.clear();
        let mut count = 0;
        for entity in entities {
            if let Some(component) = entity.get_rendering_component() {
                let world = entity.world_transform();
                let shadow = if entity
                    .get_component(crate::comdef::IBillboardComponent::uuid())
                    .is_some()
                {
                    crate::components::billboard::billboard_shadow_matrix(
                        world.matrix(),
                        entity.transform().borrow().matrix(),
                    )
                } else {
                    *world.matrix()
                };
                for object in component.vulkan_render_objects() {
                    let mut instance = PerInstanceUniformBuffer::_new(world.matrix());
                    if let Some((base, influences)) = self.prepare_object(object) {
                        instance = instance.with_weighted_palette(base, influences);
                    }
                    self.prepare_shadow_object(object, false);
                    self.instances.push((object.dub_index(), instance));
                    self.instances.push((
                        object.shadow_dub_index(),
                        PerInstanceUniformBuffer::_new(&shadow),
                    ));
                    count += 1;
                }
            }
        }
        self.finalize_prepare(count, quads)
    }

    fn finalize_prepare(
        &mut self,
        count: u64,
        quads: &[(ClipSpaceQuadDraw, Rc<VulkanMaterial>)],
    ) -> u64 {
        let _timer = crate::perf::timer("vulkan.prepare.finalize_ns");
        self.objects
            .retain(|key, _| self.used_objects.contains(key));
        let required = self
            .instances
            .iter()
            .map(|(id, _)| id + 1)
            .max()
            .unwrap_or(0);
        self.quads.clear();
        self.visibility = None;
        self.ensure_model_capacity(required);
        let scene_instances = self.instances.len();
        if let Err(error) = self.try_prepare_quads(required, quads) {
            // Unlike the native per-draw skip, reject the whole quad batch
            // rather than publish a partially prepared ordering.
            self.quads.clear();
            self.visibility = None;
            self.instances.truncate(scene_instances);
            log::warn!("Skipping native quad frame after preparation failure: {error}");
        }
        self.materials
            .retain(|key, _| self.used_materials.contains(key));
        self.upload_shadow_palettes();
        if self.instances.is_empty() {
            return count;
        }
        let alignment = self.alignment;
        self.models.map_memory_do(|dst| {
            for (id, instance) in &self.instances {
                unsafe {
                    (dst.add(*id * alignment as usize) as *mut PerInstanceUniformBuffer)
                        .write(*instance);
                }
            }
        });
        count + self.quads.len() as u64
    }

    fn try_prepare_quads(
        &mut self,
        required: usize,
        quads: &[(ClipSpaceQuadDraw, Rc<VulkanMaterial>)],
    ) -> Result<(), Box<dyn Error>> {
        let model_count = required
            .checked_add(quads.len())
            .ok_or(vk::Result::ERROR_OUT_OF_HOST_MEMORY)?;
        let size = quads
            .iter()
            .try_fold(0usize, |size, (draw, _)| {
                size.checked_add(draw.vertices.data().len())
            })
            .filter(|&size| size / 24 <= u32::MAX as usize)
            .ok_or(vk::Result::ERROR_OUT_OF_HOST_MEMORY)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size)?;
        self.quads.try_reserve(quads.len())?;
        self.instances.try_reserve(quads.len())?;
        for (index, (draw, material)) in quads.iter().enumerate() {
            if self.visibility.is_none() {
                if let Some(result) = &draw.visibility {
                    self.visibility = Some((index, result.clone()));
                }
            }
            let first_vertex = u32::try_from(bytes.len() / 24)?;
            bytes.extend_from_slice(draw.vertices.data());
            let mut matrix = Mat44::new_identity();
            for row in 0..4 {
                for column in 0..4 {
                    matrix[row][column] = draw.local_to_clip[row][column];
                }
            }
            let model_slot = required + index;
            self.instances.push((
                model_slot,
                PerInstanceUniformBuffer::_new(&matrix).with_quad_eye_depth(draw.eye_depth),
            ));
            #[cfg(test)]
            self.check_quad_failure(QuadPrepareFailure::Descriptor(index))?;
            self.try_prepare_material(material)?;
            self.quads.push(FrameQuad {
                material: material.clone(),
                descriptor_set: self
                    .descriptor_manager
                    .allocate_per_object_descriptor_set(material)?,
                descriptor_manager: self.descriptor_manager.clone(),
                first_vertex,
                vertex_count: draw.vertices.count() as u32,
                model_slot,
            });
        }
        if !bytes.is_empty() {
            #[cfg(test)]
            self.check_quad_failure(QuadPrepareFailure::VertexUpload)?;
            if let Some(buffer) = self
                .quad_vertices
                .as_mut()
                .filter(|b| b.element_count() as usize >= bytes.len())
            {
                buffer.try_copy_memory_from(&bytes)?;
            } else {
                self.quad_vertices = Some(Buffer::new_dynamic_buffer_with_data(
                    &self.allocator,
                    BufferType::Vertex,
                    &bytes,
                )?);
            }
        }
        #[cfg(test)]
        if !quads.is_empty() {
            self.check_quad_failure(QuadPrepareFailure::ModelBuffer)?;
        }
        self.try_ensure_model_capacity(model_count)?;
        Ok(())
    }

    pub(super) fn prepare_visibility_query(&mut self, device: &Rc<super::device::Device>) {
        if self.visibility.is_some() && self.visibility_query.is_none() {
            let info = vk::QueryPoolCreateInfo::default()
                .query_type(vk::QueryType::OCCLUSION)
                .query_count(1);
            match unsafe { device.vk_device().create_query_pool(&info, None) } {
                Ok(pool) => {
                    self.visibility_query = Some(VisibilityQuery {
                        device: device.clone(),
                        pool,
                    })
                }
                Err(error) => {
                    log::warn!("Could not allocate depth visibility query: {error}");
                    if let Some((_, result)) = self.visibility.take() {
                        result.set(Some(true));
                    }
                }
            }
        }
    }

    pub(super) fn reset_visibility_query(&self, command_buffer: vk::CommandBuffer) {
        if let (Some(_), Some(query)) = (&self.visibility, &self.visibility_query) {
            unsafe {
                query
                    .device
                    .vk_device()
                    .cmd_reset_query_pool(command_buffer, query.pool, 0, 1)
            };
        }
    }

    /// Called only after this submission slot's fence has signaled.
    pub(super) fn resolve_visibility_query(&mut self) {
        if !std::mem::take(&mut self.visibility_submitted) {
            return;
        }
        if let (Some((_, result)), Some(query)) = (self.visibility.take(), &self.visibility_query) {
            let mut samples = [0u32];
            let status = unsafe {
                query.device.vk_device().get_query_pool_results(
                    query.pool,
                    0,
                    &mut samples,
                    vk::QueryResultFlags::empty(),
                )
            };
            if status.is_ok() {
                result.set(Some(samples[0] != 0));
            }
        }
    }

    pub(super) fn mark_visibility_submitted(&mut self) {
        self.visibility_submitted = self.visibility.is_some() && self.visibility_query.is_some();
    }

    pub(super) fn color_visibility_buffer(&mut self) -> Option<vk::Buffer> {
        if self.color_visibility_buffer.is_none() {
            self.color_visibility_buffer = Buffer::new_staging_dst(&self.allocator, 8).ok();
        }
        self.color_visibility_buffer.as_ref().map(Buffer::vk_buffer)
    }

    pub(super) fn mark_color_visibility_submitted(&mut self, result: Rc<Cell<Option<bool>>>) {
        self.color_visibility_result = Some(result);
    }

    pub(super) fn resolve_color_visibility(&mut self) {
        if let Some(result) = self.color_visibility_result.take() {
            let bytes = self
                .color_visibility_buffer
                .as_mut()
                .unwrap()
                .read_into_vec(8);
            result.set(Some(bytes[..3] == bytes[4..7]));
        }
    }

    #[cfg(test)]
    fn check_quad_failure(&mut self, stage: QuadPrepareFailure) -> Result<(), Box<dyn Error>> {
        if self.quad_failure == Some(stage) {
            self.quad_failure = None;
            Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY.into())
        } else {
            Ok(())
        }
    }

    /// Called inside the main scene render pass, before UI. Never bucket or
    /// depth-sort native packets: manager-slot and dense-primitive order matter.
    pub fn record_quads(
        &self,
        device: &super::device::Device,
        command_buffer: vk::CommandBuffer,
        pipelines: &mut PipelineManager,
    ) -> ash::prelude::VkResult<()> {
        self.record_quads_with_frame_set(device, command_buffer, pipelines, None)?;
        Ok(())
    }

    pub(super) fn record_quads_with_frame_set(
        &self,
        device: &super::device::Device,
        command_buffer: vk::CommandBuffer,
        pipelines: &mut PipelineManager,
        frame_set: Option<vk::DescriptorSet>,
    ) -> ash::prelude::VkResult<()> {
        if self.quads.is_empty() {
            return Ok(());
        }
        let Some(vertices) = &self.quad_vertices else {
            return Ok(());
        };
        device.cmd_bind_vertex_buffers(command_buffer, 0, &[vertices.vk_buffer()], &[0]);
        for (index, quad) in self.quads.iter().enumerate() {
            let pipeline = pipelines.create_pipeline_if_not_exist(&quad.material)?;
            device.cmd_bind_pipeline(
                command_buffer,
                vk::PipelineBindPoint::GRAPHICS,
                pipeline.vk_pipeline(),
            );
            if let Some(frame_set) = frame_set {
                device.cmd_bind_descriptor_sets(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline.pipeline_layout().vk_pipeline_layout(),
                    0,
                    &[frame_set],
                    &[],
                );
            }
            device.cmd_bind_descriptor_sets(
                command_buffer,
                vk::PipelineBindPoint::GRAPHICS,
                pipeline.pipeline_layout().vk_pipeline_layout(),
                1,
                &[self.descriptor_set, quad.descriptor_set],
                &[self.get_offset(quad.model_slot) as u32],
            );
            device.cmd_bind_descriptor_sets(
                command_buffer,
                vk::PipelineBindPoint::GRAPHICS,
                pipeline.pipeline_layout().vk_pipeline_layout(),
                3,
                &[self.material_descriptor_set(&quad.material)],
                &[],
            );
            unsafe {
                let query = self.visibility_query.as_ref().filter(|_| {
                    self.visibility
                        .as_ref()
                        .is_some_and(|(slot, _)| *slot == index)
                });
                if let Some(query) = query {
                    device.vk_device().cmd_begin_query(
                        command_buffer,
                        query.pool,
                        0,
                        vk::QueryControlFlags::empty(),
                    );
                }
                device.vk_device().cmd_draw(
                    command_buffer,
                    quad.vertex_count,
                    1,
                    quad.first_vertex,
                    0,
                );
                if let Some(query) = query {
                    device
                        .vk_device()
                        .cmd_end_query(command_buffer, query.pool, 0);
                }
            }
        }
        Ok(())
    }

    fn ensure_model_capacity(&mut self, required: usize) {
        self.try_ensure_model_capacity(required)
            .expect("grow frame model buffer");
    }

    fn try_ensure_model_capacity(&mut self, required: usize) -> Result<(), Box<dyn Error>> {
        if required <= self.models.element_count() as usize {
            return Ok(());
        }
        let models = Buffer::new_dynamic_buffer(
            &self.allocator,
            BufferType::Uniform,
            self.alignment as usize,
            required
                .checked_next_power_of_two()
                .ok_or(vk::Result::ERROR_OUT_OF_HOST_MEMORY)?,
        )?;
        let descriptors = self.descriptor_manager.dub_descriptor_manager();
        let descriptor_set = descriptors.try_allocate_descriptor_sets(&models)?;
        descriptors.free_descriptor_set(self.descriptor_set);
        if let Some(set) = self.shadow_palette_set.take() {
            descriptors.free_descriptor_set(set);
        }
        self.descriptor_set = descriptor_set;
        self.models = models;
        Ok(())
    }

    fn prepare_object(&mut self, object: &Rc<VulkanRenderObject>) -> Option<(u32, u32)> {
        let weighted = object.weighted_skin_palette();
        let bind_buffer = weighted
            .as_ref()
            .map(|_| object.weighted_skin_buffer(&self.allocator));
        self.prepare_object_vertices(object, weighted.is_none())
            .weighted_skin = bind_buffer;
        let material = object.material_rc();
        self.try_prepare_material(material)
            .expect("prepare frame material");
        if let Some((material, _)) = object.follow_up() {
            self.try_prepare_material(material)
                .expect("prepare ordered material pass");
        }
        weighted.map(|(palette, influences)| {
            crate::perf::count("vulkan.gpu_weighted_skin_draw_objects", 1);
            (self.palette_offset(&palette), influences)
        })
    }

    fn prepare_object_vertices(
        &mut self,
        object: &Rc<VulkanRenderObject>,
        color: bool,
    ) -> &mut FrameObject {
        let key = Rc::as_ptr(object) as usize;
        self.used_objects.insert(key);
        let revision = object.vertex_revision();
        let entry = self.objects.entry(key).or_insert_with(|| FrameObject {
            object: object.clone(),
            vertices: None,
            revision: 0,
            shadow_vertices: None,
            first_joint_shadow: None,
            weighted_skin: None,
        });
        if color && object.has_dynamic_vertices() {
            if let Some(buffer) = &mut entry.vertices {
                if entry.revision != revision {
                    buffer.copy_memory_from(object.vertices().data());
                }
            } else {
                entry.vertices = Some(
                    Buffer::new_dynamic_buffer_with_data(
                        &self.allocator,
                        BufferType::Vertex,
                        object.vertices().data(),
                    )
                    .expect("allocate frame vertex buffer"),
                );
            }
            entry.revision = revision;
        }
        entry
    }

    fn prepare_shadow_object(&mut self, object: &Rc<VulkanRenderObject>, shadow_only: bool) {
        let shadow = object.shadow_vertices();
        let palette = object.first_joint_palette();
        if shadow_only {
            self.prepare_object_vertices(object, shadow.is_none() && palette.is_none());
            let material = object.material_rc();
            if material.shadow_samples_alpha() {
                self.try_prepare_material(material)
                    .expect("prepare cutout shadow material");
            }
        }
        let palette = palette.map(|palette| {
            let offset = self.palette_offset(&palette);
            (
                object.first_joint_vertex_buffer(&self.allocator),
                [offset, palette.len() as u32],
            )
        });
        let entry = self
            .objects
            .get_mut(&(Rc::as_ptr(object) as usize))
            .unwrap();
        if shadow_only {
            entry.weighted_skin = None;
        }
        entry.first_joint_shadow = palette;
        if entry.first_joint_shadow.is_some() {
            entry.shadow_vertices = None;
            crate::perf::count("vulkan.gpu_shadow_casters", 1);
            return;
        }

        let Some((vertices, revision)) = shadow else {
            return;
        };
        if let Some((buffer, uploaded_revision)) = &mut entry.shadow_vertices {
            if *uploaded_revision != revision {
                buffer.copy_memory_from(vertices.data());
                *uploaded_revision = revision;
            }
        } else {
            let buffer = Buffer::new_dynamic_buffer_with_data(
                &self.allocator,
                BufferType::Vertex,
                vertices.data(),
            )
            .expect("allocate frame shadow vertex buffer");
            entry.shadow_vertices = Some((buffer, revision));
        }
    }

    fn palette_offset(
        &mut self,
        palette: &Rc<Vec<crate::components::mesh::skinned_mesh::SkinMatrix>>,
    ) -> u32 {
        *self
            .shadow_palette_offsets
            .entry(Rc::as_ptr(palette) as usize)
            .or_insert_with(|| {
                let offset = self.shadow_palette_rows.len() as u32;
                self.shadow_palette_rows
                    .extend(palette.iter().map(|joint| joint.shadow_gpu_rows()));
                offset
            })
    }

    fn upload_shadow_palettes(&mut self) {
        let count = self.shadow_palette_rows.len();
        if count == 0 {
            return;
        }
        let descriptors = self.descriptor_manager.dub_descriptor_manager();
        if self
            .shadow_palette_buffer
            .as_ref()
            .is_none_or(|buffer| (buffer.element_count() as usize) < count)
        {
            if let Some(set) = self.shadow_palette_set.take() {
                descriptors.free_descriptor_set(set);
            }
            // Vulkan guarantees at least 128 MiB of storage buffer range.
            assert!(
                count <= (128 * 1024 * 1024) / size_of::<ShadowJoint>(),
                "first-joint shadow palette exceeds the storage buffer range"
            );
            self.shadow_palette_buffer = Some(
                Buffer::new_dynamic_buffer(
                    &self.allocator,
                    BufferType::Storage,
                    size_of::<ShadowJoint>(),
                    count.next_power_of_two(),
                )
                .expect("allocate frame shadow palette"),
            );
        }
        let buffer = self.shadow_palette_buffer.as_mut().unwrap();
        if self.shadow_palette_set.is_none() {
            self.shadow_palette_set = Some(
                descriptors
                    .allocate_shadow_palette(&self.models, buffer)
                    .expect("allocate frame shadow palette descriptor"),
            );
        }
        buffer.copy_memory_from(&self.shadow_palette_rows);
        crate::perf::count("vulkan.gpu_shadow_palette_joints", count as u64);
    }

    fn try_prepare_material(
        &mut self,
        material: &Rc<VulkanMaterial>,
    ) -> Result<(), Box<dyn Error>> {
        let key = Rc::as_ptr(material) as usize;
        if self.used_materials.contains(&key) {
            return Ok(());
        }
        let revision = material.revision();
        let entry = match self.materials.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let buffer = Buffer::new_dynamic_buffer_with_data(
                    &self.allocator,
                    BufferType::Uniform,
                    &[MaterialParamsGpu::from_params(&material.params())],
                )?;
                let descriptor_set = self
                    .descriptor_manager
                    .allocate_material_params_descriptor_set(&self.material_pool, &buffer)?;
                entry.insert(FrameMaterial {
                    _material: material.clone(),
                    buffer,
                    descriptor_set,
                    revision,
                    descriptor_manager: self.descriptor_manager.clone(),
                    descriptor_pool: self.material_pool.clone(),
                })
            }
        };
        if entry.revision != revision {
            entry
                .buffer
                .try_copy_memory_from(&[MaterialParamsGpu::from_params(&material.params())])?;
            entry.revision = revision;
        }
        self.used_materials.insert(key);
        Ok(())
    }

    pub fn vertex_buffer(&self, object: &VulkanRenderObject) -> vk::Buffer {
        Self::cpu_vertex_buffer(&self.objects[&(object as *const _ as usize)])
    }

    fn cpu_vertex_buffer(entry: &FrameObject) -> vk::Buffer {
        entry
            .vertices
            .as_ref()
            .or_else(|| entry.object.vertex_buffer())
            .unwrap()
            .vk_buffer()
    }

    pub(super) fn shadow_vertex_buffer(&self, object: &VulkanRenderObject) -> vk::Buffer {
        self.objects[&(object as *const _ as usize)]
            .shadow_vertices
            .as_ref()
            .map_or_else(
                || self.vertex_buffer(object),
                |(buffer, _)| buffer.vk_buffer(),
            )
    }

    pub(super) fn first_joint_shadow(
        &self,
        object: &VulkanRenderObject,
    ) -> Option<(vk::Buffer, [u32; 2], vk::DescriptorSet)> {
        let (vertices, palette) = self.objects[&(object as *const _ as usize)].first_joint_shadow?;
        Some((
            vertices,
            palette,
            self.shadow_palette_set.expect("prepared shadow palette"),
        ))
    }

    pub(super) fn color_draw_buffers(
        &self,
        object: &VulkanRenderObject,
    ) -> (vk::Buffer, vk::DescriptorSet, bool) {
        let entry = &self.objects[&(object as *const _ as usize)];
        if let Some(buffer) = entry.weighted_skin {
            (
                buffer,
                self.shadow_palette_set.expect("prepared weighted palette"),
                true,
            )
        } else {
            (Self::cpu_vertex_buffer(entry), self.descriptor_set, false)
        }
    }

    pub fn material_descriptor_set(&self, material: &VulkanMaterial) -> vk::DescriptorSet {
        self.materials[&(material as *const _ as usize)].descriptor_set
    }

    pub fn descriptor_set(&self) -> vk::DescriptorSet {
        self.descriptor_set
    }

    pub fn get_offset(&self, id: usize) -> u64 {
        self.alignment * id as u64
    }
}

impl Drop for DrawFrame {
    fn drop(&mut self) {
        if let Some(set) = self.shadow_palette_set.take() {
            self.descriptor_manager
                .dub_descriptor_manager()
                .free_descriptor_set(set);
        }
        self.descriptor_manager
            .dub_descriptor_manager()
            .free_descriptor_set(self.descriptor_set);
    }
}

#[cfg(test)]
#[path = "draw_frame_tests.rs"]
mod tests;
