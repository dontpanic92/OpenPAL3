use std::cell::RefCell;

#[cfg(feature = "agent")]
use super::agent_ui_inspection::{BoundsSpace, InspectionCollector};
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiEvent, UiNodeInspection, UiPointer, UiTree, UiTreeFrame},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{build_ui_tree, set_node_sprite};

use super::{
    comdef::{IPal4MagicMenu, IPal4MagicMenuImpl, IPal4MenuState},
    native_ui::{
        ArtworkBindings, MenuFrameContext, MenuScreenAction, MenuScreenResult, NativeLayout, Rect,
        hit_button,
    },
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MagicAction {
    Role(i32),
    Element(i32),
    Stunt(i32),
    Spell(i32),
    Learn(i32),
}

struct MagicControls {
    tree: UiTree,
    actions: Vec<MagicAction>,
    artwork: ArtworkBindings,
}

impl MagicControls {
    fn new(layout: &NativeLayout, artwork: &UiTree) -> Self {
        let mut nodes = Vec::new();
        let mut actions = Vec::new();
        for node in artwork.roots() {
            let action = match node.name.as_str() {
                "BtnLeft" => Some(MagicAction::Role(-1)),
                "BtnRight" => Some(MagicAction::Role(1)),
                "BtnStunt" => Some(MagicAction::Element(-1)),
                name => BUTTONS
                    .iter()
                    .position(|button| *button == name)
                    .map(|index| MagicAction::Element(index as i32)),
            };
            if let Some(action) = action
                && matches!(node.kind, ControlKind::Button { .. })
            {
                let mut hit = hit_button(actions.len() as u32, &node.name, Rect::default());
                hit.rect = node.rect;
                nodes.push(hit);
                actions.push(action);
            }
        }
        let mut add = |name: String, action| {
            nodes.push(hit_button(actions.len() as u32, &name, layout.rect(&name)));
            actions.push(action);
        };
        for row in 0..7 {
            add(format!("BtnStunt{row}"), MagicAction::Stunt(row));
        }
        for row in 0..6 {
            add(format!("StaticMagicName{row}"), MagicAction::Spell(row));
            add(format!("BtnMagicPoint{row}"), MagicAction::Learn(row));
        }
        let tree = UiTree::from_roots(nodes);
        let rows = tree
            .roots()
            .iter()
            .zip(&actions)
            .filter_map(|(node, action)| {
                matches!(action, MagicAction::Stunt(_) | MagicAction::Learn(_))
                    .then_some(node.name.as_str())
            });
        let artwork = ArtworkBindings::new(
            "magicWindow",
            artwork,
            &tree,
            ["BtnLeft", "BtnRight", "BtnStunt"]
                .into_iter()
                .chain(BUTTONS)
                .chain(rows),
        );
        Self {
            tree,
            actions,
            artwork,
        }
    }

    fn prepare(
        &mut self,
        ui: &ComRc<IUiHost>,
        game: &ComRc<IPal4MenuState>,
        role: i32,
        element: i32,
        pointer: UiPointer,
    ) -> (UiTreeFrame, Option<MagicAction>) {
        for (node, &action) in self.tree.roots_mut().iter_mut().zip(&self.actions) {
            let id = match action {
                MagicAction::Stunt(row) if element == -1 => game.stunt_id(role, row),
                MagicAction::Spell(row) | MagicAction::Learn(row) if element >= 0 => {
                    game.magic_id(element, row)
                }
                _ => 0,
            };
            node.visible = match action {
                MagicAction::Stunt(_) | MagicAction::Spell(_) | MagicAction::Learn(_) => id > 0,
                _ => true,
            };
            node.enabled = match action {
                MagicAction::Element(-1) => game.magic_learn_granted(),
                MagicAction::Element(_) => game.magic_elements_granted(),
                MagicAction::Learn(_) => {
                    id > 0 && (game.magic_learned(role, id) || game.can_learn_magic(role, id))
                }
                _ => true,
            };
            node.set_selected(action == MagicAction::Element(element));
            node.binding_key = (id > 0).then_some((u64::from(role as u32) << 32) | id as u64);
        }
        let (frame, events) = self.tree.update_frame(ui, [0.; 2], [1.; 2], pointer, None);
        let action = if pointer.released {
            events.into_iter().find_map(|event| match event {
                UiEvent::Clicked { id, .. } => self.actions.get(id as usize).copied(),
                _ => None,
            })
        } else {
            None
        };
        (frame, action)
    }
}

struct State {
    element: i32,
    selected: i32,
}
impl Default for State {
    fn default() -> Self {
        Self {
            element: 0,
            selected: 0,
        }
    }
}

pub(crate) struct Pal4MagicMenu {
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    layout: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    tree: RefCell<Option<UiTree>>,
    controls: RefCell<Option<MagicControls>>,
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
            controls: RefCell::new(None),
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

    fn draw_layout(
        &self,
        ui: &ComRc<IUiHost>,
        ox: f32,
        oy: f32,
        scale: f32,
        role: i32,
        element: i32,
        controls: Option<(&MagicControls, &UiTreeFrame)>,
    ) {
        let mut tree_guard = self.tree.borrow_mut();
        let Some(tree) = tree_guard.as_mut() else {
            return;
        };
        for node in tree.roots_mut() {
            node.visible = self.visible(node.id as i32, role, element);
        }
        if let Some((controls, frame)) = controls {
            controls
                .artwork
                .paint(tree, ui, [ox, oy], scale, &controls.tree, frame);
        } else {
            tree.paint_artwork(ui, [ox, oy], scale, None, None);
        }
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
        let tree = layout.as_ref().map(build_ui_tree);
        *self.controls.borrow_mut() = tree
            .as_ref()
            .map(|tree| MagicControls::new(&NativeLayout(layout.clone()), tree));
        *self.tree.borrow_mut() = tree;
        *self.layout.borrow_mut() = layout;
    }
    fn reset(&self) {
        *self.state.borrow_mut() = State::default();
        if let Some(controls) = self.controls.borrow_mut().as_mut() {
            controls.tree.reset_pointer();
        }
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
        self.paint_inspected(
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
                    ..UiPointer::default()
                },
                clock: 0.,
            },
            role,
            None,
        )
        .role_delta()
    }
}

