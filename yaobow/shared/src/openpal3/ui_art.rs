//! Shared retail PAL3 / PAL3A 2D UI helpers for minigames and overlays.
//!
//! Retail PAL3 `UIRenderQuad` (`0x540210`) renders standalone power-of-two TGAs
//! with artwork anchored at the bottom-left (`[0, 0]..[w/tex_w, h/tex_h]` in
//! OpenGL V-up space), while atlas sub-rects (`UI_opt.tli` / `UIArtist.plug`)
//! already carry their exact UVs.

use radiance_scripting::comdef::services::ISprite;

/// Bottom-left UV crop for a standalone power-of-two retail UI TGA drawn into
/// a `[rect_w, rect_h]` rect in 800×600 virtual pixels.
pub(crate) fn standalone_ui_uvs(
    tex_w: f32,
    tex_h: f32,
    rect_w: f32,
    rect_h: f32,
) -> ([f32; 2], [f32; 2]) {
    let u1 = if tex_w > 0. {
        (rect_w / tex_w).min(1.)
    } else {
        1.
    };
    let v_span = if tex_h > 0. {
        (rect_h / tex_h).min(1.)
    } else {
        1.
    };
    ([0., 1. - v_span], [u1, 1.])
}

/// UV bounds for an `ISprite` drawn at `[rect_w, rect_h]` in 800×600 virtual
/// space: atlas sub-rects keep their stored UVs; standalone TGAs (`[0,0]..[1,1]`)
/// apply retail `UIRenderQuad` bottom-left cropping.
pub(crate) fn sprite_cropped_uvs(
    sprite: &ISprite,
    rect_w: f32,
    rect_h: f32,
) -> ([f32; 2], [f32; 2]) {
    let (u0, v0, u1, v1) = (sprite.u0(), sprite.v0(), sprite.u1(), sprite.v1());
    if u0 != 0. || v0 != 0. || u1 != 1. || v1 != 1. {
        ([u0, v0], [u1, v1])
    } else {
        standalone_ui_uvs(
            sprite.width() as f32,
            sprite.height() as f32,
            rect_w,
            rect_h,
        )
    }
}

/// ImGui window font scale that renders retail 16px text at `16 * viewport_scale`
/// regardless of the loaded ImGui base font size (e.g. 36px on HiDPI displays).
pub(crate) fn retail_font_scale(viewport_scale: f32, base_font_size: f32) -> f32 {
    if base_font_size > 0. {
        (16. * viewport_scale) / base_font_size
    } else {
        viewport_scale
    }
}

/// Letterboxed 4:3 `800×600` virtual viewport fitted inside an arbitrary display.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FittedViewport {
    pub origin: [f32; 2],
    pub scale: f32,
}

impl FittedViewport {
    pub(crate) fn new([width, height]: [f32; 2]) -> Option<Self> {
        if width <= 0. || height <= 0. {
            return None;
        }
        let scale = (width / 800.).min(height / 600.);
        Some(Self {
            origin: [(width - 800. * scale) * 0.5, (height - 600. * scale) * 0.5],
            scale,
        })
    }

    pub(crate) fn point(self, [x, y]: [f32; 2]) -> [f32; 2] {
        [
            self.origin[0] + x * self.scale,
            self.origin[1] + y * self.scale,
        ]
    }

    pub(crate) fn rect(self, [l, t, r, b]: [f32; 4]) -> [[f32; 2]; 2] {
        [self.point([l, t]), self.point([r, b])]
    }

    pub(crate) fn screen_to_virtual(self, [x, y]: [f32; 2]) -> [f32; 2] {
        if self.scale <= 0. {
            return [x, y];
        }
        [
            (x - self.origin[0]) / self.scale,
            (y - self.origin[1]) / self.scale,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_ui_uvs_crops_bottom_left_of_padded_tgas() {
        // HockShop Invest_Frame.tga (1024x256 -> 543x234)
        let (uv0, uv1) = standalone_ui_uvs(1024., 256., 543., 234.);
        assert_eq!(uv0[0], 0.);
        assert!((uv0[1] - (1. - 234. / 256.)).abs() < 1e-6);
        assert!((uv1[0] - 543. / 1024.).abs() < 1e-6);
        assert_eq!(uv1[1], 1.);

        // Skiing Number/0.tga (32x32 -> 32x24)
        let (uv0, uv1) = standalone_ui_uvs(32., 32., 32., 24.);
        assert_eq!(uv0, [0., 0.25]);
        assert_eq!(uv1, [1., 1.]);

        // Larger draw rect clamps cleanly to full texture.
        assert_eq!(
            standalone_ui_uvs(128., 8., 72., 9.),
            ([0., 0.], [72. / 128., 1.])
        );
    }

    #[test]
    fn retail_font_scale_normalizes_hidpi_base_font() {
        assert!((retail_font_scale(2., 32.) - 1.).abs() < 1e-6);
        assert!((retail_font_scale(1.5, 36.) - (24. / 36.)).abs() < 1e-6);
        assert_eq!(retail_font_scale(1.5, 0.), 1.5);
    }

    #[test]
    fn fitted_viewport_round_trips_virtual_coordinates() {
        let vp = FittedViewport::new([1920., 1080.]).unwrap();
        assert!((vp.scale - 1.8).abs() < 1e-5);
        assert!((vp.origin[0] - 240.).abs() < 1e-4);
        assert!((vp.origin[1] - 0.).abs() < 1e-4);
        let screen = vp.point([400., 300.]);
        let back = vp.screen_to_virtual(screen);
        assert!((back[0] - 400.).abs() < 1e-4);
        assert!((back[1] - 300.).abs() < 1e-4);
    }
}
