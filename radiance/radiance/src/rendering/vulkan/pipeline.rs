use super::{
    device::Device, pipeline_layout::PipelineLayout, render_pass::RenderPass, shader::VulkanShader,
};
use crate::rendering::vulkan::descriptor_managers::DescriptorManager;
use crate::rendering::vulkan::material::VulkanMaterial;
use crate::rendering::{BlendMode, CullMode, DepthMode, MaterialKey, ProgramDesc, ProgramSpec};
use ash::vk;
use std::ffi::CString;
use std::rc::Rc;

pub struct Pipeline {
    device: Rc<Device>,
    pipeline: vk::Pipeline,
    pipeline_layout: PipelineLayout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum SkinAlphaPass {
    Unsplit,
    DepthWrite(u8),
    UntestedDepthWrite,
    Immediate(Option<u8>),
    ImmediateLegacyAlpha,
    ImmediateUntestedLegacyBlend,
    DepthRead(u8),
    StrictCoverage(u8),
    StrictBlend(u8),
}

impl Pipeline {
    pub(super) fn new(
        device: Rc<Device>,
        descriptor_manager: &DescriptorManager,
        render_pass: &RenderPass,
        material: &VulkanMaterial,
        extent: vk::Extent2D,
        scatter_source: bool,
        water_mask: bool,
        skin_alpha_pass: SkinAlphaPass,
        weighted: bool,
        projected: Option<(&'static ProgramDesc, vk::DescriptorSetLayout)>,
    ) -> ash::prelude::VkResult<Self> {
        let mut base_layouts = descriptor_manager.try_get_vk_descriptor_set_layouts(material)?;
        if weighted {
            base_layouts[1] = descriptor_manager.dub_descriptor_manager().shadow_layout();
        }
        let mut projected_layouts = [vk::DescriptorSetLayout::null(); 5];
        let projected_shader = if let Some((program, layout)) = projected {
            if program.vertex_components != material.program_spec().desc().vertex_components {
                log::error!(
                    "projected receiver '{}' does not match the mesh vertex layout",
                    program.id
                );
                return Err(vk::Result::ERROR_INITIALIZATION_FAILED);
            }
            projected_layouts[..4].copy_from_slice(&base_layouts);
            projected_layouts[4] = layout;
            Some(
                VulkanShader::from_desc(program, device.clone()).map_err(|error| {
                    log::error!("create projected receiver shader '{}': {error}", program.id);
                    error
                        .downcast_ref::<vk::Result>()
                        .copied()
                        .unwrap_or(vk::Result::ERROR_INITIALIZATION_FAILED)
                })?,
            )
        } else {
            None
        };
        let layouts = if projected.is_some() {
            &projected_layouts[..]
        } else {
            &base_layouts[..]
        };
        let pipeline_layout = PipelineLayout::new(device.clone(), layouts)?;
        let mut key = *material.key();
        key.depth = match skin_alpha_pass {
            SkinAlphaPass::Unsplit => key.depth,
            SkinAlphaPass::DepthWrite(_)
            | SkinAlphaPass::UntestedDepthWrite
            | SkinAlphaPass::Immediate(_)
            | SkinAlphaPass::ImmediateLegacyAlpha
            | SkinAlphaPass::ImmediateUntestedLegacyBlend => DepthMode::TestWriteLessEqual,
            SkinAlphaPass::DepthRead(_) => DepthMode::TestOnlyLessEqual,
            SkinAlphaPass::StrictCoverage(_) => DepthMode::TestWrite,
            SkinAlphaPass::StrictBlend(_) => DepthMode::TestOnly,
        };
        if matches!(skin_alpha_pass, SkinAlphaPass::StrictCoverage(_)) {
            key.blend = BlendMode::Opaque;
        } else if matches!(skin_alpha_pass, SkinAlphaPass::Immediate(_)) {
            key.blend = BlendMode::AlphaBlend;
        }
        let program = projected.map_or_else(
            || material.program_spec(),
            |(program, _)| ProgramSpec(program),
        );
        log::debug!(
            "[PIPE] Pipeline::new material='{}' program='{}' vertex={:?} key={:?} alpha_pass={:?} scatter={} water_mask={} weighted={}",
            material.debug_name(),
            program.desc().id,
            program.desc().vertex_components,
            key,
            skin_alpha_pass,
            scatter_source,
            water_mask,
            weighted,
        );
        let pipeline = Self::create_pipeline(
            &device,
            render_pass.vk_render_pass(),
            pipeline_layout.vk_pipeline_layout(),
            &extent,
            projected_shader
                .as_ref()
                .unwrap_or_else(|| material.shader()),
            &key,
            program,
            scatter_source,
            water_mask,
            super::water_reflection::is_harbor_water(material),
            skin_alpha_pass,
            weighted,
        )
        .map_err(|error| {
            log::error!(
                "create graphics pipeline for '{}': {error}",
                program.desc().id
            );
            error
        })?;

        Ok(Self {
            device,
            pipeline: pipeline[0],
            pipeline_layout,
        })
    }

    pub fn pipeline_layout(&self) -> &PipelineLayout {
        &self.pipeline_layout
    }

    pub fn vk_pipeline(&self) -> vk::Pipeline {
        self.pipeline
    }

    fn create_pipeline(
        device: &Rc<Device>,
        render_pass: vk::RenderPass,
        layout: vk::PipelineLayout,
        extent: &vk::Extent2D,
        shader: &VulkanShader,
        key: &MaterialKey,
        program_spec: crate::rendering::ProgramSpec,
        scatter_source: bool,
        water_mask: bool,
        harbor_water: bool,
        skin_alpha_pass: SkinAlphaPass,
        weighted: bool,
    ) -> ash::prelude::VkResult<Vec<vk::Pipeline>> {
        let entry_point = CString::new("main").unwrap();

        // Engine-owned specialization IDs:
        //   0 -> ALPHA_TEST, 1 -> ALPHA_BLEND, 7 -> SKYBOX,
        //   8 -> WATER_MASK, 9 -> SKIN_ALPHA_REF.
        // Any custom specialization constants declared on `ProgramDesc` are
        // appended dynamically so game programs may use arbitrary non-reserved IDs.
        let alpha_blend = key.blend == BlendMode::AlphaBlend;
        let depth_writing_blend = alpha_blend && key.depth == DepthMode::TestWriteLessEqual;
        let alpha_test_value = u32::from(
            (key.blend == BlendMode::AlphaTest || depth_writing_blend)
                && !matches!(
                    skin_alpha_pass,
                    SkinAlphaPass::UntestedDepthWrite
                        | SkinAlphaPass::Immediate(None)
                        | SkinAlphaPass::ImmediateUntestedLegacyBlend
                ),
        );
        let alpha_blend_value = u32::from(alpha_blend);
        let skin_alpha_ref = match skin_alpha_pass {
            SkinAlphaPass::Unsplit | SkinAlphaPass::ImmediateLegacyAlpha => 0,
            SkinAlphaPass::UntestedDepthWrite => 256,
            // Separate immediate overrides from the split references: the
            // bump shader does not participate in split alpha testing.
            SkinAlphaPass::Immediate(reference) => 512 + reference.map_or(256, i32::from),
            SkinAlphaPass::ImmediateUntestedLegacyBlend => 768,
            SkinAlphaPass::DepthWrite(reference) | SkinAlphaPass::StrictCoverage(reference) => {
                i32::from(reference)
            }
            SkinAlphaPass::DepthRead(reference) | SkinAlphaPass::StrictBlend(reference) => {
                -i32::from(reference)
            }
        };
        let (spec_map_entries, spec_bytes) = build_specialization_constants(
            alpha_test_value,
            alpha_blend_value,
            u32::from(key.depth == DepthMode::Skybox),
            u32::from(water_mask),
            skin_alpha_ref,
            program_spec.custom_spec_constants(),
        );
        // Only pass each stage the specialization constants its own module
        // declares (per `OpDecorate ... SpecId`). The engine unconditionally
        // emits entries for 0/1/7/8/9 plus program custom ids, but e.g. the
        // vertex stages declare none of them and `radiance.textured_no_light`
        // declares none at all. Feeding entries whose constantID does not
        // exist in the stage module is at best ignored, and on the OHOS
        // BiSheng GPU compiler it can leave garbage in its internal
        // specialization table and SIGSEGV later in the same compile.
        let vert_entries: Vec<vk::SpecializationMapEntry> = spec_map_entries
            .iter()
            .filter(|e| shader.vert_spec_constant_ids().contains(&e.constant_id))
            .copied()
            .collect();
        let frag_entries: Vec<vk::SpecializationMapEntry> = spec_map_entries
            .iter()
            .filter(|e| shader.frag_spec_constant_ids().contains(&e.constant_id))
            .copied()
            .collect();
        let vert_spec_info = (!vert_entries.is_empty()).then(|| {
            vk::SpecializationInfo::default()
                .map_entries(&vert_entries)
                .data(&spec_bytes)
        });
        let frag_spec_info = (!frag_entries.is_empty()).then(|| {
            vk::SpecializationInfo::default()
                .map_entries(&frag_entries)
                .data(&spec_bytes)
        });
        let mut vert_shader_stage_create_info = vk::PipelineShaderStageCreateInfo::default()
            .name(&entry_point)
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(if weighted {
                shader.weighted_vertex_module()?
            } else {
                shader.vk_vert_shader_module()
            });
        if let Some(spec) = &vert_spec_info {
            vert_shader_stage_create_info = vert_shader_stage_create_info.specialization_info(spec);
        }
        let mut frag_shader_stage_create_info = vk::PipelineShaderStageCreateInfo::default()
            .name(&entry_point)
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(shader.vk_frag_shader_module());
        if let Some(spec) = &frag_spec_info {
            frag_shader_stage_create_info = frag_shader_stage_create_info.specialization_info(spec);
        }

        let mut binding = shader.get_binding_description();
        let mut attribute_descriptions = shader.get_attribute_descriptions();
        if weighted {
            use super::render_object::WeightedSkinVertex;
            binding.stride = size_of::<WeightedSkinVertex>() as u32;
            for (location, offset, format) in [
                (
                    3,
                    std::mem::offset_of!(WeightedSkinVertex, joints),
                    vk::Format::R32G32B32A32_UINT,
                ),
                (
                    4,
                    std::mem::offset_of!(WeightedSkinVertex, weights),
                    vk::Format::R32G32B32A32_SFLOAT,
                ),
            ] {
                attribute_descriptions.push(
                    vk::VertexInputAttributeDescription::default()
                        .location(location)
                        .offset(offset as u32)
                        .format(format),
                );
            }
        }
        let binding_descriptions = [binding];
        let pipeline_vertex_input_create_info = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_attribute_descriptions(&attribute_descriptions)
            .vertex_binding_descriptions(&binding_descriptions);

        let pipeline_input_assembly_create_info =
            vk::PipelineInputAssemblyStateCreateInfo::default()
                .topology(vk::PrimitiveTopology::TRIANGLE_LIST)
                .primitive_restart_enable(false);

        let viewport = vk::Viewport::default()
            .x(0f32)
            .y(0f32)
            .min_depth(0f32)
            .max_depth(1f32)
            .height(extent.height as f32)
            .width(extent.width as f32);

        let scissor = vk::Rect2D::default()
            .extent(*extent)
            .offset(vk::Offset2D::default().x(0).y(0));

        let viewports = [viewport];
        let scissors = [scissor];
        let pipeline_viewport_state_create_info = vk::PipelineViewportStateCreateInfo::default()
            .viewports(&viewports)
            .scissors(&scissors);

        let pipeline_rasterization_state_create_info =
            vk::PipelineRasterizationStateCreateInfo::default()
                .depth_clamp_enable(false)
                .rasterizer_discard_enable(false)
                .polygon_mode(vk::PolygonMode::FILL)
                .line_width(1f32)
                .cull_mode(match key.cull {
                    CullMode::Back => vk::CullModeFlags::BACK,
                    CullMode::Front => vk::CullModeFlags::FRONT,
                    CullMode::None => vk::CullModeFlags::NONE,
                })
                .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
                .depth_bias_enable(false);

        let pipeline_multisample_state_create_info =
            vk::PipelineMultisampleStateCreateInfo::default()
                .sample_shading_enable(false)
                .rasterization_samples(vk::SampleCountFlags::TYPE_1);

        // BlendMode -> color-attachment blend state.
        //
        // The blend factors assume **premultiplied** alpha for source
        // colors (see `texture::premultiply_alpha` and the shader-side
        // tint application in `simple_triangle.frag` /
        // `lightmap_texture.frag`). `AlphaBlend` uses `ONE / 1-SRC_ALPHA`
        // for color so the already-premultiplied source is added on top
        // of the destination weighted by `1 - src.a`; `Additive` uses
        // `ONE / ONE` for the same reason (the texel's own alpha is
        // already baked into RGB, so transparent texels contribute
        // nothing). Destination alpha is accumulated with
        // `ONE_MINUS_SRC_ALPHA` so overlapping translucent draws compose
        // to a correct final alpha.
        //
        // `AlphaTest` uses the same premultiplied blend factors as
        // `AlphaBlend` instead of being blend-disabled. The fragment
        // shader still discards fully-transparent texels (preventing
        // them from writing depth) but bilinear-filtered edge texels
        // survive and blend smoothly with the destination. Disabled
        // blending was the cause of the hard black-fringe artifact at
        // the boundary of binary-alpha cutout assets where there was no
        // opaque geometry behind the cutout edge — without blending the
        // surviving premultiplied edge texels were written opaquely
        // (dim color over clear-color black). With blending on, those
        // same texels properly attenuate the destination instead.
        let (blend_enable, src_color, dst_color, src_alpha, dst_alpha) = match key.blend {
            BlendMode::Opaque => (
                false,
                vk::BlendFactor::ONE,
                vk::BlendFactor::ZERO,
                vk::BlendFactor::ONE,
                vk::BlendFactor::ZERO,
            ),
            BlendMode::AlphaTest | BlendMode::AlphaBlend => (
                true,
                vk::BlendFactor::ONE,
                vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
                vk::BlendFactor::ONE,
                vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
            ),
            BlendMode::Additive => (
                true,
                vk::BlendFactor::ONE,
                vk::BlendFactor::ONE,
                vk::BlendFactor::ZERO,
                vk::BlendFactor::ONE,
            ),
            BlendMode::Multiply => (
                true,
                vk::BlendFactor::DST_COLOR,
                vk::BlendFactor::ZERO,
                vk::BlendFactor::ZERO,
                vk::BlendFactor::ONE,
            ),
            BlendMode::MultiplyInverseSourceColor => (
                true,
                vk::BlendFactor::ZERO,
                vk::BlendFactor::ONE_MINUS_SRC_COLOR,
                vk::BlendFactor::ZERO,
                vk::BlendFactor::ONE,
            ),
            BlendMode::Screen => (
                true,
                vk::BlendFactor::ONE,
                vk::BlendFactor::ONE_MINUS_SRC_COLOR,
                vk::BlendFactor::ONE,
                vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
            ),
            BlendMode::InverseAlphaBlend => (
                true,
                vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
                vk::BlendFactor::SRC_ALPHA,
                vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
                vk::BlendFactor::SRC_ALPHA,
            ),
            BlendMode::SourceDestinationAlpha => (
                true,
                vk::BlendFactor::SRC_ALPHA,
                vk::BlendFactor::DST_ALPHA,
                vk::BlendFactor::SRC_ALPHA,
                vk::BlendFactor::DST_ALPHA,
            ),
            BlendMode::AlphaScreen | BlendMode::ColorScreen => (
                true,
                if key.blend == BlendMode::AlphaScreen {
                    vk::BlendFactor::SRC_ALPHA
                } else {
                    vk::BlendFactor::SRC_COLOR
                },
                vk::BlendFactor::ONE_MINUS_SRC_COLOR,
                vk::BlendFactor::SRC_ALPHA,
                vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
            ),
        };
        use crate::rendering::BlendAlphaPolicy;
        let (src_color, src_alpha) = match (program_spec.blend_alpha_policy(), key.blend) {
            (BlendAlphaPolicy::StraightAlpha, BlendMode::AlphaBlend | BlendMode::Additive)
            | (
                BlendAlphaPolicy::StraightAlphaOnly | BlendAlphaPolicy::StraightAlphaAdditiveOne,
                BlendMode::AlphaBlend,
            ) => (vk::BlendFactor::SRC_ALPHA, vk::BlendFactor::SRC_ALPHA),
            (
                BlendAlphaPolicy::StraightAlphaAdditiveOne | BlendAlphaPolicy::AdditiveOne,
                BlendMode::Additive,
            ) => (vk::BlendFactor::ONE, vk::BlendFactor::ONE),
            _ => match (program_spec.surface_role(), key.blend) {
                (crate::rendering::SurfaceRole::Water, BlendMode::AlphaBlend) if harbor_water => {
                    (vk::BlendFactor::SRC_ALPHA, vk::BlendFactor::SRC_ALPHA)
                }
                (_, BlendMode::AlphaBlend)
                    if depth_writing_blend
                        || matches!(
                            skin_alpha_pass,
                            SkinAlphaPass::DepthRead(_) | SkinAlphaPass::StrictBlend(_)
                        ) =>
                {
                    (src_color, vk::BlendFactor::SRC_ALPHA)
                }
                _ => (src_color, src_alpha),
            },
        };
        let blend_enable = blend_enable
            && !(program_spec.alpha_test_disables_blend() && key.blend == BlendMode::AlphaTest);

        let mut pipeline_color_blend_attachment_state =
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(
                    vk::ColorComponentFlags::R
                        | vk::ColorComponentFlags::G
                        | vk::ColorComponentFlags::B
                        | vk::ColorComponentFlags::A,
                )
                .blend_enable(blend_enable)
                .src_color_blend_factor(src_color)
                .dst_color_blend_factor(dst_color)
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(src_alpha)
                .dst_alpha_blend_factor(dst_alpha)
                .alpha_blend_op(vk::BlendOp::ADD);
        if water_mask {
            pipeline_color_blend_attachment_state = pipeline_color_blend_attachment_state
                .color_write_mask(vk::ColorComponentFlags::A)
                .blend_enable(false);
        }

        let attachments = [pipeline_color_blend_attachment_state];
        let pipeline_color_blending_state_create_info =
            vk::PipelineColorBlendStateCreateInfo::default()
                .logic_op_enable(false)
                .attachments(&attachments);

        let (depth_test, depth_write) = match key.depth {
            DepthMode::TestWrite | DepthMode::TestWriteLessEqual => (true, true),
            DepthMode::TestOnly | DepthMode::TestOnlyLessEqual | DepthMode::Skybox => (true, false),
            DepthMode::Disabled => (false, false),
        };
        let depth_stencil_state_create_info = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(depth_test || water_mask || scatter_source)
            .depth_write_enable(depth_write && !water_mask && !scatter_source)
            .depth_compare_op(
                if water_mask
                    || matches!(
                        key.depth,
                        DepthMode::Skybox
                            | DepthMode::TestWriteLessEqual
                            | DepthMode::TestOnlyLessEqual
                    )
                {
                    vk::CompareOp::LESS_OR_EQUAL
                } else {
                    vk::CompareOp::LESS
                },
            )
            .depth_bounds_test_enable(false)
            .stencil_test_enable(false);

        // The slice backing `pDynamicStates` must outlive the
        // `create_graphics_pipelines` call below. Passing a temporary
        // `&[...]` here dropped it at the end of this statement, leaving the
        // ash builder with a dangling pointer; on OHOS the vendor GPU driver
        // then read stale stack memory as the dynamic-state list and its
        // shader/pipeline compiler crashed with SIGSEGV.
        let dynamic_states = [vk::DynamicState::VIEWPORT];
        let dynamic_state_create_info =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);

        let stages = [vert_shader_stage_create_info, frag_shader_stage_create_info];
        let create_info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&pipeline_vertex_input_create_info)
            .input_assembly_state(&pipeline_input_assembly_create_info)
            .dynamic_state(&dynamic_state_create_info)
            .viewport_state(&pipeline_viewport_state_create_info)
            .rasterization_state(&pipeline_rasterization_state_create_info)
            .multisample_state(&pipeline_multisample_state_create_info)
            .color_blend_state(&pipeline_color_blending_state_create_info)
            .layout(layout)
            .render_pass(render_pass)
            .subpass(0)
            .depth_stencil_state(&depth_stencil_state_create_info);

