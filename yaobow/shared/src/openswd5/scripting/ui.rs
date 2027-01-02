use std::os::raw::c_char;

use radiance::{
    audio::AudioSourceState,
    input::Key,
    rendering::Sprite,
    ui::{ImmediateWindowOptions, UiStyleColor},
};

use super::super::prompt_text::{StoryPosition, plain_text};
use super::SWD5Context;

impl SWD5Context {
    pub(super) fn update_interact_prompt(&self) {
        let Some((_, ref name)) = self.interact_prompt else {
            return;
        };
        let (origin, box_size) = calc_43_box(self.ui.frame_input().viewport.size);
        let width = 260.0_f32.min(box_size[0] * 0.45);
        let height = 38.0;
        let pos = [
            origin[0] + (box_size[0] - width) * 0.5,
            origin[1] + box_size[1] - height - 24.0,
        ];
        self.ui.with_immediate_window(
            "interact_prompt",
            ImmediateWindowOptions {
                position: Some(pos),
                size: Some([width, height]),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                no_inputs: true,
                window_bg: Some([0.06, 0.08, 0.14, 0.85]),
                ..Default::default()
            },
            |imm| {
                imm.text(format!("[Space / F] Talk: {name}"));
            },
        );
    }

    pub(super) fn update_story_layer(&mut self) {
        if !self.script_owns_dialog_dismissal() && self.anykey_down() {
            self.story_msg = None;
            self.intro_pic = None;
        }

        if self.story_pic.is_none()
            && !self.story_presentation.active()
            && self.intro_pic.is_none()
            && self.story_msg.is_none()
        {
            return;
        }
        let display_size = self.ui.frame_input().viewport.size;
        // A picture that appears mid-narration must not reorder the prompt.
        self.ui.with_immediate_window(
            "swd_story",
            ImmediateWindowOptions {
                position: Some([0., 0.]),
                size: Some(display_size),
                movable: false,
                resizable: false,
                collapsible: false,
                title_bar: false,
                draw_background: false,
                scroll_bar: false,
                save_settings: false,
                no_inputs: true,
                window_padding: Some([0., 0.]),
                ..Default::default()
            },
            |imm| {
                let ([x, y], [w, h]) = calc_43_box(display_size);
                if let Some(sprite) = &self.story_pic {
                    imm.draw_sprite(sprite, [x, y], [w, h], [0., 0.], [1., 1.], [1., 1., 1., 1.]);
                }
                self.story_presentation.paint(imm);
                if let Some(intro_pic) = &self.intro_pic {
                    let scale = w / 960.;
                    let min = [
                        x + intro_pic.position[0] * scale,
                        y + intro_pic.position[1] * scale,
                    ];
                    let size = [
                        intro_pic.sprite.width() as f32 * scale,
                        intro_pic.sprite.height() as f32 * scale,
                    ];
                    imm.draw_sprite(
                        &intro_pic.sprite,
                        min,
                        size,
                        [0., 0.],
                        [1., 1.],
                        [1., 1., 1., 1.],
                    );
                }
                if let Some(story_msg) = &self.story_msg {
                    imm.with_clip_rect([x, y], [x + w, y + h], true, || {
                        self.system_ui.draw_story_box(
                            imm,
                            &self.asset_loader,
                            &story_msg.text,
                            story_msg.position,
                        );
                    });
                }
            },
        );
    }

    pub(super) fn update_talkmsg(&mut self) {
        if !self.script_owns_dialog_dismissal() && self.anykey_down() {
            self.talk_msg = None;
        }

        if let Some(talk_msg) = self.talk_msg.as_ref() {
            if self.system_ui.draw_talk_box(
                &self.ui,
                &self.asset_loader,
                talk_msg.name.as_str(),
                talk_msg.text.as_str(),
            ) {
                return;
            }

            let (origin, box_size) = calc_43_box(self.ui.frame_input().viewport.size);
            let width = box_size[0] * 0.84;
            let height = box_size[1] * 0.22;
            let pos = [
                origin[0] + (box_size[0] - width) * 0.5,
                origin[1] + box_size[1] - height - box_size[1] * 0.05,
            ];

            self.ui.with_immediate_window(
                "talk_msg",
                ImmediateWindowOptions {
                    position: Some(pos),
                    size: Some([width, height]),
                    movable: false,
                    resizable: false,
                    collapsible: false,
                    title_bar: false,
                    scroll_bar: false,
                    window_bg: Some([0.05, 0.06, 0.10, 0.80]),
                    ..Default::default()
                },
                |imm| {
                    if !talk_msg.name.is_empty() {
                        imm.text_colored([1.0, 0.88, 0.45, 1.0], plain_text(&talk_msg.name));
                        imm.separator();
                    }
                    imm.text_wrapped(plain_text(&talk_msg.text));
                },
            );
        }
    }

