use std::{collections::HashMap, os::raw::c_char, rc::Rc};

use common::store_ext::StoreExt2;
use fileformats::pal5::uvlist::UvListFile;
use mini_fs::MiniFs;
use radiance::comdef::ISceneExt;
use radiance::input::Key;
use radiance::math::Rect;
use radiance::rendering::{ComponentFactory, Sprite};
use radiance::scene::Viewport;
use radiance::ui::{
    ControlKind, ImmediateFrameMetrics, ImmediateUi, ImmediateWindowOptions, UiDrawLayer, UiEvent,
    UiFont, UiNode, UiPaintContext, UiPointer, UiRect, UiSprite, UiSurface, UiTree, UiVisual,
};

use super::pause_screen::{PauseCommand, PauseModel, TitleRow};
use super::{ActiveBattle, ActiveChoice, Dialog, Pal5SaveData, Pal5ScriptContext};

impl Pal5ScriptContext {
    pub fn ui_show_pic_dialog(&mut self, picture: f64, caption: f64) {
        let (Some(pic), Some(caption_id)) = (super::title_arg(picture), super::title_arg(caption))
        else {
            log::warn!("PAL5: invalid ShowPicDlg({picture}, {caption})");
            return;
        };
        let pic = u32::try_from(pic as f32 as i32).unwrap_or_default();
        let caption_id = caption_id as f32 as i32;
        let mode = PictureDialogMode::for_script(self.game, caption_id);
        let display = self.ui.frame_input().viewport.size;
        let variant = crate::openpal5::ui::xml::LayoutVariant::for_display(display[0], display[1]);
        let stem = mode.layout_stem();
        let vfs = self.asset_loader.vfs();
        let raw = vfs
            .read_to_end(format!("/UI/{stem}{}.xml", variant.suffix()))
            .or_else(|_| vfs.read_to_end(format!("/UI/{stem}.xml")));
        let Some(layout) = raw.ok().and_then(|raw| parse_picture_dialog(&raw, mode)) else {
            log::warn!("PAL5: unable to open ShowPicDlg without valid {stem} layout");
            return;
        };
        let factory = self.component_factory.as_ref();
        if self.ui_atlas.sprite_frame(vfs, factory, pic).is_none() {
            log::warn!("PAL5: missing ShowPicDlg picture {picture}");
        }
        if self
            .ui_atlas
            .sprite_frame(vfs, factory, layout.close_pics.0)
            .is_none()
        {
            log::warn!("PAL5: unable to open ShowPicDlg without its close-button picture");
            return;
        }
        let caption = match mode {
            PictureDialogMode::Framed if caption_id != 0 => {
                match self.asset_loader.string(caption_id) {
                    Some(caption) => clean_dialog_markup(caption),
                    None => {
                        log::warn!("PAL5: missing ShowPicDlg caption {caption_id}");
                        String::new()
                    }
                }
            }
            _ => String::new(),
        };
        let tree = layout.make_tree(!caption.is_empty());
        self.picture_dialog = Some(PictureDialog {
            pic,
            caption,
            layout,
            opacity: 0,
            tree,
        });
    }

    pub(super) fn update_picture_dialog(&mut self, delta_sec: f32) {
        let Some(dialog) = &mut self.picture_dialog else {
            return;
        };
        dialog.opacity = dialog
            .opacity
            .saturating_add((delta_sec * 254.0 * 3.0).max(1.0) as u8);
        let input = self.ui.frame_input();
        let display = input.viewport.size;
        let (scale, ox, bottom) = dialog_canvas(display, 1024.0, 768.0);
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let origin = match &dialog.layout.art {
            PictureDialogArt::Framed { .. } => [ox, bottom * 0.5],
            PictureDialogArt::Centered { canvas } => [
                (display[0] - canvas.width * scale) * 0.5,
                (display[1] - canvas.height * scale) * 0.5,
            ],
        };
        let vfs = self.asset_loader.vfs();
        let factory = self.component_factory.as_ref();
        let mut sprites = Vec::with_capacity(5);
        let mut load = |pic| self.ui_atlas.bind_sprite(vfs, factory, pic, &mut sprites);
        let background = match &dialog.layout.art {
            PictureDialogArt::Framed { background, .. } => load(background.0),
            _ => None,
        };
        let (normal, hover, pressed) = dialog.layout.close_pics;
        let art = [
            background,
            load(dialog.pic),
            load(normal),
            load(hover),
            load(pressed),
        ];
        let accepts_input = self.help_dialog.is_none();
        let mut clicked = false;
        let opts = ImmediateWindowOptions::fullscreen_overlay(display);
        self.ui
            .with_immediate_window("pal5_script_picture", opts, |ui| {
                let pointer = script_window_pointer(ui, input.pointer, accepts_input);
                clicked = ui.with_native_game_font(|| {
                    ui.with_window_sprite_table_surface(&sprites, |surface| {
                        dialog.present(surface, origin, scale, pointer, art)
                    })
                });
            });
        if clicked {
            let sound = dialog.layout.close_sound;
            self.picture_dialog = None;
            if let Some(sound) = sound {
                self.global_play_sound(f64::from(sound), 100.0);
            }
        }
    }

    pub fn ui_show_count(&mut self, flag: f64, show: f64) {
        let (Some(flag_id), Some(visible)) = (super::title_arg(flag), super::title_arg(show))
        else {
            log::warn!("PAL5: invalid ShowCount({flag}, {show})");
            return;
        };
        if visible != 0 && self.count_dialog_layout.is_none() {
            log::warn!("PAL5: unable to display ShowCount without a valid /UI/CountDlg.xml");
        }
        self.count_dialog_flag = (visible != 0).then_some(flag_id as f32 as i32);
    }

    pub(super) fn draw_count_dialog(&mut self) {
        let (Some(flag), Some(layout)) = (self.count_dialog_flag, &mut self.count_dialog_layout)
        else {
            return;
        };
        let display = self.ui.frame_input().viewport.size;
        let mut sprites = Vec::with_capacity(2);
        layout.prepare(display, count_picture_ids(&self.flags, flag), |pic| {
            self.ui_atlas.bind_sprite(
                self.asset_loader.vfs(),
                self.component_factory.as_ref(),
                u32::try_from(pic).ok()?,
                &mut sprites,
            )
        });
        self.ui
            .with_sprite_table_surface(UiDrawLayer::Background, 0., &sprites, |surface| {
                layout.paint(surface);
            });
    }

    pub fn ui_show_timer_dialog(&mut self, show: f64, seconds: f64) {
        let Some(show) = super::title_arg(show) else {
            log::warn!("PAL5: invalid ShowTimerDlg visibility {show}");
            return;
        };
        if show == 0 {
            self.timer_dialog_seconds = None;
            return;
        }
        let Some(seconds) = super::title_arg(seconds) else {
            log::warn!("PAL5: invalid ShowTimerDlg duration {seconds}");
            return;
        };
        if self.timer_dialog_layout.is_none() {
            log::warn!("PAL5: unable to display ShowTimerDlg without a valid /UI/TimerDlg.xml");
        }
        self.timer_dialog_seconds = Some(seconds as f32);
    }

