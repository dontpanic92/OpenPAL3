use std::collections::HashMap;

use fileformats::swd5::gui::GuiLayout;
use radiance::{
    input::Key,
    radiance::UiManager,
    rendering::Sprite,
    ui::{ImmediateUi, ImmediateWindowOptions, UiStyleColor},
};

use crate::GameType;

use super::{
    asset_loader::AssetLoader,
    prompt_text::{StoryPosition, draw_label, story_offset},
    save::{SWD5_SAVE_SLOT_COUNT, SaveSlotSummary, list_slots},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemUiMode {
    StartMenu,
    InGame,
    MainMenu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartSubPanel {
    None,
    Load,
    Config,
    Movie,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainMenuTab {
    Overview,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSubPanel {
    Save,
    Load,
    Config,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemUiAction {
    None,
    StartNewGame,
    PlayMovie(u32),
    SaveGame(usize),
    LoadGame(usize),
    ReturnToTitle,
    ExitApp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Confirmation {
    Overwrite(usize),
    Load(usize),
    ReturnToTitle,
    ExitApp,
}

impl Confirmation {
    fn action(self) -> SystemUiAction {
        match self {
            Self::Overwrite(slot) => SystemUiAction::SaveGame(slot),
            Self::Load(slot) => SystemUiAction::LoadGame(slot),
            Self::ReturnToTitle => SystemUiAction::ReturnToTitle,
            Self::ExitApp => SystemUiAction::ExitApp,
        }
    }

    fn message(self) -> String {
        match self {
            Self::Overwrite(slot) => format!("是否覆蓋存檔 {slot:02}？"),
            Self::Load(slot) => format!("是否讀取存檔 {slot:02}？"),
            Self::ReturnToTitle => "是否返回遊戲主畫面？".to_string(),
            Self::ExitApp => "是否離開遊戲？".to_string(),
        }
    }
}

#[derive(Debug, Default)]
struct SaveBrowser {
    scroll: usize,
    selected: usize,
}

impl SaveBrowser {
    fn navigate(&mut self, delta: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(SWD5_SAVE_SLOT_COUNT - 1);
        self.scroll = self
            .scroll
            .min(self.selected)
            .max(self.selected.saturating_sub(2));
    }

    fn scroll_to(&mut self, scroll: usize) {
        self.scroll = scroll.min(SWD5_SAVE_SLOT_COUNT - 3);
        self.selected = self.selected.clamp(self.scroll, self.scroll + 2);
    }

    fn scroll_by(&mut self, delta: isize) {
        self.scroll_to(self.scroll.saturating_add_signed(delta));
    }
}

fn slot_request(
    slot: usize,
    occupied: bool,
    saving: bool,
    in_game: bool,
) -> (SystemUiAction, Option<Confirmation>) {
    if !(1..=SWD5_SAVE_SLOT_COUNT).contains(&slot) {
        return (SystemUiAction::None, None);
    }
    match (saving, occupied, in_game) {
        (true, true, _) => (SystemUiAction::None, Some(Confirmation::Overwrite(slot))),
        (true, false, _) => (SystemUiAction::SaveGame(slot), None),
        (false, true, true) => (SystemUiAction::None, Some(Confirmation::Load(slot))),
        (false, true, false) => (SystemUiAction::LoadGame(slot), None),
        (false, false, _) => (SystemUiAction::None, None),
    }
}

fn finish_confirmation(pending: &mut Option<Confirmation>, accepted: bool) -> SystemUiAction {
    pending
        .take()
        .filter(|_| accepted)
        .map_or(SystemUiAction::None, Confirmation::action)
}

fn centered_confirmation_layout(mut layout: GuiLayout) -> GuiLayout {
    if let Some(rect) = layout.abs_rect("plnType1") {
        if let Some(panel) = layout.widgets.iter_mut().find(|w| w.name == "plnType1") {
            panel.x += (1024.0 - rect[2]) * 0.5 - rect[0];
            panel.y += (768.0 - rect[3]) * 0.5 - rect[1];
        }
    }
    layout
}

#[derive(Debug, Clone, Copy)]
struct StartMenuConfig {
    /// Selected option index for each of the 7 radio rows in `plnConfig`:
    /// 0: Screen mode (2), 1: Resolution (3), 2: Shadow (2),
    /// 3: Antialias/Effect (3), 4: Depth/Water (2),
    /// 5: Control mode (2), 6: Camera speed (3).
    radio: [usize; 7],
    texture_quality: f32,
    music_volume: f32,
    sound_volume: f32,
}

impl Default for StartMenuConfig {
    fn default() -> Self {
        Self {
            radio: [0, 1, 0, 1, 0, 0, 1],
            texture_quality: 1.0,
            music_volume: 0.85,
            sound_volume: 0.85,
        }
    }
}

pub struct Swd5SystemUi {
    mode: SystemUiMode,
    start_layout: Option<GuiLayout>,
    swdcf_opening_layout: Option<GuiLayout>,
    hud_layout: Option<GuiLayout>,
    legacy_prompt_layout: Option<GuiLayout>,
    main_bg_layout: Option<GuiLayout>,
    main_layout: Option<GuiLayout>,
    system_layout: Option<GuiLayout>,
    message_layout: Option<GuiLayout>,
    sprites: HashMap<i32, Option<Sprite>>,

    start_selected: usize,
    start_panel: StartSubPanel,
    start_intro_time: f32,
    cloud_scroll: f32,
    anim_time: f32,

    save_browser: SaveBrowser,
    save_slots: Vec<Option<SaveSlotSummary>>,
    confirmation: Option<Confirmation>,
    movie_scroll: usize,
    movie_selected: usize,

    minimap_open: bool,
    minimap_translucent: bool,

    main_tab: MainMenuTab,
    main_selected: usize,
    system_panel: SystemSubPanel,
    system_selected: usize,

    config: StartMenuConfig,
    config_snapshot: Option<StartMenuConfig>,
    status_toast: Option<(String, f32)>,
}

const START_BUTTONS: [&str; 5] = [
    "btnFunction0",
    "btnFunction1",
    "btnFunction2",
    "btnFunction3",
    "btnFunction4",
];
const SWDCF_START_BUTTONS: [(usize, &str); 4] = [
    (0, "讀取進度"),
    (1, "開始新遊戲"),
    (3, "環境設定"),
    (4, "離開遊戲"),
];

const START_DIVIDERS: [&str; 4] = [
    "picFunction0",
    "picFunction1",
    "picFunction2",
    "picFunction3",
];

const MAIN_BUTTONS: [&str; 7] = [
    "btnFunction0",
    "btnFunction1",
    "btnFunction2",
    "btnFunction3",
    "btnFunction4",
    "btnFunction5",
    "btnFunction6",
];

const SYSTEM_BUTTONS: [&str; 5] = [
    "btnFunction0",
    "btnFunction1",
    "btnFunction2",
    "btnFunction3",
    "btnFunction4",
];

/// Background clouds (`order = 4`) behind `picRootMask` (`order = 6`).
const START_BG_CLOUDS: [&str; 5] = [
    "picCloud0",
    "picCloud1",
    "picCloud2",
    "picCloud5",
    "picCloud7",
];

/// Foreground clouds (`order = 7`) in front of `picRootMask` (`order = 6`).
const START_FG_CLOUDS: [&str; 3] = ["picCloud3", "picCloud4", "picCloud6"];

const START_BIRDS: [&str; 10] = [
    "picBird0", "picBird1", "picBird2", "picBird3", "picBird4", "picBird5", "picBird6", "picBird7",
    "picBird8", "picBird9",
];

const START_FLOWERS: [&str; 10] = [
    "picFlower0",
    "picFlower1",
    "picFlower2",
    "picFlower3",
    "picFlower4",
    "picFlower5",
    "picFlower6",
    "picFlower7",
    "picFlower8",
    "picFlower9",
];

/// `(widget_name, reveal_delay_sec)` for staggered ink-calligraphy entrance.
const START_TITLE_PARTS: [(&str, f32); 11] = [
    ("picMainTitle_S0", 0.10),
    ("picMainTitle_S1", 0.28),
    ("picMainTitle_S2", 0.46),
    ("picMainTitle0", 0.10),
    ("picMainTitle1", 0.28),
    ("picMainTitle2", 0.46),
    ("picSubTitle0", 0.65),
    ("picSubTitle1", 0.77),
    ("picSubTitle2", 0.89),
    ("picSubTitle3", 1.01),
    ("picSubTitle4", 1.13),
];

/// Option counts for each of the 7 button rows in `plnConfig`.
const CONFIG_ROW_COUNTS: [usize; 7] = [2, 3, 2, 3, 2, 2, 3];

/// SWDHC Movie Gallery entries (`movie00.bik`..`movie15.bik`, titles from `Script/Maps.dat`).
const SWDHC_MOVIES: [(u32, &str); 16] = [
    (0, "楔子 漢旗舞兮羽飛揚"),
    (1, "第一回 流馬淵白衣現蹤"),
    (2, "第二回 木門道張郃歸天"),
    (3, "第三回 美天仙翩然舞洛水"),
    (4, "第四回 耶亞希拼生復弟仇"),
    (5, "第五回 葫蘆谷 仲達絕處逢生"),
    (6, "第六回 絕命巖 彊梧大義滅友"),
    (7, "第七回 萬仞淵夷娃救焉逢 上"),
    (8, "第八回 萬仞淵夷娃救焉逢 下"),
    (9, "第九回 五丈原飛羽刺孔明"),
    (10, "第十回 兄弟死鬥 銅雀力戰飛羽 上"),
    (11, "十一回 兄弟死鬥 銅雀力戰飛羽 下"),
    (12, "十二回 姊妹情深 橫艾苦阻赤衣"),
    (13, "尾聲 直到永恆"),
    (14, "幕落──蒼蒼青史濤無盡"),
    (15, "特別收錄"),
];

/// Party member portrait ATP IDs (`GuiMain_picMember0..`) fallback when
/// role-specific portraits are not yet mapped.
const DEFAULT_MEMBER_PORTRAIT_ID: i32 = 9080;

impl Swd5SystemUi {
    pub fn new(asset_loader: &AssetLoader) -> Self {
        let start_layout = asset_loader.load_gui_layout("StartMenu.txt").ok();
        let swdcf_opening_layout = if asset_loader.game() == GameType::SWDCF {
            match asset_loader.load_gui_layout("GuiOpening.txt") {
                Ok(layout) => Some(layout),
                Err(error) => {
                    log::warn!("Failed to load SWDCF title artwork layout: {error:#}");
                    None
                }
            }
        } else {
            None
        };
        let hud_layout = asset_loader.load_gui_layout("HUD.txt").ok();
        let legacy_prompt_layout = if hud_layout
            .as_ref()
            .is_some_and(|layout| layout.get("plnMainTalk").is_some())
        {
            None
        } else {
            match asset_loader.load_gui_layout("MainTalk.txt") {
                Ok(layout) => Some(layout),
                Err(error) => {
                    log::warn!("Failed to load SWD prompt layout: {error:#}");
                    None
                }
            }
        };
        let main_bg_layout = asset_loader.load_gui_layout("MainUIBackground.txt").ok();
        let main_layout = asset_loader.load_gui_layout("GuiMain.txt").ok();
        let system_layout = asset_loader.load_gui_layout("GuiSystem.txt").ok();
        let message_layout = asset_loader
            .load_gui_layout("MessageBox.txt")
            .ok()
            .map(centered_confirmation_layout);

        let mode = if start_layout.is_some() {
            SystemUiMode::StartMenu
        } else {
            SystemUiMode::InGame
        };

        Self {
            mode,
            start_layout,
            swdcf_opening_layout,
            hud_layout,
            legacy_prompt_layout,
            main_bg_layout,
            main_layout,
            system_layout,
            message_layout,
            sprites: HashMap::new(),
            start_selected: 1,
            start_panel: StartSubPanel::None,
            start_intro_time: 0.0,
            cloud_scroll: 0.0,
            anim_time: 0.0,
            save_browser: SaveBrowser::default(),
            save_slots: list_slots(asset_loader.game().app_name()),
            confirmation: None,
            movie_scroll: 0,
            movie_selected: 0,
            minimap_open: true,
            minimap_translucent: false,
            main_tab: MainMenuTab::Overview,
            main_selected: 0,
            system_panel: SystemSubPanel::Save,
            system_selected: 0,
            config: StartMenuConfig::default(),
            config_snapshot: None,
            status_toast: None,
        }
    }

    pub fn mode(&self) -> SystemUiMode {
        self.mode
    }

    pub fn music_volume(&self) -> f32 {
        self.config.music_volume
    }

    pub fn sound_volume(&self) -> f32 {
        self.config.sound_volume
    }

    pub fn set_mode(&mut self, mode: SystemUiMode) {
        self.mode = mode;
        self.confirmation = None;
        if mode == SystemUiMode::StartMenu {
            self.start_panel = StartSubPanel::None;
            self.start_selected = 1;
            self.start_intro_time = 0.0;
        } else if mode == SystemUiMode::MainMenu {
            self.main_tab = MainMenuTab::Overview;
            self.main_selected = 0;
        }
    }

    pub fn open_main_menu(&mut self) {
        if self.mode == SystemUiMode::InGame {
            self.set_mode(SystemUiMode::MainMenu);
        }
    }

    pub fn close_main_menu(&mut self) {
        if self.mode == SystemUiMode::MainMenu {
            self.set_mode(SystemUiMode::InGame);
        }
    }

    pub fn toggle_minimap(&mut self) {
        self.minimap_open = !self.minimap_open;
    }

    pub fn tick(&mut self, delta_sec: f32) {
        self.anim_time += delta_sec;
        if self.mode == SystemUiMode::StartMenu {
            self.start_intro_time += delta_sec;
        }
        self.cloud_scroll = (self.cloud_scroll + delta_sec * 16.0) % 10000.0;
        if let Some((_, ttl)) = self.status_toast.as_mut() {
            *ttl -= delta_sec;
            if *ttl <= 0.0 {
                self.status_toast = None;
            }
        }
    }

    pub fn show_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), 2.5));
    }

    pub fn refresh_save_slots(&mut self, asset_loader: &AssetLoader) {
        self.save_slots = list_slots(asset_loader.game().app_name());
    }

    pub fn draw_status(&self, ui: &UiManager) {
        if let Some((message, _)) = &self.status_toast {
            let display = ui.frame_input().viewport.size;
            let (origin, size) = calc_43_box(display);
            ui.with_immediate_window(
                "swd5_status",
                ImmediateWindowOptions::fullscreen_overlay(display).no_inputs(true),
                |imm| {
                    let text_size = imm.calc_text_size(message);
                    let pos = [
                        origin[0] + (size[0] - text_size[0]) * 0.5,
                        origin[1] + size[1] * 0.91,
                    ];
                    imm.draw_rect_filled(
                        [pos[0] - 12.0, pos[1] - 8.0],
                        [text_size[0] + 24.0, text_size[1] + 16.0],
                        [0.08, 0.06, 0.04, 0.88],
                    );
                    imm.draw_raw_text(pos, [0.98, 0.92, 0.72, 1.0], message);
                },
            );
        }
    }

    fn request_slot(&mut self, slot: usize, saving: bool) -> SystemUiAction {
        let occupied = self
            .save_slots
            .get(slot.wrapping_sub(1))
            .is_some_and(Option::is_some);
        let (action, confirmation) =
            slot_request(slot, occupied, saving, self.mode == SystemUiMode::MainMenu);
        self.confirmation = confirmation;
        if !saving && !occupied && (1..=SWD5_SAVE_SLOT_COUNT).contains(&slot) {
            self.show_toast(format!("存檔 {slot:02} 尚無紀錄"));
        }
        action
    }

    fn draw_confirmation(
        &mut self,
        ui: &UiManager,
        asset_loader: &AssetLoader,
        input: &dyn radiance::input::InputEngine,
    ) -> SystemUiAction {
        let Some(pending) = self.confirmation else {
            return SystemUiAction::None;
        };
        let (origin, size) = calc_43_box(ui.frame_input().viewport.size);
        let sx = size[0] / 1024.0;
        let sy = size[1] / 768.0;
        let mut accept = false;
        let mut cancel = input.get_key_state(Key::Escape).pressed();
        ui.with_immediate_window(
            "swd5_confirmation",
            ImmediateWindowOptions {
                position: Some(origin),
                size: Some(size),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: false,
                scroll_bar: false,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                imm.draw_rect_filled(origin, size, [0.0, 0.0, 0.0, 0.52]);
                let native = self.message_layout.as_ref().filter(|l| {
                    l.get("plnType1").is_some()
                        && l.get("btnOK").is_some()
                        && l.get("btnCancel").is_some()
                });
                let panel = native
                    .and_then(|l| l.abs_rect("plnType1"))
                    .unwrap_or([312., 284., 400., 180.]);
                if let Some(layout) = native {
                    draw_plane(
                        imm,
                        &mut self.sprites,
                        asset_loader,
                        layout,
                        "plnType1",
                        sx,
                        sy,
                        1.0,
                        [0., 0.],
                    );
                    accept = draw_sprite_button(
                        imm,
                        &mut self.sprites,
                        asset_loader,
                        layout,
                        "btnOK",
                        sx,
                        sy,
                        false,
                    )
                    .0;
                    cancel |= draw_sprite_button(
                        imm,
                        &mut self.sprites,
                        asset_loader,
                        layout,
                        "btnCancel",
                        sx,
                        sy,
                        false,
                    )
                    .0;
                } else {
                    imm.draw_rect_filled(
                        [origin[0] + panel[0] * sx, origin[1] + panel[1] * sy],
                        [panel[2] * sx, panel[3] * sy],
                        [0.14, 0.11, 0.08, 0.98],
                    );
                    imm.set_cursor_pos([(panel[0] + 70.) * sx, (panel[1] + 125.) * sy]);
                    accept = imm.button_with_size("確定##swd5_confirm", [100. * sx, 32. * sy]);
                    imm.set_cursor_pos([(panel[0] + 230.) * sx, (panel[1] + 125.) * sy]);
                    cancel |= imm.button_with_size("取消##swd5_cancel", [100. * sx, 32. * sy]);
                }
                let label = native.and_then(|layout| layout.get("lblType1_Message"));
                let text_rect = native
                    .and_then(|layout| layout.abs_rect("lblType1_Message"))
                    .unwrap_or([panel[0] + 24., panel[1] + 40., panel[2] - 48., 64.]);
                let text_color = label.map_or(
                    if native.is_some() {
                        [0.0, 0.0, 0.0, 1.0]
                    } else {
                        [0.96, 0.91, 0.78, 1.0]
                    },
                    |label| label.font_color_normal,
                );
                let text_size = label.map_or(18.0, |label| label.font_size) * sy;
                imm.set_window_font_scale(text_size / imm.current_font_size());
                let message = pending.message();
                let width = imm.calc_text_size(&message)[0];
                imm.set_cursor_pos([
                    text_rect[0] * sx + ((text_rect[2] * sx - width) * 0.5).max(0.0),
                    text_rect[1] * sy + ((text_rect[3] * sy - text_size) * 0.5).max(0.0),
                ]);
                imm.with_text_wrap_pos((text_rect[0] + text_rect[2]) * sx, || {
                    imm.text_colored(text_color, message);
                });
                imm.set_window_font_scale(1.0);
            },
        );
        accept |= input.get_key_state(Key::Enter).pressed()
            || input.get_key_state(Key::Space).pressed()
            || input.get_key_state(Key::GamePadSouth).pressed();
        if cancel {
            finish_confirmation(&mut self.confirmation, false)
        } else if accept {
            finish_confirmation(&mut self.confirmation, true)
        } else {
            SystemUiAction::None
        }
    }

    fn get_sprite<'a>(
        sprites: &'a mut HashMap<i32, Option<Sprite>>,
        asset_loader: &AssetLoader,
        id: i32,
    ) -> Option<&'a Sprite> {
        if id <= 0 {
            return None;
        }
        sprites
            .entry(id)
            .or_insert_with(|| asset_loader.load_story_pic(id).ok())
            .as_ref()
    }

    /// Render the Start Menu (`StartMenu.txt`) and handle keyboard/mouse input.
    pub fn draw_start_menu(
        &mut self,
        ui: &UiManager,
        asset_loader: &AssetLoader,
        input: &dyn radiance::input::InputEngine,
    ) -> SystemUiAction {
        let Some(layout) = self.start_layout.clone() else {
            return SystemUiAction::StartNewGame;
        };
        let swdcf = asset_loader.game() == GameType::SWDCF;

        let left =
            input.get_key_state(Key::Left).pressed() || input.get_key_state(Key::A).pressed();
        let right =
            input.get_key_state(Key::Right).pressed() || input.get_key_state(Key::D).pressed();
        let up = input.get_key_state(Key::Up).pressed() || input.get_key_state(Key::W).pressed();
        let down =
            input.get_key_state(Key::Down).pressed() || input.get_key_state(Key::S).pressed();
        let confirm = input.get_key_state(Key::Enter).pressed()
            || input.get_key_state(Key::Space).pressed()
            || input.get_key_state(Key::GamePadSouth).pressed();
        let cancel = input.get_key_state(Key::Escape).pressed();

        let modal_open = self.confirmation.is_some();
        let mut action = SystemUiAction::None;

        if !modal_open {
            match self.start_panel {
                StartSubPanel::None => {
                    if swdcf {
                        let count = SWDCF_START_BUTTONS.len();
                        let index = SWDCF_START_BUTTONS
                            .iter()
                            .position(|(id, _)| *id == self.start_selected)
                            .unwrap_or(1);
                        if up || left {
                            self.start_selected =
                                SWDCF_START_BUTTONS[(index + count - 1) % count].0;
                        } else if down || right {
                            self.start_selected = SWDCF_START_BUTTONS[(index + 1) % count].0;
                        }
                    } else if left {
                        self.start_selected =
                            (self.start_selected + START_BUTTONS.len() - 1) % START_BUTTONS.len();
                    } else if right {
                        self.start_selected = (self.start_selected + 1) % START_BUTTONS.len();
                    }
                }
                StartSubPanel::Load => {
                    if cancel {
                        self.start_panel = StartSubPanel::None;
                    }
                }
                StartSubPanel::Config => {
                    if cancel {
                        if let Some(snap) = self.config_snapshot.take() {
                            self.config = snap;
                        }
                        self.start_panel = StartSubPanel::None;
                    }
                }
                StartSubPanel::Movie => {
                    if cancel {
                        self.start_panel = StartSubPanel::None;
                    } else if up && self.movie_selected > 0 {
                        self.movie_selected -= 1;
                        if self.movie_selected < self.movie_scroll {
                            self.movie_scroll = self.movie_selected;
                        }
                    } else if down && self.movie_selected + 1 < SWDHC_MOVIES.len() {
                        self.movie_selected += 1;
                        if self.movie_selected >= self.movie_scroll + 3 {
                            self.movie_scroll = self.movie_selected - 2;
                        }
                    } else if confirm {
                        let (movie_id, _) = SWDHC_MOVIES[self.movie_selected];
                        return SystemUiAction::PlayMovie(movie_id);
                    }
                }
            }
        }

        let (origin, box_size) = calc_43_box(ui.frame_input().viewport.size);
        let sx = box_size[0] / 1024.0;
        let sy = box_size[1] / 768.0;

        let mut clicked_btn: Option<usize> = None;
        let mut close_subpanel = false;
        let mut revert_config = false;
        let mut play_movie_id: Option<u32> = None;
        let mut requested_slot = None;
        let root_at_start = self.start_panel == StartSubPanel::None;

        ui.with_immediate_window(
            "swdhc_start_menu",
            ImmediateWindowOptions {
                position: Some(origin),
                size: Some(box_size),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: true,
                window_bg: Some([0.02, 0.02, 0.03, 1.0]),
                scroll_bar: false,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                imm.with_disabled(modal_open, || {
                    if swdcf {
                        if let Some(opening) = &self.swdcf_opening_layout {
                            draw_plane(
                                imm,
                                &mut self.sprites,
                                asset_loader,
                                opening,
                                "plnRoot",
                                sx,
                                sy,
                                1.,
                                [0., 0.],
                            );
                        }
                    } else {
                        // order 0: Background sky/mountain ink-wash painting (9700)
                        draw_plane(
                            imm,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            "plnRoot",
                            sx,
                            sy,
                            1.0,
                            [0.0, 0.0],
                        );
                    }

                    // order 3: Drifting bird flocks across the distant horizon (picBird0..9)
                    for (idx, bird_name) in START_BIRDS.iter().enumerate() {
                        let speed = 22.0 + (idx % 4) as f32 * 5.0;
                        let span = 1480.0;
                        let raw_dx = (self.anim_time * speed) % span;
                        let base_x = layout.abs_rect(bird_name).map_or(600.0, |r| r[0]);
                        let mut x = base_x - raw_dx;
                        if x < -80.0 {
                            x += span;
                        }
                        let dy =
                            -raw_dx * 0.14 + (self.anim_time * 3.2 + idx as f32 * 1.1).sin() * 4.0;
                        draw_plane(
                            imm,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            bird_name,
                            sx,
                            sy,
                            0.82,
                            [x - base_x, dy],
                        );
                    }

                    // order 4: Background clouds behind picRootMask
                    for (idx, cloud_name) in START_BG_CLOUDS.iter().enumerate() {
                        let speed = 0.55 + (idx % 3) as f32 * 0.25;
                        let base_x = layout.abs_rect(cloud_name).map_or(0.0, |r| r[0]);
                        let span = 1560.0;
                        let x = ((base_x + self.cloud_scroll * speed + 360.0) % span) - 360.0;
                        draw_plane(
                            imm,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            cloud_name,
                            sx,
                            sy,
                            0.88,
                            [x - base_x, 0.0],
                        );
                    }

                    // order 6: Foreground mountain/frame mask (9701)
                    draw_plane(
                        imm,
                        &mut self.sprites,
                        asset_loader,
                        &layout,
                        "picRootMask",
                        sx,
                        sy,
                        1.0,
                        [0.0, 0.0],
                    );

                    // order 7: Foreground clouds drifting in front of picRootMask
                    for (idx, cloud_name) in START_FG_CLOUDS.iter().enumerate() {
                        let speed = 0.85 + (idx % 3) as f32 * 0.30;
                        let base_x = layout.abs_rect(cloud_name).map_or(0.0, |r| r[0]);
                        let span = 1560.0;
                        let x = ((base_x + self.cloud_scroll * speed + 360.0) % span) - 360.0;
                        draw_plane(
                            imm,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            cloud_name,
                            sx,
                            sy,
                            0.85,
                            [x - base_x, 0.0],
                        );
                    }

                    if self.start_panel == StartSubPanel::None && swdcf {
                        imm.set_cursor_pos([425. * sx, 245. * sy]);
                        imm.text("軒轅劍外傳：雲之遙");
                        for (row, (id, label)) in SWDCF_START_BUTTONS.into_iter().enumerate() {
                            imm.set_cursor_pos([412. * sx, (320. + 48. * row as f32) * sy]);
                            let clicked = if self.start_selected == id {
                                imm.with_style_color(
                                    UiStyleColor::Button,
                                    imm.style_color(UiStyleColor::ButtonHovered),
                                    || imm.button_with_size(label, [200. * sx, 38. * sy]),
                                )
                            } else {
                                imm.button_with_size(label, [200. * sx, 38. * sy])
                            };
                            if clicked {
                                clicked_btn = Some(id);
                            }
                            if imm.is_item_hovered() && imm.mouse_delta() != [0., 0.] {
                                self.start_selected = id;
                            }
                        }
                    } else if self.start_panel == StartSubPanel::None {
                        // order 8: 4 decorative vertical dividers + 5 vertical function buttons
                        let btn_alpha = ((self.start_intro_time - 0.35) / 0.55).clamp(0.0, 1.0);
                        for div_name in START_DIVIDERS {
                            draw_plane(
                                imm,
                                &mut self.sprites,
                                asset_loader,
                                &layout,
                                div_name,
                                sx,
                                sy,
                                btn_alpha,
                                [0.0, 0.0],
                            );
                        }
                        for (idx, btn_name) in START_BUTTONS.iter().enumerate() {
                            let selected = self.start_selected == idx;
                            let (clicked, hovered) = draw_sprite_button(
                                imm,
                                &mut self.sprites,
                                asset_loader,
                                &layout,
                                btn_name,
                                sx,
                                sy,
                                selected,
                            );
                            if hovered {
                                self.start_selected = idx;
                            }
                            if clicked {
                                clicked_btn = Some(idx);
                            }
                        }

                        // order 9/10: Staggered ink-calligraphy title reveal (漢之雲 + 軒轅劍外傳)
                        for (title_part, delay) in START_TITLE_PARTS {
                            let alpha = ((self.start_intro_time - delay) / 0.45).clamp(0.0, 1.0);
                            if alpha > 0.0 {
                                let slide_y = (1.0 - alpha) * -8.0;
                                draw_plane(
                                    imm,
                                    &mut self.sprites,
                                    asset_loader,
                                    &layout,
                                    title_part,
                                    sx,
                                    sy,
                                    alpha,
                                    [0.0, slide_y],
                                );
                            }
                        }
                    } else {
                        // order 9/10: Sub-panel header banner (picTitleBg + picTitle)
                        draw_plane(
                            imm,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            "picTitleBg",
                            sx,
                            sy,
                            1.0,
                            [0.0, 0.0],
                        );
                        let title_sprite_id = match self.start_panel {
                            StartSubPanel::Load => 8042,
                            StartSubPanel::Config => 8043,
                            StartSubPanel::Movie => 8044,
                            StartSubPanel::None => 8042,
                        };
                        draw_plane_with_override_forced(
                            imm,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            "picTitle",
                            title_sprite_id,
                            sx,
                            sy,
                        );

                        // order 15: Active native sub-panel (Load / Config / Movie)
                        match self.start_panel {
                            StartSubPanel::None => {}
                            StartSubPanel::Load => {
                                let (closed, slot) = draw_native_load_panel(
                                    imm,
                                    &mut self.sprites,
                                    asset_loader,
                                    &layout,
                                    sx,
                                    sy,
                                    &mut self.save_browser,
                                    &self.save_slots,
                                    input,
                                    !modal_open,
                                );
                                if closed {
                                    close_subpanel = true;
                                }
                                requested_slot = slot;
                            }
                            StartSubPanel::Config => {
                                let (done, cancelled) = draw_native_config_panel(
                                    imm,
                                    &mut self.sprites,
                                    asset_loader,
                                    &layout,
                                    sx,
                                    sy,
                                    &mut self.config,
                                    true,
                                );
                                self.minimap_open = self.config.radio[5] == 0;
                                if done {
                                    self.config_snapshot = None;
                                    self.show_toast("設定已套用");
                                    close_subpanel = true;
                                } else if cancelled {
                                    revert_config = true;
                                    close_subpanel = true;
                                }
                            }
                            StartSubPanel::Movie => {
                                let (closed, chosen_movie) = draw_native_movie_panel(
                                    imm,
                                    &mut self.sprites,
                                    asset_loader,
                                    &layout,
                                    sx,
                                    sy,
                                    &mut self.movie_scroll,
                                    &mut self.movie_selected,
                                );
                                if closed {
                                    close_subpanel = true;
                                }
                                if chosen_movie.is_some() {
                                    play_movie_id = chosen_movie;
                                }
                            }
                        }
                    }

                    // order 20: Foreground falling flower petals (picFlower0..9)
                    for (idx, flower_name) in START_FLOWERS.iter().enumerate() {
                        let fall_speed = 34.0 + (idx % 4) as f32 * 9.0;
                        let drift_speed = 26.0 + (idx % 3) as f32 * 8.0;
                        let Some(r) = layout.abs_rect(flower_name) else {
                            continue;
                        };
                        let t = self.anim_time + idx as f32 * 1.7;
                        let y = ((r[1] + t * fall_speed + 160.0) % 980.0) - 160.0;
                        let sway = (t * 1.8 + idx as f32).sin() * 14.0;
                        let x = ((r[0] - t * drift_speed + sway + 1200.0) % 1200.0) - 80.0;
                        draw_plane(
                            imm,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            flower_name,
                            sx,
                            sy,
                            0.85,
                            [x - r[0], y - r[1]],
                        );
                    }
                });
            },
        );

        if modal_open {
            return self.draw_confirmation(ui, asset_loader, input);
        }
        if let Some(slot) = requested_slot {
            action = self.request_slot(slot, false);
        }
        if revert_config {
            if let Some(snap) = self.config_snapshot.take() {
                self.config = snap;
            }
        }
        if close_subpanel {
            self.start_panel = StartSubPanel::None;
        }
        if let Some(movie_id) = play_movie_id {
            return SystemUiAction::PlayMovie(movie_id);
        }

        if root_at_start
            && self.start_panel == StartSubPanel::None
            && confirm
            && clicked_btn.is_none()
        {
            clicked_btn = Some(self.start_selected);
        }

        if let Some(idx) = clicked_btn {
            match idx {
                // StartMenu.txt left-to-right: 0=旧的回忆(Load), 1=新的篇章(New Game),
                // 2=动画欣赏(Movie), 3=环境设定(Config), 4=退出游戏(Exit).
                0 => {
                    self.refresh_save_slots(asset_loader);
                    self.start_panel = StartSubPanel::Load;
                }
                1 => {
                    self.mode = SystemUiMode::InGame;
                    action = SystemUiAction::StartNewGame;
                }
                2 => self.start_panel = StartSubPanel::Movie,
                3 => {
                    self.config_snapshot = Some(self.config);
                    self.start_panel = StartSubPanel::Config;
                }
                4 => self.confirmation = Some(Confirmation::ExitApp),
                _ => {}
            }
        }

        action
    }

    /// Render the free-roam HUD (`HUD.txt`): top-left minimap + top-right main menu button.
    pub fn draw_hud(
        &mut self,
        ui: &UiManager,
        asset_loader: &AssetLoader,
        map_id: i32,
        player_pos: Option<[f32; 3]>,
        player_yaw_deg: f32,
    ) {
        let Some(layout) = self.hud_layout.clone() else {
            return;
        };

        let (origin, box_size) = calc_43_box(ui.frame_input().viewport.size);
        let sx = box_size[0] / 1024.0;
        let sy = box_size[1] / 768.0;

        let mut open_menu = false;

        ui.with_immediate_window(
            "swdhc_hud",
            ImmediateWindowOptions {
                position: Some(origin),
                size: Some(box_size),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: false,
                window_bg: None,
                scroll_bar: false,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                // Top-right Main Menu button (btnMainMenu)
                if draw_sprite_button(
                    imm,
                    &mut self.sprites,
                    asset_loader,
                    &layout,
                    "btnMainMenu",
                    sx,
                    sy,
                    false,
                )
                .0
                {
                    open_menu = true;
                }

                // Top-left Minimap (plnSmallMap)
                if self.minimap_open {
                    let alpha = if self.minimap_translucent { 0.45 } else { 0.92 };
                    draw_plane(
                        imm,
                        &mut self.sprites,
                        asset_loader,
                        &layout,
                        "plnSmallMap",
                        sx,
                        sy,
                        alpha,
                        [0.0, 0.0],
                    );

                    // Paint compass/radar lines & player position marker inside plnPaintMap
                    if let Some(paint_r) = layout.abs_rect("plnPaintMap") {
                        let px0 = origin[0] + paint_r[0] * sx;
                        let py0 = origin[1] + paint_r[1] * sy;
                        let pw = paint_r[2] * sx;
                        let ph = paint_r[3] * sy;
                        let cx = px0 + pw * 0.5;
                        let cy = py0 + ph * 0.5;

                        // Subtle radar crosshair centered on player
                        let grid_col = [0.75, 0.80, 0.72, 0.22 * alpha];
                        imm.draw_line([px0 + 8.0, cy], [px0 + pw - 8.0, cy], grid_col, 1.0);
                        imm.draw_line([cx, py0 + 8.0], [cx, py0 + ph - 8.0], grid_col, 1.0);

                        // Facing direction indicator
                        let rad = player_yaw_deg.to_radians();
                        let dir_len = 14.0 * sx;
                        imm.draw_line(
                            [cx, cy],
                            [cx + rad.sin() * dir_len, cy - rad.cos() * dir_len],
                            [1.0, 0.90, 0.45, 0.85 * alpha],
                            2.0,
                        );
                    }

                    draw_plane(
                        imm,
                        &mut self.sprites,
                        asset_loader,
                        &layout,
                        "plnMainPoint",
                        sx,
                        sy,
                        alpha,
                        [0.0, 0.0],
                    );

                    draw_plane(
                        imm,
                        &mut self.sprites,
                        asset_loader,
                        &layout,
                        "plnMapFrame",
                        sx,
                        sy,
                        alpha,
                        [0.0, 0.0],
                    );

                    // Map name & coords caption tucked below the minimap frame
                    if let Some(map_name) = asset_loader.map_name(map_id) {
                        if let Some(sm_r) = layout.abs_rect("plnSmallMap") {
                            let label = if let Some(p) = player_pos {
                                format!("{map_name} ({:.0}, {:.0})", p[0], p[2])
                            } else {
                                map_name.to_string()
                            };
                            imm.set_cursor_pos([
                                (sm_r[0] + 10.0) * sx,
                                (sm_r[1] + sm_r[3] - 4.0) * sy,
                            ]);
                            imm.text_colored([0.96, 0.92, 0.78, 0.92], label);
                        }
                    }

                    if draw_sprite_button(
                        imm,
                        &mut self.sprites,
                        asset_loader,
                        &layout,
                        "btmVisible",
                        sx,
                        sy,
                        false,
                    )
                    .0
                    {
                        self.minimap_translucent = !self.minimap_translucent;
                    }
                    if draw_sprite_button(
                        imm,
                        &mut self.sprites,
                        asset_loader,
                        &layout,
                        "btmClose",
                        sx,
                        sy,
                        false,
                    )
                    .0
                    {
                        self.minimap_open = false;
                    }
                } else {
                    // Compact reopen button when minimap is collapsed
                    imm.set_cursor_pos([8.0 * sx, 8.0 * sy]);
                    if imm.with_style_color(UiStyleColor::Button, [0.10, 0.12, 0.18, 0.78], || {
                        imm.button_with_size("Map [M]##reopen_minimap", [78.0 * sx, 26.0 * sy])
                    }) {
                        self.minimap_open = true;
                    }
                }
            },
        );

        if open_menu {
            self.open_main_menu();
        }
    }

    pub(super) fn draw_talk_box(
        &mut self,
        ui: &UiManager,
        asset_loader: &AssetLoader,
        speaker: &str,
        text: &str,
    ) -> bool {
        let (layout, [panel, name, body, next]) = if let Some(layout) = &self.legacy_prompt_layout {
            (
                Some(layout),
                [
                    "plnTalkMain",
                    "lbTalkMainName",
                    "lbTalkMain",
                    "lbCgMainPage",
                ],
            )
        } else {
            (
                self.hud_layout.as_ref(),
                [
                    "plnMainTalk",
                    "lblMainTalk_Name",
                    "lblMainTalk_Text",
                    "picMainTalk_Next",
                ],
            )
        };
        layout.is_some_and(|layout| {
            draw_prompt_layer(
                ui,
                &mut self.sprites,
                asset_loader,
                layout,
                PromptLayer {
                    id: "talk_msg",
                    offset: [0.0; 2],
                    nodes: &[
                        (panel, None),
                        (name, Some(speaker)),
                        (body, Some(text)),
                        (next, None),
                    ],
                },
            )
        })
    }

    pub(super) fn draw_story_box(
        &mut self,
        imm: &ImmediateUi<'_>,
        asset_loader: &AssetLoader,
        text: &str,
        position: StoryPosition,
    ) {
        let (layout, panel, body, legacy) = if let Some(layout) = &self.legacy_prompt_layout {
            (layout, "lbTalkStory", "lbTalkStory", true)
        } else if let Some(layout) = &self.hud_layout {
            (layout, "plnStoryTalk", "lblStoryTalk_Text", false)
        } else {
            return;
        };
        let (Some(panel_rect), Some(canvas)) = (layout.abs_rect(panel), layout.canvas_size(panel))
        else {
            return;
        };
        paint_prompt_nodes(
            imm,
            &mut self.sprites,
            asset_loader,
            layout,
            canvas,
            story_offset(panel_rect, canvas, legacy, position),
            &[(body, Some(text))],
        );
    }

    pub(super) fn draw_mission_box(
        &mut self,
        ui: &UiManager,
        asset_loader: &AssetLoader,
        text: &str,
    ) -> bool {
        self.legacy_prompt_layout.as_ref().is_some_and(|layout| {
            draw_prompt_layer(
                ui,
                &mut self.sprites,
                asset_loader,
                layout,
                PromptLayer {
                    id: "mission_msg",
                    offset: [0.0; 2],
                    nodes: &[
                        ("plnMission", None),
                        ("lbMission", None),
                        ("meoMission", Some(text)),
                    ],
                },
            )
        })
    }

    /// Render the native SWDHC choice dialog (`HUD.txt` `plnSelection`).
    /// Returns `Some(chosen_answer_id)` if a choice was clicked, or `None`.
    pub fn draw_select_box(
        &mut self,
        ui: &UiManager,
        asset_loader: &AssetLoader,
        prompt: &str,
        choices: &[(i32, String)],
        selected: &mut usize,
    ) -> (bool, Option<i32>) {
        let Some(layout) = self.hud_layout.clone() else {
            return (false, None);
        };
        let Some(panel_r) = layout.abs_rect("plnSelection") else {
            return (false, None);
        };

        let (origin, box_size) = calc_43_box(ui.frame_input().viewport.size);
        let sx = box_size[0] / 1024.0;
        let sy = box_size[1] / 768.0;

        let row_h = 34.0_f32;
        let header_h = if prompt.is_empty() { 26.0 } else { 54.0 };
        let total_h = (header_h + choices.len().max(1) as f32 * row_h + 28.0).max(panel_r[3]);

        let mut chosen = None;

        ui.with_immediate_window(
            "select_msg",
            ImmediateWindowOptions {
                position: Some([origin[0] + panel_r[0] * sx, origin[1] + panel_r[1] * sy]),
                size: Some([panel_r[2] * sx, total_h * sy]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: false,
                window_bg: None,
                scroll_bar: false,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                // 3-slice vertical frame: top (8234), stretched center (8236), bottom (8235)
                let top_h = layout.get("picTopBorder").map_or(25.0, |w| w.height);
                let bot_h = layout.get("picBottomBorder").map_or(25.0, |w| w.height);
                let mid_h = (total_h - top_h - bot_h).max(16.0);

                if let Some(w) = layout.get("picCenterBorder") {
                    if let Some(sp) =
                        Self::get_sprite(&mut self.sprites, asset_loader, w.image_normal)
                    {
                        imm.set_cursor_pos([0.0, (top_h - 2.0) * sy]);
                        imm.image(
                            sp,
                            [panel_r[2] * sx, (mid_h + 4.0) * sy],
                            [0., 0.],
                            [1., 1.],
                            [1., 1., 1., 1.],
                        );
                    }
                }
                if let Some(w) = layout.get("picTopBorder") {
                    if let Some(sp) =
                        Self::get_sprite(&mut self.sprites, asset_loader, w.image_normal)
                    {
                        imm.set_cursor_pos([0.0, 0.0]);
                        imm.image(
                            sp,
                            [panel_r[2] * sx, top_h * sy],
                            [0., 0.],
                            [1., 1.],
                            [1., 1., 1., 1.],
                        );
                    }
                }
                if let Some(w) = layout.get("picBottomBorder") {
                    if let Some(sp) =
                        Self::get_sprite(&mut self.sprites, asset_loader, w.image_normal)
                    {
                        imm.set_cursor_pos([0.0, (total_h - bot_h) * sy]);
                        imm.image(
                            sp,
                            [panel_r[2] * sx, bot_h * sy],
                            [0., 0.],
                            [1., 1.],
                            [1., 1., 1., 1.],
                        );
                    }
                }

                if !prompt.is_empty() {
                    imm.set_cursor_pos([24.0 * sx, 22.0 * sy]);
                    imm.with_text_wrap_pos((panel_r[2] - 24.0) * sx, || {
                        imm.text_colored([1.0, 0.90, 0.52, 1.0], prompt);
                    });
                }

                let ans_bg_id = layout.get("picAnsBg").map_or(0, |w| w.image_normal);
                for (idx, (answer_id, label)) in choices.iter().enumerate() {
                    let y = header_h + idx as f32 * row_h;
                    let is_sel = idx == *selected;
                    if is_sel {
                        if let Some(sp) =
                            Self::get_sprite(&mut self.sprites, asset_loader, ans_bg_id)
                        {
                            imm.set_cursor_pos([16.0 * sx, (y - 3.0) * sy]);
                            imm.image(
                                sp,
                                [243.0 * sx, 31.0 * sy],
                                [0., 0.],
                                [1., 1.],
                                [1., 1., 1., 1.],
                            );
                        }
                    }

                    imm.set_cursor_pos([16.0 * sx, (y - 3.0) * sy]);
                    if imm
                        .invisible_button(
                            &format!("##select_choice_{idx}"),
                            [243.0 * sx, 31.0 * sy],
                        )
                        .clicked
                    {
                        chosen = Some(*answer_id);
                    }
                    if imm.is_item_hovered() {
                        *selected = idx;
                    }

                    imm.set_cursor_pos([28.0 * sx, (y + 3.0) * sy]);
                    let txt_col = if is_sel {
                        [1.0, 0.95, 0.65, 1.0]
                    } else {
                        [0.92, 0.92, 0.90, 1.0]
                    };
                    imm.text_colored(txt_col, label.as_str());
                }
            },
        );

        (true, chosen)
    }

    /// Render the in-game Main Menu (`MainUIBackground.txt` + `GuiMain.txt`)
    /// and its System submenu (`GuiSystem.txt`).
    pub fn draw_main_menu(
        &mut self,
        ui: &UiManager,
        asset_loader: &AssetLoader,
        input: &dyn radiance::input::InputEngine,
        fight_team: &[i32],
        gold: i32,
        _map_id: i32,
    ) -> SystemUiAction {
        let modal_open = self.confirmation.is_some();
        let cancel = input.get_key_state(Key::Escape).pressed();
        if cancel && !modal_open {
            match self.main_tab {
                MainMenuTab::Overview => {
                    self.mode = SystemUiMode::InGame;
                    return SystemUiAction::None;
                }
                MainMenuTab::System => {
                    if let Some(snapshot) = self.config_snapshot.take() {
                        self.config = snapshot;
                    }
                    self.main_tab = MainMenuTab::Overview;
                    return SystemUiAction::None;
                }
            }
        }

        let (origin, box_size) = calc_43_box(ui.frame_input().viewport.size);
        let sx = box_size[0] / 1024.0;
        let sy = box_size[1] / 768.0;

        let bg_layout = self.main_bg_layout.clone();
        let main_layout = self.main_layout.clone();
        let sys_layout = self.system_layout.clone();

        let mut action = SystemUiAction::None;
        let mut close_to_game = false;
        let mut back_to_overview = false;
        let mut open_system = false;
        let mut toast_msg: Option<String> = None;

        ui.with_immediate_window(
            "swdhc_main_menu",
            ImmediateWindowOptions {
                position: Some(origin),
                size: Some(box_size),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: true,
                window_bg: Some([0.04, 0.04, 0.06, 0.86]),
                scroll_bar: false,
                window_padding: Some([0., 0.]),
                window_border_size: Some(0.),
                ..Default::default()
            },
            |imm| {
                imm.with_disabled(modal_open, || {
                    // Shared MainUIBackground.txt (backdrop + gold display)
                    if let Some(ref bg) = bg_layout {
                        draw_plane(
                            imm,
                            &mut self.sprites,
                            asset_loader,
                            bg,
                            "plnRoot",
                            sx,
                            sy,
                            1.0,
                            [0.0, 0.0],
                        );
                        draw_plane(
                            imm,
                            &mut self.sprites,
                            asset_loader,
                            bg,
                            "picHaveGoldText",
                            sx,
                            sy,
                            1.0,
                            [0.0, 0.0],
                        );
                        if let Some(gr) = bg.abs_rect("plnGold") {
                            imm.set_cursor_pos([(gr[0] + 104.0) * sx, (gr[1] + 44.0) * sy]);
                            imm.text_colored([1.0, 0.90, 0.45, 1.0], format!("{gold}"));
                        }
                    }

                    match self.main_tab {
                        MainMenuTab::Overview => {
                            if let Some(ref layout) = main_layout {
                                draw_plane(
                                    imm,
                                    &mut self.sprites,
                                    asset_loader,
                                    layout,
                                    "plnTeam",
                                    sx,
                                    sy,
                                    1.0,
                                    [0.0, 0.0],
                                );

                                // Left 7 function buttons
                                for (idx, btn_name) in MAIN_BUTTONS.iter().enumerate() {
                                    let (clicked, hovered) = draw_sprite_button(
                                        imm,
                                        &mut self.sprites,
                                        asset_loader,
                                        layout,
                                        btn_name,
                                        sx,
                                        sy,
                                        self.main_selected == idx,
                                    );
                                    if hovered {
                                        self.main_selected = idx;
                                    }
                                    if clicked {
                                        if idx == 6 {
                                            open_system = true;
                                        } else {
                                            toast_msg = Some(format!(
                                                "Submenu tab #{} is not implemented yet.",
                                                idx + 1
                                            ));
                                        }
                                    }
                                }

                                // Party member cards (plnMember0..7)
                                for (slot, &_role_id) in fight_team.iter().take(8).enumerate() {
                                    let pic_name = format!("picMember{slot}");
                                    let lv_name = format!("picLvText{slot}");
                                    let exp_name = format!("picExpText{slot}");
                                    let hp_name = format!("progHp{slot}");
                                    let mp_name = format!("progMp{slot}");
                                    let exp_prog = format!("progExp{slot}");

                                    draw_plane_with_override(
                                        imm,
                                        &mut self.sprites,
                                        asset_loader,
                                        layout,
                                        &pic_name,
                                        DEFAULT_MEMBER_PORTRAIT_ID,
                                        sx,
                                        sy,
                                    );
                                    draw_plane(
                                        imm,
                                        &mut self.sprites,
                                        asset_loader,
                                        layout,
                                        &lv_name,
                                        sx,
                                        sy,
                                        1.0,
                                        [0.0, 0.0],
                                    );
                                    if let Some(lvr) = layout.abs_rect(&lv_name) {
                                        imm.set_cursor_pos([
                                            (lvr[0] + 38.0) * sx,
                                            (lvr[1] + 2.0) * sy,
                                        ]);
                                        imm.text_colored([1.0, 0.94, 0.72, 1.0], "1");
                                    }
                                    draw_plane(
                                        imm,
                                        &mut self.sprites,
                                        asset_loader,
                                        layout,
                                        &exp_name,
                                        sx,
                                        sy,
                                        1.0,
                                        [0.0, 0.0],
                                    );
                                    draw_progress(
                                        imm,
                                        &mut self.sprites,
                                        asset_loader,
                                        layout,
                                        &hp_name,
                                        sx,
                                        sy,
                                        1.0,
                                    );
                                    draw_progress(
                                        imm,
                                        &mut self.sprites,
                                        asset_loader,
                                        layout,
                                        &mp_name,
                                        sx,
                                        sy,
                                        1.0,
                                    );
                                    draw_progress(
                                        imm,
                                        &mut self.sprites,
                                        asset_loader,
                                        layout,
                                        &exp_prog,
                                        sx,
                                        sy,
                                        0.35,
                                    );
                                }

                                if draw_sprite_button(
                                    imm,
                                    &mut self.sprites,
                                    asset_loader,
                                    layout,
                                    "btnExit",
                                    sx,
                                    sy,
                                    false,
                                )
                                .0
                                {
                                    close_to_game = true;
                                }
                            }
                        }
                        MainMenuTab::System => {
                            if let Some(ref layout) = sys_layout {
                                draw_plane(
                                    imm,
                                    &mut self.sprites,
                                    asset_loader,
                                    layout,
                                    "picTitle_Bg",
                                    sx,
                                    sy,
                                    1.0,
                                    [0.0, 0.0],
                                );
                                draw_plane(
                                    imm,
                                    &mut self.sprites,
                                    asset_loader,
                                    layout,
                                    "picTitle_Title",
                                    sx,
                                    sy,
                                    1.0,
                                    [0.0, 0.0],
                                );
                                for (idx, btn_name) in SYSTEM_BUTTONS.iter().enumerate() {
                                    let (clicked, hovered) = draw_sprite_button(
                                        imm,
                                        &mut self.sprites,
                                        asset_loader,
                                        layout,
                                        btn_name,
                                        sx,
                                        sy,
                                        self.system_selected == idx,
                                    );
                                    if hovered {
                                        self.system_selected = idx;
                                    }
                                    if clicked {
                                        match idx {
                                            0 | 1 => {
                                                if let Some(snapshot) = self.config_snapshot.take()
                                                {
                                                    self.config = snapshot;
                                                }
                                                self.refresh_save_slots(asset_loader);
                                                self.system_panel = if idx == 0 {
                                                    SystemSubPanel::Save
                                                } else {
                                                    SystemSubPanel::Load
                                                };
                                            }
                                            2 => {
                                                if self.system_panel != SystemSubPanel::Config {
                                                    self.config_snapshot = Some(self.config);
                                                }
                                                self.system_panel = SystemSubPanel::Config;
                                            }
                                            3 => {
                                                self.confirmation =
                                                    Some(Confirmation::ReturnToTitle)
                                            }
                                            4 => self.confirmation = Some(Confirmation::ExitApp),
                                            _ => {}
                                        }
                                    }
                                }

                                draw_plane_with_override_forced(
                                    imm,
                                    &mut self.sprites,
                                    asset_loader,
                                    layout,
                                    "picSubTitle",
                                    match self.system_panel {
                                        SystemSubPanel::Save => 9242,
                                        SystemSubPanel::Load => 9245,
                                        SystemSubPanel::Config => 9248,
                                    },
                                    sx,
                                    sy,
                                );

                                match self.system_panel {
                                    SystemSubPanel::Save | SystemSubPanel::Load => {
                                        let (closed, slot) = draw_native_load_panel(
                                            imm,
                                            &mut self.sprites,
                                            asset_loader,
                                            layout,
                                            sx,
                                            sy,
                                            &mut self.save_browser,
                                            &self.save_slots,
                                            input,
                                            self.confirmation.is_none(),
                                        );
                                        if closed {
                                            back_to_overview = true;
                                        }
                                        if let Some(slot) = slot {
                                            action = self.request_slot(
                                                slot,
                                                self.system_panel == SystemSubPanel::Save,
                                            );
                                        }
                                    }
                                    SystemSubPanel::Config => {
                                        let (done, cancelled) = draw_native_config_panel(
                                            imm,
                                            &mut self.sprites,
                                            asset_loader,
                                            layout,
                                            sx,
                                            sy,
                                            &mut self.config,
                                            true,
                                        );
                                        if done {
                                            self.config_snapshot = Some(self.config);
                                            toast_msg = Some("設定已套用".to_string());
                                        } else if cancelled {
                                            if let Some(snapshot) = self.config_snapshot.take() {
                                                self.config = snapshot;
                                            }
                                            back_to_overview = true;
                                        }
                                    }
                                }

                                if draw_sprite_button(
                                    imm,
                                    &mut self.sprites,
                                    asset_loader,
                                    layout,
                                    "btnExit",
                                    sx,
                                    sy,
                                    false,
                                )
                                .0
                                {
                                    back_to_overview = true;
                                }
                            }
                        }
                    }
                });
            },
        );

        if modal_open {
            return self.draw_confirmation(ui, asset_loader, input);
        }
        if let Some(msg) = toast_msg {
            self.show_toast(msg);
        }
        if open_system {
            self.refresh_save_slots(asset_loader);
            self.main_tab = MainMenuTab::System;
            self.system_panel = SystemSubPanel::Save;
            self.system_selected = 0;
        }
        if back_to_overview {
            if let Some(snapshot) = self.config_snapshot.take() {
                self.config = snapshot;
            }
            self.main_tab = MainMenuTab::Overview;
        }
        if close_to_game {
            self.mode = SystemUiMode::InGame;
        }

        action
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_native_load_panel(
    ui: &ImmediateUi<'_>,
    sprites: &mut HashMap<i32, Option<Sprite>>,
    asset_loader: &AssetLoader,
    layout: &GuiLayout,
    sx: f32,
    sy: f32,
    browser: &mut SaveBrowser,
    slots: &[Option<SaveSlotSummary>],
    input: &dyn radiance::input::InputEngine,
    interactive: bool,
) -> (bool, Option<usize>) {
    draw_plane(
        ui,
        sprites,
        asset_loader,
        layout,
        "plnLoad",
        sx,
        sy,
        1.0,
        [0.0, 0.0],
    );
    let up = input.get_key_state(Key::Up).pressed() || input.get_key_state(Key::W).pressed();
    let down = input.get_key_state(Key::Down).pressed() || input.get_key_state(Key::S).pressed();
    if interactive {
        if ui.mouse_wheel() > 0.0 {
            browser.scroll_by(-1);
        } else if ui.mouse_wheel() < 0.0 {
            browser.scroll_by(1);
        }
        if up {
            browser.navigate(-1);
        } else if down {
            browser.navigate(1);
        }
    }

    if let Some(r) = layout.abs_rect("scroLoad") {
        let pos = [r[0] * sx, r[1] * sy];
        let width = r[2] * sx;
        let height = r[3] * sy;
        let button_h = width.min(height * 0.25);
        let thumb_h = (36.0 * sy).min((height - button_h * 2.0).max(0.0));
        let travel = (height - button_h * 2.0 - thumb_h).max(1.0);
        draw_sprite_at(ui, sprites, asset_loader, 8152, pos, [width, height]);
        draw_sprite_at(ui, sprites, asset_loader, 8155, pos, [width, button_h]);
        ui.set_cursor_pos(pos);
        if ui
            .invisible_button("##save_scroll_up", [width, button_h])
            .clicked
            && interactive
        {
            browser.scroll_by(-1);
        }
        let down_pos = [pos[0], pos[1] + height - button_h];
        draw_sprite_at(ui, sprites, asset_loader, 8154, down_pos, [width, button_h]);
        ui.set_cursor_pos(down_pos);
        if ui
            .invisible_button("##save_scroll_down", [width, button_h])
            .clicked
            && interactive
        {
            browser.scroll_by(1);
        }
        let track_pos = [pos[0], pos[1] + button_h];
        ui.set_cursor_pos(track_pos);
        ui.invisible_button("##save_scroll_track", [width, height - button_h * 2.0]);
        if interactive && ui.is_item_active() && ui.is_mouse_down() {
            let origin = ui.window_pos();
            let fraction = ((ui.mouse_pos()[1] - origin[1] - track_pos[1] - thumb_h * 0.5)
                / travel)
                .clamp(0.0, 1.0);
            browser.scroll_to((fraction * (SWD5_SAVE_SLOT_COUNT - 3) as f32).round() as usize);
        }
        let thumb_y =
            track_pos[1] + browser.scroll as f32 / (SWD5_SAVE_SLOT_COUNT - 3) as f32 * travel;
        draw_sprite_at(
            ui,
            sprites,
            asset_loader,
            8153,
            [pos[0], thumb_y],
            [width, thumb_h],
        );
    }

    let mut requested_slot = None;

    for row in 0..3 {
        let slot_idx = browser.scroll + row;
        if slot_idx >= SWD5_SAVE_SLOT_COUNT {
            break;
        }
        let slot_name = format!("plnLoad_Slot{row}");
        let cap_frame = format!("picLoad_ScreenCapture{row}_");
        let is_selected = browser.selected == slot_idx;

        draw_plane(
            ui,
            sprites,
            asset_loader,
            layout,
            &slot_name,
            sx,
            sy,
            1.0,
            [0.0, 0.0],
        );
        draw_plane(
            ui,
            sprites,
            asset_loader,
            layout,
            &cap_frame,
            sx,
            sy,
            1.0,
            [0.0, 0.0],
        );

        let fallback = layout
            .abs_rect("plnLoad")
            .unwrap_or([268., 118., 626., 500.]);
        let r = layout.abs_rect(&slot_name).unwrap_or([
            fallback[0] + 32.,
            fallback[1] + 32. + row as f32 * 144.,
            (fallback[2] - 86.).max(1.),
            132.,
        ]);
        {
            if is_selected {
                if let Some(hl_w) = layout.get("btnLoad_RowBg") {
                    if let Some(sp) =
                        Swd5SystemUi::get_sprite(sprites, asset_loader, hl_w.image_hover)
                    {
                        ui.set_cursor_pos([r[0] * sx, r[1] * sy]);
                        ui.image(
                            sp,
                            [r[2] * sx, r[3] * sy],
                            [0., 0.],
                            [1., 1.],
                            [1.0, 1.0, 1.0, 0.35],
                        );
                    }
                }
            }

            // Slot number
            ui.set_cursor_pos([(r[0] + 28.0) * sx, (r[1] + 64.0) * sy]);
            ui.text_colored([0.95, 0.85, 0.55, 1.0], format!("{:02}", slot_idx + 1));

            let text_x = r[0] + r[2].min(240.0);
            ui.set_cursor_pos([text_x * sx, (r[1] + 30.0) * sy]);
            if let Some(summary) = slots.get(slot_idx).and_then(Option::as_ref) {
                ui.text_colored([0.95, 0.93, 0.86, 1.0], &summary.map_name);
                ui.set_cursor_pos([text_x * sx, (r[1] + 60.0) * sy]);
                ui.text(format!("遊戲時間：{}", summary.formatted_play_time()));
                let team = summary
                    .fight_team
                    .iter()
                    .map(|&role_id| {
                        asset_loader
                            .load_role_name(role_id)
                            .unwrap_or_else(|| format!("#{role_id}"))
                    })
                    .collect::<Vec<_>>()
                    .join("、");
                ui.set_cursor_pos([text_x * sx, (r[1] + 86.0) * sy]);
                ui.with_text_wrap_pos((r[0] + r[2] - 8.0) * sx, || {
                    ui.text_wrapped(format!("隊伍：{team}"));
                });
            } else {
                ui.text_colored([0.78, 0.76, 0.70, 0.90], "（空白存檔）");
            }

            // Clickable row overlay
            ui.set_cursor_pos([r[0] * sx, r[1] * sy]);
            let clicked = ui
                .invisible_button(&format!("##start_load_slot_{row}"), [r[2] * sx, r[3] * sy])
                .clicked;
            if interactive && ui.is_item_hovered() && ui.mouse_delta() != [0.0, 0.0] {
                browser.selected = slot_idx;
            }
            if interactive && clicked {
                browser.selected = slot_idx;
                requested_slot = Some(slot_idx + 1);
            }
        }
    }

    if interactive
        && (input.get_key_state(Key::Enter).pressed()
            || input.get_key_state(Key::Space).pressed()
            || input.get_key_state(Key::GamePadSouth).pressed())
    {
        requested_slot = Some(browser.selected + 1);
    }

    let closed = draw_sprite_button(
        ui,
        sprites,
        asset_loader,
        layout,
        "btnLoad_ButtonCancel",
        sx,
        sy,
        false,
    )
    .0 && interactive;

    (closed, requested_slot)
}

struct PromptLayer<'a> {
    id: &'a str,
    offset: [f32; 2],
    nodes: &'a [(&'a str, Option<&'a str>)],
}

fn draw_prompt_layer(
    ui: &UiManager,
    sprites: &mut HashMap<i32, Option<Sprite>>,
    asset_loader: &AssetLoader,
    layout: &GuiLayout,
    layer: PromptLayer<'_>,
) -> bool {
    let Some((first, _)) = layer.nodes.first() else {
        return false;
    };
    let Some(canvas) = layout.canvas_size(first) else {
        return false;
    };
    let (origin, size) = calc_43_box(ui.frame_input().viewport.size);
    ui.with_immediate_window(
        layer.id,
        ImmediateWindowOptions {
            position: Some(origin),
            size: Some(size),
            movable: false,
            resizable: false,
            collapsible: false,
            title_bar: false,
            draw_background: false,
            scroll_bar: false,
            save_settings: false,
            no_focus_on_appearing: true,
            no_inputs: true,
            window_padding: Some([0., 0.]),
            ..Default::default()
        },
        |imm| {
            paint_prompt_nodes(
                imm,
                sprites,
                asset_loader,
                layout,
                canvas,
                layer.offset,
                layer.nodes,
            );
        },
    );
    true
}

#[allow(clippy::too_many_arguments)]
fn paint_prompt_nodes(
    imm: &ImmediateUi<'_>,
    sprites: &mut HashMap<i32, Option<Sprite>>,
    asset_loader: &AssetLoader,
    layout: &GuiLayout,
    canvas: [f32; 2],
    offset: [f32; 2],
    nodes: &[(&str, Option<&str>)],
) {
    let (origin, size) = calc_43_box(imm.display_size());
    let [sx, sy] = [size[0] / canvas[0], size[1] / canvas[1]];
    for &(name, override_text) in nodes {
        let (Some(widget), Some([x, y, w, h])) = (layout.get(name), layout.abs_rect(name)) else {
            continue;
        };
        let rect @ [x, y, w, h] = [
            origin[0] + (x + offset[0]) * sx,
            origin[1] + (y + offset[1]) * sy,
            w * sx,
            h * sy,
        ];
        if widget.image_normal > 0 {
            if let Some(sprite) =
                Swd5SystemUi::get_sprite(sprites, asset_loader, widget.image_normal)
            {
                imm.draw_sprite(sprite, [x, y], [w, h], [0., 0.], [1., 1.], [1., 1., 1., 1.]);
            }
        }
        let text = override_text.unwrap_or(&widget.label_text);
        if !text.is_empty() {
            draw_label(imm, widget, rect, sy, text);
        }
    }
}

fn draw_sprite_at(
    ui: &ImmediateUi<'_>,
    sprites: &mut HashMap<i32, Option<Sprite>>,
    asset_loader: &AssetLoader,
    id: i32,
    pos: [f32; 2],
    size: [f32; 2],
) {
    if let Some(sprite) = Swd5SystemUi::get_sprite(sprites, asset_loader, id) {
        ui.set_cursor_pos(pos);
        ui.image(sprite, size, [0., 0.], [1., 1.], [1., 1., 1., 1.]);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_native_config_panel(
    ui: &ImmediateUi<'_>,
    sprites: &mut HashMap<i32, Option<Sprite>>,
    asset_loader: &AssetLoader,
    layout: &GuiLayout,
    sx: f32,
    sy: f32,
    config: &mut StartMenuConfig,
    show_footer_buttons: bool,
) -> (bool, bool) {
    draw_plane(
        ui,
        sprites,
        asset_loader,
        layout,
        "plnConfig",
        sx,
        sy,
        1.0,
        [0.0, 0.0],
    );

    for name in [
        "picConfig_Title0",
        "picConfig_Title1",
        "picConfig_Title2",
        "picConfig_Plane0_Text",
        "picConfig_Plane1_Text",
        "picConfig_Plane2_Text",
        "picConfig_1610Text",
    ] {
        draw_plane(
            ui,
            sprites,
            asset_loader,
            layout,
            name,
            sx,
            sy,
            1.0,
            [0.0, 0.0],
        );
    }

    // 7 native radio-button rows (picConfig_Button{row}_{col} + btnConfig_Button{row}_{col})
    for (row, &count) in CONFIG_ROW_COUNTS.iter().enumerate() {
        for col in 0..count {
            let bg_name = format!("picConfig_Button{row}_{col}");
            let btn_name = format!("btnConfig_Button{row}_{col}");
            draw_plane(
                ui,
                sprites,
                asset_loader,
                layout,
                &bg_name,
                sx,
                sy,
                1.0,
                [0.0, 0.0],
            );
            let is_active = config.radio[row] == col;
            let (clicked, _) = draw_sprite_button(
                ui,
                sprites,
                asset_loader,
                layout,
                &btn_name,
                sx,
                sy,
                is_active,
            );
            if clicked {
                config.radio[row] = col;
            }
        }
    }

    // 3 native slider bars: Texture quality, Music volume, Sound volume
    draw_native_config_slider(
        ui,
        sprites,
        asset_loader,
        layout,
        "plnConfig_Texture",
        "progConfig_Texture",
        sx,
        sy,
        &mut config.texture_quality,
    );
    draw_native_config_slider(
        ui,
        sprites,
        asset_loader,
        layout,
        "plnConfig_Music",
        "progConfig_Music",
        sx,
        sy,
        &mut config.music_volume,
    );
    draw_native_config_slider(
        ui,
        sprites,
        asset_loader,
        layout,
        "plnConfig_Sound",
        "progConfig_Sound",
        sx,
        sy,
        &mut config.sound_volume,
    );

    if show_footer_buttons {
        let done = draw_sprite_button(
            ui,
            sprites,
            asset_loader,
            layout,
            "btnConfig_ButtonDone",
            sx,
            sy,
            false,
        )
        .0;
        let cancel = draw_sprite_button(
            ui,
            sprites,
            asset_loader,
            layout,
            "btnConfig_ButtonCancel",
            sx,
            sy,
            false,
        )
        .0;
        (done, cancel)
    } else {
        (false, false)
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_native_config_slider(
    ui: &ImmediateUi<'_>,
    sprites: &mut HashMap<i32, Option<Sprite>>,
    asset_loader: &AssetLoader,
    layout: &GuiLayout,
    track_widget: &str,
    prog_widget: &str,
    sx: f32,
    sy: f32,
    value: &mut f32,
) {
    draw_plane(
        ui,
        sprites,
        asset_loader,
        layout,
        track_widget,
        sx,
        sy,
        1.0,
        [0.0, 0.0],
    );
    draw_progress(
        ui,
        sprites,
        asset_loader,
        layout,
        prog_widget,
        sx,
        sy,
        *value,
    );

    if let Some(r) = layout.abs_rect(prog_widget) {
        let w = (r[2] * sx).max(1.0);
        let h = (r[3] * sy).max(1.0);
        ui.set_cursor_pos([r[0] * sx, r[1] * sy]);
        let screen_pos = ui.cursor_screen_pos();
        let _ = ui.invisible_button(&format!("##slider_{prog_widget}"), [w, h]);
        if ui.is_item_active() || (ui.is_item_hovered() && ui.is_mouse_clicked()) {
            let mouse_x = ui.mouse_pos()[0];
            *value = ((mouse_x - screen_pos[0]) / w).clamp(0.0, 1.0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_native_movie_panel(
    ui: &ImmediateUi<'_>,
    sprites: &mut HashMap<i32, Option<Sprite>>,
    asset_loader: &AssetLoader,
    layout: &GuiLayout,
    sx: f32,
    sy: f32,
    scroll: &mut usize,
    selected: &mut usize,
) -> (bool, Option<u32>) {
    draw_plane(
        ui,
        sprites,
        asset_loader,
        layout,
        "plnAnimation",
        sx,
        sy,
        1.0,
        [0.0, 0.0],
    );
    draw_plane(
        ui,
        sprites,
        asset_loader,
        layout,
        "scroAnimation",
        sx,
        sy,
        1.0,
        [0.0, 0.0],
    );

    let wheel = ui.mouse_wheel();
    if wheel > 0.0 && *scroll > 0 {
        *scroll -= 1;
    } else if wheel < 0.0 && *scroll + 3 < SWDHC_MOVIES.len() {
        *scroll += 1;
    }

    let mut chosen_movie: Option<u32> = None;

    for row in 0..3 {
        let movie_idx = *scroll + row;
        let Some(&(movie_id, title)) = SWDHC_MOVIES.get(movie_idx) else {
            break;
        };
        let slot_name = format!("plnAnimation_Slot{row}");
        let is_selected = *selected == movie_idx;

        draw_plane(
            ui,
            sprites,
            asset_loader,
            layout,
            &slot_name,
            sx,
            sy,
            1.0,
            [0.0, 0.0],
        );

        if let Some(r) = layout.abs_rect(&slot_name) {
            if is_selected {
                if let Some(hl_w) = layout.get("btnAnimation_RowBg") {
                    if let Some(sp) =
                        Swd5SystemUi::get_sprite(sprites, asset_loader, hl_w.image_hover)
                    {
                        ui.set_cursor_pos([r[0] * sx, r[1] * sy]);
                        ui.image(
                            sp,
                            [r[2] * sx, r[3] * sy],
                            [0., 0.],
                            [1., 1.],
                            [1.0, 1.0, 1.0, 0.35],
                        );
                    }
                }
            }

            // Movie index
            ui.set_cursor_pos([(r[0] + 28.0) * sx, (r[1] + 80.0) * sy]);
            ui.text_colored([0.95, 0.85, 0.55, 1.0], format!("{:02}", movie_idx + 1));

            // Movie filename badge inside thumbnail box
            ui.set_cursor_pos([(r[0] + 150.0) * sx, (r[1] + 82.0) * sy]);
            ui.text_colored(
                [0.75, 0.82, 0.90, 0.85],
                format!("movie{:02}.bik", movie_id),
            );

            // Movie title at lblAnimation_Name{row}
            ui.set_cursor_pos([(r[0] + 330.0) * sx, (r[1] + 140.0) * sy]);
            ui.text_colored(
                if is_selected {
                    [1.0, 0.96, 0.72, 1.0]
                } else {
                    [0.92, 0.90, 0.84, 1.0]
                },
                title,
            );

            // Clickable row overlay
            ui.set_cursor_pos([r[0] * sx, r[1] * sy]);
            let clicked = ui
                .invisible_button(&format!("##start_movie_slot_{row}"), [r[2] * sx, r[3] * sy])
                .clicked;
            if ui.is_item_hovered() {
                *selected = movie_idx;
            }
            if clicked {
                *selected = movie_idx;
                chosen_movie = Some(movie_id);
            }
        }
    }

    let closed = draw_sprite_button(
        ui,
        sprites,
        asset_loader,
        layout,
        "btnAnimation_ButtonCancel",
        sx,
        sy,
        false,
    )
    .0;

    (closed, chosen_movie)
}

#[allow(clippy::too_many_arguments)]
fn draw_plane(
    ui: &ImmediateUi<'_>,
    sprites: &mut HashMap<i32, Option<Sprite>>,
    asset_loader: &AssetLoader,
    layout: &GuiLayout,
    widget_name: &str,
    sx: f32,
    sy: f32,
    alpha_mul: f32,
    offset: [f32; 2],
) {
    let Some(w) = layout.get(widget_name) else {
        return;
    };
    let Some(r) = layout.abs_rect(widget_name) else {
        return;
    };
    if w.image_normal <= 0 {
        return;
    }
    let Some(sp) = Swd5SystemUi::get_sprite(sprites, asset_loader, w.image_normal) else {
        return;
    };
    let tint = [w.color[0], w.color[1], w.color[2], w.color[3] * alpha_mul];
    ui.set_cursor_pos([(r[0] + offset[0]) * sx, (r[1] + offset[1]) * sy]);
    ui.image(sp, [r[2] * sx, r[3] * sy], [0., 0.], [1., 1.], tint);
}

#[allow(clippy::too_many_arguments)]
fn draw_plane_with_override_forced(
    ui: &ImmediateUi<'_>,
    sprites: &mut HashMap<i32, Option<Sprite>>,
    asset_loader: &AssetLoader,
    layout: &GuiLayout,
    widget_name: &str,
    sprite_id: i32,
    sx: f32,
    sy: f32,
) {
    let Some(w) = layout.get(widget_name) else {
        return;
    };
    let Some(r) = layout.abs_rect(widget_name) else {
        return;
    };
    let Some(sp) = Swd5SystemUi::get_sprite(sprites, asset_loader, sprite_id) else {
        return;
    };
    ui.set_cursor_pos([r[0] * sx, r[1] * sy]);
    ui.image(sp, [r[2] * sx, r[3] * sy], [0., 0.], [1., 1.], w.color);
}

#[allow(clippy::too_many_arguments)]
fn draw_plane_with_override(
    ui: &ImmediateUi<'_>,
    sprites: &mut HashMap<i32, Option<Sprite>>,
    asset_loader: &AssetLoader,
    layout: &GuiLayout,
    widget_name: &str,
    fallback_sprite_id: i32,
    sx: f32,
    sy: f32,
) {
    let Some(w) = layout.get(widget_name) else {
        return;
    };
    let Some(r) = layout.abs_rect(widget_name) else {
        return;
    };
    let sprite_id = if w.image_normal > 0 {
        w.image_normal
    } else {
        fallback_sprite_id
    };
    let Some(sp) = Swd5SystemUi::get_sprite(sprites, asset_loader, sprite_id) else {
        return;
    };
    ui.set_cursor_pos([r[0] * sx, r[1] * sy]);
    ui.image(sp, [r[2] * sx, r[3] * sy], [0., 0.], [1., 1.], w.color);
}

fn draw_progress(
    ui: &ImmediateUi<'_>,
    sprites: &mut HashMap<i32, Option<Sprite>>,
    asset_loader: &AssetLoader,
    layout: &GuiLayout,
    widget_name: &str,
    sx: f32,
    sy: f32,
    fraction: f32,
) {
    let Some(w) = layout.get(widget_name) else {
        return;
    };
    let Some(r) = layout.abs_rect(widget_name) else {
        return;
    };
    let sprite_id = if w.bar_image > 0 {
        w.bar_image
    } else {
        w.image_normal
    };
    if sprite_id <= 0 {
        return;
    }
    let Some(sp) = Swd5SystemUi::get_sprite(sprites, asset_loader, sprite_id) else {
        return;
    };
    let frac = fraction.clamp(0.0, 1.0);
    if frac <= 0.0 {
        return;
    }
    ui.set_cursor_pos([r[0] * sx, r[1] * sy]);
    ui.image(
        sp,
        [r[2] * frac * sx, r[3] * sy],
        [0., 0.],
        [frac, 1.0],
        [1., 1., 1., 1.],
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_sprite_button(
    ui: &ImmediateUi<'_>,
    sprites: &mut HashMap<i32, Option<Sprite>>,
    asset_loader: &AssetLoader,
    layout: &GuiLayout,
    widget_name: &str,
    sx: f32,
    sy: f32,
    highlighted: bool,
) -> (bool, bool) {
    let Some(w) = layout.get(widget_name) else {
        return (false, false);
    };
    let Some(r) = layout.abs_rect(widget_name) else {
        return (false, false);
    };
    let pos = [r[0] * sx, r[1] * sy];
    let size = [r[2] * sx, r[3] * sy];

    ui.set_cursor_pos(pos);
    let clicked = ui
        .invisible_button(&format!("##{widget_name}"), size)
        .clicked;
    let hovered = ui.is_item_hovered();
    let active = ui.is_item_active();

    let sprite_id = if active && w.image_press > 0 {
        w.image_press
    } else if (hovered || highlighted) && w.image_hover > 0 {
        w.image_hover
    } else {
        w.image_normal
    };

    if let Some(sp) = Swd5SystemUi::get_sprite(sprites, asset_loader, sprite_id) {
        ui.set_cursor_pos(pos);
        ui.image(sp, size, [0., 0.], [1., 1.], w.color);
    }

    (clicked, hovered)
}

pub fn calc_43_box(window_size: [f32; 2]) -> ([f32; 2], [f32; 2]) {
    let ratio = 4. / 3.;
    let (start, size) = if window_size[0] / window_size[1] > ratio {
        let width = window_size[1] * ratio;
        let height = window_size[1];
        let x = (window_size[0] - width) / 2.;
        let y = 0.;
        ([x, y], [width, height])
    } else {
        let width = window_size[0];
        let height = window_size[0] / ratio;
        let x = 0.;
        let y = (window_size[1] - height) / 2.;
        ([x, y], [width, height])
    };
    (start, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_centers_the_panel_and_keeps_child_offsets() {
        let layout = GuiLayout::parse(
            r#"
[plnRoot]
x = 10
y = 20
[plnType1]
parent = plnRoot
width = 380
height = 240
[btnOK]
parent = plnType1
x = 65
y = 145
width = 118
height = 37
[lblType1_Message]
parent = plnType1
x = 50
y = 45
width = 286
height = 101
"#,
        );
        let centered = centered_confirmation_layout(layout);
        assert_eq!(
            centered.abs_rect("plnType1"),
            Some([322., 264., 380., 240.])
        );
        assert_eq!(centered.abs_rect("btnOK"), Some([387., 409., 118., 37.]));
        assert_eq!(
            centered.abs_rect("lblType1_Message"),
            Some([372., 309., 286., 101.])
        );
    }

    #[test]
    fn save_browser_keeps_selection_visible_at_both_bounds() {
        let mut browser = SaveBrowser::default();
        browser.navigate(-1);
        assert_eq!((browser.selected, browser.scroll), (0, 0));
        for _ in 0..110 {
            browser.navigate(1);
            assert!(browser.selected >= browser.scroll && browser.selected < browser.scroll + 3);
        }
        assert_eq!((browser.selected, browser.scroll), (98, 96));
        for _ in 0..110 {
            browser.navigate(-1);
            assert!(browser.selected >= browser.scroll && browser.selected < browser.scroll + 3);
        }
        assert_eq!((browser.selected, browser.scroll), (0, 0));
    }

    #[test]
    fn scrolling_clamps_selection_to_the_visible_slots() {
        let mut browser = SaveBrowser::default();
        browser.scroll_by(-1);
        assert_eq!((browser.selected, browser.scroll), (0, 0));
        browser.scroll_to(usize::MAX);
        assert_eq!((browser.selected, browser.scroll), (96, 96));
        browser.navigate(2);
        browser.scroll_by(1);
        assert_eq!((browser.selected, browser.scroll), (98, 96));
        browser.scroll_to(0);
        assert_eq!((browser.selected, browser.scroll), (2, 0));
        browser.navigate(1);
        assert_eq!((browser.selected, browser.scroll), (3, 1));
    }

    #[test]
    fn slot_actions_require_confirmation_only_when_destructive() {
        assert_eq!(
            slot_request(99, false, true, true),
            (SystemUiAction::SaveGame(99), None)
        );
        assert_eq!(
            slot_request(99, true, true, true),
            (SystemUiAction::None, Some(Confirmation::Overwrite(99)))
        );
        assert_eq!(
            slot_request(1, true, false, true),
            (SystemUiAction::None, Some(Confirmation::Load(1)))
        );
        assert_eq!(
            slot_request(1, true, false, false),
            (SystemUiAction::LoadGame(1), None)
        );
        for in_game in [false, true] {
            assert_eq!(
                slot_request(1, false, false, in_game),
                (SystemUiAction::None, None)
            );
            for slot in [0, 100, usize::MAX] {
                for saving in [false, true] {
                    assert_eq!(
                        slot_request(slot, true, saving, in_game),
                        (SystemUiAction::None, None)
                    );
                }
            }
        }
    }

    #[test]
    fn confirmation_cancel_is_inert_and_accept_is_consumed_once() {
        for (confirmation, action) in [
            (Confirmation::Overwrite(99), SystemUiAction::SaveGame(99)),
            (Confirmation::Load(1), SystemUiAction::LoadGame(1)),
            (Confirmation::ReturnToTitle, SystemUiAction::ReturnToTitle),
            (Confirmation::ExitApp, SystemUiAction::ExitApp),
        ] {
            let mut pending = Some(confirmation);
            assert_eq!(
                finish_confirmation(&mut pending, false),
                SystemUiAction::None
            );
            assert_eq!(pending, None);
            pending = Some(confirmation);
            assert_eq!(finish_confirmation(&mut pending, true), action);
            assert_eq!(
                finish_confirmation(&mut pending, true),
                SystemUiAction::None
            );
        }
    }
}
