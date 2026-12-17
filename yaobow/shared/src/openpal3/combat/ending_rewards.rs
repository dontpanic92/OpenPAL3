use anyhow::{Context, Result, bail};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance_scripting::{
    comdef::services::ISprite,
    services::{sprite::SpriteUploader, texture_resolver::TextureResolver},
};

use crate::openpal3::{asset_manager::AssetManager, loaders::stats::StatsData};

use super::ending_ui::{EndingUiInput, EndingUiKind, EndingUiStep, EndingUiTask, bitmap_uv};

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
    text: Option<String>,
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
        Ok(Self { sprite, text: None })
    }

    pub fn apply(&mut self, notice: &RewardNotice, step: &EndingUiStep) {
        match step.reward_notice {
            Some(true) => self.text = Some(notice.text.clone()),
            Some(false) if self.text.as_deref() == Some(notice.text()) => self.text = None,
            _ => {}
        }
    }

    pub fn draw(
        &self,
        ui: &imgui::Ui,
        textures: &mut dyn TextureResolver,
        origin: [f32; 2],
        scale: f32,
    ) -> Result<()> {
        if !scale.is_finite() || scale <= 0. || origin.iter().any(|v| !v.is_finite()) {
            bail!("Invalid reward notice canvas");
        }
        let Some(text) = &self.text else {
            return Ok(());
        };
        let texture = textures
            .resolve(i64::from(self.sprite.com_id()))
            .context("Reward notice texture is unavailable")?;
        let uv = bitmap_uv([self.sprite.width(), self.sprite.height()], [358., 90.]);
        ui.get_background_draw_list()
            .add_image(
                texture,
                [origin[0] + 221. * scale, origin[1] + 255. * scale],
                [origin[0] + 579. * scale, origin[1] + 345. * scale],
            )
            .uv_min([uv[0], uv[1]])
            .uv_max([uv[2], uv[3]])
            .build();
        draw_notice_text(ui, text, [221, 255, 579, 345], origin, scale);
        Ok(())
    }
}

pub(super) fn draw_notice_text(
    ui: &imgui::Ui,
    text: &str,
    rect: [i32; 4],
    origin: [f32; 2],
    scale: f32,
) {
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
