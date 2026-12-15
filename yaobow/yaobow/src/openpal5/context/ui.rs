use std::os::raw::c_char;

use encoding::{DecoderTrap, Encoding};
use radiance::input::Key;
use radiance::rendering::Sprite;

use super::{ActiveBattle, ActiveChoice, Dialog, DialogSide, Pal5SaveData, Pal5ScriptContext};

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
            let path = Self::save_slot_path(slot);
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

    pub(super) fn update_dialog(&mut self) {
        if self.anykey_latch {
            self.dialog = None;
        }
        let ui = self.ui.ui();
        if let Some(dialog) = &self.dialog {
            let [w, h] = ui.io().display_size;
            let (scale, ox, oy) = dialog_canvas([w, h], 1440.0, 900.0);
            let panel_pos = [0.0, canvas_x(oy, scale, 751.0)];
            let panel_size = [w, 149.0 * scale];
            let name = dialog
                .speaker
                .and_then(|handle| self.npcs.get(&handle))
                .and_then(|npc| self.asset_loader.npc_name(npc.source_id))
                .unwrap_or("");
            let portrait = dialog
                .speaker
                .and_then(|handle| self.npcs.get(&handle))
                .and_then(|npc| portrait_sheet_name(npc.model_id));

            if let Some(panel_art) = self.dialog_panel.as_ref() {
                draw_dialog_panel(ui, panel_art, panel_pos, panel_size, scale);
            } else {
                let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
                ui.window("pal5_dialog_panel_fallback")
                    .position(panel_pos, imgui::Condition::Always)
                    .size(panel_size, imgui::Condition::Always)
                    .movable(false)
                    .resizable(false)
                    .collapsible(false)
                    .title_bar(false)
                    .no_decoration()
                    .bg_alpha(0.88)
                    .build(|| {});
                border.pop();
            }

            if let Some(sheet_name) = portrait {
                if !self.dialog_portraits.contains_key(sheet_name) {
                    if let Ok(image) = self.asset_loader.load_ui_image(sheet_name) {
                        self.dialog_portraits.insert(
                            sheet_name.to_string(),
                            Sprite::load_from_image(image, self.component_factory.as_ref()),
                        );
                    }
                }
                if let Some(sprite) = self.dialog_portraits.get(sheet_name) {
                    let (mut uv0, mut uv1) = portrait_uv(dialog.expression);
                    if dialog.side == DialogSide::Right {
                        std::mem::swap(&mut uv0[0], &mut uv1[0]);
                    }
                    let x = if dialog.side == DialogSide::Left {
                        0.0
                    } else {
                        1042.0
                    };
                    draw_image_window(
                        ui,
                        "pal5_dialog_portrait",
                        sprite,
                        [canvas_x(ox, scale, x), canvas_x(oy, scale, 402.0)],
                        [398.0 * scale, 498.0 * scale],
                        uv0,
                        uv1,
                    );
                }
            }

            let padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
            let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
            ui.window("pal5_dialog_text")
                .position(
                    [canvas_x(ox, scale, 445.0), canvas_x(oy, scale, 760.0)],
                    imgui::Condition::Always,
                )
                .size([550.0 * scale, 134.0 * scale], imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .draw_background(false)
                .scroll_bar(false)
                .no_decoration()
                .build(|| {
                    let _font =
                        radiance::imgui::native_game_font().map(|(font, _)| ui.push_font(font));
                    let body_y = if name.is_empty() {
                        6.0 * scale
                    } else {
                        ui.set_window_font_scale(scale * 28.0 / 25.0);
                        // DialogBox1440.xml LabelName NormalCapFontFColor="-16649773" (0xFF01F1D3).
                        ui.text_colored([1.0 / 255.0, 241.0 / 255.0, 211.0 / 255.0, 1.0], name);
                        (36.0 * scale).max(ui.text_line_height() + 6.0 * scale)
                    };
                    ui.set_window_font_scale(scale * dialog.font_size / 25.0);
                    ui.set_cursor_pos([0.0, body_y]);
                    let token = ui.push_style_var(imgui::StyleVar::ItemSpacing([0.0, 6.0 * scale]));
                    render_pal5_dialog_text(ui, dialog.text.as_str(), 550.0 * scale);
                    token.pop();
                });
            border.pop();
            padding.pop();
        }
    }

    pub(super) fn update_wide_screen(&mut self) {
        if !self.wide_screen {
            return;
        }
        let ui = self.ui.ui();
        let [w, h] = ui.io().display_size;
        let bar = (h * 0.12).min(90.0);
        let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
        for (name, y) in [
            ("pal5_letterbox_top", 0.0),
            ("pal5_letterbox_bottom", h - bar),
        ] {
            ui.window(name)
                .position([0.0, y], imgui::Condition::Always)
                .size([w, bar], imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .no_decoration()
                .draw_background(true)
                .bg_alpha(1.0)
                .build(|| {});
        }
        border.pop();
    }

    pub fn ui_dialog(
        &mut self,
        string_id: f64,
        _sound_id: f64,
        _side: f64,
        speaker: f64,
        expression: f64,
        _arg6: f64,
    ) {
        let string_id = string_id as i32;
        let text = self
            .asset_loader
            .string(string_id)
            .map(str::to_string)
            .unwrap_or_else(|| string_id.to_string());
        let visible_text = clean_dialog_markup(&text);
        self.dialog = Some(Dialog {
            speaker: Some(speaker as i32),
            text,
            visible_text,
            font_size: self.dialog_font_size,
            side: if _side != 0.0 {
                DialogSide::Right
            } else {
                DialogSide::Left
            },
            expression: expression.max(0.0) as u32,
        });
    }

    pub fn ui_message(&mut self, text: *const c_char) {
        let raw = decode_gbk(text);
        let text = raw
            .trim()
            .parse::<i32>()
            .ok()
            .and_then(|id| self.asset_loader.string(id))
            .map(str::to_string)
            .unwrap_or(raw);
        let visible_text = clean_dialog_markup(&text);
        self.dialog = Some(Dialog {
            speaker: None,
            text,
            visible_text,
            font_size: self.dialog_font_size,
            side: DialogSide::Left,
            expression: 0,
        });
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
        self.dialog_font_size = if size > 0.0 { size as f32 } else { 25.0 };
    }

    pub fn ui_close_start_menu(&mut self) {}

    // ---- command handlers: map -----------------------------------
}

pub(super) fn dialog_canvas(display: [f32; 2], width: f32, height: f32) -> (f32, f32, f32) {
    let scale = (display[0] / width).min(display[1] / height);
    (
        scale,
        (display[0] - width * scale) * 0.5,
        display[1] - height * scale,
    )
}

fn canvas_x(origin: f32, scale: f32, value: f32) -> f32 {
    origin + value * scale
}

fn draw_image_window(
    ui: &imgui::Ui,
    name: &str,
    sprite: &Sprite,
    position: [f32; 2],
    size: [f32; 2],
    uv0: [f32; 2],
    uv1: [f32; 2],
) {
    let padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
    ui.window(name)
        .position(position, imgui::Condition::Always)
        .size(size, imgui::Condition::Always)
        .movable(false)
        .resizable(false)
        .collapsible(false)
        .title_bar(false)
        .draw_background(false)
        .scroll_bar(false)
        .no_decoration()
        .build(|| {
            imgui::Image::new(sprite.imgui_texture_id(), size)
                .uv0(uv0)
                .uv1(uv1)
                .build(ui);
        });
    border.pop();
    padding.pop();
}

fn draw_nine_slice(
    ui: &imgui::Ui,
    tex_id: imgui::TextureId,
    origin: [f32; 2],
    size: [f32; 2],
    uv_min: [f32; 2],
    uv_max: [f32; 2],
    uv_border: [f32; 2],
    px_border: f32,
) {
    let bx = px_border.min(size[0] * 0.45);
    let by = px_border.min(size[1] * 0.45);
    let xs = [
        (
            origin[0],
            origin[0] + bx,
            uv_min[0],
            uv_min[0] + uv_border[0],
        ),
        (
            origin[0] + bx,
            origin[0] + size[0] - bx,
            uv_min[0] + uv_border[0],
            uv_max[0] - uv_border[0],
        ),
        (
            origin[0] + size[0] - bx,
            origin[0] + size[0],
            uv_max[0] - uv_border[0],
            uv_max[0],
        ),
    ];
    let ys = [
        (
            origin[1],
            origin[1] + by,
            uv_min[1],
            uv_min[1] + uv_border[1],
        ),
        (
            origin[1] + by,
            origin[1] + size[1] - by,
            uv_min[1] + uv_border[1],
            uv_max[1] - uv_border[1],
        ),
        (
            origin[1] + size[1] - by,
            origin[1] + size[1],
            uv_max[1] - uv_border[1],
            uv_max[1],
        ),
    ];
    for (y0, y1, v0, v1) in ys {
        if y1 <= y0 {
            continue;
        }
        for (x0, x1, u0, u1) in xs {
            if x1 <= x0 {
                continue;
            }
            ui.set_cursor_pos([x0, y0]);
            imgui::Image::new(tex_id, [x1 - x0, y1 - y0])
                .uv0([u0, v0])
                .uv1([u1, v1])
                .build(ui);
        }
    }
}

fn draw_dialog_panel(
    ui: &imgui::Ui,
    sprite: &Sprite,
    position: [f32; 2],
    size: [f32; 2],
    scale: f32,
) {
    let padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
    ui.window("pal5_dialog_panel")
        .position(position, imgui::Condition::Always)
        .size(size, imgui::Condition::Always)
        .movable(false)
        .resizable(false)
        .collapsible(false)
        .title_bar(false)
        .draw_background(false)
        .scroll_bar(false)
        .no_decoration()
        .build(|| {
            let tex_id = sprite.imgui_texture_id();
            // dhk@.dds (256x256) packs the dark translucent rounded panel in [0..200, 0..100]
            // and the thin cyan lattice border in [112..201, 120..209].
            draw_nine_slice(
                ui,
                tex_id,
                [0.0, 0.0],
                size,
                [0.0, 0.0],
                [200.0 / 256.0, 100.0 / 256.0],
                [20.0 / 256.0, 20.0 / 256.0],
                (18.0 * scale).clamp(8.0, 20.0),
            );
            let inset = (4.0 * scale).clamp(2.0, 6.0);
            draw_nine_slice(
                ui,
                tex_id,
                [inset, inset],
                [
                    (size[0] - 2.0 * inset).max(1.0),
                    (size[1] - 2.0 * inset).max(1.0),
                ],
                [112.0 / 256.0, 120.0 / 256.0],
                [201.0 / 256.0, 209.0 / 256.0],
                [16.0 / 256.0, 16.0 / 256.0],
                (16.0 * scale).clamp(8.0, 18.0),
            );
        });
    border.pop();
    padding.pop();
}

pub(super) fn portrait_sheet_name(model_id: i32) -> Option<&'static str> {
    Some(match model_id {
        1 => "bq-l@",
        2 => "bq-t@",
        4 => "bq-l@",
        8 => "bq-m@",
        104 => "bq-2NPC2@",
        106 => "bq-2NPC8@",
        _ => return None,
    })
}

