use std::cell::RefCell;

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{UiEvent, UiPointer, UiRect, UiTree},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::build_ui_tree;

use super::{
    comdef::{IPal4ItemActions, IPal4ItemActionsImpl, IPal4MenuState},
    native_ui::{NativeLayout, Rect, Sprite, confirmation_text},
    ui_action::ui_action,
};

struct State {
    mode: i32,
    tab: i32,
    item: i32,
    role: i32,
    category: i32,
    rebuild: bool,
    detail: i32,
    x: f32,
    y: f32,
    focus: i32,
    pointer_x: f32,
    pointer_y: f32,
    pointer_ready: bool,
    target_keyboard: bool,
    held: i32,
    message: String,
}

impl Default for State {
    fn default() -> Self {
        Self {
            mode: -1,
            tab: -1,
            item: 0,
            role: 0,
            category: -1,
            rebuild: false,
            detail: 0,
            x: 0.,
            y: 0.,
            focus: -1,
            pointer_x: 0.,
            pointer_y: 0.,
            pointer_ready: false,
            target_keyboard: false,
            held: -1,
            message: String::new(),
        }
    }
}

struct Artwork {
    popup: Option<ComRc<IUiLayoutHandle>>,
    targets: Option<ComRc<IUiLayoutHandle>>,
    dialog: Option<ComRc<IUiLayoutHandle>>,
    panels: Vec<Sprite>,
    buttons: Vec<Sprite>,
}

impl Default for Artwork {
    fn default() -> Self {
        Self {
            popup: None,
            targets: None,
            dialog: None,
            panels: Vec::new(),
            buttons: Vec::new(),
        }
    }
}

pub(crate) struct Pal4ItemActions {
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    art: RefCell<Artwork>,
    targets_tree: RefCell<Option<UiTree>>,
    dialog_tree: RefCell<Option<UiTree>>,
    state: RefCell<State>,
}

ComObject_Pal4ItemActions!(super::Pal4ItemActions);

impl Pal4ItemActions {
    pub fn create(
        game: ComRc<IPal4MenuState>,
        input: ComRc<IInputService>,
    ) -> ComRc<IPal4ItemActions> {
        ComRc::from_object(Self {
            game,
            input,
            art: RefCell::new(Artwork::default()),
            targets_tree: RefCell::new(None),
            dialog_tree: RefCell::new(None),
            state: RefCell::new(State::default()),
        })
    }

    fn enabled(&self, state: &State) -> bool {
        if state.tab == 2 {
            return self.game.can_equip(state.role, state.item);
        }
        if self.game.item_target(state.item) == 0 {
            return self.game.can_use(state.role, state.item);
        }
        (0..4).any(|role| self.game.can_target(role, state.item))
    }

    fn finish(state: &mut State, ok: bool, message: &str) {
        state.mode = if ok { -1 } else { 3 };
        state.held = -1;
        state.message = message.into();
    }

    fn cancel_state(&self, state: &mut State) -> bool {
        if state.mode < 0 {
            return false;
        }
        state.mode =
            if state.mode == 0 || state.mode == 1 || self.game.item_quantity(state.item) == 0 {
                -1
            } else {
                0
            };
        state.held = -1;
        true
    }

    fn reset_target_focus(&self, state: &mut State) {
        state.focus = -1;
        for role in 0..4 {
            if self.game.member_present(role) {
                state.focus = role;
                break;
            }
        }
        state.pointer_ready = false;
    }

    fn confirm_target(&self, state: &mut State, role: i32) {
        if !(0..4).contains(&role) || !self.game.can_target(role, state.item) {
            return;
        }
        state.role = role;
        let ok = self
            .game
            .use_item_in_category(role, state.item, state.category);
        state.rebuild = ok;
        Self::finish(state, ok, "目前无法使用");
        if ok && self.game.item_quantity(state.item) > 0 {
            state.mode = 1;
            self.reset_target_focus(state);
        }
    }

