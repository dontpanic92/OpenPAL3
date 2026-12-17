use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::ISprite;

use crate::openpal3::comdef::IPal3UiAtlas;

pub(super) const CLOUD_X: [f64; 18] = [
    100., 480., 260., 720., 560., 360., 20., 200., 640., 300., 460., 760., 120., 580., 360., 80.,
    420., 680.,
];
const CLOUD_Y: [f64; 18] = [
    410., 340., 120., 360., 320., 130., 350., 300., 130., 130., 140., 135., 125., 110., 345., 125.,
    335., 410.,
];
const CLOUD_SPEED: [f64; 18] = [
    42., 46., 42., 29., 38., 18., 24., 21., 55., 28., 23., 24., 39., 31., 27., 40., 35., 17.,
];
pub(super) const PAL3_BUTTON: &str = "ui/menu/btn_qianchenyimeng0.tga";

struct Sprite {
    _owner: ComRc<ISprite>,
    texture: i32,
    w: f64,
    h: f64,
    uv: [f64; 4],
}

impl Sprite {
    fn load(atlas: &ComRc<IPal3UiAtlas>, name: &str) -> Option<Self> {
        let sprite = atlas.sprite(name)?;
        Some(Self {
            texture: sprite.com_id(),
            w: sprite.width().into(),
            h: sprite.height().into(),
            uv: [
                sprite.u0().into(),
                sprite.v0().into(),
                sprite.u1().into(),
                sprite.v1().into(),
            ],
            _owner: sprite,
        })
    }
}

pub(super) struct CoverArt {
    pub pal3a: bool,
    native: [f64; 2],
    background: Option<Sprite>,
    taiji: [Option<Sprite>; 2],
    clouds: [Option<Sprite>; 18],
    mountains: [Option<Sprite>; 2],
    plate: Option<Sprite>,
    credits: Option<Sprite>,
    logo: Option<Sprite>,
    buttons: [[Option<Sprite>; 3]; 6],
}

impl CoverArt {
    pub fn load(atlas: &ComRc<IPal3UiAtlas>) -> Self {
        let pal3a = !atlas.has_sprite(PAL3_BUTTON);
        let names = if pal3a {
            ["qctm", "yxxx", "xdgs", "jdhy", "xjtm", "lkyx"]
        } else {
            [
                "qianchenyimeng",
                "babitongyou",
                "xindegushi",
                "jiudehuiyi",
                "zhizuoqun",
                "likaiyouxi",
            ]
        };
        Self {
            pal3a,
            native: [atlas.native_width().into(), atlas.native_height().into()],
            background: Sprite::load(atlas, "ui/menu/beijing.tga"),
            taiji: ["taijia", "taijib"]
                .map(|name| Sprite::load(atlas, &format!("ui/menu/{name}.tga"))),
            clouds: std::array::from_fn(|i| Sprite::load(atlas, &format!("ui/menu/yun{i}.tga"))),
            mountains: ["mountainA", "mountainB"]
                .map(|name| Sprite::load(atlas, &format!("ui/Menu/{name}.tga"))),
            plate: Sprite::load(atlas, "ui/menu/ditu.tga"),
            credits: Sprite::load(atlas, "ui/uilib/zzq.tga"),
            logo: Sprite::load(atlas, "ui/menu/log0.tga"),
            buttons: names.map(|name| {
                std::array::from_fn(|i| Sprite::load(atlas, &format!("ui/menu/btn_{name}{i}.tga")))
            }),
        }
    }

    pub fn advance_clouds(&self, xs: &mut [f64; 18], dt: f64) {
        for (i, x) in xs.iter_mut().enumerate() {
            let width = self.clouds[i].as_ref().map_or(0., |s| s.w);
            let span = self.native[0] + width;
            if span <= 0. {
                continue;
            }
            *x -= dt * CLOUD_SPEED[i];
            while *x < -width {
                *x += span;
            }
            while *x > self.native[0] {
                *x -= span;
            }
        }
    }

