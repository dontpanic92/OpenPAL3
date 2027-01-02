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

use crate::openpal3::{asset_manager::AssetManager, loaders::stats::StatsData};

use super::ending_ui::{
    ENDING_BACKGROUND_LAYER, ENDING_BACKGROUND_NAME, EndingUiInput, EndingUiKind, EndingUiStep,
    EndingUiTask, bitmap_uv,
};

#[derive(Debug, Clone, Copy)]
pub enum Reward {
    Money(i32),
    Item { id: u32, count: i32 },
}

pub struct RewardLabels {
    get_item: String,
    money: String,
}

impl RewardLabels {
    pub fn load(assets: &AssetManager) -> Result<Self> {
        if !matches!(
            assets.game(),
            crate::GameType::PAL3 | crate::GameType::PAL3A
        ) {
            bail!("Reward labels are only verified for PAL3 and PAL3A");
        }
        Self::parse(
            &assets
                .vfs()
                .read_to_end_from_gbk("/basedata/basedata/datascript/lang.txt")
                .map_err(|error| anyhow::anyhow!("Cannot read reward labels: {error}"))?,
        )
    }

    pub(super) fn parse(text: &str) -> Result<Self> {
        Ok(Self {
            // Lowercase getitem is a different exploration message.
            get_item: notice_label(text, "GetItem")?,
            money: notice_label(text, "Money")?,
        })
    }
}

pub(super) fn notice_label(text: &str, wanted: &str) -> Result<String> {
    for line in text.lines() {
        let Some((key, rest)) = line.split_once('$') else {
            continue;
        };
        if key.trim() == wanted {
            let (value, _) = rest.split_once('&').context("Invalid reward label")?;
            if value.is_empty() {
                bail!("Empty reward label");
            }
            return Ok(value.into());
        }
    }
    bail!("Missing reward label {wanted}");
}

/// Read-only native 0x5027e0 notice. Rewards have already been staged by
/// settlement; neither construction, advancement nor painting grants them.
pub struct RewardNotice {
    text: String,
    task: EndingUiTask,
}

impl RewardNotice {
    pub(super) fn activate_at(&mut self, start: f32) -> Result<()> {
        self.task.activate_at(start)
    }

