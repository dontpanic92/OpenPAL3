use super::allocator::DeviceAllocator;
use std::{collections::HashMap, error::Error, rc::Rc};

use ash::vk;

use crate::{math::Mat44, rendering::Pal4ShadowMaskBatch};

use super::{
    adhoc_command_runner::AdhocCommandRunner,
    bloom::BloomPass,
    buffer::{Buffer, BufferType},
    device::Device,
    image::Image,
    image_view::ImageView,
    pal4_shadow_filter::{FORMAT, Pal4ShadowFilter, Pal4ShadowReceiver, SOURCE_EXTENT as EXTENT},
    render_pass::RenderPass,
    sampler::Sampler,
    texture::VulkanTexture,
};
use crate::rendering::Pal4ShadowMaskVertex;

const VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal4_shadow_mask.vert.spv"));
const FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal4_shadow_mask.frag.spv"));

/// One material batch from the unlit, non-prelit proxy path. Bind a white
/// texture for batches where the original raster has no texture alpha.
pub(super) struct Pal4ShadowMaskMesh {
    vertices: Rc<Buffer>,
    indices: Buffer,
    texture: Rc<VulkanTexture>,
    sampler: Rc<Sampler>,
    model: Mat44,
}

impl Pal4ShadowMaskMesh {
    pub(super) fn upload_batches(
        batches: &[Pal4ShadowMaskBatch],
        device: &Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        runner: &Rc<AdhocCommandRunner>,
    ) -> Result<Vec<Rc<Self>>, Box<dyn Error>> {
        let mut vertices = HashMap::new();
        let mut textures = HashMap::new();
        let mut samplers = HashMap::new();
        let mut meshes = Vec::with_capacity(batches.len());
        for batch in batches {
            if batch.indices.is_empty()
                || !batch.indices.len().is_multiple_of(3)
                || batch.indices.len() > u32::MAX as usize
                || batch
                    .indices
                    .iter()
                    .any(|&i| i as usize >= batch.vertices.len())
            {
                return Err("invalid PAL4 shadow mask triangle indices".into());
            }
            let vertex = cached(&mut vertices, batch.vertices.as_ptr(), || {
                Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Vertex, &batch.vertices)
            })?;
            let texture = cached(
                &mut textures,
                batch.texture.as_ref().map(Rc::as_ptr),
                || {
                    let (pixels, width, height) = batch
                        .texture
                        .as_ref()
                        .map_or((&[255; 4][..], 1, 1), |image| {
                            (image.as_raw().as_slice(), image.width(), image.height())
                        });
                    if width == 0 || height == 0 {
                        return Err("empty PAL4 shadow mask texture".into());
                    }
                    VulkanTexture::from_buffer(pixels, 0, width, height, device, allocator, runner)
                },
            )?;
            let sampler = cached(&mut samplers, (batch.sampler, texture.mip_levels()), || {
                Ok(Sampler::new(
                    device.clone(),
                    &batch.sampler,
                    texture.mip_levels(),
                )?)
            })?;
            meshes.push(Rc::new(Self {
                vertices: vertex,
                indices: Buffer::new_dynamic_buffer_with_data(
                    allocator,
                    BufferType::Index,
                    &batch.indices,
                )?,
                texture,
                sampler,
                model: batch.model,
            }));
        }
        Ok(meshes)
    }
}

fn cached<K: Eq + std::hash::Hash, V>(
    cache: &mut HashMap<K, Rc<V>>,
    key: K,
    create: impl FnOnce() -> Result<V, Box<dyn Error>>,
) -> Result<Rc<V>, Box<dyn Error>> {
    use std::collections::hash_map::Entry;
    Ok(match cache.entry(key) {
        Entry::Occupied(entry) => entry.get().clone(),
        Entry::Vacant(entry) => entry.insert(Rc::new(create()?)).clone(),
    })
}

/// One source, depth buffer, and filter chain per actor and in-flight frame.
/// Mesh buffers and material bindings are immutable and may be shared.
pub(super) struct Pal4ShadowMask {
    device: Rc<Device>,
    filter: Pal4ShadowFilter,
    render_pass: RenderPass,
    color_view: ImageView,
    depth_view: ImageView,
    _color: Image,
    _depth: Image,
    framebuffer: vk::Framebuffer,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    shaders: [vk::ShaderModule; 2],
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    meshes: Vec<Rc<Pal4ShadowMaskMesh>>,
}

