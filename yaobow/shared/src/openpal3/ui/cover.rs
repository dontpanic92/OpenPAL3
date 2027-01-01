use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{
        UiButtonCommand, UiButtonFocus, UiInputFrame, UiInputMode, UiInputRouter, UiRect,
        UiSurface, UiTree,
    },
};
use radiance_scripting::comdef::services::ISprite;
use rand::Rng;

use crate::openpal3::comdef::IPal3UiAtlas;

use super::{canvas::sprite_button, confirmation::pick_button};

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
// Action ID, PAL3/PAL3A sprite names, and per-title fallback origins.
const BUTTONS: [(u32, [&str; 2], [[f32; 2]; 2]); 6] = [
    (1, ["qianchenyimeng", "qctm"], [[59., 175.], [120., 208.]]),
    (4, ["babitongyou", "yxxx"], [[585., 179.], [590., 181.]]),
    (3, ["xindegushi", "xdgs"], [[152., 0.], [166., 30.]]),
    (2, ["jiudehuiyi", "jdhy"], [[416., 0.], [406., 126.]]),
    (5, ["zhizuoqun", "xjtm"], [[142., 446.], [164., 392.]]),
    (6, ["likaiyouxi", "lkyx"], [[410., 446.], [406., 423.]]),
];
const COVER_FOCUS_ORDER: [u32; 6] = [3, 2, 4, 6, 5, 1];

#[derive(Default)]
pub(super) struct CoverInput {
    tree: UiTree,
    router: UiInputRouter,
    focus: UiButtonFocus,
}

impl CoverInput {
    fn new(mut tree: UiTree) -> Self {
        tree.root_hit_first = true;
        Self {
            tree,
            ..Self::default()
        }
    }

    pub fn paint(
        &mut self,
        ui: &dyn UiSurface,
        clip: UiRect,
        scale: f32,
        frame: UiInputFrame,
        enabled: bool,
        [tab, confirm, escape]: [bool; 3],
    ) -> Option<i32> {
        use UiInputMode::{Keyboard, Pad};
        let order = &COVER_FOCUS_ORDER;
        let tree = &mut self.tree;
        let focus = &mut self.focus;
        let origin = [clip.x, clip.y];
        let route = self.router.route(tree, frame, enabled);
        if let Some([x, y]) = route.focus_pointer
            && let Some(id) = tree.pointer_target(origin, scale, x, y)
        {
            focus.select(tree, order, id);
        }
        let [x, y] = route.direction;
        let keyboard = route.mode == Some(Keyboard);
        let step = if keyboard {
            i8::from(tab)
        } else if x != 0 {
            x
        } else {
            -y
        };
        if step != 0 {
            focus.step(tree, order, step.into(), true);
        }
        if route.mode == Some(Pad) {
            focus.apply(tree, order, UiButtonCommand::FocusDefault(order[0]));
        }
        // On OHOS (virtual pad / external keyboard) Escape must not trigger
        // "leave game" (quit) from the title menu; only the back gesture /
        // right click (`route.back`) keeps the back behaviour. Desktop keeps
        // the original keyboard Escape = back handling.
        #[cfg(ohos)]
        let back = route.back;
        #[cfg(not(ohos))]
        let back = route.back || (keyboard && escape);
        let activate = focus
            .selected(tree, order)
            .filter(|_| !back && ((keyboard && confirm) || (route.confirm && step == 0)));
        focus.sync(tree, order, matches!(route.mode, Some(Pad | Keyboard)));
        let mut clicked = None;
        ui.clip_rect(clip, &mut || {
            clicked = pick_button(tree, ui, origin, scale, route.pointer, activate);
        });
        back.then_some(6).or(clicked.map(|id| id as i32))
    }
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
    button_tree: UiTree,
    _buttons: [[Option<ComRc<ISprite>>; 3]; 6],
}

