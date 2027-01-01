use super::allocator::DeviceAllocator;
use std::{cell::RefCell, rc::Rc};

use ash::vk;

use super::{
    bloom::{BloomPass, FullscreenBlend},
    device::Device,
    image::Image,
    image_view::ImageView,
};

const COUNT: usize = 10;
const INTERVAL: f32 = 1. / 30.;

#[derive(Default)]
struct Ring {
    elapsed: f32,
    next: usize,
    valid: usize,
}

impl Ring {
    fn advance(&mut self, delta_sec: f32) -> Option<(usize, bool)> {
        self.elapsed += delta_sec;
        if self.elapsed < INTERVAL {
            return None;
        }
        self.elapsed = 0.;
        let result = (self.next, self.valid == COUNT);
        self.next = (self.next + 1) % COUNT;
        self.valid = (self.valid + 1).min(COUNT);
        Some(result)
    }

    fn draws(&self) -> impl Iterator<Item = (usize, u8)> + '_ {
        (0..self.valid).map(|age| {
            (
                (self.next + COUNT - 1 - age) % COUNT,
                (255 * (COUNT - age) / COUNT) as u8,
            )
        })
    }
}

pub(super) struct FrameHistoryPass {
    device: Rc<Device>,
    extent: vk::Extent2D,
    ring: RefCell<Ring>,
    targets: Vec<(ImageView, Image)>,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
}

