//! Vulkan offscreen render target.
//!
//! Owns a self-contained color/depth framebuffer plus the per-frame
//! resources needed to drive a render pass that does not touch the
//! swapchain. Registers its color image with `imgui-rs-vulkan-renderer`
//! so the editor can sample it via `ui.image(...)` inside a tab body.
//!
//! Offscreen pipelines use this target's render pass and extent, since the
//! swapchain can have a different color format or scissor.

use super::allocator::DeviceAllocator;
use std::cell::RefCell;
use std::error::Error;
use std::rc::Rc;
use std::sync::Arc;

use ash::vk;
use imgui::TextureId;

use crate::rendering::{RenderTarget, RenderTargetError};

use super::adhoc_command_runner::AdhocCommandRunner;
use super::buffer::{Buffer, BufferType};
use super::descriptor_managers::DescriptorManager;
use super::device::Device;
use super::draw_frame::DrawFrame;
use super::image::Image;
use super::image_view::ImageView;
use super::imgui::ImguiRenderer;
use super::instance::Instance;
use super::pipeline_manager::PipelineManager;
use super::render_pass::RenderPass;
use super::uniform_buffers::{DynamicUniformBufferManager, PerFrameUniformBuffer};

/// Color attachment format used for offscreen previews and readback.
pub(super) const COLOR_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

/// Resources that get recreated on every `resize`. Kept in their own
/// struct so we can swap them out atomically and so `Drop` doesn't need
/// to special-case half-initialized state. Note: the `imgui::TextureId`
/// is *not* part of this struct — it's stable for the target's whole
/// lifetime (allocated in `new` and `upsert`-replaced on resize) so
/// script code holding the id stays valid without having to re-fetch
/// it through the texture cache after every resize.
struct Attachments {
    color_view: ImageView,
    color_image: Image,
    _depth_view: ImageView,
    _depth_image: Image,
    framebuffer: vk::Framebuffer,
}

pub struct VulkanRenderTarget {
    device: Rc<Device>,
    descriptor_manager: Rc<DescriptorManager>,
    allocator: Rc<DeviceAllocator>,
    _dub_manager: Arc<DynamicUniformBufferManager>,
    _command_runner: Rc<AdhocCommandRunner>,
    command_pool: vk::CommandPool,

    instance: Rc<Instance>,
    physical_device: vk::PhysicalDevice,

    width: u32,
    height: u32,
    clear_color: [f32; 4],

    pipelines: PipelineManager,
    attachments: Option<Attachments>,

    /// Stable for the target's whole lifetime. Allocated once in `new`
    /// and `upsert_texture`-replaced on every resize so the underlying
    /// descriptor follows the new color view without invalidating the
    /// id — meaning scripts holding `target.texture_id()` (and the
    /// `ImguiTextureCache` entry routing that com_id to this id) stay
    /// valid through resizes, and `resize` itself does not need to
    /// reach for the texture cache.
    preview_texture: Option<(Rc<RefCell<ImguiRenderer>>, TextureId)>,

    uniform_buffer: Buffer,
    draw_frame: DrawFrame,
    per_frame_descriptor_set: vk::DescriptorSet,

    command_buffer: vk::CommandBuffer,

    /// Completion fence for the offscreen submit that uses
    /// `command_buffer`. Created signaled so the first frame's
    /// `wait_for_fences` returns immediately. The engine waits on this
    /// (and resets it) before re-recording/re-submitting the single
    /// command buffer each frame, so an in-flight offscreen pass is
    /// never overwritten — without this the command buffer is reused
    /// while still executing, which loses the device under load.
    in_flight_fence: vk::Fence,
    submission_error: Option<vk::Result>,
}

pub(super) fn check_extent(
    instance: &Instance,
    physical_device: vk::PhysicalDevice,
    width: u32,
    height: u32,
) -> Result<(), RenderTargetError> {
    let limits = instance
        .get_physical_device_properties(physical_device)
        .limits;
    if width == 0
        || height == 0
        || width
            > limits
                .max_image_dimension2_d
                .min(limits.max_framebuffer_width)
        || height
            > limits
                .max_image_dimension2_d
                .min(limits.max_framebuffer_height)
    {
        return Err(RenderTargetError::InvalidExtent { width, height });
    }
    Ok(())
}

