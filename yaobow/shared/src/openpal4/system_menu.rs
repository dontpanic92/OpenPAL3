use std::cell::RefCell;

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{
        ControlKind, ScrollBarPolicy, StateVisuals, ThumbVisual, UiEvent, UiNode, UiPointer,
        UiRect, UiTree, UiTreeFrame,
    },
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{build_ui_tree, layout_visual, set_node_sprite};

#[cfg(feature = "agent")]
use super::agent_ui_inspection::{BoundsSpace, InspectionCollector, SystemDetails};
use super::{
    comdef::{IPal4MenuState, IPal4SystemMenu, IPal4SystemMenuImpl},
    common_dialog::{DialogButtons, DialogResult, MenuDialogs, modal_shade, paint_modal_shade},
    native_ui::{
        MenuFrameContext, NativeCellText, NativeLayout, NativePainter, PreparedSaveRows, Rect,
        SaveRowWindow, SaveRows, confirmation_text, hit_button, paint_region,
    },
    save_slots::Pal4SaveSlots,
};

const BUTTONS: [&str; 4] = ["BtnSaveData", "BtnLoadData", "BtnSystemSetting", "BtnExit"];
const MODE_IMAGES: [&str; 4] = ["chucunyouxi", "duquyouxi", "xitongsheding", "xitong"];
const SETTING_NAMES: [&str; 10] = [
    "BtnSeq1",
    "BtnSeq2",
    "BtnSeq3",
    "BtnClip1",
    "BtnClip2",
    "BtnAuto1",
    "BtnAuto2",
    "BtnAuto3",
    "BtnIntro1",
    "BtnIntro2",
];
const SETTING_KINDS: [i32; 10] = [1, 1, 1, 3, 3, 0, 0, 0, 2, 2];
const SETTING_VALUES: [i32; 10] = [0, 1, 2, 0, 1, 1, 0, 2, 1, 0];
const NEXT: [[i32; 10]; 4] = [
    [-1, 0, 1, 2, 3, -1, 5, 6, 7, 8],
    [1, 2, 3, 4, -1, 6, 7, 8, 9, -1],
    [-1, -1, -1, -1, -1, 0, 1, 2, 3, 7],
    [5, 6, 7, 8, 9, -1, -1, -1, -1, -1],
];
const SLOT_ROW: u32 = u32::MAX - 40;
const SLOT_ARROW: u32 = SLOT_ROW + 4;
const SAVE_LIST: u32 = SLOT_ROW - 1;
const SAVE_ARROWS: u32 = SLOT_ARROW + 2;
const PAGE_LABEL: u32 = 0x30000;
const MODAL_SHADE: u32 = 0x30100;
const WAITING_LABEL: u32 = MODAL_SHADE + 1;
const AUDIO_NAMES: [&str; 2] = ["ScroolAudio1", "ScroolAudio2"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Confirmation {
    Save(i32),
    Load(i32),
    Title,
}

#[derive(Default, Debug, PartialEq, Eq)]
enum Flow {
    #[default]
    Browsing,
    Confirm(Confirmation),
    Waiting(Confirmation),
    Feedback(String),
}

enum SystemAction {
    Close,
    Mode(i32),
    Setting(usize),
    Row(i32),
    Scroll(i32),
    Page(i32),
    Submit(Confirmation),
    Dismiss,
}

#[derive(Default)]
pub(super) struct SystemCommand {
    action: Option<SystemAction>,
    save_audio: bool,
}

struct SystemLabel {
    id: u32,
    bounds: Rect,
    style: NativeCellText,
    color: [f32; 4],
    text: String,
}

struct SystemDialog {
    buttons: DialogButtons,
    controls: Option<UiTreeFrame>,
    bounds: Rect,
    prompt: Option<&'static str>,
    text: String,
}

struct SystemPage {
    portable: bool,
    controls: Option<UiTreeFrame>,
    labels: Vec<SystemLabel>,
    rows: Option<PreparedSaveRows>,
    dialog: Option<SystemDialog>,
    waiting: bool,
}

struct State {
    mode: i32,
    page: i32,
    selected: i32,
    first: i32,
    flow: Flow,
    dragging: i32,
    drag_origin: f32,
    audio_dirty: bool,
    audio_focus: i32,
    setting_focus: i32,
    music_highlight: bool,
    sound_highlight: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            mode: 0,
            page: 0,
            selected: 0,
            first: 0,
            flow: Flow::Browsing,
            dragging: -1,
            drag_origin: 0.,
            audio_dirty: false,
            audio_focus: 0,
            setting_focus: -1,
            music_highlight: false,
            sound_highlight: false,
        }
    }
}

struct Artwork {
    layout: Option<ComRc<IUiLayoutHandle>>,
    portable: Option<ComRc<IUiLayoutHandle>>,
    rows: SaveRows,
    portable_rows: SaveRows,
}

impl Default for Artwork {
    fn default() -> Self {
        Self {
            layout: None,
            portable: None,
            rows: SaveRows::default(),
            portable_rows: SaveRows::default(),
        }
    }
}

pub(crate) struct Pal4SystemMenu {
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    art: RefCell<Artwork>,
    tree: RefCell<Option<UiTree>>,
    dialogs: RefCell<Option<MenuDialogs>>,
    portable_tree: RefCell<Option<UiTree>>,
    state: RefCell<State>,
}

ComObject_Pal4SystemMenu!(super::Pal4SystemMenu);

impl Pal4SystemMenu {
    fn standalone_save_active(&self) -> bool {
        self.game.portable_save_active() || self.game.field_save_active()
    }

    pub fn create(
        game: ComRc<IPal4MenuState>,
        input: ComRc<IInputService>,
    ) -> ComRc<IPal4SystemMenu> {
        ComRc::from_object(Self {
            game,
            input,
            art: RefCell::new(Artwork::default()),
            tree: RefCell::new(None),
            dialogs: RefCell::new(None),
            portable_tree: RefCell::new(None),
            state: RefCell::new(State::default()),
        })
    }

    fn set_mode(&self, state: &mut State, mode: i32) {
        state.mode = mode;
        state.setting_focus = -1;
        if matches!(mode, 0 | 1) {
            (state.page, state.selected, state.first) = self
                .game
                .save_slots()
                .inner::<Pal4SaveSlots>()
                .browser_position();
        }
        if mode == 2 {
            state.audio_focus = 0;
            state.music_highlight = true;
            state.sound_highlight = false;
        }
        if mode == 3 {
            self.set_flow(state, Flow::Confirm(Confirmation::Title));
        }
        if let Some(image) = MODE_IMAGES.get(mode as usize)
            && let (Some(layout), Some(tree)) = (
                self.art.borrow().layout.as_ref(),
                self.tree.borrow_mut().as_mut(),
            )
        {
            set_node_sprite(tree, layout, "cucunyouxi", 0, "zi0", image);
        }
    }

    fn highlight(state: &mut State, index: i32, value: bool) {
        if index == 0 {
            state.music_highlight = value;
        } else {
            state.sound_highlight = value;
        }
    }

    fn set_flow(&self, state: &mut State, flow: Flow) {
        state.flow = flow;
        self.reset_pointer();
    }

    fn reset_pointer(&self) {
        if let Some(dialogs) = self.dialogs.borrow_mut().as_mut() {
            dialogs.reset();
        }
        if let Some(tree) = self.tree.borrow_mut().as_mut() {
            tree.reset_pointer();
        }
        if let Some(tree) = self.portable_tree.borrow_mut().as_mut() {
            tree.reset_pointer();
        }
    }