    pub fn new(
        reward: Reward,
        labels: &RewardLabels,
        data: &StatsData,
        start: f32,
    ) -> Result<Self> {
        let (text, duration) = match reward {
            Reward::Money(amount) if amount > 0 => {
                (format!("{} {amount} {}", labels.get_item, labels.money), 5.)
            }
            Reward::Item { id, count } if count > 0 => {
                let item = data.item(id).context("Unknown reward item")?;
                if item.name.is_empty() {
                    bail!("Missing reward item name");
                }
                (
                    if count == 1 {
                        format!("{} {}", labels.get_item, item.name)
                    } else {
                        format!("{} {} {count}", labels.get_item, item.name)
                    },
                    4.,
                )
            }
            _ => bail!("Invalid reward notice amount"),
        };
        Ok(Self {
            text,
            task: EndingUiTask::new(EndingUiKind::RewardNotice, start, duration, [0; 3])?,
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn advance_to(
        &mut self,
        now: f32,
        input: EndingUiInput,
        group_valid: bool,
    ) -> Result<EndingUiStep> {
        self.task.advance_to(now, input, group_valid)
    }
}

#[derive(Clone)]
pub struct RewardNoticeOverlay {
    sprite: ComRc<ISprite>,
    view: EndingNoticeView,
}

impl RewardNoticeOverlay {
    pub fn load(assets: &AssetManager, uploader: &SpriteUploader) -> Result<Self> {
        if !matches!(
            assets.game(),
            crate::GameType::PAL3 | crate::GameType::PAL3A
        ) {
            bail!("Reward notices are only verified for PAL3 and PAL3A");
        }
        let bytes = assets
            .vfs()
            .read_to_end("/basedata/basedata/ui/combat/result/panel/getitem.tga")?;
        let rgba = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)?.to_rgba8();
        let sprite = uploader
            .upload(rgba.to_vec(), rgba.width(), rgba.height())
            .context("Cannot upload reward notice")?;
        Ok(Self {
            sprite,
            view: EndingNoticeView::new("Reward notice", UiTreeId(7)),
        })
    }

    pub fn apply(&mut self, notice: &RewardNotice, step: &EndingUiStep) {
        match step.reward_notice {
            Some(true) => self.view.show(notice.text(), [221, 255, 579, 345]),
            Some(false) => self.view.dismiss(notice.text()),
            None => {}
        }
    }

    pub fn draw(
        &self,
        ui: &imgui::Ui,
        textures: &mut dyn TextureResolver,
        origin: [f32; 2],
        scale: f32,
        inspection: Option<&mut UiInspectionCollector>,
    ) -> Result<()> {
        self.view
            .draw(ui, textures, &self.sprite, origin, scale, inspection)
    }
}

#[derive(Clone)]
pub(super) struct EndingNoticeView {
    name: &'static str,
    id: UiTreeId,
    tree: UiTree,
    surface: ComRc<IUiHost>,
    text: Option<String>,
    rect: [i32; 4],
    binding: u64,
}

impl EndingNoticeView {
    pub(super) fn new(name: &'static str, id: UiTreeId) -> Self {
        let mut node = UiNode::new(0, name, UiRect::default(), ControlKind::Static);
        node.custom_paint = true;
        Self {
            name,
            id,
            tree: UiTree::from_roots(vec![node]),
            surface: ImguiUiHost::create(),
            text: None,
            rect: [0; 4],
            binding: 0,
        }
    }

    pub(super) fn show(&mut self, text: &str, rect: [i32; 4]) {
        self.text = Some(text.to_owned());
        self.rect = rect;
        self.binding += 1;
        let node = self.tree.root_mut();
        node.set_binding_key(Some(self.binding));
        node.name = format!("{}: {text}", self.name);
        let [left, top, right, bottom] = rect;
        node.rect = UiRect::new(
            left as f32,
            top as f32,
            (right - left) as f32,
            (bottom - top) as f32,
        );
    }

    pub(super) fn dismiss(&mut self, text: &str) {
        if self.text.as_deref() == Some(text) {
            self.text = None;
        }
    }

    pub(super) fn draw(
        &self,
        ui: &imgui::Ui,
        textures: &mut dyn TextureResolver,
        sprite: &ISprite,
        origin: [f32; 2],
        scale: f32,
        inspection: Option<&mut UiInspectionCollector>,
    ) -> Result<()> {
        if !scale.is_finite() || scale <= 0. || origin.iter().any(|v| !v.is_finite()) {
            bail!("Invalid {} canvas", self.name);
        }
        let Some(text) = &self.text else {
            return Ok(());
        };
        let texture = textures
            .resolve(i64::from(sprite.com_id()))
            .with_context(|| format!("{} texture is unavailable", self.name))?;
        let frame = self.tree.artwork_frame(origin, scale, None, None);
        let painter = |_: &dyn UiSurface, ctx: UiPaintContext| {
            let uv = bitmap_uv([sprite.width(), sprite.height()], ctx.logical_size);
            ui.get_background_draw_list()
                .add_image(
                    texture,
                    [ctx.bounds.x, ctx.bounds.y],
                    [
                        origin[0] + self.rect[2] as f32 * scale,
                        origin[1] + self.rect[3] as f32 * scale,
                    ],
                )
                .uv_min([uv[0], uv[1]])
                .uv_max([uv[2], uv[3]])
                .build();
            draw_notice_text(ui, text, self.rect, origin, scale);
        };
        if let Some(inspection) = inspection {
            let layer =
                inspection.ensure_layer(ENDING_BACKGROUND_LAYER, ENDING_BACKGROUND_NAME, false);
            inspection.layer_mut(layer).present_tree(
                self.id,
                &self.surface,
                &self.tree,
                &frame,
                Some(&painter),
            );
        } else {
            self.tree.paint_frame_with(&self.surface, &frame, &painter);
        }
        Ok(())
    }
}

fn draw_notice_text(ui: &imgui::Ui, text: &str, rect: [i32; 4], origin: [f32; 2], scale: f32) {
    let _font = radiance::imgui::game_font(radiance::imgui::GameFontSize::LARGE)
        .map(|font| ui.push_font(font));
    for glyph in notice_glyphs(text, rect) {
        let mut buffer = [0; 4];
        let text = glyph.ch.encode_utf8(&mut buffer);
        unsafe {
            imgui::sys::ImDrawList_AddText_FontPtr(
                imgui::sys::igGetBackgroundDrawList_Nil(),
                imgui::sys::igGetFont(),
                20. * scale,
                imgui::sys::ImVec2 {
                    x: origin[0] + glyph.position[0] * scale,
                    y: origin[1] + (glyph.position[1] - 20.) * scale,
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

pub(super) struct Glyph {
    pub ch: char,
    pub position: [f32; 2],
}

/// Native `UIStatic::Render` (`PAL3 0x442a9f`) -> `UIDrawText` (`0x541160`) ->
/// `0x541210`: reward and gain notice panels call `SetFont(1)` (font slot 2 =
/// 20px) and `SetText(text, 1)` (align 1 = horizontally and vertically centered
/// inside the 8px-padded rect). Coordinates are the native glyph baseline.
pub(super) fn notice_glyphs(text: &str, rect: [i32; 4]) -> Vec<Glyph> {
    const FONT_SIZE: i32 = 20;
    const HALF_SIZE: i32 = FONT_SIZE / 2;
    const PADDING: i32 = 8;

    let left = rect[0] + PADDING;
    let top = rect[1] + PADDING;
    let right = rect[2] - PADDING;
    let bottom = rect[3] - PADDING;

    let gbk_bytes = text
        .chars()
        .map(|ch| if ch.is_ascii() { 1 } else { 2 })
        .sum::<i32>();
    let text_width = (gbk_bytes * FONT_SIZE) / 2;
    let offset_x = ((right - text_width) - left) / 2;
    let offset_y = ((bottom - top) - FONT_SIZE) / 2;

    let mut glyphs = Vec::new();
    let mut chars = text.chars();
    let mut col_bytes = 0;
    let mut line_y = FONT_SIZE;
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => {
                    col_bytes = 0;
                    line_y += FONT_SIZE;
                }
                Some('t') => col_bytes = (col_bytes + 8) / 8 * 8,
                _ => {}
            }
            continue;
        }
        let char_bytes = if ch.is_ascii() { 1 } else { 2 };
        let advance = char_bytes * HALF_SIZE;
        let mut glyph_x = left + offset_x + (col_bytes * FONT_SIZE) / 2;
        if glyph_x + advance > right {
            col_bytes = 0;
            line_y += FONT_SIZE;
            // Native 0x5413b4 drops offset_x when wrapping to the next line.
            glyph_x = left;
        }
        let glyph_y = top + line_y + offset_y;
        if glyph_y > bottom {
            break;
        }
        glyphs.push(Glyph {
            ch,
            position: [glyph_x as f32, glyph_y as f32],
        });
        col_bytes += char_bytes;
    }
    glyphs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::loaders::stats::test_data_with_items;
    use fileformats::pal3::gdb::ItemDefinition;

    #[test]
    fn retained_ending_notices_keep_native_crops_order_and_message_identity() {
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
        let sprite = uploader.upload(vec![255; 512 * 128 * 4], 512, 128).unwrap();
        let mut gain = EndingNoticeView::new("Gain notice", UiTreeId(6));
        gain.show("Rank 2", [249, 263, 551, 337]);
        let mut reward = RewardNoticeOverlay {
            sprite: sprite.clone(),
            view: EndingNoticeView::new("Reward notice", UiTreeId(7)),
        };
        let labels = RewardLabels::parse("GetItem $Received&\nMoney $coins&").unwrap();
        let mut notice =
            RewardNotice::new(Reward::Money(10), &labels, &test_data_with_items(&[]), 0.).unwrap();
        let show = notice
            .advance_to(0., EndingUiInput::default(), true)
            .unwrap();
        reward.apply(&notice, &show);
        let mut ctx = crate::test_imgui::context();
        ctx.set_ini_filename(None);
        ctx.io_mut().display_size = [1200., 900.];
        ctx.fonts().build_rgba32_texture();
        let mut render = |reward: &RewardNoticeOverlay, inspect: bool| {
            let ui = ctx.frame();
            let mut capture = UiInspectionCollector::new(
                UiScreenId(12),
                1,
                UiRect::new(0., 0., 1200., 900.),
                [1.; 2],
            );
            gain.draw(
                ui,
                &mut Textures,
                &sprite,
                [7., 11.],
                1.5,
                inspect.then_some(&mut capture),
            )
            .unwrap();
            reward
                .draw(
                    ui,
                    &mut Textures,
                    [7., 11.],
                    1.5,
                    inspect.then_some(&mut capture),
                )
                .unwrap();
            let draw = ctx.render();
            let mut quads = Vec::new();
            for list in draw.draw_lists() {
                for cmd in list.commands() {
                    if let imgui::DrawCmd::Elements { cmd_params, .. } = cmd
                        && cmd_params.texture_id.id() == sprite.com_id() as usize
                    {
                        let first = cmd_params.vtx_offset
                            + usize::from(list.idx_buffer()[cmd_params.idx_offset]);
                        quads.push(std::array::from_fn::<_, 4, _>(|index| {
                            let v = &list.vtx_buffer()[first + index];
                            (v.pos, v.uv)
                        }));
                    }
                }
            }
            (capture.finish(), quads)
        };
        let (initial, quads) = render(&reward, true);
        assert_eq!(quads, render(&reward, false).1);
        assert_eq!(quads.len(), 2);
        assert_eq!(quads[0][0].0, [380.5, 405.5]);
        assert_eq!(quads[1][0], ([338.5, 393.5], [0., 0.30078125]));
        assert_eq!(quads[1][2], ([875.5, 528.5], [0.6982421875, 1.]));
        let target = initial
            .pick([600., 450.], UiInspectionSpace::Screen)
            .unwrap();
        assert_eq!(
            initial.node(target).unwrap().name,
            "Reward notice: Received 10 coins"
        );
        let mut highlight = UiInspectionHighlight::default();
        assert!(highlight.select(&initial, target));

        let hide = notice
            .advance_to(6., EndingUiInput::default(), true)
            .unwrap();
        reward.apply(&notice, &hide);
        let (dismissed, quads) = render(&reward, true);
        assert_eq!(quads.len(), 1);
        let front = dismissed
            .pick([600., 450.], UiInspectionSpace::Screen)
            .unwrap();
        assert_eq!(dismissed.node(front).unwrap().name, "Gain notice: Rank 2");
        reward.apply(&notice, &show);
        assert!(highlight.update(&render(&reward, true).0).is_none());
    }

    #[test]
    fn reward_notices_preflight_names_and_reject_stale_groups_without_visibility_changes() {
        let labels = RewardLabels::parse("getitem $wrong%s&\nGetItem $Get&\nMoney $Gold&").unwrap();
        let data = test_data_with_items(&[ItemDefinition {
            id: 42,
            name: "Herb".into(),
            ..Default::default()
        }]);
        let mut notice =
            RewardNotice::new(Reward::Item { id: 42, count: 1 }, &labels, &data, 0.).unwrap();
        assert_eq!(notice.text(), "Get Herb");
        assert!(
            notice
                .advance_to(0., EndingUiInput::default(), false)
                .is_err()
        );
        assert_eq!(
            notice
                .advance_to(0., EndingUiInput::default(), true)
                .unwrap()
                .reward_notice,
            Some(true)
        );
        for reward in [
            Reward::Money(0),
            Reward::Money(-1),
            Reward::Item { id: 1, count: 1 },
            Reward::Item { id: 42, count: 0 },
        ] {
            assert!(RewardNotice::new(reward, &labels, &data, 0.).is_err());
        }
        assert!(RewardLabels::parse("getitem $wrong&\nMoney $Gold&").is_err());
    }

    #[test]
    fn notice_glyphs_use_native_20px_centered_layout() {
        let glyphs = notice_glyphs("得到 3 文钱", [221, 255, 579, 345]);
        let positions: Vec<(char, [f32; 2])> =
            glyphs.into_iter().map(|g| (g.ch, g.position)).collect();
        // Padded rect [229, 263, 571, 337], 11 GBK bytes => width 110px,
        // offset_x = ((571 - 110) - 229) / 2 = 116 => start x = 345,
        // offset_y = ((337 - 263) - 20) / 2 = 27 => baseline y = 263 + 20 + 27 = 310.
        assert_eq!(
            positions,
            vec![
                ('得', [345., 310.]),
                ('到', [365., 310.]),
                (' ', [385., 310.]),
                ('3', [395., 310.]),
                (' ', [405., 310.]),
                ('文', [415., 310.]),
                ('钱', [435., 310.]),
            ]
        );
    }

    #[test]
    #[ignore = "requires PAL3_REWARD_NOTICE_ORACLE and PAL3_ASSET_PATH"]
    fn reward_notices_match_original_formatter_timing_and_glyph_layout() {
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_REWARD_NOTICE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let labels = RewardLabels::parse(
            &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/lang.txt")
                .unwrap(),
        )
        .unwrap();
        let mut frames = 0;
        for case in oracle["cases"].as_array().unwrap() {
            let data = test_data_with_items(&[ItemDefinition {
                id: 1234,
                name: case["name"].as_str().unwrap().into(),
                ..Default::default()
            }]);
            let count = case["amount"].as_i64().unwrap() as i32;
            let reward = if case["kind"] == "money" {
                Reward::Money(count)
            } else {
                Reward::Item { id: 1234, count }
            };
            let mut notice = RewardNotice::new(
                reward,
                &labels,
                &data,
                case["start"].as_f64().unwrap() as f32,
            )
            .unwrap();
            for frame in case["frames"].as_array().unwrap() {
                let step = notice
                    .advance_to(
                        frame["now"].as_f64().unwrap() as f32,
                        EndingUiInput {
                            pressed: frame["pressed"].as_bool().unwrap(),
                            cancelled: frame["cancelled"].as_bool().unwrap(),
                            ..Default::default()
                        },
                        true,
                    )
                    .unwrap();
                let mut events = Vec::new();
                if let Some(visible) = step.reward_notice {
                    if visible {
                        events.push(serde_json::json!(["text", notice.text()]));
                    }
                    events.push(serde_json::json!(["visible", visible]));
                }
                assert_eq!(serde_json::json!(events), frame["events"], "{case}");
                assert_eq!(step.finished, frame["done"].as_bool().unwrap());
                assert!(step.sound.is_none());
                frames += 1;
            }
        }
        for case in oracle["glyphs"].as_array().unwrap() {
            let glyphs = notice_glyphs(case["text"].as_str().unwrap(), [221, 255, 579, 345]);
            let native = case["glyphs"].as_array().unwrap();
            assert_eq!(glyphs.len(), native.len());
            for (glyph, native) in glyphs.iter().zip(native) {
                assert_eq!(glyph.ch.to_string(), native["text"].as_str().unwrap());
                for axis in 0..2 {
                    assert!(
                        (glyph.position[axis] - native["position"][axis].as_f64().unwrap() as f32)
                            .abs()
                            < 0.0001
                    );
                }
            }
        }
        assert!(frames > 0);
    }
}
