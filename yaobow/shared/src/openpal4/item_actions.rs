use radiance::ui::UiNodeInspection;
use std::cell::RefCell;

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiEvent, UiNode, UiPointer, UiRect, UiTree, UiTreeFrame, UiVisual},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::nine_slice_visual;

mod target_selector;
use target_selector::{TargetAction, TargetFrame, TargetSelector};

use super::{
    comdef::{IPal4ItemActions, IPal4ItemActionsImpl, IPal4MenuState},
    common_dialog::{DialogButtons, DialogResult, MenuDialogs},
    inventory_list::InventoryLayers,
    native_ui::{
        MenuFrameContext, NativeLayout, NativePainter, Rect, Sprite, confirmation_text,
        paint_region,
    },
};

enum ItemAction {
    Use,
    AskDiscard,
    ChooseTarget(i32),
    Cancel,
    Discard,
    Close,
}

pub(super) struct ItemActionCommand(ItemAction);

struct PopupButton {
    image: usize,
    text: &'static str,
    enabled: bool,
}

enum ItemActionPage {
    Popup {
        controls: UiTreeFrame,
        buttons: [PopupButton; 2],
    },
    Targets(TargetFrame),
    Dialog {
        buttons: DialogButtons,
        controls: Option<UiTreeFrame>,
        prompt: Option<&'static str>,
        text: String,
    },
}

impl ItemActionPage {
    fn blocker(&self) -> &'static str {
        match self {
            Self::Popup { .. } => "Item action popup",
            Self::Targets(_) => "Target selector",
            Self::Dialog {
                prompt: Some(_), ..
            } => "Discard confirmation",
            Self::Dialog { .. } => "Item action feedback",
        }
    }
}

const DIALOG_ORIGIN: [f32; 2] = [263.5, 230.];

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
    cursor: ActionCursor,
    message: String,
}

struct ActionCursor {
    focus: i32,
    pointer: Option<[f32; 2]>,
}

impl ActionCursor {
    fn move_pointer(&mut self, x: f32, y: f32) -> bool {
        self.pointer
            .replace([x, y])
            .is_some_and(|previous| previous != [x, y])
    }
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
            cursor: ActionCursor {
                focus: -1,
                pointer: None,
            },
            message: String::new(),
        }
    }
}

struct Artwork {
    buttons: Vec<Sprite>,
}

