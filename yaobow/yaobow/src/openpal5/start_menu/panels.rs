use super::*;
use encoding::{DecoderTrap, Encoding};
use layout::{MenuPanel, PictureStates, Scrollbar};
use shared::openpal5::script::ScriptIndex;

pub(super) mod music;

const DLC_PAGE_SIZE: usize = 3;
const SAVE_ROWS: usize = 10;
const LOCKED_CG_PICTURE: u32 = 2822;
pub(super) const PREQUEL_CG_FRAME: u32 = 2654;

mod save_cards;

#[derive(Debug)]
pub(super) struct DlcChapter {
    title: String,
    pictures: PictureStates,
    script: Option<u32>,
}

pub(super) fn load_dlc(vfs: &MiniFs) -> Vec<DlcChapter> {
    let Ok(bytes) = vfs.read_to_end("/Pal5DLC.ini") else {
        return Vec::new();
    };
    let Ok(text) = encoding::all::GBK.decode(&bytes, DecoderTrap::Replace) else {
        return Vec::new();
    };
    let scripts = ScriptIndex::load(vfs).ok();
    let mut chapters: Vec<_> = text
        .split('[')
        .filter_map(|section| {
            let (section, body) = section.split_once(']')?;
            section.strip_prefix("DLC")?.parse::<u32>().ok()?;
            let fields: HashMap<_, _> = body
                .lines()
                .filter_map(|line| line.split_once('='))
                .map(|(key, value)| (key.trim(), value.trim()))
                .collect();
            let number = |key| fields.get(key)?.parse::<u32>().ok();
            let index = number("Start_Index1")?;
            let active = layout::panel_picture_id(number("Start_ActivePicID1")?);
            let disabled = layout::panel_picture_id(number("Start_DisablePicID1")?);
            let script = number("Start_Script1").filter(|&id| {
                let Some(entry) = scripts.as_ref().and_then(|scripts| scripts.entry(id)) else {
                    return false;
                };
                vfs.open(&entry.vfs_path).is_ok()
                    && fields.get("CheckFile").is_some_and(|path| {
                        vfs.open(&format!("/{}", path.replace('\\', "/"))).is_ok()
                    })
            });
            Some((
                index,
                DlcChapter {
                    title: fields
                        .get("Start_Desc1")
                        .or_else(|| fields.get("Name"))?
                        .to_string(),
                    pictures: PictureStates {
                        normal: active,
                        hover: active,
                        down: active,
                        disabled,
                    },
                    script,
                },
            ))
        })
        .collect();
    chapters.sort_by_key(|(index, _)| *index);
    chapters.into_iter().map(|(_, chapter)| chapter).collect()
}