impl Pal4MagicMenu {
    pub(super) fn paint_screen(
        &self,
        frame: MenuFrameContext<'_>,
        role: i32,
        #[cfg(feature = "agent")] inspection: Option<&mut InspectionCollector<'_>>,
    ) -> MenuScreenResult {
        #[cfg(feature = "agent")]
        if let Some(inspection) = inspection {
            let mut nodes = Vec::new();
            let result = self.paint_inspected(frame, role, Some(&mut nodes));
            inspection.add_screen_layer("magic", &nodes, BoundsSpace::MenuLocal);
            return result;
        }
        self.paint_inspected(frame, role, None)
    }

    fn paint_inspected(
        &self,
        frame: MenuFrameContext<'_>,
        role: i32,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) -> MenuScreenResult {
        let MenuFrameContext {
            ui,
            origin: [ox, oy],
            scale,
            pointer,
            ..
        } = frame;
        let mut state = self.state.borrow_mut();
        state.selected = state
            .selected
            .min((self.count(state.element, role) - 1).max(0));
        let art = self.art();
        if let Some(image) = usize::try_from(role).ok().and_then(|i| ROLES.get(i))
            && let (Some(layout), Some(tree)) = (
                self.layout.borrow().as_ref(),
                self.tree.borrow_mut().as_mut(),
            )
        {
            set_node_sprite(tree, layout, "StaticRoleName", 0, "zi0", image);
        }
        let action = {
            let mut controls = self.controls.borrow_mut();
            if let Some(controls) = controls.as_mut() {
                let (frame, action) =
                    controls.prepare(ui, &self.game, role, state.element, pointer);
                self.draw_layout(
                    ui,
                    ox,
                    oy,
                    scale,
                    role,
                    state.element,
                    Some((controls, &frame)),
                );
                if let Some(nodes) = inspection {
                    *nodes = controls.tree.inspect_frame(&frame);
                    for node in nodes.iter_mut().filter(|node| node.visible) {
                        node.selected |= matches!(
                            controls.actions[node.id as usize],
                            MagicAction::Stunt(row) | MagicAction::Spell(row) if row == state.selected
                        );
                    }
                }
                action
            } else {
                self.draw_layout(ui, ox, oy, scale, role, state.element, None);
                None
            }
        };
        if art.0.is_none() {
            Self::text(
                ui,
                art.rect("StaticRoleName"),
                self.game.member_name(role),
                ox,
                oy,
                scale,
                0.,
            );
        }
        if state.element == -1 {
            let count = self.game.stunt_count(role);
            for row in 0..7 {
                if row >= count {
                    continue;
                }
                let id = self.game.stunt_id(role, row);
                if id <= 0 {
                    continue;
                }
                let r = art.rect(&format!("BtnStunt{row}"));
                Self::text(
                    ui,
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
                    ui,
                    "EditInfo",
                    self.game.stunt_description(id),
                    ox,
                    oy,
                    scale,
                );
                self.formatted(ui, "EditProp", self.game.stunt_effect(id), ox, oy, scale);
            }
        } else {
            Self::text(
                ui,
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
                ui,
                art.rect("zia"),
                &self.game.magic_total_points(role).to_string(),
                ox,
                oy,
                scale,
                0.,
            );
            Self::text(
                ui,
                art.rect("zib"),
                &self.game.magic_remaining_points(role).to_string(),
                ox,
                oy,
                scale,
                0.,
            );
            let count = self.game.magic_count(state.element);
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
                let gray = if learned || can_learn { 0. } else { 0.5 };
                Self::text(
                    ui,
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
                    ui,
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
                    ui,
                    "EditInfo",
                    self.game.magic_description(id),
                    ox,
                    oy,
                    scale,
                );
                self.formatted(ui, "EditProp", self.game.magic_effect(id), ox, oy, scale);
            }
        }
        // The entire release frame describes the state before its action.
        match action {
            Some(MagicAction::Role(role_delta)) => {
                return MenuScreenResult {
                    action: Some(MenuScreenAction::CycleRole(role_delta)),
                    ..MenuScreenResult::default()
                };
            }
            Some(MagicAction::Element(element)) => {
                state.element = element;
                state.selected = 0;
            }
            Some(MagicAction::Stunt(row) | MagicAction::Spell(row)) => state.selected = row,
            Some(MagicAction::Learn(row)) => {
                let id = self.game.magic_id(state.element, row);
                if self.game.can_learn_magic(role, id) {
                    state.selected = row;
                    self.game.learn_magic(role, id);
                }
            }
            None => {}
        }
        MenuScreenResult::default()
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

