use std::{num::NonZeroU64, rc::Rc};

use imgui::{FontId, Ui, sys};

use super::PositionedDrawLayer;
use crate::{
    rendering::ComponentFactory,
    ui::{
        glyph_atlas::{GlyphKey, InsertError, RenderGlyphError, RenderedGlyphAtlas},
        glyph_rasterizer::{GlyphFace, RasterSize},
    },
};

struct Face {
    fonts: Vec<FontId>,
    outline: GlyphFace,
}

pub(super) struct CachedText {
    faces: Vec<Face>,
    atlas: RenderedGlyphAtlas,
    factory: Rc<dyn ComponentFactory>,
    serial: u64,
    upload_failed: bool,
}

impl CachedText {
    pub(super) fn new(factory: Rc<dyn ComponentFactory>) -> Self {
        Self {
            faces: Vec::new(),
            atlas: RenderedGlyphAtlas::new([512, 512], 4).expect("valid glyph atlas budget"),
            factory,
            serial: 0,
            upload_failed: false,
        }
    }

    pub(super) fn register(&mut self, fonts: Vec<FontId>, bytes: &[u8]) {
        match GlyphFace::new(bytes.to_vec(), 0) {
            Ok(outline) => self.faces.push(Face { fonts, outline }),
            Err(error) => log::warn!("register cached UI face: {error}"),
        }
    }

    pub(super) fn begin_frame(&mut self) {
        self.serial += 1;
    }

    fn face(&self, font: FontId) -> Option<(usize, &GlyphFace)> {
        self.faces
            .iter()
            .enumerate()
            .find(|(_, face)| face.fonts.contains(&font))
            .map(|(index, face)| (index, &face.outline))
    }

    pub(super) fn measure(
        &self,
        font: FontId,
        size: f32,
        wrap_width: f32,
        text: &str,
    ) -> Option<[f32; 2]> {
        if self.upload_failed {
            return None;
        }
        let (_, face) = self.face(font)?;
        let size_key = RasterSize::from_pixels(size)?;
        if wrap_width <= 0. && !text.contains('\n') {
            let width = text
                .chars()
                .filter(|&ch| ch != '\r')
                .try_fold(0., |width, ch| {
                    Some(width + glyph_step(face, size_key, ch)?.1)
                })?;
            return Some([width, size]);
        }
        let lines = layout(face, size_key, wrap_width, text)?;
        let width = lines.iter().map(|line| line.width).fold(0., f32::max);
        Some([width, lines.len() as f32 * size])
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
        if self.upload_failed
            || size <= 0.
            || ![x, y, size, wrap_width].into_iter().all(f32::is_finite)
        {
            return false;
        }
        let Some(serial) = NonZeroU64::new(self.serial) else {
            return false;
        };
        let Some(size_key) = RasterSize::from_pixels(size) else {
            return false;
        };
        let font_id = ui.current_font().id();
        let Some((face_index, face)) = self
            .faces
            .iter()
            .enumerate()
            .find(|(_, face)| face.fonts.contains(&font_id))
        else {
            return false;
        };
        let face = &face.outline;
        let Some(lines) = layout(face, size_key, wrap_width, text) else {
            return false;
        };
        let ascent = face.line_metrics(size_key).ascent;
        let mut clip_min = sys::ImVec2::default();
        let mut clip_max = sys::ImVec2::default();
        unsafe {
            let draw = layer.raw_draw_list();
            sys::ImDrawList_GetClipRectMin(&mut clip_min, draw);
            sys::ImDrawList_GetClipRectMax(&mut clip_max, draw);
        }
        let mut frame = self
            .atlas
            .begin_ordered_frame(serial, self.factory.as_ref())
            .expect("current UI frame serial");
        let (x, y) = (x.floor(), y.floor());
        let mut quads = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            let top = y + index as f32 * size;
            if top - size > clip_max.y {
                break;
            }
            if top + size * 2. < clip_min.y {
                continue;
            }
            for &(glyph_id, advance, has_ink) in &line.glyphs {
                if !has_ink {
                    continue;
                }
                let key = GlyphKey {
                    font_instance: face_index as u32,
                    glyph_id,
                    size: size_key,
                };
                match frame.resolve(key, face) {
                    Ok(Some(glyph)) => {
                        let [dx, dy] = glyph.offset;
                        let [w, h] = glyph.extent.map(f32::from);
                        let min = [x + advance + dx as f32, top + ascent + dy as f32];
                        let max = [min[0] + w, min[1] + h];
                        if max[0] >= clip_min.x
                            && min[0] <= clip_max.x
                            && max[1] >= clip_min.y
                            && min[1] <= clip_max.y
                        {
                            quads.push((glyph, min, max));
                        }
                    }
                    Ok(None) => {}
                    Err(RenderGlyphError::Insert(InsertError::Upload(error))) => {
                        log::warn!("disable cached UI text after glyph upload failure: {error}");
                        self.upload_failed = true;
                        return false;
                    }
                    Err(_) => return false,
                }
            }
        }

