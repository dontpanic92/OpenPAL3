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

/// Native PAL3A `0x5ebeb4..0x5ebec4` (`0x50cad0..0x50cb14`):
/// Five-Spirit Arena Element badge rect `(x=744, y=81, w=45, h=60)`.
pub(super) const FIVE_LINEUP_BADGE_RECT: [f32; 4] = [744., 81., 789., 141.];

/// Native PAL3A `0x50b63f..0x50b689`, `0x5ec2b4..0x5ec2bc`:
/// Five-Spirit Wheel (`五灵轮`, `wll.tga`) panel rect `(x=710, y=0, w=90, h=140)`.
pub(super) const FIVE_WHEEL_PANEL_RECT: [f32; 4] = [710., 0., 800., 140.];

/// Native PAL3A `0x513970..0x513b35`, `0x5ec2c0..0x5ec308`:
/// Five-Spirit Wheel petal button rects (`0x220..=0x224`, `wt4..wt0`) relative to `FIVE_WHEEL_PANEL_RECT`.
pub(super) const FIVE_WHEEL_PETAL_RECTS: [[f32; 4]; 5] = [
    [12., 0., 40., 45.],
    [22., 2., 54., 51.],
    [32., 12., 78., 58.],
    [43., 34., 89., 66.],
    [45., 52., 92., 81.],
];

/// Native PAL3A `0x513b4f..0x513b92`, `0x5ec30c..0x5ec318`:
/// Five-Spirit Wheel center Transform button (`0x225`, `bs`/`unbs.tga`) relative to `FIVE_WHEEL_PANEL_RECT`.
pub(super) const FIVE_WHEEL_TRANSFORM_RECT: [f32; 4] = [8., 45., 45., 84.];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FiveWheelAction {
    Petal(usize),
    Transform,
}

/// Native PAL3A `0x5ec31c..0x5ec320`: `ImbibeNimbus0..4.tga` orb size (`32 x 32`).
pub(super) const IMBIBE_ORB_SIZE: f32 = 32.0;

/// Native PAL3A `0x50e576..0x50ec60`: flying Five-Spirit absorption orb (`ImbibeNimbus0..4.tga`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ImbibeOrb {
    pub slot: usize,
    pub pos: [f32; 2],
    pub vel: [f32; 2],
    pub accel: f32,
}

impl ImbibeOrb {
    /// Native `0x50e7ec`: absolute 800×600 target rect for wheel petal `slot` (`0..=4`).
    pub(super) fn petal_rect(slot: usize) -> [f32; 4] {
        let [pl, pt, _, _] = FIVE_WHEEL_PANEL_RECT;
        let [l, t, r, b] = FIVE_WHEEL_PETAL_RECTS[slot.min(4)];
        [pl + l, pt + t, pl + r, pt + b]
    }

    /// Native `0x50e576..0x50e63a` & `0x4f2d52..0x4f2d83`:
    /// initializes unit velocity toward petal center with base acceleration `3.06`
    /// (`[0x55e5b0]`) and deterministic `0.1` (`[0x558678]`) spread for subsequent orbs.
    pub(super) fn spawn(slot: usize, start: [f32; 2], orb_index: usize) -> Self {
        let slot = slot.min(4);
        let [l, t, r, b] = Self::petal_rect(slot);
        let target = [(l + r) * 0.5, (t + b) * 0.5];
        let dx = target[0] - start[0];
        let dy = target[1] - start[1];
        let len = (dx * dx + dy * dy).sqrt();
        let vel = if len > f32::EPSILON {
            [dx / len, dy / len]
        } else {
            [1.0, 0.0]
        };
        let accel = if orb_index == 0 {
            3.06
        } else {
            let jitter = ((orb_index.wrapping_mul(7) % 20) as i32) - 10;
            3.06 + jitter as f32 * 0.1
        };
        Self {
            slot,
            pos: start,
            vel,
            accel,
        }
    }

    /// Native `0x50eae5..0x50ebd3` & `0x50e6cc`: advances orb position/velocity and
    /// returns `true` once its center enters the target petal rect or crosses its right edge.
    pub(super) fn step(&mut self, delta_sec: f32) -> bool {
        if !delta_sec.is_finite() || delta_sec <= 0.0 {
            return false;
        }
        let step_frames = delta_sec * 60.0;
        self.pos[0] += self.vel[0] * step_frames;
        self.pos[1] += self.vel[1] * step_frames;
        self.vel[0] += self.vel[0] * self.accel * delta_sec;
        self.vel[1] += self.vel[1] * self.accel * delta_sec;

        let [l, t, r, b] = Self::petal_rect(self.slot);
        let cx = self.pos[0] + (r - l) * 0.5;
        let cy = self.pos[1] + (b - t) * 0.5;
        (cx >= l && cx <= r && cy >= t && cy <= b) || cx > r
    }
}

