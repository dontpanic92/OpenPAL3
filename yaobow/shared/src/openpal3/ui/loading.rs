use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::{ISprite, ISpriteService};

use super::canvas::Canvas;

pub(super) struct LoadingScreen {
    frame: Option<ComRc<ISprite>>,
    fill: Option<ComRc<ISprite>>,
    fairies: [Option<ComRc<ISprite>>; 2],
    width: f64,
    pixels: i32,
    elapsed: f64,
    fairy: usize,
}

impl LoadingScreen {
    pub fn new(sprites: &ComRc<ISpriteService>) -> Self {
        let load =
            |i| sprites.load_sprite(&format!("/basedata/basedata/ui/Loading/loading_{i}.tga"));
        Self {
            frame: load(1),
            fill: load(2),
            fairies: [load(3), load(5)],
            width: 0.,
            pixels: 0,
            elapsed: 0.,
            fairy: 0,
        }
    }

    pub fn paint(&mut self, ui: &ComRc<IUiHost>, progress: f32, dt: f32) -> bool {
        let Some(c) = Canvas::fitted(ui, None) else {
            return true;
        };
        let idle = progress < 0.;
        let target = f64::from(progress).clamp(0., 1.);
        let step = f64::from(dt).max(0.);
        if target == 0. && !idle {
            self.width = 0.;
            self.pixels = 0;
            self.elapsed = 0.;
            self.fairy = 0;
        } else {
            if idle {
                self.width = 0.;
                self.pixels = 0;
            } else {
                self.width += 216. * step;
                if self.width > 354. * target {
                    self.width = 354. * target;
                }
            }
            if self.elapsed >= 0.3 {
                self.elapsed = 0.;
                self.fairy = 1 - self.fairy;
            }
            self.elapsed += step;
            while f64::from(self.pixels + 1) <= self.width {
                self.pixels += 1;
            }
        }
        ui.fill_rect(
            0.,
            0.,
            ui.display_size_x() as f32,
            ui.display_size_y() as f32,
            0.,
            0.,
            0.,
            1.,
        );
        Self::blit(&c, &self.frame, [206., 520., 570., 548.]);
        let pixels = f64::from(self.pixels);
        if pixels > 0. {
            Self::blit(&c, &self.fill, [210., 529., 210. + pixels, 542.]);
        }
        let fairy = &self.fairies[self.fairy];
        let fairy_height = fairy.as_ref().map_or(64, |s| s.height());
        Self::blit(&c, fairy, loading_fairy_rect(pixels, fairy_height));
        self.width >= 354. * target
    }

    fn blit(c: &Canvas, sprite: &Option<ComRc<ISprite>>, [x0, y0, x1, y1]: [f64; 4]) {
        if let Some(s) = sprite {
            let (u0, v0, u1, v1) = (
                f64::from(s.u0()),
                f64::from(s.v0()),
                f64::from(s.u1()),
                f64::from(s.v1()),
            );
            let u_frac = ((x1 - x0 + 0.5) / f64::from(s.width())).min(1.);
            let v_frac = ((y1 - y0 + 0.5) / f64::from(s.height())).min(1.);
            c.sprite_uv(
                s,
                [x0, y0, x1, y1],
                [u0, v0, u0 + (u1 - u0) * u_frac, v0 + (v1 - v0) * v_frac],
            );
        }
    }
}

pub(crate) fn loading_fairy_rect(pixels: f64, sprite_height: i32) -> [f64; 4] {
    if sprite_height >= 103 {
        // PAL3A SetDecorSize(128, 103), offset_y = -17 on 128x128 loading_{3,5}.tga.
        [146. + pixels, 467., 274. + pixels, 570.]
    } else {
        // PAL3 SetDecorSize(88, 64), offset_y = -20.
        [166. + pixels, 483., 254. + pixels, 547.]
    }
}

#[cfg(test)]
mod tests {
    use super::loading_fairy_rect;

    #[test]
    fn loading_fairy_rect_matches_pal3_and_pal3a_decor_dimensions() {
        assert_eq!(loading_fairy_rect(10., 64), [176., 483., 264., 547.]);
        assert_eq!(loading_fairy_rect(10., 128), [156., 467., 284., 570.]);
    }
}