impl FrameHistoryPass {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        device: Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        format: vk::Format,
        extent: vk::Extent2D,
        output_extent: vk::Extent2D,
        output_pass: vk::RenderPass,
        vertex: vk::ShaderModule,
        sampler: vk::Sampler,
        set_layout: vk::DescriptorSetLayout,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut pass = Self {
            device,
            extent,
            ring: RefCell::default(),
            targets: Vec::with_capacity(COUNT),
            pool: vk::DescriptorPool::null(),
            sets: Vec::new(),
            pipeline_layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
        };
        let sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(COUNT as u32)];
        pass.pool = pass.device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(COUNT as u32)
                .pool_sizes(&sizes),
        )?;
        pass.sets = pass.device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(pass.pool)
                .set_layouts(&[set_layout; COUNT]),
        )?;
        for &set in &pass.sets {
            let image = Image::new_color_attachment_image_with(
                allocator,
                extent.width,
                extent.height,
                format,
                vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
            )?;
            let view =
                ImageView::new_color_image_view(pass.device.clone(), image.vk_image(), format, 1)?;
            BloomPass::write_single_sampler(&pass.device, set, view.vk_image_view(), sampler);
            pass.targets.push((view, image));
        }
        let fragment = BloomPass::create_shader_module(
            &pass.device,
            include_bytes!(concat!(env!("OUT_DIR"), "/frame_history.frag.spv")),
        )?;
        let pipeline = BloomPass::create_fullscreen_pipeline_with_blend(
            &pass.device,
            vertex,
            fragment,
            set_layout,
            4,
            output_pass,
            output_extent,
            FullscreenBlend::SourceAlpha,
        );
        pass.device.destroy_shader_module(fragment);
        (pass.pipeline_layout, pass.pipeline) = pipeline?;
        Ok(pass)
    }

    pub(super) fn capture(&self, cmd: vk::CommandBuffer, source: vk::Image, delta_sec: f32) {
        let Some((slot, reused)) = self.ring.borrow_mut().advance(delta_sec) else {
            return;
        };
        let target = self.targets[slot].1.vk_image();
        use vk::{AccessFlags as Access, ImageLayout as Layout, PipelineStageFlags as Stage};
        let barrier = |image, old, new, src, dst| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .old_layout(old)
                .new_layout(new)
                .src_access_mask(src)
                .dst_access_mask(dst)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .subresource_range(
                    vk::ImageSubresourceRange::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .level_count(1)
                        .layer_count(1),
                )
        };
        self.device.cmd_pipeline_barrier(
            cmd,
            Stage::ALL_COMMANDS,
            Stage::TRANSFER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[
                barrier(
                    source,
                    Layout::SHADER_READ_ONLY_OPTIMAL,
                    Layout::TRANSFER_SRC_OPTIMAL,
                    Access::COLOR_ATTACHMENT_WRITE,
                    Access::TRANSFER_READ,
                ),
                barrier(
                    target,
                    if reused {
                        Layout::SHADER_READ_ONLY_OPTIMAL
                    } else {
                        Layout::UNDEFINED
                    },
                    Layout::TRANSFER_DST_OPTIMAL,
                    if reused {
                        Access::SHADER_READ
                    } else {
                        Access::empty()
                    },
                    Access::TRANSFER_WRITE,
                ),
            ],
        );
        let layer = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1);
        unsafe {
            self.device.vk_device().cmd_copy_image(
                cmd,
                source,
                Layout::TRANSFER_SRC_OPTIMAL,
                target,
                Layout::TRANSFER_DST_OPTIMAL,
                &[vk::ImageCopy::default()
                    .src_subresource(layer)
                    .dst_subresource(layer)
                    .extent(vk::Extent3D {
                        width: self.extent.width,
                        height: self.extent.height,
                        depth: 1,
                    })],
            );
        }
        self.device.cmd_pipeline_barrier(
            cmd,
            Stage::TRANSFER,
            Stage::FRAGMENT_SHADER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[
                barrier(
                    source,
                    Layout::TRANSFER_SRC_OPTIMAL,
                    Layout::SHADER_READ_ONLY_OPTIMAL,
                    Access::TRANSFER_READ,
                    Access::SHADER_READ,
                ),
                barrier(
                    target,
                    Layout::TRANSFER_DST_OPTIMAL,
                    Layout::SHADER_READ_ONLY_OPTIMAL,
                    Access::TRANSFER_WRITE,
                    Access::SHADER_READ,
                ),
            ],
        );
    }

    pub(super) fn draw(&self, cmd: vk::CommandBuffer) {
        let ring = self.ring.borrow();
        if ring.valid == 0 {
            return;
        }
        self.device
            .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
        for (slot, alpha) in ring.draws() {
            self.device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.pipeline_layout,
                0,
                &[self.sets[slot]],
                &[],
            );
            self.device.cmd_push_constants(
                cmd,
                self.pipeline_layout,
                vk::ShaderStageFlags::FRAGMENT,
                0,
                &(f32::from(alpha) / 255.).to_ne_bytes(),
            );
            unsafe { self.device.vk_device().cmd_draw(cmd, 3, 1, 0, 0) };
        }
    }
}

impl Drop for FrameHistoryPass {
    fn drop(&mut self) {
        self.device.destroy_pipeline(self.pipeline);
        self.device.destroy_pipeline_layout(self.pipeline_layout);
        self.device.destroy_descriptor_pool(self.pool);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_ring_uses_inclusive_threshold_discards_remainder_and_wraps() {
        let mut ring = Ring::default();
        assert_eq!(ring.draws().count(), 0);
        assert_eq!(ring.advance(INTERVAL / 2.), None);
        assert_eq!(ring.advance(INTERVAL / 2.), Some((0, false)));
        assert_eq!(ring.advance(INTERVAL * 5.5), Some((1, false)));
        assert_eq!(ring.advance(INTERVAL / 2.), None);
        for slot in 2..COUNT {
            assert_eq!(ring.advance(INTERVAL), Some((slot, false)));
        }
        assert_eq!(ring.advance(INTERVAL), Some((0, true)));
        assert_eq!(
            ring.draws().collect::<Vec<_>>(),
            [
                (0, 255),
                (9, 229),
                (8, 204),
                (7, 178),
                (6, 153),
                (5, 127),
                (4, 102),
                (3, 76),
                (2, 51),
                (1, 25)
            ]
        );
    }
}
