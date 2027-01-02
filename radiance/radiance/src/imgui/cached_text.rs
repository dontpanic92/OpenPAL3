use std::rc::Rc;

use imgui::{FontId, Ui, sys};

use super::PositionedDrawLayer;
use crate::{
    rendering::ComponentFactory,
    ui::{TextConstraints, TextResolveError, UiTextFaceId, UiTextService},
};

struct FaceBinding {
    fonts: Vec<FontId>,
    face_id: UiTextFaceId,
}

/// Thin ImGui adapter over [`UiTextService`], mapping `imgui::FontId` slots to
/// Radiance-owned text faces and emitting resolved glyph quads to draw lists.
pub(super) struct CachedText {
    bindings: Vec<FaceBinding>,
    service: UiTextService,
}

impl CachedText {
    pub(super) fn new(factory: Rc<dyn ComponentFactory>) -> Self {
        Self {
            bindings: Vec::new(),
            service: UiTextService::new(factory),
        }
    }

    pub(super) fn register(&mut self, fonts: Vec<FontId>, bytes: &[u8]) -> Option<UiTextFaceId> {
        let face_id = self.service.register_face(bytes)?;
        self.bindings.push(FaceBinding { fonts, face_id });
        Some(face_id)
    }

    pub(super) fn register_fallback(&mut self, bytes: &[u8]) {
        if let Some(face_id) = self.service.register_face(bytes) {
            self.service.push_fallback(face_id);
        }
    }

    pub(super) fn push_fallback(&mut self, face_id: UiTextFaceId) {
        self.service.push_fallback(face_id);
    }

    pub(super) fn begin_frame(&mut self) {
        self.service.begin_deferred_frame();
    }

    pub(super) fn finish_frame(&mut self) {
        self.service.finish_deferred_frame();
    }

    fn face_id(&self, font: FontId) -> Option<UiTextFaceId> {
        self.bindings
            .iter()
            .find(|binding| binding.fonts.contains(&font))
            .map(|binding| binding.face_id)
    }

    pub(super) fn measure(
        &self,
        font: FontId,
        size: f32,
        wrap_width: f32,
        text: &str,
    ) -> Option<[f32; 2]> {
        let face_id = self.face_id(font)?;
        self.service.measure(face_id, size, wrap_width, text)
    }

