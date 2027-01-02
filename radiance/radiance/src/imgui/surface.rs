use std::cell::RefCell;

use imgui::{FontId, ImColor32, Key, MouseButton, Ui, sys};

use crate::ui::{
    UiBlendMode, UiDrawLayer, UiFont, UiFrameHost, UiFrameInput, UiInspectionFrame,
    UiInspectionSpace, UiInspector, UiPointer, UiRect, UiSprite, UiSurface, UiTextureId,
    UiViewport,
};

use super::{
    GameFontSize, ImguiContext, PositionedDrawLayer, TextureResolver,
    additive::{OverlayBlend, OverlayImage, OverlayMask, add_inline_image},
    game_font, native_game_font_at, regular_game_font,
};

impl From<UiDrawLayer> for PositionedDrawLayer {
    fn from(layer: UiDrawLayer) -> Self {
        match layer {
            UiDrawLayer::Background => Self::Background,
            UiDrawLayer::Foreground => Self::Foreground,
            UiDrawLayer::Window => Self::Window,
        }
    }
}

/// Acquire a backend-independent frame input snapshot from the active ImGui frame.
pub fn frame_input(ui: &Ui) -> UiFrameInput {
    let mut pointer = UiPointer::new(
        ui.io().mouse_pos,
        ui.is_mouse_down(MouseButton::Left),
        ui.is_mouse_clicked(MouseButton::Left),
    );
    pointer.released = ui.is_mouse_released(MouseButton::Left);
    let any_physical_input_pressed = Key::VARIANTS
        .into_iter()
        .take_while(|&key| key != Key::GamepadStart)
        .any(|key| ui.is_key_pressed_no_repeat(key))
        || [
            MouseButton::Left,
            MouseButton::Right,
            MouseButton::Middle,
            MouseButton::Extra1,
            MouseButton::Extra2,
        ]
        .into_iter()
        .any(|button| ui.is_mouse_clicked(button));
    UiFrameInput {
        viewport: UiViewport {
            size: ui.io().display_size,
            framebuffer_scale: ui.io().display_framebuffer_scale,
        },
        pointer,
        want_capture_mouse: ui.io().want_capture_mouse,
        enter_pressed: ui.is_key_pressed_no_repeat(Key::Enter),
        space_pressed: ui.is_key_pressed_no_repeat(Key::Space),
        escape_pressed: ui.is_key_pressed_no_repeat(Key::Escape),
        any_physical_input_pressed,
    }
}

/// ImGui-backed [`UiSurface`] pinned to a single [`UiDrawLayer`].
///
/// Consumers paint exclusively through [`UiSurface`] / [`crate::ui::UiPaintScope`]
/// and cannot access `imgui::Ui`, `imgui::sys`, or switch draw lists.
pub struct ImguiUiSurface<'ui, 'tex> {
    ui: &'ui Ui,
    context: Option<&'ui ImguiContext>,
    textures: RefCell<Option<&'tex mut dyn TextureResolver>>,
    layer: UiDrawLayer,
    dpi_scale: f32,
}

impl<'ui, 'tex> ImguiUiSurface<'ui, 'tex> {
    pub fn new(
        ui: &'ui Ui,
        context: Option<&'ui ImguiContext>,
        textures: Option<&'tex mut dyn TextureResolver>,
        layer: UiDrawLayer,
        dpi_scale: f32,
    ) -> Self {
        Self {
            ui,
            context,
            textures: RefCell::new(textures),
            layer,
            dpi_scale: if dpi_scale.is_finite() && dpi_scale > 0.0 {
                dpi_scale
            } else {
                1.0
            },
        }
    }

    fn draw_layer(&self) -> PositionedDrawLayer {
        self.layer.into()
    }

    fn resolve_texture(&self, id: i32) -> Option<imgui::TextureId> {
        self.textures
            .borrow_mut()
            .as_mut()
            .and_then(|resolver| resolver.resolve(i64::from(id)))
    }

    fn resolve_font(&self, font: UiFont) -> Option<FontId> {
        match font {
            UiFont::Regular => Some(regular_game_font(self.ui)),
            UiFont::GameLarge => game_font(GameFontSize::LARGE),
            UiFont::GameSmall => game_font(GameFontSize::SMALL),
            UiFont::Current => None,
            UiFont::Native(role) => usize::try_from(role)
                .ok()
                .and_then(native_game_font_at)
                .map(|(id, ..)| id)
                .or_else(|| Some(regular_game_font(self.ui))),
        }
    }