    fn change_page(state: &mut State, direction: i32) {
        state.page = (state.page + direction).clamp(0, 9);
        state.selected = 0;
        state.first = 0;
    }

    fn submit(&self, state: &mut State, confirmation: Confirmation) {
        let (action, slot) = match confirmation {
            Confirmation::Save(slot) => (0, slot),
            Confirmation::Load(slot) => (1, slot),
            Confirmation::Title => (2, 0),
        };
        if self.game.system_action(action, slot) {
            if matches!(action, 0 | 1) {
                self.game
                    .save_slots()
                    .inner::<Pal4SaveSlots>()
                    .remember_browser_position(slot, state.first);
            }
            self.set_flow(state, Flow::Waiting(confirmation));
        } else {
            self.set_flow(state, Flow::Feedback("当前无法操作。".into()));
        }
    }

    fn choose_slot(&self, state: &mut State) {
        if state.flow != Flow::Browsing || state.mode > 1 {
            return;
        }
        let slot = state.page * 10 + state.selected + 1;
        let status = self.game.slot_state(slot);
        if state.mode == 1 {
            if status == 1 {
                self.set_flow(state, Flow::Confirm(Confirmation::Load(slot)));
            } else {
                self.set_flow(state, Flow::Feedback("该存档无法读取。".into()));
            }
        } else if status == 0 && !self.standalone_save_active() {
            self.submit(state, Confirmation::Save(slot));
        } else {
            self.set_flow(state, Flow::Confirm(Confirmation::Save(slot)));
        }
    }

    fn setting_next(idx: i32, dir: i32) -> i32 {
        usize::try_from(idx)
            .ok()
            .and_then(|i| NEXT.get(dir as usize)?.get(i))
            .copied()
            .unwrap_or(-1)
    }

    fn setting_selected(&self, state: &State, name: &str) -> bool {
        if state.mode != 2 {
            return false;
        }
        match name {
            "BtnSeq1" => self.game.gameplay_setting(1) == 0,
            "BtnSeq2" => self.game.gameplay_setting(1) == 1,
            "BtnSeq3" => self.game.gameplay_setting(1) == 2,
            "BtnAuto1" => self.game.gameplay_setting(0) == 1,
            "BtnAuto2" => self.game.gameplay_setting(0) == 0,
            "BtnAuto3" => self.game.gameplay_setting(0) == 2,
            "BtnClip1" => self.game.gameplay_setting(3) == 0,
            "BtnClip2" => self.game.gameplay_setting(3) != 0,
            "BtnIntro1" => self.game.gameplay_setting(2) != 0,
            "BtnIntro2" => self.game.gameplay_setting(2) == 0,
            _ => false,
        }
    }

    fn setting_walk(&self, state: &State, mut start: i32, dir: i32) -> i32 {
        while start >= 0 {
            let Some(name) = SETTING_NAMES.get(start as usize) else {
                return -1;
            };
            if !self.setting_selected(state, name) {
                return start;
            }
            start = Self::setting_next(start, dir);
        }
        -1
    }

    fn visible(&self, layout: &ComRc<IUiLayoutHandle>, id: i32, state: &State) -> bool {
        let name = layout.window_name(id);
        if name == "ImgDataMask" || name == "StaticDataMask" {
            return false;
        }
        let mut node = id;
        while node >= 0 {
            let ancestor = layout.window_name(node);
            if self.standalone_save_active()
                && [
                    "kuang",
                    "BtnSaveData",
                    "BtnLoadData",
                    "BtnSystemSetting",
                    "BtnExit",
                ]
                .contains(&ancestor)
            {
                return false;
            }
            if ancestor == "SaveWindow0" {
                return state.mode < 2;
            }
            if ["SettingWindow0", "SettingWindow1", "SettingWindow2"].contains(&ancestor) {
                return state.mode == 2;
            }
            node = layout.window_parent(node);
        }
        true
    }

    fn resolve_controls(
        &self,
        frame: MenuFrameContext<'_>,
        layout: &ComRc<IUiLayoutHandle>,
        window: SaveRowWindow,
        state: &State,
        portable: bool,
        labels: &[SystemLabel],
    ) -> (Option<UiTreeFrame>, Vec<UiEvent>) {
        let mut tree_guard = if portable {
            self.portable_tree.borrow_mut()
        } else {
            self.tree.borrow_mut()
        };
        let Some(tree) = tree_guard.as_mut() else {
            return (None, Vec::new());
        };
        let interactive = state.flow == Flow::Browsing;
        let native = NativeLayout(Some(layout.clone()));
        let prefix = if portable { "BtnLoad" } else { "BtnData" };
        let marker_rect = if state.mode < 2 {
            let selected = native.rect(&format!("{prefix}{}", state.page));
            let mask = native.rect(if portable {
                "ImgSelectMask"
            } else {
                "ImgDataMask"
            });
            Some(UiRect::new(
                selected.x - 30.,
                selected.y - 25.,
                mask.w,
                mask.h,
            ))
        } else {
            None
        };
        for node in tree.roots_mut() {
            let id = node.id as i32;
            if matches!(node.id, MODAL_SHADE | WAITING_LABEL) {
                node.visible = match node.id {
                    MODAL_SHADE => matches!(state.flow, Flow::Confirm(_) | Flow::Feedback(_)),
                    _ => matches!(state.flow, Flow::Waiting(_)),
                };
                continue;
            }
            if node.id == SAVE_LIST {
                let viewport = window.bounds.w > 34. && window.bounds.h > 0.;
                node.visible = viewport && state.mode < 2;
                for child in &mut node.children {
                    if child.id == SAVE_ARROWS {
                        child.rect = UiRect::new(0., 0., window.bounds.w, window.bounds.h);
                        for arrow in &mut child.children {
                            let r = SaveRows::arrow(window.bounds, (arrow.id - SLOT_ARROW) as i32);
                            arrow.rect = window.hit_bounds(r);
                            arrow.rect.x -= window.bounds.x;
                            arrow.rect.y -= window.bounds.y;
                        }
                        continue;
                    }
                    let Some(row) = window.row((child.id - SLOT_ROW) as i32) else {
                        child.visible = false;
                        child.set_binding_key(None);
                        continue;
                    };
                    child.set_binding_key(Some(((state.mode as u64) << 32) | row.slot as u64));
                    child.set_selected(row.selected);
                    child.visible = true;
                    child.rect = window.hit_bounds(row.bounds);
                    child.rect.x -= window.bounds.x;
                    child.rect.y -= window.bounds.y;
                }
                continue;
            }
            if node.id >= PAGE_LABEL && node.id < PAGE_LABEL + 22 {
                let label = labels.iter().find(|label| label.id == node.id);
                node.visible = label.is_some();
                if let Some(label) = label {
                    let r = label.bounds;
                    node.rect = UiRect::new(r.x, r.y, r.w, r.h);
                }
                continue;
            }
            if node.name == "__page_marker" {
                node.visible = marker_rect.is_some();
                if let Some(r) = marker_rect {
                    node.rect = r;
                }
                continue;
            }
            if node.name == "ScroolAudio1" || node.name == "ScroolAudio2" {
                let is_music = node.name == "ScroolAudio1";
                node.visible = !portable && state.mode == 2;
                node.enabled = interactive;
                node.focused = if is_music {
                    state.music_highlight
                } else {
                    state.sound_highlight
                };
                if let ControlKind::ScrollBar { value, .. } = &mut node.kind {
                    *value = self.game.audio_volume(is_music) * 100.;
                }
                continue;
            }
            node.visible = portable || self.visible(layout, id, state);
            let sel = !portable && self.setting_selected(state, &node.name);
            let focused = interactive
                && !self.game.portable_save_active()
                && state.mode == 2
                && state.setting_focus >= 0
                && SETTING_NAMES
                    .get(state.setting_focus as usize)
                    .is_some_and(|n| *n == node.name);
            node.focused = focused;
            if let ControlKind::Button { selected, .. } = &mut node.kind {
                *selected = sel;
            }
        }
        let pointer = if interactive {
            frame.screen_pointer()
        } else {
            UiPointer::disabled()
        };
        let (resolved, events) =
            tree.update_frame(frame.ui, frame.origin, [frame.scale; 2], pointer, None);
        for event in &events {
            if let UiEvent::SoundRequested { sound_id } = event {
                radiance::ui::UiSurface::play_sound(frame.ui, *sound_id);
            }
        }
        (Some(resolved), events)
    }

