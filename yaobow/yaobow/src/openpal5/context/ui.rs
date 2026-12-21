use std::{collections::HashMap, os::raw::c_char};

use common::store_ext::StoreExt2;
use encoding::{DecoderTrap, Encoding};
use fileformats::pal5::uvlist::UvListFile;
use mini_fs::MiniFs;
use radiance::comdef::ISceneExt;
use radiance::input::Key;
use radiance::math::Rect;
use radiance::rendering::{ComponentFactory, Sprite};
use radiance::scene::Viewport;

use super::{ActiveBattle, ActiveChoice, Dialog, Pal5SaveData, Pal5ScriptContext};

impl Pal5ScriptContext {
    pub fn is_battle_active(&self) -> bool {
        self.active_battle.is_some()
    }

    pub fn is_choice_active(&self) -> bool {
        self.active_choice.is_some()
    }

    pub fn choice_state(&self) -> Option<(&str, &[String])> {
        self.active_choice
            .as_ref()
            .map(|c| (c.prompt.as_str(), c.options.as_slice()))
    }

    pub fn ui_dialog_choose(
        &mut self,
        flag_id: f64,
        callback_script_id: f64,
        prompt_id: f64,
        opt1: f64,
        opt2: f64,
        opt3: f64,
    ) {
        let prompt = self
            .asset_loader
            .string(prompt_id as i32)
            .map(clean_dialog_markup)
            .unwrap_or_default();
        let mut options = Vec::new();
        for id in [opt1 as i32, opt2 as i32, opt3 as i32] {
            if id <= 0 {
                continue;
            }
            if let Some(raw) = self.asset_loader.string(id) {
                let text = clean_dialog_markup(raw)
                    .trim_start_matches('◇')
                    .trim()
                    .to_string();
                if !text.is_empty() {
                    options.push(text);
                }
            }
        }
        if options.is_empty() {
            options.push("继续".to_string());
        }
        log::info!(
            "PAL5: ui.DialogChoose(flag={}, cb={}, prompt='{}', options={:?})",
            flag_id as i32,
            callback_script_id as u32,
            prompt,
            options
        );
        self.player_control = false;
        self.active_choice = Some(ActiveChoice {
            prompt,
            flag_id: flag_id as i32,
            callback_script_id: callback_script_id.max(0.0) as u32,
            options,
            selected: 0,
        });
    }

    pub fn ui_popo_choose(
        &mut self,
        prompt_id: i32,
        flag_id: i32,
        callback_script_id: u32,
        opt_ids: &[i32],
    ) {
        let prompt = self
            .asset_loader
            .string(prompt_id)
            .map(clean_dialog_markup)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "请选择".to_string());
        let mut options = Vec::new();
        for (i, &id) in opt_ids.iter().enumerate() {
            let text = self
                .asset_loader
                .string(id)
                .map(|raw| {
                    clean_dialog_markup(raw)
                        .trim_start_matches('◇')
                        .trim()
                        .to_string()
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("选项 {} (#{})", i + 1, id));
            options.push(text);
        }
        if options.is_empty() {
            options.push("继续".to_string());
        }
        log::info!(
            "PAL5: ui.PopoChoose(flag={}, cb={}, prompt='{}', options={:?})",
            flag_id,
            callback_script_id,
            prompt,
            options
        );
        self.player_control = false;
        self.active_choice = Some(ActiveChoice {
            prompt,
            flag_id,
            callback_script_id,
            options,
            selected: 0,
        });
    }

    pub fn finish_choice(&mut self, one_based_index: usize) {
        let Some(choice) = self.active_choice.take() else {
            return;
        };
        let picked = one_based_index.clamp(1, choice.options.len().max(1));
        self.flags.insert(choice.flag_id, picked as i32);
        log::info!(
            "PAL5: choice resolved flag[{}] = {} ('{}'), next_script={}",
            choice.flag_id,
            picked,
            choice
                .options
                .get(picked - 1)
                .map(String::as_str)
                .unwrap_or(""),
            choice.callback_script_id
        );
        if choice.callback_script_id != 0 {
            self.queue_script(choice.callback_script_id);
        }
    }

    pub fn battle_get_rnd_number(&mut self, min: f64, max: f64) -> f64 {
        use rand::Rng;

        let (min, max) = (min as i32, max as i32);
        if min > max {
            log::warn!("PAL5: battle.GetRndNumber has reversed bounds ({min}, {max})");
            return f64::from(min);
        }
        f64::from(rand::thread_rng().gen_range(min..=max))
    }

