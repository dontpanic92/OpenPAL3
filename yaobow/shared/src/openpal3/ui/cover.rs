use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::ISprite;
use rand::Rng;

use crate::openpal3::comdef::IPal3UiAtlas;

struct CloudGroup {
    sprites: &'static [usize],
    sizes: &'static [[u16; 2]],
    duplicates: usize,
    y_min: i32,
    y_span: i32,
}

const PAL3_CLOUDS: [CloudGroup; 3] = [
    CloudGroup {
        sprites: &[4, 5, 8, 2, 12, 9, 14, 10],
        sizes: &[
            [128, 64],
            [128, 64],
            [128, 128],
            [256, 256],
            [256, 64],
            [64, 32],
            [256, 128],
            [512, 128],
        ],
        duplicates: 2,
        y_min: 70,
        y_span: 40,
    },
    CloudGroup {
        sprites: &[1, 16, 13, 11, 4, 5, 9, 8],
        sizes: &[
            [256, 64],
            [512, 128],
            [128, 64],
            [128, 64],
            [128, 64],
            [128, 64],
            [64, 32],
            [128, 128],
        ],
        duplicates: 8,
        y_min: 111,
        y_span: 50,
    },
    CloudGroup {
        sprites: &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17],
        sizes: &[
            [256, 105],
            [256, 64],
            [256, 256],
            [128, 64],
            [128, 64],
            [128, 64],
            [256, 128],
            [590, 128],
            [128, 64],
            [64, 32],
            [512, 128],
            [128, 64],
            [256, 64],
            [128, 64],
            [256, 128],
            [256, 128],
            [512, 128],
            [256, 128],
        ],
        duplicates: 4,
        y_min: 238,
        y_span: 160,
    },
];

const PAL3A_CLOUDS: [CloudGroup; 3] = [
    CloudGroup {
        sprites: &[4, 2, 14, 17],
        sizes: &[[500, 112], [513, 512], [512, 110], [512, 113]],
        duplicates: 1,
        y_min: 70,
        y_span: 40,
    },
    CloudGroup {
        sprites: &[1, 16, 11, 4],
        sizes: &[[512, 128], [512, 128], [256, 128], [512, 128]],
        duplicates: 1,
        y_min: 111,
        y_span: 50,
    },
    CloudGroup {
        sprites: &[1, 2, 4, 7, 10, 11, 14, 16, 17],
        sizes: &[
            [512, 128],
            [512, 512],
            [512, 128],
            [512, 128],
            [512, 128],
            [256, 128],
            [512, 128],
            [512, 128],
            [512, 128],
        ],
        duplicates: 1,
        y_min: 238,
        y_span: 160,
    },
];

pub(super) struct Cloud {
    sprite: usize,
    size: [f64; 2],
    x: f64,
    y: f64,
    speed: f64,
    alpha: f64,
    alpha_speed: f64,
    fading_out: bool,
}

impl Cloud {
    fn spawn(&mut self, group: &CloudGroup, initial: bool, rng: &mut impl Rng) {
        self.x = f64::from(if initial {
            rng.gen_range(150..650)
        } else {
            rng.gen_range(698..818)
        });
        self.y = f64::from(group.y_min + rng.gen_range(0..group.y_span));
        self.speed = f64::from(20 + 2 * rng.gen_range(0..16));
        self.alpha = f64::from(rng.gen_range(0..255));
        self.alpha_speed = f64::from(30 + 3 * rng.gen_range(0..10));
        self.fading_out = true;
    }

    fn advance(&mut self, group: &CloudGroup, dt: f64, rng: &mut impl Rng) {
        self.x -= self.speed * dt;
        if self.x.trunc() + self.size[0] <= 150. {
            self.spawn(group, false, rng);
        } else if self.fading_out {
            self.alpha = (self.alpha - self.alpha_speed * dt).max(0.);
            self.fading_out = self.alpha > 0.;
        } else {
            self.alpha = (self.alpha + self.alpha_speed * dt).min(255.);
            self.fading_out = self.alpha >= 255.;
        }
    }
}
pub(super) const PAL3_BUTTON: &str = "ui/menu/btn_qianchenyimeng0.tga";
const BUTTON_IDS: [i32; 6] = [1, 4, 3, 2, 5, 6];
const COVER_FOCUS_ORDER: [usize; 6] = [2, 3, 1, 5, 4, 0];

#[derive(Default)]
pub(super) struct CoverInput {
    focus: Option<usize>,
    keyboard_highlight: bool,
    pub tab: bool,
    pub confirm: bool,
}

struct Sprite {
    _owner: ComRc<ISprite>,
    texture: i32,
    w: f64,
    h: f64,
    uv: [f64; 4],
    position: Option<[f64; 2]>,
}

