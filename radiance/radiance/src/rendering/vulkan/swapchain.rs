use super::allocator::DeviceAllocator;
use super::bloom::BloomPass;
use super::creation_helpers;
use super::descriptor_managers::DescriptorManager;
use super::draw_frame::DrawFrame;
use super::frame_plan_compiler::{
    CompiledFramePlan, CompiledMainOp, CompiledPreSceneOp, ReflectionListKind,
};
use super::image::Image;
use super::image_view::ImageView;
use super::logical_target::LogicalRenderPath;
use super::material::StageZeroAddressState;
use super::pal4_shadow_receiver::{Pal4WorldShadowCache, ProjectedBindings};
use super::pipeline_manager::PipelineManager;
use super::render_object::VulkanRenderObject;
use super::render_pass::{RenderPass, SceneSplit};
use super::shadow_map::ShadowMap;
use super::uniform_buffers::PerFrameUniformBuffer;
use super::water_reflection::{
    HarborReflectionPass, HarborRefractionPass, HarborRefractionSnapshot, WATER_REFLECTION_SIZE,
    WaterCameraFrames, WaterReflectionPass, half_scene_extent, writes_planar_refraction_mask,
    writes_water_refraction_mask,
};
use super::{adhoc_command_runner::AdhocCommandRunner, device::Device};
use super::{
    buffer::{Buffer, BufferType},
    instance::Instance,
};
use crate::scene::{Bloom, Viewport};
use crate::{imgui::ImguiFrame, rendering::vulkan::imgui::ImguiRenderer};
use crate::{math::Mat44, rendering::Pal4WorldShadow};
use ash::prelude::VkResult;
use ash::vk;
use std::cell::RefCell;
use std::error::Error;
use std::rc::Rc;

pub(super) struct RecordedPlanarDraw {
    pub(super) object: Rc<VulkanRenderObject>,
    pub(super) list: &'static str,
    pub(super) index_count: u32,
    pub(super) blend: crate::rendering::BlendMode,
    pub(super) depth: crate::rendering::DepthMode,
    pub(super) split_tail: bool,
}

pub struct SwapChain {
    fullscreen_ui: Option<FullscreenUi>,
    // Drop the scatter framebuffers before the scene depth views they borrow.
    light_scatter: Option<super::light_scatter::LightScatterPass>,
    native_scatter_passes: Option<(RenderPass, RenderPass)>,
    instance: Rc<Instance>,
    physical_device: vk::PhysicalDevice,
    pub(super) device: Rc<Device>,
    allocator: Rc<DeviceAllocator>,
    command_runner: Rc<AdhocCommandRunner>,
    pal4_world_shadows: Pal4WorldShadowCache,
    pub(super) descriptor_manager: Rc<DescriptorManager>,
    command_pool: vk::CommandPool,
    images: Vec<vk::Image>,
    _image_views: Vec<ImageView>,
    depth_image_views: Vec<ImageView>,
    _depth_images: Vec<Image>,
    depth_format: vk::Format,
    uniform_buffers: Vec<Buffer>,
    per_frame_descriptor_sets: Vec<vk::DescriptorSet>,
    framebuffers: Vec<vk::Framebuffer>,
    command_buffers: Vec<vk::CommandBuffer>,
    capabilities: vk::SurfaceCapabilitiesKHR,
    /// Surface format the swapchain was created with. Stored so the
    /// readback path can inspect it without re-querying the surface.
    format: vk::SurfaceFormatKHR,
    pub(super) pipeline_manager: PipelineManager,
    render_pass: vk::RenderPass,
    imgui: Option<Rc<RefCell<ImguiRenderer>>>,

    /// Engine-owned directional shadow map (depth target + depth pipelines +
    /// sampler), shared so it survives swapchain recreation. The depth pass is
    /// recorded at the start of each frame's command buffer (before the main
    /// scene pass) whenever the scene carries a sun.
    pub(super) shadow_map: Rc<ShadowMap>,

    /// `Some` when `SceneScaleMode::Logical` is active. Holds the
    /// offscreen scene target + dedicated imgui render pass + auxiliary
    /// framebuffers used by `record_command_buffers`'s logical path.
    /// `None` keeps the original Native path (scene + imgui combined
    /// into one render pass).
    logical: Option<LogicalRenderPath>,

    /// Lazily-allocated PAL5-style bloom post-process pass. Stays `None`
    /// until a scene requests `SceneLighting::bloom = Some(...)`.
    bloom: Option<BloomPass>,

    /// Lazily-allocated 512×512 planar reflection pass for PAL5 water planes.
    /// Stays `None` until a scene draws a reflective water plane.
    // Keep both extents alive until swapchain teardown: a previous view can still be in flight.
    water_reflection: [Option<WaterReflectionPass>; 2],
    planar_sky_camera_frames: Option<WaterCameraFrames>,
    planar_sun_camera_frames: Option<WaterCameraFrames>,
    harbor_reflection: Option<HarborReflectionPass>,
    harbor_refraction: Option<HarborRefractionPass>,
    harbor_reflection_unavailable: bool,
    harbor_refraction_unavailable: bool,
    harbor_snapshot_unavailable: bool,
    color_visibility: Option<super::color_visibility::ColorVisibilityTarget>,
    light_scatter_unavailable: bool,

    swapchain: SwapchainHandle,
}

struct SwapchainHandle {
    loader: ash::khr::swapchain::Device,
    handle: vk::SwapchainKHR,
    _device: Rc<Device>,
}

impl Drop for SwapchainHandle {
    fn drop(&mut self) {
        unsafe { self.loader.destroy_swapchain(self.handle, None) };
    }
}

#[derive(Clone, Copy)]
struct SceneTarget {
    render_pass: vk::RenderPass,
    framebuffer: vk::Framebuffer,
    color: vk::Image,
    extent: vk::Extent2D,
}

struct FullscreenUi {
    device: Rc<Device>,
    pass: RenderPass,
    framebuffers: Vec<vk::Framebuffer>,
    has_depth: bool,
}

impl FullscreenUi {
    fn new(
        device: Rc<Device>,
        color_format: vk::Format,
        depth: Option<(vk::Format, &[ImageView])>,
        colors: &[ImageView],
        extent: vk::Extent2D,
    ) -> VkResult<Self> {
        let pass =
            RenderPass::for_fullscreen_ui(device.clone(), color_format, depth.map(|(f, _)| f))?;
        let mut target = Self {
            device,
            pass,
            framebuffers: Vec::with_capacity(colors.len()),
            has_depth: depth.is_some(),
        };
        for (index, color) in colors.iter().enumerate() {
            let attachments = [
                color.vk_image_view(),
                depth.map_or(vk::ImageView::null(), |(_, views)| {
                    views[index].vk_image_view()
                }),
            ];
            target.framebuffers.push(
                target.device.create_framebuffer(
                    &vk::FramebufferCreateInfo::default()
                        .render_pass(target.pass.vk_render_pass())
                        .attachments(&attachments[..if depth.is_some() { 2 } else { 1 }])
                        .width(extent.width)
                        .height(extent.height)
                        .layers(1),
                )?,
            );
        }
        Ok(target)
    }
}

fn route_fullscreen_ui<T>(
    effect: Option<&crate::rendering::CustomFullscreenEffect>,
    frame: T,
    capture: impl FnOnce(T) -> Result<(), Box<dyn Error>>,
) -> Result<Option<T>, Box<dyn Error>> {
    if effect.is_some_and(|effect| effect.capture_ui) {
        capture(frame)?;
        Ok(None)
    } else {
        Ok(Some(frame))
    }
}

impl Drop for FullscreenUi {
    fn drop(&mut self) {
        for &framebuffer in &self.framebuffers {
            self.device.destroy_framebuffer(framebuffer);
        }
    }
}

impl SwapChain {
    /// Pre-compile the pipelines a material needs into the scene pipeline
    /// manager (see `RenderingEngine::prewarm_material`).
    pub(super) fn prewarm_material(
        &mut self,
        material: &super::material::VulkanMaterial,
    ) -> ash::prelude::VkResult<()> {
        match self.logical.as_mut() {
            Some(logical) => logical.scene_pipelines.prewarm_material(material),
            None => self.pipeline_manager.prewarm_material(material),
        }
    }