impl VulkanRenderTarget {
    pub fn new(
        width: u32,
        height: u32,
        instance: &Rc<Instance>,
        physical_device: vk::PhysicalDevice,
        device: Rc<Device>,
        allocator: Rc<DeviceAllocator>,
        descriptor_manager: Rc<DescriptorManager>,
        dub_manager: Arc<DynamicUniformBufferManager>,
        command_runner: Rc<AdhocCommandRunner>,
        imgui: Option<Rc<RefCell<ImguiRenderer>>>,
    ) -> Result<Self, Box<dyn Error>> {
        let w = width.max(1);
        let h = height.max(1);
        check_extent(instance, physical_device, w, h)?;
        let command_pool = command_runner.command_pool();
        let depth_fmt = probe_depth_format(&instance.vk_instance(), physical_device, &allocator)?;
        let render_pass = RenderPass::try_new_offscreen(device.clone(), COLOR_FORMAT, depth_fmt)?;

        let uniform_buffer = Buffer::new_dynamic_buffer(
            &allocator,
            BufferType::Uniform,
            std::mem::size_of::<PerFrameUniformBuffer>(),
            1,
        )?;

        let draw_frame = DrawFrame::try_new(&allocator, &descriptor_manager, &dub_manager)?;
        let pipelines = PipelineManager::with_render_pass(
            device.clone(),
            &descriptor_manager,
            COLOR_FORMAT,
            depth_fmt,
            vk::Extent2D {
                width: w,
                height: h,
            },
            render_pass,
        );

        let mut target = Self {
            device,
            descriptor_manager,
            allocator,
            _dub_manager: dub_manager,
            _command_runner: command_runner,
            command_pool,
            instance: Rc::clone(instance),
            physical_device,
            width: w,
            height: h,
            clear_color: [0., 0., 0., 1.],
            pipelines,
            attachments: None,
            preview_texture: None,
            uniform_buffer,
            draw_frame,
            per_frame_descriptor_set: vk::DescriptorSet::null(),
            command_buffer: vk::CommandBuffer::null(),
            in_flight_fence: vk::Fence::null(),
            submission_error: None,
        };
        target.per_frame_descriptor_set = target
            .descriptor_manager
            .allocate_per_frame_descriptor_sets(std::slice::from_ref(&target.uniform_buffer))?[0];
        let alloc_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(command_pool)
            .command_buffer_count(1)
            .level(vk::CommandBufferLevel::PRIMARY);
        target.command_buffer = target.device.allocate_command_buffers(&alloc_info)?[0];
        target.in_flight_fence = target.device.create_fence(true)?;
        let attachments = target.build_attachments(w, h)?;
        let color_view = attachments.color_view.vk_image_view();
        target.attachments = Some(attachments);
        if let Some(imgui) = imgui {
            let set = target
                .descriptor_manager
                .create_image_view_descriptor_set(color_view)?;
            let id = imgui.borrow_mut().upsert_texture(None, set);
            target.preview_texture = Some((imgui, id));
        }
        Ok(target)
    }

    fn build_attachments(&self, width: u32, height: u32) -> Result<Attachments, Box<dyn Error>> {
        build_attachments(
            &self.device,
            &self.allocator,
            &self.instance.vk_instance(),
            self.physical_device,
            self.pipelines.render_pass(),
            width,
            height,
        )
    }

    pub(super) fn check_owner(
        &self,
        runner: &Rc<AdhocCommandRunner>,
    ) -> Result<(), RenderTargetError> {
        if !Rc::ptr_eq(&self.device, runner.device()) {
            return Err(RenderTargetError::WrongDevice);
        }
        if !Rc::ptr_eq(&self._command_runner, runner) {
            return Err(RenderTargetError::WrongOwner);
        }
        Ok(())
    }

    pub(super) fn submission_error(&self) -> Option<vk::Result> {
        self.submission_error
    }

    pub(super) fn mark_submission_failed(&mut self, error: vk::Result) {
        self.submission_error = Some(error);
    }

    pub fn clear_color(&self) -> [f32; 4] {
        self.clear_color
    }

    pub fn vk_framebuffer(&self) -> vk::Framebuffer {
        self.attachments
            .as_ref()
            .map(|a| a.framebuffer)
            .unwrap_or_else(vk::Framebuffer::null)
    }

    pub(super) fn color_image(&self) -> vk::Image {
        self.attachments.as_ref().unwrap().color_image.vk_image()
    }

    pub fn vk_command_buffer(&self) -> vk::CommandBuffer {
        self.command_buffer
    }

    pub fn vk_in_flight_fence(&self) -> vk::Fence {
        self.in_flight_fence
    }

    pub fn per_frame_descriptor_set(&self) -> vk::DescriptorSet {
        self.per_frame_descriptor_set
    }

    pub fn uniform_buffer_mut(&mut self) -> &mut Buffer {
        &mut self.uniform_buffer
    }

    pub(super) fn draw_resources(&mut self) -> (&mut PipelineManager, &DrawFrame) {
        (&mut self.pipelines, &self.draw_frame)
    }

    pub(super) fn draw_frame_mut(&mut self) -> &mut DrawFrame {
        &mut self.draw_frame
    }

    pub fn vk_extent(&self) -> vk::Extent2D {
        vk::Extent2D {
            width: self.width,
            height: self.height,
        }
    }
}

