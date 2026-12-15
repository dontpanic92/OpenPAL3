use anyhow::{Context, Result, bail};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use radiance_scripting::{
    comdef::services::ISprite,
    services::{sprite::SpriteUploader, texture_resolver::TextureResolver},
};

use crate::openpal3::{
    asset_manager::AssetManager, loaders::stats::StatsData, states::global_state::GlobalState,
};

use super::{
    audio_playback::AudioCue,
    ending_rewards::{draw_notice_text, notice_label},
    ending_ui::{EndingUiInput, EndingUiKind, EndingUiTask, bitmap_uv},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gain {
    Level { role: i32, level: i32 },
    LearnedSpell { role: i32, spell: u32 },
    SpellLevel { role: i32, spell: u32, level: u8 },
}

pub struct GainLabels {
    names: [String; 5],
    level: String,
    level_up: String,
    mastered: String,
}

impl GainLabels {
    pub(super) fn level_title(&self, role: usize, level: i32) -> String {
        format!("{} {level} {}", self.names[role], self.level)
    }

    pub fn load(assets: &AssetManager) -> Result<Self> {
        if !matches!(
            assets.game(),
            crate::GameType::PAL3 | crate::GameType::PAL3A
        ) {
            bail!("Gain labels are only verified for PAL3 and PAL3A");
        }
        Self::parse(
            &assets
                .vfs()
                .read_to_end_from_gbk("/basedata/basedata/datascript/lang.txt")
                .map_err(|error| anyhow::anyhow!("Cannot read gain labels: {error}"))?,
        )
    }

    pub(super) fn parse(text: &str) -> Result<Self> {
        Ok(Self {
            names: [
                notice_label(text, "Jingtian")?,
                notice_label(text, "Xuejian")?,
                notice_label(text, "Longkui")?,
                notice_label(text, "Zixuan")?,
                notice_label(text, "Changqing")?,
            ],
            level: notice_label(text, "Level")?,
            level_up: notice_label(text, "Levelup")?,
            mastered: notice_label(text, "Mastered")?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GainPanel {
    Plain,
    Wind,
    Thunder,
    Water,
    Fire,
    Earth,
    Mixed,
}

impl GainPanel {
    const ALL: [Self; 7] = [
        Self::Plain,
        Self::Wind,
        Self::Thunder,
        Self::Water,
        Self::Fire,
        Self::Earth,
        Self::Mixed,
    ];

    fn filename(self) -> &'static str {
        match self {
            Self::Plain => "levelup.tga",
            Self::Wind => "windlvup.tga",
            Self::Thunder => "thunderlvup.tga",
            Self::Water => "waterlvup.tga",
            Self::Fire => "firelvup.tga",
            Self::Earth => "earthlvup.tga",
            Self::Mixed => "doublelvup.tga",
        }
    }

    fn rect(self) -> [i32; 4] {
        if self == Self::Plain {
            [284, 268, 516, 332]
        } else {
            [249, 263, 551, 337]
        }
    }
}

pub enum GainEvent {
    Visible(bool),
    Sound(AudioCue),
}

#[derive(Default)]
pub struct GainStep {
    pub events: Vec<GainEvent>,
    pub finished: bool,
}

impl GainStep {
    pub fn play_audio(&self, state: &mut GlobalState) -> std::io::Result<()> {
        for event in &self.events {
            if let GainEvent::Sound(sound) = event {
                sound.play(state)?;
            }
        }
        Ok(())
    }
}

/// Read-only native 0x5025c0/502950/502cc0 presentation; progression is owned
/// by settlement, never by constructing, updating or drawing these notices.
pub struct GainNotice {
    text: String,
    panel: GainPanel,
    sound: &'static str,
    spell_level: bool,
    task: EndingUiTask,
}

impl GainNotice {
    pub(super) fn activate_at(&mut self, start: f32) -> Result<()> {
        self.task.activate_at(start)
    }

    pub fn new(gain: Gain, labels: &GainLabels, data: &StatsData, start: f32) -> Result<Self> {
        let role = match gain {
            Gain::Level { role, .. }
            | Gain::LearnedSpell { role, .. }
            | Gain::SpellLevel { role, .. } => role,
        };
        let role = usize::try_from(role)
            .ok()
            .filter(|&role| role < 5)
            .context("Invalid gain notice character")?;
        let name = &labels.names[role];
        let (text, panel) = match gain {
            Gain::Level { level, .. } if (1..=100).contains(&level) => (
                format!("{name}{} {level} {}", labels.level_up, labels.level),
                GainPanel::Plain,
            ),
            Gain::LearnedSpell { spell, .. } | Gain::SpellLevel { spell, .. } => {
                let definition = data.magic(spell).context("Unknown gain notice spell")?;
                if definition.name.is_empty()
                    || !matches!(definition.kind, 0..=3)
                    || !definition.usable_by[role]
                {
                    bail!("Unsupported gain notice spell");
                }
                let panel = if definition.kind == 0 {
                    GainPanel::Plain
                } else {
                    match definition.elements.iter().filter(|&&flag| flag).count() {
                        0 => bail!("Spell is not in an elemental catalog"),
                        1 => [
                            GainPanel::Water,
                            GainPanel::Fire,
                            GainPanel::Wind,
                            GainPanel::Thunder,
                            GainPanel::Earth,
                        ][definition.elements.iter().position(|&flag| flag).unwrap()],
                        _ => GainPanel::Mixed,
                    }
                };
                let text = match gain {
                    Gain::LearnedSpell { .. } => {
                        format!("{name}{} {}", labels.mastered, definition.name)
                    }
                    Gain::SpellLevel { level, .. }
                        if panel != GainPanel::Plain && (2..=4).contains(&level) =>
                    {
                        format!(
                            "{name} {} {} {level} {}",
                            definition.name, labels.level_up, labels.level,
                        )
                    }
                    _ => bail!("Invalid spell notice level"),
                };
                (text, panel)
            }
            _ => bail!("Invalid gain notice level"),
        };
        Ok(Self {
            text,
            panel,
            sound: if matches!(gain, Gain::Level { .. }) {
                "wa014"
            } else {
                "wa015"
            },
            spell_level: matches!(gain, Gain::SpellLevel { .. }),
            task: EndingUiTask::new(EndingUiKind::RewardNotice, start, 5., [0; 3])?,
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn panel(&self) -> GainPanel {
        self.panel
    }

    pub fn advance_to(
        &mut self,
        now: f32,
        input: EndingUiInput,
        group_valid: bool,
    ) -> Result<GainStep> {
        let mut step = self.task.advance_to(now, input, group_valid)?;
        let mut events = Vec::new();
        if step.reward_notice == Some(true) {
            events.push(GainEvent::Visible(true));
            events.push(GainEvent::Sound(AudioCue {
                name: self.sound.into(),
            }));
            // Unlike the other two callbacks, 0x502cc0 falls through to its
            // dismissal checks immediately after first showing/playing audio.
            if self.spell_level {
                step = self.task.advance_to(now, input, group_valid)?;
            }
        }
        if step.reward_notice == Some(false) {
            events.push(GainEvent::Visible(false));
        }
        Ok(GainStep {
            events,
            finished: step.finished,
        })
    }
}

#[derive(Clone)]
pub struct GainNoticeOverlay {
    sprites: [ComRc<ISprite>; 7],
    notice: Option<(GainPanel, String)>,
}

impl GainNoticeOverlay {
    pub fn load(assets: &AssetManager, uploader: &SpriteUploader) -> Result<Self> {
        if !matches!(
            assets.game(),
            crate::GameType::PAL3 | crate::GameType::PAL3A
        ) {
            bail!("Gain notices are only verified for PAL3 and PAL3A");
        }
        let mut sprites = Vec::new();
        for panel in GainPanel::ALL {
            let bytes = assets.vfs().read_to_end(format!(
                "/basedata/basedata/ui/combat/result/panel/{}",
                panel.filename()
            ))?;
            let rgba =
                image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)?.to_rgba8();
            sprites.push(
                uploader
                    .upload(rgba.to_vec(), rgba.width(), rgba.height())
                    .context("Cannot upload gain notice")?,
            );
        }
        Ok(Self {
            sprites: sprites.try_into().ok().unwrap(),
            notice: None,
        })
    }

    pub fn apply(&mut self, notice: &GainNotice, step: &GainStep) {
        for event in &step.events {
            match event {
                GainEvent::Visible(true) => {
                    self.notice = Some((notice.panel, notice.text.clone()));
                }
                GainEvent::Visible(false)
                    if self.notice.as_ref().is_some_and(|(panel, text)| {
                        *panel == notice.panel && text == notice.text()
                    }) =>
                {
                    self.notice = None;
                }
                _ => {}
            }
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
            bail!("Invalid gain notice canvas");
        }
        let Some((panel, text)) = &self.notice else {
            return Ok(());
        };
        let sprite = &self.sprites[*panel as usize];
        let texture = textures
            .resolve(i64::from(sprite.com_id()))
            .context("Gain notice texture is unavailable")?;
        let rect = panel.rect();
        let uv = bitmap_uv(
            [sprite.width(), sprite.height()],
            [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
        );
        ui.get_background_draw_list()
            .add_image(
                texture,
                [
                    origin[0] + rect[0] as f32 * scale,
                    origin[1] + rect[1] as f32 * scale,
                ],
                [
                    origin[0] + rect[2] as f32 * scale,
                    origin[1] + rect[3] as f32 * scale,
                ],
            )
            .uv_min([uv[0], uv[1]])
            .uv_max([uv[2], uv[3]])
            .build();
        draw_notice_text(ui, text, rect, origin, scale);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::loaders::stats::test_data_with_magic;
    use fileformats::pal3::gdb::MagicDefinition;

    fn labels() -> GainLabels {
        GainLabels::parse(
            "Jingtian $A&\nXuejian $B&\nLongkui $C&\nZixuan $D&\nChangqing $E&\
             \nLevel $Lv&\nLevelup $Up&\nMastered $Learned&",
        )
        .unwrap()
    }

    #[test]
    fn gain_notices_preserve_first_frame_dismissal_and_once_only_audio() {
        let data = test_data_with_magic(&[MagicDefinition {
            id: 301,
            kind: 1,
            name: "Wind".into(),
            elements: [false, false, true, false, false],
            usable_by: [true; 5],
            ..Default::default()
        }]);
        for gain in [
            Gain::Level { role: 0, level: 2 },
            Gain::LearnedSpell {
                role: 0,
                spell: 301,
            },
            Gain::SpellLevel {
                role: 0,
                spell: 301,
                level: 2,
            },
        ] {
            let mut notice = GainNotice::new(gain, &labels(), &data, 17.).unwrap();
            assert!(
                notice
                    .advance_to(17., EndingUiInput::default(), false)
                    .is_err()
            );
            let input = EndingUiInput {
                cancelled: true,
                ..Default::default()
            };
            let first = notice.advance_to(17., input, true).unwrap();
            assert!(matches!(first.events[0], GainEvent::Visible(true)));
            assert!(matches!(first.events[1], GainEvent::Sound(_)));
            let is_rank = matches!(gain, Gain::SpellLevel { .. });
            assert_eq!(first.finished, is_rank);
            assert_eq!(first.events.len(), if is_rank { 3 } else { 2 });
            let second = notice.advance_to(17., input, true).unwrap();
            assert!(second.finished);
            assert!(
                !second
                    .events
                    .iter()
                    .any(|event| matches!(event, GainEvent::Sound(_)))
            );
            assert!(notice.advance_to(16., input, true).is_err());
            assert!(
                notice
                    .advance_to(18., input, true)
                    .unwrap()
                    .events
                    .is_empty()
            );
        }
        for gain in [
            Gain::Level { role: -1, level: 2 },
            Gain::Level { role: 5, level: 2 },
            Gain::Level { role: 0, level: 0 },
            Gain::LearnedSpell {
                role: 0,
                spell: 999,
            },
            Gain::SpellLevel {
                role: 0,
                spell: 301,
                level: 1,
            },
            Gain::SpellLevel {
                role: 0,
                spell: 301,
                level: 5,
            },
        ] {
            assert!(GainNotice::new(gain, &labels(), &data, 17.).is_err());
        }
    }

    #[test]
    #[ignore = "requires PAL3_GAIN_NOTICE_ORACLE and PAL3_ASSET_PATH"]
    fn gain_notices_match_original_catalog_routing_audio_timing_and_glyphs() {
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_GAIN_NOTICE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let labels = GainLabels::parse(
            &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/lang.txt")
                .unwrap(),
        )
        .unwrap();
        let data = StatsData::load(
            &vfs.read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
                .unwrap(),
            &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
                .unwrap(),
        )
        .unwrap();
        let mut frames = 0;
        for case in oracle["cases"].as_array().unwrap() {
            let role = case["role"].as_i64().unwrap() as i32;
            let spell = case["spell"].as_u64().unwrap() as u32;
            let level = case["level"].as_i64().unwrap() as i32;
            let gain = match case["kind"].as_str().unwrap() {
                "level" => Gain::Level { role, level },
                "learned" => Gain::LearnedSpell { role, spell },
                "rank" => Gain::SpellLevel {
                    role,
                    spell,
                    level: level as u8,
                },
                _ => unreachable!(),
            };
            let mut notice =
                GainNotice::new(gain, &labels, &data, case["start"].as_f64().unwrap() as f32)
                    .unwrap();
            let layout = oracle["layouts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|layout| {
                    layout["path"]
                        .as_str()
                        .unwrap()
                        .ends_with(notice.panel.filename())
                })
                .unwrap();
            let id = layout["id"].as_i64().unwrap();
            assert_eq!(serde_json::json!(notice.panel.rect()), layout["rect"]);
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
                for event in step.events {
                    match event {
                        GainEvent::Visible(visible) => {
                            if visible {
                                events.push(serde_json::json!(["text", id, notice.text()]));
                            }
                            events.push(serde_json::json!(["visible", id, visible]));
                        }
                        GainEvent::Sound(sound) => {
                            events.push(serde_json::json!(["sound", sound.name]))
                        }
                    }
                }
                assert_eq!(serde_json::json!(events), frame["events"], "{case}");
                assert_eq!(step.finished, frame["done"].as_bool().unwrap());
                frames += 1;
            }
        }
        for case in oracle["glyphs"].as_array().unwrap() {
            let rect = serde_json::from_value(case["rect"].clone()).unwrap();
            let glyphs =
                super::super::ending_rewards::notice_glyphs(case["text"].as_str().unwrap(), rect);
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
