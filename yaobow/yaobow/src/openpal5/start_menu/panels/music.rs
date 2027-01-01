use super::*;
use radiance::ui::{
    ControlKind, UiInspectionCollector, UiInspectionSpace, UiInspector, UiLayerId, UiNode,
    UiPaintContext, UiScreenId, UiSurface, UiTreeFrame, UiTreeId,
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
    trees: Option<GalleryTrees>,
    unlocked: BTreeSet<u32>,
    playable: BTreeSet<u32>,
    tree_generation: u64,
    blocked_press: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GalleryCommand {
    Sound(u32),
    Play(u32),
    Return,
    SelectTab(usize),
    SelectTrack(u32),
}

struct PreparedGallery<'a> {
    tree_id: UiTreeId,
    artwork: &'a UiTree,
    artwork_frame: UiTreeFrame,
    controls: &'a UiTree,
    controls_frame: UiTreeFrame,
}

#[derive(Default)]
struct GalleryInput {
    pointer: UiPointer,
    back: bool,
    confirm: bool,
    next: bool,
    previous: bool,
    right: bool,
    left: bool,
}

impl PreparedGallery<'_> {
    fn present(
        &self,
        canvas: &dyn UiSurface,
        ui: &ComRc<IUiHost>,
        inspection: Option<(&RefCell<UiInspector>, u64)>,
    ) {
        let painter = |_: &dyn UiSurface, ctx| paint_divider(ui, ctx);
        if let Some((inspector, frame_id)) = inspection {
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
            self.paint_inspected(canvas, &mut capture, &painter);
            let snapshot = capture.finish();
            with_ui_frame(|imgui, _| {
                inspector.borrow_mut().draw_in_space(
                    imgui,
                    Some(&snapshot),
                    UiInspectionSpace::Local {
                        origin: [0.; 2],
                        scale: [ui.dpi_scale(); 2],
                    },
                );
            });
        } else {
            self.artwork
                .paint_frame_with(canvas, &self.artwork_frame, &painter);
            self.controls.paint_frame(canvas, &self.controls_frame);
        }
    }

    fn paint_inspected(
        &self,
        canvas: &dyn UiSurface,
        capture: &mut UiInspectionCollector,
        painter: &dyn Fn(&dyn UiSurface, UiPaintContext),
    ) {
        capture.layer(UiLayerId(2), "Music gallery artwork", true, |layer| {
            layer.present_tree(
                self.tree_id,
                canvas,
                self.artwork,
                &self.artwork_frame,
                Some(painter),
            );
        });
        capture.layer(UiLayerId(1), "Music gallery controls", false, |layer| {
            layer.present_tree(
                self.tree_id,
                canvas,
                self.controls,
                &self.controls_frame,
                None,
            );
        });
    }
}

struct GalleryTrees {
    key: usize,
    artwork: UiTree,
    controls: UiTree,
}

impl GalleryTrees {
    fn new(panel: &UiTree, key: usize) -> Self {
        let panel_rect = panel.root().rect;
        let mut nodes = Vec::new();
        let mut sprite = |name, rect, id| {
            let mut node = UiNode::new(nodes.len() as u32, name, rect, ControlKind::Static);
            node.visual = UiVisual::Symbol(id);
            nodes.push(node);
        };
        if let Some(id) = panel
            .root()
            .state_visuals
            .as_ref()
            .and_then(|s| s.normal.symbol())
        {
            sprite("Music panel frame", panel_rect, id);
        }
        if let Some(background) = panel.find("Planeditu")
            && let Some(id) = background
                .state_visuals
                .as_ref()
                .and_then(|s| s.normal.symbol())
            && let Some(rect) = panel.node_rect(background.id, [panel_rect.x, panel_rect.y], 1.)
        {
            sprite("Music panel background", rect, id);
        }
        let backing = Rect::new(panel_rect.x + 19., panel_rect.y + 39., 754., 300.);
        sprite("Music list backing", backing, LIST_BACKING);
        let mut divider = UiNode::new(
            nodes.len() as u32,
            "Music column divider",
            Rect::new(
                backing.x + backing.width * 0.5 - 1.875,
                backing.y + 9.,
                3.75,
                282.,
            ),
            ControlKind::Static,
        );
        divider.custom_paint = true;
        nodes.push(divider);

        let mut controls = panel.clone();
        let root = controls.root_mut();
        root.state_visuals = None;
        root.skip_self_paint = root.caption.is_none();
        if let Some(background) = controls.find_mut("Planeditu") {
            background.set_visible(false);
        }
        for name in ["ListBoxlLeft", "ListBoxlRight"] {
            if let Some(list) = controls.find_mut(name) {
                list.set_list_row_pitch(Some(ROW_PITCH));
            }
        }
        Self {
            key,
            artwork: UiTree::from_roots(nodes),
            controls,
        }
    }
}

