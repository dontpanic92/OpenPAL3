use anyhow::{Context, Result, bail};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{
        ControlKind, UiInspectionCollector, UiNode, UiPaintContext, UiRect, UiSurface, UiTree,
        UiTreeId,
    },
};
use radiance_scripting::{
    comdef::services::ISprite,
    services::{sprite::SpriteUploader, texture_resolver::TextureResolver, ui_host::ImguiUiHost},
};

use crate::openpal3::{asset_manager::AssetManager, states::stats::Resources};

use super::{
    ending_gains::GainLabels,
    ending_ui::{
        ENDING_BACKGROUND_LAYER, ENDING_BACKGROUND_NAME, EndingUiInput, EndingUiKind, EndingUiStep,
        EndingUiTask, bitmap_uv,
    },
    native_integer,
};

const GAUGE_RECTS: [[i32; 4]; 3] = [[83, 46, 168, 58], [86, 71, 171, 83], [84, 97, 169, 109]];
const USE_RECTS: [[i32; 4]; 6] = [
    [136, 134, 200, 166],
    [51, 134, 115, 166],
    [51, 108, 115, 140],
    [136, 108, 200, 140],
    [51, 160, 115, 192],
    [136, 160, 200, 192],
];

#[derive(Debug, Clone, Copy)]
pub struct ExpGauge {
    length: f32,
    target: f32,
    value_per_pixel: f32,
    value: f32,
}

impl ExpGauge {
    fn new(current: i32, maximum: i32) -> Self {
        let maximum = maximum as f32;
        let current = (current as f32).max(0.).min(maximum);
        Self {
            length: 0.,
            target: if maximum > 0. {
                ((f64::from(current) * f64::from(81. / maximum)) as f32).min(81.)
            } else {
                0.
            },
            value_per_pixel: maximum / 81.,
            value: 0.,
        }
    }

    fn advance(&mut self, delta: f32) {
        if self.length < self.target {
            let length = f64::from(self.length) + f64::from(delta) * 36.;
            self.length = if length >= f64::from(self.target) {
                self.target
            } else {
                length as f32
            };
            self.value = (f64::from(self.value_per_pixel) * f64::from(self.length)) as f32;
        }
    }

    pub fn displayed_value(&self) -> i32 {
        native_integer(self.value)
    }