impl Default for Artwork {
    fn default() -> Self {
        Self {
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
    targets: RefCell<TargetSelector>,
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
            popup_tree: RefCell::new(UiTree::from_roots(vec![{
                let mut root = UiNode::new(
                    2,
                    "ItemActionPopup",
                    UiRect::new(0., 0., 76., 66.),
                    ControlKind::Panel,
                );
                root.children = ["UseOrEquip", "Discard"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, name)| {
                        let mut button = UiNode::new(
                            i as u32,
                            name,
                            UiRect::new(6., 5. + i as f32 * 28., 63., 28.),
                            ControlKind::Button {
                                selected: false,
                                hover_sound: None,
                                click_sound: None,
                            },
                        );
                        button.custom_paint = true;
                        button
                    })
                    .collect();
                root
            }])),
            targets: RefCell::new(TargetSelector::default()),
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
        self.targets.borrow_mut().reset_capture();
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
            self.targets
                .borrow()
                .reset_focus(&self.game, &mut state.cursor);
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
            self.targets
                .borrow_mut()
                .open(&self.game, &mut state.cursor);
        } else {
            let ok = self
                .game
                .use_item_in_category(state.role, state.item, state.category);
            self.finish(state, ok, "目前无法使用");
        }
    }

    fn apply_action(&self, state: &mut State, action: ItemAction) {
        match action {
            ItemAction::Use if state.mode == 0 => self.use_item(state),
            ItemAction::AskDiscard if state.mode == 0 && self.game.can_discard(state.item) => {
                self.set_mode(state, 2);
            }
            ItemAction::ChooseTarget(role) if state.mode == 1 => self.confirm_target(state, role),
            ItemAction::Cancel => {
                self.cancel_state(state);
            }
            ItemAction::Discard if state.mode == 2 => {
                let ok = self.game.discard(state.item);
                state.rebuild = ok;
                self.finish(state, ok, "当前无法操作");
            }
            ItemAction::Close => {
                self.set_mode(state, -1);
                state.rebuild = false;
                state.detail = 0;
            }
            _ => {}
        }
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
        self.popup_tree.borrow_mut().root_mut().visual = dialog
            .as_ref()
            .map(|d| nine_slice_visual(d, "duihuakuang0", "wentikuang", 17.0))
            .unwrap_or(UiVisual::None);
        art.buttons = (0..3)
            .map(|i| popup_art.sprite("duihuakuang0", &format!("wentikuanganniu{}b", i + 1)))
            .collect();
        self.targets.borrow_mut().install(targets);
        *self.dialogs.borrow_mut() = MenuDialogs::install(dialog.clone(), "item action")
            .map(|dialogs| dialogs.with_message(37.));
        *self._dialog_owner.borrow_mut() = dialog;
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
        state.cursor.pointer = None;
        state.cursor.focus = if self.enabled(&state) {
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
            let role = self
                .targets
                .borrow_mut()
                .tick(&self.game, &self.input, &mut state.cursor);
            if let Some(role) = role {
                self.apply_action(&mut state, ItemAction::ChooseTarget(role));
            }
            return;
        }
        if state.mode != 0 {
            return;
        }
        if self.input.key_pressed(40) || self.input.key_pressed(42) {
            for step in 1..3 {
                let candidate = (state.cursor.focus + step) % 2;
                let enabled = if candidate == 0 {
                    self.enabled(&state)
                } else {
                    self.game.can_discard(state.item)
                };
                if enabled {
                    state.cursor.focus = candidate;
                    break;
                }
            }
        }
        if self.input.key_pressed(51) {
            if state.cursor.focus == 0 {
                self.apply_action(&mut state, ItemAction::Use);
            } else if state.cursor.focus == 1 {
                self.apply_action(&mut state, ItemAction::AskDiscard);
            }
        } else if self.input.key_pressed(0) || self.input.key_pressed(44) {
            self.apply_action(&mut state, ItemAction::Use);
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
        let (_, command) = self.paint_screen(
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
            None,
        );
        if let Some(command) = command {
            self.commit(command);
        }
    }
}

impl Pal4ItemActions {
    pub(super) fn paint_screen(
        &self,
        frame: MenuFrameContext<'_>,
        inspection: Option<&mut InventoryLayers>,
    ) -> (Option<&'static str>, Option<ItemActionCommand>) {
        let Some((page, action)) = self.prepare_page(frame, &mut self.state.borrow_mut()) else {
            return (None, None);
        };
        let name = page.blocker();
        let nodes = inspection.map(|layers| &mut layers.modal.insert((name, Vec::new())).1);
        self.present_page(frame, &page, nodes);
        (Some(name), action.map(ItemActionCommand))
    }

    pub(super) fn commit(&self, ItemActionCommand(action): ItemActionCommand) {
        self.apply_action(&mut self.state.borrow_mut(), action);
    }

