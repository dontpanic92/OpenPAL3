use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;
use radiance::{comdef::IUiHost, ui::UiPointer};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

#[cfg(feature = "agent")]
use super::agent_ui_inspection::{InspectionCollector, supports_inspection};
use super::{
    comdef::{IPal4GameMenu, IPal4GameMenuImpl, IPal4MenuState},
    inventory_list::{InventoryLayers, InventoryList, PreparedInventoryList},
    menu_preview::PreparedPreview,
    menu_shell::Pal4MenuShell,
    native_ui::{
        MenuFrameContext, MenuPreview, MenuScreenAction, MenuScreenResult, NativeLayout,
        PreparedMenuArtwork, Rect,
    },
    ui_action::ui_action,
};

mod inventory_controls;
mod inventory_details;
pub(super) mod menu_toolbar;
use inventory_controls::{
    EquipmentControlsState, InventoryClick, InventoryControls, InventoryControlsFrame,
};
use inventory_details::{InventoryPreview, ItemDetails, PreparedItemDetails, PreparedItemHeading};
use menu_toolbar::{MenuToolbar, ToolbarAction, ToolbarLayer, ToolbarPart};

#[derive(Clone, Copy)]
enum MenuLayer {
    Shade,
    Toolbar(ToolbarPart),
    InventoryArtwork,
    Screen,
    FieldSave,
    ItemModal,
    Help,
}

