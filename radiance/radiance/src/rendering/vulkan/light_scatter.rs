use super::allocator::DeviceAllocator;
use std::{error::Error, rc::Rc};

use ash::vk;

use super::{
    bloom::BloomPass, descriptor_managers::DescriptorManager, device::Device,
    draw_frame::DrawFrame, image::Image, image_view::ImageView, pipeline_manager::PipelineManager,
    render_object::VulkanRenderObject, render_pass::RenderPass, shadow_map::ShadowMap,
    swapchain::SwapChain, uniform_buffers::PerFrameUniformBuffer,
    water_reflection::WaterCameraFrames,
};
use crate::{
    math::{Rect, Vec3},
    rendering::DepthMode,
    scene::Camera,
};

pub(super) fn scatter_constants(
    camera: &Camera,
    position: Vec3,
    exposure: f32,
    rect: Rect,
    extent: vk::Extent2D,
) -> Option<[f32; 8]> {
    let matrix = camera.transform().matrix();
    let axis = |c| Vec3::new(matrix[0][c], matrix[1][c], matrix[2][c]);
    if !(exposure > 0.0 && exposure.is_finite()) {
        return None;
    }
    let eye = camera.transform().position();
    let offset = Vec3::sub(&position, &eye);
    if !offset.norm2().is_finite() {
        return None;
    }
    let projection = camera.projection_matrix();
    let project = |offset: Vec3| {
        let depth = -Vec3::dot(&offset, &axis(2));
        if depth == 0.0 {
            return (false, [0.0; 2]);
        }
        let x = Vec3::dot(&offset, &axis(0)) * projection[0][0] / depth;
        let y = Vec3::dot(&offset, &axis(1)) * projection[1][1] / depth;
        let in_front = depth.trunc() > 0.0;
        let sign = if in_front { 1.0 } else { -1.0 };
        (
            in_front,
            [
                (rect.width * (0.5 + 0.5 * x)).trunc() * sign,
                (rect.height * (0.5 - 0.5 * y)).trunc() * sign,
            ],
        )
    };
    let [min_x, min_y, max_x, max_y] = [
        rect.x / extent.width as f32,
        rect.y / extent.height as f32,
        (rect.x + rect.width) / extent.width as f32,
        (rect.y + rect.height) / extent.height as f32,
    ];
    let forward = axis(2);
    let horizontal = |v: Vec3| Vec3::normalized(&Vec3::new(v.x, 0.0, v.z));
    let dot = Vec3::dot(&horizontal(forward), &horizontal(offset)).clamp(-1.0, 1.0);
    const RETAIL_PI: f32 = 314_160.0 / 100_000.0;
    let degrees = (dot.acos() * 180.0 / RETAIL_PI).trunc();
    let mut decay = 0.9 + ((degrees / 180.0 - 0.5) / 5.0).max(0.0);
    let (in_front, mut anchor) = project(offset);
    if !in_front {
        let opposite = Vec3::new(-position.x, position.y, -position.z);
        let (in_front, retry) = project(Vec3::sub(&opposite, &eye));
        anchor = retry;
        if !in_front {
            decay = 0.9;
        }
    }
    Some([
        (rect.x + anchor[0].clamp(0.0, rect.width)) / extent.width as f32,
        (rect.y + anchor[1].clamp(0.0, rect.height)) / extent.height as f32,
        decay,
        exposure,
        min_x,
        min_y,
        max_x,
        max_y,
    ])
}

#[derive(Default)]
struct Target {
    source_fb: vk::Framebuffer,
    radial_fb: vk::Framebuffer,
    source_set: vk::DescriptorSet,
    radial_set: vk::DescriptorSet,
    views: Vec<ImageView>,
    images: Vec<Image>,
}

pub(super) struct LightScatterPass {
    device: Rc<Device>,
    pipelines: PipelineManager,
    camera_frames: WaterCameraFrames,
    radial_extent: vk::Extent2D,
    source_extent: vk::Extent2D,
    targets: Vec<Target>,
    radial_pass: vk::RenderPass,
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    shaders: Vec<vk::ShaderModule>,
    radial: (vk::PipelineLayout, vk::Pipeline),
    composite: (vk::PipelineLayout, vk::Pipeline),
}