    pub fn battle_begin(&mut self, battle_map_id: f64, team_id: f64) {
        let battle_map_id = battle_map_id as i32;
        let team_id = team_id.max(0.0) as u32;
        let team = self.asset_loader.battle_team(team_id).cloned();
        let (team_name, monsters, end_script, fail_script) = match team {
            Some(t) => (t.name, t.monsters, t.end_script, t.fail_script),
            None => (format!("Team {team_id}"), Vec::new(), None, None),
        };
        log::info!(
            "PAL5: battle.Begin(map={}, team={} '{}', monsters={:?}, end={:?}, fail={:?})",
            battle_map_id,
            team_id,
            team_name,
            monsters,
            end_script,
            fail_script
        );
        self.player_control = false;
        self.active_battle = Some(ActiveBattle {
            battle_map_id,
            team_id,
            team_name,
            monsters,
            end_script,
            fail_script,
        });
    }

    pub fn finish_battle(&mut self, won: bool) {
        let Some(battle) = self.active_battle.take() else {
            return;
        };
        let next_script = if won {
            battle.end_script
        } else {
            battle.fail_script.or(battle.end_script)
        };
        log::info!(
            "PAL5: battle {} (team {}) finished (won={}), next_script={:?}",
            battle.team_name,
            battle.team_id,
            won,
            next_script
        );
        if let Some(sid) = next_script {
            self.queue_script(sid);
        }
    }

    /// Per-frame update (runs every frame, even while sleeping).

    pub fn is_pause_menu_open(&self) -> bool {
        self.pause_menu_open
    }

