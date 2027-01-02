//! Rendering & measurement surface abstraction for [`crate::ui::UiTree`].
//!
//! `radiance::ui` never touches `UiManager` or `imgui::sys` directly. Instead,
//! all drawing and text measurement goes through [`UiSurface`], whose primary
//! implementation is `ComRc<IUiHost>`. Game crates may wrap `ComRc<IUiHost>` (or
//! a lightweight local adapter) to resolve opaque [`UiVisual::Symbol`] IDs or
//! play UI sound effects.

use std::cell::RefCell;

use crosscom::{ComRc, IAction, IActionImpl};

use crate::comdef::IUiHost;

use super::{
    UiInspectionFrame, UiInspectionSpace, UiInspector, UiPaintContext, UiPointer, UiRect, UiSprite,
    UiVisual,
};

/// Backend-independent texture identifier for retained UI painting.
/// Wraps the engine/sprite resource ID resolved by the active UI backend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct UiTextureId(pub i32);

/// Backend-independent font selector for retained UI painting and measurement.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UiFont {
    /// Default regular game/UI font.
    #[default]
    Regular,
    /// Game-shipped large font slot.
    GameLarge,
    /// Game-shipped small font slot.
    GameSmall,
    /// Active surface/container font (e.g. inherited inside an embedded panel).
    Current,
    /// Surface-defined native font role index.
    Native(i32),
}

/// Target drawing layer for a retained UI presentation surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UiDrawLayer {
    #[default]
    Background,
    Foreground,
    Window,
}

/// Blend mode for retained UI sprite/overlay draws.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum UiBlendMode {
    #[default]
    Alpha,
    Additive,
    Cutout(f32),
    Dissolve {
        threshold: f32,
        mask: Option<UiSprite>,
    },
}

/// Backend-independent viewport dimensions and framebuffer scale.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiViewport {
    pub size: [f32; 2],
    pub framebuffer_scale: [f32; 2],
}

/// Backend-independent frame input snapshot acquired from a Radiance-owned host.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiFrameInput {
    pub viewport: UiViewport,
    pub pointer: UiPointer,
    pub want_capture_mouse: bool,
    pub enter_pressed: bool,
    pub space_pressed: bool,
    pub escape_pressed: bool,
    /// Any physical keyboard key or mouse button pressed this frame (no repeat).
    pub any_physical_input_pressed: bool,
}

/// Radiance-owned entry point for frame input, layer-scoped surfaces, and
/// retained UI inspector rendering, without exposing the rendering backend.
pub trait UiFrameHost {
    fn input(&self) -> UiFrameInput;

    fn viewport(&self) -> UiViewport {
        self.input().viewport
    }

    /// Execute `body` with a `UiSurface` bound to `layer`.
    fn with_surface(&self, layer: UiDrawLayer, body: &mut dyn FnMut(&dyn UiSurface));

    /// Override the backend mouse cursor for the current frame (`None` hides it).
    fn set_mouse_cursor(&self, _cursor: Option<crate::ui::UiCursor>) {}

    /// Render an interactive retained UI inspector using the host backend.
    fn draw_inspector(
        &self,
        inspector: &mut UiInspector,
        frame: Option<&UiInspectionFrame>,
        space: UiInspectionSpace,
        pointer_over_presentation: Option<bool>,
    );

    /// Render a passive (read-only) retained UI inspector using the host backend.
    fn draw_passive_inspector(&self, frame: &UiInspectionFrame);
}

/// Minimal drawing and text-measurement surface consumed by [`crate::ui::UiTree`].
/// The surface supplies the game's font for both measurement and drawing.
pub trait UiSurface {
    fn dpi_scale(&self) -> f32;
    fn delta_time(&self) -> f32;

    /// Monotonic elapsed seconds for [`UiVisual::Animated`] sampling.
    fn elapsed_time(&self) -> f32 {
        0.0
    }

    /// Logical viewport size and framebuffer scale of this presentation surface.
    fn viewport(&self) -> UiViewport {
        UiViewport::default()
    }

    /// Whether `texture` can be resolved by this surface's active backend.
    fn has_texture(&self, _texture: UiTextureId) -> bool {
        true
    }