struct FiveWheelArtwork {
    panel: ComRc<ISprite>,
    petals_disabled: [[ComRc<ISprite>; 3]; 5],
    petals_enabled: [[ComRc<ISprite>; 3]; 5],
    transform_disabled: ComRc<ISprite>,
    transform_enabled: [ComRc<ISprite>; 3],
    imbibe_orbs: [ComRc<ISprite>; 5],
}

struct SpellArtwork {
    panel: ComRc<ISprite>,
    skill_panel: ComRc<ISprite>,
    item_panel: ComRc<ISprite>,
    tabs: [[ComRc<ISprite>; 2]; 6],
    disabled_tabs: [Option<ComRc<ISprite>>; 5],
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
/// Native PAL3A `0x51218e..0x5121bf` (`0x5ec0fc..0x5ec108`): `49x16` at `(57, 31)` for 3-char names.
const AI_NAMEPLATE_RECT_PAL3A: [f32; 4] = [57., 31., 106., 47.];

pub(super) fn ai_nameplate_rect(game: GameType) -> [f32; 4] {
    if game == GameType::PAL3A {
        AI_NAMEPLATE_RECT_PAL3A
    } else {
        AI_NAMEPLATE_RECT
    }
}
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
/// Native PAL3A `0x5ec170..0x5ec1a0` formation slot rects (`1..=6`, each `40x38`) relative to `LINEUP_WINDOW_PANEL`.
pub(super) const LINEUP_SLOT_RECTS_PAL3A: [[f32; 4]; 6] = [
    [101., 188., 141., 226.],
    [43., 148., 83., 186.],
    [133., 87., 173., 125.],
    [62., 87., 102., 125.],
    [153., 148., 193., 186.],
    [100., 131., 140., 169.],
];

pub(super) fn lineup_slot_rects(game: GameType) -> &'static [[f32; 4]; 6] {
    if game == GameType::PAL3A {
        &LINEUP_SLOT_RECTS_PAL3A
    } else {
        &LINEUP_SLOT_RECTS
    }
}

/// Native PAL3 (`0x5702b0..0x5702dc`: 3 rows at y=57,94,132) vs PAL3A (`0x5ec1ac..0x5ec1f0`:
/// 2 heroine rows `yhwh`/`yhpx` at y=94,132, skipping the top row).
pub(super) fn protect_row_rect_index(game: GameType, row: usize) -> usize {
    if game == GameType::PAL3A {
        row + 1
    } else {
        row
    }
}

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

/// Native PAL3A `CCBControlWindow::HandleInput` (`0x50f405`) keyboard actions.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum CommandWheelKey {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Reset,
}

#[derive(Default)]
pub(super) struct CommandButtons {
    pub states: [usize; 9],
    pub focused: Option<usize>,
    pub magic_sword_state: usize,
    pub audio: Vec<super::audio_playback::AudioCue>,
}

impl CommandButtons {
    /// Native `CCBControlWindow::CanHandleMiddle` (`0x50f93e`): whether any middle
    /// column button (`attack=0`, `skill=1`, `item=3`) is enabled.
    fn can_handle_middle(enabled: [bool; 9]) -> bool {
        enabled[0] || enabled[1] || enabled[3]
    }

    fn first_enabled_in(enabled: [bool; 9], order: &[usize]) -> Option<usize> {
        order.iter().copied().find(|&idx| enabled[idx])
    }

    fn step_cycle(enabled: [bool; 9], start: usize, next: &[usize; 9]) -> Option<usize> {
        let mut cur = next[start];
        for _ in 0..9 {
            if enabled[cur] {
                return Some(cur);
            }
            cur = next[cur];
        }
        None
    }

