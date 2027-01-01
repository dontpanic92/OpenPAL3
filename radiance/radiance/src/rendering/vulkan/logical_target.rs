use super::allocator::DeviceAllocator;
use std::rc::Rc;

use ash::vk;

use super::adhoc_command_runner::AdhocCommandRunner;
use super::creation_helpers;
use super::descriptor_managers::DescriptorManager;
use super::device::Device;
use super::image::Image;
use super::image_view::ImageView;
use super::instance::Instance;
use super::pipeline_manager::PipelineManager;
use super::render_pass::RenderPass;

/// Optional auxiliary render path that draws the 3D scene at a lower
/// (logical) resolution into an offscreen color image, then blits the
/// result up to the acquired swapchain image (LINEAR filter) and lets
/// imgui render at native swapchain resolution on top.
///
/// Owned by [`SwapChain`] when `SceneScaleMode::Logical` is active.
/// Resources are per swapchain image so they pipeline cleanly with
/// `MAX_FRAMES_IN_FLIGHT` and the per-image fence guard.
pub(super) struct LogicalRenderPath {
    device: Rc<Device>,
    pub(super) logical_extent: vk::Extent2D,

    /// Scene pipelines with scissors sized to the logical target, not the swapchain.
    /// Their render pass's final layout for the color
    /// attachment is `TRANSFER_SRC_OPTIMAL` so the immediate next
    /// command can blit it into the swapchain image without a manual
    /// barrier.
    pub(super) scene_pipelines: PipelineManager,
    /// Imgui-only render pass that draws on top of the
    /// already-populated swapchain image. Color attachment uses
    /// `LOAD` op (preserve blit result), `initial_layout =
    /// COLOR_ATTACHMENT_OPTIMAL` (caller barriers from
    /// `TRANSFER_DST_OPTIMAL`), `final_layout = PRESENT_SRC_KHR`.
    pub(super) imgui_render_pass: RenderPass,

    /// Per swapchain image. RAII through `Drop`.
    _offscreen_color_images: Vec<Image>,
    pub(super) offscreen_color_views: Vec<ImageView>,
    _offscreen_depth_images: Vec<Image>,
    pub(super) offscreen_depth_views: Vec<ImageView>,

    /// Framebuffers for the offscreen scene pass — one per swapchain
    /// image. Sized at `logical_extent`.
    pub(super) offscreen_framebuffers: Vec<vk::Framebuffer>,
    /// Cached raw color image handles for `vkCmdBlitImage` source.
    pub(super) offscreen_color_image_handles: Vec<vk::Image>,
    /// Framebuffers for the imgui-only pass — one per swapchain
    /// image. Sized at swapchain `current_extent`.
    pub(super) imgui_framebuffers: Vec<vk::Framebuffer>,
}

impl LogicalRenderPath {
    pub(super) fn new(
        instance: &Rc<Instance>,
        device: Rc<Device>,
        descriptor_manager: &Rc<DescriptorManager>,
        allocator: &Rc<DeviceAllocator>,
        physical_device: vk::PhysicalDevice,
        swapchain_format: vk::Format,
        swapchain_image_views: &Vec<ImageView>,
        swapchain_extent: vk::Extent2D,
        logical_extent: vk::Extent2D,
        command_runner: &Rc<AdhocCommandRunner>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let logical_extent = vk::Extent2D {
            width: logical_extent.width.max(1),
            height: logical_extent.height.max(1),
        };

        // Probe depth format once via a throw-away depth image (matches
        // the swapchain's existing depth-format probing in `SwapChain::new`).
        // Per-image depths are then created against the same format.
        let probe_depth = Image::new_depth_image(
            &instance.vk_instance(),
            physical_device,
            allocator,
            logical_extent.width,
            logical_extent.height,
        )?;
        let depth_format = probe_depth.vk_format();
        drop(probe_depth);

        let offscreen_render_pass =
            RenderPass::new_offscreen_blit_src(device.clone(), swapchain_format, depth_format);
        let imgui_render_pass = RenderPass::new_imgui_only(device.clone(), swapchain_format);

        let image_count = swapchain_image_views.len();
        let mut offscreen_color_images = Vec::with_capacity(image_count);
        let mut offscreen_color_views = Vec::with_capacity(image_count);
        let mut offscreen_depth_images = Vec::with_capacity(image_count);
        let mut offscreen_depth_views = Vec::with_capacity(image_count);
        let mut offscreen_framebuffers = Vec::with_capacity(image_count);
        let mut offscreen_color_image_handles = Vec::with_capacity(image_count);

        for _ in 0..image_count {
            let mut color = Image::new_color_attachment_image_with(
                allocator,
                logical_extent.width,
                logical_extent.height,
                swapchain_format,
                vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::SAMPLED,
            )?;
            // Transit once to UNDEFINED→COLOR_ATTACHMENT_OPTIMAL is not
            // needed because the offscreen RP uses `initial_layout =
            // UNDEFINED` (we clear on every frame). Leave the image in
            // its default UNDEFINED state.
            let _ = &mut color;

            let color_view = ImageView::new_color_image_view(
                device.clone(),
                color.vk_image(),
                swapchain_format,
                1,
            )?;

            let mut depth = Image::new_depth_image(
                &instance.vk_instance(),
                physical_device,
                allocator,
                logical_extent.width,
                logical_extent.height,
            )?;
            depth.transit_layout(
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                command_runner,
            )?;
            let depth_view = ImageView::new_depth_image_view(
                device.clone(),
                depth.vk_image(),
                depth.vk_format(),
            )?;

            let attachments = [color_view.vk_image_view(), depth_view.vk_image_view()];
            let fb_info = vk::FramebufferCreateInfo::default()
                .render_pass(offscreen_render_pass.vk_render_pass())
                .attachments(&attachments)
                .layers(1)
                .width(logical_extent.width)
                .height(logical_extent.height);
            let fb = device.create_framebuffer(&fb_info)?;

            offscreen_color_image_handles.push(color.vk_image());
            offscreen_color_images.push(color);
            offscreen_color_views.push(color_view);
            offscreen_depth_images.push(depth);
            offscreen_depth_views.push(depth_view);
            offscreen_framebuffers.push(fb);
        }

        let imgui_framebuffers = creation_helpers::create_color_only_framebuffers(
            &device,
            swapchain_image_views,
            &swapchain_extent,
            imgui_render_pass.vk_render_pass(),
        )?;
        let scene_pipelines = PipelineManager::with_render_pass(
            device.clone(),
            descriptor_manager,
            swapchain_format,
            depth_format,
            logical_extent,
            offscreen_render_pass,
        );

        Ok(Self {
            device,
            logical_extent,
            scene_pipelines,
            imgui_render_pass,
            _offscreen_color_images: offscreen_color_images,
            offscreen_color_views,
            _offscreen_depth_images: offscreen_depth_images,
            offscreen_depth_views,
            offscreen_framebuffers,
            offscreen_color_image_handles,
            imgui_framebuffers,
        })
    }
}

impl Drop for LogicalRenderPath {
    fn drop(&mut self) {
        for fb in self.offscreen_framebuffers.drain(..) {
            self.device.destroy_framebuffer(fb);
        }
        for fb in self.imgui_framebuffers.drain(..) {
            self.device.destroy_framebuffer(fb);
        }
    }
}
