use super::descriptor_managers::DescriptorManager;
use super::helpers;
use super::imgui::ImguiRenderer;
use super::shadow_map::ShadowMap;
use super::swapchain::SwapChain;
use super::{adhoc_command_runner::AdhocCommandRunner, device::Device};
use super::{creation_helpers, instance::Instance};
use super::{
    factory::VulkanComponentFactory,
    uniform_buffers::{DynamicUniformBufferManager, PerFrameUniformBuffer},
};
use crate::comdef::{IEntity, IScene, ISceneExt};
use crate::math::{Mat44, Vec3};
use crate::scene::{Camera, CoreScene, SceneLightShading, Viewport};
use crate::{
    imgui::{ImguiContext, ImguiFrame},
    rendering::{ComponentFactory, RenderingEngine, Window},
};
use ash::ext::debug_utils::Instance as DebugUtils;
use ash::{Entry, vk};
use crosscom::ComRc;

use std::ptr;
use std::rc::Rc;
use std::sync::Arc;
use std::{cell::RefCell, error::Error};

/// Maximum number of frames the CPU is allowed to record ahead of the
/// GPU. Each frame owns its own semaphores + fence; `current_frame`
/// cycles through `[0, MAX_FRAMES_IN_FLIGHT)`. This is independent of
/// the swapchain image count — the two are tied together with the
/// per-image `images_in_flight` map so a slow swapchain doesn't let two
/// in-flight CPU frames write to the same image's command buffer.
pub const MAX_FRAMES_IN_FLIGHT: usize = 2;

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

fn shader_time_seconds(elapsed: std::time::Duration) -> f32 {
    // Wrap at 3600s: well within f32 precision and a multiple of common wind
    // periods, so the looping animation has no visible discontinuity.
    (elapsed.as_secs_f64() % 3600.0) as f32
}

/// Snapshot of a scene's lighting environment in the shape the per-frame UBO
/// consumes: flat ambient color, point lights as
/// `(position, color, [inner, outer])`, an optional directional sun as
/// `(direction-toward-sun, color)`, and optional linear fog as
/// `(color, start, end)` (view-space depths). Authored PAL3 lights are kept
/// separately, without the per-frame UBO cap, for per-draw selection, followed
/// by the scene's PAL3 emissive factor.
type SceneLightsSnapshot = (
    [f32; 3],
    Vec<([f32; 3], [f32; 3], [f32; 2])>,
    Option<([f32; 3], [f32; 3])>,
    Option<([f32; 3], f32, f32)>,
    bool,
    Option<crate::scene::Bloom>,
    Vec<SceneLightShading>,
    f32,
    Option<crate::scene::Pal3Fog>,
    Option<([f32; 3], f32)>,
    Option<crate::scene::ProjectedSunShadows>,
    Option<(Vec3, f32)>,
);

pub struct VulkanRenderingEngine {
    entry: Rc<Entry>,
    instance: Rc<Instance>,
    physical_device: vk::PhysicalDevice,
    device: Rc<Device>,
    allocator: Option<Rc<vk_mem::Allocator>>,
    surface: Option<vk::SurfaceKHR>,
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
    pending_quads: Vec<crate::rendering::Pal3QuadDraw>,
    pending_color_visibility: Option<super::color_visibility::ColorVisibilityRequest>,
    pal3_screen_effect: bool,
    pal3_screen_seed: u32,
    adhoc_command_runner: Rc<AdhocCommandRunner>,

    /// Directional shadow map, allocated once and shared with the swapchain.
    /// Resolution-independent, so it survives swapchain recreation.
    shadow_map: Rc<ShadowMap>,

    surface_entry: ash::khr::surface::Instance,
    debug_entry: ash::ext::debug_utils::Instance,

    /// Logical scene-pass extent in pixels when
    /// `SceneScaleMode::Logical` is configured at construction.
    /// `None` for Native mode (the default). Stored so swapchain
    /// recreation reuses the same value without re-querying the host
    /// window.
    logical_extent: Option<vk::Extent2D>,

    /// Per-in-flight-frame semaphores signaled by `acquire_next_image`
    /// (consumed by the matching submit's `wait_semaphores`).
    image_available_semaphores: [vk::Semaphore; MAX_FRAMES_IN_FLIGHT],
    /// Per-in-flight-frame semaphores signaled by the main submit
    /// (consumed by `present`).
    render_finished_semaphores: [vk::Semaphore; MAX_FRAMES_IN_FLIGHT],
    /// Per-in-flight-frame submit fences. Created in the signaled
    /// state so the very first frame's `wait_for_fences` returns
    /// immediately.
    in_flight_fences: [vk::Fence; MAX_FRAMES_IN_FLIGHT],
    /// Swapchain-image-indexed fence map. Tracks which `in_flight_fence`
    /// (if any) currently owns each swapchain image's resources, so
    /// that when the CPU wraps around and tries to record the same
    /// image again it can wait on the right fence first. Initialized
    /// to `vk::Fence::null()`.
    images_in_flight: Vec<vk::Fence>,
    /// Index of the current in-flight frame (advances mod
    /// `MAX_FRAMES_IN_FLIGHT` after each successful submit).
    current_frame: usize,

