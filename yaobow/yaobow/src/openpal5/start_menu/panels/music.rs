use super::*;
use std::collections::BTreeSet;

use crate::openpal5::profile;
use crate::openpal5::ui::UiCanvas;
use crate::openpal5::ui::tree::{ControlKind, UiEvent, UiTarget, UiTree};
use crate::openpal5::ui::widgets::Pointer as GenericPointer;

// (First music ID, first system-string ID, track count), in native tab order.
const TABS: [(u32, u32, usize); 5] = [
    (151, 251, 12),
    (163, 263, 8),
    (61, 161, 11),
    (113, 213, 8),
    (221, 321, 4),
];
const TRACKS_PER_COLUMN: usize = 6;
const DEFAULT_VISIBLE_ROWS: usize = 5;
const ROW_PITCH: f32 = 46.25;
pub(super) const LIST_BACKING: u32 = 2801;

#[derive(Default)]
struct State {
    tab: usize,
    selected: Option<u32>,
    pressed: Option<UiTarget>,
    tree: Option<(usize, UiTree)>,
    unlocked: BTreeSet<u32>,
    playable: BTreeSet<u32>,
    first_rows: [usize; 2],
}

impl State {
    fn select_tab(&mut self, tab: usize) {
        self.tab = tab;
        self.selected = None;
        self.first_rows = [0; 2];
    }

    fn visible_tracks(&self, column: usize, visible_rows: usize) -> std::ops::Range<usize> {
        let start = column * TRACKS_PER_COLUMN + self.first_rows[column];
        start
            ..(start + visible_rows)
                .min(self.column_end(column))
                .max(start)
    }

    fn column_end(&self, column: usize) -> usize {
        TABS[self.tab].2.min((column + 1) * TRACKS_PER_COLUMN)
    }

    fn reveal_track(&mut self, index: usize, visible_rows: usize) {
        let column = index / TRACKS_PER_COLUMN;
        let row = index % TRACKS_PER_COLUMN;
        let first = &mut self.first_rows[column];
        *first = (*first).clamp((row + 1).saturating_sub(visible_rows), row);
    }
}

pub(in crate::openpal5::start_menu) struct MusicGallery {
    labels: HashMap<u32, String>,
    state: RefCell<State>,
}

impl MusicGallery {
    pub(in crate::openpal5::start_menu) fn load(vfs: &MiniFs) -> Self {
        let labels = vfs
            .read_to_end("/Config/Data/stringList_sys.ini")
            .map(|bytes| {
                encoding::all::GBK
                    .decode(&bytes, DecoderTrap::Replace)
                    .expect("GBK replacement decoding is infallible")
                    .lines()
                    .filter_map(|line| {
                        let (id, label) = line.split_once('=')?;
                        Some((id.trim().parse().ok()?, label.trim().to_owned()))
                    })
                    .collect()
            })
            .unwrap_or_else(|error| {
                log::warn!("PAL5Q music gallery: cannot read system strings: {error}");
                HashMap::new()
            });
        Self {
            labels,
            state: RefCell::default(),
        }
    }

    pub(super) fn system_label(&self, id: u32) -> Option<&str> {
        self.labels.get(&id).map(String::as_str)
    }

    pub(in crate::openpal5::start_menu) fn open(
        &self,
        audio: &crate::openpal5::audio::Pal5AudioPlayer,
    ) {
        let unlocked = profile::unlocked_soundtrack();
        let playable = unlocked
            .iter()
            .copied()
            .filter(|&id| audio.has_music(id))
            .collect();
        *self.state.borrow_mut() = State {
            unlocked,
            playable,
            ..State::default()
        };
    }