    pub fn new(
        instance: &Rc<Instance>,
        device: Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        command_pool: vk::CommandPool,
        physical_device: vk::PhysicalDevice,
        queue: vk::Queue,
        surface: vk::SurfaceKHR,
        mut capabilities: vk::SurfaceCapabilitiesKHR,
        format: vk::SurfaceFormatKHR,
        present_mode: vk::PresentModeKHR,
        descriptor_manager: &Rc<DescriptorManager>,
        command_runner: &Rc<AdhocCommandRunner>,
        logical_extent: Option<vk::Extent2D>,
        shadow_map: Rc<ShadowMap>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        // Make it at least 1x1 pixel for images
        capabilities.current_extent.width = capabilities.current_extent.width.max(1);
        capabilities.current_extent.height = capabilities.current_extent.height.max(1);

        let device_fn =
            ash::khr::swapchain::Device::new(&instance.vk_instance(), &device.vk_device());
        // In Logical mode we blit into the swapchain image, which
        // requires TRANSFER_DST usage. Verify the surface supports it
        // before requesting; otherwise fall back to Native to avoid
        // swapchain-creation failure on a restricted platform.
        let want_transfer_dst = logical_extent.is_some();
        let supports_transfer_dst = capabilities
            .supported_usage_flags
            .contains(vk::ImageUsageFlags::TRANSFER_DST);
        let use_logical = want_transfer_dst && supports_transfer_dst;
        if want_transfer_dst && !supports_transfer_dst {
            log::warn!(
                "SceneScaleMode::Logical requested but surface does not advertise \
                 TRANSFER_DST usage; falling back to Native rendering."
            );
        }
        let mut extra_usage = if use_logical {
            vk::ImageUsageFlags::TRANSFER_DST
        } else {
            vk::ImageUsageFlags::empty()
        };
        extra_usage |= capabilities.supported_usage_flags & vk::ImageUsageFlags::TRANSFER_SRC;
        let handle = creation_helpers::create_swapchain_with_usage(
            &device_fn,
            surface,
            capabilities,
            format,
            present_mode,
            extra_usage,
        )?;

        let swapchain = SwapchainHandle {
            loader: device_fn,
            handle,
            _device: device.clone(),
        };
        let images = unsafe { swapchain.loader.get_swapchain_images(handle)? };
        if images.is_empty() {
            return Err(vk::Result::ERROR_INITIALIZATION_FAILED.into());
        }
        let image_views = creation_helpers::create_image_views(&device, &images, format)?;
        let uniform_buffers: Vec<Buffer> = (0..images.len())
            .map(|_| {
                Buffer::new_dynamic_buffer(
                    allocator,
                    BufferType::Uniform,
                    std::mem::size_of::<PerFrameUniformBuffer>(),
                    1,
                )
            })
            .collect::<Result<_, _>>()?;

        // One depth image per swapchain image. The Native render path
        // runs `MAX_FRAMES_IN_FLIGHT` frames concurrently, each targeting
        // a different swapchain color image; sharing a single depth buffer
        // across them races the depth attachment (no cross-frame sync),
        // which shows up as flashing / disappearing geometry on drivers
        // that don't serialize overlapping frames (e.g. AMD). Giving each
        // swapchain image its own depth buffer removes the hazard — the
        // Logical path already does this via `LogicalRenderPath`.
        let mut depth_images = Vec::with_capacity(images.len());
        let mut depth_image_views = Vec::with_capacity(images.len());
        for _ in 0..images.len() {
            let mut depth_image = Image::new_depth_image(
                &instance.vk_instance(),
                physical_device,
                &allocator,
                capabilities.current_extent.width,
                capabilities.current_extent.height,
            )?;

            depth_image.transit_layout(
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                command_runner,
            )?;
            let depth_image_view = ImageView::new_depth_image_view(
                device.clone(),
                depth_image.vk_image(),
                depth_image.vk_format(),
            )?;

            depth_images.push(depth_image);
            depth_image_views.push(depth_image_view);
        }
        let depth_format = depth_images[0].vk_format();

        // NOTE: we deliberately do NOT call
        // `descriptor_manager.reset_per_frame_descriptor_pool()` here. The
        // pool is created with `FREE_DESCRIPTOR_SET` and the previous
        // `SwapChain::Drop` already frees its own per-frame descriptor
        // sets explicitly. Resetting would invalidate descriptor sets
        // allocated by `VulkanRenderTarget`s, breaking offscreen previews
        // across swapchain recreation (e.g. window resize).
        let pipeline_manager = PipelineManager::try_new(
            device.clone(),
            &descriptor_manager,
            format.format,
            depth_format,
            capabilities.current_extent,
        )?;
        let render_pass = pipeline_manager.render_pass().vk_render_pass();
        let mut target = Self {
            instance: instance.clone(),
            physical_device,
            device,
            allocator: allocator.clone(),
            command_runner: command_runner.clone(),
            pal4_world_shadows: Pal4WorldShadowCache::default(),
            descriptor_manager: descriptor_manager.clone(),
            command_pool,
            images,
            _image_views: image_views,
            _depth_images: depth_images,
            depth_image_views,
            depth_format,
            uniform_buffers,
            per_frame_descriptor_sets: Vec::new(),
            framebuffers: Vec::new(),
            command_buffers: Vec::new(),
            capabilities,
            format,
            pipeline_manager,
            render_pass,
            imgui: None,
            shadow_map,
            logical: None,
            bloom: None,
            fullscreen_ui: None,
            water_reflection: [None, None],
            planar_sky_camera_frames: None,
            planar_sun_camera_frames: None,
            harbor_reflection: None,
            harbor_refraction: None,
            harbor_reflection_unavailable: false,
            harbor_refraction_unavailable: false,
            harbor_snapshot_unavailable: false,
            color_visibility: None,
            light_scatter: None,
            native_scatter_passes: None,
            light_scatter_unavailable: false,
            swapchain,
        };
        target.per_frame_descriptor_sets =
            descriptor_manager.allocate_per_frame_descriptor_sets(&target.uniform_buffers)?;
        descriptor_manager.write_shadow_map_binding(
            &target.per_frame_descriptor_sets,
            target.shadow_map.image_view(),
            target.shadow_map.sampler(),
        );
        target.framebuffers = creation_helpers::create_framebuffers(
            &target.device,
            &target._image_views,
            &target.depth_image_views,
            &capabilities.current_extent,
            render_pass,
        )?;
        target.command_buffers = target.device.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(command_pool)
                .command_buffer_count(target.framebuffers.len() as u32)
                .level(vk::CommandBufferLevel::PRIMARY),
        )?;

