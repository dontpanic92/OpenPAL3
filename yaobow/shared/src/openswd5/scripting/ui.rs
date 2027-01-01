use std::os::raw::c_char;

use imgui::Image;
use radiance::{audio::AudioSourceState, input::Key, rendering::Sprite};

use super::SWD5Context;

impl SWD5Context {
    pub(super) fn update_interact_prompt(&self) {
        let Some((_, ref name)) = self.interact_prompt else {
            return;
        };
        let ui = self.ui.ui();
        let (origin, box_size) = calc_43_box(ui);
        let width = 260.0_f32.min(box_size[0] * 0.45);
        let height = 38.0;
        let pos = [
            origin[0] + (box_size[0] - width) * 0.5,
            origin[1] + box_size[1] - height - 24.0,
        ];
        let bg = ui.push_style_color(imgui::StyleColor::WindowBg, [0.06, 0.08, 0.14, 0.85]);
        ui.window("interact_prompt")
            .position(pos, imgui::Condition::Always)
            .size([width, height], imgui::Condition::Always)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .no_inputs()
            .build(|| {
                ui.text(format!("[Space / F] Talk: {name}"));
            });
        bg.pop();
    }

    pub(super) fn update_storymsg(&mut self) {
        if !self.script_owns_dialog_dismissal() && self.anykey_down() {
            self.story_msg = None;
        }

        let ui = self.ui.ui();
        if let Some(story_msg) = &self.story_msg {
            ui.window("story_msg")
                .position(story_msg.position, imgui::Condition::Always)
                .size([-1., -1.], imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .draw_background(false)
                .build(|| {
                    ui.text(story_msg.text.as_str());
                });
        }
    }

    pub(super) fn update_talkmsg(&mut self) {
        if !self.script_owns_dialog_dismissal() && self.anykey_down() {
            self.talk_msg = None;
        }

        if let Some(talk_msg) = self.talk_msg.as_ref() {
            let ui = self.ui.ui();
            if self.system_ui.draw_talk_box(
                ui,
                &self.asset_loader,
                talk_msg.name.as_str(),
                talk_msg.text.as_str(),
            ) {
                return;
            }

            let (origin, box_size) = calc_43_box(ui);
            let width = box_size[0] * 0.84;
            let height = box_size[1] * 0.22;
            let pos = [
                origin[0] + (box_size[0] - width) * 0.5,
                origin[1] + box_size[1] - height - box_size[1] * 0.05,
            ];

            let bg = ui.push_style_color(imgui::StyleColor::WindowBg, [0.05, 0.06, 0.10, 0.80]);
            ui.window("talk_msg")
                .position(pos, imgui::Condition::Always)
                .size([width, height], imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .scroll_bar(false)
                .build(|| {
                    if !talk_msg.name.is_empty() {
                        let color =
                            ui.push_style_color(imgui::StyleColor::Text, [1.0, 0.88, 0.45, 1.0]);
                        ui.text(talk_msg.name.as_str());
                        color.pop();
                        ui.separator();
                    }
                    ui.text_wrapped(talk_msg.text.as_str());
                });
            bg.pop();
        }
    }

    pub(super) fn update_missionmsg(&mut self) {
        if self.anykey_down() {
            self.mission_msg = None;
        }

        let ui = self.ui.ui();
        if let Some(mission_msg) = &self.mission_msg {
            let (origin, box_size) = calc_43_box(ui);
            let width = box_size[0] * 0.72;
            let height = box_size[1] * 0.14;
            let pos = [
                origin[0] + (box_size[0] - width) * 0.5,
                origin[1] + box_size[1] * 0.40,
            ];

            let bg = ui.push_style_color(imgui::StyleColor::WindowBg, [0.10, 0.07, 0.04, 0.88]);
            ui.window("mission_msg")
                .position(pos, imgui::Condition::Always)
                .size([width, height], imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .scroll_bar(false)
                .build(|| {
                    ui.text_wrapped(mission_msg.as_str());
                });
            bg.pop();
        }
    }

    pub(super) fn update_selectmsg(&mut self) {
        if self.select_msg.is_none() {
            return;
        }

        let mut chosen_answer: Option<i32> = None;
        if self.anykey_down() {
            if let Some(sel) = self.select_msg.as_ref() {
                chosen_answer = Some(
                    sel.choices
                        .get(sel.selected)
                        .or_else(|| sel.choices.first())
                        .map_or(1, |(id, _)| *id),
                );
            }
        } else {
            let input = self.input_engine.borrow();
            let up = input.get_key_state(Key::Up).pressed();
            let down = input.get_key_state(Key::Down).pressed();
            drop(input);
            if let Some(sel) = self.select_msg.as_mut() {
                if !sel.choices.is_empty() {
                    if up {
                        sel.selected = if sel.selected == 0 {
                            sel.choices.len() - 1
                        } else {
                            sel.selected - 1
                        };
                    } else if down {
                        sel.selected = (sel.selected + 1) % sel.choices.len();
                    }
                }
            }
        }

        if let Some(sel) = self.select_msg.as_mut() {
            let ui = self.ui.ui();
            let (drawn_native, native_choice) = self.system_ui.draw_select_box(
                ui,
                &self.asset_loader,
                sel.prompt.as_str(),
                &sel.choices,
                &mut sel.selected,
            );
            if drawn_native {
                if let Some(ans) = native_choice {
                    chosen_answer = Some(ans);
                }
            } else {
                let (origin, box_size) = calc_43_box(ui);
                let width = box_size[0] * 0.65;
                let height = box_size[1] * 0.30;
                let pos = [
                    origin[0] + (box_size[0] - width) * 0.5,
                    origin[1] + (box_size[1] - height) * 0.5,
                ];
                let bg = ui.push_style_color(imgui::StyleColor::WindowBg, [0.06, 0.08, 0.14, 0.90]);
                ui.window("select_msg")
                    .position(pos, imgui::Condition::Always)
                    .size([width, height], imgui::Condition::Always)
                    .movable(false)
                    .resizable(false)
                    .collapsible(false)
                    .title_bar(false)
                    .build(|| {
                        if !sel.prompt.is_empty() {
                            ui.text_wrapped(sel.prompt.as_str());
                            ui.separator();
                        }
                        for (idx, (answer_id, label)) in sel.choices.iter().enumerate() {
                            let prefix = if idx == sel.selected { "> " } else { "  " };
                            if ui.button(format!("{prefix}{label}")) {
                                chosen_answer = Some(*answer_id);
                            }
                        }
                    });
                bg.pop();
            }
        }

        if let Some(answer) = chosen_answer {
            self.last_select_answer = answer;
            self.select_msg = None;
            self.anykey_down = true;
        }
    }

    pub(super) fn update_audio(&mut self) {
        let sfx_vol = self.system_ui.sound_volume();
        for sound in self.sound_sources.values() {
            let mut sound = sound.borrow_mut();
            sound.set_gain(sfx_vol);
            sound.update();
        }

        self.sound_sources.retain(|_, s| {
            let sound = s.borrow();
            sound.state() != AudioSourceState::Stopped
        });

        self.bgm_source.set_gain(self.system_ui.music_volume());
        self.bgm_source.update();
    }

    pub(super) fn update_story_pic(&mut self) {
        if let Some(sprite) = &self.story_pic {
            let (start, size) = calc_43_box(&self.ui.ui());

            let style = self
                .ui
                .ui()
                .push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));

            self.ui
                .ui()
                .window("story_pic")
                .position(start, imgui::Condition::Always)
                .size(size, imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .draw_background(false)
                .scroll_bar(false)
                .nav_focus(false)
                .focused(false)
                .mouse_inputs(false)
                .build(|| {
                    Image::new(sprite.imgui_texture_id(), size).build(self.ui.ui());
                });

            style.pop();
        }
    }

    /// Draw the `intromsg` name-card, if one is up. Dismissed by the
    /// same any-key press that closes story / talk messages, so the
    /// card stays visible for exactly the line it introduces.
    pub(super) fn update_intro_pic(&mut self) {
        if !self.script_owns_dialog_dismissal() && self.anykey_down() {
            self.intro_pic = None;
        }

        let intro_pic = match &self.intro_pic {
            Some(p) => p,
            None => return,
        };

        let (origin, box_size) = calc_43_box(self.ui.ui());
        let scale = box_size[0] / 960.;
        let position = [
            origin[0] + intro_pic.position[0] * scale,
            origin[1] + intro_pic.position[1] * scale,
        ];
        let size = [
            intro_pic.sprite.width() as f32 * scale,
            intro_pic.sprite.height() as f32 * scale,
        ];

        let style = self
            .ui
            .ui()
            .push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));

        self.ui
            .ui()
            .window("intro_pic")
            .position(position, imgui::Condition::Always)
            .size(size, imgui::Condition::Always)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .title_bar(false)
            .draw_background(false)
            .scroll_bar(false)
            .nav_focus(false)
            .focused(false)
            .mouse_inputs(false)
            .build(|| {
                Image::new(intro_pic.sprite.imgui_texture_id(), size).build(self.ui.ui());
            });

        style.pop();
    }

