use std::rc::Rc;

use ash::vk;

use super::draw_frame::DrawFrame;
use super::render_object::VulkanRenderObject;
use super::swapchain::SwapChain;

impl SwapChain {
    /// Record the directional shadow depth pass: render each cascade's
    /// light-frustum-culled casters from the sun's point of view into the
    /// shadow map's depth attachment. `shadow_casters[cascade]` is the
    /// per-cascade caster draw list (already opaque-then-cutout ordered). Set 0
    /// (per-frame UBO, carrying `lightViewProj`) is bound once; set 1
    /// (per-instance model matrix) is bound per draw with its dynamic offset.
    /// Casters are grouped by `ShaderProgram` so each distinct vertex stride
    /// gets its matching depth pipeline. No imgui / color work.
    pub(super) fn record_shadow_pass(
        &mut self,
        command_buffer: vk::CommandBuffer,
        per_frame_descriptor_set: vk::DescriptorSet,
        shadow_casters: &[Vec<Rc<VulkanRenderObject>>],
        dub_manager: &DrawFrame,
        tile_size: u32,
    ) {
        // Clone the shared handles so the immutable borrows don't collide with
        // `&mut self` device calls below.
        let shadow = self.shadow_map.clone();
        let descriptor_manager = self.descriptor_manager.clone();

        let clear_values = [vk::ClearValue {
            depth_stencil: vk::ClearDepthStencilValue {
                depth: 1.0,
                stencil: 0,
            },
        }];

        // One depth pass per cascade, each into its own array-layer framebuffer.
        // The cascade index is supplied as a vertex push constant so the depth
        // shader selects `lightViewProj[cascade]`.
        let (viewport, scissor) = super::shadow_map::shadow_raster(tile_size);
        for (cascade, casters) in shadow_casters.iter().enumerate() {
            let begin_info = vk::RenderPassBeginInfo::default()
                .render_pass(shadow.render_pass())
                .framebuffer(shadow.framebuffer(cascade))
                .render_area(scissor)
                .clear_values(&clear_values);
            self.device.cmd_begin_render_pass(
                command_buffer,
                &begin_info,
                vk::SubpassContents::INLINE,
            );

            unsafe {
                let device = self.device.vk_device();
                device.cmd_set_viewport(command_buffer, 0, &[viewport]);
                device.cmd_set_scissor(command_buffer, 0, &[scissor]);
            }
            let mut last_program: Option<crate::rendering::ShaderProgram> = None;
            let mut last_texture_count = None;
            let mut last_layout = vk::PipelineLayout::null();
            let mut last_vertex_buffer = vk::Buffer::null();
            let mut last_index_buffer = vk::Buffer::null();
            let cascade_bytes = (cascade as u32).to_ne_bytes();

            for object in casters {
                let material = object.material();
                let program = material.key().program;
                let cutout = material.key().blend
                    == crate::rendering::material::BlendMode::AlphaTest
                    || material.params().casts_shadow;
                let texture_count = cutout.then(|| material.textures().len());
                if last_program != Some(program) || last_texture_count != texture_count {
                    let texture_layout = texture_count
                        .map(|_| descriptor_manager.get_vk_descriptor_set_layouts(material)[2]);
                    let pipeline =
                        shadow.pipeline_for(program, texture_layout, &descriptor_manager);
                    self.device.cmd_bind_pipeline(
                        command_buffer,
                        vk::PipelineBindPoint::GRAPHICS,
                        pipeline.vk_pipeline(),
                    );
                    last_layout = pipeline.vk_layout();
                    last_program = Some(program);
                    last_texture_count = texture_count;

                    // Set 0 + cascade push constant. Every shadow pipeline
                    // shares the same set-0 + push-constant layout, so binding
                    // under the current pipeline's layout stays valid.
                    self.device.cmd_bind_descriptor_sets(
                        command_buffer,
                        vk::PipelineBindPoint::GRAPHICS,
                        last_layout,
                        0,
                        &[per_frame_descriptor_set],
                        &[],
                    );
                    self.device.cmd_push_constants(
                        command_buffer,
                        last_layout,
                        vk::ShaderStageFlags::VERTEX,
                        0,
                        &cascade_bytes,
                    );
                }

                let index_buffer = object.index_buffer();
                let vb = dub_manager.vertex_buffer(object);
                let ib = index_buffer.vk_buffer();
                if vb != last_vertex_buffer {
                    self.device
                        .cmd_bind_vertex_buffers(command_buffer, 0, &[vb], &[0]);
                    last_vertex_buffer = vb;
                }
                if ib != last_index_buffer {
                    self.device
                        .cmd_bind_index_buffer(command_buffer, ib, 0, vk::IndexType::UINT32);
                    last_index_buffer = ib;
                }

                self.device.cmd_bind_descriptor_sets(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    last_layout,
                    1,
                    &[dub_manager.descriptor_set()],
                    &[dub_manager.get_offset(object.shadow_dub_index()) as u32],
                );
                // Cutout casters sample alpha: bind texture (set 2) + material
                // params (set 3) so the depth frag can discard cutout texels.
                if cutout {
                    self.device.cmd_bind_descriptor_sets(
                        command_buffer,
                        vk::PipelineBindPoint::GRAPHICS,
                        last_layout,
                        2,
                        &[
                            dub_manager.texture_set(object),
                            dub_manager.material_descriptor_set(object.material()),
                        ],
                        &[],
                    );
                }
                self.device.cmd_draw_indexed(
                    command_buffer,
                    index_buffer.element_count(),
                    1,
                    0,
                    0,
                    0,
                );
            }

            self.device.cmd_end_render_pass(command_buffer);
        }
    }