    pub(in crate::openpal5::start_menu) fn render(
        &self,
        menu: &Pal5StartMenuDirector,
        ui: &ComRc<IUiHost>,
        panel: &MenuPanel,
        fit: impl Fn(Rect) -> Rect,
        scale: f32,
    ) {
        let mut state = self.state.borrow_mut();
        let mut pointer = GenericPointer::new(ui, state.pressed);
        let input = menu.input.borrow();
        let key = |k| input.get_key_state(k).pressed();
        let back = key(Key::GamePadEast);
        let confirm = key(Key::GamePadSouth);
        let next = key(Key::GamePadDPadDown);
        let previous = key(Key::GamePadDPadUp);
        let right = key(Key::GamePadDPadRight);
        let left = key(Key::GamePadDPadLeft);
        drop(input);

        if left || right {
            let tab = (state.tab as isize + if right { 1 } else { -1 })
                .rem_euclid(TABS.len() as isize) as usize;
            state.select_tab(tab);
        }
        let visible_rows = panel
            .tree
            .find("ListBoxlLeft")
            .or_else(|| panel.tree.find("ListBoxlRight"))
            .and_then(|node| match &node.kind {
                ControlKind::ListBox { style, .. } => Some(style.visible_rows),
                _ => None,
            })
            .unwrap_or(DEFAULT_VISIBLE_ROWS);
        let (first, first_label, count) = TABS[state.tab];
        if next || previous {
            let tracks = (first..first + count as u32)
                .filter(|id| state.playable.contains(id))
                .collect::<Vec<_>>();
            if !tracks.is_empty() {
                let position = tracks.iter().position(|&id| Some(id) == state.selected);
                let index = match (position, next) {
                    (Some(i), true) => (i + 1) % tracks.len(),
                    (Some(i), false) => (i + tracks.len() - 1) % tracks.len(),
                    (None, true) => 0,
                    (None, false) => tracks.len() - 1,
                };
                state.selected = Some(tracks[index]);
                state.reveal_track((tracks[index] - first) as usize, visible_rows);
            }
        }

        let panel_local = panel.tree.root().local_rect;
        let panel_rect = fit(panel_local);
        let origin = [panel_rect.x, panel_rect.y];

        // Draw panel frame, background plate, list backing, and divider behind controls.
        if let Some(pictures) = panel.tree.root().pictures {
            menu.draw_sprite_id(ui, pictures.normal, panel_rect);
        }
        if let Some(background) = panel.tree.find("Planeditu")
            && let Some(pictures) = background.pictures
            && let Some(rect) = panel.tree.node_rect(background.id, origin, scale)
        {
            menu.draw_sprite_id(ui, pictures.normal, rect);
        }
        let backing = fit(Rect {
            x: panel_local.x + 19.0,
            y: panel_local.y + 39.0,
            width: 754.0,
            height: 300.0,
        });
        menu.draw_sprite_id(ui, LIST_BACKING, backing);
        for (index, [r, g, b]) in [[122, 123, 140], [105, 105, 124], [68, 72, 74]]
            .into_iter()
            .enumerate()
        {
            let x = backing.x + backing.width * 0.5 + (index as f32 - 1.5) * 1.25 * scale;
            ui.fill_rect(
                x,
                backing.y + 9.0 * scale,
                x + 1.25 * scale,
                backing.y + backing.height - 9.0 * scale,
                r as f32 / 255.0,
                g as f32 / 255.0,
                b as f32 / 255.0,
                1.0,
            );
        }

        let key = &panel.tree as *const UiTree as usize;
        if !matches!(state.tree, Some((saved_key, _)) if saved_key == key) {
            let mut tree = panel.tree.clone();
            tree.root_mut().set_pictures(None);
            if let Some(background) = tree.find_mut("Planeditu") {
                background.set_visible(false);
            }
            for list_name in ["ListBoxlLeft", "ListBoxlRight"] {
                if let Some(list) = tree.find_mut(list_name) {
                    list.set_list_row_pitch(Some(ROW_PITCH));
                }
            }
            state.tree = Some((key, tree));
        }

        let playable_selection = state.selected.filter(|id| state.playable.contains(id));
        let left_tracks: Vec<(u32, String)> = state
            .visible_tracks(0, visible_rows)
            .map(|index| self.track_label(first, first_label, index, &state.unlocked))
            .collect();
        let right_tracks: Vec<(u32, String)> = state
            .visible_tracks(1, visible_rows)
            .map(|index| self.track_label(first, first_label, index, &state.unlocked))
            .collect();
        let active_tab = state.tab;
        let selected_id = state.selected;

        let draw_sprite = |id: u32, rect: Rect| {
            menu.draw_sprite_id(ui, id, rect);
        };
        let play_sound = |id: u32| menu.audio.play_sound(id);
        let canvas = UiCanvas::new(
            ui,
            &menu.ui,
            menu.game == GameType::PAL5Q,
            &draw_sprite,
            &play_sound,
        );

        let events = if let Some((_, tree)) = state.tree.as_mut() {
            for (name, tracks) in [
                ("ListBoxlLeft", &left_tracks),
                ("ListBoxlRight", &right_tracks),
            ] {
                if let Some(list) = tree.find_mut(name) {
                    let selected_row = tracks.iter().position(|(id, _)| selected_id == Some(*id));
                    list.set_list_items(
                        tracks.iter().map(|(_, label)| label.clone()).collect(),
                        selected_row,
                    );
                }
            }
            for tab in 0..TABS.len() {
                if let Some(button) = tree.find_mut(&format!("Button{}", tab + 1)) {
                    button.set_enabled(tab != active_tab);
                }
            }
            if let Some(play) = tree.find_mut("ButtonPlay") {
                play.set_enabled(playable_selection.is_some());
            }
            tree.render_with_pointer(
                &canvas,
                origin,
                scale,
                &mut pointer,
                |target| target,
                |target| matches!(target, UiTarget::Scroll(_, _)),
            )
        } else {
            Vec::new()
        };

        state.pressed = pointer.down.then_some(pointer.pressed).flatten();
        if let Some((_, sound)) = pointer.activated
            && sound != 0
        {
            menu.audio.play_sound(sound);
        }

        if back {
            menu.audio.play_sound(1205);
            menu.audio.play_music_if_changed(menu.theme_music());
            menu.screen.set(MenuScreen::Root);
            return;
        }
        if confirm && let Some(id) = playable_selection {
            menu.audio.play_music_if_changed(id);
        }

        for event in events {
            match event {
                UiEvent::ListActivated { name, row, .. } => {
                    let column = usize::from(name == "ListBoxlRight");
                    let index = column * TRACKS_PER_COLUMN + state.first_rows[column] + row;
                    if index < state.column_end(column) {
                        state.selected = Some(first + index as u32);
                    }
                }
                UiEvent::Clicked { name, .. } => match name.as_str() {
                    "ButtonReturn" => {
                        menu.audio.play_music_if_changed(menu.theme_music());
                        menu.screen.set(MenuScreen::Root);
                    }
                    "ButtonPlay" => {
                        if let Some(id) = playable_selection {
                            menu.audio.play_music_if_changed(id);
                        }
                    }
                    _ => {
                        if let Some(tab) = name
                            .strip_prefix("Button")
                            .and_then(|s| s.parse::<usize>().ok())
                            .and_then(|index| index.checked_sub(1))
                            .filter(|&index| index < TABS.len())
                        {
                            state.select_tab(tab);
                        }
                    }
                },
                UiEvent::ScrollChanged { .. } => {}
            }
        }
    }

