use std::rc::Rc;

use ash::vk;

use super::draw_frame::DrawFrame;
use super::material::StageZeroAddressState;
use super::pal4_shadow_receiver::ProjectedBindings;
use super::pipeline::SkinAlphaPass;
use super::render_object::VulkanRenderObject;
use super::swapchain::SwapChain;

impl SwapChain {
    /// Record a single directional shadow cascade depth pass for the exact
    /// caster slice requested by a compiled [`crate::rendering::FramePlan`].
    pub(super) fn record_shadow_cascade_range(
        &mut self,
        command_buffer: vk::CommandBuffer,
        per_frame_descriptor_set: vk::DescriptorSet,
        cascade: usize,
        casters: &[Rc<VulkanRenderObject>],
        dub_manager: &DrawFrame,
        tile_size: u32,
    ) -> ash::prelude::VkResult<()> {
        Self::record_directional_shadow(
            &self.device,
            &self.shadow_map,
            &self.descriptor_manager,
            command_buffer,
            per_frame_descriptor_set,
            cascade,
            casters,
            dub_manager,
            tile_size,
        )
    }

    pub(super) fn record_directional_shadow(
        device: &super::device::Device,
        shadow: &super::shadow_map::ShadowMap,
        descriptor_manager: &super::descriptor_managers::DescriptorManager,
        command_buffer: vk::CommandBuffer,
        per_frame_descriptor_set: vk::DescriptorSet,
        cascade: usize,
        casters: &[Rc<VulkanRenderObject>],
        dub_manager: &DrawFrame,
        tile_size: u32,
    ) -> ash::prelude::VkResult<()> {
        let clear_values = [vk::ClearValue {
            depth_stencil: vk::ClearDepthStencilValue {
                depth: 1.0,
                stencil: 0,
            },
        }];

        let (viewport, scissor) = super::shadow_map::shadow_raster(tile_size);
        let begin_info = vk::RenderPassBeginInfo::default()
            .render_pass(shadow.render_pass())
            .framebuffer(shadow.framebuffer(cascade))
            .render_area(scissor)
            .clear_values(&clear_values);
        device.cmd_begin_render_pass(command_buffer, &begin_info, vk::SubpassContents::INLINE);

        unsafe {
            let device = device.vk_device();
            device.cmd_set_viewport(command_buffer, 0, &[viewport]);
            device.cmd_set_scissor(command_buffer, 0, &[scissor]);
        }
        let mut last_program: Option<crate::rendering::ProgramSpec> = None;
        let mut last_texture_count = None;
        let mut last_first_joint = false;
        let mut last_layout = vk::PipelineLayout::null();
        let mut last_vertex_buffer = vk::Buffer::null();
        let mut last_index_buffer = vk::Buffer::null();
        let cascade_bytes = (cascade as u32).to_ne_bytes();

        for object in casters {
            let material = object.material();
            let program = material.program_spec();
            let cutout = material.shadow_samples_alpha();
            let texture_count = cutout.then(|| material.textures().len());
            let gpu_skin = dub_manager.first_joint_shadow(object);
            let first_joint = gpu_skin.is_some();
            if last_program != Some(program)
                || last_texture_count != texture_count
                || last_first_joint != first_joint
            {
                let texture_layout = texture_count
                    .map(|_| {
                        descriptor_manager
                            .try_get_vk_descriptor_set_layouts(material)
                            .map(|layouts| layouts[2])
                    })
                    .transpose()?;
                let pipeline = shadow.pipeline_for(
                    program,
                    texture_layout,
                    descriptor_manager,
                    first_joint,
                )?;
                device.cmd_bind_pipeline(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline.vk_pipeline(),
                );
                last_layout = pipeline.vk_layout();
                last_program = Some(program);
                last_texture_count = texture_count;
                last_first_joint = first_joint;

                // Bind set 0 and the cascade under the active pipeline layout.
                device.cmd_bind_descriptor_sets(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    last_layout,
                    0,
                    &[per_frame_descriptor_set],
                    &[],
                );
                device.cmd_push_constants(
                    command_buffer,
                    last_layout,
                    vk::ShaderStageFlags::VERTEX,
                    0,
                    &cascade_bytes,
                );
            }

            let index_buffer = object.index_buffer();
            let (vb, models) = if let Some((vertices, [base, count], set)) = gpu_skin {
                let mut palette = [0; 8];
                palette[..4].copy_from_slice(&base.to_ne_bytes());
                palette[4..].copy_from_slice(&count.to_ne_bytes());
                device.cmd_push_constants(
                    command_buffer,
                    last_layout,
                    vk::ShaderStageFlags::VERTEX,
                    4,
                    &palette,
                );
                (vertices, set)
            } else {
                (
                    dub_manager.shadow_vertex_buffer(object),
                    dub_manager.descriptor_set(),
                )
            };
            let ib = index_buffer.vk_buffer();
            if vb != last_vertex_buffer {
                device.cmd_bind_vertex_buffers(command_buffer, 0, &[vb], &[0]);
                last_vertex_buffer = vb;
            }
            if ib != last_index_buffer {
                device.cmd_bind_index_buffer(command_buffer, ib, 0, vk::IndexType::UINT32);
                last_index_buffer = ib;
            }

            device.cmd_bind_descriptor_sets(
                command_buffer,
                vk::PipelineBindPoint::GRAPHICS,
                last_layout,
                1,
                &[models],
                &[dub_manager.get_offset(object.shadow_dub_index()) as u32],
            );
            // Cutout casters sample alpha: bind texture (set 2) + material
            // params (set 3) so the depth frag can discard cutout texels.
            if cutout {
                device.cmd_bind_descriptor_sets(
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
            device.cmd_draw_indexed(command_buffer, object.active_index_count(), 1, 0, 0, 0);
        }

        device.cmd_end_render_pass(command_buffer);
        Ok(())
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
    pub(super) fn bind_scene_set(
        device: &super::device::Device,
        pipelines: &mut super::pipeline_manager::PipelineManager,
        command_buffer: vk::CommandBuffer,
        per_frame_descriptor_set: vk::DescriptorSet,
        [opaque, cutout, transparent]: [&[Rc<VulkanRenderObject>]; 3],
    ) -> ash::prelude::VkResult<()> {
        let first = opaque
            .first()
            .or_else(|| cutout.first())
            .or_else(|| transparent.first());
        let Some(obj) = first else {
            return Ok(());
        };
        // Make sure the pipeline (and therefore its pipeline_layout)
        // exists before we borrow its layout for the set-0 bind.
        let pipeline = pipelines.create_pipeline_if_not_exist(obj.material())?;
        let layout = pipeline.pipeline_layout().vk_pipeline_layout();
        device.cmd_bind_descriptor_sets(
            command_buffer,
            vk::PipelineBindPoint::GRAPHICS,
            layout,
            0,
            &[per_frame_descriptor_set],
            &[],
        );
        Ok(())
    }

    /// Draw helper. Assumes set 0 (per-frame) has
    /// already been bound by `bind_scene_set` and remains valid for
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
    pub(super) fn draw_bucket<'a>(
        device: &super::device::Device,
        pipelines: &mut super::pipeline_manager::PipelineManager,
        command_buffer: vk::CommandBuffer,
        objects: impl Iterator<Item = &'a Rc<VulkanRenderObject>>,
        dub_manager: &DrawFrame,
    ) -> ash::prelude::VkResult<()> {
        Self::draw_bucket_impl(
            device,
            pipelines,
            command_buffer,
            objects,
            dub_manager,
            true,
            None,
            None,
            |_| None,
            |_, _, _, _| {},
        )?;
        Ok(())
    }

    pub(super) fn draw_reflection_bucket<'a>(
        device: &super::device::Device,
        pipelines: &mut super::pipeline_manager::PipelineManager,
        command_buffer: vk::CommandBuffer,
        objects: impl Iterator<Item = &'a Rc<VulkanRenderObject>>,
        dub_manager: &DrawFrame,
        on_draw: impl FnMut(&'a Rc<VulkanRenderObject>, &super::material::VulkanMaterial, bool, u32),
    ) -> ash::prelude::VkResult<()> {
        Self::draw_bucket_impl(
            device,
            pipelines,
            command_buffer,
            objects,
            dub_manager,
            true,
            None,
            None,
            |ptr| {
                dub_manager
                    .mirror_immediate_alpha
                    .iter()
                    .find_map(|&(object, pass)| (object == ptr).then_some(pass))
                    .or_else(|| {
                        dub_manager
                            .mirror_untested_alpha_heads
                            .contains(&ptr)
                            .then_some(SkinAlphaPass::UntestedDepthWrite)
                    })
            },
            on_draw,
        )?;
        Ok(())
    }

    pub(super) fn draw_main_bucket<'a>(
        device: &super::device::Device,
        pipelines: &mut super::pipeline_manager::PipelineManager,
        command_buffer: vk::CommandBuffer,
        objects: impl Iterator<Item = &'a Rc<VulkanRenderObject>>,
        dub_manager: &DrawFrame,
        addressing: &mut StageZeroAddressState,
        projected: Option<&ProjectedBindings<'_>>,
    ) -> ash::prelude::VkResult<()> {
        Self::draw_bucket_impl(
            device,
            pipelines,
            command_buffer,
            objects,
            dub_manager,
            true,
            Some(addressing),
            projected,
            |ptr| {
                dub_manager
                    .main_immediate_alpha
                    .iter()
                    .find_map(|&(object, reference)| {
                        (object == ptr).then_some(SkinAlphaPass::Immediate(reference))
                    })
                    .or_else(|| {
                        dub_manager
                            .untested_alpha_heads
                            .contains(&ptr)
                            .then_some(SkinAlphaPass::UntestedDepthWrite)
                    })
            },
            |_, _, _, _| {},
        )?;
        Ok(())
    }

    pub(super) fn draw_base_bucket<'a>(
        device: &super::device::Device,
        pipelines: &mut super::pipeline_manager::PipelineManager,
        command_buffer: vk::CommandBuffer,
        objects: impl Iterator<Item = &'a Rc<VulkanRenderObject>>,
        dub_manager: &DrawFrame,
    ) -> ash::prelude::VkResult<()> {
        Self::draw_bucket_impl(
            device,
            pipelines,
            command_buffer,
            objects,
            dub_manager,
            false,
            None,
            None,
            |_| None,
            |_, _, _, _| {},
        )?;
        Ok(())
    }

