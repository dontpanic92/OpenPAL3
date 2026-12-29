use std::cell::RefCell;

#[cfg(feature = "agent")]
use super::agent_ui_inspection::{BoundsSpace, InspectionCollector};
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{
        ControlKind, UiEvent, UiNode, UiNodeInspection, UiPaintContext, UiPointer, UiTree,
        UiTreeFrame,
    },
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::{build_ui_tree, set_node_sprite};

use super::{
    comdef::{IPal4MagicMenu, IPal4MagicMenuImpl, IPal4MenuState},
    native_ui::{
        MenuFrameContext, MenuScreenAction, MenuScreenResult, NativeLayout, NativePainter,
        NativeTextBlock, Rect, group_nodes, hit_button, paint_region,
    },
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
const POINTS: u32 = 0x10000;
const STUNTS: u32 = POINTS + 3;
const SPELLS: u32 = STUNTS + 7;
const DETAILS: u32 = SPELLS + 12;
const SPELL_PANEL: u32 = DETAILS + 2;
const STUNT_PANEL: u32 = SPELL_PANEL + 1;
const SPELL_GROUPS: u32 = STUNT_PANEL + 1;
const STUNT_GROUPS: u32 = SPELL_GROUPS + 6;
const DETAIL_GROUP: u32 = STUNT_GROUPS + 7;
const POINT_WINDOWS: [&str; 3] = ["zi1", "zia", "zib"];

fn install_content(nodes: &mut Vec<UiNode>, art: &NativeLayout) {
    let mut add = |id, name: &str, window: &str, inset: Option<f32>| {
        let mut bounds = art.rect(window);
        if let Some(left) = inset {
            bounds.x += left;
            bounds.y += 4.;
            bounds.w -= left;
        }
        let mut node = paint_region(id, name, bounds);
        // Single-line labels already clip to their own bounds.
        node.clip_custom_paint = id >= DETAILS;
        if let Some(parent) = nodes.iter_mut().find(|parent| parent.name == window) {
            node.rect.x -= parent.rect.x;
            node.rect.y -= parent.rect.y;
            parent.children.push(node);
        } else {
            nodes.push(node);
        }
    };
    for (index, window) in POINT_WINDOWS.into_iter().enumerate() {
        add(
            POINTS + index as u32,
            &format!("MagicPoints{index}"),
            window,
            None,
        );
    }
    for index in 0..7 {
        add(
            STUNTS + index,
            &format!("MagicStunt{index}"),
            &format!("BtnStunt{index}"),
            Some(4.),
        );
    }
    for index in 0..6 {
        add(
            SPELLS + 2 * index,
            &format!("MagicSpell{index}"),
            &format!("StaticMagicName{index}"),
            Some(4.),
        );
        add(
            SPELLS + 2 * index + 1,
            &format!("MagicCost{index}"),
            &format!("BtnMagicPoint{index}"),
            Some(28.),
        );
    }
    add(DETAILS, "MagicDescription", "EditInfo", None);
    add(DETAILS + 1, "MagicProperties", "EditProp", None);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MagicAction {
    Role(i32),
    Element(i32),
    Stunt(i32),
    Spell(i32),
    Learn(i32),
}

struct MagicRow {
    id: i32,
    name: String,
    learned: bool,
    can_learn: bool,
    cost: i32,
}

struct MagicPage {
    role: i32,
    element: i32,
    selected: i32,
    stunts_granted: bool,
    elements_granted: bool,
    rows: Vec<MagicRow>,
    points: Option<[i32; 3]>,
    details: Option<[String; 2]>,
}

struct MagicFrame {
    page: MagicPage,
    resolved: Option<UiTreeFrame>,
}

struct MagicLayout {
    tree: UiTree,
    actions: Vec<(u32, MagicAction)>,
}

impl MagicLayout {
    fn new(layout: &ComRc<IUiLayoutHandle>) -> Self {
        let art = NativeLayout(Some(layout.clone()));
        let mut nodes = build_ui_tree(layout).roots().to_vec();
        let mut actions = Vec::new();
        for node in &mut nodes {
            let action = match node.name.as_str() {
                "BtnLeft" => Some(MagicAction::Role(-1)),
                "BtnRight" => Some(MagicAction::Role(1)),
                "BtnStunt" => Some(MagicAction::Element(-1)),
                name => BUTTONS
                    .iter()
                    .position(|button| *button == name)
                    .map(|index| MagicAction::Element(index as i32)),
            };
            if let Some(action) = action {
                actions.push((node.id, action));
            } else if matches!(node.kind, ControlKind::Button { .. }) {
                node.kind = ControlKind::Static;
            }
        }
        let mut add = |name: String, action| {
            let Some(id) = art.find(&name).map(|id| id as u32) else {
                return;
            };
            if let Some(node) = nodes.iter_mut().find(|node| node.id == id) {
                node.kind = hit_button(id, &name, Rect::default()).kind;
            } else {
                nodes.push(hit_button(id, &name, art.rect(&name)));
            }
            actions.push((id, action));
        };
        for row in 0..7 {
            add(format!("BtnStunt{row}"), MagicAction::Stunt(row));
        }
        for row in 0..6 {
            add(format!("StaticMagicName{row}"), MagicAction::Spell(row));
            add(format!("BtnMagicPoint{row}"), MagicAction::Learn(row));
        }
        install_content(&mut nodes, &art);
        for row in 0..6 {
            let name = format!("StaticMagicName{row}");
            let cost = format!("BtnMagicPoint{row}");
            let icon = format!("Magicpic{row}");
            group_nodes(
                &mut nodes,
                SPELL_GROUPS + row,
                &format!("MagicSpellRow{row}"),
                art.rect(&name),
                |node| {
                    node.name == name
                        || node.name == cost
                        || node.name == icon
                        || node.id == SPELLS + 2 * row
                        || node.id == SPELLS + 2 * row + 1
                },
            );
        }
        for row in 0..7 {
            let name = format!("BtnStunt{row}");
            let icon = format!("Stuntpic{row}");
            group_nodes(
                &mut nodes,
                STUNT_GROUPS + row,
                &format!("MagicStuntRow{row}"),
                art.rect(&name),
                |node| node.name == name || node.name == icon || node.id == STUNTS + row,
            );
        }
        for (id, name, rows) in [
            (SPELL_PANEL, "PanelMagic", SPELL_GROUPS..STUNT_GROUPS),
            (STUNT_PANEL, "PanelStunt", STUNT_GROUPS..STUNT_GROUPS + 7),
        ] {
            let ancestor = art.find(name);
            group_nodes(&mut nodes, id, name, art.rect(name), |node| {
                rows.contains(&node.id)
                    || ancestor.is_some_and(|id| art.is_under(node.id, id))
                    || (id == SPELL_PANEL
                        && ((POINTS..STUNTS).contains(&node.id)
                            || PICS.contains(&node.name.as_str())
                            || POINT_WINDOWS.contains(&node.name.as_str())))
            });
        }
        group_nodes(
            &mut nodes,
            DETAIL_GROUP,
            "MagicDetails",
            Rect::default(),
            |node| {
                (DETAILS..DETAILS + 2).contains(&node.id)
                    || ["EditInfo", "EditProp"].contains(&node.name.as_str())
            },
        );
        Self {
            tree: UiTree::from_roots(nodes),
            actions,
        }
    }

    fn prepare(
        &mut self,
        context: MenuFrameContext<'_>,
        page: &MagicPage,
    ) -> (UiTreeFrame, Option<MagicAction>) {
        self.tree.set_visible(SPELL_PANEL, page.element >= 0);
        self.tree.set_visible(STUNT_PANEL, page.element == -1);
        for (index, name) in PICS.iter().enumerate() {
            if let Some(node) = self.tree.node_by_name_mut(name) {
                node.visible = page.element == index as i32;
            }
        }
        for (start, count) in [(SPELL_GROUPS, 6), (STUNT_GROUPS, 7)] {
            for row in 0..count {
                self.tree.set_visible(
                    start + row,
                    page.rows.get(row as usize).is_some_and(|row| row.id > 0),
                );
            }
        }
        for id in (POINTS..STUNTS).chain(DETAILS..DETAILS + 2) {
            self.tree.set_visible(id, page.content_visible(id));
        }
        for &(id, action) in &self.actions {
            let node = self.tree.node_mut(id).expect("installed Magic control");
            let row = match action {
                MagicAction::Stunt(row) if page.element == -1 => page.rows.get(row as usize),
                MagicAction::Spell(row) | MagicAction::Learn(row) if page.element >= 0 => {
                    page.rows.get(row as usize)
                }
                _ => None,
            }
            .filter(|row| row.id > 0);
            node.visible = match action {
                MagicAction::Stunt(_) | MagicAction::Spell(_) | MagicAction::Learn(_) => {
                    row.is_some()
                }
                _ => true,
            };
            node.enabled = match action {
                MagicAction::Element(-1) => page.stunts_granted,
                MagicAction::Element(_) => page.elements_granted,
                MagicAction::Learn(_) => row.is_some_and(|row| row.learned || row.can_learn),
                _ => true,
            };
            node.set_selected(action == MagicAction::Element(page.element));
            node.set_binding_key(
                row.map(|row| (u64::from(page.role as u32) << 32) | row.id as u64),
            );
        }
        let (frame, events) = self.tree.update_frame(
            context.ui,
            context.origin,
            [context.scale; 2],
            context.screen_pointer(),
            None,
        );
        let action = if context.pointer.released {
            events.into_iter().find_map(|event| match event {
                UiEvent::Clicked { id, .. } => self
                    .actions
                    .iter()
                    .find_map(|&(control, action)| (control == id).then_some(action)),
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
    composition: RefCell<Option<MagicLayout>>,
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
            composition: RefCell::new(None),
            state: RefCell::new(State::default()),
        })
    }

    fn count(&self, element: i32, role: i32) -> i32 {
        if element == -1 {
            self.game.stunt_count(role)
        } else {
            self.game.magic_count(element)
        }
    }

    fn prepare_page(&self, role: i32) -> MagicPage {
        let mut state = self.state.borrow_mut();
        let element = state.element;
        let stunts = element == -1;
        let game = &self.game;
        let count = self.count(element, role);
        state.selected = state.selected.min((count - 1).max(0));
        let id_at = |row| {
            if stunts {
                game.stunt_id(role, row)
            } else {
                game.magic_id(element, row)
            }
        };
        let rows = (0..count.min(if stunts { 7 } else { 6 }))
            .map(|row| {
                let id = id_at(row);
                MagicRow {
                    id,
                    name: if id <= 0 {
                        String::new()
                    } else if stunts {
                        game.stunt_name(id).to_owned()
                    } else {
                        game.magic_name(id).to_owned()
                    },
                    learned: !stunts && id > 0 && game.magic_learned(role, id),
                    can_learn: !stunts && id > 0 && game.can_learn_magic(role, id),
                    cost: if !stunts && id > 0 {
                        game.magic_need_point(id)
                    } else {
                        0
                    },
                }
            })
            .collect();
        let id = id_at(state.selected);
        MagicPage {
            role,
            element,
            selected: state.selected,
            stunts_granted: game.magic_learn_granted(),
            elements_granted: game.magic_elements_granted(),
            rows,
            points: (!stunts).then(|| {
                [
                    game.magic_element_used_points(role, element),
                    game.magic_total_points(role),
                    game.magic_remaining_points(role),
                ]
            }),
            details: (id > 0).then(|| {
                if stunts {
                    [
                        game.stunt_description(id).to_owned(),
                        game.stunt_effect(id).to_owned(),
                    ]
                } else {
                    [
                        game.magic_description(id).to_owned(),
                        game.magic_effect(id).to_owned(),
                    ]
                }
            }),
        }
    }

    pub(super) fn apply_action(&self, role: i32, action: MagicAction) -> MenuScreenResult {
        let mut state = self.state.borrow_mut();
        match action {
            MagicAction::Role(delta) => {
                return MenuScreenResult {
                    action: Some(MenuScreenAction::CycleRole(delta)),
                    ..MenuScreenResult::default()
                };
            }
            MagicAction::Element(element) => {
                state.element = element;
                state.selected = 0;
            }
            MagicAction::Stunt(row) | MagicAction::Spell(row) => state.selected = row,
            MagicAction::Learn(row) if state.element >= 0 => {
                let id = self.game.magic_id(state.element, row);
                if id > 0 && self.game.can_learn_magic(role, id) {
                    state.selected = row;
                    self.game.learn_magic(role, id);
                }
            }
            MagicAction::Learn(_) => {}
        }
        MenuScreenResult::default()
    }
}

impl IPal4MagicMenuImpl for Pal4MagicMenu {
    fn install(&self, layout: Option<ComRc<IUiLayoutHandle>>) {
        *self.composition.borrow_mut() = layout.as_ref().map(MagicLayout::new);
        *self.layout.borrow_mut() = layout;
    }
    fn reset(&self) {
        *self.state.borrow_mut() = State::default();
        if let Some(composition) = self.composition.borrow_mut().as_mut() {
            composition.tree.reset_pointer();
        }
    }

    fn tick(&self, role: i32) {
        let (element, current) = {
            let state = self.state.borrow();
            (state.element, state.selected)
        };
        let count = self.count(element, role);
        let mut selected = current.min((count - 1).max(0));
        if self.input.key_pressed(40) && selected > 0 {
            selected -= 1;
        }
        if self.input.key_pressed(42) && selected + 1 < count {
            selected += 1;
        }
        if selected != current {
            let action = if element == -1 {
                MagicAction::Stunt(selected)
            } else {
                MagicAction::Spell(selected)
            };
            self.apply_action(role, action);
        }
        if element >= 0 && (self.input.key_pressed(51) || self.input.key_pressed(0)) {
            self.apply_action(role, MagicAction::Learn(selected));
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
        let action = self.paint_inspected(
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
        );
        action.map_or(0, |action| self.apply_action(role, action).role_delta())
    }
}

impl Pal4MagicMenu {
    pub(super) fn paint_screen(
        &self,
        frame: MenuFrameContext<'_>,
        role: i32,
        #[cfg(feature = "agent")] inspection: Option<&mut InspectionCollector<'_>>,
    ) -> MenuScreenResult {
        #[cfg(not(feature = "agent"))]
        let action = self.paint_inspected(frame, role, None);
        #[cfg(feature = "agent")]
        let action = if let Some(inspection) = inspection {
            let mut nodes = Vec::new();
            let action = self.paint_inspected(frame, role, Some(&mut nodes));
            inspection.add_screen_layer("magic", &nodes, BoundsSpace::Screen);
            action
        } else {
            self.paint_inspected(frame, role, None)
        };
        MenuScreenResult {
            action: action.map(|action| match action {
                MagicAction::Role(delta) => MenuScreenAction::CycleRole(delta),
                action => MenuScreenAction::Magic(action),
            }),
            ..MenuScreenResult::default()
        }
    }

    fn paint_inspected(
        &self,
        frame: MenuFrameContext<'_>,
        role: i32,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) -> Option<MagicAction> {
        let (prepared, action) = self.prepare_frame(frame, role);
        self.present(frame, &prepared, inspection);
        action
    }

    fn prepare_frame(
        &self,
        frame: MenuFrameContext<'_>,
        role: i32,
    ) -> (MagicFrame, Option<MagicAction>) {
        let page = self.prepare_page(role);
        let mut composition = self.composition.borrow_mut();
        let Some(composition) = composition.as_mut() else {
            return (
                MagicFrame {
                    page,
                    resolved: None,
                },
                None,
            );
        };
        if let Some(layout) = self.layout.borrow().as_ref() {
            if let Some(image) = ROLES.get(role as usize) {
                set_node_sprite(
                    &mut composition.tree,
                    layout,
                    "StaticRoleName",
                    0,
                    "zi0",
                    image,
                );
            }
        }
        let (resolved, action) = composition.prepare(frame, &page);
        (
            MagicFrame {
                page,
                resolved: Some(resolved),
            },
            action,
        )
    }

    fn present(
        &self,
        frame: MenuFrameContext<'_>,
        prepared: &MagicFrame,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        if let (Some(composition), Some(resolved)) = (
            self.composition.borrow().as_ref(),
            prepared.resolved.as_ref(),
        ) {
            composition
                .tree
                .paint_frame_with(frame.ui, resolved, &|_, ctx| {
                    prepared.page.paint_content(frame.ui, ctx);
                });
            if let Some(nodes) = inspection {
                *nodes = composition.tree.inspect_frame(resolved);
                for node in nodes.iter_mut().filter(|node| node.visible) {
                    node.selected |= composition.actions.iter().any(|&(id, action)| {
                        id == node.id
                            && matches!(
                                action, MagicAction::Stunt(row) | MagicAction::Spell(row)
                                    if row == prepared.page.selected
                            )
                    });
                }
            }
        }
    }
}

impl MagicPage {
    fn row_content(&self, id: u32) -> Option<(&MagicRow, bool)> {
        let (index, cost) = if (STUNTS..SPELLS).contains(&id) && self.element == -1 {
            (id - STUNTS, false)
        } else if (SPELLS..DETAILS).contains(&id) && self.element >= 0 {
            let offset = id - SPELLS;
            (offset / 2, offset % 2 != 0)
        } else {
            return None;
        };
        self.rows
            .get(index as usize)
            .filter(|row| row.id > 0)
            .map(|row| (row, cost))
    }

    fn content_visible(&self, id: u32) -> bool {
        match id {
            POINTS..STUNTS => self.points.is_some(),
            DETAILS.. => self.details.is_some(),
            _ => self.row_content(id).is_some(),
        }
    }

    fn paint_content(&self, ui: &ComRc<IUiHost>, ctx: UiPaintContext) {
        let id = ctx.id;
        let [w, h] = ctx.logical_size;
        let bounds = Rect {
            w,
            h,
            ..Rect::default()
        };
        let painter = NativePainter::for_node(ui, ctx);
        if id < STUNTS {
            if let Some(points) = self.points {
                painter.single_line_label(bounds, &points[(id - POINTS) as usize].to_string(), 0.);
            }
        } else if id >= DETAILS {
            if let Some(details) = &self.details {
                NativeTextBlock::paint_node(ui, ctx, 1, 10., &details[(id - DETAILS) as usize], 0.);
            }
        } else if let Some((row, cost)) = self.row_content(id) {
            let gray = if self.element == -1 || row.learned || row.can_learn {
                0.
            } else {
                0.5
            };
            if !cost {
                painter.single_line_label(bounds, &row.name, gray);
            } else if row.learned {
                painter.single_line_label(bounds, "已学会", gray);
            } else {
                painter.single_line_label(bounds, &row.cost.to_string(), gray);
            }
        }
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
        let menu = Pal4MagicMenu::create(game.clone(), InputService::create(input.clone()));
        menu.install(Some(layout));
        let panel = menu.inner::<Pal4MagicMenu>();
        let (recording, ui) = RecordingUiHost::create();
        let inspected = RefCell::new(Vec::new());
        let frame = |[x, y]: [f32; 2], down, press, release| MenuFrameContext {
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
        };
        let paint = |point, down, press, release, role| {
            recording.calls.borrow_mut().clear();
            let action = panel.paint_inspected(
                frame(point, down, press, release),
                role,
                Some(&mut inspected.borrow_mut()),
            );
            action.map(|action| panel.apply_action(role, action))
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
            .composition
            .borrow()
            .as_ref()
            .unwrap()
            .tree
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
        {
            let nodes = inspected.borrow();
            let name = nodes
                .iter()
                .find(|node| node.name == "MagicSpell1")
                .unwrap();
            let bounds = art.rect("StaticMagicName1");
            assert!(name.visible && name.custom_paint);
            assert!((name.bounds.x - (fitted.x + (bounds.x + 4.) * scale)).abs() < 0.01);
            assert!((name.bounds.y - (fitted.y + (bounds.y + 4.) * scale)).abs() < 0.01);
            assert!(
                !nodes
                    .iter()
                    .find(|node| node.name == "MagicStunt1")
                    .unwrap()
                    .visible
            );
        }
        let descendants = [
            "StaticMagicName1",
            "MagicSpell1",
            "BtnMagicPoint1",
            "MagicCost1",
        ];
        let bounds_at = |name| {
            inspected
                .borrow()
                .iter()
                .find(|node| node.name == name)
                .unwrap()
                .bounds
        };
        let before = descendants.map(bounds_at);
        {
            let mut composition = panel.composition.borrow_mut();
            composition
                .as_mut()
                .unwrap()
                .tree
                .node_mut(SPELL_GROUPS + 1)
                .unwrap()
                .rect
                .x += 17.;
        }
        let moved = [spell[0] + 17., spell[1]];
        paint(moved, true, true, false, 0);
        for (name, old) in descendants.into_iter().zip(before) {
            assert!(
                (bounds_at(name).x - old.x - 17. * scale).abs() < 0.01,
                "{name}"
            );
        }
        assert!(
            inspected
                .borrow()
                .iter()
                .any(|node| node.name == "StaticMagicName1" && node.captured)
        );
        {
            let mut composition = panel.composition.borrow_mut();
            let tree = &mut composition.as_mut().unwrap().tree;
            tree.set_visible(SPELL_PANEL, false);
            assert_eq!(tree.pointer_target([0.; 2], 1., moved[0], moved[1]), None);
            let hidden = tree.artwork_frame([fitted.x, fitted.y], scale, None, None);
            let nodes = tree.inspect_frame(&hidden);
            assert!(
                nodes
                    .iter()
                    .filter(|node| descendants.contains(&node.name.as_str())
                        || node.name == "MagicPoints0")
                    .all(|node| !node.visible && node.paint_order.is_none())
            );
            tree.node_mut(SPELL_GROUPS + 1).unwrap().rect.x -= 17.;
        }
        paint(moved, false, false, true, 0);
        assert_eq!(panel.state.borrow().selected, 0);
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
        let release = frame(point, false, false, true);
        let (prepared, action) = panel.prepare_frame(release, 0);
        assert_eq!(action, Some(MagicAction::Learn(row)));
        let render_release = || {
            recording.calls.borrow_mut().clear();
            panel.present(release, &prepared, Some(&mut inspected.borrow_mut()));
            recording.calls.borrow().clone()
        };
        let before = render_release();
        assert!(!game.magic_learned(0, id) && !painted_text("已学会"));
        assert_eq!(game.magic_remaining_points(0), remaining);
        panel.apply_action(0, action.unwrap());
        assert!(game.magic_learned(0, id));
        assert_eq!(render_release(), before);
        assert_eq!(
            game.magic_remaining_points(0),
            remaining - game.magic_need_point(id)
        );
        paint(point, false, false, false, 0);
        assert!(painted_text("已学会"));
        assert!(selected(&format!("StaticMagicName{row}")));

        let remaining = game.magic_remaining_points(1);
        input.borrow().tap(Key::Enter);
        menu.tick(1);
        input.borrow().end_frame();
        assert!(game.magic_learned(1, id));
        assert_eq!(
            game.magic_remaining_points(1),
            remaining - game.magic_need_point(id)
        );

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