    fn prepare_page(
        &self,
        context: MenuFrameContext<'_>,
        state: &mut State,
    ) -> Option<(ItemActionPage, Option<ItemAction>)> {
        let MenuFrameContext {
            ui,
            origin: [ox, oy],
            scale,
            pointer:
                UiPointer {
                    x,
                    y,
                    clicked: press,
                    released: release,
                    ..
                },
            ..
        } = context;
        let mode = state.mode;
        if mode == 0 {
            let panel = Rect {
                x: state.x,
                y: state.y,
                w: 76.,
                h: 66.,
            };
            let moved = state.cursor.move_pointer(x, y);
            let buttons = [self.enabled(state), self.game.can_discard(state.item)];
            let mut tree = self.popup_tree.borrow_mut();
            let root = tree.root_mut();
            root.rect.x = panel.x;
            root.rect.y = panel.y;
            for (enabled, node) in buttons.into_iter().zip(&mut root.children) {
                node.enabled = enabled;
            }
            let (frame, events) = tree.update_frame(
                ui,
                context.origin,
                [scale; 2],
                context.screen_pointer(),
                None,
            );
            let controls = [0, 1].map(|i| frame.root_control_state(&tree.root().children[i]));
            if (moved || press)
                && let Some(control) = controls.iter().find(|control| control.hovered)
            {
                state.cursor.focus = control.id as i32;
            }
            let captured = controls.iter().any(|control| control.pressed);
            for node in &mut tree.root_mut().children {
                node.focused = node.id as i32 == state.cursor.focus;
            }
            let buttons = std::array::from_fn(|i| {
                let control = controls[i];
                let image = if !control.enabled || control.pressed {
                    2
                } else if !captured && state.cursor.focus == i as i32 {
                    1
                } else {
                    0
                };
                PopupButton {
                    image,
                    text: if i == 1 {
                        "丢弃"
                    } else if state.tab == 1 {
                        "使用"
                    } else {
                        "装备"
                    },
                    enabled: control.enabled,
                }
            });
            let action = if press && !panel.contains(x, y) {
                Some(ItemAction::Close)
            } else if release {
                events.into_iter().find_map(|event| match event {
                    UiEvent::Clicked { id: 0, .. } => Some(ItemAction::Use),
                    UiEvent::Clicked { id: 1, .. } => Some(ItemAction::AskDiscard),
                    _ => None,
                })
            } else {
                None
            };
            Some((
                ItemActionPage::Popup {
                    controls: frame,
                    buttons,
                },
                action,
            ))
        } else if mode == 1 {
            let (frame, action) = self.targets.borrow_mut().prepare(
                context,
                &self.game,
                state.item,
                &mut state.cursor,
            );
            let action = action.map(|action| match action {
                TargetAction::Close => ItemAction::Cancel,
                TargetAction::Choose(role) => ItemAction::ChooseTarget(role),
            });
            Some((ItemActionPage::Targets(frame), action))
        } else if mode == 2 || mode == 3 {
            let [dx, dy] = DIALOG_ORIGIN;
            let buttons = if mode == 3 {
                DialogButtons::Ok
            } else {
                DialogButtons::YesNo
            };
            let (controls, result) =
                self.dialogs
                    .borrow_mut()
                    .as_mut()
                    .map_or((None, None), |dialogs| {
                        let (frame, result) = dialogs.get_mut(buttons).resolve_pointer(
                            ui,
                            [ox + dx * scale, oy + dy * scale],
                            scale,
                            context.screen_pointer(),
                        );
                        (Some(frame), result)
                    });
            let (prompt, text) = if mode == 3 {
                (None, state.message.clone())
            } else {
                (
                    Some(if state.tab == 1 {
                        "确定要丢弃所有"
                    } else {
                        "确定要丢弃"
                    }),
                    self.game.item_name(state.item).to_owned(),
                )
            };
            let action = match result {
                Some(DialogResult::Yes) => Some(ItemAction::Discard),
                Some(DialogResult::Ok) => Some(ItemAction::Close),
                Some(DialogResult::No) => Some(ItemAction::Cancel),
                _ => None,
            };
            Some((
                ItemActionPage::Dialog {
                    buttons,
                    controls,
                    prompt,
                    text,
                },
                action,
            ))
        } else {
            None
        }
    }