    fn fill_rect(&self, index: usize) -> [i32; 4] {
        let [left, top, _, bottom] = GAUGE_RECTS[index];
        [
            left + 1,
            top + 2,
            (f64::from(left + 1) + f64::from(self.length)) as i32,
            bottom - 3,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpCharacter {
    pub level: i32,
    pub earned_experience: i32,
    pub current: Resources,
    pub maximum: Resources,
    /// Native catalog order: water, fire, thunder, wind, earth, mixed.
    pub spell_uses: [u16; 6],
    /// Native condition flags 1..5, not elemental affinities.
    pub conditions: [bool; 5],
}

pub struct ExpRow {
    pub role: usize,
    pub character: ExpCharacter,
    pub title: String,
    pub portrait_tint: u32,
    pub position: [i32; 2],
    pub experience: Option<i32>,
    pub gauges: [ExpGauge; 3],
    /// Native controls 0x202..0x207, in drawing order.
    pub spell_use_text: [String; 6],
}

#[derive(Debug, PartialEq, Eq)]
pub enum ExpEvent {
    Experience { row: usize, value: i32 },
    Move { row: usize, position: [i32; 2] },
}

pub struct ExpRowsStep {
    pub events: Vec<ExpEvent>,
    /// Only these UI leaf tasks; not admission or aggregate victory completion.
    pub finished: bool,
}

/// Read-only ordinary result-card admission and UI leaf animations.
/// Native 0x5184e0 packs present characters into four horizontal cards,
/// including disabled/KO members. It never grants the displayed experience.
pub struct ExpPanel {
    rows: Vec<ExpRow>,
    done: Vec<[bool; 2]>,
    admission: EndingUiTask,
    start: f32,
    visible: bool,
    animation_start: Option<f32>,
    last_animation_time: Option<f32>,
}

impl ExpPanel {
    pub(super) fn activate_at(&mut self, start: f32) -> Result<()> {
        self.admission.activate_at(start)?;
        self.start = start;
        Ok(())
    }

    pub fn new(
        characters: [Option<ExpCharacter>; 5],
        labels: &GainLabels,
        start: f32,
    ) -> Result<Self> {
        let admission = EndingUiTask::new(EndingUiKind::Rewards, start, 2., [0; 3])?;
        if characters.iter().flatten().count() > 4
            || characters.iter().flatten().any(|character| {
                !(1..=100).contains(&character.level)
                    || character.spell_uses.iter().any(|&uses| uses > 8 * 255)
            })
        {
            bail!("Unsupported experience-panel roster or progression");
        }
        let mut rows = Vec::new();
        for (role, character) in characters.into_iter().enumerate() {
            let Some(character) = character else {
                continue;
            };
            let portrait_tint = [
                (2, 0xff399aad),
                (3, 0xffde7531),
                (1, 0xffa466ea),
                (0, 0xff52b66b),
                (4, 0xffd6ae5a),
            ]
            .into_iter()
            .find_map(|(condition, color)| character.conditions[condition].then_some(color))
            .unwrap_or(u32::MAX);
            rows.push(ExpRow {
                role,
                title: labels.level_title(role, character.level),
                portrait_tint,
                position: [rows.len() as i32 * 200, -256],
                experience: None,
                gauges: [
                    ExpGauge::new(character.current.hp, character.maximum.hp),
                    ExpGauge::new(character.current.qi, character.maximum.qi),
                    ExpGauge::new(character.current.mp, character.maximum.mp),
                ],
                spell_use_text: [3, 2, 0, 1, 4, 5]
                    .map(|group| character.spell_uses[group].to_string()),
                character,
            });
        }
        Ok(Self {
            done: vec![[false; 2]; rows.len()],
            rows,
            admission,
            start,
            visible: false,
            animation_start: None,
            last_animation_time: None,
        })
    }

    pub fn rows(&self) -> &[ExpRow] {
        &self.rows
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Native widget update uses frame delta, independently of UI task clocks.
    pub fn advance_gauges(&mut self, delta: f32, group_valid: bool) -> Result<()> {
        if !group_valid || !delta.is_finite() || delta < 0. {
            bail!("Invalidated experience-panel gauges or frame delta");
        }
        if self.visible {
            for row in &mut self.rows {
                for gauge in &mut row.gauges {
                    gauge.advance(delta);
                }
            }
        }
        Ok(())
    }

    pub fn advance_admission_to(
        &mut self,
        now: f32,
        input: EndingUiInput,
        group_valid: bool,
    ) -> Result<EndingUiStep> {
        let step = self.admission.advance_to(
            now,
            EndingUiInput {
                // 0x518b20 reads the first card's +0xb0 flag, cleared by
                // show. Finishing its UI animations does not set that flag.
                rewards_finished: false,
                ..input
            },
            group_valid,
        )?;
        self.visible |= step.show_rewards;
        Ok(step)
    }
}

#[derive(Clone)]
pub struct ExpPanelOverlay {
    sprites: [ComRc<ISprite>; 12],
    cards: [UiTree; 5],
    surface: ComRc<IUiHost>,
}

impl ExpPanelOverlay {
    pub fn load(assets: &AssetManager, uploader: &SpriteUploader) -> Result<Self> {
        if !matches!(
            assets.game(),
            crate::GameType::PAL3 | crate::GameType::PAL3A
        ) {
            bail!("Experience cards are only verified for PAL3 and PAL3A");
        }
        let mut sprites = Vec::new();
        for path in [
            "ui/combat/result/back.tga",
            "ui/combat/result/face/0.tga",
            "ui/combat/result/face/1.tga",
            "ui/combat/result/face/2.tga",
            "ui/combat/result/face/3.tga",
            "ui/combat/result/face/4.tga",
            "ui/combat/result/face/SLOT.tga",
            "ui/combat/result/face/HP.tga",
            "ui/combat/result/face/GP.tga",
            "ui/combat/result/face/MP.tga",
            "ui/combat/result/face/HP-GP-MP.tga",
            "gbdata/number.tga",
        ] {
            let bytes = assets
                .vfs()
                .read_to_end(format!("/basedata/basedata/{path}"))?;
            let rgba =
                image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)?.to_rgba8();
            sprites.push(
                uploader
                    .upload(rgba.to_vec(), rgba.width(), rgba.height())
                    .context("Cannot upload experience-card artwork")?,
            );
        }
        Ok(Self::new(sprites.try_into().ok().unwrap()))
    }

    fn new(sprites: [ComRc<ISprite>; 12]) -> Self {
        Self {
            sprites,
            cards: std::array::from_fn(|role| {
                let mut node = UiNode::new(
                    0,
                    &format!("Experience card: role {}", role + 1),
                    UiRect::new(0., 0., 256., 256.),
                    ControlKind::Static,
                );
                node.custom_paint = true;
                UiTree::from_node(node)
            }),
            surface: ImguiUiHost::create(),
        }
    }

    pub fn draw(
        &self,
        panel: &ExpPanel,
        ui: &imgui::Ui,
        textures: &mut dyn TextureResolver,
        origin: [f32; 2],
        scale: f32,
        mut inspection: Option<&mut UiInspectionCollector>,
    ) -> Result<()> {
        if !scale.is_finite() || scale <= 0. || origin.iter().any(|v| !v.is_finite()) {
            bail!("Invalid experience-card canvas");
        }
        if !panel.visible() {
            return Ok(());
        }
        let textures: Vec<_> = self
            .sprites
            .iter()
            .map(|sprite| {
                textures
                    .resolve(i64::from(sprite.com_id()))
                    .context("Experience-card texture is unavailable")
            })
            .collect::<Result<_>>()?;
        for row in panel.rows() {
            let origin = [
                origin[0] + row.position[0] as f32 * scale,
                origin[1] + row.position[1] as f32 * scale,
            ];
            let tree = &self.cards[row.role];
            let frame = tree.artwork_frame(origin, scale, None, None);
            let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
                self.paint_card(ui, &textures, row, [ctx.bounds.x, ctx.bounds.y], scale);
            };
            if let Some(inspection) = inspection.as_deref_mut() {
                let layer =
                    inspection.ensure_layer(ENDING_BACKGROUND_LAYER, ENDING_BACKGROUND_NAME, false);
                inspection.layer_mut(layer).present_tree(
                    UiTreeId(row.role as u64 + 1),
                    &self.surface,
                    tree,
                    &frame,
                    Some(&painter),
                );
            } else {
                tree.paint_frame_with(&self.surface, &frame, &painter);
            }
        }
        Ok(())
    }

    fn paint_card(
        &self,
        ui: &imgui::Ui,
        textures: &[imgui::TextureId],
        row: &ExpRow,
        origin: [f32; 2],
        scale: f32,
    ) {
        let draw = ui.get_background_draw_list();
        let image = |index: usize, rect: [f32; 4], uv: [f32; 4], color| {
            draw.add_image(
                textures[index],
                [origin[0] + rect[0] * scale, origin[1] + rect[1] * scale],
                [origin[0] + rect[2] * scale, origin[1] + rect[3] * scale],
            )
            .uv_min([uv[0], uv[1]])
            .uv_max([uv[2], uv[3]])
            .col(color)
            .build();
        };
        let bitmap = |index: usize, rect: [f32; 4], color| {
            let sprite = &self.sprites[index];
            image(
                index,
                rect,
                bitmap_uv(
                    [sprite.width(), sprite.height()],
                    [rect[2] - rect[0], rect[3] - rect[1]],
                ),
                color,
            );
        };
        bitmap(0, [0., 0., 256., 256.], u32::MAX);
        bitmap(
            row.role + 1,
            [15., -15., 79., 113.],
            rgba_color(row.portrait_tint),
        );
        for (index, gauge) in row.gauges.iter().enumerate() {
            for (sprite, rect, height) in [
                (6, GAUGE_RECTS[index], 16.),
                (7 + index, gauge.fill_rect(index), 8.),
            ] {
                if rect[0] == rect[2] {
                    continue;
                }
                // Original 0x540440 crops the texture, rather than stretching
                // its full UVs; decoded bottom-origin TGA needs inverted V.
                image(
                    sprite,
                    [
                        rect[0] as f32 + 0.5,
                        rect[1] as f32,
                        rect[2] as f32 + 0.5,
                        rect[3] as f32,
                    ],
                    [
                        0.,
                        1. - (rect[3] - rect[1]) as f32 / height + 0.5 / height,
                        ((rect[2] - rect[0]) as f32 - 0.5) / 128.,
                        1.,
                    ],
                    u32::MAX,
                );
            }
        }
        bitmap(10, [66., 42., 130., 109.], u32::MAX);
        for (text, rect) in row.spell_use_text.iter().zip(USE_RECTS) {
            draw_centered_text(ui, text, rect, origin, scale);
        }
        if let Some(experience) = row.experience {
            draw_centered_text(
                ui,
                &experience.to_string(),
                [0, 211, 187, 243],
                origin,
                scale,
            );
        }
        draw_centered_text(ui, &row.title, [0, 0, 187, 32], origin, scale);
        for ((gauge, position), color) in row
            .gauges
            .iter()
            .zip([[105., 51.], [117., 76.], [107., 102.]])
            .zip([0xffa0bcfa, 0xfffbe0a2, 0xfffaa8d5])
        {
            for (index, digit) in gauge.displayed_value().to_string().bytes().enumerate() {
                let digit = i32::from(digit) - i32::from(b'0');
                let column = (digit % 4) as f32;
                let row = (digit / 4) as f32;
                let x = position[0] + index as f32 * 12.;
                // Native numeric font is the shipped atlas, with width12
                // and height15.6 (0x4df710 / DLL 0x10023270).
                image(
                    11,
                    [x, position[1] - 15.6, x + 12., position[1]],
                    [column / 4., row / 3., (column + 1.) / 4., (row + 1.) / 3.],
                    rgba_color(color),
                );
            }
        }
    }
}

fn rgba_color(color: u32) -> u32 {
    (color & 0xff00ff00) | ((color & 0xff) << 16) | ((color >> 16) & 0xff)
}

fn centered_glyphs(text: &str, rect: [i32; 4]) -> Vec<super::ending_rewards::Glyph> {
    let bytes = text
        .chars()
        .map(|ch| if ch.is_ascii() { 1 } else { 2 })
        .sum::<i32>();
    let offset_x = (rect[2] - rect[0] - 16 - bytes * 6) / 2;
    let offset_y = (rect[3] - rect[1] - 16 - 12) / 2;
    let mut glyphs = Vec::new();
    let (mut x, mut y) = (0, 12);
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => {
                    x = 0;
                    y += 12;
                }
                Some('t') => x = (x / 6 + 8) / 8 * 8 * 6,
                _ => {}
            }
            continue;
        }
        let advance = if ch.is_ascii() { 6 } else { 12 };
        let mut glyph_x = rect[0] + 8 + offset_x + x;
        if glyph_x + advance > rect[2] - 8 {
            x = 0;
            y += 12;
            // Native wrapping loses the center offset for this glyph.
            glyph_x = rect[0] + 8;
        }
        let glyph_y = rect[1] + 8 + offset_y + y;
        if glyph_y > rect[3] - 8 {
            break;
        }
        glyphs.push(super::ending_rewards::Glyph {
            ch,
            position: [glyph_x as f32, glyph_y as f32],
        });
        x += advance;
    }
    glyphs
}

