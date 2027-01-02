use crosscom::ComRc;

use super::ui_frame::UiFrameRenderer;
use super::ui_manager::UiManager;
use super::{FrameRenderSlot, TaskManager};
use crate::asset::AssetManager;
use crate::comdef::{ISceneExt, ISceneManager, IUiLayer};
use crate::rendering::{self, RenderingEngine};
use crate::{
    audio::AudioEngine,
    input::{InputEngine, InputEngineInternal},
};
use std::{
    any::{Any, TypeId},
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

pub struct CoreRadianceEngine {
    rendering_engine: Rc<RefCell<dyn RenderingEngine>>,
    audio_engine: Rc<dyn AudioEngine>,
    input_engine: Rc<RefCell<dyn InputEngineInternal>>,
    ui_manager: Rc<UiManager>,
    scene_manager: ComRc<ISceneManager>,
    /// Engine-owned asset / virtual-filesystem handle. Replaces the
    /// previous `Rc<RefCell<MiniFs>>` field that was dead code (no
    /// caller ever read it). App boot installs a fully-mounted
    /// `AssetManager` via [`CoreRadianceEngine::set_assets`] — until
    /// then this is an empty case-insensitive AssetManager so
    /// `assets()` always has something safe to return.
    assets: Rc<AssetManager>,
    task_manager: Rc<TaskManager>,
    services: RefCell<HashMap<TypeId, Rc<dyn Any>>>,
    /// Per-frame UI renderer that drives the registered UI layers inside
    /// the imgui frame scope. See [`UiFrameRenderer`].
    ui_renderer: RefCell<Option<Rc<dyn UiFrameRenderer>>>,
    frame_render: FrameRenderSlot,
    skip_scene_draw: Cell<bool>,
}

impl CoreRadianceEngine {
    pub(crate) fn new(
        rendering_engine: Rc<RefCell<dyn RenderingEngine>>,
        audio_engine: Rc<dyn AudioEngine>,
        input_engine: Rc<RefCell<dyn InputEngineInternal>>,
        ui_manager: Rc<UiManager>,
        scene_manager: ComRc<ISceneManager>,
    ) -> Self {
        if std::env::var_os("YAOBOW_CACHED_UI_TEXT").is_some_and(|value| value == "1")
            || ui_manager.imgui_context().minimal_atlas()
        {
            ui_manager
                .imgui_context()
                .enable_cached_text(rendering_engine.borrow().component_factory());
        }
        Self {
            rendering_engine,
            audio_engine,
            input_engine,
            ui_manager,
            scene_manager,
            assets: AssetManager::new(),
            task_manager: Rc::new(TaskManager::new()),
            services: RefCell::new(HashMap::new()),
            ui_renderer: RefCell::new(None),
            frame_render: FrameRenderSlot::default(),
            skip_scene_draw: Cell::new(false),
        }
    }

    pub fn rendering_component_factory(&self) -> Rc<dyn rendering::ComponentFactory> {
        self.rendering_engine.borrow().component_factory()
    }

    /// Shared handle to the rendering engine. Exposed so editor-style
    /// hosts can drive `render_scene_to_target` against offscreen
    /// `RenderTarget`s outside of the normal `update` flow.
    pub fn rendering_engine(&self) -> Rc<RefCell<dyn RenderingEngine>> {
        self.rendering_engine.clone()
    }

    pub fn audio_engine(&self) -> Rc<dyn AudioEngine> {
        self.audio_engine.clone()
    }

    pub fn input_engine(&self) -> Rc<RefCell<dyn InputEngine>> {
        self.input_engine.borrow().as_input_engine()
    }

    /// Engine-owned asset manager. Replaces the legacy `virtual_fs()`
    /// accessor (dead code, zero callers, removed). App boot can swap
    /// in a fully-mounted manager via [`Self::set_assets`].
    pub fn assets(&self) -> Rc<AssetManager> {
        self.assets.clone()
    }

    /// Install a fully-mounted `AssetManager` — call this from app
    /// boot after building the manager from
    /// `packfs::init_virtual_fs(...)` (wrap the resulting `MiniFs`
    /// with `AssetManager::from_mini_fs(...)`).
    pub fn set_assets(&mut self, assets: Rc<AssetManager>) {
        self.assets = assets;
    }

    pub fn scene_manager(&self) -> ComRc<ISceneManager> {
        self.scene_manager.clone()
    }

    pub fn ui_manager(&self) -> Rc<UiManager> {
        self.ui_manager.clone()
    }

    pub fn task_manager(&self) -> Rc<TaskManager> {
        self.task_manager.clone()
    }

    /// Install the per-frame UI renderer that drives the registered UI
    /// layers inside the imgui frame scope (see [`UiFrameRenderer`]).
    /// Replaces any previously-installed renderer.
    pub fn set_ui_frame_renderer(&self, renderer: Rc<dyn UiFrameRenderer>) {
        *self.ui_renderer.borrow_mut() = Some(renderer);
    }

    /// Clear the previously-installed UI renderer.
    pub fn clear_ui_frame_renderer(&self) {
        *self.ui_renderer.borrow_mut() = None;
    }

    pub fn frame_render_slot(&self) -> FrameRenderSlot {
        self.frame_render.clone()
    }

    /// Present only UI this frame without changing the loaded scene or its updates.
    pub fn skip_scene_draw_this_frame(&self) {
        self.skip_scene_draw.set(true);
    }

    pub fn set_service<T: Any>(&self, service: Rc<T>) -> Option<Rc<T>> {
        self.services
            .borrow_mut()
            .insert(TypeId::of::<T>(), service)
            .and_then(|service| service.downcast::<T>().ok())
    }

    pub fn service<T: Any>(&self) -> Option<Rc<T>> {
        self.services
            .borrow()
            .get(&TypeId::of::<T>())
            .cloned()
            .and_then(|service| service.downcast::<T>().ok())
    }

    pub fn get_or_insert_service<T: Any>(&self, create: impl FnOnce() -> T) -> Rc<T> {
        if let Some(service) = self.service::<T>() {
            return service;
        }

        let service = Rc::new(create());
        self.set_service(service.clone());
        service
    }

    pub fn update(&self, delta_sec: f32) {
        let frame_start = crate::platform_time::Instant::now();
        let phase_start = crate::platform_time::Instant::now();
        self.rendering_engine.borrow_mut().begin_frame();
        crate::perf::count(
            "engine.begin_frame_total_ns",
            phase_start.elapsed().as_nanos() as u64,
        );

        // Fitted cameras can submit scene-space effects during director update.
        let fitted_extent = self.scene_manager.scene().and_then(|scene| {
            let mut camera = scene.camera_mut();
            if !camera.uses_fitted_projection() {
                return None;
            }
            let extent = self.rendering_engine.borrow().view_extent();
            camera.update_viewport_extent(extent);
            Some(extent)
        });

        let phase_start = crate::platform_time::Instant::now();
        self.input_engine.borrow_mut().update(delta_sec);
        crate::perf::count(
            "engine.input_update_total_ns",
            phase_start.elapsed().as_nanos() as u64,
        );

        // If a game-shipped font was appended to the imgui atlas since the
        // last frame, rebuild the GPU atlas texture now — before
        // `ui_manager.update` starts a new imgui frame (which asserts the
        // atlas is built).
        {
            let imgui_context = self.ui_manager.imgui_context();
            // Apply any font registration deferred from the previous
            // frame's `director.update` (queued there to avoid a
            // `Context` double-borrow while `draw_ui` is mid-frame). This
            // mutates the atlas and sets the dirty flag, so it must run
            // before the rebuild check + the next `NewFrame`.
            imgui_context.apply_pending_game_font();
            if imgui_context.take_atlas_dirty() {
                self.rendering_engine
                    .borrow_mut()
                    .update_imgui_font_atlas(&imgui_context);
            }
        }

        let scene_manager = self.scene_manager.clone();
        let task_manager = self.task_manager.clone();
        let audio_engine = self.audio_engine.clone();
        let ui_manager = self.ui_manager.clone();
        // Snapshot the renderer out of the RefCell *before* entering
        // the ui_manager closure so a renderer impl that re-enters
        // engine methods doesn't double-borrow `ui_renderer`.
        let ui_renderer = self.ui_renderer.borrow().clone();
        let phase_start = crate::platform_time::Instant::now();
        let ui_frame = self.ui_manager.update(delta_sec, |ui| {
            // Drive the registered UI layers *before*
            // scene_manager.update so their `render` runs in
            // render-then-update order. A transition produced by
            // `scene_manager.update`'s `director.update` call first
            // appears on the next frame's render. The renderer is
            // invoked unconditionally (even with no layers) so per-frame
            // UI lifecycle (the texture deletion queue) advances every
            // frame regardless of which director is active.
            if let Some(renderer) = ui_renderer.as_ref() {
                let mut layers = ui_manager.ui_layers();
                // Auto-bridge the active director into the Scene band
                // when it also implements `IUiLayer`, so screen
                // directors (title, editor, PAL4) draw without explicit
                // registration. Inserted first so it sits underneath any
                // separately-registered layers.
                if let Some(director) = scene_manager.director() {
                    if let Some(layer) = director.query_interface::<IUiLayer>() {
                        layers.insert(0, layer);
                    }
                }
                renderer.render_frame(layers, delta_sec);
            }
            let scene_update_start = crate::platform_time::Instant::now();
            scene_manager.update(delta_sec);
            crate::perf::count(
                "engine.scene_update_total_ns",
                scene_update_start.elapsed().as_nanos() as u64,
            );
            task_manager.update(delta_sec);
            // Pump the audio engine once per frame so streaming
            // OpenAL sources (BGM, sound effects) keep their decode
            // queues fed without per-caller bookkeeping.
            audio_engine.update(delta_sec);

            // Push the listener pose from the active scene's camera so
            // 3D-spatialized audio sources pan/attenuate relative to the
            // viewpoint. The camera looks down its local -Z (OpenGL
            // convention; see `Transform::look_at`), so the listener
            // "at" vector is the negated third basis column and "up" is
            // the second column. Position is the translation column.
            if let Some(s) = scene_manager.scene() {
                let camera = s.camera();
                let m = *camera.transform().matrix().floats();
                let eye = [m[0][3], m[1][3], m[2][3]];
                let (listener_position, listener_up) = match camera.audio_listener_position() {
                    Some(pos) => ([pos.x, pos.y, pos.z], [0., 1., 0.]),
                    None => (eye, [m[0][1], m[1][1], m[2][1]]),
                };
                let forward = [-m[0][2], -m[1][2], -m[2][2]];
                drop(camera);
                audio_engine.set_listener(listener_position, forward, listener_up);

                // Publish the camera position for billboard components
                // (PAL5 wind foliage) to orient toward this frame.
                crate::components::billboard::set_camera_position(crate::math::Vec3::new(
                    eye[0], eye[1], eye[2],
                ));
            }

            let _ = ui;
        });
        crate::perf::count(
            "engine.ui_manager_update_total_ns",
            phase_start.elapsed().as_nanos() as u64,
        );

        use crate::{math::Rect, scene::Viewport};
        let phase_start = crate::platform_time::Instant::now();
        let scene = if self.skip_scene_draw.replace(false) {
            None
        } else {
            self.scene_manager.scene().filter(|scene| scene.visible())
        };
        let mut rendering_engine = self.rendering_engine.as_ref().borrow_mut();
        let viewport = match scene.as_ref() {
            Some(s) => {
                let mut camera = s.camera_mut();
                let extent = match camera.viewport() {
                    Viewport::FullExtent(_) if camera.uses_fitted_projection() => {
                        fitted_extent.unwrap_or_else(|| rendering_engine.view_extent())
                    }
                    Viewport::FullExtent(_) => rendering_engine.view_extent(),
                    Viewport::CustomViewport(_) => (0, 0),
                };
                camera.update_viewport_extent(extent);
                camera.viewport()
            }
            None => {
                // No scene on the stack: derive a full-extent viewport
                // straight from the rendering engine so the present path
                // still runs and any imgui output from a pure-script
                // director reaches the swapchain.
                let extent = rendering_engine.view_extent();
                Viewport::FullExtent(Rect {
                    x: 0.,
                    y: 0.,
                    width: extent.0 as f32,
                    height: extent.1 as f32,
                })
            }
        };

        (self.frame_render.current())(&mut *rendering_engine, scene, viewport, ui_frame, delta_sec);
        drop(rendering_engine);
        crate::perf::count(
            "engine.scene_render_total_ns",
            phase_start.elapsed().as_nanos() as u64,
        );

        let phase_start = crate::platform_time::Instant::now();
        self.rendering_engine.borrow_mut().end_frame();
        crate::perf::count(
            "engine.end_frame_total_ns",
            phase_start.elapsed().as_nanos() as u64,
        );

        crate::perf::count(
            "engine.update_total_ns",
            frame_start.elapsed().as_nanos() as u64,
        );
        crate::perf::flush_frame();
    }
}
