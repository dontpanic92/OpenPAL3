use super::allocator::DeviceAllocator;
use super::{descriptor_managers::DescriptorManager, device::Device, instance::Instance};
use crate::imgui::{ImguiContext, ImguiFrame};
use ash::vk::{self, DescriptorSet};
use imgui::*;
use imgui_rs_vulkan_renderer::*;
use std::{
    collections::HashSet,
    error::Error,
    rc::Rc,
    sync::{Arc, Mutex},
};
use vk_mem::{Allocator, AllocatorCreateInfo};

#[path = "ui_additive.rs"]
mod ui_additive;

pub struct ImguiRenderer {
    renderer: Renderer,
    descriptor_manager: Rc<DescriptorManager>,
    texture_id_set: HashSet<TextureId>,
    _device: Rc<Device>,
    additive: ui_additive::AdditiveUi,
}

impl ImguiRenderer {
    pub fn new(
        instance: Rc<Instance>,
        physical_device: vk::PhysicalDevice,
        device: Rc<Device>,
        queue: vk::Queue,
        command_pool: vk::CommandPool,
        render_pass: vk::RenderPass,
        descriptor_manager: Rc<DescriptorManager>,
        in_flight_frames: usize,
        context: &ImguiContext,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let renderer = {
            let allocator = {
                let allocator_create_info = AllocatorCreateInfo::new(
                    instance.vk_instance(),
                    device.vk_device(),
                    physical_device,
                );
                unsafe { Allocator::new(allocator_create_info)? }
            };

            // Texture width desired by user before building the atlas.
            // Must be a power-of-two. If you have many glyphs and your graphics API has texture size
            // restrictions, you may want to increase texture width to decrease the height.
            // For example, Apple's Metal API (MTLTextureDescriptor) only supports
            // a maximum size of 16384 (128x128) for texture dimension on M1 devices.
            // We are defining the max width to be the max image dimension size get from device
            // properties here to be safe.
            let device_properties = unsafe {
                instance
                    .vk_instance()
                    .get_physical_device_properties(physical_device)
            };
            context.context_mut().fonts().tex_desired_width =
                device_properties.limits.max_image_dimension2_d as i32;

            // Size imgui's per-frame ring buffers to match the
            // engine-level frames-in-flight ceiling, so frame N+1's
            // imgui pass doesn't stomp on frame N's still-in-flight
            // vertex/index buffers. The `in_flight_frames` argument to
            // this function is the swapchain image count (passed for
            // historical reasons); imgui's own pacing is independent
            // and must match `MAX_FRAMES_IN_FLIGHT`.
            let options = Some(Options {
                in_flight_frames: super::vulkan_engine::MAX_FRAMES_IN_FLIGHT,
                // On the OHOS logical path ImGui is composited in a color-only
                // render pass (no depth attachment); a pipeline with depth
                // test/write enabled is incompatible with that pass and its
                // draws are silently dropped. ImGui is 2D and ordered by draw
                // commands, so depth state is not needed there.
                enable_depth_test: !cfg!(ohos),
                enable_depth_write: !cfg!(ohos),
                ..Options::default()
            });

            Renderer::with_vk_mem_allocator(
                Arc::new(Mutex::new(allocator)),
                device.vk_device().clone(),
                queue,
                command_pool,
                render_pass,
                &mut context.context_mut(),
                options,
            )?
        };

        let allocator = DeviceAllocator::new(device.clone())?;
        let additive = ui_additive::AdditiveUi::new(device.clone(), allocator, render_pass)?;
        Ok(Self {
            renderer,
            descriptor_manager,
            texture_id_set: HashSet::new(),
            _device: device.clone(),
            additive,
        })
    }

    pub fn upsert_texture(
        &mut self,
        id: Option<TextureId>,
        descriptor_set: DescriptorSet,
    ) -> TextureId {
        if let Some(id) = id {
            let descriptor_set = self.renderer.textures().replace(id, descriptor_set);
            self.descriptor_manager
                .free_texture_descriptor_set(descriptor_set.unwrap());
            id
        } else {
            let id = self.renderer.textures().insert(descriptor_set);
            self.texture_id_set.insert(id);
            id
        }
    }

