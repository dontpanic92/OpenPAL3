use super::adhoc_command_runner::AdhocCommandRunner;
use super::allocator::DeviceAllocator;
use super::buffer::Buffer;
use super::error::VulkanBackendError;
use ash::prelude::VkResult;
use ash::{Instance, vk};
use std::error::Error;
use std::rc::Rc;
use vk_mem::Alloc;

pub struct Image {
    native: Rc<ImageAllocation>,
    image: vk::Image,
    format: vk::Format,
    width: u32,
    height: u32,
    mip_levels: u32,
    array_layers: u32,
}

pub(super) struct ImageAllocation {
    allocator: Rc<DeviceAllocator>,
    image: vk::Image,
    allocation: vk_mem::Allocation,
}

impl Image {
    pub(super) fn upload_destination(&self) -> super::adhoc_command_runner::UploadDestination {
        super::adhoc_command_runner::UploadDestination::Image {
            _owner: self.native.clone(),
        }
    }

    /// Compute a full mipmap chain length for a 2D image. `floor(log2(max(w, h))) + 1`.
    pub fn full_mip_levels(width: u32, height: u32) -> u32 {
        let m = width.max(height).max(1);
        32 - m.leading_zeros()
    }

    /// Color texture image with a configurable mip count. The mip 0
    /// `width`/`height` is the supplied texture size; subsequent mip
    /// levels are half-sized down to 1×1. `TRANSFER_SRC` is included so
    /// `VulkanTexture::from_buffer` can blit between levels to generate
    /// the chain inside its existing one-shot command buffer.
    pub fn new_color_image(
        allocator: &Rc<DeviceAllocator>,
        tex_width: u32,
        tex_height: u32,
        mip_levels: u32,
    ) -> Result<Self, Box<dyn Error>> {
        Self::new(
            allocator,
            tex_width,
            tex_height,
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST
                | vk::ImageUsageFlags::SAMPLED,
            mip_levels,
        )
    }

    /// Color image suitable as an offscreen render target: usable as a
    /// `COLOR_ATTACHMENT` and as a `SAMPLED` texture in subsequent passes
    /// (e.g. imgui sampling the result inside the editor preview).
    pub fn new_color_attachment_image(
        allocator: &Rc<DeviceAllocator>,
        tex_width: u32,
        tex_height: u32,
    ) -> Result<Self, Box<dyn Error>> {
        Self::new(
            allocator,
            tex_width,
            tex_height,
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            1,
        )
    }

    /// Variant of [`new_color_attachment_image`] that lets the caller
    /// choose the pixel format and usage flags. Used by the Logical-
    /// resolution scene path, which needs the offscreen color image to:
    /// (a) match the swapchain's format so `vkCmdBlitImage` does not have
    /// to format-convert, and (b) be usable as a transfer source.
    pub fn new_color_attachment_image_with(
        allocator: &Rc<DeviceAllocator>,
        tex_width: u32,
        tex_height: u32,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
    ) -> Result<Self, Box<dyn Error>> {
        Self::new(allocator, tex_width, tex_height, format, usage, 1)
    }

    pub fn new_depth_image(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        allocator: &Rc<DeviceAllocator>,
        tex_width: u32,
        tex_height: u32,
    ) -> Result<Self, Box<dyn Error>> {
        let format = Image::find_supported_format(
            instance,
            physical_device,
            &vec![
                vk::Format::D24_UNORM_S8_UINT,
                vk::Format::D32_SFLOAT,
                vk::Format::D32_SFLOAT_S8_UINT,
            ],
            vk::ImageTiling::OPTIMAL,
            vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT,
        )?;

        Self::new(
            allocator,
            tex_width,
            tex_height,
            format,
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
            1,
        )
    }

