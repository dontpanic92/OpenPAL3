use super::allocator::DeviceAllocator;
use std::{
    collections::HashMap,
    error::Error,
    rc::{Rc, Weak},
};

use ash::vk;

use crate::{
    comdef::IEntityExt,
    math::Mat44,
    rendering::{
        AddressMode, Pal4ProjectedShadow, Pal4ShadowMaskBatch, Pal4ShadowReceiverVertex,
        Pal4WorldShadow, ProgramDesc, ProgramKey,
    },
};

use super::{
    adhoc_command_runner::AdhocCommandRunner,
    bloom::BloomPass,
    buffer::{Buffer, BufferType},
    device::Device,
    pal4_shadow_filter::{Pal4ShadowReceiver, ProjectedMaskLevels},
    pal4_shadow_mask::{
        Pal4ShadowMask, Pal4ShadowMaskMesh, ShadowPipelineInfo, push_shadow_transform,
        shadow_position_uv,
    },
    render_object::VulkanRenderObject,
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
        allocator: &Rc<DeviceAllocator>,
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
        allocator: &Rc<DeviceAllocator>,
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

pub(super) struct ProjectedReceiverBinding {
    pub(super) layout: vk::DescriptorSetLayout,
    pub(super) set: vk::DescriptorSet,
    variants: &'static [(ProgramKey, &'static ProgramDesc)],
}

pub(super) type ProjectedBindings<'a> =
    HashMap<*const VulkanRenderObject, &'a ProjectedReceiverBinding>;

impl ProjectedReceiverBinding {
    pub(super) fn program(&self, key: ProgramKey) -> Option<&'static ProgramDesc> {
        self.variants
            .iter()
            .find_map(|&(base, variant)| (base == key).then_some(variant))
    }
}

struct ProjectedDraw {
    device: Rc<Device>,
    source: ProxySource,
    address: AddressMode,
    adjustment: Option<ProjectedMaskLevels>,
    actor_to_clip: Mat44,
    mask: Pal4ShadowMask,
    uniform: Buffer,
    pool: vk::DescriptorPool,
    sampler: vk::Sampler,
    binding: ProjectedReceiverBinding,
    objects: Vec<Rc<VulkanRenderObject>>,
}

impl ProjectedDraw {
    fn new(
        device: &Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        source: ProxySource,
        projection: &Pal4WorldShadow,
        projected: &Pal4ProjectedShadow,
        adjustment: Option<ProjectedMaskLevels>,
        mask: Pal4ShadowMask,
    ) -> Result<Self, Box<dyn Error>> {
        let uniform = Buffer::new_dynamic_buffer_with_data(
            allocator,
            BufferType::Uniform,
            &Self::params(projected),
        )?;
        let mut draw = Self {
            device: device.clone(),
            source,
            address: projection.filter_address,
            adjustment,
            actor_to_clip: projection.actor_to_clip,
            mask,
            uniform,
            pool: vk::DescriptorPool::null(),
            sampler: vk::Sampler::null(),
            binding: ProjectedReceiverBinding {
                layout: vk::DescriptorSetLayout::null(),
                set: vk::DescriptorSet::null(),
                variants: projected.variants,
            },
            objects: Vec::new(),
        };
        let types = [
            vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
            vk::DescriptorType::UNIFORM_BUFFER,
        ];
        let sizes = types.map(|ty| vk::DescriptorPoolSize::default().ty(ty).descriptor_count(1));
        let bindings = [0, 1].map(|index| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(index)
                .descriptor_type(types[index as usize])
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)
        });
        draw.binding.layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
        )?;
        draw.pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .pool_sizes(&sizes)
                .max_sets(1),
        )?;
        draw.binding.set = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(draw.pool)
                .set_layouts(&[draw.binding.layout]),
        )?[0];
        draw.sampler = device.create_sampler(
            &vk::SamplerCreateInfo::default()
                .min_filter(vk::Filter::LINEAR)
                .mag_filter(vk::Filter::LINEAR)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
        )?;
        BloomPass::write_single_sampler(
            device,
            draw.binding.set,
            draw.mask.filtered_view(),
            draw.sampler,
        );
        let info = [vk::DescriptorBufferInfo::default()
            .buffer(draw.uniform.vk_buffer())
            .range(48)];
        device.update_descriptor_sets(
            &[vk::WriteDescriptorSet::default()
                .dst_set(draw.binding.set)
                .dst_binding(1)
                .descriptor_type(types[1])
                .buffer_info(&info)],
            &[],
        );
        Ok(draw)
    }

    fn params(projected: &Pal4ProjectedShadow) -> [[f32; 4]; 3] {
        [
            projected.world_to_uv[0],
            projected.world_to_uv[1],
            [projected.strength, 0., 0., 0.],
        ]
    }
}

