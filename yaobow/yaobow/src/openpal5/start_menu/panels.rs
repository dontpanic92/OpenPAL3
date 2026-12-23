use super::*;
use crate::openpal5::dialogs::ask_box::{AskBoxDialog, AskBoxResult};
use crate::openpal5::dialogs::save_load::{SaveCardEntry, SaveLoadDialog};
use crate::openpal5::ui::UiCanvas;
use crate::openpal5::ui::tree::{ControlKind, UiEvent, UiNode, UiNodeId, UiTarget, UiTree};
use crate::openpal5::ui::widgets::{
    Pointer as GenericPointer, ScrollState, ScrollTarget, caption_pixel_size, caption_scroll_range,
    draw_panel_text, draw_panel_text_lines, panel_text_height, render_scrollbar, wrap_caption,
};
use encoding::{DecoderTrap, Encoding};
use layout::{MenuPanel, PictureStates, Scrollbar};
use shared::openpal5::script::ScriptIndex;

pub(super) mod music;

const DEFAULT_DLC_PAGE_SIZE: usize = 3;
const SAVE_ROWS: usize = 10;
const LOCKED_CG_PICTURE: u32 = 2822;
pub(super) const PREQUEL_CG_FRAME: u32 = 2654;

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
    save_load: Option<&SaveLoadDialog>,
    game: GameType,
) -> impl Iterator<Item = u32> {
    let states = |pictures: PictureStates| pictures.all();
    panel
        .tree
        .picture_ids()
        .into_iter()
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
            (panel.kind == PanelKind::Load)
                .then_some(save_load)
                .flatten()
                .map(SaveLoadDialog::picture_ids)
                .into_iter()
                .flatten(),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Load(i32),
    ScrollBy(i32),
    ScrollPage(i32),
    ScrollThumb,
    Ui(UiTarget),
}

#[derive(Default)]
pub(super) struct PanelState {
    pressed: Option<Target>,
    scroll: ScrollState,
    panel_tree: Option<(usize, UiTree)>,
    save_load: Option<(usize, SaveLoadDialog)>,
    ask_box: Option<(usize, AskBoxDialog)>,
    cg_focus: Option<i32>,
    dlc_page: usize,
    confirming_slot: Option<i32>,
}

type Pointer = GenericPointer<Target>;

fn map_scroll_target(target: ScrollTarget) -> Target {
    match target {
        ScrollTarget::Thumb => Target::ScrollThumb,
        ScrollTarget::Step(direction) => Target::ScrollBy(direction),
        ScrollTarget::Page(direction) => Target::ScrollPage(direction),
    }
}

fn is_scrollbar_target(target: Target) -> bool {
    matches!(
        target,
        Target::ScrollThumb
            | Target::ScrollBy(_)
            | Target::ScrollPage(_)
            | Target::Ui(UiTarget::Scroll(_, _))
    )
}

fn first_scrollbar(node: &UiNode) -> Option<(UiNodeId, Scrollbar, u32)> {
    if let ControlKind::ScrollBar { style, .. } = node.kind {
        return Some((node.id, style, node.down_sound));
    }
    node.children.iter().find_map(first_scrollbar)
}

fn first_caption_node(node: &UiNode) -> Option<UiNodeId> {
    if node.caption.is_some() {
        return Some(node.id);
    }
    node.children.iter().find_map(first_caption_node)
}