pub(super) fn picture_ids(
    panel: &MenuPanel,
    chapters: &[DlcChapter],
    game: GameType,
) -> impl Iterator<Item = u32> {
    let states = |pictures: PictureStates| {
        [
            pictures.normal,
            pictures.hover,
            pictures.down,
            pictures.disabled,
        ]
    };
    panel
        .controls
        .iter()
        .filter(|control| control.visible)
        .flat_map(move |control| {
            control
                .pictures
                .into_iter()
                .flat_map(states)
                .chain(control.scrollbar.into_iter().flat_map(move |bar| {
                    [bar.up, bar.thumb, bar.down].into_iter().flat_map(states)
                }))
                .chain(control.music_row.map(|style| style.highlight))
        })
        .chain(
            (panel.kind == PanelKind::Dlc)
                .then_some(chapters)
                .into_iter()
                .flatten()
                .flat_map(move |chapter| states(chapter.pictures)),
        )
        .chain((panel.kind == PanelKind::CgReplay).then_some(LOCKED_CG_PICTURE))
        .chain(
            (panel.kind == PanelKind::CgReplay && game == GameType::PAL5Q)
                .then_some(PREQUEL_CG_FRAME),
        )
        .chain((panel.kind == PanelKind::Music).then_some(music::LIST_BACKING))
        .chain(
            (panel.kind == PanelKind::Load && game == GameType::PAL5Q)
                .then(save_cards::picture_ids)
                .into_iter()
                .flatten(),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Close,
    Movie(i32),
    Load(i32),
    ConfirmLoad,
    CancelLoad,
    Dlc(u32),
    DlcPage(i32),
    ScrollBy(i32),
    ScrollPage(i32),
    ScrollThumb,
    MusicPage(usize),
    MusicPlay,
}

#[derive(Default)]
pub(super) struct PanelState {
    pressed: Option<Target>,
    scroll: f32,
    scroll_repeat: f32,
    thumb_grab: f32,
    thumb_start: (f32, f32),
    cg_focus: Option<i32>,
    dlc_page: usize,
    confirming_slot: Option<i32>,
}

impl PanelState {
    fn scroll_control(
        &mut self,
        pointer: &mut Pointer,
        rect: Rect,
        target: Target,
        enabled: bool,
        sound: u32,
        repeat_delta: Option<f32>,
    ) -> (bool, bool) {
        let Some(delta) = repeat_delta else {
            let hovered = pointer.button(rect, target, enabled, sound);
            let step = pointer
                .activated
                .is_some_and(|(active, _)| active == target);
            return (hovered, step);
        };
        let hovered = pointer.press(rect, target, enabled);
        if !enabled || !pointer.down || pointer.pressed != Some(target) {
            return (hovered, false);
        }
        if pointer.clicked {
            self.scroll_repeat = 0.3;
            if matches!(target, Target::ScrollBy(_)) {
                pointer.activated = Some((target, sound));
            }
            return (hovered, true);
        }
        if matches!(target, Target::ScrollPage(_)) && !hovered {
            return (hovered, false);
        }
        self.scroll_repeat -= delta;
        if self.scroll_repeat > 0.0 {
            return (hovered, false);
        }
        // Keep the 100 ms cadence without replaying missed steps after a stall.
        self.scroll_repeat = 0.1 - (-self.scroll_repeat).rem_euclid(0.1);
        (hovered, true)
    }
}

#[cfg(test)]
impl PanelState {
    pub(super) fn at_start(&self) -> bool {
        self.scroll == 0.0
    }

    pub(super) fn scroll_offset(&self) -> f32 {
        self.scroll
    }

    pub(super) fn confirming_slot(&self) -> Option<i32> {
        self.confirming_slot
    }
}

struct Pointer {
    x: f32,
    y: f32,
    clicked: bool,
    down: bool,
    pressed: Option<Target>,
    activated: Option<(Target, u32)>,
}

impl Pointer {
    fn new(ui: &ComRc<IUiHost>, pressed: Option<Target>) -> Self {
        Self {
            x: ui.mouse_pos_x(),
            y: ui.mouse_pos_y(),
            clicked: ui.mouse_clicked(0),
            down: ui.mouse_down(0),
            pressed,
            activated: None,
        }
    }

    fn over(&self, rect: Rect) -> bool {
        rect.contains(self.x, self.y)
    }

    fn press(&mut self, rect: Rect, target: Target, enabled: bool) -> bool {
        let hovered = enabled && self.over(rect);
        if hovered && self.clicked {
            self.pressed = Some(target);
        }
        hovered
    }

    fn button(&mut self, rect: Rect, target: Target, enabled: bool, sound: u32) -> bool {
        let hovered = self.press(rect, target, enabled);
        if hovered && !self.down && self.pressed == Some(target) {
            self.activated = Some((target, sound));
        }
        hovered
    }

    fn picture(
        &self,
        pictures: PictureStates,
        enabled: bool,
        hovered: bool,
        target: Target,
    ) -> u32 {
        if !enabled {
            pictures.disabled
        } else if hovered && self.down && self.pressed == Some(target) {
            pictures.down
        } else if hovered {
            pictures.hover
        } else {
            pictures.normal
        }
    }

    fn scrollbar_picture(
        &self,
        pictures: PictureStates,
        enabled: bool,
        hovered: bool,
        target: Target,
        prequel: bool,
    ) -> u32 {
        let hovered = if prequel
            && self.down
            && matches!(
                self.pressed,
                Some(Target::ScrollThumb | Target::ScrollBy(_) | Target::ScrollPage(_))
            ) {
            self.pressed == Some(target)
        } else {
            hovered
        };
        self.picture(pictures, enabled, hovered, target)
    }
}

impl Pal5StartMenuDirector {
    fn panel_button(
        &self,
        pointer: &mut Pointer,
        rect: Rect,
        target: Target,
        enabled: bool,
        sound: u32,
    ) -> bool {
        let sound_on_press = self.game == GameType::PAL5Q;
        let hovered = pointer.button(
            rect,
            target,
            enabled,
            if sound_on_press { 0 } else { sound },
        );
        if sound_on_press && hovered && pointer.clicked && sound != 0 {
            self.audio.play_sound(sound);
        }
        hovered
    }

    pub(super) fn render_panel(
        &self,
        ui: &ComRc<IUiHost>,
        panel: &MenuPanel,
        scale: f32,
        offset_x: f32,
        offset_y: f32,
        load_confirmation: Option<&MenuPanel>,
    ) {
        let fit = |rect: Rect| rect.scaled(scale, offset_x, offset_y);
        let mut state = self.panel_state.borrow_mut();
        let confirming = state.confirming_slot.is_some();
        let mut pointer = Pointer::new(ui, state.pressed);
        let input = self.input.borrow();
        let back = input.get_key_state(Key::GamePadEast).pressed();
        let accept = input.get_key_state(Key::GamePadSouth).pressed();
        let key = |k| !confirming && input.get_key_state(k).pressed();
        if (self.game != GameType::PAL5Q && key(Key::Escape)) || key(Key::GamePadEast) {
            self.screen.set(MenuScreen::Root);
            self.audio.play_sound(1205);
            return;
        }
        let pad_up = key(Key::GamePadDPadUp);
        let pad_down = key(Key::GamePadDPadDown);
        let pad_left = key(Key::GamePadDPadLeft);
        let pad_right = key(Key::GamePadDPadRight);
        let up = key(Key::Up) || pad_up;
        let down = key(Key::Down) || pad_down;
        let left = key(Key::Left) || pad_left;
        let right = key(Key::Right) || pad_right;
        let cg_confirm = key(Key::GamePadSouth)
            || (self.game != GameType::PAL5Q && (key(Key::Enter) || key(Key::Space)));
        drop(input);
        let mut confirmation_pointer = confirming.then(|| {
            std::mem::replace(
                &mut pointer,
                Pointer {
                    x: f32::NEG_INFINITY,
                    y: f32::NEG_INFINITY,
                    clicked: false,
                    down: false,
                    pressed: None,
                    activated: None,
                },
            )
        });
        let cg_available = self.cg_available.get();

        self.draw_sprite_id(ui, panel.picture, fit(panel.rect));
        for control in &panel.controls {
            // These are backing plates, even when listed after their content in XML.
            if control.visible
                && matches!(
                    control.name.as_str(),
                    "Label" | "Label0" | "Label1" | "Plane1" | "Plane2"
                )
                && let Some(pictures) = control.pictures
            {
                self.draw_sprite_id(ui, pictures.normal, fit(control.rect));
            }
        }
        if panel.kind == PanelKind::CgReplay {
            let [up, down, left, right] = if self.game == GameType::PAL5Q {
                [pad_up, pad_down, pad_left, pad_right]
            } else {
                [up, down, left, right]
            };
            if let Some(step) = up
                .then_some(-5)
                .or(down.then_some(5))
                .or(left.then_some(-1))
                .or(right.then_some(1))
            {
                state.cg_focus = next_movie(&cg_available, state.cg_focus, step);
            }
            if pointer.clicked {
                state.cg_focus = None;
            }
            if cg_confirm && let Some(movie) = state.cg_focus {
                pointer.activated = Some((Target::Movie(movie), 1001));
            }
        }

        let dlc = self
            .dlc_chapters
            .chunks(DLC_PAGE_SIZE)
            .nth(state.dlc_page)
            .unwrap_or_default();
        for control in &panel.controls {
            if !control.visible {
                continue;
            }
            let rect = fit(control.rect);
            let name = control.name.as_str();
            let numbered = |prefix| {
                name.strip_prefix(prefix)?
                    .parse::<usize>()
                    .ok()?
                    .checked_sub(1)
                    .filter(|&index| index < DLC_PAGE_SIZE)
            };
            if let Some(chapter) = numbered("LabelINDLC").and_then(|i| dlc.get(i)) {
                self.draw_panel_text(
                    rect,
                    &chapter.title,
                    control.text_size * scale,
                    true,
                    0.0,
                    None,
                );
            } else if name.starts_with("LabelINDLC")
                || matches!(name, "Label" | "Label0" | "Label1" | "Plane1" | "Plane2")
            {
                continue;
            } else if control.closes_panel {
                let enabled = control.enabled;
                let hovered = self.panel_button(
                    &mut pointer,
                    rect,
                    Target::Close,
                    enabled,
                    control.down_sound,
                );
                if let Some(pictures) = control.pictures {
                    self.draw_sprite_id(
                        ui,
                        pointer.picture(pictures, enabled, hovered, Target::Close),
                        rect,
                    );
                }
            } else if let Some(movie) = control.cg_movie {
                let enabled = control.enabled && cg_available[movie as usize];
                let target = Target::Movie(movie);
                let hovered =
                    self.panel_button(&mut pointer, rect, target, enabled, control.down_sound);
                if let Some(pictures) = control.pictures {
                    let id = if enabled {
                        pointer.picture(
                            pictures,
                            true,
                            hovered || state.cg_focus == Some(movie),
                            target,
                        )
                    } else {
                        LOCKED_CG_PICTURE
                    };
                    self.draw_sprite_id(ui, id, rect);
                    if self.game == GameType::PAL5Q {
                        self.draw_sprite_id(ui, PREQUEL_CG_FRAME, rect);
                    }
                }
            } else if panel.kind == PanelKind::CgReplay
                && (name.starts_with("ButtonCg") || name == "Button")
            {
                // The Prequel's card frames are drawn with their movie buttons above.
                continue;
            } else if let Some(index) = numbered("ButtonDLC") {
                if let Some(chapter) = dlc.get(index) {
                    if let Some(id) = chapter.script {
                        pointer.button(rect, Target::Dlc(id), true, control.down_sound);
                    }
                    let id = if chapter.script.is_some() {
                        chapter.pictures.normal
                    } else {
                        chapter.pictures.disabled
                    };
                    self.draw_sprite_id(ui, id, rect);
                }
            } else if numbered("Labelsmall").is_some_and(|i| i >= dlc.len()) {
                continue;
            } else if matches!(name, "ButtonMinus" | "ButtonPlus") {
                let step = if name == "ButtonMinus" { -1 } else { 1 };
                let enabled = control.enabled
                    && dlc_page(state.dlc_page, step, self.dlc_chapters.len()).is_some();
                let target = Target::DlcPage(step);
                let hovered = pointer.button(rect, target, enabled, control.down_sound);
                if enabled && ((step < 0 && left) || (step > 0 && right)) {
                    pointer.activated = Some((target, control.down_sound));
                }
                if let Some(pictures) = control.pictures {
                    self.draw_sprite_id(
                        ui,
                        pointer.picture(pictures, enabled, hovered, target),
                        rect,
                    );
                }
            } else if name == "Labelcount" {
                self.draw_panel_text(
                    rect,
                    &(state.dlc_page + 1).to_string(),
                    control.text_size * scale,
                    true,
                    0.0,
                    None,
                );
            } else if name == "ButtonLoadContent" {
                if self.game == GameType::PAL5Q {
                    self.render_save_cards(
                        ui,
                        rect,
                        scale,
                        &mut pointer,
                        &mut state,
                        i32::from(pad_down) - i32::from(pad_up),
                    );
                } else {
                    self.render_load_slots(ui, rect, scale, &mut pointer, &mut state, up, down);
                }
            } else if let Some(text) = &control.text {
                let bar = panel.controls.iter().find_map(|control| {
                    control
                        .scrollbar
                        .map(|bar| (fit(control.rect), bar, control.down_sound))
                });
                let prequel_caption = self.game == GameType::PAL5Q
                    && matches!(panel.kind, PanelKind::History | PanelKind::Info);
                let size = control.text_size * scale;
                let size = if prequel_caption {
                    caption_pixel_size(size, self.ui.dpi_scale())
                } else {
                    size
                };
                let (lines, max, step, page, steps) = if prequel_caption {
                    let lines = self.prequel_caption_lines(text, rect.width, size, panel.kind);
                    let (page, max) = caption_scroll_range(lines.len(), rect.height, size);
                    (
                        lines,
                        max as f32,
                        1.0,
                        page as f32,
                        (i32::from(pad_down) - i32::from(pad_up)) as f32,
                    )
                } else {
                    let lines: Vec<_> = text.split('\n').collect();
                    let height = self.panel_text_height(&lines, rect.width, size);
                    let wheel = if pointer.over(fit(panel.rect)) {
                        ui.mouse_wheel()
                    } else {
                        0.0
                    };
                    (
                        lines,
                        (height - rect.height).max(0.0),
                        size,
                        rect.height,
                        i32::from(down) as f32 - i32::from(up) as f32 - 3.0 * wheel,
                    )
                };
                state.scroll = (state.scroll + steps * step).clamp(0.0, max);
                if let Some((bar_rect, bar, sound)) = bar {
                    self.panel_scrollbar(
                        ui,
                        bar_rect,
                        bar,
                        scale,
                        &mut state,
                        &mut pointer,
                        max,
                        [step, page],
                        sound,
                    );
                }
                let color = if self.game == GameType::PAL5Q {
                    control.text_color
                } else {
                    None
                };
                if prequel_caption {
                    self.draw_prequel_caption(
                        rect,
                        lines
                            .into_iter()
                            .skip(state.scroll as usize)
                            .take(page as usize),
                        size,
                        panel.kind,
                        control.text_centered,
                        color,
                    );
                } else {
                    self.draw_panel_text_lines(
                        rect,
                        lines,
                        size,
                        control.text_centered,
                        state.scroll,
                        color,
                        rect.width,
                    );
                }
            } else if let Some(pictures) = control.pictures {
                self.draw_sprite_id(ui, pictures.normal, rect);
            }
        }
        if let Some(pointer) = confirmation_pointer.as_mut()
            && let Some(panel) = load_confirmation
        {
            self.render_load_confirmation(ui, panel, fit, scale, pointer);
            let target = pointer.activated.map(|(target, _)| target);
            if back || target == Some(Target::CancelLoad) {
                state.confirming_slot = None;
                state.pressed = None;
            } else if accept || target == Some(Target::ConfirmLoad) {
                self.pending_load_slot.set(state.confirming_slot.take());
                state.pressed = None;
            } else {
                state.pressed = if pointer.down { pointer.pressed } else { None };
            }
            return;
        }
        state.pressed = if pointer.down { pointer.pressed } else { None };
        if let Some((target, sound)) = pointer.activated {
            if sound != 0 {
                self.audio.play_sound(sound);
            }
            match target {
                Target::Close => self.screen.set(MenuScreen::Root),
                Target::Movie(movie) => self.play_cg(movie),
                Target::Load(slot) if self.game == GameType::PAL5Q => {
                    if load_confirmation.is_some() {
                        state.confirming_slot = Some(slot);
                        self.audio.play_sound(1003);
                    }
                }
                Target::Load(slot) => self.pending_load_slot.set(Some(slot)),
                Target::Dlc(script) => self.pending_dlc.set(Some(script)),
                Target::DlcPage(step) => {
                    if let Some(page) = dlc_page(state.dlc_page, step, self.dlc_chapters.len()) {
                        state.dlc_page = page;
                    }
                }
                Target::ScrollBy(_)
                | Target::ScrollPage(_)
                | Target::ScrollThumb
                | Target::MusicPage(_)
                | Target::MusicPlay
                | Target::ConfirmLoad
                | Target::CancelLoad => {}
            }
        }
    }

    fn render_load_slots(
        &self,
        ui: &ComRc<IUiHost>,
        rect: Rect,
        scale: f32,
        pointer: &mut Pointer,
        state: &mut PanelState,
        up: bool,
        down: bool,
    ) {
        let row_height = rect.height / SAVE_ROWS as f32;
        let wheel = if pointer.over(rect) {
            ui.mouse_wheel()
        } else {
            0.0
        };
        let max = (100 - SAVE_ROWS) as f32;
        state.scroll = (state.scroll + i32::from(down) as f32 - i32::from(up) as f32 - 3.0 * wheel)
            .clamp(0.0, max);
        let bar_rect = Rect {
            x: rect.x + rect.width - 35.0 * scale,
            y: rect.y,
            width: 30.0 * scale,
            height: rect.height,
        };
        // The title Load backdrop includes a track; use the title's shared scroll buttons.
        if let Some((bar, sound)) = self
            .widescreen_layout
            .panels
            .iter()
            .flat_map(|panel| &panel.controls)
            .find_map(|control| control.scrollbar.map(|bar| (bar, control.down_sound)))
        {
            self.panel_scrollbar(
                ui,
                bar_rect,
                bar,
                scale,
                state,
                pointer,
                max,
                [1.0, SAVE_ROWS as f32],
                sound,
            );
        }
        let first = state.scroll.round() as i32 + 1;
        let slots = self.save_slots.borrow();
        for (row, slot) in (first..first + SAVE_ROWS as i32).enumerate() {
            let entry = slots.iter().find(|entry| entry.slot == slot);
            let label = if let Some(entry) = entry {
                format!("存档 {slot:02}  {}", entry.summary)
            } else {
                format!("存档 {slot:02}  （空）")
            };
            let rect = Rect {
                x: rect.x + 10.0 * scale,
                y: rect.y + row as f32 * row_height,
                width: bar_rect.x - rect.x - 20.0 * scale,
                height: row_height,
            };
            let hovered = pointer.button(rect, Target::Load(slot), entry.is_some(), 1001);
            let size = 20.0 * scale;
            self.draw_panel_text(
                Rect {
                    y: rect.y + (row_height - size) * 0.5,
                    ..rect
                },
                &label,
                size,
                false,
                0.0,
                Some(if hovered {
                    [0.19, 0.37, 0.22, 1.0]
                } else if entry.is_some() {
                    [0.06, 0.13, 0.09, 1.0]
                } else {
                    [0.24, 0.31, 0.27, 1.0]
                }),
            );
        }
    }

    fn panel_scrollbar(
        &self,
        ui: &ComRc<IUiHost>,
        rect: Rect,
        bar: Scrollbar,
        scale: f32,
        state: &mut PanelState,
        pointer: &mut Pointer,
        max: f32,
        [step, page]: [f32; 2],
        sound: u32,
    ) {
        let end = bar.end_size * scale;
        let thumb_size = bar.thumb_size * scale;
        let travel = (rect.height - 2.0 * end - thumb_size).max(0.0);
        let start = rect.y + end;
        let thumb_y = |scroll| {
            if max > 0.0 {
                start + scroll / max * travel
            } else {
                start
            }
        };
        let thumb = Rect {
            y: thumb_y(state.scroll),
            height: thumb_size,
            ..rect
        };
        let up = Rect {
            height: end,
            ..rect
        };
        let down = Rect {
            y: rect.y + rect.height - end,
            ..up
        };
        let enabled = max > 0.0 && travel > 0.0;
        let repeat_delta = (self.game == GameType::PAL5Q).then(|| self.ui.ui().io().delta_time);
        let thumb_sound = if repeat_delta.is_some() { sound } else { 0 };
        let hovered = self.panel_button(pointer, thumb, Target::ScrollThumb, enabled, thumb_sound);
        if hovered && pointer.clicked {
            state.thumb_grab = pointer.y - thumb.y;
            state.thumb_start = (pointer.y, state.scroll);
        }
        if enabled && pointer.down && pointer.pressed == Some(Target::ScrollThumb) {
            state.scroll = if repeat_delta.is_some() {
                let (grab_y, first_row) = state.thumb_start;
                let rows = f64::from(pointer.y - grab_y) * f64::from(max) / f64::from(travel);
                (f64::from(first_row) + rows)
                    .ceil()
                    .clamp(0.0, f64::from(max)) as f32
            } else {
                ((pointer.y - start - state.thumb_grab) / travel).clamp(0.0, 1.0) * max
            };
        }
        for (direction, rect, pictures) in [(-1, up, bar.up), (1, down, bar.down)] {
            let target = Target::ScrollBy(direction);
            let (hovered, moved) =
                state.scroll_control(pointer, rect, target, enabled, sound, repeat_delta);
            if moved {
                state.scroll = (state.scroll + direction as f32 * step).clamp(0.0, max);
            }
            self.draw_sprite_id(
                ui,
                pointer.scrollbar_picture(
                    pictures,
                    enabled,
                    hovered,
                    target,
                    repeat_delta.is_some(),
                ),
                rect,
            );
        }
        for (direction, top, bottom) in [(-1, start, thumb.y), (1, thumb.y + thumb.height, down.y)]
        {
            let target = Target::ScrollPage(direction);
            let (_, moved) = state.scroll_control(
                pointer,
                Rect {
                    y: top,
                    height: bottom - top,
                    ..rect
                },
                target,
                enabled,
                sound,
                repeat_delta,
            );
            if moved {
                state.scroll = (state.scroll + direction as f32 * page).clamp(0.0, max);
            }
        }
        self.draw_sprite_id(
            ui,
            pointer.scrollbar_picture(
                bar.thumb,
                enabled,
                hovered,
                Target::ScrollThumb,
                repeat_delta.is_some(),
            ),
            if repeat_delta.is_some() {
                Rect {
                    y: thumb_y(state.scroll),
                    ..thumb
                }
            } else {
                thumb
            },
        );
    }

    fn panel_text_height(&self, lines: &[&str], width: f32, size: f32) -> f32 {
        let raw = self.ui.ui();
        let _font = radiance::imgui::native_game_font().map(|(id, _)| raw.push_font(id));
        lines
            .iter()
            .map(|line| text_bounds(line, size, width).y.max(size))
            .sum()
    }

    fn prequel_caption_lines<'a>(
        &self,
        text: &'a str,
        width: f32,
        size: f32,
        kind: PanelKind,
    ) -> Vec<&'a str> {
        let raw = self.ui.ui();
        let _font = radiance::imgui::native_game_font().map(|(id, _)| raw.push_font(id));
        let font = unsafe { imgui::sys::igGetFont() };
        let dpi = self.ui.dpi_scale();
        let size = size * dpi;
        let advance = caption_advances(font, size, kind);
        wrap_caption(text, caption_wrap_width(width * dpi, size, kind), advance)
    }

    fn draw_prequel_caption<'a>(
        &self,
        rect: Rect,
        lines: impl Iterator<Item = &'a str>,
        size: f32,
        kind: PanelKind,
        centered: bool,
        color: Option<[f32; 4]>,
    ) {
        let raw = self.ui.ui();
        let _font = radiance::imgui::native_game_font().map(|(id, _)| raw.push_font(id));
        let font = unsafe { imgui::sys::igGetFont() };
        let dpi = self.ui.dpi_scale();
        let size = size * dpi;
        let advance = caption_advances(font, size, kind);
        let x = rect.x * dpi;
        let clip = imgui::sys::ImVec4 {
            x,
            y: rect.y * dpi,
            z: x + caption_wrap_width(rect.width * dpi, size, kind),
            w: (rect.y + rect.height) * dpi,
        };
        let [r, g, b, a] = color.unwrap_or([0.03, 0.03, 0.03, 1.0]);
        let color = imgui::ImColor32::from_rgba_f32s(r, g, b, a).to_bits();
        let draw = unsafe { imgui::sys::igGetBackgroundDrawList_Nil() };
        for (row, line) in lines.enumerate() {
            let y = clip.y + row as f32 * size;
            let mut x = clip.x;
            if centered {
                let width: f32 = line.chars().map(&advance).sum();
                x += ((clip.z - clip.x - width) * 0.5).max(0.0);
            }
            for (start, ch) in line.char_indices() {
                if !ch.is_whitespace() {
                    unsafe {
                        imgui::sys::ImDrawList_AddText_FontPtr(
                            draw,
                            font,
                            size,
                            imgui::sys::ImVec2 { x, y },
                            color,
                            line.as_ptr().add(start).cast(),
                            line.as_ptr().add(start + ch.len_utf8()).cast(),
                            0.0,
                            &clip,
                        );
                    }
                }
                x += advance(ch);
            }
        }
    }

    fn draw_panel_text(
        &self,
        rect: Rect,
        text: &str,
        size: f32,
        centered: bool,
        scroll: f32,
        color: Option<[f32; 4]>,
    ) {
        self.draw_panel_text_lines(
            rect,
            text.split('\n'),
            size,
            centered,
            scroll,
            color,
            rect.width,
        );
    }

    fn draw_panel_text_lines<'a>(
        &self,
        rect: Rect,
        lines: impl IntoIterator<Item = &'a str>,
        size: f32,
        centered: bool,
        scroll: f32,
        color: Option<[f32; 4]>,
        wrap_width: f32,
    ) {
        let raw = self.ui.ui();
        let _font = radiance::imgui::native_game_font().map(|(id, _)| raw.push_font(id));
        let dpi = self.ui.dpi_scale();
        let clip = imgui::sys::ImVec4 {
            x: rect.x * dpi,
            y: rect.y * dpi,
            z: (rect.x + rect.width) * dpi,
            w: (rect.y + rect.height) * dpi,
        };
        let [r, g, b, a] = color.unwrap_or([0.03, 0.03, 0.03, 1.0]);
        let color = imgui::ImColor32::from_rgba_f32s(r, g, b, a).to_bits();
        let mut y = rect.y - scroll;
        for line in lines {
            if y >= rect.y + rect.height {
                break;
            }
            let bounds = text_bounds(line, size, wrap_width);
            let height = bounds.y.max(size);
            if !line.is_empty() && y + height > rect.y {
                let x = if centered {
                    rect.x + ((rect.width - bounds.x) * 0.5).max(0.0)
                } else {
                    rect.x
                };
                unsafe {
                    imgui::sys::ImDrawList_AddText_FontPtr(
                        imgui::sys::igGetBackgroundDrawList_Nil(),
                        imgui::sys::igGetFont(),
                        size * dpi,
                        imgui::sys::ImVec2 {
                            x: x * dpi,
                            y: y * dpi,
                        },
                        color,
                        line.as_ptr().cast(),
                        line.as_ptr().add(line.len()).cast(),
                        wrap_width * dpi,
                        &clip,
                    );
                }
            }
            y += height;
        }
    }
}