    /// Depth image usable as **both** a depth-stencil attachment and a sampled
    /// texture. Used by the directional shadow map (rendered into during the
    /// depth pass, then sampled by the lit fragment shaders in the main pass).
    ///
    /// A plain `D32_SFLOAT` is preferred (no stencil aspect to disambiguate
    /// when sampling); the format must advertise both `DEPTH_STENCIL_ATTACHMENT`
    /// and `SAMPLED_IMAGE` optimal-tiling features.
    pub fn new_depth_sampled_image(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        allocator: &Rc<DeviceAllocator>,
        tex_width: u32,
        tex_height: u32,
    ) -> Result<Self, Box<dyn Error>> {
        let format = Image::find_supported_format(
            instance,
            physical_device,
            &vec![
                vk::Format::D32_SFLOAT,
                vk::Format::D24_UNORM_S8_UINT,
                vk::Format::D32_SFLOAT_S8_UINT,
            ],
            vk::ImageTiling::OPTIMAL,
            vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT
                | vk::FormatFeatureFlags::SAMPLED_IMAGE,
        )?;

        Self::new(
            allocator,
            tex_width,
            tex_height,
            format,
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            1,
        )
    }

    /// Array variant of [`new_depth_sampled_image`]: a depth image with
    /// `array_layers` layers, each usable as a depth-stencil attachment (one
    /// framebuffer per layer) and the whole image sampled as a `2DArray`. Used
    /// by the cascaded directional shadow map (one layer per cascade).
    pub fn new_depth_array_sampled_image(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        allocator: &Rc<DeviceAllocator>,
        tex_width: u32,
        tex_height: u32,
        array_layers: u32,
    ) -> Result<Self, Box<dyn Error>> {
        let format = Image::find_supported_format(
            instance,
            physical_device,
            &vec![
                vk::Format::D32_SFLOAT,
                vk::Format::D24_UNORM_S8_UINT,
                vk::Format::D32_SFLOAT_S8_UINT,
            ],
            vk::ImageTiling::OPTIMAL,
            vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT
                | vk::FormatFeatureFlags::SAMPLED_IMAGE,
        )?;

        let usage = vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED;
        #[cfg(test)]
        let usage = usage | vk::ImageUsageFlags::TRANSFER_SRC;
        Self::new_layered(
            allocator,
            tex_width,
            tex_height,
            format,
            usage,
            1,
            array_layers,
        )
    }

