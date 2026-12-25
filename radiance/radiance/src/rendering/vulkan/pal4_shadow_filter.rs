use std::{error::Error, rc::Rc};

use ash::vk;

use crate::rendering::PAL4_SHADOW_MASK_SIZE;

use super::{bloom::BloomPass, device::Device, image::Image, image_view::ImageView};

const SIZE: u32 = 32;
pub(super) const FILTERED_EXTENT: vk::Extent2D = vk::Extent2D {
    width: SIZE,
    height: SIZE,
};
use self::FILTERED_EXTENT as EXTENT;
pub(super) const SOURCE_EXTENT: vk::Extent2D = vk::Extent2D {
    width: PAL4_SHADOW_MASK_SIZE,
    height: PAL4_SHADOW_MASK_SIZE,
};
pub(super) const FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;
const VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bloom.vert.spv"));
const FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bloom_blur.frag.spv"));
const INVERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal4_shadow_invert.frag.spv"));

pub(super) enum Pal4ShadowReceiver {
    Projected,
    WorldTriangles,
}

/// One instance per independently sampled mask and in-flight frame. The
/// caller owns the source view and must keep it alive until recording and
/// execution finish. The filter does not modify the source raster.
pub(super) struct Pal4ShadowFilter {
    device: Rc<Device>,
    render_pass: vk::RenderPass,
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    shaders: [vk::ShaderModule; 3],
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    invert_layout: vk::PipelineLayout,
    invert_pipeline: vk::Pipeline,
    targets: Vec<(ImageView, Image)>,
    framebuffers: Vec<vk::Framebuffer>,
}

