use std::cell::RefCell;

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiEvent, UiPointer, UiTree},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{build_ui_tree, set_node_sprite};

use super::{
    comdef::{IPal4MenuState, IPal4SystemMenu, IPal4SystemMenuImpl},
    native_ui::{NativeLayout, Rect, SaveRows, Sprite},
    ui_action::ui_action,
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

struct State {
    mode: i32,
    page: i32,
    selected: i32,
    first: i32,
    modal: i32,
    held: i32,
    dragging: i32,
    drag_origin: f32,
    thumb_drag: bool,
    drag_offset: f32,
    audio_focus: i32,
    setting_focus: i32,
    music_highlight: bool,
    sound_highlight: bool,
    audio_hover: i32,
    audio_x: f32,
    audio_y: f32,
    waiting: bool,
    feedback: String,
}

impl Default for State {
    fn default() -> Self {
        Self {
            mode: 0,
            page: 0,
            selected: 0,
            first: 0,
            modal: -1,
            held: -1,
            dragging: -1,
            drag_origin: 0.,
            thumb_drag: false,
            drag_offset: 0.,
            audio_focus: 0,
            setting_focus: -1,
            music_highlight: false,
            sound_highlight: false,
            audio_hover: -1,
            audio_x: 0.,
            audio_y: 0.,
            waiting: false,
            feedback: String::new(),
        }
    }
}

struct Artwork {
    layout: Option<ComRc<IUiLayoutHandle>>,
    dialog: Option<ComRc<IUiLayoutHandle>>,
    portable: Option<ComRc<IUiLayoutHandle>>,
    panels: Vec<Sprite>,
    buttons: Vec<Sprite>,
    thumb: Sprite,
    thumb_highlight: Sprite,
    marker: Sprite,
    portable_marker: Sprite,
    rows: SaveRows,
    portable_rows: SaveRows,
}

impl Default for Artwork {
    fn default() -> Self {
        Self {
            layout: None,
            dialog: None,
            portable: None,
            panels: Vec::new(),
            buttons: Vec::new(),
            thumb: Sprite::default(),
            thumb_highlight: Sprite::default(),
            marker: Sprite::default(),
            portable_marker: Sprite::default(),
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
    dialog_tree: RefCell<Option<UiTree>>,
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
            dialog_tree: RefCell::new(None),
            portable_tree: RefCell::new(None),
            state: RefCell::new(State::default()),
        })
    }

    fn set_mode(&self, state: &mut State, mode: i32) {
        state.mode = mode;
        state.setting_focus = -1;
        if mode == 2 {
            state.audio_focus = 0;
            state.music_highlight = true;
            state.sound_highlight = false;
            state.audio_hover = -1;
        }
        if mode == 3 {
            state.modal = 2;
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

    fn change_page(state: &mut State, direction: i32) {
        state.page = (state.page + direction).clamp(0, 9);
        state.selected = 0;
        state.first = 0;
        state.held = -1;
    }

    fn submit(&self, state: &mut State, action: i32) {
        if self
            .game
            .system_action(action, state.page * 10 + state.selected + 1)
        {
            state.waiting = true;
            state.modal = -1;
            state.feedback.clear();
        } else {
            state.feedback = "当前无法操作。".into();
            state.modal = 4;
        }
        state.held = -1;
    }

    fn choose_slot(&self, state: &mut State) {
        if state.waiting || state.mode > 1 {
            return;
        }
        let status = self.game.slot_state(state.page * 10 + state.selected + 1);
        if state.mode == 1 {
            if status == 1 {
                state.modal = 1;
            } else {
                state.feedback = "该存档无法读取。".into();
                state.modal = 4;
            }
        } else if status == 0 && !self.standalone_save_active() {
            self.submit(state, 0);
        } else {
            state.modal = 0;
        }
        state.held = -1;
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

    fn hit(
        state: &mut State,
        key: i32,
        rect: Rect,
        x: f32,
        y: f32,
        press: bool,
        release: bool,
    ) -> bool {
        if press && rect.contains(x, y) {
            state.held = key;
        }
        release && state.held == key && rect.contains(x, y)
    }

    fn draw(
        &self,
        ui: &ComRc<IUiHost>,
        layout: &ComRc<IUiLayoutHandle>,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        down: bool,
        press: bool,
        release: bool,
        modal: bool,
        state: &State,
    ) -> Vec<UiEvent> {
        let mut tree_guard = if modal {
            self.dialog_tree.borrow_mut()
        } else if self.standalone_save_active() {
            self.portable_tree.borrow_mut()
        } else {
            self.tree.borrow_mut()
        };
        let Some(tree) = tree_guard.as_mut() else {
            return Vec::new();
        };
        let interactive = !state.waiting && (modal || state.modal < 0);
        for node in tree.roots_mut() {
            let id = node.id as i32;
            node.visible = if modal {
                ["BtYes", "BtNo", "BtOk"].contains(&node.name.as_str())
                    && (node.name == "BtOk") == (state.modal == 4)
            } else {
                self.standalone_save_active() || self.visible(layout, id, state)
            };
            let sel = !modal
                && !self.standalone_save_active()
                && self.setting_selected(state, &node.name);
            let focused = interactive
                && !modal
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
            UiPointer {
                x: ox + x * scale,
                y: oy + y * scale,
                down,
                clicked: press,
                released: release,
                ..UiPointer::default()
            }
        } else {
            UiPointer::disabled()
        };
        tree.render(ui, [ox, oy], scale, pointer)
    }

    fn text(
        ui: &ComRc<IUiHost>,
        rect: Rect,
        value: &str,
        ox: f32,
        oy: f32,
        scale: f32,
        white: bool,
    ) {
        if rect.w <= 0. || rect.h <= 0. {
            return;
        }
        let ui = ui.clone();
        let value = value.to_owned();
        let paint_ui = ui.clone();
        ui.clip_rect(
            ox + rect.x * scale,
            oy + rect.y * scale,
            ox + (rect.x + rect.w) * scale,
            oy + (rect.y + rect.h) * scale,
            ui_action(move || {
                let color = if white { 1. } else { 0.08 };
                paint_ui.text_at_native(
                    if white { 0 } else { 1 },
                    ox + rect.x * scale,
                    oy + rect.y * scale,
                    13. * scale,
                    rect.w * scale,
                    0.,
                    color,
                    color,
                    color,
                    1.,
                    &value,
                );
            }),
        );
    }

    fn page_text(
        &self,
        ui: &ComRc<IUiHost>,
        page: i32,
        ox: f32,
        oy: f32,
        scale: f32,
        state: &State,
    ) {
        let art = self.art.borrow();
        let portable = self.standalone_save_active();
        let art = NativeLayout(if portable {
            art.portable.clone()
        } else {
            art.layout.clone()
        });
        let name = format!("{}{}", if portable { "BtnLoad" } else { "BtnData" }, page);
        let button = art.rect(&name);
        let selected = page == state.page;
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
            return;
        }
        let authored = art.property(&name, "Text");
        let value = if authored.is_empty() {
            format!("{}~{}", page * 10 + 1, page * 10 + 10)
        } else {
            authored
        };
        let color = if selected { label_name } else { &name };
        let left = ox + r.x * scale;
        let top = oy + r.y * scale;
        let right = ox + (r.x + r.w) * scale;
        let bottom = oy + (r.y + r.h) * scale;
        let size = 13. * scale;
        let x = if selected && portable {
            ui.pixel_aligned_native(left)
        } else {
            ui.pixel_aligned_native(
                (ui.pixel_aligned_native(left) + ui.pixel_aligned_native(right)
                    - ui.text_width_native(1, size, &value))
                    / 2.,
            )
        };
        let y =
            top + ui.pixel_aligned_native((r.h * scale - ui.text_line_height_native(1, size)) / 2.);
        let colors = [
            art.color(color, 0),
            art.color(color, 1),
            art.color(color, 2),
            art.color(color, 3),
        ];
        let paint_ui = ui.clone();
        ui.clip_rect(
            left,
            top,
            right,
            bottom,
            ui_action(move || {
                paint_ui.text_at_native(
                    1, x, y, size, 0., 0., colors[0], colors[1], colors[2], colors[3], &value,
                )
            }),
        );
    }

    fn panel(&self, ui: &ComRc<IUiHost>, r: Rect, part: usize, ox: f32, oy: f32, scale: f32) {
        let art = self.art.borrow();
        if art.panels.len() != 18 {
            return;
        }
        let edge = if part == 0 { 17. } else { 13. };
        let xs = [r.x, r.x + edge, r.x + r.w - edge, r.x + r.w];
        let ys = [r.y, r.y + edge, r.y + r.h - edge, r.y + r.h];
        let order = [0, 1, 2, 7, 8, 3, 6, 5, 4];
        for (i, index) in order.iter().enumerate() {
            let x = i % 3;
            let y = i / 3;
            art.panels[part * 9 + index].draw(
                ui,
                Rect {
                    x: xs[x],
                    y: ys[y],
                    w: xs[x + 1] - xs[x],
                    h: ys[y + 1] - ys[y],
                },
                ox,
                oy,
                scale,
            );
        }
    }

    fn confirmation(
        ui: &ComRc<IUiHost>,
        r: Rect,
        prefix: &str,
        name: &str,
        ox: f32,
        oy: f32,
        scale: f32,
    ) {
        super::native_ui::confirmation_text(ui, r, prefix, name, ox, oy, scale);
    }
}

fn audio_thumb(slider: Rect, value: f32) -> Rect {
    Rect {
        x: slider.x + value * (slider.w - 25.).max(0.),
        y: slider.y,
        w: 25.,
        h: slider.h,
    }
}

impl IPal4SystemMenuImpl for Pal4SystemMenu {
    fn install(
        &self,
        layout: Option<ComRc<IUiLayoutHandle>>,
        dialog: Option<ComRc<IUiLayoutHandle>>,
    ) {
        let mut art = self.art.borrow_mut();
        let main = NativeLayout(layout.clone());
        let dialog_art = NativeLayout(dialog.clone());
        art.panels.clear();
        for part in 0..2 {
            for i in 0..9 {
                let prefix = if part == 0 {
                    "wentikuang"
                } else {
                    "wentikuangb"
                };
                art.panels
                    .push(dialog_art.sprite("duihuakuang0", &format!("{prefix}{}", i + 1)));
            }
        }
        art.buttons = (0..3)
            .map(|i| dialog_art.sprite("duihuakuang0", &format!("wentikuanganniu{}b", i + 1)))
            .collect();
        art.thumb = main.sprite("gy0", "huakuai");
        art.thumb_highlight = main.sprite("gy0", "huakuai2");
        art.marker = main.sprite("jingquedianji0", "huali");
        art.rows = SaveRows::new(layout.clone(), "ImgDataMask");
        *self.tree.borrow_mut() = layout.as_ref().map(build_ui_tree);
        *self.dialog_tree.borrow_mut() = dialog.as_ref().map(build_ui_tree);
        art.layout = layout;
        art.dialog = dialog;
    }

    fn install_portable(&self, layout: Option<ComRc<IUiLayoutHandle>>) {
        let mut art = self.art.borrow_mut();
        let portable = NativeLayout(layout.clone());
        art.portable_marker = portable.sprite("jingquedianji0", "huali");
        art.portable_rows = SaveRows::new(layout.clone(), "ImgSelectMask");
        *self.portable_tree.borrow_mut() = layout.as_ref().map(build_ui_tree);
        art.portable = layout;
    }

    fn reset(&self) {
        let mut state = self.state.borrow_mut();
        *state = State::default();
        self.game.refresh_slots();
        self.set_mode(&mut state, 0);
        if let Some(tree) = self.tree.borrow_mut().as_mut() {
            tree.reset_pointer();
        }
        if let Some(tree) = self.portable_tree.borrow_mut().as_mut() {
            tree.reset_pointer();
        }
        if let Some(tree) = self.dialog_tree.borrow_mut().as_mut() {
            tree.reset_pointer();
        }
    }

    fn cancel(&self) -> bool {
        let mut state = self.state.borrow_mut();
        if state.waiting {
            return true;
        }
        if state.dragging >= 0 {
            self.game
                .set_audio_volume(state.dragging == 0, state.drag_origin);
            state.dragging = -1;
            state.thumb_drag = false;
            return true;
        }
        if state.modal >= 0 {
            state.modal = -1;
            state.held = -1;
            return true;
        }
        false
    }

    fn captures_input(&self) -> bool {
        let state = self.state.borrow();
        state.dragging >= 0 || state.modal >= 0 || state.waiting
    }

    fn tick(&self) {
        let mut state = self.state.borrow_mut();
        if state.waiting {
            if !self.game.system_busy() {
                state.waiting = false;
                state.feedback = self.game.system_message().to_owned();
                self.game.refresh_slots();
                state.modal = 4;
            }
            return;
        }
        if state.modal >= 0 {
            if state.modal == 4 && (self.input.key_pressed(0) || self.input.key_pressed(44)) {
                state.modal = -1;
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
                        state.feedback = "音量已应用，但设定保存失败。".into();
                        state.modal = 4;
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
        let mut state = self.state.borrow_mut();
        let art = self.art.borrow();
        let portable = self.standalone_save_active();
        let layout = if portable {
            art.portable.clone()
        } else {
            art.layout.clone()
        };
        let layout = NativeLayout(layout);
        let rows = if portable {
            &art.portable_rows
        } else {
            &art.rows
        };
        let blocked = state.modal >= 0 || state.waiting;
        let was_settings = state.mode == 2 && !portable;
        let events = if let Some(handle) = &layout.0 {
            self.draw(
                &ui, handle, ox, oy, scale, x, y, down, press, release, false, &state,
            )
        } else {
            Vec::new()
        };
        let prefix = if portable { "BtnLoad" } else { "BtnData" };
        for event in events {
            if let UiEvent::Clicked { name, .. } = event {
                if portable && name == "BtnClose" {
                    self.game.close();
                    return;
                }
                if !portable && let Some(i) = BUTTONS.iter().position(|button| *button == name) {
                    self.set_mode(&mut state, i as i32);
                    state.feedback.clear();
                    state.held = -1;
                    continue;
                }
                if was_settings
                    && state.mode == 2
                    && state.dragging < 0
                    && let Some(i) = SETTING_NAMES.iter().position(|n| *n == name)
                {
                    self.game
                        .set_gameplay_setting(SETTING_KINDS[i], SETTING_VALUES[i]);
                    state.held = -1;
                    continue;
                }
                if state.mode < 2
                    && let Some(page) = name
                        .strip_prefix(prefix)
                        .and_then(|s| s.parse::<i32>().ok())
                    && (0..10).contains(&page)
                {
                    state.page = page;
                    state.selected = 0;
                    state.first = 0;
                    state.held = -1;
                }
            }
        }
        if state.mode < 2 {
            let selected = layout.rect(&format!("{prefix}{}", state.page));
            let mask = layout.rect(if portable {
                "ImgSelectMask"
            } else {
                "ImgDataMask"
            });
            let marker = if portable {
                &art.portable_marker
            } else {
                &art.marker
            };
            marker.draw(
                &ui,
                Rect {
                    x: selected.x - 30.,
                    y: selected.y - 25.,
                    w: mask.w,
                    h: mask.h,
                },
                ox,
                oy,
                scale,
            );
            for page in 0..10 {
                self.page_text(&ui, page, ox, oy, scale, &state);
            }
            let list = layout.rect("List");
            rows.paint(
                &ui,
                &self.game.save_slots(),
                list,
                state.page,
                state.first,
                state.selected,
                ox,
                oy,
                scale,
            );
            for visible in 0..4 {
                let row = state.first + visible;
                if !blocked
                    && Self::hit(
                        &mut state,
                        3200 + row,
                        SaveRows::row(list, visible),
                        x,
                        y,
                        press,
                        release,
                    )
                {
                    if state.selected == row {
                        self.choose_slot(&mut state);
                    } else {
                        state.selected = row;
                    }
                }
            }
            for direction in 0..2 {
                if !blocked
                    && Self::hit(
                        &mut state,
                        3250 + direction,
                        SaveRows::arrow(list, direction),
                        x,
                        y,
                        press,
                        release,
                    )
                {
                    state.first = (state.first + if direction == 0 { -1 } else { 1 }).clamp(0, 6);
                }
            }
            if !blocked && list.contains(x, y) {
                let wheel = ui.mouse_wheel();
                if wheel > 0. {
                    state.first = (state.first - 1).max(0);
                }
                if wheel < 0. {
                    state.first = (state.first + 1).min(6);
                }
            }
        }
        if state.mode == 2 {
            let mut save_audio = false;
            let moved = x != state.audio_x || y != state.audio_y;
            let mut hover = -1;
            for i in 0..2 {
                let r = layout.rect(if i == 0 {
                    "ScroolAudio1"
                } else {
                    "ScroolAudio2"
                });
                let thumb = audio_thumb(r, self.game.audio_volume(i == 0));
                if !blocked && press && r.contains(x, y) {
                    state.dragging = i;
                    state.drag_origin = self.game.audio_volume(i == 0);
                    state.thumb_drag = thumb.contains(x, y);
                    state.drag_offset = x - thumb.x;
                    if !state.thumb_drag {
                        let direction = if x < thumb.x {
                            -1.
                        } else if x > thumb.x + thumb.w {
                            1.
                        } else {
                            0.
                        };
                        self.game.set_audio_volume(
                            i == 0,
                            (state.drag_origin + direction * 0.01).clamp(0., 1.),
                        );
                    }
                }
                if state.dragging == i {
                    if state.thumb_drag && (down || release) {
                        self.game.set_audio_volume(
                            i == 0,
                            ((x - r.x - state.drag_offset) / (r.w - 25.).max(1.)).clamp(0., 1.),
                        );
                    }
                    if !down {
                        state.dragging = -1;
                        state.thumb_drag = false;
                        save_audio = true;
                    }
                }
                if !blocked && state.dragging < 0 && r.contains(x, y) && ui.mouse_wheel() != 0. {
                    self.game.set_audio_volume(
                        i == 0,
                        (self.game.audio_volume(i == 0) + 0.01 * ui.mouse_wheel()).clamp(0., 1.),
                    );
                    save_audio = true;
                }
                let thumb = audio_thumb(r, self.game.audio_volume(i == 0));
                let over = !blocked
                    && thumb.contains(x, y)
                    && (state.dragging < 0 || !state.thumb_drag || state.dragging == i);
                if state.audio_hover == i && !over {
                    Self::highlight(&mut state, i, false);
                }
                if over {
                    hover = i;
                    if moved || state.audio_hover != i || press || release {
                        Self::highlight(&mut state, i, true);
                    }
                }
                let highlighted = if i == 0 {
                    state.music_highlight
                } else {
                    state.sound_highlight
                };
                let image =
                    if !blocked && (highlighted || (state.dragging == i && state.thumb_drag)) {
                        &art.thumb_highlight
                    } else {
                        &art.thumb
                    };
                image.draw(&ui, thumb, ox, oy, scale);
            }
            state.audio_hover = hover;
            state.audio_x = x;
            state.audio_y = y;
            if save_audio && !self.game.save_audio_settings() {
                state.feedback = "音量已应用，但设定保存失败。".into();
                state.modal = 4;
            }
            for i in 0..12 {
                let name = format!("StaticInfo{}", i + 1);
                let r = layout.rect(&name);
                if r.w <= 0. || r.h <= 0. {
                    continue;
                }
                let value = self.game.game_stat_text(i).to_owned();
                if value.is_empty() {
                    continue;
                }
                let size = 13. * scale;
                let left = ox + r.x * scale;
                let top = oy + r.y * scale;
                let right = ox + (r.x + r.w) * scale;
                let bottom = oy + (r.y + r.h) * scale;
                let ty = top
                    + ui.pixel_aligned_native(
                        (r.h * scale - ui.text_line_height_native(1, size)) / 2.,
                    );
                let colors = [
                    layout.color(&name, 0),
                    layout.color(&name, 1),
                    layout.color(&name, 2),
                    layout.color(&name, 3),
                ];
                let paint_ui = ui.clone();
                ui.clip_rect(
                    left,
                    top,
                    right,
                    bottom,
                    ui_action(move || {
                        paint_ui.text_at_native(
                            1,
                            left,
                            ty,
                            size,
                            r.w * scale,
                            0.,
                            colors[0],
                            colors[1],
                            colors[2],
                            colors[3],
                            &value,
                        )
                    }),
                );
            }
        }
        if state.modal >= 0 {
            ui.fill_rect(
                ox,
                oy,
                ox + 800. * scale,
                oy + 524. * scale,
                0.,
                0.,
                0.,
                0.35,
            );
            let dx = if state.modal == 2 { 240. } else { 263.5 };
            let dy = if state.modal == 2 { 240. } else { 230. };
            self.panel(
                &ui,
                Rect {
                    x: dx,
                    y: dy,
                    w: 273.,
                    h: 73.,
                },
                0,
                ox,
                oy,
                scale,
            );
            self.panel(
                &ui,
                Rect {
                    x: dx,
                    y: dy + 73.,
                    w: 273.,
                    h: 34.,
                },
                1,
                ox,
                oy,
                scale,
            );
            let message = Rect {
                x: dx + 22.,
                y: dy + 18.,
                w: 232.,
                h: 45.,
            };
            if state.modal == 0 && portable {
                Self::confirmation(
                    &ui,
                    message,
                    "确定要",
                    if self.game.slot_state(state.page * 10 + state.selected + 1) == 0 {
                        "储存进度"
                    } else {
                        "覆盖这个进度"
                    },
                    ox,
                    oy,
                    scale,
                );
            } else if state.modal == 2 {
                Self::confirmation(&ui, message, "确定要返回", "标题界面", ox, oy, scale);
            } else {
                let message_text = match state.modal {
                    0 => "覆盖此存档？",
                    1 => "读取存档？\n未保存的进度将丢失。",
                    3 => "退出游戏？\n未保存的进度将丢失。",
                    4 => &state.feedback,
                    _ => "",
                };
                Self::text(&ui, message, message_text, ox, oy, scale, true);
            }
            let dialog = NativeLayout(art.dialog.clone());
            let yes_name = if state.modal == 4 { "BtOk" } else { "BtYes" };
            let modal_events = if let Some(handle) = &dialog.0 {
                self.draw(
                    &ui,
                    handle,
                    ox + dx * scale,
                    oy + dy * scale,
                    scale,
                    x - dx,
                    y - dy,
                    down,
                    press,
                    release,
                    true,
                    &state,
                )
            } else {
                Vec::new()
            };
            for event in modal_events {
                if let UiEvent::Clicked { name, .. } = event {
                    if name == yes_name {
                        let action = state.modal;
                        state.modal = -1;
                        state.held = -1;
                        if action < 4 {
                            self.submit(&mut state, action);
                        }
                        break;
                    } else if state.modal != 4 && name == "BtNo" {
                        state.modal = -1;
                        state.held = -1;
                        break;
                    }
                }
            }
        }
        if state.waiting {
            Self::text(
                &ui,
                Rect {
                    x: 290.,
                    y: 70.,
                    w: 300.,
                    h: 30.,
                },
                "正在处理，请稍候……",
                ox,
                oy,
                scale,
                false,
            );
        }
        if !down {
            state.held = -1;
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

    fn setup() -> (ComRc<IPal4SystemMenu>, Rc<RefCell<SyntheticInputBridge>>) {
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
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        session
            .borrow_mut()
            .install_catalog(Rc::new(catalog))
            .unwrap();
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(NoInput),
        ))));
        let game = Pal4MenuState::create(session);
        (
            Pal4SystemMenu::create(game, InputService::create(input.clone())),
            input,
        )
    }

    #[test]
    fn native_system_menu_navigation_and_modal_cancellation() {
        let (menu, input) = setup();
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
        let (menu, input) = setup();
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
}