    fn with_clip(&self, rect: UiRect, intersect: bool, body: &mut dyn FnMut()) {
        struct ClipGuard(PositionedDrawLayer);
        impl Drop for ClipGuard {
            fn drop(&mut self) {
                unsafe { sys::ImDrawList_PopClipRect(self.0.raw_draw_list()) };
            }
        }
        let layer = self.draw_layer();
        unsafe {
            sys::ImDrawList_PushClipRect(
                layer.raw_draw_list(),
                [rect.x, rect.y].into(),
                [rect.x + rect.width, rect.y + rect.height].into(),
                intersect,
            );
        }
        let _guard = ClipGuard(layer);
        body();
    }
}

impl UiSurface for ImguiUiSurface<'_, '_> {
    fn dpi_scale(&self) -> f32 {
        self.dpi_scale
    }

    fn delta_time(&self) -> f32 {
        self.ui.io().delta_time
    }

    fn elapsed_time(&self) -> f32 {
        self.ui.time() as f32
    }

    fn viewport(&self) -> UiViewport {
        UiViewport {
            size: self.ui.io().display_size,
            framebuffer_scale: self.ui.io().display_framebuffer_scale,
        }
    }

    fn has_texture(&self, texture: UiTextureId) -> bool {
        self.resolve_texture(texture.0).is_some()
    }

    fn draw_sprite(&self, sprite: UiSprite, rect: UiRect) {
        self.draw_sprite_tinted(sprite, rect, [1.0; 4]);
    }

    fn draw_sprite_tinted(&self, sprite: UiSprite, rect: UiRect, [r, g, b, a]: [f32; 4]) {
        let Some(texture) = self.resolve_texture(sprite.texture_id) else {
            return;
        };
        self.draw_layer()
            .draw_list(self.ui)
            .add_image(
                texture,
                [rect.x, rect.y],
                [rect.x + rect.width, rect.y + rect.height],
            )
            .uv_min([sprite.uv[0], sprite.uv[1]])
            .uv_max([sprite.uv[2], sprite.uv[3]])
            .col(ImColor32::from_rgba_f32s(r, g, b, a))
            .build();
    }

    fn draw_sprite_blended(
        &self,
        sprite: UiSprite,
        rect: UiRect,
        color: [f32; 4],
        rotation: f32,
        blend: UiBlendMode,
    ) {
        match blend {
            UiBlendMode::Alpha if rotation == 0.0 => self.draw_sprite_tinted(sprite, rect, color),
            UiBlendMode::Alpha => {
                let Some(texture) = self.resolve_texture(sprite.texture_id) else {
                    return;
                };
                let cx = rect.x + rect.width * 0.5;
                let cy = rect.y + rect.height * 0.5;
                let (sin, cos) = rotation.sin_cos();
                let point = |x: f32, y: f32| {
                    [
                        cx + (x - cx) * cos - (y - cy) * sin,
                        cy + (x - cx) * sin + (y - cy) * cos,
                    ]
                };
                let [u0, v0, u1, v1] = sprite.uv;
                let [r, g, b, a] = color;
                self.draw_layer()
                    .draw_list(self.ui)
                    .add_image_quad(
                        texture,
                        point(rect.x, rect.y),
                        point(rect.x + rect.width, rect.y),
                        point(rect.x + rect.width, rect.y + rect.height),
                        point(rect.x, rect.y + rect.height),
                    )
                    .uv([u0, v0], [u1, v0], [u1, v1], [u0, v1])
                    .col(ImColor32::from_rgba_f32s(r, g, b, a))
                    .build();
            }
            UiBlendMode::Additive | UiBlendMode::Cutout(_) | UiBlendMode::Dissolve { .. } => {
                let Some(texture) = self.resolve_texture(sprite.texture_id) else {
                    return;
                };
                let overlay_blend = match blend {
                    UiBlendMode::Additive => OverlayBlend::Additive,
                    UiBlendMode::Cutout(cutoff) => OverlayBlend::Cutout(cutoff),
                    UiBlendMode::Dissolve { threshold, mask } => {
                        let mask = if let Some(mask) = mask {
                            let Some(texture) = self.resolve_texture(mask.texture_id) else {
                                return;
                            };
                            Some(OverlayMask {
                                texture,
                                uv: mask.uv,
                            })
                        } else {
                            None
                        };
                        OverlayBlend::Dissolve { threshold, mask }
                    }
                    UiBlendMode::Alpha => unreachable!(),
                };
                let image = OverlayImage {
                    texture,
                    rect: [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height],
                    uv: sprite.uv,
                    color,
                    rotation,
                    blend: overlay_blend,
                };
                add_inline_image(self.draw_layer(), image);
            }
        }
    }