    pub fn paint(
        &self,
        ui: &ComRc<IUiHost>,
        clouds: &[f64; 18],
        taiji_t: f64,
        angle: f64,
        credits: &CreditsRoll,
        batch: &mut Batch,
    ) -> Vec<i32> {
        let w = f64::from(ui.display_size_x());
        let h = f64::from(ui.display_size_y());
        if w <= 0. || h <= 0. || self.native[0] <= 0. || self.native[1] <= 0. {
            return Vec::new();
        }
        let fit = (w / self.native[0]).min(h / self.native[1]);
        let fw = self.native[0] * fit;
        let fh = self.native[1] * fit;
        let x = (w - fw) * 0.5;
        let y = (h - fh) * 0.5;
        let scale = fw / 800.;
        let eased = 1. - (1. - ((taiji_t - 0.2) / (0.4 - 0.2)).clamp(0., 1.)).powi(2);
        batch.clear();
        let blit = |batch: &mut Batch, sprite: &Option<Sprite>, nx, ny, nw, nh, alpha| {
            if let Some(s) = sprite {
                if nw > 0. && nh > 0. {
                    let sx = x + nx * scale;
                    let sy = y + ny * scale;
                    batch.push(
                        0,
                        s,
                        [sx, sy, sx + nw * scale, sy + nh * scale],
                        [0., 0., 0.],
                        alpha,
                    );
                }
            }
        };
        let natural = |batch: &mut Batch, sprite: &Option<Sprite>, nx, ny, alpha| {
            if let Some(s) = sprite {
                blit(batch, sprite, nx, ny, s.w, s.h, alpha);
            }
        };
        natural(
            batch,
            &self.background,
            if self.pal3a { 179. } else { 169. },
            80.,
            1.,
        );
        if self.pal3a {
            natural(
                batch,
                &self.taiji[0],
                175. + (-175. - 175.) * eased,
                80.,
                1.,
            );
            natural(batch, &self.taiji[1], 280. + (620. - 280.) * eased, 80., 1.);
        } else {
            for (i, [x0, y0, x1, y1, px, py]) in [
                [170., 83., 502., 519., 342., 591.],
                [278., 86., 610., 522., 380., 32.],
            ]
            .into_iter()
            .enumerate()
            {
                if let Some(s) = &self.taiji[i] {
                    batch.push(
                        1,
                        s,
                        [
                            x + x0 * scale,
                            y + y0 * scale,
                            x + x1 * scale,
                            y + y1 * scale,
                        ],
                        [
                            x + px * scale,
                            y + py * scale,
                            -angle * 0.017453292519943295,
                        ],
                        1.,
                    );
                }
            }
        }
        for i in 0..18 {
            natural(batch, &self.clouds[i], clouds[i], CLOUD_Y[i], 1.);
        }
        if !self.pal3a {
            natural(batch, &self.mountains[0], 79., 192., 1.);
            natural(batch, &self.mountains[1], 556., 203., 1.);
        }
        natural(batch, &self.plate, 0., 0., 1.);
        if !self.pal3a && credits.active {
            blit(batch, &self.credits, 220., credits.y, 366., 1024., 1.);
        }
        natural(
            batch,
            &self.logo,
            if self.pal3a { 212. } else { 200. },
            if self.pal3a { 230. } else { 223. },
            credits.alpha,
        );
        let positions = if self.pal3a {
            [
                [60., 172.],
                [582., 172.],
                [150., 10.],
                [425., 10.],
                [150., 440.],
                [425., 440.],
            ]
        } else {
            [
                [59., 175.],
                [585., 179.],
                [152., 0.],
                [416., 0.],
                [142., 446.],
                [410., 446.],
            ]
        };
        let ids = [1, 4, 3, 2, 5, 6];
        let mx = f64::from(ui.mouse_pos_x());
        let my = f64::from(ui.mouse_pos_y());
        let held = ui.mouse_down(0);
        let mut clicks = Vec::new();
        for (i, [nx, ny]) in positions.into_iter().enumerate() {
            let Some(normal) = &self.buttons[i][0] else {
                continue;
            };
            let bx = x + nx * scale;
            let by = y + ny * scale;
            let over =
                mx >= bx && mx <= bx + normal.w * scale && my >= by && my <= by + normal.h * scale;
            let press = ui.press_latch();
            let state = if press == ids[i] && held && over && self.buttons[i][2].is_some() {
                2
            } else if !(press == ids[i] && held && over) && over && self.buttons[i][1].is_some() {
                1
            } else {
                0
            };
            blit(
                batch,
                &self.buttons[i][state],
                nx,
                ny,
                normal.w,
                normal.h,
                1.,
            );
            if over && held && press == -1 {
                ui.set_press_latch(ids[i]);
            } else if press == ids[i] && !held && over {
                ui.set_press_latch(-1);
                clicks.push(ids[i]);
            }
        }
        ui.image_batch_clipped(
            x as f32,
            y as f32,
            (x + fw) as f32,
            (y + fh) as f32,
            &batch.kinds,
            &batch.textures,
            &batch.commands,
        );
        clicks
    }
}

