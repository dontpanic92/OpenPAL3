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
pub trait UiSurface {
    fn dpi_scale(&self) -> f32;
    fn delta_time(&self) -> f32;

    /// Monotonic elapsed seconds for [`UiVisual::Animated`] sampling.
    fn elapsed_time(&self) -> f32 {
        0.0
    }

    fn draw_sprite(&self, sprite: UiSprite, rect: UiRect);

    /// Resolve and draw an opaque game-specific symbol ID (e.g. PAL5 `uvlist` picture ID).
    fn draw_symbol(&self, _id: u32, _rect: UiRect) {}

    /// Draw a full `[0, 0, 1, 1]` texture into `rect`.
    fn draw_texture(&self, texture_id: i32, rect: UiRect);

    /// Execute `body` with rendering clipped to `rect`.
    fn clip_rect(&self, rect: UiRect, body: &mut dyn FnMut());

    /// Single-line width of `text` at `size` pixels.
    fn text_width(&self, size: f32, text: &str) -> f32;

    /// Height of `text` at `size` pixels, wrapping at `wrap_width` (`<= 0.0` = unwrapped).
    fn text_height(&self, size: f32, wrap_width: f32, text: &str) -> f32;

    /// Draw `text` at `(x, y)` in `size` pixels, wrapping at `wrap_width` (`<= 0.0` = unwrapped).
    fn draw_text(&self, x: f32, y: f32, size: f32, wrap_width: f32, color: [f32; 4], text: &str);

    /// Optional UI sound effect hook (e.g. button click / hover sound ID).
    fn play_sound(&self, _sound_id: u32) {}
}

/// Draw any [`UiVisual`] onto `surface`.
pub fn draw_visual(surface: &dyn UiSurface, visual: &UiVisual, rect: UiRect) {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    match visual {
        UiVisual::None => {}
        UiVisual::Sprite(sprite) => surface.draw_sprite(*sprite, rect),
        UiVisual::Animated(seq) => {
            if let Some(sprite) = seq.sample(surface.elapsed_time()) {
                surface.draw_sprite(sprite, rect);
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

    fn draw_text(&self, x: f32, y: f32, size: f32, wrap_width: f32, color: [f32; 4], text: &str) {
        self.text_at_size_wrapped(
            x, y, size, wrap_width, color[0], color[1], color[2], color[3], text,
        );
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
            text.chars().count() as f32 * size * 0.5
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
