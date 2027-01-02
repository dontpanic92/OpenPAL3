use radiance::platform_time::Instant;

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::{
    radiance::UiManager,
    ui::{ImmediateUi, UiKey, UiMouseButton, UiRect, UiSprite},
};
use radiance_scripting::{comdef::services::ISprite, services::sprite::SpriteUploader};

use super::{asset_manager::AssetManager, comdef::IPal3UiAtlas};

const ROOT: &str = "/basedata/basedata/SubGame/Appraise";
const FILES: [&str; 8] = [
    "Do/TimeBarbk.tga",
    "Do/TimeBarFo.tga",
    "Do/ExhibitZoom.tga",
    "Do/DoingBk.tga",
    "Exhibit/ExhibitBk.tga",
    "Exhibit/ExhibitRemark.tga",
    "Exhibit/word_type.tga",
    "Exhibit/ExhibitZoom.tga",
];
const DO_BUTTON: [&str; 3] = ["Exhibit/Do0.tga", "Exhibit/Do1.tga", "Exhibit/Do2.tga"];
const QUEUE_BUTTON: [&str; 2] = ["Do/queue0.tga", "Do/queue1.tga"];
const QUEUE_DISABLED: &str = "Do/unQueue.tga";
const STOCK_BUTTON: [&str; 3] = [
    "Do/Magnifier0.tga",
    "Do/Magnifier1.tga",
    "Do/Magnifier2.tga",
];
const STOCK_DISABLED: &str = "Do/unMagnifier.tga";
const SIDE_BUTTON: [&str; 2] = ["Do/Result0.tga", "Do/Result1.tga"];
const TIMER_DIGITS: [&str; 10] = [
    "Number/0.tga",
    "Number/1.tga",
    "Number/2.tga",
    "Number/3.tga",
    "Number/4.tga",
    "Number/5.tga",
    "Number/6.tga",
    "Number/7.tga",
    "Number/8.tga",
    "Number/9.tga",
];
pub(super) const NOTE: [&str; 9] = [
    "UI/Flex/Note0.tga",
    "UI/Flex/Note1.tga",
    "UI/Flex/Note2.tga",
    "UI/Flex/Note3.tga",
    "UI/Flex/Note4.tga",
    "UI/Flex/Note5.tga",
    "UI/Flex/Note6.tga",
    "UI/Flex/Note7.tga",
    "UI/Flex/Note8.tga",
];
/// Retail full-screen dim over the captured 3D scene (`0x527cd0`, alpha `0x3e`).
pub(super) const BACKDROP_DIM_ALPHA: f32 = 1. - 62. / 255.;
/// Retail `MUIDialog` (`DLG_YESNO`, `0x527ad5`, `0x4a16c0`) frame and buttons.
pub(super) const INTRO_DIALOG_RECT: [f32; 4] = [250., 200., 308., 109.];
pub(super) const INTRO_TEXT_RECT: [f32; 4] = [256., 206., 296., 65.];
pub(super) const INTRO_YES_RECT: [f32; 4] = [276., 277., 90., 26.];
pub(super) const INTRO_NO_RECT: [f32; 4] = [442., 277., 90., 26.];
/// Retail `Appraise_Exhibit` entry instruction Note (`0x528b8b`, `0x52916e`).
pub(super) const STUDY_NOTE_FRAME: [f32; 4] = [250., 200., 300., 100.];
/// Retail `Appraise_Do` round title (`0x525b95`, centered inside `DoingBk` pill),
/// magnifier title (`0x525fcc`), and wrong-verdict remark (`0x52585c`) rects.
pub(super) const DO_TITLE_RECT: [f32; 4] = [326., 164., 156., 32.];
pub(super) const DO_ZOOM_TITLE_RECT: [f32; 4] = [326., 164., 156., 32.];
pub(super) const DO_REMARK_RECT: [f32; 4] = [192., 38., 428., 158.];
/// Retail magnifier stock slot origin & stride (`45px` wide + `2px` gap, `0x525c23`).
pub(super) const MAGNIFIER_SLOT_X0: f32 = 552.;
pub(super) const MAGNIFIER_SLOT_PITCH: f32 = 47.;
const VERDICT_FRAME: [f32; 4] = [300., 200., 200., 100.];
pub(super) const NOTE_ANIMATION_SEC: f32 = 0.5;
const NOTE_DEBOUNCE_MS: u128 = 600;
const NOTE_FONT_SIZE: f32 = 16.;
const NOTE_TEXT_COLOR: [f32; 4] = [31. / 255., 251. / 255., 1., 1.];
/// Retail study-gallery hover hit rectangles (`0x528f78`–`0x529015`) on the 800×600 canvas.
pub(super) const STUDY_HOVER_RECTS: [[f32; 4]; 5] = [
    [199., 179., 138., 169.],
    [464., 179., 138., 169.],
    [128., 406., 138., 169.],
    [334., 406., 138., 169.],
    [540., 406., 138., 169.],
];
/// Retail `ExhibitRemark` text rect (`0x52870b`–`0x528746`): `[165+22, 34+6, 428, 158]`.
pub(super) const STUDY_REMARK_RECT: [f32; 4] = [187., 40., 428., 158.];
/// Retail `ExhibitRemark` text color (`0x528762`–`0x52878d`): RGBA `(0, 31, 12, 255)`.
pub(super) const STUDY_REMARK_COLOR: [f32; 4] = [0., 31. / 255., 12. / 255., 1.];
/// Retail zoomed exhibit title rect (`0x528a81`–`0x528aa1`): `[325, 164, 156, 32]`.
pub(super) const STUDY_ZOOM_TITLE_RECT: [f32; 4] = [325., 164., 156., 32.];
/// Retail zoomed exhibit title color (`0x528ab6`–`0x528ae2`): RGBA `(31, 251, 255, 255)`.
pub(super) const STUDY_ZOOM_TITLE_COLOR: [f32; 4] = [31. / 255., 251. / 255., 1., 1.];

