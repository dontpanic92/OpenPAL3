use std::cell::RefCell;

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiPointer, UiTree},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{build_ui_tree, sync_tree_visuals};

use super::{
    comdef::{IPal4MagicMenu, IPal4MagicMenuImpl, IPal4MenuState},
    native_ui::{NativeLayout, Rect},
    ui_action::ui_action,
};

const PICS: [&str; 5] = ["PicWater", "PicFire", "PicThurder", "PicWind", "PicEarth"];
const BUTTONS: [&str; 5] = [
    "BtnMagicWater",
    "BtnMagicFire",
    "BtnMagicThunder",
    "BtnMagicAir",
    "BtnMagicEarth",
];
const ROLES: [&str; 4] = ["yuntianhe", "hanlingsha", "liumengli", "murongziying"];

struct State {
    element: i32,
    selected: i32,
    held: i32,
}
impl Default for State {
    fn default() -> Self {
        Self {
            element: 0,
            selected: 0,
            held: -1,
        }
    }
}

pub(crate) struct Pal4MagicMenu {
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    layout: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    tree: RefCell<Option<UiTree>>,
    state: RefCell<State>,
}

ComObject_Pal4MagicMenu!(super::Pal4MagicMenu);

impl Pal4MagicMenu {
    pub fn create(
        game: ComRc<IPal4MenuState>,
        input: ComRc<IInputService>,
    ) -> ComRc<IPal4MagicMenu> {
        ComRc::from_object(Self {
            game,
            input,
            layout: RefCell::new(None),
            tree: RefCell::new(None),
            state: RefCell::new(State::default()),
        })
    }

    fn art(&self) -> NativeLayout {
        NativeLayout(self.layout.borrow().clone())
    }

    fn count(&self, element: i32, role: i32) -> i32 {
        if element == -1 {
            self.game.stunt_count(role)
        } else {
            self.game.magic_count(element)
        }
    }

    fn visible(&self, id: i32, role: i32, element: i32) -> bool {
        let Some(layout) = self.layout.borrow().clone() else {
            return true;
        };
        let name = layout.window_name(id);
        if let Some(i) = PICS.iter().position(|pic| *pic == name) {
            return element == i as i32;
        }
        let stunts = self.game.stunt_count(role);
        for row in 0..7 {
            if name == format!("Stuntpic{row}") || name == format!("BtnStunt{row}") {
                if element != -1 || row >= stunts {
                    return false;
                }
            }
        }
        let magics = if element >= 0 {
            self.game.magic_count(element)
        } else {
            0
        };
        for row in 0..6 {
            if name == format!("Magicpic{row}") && (element < 0 || row >= magics) {
                return false;
            }
        }
        let mut node = id;
        while node >= 0 {
            match layout.window_name(node) {
                "PanelStunt" => return element == -1,
                "PanelMagic" => return element >= 0,
                _ => {}
            }
            node = layout.window_parent(node);
        }
        true
    }

    fn hit(
        state: &mut State,
        key: i32,
        rect: Rect,
        enabled: bool,
        x: f32,
        y: f32,
        press: bool,
        release: bool,
    ) -> bool {
        if !enabled {
            return false;
        }
        if press && rect.contains(x, y) {
            state.held = key;
        }
        release && state.held == key && rect.contains(x, y)
    }

    fn draw_layout(
        &self,
        ui: &ComRc<IUiHost>,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        down: bool,
        role: i32,
        element: i32,
    ) {
        let layout = self.layout.borrow().clone();
        let (Some(layout), mut tree_guard) = (layout, self.tree.borrow_mut()) else {
            return;
        };
        let Some(tree) = tree_guard.as_mut() else {
            return;
        };
        sync_tree_visuals(tree, &layout);
        let elements_ok = self.game.magic_elements_granted();
        let learn_ok = self.game.magic_learn_granted();
        for node in tree.roots_mut() {
            node.visible = self.visible(node.id as i32, role, element);
            let mut enabled = true;
            let mut sel = false;
            if node.name == "BtnStunt" {
                enabled = learn_ok;
                sel = element == -1;
            }
            if let Some(e) = BUTTONS.iter().position(|button| *button == node.name) {
                enabled = elements_ok;
                sel = element == e as i32;
            }
            if let Some(suffix) = node.name.strip_prefix("BtnMagicPoint") {
                if let Ok(row) = suffix.parse::<i32>() {
                    if (0..6).contains(&row) {
                        let id = self.game.magic_id(element, row);
                        enabled = id > 0
                            && (self.game.magic_learned(role, id)
                                || self.game.can_learn_magic(role, id));
                    }
                }
            }
            node.enabled = enabled;
            if let ControlKind::Button { selected, .. } = &mut node.kind {
                *selected = sel;
            }
        }
        let pointer = UiPointer::new([ox + x * scale, oy + y * scale], down, false);
        tree.render(ui, [ox, oy], scale, pointer);
    }