impl Sprite {
    fn load(atlas: &ComRc<IPal3UiAtlas>, name: &str) -> Option<Self> {
        let sprite = atlas.sprite(name)?;
        Some(Self {
            texture: sprite.com_id(),
            w: sprite.width().into(),
            h: sprite.height().into(),
            position: atlas
                .has_position(name)
                .then(|| [atlas.pos_x(name).into(), atlas.pos_y(name).into()]),
            uv: [
                sprite.u0().into(),
                sprite.v0().into(),
                sprite.u1().into(),
                sprite.v1().into(),
            ],
            _owner: sprite,
        })
    }

    fn position(sprite: &Option<Self>, fallback: [f64; 2]) -> [f64; 2] {
        sprite.as_ref().and_then(|s| s.position).unwrap_or(fallback)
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

    fn cloud_groups(&self) -> &[CloudGroup; 3] {
        if self.pal3a {
            &PAL3A_CLOUDS
        } else {
            &PAL3_CLOUDS
        }
    }

    pub fn spawn_clouds(&self) -> [Vec<Cloud>; 3] {
        let mut rng = rand::thread_rng();
        self.cloud_groups().each_ref().map(|group| {
            let count = group.sprites.len();
            (0..count + group.duplicates)
                .map(|i| {
                    let i = if i < count {
                        i
                    } else {
                        rng.gen_range(0..count)
                    };
                    let sprite = group.sprites[i];
                    let size = self.clouds[sprite]
                        .as_ref()
                        .filter(|s| self.pal3a && s.position.is_some())
                        .map_or_else(|| group.sizes[i].map(f64::from), |s| [s.w, s.h]);
                    let mut cloud = Cloud {
                        sprite,
                        size,
                        x: 0.,
                        y: 0.,
                        speed: 0.,
                        alpha: 0.,
                        alpha_speed: 0.,
                        fading_out: false,
                    };
                    cloud.spawn(group, true, &mut rng);
                    cloud
                })
                .collect()
        })
    }

    pub fn advance_clouds(&self, clouds: &mut [Vec<Cloud>; 3], dt: f64) {
        let mut rng = rand::thread_rng();
        for (group, slots) in self.cloud_groups().iter().zip(clouds) {
            for cloud in slots {
                cloud.advance(group, dt, &mut rng);
            }
        }
    }

    pub fn paint(
        &self,
        ui: &ComRc<IUiHost>,
        clouds: &[Vec<Cloud>; 3],
        angle: f64,
        credits: &CreditsRoll,
        batch: &mut Batch,
        input: &mut CoverInput,
    ) -> Option<i32> {
        let w = f64::from(ui.display_size_x());
        let h = f64::from(ui.display_size_y());
        if w <= 0. || h <= 0. || self.native[0] <= 0. || self.native[1] <= 0. {
            return None;
        }
        let fit = (w / self.native[0]).min(h / self.native[1]);
        let fw = self.native[0] * fit;
        let fh = self.native[1] * fit;
        let x = (w - fw) * 0.5;
        let y = (h - fh) * 0.5;
        let scale = fw / 800.;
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
        if self.pal3a {
            let [nx, ny] = Sprite::position(&self.background, [185., 87.]);
            natural(batch, &self.background, nx, ny, 1.);
        } else {
            blit(batch, &self.background, 169., 80., 442., 446., 1.);
        }
        let taiji = |batch: &mut Batch| {
            for (i, sprite) in self.taiji.iter().enumerate() {
                if let Some(s) = sprite {
                    let [nx, ny, nw, nh, px, py] = if self.pal3a {
                        let [nx, ny] = Sprite::position(sprite, [[192., 91.], [295., 91.]][i]);
                        let [px, py] = [[406., 590.], [336., 28.]][i];
                        [nx, ny, s.w, s.h, px, py]
                    } else {
                        [
                            [170., 83., 332., 436., 406., 590.],
                            [278., 86., 332., 436., 336., 28.],
                        ][i]
                    };
                    batch.push(
                        1,
                        s,
                        [
                            x + nx * scale,
                            y + ny * scale,
                            x + (nx + nw) * scale,
                            y + (ny + nh) * scale,
                        ],
                        [x + px * scale, y + py * scale, -angle.to_radians()],
                        1.,
                    );
                }
            }
        };
        for (i, slots) in clouds.iter().enumerate() {
            for cloud in slots {
                let [w, h] = cloud.size;
                blit(
                    batch,
                    &self.clouds[cloud.sprite],
                    cloud.x.trunc(),
                    cloud.y,
                    w,
                    h,
                    cloud.alpha.trunc() / 255.,
                );
            }
            if let Some(sprite) = self.mountains.get(i) {
                if self.pal3a {
                    let [nx, ny] = Sprite::position(sprite, [[183., 211.], [557., 224.]][i]);
                    natural(batch, sprite, nx, ny, 1.);
                } else {
                    let [nx, ny, nw, nh] = [[79., 192., 330., 232.], [556., 203., 54., 115.]][i];
                    blit(batch, sprite, nx, ny, nw, nh, 1.);
                }
            }
        }
        if self.pal3a {
            let [nx, ny] = Sprite::position(&self.logo, [211., 204.]);
            natural(batch, &self.logo, nx, ny, credits.alpha);
        } else {
            if credits.active {
                blit(batch, &self.credits, 220., credits.y, 366., 1024., 1.);
            }
            blit(batch, &self.logo, 200., 223., 381., 143., credits.alpha);
        }
        taiji(batch);
        natural(batch, &self.plate, 0., 0., 1.);
        let positions = if self.pal3a {
            [
                [120., 208.],
                [590., 181.],
                [166., 30.],
                [406., 126.],
                [164., 392.],
                [406., 423.],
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
        let positions = std::array::from_fn::<_, 6, _>(|i| {
            if self.pal3a {
                Sprite::position(&self.buttons[i][0], positions[i])
            } else {
                positions[i]
            }
        });
        let mx = f64::from(ui.mouse_pos_x());
        let my = f64::from(ui.mouse_pos_y());
        let held = ui.mouse_down(0);
        let over = positions.map(|[nx, ny]| [(mx - x) / scale - nx, (my - y) / scale - ny]);
        let over = std::array::from_fn::<_, 6, _>(|i| {
            let [dx, dy] = over[i];
            self.buttons[i][0]
                .as_ref()
                .is_some_and(|s| dx >= 0. && dx <= s.w && dy >= 0. && dy <= s.h)
        });
        if let Some(i) = COVER_FOCUS_ORDER.into_iter().rev().find(|&i| over[i]) {
            input.focus = Some(i);
            input.keyboard_highlight = false;
        } else if input.tab {
            let start = input
                .focus
                .and_then(|focus| COVER_FOCUS_ORDER.iter().position(|&i| i == focus))
                .map_or(0, |i| i + 1);
            input.focus = COVER_FOCUS_ORDER
                .into_iter()
                .cycle()
                .skip(start)
                .take(BUTTON_IDS.len())
                .find(|&i| self.buttons[i][0].is_some());
            input.keyboard_highlight = true;
        }
        let mut click = None;
        for (i, [nx, ny]) in positions.into_iter().enumerate() {
            let Some(normal) = &self.buttons[i][0] else {
                continue;
            };
            let press = ui.press_latch();
            let pressed = press == BUTTON_IDS[i] && held && over[i];
            let highlighted = over[i] || (input.keyboard_highlight && input.focus == Some(i));
            let state = if pressed && self.buttons[i][2].is_some() {
                2
            } else if !pressed && highlighted && self.buttons[i][1].is_some() {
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
            if over[i] && held && press == -1 {
                ui.set_press_latch(BUTTON_IDS[i]);
            } else if press == BUTTON_IDS[i] && !held && over[i] {
                ui.set_press_latch(-1);
                click = Some(BUTTON_IDS[i]);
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
        if click.is_none() && input.confirm {
            click = input.focus.map(|i| BUTTON_IDS[i]);
        }
        click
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
            alpha: 0.,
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
    use rand::{SeedableRng, rngs::StdRng};

    #[test]
    fn cloud_moves_and_fades_until_its_right_edge_reaches_150() {
        let mut rng = StdRng::seed_from_u64(42);
        let group = &PAL3_CLOUDS[0];
        let mut cloud = Cloud {
            sprite: 4,
            size: [128., 64.],
            x: 63.,
            y: 80.,
            speed: 40.,
            alpha: 9.,
            alpha_speed: 36.,
            fading_out: true,
        };
        cloud.advance(group, 0.5, &mut rng);
        assert_eq!((cloud.x, cloud.y, cloud.alpha), (43., 80., 0.));
        cloud.advance(group, 0.5, &mut rng);
        assert_eq!((cloud.x, cloud.y, cloud.alpha), (23., 80., 18.));
        cloud.advance(group, 0.025, &mut rng);
        assert!((698. ..818.).contains(&cloud.x));
        assert!((70. ..110.).contains(&cloud.y));
        assert!((20. ..=50.).contains(&cloud.speed));
        assert_eq!(cloud.sprite, 4);
    }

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
        credits.advance(0., false);
        assert_eq!(credits.alpha, 0.);
        credits.advance(0.5, false);
        assert_eq!(credits.alpha, 40. / 255.);
        credits.advance(4., false);
        credits.open();
        credits.advance(0.1, false);
        assert!((credits.y - 515.732).abs() < 1e-10);
        assert!((credits.alpha - (1. - 0.1 * 80. / 255.)).abs() < 1e-10);
        credits.advance(66.3, false);
        assert!(credits.active);
        assert_eq!(credits.alpha, 0.);
        credits.advance(0.1, false);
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
