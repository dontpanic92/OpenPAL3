use super::*;
use radiance::ui::{
    UiInspectionCollector, UiInspectionSpace, UiInspector, UiLayerId, UiScreenId, UiSurface,
    UiTreeId,
};
use radiance_scripting::services::ui_host::{ui_framebuffer_scale, with_ui_frame};
use std::{cell::Cell, collections::BTreeSet};

use crate::openpal5::profile;
use crate::openpal5::ui::{UiCanvas, UiEvent, UiPointer, UiTree, UiVisual};

// (First music ID, first system-string ID, track count), in native tab order.
const TABS: [(u32, u32, usize); 5] = [
    (151, 251, 12),
    (163, 263, 8),
    (61, 161, 11),
    (113, 213, 8),
    (221, 321, 4),
];
const TRACKS_PER_COLUMN: usize = 6;
const ROW_PITCH: f32 = 46.25;
pub(super) const LIST_BACKING: u32 = 2801;

#[derive(Default)]
struct State {
    tab: usize,
    selected: Option<u32>,
    tree: Option<(usize, UiTree)>,
    unlocked: BTreeSet<u32>,
    playable: BTreeSet<u32>,
    tree_generation: u64,
}

impl State {
    fn select_tab(&mut self, tab: usize) {
        self.tab = tab;
        self.selected = None;
        if let Some((_, tree)) = self.tree.as_mut() {
            for list_name in ["ListBoxlLeft", "ListBoxlRight"] {
                if let Some(list) = tree.find_mut(list_name) {
                    list.reset_list_scroll();
                }
            }
        }
    }

    fn column_tracks(&self, column: usize) -> std::ops::Range<usize> {
        let start = column * TRACKS_PER_COLUMN;
        let end = TABS[self.tab].2.min((column + 1) * TRACKS_PER_COLUMN);
        start..end.max(start)
    }
}

fn gallery_pointer(pointer: UiPointer, inspector: &UiInspector, imgui_captures: bool) -> UiPointer {
    if inspector.blocks_pointer() || imgui_captures {
        UiPointer::disabled()
    } else {
        pointer
    }
}

pub(in crate::openpal5::start_menu) struct MusicGallery {
    labels: HashMap<u32, String>,
    state: RefCell<State>,
    inspector: Option<RefCell<UiInspector>>,
    inspection_frame: Cell<u64>,
}

impl MusicGallery {
    pub(in crate::openpal5::start_menu) fn load(vfs: &MiniFs) -> Self {
        let labels = vfs
            .read_to_end("/Config/Data/stringList_sys.ini")
            .map(|bytes| {
                encoding_rs::GBK
                    .decode_without_bom_handling(&bytes)
                    .0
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
            inspector: std::env::var_os("YAOBOW_UI_INSPECTOR")
                .is_some_and(|value| value == "1")
                .then(RefCell::default),
            inspection_frame: Cell::default(),
        }
    }

    pub(super) fn system_label(&self, id: u32) -> Option<&str> {
        self.labels.get(&id).map(String::as_str)
    }

    pub(in crate::openpal5::start_menu) fn open(
        &self,
        game: shared::GameType,
        audio: &crate::openpal5::audio::Pal5AudioPlayer,
    ) {
        if let Some(inspector) = &self.inspector {
            *inspector.borrow_mut() = UiInspector::default();
        }
        let unlocked = profile::unlocked_soundtrack(game);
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
        let mut pointer = UiPointer::sample_host(ui);
        if let Some(inspector) = &self.inspector {
            let imgui_captures =
                with_ui_frame(|imgui, _| imgui.io().want_capture_mouse) == Some(true);
            pointer = gallery_pointer(pointer, &inspector.borrow(), imgui_captures);
        }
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
        let (first, first_label, count) = TABS[state.tab];
        let mut reveal_track = None;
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
                reveal_track = Some((tracks[index] - first) as usize);
            }
        }

        let panel_local = panel.tree.root().rect;
        let panel_rect = fit(panel_local);
        let origin = [panel_rect.x, panel_rect.y];

        // Draw panel frame, background plate, list backing, and divider behind controls.
        if let Some(UiVisual::Symbol(id)) =
            panel.tree.root().state_visuals.as_ref().map(|s| &s.normal)
        {
            menu.draw_sprite_id(ui, *id, panel_rect);
        }
        if let Some(background) = panel.tree.find("Planeditu")
            && let Some(UiVisual::Symbol(id)) = background.state_visuals.as_ref().map(|s| &s.normal)
            && let Some(rect) = panel.tree.node_rect(background.id, origin, scale)
        {
            menu.draw_sprite_id(ui, *id, rect);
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
            tree.root_mut().state_visuals = None;
            if let Some(background) = tree.find_mut("Planeditu") {
                background.set_visible(false);
            }
            for list_name in ["ListBoxlLeft", "ListBoxlRight"] {
                if let Some(list) = tree.find_mut(list_name) {
                    list.set_list_row_pitch(Some(ROW_PITCH));
                }
            }
            state.tree = Some((key, tree));
            state.tree_generation += 1;
        }