pub(super) fn study_hover_slot(layout: AppraisalLayout, pointer: [f32; 2]) -> Option<usize> {
    if layout.scale <= 0. {
        return None;
    }
    let x = (pointer[0] - layout.origin[0]) / layout.scale;
    let y = (pointer[1] - layout.origin[1]) / layout.scale;
    STUDY_HOVER_RECTS
        .iter()
        .position(|&[rx, ry, rw, rh]| x >= rx && x < rx + rw && y >= ry && y < ry + rh)
}

#[derive(Debug, Clone, Default)]
pub(super) struct AppraisalVerdictNote {
    age: f32,
    started: Option<Instant>,
    armed: bool,
}

impl AppraisalVerdictNote {
    pub(super) fn update(&mut self, delta_sec: f32, now: Instant) -> bool {
        if delta_sec.is_finite() && delta_sec > 0. {
            self.age = (self.age + delta_sec).min(NOTE_ANIMATION_SEC);
        }
        let started = *self.started.get_or_insert(now);
        // The first update past the threshold only arms the Note.
        let was_armed = self.armed;
        self.armed |= now.duration_since(started).as_millis() > NOTE_DEBOUNCE_MS;
        was_armed
    }

    pub(super) fn panel(&self) -> ([f32; 4], bool) {
        self.panel_in(VERDICT_FRAME)
    }

    pub(super) fn panel_in(&self, [x, y, w, h]: [f32; 4]) -> ([f32; 4], bool) {
        let ([l, t, r, b], show_text) = opening_note_panel([x, y, x + w, y + h], self.age);
        ([l, t, r - l, b - t], show_text)
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct AppraisalResultNote {
    age: f32,
}

impl AppraisalResultNote {
    pub(super) fn update(&mut self, delta_sec: f32) {
        if delta_sec.is_finite() && delta_sec > 0. {
            self.age = (self.age + delta_sec).min(NOTE_ANIMATION_SEC);
        }
    }

    pub(super) fn panel(&self, [x, y, w, h]: [f32; 4]) -> ([f32; 4], bool) {
        let ([l, t, r, b], show_text) = opening_note_panel([x, y, x + w, y + h], self.age);
        ([l, t, r - l, b - t], show_text)
    }
}

pub(super) fn note_animation_blend(age: f32) -> f32 {
    (1. - (std::f32::consts::PI * (age / NOTE_ANIMATION_SEC).min(1.)).cos()) * 0.5
}

pub(super) fn opening_note_panel([l, t, r, b]: [f32; 4], age: f32) -> ([f32; 4], bool) {
    let [x, y] = [(l + r) * 0.5, (t + b) * 0.5];
    let blend = note_animation_blend(age);
    let lerp = |from: f32, to: f32| (from + (to - from) * blend).trunc();
    (
        [
            lerp(x - 16., l),
            lerp(y - 16., t),
            lerp(x + 16., r),
            lerp(y + 16., b),
        ],
        age >= NOTE_ANIMATION_SEC,
    )
}

pub(super) fn verdict_acknowledged(ui: &UiManager, armed: bool) -> bool {
    armed
        && (ui.is_mouse_clicked(UiMouseButton::Left)
            || [
                UiKey::Enter,
                UiKey::Escape,
                UiKey::Space,
                UiKey::LeftArrow,
                UiKey::RightArrow,
                UiKey::UpArrow,
                UiKey::DownArrow,
                UiKey::Tab,
            ]
            .into_iter()
            .any(|key| ui.is_key_pressed_no_repeat(key)))
}

pub(super) fn note_rects([x, y, w, h]: [f32; 4]) -> [[f32; 4]; 9] {
    let (cw, ch) = (32_f32.min((w * 0.5).floor()), 32_f32.min((h * 0.5).floor()));
    let (r, b) = (x + w - cw, y + h - ch);
    let (w, h) = (w - 2. * cw, h - 2. * ch);
    [
        [x, y, cw, ch],
        [x, b, cw, ch],
        [r, b, cw, ch],
        [r, y, cw, ch],
        [x, y + ch, cw, h],
        [x + cw, b, w, ch],
        [r, y + ch, cw, h],
        [x + cw, y, w, ch],
        [x + cw, y + ch, w, h],
    ]
}

fn result_glyphs(
    [left, top, width, height]: [f32; 4],
    text: &str,
) -> impl Iterator<Item = (char, [f32; 2])> + '_ {
    let start = left + 8.;
    let right = left + width - 8.;
    let bottom = top + height - 8.;
    let mut x = start;
    let mut y = top + 8. + NOTE_FONT_SIZE;
    // The slot-1 renderer checks each GBK character's cell before drawing, not whole words.
    text.chars()
        .filter_map(move |ch| {
            if ch == '\n' {
                x = start;
                y += NOTE_FONT_SIZE;
                return None;
            }
            let advance = if ch.is_ascii() {
                NOTE_FONT_SIZE / 2.
            } else {
                NOTE_FONT_SIZE
            };
            if x + advance > right {
                x = start;
                y += NOTE_FONT_SIZE;
            }
            let position = [x, y];
            x += advance;
            Some((ch, position))
        })
        .take_while(move |(_, [_, y])| *y <= bottom)
        .filter(|(ch, _)| *ch != ' ')
}

/// Resolved texture + UV metadata for retail PAL3 Appraisal sprites.
///
/// Atlas sprites (`UI_opt.tli`) carry their sub-rect UVs; standalone power-of-two
/// TGAs follow retail `UIRenderQuad` (`0x54025f`), mapping `(0, 0)` to
/// `(rect_w / tex_w, rect_h / tex_h)`.
#[derive(Clone, Copy)]
pub(super) struct ResolvedSprite {
    sprite: UiSprite,
    uv_min: [f32; 2],
    uv_max: [f32; 2],
    tex_size: [f32; 2],
    is_atlas: bool,
}

impl ResolvedSprite {
    fn from_atlas(sprite: &ComRc<ISprite>) -> Self {
        Self {
            sprite: UiSprite {
                texture_id: sprite.com_id(),
                uv: [sprite.u0(), sprite.v0(), sprite.u1(), sprite.v1()],
            },
            uv_min: [sprite.u0(), sprite.v0()],
            uv_max: [sprite.u1(), sprite.v1()],
            tex_size: [sprite.width() as f32, sprite.height() as f32],
            is_atlas: true,
        }
    }