    fn use_item(&self, state: &mut State) {
        if !self.enabled(state) {
            return;
        }
        if state.tab == 2 {
            let ok = self.game.equip(state.role, state.item);
            state.rebuild = ok;
            state.detail = if ok { state.item } else { 0 };
            Self::finish(state, ok, "当前无法操作");
            return;
        }
        let target = self.game.item_target(state.item);
        if target == 1 || target == 3 {
            state.mode = 1;
            state.held = -1;
            self.reset_target_focus(state);
            state.target_keyboard = false;
        } else {
            let ok = self
                .game
                .use_item_in_category(state.role, state.item, state.category);
            Self::finish(state, ok, "目前无法使用");
        }
    }

    fn hit(
        state: &mut State,
        key: i32,
        r: Rect,
        x: f32,
        y: f32,
        press: bool,
        release: bool,
    ) -> bool {
        let over = r.contains(x, y);
        if press && over {
            state.held = key;
        }
        release && over && state.held == key
    }

    fn target_count(&self) -> i32 {
        (0..4)
            .filter(|&role| self.game.member_present(role))
            .count() as i32
    }

    fn target_slot(&self, role: i32) -> i32 {
        let mut slot = if self.target_count() < 3 { 1 } else { 0 };
        for i in 0..role {
            if self.game.member_present(i) {
                slot += 1;
            }
        }
        slot
    }

    fn target_rect(&self, name: &str) -> Rect {
        let art = NativeLayout(self.art.borrow().targets.clone());
        let r = art.rect(name);
        let Some(handle) = &art.0 else { return r };
        let Some(mut node) = art.find(name) else {
            return r;
        };
        while node >= 0 {
            let ancestor = handle.window_name(node).to_owned();
            if ancestor == "PanelClose" && self.target_count() > 0 {
                let count = self.target_count();
                let first = if count < 3 { 1 } else { 0 };
                let left = art.rect(&format!("PanelRole{first}"));
                let right = art.rect(&format!("PanelRole{}", first + count - 1));
                let close = art.rect("PanelClose");
                return Rect {
                    x: r.x + (left.x + right.x + right.w - close.w) / 2. - close.x,
                    ..r
                };
            }
            for role in 0..4 {
                let panel = format!("PanelRole{role}");
                let button = format!("BtnRole{role}");
                if ancestor == panel || ancestor == button {
                    let from = art.rect(&ancestor);
                    let to = art.rect(&if ancestor == panel {
                        format!("PanelRole{}", self.target_slot(role))
                    } else {
                        format!("BtnRole{}", self.target_slot(role))
                    });
                    return Rect {
                        x: r.x + to.x - from.x,
                        y: r.y + to.y - from.y,
                        ..r
                    };
                }
            }
            node = handle.window_parent(node);
        }
        r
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

    fn text(
        ui: &ComRc<IUiHost>,
        r: Rect,
        value: &str,
        ox: f32,
        oy: f32,
        scale: f32,
        gray: f32,
        center: bool,
    ) {
        let offset = if center {
            ((r.w - ui.text_width_native(1, 13., value)) / 2.).max(0.)
        } else {
            0.
        };
        let value = value.to_owned();
        let paint_ui = ui.clone();
        ui.clip_rect(
            ox + r.x * scale,
            oy + r.y * scale,
            ox + (r.x + r.w) * scale,
            oy + (r.y + r.h) * scale,
            ui_action(move || {
                paint_ui.text_at_native(
                    1,
                    ox + (r.x + offset) * scale,
                    oy + r.y * scale,
                    13. * scale,
                    if center { 0. } else { r.w * scale },
                    0.,
                    gray,
                    gray,
                    gray,
                    1.,
                    &value,
                )
            }),
        );
    }

    fn message(ui: &ComRc<IUiHost>, r: Rect, value: &str, ox: f32, oy: f32, scale: f32) {
        let value = value.to_owned();
        let paint_ui = ui.clone();
        ui.clip_rect(
            ox + r.x * scale,
            oy + r.y * scale,
            ox + (r.x + r.w) * scale,
            oy + (r.y + r.h) * scale,
            ui_action(move || {
                paint_ui.text_at_native(
                    0,
                    ox + r.x * scale,
                    oy + r.y * scale,
                    13. * scale,
                    r.w * scale,
                    0.,
                    1.,
                    1.,
                    1.,
                    1.,
                    &value,
                )
            }),
        );
    }

    fn draw(
        &self,
        ui: &ComRc<IUiHost>,
        layout: &NativeLayout,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        down: bool,
        press: bool,
        release: bool,
        dialog: bool,
        state: &State,
    ) -> Vec<UiEvent> {
        let Some(handle) = &layout.0 else {
            return Vec::new();
        };
        let mut tree_guard = if dialog {
            self.dialog_tree.borrow_mut()
        } else {
            self.targets_tree.borrow_mut()
        };
        let Some(tree) = tree_guard.as_mut() else {
            return Vec::new();
        };
        for node in tree.roots_mut() {
            let id = node.id as i32;
            let visible = if dialog {
                ["BtYes", "BtNo", "BtOk"].contains(&node.name.as_str())
                    && (node.name == "BtOk") == (state.mode == 3)
            } else {
                let mut cur = id;
                let mut ok = true;
                while cur >= 0 {
                    let ancestor = handle.window_name(cur);
                    for role in 0..4 {
                        if (ancestor == format!("PanelRole{role}")
                            || ancestor == format!("BtnRole{role}"))
                            && !self.game.member_present(role)
                        {
                            ok = false;
                        }
                    }
                    cur = handle.window_parent(cur);
                }
                ok
            };
            node.visible = visible;
            if !dialog {
                let r = self.target_rect(&node.name);
                node.rect = UiRect::new(r.x, r.y, r.w, r.h);
                node.focused = state.target_keyboard
                    && (0..4)
                        .any(|role| node.name == format!("BtnRole{role}") && state.focus == role);
            }
        }
        let pointer = UiPointer {
            x: ox + x * scale,
            y: oy + y * scale,
            down,
            clicked: press,
            released: release,
            ..UiPointer::default()
        };
        tree.render(ui, [ox, oy], scale, pointer)
    }
}

impl IPal4ItemActionsImpl for Pal4ItemActions {
    fn install(
        &self,
        popup: Option<ComRc<IUiLayoutHandle>>,
        targets: Option<ComRc<IUiLayoutHandle>>,
        dialog: Option<ComRc<IUiLayoutHandle>>,
    ) {
        let mut art = self.art.borrow_mut();
        let dialog_art = NativeLayout(dialog.clone());
        let popup_art = NativeLayout(popup.clone());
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
            .map(|i| popup_art.sprite("duihuakuang0", &format!("wentikuanganniu{}b", i + 1)))
            .collect();
        *self.targets_tree.borrow_mut() = targets.as_ref().map(build_ui_tree);
        *self.dialog_tree.borrow_mut() = dialog.as_ref().map(build_ui_tree);
        art.popup = popup;
        art.targets = targets;
        art.dialog = dialog;
    }