impl Drop for ProjectedDraw {
    fn drop(&mut self) {
        self.device.destroy_descriptor_pool(self.pool);
        self.device
            .destroy_descriptor_set_layout(self.binding.layout);
        self.device.destroy_sampler(self.sampler);
    }
}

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
    projected: Vec<Vec<ProjectedDraw>>,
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
        allocator: &Rc<DeviceAllocator>,
        runner: &Rc<AdhocCommandRunner>,
        owner: &Rc<super::descriptor_managers::DescriptorManager>,
    ) {
        self.meshes.retain(|(source, _)| source.strong_count() != 0);
        if image >= self.projected.len() && projections.iter().any(|p| p.projected.is_some()) {
            self.projected.resize_with(image + 1, Vec::new);
        }
        if let Some(current) = self.projected.get_mut(image) {
            let mut previous = std::mem::take(current);
            let limits = unsafe { instance.get_physical_device_properties(physical) }.limits;
            for projection in projections {
                let Some(projected) = &projection.projected else {
                    continue;
                };
                if projection.batches.is_empty() || projected.sectors.is_empty() {
                    continue;
                }
                if limits.max_bound_descriptor_sets < 5 {
                    log::warn!("PAL4 projected shadow requires five bound descriptor sets");
                    break;
                }
                let source = Rc::downgrade(&projection.batches);
                let adjustment = (projected.strength.abs() != 1. || projected.depth_fade.is_some())
                    .then(|| ProjectedMaskLevels::new(projected.strength, projected.depth_fade));
                let result = (|| -> Result<ProjectedDraw, Box<dyn Error>> {
                    if let Some(index) = previous.iter().position(|draw| {
                        draw.source.ptr_eq(&source)
                            && draw.address == projection.filter_address
                            && draw.adjustment == adjustment
                    }) {
                        let mut draw = previous.swap_remove(index);
                        draw.uniform
                            .try_copy_memory_from(&ProjectedDraw::params(projected))?;
                        draw.actor_to_clip = projection.actor_to_clip;
                        draw.binding.variants = projected.variants;
                        return Ok(draw);
                    }
                    let meshes = cached_proxy_meshes(
                        &mut self.meshes,
                        projection,
                        &source,
                        device,
                        allocator,
                        runner,
                    )?;
                    let mask = Pal4ShadowMask::new(
                        device.clone(),
                        instance,
                        physical,
                        allocator,
                        meshes,
                        vk_address(projection.filter_address),
                        adjustment.map_or(
                            Pal4ShadowReceiver::Projected,
                            Pal4ShadowReceiver::ProjectedAdjusted,
                        ),
                    )?;
                    ProjectedDraw::new(
                        device, allocator, source, projection, projected, adjustment, mask,
                    )
                })();
                match result {
                    Ok(mut draw) => {
                        draw.objects.clear();
                        let result =
                            projected
                                .sectors
                                .iter()
                                .enumerate()
                                .try_for_each(|(index, sector)| {
                                    if let Some(rendering) = sector.get_rendering_component() {
                                        rendering.check_vulkan_owner(owner, index)?;
                                        draw.objects.extend(
                                            rendering.vulkan_render_objects().iter().cloned(),
                                        );
                                    }
                                    Ok::<_, crate::rendering::DrawResourceError>(())
                                });
                        match result {
                            Ok(()) => current.push(draw),
                            Err(error) => {
                                log::warn!("skip Vulkan projected shadow receivers: {error}")
                            }
                        }
                    }
                    Err(error) => log::error!("PAL4 projected shadow preparation failed: {error}"),
                }
            }
        }
        if image >= self.images.len() {
            if projections.is_empty() {
                return;
            }
            self.images.resize_with(image + 1, Vec::new);
        }
        let current = &mut self.images[image];
        let mut previous = std::mem::take(current);
        for projection in projections {
            if projection.projected.is_some()
                || projection.batches.is_empty()
                || projection.receivers.is_empty()
            {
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
                    let meshes = cached_proxy_meshes(
                        &mut self.meshes,
                        projection,
                        &source,
                        device,
                        allocator,
                        runner,
                    )?;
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
        for frame in self.projected.get(image).into_iter().flatten() {
            frame.mask.record(command, &frame.actor_to_clip);
        }
    }

    pub(super) fn projected_bindings(&self, image: usize) -> ProjectedBindings<'_> {
        // One sector draw uses one replacement, not accumulated collision overlays.
        // Later eligible projectors replace earlier bindings for the same draw.
        self.projected
            .get(image)
            .into_iter()
            .flatten()
            .flat_map(|frame| {
                frame
                    .objects
                    .iter()
                    .map(|object| (Rc::as_ptr(object), &frame.binding))
            })
            .collect()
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

fn cached_proxy_meshes(
    cache: &mut Vec<(ProxySource, Vec<Rc<Pal4ShadowMaskMesh>>)>,
    projection: &Pal4WorldShadow,
    source: &ProxySource,
    device: &Rc<Device>,
    allocator: &Rc<DeviceAllocator>,
    runner: &Rc<AdhocCommandRunner>,
) -> Result<Vec<Rc<Pal4ShadowMaskMesh>>, Box<dyn Error>> {
    if let Some((_, meshes)) = cache.iter().find(|(cached, _)| source.ptr_eq(cached)) {
        return Ok(meshes.clone());
    }
    let meshes =
        Pal4ShadowMaskMesh::upload_batches(&projection.batches, device, allocator, runner)?;
    cache.push((source.clone(), meshes.clone()));
    Ok(meshes)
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
