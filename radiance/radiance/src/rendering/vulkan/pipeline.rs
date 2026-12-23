use super::{
    device::Device, pipeline_layout::PipelineLayout, render_pass::RenderPass, shader::VulkanShader,
};
use crate::rendering::vulkan::descriptor_managers::DescriptorManager;
use crate::rendering::vulkan::material::VulkanMaterial;
use crate::rendering::{BlendMode, CullMode, DepthMode, MaterialKey, ShaderProgram};
use ash::vk;
use std::error::Error;
use std::ffi::CString;
use std::rc::Rc;

pub struct Pipeline {
    device: Rc<Device>,
    pipeline: vk::Pipeline,
    pipeline_layout: PipelineLayout,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum SkinAlphaPass {
    Unsplit,
    DepthWrite(u8),
    DepthRead(u8),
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
    ) -> Self {
        let descriptor_set_layouts = descriptor_manager.get_vk_descriptor_set_layouts(material);
        let pipeline_layout = PipelineLayout::new(device.clone(), &descriptor_set_layouts);
        let mut key = *material.key();
        key.depth = match skin_alpha_pass {
            SkinAlphaPass::Unsplit => key.depth,
            SkinAlphaPass::DepthWrite(_) => DepthMode::TestWriteLessEqual,
            SkinAlphaPass::DepthRead(_) => DepthMode::TestOnlyLessEqual,
        };
        let pipeline = Self::create_pipeline(
            &device,
            render_pass.vk_render_pass(),
            pipeline_layout.vk_pipeline_layout(),
            &extent,
            material.shader(),
            &key,
            material.program_spec(),
            scatter_source,
            water_mask,
            super::water_reflection::is_harbor_water(material),
            skin_alpha_pass,
        )
        .unwrap()[0];

        Self {
            device,
            pipeline,
            pipeline_layout,
        }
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
    ) -> Result<Vec<vk::Pipeline>, Box<dyn Error>> {
        let entry_point = CString::new("main").unwrap();
        let vert_shader_stage_create_info = vk::PipelineShaderStageCreateInfo::default()
            .name(&entry_point)
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(shader.vk_vert_shader_module());

        // Specialization: 0 -> ALPHA_TEST, 1 -> ALPHA_BLEND, 2 -> PAL5_RIGID_BUMP,
        // 3 -> PAL3A_SHADOW, 4 -> PAL3_SCENE_SPRITE, 5 -> VERTEX_GLOSS, 6 -> PAL5_SKIN.
        let alpha_blend = key.blend == BlendMode::AlphaBlend;
        let depth_writing_blend = alpha_blend && key.depth == DepthMode::TestWriteLessEqual;
        let alpha_test_value = u32::from(key.blend == BlendMode::AlphaTest || depth_writing_blend);
        let alpha_blend_value = u32::from(alpha_blend);
        let skin_alpha_ref = match skin_alpha_pass {
            SkinAlphaPass::Unsplit => 0,
            SkinAlphaPass::DepthWrite(reference) => i32::from(reference),
            SkinAlphaPass::DepthRead(reference) => -i32::from(reference),
        };
        let alpha_test_bytes = [
            alpha_test_value.to_ne_bytes(),
            alpha_blend_value.to_ne_bytes(),
            u32::from(key.program == ShaderProgram::Pal5RigidNormalLit).to_ne_bytes(),
            u32::from(key.program == ShaderProgram::Pal3aShadow).to_ne_bytes(),
            u32::from(key.program == ShaderProgram::Pal3SceneSprite).to_ne_bytes(),
            u32::from(key.program == ShaderProgram::StaticVertexGloss).to_ne_bytes(),
            u32::from(matches!(
                program_spec.builtin(),
                Some(ShaderProgram::Pal5SkinLit | ShaderProgram::Pal5SkinNormalLit)
            ))
            .to_ne_bytes(),
            u32::from(key.depth == DepthMode::Skybox).to_ne_bytes(),
            u32::from(water_mask).to_ne_bytes(),
            skin_alpha_ref.to_ne_bytes(),
        ]
        .concat();
        let spec_map_entries = [
            vk::SpecializationMapEntry::default()
                .constant_id(0)
                .offset(0)
                .size(std::mem::size_of::<u32>()),
            vk::SpecializationMapEntry::default()
                .constant_id(1)
                .offset(4)
                .size(std::mem::size_of::<u32>()),
            vk::SpecializationMapEntry::default()
                .constant_id(2)
                .offset(8)
                .size(std::mem::size_of::<u32>()),
            vk::SpecializationMapEntry::default()
                .constant_id(3)
                .offset(12)
                .size(std::mem::size_of::<u32>()),
            vk::SpecializationMapEntry::default()
                .constant_id(4)
                .offset(16)
                .size(std::mem::size_of::<u32>()),
            vk::SpecializationMapEntry::default()
                .constant_id(5)
                .offset(20)
                .size(std::mem::size_of::<u32>()),
            vk::SpecializationMapEntry::default()
                .constant_id(6)
                .offset(24)
                .size(std::mem::size_of::<u32>()),
            vk::SpecializationMapEntry::default()
                .constant_id(7)
                .offset(28)
                .size(std::mem::size_of::<u32>()),
            vk::SpecializationMapEntry::default()
                .constant_id(8)
                .offset(32)
                .size(std::mem::size_of::<u32>()),
            vk::SpecializationMapEntry::default()
                .constant_id(9)
                .offset(36)
                .size(std::mem::size_of::<u32>()),
        ];
        let spec_info = vk::SpecializationInfo::default()
            .map_entries(&spec_map_entries)
            .data(&alpha_test_bytes);
        let vert_shader_stage_create_info =
            vert_shader_stage_create_info.specialization_info(&spec_info);
        let frag_shader_stage_create_info = vk::PipelineShaderStageCreateInfo::default()
            .name(&entry_point)
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(shader.vk_frag_shader_module())
            .specialization_info(&spec_info);

        let binding_descriptions = [shader.get_binding_description()];
        let attribute_descriptions = shader.get_attribute_descriptions();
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
        // Native quads sample straight RGB and use SRCALPHA for alpha too.
        let straight_alpha_program = matches!(
            program_spec,
            crate::rendering::ProgramSpec::Custom(desc)
                if desc.blend_alpha == crate::rendering::BlendAlphaPolicy::StraightAlpha
        );
        let (src_color, src_alpha) = if straight_alpha_program
            && matches!(key.blend, BlendMode::AlphaBlend | BlendMode::Additive)
        {
            (vk::BlendFactor::SRC_ALPHA, vk::BlendFactor::SRC_ALPHA)
        } else {
            match (program_spec.builtin(), key.blend) {
                (
                    Some(
                        ShaderProgram::Pal3Quad
                        | ShaderProgram::Pal5PrelitLit
                        | ShaderProgram::Pal3SceneSprite,
                    ),
                    BlendMode::AlphaBlend | BlendMode::Additive,
                )
                | (
                    Some(ShaderProgram::Pal3Particle | ShaderProgram::Pal3aShadow),
                    BlendMode::AlphaBlend,
                ) => (vk::BlendFactor::SRC_ALPHA, vk::BlendFactor::SRC_ALPHA),
                (Some(ShaderProgram::Pal5Water), BlendMode::AlphaBlend) if harbor_water => {
                    (vk::BlendFactor::SRC_ALPHA, vk::BlendFactor::SRC_ALPHA)
                }
                (
                    Some(ShaderProgram::Pal3Particle | ShaderProgram::Pal3Lightmap),
                    BlendMode::Additive,
                ) => (vk::BlendFactor::ONE, vk::BlendFactor::ONE),
                (_, BlendMode::AlphaBlend)
                    if depth_writing_blend
                        || matches!(skin_alpha_pass, SkinAlphaPass::DepthRead(_)) =>
                {
                    (src_color, vk::BlendFactor::SRC_ALPHA)
                }
                _ => (src_color, src_alpha),
            }
        };
        // PAL3's opaque coverage pass is a real, non-blended alpha test.
        let blend_enable = blend_enable
            && !(matches!(
                program_spec.builtin(),
                Some(
                    ShaderProgram::Pal3Prop
                        | ShaderProgram::Pal3Lightmap
                        | ShaderProgram::Pal3Geom
                )
            ) && key.blend == BlendMode::AlphaTest);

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

        let dynamic_state_create_info = vk::PipelineDynamicStateCreateInfo::default()
            .dynamic_states(&[vk::DynamicState::VIEWPORT]);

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

                Err(Box::new(e) as Box<dyn Error>)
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

#[cfg(test)]
#[path = "quad_gpu_tests.rs"]
mod quad_gpu_tests;