    /// Render-finished semaphores from offscreen target submissions that
    /// the next swapchain submit must wait on before sampling. Populated
    /// by `render_scene_to_target`, drained by `render`.
    pending_offscreen_waits: Vec<vk::Semaphore>,

    /// Swapchain image index that was most recently `present`ed. `None`
    /// until the first successful present — read by `capture_last_frame`
    /// to know which swapchain image holds the user-visible pixels. Reset
    /// on swapchain drop (the new swapchain's image indexing is fresh).
    last_presented_image_index: Option<u32>,

    scratch: super::culling::FrameScratch,
}

impl RenderingEngine for VulkanRenderingEngine {
    fn set_pal3_screen_effect(&mut self, enabled: bool) {
        self.pal3_screen_effect = enabled;
    }

    fn submit_quads(
        &mut self,
        draws: Vec<crate::rendering::Pal3QuadDraw>,
    ) -> Result<(), Vec<crate::rendering::Pal3QuadDraw>> {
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
        if self.surface.is_none() {
            self.pending_quads.clear();
            self.drain_pending_offscreen();
            return;
        }
        if self.swapchain.is_none() {
            self.pending_quads.clear();
            self.drain_pending_offscreen();
            self.recreate_swapchain().unwrap();
            return;
        }

        // No scene on the stack: still record + present so imgui from
        // pure-script directors reaches the swapchain. We pass an empty
        // entity list and a default camera; record_command_buffers handles
        // the empty 3D pass (just clears) and the imgui pass is independent.
        let (entities, camera) = match scene.as_ref() {
            Some(s) => {
                let entities =
                    crate::perf::time("vulkan.render.collect_visible_entities_total_ns", || {
                        s.visible_entities()
                    });
                (entities, Some(s.camera()))
            }
            None => (Vec::new(), None),
        };
        let lighting = match scene.as_ref() {
            Some(s) => Self::collect_scene_lights(s),
            None => SceneLightsSnapshot::default(),
        };
        let water_time = scene
            .as_ref()
            .and_then(|s| s.inner::<CoreScene>().water_time());
        let pal5_static_gloss_lift = scene
            .as_ref()
            .and_then(|s| s.lighting().pal5_static_gloss_lift);
        let pal5_shadowed_world_fog = scene
            .as_ref()
            .and_then(|s| s.lighting().pal5_shadowed_world_fog);
        crate::perf::gauge("vulkan.render.visible_entities", entities.len() as u64);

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
                entities,
                lighting,
                water_time,
                pal5_static_gloss_lift,
                pal5_shadowed_world_fog,
                scene.as_ref().map(|s| s.inner::<CoreScene>()),
                viewport,
                ui_frame,
            )
        });
        if let Err(err) = result {
            println!("{}", err);
        }
    }

    fn view_extent(&self) -> (u32, u32) {
        // In Logical mode the camera viewport / aspect must derive
        // from the offscreen scene target, not the (HiDPI) swapchain.
        if let Some(ext) = self.logical_extent.as_ref() {
            return (ext.width, ext.height);
        }
        (
            self.get_capabilities().unwrap().current_extent.width,
            self.get_capabilities().unwrap().current_extent.height,
        )
    }

    fn confirmed_scene_extent(&self) -> Option<(u32, u32)> {
        let ext = self.swapchain.as_ref()?.scene_extent();
        (ext.width > 0 && ext.height > 0).then_some((ext.width, ext.height))
    }

    fn component_factory(&self) -> Rc<dyn ComponentFactory> {
        self.component_factory.as_component_factory()
    }

    fn notify_resized(&mut self, logical_size: (u32, u32)) {
        // Nothing to rebuild without a surface, and ignore zero-size
        // (minimized) windows — the next non-zero resize will retrigger
        // us, and recreating a zero-extent target would just fail.
        if self.surface.is_none() || logical_size.0 == 0 || logical_size.1 == 0 {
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
        self.drop_swapchain();
    }

    fn begin_frame(&mut self) {
        self.pending_quads.clear();
        self.pending_color_visibility = None;
    }

    fn end_frame(&mut self) {
        self.pending_quads.clear();
        self.pending_color_visibility = None;
    }

    fn render_scene_to_target(
        &mut self,
        scene: ComRc<IScene>,
        target: &mut dyn crate::rendering::RenderTarget,
    ) {
        let target = match target.as_vulkan_mut() {
            Some(t) => t,
            None => {
                log::warn!("render_scene_to_target: target is not a VulkanRenderTarget");
                return;
            }
        };
        self.submit_offscreen(
            scene,
            target,
            true,
            crate::rendering::ViewPurpose::OffscreenTarget,
        );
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
        if !self.submit_offscreen(
            scene,
            &mut target,
            false,
            crate::rendering::ViewPurpose::Capture,
        ) {
            return None;
        }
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

    fn build_render_candidates(&self) -> Vec<crate::rendering::RenderCandidate> {
        let mut candidates = Vec::with_capacity(
            self.scratch.opaque.len()
                + self.scratch.cutout.len()
                + self.scratch.transparent_ordered.len(),
        );
        for (idx, obj) in self
            .scratch
            .opaque
            .iter()
            .chain(self.scratch.cutout.iter())
            .chain(self.scratch.transparent_ordered.iter())
            .enumerate()
        {
            let mat = obj.material();
            let key = mat.key();
            candidates.push(crate::rendering::RenderCandidate {
                candidate_index: idx,
                entity_index: idx,
                object_index: 0,
                program: key.program,
                blend: key.blend,
                depth: key.depth,
                cull: key.cull,
                casts_shadow: mat.params().casts_shadow,
                world_bounds: None,
                camera_distance_sq: 0.0,
            });
        }
        candidates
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
        pal3_screen_effect: Option<u32>,
        color_visibility_probe: Option<[f32; 2]>,
    ) -> crate::rendering::PreparedView {
        use crate::rendering::{DefaultScenePreparer, DrawListKind, ScenePrepareContext, ScenePreparer};

        let default_lighting = crate::scene::SceneLighting::default();
        let lighting_ref = scene.map(|s| s.lighting());
        let lighting = lighting_ref.as_deref().unwrap_or(&default_lighting);
        let candidates = self.build_render_candidates();
        let shadow_cascade_counts: Vec<usize> = self
            .scratch
            .shadow_casters
            .iter()
            .map(Vec::len)
            .collect();
        let has_harbor_refraction = self.scratch.primary_water.is_some()
            && self
                .scratch
                .transparent_ordered
                .iter()
                .any(|obj| super::water_reflection::uses_harbor_refraction(obj));

        let ctx = ScenePrepareContext {
            view_purpose,
            camera,
            viewport_extent,
            clocks,
            capabilities,
            candidates: &candidates,
            lighting,
            opaque_count: self.scratch.opaque.len(),
            cutout_count: self.scratch.cutout.len(),
            transparent_count: self.scratch.transparent_ordered.len(),
            shadow_cascade_counts: &shadow_cascade_counts,
            reflection_sun_count: self.scratch.reflection_sun.len(),
            reflection_only_count: self.scratch.reflection_only.len(),
            primary_water: self.scratch.primary_water,
            has_harbor_refraction,
            pal3_screen_effect,
            color_visibility_probe,
            shadow_tile_size,
        };

        let preparer = scene
            .map(CoreScene::scene_preparer)
            .unwrap_or_else(|| Rc::new(DefaultScenePreparer));
        let prepared = preparer.prepare_view(&ctx);

        let main_len = prepared
            .custom_draws
            .as_ref()
            .map_or(candidates.len(), Vec::len);
        let validate_list_len = |list: DrawListKind| match list {
            DrawListKind::Main => main_len,
            DrawListKind::ShadowCascade(c) => {
                shadow_cascade_counts.get(c as usize).copied().unwrap_or(0)
            }
            DrawListKind::Reflection => self.scratch.opaque.len(),
            DrawListKind::ReflectionSun => self.scratch.reflection_sun.len(),
            DrawListKind::ReflectionOnly => self.scratch.reflection_only.len(),
        };

        if let Err(err) = prepared.plan.validate(&capabilities, validate_list_len) {
            log::error!(
                "ScenePreparer emitted invalid FramePlan for {view_purpose:?}: {err}; falling back to DefaultScenePreparer"
            );
            return DefaultScenePreparer.prepare_view(&ctx);
        }
        prepared
    }

    fn submit_offscreen(
        &mut self,
        scene: ComRc<IScene>,
        target: &mut super::render_target::VulkanRenderTarget,
        present_dependency: bool,
        view_purpose: crate::rendering::ViewPurpose,
    ) -> bool {
        if self.swapchain.is_none() {
            // No swapchain yet means no command pool / pipeline cache
            // wired up; defer until the first `render` call recreates
            // the swapchain. The script-level previewer will retry on
            // the next frame.
            return false;
        }

        let target_fence = target.vk_in_flight_fence();
        if let Err(e) = self.device.wait_for_fences(&[target_fence], true, u64::MAX) {
            log::warn!("offscreen fence wait failed: {:?}", e);
            return false;
        }
        scene.inner::<CoreScene>().sync_deferred_frames();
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
        self.scratch.bucketize_visible(
            &entities,
            &scene.camera(),
            scene.camera_distance_opt_enabled(),
            None,
            scene.inner::<CoreScene>().bsp_visibility().as_ref(),
            scene.lighting().pal5_water_reflection_far_scale,
            scene.lighting().pal5_water_reflection_scope,
        );
        let (
            ambient,
            gpu_lights,
            sun,
            fog,
            _,
            _,
            pal3_lights,
            pal3_emissive_factor,
            pal3_fog,
            grass_lighting,
            _,
            _,
        ) = Self::collect_scene_lights(&scene);
        let elapsed = engine_elapsed();
        target
            .draw_frame_mut()
            .set_elapsed_ms(elapsed.as_millis() as u64);
        target.draw_frame_mut().prepare_visible_with_quads(
            &self.scratch.visible_for_prepare,
            &[],
            &[],
            &pal3_lights,
        );

        // Update target's per-frame UBO with the scene's camera + lights.
        let mut ubo = PerFrameUniformBuffer::new(&camera_view, &camera_proj);
        ubo.set_lighting(ambient, &gpu_lights);
        ubo.set_sun(sun);
        ubo.set_pal5_prelit_colors(scene.lighting().pal5_prelit_colors);
        ubo.set_pal5_unshadowed(scene.lighting().pal5_unshadowed);
        ubo.set_fog(fog);
        ubo.set_pal3_fog(pal3_fog);
        ubo.set_pal3_emissive_factor(pal3_emissive_factor);
        ubo.set_time(shader_time_seconds(elapsed));
        ubo.set_grass_lighting(grass_lighting);
        target.uniform_buffer_mut().copy_memory_from(&[ubo]);

        // Prepare offscreen / capture view through the scene's ScenePreparer + FramePlan.
        let target_extent = target.vk_extent();
        let clocks = crate::rendering::FrameClocks {
            elapsed_seconds: shader_time_seconds(elapsed),
            elapsed_ms: elapsed.as_millis() as u64,
            water_time: scene.inner::<CoreScene>().water_time(),
        };
        let prepared = {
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
        let default_draws: Vec<_> = self
            .scratch
            .opaque
            .iter()
            .chain(self.scratch.cutout.iter())
            .chain(self.scratch.transparent_ordered.iter())
            .cloned()
            .collect();
        let resolved_draws: Vec<_> = match prepared.custom_draws.as_ref() {
            Some(custom) => custom
                .iter()
                .filter_map(|draw| default_draws.get(draw.candidate_index).cloned())
                .collect(),
            None => default_draws,
        };

        // Record + submit the offscreen pass.
        let target_cmd = target.vk_command_buffer();
        let target_fb = target.vk_framebuffer();
        let target_descriptor = target.per_frame_descriptor_set();
        let target_semaphore = target.vk_render_finished_semaphore();
        let clear_color = target.clear_color();
        let (pipelines, draw_frame) = target.draw_resources();

        let swapchain = self.swapchain.as_mut().unwrap();
        if let Err(e) = swapchain.record_to_external_framebuffer(
            target_cmd,
            pipelines,
            target_fb,
            target_extent,
            target_descriptor,
            clear_color,
            &resolved_draws,
            &prepared.plan,
            draw_frame,
        ) {
            // Fence is still signaled (we never reset it), so the next
            // frame's `wait_for_fences` won't deadlock.
            log::warn!("offscreen record failed: {:?}", e);
            return false;
        }

        let signal = present_dependency.then_some(target_semaphore);
        let commands = [target_cmd];
        let submit = vk::SubmitInfo::default()
            .command_buffers(&commands)
            .signal_semaphores(signal.as_slice());
        // Reset the fence only now that we're certain to submit, so every
        // early-return path above leaves it signaled.
        if let Err(e) = self.device.reset_fences(&[target_fence]) {
            log::warn!("offscreen fence reset failed: {:?}", e);
            return false;
        }
        if let Err(e) = self
            .device
            .queue_submit(self.queue, &[submit], target_fence)
        {
            log::warn!("offscreen submit failed: {:?}", e);
            return false;
        }

        if present_dependency {
            self.pending_offscreen_waits.push(target_semaphore);
        }
        true
    }

    pub fn new(
        window: &Window,
        imgui_context: &ImguiContext,
        options: crate::rendering::RenderingEngineOptions,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        #[cfg(ios)]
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
        #[cfg(not(ios))]
        let entry = unsafe { Rc::new(Entry::load().unwrap()) };
        let instance = Rc::new(Instance::new(entry.clone()));
        let physical_device = creation_helpers::get_physical_device(&instance.vk_instance())?;

        let surface_entry =
            ash::khr::surface::Instance::new(entry.as_ref(), &instance.vk_instance());
        let surface =
            creation_helpers::create_surface(entry.as_ref(), &instance.vk_instance(), &window)?;

        let graphics_queue_family_index = creation_helpers::get_graphics_queue_family_index(
            &instance.vk_instance(),
            physical_device,
            &surface_entry,
            surface,
        )?;

        let device = Rc::new(Device::new_with_cache_namespace(
            instance.clone(),
            physical_device,
            graphics_queue_family_index,
            options.pipeline_cache_namespace,
        ));

        let allocator = Rc::new({
            let create_info = vk_mem::AllocatorCreateInfo::new(
                instance.vk_instance(),
                device.vk_device(),
                physical_device,
            );

            unsafe { vk_mem::Allocator::new(create_info).unwrap() }
        });

        let format =
            creation_helpers::get_surface_format(physical_device, &surface_entry, surface)?;
        let present_mode =
            creation_helpers::get_present_mode(physical_device, &surface_entry, surface)?;
        let capabilities = unsafe {
            surface_entry.get_physical_device_surface_capabilities(physical_device, surface)?
        };

        let queue = device.get_device_queue(graphics_queue_family_index, 0);
        let command_pool = {
            let create_info = vk::CommandPoolCreateInfo::default()
                .flags(
                    vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER
                        | vk::CommandPoolCreateFlags::TRANSIENT,
                )
                .queue_family_index(graphics_queue_family_index);
            device.create_command_pool(&create_info)?
        };

        let adhoc_command_runner =
            Rc::new(AdhocCommandRunner::new(device.clone(), command_pool, queue));
        let descriptor_manager = Rc::new(
            DescriptorManager::new(
                device.clone(),
                &instance,
                physical_device,
                &allocator,
                &adhoc_command_runner,
            )
            .unwrap(),
        );
        let min_uniform_buffer_alignment = instance
            .get_physical_device_properties(physical_device)
            .limits
            .min_uniform_buffer_offset_alignment;
        let dub_manager = Arc::new(DynamicUniformBufferManager::new(
            min_uniform_buffer_alignment,
        ));

        let shadow_map = Rc::new(
            ShadowMap::new(device.clone(), &instance, physical_device, &allocator).unwrap(),
        );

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
        )
        .unwrap();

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
        )));

        swapchain.set_imgui(imgui.clone());

        let semaphore_create_info = vk::SemaphoreCreateInfo::default();
        let image_available_semaphores = {
            let mut sems = [vk::Semaphore::null(); MAX_FRAMES_IN_FLIGHT];
            for s in sems.iter_mut() {
                *s = device.create_semaphore(&semaphore_create_info)?;
            }
            sems
        };
        let render_finished_semaphores = {
            let mut sems = [vk::Semaphore::null(); MAX_FRAMES_IN_FLIGHT];
            for s in sems.iter_mut() {
                *s = device.create_semaphore(&semaphore_create_info)?;
            }
            sems
        };
        let in_flight_fences = {
            let mut fences = [vk::Fence::null(); MAX_FRAMES_IN_FLIGHT];
            for f in fences.iter_mut() {
                *f = device.create_fence(true)?;
            }
            fences
        };
        let images_in_flight = vec![vk::Fence::null(); swapchain.images_len()];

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

        // DEBUG INFO
        let debug_entry = DebugUtils::new(entry.as_ref(), &instance.vk_instance());
        let debug_callback = {
            if !cfg!(any(target_os = "android", target_os = "ios")) {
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

        let draw_frames = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|_| {
                super::draw_frame::DrawFrame::new(&allocator, &descriptor_manager, &dub_manager)
            })
            .collect();
        let vulkan = Self {
            entry,
            instance,
            physical_device,
            device,
            allocator: Some(allocator),
            surface: Some(surface),
            format,
            present_mode,
            queue,
            command_pool,
            swapchain: Some(swapchain),
            debug_callback,
            descriptor_manager: Some(descriptor_manager),
            dub_manager: Some(dub_manager),
            draw_frames,
            pending_quads: Vec::new(),
            pending_color_visibility: None,
            pal3_screen_effect: false,
            // Both originals seed the bump map once with WinMM timeGetTime at graphics init.
            pal3_screen_seed: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_else(|error| error.duration())
                .as_millis() as u32,
            adhoc_command_runner,
            shadow_map,
            component_factory,
            surface_entry,
            debug_entry,
            image_available_semaphores,
            render_finished_semaphores,
            in_flight_fences,
            images_in_flight,
            current_frame: 0,
            imgui,
            pending_offscreen_waits: Vec::new(),
            last_presented_image_index: None,
            scratch: super::culling::FrameScratch::new(),
            logical_extent,
        };

        return Ok(vulkan);
    }

    pub fn allocator(&self) -> &Rc<vk_mem::Allocator> {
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
        self.surface = None;
        self.drop_swapchain();
    }

    pub fn recreate_surface(&mut self, window: &Window) -> Result<(), Box<dyn Error>> {
        self.device.wait_idle();
        if self.surface.is_none() {
            let surface = creation_helpers::create_surface(
                self.entry.as_ref(),
                &self.instance.vk_instance(),
                &window,
            )?;

            self.surface = Some(surface);
            self.recreate_swapchain().unwrap();
        }

        Ok(())
    }

    fn recreate_swapchain(&mut self) -> Result<(), Box<dyn Error>> {
        self.device.wait_idle();

        self.swapchain = None;
        let capabilities = self.get_capabilities()?;
        let mut swapchain = SwapChain::new(
            &self.instance,
            self.device.clone(),
            self.allocator(),
            self.command_pool,
            self.physical_device,
            self.queue,
            self.surface.unwrap(),
            capabilities,
            self.format,
            self.present_mode,
            self.descriptor_manager(),
            &self.adhoc_command_runner,
            self.logical_extent,
            self.shadow_map.clone(),
        )?;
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
    fn collect_scene_lights(scene: &ComRc<IScene>) -> SceneLightsSnapshot {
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
        let fog = lighting.fog.map(|f| (f.color, f.start, f.end));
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
            lighting.pal3_emissive_factor,
            lighting.pal3_fog,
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
        entities: Vec<ComRc<IEntity>>,
        lighting: SceneLightsSnapshot,
        water_time: Option<f32>,
        pal5_static_gloss_lift: Option<[f32; 3]>,
        pal5_shadowed_world_fog: Option<crate::scene::Fog>,
        scene: Option<&CoreScene>,
        viewport: Viewport,
        ui_frame: ImguiFrame,
    ) -> Result<(), Box<dyn Error>> {
        macro_rules! swapchain {
            ( ) => {
                self.swapchain.as_mut().unwrap()
            };
        }
        let pal5_skin_ambient_mix = scene.and_then(|s| s.lighting().pal5_skin_ambient_mix);
        let pal5_prelit_colors = scene.and_then(|s| s.lighting().pal5_prelit_colors);
        let pal5_unshadowed = scene.and_then(|s| s.lighting().pal5_unshadowed);

        // Block until this frame's slot is free on the GPU. The fence
        // is created signaled, so frame 0 returns immediately.
        let frame = self.current_frame;
        self.device
            .wait_for_fences(&[self.in_flight_fences[frame]], true, u64::MAX)?;
        self.draw_frames[frame].resolve_visibility_query();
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

        // Cull and bucketize visible render objects BEFORE preparing per-frame
        // UBOs so off-screen geometry skips matrix uploads and material/object
        // bookkeeping entirely.
        let water_reflection_far_scale = scene
            .map(|s| s.lighting().pal5_water_reflection_far_scale)
            .unwrap_or(1.0);
        let water_reflection_scope = scene
            .map(|s| s.lighting().pal5_water_reflection_scope)
            .unwrap_or_default();
        if let Some(cam) = camera {
            let bsp = scene.map(|scene| {
                scene.sync_deferred_frames();
                scene.bsp_visibility()
            });
            self.scratch.bucketize_visible(
                &entities,
                cam,
                camera_distance_opt_enabled,
                shadow_sun,
                bsp.as_ref().and_then(|tree| tree.as_ref()),
                water_reflection_far_scale,
                water_reflection_scope,
            );
        } else {
            self.scratch.clear_scene();
        }

        // Directional CSM: fit one light frustum per camera-view cascade and
        // cull the shadow casters against each cascade's light-space volume
        // BEFORE preparing `DrawFrame` so surviving casters get their shadow
        // matrices uploaded too.
        let max_tile_size = self.shadow_map.extent().width;
        let tile_size = projected.map_or(max_tile_size, |p| p.tile_size.clamp(1, max_tile_size));
        let shadow_data = camera.zip(shadow_sun).and_then(|(cam, sun_dir)| {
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
                self.scratch.cull_shadow_casters(&volumes[..count]);
                let max_depth = profile.fit_depths[count - 1];
                Some((matrices, [0.9 * max_depth, max_depth, count as f32]))
            } else {
                let (matrices, splits, volumes) = super::culling::compute_cascades(cam, sun_dir)?;
                self.scratch.cull_shadow_casters(&volumes);
                Some((matrices, splits))
            }
        });
        if shadow_data.is_none() {
            self.scratch.clear_shadow_casters();
        }

        let quads = std::mem::take(&mut self.pending_quads)
            .into_iter()
            .map(|draw| {
                let material = self
                    .component_factory
                    .get_or_create_material(&draw.material);
                (draw, material)
            })
            .collect::<Vec<_>>();
        let elapsed = engine_elapsed();
        self.draw_frames[frame].set_elapsed_ms(elapsed.as_millis() as u64);
        let updated_vros = crate::perf::time("vulkan.render.ubo_update_total_ns", || {
            self.draw_frames[frame].prepare_visible_with_quads(
                &self.scratch.visible_for_prepare,
                &self.scratch.shadow_for_prepare,
                &quads,
                &lighting.6,
            )
        });
        crate::perf::gauge("vulkan.render.updated_vros", updated_vros);
        self.draw_frames[frame].prepare_visibility_query(&self.device);

        let (image_index, _) = match swapchain!().acquire_next_image(
            u64::max_value(),
            self.image_available_semaphores[frame],
            vk::Fence::default(),
        ) {
            Ok(res) => res,
            Err(vk::Result::ERROR_SURFACE_LOST_KHR) => {
                self.drop_surface();
                return Ok(());
            }
            Err(e) => panic!("Unable to acquire next image {:?}", e),
        };

        // If a previous in-flight frame is still using this swapchain
        // image's resources (command buffer / uniform buffer indexed
        // by `image_index`), block until that frame finishes before
        // re-recording. This is the per-image guard that lets us drive
        // `MAX_FRAMES_IN_FLIGHT` decoupled from the swapchain image
        // count.
        let prev_fence = self.images_in_flight[image_index as usize];
        if prev_fence != vk::Fence::null() {
            self.device.wait_for_fences(&[prev_fence], true, u64::MAX)?;
        }
        self.images_in_flight[image_index as usize] = self.in_flight_fences[frame];

        // Build Per-frame Uniform Buffer (and mirrored planar reflection UBO
        // if a PAL5 water plane is visible). With no camera (scene-less imgui
        // frame), substitute identity matrices — the empty 3D pass doesn't
        // sample them anyway, but the UBO slot still needs valid data so
        // descriptor binding doesn't trip validation.
        let (ubo, water_reflection_ubo) = match camera {
            Some(cam) => {
                let view = Mat44::inversed(cam.transform().matrix());
                let proj = cam.projection_matrix();
                let time_s = shader_time_seconds(elapsed);
                let shadow_tuple = shadow_data.map(|(matrices, splits)| {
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
                ubo.set_pal5_prelit_colors(pal5_prelit_colors);
                ubo.set_pal5_unshadowed(pal5_unshadowed);
                ubo.set_fog(lighting.3);
                if let Some(fog) = pal5_shadowed_world_fog {
                    ubo.set_pal5_shadowed_world_fog(fog);
                }
                ubo.set_pal3_fog(lighting.8);
                ubo.set_pal3_emissive_factor(lighting.7);
                ubo.set_time(time_s);
                if let Some(seconds) = water_time {
                    ubo.set_water_time(seconds);
                }
                ubo.set_grass_lighting(lighting.9);
                ubo.set_pal5_static_gloss_lift(pal5_static_gloss_lift);
                ubo.set_pal5_skin_ambient_mix(pal5_skin_ambient_mix);
                if let Some(s) = shadow_tuple {
                    ubo.set_shadow(Some(s));
                    if projected.is_some() {
                        ubo.use_projected_shadow_regions();
                    }
                }

                let refl_ubo = self.scratch.primary_water.map(|(water_y, harbor)| {
                    let refl_view = super::water_reflection::mirrored_view_matrix(cam, water_y);
                    let refl_proj = if harbor && (water_reflection_far_scale - 1.0).abs() > 1e-4 {
                        cam.projection_with_far(cam.far_clip() * water_reflection_far_scale)
                    } else {
                        *proj
                    };
                    let mut r = PerFrameUniformBuffer::new(&refl_view, &refl_proj);
                    r.set_lighting(lighting.0, &lighting.1);
                    r.set_sun(lighting.2);
                    r.set_pal5_prelit_colors(pal5_prelit_colors);
                    r.set_pal5_unshadowed(pal5_unshadowed);
                    r.set_fog(lighting.3);
                    if let Some(fog) = pal5_shadowed_world_fog {
                        r.set_pal5_shadowed_world_fog(fog);
                    }
                    r.set_pal3_fog(lighting.8);
                    r.set_pal3_emissive_factor(lighting.7);
                    r.set_time(time_s);
                    r.set_grass_lighting(lighting.9);
                    r.set_pal5_static_gloss_lift(pal5_static_gloss_lift);
                    r.set_pal5_skin_ambient_mix(pal5_skin_ambient_mix);
                    // The Prequel harbor reflection runs before retail publishes the shadow atlas.
                    if !harbor && let Some(s) = shadow_tuple {
                        r.set_shadow(Some(s));
                        if projected.is_some() {
                            r.use_projected_shadow_regions();
                        }
                    }
                    if harbor {
                        r.set_harbor_reflection_world_clip(water_y);
                    }
                    let sky = PerFrameUniformBuffer::for_harbor_reflection_sky(
                        &refl_view,
                        proj,
                        cam.near_clip(),
                    );
                    let scope = if harbor {
                        water_reflection_scope
                    } else {
                        crate::scene::WaterReflectionScope::Full
                    };
                    let sun = if harbor
                        && scope == crate::scene::WaterReflectionScope::Full
                        && !self.scratch.reflection_sun.is_empty()
                    {
                        super::water_reflection::water_sun_reflection_view(
                            &refl_view,
                            cam.transform().position(),
                            water_y,
                            scene.and_then(|s| s.lighting().pal5_fixed_sun_position),
                        )
                        .map(|view| PerFrameUniformBuffer::new(&view, &refl_proj))
                    } else {
                        None
                    };
                    super::water_reflection::ReflectionCameras {
                        world: r,
                        sky,
                        sun,
                        scope,
                    }
                });

                (ubo, refl_ubo)
            }
            None => {
                let identity = Mat44::new_identity();
                (PerFrameUniformBuffer::new(&identity, &identity), None)
            }
        };

        let scene_extent = swapchain!().scene_extent();
        let prepared = self.prepare_view_plan(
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
            self.pal3_screen_effect.then_some(self.pal3_screen_seed),
            color_visibility.as_ref().map(|probe| probe.center),
        );
        let plan_shadow_tile_size = prepared.plan.has_shadow_pass().then_some(tile_size);
        let plan_bloom = lighting.5.filter(|_| {
            prepared
                .plan
                .has_fullscreen_effect(|e| matches!(e, crate::rendering::FullscreenEffect::Bloom))
        });
        let plan_pal3_screen_effect = prepared.plan.passes().iter().find_map(|p| match p {
            crate::rendering::FramePass::Fullscreen {
                effect: crate::rendering::FullscreenEffect::Pal3ScreenBump { seed },
                ..
            } => Some(*seed),
            _ => None,
        });
        let plan_water_reflection = water_reflection_ubo
            .as_ref()
            .filter(|_| prepared.plan.has_water_reflection());
        let plan_color_visibility = color_visibility
            .as_ref()
            .filter(|_| prepared.plan.has_pixel_readback());
        let plan_scatter = camera.zip(lighting.11).filter(|_| {
            prepared.plan.has_fullscreen_effect(|e| {
                matches!(e, crate::rendering::FullscreenEffect::LightScatter)
            })
        });

        let (custom_opaque, custom_cutout, custom_transparent);
        let (opaque_slice, cutout_slice, transparent_slice): (
            &[Rc<super::render_object::VulkanRenderObject>],
            &[Rc<super::render_object::VulkanRenderObject>],
            &[Rc<super::render_object::VulkanRenderObject>],
        ) = if let Some(custom) = prepared.custom_draws.as_ref() {
            let default_draws: Vec<_> = self
                .scratch
                .opaque
                .iter()
                .chain(self.scratch.cutout.iter())
                .chain(self.scratch.transparent_ordered.iter())
                .cloned()
                .collect();
            let mut o = Vec::new();
            let mut c = Vec::new();
            let mut t = Vec::new();
            for draw in custom {
                if let Some(obj) = default_draws.get(draw.candidate_index) {
                    match obj.material().key().blend {
                        crate::rendering::BlendMode::Opaque => o.push(obj.clone()),
                        crate::rendering::BlendMode::AlphaTest => c.push(obj.clone()),
                        _ => t.push(obj.clone()),
                    }
                }
            }
            custom_opaque = o;
            custom_cutout = c;
            custom_transparent = t;
            (&custom_opaque, &custom_cutout, &custom_transparent)
        } else {
            (
                &self.scratch.opaque,
                &self.scratch.cutout,
                &self.scratch.transparent_ordered,
            )
        };

        let command_buffer = swapchain!()
            .record_command_buffers(
                image_index as usize,
                opaque_slice,
                cutout_slice,
                transparent_slice,
                &self.scratch.shadow_casters,
                &self.draw_frames[frame],
                viewport,
                ui_frame,
                plan_shadow_tile_size,
                plan_bloom,
                plan_pal3_screen_effect,
                plan_water_reflection,
                &self.scratch.reflection_sun,
                &self.scratch.reflection_only,
                &ubo,
                plan_color_visibility,
                plan_scatter,
            )
            .unwrap();

        swapchain!().update_ubo(image_index as usize, &[ubo]);

        // Submit commands
        {
            let commands = [command_buffer];

            // Wait on swapchain image acquisition + any offscreen-target
            // submits queued earlier this frame (their color images need
            // to finish writing before the imgui pass samples them).
            let mut wait_semaphores: Vec<vk::Semaphore> =
                vec![self.image_available_semaphores[frame]];
            let mut stage_mask: Vec<vk::PipelineStageFlags> =
                vec![vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT];
            for sem in self.pending_offscreen_waits.drain(..) {
                wait_semaphores.push(sem);
                stage_mask.push(vk::PipelineStageFlags::FRAGMENT_SHADER);
            }

            let signal_semaphores = [self.render_finished_semaphores[frame]];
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
            self.device.reset_fences(&[self.in_flight_fences[frame]])?;
            self.device
                .queue_submit(self.queue, &[submit_info], self.in_flight_fences[frame])?;
            self.draw_frames[frame].mark_visibility_submitted();
            if let Some(probe) = color_visibility {
                self.draw_frames[frame].mark_color_visibility_submitted(probe.result);
            }
        }

        // Present
        {
            let wait_semaphores = [self.render_finished_semaphores[frame]];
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
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => self.drop_swapchain(),
                Err(x) => return Err(Box::new(x) as Box<dyn Error>),
            };
        }

        // Advance to the next in-flight slot. The previous slot's GPU
        // work proceeds asynchronously; we no longer block on it via
        // `device.wait_idle()` — the per-frame fence + per-image guard
        // above is what keeps re-use of command buffers / uniform
        // buffers safe.
        self.current_frame = (self.current_frame + 1) % MAX_FRAMES_IN_FLIGHT;

        Ok(())
    }

    fn drop_swapchain(&mut self) {
        self.device.wait_idle();
        self.swapchain = None;
        // Indices into the old swapchain's image vec are meaningless
        // for the next one; clear so capture_last_frame doesn't try to
        // read a stale slot.
        self.last_presented_image_index = None;
    }

    /// If any offscreen render submits were queued but the swapchain pass
    /// can't run (surface lost, swapchain pending recreate), block on the
    /// queue so those binary semaphores get signaled-then-discarded by an
    /// idle wait rather than left dangling for next frame.
    fn drain_pending_offscreen(&mut self) {
        if !self.pending_offscreen_waits.is_empty() {
            let _ = self.device.queue_wait_idle(self.queue);
            self.pending_offscreen_waits.clear();
        }
    }

    fn get_capabilities(&self) -> ash::prelude::VkResult<vk::SurfaceCapabilitiesKHR> {
        unsafe {
            self.surface_entry.get_physical_device_surface_capabilities(
                self.physical_device,
                self.surface.unwrap(),
            )
        }
    }
}

impl Drop for VulkanRenderingEngine {
    fn drop(&mut self) {
        self.device.wait_idle();
        self.swapchain = None;
        self.descriptor_manager = None;
        self.dub_manager = None;
        self.allocator = None;
        if let Some(debug_callback) = self.debug_callback {
            unsafe {
                self.debug_entry
                    .destroy_debug_utils_messenger(debug_callback, None);
            }
        }
        self.device.destroy_command_pool(self.command_pool);

        for s in self.image_available_semaphores.iter() {
            self.device.destroy_semaphore(*s);
        }
        for s in self.render_finished_semaphores.iter() {
            self.device.destroy_semaphore(*s);
        }
        for f in self.in_flight_fences.iter() {
            self.device.destroy_fence(*f);
        }
        unsafe {
            self.surface_entry
                .destroy_surface(self.surface.unwrap(), None);
        }
    }
}