impl LightScatterPass {
    pub fn new(
        device: Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        descriptors: &Rc<DescriptorManager>,
        format: vk::Format,
        depth_format: vk::Format,
        depth_views: &[ImageView],
        shadow_map: &ShadowMap,
        source_extent: vk::Extent2D,
        output_extent: vk::Extent2D,
        output_pass: vk::RenderPass,
    ) -> Result<Self, Box<dyn Error>> {
        let image_count = depth_views.len();
        let radial_extent = vk::Extent2D {
            width: (source_extent.width / 4).max(1),
            height: (source_extent.height / 4).max(1),
        };
        let pass = RenderPass::for_scatter_source(device.clone(), format, depth_format)?;
        let pipelines = PipelineManager::with_render_pass(
            device.clone(),
            descriptors,
            format,
            depth_format,
            source_extent,
            pass,
        )
        .for_scatter_source();
        let camera_frames =
            WaterCameraFrames::new(allocator, descriptors.clone(), shadow_map, image_count)?;
        let mut this = Self {
            device,
            pipelines,
            camera_frames,
            radial_extent,
            source_extent,
            targets: Vec::with_capacity(image_count),
            radial_pass: vk::RenderPass::null(),
            sampler: vk::Sampler::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            shaders: Vec::new(),
            radial: Default::default(),
            composite: Default::default(),
        };
        let device = &this.device;
        this.radial_pass = BloomPass::create_bloom_render_pass(device, format)?;
        this.sampler = device.create_sampler(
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
        this.set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
        )?;
        let set_count = (image_count * 2) as u32;
        let sizes = [vk::DescriptorPoolSize::default()
            .ty(ty)
            .descriptor_count(set_count)];
        this.pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(set_count)
                .pool_sizes(&sizes),
        )?;
        let layouts = vec![this.set_layout; set_count as usize];
        let sets = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(this.pool)
                .set_layouts(&layouts),
        )?;
        for (pair, depth_view) in sets.chunks_exact(2).zip(depth_views) {
            this.targets.push(Target {
                source_set: pair[0],
                radial_set: pair[1],
                ..Target::default()
            });
            let target = this.targets.last_mut().unwrap();
            let depth_handle = depth_view.vk_image_view();
            for (source, set) in [(true, target.source_set), (false, target.radial_set)] {
                let extent = if source { source_extent } else { radial_extent };
                let color = Image::new_color_attachment_image_with(
                    allocator,
                    extent.width,
                    extent.height,
                    format,
                    vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
                )?;
                let view =
                    ImageView::new_color_image_view(device.clone(), color.vk_image(), format, 1)?;
                let handle = view.vk_image_view();
                target.images.push(color);
                target.views.push(view);
                let attachments = [handle, depth_handle];
                let fb = device.create_framebuffer(
                    &vk::FramebufferCreateInfo::default()
                        .render_pass(if source {
                            this.pipelines.render_pass().vk_render_pass()
                        } else {
                            this.radial_pass
                        })
                        .attachments(&attachments[..if source { 2 } else { 1 }])
                        .width(extent.width)
                        .height(extent.height)
                        .layers(1),
                )?;
                if source {
                    target.source_fb = fb;
                } else {
                    target.radial_fb = fb;
                }
                BloomPass::write_single_sampler(device, set, handle, this.sampler);
            }
        }
        for bytes in [
            include_bytes!(concat!(env!("OUT_DIR"), "/bloom.vert.spv")).as_slice(),
            include_bytes!(concat!(env!("OUT_DIR"), "/light_scatter.frag.spv")).as_slice(),
            include_bytes!(concat!(env!("OUT_DIR"), "/bloom_blur.frag.spv")).as_slice(),
        ] {
            this.shaders
                .push(BloomPass::create_shader_module(device, bytes)?);
        }
        this.radial = BloomPass::create_fullscreen_pipeline(
            device,
            this.shaders[0],
            this.shaders[1],
            this.set_layout,
            32,
            this.radial_pass,
            radial_extent,
            false,
        )?;
        this.composite = BloomPass::create_fullscreen_pipeline(
            device,
            this.shaders[0],
            this.shaders[2],
            this.set_layout,
            8,
            output_pass,
            output_extent,
            true,
        )?;
        Ok(this)
    }

    pub fn record(
        &mut self,
        cmd: vk::CommandBuffer,
        index: usize,
        rect: Rect,
        constants: &[f32; 8],
        camera: &PerFrameUniformBuffer,
        opaque: &[Rc<VulkanRenderObject>],
        sun: &[Rc<VulkanRenderObject>],
        frame: &DrawFrame,
        clear: &[vk::ClearValue],
    ) -> ash::prelude::VkResult<()> {
        let target = &self.targets[index];
        let set = self.camera_frames.write(index, camera);
        let depth_stages = vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
            | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
        let depth_access = vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE;
        let depth_barrier = vk::MemoryBarrier::default()
            .src_access_mask(depth_access)
            .dst_access_mask(depth_access);
        self.device.cmd_pipeline_barrier(
            cmd,
            depth_stages,
            depth_stages,
            vk::DependencyFlags::BY_REGION,
            &[depth_barrier],
            &[],
            &[],
        );
        self.device.cmd_begin_render_pass(
            cmd,
            &vk::RenderPassBeginInfo::default()
                .render_pass(self.pipelines.render_pass().vk_render_pass())
                .framebuffer(target.source_fb)
                .render_area(vk::Rect2D::default().extent(self.source_extent))
                .clear_values(&clear[..1]),
            vk::SubpassContents::INLINE,
        );
        self.device.cmd_set_viewport(cmd, rect);
        let draws = opaque
            .iter()
            .filter(|object| object.material().key().depth == DepthMode::Skybox)
            .chain(sun.iter());
        if let Some(first) = draws.clone().next() {
            let layout = self
                .pipelines
                .create_pipeline_if_not_exist(first.material())?
                .pipeline_layout()
                .vk_pipeline_layout();
            self.device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                layout,
                0,
                &[set],
                &[],
            );
            SwapChain::draw_base_bucket(&self.device, &mut self.pipelines, cmd, draws, frame)?;
        }
        self.device.cmd_end_render_pass(cmd);
        self.device.cmd_pipeline_barrier(
            cmd,
            depth_stages,
            depth_stages,
            vk::DependencyFlags::BY_REGION,
            &[depth_barrier],
            &[],
            &[],
        );
        self.device.cmd_begin_render_pass(
            cmd,
            &vk::RenderPassBeginInfo::default()
                .render_pass(self.radial_pass)
                .framebuffer(target.radial_fb)
                .render_area(vk::Rect2D::default().extent(self.radial_extent))
                .clear_values(&clear[..1]),
            vk::SubpassContents::INLINE,
        );
        self.fullscreen(cmd, self.radial, target.source_set, constants);
        self.device.cmd_end_render_pass(cmd);
        Ok(())
    }

    pub fn composite(&self, cmd: vk::CommandBuffer, index: usize) {
        self.fullscreen(
            cmd,
            self.composite,
            self.targets[index].radial_set,
            &[0.0; 2],
        );
    }

    fn fullscreen(
        &self,
        cmd: vk::CommandBuffer,
        (layout, pipeline): (vk::PipelineLayout, vk::Pipeline),
        set: vk::DescriptorSet,
        constants: &[f32],
    ) {
        self.device
            .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
        self.device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::GRAPHICS,
            layout,
            0,
            &[set],
            &[],
        );
        let bytes = unsafe {
            std::slice::from_raw_parts(
                constants.as_ptr().cast::<u8>(),
                std::mem::size_of_val(constants),
            )
        };
        self.device
            .cmd_push_constants(cmd, layout, vk::ShaderStageFlags::FRAGMENT, 0, bytes);
        unsafe {
            self.device.vk_device().cmd_draw(cmd, 3, 1, 0, 0);
        }
    }
}