    pub(super) fn refresh_pause_slot_summaries(&mut self) {
        for idx in 0..5 {
            let slot = (idx + 1) as i32;
            let path = Self::save_slot_path(self.game, slot);
            self.pause_slot_summaries[idx] = std::fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<Pal5SaveData>(&raw).ok())
                .map(|data| {
                    let map_label = self.asset_loader.map_name(data.map_id).unwrap_or("unknown");
                    let progress = data.flags.get(&5001).copied().unwrap_or(0);
                    format!("{map_label} (进度 {progress}, {} 文)", data.money)
                });
        }
    }

    fn party_member_display_name(id: i32) -> &'static str {
        match id {
            1 | 101 => "姜云凡",
            2 | 104 => "小蛮",
            4 | 103 => "龙幽",
            8 | 102 => "唐雨柔",
            _ => "队友",
        }
    }

    pub(super) fn update_pause_menu(&mut self) {
        if !self.pause_menu_open {
            return;
        }
        let map_name = self.current_scene_name();
        let progress = self.flags.get(&5001).copied().unwrap_or(0);
        let money = self.money;
        let party_label = if self.party.is_empty() {
            "姜云凡".to_string()
        } else {
            self.party
                .iter()
                .map(|&id| Self::party_member_display_name(id))
                .collect::<Vec<_>>()
                .join(" / ")
        };
        let summaries = self.pause_slot_summaries.clone();
        let status_msg = self.pause_status_msg.clone();

        let mut save_slot: Option<i32> = None;
        let mut load_slot: Option<i32> = None;
        let mut close_menu = false;

        let ui = self.ui.ui();
        let [w, h] = ui.io().display_size;
        ui.window("pal5_pause_menu")
            .position([w * 0.5, h * 0.5], imgui::Condition::Always)
            .position_pivot([0.5, 0.5])
            .always_auto_resize(true)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .bg_alpha(0.92)
            .build(|| {
                let _font = radiance::imgui::native_game_font().map(|(font, _)| ui.push_font(font));
                ui.text("仙剑奇侠传五 — 系统菜单");
                ui.separator();
                ui.text(format!("场景: {map_name}   主线进度: {progress}"));
                ui.text(format!("队伍: {party_label}   金钱: {money} 文"));
                ui.separator();
                for (idx, summary) in summaries.iter().enumerate() {
                    let slot = (idx + 1) as i32;
                    let desc = summary.as_deref().unwrap_or("(空)");
                    ui.text(format!("存档 {slot}: {desc}"));
                    ui.same_line();
                    if ui.button(format!("保存##save_{slot}")) {
                        save_slot = Some(slot);
                    }
                    if summary.is_some() {
                        ui.same_line();
                        if ui.button(format!("读取##load_{slot}")) {
                            load_slot = Some(slot);
                        }
                    }
                }
                if let Some(msg) = &status_msg {
                    ui.separator();
                    ui.text_colored([0.5, 1.0, 0.5, 1.0], msg);
                }
                ui.separator();
                if ui.button("继续游戏 (Esc)") {
                    close_menu = true;
                }
            });

        if let Some(slot) = save_slot {
            match self.save_to_slot(slot) {
                Ok(_) => {
                    self.refresh_pause_slot_summaries();
                    self.pause_status_msg = Some(format!("已保存到存档 {slot}"));
                }
                Err(e) => {
                    self.pause_status_msg = Some(format!("保存存档 {slot} 失败: {e}"));
                }
            }
        } else if let Some(slot) = load_slot {
            if let Err(e) = self.load_from_slot(slot) {
                self.pause_status_msg = Some(format!("读取存档 {slot} 失败: {e}"));
            }
        } else if close_menu {
            self.pause_menu_open = false;
            self.pause_status_msg = None;
        }
    }

    pub(super) fn update_choice(&mut self) {
        let Some(mut choice) = self.active_choice.clone() else {
            return;
        };
        let opt_count = choice.options.len().max(1);
        let mut picked: Option<usize> = None;
        {
            let input = self.input_engine.borrow();
            if input.get_key_state(Key::Up).pressed() || input.get_key_state(Key::W).pressed() {
                choice.selected = (choice.selected + opt_count - 1) % opt_count;
            }
            if input.get_key_state(Key::Down).pressed() || input.get_key_state(Key::S).pressed() {
                choice.selected = (choice.selected + 1) % opt_count;
            }
            if input.get_key_state(Key::Escape).pressed() {
                picked = Some(opt_count);
            } else if input.get_key_state(Key::Space).pressed()
                || input.get_key_state(Key::GamePadSouth).pressed()
            {
                picked = Some(choice.selected + 1);
            }
        }

        let ui = self.ui.ui();
        let [w, h] = ui.io().display_size;
        ui.window("pal5_choice_dialog")
            .position([w * 0.5, h * 0.5], imgui::Condition::Always)
            .position_pivot([0.5, 0.5])
            .always_auto_resize(true)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .bg_alpha(0.92)
            .build(|| {
                let _font = radiance::imgui::native_game_font().map(|(font, _)| ui.push_font(font));
                if !choice.prompt.is_empty() {
                    ui.text(&choice.prompt);
                    ui.separator();
                }
                for (i, label) in choice.options.iter().enumerate() {
                    let btn_text = if i == choice.selected {
                        format!("> {label}")
                    } else {
                        format!("  {label}")
                    };
                    if ui.button(&btn_text) {
                        picked = Some(i + 1);
                    }
                }
            });

        if let Some(one_based) = picked {
            self.finish_choice(one_based);
        } else if let Some(active) = self.active_choice.as_mut() {
            active.selected = choice.selected;
        }
    }

    pub(super) fn update_battle(&mut self) {
        let Some(battle) = self.active_battle.clone() else {
            return;
        };
        let mut outcome: Option<bool> = None;
        if self.anykey_latch {
            outcome = Some(true);
        }
        let ui = self.ui.ui();
        let [w, h] = ui.io().display_size;
        ui.window("pal5_battle_bridge")
            .position([w * 0.5, h * 0.5], imgui::Condition::Always)
            .position_pivot([0.5, 0.5])
            .always_auto_resize(true)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .bg_alpha(0.92)
            .build(|| {
                let _font = radiance::imgui::native_game_font().map(|(font, _)| ui.push_font(font));
                ui.text_colored([1.0, 0.85, 0.3, 1.0], "PAL5 Battle Encounter");
                ui.separator();
                let title = if battle.team_name.is_empty() {
                    format!("Team #{}", battle.team_id)
                } else {
                    format!("{} (Team #{})", battle.team_name, battle.team_id)
                };
                ui.text(&title);
                ui.text(format!(
                    "Arena Map #{} | Enemies: {}",
                    battle.battle_map_id,
                    battle.monsters.len(),
                ));
                ui.spacing();
                if ui.button("Win Battle [Space / Enter]") {
                    outcome = Some(true);
                }
                ui.same_line();
                if ui.button("Lose Battle") {
                    outcome = Some(false);
                }
            });
        if let Some(won) = outcome {
            self.finish_battle(won);
        }
    }

    pub(super) fn update_dialog(&mut self, bottom_inset: f32) {
        if self.anykey_latch {
            self.dismiss_dialog();
        }
        let ui = self.ui.ui();
        if let Some(dialog) = &self.dialog {
            let display = ui.io().display_size;
            let layout = &self.dialog_layouts[dialog_layout_index(display)];
            let (scale, ox, oy) = dialog_canvas(display, layout.canvas[0], layout.canvas[1]);
            let oy = oy - bottom_inset;
            let position = |rect: [f32; 4]| [ox + scale * rect[0], oy + scale * rect[1]];
            let size = |rect: [f32; 4]| [rect[2] * scale, rect[3] * scale];
            // The original label renderer places its glyphs below the XML control origin.
            let label_position = |rect| {
                let [x, y] = position(rect);
                [x, y + 3.5 * scale]
            };
            let vfs = self.asset_loader.vfs();
            let factory = self.component_factory.as_ref();
            let padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
            let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
            ui.window("pal5_dialog")
                .position([0.0, 0.0], imgui::Condition::Always)
                .size(display, imgui::Condition::Always)
                .draw_background(false)
                .no_decoration()
                .no_inputs()
                .build(|| {
                    let [x, y] = position(layout.panel);
                    let [w, h] = size(layout.panel);
                    let draw = ui.get_window_draw_list();
                    if !self.ui_atlas.draw(
                        vfs,
                        factory,
                        &draw,
                        layout.panel_pic,
                        ([x, y], [w, h]),
                        false,
                    ) {
                        draw.add_rect([x, y], [x + w, y + h], [0.03, 0.04, 0.05, 0.88])
                            .filled(true)
                            .build();
                    }
                    if let Some((pic, side)) = dialog.portrait {
                        let rect = layout.portraits[side];
                        self.ui_atlas.draw(
                            vfs,
                            factory,
                            &draw,
                            pic,
                            (position(rect), size(rect)),
                            side == 1,
                        );
                    }
                    drop(draw);
                    let _font =
                        radiance::imgui::native_game_font().map(|(font, _)| ui.push_font(font));
                    with_dialog_font(ui, |base| {
                        if !dialog.name.is_empty() {
                            ui.set_window_font_scale(scale * layout.name_size / base);
                            ui.set_cursor_pos(label_position(layout.name));
                            ui.text_colored(layout.name_color, &dialog.name);
                        }
                        let body_size = dialog.body_font_pixels(layout.body_size, scale);
                        ui.set_window_font_scale(body_size / base);
                        ui.set_cursor_pos(label_position(layout.body));
                        let _spacing =
                            ui.push_style_var(imgui::StyleVar::ItemSpacing([0.0, 6.0 * scale]));
                        render_pal5_dialog_text(
                            ui,
                            dialog.text.as_str(),
                            layout.body[2] * scale,
                            self.game == shared::GameType::PAL5Q,
                        );
                    });
                });
            border.pop();
            padding.pop();
        }
    }

    pub(in crate::openpal5) fn update_wide_screen(&self) -> f32 {
        let extent = self
            .wide_screen
            .then(|| self.rendering_engine.borrow().view_extent());
        let viewport = extent.and_then(cinematic_viewport);
        if let Some(scene) = self.scene_manager.scene() {
            let mut camera = scene.camera_mut();
            if let Some(rect) = viewport {
                camera.set_viewport(Viewport::CustomViewport(rect));
            } else if matches!(camera.viewport(), Viewport::CustomViewport(_)) {
                camera.set_viewport(Viewport::FullExtent(Rect::new(0., 0., 0., 0.)));
            }
        }
        let (Some(rect), Some((_, height))) = (viewport, extent) else {
            return 0.;
        };
        let ui = self.ui.ui();
        let [w, h] = ui.io().display_size;
        let scale = h / height as f32;
        let top = rect.y * scale;
        let bottom = (rect.y + rect.height) * scale;
        // Mask any bloom spilling out of the world viewport, underneath the UI.
        let draw = ui.get_background_draw_list();
        for (y0, y1) in [(0., top), (bottom, h)] {
            if y1 > y0 {
                draw.add_rect([0., y0], [w, y1], [0., 0., 0., 1.])
                    .filled(true)
                    .build();
            }
        }
        h - bottom
    }

    pub fn ui_dialog(
        &mut self,
        string_id: f64,
        portrait: f64,
        placement: f64,
        speaker: f64,
        name_id: f64,
        _arg6: f64,
    ) {
        self.dismiss_dialog();
        let string_id = string_id as i32;
        let text = self
            .asset_loader
            .string(string_id)
            .map(str::to_string)
            .unwrap_or_else(|| string_id.to_string());
        let name = if speaker > 0.0 {
            self.npcs
                .get(&(speaker as i32))
                .and_then(|npc| self.asset_loader.npc_name(npc.source_id))
        } else {
            self.asset_loader.npc_name(name_id as i32)
        };
        self.dialog = Some(Dialog::new(
            (speaker > 0.0).then_some(speaker as i32),
            name.unwrap_or("").to_string(),
            text,
            dialog_portrait(portrait as u32, placement as i32),
        ));
        match self.asset_loader.load_sound(string_id) {
            Ok(Some((data, codec))) => {
                let mut voice = self.audio_engine.create_source();
                voice.set_data(data, codec);
                voice.set_relative(true);
                voice.play(false);
                self.dialog_voice = Some(voice);
            }
            Ok(None) => {}
            Err(error) => log::warn!("PAL5: could not load dialogue voice {string_id}: {error}"),
        }
    }

    pub fn ui_message(&mut self, text: *const c_char) {
        self.dismiss_dialog();
        let raw = decode_gbk(text);
        let text = raw
            .trim()
            .parse::<i32>()
            .ok()
            .and_then(|id| self.asset_loader.string(id))
            .map(str::to_string)
            .unwrap_or(raw);
        self.dialog = Some(Dialog::new(None, String::new(), text, None));
    }

    pub(super) fn dismiss_dialog(&mut self) {
        self.dialog = None;
        if let Some(mut voice) = self.dialog_voice.take() {
            voice.stop();
        }
    }

    pub fn ui_dialog_t(
        &mut self,
        string_id: f64,
        sound_id: f64,
        side: f64,
        speaker: f64,
        expression: f64,
        arg6: f64,
    ) {
        self.ui_dialog(string_id, sound_id, side, speaker, expression, arg6);
    }

    pub fn ui_set_dialog_font_size(&mut self, size: f64) {
        if let Some(dialog) = &mut self.dialog {
            dialog.set_font_size(size);
        }
    }

    pub fn ui_close_start_menu(&mut self) {}

    // ---- command handlers: map -----------------------------------
}

