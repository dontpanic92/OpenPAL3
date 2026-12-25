use std::{
    error::Error,
    rc::{Rc, Weak},
};

use ash::vk;

use crate::{
    math::Mat44,
    rendering::{AddressMode, Pal4ShadowMaskBatch, Pal4ShadowReceiverVertex, Pal4WorldShadow},
};

use super::{
    adhoc_command_runner::AdhocCommandRunner,
    bloom::BloomPass,
    buffer::{Buffer, BufferType},
    device::Device,
    pal4_shadow_filter::Pal4ShadowReceiver,
    pal4_shadow_mask::{
        Pal4ShadowMask, Pal4ShadowMaskMesh, ShadowPipelineInfo, push_shadow_transform,
        shadow_position_uv,
    },
    sampler::vk_address,
};

const VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal4_shadow_receiver.vert.spv"));
const FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal4_shadow_receiver.frag.spv"));

pub(super) struct Pal4WorldShadowDraw {
    device: Rc<Device>,
    mask: Pal4ShadowMask,
    vertices: Buffer,
    vertex_count: u32,
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    layout: vk::PipelineLayout,
    shaders: [vk::ShaderModule; 2],
    pipeline: vk::Pipeline,
}

impl Pal4WorldShadowDraw {
    pub(super) fn new(
        device: Rc<Device>,
        allocator: &Rc<vk_mem::Allocator>,
        render_pass: vk::RenderPass,
        mask: Pal4ShadowMask,
        vertices: &[Pal4ShadowReceiverVertex],
    ) -> Result<Self, Box<dyn Error>> {
        let vertex_count = receiver_vertex_count(vertices)?;
        let vertices =
            Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Vertex, vertices)?;
        let mut draw = Self {
            device,
            mask,
            vertices,
            vertex_count,
            sampler: vk::Sampler::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            set: vk::DescriptorSet::null(),
            layout: vk::PipelineLayout::null(),
            shaders: Default::default(),
            pipeline: vk::Pipeline::null(),
        };
        let device = &draw.device;
        draw.sampler = device.create_sampler(
            &vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::LINEAR)
                .min_filter(vk::Filter::LINEAR)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
        )?;
        let ty = vk::DescriptorType::COMBINED_IMAGE_SAMPLER;
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(ty)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        draw.set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
        )?;
        draw.pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(1)
                .pool_sizes(&[vk::DescriptorPoolSize::default().ty(ty).descriptor_count(1)]),
        )?;
        draw.set = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(draw.pool)
                .set_layouts(&[draw.set_layout]),
        )?[0];
        BloomPass::write_single_sampler(device, draw.set, draw.mask.filtered_view(), draw.sampler);
        draw.layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&[draw.set_layout])
                .push_constant_ranges(&[vk::PushConstantRange::default()
                    .stage_flags(vk::ShaderStageFlags::VERTEX)
                    .size(64)]),
        )?;
        draw.shaders[0] = BloomPass::create_shader_module(device, VERT)?;
        draw.shaders[1] = BloomPass::create_shader_module(device, FRAG)?;
        let [position, uv] = shadow_position_uv(std::mem::offset_of!(Pal4ShadowReceiverVertex, uv));
        draw.pipeline = ShadowPipelineInfo {
            shaders: draw.shaders,
            layout: draw.layout,
            render_pass,
            extent: None,
            stride: std::mem::size_of::<Pal4ShadowReceiverVertex>() as u32,
            attributes: &[
                position,
                uv,
                vk::VertexInputAttributeDescription::default()
                    .location(2)
                    .format(vk::Format::R32_SFLOAT)
                    .offset(std::mem::offset_of!(Pal4ShadowReceiverVertex, intensity) as u32),
            ],
            depth_write: false,
            blend: vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::ZERO)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_COLOR)
                .color_write_mask(
                    vk::ColorComponentFlags::R
                        | vk::ColorComponentFlags::G
                        | vk::ColorComponentFlags::B,
                ),
        }
        .create(device)?;
        Ok(draw)
    }

    fn update_vertices(
        &mut self,
        allocator: &Rc<vk_mem::Allocator>,
        vertices: &[Pal4ShadowReceiverVertex],
    ) -> Result<(), Box<dyn Error>> {
        let count = receiver_vertex_count(vertices)?;
        if count > self.vertices.element_count() {
            self.vertices =
                Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Vertex, vertices)?;
        } else {
            self.vertices.try_copy_memory_from(vertices)?;
        }
        self.vertex_count = count;
        Ok(())
    }

    pub(super) fn record_mask(&self, cb: vk::CommandBuffer, actor_to_clip: &Mat44) {
        self.mask.record(cb, actor_to_clip);
    }

    /// Record after the opaque depth is populated, inside the compatible main pass.
    pub(super) fn record_receivers(
        &self,
        cb: vk::CommandBuffer,
        world_to_clip: &Mat44,
        scissor: vk::Rect2D,
    ) {
        let device = &self.device;
        device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
        unsafe {
            device.vk_device().cmd_set_scissor(cb, 0, &[scissor]);
        }
        push_shadow_transform(device, cb, self.layout, world_to_clip);
        device.cmd_bind_descriptor_sets(
            cb,
            vk::PipelineBindPoint::GRAPHICS,
            self.layout,
            0,
            &[self.set],
            &[],
        );
        device.cmd_bind_vertex_buffers(cb, 0, &[self.vertices.vk_buffer()], &[0]);
        unsafe {
            device.vk_device().cmd_draw(cb, self.vertex_count, 1, 0, 0);
        }
    }
}

