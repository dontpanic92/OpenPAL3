use std::{cell::RefCell, rc::Rc};

#[cfg(feature = "agent")]
use super::agent_ui_inspection::{BoundsSpace, InspectionCollector};
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    input::Key,
    ui::{
        ControlKind, UiBoundList, UiEvent, UiNodeInspection, UiPaintContext, UiPointer, UiRect,
        UiTree, UiTreeFrame,
    },
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{build_ui_tree, set_node_sprite};

use super::{
    comdef::{IPal4ForgingMenu, IPal4ForgingMenuImpl, IPal4MenuState},
    common_dialog::{
        DialogButtons, DialogResult, MenuDialogs, PreparedDialogControls, modal_shade,
        paint_modal_shade,
    },
    menu_preview::PreparedPreview,
    native_ui::{
        ListChrome, MenuFrameContext, MenuListGeometry, MenuListState, MenuPreview,
        MenuScreenAction, MenuScreenResult, NativeLayout, NativeList, NativeListRow,
        NativeListStyle, NativePainter, NativeTable, NativeTextBlock, Rect, Sprite, group_nodes,
        hit_button, paint_region,
    },
};

const HEADER_LABELS: [&str; 5] = [
    "mingcheng",
    "leibie",
    "dengji",
    "xuyaoqianli",
    "xuyaolingxu",
];
const MODES: [&str; 3] = ["ButtonFound", "ButtonSmithery", "ButtonAddMagic"];
const RECIPE_ROW: u32 = 0x10000;
const EQUIPMENT_ROW: u32 = 0x20000;
const PRODUCT_CAPTION: u32 = 0x30000;
const EQUIPMENT_HEADER: u32 = PRODUCT_CAPTION + 1;
const EQUIPMENT_BODY: u32 = PRODUCT_CAPTION + 2;
const EQUIPMENT_INFO: u32 = PRODUCT_CAPTION + 3;
const EQUIPMENT_ATTR: u32 = PRODUCT_CAPTION + 4;
const RECIPE_HEADER: u32 = PRODUCT_CAPTION + 5;
const RECIPE_BODY: u32 = PRODUCT_CAPTION + 6;
const RECIPE_INFO: u32 = PRODUCT_CAPTION + 7;
const RECIPE_ATTR: u32 = PRODUCT_CAPTION + 8;
const ACT_CAPTION: u32 = PRODUCT_CAPTION + 9;
const PRODUCT_INFO: u32 = PRODUCT_CAPTION + 10;
const PRODUCT_ATTR: u32 = PRODUCT_CAPTION + 11;
const MODAL_SHADE: u32 = PRODUCT_CAPTION + 12;
const RECIPE_TABLE: u32 = PRODUCT_CAPTION + 13;
const EQUIPMENT_TABLE: u32 = PRODUCT_CAPTION + 14;
const SHOP_PREVIEW: u32 = PRODUCT_CAPTION + 15;

type PreparePreview<'a> = dyn Fn(MenuFrameContext<'_>, i32, Rect) -> Option<PreparedPreview> + 'a;
const RECIPE_SCROLLBAR: u32 = u32::MAX - 10;
const DIALOG_ORIGIN: [f32; 2] = [263.5, 230.];
const ROW_STYLE: NativeListStyle = NativeListStyle {
    brush_top: 2.,
    brush_height: 24.,
    separator_top: 25.,
    text_top: 8.,
    selection_uses_hover: false,
};

enum ForgingAction {
    Mode(i32),
    Role(i32),
    Recipe(i32),
    Equipment(i32),
    Activate(Activation),
    Dialog(DialogResult),
}

pub(super) struct ForgingCommand(ForgingAction);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Activation {
    role: i32,
    mode: i32,
    slot: i32,
    prescription: i32,
    equipment: Option<u64>,
}

struct ForgingControls {
    frame: UiTreeFrame,
    hovered_recipe: Option<i32>,
    hovered_equipment: Option<i32>,
}

struct ForgingTable {
    table: NativeTable<3>,
    list: NativeList,
}

struct ForgingPage {
    mode: i32,
    controls: Option<ForgingControls>,
    product: i32,
    product_caption: Option<String>,
    equipment: Option<ForgingTable>,
    recipes: ForgingTable,
    details: Vec<(u32, String)>,
    can_act: bool,
}

struct ForgingDialog {
    buttons: DialogButtons,
    controls: PreparedDialogControls,
    message: String,
}

#[derive(Default)]
struct ForgingArt {
    chrome: ListChrome,
    headers: [Sprite; 5],
}

pub(super) struct PreparedForging {
    tree: Option<Rc<UiTree>>,
    art: Rc<ForgingArt>,
    page: ForgingPage,
    preview: Option<PreparedPreview>,
    dialog: Option<ForgingDialog>,
}

impl PreparedForging {
    pub(super) fn paint(&self, ui: &ComRc<IUiHost>) {
        self.present(ui, None);
    }

    fn inspect_controls(&self, tree: &UiTree, frame: &UiTreeFrame) -> Vec<UiNodeInspection> {
        let mut nodes = tree.inspect_frame(frame);
        if let Some(preview) = self.preview.as_ref().filter(|preview| preview.texture != 0) {
            if let Some(node) = nodes.iter_mut().find(|node| node.id == SHOP_PREVIEW) {
                let gesture = preview.gesture_state();
                node.hovered = gesture.hovered;
                node.captured = gesture.pressed;
                node.interactive = true;
            }
        } else {
            nodes.retain(|node| node.id != SHOP_PREVIEW);
        }
        nodes
    }

    #[cfg(feature = "agent")]
    pub(super) fn inspect_shop(&self, collector: &mut InspectionCollector<'_>) {
        if let (Some(tree), Some(controls)) = (&self.tree, &self.page.controls) {
            let nodes = self.inspect_controls(tree, &controls.frame);
            collector.add_screen_layer("shop_smith", &nodes, BoundsSpace::Screen);
        }
        if let Some(dialog) = &self.dialog {
            let name = match dialog.buttons {
                DialogButtons::YesNo => "Smith confirmation",
                DialogButtons::Ok => "Smith feedback",
            };
            let nodes = dialog.controls.inspect();
            collector.add_modal("shop_smith_dialog", name, &nodes);
        }
    }

    fn present(&self, ui: &ComRc<IUiHost>, mut inspection: Option<&mut ForgingInspection>) {
        if let (Some(tree), Some(controls)) = (&self.tree, &self.page.controls) {
            tree.paint_frame_with(ui, &controls.frame, &|_, ctx| {
                if ctx.id == SHOP_PREVIEW {
                    if let Some(preview) =
                        self.preview.as_ref().filter(|preview| preview.texture != 0)
                    {
                        preview.paint(ui, None);
                    }
                } else {
                    Pal4ForgingMenu::paint_content(&self.art, ui, ctx, &self.page);
                }
            });
            if let Some(inspection) = inspection.as_mut() {
                inspection.controls = self.inspect_controls(tree, &controls.frame);
            }
        }
        if let Some(dialog) = &self.dialog {
            let nodes = inspection.map(|frame| {
                let name = match dialog.buttons {
                    DialogButtons::YesNo => "Forging confirmation",
                    DialogButtons::Ok => "Forging feedback",
                };
                &mut frame.modal.insert((name, Vec::new())).1
            });
            dialog.controls.paint_message(ui, &dialog.message, nodes);
        }
    }
}