impl Dialog {
    fn new(
        speaker: Option<i32>,
        name: String,
        text: String,
        portrait: Option<(u32, usize)>,
    ) -> Self {
        let visible_text = clean_dialog_markup(&text);
        Self {
            speaker,
            name,
            text,
            visible_text,
            font_size_px: None,
            portrait,
        }
    }

    fn set_font_size(&mut self, size: f64) {
        let pixels = size as i32;
        if pixels > 0 {
            // Retail changes the current label, but laying out a new caption
            // restores the XML size instead of inheriting this value.
            self.font_size_px = Some(pixels as f32);
        }
    }

    fn body_font_pixels(&self, design_size: f32, scale: f32) -> f32 {
        self.font_size_px.unwrap_or(design_size * scale)
    }
}

fn with_dialog_font(ui: &imgui::Ui, draw: impl FnOnce(f32)) {
    ui.set_window_font_scale(1.0);
    draw(ui.current_font_size());
    ui.set_window_font_scale(1.0);
}

pub(super) fn dialog_canvas(display: [f32; 2], width: f32, height: f32) -> (f32, f32, f32) {
    let scale = (display[0] / width).min(display[1] / height);
    (
        scale,
        (display[0] - width * scale) * 0.5,
        display[1] - height * scale,
    )
}

