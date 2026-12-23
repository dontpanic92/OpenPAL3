use super::*;
use std::collections::BTreeSet;

use crate::openpal5::profile;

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
    pressed: Option<Target>,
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

    fn track_at(
        &self,
        column: usize,
        rect: Rect,
        row_height: f32,
        pointer: &Pointer,
    ) -> Option<usize> {
        if !pointer.over(rect) {
            return None;
        }
        let row = ((pointer.y - rect.y) / row_height) as usize;
        let index = column * TRACKS_PER_COLUMN + self.first_rows[column] + row;
        (index < self.column_end(column)).then_some(index)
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

    pub(in crate::openpal5::start_menu) fn open(&self, audio: &crate::openpal5::audio::Pal5AudioPlayer) {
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
        let mut pointer = Pointer::new(ui, state.pressed);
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
            .controls
            .iter()
            .filter_map(|control| control.music_row.map(|style| style.visible_rows))
            .next()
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

        let height = ROW_PITCH * scale;
        for control in panel.controls.iter().filter(|control| control.visible) {
            let Some(style) = control.music_row else {
                continue;
            };
            let column = usize::from(control.name == "ListBoxlRight");
            let rect = fit(control.rect);
            if pointer.clicked
                && let Some(index) = state.track_at(column, rect, height, &pointer)
            {
                state.selected = Some(first + index as u32);
                pointer.clicked = false;
                if style.sound != 0 {
                    menu.audio.play_sound(style.sound);
                }
            }
        }
        let playable_selection = state.selected.filter(|id| state.playable.contains(id));

        menu.draw_sprite_id(ui, panel.picture, fit(panel.rect));
        if let Some(background) = panel
            .controls
            .iter()
            .find(|control| control.name == "Planeditu")
            && let Some(pictures) = background.pictures
        {
            menu.draw_sprite_id(ui, pictures.normal, fit(background.rect));
        }
        let backing = fit(Rect {
            x: panel.rect.x + 19.0,
            y: panel.rect.y + 39.0,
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
        for control in panel.controls.iter().filter(|control| control.visible) {
            let rect = fit(control.rect);
            let target = match control.name.as_str() {
                "Planeditu" => continue,
                "ListBoxlLeft" | "ListBoxlRight" => {
                    let Some(style) = control.music_row else {
                        continue;
                    };
                    let column = usize::from(control.name == "ListBoxlRight");
                    let hovered = state.track_at(column, rect, height, &pointer);
                    for (row_index, index) in state.visible_tracks(column, style.visible_rows).enumerate() {
                        let id = first + index as u32;
                        let unlocked = state.unlocked.contains(&id);
                        let row = Rect {
                            y: rect.y + height * row_index as f32,
                            height,
                            ..rect
                        };
                        let highlighted = hovered == Some(index) || state.selected == Some(id);
                        if highlighted {
                            menu.draw_sprite_id(
                                ui,
                                style.highlight,
                                Rect {
                                    y: row.y + 2.0 * scale,
                                    height: row.height - 8.0 * scale,
                                    ..row
                                },
                            );
                        }
                        let label_id = if unlocked {
                            first_label + index as u32
                        } else {
                            70
                        };
                        let fallback = id.to_string();
                        let fallback = if unlocked {
                            fallback.as_str()
                        } else {
                            "（未开启）"
                        };
                        let text = self.labels.get(&label_id).map_or(fallback, String::as_str);
                        menu.draw_panel_text(
                            Rect {
                                x: row.x + 12.0 * scale,
                                y: row.y + 18.0 * scale,
                                width: row.width - 12.0 * scale,
                                height: row.height - 18.0 * scale,
                            },
                            text,
                            control.text_size * scale,
                            false,
                            0.0,
                            Some(if highlighted {
                                style.hover_color
                            } else {
                                style.color
                            }),
                        );
                    }
                    continue;
                }
                "ButtonReturn" => Some(Target::Close),
                "ButtonPlay" => Some(Target::MusicPlay),
                name => name
                    .strip_prefix("Button")
                    .and_then(|str| str.parse::<usize>().ok())
                    .and_then(|index| index.checked_sub(1))
                    .filter(|&index| index < TABS.len())
                    .map(Target::MusicPage),
            };
            let enabled = control.enabled
                && target != Some(Target::MusicPage(state.tab))
                && (target != Some(Target::MusicPlay) || playable_selection.is_some());
            let id = control.pictures.map(|pictures| {
                if let Some(target) = target {
                    let hovered =
                        menu.panel_button(&mut pointer, rect, target, enabled, control.down_sound);
                    pointer.picture(pictures, enabled, hovered, target)
                } else {
                    pictures.normal
                }
            });
            if let Some(id) = id {
                menu.draw_sprite_id(ui, id, rect);
            }
        }
        state.pressed = pointer.down.then_some(pointer.pressed).flatten();
        let activated = if back {
            Some((Target::Close, 1205))
        } else {
            pointer
                .activated
                .or(confirm.then_some((Target::MusicPlay, 0)))
        };
        if let Some((target, sound)) = activated {
            if sound != 0 {
                menu.audio.play_sound(sound);
            }
            match target {
                Target::Close => {
                    menu.audio.play_music_if_changed(menu.theme_music());
                    menu.screen.set(MenuScreen::Root);
                }
                Target::MusicPage(tab) => state.select_tab(tab),
                Target::MusicPlay => {
                    if let Some(id) = playable_selection {
                        menu.audio.play_music_if_changed(id);
                    }
                }
                _ => {}
            }
        }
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