    fn draw_sprite(&self, sprite: UiSprite, rect: UiRect);

    fn draw_sprite_tinted(&self, sprite: UiSprite, rect: UiRect, _color: [f32; 4]) {
        self.draw_sprite(sprite, rect);
    }

    fn draw_sprite_blended(
        &self,
        sprite: UiSprite,
        rect: UiRect,
        color: [f32; 4],
        _rotation: f32,
        _blend: UiBlendMode,
    ) {
        self.draw_sprite_tinted(sprite, rect, color);
    }

    fn draw_rect_filled(&self, _rect: UiRect, _color: [f32; 4], _rounding: f32) {}

    fn draw_rect_stroked(&self, rect: UiRect, color: [f32; 4], thickness: f32, _rounding: f32) {
        self.draw_outline(rect, thickness, color);
    }

    fn draw_outline(&self, _rect: UiRect, _thickness: f32, _color: [f32; 4]) {}

    /// Resolve and draw an opaque game-specific symbol ID (e.g. PAL5 `uvlist` picture ID).
    fn draw_symbol(&self, _id: u32, _rect: UiRect) {}

    /// Draw a full `[0, 0, 1, 1]` texture into `rect`.
    fn draw_texture(&self, texture_id: i32, rect: UiRect);

    /// Execute `body` with rendering clipped to `rect`.
    fn clip_rect(&self, rect: UiRect, body: &mut dyn FnMut());

    /// Replace the active clip for a draw that intentionally extends beyond its container.
    /// Backends without replacement support may intersect with the active clip instead.
    fn clip_rect_replacing(&self, rect: UiRect, body: &mut dyn FnMut()) {
        self.clip_rect(rect, body);
    }

    /// Single-line width of `text` at `size` logical pixels.
    fn text_width(&self, size: f32, text: &str) -> f32;

    /// Height of `text` at `size` pixels, wrapping at `wrap_width` (`<= 0.0` = unwrapped).
    fn text_height(&self, size: f32, wrap_width: f32, text: &str) -> f32;

    /// Measure `text` with an explicit backend-independent [`UiFont`].
    /// `size: None` uses the font's active pixel size.
    fn measure_text_with_font(
        &self,
        _font: UiFont,
        size: Option<f32>,
        wrap_width: f32,
        text: &str,
    ) -> [f32; 2] {
        let px = size.unwrap_or(16.0);
        [
            self.text_width(px, text),
            self.text_height(px, wrap_width, text),
        ]
    }

    /// Draw `text` at `(x, y)` in `size` pixels, wrapping at `wrap_width` (`<= 0.0` = unwrapped).
    fn draw_text(&self, x: f32, y: f32, size: f32, wrap_width: f32, color: [f32; 4], text: &str);

    /// Draw positioned text with an explicit backend-independent [`UiFont`].
    /// `size: None` uses the font's active pixel size.
    fn draw_text_with_font(
        &self,
        font: UiFont,
        [x, y]: [f32; 2],
        size: Option<f32>,
        wrap_width: f32,
        color: [f32; 4],
        text: &str,
    ) {
        let px = size.unwrap_or(16.0);
        match font {
            UiFont::Native(role) if wrap_width <= 0.0 => {
                self.draw_font_line(role, [x, y], px, color, text);
            }
            _ if wrap_width <= 0.0 => {
                self.draw_caption_line(x, y, px, color, text);
            }
            _ => self.draw_text(x, y, px, wrap_width, color, text),
        }
    }

    /// Draw an authored line in the surface's regular UI font, without wrapping.
    fn draw_caption_line(&self, x: f32, y: f32, size: f32, color: [f32; 4], text: &str) {
        self.draw_text(x, y, size, 0., color, text);
    }

    /// Draw a line using a surface-defined font role, falling back to its regular font.
    fn draw_font_line(&self, _role: i32, [x, y]: [f32; 2], size: f32, color: [f32; 4], text: &str) {
        self.draw_caption_line(x, y, size, color, text);
    }

    /// Optional UI sound effect hook (e.g. button click / hover sound ID).
    fn play_sound(&self, _sound_id: u32) {}
}