pub(super) fn dialog_layout_index([w, h]: [f32; 2]) -> usize {
    usize::from(w >= h * 1.5)
}

fn cinematic_viewport((width, height): (u32, u32)) -> Option<Rect> {
    let active_height = (u64::from(width) * 9 / 16) as u32;
    // Keep the full viewport if the render target cannot fit the retail sub-raster.
    (active_height > 0 && active_height < height).then(|| {
        let y = (height - active_height) / 2;
        Rect::new(0., y as f32, width as f32, active_height as f32)
    })
}

fn dialog_portrait(pic: u32, placement: i32) -> Option<(u32, usize)> {
    (pic > 0 && placement < 4).then_some((pic, usize::from(!matches!(placement, 0 | 1))))
}

pub(super) struct DialogLayout {
    pub canvas: [f32; 2],
    panel: [f32; 4],
    panel_pic: u32,
    name: [f32; 4],
    name_size: f32,
    name_color: [f32; 4],
    body: [f32; 4],
    body_size: f32,
    portraits: [[f32; 4]; 2],
}

pub(super) fn load_dialog_layouts(vfs: &MiniFs) -> [DialogLayout; 2] {
    let standard = DialogLayout {
        canvas: [1280.0, 1024.0],
        panel: [0.0, 874.0, 1280.0, 150.0],
        panel_pic: 1088,
        name: [365.0, 884.0, 280.0, 35.0],
        name_size: 28.0,
        name_color: [1.0 / 255.0, 241.0 / 255.0, 211.0 / 255.0, 1.0],
        body: [365.0, 920.0, 550.0, 104.0],
        body_size: 25.0,
        portraits: [[0.0, 526.0, 398.0, 498.0], [882.0, 526.0, 398.0, 498.0]],
    };
    let wide = DialogLayout {
        canvas: [1440.0, 900.0],
        panel: [0.0, 751.0, 1440.0, 149.0],
        panel_pic: 1203,
        name: [445.0, 760.0, 280.0, 35.0],
        body: [445.0, 796.0, 550.0, 104.0],
        portraits: [[0.0, 402.0, 398.0, 498.0], [1042.0, 402.0, 398.0, 498.0]],
        ..standard
    };
    [standard, wide].map(|fallback| {
        let path = format!("/UI/DialogBox{}.xml", fallback.canvas[0]);
        vfs.read_to_end(path)
            .ok()
            .and_then(|bytes| DialogLayout::parse(&bytes))
            .unwrap_or(fallback)
    })
}

impl DialogLayout {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let text = encoding::all::GBK
            .decode(bytes, DecoderTrap::Replace)
            .ok()?;
        let doc = roxmltree::Document::parse(&text).ok()?;
        let root = doc
            .root_element()
            .children()
            .find(|node| node.has_tag_name("Plane"))?;
        let tag = |name| root.children().find(|node| node.has_tag_name(name));
        let panel = tag("Plane1")?;
        let name = tag("LabelName")?;
        let body = tag("Label")?;
        let color = name.attribute("NormalCapFontFColor")?.parse::<i32>().ok()? as u32;
        let channel = |shift| ((color >> shift) & 255u32) as f32 / 255.0;
        let rect = |node: roxmltree::Node<'_, '_>| {
            let value = |attr| node.attribute(attr)?.parse::<f32>().ok();
            Some([
                value("Left")?,
                value("Top")?,
                value("Width")?,
                value("Height")?,
            ])
        };
        let [_, _, width, height] = rect(root)?;
        Some(Self {
            canvas: [width, height],
            panel: rect(panel)?,
            panel_pic: panel.attribute("NormalPic")?.parse().ok()?,
            name: rect(name)?,
            name_size: name.attribute("CapFontSize")?.parse().ok()?,
            name_color: [channel(16), channel(8), channel(0), channel(24)],
            body: rect(body)?,
            body_size: body.attribute("CapFontSize")?.parse().ok()?,
            portraits: [rect(tag("Title")?)?, rect(tag("Title1")?)?],
        })
    }
}

