use super::{
    adhoc_command_runner::AdhocCommandRunner, allocator::DeviceAllocator,
    descriptor_managers::DescriptorManager, texture::VulkanTexture,
};
use crate::imgui::{ImguiContext, ImguiFrame, additive};
use ash::vk::{self, DescriptorSet};
use imgui::{BackendFlags, DrawData, TextureId, Textures, internal::RawCast, sys};
use std::{collections::HashSet, error::Error, rc::Rc};

#[path = "ui_draw.rs"]
mod ui_draw;

const FONT_TEXTURE: TextureId = TextureId::new(usize::MAX);

pub struct ImguiRenderer {
    draw: ui_draw::UiDrawRenderer,
    textures: Textures<DescriptorSet>,
    texture_ids: HashSet<TextureId>,
    font: Option<VulkanTexture>,
    descriptor_manager: Rc<DescriptorManager>,
    allocator: Rc<DeviceAllocator>,
    glyph_uploads: Rc<AdhocCommandRunner>,
    runner: Rc<AdhocCommandRunner>,
}

impl ImguiRenderer {
    pub fn new(
        allocator: Rc<DeviceAllocator>,
        runner: Rc<AdhocCommandRunner>,
        render_pass: vk::RenderPass,
        descriptor_manager: Rc<DescriptorManager>,
        context: &ImguiContext,
    ) -> Result<Self, Box<dyn Error>> {
        let device = runner.device();
        let minimal_atlas = context.minimal_atlas();
        {
            let mut context = context.raw_context_mut();
            context
                .io_mut()
                .backend_flags
                .insert(BackendFlags::RENDERER_HAS_VTX_OFFSET);
            context.fonts().tex_desired_width = if minimal_atlas {
                0
            } else {
                device
                    .instance()
                    .get_physical_device_properties(device.physical_device())
                    .limits
                    .max_image_dimension2_d as i32
            };
        }
        let mut renderer = Self {
            draw: ui_draw::UiDrawRenderer::new(device.clone(), allocator.clone(), render_pass)?,
            textures: Textures::new(),
            texture_ids: HashSet::new(),
            font: None,
            descriptor_manager,
            allocator,
            glyph_uploads: runner.for_glyph_uploads(),
            runner,
        };
        renderer.upload_font_atlas(context)?;
        Ok(renderer)
    }

    pub fn upsert_texture(
        &mut self,
        id: Option<TextureId>,
        descriptor_set: DescriptorSet,
    ) -> TextureId {
        if let Some(id) = id {
            let old = self
                .textures
                .replace(id, descriptor_set)
                .expect("registered UI texture");
            self.descriptor_manager.free_texture_descriptor_set(old);
            id
        } else {
            let id = self.textures.insert(descriptor_set);
            self.texture_ids.insert(id);
            id
        }
    }

    pub fn remove_texture(&mut self, id: Option<TextureId>) {
        if let Some(id) = id {
            let set = self.textures.remove(id).expect("registered UI texture");
            self.descriptor_manager.free_texture_descriptor_set(set);
            self.texture_ids.remove(&id);
        }
    }

    pub(super) fn glyph_uploads(&self) -> &Rc<AdhocCommandRunner> {
        &self.glyph_uploads
    }

    pub fn set_render_pass(&mut self, render_pass: vk::RenderPass) -> Result<(), Box<dyn Error>> {
        Ok(self.draw.set_render_pass(render_pass)?)
    }

    /// Rebuild the texture before beginning an ImGui frame after registering fonts.
    pub fn rebuild_font_atlas(&mut self, context: &ImguiContext) {
        if let Err(error) = self.upload_font_atlas(context) {
            log::error!("Failed to rebuild ImGui font atlas: {error}");
        }
    }

    fn upload_font_atlas(&mut self, context: &ImguiContext) -> Result<(), Box<dyn Error>> {
        let mut context = context.raw_context_mut();
        let atlas = context.fonts();
        let pixels = atlas.build_rgba32_texture();
        let extent = [pixels.width, pixels.height];
        let texture = VulkanTexture::from_base_level(
            pixels.data,
            extent,
            self.runner.device(),
            &self.allocator,
            &self.runner,
        )?;
        if self.font.is_some() {
            self.runner.device().queue_wait_idle(self.runner.queue())?;
        }
        let descriptor = self
            .descriptor_manager
            .try_create_texture_descriptor_set(&texture)?;
        if let Some(old) = self.textures.replace(FONT_TEXTURE, descriptor) {
            self.descriptor_manager.free_texture_descriptor_set(old);
        }
        self.texture_ids.insert(FONT_TEXTURE);
        atlas.tex_id = FONT_TEXTURE;
        self.font = Some(texture);
        crate::perf::gauge(
            "ui.baked_font_atlas_texel_bytes",
            u64::from(extent[0]) * u64::from(extent[1]) * 4,
        );
        log::info!("Uploaded ImGui font atlas: {}x{}", extent[0], extent[1]);
        Ok(())
    }

    pub fn record_command_buffer(
        &mut self,
        frame: ImguiFrame,
        command_buffer: vk::CommandBuffer,
    ) -> Result<(), Box<dyn Error>> {
        self.record_for_extent(frame, command_buffer, None)
    }

    pub(super) fn record_for_extent(
        &mut self,
        frame: ImguiFrame,
        command_buffer: vk::CommandBuffer,
        extent: Option<vk::Extent2D>,
    ) -> Result<(), Box<dyn Error>> {
        let [background, foreground] = additive::take_images();
        let inline = additive::take_inline_images();
        if !frame.frame_begun {
            return Ok(());
        }
        self.glyph_uploads.prepare_uploads_for_render()?;

        let mut raw = unsafe {
            sys::igRender();
            *sys::igGetDrawData()
        };
        if let Some(extent) = extent
            && raw.DisplaySize.x > 0.
            && raw.DisplaySize.y > 0.
        {
            raw.FramebufferScale.x = extent.width as f32 / raw.DisplaySize.x;
            raw.FramebufferScale.y = extent.height as f32 / raw.DisplaySize.y;
        }
        // The copied header borrows the same lists for the duration of this draw.
        let data = unsafe { DrawData::from_raw(&raw) };
        self.draw.draw(
            command_buffer,
            data,
            &background,
            &inline,
            &foreground,
            &self.textures,
        )
    }
}

impl Drop for ImguiRenderer {
    fn drop(&mut self) {
        for id in &self.texture_ids {
            let set = self.textures.get(*id).expect("registered UI texture");
            self.descriptor_manager.free_texture_descriptor_set(*set);
        }
    }
}