/// Scoped painting handle for a retained custom-paint node.
///
/// Inherits the node's screen-space origin, scale, opacity, and target drawing
/// layer without exposing backend draw lists, raw texture handles, or input.
#[derive(Clone, Copy)]
pub struct UiPaintScope<'a> {
    surface: &'a dyn UiSurface,
    bounds: UiRect,
    logical_size: [f32; 2],
    scale: [f32; 2],
    opacity: f32,
}

impl<'a> UiPaintScope<'a> {
    pub fn new(surface: &'a dyn UiSurface, ctx: UiPaintContext) -> Self {
        Self {
            surface,
            bounds: ctx.bounds,
            logical_size: ctx.logical_size,
            scale: ctx.scale,
            opacity: 1.0,
        }
    }

    pub fn bounds(&self) -> UiRect {
        self.bounds
    }

    pub fn local_bounds(&self) -> UiRect {
        UiRect::new(0.0, 0.0, self.logical_size[0], self.logical_size[1])
    }

    pub fn scale(&self) -> [f32; 2] {
        self.scale
    }

    pub fn with_opacity(mut self, opacity: f32) -> Self {
        self.opacity *= opacity.clamp(0.0, 1.0);
        self
    }

    fn map_rect(&self, local: UiRect) -> UiRect {
        local.scaled_xy([self.bounds.x, self.bounds.y], self.scale)
    }

    fn map_point(&self, local: [f32; 2]) -> [f32; 2] {
        [
            self.bounds.x + local[0] * self.scale[0],
            self.bounds.y + local[1] * self.scale[1],
        ]
    }

    fn modulate(&self, mut color: [f32; 4]) -> [f32; 4] {
        color[3] *= self.opacity;
        color
    }

    pub fn sprite(&self, sprite: UiSprite, local_rect: UiRect) {
        self.sprite_tinted(sprite, local_rect, [1.0; 4]);
    }

    pub fn sprite_tinted(&self, sprite: UiSprite, local_rect: UiRect, color: [f32; 4]) {
        self.surface
            .draw_sprite_tinted(sprite, self.map_rect(local_rect), self.modulate(color));
    }

    pub fn sprite_blended(
        &self,
        sprite: UiSprite,
        local_rect: UiRect,
        color: [f32; 4],
        rotation: f32,
        blend: UiBlendMode,
    ) {
        self.surface.draw_sprite_blended(
            sprite,
            self.map_rect(local_rect),
            self.modulate(color),
            rotation,
            blend,
        );
    }

    pub fn fill_rect(&self, local_rect: UiRect, color: [f32; 4], rounding: f32) {
        self.surface.draw_rect_filled(
            self.map_rect(local_rect),
            self.modulate(color),
            rounding * self.scale[0].min(self.scale[1]),
        );
    }

    pub fn stroke_rect(&self, local_rect: UiRect, color: [f32; 4], thickness: f32, rounding: f32) {
        let s = self.scale[0].min(self.scale[1]);
        self.surface.draw_rect_stroked(
            self.map_rect(local_rect),
            self.modulate(color),
            thickness * s,
            rounding * s,
        );
    }

    pub fn text(
        &self,
        font: UiFont,
        local_pos: [f32; 2],
        size: Option<f32>,
        color: [f32; 4],
        text: &str,
    ) {
        self.text_wrapped(font, local_pos, size, 0.0, color, text);
    }

    pub fn text_wrapped(
        &self,
        font: UiFont,
        local_pos: [f32; 2],
        size: Option<f32>,
        wrap_width: f32,
        color: [f32; 4],
        text: &str,
    ) {
        let s = self.scale[0].min(self.scale[1]);
        self.surface.draw_text_with_font(
            font,
            self.map_point(local_pos),
            size.map(|px| px * s),
            wrap_width * self.scale[0],
            self.modulate(color),
            text,
        );
    }

