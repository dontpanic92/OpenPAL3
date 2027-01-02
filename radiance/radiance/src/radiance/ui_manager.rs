use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    ptr::NonNull,
    rc::Rc,
};

use crosscom::ComRc;
use imgui::Ui;

use crate::{
    application::Platform,
    comdef::IUiLayer,
    imgui::{ImguiContext, ImguiFrame, ImguiUiSurface, TextureResolver, frame_input},
    radiance::ui_layer::{self, UiLayerBand, UiLayerHandle, UiLayerStack},
    rendering::Sprite,
    ui::{
        SyntheticMouseInput, UiCursor, UiDrawLayer, UiFrameHost, UiFrameInput, UiInspectionFrame,
        UiInspectionSpace, UiInspector, UiKey, UiOverlayBlend, UiSurface,
    },
};

pub struct UiManager {
    imgui_context: Rc<ImguiContext>,
    active_ui: Cell<Option<NonNull<Ui>>>,
    dpi_scale: f32,
    layers: Rc<RefCell<UiLayerStack>>,
    /// Engine-owned imgui texture resolver, installed alongside the UI
    /// frame renderer (see `radiance_scripting::install_imgui_ui_renderer`).
    /// Shared with the renderer so immediate-mode composition
    /// (`with_ui_host`) and the retained layer stack resolve textures
    /// through the same cache. `None` until a renderer is installed.
    texture_resolver: RefCell<Option<Rc<RefCell<dyn TextureResolver>>>>,
}

impl UiManager {
    pub fn new(platform: &mut Platform) -> Self {
        Self::with_atlas_preference(platform, false)
    }

    pub(crate) fn with_atlas_preference(platform: &mut Platform, minimal_default: bool) -> Self {
        let dpi_scale = platform.dpi_scale();
        Self::from_context(
            ImguiContext::with_atlas_preference(platform, minimal_default),
            dpi_scale,
        )
    }

    /// Construct UI services without a window or native input callbacks.
    /// To drive frames, supply a display size and build the font atlas first.
    pub fn new_headless() -> Self {
        Self::from_context(ImguiContext::new_headless(), 1.)
    }

    fn from_context(imgui_context: ImguiContext, dpi_scale: f32) -> Self {
        Self {
            imgui_context: Rc::new(imgui_context),
            active_ui: Cell::new(None),
            dpi_scale,
            layers: Rc::new(RefCell::new(UiLayerStack::default())),
            texture_resolver: RefCell::new(None),
        }
    }

    pub(crate) fn backend_context(&self) -> Rc<ImguiContext> {
        self.imgui_context.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Access the backend context of a test fixture.
    pub fn imgui_context(&self) -> Rc<ImguiContext> {
        self.backend_context()
    }

    /// Register a game-shipped font (raw TTF/TTC bytes) for in-game text.
    /// Appended as an extra atlas slot; the bundled editor/title font is
    /// left in place. `extra_scale` is a per-game size multiplier applied on
    /// top of the per-face normalization. See [`ImguiContext::add_game_font`].
    pub fn add_game_font(&self, data: &[u8], extra_scale: f32) {
        self.imgui_context.add_game_font(data, extra_scale);
    }

    #[cfg(not(vita))]
    pub fn add_native_game_font(&self, data: &[u8], pixel_size: f32) {
        self.imgui_context.add_native_game_font(data, pixel_size);
    }

    #[cfg(not(vita))]
    pub fn add_native_game_font_at(&self, slot: usize, data: &[u8], pixel_size: f32) {
        self.imgui_context
            .add_native_game_font_at(slot, data, pixel_size);
    }

    #[cfg(not(vita))]
    pub fn add_native_game_font_with_ranges(
        &self,
        data: &[u8],
        pixel_size: f32,
        ranges: &'static [u32],
    ) {
        self.imgui_context
            .add_native_game_font_with_ranges(data, pixel_size, ranges);
    }

    /// Request a UI theme switch (applied at the top of the next frame).
    pub fn apply_theme(&self, name: &str) -> &'static str {
        self.imgui_context.apply_theme(name)
    }