#[derive(Default)]
struct ForgingInspection {
    controls: Vec<UiNodeInspection>,
    modal: Option<(&'static str, Vec<UiNodeInspection>)>,
}

fn list_geometry(list: Rect) -> MenuListGeometry {
    MenuListGeometry::new(list, 24.)
}

fn row_bounds(list: MenuListGeometry, slot: usize, scroll: f32) -> UiRect {
    let mut bounds = list.clipped(slot, scroll);
    bounds.x -= list.body.x;
    bounds.y -= list.body.y;
    bounds
}

fn install_content(tree: &mut UiTree, art: &NativeLayout) {
    let equipment = art.rect("ListEquipment");
    let recipes = art.rect("ListPrescription");
    for (id, name, bounds, clip) in [
        (
            PRODUCT_CAPTION,
            "ForgingProductCaption",
            art.rect("StaticEquipmentCaption"),
            false,
        ),
        (
            EQUIPMENT_HEADER,
            "ForgingEquipmentHeader",
            Rect {
                h: 28.,
                ..equipment
            },
            false,
        ),
        (
            EQUIPMENT_BODY,
            "ForgingEquipmentList",
            list_geometry(equipment).body,
            true,
        ),
        (
            EQUIPMENT_INFO,
            "ForgingEquipmentDescription",
            art.rect("EditEquipmentInfo"),
            true,
        ),
        (
            EQUIPMENT_ATTR,
            "ForgingEquipmentProperties",
            art.rect("EditEquipmentAttr"),
            true,
        ),
        (
            RECIPE_HEADER,
            "ForgingRecipeHeader",
            Rect { h: 28., ..recipes },
            false,
        ),
        (
            RECIPE_BODY,
            "ForgingRecipeList",
            list_geometry(recipes).body,
            true,
        ),
        (
            RECIPE_INFO,
            "ForgingRecipeDescription",
            art.rect("EditPrescriptionInfo"),
            true,
        ),
        (
            RECIPE_ATTR,
            "ForgingRecipeProperties",
            art.rect("EditPrescriptionAttr"),
            true,
        ),
        (
            PRODUCT_INFO,
            "ForgingProductDescription",
            art.rect("EditEquipmentInfo"),
            true,
        ),
        (
            PRODUCT_ATTR,
            "ForgingProductProperties",
            art.rect("EditEquipmentAttr"),
            true,
        ),
        (
            ACT_CAPTION,
            "ForgingActionCaption",
            art.rect("anniu1"),
            false,
        ),
    ] {
        let mut node = paint_region(id, name, bounds);
        node.clip_custom_paint = clip;
        if id == ACT_CAPTION
            && let Some(button) = tree.node_by_name_mut("anniu1")
        {
            node.rect.x -= button.rect.x;
            node.rect.y -= button.rect.y;
            button.children.push(node);
        } else {
            tree.push_root(node);
        }
    }
}

struct State {
    mode: i32,
    recipes: MenuListState,
    equip: i32,
    role: Option<i32>,
    activation: Option<Activation>,
    activation_version: u64,
    pending: Option<PendingSmith>,
    feedback: String,
}

#[derive(Clone, Copy)]
struct PendingSmith {
    role: i32,
    slot: i32,
    equipment_instance: u64,
    prescription: i32,
}

impl Default for State {
    fn default() -> Self {
        Self {
            mode: 0,
            recipes: MenuListState::default(),
            equip: 0,
            role: None,
            activation: None,
            activation_version: 0,
            pending: None,
            feedback: String::new(),
        }
    }
}

pub(crate) struct Pal4ForgingMenu {
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    layout: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    tree: RefCell<Option<Rc<UiTree>>>,
    recipes: RefCell<UiBoundList>,
    dialogs: RefCell<MenuDialogs>,
    artwork: RefCell<Rc<ForgingArt>>,
    state: RefCell<State>,
}

ComObject_Pal4ForgingMenu!(super::Pal4ForgingMenu);

impl Pal4ForgingMenu {
    pub fn create(
        game: ComRc<IPal4MenuState>,
        input: ComRc<IInputService>,
    ) -> ComRc<IPal4ForgingMenu> {
        ComRc::from_object(Self {
            game,
            input,
            layout: RefCell::new(None),
            tree: RefCell::new(None),
            recipes: RefCell::new(UiBoundList::new([])),
            dialogs: RefCell::new(MenuDialogs::fallback().with_message(45.)),
            artwork: RefCell::new(Rc::default()),
            state: RefCell::new(State::default()),
        })
    }

    fn art(&self) -> NativeLayout {
        NativeLayout(self.layout.borrow().clone())
    }

    fn product(&self, state: &State) -> i32 {
        if state.mode != 0 {
            return 0;
        }
        let count = self.game.prescription_count(0);
        if count <= 0 || state.recipes.selected >= count {
            return 0;
        }
        let id = self.game.prescription_id(0, state.recipes.selected);
        if id <= 0 {
            0
        } else {
            self.game.prescription_product(id)
        }
    }

    fn activate(&self, state: &mut State, role: i32, id: i32) {
        if state.mode == 0 {
            self.game.forge(id);
        } else if state.mode == 1 {
            if let Some(equipment_instance) = self.equipment_instance(role, state.equip) {
                self.reset_capture();
                state.pending = Some(PendingSmith {
                    role,
                    slot: state.equip,
                    equipment_instance,
                    prescription: id,
                });
            }
        } else {
            self.game.apply_smith(role, state.equip, id);
        }
    }

    fn equipment_instance(&self, role: i32, slot: i32) -> Option<u64> {
        self.game
            .inner::<super::menu_state::Pal4MenuState>()
            .equipped_handles(role)
            .get(slot as usize)
            .copied()
            .flatten()
    }

    fn can_activate(&self, state: &State, role: i32, prescription: i32) -> bool {
        prescription > 0
            && match state.mode {
                0 => self.game.can_forge(prescription),
                1 => {
                    self.equipment_instance(role, state.equip).is_some()
                        && self.game.can_apply_smith(role, state.equip, prescription)
                }
                _ => self.game.can_apply_smith(role, state.equip, prescription),
            }
    }

    fn activation(&self, state: &State, role: i32, prescription: i32) -> Activation {
        Activation {
            role,
            mode: state.mode,
            slot: state.equip,
            prescription,
            equipment: self.equipment_instance(role, state.equip),
        }
    }

    pub(super) fn commit(&self, role: i32, ForgingCommand(action): ForgingCommand) {
        self.apply_action(&mut self.state.borrow_mut(), role, action);
    }

    fn apply_action(&self, state: &mut State, role: i32, action: ForgingAction) {
        match action {
            ForgingAction::Mode(mode) => {
                state.mode = mode;
                state.recipes = MenuListState::default();
            }
            ForgingAction::Role(_) => unreachable!("role cycling belongs to the menu host"),
            ForgingAction::Recipe(index) => state.recipes.selected = index,
            ForgingAction::Equipment(slot) => state.equip = slot,
            ForgingAction::Activate(expected) => {
                let selected = self
                    .game
                    .prescription_id(state.mode, state.recipes.selected);
                if self.activation(state, role, selected) == expected
                    && self.can_activate(state, role, selected)
                {
                    self.activate(state, role, selected);
                }
            }
            ForgingAction::Dialog(DialogResult::Yes | DialogResult::Ok) => {
                self.confirm(state, role);
            }
            ForgingAction::Dialog(DialogResult::No) => {
                self.cancel_state(state);
            }
            ForgingAction::Dialog(DialogResult::Cancel) => {}
        }
    }

    fn reset_capture(&self) {
        if let Some(tree) = self.tree.borrow_mut().as_mut() {
            Rc::make_mut(tree).reset_pointer();
        }
        self.dialogs.borrow_mut().reset();
    }

    fn cancel_state(&self, state: &mut State) -> bool {
        if state.pending.is_none() && state.feedback.is_empty() {
            return false;
        }
        state.pending = None;
        state.feedback.clear();
        self.reset_capture();
        true
    }

    fn confirm(&self, state: &mut State, role: i32) {
        let pending = state.pending;
        self.cancel_state(state);
        if let Some(pending) = pending
            && (!self.is_current_target(state, role, pending)
                || !self
                    .game
                    .apply_smith(pending.role, pending.slot, pending.prescription))
        {
            state.feedback = "锻造失败。".into();
        }
    }

    fn is_current_target(&self, state: &State, role: i32, pending: PendingSmith) -> bool {
        role == pending.role
            && state.equip == pending.slot
            && self.equipment_instance(pending.role, pending.slot)
                == Some(pending.equipment_instance)
    }