#[derive(Default)]
pub(super) struct Batch {
    kinds: Vec<i32>,
    textures: Vec<i32>,
    commands: Vec<f32>,
}

impl Batch {
    fn clear(&mut self) {
        self.kinds.clear();
        self.textures.clear();
        self.commands.clear();
    }
    fn push(&mut self, kind: i32, sprite: &Sprite, rect: [f64; 4], extra: [f64; 3], alpha: f64) {
        self.kinds.push(kind);
        self.textures.push(sprite.texture);
        self.commands.extend(rect.map(|v| v as f32));
        self.commands.extend(sprite.uv.map(|v| v as f32));
        self.commands.extend(extra.map(|v| v as f32));
        self.commands.push(alpha as f32);
    }
}

pub(super) struct TaijiMotion {
    pub angle: f64,
    pub step: f64,
}
impl Default for TaijiMotion {
    fn default() -> Self {
        Self {
            angle: 0.,
            step: 2.8,
        }
    }
}
impl TaijiMotion {
    pub fn advance(&mut self, closing: bool) {
        if (!closing && self.angle >= 82.) || (closing && self.angle <= 0.) {
            return;
        }
        self.step += 0.5;
        self.angle += if closing { -self.step } else { self.step };
        if self.angle >= 82. {
            self.angle = 82.;
            self.step = 2.8;
        }
        if self.angle <= 0. {
            self.angle = 0.;
            self.step = 2.8;
        }
    }
}

pub(super) struct CreditsRoll {
    pub active: bool,
    pub y: f64,
    pub alpha: f64,
}
impl Default for CreditsRoll {
    fn default() -> Self {
        Self {
            active: false,
            y: 518.,
            alpha: 1.,
        }
    }
}
impl CreditsRoll {
    pub fn open(&mut self) {
        self.y = 518.;
        self.active = true;
    }

    pub fn advance(&mut self, dt: f64, dismiss: bool) {
        if self.active {
            self.y -= dt * 22.68;
            if self.y + 1024. <= 36. {
                self.active = false;
                return;
            }
            self.alpha = (self.alpha - dt * 80. / 255.).max(0.);
            if dismiss {
                self.y = 518.;
                self.active = false;
            }
        } else {
            self.alpha = (self.alpha + dt * 80. / 255.).min(1.);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taiji_accelerates_per_frame_and_clamps_both_directions() {
        let mut motion = TaijiMotion::default();
        for frame in 1..=13 {
            motion.advance(false);
            let frame = f64::from(frame);
            assert!((motion.angle - (2.8 * frame + 0.25 * frame * (frame + 1.))).abs() < 1e-10);
        }
        motion.advance(false);
        assert_eq!(motion.angle, 82.);
        motion.advance(true);
        assert_eq!(motion.angle, 78.7);
        for _ in 0..30 {
            motion.advance(true);
        }
        assert_eq!(motion.angle, 0.);
        motion.advance(false);
        assert_eq!(motion.angle, 3.3);
    }

    #[test]
    fn credits_finish_scroll_restore_logo_and_preserve_fade_on_reopen() {
        let mut credits = CreditsRoll::default();
        credits.open();
        credits.advance(0.1, false);
        assert!((credits.y - 515.732).abs() < 1e-10);
        assert!((credits.alpha - (1. - 0.1 * 80. / 255.)).abs() < 1e-10);
        credits.advance(60., false);
        assert!(credits.active);
        assert_eq!(credits.alpha, 0.);
        credits.advance(10., false);
        assert!(!credits.active);
        credits.advance(1., false);
        assert_eq!(credits.alpha, 80. / 255.);
        credits.open();
        assert_eq!(credits.y, 518.);
        assert_eq!(credits.alpha, 80. / 255.);
        credits.advance(0., true);
        assert!(!credits.active);
        assert_eq!(credits.y, 518.);
    }
}