pub(super) struct UiAtlas {
    pub uvlist: UvListFile,
    textures: HashMap<String, Option<Sprite>>,
}

impl UiAtlas {
    pub fn load(vfs: &MiniFs) -> Self {
        Self {
            uvlist: vfs
                .read_to_end("/Config/uvlist.tb")
                .ok()
                .and_then(|bytes| UvListFile::read(&bytes).ok())
                .unwrap_or_default(),
            textures: HashMap::new(),
        }
    }

    pub(super) fn draw(
        &mut self,
        vfs: &MiniFs,
        factory: &dyn ComponentFactory,
        draw: &imgui::DrawListMut<'_>,
        pic: u32,
        ([x, y], [w, h]): ([f32; 2], [f32; 2]),
        mirror: bool,
    ) -> bool {
        let Some(frame) = pic
            .checked_sub(1)
            .and_then(|id| self.uvlist.entries.get(&id))
            .and_then(|entry| entry.frames.first())
        else {
            return false;
        };
        let sprite = self.textures.entry(frame.atlas.clone()).or_insert_with(|| {
            let path = format!(
                "/Texture/{}.dds",
                frame.atlas.replace('\\', "/").trim_start_matches('/')
            );
            let bytes = vfs.read_to_end(path).ok()?;
            let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Dds)
                .ok()?
                .to_rgba8();
            Some(Sprite::load_from_image(image, factory))
        });
        if let Some(sprite) = sprite {
            let (left, right) = if mirror {
                (frame.u1, frame.u0)
            } else {
                (frame.u0, frame.u1)
            };
            draw.add_image(sprite.imgui_texture_id(), [x, y], [x + w, y + h])
                .uv_min([left, frame.v0])
                .uv_max([right, frame.v1])
                .build();
        }
        sprite.is_some()
    }
}

#[cfg(test)]
mod dialog_tests {
    use super::*;

    #[test]
    fn cinematic_viewport_uses_width_and_integer_centering() {
        let rect = cinematic_viewport((1280, 800)).unwrap();
        assert_eq!(
            [rect.x, rect.y, rect.width, rect.height],
            [0., 40., 1280., 720.]
        );
        let rect = cinematic_viewport((1023, 768)).unwrap();
        assert_eq!([rect.y, rect.height], [96., 575.]);
        assert!(cinematic_viewport((1920, 1080)).is_none());
        assert!(cinematic_viewport((2560, 1080)).is_none());
        assert!(cinematic_viewport((0, 0)).is_none());
    }

    #[test]
    fn fallback_dialog_font_keeps_its_size_across_frames_and_script_overrides() {
        check_dialog_glyph_sizes(None);
    }