fn menu_composition(tab: i32, field_save: bool) -> &'static [MenuLayer] {
    use MenuLayer::{FieldSave, Help, InventoryArtwork, ItemModal, Screen, Shade, Toolbar};
    use ToolbarLayer::{Frame, Info, Tabs};
    use ToolbarPart::{Artwork, Labels};

    if field_save {
        &[FieldSave]
    } else if tab < 0 {
        &[Help]
    } else if tab == 2 {
        &[
            Shade,
            Toolbar(Artwork(Info)),
            Toolbar(Artwork(Frame)),
            InventoryArtwork,
            Toolbar(Labels),
            Screen,
            Toolbar(Artwork(Tabs)),
            ItemModal,
            Help,
        ]
    } else {
        &[
            Shade,
            Toolbar(Artwork(Info)),
            Toolbar(Artwork(Frame)),
            InventoryArtwork,
            Toolbar(Artwork(Tabs)),
            Toolbar(Labels),
            Screen,
            ItemModal,
            Help,
        ]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuInputOwner {
    Body,
    System,
    PortableSave,
    Forging,
    ItemModal,
    Help,
}

#[derive(Clone, Copy)]
struct EquipmentPanel {
    offset: [f32; 2],
    list_enabled: bool,
    details_visible: bool,
    visible: bool,
}

impl Default for EquipmentPanel {
    fn default() -> Self {
        Self {
            offset: [0.; 2],
            list_enabled: true,
            details_visible: true,
            visible: true,
        }
    }
}

#[derive(Default)]
struct PreparedInventoryScreen {
    artwork: Option<PreparedMenuArtwork>,
    body: Option<PreparedInventoryBody>,
}

impl PreparedInventoryScreen {
    fn paint_artwork(&self, ui: &ComRc<IUiHost>) {
        if let Some(artwork) = &self.artwork {
            artwork.paint(ui);
        }
    }

    fn paint_body(&self, ui: &ComRc<IUiHost>, mut inspection: Option<&mut InventoryLayers>) {
        let Some(body) = &self.body else { return };
        let frame = MenuFrameContext {
            ui,
            origin: body.origin,
            scale: body.scale,
            pointer: UiPointer::disabled(),
            clock: 0.,
        };
        if let Some(heading) = &body.heading {
            heading.paint(
                frame,
                inspection.as_deref_mut().map(|layers| {
                    if body.equipment {
                        &mut layers.role_name
                    } else {
                        &mut layers.category_title
                    }
                }),
            );
        }
        body.list.paint(frame.ui);
        #[cfg(feature = "agent")]
        if let Some(layers) = inspection.as_deref_mut() {
            layers.list_art = body.list.inspect();
        }
        let (detail_nodes, stats_nodes) =
            inspection.as_deref_mut().map_or((None, None), |layers| {
                (Some(&mut layers.details), Some(&mut layers.equipment_stats))
            });
        if let Some(details) = &body.details {
            details.item.paint(frame, detail_nodes, stats_nodes);
            if let Some(preview) = &details.preview {
                preview.paint(frame.ui, inspection.map(|layers| &mut layers.preview));
            }
        }
    }
}

struct PreparedInventoryBody {
    origin: [f32; 2],
    scale: f32,
    equipment: bool,
    heading: Option<PreparedItemHeading>,
    list: PreparedInventoryList,
    details: Option<PreparedInventoryDetails>,
}

struct PreparedInventoryDetails {
    item: PreparedItemDetails,
    preview: Option<PreparedPreview>,
}

impl MenuInputOwner {
    fn admits(self, layer: Self, pointer: UiPointer) -> UiPointer {
        if self == layer {
            pointer
        } else {
            UiPointer::disabled()
        }
    }
}

struct State {
    role: i32,
    category: i32,
    selected: i32,
    hovered: i32,
    marked: i32,
    detail: i32,
    previous: i32,
    mouse: bool,
    guard: bool,
    header: i32,
    focus: i32,
    highlight: i32,
    portable: bool,
    first: i32,
    scroll: f32,
    clock: f32,
    pointer: [f32; 2],
    panel_offset: [f32; 2],
    minimap: bool,
}
impl Default for State {
    fn default() -> Self {
        Self {
            role: 0,
            category: -1,
            selected: 0,
            hovered: -1,
            marked: 0,
            detail: 0,
            previous: -1,
            mouse: false,
            guard: true,
            header: 0,
            focus: -1,
            highlight: -1,
            portable: false,
            first: 0,
            scroll: 0.,
            clock: 0.,
            pointer: [-1., -1.],
            panel_offset: [0.; 2],
            minimap: true,
        }
    }
}

pub(crate) struct Pal4GameMenu {
    shade: super::common_dialog::ViewportShade,
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    layouts: [Option<ComRc<IUiLayoutHandle>>; 4],
    hud: ComRc<super::comdef::IPal4GameHud>,
    shell: ComRc<super::comdef::IPal4MenuShell>,
    system: ComRc<super::comdef::IPal4SystemMenu>,
    actions: ComRc<super::comdef::IPal4ItemActions>,
    magic: ComRc<super::comdef::IPal4MagicMenu>,
    forging: ComRc<super::comdef::IPal4ForgingMenu>,
    mission: ComRc<super::comdef::IPal4MissionMenu>,
    help: ComRc<super::comdef::IPal4HelpWindow>,
    toolbar: RefCell<MenuToolbar>,
    inventory_controls: RefCell<InventoryControls>,
    inventory_list: RefCell<InventoryList>,
    item_details: ItemDetails,
    inventory_preview: InventoryPreview,
    equipment_panel: Cell<EquipmentPanel>,
    state: RefCell<State>,
}

ComObject_Pal4GameMenu!(super::Pal4GameMenu);

impl Pal4GameMenu {
    pub fn create(
        game: ComRc<IPal4MenuState>,
        input: ComRc<IInputService>,
        load: impl Fn(&str) -> Option<ComRc<IUiLayoutHandle>>,
    ) -> ComRc<IPal4GameMenu> {
        let layout = |name: &str| load(&format!("/gamedata/ui/layouts/{name}.xml"));
        let layouts = [
            layout("RoleStateWindow"),
            layout("PropertyWindow"),
            layout("EquipmentWindow"),
            layout("portrait"),
        ];
        let toolbar = MenuToolbar::new(
            layout("sysToolBar"),
            layout("frameToolbar"),
            layout("gameInfo"),
        );
        let hud = game.create_game_hud();
        hud.install(layouts[3].clone());
        hud.install_minimap(layout("minimap"));
        hud.inner::<super::game_hud::Pal4GameHud>()
            .install_minimap_hint(layout("minimaphintWindow"));
        hud.inner::<super::game_hud::Pal4GameHud>()
            .install_leap(layouts[3].clone(), layout("JumpHintWindow"));
        let shell = game.create_menu_shell();
        shell.install(layouts[0].clone(), layouts[1].clone(), layouts[2].clone());
        let system = game.create_system_menu(input.clone());
        system.install(layout("SystemSetting"), layout("CommonDialog"));
        system.install_portable(layout("savewindow"));
        let actions = game.create_item_actions(input.clone());
        actions.install(
            layout("menuWindow"),
            layout("RoleSelectorWindow"),
            layout("CommonDialog"),
        );
        let magic = game.create_magic_menu(input.clone());
        magic.install(layout("magicWindow"));
        let forging = game.create_forging_menu(input.clone());
        forging.install(layout("SmithWindow"), layout("CommonDialog"));
        let mission = game.create_mission_menu(input.clone());
        mission.install(layout("MissionWindow"));
        let help = game.create_help_window(input.clone());
        help.install(layout("HelpWindow"));
        let properties = NativeLayout(layouts[1].clone());
        let equipment = NativeLayout(layouts[2].clone());
        let inventory_controls = InventoryControls::new(&properties, &equipment);
        let native_shell = shell.inner::<Pal4MenuShell>();
        for (kind, name, art) in [
            (1, "PropertyWindow", &properties),
            (2, "EquipmentWindow", &equipment),
        ] {
            if let Some(layout) = &art.0 {
                let controls = inventory_controls.tree(kind == 2);
                native_shell.install_retained_art(
                    kind,
                    name,
                    layout,
                    controls,
                    controls.roots().iter().map(|node| node.name.as_str()),
                );
            }
        }
        let item_details = ItemDetails::new(&properties, &equipment);
        let inventory_preview = InventoryPreview::new(
            &properties,
            &equipment,
            toolbar.art(ToolbarLayer::Tabs).rect("Role").y,
        );
        ComRc::from_object(Self {
            shade: super::common_dialog::ViewportShade::new("MenuViewportShade", 0.55),
            game,
            input,
            layouts,
            hud,
            shell,
            system,
            actions,
            magic,
            forging,
            mission,
            help,
            toolbar: RefCell::new(toolbar),
            inventory_controls: RefCell::new(inventory_controls),
            inventory_list: RefCell::new(InventoryList::new()),
            item_details,
            inventory_preview,
            equipment_panel: Cell::new(EquipmentPanel::default()),
            state: RefCell::new(State::default()),
        })
    }

    fn art(&self, index: usize) -> NativeLayout {
        NativeLayout(self.layouts[index].clone())
    }

    fn reset(&self, state: &mut State) {
        #[cfg(feature = "agent")]
        if let Some(agent) = self
            .game
            .inner::<super::menu_state::Pal4MenuState>()
            .ui_inspection
            .borrow_mut()
            .as_mut()
        {
            agent.clear_frame();
        }
        self.actions.reset();
        self.toolbar.borrow_mut().reset();
        self.inventory_controls.borrow_mut().reset();
        self.inventory_list.borrow_mut().reset();
        self.shell.reset_state(self.game.active_tab());
        self.shell.clear_saved();
        if !self.game.member_present(state.role) {
            self.next_role(state, 1);
        }
        state.category = -1;
        state.selected = 0;
        state.header = 0;
        state.focus = -1;
        state.highlight = -1;
        state.hovered = if self.game.inventory_count(self.game.active_tab(), -1) > 0 {
            0
        } else {
            -1
        };
        state.marked = 0;
        state.detail = 0;
        state.guard = true;
        state.first = 0;
        state.scroll = 0.;
    }

    fn sync(&self, state: &mut State) {
        let tab = self.game.active_tab();
        if tab == state.previous {
            return;
        }
        let category = state.category;
        let returning = state.portable && tab == 1;
        let portable = tab == 6 && self.game.portable_save_active();
        if portable {
            self.actions.reset();
            self.toolbar.borrow_mut().reset();
            self.inventory_controls.borrow_mut().reset();
            self.inventory_list.borrow_mut().reset();
            state.guard = true;
        } else {
            self.reset(state);
            if returning {
                state.category = category;
                state.hovered = if self.game.inventory_count(1, category) > 0 {
                    0
                } else {
                    -1
                };
            }
        }
        state.portable = portable;
        state.previous = tab;
        match tab {
            6 => self.system.reset(),
            3 => self.magic.reset(),
            4 => self.forging.reset(),
            5 => self.mission.reset(),
            _ => {}
        }
    }

    fn next_role(&self, state: &mut State, direction: i32) {
        let candidate = self.shell.next_role(state.role, direction);
        if candidate == state.role {
            return;
        }
        state.role = candidate;
        state.hovered = -1;
        state.header = 0;
        state.focus = -1;
        state.highlight = -1;
        if self.game.active_tab() == 2 {
            self.inventory_controls.borrow_mut().reset();
            self.inventory_list.borrow_mut().reset();
            state.selected = 0;
            state.hovered = if self.game.inventory_count(2, state.category) > 0 {
                0
            } else {
                -1
            };
            state.marked = 0;
            state.detail = 0;
            state.first = 0;
            state.scroll = 0.;
        }
    }

    fn ensure(&self, state: &mut State) {
        if !self.game.member_present(state.role) {
            self.next_role(state, 1);
        }
        let tab = self.game.active_tab();
        let count = self.game.inventory_count(tab, state.category);
        if self.actions.rebuild_list() {
            self.actions.set_rebuild_list(false);
            if self.actions.tab() == tab {
                self.inventory_list.borrow_mut().reset();
                state.selected = 0;
                state.hovered = if count > 0 { 0 } else { -1 };
                state.marked = 0;
                state.first = 0;
                state.scroll = 0.;
                state.detail = self.actions.equipped_detail();
            }
            self.actions.set_equipped_detail(0);
        }
        state.selected = self.shell.selection(state.selected, count);
        state.hovered = self.shell.hover(state.hovered, count);
        if state.marked > 0 && self.game.item_quantity(state.marked) <= 0 {
            state.marked = 0;
        }
        state.scroll = state.scroll.clamp(0., self.shell.scroll_limit(tab, count));
        state.first = self.shell.scroll_first(tab, count, state.scroll);
    }

    fn focus(&self, state: &mut State) {
        state.focus = self.shell.equipment_focus(state.role);
        state.highlight = state.focus;
        if state.focus < 0 {
            state.header = 0;
        }
    }

    fn unequip(&self, state: &mut State, position: i32) {
        if self.game.unequip(state.role, position) {
            if state.hovered < 0 && self.game.inventory_count(2, state.category) > 0 {
                state.hovered = 0;
            }
            state.selected = state.hovered.max(0);
            state.marked = 0;
            state.detail = 0;
            self.ensure(state);
        }
    }

    fn row(&self, state: &State, tab: i32, index: i32) -> i32 {
        if tab == 2 {
            return self.game.equipment_item(state.role, state.category, index);
        }
        if tab == 1 && self.game.portable_save_active() {
            return self.shell.saved_item(index, state.first);
        }
        self.game.inventory_item(tab, state.category, index)
    }

    fn quantity(&self, id: i32) -> i32 {
        if self.game.portable_save_active() {
            self.shell.saved_quantity(id)
        } else {
            self.game.item_quantity(id)
        }
    }

    fn capture(&self, state: &State) {
        self.shell.capture_property_rows(
            state.category,
            state.first,
            if state.hovered >= 0 {
                state.hovered
            } else {
                state.selected
            },
        );
    }

    fn open_actions(&self, state: &State, tab: i32, id: i32, x: f32, y: f32) {
        self.toolbar.borrow_mut().reset();
        self.inventory_controls.borrow_mut().reset();
        self.inventory_list.borrow_mut().reset();
        if tab == 1 {
            self.capture(state);
        }
        self.actions.open(tab, state.role, id, x, y, state.category);
    }

    fn act(&self, state: &mut State) {
        let tab = self.game.active_tab();
        let id = self.row(state, tab, state.selected);
        if tab == 1 {
            self.capture(state);
        }
        let ok = if tab == 1 {
            self.game
                .use_item_in_category(state.role, id, state.category)
        } else if tab == 2 {
            self.game.equip(state.role, id)
        } else {
            false
        };
        if ok {
            state.detail = 0;
        }
        if self.game.active_tab() == tab {
            self.ensure(state);
        }
    }

    fn apply_inventory_controls(
        &self,
        state: &mut State,
        tab: i32,
        controls: InventoryControlsFrame,
        inspecting: bool,
    ) {
        let InventoryControlsFrame {
            controls_pointer,
            click,
            hovered_slot,
            ..
        } = controls;
        if let Some(slot) = hovered_slot {
            if [controls_pointer.x, controls_pointer.y]
                != [
                    state.pointer[0] - state.panel_offset[0],
                    state.pointer[1] - state.panel_offset[1],
                ]
            {
                state.highlight = -1;
            }
            if controls_pointer.released && state.focus >= 0 {
                if let Some(index) = (0..6).find(|&index| {
                    self.shell
                        .equipment_position(self.shell.equipment_control(index))
                        == slot
                }) {
                    state.focus = index;
                }
            }
        }
        match click {
            Some(InventoryClick::Filter(category)) => {
                state.header = 0;
                state.focus = -1;
                state.highlight = -1;
                self.inventory_list.borrow_mut().reset();
                state.category = category;
                state.selected = 0;
                state.first = 0;
                state.scroll = 0.;
                state.hovered = if self.game.inventory_count(tab, state.category) > 0 {
                    0
                } else {
                    -1
                };
                state.marked = 0;
                state.detail = 0;
                self.inventory_list
                    .borrow_mut()
                    .inspect_event(|| format!("category: {category}"));
            }
            Some(InventoryClick::ChangeRole(direction)) => {
                let previous = state.role;
                self.next_role(state, direction);
                if previous != state.role {
                    self.inventory_list
                        .borrow_mut()
                        .inspect_event(|| format!("role: {}", state.role));
                }
            }
            Some(InventoryClick::Unequip(slot)) => {
                let previous = inspecting.then(|| self.game.equipped_item(state.role, slot));
                self.unequip(state, slot);
                if let Some(item) = previous
                    && item != self.game.equipped_item(state.role, slot)
                {
                    self.inventory_list
                        .borrow_mut()
                        .inspect_event(|| format!("unequip: slot={slot} item={item}"));
                }
            }
            None => {}
        }
    }

    fn prepare_items(
        &self,
        frame: MenuFrameContext<'_>,
        state: &mut State,
        tab: i32,
        panel: EquipmentPanel,
        mut inspection: Option<&mut InventoryLayers>,
    ) -> PreparedInventoryBody {
        let list_pointer = frame.pointer;
        let art = if tab == 1 { self.art(1) } else { self.art(2) };
        let heading = if tab == 1 {
            Some(PreparedItemHeading::artwork(
                self.inventory_controls
                    .borrow()
                    .prepare_category_title(state.category),
            ))
        } else {
            self.item_details.prepare_role_name(&self.game, state.role)
        };
        let list = art.rect(if tab == 1 { "PropertyList" } else { "List" });
        let portable = self.game.portable_save_active();
        let count = if portable {
            self.shell.saved_count()
        } else {
            self.game.inventory_count(tab, state.category)
        };
        let update = self.inventory_list.borrow_mut().update(
            frame,
            list,
            tab,
            count,
            state.first,
            state.scroll,
            portable,
            panel.list_enabled,
            [list_pointer.x, list_pointer.y]
                != [
                    state.pointer[0] - state.panel_offset[0],
                    state.pointer[1] - state.panel_offset[1],
                ],
            |index| {
                let id = self.row(state, tab, index);
                let quantity = if tab == 1 && id > 0 {
                    self.quantity(id)
                } else {
                    0
                };
                (id, quantity)
            },
        );
        state.first = update.first;
        state.scroll = update.offset;
        if let Some(marked) = update.marked {
            state.marked = marked;
        }
        if let Some(hovered) = update.hovered
            && hovered != state.hovered
        {
            state.detail = 0;
            state.hovered = hovered;
        }
        let activated = update.activated;
        let shell = self.shell.inner::<Pal4MenuShell>();
        let list = update.prepare_paint(shell, frame, tab, state.role, state.marked, state.hovered);
        if activated {
            // Retail activates the hovered item, even if keyboard navigation moved it.
            let hovered = self.row(state, tab, state.hovered);
            if hovered > 0 {
                self.open_actions(
                    state,
                    tab,
                    hovered,
                    list_pointer.x + panel.offset[0],
                    list_pointer.y + panel.offset[1],
                );
            }
        }
        let id = if portable {
            self.shell.saved_detail()
        } else {
            self.row(
                state,
                tab,
                if state.hovered >= 0 {
                    state.hovered
                } else {
                    state.selected
                },
            )
        };
        let detail = if tab == 2 && state.detail > 0 {
            state.detail
        } else {
            id
        };
        if let Some(layers) = inspection.as_mut() {
            layers.details_item = (panel.details_visible && detail > 0).then_some(detail);
        }
        let details = panel.details_visible.then(|| {
            self.item_details.prepare(
                &self.game,
                &self.shell,
                tab == 2,
                state.role,
                detail,
                state.detail > 0,
            )
        });
        let preview = if details.is_some() && !portable {
            let preview = if id > 0 {
                id
            } else if tab == 2 {
                self.game.equipped_item(state.role, 0)
            } else {
                0
            };
            if let Some(layers) = inspection.as_mut() {
                layers.preview_item = (preview > 0).then_some(preview);
            }
            self.inventory_preview.resolve(tab == 2, preview)
        } else {
            None
        };
        let preview = match preview {
            Some(MenuPreview::Show { item, area }) => {
                let pointer = if self.actions.active() {
                    UiPointer::disabled()
                } else {
                    frame.pointer
                };
                shell.prepare_preview(frame.with_pointer(pointer), item, area)
            }
            Some(MenuPreview::Reset) => {
                self.shell.reset_preview();
                None
            }
            None => {
                shell.cancel_preview_gesture();
                None
            }
        };
        PreparedInventoryBody {
            origin: frame.origin,
            scale: frame.scale,
            equipment: tab == 2,
            heading,
            list,
            details: details.map(|item| PreparedInventoryDetails { item, preview }),
        }
    }
}

impl IPal4GameMenuImpl for Pal4GameMenu {
    fn tick(&self) {
        let mut state = self.state.borrow_mut();
        self.sync(&mut state);
        let tab = self.game.active_tab();
        let route = self.shell.route(
            self.input.clone(),
            tab,
            self.help.active(),
            self.actions.active(),
            self.forging.captures_input(),
        );
        match route {
            1 => {
                self.help.tick();
                return;
            }
            2 => {
                if self.actions.cancel() {
                    state.guard = true;
                }
                return;
            }
            3 => {
                self.forging.cancel();
                return;
            }
            4 => {
                if self.system.cancel() {
                    return;
                }
                self.game.close();
                self.sync(&mut state);
                return;
            }
            5 => {
                if tab >= 0 {
                    self.game.close();
                } else {
                    self.game.open(0);
                }
                self.sync(&mut state);
                return;
            }
            6 => {
                state.minimap = !state.minimap;
                return;
            }
            7 => {
                self.system.tick();
                return;
            }
            8 => {
                let d = self.shell.role_direction(self.input.clone(), tab);
                if d != 0 {
                    self.next_role(&mut state, d);
                }
                self.magic.tick(state.role);
                return;
            }
            9 => {
                if !self.forging.captures_input() {
                    let d = self.shell.role_direction(self.input.clone(), tab);
                    if d != 0 {
                        self.next_role(&mut state, d);
                    }
                }
                self.forging.tick(state.role);
                return;
            }
            10 => {
                self.mission.tick();
                return;
            }
            11 => {
                state.previous = -1;
                return;
            }
            12 => {
                let t = self.shell.route_tab(self.input.clone());
                if t >= 0 && self.game.open(t) {
                    self.reset(&mut state);
                    state.previous = t;
                }
                return;
            }
            13 => {
                self.actions.tick();
                return;
            }
            _ => {}
        }
        let panel = self.equipment_panel.get();
        if tab == 2 && !panel.visible {
            return;
        }
        self.ensure(&mut state);
        if tab == 2 {
            if self.input.key_pressed(52) {
                if state.focus >= 0 {
                    state.focus = -1;
                    state.highlight = -1;
                } else {
                    let header = state.header;
                    self.focus(&mut state);
                    if state.focus < 0 {
                        state.header = header;
                    }
                    if state.focus >= 0 && state.header != 0 {
                        state.header = -1;
                    }
                }
                return;
            }
            if state.focus >= 0 {
                if self.input.key_pressed(40) {
                    let target = self.shell.equipment_move(state.role, state.focus, -1);
                    if target >= 0 {
                        state.focus = target;
                        state.highlight = self.shell.equipment_control(target);
                    }
                    return;
                }
                if self.input.key_pressed(42) {
                    let target = self.shell.equipment_move(state.role, state.focus, 1);
                    if target >= 0 {
                        state.focus = target;
                        state.highlight = self.shell.equipment_control(target);
                    }
                    return;
                }
                if self.input.key_pressed(39) || self.input.key_pressed(41) {
                    let target = state.focus + if self.input.key_pressed(39) { -3 } else { 3 };
                    if (0..6).contains(&target) {
                        let control = self.shell.equipment_control(target);
                        if control > 0
                            && self
                                .game
                                .equipped_item(state.role, self.shell.equipment_position(control))
                                > 0
                        {
                            state.focus = target;
                            state.highlight = control;
                        }
                    }
                    return;
                }
                if self.input.key_pressed(51) {
                    let position = self.shell.equipment_position(state.focus);
                    self.unequip(&mut state, position);
                    self.focus(&mut state);
                    return;
                }
            }
        }
        if tab == 2 && !panel.list_enabled {
            let direction = self.shell.role_direction(self.input.clone(), tab);
            if direction != 0 {
                self.next_role(&mut state, direction);
            } else if self.input.key_pressed(39) {
                self.next_role(&mut state, -1);
                state.header = 1;
            } else if self.input.key_pressed(41) {
                self.next_role(&mut state, 1);
                state.header = 2;
            }
            return;
        }
        if tab == 2 && self.game.inventory_count(tab, state.category) > 0 {
            if state.header != 0 && state.focus < 0 {
                if self.input.key_pressed(39) {
                    self.next_role(&mut state, -1);
                    state.header = 1;
                    return;
                }
                if self.input.key_pressed(41) {
                    self.next_role(&mut state, 1);
                    state.header = 2;
                    return;
                }
                if self.input.key_pressed(42) {
                    state.header = 0;
                    state.selected = 0;
                    state.hovered = 0;
                    state.detail = 0;
                    return;
                }
                if self.input.key_pressed(40) || self.input.key_pressed(51) {
                    return;
                }
            } else if self.input.key_pressed(40) && state.hovered == 0 {
                state.header = 2;
                return;
            }
        }
        if tab == 2 && (self.input.key_pressed(39) || self.input.key_pressed(41)) {
            return;
        }
        if (tab == 1 || tab == 2) && self.input.key_pressed(51) {
            if state.hovered >= 0 {
                let id = self.row(&state, tab, state.hovered);
                if id > 0 {
                    self.open_actions(&state, tab, id, 400., 100.);
                }
            }
            return;
        }
        let target = self.shell.route_tab(self.input.clone());
        if target >= 0 && self.game.open(target) {
            self.reset(&mut state);
            state.previous = target;
        }
        let direction = self
            .shell
            .role_direction(self.input.clone(), self.game.active_tab());
        if direction != 0 {
            self.next_role(&mut state, direction);
        }
        let browsing = [39, 40, 41, 42, 0, 44]
            .iter()
            .any(|&key| self.input.key_pressed(key));
        if browsing && state.hovered >= 0 {
            state.selected = state.hovered;
        }
        for key in [40, 42, 39, 41] {
            if self.input.key_pressed(key) {
                state.selected = self
                    .shell
                    .browse(self.game.active_tab(), state.selected, key);
            }
        }
        self.ensure(&mut state);
        if browsing {
            if state.hovered != state.selected {
                state.detail = 0;
            }
            state.hovered = state.selected;
        }
        if [39, 40, 41, 42]
            .iter()
            .any(|&key| self.input.key_pressed(key))
        {
            state.scroll =
                self.shell
                    .show_selection(self.game.active_tab(), state.selected, state.scroll);
            self.ensure(&mut state);
        }
        if self.game.active_tab() > 0 && (self.input.key_pressed(0) || self.input.key_pressed(44)) {
            self.act(&mut state);
        }
    }

    fn render(&self, ui: ComRc<IUiHost>, dt: f32) {
        let hud = self.hud.inner::<super::game_hud::Pal4GameHud>();
        hud.advance_minimap_hint(dt);
        let tab = self.game.active_tab();
        let help = self.help.active();
        if tab < 0 {
            self.shell
                .inner::<super::menu_shell::Pal4MenuShell>()
                .cancel_preview_gesture();
        }
        if tab >= 0 || !self.game.available() || help {
            hud.reset_pointer();
        }
        if tab < 0 && !self.game.available() && !help {
            #[cfg(feature = "agent")]
            hud.clear_inspection();
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.clock += dt.max(0.);
            if tab < 0 && !help {
                let down = ui.mouse_down(0);
                let press = down && !state.mouse && !state.guard;
                let release = !down && state.mouse && !state.guard;
                state.guard = false;
                self.toolbar.borrow_mut().reset();
                let event = hud.paint_field(
                    &ui,
                    UiPointer {
                        x: ui.mouse_pos_x(),
                        y: ui.mouse_pos_y(),
                        down,
                        clicked: press,
                        released: release,
                        ..UiPointer::default()
                    },
                    state.minimap,
                    dt,
                );
                if event == 1 && self.game.open(0) {
                    state.role = self.game.leader();
                    self.reset(&mut state);
                }
                if event == 2 {
                    self.help.open(0);
                    #[cfg(feature = "agent")]
                    hud.clear_inspection();
                }
                if event == 3 {
                    state.minimap = !state.minimap;
                }
                state.mouse = down;
                return;
            }
        }
        let paint_ui = ui.clone();
        let menu = ComRc::<IPal4GameMenu>::from_self(self);
        ui.with_font(
            1,
            ui_action(move || {
                let inner = paint_ui.clone();
                let menu = menu.clone();
                paint_ui.window_fullscreen(
                    "##pal4_game_menu",
                    128,
                    ui_action(move || menu.inner::<Pal4GameMenu>().paint(&inner)),
                );
            }),
        );
    }
}

impl Pal4GameMenu {
    fn paint(&self, ui: &ComRc<IUiHost>) {
        let mut state = self.state.borrow_mut();
        let tab = self.game.active_tab();
        let portable = self.game.portable_save_active();
        let field_save = self.game.field_save_active();
        if !matches!(tab, 1 | 2) && !portable {
            self.inventory_list.borrow_mut().inspect_modal(None);
        }
        #[cfg(feature = "agent")]
        let agent_inspection = &self
            .game
            .inner::<super::menu_state::Pal4MenuState>()
            .ui_inspection;
        #[cfg(feature = "agent")]
        if agent_inspection.borrow().is_some() {
            if (matches!(tab, 1 | 2) || portable) && !field_save {
                self.inventory_list.borrow_mut().enable_inspection();
            }
            if !supports_inspection(tab)
                && let Some(agent) = agent_inspection.borrow_mut().as_mut()
            {
                agent.clear_frame();
            }
        }
        if self.actions.active() && self.actions.tab() != tab {
            self.actions.reset();
        }
        let Some(frame) =
            MenuFrameContext::from_viewport(ui, state.mouse, state.guard, state.clock)
        else {
            self.shell
                .inner::<super::menu_shell::Pal4MenuShell>()
                .cancel_preview_gesture();
            #[cfg(feature = "agent")]
            if let Some(agent) = agent_inspection.borrow_mut().as_mut() {
                agent.clear_frame();
            }
            return;
        };
        let MenuFrameContext { pointer, .. } = frame;
        let UiPointer { x, y, down, .. } = pointer;
        state.guard = false;
        #[cfg(feature = "agent")]
        let mut collector = (agent_inspection.borrow().is_some() && supports_inspection(tab))
            .then(|| InspectionCollector::new(frame, tab, portable, field_save));
        let composition = menu_composition(tab, field_save);
        let active_menu = !field_save && tab >= 0;
        let shell = self.shell.inner::<Pal4MenuShell>();
        if !active_menu {
            self.toolbar.borrow_mut().reset();
        } else if tab != 6 {
            self.ensure(&mut state);
        }
        use MenuInputOwner as Owner;
        let mut owner = composition
            .iter()
            .rev()
            .find_map(|layer| match layer {
                MenuLayer::Help if self.help.active() => Some(Owner::Help),
                MenuLayer::ItemModal if self.actions.active() => Some(Owner::ItemModal),
                MenuLayer::FieldSave => Some(Owner::System),
                MenuLayer::Screen if portable => Some(Owner::PortableSave),
                MenuLayer::Screen if tab == 4 && self.forging.captures_input() => {
                    Some(Owner::Forging)
                }
                MenuLayer::Screen
                    if tab == 6 && (self.system.captures_input() || self.game.system_busy()) =>
                {
                    Some(Owner::System)
                }
                _ => None,
            })
            .unwrap_or(Owner::Body);
        // Opening an item popup must not pass the opening release into it.
        let item_pointer = owner.admits(Owner::ItemModal, pointer);
        let mut inspection = (active_menu
            && (matches!(tab, 1 | 2) || portable)
            && self.inventory_list.borrow().inspection_enabled())
        .then(InventoryLayers::default);
        let toolbar = active_menu.then(|| {
            self.toolbar.borrow_mut().update(
                frame,
                &self.game,
                tab,
                owner != Owner::Body,
                portable,
                composition.iter().filter_map(|layer| match layer {
                    MenuLayer::Toolbar(part) => Some(*part),
                    _ => None,
                }),
            )
        });
        let body_pointer = toolbar
            .as_ref()
            .map_or_else(UiPointer::disabled, |(pointer, _, _)| *pointer);
        let click = toolbar.as_ref().and_then(|(_, click, _)| *click);
        let panel = if tab == 2 {
            self.equipment_panel.get()
        } else {
            EquipmentPanel::default()
        };
        if state.panel_offset != panel.offset || !panel.visible {
            self.inventory_list.borrow_mut().reset();
            self.inventory_controls.borrow_mut().reset();
            shell.cancel_preview_gesture();
        }
        let panel_frame = frame
            .with_pointer(body_pointer)
            .translated_panel(panel.offset);
        let controls =
            (active_menu && panel.visible && (matches!(tab, 1 | 2) || portable)).then(|| {
                self.inventory_controls.borrow_mut().update(
                    ui,
                    panel_frame.pointer,
                    &self.game,
                    state.category,
                    (tab == 2).then(|| EquipmentControlsState {
                        role: state.role,
                        header: state.header,
                        focused_slot: if state.focus >= 0 {
                            self.shell.equipment_position(state.highlight)
                        } else {
                            -1
                        },
                    }),
                    [x, y] != state.pointer || panel.offset != state.panel_offset,
                )
            });
        let screen = panel_frame.with_pointer(
            controls
                .as_ref()
                .map_or(panel_frame.pointer, |controls| controls.list_pointer),
        );
        if let (Some(layers), Some(controls)) = (&mut inspection, &controls) {
            layers.controls = self
                .inventory_controls
                .borrow()
                .tree(tab == 2)
                .inspect_input_frame(&controls.frame);
        }
        let mut forging_command = None;
        let mut system_command = None;
        let mut result = MenuScreenResult::default();
        let mut inventory = PreparedInventoryScreen::default();
        let (mut item_modal, mut item_command) = (None, None);
        for &layer in composition {
            match layer {
                MenuLayer::Shade => {
                    #[cfg(feature = "agent")]
                    if let Some(collector) = collector.as_mut() {
                        let mut nodes = Vec::new();
                        self.shade.paint(ui, Some(&mut nodes));
                        collector.add_layer(
                            "menu_shade",
                            &nodes,
                            super::agent_ui_inspection::BoundsSpace::Screen,
                        );
                        continue;
                    }
                    self.shade.paint(ui, None);
                }
                MenuLayer::Toolbar(part) => {
                    let (_, _, toolbar_frame) = toolbar.as_ref().expect("active menu toolbar");
                    let toolbar = self.toolbar.borrow();
                    toolbar.paint(frame, part, toolbar_frame);
                    if !matches!(part, ToolbarPart::Artwork(ToolbarLayer::Info)) {
                        continue;
                    }
                    if let Some(layers) = inspection.as_mut()
                        && self.inventory_list.borrow().overlay_enabled()
                    {
                        layers.toolbar = toolbar.inspect_local(toolbar_frame, panel_frame);
                    }
                    #[cfg(feature = "agent")]
                    if let Some(collector) = collector.as_mut() {
                        toolbar.collect_inspection(toolbar_frame, collector);
                    }
                    if click == Some(ToolbarAction::Help) {
                        self.help.open(match tab {
                            0 => 2,
                            1 => 3,
                            2 => 4,
                            3 => 5,
                            4 => 9,
                            5 => 6,
                            _ => 0,
                        });
                        owner = Owner::Help;
                    }
                }
                MenuLayer::FieldSave => {
                    shell.cancel_preview_gesture();
                    system_command = Some(
                        self.system
                            .inner::<super::system_menu::Pal4SystemMenu>()
                            .paint_screen(
                                frame.with_pointer(owner.admits(Owner::System, pointer)),
                                #[cfg(feature = "agent")]
                                collector.as_mut(),
                            ),
                    );
                }
                MenuLayer::InventoryArtwork => {
                    if !panel.visible {
                        continue;
                    }
                    if let Some(controls) = &controls {
                        let index = if tab == 1 || portable { 1 } else { 2 };
                        if let Some(layout) = &self.layouts[index] {
                            inventory.artwork = Some(shell.prepare_retained_art(
                                panel_frame,
                                layout,
                                index as i32,
                                (
                                    self.inventory_controls.borrow().tree(tab == 2),
                                    &controls.frame,
                                ),
                            ));
                            inventory.paint_artwork(ui);
                        }
                    }
                }
                MenuLayer::Screen => {
                    if !panel.visible {
                        #[cfg(feature = "agent")]
                        if let Some(collector) = collector.as_mut() {
                            collector.mark_screen();
                        }
                        continue;
                    }
                    let screen = screen.with_pointer(owner.admits(Owner::Body, screen.pointer));
                    result = match tab {
                        6 => {
                            if portable {
                                inventory.body = Some(self.prepare_items(
                                    screen,
                                    &mut state,
                                    1,
                                    panel,
                                    inspection.as_mut(),
                                ));
                                inventory.paint_body(ui, inspection.as_mut());
                                #[cfg(feature = "agent")]
                                self.inventory_list.borrow().collect_inspection(
                                    panel_frame,
                                    inspection.as_ref(),
                                    collector.as_mut(),
                                );
                                #[cfg(feature = "agent")]
                                if let Some(collector) = collector.as_mut() {
                                    collector.begin_modal("system", "Portable save");
                                }
                            }
                            system_command = Some(
                                self.system
                                    .inner::<super::system_menu::Pal4SystemMenu>()
                                    .paint_in_menu(
                                        screen,
                                        owner.admits(
                                            if portable {
                                                Owner::PortableSave
                                            } else {
                                                Owner::System
                                            },
                                            pointer,
                                        ),
                                        #[cfg(feature = "agent")]
                                        collector.as_mut(),
                                    ),
                            );
                            MenuScreenResult::default()
                        }
                        3 => self
                            .magic
                            .inner::<super::magic_menu::Pal4MagicMenu>()
                            .paint_screen(
                                screen,
                                state.role,
                                #[cfg(feature = "agent")]
                                collector.as_mut(),
                            ),
                        4 => {
                            let (result, command) = self
                                .forging
                                .inner::<super::forging_menu::Pal4ForgingMenu>()
                                .paint_screen(
                                    screen,
                                    owner.admits(Owner::Forging, pointer),
                                    state.role,
                                    #[cfg(feature = "agent")]
                                    collector.as_mut(),
                                );
                            forging_command = command;
                            result
                        }
                        5 => self
                            .mission
                            .inner::<super::mission_menu::Pal4MissionMenu>()
                            .paint_screen(
                                screen,
                                #[cfg(feature = "agent")]
                                collector.as_mut(),
                            ),
                        0 => shell.paint_status_screen(
                            screen,
                            #[cfg(feature = "agent")]
                            collector.as_mut(),
                        ),
                        _ => {
                            inventory.body = Some(self.prepare_items(
                                screen,
                                &mut state,
                                tab,
                                panel,
                                inspection.as_mut(),
                            ));
                            inventory.paint_body(ui, inspection.as_mut());
                            #[cfg(feature = "agent")]
                            self.inventory_list.borrow().collect_inspection(
                                panel_frame,
                                inspection.as_ref(),
                                collector.as_mut(),
                            );
                            MenuScreenResult::default()
                        }
                    };
                    if owner == Owner::Body && self.actions.active() {
                        owner = Owner::ItemModal;
                    }
                    match result.preview.take() {
                        Some(MenuPreview::Show { item, area }) => {
                            let preview_frame =
                                screen.with_pointer(owner.admits(Owner::Body, screen.pointer));
                            if let Some(preview) = shell.prepare_preview(preview_frame, item, area)
                            {
                                #[cfg(feature = "agent")]
                                let mut nodes = collector.as_ref().map(|_| Vec::new());
                                #[cfg(not(feature = "agent"))]
                                let mut nodes = None;
                                preview.paint(preview_frame.ui, nodes.as_mut());
                                #[cfg(feature = "agent")]
                                if let (Some(collector), Some(nodes)) = (collector.as_mut(), nodes)
                                {
                                    collector.add_owned_screen_layer("preview", nodes);
                                }
                            }
                        }
                        Some(MenuPreview::Reset) => self.shell.reset_preview(),
                        None if inventory.body.is_none() => shell.cancel_preview_gesture(),
                        None => {}
                    }
                }
                MenuLayer::ItemModal => {
                    (item_modal, item_command) = self
                        .actions
                        .inner::<super::item_actions::Pal4ItemActions>()
                        .paint_screen(frame.with_pointer(item_pointer), inspection.as_mut());
                    #[cfg(feature = "agent")]
                    if let Some(collector) = collector.as_mut() {
                        if let Some((name, nodes)) =
                            inspection.as_ref().and_then(|layers| layers.modal.as_ref())
                        {
                            let layer = match *name {
                                "Item action popup" => "popup",
                                "Target selector" => "targets",
                                "Discard confirmation" => "confirmation",
                                _ => "feedback",
                            };
                            if owner == Owner::ItemModal {
                                collector.add_modal(layer, name, nodes);
                            } else {
                                collector.add_layer(
                                    layer,
                                    nodes,
                                    super::agent_ui_inspection::BoundsSpace::Screen,
                                );
                            }
                        }
                    }
                }
                MenuLayer::Help => {
                    if owner == Owner::Help {
                        self.help
                            .inner::<super::help_window::Pal4HelpWindow>()
                            .paint_screen(
                                frame,
                                #[cfg(feature = "agent")]
                                collector.as_mut(),
                            );
                    }
                }
            }
        }
        if field_save {
            let still_active = self.game.field_save_active();
            #[cfg(feature = "agent")]
            if let Some(collector) = collector
                && let Some(agent) = agent_inspection.borrow_mut().as_mut()
            {
                if still_active {
                    collector.publish(agent);
                } else {
                    agent.clear_frame();
                }
            }
            if still_active && let Some(command) = system_command {
                self.system
                    .inner::<super::system_menu::Pal4SystemMenu>()
                    .commit(command);
            }
            self.sync(&mut state);
            state.mouse = down;
            return;
        }
        let inspecting = inspection.is_some();
        if active_menu && self.game.active_tab() == tab {
            if let Some(mut layers) = inspection.filter(|_| panel.visible) {
                layers.input_blocker = match owner {
                    Owner::Help => Some("Help"),
                    Owner::PortableSave => Some("Portable save"),
                    Owner::ItemModal => item_modal,
                    _ => None,
                };
                layers.equipment_focus = (tab == 2 && state.focus >= 0).then_some(state.focus);
                self.inventory_list.borrow_mut().finish_inspection(
                    panel_frame,
                    state.hovered,
                    &layers,
                    #[cfg(feature = "agent")]
                    collector.as_mut(),
                );
            }
            #[cfg(feature = "agent")]
            if let Some(collector) = collector
                && let Some(agent) = agent_inspection.borrow_mut().as_mut()
            {
                collector.publish(agent);
            }
            // Commit control actions only after painting and inspecting the old model.
            if let Some(command) = item_command {
                self.actions
                    .inner::<super::item_actions::Pal4ItemActions>()
                    .commit(command);
            }
            if let Some(command) = system_command {
                self.system
                    .inner::<super::system_menu::Pal4SystemMenu>()
                    .commit(command);
                self.sync(&mut state);
            }
            if self.game.active_tab() != tab {
                state.mouse = down;
                state.pointer = [x, y];
                state.panel_offset = panel.offset;
                return;
            }
            if let Some(command) = forging_command {
                self.forging
                    .inner::<super::forging_menu::Pal4ForgingMenu>()
                    .commit(state.role, command);
            }
            if let Some(controls) = controls {
                self.apply_inventory_controls(
                    &mut state,
                    if portable { 1 } else { tab },
                    controls,
                    inspecting,
                );
            }
            match result.action {
                Some(MenuScreenAction::CycleRole(delta)) => self.next_role(&mut state, delta),
                Some(MenuScreenAction::Magic(action)) => {
                    self.magic
                        .inner::<super::magic_menu::Pal4MagicMenu>()
                        .apply_action(state.role, action);
                }
                Some(MenuScreenAction::SelectLeader(role)) if self.game.set_leader(role) => {
                    state.role = role;
                }
                _ => {}
            }
            match click {
                Some(ToolbarAction::Close) => {
                    self.game.close();
                    self.sync(&mut state);
                }
                Some(ToolbarAction::OpenTab(id)) if self.game.open(id) => {
                    self.reset(&mut state);
                }
                _ => {}
            }
        }
        state.mouse = down;
        state.pointer = [x, y];
        state.panel_offset = panel.offset;
    }
}

pub(crate) struct Pal4NativeFactory {
    load: Rc<dyn Fn(&str) -> Option<ComRc<IUiLayoutHandle>>>,
    start: Rc<dyn Fn(&str) -> ComRc<radiance::comdef::IDirector>>,
}

ComObject_Pal4ScriptFactory!(super::Pal4NativeFactory);

impl Pal4NativeFactory {
    pub fn create(
        load: Rc<dyn Fn(&str) -> Option<ComRc<IUiLayoutHandle>>>,
        start: Rc<dyn Fn(&str) -> ComRc<radiance::comdef::IDirector>>,
    ) -> ComRc<super::comdef::IPal4ScriptFactory> {
        ComRc::from_object(Self { load, start })
    }
}

impl super::comdef::IPal4ScriptFactoryImpl for Pal4NativeFactory {
    fn make_actor_controller(
        &self,
        game: ComRc<super::comdef::IPal4GameContext>,
        input: ComRc<IInputService>,
        e0: ComRc<radiance::comdef::IEntity>,
        e1: ComRc<radiance::comdef::IEntity>,
        e2: ComRc<radiance::comdef::IEntity>,
        e3: ComRc<radiance::comdef::IEntity>,
        a0: ComRc<super::comdef::IPal4ActorAnimationController>,
        a1: ComRc<super::comdef::IPal4ActorAnimationController>,
        a2: ComRc<super::comdef::IPal4ActorAnimationController>,
        a3: ComRc<super::comdef::IPal4ActorAnimationController>,
        camera: ComRc<radiance::comdef::ICameraControl>,
        _ray: ComRc<radiance::comdef::IRayCaster>,
    ) -> ComRc<super::comdef::IPal4ActorController> {
        super::party_controller::Pal4PartyController::create(
            game,
            input,
            Rc::new(RefCell::new([e0, e1, e2, e3])),
            Some([a0, a1, a2, a3]),
            camera,
            None,
        )
    }

    fn make_pal4_start_menu(&self, path: &str) -> ComRc<radiance::comdef::IDirector> {
        (self.start)(path)
    }
    fn make_pal4_debug_overlay(
        &self,
        _: ComRc<super::comdef::pal4_debug::IPal4DebugContext>,
    ) -> ComRc<super::comdef::pal4_debug::IPal4DebugOverlay> {
        super::pal4_debug::Pal4DebugOverlay::create()
    }
    fn make_pal4_loading_overlay(&self) -> ComRc<super::comdef::IPal4LoadingOverlay> {
        super::loading_overlay::Pal4LoadingOverlay::create((self.load)(
            super::loading_overlay::LAYOUT_PATH,
        ))
    }
    fn make_pal4_game_menu(
        &self,
        game: ComRc<IPal4MenuState>,
        input: ComRc<IInputService>,
    ) -> ComRc<IPal4GameMenu> {
        Pal4GameMenu::create(game, input, |name| (self.load)(name))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        gameplay::{
            CharacterStats, EquipmentType, GameplayCatalog, LevelDefinition, RoleDefinition,
        },
        menu_state::Pal4MenuState,
        session::Pal4Session,
    };
    use super::*;
    use radiance::input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge};
    use radiance::ui::UiRect;
    use radiance_scripting::services::InputService;
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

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
    fn native_game_menu_routes_keyboard_and_preserves_selection() {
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
        let game = Pal4MenuState::create(session.clone());
        game.inner::<Pal4MenuState>().set_available(true);
        session.borrow().set_menu_host_available(true);
        let menu = Pal4GameMenu::create(game, InputService::create(input.clone()), |_| None);
        let panel = menu.inner::<Pal4GameMenu>();
        assert_eq!(panel.state.borrow().selected, 0);
        input.borrow().tap(Key::Escape);
        menu.tick();
        assert_eq!(session.borrow().menu_tab(), Some(0));
        input.borrow().end_frame();
        input.borrow().tap(Key::Escape);
        menu.tick();
        assert_eq!(session.borrow().menu_tab(), None);
        assert_eq!(panel.state.borrow().selected, 0);
    }

    #[test]
    fn native_game_menu_render_does_not_retain_state_borrow() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};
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
        session.borrow().set_menu_host_available(true);
        let game = Pal4MenuState::create(session.clone());
        game.inner::<Pal4MenuState>().set_available(true);
        let input = Rc::new(RefCell::new(NoInput));
        let menu = Pal4GameMenu::create(game, InputService::create(input), |_| None);
        assert!(session.borrow().request_menu(0, false));
        let (recorder, ui) = RecordingUiHost::create();
        menu.render(ui, 0.016);
        assert!(
            recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::WindowFullscreen { .. }))
        );
        assert_eq!(menu.inner::<Pal4GameMenu>().state.borrow().selected, 0);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_retained_menu_acceptance_native_resolution() {
        stock_retained_menu_acceptance(800, 600, None);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_retained_menu_acceptance_letterboxed() {
        stock_retained_menu_acceptance(1440, 900, None);
    }

    #[cfg(feature = "agent")]
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_retained_menu_acceptance_high_dpi() {
        use radiance_scripting::services::{
            texture_resolver::TextureResolver,
            ui_host::{ImguiFrameState, with_imgui_frame},
        };

        struct NoTextures;
        impl TextureResolver for NoTextures {
            fn resolve(&mut self, _: i64) -> Option<imgui::TextureId> {
                None
            }
        }

        let mut context = crate::test_imgui::context();
        context.set_ini_filename(None);
        context.io_mut().display_size = [1280., 891.];
        context.io_mut().display_framebuffer_scale = [2., 2.];
        context.fonts().build_rgba32_texture();
        let mut textures = NoTextures;
        let mut frame = ImguiFrameState::new(context.frame(), &mut textures, &[], 1.);
        with_imgui_frame(&mut frame, || {
            stock_retained_menu_acceptance(1280, 891, Some([2., 2.]));
        });
    }

    fn stock_retained_menu_acceptance(
        width: i32,
        height: i32,
        #[cfg_attr(not(feature = "agent"), allow(unused_variables))] framebuffer_scale: Option<
            [f32; 2],
        >,
    ) {
        use super::super::common_dialog::MenuDialogs;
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
            session.install_catalog(catalog.clone()).unwrap();
            session.set_menu_host_available(true);
            for id in [3000, 3001] {
                session.state_mut().add_property(id, 1, &catalog).unwrap();
            }
            for id in [3501, 3502] {
                session.state_mut().add_equipment(id, 1);
            }
        }
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(Rc::new(
            UnrenderedFactory(false),
        ))));
        let load = |path: &str| {
            [
                "RoleStateWindow.xml",
                "PropertyWindow.xml",
                "EquipmentWindow.xml",
                "CommonDialog.xml",
                "magicWindow.xml",
                "SmithWindow.xml",
                "MissionWindow.xml",
                "SystemSetting.xml",
                "savewindow.xml",
                "sysToolBar.xml",
                "frameToolbar.xml",
                "gameInfo.xml",
                "HelpWindow.xml",
            ]
            .iter()
            .any(|name| path.ends_with(name))
            .then(|| UiLayoutHandle::try_create(&vfs, path, cache.clone()).unwrap())
        };
        let game = Pal4MenuState::create(session.clone());
        game.inner::<Pal4MenuState>().set_available(true);
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(NoInput),
        ))));
        let menu = Pal4GameMenu::create(game.clone(), InputService::create(input.clone()), load);
        let panel = menu.inner::<Pal4GameMenu>();
        let (recording, ui) = RecordingUiHost::create();
        recording.set_display_size(width, height);
        #[cfg(feature = "agent")]
        use agent_server::{AgentCommand, AgentResponse, protocol::UiHighlightParams};
        #[cfg(feature = "agent")]
        let dispatch = |command| {
            game.inner::<Pal4MenuState>()
                .ui_inspection
                .borrow_mut()
                .as_mut()
                .unwrap()
                .dispatch(
                    command,
                    game.active_tab(),
                    game.portable_save_active(),
                    game.field_save_active(),
                )
        };
        #[cfg(feature = "agent")]
        let inspect = || {
            let AgentResponse::UiInspection(frame) = dispatch(AgentCommand::InspectUi) else {
                panic!("expected rendered menu snapshot");
            };
            assert_eq!(
                frame["framebuffer_scale"],
                serde_json::json!(framebuffer_scale)
            );
            frame
        };
        #[cfg(feature = "agent")]
        let toolbar_order = |frame: &serde_json::Value, name: &str| {
            frame["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["layer"] == "toolbar" && node["name"] == name)
                .unwrap()["paint_order"]
                .as_u64()
                .unwrap()
        };
        #[cfg(feature = "agent")]
        {
            game.inner::<Pal4MenuState>()
                .ui_inspection
                .borrow_mut()
                .get_or_insert_default();
            assert!(matches!(
                dispatch(AgentCommand::InspectUi),
                AgentResponse::Error(_)
            ));
            assert!(session.borrow().request_menu(1, false));
            menu.tick();
            menu.render(ui.clone(), 0.);
            let frame = inspect();
            let nodes = frame["nodes"].as_array().unwrap();
            for name in ["Property", "NewProp"] {
                assert!(nodes.iter().any(|node| {
                    node["name"] == name && node["selected"] == true && node["captured"] == false
                }));
            }
            let control = nodes
                .iter()
                .find(|node| node["name"] == "PropCure")
                .unwrap();
            let bounds = control["bounds"].as_array().unwrap();
            let x = bounds[0].as_f64().unwrap() as f32;
            let y = bounds[1].as_f64().unwrap() as f32;
            let (fitted, scale) = Rect::viewport(&ui).fit(800., 600.);
            let authored = panel.art(1).rect("PropCure");
            assert!((x - (fitted.x + authored.x * scale)).abs() < 0.01);
            assert!((y - (fitted.y + authored.y * scale)).abs() < 0.01);
            let set = |layer: &str| {
                AgentCommand::HighlightUi(UiHighlightParams::Set {
                    layer: layer.into(),
                    id: control["id"].as_u64().unwrap() as u32,
                    tree_index: None,
                })
            };
            assert!(matches!(dispatch(set("unknown")), AgentResponse::Error(_)));
            assert!(matches!(dispatch(set("controls")), AgentResponse::Ok));
            let highlighted = || {
                recording.calls.borrow().iter().any(|call| {
                    matches!(
                        call, UiCall::FillRect { x0, y0, r: 1., g: 0.2, b: 0.8, .. }
                        if (*x0 - x).abs() < 0.01 && (*y0 - y).abs() < 0.01
                    )
                })
            };
            recording.calls.borrow_mut().clear();
            menu.render(ui.clone(), 0.);
            assert!(highlighted());
            assert!(matches!(
                dispatch(AgentCommand::HighlightUi(UiHighlightParams::Clear)),
                AgentResponse::Ok
            ));
            recording.calls.borrow_mut().clear();
            menu.render(ui.clone(), 0.);
            assert!(!highlighted());

            let original_role = panel.state.borrow().role;
            let original_team = [game.member_present(0), game.member_present(1)];
            {
                let mut session = session.borrow_mut();
                session.state_mut().grant_magic_system(true, true);
                for role in 0..2 {
                    session.state_mut().set_in_team(role, true);
                }
            }
            assert!(session.borrow().request_menu(0, false));
            menu.tick();
            menu.render(ui.clone(), 0.);
            let status = inspect();
            let nodes = status["nodes"].as_array().unwrap();
            let find = |name| nodes.iter().find(|node| node["name"] == name).unwrap();
            let card = find("RolePanel1");
            let details = find("StatusDetails1");
            assert!(card["interactive"] == true && card["visible"] == true);
            assert!(details["custom_paint"] == true && details["parent"] == card["id"]);
            assert_eq!(find("staticMoney")["parent"], find("ToolbarLabels")["id"]);
            assert!(session.borrow().request_menu(3, false));
            assert!(matches!(
                dispatch(AgentCommand::InspectUi),
                AgentResponse::Error(_)
            ));
            menu.tick();
            menu.render(ui.clone(), 0.);
            let magic = inspect();
            assert_eq!(magic["tab"], 3);
            assert!(magic.get("scroll_offset").is_none());
            let magic_nodes = magic["nodes"].as_array().unwrap();
            assert!(magic_nodes.iter().any(|node| {
                node["layer"] == "toolbar" && node["name"] == "Magic" && node["selected"] == true
            }));
            let node = |name| {
                magic_nodes
                    .iter()
                    .find(|node| node["layer"] == "magic" && node["name"] == name)
                    .unwrap()
            };
            let bounds = |node: &serde_json::Value| {
                std::array::from_fn(|i| node["bounds"][i].as_f64().unwrap() as f32)
            };
            let set_magic = |node: &serde_json::Value| {
                dispatch(AgentCommand::HighlightUi(UiHighlightParams::Set {
                    layer: "magic".into(),
                    id: node["id"].as_u64().unwrap() as u32,
                    tree_index: node["tree_index"].as_u64().map(|index| index as usize),
                }))
            };
            let fire = node("BtnMagicFire");
            let points = node("MagicPoints0");
            assert!(fire["paint_order"].is_number());
            assert!(points["paint_order"].is_number());
            assert_eq!(fire["tree_index"], points["tree_index"]);
            let [x, y, w, h] = bounds(fire);
            assert!(w > 0. && h > 0.);
            assert!(matches!(set_magic(fire), AgentResponse::Ok));
            *recording.mouse_pos.borrow_mut() = (x + w * 0.5, y + h * 0.5);
            menu.render(ui.clone(), 0.);
            recording.calls.borrow_mut().clear();
            recording.set_mouse_down(true);
            menu.render(ui.clone(), 0.);
            assert!(inspect()["nodes"].as_array().unwrap().iter().any(|node| {
                node["layer"] == "magic"
                    && node["name"] == "BtnMagicFire"
                    && node["hovered"] == true
                    && node["captured"] == true
            }));
            assert!(recording.calls.borrow().iter().any(|call| matches!(
                call, UiCall::FillRect { x0, y0, r: 1., g: 0.2, b: 0.8, .. }
                    if (*x0 - x).abs() < 0.01 && (*y0 - y).abs() < 0.01
            )));
            assert!(recording.calls.borrow().iter().any(|call| matches!(
                call, UiCall::ImageRect { x0, y0, x1, y1, .. }
                    if (*x0 - x).abs() < 0.01 && (*y0 - y).abs() < 0.01
                        && (*x1 - x - w).abs() < 0.01 && (*y1 - y - h).abs() < 0.01
            )));
            *recording.mouse_pos.borrow_mut() = (0., 0.);
            recording.set_mouse_down(false);
            menu.render(ui.clone(), 0.);

            let spell = node("StaticMagicName0");
            let old_binding = spell["binding_key"].as_u64().unwrap();
            assert!(matches!(set_magic(spell), AgentResponse::Ok));
            let [x, y, w, h] = bounds(node("BtnRight"));
            *recording.mouse_pos.borrow_mut() = (x + w * 0.5, y + h * 0.5);
            recording.set_mouse_down(true);
            menu.render(ui.clone(), 0.);
            recording.set_mouse_down(false);
            menu.render(ui.clone(), 0.);
            let current_binding = || {
                inspect()["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|node| node["layer"] == "magic" && node["name"] == "StaticMagicName0")
                    .unwrap()["binding_key"]
                    .as_u64()
                    .unwrap()
            };
            assert_eq!(
                current_binding(),
                old_binding,
                "release still shows the previous role"
            );
            recording.calls.borrow_mut().clear();
            menu.render(ui.clone(), 0.);
            assert_ne!(current_binding(), old_binding);
            assert!(!recording.calls.borrow().iter().any(|call| matches!(
                call,
                UiCall::FillRect {
                    r: 1.,
                    g: 0.2,
                    b: 0.8,
                    ..
                }
            )));

            let [x, y, w, h] = bounds(fire);
            *recording.mouse_pos.borrow_mut() = (x + w * 0.5, y + h * 0.5);
            recording.set_mouse_down(true);
            menu.render(ui.clone(), 0.);
            recording.set_mouse_down(false);
            menu.render(ui.clone(), 0.);
            let fire_selected = || {
                inspect()["nodes"].as_array().unwrap().iter().any(|node| {
                    node["layer"] == "magic"
                        && node["name"] == "BtnMagicFire"
                        && node["selected"] == true
                })
            };
            assert!(!fire_selected(), "the release snapshot still shows Water");
            menu.render(ui.clone(), 0.);
            assert!(
                fire_selected(),
                "the host applies the Magic action after painting"
            );

            let original_smith_role = game.member_present(3);
            {
                let mut session = session.borrow_mut();
                session.state_mut().set_in_team(3, true);
                session
                    .state_mut()
                    .grant_smith_system(true, true, true, true);
            }
            assert!(session.borrow().request_menu(4, false));
            assert!(matches!(
                dispatch(AgentCommand::InspectUi),
                AgentResponse::Error(_)
            ));
            menu.tick();
            menu.render(ui.clone(), 0.);
            let forging = inspect();
            assert_eq!(forging["tab"], 4);
            let nodes = forging["nodes"].as_array().unwrap();
            let founding = nodes
                .iter()
                .find(|node| node["layer"] == "forging" && node["name"] == "ButtonFound")
                .unwrap();
            assert_eq!(founding["selected"], true);
            assert!(matches!(
                dispatch(AgentCommand::HighlightUi(UiHighlightParams::Set {
                    layer: "forging".into(),
                    id: founding["id"].as_u64().unwrap() as u32,
                    tree_index: None,
                })),
                AgentResponse::Ok
            ));
            let [x, y, w, h] = bounds(founding);
            *recording.mouse_pos.borrow_mut() = (x + w * 0.5, y + h * 0.5);
            recording.set_mouse_down(true);
            menu.render(ui.clone(), 0.);
            assert!(inspect()["nodes"].as_array().unwrap().iter().any(|node| {
                node["layer"] == "forging"
                    && node["name"] == "ButtonFound"
                    && node["captured"] == true
            }));
            let items = nodes
                .iter()
                .find(|node| node["layer"] == "toolbar" && node["name"] == "Property")
                .unwrap();
            let [x, y, w, h] = bounds(items);
            *recording.mouse_pos.borrow_mut() = (x + w * 0.5, y + h * 0.5);
            recording.set_mouse_down(false);
            menu.render(ui.clone(), 0.);
            assert_eq!(
                game.active_tab(),
                4,
                "toolbar must not borrow a Forging press"
            );
            *recording.mouse_pos.borrow_mut() = (0., 0.);

            assert!(session.borrow().request_menu(5, false));
            assert!(matches!(
                dispatch(AgentCommand::InspectUi),
                AgentResponse::Error(_)
            ));
            menu.tick();
            menu.render(ui.clone(), 0.);
            let mission = inspect();
            assert_eq!(mission["tab"], 5);
            let scenario = mission["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["layer"] == "mission" && node["name"] == "BtnScenario")
                .unwrap();
            assert!(matches!(
                dispatch(AgentCommand::HighlightUi(UiHighlightParams::Set {
                    layer: "mission".into(),
                    id: scenario["id"].as_u64().unwrap() as u32,
                    tree_index: None,
                })),
                AgentResponse::Ok
            ));
            let [x, y, w, h] = bounds(scenario);
            *recording.mouse_pos.borrow_mut() = (x + w * 0.5, y + h * 0.5);
            recording.set_mouse_down(true);
            menu.render(ui.clone(), 0.);
            let scenario_state = |field: &str| {
                inspect()["nodes"].as_array().unwrap().iter().any(|node| {
                    node["layer"] == "mission"
                        && node["name"] == "BtnScenario"
                        && node[field] == true
                })
            };
            assert!(scenario_state("captured"));
            recording.set_mouse_down(false);
            menu.render(ui.clone(), 0.);
            assert!(!scenario_state("selected"));
            menu.render(ui.clone(), 0.);
            assert!(scenario_state("selected"));
            let snapshot = inspect();
            let nodes = snapshot["nodes"].as_array().unwrap();
            let help_button = nodes
                .iter()
                .find(|node| node["layer"] == "toolbar" && node["name"] == "btnHelp")
                .unwrap();
            let [x, y, w, h] = bounds(help_button);
            *recording.mouse_pos.borrow_mut() = (x + w * 0.5, y + h * 0.5);
            recording.set_mouse_down(true);
            menu.render(ui.clone(), 0.);
            recording.set_mouse_down(false);
            menu.render(ui.clone(), 0.);
            let help = inspect();
            assert_eq!(help["active_modal"], "Help");
            let nodes = help["nodes"].as_array().unwrap();
            for name in ["HelpCategoryContent", "HelpTipContent", "HelpDescription"] {
                assert!(nodes.iter().any(|node| {
                    node["layer"] == "help" && node["name"] == name && node["custom_paint"] == true
                }));
            }
            let close = nodes
                .iter()
                .find(|node| node["layer"] == "help" && node["name"] == "BtnClose")
                .unwrap();
            let [x, y, w, h] = bounds(close);
            *recording.mouse_pos.borrow_mut() = (x + w * 0.5, y + h * 0.5);
            recording.set_mouse_down(true);
            menu.render(ui.clone(), 0.);
            recording.set_mouse_down(false);
            menu.render(ui.clone(), 0.);
            assert_eq!(inspect()["active_modal"], "Help");
            menu.render(ui.clone(), 0.);
            assert!(inspect()["active_modal"].is_null());
            *recording.mouse_pos.borrow_mut() = (0., 0.);

            let original_leader = game.leader();
            let other = if original_leader == 0 { 1 } else { 0 };
            assert!(game.member_present(other));
            let old_hp = game.member_value(other, 1);
            let max_hp = game.member_value(other, 2);
            assert!(max_hp > 1);
            let hp = max_hp / 2;
            session
                .borrow_mut()
                .state_mut()
                .player_mut(other as usize)
                .hp = hp;
            assert!(session.borrow().request_menu(0, false));
            menu.tick();
            recording.calls.borrow_mut().clear();
            menu.render(ui.clone(), 0.);
            let (fitted, scale) = Rect::viewport(&ui).fit(800., 600.);
            let gauge = panel.art(0).rect(&format!("ImgHp{}", other + 1));
            assert!(gauge.w > 0. && gauge.h > 0.);
            let x = fitted.x + gauge.x * scale;
            let y = fitted.y + gauge.y * scale;
            let right = x + gauge.w * scale * hp as f32 / max_hp as f32;
            let text = format!("{hp}/{max_hp}");
            assert!(recording.calls.borrow().iter().any(|call| matches!(
                call, UiCall::TextAt { s, .. } if s == &text
            )));
            assert!(recording.calls.borrow().iter().any(|call| matches!(
                call, UiCall::ClipRect { x0, y0, x1, .. }
                if (*x0 - x).abs() < 0.01 && (*y0 - y).abs() < 0.01 && (*x1 - right).abs() < 0.01
            )));
            session
                .borrow_mut()
                .state_mut()
                .player_mut(other as usize)
                .hp = old_hp;
            let status = inspect();
            assert_eq!(status["tab"], 0);
            let status_node = |snapshot: &serde_json::Value, id: i32| {
                snapshot["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|node| node["layer"] == "status" && node["id"] == id)
                    .unwrap()
                    .clone()
            };
            let leader_name = format!("RolePanel{}", original_leader + 1);
            assert_eq!(status_node(&status, original_leader)["name"], leader_name);
            assert_eq!(status_node(&status, original_leader)["selected"], true);
            let target = status_node(&status, other);
            let [x, y, w, h] = bounds(&target);
            assert!(x >= fitted.x && w > 0. && h > 0.);
            assert!(matches!(
                dispatch(AgentCommand::HighlightUi(UiHighlightParams::Set {
                    layer: "status".into(),
                    id: other as u32,
                    tree_index: None,
                })),
                AgentResponse::Ok
            ));
            recording.calls.borrow_mut().clear();
            menu.render(ui.clone(), 0.);
            assert!(recording.calls.borrow().iter().any(|call| matches!(
                call, UiCall::FillRect { x0, y0, r: 1., g: 0.2, b: 0.8, .. }
                if (*x0 - x).abs() < 0.01 && (*y0 - y).abs() < 0.01
            )));
            let card = (x + w * 0.5, y + h * 0.5);
            let items = status["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["layer"] == "toolbar" && node["name"] == "Property")
                .unwrap();
            let [x, y, w, h] = bounds(items);
            let items = (x + w * 0.5, y + h * 0.5);
            let pointer = |pos, down| {
                *recording.mouse_pos.borrow_mut() = pos;
                recording.set_mouse_down(down);
                menu.render(ui.clone(), 0.);
            };
            pointer(items, true);
            pointer(card, false);
            assert_eq!(
                game.leader(),
                original_leader,
                "toolbar press cannot select a card"
            );
            pointer(card, true);
            assert_eq!(status_node(&inspect(), other)["captured"], true);
            assert_eq!(game.leader(), original_leader);
            session
                .borrow_mut()
                .state_mut()
                .set_in_team(other as usize, false);
            pointer(card, false);
            assert_eq!(status_node(&inspect(), other)["visible"], false);
            assert_eq!(
                game.leader(),
                original_leader,
                "a removed party member cannot become leader"
            );
            session
                .borrow_mut()
                .state_mut()
                .set_in_team(other as usize, true);
            pointer(card, true);
            pointer(card, false);
            let released = inspect();
            assert_eq!(status_node(&released, original_leader)["selected"], true);
            assert_eq!(status_node(&released, other)["selected"], false);
            assert_eq!(game.leader(), other);
            assert_eq!(panel.state.borrow().role, other);
            pointer(card, false);
            assert_eq!(status_node(&inspect(), other)["selected"], true);
            assert!(game.set_leader(original_leader));
            *recording.mouse_pos.borrow_mut() = (0., 0.);

            game.close();
            menu.tick();
            session
                .borrow_mut()
                .state_mut()
                .set_in_team(3, original_smith_role);
            for (role, present) in original_team.into_iter().enumerate() {
                session.borrow_mut().state_mut().set_in_team(role, present);
            }
            panel.state.borrow_mut().role = original_role;
            assert!(matches!(
                dispatch(AgentCommand::InspectUi),
                AgentResponse::Error(_)
            ));
        }
        assert!(session.borrow().request_menu(6, false));
        menu.tick();
        let (fitted, scale) = Rect::viewport(&ui).fit(800., 600.);
        let center = |rect: Rect| {
            assert!(rect.w > 0. && rect.h > 0.);
            (
                fitted.x + (rect.x + rect.w / 2.) * scale,
                fitted.y + (rect.y + rect.h / 2.) * scale,
            )
        };
        let exit =
            center(NativeLayout(load("/gamedata/ui/layouts/SystemSetting.xml")).rect("BtnExit"));
        let system_pointer = |position, down| {
            *recording.mouse_pos.borrow_mut() = position;
            recording.set_mouse_down(down);
            menu.render(ui.clone(), 0.);
        };
        system_pointer(exit, true);
        system_pointer(exit, false);
        assert!(
            !panel.system.captures_input(),
            "a press on the first frame after transition must not open the exit dialog"
        );
        #[cfg(feature = "agent")]
        {
            let system = inspect();
            assert_eq!(system["tab"], 6);
            assert_eq!(system["system"]["operation"], "browsing");
            let row = system["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["layer"] == "system" && node["name"] == "SaveRow0")
                .unwrap();
            assert_eq!(row["binding_key_text"], "1");
            let list = system["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["layer"] == "system" && node["name"] == "SystemSaveList")
                .unwrap();
            assert_eq!(list["custom_paint"], true);
            assert_eq!(row["parent"], list["id"]);
        }
        let items = center(
            panel
                .toolbar
                .borrow()
                .art(ToolbarLayer::Tabs)
                .rect("Property"),
        );
        system_pointer(items, true);
        system_pointer(exit, false);
        assert_eq!(game.active_tab(), 6);
        assert!(
            !panel.system.captures_input(),
            "toolbar press cannot open the System dialog"
        );
        system_pointer(exit, true);
        system_pointer(items, false);
        assert_eq!(
            game.active_tab(),
            6,
            "System press cannot switch toolbar tabs"
        );
        assert!(!panel.system.captures_input());
        system_pointer(exit, true);
        system_pointer(exit, false);
        assert!(panel.system.captures_input());
        #[cfg(feature = "agent")]
        {
            assert_eq!(inspect()["system"]["operation"], "browsing");
            menu.render(ui.clone(), 0.);
            let confirmation = inspect();
            assert_eq!(confirmation["active_modal"], "System confirmation");
            assert_eq!(confirmation["system"]["action"], "title");
            for name in ["SystemModalShade", "DialogMessage"] {
                assert!(
                    confirmation["nodes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|node| {
                            node["name"] == name
                                && node["visible"] == true
                                && node["custom_paint"] == true
                        }),
                    "missing retained {name}"
                );
            }
            assert!(
                confirmation["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|node| { node["layer"] == "system_dialog" && node["name"] == "BtYes" })
            );
        }
        assert!(panel.system.cancel());
        game.close();
        menu.tick();

        #[cfg(feature = "agent")]
        {
            assert!(session.borrow().request_menu(1, false));
            menu.tick();
            assert!(session.borrow().request_portable_save());
            assert!(matches!(
                dispatch(AgentCommand::InspectUi),
                AgentResponse::Error(_)
            ));
            menu.tick();
            menu.render(ui.clone(), 0.);
            let standalone = inspect();
            assert_eq!(standalone["portable_save"], true);
            assert_eq!(standalone["field_save"], false);
            assert_eq!(standalone["system"]["mode"], "save");
            assert_eq!(standalone["system"]["page"], 0);
            assert_eq!(standalone["system"]["first_row"], 0);
            assert_eq!(standalone["system"]["selected_slot"], 1);
            let center = |snapshot: &serde_json::Value, layer: &str, name: &str| {
                let bounds = snapshot["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|node| node["layer"] == layer && node["name"] == name)
                    .unwrap()["bounds"]
                    .as_array()
                    .unwrap();
                let axis = |i: usize| {
                    (bounds[i].as_f64().unwrap() + bounds[i + 2].as_f64().unwrap() / 2.) as f32
                };
                (axis(0), axis(1))
            };
            let row = center(&standalone, "system", "SaveRow0");
            system_pointer(row, true);
            system_pointer(row, false);
            system_pointer(row, false);
            let portable = inspect();
            assert_eq!(portable["active_modal"], "System confirmation");
            assert_eq!(portable["system"]["target_slot"], 1);
            let yes = center(&portable, "system_dialog", "BtYes");
            system_pointer(yes, true);
            system_pointer(yes, false);
            assert_eq!(inspect()["system"]["operation"], "confirm");
            system_pointer(yes, false);
            let waiting = inspect();
            assert_eq!(waiting["active_modal"], "System operation pending");
            assert_eq!(waiting["system"]["operation"], "waiting");
            assert_eq!(waiting["system"]["action"], "save");
            assert_eq!(waiting["system"]["target_slot"], 1);
            assert!(session.borrow().take_system_action().is_some());
            session.borrow_mut().finish_system_action("Done.".into());
            menu.tick();
            system_pointer(yes, false);
            let feedback = inspect();
            assert_eq!(feedback["system"]["operation"], "feedback");
            assert_eq!(feedback["system"]["feedback"], "Done.");
            center(&feedback, "system_dialog", "BtOk");
            assert!(panel.system.cancel());
            game.close(); // returns to Items
            game.close();
            menu.tick();
            let locked = session.borrow().state().player_locked();
            {
                let mut session = session.borrow_mut();
                session.state_mut().set_player_locked(false);
                session.advance_menu_input_frame();
                session.advance_menu_input_frame();
                assert!(session.request_field_save());
            }
            assert!(matches!(
                dispatch(AgentCommand::InspectUi),
                AgentResponse::Error(_)
            ));
            menu.tick();
            menu.render(ui.clone(), 0.);
            let field = inspect();
            assert_eq!(field["field_save"], true);
            assert_eq!(field["portable_save"], false);
            assert_eq!(field["system"]["mode"], "save");
            assert!(
                field["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|node| node["layer"] == "system")
            );
            game.close();
            session.borrow_mut().state_mut().set_player_locked(locked);
            menu.tick();
        }

        {
            let (fitted, scale) = Rect::viewport(&ui).fit(800., 600.);
            for (tab, name) in [(1, "PropertyList"), (2, "List")] {
                assert!(session.borrow().request_menu(tab, false));
                menu.tick();
                let list = panel.art(tab as usize).rect(name);
                *recording.mouse_pos.borrow_mut() = (
                    fitted.x + (list.x + 30.) * scale,
                    fitted.y + (list.y + 38.) * scale,
                );
                menu.render(ui.clone(), 0.);
                let (row0, row1) = {
                    let state = panel.state.borrow();
                    assert_eq!(state.hovered, 0);
                    (panel.row(&state, tab, 0), panel.row(&state, tab, 1))
                };
                assert!(row0 > 0 && row1 > 0 && row0 != row1);
                input.borrow().tap(Key::Down);
                menu.tick();
                input.borrow().end_frame();
                assert_eq!(panel.state.borrow().hovered, 1);
                for _ in 0..2 {
                    recording.calls.borrow_mut().clear();
                    menu.render(ui.clone(), 0.);
                    let row_x = fitted.x + (list.x + 2.) * scale;
                    let row_y = fitted.y + (list.y + 57.) * scale;
                    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
                    assert!(
                        recording.calls.borrow().iter().any(|call| matches!(
                            call, UiCall::ImageRect { x0, y0, x1, y1, .. }
                                if near(*x0, row_x) && near(*y0, row_y)
                                    && near(*x1 - *x0, (list.w - 34.) * scale)
                                    && near(*y1 - *y0, 27. * scale)
                        )),
                        "stationary pointer stole the visible keyboard hover"
                    );
                    #[cfg(feature = "agent")]
                    {
                        let frame = inspect();
                        assert_eq!(frame["browsed_row"], 1);
                        assert_eq!(frame["details_item"], row1);
                        assert!(frame["nodes"].as_array().unwrap().iter().any(|node| {
                            node["layer"] == "details"
                                && node["name"] == "InventoryDescription"
                                && node["visible"] == true
                                && node["custom_paint"] == true
                        }));
                        let row = frame["nodes"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|node| node["layer"] == "rows" && node["row_index"] == 1)
                            .unwrap();
                        let bounds = row["bounds"].as_array().unwrap();
                        let actual = |i: usize| bounds[i].as_f64().unwrap() as f32;
                        assert_eq!(row["binding_key"], row1);
                        assert!(near(actual(0), row_x));
                        assert!(near(actual(1) + 2. * scale, row_y));
                        assert!(near(actual(2), (list.w - 34.) * scale));
                        assert!(near(actual(3), 27. * scale));
                    }
                }

                recording.calls.borrow_mut().clear();
                recording.set_mouse_down(true);
                menu.render(ui.clone(), 0.);
                assert!(!panel.actions.active());
                assert_eq!(panel.state.borrow().marked, row0);
                {
                    let calls = recording.calls.borrow();
                    let find = |predicate: &dyn Fn(&UiCall) -> bool| {
                        calls.iter().position(predicate).unwrap()
                    };
                    let near = |actual: f32, expected: f32| (actual - expected).abs() < 0.01;
                    let brush = |row: i32| {
                        find(&|call| {
                            matches!(call, UiCall::ImageRect { x0, y0, y1, .. }
                                if near(*x0, fitted.x + (list.x + 2.) * scale)
                                    && near(*y0, fitted.y + (list.y + 30. + row as f32 * 27.) * scale)
                                    && near(*y1 - *y0, 27. * scale))
                        })
                    };
                    let text = |id, row: i32| {
                        let name = game.item_name(id).to_owned();
                        find(&|call| {
                            matches!(call, UiCall::TextAt { s, y, .. } if s == &name
                                && near(*y, fitted.y + (list.y + 36. + row as f32 * 27.) * scale))
                        })
                    };
                    let track = find(&|call| {
                        matches!(call, UiCall::ImageRect { x0, y0, y1, .. }
                            if near(*x0, fitted.x + (list.x + list.w - 32.) * scale)
                                && near(*y0, fitted.y + (list.y + 24.) * scale)
                                && near(*y1 - *y0, (list.h - 47.) * scale))
                    });
                    assert!(brush(0) < text(row0, 0));
                    assert!(text(row0, 0) < brush(1));
                    assert!(brush(1) < text(row1, 1));
                    assert!(text(row1, 1) < track);
                }
                recording.set_mouse_down(false);
                menu.render(ui.clone(), 0.);
                assert!(panel.actions.active());
                assert_eq!(panel.actions.item(), row1);
                assert_eq!(panel.state.borrow().hovered, 1);
                assert!(panel.actions.cancel());
                assert_eq!((game.item_quantity(row0), game.item_quantity(row1)), (1, 1));
            }
        }

        assert!(session.borrow().request_menu(1, false));
        menu.tick();
        let (fitted, scale) = Rect::viewport(&ui).fit(800., 600.);
        let list = panel.art(1).rect("PropertyList");
        let move_pointer = |x, y| {
            *recording.mouse_pos.borrow_mut() = (fitted.x + x * scale, fitted.y + y * scale);
        };
        let row_x = list.x + 30.;
        let row_y = list.y + 38.;
        let role = panel.state.borrow().role;
        let medicine = catalog
            .properties
            .values()
            .filter(|item| {
                item.category == 0
                    && item.target == 1
                    && item.usable_in_menu
                    && item.usable_by[role as usize]
                    && game.item_quantity(item.id) == 0
                    && catalog
                        .recovery_effects(item.skill_id)
                        .is_some_and(|effects| {
                            !effects.is_empty() && effects.iter().all(|effect| effect.hp)
                        })
            })
            .map(|item| item.id)
            .min()
            .expect("stock single-target HP medicine");
        session
            .borrow_mut()
            .state_mut()
            .add_property(medicine, 1, &catalog)
            .unwrap();
        let medicine_row = (0..game.inventory_count(1, -1))
            .find(|&index| panel.row(&panel.state.borrow(), 1, index) == medicine)
            .unwrap();
        let use_medicine = || {
            move_pointer(row_x, row_y + medicine_row as f32 * 27.);
            menu.render(ui.clone(), 0.);
            assert_eq!(panel.state.borrow().hovered, medicine_row);
            input.borrow().tap(Key::Space);
            menu.tick();
            input.borrow().end_frame();
        };
        let max_hp = game.member_value(role, 2);
        let set_hp = |hp| {
            session
                .borrow_mut()
                .state_mut()
                .player_mut(role as usize)
                .hp = hp
        };
        set_hp(max_hp);
        use_medicine();
        assert_eq!(
            game.item_quantity(medicine),
            1,
            "full HP must not spend medicine"
        );
        set_hp(1);
        assert!(
            game.can_use(role, medicine),
            "injured role must be eligible"
        );
        use_medicine();
        assert!(game.member_value(role, 1) > 1);
        assert_eq!(game.item_quantity(medicine), 0);
        set_hp(max_hp);

        move_pointer(row_x, row_y);
        menu.render(ui.clone(), 0.);
        let previous = panel.row(&panel.state.borrow(), 1, 0);
        recording.set_mouse_down(true);
        menu.render(ui.clone(), 0.);
        let added = catalog
            .properties
            .iter()
            .find_map(|(&id, item)| {
                (id > 0
                    && id != 3067
                    && item.droppable
                    && item.category != 4
                    && game.item_quantity(id) == 0)
                    .then_some(id)
            })
            .unwrap();
        session
            .borrow_mut()
            .state_mut()
            .add_property(added, 1, &catalog)
            .unwrap();
        assert_ne!(previous, added);
        assert_eq!(panel.row(&panel.state.borrow(), 1, 0), added);
        recording.set_mouse_down(false);
        menu.render(ui.clone(), 0.);
        assert!(
            !panel.actions.active(),
            "a rebound row cannot open the item popup"
        );

        recording.set_mouse_down(true);
        menu.render(ui.clone(), 0.);
        recording.calls.borrow_mut().clear();
        recording.set_mouse_down(false);
        menu.render(ui.clone(), 0.);
        assert!(panel.actions.active());
        assert_eq!(panel.actions.item(), added);
        #[cfg(feature = "agent")]
        {
            let frame = inspect();
            assert_eq!(frame["active_modal"], "Item action popup");
            assert_eq!(frame["painted_modal"], frame["active_modal"]);
        }
        if panel.inventory_list.borrow().overlay_enabled() {
            let calls = recording.calls.borrow();
            let text_index = |text: &str| {
                calls
                    .iter()
                    .rposition(|call| {
                        matches!(
                            call, UiCall::TextAt { s, .. } if s == text
                        )
                    })
                    .unwrap_or_else(|| panic!("missing inspector text {text}"))
            };
            let click = text_index(&format!("row click node=1 key=Some({added})"));
            assert!(click < text_index("modal: Item action popup"));
            text_index("Active modal: Item action popup");
            text_index(&format!("Details: item={added} (custom paint)"));
        }

        let click = |x, y| {
            move_pointer(x, y);
            recording.set_mouse_down(true);
            menu.render(ui.clone(), 0.);
            recording.set_mouse_down(false);
            menu.render(ui.clone(), 0.);
        };
        #[cfg(feature = "agent")]
        {
            let popup = inspect();
            let discard = popup["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["layer"] == "popup" && node["name"] == "Discard")
                .unwrap();
            let bounds = discard["bounds"].as_array().unwrap();
            let coordinate = |i: usize| {
                (bounds[i].as_f64().unwrap() + bounds[i + 2].as_f64().unwrap() * 0.5) as f32
            };
            panel.help.open(3);
            *recording.mouse_pos.borrow_mut() = (coordinate(0), coordinate(1));
            recording.set_mouse_down(true);
            menu.render(ui.clone(), 0.);
            let covered = inspect();
            assert_eq!(covered["active_modal"], "Help");
            assert_eq!(covered["painted_modal"], "Item action popup");
            let nodes = covered["nodes"].as_array().unwrap();
            let popup = nodes
                .iter()
                .position(|node| node["layer"] == "popup")
                .unwrap();
            let help = nodes
                .iter()
                .position(|node| node["layer"] == "help")
                .unwrap();
            assert!(popup < help);
            assert!(
                nodes
                    .iter()
                    .filter(|node| node["layer"] == "popup")
                    .all(|node| { node["hovered"] == false && node["captured"] == false })
            );
            recording.set_mouse_down(false);
            menu.render(ui.clone(), 0.);
            assert_eq!(
                panel.actions.mode(),
                0,
                "Help owns the release above the popup"
            );
            panel.help.close();
            menu.render(ui.clone(), 0.);
            assert_eq!(inspect()["active_modal"], "Item action popup");
        }
        let dialogs =
            MenuDialogs::from_layout(load("/gamedata/ui/layouts/CommonDialog.xml").unwrap())
                .unwrap();
        let answer = |name| {
            let rect = dialogs.button_rect(name, [263.5, 230.], 1.).unwrap();
            click(rect.x + rect.width * 0.5, rect.y + rect.height * 0.5);
        };
        let discard = || click(row_x + 25., row_y + 40.);
        discard();
        assert_eq!(panel.actions.mode(), 2);
        if panel.inventory_list.borrow().overlay_enabled() {
            let yes = dialogs.button_rect("BtYes", [263.5, 230.], 1.).unwrap();
            recording.calls.borrow_mut().clear();
            move_pointer(yes.x + yes.width * 0.5, yes.y + yes.height * 0.5);
            recording.set_mouse_down(true);
            menu.render(ui.clone(), 0.);
            assert!(recording.calls.borrow().iter().any(|call| matches!(
                call,
                UiCall::TextAt { s, .. } if s.starts_with("BtYes VEHC")
            )));
            assert_eq!(game.item_quantity(added), 1);
            move_pointer(0., 0.);
            recording.set_mouse_down(false);
            menu.render(ui.clone(), 0.);
        }
        answer("BtNo");
        assert_eq!(panel.actions.mode(), 0);
        assert_eq!(game.item_quantity(added), 1);
        discard();
        answer("BtYes");
        assert!(!panel.actions.active());
        assert_eq!(game.item_quantity(added), 0);
        #[cfg(feature = "agent")]
        {
            let frame = inspect();
            assert_eq!(frame["active_modal"], "Discard confirmation");
            assert_eq!(frame["painted_modal"], frame["active_modal"]);
            assert_eq!(frame["details_item"], added);
        }
        menu.render(ui.clone(), 0.);
        #[cfg(feature = "agent")]
        assert!(inspect()["active_modal"].is_null());
        assert_eq!(panel.row(&panel.state.borrow(), 1, 0), previous);

        let center = |tab, name| {
            let r = match tab {
                4 => panel.toolbar.borrow().art(ToolbarLayer::Tabs).rect(name),
                5 => panel.toolbar.borrow().art(ToolbarLayer::Frame).rect(name),
                6 => panel.toolbar.borrow().art(ToolbarLayer::Info).rect(name),
                _ => panel.art(tab).rect(name),
            };
            assert!(r.w > 0. && r.h > 0., "{name} has no hit rectangle");
            (r.x + r.w * 0.5, r.y + r.h * 0.5)
        };
        let (filter_x, filter_y) = center(1, "PropCure");
        for (index, name) in [(6, "btnHelp"), (1, "PropCure")] {
            let layout = if index == 6 {
                panel.toolbar.borrow().art(ToolbarLayer::Info).0.clone()
            } else {
                panel.art(index).0
            }
            .unwrap();
            let draw = (0..layout.draw_count())
                .find(|&i| layout.window_name(layout.draw_window_id(i)) == name)
                .unwrap();
            let record_art = || {
                recording.calls.borrow_mut().clear();
                menu.render(ui.clone(), 0.);
                let near = |a: f32, b: f32| (a - b).abs() < 0.01;
                let expected_x = fitted.x + layout.draw_x(draw) * scale;
                let expected_y = fitted.y + layout.draw_y(draw) * scale;
                let sprites: Vec<_> = recording
                    .calls
                    .borrow()
                    .iter()
                    .filter(|call| {
                        matches!(
                            call, UiCall::ImageRect { x0, y0, x1, y1, .. }
                                if near(*x0, expected_x) && near(*y0, expected_y)
                                    && near(*x1 - *x0, layout.draw_w(draw) * scale)
                                    && near(*y1 - *y0, layout.draw_h(draw) * scale)
                        )
                    })
                    .cloned()
                    .collect();
                assert!(!sprites.is_empty(), "missing {name} artwork");
                sprites
            };
            let (x, y) = center(index, name);
            let check_hover = |expected| {
                if panel.inventory_list.borrow().overlay_enabled() {
                    let flags = if expected { "VEH--" } else { "VE---" };
                    let prefix = format!("{name} {flags} key=");
                    assert!(recording.calls.borrow().iter().any(|call| matches!(
                        call, UiCall::TextAt { s, .. } if s.starts_with(&prefix)
                    )));
                }
            };
            move_pointer(row_x, row_y);
            let idle = record_art();
            recording.set_mouse_down(true);
            menu.render(ui.clone(), 0.);
            move_pointer(x, y);
            assert_eq!(record_art(), idle, "a row drag must not light up {name}");
            check_hover(false);
            #[cfg(feature = "agent")]
            {
                let frame = inspect();
                let node = frame["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|node| node["name"] == name)
                    .unwrap();
                assert_eq!(node["hovered"], false);
                assert_eq!(node["captured"], false);
                assert!(
                    frame["nodes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|node| node["layer"] == "rows" && node["captured"] == true)
                );
            }
            recording.set_mouse_down(false);
            assert_eq!(record_art(), idle, "the release still belongs to the row");
            assert!(!panel.actions.active() && !panel.help.active());
            assert_ne!(
                record_art(),
                idle,
                "ordinary pointer hover must light up {name}"
            );
            check_hover(true);

            click(row_x, row_y);
            assert!(panel.actions.active());
            move_pointer(x, y);
            assert_eq!(
                record_art(),
                idle,
                "the popup must suppress {name} hover art"
            );
            check_hover(false);
            #[cfg(feature = "agent")]
            {
                let frame = inspect();
                assert_eq!(frame["painted_modal"], "Item action popup");
                assert!(
                    frame["nodes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|node| matches!(
                            node["layer"].as_str(),
                            Some("toolbar" | "controls" | "rows")
                        ))
                        .all(|node| node["hovered"] == false && node["captured"] == false)
                );
            }
            assert!(panel.actions.cancel());
        }
        move_pointer(row_x, row_y);
        recording.set_mouse_down(true);
        menu.render(ui.clone(), 0.);
        move_pointer(filter_x, filter_y);
        recording.set_mouse_down(false);
        menu.render(ui.clone(), 0.);
        assert_eq!(panel.state.borrow().category, -1);
        assert!(!panel.actions.active());
        #[cfg(feature = "agent")]
        let before_filter = inspect();
        #[cfg(feature = "agent")]
        {
            let nodes = before_filter["nodes"].as_array().unwrap();
            assert!(
                toolbar_order(&before_filter, "ToolbarTabs")
                    < toolbar_order(&before_filter, "ToolbarLabels")
            );
            let title = nodes
                .iter()
                .find(|node| node["layer"] == "inventory_category")
                .unwrap();
            assert_eq!(title["name"], "InventoryCategoryTitle");
            assert_eq!(title["paint_order"], 0);
            for layer in ["controls", "rows"] {
                let mut controls = nodes
                    .iter()
                    .filter(|node| node["layer"] == layer)
                    .peekable();
                assert!(controls.peek().is_some());
                assert!(controls.all(|node| node["paint_order"].is_null()));
            }
            let shade = nodes
                .iter()
                .find(|node| node["layer"] == "menu_shade")
                .unwrap();
            assert_eq!(
                shade["bounds"],
                serde_json::json!([0., 0., f64::from(width), f64::from(height)])
            );
            let body = nodes
                .iter()
                .find(|node| node["layer"] == "list" && node["name"] == "InventoryListContent")
                .unwrap();
            assert_eq!(body["custom_paint"], true);
            assert!(body["paint_order"].is_number());
            for (bound, clip) in body["bounds"]
                .as_array()
                .unwrap()
                .iter()
                .zip(before_filter["paint_clip"].as_array().unwrap())
            {
                assert!((bound.as_f64().unwrap() - clip.as_f64().unwrap()).abs() < 0.01);
            }
            assert!(
                nodes
                    .iter()
                    .any(|node| node["layer"] == "rows" && node["parent"] == body["id"])
            );
        }
        click(filter_x, filter_y);
        assert_eq!(panel.state.borrow().category, 0);
        assert_eq!(panel.state.borrow().scroll, 0.);
        let filtered = panel.row(&panel.state.borrow(), 1, 0);
        assert_eq!(catalog.properties[&filtered].category, 0);
        #[cfg(feature = "agent")]
        {
            let frame = inspect();
            let row_keys = |frame: &serde_json::Value| {
                frame["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|node| node["layer"] == "rows")
                    .map(|node| node["binding_key"].as_u64())
                    .collect::<Vec<_>>()
            };
            assert_eq!(row_keys(&frame), row_keys(&before_filter));
            assert!(
                frame["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|node| { node["name"] == "NewProp" && node["selected"] == true })
            );
            menu.render(ui.clone(), 0.);
            assert!(
                inspect()["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|node| { node["name"] == "PropCure" && node["selected"] == true })
            );
        }

        for item in catalog
            .properties
            .values()
            .filter(|item| item.category == 0 && game.item_quantity(item.id) == 0)
            .take(12)
        {
            session
                .borrow_mut()
                .state_mut()
                .add_property(item.id, 1, &catalog)
                .unwrap();
        }
        let layout = super::super::inventory_layout::InventoryListLayout::new(list);
        let (authored_hit, down_arrow) = (layout.activation, layout.down);
        let frame_x = list.x + 1.;
        let left = list.x + 3.;
        let first_visible_y = authored_hit.y + 1.;
        move_pointer(left, first_visible_y);
        recording.set_mouse_wheel(-0.5);
        menu.render(ui.clone(), 0.);
        recording.set_mouse_wheel(0.);
        let fraction = panel.state.borrow().scroll;
        assert!((fraction - authored_hit.h * 0.05).abs() < 0.001);
        assert!(fraction > 1. && fraction < 26.);
        assert_eq!(panel.state.borrow().first, 0);
        let top = panel.row(&panel.state.borrow(), 1, 0);
        click(left, authored_hit.y - 1.);
        assert!(
            !panel.actions.active(),
            "the clipped part of the row is not clickable"
        );
        click(frame_x, first_visible_y + 27.);
        assert_eq!(panel.state.borrow().hovered, 1);
        assert!(
            !panel.actions.active(),
            "the native left frame allows hover but not popup clicks"
        );
        click(left, first_visible_y);
        assert_eq!(panel.actions.item(), top);
        assert!(panel.actions.cancel());

        recording.set_mouse_down(true);
        menu.render(ui.clone(), 0.);
        recording.set_mouse_wheel(-2.);
        recording.set_mouse_down(false);
        recording.calls.borrow_mut().clear();
        menu.render(ui.clone(), 0.);
        recording.set_mouse_wheel(0.);
        assert!(panel.state.borrow().first > 0);
        assert!(
            !panel.actions.active(),
            "wheel rebinding cancels the row release"
        );
        let state = panel.state.borrow();
        let first = state.first;
        let replacement = game.item_name(panel.row(&state, 1, first));
        let replacement_y = fitted.y + (list.y + 36. + first as f32 * 27. - state.scroll) * scale;
        drop(state);
        assert!(
            recording.calls.borrow().iter().any(|call| matches!(
                call, UiCall::TextAt { x, y, s, .. }
                    if s == replacement && *x >= fitted.x + authored_hit.x * scale
                        && *x < fitted.x + (authored_hit.x + authored_hit.w) * scale
                        && (*y - replacement_y).abs() < 0.01
            )),
            "the newly bound item must be painted in the first visible row"
        );
        #[cfg(feature = "agent")]
        {
            let frame = inspect();
            assert!(frame["painted_modal"].is_null());
            assert!(
                frame["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|node| node["layer"] == "rows")
                    .all(|node| node["captured"] == false && node["binding_key"] != top)
            );
        }

        move_pointer(left, authored_hit.y - 1.);
        menu.render(ui.clone(), 0.);
        recording.calls.borrow_mut().clear();
        move_pointer(left, first_visible_y);
        menu.render(ui.clone(), 0.);
        let first = panel.state.borrow().first;
        assert_eq!(panel.state.borrow().hovered, first);
        let hovered = panel.row(&panel.state.borrow(), 1, first);
        let description = game.item_description(hovered);
        let desc = panel.art(1).rect("PropertyDescription");
        assert!(recording.calls.borrow().iter().any(|call| matches!(
            call, UiCall::TextAt { x, y, s, .. }
                if (*x - (fitted.x + desc.x * scale)).abs() < 0.01
                    && (*y - (fitted.y + desc.y * scale)).abs() < 0.01
                    && !s.is_empty() && description.starts_with(s.as_str())
        )));

        let offset = panel.state.borrow().scroll;
        let arrow = [
            down_arrow.x + down_arrow.w * 0.5,
            down_arrow.y + down_arrow.h * 0.5,
        ];
        move_pointer(arrow[0], arrow[1]);
        recording.set_mouse_down(true);
        menu.render(ui.clone(), 0.);
        assert_eq!(panel.state.borrow().scroll, offset);
        move_pointer(left, first_visible_y);
        recording.set_mouse_down(false);
        menu.render(ui.clone(), 0.);
        assert_eq!(panel.state.borrow().scroll, offset);
        assert!(
            !panel.actions.active(),
            "a scrollbar release cannot activate a row"
        );
        click(arrow[0], arrow[1]);
        assert!((panel.state.borrow().scroll - offset - authored_hit.h * 0.1).abs() < 0.001);
        assert!(!panel.actions.active());

        let offset = panel.state.borrow().scroll;
        let (help_x, help_y) = center(6, "btnHelp");
        move_pointer(help_x, help_y);
        recording.set_mouse_down(true);
        menu.render(ui.clone(), 0.);
        move_pointer(left, first_visible_y);
        recording.set_mouse_wheel(-0.5);
        menu.render(ui.clone(), 0.);
        recording.set_mouse_wheel(0.);
        recording.set_mouse_down(false);
        menu.render(ui.clone(), 0.);
        assert_eq!(panel.state.borrow().scroll, offset);
        assert!(!panel.actions.active() && !panel.help.active());

        #[cfg(feature = "agent")]
        {
            use radiance::ui::UiInspectionSpace;

            let composed = || {
                game.inner::<Pal4MenuState>()
                    .ui_inspection
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .frame()
                    .unwrap()
                    .clone()
            };
            let inventory = composed();
            let rows = inventory
                .layers
                .iter()
                .find(|layer| layer.name == "rows")
                .unwrap();
            click(help_x, help_y);
            let snapshot = composed();
            let help = snapshot.layers.last().unwrap();
            assert_eq!(help.name, "help");
            assert!(help.modal);
            let row = rows
                .trees
                .iter()
                .flat_map(|tree| &tree.nodes)
                .find(|node| node.binding_key.is_some() && node.hit_bounds.is_some())
                .expect("populated inventory has a visible row");
            assert_eq!(row.hit_bounds, Some(row.bounds));
            let point = [
                row.bounds.x + row.bounds.width * 0.5,
                row.bounds.y + row.bounds.height * 0.5,
            ];
            let picked = inventory.pick(point, UiInspectionSpace::Screen).unwrap();
            assert!(inventory.layers.iter().any(|layer| {
                layer.id == picked.layer && matches!(layer.name.as_str(), "rows" | "list")
            }));
            assert!(
                snapshot
                    .pick(point, UiInspectionSpace::Screen)
                    .is_none_or(|picked| picked.layer == help.id)
            );

            let wire = inspect();
            assert_eq!(wire["active_modal"], "Help");
            let nodes = wire["nodes"].as_array().unwrap();
            let last_help = nodes
                .iter()
                .rposition(|node| node["layer"] == "help")
                .unwrap();
            let first_row = nodes
                .iter()
                .position(|node| node["layer"] == "rows")
                .unwrap();
            assert!(
                last_help < first_row,
                "legacy JSON still reports inventory last"
            );
            panel.help.close();
        }

        let original_help = panel.toolbar.borrow_mut().replace_help_bounds(UiRect::new(
            left,
            first_visible_y,
            12.,
            12.,
        ));
        click(left + 1., first_visible_y + 1.);
        assert!(panel.help.active());
        assert!(
            !panel.actions.active(),
            "an overlapping toolbar target owns the whole click"
        );
        panel.help.close();
        panel
            .toolbar
            .borrow_mut()
            .replace_help_bounds(original_help);

        click(filter_x, filter_y);
        assert_eq!(panel.state.borrow().scroll, 0.);
        let thumb_art = |offset| {
            let thumb = layout.scrollbar(game.inventory_count(1, 0), offset).thumb;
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
                    } if near(*x0, fitted.x + thumb.x * scale)
                        && near(*y0, fitted.y + thumb.y * scale)
                        && near(*x1 - *x0, thumb.w * scale)
                        && near(*y1 - *y0, 2. * scale) =>
                    {
                        Some([*u0, *v0, *u1, *v1])
                    }
                    _ => None,
                })
                .expect("missing scrollbar thumb cap artwork")
        };
        move_pointer(arrow[0], list.y + 29.);
        recording.set_mouse_down(true);
        recording.calls.borrow_mut().clear();
        menu.render(ui.clone(), 0.);
        let held_art = thumb_art(0.);
        move_pointer(left, first_visible_y + 65.);
        recording.calls.borrow_mut().clear();
        menu.render(ui.clone(), 0.);
        let dragged = panel.state.borrow().scroll;
        assert!(
            dragged > 0.,
            "the thumb still owns the gesture outside the track"
        );
        assert_eq!(
            thumb_art(dragged),
            held_art,
            "the moved thumb must still look held"
        );
        #[cfg(feature = "agent")]
        assert_eq!(inspect()["scrollbar_captured"], true);
        assert_eq!(panel.state.borrow().marked, 0);
        recording.set_mouse_down(false);
        recording.calls.borrow_mut().clear();
        menu.render(ui.clone(), 0.);
        assert_eq!(panel.state.borrow().scroll, dragged);
        assert_ne!(
            thumb_art(dragged),
            held_art,
            "release must restore idle thumb art"
        );
        #[cfg(feature = "agent")]
        assert_eq!(inspect()["scrollbar_captured"], false);
        assert!(!panel.actions.active());

        let hat = catalog
            .equipment
            .values()
            .find(|item| item.kind == EquipmentType::Head)
            .unwrap()
            .id;
        let weapon = catalog
            .equipment
            .values()
            .find(|item| item.kind == EquipmentType::Zither)
            .unwrap()
            .id;
        {
            let mut session = session.borrow_mut();
            for role in 0..4 {
                session
                    .state_mut()
                    .set_in_team(role, role == 0 || role == 2);
            }
            session
                .state_mut()
                .add_player_equip(2, hat, &catalog)
                .unwrap();
            session
                .state_mut()
                .add_player_equip(2, weapon, &catalog)
                .unwrap();
            assert!(session.request_menu(2, false));
        }
        menu.tick();
        menu.render(ui.clone(), 0.);
        assert_eq!(panel.state.borrow().role, 0);
        let (right_x, right_y) = center(2, "BtnRightArrow");
        #[cfg(feature = "agent")]
        let stock_equipment = inspect();
        let [dx, dy] = [32., 48.];
        panel.equipment_panel.set(EquipmentPanel {
            offset: [dx, dy],
            ..EquipmentPanel::default()
        });
        #[cfg(feature = "agent")]
        {
            let [dx_px, dy_px] = [dx * scale, dy * scale];
            move_pointer(right_x, right_y);
            menu.render(ui.clone(), 0.);
            let translated = inspect();
            let node = |snapshot: &serde_json::Value, layer, name| {
                snapshot["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|node| node["layer"] == layer && node["name"] == name)
                    .unwrap()
                    .clone()
            };
            for (layer, name) in [
                ("controls", "BtnRightArrow"),
                ("list", "InventoryListContent"),
                ("list", "InventoryListScrollbar"),
                ("equipment_role", "EquipmentRoleName"),
                ("equipment_stats", "EquipmentLevel"),
                ("toolbar", "Equipment"),
            ] {
                let before = node(&stock_equipment, layer, name);
                let after = node(&translated, layer, name);
                let shift = if layer == "toolbar" {
                    [0.; 4]
                } else {
                    [dx_px, dy_px, 0., 0.]
                };
                for (i, delta) in shift.into_iter().enumerate() {
                    let observed = after["bounds"][i].as_f64().unwrap()
                        - before["bounds"][i].as_f64().unwrap();
                    assert!(
                        (observed - f64::from(delta)).abs() < 0.01,
                        "{layer}/{name} component {i}"
                    );
                }
            }
            assert_eq!(
                node(&translated, "controls", "BtnRightArrow")["hovered"],
                false
            );
        }
        #[cfg(feature = "agent")]
        let slot_state = || {
            inspect()["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["name"] == "ImageRoleEquip4")
                .unwrap()["enabled"]
                .as_bool()
                .unwrap()
        };
        click(right_x + dx, right_y + dy);
        assert_eq!(panel.state.borrow().role, 2);
        panel.state.borrow_mut().detail = hat;
        menu.render(ui.clone(), 0.);
        #[cfg(feature = "agent")]
        assert!(
            inspect()["nodes"].as_array().unwrap().iter().any(|node| {
                node["layer"] == "details" && node["name"] == "InventoryDescription"
            })
        );
        let selection = panel.state.borrow().selected;
        panel.equipment_panel.set(EquipmentPanel {
            list_enabled: false,
            details_visible: false,
            ..EquipmentPanel::default()
        });
        input.borrow().tap(Key::Down);
        menu.tick();
        input.borrow().end_frame();
        assert_eq!(panel.state.borrow().selected, selection);
        menu.render(ui.clone(), 0.);
        #[cfg(feature = "agent")]
        {
            let snapshot = inspect();
            let nodes = snapshot["nodes"].as_array().unwrap();
            for name in [
                "InventoryListHeader",
                "InventoryListContent",
                "InventoryListScrollbar",
            ] {
                let region = nodes
                    .iter()
                    .find(|node| node["layer"] == "list" && node["name"] == name)
                    .unwrap();
                assert_eq!(region["visible"], true, "{name}");
                assert_eq!(region["enabled"], false, "{name}");
            }
            assert!(snapshot["preview_item"].is_null());
            assert!(!nodes.iter().any(|node| {
                matches!(
                    node["layer"].as_str(),
                    Some("details" | "equipment_stats" | "preview")
                )
            }));
        }
        panel.equipment_panel.set(EquipmentPanel {
            visible: false,
            ..EquipmentPanel::default()
        });
        click(right_x, right_y);
        assert_eq!(panel.state.borrow().role, 2);
        #[cfg(feature = "agent")]
        {
            let snapshot = inspect();
            let nodes = snapshot["nodes"].as_array().unwrap();
            assert!(nodes.iter().any(|node| node["layer"] == "toolbar"));
            assert!(!nodes.iter().any(|node| matches!(
                node["layer"].as_str(),
                Some("list" | "controls" | "equipment_role" | "preview")
            )));
        }
        panel.equipment_panel.set(EquipmentPanel {
            list_enabled: false,
            details_visible: false,
            ..EquipmentPanel::default()
        });
        click(right_x, right_y);
        assert_ne!(panel.state.borrow().role, 2);
        let (left_x, left_y) = center(2, "BtnLeftArrow");
        click(left_x, left_y);
        assert_eq!(panel.state.borrow().role, 2);
        panel.equipment_panel.set(EquipmentPanel::default());
        #[cfg(feature = "agent")]
        {
            assert!(
                !slot_state(),
                "release still shows the previous role's slot"
            );
            menu.render(ui.clone(), 0.);
            assert!(slot_state());
            let frame = inspect();
            assert!(toolbar_order(&frame, "ToolbarLabels") < toolbar_order(&frame, "ToolbarTabs"));
            for (layer, name) in [
                ("equipment_role", "EquipmentRoleName"),
                ("equipment_stats", "EquipmentLevel"),
                ("equipment_stats", "StaticAttr1"),
            ] {
                assert!(
                    frame["nodes"].as_array().unwrap().iter().any(|node| {
                        node["layer"] == layer && node["name"] == name && node["visible"] == true
                    }),
                    "missing retained Equipment region {name}"
                );
            }
        }
        let (weapon_x, weapon_y) = center(2, "ImageRoleEquip1");
        click(weapon_x, weapon_y);
        assert_eq!(game.equipped_item(2, 0), weapon);
        assert!(!panel.actions.active());

        let (head_x, head_y) = center(2, "ImageRoleEquip4");
        let handle = || {
            session
                .borrow()
                .state()
                .player(2)
                .unwrap()
                .equipment_instances[1]
                .unwrap()
        };
        let old_copy = handle();
        {
            let mut state = panel.state.borrow_mut();
            state.focus = 1;
            state.highlight = 1;
        }
        move_pointer(head_x, head_y);
        recording.set_mouse_down(true);
        menu.render(ui.clone(), 0.);
        assert_eq!(panel.state.borrow().highlight, -1);
        assert_eq!(panel.state.borrow().focus, 1);
        if panel.inventory_list.borrow().overlay_enabled() {
            assert!(recording.calls.borrow().iter().any(|call| matches!(
                call,
                UiCall::TextAt { s, .. } if s.starts_with("ImageRoleEquip4 VEHC- key=Some(")
            )));
        }
        session
            .borrow_mut()
            .state_mut()
            .add_player_equip(2, hat, &catalog)
            .unwrap();
        let new_copy = handle();
        assert_ne!(old_copy, new_copy);
        recording.set_mouse_down(false);
        menu.render(ui.clone(), 0.);
        assert_eq!(handle(), new_copy);
        assert_eq!(panel.state.borrow().focus, 3);
        let before = game.item_quantity(hat);
        click(head_x, head_y);
        assert_eq!(game.equipped_item(2, 1), 0);
        assert_eq!(game.item_quantity(hat), before + 1);
        #[cfg(feature = "agent")]
        {
            assert!(slot_state(), "release still shows the equipped slot");
            menu.render(ui.clone(), 0.);
            assert!(!slot_state());
        }

        assert!(!game.tab_enabled(4));
        let (forge_x, forge_y) = center(4, "Forging");
        click(forge_x, forge_y);
        assert_eq!(game.active_tab(), 2);
        let (property_x, property_y) = center(4, "Property");
        click(property_x, property_y);
        assert_eq!(game.active_tab(), 1);
        menu.tick();
        menu.render(ui.clone(), 0.);

        let (help_x, help_y) = center(6, "btnHelp");
        let (close_x, close_y) = center(5, "btnClose");
        click(help_x, help_y);
        assert!(panel.help.active());
        panel.help.close();

        move_pointer(close_x, close_y);
        recording.set_mouse_down(true);
        menu.render(ui.clone(), 0.);
        input.borrow().tap(Key::Enter);
        menu.tick();
        input.borrow().end_frame();
        assert!(panel.actions.active());
        menu.render(ui.clone(), 0.);
        assert!(panel.actions.cancel());
        recording.set_mouse_down(false);
        menu.render(ui.clone(), 0.);
        assert_eq!(game.active_tab(), 1);
        click(close_x, close_y);
        assert_eq!(game.active_tab(), -1);

        assert!(game.open(2));
        menu.tick();
        let panel_options = EquipmentPanel {
            offset: [18., 23.],
            ..EquipmentPanel::default()
        };
        let frame = MenuFrameContext::from_viewport(&ui, false, false, 0.)
            .unwrap()
            .with_pointer(UiPointer::disabled())
            .translated_panel(panel_options.offset);
        let prepared = {
            let mut state = panel.state.borrow_mut();
            state.detail = hat;
            let mut controls = panel.inventory_controls.borrow_mut();
            let input_frame = controls.update(
                &ui,
                frame.pointer,
                &game,
                state.category,
                Some(EquipmentControlsState {
                    role: state.role,
                    header: state.header,
                    focused_slot: -1,
                }),
                false,
            );
            let artwork = panel.shell.inner::<Pal4MenuShell>().prepare_retained_art(
                frame,
                panel.layouts[2].as_ref().unwrap(),
                2,
                (controls.tree(true), &input_frame.frame),
            );
            drop(controls);
            let mut body = panel.prepare_items(frame, &mut state, 2, panel_options, None);
            assert!(
                body.details.as_ref().unwrap().preview.is_some(),
                "stock selection must reach preview preparation even without a renderer"
            );
            let hidden = panel.prepare_items(
                frame,
                &mut state,
                2,
                EquipmentPanel {
                    details_visible: false,
                    ..panel_options
                },
                None,
            );
            assert!(hidden.details.is_none());
            let Some(MenuPreview::Show { item, area }) = panel.inventory_preview.resolve(true, hat)
            else {
                panic!("stock Equipment preview area");
            };
            let mut gesture = super::super::menu_preview::PreviewGesture::default();
            let (resolved, _) = gesture.prepare(frame, item, area).unwrap();
            body.details.as_mut().unwrap().preview = Some(gesture.prepare_artwork(resolved, 12345));
            PreparedInventoryScreen {
                artwork: Some(artwork),
                body: Some(body),
            }
        };
        let replay = || {
            recording.calls.borrow_mut().clear();
            prepared.paint_artwork(&ui);
            prepared.paint_body(&ui, None);
            std::mem::take(&mut *recording.calls.borrow_mut())
        };
        let first = replay();
        assert!(
            first.iter().any(|call| matches!(
                call,
                UiCall::ImageRect {
                    texture_com_id: 12345,
                    ..
                }
            )),
            "prepared preview texture was not drawn"
        );
        drop(menu);
        drop(game);
        drop(session);
        assert_eq!(replay(), first);
    }
}