impl Pal4ShadowMask {
    pub(super) fn new(
        device: Rc<Device>,
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        allocator: &Rc<DeviceAllocator>,
        meshes: Vec<Rc<Pal4ShadowMaskMesh>>,
        filter_address: vk::SamplerAddressMode,
        receiver: Pal4ShadowReceiver,
    ) -> Result<Self, Box<dyn Error>> {
        let color = Image::new_color_attachment_image_with(
            allocator,
            EXTENT.width,
            EXTENT.height,
            FORMAT,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
        )?;
        let depth =
            Image::new_depth_image(instance, physical, allocator, EXTENT.width, EXTENT.height)?;
        let color_view =
            ImageView::new_color_image_view(device.clone(), color.vk_image(), FORMAT, 1)?;
        let depth_view =
            ImageView::new_depth_image_view(device.clone(), depth.vk_image(), depth.vk_format())?;
        let render_pass = RenderPass::try_new_offscreen(device.clone(), FORMAT, depth.vk_format())?;
        let filter = Pal4ShadowFilter::new(
            device.clone(),
            allocator,
            color_view.vk_image_view(),
            filter_address,
            receiver,
        )?;
        let mut mask = Self {
            device,
            filter,
            render_pass,
            color_view,
            depth_view,
            _color: color,
            _depth: depth,
            framebuffer: vk::Framebuffer::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            sets: Vec::new(),
            shaders: Default::default(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            meshes,
        };
        let device = &mask.device;
        let attachments = [
            mask.color_view.vk_image_view(),
            mask.depth_view.vk_image_view(),
        ];
        mask.framebuffer = device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(mask.render_pass.vk_render_pass())
                .attachments(&attachments)
                .width(EXTENT.width)
                .height(EXTENT.height)
                .layers(1),
        )?;
        let ty = vk::DescriptorType::COMBINED_IMAGE_SAMPLER;
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(ty)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        mask.set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
        )?;
        let count = u32::try_from(mask.meshes.len())?;
        if count != 0 {
            let sizes = [vk::DescriptorPoolSize::default()
                .ty(ty)
                .descriptor_count(count)];
            mask.pool = device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(count)
                    .pool_sizes(&sizes),
            )?;
            mask.sets = device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(mask.pool)
                    .set_layouts(&vec![mask.set_layout; mask.meshes.len()]),
            )?;
            for (&set, mesh) in mask.sets.iter().zip(&mask.meshes) {
                BloomPass::write_single_sampler(
                    device,
                    set,
                    mesh.texture.image_view().vk_image_view(),
                    mesh.sampler.vk_sampler(),
                );
            }
        }
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX)
            .size(64)];
        mask.layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&[mask.set_layout])
                .push_constant_ranges(&ranges),
        )?;
        mask.shaders[0] = BloomPass::create_shader_module(device, VERT)?;
        mask.shaders[1] = BloomPass::create_shader_module(device, FRAG)?;
        mask.pipeline = mask.create_pipeline()?;
        Ok(mask)
    }

    fn create_pipeline(&self) -> Result<vk::Pipeline, vk::Result> {
        // D3D9 uses the same factors for color and alpha in this path.
        ShadowPipelineInfo {
            shaders: self.shaders,
            layout: self.layout,
            render_pass: self.render_pass.vk_render_pass(),
            extent: Some(EXTENT),
            stride: std::mem::size_of::<Pal4ShadowMaskVertex>() as u32,
            attributes: &shadow_position_uv(std::mem::offset_of!(Pal4ShadowMaskVertex, uv)),
            depth_write: true,
            blend: vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .src_alpha_blend_factor(vk::BlendFactor::SRC_ALPHA)
                .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_write_mask(vk::ColorComponentFlags::RGBA),
        }
        .create(&self.device)
    }

    pub(super) fn filtered_view(&self) -> vk::ImageView {
        self.filter.filtered_view()
    }

    pub(super) fn filtered_image(&self) -> vk::Image {
        self.filter.filtered_image()
    }

    /// `actor_to_clip` uses Radiance's clip convention.
    /// Keep this mask alive until the submission and its readers finish.
    pub(super) fn record(&self, cb: vk::CommandBuffer, actor_to_clip: &Mat44) {
        let clear = [
            vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: [1.0, 1.0, 1.0, 0.0],
                },
            },
            vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 1.0,
                    stencil: 0,
                },
            },
        ];
        let begin = vk::RenderPassBeginInfo::default()
            .render_pass(self.render_pass.vk_render_pass())
            .framebuffer(self.framebuffer)
            .render_area(vk::Rect2D::default().extent(EXTENT))
            .clear_values(&clear);
        self.device
            .cmd_begin_render_pass(cb, &begin, vk::SubpassContents::INLINE);
        self.device
            .cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
        for (mesh, &set) in self.meshes.iter().zip(&self.sets) {
            let matrix = Mat44::multiplied(actor_to_clip, &mesh.model);
            push_shadow_transform(&self.device, cb, self.layout, &matrix);
            self.device.cmd_bind_descriptor_sets(
                cb,
                vk::PipelineBindPoint::GRAPHICS,
                self.layout,
                0,
                &[set],
                &[],
            );
            self.device
                .cmd_bind_vertex_buffers(cb, 0, &[mesh.vertices.vk_buffer()], &[0]);
            self.device.cmd_bind_index_buffer(
                cb,
                mesh.indices.vk_buffer(),
                0,
                vk::IndexType::UINT16,
            );
            self.device
                .cmd_draw_indexed(cb, mesh.indices.element_count(), 1, 0, 0, 0);
        }
        self.device.cmd_end_render_pass(cb);
        self.filter.record(cb);
    }
}

