use std::cell::RefCell;

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{
        ControlKind, UiEvent, UiNode, UiPointer, UiRect, UiTree, UiVisual,
        surface::draw_visual_scaled,
    },
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{build_ui_tree, nine_slice_visual};

use super::{
    comdef::{IPal4ItemActions, IPal4ItemActionsImpl, IPal4MenuState},
    common_dialog::{DialogButtons, DialogResult, MenuDialogs},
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
            message: String::new(),
        }
    }
}

struct Artwork {
    targets: Option<ComRc<IUiLayoutHandle>>,
    popup_panel: UiVisual,
    buttons: Vec<Sprite>,
}

impl Default for Artwork {
    fn default() -> Self {
        Self {
            targets: None,
            popup_panel: UiVisual::None,
            buttons: Vec::new(),
        }
    }
}

pub(crate) struct Pal4ItemActions {
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    art: RefCell<Artwork>,
    _dialog_owner: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    popup_tree: RefCell<UiTree>,
    targets_tree: RefCell<Option<UiTree>>,
    dialogs: RefCell<Option<MenuDialogs>>,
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
            _dialog_owner: RefCell::new(None),
            popup_tree: RefCell::new(UiTree::from_roots(
                ["UseOrEquip", "Discard"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, name)| {
                        UiNode::new(
                            i as u32,
                            name,
                            UiRect::default(),
                            ControlKind::Button {
                                selected: false,
                                hover_sound: None,
                                click_sound: None,
                            },
                        )
                    })
                    .collect(),
            )),
            targets_tree: RefCell::new(None),
            dialogs: RefCell::new(None),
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

    fn set_mode(&self, state: &mut State, mode: i32) {
        self.popup_tree.borrow_mut().reset_pointer();
        if let Some(tree) = self.targets_tree.borrow_mut().as_mut() {
            tree.reset_pointer();
        }
        if state.mode >= 2 || mode >= 2 {
            if let Some(dialogs) = self.dialogs.borrow_mut().as_mut() {
                dialogs.reset();
            }
        }
        state.mode = mode;
    }

    fn finish(&self, state: &mut State, ok: bool, message: &str) {
        self.set_mode(state, if ok { -1 } else { 3 });
        state.message = message.into();
    }

    fn cancel_state(&self, state: &mut State) -> bool {
        if state.mode < 0 {
            return false;
        }
        let mode = if state.mode <= 1 || self.game.item_quantity(state.item) == 0 {
            -1
        } else {
            0
        };
        self.set_mode(state, mode);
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
        self.finish(state, ok, "目前无法使用");
        if ok && self.game.item_quantity(state.item) > 0 {
            self.set_mode(state, 1);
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
            self.finish(state, ok, "当前无法操作");
            return;
        }
        let target = self.game.item_target(state.item);
        if target == 1 || target == 3 {
            self.set_mode(state, 1);
            self.reset_target_focus(state);
            state.target_keyboard = false;
        } else {
            let ok = self
                .game
                .use_item_in_category(state.role, state.item, state.category);
            self.finish(state, ok, "目前无法使用");
        }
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

    fn draw_targets(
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
        state: &State,
    ) -> Vec<UiEvent> {
        let mut tree_guard = self.targets_tree.borrow_mut();
        let (Some(tree), Some(handle)) = (tree_guard.as_mut(), layout.0.as_ref()) else {
            return Vec::new();
        };
        for node in tree.roots_mut() {
            let mut cur = node.id as i32;
            let mut visible = true;
            while cur >= 0 {
                let ancestor = handle.window_name(cur);
                for role in 0..4 {
                    if (ancestor == format!("PanelRole{role}")
                        || ancestor == format!("BtnRole{role}"))
                        && !self.game.member_present(role)
                    {
                        visible = false;
                    }
                }
                cur = handle.window_parent(cur);
            }
            node.visible = visible;
            let r = self.target_rect(&node.name);
            node.rect = UiRect::new(r.x, r.y, r.w, r.h);
            node.focused = state.target_keyboard
                && (0..4).any(|role| node.name == format!("BtnRole{role}") && state.focus == role);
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
        let popup_art = NativeLayout(popup);
        art.popup_panel = dialog
            .as_ref()
            .map(|d| nine_slice_visual(d, "duihuakuang0", "wentikuang", 17.0))
            .unwrap_or(UiVisual::None);
        art.buttons = (0..3)
            .map(|i| popup_art.sprite("duihuakuang0", &format!("wentikuanganniu{}b", i + 1)))
            .collect();
        *self.targets_tree.borrow_mut() = targets.as_ref().map(build_ui_tree);
        *self.dialogs.borrow_mut() = MenuDialogs::install(dialog.clone(), "item action");
        *self._dialog_owner.borrow_mut() = dialog;
        art.targets = targets;
    }

    fn reset(&self) {
        let mut state = self.state.borrow_mut();
        self.set_mode(&mut state, -1);
        state.rebuild = false;
        state.detail = 0;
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
        self.set_mode(&mut state, 0);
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
                self.set_mode(&mut state, 2);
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
            draw_visual_scaled(
                &ui,
                &self.art.borrow().popup_panel,
                UiRect::new(
                    ox + panel.x * scale,
                    oy + panel.y * scale,
                    panel.w * scale,
                    panel.h * scale,
                ),
                scale,
            );
            let moved = state.pointer_ready && (x != state.pointer_x || y != state.pointer_y);
            state.pointer_x = x;
            state.pointer_y = y;
            state.pointer_ready = true;
            let buttons = [self.enabled(&state), self.game.can_discard(state.item)];
            let rects = [0, 1].map(|i| Rect {
                x: state.x + 6.,
                y: state.y + 5. + i as f32 * 28.,
                w: 63.,
                h: 28.,
            });
            let mut tree = self.popup_tree.borrow_mut();
            for (i, ((r, enabled), node)) in rects
                .into_iter()
                .zip(buttons)
                .zip(tree.roots_mut())
                .enumerate()
            {
                node.rect = UiRect::new(r.x, r.y, r.w, r.h);
                node.enabled = enabled;
                if enabled && (moved || press) && r.contains(x, y) {
                    state.focus = i as i32;
                }
            }
            let (_, events) = tree.update_frame(
                &ui,
                [ox, oy],
                [scale; 2],
                UiPointer {
                    x: ox + x * scale,
                    y: oy + y * scale,
                    down,
                    clicked: press,
                    released: release,
                    ..UiPointer::default()
                },
                None,
            );
            drop(tree);
            for (i, (r, enabled)) in rects.into_iter().zip(buttons).enumerate() {
                let over = enabled && state.focus == i as i32;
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
            }
            if release {
                for event in events {
                    if let UiEvent::Clicked { id, .. } = event {
                        if id == 0 {
                            self.use_item(&mut state);
                        } else {
                            self.set_mode(&mut state, 2);
                        }
                        break;
                    }
                }
            }
            if press && !panel.contains(x, y) {
                self.set_mode(&mut state, -1);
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
            let events = self.draw_targets(
                &ui, &targets, ox, oy, scale, x, y, down, press, release, &state,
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
                if release && let UiEvent::Clicked { name, .. } = event {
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
            let buttons = if mode == 3 {
                DialogButtons::Ok
            } else {
                DialogButtons::YesNo
            };
            let pointer = UiPointer {
                x: ox + x * scale,
                y: oy + y * scale,
                down,
                clicked: press,
                released: release,
                ..UiPointer::default()
            };
            let result = self.dialogs.borrow_mut().as_mut().and_then(|dialogs| {
                dialogs.get_mut(buttons).run_pointer_frame(
                    &ui,
                    [ox + dx * scale, oy + dy * scale],
                    scale,
                    pointer,
                )
            });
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
            match result {
                Some(DialogResult::Yes) => {
                    let ok = self.game.discard(state.item);
                    state.rebuild = ok;
                    self.finish(&mut state, ok, "当前无法操作");
                }
                Some(DialogResult::Ok) => {
                    self.set_mode(&mut state, -1);
                    state.rebuild = false;
                    state.detail = 0;
                }
                Some(DialogResult::No) => {
                    self.cancel_state(&mut state);
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

    use radiance::input::{Axis, AxisState, InputEngine, Key, KeyState};
    use radiance_scripting::services::InputService;

    use super::super::{
        gameplay::{
            CharacterStats, GameplayCatalog, LevelDefinition, PropertyDefinition, RoleDefinition,
        },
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

    const DISCARDABLE: i32 = 3000;

    fn setup() -> (ComRc<IPal4ItemActions>, ComRc<IPal4MenuState>) {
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
        catalog.properties.insert(
            DISCARDABLE,
            PropertyDefinition {
                id: DISCARDABLE,
                name: "Material".into(),
                description: String::new(),
                detail: String::new(),
                category: 3,
                ai_cmd_type: 6,
                target: 0,
                model: String::new(),
                texture: String::new(),
                usable_by: [false; 4],
                usable_in_menu: false,
                droppable: true,
                price: 0,
                skill_id: 0,
            },
        );
        let catalog = Rc::new(catalog);
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        {
            let mut session = session.borrow_mut();
            session.install_catalog(catalog.clone()).unwrap();
            session
                .state_mut()
                .add_property(DISCARDABLE, 1, &catalog)
                .unwrap();
            session.set_menu_host_available(true);
            assert!(session.request_menu(1, false));
        }
        let game = Pal4MenuState::create(session);
        game.inner::<Pal4MenuState>().set_available(true);
        (
            Pal4ItemActions::create(
                game.clone(),
                InputService::create(Rc::new(RefCell::new(NoInput))),
            ),
            game,
        )
    }

    #[test]
    fn native_item_actions_lifecycle_and_rebuild_flags() {
        let (menu, _) = setup();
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

    #[test]
    fn popup_requires_an_enabled_press_in_the_current_action_mode() {
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let (menu, game) = setup();
        let (_, ui) = RecordingUiHost::create();
        let frame = |y, down, press, release| {
            menu.paint(ui.clone(), 20., 30., 1.5, 120., y, down, press, release);
        };
        let open = || menu.open(1, 0, DISCARDABLE, 100., 200., -1);
        let use_y = 212.;
        let discard_y = 240.;
        open();
        assert_eq!(menu.inner::<Pal4ItemActions>().state.borrow().focus, 1);
        frame(use_y, true, true, false);
        frame(discard_y, false, false, true);
        assert_eq!(menu.mode(), 0);

        frame(discard_y, true, true, false);
        assert!(menu.cancel());
        open();
        frame(discard_y, false, false, true);
        assert_eq!(menu.mode(), 0);

        frame(discard_y, true, true, false);
        frame(discard_y, false, false, false);
        assert_eq!(menu.mode(), 0);
        frame(discard_y, true, true, false);
        frame(discard_y, false, false, true);
        assert_eq!(menu.mode(), 2);
        assert_eq!(game.item_quantity(DISCARDABLE), 1);
    }

    #[test]
    #[ignore = "requires original PAL4 UI assets; set PAL4_ASSET_ROOT"]
    fn shipped_target_picker_consumes_only_on_an_effective_target_click() {
        use crate::{
            loaders::cegui::ui_layout_handle::UiLayoutHandle,
            openpal4::platforms::tests::UnrenderedFactory,
        };
        use radiance_scripting::services::{
            texture_cache::ImguiTextureCache, ui_host_recording::RecordingUiHost,
        };

        let root = std::env::var_os("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let vfs = packfs::init_virtual_fs(root, None);
        let catalog = Rc::new(GameplayCatalog::load(&vfs).unwrap());
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        {
            let mut session = session.borrow_mut();
            session.install_catalog(catalog.clone()).unwrap();
            session.set_menu_host_available(true);
            assert!(session.request_menu(1, false));
            let state = session.state_mut();
            state.set_in_team(0, true);
            state.set_in_team(2, true);
            state.set_full_hp(0);
            state.set_player_resource_percent(2, -1, 25);
            state.add_property(3000, 1, &catalog).unwrap();
        }
        let game = Pal4MenuState::create(session);
        game.inner::<Pal4MenuState>().set_available(true);
        let menu = Pal4ItemActions::create(
            game.clone(),
            InputService::create(Rc::new(RefCell::new(NoInput))),
        );
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        menu.install(
            None,
            Some(
                UiLayoutHandle::try_create(
                    &vfs,
                    "/gamedata/ui/layouts/RoleSelectorWindow.xml",
                    cache,
                )
                .unwrap(),
            ),
            None,
        );
        let panel = menu.inner::<Pal4ItemActions>();
        let (_, ui) = RecordingUiHost::create();
        let frame = |[x, y]: [f32; 2], down, press, release| {
            menu.paint(ui.clone(), 20., 30., 1.5, x, y, down, press, release);
        };
        let click = |pos| {
            frame(pos, true, true, false);
            frame(pos, false, false, true);
        };
        let target = |name| {
            let r = panel.target_rect(name);
            assert!(r.w > 0. && r.h > 0.);
            [r.x + r.w * 0.5, r.y + r.h * 0.5]
        };
        let hp = game.member_value(2, 1);
        assert!(game.can_target(2, 3000));
        menu.open(1, 0, 3000, 100., 200., -1);
        click([120., 212.]);
        assert_eq!(menu.mode(), 1);
        frame(target("BtnRole2"), false, false, true);
        assert_eq!(menu.mode(), 1);
        click(target("BtnRole0"));
        assert_eq!(menu.mode(), 3);
        assert_eq!(game.item_quantity(3000), 1);
        assert_eq!(game.member_value(2, 1), hp);

        assert!(menu.cancel());
        assert_eq!(menu.mode(), 0);
        click([120., 212.]);
        click(target("BtnRole2"));
        assert!(!menu.active());
        assert_eq!(game.item_quantity(3000), 0);
        assert!(game.member_value(2, 1) > hp);
    }

    #[test]
    #[ignore = "requires original PAL4 dialog assets; set PAL4_ASSET_ROOT"]
    fn shipped_discard_dialog_routes_no_yes_and_feedback_ok() {
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let root = std::env::var_os("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let vfs = packfs::init_virtual_fs(root, None);
        let (menu, _) = setup();
        menu.install(
            None,
            None,
            Some(super::super::common_dialog::shipped_dialog_layout(&vfs)),
        );
        let panel = menu.inner::<Pal4ItemActions>();
        let (_, ui) = RecordingUiHost::create();
        let frame = |[x, y]: [f32; 2], down, press, release| {
            menu.paint(ui.clone(), 20., 30., 1.5, x, y, down, press, release);
        };
        let [yes, no, ok] = ["BtYes", "BtNo", "BtOk"].map(|name| {
            let rect = panel
                .dialogs
                .borrow()
                .as_ref()
                .unwrap()
                .button_rect(name, [263.5, 230.], 1.)
                .unwrap();
            [rect.x + rect.width / 2., rect.y + rect.height / 2.]
        });
        let click = |pos| {
            frame(pos, true, true, false);
            frame(pos, false, false, true);
        };
        let open = || {
            menu.open(2, 0, 42, 100., 200., -1);
            panel.set_mode(&mut panel.state.borrow_mut(), 2);
        };

        open();
        click(no);
        assert!(!menu.active());
        assert!(!menu.rebuild_list());

        open();
        click(yes);
        assert_eq!(menu.mode(), 3);
        assert!(!menu.rebuild_list());
        frame(ok, false, false, true);
        assert_eq!(menu.mode(), 3);
        click(ok);
        assert!(!menu.active());
    }
}
