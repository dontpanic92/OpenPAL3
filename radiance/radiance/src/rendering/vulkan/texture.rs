use super::allocator::DeviceAllocator;
use super::{
    adhoc_command_runner::AdhocCommandRunner, buffer::Buffer, device::Device, image::Image,
    image_view::ImageView,
};
use crate::rendering::texture::{Texture, TextureDef};
use ash::vk;
use lru::LruCache;
use std::error::Error;
use std::num::NonZero;
use std::rc::Rc;

pub struct VulkanTexture {
    image_view: ImageView,
    image: Image,
}

impl Texture for VulkanTexture {
    fn width(&self) -> u32 {
        self.image.width()
    }

    fn height(&self) -> u32 {
        self.image.height()
    }
}

impl VulkanTexture {
    pub fn new(
        def: &TextureDef,
        device: &Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        command_runner: &Rc<AdhocCommandRunner>,
    ) -> Result<Self, Box<dyn Error>> {
        // Drain the CPU-side `RgbaImage` out of the `TextureDef` here:
        // after this upload the GPU copy is the source of truth and the
        // CPU bytes are dead weight that would otherwise linger in
        // `TEXTURE_STORE` for the process lifetime. `VulkanTextureStore`
        // caches `Rc<VulkanTexture>` by texture name so a repeat
        // `create_texture` call for the same `TextureDef` short-circuits
        // before reaching here — `take_image` returning `None` on a
        // re-entry path only happens if the same `TextureDef` is wired
        // through two different `VulkanTextureStore` instances, in
        // which case falling back to the missing-texture sentinel keeps
        // rendering correct (just visually wrong for that one texture).
        if let Some(base) = def.take_image() {
            let mips = def.take_authored_mips();
            let result = if mips.is_some() || def.base_level_only() {
                Self::from_mip_chain(
                    &base,
                    mips.as_deref().unwrap_or_default(),
                    device,
                    allocator,
                    command_runner,
                )
            } else {
                Self::from_buffer(
                    base.as_raw(),
                    0,
                    base.width(),
                    base.height(),
                    device,
                    allocator,
                    command_runner,
                )
            };
            if result.is_err() {
                def.restore_failed_upload(base, mips);
            }
            return result;
        }
        let texture_missing =
            image::load_from_memory(radiance_assets::TEXTURE_MISSING_TEXTURE_FILE)?.to_rgba8();

        Self::from_buffer(
            texture_missing.as_raw(),
            0,
            texture_missing.width(),
            texture_missing.height(),
            device,
            allocator,
            command_runner,
        )
    }

