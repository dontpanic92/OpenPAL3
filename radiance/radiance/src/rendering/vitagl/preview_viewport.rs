use crate::{math::Mat44, rendering::RenderTargetError};

pub(super) struct PreviewViewport {
    pub extent: (u32, u32),
    pub native_extent: (i32, i32),
}

impl PreviewViewport {
    pub fn new(width: u32, height: u32, native_limit: u32) -> Result<Self, RenderTargetError> {
        let max = native_limit.min(i32::MAX as u32) & !1;
        if width == 0 || height == 0 || width > max || height > max {
            return Err(RenderTargetError::InvalidExtent { width, height });
        }
        // VitaGL halves the viewport dimensions with an integer shift.
        Ok(Self {
            extent: (width, height),
            native_extent: (
                width.next_multiple_of(2) as i32,
                height.next_multiple_of(2) as i32,
            ),
        })
    }

    fn scale(&self) -> (f32, f32) {
        (
            self.extent.0 as f32 / self.native_extent.0 as f32,
            self.extent.1 as f32 / self.native_extent.1 as f32,
        )
    }

    pub fn adjust_projection(&self, projection: &Mat44) -> Mat44 {
        let (x, y) = self.scale();
        let mut fit = Mat44::new_identity();
        fit[0][0] = x;
        fit[1][1] = y;
        fit[0][3] = x - 1.;
        fit[1][3] = y - 1.;
        Mat44::multiplied(&fit, projection)
    }

    pub fn resolve_uv_scale(&self) -> (f32, f32) {
        let (x, y) = self.scale();
        (x.recip(), y.recip())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_preview_viewport_aligns_scene_and_resolve_at_both_image_edges() {
        for (width, height) in [(1, 1), (255, 400), (256, 401)] {
            let viewport = PreviewViewport::new(width, height, 1024).unwrap();
            let projection = viewport.adjust_projection(&Mat44::new_identity());
            let uv_scale = viewport.resolve_uv_scale();
            for (axis, extent, native, uv_scale) in [
                (0, width, viewport.native_extent.0, uv_scale.0),
                (1, height, viewport.native_extent.1, uv_scale.1),
            ] {
                for pixel in [0.5, extent as f32 - 0.5] {
                    let clip = pixel / extent as f32 * 2. - 1.;
                    let projected = projection[axis][axis] * clip + projection[axis][3];
                    let resolved = (projected * 0.5 + 0.5) * uv_scale;
                    assert!(((projected * 0.5 + 0.5) * native as f32 - pixel).abs() < 0.0001);
                    assert!((resolved - pixel / extent as f32).abs() < 0.0001);
                }
            }
        }
    }

    #[test]
    fn preview_extent_must_fit_the_native_viewport() {
        for (width, height) in [(0, 1), (1, 0), (1, 1025), (u32::MAX, 1)] {
            assert!(matches!(
                PreviewViewport::new(width, height, 1025),
                Err(RenderTargetError::InvalidExtent { width: w, height: h }) if (w, h) == (width, height)
            ));
        }
        assert!(PreviewViewport::new(1024, 1024, 1024).is_ok());
    }
}
