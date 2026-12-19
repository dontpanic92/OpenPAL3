use super::*;
use encoding::{DecoderTrap, Encoding};
use layout::{MenuPanel, PictureStates, Scrollbar};
use shared::openpal5::script::ScriptIndex;

pub(super) mod music;

const DLC_PAGE_SIZE: usize = 3;
const SAVE_ROWS: usize = 10;
const LOCKED_CG_PICTURE: u32 = 2822;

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

pub(super) fn picture_ids(panel: &MenuPanel, chapters: &[DlcChapter]) -> impl Iterator<Item = u32> {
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
            control.pictures.into_iter().flat_map(states).chain(
                control.scrollbar.into_iter().flat_map(move |bar| {
                    [bar.up, bar.thumb, bar.down].into_iter().flat_map(states)
                }),
            )
        })
        .chain(
            (panel.kind == PanelKind::Dlc)
                .then_some(chapters)
                .into_iter()
                .flatten()
                .flat_map(move |chapter| states(chapter.pictures)),
        )
        .chain((panel.kind == PanelKind::CgReplay).then_some(LOCKED_CG_PICTURE))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Close,
    Movie(i32),
    Load(i32),
    Dlc(u32),
    DlcPage(i32),
    ScrollBy(i32),
    ScrollPage(i32),
    ScrollThumb,
    MusicPage(usize),
    MusicTrack(u32),
    MusicPlay,
}

#[derive(Default)]
pub(super) struct PanelState {
    pressed: Option<Target>,
    scroll: f32,
    thumb_grab: f32,
    cg_focus: Option<i32>,
    dlc_page: usize,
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