fn paint_divider(ui: &ComRc<IUiHost>, ctx: UiPaintContext) {
    let Rect {
        x,
        y,
        width,
        height,
    } = ctx.bounds;
    let stripe = width / 3.;
    for (index, rgb) in [[122., 123., 140.], [105., 105., 124.], [68., 72., 74.]]
        .into_iter()
        .enumerate()
    {
        let left = x + index as f32 * stripe;
        let [r, g, b] = rgb.map(|channel| channel / 255.);
        ui.fill_rect(left, y, left + stripe, y + height, r, g, b, 1.);
    }
}

impl State {
    fn select_tab(&mut self, tab: usize) {
        self.tab = tab;
        self.selected = None;
        if let Some(GalleryTrees { controls: tree, .. }) = self.trees.as_mut() {
            tree.reset_pointer();
            for list_name in ["ListBoxlLeft", "ListBoxlRight"] {
                if let Some(list) = tree.find_mut(list_name) {
                    list.reset_list_scroll();
                }
            }
        }
    }

    fn route_pointer(&mut self, pointer: UiPointer, blocked: bool) -> UiPointer {
        let suppress = self.blocked_press || blocked;
        self.blocked_press = suppress && pointer.down;
        if suppress {
            UiPointer::disabled()
        } else {
            pointer
        }
    }

    fn commands(
        tab: usize,
        events: Vec<UiEvent>,
        selection: Option<u32>,
        back: bool,
        confirm: bool,
    ) -> Vec<GalleryCommand> {
        use GalleryCommand::*;
        let mut commands = Vec::new();
        commands.extend(events.iter().filter_map(|event| match event {
            UiEvent::SoundRequested { sound_id } => Some(Sound(*sound_id)),
            _ => None,
        }));
        if back {
            commands.extend([Sound(1205), Return]);
            return commands;
        }
        if confirm && let Some(id) = selection {
            commands.push(Play(id));
        }
        for event in events {
            let command = match event {
                UiEvent::ListActivated { name, row, .. } => {
                    let column = match name.as_str() {
                        "ListBoxlLeft" => 0,
                        "ListBoxlRight" => 1,
                        _ => continue,
                    };
                    let tracks = Self::column_tracks(tab, column);
                    if row >= tracks.len() {
                        continue;
                    }
                    SelectTrack(TABS[tab].0 + (tracks.start + row) as u32)
                }
                UiEvent::Clicked { name, .. } if name == "ButtonReturn" => Return,
                UiEvent::Clicked { name, .. } if name == "ButtonPlay" => {
                    let Some(id) = selection else { continue };
                    Play(id)
                }
                UiEvent::Clicked { name, .. } => {
                    let Some(tab) = name
                        .strip_prefix("Button")
                        .and_then(|s| s.parse::<usize>().ok())
                        .and_then(|index| index.checked_sub(1))
                        .filter(|&index| index < TABS.len())
                    else {
                        continue;
                    };
                    SelectTab(tab)
                }
                _ => continue,
            };
            commands.push(command);
        }
        commands
    }

    fn column_tracks(tab: usize, column: usize) -> std::ops::Range<usize> {
        let start = column * TRACKS_PER_COLUMN;
        let end = TABS[tab].2.min((column + 1) * TRACKS_PER_COLUMN);
        start..end.max(start)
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
        offset: [f32; 2],
        scale: f32,
    ) {
        let mut state = self.state.borrow_mut();
        let blocked = self.inspector.as_ref().is_some_and(|inspector| {
            inspector.borrow().blocks_pointer()
                || with_ui_frame(|imgui, _| imgui.io().want_capture_mouse) == Some(true)
        });
        let input = menu.input.borrow();
        let key = |k| input.get_key_state(k).pressed();
        let gallery_input = GalleryInput {
            pointer: state.route_pointer(UiPointer::sample_host(ui), blocked),
            back: key(Key::GamePadEast),
            confirm: key(Key::GamePadSouth),
            next: key(Key::GamePadDPadDown),
            previous: key(Key::GamePadDPadUp),
            right: key(Key::GamePadDPadRight),
            left: key(Key::GamePadDPadLeft),
        };
        drop(input);
        let draw_sprite = |id, rect| menu.draw_sprite_id(ui, id, rect);
        let play_sound = |id| menu.audio.play_sound(id);
        let canvas = UiCanvas::new(ui, &menu.ui, &draw_sprite, &play_sound);
        let (prepared, commands) = self.prepare(
            &mut state,
            &canvas,
            &panel.tree,
            offset,
            scale,
            gallery_input,
        );
        let inspection = self.inspector.as_ref().map(|inspector| {
            let frame_id = self.inspection_frame.get() + 1;
            self.inspection_frame.set(frame_id);
            (inspector, frame_id)
        });
        prepared.present(&canvas, ui, inspection);
        for command in commands {
            match command {
                GalleryCommand::Sound(id) => canvas.play_sound(id),
                GalleryCommand::Play(id) => menu.audio.play_music_if_changed(id),
                GalleryCommand::Return => {
                    menu.audio.play_music_if_changed(menu.theme_music());
                    menu.screen.set(MenuScreen::Root);
                }
                GalleryCommand::SelectTab(tab) => state.select_tab(tab),
                GalleryCommand::SelectTrack(track) => state.selected = Some(track),
            }
        }
    }