    fn visible(&self, id: i32, mode: i32, has_eq_caption: bool) -> bool {
        let Some(layout) = self.layout.borrow().clone() else {
            return true;
        };
        let name = layout.window_name(id);
        if ["ImgDisusedMask", "StaticImageSystemBar", "anniu"].contains(&name) {
            return false;
        }
        if mode == 0 && ["ButtonLeft", "ButtonRight", "StaticEquipmentCaption"].contains(&name) {
            return false;
        }
        if mode > 0 && name == "StaticEquipmentCaption" && !has_eq_caption {
            return false;
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_controls(
        &self,
        context: MenuFrameContext<'_>,
        can_act: bool,
        has_eq_caption: bool,
        state: &mut State,
        activation: Activation,
        recipes: MenuListGeometry,
        count: i32,
        equipment: MenuListGeometry,
    ) -> Option<(ForgingControls, Option<ForgingAction>)> {
        let mut tree_guard = self.tree.borrow_mut();
        let tree = Rc::make_mut(tree_guard.as_mut()?);
        let mode = state.mode;
        let handles = self
            .game
            .inner::<super::menu_state::Pal4MenuState>()
            .equipped_handles(activation.role);
        if state.activation != Some(activation) {
            state.activation = Some(activation);
            state.activation_version = state.activation_version.wrapping_add(1);
        }
        let authored_count = self
            .layout
            .borrow()
            .as_ref()
            .map_or(0, |layout| layout.window_count());
        for id in 0..authored_count {
            let Some(node) = tree.node_mut(id as u32) else {
                continue;
            };
            node.visible = self.visible(node.id as i32, mode, has_eq_caption);
            let mut enabled = true;
            let mut sel = false;
            if let Some(m) = MODES.iter().position(|button| *button == node.name) {
                enabled = self.game.smith_mode_granted(m as i32);
                sel = mode == m as i32;
            }
            if node.name == "anniu1" {
                enabled = can_act;
                node.set_binding_key(Some(state.activation_version));
            }
            node.enabled = enabled;
            if let ControlKind::Button { selected, .. } = &mut node.kind {
                *selected = sel;
            }
        }
        recipes.relative_to(recipes.viewport).sync_scrollbar(
            tree,
            "__rx_scrollbar",
            count,
            state.recipes.scroll,
            true,
        );
        equipment.relative_to(equipment.viewport).sync_scrollbar(
            tree,
            "__eq_scrollbar",
            6,
            0.,
            mode > 0,
        );
        tree.node_mut(EQUIPMENT_BODY)
            .expect("installed equipment list")
            .visible = mode > 0;
        for (slot, handle) in handles.into_iter().enumerate() {
            let id = self.game.equipped_item(activation.role, slot as i32);
            let node = tree
                .node_mut(EQUIPMENT_ROW + slot as u32)
                .expect("installed equipment row");
            node.rect = row_bounds(equipment, slot, 0.);
            node.visible = mode > 0 && id > 0 && node.rect.width > 0. && node.rect.height > 0.;
            node.set_binding_key(
                node.visible
                    .then(|| handle.unwrap_or((1 << 63) | id as u64)),
            );
            node.set_selected(state.equip == slot as i32);
        }
        let mut first = self.bind_recipes(tree, recipes, state, count);
        let scroll_before = state.recipes.scroll;
        let pointer = context.screen_pointer();
        let (mut frame, events) = tree.update_frame(
            context.ui,
            context.origin,
            [context.scale; 2],
            UiPointer {
                wheel: 0.,
                ..pointer
            },
            None,
        );
        let mut action = None;
        for event in events {
            match event {
                UiEvent::Clicked { id, name, .. } if context.pointer.released => {
                    action = match name.as_str() {
                        "ButtonLeft" if mode > 0 => Some(ForgingAction::Role(-1)),
                        "ButtonRight" if mode > 0 => Some(ForgingAction::Role(1)),
                        "anniu1" => Some(ForgingAction::Activate(activation)),
                        _ if (EQUIPMENT_ROW..EQUIPMENT_ROW + 6).contains(&id) => {
                            Some(ForgingAction::Equipment((id - EQUIPMENT_ROW) as i32))
                        }
                        _ if (RECIPE_ROW..EQUIPMENT_ROW).contains(&id) => {
                            Some(ForgingAction::Recipe(first + (id - RECIPE_ROW) as i32))
                        }
                        _ => MODES
                            .iter()
                            .position(|button| *button == name)
                            .map(|mode| ForgingAction::Mode(mode as i32)),
                    };
                }
                UiEvent::ScrollChanged {
                    id: RECIPE_SCROLLBAR,
                    value,
                    ..
                } => {
                    state.recipes.set_scroll(recipes, count, value);
                }
                _ => {}
            }
        }
        if state.recipes.scroll != scroll_before {
            first = self.bind_recipes(tree, recipes, state, count);
            frame = tree.refresh_frame(context.ui, &frame, [pointer.x, pointer.y]);
        }
        let mut hovered_equipment = None;
        let mut hovered_recipe = None;
        for node in [RECIPE_BODY, EQUIPMENT_BODY]
            .into_iter()
            .filter_map(|id| tree.node(id))
            .flat_map(|node| &node.children)
        {
            if frame.root_control_state(node).hovered {
                if node.id >= EQUIPMENT_ROW {
                    hovered_equipment = Some((node.id - EQUIPMENT_ROW) as i32);
                } else {
                    hovered_recipe = Some(first + (node.id - RECIPE_ROW) as i32);
                }
            }
        }
        Some((
            ForgingControls {
                frame,
                hovered_recipe,
                hovered_equipment,
            },
            action,
        ))
    }

    fn bind_recipes(
        &self,
        tree: &mut UiTree,
        rows: MenuListGeometry,
        state: &State,
        count: i32,
    ) -> i32 {
        let visible = rows.visible(state.recipes.scroll, count as usize);
        let first = visible.start as i32;
        self.recipes
            .borrow()
            .bind_range(tree, visible, |tree, row| {
                let node = tree.node_mut(row.control).expect("installed recipe row");
                let index = row.item.map(|item| item as i32).unwrap_or(-1);
                let id = if index >= 0 {
                    self.game.prescription_id(state.mode, index)
                } else {
                    0
                };
                node.rect = row.item.map_or(UiRect::default(), |item| {
                    row_bounds(rows, item, state.recipes.scroll)
                });
                node.visible = id > 0 && node.rect.width > 0. && node.rect.height > 0.;
                node.set_selected(state.recipes.selected == index);
                node.visible
                    .then_some((state.mode as u64) << 32 | id as u64)
            });
        first
    }

    fn header(
        art: &ForgingArt,
        painter: NativePainter<'_>,
        list: Rect,
        table: &NativeTable<3>,
        labels: [usize; 3],
        label_widths: [f32; 3],
    ) {
        table.paint_header(
            painter,
            &art.chrome,
            Rect {
                x: list.x + 2.,
                y: list.y + 2.,
                w: (list.w - 36.).max(0.),
                h: 22.,
            },
            Rect {
                x: list.x + 2.,
                y: list.y + 24.,
                w: (list.w - 34.).max(0.),
                h: 4.,
            },
            std::array::from_fn(|i| (&art.headers[labels[i]], label_widths[i])),
            false,
        );
    }

    fn prepare_dialog(
        &self,
        context: MenuFrameContext<'_>,
        role: i32,
        state: &State,
    ) -> (ForgingDialog, Option<ForgingCommand>) {
        let buttons = if state.pending.is_some() {
            DialogButtons::YesNo
        } else {
            DialogButtons::Ok
        };
        let origin = std::array::from_fn(|i| context.origin[i] + DIALOG_ORIGIN[i] * context.scale);
        let (controls, result) = self.dialogs.borrow_mut().get_mut(buttons).prepare_pointer(
            context.ui,
            origin,
            context.scale,
            context.screen_pointer(),
        );
        let message = match state.pending {
            None => state.feedback.as_str(),
            Some(pending)
                if self.is_current_target(state, role, pending)
                    && self.game.prescription_need_potential(pending.prescription)
                        > self
                            .game
                            .equipped_potential_remaining(pending.role, pending.slot) =>
            {
                "灵蕴不足，锻造可能失败。确定继续？"
            }
            Some(_) => "确定要锻造？",
        };
        (
            ForgingDialog {
                buttons,
                controls,
                message: message.to_owned(),
            },
            result.map(|answer| ForgingCommand(ForgingAction::Dialog(answer))),
        )
    }

    fn prepare_tab(
        &self,
        context: MenuFrameContext<'_>,
        role: i32,
        state: &mut State,
    ) -> (ForgingPage, Option<ForgingAction>) {
        let art = self.art();
        let count = self.game.prescription_count(state.mode);
        let rx_list = art.rect("ListPrescription");
        let eq_list = art.rect("ListEquipment");
        let recipes = list_geometry(rx_list);
        let equipment = list_geometry(eq_list);
        let pointer = self
            .tree
            .borrow()
            .as_ref()
            .and_then(|tree| tree.node(RECIPE_TABLE))
            .map_or(context.pointer, |node| {
                recipes.pointer_in_group(node, context.pointer)
            });
        state.recipes.update_pointer(recipes, count, pointer);
        let selected = if count > 0 {
            self.game
                .prescription_id(state.mode, state.recipes.selected)
        } else {
            0
        };
        let product = if state.mode == 0 && selected > 0 {
            self.game.prescription_product(selected)
        } else {
            0
        };
        let can_act = self.can_activate(state, role, selected);
        let activation = self.activation(state, role, selected);
        if let (Some(layout), Some(tree)) = (
            self.layout.borrow().as_ref(),
            self.tree.borrow_mut().as_mut(),
        ) {
            set_node_sprite(
                Rc::make_mut(tree),
                layout,
                "StaticPrescriptionCaption",
                0,
                "zi0",
                match state.mode {
                    0 => "rongzhutupu",
                    1 => "duanyetupu",
                    _ => "zhulingtupu",
                },
            );
        }
        let mut has_eq_caption = false;
        if state.mode > 0 {
            let eq = self.game.equipped_item(role, state.equip);
            if eq > 0 {
                let kind = self.game.equipment_kind(eq);
                let image = match kind {
                    0 => "jian",
                    1 => "shuangjian",
                    2 => "qing",
                    3 => "toubufanju",
                    4 => "shengtifangju",
                    5 => "zhubufangju",
                    _ => "peidaia",
                };
                if let (Some(layout), Some(tree)) = (
                    self.layout.borrow().as_ref(),
                    self.tree.borrow_mut().as_mut(),
                ) {
                    set_node_sprite(
                        Rc::make_mut(tree),
                        layout,
                        "StaticEquipmentCaption",
                        0,
                        "zi0",
                        image,
                    );
                }
                has_eq_caption = true;
            }
        }
        let (controls, action) = self
            .resolve_controls(
                context,
                can_act,
                has_eq_caption,
                state,
                activation,
                recipes,
                count,
                equipment,
            )
            .map_or((None, None), |(controls, action)| (Some(controls), action));
        let product_caption = (product > 0).then(|| self.game.item_name(product).to_owned());
        let mut details = Vec::new();
        let equipment = (state.mode > 0).then(|| {
            let table = NativeTable {
                columns: [0.50, 0.395, 0.].map(|width| width * eq_list.w),
            };
            let body = equipment.body;
            let rows = if body.w > 0. && body.h > 0. {
                let [name_width, level_width, _] = table.columns;
                let level_x = name_width + (level_width - 18.) * 0.5;
                (0..6)
                    .filter_map(|slot| {
                        let id = self.game.equipped_item(role, slot);
                        (id > 0).then(|| NativeListRow {
                            top: equipment.top(slot as usize, 0.) - body.y,
                            selected: slot == state.equip,
                            hovered: controls
                                .as_ref()
                                .and_then(|controls| controls.hovered_equipment)
                                == Some(slot),
                            label: self.game.item_name(id).to_owned(),
                            leading_icon: None,
                            gray: 0.,
                            extra_cells: vec![(
                                level_x,
                                self.game.equipment_level_limit(role, id).to_string(),
                            )],
                        })
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let eq = self.game.equipped_item(role, state.equip);
            if eq > 0 {
                details.push((EQUIPMENT_INFO, self.game.item_description(eq).to_owned()));
                let effect = self.game.equipped_item_effect(role, state.equip);
                let summary = format!(
                    "剩余灵蕴：{}  已锻造：{}",
                    self.game.equipped_potential_remaining(role, state.equip),
                    self.game.equipped_forged_count(role, state.equip)
                );
                let attr = if effect.is_empty() {
                    summary
                } else {
                    format!("{effect}\n{summary}")
                };
                details.push((EQUIPMENT_ATTR, attr));
            }
            ForgingTable {
                table,
                list: NativeList {
                    body: Rect {
                        x: 0.,
                        y: 0.,
                        ..body
                    },
                    style: ROW_STYLE,
                    rows,
                },
            }
        });
        let list = rx_list;
        let table = NativeTable {
            columns: [
                0.50,
                if state.mode == 0 { 0.197 } else { 0.395 },
                if state.mode == 0 { 0.197 } else { 0. },
            ]
            .map(|width| width * list.w),
        };
        let body = recipes.body;
        let rows = if body.w > 0. && body.h > 0. {
            let game = &self.game;
            let (mode, selected, hovered, scroll) = (
                state.mode,
                state.recipes.selected,
                controls
                    .as_ref()
                    .and_then(|controls| controls.hovered_recipe),
                state.recipes.scroll,
            );
            let [name_width, middle_width, last_width] = table.columns;
            let middle = name_width;
            recipes
                .visible(scroll, count as usize)
                .map(|row| {
                    let index = row as i32;
                    let id = game.prescription_id(mode, index);
                    let extra_cells = if mode == 0 {
                        let product = game.prescription_product(id);
                        vec![
                            (
                                middle + (middle_width - 26.) * 0.5,
                                equipment_kind(game.equipment_kind(product)).to_owned(),
                            ),
                            (
                                middle + middle_width + (last_width - 18.) * 0.5,
                                game.equipment_level_limit(role, product).to_string(),
                            ),
                        ]
                    } else {
                        vec![(
                            middle + (middle_width - 18.) * 0.5,
                            game.prescription_need_potential(id).to_string(),
                        )]
                    };
                    NativeListRow {
                        top: recipes.top(row, scroll) - body.y,
                        selected: index == selected,
                        hovered: Some(index) == hovered,
                        label: game.prescription_name(id).to_owned(),
                        leading_icon: None,
                        gray: if mode == 0 && !game.can_forge(id) {
                            0.5
                        } else {
                            0.
                        },
                        extra_cells,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        if selected > 0 {
            details.push((
                RECIPE_INFO,
                self.game.prescription_description(selected).to_owned(),
            ));
            let price = self.game.prescription_price(selected);
            let effect = self.game.prescription_effect(selected);
            let attr = if state.mode == 1 {
                effect.to_owned()
            } else if effect.is_empty() {
                format!("费用：{price}")
            } else {
                format!("{effect}\n费用：{price}")
            };
            details.push((RECIPE_ATTR, attr));
            if product > 0 {
                details.push((PRODUCT_INFO, self.game.item_description(product).to_owned()));
                details.push((PRODUCT_ATTR, self.game.item_effect(product).to_owned()));
            }
        }
        (
            ForgingPage {
                mode: state.mode,
                controls,
                product,
                product_caption,
                equipment,
                recipes: ForgingTable {
                    table,
                    list: NativeList {
                        body: Rect {
                            x: 0.,
                            y: 0.,
                            ..body
                        },
                        style: ROW_STYLE,
                        rows,
                    },
                },
                details,
                can_act,
            },
            action,
        )
    }

    fn prepare_page_artwork(
        &self,
        context: MenuFrameContext<'_>,
        page: &mut ForgingPage,
        modal: bool,
    ) -> Option<Rc<UiTree>> {
        let controls = page.controls.as_mut()?;
        let mut holder = self.tree.borrow_mut();
        let snapshot = holder.as_mut()?;
        let tree = Rc::make_mut(snapshot);
        let mut visibility_changed = false;
        for id in PRODUCT_CAPTION..=MODAL_SHADE {
            let node = tree.node_mut(id).expect("installed Forging paint region");
            let visible = match node.id {
                MODAL_SHADE => modal,
                PRODUCT_CAPTION => page.product_caption.is_some(),
                EQUIPMENT_HEADER | EQUIPMENT_BODY => page.equipment.is_some(),
                EQUIPMENT_INFO | EQUIPMENT_ATTR | RECIPE_INFO | RECIPE_ATTR | PRODUCT_INFO
                | PRODUCT_ATTR => page.details.iter().any(|(id, _)| *id == node.id),
                _ => true,
            };
            visibility_changed |= visible != node.visible;
            node.visible = visible;
        }
        if visibility_changed {
            let pointer = context.screen_pointer();
            controls.frame =
                tree.refresh_frame(context.ui, &controls.frame, [pointer.x, pointer.y]);
        }
        Some(snapshot.clone())
    }

    fn paint_content(
        art: &ForgingArt,
        ui: &ComRc<IUiHost>,
        ctx: UiPaintContext,
        page: &ForgingPage,
    ) {
        let painter = NativePainter::for_node(ui, ctx);
        let [w, h] = ctx.logical_size;
        let bounds = Rect {
            w,
            h,
            ..Rect::default()
        };
        match ctx.id {
            MODAL_SHADE => paint_modal_shade(ui, ctx),
            PRODUCT_CAPTION if w > 0. && h > 0. => {
                if let Some(text) = &page.product_caption {
                    painter.font_label([0., 4.], w, 1, [0., 0., 0., 1.], text);
                }
            }
            EQUIPMENT_HEADER => {
                if let Some(equipment) = &page.equipment {
                    Self::header(
                        art,
                        painter,
                        bounds,
                        &equipment.table,
                        [0, 2, 0],
                        [37., 37., 0.],
                    );
                }
            }
            EQUIPMENT_BODY => {
                if let Some(equipment) = &page.equipment {
                    equipment
                        .table
                        .paint_list_content(painter, &art.chrome, &equipment.list);
                }
            }
            RECIPE_HEADER => {
                let label = match page.mode {
                    0 => 1,
                    1 => 3,
                    _ => 4,
                };
                Self::header(
                    art,
                    painter,
                    bounds,
                    &page.recipes.table,
                    [0, label, 2],
                    [37., if page.mode == 0 { 37. } else { 73. }, 37.],
                );
            }
            RECIPE_BODY => {
                page.recipes
                    .table
                    .paint_list_content(painter, &art.chrome, &page.recipes.list)
            }
            EQUIPMENT_INFO | EQUIPMENT_ATTR | RECIPE_INFO | RECIPE_ATTR | PRODUCT_INFO
            | PRODUCT_ATTR => {
                if let Some((_, text)) = page.details.iter().find(|(id, _)| *id == ctx.id) {
                    NativeTextBlock::paint_node(ui, ctx, 1, 10., text, 0.);
                }
            }
            ACT_CAPTION if w > 0. && h > 0. => {
                let label = match page.mode {
                    0 => "熔炼",
                    1 => "锻造",
                    _ => "注灵",
                };
                let gray = if page.can_act { 0. } else { 0.5 };
                painter.font_label([30., 4.], 0., 1, [gray, gray, gray, 1.], label);
            }
            _ => {}
        }
    }

    pub(super) fn paint_screen(
        &self,
        frame: MenuFrameContext<'_>,
        dialog_pointer: UiPointer,
        role: i32,
        #[cfg(feature = "agent")] inspection: Option<&mut InspectionCollector<'_>>,
    ) -> (MenuScreenResult, Option<ForgingCommand>) {
        #[cfg(feature = "agent")]
        if let Some(inspection) = inspection {
            let mut painted = ForgingInspection::default();
            let result = self.paint_native(frame, dialog_pointer, role, Some(&mut painted), None);
            inspection.add_screen_layer("forging", &painted.controls, BoundsSpace::Screen);
            if let Some((name, nodes)) = painted.modal {
                inspection.add_modal("forging_dialog", name, &nodes);
            }
            return result;
        }
        self.paint_native(frame, dialog_pointer, role, None, None)
    }

    #[cfg(test)]
    fn paint_shop_screen(
        &self,
        frame: MenuFrameContext<'_>,
        role: i32,
        preview: &PreparePreview<'_>,
    ) -> (MenuScreenResult, Option<ForgingCommand>) {
        self.paint_native(frame, frame.pointer, role, None, Some(preview))
    }

    fn paint_native(
        &self,
        context: MenuFrameContext<'_>,
        dialog_pointer: UiPointer,
        role: i32,
        inspection: Option<&mut ForgingInspection>,
        prepare_preview: Option<&PreparePreview<'_>>,
    ) -> (MenuScreenResult, Option<ForgingCommand>) {
        let (frame, result, command) =
            self.prepare_screen(context, dialog_pointer, role, prepare_preview, None);
        frame.present(context.ui, inspection);
        (result, command)
    }

    pub(super) fn prepare_shop_screen(
        &self,
        context: MenuFrameContext<'_>,
        role: i32,
        escape: bool,
        preview: &PreparePreview<'_>,
    ) -> (PreparedForging, MenuScreenResult, Option<ForgingCommand>) {
        let key_command = self.keyboard_command(role, escape);
        self.prepare_screen(context, context.pointer, role, Some(preview), key_command)
    }

    fn prepare_screen(
        &self,
        context: MenuFrameContext<'_>,
        dialog_pointer: UiPointer,
        role: i32,
        prepare_preview: Option<&PreparePreview<'_>>,
        key_command: Option<ForgingCommand>,
    ) -> (PreparedForging, MenuScreenResult, Option<ForgingCommand>) {
        let mut state = self.state.borrow_mut();
        if state.role != Some(role) {
            self.reset_capture();
            state.role = Some(role);
        }
        let modal = state.pending.is_some() || !state.feedback.is_empty();
        let controls = if modal || key_command.is_some() {
            context.with_pointer(UiPointer::disabled())
        } else {
            context
        };
        let (mut page, action) = self.prepare_tab(controls, role, &mut state);
        let dialog_pointer = if key_command.is_some() {
            UiPointer::disabled()
        } else {
            dialog_pointer
        };
        let (dialog, dialog_command) = modal
            .then(|| self.prepare_dialog(context.with_pointer(dialog_pointer), role, &state))
            .map_or((None, None), |(dialog, command)| (Some(dialog), command));
        drop(state);
        let region = self.tree.borrow().as_ref().and_then(|tree| {
            let node = tree.roots().iter().find(|node| node.id == SHOP_PREVIEW)?;
            let bounds = tree.screen_rect(SHOP_PREVIEW, [0.; 2], 1.)?;
            (node.visible && bounds.width > 0. && bounds.height > 0.).then_some((
                Rect {
                    x: bounds.x,
                    y: bounds.y,
                    w: bounds.width,
                    h: bounds.height,
                },
                node.enabled,
            ))
        });
        let preview = region.and_then(|(area, enabled)| {
            let frame = if enabled {
                controls
            } else {
                controls.with_pointer(UiPointer::disabled())
            };
            prepare_preview.and_then(|prepare| prepare(frame, page.product, area))
        });
        let mut result = MenuScreenResult {
            preview: region
                .filter(|_| page.product > 0)
                .map(|(area, _)| MenuPreview::Show {
                    item: page.product,
                    area,
                }),
            ..MenuScreenResult::default()
        };
        let command = if modal {
            key_command.or(dialog_command)
        } else if let Some(ForgingAction::Role(direction)) = action {
            result.action = Some(MenuScreenAction::CycleRole(direction));
            None
        } else {
            key_command.or_else(|| action.map(ForgingCommand))
        };
        let tree = self.prepare_page_artwork(controls, &mut page, modal);
        (
            PreparedForging {
                tree,
                art: self.artwork.borrow().clone(),
                page,
                preview,
                dialog,
            },
            result,
            command,
        )
    }

    fn keyboard_command(&self, role: i32, escape: bool) -> Option<ForgingCommand> {
        let mut state = self.state.borrow_mut();
        let accept =
            self.input.key_pressed(Key::Enter as i32) || self.input.key_pressed(Key::Space as i32);
        if state.pending.is_some() || !state.feedback.is_empty() {
            return (escape || accept).then(|| {
                ForgingCommand(ForgingAction::Dialog(if escape {
                    DialogResult::No
                } else if state.pending.is_none() {
                    DialogResult::Ok
                } else {
                    DialogResult::Yes
                }))
            });
        }
        let count = self.game.prescription_count(state.mode);
        state.recipes.navigate(
            list_geometry(self.art().rect("ListPrescription")),
            count,
            self.input.key_pressed(Key::Up as i32),
            self.input.key_pressed(Key::Down as i32),
        );
        if !accept {
            return None;
        }
        let id = self
            .game
            .prescription_id(state.mode, state.recipes.selected);
        self.can_activate(&state, role, id)
            .then(|| ForgingCommand(ForgingAction::Activate(self.activation(&state, role, id))))
    }
}

fn equipment_kind(kind: i32) -> &'static str {
    match kind {
        0 => "剑",
        1 => "双剑",
        2 => "琴",
        3 => "头部",
        4 => "身体",
        5 => "足部",
        6 => "佩戴",
        _ => "",
    }
}

impl IPal4ForgingMenuImpl for Pal4ForgingMenu {
    fn install(
        &self,
        layout: Option<ComRc<IUiLayoutHandle>>,
        dialog: Option<ComRc<IUiLayoutHandle>>,
    ) {
        let art = NativeLayout(layout.clone());
        art.image("zuozi", 0, "zi0", "zhuzao");
        *self.artwork.borrow_mut() = Rc::new(ForgingArt {
            chrome: ListChrome::from_window(&art, "ListPrescription"),
            headers: HEADER_LABELS.map(|image| art.sprite("zi0", image)),
        });
        let recipe_slots = list_geometry(art.rect("ListPrescription")).slots();
        let recipes = RECIPE_ROW..RECIPE_ROW + recipe_slots;
        *self.recipes.borrow_mut() = UiBoundList::new(recipes.clone());
        *self.tree.borrow_mut() = layout.as_ref().map(|l| {
            let mut tree = build_ui_tree(l);
            // Some authored controls, including anniu1, have bounds but no draw command.
            for name in MODES
                .into_iter()
                .chain(["ButtonLeft", "ButtonRight", "anniu1"])
            {
                if let Some(node) = tree.node_by_name_mut(name) {
                    if !matches!(node.kind, ControlKind::Button { .. }) {
                        node.kind = hit_button(node.id, name, Rect::default()).kind;
                    }
                } else if let Some(id) = art.find(name) {
                    tree.push_root(hit_button(id as u32, name, art.rect(name)));
                } else {
                    log::warn!("PAL4 forging layout is missing {name}");
                }
            }
            for (idx, (node_name, win_name)) in [
                ("__rx_scrollbar", "ListPrescription"),
                ("__eq_scrollbar", "ListEquipment"),
            ]
            .into_iter()
            .enumerate()
            {
                list_geometry(art.rect(win_name)).install_scrollbar(
                    &mut tree,
                    l,
                    RECIPE_SCROLLBAR - idx as u32,
                    node_name,
                    "ListPrescription",
                );
            }
            install_content(&mut tree, &art);
            tree.push_root(paint_region(
                SHOP_PREVIEW,
                "ShopSmithPreview",
                art.rect("ListEquipment"),
            ));
            tree.push_root(modal_shade(MODAL_SHADE, "ForgingModalShade"));
            tree.node_mut(RECIPE_BODY)
                .expect("installed recipe list")
                .children
                .extend(recipes.map(|id| {
                    hit_button(
                        id,
                        &format!("RecipeRow{}", id - RECIPE_ROW),
                        Rect::default(),
                    )
                }));
            tree.node_mut(EQUIPMENT_BODY)
                .expect("installed equipment list")
                .children
                .extend((0..6).map(|slot| {
                    hit_button(
                        EQUIPMENT_ROW + slot,
                        &format!("EquipmentRow{slot}"),
                        Rect::default(),
                    )
                }));
            let mut nodes = tree.roots().to_vec();
            for (id, name, window, header, body, bar) in [
                (
                    RECIPE_TABLE,
                    "ForgingRecipeTable",
                    "ListPrescription",
                    RECIPE_HEADER,
                    RECIPE_BODY,
                    RECIPE_SCROLLBAR,
                ),
                (
                    EQUIPMENT_TABLE,
                    "ForgingEquipmentTable",
                    "ListEquipment",
                    EQUIPMENT_HEADER,
                    EQUIPMENT_BODY,
                    RECIPE_SCROLLBAR - 1,
                ),
            ] {
                let ancestor = art.find(window);
                group_nodes(&mut nodes, id, name, art.rect(window), |node| {
                    [header, body, bar].contains(&node.id)
                        || ancestor.is_some_and(|id| art.is_under(node.id, id))
                });
            }
            Rc::new(UiTree::from_roots(nodes))
        });
        *self.dialogs.borrow_mut() = MenuDialogs::install(dialog, "forging")
            .unwrap_or_else(|| {
                log::warn!("PAL4 Forging: using retained fallback dialog controls");
                MenuDialogs::fallback()
            })
            .with_message(45.);
        *self.layout.borrow_mut() = layout;
    }
    fn preview_product_id(&self) -> i32 {
        self.product(&self.state.borrow())
    }
    fn reset(&self) {
        *self.state.borrow_mut() = State::default();
        self.reset_capture();
    }
    fn captures_input(&self) -> bool {
        let state = self.state.borrow();
        state.pending.is_some() || !state.feedback.is_empty()
    }
    fn cancel(&self) -> bool {
        self.cancel_state(&mut self.state.borrow_mut())
    }
    fn tick(&self, role: i32) {
        if let Some(command) = self.keyboard_command(role, false) {
            self.commit(role, command);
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
        let pointer = UiPointer {
            x,
            y,
            down,
            clicked: press,
            released: release,
            wheel: ui.mouse_wheel(),
            ..UiPointer::default()
        };
        let (result, command) = self.paint_native(
            MenuFrameContext {
                ui: &ui,
                origin: [ox, oy],
                scale,
                pointer,
                clock: 0.,
            },
            pointer,
            role,
            None,
            None,
        );
        if let Some(command) = command {
            self.commit(role, command);
        }
        result.role_delta()
    }
}

#[cfg(test)]
mod tests {
    const PENDING: PendingSmith = PendingSmith {
        role: 0,
        slot: 0,
        equipment_instance: 1,
        prescription: 7,
    };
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

    fn setup() -> ComRc<IPal4ForgingMenu> {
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
        Pal4ForgingMenu::create(game, InputService::create(Rc::new(RefCell::new(NoInput))))
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_forging_routes_bound_rows_and_commits_after_paint() {
        for (fitted, scale) in super::super::native_ui::acceptance_viewports() {
            stock_forging_bound_rows_and_transactions(fitted, scale);
        }
    }

    fn stock_forging_bound_rows_and_transactions(fitted: Rect, scale: f32) {
        use crate::{
            loaders::cegui::ui_layout_handle::UiLayoutHandle,
            openpal4::{gameplay::PrescriptionDefinition, platforms::tests::UnrenderedFactory},
        };
        use radiance_scripting::services::{
            texture_cache::ImguiTextureCache,
            ui_host_recording::{RecordingUiHost, UiCall},
        };

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let mut catalog = GameplayCatalog::load(&vfs).unwrap();
        let weapon = catalog
            .equipment
            .values()
            .find(|item| item.kind as usize == 0)
            .unwrap()
            .id;
        let hat = catalog
            .equipment
            .values()
            .find(|item| item.kind as usize == 3 && item.forge_potential >= 1)
            .unwrap()
            .id;
        let recipe = |id, kind, product_id| PrescriptionDefinition {
            id,
            name: format!("Recipe-{id}"),
            description: format!("Details-{id}"),
            property: String::new(),
            kind,
            equip_types: [true; 7],
            product_id,
            need_potential: 1,
            skill_id: 0,
            price: 5,
            materials: [(3000, 1), (0, 0), (0, 0), (0, 0)],
            bonus_stats: CharacterStats::default(),
        };
        for id in 9000..9012 {
            catalog.prescriptions.insert(id, recipe(id, 0, weapon));
        }
        catalog.prescriptions.insert(9100, recipe(9100, 1, 0));
        let catalog = Rc::new(catalog);
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        {
            let mut session = session.borrow_mut();
            session.install_catalog(catalog.clone()).unwrap();
            session.set_menu_host_available(true);
            let state = session.state_mut();
            state.set_in_team(0, true);
            state.set_in_team(3, true);
            state.grant_smith_system(true, true, true, true);
            for id in (9000..9012).chain([9100]) {
                state.add_prescription(id);
            }
            state.add_money(20);
            state.add_property(3000, 2, &catalog).unwrap();
            state.add_player_equip(0, hat, &catalog).unwrap();
        }
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let layout = |name| {
            UiLayoutHandle::try_create(
                &vfs,
                &format!("/gamedata/ui/layouts/{name}.xml"),
                cache.clone(),
            )
            .unwrap()
        };
        let art = NativeLayout(Some(layout("SmithWindow")));
        let game = Pal4MenuState::create(session.clone());
        game.inner::<Pal4MenuState>().set_available(true);
        assert!(session.borrow().request_menu(4, false));
        let menu = Pal4ForgingMenu::create(
            game.clone(),
            InputService::create(Rc::new(RefCell::new(NoInput))),
        );
        menu.install(art.0.clone(), Some(layout("CommonDialog")));
        let panel = menu.inner::<Pal4ForgingMenu>();
        let preview_area = art.rect("ListEquipment");
        assert!(preview_area.w > 0. && preview_area.h > 0.);
        let (recording, ui) = RecordingUiHost::create();
        let render_deferred = |[x, y]: [f32; 2], down, clicked, released, wheel| {
            recording.calls.borrow_mut().clear();
            let pointer = UiPointer {
                x,
                y,
                down,
                clicked,
                released,
                wheel,
                ..UiPointer::default()
            };
            let mut frame = ForgingInspection::default();
            let (result, command) = panel.paint_native(
                MenuFrameContext {
                    ui: &ui,
                    origin: [fitted.x, fitted.y],
                    scale,
                    pointer,
                    clock: 0.,
                },
                pointer,
                0,
                Some(&mut frame),
                None,
            );
            let product = match result.preview {
                Some(MenuPreview::Show { item, area }) => {
                    assert_eq!(area, preview_area);
                    item
                }
                _ => 0,
            };
            (frame, product, command)
        };
        let render = |point, down, clicked, released, wheel| {
            let (frame, product, command) = render_deferred(point, down, clicked, released, wheel);
            if let Some(command) = command {
                panel.commit(0, command);
            }
            (frame, product)
        };
        let click = |point| {
            render(point, true, true, false, 0.);
            render(point, false, false, true, 0.)
        };
        let center = |name| {
            let r = art.rect(name);
            assert!(r.w > 0. && r.h > 0., "{name}");
            [r.x + r.w * 0.5, r.y + r.h * 0.5]
        };
        let named = |frame: &ForgingInspection, name| {
            frame
                .controls
                .iter()
                .find(|node| node.name == name)
                .cloned()
                .unwrap()
        };
        let recipes = list_geometry(art.rect("ListPrescription")).body;
        let row = [recipes.x + 12., recipes.y + 35.];
        let (pressed, _) = render(row, true, true, false, 0.);
        let body = named(&pressed, "ForgingRecipeList");
        let table = named(&pressed, "ForgingRecipeTable");
        for name in ["ForgingRecipeHeader", "ForgingRecipeList", "__rx_scrollbar"] {
            assert_eq!(named(&pressed, name).parent, Some(table.id));
        }
        let pressed_row = named(&pressed, "RecipeRow1");
        assert!(pressed_row.captured && body.custom_paint && body.visible);
        assert_eq!(pressed_row.parent, Some(body.id));
        assert!(!named(&pressed, "ForgingEquipmentList").visible);
        let old_binding = named(&pressed, "RecipeRow1").binding_key;
        let (released, _) = render(row, false, false, true, -3.);
        assert_ne!(named(&released, "RecipeRow1").binding_key, old_binding);
        assert_eq!(
            panel.state.borrow().recipes.selected,
            0,
            "scrolling cancels the rebound row"
        );
        let scroll = panel.state.borrow().recipes.scroll;
        menu.tick(0);
        assert_eq!(panel.state.borrow().recipes.scroll, scroll);
        let (bottom, _) = render(row, false, false, false, -100.);
        let last = bottom
            .controls
            .iter()
            .find(|node| node.binding_key == Some(9011))
            .unwrap();
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        assert!(near(
            last.bounds.height,
            super::super::native_ui::MENU_LIST_ROW_HEIGHT * scale
        ));
        assert!(near(
            last.bounds.y + last.bounds.height,
            fitted.y + (recipes.y + recipes.h) * scale
        ));
        let action = center("anniu1");
        let stock = game.item_quantity(weapon);
        assert!(game.can_forge(9000), "fixture must allow Founding");
        let (held, _) = render(action, true, true, false, 0.);
        assert!(
            named(&held, "anniu1").captured,
            "captured: {:?}",
            held.controls
                .iter()
                .filter(|n| n.captured)
                .map(|n| &n.name)
                .collect::<Vec<_>>()
        );
        assert_eq!(game.item_quantity(weapon), stock);
        assert_eq!(game.item_quantity(3000), 2);
        assert_eq!(game.money(), 20);
        let (_, _, command) = render_deferred(action, false, false, true, 0.);
        assert_eq!(game.item_quantity(weapon), stock);
        assert_eq!(game.item_quantity(3000), 2);
        assert_eq!(game.money(), 20);
        panel.commit(0, command.expect("Founding release command"));
        assert_eq!(game.item_quantity(weapon), stock + 1);
        assert_eq!(game.item_quantity(3000), 1);
        assert_eq!(game.money(), 15);

        let mode = center("ButtonSmithery");
        let (old, product) = click(mode);
        assert_eq!(product, weapon);
        assert!(named(&old, "ButtonFound").selected && !named(&old, "ButtonSmithery").selected);
        assert!(recording.calls.borrow().iter().any(|call| matches!(
            call, UiCall::TextAt { s, .. } if s.starts_with("Recipe-90")
        )));
        assert_eq!(panel.state.borrow().mode, 1);
        let equip = list_geometry(art.rect("ListEquipment")).body;
        let (_, product) = click([equip.x + 14., equip.y + 35.]);
        assert_eq!(product, 0);
        assert_eq!(panel.state.borrow().equip, 1);
        assert!(recording.calls.borrow().iter().any(|call| matches!(
            call, UiCall::TextAt { s, .. } if s == "Recipe-9100"
        )));
        render(action, true, true, false, 0.);
        let (opening, _, command) = render_deferred(action, false, false, true, 0.);
        assert!(opening.modal.is_none());
        assert!(!menu.captures_input());
        assert_eq!(game.item_quantity(3000), 1);
        panel.commit(0, command.expect("Smithery release command"));
        assert!(menu.captures_input());
        let (open, _) = render(action, false, false, false, 0.);
        let shade = named(&open, "ForgingModalShade");
        assert!(shade.visible && shade.custom_paint);
        let (name, nodes) = open.modal.unwrap();
        assert_eq!(name, "Forging confirmation");
        let dialog = nodes.iter().find(|node| node.name == "MenuDialog").unwrap();
        assert!(nodes.iter().any(|node| node.name == "DialogMessage"
            && node.visible
            && node.custom_paint
            && node.parent == Some(dialog.id)));
        assert!(
            open.controls
                .iter()
                .all(|node| !node.hovered && !node.captured)
        );
        let yes = nodes
            .iter()
            .find(|node| node.name == "BtYes")
            .unwrap()
            .bounds;
        let yes = [
            (yes.x + yes.width * 0.5 - fitted.x) / scale,
            (yes.y + yes.height * 0.5 - fitted.y) / scale,
        ];
        let original = panel.equipment_instance(0, 1).unwrap();
        session
            .borrow_mut()
            .state_mut()
            .add_player_equip(0, hat, &catalog)
            .unwrap();
        assert_ne!(panel.equipment_instance(0, 1), Some(original));
        assert!(game.can_apply_smith(0, 1, 9100));
        render(yes, true, true, false, 0.);
        let (confirm, _, command) = render_deferred(yes, false, false, true, 0.);
        assert_eq!(confirm.modal.unwrap().0, "Forging confirmation");
        assert_eq!(game.equipped_forged_count(0, 1), 0);
        assert_eq!(game.item_quantity(3000), 1);
        assert_eq!(game.money(), 15);
        panel.commit(0, command.expect("Smithery confirmation command"));
        assert_eq!(game.equipped_forged_count(0, 1), 0);
        assert_eq!(game.item_quantity(3000), 1);
        assert_eq!(game.money(), 15);
        let (failure, _) = render(yes, false, false, false, 0.);
        assert_eq!(failure.modal.unwrap().0, "Forging feedback");
        assert!(menu.cancel());
        click(action);
        render(yes, true, true, false, 0.);
        let (confirm, _, command) = render_deferred(yes, false, false, true, 0.);
        assert_eq!(confirm.modal.unwrap().0, "Forging confirmation");
        assert_eq!(game.equipped_forged_count(0, 1), 0);
        assert_eq!(game.item_quantity(3000), 1);
        panel.commit(0, command.expect("Smithery confirmation command"));
        assert_eq!(game.equipped_forged_count(0, 1), 1);
        assert_eq!(game.item_quantity(3000), 0);
        assert!(render_deferred(yes, false, false, true, 0.).2.is_none());

        let (closed, _) = click(center("ButtonFound"));
        assert!(closed.modal.is_none());
        let (unavailable, _) = click(action);
        assert!(!named(&unavailable, "anniu1").enabled);
        assert_eq!(game.item_quantity(weapon), stock + 1);
        assert_eq!(game.money(), 15);

        panel.state.borrow_mut().feedback = "Preview layer test".into();
        recording.calls.borrow_mut().clear();
        let gesture = RefCell::new(super::super::menu_preview::PreviewGesture::default());
        const TEXTURE: i32 = 123456;
        panel.paint_shop_screen(
            MenuFrameContext {
                ui: &ui,
                origin: [fitted.x, fitted.y],
                scale,
                pointer: UiPointer::new(action, true, true),
                clock: 0.,
            },
            0,
            &|frame, id, rect| {
                assert_eq!(id, weapon);
                assert!(!frame.pointer.clicked && !frame.pointer.down);
                let mut gesture = gesture.borrow_mut();
                let (resolved, _) = gesture.prepare(frame, id, rect).unwrap();
                Some(gesture.prepare_artwork(resolved, TEXTURE))
            },
        );
        let calls = recording.calls.borrow();
        let model = calls
            .iter()
            .position(|call| {
                matches!(
                    call,
                    UiCall::ImageRect {
                        texture_com_id: TEXTURE,
                        ..
                    }
                )
            })
            .unwrap();
        let shade = calls
            .iter()
            .position(|call| {
                matches!(
                    call,
                    UiCall::FillRect {
                        r: 0.,
                        g: 0.,
                        b: 0.,
                        a: 0.35,
                        ..
                    }
                )
            })
            .unwrap();
        assert!(model < shade);
        drop(calls);
        panel.state.borrow_mut().feedback.clear();

        let moved = UiRect::new(
            preview_area.x + preview_area.w,
            preview_area.y + 220.,
            160.,
            75.,
        );
        Rc::make_mut(panel.tree.borrow_mut().as_mut().unwrap())
            .node_mut(SHOP_PREVIEW)
            .unwrap()
            .rect = moved;
        let paint_preview = |pointer, captured: Option<bool>| {
            recording.calls.borrow_mut().clear();
            let yaw = std::cell::Cell::new(None);
            let mut inspection = ForgingInspection::default();
            panel.paint_native(
                MenuFrameContext {
                    ui: &ui,
                    origin: [fitted.x, fitted.y],
                    scale,
                    pointer,
                    clock: 0.,
                },
                pointer,
                0,
                Some(&mut inspection),
                Some(&|frame, id, rect| {
                    assert_eq!(
                        [rect.x, rect.y, rect.w, rect.h],
                        [moved.x, moved.y, moved.width, moved.height]
                    );
                    let mut gesture = gesture.borrow_mut();
                    let (resolved, angle) = gesture.prepare(frame, id, rect).unwrap();
                    yaw.set(Some(angle));
                    Some(gesture.prepare_artwork(resolved, TEXTURE))
                }),
            );
            assert_eq!(
                inspection
                    .controls
                    .iter()
                    .find(|node| node.id == SHOP_PREVIEW)
                    .map(|node| (node.interactive, node.captured)),
                captured.map(|held| (true, held))
            );
            yaw.get()
        };
        let original = [preview_area.x + 10., preview_area.y + 10.];
        let start = paint_preview(UiPointer::new(original, true, true), Some(false)).unwrap();
        assert_eq!(
            paint_preview(
                UiPointer::new([original[0] + 20., original[1]], true, false),
                Some(false)
            ),
            Some(start)
        );
        paint_preview(UiPointer::default(), Some(false));
        let point = [moved.x + 10., moved.y + 10.];
        let start = paint_preview(UiPointer::new(point, true, true), Some(true)).unwrap();
        let end = paint_preview(
            UiPointer::new([point[0] + 20., point[1]], true, false),
            Some(true),
        )
        .unwrap();
        assert!((end - start - 0.2 * scale).abs() < 0.001);
        let screen = moved.scaled([fitted.x, fitted.y], scale);
        let bounds = [
            screen.x,
            screen.y,
            screen.x + screen.width,
            screen.y + screen.height,
        ];
        let calls = recording.calls.borrow();
        assert!(calls.windows(3).any(|window| matches!(window, [
            UiCall::ClipRect { x0, y0, x1, y1 },
            UiCall::BodyEnter("clip_rect"),
            UiCall::ImageRect { texture_com_id: TEXTURE, x0: ix0, y0: iy0, x1: ix1, y1: iy1, .. },
        ] if [*x0, *y0, *x1, *y1] == bounds && [*ix0, *iy0, *ix1, *iy1] == bounds)));
        drop(calls);
        Rc::make_mut(panel.tree.borrow_mut().as_mut().unwrap()).set_enabled(SHOP_PREVIEW, false);
        let disabled = paint_preview(UiPointer::new(point, true, true), Some(false)).unwrap();
        assert_eq!(
            paint_preview(
                UiPointer::new([point[0] + 20., point[1]], true, false),
                Some(false)
            ),
            Some(disabled)
        );
        Rc::make_mut(panel.tree.borrow_mut().as_mut().unwrap()).set_visible(SHOP_PREVIEW, false);
        assert!(paint_preview(UiPointer::new(point, true, true), None).is_none());
        assert!(!recording.calls.borrow().iter().any(|call| matches!(
            call,
            UiCall::ImageRect {
                texture_com_id: TEXTURE,
                ..
            }
        )));
    }

    #[test]
    fn native_forging_menu_reset_cancel_and_preview() {
        let menu = setup();
        assert_eq!(menu.preview_product_id(), 0);
        assert!(!menu.captures_input());
        let panel = menu.inner::<Pal4ForgingMenu>();
        panel.state.borrow_mut().pending = Some(PENDING);
        assert!(menu.captures_input());
        assert!(menu.cancel());
        assert!(!menu.captures_input());
        panel.state.borrow_mut().mode = 2;
        menu.reset();
        assert_eq!(panel.state.borrow().mode, 0);
        assert_eq!(equipment_kind(0), "剑");
        assert_eq!(equipment_kind(6), "佩戴");
    }

    #[test]
    #[ignore = "requires original PAL4 dialog assets; set PAL4_ASSET_ROOT"]
    fn shipped_forging_dialog_drops_stale_release_and_shows_failure_only_after_yes() {
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;

        let root = std::env::var_os("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let vfs = packfs::init_virtual_fs(root, None);
        let menu = setup();
        menu.install(
            None,
            Some(super::super::common_dialog::shipped_dialog_layout(&vfs)),
        );
        let panel = menu.inner::<Pal4ForgingMenu>();
        let (_, ui) = RecordingUiHost::create();
        let frame = |[x, y]: [f32; 2], down, press, release| {
            menu.paint(ui.clone(), 20., 30., 1.5, x, y, down, press, release, 0);
        };
        let [yes, no, ok] = ["BtYes", "BtNo", "BtOk"].map(|name| {
            let rect = panel
                .dialogs
                .borrow()
                .button_rect(name, [263.5, 230.], 1.)
                .unwrap();
            [rect.x + rect.width / 2., rect.y + rect.height / 2.]
        });
        let open = || {
            let mut state = panel.state.borrow_mut();
            state.mode = 1;
            state.pending = Some(PENDING);
        };
        let click = |pos| {
            frame(pos, true, true, false);
            frame(pos, false, false, true);
        };

        open();
        click(no);
        assert!(!menu.captures_input());

        open();
        frame(yes, true, true, false);
        assert!(menu.cancel());
        open();
        frame(yes, false, false, true);
        assert!(panel.state.borrow().pending.is_some());
        assert!(panel.state.borrow().feedback.is_empty());
        click(yes);
        assert!(panel.state.borrow().pending.is_none());
        assert!(!panel.state.borrow().feedback.is_empty());
        click(ok);
        assert!(!menu.captures_input());

        open();
        let context = MenuFrameContext {
            ui: &ui,
            origin: [20., 30.],
            scale: 1.5,
            pointer: UiPointer::disabled(),
            clock: 0.,
        };
        let (outgoing, _, cancel) = panel.prepare_shop_screen(context, 0, true, &|_, _, _| None);
        assert!(menu.captures_input());
        outgoing.paint(&ui);
        assert!(panel.state.borrow().pending.is_some());
        panel.commit(0, cancel.expect("keyboard dialog cancellation"));
        outgoing.paint(&ui);
        assert!(!menu.captures_input());
    }
    #[test]
    fn missing_dialog_layout_preserves_a_clickable_confirmation() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let menu = setup();
        menu.install(None, None);
        let panel = menu.inner::<Pal4ForgingMenu>();
        {
            let mut state = panel.state.borrow_mut();
            state.mode = 1;
            state.pending = Some(PENDING);
        }
        let (recording, ui) = RecordingUiHost::create();
        let no = panel
            .dialogs
            .borrow()
            .button_rect("BtNo", DIALOG_ORIGIN, 1.)
            .unwrap();
        let x = no.x + no.width / 2.;
        let y = no.y + no.height / 2.;
        menu.paint(ui.clone(), 0., 0., 1., x, y, true, true, false, 0);
        assert!(menu.captures_input());
        assert!(recording.calls.borrow().iter().any(|call| matches!(
            call, UiCall::TextAt { s, .. } if s == "取消" || s.contains("锻造")
        )));
        menu.paint(ui, 0., 0., 1., x, y, false, false, true, 0);
        assert!(!menu.captures_input());
    }
}
