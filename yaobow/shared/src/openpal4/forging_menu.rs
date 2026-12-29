use std::cell::{Cell, RefCell};

#[cfg(feature = "agent")]
use super::agent_ui_inspection::{BoundsSpace, InspectionCollector};
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiBoundList, UiEvent, UiNodeInspection, UiPointer, UiRect, UiTree},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{build_ui_tree, set_node_sprite};

use super::{
    comdef::{IPal4ForgingMenu, IPal4ForgingMenuImpl, IPal4MenuState},
    common_dialog::{DialogButtons, DialogResult, MenuDialogs},
    native_ui::{
        ListChrome, MenuFrameContext, MenuListGeometry, MenuListState, MenuPreview,
        MenuScreenAction, MenuScreenResult, NativeLayout, Rect, Sprite, hit_button,
    },
    ui_action::ui_action,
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
const RECIPE_SCROLLBAR: u32 = u32::MAX - 10;

enum ForgingAction {
    Mode(i32),
    Role(i32),
    Recipe(i32),
    Equipment(i32),
    Activate,
}

#[derive(Default)]
struct ForgingInspection {
    controls: Vec<UiNodeInspection>,
    modal: Option<(&'static str, Vec<UiNodeInspection>)>,
}

fn list_geometry(list: Rect) -> MenuListGeometry {
    MenuListGeometry::new(list, 24.)
}

struct State {
    mode: i32,
    recipes: MenuListState,
    equip: i32,
    hovered_rx: i32,
    hovered_eq: i32,
    role: Option<i32>,
    activation: Option<(i32, i32, i32, Option<u64>)>,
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
            hovered_rx: -1,
            hovered_eq: -1,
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
    tree: RefCell<Option<UiTree>>,
    recipes: RefCell<UiBoundList>,
    dialogs: RefCell<Option<MenuDialogs>>,
    chrome: RefCell<ListChrome>,
    headers: RefCell<[Sprite; 5]>,
    preview_area: Cell<Rect>,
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
            dialogs: RefCell::new(None),
            chrome: RefCell::new(ListChrome::default()),
            headers: RefCell::new(std::array::from_fn(|_| Sprite::default())),
            preview_area: Cell::new(Rect::default()),
            state: RefCell::new(State::default()),
        })
    }

    fn art(&self) -> NativeLayout {
        NativeLayout(self.layout.borrow().clone())
    }

    pub(super) fn install_preview(&self, equipment: &NativeLayout) {
        self.preview_area.set(equipment.rect("ListEquipment"));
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

    fn reset_capture(&self) {
        if let Some(tree) = self.tree.borrow_mut().as_mut() {
            tree.reset_pointer();
        }
        if let Some(dialogs) = self.dialogs.borrow_mut().as_mut() {
            dialogs.reset();
        }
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
    fn prepare_layout(
        &self,
        context: MenuFrameContext<'_>,
        can_act: bool,
        has_eq_caption: bool,
        state: &mut State,
        role: i32,
        recipes: MenuListGeometry,
        count: i32,
        equipment: MenuListGeometry,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) -> Option<ForgingAction> {
        let mut tree_guard = self.tree.borrow_mut();
        let tree = tree_guard.as_mut()?;
        let mode = state.mode;
        let handles = self
            .game
            .inner::<super::menu_state::Pal4MenuState>()
            .equipped_handles(role);
        let activation = (
            mode,
            state.equip,
            self.game.prescription_id(mode, state.recipes.selected),
            handles[state.equip as usize],
        );
        if state.activation != Some(activation) {
            state.activation = Some(activation);
            state.activation_version = state.activation_version.wrapping_add(1);
        }
        for node in tree
            .roots_mut()
            .iter_mut()
            .take_while(|node| node.id < RECIPE_ROW)
        {
            node.visible = self.visible(node.id as i32, mode, has_eq_caption);
            let mut enabled = true;
            let mut sel = false;
            if let Some(m) = MODES.iter().position(|button| *button == node.name) {
                enabled = self.game.smith_mode_granted(m as i32);
                sel = mode == m as i32;
            }
            if node.name == "anniu1" {
                enabled = can_act;
                node.binding_key = Some(state.activation_version);
            }
            node.enabled = enabled;
            if let ControlKind::Button { selected, .. } = &mut node.kind {
                *selected = sel;
            }
        }
        recipes.sync_scrollbar(tree, "__rx_scrollbar", count, state.recipes.scroll, true);
        equipment.sync_scrollbar(tree, "__eq_scrollbar", 6, 0., mode > 0);
        for (slot, handle) in handles.into_iter().enumerate() {
            let id = self.game.equipped_item(role, slot as i32);
            let node = tree
                .node_mut(EQUIPMENT_ROW + slot as u32)
                .expect("installed equipment row");
            node.rect = equipment.clipped(slot, 0.);
            node.visible = mode > 0 && id > 0 && node.rect.width > 0. && node.rect.height > 0.;
            node.binding_key = node
                .visible
                .then(|| handle.unwrap_or((1 << 63) | id as u64));
            node.set_selected(state.equip == slot as i32);
        }
        let first = self.bind_recipes(tree, recipes, state, count);
        let (frame, events) = tree.update_frame(
            context.ui,
            context.origin,
            [context.scale; 2],
            UiPointer {
                wheel: 0.,
                ..context.screen_pointer()
            },
            None,
        );
        state.hovered_eq = -1;
        state.hovered_rx = -1;
        for node in tree
            .roots()
            .iter()
            .filter(|node| (RECIPE_ROW..EQUIPMENT_ROW + 6).contains(&node.id))
        {
            if frame.root_control_state(node).hovered {
                if node.id >= EQUIPMENT_ROW {
                    state.hovered_eq = (node.id - EQUIPMENT_ROW) as i32;
                } else {
                    state.hovered_rx = first + (node.id - RECIPE_ROW) as i32;
                }
            }
        }
        let mut action = None;
        for event in events {
            match event {
                UiEvent::Clicked { id, name, .. } if context.pointer.released => {
                    action = match name.as_str() {
                        "ButtonLeft" if mode > 0 => Some(ForgingAction::Role(-1)),
                        "ButtonRight" if mode > 0 => Some(ForgingAction::Role(1)),
                        "anniu1" => Some(ForgingAction::Activate),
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
                    self.bind_recipes(tree, recipes, state, count);
                }
                _ => {}
            }
        }
        tree.paint_frame(context.ui, &frame);
        if let Some(nodes) = inspection {
            *nodes = tree.inspect_frame(&frame);
        }
        action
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
                    rows.clipped(item, state.recipes.scroll)
                });
                node.visible = id > 0 && node.rect.width > 0. && node.rect.height > 0.;
                node.set_selected(state.recipes.selected == index);
                node.visible
                    .then_some((state.mode as u64) << 32 | id as u64)
            });
        first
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
        let value = value.to_owned();
        let paint_ui = ui.clone();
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

    fn header(
        &self,
        ui: &ComRc<IUiHost>,
        list: Rect,
        widths: [f32; 3],
        labels: [usize; 3],
        label_widths: [f32; 3],
        ox: f32,
        oy: f32,
        scale: f32,
    ) {
        let chrome = self.chrome.borrow();
        let headers = self.headers.borrow();
        let header = Rect {
            x: list.x + 2.,
            y: list.y + 2.,
            w: (list.w - 36.).max(0.),
            h: 22.,
        };
        if header.w <= 0. {
            return;
        }
        let mut x = header.x;
        for i in 0..3 {
            let w = widths[i] * list.w;
            if widths[i] <= 0. {
                continue;
            }
            chrome.col_sep.draw(
                ui,
                Rect {
                    x: x + w - 2.,
                    y: header.y,
                    w: 2.,
                    h: header.h,
                },
                ox,
                oy,
                scale,
            );
            headers[labels[i]].draw(
                ui,
                Rect {
                    x: x + (w - label_widths[i] - 5.) * 0.5,
                    y: header.y + 2.5,
                    w: label_widths[i],
                    h: 17.,
                },
                ox,
                oy,
                scale,
            );
            x += w;
        }
        chrome.row_sep.draw(
            ui,
            Rect {
                x: list.x + 2.,
                y: list.y + 24.,
                w: (list.w - 34.).max(0.),
                h: 4.,
            },
            ox,
            oy,
            scale,
        );
    }

    fn dividers(
        ui: &ComRc<IUiHost>,
        chrome: &ListChrome,
        list: Rect,
        body: Rect,
        widths: [f32; 3],
        ox: f32,
        oy: f32,
        scale: f32,
    ) {
        let mut x = body.x;
        for width in widths {
            if width <= 0. {
                continue;
            }
            x += width * list.w;
            chrome.col_sep.draw(
                ui,
                Rect {
                    x: x - 2.,
                    y: body.y,
                    w: 2.,
                    h: body.h,
                },
                ox,
                oy,
                scale,
            );
        }
    }

    fn dialog(
        &self,
        context: MenuFrameContext<'_>,
        role: i32,
        state: &mut State,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        let MenuFrameContext {
            ui,
            origin: [ox, oy],
            scale,
            ..
        } = context;
        let dx = 263.5;
        let dy = 230.;
        let left = ox + dx * scale;
        let top = oy + dy * scale;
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
        let mode = if state.pending.is_some() {
            DialogButtons::YesNo
        } else {
            DialogButtons::Ok
        };
        let result = self.dialogs.borrow_mut().as_mut().and_then(|dialogs| {
            dialogs.get_mut(mode).run_pointer_frame_inspected(
                ui,
                [left, top],
                scale,
                context.screen_pointer(),
                inspection,
            )
        });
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
        ui.text_at_native(
            0,
            left + 22. * scale,
            top + 18. * scale,
            13. * scale,
            232. * scale,
            0.,
            1.,
            1.,
            1.,
            1.,
            message,
        );
        match result {
            Some(DialogResult::Yes | DialogResult::Ok) => self.confirm(state, role),
            Some(DialogResult::No) => {
                self.cancel_state(state);
            }
            _ => {}
        }
    }

    fn paint_tab(
        &self,
        context: MenuFrameContext<'_>,
        role: i32,
        state: &mut State,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) -> MenuScreenResult {
        let MenuFrameContext {
            ui,
            origin: [ox, oy],
            scale,
            pointer,
            ..
        } = context;
        let art = self.art();
        let count = self.game.prescription_count(state.mode);
        let rx_list = art.rect("ListPrescription");
        let eq_list = art.rect("ListEquipment");
        let recipes = list_geometry(rx_list);
        let equipment = list_geometry(eq_list);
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
        if let (Some(layout), Some(tree)) = (
            self.layout.borrow().as_ref(),
            self.tree.borrow_mut().as_mut(),
        ) {
            set_node_sprite(
                tree,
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
                    set_node_sprite(tree, layout, "StaticEquipmentCaption", 0, "zi0", image);
                }
                has_eq_caption = true;
            }
        }
        let action = self.prepare_layout(
            context,
            can_act,
            has_eq_caption,
            state,
            role,
            recipes,
            count,
            equipment,
            inspection,
        );
        if state.mode == 0 && selected > 0 {
            let prod = product;
            if prod > 0 {
                let cap = art.rect("StaticEquipmentCaption");
                if cap.w > 0. && cap.h > 0. {
                    ui.text_at_native(
                        1,
                        ox + cap.x * scale,
                        oy + (cap.y + 4.) * scale,
                        13. * scale,
                        cap.w * scale,
                        0.,
                        0.,
                        0.,
                        0.,
                        1.,
                        self.game.item_name(prod),
                    );
                }
            }
        }
        if state.mode > 0 {
            self.header(
                ui,
                eq_list,
                [0.50, 0.395, 0.],
                [0, 2, 0],
                [37., 37., 0.],
                ox,
                oy,
                scale,
            );
            let body = equipment.body;
            if body.w > 0. && body.h > 0. {
                let paint_ui = ui.clone();
                let game = self.game.clone();
                let chrome = self.chrome.borrow().clone();
                let (selected, hovered) = (state.equip, state.hovered_eq);
                ui.clip_rect(
                    ox + body.x * scale,
                    oy + body.y * scale,
                    ox + (body.x + body.w) * scale,
                    oy + (body.y + body.h) * scale,
                    ui_action(move || {
                        Self::dividers(
                            &paint_ui,
                            &chrome,
                            eq_list,
                            body,
                            [0.50, 0.395, 0.],
                            ox,
                            oy,
                            scale,
                        );
                        for slot in 0..6 {
                            let id = game.equipped_item(role, slot);
                            if id <= 0 {
                                continue;
                            }
                            let row_y = equipment.top(slot as usize, 0.);
                            let brush = Rect {
                                x: body.x,
                                y: row_y + 2.,
                                w: body.w,
                                h: 24.,
                            };
                            if slot == selected {
                                chrome.selection.draw(&paint_ui, brush, ox, oy, scale);
                            }
                            if slot == hovered {
                                chrome.hover.draw(&paint_ui, brush, ox, oy, scale);
                            }
                            chrome.row_sep.draw(
                                &paint_ui,
                                Rect {
                                    x: body.x,
                                    y: row_y + 25.,
                                    w: body.w,
                                    h: 4.,
                                },
                                ox,
                                oy,
                                scale,
                            );
                            paint_ui.text_at_native(
                                1,
                                ox + (body.x + 7.) * scale,
                                oy + (row_y + 8.) * scale,
                                13. * scale,
                                0.,
                                0.,
                                0.,
                                0.,
                                0.,
                                1.,
                                game.item_name(id),
                            );
                            paint_ui.text_at_native(
                                1,
                                ox + (body.x + 0.50 * eq_list.w + (0.395 * eq_list.w - 18.) * 0.5)
                                    * scale,
                                oy + (row_y + 8.) * scale,
                                13. * scale,
                                0.,
                                0.,
                                0.,
                                0.,
                                0.,
                                1.,
                                &game.equipment_level_limit(role, id).to_string(),
                            );
                        }
                    }),
                );
            }
            let eq = self.game.equipped_item(role, state.equip);
            if eq > 0 {
                self.formatted(
                    ui,
                    "EditEquipmentInfo",
                    self.game.item_description(eq),
                    ox,
                    oy,
                    scale,
                );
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
                self.formatted(ui, "EditEquipmentAttr", &attr, ox, oy, scale);
            }
        }
        let list = rx_list;
        let widths = [
            0.50,
            if state.mode == 0 { 0.197 } else { 0.395 },
            if state.mode == 0 { 0.197 } else { 0. },
        ];
        let label = if state.mode == 0 {
            1
        } else if state.mode == 1 {
            3
        } else {
            4
        };
        self.header(
            ui,
            list,
            widths,
            [0, label, 2],
            [37., if state.mode == 0 { 37. } else { 73. }, 37.],
            ox,
            oy,
            scale,
        );
        let body = recipes.body;
        if body.w > 0. && body.h > 0. {
            let paint_ui = ui.clone();
            let game = self.game.clone();
            let chrome = self.chrome.borrow().clone();
            let (mode, selected, hovered, scroll) = (
                state.mode,
                state.recipes.selected,
                state.hovered_rx,
                state.recipes.scroll,
            );
            ui.clip_rect(
                ox + body.x * scale,
                oy + body.y * scale,
                ox + (body.x + body.w) * scale,
                oy + (body.y + body.h) * scale,
                ui_action(move || {
                    Self::dividers(&paint_ui, &chrome, list, body, widths, ox, oy, scale);
                    for index in recipes.visible(scroll, count as usize) {
                        let row_y = recipes.top(index, scroll);
                        let index = index as i32;
                        let brush = Rect {
                            x: body.x,
                            y: row_y + 2.,
                            w: body.w,
                            h: 24.,
                        };
                        if index == selected {
                            chrome.selection.draw(&paint_ui, brush, ox, oy, scale);
                        }
                        if index == hovered {
                            chrome.hover.draw(&paint_ui, brush, ox, oy, scale);
                        }
                        chrome.row_sep.draw(
                            &paint_ui,
                            Rect {
                                x: body.x,
                                y: row_y + 25.,
                                w: body.w,
                                h: 4.,
                            },
                            ox,
                            oy,
                            scale,
                        );
                        let id = game.prescription_id(mode, index);
                        let gray = if mode == 0 && !game.can_forge(id) {
                            0.5
                        } else {
                            0.
                        };
                        paint_ui.text_at_native(
                            1,
                            ox + (body.x + 7.) * scale,
                            oy + (row_y + 8.) * scale,
                            13. * scale,
                            0.,
                            0.,
                            gray,
                            gray,
                            gray,
                            1.,
                            game.prescription_name(id),
                        );
                        let col1 = body.x + widths[0] * list.w;
                        let col1w = widths[1] * list.w;
                        if mode == 0 {
                            let prod = game.prescription_product(id);
                            let kind = equipment_kind(game.equipment_kind(prod));
                            paint_ui.text_at_native(
                                1,
                                ox + (col1 + (col1w - 26.) * 0.5) * scale,
                                oy + (row_y + 8.) * scale,
                                13. * scale,
                                0.,
                                0.,
                                gray,
                                gray,
                                gray,
                                1.,
                                kind,
                            );
                            let col2 = col1 + col1w;
                            let col2w = widths[2] * list.w;
                            paint_ui.text_at_native(
                                1,
                                ox + (col2 + (col2w - 18.) * 0.5) * scale,
                                oy + (row_y + 8.) * scale,
                                13. * scale,
                                0.,
                                0.,
                                gray,
                                gray,
                                gray,
                                1.,
                                &game.equipment_level_limit(role, prod).to_string(),
                            );
                        } else {
                            paint_ui.text_at_native(
                                1,
                                ox + (col1 + (col1w - 18.) * 0.5) * scale,
                                oy + (row_y + 8.) * scale,
                                13. * scale,
                                0.,
                                0.,
                                gray,
                                gray,
                                gray,
                                1.,
                                &game.prescription_need_potential(id).to_string(),
                            );
                        }
                    }
                }),
            );
        }
        if selected > 0 {
            self.formatted(
                ui,
                "EditPrescriptionInfo",
                self.game.prescription_description(selected),
                ox,
                oy,
                scale,
            );
            let price = self.game.prescription_price(selected);
            let effect = self.game.prescription_effect(selected);
            let attr = if state.mode == 1 {
                effect.to_owned()
            } else if effect.is_empty() {
                format!("费用：{price}")
            } else {
                format!("{effect}\n费用：{price}")
            };
            self.formatted(ui, "EditPrescriptionAttr", &attr, ox, oy, scale);
            if product > 0 {
                self.formatted(
                    ui,
                    "EditEquipmentInfo",
                    self.game.item_description(product),
                    ox,
                    oy,
                    scale,
                );
                self.formatted(
                    ui,
                    "EditEquipmentAttr",
                    self.game.item_effect(product),
                    ox,
                    oy,
                    scale,
                );
            }
        }
        let button = art.rect("anniu1");
        if button.w > 0. && button.h > 0. {
            let label = match state.mode {
                0 => "熔炼",
                1 => "锻造",
                _ => "注灵",
            };
            let gray = if can_act { 0. } else { 0.5 };
            ui.text_at_native(
                1,
                ox + (button.x + 30.) * scale,
                oy + (button.y + 4.) * scale,
                13. * scale,
                0.,
                0.,
                gray,
                gray,
                gray,
                1.,
                label,
            );
        }
        let mut result = MenuScreenResult {
            preview: (product > 0).then(|| MenuPreview::Show {
                item: product,
                area: self.preview_area.get(),
            }),
            ..MenuScreenResult::default()
        };
        match action {
            Some(ForgingAction::Role(direction)) => {
                result.action = Some(MenuScreenAction::CycleRole(direction));
            }
            Some(ForgingAction::Mode(mode)) => {
                state.mode = mode;
                state.recipes = MenuListState::default();
            }
            Some(ForgingAction::Recipe(index)) => state.recipes.selected = index,
            Some(ForgingAction::Equipment(slot)) => state.equip = slot,
            Some(ForgingAction::Activate) if can_act => self.activate(state, role, selected),
            _ => {}
        }
        result
    }

    pub(super) fn paint_screen(
        &self,
        frame: MenuFrameContext<'_>,
        dialog_pointer: UiPointer,
        role: i32,
        #[cfg(feature = "agent")] inspection: Option<&mut InspectionCollector<'_>>,
    ) -> MenuScreenResult {
        #[cfg(feature = "agent")]
        if let Some(inspection) = inspection {
            let mut painted = ForgingInspection::default();
            let result = self.paint_native(frame, dialog_pointer, role, Some(&mut painted));
            inspection.add_screen_layer("forging", &painted.controls, BoundsSpace::Screen);
            if let Some((name, nodes)) = painted.modal {
                inspection.add_modal("forging_dialog", name, &nodes);
            }
            return result;
        }
        self.paint_native(frame, dialog_pointer, role, None)
    }

    fn paint_native(
        &self,
        context: MenuFrameContext<'_>,
        dialog_pointer: UiPointer,
        role: i32,
        mut inspection: Option<&mut ForgingInspection>,
    ) -> MenuScreenResult {
        let mut state = self.state.borrow_mut();
        if state.role != Some(role) {
            self.reset_capture();
            state.role = Some(role);
        }
        let modal = state.pending.is_some() || !state.feedback.is_empty();
        let result = self.paint_tab(
            if modal {
                context.with_pointer(UiPointer::disabled())
            } else {
                context
            },
            role,
            &mut state,
            inspection.as_mut().map(|frame| &mut frame.controls),
        );
        if modal {
            let nodes = inspection.map(|frame| {
                let name = if state.pending.is_some() {
                    "Forging confirmation"
                } else {
                    "Forging feedback"
                };
                &mut frame.modal.insert((name, Vec::new())).1
            });
            self.dialog(
                context.with_pointer(dialog_pointer),
                role,
                &mut state,
                nodes,
            );
        }
        result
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
        *self.chrome.borrow_mut() = ListChrome::from_window(&art, "ListPrescription");
        *self.headers.borrow_mut() = HEADER_LABELS.map(|image| art.sprite("zi0", image));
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
            for row in recipes
                .map(|id| {
                    hit_button(
                        id,
                        &format!("RecipeRow{}", id - RECIPE_ROW),
                        Rect::default(),
                    )
                })
                .chain((0..6).map(|slot| {
                    hit_button(
                        EQUIPMENT_ROW + slot,
                        &format!("EquipmentRow{slot}"),
                        Rect::default(),
                    )
                }))
            {
                tree.push_root(row);
            }
            tree
        });
        *self.dialogs.borrow_mut() = MenuDialogs::install(dialog, "forging");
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
        let mut state = self.state.borrow_mut();
        let accept = self.input.key_pressed(51) || self.input.key_pressed(0);
        if state.pending.is_some() || !state.feedback.is_empty() {
            if accept {
                self.confirm(&mut state, role);
            }
            return;
        }
        let count = self.game.prescription_count(state.mode);
        state.recipes.navigate(
            list_geometry(self.art().rect("ListPrescription")),
            count,
            self.input.key_pressed(40),
            self.input.key_pressed(42),
        );
        if accept {
            let id = self
                .game
                .prescription_id(state.mode, state.recipes.selected);
            if self.can_activate(&state, role, id) {
                self.activate(&mut state, role, id);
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
        let pointer = UiPointer {
            x,
            y,
            down,
            clicked: press,
            released: release,
            wheel: ui.mouse_wheel(),
            ..UiPointer::default()
        };
        self.paint_native(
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
        )
        .role_delta()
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
        let equipment_art = NativeLayout(Some(layout("EquipmentWindow")));
        let preview_area = equipment_art.rect("ListEquipment");
        panel.install_preview(&equipment_art);
        let (recording, ui) = RecordingUiHost::create();
        let render = |[x, y]: [f32; 2], down, clicked, released, wheel| {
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
            let result = panel.paint_native(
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
            );
            let product = match result.preview {
                Some(MenuPreview::Show { item, area }) => {
                    assert_eq!(area, preview_area);
                    item
                }
                _ => 0,
            };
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
        assert!(named(&pressed, "RecipeRow1").captured);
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
        render(action, false, false, true, 0.);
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
        let (opening, _) = click(action);
        assert!(opening.modal.is_none());
        assert_eq!(game.item_quantity(3000), 1);
        let (open, _) = render(action, false, false, false, 0.);
        let (name, nodes) = open.modal.unwrap();
        assert_eq!(name, "Forging confirmation");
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
        let (confirm, _) = click(yes);
        assert_eq!(confirm.modal.unwrap().0, "Forging confirmation");
        assert_eq!(game.equipped_forged_count(0, 1), 0);
        assert_eq!(game.item_quantity(3000), 1);
        assert_eq!(game.money(), 15);
        let (failure, _) = render(yes, false, false, false, 0.);
        assert_eq!(failure.modal.unwrap().0, "Forging feedback");
        assert!(menu.cancel());
        click(action);
        let (confirm, _) = click(yes);
        assert_eq!(confirm.modal.unwrap().0, "Forging confirmation");
        assert_eq!(game.equipped_forged_count(0, 1), 1);
        assert_eq!(game.item_quantity(3000), 0);

        let (closed, _) = click(center("ButtonFound"));
        assert!(closed.modal.is_none());
        let (unavailable, _) = click(action);
        assert!(!named(&unavailable, "anniu1").enabled);
        assert_eq!(game.item_quantity(weapon), stock + 1);
        assert_eq!(game.money(), 15);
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
                .as_ref()
                .unwrap()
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
    }
}