    #[cfg(feature = "agent")]
    fn inspect_state(tree: &UiTree, state: &State, standalone: bool) -> SystemDetails {
        let (operation, confirmation, modal) = match &state.flow {
            Flow::Browsing => ("browsing", None, None),
            Flow::Confirm(action) => ("confirm", Some(*action), Some("System confirmation")),
            Flow::Waiting(action) => ("waiting", Some(*action), Some("System operation pending")),
            Flow::Feedback(_) => ("feedback", None, Some("System feedback")),
        };
        let (action, target_slot) = match confirmation {
            Some(Confirmation::Save(slot)) => (Some("save"), Some(slot)),
            Some(Confirmation::Load(slot)) => (Some("load"), Some(slot)),
            Some(Confirmation::Title) => (Some("title"), None),
            None => (None, None),
        };
        let slots = state.mode < 2;
        SystemDetails {
            mode: if standalone {
                "save"
            } else {
                match state.mode {
                    0 => "save",
                    1 => "load",
                    2 => "settings",
                    _ => "exit",
                }
            },
            operation,
            action,
            target_slot,
            page: slots.then_some(state.page),
            first_row: slots.then_some(state.first),
            selected_slot: slots.then_some(state.page * 10 + state.selected + 1),
            audio: (state.mode == 2 && !standalone).then(|| {
                AUDIO_NAMES.map(|name| {
                    tree.find_id(name)
                        .and_then(|id| tree.scroll_value(id))
                        .map(|value| value / 100.)
                })
            }),
            feedback: match &state.flow {
                Flow::Feedback(text) => Some(text.clone()),
                _ => None,
            },
            modal,
        }
    }

    fn page_label(
        art: &NativeLayout,
        page: i32,
        selected: bool,
        portable: bool,
    ) -> Option<SystemLabel> {
        let name = format!("{}{}", if portable { "BtnLoad" } else { "BtnData" }, page);
        let button = art.rect(&name);
        let label_name = if portable {
            "StaticMask"
        } else {
            "StaticDataMask"
        };
        let mask = art.rect(if portable {
            "ImgSelectMask"
        } else {
            "ImgDataMask"
        });
        let label = art.rect(label_name);
        let r = if selected {
            Rect {
                x: button.x - 30. + label.x - mask.x,
                y: button.y - 25. + label.y - mask.y,
                w: label.w,
                h: label.h,
            }
        } else {
            button
        };
        if r.w <= 0. || r.h <= 0. {
            return None;
        }
        let authored = art.property(&name, "Text");
        let value = if authored.is_empty() {
            format!("{}~{}", page * 10 + 1, page * 10 + 10)
        } else {
            authored
        };
        let color = if selected { label_name } else { &name };
        let mode = if selected && portable {
            NativeCellText::SnappedLeft
        } else {
            NativeCellText::Centered
        };
        Some(SystemLabel {
            id: PAGE_LABEL + page as u32,
            bounds: r,
            style: mode,
            color: std::array::from_fn(|i| art.color(color, i as i32)),
            text: value,
        })
    }
}

fn attach_page_marker(tree: &mut UiTree, layout: &ComRc<IUiLayoutHandle>) {
    let mut marker = UiNode::new(
        u32::MAX - 10,
        "__page_marker",
        UiRect::new(0.0, 0.0, 0.0, 0.0),
        ControlKind::Static,
    );
    marker.visual = layout_visual(layout, "jingquedianji0", "huali");
    marker.visible = false;
    tree.push_root(marker);
}

fn attach_save_controls(tree: &mut UiTree, layout: &ComRc<IUiLayoutHandle>) {
    let art = NativeLayout(Some(layout.clone()));
    let bounds = art.rect("List");
    for index in 0..22 {
        let name = if index < 10 {
            format!("SystemSavePageLabel{index}")
        } else {
            format!("SystemStatistic{}", index - 9)
        };
        let r = if index < 10 {
            Rect::default()
        } else {
            art.rect(&format!("StaticInfo{}", index - 9))
        };
        let mut node = paint_region(PAGE_LABEL + index, &name, r);
        node.clip_custom_paint = false;
        tree.push_root(node);
    }
    let mut list = paint_region(SAVE_LIST, "SystemSaveList", bounds);
    let mut arrows = paint_region(SAVE_ARROWS, "SystemSaveScroll", bounds.relative_to(bounds));
    arrows.clip_custom_paint = false;
    for row in 0..4 {
        list.children.push(hit_button(
            SLOT_ROW + row,
            &format!("SaveRow{row}"),
            Rect::default(),
        ));
    }
    for (direction, name) in ["SaveUp", "SaveDown"].into_iter().enumerate() {
        arrows.children.push(hit_button(
            SLOT_ARROW + direction as u32,
            name,
            Rect::default(),
        ));
    }
    list.children.push(arrows);
    tree.push_root(list);
    tree.push_root(modal_shade(MODAL_SHADE, "SystemModalShade"));
    let mut waiting = paint_region(
        WAITING_LABEL,
        "SystemWaitingMessage",
        Rect {
            x: 290.,
            y: 70.,
            w: 300.,
            h: 30.,
        },
    );
    waiting.clip_custom_paint = false;
    tree.push_root(waiting);
}

fn attach_audio_sliders(tree: &mut UiTree, layout: &ComRc<IUiLayoutHandle>) {
    let native = NativeLayout(Some(layout.clone()));
    let thumb_normal = layout_visual(layout, "gy0", "huakuai");
    let thumb_hi = layout_visual(layout, "gy0", "huakuai2");
    for (idx, name) in AUDIO_NAMES.into_iter().enumerate() {
        let r = native.rect(name);
        let kind = ControlKind::ScrollBar {
            vertical: false,
            min: 0.0,
            max: 100.0,
            value: 100.0,
            step: 1.0,
            page: 1.0,
            up: None,
            down: None,
            end_size: 0.0,
            thumb: ThumbVisual::Single(StateVisuals {
                normal: thumb_normal.clone(),
                hover: thumb_hi.clone(),
                pressed: thumb_hi.clone(),
                disabled: thumb_normal.clone(),
                selected: thumb_hi.clone(),
            }),
            thumb_len: 25.0,
            click_sound: None,
            active_part: None,
            repeat_timer: 0.0,
            thumb_start: (0.0, 0.0),
            track_pad_start: 0.0,
            track_pad_end: 0.0,
            track_cross: None,
            thumb_cross: None,
        };
        let rect = UiRect::new(r.x, r.y, r.w, r.h);
        let policy = ScrollBarPolicy {
            continuous_drag: true,
            repeat_track: false,
        };
        if let Some(node) = tree.find_mut(name) {
            node.rect = rect;
            node.kind = kind;
            node.state_visuals = None;
            node.report_pointer_press = true;
            node.blocks_wheel_while_captured = true;
            node.scrollbar_policy = policy;
        } else {
            let mut node = UiNode::new(u32::MAX - 20 - idx as u32, name, rect, kind);
            node.visible = false;
            node.report_pointer_press = true;
            node.blocks_wheel_while_captured = true;
            node.scrollbar_policy = policy;
            tree.push_root(node);
        }
    }
}