    pub fn remove_texture(&mut self, id: Option<TextureId>) {
        if let Some(id) = id {
            let descriptor_set = self.renderer.textures().remove(id);
            self.descriptor_manager
                .free_texture_descriptor_set(descriptor_set.unwrap());
            self.texture_id_set.remove(&id);
        }
    }

    pub fn set_render_pass(
        &mut self,
        render_pass: vk::RenderPass,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.additive.set_render_pass(render_pass)?;
        self.renderer.set_render_pass(render_pass)?;
        Ok(())
    }

    /// Rebuild the GPU font-atlas texture from the (possibly mutated)
    /// imgui font atlas. Called when a game font has been appended after
    /// initial atlas upload (see `ImguiContext::add_game_font`). Must run
    /// before the next `igNewFrame`, which asserts the atlas is built.
    pub fn rebuild_font_atlas(
        &mut self,
        queue: vk::Queue,
        command_pool: vk::CommandPool,
        context: &ImguiContext,
    ) {
        if let Err(err) =
            self.renderer
                .update_fonts_texture(queue, command_pool, &mut context.context_mut())
        {
            log::error!("Failed to rebuild imgui font atlas: {err}");
        }
        // Log the rebuilt atlas: the CJK glyph ranges are baked eagerly, so a
        // range/size change that pushes the atlas past the device's
        // maxImageDimension2D would silently drop all text.
        let mut ctx = context.context_mut();
        let atlas = ctx.fonts();
        let tex = atlas.build_rgba32_texture();
        log::info!(
            "Rebuilt imgui font atlas: {}x{} ({} bytes)",
            tex.width,
            tex.height,
            tex.data.len()
        );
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
        let [background, foreground] = crate::imgui::additive::take_images();
        if !frame.frame_begun {
            return Ok(());
        }

        let mut raw_data = unsafe {
            sys::igRender();
            *sys::igGetDrawData()
        };
        if let Some(extent) = extent
            && raw_data.DisplaySize.x > 0.
            && raw_data.DisplaySize.y > 0.
        {
            raw_data.FramebufferScale.x = extent.width as f32 / raw_data.DisplaySize.x;
            raw_data.FramebufferScale.y = extent.height as f32 / raw_data.DisplaySize.y;
        }
        // The copied header borrows the same lists for the duration of this draw.
        use imgui::internal::RawCast;
        let draw_data = unsafe { DrawData::from_raw(&raw_data) };

        self.additive.begin_frame();
        self.draw_overlays(command_buffer, draw_data, &background, true)?;
        if draw_data.total_idx_count > 0 {
            #[cfg(target_os = "ios")]
            if draw_data.draw_lists_count() > 1 && draw_data.total_vtx_count <= u16::MAX as i32 {
                self.cmd_draw_merged_zero_base_vertex(command_buffer, draw_data)?;
            } else {
                self.renderer.cmd_draw(command_buffer, draw_data)?;
            }
            #[cfg(not(target_os = "ios"))]
            self.renderer.cmd_draw(command_buffer, draw_data)?;
        }
        self.draw_overlays(command_buffer, draw_data, &foreground, false)
    }

    fn draw_overlays(
        &mut self,
        command_buffer: vk::CommandBuffer,
        draw_data: &DrawData,
        images: &[crate::imgui::additive::OverlayImage],
        background: bool,
    ) -> Result<(), Box<dyn Error>> {
        let descriptors = images
            .iter()
            .map(|image| {
                let textures = self.renderer.textures();
                let primary = textures.get(image.texture).copied()?;
                let mask = match image.blend.mask() {
                    Some(mask) => textures.get(mask.texture).copied()?,
                    None => primary,
                };
                Some([primary, mask])
            })
            .collect::<Vec<_>>();
        self.additive
            .draw(command_buffer, draw_data, images, &descriptors, background)
    }