    /// Native PAL3A `CCBControlWindow::HandleInput` (`0x50f405`), `KeyPressed` (`0x50f48b`),
    /// `DefaultKey` (`0x50f538`), and `MoveButtons` (`0x50f96d..0x50fe51`).
    pub(super) fn handle_key(&mut self, enabled: [bool; 9], key: CommandWheelKey) -> Option<usize> {
        const UP_NEXT: [usize; 9] = [2, 6, 8, 7, 5, 1, 2, 4, 3];
        const DOWN_NEXT: [usize; 9] = [4, 5, 6, 8, 7, 4, 1, 3, 2];

        match key {
            CommandWheelKey::Reset => {
                self.focused = if enabled[0] {
                    Some(0)
                } else {
                    Self::step_cycle(enabled, 0, &UP_NEXT)
                };
                None
            }
            CommandWheelKey::Confirm => {
                let current = self.focused.unwrap_or(0);
                if enabled[current] {
                    self.focused = None;
                    self.audio.push(super::audio_playback::AudioCue {
                        name: "wa001".into(),
                    });
                    Some(current)
                } else {
                    None
                }
            }
            CommandWheelKey::Up => {
                let current = self.focused.unwrap_or(0);
                self.focused = Self::step_cycle(enabled, current, &UP_NEXT);
                None
            }
            CommandWheelKey::Down => {
                let current = self.focused.unwrap_or(0);
                self.focused = Self::step_cycle(enabled, current, &DOWN_NEXT);
                None
            }
            CommandWheelKey::Left => {
                let current = self.focused.unwrap_or(0);
                if !Self::can_handle_middle(enabled) {
                    if enabled[current] {
                        self.focused = Some(current);
                    }
                    return None;
                }
                self.focused = match current {
                    0 => Self::first_enabled_in(enabled, &[1, 3, 0]),
                    1 => Self::first_enabled_in(enabled, &[3, 0, 1]),
                    3 => Self::first_enabled_in(enabled, &[0, 1, 3]),
                    5 | 6 => Self::first_enabled_in(enabled, &[1, 3, 0]),
                    _ => Self::first_enabled_in(enabled, &[0, 1, 3]),
                };
                None
            }
            CommandWheelKey::Right => {
                let current = self.focused.unwrap_or(0);
                if !Self::can_handle_middle(enabled) {
                    if enabled[current] {
                        self.focused = Some(current);
                    }
                    return None;
                }
                self.focused = match current {
                    0 => Self::first_enabled_in(enabled, &[3, 1, 0]),
                    3 => Self::first_enabled_in(enabled, &[1, 0, 3]),
                    1 => Self::first_enabled_in(enabled, &[0, 3, 1]),
                    7 | 8 => Self::first_enabled_in(enabled, &[3, 1, 0]),
                    _ => Self::first_enabled_in(enabled, &[0, 3, 1]),
                };
                None
            }
        }
    }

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
                    self.focused = None;
                    permitted = false;
                }
            }
        }
        if let Some(focused) = self.focused {
            if enabled[focused] && self.states[focused] == 0 {
                self.states[focused] = 1;
            } else if !enabled[focused] {
                self.focused = None;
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
    five_lineup_badges: Option<[[ComRc<ISprite>; 5]; 2]>,
    five_wheel: Option<FiveWheelArtwork>,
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
        // Native PAL3A `0x55e9cc..0x55e9f4`: element 1..=5 (Water, Fire, Wind, Thunder, Earth)
        // maps to `{w,e}_sx{0,1,3,2,4}.tga`.
        let five_lineup_badges = match game {
            GameType::PAL3A => Some([
                ["w_sx0", "w_sx1", "w_sx3", "w_sx2", "w_sx4"]
                    .into_iter()
                    .map(|name| load(&format!("control/{name}")))
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
                ["e_sx0", "e_sx1", "e_sx3", "e_sx2", "e_sx4"]
                    .into_iter()
                    .map(|name| load(&format!("control/{name}")))
                    .collect::<Result<Vec<_>>>()?
                    .try_into()
                    .ok()
                    .unwrap(),
            ]),
            GameType::PAL3 => None,
            _ => unreachable!(),
        };
        // Native PAL3A `0x513970..0x513c59` (`CBFiveWheelWindow`):
        // wheel panel `wll.tga`, petals `0x220..=0x224` (`wt{4-slot}{0..3}`, `unwt{4-slot}{0..3}`),
        // and center Transform button `0x225` (`bs{0..3}`, `unbs`).
        let five_wheel = match game {
            GameType::PAL3A => {
                let mut petals_disabled = Vec::with_capacity(5);
                let mut petals_enabled = Vec::with_capacity(5);
                for slot in 0..5 {
                    let asset_idx = 4 - slot;
                    petals_disabled.push([
                        load(&format!("control/unwt{asset_idx}0"))?,
                        load(&format!("control/unwt{asset_idx}1"))?,
                        load(&format!("control/unwt{asset_idx}2"))?,
                    ]);
                    petals_enabled.push([
                        load(&format!("control/wt{asset_idx}0"))?,
                        load(&format!("control/wt{asset_idx}1"))?,
                        load(&format!("control/wt{asset_idx}2"))?,
                    ]);
                }
                Some(FiveWheelArtwork {
                    panel: load("control/wll")?,
                    petals_disabled: petals_disabled.try_into().ok().unwrap(),
                    petals_enabled: petals_enabled.try_into().ok().unwrap(),
                    transform_disabled: load("control/unbs")?,
                    transform_enabled: [
                        load("control/bs0")?,
                        load("control/bs1")?,
                        load("control/bs2")?,
                    ],
                    imbibe_orbs: [
                        load("control/ImbibeNimbus0")?,
                        load("control/ImbibeNimbus1")?,
                        load("control/ImbibeNimbus2")?,
                        load("control/ImbibeNimbus3")?,
                        load("control/ImbibeNimbus4")?,
                    ],
                })
            }
            GameType::PAL3 => None,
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
        // Native PAL3A `0x55e8a8..0x55e8b8`: slot 0..4 maps to `w6, w2, w3, w4, w5`.
        let ai_name_files = match game {
            GameType::PAL3 => ["jingtian", "xuejian", "longkui", "zixuan", "changqing"],
            GameType::PAL3A => ["w6", "w2", "w3", "w4", "w5"],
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
                disabled_tabs: match game {
                    GameType::PAL3A => super::spell_selection::TABS[..5]
                        .iter()
                        .map(|name| Ok(Some(load(&format!("control/MagicList/un{name}0"))?)))
                        .collect::<Result<Vec<_>>>()?
                        .try_into()
                        .ok()
                        .unwrap(),
                    GameType::PAL3 => std::array::from_fn(|_| None),
                    _ => unreachable!(),
                },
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
            five_lineup_badges,
            five_wheel,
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
                    let banner = super::spell_name::banner_rect_for_game(self.game);
                    self.image(
                        ui,
                        &self.spell_names[side],
                        [
                            origin[0] + banner[0] as f32 * scale,
                            origin[1] + banner[1] as f32 * scale,
                            origin[0] + banner[2] as f32 * scale,
                            origin[1] + banner[3] as f32 * scale,
                        ],
                        [
                            (banner[2] - banner[0]) as f32,
                            (banner[3] - banner[1]) as f32,
                        ],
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
                    for (glyph, position) in super::spell_name::glyphs_for_game(self.game, text) {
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

    /// Native PAL3A `0x50e576..0x50ec60`: renders active `ImbibeNimbus0..4.tga` (`32x32`)
    /// flying spirit orbs in 800×600 UI space.
    pub(super) fn draw_imbibe_orbs(&self, ui: &imgui::Ui, orbs: &[ImbibeOrb]) {
        let Some(wheel) = &self.five_wheel else {
            return;
        };
        if orbs.is_empty() {
            return;
        }
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let draw_list = ui.get_foreground_draw_list();
        for orb in orbs {
            let sprite = &wheel.imbibe_orbs[orb.slot.min(4)];
            let Some(texture) = self
                .textures
                .borrow_mut()
                .resolve(i64::from(sprite.com_id()))
            else {
                continue;
            };
            let [x, y] = orb.pos;
            let uv = bitmap_uv(
                [sprite.width(), sprite.height()],
                [IMBIBE_ORB_SIZE, IMBIBE_ORB_SIZE],
            );
            draw_list
                .add_image(
                    texture,
                    [origin[0] + x * scale, origin[1] + y * scale],
                    [
                        origin[0] + (x + IMBIBE_ORB_SIZE) * scale,
                        origin[1] + (y + IMBIBE_ORB_SIZE) * scale,
                    ],
                )
                .uv_min([uv[0], uv[1]])
                .uv_max([uv[2], uv[3]])
                .col(u32::MAX)
                .build();
        }
    }

    pub(super) fn five_wheel(
        &self,
        ui: &imgui::Ui,
        stages: [u8; 5],
        transform_level: u8,
        interactive: bool,
        clicked: bool,
    ) -> Option<FiveWheelAction> {
        let Some(wheel) = &self.five_wheel else {
            return None;
        };
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return None;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let [pl, pt, pr, pb] = FIVE_WHEEL_PANEL_RECT;
        let screen = |rect: [f32; 4]| {
            [
                origin[0] + rect[0] * scale,
                origin[1] + rect[1] * scale,
                origin[0] + rect[2] * scale,
                origin[1] + rect[3] * scale,
            ]
        };
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        let mut action = None;
        let mut flags = imgui::WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS;
        if !interactive {
            flags |= imgui::WindowFlags::NO_INPUTS;
        }
        ui.window("PAL3A native five wheel")
            .flags(flags)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .scroll_bar(false)
            .focus_on_appearing(false)
            .bg_alpha(0.)
            .position(
                [origin[0] + pl * scale, origin[1] + pt * scale],
                imgui::Condition::Always,
            )
            .size(
                [(pr - pl) * scale, (pb - pt) * scale],
                imgui::Condition::Always,
            )
            .build(|| {
                self.image(
                    ui,
                    &wheel.panel,
                    screen(FIVE_WHEEL_PANEL_RECT),
                    [pr - pl, pb - pt],
                    u32::MAX,
                );
                let mouse = ui.io().mouse_pos;
                let mouse_down = ui.is_mouse_down(imgui::MouseButton::Left);
                for (slot, &[rl, rt, rr, rb]) in FIVE_WHEEL_PETAL_RECTS.iter().enumerate() {
                    let rect = screen([pl + rl, pt + rt, pl + rr, pt + rb]);
                    let enabled = interactive && stages[slot] >= 3;
                    let hovered = mouse[0] >= rect[0]
                        && mouse[0] <= rect[2]
                        && mouse[1] >= rect[1]
                        && mouse[1] <= rect[3];
                    let sprite = if enabled {
                        let state = if hovered && mouse_down {
                            2
                        } else if hovered {
                            1
                        } else {
                            0
                        };
                        if hovered && clicked {
                            action = Some(FiveWheelAction::Petal(slot));
                        }
                        &wheel.petals_enabled[slot][state]
                    } else {
                        &wheel.petals_disabled[slot][stages[slot].min(2) as usize]
                    };
                    self.image(ui, sprite, rect, [rr - rl, rb - rt], u32::MAX);
                }
                let [tl, tt, tr, tb] = FIVE_WHEEL_TRANSFORM_RECT;
                let rect = screen([pl + tl, pt + tt, pl + tr, pt + tb]);
                let transform_enabled = interactive && transform_level > 0;
                let hovered = mouse[0] >= rect[0]
                    && mouse[0] <= rect[2]
                    && mouse[1] >= rect[1]
                    && mouse[1] <= rect[3];
                let sprite = if transform_enabled {
                    let state = if hovered && mouse_down {
                        2
                    } else if hovered {
                        1
                    } else {
                        0
                    };
                    if hovered && clicked {
                        action = Some(FiveWheelAction::Transform);
                    }
                    &wheel.transform_enabled[state]
                } else {
                    &wheel.transform_disabled
                };
                self.image(ui, sprite, rect, [tr - tl, tb - tt], u32::MAX);
            });
        action
    }

    pub(super) fn five_lineup_badge(&self, ui: &imgui::Ui, element: u8, owner: u8) {
        let Some(badges) = &self.five_lineup_badges else {
            return;
        };
        if !(1..=5).contains(&element) || !(1..=2).contains(&owner) {
            return;
        }
        let sprite = &badges[(owner - 1) as usize][(element - 1) as usize];
        let [width, height] = ui.io().display_size;
        let scale = (width / 800.).min(height / 600.);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let origin = [(width - 800. * scale) / 2., (height - 600. * scale) / 2.];
        let [l, t, r, b] = FIVE_LINEUP_BADGE_RECT;
        let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        ui.window("PAL3A native five lineup badge")
            .flags(imgui::WindowFlags::NO_INPUTS)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .movable(false)
            .scroll_bar(false)
            .focus_on_appearing(false)
            .bg_alpha(0.)
            .position(
                [origin[0] + l * scale, origin[1] + t * scale],
                imgui::Condition::Always,
            )
            .size([(r - l) * scale, (b - t) * scale], imgui::Condition::Always)
            .build(|| {
                self.image(
                    ui,
                    sprite,
                    [
                        origin[0] + l * scale,
                        origin[1] + t * scale,
                        origin[0] + r * scale,
                        origin[1] + b * scale,
                    ],
                    [r - l, b - t],
                    u32::MAX,
                );
            });
    }

    pub(super) fn spell_tabs_input(
        &self,
        ui: &imgui::Ui,
        scale: f32,
        logical_click: bool,
        disabled_tab: Option<usize>,
    ) -> Option<usize> {
        let mut clicked = None;
        for (tab, name) in super::spell_selection::TABS.iter().enumerate() {
            let x = 40. + tab as f32 * 32.;
            ui.set_cursor_pos([x * scale, 27. * scale]);
            ui.invisible_button(format!("##spell-tab-{name}"), [32. * scale; 2]);
            if disabled_tab == Some(tab) {
                continue;
            }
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

    pub(super) fn spell_panel(
        &self,
        ui: &imgui::Ui,
        scale: f32,
        selected: usize,
        disabled_tab: Option<usize>,
    ) {
        let origin = ui.window_pos();
        let panel = super::spell_selection::panel_for_game(self.game);
        let size = [panel[2] - panel[0], panel[3] - panel[1]];
        self.image(
            ui,
            &self.spells.panel,
            [
                origin[0],
                origin[1],
                origin[0] + size[0] * scale,
                origin[1] + size[1] * scale,
            ],
            size,
            u32::MAX,
        );
        for tab in 0..super::spell_selection::TABS.len() {
            let x = 40. + tab as f32 * 32.;
            let sprite = if disabled_tab == Some(tab)
                && let Some(Some(disabled)) = self.spells.disabled_tabs.get(tab)
            {
                disabled
            } else {
                &self.spells.tabs[tab][usize::from(tab == selected)]
            };
            self.image(
                ui,
                sprite,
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
        let list = super::spell_selection::list_for_game(self.game);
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
        let list = super::spell_selection::list_for_game(self.game);
        self.list_selection(ui, scale, list, row);
    }

    pub(super) fn item_selection(&self, ui: &imgui::Ui, scale: f32, row: usize) {
        let list = super::spell_selection::item_list_for_game(self.game);
        self.list_selection(ui, scale, list, row);
    }

    fn list_selection(&self, ui: &imgui::Ui, scale: f32, list: [f32; 4], row: usize) {
        let origin = ui.window_pos();
        let rect = super::spell_selection::selection_rect_for_list(list, row);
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
        let panel = super::spell_selection::item_panel_for_game(self.game);
        let size = [panel[2] - panel[0], panel[3] - panel[1]];
        self.image(
            ui,
            &self.spells.item_panel,
            [
                origin[0],
                origin[1],
                origin[0] + size[0] * scale,
                origin[1] + size[1] * scale,
            ],
            size,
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

    pub(super) fn skill_scroll(&self, ui: &imgui::Ui, scale: f32, pieces: &[(usize, [i32; 4])]) {
        let origin = ui.window_pos();
        let list = super::spell_selection::skill_list_for_game(self.game);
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

    pub(super) fn skill_selection(&self, ui: &imgui::Ui, scale: f32, row: usize) {
        let list = super::spell_selection::skill_list_for_game(self.game);
        self.list_selection(ui, scale, list, row);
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
                    timeline_hud::background_rect_for_game(self.game),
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
                        let rect = party_hud::gauge_rect_for_game(self.game, slot, resource);
                        gauge_image(&self.hud.bars[0], rect);
                        gauge_image(&self.hud.bars[resource + 1], gauge.fill_rect(rect, false));
                        let [x, y] = party_hud::number_position_for_game(self.game, slot, resource);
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
            let nameplate_rect = ai_nameplate_rect(self.game);
            self.image(
                ui,
                nameplate,
                screen(nameplate_rect),
                [
                    nameplate_rect[2] - nameplate_rect[0],
                    nameplate_rect[3] - nameplate_rect[1],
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
        let slot_rects = lineup_slot_rects(self.game);
        let mut swap = None;
        let left_down = ui.is_mouse_down(imgui::MouseButton::Left);
        let left_pressed = ui.is_mouse_clicked(imgui::MouseButton::Left);
        let _ = input;
        if left_pressed && drag_role.is_none() {
            if let Some(sel) = *selected_role {
                if let Some((index, _)) = slot_rects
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
                    let rect = slot_rects[(formation - 1) as usize];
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
                let best_slot = slot_rects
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
            let rect = slot_rects[(formation - 1) as usize];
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
            let rect_index = protect_row_rect_index(self.game, row);
            let bar = PROTECT_BAR_RECTS[rect_index];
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
            let rect = PROTECT_BUTTON_RECTS[rect_index];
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
#[path = "ui_skin_tests.rs"]
mod tests;