fn caption_pixel_size(size: f32, dpi: f32) -> f32 {
    // cEdit uses an integer raster size for both glyphs and row placement.
    (size * dpi).floor().max(1.0) / dpi
}

fn uses_measured_history_metrics(size: f32, kind: PanelKind) -> bool {
    kind == PanelKind::History
        && size.round() == 17.0
        && radiance::imgui::native_game_font().is_some()
}

fn caption_wrap_width(width: f32, size: f32, kind: PanelKind) -> f32 {
    if uses_measured_history_metrics(size, kind) {
        // The 720p retail control wraps at 532 px instead of the scaled 531.2 px.
        width.ceil()
    } else {
        width
    }
}

fn caption_advances(
    font: *mut imgui::sys::ImFont,
    size: f32,
    kind: PanelKind,
) -> impl Fn(char) -> f32 {
    let scale = size / unsafe { (*font).FontSize };
    let hinted_info = kind == PanelKind::Info
        && size.round() == 19.0
        && radiance::imgui::native_game_font().is_some();
    let hinted_history = uses_measured_history_metrics(size, kind);
    move |ch| {
        if hinted_history {
            match ch {
                ' ' => return 7.0,
                '1' | '7' => return 9.0,
                _ => {}
            }
        }
        if hinted_info {
            // Retail Info's 19 px advances, including tracking, at the differing breaks.
            match ch {
                'i' => return 7.0,
                'o' => return 11.0,
                _ => {}
            }
        }
        let atlas_advance = unsafe { imgui::sys::ImFont_GetCharAdvance(font, ch.into()) };
        // Approximate the original hinted advance, then apply its one-pixel tracking.
        (atlas_advance * scale).round() + 1.0
    }
}