        let draw = layer.draw_list(ui);
        for (glyph, min, max) in quads {
            let [u0, v0, u1, v1] = glyph.uv;
            draw.add_image(glyph.texture, min, max)
                .uv_min([u0, v0])
                .uv_max([u1, v1])
                .col(color)
                .build();
        }
        true
    }
}

#[derive(Default)]
struct Line {
    glyphs: Vec<(u16, f32, bool)>,
    width: f32,
}

fn layout(face: &GlyphFace, size: RasterSize, wrap: f32, text: &str) -> Option<Vec<Line>> {
    let mut lines = Vec::new();
    for paragraph in text.strip_suffix('\n').unwrap_or(text).split('\n') {
        let mut line = Line::default();
        let mut wrap_at = None;
        for ch in paragraph.chars().filter(|&ch| ch != '\r') {
            let (id, advance) = glyph_step(face, size, ch)?;
            let blank = ch == ' ' || ch == '\t';
            if wrap > 0. && !line.glyphs.is_empty() && line.width + advance > wrap {
                if let Some((split, before, after)) = wrap_at.take() {
                    let mut tail = line.glyphs.split_off(split);
                    for (_, x, _) in &mut tail {
                        *x -= after;
                    }
                    let next = Line {
                        glyphs: tail,
                        width: line.width - after,
                    };
                    line.width = before;
                    lines.push(std::mem::replace(&mut line, next));
                }
                if !line.glyphs.is_empty() && line.width + advance > wrap {
                    lines.push(std::mem::take(&mut line));
                }
                if blank && line.glyphs.is_empty() {
                    continue;
                }
            }
            if blank {
                let before = wrap_at
                    .filter(|(split, _, _)| *split == line.glyphs.len())
                    .map_or(line.width, |(_, before, _)| before);
                wrap_at = Some((line.glyphs.len() + 1, before, line.width + advance));
            }
            line.glyphs.push((id, line.width, !ch.is_whitespace()));
            line.width += advance;
        }
        lines.push(line);
    }
    Some(lines)
}

fn glyph_step(face: &GlyphFace, size: RasterSize, ch: char) -> Option<(u16, f32)> {
    let id = face.glyph_id(if ch == '\t' { ' ' } else { ch })?;
    let advance = face.advance(id, size) * if ch == '\t' { 4. } else { 1. };
    Some((id, advance))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positioned_layout_prefers_a_word_boundary_and_keeps_explicit_lines() {
        let face = GlyphFace::new(radiance_assets::FONT_SOURCE_HAN_SERIF.to_vec(), 0).unwrap();
        let size = RasterSize::from_pixels(18.).unwrap();
        let width = |text: &str| {
            text.chars()
                .map(|ch| glyph_step(&face, size, ch).unwrap().1)
                .sum::<f32>()
        };
        let lines = layout(&face, size, width("ab c") + 0.01, "ab cd\r\n永").unwrap();
        assert_eq!(lines.len(), 3);
        for (line, text) in lines.iter().zip(["ab", "cd", "永"]) {
            assert!((line.width - width(text)).abs() < 0.01);
            let ids: Vec<_> = line
                .glyphs
                .iter()
                .filter(|glyph| glyph.2)
                .map(|glyph| glyph.0)
                .collect();
            assert_eq!(
                ids,
                text.chars()
                    .map(|ch| face.glyph_id(ch).unwrap())
                    .collect::<Vec<_>>()
            );
        }
    }
}