    fn check_dialog_glyph_sizes(native: Option<&[u8]>) {
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [1280.0, 800.0];
        let font = native.map(|data| {
            context.fonts().add_font(&[imgui::FontSource::TtfData {
                data,
                size_pixels: 25.0,
                config: Some(imgui::FontConfig {
                    glyph_ranges: imgui::FontGlyphRanges::chinese_simplified_common(),
                    ..Default::default()
                }),
            }])
        });
        context.fonts().build_rgba32_texture();

        let text = if native.is_some() { "永" } else { "A" };
        let mut height_per_px = None;
        let mut dialog = Dialog::new(None, String::new(), text.into(), None);
        let scale = 8.0 / 9.0;
        for (next_line, request, expected_px) in [
            (false, None, 25.0 * scale),
            (false, None, 25.0 * scale),
            (false, Some(22.0), 22.0),
            (false, Some(18.0), 18.0),
            (true, None, 25.0 * scale),
            (true, None, 25.0 * scale),
        ] {
            if next_line {
                dialog = Dialog::new(None, String::new(), text.into(), None);
            }
            if let Some(request) = request {
                dialog.set_font_size(request);
            }
            let ui = context.frame();
            ui.window("dialog_font_regression")
                .size([200.0, 200.0], imgui::Condition::Always)
                .no_decoration()
                .draw_background(false)
                .build(|| {
                    let _font = font.map(|font| ui.push_font(font));
                    with_dialog_font(ui, |base| {
                        ui.set_window_font_scale(scale * 28.0 / base);
                        ui.text_colored([0.0, 1.0, 0.0, 1.0], "A");
                        ui.set_window_font_scale(dialog.body_font_pixels(25.0, scale) / base);
                        render_pal5_dialog_text(ui, &dialog.text, 100.0, false);
                    });
                });
            let data = context.render();
            let vertices: Vec<_> = data
                .draw_lists()
                .flat_map(|list| list.vtx_buffer())
                .collect();
            let glyph_heights = |color| {
                let points: Vec<_> = vertices.iter().filter(|v| v.col == color).collect();
                points
                    .chunks_exact(4)
                    .map(|quad| quad[2].pos[1] - quad[0].pos[1])
                    .collect::<Vec<_>>()
            };
            let face = glyph_heights([255; 4]);
            assert_eq!(face.len(), 1);
            let ratio = *height_per_px.get_or_insert(face[0] / expected_px);
            assert!(ratio > 0.0);
            assert!((face[0] - ratio * expected_px).abs() < 0.001);
            let outline = glyph_heights([0, 0, 0, 255]);
            assert_eq!(outline.len(), 4);
            assert!(outline.iter().all(|h| (h - face[0]).abs() < 0.001));
        }
    }

    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH with the original PAL5Q installation"]
    fn installed_prequel_opening_dialog_uses_full_label_width() {
        let path = std::env::var("PAL5Q_ASSET_PATH").unwrap();
        let vfs = packfs::init_virtual_fs(path, shared::GameType::PAL5Q.pkg_key());
        let font_data = super::super::super::read_ui_font(&vfs, shared::GameType::PAL5Q).unwrap();
        let strings = encoding::all::GBK
            .decode(
                &vfs.read_to_end("/Config/Data/str.xml").unwrap(),
                DecoderTrap::Replace,
            )
            .unwrap();
        let text = strings
            .lines()
            .find(|line| line.contains("id=\"75384\""))
            .and_then(|line| line.split_once("str=\""))
            .and_then(|(_, tail)| tail.split_once('"'))
            .map(|(text, _)| text)
            .unwrap();
        let layout_xml = vfs.read_to_end("/UI/DialogBox1280.xml").unwrap();
        let layout = DialogLayout::parse(&layout_xml).unwrap();
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [1280.0, 1024.0];
        let font = context.fonts().add_font(&[imgui::FontSource::TtfData {
            data: &font_data,
            size_pixels: layout.body_size,
            config: Some(imgui::FontConfig {
                glyph_ranges: imgui::FontGlyphRanges::chinese_full(),
                ..Default::default()
            }),
        }]);
        context.fonts().build_rgba32_texture();
        let ui = context.frame();
        ui.window("opening_dialog_wrap")
            .size([800.0, 300.0], imgui::Condition::Always)
            .no_decoration()
            .draw_background(false)
            .build(|| {
                let _font = ui.push_font(font);
                let _spacing = ui.push_style_var(imgui::StyleVar::ItemSpacing([0.0, 6.0]));
                let top = ui.cursor_pos()[1];
                render_pal5_dialog_text(ui, text, layout.body[2], true);
                let height = ui.cursor_pos()[1] - top;
                assert_eq!(height, 3.0 * ui.text_line_height_with_spacing());
            })
            .unwrap();
        let data = context.render();
        let white_vertices: Vec<_> = data
            .draw_lists()
            .flat_map(|list| list.vtx_buffer())
            .filter(|vertex| vertex.col == [255; 4])
            .collect();
        let glyph_x: Vec<_> = white_vertices
            .chunks_exact(4)
            .map(|quad| quad[0].pos[0])
            .collect();
        assert_eq!(glyph_x.len(), 52);
        let breaks: Vec<_> = glyph_x
            .windows(2)
            .enumerate()
            .filter_map(|(i, x)| (x[1] < x[0]).then_some(i + 1))
            .collect();
        assert_eq!(breaks, [22, 44]);
    }

