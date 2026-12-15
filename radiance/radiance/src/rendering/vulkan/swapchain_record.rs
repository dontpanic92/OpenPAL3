use std::rc::Rc;

use ash::vk;

use super::draw_frame::DrawFrame;
use super::render_object::VulkanRenderObject;
use super::swapchain::SwapChain;
use crate::rendering::MaterialKey;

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
        for cascade in 0..super::shadow_map::CASCADE_COUNT {
            let begin_info = vk::RenderPassBeginInfo::default()
                .render_pass(shadow.render_pass())
                .framebuffer(shadow.framebuffer(cascade))
                .render_area(
                    vk::Rect2D::default()
                        .offset(vk::Offset2D::default().x(0).y(0))
                        .extent(shadow.extent()),
                )
                .clear_values(&clear_values);
            self.device.cmd_begin_render_pass(
                command_buffer,
                &begin_info,
                vk::SubpassContents::INLINE,
            );

            // Viewport/scissor are static in the shadow pipeline, so we don't
            // call `cmd_set_viewport` here.
            let mut last_program: Option<crate::rendering::ShaderProgram> = None;
            let mut last_cutout: Option<bool> = None;
            let mut last_layout = vk::PipelineLayout::null();
            let mut last_vertex_buffer = vk::Buffer::null();
            let mut last_index_buffer = vk::Buffer::null();
            let cascade_bytes = (cascade as u32).to_ne_bytes();

            for object in shadow_casters[cascade].iter() {
                let program = object.material().key().program;
                let cutout = object.material().key().blend
                    == crate::rendering::material::BlendMode::AlphaTest
                    || object.material().params().casts_shadow;
                if last_program != Some(program) || last_cutout != Some(cutout) {
                    let pipeline = shadow.pipeline_for(program, cutout, &descriptor_manager);
                    self.device.cmd_bind_pipeline(
                        command_buffer,
                        vk::PipelineBindPoint::GRAPHICS,
                        pipeline.vk_pipeline(),
                    );
                    last_layout = pipeline.vk_layout();
                    last_program = Some(program);
                    last_cutout = Some(cutout);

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
                            object.vk_descriptor_set(),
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
        let first = opaque
            .first()
            .or_else(|| cutout.first())
            .or_else(|| transparent.first());
        let Some(obj) = first else {
            return;
        };
        // Make sure the pipeline (and therefore its pipeline_layout)
        // exists before we borrow its layout for the set-0 bind.
        self.pipeline_manager
            .create_pipeline_if_not_exist(obj.material());
        let pipeline = self.pipeline_manager.get_pipeline(obj.material().key());
        let layout = pipeline.pipeline_layout().vk_pipeline_layout();
        self.device.cmd_bind_descriptor_sets(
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
        let mut material_index: std::collections::HashMap<MaterialKey, usize> =
            std::collections::HashMap::new();
        let mut materials: Vec<*const super::material::VulkanMaterial> = vec![];
        let mut groups: Vec<Vec<Rc<VulkanRenderObject>>> = vec![];
        for obj in objects {
            let key = *obj.material().key();
            if let Some(&idx) = material_index.get(&key) {
                groups[idx].push(obj.clone());
            } else {
                material_index.insert(key, materials.len());
                self.pipeline_manager
                    .create_pipeline_if_not_exist(obj.material());
                materials.push(obj.material() as *const _);
                groups.push(vec![obj.clone()]);
            }
        }
        self.draw_groups(command_buffer, &materials, &groups, dub_manager);
    }

    pub(super) fn draw_bucket_ordered(
        &mut self,
        command_buffer: vk::CommandBuffer,
        objects: &[Rc<VulkanRenderObject>],
        dub_manager: &DrawFrame,
    ) {
        // Preserve caller-supplied order; only consolidate consecutive
        // objects that share a MaterialKey. Required for back-to-front
        // correctness on translucent geometry.
        let mut materials: Vec<*const super::material::VulkanMaterial> = vec![];
        let mut groups: Vec<Vec<Rc<VulkanRenderObject>>> = vec![];
        let mut last_key: Option<MaterialKey> = None;
        for obj in objects {
            let key = *obj.material().key();
            if Some(key) != last_key {
                self.pipeline_manager
                    .create_pipeline_if_not_exist(obj.material());
                materials.push(obj.material() as *const _);
                groups.push(vec![obj.clone()]);
                last_key = Some(key);
            } else {
                groups.last_mut().unwrap().push(obj.clone());
            }
        }
        self.draw_groups(command_buffer, &materials, &groups, dub_manager);
    }

    /// Inner-loop draw helper. Assumes set 0 (per-frame) has already
    /// been bound by `bind_per_frame_set_if_any` and remains valid for
    /// the whole render pass.
    ///
    /// Rebind cadence:
    ///   - **Pipeline**: once per group (each group shares one
    ///     `MaterialKey` ⇒ one pipeline).
    ///   - **Set 3** (per-material UBO): only when the
    ///     `VulkanMaterial` pointer changes inside a group. Multiple
    ///     distinct materials can share the same `MaterialKey`
    ///     (PAL4 water UV animation forces unique materials per
    ///     animated object via `make_unique`), so we re-bind set 3
    ///     against this object's own material.
    ///   - **Sets 1 + 2** (dub + per-object): bound together every
    ///     draw with `firstSet = 1`, `descriptorSetCount = 2` and the
    ///     dub's dynamic offset. Set 1's descriptor type is
    ///     `UNIFORM_BUFFER_DYNAMIC` so the offset must be supplied
    ///     per draw.
    ///   - **Vertex / index buffers**: skipped when the previous
    ///     object used the same `vk::Buffer` handle.
    fn draw_groups(
        &mut self,
        command_buffer: vk::CommandBuffer,
        materials: &[*const super::material::VulkanMaterial],
        groups: &[Vec<Rc<VulkanRenderObject>>],
        dub_manager: &DrawFrame,
    ) {
        let mut last_material_ptr: *const super::material::VulkanMaterial = std::ptr::null();
        let mut last_vertex_buffer: vk::Buffer = vk::Buffer::null();
        let mut last_index_buffer: vk::Buffer = vk::Buffer::null();

        for (index, object_group) in groups.iter().enumerate() {
            // SAFETY: each pointer originates from `obj.material()` whose
            // lifetime is bound to `objects` (still on the stack of the
            // caller's `record_command_buffers` invocation).
            let group_material = unsafe { &*materials[index] };
            let pipeline = self.pipeline_manager.get_pipeline(group_material.key());
            let pipeline_layout = pipeline.pipeline_layout().vk_pipeline_layout();

            self.device.cmd_bind_pipeline(
                command_buffer,
                vk::PipelineBindPoint::GRAPHICS,
                pipeline.vk_pipeline(),
            );

            // A new pipeline can disturb sets 2/3 bound under a previous
            // pipeline layout if its set-2 layout differs. We always
            // rebind set 2 + set 3 below for the first object of the
            // group, so just clear the trackers.
            last_material_ptr = std::ptr::null();

            for object in object_group {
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

                // `MaterialKey`-grouping above only consolidates pipeline
                // state (program/blend/depth/cull). Multiple distinct
                // materials with the same key share a group — they share
                // the pipeline but each still owns its own per-material
                // UBO (tint / alpha_ref / uv_xform). Read the per-material
                // descriptor from THIS object's material, not the group's
                // representative, otherwise runtime per-material mutations
                // (e.g. PAL4 water UV animation) silently leak onto every
                // other render object sharing the key — typically every
                // textured opaque mesh in the scene.
                let object_material = object.material();
                let object_material_ptr = object_material as *const super::material::VulkanMaterial;
                if object_material_ptr != last_material_ptr {
                    self.device.cmd_bind_descriptor_sets(
                        command_buffer,
                        vk::PipelineBindPoint::GRAPHICS,
                        pipeline_layout,
                        3,
                        &[dub_manager.material_descriptor_set(object_material)],
                        &[],
                    );
                    last_material_ptr = object_material_ptr;
                }

                self.device.cmd_bind_descriptor_sets(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline_layout,
                    1,
                    &[dub_manager.descriptor_set(), object.vk_descriptor_set()],
                    &[dub_manager.get_offset(object.dub_index()) as u32],
                );
                self.device.cmd_draw_indexed(
                    command_buffer,
                    index_buffer.element_count(),
                    1,
                    0,
                    0,
                    0,
                );
            }
        }

        // Suppress unused warning when no draws happened.
        let _ = last_material_ptr;
    }
}
