use std::{cell::RefCell, rc::Rc};

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiEvent, UiLayeredPointer, UiNode, UiPointer, UiRect, UiTree},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use super::{
    comdef::{IPal4GameMenu, IPal4GameMenuImpl, IPal4MenuState},
    inventory_list::InventoryList,
    menu_shell::Pal4MenuShell,
    native_ui::{NativeLayout, Rect, Sprite},
    ui_action::ui_action,
};

mod inventory_controls;
use inventory_controls::{EquippedSlot, InventoryClick, InventoryControls};

const TABS: [&str; 7] = [
    "Role",
    "Property",
    "Equipment",
    "Magic",
    "Forging",
    "Task",
    "System",
];
const HELP: u32 = TABS.len() as u32;
const CLOSE: u32 = HELP + 1;
const PROPERTY: [&str; 6] = [
    "NewProp",
    "PropCure",
    "Attack",
    "Auxiliary",
    "PropMaterial",
    "PropScenario",
];
const EQUIPMENT: [&str; 6] = [
    "BtnEquipmentClass5",
    "BtnEquipmentClass0",
    "BtnEquipmentClass1",
    "BtnEquipmentClass2",
    "BtnEquipmentClass3",
    "BtnEquipmentClass4",
];
const SLOTS: [&str; 6] = [
    "ImageRoleEquip1",
    "ImageRoleEquip4",
    "ImageRoleEquip2",
    "ImageRoleEquip3",
    "ImageRoleEquip5",
    "ImageRoleEquip6",
];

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
    preview: i32,
    clock: f32,
    pointer: [f32; 2],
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
            preview: 0,
            clock: 0.,
            pointer: [-1., -1.],
            minimap: true,
        }
    }
}

