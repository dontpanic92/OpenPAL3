use crosscom::ComRc;

use super::{ComponentFactory, RenderTarget, RenderTargetError};
use crate::{comdef::IScene, imgui::ImguiContext, imgui::ImguiFrame, scene::Viewport};
use std::rc::Rc;

/// Raw CPU-side copy of the most recently presented framebuffer.
/// Always packed as 8-bit RGBA in linear row-major order with no
/// padding between rows. The agent server's HTTP transport encodes
/// this as PNG on its own thread so the game thread isn't blocked on
/// compression.
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, RGBA8.
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameOutcome {
    /// The backend accepted the frame for presentation, including UI-only frames.
    Presented,
    /// No frame was presented because the drawable surface was unavailable.
    SurfaceUnavailable,
    /// The drawable target was recreated without presenting a frame.
    TargetRecreated,
    /// The presentation attempt failed.
    Failed,
}

pub trait RenderingEngine {
    /// Enable or clear a custom fullscreen post-process fragment pass for the next frame.
    fn set_custom_fullscreen_effect(&mut self, effect: Option<super::CustomFullscreenEffect>) {
        self.replace_custom_fullscreen_effect(effect);
    }

    fn replace_custom_fullscreen_effect(
        &mut self,
        _effect: Option<super::CustomFullscreenEffect>,
    ) -> Option<super::CustomFullscreenEffect> {
        None
    }

    /// Enqueue owned clip-space quad packets for this frame's main scene pass.
    /// Unsupported backends return the entire batch unchanged. Offscreen
    /// previews do not consume it. Submit between `begin_frame` and `render`;
    /// callers must resubmit each frame, including after surface-loss or resize skips.
    #[cfg(not(vita))]
    fn submit_quads(
        &mut self,
        draws: Vec<super::ClipSpaceQuadDraw>,
    ) -> Result<(), Vec<super::ClipSpaceQuadDraw>> {
        Err(draws)
    }

    /// Compare a scene pixel against its sky background, before overlays.
    /// Coordinates are NDC with Y up; the result arrives after GPU completion.
    fn submit_color_visibility_probe(
        &mut self,
        _center: [f32; 2],
        _result: Rc<std::cell::Cell<Option<bool>>>,
    ) -> bool {
        false
    }

    fn begin_frame(&mut self);
    fn end_frame(&mut self);

    /// Block until every previously submitted command buffer has finished on
    /// the GPU. Called by the scene manager before popping a scene so the
    /// scene's GPU resources are only destroyed after in-flight frames that
    /// still reference them have completed.
    fn wait_gpu_idle(&mut self) {}
    /// Record + present one frame. `scene` is optional so the engine can
    /// keep the swapchain alive (and surface imgui output from pure-script
    /// directors) even when no scene is on the stack. When `scene` is
    /// `None`, backends should clear and present an imgui-only frame
    /// using `viewport` (which the caller derives from `view_extent()`).
    fn render(&mut self, scene: Option<ComRc<IScene>>, viewport: Viewport, ui_frame: ImguiFrame);

    /// Outcome of this frame's presentation attempt, if the backend reports
    /// it. Cleared by `begin_frame`; offscreen rendering does not change it.
    fn frame_outcome(&self) -> Option<FrameOutcome> {
        None
    }

    fn view_extent(&self) -> (u32, u32);

    /// Confirmed allocated scene raster extent `(width, height)`, or `None`
    /// when no scene target is currently allocated (headless, pre-init, or
    /// invalidated by a pending resize / target recreation).
    fn confirmed_scene_extent(&self) -> Option<(u32, u32)> {
        None
    }

    fn component_factory(&self) -> Rc<dyn ComponentFactory>;

    /// Eagerly compile and cache the GPU pipeline(s) that `def` would use
    /// when drawn. Intended for OHOS where the vendor shader compiler must not
    /// run while the GPU queue is saturated by a scene load; callers invoke
    /// this right after startup so a fresh install builds its own pipeline
    /// cache. Returns `true` when the backend actually prewarmed the material
    /// (e.g. the swapchain already exists); backends without support return
    /// `false` and callers may retry on a later frame.
    fn prewarm_material(&mut self, _def: &super::MaterialDef) -> bool {
        false
    }

    /// Force the backend's persistent pipeline cache to be written to disk
    /// (used at the end of the full pipeline warmup).
    fn flush_pipeline_cache(&mut self) {}

    /// Notify the backend that the host window's drawable surface changed
    /// size (or DPI), passing the window's new *logical* (DPI-independent)
    /// inner extent in pixels.
    ///
    /// Backends that render the scene at a logical resolution and upscale
    /// to the swapchain (see `SceneScaleMode::Logical`) must re-track that
    /// offscreen resolution to the new window extent here; otherwise the
    /// fixed boot-time offscreen is stretched to the resized window,
    /// distorting the aspect ratio. Backends with no resizable offscreen
    /// can ignore the argument (default no-op).
    fn notify_resized(&mut self, _logical_size: (u32, u32)) {}

    /// Render `scene` into `target`'s offscreen color image. Distinct from
    /// `render`: no swapchain present, no imgui pass, viewport defaults to
    /// the target's full extent. The result is left in a layout the imgui
    /// renderer can sample, so the next swapchain pass can display it via
    /// `ui.image(target.imgui_texture_id(), ...)`.
    ///
    /// Should be called *before* `render` within the same frame; the
    /// backend is free to chain submissions via semaphores so the swapchain
    /// pass observes finished offscreen content.
    fn render_scene_to_target(&mut self, scene: ComRc<IScene>, target: &mut dyn RenderTarget) {
        if let Err(error) = self.try_render_scene_to_target(scene, target)
            && !matches!(error, RenderTargetError::SurfaceUnavailable)
        {
            log::warn!("offscreen preview: {error}");
        }
    }

    fn try_render_scene_to_target(
        &mut self,
        _scene: ComRc<IScene>,
        _target: &mut dyn RenderTarget,
    ) -> Result<(), RenderTargetError> {
        Err(RenderTargetError::Unsupported)
    }

    /// Render a one-off scene image without presenting or drawing UI.
    fn capture_scene(
        &mut self,
        _scene: ComRc<IScene>,
        _width: u32,
        _height: u32,
    ) -> Option<CapturedFrame> {
        None
    }

    /// Read back the most recently *presented* swapchain image into a
    /// CPU-mapped RGBA buffer. Returns `None` when no frame has been
    /// presented yet, the backend lacks a presentable surface
    /// (headless / pre-init), or the swapchain format is not a
    /// supported 8-bit color format.
    ///
    /// Cost: the default Vulkan implementation submits a one-shot
    /// command buffer and `vkDeviceWaitIdle`s. Intended for occasional
    /// one-off captures (debug screenshots, agent-server requests),
    /// not per-frame use.
    fn capture_last_frame(&mut self) -> Option<CapturedFrame> {
        None
    }

    /// Rebuild the GPU imgui font-atlas texture after the atlas was
    /// mutated post-initialization (e.g. a game-shipped font was appended
    /// via [`ImguiContext::add_game_font`]). Must be invoked before the
    /// next imgui frame begins. Default no-op for backends without a
    /// rebuildable atlas.
    fn update_imgui_font_atlas(&mut self, _context: &ImguiContext) {}
}