    fn prepare<'a>(
        &self,
        state: &'a mut State,
        canvas: &dyn UiSurface,
        panel: &UiTree,
        offset: [f32; 2],
        scale: f32,
        GalleryInput {
            pointer,
            back,
            confirm,
            next,
            previous,
            right,
            left,
        }: GalleryInput,
    ) -> (PreparedGallery<'a>, Vec<GalleryCommand>) {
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

        let panel_rect = panel.root().rect.scaled(offset, scale);
        let origin = [panel_rect.x, panel_rect.y];

        let key = panel as *const UiTree as usize;
        if !matches!(state.trees, Some(ref trees) if trees.key == key) {
            state.trees = Some(GalleryTrees::new(panel, key));
            state.tree_generation += 1;
        }

        let playable_selection = state.selected.filter(|id| state.playable.contains(id));
        let left_tracks: Vec<(u32, String)> = State::column_tracks(state.tab, 0)
            .map(|index| self.track_label(first, first_label, index, &state.unlocked))
            .collect();
        let right_tracks: Vec<(u32, String)> = State::column_tracks(state.tab, 1)
            .map(|index| self.track_label(first, first_label, index, &state.unlocked))
            .collect();
        let active_tab = state.tab;
        let selected_id = state.selected;

        let tree_id = UiTreeId(state.tree_generation);
        let GalleryTrees {
            artwork,
            controls: tree,
            ..
        } = state.trees.as_mut().expect("prepared gallery trees");
        let artwork_frame = artwork.artwork_frame(offset, scale, None, None);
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
        let (frame, events) = tree.update_frame(canvas, origin, [scale; 2], pointer, None);
        let commands = State::commands(active_tab, events, playable_selection, back, confirm);
        (
            PreparedGallery {
                tree_id,
                artwork,
                artwork_frame,
                controls: tree,
                controls_frame: frame,
            },
            commands,
        )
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
    fn prepared_gallery_paints_and_inspects_the_outgoing_tab_before_switching() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let panel = crate::openpal5::start_menu::layout::parse_music_panel(
            br#"<Head><Planemusic Left="10" Top="15" Width="780" Height="400" NormalPic="10">
                <Planeditu Left="4" Top="6" Width="750" Height="390" NormalPic="11"/>
                <Button2 Left="30" Top="20" Width="120" Height="50" NormalPic="12" Enabled="1"/>
                </Planemusic></Head>"#,
        )
        .unwrap();
        let gallery = MusicGallery {
            labels: HashMap::new(),
            state: RefCell::default(),
            inspector: None,
            inspection_frame: Cell::default(),
        };
        let (recording, ui) = RecordingUiHost::create();
        let mut state = State::default();
        let point = [132., 91.];
        let input = |pointer| GalleryInput {
            pointer,
            ..GalleryInput::default()
        };
        let offset = [50., 25.];
        let scale = 1.5;
        gallery.prepare(
            &mut state,
            &ui,
            &panel.tree,
            offset,
            scale,
            input(UiPointer::new(point, true, true)),
        );
        let release = UiPointer {
            x: point[0],
            y: point[1],
            released: true,
            ..UiPointer::default()
        };
        let (prepared, commands) =
            gallery.prepare(&mut state, &ui, &panel.tree, offset, scale, input(release));
        assert_eq!(commands, [GalleryCommand::SelectTab(1)]);
        recording.calls.borrow_mut().clear();
        prepared.present(&ui, &ui, None);
        let normal_calls = std::mem::take(&mut *recording.calls.borrow_mut());
        let mut capture =
            UiInspectionCollector::new(UiScreenId(1), 1, Rect::new(0., 0., 1440., 900.), [1.; 2]);
        prepared.paint_inspected(&ui, &mut capture, &|_, ctx| paint_divider(&ui, ctx));
        let snapshot = capture.finish();
        assert_eq!(*recording.calls.borrow(), normal_calls);
        let nodes = &snapshot.layers[0].trees[0].nodes;
        assert_eq!(
            nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            [
                "Music panel frame",
                "Music panel background",
                "Music list backing",
                "Music column divider"
            ]
        );
        assert_eq!(nodes[1].bounds, Rect::new(71., 56.5, 1125., 585.));
        assert_eq!(nodes[2].bounds, Rect::new(93.5, 106., 1131., 450.));
        assert!(nodes.iter().all(|node| node.hit_bounds.is_none()));
        assert_eq!(
            recording
                .calls
                .borrow()
                .iter()
                .filter(|call| matches!(call, UiCall::FillRect { .. }))
                .count(),
            3
        );
        let tab = snapshot.pick(point, UiInspectionSpace::Screen).unwrap();
        assert_eq!(tab.layer, UiLayerId(1));
        let outgoing = snapshot.node(tab).unwrap();
        assert_eq!(outgoing.name, "Button2");
        assert!(outgoing.hit_bounds.is_some());
        let artwork_pick = snapshot
            .pick([85., 120.], UiInspectionSpace::Screen)
            .unwrap();
        assert_eq!(
            snapshot.node(artwork_pick).unwrap().name,
            "Music panel background"
        );

        state.select_tab(1);
        let (incoming, _) = gallery.prepare(
            &mut state,
            &ui,
            &panel.tree,
            offset,
            scale,
            GalleryInput::default(),
        );
        let mut capture = UiInspectionCollector::new(
            UiScreenId(1),
            2,
            snapshot.viewport,
            snapshot.framebuffer_scale,
        );
        incoming.paint_inspected(&ui, &mut capture, &|_, ctx| paint_divider(&ui, ctx));
        assert!(capture.finish().node(tab).unwrap().hit_bounds.is_none());
    }

    #[test]
    fn tabs_preserve_the_six_track_column_split() {
        for (tab, bounds) in [[6, 12], [6, 8], [6, 11], [6, 8], [4, 6]]
            .into_iter()
            .enumerate()
        {
            assert_eq!(State::column_tracks(tab, 0), 0..bounds[0]);
            assert_eq!(State::column_tracks(tab, 1), 6..bounds[1]);
        }
    }

    #[test]
    fn gallery_commands_resolve_against_the_outgoing_tab_and_back_owns_navigation() {
        use GalleryCommand::*;
        let events = || {
            vec![
                UiEvent::SoundRequested { sound_id: 42 },
                UiEvent::Clicked {
                    id: 1,
                    name: "Button2".into(),
                },
                UiEvent::ListActivated {
                    id: 2,
                    name: "ListBoxlRight".into(),
                    row: 0,
                },
                UiEvent::Clicked {
                    id: 3,
                    name: "ButtonPlay".into(),
                },
            ]
        };
        assert_eq!(
            State::commands(0, events(), Some(151), false, false),
            [Sound(42), SelectTab(1), SelectTrack(157), Play(151)]
        );
        assert_eq!(
            State::commands(0, events(), Some(151), true, true),
            [Sound(42), Sound(1205), Return]
        );
        assert!(
            !State::commands(0, events(), None, false, true)
                .iter()
                .any(|cmd| matches!(cmd, Play(_)))
        );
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
        let mut state = State::default();
        let mut update = |pointer, blocked| {
            tree.update_frame(
                &ui,
                [0.; 2],
                [1.; 2],
                state.route_pointer(pointer, blocked),
                None,
            )
            .1
        };
        let clicked = |events: &[UiEvent]| {
            events
                .iter()
                .any(|event| matches!(event, UiEvent::Clicked { name, .. } if name == "Button2"))
        };
        let mut inspector = UiInspector::default();
        update(press, false);
        assert!(clicked(&update(release, false)));

        update(press, false);
        assert!(!clicked(&update(release, true)));

        inspector.arm_pick();
        assert!(!clicked(&update(press, inspector.blocks_pointer())));
        let held = UiPointer::new(point, true, false);
        assert!(!clicked(&update(held, false)));
        assert!(!clicked(&update(release, false)));
        update(press, false);
        assert!(clicked(&update(release, false)));
    }
}