    fn draw_rect_filled(&self, rect: UiRect, [r, g, b, a]: [f32; 4], rounding: f32) {
        self.draw_layer()
            .draw_list(self.ui)
            .add_rect(
                [rect.x, rect.y],
                [rect.x + rect.width, rect.y + rect.height],
                ImColor32::from_rgba_f32s(r, g, b, a),
            )
            .rounding(rounding)
            .filled(true)
            .build();
    }

    fn draw_rect_stroked(
        &self,
        rect: UiRect,
        [r, g, b, a]: [f32; 4],
        thickness: f32,
        rounding: f32,
    ) {
        self.draw_layer()
            .draw_list(self.ui)
            .add_rect(
                [rect.x, rect.y],
                [rect.x + rect.width, rect.y + rect.height],
                ImColor32::from_rgba_f32s(r, g, b, a),
            )
            .rounding(rounding)
            .thickness(thickness)
            .build();
    }

    fn draw_outline(&self, rect: UiRect, thickness: f32, color: [f32; 4]) {
        self.draw_rect_stroked(rect, color, thickness, 0.0);
    }

    fn draw_texture(&self, texture_id: i32, rect: UiRect) {
        self.draw_sprite(
            UiSprite {
                texture_id,
                uv: [0.0, 0.0, 1.0, 1.0],
            },
            rect,
        );
    }

    fn clip_rect(&self, rect: UiRect, body: &mut dyn FnMut()) {
        self.with_clip(rect, true, body);
    }

    fn clip_rect_replacing(&self, rect: UiRect, body: &mut dyn FnMut()) {
        self.with_clip(rect, false, body);
    }

    fn text_width(&self, size: f32, text: &str) -> f32 {
        self.measure_text_with_font(UiFont::Regular, Some(size), 0.0, text)[0]
    }

    fn text_height(&self, size: f32, wrap_width: f32, text: &str) -> f32 {
        self.measure_text_with_font(UiFont::Regular, Some(size), wrap_width, text)[1]
    }

    fn measure_text_with_font(
        &self,
        font: UiFont,
        size: Option<f32>,
        wrap_width: f32,
        text: &str,
    ) -> [f32; 2] {
        if text.is_empty() {
            return [0.0, size.unwrap_or(0.0)];
        }
        let _font = self.resolve_font(font).map(|id| self.ui.push_font(id));
        let px = size.unwrap_or_else(|| self.ui.current_font_size());
        if !px.is_finite() || px <= 0.0 {
            return [0.0, 0.0];
        }
        if let Some(bounds) = self.context.and_then(|context| {
            context.measure_cached_text(self.ui.current_font().id(), px, wrap_width, text)
        }) {
            return [bounds[0].ceil(), bounds[1]];
        }
        let base = self.ui.current_font_size();
        let ratio = if base > 0.0 { px / base } else { 1.0 };
        if wrap_width > 0.0 {
            let measured = self
                .ui
                .calc_text_size_with_opts(text, false, wrap_width / ratio);
            [measured[0] * ratio, measured[1] * ratio]
        } else {
            let measured = self.ui.calc_text_size(text);
            [measured[0] * ratio, measured[1] * ratio]
        }
    }

    fn draw_text(&self, x: f32, y: f32, size: f32, wrap_width: f32, color: [f32; 4], text: &str) {
        self.draw_text_with_font(UiFont::Regular, [x, y], Some(size), wrap_width, color, text);
    }

    fn draw_text_with_font(
        &self,
        font: UiFont,
        [x, y]: [f32; 2],
        size: Option<f32>,
        wrap_width: f32,
        color: [f32; 4],
        text: &str,
    ) {
        if text.is_empty()
            || !x.is_finite()
            || !y.is_finite()
            || !wrap_width.is_finite()
            || size.is_some_and(|px| !px.is_finite() || px <= 0.0)
        {
            return;
        }
        let _font = self.resolve_font(font).map(|id| self.ui.push_font(id));
        let px = size.unwrap_or_else(|| self.ui.current_font_size());
        if !px.is_finite() || px <= 0.0 {
            return;
        }
        if self.context.is_some_and(|context| {
            context.draw_cached_text(
                self.ui,
                self.draw_layer(),
                [x, y],
                px,
                wrap_width,
                color,
                text,
            )
        }) {
            return;
        }
        let [r, g, b, a] = color;
        let packed = ImColor32::from_rgba_f32s(r, g, b, a).to_bits();
        unsafe {
            sys::ImDrawList_AddText_FontPtr(
                self.draw_layer().raw_draw_list(),
                sys::igGetFont(),
                px,
                sys::ImVec2 { x, y },
                packed,
                text.as_ptr().cast(),
                text.as_ptr().add(text.len()).cast(),
                wrap_width.max(0.0),
                std::ptr::null(),
            );
        }
    }
}