pub(crate) struct Pal4GameMenu {
    game: ComRc<IPal4MenuState>,
    input: ComRc<IInputService>,
    layouts: [Option<ComRc<IUiLayoutHandle>>; 7],
    hud: ComRc<super::comdef::IPal4GameHud>,
    leap_hud: super::leap_hud::LeapHud,
    shell: ComRc<super::comdef::IPal4MenuShell>,
    system: ComRc<super::comdef::IPal4SystemMenu>,
    actions: ComRc<super::comdef::IPal4ItemActions>,
    magic: ComRc<super::comdef::IPal4MagicMenu>,
    forging: ComRc<super::comdef::IPal4ForgingMenu>,
    mission: ComRc<super::comdef::IPal4MissionMenu>,
    help: ComRc<super::comdef::IPal4HelpWindow>,
    titles: Vec<Sprite>,
    role_names: Vec<Sprite>,
    toolbar: RefCell<UiTree>,
    toolbar_pointer: RefCell<UiLayeredPointer>,
    inventory_controls: RefCell<InventoryControls>,
    inventory_list: RefCell<InventoryList>,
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
            layout("sysToolBar"),
            layout("frameToolbar"),
            layout("gameInfo"),
        ];
        let hud = game.create_game_hud();
        hud.install(layouts[3].clone());
        hud.install_minimap(layout("minimap"));
        hud.inner::<super::game_hud::Pal4GameHud>()
            .install_minimap_hint(layout("minimaphintWindow"));
        let leap_hud = super::leap_hud::LeapHud::new(
            &NativeLayout(layouts[3].clone()),
            NativeLayout(layout("JumpHintWindow")),
        );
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
        let titles = [
            "xinzenga",
            "huifu",
            "gongjiwupin",
            "fuzhuwuping",
            "cailiao",
            "juqing",
        ]
        .iter()
        .map(|image| properties.sprite("zi0", image))
        .collect();
        properties.image("PropertyClassImage", 0, "zi0", "wupin");
        equipment.image("PropertyClassImage", 0, "zi0", "zhuangbei");
        let role_names = ["yuntianhe", "hanlingsha", "liumengli", "murongziying"]
            .iter()
            .map(|image| equipment.sprite("zi0", image))
            .collect();
        let inventory_controls = InventoryControls::new(&properties, &equipment);
        let tabs = NativeLayout(layouts[4].clone());
        let toolbar = UiTree::from_roots(
            [
                hit_button(
                    HELP,
                    "btnHelp",
                    NativeLayout(layouts[6].clone()).rect("btnHelp"),
                ),
                hit_button(
                    CLOSE,
                    "btnClose",
                    NativeLayout(layouts[5].clone()).rect("btnClose"),
                ),
            ]
            .into_iter()
            .chain(
                TABS.into_iter()
                    .enumerate()
                    .map(|(i, name)| hit_button(i as u32, name, tabs.rect(name))),
            )
            .collect(),
        );
        ComRc::from_object(Self {
            game,
            input,
            layouts,
            hud,
            leap_hud,
            shell,
            system,
            actions,
            magic,
            forging,
            mission,
            help,
            titles,
            role_names,
            toolbar: RefCell::new(toolbar),
            toolbar_pointer: RefCell::default(),
            inventory_controls: RefCell::new(inventory_controls),
            inventory_list: RefCell::new(InventoryList::new()),
            state: RefCell::new(State::default()),
        })
    }

    fn art(&self, index: usize) -> NativeLayout {
        NativeLayout(self.layouts[index].clone())
    }

    fn reset_toolbar(&self) {
        self.toolbar.borrow_mut().reset_pointer();
        *self.toolbar_pointer.borrow_mut() = UiLayeredPointer::default();
    }

    fn route_toolbar(
        &self,
        ui: &ComRc<IUiHost>,
        pointer: UiPointer,
        tab: i32,
        blocked: bool,
    ) -> (UiPointer, Option<u32>) {
        if blocked {
            self.reset_toolbar();
            return (UiPointer::disabled(), None);
        }
        let mut toolbar = self.toolbar.borrow_mut();
        for node in toolbar.roots_mut() {
            node.enabled = match node.id {
                HELP => tab != 6,
                CLOSE => true,
                id => self.game.tab_enabled(id as i32),
            };
        }
        let (inventory_pointer, toolbar_pointer) = if matches!(tab, 1 | 2) {
            let over = toolbar
                .pointer_target([0.; 2], 1., pointer.x, pointer.y)
                .is_some();
            self.toolbar_pointer.borrow_mut().route(pointer, over)
        } else {
            (UiPointer::disabled(), pointer)
        };
        let (_, events) = toolbar.update_frame(ui, [0.; 2], [1.; 2], toolbar_pointer, None);
        let click = if toolbar_pointer.released {
            events.into_iter().find_map(|event| match event {
                UiEvent::Clicked { id, .. } => Some(id),
                _ => None,
            })
        } else {
            None
        };
        (inventory_pointer, click)
    }

    fn reset(&self, state: &mut State) {
        self.actions.reset();
        self.reset_toolbar();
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
        state.preview = 0;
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
            self.reset_toolbar();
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
                if state.detail > 0 {
                    state.preview = 0;
                }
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
            state.preview = 0;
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
        self.reset_toolbar();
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

    fn label(&self, ui: &ComRc<IUiHost>, name: &str, text: &str, ox: f32, oy: f32, scale: f32) {
        let art = self.art(6);
        let r = art.rect(name);
        if r.w <= 0. || r.h <= 0. {
            return;
        }
        let font = if art.property(name, "Font") == "systemBold" {
            0
        } else {
            1
        };
        let alignment = art.property(name, "HorzFormatting");
        let width = ui.text_width_native(font, 13., text);
        let offset = if alignment == "RightAligned" {
            (r.w - width).max(0.)
        } else if alignment == "HorzCentred" {
            ((r.w - width) / 2.).max(0.)
        } else {
            0.
        };
        let colors = [
            art.color(name, 0),
            art.color(name, 1),
            art.color(name, 2),
            art.color(name, 3),
        ];
        let paint_ui = ui.clone();
        let text = text.to_owned();
        ui.clip_rect(
            ox + r.x * scale,
            oy + r.y * scale,
            ox + (r.x + r.w) * scale,
            oy + (r.y + r.h) * scale,
            ui_action(move || {
                paint_ui.text_at_native(
                    font,
                    ox + (r.x + offset) * scale,
                    oy + r.y * scale,
                    13. * scale,
                    0.,
                    0.,
                    colors[0],
                    colors[1],
                    colors[2],
                    colors[3],
                    &text,
                )
            }),
        );
    }

    fn formatted(
        &self,
        ui: &ComRc<IUiHost>,
        art: &NativeLayout,
        name: &str,
        text: &str,
        spacing: f32,
        ox: f32,
        oy: f32,
        scale: f32,
    ) {
        let r = art.rect(name);
        if r.w <= 0. || r.h <= 0. {
            return;
        }
        let font = if art.property(name, "Font") == "systemBold" {
            0
        } else {
            1
        };
        let paint_ui = ui.clone();
        let text = text.to_owned();
        ui.clip_rect(
            ox + r.x * scale,
            oy + r.y * scale,
            ox + (r.x + r.w) * scale,
            oy + (r.y + r.h) * scale,
            ui_action(move || {
                paint_ui.text_at_native_sc(
                    font,
                    ox + r.x * scale,
                    oy + r.y * scale,
                    13. * scale,
                    r.w * scale,
                    spacing * scale,
                    0.,
                    0.,
                    0.,
                    1.,
                    &text,
                )
            }),
        );
    }

    fn preview(
        &self,
        ui: &ComRc<IUiHost>,
        state: &mut State,
        art: &NativeLayout,
        tab: i32,
        id: i32,
        x: f32,
        y: f32,
        press: bool,
        down: bool,
        ox: f32,
        oy: f32,
        scale: f32,
    ) {
        if id <= 0 {
            state.preview = 0;
            self.shell.reset_preview();
            return;
        }
        let label = art.rect("PropertyClassImage");
        let panel = art.rect(if tab == 1 {
            "PropertyWindow"
        } else {
            "PanelList"
        });
        let bottom = if tab == 1 {
            self.art(4).rect("Role").y
        } else {
            art.rect("touxiang").y
        };
        let area = Rect {
            x: label.x + label.w,
            y: 0.,
            w: panel.x - label.x - label.w,
            h: bottom,
        };
        if area.w <= 0. || area.h <= 0. {
            return;
        }
        state.preview = id;
        self.shell.preview(
            ui.clone(),
            id,
            ox,
            oy,
            scale,
            x,
            y,
            press,
            down,
            state.clock,
            area.x,
            area.y,
            area.w,
            area.h,
        );
    }

    fn paint_items(
        &self,
        ui: &ComRc<IUiHost>,
        state: &mut State,
        tab: i32,
        pointer: UiPointer,
        ox: f32,
        oy: f32,
        scale: f32,
    ) {
        let art = if tab == 1 { self.art(1) } else { self.art(2) };
        let equipment = (tab == 2).then(|| {
            let handles = self
                .game
                .inner::<super::menu_state::Pal4MenuState>()
                .equipped_handles(state.role);
            std::array::from_fn(|i| EquippedSlot {
                id: self.game.equipped_item(state.role, i as i32),
                handle: handles[i],
            })
        });
        let (list_pointer, controls_pointer, click) = self
            .inventory_controls
            .borrow_mut()
            .update(ui, pointer, equipment);
        if let Some(items) = equipment {
            for (i, (slot, item)) in SLOTS.iter().zip(items).enumerate() {
                if i == 0 || item.id <= 0 {
                    continue;
                }
                let r = art.rect(slot);
                if r.contains(controls_pointer.x, controls_pointer.y) {
                    if [controls_pointer.x, controls_pointer.y] != state.pointer {
                        state.highlight = -1;
                    }
                    if controls_pointer.released && state.focus >= 0 {
                        for index in 0..6 {
                            if self
                                .shell
                                .equipment_position(self.shell.equipment_control(index))
                                == i as i32
                            {
                                state.focus = index;
                            }
                        }
                    }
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
            }
            Some(InventoryClick::ChangeRole(direction)) => self.next_role(state, direction),
            Some(InventoryClick::Unequip(slot)) => self.unequip(state, slot),
            None => {}
        }
        if tab == 1 {
            if let Some(sprite) = self.titles.get((state.category + 1) as usize) {
                sprite.draw(ui, art.rect("PropertyText"), ox, oy, scale);
            }
        } else {
            if let Some(sprite) = self.role_names.get(state.role as usize) {
                if sprite.texture() != 0 {
                    sprite.draw(ui, art.rect("StaticRoleName"), ox, oy, scale);
                } else {
                    self.formatted(
                        ui,
                        &art,
                        "StaticRoleName",
                        self.game.member_name(state.role),
                        0.,
                        ox,
                        oy,
                        scale,
                    );
                }
            }
        }
        let list = art.rect(if tab == 1 { "PropertyList" } else { "List" });
        let portable = self.game.portable_save_active();
        let count = if portable {
            self.shell.saved_count()
        } else {
            self.game.inventory_count(tab, state.category)
        };
        let update = self.inventory_list.borrow_mut().update(
            ui,
            list,
            list_pointer,
            tab,
            count,
            state.first,
            state.scroll,
            portable,
            [list_pointer.x, list_pointer.y] != state.pointer,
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
        update.paint(
            self.shell.inner::<Pal4MenuShell>(),
            ui,
            tab,
            state.role,
            [ox, oy],
            scale,
            state.marked,
            state.hovered,
        );
        if activated {
            // Retail activates the hovered item, even if keyboard navigation moved it.
            let hovered = self.row(state, tab, state.hovered);
            if hovered > 0 {
                self.open_actions(state, tab, hovered, list_pointer.x, list_pointer.y);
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
        if detail > 0 {
            self.formatted(
                ui,
                &art,
                if tab == 1 {
                    "PropertyDescription"
                } else {
                    "StaticDescription"
                },
                self.game.item_description(detail),
                if tab == 1 { 10. } else { 9. },
                ox,
                oy,
                scale,
            );
            let mut effect = self.game.item_effect(detail).to_owned();
            if tab == 2 && state.detail > 0 {
                for slot in 0..6 {
                    if self.game.equipped_item(state.role, slot) == state.detail {
                        effect = self.game.equipped_item_effect(state.role, slot).to_owned();
                        break;
                    }
                }
            }
            self.formatted(
                ui,
                &art,
                if tab == 1 {
                    "PropertyProp"
                } else {
                    "StaticProperty"
                },
                &effect,
                if tab == 1 { 10. } else { 9. },
                ox,
                oy,
                scale,
            );
        }
        if tab == 2 {
            self.shell.equipment_stats(
                ui.clone(),
                state.role,
                detail,
                state.detail > 0,
                ox,
                oy,
                scale,
            );
        }
        let preview = if id > 0 {
            id
        } else if tab == 2 {
            self.game.equipped_item(state.role, 0)
        } else {
            0
        };
        if !portable {
            self.preview(
                ui,
                state,
                &art,
                tab,
                preview,
                list_pointer.x,
                list_pointer.y,
                list_pointer.clicked,
                list_pointer.down,
                ox,
                oy,
                scale,
            );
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
                    state.preview = 0;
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
        self.hud
            .inner::<super::game_hud::Pal4GameHud>()
            .advance_minimap_hint(dt);
        let tab = self.game.active_tab();
        let help = self.help.active();
        if tab >= 0 || !self.game.available() || help {
            self.leap_hud.reset();
        }
        if tab < 0 && !self.game.available() && !help {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.clock += dt.max(0.);
            let down = ui.mouse_down(0);
            let press = down && !state.mouse && !state.guard;
            let release = !down && state.mouse && !state.guard;
            state.guard = false;
            if tab < 0 && !help {
                self.reset_toolbar();
                let event = self.hud.paint(
                    ui.clone(),
                    ui.mouse_pos_x(),
                    ui.mouse_pos_y(),
                    down,
                    press,
                    release,
                    state.minimap,
                );
                self.leap_hud.paint(
                    &ui,
                    self.game
                        .inner::<super::menu_state::Pal4MenuState>()
                        .leap_hud
                        .get(),
                    dt,
                );
                if event == 1 && self.game.open(0) {
                    state.role = self.game.leader();
                    self.reset(&mut state);
                }
                if event == 2 {
                    self.help.open(0);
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
        if self.actions.active() && self.actions.tab() != tab {
            self.actions.reset();
        }
        let (fitted, scale) = Rect::viewport(ui).fit(800., 600.);
        if scale <= 0. {
            return;
        }
        let ox = fitted.x;
        let oy = fitted.y;
        let x = (ui.mouse_pos_x() - ox) / scale;
        let y = (ui.mouse_pos_y() - oy) / scale;
        let down = ui.mouse_down(0);
        let press = down && !state.mouse && !state.guard;
        let release = !down && state.mouse && !state.guard;
        state.guard = false;
        if self.game.field_save_active() {
            self.reset_toolbar();
            self.system
                .paint(ui.clone(), ox, oy, scale, x, y, down, press, release);
            self.sync(&mut state);
            state.mouse = down;
            return;
        }
        if tab < 0 {
            self.reset_toolbar();
            if self.help.active() {
                self.help
                    .paint(ui.clone(), ox, oy, scale, x, y, down, press, release);
            }
        } else {
            if tab != 6 {
                self.ensure(&mut state);
            }
            ui.fill_rect(
                0.,
                0.,
                ui.display_size_x() as f32,
                ui.display_size_y() as f32,
                0.,
                0.,
                0.,
                0.55,
            );
            let blocked = self.help.active()
                || self.actions.active()
                || (tab == 4 && self.forging.captures_input())
                || (tab == 6 && (self.system.captures_input() || self.game.system_busy()));
            let toolbar_blocked = blocked || portable;
            let (inventory_pointer, click) = self.route_toolbar(
                ui,
                UiPointer {
                    x,
                    y,
                    down,
                    clicked: press,
                    released: release,
                    wheel: ui.mouse_wheel(),
                    ..UiPointer::default()
                },
                tab,
                toolbar_blocked,
            );
            let ix = if toolbar_blocked { -1. } else { x };
            if tab != 6 || portable {
                if let Some(layout) = &self.layouts[6] {
                    self.shell.draw_layout(
                        ui.clone(),
                        layout.clone(),
                        6,
                        state.role,
                        state.category,
                        state.header,
                        state.focus,
                        state.highlight,
                        ox,
                        oy,
                        scale,
                        ix,
                        y,
                        down && !toolbar_blocked,
                        state.clock,
                    );
                }
                if click == Some(HELP) {
                    self.help.open(match tab {
                        0 => 2,
                        1 => 3,
                        2 => 4,
                        3 => 5,
                        4 => 9,
                        5 => 6,
                        _ => 0,
                    });
                }
            }
            if let Some(layout) = &self.layouts[5] {
                self.shell.draw_layout(
                    ui.clone(),
                    layout.clone(),
                    5,
                    state.role,
                    state.category,
                    state.header,
                    state.focus,
                    state.highlight,
                    ox,
                    oy,
                    scale,
                    ix,
                    y,
                    down && !toolbar_blocked,
                    state.clock,
                );
            }
            if (tab != 6 && tab != 3 && tab != 4 && tab != 5) || portable {
                let index = if tab == 0 {
                    0
                } else if tab == 1 || portable {
                    1
                } else {
                    2
                };
                if let Some(layout) = &self.layouts[index] {
                    self.shell.draw_layout(
                        ui.clone(),
                        layout.clone(),
                        if portable { 1 } else { tab },
                        state.role,
                        state.category,
                        state.header,
                        state.focus,
                        state.highlight,
                        ox,
                        oy,
                        scale,
                        ix,
                        y,
                        down && !toolbar_blocked,
                        state.clock,
                    );
                }
            }
            if tab != 2 {
                if let Some(layout) = &self.layouts[4] {
                    self.shell.draw_layout(
                        ui.clone(),
                        layout.clone(),
                        4,
                        state.role,
                        state.category,
                        state.header,
                        state.focus,
                        state.highlight,
                        ox,
                        oy,
                        scale,
                        ix,
                        y,
                        down && !toolbar_blocked,
                        state.clock,
                    );
                }
            }
            if tab != 6 || portable {
                self.label(
                    ui,
                    "staticMoney",
                    &self.game.money().to_string(),
                    ox,
                    oy,
                    scale,
                );
                self.label(
                    ui,
                    "staticTimeInfo",
                    &play_time(self.game.play_seconds(false)),
                    ox,
                    oy,
                    scale,
                );
                self.label(
                    ui,
                    "staticGameTimeInfo",
                    &play_time(self.game.play_seconds(true)),
                    ox,
                    oy,
                    scale,
                );
            }
            match click {
                Some(CLOSE) => {
                    self.game.close();
                    self.sync(&mut state);
                }
                Some(id) if id < HELP && self.game.open(id as i32) => {
                    self.reset(&mut state);
                }
                _ => {}
            }
            match tab {
                6 => {
                    if portable {
                        self.paint_items(ui, &mut state, 1, UiPointer::disabled(), ox, oy, scale);
                    }
                    self.system
                        .paint(ui.clone(), ox, oy, scale, x, y, down, press, release);
                    self.sync(&mut state);
                }
                3 => {
                    let d = self.magic.paint(
                        ui.clone(),
                        ox,
                        oy,
                        scale,
                        x,
                        y,
                        down,
                        press,
                        release,
                        state.role,
                    );
                    if d != 0 {
                        self.next_role(&mut state, d);
                    }
                }
                4 => {
                    let d = self.forging.paint(
                        ui.clone(),
                        ox,
                        oy,
                        scale,
                        x,
                        y,
                        down,
                        press,
                        release,
                        state.role,
                    );
                    if d != 0 {
                        self.next_role(&mut state, d);
                    }
                    let id = self.forging.preview_product_id();
                    if id > 0 {
                        let art = NativeLayout(self.art(2).0.clone());
                        let r = art.rect("ListEquipment");
                        self.shell.preview(
                            ui.clone(),
                            id,
                            ox,
                            oy,
                            scale,
                            x,
                            y,
                            press,
                            down,
                            state.clock,
                            r.x,
                            r.y,
                            r.w,
                            r.h,
                        );
                    } else {
                        state.preview = 0;
                    }
                }
                5 => self
                    .mission
                    .paint(ui.clone(), ox, oy, scale, x, y, down, press, release),
                0 => {
                    if self.shell.paint_status(
                        ui.clone(),
                        ox,
                        oy,
                        scale,
                        if blocked { -1. } else { x },
                        y,
                        press && !blocked,
                        release && !blocked,
                    ) {
                        state.role = self.game.leader();
                    }
                }
                _ => self.paint_items(ui, &mut state, tab, inventory_pointer, ox, oy, scale),
            }
            if tab == 2 {
                if let Some(layout) = &self.layouts[4] {
                    self.shell.draw_layout(
                        ui.clone(),
                        layout.clone(),
                        4,
                        state.role,
                        state.category,
                        state.header,
                        state.focus,
                        state.highlight,
                        ox,
                        oy,
                        scale,
                        ix,
                        y,
                        down && !toolbar_blocked,
                        state.clock,
                    );
                }
            }
            if self.actions.active() {
                self.actions.paint(
                    ui.clone(),
                    ox,
                    oy,
                    scale,
                    x,
                    y,
                    down,
                    press && blocked && !self.help.active(),
                    release && blocked && !self.help.active(),
                );
            }
            if self.help.active() {
                self.help
                    .paint(ui.clone(), ox, oy, scale, x, y, down, press, release);
            }
        }
        state.mouse = down;
        state.pointer = [x, y];
    }
}

fn hit_button(id: u32, name: &str, rect: Rect) -> UiNode {
    UiNode::new(
        id,
        name,
        UiRect::new(rect.x, rect.y, rect.w, rect.h),
        ControlKind::Button {
            selected: false,
            hover_sound: None,
            click_sound: None,
        },
    )
}

fn play_time(seconds: i32) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        (seconds / 60) % 60,
        seconds % 60
    )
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
    fn stock_inventory_preserves_hover_paint_and_control_routing() {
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
                "PropertyWindow.xml",
                "EquipmentWindow.xml",
                "CommonDialog.xml",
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
        for (width, height) in [(800, 600), (1440, 900)] {
            recording.set_display_size(width, height);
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
        recording.set_mouse_down(false);
        menu.render(ui.clone(), 0.);
        assert!(panel.actions.active());
        assert_eq!(panel.actions.item(), added);

        let click = |x, y| {
            move_pointer(x, y);
            recording.set_mouse_down(true);
            menu.render(ui.clone(), 0.);
            recording.set_mouse_down(false);
            menu.render(ui.clone(), 0.);
        };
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
        answer("BtNo");
        assert_eq!(panel.actions.mode(), 0);
        assert_eq!(game.item_quantity(added), 1);
        discard();
        answer("BtYes");
        assert!(!panel.actions.active());
        assert_eq!(game.item_quantity(added), 0);
        menu.render(ui.clone(), 0.);
        assert_eq!(panel.row(&panel.state.borrow(), 1, 0), previous);

        let center = |tab, name| {
            let r = panel.art(tab).rect(name);
            assert!(r.w > 0. && r.h > 0., "{name} has no hit rectangle");
            (r.x + r.w * 0.5, r.y + r.h * 0.5)
        };
        let (filter_x, filter_y) = center(1, "PropCure");
        move_pointer(row_x, row_y);
        recording.set_mouse_down(true);
        menu.render(ui.clone(), 0.);
        move_pointer(filter_x, filter_y);
        recording.set_mouse_down(false);
        menu.render(ui.clone(), 0.);
        assert_eq!(panel.state.borrow().category, -1);
        assert!(!panel.actions.active());
        click(filter_x, filter_y);
        assert_eq!(panel.state.borrow().category, 0);
        assert_eq!(panel.state.borrow().scroll, 0.);
        let filtered = panel.row(&panel.state.borrow(), 1, 0);
        assert_eq!(catalog.properties[&filtered].category, 0);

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
        menu.render(ui.clone(), 0.);
        recording.set_mouse_wheel(0.);
        assert!(panel.state.borrow().first > 0);
        assert!(
            !panel.actions.active(),
            "wheel rebinding cancels the row release"
        );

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

        let original_help = {
            let mut toolbar = panel.toolbar.borrow_mut();
            let help = toolbar.node_mut(HELP).unwrap();
            std::mem::replace(&mut help.rect, UiRect::new(left, first_visible_y, 12., 12.))
        };
        click(left + 1., first_visible_y + 1.);
        assert!(panel.help.active());
        assert!(
            !panel.actions.active(),
            "an overlapping toolbar target owns the whole click"
        );
        panel.help.close();
        panel.toolbar.borrow_mut().node_mut(HELP).unwrap().rect = original_help;

        click(filter_x, filter_y);
        assert_eq!(panel.state.borrow().scroll, 0.);
        move_pointer(arrow[0], list.y + 29.);
        recording.set_mouse_down(true);
        menu.render(ui.clone(), 0.);
        move_pointer(left, first_visible_y + 65.);
        menu.render(ui.clone(), 0.);
        let dragged = panel.state.borrow().scroll;
        assert!(
            dragged > 0.,
            "the thumb still owns the gesture outside the track"
        );
        assert_eq!(panel.state.borrow().marked, 0);
        recording.set_mouse_down(false);
        menu.render(ui.clone(), 0.);
        assert_eq!(panel.state.borrow().scroll, dragged);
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
        click(right_x, right_y);
        assert_eq!(panel.state.borrow().role, 2);
        let (weapon_x, weapon_y) = center(2, SLOTS[0]);
        click(weapon_x, weapon_y);
        assert_eq!(game.equipped_item(2, 0), weapon);
        assert!(!panel.actions.active());

        let (head_x, head_y) = center(2, SLOTS[1]);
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
        move_pointer(head_x, head_y);
        recording.set_mouse_down(true);
        menu.render(ui.clone(), 0.);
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
        let before = game.item_quantity(hat);
        click(head_x, head_y);
        assert_eq!(game.equipped_item(2, 1), 0);
        assert_eq!(game.item_quantity(hat), before + 1);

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
    }
}