fn draw_centered_text(ui: &imgui::Ui, text: &str, rect: [i32; 4], origin: [f32; 2], scale: f32) {
    let _font = radiance::imgui::game_font(radiance::imgui::GameFontSize::SMALL)
        .map(|font| ui.push_font(font));
    for glyph in centered_glyphs(text, rect) {
        let mut buffer = [0; 4];
        let text = glyph.ch.encode_utf8(&mut buffer);
        unsafe {
            imgui::sys::ImDrawList_AddText_FontPtr(
                imgui::sys::igGetBackgroundDrawList_Nil(),
                imgui::sys::igGetFont(),
                12. * scale,
                imgui::sys::ImVec2 {
                    x: origin[0] + glyph.position[0] * scale,
                    y: origin[1] + (glyph.position[1] - 12.) * scale,
                },
                u32::MAX,
                text.as_ptr().cast(),
                text.as_ptr().add(text.len()).cast(),
                0.,
                std::ptr::null(),
            );
        }
    }
}

impl ExpPanel {
    /// Call in the UI update phase, independently of the ending-group scan.
    /// Both native callbacks capture their clock on their first dispatch,
    /// not when admission creates the card or when its delay expires.
    pub fn advance_rows_to(&mut self, now: f32, group_valid: bool) -> Result<ExpRowsStep> {
        if !group_valid
            || !now.is_finite()
            || now < self.start
            || self.last_animation_time.is_some_and(|last| now < last)
        {
            bail!("Invalidated experience-panel animation or clock");
        }
        self.last_animation_time = Some(now);
        let mut events = Vec::new();
        if self.visible {
            let start = *self.animation_start.get_or_insert(now);
            for (index, (row, done)) in self.rows.iter_mut().zip(&mut self.done).enumerate() {
                let elapsed = f64::from(now) - f64::from(start);
                if !done[0] && elapsed > 0. {
                    // 0x519080 stores both fraction and interpolated value as
                    // f32 before x87 round-to-nearest-even integer conversion.
                    let fraction = (elapsed / 2.) as f32;
                    let target = row.character.earned_experience as f32;
                    let value = native_integer((f64::from(target) * f64::from(fraction)) as f32);
                    row.experience = Some(value);
                    events.push(ExpEvent::Experience { row: index, value });
                    if fraction >= 1. {
                        let value = native_integer(target);
                        row.experience = Some(value);
                        events.push(ExpEvent::Experience { row: index, value });
                        done[0] = true;
                    }
                }
                let delay = index as f32 * 0.08f32;
                let elapsed = elapsed - f64::from(delay);
                if !done[1] && elapsed > 0. {
                    // 0x518fe0 uses acceleration 3000, not a duration or
                    // linear interpolation. Equality at the target is not done.
                    let y = ((elapsed * 3000.) * elapsed) * 0.5 - 256.;
                    let y = if y > 0. {
                        done[1] = true;
                        0.
                    } else {
                        y
                    };
                    // 0x553514 truncates coordinates, unlike counter FISTP.
                    row.position[1] = y as i32;
                    events.push(ExpEvent::Move {
                        row: index,
                        position: row.position,
                    });
                }
            }
        }
        Ok(ExpRowsStep {
            events,
            finished: self.done.iter().all(|done| done[0] && done[1]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels() -> GainLabels {
        GainLabels::parse(
            "Jingtian $A&\nXuejian $B&\nLongkui $C&\nZixuan $D&\nChangqing $E&\
             \nLevel $Lv&\nLevelup $Up&\nMastered $Learned&",
        )
        .unwrap()
    }

    fn character(experience: i32) -> ExpCharacter {
        ExpCharacter {
            level: 2,
            earned_experience: experience,
            current: Resources::default(),
            maximum: Resources {
                hp: 100,
                qi: 40,
                mp: 50,
            },
            spell_uses: [0; 6],
            conditions: [false; 5],
        }
    }

    #[test]
    fn retained_experience_cards_follow_packed_roles_without_advancing_on_replay() {
        use std::rc::Rc;

        use crate::openpal3::scene::mechanism_tests::UnusedFactory;
        use radiance::ui::{UiInspectionHighlight, UiInspectionSpace, UiScreenId};
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }

        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let uploader = SpriteUploader::new(&cache);
        let sprite = uploader.upload(vec![255; 256 * 256 * 4], 256, 256).unwrap();
        let overlay = ExpPanelOverlay::new(std::array::from_fn(|_| sprite.clone()));
        let mut ctx = crate::test_imgui::context();
        ctx.set_ini_filename(None);
        ctx.io_mut().display_size = [1200., 900.];
        ctx.fonts().build_rgba32_texture();
        let mut render = |panel: &ExpPanel, inspect| {
            let mut capture = UiInspectionCollector::new(
                UiScreenId(12),
                1,
                UiRect::new(0., 0., 1200., 900.),
                [1.; 2],
            );
            overlay
                .draw(
                    panel,
                    ctx.frame(),
                    &mut Textures,
                    [7., 11.],
                    1.5,
                    if inspect { Some(&mut capture) } else { None },
                )
                .unwrap();
            let draw = ctx.render();
            let vertices: Vec<_> = (draw.total_vtx_count > 0)
                .then(|| {
                    draw.draw_lists()
                        .flat_map(|list| list.vtx_buffer().iter().map(|v| (v.pos, v.uv, v.col)))
                        .collect()
                })
                .unwrap_or_default();
            (capture.finish(), vertices)
        };
        let mut first = character(123);
        first.current.hp = 50;
        first.conditions[2] = true;
        let mut panel = ExpPanel::new(
            [None, Some(first), None, None, Some(character(42))],
            &labels(),
            0.,
        )
        .unwrap();
        let (hidden, vertices) = render(&panel, true);
        assert!(hidden.layers.is_empty() && vertices.is_empty());
        panel
            .advance_admission_to(0., EndingUiInput::default(), true)
            .unwrap();
        panel.advance_rows_to(0., true).unwrap();
        panel.advance_rows_to(0.3, true).unwrap();
        let (moving, _) = render(&panel, true);
        let target = moving.pick([10., 20.], UiInspectionSpace::Screen).unwrap();
        let mut highlight = UiInspectionHighlight::default();
        assert!(highlight.select(&moving, target));
        assert!(moving.node(target).unwrap().bounds.y < 0.);

        panel.advance_rows_to(0.75, true).unwrap();
        panel.advance_gauges(0.5, true).unwrap();
        let (settled, vertices) = render(&panel, true);
        assert_eq!(
            highlight.update(&settled).unwrap().bounds,
            UiRect::new(7., 11., 384., 384.)
        );
        let front = settled
            .pick([310., 20.], UiInspectionSpace::Screen)
            .unwrap();
        assert_eq!(settled.node(front).unwrap().name, "Experience card: role 5");
        assert_eq!(vertices, render(&panel, false).1);
        assert_eq!(vertices[4].0, [29.5, -11.5]);
        assert_eq!(vertices[4].2, [0x39, 0x9a, 0xad, 0xff]);
        assert_eq!(vertices[12].0, [133.75, 83.]);
        assert_eq!(vertices[14].0, [160.75, 93.5]);
        assert_eq!(vertices[14].1, [0.13671875, 1.]);
        assert_eq!(panel.rows()[0].experience, Some(46));
        assert_eq!(panel.rows()[0].gauges[0].displayed_value(), 22);
    }

    #[test]
    fn exp_gauges_reject_stale_updates_and_do_not_jump_to_snapshot_values() {
        let mut snapshot = character(3);
        snapshot.current.hp = 50;
        let mut panel =
            ExpPanel::new([Some(snapshot), None, None, None, None], &labels(), 0.).unwrap();
        panel.advance_gauges(1., true).unwrap();
        assert_eq!(panel.rows()[0].gauges[0].displayed_value(), 0);
        panel
            .advance_admission_to(0., EndingUiInput::default(), true)
            .unwrap();
        for (delta, valid) in [(0.5, false), (-1., true), (f32::NAN, true)] {
            assert!(panel.advance_gauges(delta, valid).is_err());
        }
        panel.advance_gauges(0.5, true).unwrap();
        assert_eq!(panel.rows()[0].gauges[0].displayed_value(), 22);
        assert_eq!(panel.rows()[0].gauges[0].fill_rect(0), [84, 48, 102, 55]);
        panel.advance_gauges(2., true).unwrap();
        assert_eq!(panel.rows()[0].gauges[0].displayed_value(), 50);
        assert_eq!(panel.rows()[0].experience, None);
    }

    #[test]
    #[ignore = "requires PAL3_EXP_GRAPHICS_ORACLE"]
    fn exp_graphics_match_original_gauge_update_crop_and_centered_glyphs() {
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_EXP_GRAPHICS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in oracle["cases"].as_array().unwrap() {
            let mut gauges: [ExpGauge; 3] = std::array::from_fn(|index| {
                ExpGauge::new(
                    case["current"][index].as_i64().unwrap() as i32,
                    case["maximum"][index].as_i64().unwrap() as i32,
                )
            });
            assert_eq!(case["rate"].as_f64().unwrap(), 36.);
            for frame in case["frames"].as_array().unwrap() {
                for (index, gauge) in gauges.iter_mut().enumerate() {
                    gauge.advance(frame["delta"].as_f64().unwrap() as f32);
                    let native = &frame["gauges"][index];
                    assert_eq!(
                        gauge.length,
                        native["length"].as_f64().unwrap() as f32,
                        "{case}"
                    );
                    assert_eq!(
                        gauge.value,
                        native["value"].as_f64().unwrap() as f32,
                        "{case}"
                    );
                    assert_eq!(
                        serde_json::json!(gauge.fill_rect(index)),
                        native["images"][1]
                    );
                    for (rect, height, quad) in [
                        (GAUGE_RECTS[index], 16., &native["quads"][0]),
                        (gauge.fill_rect(index), 8., &native["quads"][1]),
                    ] {
                        assert_eq!(
                            serde_json::json!([
                                rect[0] as f32 + 0.5,
                                rect[3] as f32,
                                rect[2] as f32 + 0.5,
                                rect[1] as f32,
                                0.,
                                0.,
                                ((rect[2] - rect[0]) as f32 - 0.5) / 128.,
                                ((rect[3] - rect[1]) as f32 - 0.5) / height,
                            ]),
                            *quad
                        );
                    }
                }
            }
        }
        for case in oracle["glyphs"].as_array().unwrap() {
            let rect = std::array::from_fn(|i| case["rect"][i].as_i64().unwrap() as i32);
            let glyphs = centered_glyphs(case["text"].as_str().unwrap(), rect);
            let native = case["glyphs"].as_array().unwrap();
            assert_eq!(glyphs.len(), native.len(), "{case}");
            for (glyph, native) in glyphs.iter().zip(native) {
                assert_eq!(glyph.ch.to_string(), native["text"].as_str().unwrap());
                for i in 0..2 {
                    assert!(
                        (f64::from(glyph.position[i]) - native["position"][i].as_f64().unwrap())
                            .abs()
                            < 0.0001,
                        "{case}"
                    );
                }
            }
        }
    }

    #[test]
    fn exp_panel_separates_admission_from_late_ui_clocks_and_preserves_counter_writes() {
        let roster = [None, Some(character(3)), None, None, Some(character(1))];
        let mut panel = ExpPanel::new(roster, &labels(), 0.).unwrap();
        assert!(
            panel
                .advance_admission_to(0., EndingUiInput::default(), false)
                .is_err()
        );
        assert!(!panel.visible());
        let first = panel
            .advance_admission_to(
                0.,
                EndingUiInput {
                    pressed: true,
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        assert!(first.show_rewards && !first.finished);
        assert!(panel.advance_rows_to(0.75, false).is_err());
        assert!(panel.advance_rows_to(1., true).unwrap().events.is_empty());
        let step = panel.advance_rows_to(2., true).unwrap();
        assert!(!step.finished);
        assert_eq!(panel.rows()[0].role, 1);
        assert_eq!(panel.rows()[1].role, 4);
        assert_eq!(panel.rows()[0].experience, Some(2));
        assert_eq!(panel.rows()[1].experience, Some(0));
        let input = EndingUiInput {
            rewards_finished: true,
            ..Default::default()
        };
        assert!(
            !panel
                .advance_admission_to(2., input, true)
                .unwrap()
                .finished
        );
        assert!(
            panel
                .advance_admission_to(2.25, input, true)
                .unwrap()
                .finished
        );
        assert!(panel.visible());
        let step = panel.advance_rows_to(3., true).unwrap();
        assert!(step.finished);
        assert_eq!(
            step.events,
            [
                ExpEvent::Experience { row: 0, value: 3 },
                ExpEvent::Experience { row: 0, value: 3 },
                ExpEvent::Experience { row: 1, value: 1 },
                ExpEvent::Experience { row: 1, value: 1 },
            ]
        );
        assert!(panel.advance_rows_to(3., true).unwrap().events.is_empty());
        assert!(panel.advance_rows_to(2., true).is_err());
        assert!(panel.advance_rows_to(f32::NAN, true).is_err());
        assert!(ExpPanel::new([Some(character(1)); 5], &labels(), 0.).is_err());
        assert!(ExpPanel::new(roster, &labels(), f32::INFINITY).is_err());
    }

    #[test]
    #[ignore = "requires PAL3_EXP_PANEL_ORACLE and PAL3_ASSET_PATH"]
    fn exp_panel_matches_original_admission_rows_motion_counters_and_use_totals() {
        use common::store_ext::StoreExt2;
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_EXP_PANEL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let labels = GainLabels::parse(
            &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/lang.txt")
                .unwrap(),
        )
        .unwrap();
        fn rows(panel: &ExpPanel) -> serde_json::Value {
            serde_json::json!(panel.rows().iter().map(|row| {
                serde_json::json!({
                    "role": row.role, "title": row.title, "tint": row.portrait_tint,
                    "position": row.position, "experience": row.experience,
                    "uses": row.spell_use_text,
                    "current": ([row.character.current.hp, row.character.current.qi, row.character.current.mp].map(|n| n as f32)),
                    "maximum": ([row.character.maximum.hp, row.character.maximum.qi, row.character.maximum.mp].map(|n| n as f32)),
                })
            }).collect::<Vec<_>>())
        }
        let mut frames = 0;
        for case in oracle["cases"].as_array().unwrap() {
            let roster = std::array::from_fn(|role| {
                let actor = &case["actors"][role];
                (!actor.is_null()).then(|| ExpCharacter {
                    level: actor["level"].as_i64().unwrap() as i32,
                    earned_experience: actor["experience"].as_i64().unwrap() as i32,
                    current: Resources {
                        hp: actor["current"][0].as_i64().unwrap() as i32,
                        qi: actor["current"][1].as_i64().unwrap() as i32,
                        mp: actor["current"][2].as_i64().unwrap() as i32,
                    },
                    maximum: Resources {
                        hp: actor["maximum"][0].as_i64().unwrap() as i32,
                        qi: actor["maximum"][1].as_i64().unwrap() as i32,
                        mp: actor["maximum"][2].as_i64().unwrap() as i32,
                    },
                    spell_uses: std::array::from_fn(|i| actor["uses"][i].as_u64().unwrap() as u16),
                    conditions: std::array::from_fn(|i| actor["conditions"][i].as_bool().unwrap()),
                })
            });
            let start = case["start"].as_f64().unwrap() as f32;
            let mut panel = ExpPanel::new(roster, &labels, start).unwrap();
            assert!(
                panel
                    .advance_admission_to(start, EndingUiInput::default(), true)
                    .unwrap()
                    .show_rewards
            );
            assert_eq!(rows(&panel), case["initial"]);
            for frame in case["frames"].as_array().unwrap() {
                let now = frame["now"].as_f64().unwrap() as f32;
                let step = panel
                    .advance_admission_to(
                        now,
                        EndingUiInput {
                            pressed: frame["pressed"].as_bool().unwrap(),
                            cancelled: frame["cancelled"].as_bool().unwrap(),
                            ..Default::default()
                        },
                        true,
                    )
                    .unwrap();
                assert_eq!(step.finished, frame["admission_done"].as_bool().unwrap());
                assert!(!frame["panel_predicate"].as_bool().unwrap());
                if frame["update"].as_bool().unwrap() {
                    let step = panel.advance_rows_to(now, true).unwrap();
                    let events: Vec<_> = step
                        .events
                        .into_iter()
                        .map(|event| match event {
                            ExpEvent::Experience { row, value } => {
                                serde_json::json!(["experience", row, value])
                            }
                            ExpEvent::Move { row, position } => {
                                serde_json::json!(["move", row, position])
                            }
                        })
                        .collect();
                    assert_eq!(serde_json::json!(events), frame["events"], "{case} {frame}");
                    assert_eq!(step.finished, frame["animations_done"].as_bool().unwrap());
                }
                assert_eq!(rows(&panel), frame["rows"], "{case} {frame}");
                frames += 1;
            }
        }
        assert!(frames > 0);
    }
}