        let pipelines = match device.create_graphics_pipelines(&[create_info]) {
            Ok(p) => Ok(p),
            Err((p, e)) => {
                for x in p.into_iter() {
                    device.destroy_pipeline(x);
                }

                Err(e)
            }
        };

        return pipelines;
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        self.device.destroy_pipeline(self.pipeline);
    }
}

const ENGINE_RESERVED_SPEC_IDS: [u32; 5] = [0, 1, 7, 8, 9];

fn build_specialization_constants(
    alpha_test_value: u32,
    alpha_blend_value: u32,
    skybox_value: u32,
    water_mask_value: u32,
    skin_alpha_ref: i32,
    custom_constants: &[(u32, u32)],
) -> (Vec<vk::SpecializationMapEntry>, Vec<u8>) {
    let mut entries = Vec::with_capacity(5 + custom_constants.len());
    let mut bytes = Vec::with_capacity((5 + custom_constants.len()) * std::mem::size_of::<u32>());

    let push_entry = |entries: &mut Vec<vk::SpecializationMapEntry>,
                      bytes: &mut Vec<u8>,
                      constant_id: u32,
                      raw: [u8; 4]| {
        let offset = bytes.len() as u32;
        entries.push(
            vk::SpecializationMapEntry::default()
                .constant_id(constant_id)
                .offset(offset)
                .size(std::mem::size_of::<u32>()),
        );
        bytes.extend_from_slice(&raw);
    };

    push_entry(&mut entries, &mut bytes, 0, alpha_test_value.to_ne_bytes());
    push_entry(&mut entries, &mut bytes, 1, alpha_blend_value.to_ne_bytes());
    push_entry(&mut entries, &mut bytes, 7, skybox_value.to_ne_bytes());
    push_entry(&mut entries, &mut bytes, 8, water_mask_value.to_ne_bytes());
    push_entry(&mut entries, &mut bytes, 9, skin_alpha_ref.to_ne_bytes());

    let mut seen_custom = Vec::with_capacity(custom_constants.len());
    for &(constant_id, value) in custom_constants {
        assert!(
            !ENGINE_RESERVED_SPEC_IDS.contains(&constant_id),
            "ProgramDesc custom_spec_constants cannot override engine-reserved constant_id {constant_id}"
        );
        assert!(
            !seen_custom.contains(&constant_id),
            "ProgramDesc custom_spec_constants contains duplicate constant_id {constant_id}"
        );
        seen_custom.push(constant_id);
        push_entry(&mut entries, &mut bytes, constant_id, value.to_ne_bytes());
    }

    (entries, bytes)
}

#[cfg(test)]
mod spec_constant_tests {
    use super::*;

    #[test]
    fn custom_specialization_constants_support_arbitrary_ids() {
        let (entries, bytes) =
            build_specialization_constants(1, 0, 0, 1, -128, &[(2, 1), (17, 99), (42, 7)]);
        let ids: Vec<u32> = entries.iter().map(|e| e.constant_id).collect();
        assert_eq!(ids, vec![0, 1, 7, 8, 9, 2, 17, 42]);
        assert_eq!(bytes.len(), 8 * 4);
        let read_u32 = |idx: usize| -> u32 {
            let off = entries[idx].offset as usize;
            u32::from_ne_bytes(bytes[off..off + 4].try_into().unwrap())
        };
        assert_eq!(read_u32(5), 1);
        assert_eq!(read_u32(6), 99);
        assert_eq!(read_u32(7), 7);
    }

    #[test]
    #[should_panic(expected = "engine-reserved")]
    fn custom_specialization_constants_reject_reserved_ids() {
        let _ = build_specialization_constants(0, 0, 0, 0, 0, &[(7, 1)]);
    }
}

#[cfg(test)]
#[path = "quad_gpu_tests.rs"]
mod quad_gpu_tests;