impl RenderTarget for VulkanRenderTarget {
    fn clear_color(&self) -> [f32; 4] {
        self.clear_color
    }

    fn set_clear_color(&mut self, color: [f32; 4]) {
        self.clear_color = color;
    }

    fn extent(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn resize(&mut self, width: u32, height: u32) {
        if let Err(error) = self.try_resize(width.max(1), height.max(1)) {
            log::warn!("resize offscreen target: {error}");
        }
    }

    fn try_resize(&mut self, width: u32, height: u32) -> Result<(), RenderTargetError> {
        check_extent(&self.instance, self.physical_device, width, height)?;
        if (width, height) == self.extent() {
            return Ok(());
        }
        unsafe { self.device.vk_device().device_wait_idle() }.map_err(|error| {
            RenderTargetError::backend("wait to resize offscreen target", error)
        })?;

        let new_attachments = self
            .build_attachments(width, height)
            .map_err(|error| RenderTargetError::backend("resize offscreen attachments", error))?;
        if let Some((imgui, id)) = &self.preview_texture {
            let set = match self
                .descriptor_manager
                .create_image_view_descriptor_set(new_attachments.color_view.vk_image_view())
            {
                Ok(set) => set,
                Err(error) => {
                    self.device.destroy_framebuffer(new_attachments.framebuffer);
                    return Err(RenderTargetError::backend(
                        "bind resized preview image",
                        error,
                    ));
                }
            };
            imgui.borrow_mut().upsert_texture(Some(*id), set);
        }

        if let Some(old) = self.attachments.replace(new_attachments) {
            self.device.destroy_framebuffer(old.framebuffer);
        }
        self.width = width;
        self.height = height;
        self.pipelines.set_extent(self.vk_extent());
        Ok(())
    }

    fn imgui_texture_id(&self) -> u64 {
        self.preview_texture
            .as_ref()
            .expect("only preview targets have an ImGui texture")
            .1
            .id() as u64
    }

    fn as_vulkan_mut(&mut self) -> Option<&mut VulkanRenderTarget> {
        Some(self)
    }
}

impl Drop for VulkanRenderTarget {
    fn drop(&mut self) {
        let _ = unsafe { self.device.vk_device().device_wait_idle() };
        if let Some((imgui, id)) = &self.preview_texture {
            imgui.borrow_mut().remove_texture(Some(*id));
        }
        if let Some(old) = self.attachments.take() {
            self.device.destroy_framebuffer(old.framebuffer);
        }
        if self.in_flight_fence != vk::Fence::null() {
            self.device.destroy_fence(self.in_flight_fence);
        }
        if self.command_buffer != vk::CommandBuffer::null() {
            self.device
                .free_command_buffers(self.command_pool, &[self.command_buffer]);
        }
        if self.per_frame_descriptor_set != vk::DescriptorSet::null() {
            self.descriptor_manager
                .free_per_frame_descriptor_sets(&[self.per_frame_descriptor_set]);
        }
    }
}

fn probe_depth_format(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    allocator: &Rc<DeviceAllocator>,
) -> Result<vk::Format, Box<dyn Error>> {
    // One-shot 1x1 probe to reuse the swapchain's depth-format selection
    // table inside `Image::new_depth_image` without duplicating it.
    let probe = Image::new_depth_image(instance, physical_device, allocator, 1, 1)?;
    Ok(probe.vk_format())
}

#[allow(clippy::too_many_arguments)]
fn build_attachments(
    device: &Rc<Device>,
    allocator: &Rc<DeviceAllocator>,
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    render_pass: &RenderPass,
    width: u32,
    height: u32,
) -> Result<Attachments, Box<dyn Error>> {
    let color_image = Image::new_color_attachment_image_with(
        allocator,
        width,
        height,
        COLOR_FORMAT,
        vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_SRC,
    )?;
    let color_view = ImageView::new_color_image_view(
        device.clone(),
        color_image.vk_image(),
        color_image.vk_format(),
        color_image.mip_levels(),
    )?;
    let depth_image = Image::new_depth_image(instance, physical_device, allocator, width, height)?;
    let depth_view = ImageView::new_depth_image_view(
        device.clone(),
        depth_image.vk_image(),
        depth_image.vk_format(),
    )?;

    let attachments = [color_view.vk_image_view(), depth_view.vk_image_view()];
    let create_info = vk::FramebufferCreateInfo::default()
        .render_pass(render_pass.vk_render_pass())
        .attachments(&attachments)
        .layers(1)
        .width(width)
        .height(height);
    let framebuffer = device.create_framebuffer(&create_info)?;

    Ok(Attachments {
        color_image,
        color_view,
        _depth_image: depth_image,
        _depth_view: depth_view,
        framebuffer,
    })
}