    fn from_mip_chain(
        base: &image::RgbaImage,
        mips: &[image::RgbaImage],
        device: &Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        command_runner: &Rc<AdhocCommandRunner>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::check_upload_owner(device, allocator, command_runner)?;
        if base.width() == 0 || base.height() == 0 {
            return Err("texture extent must be nonzero".into());
        }
        let format = vk::Format::R8G8B8A8_UNORM;
        let level_count = 1 + mips.len() as u32;
        let mut image =
            Image::new_color_image(allocator, base.width(), base.height(), level_count)?;
        let mut pixels = Vec::new();
        let regions: Vec<_> = std::iter::once(base)
            .chain(mips)
            .enumerate()
            .map(|(level, mip)| {
                let offset = pixels.len() as u64;
                pixels.extend_from_slice(mip.as_raw());
                vk::BufferImageCopy::default()
                    .buffer_offset(offset)
                    .image_extent(vk::Extent3D {
                        width: mip.width(),
                        height: mip.height(),
                        depth: 1,
                    })
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .mip_level(level as u32)
                            .layer_count(1),
                    )
            })
            .collect();
        let staging = Buffer::new_staging_buffer_with_data(allocator, &pixels)?;
        let image_view =
            ImageView::new_color_image_view(device.clone(), image.vk_image(), format, level_count)?;
        command_runner.run_commands_batched_with_staging(
            staging,
            image.upload_destination(),
            |dev, cb, staging| {
                image.record_transit_layout_range(
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    0,
                    level_count,
                    dev,
                    cb,
                );
                dev.cmd_copy_buffer_to_image(
                    *cb,
                    staging.vk_buffer(),
                    image.vk_image(),
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &regions,
                );
                image.record_transit_layout_range(
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    0,
                    level_count,
                    dev,
                    cb,
                );
            },
        )?;
        Ok(Self { image, image_view })
    }

    /// Upload `image_buffer` (`R8G8B8A8_UNORM`) into a Vulkan image
    /// with a full mipmap chain generated via a `vkCmdBlitImage` ladder
    /// inside a single one-shot command buffer (no extra submits).
    ///
    /// The bound sampler determines whether the chain is actually used:
    /// material samplers built via `VulkanSamplerCache::get_or_create_for`
    /// pass the texture's `mip_levels` so `max_lod` covers the whole
    /// chain; legacy paths that use `default_sampler()` (max_lod = 0,
    /// e.g. imgui font atlas) sample mip 0 only and are visually
    /// unchanged.
    ///
    /// Assumes `R8G8B8A8_UNORM` supports `BLIT_SRC | BLIT_DST |
    /// SAMPLED_IMAGE_FILTER_LINEAR` — guaranteed by the Vulkan
    /// "Required Format Support" table (§37.3) for color-renderable
    /// formats, so no runtime capability check is needed.
    pub fn from_buffer(
        image_buffer: &[u8],
        row_length: u32,
        width: u32,
        height: u32,
        device: &Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        command_runner: &Rc<AdhocCommandRunner>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::upload_buffer(
            image_buffer,
            row_length,
            [width, height],
            Image::full_mip_levels(width, height),
            device,
            allocator,
            command_runner,
        )
    }

    pub(super) fn from_base_level(
        rgba: &[u8],
        extent: [u32; 2],
        device: &Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        command_runner: &Rc<AdhocCommandRunner>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::upload_buffer(rgba, 0, extent, 1, device, allocator, command_runner)
    }

    fn upload_buffer(
        image_buffer: &[u8],
        row_length: u32,
        [width, height]: [u32; 2],
        mip_levels: u32,
        device: &Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        command_runner: &Rc<AdhocCommandRunner>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::check_upload_owner(device, allocator, command_runner)?;
        if width == 0 || height == 0 {
            return Err("texture extent must be nonzero".into());
        }
        let buffer = Buffer::new_staging_buffer_with_data(allocator, &image_buffer)?;
        let format = vk::Format::R8G8B8A8_UNORM;
        let mut image = Image::new_color_image(allocator, width, height, mip_levels)?;
        let image_view =
            ImageView::new_color_image_view(device.clone(), image.vk_image(), format, mip_levels)?;

        // Record the copy and mip generation together, even outside an upload batch.
        command_runner.run_commands_batched_with_staging(
            buffer,
            image.upload_destination(),
            |dev, cb, staging| {
                // Step 1: bring mip 0 to TRANSFER_DST and copy the staging buffer.
                image.record_transit_layout_range(
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    0,
                    1,
                    dev,
                    cb,
                );
                image.record_copy_from(staging, row_length, dev, cb);

                let mut src_w = width as i32;
                let mut src_h = height as i32;
                for level in 1..mip_levels {
                    let dst_w = (src_w / 2).max(1);
                    let dst_h = (src_h / 2).max(1);
                    image.record_transit_layout_range(
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                        level - 1,
                        1,
                        dev,
                        cb,
                    );
                    image.record_transit_layout_range(
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        level,
                        1,
                        dev,
                        cb,
                    );
                    image.record_blit_mip(level - 1, src_w, src_h, level, dst_w, dst_h, dev, cb);
                    image.record_transit_layout_range(
                        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        level - 1,
                        1,
                        dev,
                        cb,
                    );
                    src_w = dst_w;
                    src_h = dst_h;
                }

                image.record_transit_layout_range(
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    mip_levels - 1,
                    1,
                    dev,
                    cb,
                );
            },
        )?;

        Ok(Self { image, image_view })
    }

    fn check_upload_owner(
        device: &Rc<Device>,
        allocator: &DeviceAllocator,
        command_runner: &AdhocCommandRunner,
    ) -> Result<(), Box<dyn Error>> {
        if !allocator.belongs_to(device) || !Rc::ptr_eq(device, command_runner.device()) {
            return Err(
                "texture allocator or upload queue belongs to another Vulkan device".into(),
            );
        }
        Ok(())
    }

    pub fn image(&self) -> &Image {
        &self.image
    }

    pub fn image_view(&self) -> &ImageView {
        &self.image_view
    }

    /// Mip-chain length of the underlying image. Material sampler
    /// creation uses this to pick a `max_lod` matching the chain.
    pub fn mip_levels(&self) -> u32 {
        self.image.mip_levels()
    }
}

pub struct VulkanTextureStore {
    store: LruCache<String, Rc<VulkanTexture>>,
}

impl VulkanTextureStore {
    pub fn new() -> Self {
        Self {
            store: LruCache::new(NonZero::new(10000).unwrap()),
        }
    }

    pub(super) fn try_get_or_update<E>(
        &mut self,
        name: &str,
        update: impl FnOnce() -> Result<VulkanTexture, E>,
    ) -> Result<Rc<VulkanTexture>, E> {
        if let Some(t) = self.store.get(name) {
            Ok(t.clone())
        } else {
            let t = Rc::new(update()?);
            self.store.put(name.to_string(), t.clone());
            Ok(t)
        }
    }
}