        if let Some(extent) = logical_extent.filter(|_| use_logical) {
            match LogicalRenderPath::new(
                instance,
                target.device.clone(),
                descriptor_manager,
                allocator,
                physical_device,
                format.format,
                &target._image_views,
                capabilities.current_extent,
                extent,
                command_runner,
            ) {
                Ok(logical) => target.logical = Some(logical),
                Err(error)
                    if error.downcast_ref::<vk::Result>()
                        == Some(&vk::Result::ERROR_DEVICE_LOST) =>
                {
                    return Err(error);
                }
                Err(error) => {
                    log::error!(
                        "SceneScaleMode::Logical setup failed ({error}); falling back to Native."
                    );
                }
            }
        }
        Ok(target)
    }

    /// Render pass the imgui renderer should be configured against. In
    /// Native mode this matches the combined scene+ui pass. In Logical
    /// mode this is the dedicated imgui-only render pass that draws on
    /// top of the blitted scene.
    pub fn imgui_render_pass(&self) -> vk::RenderPass {
        match &self.logical {
            Some(l) => l.imgui_render_pass.vk_render_pass(),
            None => self.render_pass,
        }
    }

    /// Logical scene extent in pixels when `SceneScaleMode::Logical` is
    /// active; otherwise the swapchain `current_extent`.
    pub fn scene_extent(&self) -> vk::Extent2D {
        match &self.logical {
            Some(l) => l.logical_extent,
            None => self.capabilities.current_extent,
        }
    }

    #[allow(dead_code)]
    pub fn is_logical_mode(&self) -> bool {
        self.logical.is_some()
    }

    pub fn set_imgui(&mut self, imgui: Rc<RefCell<ImguiRenderer>>) {
        self.imgui = Some(imgui);
    }

    pub fn images_len(&self) -> usize {
        self.images.len()
    }

    /// Read-only access to a swapchain image handle. Used by the
    /// rendering engine's `capture_last_frame` to record a transfer
    /// from the most recently presented image into a staging buffer.
    pub fn image(&self, index: usize) -> vk::Image {
        self.images[index]
    }

    /// Surface format the swapchain was created with (carries the
    /// pixel format the readback path needs to interpret).
    pub fn format(&self) -> vk::SurfaceFormatKHR {
        self.format
    }

    /// Current swapchain image extent in pixels. Mirrors the
    /// capabilities snapshot taken at creation; window resizes
    /// recreate the swapchain so this stays accurate for the
    /// lifetime of a single `SwapChain` instance.
    pub fn image_extent(&self) -> vk::Extent2D {
        self.capabilities.current_extent
    }

    pub fn acquire_next_image(
        &self,
        timeout: u64,
        semaphore: vk::Semaphore,
        fence: vk::Fence,
    ) -> VkResult<(u32, bool)> {
        unsafe {
            self.swapchain.loader.acquire_next_image(
                self.swapchain.handle,
                timeout,
                semaphore,
                fence,
            )
        }
    }

    pub fn update_ubo<T>(&mut self, image_index: usize, data: &[T]) -> Result<(), Box<dyn Error>> {
        self.uniform_buffers[image_index].try_copy_memory_from(data)
    }

    pub fn present(
        &mut self,
        image_index: u32,
        queue: vk::Queue,
        wait_semaphores: &[vk::Semaphore],
    ) -> VkResult<bool> {
        let swapchains = [self.swapchain.handle];
        let image_indices = [image_index];
        let present_info = vk::PresentInfoKHR::default()
            .wait_semaphores(&wait_semaphores)
            .swapchains(&swapchains)
            .image_indices(&image_indices);

        unsafe { self.swapchain.loader.queue_present(queue, &present_info) }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_color_visibility(&mut self) -> bool {
        if self.color_visibility.is_none() {
            if !matches!(
                self.format.format,
                vk::Format::R8G8B8A8_UNORM
                    | vk::Format::R8G8B8A8_SRGB
                    | vk::Format::B8G8R8A8_UNORM
                    | vk::Format::B8G8R8A8_SRGB
            ) {
                return false;
            }
            self.color_visibility = super::color_visibility::ColorVisibilityTarget::new(
                &self.instance,
                self.physical_device,
                self.device.clone(),
                &self.allocator,
                &self.descriptor_manager,
                self.format.format,
            )
            .ok();
        }
        self.color_visibility.is_some()
    }

    pub(super) fn record_command_buffers(
        &mut self,
        image_index: usize,
        opaque_objects: &[Rc<VulkanRenderObject>],
        cutout_objects: &[Rc<VulkanRenderObject>],
        transparent_objects: &[Rc<VulkanRenderObject>],
        main_draw_list: &[Rc<VulkanRenderObject>],
        compiled: &CompiledFramePlan,
        shadow_casters: &[Vec<Rc<VulkanRenderObject>>],
        dub_manager: &DrawFrame,
        viewport: Viewport,
        ui_frame: ImguiFrame,
        shadow_tile_size: Option<u32>,
        bloom: Option<Bloom>,
        water_reflection_ubo: Option<&super::water_reflection::ReflectionCameras>,
        reflection_lists: &super::water_reflection::ReflectionDrawLists<'_>,
        main_ubo: &PerFrameUniformBuffer,
        color_visibility: Option<&super::color_visibility::ColorVisibilityRequest>,
        scatter: Option<(&crate::scene::Camera, (crate::math::Vec3, f32))>,
        pal4_shadows: Option<(&[Pal4WorldShadow], &Mat44)>,
        mut timestamps: Option<&mut super::frame_timestamps::FrameTimestamps>,
        mut planar_draw_capture: Option<&mut Vec<RecordedPlanarDraw>>,
    ) -> Result<(vk::CommandBuffer, bool), Box<dyn Error>> {
        let has_shadow = compiled
            .pre_scene_ops
            .iter()
            .any(|op| matches!(op, CompiledPreSceneOp::ShadowCascade { .. }));
        let has_reflection = compiled
            .pre_scene_ops
            .iter()
            .any(|op| matches!(op, CompiledPreSceneOp::WaterReflection(_)));
        let shadow_tile_size = shadow_tile_size.filter(|_| has_shadow);
        let bloom = bloom.filter(|_| compiled.bloom);
        let custom_fullscreen_effect = compiled.custom_fullscreen_effect.clone();
        let water_reflection_ubo = water_reflection_ubo.filter(|_| has_reflection);
        let color_visibility = color_visibility.filter(|_| compiled.read_pixel.is_some());
        let scatter = scatter.filter(|_| compiled.light_scatter);

        let harbor_reflection_requested =
            water_reflection_ubo.is_some_and(|cameras| cameras.harbor);
        let harbor_refraction_requested = compiled.has_refraction_copy;
        // Keep the offscreen path when the swapchain cannot supply the refraction blit.
        let scatter_needs_offscreen = scatter.is_some()
            && !self.light_scatter_unavailable
            && self.logical.is_none()
            && harbor_refraction_requested
            && !self
                .capabilities
                .supported_usage_flags
                .contains(vk::ImageUsageFlags::TRANSFER_SRC);
        // Lazily allocate bloom resources on the first frame that requests
        // bloom; if allocation fails, log and fall back to non-bloom rendering.
        let bloom = if bloom.is_some()
            || custom_fullscreen_effect.is_some()
            || scatter_needs_offscreen
        {
            if self.bloom.is_none() {
                let composite_rp = self.imgui_render_pass();
                let external_views = self
                    .logical
                    .as_ref()
                    .map(|l| l.offscreen_color_views.as_slice());
                match BloomPass::new(
                    self.device.clone(),
                    &self.allocator,
                    &self.descriptor_manager,
                    self.format.format,
                    self.depth_format,
                    self.capabilities.current_extent,
                    composite_rp,
                    external_views,
                    &self.depth_image_views,
                ) {
                    Ok(pass) => self.bloom = Some(pass),
                    Err(error) if device_lost(error.as_ref()) => return Err(error),
                    Err(e) => {
                        log::error!(
                            "Fullscreen pass creation failed ({}); disabling fullscreen effects.",
                            e
                        );
                    }
                }
            }
            if self.bloom.is_some() { bloom } else { None }
        } else {
            None
        };
        let custom_fullscreen_effect = match custom_fullscreen_effect {
            Some(effect) if self.bloom.is_some() => {
                if !effect.capture_ui || self.prepare_fullscreen_ui()? {
                    Some(effect)
                } else {
                    None
                }
            }
            _ => None,
        };
        let capture_extent = self
            .logical
            .as_ref()
            .map_or(self.capabilities.current_extent, |logical| {
                logical.logical_extent
            });
        let custom_fullscreen_effect = if let Some(pass) = &mut self.bloom {
            let history = custom_fullscreen_effect
                .as_ref()
                .and_then(crate::rendering::CustomFullscreenEffect::history);
            let history_ready =
                pass.prepare_history(history, &self.allocator, self.format.format, capture_extent);
            custom_fullscreen_effect.filter(|effect| {
                if effect.history().is_some() {
                    history_ready
                } else {
                    pass.prepare_custom_effect(effect)
                }
            })
        } else {
            None
        };

        let command_buffer = self.command_buffers[image_index];
        let per_frame_descriptor_set = self.per_frame_descriptor_sets[image_index];
        let extent = self.scene_extent();
        if harbor_reflection_requested
            && self.harbor_reflection.is_none()
            && !self.harbor_reflection_unavailable
        {
            match HarborReflectionPass::new(
                &self.instance,
                self.physical_device,
                self.device.clone(),
                &self.allocator,
                &self.descriptor_manager,
                &self.shadow_map,
                self.format.format,
                self.depth_format,
                self.images.len(),
                extent,
            ) {
                Ok(pass) => {
                    crate::perf::count("vulkan.harbor_reflection_allocations", 1);
                    self.harbor_reflection = Some(pass);
                }
                Err(error) if device_lost(error.as_ref()) => return Err(error),
                Err(err) => {
                    log::error!("Harbor reflection target could not be created: {err}");
                    self.harbor_reflection_unavailable = true;
                }
            }
        }
        if harbor_refraction_requested
            && self.harbor_refraction.is_none()
            && !self.harbor_refraction_unavailable
        {
            match HarborRefractionPass::new(
                &self.instance,
                self.physical_device,
                self.device.clone(),
                &self.allocator,
                &self.descriptor_manager,
                &self.shadow_map,
                self.format.format,
                self.depth_format,
                self.images.len(),
                extent,
            ) {
                Ok(pass) => {
                    crate::perf::count("vulkan.harbor_refraction_allocations", 1);
                    self.harbor_refraction = Some(pass);
                }
                Err(error) if device_lost(error.as_ref()) => return Err(error),
                Err(err) => {
                    log::error!("Harbor refraction target could not be created: {err}");
                    self.harbor_refraction_unavailable = true;
                }
            }
        }
        let harbor_reflection_active =
            harbor_reflection_requested && self.harbor_reflection.is_some();
        let harbor_refraction_active =
            harbor_refraction_requested && self.harbor_refraction.is_some();
        let half_size_planar = water_reflection_ubo.is_some_and(|cameras| cameras.half_size_planar);
        let planar_index = usize::from(half_size_planar);
        if water_reflection_ubo.is_some()
            && !harbor_reflection_active
            && self.water_reflection[planar_index].is_none()
        {
            let extent = if half_size_planar {
                half_scene_extent(self.scene_extent())
            } else {
                vk::Extent2D {
                    width: WATER_REFLECTION_SIZE,
                    height: WATER_REFLECTION_SIZE,
                }
            };
            match WaterReflectionPass::new(
                &self.instance,
                self.physical_device,
                self.device.clone(),
                &self.allocator,
                self.descriptor_manager.clone(),
                &self.shadow_map,
                self.format.format,
                self.depth_format,
                self.images.len(),
                extent,
            ) {
                Ok(pass) => {
                    if half_size_planar {
                        log::info!(
                            "Vulkan half-size planar reflection target: {}x{}",
                            extent.width,
                            extent.height
                        );
                    }
                    self.water_reflection[planar_index] = Some(pass);
                }
                Err(error) if device_lost(error.as_ref()) => return Err(error),
                Err(e) => log::error!("WaterReflectionPass creation failed: {e}"),
            }
        }
        let reflection = if harbor_reflection_active {
            self.harbor_reflection.as_ref().map(|pass| &pass.reflection)
        } else {
            self.water_reflection[planar_index].as_ref()
        };
        if water_reflection_ubo.is_some()
            && let Some(pass) = reflection
        {
            self.descriptor_manager.write_water_reflection_binding(
                per_frame_descriptor_set,
                pass.color_view(image_index),
                pass.sampler(),
            );
        }
        if harbor_refraction_active && let Some(pass) = &self.harbor_refraction {
            self.descriptor_manager.write_water_refraction_binding(
                per_frame_descriptor_set,
                pass.refraction.color_view(image_index),
                pass.refraction.sampler(),
            );
        }
        if reflection.is_some()
            && let Some(cameras) = water_reflection_ubo.filter(|cameras| !cameras.harbor)
        {
            for (ubo, list, frames, label) in [
                (
                    cameras.sky.as_ref(),
                    ReflectionListKind::ReflectionSky,
                    &mut self.planar_sky_camera_frames,
                    "sky",
                ),
                (
                    cameras.sun.as_ref(),
                    ReflectionListKind::ReflectionSun,
                    &mut self.planar_sun_camera_frames,
                    "sun",
                ),
            ] {
                if ubo.is_some() && frames.is_none() && compiled.pre_scene_ops.iter().any(|op| {
                    matches!(op, CompiledPreSceneOp::WaterReflection(pass) if pass.draws.iter().any(|draw| {
                        draw.list == list && !draw.range.is_empty()
                    }))
                }) {
                    *frames = Some(
                        WaterCameraFrames::new(
                            &self.allocator,
                            self.descriptor_manager.clone(),
                            &self.shadow_map,
                            self.images.len(),
                        )
                        .map_err(|error| {
                            log::error!("Failed to create planar reflection {label} camera: {error}");
                            vk::Result::ERROR_INITIALIZATION_FAILED
                        })?,
                    );
                    log::info!("Vulkan planar reflection uses a separate {label} camera");
                }
            }
        }

        let begin_info = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        self.device.reset_command_buffer(
            command_buffer,
            vk::CommandBufferResetFlags::RELEASE_RESOURCES,
        )?;
        self.device
            .begin_command_buffer(command_buffer, &begin_info)?;
        dub_manager.reset_visibility_query(command_buffer);
        if let Some(timestamps) = timestamps.as_deref_mut() {
            timestamps.begin(command_buffer, compiled.pre_scene_ops.len());
        }

        let clear_values = [
            vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: [0f32, 0f32, 0f32, 1f32],
                },
            },
            vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 1.,
                    stencil: 0,
                },
            },
        ];

        // Execute pre-scene passes (directional shadow map and water reflection)
        // in the exact order declared by `plan.passes()`.
        for pre_op in &compiled.pre_scene_ops {
            match pre_op {
                CompiledPreSceneOp::ShadowCascade { cascade, range } => {
                    if let Some(tile_size) = shadow_tile_size {
                        let cascade = *cascade as usize;
                        if let Some(casters) = shadow_casters.get(cascade) {
                            self.record_shadow_cascade_range(
                                command_buffer,
                                per_frame_descriptor_set,
                                cascade,
                                &casters[range.clone()],
                                dub_manager,
                                tile_size,
                            )?;
                            if let Some(timestamps) = timestamps.as_deref_mut() {
                                timestamps.end_interval(command_buffer, "vulkan.gpu.shadow_ns");
                            }
                        }
                    }
                }
                CompiledPreSceneOp::WaterReflection(refl_pass) => {
                    if let Some(cameras) = water_reflection_ubo {
                        let (sky_ds, sun_ds) = if harbor_reflection_active {
                            self.harbor_reflection
                                .as_mut()
                                .map_or((None, None), |pass| {
                                    (
                                        cameras.sky.as_ref().map(|ubo| {
                                            pass.sky_camera_frames.write(image_index, ubo)
                                        }),
                                        cameras.sun.as_ref().map(|ubo| {
                                            pass.sun_camera_frames.write(image_index, ubo)
                                        }),
                                    )
                                })
                        } else if !cameras.harbor {
                            (
                                self.planar_sky_camera_frames
                                    .as_mut()
                                    .zip(cameras.sky.as_ref())
                                    .map(|(frames, ubo)| frames.write(image_index, ubo)),
                                self.planar_sun_camera_frames
                                    .as_mut()
                                    .zip(cameras.sun.as_ref())
                                    .map(|(frames, ubo)| frames.write(image_index, ubo)),
                            )
                        } else {
                            (None, None)
                        };
                        let reflection = if harbor_reflection_active {
                            self.harbor_reflection
                                .as_mut()
                                .map(|pass| &mut pass.reflection)
                        } else {
                            self.water_reflection[planar_index].as_mut()
                        };
                        if let Some(refl) = reflection {
                            let refl_ds = refl.update_ubo(image_index, &cameras.world);
                            let refl_rp = refl.render_pass();
                            let refl_fb = refl.framebuffer(image_index);
                            let refl_extent = refl.extent;
                            let harbor_clear = [
                                vk::ClearValue {
                                    color: vk::ClearColorValue {
                                        float32: [0.0, 128.0 / 255.0, 200.0 / 255.0, 1.0],
                                    },
                                },
                                clear_values[1],
                            ];
                            let refl_begin = vk::RenderPassBeginInfo::default()
                                .render_pass(refl_rp)
                                .framebuffer(refl_fb)
                                .render_area(
                                    vk::Rect2D::default()
                                        .offset(vk::Offset2D::default().x(0).y(0))
                                        .extent(refl_extent),
                                )
                                .clear_values(if harbor_reflection_active {
                                    &harbor_clear
                                } else {
                                    &clear_values
                                });
                            self.device.cmd_begin_render_pass(
                                command_buffer,
                                &refl_begin,
                                vk::SubpassContents::INLINE,
                            );
                            self.device.cmd_set_viewport(
                                command_buffer,
                                crate::math::Rect {
                                    x: 0.0,
                                    y: 0.0,
                                    width: refl_extent.width as f32,
                                    height: refl_extent.height as f32,
                                },
                            );
                            let pipelines = if harbor_reflection_active {
                                &mut self.harbor_reflection.as_mut().unwrap().scene_pipelines
                            } else {
                                &mut self.pipeline_manager
                            };

                            for draw in &refl_pass.draws {
                                let (list, source, set, binding) = match draw.list {
                                    ReflectionListKind::ReflectionSky => {
                                        ("sky", reflection_lists.sky, sky_ds.unwrap_or(refl_ds), 0)
                                    }
                                    ReflectionListKind::Reflection => {
                                        ("opaque", reflection_lists.opaque, refl_ds, 0)
                                    }
                                    ReflectionListKind::ReflectionCutout => {
                                        ("cutout", reflection_lists.cutout, refl_ds, 1)
                                    }
                                    ReflectionListKind::ReflectionOnly
                                        if harbor_reflection_active =>
                                    {
                                        ("mirror_only", reflection_lists.only, refl_ds, 2)
                                    }
                                    ReflectionListKind::ReflectionSun => {
                                        let Some(sun_ds) = sun_ds else { continue };
                                        ("sun", reflection_lists.sun, sun_ds, 2)
                                    }
                                    ReflectionListKind::ReflectionDeferredSkin => (
                                        "deferred_skin",
                                        reflection_lists.deferred_skin,
                                        refl_ds,
                                        2,
                                    ),
                                    _ => continue,
                                };
                                let slice = &source[draw.range.clone()];
                                if slice.is_empty() {
                                    continue;
                                }
                                let mut bindings: [&[Rc<VulkanRenderObject>]; 3] = [&[]; 3];
                                bindings[binding] = slice;
                                Self::bind_scene_set(
                                    &self.device,
                                    pipelines,
                                    command_buffer,
                                    set,
                                    bindings,
                                )?;
                                let mut captured = planar_draw_capture
                                    .as_deref_mut()
                                    .filter(|_| !cameras.harbor);
                                if captured.is_some()
                                    || (!cameras.harbor
                                        && draw.list == ReflectionListKind::ReflectionDeferredSkin)
                                    || (cameras.harbor
                                        && draw.list == ReflectionListKind::ReflectionOnly
                                        && !dub_manager.mirror_immediate_alpha.is_empty())
                                {
                                    Self::draw_reflection_bucket(
                                        &self.device,
                                        pipelines,
                                        command_buffer,
                                        slice.iter(),
                                        dub_manager,
                                        |object, material, split_tail, index_count| {
                                            if let Some(captured) = captured.as_deref_mut() {
                                                captured.push(RecordedPlanarDraw {
                                                    object: object.clone(),
                                                    list,
                                                    index_count,
                                                    blend: material.key().blend,
                                                    depth: material.key().depth,
                                                    split_tail,
                                                });
                                            }
                                        },
                                    )?;
                                } else {
                                    Self::draw_bucket(
                                        &self.device,
                                        pipelines,
                                        command_buffer,
                                        slice.iter(),
                                        dub_manager,
                                    )?;
                                }
                                if draw.list == ReflectionListKind::ReflectionDeferredSkin {
                                    let metric = if harbor_reflection_active {
                                        "vulkan.harbor_reflection_blended_skin"
                                    } else {
                                        "vulkan.planar_reflection_blended_skin"
                                    };
                                    crate::perf::count(metric, 1);
                                }
                            }
                            self.device.cmd_end_render_pass(command_buffer);
                            if let Some(timestamps) = timestamps.as_deref_mut() {
                                timestamps.end_interval(command_buffer, "vulkan.gpu.reflection_ns");
                            }
                        }
                    }
                }
            }
        }

        let fullscreen_composite = bloom.is_some()
            || custom_fullscreen_effect.is_some()
            || (scatter_needs_offscreen && self.bloom.is_some());
        let native_scatter = self.logical.is_none() && !fullscreen_composite;
        let scatter = scatter
            .filter(|_| !self.light_scatter_unavailable)
            .and_then(|(camera, (position, exposure))| {
                let output_extent = self.capabilities.current_extent;
                let (source_extent, depth_views) = match &self.logical {
                    Some(logical) => (
                        logical.logical_extent,
                        logical.offscreen_depth_views.as_slice(),
                    ),
                    None => (output_extent, self.depth_image_views.as_slice()),
                };
                let (Viewport::CustomViewport(rect) | Viewport::FullExtent(rect)) = viewport;
                let constants = super::light_scatter::scatter_constants(
                    camera,
                    position,
                    exposure,
                    rect,
                    source_extent,
                )?;
                if self.light_scatter.is_none() && !self.light_scatter_unavailable {
                    match super::light_scatter::LightScatterPass::new(
                        self.device.clone(),
                        &self.allocator,
                        &self.descriptor_manager,
                        self.format.format,
                        self.depth_format,
                        depth_views,
                        &self.shadow_map,
                        source_extent,
                        output_extent,
                        self.imgui_render_pass(),
                    ) {
                        Ok(pass) => self.light_scatter = Some(pass),
                        Err(err) => {
                            log::error!("LightScatterPass creation failed ({err}); disabling.");
                            self.light_scatter_unavailable = true;
                        }
                    }
                }
                self.light_scatter.as_ref()?;
                if native_scatter && self.native_scatter_passes.is_none() {
                    let create = |split| {
                        RenderPass::for_scene_split(
                            self.device.clone(),
                            self.format.format,
                            self.depth_format,
                            vk::ImageLayout::PRESENT_SRC_KHR,
                            split,
                        )
                    };
                    match create(SceneSplit::Capture).and_then(|capture| {
                        create(SceneSplit::Composite).map(|composite| (capture, composite))
                    }) {
                        Ok(passes) => self.native_scatter_passes = Some(passes),
                        Err(err) => {
                            log::error!("Could not split native color for sunlight scatter: {err}");
                            self.light_scatter_unavailable = true;
                            return None;
                        }
                    }
                }
                Some((constants, main_ubo.for_harbor_scatter(camera.near_clip())))
            });
        let native_scatter = native_scatter && scatter.is_some();
        let snapshot = if harbor_refraction_active {
            self.prepare_harbor_snapshot(
                image_index,
                main_ubo,
                viewport,
                fullscreen_composite,
                native_scatter,
            )
        } else {
            None
        };
        if harbor_refraction_active && snapshot.is_none() {
            crate::perf::count("vulkan.harbor_refraction_replay", 1);
            self.record_harbor_refraction(
                command_buffer,
                image_index,
                main_ubo,
                main_draw_list,
                compiled,
                dub_manager,
                &clear_values,
            )?;
        }
        let mut color_visibility_recorded = false;
        if let (Some(compiled_probe), Some(probe), Some(target)) = (
            compiled.read_pixel.as_ref(),
            color_visibility,
            self.color_visibility.as_mut(),
        ) {
            let (Viewport::CustomViewport(rect) | Viewport::FullExtent(rect)) = viewport;
            crate::perf::time("vulkan.render.color_visibility_record_ns", || {
                target.record(
                    command_buffer,
                    rect,
                    probe,
                    compiled_probe.ndc_center,
                    per_frame_descriptor_set,
                    main_draw_list,
                    &compiled_probe.ops,
                    dub_manager,
                    &clear_values,
                )
            })?;
            color_visibility_recorded = true;
        }

        if self.logical.is_some() {
            self.record_logical_path(
                command_buffer,
                image_index,
                per_frame_descriptor_set,
                opaque_objects,
                cutout_objects,
                transparent_objects,
                main_draw_list,
                compiled,
                dub_manager,
                viewport,
                ui_frame,
                &clear_values,
                bloom,
                custom_fullscreen_effect,
                scatter,
                reflection_lists.sun,
                snapshot,
                pal4_shadows,
            )?;
        } else if fullscreen_composite {
            let fullscreen_pass = self.bloom.as_ref().unwrap();
            let scene = SceneTarget {
                render_pass: fullscreen_pass.scene_render_pass(),
                framebuffer: fullscreen_pass.scene_framebuffer(image_index),
                color: fullscreen_pass.scene_image(image_index),
                extent: self.capabilities.current_extent,
            };
            self.record_scene_color(
                command_buffer,
                image_index,
                scene,
                viewport,
                &clear_values,
                per_frame_descriptor_set,
                [opaque_objects, cutout_objects, transparent_objects],
                main_draw_list,
                compiled,
                dub_manager,
                snapshot,
                pal4_shadows,
            )?;
            self.device.cmd_end_render_pass(command_buffer);
            self.record_scatter_source(
                command_buffer,
                image_index,
                viewport,
                scatter.as_ref(),
                opaque_objects,
                reflection_lists.sun,
                dub_manager,
                &clear_values,
            )?;

            let ui_frame =
                route_fullscreen_ui(custom_fullscreen_effect.as_ref(), ui_frame, |ui_frame| {
                    self.record_fullscreen_ui(
                        command_buffer,
                        image_index,
                        scene.color,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        scene.extent,
                        ui_frame,
                    )
                })?;
            self.bloom.as_ref().unwrap().capture_history(
                command_buffer,
                scene.color,
                custom_fullscreen_effect.as_ref(),
            );
            if let Some(bloom_cfg) = bloom {
                self.bloom.as_ref().unwrap().record_bloom_passes(
                    command_buffer,
                    image_index,
                    bloom_cfg,
                );
            }

            let framebuffer = self.framebuffers[image_index];
            let render_pass_begin_info = vk::RenderPassBeginInfo::default()
                .render_pass(self.pipeline_manager.render_pass().vk_render_pass())
                .framebuffer(framebuffer)
                .render_area(
                    vk::Rect2D::default()
                        .offset(vk::Offset2D::default().x(0).y(0))
                        .extent(self.capabilities.current_extent),
                )
                .clear_values(&clear_values);
            self.device.cmd_begin_render_pass(
                command_buffer,
                &render_pass_begin_info,
                vk::SubpassContents::INLINE,
            );
            if let Some(bloom_cfg) = bloom.filter(|_| custom_fullscreen_effect.is_none()) {
                self.bloom.as_ref().unwrap().record_composite(
                    command_buffer,
                    image_index,
                    bloom_cfg,
                );
            } else {
                self.bloom.as_ref().unwrap().record_scene_present(
                    command_buffer,
                    image_index,
                    custom_fullscreen_effect,
                );
            }
            self.composite_light_scatter(command_buffer, image_index, scatter.is_some());
            if let Some(ui_frame) = ui_frame {
                self.imgui
                    .as_ref()
                    .unwrap()
                    .borrow_mut()
                    .record_command_buffer(ui_frame, command_buffer)?;
            }
            self.device.cmd_end_render_pass(command_buffer);
        } else {
            let scene = SceneTarget {
                render_pass: if native_scatter {
                    self.native_scatter_passes
                        .as_ref()
                        .unwrap()
                        .0
                        .vk_render_pass()
                } else {
                    self.render_pass
                },
                framebuffer: self.framebuffers[image_index],
                color: self.images[image_index],
                extent: self.capabilities.current_extent,
            };
            self.record_scene_color(
                command_buffer,
                image_index,
                scene,
                viewport,
                &clear_values,
                per_frame_descriptor_set,
                [opaque_objects, cutout_objects, transparent_objects],
                main_draw_list,
                compiled,
                dub_manager,
                snapshot,
                pal4_shadows,
            )?;

            if native_scatter {
                crate::perf::count("vulkan.harbor_scatter_native_in_place", 1);
                self.device.cmd_end_render_pass(command_buffer);
                self.record_scatter_source(
                    command_buffer,
                    image_index,
                    viewport,
                    scatter.as_ref(),
                    opaque_objects,
                    reflection_lists.sun,
                    dub_manager,
                    &clear_values,
                )?;
                self.native_scatter_passes
                    .as_ref()
                    .unwrap()
                    .1
                    .begin_scene_composite(
                        command_buffer,
                        self.framebuffers[image_index],
                        self.capabilities.current_extent,
                    );
                self.composite_light_scatter(command_buffer, image_index, true);
            }
            self.imgui
                .as_ref()
                .unwrap()
                .borrow_mut()
                .record_command_buffer(ui_frame, command_buffer)?;

            self.device.cmd_end_render_pass(command_buffer);
        }

        if let Some(timestamps) = timestamps {
            timestamps.end_interval(command_buffer, "vulkan.gpu.scene_and_composite_ns");
        }
        self.device.end_command_buffer(command_buffer)?;

        Ok((command_buffer, color_visibility_recorded))
    }

    fn record_scatter_source(
        &mut self,
        command: vk::CommandBuffer,
        image: usize,
        viewport: Viewport,
        scatter: Option<&([f32; 8], PerFrameUniformBuffer)>,
        opaque: &[Rc<VulkanRenderObject>],
        sun: &[Rc<VulkanRenderObject>],
        draws: &DrawFrame,
        clear: &[vk::ClearValue],
    ) -> ash::prelude::VkResult<()> {
        if let Some((constants, camera)) = scatter
            && let Some(pass) = &mut self.light_scatter
        {
            let (Viewport::CustomViewport(rect) | Viewport::FullExtent(rect)) = viewport;
            pass.record(
                command, image, rect, constants, camera, opaque, sun, draws, clear,
            )?;
        }
        Ok(())
    }

    fn composite_light_scatter(&self, command: vk::CommandBuffer, image: usize, active: bool) {
        if active && let Some(pass) = &self.light_scatter {
            pass.composite(command, image);
        }
    }

    fn prepare_fullscreen_ui(&mut self) -> Result<bool, Box<dyn Error>> {
        if self.fullscreen_ui.is_some() {
            return Ok(true);
        }
        let (colors, depth) = match &self.logical {
            Some(logical) => (logical.offscreen_color_views.as_slice(), None),
            None => (
                self.bloom.as_ref().unwrap().scene_views(),
                Some((self.depth_format, self.depth_image_views.as_slice())),
            ),
        };
        match FullscreenUi::new(
            self.device.clone(),
            self.format.format,
            depth,
            colors,
            self.scene_extent(),
        ) {
            Ok(target) => {
                self.fullscreen_ui = Some(target);
                Ok(true)
            }
            Err(error @ vk::Result::ERROR_DEVICE_LOST) => Err(error.into()),
            Err(err) => {
                log::error!(
                    "Fullscreen UI capture creation failed ({err}); disabling this effect."
                );
                Ok(false)
            }
        }
    }

    fn record_fullscreen_ui(
        &self,
        command: vk::CommandBuffer,
        image: usize,
        color: vk::Image,
        previous_layout: vk::ImageLayout,
        extent: vk::Extent2D,
        frame: ImguiFrame,
    ) -> Result<(), Box<dyn Error>> {
        self.fullscreen_ui.as_ref().unwrap().record(
            command,
            image,
            color,
            previous_layout,
            extent,
            || {
                self.imgui.as_ref().unwrap().borrow_mut().record_for_extent(
                    frame,
                    command,
                    Some(extent),
                )
            },
        )
    }
}