    #[test]
    fn dialog_placement_keeps_the_authored_picture_and_selects_the_correct_control() {
        assert_eq!(dialog_portrait(4054, 0), Some((4054, 0)));
        assert_eq!(dialog_portrait(117, 1), Some((117, 0)));
        assert_eq!(dialog_portrait(101, 2), Some((101, 1)));
        assert_eq!(dialog_portrait(4034, 3), Some((4034, 1)));
        assert_eq!(dialog_portrait(4034, 4), None);
        assert_eq!(dialog_portrait(0, 0), None);
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH with the original PAL5 installation"]
    fn opening_dialog_layouts_match_panel_and_portrait_atlas_records() {
        use super::super::super::start_menu::sprite_pixels;
        let path = std::env::var("PAL5_ASSET_PATH").unwrap();
        let vfs = packfs::init_virtual_fs(path, shared::GameType::PAL5.pkg_key());
        let font = vfs.read_to_end("/Config/Data/DFPGBTL5.TTF").unwrap();
        check_dialog_glyph_sizes(Some(&font));
        let atlas = UiAtlas::load(&vfs);
        let mut decoded = HashMap::new();
        for (width, panel_height, body_y) in [(1280, 150, 920.0), (1440, 149, 796.0)] {
            let xml = vfs
                .read_to_end(format!("/UI/DialogBox{width}.xml"))
                .unwrap();
            let layout = DialogLayout::parse(&xml).unwrap();
            let panel =
                sprite_pixels(&vfs, &atlas.uvlist, layout.panel_pic - 1, &mut decoded).unwrap();
            assert_eq!(panel.dimensions(), (width, panel_height));
            assert_eq!(layout.body[1], body_y);
            assert_eq!(layout.body_size, 25.0);
            assert_eq!(
                layout.portraits[1][0] + layout.portraits[1][2],
                layout.canvas[0]
            );
        }
        for (pic, sheet) in [(4054, "bq-2NPC2@"), (101, "bq-j@"), (4034, "bq-2NPC8@")] {
            assert!(
                atlas.uvlist.entries[&(pic - 1)].frames[0]
                    .atlas
                    .ends_with(sheet)
            );
            assert_eq!(
                sprite_pixels(&vfs, &atlas.uvlist, pic - 1, &mut decoded)
                    .unwrap()
                    .dimensions(),
                (398, 498),
            );
        }
    }
}

fn render_pal5_dialog_text(ui: &imgui::Ui, text: &str, width: f32, prequel: bool) {
    let mut color = [1.0, 1.0, 1.0, 1.0];
    let mut run = String::new();
    let mut runs = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if let Some((command_start, end)) = pal5_markup_command(&chars, index) {
            let command: String = chars[command_start..end].iter().collect();
            if !run.is_empty() {
                runs.push((std::mem::take(&mut run), color));
            }
            if let Some(hex) = command.strip_prefix('c') {
                if let (Some(r), Some(g), Some(b)) = (
                    parse_hex_pair(hex.get(0..2)),
                    parse_hex_pair(hex.get(2..4)),
                    parse_hex_pair(hex.get(4..6)),
                ) {
                    color = [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0];
                }
            } else if command == "r" {
                color = [1.0, 1.0, 1.0, 1.0];
            }
            index = end + 1;
            continue;
        }
        run.push(chars[index]);
        index += 1;
    }
    if !run.is_empty() {
        runs.push((run, color));
    }

    let line_width = if prequel { width } else { width - 8.0 };
    let mut x = 0.0;
    for (run, color) in runs {
        for line in run.split_inclusive('\n') {
            let has_newline = line.ends_with('\n');
            let visible = line.trim_end_matches('\n');
            for ch in visible.chars() {
                let mut glyph = [0; 4];
                let glyph = ch.encode_utf8(&mut glyph);
                let glyph_width = ui.calc_text_size(&*glyph)[0];
                if x + glyph_width > line_width {
                    x = 0.0;
                    // text_colored already left the cursor at the next row.
                    if !prequel {
                        ui.new_line();
                    }
                } else if x > 0.0 {
                    ui.same_line_with_spacing(0.0, 0.0);
                }
                let [gx, gy] = ui.cursor_screen_pos();
                let draw = ui.get_window_draw_list();
                for [dx, dy] in [[-1.0, 0.0], [1.0, 0.0], [0.0, -1.0], [0.0, 1.0]] {
                    draw.add_text([gx + dx, gy + dy], [0.0, 0.0, 0.0, 1.0], &*glyph);
                }
                drop(draw);
                ui.text_colored(color, &*glyph);
                x += glyph_width;
            }
            if has_newline {
                if !prequel || x == 0.0 {
                    ui.new_line();
                }
                x = 0.0;
            }
        }
    }
}

fn parse_hex_pair(value: Option<&str>) -> Option<u8> {
    u8::from_str_radix(value?, 16).ok()
}

/// Decode a GBK C string from the Lua side into a Rust `String`.
pub fn decode_gbk(s: *const c_char) -> String {
    if s.is_null() {
        return String::new();
    }
    let cstr = unsafe { std::ffi::CStr::from_ptr(s) };
    encoding::all::GBK
        .decode(cstr.to_bytes(), DecoderTrap::Replace)
        .unwrap_or_else(|_| String::from_utf8_lossy(cstr.to_bytes()).into_owned())
}

pub(super) fn clean_dialog_markup(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if let Some((_, end)) = pal5_markup_command(&chars, index) {
            index = end + 1;
            continue;
        }
        cleaned.push(chars[index]);
        index += 1;
    }
    cleaned
}

fn pal5_markup_command(chars: &[char], index: usize) -> Option<(usize, usize)> {
    let command_start =
        if chars.get(index) == Some(&'\u{1}') && chars.get(index + 1) == Some(&'\u{2}') {
            index + 2
        } else if chars.get(index..index + 4) == Some(&['\\', '1', '\\', '2']) {
            index + 4
        } else {
            return None;
        };
    let end = chars[command_start..].iter().position(|ch| *ch == '|')? + command_start;
    Some((command_start, end))
}