impl IPal4SystemMenuImpl for Pal4SystemMenu {
    fn install(
        &self,
        layout: Option<ComRc<IUiLayoutHandle>>,
        dialog: Option<ComRc<IUiLayoutHandle>>,
    ) {
        let mut art = self.art.borrow_mut();
        art.rows = SaveRows::new(layout.clone(), "ImgDataMask");
        *self.tree.borrow_mut() = layout.as_ref().map(|l| {
            let mut t = build_ui_tree(l);
            attach_page_marker(&mut t, l);
            attach_audio_sliders(&mut t, l);
            attach_save_controls(&mut t, l);
            t
        });
        *self.dialogs.borrow_mut() =
            MenuDialogs::install(dialog, "system").map(|dialogs| dialogs.with_message(45.));
        art.layout = layout;
    }

    fn install_portable(&self, layout: Option<ComRc<IUiLayoutHandle>>) {
        let mut art = self.art.borrow_mut();
        art.portable_rows = SaveRows::new(layout.clone(), "ImgSelectMask");
        *self.portable_tree.borrow_mut() = layout.as_ref().map(|l| {
            let mut t = build_ui_tree(l);
            attach_page_marker(&mut t, l);
            attach_save_controls(&mut t, l);
            t
        });
        art.portable = layout;
    }

    fn reset(&self) {
        let mut state = self.state.borrow_mut();
        *state = State::default();
        self.game.refresh_slots();
        self.set_mode(&mut state, 0);
        self.reset_pointer();
    }

    fn cancel(&self) -> bool {
        let mut state = self.state.borrow_mut();
        if matches!(state.flow, Flow::Waiting(_)) {
            return true;
        }
        if state.dragging >= 0 {
            self.game
                .set_audio_volume(state.dragging == 0, state.drag_origin);
            state.dragging = -1;
            state.audio_dirty = false;
            self.reset_pointer();
            return true;
        }
        if state.flow != Flow::Browsing {
            self.set_flow(&mut state, Flow::Browsing);
            return true;
        }
        false
    }

    fn captures_input(&self) -> bool {
        let state = self.state.borrow();
        state.dragging >= 0 || state.flow != Flow::Browsing
    }

    fn tick(&self) {
        let mut state = self.state.borrow_mut();
        if matches!(state.flow, Flow::Waiting(_)) {
            if !self.game.system_busy() {
                let message = self.game.system_message().to_owned();
                self.game.refresh_slots();
                self.set_flow(&mut state, Flow::Feedback(message));
            }
            return;
        }
        if state.flow != Flow::Browsing {
            if matches!(state.flow, Flow::Feedback(_))
                && (self.input.key_pressed(0) || self.input.key_pressed(44))
            {
                self.set_flow(&mut state, Flow::Browsing);
            }
            return;
        }
        if state.dragging >= 0 {
            return;
        }
        if state.mode == 2 {
            if self.input.key_pressed_or_repeated(40) {
                if state.audio_focus == 1 {
                    Self::highlight(&mut state, 1, false);
                    state.audio_focus = 0;
                    Self::highlight(&mut state, 0, true);
                } else if state.setting_focus >= 0 {
                    let next =
                        self.setting_walk(&state, Self::setting_next(state.setting_focus, 2), 2);
                    if next >= 0 {
                        state.setting_focus = next;
                    } else {
                        state.setting_focus = -1;
                        state.audio_focus = 1;
                        Self::highlight(&mut state, 1, true);
                    }
                }
            }
            if self.input.key_pressed_or_repeated(42) {
                if state.audio_focus == 0 {
                    Self::highlight(&mut state, 0, false);
                    state.audio_focus = 1;
                    Self::highlight(&mut state, 1, true);
                } else if state.audio_focus == 1 {
                    Self::highlight(&mut state, 1, false);
                    state.audio_focus = -1;
                    let next = self.setting_walk(&state, 0, 1);
                    if next >= 0 {
                        state.setting_focus = next;
                    }
                } else if state.setting_focus >= 0 {
                    let next =
                        self.setting_walk(&state, Self::setting_next(state.setting_focus, 3), 3);
                    if next >= 0 {
                        state.setting_focus = next;
                    }
                }
            }
            if self.input.key_pressed_or_repeated(39) || self.input.key_pressed_or_repeated(41) {
                let left = self.input.key_pressed_or_repeated(39);
                if state.audio_focus >= 0 {
                    let music = state.audio_focus == 0;
                    let old = self.game.audio_volume(music);
                    let value = (old + if left { -0.1 } else { 0.1 }).clamp(0., 1.);
                    if value != old
                        && self.game.set_audio_volume(music, value)
                        && !self.game.save_audio_settings()
                    {
                        self.set_flow(
                            &mut state,
                            Flow::Feedback("音量已应用，但设定保存失败。".into()),
                        );
                    }
                } else if state.setting_focus >= 0 {
                    let dir = if left { 0 } else { 1 };
                    let next = self.setting_walk(
                        &state,
                        Self::setting_next(state.setting_focus, dir),
                        dir,
                    );
                    if next >= 0 {
                        state.setting_focus = next;
                    }
                }
            }
            if self.input.key_pressed(44) && state.setting_focus >= 0 {
                let idx = state.setting_focus as usize;
                if let (Some(kind), Some(value)) = (SETTING_KINDS.get(idx), SETTING_VALUES.get(idx))
                {
                    self.game.set_gameplay_setting(*kind, *value);
                }
            }
            return;
        }
        if state.mode > 1 {
            return;
        }
        if self.input.key_pressed(40) || self.input.key_pressed(42) {
            if self.input.key_pressed(40) {
                state.selected = (state.selected - 1).max(0);
            }
            if self.input.key_pressed(42) {
                state.selected = (state.selected + 1).min(9);
            }
            state.first = state.first.min(state.selected).max(state.selected - 3);
        }
        if self.input.key_pressed(39) {
            Self::change_page(&mut state, -1);
        }
        if self.input.key_pressed(41) {
            Self::change_page(&mut state, 1);
        }
        if self.input.key_pressed(0) || self.input.key_pressed(44) {
            self.choose_slot(&mut state);
        }
    }

    fn paint(
        &self,
        ui: ComRc<IUiHost>,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        down: bool,
        press: bool,
        release: bool,
    ) {
        let command = self.paint_screen(
            MenuFrameContext {
                ui: &ui,
                origin: [ox, oy],
                scale,
                pointer: UiPointer {
                    x,
                    y,
                    down,
                    clicked: press,
                    released: release,
                    wheel: ui.mouse_wheel(),
                    ..UiPointer::default()
                },
                clock: 0.,
            },
            #[cfg(feature = "agent")]
            None,
        );
        self.commit(command);
    }
}