    fn draw_bucket_impl<'a>(
        device: &super::device::Device,
        pipelines: &mut super::pipeline_manager::PipelineManager,
        command_buffer: vk::CommandBuffer,
        objects: impl Iterator<Item = &'a Rc<VulkanRenderObject>>,
        dub_manager: &DrawFrame,
        color: bool,
        mut addressing: Option<&mut StageZeroAddressState>,
        projected: Option<&ProjectedBindings<'_>>,
        alpha_override: impl Fn(*const VulkanRenderObject) -> Option<SkinAlphaPass>,
        mut on_draw: impl FnMut(&'a Rc<VulkanRenderObject>, &super::material::VulkanMaterial, bool, u32),
    ) -> ash::prelude::VkResult<()> {
        let mut last_key = None;
        let mut pipeline_layout = vk::PipelineLayout::null();
        let mut last_material_ptr: *const super::material::VulkanMaterial = std::ptr::null();
        let mut last_vertex_buffer: vk::Buffer = vk::Buffer::null();
        let mut last_index_buffer: vk::Buffer = vk::Buffer::null();
        let mut perf_counts = crate::perf::enabled().then_some((0, 0));

        let mut draw = |pipelines: &mut super::pipeline_manager::PipelineManager,
                        object: &'a Rc<VulkanRenderObject>,
                        object_material: &'a super::material::VulkanMaterial,
                        texture_set: vk::DescriptorSet,
                        split_tail: bool|
         -> ash::prelude::VkResult<()> {
            let texture_set = match addressing.as_deref_mut() {
                Some(state) => object_material.resolve_stage_zero_set(state, texture_set),
                None => texture_set,
            };
            let binding = projected.and_then(|map| map.get(&Rc::as_ptr(object)).copied());
            let replacement = binding.and_then(|binding| {
                binding
                    .program(object_material.program_spec().desc().key())
                    .map(|program| (binding, program))
            });
            let (vb, models, weighted) = dub_manager.color_draw_buffers(object);
            let alpha_override = (!split_tail && replacement.is_none())
                .then(|| alpha_override(Rc::as_ptr(object)))
                .flatten();
            let key = (
                pipelines.pipeline_key(object_material, split_tail, weighted, alpha_override),
                replacement.map(|(_, program)| program.key()),
            );
            if Some(key) != last_key {
                let pipeline = if let Some((binding, program)) = replacement {
                    pipelines.pipeline_for_projected_draw(
                        object_material,
                        split_tail,
                        weighted,
                        program,
                        binding.layout,
                    )?
                } else {
                    pipelines.pipeline_for_draw(
                        object_material,
                        split_tail,
                        weighted,
                        alpha_override,
                    )?
                };
                pipeline_layout = pipeline.pipeline_layout().vk_pipeline_layout();
                device.cmd_bind_pipeline(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline.vk_pipeline(),
                );
                if let Some((_, binds)) = &mut perf_counts {
                    *binds += 1;
                }
                last_key = Some(key);
                last_material_ptr = std::ptr::null();
            }

            let index_buffer = object.index_buffer();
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
                &[models, texture_set],
                &[dub_manager.get_offset(object.dub_index()) as u32],
            );
            if let Some((binding, _)) = replacement {
                device.cmd_bind_descriptor_sets(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline_layout,
                    4,
                    &[binding.set],
                    &[],
                );
            }
            let index_count = object.active_index_count();
            device.cmd_draw_indexed(command_buffer, index_count, 1, 0, 0, 0);
            if let Some((draws, _)) = &mut perf_counts {
                *draws += 1;
            }
            on_draw(object, object_material, split_tail, index_count);
            Ok(())
        };

