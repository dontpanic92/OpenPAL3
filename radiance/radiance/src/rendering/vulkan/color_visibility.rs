use super::allocator::DeviceAllocator;
use std::{cell::Cell, error::Error, rc::Rc};

use ash::vk;

use super::{
    descriptor_managers::DescriptorManager, device::Device, draw_frame::DrawFrame, image::Image,
    image_view::ImageView, instance::Instance, pipeline_manager::PipelineManager,
    render_object::VulkanRenderObject, render_pass::RenderPass, swapchain::SwapChain,
};
use crate::{math::Rect, rendering::DepthMode};

pub(super) struct ColorVisibilityRequest {
    pub center: [f32; 2],
    pub buffer: vk::Buffer,
    pub result: Rc<Cell<Option<bool>>>,
}

pub(super) struct ColorVisibilityTarget {
    device: Rc<Device>,
    framebuffer: vk::Framebuffer,
    pipelines: PipelineManager,
    _color_view: ImageView,
    _depth_view: ImageView,
    color: Image,
    _depth: Image,
}

const PIXEL: vk::Extent2D = vk::Extent2D {
    width: 1,
    height: 1,
};

impl ColorVisibilityTarget {
    pub fn new(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        descriptors: &Rc<DescriptorManager>,
        format: vk::Format,
    ) -> Result<Self, Box<dyn Error>> {
        let color = Image::new_color_attachment_image_with(
            allocator,
            1,
            1,
            format,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
        )?;
        let depth =
            Image::new_depth_image(instance.vk_instance(), physical_device, allocator, 1, 1)?;
        let color_view =
            ImageView::new_color_image_view(device.clone(), color.vk_image(), format, 1)?;
        let depth_view =
            ImageView::new_depth_image_view(device.clone(), depth.vk_image(), depth.vk_format())?;
        let pass = RenderPass::new_color_visibility(device.clone(), format, depth.vk_format())?;
        let attachments = [color_view.vk_image_view(), depth_view.vk_image_view()];
        let framebuffer = device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(pass.vk_render_pass())
                .attachments(&attachments)
                .width(1)
                .height(1)
                .layers(1),
        )?;
        let pipelines = PipelineManager::with_render_pass(
            device.clone(),
            descriptors,
            format,
            depth.vk_format(),
            PIXEL,
            pass,
        );
        Ok(Self {
            device,
            framebuffer,
            pipelines,
            _color_view: color_view,
            _depth_view: depth_view,
            color,
            _depth: depth,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &mut self,
        command: vk::CommandBuffer,
        viewport: Rect,
        request: &ColorVisibilityRequest,
        ndc_center: [f32; 2],
        per_frame: vk::DescriptorSet,
        main_draw_list: &[Rc<VulkanRenderObject>],
        ops: &[super::frame_plan_compiler::CompiledMainOp],
        frame: &DrawFrame,
        clear: &[vk::ClearValue],
    ) -> ash::prelude::VkResult<()> {
        let viewport = pixel_viewport(viewport, ndc_center);
        for background_only in [true, false] {
            self.device.cmd_begin_render_pass(
                command,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(self.pipelines.render_pass().vk_render_pass())
                    .framebuffer(self.framebuffer)
                    .render_area(vk::Rect2D::default().extent(PIXEL))
                    .clear_values(clear),
                vk::SubpassContents::INLINE,
            );
            let mut set_bound = false;
            for op in ops {
                match op {
                    super::frame_plan_compiler::CompiledMainOp::ClearAttachments {
                        clear_color,
                        clear_depth,
                    } => {
                        let mut attachments = Vec::with_capacity(2);
                        if *clear_color && let Some(&cv) = clear.first() {
                            attachments.push(
                                vk::ClearAttachment::default()
                                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                                    .color_attachment(0)
                                    .clear_value(cv),
                            );
                        }
                        if *clear_depth && let Some(&dv) = clear.get(1) {
                            attachments.push(
                                vk::ClearAttachment::default()
                                    .aspect_mask(vk::ImageAspectFlags::DEPTH)
                                    .clear_value(dv),
                            );
                        }
                        if !attachments.is_empty() {
                            let rect = vk::ClearRect::default()
                                .rect(vk::Rect2D::default().extent(PIXEL))
                                .base_array_layer(0)
                                .layer_count(1);
                            unsafe {
                                self.device.vk_device().cmd_clear_attachments(
                                    command,
                                    &attachments,
                                    &[rect],
                                );
                            }
                            set_bound = false;
                        }
                    }
                    super::frame_plan_compiler::CompiledMainOp::DrawRange(range) => {
                        let draws = main_draw_list[range.clone()].iter().filter(|object| {
                            let material = object.material();
                            !material.params().render_last
                                && (!background_only
                                    || material.key().depth == DepthMode::Skybox
                                    || material.params().visibility_background)
                        });
                        if let Some(first) = draws.clone().next() {
                            if !set_bound {
                                let layout = self
                                    .pipelines
                                    .create_pipeline_if_not_exist(first.material())?
                                    .pipeline_layout()
                                    .vk_pipeline_layout();
                                self.device.cmd_set_viewport(command, viewport);
                                self.device.cmd_bind_descriptor_sets(
                                    command,
                                    vk::PipelineBindPoint::GRAPHICS,
                                    layout,
                                    0,
                                    &[per_frame],
                                    &[],
                                );
                                set_bound = true;
                            }
                            SwapChain::draw_base_bucket(
                                &self.device,
                                &mut self.pipelines,
                                command,
                                draws,
                                frame,
                            )?;
                        }
                    }
                }
            }
            self.device.cmd_end_render_pass(command);
            let region = vk::BufferImageCopy::default()
                .buffer_offset(if background_only { 0 } else { 4 })
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(vk::Extent3D {
                    width: 1,
                    height: 1,
                    depth: 1,
                });
            unsafe {
                self.device.vk_device().cmd_copy_image_to_buffer(
                    command,
                    self.color.vk_image(),
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    request.buffer,
                    &[region],
                );
            }
        }
        Ok(())
    }
}

fn pixel_viewport(mut viewport: Rect, [x, y]: [f32; 2]) -> Rect {
    // Keep the full viewport scale so that filtering and projected geometry match the scene.
    let pixel_x = (viewport.x + (1.0 + x) * 0.5 * viewport.width).floor();
    let pixel_y = (viewport.y + (1.0 - y) * 0.5 * viewport.height).floor();
    viewport.x -= pixel_x;
    viewport.y -= pixel_y;
    viewport
}

impl Drop for ColorVisibilityTarget {
    fn drop(&mut self) {
        self.device.destroy_framebuffer(self.framebuffer);
    }
}