impl Pal4SystemMenu {
    pub(super) fn paint_in_menu(
        &self,
        frame: MenuFrameContext<'_>,
        modal_pointer: UiPointer,
        #[cfg(feature = "agent")] inspection: Option<&mut InspectionCollector<'_>>,
    ) -> SystemCommand {
        let frame = if self.standalone_save_active() || self.captures_input() {
            frame.with_pointer(modal_pointer)
        } else {
            frame
        };
        self.paint_screen(
            frame,
            #[cfg(feature = "agent")]
            inspection,
        )
    }

    pub(super) fn paint_screen(
        &self,
        frame: MenuFrameContext<'_>,
        #[cfg(feature = "agent")] inspection: Option<&mut InspectionCollector<'_>>,
    ) -> SystemCommand {
        let mut state = self.state.borrow_mut();
        let (page, command) = self.prepare_page(frame, &mut state);
        self.present_page(
            frame,
            &page,
            #[cfg(feature = "agent")]
            &state,
            #[cfg(feature = "agent")]
            inspection,
        );
        command
    }

    fn prepare_page(
        &self,
        frame: MenuFrameContext<'_>,
        state: &mut State,
    ) -> (SystemPage, SystemCommand) {
        let pointer = frame.pointer;
        let art = self.art.borrow();
        let portable = self.standalone_save_active();
        let layout = if portable {
            art.portable.clone()
        } else {
            art.layout.clone()
        };
        let layout = NativeLayout(layout);
        drop(art);
        let (list, list_enabled) = {
            let tree = if portable {
                &self.portable_tree
            } else {
                &self.tree
            };
            tree.borrow()
                .as_ref()
                .and_then(|tree| tree.node(SAVE_LIST))
                .map_or((Rect::default(), false), |node| {
                    let r = node.rect;
                    (
                        Rect {
                            x: r.x,
                            y: r.y,
                            w: r.width,
                            h: r.height,
                        },
                        node.enabled,
                    )
                })
        };
        if list_enabled
            && list.w > 34.
            && list.h > 0.
            && state.flow == Flow::Browsing
            && state.mode < 2
            && list.contains(pointer.x, pointer.y)
        {
            if pointer.wheel > 0. {
                Self::scroll_rows(state, -1);
            } else if pointer.wheel < 0. {
                Self::scroll_rows(state, 1);
            }
        }
        let window = SaveRowWindow {
            bounds: list,
            page: state.page,
            first: state.first,
            selected: state.selected,
        };
        let (labels, rows) = if state.mode < 2 {
            let labels = (0..10)
                .filter_map(|page| Self::page_label(&layout, page, page == state.page, portable))
                .collect();
            (
                labels,
                Some(SaveRows::prepare(&self.game.save_slots(), window)),
            )
        } else if state.mode == 2 {
            let labels = (0..12)
                .filter_map(|i| {
                    let name = format!("StaticInfo{}", i + 1);
                    let r = layout.rect(&name);
                    if r.w <= 0. || r.h <= 0. {
                        return None;
                    }
                    let value = self.game.game_stat_text(i);
                    if value.is_empty() {
                        return None;
                    }
                    Some(SystemLabel {
                        id: PAGE_LABEL + 10 + i as u32,
                        bounds: r,
                        style: NativeCellText::Wrapped,
                        color: std::array::from_fn(|i| layout.color(&name, i as i32)),
                        text: value.to_owned(),
                    })
                })
                .collect();
            (labels, None)
        } else {
            (Vec::new(), None)
        };
        let (controls, events) = layout.0.as_ref().map_or_else(
            || (None, Vec::new()),
            |handle| self.resolve_controls(frame, handle, window, state, portable, &labels),
        );
        let waiting = matches!(state.flow, Flow::Waiting(_));
        let (dialog, command) = if state.flow == Flow::Browsing {
            (None, self.resolve_events(state, portable, pointer, events))
        } else {
            self.prepare_dialog(frame, &state.flow, portable, layout.0.is_some())
        };
        (
            SystemPage {
                portable,
                controls,
                labels,
                rows,
                dialog,
                waiting,
            },
            command,
        )
    }

    fn prepare_dialog(
        &self,
        frame: MenuFrameContext<'_>,
        flow: &Flow,
        portable: bool,
        installed: bool,
    ) -> (Option<SystemDialog>, SystemCommand) {
        let (prompt, text) = match flow {
            Flow::Confirm(Confirmation::Save(slot)) if portable => (
                Some("确定要"),
                if self.game.slot_state(*slot) == 0 {
                    "储存进度"
                } else {
                    "覆盖这个进度"
                },
            ),
            Flow::Confirm(Confirmation::Title) => (Some("确定要返回"), "标题界面"),
            Flow::Confirm(Confirmation::Save(_)) => (None, "覆盖此存档？"),
            Flow::Confirm(Confirmation::Load(_)) => (None, "读取存档？\n未保存的进度将丢失。"),
            Flow::Feedback(text) => (None, text.as_str()),
            _ => return (None, SystemCommand::default()),
        };
        let [dx, dy] = if *flow == Flow::Confirm(Confirmation::Title) {
            [240., 240.]
        } else {
            [263.5, 230.]
        };
        let buttons = if matches!(flow, Flow::Feedback(_)) {
            DialogButtons::Ok
        } else {
            DialogButtons::YesNo
        };
        let (controls, result) =
            if installed && let Some(dialogs) = self.dialogs.borrow_mut().as_mut() {
                let [ox, oy] = frame.origin;
                let (controls, result) = dialogs.get_mut(buttons).resolve_pointer(
                    frame.ui,
                    [ox + dx * frame.scale, oy + dy * frame.scale],
                    frame.scale,
                    frame.screen_pointer(),
                );
                (Some(controls), result)
            } else {
                (None, None)
            };
        let action = match (result, flow) {
            (Some(DialogResult::Yes), Flow::Confirm(confirmation)) => {
                Some(SystemAction::Submit(*confirmation))
            }
            (Some(DialogResult::No | DialogResult::Ok), _) => Some(SystemAction::Dismiss),
            _ => None,
        };
        (
            Some(SystemDialog {
                buttons,
                controls,
                bounds: Rect {
                    x: dx + 22.,
                    y: dy + 18.,
                    w: 232.,
                    h: 45.,
                },
                prompt,
                text: text.to_owned(),
            }),
            SystemCommand {
                action,
                save_audio: false,
            },
        )
    }