    pub(super) fn update_bigmap(&mut self) {
        if self.big_map.is_none() {
            return;
        }

        let (prev_pressed, next_pressed, confirm_pressed, cancel_pressed) = {
            let input = self.input_engine.borrow();
            let prev =
                input.get_key_state(Key::Left).pressed() || input.get_key_state(Key::Up).pressed();
            let next = input.get_key_state(Key::Right).pressed()
                || input.get_key_state(Key::Down).pressed();
            let confirm = input.get_key_state(Key::Enter).pressed()
                || input.get_key_state(Key::Space).pressed()
                || input.get_key_state(Key::GamePadSouth).pressed();
            let cancel = input.get_key_state(Key::Escape).pressed();
            (prev, next, confirm, cancel)
        };

        let mut chosen: Option<i32> = None;

        if cancel_pressed {
            chosen = Some(BIG_MAP_DEST_CANCEL);
        } else if let Some(bm) = self.big_map.as_mut() {
            let enabled: Vec<usize> = bm
                .slots
                .iter()
                .enumerate()
                .filter_map(|(i, &on)| on.then_some(i))
                .collect();

            if !enabled.is_empty() {
                if !enabled.contains(&bm.selected) {
                    bm.selected = enabled[0];
                }
                if prev_pressed {
                    let pos = enabled.iter().position(|&i| i == bm.selected).unwrap_or(0);
                    bm.selected = enabled[(pos + enabled.len() - 1) % enabled.len()];
                } else if next_pressed {
                    let pos = enabled.iter().position(|&i| i == bm.selected).unwrap_or(0);
                    bm.selected = enabled[(pos + 1) % enabled.len()];
                } else if confirm_pressed {
                    chosen = Some(bm.selected as i32);
                }
            }
        }

        if let Some(bm) = self.big_map.as_ref() {
            let ui = self.ui.ui();
            let (origin, box_size) = calc_43_box(ui);
            let sx = box_size[0] / 1024.0;
            let sy = box_size[1] / 768.0;

            let pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0., 0.]));
            let bg_col = ui.push_style_color(imgui::StyleColor::WindowBg, [0.05, 0.06, 0.09, 0.92]);
            ui.window("big_map")
                .position(origin, imgui::Condition::Always)
                .size(box_size, imgui::Condition::Always)
                .movable(false)
                .resizable(false)
                .collapsible(false)
                .title_bar(false)
                .scroll_bar(false)
                .build(|| {
                    if let Some(bg) = bm.bg_sprite.as_ref() {
                        ui.set_cursor_pos([0., 0.]);
                        Image::new(bg.imgui_texture_id(), box_size).build(ui);
                    }

                    if let Some(flag) = bm.flag_sprite.as_ref() {
                        if (0..BIG_MAP_AREA_COUNT as i32).contains(&bm.origin) {
                            let r = BIG_MAP_AREA_RECTS[bm.origin as usize];
                            let fw = 51.0 * sx;
                            let fh = 51.0 * sy;
                            ui.set_cursor_pos([
                                (r[0] + r[2] * 0.5) * sx - fw * 0.5,
                                (r[1] + r[3] * 0.5) * sy - fh * 0.5,
                            ]);
                            Image::new(flag.imgui_texture_id(), [fw, fh]).build(ui);
                        }
                    }

                    for i in 0..BIG_MAP_AREA_COUNT {
                        if !bm.slots[i] {
                            continue;
                        }
                        let is_sel = i == bm.selected;
                        let r = BIG_MAP_AREA_RECTS[i];
                        let nr = BIG_MAP_NAME_RECTS[i];

                        if let Some(sp) = bm.name_sprites[i].as_ref() {
                            ui.set_cursor_pos([nr[0] * sx, nr[1] * sy]);
                            Image::new(sp.imgui_texture_id(), [nr[2] * sx, nr[3] * sy]).build(ui);
                        }

                        let btn_color = if is_sel {
                            [0.95, 0.78, 0.25, 0.42]
                        } else {
                            [0.25, 0.45, 0.75, 0.24]
                        };
                        let col = ui.push_style_color(imgui::StyleColor::Button, btn_color);
                        let hov = ui.push_style_color(
                            imgui::StyleColor::ButtonHovered,
                            [1.0, 0.85, 0.30, 0.55],
                        );
                        ui.set_cursor_pos([r[0] * sx, r[1] * sy]);
                        let label = if bm.name_sprites[i].is_some() {
                            format!("##bigmap_area_{i}")
                        } else if is_sel {
                            format!("> Area {i}##bigmap_area_{i}")
                        } else {
                            format!("Area {i}##bigmap_area_{i}")
                        };
                        if ui.button_with_size(label, [r[2] * sx, r[3] * sy]) {
                            chosen = Some(i as i32);
                        }
                        hov.pop();
                        col.pop();
                    }

                    ui.set_cursor_pos([BIG_MAP_EXIT_RECT[0] * sx, BIG_MAP_EXIT_RECT[1] * sy]);
                    if ui.button_with_size(
                        "Exit##bigmap_exit",
                        [BIG_MAP_EXIT_RECT[2] * sx, BIG_MAP_EXIT_RECT[3] * sy],
                    ) {
                        chosen = Some(BIG_MAP_DEST_CANCEL);
                    }
                });
            bg_col.pop();
            pad.pop();
        }

        if let Some(dest) = chosen {
            self.big_map_dest = dest;
        }
    }

    pub(super) fn update_video(&mut self) {
        if self.video_player.get_state() == radiance::video::VideoStreamState::Playing {
            if self
                .input_engine
                .borrow()
                .get_key_state(Key::Escape)
                .pressed()
            {
                self.video_player.stop();
                return;
            }

            let source_size = self.video_player.get_source_size().unwrap();
            self.movie_texture = crate::utils::play_movie(
                self.ui.ui(),
                &mut self.video_player,
                self.movie_texture,
                source_size,
                false,
            );
        }
    }

    pub(super) fn anykey_down(&mut self) -> bool {
        self.input_engine
            .borrow()
            .get_key_state(Key::Space)
            .pressed()
            || self
                .input_engine
                .borrow()
                .get_key_state(Key::Escape)
                .pressed()
            || self
                .input_engine
                .borrow()
                .get_key_state(Key::GamePadSouth)
                .pressed()
    }
}