    pub fn clip(&self, local_rect: UiRect, body: impl FnOnce(&UiPaintScope<'a>)) {
        let mut body = Some(body);
        self.surface.clip_rect(self.map_rect(local_rect), &mut || {
            if let Some(body) = body.take() {
                body(self);
            }
        });
    }

    pub fn clip_replacing(&self, local_rect: UiRect, body: impl FnOnce(&UiPaintScope<'a>)) {
        let mut body = Some(body);
        self.surface
            .clip_rect_replacing(self.map_rect(local_rect), &mut || {
                if let Some(body) = body.take() {
                    body(self);
                }
            });
    }
}

/// Draw any [`UiVisual`] onto `surface` at unit scale (`1.0`).
pub fn draw_visual(surface: &dyn UiSurface, visual: &UiVisual, rect: UiRect) {
    draw_visual_scaled(surface, visual, rect, 1.0);
}

/// Draw any [`UiVisual`] onto `surface` with logical-to-screen `scale` (used by `NineSlice`).
pub fn draw_visual_scaled(surface: &dyn UiSurface, visual: &UiVisual, rect: UiRect, scale: f32) {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    match visual {
        UiVisual::None => {}
        UiVisual::Sprite(sprite) => surface.draw_sprite(*sprite, rect),
        UiVisual::Outline { color, thickness } => {
            surface.draw_outline(rect, thickness * scale, *color);
        }
        UiVisual::Animated(seq) => {
            if let Some(sprite) = seq.sample(surface.elapsed_time()) {
                surface.draw_sprite(sprite, rect);
            }
        }
        UiVisual::NineSlice(nine) => {
            let s = scale.max(0.0);
            let l = (nine.edges[0] * s).min(rect.width * 0.5);
            let t = (nine.edges[1] * s).min(rect.height * 0.5);
            let r = (nine.edges[2] * s).min((rect.width - l).max(0.0));
            let b = (nine.edges[3] * s).min((rect.height - t).max(0.0));
            let xs = [
                rect.x,
                rect.x + l,
                rect.x + rect.width - r,
                rect.x + rect.width,
            ];
            let ys = [
                rect.y,
                rect.y + t,
                rect.y + rect.height - b,
                rect.y + rect.height,
            ];
            for row in 0..3 {
                let h = ys[row + 1] - ys[row];
                if h <= 0.0 {
                    continue;
                }
                for col in 0..3 {
                    let w = xs[col + 1] - xs[col];
                    if w <= 0.0 {
                        continue;
                    }
                    let sprite = nine.slices[row * 3 + col];
                    if sprite.texture_id != 0 {
                        surface.draw_sprite(sprite, UiRect::new(xs[col], ys[row], w, h));
                    }
                }
            }
        }
        UiVisual::Symbol(id) => surface.draw_symbol(*id, rect),
    }
}

/// Synchronous `IAction` trampoline used only within `IUiHost::clip_rect`.
struct ScopedAction {
    // Safety: `IUiHost::clip_rect` invokes the action synchronously before returning.
    callback: RefCell<Option<*mut dyn FnMut()>>,
}

ComObject_UiScopedAction!(super::ScopedAction);

impl IActionImpl for ScopedAction {
    fn invoke(&self) {
        if let Some(ptr) = *self.callback.borrow() {
            // SAFETY: pointer is live for the duration of the enclosing `clip_rect` call.
            unsafe { (*ptr)() };
        }
    }
}

impl UiSurface for ComRc<IUiHost> {
    fn dpi_scale(&self) -> f32 {
        IUiHost::dpi_scale(self)
    }

    fn delta_time(&self) -> f32 {
        IUiHost::delta_time(self)
    }

    fn elapsed_time(&self) -> f32 {
        self.time_milliseconds() as f32 * 0.001
    }

    fn draw_sprite(&self, sprite: UiSprite, rect: UiRect) {
        self.image_rect(
            sprite.texture_id,
            rect.x,
            rect.y,
            rect.x + rect.width,
            rect.y + rect.height,
            sprite.uv[0],
            sprite.uv[1],
            sprite.uv[2],
            sprite.uv[3],
        );
    }

    fn draw_sprite_tinted(&self, sprite: UiSprite, rect: UiRect, [r, g, b, a]: [f32; 4]) {
        self.image_rect_tinted(
            sprite.texture_id,
            rect.x,
            rect.y,
            rect.x + rect.width,
            rect.y + rect.height,
            sprite.uv[0],
            sprite.uv[1],
            sprite.uv[2],
            sprite.uv[3],
            r,
            g,
            b,
            a,
        );
    }

    fn draw_sprite_blended(
        &self,
        sprite: UiSprite,
        rect: UiRect,
        [r, g, b, a]: [f32; 4],
        _rotation: f32,
        blend: UiBlendMode,
    ) {
        match blend {
            UiBlendMode::Additive => {
                self.image_rect_additive(
                    sprite.texture_id,
                    rect.x,
                    rect.y,
                    rect.x + rect.width,
                    rect.y + rect.height,
                    sprite.uv[0],
                    sprite.uv[1],
                    sprite.uv[2],
                    sprite.uv[3],
                    r,
                    g,
                    b,
                    a,
                );
            }
            _ => self.draw_sprite_tinted(sprite, rect, [r, g, b, a]),
        }
    }

    fn draw_rect_filled(&self, rect: UiRect, [r, g, b, a]: [f32; 4], _rounding: f32) {
        IUiHost::fill_rect(
            self,
            rect.x,
            rect.y,
            rect.x + rect.width,
            rect.y + rect.height,
            r,
            g,
            b,
            a,
        );
    }

    fn draw_texture(&self, texture_id: i32, rect: UiRect) {
        self.image_rect(
            texture_id,
            rect.x,
            rect.y,
            rect.x + rect.width,
            rect.y + rect.height,
            0.0,
            0.0,
            1.0,
            1.0,
        );
    }

    fn draw_outline(&self, rect: UiRect, thickness: f32, [r, g, b, a]: [f32; 4]) {
        let UiRect {
            x,
            y,
            width,
            height,
        } = rect;
        let t = thickness.clamp(0., width.min(height) * 0.5);
        let (right, bottom) = (x + width, y + height);
        self.fill_rect(x, y, right, y + t, r, g, b, a);
        self.fill_rect(x, bottom - t, right, bottom, r, g, b, a);
        self.fill_rect(x, y + t, x + t, bottom - t, r, g, b, a);
        self.fill_rect(right - t, y + t, right, bottom - t, r, g, b, a);
    }

    fn clip_rect(&self, rect: UiRect, body: &mut dyn FnMut()) {
        // Erase the lifetime strictly for the synchronous `IUiHost::clip_rect` call.
        let raw: *mut (dyn FnMut() + '_) = body;
        let erased: *mut (dyn FnMut() + 'static) = unsafe { std::mem::transmute(raw) };
        let action: ComRc<IAction> = ComRc::from_object(ScopedAction {
            callback: RefCell::new(Some(erased)),
        });
        IUiHost::clip_rect(
            self,
            rect.x,
            rect.y,
            rect.x + rect.width,
            rect.y + rect.height,
            action,
        );
    }

    fn text_width(&self, size: f32, text: &str) -> f32 {
        self.text_width_size(size, text)
    }

    fn text_height(&self, size: f32, wrap_width: f32, text: &str) -> f32 {
        self.text_height_size(size, wrap_width, text)
    }

    fn draw_text(
        &self,
        x: f32,
        y: f32,
        size: f32,
        wrap_width: f32,
        [r, g, b, a]: [f32; 4],
        text: &str,
    ) {
        self.text_at_size_wrapped(x, y, size, wrap_width, r, g, b, a, text);
    }

    fn draw_caption_line(&self, x: f32, y: f32, size: f32, [r, g, b, a]: [f32; 4], text: &str) {
        self.text_at_size(x, y, size, r, g, b, a, text);
    }

    fn draw_font_line(
        &self,
        role: i32,
        [x, y]: [f32; 2],
        size: f32,
        [r, g, b, a]: [f32; 4],
        text: &str,
    ) {
        self.text_at_native(role, x, y, size, 0., 0., r, g, b, a, text);
    }
}

#[cfg(test)]
pub(crate) mod mock {
    use std::cell::RefCell;

    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    pub enum DrawOp {
        Sprite(UiSprite, UiRect),
        Symbol(u32, UiRect),
        Texture(i32, UiRect),
        ClipStart(UiRect),
        ClipEnd,
        Text {
            x: f32,
            y: f32,
            size: f32,
            wrap_width: f32,
            color: [f32; 4],
            text: String,
        },
        Sound(u32),
    }

    #[derive(Default)]
    pub struct MockUiSurface {
        pub dpi: f32,
        pub dt: f32,
        pub elapsed: f32,
        pub ops: RefCell<Vec<DrawOp>>,
    }

    impl MockUiSurface {
        pub fn new() -> Self {
            Self {
                dpi: 1.0,
                dt: 1.0 / 60.0,
                elapsed: 0.0,
                ops: RefCell::new(Vec::new()),
            }
        }

        pub fn ops(&self) -> Vec<DrawOp> {
            self.ops.borrow().clone()
        }
    }

    impl UiSurface for MockUiSurface {
        fn dpi_scale(&self) -> f32 {
            self.dpi
        }

        fn delta_time(&self) -> f32 {
            self.dt
        }

        fn elapsed_time(&self) -> f32 {
            self.elapsed
        }

        fn draw_sprite(&self, sprite: UiSprite, rect: UiRect) {
            self.ops.borrow_mut().push(DrawOp::Sprite(sprite, rect));
        }

        fn draw_symbol(&self, id: u32, rect: UiRect) {
            self.ops.borrow_mut().push(DrawOp::Symbol(id, rect));
        }

        fn draw_texture(&self, texture_id: i32, rect: UiRect) {
            self.ops
                .borrow_mut()
                .push(DrawOp::Texture(texture_id, rect));
        }

        fn clip_rect(&self, rect: UiRect, body: &mut dyn FnMut()) {
            self.ops.borrow_mut().push(DrawOp::ClipStart(rect));
            body();
            self.ops.borrow_mut().push(DrawOp::ClipEnd);
        }

        fn text_width(&self, size: f32, text: &str) -> f32 {
            text.chars().count() as f32 * size * 0.75
        }

        fn text_height(&self, size: f32, wrap_width: f32, text: &str) -> f32 {
            if wrap_width <= 0.0 {
                return size;
            }
            let width = self.text_width(size, text);
            let lines = (width / wrap_width).ceil().max(1.0);
            lines * size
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
            self.ops.borrow_mut().push(DrawOp::Text {
                x,
                y,
                size,
                wrap_width,
                color,
                text: text.to_string(),
            });
        }

        fn play_sound(&self, sound_id: u32) {
            self.ops.borrow_mut().push(DrawOp::Sound(sound_id));
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    enum ScopeOp {
        Fill(UiRect, [f32; 4], f32),
        Stroke(UiRect, [f32; 4], f32, f32),
        SpriteTinted(UiSprite, UiRect, [f32; 4]),
        Text(UiFont, [f32; 2], Option<f32>, [f32; 4], String),
    }

    #[derive(Default)]
    struct ScopeSurface(RefCell<Vec<ScopeOp>>);

    impl UiSurface for ScopeSurface {
        fn dpi_scale(&self) -> f32 {
            1.
        }
        fn delta_time(&self) -> f32 {
            1. / 60.
        }
        fn elapsed_time(&self) -> f32 {
            0.
        }
        fn draw_sprite(&self, _: UiSprite, _: UiRect) {}
        fn draw_sprite_tinted(&self, sprite: UiSprite, rect: UiRect, color: [f32; 4]) {
            self.0
                .borrow_mut()
                .push(ScopeOp::SpriteTinted(sprite, rect, color));
        }
        fn draw_symbol(&self, _: u32, _: UiRect) {}
        fn draw_texture(&self, _: i32, _: UiRect) {}
        fn draw_rect_filled(&self, rect: UiRect, color: [f32; 4], rounding: f32) {
            self.0
                .borrow_mut()
                .push(ScopeOp::Fill(rect, color, rounding));
        }
        fn draw_rect_stroked(&self, rect: UiRect, color: [f32; 4], thickness: f32, rounding: f32) {
            self.0
                .borrow_mut()
                .push(ScopeOp::Stroke(rect, color, thickness, rounding));
        }
        fn clip_rect(&self, _: UiRect, body: &mut dyn FnMut()) {
            body();
        }
        fn text_width(&self, size: f32, text: &str) -> f32 {
            text.len() as f32 * size * 0.5
        }
        fn text_height(&self, size: f32, _: f32, _: &str) -> f32 {
            size
        }
        fn draw_text(&self, _: f32, _: f32, _: f32, _: f32, _: [f32; 4], _: &str) {}
        fn draw_text_with_font(
            &self,
            font: UiFont,
            pos: [f32; 2],
            size: Option<f32>,
            _wrap_width: f32,
            color: [f32; 4],
            text: &str,
        ) {
            self.0
                .borrow_mut()
                .push(ScopeOp::Text(font, pos, size, color, text.to_string()));
        }
    }

    #[test]
    fn paint_scope_maps_local_geometry_to_surface_coordinates() {
        let surface = ScopeSurface::default();
        let ctx = UiPaintContext {
            id: 1,
            bounds: UiRect::new(100., 50., 200., 80.),
            logical_bounds: UiRect::new(0., 0., 100., 160.),
            logical_size: [100., 160.],
            scale: [2., 0.5],
            hovered: false,
            pressed: false,
            focused: false,
            enabled: true,
        };
        let scope = UiPaintScope::new(&surface, ctx);
        scope.fill_rect(UiRect::new(5., 10., 20., 40.), [1., 0., 0., 0.8], 4.);
        scope.stroke_rect(UiRect::new(0., 0., 10., 20.), [0., 1., 0., 1.], 2., 3.);
        scope.sprite_tinted(
            UiSprite::new(UiTextureId(7), [0., 0., 1., 1.]),
            UiRect::new(1., 2., 3., 4.),
            [1., 1., 1., 0.6],
        );
        scope.text(
            UiFont::GameSmall,
            [3., 6.],
            Some(12.),
            [1., 1., 1., 0.5],
            "hi",
        );

        let ops = surface.0.borrow();
        assert_eq!(
            *ops,
            vec![
                ScopeOp::Fill(UiRect::new(110., 55., 40., 20.), [1., 0., 0., 0.8], 2.),
                ScopeOp::Stroke(UiRect::new(100., 50., 20., 10.), [0., 1., 0., 1.], 1., 1.5),
                ScopeOp::SpriteTinted(
                    UiSprite::new(UiTextureId(7), [0., 0., 1., 1.]),
                    UiRect::new(102., 51., 6., 2.),
                    [1., 1., 1., 0.6],
                ),
                ScopeOp::Text(
                    UiFont::GameSmall,
                    [106., 53.],
                    Some(6.),
                    [1., 1., 1., 0.5],
                    "hi".to_string(),
                ),
            ]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::mock::{DrawOp, MockUiSurface};
    use super::*;
    use crate::ui::UiNineSlice;

    #[test]
    fn nine_slice_scales_edges_and_stretches_center() {
        let surface = MockUiSurface::new();
        let slices = std::array::from_fn(|i| UiSprite {
            texture_id: (i + 1) as i32,
            uv: [0.0, 0.0, 1.0, 1.0],
        });
        let visual = UiVisual::nine_slice(UiNineSlice {
            slices,
            edges: [10.0, 10.0, 10.0, 10.0],
        });
        draw_visual_scaled(
            &surface,
            &visual,
            UiRect::new(100.0, 50.0, 200.0, 100.0),
            2.0,
        );
        let ops = surface.ops();
        assert_eq!(ops.len(), 9);
        // Top-left corner: 20×20 (10 * scale 2)
        assert_eq!(
            ops[0],
            DrawOp::Sprite(slices[0], UiRect::new(100.0, 50.0, 20.0, 20.0))
        );
        // Center: 160×60
        assert_eq!(
            ops[4],
            DrawOp::Sprite(slices[4], UiRect::new(120.0, 70.0, 160.0, 60.0))
        );
        // Bottom-right corner: 20×20 at (280, 130)
        assert_eq!(
            ops[8],
            DrawOp::Sprite(slices[8], UiRect::new(280.0, 130.0, 20.0, 20.0))
        );
    }
}