    pub(super) fn ui_sprite_for_rect(self, size: [f32; 2]) -> UiSprite {
        let (uv_min, uv_max) = self.uvs_for_rect(size);
        UiSprite {
            texture_id: self.sprite.texture_id,
            uv: [uv_min[0], uv_min[1], uv_max[0], uv_max[1]],
        }
    }

    pub(super) fn from_standalone(sprite: &ComRc<ISprite>) -> Self {
        Self {
            sprite: UiSprite {
                texture_id: sprite.com_id(),
                uv: [0., 0., 1., 1.],
            },
            uv_min: [0., 0.],
            uv_max: [1., 1.],
            tex_size: [sprite.width() as f32, sprite.height() as f32],
            is_atlas: false,
        }
    }

    pub(super) fn uvs_for_rect(self, [w, h]: [f32; 2]) -> ([f32; 2], [f32; 2]) {
        if self.is_atlas {
            (self.uv_min, self.uv_max)
        } else {
            super::ui_art::standalone_ui_uvs(self.tex_size[0], self.tex_size[1], w, h)
        }
    }
}

/// Normal, pressed/selected (`*1.tga`), and hovered (`*2.tga`) sprites for a retail button.
pub(super) type ButtonTextures = [Option<ResolvedSprite>; 3];

#[cfg_attr(all(test, not(vita)), derive(Default))]
pub(super) struct AppraisalArt {
    sprites: [Option<ComRc<ISprite>>; FILES.len()],
    do_button: [Option<ComRc<ISprite>>; 3],
    queue: [Option<ComRc<ISprite>>; 2],
    queue_disabled: Option<ComRc<ISprite>>,
    stock: [Option<ComRc<ISprite>>; 3],
    stock_disabled: Option<ComRc<ISprite>>,
    side: [Option<ComRc<ISprite>>; 2],
    note: [Option<ComRc<ISprite>>; 9],
    dlg_background: Option<ComRc<ISprite>>,
    yes_button: [Option<ComRc<ISprite>>; 3],
    no_button: [Option<ComRc<ISprite>>; 3],
    smt_line: Option<ComRc<ISprite>>,
    digits: [Option<ComRc<ISprite>>; TIMER_DIGITS.len()],
}

#[derive(Clone, Copy)]
pub(super) struct AppraisalLayout {
    pub origin: [f32; 2],
    pub scale: f32,
}

impl AppraisalLayout {
    pub const COMPARISON_EXHIBITS: [[f32; 4]; 2] =
        [[96., 216., 304., 324.], [400., 216., 304., 324.]];

    pub fn fit([width, height]: [f32; 2]) -> Self {
        let scale = (width / 800.).min(height / 600.);
        Self {
            origin: [(width - 800. * scale) / 2., (height - 600. * scale) / 2.],
            scale,
        }
    }

    pub fn position(self, [x, y]: [f32; 2]) -> [f32; 2] {
        [
            self.origin[0] + x * self.scale,
            self.origin[1] + y * self.scale,
        ]
    }

    pub fn size(self, [w, h]: [f32; 2]) -> [f32; 2] {
        [w * self.scale, h * self.scale]
    }

    pub fn place(self, imm: &ImmediateUi<'_>, xy: [f32; 2]) {
        let window = imm.window_pos();
        let pos = self.position(xy);
        imm.set_cursor_pos([pos[0] - window[0], pos[1] - window[1]]);
    }

    pub fn image(self, imm: &ImmediateUi<'_>, sprite: UiSprite, [x, y, w, h]: [f32; 4]) {
        imm.with_window_surface(|surface| {
            surface.draw_sprite(
                sprite,
                UiRect::new(
                    self.position([x, y])[0],
                    self.position([x, y])[1],
                    w * self.scale,
                    h * self.scale,
                ),
            );
        });
    }

