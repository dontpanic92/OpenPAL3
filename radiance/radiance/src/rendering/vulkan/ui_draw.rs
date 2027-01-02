use super::super::allocator::DeviceAllocator;
use std::{error::Error, io::Cursor, rc::Rc};

use ash::vk;
use imgui::{DrawCmd, DrawData, TextureId, internal::RawWrapper};

use crate::imgui::additive::{OverlayBlend, OverlayImage, inline_image_command};
use crate::rendering::vulkan::{
    buffer::{Buffer, BufferType},
    device::Device,
    vulkan_engine,
};

fn overlay_scissor(
    clip: Option<[f32; 4]>,
    display_pos: [f32; 2],
    scale: [f32; 2],
    size: [f32; 2],
) -> Option<vk::Rect2D> {
    let [x0, y0, x1, y1] = if let Some([x0, y0, x1, y1]) = clip {
        [
            ((x0 - display_pos[0]) * scale[0]).max(0.),
            ((y0 - display_pos[1]) * scale[1]).max(0.),
            ((x1 - display_pos[0]) * scale[0]).min(size[0]),
            ((y1 - display_pos[1]) * scale[1]).min(size[1]),
        ]
    } else {
        [0., 0., size[0], size[1]]
    };
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let [x0, y0, x1, y1] = [x0 as u32, y0 as u32, x1 as u32, y1 as u32];
    (x0 < x1 && y0 < y1).then(|| vk::Rect2D {
        offset: vk::Offset2D {
            x: x0 as i32,
            y: y0 as i32,
        },
        extent: vk::Extent2D {
            width: x1 - x0,
            height: y1 - y0,
        },
    })
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    position: [f32; 2],
    uv: [f32; 2],
    color: [f32; 4],
    mask_uv: [f32; 2],
}

#[derive(Clone, Copy)]
enum Geometry {
    Indexed { first: u32, count: u32 },
    Quad(u32),
}

struct Draw {
    geometry: Geometry,
    clip: Option<[f32; 4]>,
    texture: TextureId,
    // None is a regular ImGui command, with ImGui's alpha-write behavior.
    blend: Option<OverlayBlend>,
}

#[derive(Default)]
struct Mesh {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    draws: Vec<Draw>,
}