    fn reset(&self) {
        let mut state = self.state.borrow_mut();
        state.mode = -1;
        state.held = -1;
        state.rebuild = false;
        state.detail = 0;
        if let Some(tree) = self.targets_tree.borrow_mut().as_mut() {
            tree.reset_pointer();
        }
        if let Some(tree) = self.dialog_tree.borrow_mut().as_mut() {
            tree.reset_pointer();
        }
    }
    fn active(&self) -> bool {
        self.state.borrow().mode >= 0
    }
    fn mode(&self) -> i32 {
        self.state.borrow().mode
    }
    fn tab(&self) -> i32 {
        self.state.borrow().tab
    }
    fn item(&self) -> i32 {
        self.state.borrow().item
    }
    fn rebuild_list(&self) -> bool {
        self.state.borrow().rebuild
    }
    fn set_rebuild_list(&self, value: bool) {
        self.state.borrow_mut().rebuild = value;
    }
    fn equipped_detail(&self) -> i32 {
        self.state.borrow().detail
    }
    fn set_equipped_detail(&self, value: i32) {
        self.state.borrow_mut().detail = value;
    }

    fn open(&self, tab: i32, role: i32, item: i32, x: f32, y: f32, category: i32) {
        let mut state = self.state.borrow_mut();
        state.tab = tab;
        state.role = role;
        state.item = item;
        state.category = category;
        state.x = x;
        state.y = y;
        state.mode = 0;
        state.held = -1;
        state.pointer_ready = false;
        state.focus = if self.enabled(&state) {
            0
        } else if self.game.can_discard(item) {
            1
        } else {
            -1
        };
    }

    fn cancel(&self) -> bool {
        let mut state = self.state.borrow_mut();
        self.cancel_state(&mut state)
    }

