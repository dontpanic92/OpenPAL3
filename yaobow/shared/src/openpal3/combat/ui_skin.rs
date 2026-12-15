use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc};

use anyhow::{Context, Result, bail};
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use mini_fs::StoreExt;
use radiance_scripting::{
    comdef::services::ISprite,
    services::{sprite::SpriteUploader, texture_resolver::TextureResolver},
};

use crate::{
    GameType,
    openpal3::{asset_manager::AssetManager, loaders::stats::StatsData},
};

use super::{
    battle::BattleState,
    ending_ui::bitmap_uv,
    party_hud::{self, PartyHud},
    timeline::ACTOR_SLOTS,
    timeline_hud::{self, TimelineMarker},
    trial_result::{ResultArtwork, TrialResultUi},
};

struct HudArtwork {
    panels: [ComRc<ISprite>; 2],
    names: [ComRc<ISprite>; 5],
    bars: [ComRc<ISprite>; 4],
    sword: Option<[ComRc<ISprite>; 2]>,
    number: ComRc<ISprite>,
    statuses: [ComRc<ISprite>; super::party_hud::STATUS_ART.len()],
}

/// Native `CBUI::Create` (0x517970..0x5179fe) `ui/combat/dialog.tga` (ID `0x400`, `CBUI +0x438`)
/// and `CBDisplayChain` speech bubble display procedure (0x4fe290..0x4fe52f).
pub(super) const DIALOG_BUBBLE_SIZE: [f32; 2] = [256., 128.];
pub(super) const DIALOG_BUBBLE_OFFSET: [f32; 2] = [-184., -112.];
pub(super) const DIALOG_BUBBLE_TEXT_INSET: [f32; 2] = [63., 5.];
pub(super) const DIALOG_BUBBLE_WRAP_WIDTH: f32 = 190.;
pub(super) const DIALOG_BUBBLE_COLOR_RGB: [u8; 3] = [0x32, 0xff, 0xff];
#[allow(dead_code)]
pub(super) const DIALOG_BUBBLE_DURATION: f32 = 2.0;

struct TimelineArtwork {
    background: ComRc<ISprite>,
    markers: HashMap<String, ComRc<ISprite>>,
}

struct SpellArtwork {
    panel: ComRc<ISprite>,
    skill_panel: ComRc<ISprite>,
    item_panel: ComRc<ISprite>,
    tabs: [[ComRc<ISprite>; 2]; 6],
    item_tabs: [[ComRc<ISprite>; 2]; 3],
    scroll: [ComRc<ISprite>; 10],
    selection: ComRc<ISprite>,
}

struct AiWindowArtwork {
    background: ComRc<ISprite>,
    names: [ComRc<ISprite>; 5],
    toggles: [[ComRc<ISprite>; 2]; 6],
    ok: [ComRc<ISprite>; 3],
}

struct LineupWindowArtwork {
    background: ComRc<ISprite>,
    roles: [[ComRc<ISprite>; 2]; 5],
}