    fn present_page(
        &self,
        frame: MenuFrameContext<'_>,
        page: &SystemPage,
        #[cfg(feature = "agent")] state: &State,
        #[cfg(feature = "agent")] mut inspection: Option<&mut InspectionCollector<'_>>,
    ) {
        let tree = if page.portable {
            &self.portable_tree
        } else {
            &self.tree
        };
        if let (Some(tree), Some(controls)) = (tree.borrow().as_ref(), page.controls.as_ref()) {
            #[cfg(feature = "agent")]
            if let Some(inspection) = inspection.as_deref_mut() {
                let mut nodes = tree.inspect_frame(controls);
                if state.flow != Flow::Browsing {
                    for node in &mut nodes {
                        if node.interactive {
                            node.enabled = false;
                        }
                    }
                }
                inspection.add_screen_layer("system", &nodes, BoundsSpace::Screen);
                inspection.set_system_details(Self::inspect_state(tree, state, page.portable));
            }
            let art = self.art.borrow();
            let artwork = if page.portable {
                &art.portable_rows
            } else {
                &art.rows
            };
            tree.paint_frame_with(frame.ui, controls, &|_, ctx| {
                let painter = NativePainter::for_node(frame.ui, ctx);
                let [w, h] = ctx.logical_size;
                let bounds = Rect {
                    w,
                    h,
                    ..Rect::default()
                };
                match ctx.id {
                    SAVE_LIST => {
                        if let Some(rows) = &page.rows {
                            artwork.paint_node(painter, rows);
                        }
                    }
                    SAVE_ARROWS => artwork.paint_arrows(painter, bounds),
                    MODAL_SHADE => paint_modal_shade(frame.ui, ctx),
                    WAITING_LABEL => painter.wrapped_label(
                        bounds,
                        1,
                        [0.08, 0.08, 0.08, 1.],
                        "正在处理，请稍候……",
                    ),
                    id => {
                        if let Some(label) = page.labels.iter().find(|label| label.id == id) {
                            painter.cell_label(bounds, label.style, label.color, &label.text);
                        }
                    }
                }
            });
        }
        let painter = frame.painter();
        #[cfg(feature = "agent")]
        if (page.dialog.is_some() || page.waiting)
            && let Some(inspection) = inspection.as_deref_mut()
        {
            inspection.mark_modal_layer("system_dialog");
        }
        if let Some(dialog) = &page.dialog {
            #[cfg(feature = "agent")]
            let mut nodes = inspection.is_some().then(Vec::new);
            if let (Some(dialogs), Some(controls)) =
                (self.dialogs.borrow().as_ref(), dialog.controls.as_ref())
            {
                dialogs.get(dialog.buttons).present_message(
                    frame.ui,
                    controls,
                    dialog.prompt,
                    &dialog.text,
                    #[cfg(feature = "agent")]
                    nodes.as_mut(),
                    #[cfg(not(feature = "agent"))]
                    None,
                );
            } else if let Some(prompt) = dialog.prompt {
                confirmation_text(painter, dialog.bounds, prompt, &dialog.text);
            } else {
                painter.wrapped_label(dialog.bounds, 0, [1.; 4], &dialog.text);
            }
            #[cfg(feature = "agent")]
            if let (Some(inspection), Some(nodes)) = (inspection, nodes) {
                inspection.add_layer("system_dialog", &nodes, BoundsSpace::Screen);
            }
        } else if page.waiting && page.controls.is_none() {
            painter.wrapped_label(
                Rect {
                    x: 290.,
                    y: 70.,
                    w: 300.,
                    h: 30.,
                },
                1,
                [0.08, 0.08, 0.08, 1.],
                "正在处理，请稍候……",
            );
        }
    }

    fn scroll_rows(state: &mut State, direction: i32) {
        state.first = (state.first + direction).clamp(0, 6);
    }

    fn resolve_events(
        &self,
        state: &mut State,
        portable: bool,
        pointer: UiPointer,
        events: Vec<UiEvent>,
    ) -> SystemCommand {
        let settings = state.mode == 2 && !portable;
        let prefix = if portable { "BtnLoad" } else { "BtnData" };
        let mut command = SystemCommand::default();
        for event in events {
            match event {
                UiEvent::Clicked { id, name, .. } if pointer.released => {
                    if portable && name == "BtnClose" {
                        return SystemCommand {
                            action: Some(SystemAction::Close),
                            save_audio: false,
                        };
                    }
                    if !portable && let Some(i) = BUTTONS.iter().position(|button| *button == name)
                    {
                        return SystemCommand {
                            action: Some(SystemAction::Mode(i as i32)),
                            save_audio: false,
                        };
                    }
                    if settings
                        && state.dragging < 0
                        && let Some(i) = SETTING_NAMES.iter().position(|n| *n == name)
                    {
                        command.action = Some(SystemAction::Setting(i));
                    } else if state.mode < 2 {
                        if (SLOT_ROW..SLOT_ARROW).contains(&id) {
                            command.action =
                                Some(SystemAction::Row(state.first + (id - SLOT_ROW) as i32));
                        } else if (SLOT_ARROW..SLOT_ARROW + 2).contains(&id) {
                            command.action =
                                Some(SystemAction::Scroll(if id == SLOT_ARROW { -1 } else { 1 }));
                        } else if let Some(page) = name
                            .strip_prefix(prefix)
                            .and_then(|s| s.parse::<i32>().ok())
                            .filter(|page| (0..10).contains(page))
                        {
                            command.action = Some(SystemAction::Page(page));
                        }
                    }
                }
                UiEvent::Pressed { name, .. } if settings => {
                    if let Some(index) = AUDIO_NAMES.iter().position(|slider| *slider == name) {
                        state.dragging = index as i32;
                        state.drag_origin = self.game.audio_volume(index == 0);
                    }
                }
                UiEvent::ScrollChanged { name, value, .. } if settings => {
                    // Preview the resolved gain now; only persistence waits for presentation.
                    if let Some(index) = AUDIO_NAMES.iter().position(|slider| *slider == name)
                        && self
                            .game
                            .set_audio_volume(index == 0, (value / 100.).clamp(0., 1.))
                    {
                        if pointer.down {
                            state.audio_dirty = true;
                        } else {
                            command.save_audio = true;
                        }
                    }
                }
                _ => {}
            }
        }
        if !pointer.down && state.dragging >= 0 {
            state.dragging = -1;
            command.save_audio |= std::mem::take(&mut state.audio_dirty);
        }
        command
    }