    /// Flatten multiple ImGui draw lists into a single temporary `ImDrawList`
    /// with rebased `u16` indices so `vkCmdDrawIndexed` always uses
    /// `vertexOffset == 0` (required by iOS Simulator's `GPU Family Apple 2`).
    #[cfg(target_os = "ios")]
    fn cmd_draw_merged_zero_base_vertex(
        &mut self,
        command_buffer: vk::CommandBuffer,
        draw_data: &DrawData,
    ) -> Result<(), RendererError> {
        let mut merged_vtx: Vec<sys::ImDrawVert> =
            Vec::with_capacity(draw_data.total_vtx_count as usize);
        let mut merged_idx: Vec<sys::ImDrawIdx> =
            Vec::with_capacity(draw_data.total_idx_count as usize);
        let mut merged_cmd: Vec<sys::ImDrawCmd> = Vec::new();

        unsafe {
            let raw_data = &*(draw_data as *const DrawData as *const sys::ImDrawData);
            let list_ptrs =
                std::slice::from_raw_parts(raw_data.CmdLists, raw_data.CmdListsCount as usize);
            for &list_ptr in list_ptrs {
                let list = &*list_ptr;
                let base_vtx = merged_vtx.len() as u32;
                let base_idx = merged_idx.len() as u32;

                let vtx =
                    std::slice::from_raw_parts(list.VtxBuffer.Data, list.VtxBuffer.Size as usize);
                let idx =
                    std::slice::from_raw_parts(list.IdxBuffer.Data, list.IdxBuffer.Size as usize);
                let cmds =
                    std::slice::from_raw_parts(list.CmdBuffer.Data, list.CmdBuffer.Size as usize);

                merged_vtx.extend_from_slice(vtx);
                merged_idx.extend(idx.iter().map(|&i| (i as u32 + base_vtx) as sys::ImDrawIdx));
                for cmd in cmds {
                    let mut c = *cmd;
                    // Rebase indices if the individual draw command had its own VtxOffset.
                    if c.VtxOffset != 0 {
                        let start = (base_idx + c.IdxOffset) as usize;
                        let end = start + c.ElemCount as usize;
                        for elem in &mut merged_idx[start..end] {
                            *elem = (*elem as u32 + c.VtxOffset) as sys::ImDrawIdx;
                        }
                        c.VtxOffset = 0;
                    }
                    c.IdxOffset += base_idx;
                    merged_cmd.push(c);
                }
            }

            let mut merged_list: sys::ImDrawList = std::mem::zeroed();
            merged_list.VtxBuffer = sys::ImVector_ImDrawVert {
                Size: merged_vtx.len() as std::ffi::c_int,
                Capacity: merged_vtx.capacity() as std::ffi::c_int,
                Data: merged_vtx.as_mut_ptr(),
            };
            merged_list.IdxBuffer = sys::ImVector_ImDrawIdx {
                Size: merged_idx.len() as std::ffi::c_int,
                Capacity: merged_idx.capacity() as std::ffi::c_int,
                Data: merged_idx.as_mut_ptr(),
            };
            merged_list.CmdBuffer = sys::ImVector_ImDrawCmd {
                Size: merged_cmd.len() as std::ffi::c_int,
                Capacity: merged_cmd.capacity() as std::ffi::c_int,
                Data: merged_cmd.as_mut_ptr(),
            };

            let mut list_ptr: *mut sys::ImDrawList = &mut merged_list;
            let merged_raw = sys::ImDrawData {
                Valid: true,
                CmdListsCount: 1,
                TotalIdxCount: merged_idx.len() as std::ffi::c_int,
                TotalVtxCount: merged_vtx.len() as std::ffi::c_int,
                CmdLists: &mut list_ptr,
                ..*raw_data
            };
            let merged_ref = &*(&merged_raw as *const sys::ImDrawData as *const DrawData);
            self.renderer.cmd_draw(command_buffer, merged_ref)
        }
    }
}

impl Drop for ImguiRenderer {
    fn drop(&mut self) {
        for id in &self.texture_id_set {
            let set = self.renderer.textures().get(*id).unwrap();
            self.descriptor_manager.free_texture_descriptor_set(*set);
        }
    }
}