/// Radiance-owned [`UiFrameHost`] backed by an active `&imgui::Ui` frame.
pub struct ImguiFrameHost<'a> {
    ui: &'a Ui,
    context: Option<&'a ImguiContext>,
    textures: RefCell<Option<&'a mut dyn TextureResolver>>,
    dpi_scale: f32,
}

impl<'a> ImguiFrameHost<'a> {
    pub fn new(
        ui: &'a Ui,
        context: Option<&'a ImguiContext>,
        textures: Option<&'a mut dyn TextureResolver>,
        dpi_scale: f32,
    ) -> Self {
        Self {
            ui,
            context,
            textures: RefCell::new(textures),
            dpi_scale,
        }
    }
}

impl UiFrameHost for ImguiFrameHost<'_> {
    fn input(&self) -> UiFrameInput {
        frame_input(self.ui)
    }

    fn with_surface(&self, layer: UiDrawLayer, body: &mut dyn FnMut(&dyn UiSurface)) {
        let mut textures = self.textures.borrow_mut();
        let resolver = textures
            .as_mut()
            .map(|resolver| &mut **resolver as &mut dyn TextureResolver);
        let surface = ImguiUiSurface::new(self.ui, self.context, resolver, layer, self.dpi_scale);
        body(&surface);
    }

    fn set_mouse_cursor(&self, cursor: Option<crate::ui::UiCursor>) {
        self.ui.set_mouse_cursor(cursor.map(|c| c.to_imgui()));
    }

    fn draw_inspector(
        &self,
        inspector: &mut UiInspector,
        frame: Option<&UiInspectionFrame>,
        space: UiInspectionSpace,
        pointer_over_presentation: Option<bool>,
    ) {
        let over = pointer_over_presentation.unwrap_or(!self.ui.io().want_capture_mouse);
        inspector.draw_with_pick_region(self.ui, frame, space, over);
    }

    fn draw_passive_inspector(&self, frame: &UiInspectionFrame) {
        UiInspector::draw_passive(self.ui, frame);
    }
}

#[cfg(all(test, not(vita)))]
mod tests {
    use super::*;
    use crate::imgui::additive::{inline_image_command, take_inline_images};

    #[test]
    fn special_blends_capture_and_restore_nested_clips_on_inline_commands() {
        struct Resolver;

        impl TextureResolver for Resolver {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::new(id.unsigned_abs() as usize))
            }
        }

        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [200., 160.];
        context.fonts().build_rgba32_texture();
        let ui = context.frame();
        let mut resolver = Resolver;
        let surface =
            ImguiUiSurface::new(ui, None, Some(&mut resolver), UiDrawLayer::Foreground, 1.);
        let rect = UiRect::new(0., 0., 180., 140.);
        let draw = |id, blend| {
            surface.draw_sprite_blended(
                UiSprite::new(UiTextureId(id), [0., 0., 1., 1.]),
                rect,
                [1.; 4],
                0.5,
                blend,
            );
        };
        surface.clip_rect(UiRect::new(10., 20., 90., 80.), &mut || {
            surface.clip_rect(UiRect::new(40., 0., 80., 60.), &mut || {
                for (id, blend) in [
                    (-5, UiBlendMode::Additive),
                    (-7, UiBlendMode::Cutout(0.5)),
                    (
                        -9,
                        UiBlendMode::Dissolve {
                            threshold: 0.5,
                            mask: None,
                        },
                    ),
                ] {
                    draw(id, blend);
                }
                surface.clip_rect_replacing(UiRect::new(5., 3., 160., 120.), &mut || {
                    draw(-11, UiBlendMode::Additive);
                });
                draw(-13, UiBlendMode::Additive);
            });
        });
        let inline = take_inline_images();
        let data = context.render();
        let list = data
            .draw_lists()
            .next()
            .expect("marker-only foreground draw list");
        let commands: Vec<_> = list
            .commands()
            .map(|command| {
                let imgui::DrawCmd::RawCallback { callback, raw_cmd } = command else {
                    panic!("expected inline blend marker");
                };
                let (index, clip) = unsafe { inline_image_command(callback, raw_cmd) }.unwrap();
                (inline[index].texture.id(), clip)
            })
            .collect();
        assert_eq!(
            commands,
            [
                (5, [40., 20., 100., 60.]),
                (7, [40., 20., 100., 60.]),
                (9, [40., 20., 100., 60.]),
                (11, [5., 3., 165., 123.]),
                (13, [40., 20., 100., 60.]),
            ]
        );
    }
}
