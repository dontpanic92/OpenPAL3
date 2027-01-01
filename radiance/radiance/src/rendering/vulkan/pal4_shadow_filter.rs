use super::allocator::DeviceAllocator;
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
const PROJECTED_ADJUST: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/pal4_shadow_projected_adjust.frag.spv"
));

pub(super) enum Pal4ShadowReceiver {
    Projected,
    ProjectedAdjusted(ProjectedMaskLevels),
    WorldTriangles,
}

/// Top and bottom colors of the retail untextured post-filter quad.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ProjectedMaskLevels([u8; 2]);

impl ProjectedMaskLevels {
    pub(super) fn new(strength: f32, depth_fade: Option<(f32, f32)>) -> Self {
        let bottom = (((1. - f64::from(strength).abs()) * 255.) as f32).round_ties_even() as i32;
        if let Some((reach, radius)) = depth_fade {
            let offset = (255. - f64::from(reach) / f64::from(radius) * 96.) as i32;
            let offset = offset.clamp(0, 255);
            let bottom = bottom.saturating_add(offset).clamp(0, 255);
            let top = ((bottom + 255) / 2 + offset).min(255);
            Self([top as u8, bottom as u8])
        } else {
            Self([bottom.clamp(0, 255) as u8; 2])
        }
    }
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
    adjustment_layout: vk::PipelineLayout,
    adjustment_pipeline: vk::Pipeline,
    projected_adjust: Option<ProjectedMaskLevels>,
    targets: Vec<(ImageView, Image)>,
    framebuffers: Vec<vk::Framebuffer>,
}

impl Pal4ShadowFilter {
    pub(super) fn new(
        device: Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        source: vk::ImageView,
        address: vk::SamplerAddressMode,
        receiver: Pal4ShadowReceiver,
    ) -> Result<Self, Box<dyn Error>> {
        let invert = matches!(receiver, Pal4ShadowReceiver::WorldTriangles);
        let projected_adjust = match receiver {
            Pal4ShadowReceiver::ProjectedAdjusted(levels) => Some(levels),
            _ => None,
        };
        let target_count = if invert || projected_adjust.is_some() {
            3
        } else {
            2
        };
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
            adjustment_layout: vk::PipelineLayout::null(),
            adjustment_pipeline: vk::Pipeline::null(),
            projected_adjust,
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
            let extent = if i == 2 && invert {
                SOURCE_EXTENT
            } else {
                EXTENT
            };
            let mut usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED;
            if i == filter.output_index() {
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
        if invert || filter.projected_adjust.is_some() {
            let (code, constants, extent) = if invert {
                (INVERT, 0, SOURCE_EXTENT)
            } else {
                (PROJECTED_ADJUST, 8, EXTENT)
            };
            filter.shaders[2] = BloomPass::create_shader_module(device, code)?;
            (filter.adjustment_layout, filter.adjustment_pipeline) =
                BloomPass::create_fullscreen_pipeline(
                    device,
                    filter.shaders[0],
                    filter.shaders[2],
                    filter.set_layout,
                    constants,
                    filter.render_pass,
                    extent,
                    false,
                )?;
        }
        Ok(filter)
    }

    pub(super) fn filtered_view(&self) -> vk::ImageView {
        self.targets[self.output_index()].0.vk_image_view()
    }

    fn output_index(&self) -> usize {
        if self.projected_adjust.is_some() {
            2
        } else {
            0
        }
    }

    /// Reads the 64 × 64 proxy raster in SHADER_READ_ONLY_OPTIMAL and leaves
    /// the 32 × 32 result in the same layout, ready for the receiver.
    pub(super) fn record(&self, cb: vk::CommandBuffer) {
        let source = if self.adjustment_pipeline != vk::Pipeline::null()
            && self.projected_adjust.is_none()
        {
            self.record_pass(
                cb,
                0,
                2,
                SOURCE_EXTENT,
                (self.adjustment_layout, self.adjustment_pipeline),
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
                Some([offset; 2]),
            );
        }
        if let Some(levels) = &self.projected_adjust {
            self.record_pass(
                cb,
                1,
                self.output_index(),
                EXTENT,
                (self.adjustment_layout, self.adjustment_pipeline),
                Some(levels.0.map(|value| f32::from(value) / 255.)),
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
        params: Option<[f32; 2]>,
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
        if let Some([x, y]) = params {
            let [a, b, c, d] = x.to_ne_bytes();
            let [e, f, g, h] = y.to_ne_bytes();
            self.device.cmd_push_constants(
                cb,
                layout,
                vk::ShaderStageFlags::FRAGMENT,
                0,
                &[a, b, c, d, e, f, g, h],
            );
        }
        unsafe { self.device.vk_device().cmd_draw(cb, 3, 1, 0, 0) };
        self.device.cmd_end_render_pass(cb);
    }

    pub(super) fn filtered_image(&self) -> vk::Image {
        self.targets[self.output_index()].1.vk_image()
    }
}

impl Drop for Pal4ShadowFilter {
    fn drop(&mut self) {
        self.device.destroy_pipeline(self.pipeline);
        self.device.destroy_pipeline_layout(self.layout);
        self.device.destroy_pipeline(self.adjustment_pipeline);
        self.device.destroy_pipeline_layout(self.adjustment_layout);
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

#[cfg(test)]
mod tests {
    use super::ProjectedMaskLevels;

    #[test]
    fn projected_mask_quad_colors_match_retail_replay() {
        for (strength, fade, expected) in [
            (1., None, [0, 0]),
            (0.5, None, [128, 128]),
            (-0.5, None, [128, 128]),
            (0., None, [255, 255]),
            (1., Some((69., 10.)), [127, 0]),
            (0.5, Some((20., 40.)), [255, 255]),
            (1., Some((69., 100.)), [255, 188]),
            (1., Some((0., 100.)), [255, 255]),
        ] {
            assert_eq!(ProjectedMaskLevels::new(strength, fade).0, expected);
        }
    }
}
