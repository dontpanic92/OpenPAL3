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
const ROWS_PER_COLUMN: usize = 6;

#[derive(Default)]
struct State {
    tab: usize,
    selected: Option<u32>,
    pressed: Option<Target>,
    unlocked: BTreeSet<u32>,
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

    pub(in crate::openpal5::start_menu) fn open(&self) {
        *self.state.borrow_mut() = State {
            unlocked: profile::unlocked_soundtrack(),
            ..State::default()
        };
    }

    #[cfg(all(test, windows))]
    pub(in crate::openpal5::start_menu) fn unlocked(&self) -> BTreeSet<u32> {
        self.state.borrow().unlocked.clone()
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
        let back = key(Key::Escape) || key(Key::GamePadEast);
        let confirm = key(Key::Enter) || key(Key::Space) || key(Key::GamePadSouth);
        let next = key(Key::Down) || key(Key::GamePadDPadDown);
        let previous = key(Key::Up) || key(Key::GamePadDPadUp);
        let right = key(Key::Right) || key(Key::GamePadDPadRight);
        let left = key(Key::Left) || key(Key::GamePadDPadLeft);
        drop(input);

        if left || right {
            state.tab = (state.tab as isize + if right { 1 } else { -1 })
                .rem_euclid(TABS.len() as isize) as usize;
            state.selected = None;
        }
        let (first, first_label, count) = TABS[state.tab];
        if next || previous {
            let tracks = (first..first + count as u32)
                .filter(|id| state.unlocked.contains(id) && menu.audio.has_music(*id))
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
            }
        }

        menu.draw_sprite_id(ui, panel.picture, fit(panel.rect));
        if let Some(background) = panel
            .controls
            .iter()
            .find(|control| control.name == "Planeditu")
            && let Some(pictures) = background.pictures
        {
            menu.draw_sprite_id(ui, pictures.normal, fit(background.rect));
        }
        for control in panel.controls.iter().filter(|control| control.visible) {
            let rect = fit(control.rect);
            let target = match control.name.as_str() {
                "Planeditu" => continue,
                "ListBoxlLeft" | "ListBoxlRight" => {
                    let start = if control.name == "ListBoxlLeft" {
                        0
                    } else {
                        ROWS_PER_COLUMN
                    };
                    let height = rect.height / ROWS_PER_COLUMN as f32;
                    for index in start..count.min(start + ROWS_PER_COLUMN) {
                        let id = first + index as u32;
                        let playable = state.unlocked.contains(&id) && menu.audio.has_music(id);
                        let row = Rect {
                            y: rect.y + height * (index - start) as f32,
                            height,
                            ..rect
                        };
                        let hovered = pointer.button(row, Target::MusicTrack(id), playable, 1201);
                        let label_id = if playable {
                            first_label + index as u32
                        } else {
                            70
                        };
                        let fallback = id.to_string();
                        let fallback = if playable {
                            fallback.as_str()
                        } else {
                            "（未开启）"
                        };
                        let text = self.labels.get(&label_id).map_or(fallback, String::as_str);
                        menu.draw_panel_text(
                            row,
                            text,
                            control.text_size * scale,
                            false,
                            0.0,
                            (hovered || state.selected == Some(id))
                                .then_some([0.0, 0.36, 0.65, 1.0]),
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
            let enabled =
                control.enabled && (target != Some(Target::MusicPlay) || state.selected.is_some());
            let id = control.pictures.map(|pictures| {
                if let Some(target) = target {
                    let hovered = pointer.button(rect, target, enabled, control.down_sound);
                    pointer.picture(
                        pictures,
                        enabled,
                        hovered || target == Target::MusicPage(state.tab),
                        target,
                    )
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
                    menu.audio.play_music(menu.theme_music());
                    menu.screen.set(MenuScreen::Root);
                }
                Target::MusicPage(tab) => {
                    state.tab = tab;
                    state.selected = None;
                }
                Target::MusicTrack(id) => state.selected = Some(id),
                Target::MusicPlay => {
                    if let Some(id) = state.selected {
                        menu.audio.play_music(id);
                    }
                }
                _ => {}
            }
        }
    }
}
