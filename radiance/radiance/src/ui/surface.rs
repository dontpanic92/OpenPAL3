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

use super::{UiRect, UiSprite, UiVisual};

/// Minimal drawing and text-measurement surface consumed by [`crate::ui::UiTree`].
/// The surface supplies the game's font for both measurement and drawing.
pub trait UiSurface {
    fn dpi_scale(&self) -> f32;
    fn delta_time(&self) -> f32;

    /// Monotonic elapsed seconds for [`UiVisual::Animated`] sampling.
    fn elapsed_time(&self) -> f32 {
        0.0
    }

    fn draw_sprite(&self, sprite: UiSprite, rect: UiRect);

    fn draw_outline(&self, _rect: UiRect, _thickness: f32, _color: [f32; 4]) {}

    /// Resolve and draw an opaque game-specific symbol ID (e.g. PAL5 `uvlist` picture ID).
    fn draw_symbol(&self, _id: u32, _rect: UiRect) {}

    /// Draw a full `[0, 0, 1, 1]` texture into `rect`.
    fn draw_texture(&self, texture_id: i32, rect: UiRect);

    /// Execute `body` with rendering clipped to `rect`.
    fn clip_rect(&self, rect: UiRect, body: &mut dyn FnMut());

    /// Single-line width of `text` at `size` logical pixels.
    fn text_width(&self, size: f32, text: &str) -> f32;

    /// Height of `text` at `size` pixels, wrapping at `wrap_width` (`<= 0.0` = unwrapped).
    fn text_height(&self, size: f32, wrap_width: f32, text: &str) -> f32;

    /// Draw `text` at `(x, y)` in `size` pixels, wrapping at `wrap_width` (`<= 0.0` = unwrapped).
    fn draw_text(&self, x: f32, y: f32, size: f32, wrap_width: f32, color: [f32; 4], text: &str);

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