impl Drop for LightScatterPass {
    fn drop(&mut self) {
        for (layout, pipeline) in [self.radial, self.composite] {
            self.device.destroy_pipeline(pipeline);
            self.device.destroy_pipeline_layout(layout);
        }

        for &shader in &self.shaders {
            self.device.destroy_shader_module(shader);
        }
        self.device.destroy_descriptor_pool(self.pool);
        self.device.destroy_descriptor_set_layout(self.set_layout);
        self.device.destroy_sampler(self.sampler);
        for target in &self.targets {
            self.device.destroy_framebuffer(target.source_fb);
            self.device.destroy_framebuffer(target.radial_fb);
        }
        self.device.destroy_render_pass(self.radial_pass);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scatter_retries_behind_camera_sun_and_clamps_offscreen_anchors() {
        let mut camera = Camera::new();
        camera
            .transform_mut()
            .set_position(&Vec3::new(1.0, 0.0, 1.0));
        let rect = Rect::new(7.0, 9.0, 101.0, 81.0);
        let extent = vk::Extent2D {
            width: 120,
            height: 100,
        };
        let constants =
            |position| scatter_constants(&camera, position, 0.12, rect, extent).unwrap();
        let front = constants(Vec3::new(0.0, 0.0, -100.0));
        let retry = constants(Vec3::new(0.0, 0.0, 100.0));
        assert_eq!(retry[..2], front[..2]);
        assert!(front[2] > retry[2]);
        assert_eq!(constants(Vec3::new(1000.0, 0.0, -20.0))[0], 108.0 / 120.0);
        assert_eq!(front[1], 49.0 / 100.0);

        camera
            .transform_mut()
            .set_position(&Vec3::new(0.0, 0.0, -100.0));
        let missed =
            scatter_constants(&camera, Vec3::new(0.0, 0.0, 10.0), 0.12, rect, extent).unwrap();
        assert_eq!(missed[..3], [7.0 / 120.0, 9.0 / 100.0, 0.9]);
    }
}