pub(super) fn shadow_position_uv(uv_offset: usize) -> [vk::VertexInputAttributeDescription; 2] {
    [
        vk::VertexInputAttributeDescription::default().format(vk::Format::R32G32B32_SFLOAT),
        vk::VertexInputAttributeDescription::default()
            .location(1)
            .format(vk::Format::R32G32_SFLOAT)
            .offset(uv_offset as u32),
    ]
}

pub(super) fn push_shadow_transform(
    device: &Device,
    cb: vk::CommandBuffer,
    layout: vk::PipelineLayout,
    matrix: &Mat44,
) {
    let mut bytes = [0; 64];
    for (&value, output) in matrix
        .floats()
        .iter()
        .flatten()
        .zip(bytes.chunks_exact_mut(4))
    {
        output.copy_from_slice(&value.to_ne_bytes());
    }
    device.cmd_push_constants(cb, layout, vk::ShaderStageFlags::VERTEX, 0, &bytes);
}

pub(super) struct ShadowPipelineInfo<'a> {
    pub shaders: [vk::ShaderModule; 2],
    pub layout: vk::PipelineLayout,
    pub render_pass: vk::RenderPass,
    pub extent: Option<vk::Extent2D>,
    pub stride: u32,
    pub attributes: &'a [vk::VertexInputAttributeDescription],
    pub depth_write: bool,
    pub blend: vk::PipelineColorBlendAttachmentState,
}

impl ShadowPipelineInfo<'_> {
    pub fn create(self, device: &Device) -> Result<vk::Pipeline, vk::Result> {
        let stages = [vk::ShaderStageFlags::VERTEX, vk::ShaderStageFlags::FRAGMENT]
            .into_iter()
            .zip(self.shaders)
            .map(|(stage, module)| {
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(stage)
                    .module(module)
                    .name(c"main")
            })
            .collect::<Vec<_>>();
        let bindings = [vk::VertexInputBindingDescription::default().stride(self.stride)];
        let vertex = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&bindings)
            .vertex_attribute_descriptions(self.attributes);
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let mut viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let mut dynamic = vk::PipelineDynamicStateCreateInfo::default();
        let viewports;
        let scissors;
        // Slice must outlive the `create_graphics_pipelines` call below (see
        // the note in pipeline.rs about temporaries handed to ash builders).
        let viewport_dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        if let Some(extent) = self.extent {
            viewports = [vk::Viewport::default()
                .width(extent.width as f32)
                .height(extent.height as f32)
                .max_depth(1.0)];
            scissors = [vk::Rect2D::default().extent(extent)];
            viewport = viewport.viewports(&viewports).scissors(&scissors);
        } else {
            dynamic = dynamic.dynamic_states(&viewport_dynamic_states);
        }
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::BACK)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(self.depth_write)
            .depth_compare_op(vk::CompareOp::LESS_OR_EQUAL);
        let blend = vk::PipelineColorBlendStateCreateInfo::default()
            .attachments(std::slice::from_ref(&self.blend));
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(self.layout)
            .render_pass(self.render_pass);
        match device.create_graphics_pipelines(&[info]) {
            Ok(pipelines) => Ok(pipelines[0]),
            Err((pipelines, error)) => {
                for pipeline in pipelines {
                    device.destroy_pipeline(pipeline);
                }
                Err(error)
            }
        }
    }
}

impl Drop for Pal4ShadowMask {
    fn drop(&mut self) {
        self.device.destroy_pipeline(self.pipeline);
        self.device.destroy_pipeline_layout(self.layout);
        for shader in self.shaders {
            self.device.destroy_shader_module(shader);
        }
        self.device.destroy_descriptor_pool(self.pool);
        self.device.destroy_descriptor_set_layout(self.set_layout);
        self.device.destroy_framebuffer(self.framebuffer);
    }
}