    /// Name of the currently active UI theme.
    pub fn current_theme(&self) -> String {
        self.imgui_context.current_theme()
    }

    /// Load serialized UI layout settings (used by editor tooling).
    pub fn load_ini_settings(&self, ini: &str) {
        self.imgui_context.raw_context_mut().load_ini_settings(ini);
    }

    /// Configure the file path used to persist UI layout settings (or `None`
    /// to disable persistence).
    pub fn set_ini_filename(&self, path: Option<PathBuf>) {
        self.imgui_context.raw_context_mut().set_ini_filename(path);
    }

    /// Synthetic mouse input bridge for headless/agent automation.
    pub fn mouse_input(&self) -> Rc<RefCell<SyntheticMouseInput>> {
        self.imgui_context.mouse_input()
    }

    /// Configure a headless UI manager with a display size and built font
    /// atlas so tests can drive frames without touching backend internals.
    pub fn prepare_headless_frame(&self, display_size: [f32; 2]) {
        self.imgui_context.apply_pending_game_font();
        let mut context = self.imgui_context.raw_context_mut();
        context.io_mut().display_size = display_size;
        context.fonts().build_rgba32_texture();
        context.set_ini_filename(None);
    }

    /// Set the active mouse cursor shape (or `None` to hide the cursor).
    pub fn set_mouse_cursor(&self, cursor: Option<UiCursor>) {
        self.ui().set_mouse_cursor(cursor.map(UiCursor::to_imgui));
    }

    /// Whether the UI currently claims pointer input for the active frame.
    pub fn want_capture_mouse(&self) -> bool {
        self.ui().io().want_capture_mouse
    }

    /// Enqueue a sprite overlay quad with backend-independent blend mode.
    pub fn draw_sprite_overlay(
        &self,
        sprite: &Sprite,
        rect: [f32; 4],
        uv: [f32; 4],
        color: [f32; 4],
        rotation: f32,
        blend: UiOverlayBlend,
    ) {
        crate::imgui::additive::add_image(crate::imgui::additive::OverlayImage {
            texture: sprite.imgui_texture_id(),
            rect,
            uv,
            color,
            rotation,
            blend,
        });
    }