    fn text(ui: &ComRc<IUiHost>, rect: Rect, value: &str, ox: f32, oy: f32, scale: f32, gray: f32) {
        if rect.w <= 0. || rect.h <= 0. {
            return;
        }
        let paint_ui = ui.clone();
        let value = value.to_owned();
        ui.clip_rect(
            ox + rect.x * scale,
            oy + rect.y * scale,
            ox + (rect.x + rect.w) * scale,
            oy + (rect.y + rect.h) * scale,
            ui_action(move || {
                paint_ui.text_at_native(
                    1,
                    ox + rect.x * scale,
                    oy + rect.y * scale,
                    13. * scale,
                    0.,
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

    fn formatted(
        &self,
        ui: &ComRc<IUiHost>,
        name: &str,
        value: &str,
        ox: f32,
        oy: f32,
        scale: f32,
    ) {
        let rect = self.art().rect(name);
        if rect.w <= 0. || rect.h <= 0. {
            return;
        }
        let paint_ui = ui.clone();
        let value = value.to_owned();
        ui.clip_rect(
            ox + rect.x * scale,
            oy + rect.y * scale,
            ox + (rect.x + rect.w) * scale,
            oy + (rect.y + rect.h) * scale,
            ui_action(move || {
                paint_ui.text_at_native_sc(
                    1,
                    ox + rect.x * scale,
                    oy + rect.y * scale,
                    13. * scale,
                    rect.w * scale,
                    10. * scale,
                    0.,
                    0.,
                    0.,
                    1.,
                    &value,
                )
            }),
        );
    }
}

impl IPal4MagicMenuImpl for Pal4MagicMenu {
    fn install(&self, layout: Option<ComRc<IUiLayoutHandle>>) {
        *self.tree.borrow_mut() = layout.as_ref().map(build_ui_tree);
        *self.layout.borrow_mut() = layout;
    }
    fn reset(&self) {
        *self.state.borrow_mut() = State::default();
    }

    fn tick(&self, role: i32) {
        let mut state = self.state.borrow_mut();
        let count = self.count(state.element, role);
        if state.selected >= count {
            state.selected = (count - 1).max(0);
        }
        if self.input.key_pressed(40) && state.selected > 0 {
            state.selected -= 1;
        }
        if self.input.key_pressed(42) && state.selected + 1 < count {
            state.selected += 1;
        }
        if state.element >= 0 && (self.input.key_pressed(51) || self.input.key_pressed(0)) {
            let id = self.game.magic_id(state.element, state.selected);
            if id > 0 && self.game.can_learn_magic(role, id) {
                self.game.learn_magic(role, id);
            }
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
        role: i32,
    ) -> i32 {
        let mut state = self.state.borrow_mut();
        let mut role_delta = 0;
        let art = self.art();
        if let Some(image) = usize::try_from(role).ok().and_then(|i| ROLES.get(i)) {
            art.image("StaticRoleName", 0, "zi0", image);
        }
        self.draw_layout(&ui, ox, oy, scale, x, y, down, role, state.element);
        if Self::hit(
            &mut state,
            4100,
            art.rect("BtnLeft"),
            true,
            x,
            y,
            press,
            release,
        ) {
            role_delta = -1;
        }
        if Self::hit(
            &mut state,
            4101,
            art.rect("BtnRight"),
            true,
            x,
            y,
            press,
            release,
        ) {
            role_delta = 1;
        }
        if art.0.is_none() {
            Self::text(
                &ui,
                art.rect("StaticRoleName"),
                self.game.member_name(role),
                ox,
                oy,
                scale,
                0.,
            );
        }
        if Self::hit(
            &mut state,
            4199,
            art.rect("BtnStunt"),
            self.game.magic_learn_granted(),
            x,
            y,
            press,
            release,
        ) {
            state.element = -1;
            state.selected = 0;
        }
        let elements_ok = self.game.magic_elements_granted();
        for (e, button) in BUTTONS.iter().enumerate() {
            if Self::hit(
                &mut state,
                4200 + e as i32,
                art.rect(button),
                elements_ok,
                x,
                y,
                press,
                release,
            ) {
                state.element = e as i32;
                state.selected = 0;
            }
        }
        if state.element == -1 {
            let count = self.game.stunt_count(role);
            if state.selected >= count {
                state.selected = (count - 1).max(0);
            }
            for row in 0..7 {
                if row >= count {
                    continue;
                }
                let id = self.game.stunt_id(role, row);
                if id <= 0 {
                    continue;
                }
                let r = art.rect(&format!("BtnStunt{row}"));
                if Self::hit(&mut state, 4500 + row, r, true, x, y, press, release) {
                    state.selected = row;
                }
                Self::text(
                    &ui,
                    Rect {
                        x: r.x + 4.,
                        y: r.y + 4.,
                        w: r.w - 4.,
                        h: r.h,
                    },
                    self.game.stunt_name(id),
                    ox,
                    oy,
                    scale,
                    0.,
                );
            }
            let id = self.game.stunt_id(role, state.selected);
            if id > 0 {
                self.formatted(
                    &ui,
                    "EditInfo",
                    self.game.stunt_description(id),
                    ox,
                    oy,
                    scale,
                );
                self.formatted(&ui, "EditProp", self.game.stunt_effect(id), ox, oy, scale);
            }
        } else {
            Self::text(
                &ui,
                art.rect("zi1"),
                &self
                    .game
                    .magic_element_used_points(role, state.element)
                    .to_string(),
                ox,
                oy,
                scale,
                0.,
            );
            Self::text(
                &ui,
                art.rect("zia"),
                &self.game.magic_total_points(role).to_string(),
                ox,
                oy,
                scale,
                0.,
            );
            Self::text(
                &ui,
                art.rect("zib"),
                &self.game.magic_remaining_points(role).to_string(),
                ox,
                oy,
                scale,
                0.,
            );
            let count = self.game.magic_count(state.element);
            if state.selected >= count {
                state.selected = (count - 1).max(0);
            }
            for row in 0..6 {
                if row >= count {
                    continue;
                }
                let id = self.game.magic_id(state.element, row);
                if id <= 0 {
                    continue;
                }
                let learned = self.game.magic_learned(role, id);
                let can_learn = self.game.can_learn_magic(role, id);
                let name = art.rect(&format!("StaticMagicName{row}"));
                let point = art.rect(&format!("BtnMagicPoint{row}"));
                if Self::hit(&mut state, 4300 + row, name, true, x, y, press, release) {
                    state.selected = row;
                }
                if Self::hit(
                    &mut state,
                    4400 + row,
                    point,
                    can_learn,
                    x,
                    y,
                    press,
                    release,
                ) {
                    state.selected = row;
                    self.game.learn_magic(role, id);
                }
                let gray = if learned || can_learn { 0. } else { 0.5 };
                Self::text(
                    &ui,
                    Rect {
                        x: name.x + 4.,
                        y: name.y + 4.,
                        w: name.w - 4.,
                        h: name.h,
                    },
                    self.game.magic_name(id),
                    ox,
                    oy,
                    scale,
                    gray,
                );
                let points = if learned {
                    "已学会".to_owned()
                } else {
                    self.game.magic_need_point(id).to_string()
                };
                Self::text(
                    &ui,
                    Rect {
                        x: point.x + 28.,
                        y: point.y + 4.,
                        w: point.w - 28.,
                        h: point.h,
                    },
                    &points,
                    ox,
                    oy,
                    scale,
                    gray,
                );
            }
            let id = self.game.magic_id(state.element, state.selected);
            if id > 0 {
                self.formatted(
                    &ui,
                    "EditInfo",
                    self.game.magic_description(id),
                    ox,
                    oy,
                    scale,
                );
                self.formatted(&ui, "EditProp", self.game.magic_effect(id), ox, oy, scale);
            }
        }
        if !down {
            state.held = -1;
        }
        role_delta
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

    use radiance::input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge};
    use radiance_scripting::services::InputService;

    use super::super::{
        gameplay::{
            CharacterStats, GameplayCatalog, LevelDefinition, MagicDefinition, RoleDefinition,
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

    #[test]
    fn native_magic_menu_keyboard_selection_and_reset() {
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
        for id in 1..=2 {
            catalog.magics.insert(
                id,
                MagicDefinition {
                    id,
                    name: format!("Magic {id}"),
                    description: String::new(),
                    prop: String::new(),
                    element: 0,
                    need_total_used_point: 0,
                    need_point: 1,
                    parent_magic: 0,
                    attached_skill: 0,
                    consumed_mp: 0,
                    target: 0,
                    ai_cmd_type: 0,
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
        let menu = Pal4MagicMenu::create(game, InputService::create(input.clone()));
        let panel = menu.inner::<Pal4MagicMenu>();
        input.borrow().tap(Key::Down);
        menu.tick(0);
        assert_eq!(panel.state.borrow().selected, 1);
        input.borrow().end_frame();
        input.borrow().tap(Key::Down);
        menu.tick(0);
        assert_eq!(panel.state.borrow().selected, 1);
        panel.state.borrow_mut().element = -1;
        menu.reset();
        assert_eq!(panel.state.borrow().element, 0);
        assert_eq!(panel.state.borrow().selected, 0);
    }
}