fn receiver_vertex_count(vertices: &[Pal4ShadowReceiverVertex]) -> Result<u32, Box<dyn Error>> {
    if vertices.is_empty() || !vertices.len().is_multiple_of(3) {
        return Err("invalid PAL4 shadow receiver triangle list".into());
    }
    Ok(u32::try_from(vertices.len())?)
}

type ProxySource = Weak<[Pal4ShadowMaskBatch]>;

struct CachedShadowDraw {
    source: ProxySource,
    address: AddressMode,
    pass: vk::RenderPass,
    actor_to_clip: Mat44,
    draw: Pal4WorldShadowDraw,
}

#[derive(Default)]
pub(super) struct Pal4WorldShadowCache {
    meshes: Vec<(ProxySource, Vec<Rc<Pal4ShadowMaskMesh>>)>,
    images: Vec<Vec<CachedShadowDraw>>,
}

impl Pal4WorldShadowCache {
    /// Call only when no GPU submission is using this image slot.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        &mut self,
        image: usize,
        pass: vk::RenderPass,
        projections: &[Pal4WorldShadow],
        device: &Rc<Device>,
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        allocator: &Rc<vk_mem::Allocator>,
        runner: &Rc<AdhocCommandRunner>,
    ) {
        if image >= self.images.len() {
            if projections.is_empty() {
                return;
            }
            self.images.resize_with(image + 1, Vec::new);
        }
        let current = &mut self.images[image];
        let mut previous = std::mem::take(current);
        self.meshes.retain(|(source, _)| source.strong_count() != 0);
        for projection in projections {
            if projection.batches.is_empty() || projection.receivers.is_empty() {
                continue;
            }
            let source = Rc::downgrade(&projection.batches);
            let result = if let Some(slot) = previous.iter().position(|cached| {
                cached.source.ptr_eq(&source)
                    && cached.address == projection.filter_address
                    && cached.pass == pass
            }) {
                let mut cached = previous.swap_remove(slot);
                cached.actor_to_clip = projection.actor_to_clip;
                cached
                    .draw
                    .update_vertices(allocator, &projection.receivers)
                    .map(|()| cached)
            } else {
                (|| {
                    let meshes = if let Some((_, meshes)) =
                        self.meshes.iter().find(|(cached, _)| source.ptr_eq(cached))
                    {
                        meshes.clone()
                    } else {
                        let meshes = Pal4ShadowMaskMesh::upload_batches(
                            &projection.batches,
                            device,
                            allocator,
                            runner,
                        )?;
                        self.meshes.push((source.clone(), meshes.clone()));
                        meshes
                    };
                    let mask = Pal4ShadowMask::new(
                        device.clone(),
                        instance,
                        physical,
                        allocator,
                        meshes,
                        vk_address(projection.filter_address),
                        Pal4ShadowReceiver::WorldTriangles,
                    )?;
                    Ok(CachedShadowDraw {
                        source,
                        address: projection.filter_address,
                        pass,
                        actor_to_clip: projection.actor_to_clip,
                        draw: Pal4WorldShadowDraw::new(
                            device.clone(),
                            allocator,
                            pass,
                            mask,
                            &projection.receivers,
                        )?,
                    })
                })()
            };
            match result {
                Ok(cached) => current.push(cached),
                Err(error) => log::error!("PAL4 world shadow preparation failed: {error}"),
            }
        }
    }

    pub(super) fn record_masks(&self, image: usize, command: vk::CommandBuffer) {
        for frame in self.images.get(image).into_iter().flatten() {
            frame.draw.record_mask(command, &frame.actor_to_clip);
        }
    }

    pub(super) fn record_receivers(
        &self,
        image: usize,
        command: vk::CommandBuffer,
        world_to_clip: &Mat44,
        scissor: vk::Rect2D,
    ) -> bool {
        let mut submitted = false;
        for frame in self.images.get(image).into_iter().flatten() {
            frame.draw.record_receivers(command, world_to_clip, scissor);
            submitted = true;
        }
        submitted
    }
}

impl Drop for Pal4WorldShadowDraw {
    fn drop(&mut self) {
        self.device.destroy_pipeline(self.pipeline);
        for shader in self.shaders {
            self.device.destroy_shader_module(shader);
        }
        self.device.destroy_pipeline_layout(self.layout);
        self.device.destroy_descriptor_pool(self.pool);
        self.device.destroy_descriptor_set_layout(self.set_layout);
        self.device.destroy_sampler(self.sampler);
    }
}