    pub(super) fn update_timer_dialog(&mut self, delta_sec: f32) {
        let Some(remaining) = &mut self.timer_dialog_seconds else {
            return;
        };
        let paused =
            !self.scene_loaded || self.pause_menu_open || self.script_schedule.timers_paused;
        let caption = timer_dialog_caption(remaining, if paused { 0.0 } else { delta_sec });
        let Some(layout) = &self.timer_dialog_layout else {
            return;
        };
        let display = self.ui.frame_input().viewport.size;
        let (scale, ox, oy) = dialog_canvas(display, layout.canvas[0], layout.canvas[1]);
        let opts = ImmediateWindowOptions::fullscreen_overlay(display).no_inputs(true);
        self.ui
            .with_immediate_window("pal5_timer_dialog", opts, |ui| {
                ui.with_native_game_font(|| {
                    ui.with_window_surface(|surface| {
                        layout.paint(surface, &caption, [ox, oy], scale)
                    });
                });
            });
    }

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
        self.active_choice = Some(ActiveChoice::new(
            prompt,
            flag_id as i32,
            callback_script_id.max(0.0) as u32,
            options,
        ));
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
        self.active_choice = Some(ActiveChoice::new(
            prompt,
            flag_id,
            callback_script_id,
            options,
        ));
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
            tree: battle_bridge_tree(),
        });
        self.script_game_state = super::ScriptGameState::Battle;
    }

    pub fn finish_battle(&mut self, won: bool) {
        let Some(battle) = self.active_battle.take() else {
            return;
        };
        self.script_game_state = super::ScriptGameState::Field;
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

    fn party_member_display_name(&self, id: i32) -> &'static str {
        if self.game == shared::GameType::PAL5Q {
            return match id {
                1 => "夏侯瑾轩",
                2 => "瑕",
                4 => "姜承",
                8 => "暮菖兰",
                16 => "谢沧行",
                32 => "皇甫卓",
                64 => "龙溟",
                128 => "凌波",
                256 => "厉岩",
                512 => "结萝",
                _ => "队友",
            };
        }
        match id {
            1 | 101 => "姜云凡",
            2 | 104 => "小蛮",
            4 | 103 => "龙幽",
            8 | 102 => "唐雨柔",
            _ => "队友",
        }
    }

    pub(super) fn update_pause_menu(&mut self, escape: bool) {
        if !self.pause_menu_open {
            return;
        }
        let map_name = self.current_scene_name();
        let progress = self.flags.get(&5001).copied().unwrap_or(0);
        let money = self.money;
        let party_label = if self.party.is_empty() {
            if self.game == shared::GameType::PAL5Q {
                "—".to_string()
            } else {
                "姜云凡".to_string()
            }
        } else {
            self.party
                .iter()
                .map(|&id| self.party_member_display_name(id))
                .collect::<Vec<_>>()
                .join(" / ")
        };
        let definitions = self.asset_loader.titles();
        let titles = (self.game == shared::GameType::PAL5Q && !self.party.is_empty()).then(|| {
            self.party
                .iter()
                .map(|&role| {
                    let current = self.equipped_titles.get(role);
                    let preview = match current {
                        Some(id) => definitions
                            .get(&id)
                            .map(|title| title.name.clone())
                            .unwrap_or_else(|| format!("称号 #{id}")),
                        None => "未装备".into(),
                    };
                    let mut choices = Vec::new();
                    if self.pause_screen.title_picker_role() == Some(role) {
                        choices.push((None, "未装备".into()));
                        choices.extend(definitions.iter().filter_map(|(&id, title)| {
                            self.title_progress
                                .can_equip(role, id, title)
                                .then(|| (Some(id), title.name.clone()))
                        }));
                    }
                    TitleRow {
                        role,
                        name: self.party_member_display_name(role),
                        current,
                        preview,
                        choices,
                    }
                })
                .collect()
        });
        let model = PauseModel {
            scene: format!("场景: {map_name}   主线进度: {progress}"),
            party: format!("队伍: {party_label}   金钱: {money} 文"),
            summaries: &self.pause_slot_summaries,
            titles,
            titles_available: !definitions.is_empty(),
            status: self.pause_status_msg.as_deref(),
        };
        match self.pause_screen.render(&*self.ui, &model, escape) {
            Some(PauseCommand::Equip(role, title)) => {
                if !self
                    .equipped_titles
                    .select(role, title, &self.title_progress, definitions)
                {
                    self.pause_status_msg = Some("无法装备此称号".into());
                }
            }
            Some(PauseCommand::Save(slot)) => match self.save_to_slot(slot) {
                Ok(_) => {
                    self.refresh_pause_slot_summaries();
                    self.pause_status_msg = Some(format!("已保存到存档 {slot}"));
                }
                Err(e) => {
                    self.pause_status_msg = Some(format!("保存存档 {slot} 失败: {e}"));
                }
            },
            Some(PauseCommand::Load(slot)) => {
                if let Err(e) = self.load_from_slot(slot) {
                    self.pause_status_msg = Some(format!("读取存档 {slot} 失败: {e}"));
                }
            }
            Some(PauseCommand::Resume) => {
                self.pause_menu_open = false;
                self.pause_screen.reset();
                self.pause_status_msg = None;
            }
            None => {}
        }
    }

    pub(super) fn update_choice(&mut self) {
        let accepts_input = !self.script_picture_modal_open();
        let Some(choice) = &mut self.active_choice else {
            return;
        };
        let mut picked: Option<usize> = None;
        if accepts_input {
            let input = self.input_engine.borrow();
            let pressed = |key| input.get_key_state(key).pressed();
            picked = choice.keyboard(
                pressed(Key::Up) || pressed(Key::W),
                pressed(Key::Down) || pressed(Key::S),
                pressed(Key::Escape),
                pressed(Key::Space) || pressed(Key::GamePadSouth),
            );
        }

        let input = self.ui.frame_input();
        let opts = ImmediateWindowOptions::centered_modal(input.viewport.size);
        self.ui
            .with_immediate_window("pal5_choice_dialog", opts, |ui| {
                ui.with_native_game_font(|| {
                    picked = choice
                        .present_window(ui, input.pointer, accepts_input)
                        .or(picked);
                });
            });

        if let Some(one_based) = picked {
            self.finish_choice(one_based);
        }
    }

    pub(super) fn update_battle(&mut self) {
        let accepts_input = self.active_choice.is_none() && !self.script_picture_modal_open();
        let Some(battle) = &mut self.active_battle else {
            return;
        };
        let input = self.ui.frame_input();
        let keyboard_win = self.anykey_latch && accepts_input;
        let mut outcome = keyboard_win.then_some(true);
        let opts = ImmediateWindowOptions::centered_modal(input.viewport.size);
        self.ui
            .with_immediate_window("pal5_battle_bridge", opts, |ui| {
                ui.with_native_game_font(|| {
                    outcome = battle
                        .present_window(ui, input.pointer, accepts_input)
                        .or(outcome);
                });
            });
        if let Some(won) = outcome {
            self.finish_battle(won);
        }
    }

    pub(super) fn update_dialog(&mut self, delta_sec: f32, bottom_inset: f32) {
        let timed_out = self
            .dialog
            .as_mut()
            .and_then(|dialog| dialog.timeout.as_mut())
            .is_some_and(|timeout| timeout.advance(delta_sec));
        if timed_out {
            self.dismiss_dialog();
        }
        if let Some(dialog) = &self.dialog {
            let display = self.ui.frame_input().viewport.size;
            let layout = &mut self.dialog_layouts[dialog_layout_index(display)];
            let (scale, ox, oy) = dialog_canvas(display, layout.canvas[0], layout.canvas[1]);
            if !scale.is_finite() || scale <= 0. {
                return;
            }
            let vfs = self.asset_loader.vfs();
            let factory = self.component_factory.as_ref();
            let mut sprites = Vec::new();
            let panel = self
                .ui_atlas
                .bind_sprite(vfs, factory, layout.panel_pic, &mut sprites);
            let portrait = dialog.portrait.and_then(|(pic, side)| {
                let mut sprite = self.ui_atlas.bind_sprite(vfs, factory, pic, &mut sprites)?;
                if side == 1 {
                    sprite.uv.swap(0, 2);
                }
                Some(sprite)
            });
            layout.prepare_portrait(dialog.portrait, self.dialog_head_size);
            let opts = ImmediateWindowOptions::fullscreen_overlay(display)
                .no_inputs(true)
                .window_border_size(0.0);
            self.ui.with_immediate_window("pal5_dialog", opts, |ui| {
                ui.with_native_game_font(|| {
                    ui.with_window_sprite_table_surface(&sprites, |surface| {
                        layout.paint(
                            surface,
                            dialog,
                            [ox, oy - bottom_inset],
                            scale,
                            panel,
                            portrait,
                        );
                    });
                });
            });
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
        let [w, h] = self.ui.frame_input().viewport.size;
        let scale = h / height as f32;
        let top = rect.y * scale;
        let bottom = (rect.y + rect.height) * scale;
        // Mask any bloom spilling out of the world viewport, underneath the UI.
        self.ui.with_surface(UiDrawLayer::Background, |surface| {
            for (y0, y1) in [(0., top), (bottom, h)] {
                if y1 > y0 {
                    surface.draw_rect_filled(
                        radiance::ui::UiRect::new(0., y0, w, y1 - y0),
                        [0., 0., 0., 1.],
                        0.,
                    );
                }
            }
        });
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

    pub fn global_enable_skip_dialog(&mut self, enabled: f64) {
        self.dialog_skip_enabled = enabled.trunc() == 1.0;
    }

    pub fn ui_dialog_t(
        &mut self,
        string_id: f64,
        sound_id: f64,
        side: f64,
        speaker: f64,
        expression: f64,
        arg6: f64,
        seconds: f64,
    ) {
        let seconds = seconds as f32;
        if !seconds.is_finite() {
            log::warn!("PAL5: invalid ui.Dialog_t duration {seconds}");
            return;
        }
        self.ui_dialog(string_id, sound_id, side, speaker, expression, arg6);
        if let Some(dialog) = &mut self.dialog {
            dialog.timeout = super::DialogTimeout::new(seconds);
        }
    }

    pub fn ui_set_dialog_font_size(&mut self, size: f64) {
        if let Some(dialog) = &mut self.dialog {
            dialog.set_font_size(size);
        }
    }

    pub fn ui_set_dialog_head_size(&mut self, width_or_pic: f64, height: Option<f64>) {
        let width_or_pic = width_or_pic as i32;
        let size = match height {
            Some(height) => {
                let height = height as i32;
                (width_or_pic > 0 && height > 0).then_some([width_or_pic as f32, height as f32])
            }
            None => self.ui_atlas.sprite_size(
                self.asset_loader.vfs(),
                self.component_factory.as_ref(),
                width_or_pic.max(0) as u32,
            ),
        };
        if let Some(size) = size {
            self.dialog_head_size = Some(size);
        } else {
            log::warn!("PAL5Q: invalid SetDialogHeadSize arguments ({width_or_pic}, {height:?})");
        }
    }

    pub fn ui_close_start_menu(&mut self) {}

    // ---- command handlers: map -----------------------------------
}

impl super::DialogTimeout {
    fn new(seconds: f32) -> Option<Self> {
        (f64::from(seconds) > 0.1).then_some(Self {
            duration: seconds,
            elapsed: 0.0,
        })
    }

    fn advance(&mut self, delta_sec: f32) -> bool {
        self.elapsed += delta_sec;
        self.elapsed >= self.duration
    }
}

impl Dialog {
    fn new(
        speaker: Option<i32>,
        name: String,
        text: String,
        portrait: Option<(u32, usize)>,
    ) -> Self {
        let text = text.replace("\\n", "\n");
        let visible_text = clean_dialog_markup(&text);
        Self {
            speaker,
            name,
            text,
            visible_text,
            font_size_px: None,
            portrait,
            timeout: None,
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

const CHOICE_PROMPT: u32 = 0;
const CHOICE_SEPARATOR: u32 = 1;
const CHOICE_FIRST_OPTION: u32 = 2;

const BATTLE_HEADING: &str = "PAL5 Battle Encounter";
const BATTLE_WIN: &str = "Win Battle [Space / Enter]";
const BATTLE_LOSE: &str = "Lose Battle";
const BATTLE_WIN_NODE: u32 = 4;
const BATTLE_LOSE_NODE: u32 = 5;

fn battle_bridge_tree() -> UiTree {
    UiTree::from_roots(vec![
        script_overlay_node(0, "Battle heading", UiRect::default(), false),
        script_overlay_node(1, "Separator", UiRect::default(), false),
        script_overlay_node(2, "Enemy team", UiRect::default(), false),
        script_overlay_node(3, "Arena and enemy count", UiRect::default(), false),
        script_text_button_node(BATTLE_WIN_NODE, BATTLE_WIN),
        script_text_button_node(BATTLE_LOSE_NODE, BATTLE_LOSE),
    ])
}

impl ActiveBattle {
    fn present_window(
        &mut self,
        ui: &ImmediateUi<'_>,
        pointer: UiPointer,
        accepts_input: bool,
    ) -> Option<bool> {
        let team = if self.team_name.is_empty() {
            format!("Team #{}", self.team_id)
        } else {
            format!("{} (Team #{})", self.team_name, self.team_id)
        };
        let arena = format!(
            "Arena Map #{} | Enemies: {}",
            self.battle_map_id,
            self.monsters.len(),
        );
        let labels = [BATTLE_HEADING, "", &team, &arena, BATTLE_WIN, BATTLE_LOSE];
        let style = ui.frame_metrics();
        let [heading, _, team, arena, win, lose] = labels.map(|label| ui.calc_text_size(label));
        let win = script_text_button_size(&style, win);
        let lose = script_text_button_size(&style, lose);
        let [sx, sy] = style.item_spacing;
        let button_x = win[0] + sx;
        let width = heading[0]
            .max(team[0])
            .max(arena[0])
            .max(button_x + lose[0]);
        let separator_y = heading[1] + sy;
        let team_y = separator_y + 1. + sy;
        let arena_y = team_y + team[1] + sy;
        let button_y = arena_y + arena[1] + 2. * sy;
        let rects = [
            UiRect::new(0., 0., heading[0], heading[1]),
            UiRect::new(0., separator_y, width, 1.),
            UiRect::new(0., team_y, team[0], team[1]),
            UiRect::new(0., arena_y, arena[0], arena[1]),
            UiRect::new(0., button_y, win[0], win[1]),
            UiRect::new(button_x, button_y, lose[0], lose[1]),
        ];
        for (node, rect) in self.tree.roots_mut().iter_mut().zip(rects) {
            node.rect = rect;
        }
        let origin = ui.cursor_screen_pos();
        ui.dummy([width, button_y + win[1].max(lose[1])]);
        let pointer = script_window_pointer(ui, pointer, accepts_input);
        let font_size = ui.current_font_size();
        ui.with_window_surface(|surface| {
            let (frame, events) = self
                .tree
                .update_frame(surface, origin, [1.; 2], pointer, None);
            self.tree
                .paint_frame_scoped(surface, &frame, &|scope, ctx| {
                    let text = labels[ctx.id as usize];
                    match ctx.id {
                        1 => scope.fill_rect(scope.local_bounds(), style.separator_color, 0.),
                        BATTLE_WIN_NODE | BATTLE_LOSE_NODE => {
                            paint_script_text_button(scope, ctx, &style, font_size, text);
                        }
                        id => {
                            let color = if id == 0 {
                                [1., 0.85, 0.3, 1.]
                            } else {
                                style.text_color
                            };
                            scope.text(UiFont::Current, [0.; 2], Some(font_size), color, text);
                        }
                    }
                });
            events.iter().find_map(|event| match event {
                UiEvent::Clicked {
                    id: BATTLE_WIN_NODE,
                    ..
                } => Some(true),
                UiEvent::Clicked {
                    id: BATTLE_LOSE_NODE,
                    ..
                } => Some(false),
                _ => None,
            })
        })
    }
}

fn script_text_button_node(id: u32, label: &str) -> UiNode {
    let mut node = script_overlay_node(id, label, UiRect::default(), true);
    node.press_visual_requires_hover = true;
    node.clip_custom_paint = true;
    node
}

fn script_text_button_size(style: &ImmediateFrameMetrics, [w, h]: [f32; 2]) -> [f32; 2] {
    [
        w + 2. * style.frame_padding[0],
        h + 2. * style.frame_padding[1],
    ]
}

fn paint_script_text_button(
    scope: &radiance::ui::UiPaintScope<'_>,
    ctx: UiPaintContext,
    style: &ImmediateFrameMetrics,
    font_size: f32,
    text: &str,
) {
    let rect = scope.local_bounds();
    let fill = if ctx.pressed {
        style.button_active_color
    } else if ctx.hovered {
        style.button_hovered_color
    } else {
        style.button_color
    };
    scope.fill_rect(rect, fill, style.frame_rounding);
    if style.frame_border_size > 0. {
        scope.stroke_rect(
            rect,
            style.border_color,
            style.frame_border_size,
            style.frame_rounding,
        );
    }
    scope.text(
        UiFont::Current,
        style.frame_padding,
        Some(font_size),
        style.text_color,
        text,
    );
}

impl ActiveChoice {
    fn new(prompt: String, flag_id: i32, callback_script_id: u32, options: Vec<String>) -> Self {
        let mut nodes = Vec::with_capacity(options.len() + 2);
        if !prompt.is_empty() {
            nodes.extend([
                script_overlay_node(CHOICE_PROMPT, "Choice prompt", UiRect::default(), false),
                script_overlay_node(CHOICE_SEPARATOR, "Separator", UiRect::default(), false),
            ]);
        }
        nodes.extend(options.iter().enumerate().map(|(index, label)| {
            script_text_button_node(CHOICE_FIRST_OPTION + index as u32, label)
        }));
        Self {
            prompt,
            flag_id,
            callback_script_id,
            options,
            selected: 0,
            tree: UiTree::from_roots(nodes),
        }
    }

    fn keyboard(&mut self, up: bool, down: bool, escape: bool, confirm: bool) -> Option<usize> {
        let count = self.options.len().max(1);
        if up {
            self.selected = (self.selected + count - 1) % count;
        }
        if down {
            self.selected = (self.selected + 1) % count;
        }
        if escape {
            Some(count)
        } else {
            confirm.then_some(self.selected + 1)
        }
    }

    fn present_window(
        &mut self,
        ui: &ImmediateUi<'_>,
        pointer: UiPointer,
        accepts_input: bool,
    ) -> Option<usize> {
        let metrics = ui.frame_metrics();
        let labels: Vec<_> = self
            .options
            .iter()
            .enumerate()
            .map(|(index, label)| {
                let label = label
                    .split_once("##")
                    .map_or(label.as_str(), |(visible, _)| visible);
                let marker = if index == self.selected { "> " } else { "  " };
                format!("{marker}{label}")
            })
            .collect();
        let extent = self.layout(&metrics, &labels, |text| ui.calc_text_size(text));
        let origin = ui.cursor_screen_pos();
        // Only reserve auto-size space; the retained tree owns all content and controls.
        ui.dummy(extent);
        let pointer = script_window_pointer(ui, pointer, accepts_input);
        ui.with_window_surface(|surface| {
            self.present(
                surface,
                origin,
                pointer,
                &metrics,
                ui.current_font_size(),
                &labels,
            )
        })
    }

    fn layout(
        &mut self,
        style: &ImmediateFrameMetrics,
        labels: &[String],
        mut measure: impl FnMut(&str) -> [f32; 2],
    ) -> [f32; 2] {
        let mut width = 0_f32;
        let mut y = 0.;
        for node in self.tree.roots_mut() {
            let [w, h] = match node.id {
                CHOICE_PROMPT => measure(&self.prompt),
                CHOICE_SEPARATOR => [0., 1.],
                id => script_text_button_size(
                    style,
                    measure(&labels[(id - CHOICE_FIRST_OPTION) as usize]),
                ),
            };
            node.rect = UiRect::new(0., y, w, h);
            width = width.max(w);
            y += h + style.item_spacing[1];
        }
        if let Some(separator) = self.tree.node_mut(CHOICE_SEPARATOR) {
            separator.rect.width = width;
        }
        [width, (y - style.item_spacing[1]).max(0.)]
    }

    fn present(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        pointer: UiPointer,
        style: &ImmediateFrameMetrics,
        font_size: f32,
        labels: &[String],
    ) -> Option<usize> {
        let (frame, events) = self
            .tree
            .update_frame(surface, origin, [1.; 2], pointer, None);
        self.tree
            .paint_frame_scoped(surface, &frame, &|scope, ctx| {
                let rect = scope.local_bounds();
                match ctx.id {
                    CHOICE_PROMPT => {
                        scope.text(
                            UiFont::Current,
                            [0.; 2],
                            Some(font_size),
                            style.text_color,
                            &self.prompt,
                        );
                    }
                    CHOICE_SEPARATOR => scope.fill_rect(rect, style.separator_color, 0.),
                    id => paint_script_text_button(
                        scope,
                        ctx,
                        style,
                        font_size,
                        &labels[(id - CHOICE_FIRST_OPTION) as usize],
                    ),
                }
            });
        events.iter().find_map(|event| match event {
            UiEvent::Clicked { id, .. } if *id >= CHOICE_FIRST_OPTION => {
                Some((*id - CHOICE_FIRST_OPTION) as usize + 1)
            }
            _ => None,
        })
    }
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
    tree: UiTree,
}

pub(super) struct TimerDialogLayout {
    canvas: [f32; 2],
    time: TimerLabel,
    label: Option<TimerLabel>,
    tree: UiTree,
}

impl TimerDialogLayout {
    fn paint(&self, surface: &dyn UiSurface, caption: &str, origin: [f32; 2], scale: f32) {
        if !scale.is_finite() || scale <= 0. {
            return;
        }
        let labels = std::iter::once((&self.time, caption))
            .chain(self.label.iter().map(|label| (label, label.text.as_str())));
        let mut text = [(None, [0.; 2]); 2];
        for ((entry, node), (label, value)) in text.iter_mut().zip(self.tree.roots()).zip(labels) {
            let [tw, th] = surface.measure_text_with_font(
                UiFont::Current,
                Some(label.font_size * scale),
                0.,
                value,
            );
            *entry = (
                Some((label, value)),
                [
                    (node.rect.width - tw / scale) * label.align_x,
                    (node.rect.height - th / scale) * label.align_y,
                ],
            );
        }
        let frame = self.tree.artwork_frame(origin, scale, None, None);
        self.tree
            .paint_frame_scoped(surface, &frame, &|scope, ctx| {
                if let (Some((label, value)), position) = text[ctx.id as usize] {
                    scope.text(
                        UiFont::Current,
                        position,
                        Some(label.font_size),
                        label.color,
                        value,
                    );
                }
            });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PictureDialogMode {
    Framed,
    Centered,
}

impl PictureDialogMode {
    fn for_script(game: shared::GameType, caption: i32) -> Self {
        if game == shared::GameType::PAL5Q && caption <= 0 {
            Self::Centered
        } else {
            Self::Framed
        }
    }

    fn layout_stem(self) -> &'static str {
        match self {
            Self::Framed => "ShowPicDlg",
            Self::Centered => "ShowPicDlg2",
        }
    }
}

type PictureRect = radiance::ui::UiRect;

pub(super) fn script_window_pointer(
    ui: &ImmediateUi<'_>,
    pointer: UiPointer,
    accepts_input: bool,
) -> UiPointer {
    if accepts_input && ui.is_window_hovered() {
        pointer
    } else {
        UiPointer::disabled()
    }
}

pub(super) fn script_overlay_node(id: u32, name: &str, rect: UiRect, button: bool) -> UiNode {
    let kind = if button {
        ControlKind::Button {
            hover_sound: None,
            click_sound: None,
            selected: false,
        }
    } else {
        ControlKind::Static
    };
    let mut node = UiNode::new(id, name, rect, kind);
    node.custom_paint = true;
    node
}

pub(super) fn script_button_state(ctx: UiPaintContext) -> usize {
    if !ctx.enabled {
        3
    } else if ctx.pressed {
        2
    } else {
        usize::from(ctx.hovered)
    }
}

const PICTURE_BACKGROUND: u32 = 0;
const PICTURE_IMAGE: u32 = 1;
const PICTURE_CAPTION: u32 = 2;
const PICTURE_CLOSE: u32 = 3;

struct PictureCaption {
    rect: PictureRect,
    font_size: f32,
    color: [f32; 4],
}

enum PictureDialogArt {
    Framed {
        background: (u32, PictureRect),
        picture: PictureRect,
        caption: PictureCaption,
    },
    Centered {
        canvas: PictureRect,
    },
}

struct PictureDialogLayout {
    art: PictureDialogArt,
    close: PictureRect,
    close_pics: (u32, u32, u32),
    close_sound: Option<u32>,
}

impl PictureDialogLayout {
    fn make_tree(&self, has_caption: bool) -> UiTree {
        let mut nodes = Vec::with_capacity(4);
        let image = match &self.art {
            PictureDialogArt::Framed {
                background,
                picture,
                ..
            } => {
                nodes.push(script_overlay_node(
                    PICTURE_BACKGROUND,
                    "Picture frame",
                    background.1,
                    false,
                ));
                *picture
            }
            PictureDialogArt::Centered { canvas } => *canvas,
        };
        nodes.push(script_overlay_node(PICTURE_IMAGE, "Picture", image, false));
        if let PictureDialogArt::Framed { caption, .. } = &self.art
            && has_caption
        {
            nodes.push(script_overlay_node(
                PICTURE_CAPTION,
                "Caption",
                caption.rect,
                false,
            ));
        }
        nodes.push(script_overlay_node(
            PICTURE_CLOSE,
            "Close picture",
            self.close,
            true,
        ));
        UiTree::from_roots(nodes)
    }
}

pub(super) struct PictureDialog {
    pic: u32,
    caption: String,
    layout: PictureDialogLayout,
    opacity: u8,
    tree: UiTree,
}

impl PictureDialog {
    fn present(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        pointer: UiPointer,
        art: [Option<UiSprite>; 5],
    ) -> bool {
        let (frame, events) = self
            .tree
            .update_frame(surface, origin, [scale; 2], pointer, None);
        let alpha = f32::from(self.opacity) / 255.;
        self.tree
            .paint_frame_scoped(surface, &frame, &|scope, ctx| {
                let scope = scope.with_opacity(alpha);
                let sprite = match ctx.id {
                    PICTURE_BACKGROUND => art[0],
                    PICTURE_IMAGE => art[1],
                    PICTURE_CLOSE => art[2 + script_button_state(ctx).min(2)],
                    PICTURE_CAPTION => {
                        if let PictureDialogArt::Framed { caption, .. } = &self.layout.art {
                            scope.text_wrapped(
                                UiFont::Current,
                                [0.; 2],
                                Some(caption.font_size),
                                scope.local_bounds().width,
                                caption.color,
                                &self.caption,
                            );
                        }
                        None
                    }
                    _ => unreachable!("unknown picture dialog node"),
                };
                if let Some(sprite) = sprite {
                    scope.sprite(sprite, scope.local_bounds());
                }
            });
        events.iter().any(|event| {
            matches!(
                event,
                UiEvent::Clicked {
                    id: PICTURE_CLOSE,
                    ..
                }
            )
        })
    }
}

fn parse_picture_dialog(raw: &[u8], mode: PictureDialogMode) -> Option<PictureDialogLayout> {
    use crate::openpal5::ui::xml::{argb_color, local_rect, required_f32, required_u32};

    let (text, _) = encoding_rs::GBK.decode_without_bom_handling(raw);
    let doc = roxmltree::Document::parse(&text).ok()?;
    let plane = doc
        .root_element()
        .children()
        .find(|node| node.has_tag_name("Plane"))?;
    let root = local_rect(&plane).ok()?;
    let at = |node: roxmltree::Node<'_, '_>, parent: PictureRect| {
        let mut rect = local_rect(&node).ok()?;
        rect.x += parent.x;
        rect.y += parent.y;
        Some(rect)
    };
    let (art, close, rect) = match mode {
        PictureDialogMode::Framed => {
            let pic = plane
                .children()
                .find(|node| node.has_tag_name("LabelPic"))?;
            let picture = at(pic, root)?;
            let find = |name| pic.children().find(|node| node.has_tag_name(name));
            let background = find("Plane1")?;
            let caption = find("LabelDesc")?;
            let close = find("ButtonClose")?;
            let color = caption
                .attribute("NormalCapFontFColor")
                .and_then(|color| color.parse().ok())
                .map_or([1.0; 4], argb_color);
            let art = PictureDialogArt::Framed {
                background: (
                    required_u32(&background, "NormalPic").ok()?,
                    at(background, picture)?,
                ),
                picture,
                caption: PictureCaption {
                    rect: at(caption, picture)?,
                    font_size: required_f32(&caption, "CapFontSize").ok()?,
                    color,
                },
            };
            (art, close, at(close, picture)?)
        }
        PictureDialogMode::Centered => {
            let canvas = PictureRect {
                x: 0.0,
                y: 0.0,
                ..root
            };
            let close = plane
                .children()
                .find(|node| node.has_tag_name("ButtonEsc"))?;
            (
                PictureDialogArt::Centered { canvas },
                close,
                at(close, canvas)?,
            )
        }
    };
    let pic = |attr| required_u32(&close, attr).ok();
    Some(PictureDialogLayout {
        art,
        close: rect,
        close_pics: (pic("NormalPic")?, pic("MouseOnPic")?, pic("MouseDownPic")?),
        close_sound: pic("DownSound"),
    })
}

pub(super) struct CountDialogLayout {
    plane: radiance::ui::UiRect,
    digits: [radiance::ui::UiRect; 2],
    tree: UiTree,
}

impl CountDialogLayout {
    fn prepare(
        &mut self,
        display: [f32; 2],
        pictures: [i32; 2],
        mut resolve: impl FnMut(i32) -> Option<UiSprite>,
    ) {
        let rects = self.digit_rects(display);
        for ((node, ([x, y], [width, height])), picture) in
            self.tree.roots_mut().iter_mut().zip(rects).zip(pictures)
        {
            node.rect = UiRect::new(x, y, width, height);
            let sprite = resolve(picture);
            node.visible = sprite.is_some();
            node.visual = sprite.map_or(UiVisual::None, UiVisual::Sprite);
        }
    }

    fn paint(&self, surface: &dyn UiSurface) {
        let frame = self.tree.artwork_frame([0.; 2], 1., None, None);
        self.tree.paint_frame(surface, &frame);
    }

    fn digit_rects(&self, display: [f32; 2]) -> [([f32; 2], [f32; 2]); 2] {
        let (scale, ox, _) = dialog_canvas(display, 1024.0, 768.0);
        let scaled = |value: f32| (value * scale).trunc();
        let x = (scaled(self.plane.x) + ox).trunc();
        let y = scaled(self.plane.y);
        self.digits.map(|digit| {
            (
                [x + scaled(digit.x), y + scaled(digit.y)],
                [scaled(digit.width), scaled(digit.height)],
            )
        })
    }
}

pub(super) fn load_count_dialog_layout(vfs: &MiniFs) -> Option<CountDialogLayout> {
    parse_count_dialog_layout(&vfs.read_to_end("/UI/CountDlg.xml").ok()?)
}

fn parse_count_dialog_layout(raw: &[u8]) -> Option<CountDialogLayout> {
    use crate::openpal5::ui::xml::local_rect;

    let (text, _) = encoding_rs::GBK.decode_without_bom_handling(raw);
    let doc = roxmltree::Document::parse(&text).ok()?;
    let plane = doc
        .root_element()
        .children()
        .find(|node| node.has_tag_name("Plane"))?;
    let digit = |name| local_rect(&plane.children().find(|node| node.has_tag_name(name))?).ok();
    Some(CountDialogLayout {
        plane: local_rect(&plane).ok()?,
        digits: [digit("LabelNumHigh")?, digit("LabelNumLow")?],
        tree: UiTree::from_roots(vec![
            UiNode::new(0, "High digit", UiRect::default(), ControlKind::Static),
            UiNode::new(1, "Low digit", UiRect::default(), ControlKind::Static),
        ]),
    })
}

fn count_picture_ids(flags: &HashMap<i32, i32>, flag: i32) -> [i32; 2] {
    let value = flags.get(&flag).copied().unwrap_or_default();
    [2020 + value / 10, 2020 + value % 10]
}

struct TimerLabel {
    rect: [f32; 4],
    align_x: f32,
    align_y: f32,
    font_size: f32,
    color: [f32; 4],
    text: String,
}

pub(super) fn load_timer_dialog_layout(vfs: &MiniFs) -> Option<TimerDialogLayout> {
    let raw = vfs.read_to_end("/UI/TimerDlg.xml").ok()?;
    parse_timer_dialog_layout(&raw)
}

fn parse_timer_dialog_layout(raw: &[u8]) -> Option<TimerDialogLayout> {
    use crate::openpal5::ui::xml::{argb_color, local_rect, required_f32};

    let (text, _) = encoding_rs::GBK.decode_without_bom_handling(raw);
    let doc = roxmltree::Document::parse(&text).ok()?;
    let plane = doc
        .root_element()
        .children()
        .find(|node| node.has_tag_name("Plane"))?;
    let tag = |name| plane.children().find(|node| node.has_tag_name(name));
    let parse_label = |node: roxmltree::Node<'_, '_>| {
        let rect = local_rect(&node).ok()?;
        let alignment = |attr| match node.attribute(attr) {
            Some("1") => 0.5,
            Some("2") => 1.0,
            _ => 0.0,
        };
        Some(TimerLabel {
            rect: [rect.x, rect.y, rect.width, rect.height],
            align_x: alignment("ALignH"),
            align_y: alignment("ALignV"),
            font_size: required_f32(&node, "CapFontSize").ok()?,
            color: argb_color(node.attribute("NormalCapFontFColor")?.parse().ok()?),
            text: node.attribute("CapText").unwrap_or_default().to_owned(),
        })
    };
    let time = parse_label(tag("LabelTime")?)?;
    let label = match tag("LabelTime0") {
        Some(node) => Some(parse_label(node)?),
        None => None,
    };
    let node = |id, name, label: &TimerLabel| {
        let [x, y, width, height] = label.rect;
        let mut node = UiNode::new(
            id,
            name,
            UiRect::new(x, y, width, height),
            ControlKind::Static,
        );
        node.custom_paint = true;
        node
    };
    let mut roots = vec![node(0, "Time", &time)];
    if let Some(label) = &label {
        roots.push(node(1, "Timer label", label));
    }
    Some(TimerDialogLayout {
        canvas: [
            required_f32(&plane, "Width").ok()?,
            required_f32(&plane, "Height").ok()?,
        ],
        time,
        label,
        tree: UiTree::from_roots(roots),
    })
}

fn timer_dialog_caption(remaining: &mut f32, delta_sec: f32) -> String {
    *remaining -= delta_sec;
    let seconds = remaining.max(0.0) as i32;
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

const DIALOG_PANEL: u32 = 0;
const DIALOG_PORTRAIT: u32 = 1;
const DIALOG_NAME: u32 = 2;
const DIALOG_BODY: u32 = 3;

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
        tree: UiTree::default(),
    };
    let wide = DialogLayout {
        canvas: [1440.0, 900.0],
        panel: [0.0, 751.0, 1440.0, 149.0],
        panel_pic: 1203,
        name: [445.0, 760.0, 280.0, 35.0],
        body: [445.0, 796.0, 550.0, 104.0],
        portraits: [[0.0, 402.0, 398.0, 498.0], [1042.0, 402.0, 398.0, 498.0]],
        tree: UiTree::default(),
        ..standard
    };
    [standard, wide].map(|fallback| {
        let path = format!("/UI/DialogBox{}.xml", fallback.canvas[0]);
        let mut layout = vfs
            .read_to_end(path)
            .ok()
            .and_then(|bytes| DialogLayout::parse(&bytes))
            .unwrap_or(fallback);
        layout.build_tree();
        layout
    })
}

impl DialogLayout {
    fn build_tree(&mut self) {
        self.tree = UiTree::from_roots(
            [
                (DIALOG_PANEL, "Dialog panel", self.panel),
                (DIALOG_PORTRAIT, "Speaker portrait", self.portraits[0]),
                (DIALOG_NAME, "Speaker name", self.name),
                (DIALOG_BODY, "Dialog text", self.body),
            ]
            .map(|(id, name, [x, y, w, h])| {
                script_overlay_node(id, name, UiRect::new(x, y, w, h), false)
            })
            .into(),
        );
    }

    fn prepare_portrait(&mut self, portrait: Option<(u32, usize)>, size: Option<[f32; 2]>) {
        self.tree.set_visible(DIALOG_PORTRAIT, portrait.is_some());
        if let Some((_, side)) = portrait {
            let [x, y, w, h] = self.portrait_rect(side, size);
            self.tree.node_mut(DIALOG_PORTRAIT).unwrap().rect = UiRect::new(x, y, w, h);
        }
    }

    fn paint(
        &self,
        surface: &dyn UiSurface,
        dialog: &Dialog,
        origin: [f32; 2],
        scale: f32,
        panel: Option<UiSprite>,
        portrait: Option<UiSprite>,
    ) {
        let body = self.tree.node(DIALOG_BODY).unwrap().rect;
        let font_px = dialog.body_font_pixels(self.body_size, scale);
        let glyphs =
            layout_dialog_glyphs(surface, &dialog.text, body.width * scale, font_px, scale);
        let frame = self.tree.artwork_frame(origin, scale, None, None);
        self.tree
            .paint_frame_scoped(surface, &frame, &|scope, ctx| {
                // The native label baseline is below the XML control origin.
                const LABEL_INSET: f32 = 3.5;
                match ctx.id {
                    DIALOG_PANEL => match panel {
                        Some(sprite) => scope.sprite(sprite, scope.local_bounds()),
                        None => scope.fill_rect(scope.local_bounds(), [0.03, 0.04, 0.05, 0.88], 0.),
                    },
                    DIALOG_PORTRAIT => {
                        if let Some(sprite) = portrait {
                            scope.sprite(sprite, scope.local_bounds());
                        }
                    }
                    DIALOG_NAME if !dialog.name.is_empty() => scope.text(
                        UiFont::Current,
                        [0., LABEL_INSET],
                        Some(self.name_size),
                        self.name_color,
                        &dialog.name,
                    ),
                    DIALOG_BODY => {
                        let font_size = Some(font_px / scale);
                        for &(ch, [px, py], color) in &glyphs {
                            let mut bytes = [0; 4];
                            let glyph = ch.encode_utf8(&mut bytes);
                            for [dx, dy] in [[-1., 0.], [1., 0.], [0., -1.], [0., 1.]] {
                                scope.text(
                                    UiFont::Current,
                                    [(px + dx) / scale, LABEL_INSET + (py + dy) / scale],
                                    font_size,
                                    [0., 0., 0., 1.],
                                    glyph,
                                );
                            }
                            scope.text(
                                UiFont::Current,
                                [px / scale, LABEL_INSET + py / scale],
                                font_size,
                                color,
                                glyph,
                            );
                        }
                    }
                    _ => {}
                }
            });
    }

    fn portrait_rect(&self, side: usize, size: Option<[f32; 2]>) -> [f32; 4] {
        let [x, y, default_width, default_height] = self.portraits[side];
        let [width, height] = size.unwrap_or([default_width, default_height]);
        [x, y, width, height]
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let (text, _) = encoding_rs::GBK.decode_without_bom_handling(bytes);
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
            tree: UiTree::default(),
        })
    }
}

pub(super) struct UiAtlas {
    pub uvlist: UvListFile,
    textures: HashMap<String, Option<Rc<Sprite>>>,
}

impl UiAtlas {
    pub(super) fn bind_sprite(
        &mut self,
        vfs: &MiniFs,
        factory: &dyn ComponentFactory,
        pic: u32,
        sprites: &mut Vec<Rc<Sprite>>,
    ) -> Option<UiSprite> {
        let (frame, sprite) = self.sprite_frame(vfs, factory, pic)?;
        sprites.push(Rc::clone(sprite));
        Some(UiSprite {
            texture_id: sprites.len() as i32,
            uv: [frame.u0, frame.v0, frame.u1, frame.v1],
        })
    }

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

    pub(super) fn sprite_frame(
        &mut self,
        vfs: &MiniFs,
        factory: &dyn ComponentFactory,
        pic: u32,
    ) -> Option<(&fileformats::pal5::uvlist::UvFrame, &Rc<Sprite>)> {
        let frame = pic
            .checked_sub(1)
            .and_then(|id| self.uvlist.entries.get(&id))
            .and_then(|entry| entry.frames.first())?;
        let sprite = self.textures.entry(frame.atlas.clone()).or_insert_with(|| {
            let path = format!(
                "/Texture/{}.dds",
                frame.atlas.replace('\\', "/").trim_start_matches('/')
            );
            let bytes = vfs.read_to_end(path).ok()?;
            let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Dds)
                .ok()?
                .to_rgba8();
            Some(Rc::new(Sprite::load_from_image(image, factory)))
        });
        Some((frame, sprite.as_ref()?))
    }

    fn sprite_size(
        &mut self,
        vfs: &MiniFs,
        factory: &dyn ComponentFactory,
        pic: u32,
    ) -> Option<[f32; 2]> {
        let (frame, sprite) = self.sprite_frame(vfs, factory, pic)?;
        let [w, h] = [sprite.width() as f32, sprite.height() as f32];
        let width = (frame.u1 * w).round() - (frame.u0 * w).round();
        let height = (frame.v1 * h).round() - (frame.v0 * h).round();
        (width > 0.0 && height > 0.0).then_some([width, height])
    }
}

#[cfg(test)]
mod dialog_tests {
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    #[test]
    fn retained_ui_acceptance_pal5_battle_buttons_use_release_and_cancel_on_block() {
        use radiance::radiance::UiManager;

        let _lock = crate::openpal5::IMGUI_TEST_LOCK.lock().unwrap();
        let manager = UiManager::new_headless();
        let context = manager.imgui_context();
        let display = [640., 480.];
        {
            let mut raw = context.context_mut();
            raw.set_ini_filename(None);
            raw.io_mut().display_size = display;
            raw.fonts().build_alpha8_texture();
        }
        let mut battle = ActiveBattle {
            battle_map_id: 10,
            team_id: 2,
            team_name: "Test team".into(),
            monsters: vec![1, 2],
            end_script: None,
            fail_script: None,
            tree: battle_bridge_tree(),
        };
        let mut run = |mouse, down, accepts_input| {
            {
                let mut raw = context.context_mut();
                raw.io_mut().add_mouse_pos_event(mouse);
                raw.io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
            }
            let mut result = None;
            let frame = manager.update(1. / 60., |_| {
                let input = manager.frame_input();
                manager.with_immediate_window(
                    "Retained battle bridge",
                    ImmediateWindowOptions::centered_modal(display),
                    |ui| {
                        let origin = ui.cursor_screen_pos();
                        let outcome = battle.present_window(ui, input.pointer, accepts_input);
                        let buttons = [BATTLE_WIN_NODE, BATTLE_LOSE_NODE].map(|id| {
                            let rect = battle.tree.screen_rect(id, origin, 1.).unwrap();
                            [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
                        });
                        result = Some((outcome, buttons));
                    },
                );
            });
            drop(frame);
            context.context_mut().render();
            result.unwrap()
        };
        run([0.; 2], false, true);
        run([0.; 2], false, true);
        let (_, [win, lose]) = run([0.; 2], false, true);
        assert!(win[0] < lose[0]);
        assert_eq!(win[1], lose[1]);
        assert_eq!(run(win, true, true).0, None);
        assert_eq!(run(lose, false, true).0, None);
        assert_eq!(run(lose, true, true).0, None);
        assert_eq!(run(lose, true, false).0, None);
        assert_eq!(run(lose, false, true).0, None);
        for (pos, outcome) in [(win, true), (lose, false)] {
            assert_eq!(run(pos, true, true).0, None);
            assert_eq!(run(pos, false, true).0, Some(outcome));
        }
    }

    fn paint_dialog_test(
        ui: &ImmediateUi<'_>,
        dialog: &Dialog,
        origin: [f32; 2],
        scale: f32,
        body_width: f32,
    ) {
        let [mut layout, _] = load_dialog_layouts(&MiniFs::new(false));
        layout.tree.node_mut(DIALOG_NAME).unwrap().rect = UiRect::new(0., 0., 100., 30.);
        layout.tree.node_mut(DIALOG_BODY).unwrap().rect =
            UiRect::new(0., 35., body_width / scale, 100.);
        ui.with_window_surface(|surface| layout.paint(surface, dialog, origin, scale, None, None));
    }

    #[test]
    fn retained_ui_acceptance_pal5_dialog_paints_art_and_moved_body_in_tree_order() {
        use radiance::ui::UiTextureId;

        let [mut layout, _] = load_dialog_layouts(&MiniFs::new(false));
        let mut dialog = Dialog::new(None, "Speaker".into(), "A".into(), Some((2, 1)));
        dialog.set_font_size(19.);
        layout.prepare_portrait(dialog.portrait, Some([80., 100.]));
        layout.tree.node_mut(DIALOG_BODY).unwrap().rect = UiRect::new(100., 60., 200., 40.);
        let (recording, surface) = RecordingUiHost::create();
        layout.paint(
            &surface,
            &dialog,
            [10., -20.],
            0.5,
            Some(UiSprite::new(UiTextureId(1), [0., 0., 1., 1.])),
            Some(UiSprite::new(UiTextureId(2), [1., 0., 0., 1.])),
        );
        let calls = recording.calls.borrow();
        assert!(matches!(calls.as_slice(), [
            UiCall::TintedImageRect { texture_com_id: 1, rect: [10., 417., 650., 492.], .. },
            UiCall::TintedImageRect { texture_com_id: 2, rect: [451., 243., 491., 293.], uv: [1., 0., 0., 1.], .. },
            UiCall::TextAt { s: name, .. },
            UiCall::TextAt { x: 59., y: 11.75, size: Some(19.), .. },
            UiCall::TextAt { .. },
            UiCall::TextAt { .. },
            UiCall::TextAt { .. },
            UiCall::TextAt { x: 60., y: 11.75, size: Some(19.), s: face, .. },
        ] if name == "Speaker" && face == "A"));
    }

    #[test]
    fn retained_ui_acceptance_pal5_choice_captures_only_the_visible_option() {
        use radiance::radiance::UiManager;

        let _lock = crate::openpal5::IMGUI_TEST_LOCK.lock().unwrap();
        let manager = UiManager::new_headless();
        let context = manager.imgui_context();
        let display = [320., 240.];
        {
            let mut raw = context.context_mut();
            raw.set_ini_filename(None);
            raw.io_mut().display_size = display;
            raw.fonts().build_alpha8_texture();
        }
        let mut choice =
            ActiveChoice::new("Choose".into(), 1, 2, vec!["First".into(), "Second".into()]);
        let mut frame = |mouse, down, accepts_input| {
            {
                let mut raw = context.context_mut();
                raw.io_mut().add_mouse_pos_event(mouse);
                raw.io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
            }
            let mut result = None;
            let frame = manager.update(1. / 60., |_| {
                let input = manager.frame_input();
                manager.with_immediate_window(
                    "Retained choice",
                    ImmediateWindowOptions::centered_modal(display),
                    |ui| {
                        let origin = ui.cursor_screen_pos();
                        let picked = choice.present_window(ui, input.pointer, accepts_input);
                        let rect = choice
                            .tree
                            .screen_rect(CHOICE_FIRST_OPTION + 1, origin, 1.)
                            .unwrap();
                        result = Some((
                            picked,
                            [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5],
                        ));
                    },
                );
            });
            drop(frame);
            context.context_mut().render();
            result.unwrap()
        };
        frame([0.; 2], false, true);
        frame([0.; 2], false, true);
        let (_, second) = frame([0.; 2], false, true);
        assert_eq!(frame(second, true, true).0, None);
        assert_eq!(frame(second, false, false).0, None);
        assert_eq!(frame(second, false, true).0, None);
        assert_eq!(frame(second, true, true).0, None);
        assert_eq!(frame(second, false, true).0, Some(2));
        assert_eq!(
            choice.selected, 0,
            "pointer choice does not move keyboard selection"
        );
    }

    #[test]
    fn choice_keyboard_wraps_and_escape_selects_the_last_option() {
        let mut choice = ActiveChoice::new(
            String::new(),
            1,
            2,
            vec!["A".into(), "B".into(), "C".into()],
        );
        assert_eq!(choice.keyboard(true, false, false, true), Some(3));
        assert_eq!(choice.keyboard(false, true, false, true), Some(1));
        assert_eq!(choice.keyboard(false, false, true, true), Some(3));
    }

    #[test]
    fn picture_window_resolves_local_sprites_and_delivers_a_mouse_release() {
        use crate::openpal5::test_support::{FIRST_SPRITE_TEXTURE, TestFactory};
        use radiance::radiance::UiManager;
        use radiance::ui::UiTextureId;

        let _lock = crate::openpal5::IMGUI_TEST_LOCK.lock().unwrap();
        let manager = UiManager::new_headless();
        let context = manager.imgui_context();
        let display = [320., 240.];
        {
            let mut raw = context.context_mut();
            raw.set_ini_filename(None);
            raw.io_mut().display_size = display;
            raw.fonts().build_alpha8_texture();
        }
        let factory = TestFactory::default();
        let sprites = [0; 2].map(|_| {
            Rc::new(Sprite::load_from_image(
                image::RgbaImage::new(1, 1),
                &factory,
            ))
        });
        let layout = PictureDialogLayout {
            art: PictureDialogArt::Centered {
                canvas: UiRect::new(10., 10., 100., 60.),
            },
            close: UiRect::new(90., 10., 20., 20.),
            close_pics: (2, 2, 2),
            close_sound: None,
        };
        let mut dialog = PictureDialog {
            tree: layout.make_tree(false),
            layout,
            pic: 1,
            caption: String::new(),
            opacity: 255,
        };
        let sprite = |id| Some(UiSprite::new(UiTextureId(id), [0., 0., 1., 1.]));
        let art = [None, sprite(1), sprite(2), sprite(2), sprite(2)];
        for (down, closes) in [(false, false), (true, false), (false, true)] {
            {
                let mut raw = context.context_mut();
                raw.io_mut().add_mouse_pos_event([100., 20.]);
                raw.io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
            }
            let mut clicked = false;
            let frame = manager.update(1. / 60., |_| {
                let pointer = manager.frame_input().pointer;
                manager.with_immediate_window(
                    "Retained picture",
                    ImmediateWindowOptions::fullscreen_overlay(display),
                    |ui| {
                        let pointer = script_window_pointer(ui, pointer, true);
                        clicked = ui.with_window_sprite_table_surface(&sprites, |surface| {
                            dialog.present(surface, [0.; 2], 1., pointer, art)
                        });
                    },
                );
            });
            drop(frame);
            assert_eq!(clicked, closes);
            let mut raw = context.context_mut();
            let ids: Vec<_> = raw
                .render()
                .draw_lists()
                .flat_map(|list| list.commands())
                .filter_map(|cmd| match cmd {
                    imgui::DrawCmd::Elements {
                        count: 6,
                        cmd_params,
                    } if cmd_params.texture_id.id() >= FIRST_SPRITE_TEXTURE => {
                        Some(cmd_params.texture_id.id())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(ids, [FIRST_SPRITE_TEXTURE, FIRST_SPRITE_TEXTURE + 1]);
        }
    }

    #[test]
    fn retained_ui_acceptance_pal5_picture_close_uses_moved_retained_geometry_and_paints_first() {
        let layout = PictureDialogLayout {
            art: PictureDialogArt::Framed {
                background: (1, UiRect::new(0., 0., 100., 60.)),
                picture: UiRect::new(5., 5., 50., 50.),
                caption: PictureCaption {
                    rect: UiRect::new(60., 30., 30., 20.),
                    font_size: 10.,
                    color: [1.; 4],
                },
            },
            close: UiRect::new(80., 5., 10., 10.),
            close_pics: (3, 4, 5),
            close_sound: None,
        };
        let mut dialog = PictureDialog {
            tree: layout.make_tree(true),
            layout,
            pic: 2,
            caption: "Picture caption".into(),
            opacity: 128,
        };
        dialog.tree.node_mut(PICTURE_CLOSE).unwrap().rect.x += 20.;
        let (recording, surface) = RecordingUiHost::create();
        let art = [1, 2, 3, 4, 5].map(|id| {
            Some(UiSprite::new(
                radiance::ui::UiTextureId(id),
                [0., 0., 1., 1.],
            ))
        });
        let mut frame = |pointer| {
            recording.calls.borrow_mut().clear();
            dialog.present(&surface, [10., 20.], 2., pointer, art)
        };
        let release = |x| UiPointer {
            x,
            y: 40.,
            released: true,
            ..Default::default()
        };
        assert!(!frame(UiPointer::new([180., 40.], true, true)));
        assert!(!frame(release(180.)));
        assert!(!frame(UiPointer::new([220., 40.], true, true)));
        assert!(frame(release(220.)));
        let calls = recording.calls.borrow();
        let alpha = 128. / 255.;
        assert!(matches!(calls.as_slice(), [
            UiCall::TintedImageRect { texture_com_id: 1, .. },
            UiCall::TintedImageRect { texture_com_id: 2, .. },
            UiCall::TextAt { x: 130., y: 80., size: Some(20.), a, s, .. },
            UiCall::TintedImageRect { texture_com_id: 4, rect: [210., 30., 230., 50.], color, .. },
        ] if s == "Picture caption" && *a == alpha && *color == [1., 1., 1., alpha]));
    }

    #[test]
    fn picture_dialog_selects_prequel_centered_mode_only_for_nonpositive_captions() {
        use super::PictureDialogMode::{Centered, Framed};
        use shared::GameType::{PAL5, PAL5Q};

        assert_eq!(super::PictureDialogMode::for_script(PAL5, 0), Framed);
        assert_eq!(super::PictureDialogMode::for_script(PAL5, -1), Framed);
        assert_eq!(super::PictureDialogMode::for_script(PAL5Q, 1), Framed);
        assert_eq!(super::PictureDialogMode::for_script(PAL5Q, 0), Centered);
        assert_eq!(super::PictureDialogMode::for_script(PAL5Q, -1), Centered);
    }

    #[test]
    fn picture_dialog_parses_nested_and_centered_controls() {
        let framed = super::parse_picture_dialog(
            br#"<Head><Plane Left="256" Top="130" Width="700" Height="500">
                <LabelPic Left="45" Top="96" Width="320" Height="320">
                    <LabelDesc Left="345" Top="74" Width="225" Height="210" CapFontSize="20"/>
                    <ButtonClose Left="546" Top="-82" Width="24" Height="20"
                                 NormalPic="2376" MouseOnPic="2377" MouseDownPic="2377" DownSound="1205"/>
                    <Plane1 Left="-45" Top="-96" Width="700" Height="500" NormalPic="1270"/>
                </LabelPic>
            </Plane></Head>"#,
            super::PictureDialogMode::Framed,
        )
        .unwrap();
        let super::PictureDialogArt::Framed {
            background,
            picture,
            caption,
        } = framed.art
        else {
            panic!("expected framed layout");
        };
        assert_eq!([picture.x, picture.y], [301.0, 226.0]);
        assert_eq!([caption.rect.x, caption.rect.y], [646.0, 300.0]);
        assert_eq!([background.1.x, background.1.y], [256.0, 130.0]);
        assert_eq!([framed.close.x, framed.close.y], [847.0, 144.0]);

        let centered = super::parse_picture_dialog(
            br#"<Head><Plane Left="0" Top="0" Width="800" Height="600">
                <ButtonEsc Left="716" Top="561" Width="24" Height="20"
                           NormalPic="2376" MouseOnPic="2377" MouseDownPic="2377" DownSound="1205"/>
            </Plane></Head>"#,
            super::PictureDialogMode::Centered,
        )
        .unwrap();
        let super::PictureDialogArt::Centered { canvas } = centered.art else {
            panic!("expected centered layout");
        };
        assert_eq!([canvas.width, canvas.height], [800.0, 600.0]);
        assert_eq!([centered.close.x, centered.close.y], [716.0, 561.0]);
    }

    #[test]
    fn count_dialog_uses_relative_digit_rects_on_a_top_anchored_canvas() {
        let layout = super::parse_count_dialog_layout(
            br#"<Head><Plane Left="431" Top="3" Width="71" Height="48">
                <LabelNumHigh Left="3" Top="5" Width="26" Height="34"/>
                <LabelNumLow Left="31" Top="5" Width="26" Height="34"/>
            </Plane></Head>"#,
        )
        .unwrap();
        assert_eq!(
            layout.digit_rects([1024.0, 768.0]),
            [([434.0, 8.0], [26.0, 34.0]), ([462.0, 8.0], [26.0, 34.0]),]
        );
        assert_eq!(
            layout.digit_rects([1600.0, 900.0]),
            [([708.0, 8.0], [30.0, 39.0]), ([741.0, 8.0], [30.0, 39.0]),]
        );
    }

    #[test]
    fn count_dialog_picks_two_sprites_from_the_live_signed_flag() {
        let mut flags = std::collections::HashMap::from([(8, 99)]);
        assert_eq!(super::count_picture_ids(&flags, 7), [2020, 2020]);
        flags.insert(7, 4);
        assert_eq!(super::count_picture_ids(&flags, 7), [2020, 2024]);
        flags.insert(7, 124);
        assert_eq!(super::count_picture_ids(&flags, 7), [2032, 2024]);
        flags.insert(7, -14);
        assert_eq!(super::count_picture_ids(&flags, 7), [2019, 2016]);
    }

    #[test]
    fn count_dialog_rebinds_and_hides_only_the_missing_digit() {
        let mut layout = parse_count_dialog_layout(
            br#"<Head><Plane Left="431" Top="3" Width="71" Height="48">
                <LabelNumHigh Left="3" Top="5" Width="26" Height="34"/>
                <LabelNumLow Left="31" Top="5" Width="26" Height="34"/>
            </Plane></Head>"#,
        )
        .unwrap();
        let (recording, surface) = RecordingUiHost::create();
        let sprite =
            |texture_id| UiSprite::new(radiance::ui::UiTextureId(texture_id), [0., 0., 1., 1.]);
        layout.prepare([1024., 768.], [2020, 2024], |id| Some(sprite(id)));
        layout.paint(&surface);
        layout.prepare([1600., 900.], [2019, 2016], |id| {
            (id != 2019).then(|| sprite(id))
        });
        layout.paint(&surface);
        let draws: Vec<_> = recording
            .calls
            .borrow()
            .iter()
            .filter_map(|call| match call {
                UiCall::ImageRect {
                    texture_com_id,
                    x0,
                    y0,
                    x1,
                    y1,
                    ..
                } => Some((*texture_com_id, [*x0, *y0, *x1, *y1])),
                _ => None,
            })
            .collect();
        assert_eq!(
            draws,
            [
                (2020, [434., 8., 460., 42.]),
                (2024, [462., 8., 488., 42.]),
                (2016, [741., 8., 771., 47.]),
            ]
        );
    }

    #[test]
    fn timer_dialog_displays_truncated_time_and_stays_visible_at_zero() {
        let mut remaining = 120.0;
        assert_eq!(super::timer_dialog_caption(&mut remaining, 0.0), "02:00");
        assert_eq!(super::timer_dialog_caption(&mut remaining, 0.25), "01:59");
        assert_eq!(super::timer_dialog_caption(&mut remaining, 0.0), "01:59");
        assert_eq!(remaining, 119.75);
        assert_eq!(super::timer_dialog_caption(&mut remaining, 120.0), "00:00");
        assert_eq!(super::timer_dialog_caption(&mut remaining, 1.0), "00:00");
    }

    #[test]
    fn timer_dialog_uses_the_authored_label_positions_and_alignment() {
        let layout = super::parse_timer_dialog_layout(
            br#"<Head><Plane Width="1024" Height="768">
                <LabelTime Left="18" Top="235" Width="230" Height="50"
                    CapFontSize="28" ALignH="2" ALignV="1" NormalCapFontFColor="-1"/>
                <LabelTime0 Left="29" Top="235" Width="230" Height="50"
                    CapFontSize="28" CapText="Remaining" ALignH="0" NormalCapFontFColor="-1"/>
            </Plane></Head>"#,
        )
        .unwrap();
        let (recording, surface) = RecordingUiHost::create();
        layout.paint(&surface, "00:00", [10., 20.], 0.5);
        let calls = recording.calls.borrow();
        let draws: Vec<_> = calls
            .iter()
            .filter_map(|call| match call {
                UiCall::TextAt { x, y, size, s, .. } => Some(([*x, *y], *size, s.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            draws,
            [
                ([99., 143.], Some(14.), "00:00"),
                ([24.5, 137.5], Some(14.), "Remaining"),
            ]
        );
    }

    use super::*;

    #[test]
    fn portrait_size_changes_both_sides_without_replacing_the_layout_origins() {
        for layout in load_dialog_layouts(&MiniFs::new(false)) {
            for side in 0..2 {
                let [x, y, _, _] = layout.portraits[side];
                assert_eq!(layout.portrait_rect(side, None), layout.portraits[side]);
                assert_eq!(
                    layout.portrait_rect(side, Some([400.0, 500.0])),
                    [x, y, 400.0, 500.0]
                );
            }
        }
    }

    #[test]
    fn timed_dialog_expires_at_the_authored_fractional_duration() {
        let mut timeout = super::super::DialogTimeout::new(0.75).unwrap();
        assert!(!timeout.advance(0.5));
        assert!(!timeout.advance(0.125));
        assert!(timeout.advance(0.125));
    }

    #[test]
    fn dialog_timeout_uses_the_retail_double_precision_cutoff() {
        let boundary = 0.1_f32;
        for seconds in [-1.0, 0.0, f32::from_bits(boundary.to_bits() - 1)] {
            assert!(super::super::DialogTimeout::new(seconds).is_none());
        }
        assert!(super::super::DialogTimeout::new(boundary).is_some());
    }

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
        let _lock = crate::openpal5::IMGUI_TEST_LOCK.lock().unwrap();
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
        let mut dialog = Dialog::new(None, "A".into(), text.into(), None);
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
                dialog = Dialog::new(None, "A".into(), text.into(), None);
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
                    ImmediateUi::with_raw_ui_for_test(ui, |imm| {
                        paint_dialog_test(imm, &dialog, imm.cursor_screen_pos(), scale, 100.);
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
    fn wrapped_and_explicit_rows_start_at_the_dialog_body_left_edge() {
        let _lock = crate::openpal5::IMGUI_TEST_LOCK.lock().unwrap();
        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [1280.0, 800.0];
        context.fonts().build_rgba32_texture();

        let dialog = Dialog::new(None, String::new(), "AAA\\nA\nA".into(), None);
        assert_eq!(dialog.visible_text, "AAA\nA\nA");
        let ui = context.frame();
        let mut row_height = 0.0;
        ui.window("dialog_row_regression")
            .size([600.0, 300.0], imgui::Condition::Always)
            .no_decoration()
            .draw_background(false)
            .build(|| {
                ui.set_cursor_pos([365.0, 20.0]);
                ImmediateUi::with_raw_ui_for_test(ui, |imm| {
                    let font_px = imm.current_font_size();
                    row_height = font_px + 6.;
                    let mut dialog = dialog;
                    dialog.set_font_size(f64::from(font_px));
                    paint_dialog_test(
                        imm,
                        &dialog,
                        imm.cursor_screen_pos(),
                        1.,
                        imm.calc_text_size("A")[0] * 2.,
                    );
                });
            });

        let data = context.render();
        let vertices: Vec<_> = data
            .draw_lists()
            .flat_map(|list| list.vtx_buffer())
            .filter(|vertex| vertex.col == [255; 4])
            .collect();
        let glyphs: Vec<_> = vertices.chunks_exact(4).map(|quad| quad[0].pos).collect();
        assert_eq!(glyphs.len(), 5);
        assert!(glyphs[1][0] > glyphs[0][0]);
        assert_eq!(glyphs[1][1], glyphs[0][1]);
        for (row, glyph) in glyphs[2..].iter().enumerate() {
            assert_eq!(glyph[0], glyphs[0][0]);
            assert_eq!(glyph[1], glyphs[0][1] + (row + 1) as f32 * row_height);
        }
    }

    #[test]
    fn pal5_dialog_paints_cached_cjk_outlines_and_wraps_without_baked_glyphs() {
        use std::rc::Rc;

        use crate::openpal5::test_support::{FIRST_GLYPH_TEXTURE, TestFactory};
        use radiance::{radiance::UiManager, ui::ImmediateWindowOptions};

        let _lock = crate::openpal5::IMGUI_TEST_LOCK.lock().unwrap();
        let manager = UiManager::new_headless();
        let context = manager.imgui_context();
        let display = [320., 240.];
        {
            let mut imgui = context.context_mut();
            imgui.io_mut().display_size = display;
            imgui.fonts().clear();
            imgui.fonts().build_alpha8_texture();
        }
        context.enable_cached_text(Rc::new(TestFactory::default()));

        let _frame = manager.update(1. / 60., |_| {
            assert!(unsafe {
                imgui::sys::ImFont_FindGlyphNoFallback(imgui::sys::igGetFont(), '永' as u32)
                    .is_null()
            });
            manager.with_immediate_window(
                "pal5_dialog",
                ImmediateWindowOptions::fullscreen_overlay(display),
                |imm| {
                    imm.set_cursor_pos([80., 30.]);
                    let width = imm.calc_text_size("永")[0] * 2.;
                    let mut dialog =
                        Dialog::new(None, String::new(), "永\\1\\2c00ff00|永永\n永".into(), None);
                    dialog.set_font_size(f64::from(imm.current_font_size()));
                    paint_dialog_test(imm, &dialog, imm.cursor_screen_pos(), 1., width);
                },
            );
        });

        let mut imgui = context.context_mut();
        let mut glyphs = Vec::new();
        for list in imgui.render().draw_lists() {
            for command in list.commands() {
                if let imgui::DrawCmd::Elements { count, cmd_params } = command
                    && cmd_params.texture_id.id() >= FIRST_GLYPH_TEXTURE
                {
                    let indices = &list.idx_buffer()[cmd_params.idx_offset..][..count];
                    glyphs.extend(indices.chunks_exact(6).map(|quad| {
                        list.vtx_buffer()[cmd_params.vtx_offset + usize::from(quad[0])]
                    }));
                }
            }
        }
        assert_eq!(glyphs.len(), 20);
        let faces: Vec<_> = glyphs.chunks_exact(5).map(|copies| copies[4]).collect();
        assert_eq!(faces[0].col, [255; 4]);
        assert!(faces[1..].iter().all(|face| face.col == [0, 255, 0, 255]));
        for copies in glyphs.chunks_exact(5) {
            let [x, y] = copies[4].pos;
            assert_eq!(
                copies[..4]
                    .iter()
                    .map(|outline| outline.pos)
                    .collect::<Vec<_>>(),
                [[x - 1., y], [x + 1., y], [x, y - 1.], [x, y + 1.]],
            );
            assert!(
                copies[..4]
                    .iter()
                    .all(|outline| outline.col == [0, 0, 0, 255])
            );
        }
        let [x, y] = faces[0].pos;
        assert!(faces[1].pos[0] > x);
        assert_eq!(faces[1].pos[1], y);
        assert_eq!(faces[2].pos[0], x);
        assert_eq!(faces[3].pos[0], x);
        assert!(faces[2].pos[1] > y && faces[3].pos[1] > faces[2].pos[1]);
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
}

fn layout_dialog_glyphs(
    surface: &dyn UiSurface,
    text: &str,
    width_px: f32,
    font_px: f32,
    scale: f32,
) -> Vec<(char, [f32; 2], [f32; 4])> {
    let mut color = [1.0, 1.0, 1.0, 1.0];
    let mut glyphs = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    let (mut x, mut y, mut row_height) = (0., 0., 0.);
    while index < chars.len() {
        if let Some((command_start, end)) = pal5_markup_command(&chars, index) {
            let command: String = chars[command_start..end].iter().collect();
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
        let ch = chars[index];
        index += 1;
        if ch == '\n' {
            y += if x == 0. { font_px } else { row_height } + 6. * scale;
            x = 0.;
            row_height = 0.;
            continue;
        }
        let mut bytes = [0; 4];
        let [w, h] = surface.measure_text_with_font(
            UiFont::Current,
            Some(font_px),
            0.,
            ch.encode_utf8(&mut bytes),
        );
        let w = w.ceil();
        if x > 0. && x + w > width_px {
            y += row_height + 6. * scale;
            x = 0.;
            row_height = 0.;
        }
        glyphs.push((ch, [x, y], color));
        x += w;
        row_height = h.max(row_height);
    }
    glyphs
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
    encoding_rs::GBK
        .decode_without_bom_handling(cstr.to_bytes())
        .0
        .into_owned()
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
