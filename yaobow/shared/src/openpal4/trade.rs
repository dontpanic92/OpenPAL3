use std::{cell::RefCell, rc::Rc};

use anyhow::{Context, Result, bail, ensure};
use crosscom::ComRc;
use mini_fs::MiniFs;
use radiance::{
    comdef::IUiHost,
    input::Key,
    ui::{
        ControlKind, UiEvent, UiNode, UiPointer, UiRect, UiSurface, UiTree, UiTreeFrame,
        widgets::ListBoxStyle,
    },
};
use radiance_scripting::{
    comdef::services::{IInputService, IUiLayoutHandle},
    services::{input::InputService, texture_cache::ImguiTextureCache},
};

use crate::{
    loaders::cegui::{ui_layout_handle::UiLayoutHandle, ui_tree::build_ui_tree},
    scripting::angelscript::{ContinuationState, ScriptModule},
};

use super::{
    comdef::{IPal4ForgingMenu, IPal4MenuShell, IPal4MenuState},
    common_dialog::{self, DialogButtons, DialogResult, MenuDialogs},
    forging_menu::{ForgingCommand, Pal4ForgingMenu},
    gameplay::{GameplayCatalog, ShopCatalog, ShopGoodsKind},
    menu_state::Pal4MenuState,
    native_ui::{MenuFrameContext, NativeLayout, Rect},
    session::Pal4Session,
    states::persistent_state::{PLAYER_COUNT, Pal4PersistentState},
    vm_context::Pal4VmContext,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TradeList {
    Buy(ShopGoodsKind),
    SellEquipment,
    SellProperties,
    Smith,
}

impl TradeList {
    fn has_quantities(self) -> bool {
        matches!(
            self,
            Self::Buy(ShopGoodsKind::Property) | Self::SellProperties
        )
    }

    fn filter_kind(self, catalog: &GameplayCatalog, id: i32) -> Option<i32> {
        match self {
            Self::Buy(ShopGoodsKind::Equipment) | Self::SellEquipment => {
                catalog.equipment.get(&id).map(|item| item.kind as i32)
            }
            Self::Buy(ShopGoodsKind::Recipe) => {
                catalog.prescriptions.get(&id).map(|item| item.kind)
            }
            _ => catalog.properties.get(&id).map(|item| item.category),
        }
    }

    fn shows_item(self, catalog: &GameplayCatalog, id: i32) -> bool {
        match self {
            Self::Buy(ShopGoodsKind::Recipe) => {
                catalog.prescriptions.get(&id).is_some_and(|item| {
                    item.kind != 0 || catalog.equipment.contains_key(&item.product_id)
                })
            }
            _ => true,
        }
    }
}

enum Order {
    Properties(TradeList),
    EquipmentSale(u64),
    Buy(ShopGoodsKind, i32),
}

enum TradeDialog {
    Confirm(Order),
    Notice(i32),
}

const ROW_HEIGHT: f32 = 22.;

fn dialog_origin(screen: Rect, scale: f32, confirm: bool) -> [f32; 2] {
    let position = if confirm { 0.3 } else { 0.5 };
    [
        screen.x + (800. * position - 273. / 2.) * scale,
        screen.y + (600. * position - 107. / 2.) * scale,
    ]
}

fn quantity_limit(mode: TradeList, state: &Pal4PersistentState, id: i32) -> i32 {
    let owned = state.equipment_count(id);
    if mode == TradeList::SellProperties {
        owned
    } else {
        99 - owned
    }
    .max(0)
}

fn trade_row(
    entries: &[(i32, Option<u64>, usize)],
    row_ends: &[usize],
    row: usize,
) -> Option<(i32, Option<u64>)> {
    if row_ends.is_empty() {
        return entries.get(row).map(|&(id, handle, _)| (id, handle));
    }
    let index = row_ends.partition_point(|&end| end <= row);
    let &(id, first, _) = entries.get(index)?;
    let start = index.checked_sub(1).map_or(0, |i| row_ends[i]);
    Some((id, first.map(|handle| handle + (row - start) as u64)))
}

enum TradeAction {
    Open(TradeList),
    Back,
    Close,
    Task,
}

type TaskCallback = (Rc<RefCell<ScriptModule>>, String);
type TradeEntry = (i32, Option<u64>, usize);
type SelectedTrade = (i32, Option<u64>);

pub(super) struct TradeCommand(TradeIntent);

enum TradeIntent {
    Selector(String),
    Back,
    Smith(SmithCommand),
    Answer(bool),
    Category(i32, Option<Key>),
    List(ListCommand),
}

struct ListCommand {
    arrow_focus: Option<Key>,
    select: Option<usize>,
    steps: [Option<QuantityStep>; 2],
    equipment: Option<u64>,
    request: Option<ConfirmationRequest>,
    repeat: Option<(usize, QuantityStep)>,
}

struct ConfirmationRequest {
    mode: TradeList,
    has_rows: bool,
    selected: Option<SelectedTrade>,
}

struct QuantityStep {
    id: i32,
    delta: i32,
    limit: i32,
}

struct TradeRows {
    entries: Vec<TradeEntry>,
    ends: Vec<usize>,
    groups: Vec<i32>,
    arrows_enabled: bool,
}

impl TradeRows {
    fn len(&self) -> usize {
        self.ends.last().copied().unwrap_or(self.entries.len())
    }

    fn row(&self, index: usize) -> Option<SelectedTrade> {
        trade_row(&self.entries, &self.ends, index)
    }
}

struct TradeListFrame {
    controls: UiTreeFrame,
    spins: Vec<SpinRow>,
    spin_hover: Option<SpinTarget>,
    scale: f32,
    dialog: Option<TradeDialogFrame>,
}

struct TradeDialogFrame {
    mode: DialogButtons,
    controls: UiTreeFrame,
    origin: [f32; 2],
    text: String,
}

#[derive(Default)]
struct TradeFlow {
    list: Option<TradeList>,
    closed: bool,
}

impl TradeFlow {
    fn apply(&mut self, action: TradeAction) -> bool {
        match action {
            TradeAction::Open(list) => self.list = Some(list),
            TradeAction::Back => self.list = None,
            TradeAction::Close => self.closed = true,
            TradeAction::Task => {
                self.closed = true;
                return true;
            }
        }
        false
    }
}

struct ShopSmith {
    menu: ComRc<IPal4ForgingMenu>,
    shell: ComRc<IPal4MenuShell>,
    input: ComRc<IInputService>,
    _frame_layout: ComRc<IUiLayoutHandle>,
    frame: UiTree,
    role: i32,
}

struct SmithCommand {
    forging: Option<ForgingCommand>,
    role_delta: i32,
    close: bool,
}

impl ShopSmith {
    fn enter(&mut self) {
        self.menu.reset();
        self.frame.reset_pointer();
    }

    fn draw(
        &mut self,
        ui: &ComRc<IUiHost>,
        screen: Rect,
        scale: f32,
        pointer: UiPointer,
    ) -> TradeIntent {
        if self.input.key_pressed(Key::Escape as i32) && !self.menu.cancel() {
            return TradeIntent::Back;
        }
        let captured = self.menu.captures_input();
        self.menu.tick(self.role);
        let pointer_in_menu = UiPointer {
            x: (pointer.x - screen.x) / scale,
            y: (pointer.y - screen.y) / scale,
            wheel: ui.mouse_wheel(),
            down: pointer.down,
            clicked: pointer.clicked,
            released: pointer.released,
            ..UiPointer::default()
        };
        let (result, forging) = self.menu.inner::<Pal4ForgingMenu>().paint_screen(
            MenuFrameContext {
                ui,
                origin: [screen.x, screen.y],
                scale,
                pointer: pointer_in_menu,
                clock: 0.,
            },
            pointer_in_menu,
            self.role,
            #[cfg(feature = "agent")]
            None,
        );
        let frame_pointer = if captured || self.menu.captures_input() {
            UiPointer::default()
        } else {
            pointer
        };
        let close = self
            .frame
            .render(ui, [screen.x, screen.y], scale, frame_pointer)
            .into_iter()
            .any(|event| matches!(event, UiEvent::Clicked { name, .. } if name == "btnClose"));
        TradeIntent::Smith(SmithCommand {
            forging,
            close,
            role_delta: result.role_delta(),
        })
    }

    fn commit(&mut self, command: SmithCommand) -> bool {
        if let Some(command) = command.forging {
            self.menu
                .inner::<Pal4ForgingMenu>()
                .commit(self.role, command);
        }
        if command.role_delta != 0 {
            self.role = self.shell.next_role(self.role, command.role_delta);
        }
        command.close && !self.menu.captures_input()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SpinTarget {
    row: usize,
    id: i32,
    delta: i32,
}

struct SpinRow {
    row: usize,
    id: i32,
    bounds: UiRect,
    quantity: i32,
    limit: i32,
}

impl SpinRow {
    fn cells(&self) -> [UiRect; 3] {
        let width = self.bounds.width * 0.08;
        let left = self.bounds.x + self.bounds.width * 0.73;
        std::array::from_fn(|column| {
            UiRect::new(
                left + column as f32 * width,
                self.bounds.y,
                width,
                self.bounds.height,
            )
        })
    }

    fn enabled(&self) -> [bool; 3] {
        [self.quantity > 0, true, self.quantity < self.limit]
    }

    fn target_at(&self, pointer: UiPointer) -> Option<SpinTarget> {
        self.cells()
            .into_iter()
            .zip(self.enabled())
            .zip([-1, 0, 1])
            .find_map(|((cell, enabled), delta)| {
                (enabled && delta != 0 && pointer.over(cell)).then_some(SpinTarget {
                    row: self.row,
                    id: self.id,
                    delta,
                })
            })
    }

    fn paint(&self, ui: &ComRc<IUiHost>, scale: f32, hovered: Option<SpinTarget>) {
        let quantity = self.quantity.to_string();
        for (column, ((cell, enabled), label)) in self
            .cells()
            .into_iter()
            .zip(self.enabled())
            .zip(["-", &quantity, "+"])
            .enumerate()
        {
            if hovered
                == Some(SpinTarget {
                    row: self.row,
                    id: self.id,
                    delta: column as i32 - 1,
                })
            {
                ui.fill_rect(
                    cell.x,
                    cell.y,
                    cell.x + cell.width,
                    cell.y + cell.height,
                    1.,
                    1.,
                    1.,
                    0.2,
                );
            }
            let shade = if enabled { 1. } else { 0.5 };
            ui.text_at_native(
                0,
                cell.x + 5. * scale,
                cell.y + 3. * scale,
                13. * scale,
                cell.width,
                0.,
                shade,
                shade,
                shade,
                1.,
                label,
            );
        }
    }
}

struct HeldSpin {
    target: SpinTarget,
    delay: Option<f32>,
    remaining: f32,
}

impl HeldSpin {
    fn new(target: SpinTarget) -> Self {
        Self {
            target,
            delay: Some(0.2),
            remaining: 0.1,
        }
    }

    fn tick(&mut self, delta: f32) -> bool {
        if let Some(delay) = self.delay.as_mut() {
            if *delay >= delta {
                *delay -= delta;
                return false;
            }
            // The native scheduler scans newly armed repeats with the full frame delta.
            self.delay = None;
        }
        if self.remaining >= delta {
            self.remaining -= delta;
            return false;
        }
        self.remaining = (0.1 - (delta - self.remaining)).max(0.);
        true
    }
}

pub(super) struct TradeWindow {
    shops: ShopCatalog,
    shop: String,
    callback: Option<TaskCallback>,
    flow: TradeFlow,
    _layouts: [ComRc<IUiLayoutHandle>; 2],
    selector: UiTree,
    child: UiTree,
    list_id: u32,
    dialogs: MenuDialogs,
    dialog: Option<TradeDialog>,
    smith: Option<ShopSmith>,
    selected_equipment: Option<u64>,
    cart: Vec<(i32, i32)>,
    category: Option<i32>,
    arrow_focus: Option<Key>,
    held_spin: Option<HeldSpin>,
}

impl TradeWindow {
    pub(super) fn open(
        context: &Pal4VmContext,
        shop: String,
        callback: Option<(Rc<RefCell<ScriptModule>>, String)>,
    ) -> Result<Self> {
        let vfs = context.loader.vfs();
        let cache = context
            .session()
            .texture_cache()
            .context("no trade UI texture cache")?;
        let mut window = Self::from_assets(vfs, cache.clone(), shop, callback)?;
        if window.smith_admitted(context.session().state()) {
            let game = Pal4MenuState::create_for_shop_smith(
                context.session_handle(),
                context.loader.crt_random(),
                context.loader.audio_mix(),
            );
            let input = InputService::create(context.input.clone());
            if let Err(err) = window.install_smith(vfs, cache, game, input) {
                log::warn!(
                    "could not install PAL4 shop Smith for {}: {err:#}",
                    window.shop
                );
            } else if let Some(smith) = window.smith.as_mut() {
                smith.role = context.leader() as i32;
            }
        }
        Ok(window)
    }

    fn smith_admitted(&self, state: &Pal4PersistentState) -> bool {
        state.smith_mode_granted(0) && self.shops.supports_smith(&self.shop)
    }

    fn install_smith(
        &mut self,
        vfs: &MiniFs,
        cache: Rc<RefCell<ImguiTextureCache>>,
        game: ComRc<IPal4MenuState>,
        input: ComRc<IInputService>,
    ) -> Result<()> {
        let load = |path: &str| {
            UiLayoutHandle::try_create(vfs, path, cache.clone())
                .with_context(|| format!("loading PAL4 shop Smith layout {path}"))
        };
        let layout = load("/gamedata/ui/layouts/SmithWindow.xml")?;
        let dialog = load("/gamedata/ui/layouts/CommonDialog.xml")?;
        let frame_layout = load("/gamedata/ui/layouts/frameToolbar.xml")?;
        let frame = build_ui_tree(&frame_layout);
        ensure!(
            frame.node_by_name("btnClose").is_some(),
            "missing PAL4 Smith close control"
        );
        let menu = game.create_forging_menu(input.clone());
        menu.install(Some(layout), Some(dialog));
        self.smith = Some(ShopSmith {
            menu,
            shell: game.create_menu_shell(),
            input,
            _frame_layout: frame_layout,
            frame,
            role: 0,
        });
        self.selector
            .node_by_name_mut("BtnSmith")
            .context("missing PAL4 Smith button")?
            .visible = true;
        Ok(())
    }

    fn from_assets(
        vfs: &MiniFs,
        cache: Rc<RefCell<ImguiTextureCache>>,
        shop: String,
        callback: Option<(Rc<RefCell<ScriptModule>>, String)>,
    ) -> Result<Self> {
        let shops = ShopCatalog::load(vfs)?;
        let load_layout = |path: &str| {
            UiLayoutHandle::try_create(vfs, path, cache.clone())
                .with_context(|| format!("loading PAL4 trade layout {path}"))
        };
        let selector_layout = load_layout("/gamedata/ui/layouts/TradeSelectWindow.xml")?;
        let child_layout = load_layout("/gamedata/ui/layouts/TradeWindow.xml")?;
        let mut dialogs = MenuDialogs::from_layout(load_layout(common_dialog::LAYOUT)?)?;
        for (mode, answer, caption) in [
            (DialogButtons::YesNo, DialogResult::Yes, "是"),
            (DialogButtons::YesNo, DialogResult::No, "否"),
            (DialogButtons::Ok, DialogResult::Ok, "确定"),
        ] {
            dialogs.get_mut(mode).set_button_caption(answer, caption);
        }
        let mut selector = build_ui_tree(&selector_layout);
        for (button, caption, visible) in [
            (
                "BtnBuyEquip",
                "购买装备",
                shops.has_category(&shop, ShopGoodsKind::Equipment),
            ),
            (
                "BtnSellEquip",
                "出售装备",
                shops.has_category(&shop, ShopGoodsKind::Equipment),
            ),
            (
                "BtnBuyProp",
                "购买物品",
                shops.has_category(&shop, ShopGoodsKind::Property),
            ),
            (
                "BtnSellProp",
                "出售物品",
                shops.has_category(&shop, ShopGoodsKind::Property),
            ),
            (
                "BtnBuyDescription",
                "购买图谱",
                shops.has_category(&shop, ShopGoodsKind::Recipe),
            ),
            ("BtnSmith", "锻冶", false),
            ("BtnTask", "任务", callback.is_some()),
            ("BtnExit", "离开", true),
        ] {
            let node = selector
                .node_by_name_mut(button)
                .with_context(|| format!("missing PAL4 trade control {button}"))?;
            node.visible = visible;
            node.set_caption(Some(caption.into()));
        }

        let mut child = build_ui_tree(&child_layout);
        let art = NativeLayout(Some(child_layout.clone()));
        let list = authored_control(&mut child, &art, "List")?;
        let list_id = list.id;
        list.kind = ControlKind::ListBox {
            items: Vec::new(),
            row_ends: Vec::new(),
            selected: None,
            row_height: ROW_HEIGHT,
            visible_rows: None,
            row_pitch: None,
            scroll: 0,
            click_sound: None,
            activate_on_click: false,
            style: ListBoxStyle {
                hover_bg: art.sprite("gy0", "xuanzhekuang").to_ui_visual(),
                ..Default::default()
            },
        };
        authored_control(&mut child, &art, "StaticMoney")?;
        authored_control(&mut child, &art, "StaticNeedMoney")?;
        Ok(Self {
            shops,
            shop,
            callback,
            flow: TradeFlow::default(),
            _layouts: [selector_layout, child_layout],
            selector,
            child,
            list_id,
            dialogs,
            dialog: None,
            smith: None,
            selected_equipment: None,
            cart: Vec::new(),
            category: None,
            arrow_focus: None,
            held_spin: None,
        })
    }

    pub(super) fn closed(&self) -> bool {
        self.flow.closed
    }

    pub(super) fn poll(window: &mut Option<Self>) -> ContinuationState {
        if window.as_ref().is_some_and(|window| !window.closed()) {
            ContinuationState::Loop
        } else {
            *window = None;
            ContinuationState::Completed
        }
    }

    pub(super) fn selector_click(&mut self, name: &str) -> Option<TaskCallback> {
        if self.closed()
            || self.flow.list.is_some()
            || !self
                .selector
                .node_by_name(name)
                .is_some_and(|node| node.visible)
        {
            return None;
        }
        let action = match name {
            "BtnBuyEquip" => TradeAction::Open(TradeList::Buy(ShopGoodsKind::Equipment)),
            "BtnSellEquip" => TradeAction::Open(TradeList::SellEquipment),
            "BtnBuyProp" => TradeAction::Open(TradeList::Buy(ShopGoodsKind::Property)),
            "BtnSellProp" => TradeAction::Open(TradeList::SellProperties),
            "BtnBuyDescription" => TradeAction::Open(TradeList::Buy(ShopGoodsKind::Recipe)),
            "BtnSmith" => {
                let smith = self.smith.as_mut()?;
                smith.enter();
                TradeAction::Open(TradeList::Smith)
            }
            "BtnTask" if self.callback.is_some() => TradeAction::Task,
            "BtnExit" => TradeAction::Close,
            _ => return None,
        };
        if self.flow.apply(action) {
            return self.callback.take();
        }
        self.child.reset_pointer();
        self.reset_selection();
        None
    }

    fn reset_selection(&mut self) {
        self.held_spin = None;
        self.selected_equipment = None;
        if let Some(node) = self.child.node_by_name_mut("List")
            && let ControlKind::ListBox {
                selected, scroll, ..
            } = &mut node.kind
        {
            *selected = None;
            *scroll = 0;
        }
    }

    pub(super) fn close_child(&mut self) {
        self.flow.apply(TradeAction::Back);
        self.reset_selection();
        self.cart.clear();
        self.dialog = None;
        self.category = None;
        self.arrow_focus = None;
        self.selector.reset_pointer();
    }

    fn quantity(&self, id: i32) -> i32 {
        self.cart
            .iter()
            .find(|line| line.0 == id)
            .map_or(0, |line| line.1)
    }

    fn step_quantity(&mut self, id: i32, delta: i32, limit: i32) {
        if let Some(index) = self.cart.iter().position(|line| line.0 == id) {
            let next = self.cart[index].1.saturating_add(delta).clamp(0, limit);
            if next == 0 {
                self.cart.remove(index);
            } else {
                self.cart[index].1 = next;
            }
        } else if delta > 0 && limit > 0 {
            self.cart.push((id, delta.min(limit)));
        }
    }

    fn selected_row(&self) -> Option<usize> {
        let node = self.child.node_by_name("List")?;
        match &node.kind {
            ControlKind::ListBox { selected, .. } => *selected,
            _ => None,
        }
    }

    fn select_row(&mut self, row: usize) {
        if let Some(node) = self.child.node_by_name_mut("List")
            && let ControlKind::ListBox {
                selected, scroll, ..
            } = &mut node.kind
        {
            let visible = (node.rect.height / ROW_HEIGHT).floor().max(1.) as usize;
            *selected = Some(row);
            *scroll = (*scroll).clamp((row + 1).saturating_sub(visible), row);
        }
    }

    fn open_dialog(&mut self, dialog: TradeDialog) {
        self.held_spin = None;
        self.dialogs.reset();
        self.child.reset_pointer();
        self.dialog = Some(dialog);
    }

    fn request_confirmation(
        &mut self,
        mode: TradeList,
        has_rows: bool,
        selected: Option<(i32, Option<u64>)>,
        state: &Pal4PersistentState,
    ) {
        if self.dialog.is_some() || !has_rows {
            return;
        }
        let dialog = match (mode, selected) {
            (TradeList::SellProperties | TradeList::Buy(ShopGoodsKind::Property), _) => {
                if self.cart.is_empty() {
                    TradeDialog::Notice(if mode == TradeList::SellProperties {
                        0x77
                    } else {
                        0x76
                    })
                } else {
                    TradeDialog::Confirm(Order::Properties(mode))
                }
            }
            (TradeList::SellEquipment, Some((_, Some(handle))))
                if state.trade_equipment_is_worn(handle) =>
            {
                TradeDialog::Notice(0x104)
            }
            (TradeList::SellEquipment, Some((_, Some(handle)))) => {
                TradeDialog::Confirm(Order::EquipmentSale(handle))
            }
            (TradeList::Buy(ShopGoodsKind::Recipe), Some((id, _)))
                if state.has_prescription(id) =>
            {
                TradeDialog::Notice(0xcb)
            }
            (TradeList::Buy(kind), Some((id, _))) => TradeDialog::Confirm(Order::Buy(kind, id)),
            _ => return,
        };
        self.open_dialog(dialog);
    }

    fn answer_dialog(
        &mut self,
        yes: bool,
        catalog: &GameplayCatalog,
        state: &mut Pal4PersistentState,
        globals: &[u32],
    ) {
        let Some(TradeDialog::Confirm(order)) = self.dialog.take() else {
            return;
        };
        if !yes {
            return;
        }
        let result = match order {
            Order::Properties(mode) => {
                let trade = if mode == TradeList::SellProperties {
                    PropertyTrade::Sell
                } else {
                    PropertyTrade::Buy {
                        shops: &self.shops,
                        shop: &self.shop,
                        globals,
                    }
                };
                trade_properties(catalog, state, trade, &self.cart)
            }
            Order::EquipmentSale(handle) => state.sell_equipment_instance(handle, catalog),
            Order::Buy(kind, id) => {
                buy_single(&self.shops, catalog, state, &self.shop, kind, id, globals)
            }
        };
        let message = match result {
            Ok(()) => {
                self.cart.clear();
                if matches!(
                    order,
                    Order::EquipmentSale(_) | Order::Properties(TradeList::SellProperties)
                ) {
                    self.reset_selection();
                }
                0x108
            }
            Err(err) => {
                log::warn!("PAL4 shop transaction refused: {err:#}");
                0x2d
            }
        };
        self.open_dialog(TradeDialog::Notice(message));
    }

    fn prepare_dialog(
        &mut self,
        ui: &ComRc<IUiHost>,
        screen: Rect,
        scale: f32,
        pointer: UiPointer,
        key: Option<Key>,
        catalog: &GameplayCatalog,
    ) -> Option<(TradeDialogFrame, Option<TradeIntent>)> {
        let (string, confirm) = match self.dialog.as_ref()? {
            TradeDialog::Confirm(_) => (0x2c, true),
            TradeDialog::Notice(id) => (*id, false),
        };
        let mode = if confirm {
            DialogButtons::YesNo
        } else {
            DialogButtons::Ok
        };
        let origin = dialog_origin(screen, scale, confirm);
        let (controls, result) = self
            .dialogs
            .get_mut(mode)
            .resolve_pointer(ui, origin, scale, pointer);
        let fallback = match string {
            0x2c => "确定交易？",
            0x76 | 0x77 => "未选择交易数量。",
            0xcb => "已习得此图谱。",
            0x108 => "交易成功。",
            _ => "交易失败。",
        };
        let text = catalog
            .game_strings
            .get(&string)
            .map_or(fallback, String::as_str)
            .to_owned();
        let action = if key == Some(Key::Escape) || !confirm && key == Some(Key::Enter) {
            Some(false)
        } else {
            result.map(|answer| answer == DialogResult::Yes)
        };
        Some((
            TradeDialogFrame {
                mode,
                controls,
                origin,
                text,
            },
            action.map(TradeIntent::Answer),
        ))
    }

    fn present_dialog(&self, ui: &ComRc<IUiHost>, scale: f32, dialog: &TradeDialogFrame) {
        let [x, y] = dialog.origin;
        self.dialogs
            .get(dialog.mode)
            .present(ui, &dialog.controls, None);
        ui.text_at_native(
            0,
            x + 22. * scale,
            y + 18. * scale,
            13. * scale,
            232. * scale,
            0.,
            1.,
            1.,
            1.,
            1.,
            &dialog.text,
        );
    }

    pub(super) fn paint_screen(
        &mut self,
        ui: &ComRc<IUiHost>,
        imgui: &imgui::Ui,
        session: &Rc<RefCell<Pal4Session>>,
        globals: &[u32],
    ) -> Option<TradeCommand> {
        use imgui::MouseButton::Left;
        let [x, y] = imgui.io().mouse_pos;
        let pointer = UiPointer {
            x,
            y,
            clicked: imgui.is_mouse_clicked(Left),
            down: imgui.is_mouse_down(Left),
            released: imgui.is_mouse_released(Left),
            double_clicked: imgui.is_mouse_double_clicked(Left),
            wheel: imgui.io().mouse_wheel,
        };
        let key = [
            (Key::Escape, imgui::Key::Escape),
            (Key::Enter, imgui::Key::Enter),
            (Key::Enter, imgui::Key::KeypadEnter),
            (Key::Up, imgui::Key::UpArrow),
            (Key::Down, imgui::Key::DownArrow),
            (Key::Left, imgui::Key::LeftArrow),
            (Key::Right, imgui::Key::RightArrow),
        ]
        .into_iter()
        .find_map(|(key, raw)| imgui.is_key_pressed_no_repeat(raw).then_some(key));
        self.paint_input(ui, session, globals, pointer, key, imgui.io().delta_time)
    }

    fn paint_input(
        &mut self,
        ui: &ComRc<IUiHost>,
        session: &Rc<RefCell<Pal4Session>>,
        globals: &[u32],
        pointer: UiPointer,
        key: Option<Key>,
        delta: f32,
    ) -> Option<TradeCommand> {
        if self.closed() {
            return None;
        }
        let (screen, scale) = Rect::viewport(ui).fit(800., 600.);
        let Some(mode) = self.flow.list else {
            let events = self
                .selector
                .render(ui, [screen.x, screen.y], scale, pointer);
            for event in events {
                let UiEvent::Clicked { name, .. } = event else {
                    continue;
                };
                return Some(TradeCommand(TradeIntent::Selector(name)));
            }
            return None;
        };
        if mode == TradeList::Smith {
            return self
                .smith
                .as_mut()
                .map(|smith| TradeCommand(smith.draw(ui, screen, scale, pointer)));
        }

        let mut session = session.borrow_mut();
        let rows = self.prepare_rows(mode, &mut session, globals);
        let (frame, command) = self.prepare_list(
            ui, screen, scale, pointer, key, delta, mode, &rows, &session,
        );
        drop(session);
        self.present_list(ui, &frame);
        command.map(TradeCommand)
    }

    fn prepare_rows(
        &mut self,
        mode: TradeList,
        session: &mut Pal4Session,
        globals: &[u32],
    ) -> TradeRows {
        let catalog = session.catalog();
        let mut entries: Vec<_> = match mode {
            TradeList::Buy(kind) => self
                .shops
                .unlocked_stock(&self.shop, kind, globals)
                .map(|id| (id, None, 1))
                .collect(),
            TradeList::SellEquipment => session
                .state_mut()
                .trade_equipment_ranges(&catalog)
                .into_iter()
                .map(|(range, id)| {
                    (
                        id,
                        Some(*range.start()),
                        (range.end() - range.start() + 1) as usize,
                    )
                })
                .collect(),
            TradeList::SellProperties => session
                .state()
                .property_inventory_ids()
                .map(|id| (id, None, 1))
                .collect(),
            TradeList::Smith => unreachable!("Smith does not use the trade list"),
        };
        let property_mode = mode.has_quantities();
        let mut groups: Vec<_> = entries
            .iter()
            .filter(|(id, _, _)| mode.shows_item(&catalog, *id))
            .filter_map(|(id, _, _)| mode.filter_kind(&catalog, *id))
            .collect();
        groups.sort_unstable();
        groups.dedup();
        // Retail enables the arrows from raw category counts, before building visible rows.
        let mut arrow_groups = groups.clone();
        if mode == TradeList::SellEquipment {
            for role in 0..PLAYER_COUNT {
                for slot in 0..6 {
                    if let Some(kind) = session
                        .state()
                        .equipped_item_at(role, slot)
                        .and_then(|id| mode.filter_kind(&catalog, id))
                        && !arrow_groups.contains(&kind)
                    {
                        arrow_groups.push(kind);
                    }
                }
            }
        } else if mode == TradeList::Buy(ShopGoodsKind::Recipe) {
            for (id, _, _) in &entries {
                if let Some(kind) = mode.filter_kind(&catalog, *id)
                    && !arrow_groups.contains(&kind)
                {
                    arrow_groups.push(kind);
                }
            }
        }
        let arrows_enabled = arrow_groups.len() > 1;
        if !self.category.is_some_and(|group| groups.contains(&group)) {
            let next = groups.first().copied();
            if self.category != next {
                self.category = next;
                self.cart.clear();
                self.reset_selection();
            }
        }
        entries.retain(|(id, _, _)| {
            mode.shows_item(&catalog, *id) && mode.filter_kind(&catalog, *id) == self.category
        });
        let names = entries.iter().map(|(id, _, _)| {
            if property_mode {
                let item = catalog.properties.get(id)?;
                let price = if mode == TradeList::SellProperties {
                    item.price / 4
                } else {
                    item.price
                };
                return Some(format!("{}    {}", item.name, price));
            }
            match mode {
                TradeList::SellEquipment => catalog
                    .equipment
                    .get(id)
                    .map(|item| format!("{}    {}", item.name, item.price / 4)),
                TradeList::Buy(ShopGoodsKind::Equipment) => catalog
                    .equipment
                    .get(id)
                    .map(|item| format!("{}    {}", item.name, item.price)),
                TradeList::Buy(ShopGoodsKind::Recipe) => catalog
                    .prescriptions
                    .get(id)
                    .map(|item| format!("{}    {}", item.name, item.price)),
                _ => None,
            }
        });
        // Missing definitions are not actionable rows. Keep selection indices aligned.
        let (entries, names): (Vec<_>, Vec<_>) = entries
            .iter()
            .copied()
            .zip(names)
            .filter_map(|(id, name)| Some((id, name?)))
            .unzip();
        let row_ends: Vec<_> = if mode == TradeList::SellEquipment {
            entries
                .iter()
                .scan(0, |end, &(_, _, count)| {
                    *end += count;
                    Some(*end)
                })
                .collect()
        } else {
            Vec::new()
        };
        let row_count = row_ends.last().copied().unwrap_or(entries.len());
        if let Some(node) = self.child.node_by_name_mut("List")
            && let ControlKind::ListBox {
                items,
                row_ends: list_row_ends,
                selected,
                ..
            } = &mut node.kind
        {
            *items = names;
            list_row_ends.clone_from(&row_ends);
            if mode == TradeList::SellEquipment
                && selected
                    .and_then(|row| trade_row(&entries, &row_ends, row))
                    .and_then(|(_, handle)| handle)
                    != self.selected_equipment
            {
                *selected = None;
                self.selected_equipment = None;
            }
        }
        if mode != TradeList::SellEquipment
            && row_count > 0
            && self.selected_row().is_none_or(|row| row >= row_count)
        {
            self.select_row(0);
        }
        if !arrows_enabled {
            self.arrow_focus = None;
        }
        for (name, direction) in [("BtnLeftArrow", Key::Left), ("BtnRightArrow", Key::Right)] {
            if let Some(node) = self.child.node_by_name_mut(name) {
                node.enabled = arrows_enabled;
                if let ControlKind::Button { selected, .. } = &mut node.kind {
                    *selected = self.arrow_focus == Some(direction);
                }
            }
        }
        if let Some(node) = self.child.node_by_name_mut("StaticMoney") {
            node.set_caption(Some(session.state().money().to_string()));
        }
        let total: i64 = self
            .cart
            .iter()
            .filter_map(|&(id, quantity)| {
                let price = catalog.properties.get(&id)?.price;
                let unit = if mode == TradeList::SellProperties {
                    price / 4
                } else {
                    price
                };
                Some(i64::from(unit) * i64::from(quantity))
            })
            .sum();
        if let Some(node) = self.child.node_by_name_mut("StaticNeedMoney") {
            node.set_caption(property_mode.then(|| total.to_string()));
        }
        TradeRows {
            entries,
            ends: row_ends,
            groups,
            arrows_enabled,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_list(
        &mut self,
        ui: &ComRc<IUiHost>,
        screen: Rect,
        scale: f32,
        pointer: UiPointer,
        key: Option<Key>,
        delta: f32,
        mode: TradeList,
        rows: &TradeRows,
        session: &Pal4Session,
    ) -> (TradeListFrame, Option<TradeIntent>) {
        let dialog_was_open = self.dialog.is_some();
        let child_pointer = if dialog_was_open {
            UiPointer::disabled()
        } else {
            pointer
        };
        let origin = [screen.x, screen.y];
        let (frame, events) = self
            .child
            .update_frame(ui, origin, [scale; 2], child_pointer, None);
        let spins = if mode.has_quantities() {
            self.prepare_spins(&frame, mode, &rows.entries, session.state())
        } else {
            Vec::new()
        };
        let spin_hover = spins.iter().find_map(|row| row.target_at(child_pointer));
        for event in &events {
            if let UiEvent::SoundRequested { sound_id } = event {
                ui.play_sound(*sound_id);
            }
        }
        let mut frame = TradeListFrame {
            controls: frame,
            spins,
            spin_hover,
            scale,
            dialog: None,
        };
        if let Some((dialog, action)) =
            self.prepare_dialog(ui, screen, scale, pointer, key, &session.catalog())
        {
            frame.dialog = Some(dialog);
            return (frame, action);
        }
        let action = self.resolve_list(
            child_pointer,
            origin,
            scale,
            spin_hover,
            events,
            key,
            delta,
            mode,
            rows,
            session.state(),
        );
        (frame, Some(action))
    }

    fn present_list(&self, ui: &ComRc<IUiHost>, frame: &TradeListFrame) {
        self.child.paint_frame(ui, &frame.controls);
        for spin in &frame.spins {
            spin.paint(ui, frame.scale, frame.spin_hover);
        }
        if let Some(dialog) = &frame.dialog {
            self.present_dialog(ui, frame.scale, dialog);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_list(
        &mut self,
        child_pointer: UiPointer,
        origin: [f32; 2],
        scale: f32,
        spin_hover: Option<SpinTarget>,
        events: Vec<UiEvent>,
        key: Option<Key>,
        delta: f32,
        mode: TradeList,
        rows: &TradeRows,
        state: &Pal4PersistentState,
    ) -> TradeIntent {
        let property_mode = mode.has_quantities();
        let mut arrow_focus = self.arrow_focus;
        if child_pointer.clicked
            && self
                .child
                .screen_rect(self.list_id, origin, scale)
                .is_some_and(|rect| rect.contains(child_pointer.x, child_pointer.y))
        {
            arrow_focus = None;
        }
        if child_pointer.clicked {
            self.held_spin = spin_hover.map(HeldSpin::new);
        }
        let mut steps = [None, None];
        if (child_pointer.released || !child_pointer.down)
            && let Some(held) = self.held_spin.take()
            && child_pointer.released
            && spin_hover == Some(held.target)
        {
            let SpinTarget { id, delta, .. } = held.target;
            arrow_focus = None;
            steps[0] = Some(QuantityStep {
                id,
                delta,
                limit: quantity_limit(mode, state, id),
            });
        }
        let mut request = false;
        let mut filter_step = None;
        for event in events {
            match event {
                UiEvent::Clicked { name, .. } if name == "BtnClose" || name == "BtnCancel" => {
                    return TradeIntent::Back;
                }
                UiEvent::Clicked { name, .. } if name == "BtnOk" => request = true,
                UiEvent::Clicked { name, .. } if name == "BtnLeftArrow" => {
                    filter_step = Some(-1);
                }
                UiEvent::Clicked { name, .. } if name == "BtnRightArrow" => {
                    filter_step = Some(1);
                }
                UiEvent::ListSelectionChanged { name, .. } if name == "List" => {
                    arrow_focus = None;
                }
                UiEvent::ListActivated { name, .. } if name == "List" && !property_mode => {
                    request = true;
                }
                _ => {}
            }
        }
        let mut select = None;
        let selected = self.selected_row();
        match key {
            Some(Key::Escape) => return TradeIntent::Back,
            Some(Key::Enter) => request = true,
            Some(Key::Up) if arrow_focus.is_none() => match selected {
                Some(0) if rows.arrows_enabled => arrow_focus = Some(Key::Right),
                Some(row) if row > 0 => select = Some(row - 1),
                _ => {}
            },
            Some(Key::Down) if arrow_focus.take().is_some() => select = Some(0),
            Some(Key::Down) => {
                if let Some(row) = selected.filter(|row| row + 1 < rows.len()) {
                    select = Some(row + 1);
                }
            }
            Some(direction @ (Key::Left | Key::Right)) if arrow_focus.is_some() => {
                arrow_focus = Some(direction);
            }
            Some(direction @ (Key::Left | Key::Right)) if property_mode => {
                if let Some(&(id, _, _)) = selected.and_then(|row| rows.entries.get(row)) {
                    let delta = if direction == Key::Right { 1 } else { -1 };
                    steps[1] = Some(QuantityStep {
                        id,
                        delta,
                        limit: quantity_limit(mode, state, id),
                    });
                }
            }
            _ => {}
        }
        if let Some(step) = filter_step
            && rows.arrows_enabled
            && let Some(index) = rows
                .groups
                .iter()
                .position(|group| Some(*group) == self.category)
        {
            let next = (index as isize + step).rem_euclid(rows.groups.len() as isize) as usize;
            return TradeIntent::Category(rows.groups[next], arrow_focus);
        }
        let selected = select.or(selected).and_then(|row| rows.row(row));
        let mut repeat = None;
        if let Some(held) = self.held_spin.as_mut() {
            let SpinTarget {
                row,
                id,
                delta: step,
            } = held.target;
            if !property_mode || rows.entries.get(row).is_none_or(|entry| entry.0 != id) {
                self.held_spin = None;
            } else if held.tick(delta) {
                repeat = Some((
                    row,
                    QuantityStep {
                        id,
                        delta: step,
                        limit: quantity_limit(mode, state, id),
                    },
                ));
            }
        }
        TradeIntent::List(ListCommand {
            arrow_focus,
            select,
            steps,
            equipment: selected.and_then(|(_, handle)| handle),
            request: request.then_some(ConfirmationRequest {
                mode,
                has_rows: rows.len() > 0,
                selected,
            }),
            repeat,
        })
    }

    pub(super) fn commit(
        &mut self,
        TradeCommand(intent): TradeCommand,
        session: &Rc<RefCell<Pal4Session>>,
        globals: &[u32],
    ) -> Option<TaskCallback> {
        match intent {
            TradeIntent::Selector(name) => return self.selector_click(&name),
            TradeIntent::Back => self.close_child(),
            TradeIntent::Smith(command) => {
                if self
                    .smith
                    .as_mut()
                    .is_some_and(|smith| smith.commit(command))
                {
                    self.close_child();
                }
            }
            TradeIntent::Answer(yes) => {
                let mut session = session.borrow_mut();
                let catalog = session.catalog();
                self.answer_dialog(yes, &catalog, session.state_mut(), globals);
            }
            TradeIntent::Category(category, arrow_focus) => {
                self.arrow_focus = arrow_focus;
                self.category = Some(category);
                self.cart.clear();
                self.reset_selection();
            }
            TradeIntent::List(command) => {
                self.arrow_focus = command.arrow_focus;
                if let Some(row) = command.select {
                    self.select_row(row);
                }
                for step in command.steps.into_iter().flatten() {
                    self.step_quantity(step.id, step.delta, step.limit);
                }
                self.selected_equipment = command.equipment;
                if let Some(request) = command.request {
                    self.request_confirmation(
                        request.mode,
                        request.has_rows,
                        request.selected,
                        session.borrow().state(),
                    );
                }
                // Opening a dialog cancels the hold before a repeat can change the order.
                if self.dialog.is_none()
                    && let Some((row, step)) = command.repeat
                {
                    self.arrow_focus = None;
                    self.step_quantity(step.id, step.delta, step.limit);
                    self.select_row(row);
                }
            }
        }
        None
    }

    fn prepare_spins(
        &self,
        frame: &UiTreeFrame,
        mode: TradeList,
        entries: &[(i32, Option<u64>, usize)],
        state: &Pal4PersistentState,
    ) -> Vec<SpinRow> {
        frame
            .list_box_rows(self.list_id)
            .map(|(row, bounds)| {
                let (id, _, _) = entries[row];
                SpinRow {
                    row,
                    id,
                    bounds,
                    quantity: self.quantity(id),
                    limit: quantity_limit(mode, state, id),
                }
            })
            .collect()
    }
}

fn authored_control<'a>(
    tree: &'a mut UiTree,
    art: &NativeLayout,
    name: &str,
) -> Result<&'a mut UiNode> {
    if tree.node_by_name(name).is_none() {
        let id = art
            .find(name)
            .with_context(|| format!("missing PAL4 trade control {name}"))?;
        let rect = art.rect(name);
        tree.push_root(UiNode::new(
            id as u32,
            name,
            UiRect::new(rect.x, rect.y, rect.w, rect.h),
            ControlKind::Static,
        ));
    }
    tree.node_by_name_mut(name)
        .context("missing PAL4 trade node")
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::store_ext::StoreExt2;
    use radiance::input::{Axis, AxisState, InputEngine, KeyState};
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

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
    fn equipment_rows_resolve_exact_handles_across_compact_ranges() {
        let count = i32::MAX as usize;
        let entries = [(3501, Some(0), count), (3501, Some(count as u64 + 9), 2)];
        let ends = [count, count + 2];
        assert_eq!(
            trade_row(&entries, &ends, count - 1),
            Some((3501, Some(count as u64 - 1)))
        );
        assert_eq!(
            trade_row(&entries, &ends, count + 1),
            Some((3501, Some(count as u64 + 10)))
        );
        assert_eq!(trade_row(&entries, &ends, count + 2), None);
    }

    struct TradeFixture {
        window: TradeWindow,
        catalog: Rc<GameplayCatalog>,
        session: Rc<RefCell<Pal4Session>>,
        ui: ComRc<IUiHost>,
        recording: Rc<RecordingUiHost>,
        globals: [u32; 34],
    }

    impl TradeFixture {
        fn new(shop: &str) -> Self {
            let root = std::env::var("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
            let vfs = packfs::init_virtual_fs(&root, None);
            let factory = Rc::new(crate::openpal4::object_blend::tests::Factory::default());
            let cache = Rc::new(RefCell::new(ImguiTextureCache::new(factory)));
            let window = TradeWindow::from_assets(&vfs, cache, shop.into(), None).unwrap();
            let catalog = Rc::new(GameplayCatalog::load(&vfs).unwrap());
            let mut session = Pal4Session::new();
            session.install_catalog(catalog.clone()).unwrap();
            let (recording, ui) = RecordingUiHost::create();
            recording.set_display_size(800, 600);
            Self {
                window,
                catalog,
                session: Rc::new(RefCell::new(session)),
                ui,
                recording,
                globals: [0; 34],
            }
        }

        fn frame(&mut self, pointer: UiPointer, key: Option<Key>) {
            self.timed_frame(pointer, key, 0.);
        }

        fn timed_frame(&mut self, pointer: UiPointer, key: Option<Key>, delta: f32) {
            if let Some(command) = self.paint(pointer, key, delta) {
                assert!(
                    self.window
                        .commit(command, &self.session, &self.globals)
                        .is_none()
                );
            }
        }

        fn paint(
            &mut self,
            pointer: UiPointer,
            key: Option<Key>,
            delta: f32,
        ) -> Option<TradeCommand> {
            self.window
                .paint_input(&self.ui, &self.session, &self.globals, pointer, key, delta)
        }

        fn key(&mut self, key: Key) {
            self.frame(UiPointer::default(), Some(key));
        }

        fn click(&mut self, name: &str) {
            let (screen, scale) = Rect::viewport(&self.ui).fit(800., 600.);
            let origin = [screen.x, screen.y];
            let rect = if let Some(dialog) = &self.window.dialog {
                let origin =
                    dialog_origin(screen, scale, matches!(dialog, TradeDialog::Confirm(_)));
                self.window.dialogs.button_rect(name, origin, scale)
            } else {
                let tree = if self.window.flow.list.is_none() {
                    &self.window.selector
                } else {
                    &self.window.child
                };
                tree.screen_rect(tree.node_by_name(name).unwrap().id, origin, scale)
            };
            let rect = rect.unwrap();
            self.click_at(rect.x + rect.width / 2., rect.y + rect.height / 2.);
        }

        fn click_at(&mut self, x: f32, y: f32) {
            self.frame(
                UiPointer {
                    x,
                    y,
                    clicked: true,
                    down: true,
                    ..Default::default()
                },
                None,
            );
            self.frame(
                UiPointer {
                    x,
                    y,
                    released: true,
                    ..Default::default()
                },
                None,
            );
        }

        fn add(&self, id: i32, quantity: i32) {
            self.session
                .borrow_mut()
                .state_mut()
                .add_property(id, quantity, &self.catalog)
                .unwrap();
        }

        fn visible_rows(&self) -> &[String] {
            let ControlKind::ListBox { items, .. } =
                &self.window.child.node_by_name("List").unwrap().kind
            else {
                panic!("missing trade list");
            };
            items
        }

        fn owned(&self, id: i32) -> i32 {
            self.session.borrow().state().equipment_count(id)
        }

        fn money(&self) -> i32 {
            self.session.borrow().state().money()
        }
    }

    #[test]
    #[ignore = "requires original PAL4 trade assets; set PAL4_ASSET_ROOT"]
    fn original_equipment_and_recipe_arrows_wrap_through_available_categories() {
        for (kind, button) in [
            (ShopGoodsKind::Equipment, "BtnBuyEquip"),
            (ShopGoodsKind::Recipe, "BtnBuyDescription"),
        ] {
            let mode = TradeList::Buy(kind);
            let (mut fixture, expected) = ["shop035", "shop026", "shop015", "shop005"]
                .into_iter()
                .find_map(|shop| {
                    let mut fixture = TradeFixture::new(shop);
                    fixture.globals.fill(i32::MAX as u32);
                    let mut expected = std::collections::BTreeMap::<_, Vec<_>>::new();
                    for id in fixture
                        .window
                        .shops
                        .unlocked_stock(shop, kind, &fixture.globals)
                    {
                        let (category, name, price) = match kind {
                            ShopGoodsKind::Equipment => {
                                let item = fixture.catalog.equipment.get(&id)?;
                                (item.kind as i32, &item.name, item.price)
                            }
                            ShopGoodsKind::Recipe => {
                                let item = fixture.catalog.prescriptions.get(&id)?;
                                if item.kind == 0
                                    && !fixture.catalog.equipment.contains_key(&item.product_id)
                                {
                                    continue;
                                }
                                (item.kind, &item.name, item.price)
                            }
                            _ => unreachable!(),
                        };
                        expected
                            .entry(category)
                            .or_default()
                            .push(format!("{name}    {price}"));
                    }
                    (expected.len() > 1).then_some((fixture, expected))
                })
                .expect("retail shop with stock in multiple categories");

            fixture.click(button);
            assert_eq!(fixture.window.flow.list, Some(mode));
            fixture.frame(UiPointer::default(), None);
            let mut forward = expected.iter().cycle();
            let (category, rows) = forward.next().unwrap();
            assert_eq!(fixture.window.category, Some(*category));
            assert_eq!(fixture.visible_rows(), rows);
            fixture.key(Key::Up);
            assert_eq!(fixture.window.arrow_focus, Some(Key::Right));
            fixture.key(Key::Left);
            assert_eq!(fixture.window.arrow_focus, Some(Key::Left));
            assert_eq!(fixture.window.category, Some(*category));
            for (category, rows) in forward.take(expected.len()) {
                fixture.click("BtnRightArrow");
                fixture.frame(UiPointer::default(), None);
                assert_eq!(fixture.window.category, Some(*category));
                assert_eq!(fixture.visible_rows(), rows);
            }
            fixture.click("BtnLeftArrow");
            fixture.frame(UiPointer::default(), None);
            let (category, rows) = expected.last_key_value().unwrap();
            assert_eq!(fixture.window.category, Some(*category));
            assert_eq!(fixture.visible_rows(), rows);
        }
    }

    #[test]
    #[ignore = "requires original PAL4 trade assets; set PAL4_ASSET_ROOT"]
    fn original_equipment_sale_rejects_only_the_active_worn_handle() {
        let mut fixture = TradeFixture::new("shop026");
        let id = fixture
            .catalog
            .equipment
            .values()
            .find(|item| item.price >= 4)
            .unwrap()
            .id;
        {
            let mut session = fixture.session.borrow_mut();
            let state = session.state_mut();
            state.set_in_team(0, true);
            state.add_player_equip(0, id, &fixture.catalog).unwrap();
            state.add_player_equip(1, id, &fixture.catalog).unwrap();
            state.add_equipment(id, 1);
        }
        let balance = fixture.money();
        fixture.click("BtnSellEquip");
        fixture.frame(UiPointer::default(), None);
        assert_eq!(fixture.visible_rows().len(), 2);
        let list = fixture.window.child.node_by_name("List").unwrap();
        let rect = fixture
            .window
            .child
            .screen_rect(list.id, [0., 0.], 1.)
            .unwrap();
        let x = rect.x + rect.width / 2.;
        let y = rect.y + ROW_HEIGHT / 2.;
        fixture.click_at(x, y);
        fixture.click("BtnOk");
        assert!(matches!(
            fixture.window.dialog,
            Some(TradeDialog::Notice(0x104))
        ));
        assert_eq!((fixture.owned(id), fixture.money()), (1, balance));
        fixture.click("BtOk");
        fixture.click_at(x, y + ROW_HEIGHT);
        fixture.click("BtnOk");
        assert!(matches!(
            fixture.window.dialog,
            Some(TradeDialog::Confirm(Order::EquipmentSale(_)))
        ));
        fixture.click("BtYes");
        assert_eq!(fixture.owned(id), 0);
        assert_eq!(
            fixture.money(),
            balance + fixture.catalog.equipment[&id].price / 4
        );
        fixture.click("BtOk");
        fixture.frame(UiPointer::default(), None);
        assert_eq!(fixture.visible_rows().len(), 1);

        let kind = fixture.catalog.equipment[&id].kind;
        let other = fixture
            .catalog
            .equipment
            .values()
            .find(|item| item.kind != kind)
            .unwrap();
        fixture
            .session
            .borrow_mut()
            .state_mut()
            .add_equipment(other.id, 1);
        let other_category = other.kind as i32;
        fixture.frame(UiPointer::default(), None);
        fixture.click("BtnRightArrow");
        fixture.frame(UiPointer::default(), None);
        assert_eq!(fixture.window.category, Some(other_category));
        assert_eq!(fixture.visible_rows().len(), 1);
        fixture.click("BtnLeftArrow");
        fixture.frame(UiPointer::default(), None);
        assert_eq!(fixture.window.category, Some(kind as i32));
    }

    #[test]
    #[ignore = "requires original PAL4 trade assets; set PAL4_ASSET_ROOT"]
    fn original_property_buy_requires_yes_and_preserves_the_cart_on_refusal() {
        let mut fixture = TradeFixture::new("shop004");
        fixture.globals[26] = 2;
        let id = fixture
            .window
            .shops
            .unlocked_stock("shop004", ShopGoodsKind::Property, &fixture.globals)
            .filter(|id| fixture.catalog.properties[id].price > 0)
            .min_by_key(|id| fixture.catalog.properties[id].category)
            .unwrap();
        fixture.add(id, 98);
        let original_money = fixture.money();
        fixture
            .session
            .borrow_mut()
            .state_mut()
            .add_money(-original_money);
        let price = fixture.catalog.properties[&id].price;

        fixture.click("BtnBuyProp");
        fixture.click("BtnOk");
        assert!(matches!(
            fixture.window.dialog,
            Some(TradeDialog::Notice(0x76))
        ));
        fixture.click("BtOk");
        assert!(fixture.window.cart.is_empty());
        fixture.key(Key::Right);
        fixture.key(Key::Right);
        assert_eq!(fixture.window.cart, [(id, 1)]);
        fixture.click("BtnOk");
        assert!(matches!(
            fixture.window.dialog,
            Some(TradeDialog::Confirm(_))
        ));
        assert_eq!(fixture.owned(id), 98);
        assert_eq!(fixture.money(), 0);
        fixture.click("BtNo");
        assert!(fixture.window.dialog.is_none());
        assert_eq!(fixture.window.cart, [(id, 1)]);
        assert_eq!(fixture.owned(id), 98);

        fixture.key(Key::Enter);
        fixture.key(Key::Enter);
        assert!(matches!(
            fixture.window.dialog,
            Some(TradeDialog::Confirm(_))
        ));
        let (screen, scale) = Rect::viewport(&fixture.ui).fit(800., 600.);
        let yes = fixture
            .window
            .dialogs
            .button_rect("BtYes", dialog_origin(screen, scale, true), scale)
            .unwrap();
        let yes_pos = [yes.x + yes.width / 2., yes.y + yes.height / 2.];
        fixture.frame(UiPointer::new(yes_pos, true, true), None);
        fixture.frame(UiPointer::new(yes_pos, true, false), Some(Key::Escape));
        let underlying = fixture.window.child.node_by_name("BtnOk").unwrap().rect;
        fixture.frame(
            UiPointer {
                x: screen.x + (underlying.x + underlying.width / 2.) * scale,
                y: screen.y + (underlying.y + underlying.height / 2.) * scale,
                released: true,
                ..Default::default()
            },
            None,
        );
        assert!(fixture.window.dialog.is_none());
        assert_eq!(fixture.window.cart, [(id, 1)]);
        assert_eq!(fixture.owned(id), 98);

        fixture.key(Key::Enter);
        fixture.click("BtYes");
        assert!(matches!(
            fixture.window.dialog,
            Some(TradeDialog::Notice(0x2d))
        ));
        assert_eq!(fixture.window.cart, [(id, 1)]);
        assert_eq!(fixture.owned(id), 98);
        fixture.key(Key::Enter);
        assert!(fixture.window.dialog.is_none());
        fixture.session.borrow_mut().state_mut().add_money(price);
        fixture.click("BtnOk");
        fixture.add(id, 1);
        fixture.click("BtYes");
        assert!(matches!(
            fixture.window.dialog,
            Some(TradeDialog::Notice(0x2d))
        ));
        assert_eq!(fixture.money(), price);
        assert_eq!(fixture.window.cart, [(id, 1)]);
        fixture.add(id, -1);
        fixture.click("BtOk");
        fixture.click("BtnOk");
        assert_eq!(fixture.money(), price);
        fixture.frame(UiPointer::new(yes_pos, true, true), None);
        let [x, y] = yes_pos;
        fixture.recording.calls.borrow_mut().clear();
        let command = fixture
            .paint(
                UiPointer {
                    x,
                    y,
                    released: true,
                    ..Default::default()
                },
                None,
                0.,
            )
            .expect("trade confirmation release command");
        assert!(matches!(
            fixture.window.dialog,
            Some(TradeDialog::Confirm(_))
        ));
        assert_eq!(fixture.window.cart, [(id, 1)]);
        assert_eq!(fixture.owned(id), 98);
        assert_eq!(fixture.money(), price);
        let confirmation = fixture
            .catalog
            .game_strings
            .get(&0x2c)
            .map_or("确定交易？", String::as_str);
        assert!(fixture.recording.calls.borrow().iter().any(|call| matches!(
            call, UiCall::TextAt { s, .. } if s == confirmation
        )));
        fixture
            .window
            .commit(command, &fixture.session, &fixture.globals);
        assert!(matches!(
            fixture.window.dialog,
            Some(TradeDialog::Notice(0x108))
        ));
        assert_eq!(fixture.owned(id), 99);
        assert_eq!(fixture.money(), 0);
        assert!(fixture.window.cart.is_empty());
    }

    #[test]
    #[ignore = "requires original PAL4 trade assets; set PAL4_ASSET_ROOT"]
    fn original_property_sell_edits_the_focused_row_and_cancel_keeps_the_waiter() {
        let mut fixture = TradeFixture::new("shop004");
        fixture.click("BtnSellProp");
        fixture.click("BtnOk");
        assert!(fixture.window.dialog.is_none());
        fixture.key(Key::Escape);

        let mut items = fixture
            .catalog
            .properties
            .values()
            .filter(|item| item.category == 0 && item.price >= 4);
        let first = items.next().unwrap().id;
        let second = items.next().unwrap().id;
        let other = fixture
            .catalog
            .properties
            .values()
            .find(|item| item.category == 1 && item.price >= 4)
            .unwrap()
            .id;
        fixture.add(second, 4);
        fixture.add(first, 1);
        fixture.add(other, 2);
        let balance = fixture.money();

        fixture.click("BtnSellProp");
        fixture.click("BtnOk");
        assert!(matches!(
            fixture.window.dialog,
            Some(TradeDialog::Notice(0x77))
        ));
        fixture.click("BtOk");
        let list = fixture.window.child.node_by_name("List").unwrap();
        fixture.click_at(
            list.rect.x + list.rect.width * 0.93,
            list.rect.y + ROW_HEIGHT / 2.,
        );
        fixture.key(Key::Right);
        assert_eq!(fixture.window.cart, [(first, 1)]);
        fixture.key(Key::Up);
        assert_eq!(fixture.window.arrow_focus, Some(Key::Right));
        fixture.key(Key::Left);
        assert_eq!(fixture.window.arrow_focus, Some(Key::Left));
        assert_eq!(fixture.window.cart, [(first, 1)]);
        fixture.key(Key::Down);
        fixture.key(Key::Left);
        fixture.key(Key::Left);
        assert!(fixture.window.cart.is_empty());
        fixture.key(Key::Down);
        fixture.key(Key::Right);
        fixture.key(Key::Right);
        assert_eq!(fixture.window.cart, [(second, 2)]);
        fixture.click("BtnOk");
        fixture.click("BtYes");
        assert_eq!(fixture.owned(first), 1);
        assert_eq!(fixture.owned(second), 2);
        assert_eq!(fixture.owned(other), 2);
        assert_eq!(
            fixture.money(),
            balance + 2 * (fixture.catalog.properties[&second].price / 4)
        );
        fixture.click("BtOk");

        for close in [Some("BtnCancel"), Some("BtnClose"), None] {
            fixture.key(Key::Right);
            assert!(!fixture.window.cart.is_empty());
            if let Some(close) = close {
                fixture.click(close);
            } else {
                fixture.key(Key::Escape);
            }
            assert_eq!(fixture.window.flow.list, None);
            assert!(fixture.window.cart.is_empty());
            assert_eq!(fixture.owned(first), 1);
            fixture.click("BtnSellProp");
        }
        fixture.click("BtnCancel");
        let mut window = Some(fixture.window);
        assert!(matches!(
            TradeWindow::poll(&mut window),
            ContinuationState::Loop
        ));
        assert!(window.is_some());
    }

    #[test]
    #[ignore = "requires original PAL4 trade assets; set PAL4_ASSET_ROOT"]
    fn original_property_spin_repeats_on_the_pressed_row_and_clicks_on_release() {
        let mut fixture = TradeFixture::new("shop004");
        let mut ids = fixture
            .catalog
            .properties
            .values()
            .filter(|item| item.category == 0 && item.price >= 4)
            .map(|item| item.id);
        let (first, second) = (ids.next().unwrap(), ids.next().unwrap());
        fixture.add(second, 4);
        fixture.add(first, 3);
        fixture.click("BtnSellProp");

        let list = fixture.window.child.node_by_name("List").unwrap();
        let (screen, scale) = Rect::viewport(&fixture.ui).fit(800., 600.);
        let rect = fixture
            .window
            .child
            .screen_rect(list.id, [screen.x, screen.y], scale)
            .unwrap();
        let x = rect.x + rect.width * 0.93;
        let minus_x = rect.x + rect.width * 0.77;
        let pitch = ROW_HEIGHT * scale;
        let y = rect.y + pitch / 2.;
        let held = UiPointer {
            x,
            y,
            down: true,
            ..Default::default()
        };
        let press = UiPointer {
            clicked: true,
            ..held
        };
        let release = UiPointer {
            x,
            y,
            released: true,
            ..Default::default()
        };

        fixture.timed_frame(press, None, 0.125);
        assert_eq!(fixture.window.quantity(first), 0);
        fixture.timed_frame(release, None, 0.25);
        assert_eq!(fixture.window.quantity(first), 1);

        fixture.timed_frame(press, None, 0.2);
        let over_second = UiPointer {
            y: y + pitch,
            ..held
        };
        fixture.timed_frame(over_second, Some(Key::Down), 0.05);
        assert_eq!(fixture.window.selected_row(), Some(1));
        fixture.timed_frame(over_second, None, 0.05);
        assert_eq!(fixture.window.quantity(first), 1);
        let command = fixture
            .paint(over_second, None, 0.125)
            .expect("held repeat command");
        assert_eq!(fixture.window.selected_row(), Some(1));
        assert_eq!(fixture.window.cart, [(first, 1)]);
        fixture
            .window
            .commit(command, &fixture.session, &fixture.globals);
        assert_eq!(fixture.window.selected_row(), Some(0));
        assert_eq!(fixture.window.cart, [(first, 2)]);
        fixture.timed_frame(release, None, 0.25);
        assert_eq!(fixture.window.cart, [(first, 3)]);
        fixture.timed_frame(UiPointer::default(), None, 1.);
        assert!(fixture.window.held_spin.is_none());
        fixture.timed_frame(press, None, 1.);
        fixture.timed_frame(release, None, 1.);
        assert_eq!(fixture.window.cart, [(first, 3)]);

        let minus = UiPointer { x: minus_x, ..held };
        fixture.timed_frame(
            UiPointer {
                clicked: true,
                ..minus
            },
            None,
            0.25,
        );
        assert_eq!(fixture.window.quantity(first), 2);
        fixture.timed_frame(
            UiPointer {
                y: y + pitch,
                ..release
            },
            None,
            1.,
        );
        assert_eq!(fixture.window.cart, [(first, 2)]);

        fixture.timed_frame(press, None, 0.01);
        fixture.timed_frame(held, Some(Key::Enter), 1.);
        assert!(matches!(
            fixture.window.dialog,
            Some(TradeDialog::Confirm(_))
        ));
        assert!(fixture.window.held_spin.is_none());
        fixture.click("BtNo");
        assert_eq!(fixture.window.cart, [(first, 2)]);
        fixture.timed_frame(press, None, 0.05);
        fixture.timed_frame(held, Some(Key::Escape), 1.);
        assert!(fixture.window.held_spin.is_none());
        assert!(fixture.window.flow.list.is_none());
        assert!(fixture.window.cart.is_empty());
    }

    #[test]
    #[ignore = "requires original PAL4 trade assets; set PAL4_ASSET_ROOT"]
    fn original_property_spin_uses_the_row_bound_after_wheel_scroll() {
        let mut fixture = TradeFixture::new("shop004");
        let (screen, scale) = Rect::viewport(&fixture.ui).fit(800., 600.);
        let rect = fixture
            .window
            .child
            .screen_rect(fixture.window.list_id, [screen.x, screen.y], scale)
            .unwrap();
        let capacity = (rect.height / (ROW_HEIGHT * scale)).floor() as usize;
        let stock: Vec<_> = fixture
            .catalog
            .properties
            .values()
            .filter(|item| item.category == 0 && item.price >= 4)
            .take(capacity + 1)
            .map(|item| item.id)
            .collect();
        assert!(capacity > 0 && stock.len() > capacity);
        for &id in stock.iter().rev() {
            fixture.add(id, 3);
        }
        fixture.click("BtnSellProp");
        let pos = [rect.x + rect.width * 0.93, rect.y + ROW_HEIGHT * scale / 2.];
        let press = UiPointer::new(pos, true, true);
        let release = UiPointer {
            released: true,
            ..UiPointer::new(pos, false, false)
        };
        fixture.timed_frame(press, None, 0.01);
        fixture.timed_frame(
            UiPointer {
                wheel: -1.,
                ..release
            },
            None,
            0.01,
        );
        assert!(
            fixture.window.cart.is_empty(),
            "release cannot increment the replacement row"
        );

        fixture.timed_frame(press, None, 0.01);
        fixture.timed_frame(release, None, 0.01);
        assert_eq!(fixture.window.selected_row(), Some(1));
        assert_eq!(fixture.window.cart, [(stock[1], 1)]);
    }

    #[test]
    #[ignore = "requires original PAL4 trade assets; set PAL4_ASSET_ROOT"]
    fn original_shop_smith_uses_the_first_grant_and_returns_without_resuming_trade() {
        let root = std::env::var("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let vfs = packfs::init_virtual_fs(&root, None);
        let factory = Rc::new(crate::openpal4::object_blend::tests::Factory::default());
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(factory)));
        let shops = ShopCatalog::load(&vfs).unwrap();
        let smith_shop = ["shop035", "shop026", "shop015"]
            .into_iter()
            .find(|shop| shops.supports_smith(shop))
            .expect("Q09 weapon shop");
        let mut session = Pal4Session::new();
        let mut trade =
            TradeWindow::from_assets(&vfs, cache.clone(), smith_shop.into(), None).unwrap();
        session
            .state_mut()
            .grant_smith_system(false, true, true, true);
        assert!(!trade.smith_admitted(session.state()));
        assert!(trade.selector_click("BtnSmith").is_none());
        assert!(trade.flow.list.is_none());
        session
            .state_mut()
            .grant_smith_system(true, false, false, false);
        assert!(trade.smith_admitted(session.state()));
        for shop in ["shop005", "not-a-shop"] {
            let other = TradeWindow::from_assets(&vfs, cache.clone(), shop.into(), None).unwrap();
            assert!(!other.smith_admitted(session.state()));
        }

        let catalog = Rc::new(GameplayCatalog::load(&vfs).unwrap());
        session.install_catalog(catalog.clone()).unwrap();
        let recipe = &catalog.prescriptions[&8101];
        let state = session.state_mut();
        state.add_prescription(recipe.id);
        state.add_money(recipe.price);
        for &(material, quantity) in &recipe.materials {
            if material > 0 && quantity > 0 {
                state.add_property(material, quantity, &catalog).unwrap();
            }
        }
        let session = Rc::new(RefCell::new(session));
        let game = Pal4MenuState::create_for_shop_smith(
            session.clone(),
            Rc::new(super::super::random::Pal4CrtRandom::new()),
            Default::default(),
        );
        let input = InputService::create(Rc::new(RefCell::new(NoInput)));
        trade
            .install_smith(&vfs, cache, game.clone(), input)
            .unwrap();
        assert!(trade.selector_click("BtnSmith").is_none());
        assert_eq!(trade.flow.list, Some(TradeList::Smith));
        assert!(session.borrow().menu_tab().is_none());
        assert!(!Pal4MenuState::create(session.clone()).can_forge(recipe.id));
        assert!(game.can_forge(recipe.id));
        assert!(game.forge(recipe.id));
        assert_eq!(
            session.borrow().state().equipment_count(recipe.product_id),
            1
        );

        let mut trade = Some(trade);
        assert!(matches!(
            TradeWindow::poll(&mut trade),
            ContinuationState::Loop
        ));
        trade.as_mut().unwrap().close_child();
        assert!(trade.as_ref().unwrap().flow.list.is_none());
        assert!(matches!(
            TradeWindow::poll(&mut trade),
            ContinuationState::Loop
        ));
        trade.as_mut().unwrap().selector_click("BtnExit");
        assert!(matches!(
            TradeWindow::poll(&mut trade),
            ContinuationState::Completed
        ));
        assert!(trade.is_none());
    }

    #[test]
    #[ignore = "requires original PAL4 trade assets; set PAL4_ASSET_ROOT"]
    fn original_trade_child_returns_to_selector_and_only_task_button_dispatches() {
        let root = std::env::var("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let vfs = packfs::init_virtual_fs(&root, None);
        let factory = Rc::new(crate::openpal4::object_blend::tests::Factory::default());
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(factory)));
        let module = Rc::new(RefCell::new(
            ScriptModule::read_from_buffer(&vfs.read_to_end("/gamedata/script/Q09.csb").unwrap())
                .unwrap(),
        ));
        let task = "Buiness_Q09_5003";
        assert!(
            module
                .borrow()
                .functions
                .iter()
                .any(|function| function.name == task)
        );

        let mut trade = TradeWindow::from_assets(
            &vfs,
            cache.clone(),
            "shop005".into(),
            Some((module.clone(), task.into())),
        )
        .unwrap();
        assert!(trade.selector_click("BtnSellEquip").is_none());
        assert_eq!(trade.flow.list, None);
        assert!(trade.selector_click("BtnBuyProp").is_none());
        assert_eq!(
            trade.flow.list,
            Some(TradeList::Buy(ShopGoodsKind::Property))
        );
        trade.cart.push((3000, 1));
        assert!(trade.selector_click("BtnTask").is_none());
        trade.close_child();
        assert!(trade.cart.is_empty());
        assert!(!trade.closed());
        let (recording, ui) = RecordingUiHost::create();
        recording.set_display_size(800, 600);
        let task_button = trade.selector.node_by_name("BtnTask").unwrap().rect;
        let [x, y] = [
            task_button.x + task_button.width / 2.,
            task_button.y + task_button.height / 2.,
        ];
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        assert!(
            trade
                .paint_input(
                    &ui,
                    &session,
                    &[],
                    UiPointer::new([x, y], true, true),
                    None,
                    0.
                )
                .is_none()
        );
        let command = trade
            .paint_input(
                &ui,
                &session,
                &[],
                UiPointer {
                    x,
                    y,
                    released: true,
                    ..Default::default()
                },
                None,
                0.,
            )
            .expect("task release command");
        assert!(!trade.closed());
        let (queued_module, queued_task) = trade.commit(command, &session, &[]).unwrap();
        assert!(Rc::ptr_eq(&queued_module, &module));
        assert_eq!(queued_task, task);
        assert!(trade.closed());
        assert!(trade.selector_click("BtnTask").is_none());

        let shops = ShopCatalog::load(&vfs).unwrap();
        let equipment_shop = ["shop026", "shop015", "shop035"]
            .into_iter()
            .find(|shop| shops.has_category(shop, ShopGoodsKind::Equipment))
            .unwrap();
        let mut trade =
            TradeWindow::from_assets(&vfs, cache.clone(), equipment_shop.into(), None).unwrap();
        assert!(trade.selector_click("BtnSellEquip").is_none());
        assert_eq!(trade.flow.list, Some(TradeList::SellEquipment));
        trade.close_child();
        assert_eq!(trade.flow.list, None);
        assert!(!trade.closed());

        let mut trade =
            TradeWindow::from_assets(&vfs, cache, "shop005".into(), Some((module, task.into())))
                .unwrap();
        assert!(trade.selector_click("BtnExit").is_none());
        assert!(trade.closed());
        assert!(trade.selector_click("BtnTask").is_none());
    }
}

pub fn buy_single(
    shops: &ShopCatalog,
    catalog: &GameplayCatalog,
    state: &mut Pal4PersistentState,
    shop: &str,
    kind: ShopGoodsKind,
    id: i32,
    globals: &[u32],
) -> Result<()> {
    ensure!(
        shops
            .unlocked_stock(shop, kind, globals)
            .any(|good| good == id),
        "PAL4 shop {shop} does not offer {kind:?} {id}"
    );
    let price = match kind {
        ShopGoodsKind::Equipment => {
            catalog
                .equipment
                .get(&id)
                .context("unknown equipment")?
                .price
        }
        ShopGoodsKind::Recipe => {
            ensure!(
                !state.has_prescription(id),
                "PAL4 recipe {id} is already known"
            );
            catalog
                .prescriptions
                .get(&id)
                .context("unknown recipe")?
                .price
        }
        ShopGoodsKind::Property => bail!("PAL4 property purchases require a batch"),
    };
    ensure!(state.money() >= price, "not enough money for PAL4 purchase");
    state.add_money(-price);
    match kind {
        ShopGoodsKind::Equipment => state.add_equipment(id, 1),
        ShopGoodsKind::Recipe => state.add_prescription(id),
        ShopGoodsKind::Property => unreachable!(),
    }
    Ok(())
}

pub enum PropertyTrade<'a> {
    Buy {
        shops: &'a ShopCatalog,
        shop: &'a str,
        globals: &'a [u32],
    },
    Sell,
}

pub fn trade_properties(
    catalog: &GameplayCatalog,
    state: &mut Pal4PersistentState,
    trade: PropertyTrade<'_>,
    items: &[(i32, i32)],
) -> Result<()> {
    let mut total = 0_i32;
    let mut seen = std::collections::HashSet::new();
    for &(id, count) in items {
        ensure!(
            count > 0 && seen.insert(id),
            "invalid PAL4 trade line for {id}"
        );
        let price = catalog
            .properties
            .get(&id)
            .context("unknown property")?
            .price;
        let unit = match trade {
            PropertyTrade::Buy {
                shops,
                shop,
                globals,
            } => {
                ensure!(
                    shops
                        .unlocked_stock(shop, ShopGoodsKind::Property, globals)
                        .any(|good| good == id),
                    "PAL4 shop {shop} does not offer property {id}"
                );
                ensure!(
                    count <= quantity_limit(TradeList::Buy(ShopGoodsKind::Property), state, id),
                    "PAL4 property {id} would exceed its inventory limit"
                );
                price
            }
            PropertyTrade::Sell => {
                ensure!(
                    state.equipment_count(id) >= count,
                    "not enough PAL4 property {id}"
                );
                price / 4
            }
        };
        total = unit
            .checked_mul(count)
            .and_then(|line| total.checked_add(line))
            .context("PAL4 trade total overflow")?;
    }

    match trade {
        PropertyTrade::Buy { .. } => {
            ensure!(state.money() >= total, "not enough money for PAL4 purchase");
            state.add_money(-total);
            for &(id, count) in items {
                state.add_property(id, count, catalog)?;
            }
        }
        PropertyTrade::Sell => {
            for &(id, count) in items {
                state.add_property(id, -count, catalog)?;
            }
            state.add_money(total);
        }
    }
    Ok(())
}