pub(super) fn portrait_uv(expression: u32) -> ([f32; 2], [f32; 2]) {
    // Portrait atlases (bq-*.dds) are 2048x2048 with 5x4 cells on a 400x500px grid
    // and 398x498px active regions (matching uvlist.tb).
    let columns = 5u32;
    let index = expression.min(19);
    let column = index % columns;
    let row = index / columns;
    let u0 = (column * 400) as f32 / 2048.0;
    let u1 = (column * 400 + 398) as f32 / 2048.0;
    let v0 = (row * 500 + 2) as f32 / 2048.0;
    let v1 = (row * 500 + 500) as f32 / 2048.0;
    ([u0, v0], [u1, v1])
}

fn render_pal5_dialog_text(ui: &imgui::Ui, text: &str, width: f32) {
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

    let mut x = 0.0;
    for (run, color) in runs {
        for line in run.split_inclusive('\n') {
            let has_newline = line.ends_with('\n');
            let visible = line.trim_end_matches('\n');
            for ch in visible.chars() {
                let mut glyph = [0; 4];
                let glyph = ch.encode_utf8(&mut glyph);
                let glyph_width = ui.calc_text_size(&*glyph)[0];
                if x + glyph_width > width - 8.0 {
                    x = 0.0;
                    ui.new_line();
                } else if x > 0.0 {
                    ui.same_line_with_spacing(0.0, 0.0);
                }
                ui.text_colored(color, &*glyph);
                x += glyph_width;
            }
            if has_newline {
                ui.new_line();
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