pub(super) fn decode_big5(s: *const c_char) -> String {
    let str = unsafe { std::ffi::CStr::from_ptr(s) };
    let (cow, had_errors) = encoding_rs::BIG5.decode_without_bom_handling(str.to_bytes());
    if had_errors {
        cow.replace('\u{FFFD}', "")
    } else {
        cow.into_owned()
    }
}

pub(super) struct StoryMsg {
    pub(super) text: String,
    pub(super) position: [f32; 2],
}

/// A `intromsg` character name-card: an `interface\CharIntro\introNNN`
/// sprite resolved through the shared ATP resource index, plus the
/// script-supplied position in the game's 960x720 design space.
pub(super) struct IntroPic {
    pub(super) sprite: Sprite,
    /// Top-left corner, in 960x720 design-space units.
    pub(super) position: [f32; 2],
}

pub(super) struct TalkMsg {
    /// Speaker name parsed from the script. Drawn in the message box
    /// and surfaced to the agent snapshot as `dialog.avatar`.
    pub(super) name: String,
    pub(super) text: String,
}

pub(super) struct SelectMsg {
    pub(super) prompt: String,
    pub(super) choices: Vec<(i32, String)>,
    pub(super) selected: usize,
}

pub(super) const BIG_MAP_AREA_COUNT: usize = 7;
pub(super) const BIG_MAP_DEST_PENDING: i32 = -1;
pub(super) const BIG_MAP_DEST_CANCEL: i32 = -2;

