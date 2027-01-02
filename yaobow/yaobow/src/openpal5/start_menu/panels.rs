use super::*;
use crate::openpal5::dialogs::ask_box::{AskBoxDialog, AskBoxResult};
use crate::openpal5::dialogs::save_load::{SaveCardEntry, SaveLoadDialog};
use crate::openpal5::dialogs::{PreparedDialog, play_cues};
use crate::openpal5::ui::{
    ControlKind, ScrollTextMetrics, UiCanvas, UiEvent, UiNode, UiPointer, UiTree, UiVisual,
};
use layout::{MenuPanel, PictureStates};
use radiance::ui::{
    UiInputFrame, UiInspectionCollector, UiInspectionSpace, UiInspector, UiLayeredPointer,
    UiModalInput, UiModalRoute, UiScreenId,
};
use radiance_scripting::services::ui_host::ui_framebuffer_scale;
use shared::openpal5::script::ScriptIndex;

pub(super) mod music;

const DEFAULT_DLC_PAGE_SIZE: usize = 3;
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
    let (text, _) = encoding_rs::GBK.decode_without_bom_handling(&bytes);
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
        .collect_symbol_ids()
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

#[derive(Default)]
pub(super) struct PanelState {
    panel_tree: Option<(usize, UiTree)>,
    save_load: Option<(usize, SaveLoadDialog)>,
    ask_box: Option<(usize, AskBoxDialog)>,
    cg_focus: Option<i32>,
    dlc_page: usize,
    confirming_slot: Option<i32>,
    modal_input: UiModalInput,
    load_pointer: UiLayeredPointer,
    load_inspector: Option<UiInspector>,
    load_inspection_frame: u64,
    inspected_press: bool,
}

impl PanelState {
    fn route_load_pointer(&mut self, pointer: UiPointer, inspector_blocks: bool) -> UiPointer {
        let suppressed = self.inspected_press || inspector_blocks;
        self.inspected_press = suppressed && pointer.down;
        if suppressed {
            self.load_pointer = UiLayeredPointer::default();
            UiPointer::disabled()
        } else {
            pointer
        }
    }
}

fn present_load_frame(
    surface: &dyn radiance::ui::UiSurface,
    inspection: &mut Option<UiInspectionCollector>,
    panel: Option<&PreparedDialog<'_>>,
    cards: Option<&PreparedDialog<'_>>,
    confirmation: Option<&PreparedDialog<'_>>,
) {
    for (frame, layer) in [
        (panel, (1, "Load panel", true)),
        (cards, (2, "Save slots", false)),
        (confirmation, (3, "Load confirmation", true)),
    ] {
        if let Some(frame) = frame {
            frame.present(surface, inspection, layer);
        }
    }
}

