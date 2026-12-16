use std::collections::HashMap;

use fileformats::swd5::gui::GuiLayout;
use imgui::{Image, Ui};
use radiance::{input::Key, rendering::Sprite};

use super::asset_loader::AssetLoader;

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
    ReturnToTitle,
    ExitApp,
}

pub struct Swd5SystemUi {
    mode: SystemUiMode,
    start_layout: Option<GuiLayout>,
    hud_layout: Option<GuiLayout>,
    main_bg_layout: Option<GuiLayout>,
    main_layout: Option<GuiLayout>,
    system_layout: Option<GuiLayout>,
    sprites: HashMap<i32, Option<Sprite>>,

    start_selected: usize,
    start_panel: StartSubPanel,
    cloud_scroll: f32,
    anim_time: f32,

    minimap_open: bool,
    minimap_translucent: bool,

    main_tab: MainMenuTab,
    main_selected: usize,
    system_panel: SystemSubPanel,
    system_selected: usize,

    music_volume: f32,
    sound_volume: f32,
    status_toast: Option<(String, f32)>,
}

const START_BUTTONS: [&str; 5] = [
    "btnFunction0",
    "btnFunction1",
    "btnFunction2",
    "btnFunction3",
    "btnFunction4",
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

const START_CLOUDS: [&str; 8] = [
    "picCloud0",
    "picCloud1",
    "picCloud2",
    "picCloud3",
    "picCloud4",
    "picCloud5",
    "picCloud6",
    "picCloud7",
];

const START_TITLE_PARTS: [&str; 11] = [
    "picMainTitle_S0",
    "picMainTitle_S1",
    "picMainTitle_S2",
    "picMainTitle0",
    "picMainTitle1",
    "picMainTitle2",
    "picSubTitle0",
    "picSubTitle1",
    "picSubTitle2",
    "picSubTitle3",
    "picSubTitle4",
];

/// Party member portrait ATP IDs (`GuiMain_picMember0..`) fallback when
/// role-specific portraits are not yet mapped.
const DEFAULT_MEMBER_PORTRAIT_ID: i32 = 9080;

impl Swd5SystemUi {
    pub fn new(asset_loader: &AssetLoader) -> Self {
        let start_layout = asset_loader.load_gui_layout("StartMenu.txt").ok();
        let hud_layout = asset_loader.load_gui_layout("HUD.txt").ok();
        let main_bg_layout = asset_loader.load_gui_layout("MainUIBackground.txt").ok();
        let main_layout = asset_loader.load_gui_layout("GuiMain.txt").ok();
        let system_layout = asset_loader.load_gui_layout("GuiSystem.txt").ok();

        let mode = if start_layout.is_some() {
            SystemUiMode::StartMenu
        } else {
            SystemUiMode::InGame
        };

        Self {
            mode,
            start_layout,
            hud_layout,
            main_bg_layout,
            main_layout,
            system_layout,
            sprites: HashMap::new(),
            start_selected: 1,
            start_panel: StartSubPanel::None,
            cloud_scroll: 0.0,
            anim_time: 0.0,
            minimap_open: true,
            minimap_translucent: false,
            main_tab: MainMenuTab::Overview,
            main_selected: 0,
            system_panel: SystemSubPanel::Save,
            system_selected: 0,
            music_volume: 1.0,
            sound_volume: 1.0,
            status_toast: None,
        }
    }

    pub fn mode(&self) -> SystemUiMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: SystemUiMode) {
        self.mode = mode;
        if mode == SystemUiMode::StartMenu {
            self.start_panel = StartSubPanel::None;
            self.start_selected = 1;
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
            self.mode = SystemUiMode::InGame;
        }
    }

    pub fn toggle_minimap(&mut self) {
        self.minimap_open = !self.minimap_open;
    }

    pub fn tick(&mut self, delta_sec: f32) {
        self.anim_time += delta_sec;
        self.cloud_scroll = (self.cloud_scroll + delta_sec * 14.0) % 1400.0;
        if let Some((_, ttl)) = self.status_toast.as_mut() {
            *ttl -= delta_sec;
            if *ttl <= 0.0 {
                self.status_toast = None;
            }
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), 2.5));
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
        ui: &Ui,
        asset_loader: &AssetLoader,
        input: &dyn radiance::input::InputEngine,
    ) -> SystemUiAction {
        let Some(layout) = self.start_layout.clone() else {
            return SystemUiAction::StartNewGame;
        };

        let left =
            input.get_key_state(Key::Left).pressed() || input.get_key_state(Key::A).pressed();
        let right =
            input.get_key_state(Key::Right).pressed() || input.get_key_state(Key::D).pressed();
        let confirm = input.get_key_state(Key::Enter).pressed()
            || input.get_key_state(Key::Space).pressed()
            || input.get_key_state(Key::GamePadSouth).pressed();
        let cancel = input.get_key_state(Key::Escape).pressed();

        let mut action = SystemUiAction::None;

        if self.start_panel != StartSubPanel::None {
            if cancel {
                self.start_panel = StartSubPanel::None;
            }
        } else {
            if left {
                self.start_selected =
                    (self.start_selected + START_BUTTONS.len() - 1) % START_BUTTONS.len();
            } else if right {
                self.start_selected = (self.start_selected + 1) % START_BUTTONS.len();
            }
        }

        let (origin, box_size) = calc_43_box(ui);
        let sx = box_size[0] / 1024.0;
        let sy = box_size[1] / 768.0;

        let pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        let bg_col = ui.push_style_color(imgui::StyleColor::WindowBg, [0.02, 0.02, 0.03, 1.0]);

        let mut clicked_btn: Option<usize> = None;
        let mut close_subpanel = false;

        ui.window("swdhc_start_menu")
            .position(origin, imgui::Condition::Always)
            .size(box_size, imgui::Condition::Always)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .scroll_bar(false)
            .build(|| {
                // 1. Background sky/mountain painting
                draw_plane(
                    ui,
                    &mut self.sprites,
                    asset_loader,
                    &layout,
                    "plnRoot",
                    sx,
                    sy,
                    1.0,
                    [0.0, 0.0],
                );

                // 2. Drifting ink-wash clouds
                for (idx, cloud_name) in START_CLOUDS.iter().enumerate() {
                    let speed = 0.55 + (idx % 3) as f32 * 0.28;
                    let drift = ((self.cloud_scroll * speed) % 1360.0) - 240.0;
                    draw_plane(
                        ui,
                        &mut self.sprites,
                        asset_loader,
                        &layout,
                        cloud_name,
                        sx,
                        sy,
                        0.88,
                        [drift * 0.35, 0.0],
                    );
                }

                // 3. Foreground mountain/frame mask
                draw_plane(
                    ui,
                    &mut self.sprites,
                    asset_loader,
                    &layout,
                    "picRootMask",
                    sx,
                    sy,
                    1.0,
                    [0.0, 0.0],
                );

                // 4. Title calligraphy (漢之雲 + 軒轅劍外傳)
                for title_part in START_TITLE_PARTS {
                    draw_plane(
                        ui,
                        &mut self.sprites,
                        asset_loader,
                        &layout,
                        title_part,
                        sx,
                        sy,
                        1.0,
                        [0.0, 0.0],
                    );
                }

                // 5. Five vertical function buttons
                for (idx, btn_name) in START_BUTTONS.iter().enumerate() {
                    let selected =
                        self.start_panel == StartSubPanel::None && self.start_selected == idx;
                    let (clicked, hovered) = draw_sprite_button(
                        ui,
                        &mut self.sprites,
                        asset_loader,
                        &layout,
                        btn_name,
                        sx,
                        sy,
                        selected,
                    );
                    if hovered && self.start_panel == StartSubPanel::None {
                        self.start_selected = idx;
                    }
                    if clicked && self.start_panel == StartSubPanel::None {
                        clicked_btn = Some(idx);
                    }
                }

                // 6. Optional modal sub-panel (Load / Config / Movie)
                match self.start_panel {
                    StartSubPanel::None => {}
                    StartSubPanel::Load => {
                        draw_plane(
                            ui,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            "plnLoad",
                            sx,
                            sy,
                            1.0,
                            [0.0, 0.0],
                        );
                        if let Some(r) = layout.abs_rect("plnLoad") {
                            ui.set_cursor_pos([(r[0] + 40.0) * sx, (r[1] + 40.0) * sy]);
                            ui.text("Load Game — No save files available yet.");
                        }
                        if draw_sprite_button(
                            ui,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            "btnLoad_ButtonCancel",
                            sx,
                            sy,
                            false,
                        )
                        .0
                        {
                            close_subpanel = true;
                        }
                    }
                    StartSubPanel::Config => {
                        draw_plane(
                            ui,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            "plnConfig",
                            sx,
                            sy,
                            1.0,
                            [0.0, 0.0],
                        );
                        if let Some(r) = layout.abs_rect("plnConfig") {
                            ui.set_cursor_pos([(r[0] + 60.0) * sx, (r[1] + 80.0) * sy]);
                            ui.text("System Configuration");
                            ui.set_cursor_pos([(r[0] + 60.0) * sx, (r[1] + 130.0) * sy]);
                            ui.set_next_item_width(260.0 * sx);
                            ui.slider("Music Volume", 0.0, 1.0, &mut self.music_volume);
                            ui.set_cursor_pos([(r[0] + 60.0) * sx, (r[1] + 175.0) * sy]);
                            ui.set_next_item_width(260.0 * sx);
                            ui.slider("Sound Volume", 0.0, 1.0, &mut self.sound_volume);
                        }
                        let done = draw_sprite_button(
                            ui,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            "btnConfig_ButtonDone",
                            sx,
                            sy,
                            false,
                        )
                        .0;
                        let cancel_btn = draw_sprite_button(
                            ui,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            "btnConfig_ButtonCancel",
                            sx,
                            sy,
                            false,
                        )
                        .0;
                        if done || cancel_btn {
                            close_subpanel = true;
                        }
                    }
                    StartSubPanel::Movie => {
                        draw_plane(
                            ui,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            "plnAnimation",
                            sx,
                            sy,
                            1.0,
                            [0.0, 0.0],
                        );
                        if let Some(r) = layout.abs_rect("plnAnimation") {
                            ui.set_cursor_pos([(r[0] + 40.0) * sx, (r[1] + 40.0) * sy]);
                            ui.text("Movie Gallery — Unlock movies by progressing the story.");
                        }
                        if draw_sprite_button(
                            ui,
                            &mut self.sprites,
                            asset_loader,
                            &layout,
                            "btnAnimation_ButtonCancel",
                            sx,
                            sy,
                            false,
                        )
                        .0
                        {
                            close_subpanel = true;
                        }
                    }
                }
            });

        bg_col.pop();
        border.pop();
        pad.pop();

        if close_subpanel {
            self.start_panel = StartSubPanel::None;
        }

        if self.start_panel == StartSubPanel::None && confirm && clicked_btn.is_none() {
            clicked_btn = Some(self.start_selected);
        }

        if let Some(idx) = clicked_btn {
            match idx {
                // StartMenu.txt left-to-right: 0=旧的回忆(Load), 1=新的篇章(New Game),
                // 2=动画欣赏(Movie), 3=环境设定(Config), 4=退出游戏(Exit).
                0 => self.start_panel = StartSubPanel::Load,
                1 => {
                    self.mode = SystemUiMode::InGame;
                    action = SystemUiAction::StartNewGame;
                }
                2 => self.start_panel = StartSubPanel::Movie,
                3 => self.start_panel = StartSubPanel::Config,
                4 => action = SystemUiAction::ExitApp,
                _ => {}
            }
        }

        action
    }

    /// Render the free-roam HUD (`HUD.txt`): top-left minimap + top-right main menu button.
    pub fn draw_hud(
        &mut self,
        ui: &Ui,
        asset_loader: &AssetLoader,
        map_id: i32,
        player_pos: Option<[f32; 3]>,
        player_yaw_deg: f32,
    ) {
        let Some(layout) = self.hud_layout.clone() else {
            return;
        };

        let (origin, box_size) = calc_43_box(ui);
        let sx = box_size[0] / 1024.0;
        let sy = box_size[1] / 768.0;

        let pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));

        let mut open_menu = false;

        ui.window("swdhc_hud")
            .position(origin, imgui::Condition::Always)
            .size(box_size, imgui::Condition::Always)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .draw_background(false)
            .scroll_bar(false)
            .nav_focus(false)
            .focused(false)
            .build(|| {
                // Top-right Main Menu button (btnMainMenu)
                if draw_sprite_button(
                    ui,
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
                        ui,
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
                        let dl = ui.get_window_draw_list();
                        let px0 = origin[0] + paint_r[0] * sx;
                        let py0 = origin[1] + paint_r[1] * sy;
                        let pw = paint_r[2] * sx;
                        let ph = paint_r[3] * sy;
                        let cx = px0 + pw * 0.5;
                        let cy = py0 + ph * 0.5;

                        // Subtle radar crosshair centered on player
                        let grid_col = [0.75, 0.80, 0.72, 0.22 * alpha];
                        dl.add_line([px0 + 8.0, cy], [px0 + pw - 8.0, cy], grid_col)
                            .build();
                        dl.add_line([cx, py0 + 8.0], [cx, py0 + ph - 8.0], grid_col)
                            .build();

                        // Facing direction indicator
                        let rad = player_yaw_deg.to_radians();
                        let dir_len = 14.0 * sx;
                        dl.add_line(
                            [cx, cy],
                            [cx + rad.sin() * dir_len, cy - rad.cos() * dir_len],
                            [1.0, 0.90, 0.45, 0.85 * alpha],
                        )
                        .thickness(2.0)
                        .build();
                    }

                    draw_plane(
                        ui,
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
                        ui,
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
                            ui.set_cursor_pos([
                                (sm_r[0] + 10.0) * sx,
                                (sm_r[1] + sm_r[3] - 4.0) * sy,
                            ]);
                            let col = ui.push_style_color(
                                imgui::StyleColor::Text,
                                [0.96, 0.92, 0.78, 0.92],
                            );
                            ui.text(label);
                            col.pop();
                        }
                    }

                    if draw_sprite_button(
                        ui,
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
                        ui,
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
                    ui.set_cursor_pos([8.0 * sx, 8.0 * sy]);
                    let col =
                        ui.push_style_color(imgui::StyleColor::Button, [0.10, 0.12, 0.18, 0.78]);
                    if ui.button_with_size("Map [M]##reopen_minimap", [78.0 * sx, 26.0 * sy]) {
                        self.minimap_open = true;
                    }
                    col.pop();
                }
            });

        border.pop();
        pad.pop();

        if open_menu {
            self.open_main_menu();
        }
    }

    /// Render the native SWDHC dialogue box (`HUD.txt` `plnMainTalk`).
    /// Returns `true` if drawn using the native layout, `false` to let the
    /// caller draw its fallback box.
    pub fn draw_talk_box(
        &mut self,
        ui: &Ui,
        asset_loader: &AssetLoader,
        speaker: &str,
        text: &str,
    ) -> bool {
        let Some(layout) = self.hud_layout.clone() else {
            return false;
        };
        let Some(panel_r) = layout.abs_rect("plnMainTalk") else {
            return false;
        };

        let (origin, box_size) = calc_43_box(ui);
        let sx = box_size[0] / 1024.0;
        let sy = box_size[1] / 768.0;

        let pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));

        ui.window("talk_msg")
            .position(
                [origin[0] + panel_r[0] * sx, origin[1] + panel_r[1] * sy],
                imgui::Condition::Always,
            )
            .size([panel_r[2] * sx, panel_r[3] * sy], imgui::Condition::Always)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .draw_background(false)
            .scroll_bar(false)
            .build(|| {
                if let Some(w) = layout.get("plnMainTalk") {
                    if let Some(sp) =
                        Self::get_sprite(&mut self.sprites, asset_loader, w.image_normal)
                    {
                        ui.set_cursor_pos([0.0, 0.0]);
                        Image::new(sp.imgui_texture_id(), [panel_r[2] * sx, panel_r[3] * sy])
                            .build(ui);
                    }
                }

                if !speaker.is_empty() {
                    if let Some(nr) = layout.get("lblMainTalk_Name") {
                        ui.set_cursor_pos([(nr.x + 18.0) * sx, (nr.y + 6.0) * sy]);
                        let col =
                            ui.push_style_color(imgui::StyleColor::Text, [1.0, 0.90, 0.52, 1.0]);
                        ui.text(speaker);
                        col.pop();
                    }
                }

                if let Some(tr) = layout.get("lblMainTalk_Text") {
                    ui.set_cursor_pos([tr.x * sx, tr.y * sy]);
                    let _wrap = ui.push_text_wrap_pos_with_pos((tr.x + tr.width) * sx);
                    let col = ui.push_style_color(imgui::StyleColor::Text, [0.97, 0.96, 0.92, 1.0]);
                    ui.text_wrapped(text);
                    col.pop();
                }

                if let Some(nxt) = layout.get("picMainTalk_Next") {
                    if let Some(sp) =
                        Self::get_sprite(&mut self.sprites, asset_loader, nxt.image_normal)
                    {
                        let bob = (self.anim_time * 5.0).sin() * 3.0;
                        ui.set_cursor_pos([nxt.x * sx, (nxt.y + bob) * sy]);
                        Image::new(sp.imgui_texture_id(), [nxt.width * sx, nxt.height * sy])
                            .build(ui);
                    }
                }
            });

        border.pop();
        pad.pop();
        true
    }

    /// Render the native SWDHC choice dialog (`HUD.txt` `plnSelection`).
    /// Returns `Some(chosen_answer_id)` if a choice was clicked, or `None`.
    pub fn draw_select_box(
        &mut self,
        ui: &Ui,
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

        let (origin, box_size) = calc_43_box(ui);
        let sx = box_size[0] / 1024.0;
        let sy = box_size[1] / 768.0;

        let row_h = 34.0_f32;
        let header_h = if prompt.is_empty() { 26.0 } else { 54.0 };
        let total_h = (header_h + choices.len().max(1) as f32 * row_h + 28.0).max(panel_r[3]);

        let mut chosen = None;
        let pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));

        ui.window("select_msg")
            .position(
                [origin[0] + panel_r[0] * sx, origin[1] + panel_r[1] * sy],
                imgui::Condition::Always,
            )
            .size([panel_r[2] * sx, total_h * sy], imgui::Condition::Always)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .draw_background(false)
            .scroll_bar(false)
            .build(|| {
                // 3-slice vertical frame: top (8234), stretched center (8236), bottom (8235)
                let top_h = layout.get("picTopBorder").map_or(25.0, |w| w.height);
                let bot_h = layout.get("picBottomBorder").map_or(25.0, |w| w.height);
                let mid_h = (total_h - top_h - bot_h).max(16.0);

                if let Some(w) = layout.get("picCenterBorder") {
                    if let Some(sp) =
                        Self::get_sprite(&mut self.sprites, asset_loader, w.image_normal)
                    {
                        ui.set_cursor_pos([0.0, (top_h - 2.0) * sy]);
                        Image::new(sp.imgui_texture_id(), [panel_r[2] * sx, (mid_h + 4.0) * sy])
                            .build(ui);
                    }
                }
                if let Some(w) = layout.get("picTopBorder") {
                    if let Some(sp) =
                        Self::get_sprite(&mut self.sprites, asset_loader, w.image_normal)
                    {
                        ui.set_cursor_pos([0.0, 0.0]);
                        Image::new(sp.imgui_texture_id(), [panel_r[2] * sx, top_h * sy]).build(ui);
                    }
                }
                if let Some(w) = layout.get("picBottomBorder") {
                    if let Some(sp) =
                        Self::get_sprite(&mut self.sprites, asset_loader, w.image_normal)
                    {
                        ui.set_cursor_pos([0.0, (total_h - bot_h) * sy]);
                        Image::new(sp.imgui_texture_id(), [panel_r[2] * sx, bot_h * sy]).build(ui);
                    }
                }

                if !prompt.is_empty() {
                    ui.set_cursor_pos([24.0 * sx, 22.0 * sy]);
                    let _wrap = ui.push_text_wrap_pos_with_pos((panel_r[2] - 24.0) * sx);
                    let col = ui.push_style_color(imgui::StyleColor::Text, [1.0, 0.90, 0.52, 1.0]);
                    ui.text_wrapped(prompt);
                    col.pop();
                }

                let ans_bg_id = layout.get("picAnsBg").map_or(0, |w| w.image_normal);
                for (idx, (answer_id, label)) in choices.iter().enumerate() {
                    let y = header_h + idx as f32 * row_h;
                    let is_sel = idx == *selected;
                    if is_sel {
                        if let Some(sp) =
                            Self::get_sprite(&mut self.sprites, asset_loader, ans_bg_id)
                        {
                            ui.set_cursor_pos([16.0 * sx, (y - 3.0) * sy]);
                            Image::new(sp.imgui_texture_id(), [243.0 * sx, 31.0 * sy]).build(ui);
                        }
                    }

                    ui.set_cursor_pos([16.0 * sx, (y - 3.0) * sy]);
                    if ui
                        .invisible_button(format!("##select_choice_{idx}"), [243.0 * sx, 31.0 * sy])
                    {
                        chosen = Some(*answer_id);
                    }
                    if ui.is_item_hovered() {
                        *selected = idx;
                    }

                    ui.set_cursor_pos([28.0 * sx, (y + 3.0) * sy]);
                    let txt_col = if is_sel {
                        [1.0, 0.95, 0.65, 1.0]
                    } else {
                        [0.92, 0.92, 0.90, 1.0]
                    };
                    let col = ui.push_style_color(imgui::StyleColor::Text, txt_col);
                    ui.text(label.as_str());
                    col.pop();
                }
            });

        border.pop();
        pad.pop();
        (true, chosen)
    }

    /// Render the in-game Main Menu (`MainUIBackground.txt` + `GuiMain.txt`)
    /// and its System submenu (`GuiSystem.txt`).
    pub fn draw_main_menu(
        &mut self,
        ui: &Ui,
        asset_loader: &AssetLoader,
        input: &dyn radiance::input::InputEngine,
        fight_team: &[i32],
        gold: i32,
        map_id: i32,
    ) -> SystemUiAction {
        let cancel = input.get_key_state(Key::Escape).pressed();
        if cancel {
            match self.main_tab {
                MainMenuTab::Overview => {
                    self.mode = SystemUiMode::InGame;
                    return SystemUiAction::None;
                }
                MainMenuTab::System => {
                    self.main_tab = MainMenuTab::Overview;
                    return SystemUiAction::None;
                }
            }
        }

        let (origin, box_size) = calc_43_box(ui);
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

        let pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
        let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
        let bg_col = ui.push_style_color(imgui::StyleColor::WindowBg, [0.04, 0.04, 0.06, 0.86]);

        ui.window("swdhc_main_menu")
            .position(origin, imgui::Condition::Always)
            .size(box_size, imgui::Condition::Always)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .scroll_bar(false)
            .build(|| {
                // Shared MainUIBackground.txt (backdrop + gold display)
                if let Some(ref bg) = bg_layout {
                    draw_plane(
                        ui,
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
                        ui,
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
                        ui.set_cursor_pos([(gr[0] + 104.0) * sx, (gr[1] + 44.0) * sy]);
                        let col = ui.push_style_color(
                            imgui::StyleColor::Text,
                            [1.0, 0.90, 0.45, 1.0],
                        );
                        ui.text(format!("{gold}"));
                        col.pop();
                    }
                }

                match self.main_tab {
                    MainMenuTab::Overview => {
                        if let Some(ref layout) = main_layout {
                            draw_plane(
                                ui,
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
                                    ui,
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
                                    ui,
                                    &mut self.sprites,
                                    asset_loader,
                                    layout,
                                    &pic_name,
                                    DEFAULT_MEMBER_PORTRAIT_ID,
                                    sx,
                                    sy,
                                );
                                draw_plane(
                                    ui,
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
                                    ui.set_cursor_pos([(lvr[0] + 38.0) * sx, (lvr[1] + 2.0) * sy]);
                                    let col = ui.push_style_color(
                                        imgui::StyleColor::Text,
                                        [1.0, 0.94, 0.72, 1.0],
                                    );
                                    ui.text("1");
                                    col.pop();
                                }
                                draw_plane(
                                    ui,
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
                                    ui,
                                    &mut self.sprites,
                                    asset_loader,
                                    layout,
                                    &hp_name,
                                    sx,
                                    sy,
                                    1.0,
                                );
                                draw_progress(
                                    ui,
                                    &mut self.sprites,
                                    asset_loader,
                                    layout,
                                    &mp_name,
                                    sx,
                                    sy,
                                    1.0,
                                );
                                draw_progress(
                                    ui,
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
                                ui,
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
                                ui,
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
                                ui,
                                &mut self.sprites,
                                asset_loader,
                                layout,
                                "picTitle_Title",
                                sx,
                                sy,
                                1.0,
                                [0.0, 0.0],
                            );
                            draw_plane(
                                ui,
                                &mut self.sprites,
                                asset_loader,
                                layout,
                                "picSubTitle",
                                sx,
                                sy,
                                1.0,
                                [0.0, 0.0],
                            );

                            for (idx, btn_name) in SYSTEM_BUTTONS.iter().enumerate() {
                                let (clicked, hovered) = draw_sprite_button(
                                    ui,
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
                                        0 => self.system_panel = SystemSubPanel::Save,
                                        1 => self.system_panel = SystemSubPanel::Load,
                                        2 => self.system_panel = SystemSubPanel::Config,
                                        3 => action = SystemUiAction::ReturnToTitle,
                                        4 => action = SystemUiAction::ExitApp,
                                        _ => {}
                                    }
                                }
                            }

                            match self.system_panel {
                                SystemSubPanel::Save | SystemSubPanel::Load => {
                                    if let Some(r) = layout.abs_rect("plnLoad") {
                                        ui.set_cursor_pos([
                                            (r[0] + 36.0) * sx,
                                            (r[1] + 40.0) * sy,
                                        ]);
                                        let mode_str =
                                            if self.system_panel == SystemSubPanel::Save {
                                                "Save Game"
                                            } else {
                                                "Load Game"
                                            };
                                        let loc = asset_loader
                                            .map_name(map_id)
                                            .unwrap_or("Unknown Location");
                                        ui.text(format!(
                                            "{mode_str} — Current map: {loc} (save format coming soon)"
                                        ));
                                    }
                                }
                                SystemSubPanel::Config => {
                                    draw_plane(
                                        ui,
                                        &mut self.sprites,
                                        asset_loader,
                                        layout,
                                        "plnConfig",
                                        sx,
                                        sy,
                                        1.0,
                                        [0.0, 0.0],
                                    );
                                    if let Some(r) = layout.abs_rect("plnConfig") {
                                        ui.set_cursor_pos([
                                            (r[0] + 60.0) * sx,
                                            (r[1] + 80.0) * sy,
                                        ]);
                                        ui.text("System Configuration");
                                        ui.set_cursor_pos([
                                            (r[0] + 60.0) * sx,
                                            (r[1] + 130.0) * sy,
                                        ]);
                                        ui.set_next_item_width(260.0 * sx);
                                        ui.slider("Music Volume", 0.0, 1.0, &mut self.music_volume);
                                        ui.set_cursor_pos([
                                            (r[0] + 60.0) * sx,
                                            (r[1] + 175.0) * sy,
                                        ]);
                                        ui.set_next_item_width(260.0 * sx);
                                        ui.slider("Sound Volume", 0.0, 1.0, &mut self.sound_volume);
                                    }
                                }
                            }

                            if draw_sprite_button(
                                ui,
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

                if let Some((ref msg, _)) = self.status_toast {
                    ui.set_cursor_pos([280.0 * sx, 720.0 * sy]);
                    let col = ui.push_style_color(
                        imgui::StyleColor::Text,
                        [1.0, 0.90, 0.45, 1.0],
                    );
                    ui.text(msg.as_str());
                    col.pop();
                }
            });

        bg_col.pop();
        border.pop();
        pad.pop();

        if let Some(msg) = toast_msg {
            self.show_toast(msg);
        }
        if open_system {
            self.main_tab = MainMenuTab::System;
        }
        if back_to_overview {
            self.main_tab = MainMenuTab::Overview;
        }
        if close_to_game {
            self.mode = SystemUiMode::InGame;
        }

        action
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_plane(
    ui: &Ui,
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
    Image::new(sp.imgui_texture_id(), [r[2] * sx, r[3] * sy])
        .tint_col(tint)
        .build(ui);
}

#[allow(clippy::too_many_arguments)]
fn draw_plane_with_override(
    ui: &Ui,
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
    Image::new(sp.imgui_texture_id(), [r[2] * sx, r[3] * sy])
        .tint_col(w.color)
        .build(ui);
}

fn draw_progress(
    ui: &Ui,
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
    Image::new(sp.imgui_texture_id(), [r[2] * frac * sx, r[3] * sy])
        .uv1([frac, 1.0])
        .build(ui);
}

#[allow(clippy::too_many_arguments)]
fn draw_sprite_button(
    ui: &Ui,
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
    let clicked = ui.invisible_button(format!("##{widget_name}"), size);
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
        Image::new(sp.imgui_texture_id(), size)
            .tint_col(w.color)
            .build(ui);
    }

    (clicked, hovered)
}

pub fn calc_43_box(ui: &Ui) -> ([f32; 2], [f32; 2]) {
    let window_size = ui.io().display_size;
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