    pub(crate) fn run_frame(&self, delta_sec: f32, draw_func: impl FnOnce(&Ui)) -> ImguiFrame {
        struct ClearActiveUi<'a>(&'a Cell<Option<NonNull<Ui>>>);
        impl Drop for ClearActiveUi<'_> {
            fn drop(&mut self) {
                self.0.set(None);
            }
        }

        assert!(self.active_ui.get().is_none(), "UI frame is already active");
        self.imgui_context.run_frame(delta_sec, |ui| {
            self.active_ui.set(Some(NonNull::from(ui)));
            let _clear = ClearActiveUi(&self.active_ui);
            draw_func(ui);
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Drive the manager's frame without booting the engine in a test.
    pub fn update(&self, delta_sec: f32, draw_func: impl FnOnce(&Ui)) -> ImguiFrame {
        self.run_frame(delta_sec, draw_func)
    }

    pub(crate) fn with_active_ui<R>(&self, body: impl FnOnce(&Ui) -> R) -> R {
        body(self.ui())
    }

    fn ui(&self) -> &Ui {
        let ui = self
            .active_ui
            .get()
            .expect("UI is not available outside of the update function");
        // Only used during the draw callback, while the context's frame is
        // borrowed. ClearActiveUi removes the pointer before that loan ends.
        unsafe { ui.as_ref() }
    }

    pub fn dpi_scale(&self) -> f32 {
        self.dpi_scale
    }

    /// Register a UI layer under `band`. The layer's `render` is driven
    /// once per frame inside the engine's imgui scope, in band order
    /// (and, within a band, registration order). Dropping the returned
    /// [`UiLayerHandle`] unregisters it.
    pub fn register_ui_layer(&self, band: UiLayerBand, layer: ComRc<IUiLayer>) -> UiLayerHandle {
        ui_layer::register(&self.layers, band, layer)
    }

    /// Snapshot of the registered UI layers in render order. Consumed by
    /// the engine each frame to drive `render`.
    pub fn ui_layers(&self) -> Vec<ComRc<IUiLayer>> {
        ui_layer::ordered(&self.layers)
    }

    /// Install the engine-owned imgui texture resolver. Called once when
    /// the UI frame renderer is installed; the same cache backs both the
    /// retained layer stack and immediate-mode `with_ui_host` composition.
    pub fn set_texture_resolver(&self, resolver: Rc<RefCell<dyn TextureResolver>>) {
        *self.texture_resolver.borrow_mut() = Some(resolver);
    }

    /// The engine-owned imgui texture resolver, or `None` if no UI frame
    /// renderer has been installed yet. Used by immediate-mode UI
    /// composition (`radiance_scripting`'s `with_ui_host` on `UiManager`).
    pub fn texture_resolver(&self) -> Option<Rc<RefCell<dyn TextureResolver>>> {
        self.texture_resolver.borrow().clone()
    }

    /// Acquire backend-independent input and viewport state for the active frame.
    pub fn frame_input(&self) -> UiFrameInput {
        frame_input(self.ui())
    }

    /// Return the frame delta time in seconds for the active UI frame.
    pub fn delta_time(&self) -> f32 {
        self.ui().io().delta_time
    }

    /// Return whether `key` was pressed on the current UI frame (with optional key repeat).
    pub fn is_key_pressed(&self, key: crate::ui::UiKey, repeat: bool) -> bool {
        let ui = self.ui();
        if repeat {
            ui.is_key_pressed(key.to_imgui())
        } else {
            ui.is_key_pressed_no_repeat(key.to_imgui())
        }
    }

    /// Draw a sprite on a specific draw layer using backend-independent coordinates.
    pub fn draw_sprite_on_layer(
        &self,
        layer: UiDrawLayer,
        sprite: &Sprite,
        pos: [f32; 2],
        size: [f32; 2],
        uv0: [f32; 2],
        uv1: [f32; 2],
        tint: [f32; 4],
    ) {
        let ui = self.ui();
        let draw = match layer {
            UiDrawLayer::Background => ui.get_background_draw_list(),
            UiDrawLayer::Window => ui.get_window_draw_list(),
            UiDrawLayer::Foreground => ui.get_foreground_draw_list(),
        };
        draw.add_image(
            sprite.imgui_texture_id(),
            pos,
            [pos[0] + size[0], pos[1] + size[1]],
        )
        .uv_min(uv0)
        .uv_max(uv1)
        .col(tint)
        .build();
    }

    pub fn draw_render_target_on_layer(
        &self,
        layer: UiDrawLayer,
        target: &dyn crate::rendering::RenderTarget,
        pos: [f32; 2],
        size: [f32; 2],
    ) {
        let ui = self.ui();
        let draw = match layer {
            UiDrawLayer::Background => ui.get_background_draw_list(),
            UiDrawLayer::Window => ui.get_window_draw_list(),
            UiDrawLayer::Foreground => ui.get_foreground_draw_list(),
        };
        draw.add_image(
            imgui::TextureId::new(target.imgui_texture_id() as usize),
            pos,
            [pos[0] + size[0], pos[1] + size[1]],
        )
        .build();
    }

    /// Draw a filled rectangle on `layer`.
    pub fn draw_rect_filled_on_layer(
        &self,
        layer: UiDrawLayer,
        min: [f32; 2],
        max: [f32; 2],
        color: [f32; 4],
        rounding: f32,
    ) {
        let ui = self.ui();
        let draw = match layer {
            UiDrawLayer::Background => ui.get_background_draw_list(),
            UiDrawLayer::Window => ui.get_window_draw_list(),
            UiDrawLayer::Foreground => ui.get_foreground_draw_list(),
        };
        draw.add_rect(min, max, color)
            .filled(true)
            .rounding(rounding)
            .build();
    }

    /// Draw an outlined rectangle on `layer`.
    pub fn draw_rect_on_layer(
        &self,
        layer: UiDrawLayer,
        min: [f32; 2],
        max: [f32; 2],
        color: [f32; 4],
        thickness: f32,
        rounding: f32,
    ) {
        let ui = self.ui();
        let draw = match layer {
            UiDrawLayer::Background => ui.get_background_draw_list(),
            UiDrawLayer::Window => ui.get_window_draw_list(),
            UiDrawLayer::Foreground => ui.get_foreground_draw_list(),
        };
        draw.add_rect(min, max, color)
            .thickness(thickness)
            .rounding(rounding)
            .build();
    }

    /// Draw a line on `layer`.
    pub fn draw_line_on_layer(
        &self,
        layer: UiDrawLayer,
        p1: [f32; 2],
        p2: [f32; 2],
        color: [f32; 4],
        thickness: f32,
    ) {
        let ui = self.ui();
        let draw = match layer {
            UiDrawLayer::Background => ui.get_background_draw_list(),
            UiDrawLayer::Window => ui.get_window_draw_list(),
            UiDrawLayer::Foreground => ui.get_foreground_draw_list(),
        };
        draw.add_line(p1, p2, color).thickness(thickness).build();
    }

    /// Draw a filled triangle on `layer`.
    pub fn draw_triangle_filled_on_layer(
        &self,
        layer: UiDrawLayer,
        p1: [f32; 2],
        p2: [f32; 2],
        p3: [f32; 2],
        color: [f32; 4],
    ) {
        let ui = self.ui();
        let draw = match layer {
            UiDrawLayer::Background => ui.get_background_draw_list(),
            UiDrawLayer::Window => ui.get_window_draw_list(),
            UiDrawLayer::Foreground => ui.get_foreground_draw_list(),
        };
        draw.add_triangle(p1, p2, p3, color).filled(true).build();
    }

    /// Draw a filled circle on `layer`.
    pub fn draw_circle_filled_on_layer(
        &self,
        layer: UiDrawLayer,
        center: [f32; 2],
        radius: f32,
        color: [f32; 4],
    ) {
        let ui = self.ui();
        let draw = match layer {
            UiDrawLayer::Background => ui.get_background_draw_list(),
            UiDrawLayer::Window => ui.get_window_draw_list(),
            UiDrawLayer::Foreground => ui.get_foreground_draw_list(),
        };
        draw.add_circle(center, radius, color).filled(true).build();
    }

    /// Draw a textured quad on `layer`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_sprite_quad_on_layer(
        &self,
        layer: UiDrawLayer,
        sprite: &Sprite,
        p1: [f32; 2],
        p2: [f32; 2],
        p3: [f32; 2],
        p4: [f32; 2],
        uv1: [f32; 2],
        uv2: [f32; 2],
        uv3: [f32; 2],
        uv4: [f32; 2],
        tint: [f32; 4],
    ) {
        let ui = self.ui();
        let draw = match layer {
            UiDrawLayer::Background => ui.get_background_draw_list(),
            UiDrawLayer::Window => ui.get_window_draw_list(),
            UiDrawLayer::Foreground => ui.get_foreground_draw_list(),
        };
        draw.add_image_quad(sprite.imgui_texture_id(), p1, p2, p3, p4)
            .uv(uv1, uv2, uv3, uv4)
            .col(tint)
            .build();
    }

    /// Return the configured size of the primary native game font, if registered.
    pub fn native_game_font_size(&self) -> Option<f32> {
        crate::imgui::native_game_font().map(|(_, size)| size)
    }

    /// Return `(draw_size, line_spacing)` for native game font `slot`, if registered.
    pub fn native_game_font_metrics(&self, slot: usize) -> Option<(f32, f32)> {
        crate::imgui::native_game_font_at(slot)
            .map(|(_, draw_size, _, line_spacing)| (draw_size, line_spacing))
    }

    /// Execute `body` with the requested [`UiFont`](crate::ui::UiFont) active on the current frame.
    pub fn with_font<R>(&self, font: crate::ui::UiFont, body: impl FnOnce() -> R) -> R {
        let ui = self.ui();
        let font_id = match font {
            crate::ui::UiFont::Regular | crate::ui::UiFont::Current => None,
            crate::ui::UiFont::GameLarge => {
                crate::imgui::game_font(crate::imgui::GameFontSize::LARGE)
            }
            crate::ui::UiFont::GameSmall => {
                crate::imgui::game_font(crate::imgui::GameFontSize::SMALL)
            }
            crate::ui::UiFont::Native(slot) => usize::try_from(slot)
                .ok()
                .and_then(crate::imgui::native_game_font_at)
                .map(|(id, _, _, _)| id),
        };
        let _token = font_id.map(|id| ui.push_font(id));
        body()
    }

    /// Execute `body` with native game font `slot` active (if registered).
    pub fn with_native_game_font<R>(&self, slot: usize, body: impl FnOnce() -> R) -> R {
        let ui = self.ui();
        let font_id = if slot == 0 {
            crate::imgui::native_game_font().map(|(id, _)| id)
        } else {
            crate::imgui::native_game_font_at(slot).map(|(id, _, _, _)| id)
        };
        let _token = font_id.map(|id| ui.push_font(id));
        body()
    }

    /// Measure a single character's horizontal advance at `size` in the active font,
    /// using the same outline metrics as positioned text when the cache is enabled.
    pub fn measure_char_advance(&self, ch: char, size: f32) -> f32 {
        let ui = self.ui();
        let mut buf = [0u8; 4];
        let text = ch.encode_utf8(&mut buf);
        let base = ui.current_font_size().max(f32::EPSILON);
        if let Some([width, _]) =
            self.imgui_context
                .measure_cached_text(ui.current_font().id(), size, 0.0, text)
        {
            return width;
        }
        ui.calc_text_size(text)[0] * size / base
    }

    /// Draw text on `layer` using the cached text renderer with fallback to the backend draw list.
    pub fn draw_layer_text(
        &self,
        layer: UiDrawLayer,
        pos: [f32; 2],
        size: f32,
        wrap_width: f32,
        color: [f32; 4],
        text: &str,
    ) {
        let ui = self.ui();
        let positioned_layer = match layer {
            UiDrawLayer::Background => crate::imgui::PositionedDrawLayer::Background,
            UiDrawLayer::Window => crate::imgui::PositionedDrawLayer::Window,
            UiDrawLayer::Foreground => crate::imgui::PositionedDrawLayer::Foreground,
        };
        if !self.imgui_context.draw_cached_text(
            ui,
            positioned_layer,
            pos,
            size,
            wrap_width,
            color,
            text,
        ) {
            unsafe {
                imgui::sys::ImDrawList_AddText_FontPtr(
                    positioned_layer.raw_draw_list(),
                    imgui::sys::igGetFont(),
                    size,
                    imgui::sys::ImVec2 {
                        x: pos[0],
                        y: pos[1],
                    },
                    imgui::ImColor32::from_rgba_f32s(color[0], color[1], color[2], color[3])
                        .to_bits(),
                    text.as_ptr().cast(),
                    text.as_ptr().add(text.len()).cast(),
                    wrap_width.max(0.0),
                    std::ptr::null(),
                );
            }
        }
    }

    /// Query whether `key` is currently held down on the active UI frame.
    pub fn is_key_down(&self, key: UiKey) -> bool {
        self.ui().is_key_down(key.to_imgui())
    }

    /// Query whether `key` was newly pressed (non-repeating) on the active UI frame.
    pub fn is_key_pressed_no_repeat(&self, key: UiKey) -> bool {
        self.ui().is_key_pressed_no_repeat(key.to_imgui())
    }

    /// Query whether mouse `button` was clicked on the active UI frame.
    pub fn is_mouse_clicked(&self, button: crate::ui::UiMouseButton) -> bool {
        self.ui().is_mouse_clicked(button)
    }

    /// Query whether mouse `button` is currently held down on the active UI frame.
    pub fn is_mouse_down(&self, button: crate::ui::UiMouseButton) -> bool {
        self.ui().is_mouse_down(button)
    }

    /// Query whether mouse `button` was released on the active UI frame.
    pub fn is_mouse_released(&self, button: crate::ui::UiMouseButton) -> bool {
        self.ui().is_mouse_released(button)
    }

    pub fn mouse_delta(&self) -> [f32; 2] {
        self.ui().io().mouse_delta
    }

    /// Whether the host window has lost focus on the current UI frame.
    pub fn app_focus_lost(&self) -> bool {
        self.ui().io().app_focus_lost
    }

    /// Whether the active UI wants to capture keyboard input.
    pub fn want_capture_keyboard(&self) -> bool {
        self.ui().io().want_capture_keyboard
    }

    /// Execute `body` with the registered game font for `size` pushed, if available.
    pub fn with_game_font<R>(&self, size: usize, body: impl FnOnce() -> R) -> R {
        let ui = self.ui();
        let _font = crate::imgui::game_font(size).map(|f| ui.push_font(f));
        body()
    }

    /// Measure `text` at `size` pixels using the currently active UI font.
    pub fn calc_text_size_at(&self, text: &str, size: f32) -> [f32; 2] {
        if let Some(bounds) =
            self.imgui_context
                .measure_cached_text(self.ui().current_font().id(), size, 0., text)
        {
            return bounds;
        }
        let mut out = imgui::sys::ImVec2 { x: 0.0, y: 0.0 };
        unsafe {
            let font = imgui::sys::igGetFont();
            imgui::sys::ImFont_CalcTextSizeA(
                &mut out,
                font,
                size,
                f32::MAX,
                0.0,
                text.as_ptr().cast(),
                text.as_ptr().add(text.len()).cast(),
                std::ptr::null_mut(),
            );
        }
        [out.x, out.y]
    }

    /// Push a clip rectangle on `layer` for the duration of `body`.
    pub fn with_layer_clip_rect<R>(
        &self,
        layer: UiDrawLayer,
        rect: crate::ui::UiRect,
        body: impl FnOnce() -> R,
    ) -> R {
        let positioned_layer = match layer {
            UiDrawLayer::Background => crate::imgui::PositionedDrawLayer::Background,
            UiDrawLayer::Window => crate::imgui::PositionedDrawLayer::Window,
            UiDrawLayer::Foreground => crate::imgui::PositionedDrawLayer::Foreground,
        };
        unsafe {
            let list = positioned_layer.raw_draw_list();
            imgui::sys::ImDrawList_PushClipRect(
                list,
                [rect.x, rect.y].into(),
                [rect.x + rect.width, rect.y + rect.height].into(),
                true,
            );
            let result = body();
            imgui::sys::ImDrawList_PopClipRect(list);
            result
        }
    }

    /// Execute `body` with a [`UiSurface`] backed by a 1-based local `sprites` slice on `layer`.
    pub fn with_sprite_table_surface<R>(
        &self,
        layer: UiDrawLayer,
        elapsed: f32,
        sprites: &[Rc<Sprite>],
        body: impl FnOnce(&dyn UiSurface) -> R,
    ) -> R {
        struct SpriteTableSurface<'a> {
            manager: &'a UiManager,
            layer: UiDrawLayer,
            elapsed: f32,
            sprites: &'a [Rc<Sprite>],
        }

        impl UiSurface for SpriteTableSurface<'_> {
            fn dpi_scale(&self) -> f32 {
                1.0
            }

            fn delta_time(&self) -> f32 {
                self.manager.ui().io().delta_time
            }

            fn elapsed_time(&self) -> f32 {
                self.elapsed
            }

            fn draw_sprite(&self, sprite: crate::ui::UiSprite, rect: crate::ui::UiRect) {
                let Some(idx) = sprite
                    .texture_id
                    .checked_sub(1)
                    .and_then(|v| usize::try_from(v).ok())
                else {
                    return;
                };
                let Some(tex) = self.sprites.get(idx) else {
                    return;
                };
                self.manager.draw_sprite_on_layer(
                    self.layer,
                    tex,
                    [rect.x, rect.y],
                    [rect.width, rect.height],
                    [sprite.uv[0], sprite.uv[1]],
                    [sprite.uv[2], sprite.uv[3]],
                    [1.0; 4],
                );
            }

            fn draw_texture(&self, texture_id: i32, rect: crate::ui::UiRect) {
                self.draw_sprite(
                    crate::ui::UiSprite {
                        texture_id,
                        uv: [0.0, 0.0, 1.0, 1.0],
                    },
                    rect,
                );
            }

            fn draw_rect_filled(&self, rect: crate::ui::UiRect, color: [f32; 4], rounding: f32) {
                self.manager.draw_rect_filled_on_layer(
                    self.layer,
                    [rect.x, rect.y],
                    [rect.x + rect.width, rect.y + rect.height],
                    color,
                    rounding,
                );
            }

            fn clip_rect(&self, rect: crate::ui::UiRect, body: &mut dyn FnMut()) {
                self.manager.with_layer_clip_rect(self.layer, rect, body);
            }

            fn text_width(&self, size: f32, text: &str) -> f32 {
                let ui = self.manager.ui();
                let base = ui.current_font_size().max(f32::EPSILON);
                ui.calc_text_size(text)[0] * size / base
            }

            fn text_height(&self, size: f32, _wrap_width: f32, _text: &str) -> f32 {
                size
            }

            fn draw_text(
                &self,
                x: f32,
                y: f32,
                size: f32,
                wrap_width: f32,
                color: [f32; 4],
                text: &str,
            ) {
                self.manager
                    .draw_layer_text(self.layer, [x, y], size, wrap_width, color, text);
            }
        }

        let surface = SpriteTableSurface {
            manager: self,
            layer,
            elapsed,
            sprites,
        };
        body(&surface)
    }

    /// Present a video player frame in a borderless window sized to `window_size`,
    /// centering the video at `target_size`.
    pub fn show_video_window(
        &self,
        video_player: &mut crate::rendering::VideoPlayer,
        texture: Option<crate::ui::VideoFrameHandle>,
        window_size: [f32; 2],
        target_size: [f32; 2],
    ) -> Option<crate::ui::VideoFrameHandle> {
        let ui = self.ui();
        let mut next = None;
        ui.window("video")
            .size(window_size, imgui::Condition::Always)
            .position([0.0, 0.0], imgui::Condition::Always)
            .always_auto_resize(false)
            .draw_background(false)
            .scrollable(false)
            .no_decoration()
            .movable(false)
            .build(|| {
                if let Some(frame) = video_player.get_texture(texture) {
                    ui.set_cursor_pos([
                        (window_size[0] - target_size[0]) * 0.5,
                        (window_size[1] - target_size[1]) * 0.5,
                    ]);
                    imgui::Image::new(frame.0, target_size).build(ui);
                    next = Some(frame);
                }
            });
        next
    }

    /// Present a video player frame scaled to fit the current viewport while
    /// preserving aspect ratio (optionally cropping 4:3 letterbox bars to 16:9).
    pub fn play_movie(
        &self,
        video_player: &mut crate::rendering::VideoPlayer,
        texture: Option<crate::ui::VideoFrameHandle>,
        source_size: (u32, u32),
        remove_black_bars: bool,
    ) -> Option<crate::ui::VideoFrameHandle> {
        let window_size = self.ui().io().display_size;
        let (source_w, source_h) = source_size;
        let w_scale = window_size[0] / source_w as f32;
        let h_scale = if remove_black_bars {
            let new_source_h = source_w * 9 / 16;
            window_size[1] / new_source_h as f32
        } else {
            window_size[1] / source_h as f32
        };
        let scale = w_scale.min(h_scale);
        let target_size = [source_w as f32 * scale, source_h as f32 * scale];
        self.show_video_window(video_player, texture, window_size, target_size)
    }

    /// Execute `body` inside a backend-independent immediate-mode window.
    pub fn with_immediate_window<R>(
        &self,
        title: &str,
        options: crate::ui::ImmediateWindowOptions,
        body: impl FnOnce(&crate::ui::ImmediateUi<'_>) -> R,
    ) -> Option<R> {
        crate::ui::ImmediateUi::run_window(
            self.ui(),
            &self.imgui_context,
            self.texture_resolver(),
            self.dpi_scale,
            title,
            options,
            body,
        )
    }

    /// Elapsed UI time in seconds on the active frame.
    pub fn time(&self) -> f64 {
        self.ui().time()
    }

    /// Open a named modal/popup on the active UI frame.
    pub fn open_popup(&self, id: &str) {
        self.ui().open_popup(id);
    }

    /// Execute `body` inside a named modal popup if it is currently open.
    pub fn with_modal_popup<R>(
        &self,
        title: &str,
        body: impl FnOnce(&crate::ui::ImmediateUi<'_>) -> R,
    ) -> Option<R> {
        crate::ui::ImmediateUi::run_modal_popup(
            self.ui(),
            &self.imgui_context,
            self.texture_resolver(),
            self.dpi_scale,
            title,
            body,
        )
    }

    /// Execute `body` with a backend-independent [`UiSurface`] pinned to `layer`.
    pub fn with_surface<R>(&self, layer: UiDrawLayer, body: impl FnOnce(&dyn UiSurface) -> R) -> R {
        let mut textures = self.texture_resolver();
        let surface = ImguiUiSurface::new(
            self.ui(),
            Some(self.imgui_context.as_ref()),
            textures
                .as_mut()
                .map(|resolver| resolver as &mut dyn TextureResolver),
            layer,
            self.dpi_scale,
        );
        body(&surface)
    }

    /// Render an interactive retained UI inspector for the active frame.
    pub fn draw_inspector(
        &self,
        inspector: &mut UiInspector,
        frame: Option<&UiInspectionFrame>,
        space: UiInspectionSpace,
        pointer_over_presentation: Option<bool>,
    ) {
        let ui = self.ui();
        let over = pointer_over_presentation.unwrap_or(!ui.io().want_capture_mouse);
        inspector.draw_with_pick_region(ui, frame, space, over);
    }

    /// Render a read-only retained UI inspector for the active frame.
    pub fn draw_passive_inspector(&self, frame: &UiInspectionFrame) {
        UiInspector::draw_passive(self.ui(), frame);
    }
}

impl UiFrameHost for UiManager {
    fn input(&self) -> UiFrameInput {
        self.frame_input()
    }

    fn with_surface(&self, layer: UiDrawLayer, body: &mut dyn FnMut(&dyn UiSurface)) {
        UiManager::with_surface(self, layer, |surface| body(surface));
    }

    fn draw_inspector(
        &self,
        inspector: &mut UiInspector,
        frame: Option<&UiInspectionFrame>,
        space: UiInspectionSpace,
        pointer_over_presentation: Option<bool>,
    ) {
        UiManager::draw_inspector(self, inspector, frame, space, pointer_over_presentation);
    }

    fn draw_passive_inspector(&self, frame: &UiInspectionFrame) {
        UiManager::draw_passive_inspector(self, frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imgui::backend;

    #[test]
    fn active_frame_is_cleared_on_return_and_unwind() {
        let manager = UiManager::new_headless();
        backend::with_context_mut(&manager, |context| {
            context.set_ini_filename(None);
            context.fonts().build_rgba32_texture();
            context.io_mut().display_size = [64., 64.];
        });

        manager.run_frame(1. / 60., |ui| {
            backend::with_current_ui(&manager, |active| assert!(std::ptr::eq(ui, active)));
        });
        assert!(manager.active_ui.get().is_none());
        backend::with_context_mut(&manager, |context| {
            context.render();
        });

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            manager.run_frame(1. / 60., |_| std::panic::panic_any(42));
        }));
        assert_eq!(result.unwrap_err().downcast_ref::<i32>(), Some(&42));
        assert!(manager.active_ui.get().is_none());
        backend::with_context_mut(&manager, |context| {
            context.render();
        });
    }
}