fn device_lost(error: &(dyn Error + 'static)) -> bool {
    error.downcast_ref::<vk::Result>() == Some(&vk::Result::ERROR_DEVICE_LOST)
}

impl FullscreenUi {
    fn record(
        &self,
        command: vk::CommandBuffer,
        image: usize,
        color: vk::Image,
        previous_layout: vk::ImageLayout,
        extent: vk::Extent2D,
        draw: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        let color_barrier = vk::ImageMemoryBarrier::default()
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(color)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        let depth_barrier = vk::MemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE)
            .dst_access_mask(
                vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                    | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
            );
        let depth_stages = vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
            | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
        let (depth_stages, depth_barriers) = if self.has_depth {
            (depth_stages, std::slice::from_ref(&depth_barrier))
        } else {
            (vk::PipelineStageFlags::empty(), &[][..])
        };
        self.device.cmd_pipeline_barrier(
            command,
            vk::PipelineStageFlags::ALL_GRAPHICS | vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | depth_stages,
            vk::DependencyFlags::BY_REGION,
            depth_barriers,
            &[],
            &[color_barrier
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_READ
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                )
                .old_layout(previous_layout)
                .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)],
        );
        self.device.cmd_begin_render_pass(
            command,
            &vk::RenderPassBeginInfo::default()
                .render_pass(self.pass.vk_render_pass())
                .framebuffer(self.framebuffers[image])
                .render_area(vk::Rect2D::default().extent(extent)),
            vk::SubpassContents::INLINE,
        );
        let result = draw();
        self.device.cmd_end_render_pass(command);
        result?;
        self.device.cmd_pipeline_barrier(
            command,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | depth_stages,
            vk::PipelineStageFlags::FRAGMENT_SHADER | depth_stages,
            vk::DependencyFlags::empty(),
            depth_barriers,
            &[],
            &[color_barrier
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ)
                .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)],
        );
        Ok(())
    }
}