    pub fn array_layers(&self) -> u32 {
        self.array_layers
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn mip_levels(&self) -> u32 {
        self.mip_levels
    }

    pub fn vk_image(&self) -> vk::Image {
        self.image
    }

    pub fn vk_format(&self) -> vk::Format {
        self.format
    }

    pub fn transit_layout(
        &mut self,
        old_layout: vk::ImageLayout,
        new_layout: vk::ImageLayout,
        command_runner: &AdhocCommandRunner,
    ) -> VkResult<()> {
        command_runner.run_commands_one_shot(|device, command_buffer| {
            self.record_transit_layout(old_layout, new_layout, device, command_buffer);
        })
    }

    /// Record an image layout transition into an externally-provided
    /// command buffer. Used by callers that want to batch multiple
    /// barriers + copies into a single one-shot submit (e.g.
    /// `VulkanTexture::from_buffer`, which would otherwise pay 3
    /// `vkQueueSubmit` + 3 `vkQueueWaitIdle`s per texture upload).
    ///
    /// Operates on the full mip range. For per-level transitions during
    /// mip generation use [`Self::record_transit_layout_range`].
    pub fn record_transit_layout(
        &mut self,
        old_layout: vk::ImageLayout,
        new_layout: vk::ImageLayout,
        device: &Rc<super::device::Device>,
        command_buffer: &vk::CommandBuffer,
    ) {
        self.record_transit_layout_range(
            old_layout,
            new_layout,
            0,
            self.mip_levels,
            device,
            command_buffer,
        );
    }

    /// Record a layout transition for a sub-range of mip levels
    /// `[base_mip, base_mip + level_count)`. Required by the mipmap
    /// blit ladder in `VulkanTexture::from_buffer` which transitions
    /// the source level to `TRANSFER_SRC_OPTIMAL` then to
    /// `SHADER_READ_ONLY_OPTIMAL` independently of the dst level.
    pub fn record_transit_layout_range(
        &mut self,
        old_layout: vk::ImageLayout,
        new_layout: vk::ImageLayout,
        base_mip: u32,
        level_count: u32,
        device: &Rc<super::device::Device>,
        command_buffer: &vk::CommandBuffer,
    ) {
        let aspect_mask = {
            match new_layout {
                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL
                | vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL => {
                    let mut aspect_mask = vk::ImageAspectFlags::DEPTH;
                    if self.format == vk::Format::D32_SFLOAT_S8_UINT
                        || self.format == vk::Format::D24_UNORM_S8_UINT
                    {
                        aspect_mask |= vk::ImageAspectFlags::STENCIL;
                    }

                    aspect_mask
                }
                _ => vk::ImageAspectFlags::COLOR,
            }
        };

        let (src_access_mask, src_stage) = {
            match old_layout {
                vk::ImageLayout::UNDEFINED => (
                    vk::AccessFlags::default(),
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                ),
                vk::ImageLayout::TRANSFER_DST_OPTIMAL => (
                    vk::AccessFlags::TRANSFER_WRITE,
                    vk::PipelineStageFlags::TRANSFER,
                ),
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL => (
                    vk::AccessFlags::TRANSFER_READ,
                    vk::PipelineStageFlags::TRANSFER,
                ),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL => (
                    vk::AccessFlags::SHADER_READ,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                ),
                _ => panic!("unsupported transfer source layout: {:?}", old_layout),
            }
        };

        let (dst_access_mask, dst_stage) = {
            match new_layout {
                vk::ImageLayout::TRANSFER_DST_OPTIMAL => (
                    vk::AccessFlags::TRANSFER_WRITE,
                    vk::PipelineStageFlags::TRANSFER,
                ),
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL => (
                    vk::AccessFlags::TRANSFER_READ,
                    vk::PipelineStageFlags::TRANSFER,
                ),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL => (
                    vk::AccessFlags::SHADER_READ,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                ),
                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL => (
                    vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                    vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS,
                ),
                vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL => (
                    vk::AccessFlags::SHADER_READ,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                ),
                _ => panic!("unsupported transfer source layout: {:?}", new_layout),
            }
        };

        let barrier = vk::ImageMemoryBarrier::default()
            .old_layout(old_layout)
            .new_layout(new_layout)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(self.image)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(aspect_mask)
                    .level_count(level_count)
                    .base_mip_level(base_mip)
                    .base_array_layer(0)
                    .layer_count(self.array_layers),
            )
            .src_access_mask(src_access_mask)
            .dst_access_mask(dst_access_mask);
        device.cmd_pipeline_barrier(
            *command_buffer,
            src_stage,
            dst_stage,
            vk::DependencyFlags::default(),
            &[],
            &[],
            &[barrier],
        )
    }