    pub fn sprite(self, imm: &ImmediateUi<'_>, sprite: ResolvedSprite, [x, y, w, h]: [f32; 4]) {
        let (uv_min, uv_max) = sprite.uvs_for_rect([w, h]);
        self.image(
            imm,
            UiSprite {
                texture_id: sprite.sprite.texture_id,
                uv: [uv_min[0], uv_min[1], uv_max[0], uv_max[1]],
            },
            [x, y, w, h],
        );
    }

    pub fn panel(self, imm: &ImmediateUi<'_>, [x, y, w, h]: [f32; 4]) {
        imm.draw_rect_filled(
            self.position([x, y]),
            self.size([w, h]),
            [0.12, 0.10, 0.09, 0.95],
        );
    }

    fn verdict_text_position(self) -> [f32; 2] {
        let [x, y, ..] = VERDICT_FRAME;
        // The text child starts one line down within its inset, then reads `\n      `.
        self.position([
            x + 8. + 6. * (NOTE_FONT_SIZE / 2.),
            y + 8. + 2. * NOTE_FONT_SIZE,
        ])
    }

    pub fn draw_verdict_text(self, imm: &ImmediateUi<'_>, text: &str) {
        imm.draw_raw_text(self.verdict_text_position(), NOTE_TEXT_COLOR, text);
    }

    pub fn draw_result_text(self, imm: &ImmediateUi<'_>, rect: [f32; 4], text: &str) {
        let mut utf8 = [0; 4];
        for (glyph, position) in result_glyphs(rect, text) {
            imm.draw_raw_text(
                self.position(position),
                NOTE_TEXT_COLOR,
                &*glyph.encode_utf8(&mut utf8),
            );
        }
    }

    /// Compute the ImGui window font scale that renders retail's 16px (`SetFont(0)` -> slot 1)
    /// text at 16 virtual pixels on the 800×600 canvas.
    pub fn retail_font_scale(self, base_font_size: f32) -> f32 {
        super::ui_art::retail_font_scale(self.scale, base_font_size)
    }

    pub fn draw_timer_digits(
        self,
        imm: &ImmediateUi<'_>,
        seconds: u32,
        mut sprite: impl FnMut(usize) -> Option<ResolvedSprite>,
    ) {
        let digits = timer_digits(seconds);
        let sprites = digits.map(&mut sprite);
        for ((digit, rect), resolved) in digits.into_iter().zip(TIMER_DIGIT_RECTS).zip(sprites) {
            if let Some(resolved) = resolved {
                self.sprite(imm, resolved, rect);
            } else {
                self.place(imm, [rect[0], rect[1]]);
                imm.text(digit.to_string());
            }
        }
    }

    pub fn draw_centered_cyan_title(
        self,
        imm: &ImmediateUi<'_>,
        [x, y, w, h]: [f32; 4],
        text: &str,
    ) {
        let [text_w, text_h] = imm.calc_text_size(text);
        let cx = x + ((w - text_w / self.scale).max(0.) * 0.5);
        let cy = y + ((h - text_h / self.scale).max(0.) * 0.5);
        self.place(imm, [cx, cy]);
        imm.text_colored(STUDY_ZOOM_TITLE_COLOR, text);
    }

    pub fn button(
        self,
        imm: &ImmediateUi<'_>,
        label: &str,
        textures: ButtonTextures,
        selected: bool,
        [x, y, w, h]: [f32; 4],
    ) -> bool {
        self.place(imm, [x, y]);
        let size = self.size([w, h]);
        if let Some(normal) = textures[0] {
            let state = imm.invisible_button(label, size);
            let sprite = if selected || state.active {
                textures[1].unwrap_or(normal)
            } else if state.hovered {
                textures[2].unwrap_or(normal)
            } else {
                normal
            };
            self.sprite(imm, sprite, [x, y, w, h]);
            state.clicked
        } else {
            imm.button_with_size(label, size)
        }
    }
}

fn read_art(vfs: &mini_fs::MiniFs, name: &str) -> anyhow::Result<image::RgbaImage> {
    let path = if name.starts_with("UI/") {
        format!("/basedata/basedata/{name}")
    } else {
        format!("{ROOT}/{name}")
    };
    let bytes = vfs.read_to_end(&path)?;
    Ok(image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)?.into_rgba8())
}

fn fill_fraction(seconds: u32) -> f32 {
    // The timer bar starts full at 01:00, then receives 10 * (seconds + 2)
    // with an upper bound of 620 (0x5259fb, 0x526868).
    if seconds >= 60 {
        1.
    } else {
        (seconds + 2) as f32 / 62.
    }
}

// Two stacked widgets consume only the seconds field (0x525a45–0x525aa5,
// 0x52688d–0x5268b4). The initial minute is stored but not drawn.
const TIMER_DIGIT_RECTS: [[f32; 4]; 2] = [[64., 18., 32., 24.], [64., 42., 32., 24.]];

fn timer_digits(remaining: u32) -> [usize; 2] {
    let seconds = (remaining % 60) as usize;
    [seconds / 10, seconds % 10]
}