    pub(super) fn update_missionmsg(&mut self) {
        if self.anykey_down() {
            self.mission_msg = None;
        }

        if let Some(mission_msg) = &self.mission_msg {
            if self
                .system_ui
                .draw_mission_box(&self.ui, &self.asset_loader, mission_msg)
            {
                return;
            }
            let (origin, box_size) = calc_43_box(self.ui.frame_input().viewport.size);
            let width = box_size[0] * 0.72;
            let height = box_size[1] * 0.14;
            let pos = [
                origin[0] + (box_size[0] - width) * 0.5,
                origin[1] + box_size[1] * 0.40,
            ];

            self.ui.with_immediate_window(
                "mission_msg",
                ImmediateWindowOptions {
                    position: Some(pos),
                    size: Some([width, height]),
                    movable: false,
                    resizable: false,
                    collapsible: false,
                    title_bar: false,
                    scroll_bar: false,
                    window_bg: Some([0.10, 0.07, 0.04, 0.88]),
                    ..Default::default()
                },
                |imm| {
                    imm.text_wrapped(plain_text(mission_msg));
                },
            );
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
            let (drawn_native, native_choice) = self.system_ui.draw_select_box(
                &self.ui,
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
                let (origin, box_size) = calc_43_box(self.ui.frame_input().viewport.size);
                let width = box_size[0] * 0.65;
                let height = box_size[1] * 0.30;
                let pos = [
                    origin[0] + (box_size[0] - width) * 0.5,
                    origin[1] + (box_size[1] - height) * 0.5,
                ];
                self.ui.with_immediate_window(
                    "select_msg",
                    ImmediateWindowOptions {
                        position: Some(pos),
                        size: Some([width, height]),
                        movable: false,
                        resizable: false,
                        collapsible: false,
                        title_bar: false,
                        window_bg: Some([0.06, 0.08, 0.14, 0.90]),
                        ..Default::default()
                    },
                    |imm| {
                        if !sel.prompt.is_empty() {
                            imm.text_wrapped(sel.prompt.as_str());
                            imm.separator();
                        }
                        for (idx, (answer_id, label)) in sel.choices.iter().enumerate() {
                            let prefix = if idx == sel.selected { "> " } else { "  " };
                            if imm.button(&format!("sel_{idx}"), &format!("{prefix}{label}")) {
                                chosen_answer = Some(*answer_id);
                            }
                        }
                    },
                );
            }
        }

        if let Some(answer) = chosen_answer {
            self.last_select_answer = answer;
            self.select_msg = None;
            self.anykey_down = true;
        }
    }

    pub(super) fn update_audio(&mut self, delta_sec: f32) {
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

        self.music.update(
            |id| self.asset_loader.load_music(id),
            delta_sec,
            self.system_ui.music_volume(),
        );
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
            let (origin, box_size) = calc_43_box(self.ui.frame_input().viewport.size);
            let sx = box_size[0] / 1024.0;
            let sy = box_size[1] / 768.0;

            self.ui.with_immediate_window(
                "big_map",
                ImmediateWindowOptions {
                    position: Some(origin),
                    size: Some(box_size),
                    movable: false,
                    resizable: false,
                    collapsible: false,
                    title_bar: false,
                    scroll_bar: false,
                    window_padding: Some([0., 0.]),
                    window_bg: Some([0.05, 0.06, 0.09, 0.92]),
                    ..Default::default()
                },
                |imm| {
                    if let Some(bg) = bm.bg_sprite.as_ref() {
                        imm.set_cursor_pos([0., 0.]);
                        imm.image(bg, box_size, [0., 0.], [1., 1.], [1., 1., 1., 1.]);
                    }

                    if let Some(flag) = bm.flag_sprite.as_ref() {
                        if (0..BIG_MAP_AREA_COUNT as i32).contains(&bm.origin) {
                            let r = BIG_MAP_AREA_RECTS[bm.origin as usize];
                            let fw = 51.0 * sx;
                            let fh = 51.0 * sy;
                            imm.set_cursor_pos([
                                (r[0] + r[2] * 0.5) * sx - fw * 0.5,
                                (r[1] + r[3] * 0.5) * sy - fh * 0.5,
                            ]);
                            imm.image(flag, [fw, fh], [0., 0.], [1., 1.], [1., 1., 1., 1.]);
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
                            imm.set_cursor_pos([nr[0] * sx, nr[1] * sy]);
                            imm.image(
                                sp,
                                [nr[2] * sx, nr[3] * sy],
                                [0., 0.],
                                [1., 1.],
                                [1., 1., 1., 1.],
                            );
                        }

                        let btn_color = if is_sel {
                            [0.95, 0.78, 0.25, 0.42]
                        } else {
                            [0.25, 0.45, 0.75, 0.24]
                        };
                        imm.with_style_color(UiStyleColor::Button, btn_color, || {
                            imm.with_style_color(
                                UiStyleColor::ButtonHovered,
                                [1.0, 0.85, 0.30, 0.55],
                                || {
                                    imm.set_cursor_pos([r[0] * sx, r[1] * sy]);
                                    let label = if bm.name_sprites[i].is_some() {
                                        format!("##bigmap_area_{i}")
                                    } else if is_sel {
                                        format!("> Area {i}##bigmap_area_{i}")
                                    } else {
                                        format!("Area {i}##bigmap_area_{i}")
                                    };
                                    if imm.button_with_size(&label, [r[2] * sx, r[3] * sy]) {
                                        chosen = Some(i as i32);
                                    }
                                },
                            );
                        });
                    }

                    imm.set_cursor_pos([BIG_MAP_EXIT_RECT[0] * sx, BIG_MAP_EXIT_RECT[1] * sy]);
                    if imm.button_with_size(
                        "Exit##bigmap_exit",
                        [BIG_MAP_EXIT_RECT[2] * sx, BIG_MAP_EXIT_RECT[3] * sy],
                    ) {
                        chosen = Some(BIG_MAP_DEST_CANCEL);
                    }
                },
            );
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
            self.movie_texture = self.ui.play_movie(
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
    pub(super) position: StoryPosition,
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

pub(super) fn calc_43_box([width, height]: [f32; 2]) -> ([f32; 2], [f32; 2]) {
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