    fn tick(&self) {
        let mut state = self.state.borrow_mut();
        if state.mode == 1 {
            if self.input.key_pressed(39) || self.input.key_pressed(41) {
                let direction = if self.input.key_pressed(39) { -1 } else { 1 };
                let mut candidate = state.focus;
                for _ in 0..4 {
                    candidate = (candidate + direction + 4) % 4;
                    if self.game.member_present(candidate) {
                        state.focus = candidate;
                        break;
                    }
                }
                state.target_keyboard = true;
            }
            if self.input.key_pressed(51) {
                state.target_keyboard = true;
                let role = state.focus;
                self.confirm_target(&mut state, role);
            }
            return;
        }
        if state.mode != 0 {
            return;
        }
        if self.input.key_pressed(40) || self.input.key_pressed(42) {
            for step in 1..3 {
                let candidate = (state.focus + step) % 2;
                let enabled = if candidate == 0 {
                    self.enabled(&state)
                } else {
                    self.game.can_discard(state.item)
                };
                if enabled {
                    state.focus = candidate;
                    break;
                }
            }
        }
        if self.input.key_pressed(51) {
            if state.focus == 0 {
                self.use_item(&mut state);
            } else if state.focus == 1 && self.game.can_discard(state.item) {
                state.mode = 2;
                state.held = -1;
            }
        } else if self.input.key_pressed(0) || self.input.key_pressed(44) {
            self.use_item(&mut state);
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
        let mode = state.mode;
        if mode == 0 {
            let panel = Rect {
                x: state.x,
                y: state.y,
                w: 76.,
                h: 66.,
            };
            self.panel(&ui, panel, 0, ox, oy, scale);
            let moved = state.pointer_ready && (x != state.pointer_x || y != state.pointer_y);
            state.pointer_x = x;
            state.pointer_y = y;
            state.pointer_ready = true;
            for i in 0..2 {
                let r = Rect {
                    x: state.x + 6.,
                    y: state.y + 5. + i as f32 * 28.,
                    w: 63.,
                    h: 28.,
                };
                let enabled = if i == 0 {
                    self.enabled(&state)
                } else {
                    self.game.can_discard(state.item)
                };
                if enabled && (moved || press) && r.contains(x, y) {
                    state.focus = i;
                }
            }
            for i in 0..2 {
                let r = Rect {
                    x: state.x + 6.,
                    y: state.y + 5. + i as f32 * 28.,
                    w: 63.,
                    h: 28.,
                };
                let enabled = if i == 0 {
                    self.enabled(&state)
                } else {
                    self.game.can_discard(state.item)
                };
                let over = enabled && state.focus == i;
                let image = if over {
                    if down { 2 } else { 1 }
                } else if enabled {
                    0
                } else {
                    2
                };
                let art = self.art.borrow();
                if art.buttons.len() == 3 {
                    art.buttons[image].draw(&ui, r, ox, oy, scale);
                }
                Self::text(
                    &ui,
                    Rect {
                        x: r.x,
                        y: r.y + 7.,
                        w: r.w,
                        h: 18.,
                    },
                    if i == 1 {
                        "丢弃"
                    } else if state.tab == 1 {
                        "使用"
                    } else {
                        "装备"
                    },
                    ox,
                    oy,
                    scale,
                    if enabled { 0. } else { 0.3 },
                    true,
                );
                if enabled && Self::hit(&mut state, i, r, x, y, press, release) {
                    if i == 0 {
                        self.use_item(&mut state);
                    } else {
                        state.mode = 2;
                        state.held = -1;
                    }
                }
            }
            if press && !panel.contains(x, y) {
                state.mode = -1;
                state.held = -1;
                state.rebuild = false;
                state.detail = 0;
            }
        } else if mode == 1 {
            let moved = state.pointer_ready && (x != state.pointer_x || y != state.pointer_y);
            state.pointer_x = x;
            state.pointer_y = y;
            state.pointer_ready = true;
            for role in 0..4 {
                if self.game.member_present(role)
                    && (moved || press)
                    && self.target_rect(&format!("BtnRole{role}")).contains(x, y)
                {
                    state.focus = role;
                    state.target_keyboard = false;
                }
            }
            let targets = NativeLayout(self.art.borrow().targets.clone());
            let events = self.draw(
                &ui, &targets, ox, oy, scale, x, y, down, press, release, false, &state,
            );
            for role in 0..4 {
                if !self.game.member_present(role) {
                    continue;
                }
                for (label, field, max, gauge) in [
                    ("StaticHp", 1, 2, "ImgHp"),
                    ("StaticRage", 16, 17, "ImgRage"),
                    ("StaticMp", 3, 4, "ImgMp"),
                ] {
                    let current = self.game.member_value(role, field);
                    let maximum = self.game.member_value(role, max);
                    Self::text(
                        &ui,
                        self.target_rect(&format!("{label}{role}")),
                        &format!("{current}/{maximum}"),
                        ox,
                        oy,
                        scale,
                        0.,
                        false,
                    );
                    let r = self.target_rect(&format!("{gauge}{role}"));
                    let fraction = if maximum <= 0 {
                        0.
                    } else {
                        (current as f32 / maximum as f32).clamp(0., 1.)
                    };
                    ui.fill_rect(
                        ox + (r.x + r.w * fraction) * scale,
                        oy + r.y * scale,
                        ox + (r.x + r.w) * scale,
                        oy + (r.y + r.h) * scale,
                        0.,
                        0.,
                        0.,
                        1.,
                    );
                }
            }
            for event in events {
                if let UiEvent::Clicked { name, .. } = event {
                    if name == "BtnClose" {
                        self.cancel_state(&mut state);
                        break;
                    }
                    if let Some(role) = name
                        .strip_prefix("BtnRole")
                        .and_then(|s| s.parse::<i32>().ok())
                        && (0..4).contains(&role)
                        && self.game.member_present(role)
                        && self.game.can_target(role, state.item)
                    {
                        state.target_keyboard = false;
                        self.confirm_target(&mut state, role);
                        break;
                    }
                }
            }
        } else if mode == 2 || mode == 3 {
            let dx = 263.5;
            let dy = 230.;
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
            let text = Rect {
                x: dx + 22.,
                y: dy + 18.,
                w: 232.,
                h: 37.,
            };
            if mode == 3 {
                Self::message(&ui, text, &state.message, ox, oy, scale);
            } else {
                let prefix = if state.tab == 1 {
                    "确定要丢弃所有"
                } else {
                    "确定要丢弃"
                };
                confirmation_text(
                    &ui,
                    text,
                    prefix,
                    self.game.item_name(state.item),
                    ox,
                    oy,
                    scale,
                );
            }
            let dialog = NativeLayout(self.art.borrow().dialog.clone());
            let yes_name = if mode == 3 { "BtOk" } else { "BtYes" };
            for event in self.draw(
                &ui,
                &dialog,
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
            ) {
                if let UiEvent::Clicked { name, .. } = event {
                    if name == yes_name {
                        if mode == 2 {
                            let ok = self.game.discard(state.item);
                            state.rebuild = ok;
                            Self::finish(&mut state, ok, "当前无法操作");
                        } else {
                            state.mode = -1;
                            state.held = -1;
                            state.rebuild = false;
                            state.detail = 0;
                        }
                        break;
                    } else if mode == 2 && name == "BtNo" {
                        self.cancel_state(&mut state);
                        break;
                    }
                }
            }
        }
        if !down {
            state.held = -1;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

    use radiance::input::{Axis, AxisState, InputEngine, Key, KeyState};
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

    #[test]
    fn native_item_actions_lifecycle_and_rebuild_flags() {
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
        let game = Pal4MenuState::create(session);
        let menu =
            Pal4ItemActions::create(game, InputService::create(Rc::new(RefCell::new(NoInput))));
        assert!(!menu.active());
        menu.open(2, 0, 42, 100., 200., -1);
        assert!(menu.active());
        assert_eq!(menu.tab(), 2);
        assert_eq!(menu.item(), 42);
        menu.set_rebuild_list(true);
        menu.set_equipped_detail(42);
        assert!(menu.rebuild_list());
        assert_eq!(menu.equipped_detail(), 42);
        assert!(menu.cancel());
        assert!(!menu.active());
        menu.reset();
        assert!(!menu.rebuild_list());
        assert_eq!(menu.equipped_detail(), 0);
    }
}