/// Native `GuiBigMap.txt` `btnArea0..6` rects in 1024×768 design space.
const BIG_MAP_AREA_RECTS: [[f32; 4]; BIG_MAP_AREA_COUNT] = [
    [234., 422., 113., 110.],
    [632., 412., 98., 99.],
    [436., 309., 112., 116.],
    [346., 426., 149., 112.],
    [694., 83., 157., 107.],
    [482., 245., 128., 108.],
    [314., 368., 111., 98.],
];

/// Native `GuiBigMap.txt` `picAreaName0..6` rects in 1024×768 design space.
const BIG_MAP_NAME_RECTS: [[f32; 4]; BIG_MAP_AREA_COUNT] = [
    [180., 445., 87., 41.],
    [575., 425., 87., 41.],
    [510., 335., 87., 41.],
    [435., 495., 87., 41.],
    [645., 90., 87., 41.],
    [435., 255., 87., 41.],
    [265., 375., 87., 41.],
];

/// Native `GuiBigMap.txt` `btnExit` rect in 1024×768 design space.
const BIG_MAP_EXIT_RECT: [f32; 4] = [955., 15., 63., 56.];

pub(super) struct BigMapState {
    pub(super) origin: i32,
    pub(super) slots: [bool; BIG_MAP_AREA_COUNT],
    pub(super) bg_sprite: Option<Sprite>,
    pub(super) flag_sprite: Option<Sprite>,
    pub(super) name_sprites: [Option<Sprite>; BIG_MAP_AREA_COUNT],
    pub(super) selected: usize,
}

pub(super) fn calc_43_box(ui: &imgui::Ui) -> ([f32; 2], [f32; 2]) {
    let [width, height] = ui.io().display_size;

    let start = if width > height {
        let x = (width - height * 4. / 3.) / 2.;
        [x, 0.]
    } else {
        let y = (height - width * 3. / 4.) / 2.;
        [0., y]
    };

    let size = if width > height {
        [height * 4. / 3., height]
    } else {
        [width, width * 3. / 4.]
    };

    (start, size)
}