impl AppraisalArt {
    pub(super) fn load(
        assets: &AssetManager,
        uploader: &SpriteUploader,
        atlas: &IPal3UiAtlas,
    ) -> Self {
        let load = |name| match read_art(assets.vfs(), name).and_then(|image| {
            let (width, height) = image.dimensions();
            uploader
                .upload(image.into_raw(), width, height)
                .ok_or_else(|| anyhow::anyhow!("sprite upload rejected"))
        }) {
            Ok(sprite) => Some(sprite),
            Err(error) => {
                log::warn!("Cannot load PAL3 Appraisal art {name}: {error:#}");
                None
            }
        };
        Self {
            sprites: FILES.map(load),
            do_button: DO_BUTTON.map(load),
            queue: QUEUE_BUTTON.map(load),
            queue_disabled: load(QUEUE_DISABLED),
            stock: STOCK_BUTTON.map(load),
            stock_disabled: load(STOCK_DISABLED),
            side: SIDE_BUTTON.map(load),
            note: NOTE.map(load),
            dlg_background: atlas.sprite("ui/GameMainUI/MUIDialog/Normal/DlgBackground.tga"),
            yes_button: [
                atlas.sprite("ui/GameMainUI/MUIDialog/Normal/Yes0.tga"),
                atlas.sprite("ui/GameMainUI/MUIDialog/Normal/Yes1.tga"),
                atlas.sprite("ui/GameMainUI/MUIDialog/Normal/Yes2.tga"),
            ],
            no_button: [
                atlas.sprite("ui/GameMainUI/MUIDialog/Normal/No0.tga"),
                atlas.sprite("ui/GameMainUI/MUIDialog/Normal/No1.tga"),
                atlas.sprite("ui/GameMainUI/MUIDialog/Normal/No2.tga"),
            ],
            smt_line: atlas.sprite("ui/GameMainUI/Communal/smt_Line.tga"),
            digits: TIMER_DIGITS.map(load),
        }
    }

    fn resolve_states(sprites: &[Option<ComRc<ISprite>>; 3], is_atlas: bool) -> ButtonTextures {
        sprites.each_ref().map(|sprite| {
            let sprite = sprite.as_ref()?;
            if is_atlas {
                Some(ResolvedSprite::from_atlas(sprite))
            } else {
                Some(ResolvedSprite::from_standalone(sprite))
            }
        })
    }

    fn resolve_pair(sprites: &[Option<ComRc<ISprite>>; 2]) -> ButtonTextures {
        let normal = sprites[0].as_ref().map(ResolvedSprite::from_standalone);
        let pressed = sprites[1].as_ref().map(ResolvedSprite::from_standalone);
        [normal, pressed, None]
    }

    pub(super) fn digit_texture(&self, digit: usize) -> Option<ResolvedSprite> {
        Some(ResolvedSprite::from_standalone(
            self.digits[digit].as_ref()?,
        ))
    }

    pub(super) fn queue_textures(&self, completed: bool) -> ButtonTextures {
        if completed {
            let sprite = self
                .queue_disabled
                .as_ref()
                .map(ResolvedSprite::from_standalone);
            [sprite, sprite, sprite]
        } else {
            Self::resolve_pair(&self.queue)
        }
    }

    pub(super) fn stock_textures(&self, available: bool) -> ButtonTextures {
        if available {
            Self::resolve_states(&self.stock, false)
        } else {
            let sprite = self
                .stock_disabled
                .as_ref()
                .map(ResolvedSprite::from_standalone);
            [sprite, sprite, sprite]
        }
    }

    pub(super) fn side_textures(&self) -> ButtonTextures {
        Self::resolve_pair(&self.side)
    }

    pub(super) fn start_textures(&self) -> ButtonTextures {
        Self::resolve_states(&self.do_button, false)
    }

    pub(super) fn yes_textures(&self) -> ButtonTextures {
        Self::resolve_states(&self.yes_button, true)
    }

    pub(super) fn no_textures(&self) -> ButtonTextures {
        Self::resolve_states(&self.no_button, true)
    }

    pub(super) fn draw_intro_backdrop(&self, imm: &ImmediateUi<'_>, layout: AppraisalLayout) {
        if let Some(sprite) = self.dlg_background.as_ref().map(ResolvedSprite::from_atlas) {
            layout.sprite(imm, sprite, INTRO_DIALOG_RECT);
        } else {
            layout.panel(imm, INTRO_DIALOG_RECT);
        }
    }

    pub(super) fn draw_backdrop(
        &self,
        imm: &ImmediateUi<'_>,
        layout: AppraisalLayout,
        study: bool,
    ) {
        // Retail uses a shared remark panel and distinct study/comparison backdrops.
        let panels: &[_] = if study {
            &[
                (4, [86., 138., 626., 468.]),
                (6, [32., 10., 128., 128.]),
                (5, [165., 34., 468., 104.]),
            ]
        } else {
            &[(3, [90., 136., 624., 462.]), (5, [168., 32., 468., 104.])]
        };
        for &(index, rect) in panels {
            if let Some(sprite) = self.sprites[index]
                .as_ref()
                .map(ResolvedSprite::from_standalone)
            {
                layout.sprite(imm, sprite, rect);
            } else {
                layout.panel(imm, rect);
            }
        }
        if let Some(sprite) = self.smt_line.as_ref().map(ResolvedSprite::from_atlas) {
            layout.sprite(imm, sprite, [0., 0., 14., 600.]);
            layout.sprite(imm, sprite, [786., 0., 14., 600.]);
        }
    }

    pub(super) fn draw_study_zoom_backdrop(&self, imm: &ImmediateUi<'_>, layout: AppraisalLayout) {
        // Retail `Exhibit/ExhibitZoom.tga` at `[86, 136, 714, 605]` (`0x528a24`–`0x528a44`).
        let rect = [86., 136., 628., 469.];
        if let Some(sprite) = self.sprites[7]
            .as_ref()
            .map(ResolvedSprite::from_standalone)
        {
            layout.sprite(imm, sprite, rect);
        } else {
            layout.panel(imm, rect);
        }
    }