impl CoverArt {
    pub fn load(atlas: &ComRc<IPal3UiAtlas>) -> Self {
        let pal3a = !atlas.has_sprite(PAL3_BUTTON);
        let title = usize::from(pal3a);
        let names = BUTTONS.map(|(_, names, _)| names[title]);
        let buttons = names.map(|name| {
            std::array::from_fn(|i| atlas.sprite(&format!("ui/menu/btn_{name}{i}.tga")))
        });
        let button_tree = UiTree::from_roots(
            BUTTONS
                .iter()
                .zip(&buttons)
                .filter_map(|(&(id, names, positions), sprites)| {
                    let normal = sprites[0].as_ref()?;
                    let path = format!("ui/menu/btn_{}0.tga", names[title]);
                    let [x, y] = if pal3a && atlas.has_position(&path) {
                        [atlas.pos_x(&path) as f32, atlas.pos_y(&path) as f32]
                    } else {
                        positions[title]
                    };
                    Some(sprite_button(
                        id,
                        names[title],
                        UiRect::new(x, y, normal.width() as f32, normal.height() as f32),
                        sprites,
                    ))
                })
                .collect(),
        );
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
            button_tree,
            _buttons: buttons,
        }
    }

    pub fn controls(&self) -> CoverInput {
        CoverInput::new(self.button_tree.clone())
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
    ) -> Option<(UiRect, f32)> {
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
        ui.image_batch_clipped(
            x as f32,
            y as f32,
            (x + fw) as f32,
            (y + fh) as f32,
            &batch.kinds,
            &batch.textures,
            &batch.commands,
        );
        Some((
            UiRect::new(x as f32, y as f32, fw as f32, fh as f32),
            scale as f32,
        ))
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
    use radiance::ui::{UiPadInput, UiPointer};
    use radiance_scripting::services::ui_host_recording::RecordingUiHost;
    use rand::{SeedableRng, rngs::StdRng};

    #[test]
    fn cover_navigation_arbitrates_devices_and_discards_blocked_capture() {
        let (_, host) = RecordingUiHost::create();
        let mut cover = CoverInput::new(UiTree::from_roots(
            COVER_FOCUS_ORDER
                .into_iter()
                .enumerate()
                .map(|(i, id)| {
                    sprite_button(
                        id,
                        "button",
                        UiRect::new(20. * i as f32, 0., 19., 19.),
                        &[None, None, None],
                    )
                })
                .collect(),
        ));
        let mut paint = |pointer, pad, keys: [bool; 3], enabled| {
            cover.paint(
                &host,
                UiRect::new(0., 0., 800., 600.),
                1.,
                UiInputFrame {
                    pointer,
                    pad,
                    keyboard_pressed: keys.contains(&true),
                    ..Default::default()
                },
                enabled,
                keys,
            )
        };
        let idle = [false; 3];
        let mouse = |x, down, clicked| UiPointer::new([x, 5.], down, clicked);
        let no_pad = UiPadInput::default();
        let confirm = UiPadInput {
            confirm: true,
            ..no_pad
        };
        let right = UiPadInput {
            direction: [1, 0],
            ..no_pad
        };
        let stick_back = UiPadInput {
            stick: [-0.8, 0.],
            ..no_pad
        };
        let parked = mouse(105., false, false);
        assert_eq!(paint(parked, confirm, idle, true), Some(3));
        assert_eq!(paint(parked, right, idle, true), None);
        assert_eq!(paint(parked, confirm, idle, true), Some(2));
        assert_eq!(paint(parked, stick_back, idle, true), None);
        assert_eq!(paint(parked, confirm, idle, true), Some(3));
        assert_eq!(paint(parked, no_pad, [true, true, false], true), Some(2));
        assert_eq!(paint(mouse(5., true, true), no_pad, idle, true), None);
        assert_eq!(paint(mouse(25., false, false), no_pad, idle, true), None);
        assert_eq!(paint(mouse(5., true, true), no_pad, idle, true), None);
        assert_eq!(paint(mouse(5., true, false), no_pad, idle, false), None);
        assert_eq!(paint(mouse(5., false, false), no_pad, idle, true), None);
        assert_eq!(paint(mouse(25., true, true), no_pad, idle, true), None);
        assert_eq!(paint(mouse(25., false, false), no_pad, idle, true), Some(2));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_cover_buttons_keep_first_hit_priority_at_overlaps() {
        use crate::openpal3::{
            loaders::{pos, tli::TliDict},
            ui_atlas::{AtlasManifest, Pal3UiAtlas},
        };
        use common::store_ext::StoreExt2;

        for (title, install, kind) in [
            (0, "PAL3_ASSET_PATH", AtlasManifest::Tli),
            (1, "PAL3A_ASSET_PATH", AtlasManifest::Plug),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var_os(install).unwrap(), None);
            let manifest = vfs.read_to_end(Pal3UiAtlas::manifest_path(kind)).unwrap();
            let (sprites, positions) = match kind {
                AtlasManifest::Tli => (TliDict::parse(&manifest), Default::default()),
                AtlasManifest::Plug => {
                    let layout = vfs.read_to_end("/basedata/basedata/ui/UIPos.pos").unwrap();
                    (
                        pos::parse(&manifest),
                        pos::parse_positions(&manifest, &layout),
                    )
                }
            };
            let rects = BUTTONS.map(|(id, names, fallback)| {
                let path = format!("ui/menu/btn_{}0.tga", names[title]);
                let sprite = sprites
                    .get(&path)
                    .unwrap_or_else(|| panic!("{install}: {path}"));
                let [x, y] = positions
                    .get(&path)
                    .map_or(fallback[title], |&(x, y)| [x as f32, y as f32]);
                (id, x, y, x + sprite.w as f32, y + sprite.h as f32)
            });
            let cover = CoverInput::new(UiTree::from_roots(
                rects
                    .iter()
                    .map(|&(id, x, y, right, bottom)| {
                        sprite_button(
                            id,
                            "button",
                            UiRect::new(x, y, right - x, bottom - y),
                            &[None, None, None],
                        )
                    })
                    .collect(),
            ));
            let mut saw_pal3a_overlap = false;
            for (i, &(id, x, y, right, bottom)) in rects.iter().enumerate() {
                for &(other, ox, oy, oright, obottom) in &rects[..i] {
                    let (left, top, r, b) =
                        (x.max(ox), y.max(oy), right.min(oright), bottom.min(obottom));
                    if left < r && top < b {
                        saw_pal3a_overlap |= (id, other) == (2, 4);
                        let (px, py) = ((left + r) / 2., (top + b) / 2.);
                        let expected = rects
                            .iter()
                            .find(|&&(_, l, t, r, b)| (l..r).contains(&px) && (t..b).contains(&py))
                            .unwrap()
                            .0;
                        assert_eq!(
                            cover.tree.pointer_target([0.; 2], 1., px, py),
                            Some(expected),
                            "{install}: {id}/{other}"
                        );
                    }
                }
            }
            assert_eq!(saw_pal3a_overlap, title == 1);
        }
    }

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