    fn present_page(
        &self,
        context: MenuFrameContext<'_>,
        page: &ItemActionPage,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        match page {
            ItemActionPage::Popup { controls, buttons } => {
                let tree = self.popup_tree.borrow();
                if let Some(nodes) = inspection {
                    *nodes = tree.inspect_frame(controls);
                }
                let art = self.art.borrow();
                tree.paint_frame_with(context.ui, controls, &|_, ctx| {
                    let button = &buttons[ctx.id as usize];
                    let painter = NativePainter::for_node(context.ui, ctx);
                    let [w, h] = ctx.logical_size;
                    let r = Rect {
                        w,
                        h,
                        ..Rect::default()
                    };
                    if art.buttons.len() == 3 {
                        painter.sprite(&art.buttons[button.image], r);
                    }
                    painter.label(
                        Rect {
                            y: r.y + 7.,
                            h: 18.,
                            ..r
                        },
                        button.text,
                        if button.enabled { 0. } else { 0.3 },
                        true,
                    );
                });
            }
            ItemActionPage::Targets(frame) => {
                self.targets.borrow().present(context, frame, inspection)
            }
            ItemActionPage::Dialog {
                buttons,
                controls,
                prompt,
                text,
            } => {
                if let (Some(dialogs), Some(controls)) = (self.dialogs.borrow().as_ref(), controls)
                {
                    dialogs
                        .get(*buttons)
                        .present_message(context.ui, controls, *prompt, text, inspection);
                    return;
                }
                let [dx, dy] = DIALOG_ORIGIN;
                let bounds = Rect {
                    x: dx + 22.,
                    y: dy + 18.,
                    w: 232.,
                    h: 37.,
                };
                let mut node = paint_region(0, "DialogMessage", bounds);
                node.clip_custom_paint = false;
                let tree = UiTree::from_roots(vec![node]);
                let frame = tree.artwork_frame(context.origin, context.scale, None, None);
                tree.paint_frame_with(context.ui, &frame, &|_, ctx| {
                    let painter = NativePainter::for_node(context.ui, ctx);
                    let rect = Rect {
                        x: 0.,
                        y: 0.,
                        ..bounds
                    };
                    if let Some(prompt) = prompt {
                        confirmation_text(painter, rect, prompt, text);
                    } else {
                        painter.wrapped_label(rect, 0, [1.; 4], text);
                    }
                });
                if let Some(nodes) = inspection {
                    *nodes = tree.inspect_frame(&frame);
                }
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
        assert_eq!(
            menu.inner::<Pal4ItemActions>().state.borrow().cursor.focus,
            1
        );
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
        let panel = menu.inner::<Pal4ItemActions>();
        let (blocker, command) = panel.paint_screen(
            MenuFrameContext {
                ui: &ui,
                origin: [20., 30.],
                scale: 1.5,
                pointer: UiPointer {
                    x: 120.,
                    y: discard_y,
                    released: true,
                    ..UiPointer::default()
                },
                clock: 0.,
            },
            None,
        );
        assert_eq!(blocker, Some("Item action popup"));
        assert_eq!(menu.mode(), 0);
        panel.commit(command.expect("discard popup release command"));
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
            texture_cache::ImguiTextureCache,
            ui_host_recording::{RecordingUiHost, UiCall},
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
        let game = Pal4MenuState::create(session.clone());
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
        panel.art.borrow_mut().buttons = [101, 102, 103]
            .map(|texture| Sprite::from_parts(texture, [0., 0., 1., 1.]))
            .into();
        let (recording, ui) = RecordingUiHost::create();
        let frame = |[x, y]: [f32; 2], down, press, release| {
            menu.paint(ui.clone(), 20., 30., 1.5, x, y, down, press, release);
        };
        let click = |pos| {
            frame(pos, true, true, false);
            frame(pos, false, false, true);
        };
        let target = |name| {
            let r = panel.targets.borrow().rect(&game, name);
            assert!(r.w > 0. && r.h > 0.);
            [r.x + r.w * 0.5, r.y + r.h * 0.5]
        };
        let hp = game.member_value(2, 1);
        assert!(game.can_target(2, 3000));
        assert!(game.can_discard(3000));
        menu.open(1, 0, 3000, 100., 200., -1);
        frame([120., 212.], true, true, false);
        recording.calls.borrow_mut().clear();
        frame([120., 240.], true, false, false);
        let images: Vec<_> = recording
            .calls
            .borrow()
            .iter()
            .filter_map(|call| match call {
                UiCall::ImageRect { texture_com_id, .. } => Some(*texture_com_id),
                _ => None,
            })
            .collect();
        assert_eq!(images, [103, 101]);
        frame([120., 240.], false, false, true);
        assert_eq!(menu.mode(), 0);
        click([120., 212.]);
        assert_eq!(menu.mode(), 1);
        let close = [352.5, 438.];
        frame(close, false, false, true);
        assert_eq!(menu.mode(), 1);
        click(close);
        assert!(!menu.active());
        assert_eq!(game.item_quantity(3000), 1);
        menu.open(1, 0, 3000, 100., 200., -1);
        click([120., 212.]);
        assert_eq!(menu.mode(), 1);
        {
            let mut session = session.borrow_mut();
            session.state_mut().set_in_team(1, true);
            session.state_mut().set_in_team(3, true);
        }
        recording.set_display_size(1200, 720);
        recording.calls.borrow_mut().clear();
        let context = MenuFrameContext::from_viewport(&ui, false, false, 0.).unwrap();
        let (blocker, command) = panel.paint_screen(context, None);
        assert_eq!(blocker, Some("Target selector"));
        assert!(command.is_none());
        let caption = format!("{}/{}", hp, game.member_value(2, 2));
        assert!(recording.calls.borrow().iter().any(|call| matches!(
            call, UiCall::TextAt { x, y, s, .. }
                if *x == 600. && (*y - 375.6).abs() < 0.001 && s == &caption
        )));
        {
            let mut session = session.borrow_mut();
            session.state_mut().set_in_team(1, false);
            session.state_mut().set_in_team(3, false);
        }
        frame(target("BtnRole2"), false, false, true);
        assert_eq!(menu.mode(), 1);
        frame(target("BtnRole0"), true, true, false);
        frame(target("BtnRole2"), true, false, false);
        assert_eq!(panel.state.borrow().cursor.focus, 0);
        frame(target("BtnRole2"), false, false, true);
        assert_eq!(panel.state.borrow().cursor.focus, 0);
        assert_eq!(menu.mode(), 1);
        assert_eq!(game.item_quantity(3000), 1);
        click(target("BtnRole0"));
        assert_eq!(menu.mode(), 3);
        assert_eq!(game.item_quantity(3000), 1);
        assert_eq!(game.member_value(2, 1), hp);

        assert!(menu.cancel());
        assert_eq!(menu.mode(), 0);
        click([120., 212.]);
        let [x, y] = target("BtnRole2");
        let mut layers = InventoryLayers::default();
        let (blocker, command) = panel.paint_screen(
            MenuFrameContext {
                ui: &ui,
                origin: [20., 30.],
                scale: 1.5,
                pointer: UiPointer {
                    x,
                    y,
                    down: true,
                    clicked: true,
                    ..UiPointer::default()
                },
                clock: 0.,
            },
            Some(&mut layers),
        );
        assert_eq!(blocker, Some("Target selector"));
        assert!(command.is_none());
        let (_, nodes) = layers.modal.take().unwrap();
        let role = nodes.iter().find(|node| node.name == "BtnRole2").unwrap();
        assert!(role.captured && role.bounds.contains(20. + x * 1.5, 30. + y * 1.5));
        assert_eq!(game.item_quantity(3000), 1);
        let (blocker, command) = panel.paint_screen(
            MenuFrameContext {
                ui: &ui,
                origin: [20., 30.],
                scale: 1.5,
                pointer: UiPointer {
                    x,
                    y,
                    released: true,
                    ..UiPointer::default()
                },
                clock: 0.,
            },
            Some(&mut layers),
        );
        assert_eq!(blocker, Some("Target selector"));
        assert_eq!(layers.modal.unwrap().0, "Target selector");
        assert_eq!(menu.mode(), 1);
        assert_eq!(game.item_quantity(3000), 1);
        assert_eq!(game.member_value(2, 1), hp);
        panel.commit(command.expect("target release command"));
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
        let (menu, game) = setup();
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

        menu.open(1, 0, DISCARDABLE, 100., 200., -1);
        click([120., 240.]);
        assert_eq!(menu.mode(), 2);
        frame(yes, true, true, false);
        let [x, y] = yes;
        let (blocker, command) = panel.paint_screen(
            MenuFrameContext {
                ui: &ui,
                origin: [20., 30.],
                scale: 1.5,
                pointer: UiPointer {
                    x,
                    y,
                    released: true,
                    ..UiPointer::default()
                },
                clock: 0.,
            },
            None,
        );
        assert_eq!(blocker, Some("Discard confirmation"));
        assert_eq!(menu.mode(), 2);
        assert_eq!(game.item_quantity(DISCARDABLE), 1);
        assert!(!menu.rebuild_list());
        panel.commit(command.expect("discard release command"));
        assert_eq!(game.item_quantity(DISCARDABLE), 0);
        assert!(!menu.active());
        assert!(menu.rebuild_list());
    }
}
