use std::{error::Error, rc::Rc};

use ash::vk;

use super::{
    bloom::BloomPass, descriptor_managers::DescriptorManager, device::Device,
    draw_frame::DrawFrame, image::Image, image_view::ImageView, instance::Instance,
    pipeline_manager::PipelineManager, render_object::VulkanRenderObject, render_pass::RenderPass,
    swapchain::SwapChain,
};
use crate::{
    math::{Rect, Vec3},
    rendering::DepthMode,
    scene::Camera,
};

fn source_draw_is_background(
    depth: DepthMode,
    background: bool,
    render_last: bool,
) -> Option<bool> {
    if render_last {
        None
    } else if background || depth == DepthMode::Skybox {
        Some(true)
    } else if matches!(depth, DepthMode::TestWrite | DepthMode::TestWriteLessEqual) {
        Some(false)
    } else {
        None
    }
}

pub(super) fn scatter_constants(
    camera: &Camera,
    offset: Vec3,
    exposure: f32,
    rect: Rect,
    extent: vk::Extent2D,
) -> Option<[f32; 8]> {
    let matrix = camera.transform().matrix();
    let axis = |c| Vec3::new(matrix[0][c], matrix[1][c], matrix[2][c]);
    let depth = -Vec3::dot(&offset, &axis(2));
    if depth <= 0.0 || !depth.is_finite() || !(exposure > 0.0 && exposure.is_finite()) {
        return None;
    }
    let projection = camera.projection_matrix();
    let x = Vec3::dot(&offset, &axis(0)) * projection[0][0] / depth;
    let y = Vec3::dot(&offset, &axis(1)) * projection[1][1] / depth;
    let [min_x, min_y, max_x, max_y] = [
        rect.x / extent.width as f32,
        rect.y / extent.height as f32,
        (rect.x + rect.width) / extent.width as f32,
        (rect.y + rect.height) / extent.height as f32,
    ];
    let forward = axis(2);
    let horizontal = |v: Vec3| Vec3::normalized(&Vec3::new(v.x, 0.0, v.z));
    let dot = Vec3::dot(&horizontal(forward), &horizontal(offset)).clamp(-1.0, 1.0);
    let degrees = dot.acos().to_degrees().trunc();
    let decay = 0.9 + ((degrees / 180.0 - 0.5) / 5.0).max(0.0);
    Some([
        min_x + (max_x - min_x) * (0.5 + 0.5 * x).clamp(0.0, 1.0),
        min_y + (max_y - min_y) * (0.5 - 0.5 * y).clamp(0.0, 1.0),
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
    radial_extent: vk::Extent2D,
    output_extent: vk::Extent2D,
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
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: Rc<Device>,
        allocator: &Rc<vk_mem::Allocator>,
        descriptors: &Rc<DescriptorManager>,
        format: vk::Format,
        output_extent: vk::Extent2D,
        output_pass: vk::RenderPass,
        image_count: usize,
    ) -> Result<Self, Box<dyn Error>> {
        let radial_extent = vk::Extent2D {
            width: (output_extent.width / 4).max(1),
            height: (output_extent.height / 4).max(1),
        };
        let make_depth = || {
            Image::new_depth_image(
                instance.vk_instance(),
                physical_device,
                allocator,
                output_extent.width,
                output_extent.height,
            )
        };
        let depth = make_depth()?;
        let depth_format = depth.vk_format();
        let pass = RenderPass::new_offscreen(device.clone(), format, depth_format);
        let pipelines = PipelineManager::with_render_pass(
            device.clone(),
            descriptors,
            format,
            depth_format,
            output_extent,
            pass,
        )
        .for_scatter_source();
        let mut this = Self {
            device,
            pipelines,
            radial_extent,
            output_extent,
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
        let mut first_depth = Some(depth);
        for pair in sets.chunks_exact(2) {
            this.targets.push(Target {
                source_set: pair[0],
                radial_set: pair[1],
                ..Target::default()
            });
            let target = this.targets.last_mut().unwrap();
            let depth = match first_depth.take() {
                Some(depth) => depth,
                None => make_depth()?,
            };
            let depth_view =
                ImageView::new_depth_image_view(device.clone(), depth.vk_image(), depth_format)?;
            let depth_handle = depth_view.vk_image_view();
            target.images.push(depth);
            target.views.push(depth_view);
            for (source, set) in [(true, target.source_set), (false, target.radial_set)] {
                let extent = if source { output_extent } else { radial_extent };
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
        set: vk::DescriptorSet,
        buckets: [&[Rc<VulkanRenderObject>]; 3],
        frame: &DrawFrame,
        clear: &[vk::ClearValue],
    ) {
        let target = &self.targets[index];
        self.device.cmd_begin_render_pass(
            cmd,
            &vk::RenderPassBeginInfo::default()
                .render_pass(self.pipelines.render_pass().vk_render_pass())
                .framebuffer(target.source_fb)
                .render_area(vk::Rect2D::default().extent(self.output_extent))
                .clear_values(clear),
            vk::SubpassContents::INLINE,
        );
        self.device.cmd_set_viewport(cmd, rect);
        for background in [true, false] {
            let draws = buckets.into_iter().flatten().filter(|object| {
                let material = object.material();
                source_draw_is_background(
                    material.key().depth,
                    material.params().visibility_background,
                    material.params().render_last,
                ) == Some(background)
            });
            if let Some(first) = draws.clone().next() {
                let layout = self
                    .pipelines
                    .create_pipeline_if_not_exist(first.material())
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
                SwapChain::draw_bucket(&self.device, &mut self.pipelines, cmd, draws, frame);
            }
        }
        self.device.cmd_end_render_pass(cmd);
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
    fn scatter_only_masks_with_scene_depth_writers() {
        for depth in [
            DepthMode::TestOnly,
            DepthMode::TestOnlyLessEqual,
            DepthMode::Disabled,
        ] {
            assert_eq!(source_draw_is_background(depth, false, false), None);
        }
        for depth in [DepthMode::TestWrite, DepthMode::TestWriteLessEqual] {
            assert_eq!(source_draw_is_background(depth, false, false), Some(false));
        }
        assert_eq!(
            source_draw_is_background(DepthMode::TestOnly, true, false),
            Some(true),
            "a read-only sun is a light source, not a foreground occluder"
        );
        assert_eq!(
            source_draw_is_background(DepthMode::TestWrite, false, true),
            None
        );
    }
}