fn caption_scroll_range(row_count: usize, height: f32, row_step: f32) -> (usize, usize) {
    let page = (height / row_step) as usize;
    (page, row_count.saturating_sub(page))
}

fn wrap_caption(text: &str, width: f32, advance: impl Fn(char) -> f32) -> Vec<&str> {
    let mut rows = Vec::new();
    for paragraph in text.split('\n') {
        let mut start = 0;
        let mut used = 0.0;
        for (index, ch) in paragraph.char_indices() {
            let step = advance(ch);
            if index != start && used + step > width {
                rows.push(&paragraph[start..index]);
                start = index;
                used = 0.0;
            }
            used += step;
        }
        rows.push(&paragraph[start..]);
    }
    rows
}

fn text_bounds(text: &str, size: f32, wrap: f32) -> imgui::sys::ImVec2 {
    let mut bounds = imgui::sys::ImVec2::default();
    unsafe {
        imgui::sys::ImFont_CalcTextSizeA(
            &mut bounds,
            imgui::sys::igGetFont(),
            size,
            f32::MAX,
            wrap,
            text.as_ptr().cast(),
            text.as_ptr().add(text.len()).cast(),
            std::ptr::null_mut(),
        );
    }
    bounds
}

fn dlc_page(page: usize, step: i32, count: usize) -> Option<usize> {
    page.checked_add_signed(step as isize)
        .filter(|&next| next < count.div_ceil(DLC_PAGE_SIZE))
}

