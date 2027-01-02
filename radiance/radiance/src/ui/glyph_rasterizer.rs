//! Outline coverage and layout metrics, independent of GPU atlas residency.

use ab_glyph::{Font, FontVec, GlyphId, InvalidFont, OutlinedGlyph, PxScale, ScaleFont, point};
use std::num::NonZeroU32;

/// Rasterization size snapped to a 1/64-pixel grid for cache keys. Pixels refer
/// to the face's ascent-to-descent span, not its em square.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RasterSize(NonZeroU32);

impl RasterSize {
    pub fn from_pixels(pixels: f32) -> Option<Self> {
        let units = (f64::from(pixels) * 64.).round();
        if !(1. ..=f64::from(u32::MAX)).contains(&units) {
            return None;
        }
        NonZeroU32::new(units as u32).map(Self)
    }

    pub fn pixels(self) -> f32 {
        self.0.get() as f32 / 64.
    }
}

pub struct GlyphFace(FontVec);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineMetrics {
    pub ascent: f32,
    /// Signed distance below the baseline (normally nonpositive).
    pub descent: f32,
    pub line_gap: f32,
}

pub struct RasterGlyph {
    /// Pixel offset from the pen's baseline, positive down/right.
    pub offset: [i32; 2],
    pub bitmap: GlyphBitmap,
}

pub struct GlyphBitmap {
    pub extent: [u16; 2],
    /// Tightly packed, row-major Alpha8 coverage.
    pub coverage: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RasterError {
    GlyphTooLarge,
}

impl GlyphFace {
    /// Load an outline face from TTF/OTF bytes or a face index in a collection.
    pub fn new(bytes: Vec<u8>, face_index: u32) -> Result<Self, InvalidFont> {
        FontVec::try_from_vec_and_index(bytes, face_index).map(Self)
    }

    /// `None` for an unmapped character, so the caller can resolve font fallback.
    pub fn glyph_id(&self, character: char) -> Option<u16> {
        let GlyphId(id) = self.0.glyph_id(character);
        (id != 0).then_some(id)
    }

    pub fn advance(&self, id: u16, size: RasterSize) -> f32 {
        self.0.as_scaled(size.pixels()).h_advance(GlyphId(id))
    }

    pub fn line_metrics(&self, size: RasterSize) -> LineMetrics {
        let scaled = self.0.as_scaled(size.pixels());
        LineMetrics {
            ascent: scaled.ascent(),
            descent: scaled.descent(),
            line_gap: scaled.line_gap(),
        }
    }

    fn outline(&self, id: u16, size: RasterSize) -> Option<OutlinedGlyph> {
        self.0.outline_glyph(
            GlyphId(id).with_scale_and_position(PxScale::from(size.pixels()), point(0., 0.)),
        )
    }

    pub(super) fn ink_bounds(&self, id: u16, size: RasterSize) -> Option<([f32; 2], [f32; 2])> {
        let bounds = self.outline(id, size)?.px_bounds();
        Some(([bounds.min.x, bounds.min.y], [bounds.max.x, bounds.max.y]))
    }

    /// `None` denotes a glyph with no ink, e.g. a space. Reject oversize glyphs
    /// before allocating coverage; `max_extent` excludes atlas padding.
    pub fn rasterize(
        &self,
        id: u16,
        size: RasterSize,
        max_extent: [u16; 2],
    ) -> Result<Option<RasterGlyph>, RasterError> {
        let Some(outline) = self.outline(id, size) else {
            return Ok(None);
        };
        let bounds = outline.px_bounds();
        let [width, height] = [bounds.width(), bounds.height()];
        if ![width, height]
            .into_iter()
            .zip(max_extent)
            .all(|(size, max)| (0. ..=f32::from(max)).contains(&size))
        {
            return Err(RasterError::GlyphTooLarge);
        }
        let (width, height) = (width as u16, height as u16);
        if width == 0 || height == 0 {
            return Ok(None);
        }
        let stride = usize::from(width);
        let mut coverage = vec![0; stride * usize::from(height)];
        outline.draw(|x, y, alpha| {
            coverage[y as usize * stride + x as usize] = (alpha.clamp(0., 1.) * 255.).round() as u8;
        });
        Ok(Some(RasterGlyph {
            offset: [bounds.min.x as i32, bounds.min.y as i32],
            bitmap: GlyphBitmap {
                extent: [width, height],
                coverage,
            },
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::glyph_atlas::{GlyphAtlas, GlyphKey};
    use std::num::NonZeroU64;

    #[test]
    fn rasterizes_bundled_cjk_and_preserves_metrics_after_eviction() {
        let face = GlyphFace::new(radiance_assets::FONT_SOURCE_HAN_SERIF.to_vec(), 0).unwrap();
        let size = RasterSize::from_pixels(18.).unwrap();
        let id = face.glyph_id('永').unwrap();
        let advance = face.advance(id, size);
        let mut atlas = GlyphAtlas::new([20, 20], 1).unwrap();
        let mut frame = atlas.begin_frame(NonZeroU64::MIN, 0).unwrap();
        let glyph = face
            .rasterize(id, size, frame.max_glyph_extent())
            .unwrap()
            .unwrap();
        assert!(glyph.offset[1] < 0);
        assert!(glyph.bitmap.coverage.iter().any(|alpha| *alpha > 0));

        let key = GlyphKey {
            font_instance: 1,
            glyph_id: id,
            size,
        };
        let offset = glyph.offset;
        let cached = frame
            .insert::<()>(key, glyph, |_, coverage| {
                assert!(coverage.iter().any(|alpha| *alpha > 0));
                Ok(())
            })
            .unwrap();
        assert_eq!(frame.get(key), Some(cached));
        assert_eq!(cached.offset, offset);

        let mut frame = atlas.begin_frame(NonZeroU64::new(2).unwrap(), 1).unwrap();
        let other = face.glyph_id('国').unwrap();
        let other_glyph = face
            .rasterize(other, size, frame.max_glyph_extent())
            .unwrap()
            .unwrap();
        frame
            .insert::<()>(
                GlyphKey {
                    glyph_id: other,
                    ..key
                },
                other_glyph,
                |_, _| Ok(()),
            )
            .unwrap();
        assert_eq!(frame.get(key), None);
        assert_eq!(face.advance(id, size), advance);
    }

    #[test]
    fn distinguishes_missing_characters_blank_coverage_and_oversize_glyphs() {
        let face = GlyphFace::new(radiance_assets::FONT_LXGW_NEOXIHEI_SCREEN.to_vec(), 0).unwrap();
        let size = RasterSize::from_pixels(18.).unwrap();
        let space = face.glyph_id(' ').unwrap();
        assert!(face.advance(space, size) > 0.);
        assert!(face.rasterize(space, size, [30, 30]).unwrap().is_none());
        assert_eq!(face.glyph_id('\u{10ffff}'), None);
        let id = face.glyph_id('中').unwrap();
        assert!(matches!(
            face.rasterize(id, size, [1, 1]),
            Err(RasterError::GlyphTooLarge)
        ));
    }
}
