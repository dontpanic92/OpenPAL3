use super::allocator::DeviceAllocator;
use super::culling::CullSource;
use super::descriptor_managers::DescriptorManager;
use super::helpers;
use super::imgui::ImguiRenderer;
use super::shadow_map::ShadowMap;
use super::swapchain::SwapChain;
use super::{
    adhoc_command_runner::{AdhocCommandRunner, OwnedCommandPool},
    device::Device,
};
use super::{creation_helpers, instance::Instance};
use super::{
    factory::VulkanComponentFactory,
    uniform_buffers::{DynamicUniformBufferManager, PerFrameUniformBuffer},
};
use crate::comdef::{IScene, ISceneExt};
use crate::math::{Mat44, Vec3};
use crate::scene::{Camera, CoreScene, SceneLightShading, Viewport};
use crate::{
    imgui::{ImguiContext, ImguiFrame},
    rendering::{ComponentFactory, FrameOutcome, RenderingEngine, Window},
};
use ash::ext::debug_utils::Instance as DebugUtils;
use ash::{Entry, vk};
use crosscom::ComRc;

use std::ptr;
use std::rc::Rc;
use std::sync::Arc;
use std::{cell::RefCell, error::Error};

/// Maximum number of frames the CPU is allowed to record ahead of the
/// GPU. Each frame owns an acquire semaphore and a submit fence; `current_frame`
/// cycles through `[0, MAX_FRAMES_IN_FLIGHT)`. This is independent of
/// the swapchain image count — the two are tied together with the
/// per-image `images_in_flight` map so a slow swapchain doesn't let two
/// in-flight CPU frames write to the same image's command buffer.
pub const MAX_FRAMES_IN_FLIGHT: usize = 2;

#[derive(Clone, Copy)]
enum InterruptedFrame {
    Acquired,
    Submitted,
}

struct PresentSemaphores {
    device: Rc<Device>,
    handles: Vec<vk::Semaphore>,
}

impl PresentSemaphores {
    fn new(device: Rc<Device>, count: usize) -> Result<Self, vk::Result> {
        let mut semaphores = Self {
            device,
            handles: Vec::with_capacity(count),
        };
        for _ in 0..count {
            semaphores.handles.push(
                semaphores
                    .device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default())?,
            );
        }
        Ok(semaphores)
    }
}

impl Drop for PresentSemaphores {
    fn drop(&mut self) {
        for &semaphore in &self.handles {
            self.device.destroy_semaphore(semaphore);
        }
    }
}

struct FrameSync {
    device: Rc<Device>,
    image_available: [vk::Semaphore; MAX_FRAMES_IN_FLIGHT],
    fences: [vk::Fence; MAX_FRAMES_IN_FLIGHT],
}

impl FrameSync {
    fn new(device: Rc<Device>) -> ash::prelude::VkResult<Self> {
        let mut sync = Self {
            device,
            image_available: [vk::Semaphore::null(); MAX_FRAMES_IN_FLIGHT],
            fences: [vk::Fence::null(); MAX_FRAMES_IN_FLIGHT],
        };
        for semaphore in &mut sync.image_available {
            *semaphore = sync
                .device
                .create_semaphore(&vk::SemaphoreCreateInfo::default())?;
        }
        for fence in &mut sync.fences {
            *fence = sync.device.create_fence(true)?;
        }
        Ok(sync)
    }
}

impl Drop for FrameSync {
    fn drop(&mut self) {
        for semaphore in self.image_available {
            self.device.destroy_semaphore(semaphore);
        }
        for fence in self.fences {
            self.device.destroy_fence(fence);
        }
    }
}

struct InitialSurface<'a> {
    loader: &'a ash::khr::surface::Instance,
    handle: Option<vk::SurfaceKHR>,
}

impl Drop for InitialSurface<'_> {
    fn drop(&mut self) {
        if let Some(surface) = self.handle {
            unsafe { self.loader.destroy_surface(surface, None) };
        }
    }
}