    fn track_label(
        &self,
        first: u32,
        first_label: u32,
        index: usize,
        unlocked: &BTreeSet<u32>,
    ) -> (u32, String) {
        let id = first + index as u32;
        let is_unlocked = unlocked.contains(&id);
        let label_id = if is_unlocked {
            first_label + index as u32
        } else {
            70
        };
        let label = self.labels.get(&label_id).cloned().unwrap_or_else(|| {
            if is_unlocked {
                id.to_string()
            } else {
                "（未开启）".to_string()
            }
        });
        (id, label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_row_viewports_preserve_the_six_track_column_split() {
        let mut state = State::default();
        for (tab, bounds) in [[5, 11], [5, 8], [5, 11], [5, 8], [4, 6]]
            .into_iter()
            .enumerate()
        {
            state.select_tab(tab);
            assert_eq!(state.visible_tracks(0, DEFAULT_VISIBLE_ROWS), 0..bounds[0]);
            assert_eq!(state.visible_tracks(1, DEFAULT_VISIBLE_ROWS), 6..bounds[1]);
        }
        state.select_tab(0);
        state.reveal_track(11, DEFAULT_VISIBLE_ROWS);
        assert_eq!(state.visible_tracks(0, DEFAULT_VISIBLE_ROWS), 0..5);
        assert_eq!(state.visible_tracks(1, DEFAULT_VISIBLE_ROWS), 7..12);
        state.reveal_track(6, DEFAULT_VISIBLE_ROWS);
        assert_eq!(state.visible_tracks(1, DEFAULT_VISIBLE_ROWS), 6..11);
    }
}