impl SwapChain {
    fn prepare_harbor_snapshot(
        &mut self,
        image: usize,
        ubo: &PerFrameUniformBuffer,
        viewport: Viewport,
        fullscreen_composite: bool,
        native_scatter: bool,
    ) -> Option<(usize, vk::DescriptorSet)> {
        let (extent, layout) = if let Some(logical) = &self.logical {
            (
                logical.logical_extent,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            )
        } else if fullscreen_composite {
            (
                self.capabilities.current_extent,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            )
        } else if self
            .capabilities
            .supported_usage_flags
            .contains(vk::ImageUsageFlags::TRANSFER_SRC)
        {
            (
                self.capabilities.current_extent,
                if native_scatter {
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL
                } else {
                    vk::ImageLayout::PRESENT_SRC_KHR
                },
            )
        } else {
            return None;
        };
        let (Viewport::CustomViewport(rect) | Viewport::FullExtent(rect)) = viewport;
        if self.harbor_snapshot_unavailable
            || [rect.x, rect.y, rect.width, rect.height]
                .into_iter()
                .any(|v| !v.is_finite() || v.fract() != 0.0 || v < 0.0)
            || rect.width == 0.0
            || rect.height == 0.0
            || rect.x + rect.width > extent.width as f32
            || rect.y + rect.height > extent.height as f32
        {
            return None;
        }
        let harbor = self.harbor_refraction.as_mut()?;
        let index = if let Some(index) = harbor
            .snapshots
            .iter()
            .position(|p| p.final_layout == layout)
        {
            index
        } else {
            let properties = unsafe {
                self.instance
                    .vk_instance()
                    .get_physical_device_format_properties(self.physical_device, self.format.format)
            };
            if !properties.optimal_tiling_features.contains(
                vk::FormatFeatureFlags::BLIT_SRC
                    | vk::FormatFeatureFlags::BLIT_DST
                    | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
            ) {
                self.harbor_snapshot_unavailable = true;
                log::warn!("Harbor refraction: active color format does not support a linear blit");
                return None;
            }
            match HarborRefractionSnapshot::new(
                self.device.clone(),
                &self.descriptor_manager,
                self.format.format,
                self.depth_format,
                extent,
                layout,
            ) {
                Ok(snapshot) => harbor.snapshots.push(snapshot),
                Err(error) => {
                    self.harbor_snapshot_unavailable = true;
                    log::error!("Harbor refraction: cannot split the scene pass: {error}");
                    return None;
                }
            }
            harbor.snapshots.len() - 1
        };
        Some((index, harbor.refraction.update_ubo(image, ubo)))
    }