/// Elapsed seconds since the first call (engine start), used to phase
/// time-driven vertex shaders (e.g. the PAL5 grass-wind shader). Wrapped to a
/// large period so the `f32` keeps sub-millisecond precision over a long
/// session. Uses a process-wide monotonic clock initialized on first use,
/// avoiding threading a frame clock through the whole render path.
fn engine_elapsed() -> std::time::Duration {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

pub(super) fn shader_time_seconds(elapsed: std::time::Duration) -> f32 {
    // Wrap at 3600s: well within f32 precision and a multiple of common wind
    // periods, so the looping animation has no visible discontinuity.
    (elapsed.as_secs_f64() % 3600.0) as f32
}

/// Snapshot of a scene's lighting environment in the shape the per-frame UBO
/// consumes: flat ambient color, point lights as
/// `(position, color, [inner, outer])`, an optional directional sun as
/// `(direction-toward-sun, color)`, and optional linear fog as
/// `(color, start, end)` (view-space depths). Authored per-instance lights are kept
/// separately, without the per-frame UBO cap, for per-draw selection, followed
/// by the scene's emissive scale and custom fog parameters.
type SceneLightsSnapshot = (
    [f32; 3],
    Vec<([f32; 3], [f32; 3], [f32; 2])>,
    Option<([f32; 3], [f32; 3])>,
    Option<crate::scene::Fog>,
    bool,
    Option<crate::scene::Bloom>,
    Vec<SceneLightShading>,
    f32,
    ([f32; 4], [f32; 4]),
    Option<([f32; 3], f32)>,
    Option<crate::scene::ProjectedSunShadows>,
    Option<(Vec3, f32)>,
);

pub struct VulkanRenderingEngine {
    entry: Rc<Entry>,
    instance: Rc<Instance>,
    physical_device: vk::PhysicalDevice,
    device: Rc<Device>,
    allocator: Option<Rc<DeviceAllocator>>,
    surface: Option<vk::SurfaceKHR>,
    minimized: bool,
    frame_outcome: Option<FrameOutcome>,
    format: vk::SurfaceFormatKHR,
    present_mode: vk::PresentModeKHR,
    queue: vk::Queue,
    swapchain: Option<SwapChain>,
    command_pool: vk::CommandPool,
    debug_callback: Option<vk::DebugUtilsMessengerEXT>,

    imgui: Rc<RefCell<ImguiRenderer>>,
    component_factory: Rc<VulkanComponentFactory>,
    descriptor_manager: Option<Rc<DescriptorManager>>,
    dub_manager: Option<Arc<DynamicUniformBufferManager>>,
    draw_frames: Vec<super::draw_frame::DrawFrame>,
    frame_timestamps: Vec<Option<super::frame_timestamps::FrameTimestamps>>,
    pending_quads: Vec<crate::rendering::ClipSpaceQuadDraw>,
    pending_color_visibility: Option<super::color_visibility::ColorVisibilityRequest>,
    custom_fullscreen_effect: Option<crate::rendering::CustomFullscreenEffect>,
    adhoc_command_runner: Rc<AdhocCommandRunner>,

    /// Directional shadow map, allocated once and shared with the swapchain.
    /// Resolution-independent, so it survives swapchain recreation.
    shadow_map: Rc<ShadowMap>,

    surface_entry: ash::khr::surface::Instance,
    debug_entry: Option<ash::ext::debug_utils::Instance>,

    /// Logical scene-pass extent in pixels when
    /// `SceneScaleMode::Logical` is configured at construction.
    /// `None` for Native mode (the default). Stored so swapchain
    /// recreation reuses the same value without re-querying the host
    /// window.
    logical_extent: Option<vk::Extent2D>,

    /// Per-in-flight-frame semaphores signaled by `acquire_next_image`
    /// (consumed by the matching submit's `wait_semaphores`).
    frame_sync: FrameSync,
    // Reacquiring an image guarantees its prior present consumed this semaphore.
    present_semaphores: PresentSemaphores,
    interrupted_frame: Option<InterruptedFrame>,
    #[cfg(test)]
    fail_submit_once: bool,
    /// Swapchain-image-indexed fence map. Tracks which `in_flight_fence`
    /// (if any) currently owns each swapchain image's resources, so
    /// that when the CPU wraps around and tries to record the same
    /// image again it can wait on the right fence first. Initialized
    /// to `vk::Fence::null()`.
    images_in_flight: Vec<vk::Fence>,
    /// Index of the current in-flight frame (advances mod
    /// `MAX_FRAMES_IN_FLIGHT` after each successful submit).
    current_frame: usize,

    /// Swapchain image index that was most recently `present`ed. `None`
    /// until the first successful present — read by `capture_last_frame`
    /// to know which swapchain image holds the user-visible pixels. Reset
    /// on swapchain drop (the new swapchain's image indexing is fresh).
    last_presented_image_index: Option<u32>,

    scratch: super::culling::FrameScratch,
}

impl RenderingEngine for VulkanRenderingEngine {
    fn replace_custom_fullscreen_effect(
        &mut self,
        effect: Option<crate::rendering::CustomFullscreenEffect>,
    ) -> Option<crate::rendering::CustomFullscreenEffect> {
        std::mem::replace(&mut self.custom_fullscreen_effect, effect)
    }

    fn submit_quads(
        &mut self,
        draws: Vec<crate::rendering::ClipSpaceQuadDraw>,
    ) -> Result<(), Vec<crate::rendering::ClipSpaceQuadDraw>> {
        if draws.iter().any(|draw| {
            !self
                .component_factory
                .supports_program(draw.material.program_spec().desc())
        }) {
            return Err(draws);
        }
        self.pending_quads.extend(draws);
        Ok(())
    }

    fn submit_color_visibility_probe(
        &mut self,
        center: [f32; 2],
        result: Rc<std::cell::Cell<Option<bool>>>,
    ) -> bool {
        if self.pending_color_visibility.is_some()
            || !center.into_iter().all(|v| (-1.0..1.0).contains(&v))
            || !self
                .swapchain
                .as_mut()
                .is_some_and(SwapChain::prepare_color_visibility)
        {
            return false;
        }
        let Some(buffer) = self.draw_frames[self.current_frame].color_visibility_buffer() else {
            return false;
        };
        self.pending_color_visibility = Some(super::color_visibility::ColorVisibilityRequest {
            center,
            result,
            buffer,
        });
        true
    }

    fn render(&mut self, scene: Option<ComRc<IScene>>, viewport: Viewport, ui_frame: ImguiFrame) {
        if let Err(error) = self.recover_interrupted_frame() {
            log::warn!("recover Vulkan frame: {error}");
            self.end_frame();
            self.frame_outcome = Some(FrameOutcome::Failed);
            return;
        }
        if let Err(error) = self.adhoc_command_runner.prepare_uploads_for_render() {
            log::warn!("prepare Vulkan frame uploads: {error}");
            self.end_frame();
            self.frame_outcome = Some(FrameOutcome::Failed);
            return;
        }
        if self.surface.is_none() || self.minimized {
            self.end_frame();
            self.frame_outcome = Some(FrameOutcome::SurfaceUnavailable);
            return;
        }
        if self.swapchain.is_none() {
            self.end_frame();
            self.frame_outcome = Some(match self.recreate_swapchain() {
                Ok(()) if self.swapchain.is_some() => FrameOutcome::TargetRecreated,
                Ok(()) => FrameOutcome::SurfaceUnavailable,
                Err(error)
                    if error.downcast_ref::<vk::Result>()
                        == Some(&vk::Result::ERROR_SURFACE_LOST_KHR) =>
                {
                    self.drop_surface();
                    FrameOutcome::SurfaceUnavailable
                }
                Err(error) => {
                    log::warn!("recreate Vulkan swapchain: {error}");
                    FrameOutcome::Failed
                }
            });
            return;
        }

        // No scene on the stack: still record + present so imgui from
        // pure-script directors reaches the swapchain. We pass an empty
        // entity list and a default camera; record_command_buffers handles
        // the empty 3D pass (just clears) and the imgui pass is independent.
        static USE_ROSTER: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
        let override_roster = *USE_ROSTER
            .get_or_init(|| std::env::var_os("RADIANCE_RENDER_ROSTER").map(|value| value == "1"));
        let (entities, roster) = crate::perf::time(
            "vulkan.render.collect_visible_entities_total_ns",
            || match scene.as_ref() {
                Some(s)
                    if override_roster.unwrap_or_else(|| {
                        s.inner::<CoreScene>()
                            .scene_preparer()
                            .reuse_visible_render_roster()
                    }) =>
                {
                    (
                        Vec::new(),
                        Some(s.inner::<CoreScene>().visible_render_roster()),
                    )
                }
                Some(s) => (s.visible_entities(), None),
                None => (Vec::new(), None),
            },
        );
        let camera = scene.as_ref().map(|s| s.camera());
        let lighting = match scene.as_ref() {
            Some(s) => Self::collect_scene_lights(s),
            None => SceneLightsSnapshot::default(),
        };
        let water_time = scene
            .as_ref()
            .and_then(|s| s.inner::<CoreScene>().water_time());
        let custom_frame_params = scene
            .as_ref()
            .map(|s| s.lighting().custom_frame_params)
            .unwrap_or([[0.0; 4]; 5]);
        let secondary_fog = scene.as_ref().and_then(|s| s.lighting().secondary_fog);
        let visible_count = roster.as_ref().map_or(entities.len(), |r| r.visible_count);
        crate::perf::gauge("vulkan.render.visible_entities", visible_count as u64);

        crate::perf::gauge(
            "vulkan.dub.allocated_slots",
            self.dub_manager().allocated_slots() as u64,
        );

        let result = crate::perf::time("vulkan.render.objects_total_ns", || {
            self.render_objects(
                camera.as_ref().map(|c| &**c),
                scene
                    .as_ref()
                    .is_none_or(|s| s.camera_distance_opt_enabled()),
                roster
                    .as_ref()
                    .map_or(CullSource::Visible(&entities), CullSource::Roster),
                lighting,
                water_time,
                custom_frame_params,
                secondary_fog,
                scene.as_ref().map(|s| s.inner::<CoreScene>()),
                viewport,
                ui_frame,
            )
        });
        self.end_frame();
        self.frame_outcome = Some(match result {
            Ok(outcome) => outcome,
            Err(error) => {
                log::warn!("render Vulkan frame: {error}");
                if self.interrupted_frame.is_some() {
                    self.last_presented_image_index = None;
                    if let Err(error) = self.recover_interrupted_frame() {
                        log::warn!("recover Vulkan frame: {error}");
                    }
                }
                FrameOutcome::Failed
            }
        });
    }

    fn frame_outcome(&self) -> Option<FrameOutcome> {
        self.frame_outcome
    }

    fn view_extent(&self) -> (u32, u32) {
        // In Logical mode the camera viewport / aspect must derive
        // from the offscreen scene target, not the (HiDPI) swapchain.
        if let Some(ext) = self.logical_extent.as_ref() {
            return self
                .confirmed_scene_extent()
                .unwrap_or((ext.width, ext.height));
        }
        self.get_capabilities()
            .map(|caps| (caps.current_extent.width, caps.current_extent.height))
            .ok()
            .filter(|&(width, height)| width != 0 && height != 0)
            .or_else(|| self.confirmed_scene_extent())
            .unwrap_or((1, 1))
    }

    fn confirmed_scene_extent(&self) -> Option<(u32, u32)> {
        let ext = self.swapchain.as_ref()?.scene_extent();
        (ext.width > 0 && ext.height > 0).then_some((ext.width, ext.height))
    }

    fn component_factory(&self) -> Rc<dyn ComponentFactory> {
        self.component_factory.as_component_factory()
    }

    fn prewarm_material(&mut self, def: &crate::rendering::MaterialDef) -> bool {
        let Some(swapchain) = self.swapchain.as_mut() else {
            return false;
        };
        let result = self
            .component_factory
            .try_get_or_create_material(def)
            .and_then(|material| Ok(swapchain.prewarm_material(&material)?));
        if let Err(error) = result {
            log::warn!("prewarm Vulkan material '{}': {error}", def.debug_name());
            return false;
        }
        true
    }

    fn flush_pipeline_cache(&mut self) {
        self.device.persist_pipeline_cache();
    }

    fn notify_resized(&mut self, logical_size: (u32, u32)) {
        self.minimized = logical_size.0 == 0 || logical_size.1 == 0;
        if self.minimized {
            if self.swapchain.is_some() {
                self.drop_swapchain();
            }
            return;
        }

        // In Logical mode the scene is rendered to a fixed offscreen image
        // and upscaled to the swapchain. That offscreen must follow the
        // window's *logical* extent so the upscale stays a pure
        // (aspect-preserving) DPI scale; leaving it at the boot-time size
        // stretches the scene when the window's aspect ratio changes.
        // Native mode keeps `logical_extent == None` and renders directly
        // at the swapchain extent, so there is nothing to re-track.
        if self.logical_extent.is_some() {
            self.logical_extent = Some(vk::Extent2D {
                width: logical_size.0,
                height: logical_size.1,
            });
        }

        // Drop the swapchain so the next `render` rebuilds it (and, in
        // Logical mode, the offscreen targets) at the new extent. Doing it
        // here applies the updated `logical_extent` deterministically
        // rather than waiting for the present path to report a suboptimal
        // swapchain.
        if self.swapchain.is_some() {
            self.drop_swapchain();
        }
    }

    fn begin_frame(&mut self) {
        self.frame_outcome = None;
        self.pending_quads.clear();
        self.pending_color_visibility = None;
    }

    fn end_frame(&mut self) {
        self.pending_quads.clear();
        self.pending_color_visibility = None;
    }

    fn wait_gpu_idle(&mut self) {
        self.device.wait_idle();
    }

    fn try_render_scene_to_target(
        &mut self,
        scene: ComRc<IScene>,
        target: &mut dyn crate::rendering::RenderTarget,
    ) -> Result<(), crate::rendering::RenderTargetError> {
        let target = target
            .as_vulkan_mut()
            .ok_or(crate::rendering::RenderTargetError::WrongBackend)?;
        self.submit_offscreen(
            scene,
            target,
            crate::rendering::ViewPurpose::OffscreenTarget,
        )
    }

    fn capture_scene(
        &mut self,
        scene: ComRc<IScene>,
        width: u32,
        height: u32,
    ) -> Option<crate::rendering::CapturedFrame> {
        let mut target = self
            .component_factory
            .try_create_render_target(width, height, false)
            .map_err(|error| log::warn!("scene capture target allocation failed: {error}"))
            .ok()?;
        self.submit_offscreen(scene, &mut target, crate::rendering::ViewPurpose::Capture)
            .map_err(|error| log::warn!("scene capture: {error}"))
            .ok()?;
        super::readback::capture_color_image(
            &self.device,
            self.allocator.as_ref()?,
            &self.adhoc_command_runner,
            target.color_image(),
            target.vk_extent(),
            super::render_target::COLOR_FORMAT,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        )
    }

    fn update_imgui_font_atlas(&mut self, context: &crate::imgui::ImguiContext) {
        let queue = self.queue;
        let command_pool = self.command_pool;
        self.imgui
            .borrow_mut()
            .rebuild_font_atlas(queue, command_pool, context);
    }

    fn capture_last_frame(&mut self) -> Option<crate::rendering::CapturedFrame> {
        let image_index = self.last_presented_image_index?;
        let swapchain = self.swapchain.as_ref()?;
        let allocator = self.allocator.as_ref()?;
        super::readback::capture_swapchain_image(
            &self.device,
            allocator,
            &self.adhoc_command_runner,
            swapchain,
            image_index,
        )
    }
}

impl VulkanRenderingEngine {
    fn main_backend_capabilities() -> crate::rendering::BackendCapabilities {
        crate::rendering::BackendCapabilities {
            supports_shadows: true,
            supports_water_reflection: true,
            supports_fullscreen_effects: true,
            supports_pixel_readback: true,
            max_shadow_cascades: super::shadow_map::CASCADE_COUNT as u8,
        }
    }

    fn prepare_view_plan(
        &self,
        scene: Option<&CoreScene>,
        view_purpose: crate::rendering::ViewPurpose,
        camera: Option<&Camera>,
        viewport_extent: (u32, u32),
        clocks: crate::rendering::FrameClocks,
        capabilities: crate::rendering::BackendCapabilities,
        shadow_tile_size: Option<u32>,
        custom_fullscreen_effect: Option<crate::rendering::CustomFullscreenEffect>,
        color_visibility_probe: Option<[f32; 2]>,
    ) -> super::culling::PreparedViewExecution {
        match self.scratch.prepare_view(
            scene,
            view_purpose,
            camera,
            viewport_extent,
            clocks,
            capabilities,
            shadow_tile_size,
            custom_fullscreen_effect.clone(),
            color_visibility_probe,
        ) {
            Ok(exec) => exec,
            Err(err) => {
                log::error!(
                    "ScenePreparer emitted invalid PreparedView for {view_purpose:?}: {err}; falling back to DefaultScenePreparer"
                );
                self.scratch.prepare_default_view(
                    scene,
                    view_purpose,
                    camera,
                    viewport_extent,
                    clocks,
                    capabilities,
                    shadow_tile_size,
                    custom_fullscreen_effect,
                    color_visibility_probe,
                )
            }
        }
    }

    fn submit_offscreen(
        &mut self,
        scene: ComRc<IScene>,
        target: &mut super::render_target::VulkanRenderTarget,
        view_purpose: crate::rendering::ViewPurpose,
    ) -> Result<(), crate::rendering::RenderTargetError> {
        use crate::rendering::RenderTargetError;
        target.check_owner(&self.adhoc_command_runner)?;
        self.adhoc_command_runner
            .prepare_uploads_for_render()
            .map_err(|error| RenderTargetError::backend("prepare Vulkan uploads", error))?;
        if self.surface.is_none()
            || self.minimized
            || self.swapchain.is_none()
            || self.interrupted_frame.is_some()
        {
            // No swapchain yet means no command pool / pipeline cache
            // wired up; defer until the first `render` call recreates
            // the swapchain. The script-level previewer will retry on
            // the next frame.
            return Err(RenderTargetError::SurfaceUnavailable);
        }

        let target_fence = target.vk_in_flight_fence();
        if let Some(error) = target.submission_error() {
            return Err(RenderTargetError::backend(
                "previous offscreen submission failed",
                error,
            ));
        }
        self.device
            .wait_for_fences(&[target_fence], true, u64::MAX)
            .map_err(|error| RenderTargetError::backend("wait for offscreen target", error))?;
        let preparer = scene.inner::<CoreScene>().scene_preparer();
        let entities = scene.visible_entities();

        // Build opaque / cutout / transparent buckets (mirrors `render_objects`).
        let (camera_view, camera_proj) = {
            let camera = scene.camera();
            (
                Mat44::inversed(camera.transform().matrix()),
                *camera.projection_matrix(),
            )
        };

        // Editor render-target preview doesn't run a shadow pass.
        let _view_colors = self.scratch.bucketize_auxiliary_view(
            &entities,
            &scene.camera(),
            scene.camera_distance_opt_enabled(),
            preparer.as_ref(),
            scene.lighting().water_reflection_far_scale,
            scene.lighting().water_reflection_scope,
        );
        if let Some(error) = self.scratch.resource_error {
            return Err(RenderTargetError::DrawResource(error));
        }
        let (
            ambient,
            gpu_lights,
            sun,
            fog,
            _,
            _,
            scene_lights,
            emissive_scale,
            custom_fog,
            grass_lighting,
            _,
            _,
        ) = Self::collect_scene_lights(&scene);
        let elapsed = scene
            .inner::<CoreScene>()
            .capture_elapsed()
            .unwrap_or_else(engine_elapsed);
        target
            .draw_frame_mut()
            .set_elapsed_ms(elapsed.as_millis() as u64);
        target
            .draw_frame_mut()
            .prepare_visible_with_quads(
                &self.scratch.visible_for_prepare,
                &[],
                &[],
                &scene_lights,
                preparer.as_ref(),
            )
            .map_err(|error| RenderTargetError::backend("prepare offscreen draw frame", error))?;

        // Update target's per-frame UBO with the scene's camera + lights.
        let mut ubo = PerFrameUniformBuffer::new(&camera_view, &camera_proj);
        ubo.set_lighting(ambient, &gpu_lights);
        ubo.set_sun(sun);
        ubo.set_custom_params(scene.lighting().custom_frame_params);
        ubo.set_fog(fog);
        ubo.set_custom_fog(custom_fog.0, custom_fog.1);
        ubo.set_emissive_scale(emissive_scale);
        ubo.set_time(shader_time_seconds(elapsed));
        ubo.set_grass_lighting(grass_lighting);
        target
            .uniform_buffer_mut()
            .try_copy_memory_from(&[ubo])
            .map_err(|error| RenderTargetError::backend("write offscreen uniforms", error))?;

        // Prepare offscreen / capture view through the scene's ScenePreparer + FramePlan.
        let target_extent = target.vk_extent();
        let clocks = crate::rendering::FrameClocks {
            elapsed_seconds: shader_time_seconds(elapsed),
            elapsed_ms: elapsed.as_millis() as u64,
            water_time: scene.inner::<CoreScene>().water_time(),
        };
        let execution = {
            let camera = scene.camera();
            self.prepare_view_plan(
                Some(scene.inner::<CoreScene>()),
                view_purpose,
                Some(&camera),
                (target_extent.width, target_extent.height),
                clocks,
                crate::rendering::BackendCapabilities::BASIC_OFFSCREEN,
                None,
                None,
                None,
            )
        };
        let resolved_draws = execution.main_draws;
        let compiled = execution.compiled;

        // Record + submit the offscreen pass.
        let target_cmd = target.vk_command_buffer();
        let target_fb = target.vk_framebuffer();
        let target_descriptor = target.per_frame_descriptor_set();
        let clear_color = target.clear_color();
        let (pipelines, draw_frame) = target.draw_resources();

        let swapchain = self.swapchain.as_mut().unwrap();
        swapchain
            .record_to_external_framebuffer(
                target_cmd,
                pipelines,
                target_fb,
                target_extent,
                target_descriptor,
                clear_color,
                &resolved_draws,
                &compiled,
                draw_frame,
            )
            .map_err(|error| RenderTargetError::backend("record offscreen target", error))?;

        // Preview rendering and ImGui use the same queue. The offscreen
        // pass's external dependencies order color writes and sampling in
        // both directions, even if no presentation is submitted this frame.
        let commands = [target_cmd];
        let submit = vk::SubmitInfo::default().command_buffers(&commands);
        // Reset the fence only now that we're certain to submit, so every
        // early-return path above leaves it signaled.
        self.device
            .reset_fences(&[target_fence])
            .map_err(|error| RenderTargetError::backend("reset offscreen fence", error))?;
        if let Err(e) = self
            .device
            .queue_submit(self.queue, &[submit], target_fence)
        {
            target.mark_submission_failed(e);
            return Err(RenderTargetError::backend("submit offscreen target", e));
        }

        draw_frame.commit_uv_draws();
        Ok(())
    }

    pub fn new(
        window: &Window,
        imgui_context: &ImguiContext,
        options: crate::rendering::RenderingEngineOptions,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        #[cfg(any(ios, ohos))]
        let entry = {
            unsafe extern "system" {
                fn vkGetInstanceProcAddr(
                    instance: vk::Instance,
                    p_name: *const std::ffi::c_char,
                ) -> vk::PFN_vkVoidFunction;
            }
            Rc::new(unsafe {
                Entry::from_static_fn(ash::StaticFn {
                    get_instance_proc_addr: vkGetInstanceProcAddr,
                })
            })
        };
        #[cfg(not(any(ios, ohos)))]
        let entry = Rc::new(unsafe { Entry::load()? });
        let instance = Rc::new(Instance::new_for_window(entry.clone(), window)?);
        let physical_device = creation_helpers::get_physical_device(&instance.vk_instance())?;

        let surface_entry =
            ash::khr::surface::Instance::new(entry.as_ref(), &instance.vk_instance());
        let surface =
            creation_helpers::create_surface(entry.as_ref(), &instance.vk_instance(), &window)?;
        let mut initial_surface = InitialSurface {
            loader: &surface_entry,
            handle: Some(surface),
        };

        let graphics_queue_family_index = creation_helpers::get_graphics_queue_family_index(
            &instance.vk_instance(),
            physical_device,
            &surface_entry,
            surface,
        )?;

        let device = Rc::new(Device::try_new(
            instance.clone(),
            physical_device,
            graphics_queue_family_index,
            options.pipeline_cache_namespace,
        )?);

        let allocator = DeviceAllocator::new(device.clone())?;

        let format =
            creation_helpers::get_surface_format(physical_device, &surface_entry, surface)?;
        let present_mode =
            creation_helpers::get_present_mode(physical_device, &surface_entry, surface)?;
        let capabilities = unsafe {
            surface_entry.get_physical_device_surface_capabilities(physical_device, surface)?
        };

        let queue = device.get_device_queue(graphics_queue_family_index, 0);
        let owned_pool = Rc::new(OwnedCommandPool::with_flags(
            device.clone(),
            graphics_queue_family_index,
            vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER
                | vk::CommandPoolCreateFlags::TRANSIENT,
        )?);
        let command_pool = owned_pool.vk_command_pool();
        let adhoc_command_runner = Rc::new(AdhocCommandRunner::new_with_owned_pool(
            device.clone(),
            owned_pool,
            queue,
        ));
        let descriptor_manager = Rc::new(DescriptorManager::new(
            device.clone(),
            &instance,
            physical_device,
            &allocator,
            &adhoc_command_runner,
        )?);
        let limits = instance
            .get_physical_device_properties(physical_device)
            .limits;
        let dub_manager = Arc::new(DynamicUniformBufferManager::new(
            limits.min_uniform_buffer_offset_alignment,
        ));

        let shadow_map = Rc::new(ShadowMap::new(
            device.clone(),
            &instance,
            physical_device,
            &allocator,
        )?);

        let logical_extent = match options.scene_scale_mode {
            crate::rendering::SceneScaleMode::Logical => {
                options.logical_extent.map(|(w, h)| vk::Extent2D {
                    width: w.max(1),
                    height: h.max(1),
                })
            }
            crate::rendering::SceneScaleMode::Native => None,
        };
        if matches!(
            options.scene_scale_mode,
            crate::rendering::SceneScaleMode::Logical
        ) && logical_extent.is_none()
        {
            log::warn!(
                "SceneScaleMode::Logical requested but no logical_extent supplied; \
                 falling back to Native."
            );
        }
        let mut swapchain = SwapChain::new(
            &instance,
            device.clone(),
            &allocator,
            command_pool,
            physical_device,
            queue,
            surface,
            capabilities,
            format,
            present_mode,
            &descriptor_manager,
            &adhoc_command_runner,
            logical_extent,
            shadow_map.clone(),
        )?;

        let imgui = Rc::new(RefCell::new(ImguiRenderer::new(
            instance.clone(),
            physical_device,
            device.clone(),
            queue,
            command_pool,
            swapchain.imgui_render_pass(),
            descriptor_manager.clone(),
            swapchain.images_len(),
            imgui_context,
        )?));

        swapchain.set_imgui(imgui.clone());

        let frame_sync = FrameSync::new(device.clone())?;
        let present_semaphores = PresentSemaphores::new(device.clone(), swapchain.images_len())?;
        let images_in_flight = vec![vk::Fence::null(); swapchain.images_len()];
        let draw_frames = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|_| {
                super::draw_frame::DrawFrame::try_new(&allocator, &descriptor_manager, &dub_manager)
            })
            .collect::<Result<Vec<_>, _>>()?;

        let component_factory = Rc::new(VulkanComponentFactory::new(
            instance.clone(),
            physical_device,
            device.clone(),
            &allocator,
            &descriptor_manager,
            &dub_manager,
            &adhoc_command_runner,
            imgui.clone(),
        ));

        // DEBUG INFO — OHOS does not expose VK_EXT_debug_utils, and ash's
        // DebugUtils::new panics if any messenger function pointer is missing.
        let debug_entry = if cfg!(any(target_os = "android", target_os = "ios", ohos)) {
            None
        } else {
            Some(DebugUtils::new(entry.as_ref(), &instance.vk_instance()))
        };
        let debug_callback = {
            if let Some(ref debug_entry) = debug_entry {
                let create_info = vk::DebugUtilsMessengerCreateInfoEXT {
                    s_type: vk::StructureType::DEBUG_UTILS_MESSENGER_CREATE_INFO_EXT,
                    message_severity: vk::DebugUtilsMessageSeverityFlagsEXT::VERBOSE
                        | vk::DebugUtilsMessageSeverityFlagsEXT::WARNING
                        | vk::DebugUtilsMessageSeverityFlagsEXT::ERROR,
                    message_type: vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                        | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                        | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
                    pfn_user_callback: Some(helpers::debug_callback),
                    flags: vk::DebugUtilsMessengerCreateFlagsEXT::empty(),
                    p_user_data: ptr::null_mut(),
                    p_next: ptr::null(),
                    _marker: std::marker::PhantomData,
                };
                unsafe { Some(debug_entry.create_debug_utils_messenger(&create_info, None)?) }
            } else {
                None
            }
        };

        let timestamp_bits = if crate::perf::enabled() {
            let families = unsafe {
                instance
                    .vk_instance()
                    .get_physical_device_queue_family_properties(physical_device)
            };
            let bits = families[graphics_queue_family_index as usize].timestamp_valid_bits;
            if bits == 0 {
                log::info!("GPU timestamps are unavailable on the graphics queue");
            }
            bits
        } else {
            0
        };
        let frame_timestamps = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|_| {
                super::frame_timestamps::FrameTimestamps::new(
                    device.clone(),
                    timestamp_bits,
                    limits.timestamp_period,
                )
                .map_err(|error| log::warn!("Could not allocate GPU timestamp queries: {error}"))
                .ok()
                .flatten()
            })
            .collect();
        let surface = initial_surface.handle.take();
        drop(initial_surface);
        let vulkan = Self {
            entry,
            instance,
            physical_device,
            device,
            allocator: Some(allocator),
            surface,
            minimized: false,
            frame_outcome: None,
            format,
            present_mode,
            queue,
            command_pool,
            swapchain: Some(swapchain),
            debug_callback,
            scratch: super::culling::FrameScratch::for_owner(&descriptor_manager),
            descriptor_manager: Some(descriptor_manager),
            dub_manager: Some(dub_manager),
            draw_frames,
            frame_timestamps,
            pending_quads: Vec::new(),
            pending_color_visibility: None,
            custom_fullscreen_effect: None,
            adhoc_command_runner,
            shadow_map,
            component_factory,
            surface_entry,
            debug_entry,
            frame_sync,
            present_semaphores,
            interrupted_frame: None,
            #[cfg(test)]
            fail_submit_once: false,
            images_in_flight,
            current_frame: 0,
            imgui,
            last_presented_image_index: None,
            logical_extent,
        };

        return Ok(vulkan);
    }

    fn allocator(&self) -> &Rc<DeviceAllocator> {
        self.allocator.as_ref().unwrap()
    }

    pub fn dub_manager(&self) -> &Arc<DynamicUniformBufferManager> {
        self.dub_manager.as_ref().unwrap()
    }

    pub fn command_runner(&self) -> &Rc<AdhocCommandRunner> {
        &self.adhoc_command_runner
    }

    pub fn descriptor_manager(&self) -> &Rc<DescriptorManager> {
        &self.descriptor_manager.as_ref().unwrap()
    }

    pub fn instance(&self) -> &Instance {
        &self.instance
    }

    pub fn vk_physical_device(&self) -> vk::PhysicalDevice {
        self.physical_device
    }

    pub fn vk_queue(&self) -> vk::Queue {
        self.queue
    }

    pub fn vk_command_pool(&self) -> vk::CommandPool {
        self.command_pool
    }

    pub fn drop_surface(&mut self) {
        self.drop_swapchain();
        if let Some(surface) = self.surface.take() {
            unsafe { self.surface_entry.destroy_surface(surface, None) };
        }
    }

    pub fn recreate_surface(&mut self, window: &Window) -> Result<(), Box<dyn Error>> {
        if self.surface.is_none() {
            let surface = creation_helpers::create_surface(
                self.entry.as_ref(),
                &self.instance.vk_instance(),
                &window,
            )?;

            self.surface = Some(surface);
            self.recreate_swapchain()?;
        }

        Ok(())
    }

    fn recreate_swapchain(&mut self) -> Result<(), Box<dyn Error>> {
        self.recover_interrupted_frame()?;
        if self.minimized {
            return Ok(());
        }
        let surface = self.surface.ok_or(vk::Result::ERROR_SURFACE_LOST_KHR)?;
        let capabilities = self.get_capabilities()?;
        if capabilities.current_extent.width == 0 || capabilities.current_extent.height == 0 {
            return Ok(());
        }
        unsafe { self.device.vk_device().device_wait_idle()? };
        self.swapchain = None;
        self.last_presented_image_index = None;
        let mut swapchain = SwapChain::new(
            &self.instance,
            self.device.clone(),
            self.allocator(),
            self.command_pool,
            self.physical_device,
            self.queue,
            surface,
            capabilities,
            self.format,
            self.present_mode,
            self.descriptor_manager(),
            &self.adhoc_command_runner,
            self.logical_extent,
            self.shadow_map.clone(),
        )?;
        let present_semaphores =
            PresentSemaphores::new(self.device.clone(), swapchain.images_len())?;
        self.imgui
            .as_ref()
            .borrow_mut()
            .set_render_pass(swapchain.imgui_render_pass())?;

        swapchain.set_imgui(self.imgui.clone());

        // Resize the per-image fence map to match the new swapchain's
        // image count. `wait_idle()` above guarantees no in-flight
        // frame is still referencing the previous map, so reseating
        // the vector here is safe even when the count changes.
        self.images_in_flight = vec![vk::Fence::null(); swapchain.images_len()];
        self.present_semaphores = present_semaphores;
        // Reset the in-flight cursor so the next frame starts from a
        // known slot.
        self.current_frame = 0;

        self.swapchain = Some(swapchain);

        Ok(())
    }

    /// Snapshot the scene's lighting environment into the per-frame UBO's
    /// expected shape: a flat ambient color, a list of
    /// `(position, color, range)` point lights (`range` = `[inner, outer]`
    /// attenuation radii), and an optional `(direction, color)` directional
    /// sun (`direction` = unit vector from the surface toward the sun).
    pub(super) fn collect_scene_lights(scene: &ComRc<IScene>) -> SceneLightsSnapshot {
        let lighting = scene.lighting();
        let lights = lighting
            .lights
            .iter()
            .copied()
            .chain(scene.inner::<CoreScene>().anchored_light())
            .map(|l| ([l.position.x, l.position.y, l.position.z], l.color, l.range))
            .collect();
        let sun = lighting
            .sun
            .map(|s| ([s.direction.x, s.direction.y, s.direction.z], s.color));
        let fog = lighting.fog;
        (
            lighting.ambient,
            lights,
            sun,
            fog,
            lighting.sun_casts_shadows,
            lighting.bloom,
            lighting
                .lights
                .iter()
                .filter_map(|light| light.shading)
                .collect(),
            lighting.emissive_scale,
            (lighting.custom_fog_params, lighting.custom_fog_color),
            lighting
                .grass_color
                .map(|rgb| (rgb, lighting.grass_shadow_ambient.unwrap_or(1.0))),
            lighting.projected_sun_shadows,
            lighting.light_scatter,
        )
    }

    fn render_objects(
        &mut self,
        camera: Option<&Camera>,
        camera_distance_opt_enabled: bool,
        entities: CullSource<'_>,
        lighting: SceneLightsSnapshot,
        water_time: Option<f32>,
        custom_frame_params: [[f32; 4]; 5],
        secondary_fog: Option<crate::scene::Fog>,
        scene: Option<&CoreScene>,
        viewport: Viewport,
        ui_frame: ImguiFrame,
    ) -> Result<FrameOutcome, Box<dyn Error>> {
        macro_rules! swapchain {
            ( ) => {
                self.swapchain.as_mut().unwrap()
            };
        }

        // Block until this frame's slot is free on the GPU. The fence
        // is created signaled, so frame 0 returns immediately.
        let frame = self.current_frame;
        crate::perf::time("vulkan.render.frame_fence_wait_ns", || {
            self.device
                .wait_for_fences(&[self.frame_sync.fences[frame]], true, u64::MAX)
        })?;
        self.draw_frames[frame].resolve_visibility_query();
        if let Some(timestamps) = &mut self.frame_timestamps[frame] {
            timestamps.resolve();
        }
        self.draw_frames[frame].resolve_color_visibility();
        let color_visibility = self.pending_color_visibility.take();

        // Shadows run only when the scene has a directional sun (and a camera
        // to derive the light frustum focus from).
        let projected = lighting.10;
        let shadow_sun = lighting
            .2
            .filter(|_| camera.is_some() && lighting.4)
            .map(|(dir, _)| {
                scene
                    .and_then(|scene| scene.lighting().sun_shadow_direction)
                    .unwrap_or(Vec3::new(dir[0], dir[1], dir[2]))
            });

        let max_tile_size = self.shadow_map.extent().width;
        let tile_size = projected.map_or(max_tile_size, |p| p.tile_size.clamp(1, max_tile_size));
        let shadow_fit = camera.zip(shadow_sun).and_then(|(cam, sun_dir)| {
            if let Some(profile) = projected {
                let count = profile.fit_depths.iter().take_while(|&&d| d > 0.0).count();
                if count == 0 {
                    return None;
                }
                let extent = swapchain!().scene_extent();
                let (matrices, volumes) = super::culling::compute_projected_regions(
                    cam,
                    sun_dir,
                    &profile.fit_depths[..count],
                    extent.width as f32 / extent.height.max(1) as f32,
                );
                let max_depth = profile.fit_depths[count - 1];
                Some((
                    matrices,
                    [0.9 * max_depth, max_depth, count as f32],
                    volumes,
                    count,
                ))
            } else {
                let (matrices, splits, volumes) = super::culling::compute_cascades(cam, sun_dir)?;
                let count = volumes.len();
                Some((matrices, splits, volumes, count))
            }
        });
        let shadow_volumes = shadow_fit
            .as_ref()
            .map_or(&[][..], |(_, _, volumes, count)| &volumes[..*count]);

        // Resolve skinning and view admission before preparing frame UBOs.
        let water_reflection_far_scale = scene
            .map(|s| s.lighting().water_reflection_far_scale)
            .unwrap_or(1.0);
        let water_reflection_scope = scene
            .map(|s| s.lighting().water_reflection_scope)
            .unwrap_or_default();
        let capture_scene = scene.filter(|scene| scene.capture_elapsed().is_some());
        self.scratch.capture_reflection_inputs = capture_scene.is_some();
        if let Some(cam) = camera {
            let _timer = crate::perf::timer("vulkan.render.bucketize_ns");
            let preparer = scene.map(CoreScene::scene_preparer);
            let default_admission = self.scratch.producer_admission;
            if let Some(enabled) = scene.and_then(CoreScene::capture_producer_index) {
                self.scratch.producer_admission = enabled;
            }
            self.scratch.bucketize_with_skin_culling(
                entities,
                cam,
                camera_distance_opt_enabled,
                shadow_sun,
                preparer.as_deref(),
                water_reflection_far_scale,
                water_reflection_scope,
                Some(shadow_volumes),
            );
            self.scratch.producer_admission = default_admission;
            if let Some(error) = self.scratch.resource_error {
                return Err(error.into());
            }
            if capture_scene.is_some()
                && let Some(preparer) = preparer.as_deref()
            {
                if let Some(probe) = preparer.main_immediate_probe() {
                    self.scratch
                        .probe_main_immediate_packet(entities, cam, probe);
                }
                if let Some(probe) = preparer.transparent_packet_probe() {
                    self.scratch.probe_main_transparent_packet(
                        entities,
                        cam,
                        probe,
                        preparer.transparent_packet_neighbor_probe(),
                    );
                }
            }
        } else {
            self.scratch.clear_scene();
        }

        if shadow_fit.is_some() {
            let _timer = crate::perf::timer("vulkan.render.shadow_cull_ns");
            self.scratch.cull_shadow_casters(shadow_volumes);
        } else {
            self.scratch.clear_shadow_casters();
        }
        let shadow_data = shadow_fit.map(|(matrices, splits, _, _)| (matrices, splits));
        if let Some(scene) = capture_scene {
            let mirror_skin = &self.scratch.reflection_deferred_skin;
            let mirror = [
                &self.scratch.reflection_sky,
                &self.scratch.reflection_opaque,
                &self.scratch.reflection_cutout,
                &self.scratch.reflection_only,
                &self.scratch.reflection_sun,
            ];
            let mut secondary = entities.capture_draw_sources(
                mirror_skin
                    .iter()
                    .chain(mirror.into_iter().flatten())
                    .chain(self.scratch.shadow_casters.iter().flatten()),
            );
            let shadow = secondary
                .split_off(mirror_skin.len() + mirror.iter().map(|b| b.len()).sum::<usize>());
            let other_mirror = secondary.split_off(mirror_skin.len());
            scene.set_capture_secondary_draws(
                secondary.into_iter().zip(mirror_skin).map(|(owner, obj)| {
                    owner.map(|(entity, object_index)| {
                        let inputs = &self.scratch.reflection_draw_inputs[&Rc::as_ptr(obj)];
                        crate::scene::MirrorSkinDrawCapture {
                            entity,
                            object_index,
                            world_bounds: inputs.world_bounds,
                            mirror_only: inputs.mirror_only,
                        }
                    })
                }),
                other_mirror.into_iter().flatten(),
                shadow.into_iter().flatten(),
            );
            let owner = |(meta, object): (
                &super::culling::CandidateMeta,
                &Rc<super::render_object::VulkanRenderObject>,
            )| {
                let entity = entities
                    .entity(meta.entity_index)
                    .expect("main bucket source ordinal");
                crate::scene::MainDrawCapture {
                    entity: entity.clone(),
                    object_index: meta.object_index,
                    world_bounds: meta.world_bounds(),
                    camera_distance_sq: meta.camera_distance_sq,
                    index_count: object.active_index_count(),
                    material: *object.material().key(),
                }
            };
            scene.set_capture_main_draws(
                self.scratch
                    .opaque_meta
                    .iter()
                    .zip(&self.scratch.opaque)
                    .map(owner),
                self.scratch
                    .cutout_meta
                    .iter()
                    .zip(&self.scratch.cutout)
                    .map(owner),
                self.scratch
                    .transparent_meta
                    .iter()
                    .zip(&self.scratch.transparent_ordered)
                    .map(owner),
            );
        }
        if crate::perf::enabled() && scene.and_then(CoreScene::capture_producer_index).is_some() {
            self.scratch.record_capture_draw_signatures();
        }

        let quads = std::mem::take(&mut self.pending_quads)
            .into_iter()
            .map(|draw| {
                let material = self
                    .component_factory
                    .try_get_or_create_material(&draw.material)?;
                Ok((draw, material))
            })
            .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
        let elapsed = scene
            .and_then(CoreScene::capture_elapsed)
            .unwrap_or_else(engine_elapsed);
        self.draw_frames[frame].set_elapsed_ms(elapsed.as_millis() as u64);
        let updated_vros = crate::perf::time("vulkan.render.ubo_update_total_ns", || {
            let main_preparer = scene
                .map(CoreScene::scene_preparer)
                .unwrap_or_else(|| Rc::new(crate::rendering::DefaultScenePreparer));
            self.draw_frames[frame].prepare_visible_with_quads(
                &self.scratch.visible_for_prepare,
                &self.scratch.shadow_for_prepare,
                &quads,
                &lighting.6,
                main_preparer.as_ref(),
            )
        })?;
        crate::perf::gauge("vulkan.render.updated_vros", updated_vros);
        self.draw_frames[frame]
            .untested_alpha_heads
            .extend_from_slice(&self.scratch.untested_alpha_heads);
        self.draw_frames[frame]
            .main_immediate_alpha
            .extend_from_slice(&self.scratch.main_immediate_alpha);
        self.draw_frames[frame]
            .mirror_untested_alpha_heads
            .extend_from_slice(&self.scratch.mirror_untested_alpha_heads);
        self.draw_frames[frame]
            .mirror_immediate_alpha
            .extend_from_slice(&self.scratch.mirror_immediate_alpha);
        self.draw_frames[frame].prepare_visibility_query(&self.device);

        let acquired = crate::perf::time("vulkan.render.acquire_ns", || {
            swapchain!().acquire_next_image(
                u64::MAX,
                self.frame_sync.image_available[frame],
                vk::Fence::default(),
            )
        });
        let (image_index, _) = match acquired {
            Ok(res) => res,
            Err(vk::Result::ERROR_SURFACE_LOST_KHR) => {
                self.drop_surface();
                return Ok(FrameOutcome::SurfaceUnavailable);
            }
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                log::info!("Swapchain out of date; recreating after resize");
                self.drop_swapchain();
                return Ok(FrameOutcome::SurfaceUnavailable);
            }
            Err(e) => return Err(e.into()),
        };
        self.interrupted_frame = Some(InterruptedFrame::Acquired);

        // If a previous in-flight frame is still using this swapchain
        // image's resources (command buffer / uniform buffer indexed
        // by `image_index`), block until that frame finishes before
        // re-recording. This is the per-image guard that lets us drive
        // `MAX_FRAMES_IN_FLIGHT` decoupled from the swapchain image
        // count.
        let prev_fence = self.images_in_flight[image_index as usize];
        if prev_fence != vk::Fence::null() {
            let _timer = crate::perf::timer("vulkan.render.image_fence_wait_ns");
            self.device.wait_for_fences(&[prev_fence], true, u64::MAX)?;
        }
        self.images_in_flight[image_index as usize] = self.frame_sync.fences[frame];

        // Build Per-frame Uniform Buffer (and mirrored planar reflection UBO
        // if a PAL5 water plane is visible). With no camera (scene-less imgui
        // frame), substitute identity matrices — the empty 3D pass doesn't
        // sample them anyway, but the UBO slot still needs valid data so
        // descriptor binding doesn't trip validation.
        let scene_extent = swapchain!().scene_extent();
        let plan_timer = crate::perf::timer("vulkan.render.view_plan_ns");
        let execution = self.prepare_view_plan(
            scene,
            crate::rendering::ViewPurpose::Main,
            camera,
            (scene_extent.width, scene_extent.height),
            crate::rendering::FrameClocks {
                elapsed_seconds: shader_time_seconds(elapsed),
                elapsed_ms: elapsed.as_millis() as u64,
                water_time,
            },
            Self::main_backend_capabilities(),
            shadow_data.map(|_| tile_size),
            self.custom_fullscreen_effect.clone(),
            color_visibility.as_ref().map(|probe| probe.center),
        );
        drop(plan_timer);

        let shadows_active = shadow_data.is_some() && execution.compiled.has_shadows();
        if crate::perf::enabled() {
            use super::frame_plan_compiler::CompiledPreSceneOp;
            crate::perf::gauge(
                "vulkan.render.reflection_before_shadows",
                u64::from(
                    shadows_active
                        && matches!(
                            execution.compiled.pre_scene_ops.first(),
                            Some(CompiledPreSceneOp::WaterReflection(_))
                        ),
                ),
            );
            crate::perf::count(
                "vulkan.render.shadow_draws",
                if shadows_active {
                    self.scratch
                        .shadow_casters
                        .iter()
                        .map(Vec::len)
                        .sum::<usize>() as u64
                } else {
                    0
                },
            );
        }
        let (ubo, water_reflection_ubo) = match camera {
            Some(cam) => {
                let view = Mat44::inversed(cam.transform().matrix());
                let proj = cam.projection_matrix();
                let time_s = shader_time_seconds(elapsed);
                let shadow_tuple =
                    shadow_data
                        .filter(|_| shadows_active)
                        .map(|(matrices, splits)| {
                            (
                                matrices,
                                splits,
                                [
                                    1.0,
                                    super::shadow_map::SHADOW_BIAS,
                                    1.0 / tile_size as f32,
                                    super::shadow_map::SHADOW_PCF_RADIUS,
                                ],
                            )
                        });
                let mut ubo = PerFrameUniformBuffer::new(&view, proj);
                ubo.set_lighting(lighting.0, &lighting.1);
                ubo.set_sun(lighting.2);
                ubo.set_custom_params(custom_frame_params);
                ubo.set_fog(lighting.3);
                if let Some(fog) = secondary_fog {
                    ubo.set_secondary_fog(fog);
                }
                ubo.set_custom_fog(lighting.8.0, lighting.8.1);
                ubo.set_emissive_scale(lighting.7);
                ubo.set_time(time_s);
                if let Some(seconds) = water_time {
                    ubo.set_water_time(seconds);
                }
                ubo.set_grass_lighting(lighting.9);
                if let Some(s) = shadow_tuple {
                    ubo.set_shadow(Some(s));
                    if projected.is_some() {
                        ubo.use_projected_shadow_regions();
                    }
                }

                let refl_ubo = self
                    .scratch
                    .primary_water
                    .zip(execution.water_reflection_policy)
                    .map(|((water_y, _is_harbor), policy)| {
                        let refl_view = super::water_reflection::mirrored_view_matrix(cam, water_y);
                        let refl_proj = if (policy.far_scale - 1.0).abs() > 1e-4 {
                            cam.projection_with_far(cam.far_clip() * policy.far_scale)
                        } else {
                            *proj
                        };
                        let mut r = PerFrameUniformBuffer::new(&refl_view, &refl_proj);
                        r.set_lighting(lighting.0, &lighting.1);
                        r.set_sun(lighting.2);
                        r.set_custom_params(custom_frame_params);
                        r.set_reflection_fog(
                            lighting.3,
                            secondary_fog,
                            policy.use_secondary_world_fog,
                        );
                        r.set_custom_fog(lighting.8.0, lighting.8.1);
                        r.set_emissive_scale(lighting.7);
                        r.set_time(time_s);
                        r.set_grass_lighting(lighting.9);
                        // Only sample directional shadows in reflection when the policy
                        // requests it and a full cascade set was rendered before the pass.
                        if policy.sample_shadows
                            && execution.compiled.water_reflection_shadows_ready
                            && let Some(s) = shadow_tuple
                        {
                            r.set_shadow(Some(s));
                            if projected.is_some() {
                                r.use_projected_shadow_regions();
                            }
                        }
                        if let Some(clip_y) = policy.world_clip_y {
                            r.set_harbor_reflection_world_clip(clip_y);
                        }
                        let sky = policy.use_sky_camera.then(|| {
                            PerFrameUniformBuffer::for_harbor_reflection_sky(
                                &refl_view,
                                proj,
                                cam.near_clip(),
                            )
                        });
                        let sun =
                            if policy.use_sun_camera && !self.scratch.reflection_sun.is_empty() {
                                super::water_reflection::water_sun_reflection_view(
                                    &refl_view,
                                    cam.transform().position(),
                                    water_y,
                                    scene.and_then(|s| s.lighting().fixed_sun_position),
                                )
                                .map(|view| PerFrameUniformBuffer::new(&view, &refl_proj))
                            } else {
                                None
                            };
                        super::water_reflection::ReflectionCameras {
                            world: r,
                            sky,
                            sun,
                            harbor: policy.use_harbor_target,
                            half_size_planar: !policy.use_harbor_target
                                && scene.is_some_and(|s| {
                                    s.scene_preparer().use_half_size_planar_reflection()
                                }),
                        }
                    });

                (ubo, refl_ubo)
            }
            None => {
                let identity = Mat44::new_identity();
                (PerFrameUniformBuffer::new(&identity, &identity), None)
            }
        };

        let reflection_lists = super::water_reflection::ReflectionDrawLists {
            sky: &self.scratch.reflection_sky,
            opaque: &self.scratch.reflection_opaque,
            cutout: &self.scratch.reflection_cutout,
            sun: &self.scratch.reflection_sun,
            only: &self.scratch.reflection_only,
            deferred_skin: &self.scratch.reflection_deferred_skin,
        };
        let pal4_shadows = scene.and_then(crate::rendering::Pal4WorldShadow::for_scene);
        let pal4_world_to_clip = pal4_shadows
            .as_ref()
            .filter(|shadows| !shadows.is_empty())
            .and(camera)
            .map(|camera| {
                Mat44::multiplied(
                    camera.projection_matrix(),
                    &Mat44::inversed(camera.transform().matrix()),
                )
            });
        let record_timer = crate::perf::timer("vulkan.render.record_ns");
        let mut planar_draw_capture = capture_scene.map(|_| Vec::new());
        let (command_buffer, color_visibility_recorded) = swapchain!().record_command_buffers(
            image_index as usize,
            &self.scratch.opaque,
            &self.scratch.cutout,
            &self.scratch.transparent_ordered,
            &execution.main_draws,
            &execution.compiled,
            &self.scratch.shadow_casters,
            &self.draw_frames[frame],
            viewport,
            ui_frame,
            shadow_data.filter(|_| shadows_active).map(|_| tile_size),
            lighting.5,
            water_reflection_ubo.as_ref(),
            &reflection_lists,
            &ubo,
            color_visibility.as_ref(),
            camera.zip(lighting.11),
            pal4_shadows
                .as_deref()
                .map(Vec::as_slice)
                .zip(pal4_world_to_clip.as_ref()),
            self.frame_timestamps[frame].as_mut(),
            planar_draw_capture.as_mut(),
        )?;
        drop(record_timer);

        swapchain!().update_ubo(image_index as usize, std::slice::from_ref(&ubo))?;

        // Submit commands
        {
            let _timer = crate::perf::timer("vulkan.render.submit_ns");
            let commands = [command_buffer];

            let wait_semaphores = [self.frame_sync.image_available[frame]];
            let stage_mask = [vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT];

            let signal_semaphores = [self.present_semaphores.handles[image_index as usize]];
            let submit_info = vk::SubmitInfo::default()
                .wait_semaphores(&wait_semaphores)
                .wait_dst_stage_mask(&stage_mask)
                .command_buffers(&commands)
                .signal_semaphores(&signal_semaphores);

            // Reset the fence immediately before re-using it as the
            // submit's completion fence. Doing it here (rather than at
            // the top of the function next to `wait_for_fences`) keeps
            // the fence in the signaled state on every error path that
            // returns before reaching this submit, so we don't deadlock
            // a future frame that waits on an unsignaled fence.
            self.device.reset_fences(&[self.frame_sync.fences[frame]])?;
            #[cfg(test)]
            if std::mem::take(&mut self.fail_submit_once) {
                return Err(vk::Result::ERROR_OUT_OF_HOST_MEMORY.into());
            }
            self.device
                .queue_submit(self.queue, &[submit_info], self.frame_sync.fences[frame])?;
            self.interrupted_frame = Some(InterruptedFrame::Submitted);
            self.draw_frames[frame].commit_uv_draws();
            self.draw_frames[frame].mark_visibility_submitted();
            if let Some(timestamps) = &mut self.frame_timestamps[frame] {
                timestamps.mark_submitted();
            }
            if color_visibility_recorded && let Some(probe) = color_visibility {
                self.draw_frames[frame].mark_color_visibility_submitted(probe.result);
            }
        }

        if let Some((scene, draws)) = capture_scene.zip(planar_draw_capture) {
            let owners = entities.capture_draw_sources(draws.iter().map(|draw| &draw.object));
            scene.set_capture_planar_draws(draws.into_iter().zip(owners).map(|(draw, owner)| {
                owner.map(|(entity, object_index)| crate::scene::PlanarDrawCapture {
                    entity,
                    object_index,
                    list: draw.list,
                    index_count: draw.index_count,
                    material_blend: draw.blend,
                    material_depth: draw.depth,
                    split_tail: draw.split_tail,
                })
            }));
        }

        // Present
        {
            let _timer = crate::perf::timer("vulkan.render.present_ns");
            let wait_semaphores = [self.present_semaphores.handles[image_index as usize]];
            let ret = swapchain!().present(image_index, self.queue, &wait_semaphores);

            match ret {
                Ok(false) => {
                    // Track the just-presented image so capture_last_frame
                    // can read it back. We deliberately don't update on
                    // suboptimal (Ok(true)) / out-of-date errors below
                    // because the swapchain is about to be dropped.
                    self.last_presented_image_index = Some(image_index);
                }
                Ok(true) => self.drop_swapchain(),
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    self.recover_interrupted_frame()?;
                    return Ok(FrameOutcome::SurfaceUnavailable);
                }
                Err(vk::Result::ERROR_SURFACE_LOST_KHR) => {
                    self.recover_interrupted_frame()?;
                    self.drop_surface();
                    return Ok(FrameOutcome::SurfaceUnavailable);
                }
                Err(x) => return Err(Box::new(x) as Box<dyn Error>),
            };
        }
        self.interrupted_frame = None;

        // Advance to the next in-flight slot. The previous slot's GPU
        // work proceeds asynchronously; we no longer block on it via
        // `device.wait_idle()` — the per-frame fence + per-image guard
        // above is what keeps re-use of command buffers / uniform
        // buffers safe.
        self.current_frame = (self.current_frame + 1) % MAX_FRAMES_IN_FLIGHT;

        Ok(FrameOutcome::Presented)
    }

    fn recover_interrupted_frame(&mut self) -> Result<(), vk::Result> {
        let Some(interrupted) = self.interrupted_frame else {
            return Ok(());
        };
        let frame = self.current_frame;
        if matches!(interrupted, InterruptedFrame::Acquired) {
            // Consume the WSI acquire signal even when no draw was submitted.
            let wait = [self.frame_sync.image_available[frame]];
            let stages = [vk::PipelineStageFlags::TOP_OF_PIPE];
            let drain = vk::SubmitInfo::default()
                .wait_semaphores(&wait)
                .wait_dst_stage_mask(&stages);
            self.device
                .queue_submit(self.queue, &[drain], vk::Fence::null())?;
            self.interrupted_frame = Some(InterruptedFrame::Submitted);
        }
        unsafe { self.device.vk_device().device_wait_idle()? };
        self.swapchain = None;
        self.last_presented_image_index = None;
        let fence = self.device.create_fence(true)?;
        self.device.destroy_fence(self.frame_sync.fences[frame]);
        self.frame_sync.fences[frame] = fence;
        self.images_in_flight.clear();
        self.interrupted_frame = None;
        Ok(())
    }

    fn drop_swapchain(&mut self) {
        let _ = unsafe { self.device.vk_device().device_wait_idle() };
        self.swapchain = None;
        // Indices into the old swapchain's image vec are meaningless
        // for the next one; clear so capture_last_frame doesn't try to
        // read a stale slot.
        self.last_presented_image_index = None;
    }

    fn get_capabilities(&self) -> ash::prelude::VkResult<vk::SurfaceCapabilitiesKHR> {
        let surface = self.surface.ok_or(vk::Result::ERROR_SURFACE_LOST_KHR)?;
        unsafe {
            self.surface_entry
                .get_physical_device_surface_capabilities(self.physical_device, surface)
        }
    }
}