    pub(super) fn magnifier_texture(&self) -> Option<ResolvedSprite> {
        Some(ResolvedSprite::from_standalone(self.sprites[2].as_ref()?))
    }

    pub(super) fn draw_note_frame(
        &self,
        imm: &ImmediateUi<'_>,
        layout: AppraisalLayout,
        rect: [f32; 4],
    ) -> bool {
        let ids = self
            .note
            .each_ref()
            .map(|sprite| sprite.as_ref().map(ResolvedSprite::from_standalone));
        if ids.iter().any(Option::is_none) {
            return false;
        }
        for (sprite, rect) in ids.into_iter().zip(note_rects(rect)) {
            if let Some(sprite) = sprite {
                layout.sprite(imm, sprite, rect);
            }
        }
        true
    }

    pub(super) fn draw_timer(&self, imm: &ImmediateUi<'_>, layout: AppraisalLayout, seconds: u32) {
        let [Some(back), Some(fill), ..] = &self.sprites else {
            return;
        };
        let (Some(back), Some(fill)) = (
            Some(ResolvedSprite::from_standalone(back)),
            Some(ResolvedSprite::from_standalone(fill)),
        ) else {
            return;
        };
        let [x, y] = layout.position([16., 0.]);
        let [width, height] = layout.size([772., 92.]);
        let fraction = fill_fraction(seconds);
        let (back_uv_min, back_uv_max) = back.uvs_for_rect([772., 92.]);
        let (fill_uv_min, [fill_u1, fill_v1]) = fill.uvs_for_rect([772., 92.]);
        imm.with_window_surface(|surface| {
            surface.draw_sprite(
                UiSprite {
                    texture_id: back.sprite.texture_id,
                    uv: [
                        back_uv_min[0],
                        back_uv_min[1],
                        back_uv_max[0],
                        back_uv_max[1],
                    ],
                },
                UiRect::new(x, y, width, height),
            );
            surface.draw_sprite(
                UiSprite {
                    texture_id: fill.sprite.texture_id,
                    uv: [fill_uv_min[0], fill_uv_min[1], fill_u1 * fraction, fill_v1],
                },
                UiRect::new(x, y, width * fraction, height),
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(vita))]
    #[test]
    fn appraisal_timer_emits_resolved_background_then_cropped_fill() {
        use std::{cell::RefCell, rc::Rc};

        use crate::openpal3::ui::RecordingFactory;
        use radiance::ui::ImmediateWindowOptions;
        use radiance_scripting::services::ImguiTextureCache;

        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            RecordingFactory::default(),
        ))));
        let uploader = SpriteUploader::new(&cache.borrow());
        let mut art = AppraisalArt::default();
        for (slot, value) in [0, 1].into_iter().zip([0x33, 0x77]) {
            art.sprites[slot] = uploader.upload(vec![value; 1024 * 128 * 4], 1024, 128);
        }
        let manager = crate::test_imgui::ui_manager();
        manager.set_texture_resolver(cache.clone());
        manager.frame(1. / 60., |manager| {
            manager.with_immediate_window(
                "Appraisal timer output",
                ImmediateWindowOptions::fullscreen_overlay([800., 600.]),
                |imm| art.draw_timer(imm, AppraisalLayout::fit([800., 600.]), 29),
            );
        });
        // Resolve only after painting so the first draw also exercises queued uploads.
        let ids = [0, 1].map(|slot| {
            cache
                .borrow_mut()
                .resolve(i64::from(art.sprites[slot].as_ref().unwrap().com_id()))
                .unwrap()
        });
        let context = manager.imgui_context();
        let mut raw = context.context_mut();
        let mut painted = Vec::new();
        for list in raw.render().draw_lists() {
            for command in list.commands() {
                if let imgui::DrawCmd::Elements { count, cmd_params } = command
                    && ids.contains(&cmd_params.texture_id)
                {
                    assert_eq!(count, 6);
                    let indices =
                        &list.idx_buffer()[cmd_params.idx_offset..cmd_params.idx_offset + count];
                    let [top_left, bottom_right] = [indices[0], indices[2]]
                        .map(|index| list.vtx_buffer()[cmd_params.vtx_offset + usize::from(index)]);
                    assert_eq!(top_left.pos, [16., 0.]);
                    assert_eq!(top_left.uv, [0., 1. - 92. / 128.]);
                    painted.push((cmd_params.texture_id, bottom_right.pos, bottom_right.uv));
                }
            }
        }
        assert_eq!(
            painted,
            [
                (ids[0], [788., 92.], [772. / 1024., 1.]),
                (ids[1], [402., 92.], [386. / 1024., 1.]),
            ]
        );
    }

    #[test]
    fn appraisal_timer_art_uses_native_fill_steps() {
        assert_eq!(fill_fraction(60), 1.);
        assert_eq!(fill_fraction(59), 61. / 62.);
        assert_eq!(fill_fraction(0), 2. / 62.);
    }

    #[test]
    fn appraisal_layout_scales_the_art_and_hit_regions_together() {
        let layout = AppraisalLayout::fit([1600., 900.]);
        assert_eq!(layout.origin, [200., 0.]);
        assert_eq!(layout.position([552., 146.]), [1028., 219.]);
        assert_eq!(layout.size([45., 64.]), [67.5, 96.]);
        let narrow = AppraisalLayout::fit([600., 800.]);
        assert_eq!(narrow.origin, [0., 175.]);
        assert_eq!(narrow.position([800., 600.]), [600., 625.]);
    }

    #[test]
    fn appraisal_hud_draws_the_seconds_field_with_leading_zero() {
        assert_eq!(timer_digits(60), [0, 0]);
        assert_eq!(timer_digits(59), [5, 9]);
        assert_eq!(timer_digits(9), [0, 9]);
        assert_eq!(timer_digits(0), [0, 0]);

        let layout = AppraisalLayout::fit([1600., 900.]);
        let [tens, ones] =
            TIMER_DIGIT_RECTS.map(|[x, y, w, h]| (layout.position([x, y]), layout.size([w, h])));
        assert_eq!(tens, ([296., 27.], [48., 36.]));
        assert_eq!(ones, ([296., 63.], [48., 36.]));
    }

    #[test]
    fn appraisal_verdict_note_skin_fits_the_retail_dialog_bounds() {
        let rects = note_rects(VERDICT_FRAME);
        assert_eq!(rects[0], [300., 200., 32., 32.]);
        assert_eq!(rects[2], [468., 268., 32., 32.]);
        assert_eq!(rects[8], [332., 232., 136., 36.]);
        let area: f32 = rects.iter().map(|rect| rect[2] * rect[3]).sum();
        assert_eq!(area, 200. * 100.);
    }

    #[test]
    fn appraisal_verdicts_share_the_scaled_retail_glyph_origin() {
        let session =
            super::super::minigames::AppraisalSession::new(true, [false; 5], vec![], vec![]);
        let mut context = crate::test_imgui::context();
        context.set_ini_filename(None);
        context.fonts().build_rgba32_texture();
        for (viewport, glyph_origin) in
            [([800., 600.], [356., 240.]), ([1600., 900.], [734., 360.])]
        {
            let layout = AppraisalLayout::fit(viewport);
            context.io_mut().display_size = viewport;
            let ui = context.frame();
            ui.window("##verdict_geometry")
                .position([0., 0.], imgui::Condition::Always)
                .size(viewport, imgui::Condition::Always)
                .title_bar(false)
                .draw_background(false)
                .resizable(false)
                .build(|| {
                    let base_font_size = ui.current_font_size();
                    ui.set_window_font_scale(layout.retail_font_scale(base_font_size));
                    ImmediateUi::with_raw_ui_for_test(ui, |imm| {
                        for correct in [true, false] {
                            layout.draw_verdict_text(imm, session.verdict_text(correct));
                        }
                    });
                    let list = ui.get_window_draw_list();
                    for correct in [true, false] {
                        list.add_text(glyph_origin, NOTE_TEXT_COLOR, session.verdict_text(correct));
                    }
                });
            let vertices: Vec<_> = context
                .render()
                .draw_lists()
                .flat_map(|list| list.vtx_buffer().iter().map(|vertex| vertex.pos))
                .collect();
            assert!(!vertices.is_empty());
            let (actual, expected) = vertices.split_at(vertices.len() / 2);
            assert_eq!(actual, expected, "viewport {viewport:?}");
        }
    }

    #[test]
    fn appraisal_result_uses_retail_summary_and_story_row_positions() {
        let summary = "\n\n        剩余时间:   59\n        剩余放大镜: 2\n        鉴定成功:   2\n        总分数:     520\n";
        let cover: Vec<_> = result_glyphs([278., 200., 256., 200.], summary)
            .filter(|(_, [x, _])| *x == 350.)
            .collect();
        assert_eq!(
            cover,
            [
                ('剩', [350., 256.]),
                ('剩', [350., 272.]),
                ('鉴', [350., 288.]),
                ('总', [350., 304.]),
            ]
        );
        let story = format!("{summary}\n\n        获得物品: \n\n        古董一\n        古董二\n");
        let story_glyphs: Vec<_> = result_glyphs([278., 150., 256., 240.], &story)
            .filter(|(_, [x, y])| *x == 350. && *y >= 300.)
            .collect();
        assert_eq!(
            story_glyphs,
            [
                ('获', [350., 302.]),
                ('古', [350., 334.]),
                ('古', [350., 350.])
            ]
        );
        assert_eq!(
            AppraisalLayout::fit([1600., 900.]).position(story_glyphs[1].1),
            [725., 501.]
        );
    }

    #[test]
    fn appraisal_result_wraps_cells_only_past_the_retail_right_edge() {
        let text = format!("\n\n        剩余时间:   59\n{}A中文\nB", " ".repeat(27));
        let glyphs: Vec<_> = result_glyphs([278., 200., 256., 200.], &text).collect();
        assert_eq!(
            &glyphs[4..],
            &[
                (':', [414., 256.]),
                ('5', [446., 256.]),
                ('9', [454., 256.]),
                ('A', [502., 272.]),
                ('中', [510., 272.]),
                ('文', [286., 288.]),
                ('B', [286., 304.]),
            ]
        );
        let glyphs: Vec<_> = result_glyphs([278., 200., 256., 96.], &text).collect();
        assert_eq!(glyphs.last(), Some(&('文', [286., 288.])));
    }

    #[test]
    fn appraisal_result_note_opens_over_half_second_before_revealing_text() {
        let target = [278., 200., 256., 200.];
        let mut note = AppraisalResultNote::default();
        assert_eq!(note.panel(target), ([390., 284., 32., 32.], false));
        note.update(0.25);
        assert_eq!(note.panel(target), ([334., 242., 144., 116.], false));
        note.update(0.25);
        assert_eq!(note.panel(target), (target, true));
    }

    #[test]
    fn appraisal_verdict_discards_the_arming_click_and_requires_a_fresh_input() {
        use std::time::Duration;

        let mut note = AppraisalVerdictNote::default();
        let start = Instant::now();
        assert!(!note.update(0., start));
        let manager = UiManager::new_headless();
        manager.prepare_headless_frame([800., 600.]);
        let context = manager.imgui_context();
        context.context_mut().io_mut().add_mouse_pos_event([5., 5.]);
        context
            .context_mut()
            .io_mut()
            .add_mouse_button_event(imgui::MouseButton::Left, true);
        let frame = |armed| {
            let acknowledged = std::cell::Cell::new(false);
            manager.update(0., |_| {
                acknowledged.set(verdict_acknowledged(&manager, armed))
            });
            acknowledged.get()
        };
        let armed = note.update(0.601, start + Duration::from_millis(601));
        assert!(!frame(armed));

        let armed = note.update(0., start + Duration::from_millis(602));
        assert!(armed);
        assert!(!frame(armed));

        context
            .context_mut()
            .io_mut()
            .add_mouse_button_event(imgui::MouseButton::Right, true);
        assert!(!frame(true));

        context
            .context_mut()
            .io_mut()
            .add_mouse_button_event(imgui::MouseButton::Left, false);
        frame(false);
        context
            .context_mut()
            .io_mut()
            .add_mouse_button_event(imgui::MouseButton::Left, true);
        assert!(frame(true));

        context
            .context_mut()
            .io_mut()
            .add_key_event(imgui::Key::Space, true);
        assert!(frame(true));
    }

    #[test]
    fn appraisal_study_hover_rects_match_retail_five_shelf_regions() {
        let layout = AppraisalLayout {
            origin: [100., 50.],
            scale: 2.,
        };
        for (slot, [rx, ry, rw, rh]) in STUDY_HOVER_RECTS.into_iter().enumerate() {
            let center = [
                layout.origin[0] + (rx + rw * 0.5) * layout.scale,
                layout.origin[1] + (ry + rh * 0.5) * layout.scale,
            ];
            assert_eq!(study_hover_slot(layout, center), Some(slot));
            let top_left = [
                layout.origin[0] + rx * layout.scale,
                layout.origin[1] + ry * layout.scale,
            ];
            assert_eq!(study_hover_slot(layout, top_left), Some(slot));
            // Exclusive right/bottom edge (matches Win32 PtInRect).
            let right_edge = [
                layout.origin[0] + (rx + rw) * layout.scale,
                layout.origin[1] + (ry + rh * 0.5) * layout.scale,
            ];
            assert_eq!(study_hover_slot(layout, right_edge), None);
        }
        // Gap between top row and bottom row.
        assert_eq!(
            study_hover_slot(
                layout,
                [layout.origin[0] + 400. * 2., layout.origin[1] + 380. * 2.]
            ),
            None
        );
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH"]
    fn shipped_appraisal_comparison_art_decodes() {
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let mut missing = Vec::new();
        for name in FILES
            .into_iter()
            .chain(DO_BUTTON)
            .chain(QUEUE_BUTTON)
            .chain([QUEUE_DISABLED])
            .chain(STOCK_BUTTON)
            .chain([STOCK_DISABLED])
            .chain(SIDE_BUTTON)
            .chain(NOTE)
            .chain(TIMER_DIGITS)
        {
            match read_art(&vfs, name) {
                Ok(image) => {
                    assert!(image.width() > 0 && image.height() > 0, "{name}");
                    assert!(image.pixels().any(|pixel| pixel.0[3] != 0), "{name}");
                }
                Err(_) => missing.push(name),
            }
        }
        assert!(missing.is_empty(), "missing appraisal art: {missing:?}");
    }

    #[test]
    fn appraisal_sprite_uvs_preserve_atlas_subrects_and_crop_padded_standalone_tgas() {
        let atlas = ResolvedSprite {
            sprite: UiSprite::new(radiance::ui::UiTextureId(1), [0.25, 0.5, 0.75, 0.625]),
            uv_min: [0.25, 0.5],
            uv_max: [0.75, 0.625],
            tex_size: [14., 600.],
            is_atlas: true,
        };
        assert_eq!(
            atlas.uvs_for_rect([14., 600.]),
            ([0.25, 0.5], [0.75, 0.625])
        );

        let standalone = ResolvedSprite {
            sprite: UiSprite::new(radiance::ui::UiTextureId(2), [0., 0., 1., 1.]),
            uv_min: [0., 0.],
            uv_max: [1., 1.],
            tex_size: [1024., 512.],
            is_atlas: false,
        };
        assert_eq!(
            standalone.uvs_for_rect([626., 468.]),
            ([0., 1. - 468. / 512.], [626. / 1024., 1.])
        );
        // Oversized rect clamps UVs to [0, 1] rather than wrapping.
        assert_eq!(
            standalone.uvs_for_rect([2048., 1024.]),
            ([0., 0.], [1., 1.])
        );

        let layout = AppraisalLayout::fit([1600., 1200.]);
        assert!((layout.retail_font_scale(32.) - 1.0).abs() < 1e-6);
        assert!((layout.retail_font_scale(16.) - 2.0).abs() < 1e-6);
    }
}