    #[allow(clippy::too_many_arguments)]
    fn record_scene_color(
        &mut self,
        command: vk::CommandBuffer,
        image: usize,
        target: SceneTarget,
        viewport: Viewport,
        clear_values: &[vk::ClearValue],
        frame_set: vk::DescriptorSet,
        _buckets: [&[Rc<VulkanRenderObject>]; 3],
        main_draw_list: &[Rc<VulkanRenderObject>],
        compiled: &CompiledFramePlan,
        draws: &DrawFrame,
        snapshot: Option<(usize, vk::DescriptorSet)>,
        pal4_shadows: Option<(&[Pal4WorldShadow], &Mat44)>,
    ) -> ash::prelude::VkResult<()> {
        let (Viewport::CustomViewport(rect) | Viewport::FullExtent(rect)) = viewport;
        let device = self.device.as_ref();
        let shadow_pass = snapshot.map_or(target.render_pass, |(index, _)| {
            self.harbor_refraction.as_ref().unwrap().snapshots[index]
                .scene
                .render_pass()
                .vk_render_pass()
        });
        self.pal4_world_shadows.prepare(
            image,
            shadow_pass,
            pal4_shadows.map_or(&[], |(shadows, _)| shadows),
            &self.device,
            self.instance.vk_instance(),
            self.physical_device,
            &self.allocator,
            &self.command_runner,
            &self.descriptor_manager,
        );
        self.pal4_world_shadows.record_masks(image, command);
        let projected = self.pal4_world_shadows.projected_bindings(image);
        let projected = (!projected.is_empty()).then_some(&projected);
        let record_receivers = || {
            if let Some((_, world_to_clip)) = pal4_shadows {
                device.cmd_set_viewport(command, rect);
                self.pal4_world_shadows.record_receivers(
                    image,
                    command,
                    world_to_clip,
                    vk::Rect2D::default().extent(target.extent),
                )
            } else {
                false
            }
        };
        let begin_scene = |pass, clear_values: &[vk::ClearValue]| {
            let begin = vk::RenderPassBeginInfo::default()
                .render_pass(pass)
                .framebuffer(target.framebuffer)
                .render_area(vk::Rect2D::default().extent(target.extent))
                .clear_values(clear_values);
            device.cmd_begin_render_pass(command, &begin, vk::SubpassContents::INLINE);
            device.cmd_set_viewport(command, rect);
        };
        let mut addressing = StageZeroAddressState::default();
        let Some((index, mask_set)) = snapshot else {
            begin_scene(target.render_pass, clear_values);
            let pipelines = match &mut self.logical {
                Some(logical) => &mut logical.scene_pipelines,
                None if target.color != self.images[image] => self
                    .bloom
                    .as_mut()
                    .and_then(|bloom| bloom.scene_pipelines.as_mut())
                    .expect("native fullscreen scene pipeline"),
                None => &mut self.pipeline_manager,
            };
            Self::bind_scene_set(
                device,
                pipelines,
                command,
                frame_set,
                [main_draw_list, &[], &[]],
            )?;
            Self::record_main_ops(
                device,
                pipelines,
                command,
                frame_set,
                compiled
                    .main_before_refraction
                    .iter()
                    .chain(&compiled.main_after_refraction),
                main_draw_list,
                draws,
                rect,
                clear_values,
                pal4_shadows.map(|_| {
                    (
                        compiled.pal4_shadow_before.unwrap_or(usize::MAX),
                        &record_receivers as &dyn Fn() -> bool,
                    )
                }),
                &mut addressing,
                projected,
            )?;
            draws.record_quads(device, command, pipelines)?;
            return Ok(());
        };
        crate::perf::count("vulkan.harbor_refraction_snapshot", 1);
        let harbor = self.harbor_refraction.as_mut().unwrap();
        let capture = &mut harbor.snapshots[index];
        begin_scene(capture.scene.render_pass().vk_render_pass(), clear_values);
        Self::bind_scene_set(
            device,
            &mut capture.scene,
            command,
            frame_set,
            [main_draw_list, &[], &[]],
        )?;
        Self::record_main_ops(
            device,
            &mut capture.scene,
            command,
            frame_set,
            &compiled.main_before_refraction,
            main_draw_list,
            draws,
            rect,
            clear_values,
            None,
            &mut addressing,
            projected,
        )?;
        if record_receivers() {
            addressing.clamp();
        }
        let after_draws = compiled.collect_after_refraction_draws(main_draw_list);
        Self::bind_scene_set(
            device,
            &mut capture.mask,
            command,
            mask_set,
            [main_draw_list, &[], &[]],
        )?;
        Self::draw_base_bucket(
            device,
            &mut capture.mask,
            command,
            after_draws.into_iter().filter(|obj| {
                if writes_planar_refraction_mask(obj) {
                    crate::perf::count("vulkan.planar_refraction_mask_draws", 1);
                    true
                } else {
                    writes_water_refraction_mask(obj)
                }
            }),
            draws,
        )?;
        device.cmd_end_render_pass(command);

        harbor
            .refraction
            .downsample_scene_color(command, image, target.color, rect);

        let capture = &mut harbor.snapshots[index];
        begin_scene(capture.resume.vk_render_pass(), &[]);
        Self::bind_scene_set(
            device,
            &mut capture.scene,
            command,
            frame_set,
            [main_draw_list, &[], &[]],
        )?;
        Self::record_main_ops(
            device,
            &mut capture.scene,
            command,
            frame_set,
            &compiled.main_after_refraction,
            main_draw_list,
            draws,
            rect,
            clear_values,
            None,
            &mut addressing,
            projected,
        )?;
        draws.record_quads(device, command, &mut capture.scene)?;
        Ok(())
    }