impl Drop for VulkanRenderingEngine {
    fn drop(&mut self) {
        let _ = self.recover_interrupted_frame();
        self.drop_surface();
        self.descriptor_manager = None;
        self.dub_manager = None;
        self.allocator = None;
        if let (Some(debug_callback), Some(debug_entry)) = (self.debug_callback, &self.debug_entry)
        {
            unsafe {
                debug_entry.destroy_debug_utils_messenger(debug_callback, None);
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod lifecycle_tests {
    use super::*;
    use crate::{
        radiance::UiManager,
        rendering::{
            CullMode, RenderingEngineOptions, SceneScaleMode, SimpleMaterialDef,
            TEXTURED_NO_LIGHT_PROGRAM, VertexBuffer, VertexComponents,
        },
        scene::{CoreEntity, IEntityExt},
    };
    use winit::{event_loop::EventLoop, platform::x11::EventLoopBuilderExtX11};

    #[test]
    #[ignore = "requires X11 and a Vulkan device"]
    fn failed_submit_after_acquire_recovers_without_advancing_draw_clocks() {
        let event_loop = EventLoop::builder()
            .with_x11()
            .with_any_thread(true)
            .build()
            .unwrap();
        #[allow(deprecated)]
        let window = event_loop
            .create_window(
                Window::default_attributes()
                    .with_inner_size(winit::dpi::PhysicalSize::new(64, 64))
                    .with_visible(false),
            )
            .unwrap();
        let context = UiManager::new_headless().imgui_context();
        context.context_mut().io_mut().display_size = [64., 64.];
        let mut engine = VulkanRenderingEngine::new(
            &window,
            &context,
            RenderingEngineOptions {
                scene_scale_mode: SceneScaleMode::Logical,
                logical_extent: Some((32, 32)),
                ..Default::default()
            },
        )
        .unwrap();
        let scene = CoreScene::create();
        scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(0., 0., 20.))
            .look_at(&Vec3::new(0., 0., 0.));
        let entity = CoreEntity::create("draw clock".into(), true);
        scene.add_entity(entity.clone());
        let material = SimpleMaterialDef::create_with_image(
            "test.draw_clock",
            Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4]))),
        )
        .with_cull(CullMode::None);
        let mut vertices = VertexBuffer::new(TEXTURED_NO_LIGHT_PROGRAM.vertex_components, 3);
        for (index, position) in [[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]]
            .into_iter()
            .enumerate()
        {
            vertices.set_component(index, VertexComponents::POSITION, |p: &mut [f32; 3]| {
                *p = position;
            });
        }
        let factory = engine.component_factory();
        let mesh = factory.create_render_object(vertices, vec![0, 1, 2], &material, false);
        mesh.as_dyn().reset_uv_draw_clock();
        let clock_owner = mesh.as_vulkan().unwrap().material_rc().clone();
        entity.set_rendering_component(Some(Rc::new(
            factory.create_rendering_component(vec![mesh]),
        )));
        scene.update(0.);