    pub(super) fn draw(
        &mut self,
        ui: &Ui,
        layer: PositionedDrawLayer,
        [x, y]: [f32; 2],
        size: f32,
        wrap_width: f32,
        color: [f32; 4],
        text: &str,
    ) -> bool {
        if size <= 0. || ![x, y, size, wrap_width].into_iter().all(f32::is_finite) {
            return false;
        }
        let Some(face_id) = self.face_id(ui.current_font().id()) else {
            return false;
        };
        let Some(layout) = self
            .service
            .layout(face_id, size, TextConstraints { wrap_width }, text)
        else {
            return false;
        };
        let mut clip_min = sys::ImVec2::default();
        let mut clip_max = sys::ImVec2::default();
        unsafe {
            let draw = layer.raw_draw_list();
            sys::ImDrawList_GetClipRectMin(&mut clip_min, draw);
            sys::ImDrawList_GetClipRectMax(&mut clip_max, draw);
        }
        let clip = Some(([clip_min.x, clip_min.y], [clip_max.x, clip_max.y]));
        let quads = match self.service.resolve_quads(&layout, [x, y], clip) {
            Ok(quads) => quads,
            Err(TextResolveError::FrameNotBegun) => return false,
            Err(TextResolveError::Upload(error)) => {
                log::warn!("cached UI text glyph upload failed: {error}");
                return false;
            }
        };

        let draw = layer.draw_list(ui);
        for quad in quads {
            let [u0, v0, u1, v1] = quad.uv;
            draw.add_image(
                imgui::TextureId::new(quad.texture.raw()),
                quad.min,
                quad.max,
            )
            .uv_min([u0, v0])
            .uv_max([u1, v1])
            .col(color)
            .build();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::GlyphAtlasTextureId;
    use crate::ui::glyph_rasterizer::{GlyphFace, RasterSize};

    #[test]
    fn positioned_layout_prefers_a_word_boundary_and_keeps_explicit_lines() {
        let face = GlyphFace::new(radiance_assets::FONT_SOURCE_HAN_SERIF.to_vec(), 0).unwrap();
        let size = RasterSize::from_pixels(18.).unwrap();
        let width = |text: &str| {
            text.chars()
                .map(|ch| {
                    let id = face.glyph_id(if ch == '\t' { ' ' } else { ch }).unwrap();
                    face.advance(id, size) * if ch == '\t' { 4. } else { 1. }
                })
                .sum::<f32>()
        };
        let mut service = UiTextService::new(Rc::new(UnusedTestFactory::default()));
        let face_id = service
            .register_face(radiance_assets::FONT_SOURCE_HAN_SERIF)
            .unwrap();
        let layout = service
            .layout(
                face_id,
                18.,
                TextConstraints {
                    wrap_width: width("ab c") + 0.01,
                },
                "ab cd\r\n永",
            )
            .unwrap();
        assert_eq!(layout.lines.len(), 3);
        for (line, text) in layout.lines.iter().zip(["ab", "cd", "永"]) {
            assert!((line.width - width(text)).abs() < 0.01);
            let ids: Vec<_> = line
                .glyphs
                .iter()
                .filter(|glyph| glyph.has_ink)
                .map(|glyph| glyph.glyph_id)
                .collect();
            assert_eq!(
                ids,
                text.chars()
                    .map(|ch| face.glyph_id(ch).unwrap())
                    .collect::<Vec<_>>()
            );
        }
    }

    struct UnusedTestFactory {
        next_tex: std::cell::Cell<usize>,
        batch_begins: std::cell::Cell<usize>,
        batch_ends: std::cell::Cell<usize>,
        uploads: Rc<std::cell::Cell<usize>>,
    }

    impl Default for UnusedTestFactory {
        fn default() -> Self {
            Self {
                next_tex: std::cell::Cell::new(0),
                batch_begins: std::cell::Cell::new(0),
                batch_ends: std::cell::Cell::new(0),
                uploads: Rc::new(std::cell::Cell::new(0)),
            }
        }
    }

    struct MockGlyphPage {
        id: GlyphAtlasTextureId,
        uploads: Rc<std::cell::Cell<usize>>,
    }

    impl crate::rendering::GlyphAtlasPage for MockGlyphPage {
        fn texture_id(&self) -> GlyphAtlasTextureId {
            self.id
        }

        fn upload(
            &mut self,
            _origin: [u16; 2],
            _extent: [u16; 2],
            _coverage: &[u8],
        ) -> Result<(), Box<dyn std::error::Error>> {
            self.uploads.set(self.uploads.get() + 1);
            Ok(())
        }
    }

    impl ComponentFactory for UnusedTestFactory {
        fn create_glyph_atlas_page(
            &self,
            _extent: [u16; 2],
        ) -> Result<Box<dyn crate::rendering::GlyphAtlasPage>, Box<dyn std::error::Error>> {
            let id = self.next_tex.get() + 1;
            self.next_tex.set(id);
            Ok(Box::new(MockGlyphPage {
                id: GlyphAtlasTextureId::from_raw(id),
                uploads: self.uploads.clone(),
            }))
        }

        fn try_begin_upload_batch(&self) -> Result<(), crate::rendering::UploadBatchError> {
            self.batch_begins.set(self.batch_begins.get() + 1);
            Ok(())
        }

        fn try_end_upload_batch(&self) -> Result<(), crate::rendering::UploadBatchError> {
            self.batch_ends.set(self.batch_ends.get() + 1);
            Ok(())
        }

        fn create_rendering_component(
            &self,
            _: Vec<crate::rendering::RenderObjectHandle>,
        ) -> crate::rendering::RenderingComponent {
            unimplemented!()
        }
        fn create_render_object(
            &self,
            _: crate::rendering::VertexBuffer,
            _: Vec<u32>,
            _: &crate::rendering::MaterialDef,
            _: bool,
        ) -> crate::rendering::RenderObjectHandle {
            unimplemented!()
        }
        fn create_texture(
            &self,
            _: &crate::rendering::TextureDef,
        ) -> Box<dyn crate::rendering::Texture> {
            unimplemented!()
        }
        fn create_imgui_texture(
            &self,
            _: &[u8],
            _: u32,
            _: u32,
            _: u32,
            _: Option<imgui::TextureId>,
        ) -> (Box<dyn crate::rendering::Texture>, imgui::TextureId) {
            unimplemented!()
        }
        fn remove_imgui_texture(&self, _: Option<imgui::TextureId>) {}
        fn create_video_player(&self) -> Box<crate::rendering::VideoPlayer> {
            unimplemented!()
        }
    }

    #[test]
    fn minimal_atlas_omits_cjk_while_cached_text_renders_mixed_language_text() {
        let context = crate::imgui::ImguiContext::new_headless_minimal_atlas();
        assert!(context.minimal_atlas());
        {
            let mut ctx = context.context_mut();
            ctx.io_mut().display_size = [320., 400.];
            let _ = ctx.fonts().build_rgba32_texture();
        }
        let factory = Rc::new(UnusedTestFactory::default());
        context.enable_cached_text(factory.clone());

        let text = "HP 100 永国\u{10FFFF}";
        let paint = |ui: &Ui| {
            assert!(unsafe {
                sys::ImFont_FindGlyphNoFallback(sys::igGetFont(), '永' as u32).is_null()
            });
            assert!(context.draw_cached_text(
                ui,
                PositionedDrawLayer::Foreground,
                [8., 8.],
                18.,
                0.,
                [1.; 4],
                text,
            ));
            ui.window("widgets")
                .position([0., 40.], imgui::Condition::Always)
                .size([200., 320.], imgui::Condition::Always)
                .build(|| {
                    let widgets = crate::imgui::CachedWidgets::new(&context, ui);
                    let _wrap = ui.push_text_wrap_pos_with_pos(ui.cursor_pos()[0] + 34.);
                    let start = ui.cursor_screen_pos();
                    widgets.text_wrapped("天地玄黄");
                    assert!(ui.item_rect_max()[1] - start[1] >= 2. * ui.current_font_size());
                    widgets.selectable_with_size("選擇", false, [90., 20.]);
                    widgets.progress_bar(0.5, [95., 25.], Some("進度"));
                });
        };
        context.draw_ui(1. / 60., paint);
        let count_cached_draws = || {
            context
                .context_mut()
                .render()
                .draw_lists()
                .flat_map(|list| list.commands())
                .filter(|command| {
                    matches!(command, imgui::DrawCmd::Elements { cmd_params, .. }
                        if cmd_params.texture_id.id() > 0)
                })
                .count()
        };
        let cold_draws = count_cached_draws();
        assert!(cold_draws >= 4, "{cold_draws} cached draw commands");

        assert_eq!(factory.batch_begins.get(), 1);
        assert_eq!(factory.batch_ends.get(), 1);
        let uploads = factory.uploads.get();
        assert!(uploads >= 14);

        context.draw_ui(1. / 60., paint);
        assert_eq!(count_cached_draws(), cold_draws);
        assert_eq!(factory.uploads.get(), uploads);
        assert_eq!(factory.batch_begins.get(), 1);
        assert_eq!(factory.batch_ends.get(), 1);
    }
}