fn first_scroll_text_node(node: &UiNode) -> Option<u32> {
    if matches!(node.kind, ControlKind::ScrollText { .. }) {
        return Some(node.id);
    }
    node.children.iter().find_map(first_scroll_text_node)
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
        let fit = |rect: Rect| rect.scaled([offset_x, offset_y], scale);
        let mut state = self.panel_state.borrow_mut();
        let load_panel = panel.kind == PanelKind::Load;
        let mut pointer = UiPointer::sample_host(ui);
        if load_panel {
            if state.load_inspector.is_none()
                && std::env::var_os("YAOBOW_UI_INSPECTOR").is_some_and(|value| value == "1")
            {
                state.load_inspector = Some(UiInspector::default());
            }
            let blocked = state.load_inspector.as_ref().is_some_and(|inspector| {
                inspector.blocks_pointer()
                    || radiance_scripting::services::ui_host::ui_frame_want_capture_mouse()
            });
            pointer = state.route_load_pointer(pointer, blocked);
        }
        let confirming_slot = state.confirming_slot.is_some();
        let (panel_pointer, confirm_pointer) = match state.modal_input.route(
            confirming_slot,
            UiInputFrame {
                pointer,
                ..Default::default()
            },
        ) {
            UiModalRoute::Background(input) => (input.pointer, None),
            UiModalRoute::Modal(input) => (UiPointer::disabled(), Some(input.pointer)),
        };
        let confirming = confirm_pointer.is_some();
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
            if panel_pointer.clicked {
                state.cg_focus = None;
            }
            if cg_confirm && let Some(movie) = state.cg_focus {
                keyboard_movie = Some(movie);
            }
        }

        let panel_rect = fit(panel.tree.root().rect);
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
                && let Some(edit_id) = first_scroll_text_node(tree.root())
                && let Some(edit) = tree.node_mut(edit_id)
            {
                let metrics = match panel.kind {
                    PanelKind::History => ScrollTextMetrics::Hinted17,
                    PanelKind::Info => ScrollTextMetrics::Hinted19,
                    _ => ScrollTextMetrics::Natural,
                };
                edit.set_scroll_text_metrics(metrics);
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

        // Forward keyboard / wheel scroll input to History / Info ScrollText controls.
        if matches!(panel.kind, PanelKind::History | PanelKind::Info)
            && let Some(edit_id) = first_scroll_text_node(panel.tree.root())
            && let Some((_, tree)) = state.panel_tree.as_mut()
            && let Some(edit) = tree.node_mut(edit_id)
        {
            let steps = if self.game == GameType::PAL5Q {
                (i32::from(pad_down) - i32::from(pad_up)) as f32
            } else {
                let wheel = if panel_pointer.over(panel_rect) {
                    ui.mouse_wheel()
                } else {
                    0.0
                };
                i32::from(down) as f32 - i32::from(up) as f32 - 3.0 * wheel
            };
            if steps != 0.0 {
                edit.nudge_scroll_text(steps);
            }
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
                            button.state_visuals = chapter.map(|c| c.pictures.to_state_visuals());
                        }
                        if let Some(small) = tree.find_mut(&format!("Labelsmall{}", index + 1)) {
                            small.set_visible(index < dlc.len());
                        }
                    }
                    for (name, step, key_pressed) in
                        [("ButtonMinus", -1, left), ("ButtonPlus", 1, right)]
                    {
                        let template_enabled =
                            panel.tree.find(name).is_some_and(|node| node.enabled);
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
                                let sound = match button.kind {
                                    ControlKind::Button { click_sound, .. } => {
                                        click_sound.unwrap_or(0)
                                    }
                                    _ => 0,
                                };
                                keyboard_dlc_step = Some((step, sound));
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
                            let template_enabled = template_node.is_some_and(|node| node.enabled);
                            let enabled = template_enabled && cg_available[movie as usize];
                            child.set_enabled(enabled);
                            child.set_focused(enabled && cg_focus == Some(movie));
                            if let Some(pictures) = template_node
                                .and_then(|node| node.state_visuals.as_ref())
                                .and_then(PictureStates::from_state_visuals)
                            {
                                child.state_visuals = Some(
                                    PictureStates {
                                        disabled: LOCKED_CG_PICTURE,
                                        ..pictures
                                    }
                                    .to_state_visuals(),
                                );
                            }
                            child.overlay = if is_prequel {
                                UiVisual::Symbol(PREQUEL_CG_FRAME)
                            } else {
                                UiVisual::None
                            };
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
        let canvas = UiCanvas::new(ui, &draw_sprite, &play_sound);

        let embedded_save = save_load_template
            .filter(|_| panel.kind == PanelKind::Load)
            .zip(
                panel
                    .tree
                    .find("ButtonLoadContent")
                    .and_then(|content| panel.tree.node_rect(content.id, origin, scale)),
            );
        let (tree_pointer, list_pointer) = if let Some((_, rect)) = embedded_save {
            state
                .load_pointer
                .route(panel_pointer, panel_pointer.over(rect))
        } else {
            (panel_pointer, UiPointer::disabled())
        };
        let mut activated_load_slot = None;
        let mut confirmation_result = None;
        let events = if load_panel {
            let confirmation = confirm_pointer.zip(ask_box_template);
            if let Some((template, _)) = embedded_save {
                let key = template as *const SaveLoadDialog as usize;
                if !matches!(state.save_load, Some((saved_key, _)) if saved_key == key) {
                    state.save_load = Some((key, template.clone()));
                }
            }
            if let Some((_, template)) = confirmation {
                let key = template as *const AskBoxDialog as usize;
                if !matches!(state.ask_box, Some((saved_key, _)) if saved_key == key) {
                    state.ask_box = Some((key, template.clone()));
                }
            }
            let mut inspection = None;
            if state.load_inspector.is_some() {
                state.load_inspection_frame += 1;
                inspection = Some(UiInspectionCollector::new(
                    UiScreenId(2),
                    state.load_inspection_frame,
                    Rect::new(
                        0.,
                        0.,
                        ui.display_size_x() as f32,
                        ui.display_size_y() as f32,
                    ),
                    ui_framebuffer_scale().unwrap_or([1.; 2]),
                ));
            }
            let PanelState {
                panel_tree,
                save_load,
                ask_box,
                ..
            } = &mut *state;
            let (panel_frame, events) = if let Some((_, tree)) = panel_tree {
                let (frame, events) =
                    tree.update_frame(&canvas, origin, [scale; 2], tree_pointer, None);
                (Some(PreparedDialog { tree, frame }), events)
            } else {
                (None, Vec::new())
            };
            let cards = if let (Some((_, rect)), Some((_, dialog))) = (embedded_save, save_load) {
                let slots = self.save_slots.borrow();
                let entries: Vec<_> = slots
                    .iter()
                    .map(|entry| SaveCardEntry {
                        slot: entry.slot,
                        summary: &entry.summary,
                        play_time_seconds: entry.play_time_seconds,
                        portraits: entry.portraits,
                        thumbnail_com_id: entry.thumbnail.as_ref().map(|t| t.com_id()),
                    })
                    .collect();
                Some(dialog.prepare(
                    &canvas,
                    rect,
                    &entries,
                    scale,
                    list_pointer,
                    i32::from(pad_down) - i32::from(pad_up),
                ))
            } else {
                None
            };
            let ask = if let (Some((pointer, _)), Some((_, dialog))) = (confirmation, ask_box) {
                let prompt = self
                    .music_gallery
                    .as_ref()
                    .and_then(|gallery| gallery.system_label(33))
                    .unwrap_or("你确定要\\1\\2c35f3ff|读取\\1\\2cffffff|吗?");
                Some(dialog.prepare(&canvas, prompt, fit, scale, pointer))
            } else {
                None
            };
            present_load_frame(
                &canvas,
                &mut inspection,
                panel_frame.as_ref(),
                cards.as_ref().map(|(frame, ..)| frame),
                ask.as_ref().map(|(frame, ..)| frame),
            );
            play_cues(&canvas, &events);
            if let Some((_, cues, slot)) = cards {
                play_cues(&canvas, &cues);
                activated_load_slot = slot;
            }
            if let Some((_, cues, result)) = ask {
                play_cues(&canvas, &cues);
                confirmation_result = result;
            }
            if let (Some(snapshot), Some(inspector)) = (
                inspection.map(UiInspectionCollector::finish),
                state.load_inspector.as_mut(),
            ) {
                radiance_scripting::services::ui_host::with_ui_frame_host(|host| {
                    host.draw_inspector(
                        inspector,
                        Some(&snapshot),
                        UiInspectionSpace::Local {
                            origin: [0.; 2],
                            scale: [ui.dpi_scale(); 2],
                        },
                        None,
                    );
                });
            }
            events
        } else if let Some((_, tree)) = state.panel_tree.as_mut() {
            tree.render(&canvas, origin, scale, tree_pointer)
        } else {
            Vec::new()
        };

        if confirm_pointer.is_some() && ask_box_template.is_some() {
            if back || confirmation_result == Some(AskBoxResult::Cancel) {
                state.confirming_slot = None;
                if let Some((_, dialog)) = state.ask_box.as_mut() {
                    dialog.reset_pointer();
                }
            } else if accept || confirmation_result == Some(AskBoxResult::Confirm) {
                self.pending_load_slot.set(state.confirming_slot.take());
                if let Some((_, dialog)) = state.ask_box.as_mut() {
                    dialog.reset_pointer();
                }
            }
            return;
        }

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

        if let Some(slot) = activated_load_slot {
            if ask_box_template.is_some() {
                state.confirming_slot = Some(slot);
                self.audio.play_sound(1003);
            } else {
                self.pending_load_slot.set(Some(slot));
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

    #[test]
    fn retained_ui_acceptance_pal5_load_inspector_owns_the_entire_press() {
        let mut state = PanelState::default();
        let card = [10., 30.];
        let press = UiPointer::new(card, true, true);
        let release = UiPointer {
            released: true,
            ..UiPointer::new(card, false, false)
        };
        assert!(!state.route_load_pointer(press, true).clicked);
        let blocked_release = state.route_load_pointer(release, false);
        assert!(!blocked_release.released);
        assert!(!blocked_release.x.is_finite());
        assert!(state.route_load_pointer(press, false).clicked);
        assert!(state.route_load_pointer(release, false).released);
    }

    #[test]
    fn retained_ui_acceptance_pal5_load_replays_and_shields_the_outgoing_confirmation() {
        use crate::openpal5::dialogs::save_load::SAMPLE_SL_XML;
        use radiance::ui::UiInspectionHighlight;
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let (recording, surface) = RecordingUiHost::create();
        let mut picker = SaveLoadDialog::parse(SAMPLE_SL_XML.as_bytes()).unwrap();
        let mut ask = AskBoxDialog::parse(
            br#"<Head><Plane Left="280" Top="130" Width="230" Height="140" NormalPic="100">
                <LabelInfo Left="10" Top="10" Width="210" Height="40" CapFontSize="20"/>
                <ButtonOK Left="10" Top="80" Width="80" Height="40" NormalPic="101" DownSound="1002"/>
                <ButtonCancel Left="110" Top="80" Width="80" Height="40" NormalPic="102"/>
                </Plane></Head>"#,
        )
        .unwrap();
        let panel = UiTree::from_roots(vec![UiNode::new(
            1,
            "Panel close",
            Rect::new(660., 0., 40., 40.),
            ControlKind::Button {
                selected: false,
                hover_sound: None,
                click_sound: None,
            },
        )]);
        let panel_frame = PreparedDialog {
            tree: &panel,
            frame: panel.artwork_frame([0.; 2], 1., None, None),
        };
        let slots = [0, 1].map(|slot| SaveCardEntry {
            slot,
            summary: "Occupied",
            play_time_seconds: Some(60.),
            portraits: [None; 4],
            thumbnail_com_id: Some(42 + slot),
        });
        let list = Rect::new(0., 0., 635., 356.);
        let viewport = Rect::new(0., 0., 800., 600.);
        let card_point = [10., 30.];
        let close_point = [670., 20.];
        let space = UiInspectionSpace::Screen;
        let capture = |frame| {
            Some(UiInspectionCollector::new(
                UiScreenId(2),
                frame,
                viewport,
                [1.; 2],
            ))
        };
        let (cards, _, slot) = picker.prepare(
            &surface,
            list,
            &slots,
            1.,
            UiPointer::new(card_point, true, true),
            0,
        );
        assert!(slot.is_none());
        let mut inspection = capture(1);
        present_load_frame(
            &surface,
            &mut inspection,
            Some(&panel_frame),
            Some(&cards),
            None,
        );
        let outgoing = inspection.unwrap().finish();
        let card = outgoing.pick(card_point, space).unwrap();
        assert_eq!(card.binding, Some(0));
        assert!(outgoing.pick(close_point, space).is_some());
        let mut highlight = UiInspectionHighlight::default();
        assert!(highlight.select(&outgoing, card));

        let (cards, _, slot) = picker.prepare(
            &surface,
            list,
            &slots,
            1.,
            UiPointer::new(card_point, false, false),
            1,
        );
        assert!(
            slot.is_none(),
            "the old release cannot activate the rebound card"
        );
        let mut inspection = capture(2);
        present_load_frame(
            &surface,
            &mut inspection,
            Some(&panel_frame),
            Some(&cards),
            None,
        );
        let rebound = inspection.unwrap().finish();
        assert_eq!(rebound.pick(card_point, space).unwrap().binding, Some(1));
        assert!(highlight.update(&rebound).is_none());

        let point = [300., 220.];
        ask.prepare(
            &surface,
            "Load this save?",
            |rect| rect,
            1.,
            UiPointer::new(point, true, true),
        );
        let (confirmation, _, command) = ask.prepare(
            &surface,
            "Load this save?",
            |rect| rect,
            1.,
            UiPointer::new(point, false, false),
        );
        recording.calls.borrow_mut().clear();
        let mut inspection = capture(3);
        present_load_frame(
            &surface,
            &mut inspection,
            Some(&panel_frame),
            Some(&cards),
            Some(&confirmation),
        );
        let inspected = std::mem::take(&mut *recording.calls.borrow_mut());
        present_load_frame(
            &surface,
            &mut None,
            Some(&panel_frame),
            Some(&cards),
            Some(&confirmation),
        );
        assert_eq!(inspected, *recording.calls.borrow());
        assert!(inspected.iter().any(|call| matches!(
            call,
            UiCall::ImageRect {
                texture_com_id: 43,
                ..
            }
        )));
        assert!(
            inspected
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "Load this save?"))
        );
        let outgoing = inspection.unwrap().finish();
        assert!(outgoing.pick(card_point, space).is_none());
        assert!(outgoing.pick(close_point, space).is_none());
        assert!(outgoing.pick(point, space).is_some());
        assert_eq!(command, Some(AskBoxResult::Confirm));
        let (_, _, command) = ask.prepare(
            &surface,
            "Load this save?",
            |rect| rect,
            1.,
            UiPointer::new(point, false, false),
        );
        assert_eq!(command, None);
    }

    #[test]
    fn dlc_pages_are_bounded_by_available_cards() {
        assert_eq!(dlc_page(0, -1, 4, 3), None);
        assert_eq!(dlc_page(0, 1, 4, 3), Some(1));
        assert_eq!(dlc_page(1, 1, 4, 3), None);
        assert_eq!(dlc_page(0, 1, 0, 3), None);
    }
}