        let render = |engine: &mut VulkanRenderingEngine| {
            engine.begin_frame();
            scene
                .camera_mut()
                .update_viewport_extent(engine.view_extent());
            let viewport = scene.camera().viewport();
            engine.render(
                Some(scene.clone()),
                viewport,
                context.draw_ui(1. / 60., |_| {}),
            );
            engine.frame_outcome()
        };

        assert_eq!(engine.confirmed_scene_extent(), Some((32, 32)));
        assert_eq!(render(&mut engine), Some(FrameOutcome::Presented));
        let captured = engine.capture_last_frame().unwrap();
        assert_eq!((captured.width, captured.height), (64, 64));
        assert_eq!(clock_owner.advance_uv_draw_clock(0.25), Some(0.25));
        engine.fail_submit_once = true;
        assert_eq!(render(&mut engine), Some(FrameOutcome::Failed));
        assert!(engine.capture_last_frame().is_none());
        assert_eq!(clock_owner.advance_uv_draw_clock(0.25), None);
        engine.notify_resized((24, 24));
        assert_eq!(render(&mut engine), Some(FrameOutcome::TargetRecreated));
        assert_eq!(engine.confirmed_scene_extent(), Some((24, 24)));
        assert_eq!(clock_owner.advance_uv_draw_clock(0.25), None);
        for _ in 0..=MAX_FRAMES_IN_FLIGHT {
            assert_eq!(render(&mut engine), Some(FrameOutcome::Presented));
            assert!(clock_owner.advance_uv_draw_clock(0.25).is_some());
        }
    }
}