    /// Shared authoritative executor for compiled main-scene operations
    /// (`ClearAttachments` + `DrawRange`). Preserves independent pass
    /// `LoadOp::Clear` / `DepthPolicy::Clear` semantics via
    /// `vkCmdClearAttachments` across swapchain, offscreen targets, and
    /// [`super::headless::HeadlessSceneRenderer`].
    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_compiled_main_ops(
        device: &Device,
        pipelines: &mut PipelineManager,
        command: vk::CommandBuffer,
        frame_set: vk::DescriptorSet,
        ops: &[CompiledMainOp],
        main_draw_list: &[Rc<VulkanRenderObject>],
        draws: &DrawFrame,
        viewport: crate::math::Rect,
        clear_values: &[vk::ClearValue],
    ) -> ash::prelude::VkResult<()> {
        Self::record_main_ops(
            device,
            pipelines,
            command,
            frame_set,
            ops,
            main_draw_list,
            draws,
            viewport,
            clear_values,
            None,
            &mut StageZeroAddressState::default(),
            None,
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_main_ops<'a>(
        device: &Device,
        pipelines: &mut PipelineManager,
        command: vk::CommandBuffer,
        frame_set: vk::DescriptorSet,
        ops: impl IntoIterator<Item = &'a CompiledMainOp>,
        main_draw_list: &[Rc<VulkanRenderObject>],
        draws: &DrawFrame,
        viewport: crate::math::Rect,
        clear_values: &[vk::ClearValue],
        mut receiver: Option<(usize, &dyn Fn() -> bool)>,
        addressing: &mut StageZeroAddressState,
        projected: Option<&ProjectedBindings<'_>>,
    ) -> ash::prelude::VkResult<()> {
        let clear_rect = vk::ClearRect {
            rect: vk::Rect2D {
                offset: vk::Offset2D {
                    x: viewport.x.max(0.0) as i32,
                    y: viewport.y.max(0.0) as i32,
                },
                extent: vk::Extent2D {
                    width: viewport.width.max(0.0) as u32,
                    height: viewport.height.max(0.0) as u32,
                },
            },
            base_array_layer: 0,
            layer_count: 1,
        };
        for op in ops {
            match op {
                CompiledMainOp::ClearAttachments {
                    clear_color,
                    clear_depth,
                } => {
                    let mut attachments = [vk::ClearAttachment::default(); 2];
                    let mut count = 0;
                    if *clear_color && !clear_values.is_empty() {
                        attachments[count] = vk::ClearAttachment {
                            aspect_mask: vk::ImageAspectFlags::COLOR,
                            color_attachment: 0,
                            clear_value: clear_values[0],
                        };
                        count += 1;
                    }
                    if *clear_depth && clear_values.len() > 1 {
                        attachments[count] = vk::ClearAttachment {
                            aspect_mask: vk::ImageAspectFlags::DEPTH,
                            color_attachment: 0,
                            clear_value: clear_values[1],
                        };
                        count += 1;
                    }
                    if count > 0
                        && clear_rect.rect.extent.width > 0
                        && clear_rect.rect.extent.height > 0
                    {
                        unsafe {
                            device.vk_device().cmd_clear_attachments(
                                command,
                                &attachments[..count],
                                &[clear_rect],
                            );
                        }
                        // MoltenVK's internal clear pass can disturb dynamic viewport and
                        // set-0 bindings; restore both before subsequent DrawRange ops.
                        device.cmd_set_viewport(command, viewport);
                        Self::bind_scene_set(
                            device,
                            pipelines,
                            command,
                            frame_set,
                            [main_draw_list, &[], &[]],
                        )?;
                    }
                }
                CompiledMainOp::DrawRange(range) => {
                    let mut start = range.start;
                    if let Some((before, record)) = receiver
                        && !range.is_empty()
                        && before < range.end
                    {
                        start = before.max(range.start);
                        Self::draw_main_bucket(
                            device,
                            pipelines,
                            command,
                            main_draw_list[range.start..start].iter(),
                            draws,
                            addressing,
                            projected,
                        )?;
                        if record() {
                            addressing.clamp();
                        }
                        receiver = None;
                        // The receiver binds set 0 with its own pipeline layout.
                        Self::bind_scene_set(
                            device,
                            pipelines,
                            command,
                            frame_set,
                            [main_draw_list, &[], &[]],
                        )?;
                    }
                    Self::draw_main_bucket(
                        device,
                        pipelines,
                        command,
                        main_draw_list[start..range.end].iter(),
                        draws,
                        addressing,
                        projected,
                    )?;
                }
            }
        }
        if let Some((_, record)) = receiver
            && record()
        {
            addressing.clamp();
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record_harbor_refraction(
        &mut self,
        command: vk::CommandBuffer,
        image: usize,
        ubo: &PerFrameUniformBuffer,
        main_draw_list: &[Rc<VulkanRenderObject>],
        compiled: &CompiledFramePlan,
        draws: &DrawFrame,
        clear_values: &[vk::ClearValue],
    ) -> ash::prelude::VkResult<()> {
        let pass = self.harbor_refraction.as_mut().unwrap();
        let target = &mut pass.refraction;
        let per_frame = target.update_ubo(image, ubo);
        let extent = target.extent;
        let rect = crate::math::Rect::new(0.0, 0.0, extent.width as f32, extent.height as f32);
        let begin = vk::RenderPassBeginInfo::default()
            .render_pass(target.render_pass())
            .framebuffer(target.framebuffer(image))
            .render_area(vk::Rect2D::default().extent(extent))
            .clear_values(clear_values);
        self.device
            .cmd_begin_render_pass(command, &begin, vk::SubpassContents::INLINE);
        self.device.cmd_set_viewport(command, rect);
        Self::bind_scene_set(
            &self.device,
            &mut pass.scene_pipelines,
            command,
            per_frame,
            [main_draw_list, &[], &[]],
        )?;
        Self::record_compiled_main_ops(
            &self.device,
            &mut pass.scene_pipelines,
            command,
            per_frame,
            &compiled.main_before_refraction,
            main_draw_list,
            draws,
            rect,
            clear_values,
        )?;
        let after_draws = compiled.collect_after_refraction_draws(main_draw_list);
        Self::draw_base_bucket(
            &self.device,
            &mut pass.mask_pipelines,
            command,
            after_draws
                .into_iter()
                .filter(|obj| writes_water_refraction_mask(obj)),
            draws,
        )?;
        self.device.cmd_end_render_pass(command);
        Ok(())
    }

    /// Record a command buffer that renders `opaque`/`cutout`/`transparent`
    /// objects into an externally-owned framebuffer (typically a
    /// `VulkanRenderTarget`). No imgui pass; the caller decides the
    /// Logical-mode recording: scene → offscreen (LINEAR-upscale-)
    /// blit → swapchain → imgui on top. Caller has already begun the
    /// command buffer; this method must NOT end it (the outer
    /// `record_command_buffers` calls `end_command_buffer`).
    #[allow(clippy::too_many_arguments)]
    fn record_logical_path(
        &mut self,
        command_buffer: vk::CommandBuffer,
        image_index: usize,
        per_frame_descriptor_set: vk::DescriptorSet,
        opaque_objects: &[Rc<VulkanRenderObject>],
        cutout_objects: &[Rc<VulkanRenderObject>],
        transparent_objects: &[Rc<VulkanRenderObject>],
        main_draw_list: &[Rc<VulkanRenderObject>],
        compiled: &CompiledFramePlan,
        dub_manager: &DrawFrame,
        viewport: Viewport,
        ui_frame: ImguiFrame,
        clear_values: &[vk::ClearValue],
        bloom: Option<Bloom>,
        custom_fullscreen_effect: Option<crate::rendering::CustomFullscreenEffect>,
        scatter: Option<([f32; 8], PerFrameUniformBuffer)>,
        scatter_sun: &[Rc<VulkanRenderObject>],
        snapshot: Option<(usize, vk::DescriptorSet)>,
        pal4_shadows: Option<(&[Pal4WorldShadow], &Mat44)>,
    ) -> Result<(), Box<dyn Error>> {
        // SAFETY: caller only enters this branch when `self.logical`
        // is `Some` (checked in `record_command_buffers`).
        let logical = self.logical.as_ref().unwrap();
        let logical_extent = logical.logical_extent;
        let offscreen_fb = logical.offscreen_framebuffers[image_index];
        let offscreen_rp = logical.scene_pipelines.render_pass().vk_render_pass();
        let offscreen_color = logical.offscreen_color_image_handles[image_index];
        let imgui_fb = logical.imgui_framebuffers[image_index];
        let imgui_rp = logical.imgui_render_pass.vk_render_pass();
        let swapchain_image = self.images[image_index];
        let swapchain_extent = self.capabilities.current_extent;

        // ----- 1. Offscreen scene pass -----
        self.record_scene_color(
            command_buffer,
            image_index,
            SceneTarget {
                render_pass: offscreen_rp,
                framebuffer: offscreen_fb,
                color: offscreen_color,
                extent: logical_extent,
            },
            viewport,
            clear_values,
            per_frame_descriptor_set,
            [opaque_objects, cutout_objects, transparent_objects],
            main_draw_list,
            compiled,
            dub_manager,
            snapshot,
            pal4_shadows,
        )?;

        self.device.cmd_end_render_pass(command_buffer);
        self.record_scatter_source(
            command_buffer,
            image_index,
            viewport,
            scatter.as_ref(),
            opaque_objects,
            scatter_sun,
            dub_manager,
            clear_values,
        )?;
        // Offscreen color is now in TRANSFER_SRC_OPTIMAL (RP final layout).

        let color_subresource = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .base_mip_level(0)
            .level_count(1)
            .base_array_layer(0)
            .layer_count(1);

        if bloom.is_some() || custom_fullscreen_effect.is_some() {
            let ui_frame =
                route_fullscreen_ui(custom_fullscreen_effect.as_ref(), ui_frame, |ui_frame| {
                    self.record_fullscreen_ui(
                        command_buffer,
                        image_index,
                        offscreen_color,
                        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                        logical_extent,
                        ui_frame,
                    )
                })?;
            if ui_frame.is_some() {
                // Transition offscreen color TRANSFER_SRC → SHADER_READ_ONLY so
                // bloom bright-pass and composite can sample it.
                let scene_to_read = vk::ImageMemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                    .dst_access_mask(vk::AccessFlags::SHADER_READ)
                    .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                    .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(offscreen_color)
                    .subresource_range(color_subresource);
                self.device.cmd_pipeline_barrier(
                    command_buffer,
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[scene_to_read],
                );
            }
            self.bloom.as_ref().unwrap().capture_history(
                command_buffer,
                offscreen_color,
                custom_fullscreen_effect.as_ref(),
            );

            if let Some(bloom_cfg) = bloom {
                self.bloom.as_ref().unwrap().record_bloom_passes(
                    command_buffer,
                    image_index,
                    bloom_cfg,
                );
            }

            // Transition swapchain UNDEFINED → COLOR_ATTACHMENT_OPTIMAL; the
            // opaque fullscreen composite overwrites every pixel before ImGui.
            let to_color = vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::empty())
                .dst_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_READ
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                )
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(swapchain_image)
                .subresource_range(color_subresource);
            self.device.cmd_pipeline_barrier(
                command_buffer,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to_color],
            );

            let imgui_begin = vk::RenderPassBeginInfo::default()
                .render_pass(imgui_rp)
                .framebuffer(imgui_fb)
                .render_area(
                    vk::Rect2D::default()
                        .offset(vk::Offset2D::default().x(0).y(0))
                        .extent(swapchain_extent),
                );
            self.device.cmd_begin_render_pass(
                command_buffer,
                &imgui_begin,
                vk::SubpassContents::INLINE,
            );
            if let Some(effect) = custom_fullscreen_effect {
                if effect.history().is_some() {
                    // This render pass loads its attachment. An empty history has
                    // no draw, so it still needs the output clear.
                    unsafe {
                        self.device.vk_device().cmd_clear_attachments(
                            command_buffer,
                            &[vk::ClearAttachment::default()
                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                .color_attachment(0)
                                .clear_value(clear_values[0])],
                            &[vk::ClearRect::default()
                                .rect(vk::Rect2D::default().extent(swapchain_extent))
                                .layer_count(1)],
                        );
                    }
                }
                self.bloom.as_ref().unwrap().record_scene_present(
                    command_buffer,
                    image_index,
                    Some(effect),
                );
            } else if let Some(bloom_cfg) = bloom {
                self.bloom.as_ref().unwrap().record_composite(
                    command_buffer,
                    image_index,
                    bloom_cfg,
                );
            }
            self.composite_light_scatter(command_buffer, image_index, scatter.is_some());
            if let Some(ui_frame) = ui_frame {
                self.imgui
                    .as_ref()
                    .unwrap()
                    .borrow_mut()
                    .record_command_buffer(ui_frame, command_buffer)?;
            }
            self.device.cmd_end_render_pass(command_buffer);

            return Ok(());
        }

        // ----- 2. Transition swapchain image UNDEFINED → TRANSFER_DST_OPTIMAL -----

        let to_transfer_dst = vk::ImageMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::empty())
            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(swapchain_image)
            .subresource_range(color_subresource);

        self.device.cmd_pipeline_barrier(
            command_buffer,
            vk::PipelineStageFlags::TOP_OF_PIPE,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[to_transfer_dst],
        );

        // ----- 3. Blit offscreen → swapchain (LINEAR upscale) -----
        let src_offsets = [
            vk::Offset3D { x: 0, y: 0, z: 0 },
            vk::Offset3D {
                x: logical_extent.width as i32,
                y: logical_extent.height as i32,
                z: 1,
            },
        ];
        let dst_offsets = [
            vk::Offset3D { x: 0, y: 0, z: 0 },
            vk::Offset3D {
                x: swapchain_extent.width as i32,
                y: swapchain_extent.height as i32,
                z: 1,
            },
        ];
        let blit_subresource = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .mip_level(0)
            .base_array_layer(0)
            .layer_count(1);
        let blit = vk::ImageBlit::default()
            .src_subresource(blit_subresource)
            .dst_subresource(blit_subresource)
            .src_offsets(src_offsets)
            .dst_offsets(dst_offsets);

        unsafe {
            self.device.vk_device().cmd_blit_image(
                command_buffer,
                offscreen_color,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                swapchain_image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[blit],
                vk::Filter::LINEAR,
            );
        }

        // ----- 4. Transition swapchain image TRANSFER_DST → COLOR_ATTACHMENT_OPTIMAL -----
        let to_color = vk::ImageMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(
                vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            )
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(swapchain_image)
            .subresource_range(color_subresource);
        self.device.cmd_pipeline_barrier(
            command_buffer,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[to_color],
        );

        // ----- 5. Imgui-only pass on swapchain image -----
        let imgui_begin = vk::RenderPassBeginInfo::default()
            .render_pass(imgui_rp)
            .framebuffer(imgui_fb)
            .render_area(
                vk::Rect2D::default()
                    .offset(vk::Offset2D::default().x(0).y(0))
                    .extent(swapchain_extent),
            );
        // No clear values: LOAD op preserves the blit result.
        self.device.cmd_begin_render_pass(
            command_buffer,
            &imgui_begin,
            vk::SubpassContents::INLINE,
        );
        self.composite_light_scatter(command_buffer, image_index, scatter.is_some());
        self.imgui
            .as_ref()
            .unwrap()
            .borrow_mut()
            .record_command_buffer(ui_frame, command_buffer)?;
        self.device.cmd_end_render_pass(command_buffer);

