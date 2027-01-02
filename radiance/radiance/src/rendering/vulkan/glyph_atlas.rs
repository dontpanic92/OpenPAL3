use std::{cell::RefCell, error::Error, rc::Rc};

use ash::vk;
use imgui::TextureId;

use super::{
    adhoc_command_runner::AdhocCommandRunner, allocator::DeviceAllocator, buffer::Buffer,
    descriptor_managers::DescriptorManager, image::Image, image_view::ImageView,
    imgui::ImguiRenderer,
};
use crate::rendering::{GlyphAtlasPage, GlyphAtlasTextureId, factory::check_glyph_upload};

pub(super) struct VulkanGlyphAtlasPage {
    id: TextureId,
    imgui: Rc<RefCell<ImguiRenderer>>,
    _view: ImageView,
    image: Image,
    command_runner: Rc<AdhocCommandRunner>,
    allocator: Rc<DeviceAllocator>,
    extent: [u16; 2],
    initialized: bool,
}

impl VulkanGlyphAtlasPage {
    pub(super) fn new(
        extent: [u16; 2],
        imgui: Rc<RefCell<ImguiRenderer>>,
        descriptors: &DescriptorManager,
        allocator: Rc<DeviceAllocator>,
        command_runner: Rc<AdhocCommandRunner>,
    ) -> Result<Self, Box<dyn Error>> {
        let [width, height] = extent.map(u32::from);
        if width == 0 || height == 0 {
            return Err("glyph atlas page extent must be nonzero".into());
        }
        let image = Image::new_color_attachment_image_with(
            &allocator,
            width,
            height,
            vk::Format::R8_UNORM,
            vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
        )?;
        let view =
            ImageView::new_glyph_atlas_view(command_runner.device().clone(), image.vk_image())?;
        let descriptor = descriptors.create_image_view_descriptor_set(view.vk_image_view())?;
        let id = imgui.borrow_mut().upsert_texture(None, descriptor);
        Ok(Self {
            id,
            imgui,
            _view: view,
            image,
            command_runner,
            allocator,
            extent,
            initialized: false,
        })
    }
}

impl GlyphAtlasPage for VulkanGlyphAtlasPage {
    fn texture_id(&self) -> GlyphAtlasTextureId {
        GlyphAtlasTextureId::from_raw(self.id.id())
    }

    fn upload(
        &mut self,
        origin: [u16; 2],
        extent: [u16; 2],
        coverage: &[u8],
    ) -> Result<(), Box<dyn Error>> {
        check_glyph_upload(self.extent, origin, extent, coverage)?;
        let staging = Buffer::new_staging_buffer_with_data(&self.allocator, coverage)?;
        let old_layout = if self.initialized {
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
        } else {
            vk::ImageLayout::UNDEFINED
        };
        let [x, y] = origin.map(i32::from);
        let [width, height] = extent.map(u32::from);
        let region = vk::BufferImageCopy::default()
            .image_offset(vk::Offset3D { x, y, z: 0 })
            .image_extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .layer_count(1),
            );
        self.command_runner.run_commands_batched_with_staging(
            staging,
            self.image.upload_destination(),
            |device, cb, staging| {
                let transfer = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
                self.image
                    .record_transit_layout_range(old_layout, transfer, 0, 1, device, cb);
                device.cmd_copy_buffer_to_image(
                    *cb,
                    staging.vk_buffer(),
                    self.image.vk_image(),
                    transfer,
                    &[region],
                );
                self.image.record_transit_layout_range(
                    transfer,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    0,
                    1,
                    device,
                    cb,
                );
            },
        )?;
        self.initialized = true;
        Ok(())
    }
}

impl Drop for VulkanGlyphAtlasPage {
    fn drop(&mut self) {
        let device = self.command_runner.device();
        if let Err(error) = device.queue_wait_idle(self.command_runner.queue()) {
            log::error!("wait for Vulkan glyph atlas page: {error}");
        }
        self.imgui.borrow_mut().remove_texture(Some(self.id));
    }
}