fn next_movie(available: &[bool; 10], focus: Option<i32>, step: i32) -> Option<i32> {
    let count = available.len() as i32;
    if let Some(focus) = focus {
        let candidate = (focus + step).rem_euclid(count);
        if available[candidate as usize] {
            return Some(candidate);
        }
        for distance in 1..count {
            let candidate = (candidate + distance * step.signum()).rem_euclid(count);
            if available[candidate as usize] {
                return Some(candidate);
            }
        }
    }
    available
        .iter()
        .position(|&enabled| enabled)
        .map(|id| id as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prequel_scrollbar_keeps_pressed_art_until_capture_is_released() {
        let art = PictureStates {
            normal: 1,
            hover: 2,
            down: 3,
            disabled: 4,
        };
        let arrow = Target::ScrollBy(1);
        let thumb = Target::ScrollThumb;
        let mut pointer = Pointer {
            x: 0.0,
            y: 0.0,
            clicked: false,
            down: true,
            pressed: Some(thumb),
            activated: None,
        };
        assert_eq!(
            pointer.scrollbar_picture(art, true, false, thumb, true),
            art.down
        );
        assert_eq!(
            pointer.scrollbar_picture(art, true, true, arrow, true),
            art.normal
        );
        assert_eq!(
            pointer.scrollbar_picture(art, true, true, arrow, false),
            art.hover
        );
        pointer.pressed = Some(arrow);
        assert_eq!(
            pointer.scrollbar_picture(art, true, false, arrow, true),
            art.down
        );
        pointer.down = false;
        assert_eq!(
            pointer.scrollbar_picture(art, true, true, thumb, true),
            art.hover
        );
    }

    #[test]
    fn prequel_scroll_arrow_steps_on_press_and_repeats_until_release() {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 20.0,
            height: 20.0,
        };
        let target = Target::ScrollBy(1);
        let mut state = PanelState::default();
        let mut pointer = Pointer {
            x: 10.0,
            y: 10.0,
            clicked: true,
            down: true,
            pressed: None,
            activated: None,
        };
        let mut update = |pointer: &mut Pointer, delta| {
            state.scroll_control(pointer, rect, target, true, 1210, Some(delta))
        };
        assert_eq!(update(&mut pointer, 0.016), (true, true));
        assert!(matches!(
            pointer.activated.take(),
            Some((Target::ScrollBy(1), 1210))
        ));
        pointer.clicked = false;
        pointer.x = 40.0;
        assert_eq!(update(&mut pointer, 0.29), (false, false));
        assert_eq!(update(&mut pointer, 0.02), (false, true));
        assert_eq!(update(&mut pointer, 0.08), (false, false));
        assert_eq!(update(&mut pointer, 0.02), (false, true));
        assert!(pointer.activated.is_none());
        pointer.down = false;
        pointer.x = 10.0;
        assert_eq!(update(&mut pointer, 0.2), (true, false));
        assert!(pointer.activated.is_none());
    }

    #[test]
    fn prequel_track_stops_paging_when_the_thumb_reaches_the_pointer() {
        let mut track_below_thumb = Rect {
            x: 0.0,
            y: 30.0,
            width: 20.0,
            height: 100.0,
        };
        let target = Target::ScrollPage(1);
        let mut state = PanelState::default();
        let mut pointer = Pointer {
            x: 10.0,
            y: 45.0,
            clicked: true,
            down: true,
            pressed: None,
            activated: None,
        };
        assert_eq!(
            state.scroll_control(
                &mut pointer,
                track_below_thumb,
                target,
                true,
                1210,
                Some(0.016)
            ),
            (true, true)
        );
        assert!(pointer.activated.is_none(), "bare track presses are silent");
        pointer.clicked = false;
        assert_eq!(
            state.scroll_control(&mut pointer, track_below_thumb, target, true, 0, Some(0.32)),
            (true, true)
        );
        track_below_thumb.y = 50.0;
        assert_eq!(
            state.scroll_control(&mut pointer, track_below_thumb, target, true, 0, Some(0.5)),
            (false, false)
        );
        assert!(pointer.activated.is_none());
    }

    #[test]
    fn prequel_caption_scroll_ends_at_the_start_of_the_last_page() {
        let history = caption_pixel_size(22.0 * 720.0 / 900.0, 1.0);
        let info = caption_pixel_size(24.0 * 720.0 / 900.0, 1.0);
        assert_eq!((history, info), (17.0, 19.0));
        assert_eq!(caption_scroll_range(35, 230.0, history), (13, 22));
        assert_eq!(caption_scroll_range(369, 230.0, info), (12, 357));
        assert_eq!(caption_scroll_range(2, 230.0, info), (12, 0));
        assert_eq!(caption_scroll_range(35, 221.0, history), (13, 22));
        assert_eq!(caption_scroll_range(35, 220.0, history), (12, 23));
        assert_eq!(caption_scroll_range(35, 16.0, history), (0, 35));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH and Vulkan; opens an owned window"]
    fn installed_prequel_caption_layout_metrics() {
        use radiance::application::Application;

        let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
        let vfs = create_menu_vfs(&root, GameType::PAL5Q);
        let hook = std::panic::take_hook();
        let app = ComRc::<IApplication>::from_object(Application::with_options(Default::default()));
        std::panic::set_hook(hook);
        let callback_app = app.clone();
        app.add_engine_ready_callback(Box::new(move || {
            let engine = callback_app.engine();
            let ui = engine.borrow().ui_manager();
            super::super::super::register_ui_font(&ui, &vfs, GameType::PAL5Q);
            ui.imgui_context().apply_pending_game_font();
            ui.imgui_context()
                .context_mut()
                .fonts()
                .build_rgba32_texture();
            ui.update(0.0, |raw| {
                let _font = raw.push_font(radiance::imgui::native_game_font().unwrap().0);
                let font = unsafe { imgui::sys::igGetFont() };
                for (file, scale) in [("1440", 0.8), ("1280", 1.0)] {
                    let bytes = vfs
                        .read_to_end(&format!("/UI/StartMenuDlg{file}.xml"))
                        .unwrap();
                    let layout = layout::parse_layout(&bytes).unwrap();
                    for kind in [PanelKind::History, PanelKind::Info] {
                        let control = layout
                            .panels
                            .iter()
                            .find(|panel| panel.kind == kind)
                            .unwrap()
                            .controls
                            .iter()
                            .find(|control| control.text.is_some())
                            .unwrap();
                        let text = control.text.as_deref().unwrap();
                        let size = caption_pixel_size(control.text_size * scale, 1.0);
                        let advance = caption_advances(font, size, kind);
                        let width = caption_wrap_width(control.rect.width * scale, size, kind);
                        let rows = wrap_caption(text, width, &advance);
                        let (start, expected, signature): (usize, &[usize], u64) =
                            match (file, kind) {
                                ("1440", PanelKind::Info) => {
                                    assert_eq!((advance('i'), advance('o')), (7.0, 11.0));
                                    (357, &[0, 57, 60, 56, 17, 0], 0x8ea5_fbf2_4ea6_6716)
                                }
                                ("1440", PanelKind::History) => {
                                    assert_eq!(width, 532.0);
                                    (23, &[0, 35, 20, 0, 36, 26], 0xb601_b253_e8b4_f7d3)
                                }
                                (_, PanelKind::Info) => {
                                    (357, &[0, 57, 61, 57, 15, 0], 0xb908_8870_94bc_6a16)
                                }
                                _ => (5, &[40, 32, 2], 0x45b6_1608_11ce_ecd3),
                            };
                        let row_lengths: Vec<_> =
                            rows.iter().map(|row| row.encode_utf16().count()).collect();
                        assert_eq!(&row_lengths[start..start + expected.len()], expected);
                        // Fingerprint every break without embedding the shipped caption text.
                        assert_eq!(
                            row_lengths.iter().fold(0u64, |sum, &len| {
                                sum.wrapping_mul(257).wrapping_add(len as u64 + 1)
                            }),
                            signature,
                            "{file} {kind:?} caption breaks"
                        );
                        let (page, bottom) =
                            caption_scroll_range(rows.len(), control.rect.height * scale, size);
                        assert_eq!(
                            (rows.len(), page, bottom),
                            match (file, kind) {
                                (_, PanelKind::History) => (35, 13, 22),
                                ("1440", PanelKind::Info) => (369, 12, 357),
                                _ => (369, 11, 358),
                            }
                        );
                        assert_eq!(
                            rows.iter().filter(|row| row.is_empty()).count(),
                            text.split('\n').filter(|line| line.is_empty()).count()
                        );
                        if kind == PanelKind::Info {
                            let bopomofo = '\u{3126}';
                            assert!(rows.iter().any(|row| row.contains(bopomofo)));
                            let glyph = unsafe {
                                imgui::sys::ImFont_FindGlyphNoFallback(font, bopomofo.into())
                                    .as_ref()
                                    .expect("the credits must not draw a replacement glyph")
                            };
                            assert!(glyph.X1 > glyph.X0 && glyph.Y1 > glyph.Y0);
                            assert_eq!(advance(bopomofo), size + 1.0);
                        }
                    }
                }
            });
            callback_app.request_exit();
        }));
        app.initialize();
        app.run();
    }

    #[test]
    fn prequel_caption_wrap_preserves_paragraph_indent_and_blank_lines() {
        assert_eq!(
            wrap_caption("  仙剑传奇\n\n  仙剑", 5.0, |ch| if ch == ' ' {
                1.0
            } else {
                2.0
            }),
            ["  仙", "剑传", "奇", "", "  仙", "剑"]
        );
    }

    #[test]
    fn cg_release_survives_other_controls_but_does_not_activate_them() {
        let first = Rect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        };
        let second = Rect { x: 20.0, ..first };
        let mut pointer = Pointer {
            x: 25.0,
            y: 5.0,
            clicked: true,
            down: true,
            pressed: None,
            activated: None,
        };
        pointer.button(second, Target::Movie(6), true, 1001);
        pointer.clicked = false;
        pointer.down = false;
        pointer.button(first, Target::Movie(0), true, 1001);
        assert!(pointer.activated.is_none());
        pointer.button(second, Target::Movie(6), true, 1001);
        assert!(matches!(pointer.activated, Some((Target::Movie(6), 1001))));

        pointer.activated = None;
        pointer.x = 5.0;
        pointer.button(first, Target::Movie(0), true, 1001);
        pointer.button(second, Target::Movie(6), true, 1001);
        assert!(pointer.activated.is_none());
    }

    #[test]
    fn dlc_pages_are_bounded_by_available_cards() {
        assert_eq!(dlc_page(0, -1, 4), None);
        assert_eq!(dlc_page(0, 1, 4), Some(1));
        assert_eq!(dlc_page(1, 1, 4), None);
        assert_eq!(dlc_page(0, 1, 0), None);
    }

    #[test]
    #[ignore = "requires PAL5_ASSET_PATH with the Steam PAL5 DLC and movies"]
    fn installed_chapters_and_movies_resolve_to_their_original_entries() {
        let root = std::env::var("PAL5_ASSET_PATH").unwrap();
        let vfs = create_menu_vfs(&root, GameType::PAL5);
        let chapters = load_dlc(&vfs);
        assert_eq!(
            chapters
                .iter()
                .map(|chapter| chapter.script)
                .collect::<Vec<_>>(),
            [24803, 41102, 46009, 46010, 46011, 46012].map(Some),
        );
        let index = ScriptIndex::load(&vfs).unwrap();
        for id in chapters.iter().filter_map(|chapter| chapter.script) {
            let (name, source) = index.load_source(&vfs, id).unwrap();
            let vm = crate::openpal5::lua51::Lua51Vm::create(Rc::new(RefCell::new(()))).unwrap();
            crate::openpal5::director::load_story_entry(&vm, &name, &source).unwrap();
            assert!(vm.has_function("NewGame"));
        }
        let layout = load_layout(&vfs, layout::LayoutVariant::Standard.path()).unwrap();
        let mut movies: Vec<_> = layout
            .panels
            .iter()
            .flat_map(|panel| &panel.controls)
            .filter_map(|control| control.cg_movie)
            .collect();
        movies.sort_unstable();
        assert_eq!(movies, (0..10).collect::<Vec<_>>());
        for movie in movies {
            assert!(vfs.open(&format!("/Movie/{movie}.bik")).is_ok());
        }
    }
}