        Ok(())
    }

    /// Record a command buffer that renders `opaque`/`cutout`/`transparent`
    /// objects into an externally-owned framebuffer (typically a
    /// `VulkanRenderTarget`). No imgui pass; the caller decides the
    /// render pass + framebuffer + descriptor set + extent. The pipeline
    /// manager is reused so any new materials get a pipeline created
    /// against the swapchain's render pass (which is render-pass
    /// compatible with the offscreen one).
    #[allow(clippy::too_many_arguments)]
    pub fn record_to_external_framebuffer(
        &mut self,
        command_buffer: vk::CommandBuffer,
        pipelines: &mut PipelineManager,
        framebuffer: vk::Framebuffer,
        extent: vk::Extent2D,
        per_frame_descriptor_set: vk::DescriptorSet,
        clear_color: [f32; 4],
        draw_list: &[Rc<VulkanRenderObject>],
        compiled: &CompiledFramePlan,
        dub_manager: &DrawFrame,
    ) -> Result<(), vk::Result> {
        let begin_info = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        self.device.reset_command_buffer(
            command_buffer,
            vk::CommandBufferResetFlags::RELEASE_RESOURCES,
        )?;
        self.device
            .begin_command_buffer(command_buffer, &begin_info)?;

        let clear_values = [
            vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: clear_color,
                },
            },
            vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 1.,
                    stencil: 0,
                },
            },
        ];
        let render_pass_begin_info = vk::RenderPassBeginInfo::default()
            .render_pass(pipelines.render_pass().vk_render_pass())
            .framebuffer(framebuffer)
            .render_area(
                vk::Rect2D::default()
                    .offset(vk::Offset2D::default().x(0).y(0))
                    .extent(extent),
            )
            .clear_values(&clear_values);

        self.device.cmd_begin_render_pass(
            command_buffer,
            &render_pass_begin_info,
            vk::SubpassContents::INLINE,
        );

        // Offscreen viewport spans the full target. Same convention as
        // the swapchain path: positive height, origin at (0,0). Vulkan's
        // Y-down NDC is already accommodated upstream in the projection
        // matrix.
        let rect = crate::math::Rect::new(0., 0., extent.width as f32, extent.height as f32);
        self.device.cmd_set_viewport(command_buffer, rect);

        Self::bind_scene_set(
            &self.device,
            pipelines,
            command_buffer,
            per_frame_descriptor_set,
            [draw_list, &[], &[]],
        )?;
        Self::record_compiled_main_ops(
            &self.device,
            pipelines,
            command_buffer,
            per_frame_descriptor_set,
            &compiled.main_before_refraction,
            draw_list,
            dub_manager,
            rect,
            &clear_values,
        )?;

        self.device.cmd_end_render_pass(command_buffer);
        self.device.end_command_buffer(command_buffer)?;

        Ok(())
    }
}

impl Drop for SwapChain {
    fn drop(&mut self) {
        drop(self.fullscreen_ui.take());
        drop(self.light_scatter.take());
        drop(self.bloom.take());
        drop(self.logical.take());

        for buffer in &self.framebuffers {
            self.device.destroy_framebuffer(*buffer);
        }

        if !self.per_frame_descriptor_sets.is_empty() {
            self.descriptor_manager
                .free_per_frame_descriptor_sets(&self.per_frame_descriptor_sets);
        }

        if !self.command_buffers.is_empty() {
            self.device
                .free_command_buffers(self.command_pool, &self.command_buffers);
        }
    }
}

#[cfg(test)]
mod fullscreen_ui_tests {
    use super::*;

    fn effect(capture_ui: bool) -> crate::rendering::CustomFullscreenEffect {
        crate::rendering::CustomFullscreenEffect {
            id: "test.fullscreen_ui",
            source: crate::rendering::FullscreenSource::StaticShader(&[]),
            push_constants: [0; 4],
            push_constant_bytes: 0,
            capture_ui,
        }
    }

    #[test]
    fn fullscreen_ui_routes_each_frame_once() {
        for (effect, captured) in [
            (None, false),
            (Some(effect(false)), false),
            (Some(effect(true)), true),
        ] {
            let mut capture = None;
            let output = route_fullscreen_ui(effect.as_ref(), String::from("UI"), |frame| {
                capture = Some(frame);
                Ok(())
            })
            .unwrap();
            assert_eq!(capture.as_deref(), captured.then_some("UI"));
            assert_eq!(output.as_deref(), (!captured).then_some("UI"));
        }
    }

    #[test]
    #[ignore = "requires a working Vulkan loader and ICD"]
    fn fullscreen_ui_gpu_preserves_scene_and_captures_overlay_in_both_scale_modes() {
        let entry = Rc::new(unsafe { ash::Entry::load().unwrap() });
        let instance = Rc::new(Instance::new(entry));
        let physical = creation_helpers::get_physical_device(instance.vk_instance()).unwrap();
        let family = unsafe {
            instance
                .vk_instance()
                .get_physical_device_queue_family_properties(physical)
        }
        .iter()
        .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
        .unwrap() as u32;
        let device = Rc::new(Device::new(instance.clone(), physical, family));
        let allocator = DeviceAllocator::new(device.clone()).unwrap();
        let pool = device
            .create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family))
            .unwrap();
        let runner = Rc::new(AdhocCommandRunner::new(
            device.clone(),
            pool,
            device.get_device_queue(family, 0),
        ));
        let descriptors = Rc::new(
            DescriptorManager::new(device.clone(), &instance, physical, &allocator, &runner)
                .unwrap(),
        );
        let extent = vk::Extent2D {
            width: 2,
            height: 1,
        };
        let format = vk::Format::R8G8B8A8_UNORM;
        let color = Image::new_color_attachment_image_with(
            &allocator,
            2,
            1,
            format,
            vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::SAMPLED,
        )
        .unwrap();
        let depth =
            Image::new_depth_image(instance.vk_instance(), physical, &allocator, 2, 1).unwrap();
        let color_view =
            ImageView::new_color_image_view(device.clone(), color.vk_image(), format, 1).unwrap();
        let depth_view =
            ImageView::new_depth_image_view(device.clone(), depth.vk_image(), depth.vk_format())
                .unwrap();
        let views = [color_view.vk_image_view(), depth_view.vk_image_view()];
        let mut readback = Buffer::new_staging_dst(&allocator, 8).unwrap();
        let imgui = crate::imgui::ImguiContext::new_headless();
        {
            let mut context = imgui.context_mut();
            context.set_ini_filename(None);
            context.fonts().clear();
        }
        for logical in [false, true] {
            let output_pass = if logical {
                RenderPass::new_imgui_only(device.clone(), format)
            } else {
                RenderPass::try_new(device.clone(), format, depth.vk_format())
            }
            .unwrap();
            let mut renderer = ImguiRenderer::new(
                allocator.clone(),
                runner.clone(),
                output_pass.vk_render_pass(),
                descriptors.clone(),
                &imgui,
            )
            .unwrap();
            let scale = if logical { 2. } else { 1. };
            imgui.context_mut().io_mut().display_size = [2. * scale, scale];
            imgui.context_mut().io_mut().display_framebuffer_scale = [1. / scale; 2];
            let (pass, scene_layout) = if logical {
                (
                    RenderPass::new_offscreen_blit_src(device.clone(), format, depth.vk_format())
                        .unwrap(),
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                )
            } else {
                (
                    RenderPass::new_offscreen_scene(device.clone(), format, depth.vk_format())
                        .unwrap(),
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                )
            };
            let scene_fb = device
                .create_framebuffer(
                    &vk::FramebufferCreateInfo::default()
                        .render_pass(pass.vk_render_pass())
                        .attachments(&views)
                        .width(2)
                        .height(1)
                        .layers(1),
                )
                .unwrap();
            let target = FullscreenUi::new(
                device.clone(),
                format,
                (!logical).then_some((depth.vk_format(), std::slice::from_ref(&depth_view))),
                std::slice::from_ref(&color_view),
                extent,
            )
            .unwrap();
            for capture_ui in [false, true] {
                if capture_ui {
                    renderer.rebuild_font_atlas(&imgui);
                }
                let frame = imgui.draw_ui(1. / 60., |ui| {
                    ui.get_background_draw_list()
                        .add_rect([0., 0.], [scale, scale], [0., 0., 1., 1.])
                        .filled(true)
                        .build();
                });
                let range = vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1);
                runner
                    .run_commands_one_shot(|device, cb| {
                        let scene = vk::ClearValue {
                            color: vk::ClearColorValue {
                                float32: [1., 0., 0., 1.],
                            },
                        };
                        let depth = vk::ClearValue {
                            depth_stencil: vk::ClearDepthStencilValue {
                                depth: 1.,
                                stencil: 0,
                            },
                        };
                        device.cmd_begin_render_pass(
                            *cb,
                            &vk::RenderPassBeginInfo::default()
                                .render_pass(pass.vk_render_pass())
                                .framebuffer(scene_fb)
                                .render_area(vk::Rect2D::default().extent(extent))
                                .clear_values(&[scene, depth]),
                            vk::SubpassContents::INLINE,
                        );
                        device.cmd_end_render_pass(*cb);
                        let output =
                            route_fullscreen_ui(Some(&effect(capture_ui)), frame, |frame| {
                                target.record(
                                    *cb,
                                    0,
                                    color.vk_image(),
                                    scene_layout,
                                    extent,
                                    || Ok(renderer.record_command_buffer(frame, *cb)?),
                                )
                            })
                            .unwrap();
                        let layout = if output.is_some() {
                            scene_layout
                        } else {
                            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
                        };
                        device.cmd_pipeline_barrier(
                            *cb,
                            vk::PipelineStageFlags::ALL_COMMANDS,
                            vk::PipelineStageFlags::TRANSFER,
                            vk::DependencyFlags::empty(),
                            &[],
                            &[],
                            &[vk::ImageMemoryBarrier::default()
                                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                                .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                                .old_layout(layout)
                                .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                                .image(color.vk_image())
                                .subresource_range(range)],
                        );
                        unsafe {
                            device.vk_device().cmd_copy_image_to_buffer(
                                *cb,
                                color.vk_image(),
                                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                                readback.vk_buffer(),
                                &[vk::BufferImageCopy::default()
                                    .image_subresource(
                                        vk::ImageSubresourceLayers::default()
                                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                                            .layer_count(1),
                                    )
                                    .image_extent(vk::Extent3D {
                                        width: 2,
                                        height: 1,
                                        depth: 1,
                                    })],
                            );
                        }
                    })
                    .unwrap();
                let first = if capture_ui {
                    [0, 0, 255, 255]
                } else {
                    [255, 0, 0, 255]
                };
                assert_eq!(
                    readback.read_into_vec(8),
                    [first, [255, 0, 0, 255]].concat()
                );
            }
            device.destroy_framebuffer(scene_fb);
        }
        device.destroy_command_pool(pool);
    }
}