impl Mesh {
    fn prepare(
        &mut self,
        data: &DrawData,
        background: &[OverlayImage],
        inline: &[OverlayImage],
        foreground: &[OverlayImage],
    ) -> Result<(), Box<dyn Error>> {
        self.vertices.clear();
        self.indices.clear();
        self.draws.clear();
        self.vertices.try_reserve_exact(
            data.total_vtx_count as usize
                + 6 * (background.len() + inline.len() + foreground.len()),
        )?;
        self.indices
            .try_reserve_exact(data.total_idx_count as usize)?;
        let [sx, sy] = data.display_size.map(|value| 2. / value);
        let [ox, oy] = data.display_pos;
        let project = |[x, y]: [f32; 2]| [(x - ox) * sx - 1., (y - oy) * sy - 1.];
        for image in background {
            self.push_image(image, None, project);
        }
        if data.draw_lists_count() != 0 {
            for list in data.draw_lists() {
                let vertex_base = self.vertices.len() as u32;
                // A list may contain only ordered-image markers and have no vertex allocation.
                if unsafe { list.raw().VtxBuffer.Size } > 0 {
                    self.vertices
                        .extend(list.vtx_buffer().iter().map(|vertex| Vertex {
                            position: project(vertex.pos),
                            uv: vertex.uv,
                            color: vertex.col.map(|v| f32::from(v) / 255.),
                            mask_uv: [0.; 2],
                        }));
                }
                for command in list.commands() {
                    match command {
                        DrawCmd::Elements { count, cmd_params } if count != 0 => {
                            let start = self.indices.len() as u32;
                            let base = vertex_base + cmd_params.vtx_offset as u32;
                            let offset = cmd_params.idx_offset;
                            // Global u32 indices keep vertexOffset zero even on iOS Simulator.
                            self.indices.extend(
                                list.idx_buffer()[offset..offset + count]
                                    .iter()
                                    .map(|&index| base + u32::from(index)),
                            );
                            self.draws.push(Draw {
                                geometry: Geometry::Indexed {
                                    first: start,
                                    count: count as u32,
                                },
                                clip: Some(cmd_params.clip_rect),
                                texture: cmd_params.texture_id,
                                blend: None,
                            });
                        }
                        DrawCmd::RawCallback { callback, raw_cmd } => {
                            if let Some((index, clip)) =
                                unsafe { inline_image_command(callback, raw_cmd) }
                            {
                                let image = inline
                                    .get(index)
                                    .ok_or("invalid inline UI sprite command")?;
                                self.push_image(image, Some(clip), project);
                            } else {
                                log::trace!("unsupported ImGui draw callback");
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        for image in foreground {
            self.push_image(image, None, project);
        }
        Ok(())
    }

    fn push_image(
        &mut self,
        image: &OverlayImage,
        clip: Option<[f32; 4]>,
        project: impl Fn([f32; 2]) -> [f32; 2],
    ) {
        let first_vertex = self.vertices.len() as u32;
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
            let (x, y) = if image.rotation == 0. {
                (x, y)
            } else {
                let (dx, dy) = (x - cx, y - cy);
                (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos)
            };
            self.vertices.push(Vertex {
                position: project([x, y]),
                uv: [u, v],
                color: image.color,
                mask_uv: [mu, mv],
            });
        }
        self.draws.push(Draw {
            geometry: Geometry::Quad(first_vertex),
            texture: image.texture,
            clip,
            blend: Some(image.blend),
        });
    }
}

#[derive(Default)]
struct MeshBuffers {
    vertices: Option<Buffer>,
    indices: Option<Buffer>,
}

fn upload<T>(
    slot: &mut Option<Buffer>,
    allocator: &Rc<DeviceAllocator>,
    kind: BufferType,
    data: &[T],
) -> Result<(), Box<dyn Error>> {
    if data.is_empty() {
        return Ok(());
    }
    if let Some(buffer) = slot
        .as_mut()
        .filter(|buffer| buffer.element_count() as usize >= data.len())
    {
        buffer.try_copy_memory_from(data)
    } else {
        let mut buffer = Buffer::new_dynamic_buffer(
            allocator,
            kind,
            std::mem::size_of::<T>(),
            data.len().next_power_of_two(),
        )?;
        buffer.try_copy_memory_from(data)?;
        *slot = Some(buffer);
        Ok(())
    }
}

pub(super) struct UiDrawRenderer {
    allocator: Rc<DeviceAllocator>,
    layout: vk::PipelineLayout,
    descriptor_layout: vk::DescriptorSetLayout,
    pipelines: [vk::Pipeline; 3],
    buffers: [MeshBuffers; vulkan_engine::MAX_FRAMES_IN_FLIGHT],
    mesh: Mesh,
    frame: usize,
    // The allocator-backed buffers must drop before the final device owner.
    device: Rc<Device>,
}

impl UiDrawRenderer {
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
            pipelines: [vk::Pipeline::null(); 3],
            buffers: std::array::from_fn(|_| MeshBuffers::default()),
            mesh: Mesh::default(),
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
        let imgui_attachments = [alpha_attachments[0]
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)];
        let imgui_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&imgui_attachments);
        let imgui_depth = depth
            .depth_test_enable(!cfg!(ohos))
            .depth_write_enable(!cfg!(ohos))
            .depth_compare_op(vk::CompareOp::ALWAYS);
        let pipelines = self.device.create_graphics_pipelines(&[
            info,
            info.color_blend_state(&alpha_blend),
            info.color_blend_state(&imgui_blend)
                .depth_stencil_state(&imgui_depth),
        ]);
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

    pub fn draw(
        &mut self,
        command: vk::CommandBuffer,
        data: &DrawData,
        background: &[OverlayImage],
        inline: &[OverlayImage],
        foreground: &[OverlayImage],
        textures: &imgui::Textures<vk::DescriptorSet>,
    ) -> Result<(), Box<dyn Error>> {
        self.frame = (self.frame + 1) % self.buffers.len();
        if data.display_size.into_iter().any(|value| value <= 0.)
            || data.framebuffer_scale.into_iter().any(|value| value <= 0.)
        {
            return Ok(());
        }
        self.mesh.prepare(data, background, inline, foreground)?;
        let mesh = &self.mesh;
        if mesh.draws.is_empty() {
            return Ok(());
        }
        let buffers = &mut self.buffers[self.frame];
        upload(
            &mut buffers.vertices,
            &self.allocator,
            BufferType::Vertex,
            &mesh.vertices,
        )?;
        upload(
            &mut buffers.indices,
            &self.allocator,
            BufferType::Index,
            &mesh.indices,
        )?;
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
            vk.cmd_bind_vertex_buffers(
                command,
                0,
                &[buffers.vertices.as_ref().unwrap().vk_buffer()],
                &[0],
            );
            if let Some(indices) = buffers
                .indices
                .as_ref()
                .filter(|_| !mesh.indices.is_empty())
            {
                vk.cmd_bind_index_buffer(command, indices.vk_buffer(), 0, vk::IndexType::UINT32);
            }
            let mut bound_pipeline = None;
            let mut bound_descriptors = None;
            let mut pushed_params = None;
            for draw in &mesh.draws {
                let Some(scissor) =
                    overlay_scissor(draw.clip, data.display_pos, data.framebuffer_scale, size)
                else {
                    continue;
                };
                let mask = draw
                    .blend
                    .and_then(OverlayBlend::mask)
                    .map_or(draw.texture, |mask| mask.texture);
                let Some(descriptors) = textures
                    .get(draw.texture)
                    .zip(textures.get(mask))
                    .map(|(&image, &mask)| [image, mask])
                else {
                    log::warn!(
                        "cannot resolve Vulkan UI textures {:?} / {mask:?}",
                        draw.texture
                    );
                    continue;
                };
                vk.cmd_set_scissor(command, 0, &[scissor]);
                let (pipeline, params) = match draw.blend {
                    None => (self.pipelines[2], [-1., -1., 0.]),
                    Some(OverlayBlend::Additive) => (self.pipelines[0], [-1., -1., 0.]),
                    Some(OverlayBlend::Alpha) => (self.pipelines[1], [-1., -1., 0.]),
                    Some(OverlayBlend::Cutout(cutoff)) => (self.pipelines[1], [cutoff, -1., 0.]),
                    Some(OverlayBlend::Dissolve { threshold, mask }) => (
                        self.pipelines[1],
                        [-1., threshold, if mask.is_some() { 3. } else { 6. }],
                    ),
                };
                if bound_pipeline != Some(pipeline) {
                    vk.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
                    bound_pipeline = Some(pipeline);
                }
                if pushed_params != Some(params) {
                    let mut bytes = [0; 12];
                    for (dst, value) in bytes.chunks_exact_mut(4).zip(params) {
                        dst.copy_from_slice(&value.to_ne_bytes());
                    }
                    vk.cmd_push_constants(
                        command,
                        self.layout,
                        vk::ShaderStageFlags::FRAGMENT,
                        0,
                        &bytes,
                    );
                    pushed_params = Some(params);
                }
                if bound_descriptors != Some(descriptors) {
                    vk.cmd_bind_descriptor_sets(
                        command,
                        vk::PipelineBindPoint::GRAPHICS,
                        self.layout,
                        0,
                        &descriptors,
                        &[],
                    );
                    bound_descriptors = Some(descriptors);
                }
                match draw.geometry {
                    Geometry::Indexed { first, count } => {
                        vk.cmd_draw_indexed(command, count, 1, first, 0, 0)
                    }
                    Geometry::Quad(start) => vk.cmd_draw(command, 6, 1, start, 0),
                }
            }
        }
        Ok(())
    }
}

impl Drop for UiDrawRenderer {
    fn drop(&mut self) {
        for pipeline in self.pipelines {
            self.device.destroy_pipeline(pipeline);
        }
        self.device.destroy_pipeline_layout(self.layout);
        self.device
            .destroy_descriptor_set_layout(self.descriptor_layout);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_clip_is_translated_scaled_and_intersected_with_the_framebuffer() {
        let pos = [100., 50.];
        let scale = [2., 3.];
        let size = [200., 300.];
        let scissor = overlay_scissor(Some([90., 60., 130., 160.]), pos, scale, size).unwrap();
        assert_eq!([scissor.offset.x, scissor.offset.y], [0, 30]);
        assert_eq!([scissor.extent.width, scissor.extent.height], [60, 270]);
        assert!(overlay_scissor(Some([80., 60., 90., 160.]), pos, scale, size).is_none());
    }
}