fn walk_nodes(node: &UiNode, visit: &mut impl FnMut(&UiNode)) {
    visit(node);
    for child in &node.children {
        walk_nodes(child, visit);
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
        ask_box_template: Option<&AskBoxDialog>,
        save_load_template: Option<&SaveLoadDialog>,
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

        let mut keyboard_movie = None;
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
                keyboard_movie = Some(movie);
            }
        }

        let panel_rect = fit(panel.tree.root().local_rect);
        let origin = [panel_rect.x, panel_rect.y];

        let tree_key = &panel.tree as *const UiTree as usize;
        if !matches!(state.panel_tree, Some((saved_key, _)) if saved_key == tree_key) {
            let mut tree = panel.tree.clone();
            if panel.kind == PanelKind::CgReplay {
                for child in &mut tree.root_mut().children {
                    if layout::cg_movie_for_control(&child.name).is_none()
                        && !layout::is_panel_close_control(&child.name)
                        && (child.name.starts_with("ButtonCg") || child.name == "Button")
                    {
                        // The Prequel's card frames are drawn as overlays on their movie buttons.
                        child.set_visible(false);
                    }
                }
            }
            if matches!(panel.kind, PanelKind::History | PanelKind::Info)
                && let Some(edit_id) = first_caption_node(tree.root())
                && let Some(edit) = tree.node_mut(edit_id)
            {
                edit.set_caption(None);
            }
            if panel.kind == PanelKind::Load
                && let Some(content) = tree.find_mut("ButtonLoadContent")
            {
                content.set_visible(false);
            }
            state.panel_tree = Some((tree_key, tree));
        }

        let dlc_page_size = dlc_page_size(panel);
        let dlc = self
            .dlc_chapters
            .chunks(dlc_page_size)
            .nth(state.dlc_page)
            .unwrap_or_default();
        let mut keyboard_dlc_step = None;

        // Prepare scrolled text layout for History / Info before rendering VScroll inside UiTree.
        let text_node_id = matches!(panel.kind, PanelKind::History | PanelKind::Info)
            .then(|| first_caption_node(panel.tree.root()))
            .flatten();
        let scroll_node_id = matches!(panel.kind, PanelKind::History | PanelKind::Info)
            .then(|| first_scrollbar(panel.tree.root()).map(|(id, _, _)| id))
            .flatten();
        let mut text_render = None;
        if let Some(edit_id) = text_node_id
            && let Some(template_edit) = panel.tree.node(edit_id)
            && let Some(text) = template_edit.caption.as_deref()
            && let Some(rect) = panel.tree.node_rect(edit_id, origin, scale)
        {
            let prequel_caption = self.game == GameType::PAL5Q
                && matches!(panel.kind, PanelKind::History | PanelKind::Info);
            let size = template_edit.caption_style.font_size * scale;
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
                let wheel = if pointer.over(panel_rect) {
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
            let scroll_value = (state.scroll.scroll + steps * step).clamp(0.0, max);
            state.scroll.scroll = scroll_value;
            if let Some(vscroll_id) = scroll_node_id
                && let Some((_, tree)) = state.panel_tree.as_mut()
                && let Some(vscroll) = tree.node_mut(vscroll_id)
            {
                vscroll.set_scroll(scroll_value, max, [step, page]);
            }
            let color = if self.game == GameType::PAL5Q {
                template_edit.caption_style.color
            } else {
                None
            };
            text_render = Some((
                rect,
                lines,
                size,
                page,
                prequel_caption,
                template_edit.caption_style.centered,
                color,
            ));
        }

        // Bind dynamic state onto the cached UiTree for this panel.
        let current_dlc_page = state.dlc_page;
        let cg_focus = state.cg_focus;
        if let Some((_, tree)) = state.panel_tree.as_mut() {
            match panel.kind {
                PanelKind::Dlc => {
                    for index in 0..dlc_page_size {
                        let chapter = dlc.get(index);
                        if let Some(label) = tree.find_mut(&format!("LabelINDLC{}", index + 1)) {
                            label.set_visible(chapter.is_some());
                            label.set_caption(chapter.map(|c| c.title.clone()));
                            label.caption_style.centered = true;
                        }
                        if let Some(button) = tree.find_mut(&format!("ButtonDLC{}", index + 1)) {
                            button.set_visible(chapter.is_some());
                            button.set_enabled(chapter.is_some_and(|c| c.script.is_some()));
                            button.set_pictures(chapter.map(|c| c.pictures));
                        }
                        if let Some(small) = tree.find_mut(&format!("Labelsmall{}", index + 1)) {
                            small.set_visible(index < dlc.len());
                        }
                    }
                    for (name, step, key_pressed) in
                        [("ButtonMinus", -1, left), ("ButtonPlus", 1, right)]
                    {
                        let template_enabled = panel
                            .tree
                            .find(name)
                            .is_some_and(|node| node.enabled);
                        let enabled = template_enabled
                            && dlc_page(
                                current_dlc_page,
                                step,
                                self.dlc_chapters.len(),
                                dlc_page_size,
                            )
                            .is_some();
                        if let Some(button) = tree.find_mut(name) {
                            button.set_enabled(enabled);
                            if enabled && key_pressed {
                                keyboard_dlc_step = Some((step, button.down_sound));
                            }
                        }
                    }
                    if let Some(count) = tree.find_mut("Labelcount") {
                        count.set_caption(Some((current_dlc_page + 1).to_string()));
                        count.caption_style.centered = true;
                    }
                }
                PanelKind::CgReplay => {
                    let is_prequel = self.game == GameType::PAL5Q;
                    for child in &mut tree.root_mut().children {
                        if let Some(movie) = layout::cg_movie_for_control(&child.name) {
                            let template_node = panel.tree.node(child.id);
                            let template_enabled =
                                template_node.is_some_and(|node| node.enabled);
                            let enabled = template_enabled && cg_available[movie as usize];
                            child.set_enabled(enabled);
                            child.set_focused(enabled && cg_focus == Some(movie));
                            if let Some(pictures) =
                                template_node.and_then(|node| node.pictures)
                            {
                                child.set_pictures(Some(PictureStates {
                                    disabled: LOCKED_CG_PICTURE,
                                    ..pictures
                                }));
                            }
                            child.set_overlay_picture(is_prequel.then_some(PREQUEL_CG_FRAME));
                        }
                    }
                }
                _ => {}
            }
        }

        let draw_sprite = |id: u32, rect: Rect| {
            self.draw_sprite_id(ui, id, rect);
        };
        let play_sound = |id: u32| self.audio.play_sound(id);
        let canvas = UiCanvas::new(
            ui,
            &self.ui,
            self.game == GameType::PAL5Q,
            &draw_sprite,
            &play_sound,
        );

        let events = if let Some((_, tree)) = state.panel_tree.as_mut() {
            tree.render_with_pointer(
                &canvas,
                origin,
                scale,
                &mut pointer,
                Target::Ui,
                is_scrollbar_target,
            )
        } else {
            Vec::new()
        };

        // Sync VScroll value back into PanelState and draw scrolled Edit0 caption.
        if let Some(vscroll_id) = scroll_node_id
            && let Some((_, tree)) = state.panel_tree.as_ref()
            && let Some(vscroll) = tree.node(vscroll_id)
            && let Some(value) = vscroll.scroll_value()
        {
            state.scroll.scroll = value;
        }
        if let Some((rect, lines, size, page, prequel_caption, centered, color)) = text_render {
            if prequel_caption {
                self.draw_prequel_caption(
                    rect,
                    lines
                        .into_iter()
                        .skip(state.scroll.scroll as usize)
                        .take(page as usize),
                    size,
                    panel.kind,
                    centered,
                    color,
                );
            } else {
                self.draw_panel_text_lines(
                    rect,
                    lines,
                    size,
                    centered,
                    state.scroll.scroll,
                    color,
                    rect.width,
                );
            }
        }

        // Render embedded save-slot list inside ButtonLoadContent.
        if panel.kind == PanelKind::Load
            && let Some(content) = panel.tree.find("ButtonLoadContent")
            && let Some(rect) = panel.tree.node_rect(content.id, origin, scale)
        {
            if let Some(template) = save_load_template {
                let slots = self.save_slots.borrow();
                let entries: Vec<SaveCardEntry<'_>> = slots
                    .iter()
                    .map(|entry| SaveCardEntry {
                        slot: entry.slot,
                        summary: &entry.summary,
                        play_time_seconds: entry.play_time_seconds,
                        portraits: entry.portraits,
                        thumbnail_com_id: entry.thumbnail.as_ref().map(|t| t.com_id()),
                    })
                    .collect();
                let key = template as *const SaveLoadDialog as usize;
                if !matches!(state.save_load, Some((saved_key, _)) if saved_key == key) {
                    state.save_load = Some((key, template.clone()));
                }
                if let Some((_, dialog)) = state.save_load.as_mut()
                    && let Some(slot) = dialog.render(
                        &canvas,
                        rect,
                        &entries,
                        scale,
                        &mut pointer,
                        i32::from(pad_down) - i32::from(pad_up),
                        Target::Ui,
                        is_scrollbar_target,
                    )
                {
                    pointer.activated = Some((Target::Load(slot), 0));
                }
            } else {
                self.render_load_slots(ui, rect, scale, &mut pointer, &mut state, up, down);
            }
        }

        if let Some(pointer) = confirmation_pointer.as_mut()
            && let Some(template) = ask_box_template
        {
            let prompt = self
                .music_gallery
                .as_ref()
                .and_then(|gallery| gallery.system_label(33))
                .unwrap_or("你确定要\\1\\2c35f3ff|读取\\1\\2cffffff|吗?");
            let key = template as *const AskBoxDialog as usize;
            if !matches!(state.ask_box, Some((saved_key, _)) if saved_key == key) {
                state.ask_box = Some((key, template.clone()));
            }
            let result = state.ask_box.as_mut().and_then(|(_, dialog)| {
                dialog.render(
                    &canvas,
                    prompt,
                    fit,
                    scale,
                    pointer,
                    Target::Ui,
                    is_scrollbar_target,
                )
            });
            if back || result == Some(AskBoxResult::Cancel) {
                state.confirming_slot = None;
                state.pressed = None;
            } else if accept || result == Some(AskBoxResult::Confirm) {
                self.pending_load_slot.set(state.confirming_slot.take());
                state.pressed = None;
            } else {
                state.pressed = if pointer.down { pointer.pressed } else { None };
            }
            return;
        }

        state.pressed = if pointer.down { pointer.pressed } else { None };

        if let Some(movie) = keyboard_movie {
            self.audio.play_sound(1001);
            self.play_cg(movie);
            return;
        }
        if let Some((step, sound)) = keyboard_dlc_step {
            if sound != 0 {
                self.audio.play_sound(sound);
            }
            if let Some(page) =
                dlc_page(state.dlc_page, step, self.dlc_chapters.len(), dlc_page_size)
            {
                state.dlc_page = page;
            }
        }

        if let Some((target, sound)) = pointer.activated {
            if sound != 0 {
                self.audio.play_sound(sound);
            }
            if let Target::Load(slot) = target {
                if self.game == GameType::PAL5Q {
                    if ask_box_template.is_some() {
                        state.confirming_slot = Some(slot);
                        self.audio.play_sound(1003);
                    }
                } else {
                    self.pending_load_slot.set(Some(slot));
                }
            }
        }

        for event in events {
            if let UiEvent::Clicked { name, .. } = event {
                if layout::is_panel_close_control(&name) {
                    self.screen.set(MenuScreen::Root);
                } else if let Some(movie) = layout::cg_movie_for_control(&name) {
                    self.play_cg(movie);
                } else if matches!(name.as_str(), "ButtonMinus" | "ButtonPlus") {
                    let step = if name == "ButtonMinus" { -1 } else { 1 };
                    if let Some(page) =
                        dlc_page(state.dlc_page, step, self.dlc_chapters.len(), dlc_page_size)
                    {
                        state.dlc_page = page;
                    }
                } else if let Some(index) = name
                    .strip_prefix("ButtonDLC")
                    .and_then(|s| s.parse::<usize>().ok())
                    .and_then(|n| n.checked_sub(1))
                    && let Some(script) = dlc.get(index).and_then(|chapter| chapter.script)
                {
                    self.pending_dlc.set(Some(script));
                }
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
        state.scroll.scroll =
            (state.scroll.scroll + i32::from(down) as f32 - i32::from(up) as f32 - 3.0 * wheel)
                .clamp(0.0, max);
        let bar_rect = Rect {
            x: rect.x + rect.width - 35.0 * scale,
            y: rect.y,
            width: 30.0 * scale,
            height: rect.height,
        };
        // The title Load backdrop includes a track; use the title's shared scroll buttons.
        if let Some((_, bar, sound)) = self
            .widescreen_layout
            .panels
            .iter()
            .find_map(|panel| first_scrollbar(panel.tree.root()))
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
        let first = state.scroll.scroll.round() as i32 + 1;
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
        steps: [f32; 2],
        sound: u32,
    ) {
        let draw_sprite = |id: u32, rect: Rect| {
            self.draw_sprite_id(ui, id, rect);
        };
        let play_sound = |id: u32| self.audio.play_sound(id);
        let canvas = UiCanvas::new(
            ui,
            &self.ui,
            self.game == GameType::PAL5Q,
            &draw_sprite,
            &play_sound,
        );
        render_scrollbar(
            &canvas,
            rect,
            bar,
            scale,
            &mut state.scroll,
            pointer,
            max,
            steps,
            sound,
            map_scroll_target,
            is_scrollbar_target,
        );
    }

    fn panel_text_height(&self, lines: &[&str], width: f32, size: f32) -> f32 {
        panel_text_height(&self.ui, lines, width, size)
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
        draw_panel_text(&self.ui, rect, text, size, centered, scroll, color);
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
        draw_panel_text_lines(
            &self.ui, rect, lines, size, centered, scroll, color, wrap_width,
        );
    }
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

fn dlc_page_size(panel: &MenuPanel) -> usize {
    let mut count = 0;
    walk_nodes(panel.tree.root(), &mut |node| {
        if node
            .name
            .strip_prefix("ButtonDLC")
            .is_some_and(|suffix| suffix.parse::<usize>().is_ok())
        {
            count += 1;
        }
    });
    if count > 0 {
        count
    } else {
        DEFAULT_DLC_PAGE_SIZE
    }
}

fn dlc_page(page: usize, step: i32, count: usize, page_size: usize) -> Option<usize> {
    page.checked_add_signed(step as isize)
        .filter(|&next| next < count.div_ceil(page_size.max(1)))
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
    use crate::openpal5::ui::widgets::scrollbar_picture;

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
            scrollbar_picture(&pointer, art, true, false, thumb, true, true),
            art.down
        );
        assert_eq!(
            scrollbar_picture(&pointer, art, true, true, arrow, true, true),
            art.normal
        );
        assert_eq!(
            scrollbar_picture(&pointer, art, true, true, arrow, true, false),
            art.hover
        );
        pointer.pressed = Some(arrow);
        assert_eq!(
            scrollbar_picture(&pointer, art, true, false, arrow, true, true),
            art.down
        );
        pointer.down = false;
        assert_eq!(
            scrollbar_picture(&pointer, art, true, true, thumb, true, true),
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
        let mut state = ScrollState::default();
        let mut pointer = Pointer {
            x: 10.0,
            y: 10.0,
            clicked: true,
            down: true,
            pressed: None,
            activated: None,
        };
        let mut update = |pointer: &mut Pointer, delta| {
            state.scroll_control(pointer, rect, target, true, false, true, 1210, Some(delta))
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
        let mut state = ScrollState::default();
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
                false,
                true,
                true,
                1210,
                Some(0.016)
            ),
            (true, true)
        );
        assert!(pointer.activated.is_none(), "bare track presses are silent");
        pointer.clicked = false;
        assert_eq!(
            state.scroll_control(
                &mut pointer,
                track_below_thumb,
                target,
                false,
                true,
                true,
                0,
                Some(0.32)
            ),
            (true, true)
        );
        track_below_thumb.y = 50.0;
        assert_eq!(
            state.scroll_control(
                &mut pointer,
                track_below_thumb,
                target,
                false,
                true,
                true,
                0,
                Some(0.5)
            ),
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
        let target0 = Target::Ui(UiTarget::Node(UiNodeId(0)));
        let target6 = Target::Ui(UiTarget::Node(UiNodeId(6)));
        pointer.button(second, target6, true, 1001);
        pointer.clicked = false;
        pointer.down = false;
        pointer.button(first, target0, true, 1001);
        assert!(pointer.activated.is_none());
        pointer.button(second, target6, true, 1001);
        assert!(matches!(pointer.activated, Some((t, 1001)) if t == target6));

        pointer.activated = None;
        pointer.x = 5.0;
        pointer.button(first, target0, true, 1001);
        pointer.button(second, target6, true, 1001);
        assert!(pointer.activated.is_none());
    }

    #[test]
    fn dlc_pages_are_bounded_by_available_cards() {
        assert_eq!(dlc_page(0, -1, 4, 3), None);
        assert_eq!(dlc_page(0, 1, 4, 3), Some(1));
        assert_eq!(dlc_page(1, 1, 4, 3), None);
        assert_eq!(dlc_page(0, 1, 0, 3), None);
    }
}