    pub(super) fn commit(&self, command: SystemCommand) {
        let mut state = self.state.borrow_mut();
        match command.action {
            Some(SystemAction::Close) => self.game.close(),
            Some(SystemAction::Mode(mode)) => self.set_mode(&mut state, mode),
            Some(SystemAction::Setting(i)) => {
                self.game
                    .set_gameplay_setting(SETTING_KINDS[i], SETTING_VALUES[i]);
            }
            Some(SystemAction::Row(row)) if state.selected == row => self.choose_slot(&mut state),
            Some(SystemAction::Row(row)) => state.selected = row,
            Some(SystemAction::Scroll(direction)) => Self::scroll_rows(&mut state, direction),
            Some(SystemAction::Page(page)) => {
                state.page = page;
                state.selected = 0;
                state.first = 0;
            }
            Some(SystemAction::Submit(confirmation))
                if state.flow == Flow::Confirm(confirmation) =>
            {
                self.submit(&mut state, confirmation);
            }
            Some(SystemAction::Dismiss)
                if matches!(state.flow, Flow::Confirm(_) | Flow::Feedback(_)) =>
            {
                self.set_flow(&mut state, Flow::Browsing);
            }
            _ => {}
        }
        if command.save_audio && !self.game.save_audio_settings() {
            self.set_flow(
                &mut state,
                Flow::Feedback("音量已应用，但设定保存失败。".into()),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

    use radiance::input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge};
    use radiance_scripting::services::InputService;

    use super::super::{
        gameplay::{CharacterStats, GameplayCatalog, LevelDefinition, RoleDefinition},
        menu_state::Pal4MenuState,
        session::Pal4Session,
    };
    use super::*;

    struct NoInput;
    impl InputEngine for NoInput {
        fn get_key_state(&self, _: Key) -> KeyState {
            KeyState::default()
        }
        fn get_axis_state(&self, _: Axis) -> AxisState {
            AxisState::default()
        }
    }

    fn setup() -> (
        ComRc<IPal4SystemMenu>,
        Rc<RefCell<SyntheticInputBridge>>,
        Rc<RefCell<Pal4Session>>,
    ) {
        let mut catalog = GameplayCatalog::default();
        let stats = CharacterStats {
            integers: BTreeMap::from([("CA_MAX_HP".into(), 100), ("CA_MAX_MP".into(), 20)]),
            ..Default::default()
        };
        for role in 0..4 {
            catalog.roles.insert(
                role,
                RoleDefinition {
                    id: role as i32 + 1001,
                    name: format!("Role {role}"),
                    model: String::new(),
                    physical_atk_target: 0,
                    physical_atk_range: 0,
                    stats: stats.clone(),
                },
            );
            catalog.levels.insert(
                (role, 1),
                LevelDefinition {
                    experience: 54,
                    stats: stats.clone(),
                },
            );
        }
        let session = Rc::new(RefCell::new(Pal4Session::from_state(
            super::super::states::persistent_state::Pal4PersistentState::new(format!(
                "OpenPAL4-system-menu-test-{}",
                std::process::id()
            )),
        )));
        session
            .borrow_mut()
            .install_catalog(Rc::new(catalog))
            .unwrap();
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(NoInput),
        ))));
        let game = Pal4MenuState::create(session.clone());
        (
            Pal4SystemMenu::create(game, InputService::create(input.clone())),
            input,
            session,
        )
    }

    #[test]
    fn native_system_menu_navigation_and_modal_cancellation() {
        let (menu, input, _) = setup();
        menu.reset();
        let panel = menu.inner::<Pal4SystemMenu>();
        input.borrow().tap(Key::Down);
        menu.tick();
        assert_eq!(panel.state.borrow().selected, 1);
        input.borrow().end_frame();
        input.borrow().tap(Key::Right);
        menu.tick();
        assert_eq!(panel.state.borrow().page, 1);
        assert_eq!(panel.state.borrow().selected, 0);
        panel.set_mode(&mut panel.state.borrow_mut(), 3);
        assert!(menu.captures_input());
        assert!(menu.cancel());
        assert!(!menu.captures_input());
        assert!(!menu.cancel());
    }

    #[test]
    fn native_system_menu_audio_focus_and_setting_graph() {
        let (menu, input, _) = setup();
        let panel = menu.inner::<Pal4SystemMenu>();
        panel.set_mode(&mut panel.state.borrow_mut(), 2);
        assert!(panel.state.borrow().music_highlight);
        input.borrow().tap(Key::Down);
        menu.tick();
        assert_eq!(panel.state.borrow().audio_focus, 1);
        assert!(panel.state.borrow().sound_highlight);
        input.borrow().end_frame();
        input.borrow().tap(Key::Up);
        menu.tick();
        assert_eq!(panel.state.borrow().audio_focus, 0);
        assert_eq!(Pal4SystemMenu::setting_next(9, 2), 7);
        assert_eq!(Pal4SystemMenu::setting_next(9, 1), -1);
    }

    #[test]
    #[ignore = "requires original PAL4 system assets; set PAL4_ASSET_ROOT"]
    fn shipped_system_routes_save_rows_audio_and_confirmation_lifecycle() {
        for (fitted, scale) in super::super::native_ui::acceptance_viewports() {
            shipped_system_save_audio_and_confirmations(fitted, scale);
        }
    }

    fn shipped_system_save_audio_and_confirmations(fitted: Rect, scale: f32) {
        use radiance_scripting::services::{
            texture_cache::ImguiTextureCache,
            ui_host_recording::{RecordingUiHost, UiCall},
        };

        use super::super::{common_dialog, object_blend::tests::Factory, session::SystemAction};
        use crate::loaders::cegui::ui_layout_handle::UiLayoutHandle;

        let (menu, input, session) = setup();
        session.borrow_mut().set_menu_host_available(true);
        assert!(session.borrow_mut().request_menu(6, false));
        let vfs = packfs::init_virtual_fs(std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            Factory::default(),
        ))));
        let layout = |path| Some(UiLayoutHandle::try_create(&vfs, path, cache.clone()).unwrap());
        menu.install(
            layout("/gamedata/ui/layouts/SystemSetting.xml"),
            layout(common_dialog::LAYOUT),
        );
        menu.install_portable(layout("/gamedata/ui/layouts/savewindow.xml"));
        let panel = menu.inner::<Pal4SystemMenu>();
        panel.game.inner::<Pal4MenuState>().set_available(true);
        let (recording, ui) = RecordingUiHost::create();
        let release_deferred = |[x, y]: [f32; 2]| {
            panel.paint_screen(
                MenuFrameContext {
                    ui: &ui,
                    origin: [fitted.x, fitted.y],
                    scale,
                    pointer: UiPointer {
                        x,
                        y,
                        released: true,
                        ..UiPointer::default()
                    },
                    clock: 0.,
                },
                #[cfg(feature = "agent")]
                None,
            )
        };
        let frame = |[x, y]: [f32; 2], down, press, release| {
            panel.paint(
                ui.clone(),
                fitted.x,
                fitted.y,
                scale,
                x,
                y,
                down,
                press,
                release,
            );
        };
        let button = |name, origin: [f32; 2]| {
            let rect = panel
                .dialogs
                .borrow()
                .as_ref()
                .unwrap()
                .button_rect(name, origin, 1.)
                .unwrap();
            [rect.x + rect.width / 2., rect.y + rect.height / 2.]
        };
        let yes = button("BtYes", [240., 240.]);
        let no = button("BtNo", [240., 240.]);
        let ok = button("BtOk", [263.5, 230.]);
        let click = |pos| {
            frame(pos, true, true, false);
            frame(pos, false, false, true);
        };
        let center = |rect: Rect| {
            assert!(rect.w > 0. && rect.h > 0.);
            [rect.x + rect.w / 2., rect.y + rect.h / 2.]
        };
        let settings = NativeLayout(panel.art.borrow().layout.clone());

        let list = settings.rect("List");
        let move_list = |y| {
            panel
                .tree
                .borrow_mut()
                .as_mut()
                .unwrap()
                .node_mut(SAVE_LIST)
                .unwrap()
                .rect
                .y = y;
        };
        let stock_row = center(SaveRows::row(list, 0));
        let moved = Rect {
            y: list.y + list.h,
            ..list
        };
        move_list(moved.y);
        recording.set_mouse_wheel(-1.);
        frame(stock_row, false, false, false);
        recording.set_mouse_wheel(0.);
        assert_eq!(panel.state.borrow().first, 0);

        let row = center(SaveRows::row(moved, 0));
        frame(row, true, true, false);
        recording.set_mouse_wheel(-1.);
        frame(row, false, false, true);
        recording.set_mouse_wheel(0.);
        assert_eq!(panel.state.borrow().first, 1);
        assert_eq!(
            panel.state.borrow().selected,
            0,
            "a rebound row must reject the old release"
        );
        assert_eq!(session.borrow().take_system_action(), None);
        click(row);
        assert_eq!(panel.state.borrow().selected, 1);
        click(center(SaveRows::arrow(moved, 1)));
        assert_eq!(panel.state.borrow().first, 2);
        move_list(list.y);
        let row = stock_row;

        click(center(settings.rect("BtnLoadData")));
        click(row);
        assert_eq!(
            panel.state.borrow().flow,
            Flow::Feedback("该存档无法读取。".into())
        );
        assert_eq!(session.borrow().take_system_action(), None);
        click(ok);

        panel
            .game
            .inner::<Pal4MenuState>()
            .install_test_save_slots(Pal4SaveSlots::with_readable_slot(1));
        click(row);
        assert_eq!(
            panel.state.borrow().flow,
            Flow::Confirm(Confirmation::Load(1))
        );
        click(button("BtNo", [263.5, 230.]));
        assert_eq!(panel.state.borrow().flow, Flow::Browsing);
        assert_eq!(session.borrow().take_system_action(), None);
        click(row);
        let load = button("BtYes", [263.5, 230.]);
        frame(load, true, true, false);
        recording.calls.borrow_mut().clear();
        let command = release_deferred(load);
        assert_eq!(
            panel.state.borrow().flow,
            Flow::Confirm(Confirmation::Load(1))
        );
        assert!(!session.borrow().system_busy());
        assert!(recording.calls.borrow().iter().any(|call| matches!(
            call, UiCall::TextAt { s, .. } if s.starts_with("读取存档？")
        )));
        panel.commit(command);
        assert_eq!(
            panel.state.borrow().flow,
            Flow::Waiting(Confirmation::Load(1))
        );
        assert_eq!(
            session.borrow().take_system_action(),
            Some(SystemAction::Load(1))
        );
        session
            .borrow_mut()
            .finish_system_action("Load failed.".into());
        menu.tick();
        assert_eq!(
            panel.state.borrow().flow,
            Flow::Feedback("Load failed.".into())
        );
        click(ok);

        click(center(settings.rect("BtnSystemSetting")));
        assert_eq!(panel.state.borrow().mode, 2);
        panel.game.set_gameplay_setting(1, 0);
        let option = center(settings.rect("BtnSeq2"));
        frame(option, true, true, false);
        assert_eq!(panel.game.gameplay_setting(1), 0);
        let command = release_deferred(option);
        assert_eq!(panel.game.gameplay_setting(1), 0);
        panel.commit(command);
        assert_eq!(panel.game.gameplay_setting(1), 1);
        let volume = panel.game.audio_volume(true);
        let slider = settings.rect(AUDIO_NAMES[0]);
        let start = [slider.x + 2., slider.y + slider.h / 2.];
        frame(start, true, true, false);
        assert!(menu.captures_input());
        assert_ne!(panel.game.audio_volume(true), volume);
        assert!(menu.cancel());
        frame([slider.x + slider.w / 2., start[1]], false, false, true);
        assert_eq!(panel.game.audio_volume(true), volume);
        assert_eq!(panel.state.borrow().flow, Flow::Browsing);

        let check_volume = |expected: f32| {
            let actual = panel.game.audio_volume(true);
            assert!(
                (actual - expected).abs() < 0.000002,
                "{actual} != {expected}"
            );
        };
        panel.game.set_audio_volume(true, 0.5);
        let travel = slider.w - 25.;
        let grab = slider.x + travel / 2. + 8.;
        let sound = center(settings.rect(AUDIO_NAMES[1]));
        panel.game.set_audio_volume(false, 0.5);
        frame([grab, start[1]], true, true, false);
        recording.set_mouse_wheel(6.);
        frame(sound, true, false, false);
        assert_eq!(panel.game.audio_volume(false), 0.5);
        assert!(menu.cancel());
        check_volume(0.5);
        recording.set_mouse_wheel(0.);
        frame(sound, false, false, true);

        frame([grab, start[1]], true, true, false);
        check_volume(0.5);
        frame([grab + travel * 0.1, start[1]], true, false, false);
        check_volume(0.6);
        let command = release_deferred([grab + travel * 0.2, slider.y + slider.h + 10.]);
        check_volume(0.7);
        assert_eq!(panel.state.borrow().flow, Flow::Browsing);
        panel.commit(command);
        assert!(matches!(panel.state.borrow().flow, Flow::Feedback(_)));
        assert!(menu.cancel());

        panel.game.set_audio_volume(true, 0.5);
        frame([grab, start[1]], true, true, false);
        recording.set_mouse_wheel(6.);
        frame(sound, false, false, true);
        assert_eq!(panel.game.audio_volume(false), 0.5);
        if matches!(panel.state.borrow().flow, Flow::Feedback(_)) {
            assert!(menu.cancel());
        }
        frame(sound, false, false, false);
        assert!((panel.game.audio_volume(false) - 0.56).abs() < 0.000002);
        assert!(menu.cancel());

        panel.game.set_audio_volume(true, 0.5);
        for (wheel, expected) in [(2.5, 0.525), (-0.5, 0.52)] {
            recording.set_mouse_wheel(wheel);
            frame(start, false, false, false);
            check_volume(expected);
            assert!(menu.cancel());
        }
        recording.set_mouse_wheel(0.);

        let exit = center(settings.rect("BtnExit"));
        frame(exit, true, true, false);
        recording.calls.borrow_mut().clear();
        frame(exit, false, false, true);
        assert!(!recording.calls.borrow().iter().any(|call| matches!(
            call, UiCall::TextAt { s, .. } if s == "标题界面"
        )));
        input.borrow().tap(Key::Enter);
        menu.tick();
        input.borrow().end_frame();
        assert_eq!(
            panel.state.borrow().flow,
            Flow::Confirm(Confirmation::Title)
        );
        click(no);
        assert!(!menu.captures_input());
        assert_eq!(session.borrow().take_system_action(), None);

        panel.set_mode(&mut panel.state.borrow_mut(), 3);
        frame(yes, true, true, false);
        assert!(menu.cancel());
        panel.set_mode(&mut panel.state.borrow_mut(), 3);
        frame(yes, false, false, true);
        assert_eq!(session.borrow().take_system_action(), None);
        click(yes);
        assert_eq!(
            session.borrow().take_system_action(),
            Some(SystemAction::Title)
        );
        assert!(menu.cancel(), "waiting remains input-exclusive");
        click(yes);
        assert_eq!(session.borrow().take_system_action(), None);

        session.borrow_mut().finish_system_action("Done.".into());
        menu.tick();
        assert_eq!(panel.state.borrow().flow, Flow::Feedback("Done.".into()));
        frame(ok, false, false, true);
        assert_eq!(panel.state.borrow().flow, Flow::Feedback("Done.".into()));
        click(ok);
        assert!(!menu.captures_input());
        assert_eq!(session.borrow().take_system_action(), None);

        panel.game.close();
        {
            let mut session = session.borrow_mut();
            session.state_mut().set_player_locked(false);
            session.advance_menu_input_frame();
            session.advance_menu_input_frame();
        }
        assert!(session.borrow().request_field_save());
        menu.reset();
        let standalone = NativeLayout(panel.art.borrow().portable.clone());
        let row = center(SaveRows::row(standalone.rect("List"), 0));
        click(row);
        let slot = 1 + 10 * panel.state.borrow().page;
        assert_eq!(
            panel.state.borrow().flow,
            Flow::Confirm(Confirmation::Save(slot))
        );
        assert_eq!(session.borrow().take_system_action(), None);
        input.borrow().tap(Key::Right);
        menu.tick();
        input.borrow().end_frame();
        assert_eq!(panel.state.borrow().page, (slot - 1) / 10);
        let yes = button("BtYes", [263.5, 230.]);
        click(yes);
        assert_eq!(
            session.borrow().take_system_action(),
            Some(SystemAction::Save(slot))
        );
    }
}