        let playable_selection = state.selected.filter(|id| state.playable.contains(id));
        let left_tracks: Vec<(u32, String)> = state
            .column_tracks(0)
            .map(|index| self.track_label(first, first_label, index, &state.unlocked))
            .collect();
        let right_tracks: Vec<(u32, String)> = state
            .column_tracks(1)
            .map(|index| self.track_label(first, first_label, index, &state.unlocked))
            .collect();
        let active_tab = state.tab;
        let selected_id = state.selected;

        let draw_sprite = |id: u32, rect: Rect| {
            menu.draw_sprite_id(ui, id, rect);
        };
        let play_sound = |id: u32| menu.audio.play_sound(id);
        let canvas = UiCanvas::new(ui, &menu.ui, &draw_sprite, &play_sound);

        let tree_id = UiTreeId(state.tree_generation);
        let events = if let Some((_, tree)) = state.tree.as_mut() {
            for (column, (name, tracks)) in [
                ("ListBoxlLeft", &left_tracks),
                ("ListBoxlRight", &right_tracks),
            ]
            .into_iter()
            .enumerate()
            {
                if let Some(list) = tree.find_mut(name) {
                    let selected_row = tracks.iter().position(|(id, _)| selected_id == Some(*id));
                    list.set_list_items(
                        tracks.iter().map(|(_, label)| label.clone()).collect(),
                        selected_row,
                    );
                    if let Some(index) = reveal_track
                        && index / TRACKS_PER_COLUMN == column
                    {
                        list.ensure_list_row_visible(index % TRACKS_PER_COLUMN);
                    }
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
            let (frame, events) = tree.update_frame(&canvas, origin, [scale; 2], pointer, None);
            for event in &events {
                if let UiEvent::SoundRequested { sound_id } = event {
                    canvas.play_sound(*sound_id);
                }
            }
            if let Some(inspector) = &self.inspector {
                let frame_id = self.inspection_frame.get() + 1;
                self.inspection_frame.set(frame_id);
                let mut capture = UiInspectionCollector::new(
                    UiScreenId(1),
                    frame_id,
                    Rect::new(
                        0.,
                        0.,
                        ui.display_size_x() as f32,
                        ui.display_size_y() as f32,
                    ),
                    ui_framebuffer_scale().unwrap_or([1.; 2]),
                );
                capture.layer(UiLayerId(1), "Music gallery controls", true, |layer| {
                    layer.present_tree(tree_id, &canvas, tree, &frame, None);
                });
                let snapshot = capture.finish();
                let dpi = ui.dpi_scale();
                with_ui_frame(|imgui, _| {
                    inspector.borrow_mut().draw_in_space(
                        imgui,
                        Some(&snapshot),
                        UiInspectionSpace::Local {
                            origin: [0.; 2],
                            scale: [dpi; 2],
                        },
                    );
                });
            } else {
                tree.paint_frame(&canvas, &frame);
            }
            events
        } else {
            Vec::new()
        };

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
                    let tracks = state.column_tracks(column);
                    let index = tracks.start + row;
                    if index < tracks.end {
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
                _ => {}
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
    fn tabs_preserve_the_six_track_column_split() {
        let mut state = State::default();
        for (tab, bounds) in [[6, 12], [6, 8], [6, 11], [6, 8], [4, 6]]
            .into_iter()
            .enumerate()
        {
            state.select_tab(tab);
            assert_eq!(state.column_tracks(0), 0..bounds[0]);
            assert_eq!(state.column_tracks(1), 6..bounds[1]);
        }
    }

    #[test]
    fn inspector_pointer_cannot_activate_a_music_tab_or_finish_a_gallery_press() {
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let layout = br#"<Head><Planemusic Width="760" Height="400">
                <Button2 ID="2" Left="30" Top="20" Width="120" Height="50"
                    NormalPic="10" Enabled="1"/>
                </Planemusic></Head>"#;
        let mut tree = crate::openpal5::start_menu::layout::parse_music_panel(layout)
            .unwrap()
            .tree;
        let (_, ui) = RecordingUiHost::create();
        let point = [60., 40.];
        let press = UiPointer::new(point, true, true);
        let release = UiPointer {
            x: point[0],
            y: point[1],
            released: true,
            ..UiPointer::default()
        };
        let mut update = |pointer| tree.update_frame(&ui, [0.; 2], [1.; 2], pointer, None).1;
        let clicked = |events: &[UiEvent]| {
            events
                .iter()
                .any(|event| matches!(event, UiEvent::Clicked { name, .. } if name == "Button2"))
        };
        let mut inspector = UiInspector::default();
        update(gallery_pointer(press, &inspector, false));
        assert!(clicked(&update(gallery_pointer(
            release, &inspector, false
        ))));

        update(gallery_pointer(press, &inspector, false));
        assert!(!clicked(&update(gallery_pointer(
            release, &inspector, true
        ))));

        inspector.arm_pick();
        assert!(!clicked(&update(gallery_pointer(press, &inspector, false))));
        assert!(!clicked(&update(gallery_pointer(
            release, &inspector, false
        ))));
    }
}