    /// Bind the per-frame descriptor set (set = 0) exactly once for the
    /// upcoming buckets, using the first available material's pipeline
    /// layout. Set 0 has no dynamic offset and every pipeline layout
    /// produced by `DescriptorManager` uses the same layout for set 0,
    /// so this binding stays valid for every subsequent pipeline /
    /// descriptor-set bind in the same command buffer (Vulkan §14.2.2
    /// "Pipeline Layout Compatibility for set 0").
    ///
    /// If every bucket is empty we skip the bind entirely — there's
    /// nothing to draw and no pipeline layout to borrow.
    pub(super) fn bind_per_frame_set_if_any(
        &mut self,
        command_buffer: vk::CommandBuffer,
        per_frame_descriptor_set: vk::DescriptorSet,
        opaque: &[Rc<VulkanRenderObject>],
        cutout: &[Rc<VulkanRenderObject>],
        transparent: &[Rc<VulkanRenderObject>],
    ) {
        Self::bind_scene_set(
            &self.device,
            &mut self.pipeline_manager,
            command_buffer,
            per_frame_descriptor_set,
            [opaque, cutout, transparent],
        );
    }

    pub(super) fn bind_scene_set(
        device: &super::device::Device,
        pipelines: &mut super::pipeline_manager::PipelineManager,
        command_buffer: vk::CommandBuffer,
        per_frame_descriptor_set: vk::DescriptorSet,
        [opaque, cutout, transparent]: [&[Rc<VulkanRenderObject>]; 3],
    ) {
        let first = opaque
            .first()
            .or_else(|| cutout.first())
            .or_else(|| transparent.first());
        let Some(obj) = first else {
            return;
        };
        // Make sure the pipeline (and therefore its pipeline_layout)
        // exists before we borrow its layout for the set-0 bind.
        let pipeline = pipelines.create_pipeline_if_not_exist(obj.material());
        let layout = pipeline.pipeline_layout().vk_pipeline_layout();
        device.cmd_bind_descriptor_sets(
            command_buffer,
            vk::PipelineBindPoint::GRAPHICS,
            layout,
            0,
            &[per_frame_descriptor_set],
            &[],
        );
    }

    pub(super) fn draw_bucket_grouped(
        &mut self,
        command_buffer: vk::CommandBuffer,
        objects: &[Rc<VulkanRenderObject>],
        dub_manager: &DrawFrame,
    ) {
        // Opaque and cutout buckets are pre-sorted by `(MaterialKey,
        // material_ptr)` in `FrameScratch::bucketize_visible`, so a single
        // zero-allocation linear pass minimizes both pipeline and Set-3
        // material-params rebinds without allocating temporary HashMaps/Vecs.
        self.draw_bucket_slice(command_buffer, objects, dub_manager);
    }