        use super::material::VulkanMaterial;
        use super::pipeline_manager::PipelineManager;

        type CoverageDraw<'a> = (
            &'a Rc<VulkanRenderObject>,
            &'a VulkanMaterial,
            vk::DescriptorSet,
        );
        type EffectBatch<'a> = ((crate::rendering::ProgramKey, u8), Vec<CoverageDraw<'a>>);
        let mut batches: Vec<EffectBatch<'a>> = Vec::new();
        let finish = |draw: &mut dyn FnMut(
            &mut super::pipeline_manager::PipelineManager,
            &'a Rc<VulkanRenderObject>,
            &'a super::material::VulkanMaterial,
            vk::DescriptorSet,
            bool,
        ) -> ash::prelude::VkResult<()>,
                      pipelines: &mut super::pipeline_manager::PipelineManager,
                      object: &'a Rc<VulkanRenderObject>|
         -> ash::prelude::VkResult<()> {
            if let Some((material, set)) = object.follow_up().filter(|_| color) {
                draw(pipelines, object, material.as_ref(), *set, false)?;
            }
            dub_manager.record_uv_draw(object.material_rc());
            Ok(())
        };
        let flush = |draw: &mut dyn FnMut(
            &mut PipelineManager,
            &'a Rc<VulkanRenderObject>,
            &'a VulkanMaterial,
            vk::DescriptorSet,
            bool,
        ) -> ash::prelude::VkResult<()>,
                     pipelines: &mut PipelineManager,
                     batches: &mut Vec<EffectBatch<'a>>|
         -> ash::prelude::VkResult<()> {
            for (_, batch) in batches.drain(..) {
                for &(object, material, set) in &batch {
                    draw(pipelines, object, material, set, false)?;
                }
                for (object, material, set) in batch {
                    draw(pipelines, object, material, set, true)?;
                    finish(draw, pipelines, object)?;
                }
            }
            Ok(())
        };
        for object in objects {
            let base = object.material();
            let texture_set = dub_manager.texture_set(object);
            if let Some(reference) = pipelines.strict_alpha_coverage(base) {
                // Effect identity is independent of texture and fixed-function pipeline variants.
                // Keep the first-seen effect order and never cross a non-split draw or draw range.
                let key = (base.program_spec().key(), reference);
                let entry = (object, base, texture_set);
                if let Some((_, batch)) = batches.iter_mut().find(|(effect, _)| *effect == key) {
                    batch.push(entry);
                } else {
                    batches.push((key, vec![entry]));
                }
                continue;
            }
            flush(&mut draw, pipelines, &mut batches)?;
            draw(pipelines, object, base, texture_set, false)?;
            if pipelines.has_inline_alpha_tail(base) {
                draw(pipelines, object, base, texture_set, true)?;
            }
            finish(&mut draw, pipelines, object)?;
        }
        flush(&mut draw, pipelines, &mut batches)?;
        if let Some((draws, binds)) = perf_counts {
            crate::perf::count("vulkan.bucket_record.indexed_draws", draws);
            crate::perf::count("vulkan.bucket_record.pipeline_binds", binds);
        }
        Ok(())
    }
}
