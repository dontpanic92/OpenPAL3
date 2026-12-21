use std::rc::Rc;

use ash::vk;

use super::{
    adhoc_command_runner::AdhocCommandRunner, buffer::Buffer, device::Device, swapchain::SwapChain,
};
use crate::rendering::CapturedFrame;

/// Read back the most recently presented swapchain image into an RGBA8 buffer.
/// Returns `None` if the swapchain extent is zero, the format is unsupported,
/// or staging/command submission fails.
pub(super) fn capture_swapchain_image(
    device: &Device,
    allocator: &Rc<vk_mem::Allocator>,
    adhoc_command_runner: &AdhocCommandRunner,
    swapchain: &SwapChain,
    image_index: u32,
) -> Option<CapturedFrame> {
    capture_color_image(
        device,
        allocator,
        adhoc_command_runner,
        swapchain.image(image_index as usize),
        swapchain.image_extent(),
        swapchain.format().format,
        vk::ImageLayout::PRESENT_SRC_KHR,
    )
}

pub(super) fn capture_color_image(
    device: &Device,
    allocator: &Rc<vk_mem::Allocator>,
    adhoc_command_runner: &AdhocCommandRunner,
    image: vk::Image,
    extent: vk::Extent2D,
    format: vk::Format,
    layout: vk::ImageLayout,
) -> Option<CapturedFrame> {
    if extent.width == 0 || extent.height == 0 {
        log::debug!("image readback: zero extent");
        return None;
    }

    let bgra_needs_swap = match format {
        vk::Format::R8G8B8A8_UNORM | vk::Format::R8G8B8A8_SRGB => false,
        vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB => true,
        other => {
            log::debug!("image readback: unsupported format {:?}", other);
            return None;
        }
    };

    let width = extent.width;
    let height = extent.height;
    let byte_count = (width as usize) * (height as usize) * 4;

    let mut staging = match Buffer::new_staging_dst(allocator, byte_count) {
        Ok(b) => b,
        Err(e) => {
            log::error!("image readback: staging buffer alloc failed: {e}");
            return None;
        }
    };

    device.wait_idle();

    let copy_extent = vk::Extent3D {
        width,
        height,
        depth: 1,
    };
    let buffer_handle = staging.vk_buffer();
    let (before_stage, before_access, after_stage, after_access) =
        if layout == vk::ImageLayout::PRESENT_SRC_KHR {
            (
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::MEMORY_READ,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::MEMORY_READ,
            )
        } else {
            (
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::AccessFlags::SHADER_READ,
            )
        };

    let submit_result = adhoc_command_runner.run_commands_one_shot(|device, &cb| {
        let subresource = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .base_mip_level(0)
            .level_count(1)
            .base_array_layer(0)
            .layer_count(1);

        let to_transfer_src = vk::ImageMemoryBarrier::default()
            .src_access_mask(before_access)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
            .old_layout(layout)
            .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(image)
            .subresource_range(subresource);

        device.cmd_pipeline_barrier(
            cb,
            before_stage,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[to_transfer_src],
        );

        let copy_region = vk::BufferImageCopy::default()
            .buffer_offset(0)
            .buffer_row_length(0)
            .buffer_image_height(0)
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .mip_level(0)
                    .base_array_layer(0)
                    .layer_count(1),
            )
            .image_offset(vk::Offset3D { x: 0, y: 0, z: 0 })
            .image_extent(copy_extent);

        unsafe {
            device.vk_device().cmd_copy_image_to_buffer(
                cb,
                image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                buffer_handle,
                &[copy_region],
            );
        }

        let restore_layout = vk::ImageMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_READ)
            .dst_access_mask(after_access)
            .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .new_layout(layout)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(image)
            .subresource_range(subresource);

        device.cmd_pipeline_barrier(
            cb,
            vk::PipelineStageFlags::TRANSFER,
            after_stage,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[restore_layout],
        );
    });

    if let Err(e) = submit_result {
        log::error!("image readback: command submit failed: {e}");
        return None;
    }

    let mut rgba = staging.read_into_vec(byte_count);
    if bgra_needs_swap {
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
    }

    Some(CapturedFrame {
        width,
        height,
        rgba,
    })
}