    #[test]
    #[ignore = "requires PAL4_ASSET_ROOT with the retail layouts"]
    fn stock_magic_menu_uses_retained_capture_for_art_and_learning() {
        for (fitted, scale) in super::super::native_ui::acceptance_viewports() {
            stock_magic_menu_capture_and_learning(fitted, scale);
        }
    }

    fn stock_magic_menu_capture_and_learning(fitted: Rect, scale: f32) {
        use crate::{
            loaders::cegui::ui_layout_handle::UiLayoutHandle,
            openpal4::platforms::tests::UnrenderedFactory,
        };
        use radiance_scripting::services::{
            texture_cache::ImguiTextureCache,
            ui_host_recording::{RecordingUiHost, UiCall},
        };

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let catalog = Rc::new(GameplayCatalog::load(&vfs).unwrap());
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        {
            let mut session = session.borrow_mut();
            session.install_catalog(catalog).unwrap();
            session.set_menu_host_available(true);
            for role in 0..2 {
                session.state_mut().set_in_team(role, true);
            }
            session.state_mut().grant_magic_system(true, true);
            assert!(session.request_menu(3, false));
        }
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let layout =
            UiLayoutHandle::try_create(&vfs, "/gamedata/ui/layouts/magicWindow.xml", cache)
                .unwrap();
        let art = NativeLayout(Some(layout.clone()));
        let game = Pal4MenuState::create(session);
        game.inner::<Pal4MenuState>().set_available(true);
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(NoInput),
        ))));
        let menu = Pal4MagicMenu::create(game.clone(), InputService::create(input));
        menu.install(Some(layout));
        let panel = menu.inner::<Pal4MagicMenu>();
        let (recording, ui) = RecordingUiHost::create();
        let inspected = RefCell::new(Vec::new());
        let paint = |[x, y]: [f32; 2], down, press, release, role| {
            recording.calls.borrow_mut().clear();
            panel.paint_inspected(
                MenuFrameContext {
                    ui: &ui,
                    origin: [fitted.x, fitted.y],
                    scale,
                    pointer: UiPointer {
                        x,
                        y,
                        down,
                        clicked: press,
                        released: release,
                        ..UiPointer::default()
                    },
                    clock: 0.,
                },
                role,
                Some(&mut inspected.borrow_mut()),
            )
        };
        let selected = |name: &str| {
            inspected
                .borrow()
                .iter()
                .any(|node| node.name == name && node.selected)
        };
        let painted_text = |text: &str| {
            recording
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == text))
        };
        let center = |name| {
            let r = art.rect(name);
            assert!(r.w > 0. && r.h > 0., "{name} has no hit rectangle");
            [r.x + r.w * 0.5, r.y + r.h * 0.5]
        };
        let fire_art = panel
            .tree
            .borrow()
            .as_ref()
            .unwrap()
            .roots()
            .iter()
            .find(|node| node.name == BUTTONS[1])
            .unwrap()
            .rect;
        let fire_sprite = || {
            let near = |a: f32, b: f32| (a - b).abs() < 0.01;
            recording
                .calls
                .borrow()
                .iter()
                .find_map(|call| match call {
                    UiCall::ImageRect {
                        x0,
                        y0,
                        x1,
                        y1,
                        u0,
                        v0,
                        u1,
                        v1,
                        ..
                    } if near(*x0, fitted.x + fire_art.x * scale)
                        && near(*y0, fitted.y + fire_art.y * scale)
                        && near(*x1 - *x0, fire_art.width * scale)
                        && near(*y1 - *y0, fire_art.height * scale) =>
                    {
                        Some([*u0, *v0, *u1, *v1])
                    }
                    _ => None,
                })
                .expect("missing Fire category artwork")
        };
        let spell = center("StaticMagicName1");
        let fire = [
            fire_art.x + fire_art.width * 0.5,
            fire_art.y + fire_art.height * 0.5,
        ];
        paint(spell, false, false, false, 0);
        let idle = fire_sprite();
        paint(spell, true, true, false, 0);
        paint(fire, true, false, false, 0);
        assert_eq!(fire_sprite(), idle, "a spell drag must not light up Fire");
        paint(fire, false, false, true, 0);
        assert_eq!(panel.state.borrow().element, 0);
        paint(fire, false, false, false, 0);
        assert_ne!(
            fire_sprite(),
            idle,
            "ordinary Fire hover uses its authored sprite"
        );
        paint(spell, true, true, false, 0);
        paint(spell, false, false, true, 0);
        assert_eq!(panel.state.borrow().selected, 1);
        assert!(selected("StaticMagicName0"));
        assert!(!game.magic_learned(0, game.magic_id(0, 1)));

        let (row, id) = (0..game.magic_count(0))
            .map(|row| (row, game.magic_id(0, row)))
            .find(|&(_, id)| game.can_learn_magic(0, id) && game.can_learn_magic(1, id))
            .expect("a Water spell learnable by both fixture roles");
        let point = center(&format!("BtnMagicPoint{row}"));
        let remaining = game.magic_remaining_points(0);
        paint(point, true, true, false, 0);
        assert!(!game.magic_learned(0, id));
        paint(point, false, false, true, 1);
        assert!(!game.magic_learned(0, id) && !game.magic_learned(1, id));
        paint(point, true, true, false, 0);
        paint(point, false, false, true, 0);
        assert!(game.magic_learned(0, id));
        assert!(!painted_text("已学会"));
        assert_eq!(
            game.magic_remaining_points(0),
            remaining - game.magic_need_point(id)
        );
        paint(point, false, false, false, 0);
        assert!(painted_text("已学会"));
        assert!(selected(&format!("StaticMagicName{row}")));

        let water = game.magic_name(game.magic_id(0, 0)).to_string();
        let fire_spell = game.magic_name(game.magic_id(1, 0)).to_string();
        paint(fire, false, false, false, 0);
        let hover = fire_sprite();
        paint(fire, true, true, false, 0);
        paint(fire, false, false, true, 0);
        assert_eq!(panel.state.borrow().element, 1);
        assert_eq!(fire_sprite(), hover);
        assert!(selected("BtnMagicWater") && !selected("BtnMagicFire"));
        assert!(painted_text(&water) && !painted_text(&fire_spell));
        paint(fire, false, false, false, 0);
        assert_ne!(fire_sprite(), hover);
        assert!(selected("BtnMagicFire") && painted_text(&fire_spell));
    }
}