impl Pal4ShadowFilter {
    pub(super) fn new(
        device: Rc<Device>,
        allocator: &Rc<vk_mem::Allocator>,
        source: vk::ImageView,
        address: vk::SamplerAddressMode,
        receiver: Pal4ShadowReceiver,
    ) -> Result<Self, Box<dyn Error>> {
        let invert = matches!(receiver, Pal4ShadowReceiver::WorldTriangles);
        let target_count = if invert { 3 } else { 2 };
        let mut filter = Self {
            device,
            render_pass: vk::RenderPass::null(),
            sampler: vk::Sampler::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            sets: Default::default(),
            shaders: Default::default(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            invert_layout: vk::PipelineLayout::null(),
            invert_pipeline: vk::Pipeline::null(),
            targets: Vec::with_capacity(target_count),
            framebuffers: Vec::with_capacity(target_count),
        };
        let device = &filter.device;
        filter.render_pass = BloomPass::create_bloom_render_pass(device, FORMAT)?;
        filter.sampler = device.create_sampler(
            &vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::LINEAR)
                .min_filter(vk::Filter::LINEAR)
                .address_mode_u(address)
                .address_mode_v(address),
        )?;
        let ty = vk::DescriptorType::COMBINED_IMAGE_SAMPLER;
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(ty)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        filter.set_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
        )?;
        let layouts = vec![filter.set_layout; target_count + 1];
        let count = layouts.len() as u32;
        let sizes = [vk::DescriptorPoolSize::default()
            .ty(ty)
            .descriptor_count(count)];
        filter.pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(count)
                .pool_sizes(&sizes),
        )?;
        filter.sets = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(filter.pool)
                .set_layouts(&layouts),
        )?;
        BloomPass::write_single_sampler(device, filter.sets[0], source, filter.sampler);

        for i in 0..target_count {
            let extent = if i == 2 { SOURCE_EXTENT } else { EXTENT };
            let mut usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED;
            if i == 0 {
                usage |= vk::ImageUsageFlags::TRANSFER_SRC;
            }
            let image = Image::new_color_attachment_image_with(
                allocator,
                extent.width,
                extent.height,
                FORMAT,
                usage,
            )?;
            let view =
                ImageView::new_color_image_view(device.clone(), image.vk_image(), FORMAT, 1)?;
            let attachments = [view.vk_image_view()];
            filter.framebuffers.push(
                device.create_framebuffer(
                    &vk::FramebufferCreateInfo::default()
                        .render_pass(filter.render_pass)
                        .attachments(&attachments)
                        .width(extent.width)
                        .height(extent.height)
                        .layers(1),
                )?,
            );
            BloomPass::write_single_sampler(
                device,
                filter.sets[i + 1],
                attachments[0],
                filter.sampler,
            );
            filter.targets.push((view, image));
        }

        filter.shaders[0] = BloomPass::create_shader_module(device, VERT)?;
        filter.shaders[1] = BloomPass::create_shader_module(device, FRAG)?;
        (filter.layout, filter.pipeline) = BloomPass::create_fullscreen_pipeline(
            device,
            filter.shaders[0],
            filter.shaders[1],
            filter.set_layout,
            8,
            filter.render_pass,
            EXTENT,
            false,
        )?;
        if invert {
            filter.shaders[2] = BloomPass::create_shader_module(device, INVERT)?;
            (filter.invert_layout, filter.invert_pipeline) = BloomPass::create_fullscreen_pipeline(
                device,
                filter.shaders[0],
                filter.shaders[2],
                filter.set_layout,
                0,
                filter.render_pass,
                SOURCE_EXTENT,
                false,
            )?;
        }
        Ok(filter)
    }

    pub(super) fn filtered_view(&self) -> vk::ImageView {
        self.targets[0].0.vk_image_view()
    }

    /// Reads the 64 × 64 proxy raster in SHADER_READ_ONLY_OPTIMAL and leaves
    /// the 32 × 32 result in the same layout, ready for the receiver.
    pub(super) fn record(&self, cb: vk::CommandBuffer) {
        let source = if self.invert_pipeline != vk::Pipeline::null() {
            self.record_pass(
                cb,
                0,
                2,
                SOURCE_EXTENT,
                (self.invert_layout, self.invert_pipeline),
                None,
            );
            3
        } else {
            0
        };
        let half = 0.5 / SIZE as f32;
        // D3D9 samples an integer-start quad at integer pixel centers.
        // Subtract half a destination texel to match it with Vulkan UVs.
        for (src, dst, offset) in [
            (source, 0, 0.0),
            (1, 1, half),
            (2, 0, -half),
            (1, 1, half),
            (2, 0, -half),
        ] {
            self.record_pass(
                cb,
                src,
                dst,
                EXTENT,
                (self.layout, self.pipeline),
                Some(offset),
            );
        }
    }

    fn record_pass(
        &self,
        cb: vk::CommandBuffer,
        src: usize,
        dst: usize,
        extent: vk::Extent2D,
        (layout, pipeline): (vk::PipelineLayout, vk::Pipeline),
        offset: Option<f32>,
    ) {
        let clear = [vk::ClearValue::default()];
        let begin = vk::RenderPassBeginInfo::default()
            .render_pass(self.render_pass)
            .framebuffer(self.framebuffers[dst])
            .render_area(vk::Rect2D::default().extent(extent))
            .clear_values(&clear);
        self.device
            .cmd_begin_render_pass(cb, &begin, vk::SubpassContents::INLINE);
        self.device
            .cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, pipeline);
        self.device.cmd_bind_descriptor_sets(
            cb,
            vk::PipelineBindPoint::GRAPHICS,
            layout,
            0,
            &[self.sets[src]],
            &[],
        );
        if let Some(offset) = offset {
            let [a, b, c, d] = offset.to_ne_bytes();
            self.device.cmd_push_constants(
                cb,
                layout,
                vk::ShaderStageFlags::FRAGMENT,
                0,
                &[a, b, c, d, a, b, c, d],
            );
        }
        unsafe { self.device.vk_device().cmd_draw(cb, 3, 1, 0, 0) };
        self.device.cmd_end_render_pass(cb);
    }

    pub(super) fn filtered_image(&self) -> vk::Image {
        self.targets[0].1.vk_image()
    }
}

impl Drop for Pal4ShadowFilter {
    fn drop(&mut self) {
        self.device.destroy_pipeline(self.pipeline);
        self.device.destroy_pipeline_layout(self.layout);
        self.device.destroy_pipeline(self.invert_pipeline);
        self.device.destroy_pipeline_layout(self.invert_layout);
        for shader in self.shaders {
            self.device.destroy_shader_module(shader);
        }
        self.device.destroy_descriptor_pool(self.pool);
        self.device.destroy_descriptor_set_layout(self.set_layout);
        self.device.destroy_sampler(self.sampler);
        for &fb in &self.framebuffers {
            self.device.destroy_framebuffer(fb);
        }
        self.device.destroy_render_pass(self.render_pass);
    }
}