    pub(super) fn draw_bucket_ordered(
        &mut self,
        command_buffer: vk::CommandBuffer,
        objects: &[Rc<VulkanRenderObject>],
        dub_manager: &DrawFrame,
    ) {
        // Preserve caller-supplied back-to-front order for translucent
        // geometry, consolidating consecutive identical pipelines/materials.
        self.draw_bucket_slice(command_buffer, objects, dub_manager);
    }

    /// Zero-allocation inner-loop draw helper. Assumes set 0 (per-frame) has
    /// already been bound by `bind_per_frame_set_if_any` and remains valid for
    /// the whole render pass.
    ///
    /// Rebind cadence:
    ///   - **Pipeline**: only when `MaterialKey` changes.
    ///   - **Set 3** (per-material UBO): only when the `VulkanMaterial`
    ///     pointer changes (or right after a pipeline change).
    ///   - **Sets 1 + 2** (dub + per-object): bound together every draw with
    ///     `firstSet = 1`, `descriptorSetCount = 2` and the dub's dynamic
    ///     offset.
    ///   - **Vertex / index buffers**: skipped when the previous object used
    ///     the same `vk::Buffer` handle.
    fn draw_bucket_slice(
        &mut self,
        command_buffer: vk::CommandBuffer,
        objects: &[Rc<VulkanRenderObject>],
        dub_manager: &DrawFrame,
    ) {
        Self::draw_bucket(
            &self.device,
            &mut self.pipeline_manager,
            command_buffer,
            objects.iter(),
            dub_manager,
        );
    }

    pub(super) fn draw_bucket<'a>(
        device: &super::device::Device,
        pipelines: &mut super::pipeline_manager::PipelineManager,
        command_buffer: vk::CommandBuffer,
        objects: impl Iterator<Item = &'a Rc<VulkanRenderObject>>,
        dub_manager: &DrawFrame,
    ) {
        let mut last_key = None;
        let mut pipeline_layout = vk::PipelineLayout::null();
        let mut last_material_ptr: *const super::material::VulkanMaterial = std::ptr::null();
        let mut last_vertex_buffer: vk::Buffer = vk::Buffer::null();
        let mut last_index_buffer: vk::Buffer = vk::Buffer::null();

        for object in objects {
            let object_material = object.material();
            let key = pipelines.pipeline_key(object_material);
            if Some(key) != last_key {
                let pipeline = pipelines.create_pipeline_if_not_exist(object_material);
                pipeline_layout = pipeline.pipeline_layout().vk_pipeline_layout();
                device.cmd_bind_pipeline(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline.vk_pipeline(),
                );
                last_key = Some(key);
                last_material_ptr = std::ptr::null();
            }

            let index_buffer = object.index_buffer();
            let vb = dub_manager.vertex_buffer(object);
            let ib = index_buffer.vk_buffer();
            if vb != last_vertex_buffer {
                device.cmd_bind_vertex_buffers(command_buffer, 0, &[vb], &[0]);
                last_vertex_buffer = vb;
            }
            if ib != last_index_buffer {
                device.cmd_bind_index_buffer(command_buffer, ib, 0, vk::IndexType::UINT32);
                last_index_buffer = ib;
            }

            let object_material_ptr = object_material as *const super::material::VulkanMaterial;
            if object_material_ptr != last_material_ptr {
                device.cmd_bind_descriptor_sets(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline_layout,
                    3,
                    &[dub_manager.material_descriptor_set(object_material)],
                    &[],
                );
                last_material_ptr = object_material_ptr;
            }

            device.cmd_bind_descriptor_sets(
                command_buffer,
                vk::PipelineBindPoint::GRAPHICS,
                pipeline_layout,
                1,
                &[
                    dub_manager.descriptor_set(),
                    dub_manager.texture_set(object),
                ],
                &[dub_manager.get_offset(object.dub_index()) as u32],
            );
            device.cmd_draw_indexed(command_buffer, index_buffer.element_count(), 1, 0, 0, 0);
        }

        let _ = last_material_ptr;
    }
}
