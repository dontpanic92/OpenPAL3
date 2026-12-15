use std::os::raw::c_char;

use encoding::{DecoderTrap, Encoding};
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
        if self.anykey_down() {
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
        if self.anykey_down() {
            self.talk_msg = None;
        }

        let ui = self.ui.ui();
        if let Some(talk_msg) = &self.talk_msg {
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

        if let Some(sel) = self.select_msg.as_ref() {
            let ui = self.ui.ui();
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

        if let Some(answer) = chosen_answer {
            self.last_select_answer = answer;
            self.select_msg = None;
            self.anykey_down = true;
        }
    }

    pub(super) fn update_audio(&mut self) {
        for sound in self.sound_sources.values() {
            let mut sound = sound.borrow_mut();
            sound.update();
        }

        self.sound_sources.retain(|_, s| {
            let sound = s.borrow();
            sound.state() != AudioSourceState::Stopped
        });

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
        if self.anykey_down() {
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
    let str = encoding::all::BIG5_2003.decode(str.to_bytes(), DecoderTrap::Ignore);
    match str {
        Ok(str) => str,
        Err(str) => format!("{:?}", str),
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