    /// Record a `vkCmdBlitImage` downsample of mip `src_level` (full
    /// extent `(src_w, src_h)`) into mip `dst_level` (`(dst_w, dst_h)`)
    /// with `LINEAR` filtering. The caller is responsible for
    /// transitioning `src_level` to `TRANSFER_SRC_OPTIMAL` and
    /// `dst_level` to `TRANSFER_DST_OPTIMAL` before this call.
    pub fn record_blit_mip(
        &mut self,
        src_level: u32,
        src_w: i32,
        src_h: i32,
        dst_level: u32,
        dst_w: i32,
        dst_h: i32,
        device: &Rc<super::device::Device>,
        command_buffer: &vk::CommandBuffer,
    ) {
        let blit = vk::ImageBlit::default()
            .src_offsets([
                vk::Offset3D { x: 0, y: 0, z: 0 },
                vk::Offset3D {
                    x: src_w,
                    y: src_h,
                    z: 1,
                },
            ])
            .src_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .mip_level(src_level)
                    .base_array_layer(0)
                    .layer_count(1),
            )
            .dst_offsets([
                vk::Offset3D { x: 0, y: 0, z: 0 },
                vk::Offset3D {
                    x: dst_w,
                    y: dst_h,
                    z: 1,
                },
            ])
            .dst_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .mip_level(dst_level)
                    .base_array_layer(0)
                    .layer_count(1),
            );
        device.cmd_blit_image(
            *command_buffer,
            self.image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            self.image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[blit],
            vk::Filter::LINEAR,
        );
    }

    pub fn copy_from(
        &mut self,
        buffer: &Buffer,
        row_length: u32,
        command_runner: &AdhocCommandRunner,
    ) -> VkResult<()> {
        command_runner.run_commands_one_shot(|device, command_buffer| {
            self.record_copy_from(buffer, row_length, device, command_buffer);
        })
    }

    /// Record a buffer-to-image copy into an externally-provided command
    /// buffer (companion to `record_transit_layout`).
    pub fn record_copy_from(
        &mut self,
        buffer: &Buffer,
        row_length: u32,
        device: &Rc<super::device::Device>,
        command_buffer: &vk::CommandBuffer,
    ) {
        let region = vk::BufferImageCopy::default()
            .image_extent(
                vk::Extent3D::default()
                    .width(self.width)
                    .height(self.height)
                    .depth(1),
            )
            .image_offset(vk::Offset3D::default().x(0).y(0).z(0))
            .buffer_offset(0)
            .buffer_row_length(row_length)
            .buffer_image_height(0)
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .layer_count(1)
                    .base_array_layer(0)
                    .mip_level(0)
                    .aspect_mask(vk::ImageAspectFlags::COLOR),
            );
        device.cmd_copy_buffer_to_image(
            *command_buffer,
            buffer.vk_buffer(),
            self.vk_image(),
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[region],
        )
    }

    fn new(
        allocator: &Rc<DeviceAllocator>,
        tex_width: u32,
        tex_height: u32,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        mip_levels: u32,
    ) -> Result<Self, Box<dyn Error>> {
        Self::new_layered(
            allocator, tex_width, tex_height, format, usage, mip_levels, 1,
        )
    }

    fn new_layered(
        allocator: &Rc<DeviceAllocator>,
        tex_width: u32,
        tex_height: u32,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        mip_levels: u32,
        array_layers: u32,
    ) -> Result<Self, Box<dyn Error>> {
        let mip_levels = mip_levels.max(1);
        let array_layers = array_layers.max(1);
        let create_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .extent(
                vk::Extent3D::default()
                    .width(tex_width)
                    .height(tex_height)
                    .depth(1),
            )
            .mip_levels(mip_levels)
            .array_layers(array_layers)
            .format(format)
            .tiling(vk::ImageTiling::OPTIMAL)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .samples(vk::SampleCountFlags::TYPE_1);

        let allcation_create_info = vk_mem::AllocationCreateInfo {
            usage: vk_mem::MemoryUsage::AutoPreferDevice,
            ..Default::default()
        };
        let (image, allocation) =
            unsafe { allocator.create_image(&create_info, &allcation_create_info) }?;

        Ok(Self {
            native: Rc::new(ImageAllocation {
                allocator: allocator.clone(),
                image,
                allocation,
            }),
            image,
            format,
            width: tex_width,
            height: tex_height,
            mip_levels,
            array_layers,
        })
    }

    fn find_supported_format(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        candidates: &Vec<vk::Format>,
        tiling: vk::ImageTiling,
        features: vk::FormatFeatureFlags,
    ) -> Result<vk::Format, Box<dyn Error>> {
        for format in candidates {
            let properties =
                unsafe { instance.get_physical_device_format_properties(physical_device, *format) };
            if tiling == vk::ImageTiling::LINEAR
                && (properties.linear_tiling_features & features) == features
            {
                return Ok(*format);
            } else if tiling == vk::ImageTiling::OPTIMAL
                && (properties.optimal_tiling_features & features) == features
            {
                return Ok(*format);
            }
        }

        return Err(VulkanBackendError::NoSuitableFormatFound)?;
    }
}

impl Drop for ImageAllocation {
    fn drop(&mut self) {
        unsafe {
            self.allocator
                .destroy_image(self.image, &mut self.allocation);
        }
    }
}
