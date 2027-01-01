use super::super::allocator::DeviceAllocator;
use std::{error::Error, io::Cursor, rc::Rc};

use ash::vk;

use crate::imgui::additive::{OverlayBlend, OverlayImage};
use crate::rendering::vulkan::{
    buffer::{Buffer, BufferType},
    device::Device,
    vulkan_engine,
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    position: [f32; 2],
    uv: [f32; 2],
    color: [f32; 4],
    mask_uv: [f32; 2],
}

pub(super) struct AdditiveUi {
    allocator: Rc<DeviceAllocator>,
    layout: vk::PipelineLayout,
    descriptor_layout: vk::DescriptorSetLayout,
    pipelines: [vk::Pipeline; 2],
    buffers: Vec<[Option<Buffer>; 2]>,
    frame: usize,
    // The allocator-backed buffers must drop before the final device owner.
    device: Rc<Device>,
}

impl AdditiveUi {
    pub fn new(
        device: Rc<Device>,
        allocator: Rc<DeviceAllocator>,
        render_pass: vk::RenderPass,
    ) -> ash::prelude::VkResult<Self> {
        let binding = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        let descriptor_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&binding),
        )?;
        let layouts = [descriptor_layout; 2];
        let constants = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)
            .size(std::mem::size_of::<[f32; 3]>() as u32)];
        let mut result = Self {
            device,
            allocator,
            layout: vk::PipelineLayout::null(),
            descriptor_layout,
            pipelines: [vk::Pipeline::null(); 2],
            buffers: (0..vulkan_engine::MAX_FRAMES_IN_FLIGHT)
                .map(|_| [None, None])
                .collect(),
            frame: 0,
        };
        result.layout = result.device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&layouts)
                .push_constant_ranges(&constants),
        )?;
        result.set_render_pass(render_pass)?;
        Ok(result)
    }

    pub fn set_render_pass(&mut self, render_pass: vk::RenderPass) -> ash::prelude::VkResult<()> {
        let create_module = |bytes: &[u8]| {
            let code = ash::util::read_spv(&mut Cursor::new(bytes))
                .map_err(|_| vk::Result::ERROR_INVALID_SHADER_NV)?;
            self.device
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code))
        };
        let vertex = create_module(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/ui_additive.vert.spv"
        )))?;
        let fragment = create_module(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/ui_additive.frag.spv"
        )));
        let fragment = match fragment {
            Ok(module) => module,
            Err(error) => {
                self.device.destroy_shader_module(vertex);
                return Err(error);
            }
        };
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vertex)
                .name(c"main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(fragment)
                .name(c"main"),
        ];
        let bindings = [vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(std::mem::size_of::<Vertex>() as u32)];
        let attributes = [
            vk::VertexInputAttributeDescription::default()
                .location(0)
                .binding(0)
                .format(vk::Format::R32G32_SFLOAT)
                .offset(0),
            vk::VertexInputAttributeDescription::default()
                .location(1)
                .binding(0)
                .format(vk::Format::R32G32_SFLOAT)
                .offset(8),
            vk::VertexInputAttributeDescription::default()
                .location(2)
                .binding(0)
                .format(vk::Format::R32G32B32A32_SFLOAT)
                .offset(16),
            vk::VertexInputAttributeDescription::default()
                .location(3)
                .binding(0)
                .format(vk::Format::R32G32_SFLOAT)
                .offset(32),
        ];
        let input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&bindings)
            .vertex_attribute_descriptions(&attributes);
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .line_width(1.);
        let samples = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth = vk::PipelineDepthStencilStateCreateInfo::default();
        let attachments = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ZERO)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&input)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&samples)
            .depth_stencil_state(&depth)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(self.layout)
            .render_pass(render_pass);
        let alpha_attachments =
            [attachments[0].dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)];
        let alpha_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&alpha_attachments);
        let pipelines = self
            .device
            .create_graphics_pipelines(&[info, info.color_blend_state(&alpha_blend)]);
        self.device.destroy_shader_module(fragment);
        self.device.destroy_shader_module(vertex);
        let pipelines = pipelines.map_err(|(pipelines, error)| {
            for pipeline in pipelines {
                self.device.destroy_pipeline(pipeline);
            }
            error
        })?;
        for (old, new) in self.pipelines.iter_mut().zip(pipelines) {
            self.device.destroy_pipeline(*old);
            *old = new;
        }
        Ok(())
    }

    pub fn begin_frame(&mut self) {
        self.frame = (self.frame + 1) % self.buffers.len();
    }

    pub fn draw(
        &mut self,
        command: vk::CommandBuffer,
        data: &imgui::DrawData,
        images: &[OverlayImage],
        descriptors: &[Option<[vk::DescriptorSet; 2]>],
        background: bool,
    ) -> Result<(), Box<dyn Error>> {
        if images.is_empty() || data.display_size[0] <= 0. || data.display_size[1] <= 0. {
            return Ok(());
        }
        let count = images
            .len()
            .checked_mul(6)
            .and_then(|count| u32::try_from(count).ok())
            .ok_or(vk::Result::ERROR_OUT_OF_HOST_MEMORY)?;
        let mut vertices = Vec::new();
        vertices.try_reserve_exact(count as usize)?;
        for image in images {
            let [x0, y0, x1, y1] = image.rect;
            let [u0, v0, u1, v1] = image.uv;
            let [mu0, mv0, mu1, mv1] = image.blend.mask().map_or([0.; 4], |mask| mask.uv);
            let (sin, cos) = image.rotation.sin_cos();
            let cx = (x0 + x1) * 0.5;
            let cy = (y0 + y1) * 0.5;
            for (x, y, u, v, mu, mv) in [
                (x0, y0, u0, v0, mu0, mv0),
                (x1, y0, u1, v0, mu1, mv0),
                (x1, y1, u1, v1, mu1, mv1),
                (x0, y0, u0, v0, mu0, mv0),
                (x1, y1, u1, v1, mu1, mv1),
                (x0, y1, u0, v1, mu0, mv1),
            ] {
                let (x, y) = if image.rotation == 0.0 {
                    (x, y)
                } else {
                    let (dx, dy) = (x - cx, y - cy);
                    (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos)
                };
                vertices.push(Vertex {
                    position: [
                        (x - data.display_pos[0]) * 2. / data.display_size[0] - 1.,
                        (y - data.display_pos[1]) * 2. / data.display_size[1] - 1.,
                    ],
                    uv: [u, v],
                    color: image.color,
                    mask_uv: [mu, mv],
                });
            }
        }
        let buffer = &mut self.buffers[self.frame][usize::from(!background)];
        if let Some(buffer) = buffer
            .as_mut()
            .filter(|buffer| buffer.element_count() >= count)
        {
            buffer.try_copy_memory_from(&vertices)?;
        } else {
            *buffer = Some(Buffer::new_dynamic_buffer_with_data(
                &self.allocator,
                BufferType::Vertex,
                &vertices,
            )?);
        }
        let size = [
            data.display_size[0] * data.framebuffer_scale[0],
            data.display_size[1] * data.framebuffer_scale[1],
        ];
        let vk = self.device.vk_device();
        unsafe {
            vk.cmd_set_viewport(
                command,
                0,
                &[vk::Viewport::default()
                    .width(size[0])
                    .height(size[1])
                    .max_depth(1.)],
            );
            vk.cmd_set_scissor(
                command,
                0,
                &[vk::Rect2D::default().extent(vk::Extent2D {
                    width: size[0] as u32,
                    height: size[1] as u32,
                })],
            );
            vk.cmd_bind_vertex_buffers(command, 0, &[buffer.as_ref().unwrap().vk_buffer()], &[0]);
            let mut bound_pipeline = vk::Pipeline::null();
            for (i, descriptor) in descriptors.iter().enumerate() {
                if let Some(descriptors) = descriptor {
                    let (pipeline, params) = match images[i].blend {
                        OverlayBlend::Additive => (self.pipelines[0], [-1., -1., 0.]),
                        OverlayBlend::Alpha => (self.pipelines[1], [-1., -1., 0.]),
                        OverlayBlend::Cutout(cutoff) => (self.pipelines[1], [cutoff, -1., 0.]),
                        OverlayBlend::Dissolve { threshold, mask } => (
                            self.pipelines[1],
                            [-1., threshold, if mask.is_some() { 3. } else { 6. }],
                        ),
                    };
                    let mut bytes = [0; 12];
                    for (dst, value) in bytes.chunks_exact_mut(4).zip(params) {
                        dst.copy_from_slice(&value.to_ne_bytes());
                    }
                    if pipeline != bound_pipeline {
                        vk.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
                        bound_pipeline = pipeline;
                    }
                    vk.cmd_push_constants(
                        command,
                        self.layout,
                        vk::ShaderStageFlags::FRAGMENT,
                        0,
                        &bytes,
                    );
                    vk.cmd_bind_descriptor_sets(
                        command,
                        vk::PipelineBindPoint::GRAPHICS,
                        self.layout,
                        0,
                        descriptors,
                        &[],
                    );
                    vk.cmd_draw(command, 6, 1, i as u32 * 6, 0);
                }
            }
        }
        Ok(())
    }
}

impl Drop for AdditiveUi {
    fn drop(&mut self) {
        for pipeline in self.pipelines {
            self.device.destroy_pipeline(pipeline);
        }
        self.device.destroy_pipeline_layout(self.layout);
        self.device
            .destroy_descriptor_set_layout(self.descriptor_layout);
    }
}