    fn button(&mut self, rect: Rect, target: Target, enabled: bool, sound: u32) -> bool {
        let hovered = enabled && self.over(rect);
        if hovered && self.clicked {
            self.pressed = Some(target);
        }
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
}

impl Pal5StartMenuDirector {
    pub(super) fn render_panel(
        &self,
        ui: &ComRc<IUiHost>,
        panel: &MenuPanel,
        scale: f32,
        offset_x: f32,
        offset_y: f32,
    ) {
        let fit = |rect: Rect| rect.scaled(scale, offset_x, offset_y);
        let mut state = self.panel_state.borrow_mut();
        let mut pointer = Pointer::new(ui, state.pressed);
        let input = self.input.borrow();
        let key = |k| input.get_key_state(k).pressed();
        if key(Key::Escape) || key(Key::GamePadEast) {
            self.screen.set(MenuScreen::Root);
            self.audio.play_sound(1205);
            return;
        }
        let up = key(Key::Up) || key(Key::GamePadDPadUp);
        let down = key(Key::Down) || key(Key::GamePadDPadDown);
        let left = key(Key::Left) || key(Key::GamePadDPadLeft);
        let right = key(Key::Right) || key(Key::GamePadDPadRight);
        let confirm = key(Key::Enter) || key(Key::Space) || key(Key::GamePadSouth);
        drop(input);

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
            if let Some(step) = up
                .then_some(-5)
                .or(down.then_some(5))
                .or(left.then_some(-1))
                .or(right.then_some(1))
            {
                state.cg_focus = next_movie(&self.cg_available, state.cg_focus, step);
            }
            if pointer.clicked {
                state.cg_focus = None;
            }
            if confirm && let Some(movie) = state.cg_focus {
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
                let hovered = pointer.button(rect, Target::Close, enabled, control.down_sound);
                if let Some(pictures) = control.pictures {
                    self.draw_sprite_id(
                        ui,
                        pointer.picture(pictures, enabled, hovered, Target::Close),
                        rect,
                    );
                }
            } else if let Some(movie) = control.cg_movie {
                let enabled = control.enabled && self.cg_available[movie as usize];
                let target = Target::Movie(movie);
                let hovered = pointer.button(rect, target, enabled, control.down_sound);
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
                }
            } else if panel.kind == PanelKind::CgReplay
                && (name.starts_with("ButtonCg") || name == "Button")
            {
                // The native dialog only instantiates ten gallery buttons.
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
                self.render_load_slots(ui, rect, scale, &mut pointer, &mut state, up, down);
            } else if let Some(text) = &control.text {
                let bar = panel.controls.iter().find_map(|control| {
                    control
                        .scrollbar
                        .map(|bar| (fit(control.rect), bar, control.down_sound))
                });
                let size = control.text_size * scale;
                let max = (self.panel_text_height(text, rect.width, size) - rect.height).max(0.0);
                let wheel = if pointer.over(fit(panel.rect)) {
                    ui.mouse_wheel()
                } else {
                    0.0
                };
                state.scroll = (state.scroll
                    + (i32::from(down) as f32 - i32::from(up) as f32 - 3.0 * wheel) * size)
                    .clamp(0.0, max);
                if let Some((bar_rect, bar, sound)) = bar {
                    self.panel_scrollbar(
                        ui,
                        bar_rect,
                        bar,
                        scale,
                        &mut state,
                        &mut pointer,
                        max,
                        [size, rect.height],
                        sound,
                    );
                }
                self.draw_panel_text(rect, text, size, control.text_centered, state.scroll, None);
            } else if let Some(pictures) = control.pictures {
                self.draw_sprite_id(ui, pictures.normal, rect);
            }
        }
        state.pressed = if pointer.down { pointer.pressed } else { None };
        if let Some((target, sound)) = pointer.activated {
            if sound != 0 {
                self.audio.play_sound(sound);
            }
            match target {
                Target::Close => self.screen.set(MenuScreen::Root),
                Target::Movie(movie) => self.play_cg(movie),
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
                | Target::MusicTrack(_)
                | Target::MusicPlay => {}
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
        let y = if max > 0.0 {
            start + state.scroll / max * travel
        } else {
            start
        };
        let thumb = Rect {
            y,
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
        let hovered = pointer.button(thumb, Target::ScrollThumb, enabled, 0);
        if hovered && pointer.clicked {
            state.thumb_grab = pointer.y - thumb.y;
        }
        if enabled && pointer.down && pointer.pressed == Some(Target::ScrollThumb) {
            state.scroll = ((pointer.y - start - state.thumb_grab) / travel).clamp(0.0, 1.0) * max;
        }
        for (direction, rect, pictures) in [(-1, up, bar.up), (1, down, bar.down)] {
            let target = Target::ScrollBy(direction);
            let hovered = pointer.button(rect, target, enabled, sound);
            if pointer
                .activated
                .is_some_and(|(active, _)| active == target)
            {
                state.scroll = (state.scroll + direction as f32 * step).clamp(0.0, max);
            }
            self.draw_sprite_id(
                ui,
                pointer.picture(pictures, enabled, hovered, target),
                rect,
            );
        }
        for (direction, top, bottom) in [(-1, start, thumb.y), (1, thumb.y + thumb.height, down.y)]
        {
            let target = Target::ScrollPage(direction);
            pointer.button(
                Rect {
                    y: top,
                    height: bottom - top,
                    ..rect
                },
                target,
                enabled,
                sound,
            );
            if pointer
                .activated
                .is_some_and(|(active, _)| active == target)
            {
                state.scroll = (state.scroll + direction as f32 * page).clamp(0.0, max);
            }
        }
        self.draw_sprite_id(
            ui,
            pointer.picture(bar.thumb, enabled, hovered, Target::ScrollThumb),
            thumb,
        );
    }

    fn panel_text_height(&self, text: &str, width: f32, size: f32) -> f32 {
        let raw = self.ui.ui();
        let _font = radiance::imgui::native_game_font().map(|(id, _)| raw.push_font(id));
        text.split('\n')
            .map(|line| text_bounds(line, size, width).y.max(size))
            .sum()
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
        for line in text.split('\n') {
            let bounds = text_bounds(line, size, rect.width);
            let height = bounds.y.max(size);
            if !line.is_empty() && y + height > rect.y && y < rect.y + rect.height {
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
                        rect.width * dpi,
                        &clip,
                    );
                }
            }
            y += height;
        }
    }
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
            let vm = shared::scripting::lua50_32::Lua5032Vm::create(Rc::new(RefCell::new(())));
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