struct ProtectWindowArtwork {
    background: ComRc<ISprite>,
    bar_back: ComRc<ISprite>,
    bar_fill: ComRc<ISprite>,
    bar_ball: ComRc<ISprite>,
    roles: Vec<(usize, [ComRc<ISprite>; 3])>,
    ok: [ComRc<ISprite>; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AiWindowAction {
    Toggle(usize),
    Confirm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProtectWindowAction {
    Toggle(usize),
    Confirm,
}

/// Native 0x517c43 (`CBAIWindow`) screen rect on the 800x600 canvas.
pub(super) const AI_WINDOW_PANEL: [f32; 4] = [14., 316., 172., 474.];
const AI_NAMEPLATE_RECT: [f32; 4] = [57., 31., 95., 47.];
/// Native 0x51b32b..0x51b450 toggle rects relative to `AI_WINDOW_PANEL`
/// (`0xd6` attack, `0xd7` item, `0xd8` skill, `0xd9` magic, `0xda` affirmative, `0xdb` ai).
pub(super) const AI_TOGGLE_RECTS: [[f32; 4]; 6] = [
    [7., 48., 80., 73.],
    [78., 48., 151., 73.],
    [7., 73., 80., 98.],
    [78., 73., 151., 98.],
    [7., 98., 80., 123.],
    [78., 98., 151., 123.],
];
/// Native 0x51b49d (`0xdc` ok) rect relative to `AI_WINDOW_PANEL`.
pub(super) const AI_OK_RECT: [f32; 4] = [35., 127., 127., 153.];

/// Native 0x517cb3 (`CBLineupWindow`) screen rect on the 800x600 canvas (`230x250`).
pub(super) const LINEUP_WINDOW_PANEL: [f32; 4] = [9., 232., 239., 482.];
/// Native 0x570250/0x57026c formation slot rects (`1..=6`, each `40x38`) relative to `LINEUP_WINDOW_PANEL`.
pub(super) const LINEUP_SLOT_RECTS: [[f32; 4]; 6] = [
    [104., 188., 144., 226.],
    [46., 148., 86., 186.],
    [136., 87., 176., 125.],
    [65., 87., 105., 125.],
    [156., 148., 196., 186.],
    [104., 131., 144., 169.],
];

/// Native 0x517d23 (`CBProtectWindow`) screen rect on the 800x600 canvas (`230x200`).
pub(super) const PROTECT_WINDOW_PANEL: [f32; 4] = [10., 271., 240., 471.];
/// Native 0x5702c8/0x5702dc favorability progress bar rects (`184x38`) relative to `PROTECT_WINDOW_PANEL`.
pub(super) const PROTECT_BAR_RECTS: [[f32; 4]; 3] = [
    [27., 57., 211., 95.],
    [27., 94., 211., 132.],
    [27., 132., 211., 170.],
];
/// Native 0x5702b0/0x5702c4 heroine push-button rects (`32x32`) relative to `PROTECT_WINDOW_PANEL`.
pub(super) const PROTECT_BUTTON_RECTS: [[f32; 4]; 3] = [
    [37., 57., 69., 89.],
    [37., 94., 69., 126.],
    [37., 132., 69., 164.],
];
/// Native 0x51c0c6 (`0x11a` ok) rect (`92x26`) relative to `PROTECT_WINDOW_PANEL`.
pub(super) const PROTECT_OK_RECT: [f32; 4] = [68., 170., 160., 196.];

pub(super) const COMMAND_PANEL: [f32; 4] = [10., 225., 266., 481.];
/// Native 0x5196ec..0x51970b (`0x10d`, `control/mj`) rect (`84x84`) relative to `COMMAND_PANEL`.
pub(super) const MAGIC_SWORD_RECT: [f32; 4] = [-13., 185., 71., 269.];
/// Native 0x4dc284 / `0x56fc58` float threshold: Magic Sword button shows only when `charge > 199.9f`.
pub(super) const MAGIC_SWORD_RELEASE_THRESHOLD: f32 = 199.9;
pub(super) const COMMANDS: [(&str, [f32; 4]); 9] = [
    ("attack", [53., 156., 99., 202.]),
    ("skill", [57., 97., 103., 143.]),
    ("magic", [2., 153., 48., 199.]),
    ("item", [56., 208., 102., 254.]),
    ("lineup", [19., 192., 65., 238.]),
    ("ai", [19., 121., 65., 167.]),
    ("flee", [90., 192., 136., 238.]),
    ("protect", [90., 121., 136., 167.]),
    ("defence", [111., 153., 157., 199.]),
];

#[derive(Default)]
pub(super) struct CommandButtons {
    pub states: [usize; 9],
    pub magic_sword_state: usize,
    pub audio: Vec<super::audio_playback::AudioCue>,
}

impl CommandButtons {
    fn update_magic_sword(
        &mut self,
        visible: bool,
        hovered: bool,
        input: super::spell_selection::SpellMouseInput,
        permitted: bool,
    ) -> bool {
        if !visible || !permitted {
            self.magic_sword_state = 0;
            return false;
        }
        let state = &mut self.magic_sword_state;
        if *state != 2 {
            *state = usize::from(hovered);
        }
        if hovered && input.clicked {
            *state = 2;
        }
        if *state == 2 && !input.held {
            *state = usize::from(hovered);
            if hovered {
                self.audio.push(super::audio_playback::AudioCue {
                    name: "wa001".into(),
                });
                return true;
            }
        }
        false
    }

    fn update(
        &mut self,
        enabled: [bool; 9],
        hovered: [bool; 9],
        input: super::spell_selection::SpellMouseInput,
        mut permitted: bool,
    ) -> Option<usize> {
        let mut chosen = None;
        // Native 445c60 visits children backwards; disabled buttons do not consume input.
        for index in (0..9).rev() {
            let state = &mut self.states[index];
            if !enabled[index] {
                *state = 0;
                if hovered[index] && input.clicked {
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa004".into(),
                    });
                }
            } else if !permitted {
                *state = 0;
            } else {
                if *state != 2 {
                    *state = usize::from(hovered[index]);
                }
                if hovered[index] && input.clicked {
                    *state = 2;
                }
                if *state == 2 && !input.held {
                    *state = usize::from(hovered[index]);
                    if hovered[index] {
                        chosen = Some(index);
                        self.audio.push(super::audio_playback::AudioCue {
                            name: "wa001".into(),
                        });
                    }
                }
                if hovered[index] {
                    permitted = false;
                }
            }
        }
        chosen
    }
}

pub(crate) struct BattleUiSkin {
    game: GameType,
    background: ComRc<ISprite>,
    buttons: [[ComRc<ISprite>; 4]; 9],
    magic_sword: Option<[ComRc<ISprite>; 3]>,
    portraits: [ComRc<ISprite>; 5],
    hud: HudArtwork,
    timeline: TimelineArtwork,
    spells: SpellArtwork,
    ai_window: AiWindowArtwork,
    lineup_window: LineupWindowArtwork,
    protect_window: ProtectWindowArtwork,
    spell_names: [ComRc<ISprite>; 2],
    dialog_bubble: ComRc<ISprite>,
    textures: Rc<RefCell<dyn TextureResolver>>,
    result: Rc<ResultArtwork>,
    stats: Rc<StatsData>,
}

impl BattleUiSkin {
    pub(crate) fn load(
        assets: &AssetManager,
        uploader: &SpriteUploader,
        textures: Rc<RefCell<dyn TextureResolver>>,
    ) -> Result<Self> {
        let game = assets.game();
        if !matches!(game, GameType::PAL3 | GameType::PAL3A) {
            bail!("Native combat artwork is only verified for PAL3 and PAL3A");
        }
        let load_base = |path: &str| {
            let bytes = assets
                .vfs()
                .read_to_end(format!("/basedata/basedata/{path}.tga"))
                .with_context(|| format!("Cannot read combat artwork {path}"))?;
            let rgba = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tga)
                .with_context(|| format!("Cannot decode combat artwork {path}"))?
                .to_rgba8();
            uploader
                .upload(rgba.to_vec(), rgba.width(), rgba.height())
                .with_context(|| format!("Cannot upload combat artwork {path}"))
        };
        let load = |path: &str| load_base(&format!("ui/combat/{path}"));
        let mut buttons = Vec::new();
        for (name, _) in COMMANDS {
            let states = (0..4)
                .map(|state| load(&format!("control/{name}{state}")))
                .collect::<Result<Vec<_>>>()?;
            buttons.push(states.try_into().ok().unwrap());
        }
        let (portrait_names, nameplate_names) = match game {
            GameType::PAL3 => (
                ["Jingtian", "Xuejian", "Longkui", "Zixuan", "Changqing"],
                [
                    "JingtianName",
                    "XuejianName",
                    "LongkuiName",
                    "ZixuanName",
                    "ChangqingName",
                ],
            ),
            GameType::PAL3A => (
                ["tx1", "tx2", "tx3", "tx4", "tx5"],
                ["wz_ngh", "wz_wh", "wz_px", "wz_xx", "wz_lyg"],
            ),
            _ => unreachable!(),
        };
        let portraits = portrait_names
            .into_iter()
            .map(|name| load(&format!("state/{name}")))
            .collect::<Result<Vec<_>>>()?;
        let hud_names = nameplate_names
            .into_iter()
            .map(|name| load(&format!("state/{name}")))
            .collect::<Result<Vec<_>>>()?;
        let state_panel = load("state/StatePanel")?;
        let panels = match game {
            GameType::PAL3 => [load("state/StatePanel0")?, state_panel],
            GameType::PAL3A => [state_panel.clone(), state_panel],
            _ => unreachable!(),
        };
        let sword = match game {
            GameType::PAL3 => Some([load("state/swordbar")?, load("state/sword")?]),
            GameType::PAL3A => None,
            _ => unreachable!(),
        };
        let magic_sword = match game {
            GameType::PAL3 => Some([
                load("control/mj0")?,
                load("control/mj1")?,
                load("control/mj2")?,
            ]),
            GameType::PAL3A => None,
            _ => unreachable!(),
        };
        let mut markers = HashMap::new();
        for entry in assets
            .vfs()
            .entries("/basedata/basedata/ui/combat/attacksequen")?
        {
            let entry = entry?;
            let path = Path::new(&entry.name);
            if !path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("tga"))
            {
                continue;
            }
            let name = path
                .file_stem()
                .and_then(|name| name.to_str())
                .context("Invalid timeline artwork name")?;
            markers.insert(
                name.to_ascii_lowercase(),
                load(&format!("AttackSequen/{name}"))?,
            );
        }
        let timeline = TimelineArtwork {
            background: markers
                .remove("back")
                .context("Missing native timeline background")?,
            markers,
        };
        let ai_name_files = match game {
            GameType::PAL3 => ["jingtian", "xuejian", "longkui", "zixuan", "changqing"],
            GameType::PAL3A => ["w2", "w3", "w4", "w5", "w6"],
            _ => unreachable!(),
        };
        let ai_window = AiWindowArtwork {
            background: load("control/AI/back")?,
            names: ai_name_files
                .into_iter()
                .map(|name| load(&format!("control/AI/{name}")))
                .collect::<Result<Vec<_>>>()?
                .try_into()
                .ok()
                .unwrap(),
            toggles: ["attack", "item", "skill", "magic", "affirmative", "ai"]
                .into_iter()
                .map(|name| {
                    Ok([
                        load(&format!("control/AI/{name}0"))?,
                        load(&format!("control/AI/{name}1"))?,
                    ])
                })
                .collect::<Result<Vec<_>>>()?
                .try_into()
                .ok()
                .unwrap(),
            ok: [
                load("control/AI/ok0")?,
                load("control/AI/ok1")?,
                load("control/AI/ok2")?,
            ],
        };
        let lineup_role_files = match game {
            GameType::PAL3 => [
                ("jingtian", "jingtian_d"),
                ("xuejian", "xuejian_d"),
                ("longkui", "longkui_d"),
                ("zixuan", "zixuan_d"),
                ("changqing", "changqing_d"),
            ],
            GameType::PAL3A => [
                ("zngh01", "zngh02"),
                ("zwh01", "zwh02"),
                ("zpx01", "zpx02"),
                ("zxx01", "zxx02"),
                ("zlyg01", "zlyg02"),
            ],
            _ => unreachable!(),
        };
        let lineup_window = LineupWindowArtwork {
            background: load("control/Lineup/back")?,
            roles: lineup_role_files
                .into_iter()
                .map(|(normal, disabled)| {
                    Ok([
                        load(&format!("control/Lineup/{normal}"))?,
                        load(&format!("control/Lineup/{disabled}"))?,
                    ])
                })
                .collect::<Result<Vec<_>>>()?
                .try_into()
                .ok()
                .unwrap(),
        };
        let protect_role_files: &[(usize, &str)] = match game {
            GameType::PAL3 => &[(1, "xuejian"), (2, "longkui"), (3, "zixuan")],
            GameType::PAL3A => &[(1, "yhwh"), (2, "yhpx")],
            _ => unreachable!(),
        };
        let protect_window = ProtectWindowArtwork {
            background: load("control/Protect/back")?,
            bar_back: load("control/Protect/Progressbar")?,
            bar_fill: load("control/Protect/Progress")?,
            bar_ball: load("control/Protect/ball")?,
            roles: protect_role_files
                .iter()
                .map(|&(slot, prefix)| {
                    Ok((
                        slot,
                        [
                            load(&format!("control/Protect/{prefix}0"))?,
                            load(&format!("control/Protect/{prefix}1"))?,
                            load(&format!("control/Protect/{prefix}3"))?,
                        ],
                    ))
                })
                .collect::<Result<Vec<_>>>()?,
            ok: [
                load("control/Protect/ok0")?,
                load("control/Protect/ok1")?,
                load("control/Protect/ok2")?,
            ],
        };
        Ok(Self {
            game,
            spell_names: [load("TricknameBack")?, load("TricknameBack2")?],
            dialog_bubble: load("dialog")?,
            ai_window,
            lineup_window,
            protect_window,
            spells: SpellArtwork {
                panel: load("control/MagicList/MagicPanel")?,
                skill_panel: load("control/SkillList/SkillPanel")?,
                item_panel: load("control/ItemList/ItemPanel")?,
                selection: load("control/itemlist/selpic")?,
                scroll: (0..10)
                    .map(|index| load(&format!("control/ScrollBar/scrollbar{index}")))
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
                tabs: super::spell_selection::TABS
                    .iter()
                    .map(|name| {
                        Ok([
                            load(&format!("control/MagicList/{name}0"))?,
                            load(&format!("control/MagicList/{name}1"))?,
                        ])
                    })
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
                item_tabs: super::spell_selection::ITEM_TABS
                    .iter()
                    .map(|name| {
                        Ok([
                            load(&format!("control/itemlist/{name}0"))?,
                            load(&format!("control/itemlist/{name}1"))?,
                        ])
                    })
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
            },
            stats: assets.stats_data(),
            timeline,
            hud: HudArtwork {
                panels,
                names: hud_names.try_into().ok().unwrap(),
                bars: [
                    load("state/ProgBar")?,
                    load("state/ProgBar_HP")?,
                    load("state/ProgBar_GP")?,
                    load("state/ProgBar_MP")?,
                ],
                sword,
                number: load_base("gbdata/number")?,
                statuses: party_hud::STATUS_ART
                    .iter()
                    .map(|(_, name, _, _, _)| load(&format!("state/specstate/{name}")))
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
            },
            result: Rc::new(ResultArtwork::load(assets, uploader, textures.clone())?),
            background: load("control/back")?,
            buttons: buttons.try_into().ok().unwrap(),
            magic_sword,
            portraits: portraits.try_into().ok().unwrap(),
            textures,
        })
    }

    pub(super) fn result_overlays(&self) -> super::trial_result::EndingUiOverlays {
        self.result.overlays()
    }

    pub(super) fn result_presentation(&self) -> TrialResultUi {
        self.result.presentation()
    }

    pub(super) fn role_name(&self, role: u32) -> Option<&str> {
        self.stats.combat_role(role).map(|role| role.name.as_str())
    }

    #[cfg(test)]
    pub(super) fn spell_names(&self, ui: &imgui::Ui, spells: [Option<u32>; 2]) {
        let captions = spells.map(|spell| spell.map(super::spell_name::BannerCaption::Spell));
        self.spell_name_captions(ui, &captions);
    }

    pub(super) fn spell_name_captions(
        &self,
        ui: &imgui::Ui,
        captions: &[Option<super::spell_name::BannerCaption>; 2],
    ) {
        if captions.iter().all(Option::is_none) {
            return;
        }
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        ui.window("PAL3 native spell names")
            .flags(imgui::WindowFlags::NO_INPUTS)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .scroll_bar(false)
            .focus_on_appearing(false)
            .bg_alpha(0.)
            .position(origin, imgui::Condition::Always)
            .size([800. * scale, 100. * scale], imgui::Condition::Always)
            .build(|| {
                for (side, caption) in captions.iter().enumerate() {
                    let Some(caption) = caption else {
                        continue;
                    };
                    self.image(
                        ui,
                        &self.spell_names[side],
                        [
                            origin[0] + 300. * scale,
                            origin[1] + 30. * scale,
                            origin[0] + 461. * scale,
                            origin[1] + 87. * scale,
                        ],
                        [161., 57.],
                        u32::MAX,
                    );
                    let text: &str = match caption {
                        super::spell_name::BannerCaption::Spell(spell) => {
                            let Some(definition) = self.stats.magic(*spell).filter(|_| *spell != 0)
                            else {
                                continue;
                            };
                            &definition.name
                        }
                        super::spell_name::BannerCaption::Text(text) => {
                            if text.is_empty() {
                                continue;
                            }
                            text
                        }
                    };
                    for (glyph, position) in super::spell_name::glyphs(text) {
                        super::ui::draw_spell_text(
                            &glyph.to_string(),
                            [
                                origin[0] + position[0] as f32 * scale,
                                origin[1] + position[1] as f32 * scale,
                            ],
                            scale * 1.25,
                            [1.; 4],
                        );
                    }
                }
            });
    }

    pub(super) fn spell_tabs_input(
        &self,
        ui: &imgui::Ui,
        scale: f32,
        logical_click: bool,
    ) -> Option<usize> {
        let mut clicked = None;
        for (tab, name) in super::spell_selection::TABS.iter().enumerate() {
            let x = 40. + tab as f32 * 32.;
            ui.set_cursor_pos([x * scale, 27. * scale]);
            ui.invisible_button(format!("##spell-tab-{name}"), [32. * scale; 2]);
            if logical_click
                && ui.is_item_hovered_with_flags(
                    imgui::ItemHoveredFlags::ALLOW_WHEN_BLOCKED_BY_ACTIVE_ITEM
                        | if ui.io().want_capture_mouse {
                            imgui::ItemHoveredFlags::empty()
                        } else {
                            imgui::ItemHoveredFlags::ALLOW_WHEN_OVERLAPPED
                        },
                )
            {
                clicked = Some(tab);
            }
        }
        clicked
    }

    pub(super) fn spell_panel(&self, ui: &imgui::Ui, scale: f32, selected: usize) {
        let origin = ui.window_pos();
        self.image(
            ui,
            &self.spells.panel,
            [
                origin[0],
                origin[1],
                origin[0] + 249. * scale,
                origin[1] + 206. * scale,
            ],
            [249., 206.],
            u32::MAX,
        );
        for tab in 0..super::spell_selection::TABS.len() {
            let x = 40. + tab as f32 * 32.;
            self.image(
                ui,
                &self.spells.tabs[tab][usize::from(tab == selected)],
                [
                    origin[0] + x * scale,
                    origin[1] + 27. * scale,
                    origin[0] + (x + 32.) * scale,
                    origin[1] + 59. * scale,
                ],
                [32., 32.],
                u32::MAX,
            );
        }
    }

    pub(super) fn spell_scroll(&self, ui: &imgui::Ui, scale: f32, pieces: &[(usize, [i32; 4])]) {
        let origin = ui.window_pos();
        let list = super::spell_selection::LIST;
        for &(image, rect) in pieces {
            self.image(
                ui,
                &self.spells.scroll[image],
                [
                    origin[0] + (list[0] + rect[0] as f32) * scale,
                    origin[1] + (list[1] + rect[1] as f32) * scale,
                    origin[0] + (list[0] + rect[2] as f32) * scale,
                    origin[1] + (list[1] + rect[3] as f32) * scale,
                ],
                [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                u32::MAX,
            );
        }
    }

    pub(super) fn spell_selection(&self, ui: &imgui::Ui, scale: f32, row: usize) {
        let origin = ui.window_pos();
        let list = super::spell_selection::LIST;
        let rect = super::spell_selection::selection_rect(row);
        self.image_uv(
            ui,
            &self.spells.selection,
            [
                origin[0] + (list[0] + rect[0]) * scale,
                origin[1] + (list[1] + rect[1]) * scale,
                origin[0] + (list[0] + rect[2]) * scale,
                origin[1] + (list[1] + rect[3]) * scale,
            ],
            [
                0.,
                1. - (rect[3] - rect[1] - 0.5) / self.spells.selection.height() as f32,
                1.,
                1.,
            ],
            u32::from_le_bytes([168, 168, 168, 200]),
        );
    }

    pub(super) fn skill_panel(&self, ui: &imgui::Ui, scale: f32) {
        let origin = ui.window_pos();
        self.image(
            ui,
            &self.spells.skill_panel,
            [
                origin[0],
                origin[1],
                origin[0] + 256. * scale,
                origin[1] + 256. * scale,
            ],
            [256., 256.],
            u32::MAX,
        );
    }

    pub(super) fn item_panel(&self, ui: &imgui::Ui, scale: f32, active_tab: usize) {
        let origin = ui.window_pos();
        self.image(
            ui,
            &self.spells.item_panel,
            [
                origin[0],
                origin[1],
                origin[0] + 249. * scale,
                origin[1] + 206. * scale,
            ],
            [249., 206.],
            u32::MAX,
        );
        for (index, rect) in super::spell_selection::ITEM_TAB_RECTS.iter().enumerate() {
            let sprite = &self.spells.item_tabs[index][usize::from(index == active_tab)];
            self.image(
                ui,
                sprite,
                [
                    origin[0] + rect[0] * scale,
                    origin[1] + rect[1] * scale,
                    origin[0] + rect[2] * scale,
                    origin[1] + rect[3] * scale,
                ],
                [32., 32.],
                u32::MAX,
            );
        }
    }

    pub(super) fn skill_selection(&self, ui: &imgui::Ui, scale: f32, row: usize) {
        let origin = ui.window_pos();
        let list = super::spell_selection::SKILL_LIST;
        let rect = super::spell_selection::skill_selection_rect(row);
        self.image_uv(
            ui,
            &self.spells.selection,
            [
                origin[0] + (list[0] + rect[0]) * scale,
                origin[1] + (list[1] + rect[1]) * scale,
                origin[0] + (list[0] + rect[2]) * scale,
                origin[1] + (list[1] + rect[3]) * scale,
            ],
            [
                0.,
                1. - (rect[3] - rect[1] - 0.5) / self.spells.selection.height() as f32,
                1.,
                1.,
            ],
            u32::from_le_bytes([168, 168, 168, 200]),
        );
    }

    pub(super) fn validate_timeline_models(
        &self,
        battle: &BattleState,
        models: &[String; ACTOR_SLOTS],
    ) -> Result<()> {
        for (slot, model) in models.iter().enumerate() {
            if battle.actor(slot).is_some()
                && !self
                    .timeline
                    .markers
                    .contains_key(&model.to_ascii_lowercase())
            {
                bail!("Missing timeline artwork for actor {slot}: {model}");
            }
        }
        Ok(())
    }

    pub(super) fn timeline(
        &self,
        ui: &imgui::Ui,
        models: &[String; ACTOR_SLOTS],
        markers: &[TimelineMarker],
    ) {
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        ui.window("PAL3 native initiative timeline")
            .flags(imgui::WindowFlags::NO_INPUTS)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .scroll_bar(false)
            .focus_on_appearing(false)
            .bg_alpha(0.)
            .position(origin, imgui::Condition::Always)
            .size([800. * scale, 80. * scale], imgui::Condition::Always)
            .build(|| {
                let image = |sprite, rect: [i32; 4], tint| {
                    self.image(
                        ui,
                        sprite,
                        [
                            origin[0] + rect[0] as f32 * scale,
                            origin[1] + rect[1] as f32 * scale,
                            origin[0] + rect[2] as f32 * scale,
                            origin[1] + rect[3] as f32 * scale,
                        ],
                        [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                        rgba_color(tint),
                    );
                };
                image(
                    &self.timeline.background,
                    timeline_hud::BACKGROUND,
                    u32::MAX,
                );
                for marker in markers {
                    if let Some(sprite) = self
                        .timeline
                        .markers
                        .get(&models[marker.slot].to_ascii_lowercase())
                    {
                        image(sprite, marker.rect, marker.tint);
                    }
                }
            });
    }

    pub(super) fn dialog_bubble(
        &self,
        ui: &imgui::Ui,
        anchor_screen: [f32; 2],
        jitter_x: i32,
        text: &str,
        alpha: u8,
    ) {
        if alpha == 0 || text.is_empty() {
            return;
        }
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. || !width.is_finite() || !height.is_finite() {
            return;
        }
        let Some(texture) = self
            .textures
            .borrow_mut()
            .resolve(i64::from(self.dialog_bubble.com_id()))
        else {
            return;
        };
        let x = anchor_screen[0] + (DIALOG_BUBBLE_OFFSET[0] + jitter_x as f32) * scale;
        let y = anchor_screen[1] + DIALOG_BUBBLE_OFFSET[1] * scale;
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let tint_argb = (u32::from(alpha) << 24)
            | (u32::from(DIALOG_BUBBLE_COLOR_RGB[0]) << 16)
            | (u32::from(DIALOG_BUBBLE_COLOR_RGB[1]) << 8)
            | u32::from(DIALOG_BUBBLE_COLOR_RGB[2]);
        let uv = bitmap_uv(
            [self.dialog_bubble.width(), self.dialog_bubble.height()],
            DIALOG_BUBBLE_SIZE,
        );
        ui.get_background_draw_list()
            .add_image(
                texture,
                [x, y],
                [
                    x + DIALOG_BUBBLE_SIZE[0] * scale,
                    y + DIALOG_BUBBLE_SIZE[1] * scale,
                ],
            )
            .uv_min([uv[0], uv[1]])
            .uv_max([uv[2], uv[3]])
            .col(rgba_color(tint_argb))
            .build();
        let _font = radiance::imgui::game_font(radiance::imgui::GameFontSize::SMALL)
            .map(|font| ui.push_font(font));
        let font_size = (16. * scale).max(1.);
        let color = (u32::from(alpha) << 24)
            | (u32::from(DIALOG_BUBBLE_COLOR_RGB[2]) << 16)
            | (u32::from(DIALOG_BUBBLE_COLOR_RGB[1]) << 8)
            | u32::from(DIALOG_BUBBLE_COLOR_RGB[0]);
        unsafe {
            imgui::sys::ImDrawList_AddText_FontPtr(
                imgui::sys::igGetBackgroundDrawList_Nil(),
                imgui::sys::igGetFont(),
                font_size,
                imgui::sys::ImVec2 {
                    x: x + DIALOG_BUBBLE_TEXT_INSET[0] * scale,
                    y: y + DIALOG_BUBBLE_TEXT_INSET[1] * scale,
                },
                color,
                text.as_ptr().cast(),
                text.as_ptr().add(text.len()).cast(),
                DIALOG_BUBBLE_WRAP_WIDTH * scale,
                std::ptr::null(),
            );
        }
    }

    pub(super) fn enemy_statuses(
        &self,
        ui: &imgui::Ui,
        actor: &super::battle::PhysicalActor,
        baseline: [i32; 2],
    ) {
        for (index, rect) in super::target_label::status_rects(actor, baseline)
            .into_iter()
            .enumerate()
        {
            let Some(rect) = rect else { continue };
            let sprite = &self.hud.statuses[index];
            let Some(texture) = self
                .textures
                .borrow_mut()
                .resolve(i64::from(sprite.com_id()))
            else {
                continue;
            };
            let uv = bitmap_uv(
                [sprite.width(), sprite.height()],
                [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
            );
            ui.get_background_draw_list()
                .add_image(
                    texture,
                    [rect[0] as f32, rect[1] as f32],
                    [rect[2] as f32, rect[3] as f32],
                )
                .uv_min([uv[0], uv[1]])
                .uv_max([uv[2], uv[3]])
                .build();
        }
    }

    fn image(
        &self,
        ui: &imgui::Ui,
        sprite: &ComRc<ISprite>,
        rect: [f32; 4],
        size: [f32; 2],
        tint: u32,
    ) {
        let uv = bitmap_uv([sprite.width(), sprite.height()], size);
        self.image_uv(ui, sprite, rect, uv, tint);
    }

    fn image_uv(
        &self,
        ui: &imgui::Ui,
        sprite: &ComRc<ISprite>,
        rect: [f32; 4],
        uv: [f32; 4],
        tint: u32,
    ) {
        let Some(texture) = self
            .textures
            .borrow_mut()
            .resolve(i64::from(sprite.com_id()))
        else {
            return;
        };
        ui.get_window_draw_list()
            .add_image(texture, [rect[0], rect[1]], [rect[2], rect[3]])
            .uv_min([uv[0], uv[1]])
            .uv_max([uv[2], uv[3]])
            .col(tint)
            .build();
    }

    pub(super) fn party(
        &self,
        ui: &imgui::Ui,
        hud: &PartyHud,
        battle: &BattleState,
        enabled: [bool; 5],
    ) -> Option<usize> {
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return None;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let screen = |rect: [f32; 4]| {
            [
                origin[0] + rect[0] * scale,
                origin[1] + rect[1] * scale,
                origin[0] + rect[2] * scale,
                origin[1] + rect[3] * scale,
            ]
        };
        let mut selected = None;
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        ui.window("PAL3 native party resources")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .scroll_bar(false)
            .bg_alpha(0.)
            .position(
                [origin[0], origin[1] + 491. * scale],
                imgui::Condition::Always,
            )
            .size([800. * scale, 109. * scale], imgui::Condition::Always)
            .build(|| {
                let image = |sprite: &ComRc<ISprite>, rect: [f32; 4], tint| {
                    self.image(
                        ui,
                        sprite,
                        screen(rect),
                        [rect[2] - rect[0], rect[3] - rect[1]],
                        tint,
                    );
                };
                let gauge_image = |sprite: &ComRc<ISprite>, rect: [i32; 4]| {
                    if rect[0] != rect[2] && rect[1] != rect[3] {
                        image(
                            sprite,
                            [
                                rect[0] as f32 + 0.5,
                                rect[1] as f32,
                                rect[2] as f32 + 0.5,
                                rect[3] as f32,
                            ],
                            u32::MAX,
                        );
                    }
                };
                for slot in 0..hud.rows.len() {
                    image(
                        &self.hud.panels[usize::from(slot != 0)],
                        party_hud::panel_rect(slot).map(|v| v as f32),
                        u32::MAX,
                    );
                }
                for (slot, row) in hud.rows.iter().enumerate() {
                    let Some(actor) = battle.actor(row.role) else {
                        continue;
                    };
                    let color = if actor.vitals.current.hp <= 0 {
                        0xff505050
                    } else {
                        [
                            (2, 0xff399aad),
                            (3, 0xffde7531),
                            (1, 0xffa466ea),
                            (0, 0xff52b66b),
                            (4, 0xffd6ae5a),
                        ]
                        .into_iter()
                        .find_map(|(index, color)| actor.poison.active[index].then_some(color))
                        .unwrap_or(u32::MAX)
                    };
                    let rect = party_hud::portrait_rect_for_game(self.game, slot);
                    image(
                        &self.portraits[row.role],
                        rect.map(|v| v as f32),
                        rgba_color(color),
                    );
                    image(
                        &self.hud.names[row.role],
                        party_hud::name_rect_for_game(self.game, slot).map(|v| v as f32),
                        u32::MAX,
                    );
                    for (resource, gauge) in row.gauges.iter().enumerate() {
                        let rect = party_hud::gauge_rect(slot, resource);
                        gauge_image(&self.hud.bars[0], rect);
                        gauge_image(&self.hud.bars[resource + 1], gauge.fill_rect(rect, false));
                        let [x, y] = party_hud::number_position(slot, resource);
                        for (index, digit) in
                            gauge.displayed_value().to_string().bytes().enumerate()
                        {
                            let digit = i32::from(digit) - i32::from(b'0');
                            let column = (digit % 4) as f32;
                            let row = (digit / 4) as f32;
                            let x = x + index as f32 * 12.;
                            self.image_uv(
                                ui,
                                &self.hud.number,
                                screen([x, y - 15.6, x + 12., y]),
                                [column / 4., row / 3., (column + 1.) / 4., (row + 1.) / 3.],
                                rgba_color([0xffa0bcfa, 0xfffbe0a2, 0xfffaa8d5][resource]),
                            );
                        }
                    }
                    if row.role == 0 {
                        if let Some(sword) = &self.hud.sword {
                            let rect = [12, 508, 42, 594];
                            gauge_image(&sword[0], rect);
                            gauge_image(&sword[1], hud.sword.fill_rect(rect, true));
                        }
                    }
                    ui.set_cursor_screen_pos([
                        origin[0] + rect[0] as f32 * scale,
                        origin[1] + rect[1] as f32 * scale,
                    ]);
                    let _disabled = ui.begin_disabled(!enabled[row.role]);
                    if ui.invisible_button(
                        format!("##battle-role-{}", row.role),
                        [64. * scale, 82. * scale],
                    ) {
                        selected = Some(row.role);
                    }
                    if ui.is_item_hovered_with_flags(imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
                        let current = actor.vitals.current;
                        let maximum = actor.vitals.maximum;
                        ui.tooltip_text(format!(
                            "HP {}/{}  Qi {}/{}  MP {}/{}\n{}",
                            current.hp,
                            maximum.hp,
                            current.qi,
                            maximum.qi,
                            current.mp,
                            maximum.mp,
                            if enabled[row.role] {
                                "Ready"
                            } else {
                                "Not ready"
                            },
                        ));
                    }
                }
                for (slot, row) in hud.rows.iter().enumerate() {
                    let Some(actor) = battle.actor(row.role) else {
                        continue;
                    };
                    for (index, active) in party_hud::status_icons(actor).into_iter().enumerate() {
                        if active {
                            image(
                                &self.hud.statuses[index],
                                party_hud::status_rect(slot, index).map(|v| v as f32),
                                hud.status_tint,
                            );
                        }
                    }
                }
            });
        selected
    }

    /// Native `CBAIWindow` (`0x51b210`) panel, nameplate, 6 toggles, and confirm button.
    pub(super) fn ai_window(
        &self,
        ui: &imgui::Ui,
        role_slot: usize,
        toggles: [bool; 6],
        scale: f32,
        input: super::spell_selection::SpellMouseInput,
        ok_pressed: &mut bool,
    ) -> Option<AiWindowAction> {
        let origin = ui.cursor_screen_pos();
        let screen = |rect: [f32; 4]| {
            [
                origin[0] + rect[0] * scale,
                origin[1] + rect[1] * scale,
                origin[0] + rect[2] * scale,
                origin[1] + rect[3] * scale,
            ]
        };
        let hovered = |rect: [f32; 4]| {
            let s = screen(rect);
            ui.is_mouse_hovering_rect([s[0], s[1]], [s[2], s[3]])
        };
        self.image(
            ui,
            &self.ai_window.background,
            screen([0., 0., 158., 158.]),
            [158., 158.],
            u32::MAX,
        );
        if let Some(nameplate) = self.ai_window.names.get(role_slot) {
            self.image(
                ui,
                nameplate,
                screen(AI_NAMEPLATE_RECT),
                [
                    AI_NAMEPLATE_RECT[2] - AI_NAMEPLATE_RECT[0],
                    AI_NAMEPLATE_RECT[3] - AI_NAMEPLATE_RECT[1],
                ],
                u32::MAX,
            );
        }
        let mut action = None;
        for (index, rect) in AI_TOGGLE_RECTS.into_iter().enumerate() {
            let is_hovered = hovered(rect);
            if is_hovered && input.clicked && action.is_none() {
                action = Some(AiWindowAction::Toggle(index));
            }
            let sprite = &self.ai_window.toggles[index][usize::from(toggles[index])];
            self.image(
                ui,
                sprite,
                screen(rect),
                [rect[2] - rect[0], rect[3] - rect[1]],
                u32::MAX,
            );
        }
        let ok_hovered = hovered(AI_OK_RECT);
        if ok_hovered && input.clicked {
            *ok_pressed = true;
        }
        if *ok_pressed && !input.held {
            *ok_pressed = false;
            if ok_hovered && action.is_none() {
                action = Some(AiWindowAction::Confirm);
            }
        }
        let ok_state = if *ok_pressed && ok_hovered {
            1
        } else if ok_hovered {
            2
        } else {
            0
        };
        self.image(
            ui,
            &self.ai_window.ok[ok_state],
            screen(AI_OK_RECT),
            [AI_OK_RECT[2] - AI_OK_RECT[0], AI_OK_RECT[3] - AI_OK_RECT[1]],
            u32::MAX,
        );
        action
    }

    /// Native `CBLineupWindow` (`0x51b710`) background and 5 party role icons across 6 formation slots.
    /// Supports both native drag-and-drop (`0x4de330..0x4de64c`, 1.4x drag scale, max-overlap slot
    /// drop `0x51bab0`) and two-click role-then-slot selection.
    pub(super) fn lineup_window(
        &self,
        ui: &imgui::Ui,
        formations: [Option<(i32, bool)>; 5],
        scale: f32,
        input: super::spell_selection::SpellMouseInput,
        drag_role: &mut Option<usize>,
        drag_offset: &mut [f32; 2],
        selected_role: &mut Option<usize>,
    ) -> Option<(usize, i32)> {
        let origin = ui.cursor_screen_pos();
        let screen = |rect: [f32; 4]| {
            [
                origin[0] + rect[0] * scale,
                origin[1] + rect[1] * scale,
                origin[0] + rect[2] * scale,
                origin[1] + rect[3] * scale,
            ]
        };
        let mouse = ui.io().mouse_pos;
        let local_mouse = [
            (mouse[0] - origin[0]) / scale,
            (mouse[1] - origin[1]) / scale,
        ];
        let hovered = |rect: [f32; 4]| {
            local_mouse[0] >= rect[0]
                && local_mouse[0] < rect[2]
                && local_mouse[1] >= rect[1]
                && local_mouse[1] < rect[3]
        };
        let mut swap = None;
        let left_down = ui.is_mouse_down(imgui::MouseButton::Left);
        let left_pressed = ui.is_mouse_clicked(imgui::MouseButton::Left);
        let _ = input;
        if left_pressed && drag_role.is_none() {
            if let Some(sel) = *selected_role {
                if let Some((index, _)) = LINEUP_SLOT_RECTS
                    .iter()
                    .enumerate()
                    .find(|(_, rect)| hovered(**rect))
                {
                    let target = index as i32 + 1;
                    if formations[sel].is_some_and(|(cur, alive)| alive && cur != target) {
                        *selected_role = None;
                        swap = Some((sel, target));
                    }
                }
            }
            if swap.is_none() {
                for (role, entry) in formations.iter().enumerate() {
                    let Some((formation, true)) = *entry else {
                        continue;
                    };
                    if !(1..=6).contains(&formation) {
                        continue;
                    }
                    let rect = LINEUP_SLOT_RECTS[(formation - 1) as usize];
                    if hovered(rect) {
                        *drag_role = Some(role);
                        *drag_offset = [local_mouse[0] - rect[0], local_mouse[1] - rect[1]];
                        *selected_role = Some(role);
                        break;
                    }
                }
            }
        }
        if let Some(role) = *drag_role {
            if !left_pressed && !left_down {
                let left = local_mouse[0] - drag_offset[0];
                let top = local_mouse[1] - drag_offset[1];
                let drag_rect = [left, top, left + 40., top + 38.];
                let best_slot = LINEUP_SLOT_RECTS
                    .iter()
                    .enumerate()
                    .filter_map(|(index, slot)| {
                        let w = drag_rect[2].min(slot[2]) - drag_rect[0].max(slot[0]);
                        let h = drag_rect[3].min(slot[3]) - drag_rect[1].max(slot[1]);
                        (w > 0. && h > 0.).then_some((index as i32 + 1, w * h))
                    })
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(slot, _)| slot);
                *drag_role = None;
                if let Some(target) = best_slot
                    && formations[role].is_some_and(|(cur, alive)| alive && cur != target)
                {
                    *selected_role = None;
                    swap = Some((role, target));
                }
            }
        }
        self.image(
            ui,
            &self.lineup_window.background,
            screen([0., 0., 230., 250.]),
            [230., 250.],
            u32::MAX,
        );
        for (role, entry) in formations.iter().enumerate() {
            if *drag_role == Some(role) {
                continue;
            }
            let Some((formation, alive)) = *entry else {
                continue;
            };
            if !(1..=6).contains(&formation) {
                continue;
            }
            let rect = LINEUP_SLOT_RECTS[(formation - 1) as usize];
            let sprite = &self.lineup_window.roles[role][usize::from(!alive)];
            self.image(ui, sprite, screen(rect), [40., 38.], u32::MAX);
        }
        if let Some(role) = *drag_role {
            let cx = local_mouse[0] - drag_offset[0] + 20.;
            let cy = local_mouse[1] - drag_offset[1] + 19.;
            let half_w = 20. * 1.4;
            let half_h = 19. * 1.4;
            self.image(
                ui,
                &self.lineup_window.roles[role][0],
                screen([cx - half_w, cy - half_h, cx + half_w, cy + half_h]),
                [40., 38.],
                u32::MAX,
            );
        }
        swap
    }

    /// Native `CBProtectWindow` (`0x51bc70`) background, favorability progress bars
    /// (insets `l=48, r=23, t=11, b=5`), radio-toggle heroine buttons (`0`/`1`/`3`), and OK button.
    pub(super) fn protect_window(
        &self,
        ui: &imgui::Ui,
        battle: &BattleState,
        selected: Option<usize>,
        scale: f32,
        input: super::spell_selection::SpellMouseInput,
        ok_pressed: &mut bool,
    ) -> Option<ProtectWindowAction> {
        let origin = ui.cursor_screen_pos();
        let screen = |rect: [f32; 4]| {
            [
                origin[0] + rect[0] * scale,
                origin[1] + rect[1] * scale,
                origin[0] + rect[2] * scale,
                origin[1] + rect[3] * scale,
            ]
        };
        let hovered = |rect: [f32; 4]| {
            let rect = screen(rect);
            ui.is_mouse_hovering_rect([rect[0], rect[1]], [rect[2], rect[3]])
        };
        self.image(
            ui,
            &self.protect_window.background,
            screen([0., 0., 230., 200.]),
            [230., 200.],
            u32::MAX,
        );
        let mut action = None;
        for (row, (slot, sprites)) in self.protect_window.roles.iter().enumerate() {
            let bar = PROTECT_BAR_RECTS[row];
            let actor = battle.actor(*slot);
            let alive = actor.is_some_and(|a| a.vitals.current.hp > 0);
            let favor_ratio = actor
                .map(|a| (a.favor as f32 / 100.0).clamp(0.0, 1.0))
                .unwrap_or(0.0);
            self.image(
                ui,
                &self.protect_window.bar_back,
                screen(bar),
                [bar[2] - bar[0], bar[3] - bar[1]],
                u32::MAX,
            );
            // Native 0x51bd58..0x51bd75 insets: left=48, right=23, top=11, bottom=5.
            let fill_left = bar[0] + 48.;
            let fill_top = bar[1] + 11.;
            let fill_right = bar[2] - 23.;
            let fill_bottom = bar[3] - 5.;
            let fill_width = (fill_right - fill_left) * favor_ratio;
            if fill_width > 0.5 {
                self.image(
                    ui,
                    &self.protect_window.bar_fill,
                    screen([fill_left, fill_top, fill_left + fill_width, fill_bottom]),
                    [fill_width, fill_bottom - fill_top],
                    u32::MAX,
                );
                let ball_w = self.protect_window.bar_ball.width() as f32;
                let ball_h = self.protect_window.bar_ball.height() as f32;
                let ball_x = (fill_left + fill_width - ball_w * 0.5).clamp(fill_left, fill_right);
                let ball_y = (fill_top + fill_bottom - ball_h) * 0.5;
                self.image(
                    ui,
                    &self.protect_window.bar_ball,
                    screen([ball_x, ball_y, ball_x + ball_w, ball_y + ball_h]),
                    [ball_w, ball_h],
                    u32::MAX,
                );
            }
            let rect = PROTECT_BUTTON_RECTS[row];
            if alive && hovered(rect) && input.clicked && action.is_none() {
                action = Some(ProtectWindowAction::Toggle(*slot));
            }
            let state = if !alive {
                2
            } else if selected == Some(*slot) {
                1
            } else {
                0
            };
            self.image(ui, &sprites[state], screen(rect), [32., 32.], u32::MAX);
        }
        let ok_hovered = hovered(PROTECT_OK_RECT);
        if ok_hovered && input.clicked {
            *ok_pressed = true;
        }
        if *ok_pressed && !input.held {
            *ok_pressed = false;
            if ok_hovered && action.is_none() {
                action = Some(ProtectWindowAction::Confirm);
            }
        }
        let ok_state = if *ok_pressed && ok_hovered {
            1
        } else if ok_hovered {
            2
        } else {
            0
        };
        self.image(
            ui,
            &self.protect_window.ok[ok_state],
            screen(PROTECT_OK_RECT),
            [
                PROTECT_OK_RECT[2] - PROTECT_OK_RECT[0],
                PROTECT_OK_RECT[3] - PROTECT_OK_RECT[1],
            ],
            u32::MAX,
        );
        action
    }

    fn command_hovered(ui: &imgui::Ui, scale: f32) -> [bool; 9] {
        let origin = ui.cursor_screen_pos();
        COMMANDS.map(|(_, rect)| {
            ui.is_mouse_hovering_rect(
                [origin[0] + rect[0] * scale, origin[1] + rect[1] * scale],
                [origin[0] + rect[2] * scale, origin[1] + rect[3] * scale],
            )
        })
    }

    pub(super) fn command_input(
        &self,
        ui: &imgui::Ui,
        enabled: [bool; 9],
        scale: f32,
        controls: &mut CommandButtons,
        input: super::spell_selection::SpellMouseInput,
        permitted: bool,
    ) -> Option<usize> {
        controls.update(enabled, Self::command_hovered(ui, scale), input, permitted)
    }

    /// Native 0x5196c0 (`0x10d`) is created first in `CBControlPanel`, so `0x445c60` reverse child
    /// dispatch only routes input to it when no enabled wheel button (`0x103..0x10c`) is hovered.
    pub(super) fn magic_sword_input(
        &self,
        ui: &imgui::Ui,
        visible: bool,
        enabled: [bool; 9],
        scale: f32,
        controls: &mut CommandButtons,
        input: super::spell_selection::SpellMouseInput,
        permitted: bool,
    ) -> bool {
        let Some(_) = self.magic_sword.as_ref() else {
            controls.magic_sword_state = 0;
            return false;
        };
        let blocked_by_wheel = Self::command_hovered(ui, scale)
            .into_iter()
            .zip(enabled)
            .any(|(hovered, active)| hovered && active);
        let origin = ui.window_pos();
        let rect = [
            origin[0] + MAGIC_SWORD_RECT[0] * scale,
            origin[1] + MAGIC_SWORD_RECT[1] * scale,
            origin[0] + MAGIC_SWORD_RECT[2] * scale,
            origin[1] + MAGIC_SWORD_RECT[3] * scale,
        ];
        let [mx, my] = ui.io().mouse_pos;
        let hovered = mx >= rect[0] && mx < rect[2] && my >= rect[1] && my < rect[3];
        controls.update_magic_sword(visible, hovered, input, permitted && !blocked_by_wheel)
    }

    pub(super) fn retire_command_input(
        &self,
        ui: &imgui::Ui,
        enabled: [bool; 9],
        controls: &mut CommandButtons,
        input: super::spell_selection::SpellMouseInput,
    ) -> Option<usize> {
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        let origin = [
            (width - 800. * scale) / 2. + COMMAND_PANEL[0] * scale,
            (height - 600. * scale) / 2. + COMMAND_PANEL[1] * scale,
        ]
        .map(f32::floor);
        let [x, y] = ui.io().mouse_pos;
        let hovered = COMMANDS.map(|(_, rect)| {
            x >= origin[0] + rect[0] * scale
                && x < origin[0] + rect[2] * scale
                && y >= origin[1] + rect[1] * scale
                && y < origin[1] + rect[3] * scale
        });
        controls.update(enabled, hovered, input, true)
    }

    /// Original 0x5196c0 child rectangles relative to the command panel.
    pub(super) fn commands(
        &self,
        ui: &imgui::Ui,
        enabled: [bool; 9],
        scale: f32,
        controls: &CommandButtons,
    ) {
        let origin = ui.cursor_screen_pos();
        let hovered = Self::command_hovered(ui, scale);
        self.image(
            ui,
            &self.background,
            [
                origin[0],
                origin[1],
                origin[0] + 256. * scale,
                origin[1] + 256. * scale,
            ],
            [256., 256.],
            u32::MAX,
        );
        for (index, ((name, rect), enabled)) in COMMANDS.iter().zip(enabled).enumerate() {
            ui.set_cursor_screen_pos([origin[0] + rect[0] * scale, origin[1] + rect[1] * scale]);
            let _disabled = ui.begin_disabled(!enabled);
            ui.invisible_button(
                format!("##battle-command-{name}"),
                [(rect[2] - rect[0]) * scale, (rect[3] - rect[1]) * scale],
            );
            let state = controls.states[index];
            // Native 43ad40 paints disabled suffix3 over the normal suffix0.
            for state in [Some(state), (!enabled).then_some(3)].into_iter().flatten() {
                self.image(
                    ui,
                    &self.buttons[index][state],
                    [
                        origin[0] + rect[0] * scale,
                        origin[1] + rect[1] * scale,
                        origin[0] + rect[2] * scale,
                        origin[1] + rect[3] * scale,
                    ],
                    [rect[2] - rect[0], rect[3] - rect[1]],
                    u32::MAX,
                );
            }
            if hovered[index] && !enabled {
                ui.tooltip_text("Unavailable: unsupported command or actor is not ready.");
            }
        }
    }

    /// Native 0x5196c0 (`0x10d`, `control/mj{0,1,2}`): PAL3-only 84x84 Magic Sword release button
    /// shown when Jingtian (slot 0) has Magic Sword equipped and `charge > 199.9f` (`0x4dc284`).
    pub(super) fn magic_sword_button(&self, ui: &imgui::Ui, scale: f32, state: usize) {
        let Some(sprites) = self.magic_sword.as_ref() else {
            return;
        };
        let origin = ui.window_pos();
        let rect = [
            origin[0] + MAGIC_SWORD_RECT[0] * scale,
            origin[1] + MAGIC_SWORD_RECT[1] * scale,
            origin[0] + MAGIC_SWORD_RECT[2] * scale,
            origin[1] + MAGIC_SWORD_RECT[3] * scale,
        ];
        ui.get_window_draw_list()
            .with_clip_rect([0., 0.], ui.io().display_size, || {
                self.image(
                    ui,
                    &sprites[state.min(2)],
                    rect,
                    [
                        MAGIC_SWORD_RECT[2] - MAGIC_SWORD_RECT[0],
                        MAGIC_SWORD_RECT[3] - MAGIC_SWORD_RECT[1],
                    ],
                    u32::MAX,
                );
            });
    }
}

fn rgba_color(color: u32) -> u32 {
    (color & 0xff00ff00) | ((color & 0xff) << 16) | ((color >> 16) & 0xff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_SPELL_NAME_ORACLE"]
    fn shipped_spell_name_banners_match_native_shared_widgets_and_artwork() {
        use crate::openpal3::{
            combat::spell_name::{SpellName, SpellNameBanners},
            scene::mechanism_tests::UnusedFactory,
        };
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_NAME_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap();
        let textures = skin
            .spell_names
            .each_ref()
            .map(|sprite| imgui::TextureId::from(sprite.com_id() as usize));
        for case in native["cases"].as_array().unwrap() {
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = size;
                context.fonts().build_rgba32_texture();
                let scale = (size[0] / 800.).min(size[1] / 600.);
                let origin = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
                let mut banners = SpellNameBanners::default();
                let mut callbacks = Vec::new();
                for frame in case["frames"].as_array().unwrap() {
                    let now = frame["now"].as_f64().unwrap() as f32;
                    for start in frame["starts"].as_array().unwrap() {
                        callbacks.push((SpellName::default(), now, start));
                    }
                    for (callback, start, packet) in &mut callbacks {
                        let step = callback.advance(
                            now,
                            *start,
                            packet["duration"].as_f64().unwrap() as f32,
                            packet["cancelled"].as_bool().unwrap(),
                            frame["fast"].as_bool().unwrap(),
                        );
                        banners.apply(
                            packet["source"].as_u64().unwrap() as usize,
                            packet["spell"].as_u64().unwrap() as u32,
                            step,
                        );
                    }
                    skin.spell_names(context.frame(), banners.visible());
                    let draw = context.render();
                    if draw.total_vtx_count == 0 {
                        assert!(
                            frame["widgets"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .all(|widget| widget["visible"] == false)
                        );
                        continue;
                    }
                    let mut painted = Vec::new();
                    for list in draw.draw_lists() {
                        for command in list.commands() {
                            let imgui::DrawCmd::Elements { count, cmd_params } = command else {
                                continue;
                            };
                            let Some(side) =
                                textures.iter().position(|id| *id == cmd_params.texture_id)
                            else {
                                continue;
                            };
                            assert_eq!(count, 6);
                            let indices = &list.idx_buffer()
                                [cmd_params.idx_offset..cmd_params.idx_offset + count];
                            let vertices: Vec<_> = indices
                                .iter()
                                .map(|index| {
                                    list.vtx_buffer()[cmd_params.vtx_offset + *index as usize]
                                })
                                .collect();
                            let rect = &native["geometry"][side]["rect"];
                            for (vertex, corner, uv) in [
                                (vertices[0], [0, 1], [0., 1. - 56.5 / 64.]),
                                (vertices[2], [2, 3], [160.5 / 256., 1.]),
                            ] {
                                assert_eq!(
                                    vertex.pos,
                                    [
                                        origin[0]
                                            + rect[corner[0]].as_f64().unwrap() as f32 * scale,
                                        origin[1]
                                            + rect[corner[1]].as_f64().unwrap() as f32 * scale,
                                    ]
                                );
                                assert_eq!(vertex.uv, uv);
                                assert_eq!(vertex.col, [255; 4]);
                            }
                            painted.push(side);
                        }
                    }
                    let expected: Vec<_> = (0..2)
                        .filter(|side| frame["widgets"][*side]["visible"] == true)
                        .collect();
                    assert_eq!(painted, expected, "{case} at {now}, viewport {size:?}");
                    for side in painted {
                        let spell = banners.visible()[side].unwrap();
                        assert_eq!(
                            skin.stats
                                .magic(spell)
                                .filter(|_| spell != 0)
                                .map(|definition| definition.name.as_str())
                                .unwrap_or(""),
                            frame["widgets"][side]["caption"].as_str().unwrap()
                        );
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_SPELL_PHYSICAL_MOUSE_ORACLE"]
    fn shipped_spell_tabs_paint_the_new_selection_on_the_activation_frame() {
        use crate::openpal3::scene::mechanism_tests::UnusedFactory;
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_PHYSICAL_MOUSE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap();
        let texture = |sprite: &ComRc<ISprite>| imgui::TextureId::from(sprite.com_id() as usize);
        let textures: Vec<_> = skin.spells.tabs.iter().flatten().map(texture).collect();
        for case in native["tabs"].as_array().unwrap() {
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                let mut context = imgui::Context::create();
                context.set_ini_filename(None);
                context.io_mut().display_size = size;
                context.io_mut().config_input_trickle_event_queue = false;
                context.fonts().build_rgba32_texture();
                let scale = (size[0] / 800.).min(size[1] / 600.);
                let origin = [
                    ((size[0] - 800. * scale) / 2. + 2. * scale).floor(),
                    ((size[1] - 600. * scale) / 2. + 278. * scale).floor(),
                ];
                let mut selected = if case["selected"] == true { 3 } else { 0 };
                let mut mouse = super::super::spell_selection::SpellMouse::default();
                for _ in 0..2 {
                    let ui = context.frame();
                    ui.window("native spell tab frame")
                        .position(origin, imgui::Condition::Always)
                        .size([249. * scale, 206. * scale], imgui::Condition::Always)
                        .build(|| {});
                    context.render();
                }
                for (frame, step) in case["steps"].as_array().unwrap().iter().enumerate() {
                    context.io_mut().add_mouse_pos_event([
                        origin[0] + (136. + step["mouse"][0].as_f64().unwrap() as f32) * scale,
                        origin[1] + (27. + step["mouse"][1].as_f64().unwrap() as f32) * scale,
                    ]);
                    context
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, step["down"] == true);
                    let ui = context.frame();
                    let logical_click = mouse
                        .update(
                            ui.is_mouse_down(imgui::MouseButton::Left),
                            step["now"].as_u64().unwrap() as u32,
                        )
                        .clicked;
                    assert_eq!(logical_click, step["logical"][3] == 1);
                    let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
                    let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
                    let mut clicked = None;
                    ui.window("native spell tab frame")
                        .title_bar(false)
                        .resizable(false)
                        .movable(false)
                        .scrollable(false)
                        .position(origin, imgui::Condition::Always)
                        .size([249. * scale, 206. * scale], imgui::Condition::Always)
                        .build(|| {
                            if case["visible"] == true {
                                clicked = skin.spell_tabs_input(
                                    ui,
                                    scale,
                                    logical_click && step["enabled"] == true,
                                );
                                skin.spell_panel(ui, scale, clicked.unwrap_or(selected));
                            }
                        });
                    if let Some(tab) = clicked {
                        selected = tab;
                    }
                    drop(_border);
                    drop(_padding);
                    let draw = context.render();
                    let notified = step["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|event| event[0] == 1001);
                    assert_eq!(
                        clicked,
                        notified.then_some(3),
                        "{case}: frame {frame} {size:?}"
                    );
                    if case["visible"] != true {
                        continue;
                    }
                    let painted: Vec<_> = draw
                        .draw_lists()
                        .flat_map(|list| {
                            list.commands().filter_map(|command| match command {
                                imgui::DrawCmd::Elements { cmd_params, .. }
                                    if textures.contains(&cmd_params.texture_id) =>
                                {
                                    Some(cmd_params.texture_id)
                                }
                                _ => None,
                            })
                        })
                        .collect();
                    let expected: Vec<_> = skin
                        .spells
                        .tabs
                        .iter()
                        .enumerate()
                        .map(|(tab, sprites)| texture(&sprites[usize::from(tab == selected)]))
                        .collect();
                    assert_eq!(painted, expected, "frame {frame} at {size:?}");
                }
            }
        }
    }

    #[test]
    fn command_button_waits_for_logical_release_without_replaying_the_hold() {
        let mut controls = CommandButtons::default();
        let mut mouse = super::super::spell_selection::SpellMouse::default();
        let mut events = Vec::new();
        for (frame, (down, state)) in [
            (false, 1),
            (true, 1),
            (true, 2),
            (false, 2),
            (false, 2),
            (false, 1),
            (false, 1),
        ]
        .into_iter()
        .enumerate()
        {
            let chosen = controls.update(
                std::array::from_fn(|i| i == 0),
                std::array::from_fn(|i| i == 0),
                mouse.update(down, 1000 + frame as u32 * 16),
                true,
            );
            assert_eq!(controls.states[0], state);
            if let Some(chosen) = chosen {
                events.push((frame, chosen));
            }
        }
        assert_eq!(events, [(5, 0)]);
        assert_eq!(
            controls
                .audio
                .into_iter()
                .map(|cue| cue.name)
                .collect::<Vec<_>>(),
            ["wa001"]
        );
    }

    #[test]
    fn overlapping_buttons_use_reverse_priority_but_disabled_clicks_do_not_consume_input() {
        for protect in [false, true] {
            let mut controls = CommandButtons::default();
            let mut mouse = super::super::spell_selection::SpellMouse::default();
            let mut events = Vec::new();
            for (frame, down) in [false, true, false, false, false].into_iter().enumerate() {
                if let Some(chosen) = controls.update(
                    std::array::from_fn(|i| i == 0 || (i == 7 && protect)),
                    std::array::from_fn(|i| i == 0 || i == 7),
                    mouse.update(down, 1000 + frame as u32 * 16),
                    true,
                ) {
                    events.push(chosen);
                }
            }
            assert_eq!(events, [if protect { 7 } else { 0 }]);
            let sounds: Vec<_> = controls.audio.into_iter().map(|cue| cue.name).collect();
            assert_eq!(
                sounds,
                if protect {
                    vec!["wa001"]
                } else {
                    vec!["wa004", "wa001"]
                }
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3_COMMAND_BUTTON_INPUT_ORACLE from local original executable"]
    fn command_buttons_match_original_physical_and_reverse_child_dispatch() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_COMMAND_BUTTON_INPUT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        check_original_command_buttons(&native);
        if let Ok(path) = std::env::var("PAL3_WHEEL_GLOBAL_MODAL_ORACLE") {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            check_original_command_buttons(&native);
        }
    }

    fn check_original_command_buttons(native: &serde_json::Value) {
        let ids = [
            0x103, 0x104, 0x105, 0x106, 0x108, 0x10a, 0x10b, 0x10c, 0x109,
        ];
        for (case, wheel) in native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (c, false))
            .chain(
                native["wheel_cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| (c, true)),
            )
        {
            let mut controls = CommandButtons::default();
            let mut mouse = super::super::spell_selection::SpellMouse::default();
            let index = case["command"].as_u64().unwrap_or(0) as usize;
            let enabled = std::array::from_fn(|i| {
                if wheel {
                    case["enabled"][i].as_bool().unwrap()
                } else {
                    i == index && case["enabled"].as_bool().unwrap()
                }
            });
            for frame in case["steps"].as_array().unwrap() {
                let input = mouse.update(
                    frame["down"].as_bool().unwrap_or(false),
                    frame["now"].as_u64().unwrap() as u32,
                );
                let point = frame["mouse"]
                    .as_array()
                    .map_or(if wheel { [76., 179.] } else { [20., 20.] }, |v| {
                        [v[0].as_f64().unwrap() as f32, v[1].as_f64().unwrap() as f32]
                    });
                let hovered = std::array::from_fn(|i| {
                    let rect = if wheel {
                        COMMANDS[i].1
                    } else {
                        [0., 0., 46., 46.]
                    };
                    (wheel || i == index)
                        && point[0] >= rect[0]
                        && point[0] < rect[2]
                        && point[1] >= rect[1]
                        && point[1] < rect[3]
                });
                let chosen = if frame["visible"].as_bool().unwrap_or(true) {
                    controls.update(
                        enabled,
                        hovered,
                        input,
                        frame["input_enabled"].as_bool().unwrap_or(true),
                    )
                } else {
                    None
                };
                let expected = (frame["mailbox"][3] == 1).then(|| {
                    ids.iter()
                        .position(|&id| frame["mailbox"][0].as_u64().unwrap() == id)
                        .unwrap()
                });
                assert_eq!(chosen, expected, "{case}");
                if wheel {
                    assert_eq!(
                        controls.states,
                        std::array::from_fn(|i| frame["states"][i].as_u64().unwrap() as usize),
                        "{frame}"
                    );
                } else {
                    assert_eq!(
                        controls.states[index],
                        frame["state"].as_u64().unwrap() as usize,
                        "{frame}"
                    );
                }
                let sounds: Vec<_> = controls.audio.drain(..).map(|cue| cue.name).collect();
                let expected: Vec<_> = frame["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|e| e["kind"] == "sound")
                    .map(|e| e["name"].as_str().unwrap())
                    .collect();
                assert_eq!(sounds, expected, "{frame}");
            }
        }
    }

    fn check_original_wheel_art(skin: &BattleUiSkin, native: &serde_json::Value, size: [f32; 2]) {
        let texture = |sprite: &ComRc<ISprite>| imgui::TextureId::from(sprite.com_id() as usize);
        let artwork: Vec<_> = std::iter::once(texture(&skin.background))
            .chain(skin.buttons.iter().flatten().map(texture))
            .collect();
        for case in native["wheel_cases"].as_array().unwrap() {
            let mut controls = CommandButtons::default();
            let mut mouse = super::super::spell_selection::SpellMouse::default();
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [
                ((size[0] - 800. * scale) / 2. + COMMAND_PANEL[0] * scale).floor(),
                ((size[1] - 600. * scale) / 2. + COMMAND_PANEL[1] * scale).floor(),
            ];
            for _ in 0..2 {
                context.frame();
                context.render();
            }
            let enabled = std::array::from_fn(|i| case["enabled"][i].as_bool().unwrap());
            for frame in case["steps"].as_array().unwrap() {
                let down = frame["down"].as_bool().unwrap_or(false);
                let input = mouse.update(down, frame["now"].as_u64().unwrap() as u32);
                let point = frame["mouse"].as_array().map_or([76., 179.], |v| {
                    [v[0].as_f64().unwrap() as f32, v[1].as_f64().unwrap() as f32]
                });
                context.io_mut().add_mouse_pos_event([
                    (origin[0] + point[0] * scale).ceil(),
                    (origin[1] + point[1] * scale).ceil(),
                ]);
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
                let ui = context.frame();
                let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
                let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
                let mut chosen = None;
                ui.window("native wheel replay")
                    .title_bar(false)
                    .movable(false)
                    .resizable(false)
                    .scroll_bar(false)
                    .scrollable(false)
                    .position(origin, imgui::Condition::Always)
                    .size([256. * scale; 2], imgui::Condition::Always)
                    .build(|| {
                        if frame["visible"].as_bool().unwrap_or(true) {
                            chosen = skin.command_input(
                                ui,
                                enabled,
                                scale,
                                &mut controls,
                                input,
                                frame["input_enabled"].as_bool().unwrap_or(true),
                            );
                            skin.commands(ui, enabled, scale, &controls);
                        }
                    });
                drop(_border);
                drop(_padding);
                let draw = context.render();
                assert_eq!(chosen.is_some(), frame["mailbox"][3] == 1, "{frame}");
                assert_eq!(
                    controls.states,
                    std::array::from_fn(|i| frame["states"][i].as_u64().unwrap() as usize),
                    "{frame} {size:?}"
                );
                let painted: Vec<_> = draw
                    .draw_lists()
                    .flat_map(|list| {
                        list.commands().filter_map(|command| match command {
                            imgui::DrawCmd::Elements { cmd_params, .. }
                                if artwork.contains(&cmd_params.texture_id) =>
                            {
                                Some(cmd_params.texture_id)
                            }
                            _ => None,
                        })
                    })
                    .collect();
                let expected: Vec<_> = if frame["visible"].as_bool().unwrap_or(true) {
                    std::iter::once(texture(&skin.background))
                        .chain(frame["images"].as_array().unwrap().iter().map(|image| {
                            let code = image.as_u64().unwrap() as usize - 100;
                            texture(&skin.buttons[code / 10][code % 10])
                        }))
                        .collect()
                } else {
                    vec![]
                };
                assert_eq!(painted, expected, "{frame} {size:?}");
                let sounds: Vec<_> = controls.audio.drain(..).map(|cue| cue.name).collect();
                let expected: Vec<_> = frame["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|e| e["kind"] == "sound")
                    .map(|e| e["name"].as_str().unwrap())
                    .collect();
                assert_eq!(sounds, expected, "{frame} {size:?}");
            }
        }
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH"]
    fn shipped_command_buttons_layer_disabled_art_over_idle_without_changing_clicks() {
        use crate::openpal3::scene::mechanism_tests::UnusedFactory;
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap();
        let texture = |sprite: &ComRc<ISprite>| imgui::TextureId::from(sprite.com_id() as usize);
        let artwork: Vec<_> = std::iter::once(texture(&skin.background))
            .chain(skin.buttons.iter().flatten().map(texture))
            .collect();
        for path in [
            std::env::var("PAL3_COMMAND_BUTTON_INPUT_ORACLE"),
            std::env::var("PAL3_WHEEL_GLOBAL_MODAL_ORACLE"),
        ]
        .into_iter()
        .filter_map(Result::ok)
        {
            let native = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                check_original_wheel_art(&skin, &native, size);
            }
        }
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [
                ((size[0] - 800. * scale) / 2. + COMMAND_PANEL[0] * scale).floor(),
                ((size[1] - 600. * scale) / 2. + COMMAND_PANEL[1] * scale).floor(),
            ];
            let outside = [1., 100.];
            let inside = [origin[0] + 76. * scale, origin[1] + 179. * scale];
            let mut controls = CommandButtons::default();
            let mut mouse = super::super::spell_selection::SpellMouse::default();
            for (frame, (point, down, enabled, state, expected_click)) in [
                (outside, false, true, 0, None),
                (outside, false, true, 0, None),
                (outside, false, true, 0, None),
                (inside, false, true, 1, None),
                (inside, true, true, 1, None),
                (inside, true, true, 2, None),
                (outside, true, true, 2, None),
                (inside, true, true, 2, None),
                (inside, false, true, 2, None),
                (inside, false, true, 2, None),
                (inside, false, true, 1, Some(0)),
                (inside, true, false, 0, None),
                (inside, false, false, 0, None),
            ]
            .into_iter()
            .enumerate()
            {
                context.io_mut().add_mouse_pos_event(point);
                context
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
                let ui = context.frame();
                let input = mouse.update(down, (ui.time() * 1000.) as u32);
                let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
                let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
                let mut chosen = None;
                ui.window("native button paint")
                    .title_bar(false)
                    .movable(false)
                    .resizable(false)
                    .scroll_bar(false)
                    .scrollable(false)
                    .position(origin, imgui::Condition::Always)
                    .size([256. * scale; 2], imgui::Condition::Always)
                    .build(|| {
                        chosen = skin.command_input(
                            ui,
                            std::array::from_fn(|index| index == 0 && enabled),
                            scale,
                            &mut controls,
                            input,
                            true,
                        );
                        skin.commands(
                            ui,
                            std::array::from_fn(|index| index == 0 && enabled),
                            scale,
                            &controls,
                        );
                    });
                drop(_border);
                drop(_padding);
                let draw = context.render();
                assert_eq!(chosen, expected_click, "frame {frame} at {size:?}");
                if frame < 2 {
                    continue;
                }
                let mut expected = vec![texture(&skin.background)];
                for (index, buttons) in skin.buttons.iter().enumerate() {
                    let enabled = index == 0 && enabled;
                    expected.push(texture(&buttons[if enabled { state } else { 0 }]));
                    if !enabled {
                        expected.push(texture(&buttons[3]));
                    }
                }
                let painted: Vec<_> = draw
                    .draw_lists()
                    .flat_map(|list| {
                        list.commands().filter_map(|command| match command {
                            imgui::DrawCmd::Elements { cmd_params, .. }
                                if artwork.contains(&cmd_params.texture_id) =>
                            {
                                Some(cmd_params.texture_id)
                            }
                            _ => None,
                        })
                    })
                    .collect();
                assert_eq!(painted, expected, "frame {frame} at {size:?}");
            }
        }
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH"]
    fn shipped_enemy_statuses_use_full_viewport_pixels_packed_steps_and_no_party_pulse() {
        use crate::openpal3::{
            combat::{
                battle::{BattleState, PhysicalActor},
                commands::BattleCommands,
                timeline::Opening,
                ui::BattleUi,
            },
            scene::mechanism_tests::UnusedFactory,
            states::stats::{Attributes, Resources},
        };
        use radiance_scripting::services::texture_cache::ImguiTextureCache;
        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap();
        let skin = Rc::new(skin);
        let mut actor = PhysicalActor::new(
            1,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 0,
            },
        );
        actor.poison.active = [true; 5];
        actor.counter = true;
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            for mask in [127, 127, 64, 10, 0] {
                actor.cannot_evade = mask & 1 != 0;
                actor.double_damage = mask & 2 != 0;
                actor.reflect = mask & 4 != 0;
                actor.physical_barrier = mask & 8 != 0;
                actor.magic_barrier = mask & 64 != 0;
                actor.vitals.invulnerable = mask & 16 != 0;
                actor.poison_immune = mask & 32 != 0;
                context.io_mut().delta_time = 10.;
                let baseline = [137, 211];
                skin.enemy_statuses(context.frame(), &actor, baseline);
                let draw = context.render();
                let rects = super::super::target_label::status_rects(&actor, baseline);
                assert_eq!(
                    draw.total_vtx_count,
                    rects.iter().filter(|rect| rect.is_some()).count() as i32 * 4,
                );
                if draw.total_vtx_count == 0 {
                    continue;
                }
                for (index, sprite) in skin.hud.statuses.iter().enumerate() {
                    let mut matches = 0;
                    for list in draw.draw_lists() {
                        for command in list.commands() {
                            let imgui::DrawCmd::Elements { count, cmd_params } = command else {
                                continue;
                            };
                            if cmd_params.texture_id.id() != sprite.com_id() as usize {
                                continue;
                            }
                            matches += 1;
                            assert_eq!(count, 6);
                            let rect = rects[index].unwrap();
                            let vertices: Vec<_> = [0, 1, 2, 5]
                                .into_iter()
                                .map(|offset| {
                                    list.vtx_buffer()[cmd_params.vtx_offset
                                        + list.idx_buffer()[cmd_params.idx_offset + offset]
                                            as usize]
                                })
                                .collect();
                            assert!(vertices.iter().map(|v| v.pos).eq([
                                [rect[0] as f32, rect[1] as f32],
                                [rect[2] as f32, rect[1] as f32],
                                [rect[2] as f32, rect[3] as f32],
                                [rect[0] as f32, rect[3] as f32],
                            ]));
                            let uv = bitmap_uv(
                                [sprite.width(), sprite.height()],
                                [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                            );
                            assert!(vertices.iter().map(|v| v.uv).eq([
                                [uv[0], uv[1]],
                                [uv[2], uv[1]],
                                [uv[2], uv[3]],
                                [uv[0], uv[3]],
                            ]));
                            assert!(vertices.iter().all(|v| v.col == [255; 4]));
                        }
                    }
                    assert_eq!(
                        matches,
                        usize::from(rects[index].is_some()),
                        "{size:?} mask{mask} status{index}"
                    );
                }
            }
            let mut party = actor.clone();
            party.poison_immune = true;
            party.magic_barrier = true;
            let mut enemy = party.clone();
            enemy.role_id = Some(706);
            let mut actors = std::array::from_fn(|_| None);
            actors[0] = Some(party);
            actors[5] = Some(enemy);
            let commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
            let models =
                std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
            let mut panel = BattleUi::default();
            panel.set_skin(skin.clone(), &commands, &models).unwrap();
            assert!(panel.select_source(&commands, 0));
            let camera = radiance::scene::Camera::new();
            for stage in 0..4 {
                match stage {
                    1 => assert!(panel.begin_attack(&commands)),
                    2 => assert!(panel.choose_target(&commands, 5)),
                    3 => panel.cancel(),
                    _ => {}
                }
                panel.draw_scene_label(
                    context.frame(),
                    &commands,
                    &camera,
                    if stage == 0 { 0 } else { 5 },
                    radiance::math::Vec3::new(0., 90., -400.),
                );
                let draw = context.render();
                let mut icons = 0;
                if draw.total_vtx_count != 0 {
                    for list in draw.draw_lists() {
                        for command in list.commands() {
                            let imgui::DrawCmd::Elements { cmd_params, .. } = command else {
                                continue;
                            };
                            if skin.hud.statuses.iter().any(|sprite| {
                                cmd_params.texture_id.id() == sprite.com_id() as usize
                            }) {
                                icons += 1;
                            }
                        }
                    }
                }
                assert_eq!(icons, usize::from(stage == 1) * 2, "{size:?} stage{stage}");
                assert!(commands.ready_actors().any(|slot| slot == 0));
                assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 100);
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3_TIMELINE_HUD_ORACLE"]
    fn shipped_timeline_draws_native_models_phases_colors_order_and_crop() {
        use crate::openpal3::{
            combat::{battle::PhysicalActor, timeline::Opening, timeline_hud::TimelineHud},
            scene::mechanism_tests::UnusedFactory,
            states::stats::{Attributes, Resources},
        };
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_TIMELINE_HUD_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let models =
            std::array::from_fn(|slot| native["models"][slot].as_str().unwrap().to_owned());
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap();
        let sprites: Vec<_> = (0..ACTOR_SLOTS)
            .map(|slot| {
                let path = native["identities"][slot]["image"].as_str().unwrap();
                let name = path
                    .rsplit('\\')
                    .next()
                    .unwrap()
                    .strip_suffix(".tga")
                    .unwrap();
                &skin.timeline.markers[&name.to_ascii_lowercase()]
            })
            .collect();
        let actor = || {
            let mut actor = PhysicalActor::new(
                1,
                Attributes {
                    hp: 100,
                    ..Default::default()
                },
                Resources {
                    hp: 0,
                    qi: 0,
                    mp: 0,
                },
            );
            actor.vitals.enabled = true;
            actor
        };
        let positions = native["positions"].as_array().unwrap();
        let pulse = native["pulses"]
            .as_array()
            .unwrap()
            .iter()
            .find(|sample| sample["time"].as_f64() == Some(4.125))
            .unwrap();
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
            let mut hud = TimelineHud::default();
            let mut battle = BattleState::new(
                std::array::from_fn(|_| Some(actor())),
                Opening::PartyReady,
                1,
                0,
            );
            let mut previous = Vec::new();
            for frame in 0..8 {
                let mut selected = [false; ACTOR_SLOTS];
                let order = &native["orders"][frame.min(5)];
                for slot in order["selected"].as_array().unwrap() {
                    selected[slot.as_u64().unwrap() as usize] = true;
                }
                if frame < 6 {
                    for slot in 0..ACTOR_SLOTS {
                        let case = &positions[(slot + frame) % positions.len()];
                        let progress = case["progress"].as_i64().unwrap() as i32;
                        battle.timeline_mut().set_progress(
                            slot,
                            progress,
                            progress,
                            case["preparing"].as_bool().unwrap(),
                        );
                    }
                }
                if frame == 7 {
                    battle = BattleState::new(
                        std::array::from_fn(|slot| {
                            (slot != 2).then(|| {
                                let mut actor = actor();
                                actor.vitals.enabled = slot != 0;
                                actor.vitals.removed = slot == 1;
                                actor
                            })
                        }),
                        Opening::PartyReady,
                        1,
                        0,
                    );
                }
                let markers = hud.markers(&battle, selected, 4.125);
                context.io_mut().delta_time = 10.;
                skin.timeline(context.frame(), &models, &markers);
                let draw = context.render();
                let mut packets = Vec::new();
                for list in draw.draw_lists() {
                    for command in list.commands() {
                        let imgui::DrawCmd::Elements { count, cmd_params } = command else {
                            continue;
                        };
                        for offset in (0..count).step_by(6) {
                            let vertices = [0, 1, 2, 5].map(|index| {
                                let vertex = list.vtx_buffer()[cmd_params.vtx_offset
                                    + list.idx_buffer()[cmd_params.idx_offset + offset + index]
                                        as usize];
                                (vertex.pos, vertex.uv, vertex.col)
                            });
                            packets.push((
                                cmd_params.texture_id.id(),
                                vertices,
                                cmd_params.clip_rect,
                            ));
                        }
                    }
                }
                let mut expected = vec![(
                    &skin.timeline.background,
                    timeline_hud::BACKGROUND,
                    u32::MAX,
                )];
                for slot in order["order"].as_array().unwrap() {
                    let slot = slot.as_u64().unwrap() as usize;
                    if frame == 7 && slot < 3 {
                        continue;
                    }
                    let rect = if frame == 7 {
                        if slot < 5 {
                            [656, 8, 720, 72]
                        } else {
                            [460, 8, 524, 72]
                        }
                    } else {
                        let rect = &positions[(slot + frame.min(5)) % positions.len()]["markers"]
                            [slot]["rect"];
                        std::array::from_fn(|i| rect[i].as_i64().unwrap() as i32)
                    };
                    let color = if selected[slot] {
                        pulse["colors"][slot].as_u64().unwrap() as u32
                    } else {
                        u32::MAX
                    };
                    expected.push((sprites[slot], rect, color));
                }
                assert_eq!(packets.len(), expected.len(), "frame {frame} at {size:?}");
                for ((texture, vertices, clip), (sprite, rect, color)) in
                    packets.iter().zip(expected)
                {
                    assert_eq!(*texture, sprite.com_id() as usize);
                    let uv = bitmap_uv(
                        [sprite.width(), sprite.height()],
                        [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                    );
                    let positions = [
                        [rect[0], rect[1]],
                        [rect[2], rect[1]],
                        [rect[2], rect[3]],
                        [rect[0], rect[3]],
                    ]
                    .map(|pos| {
                        [
                            origin[0] + pos[0] as f32 * scale,
                            origin[1] + pos[1] as f32 * scale,
                        ]
                    });
                    let uvs = [
                        [uv[0], uv[1]],
                        [uv[2], uv[1]],
                        [uv[2], uv[3]],
                        [uv[0], uv[3]],
                    ];
                    for (index, (pos, actual_uv, tint)) in vertices.iter().enumerate() {
                        assert_eq!(*pos, positions[index]);
                        assert_eq!(*actual_uv, uvs[index]);
                        assert_eq!(
                            *tint,
                            [(color >> 16) as u8, (color >> 8) as u8, color as u8, 255]
                        );
                    }
                    assert!((clip[2] - (origin[0] + 800. * scale)).abs() <= 1.);
                }
                if frame == 6 {
                    assert_eq!(
                        packets, previous,
                        "ImGui wall time must not animate the timeline"
                    );
                }
                previous = packets;
            }
        }
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH"]
    fn shipped_status_icons_draw_packed_cropped_and_paused_at_four_viewports() {
        use crate::openpal3::{
            combat::{battle::PhysicalActor, timeline::Opening},
            scene::mechanism_tests::UnusedFactory,
            states::stats::{Attributes, Resources},
        };
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let assets = AssetManager::new(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3_ASSET_PATH").unwrap(),
                None,
            )),
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let skin = BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap();
        let actor = || {
            PhysicalActor::new(
                1,
                Attributes {
                    hp: 100,
                    ..Default::default()
                },
                Resources {
                    hp: 0,
                    qi: 0,
                    mp: 0,
                },
            )
        };
        let mut roles = std::array::from_fn(|_| None);
        roles[1] = Some(actor());
        let mut active = actor();
        active.stat_modifiers.active = [true; 8];
        active.cannot_evade = true;
        active.magic_sealed = true;
        active.item_sealed = true;
        active.sleep = true;
        active.chaos = true;
        active.double_damage = true;
        active.reflect = true;
        active.physical_barrier = true;
        active.magic_barrier = true;
        active.vitals.invulnerable = true;
        active.poison_immune = true;
        active.vitals.enabled = false;
        roles[4] = Some(active);
        let battle = BattleState::new(roles, Opening::PartyReady, 1, 0);
        let cleared = BattleState::new(
            std::array::from_fn(|role| {
                battle.actor(role).cloned().map(|mut actor| {
                    actor.stat_modifiers.active = [false; 8];
                    actor.cannot_evade = false;
                    actor.magic_sealed = false;
                    actor.item_sealed = false;
                    actor.sleep = false;
                    actor.chaos = false;
                    actor.double_damage = false;
                    actor.reflect = false;
                    actor.physical_barrier = false;
                    actor.magic_barrier = false;
                    actor.vitals.invulnerable = false;
                    actor.poison_immune = false;
                    actor
                })
            }),
            Opening::PartyReady,
            1,
            0,
        );
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let mut hud = PartyHud::new(&battle).unwrap();
            let mut context = imgui::Context::create();
            context.set_ini_filename(None);
            context.io_mut().display_size = size;
            context.fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
            for (now, visible) in [(4., true), (4., true), (4.125, true), (4.125, false)] {
                let battle = if visible { &battle } else { &cleared };
                hud.advance(battle, 0., now).unwrap();
                context.io_mut().delta_time = 10.;
                assert_eq!(skin.party(context.frame(), &hud, battle, [false; 5]), None);
                let draw = context.render();
                for (index, sprite) in skin.hud.statuses.iter().enumerate() {
                    let rect = party_hud::status_rect(1, index);
                    let positions = [
                        [rect[0], rect[1]],
                        [rect[2], rect[1]],
                        [rect[2], rect[3]],
                        [rect[0], rect[3]],
                    ]
                    .map(|pos| {
                        [
                            origin[0] + pos[0] as f32 * scale,
                            origin[1] + pos[1] as f32 * scale,
                        ]
                    });
                    let uv = bitmap_uv(
                        [sprite.width(), sprite.height()],
                        [(rect[2] - rect[0]) as f32, (rect[3] - rect[1]) as f32],
                    );
                    let uvs = [
                        [uv[0], uv[1]],
                        [uv[2], uv[1]],
                        [uv[2], uv[3]],
                        [uv[0], uv[3]],
                    ];
                    let mut matches = 0;
                    for list in draw.draw_lists() {
                        for command in list.commands() {
                            let imgui::DrawCmd::Elements { count, cmd_params } = command else {
                                continue;
                            };
                            if cmd_params.texture_id.id() != sprite.com_id() as usize {
                                continue;
                            }
                            matches += 1;
                            assert_eq!(count, 6);
                            let vertices: Vec<_> = [0, 1, 2, 5]
                                .into_iter()
                                .map(|offset| {
                                    list.vtx_buffer()[cmd_params.vtx_offset
                                        + list.idx_buffer()[cmd_params.idx_offset + offset]
                                            as usize]
                                })
                                .collect();
                            assert!(vertices.iter().map(|v| v.pos).eq(positions));
                            assert!(vertices.iter().map(|v| v.uv).eq(uvs));
                            assert!(
                                vertices
                                    .iter()
                                    .all(|v| v.col == hud.status_tint.to_le_bytes())
                            );
                        }
                    }
                    assert_eq!(matches, usize::from(visible), "status {index} at {size:?}");
                }
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_BATTLE_HUD_ORACLE from local original executable"]
    fn command_rectangles_and_disabled_art_match_original_widget_creation() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_BATTLE_HUD_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let buttons = native["buttons"].as_array().unwrap();
        assert_eq!(buttons.len(), COMMANDS.len() + 1);
        for ((name, rect), original) in COMMANDS.iter().zip(&buttons[1..]) {
            let path = original["prefix"].as_str().unwrap().replace('\\', "/");
            assert_eq!(path, format!("ui/combat/control/{name}"));
            let original_rect: Vec<_> = original["rect"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_i64().unwrap() as f32)
                .collect();
            assert_eq!(rect.as_slice(), original_rect);
            assert_eq!(
                original["disabled"].as_str().unwrap().replace('\\', "/"),
                format!("{path}3.tga"),
            );
        }
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_combat_ui_skin_loads_and_renders_party_hud_wheel_spells_and_results() {
        use crate::openpal3::{
            combat::{
                battle::{BattleState, PhysicalActor},
                party_hud::PartyHud,
                timeline::Opening,
            },
            scene::mechanism_tests::UnusedFactory,
            states::stats::{Attributes, Resources},
        };
        use radiance_scripting::services::texture_cache::ImguiTextureCache;

        struct Textures;
        impl TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }

        let assets = AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            GameType::PAL3A,
        );
        let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
        let uploader = SpriteUploader::new(&cache);
        let skin = BattleUiSkin::load(&assets, &uploader, Rc::new(RefCell::new(Textures)))
            .expect("PAL3A BattleUiSkin must load shipped combat UI artwork");

        // Verify PAL3A-specific artwork invariants without borrowing PAL3 assets or fabricating SwordBar.
        assert!(skin.game == GameType::PAL3A);
        assert!(skin.hud.sword.is_none());
        assert!(skin.magic_sword.is_none());
        assert_eq!(
            (skin.dialog_bubble.width(), skin.dialog_bubble.height()),
            (256, 128)
        );
        assert_eq!(skin.hud.panels[0].com_id(), skin.hud.panels[1].com_id());
        for sprite in &skin.portraits {
            assert_eq!((sprite.width(), sprite.height()), (64, 128));
        }
        for sprite in &skin.hud.names {
            assert_eq!((sprite.width(), sprite.height()), (32, 64));
        }
        assert_eq!(
            (
                skin.timeline.background.width(),
                skin.timeline.background.height()
            ),
            (512, 32)
        );
        for pal3a_marker in ["103", "105", "601", "b13"] {
            assert!(
                skin.timeline.markers.contains_key(pal3a_marker),
                "missing PAL3A timeline marker {pal3a_marker}"
            );
        }

        // Verify ImGui rendering of PAL3A party HUD, command wheel, spell panel, and spell banners.
        let mut actors = std::array::from_fn(|_| None);
        for slot in [0usize, 1, 2, 3, 5] {
            actors[slot] = Some(PhysicalActor::new(
                20,
                Attributes {
                    hp: 500,
                    qi: 100,
                    mp: 200,
                    speed: 5,
                    ..Default::default()
                },
                Resources {
                    hp: 420,
                    qi: 60,
                    mp: 150,
                },
            ));
        }
        let battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
        let mut hud = PartyHud::new(&battle).unwrap();
        hud.advance(&battle, 0.5, 0.0).unwrap();

        let gain_labels = crate::openpal3::combat::ending_gains::GainLabels::load(&assets)
            .expect("PAL3A GainLabels must load from lang.txt");
        assert_eq!(gain_labels.level_title(0, 12), "南宫煌 12 级");
        assert_eq!(gain_labels.level_title(4, 9), "雷元戈 9 级");
        assert!(
            crate::openpal3::combat::ending_rewards::RewardLabels::load(&assets).is_ok(),
            "PAL3A RewardLabels must load from lang.txt"
        );

        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800.0, 600.0];
        context.fonts().build_rgba32_texture();
        let ui = context.frame();
        let _ = skin.party(ui, &hud, &battle, [true; 5]);
        let controls = CommandButtons::default();
        ui.window("PAL3A wheel check")
            .position([10.0, 225.0], imgui::Condition::Always)
            .size([256.0, 256.0], imgui::Condition::Always)
            .build(|| {
                skin.commands(ui, [true; 9], 1.0, &controls);
            });
        ui.window("PAL3A spells check")
            .position([280.0, 225.0], imgui::Condition::Always)
            .size([249.0, 206.0], imgui::Condition::Always)
            .build(|| {
                skin.spell_panel(ui, 1.0, 0);
            });
        ui.window("PAL3A skills check")
            .position([535.0, 237.0], imgui::Condition::Always)
            .size([256.0, 256.0], imgui::Condition::Always)
            .build(|| {
                skin.skill_panel(ui, 1.0);
                skin.skill_selection(ui, 1.0, 0);
            });
        ui.window("PAL3A items check")
            .position([6.0, 278.0], imgui::Condition::Always)
            .size([249.0, 206.0], imgui::Condition::Always)
            .build(|| {
                skin.item_panel(ui, 1.0, 0);
                skin.spell_selection(ui, 1.0, 0);
            });
        skin.spell_names(ui, [Some(301), None]);
        let draw = context.render();
        assert!(draw.total_vtx_count > 0);
    }

    #[test]
    fn magic_sword_button_waits_for_release_and_resets_when_hidden_or_blocked() {
        let mut controls = CommandButtons::default();
        let mut mouse = super::super::spell_selection::SpellMouse::default();
        let mut triggers = Vec::new();
        for (frame, (down, state)) in [
            (false, 1),
            (true, 1),
            (true, 2),
            (false, 2),
            (false, 2),
            (false, 1),
        ]
        .into_iter()
        .enumerate()
        {
            if controls.update_magic_sword(
                true,
                true,
                mouse.update(down, 1000 + frame as u32 * 16),
                true,
            ) {
                triggers.push(frame);
            }
            assert_eq!(controls.magic_sword_state, state);
        }
        assert_eq!(triggers, [5]);
        assert_eq!(
            controls
                .audio
                .iter()
                .map(|cue| cue.name.as_str())
                .collect::<Vec<_>>(),
            ["wa001"]
        );

        // Blocked by overlapping wheel button (`permitted = false`) or hidden clears state.
        assert!(!controls.update_magic_sword(true, true, mouse.update(true, 1200), false));
        assert_eq!(controls.magic_sword_state, 0);
        assert!(!controls.update_magic_sword(false, true, mouse.update(false, 1216), true));
        assert_eq!(controls.magic_sword_state, 0);
    }
}
